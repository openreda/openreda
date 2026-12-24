//! Import part's KiCad models:
//! each `(model …)` entry of the `.kicad_mod` becomes a Model Body with KiCad's offset and
//! rotation, once its STEP file is found and passes the attach checks.
//!
//! The file is looked for in this order, each step trying the name as written and, for a
//! VRML (`.wrl`, `.wrz`) reference, the same name as STEP in KiCad's order
//! ([`reda_import_kicad::candidates`]):
//!
//! 1. the path as written, if it is absolute once KiCad's model path variables are
//!    resolved to the `import.kicad_3d_models_dir` Preference;
//! 2. the path relative to the `.kicad_mod`;
//! 3. a file of the same name in the input ([`Input`]: beside the two files for a loose
//!    pair; a zip or folder lists its files);
//! 4. a `*.3dshapes` folder beside the `.kicad_mod`, or beside its `.pretty` folder, as
//!    KiCad's own libraries are laid out: the folder the reference names first.
//!
//! A STEP file in a vendor zip or folder that no footprint in it names is attached too, at
//! zero offset and zero rotation (its origin on the Footprint origin), with a line in the
//! report: vendors such as Ultra Librarian ship Models that share the footprint's origin
//! and rotation without naming them in the footprint.
//!
//! A scale of 1 is the usual case. A uniform scale is applied once to the Model's STEP
//! text, which is embedded scaled; any other scale cannot be shown by a rigid placement and
//! is reported, the Model placed unscaled. A STEP file swapped in for a VRML reference
//! takes no scale, as in KiCad's STEP export: the scale belongs to the VRML model. A model
//! hidden in KiCad is left out.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use reda_command::Context;
use reda_import_kicad::{FootprintModel, MODEL_DIR_VARS, ModelScale, candidates, expand};
use reda_model::{Body, ModelBody, ModelHash, ModelInfo};
use schemars::JsonSchema;
use serde::Serialize;

use crate::models;

/// What became of one model a KiCad footprint names.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct KicadModel {
    /// The file as the footprint names it; for a STEP file in a vendor zip or folder that
    /// no footprint names, its file name.
    pub reference: String,
    pub status: KicadModelStatus,
    /// The file found: a path, or the name of an entry in the input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Which step of the lookup found it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub found_by: Option<FoundBy>,
    /// A VRML reference, for which the STEP file of the same name was taken.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub swapped: bool,
    /// A scale other than 1, and whether it is applied to the Model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<ScaleNote>,
    /// Why the file was refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Where a KiCad model stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KicadModelStatus {
    /// Its STEP file was found (and, on import, attached).
    Found,
    /// No STEP file was found: the Footprint gets no Model Body for it.
    NotFound,
    /// The file found failed the attach checks.
    Refused,
    /// Hidden in KiCad, so left out.
    Hidden,
}

/// The lookup step that found a model's file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FoundBy {
    /// The path as written, absolute with its variables resolved.
    Path,
    /// The path as written, relative to the `.kicad_mod`.
    Relative,
    /// A file of the same name in the input.
    Input,
    /// A `*.3dshapes` folder beside the footprint.
    ShapesFolder,
    /// A STEP file in the vendor zip or folder that no footprint names, placed at zero
    /// offset.
    Unreferenced,
}

/// A model's scale other than 1.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
pub struct ScaleNote {
    /// The factors along the model's x, y and z, as written.
    pub factors: [f64; 3],
    /// Whether the Model is scaled by it. Not for a scale that differs between axes or is
    /// not positive, and not for a STEP file swapped in for a VRML model.
    pub applied: bool,
}

/// A file the input offers by name, beside the footprint's own folder.
#[derive(Clone, Debug)]
pub struct InputFile {
    /// Its name (an entry's path in a zip, or a path on disk), as the report shows it.
    pub name: String,
    pub source: Source,
}

/// Where a file's bytes are.
#[derive(Clone, Debug)]
pub enum Source {
    Path(PathBuf),
    Bytes(Arc<[u8]>),
}

/// The files the input holds, for step 3 of the lookup.
#[derive(Clone, Debug, Default)]
pub struct Input {
    pub files: Vec<InputFile>,
    /// For a vendor zip or folder: the model paths every footprint in it names, the one
    /// imported and any others. A STEP file in `files` that none of them names is attached
    /// at zero offset. `None` for a loose pair, whose neighbours are not one download.
    pub named: Option<Vec<String>>,
}

