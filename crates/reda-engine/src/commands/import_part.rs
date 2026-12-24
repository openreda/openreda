//! `library.import_part`: Import part. Reads a part's files and writes the Symbol,
//! Footprint and Part into a registered Library, then runs the Library check on them. It
//! is one-shot: nothing is opened for editing and nothing goes on an undo stack.
//!
//! Two readers sit behind it, chosen by the files' content:
//!
//! - a KiCad symbol and footprint pair, or a vendor zip or folder holding one
//!   ([`vendor`]), through `reda-import-kicad`, with the footprint's 3D models ([`kicad`]);
//! - EasyEDA/LCSC files (one file holding a whole part, or a loose symbol and footprint),
//!   through `reda-import-easyeda` ([`easyeda`]), which also brings the user's STEP Model
//!   along as a Model Body, embedded in the Library's `models/`.
//!
//! `library.import_part.preview` reads the same inputs and writes nothing: it lists the
//! parts with their Model rows (matched, picked or not found), which the dialog shows.

mod easyeda;
pub mod kicad;
mod vendor;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reda_command::{Command, CommandError, Context, Kind, Meta, PartSource, Registry, Session};
use reda_import_kicad::{ImportOptions, Service, VENDOR_TERMS_NOTICE, import};
use reda_library::{ElementKind, Elements, Library, LibraryIndex, check};
use reda_model::{
    Footprint, LibraryElement, ModelHash, ModelInfo, ModelUse, Part, Provenance, Symbol, Uuid,
    Violation,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use vendor::KicadFiles;

use crate::format::library::{write_footprint, write_part, write_symbol};
use crate::fs::write_atomic;
use crate::library::{DiskParts, scan_registered};
use crate::models::Wanted;
use crate::state;

pub use easyeda::{PreviewModel, PreviewPart};
pub use kicad::KicadModel;
pub use reda_import_easyeda::Report as EasyedaReport;

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(ImportPart);
    registry.add(ImportPartPreview);
}

pub struct ImportPart;

