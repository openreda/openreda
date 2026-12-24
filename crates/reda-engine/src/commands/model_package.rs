//! `model.package.check`: reads one of REDA's own Models from its folder and says what is
//! in it and what is wrong with it.
//! It needs no Project, Library, network or STEP, and changes nothing.
//! `model.package.build` makes one from a script's Model description,
//! and
//! `model.package.export_step` writes one as an exact STEP, read back before it replaces
//! a file.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use reda_3d::{Proofs, print_faces};
use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, Need, Registry, Unavailable,
};
use reda_model::Uuid;
use reda_output::{ModelStepInput, StepCompression, model_step};
use reda_package::author;
use reda_package::geometry::Shape;
use reda_package::records::{Configuration, Variant};
use reda_package::{
    Bounds, Issue, IssueKind, Package, PackageFiles, Reading, read_dir, sha256_hex,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::fs::{flush, folder, process_id, write_atomic};
use crate::part_print;

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(CheckPackage);
    registry.add(ExportPackageStep);
    registry.add(BuildPackage);
}

pub struct CheckPackage;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckPackageParams {
    /// The Model's folder: the one that holds its `package.json`.
    pub path: PathBuf,
    /// The Named configuration whose occurrences and contacts are listed. Left out, the first.
    #[serde(default)]
    pub configuration: Option<Uuid>,
    /// The finish the regions are listed in. Left out, the base one.
    #[serde(default)]
    pub finish: Option<Uuid>,
}

/// What a check found.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageChecked {
    /// Whether REDA takes the package: nothing in `issues` is `invalid` or `unsupported`.
    pub accepted: bool,
    /// Everything found, in the order it was checked.
    pub issues: Vec<PackageIssue>,
    /// What is in the package. Left out when it isn't accepted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<PackageContent>,
}

/// One finding.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageIssue {
    /// The rule, such as `geometry.profile`. Stable, so a script can act on it.
    pub code: String,
    /// `invalid` (it breaks the format), `unsupported` (this REDA doesn't know it),
    /// `inconclusive` (neither proved nor disproved) or `warning` (seldom meant). The last
    /// two refuse nothing.
    pub kind: String,
    /// The file in the package's folder.
    pub file: String,
    /// The UUID of the row it is about, when it is about one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row: Option<String>,
    /// The JSON pointer to the value, inside the row when there is one.
    pub path: String,
    pub message: String,
}

impl From<&Issue> for PackageIssue {
    fn from(i: &Issue) -> PackageIssue {
        PackageIssue {
            code: i.code.as_str().to_owned(),
            kind: match i.kind {
                IssueKind::Invalid => "invalid",
                IssueKind::Unsupported => "unsupported",
                IssueKind::Inconclusive => "inconclusive",
                IssueKind::Warning => "warning",
            }
            .to_owned(),
            file: i.file.clone(),
            row: i.row.clone(),
            path: i.path.clone(),
            message: i.message.clone(),
        }
    }
}

/// What a valid package holds. Lengths are in nm.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageContent {
    pub id: Uuid,
    /// The format of the package: 1 or 2.
    pub format: u8,
    /// The format of its evidence and finishes, which always agree.
    pub evidence_format: u8,
    /// The digest of `package.json`: which revision of the shape this is.
    pub revision: String,
    /// The capabilities a reader needs.
    pub required: Vec<String>,
    /// The digest of each of the other six Documents, by table.
    pub digests: BTreeMap<String, String>,
    /// Its Named configurations.
    pub configurations: Vec<PackageConfiguration>,
    /// Its finishes besides the base one.
    pub finishes: Vec<PackageFinish>,
    /// The configuration the rest is listed in.
    pub configuration: Uuid,
    /// Each solid, once however often it is placed.
    pub solids: Vec<PackageSolid>,
    pub contacts: Vec<PackageContact>,
    pub resources: Vec<PackageResource>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageConfiguration {
    pub id: Uuid,
    pub name: String,
    /// The box around it. Left out when a solid can't be measured yet; `issues` says so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<PackageBounds>,
}