impl Input {
    /// The files directly in each of `folders` (not below them), for a loose pair.
    pub fn beside(folders: &[&Path]) -> Input {
        let mut files = Vec::new();
        for folder in folders {
            let Ok(entries) = std::fs::read_dir(folder) else {
                continue;
            };
            let mut found: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.path())
                .collect();
            found.sort();
            for path in found {
                if !files
                    .iter()
                    .any(|f: &InputFile| matches!(&f.source, Source::Path(p) if *p == path))
                {
                    files.push(InputFile {
                        name: path.display().to_string(),
                        source: Source::Path(path),
                    });
                }
            }
        }
        Input { files, named: None }
    }

    /// The STEP files of a vendor zip or folder that no footprint names and no model was
    /// found in (`found`, the files the lookup took), in the input's order.
    fn unreferenced(&self, found: &[String]) -> Vec<&InputFile> {
        let Some(named) = &self.named else {
            return Vec::new();
        };
        let names: Vec<String> = named
            .iter()
            .flat_map(|path| candidates(base_name(path)))
            .collect();
        self.files
            .iter()
            .filter(|f| is_step(&f.name))
            .filter(|f| {
                !names
                    .iter()
                    .any(|n| base_name(&f.name).eq_ignore_ascii_case(n))
            })
            .filter(|f| !found.contains(&f.name))
            .collect()
    }

    /// The first file whose base name is one of `names` (in their order), ignoring case.
    fn find(&self, names: &[String]) -> Option<&InputFile> {
        names.iter().find_map(|name| {
            self.files
                .iter()
                .find(|f| base_name(&f.name).eq_ignore_ascii_case(name))
        })
    }
}

/// Where to look for a footprint's models.
pub struct Search<'a> {
    /// The `.kicad_mod`.
    pub footprint_file: &'a Path,
    /// The `import.kicad_3d_models_dir` Preference; blank or `None` resolves nothing.
    pub models_dir: Option<&'a Path>,
    pub input: &'a Input,
}

/// Whether `name` is a STEP file by its extension, as Model files are named.
fn is_step(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [".step", ".stp", ".stpz", ".step.gz", ".stp.gz"]
        .iter()
        .any(|ext| name.ends_with(ext))
}

/// The last part of a path written with `/` or `\`.
fn base_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// A file found for a model.
struct Found {
    source: Source,
    /// The path, or the entry's name, as the report shows it.
    shown: String,
    by: FoundBy,
}

/// The first of `names` (in order) in `folder`, ignoring case.
fn in_folder(folder: &Path, names: &[String]) -> Option<PathBuf> {
    let entries: Vec<(String, PathBuf)> = std::fs::read_dir(folder)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
        .collect();
    names.iter().find_map(|name| {
        entries
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, p)| p.clone())
    })
}

/// The `*.3dshapes` folders beside the `.kicad_mod` and beside its folder, the one the
/// reference names first, then the one named after the `.pretty` folder, then the rest by
/// name.
fn shapes_folders(footprint_file: &Path, reference: &str) -> Vec<PathBuf> {
    let named = reference
        .rsplit(['/', '\\'])
        .nth(1)
        .filter(|d| d.to_ascii_lowercase().ends_with(".3dshapes"));
    let Some(folder) = footprint_file.parent() else {
        return Vec::new();
    };
    let pretty = folder
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".pretty"))
        .map(|stem| format!("{stem}.3dshapes"));
    let mut out = Vec::new();
    for parent in [Some(folder), folder.parent()].into_iter().flatten() {
        let Ok(entries) = std::fs::read_dir(parent) else {
            continue;
        };
        let mut found: Vec<(u8, String, PathBuf)> = entries
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                if !name.to_ascii_lowercase().ends_with(".3dshapes") {
                    return None;
                }
                let rank = if named.is_some_and(|n| n.eq_ignore_ascii_case(&name)) {
                    0
                } else if pretty.as_deref() == Some(name.as_str()) {
                    1
                } else {
                    2
                };
                Some((rank, name, e.path()))
            })
            .collect();
        found.sort();
        out.extend(found.into_iter().map(|(_, _, path)| path));
    }
    out
}