/// The files to import from: `file`, or `symbol_file` with `footprint_file`, and the
/// Models given for its parts.
#[derive(Clone, Debug, Default)]
pub struct ImportInputs {
    pub file: Option<PathBuf>,
    pub symbol_file: Option<PathBuf>,
    pub footprint_file: Option<PathBuf>,
    pub models: BTreeMap<String, PathBuf>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportPartParams {
    /// The registered Library to write the elements into. The starter Library is
    /// read-only.
    pub library: Uuid,
    /// One file or folder holding a whole part, or a library or project of several: a
    /// vendor zip or folder holding a KiCad symbol and footprint (as SnapMagic, Ultra
    /// Librarian and SamacSys hand them out), an EasyEDA Std editor source (`.json` or
    /// `.zip`), a saved LCSC part bundle, an EasyEDA Pro v2 project (`.epro`) or library
    /// (`.elibz`), or a Pro v3 project (`.epro2`) or library (`.elibz2`), recognised by
    /// content, not extension. Give this, or `symbol_file` with `footprint_file`.
    #[serde(default)]
    pub file: Option<PathBuf>,
    /// The symbol of a pair: a KiCad 6 or later `.kicad_sym` (version 20210619 or
    /// later), or a loose EasyEDA Std symbol or Pro `.esym`.
    #[serde(default)]
    pub symbol_file: Option<PathBuf>,
    /// The footprint of a pair: a KiCad `.kicad_mod` (`(footprint …)` or legacy
    /// `(module …)`), or a loose EasyEDA Std footprint or Pro `.efoo`.
    #[serde(default)]
    pub footprint_file: Option<PathBuf>,
    /// The devices to import from an EasyEDA file holding several, by the key the preview
    /// gives each (its LCSC number, else its title); each becomes its own Part. Needed
    /// when the file holds more than one device.
    #[serde(default)]
    pub devices: Option<Vec<String>>,
    /// STEP files (`.step`, `.stp`, `.stpz`) for the parts' 3D models, by part: the key
    /// the preview gives each part (its LCSC number, else its title). A file given here
    /// wins over one found beside the input or in its zip.
    #[serde(default)]
    pub models: BTreeMap<String, PathBuf>,
    /// Which symbol to import when a `.kicad_sym`, or a vendor zip or folder, holds
    /// several.
    #[serde(default)]
    pub symbol: Option<String>,
    /// Which footprint to import, by name, when a vendor zip or folder holds several and
    /// the symbol's `Footprint` property names none of them.
    #[serde(default)]
    pub footprint: Option<String>,
    /// The Part's name, when one part is imported; by default the symbol's (KiCad) or the
    /// device's (EasyEDA).
    #[serde(default)]
    pub name: Option<String>,
    /// The service KiCad files came from; recognised from their contents when left out.
    /// EasyEDA files are always EasyEDA/LCSC.
    #[serde(default)]
    pub service: Option<Service>,
}

impl ImportPartParams {
    /// What it reads, as the preview takes it.
    fn source(&self) -> ImportPartPreviewParams {
        ImportPartPreviewParams {
            file: self.file.clone(),
            symbol_file: self.symbol_file.clone(),
            footprint_file: self.footprint_file.clone(),
            models: self.models.clone(),
            symbol: self.symbol.clone(),
            footprint: self.footprint.clone(),
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ImportPartResult {
    /// Each part imported, in file order.
    pub parts: Vec<ImportedPart>,
    /// The vendor-terms notice, included the first time this user imports a part (always,
    /// when REDA has no per-user folders to remember it in).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

/// One part an import wrote.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ImportedPart {
    pub symbol: Uuid,
    /// The Footprint, which parts of one import share when their files share it.
    pub footprint: Uuid,
    pub part: Uuid,
    /// The files written for it: its Symbol, its Footprint (unless an earlier part of the
    /// import wrote it) and its Part, in that order.
    pub files: Vec<PathBuf>,
    /// The Model files written into the Library's `models/`, for the Model Bodies.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<PathBuf>,
    /// What every imported element records about where it came from.
    pub provenance: Provenance,
    /// What could not be carried over exactly, such as a custom pad shape.
    pub warnings: Vec<String>,
    /// An EasyEDA import's report: dropped layers and primitives with counts, anchor
    /// Pads, the Courtyard note, where `height` came from, and the Model (matched, picked,
    /// not found by title, or refused) with any scale mismatches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report: Option<EasyedaReport>,
    /// A KiCad footprint's 3D models, in file order: each found (and how), not found,
    /// refused by the attach checks or hidden in KiCad, with a VRML-to-STEP swap and a
    /// scale other than 1 (applied or not).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kicad_models: Vec<KicadModel>,
    /// The Library check on the Symbol, Footprint and Part written for it.
    pub violations: Vec<Violation>,
}

fn read_input(path: &Path, what: &str) -> Result<Vec<u8>, CommandError> {
    std::fs::read(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => {
            CommandError::not_found(format!("the {what} file {} does not exist", path.display()))
        }
        _ => CommandError::internal(format!("could not read {}: {e}", path.display())),
    })
}

fn utf8(bytes: Vec<u8>, path: &Path) -> Result<String, CommandError> {
    String::from_utf8(bytes)
        .map_err(|_| CommandError::rejected(format!("{} is not UTF-8 text", path.display())))
}

/// What the inputs name, checked.
enum Given<'a> {
    File(&'a Path),
    Pair(&'a Path, &'a Path),
}

fn given(inputs: &ImportInputs) -> Result<Given<'_>, CommandError> {
    match (&inputs.file, &inputs.symbol_file, &inputs.footprint_file) {
        (Some(file), None, None) => Ok(Given::File(file)),
        (None, Some(symbol), Some(footprint)) => Ok(Given::Pair(symbol, footprint)),
        (Some(_), _, _) => Err(CommandError::invalid_params(
            "/file",
            "give `file`, or `symbol_file` with `footprint_file`, not both",
        )),
        (None, Some(_), None) => Err(CommandError::invalid_params(
            "/footprint_file",
            "a symbol file needs its footprint file",
        )),
        (None, None, Some(_)) => Err(CommandError::invalid_params(
            "/symbol_file",
            "a footprint file needs its symbol file",
        )),
        (None, None, None) => Err(CommandError::invalid_params(
            "/file",
            "give `file`, or `symbol_file` with `footprint_file`",
        )),
    }
}

/// Which reader the inputs go to, and the files it reads.
enum Read<'a> {
    /// A KiCad pair, loose or from a vendor zip or folder.
    Kicad(KicadFiles),
    /// One EasyEDA file holding a whole part, or a library or project of several.
    EasyedaFile(&'a Path),
    /// A loose EasyEDA symbol and footprint.
    EasyedaPair(&'a Path, &'a Path),
}

/// Picks the reader for `inputs` (`source`'s) by the files' content.
fn read<'a>(
    source: &ImportPartPreviewParams,
    inputs: &'a ImportInputs,
) -> Result<Read<'a>, CommandError> {
    match given(inputs)? {
        Given::File(file) => {
            let picked = vendor::open(file, source.symbol.as_deref(), source.footprint.as_deref())?;
            if let Some(files) = picked {
                return Ok(Read::Kicad(files));
            }
            no_footprint_pick(source.footprint.as_ref())?;
            Ok(Read::EasyedaFile(file))
        }
        Given::Pair(symbol, footprint) => {
            no_footprint_pick(source.footprint.as_ref())?;
            let symbol_bytes = read_input(symbol, "symbol")?;
            if reda_import_easyeda::sniff(&symbol_bytes) {
                Ok(Read::EasyedaPair(symbol, footprint))
            } else {
                Ok(Read::Kicad(KicadFiles::pair(symbol, footprint)?))
            }
        }
    }
}

