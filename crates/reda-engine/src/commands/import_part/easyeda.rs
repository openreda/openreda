//! Import part's EasyEDA/LCSC path: read through `reda-import-easyeda`, then the user's
//! STEP Model found and attached (easyeda-import.md#model).
//!
//! No EasyEDA download holds the STEP, so it is looked for, in this order:
//!
//! 1. the file `models` gives for the part's key (picked);
//! 2. an entry of the input zip named `<3D Model Title>` or `<uuid>` with `.step`, `.stp`
//!    or `.stpz` (matched);
//! 3. such a file beside the input (matched).
//!
//! Without one the Footprint gets no Model Body and the report names the Model by its
//! title. The attach checks apply: a file that is not STEP is refused and reported.

use std::path::{Path, PathBuf};

use reda_command::{CommandError, Context, ErrorCode};
use reda_import_easyeda::{
    AttachedModel, Device, ImportOptions, Imported, Input, ModelStatus, import, read,
    read_pair_named,
};
use schemars::JsonSchema;
use serde::Serialize;

use super::{ImportInputs, ImportPartParams, Made, read_input};
use crate::models;

/// One part the files hold, as the preview lists it.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct PreviewPart {
    /// What `models` keys the part by: its LCSC number when the files give one, else
    /// its name.
    pub key: String,
    /// The Part's name.
    pub name: String,
    /// The Footprint's name.
    pub footprint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lcsc: Option<String>,
    /// The part's 3D model, when it names one (EasyEDA).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<PreviewModel>,
    /// A KiCad footprint's 3D models, in file order: each found (with the file and how),
    /// not found or hidden, with a VRML-to-STEP swap and a scale other than 1, which
    /// is applied when uniform and else mismatched.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kicad_models: Vec<super::KicadModel>,
}

/// A part's 3D model, and the STEP file that would place it.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct PreviewModel {
    /// The model's title in the EasyEDA files.
    pub title: String,
    /// `matched` (found beside the input or in its zip), `picked` (given in `models`) or
    /// `not_found`.
    pub status: ModelStatus,
    /// The file: a path, or the entry's name in the zip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// Where a part's STEP is.
enum Found {
    Path(PathBuf, ModelStatus),
    Entry(String, Vec<u8>),
    Nowhere,
}

/// The STEP file `device`'s model is found in: given in `models`, in the zip, or beside
/// the input in `folder`.
fn find(inputs: &ImportInputs, input: &Input, device: &Device, folder: &Path) -> Found {
    if let Some(path) = inputs.models.get(&device.key) {
        return Found::Path(path.clone(), ModelStatus::Picked);
    }
    let Some(model) = &device.model else {
        return Found::Nowhere;
    };
    if let Some(file) = input.model_file(model) {
        return Found::Entry(file.name.clone(), file.bytes.clone());
    }
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Found::Nowhere;
    };
    let mut matches: Vec<(usize, String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            model.matches_file_name(&name).then(|| {
                // The title before the UUID; then by name, so the choice is stable.
                let by_uuid = name.starts_with(&model.uuid) && !model.uuid.is_empty();
                (usize::from(by_uuid), name, e.path())
            })
        })
        .collect();
    matches.sort();
    match matches.into_iter().next() {
        Some((_, _, path)) => Found::Path(path, ModelStatus::Matched),
        None => Found::Nowhere,
    }
}

fn folder_of(file: &Path) -> PathBuf {
    file.parent().map(Path::to_path_buf).unwrap_or_default()
}

fn read_file(file: &Path) -> Result<Input, CommandError> {
    let bytes = read_input(file, "part")?;
    if !reda_import_easyeda::sniff(&bytes) {
        return Err(CommandError::rejected(format!(
            "{} is not an EasyEDA part file; a KiCad symbol file is imported with its \
             footprint file",
            file.display()
        )));
    }
    read(&bytes).map_err(|e| CommandError::rejected(format!("{}: {e}", file.display())))
}