/// The model's file, by the lookup order.
fn find(model: &FootprintModel, search: &Search<'_>) -> Option<Found> {
    let dir = search
        .models_dir
        .map(|d| d.to_string_lossy().into_owned())
        .filter(|d| !d.trim().is_empty());
    let value = |name: &str| {
        MODEL_DIR_VARS
            .contains(&name)
            .then(|| dir.clone())
            .flatten()
    };
    let file = |path: PathBuf, by| Found {
        shown: path.display().to_string(),
        source: Source::Path(path),
        by,
    };
    if let Ok(written) = expand(&model.path, &value) {
        let written = if cfg!(windows) {
            written
        } else {
            written.replace('\\', "/")
        };
        let absolute = Path::new(&written).is_absolute();
        let folder = search.footprint_file.parent().unwrap_or(Path::new(""));
        for path in candidates(&written) {
            let (path, by) = if absolute {
                (PathBuf::from(path), FoundBy::Path)
            } else {
                (folder.join(path), FoundBy::Relative)
            };
            if path.is_file() {
                return Some(file(path, by));
            }
        }
    }
    let names = candidates(base_name(&model.path));
    if let Some(f) = search.input.find(&names) {
        return Some(Found {
            source: f.source.clone(),
            shown: f.name.clone(),
            by: FoundBy::Input,
        });
    }
    shapes_folders(search.footprint_file, &model.path)
        .iter()
        .find_map(|folder| in_folder(folder, &names))
        .map(|path| file(path, FoundBy::ShapesFolder))
}

/// The scale note for `model`, if its scale is not 1.
fn scale_note(model: &FootprintModel) -> Option<ScaleNote> {
    match model.scale_kind() {
        ModelScale::One => None,
        ModelScale::Uniform(_) => Some(ScaleNote {
            factors: model.scale,
            applied: !model.is_vrml(),
        }),
        ModelScale::Other => Some(ScaleNote {
            factors: model.scale,
            applied: false,
        }),
    }
}

/// Each model as the preview reports it: found or not (the files are not read), with its
/// swap and its scale; then a row per STEP file of a vendor zip or folder that no
/// footprint names.
pub fn preview(models: &[FootprintModel], search: &Search<'_>) -> Vec<KicadModel> {
    let mut rows = named(models, search);
    let found: Vec<String> = rows.iter().filter_map(|r| r.file.clone()).collect();
    rows.extend(
        search
            .input
            .unreferenced(&found)
            .into_iter()
            .map(|f| KicadModel {
                reference: base_name(&f.name).to_owned(),
                status: KicadModelStatus::Found,
                file: Some(f.name.clone()),
                found_by: Some(FoundBy::Unreferenced),
                swapped: false,
                scale: None,
                reason: None,
            }),
    );
    rows
}

/// The rows of the models the footprint names.
fn named(models: &[FootprintModel], search: &Search<'_>) -> Vec<KicadModel> {
    models
        .iter()
        .map(|model| {
            let mut row = KicadModel {
                reference: model.path.clone(),
                status: KicadModelStatus::Hidden,
                file: None,
                found_by: None,
                swapped: false,
                scale: scale_note(model),
                reason: None,
            };
            if model.hidden {
                return row;
            }
            match find(model, search) {
                Some(found) => {
                    row.status = KicadModelStatus::Found;
                    row.file = Some(found.shown);
                    row.found_by = Some(found.by);
                    row.swapped = model.is_vrml();
                }
                None => row.status = KicadModelStatus::NotFound,
            }
            row
        })
        .collect()
}

/// What attaching a footprint's models made.
pub struct Attached {
    /// The Models the new Bodies place: hash, STEP text and what meshing found.
    pub models: Vec<(ModelHash, Arc<[u8]>, ModelInfo)>,
    pub report: Vec<KicadModel>,
    /// A line per model that was not brought along as written: not found, refused,
    /// hidden, or its scale not applied; one per STEP file no footprint names, attached
    /// at zero offset or refused; and the attach checks' warnings.
    pub warnings: Vec<String>,
}