/// One part, made and ready to write.
struct Made {
    symbol: Symbol,
    footprint: Footprint,
    part: Part,
    /// The STEP text of each Model the Footprint's Bodies place, by hash.
    models: Vec<(ModelHash, Arc<[u8]>, ModelInfo)>,
    warnings: Vec<String>,
    report: Option<EasyedaReport>,
    /// A KiCad footprint's models: what was found, refused or left out.
    kicad_models: Vec<KicadModel>,
}

/// The registered Library `uuid`, if it may be written to.
fn target(index: &LibraryIndex, uuid: Uuid) -> Result<&Library, CommandError> {
    let library = index
        .library(uuid)
        .ok_or_else(|| CommandError::not_found(format!("no registered Library has UUID {uuid}")))?;
    if let Some(why) = library.origin.read_only() {
        return Err(CommandError::rejected(format!(
            "{why}; import into your own Library"
        )));
    }
    Ok(library)
}

/// The Library index with the session's Models, so the check finds the Models an
/// import embeds.
struct WithModels<'a> {
    index: &'a LibraryIndex,
    models: &'a DiskParts,
}

impl Elements for WithModels<'_> {
    fn symbol(&self, uuid: Uuid) -> Option<&Symbol> {
        self.index.symbol(uuid)
    }

    fn footprint(&self, uuid: Uuid) -> Option<&Footprint> {
        self.index.footprint(uuid)
    }

    fn parts(&self) -> Vec<&Part> {
        self.index.parts().map(|(_, part)| part).collect()
    }

    fn model(&self, model: &ModelUse) -> Option<ModelInfo> {
        self.models.model_info(model)
    }
}

fn notice(session: &Session) -> Option<String> {
    match &session.user_dirs {
        None => Some(VENDOR_TERMS_NOTICE.to_owned()),
        Some(dirs) if state::read(dirs).vendor_terms_notice_shown => None,
        Some(dirs) => {
            // Failing to remember only means the notice comes again next time.
            let _ = state::update(dirs, |s| s.vendor_terms_notice_shown = true);
            Some(VENDOR_TERMS_NOTICE.to_owned())
        }
    }
}

/// `value` with every `uuid` field taken out, at any depth.
fn without_uuids(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            map.remove("uuid");
            map.values_mut().for_each(without_uuids);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(without_uuids),
        _ => {}
    }
}

/// Whether two Footprints are the same but for their UUIDs, as two devices that share a
/// footprint make them.
fn same_footprint(a: &Footprint, b: &Footprint) -> bool {
    let plain = |f: &Footprint| {
        let mut value = serde_json::to_value(f).ok()?;
        without_uuids(&mut value);
        Some(value)
    };
    plain(a).is_some_and(|a| Some(a) == plain(b))
}