/// A box in the Model's coordinates, in nm.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageBounds {
    pub min: [i64; 3],
    pub max: [i64; 3],
    pub size: [i64; 3],
    /// Whether every side is the exact extent; else it is rounded outwards to whole nm.
    pub exact: bool,
}

impl From<Bounds> for PackageBounds {
    fn from(b: Bounds) -> PackageBounds {
        PackageBounds {
            min: b.min,
            max: b.max,
            size: b.size(),
            exact: b.exact,
        }
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageFinish {
    pub id: Uuid,
    /// The digest of its record.
    pub digest: String,
    /// The order code it is for, in format 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<String>,
    /// The Part it is for, in format 2.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<Uuid>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageSolid {
    pub id: Uuid,
    /// `prism`, `cylinder`, `brep`, `roundSweep` or `traceExtrusion`.
    pub kind: String,
    /// The radius of a cylinder, as written.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radius: Option<i64>,
    /// How far a prism or cylinder reaches along its own Z.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth: Option<i64>,
    /// Each place the configuration puts it.
    pub occurrences: Vec<PackageOccurrence>,
    /// The regions of its surface and the print on it.
    pub regions: Vec<PackageRegion>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageOccurrence {
    /// The occurrences from a root down to the one that places the solid.
    pub path: Vec<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<PackageBounds>,
    /// Where the finish has a region in another material: the material by region. Empty when
    /// it finishes none here.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub finishes: BTreeMap<Uuid, Uuid>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageRegion {
    pub id: Uuid,
    /// Its `scope`, such as `all` or `halfspace`.
    pub scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Its own material; none for a layout or a sequence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub material: Option<Uuid>,
    /// What that material is made of, such as `tin-plate`, when it says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageContact {
    pub id: Uuid,
    pub number: String,
    /// The occurrences from a root down to the solid it is on.
    pub path: Vec<Uuid>,
    /// The region of that solid it is on, and what the region is for when it says.
    pub region: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Where it touches the board, in the Model's coordinates.
    pub seat: [f64; 3],
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageResource {
    pub hash: String,
    pub mime: String,
    pub bytes: u64,
}

impl Command for CheckPackage {
    const META: Meta = Meta {
        id: "model.package.check",
        title: "Check Model Package",
        description: "Reads one of REDA's own Models from its folder and checks it whole: \
                      its files, digests, references, geometry, contacts and finishes, \
                      and whether solids run into each other, which is a warning. \
                      Returns whether REDA takes it, every issue with a stable code and the \
                      file, row and value it is about, and, for a valid one, its \
                      configurations with their exact sizes, solids, regions and contacts. \
                      Needs no Project, Library or network, and changes nothing.",
        category: "library",
        icon: "footprint_edit",
        kind: Kind::Query,
    };
    type Params = CheckPackageParams;
    type Output = PackageChecked;

    /// Always: it reads a folder, not the Project other queries ask for.
    fn available(&self, _: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        Ok(())
    }

    fn run(
        &self,
        _: &mut Context<'_>,
        p: CheckPackageParams,
    ) -> Result<PackageChecked, CommandError> {
        let reading = read_folder(&p.path)?.with_overlaps();
        let package = match &reading.package {
            Some(package) => {
                let configuration = (package.configuration(p.configuration))
                    .map_err(|e| CommandError::not_found(e.message))?;
                let finish =
                    (package.variant(p.finish)).map_err(|e| CommandError::not_found(e.message))?;
                Some(content(package, configuration, finish))
            }
            None => None,
        };
        Ok(PackageChecked {
            accepted: package.is_some(),
            issues: reading.issues.iter().map(PackageIssue::from).collect(),
            package,
        })
    }
}

fn read_folder(folder: &Path) -> Result<Reading, CommandError> {
    there(folder)?;
    Ok(read_dir(folder))
}

fn there(folder: &Path) -> Result<(), CommandError> {
    put_right(folder);
    match folder.is_dir() {
        true => Ok(()),
        false => Err(CommandError::not_found(format!(
            "there is no folder {}",
            folder.display()
        ))),
    }
}

/// The package in `folder`, or a `rejected` error with its first refusal and how many
/// more there are. A shape that `proofs` have isn't proved again.
pub(crate) fn accepted(folder: &Path, proofs: &Proofs) -> Result<Package, CommandError> {
    accepted_with_files(folder, proofs).map(|(package, _)| package)
}

/// As [`accepted`], with the very bytes that were checked.
pub(crate) fn accepted_with_files(
    folder: &Path,
    proofs: &Proofs,
) -> Result<(Package, PackageFiles), CommandError> {
    there(folder)?;
    let (reading, files) = proofs.read_dir(folder);
    Ok((taken(reading)?, files))
}

fn taken(reading: Reading) -> Result<Package, CommandError> {
    let refusals: Vec<String> = reading.refusals().map(ToString::to_string).collect();
    reading.package.ok_or_else(|| {
        let first = refusals.first().map_or("it isn't valid", String::as_str);
        let more = match refusals.len() {
            0 | 1 => String::new(),
            n => format!(" (and {} more; run model.package.check)", n - 1),
        };
        CommandError::rejected(format!("REDA doesn't take this package: {first}{more}"))
    })
}

pub struct ExportPackageStep;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportPackageStepParams {
    /// The Model's folder: the one that holds its `package.json`.
    pub path: PathBuf,
    /// The file to write: `.step` or `.stp` for text, `.stpz` for gzip.
    pub file: PathBuf,
    /// The Named configuration to write. Left out, the first.
    #[serde(default)]
    pub configuration: Option<Uuid>,
    /// The finish it is written in. Left out, the base one.
    #[serde(default)]
    pub finish: Option<Uuid>,
    /// The Model's name in the file. Left out, the file's name without its extension.
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageStepExported {
    /// The file written.
    pub file: PathBuf,
    pub bytes: usize,
    pub sha256: String,
    /// Whether repeated solids are one product placed several times, which is done where
    /// it makes the file smaller.
    pub shared: bool,
    /// How many solids the file defines.
    pub definitions: usize,
    /// How many it places.
    pub occurrences: usize,
    /// The furthest a decimal moved an authored point, in nm. Over zero only for a solid
    /// whose `allowanceNm` lets it.
    pub movement: f64,
    /// The furthest anything read back from the file was from the exact Model, in nm.
    pub drift: f64,
    /// The Model's contacts as they were found in the file, by their occurrences there.
    pub contacts: Vec<PackageStepContact>,
    /// What the file can't show, such as a finish that covers part of a face.
    pub notes: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageStepContact {
    pub id: Uuid,
    pub number: String,
    /// The occurrences from a root down to the solid it is on. The file names each use of
    /// a product so.
    pub path: Vec<Uuid>,
    /// Where the file puts its seat, in the Model's coordinates, in nm.
    pub seat: [f64; 3],
}

impl Command for ExportPackageStep {
    const META: Meta = Meta {
        id: "model.package.export_step",
        title: "Export Model Package as STEP",
        description: "Writes one of REDA's own Models as an AP214 STEP in mm: its exact \
                      planes, cylinders, cones, spheres and rings, as an assembly of its \
                      occurrences in their finishes' colours. Solids that repeat are shared \
                      when that makes the file smaller. The final bytes are read back and \
                      held against the package (places, orientation, sizes, volume, colours \
                      and the seat of every contact) before the file is replaced; if anything fails, the old file stays. A \
                      solid REDA hasn't proved sound, or can't write exactly, is refused \
                      with the reason. Needs no Project, Library or network.",
        category: "library",
        icon: "export_step",
        kind: Kind::File,
    };
    type Params = ExportPackageStepParams;
    type Output = PackageStepExported;

    fn paths(&self) -> &'static [&'static str] {
        &["file", "path"]
    }

    fn needs(&self, params: &serde_json::Value) -> Vec<Need> {
        let mut needs = Need::writes(params, &["file"]);
        needs.extend(Need::reads(params, &["path"]));
        needs
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ExportPackageStepParams,
    ) -> Result<PackageStepExported, CommandError> {
        let proofs = crate::mesh_cache::proofs(cx.user_dirs());
        let package = accepted(&p.path, &proofs)?;
        let configuration = (package.configuration(p.configuration))
            .map_err(|e| CommandError::not_found(e.message))?;
        let finish = (package.variant(p.finish)).map_err(|e| CommandError::not_found(e.message))?;
        let stem = p.file.file_stem().map(|s| s.to_string_lossy().into_owned());
        let name = (p.name.or(stem))
            .ok_or_else(|| CommandError::invalid_params("/file", "it has no file name"))?;
        let written = model_step(&ModelStepInput {
            package: &package,
            configuration,
            variant: finish,
            finishes: None,
            name: &name,
            version: cx.version(),
            compression: StepCompression::for_path(&p.file),
        })
        .map_err(CommandError::rejected)?;
        let failed = |e: std::io::Error| {
            CommandError::internal(format!("could not write {}: {e}", p.file.display()))
        };
        if let Some(folder) = p.file.parent() {
            std::fs::create_dir_all(folder).map_err(failed)?;
        }
        write_atomic(&p.file, &written.bytes).map_err(failed)?;
        Ok(PackageStepExported {
            bytes: written.bytes.len(),
            sha256: sha256_hex(&written.bytes),
            file: p.file,
            shared: written.shared,
            definitions: written.definitions,
            occurrences: written.occurrences,
            movement: written.movement,
            drift: written.drift,
            contacts: (written.contacts.into_iter())
                .map(|c| PackageStepContact {
                    id: c.id,
                    number: c.number,
                    path: c.path,
                    seat: c.seat,
                })
                .collect(),
            notes: written.notes,
        })
    }
}

pub struct BuildPackage;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BuildPackageParams {
    /// The Model description: a JSON file as the design notes says.
    pub description: PathBuf,
    /// The folder to write the package to. It is made when it isn't there. One that is
    /// must be empty or hold a package, which is replaced whole.
    pub path: PathBuf,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageBuilt {
    /// The folder written.
    pub path: PathBuf,
    /// The shape's UUID.
    pub id: Uuid,
    /// The digest of `package.json`.
    pub revision: String,
    /// The UUID of everything the description names, by name. A face is
    /// `<its solid>/<its name>`.
    pub ids: BTreeMap<String, Uuid>,
    /// The UUIDs the package that was replaced had and this one hasn't.
    pub dropped: Vec<Uuid>,
    /// The box of each configuration, by name.
    pub bounds: BTreeMap<String, PackageBounds>,
    /// What couldn't be proved, solids aside: an unproven solid is refused. And, as a
    /// `warning`, solids that run into each other.
    pub notes: Vec<PackageIssue>,
}

impl Command for BuildPackage {
    const META: Meta = Meta {
        id: "model.package.build",
        title: "Build Model Package",
        description: "Builds one of REDA's own Models in format 2 from a Model description: \
                      a JSON file in which a script names its exact solids, faces, \
                      occurrences, contacts, regions, materials and evidence. Every UUID \
                      follows from the shape's and the name, so another run, or one after \
                      adding a feature, keeps them. The package is checked whole, and each \
                      solid must be proved closed and sound, before the folder is replaced. \
                      Files in it that aren't of a package, such as notes, stay. \
                      A failure lists every fault by name and changes nothing. Needs no \
                      Project, Library or network.",
        category: "library",
        icon: "footprint_edit",
        kind: Kind::File,
    };
    type Params = BuildPackageParams;
    type Output = PackageBuilt;

    fn paths(&self) -> &'static [&'static str] {
        &["description", "path"]
    }

    fn needs(&self, params: &serde_json::Value) -> Vec<Need> {
        let mut needs = Need::writes(params, &["path"]);
        needs.extend(Need::reads(params, &["description"]));
        needs
    }

    fn run(
        &self,
        _: &mut Context<'_>,
        p: BuildPackageParams,
    ) -> Result<PackageBuilt, CommandError> {
        let file = &p.description;
        let text = std::fs::read(file)
            .map_err(|e| CommandError::not_found(format!("can't read {}: {e}", file.display())))?;
        let description: serde_json::Value = serde_json::from_slice(&text)
            .map_err(|e| CommandError::rejected(format!("{} isn't JSON: {e}", file.display())))?;
        let beside = file.parent().unwrap_or(Path::new(""));
        let built = author::build(&description, &|name| std::fs::read(beside.join(name))).map_err(
            |faults| {
                let lines: Vec<String> = faults.iter().map(ToString::to_string).collect();
                CommandError::rejected(format!("the package can't be built:\n{}", lines.join("\n")))
            },
        )?;
        let misplaced = part_print::misplaced(&built.package, &print_faces(&built.package));
        if !misplaced.is_empty() {
            let lines = misplaced.join("\n");
            return Err(CommandError::rejected(format!(
                "the package can't be built:\n{lines}"
            )));
        }
        let before = replaceable(&p.path)?;
        replace_folder(&p.path, &built.package.files).map_err(|e| {
            CommandError::internal(format!("could not write {}: {e}", p.path.display()))
        })?;
        let now = identities(&built.package);
        let package = &built.package;
        Ok(PackageBuilt {
            path: p.path,
            id: package.manifest.id,
            revision: package.revision.clone(),
            dropped: before.difference(&now).copied().collect(),
            bounds: (package.configurations.values())
                .filter_map(|c| Some((c.name.clone(), package.bounds(c).ok()?.into())))
                .collect(),
            notes: built.notes.iter().map(PackageIssue::from).collect(),
            ids: built.ids,
        })
    }
}

/// Every UUID of `package` that something may refer to.
fn identities(package: &Package) -> BTreeSet<Uuid> {
    let faces = package.geometry.values().flat_map(|g| match &g.shape {
        Shape::Brep(b) => b.shells.iter().flat_map(|s| &s.1).map(|f| f.id).collect(),
        _ => Vec::new(),
    });
    (package.geometry.keys())
        .chain(package.contacts.keys())
        .chain(package.configurations.keys())
        .chain(package.surfaces.keys())
        .chain(package.materials.keys())
        .chain(package.evidence.keys())
        .chain(package.variants.keys())
        .copied()
        .chain(faces)
        .collect()
}

/// The identities of the package in `folder`, when it is one that may be replaced.
pub(super) fn replaceable(folder: &Path) -> Result<BTreeSet<Uuid>, CommandError> {
    put_right(folder);
    let Ok(mut entries) = std::fs::read_dir(folder) else {
        return match folder.exists() {
            true => Err(CommandError::rejected(format!(
                "{} is there and isn't a folder",
                folder.display()
            ))),
            false => Ok(BTreeSet::new()),
        };
    };
    if entries.next().is_none() {
        return Ok(BTreeSet::new());
    }
    if !folder.join("package.json").is_file() {
        return Err(CommandError::rejected(format!(
            "{} holds something else than a package, so it isn't replaced",
            folder.display()
        )));
    }
    Ok(read_dir(folder)
        .package
        .as_ref()
        .map(identities)
        .unwrap_or_default())
}

/// The folder beside `folder` where its package waits while another takes its place.
fn aside(folder: &Path) -> Option<PathBuf> {
    let name = folder.file_name()?.to_string_lossy();
    Some(folder.with_file_name(format!(".{name}.old")))
}

/// Puts the package of `folder` back that a stopped [`replace_folder`] had moved aside.
fn put_right(folder: &Path) {
    if let Some(aside) = aside(folder) {
        // Without it there is no folder, and the caller says so.
        let _ = folder::recover(folder, &aside);
    }
}

/// Writes `files` beside `folder` and then puts them in its place, so it always holds one
/// whole package. What isn't a file of the format stays in the folder.
pub(super) fn replace_folder(folder: &Path, files: &PackageFiles) -> std::io::Result<()> {
    let no_name = || std::io::Error::other("the folder has no name");
    let aside = aside(folder).ok_or_else(no_name)?;
    let name = folder.file_name().ok_or_else(no_name)?.to_string_lossy();
    if let Some(parent) = folder.parent() {
        std::fs::create_dir_all(parent)?;
    }
    remove_staged(folder, &name);
    let staged = folder.with_file_name(format!(".{name}.{}{STAGED}", process_id()));
    let written = (files.write_to(&staged, false))
        .and_then(|()| flush(&all_files(&staged)?))
        .and_then(|()| match folder.is_dir() {
            true => folder::carry_over(folder, &staged, &PackageFiles::names),
            false => Ok(()),
        })
        .and_then(|()| folder::swap(&staged, folder, &aside));
    if written.is_err() {
        let _ = std::fs::remove_dir_all(&staged);
    }
    written
}

/// The end of the name of a folder that a package is written to.
const STAGED: &str = ".new";

/// Removes what stopped runs had begun to write for the folder `folder`, called `name`.
fn remove_staged(folder: &Path, name: &str) {
    let parent = match folder.parent() {
        Some(parent) if parent != Path::new("") => parent,
        _ => Path::new("."),
    };
    for entry in std::fs::read_dir(parent).into_iter().flatten().flatten() {
        let file = entry.file_name();
        let process = (file.to_str())
            .and_then(|f| f.strip_prefix(&format!(".{name}."))?.strip_suffix(STAGED));
        if process.is_some_and(|p| p.parse::<u32>().is_ok()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Every file below `folder`.
fn all_files(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        match entry.file_type()?.is_dir() {
            true => out.extend(all_files(&entry.path())?),
            false => out.push(entry.path()),
        }
    }
    Ok(out)
}

fn content(
    package: &Package,
    configuration: &Configuration,
    finish: Option<&Variant>,
) -> PackageContent {
    let mut solids: BTreeMap<Uuid, PackageSolid> = BTreeMap::new();
    for occurrence in package.occurrences(configuration) {
        let Some(shape) = package.solid(occurrence.solid) else {
            continue;
        };
        let solid = (solids.entry(occurrence.solid)).or_insert_with(|| {
            let (radius, depth) = match shape {
                Shape::Prism(s) => (None, Some(s.depth)),
                Shape::Cylinder(s) => (Some(s.radius), Some(s.depth)),
                _ => (None, None),
            };
            let regions = package.surfaces.values();
            PackageSolid {
                id: occurrence.solid,
                kind: shape.name().to_owned(),
                radius,
                depth,
                occurrences: Vec::new(),
                regions: (regions.filter(|r| r.solid == occurrence.solid))
                    .map(|r| PackageRegion {
                        id: r.id,
                        scope: r.scope.name().to_owned(),
                        role: r.role.clone(),
                        material: r.material,
                        kind: (r.material.and_then(|m| package.materials.get(&m)))
                            .and_then(|m| m.kind.clone()),
                    })
                    .collect(),
            }
        });
        let bound = finish.iter().flat_map(|v| &v.bindings);
        solid.occurrences.push(PackageOccurrence {
            bounds: package
                .solid_bounds(occurrence.solid, &occurrence.placement)
                .map(Into::into),
            finishes: (bound.filter(|b| b.state == configuration.id && b.path == occurrence.path))
                .map(|b| (b.region, b.material))
                .collect(),
            path: occurrence.path,
        });
    }
    let contacts = package.contacts.values().filter_map(|c| {
        let seat = c.seats.iter().find(|s| s.state == configuration.id)?;
        Some(PackageContact {
            id: c.id,
            number: c.number.clone(),
            path: seat.path.clone(),
            region: seat.region,
            role: (package.surfaces.get(&seat.region)).and_then(|r| r.role.clone()),
            seat: package.seat(seat)?,
        })
    });
    PackageContent {
        id: package.manifest.id,
        format: package.format,
        evidence_format: package.evidence_format,
        revision: package.revision.clone(),
        required: package.manifest.required.clone(),
        digests: package.manifest.files.clone(),
        configurations: (package.configurations.values())
            .map(|c| PackageConfiguration {
                id: c.id,
                name: c.name.clone(),
                bounds: package.bounds(c).ok().map(Into::into),
            })
            .collect(),
        finishes: (package.variants.values())
            .map(|v| PackageFinish {
                id: v.id,
                digest: package.variant_digests[&v.id].clone(),
                order: v.order.clone(),
                part: v.part,
            })
            .collect(),
        configuration: configuration.id,
        contacts: contacts.collect(),
        solids: solids.into_values().collect(),
        resources: (package.manifest.resources.iter())
            .map(|r| PackageResource {
                hash: r.hash.clone(),
                mime: r.mime.clone(),
                bytes: r.bytes,
            })
            .collect(),
    }
}