/// Finds, checks and embeds each of `models`, adding a Model Body to `bodies` for each one
/// that passes, in file order; then each STEP file of a vendor zip or folder that no
/// footprint names, at zero offset.
pub fn attach(
    cx: &mut Context<'_>,
    models: &[FootprintModel],
    search: &Search<'_>,
    bodies: &mut Vec<Body>,
) -> Attached {
    let mut out = Attached {
        models: Vec::new(),
        report: preview(models, search),
        warnings: Vec::new(),
    };
    for (model, row) in models.iter().zip(&mut out.report) {
        let name = &model.path;
        if model.hidden {
            out.warnings.push(format!(
                "the 3D model {name:?} is hidden in KiCad, so it was left out"
            ));
            continue;
        }
        let Some(found) = find(model, search) else {
            out.warnings.push(format!(
                "the 3D model {name:?} was not found, so the Footprint has no Model Body for \
                 it; set the KiCad 3D models folder in Preferences, or put the STEP file \
                 beside the footprint, and import again"
            ));
            continue;
        };
        let file_name = base_name(&found.shown).to_owned();
        let bytes = read(&found.source);
        let applied = row.scale.is_some_and(|s| s.applied);
        let bytes = bytes.and_then(|b| match model.scale_kind() {
            ModelScale::Uniform(factor) if applied => reda_3d::step::scaled(&b, factor)
                .map_err(|why| format!("{file_name} is not a STEP file: {why}")),
            _ => Ok(b.to_vec()),
        });
        let attached =
            bytes.and_then(|b| models::attach_bytes(&b, file_name.clone()).map_err(|e| e.message));
        let attached = match attached {
            Ok(a) => a,
            Err(why) => {
                row.status = KicadModelStatus::Refused;
                out.warnings
                    .push(format!("the 3D model {name:?} was refused: {why}"));
                row.reason = Some(why);
                continue;
            }
        };
        out.warnings
            .extend(attached.warnings.iter().map(|w| w.message.clone()));
        if let Some(scale) = row.scale {
            let [x, y, z] = scale.factors;
            out.warnings.push(if scale.applied {
                format!("the 3D model {file_name} was scaled by {x} as the footprint asks")
            } else if row.swapped {
                format!(
                    "the scale ({x}, {y}, {z}) of the VRML model {name:?} was not applied to \
                     {file_name}, as KiCad's STEP export does not apply it"
                )
            } else {
                format!(
                    "the 3D model {file_name} was placed unscaled: a Model Body cannot show \
                     the scale ({x}, {y}, {z})"
                )
            });
        }
        bodies.push(Body::Model(ModelBody {
            uuid: cx.new_id(),
            model: attached.hash.clone(),
            file_name: attached.file_name.clone(),
            offset: model.offset,
            rotation: model.rotation,
            material: None,
            native: None,
        }));
        out.models
            .push((attached.hash, attached.text, attached.info));
    }
    for row in out.report.iter_mut().skip(models.len()) {
        let Some(file) = search
            .input
            .files
            .iter()
            .find(|f| row.file.as_ref() == Some(&f.name))
        else {
            continue;
        };
        let file_name = base_name(&file.name).to_owned();
        let attached = read(&file.source)
            .and_then(|b| models::attach_bytes(&b, file_name.clone()).map_err(|e| e.message));
        let attached = match attached {
            Ok(a) => a,
            Err(why) => {
                row.status = KicadModelStatus::Refused;
                out.warnings.push(format!(
                    "the STEP file {}, which no footprint names, was refused: {why}",
                    file.name
                ));
                row.reason = Some(why);
                continue;
            }
        };
        out.warnings
            .extend(attached.warnings.iter().map(|w| w.message.clone()));
        out.warnings.push(format!(
            "the STEP file {}, which no footprint names, was attached at zero offset: its \
             origin on the Footprint origin, as vendors' Models usually are",
            file.name
        ));
        bodies.push(Body::Model(ModelBody {
            uuid: cx.new_id(),
            model: attached.hash.clone(),
            file_name: attached.file_name.clone(),
            offset: Default::default(),
            rotation: Default::default(),
            material: None,
            native: None,
        }));
        out.models
            .push((attached.hash, attached.text, attached.info));
    }
    out
}

/// The bytes of a file found for a model.
fn read(source: &Source) -> Result<Arc<[u8]>, String> {
    match source {
        Source::Path(path) => std::fs::read(path)
            .map(Arc::from)
            .map_err(|e| format!("cannot read {}: {e}", path.display())),
        Source::Bytes(bytes) => Ok(bytes.clone()),
    }
}