/// One element file to write, and which part of the import it is for.
struct Planned {
    made: usize,
    path: PathBuf,
    bytes: Vec<u8>,
}

/// Writes each of `made` into Library `library`: their Models first, then each part's
/// Symbol, Footprint and Part. A later part whose Footprint is the same as an earlier
/// one's under the same name shares it. Refuses before anything is written if an element
/// file exists, or two parts would write the same one. Then checks what is now on disk.
fn write(
    cx: &mut Context<'_>,
    library: Uuid,
    mut made: Vec<Made>,
) -> Result<ImportPartResult, CommandError> {
    let session = cx.session()?;
    let index = scan_registered(session);
    let library = target(&index, library)?;
    let path_of = |kind: ElementKind, name: &str| {
        library
            .root
            .join(kind.folder())
            .join(format!("{name}.{}", kind.extension()))
    };
    let encode = |r: Result<Vec<u8>, _>| {
        r.map_err(|e| CommandError::internal(format!("could not encode an element: {e}")))
    };
    // Which earlier part's Footprint each part shares, if any.
    let shares: Vec<Option<usize>> = (0..made.len())
        .map(|i| {
            (0..i).find(|&j| {
                made[j].footprint.name == made[i].footprint.name
                    && same_footprint(&made[j].footprint, &made[i].footprint)
            })
        })
        .collect();
    for (i, shared) in shares.iter().enumerate() {
        if let Some(j) = *shared {
            let footprint = made[j].footprint.uuid;
            made[i].part.footprints = vec![footprint];
            made[i].footprint.uuid = footprint;
        }
    }
    let mut planned: Vec<Planned> = Vec::new();
    for (i, m) in made.iter().enumerate() {
        let mut plan = |kind: ElementKind, name: &str, bytes| -> Result<(), CommandError> {
            planned.push(Planned {
                made: i,
                path: path_of(kind, name),
                bytes: encode(bytes)?,
            });
            Ok(())
        };
        plan(ElementKind::Symbol, &m.symbol.name, write_symbol(&m.symbol))?;
        if shares[i].is_none() {
            plan(
                ElementKind::Footprint,
                &m.footprint.name,
                write_footprint(&m.footprint),
            )?;
        }
        plan(ElementKind::Part, &m.part.name, write_part(&m.part))?;
    }
    for (n, file) in planned.iter().enumerate() {
        if let Some(other) = planned[..n].iter().find(|p| p.path == file.path) {
            return Err(CommandError::rejected(format!(
                "the parts {} and {} would both write {}; nothing was imported. Import them \
                 one at a time, giving one another name",
                made[other.made].part.name,
                made[file.made].part.name,
                file.path.display()
            )));
        }
        if file.path.exists() {
            return Err(CommandError::rejected(format!(
                "{} already exists; nothing was imported",
                file.path.display()
            )));
        }
    }
    let root = library.root.clone();
    let mut models_written = Vec::new();
    for m in &made {
        let texts: BTreeMap<&str, Arc<[u8]>> = m
            .models
            .iter()
            .map(|(hash, text, _)| (hash.as_str(), text.clone()))
            .collect();
        models_written.push(crate::models::embed(
            &root,
            &Wanted::steps(texts.keys().copied()),
            &|hash| texts.get(hash).cloned(),
        )?);
    }
    for file in &planned {
        let write = |path: &Path| -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            write_atomic(path, &file.bytes)
        };
        write(&file.path).map_err(|e| {
            CommandError::internal(format!("could not write {}: {e}", file.path.display()))
        })?;
    }
    for m in &made {
        for (hash, text, info) in &m.models {
            cx.keep_model(hash, text.clone(), *info);
        }
    }

    // Check what is now on disk, as the Library will be read from now on: each part's
    // elements, a shared Footprint with the part that wrote it.
    let session = cx.session()?;
    let index = scan_registered(session);
    let disk = DiskParts::new(session);
    let elements = WithModels {
        index: &index,
        models: &disk,
    };
    let severities = crate::preferences::library_severities(session);
    let notice = notice(session);
    let parts = made
        .into_iter()
        .zip(models_written)
        .enumerate()
        .map(|(i, (m, models))| {
            let mut checked = vec![LibraryElement::Symbol(m.symbol.clone())];
            if shares[i].is_none() {
                checked.push(LibraryElement::Footprint(m.footprint.clone()));
            }
            checked.push(LibraryElement::Part(m.part.clone()));
            let violations = checked
                .iter()
                .flat_map(|e| check(&elements, e, &severities))
                .collect();
            ImportedPart {
                symbol: m.symbol.uuid,
                footprint: m.footprint.uuid,
                part: m.part.uuid,
                files: planned
                    .iter()
                    .filter(|p| p.made == i)
                    .map(|p| p.path.clone())
                    .collect(),
                models,
                provenance: *m.part.provenance.clone().expect("imports record it"),
                warnings: m.warnings,
                report: m.report,
                kicad_models: m.kicad_models,
                violations,
            }
        })
        .collect();
    Ok(ImportPartResult { parts, notice })
}