fn read_loose(symbol: &Path, footprint: &Path) -> Result<Input, CommandError> {
    let symbol_bytes = read_input(symbol, "symbol")?;
    let footprint_bytes = read_input(footprint, "footprint")?;
    let name = |path: &Path| {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    read_pair_named(
        (&name(symbol), &symbol_bytes),
        (&name(footprint), &footprint_bytes),
    )
    .map_err(|e| CommandError::rejected(e.to_string()))
}

/// Refuses a `models` key no part has.
fn check_keys(inputs: &ImportInputs, input: &Input) -> Result<(), CommandError> {
    for key in inputs.models.keys() {
        if !input.devices.iter().any(|d| &d.key == key) {
            let keys: Vec<&str> = input.devices.iter().map(|d| d.key.as_str()).collect();
            return Err(CommandError::invalid_params(
                &format!("/models/{key}"),
                format!(
                    "no part has the key {key:?}; the files hold {}",
                    keys.join(", ")
                ),
            ));
        }
    }
    Ok(())
}

fn preview(inputs: &ImportInputs, input: &Input, folder: &Path) -> Vec<PreviewPart> {
    input
        .devices
        .iter()
        .map(|device| {
            let found = find(inputs, input, device, folder);
            let (status, file) = match found {
                Found::Path(path, status) => (status, Some(path.display().to_string())),
                Found::Entry(name, _) => (ModelStatus::Matched, Some(name)),
                Found::Nowhere => (ModelStatus::NotFound, None),
            };
            PreviewPart {
                key: device.key.clone(),
                name: device.title.clone(),
                footprint: device.footprint.clone(),
                lcsc: device.lcsc.clone(),
                model: device
                    .model
                    .as_ref()
                    .map(|m| m.title.clone())
                    .or_else(|| file.is_some().then(String::new))
                    .map(|title| PreviewModel {
                        title,
                        status,
                        file,
                    }),
                kicad_models: Vec::new(),
            }
        })
        .collect()
}

pub(super) fn preview_file(
    inputs: &ImportInputs,
    file: &Path,
) -> Result<Vec<PreviewPart>, CommandError> {
    let input = read_file(file)?;
    check_keys(inputs, &input)?;
    Ok(preview(inputs, &input, &folder_of(file)))
}

pub(super) fn preview_pair(
    inputs: &ImportInputs,
    symbol: &Path,
    footprint: &Path,
) -> Result<Vec<PreviewPart>, CommandError> {
    let input = read_loose(symbol, footprint)?;
    check_keys(inputs, &input)?;
    Ok(preview(inputs, &input, &folder_of(footprint)))
}

pub(super) fn import_file(
    cx: &mut Context<'_>,
    p: &ImportPartParams,
    inputs: &ImportInputs,
    file: &Path,
) -> Result<Vec<Made>, CommandError> {
    let input = read_file(file)?;
    make(cx, p, inputs, &input, &folder_of(file))
}

pub(super) fn import_pair(
    cx: &mut Context<'_>,
    p: &ImportPartParams,
    inputs: &ImportInputs,
    symbol: &Path,
    footprint: &Path,
) -> Result<Vec<Made>, CommandError> {
    let input = read_loose(symbol, footprint)?;
    make(cx, p, inputs, &input, &folder_of(footprint))
}

/// The devices `devices` ticks, in file order: the only one when the input holds one and
/// none are ticked.
fn chosen<'a>(
    devices: Option<&[String]>,
    input: &'a Input,
) -> Result<Vec<&'a Device>, CommandError> {
    let keys = || {
        input
            .devices
            .iter()
            .map(|d| d.key.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let Some(ticked) = devices else {
        return match input.devices.as_slice() {
            [device] => Ok(vec![device]),
            all => Err(CommandError::invalid_params(
                "/devices",
                format!(
                    "the file holds {} parts ({}); tick the ones to import in `devices`",
                    all.len(),
                    keys()
                ),
            )),
        };
    };
    if ticked.is_empty() {
        return Err(CommandError::invalid_params(
            "/devices",
            format!("tick at least one part: the file holds {}", keys()),
        ));
    }
    for (i, key) in ticked.iter().enumerate() {
        if !input.devices.iter().any(|d| &d.key == key) {
            return Err(CommandError::invalid_params(
                &format!("/devices/{i}"),
                format!("no part has the key {key:?}; the file holds {}", keys()),
            ));
        }
        if ticked[..i].contains(key) {
            return Err(CommandError::invalid_params(
                &format!("/devices/{i}"),
                format!("{key:?} is ticked twice"),
            ));
        }
    }
    Ok(input
        .devices
        .iter()
        .filter(|d| ticked.contains(&d.key))
        .collect())
}

fn make(
    cx: &mut Context<'_>,
    p: &ImportPartParams,
    inputs: &ImportInputs,
    input: &Input,
    folder: &Path,
) -> Result<Vec<Made>, CommandError> {
    check_keys(inputs, input)?;
    let devices = chosen(p.devices.as_deref(), input)?;
    if devices.len() > 1 && p.name.is_some() {
        return Err(CommandError::invalid_params(
            "/name",
            "`name` names one Part; each of several parts takes its device's name",
        ));
    }
    devices
        .into_iter()
        .map(|device| make_one(cx, p, inputs, input, device, folder))
        .collect()
}

fn make_one(
    cx: &mut Context<'_>,
    p: &ImportPartParams,
    inputs: &ImportInputs,
    input: &Input,
    device: &Device,
    folder: &Path,
) -> Result<Made, CommandError> {
    let options = ImportOptions {
        name: p.name.clone(),
    };
    let mut imported = import(device, &options, &mut || cx.new_id())
        .map_err(|e| CommandError::rejected(e.message))?;
    let mut models_kept = Vec::new();
    let pointer = format!("/models/{}", device.key);
    let attached = match find(inputs, input, device, folder) {
        Found::Path(path, status) => match models::attach(&path, &pointer) {
            // A picked file that cannot be read is the caller's mistake.
            Err(e) if matches!(status, ModelStatus::Picked) && e.code != ErrorCode::Rejected => {
                return Err(e);
            }
            attached => Some((attached, status)),
        },
        Found::Entry(name, bytes) => {
            let base = name.rsplit(['/', '\\']).next().unwrap_or(&name).to_owned();
            Some((models::attach_bytes(&bytes, base), ModelStatus::Matched))
        }
        Found::Nowhere => None,
    };
    match attached {
        Some((Ok(model), status)) => {
            imported
                .report
                .warnings
                .extend(model.warnings.iter().map(|w| w.message.clone()));
            models_kept.push((model.hash.clone(), model.text.clone(), model.info));
            let id = cx.new_id();
            imported.attach_model(
                AttachedModel {
                    hash: model.hash,
                    file_name: model.file_name,
                    info: model.info,
                    status,
                },
                id,
            );
        }
        Some((Err(e), _)) => imported.model_missing(Some(e.message)),
        None => imported.model_missing(None),
    }
    let warnings = warnings(&imported);
    Ok(Made {
        symbol: imported.symbol,
        footprint: imported.footprint,
        part: imported.part,
        models: models_kept,
        warnings,
        report: Some(imported.report),
        kicad_models: Vec::new(),
    })
}

/// The report's lines a person reads first: the warnings, then a missing, refused or
/// mis-sized Model.
fn warnings(imported: &Imported) -> Vec<String> {
    let report = &imported.report;
    let mut out = report.warnings.clone();
    if let Some(model) = &report.model {
        match model.status {
            ModelStatus::NotFound => out.push(format!(
                "the 3D model {:?} was not found beside the file or given, so the Footprint \
                 has no Model Body; import again with the STEP file to place it as EasyEDA \
                 does",
                model.title
            )),
            ModelStatus::Refused => out.push(format!(
                "the 3D model {:?} was refused: {}",
                model.title,
                model.reason.as_deref().unwrap_or("")
            )),
            ModelStatus::Matched | ModelStatus::Picked => {}
        }
        for m in &model.scale_mismatches {
            out.push(format!(
                "the 3D model is fitted to {:.3} mm on {} but is {:.3} mm (a scale of {:.3}); \
                 it was placed unscaled",
                m.size,
                m.axis.name(),
                m.extent,
                m.ratio
            ));
        }
    }
    out
}