/// The folder `path` is in.
fn folder(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new(""))
}

/// The `import.kicad_3d_models_dir` Preference of the session's user (its auto-detected
/// default with no per-user folder); `None` when blank.
fn kicad_3d_models_dir(session: &Session) -> Option<PathBuf> {
    let dir = crate::preferences::current(session.user_dirs.as_ref())
        .import
        .kicad_3d_models_dir;
    (!dir.trim().is_empty()).then(|| PathBuf::from(dir))
}

/// Refuses `footprint` for files that are not a vendor zip or folder.
fn no_footprint_pick(footprint: Option<&String>) -> Result<(), CommandError> {
    match footprint {
        Some(_) => Err(CommandError::invalid_params(
            "/footprint",
            "`footprint` picks one of the footprints in a vendor zip or folder",
        )),
        None => Ok(()),
    }
}

fn kicad(
    cx: &mut Context<'_>,
    p: &ImportPartParams,
    files: KicadFiles,
) -> Result<Made, CommandError> {
    if let Some(key) = p.models.keys().next() {
        return Err(CommandError::invalid_params(
            &format!("/models/{key}"),
            "`models` places EasyEDA parts' Models; a KiCad footprint names its own",
        ));
    }
    if p.devices.is_some() {
        return Err(CommandError::invalid_params(
            "/devices",
            "`devices` picks devices in an EasyEDA file; `symbol` picks one of a KiCad \
             symbol file's",
        ));
    }
    let options = ImportOptions {
        symbol: p.symbol.clone(),
        name: p.name.clone(),
        service: p.service,
    };
    let mut imported = import(&files.symbol, &files.footprint, &options, &mut || {
        cx.new_id()
    })
    .map_err(|e| files.error(&e))?;
    let models_dir = kicad_3d_models_dir(cx.session()?);
    let search = kicad::Search {
        footprint_file: &files.footprint_file,
        models_dir: models_dir.as_deref(),
        input: &files.input,
    };
    let attached = kicad::attach(
        cx,
        &imported.models,
        &search,
        &mut imported.footprint.bodies,
    );
    // KiCad has no height field: the Model Bodies brought along give it, as EasyEDA's
    // placed Model does.
    let info = |model: &ModelUse| {
        attached
            .models
            .iter()
            .find(|(hash, ..)| *hash == model.model)
            .map(|(.., info)| *info)
    };
    if let Some(top) = imported.footprint.bodies_top(&info) {
        imported.footprint.height = Some(top);
    }
    imported.warnings.extend(attached.warnings);
    Ok(Made {
        symbol: imported.symbol,
        footprint: imported.footprint,
        part: imported.part,
        models: attached.models,
        warnings: imported.warnings,
        report: None,
        kicad_models: attached.report,
    })
}

/// Reading each file the params name.
fn import_files(params: &serde_json::Value) -> Vec<reda_command::Need> {
    let mut needs = reda_command::Need::reads(params, &["file", "footprint_file", "symbol_file"]);
    needs.extend(reda_command::Need::reads_each(params, "models"));
    needs
}

impl Command for ImportPart {
    const META: Meta = Meta {
        id: "library.import_part",
        title: "Import Part",
        description: "Imports a part into a registered Library as a Symbol, a Footprint and \
                      a Part: a KiCad 6+ symbol (`.kicad_sym`) and footprint (`.kicad_mod`) \
                      as vendor download services provide them, loose or in the vendor's \
                      zip or folder (found inside by content), or EasyEDA/LCSC files (an \
                      EasyEDA Std editor `.json` or `.zip`, a saved LCSC bundle, a Pro v2 \
                      `.epro` or `.elibz`, a Pro v3 `.epro2` or `.elibz2`, or a loose Std \
                      symbol and footprint or Pro `.esym` and `.efoo`), told apart by \
                      content. A library or project holding several devices imports the \
                      ones ticked in `devices`, each as its own Part; parts whose files \
                      share a footprint share its Footprint. Pins bind to Pads by \
                      number; MPN, manufacturer, datasheet and supplier attributes map onto \
                      the Part's fields, and the rest become free-form fields. A KiCad \
                      footprint's 3D models become Model Bodies as KiCad places them; a \
                      STEP file in a vendor zip or folder that no footprint names is placed \
                      at zero offset, with a note. An EasyEDA \
                      part's STEP Model, found beside the input or in its zip by title or \
                      UUID, or given in `models`, becomes a Model Body placed as EasyEDA \
                      places it; its report lists what was dropped, the Courtyard made, \
                      where `height` came from and any missing Model. Each element records \
                      the source service, its terms URL and any copyright lines. Existing \
                      files are never overwritten. The Library check runs on the result.",
        category: "library",
        icon: "library_import",
        kind: Kind::File,
    };
    type Params = ImportPartParams;
    type Output = ImportPartResult;

    fn paths(&self) -> &'static [&'static str] {
        &["file", "symbol_file", "footprint_file", "models"]
    }

    fn needs(&self, params: &serde_json::Value) -> Vec<reda_command::Need> {
        let mut needs = vec![reda_command::Need::own(reda_command::Permission::FileWrite)];
        needs.extend(import_files(params));
        needs
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ImportPartParams,
    ) -> Result<ImportPartResult, CommandError> {
        // Refuse a bad Library before reading anything.
        {
            let session = cx.session()?;
            target(&scan_registered(session), p.library)?;
        }
        let source = p.source();
        let inputs = source.inputs();
        let made = match read(&source, &inputs)? {
            Read::Kicad(files) => vec![kicad(cx, &p, files)?],
            Read::EasyedaFile(file) => easyeda::import_file(cx, &p, &inputs, file)?,
            Read::EasyedaPair(symbol, footprint) => {
                easyeda::import_pair(cx, &p, &inputs, symbol, footprint)?
            }
        };
        write(cx, p.library, made)
    }
}

pub struct ImportPartPreview;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportPartPreviewParams {
    /// One file or folder holding a whole part, or a library or project of several: a
    /// vendor zip or folder holding a KiCad symbol and footprint (as SnapMagic, Ultra
    /// Librarian and SamacSys hand them out), an EasyEDA Std editor source (`.json` or
    /// `.zip`), a saved LCSC part bundle, an EasyEDA Pro v2 project (`.epro`) or library
    /// (`.elibz`), or a Pro v3 project (`.epro2`) or library (`.elibz2`), recognised by
    /// content, not extension. Give this, or `symbol_file` with `footprint_file`.
    #[serde(default)]
    pub file: Option<PathBuf>,
    /// The symbol of a pair: a KiCad 6 or later `.kicad_sym` (version 20210619 or
    /// later), or a loose EasyEDA Std symbol or Pro `.esym`.
    #[serde(default)]
    pub symbol_file: Option<PathBuf>,
    /// The footprint of a pair: a KiCad `.kicad_mod` (`(footprint …)` or legacy
    /// `(module …)`), or a loose EasyEDA Std footprint or Pro `.efoo`.
    #[serde(default)]
    pub footprint_file: Option<PathBuf>,
    /// STEP files (`.step`, `.stp`, `.stpz`) for the parts' 3D models, by part: the key
    /// the preview gives each part (its LCSC number, else its title). A file given here
    /// wins over one found beside the input or in its zip.
    #[serde(default)]
    pub models: BTreeMap<String, PathBuf>,
    /// Which symbol of a `.kicad_sym`, or a vendor zip or folder, holding several.
    #[serde(default)]
    pub symbol: Option<String>,
    /// Which footprint of a vendor zip or folder holding several, by name; by default the
    /// one the symbol's `Footprint` property names.
    #[serde(default)]
    pub footprint: Option<String>,
}

impl ImportPartPreviewParams {
    fn inputs(&self) -> ImportInputs {
        ImportInputs {
            file: self.file.clone(),
            symbol_file: self.symbol_file.clone(),
            footprint_file: self.footprint_file.clone(),
            models: self.models.clone(),
        }
    }
}

/// The reader an import's files go to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Reader {
    Kicad,
    Easyeda,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ImportPartPreviewResult {
    pub reader: Reader,
    /// Each part the files hold, in file order.
    pub parts: Vec<PreviewPart>,
}

impl Command for ImportPartPreview {
    const META: Meta = Meta {
        id: "library.import_part.preview",
        title: "Preview Part Import",
        description: "Reads the files `library.import_part` would import and lists the parts \
                      they hold, writing nothing: each part's key (for `devices` and `models`), name, \
                      footprint and LCSC number, and its 3D model's title with the STEP file \
                      matched beside the input or in its zip, the file given in `models`, or \
                      none found; for KiCad files (loose, or in a vendor zip or folder), \
                      each 3D model the footprint names and how its file was found, and any \
                      STEP file in the zip or folder that no footprint names.",
        category: "library",
        icon: "library_import",
        kind: Kind::File,
    };
    type Params = ImportPartPreviewParams;
    type Output = ImportPartPreviewResult;

    fn paths(&self) -> &'static [&'static str] {
        &["file", "symbol_file", "footprint_file", "models"]
    }

    fn needs(&self, params: &serde_json::Value) -> Vec<reda_command::Need> {
        let mut needs = vec![reda_command::Need::own(reda_command::Permission::Read)];
        needs.extend(import_files(params));
        needs
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ImportPartPreviewParams,
    ) -> Result<ImportPartPreviewResult, CommandError> {
        let models_dir = kicad_3d_models_dir(cx.session()?);
        preview(&p, models_dir.as_deref())
    }
}

/// What `library.import_part.preview` gives for `p`: the files read, nothing written and
/// no UUID drawn, so a dialog can list the parts and their Models as the user picks files.
/// `kicad_3d_models_dir` is the `import.kicad_3d_models_dir` Preference, which KiCad
/// model paths' variables resolve to.
pub fn preview(
    p: &ImportPartPreviewParams,
    kicad_3d_models_dir: Option<&Path>,
) -> Result<ImportPartPreviewResult, CommandError> {
    let inputs = p.inputs();
    let parts = match read(p, &inputs)? {
        Read::Kicad(files) => return kicad_preview(p, &files, kicad_3d_models_dir),
        Read::EasyedaFile(file) => easyeda::preview_file(&inputs, file)?,
        Read::EasyedaPair(symbol, footprint) => easyeda::preview_pair(&inputs, symbol, footprint)?,
    };
    Ok(ImportPartPreviewResult {
        reader: Reader::Easyeda,
        parts,
    })
}

fn kicad_preview(
    p: &ImportPartPreviewParams,
    files: &KicadFiles,
    models_dir: Option<&Path>,
) -> Result<ImportPartPreviewResult, CommandError> {
    let options = ImportOptions {
        symbol: p.symbol.clone(),
        ..ImportOptions::default()
    };
    // The preview's elements are thrown away, so their UUIDs need only be distinct.
    let mut next = 0u128;
    let mut new_id = || {
        next += 1;
        Uuid::from_u128(next)
    };
    let imported = import(&files.symbol, &files.footprint, &options, &mut new_id)
        .map_err(|e| files.error(&e))?;
    let search = kicad::Search {
        footprint_file: &files.footprint_file,
        models_dir,
        input: &files.input,
    };
    let kicad_models = kicad::preview(&imported.models, &search);
    Ok(ImportPartPreviewResult {
        reader: Reader::Kicad,
        parts: vec![PreviewPart {
            key: imported.part.name.clone(),
            name: imported.part.name,
            footprint: imported.footprint.name,
            lcsc: None,
            model: None,
            kicad_models,
        }],
    })
}
