//! Finding Fab Presets: the shipped ones (`reda-output`) and the user's `.redafab` files in
//! `<config>/fab-presets/`, and saving, renaming and deleting a user preset.
//!
//! Names are compared case-insensitively, and a shipped preset wins over a user preset of
//! the same name (saving refuses such a name).

use std::path::{Path, PathBuf};

use reda_command::{CommandError, UserDirs};
use reda_model::FabPreset;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::format::{read_bytes, read_fab_file, write_fab_file};

/// The extension of a user Fab Preset file.
pub const EXTENSION: &str = "redafab";

/// The folder of the user's Fab Presets.
pub fn dir(dirs: &UserDirs) -> PathBuf {
    dirs.config.join("fab-presets")
}

/// Where a preset comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// Shipped with REDA.
    Shipped,
    /// A `.redafab` file in the user's config folder.
    User,
}

/// A preset that can be picked, with where it comes from.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Available {
    pub preset: FabPreset,
    pub origin: Origin,
    /// The `.redafab` file of a user preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

/// Every user preset that reads, sorted by file name, and a warning per file that does not.
pub fn user_presets(dirs: &UserDirs) -> (Vec<Available>, Vec<String>) {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir(dirs))
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == EXTENSION))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let (mut presets, mut warnings) = (vec![], vec![]);
    for path in files {
        match read_bytes(&path).and_then(|bytes| read_fab_file(&path, &bytes)) {
            Ok(preset) => presets.push(Available {
                preset,
                origin: Origin::User,
                path: Some(path),
            }),
            Err(e) => warnings.push(e.to_string()),
        }
    }
    (presets, warnings)
}

/// Every preset that can be picked: the shipped ones first, then the user's, without user
/// presets whose name a shipped preset already has.
pub fn available(dirs: Option<&UserDirs>) -> (Vec<Available>, Vec<String>) {
    let mut all: Vec<Available> = reda_output::shipped()
        .into_iter()
        .map(|preset| Available {
            preset,
            origin: Origin::Shipped,
            path: None,
        })
        .collect();
    let Some(dirs) = dirs else {
        return (all, vec![]);
    };
    let (user, warnings) = user_presets(dirs);
    for preset in user {
        let taken = all
            .iter()
            .any(|a| a.preset.name.eq_ignore_ascii_case(&preset.preset.name));
        if !taken {
            all.push(preset);
        }
    }
    (all, warnings)
}

/// The preset called `name`: a shipped one, or else one of the user's.
pub fn find(name: &str, dirs: Option<&UserDirs>) -> Option<Available> {
    available(dirs)
        .0
        .into_iter()
        .find(|a| a.preset.name.eq_ignore_ascii_case(name.trim()))
}

/// [`find`], failing as `invalid_params` at `pointer` with the names there are.
pub fn find_or_fail(
    pointer: &str,
    name: &str,
    dirs: Option<&UserDirs>,
) -> Result<Available, CommandError> {
    find(name, dirs).ok_or_else(|| {
        let names: Vec<String> = available(dirs)
            .0
            .into_iter()
            .map(|a| a.preset.name)
            .collect();
        CommandError::invalid_params(
            pointer,
            format!(
                "no Fab Preset is named {name:?}; there are {}",
                names.join(", ")
            ),
        )
    })
}

/// The user preset called `name` (not a shipped one), with its file.
pub fn user_preset(dirs: &UserDirs, name: &str) -> Result<(FabPreset, PathBuf), CommandError> {
    user_presets(dirs)
        .0
        .into_iter()
        .find(|a| a.preset.name.eq_ignore_ascii_case(name.trim()))
        .and_then(|a| Some((a.preset, a.path?)))
        .ok_or_else(|| CommandError::not_found(format!("there is no user Fab Preset {name:?}")))
}

/// Refuses `name` for a user preset, at `pointer`: not a file name, or a shipped preset's.
fn check_user_name(pointer: &str, name: &str) -> Result<(), CommandError> {
    crate::commands::project::check_file_stem(name)
        .map_err(|why| CommandError::invalid_params(pointer, why))?;
    if reda_output::shipped_named(name).is_some() {
        return Err(CommandError::invalid_params(
            pointer,
            format!("{name:?} is a shipped Fab Preset; use another name"),
        ));
    }
    Ok(())
}

/// Is asked before an existing file is replaced, and may refuse.
type Replaces<'a> = &'a dyn Fn(&Path) -> Result<(), CommandError>;

/// Renames the user preset `name` to `new_name`, file included; returns the new file. A
/// shipped preset's name or another user preset's is refused.
pub fn rename_user(
    dirs: &UserDirs,
    name: &str,
    new_name: &str,
    replaces: Replaces<'_>,
) -> Result<PathBuf, CommandError> {
    let (mut preset, old) = user_preset(dirs, name)?;
    let new_name = new_name.trim();
    check_user_name("/new_name", new_name)?;
    let same = preset.name.eq_ignore_ascii_case(new_name);
    if !same && user_preset(dirs, new_name).is_ok() {
        return Err(CommandError::invalid_params(
            "/new_name",
            format!("there is already a user Fab Preset {new_name:?}"),
        ));
    }
    replaces(&old)?;
    preset.name = new_name.to_owned();
    // A change of case only keeps the file: on a case-insensitive disk the new file name
    // would be the old file.
    let path = if same {
        old.clone()
    } else {
        dir(dirs).join(format!("{new_name}.{EXTENSION}"))
    };
    write_user(&path, &preset)?;
    if path != old {
        std::fs::remove_file(&old)
            .map_err(|e| CommandError::internal(format!("removing {}: {e}", old.display())))?;
    }
    Ok(path)
}

fn write_user(path: &Path, preset: &FabPreset) -> Result<(), CommandError> {
    let bytes = write_fab_file(preset).map_err(|e| CommandError::internal(e.to_string()))?;
    let io = |path: &Path, e: std::io::Error| {
        CommandError::internal(format!("writing {}: {e}", path.display()))
    };
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|e| io(folder, e))?;
    }
    crate::fs::write_atomic(path, &bytes).map_err(|e| io(path, e))
}

/// Writes `preset` as the user preset `<config>/fab-presets/<name>.redafab`, replacing a
/// user preset of the same name. A shipped preset's name is refused.
pub fn save_user(
    dirs: &UserDirs,
    preset: &FabPreset,
    replaces: Replaces<'_>,
) -> Result<PathBuf, CommandError> {
    let name = preset.name.trim();
    check_user_name("/name", name)?;
    let folder = dir(dirs);
    // Replace the file that already holds this name, whatever its file name.
    let existing = user_presets(dirs)
        .0
        .into_iter()
        .find(|a| a.preset.name.eq_ignore_ascii_case(name))
        .and_then(|a| a.path);
    let path = existing.unwrap_or_else(|| folder.join(format!("{name}.{EXTENSION}")));
    replaces(&path)?;
    write_user(&path, preset)?;
    Ok(path)
}

/// `preset` with `values` laid over it: each section in `values` (such as `gerber`)
/// replaces only the keys it names, each of them whole (`rules.paste_expansion`,
/// `bom.columns`), and a value outside a section (`zip_assembly`) replaces it. The name
/// is not a value: a copy's name links it to its source, and a user preset is renamed
/// with its file. Refusals point into `values` (at `/values`).
pub fn edited(preset: &FabPreset, values: &serde_json::Value) -> Result<FabPreset, CommandError> {
    use serde_json::Value;
    let Value::Object(values) = values else {
        return Err(CommandError::invalid_params(
            "/values",
            "values must be an object of preset keys",
        ));
    };
    if values.contains_key("name") {
        return Err(CommandError::invalid_params(
            "/values/name",
            "the name is not edited here; rename a user preset with fab_preset.rename_user",
        ));
    }
    let mut merged = serde_json::to_value(preset).expect("presets serialise");
    let Value::Object(target) = &mut merged else {
        unreachable!("a preset serialises as an object");
    };
    for (key, value) in values {
        match (target.get_mut(key), value) {
            (Some(current), patch) if key == "constructions" => {
                let patch = patch.as_object().ok_or_else(|| {
                    CommandError::invalid_params(
                        "/values/constructions",
                        "expected an object keyed by Construction name",
                    )
                })?;
                *current = serde_json::json!(patch_constructions(&preset.constructions, patch)?);
            }
            (Some(Value::Object(section)), Value::Object(keys)) => {
                for (k, v) in keys {
                    if key == "gerber"
                        && k == "file_names"
                        && let Some(patch) = v.as_object()
                    {
                        section.insert(
                            k.clone(),
                            patch_file_names(&preset.gerber.file_names, patch)?,
                        );
                        continue;
                    }
                    section.insert(k.clone(), v.clone());
                }
            }
            _ => {
                target.insert(key.clone(), value.clone());
            }
        }
    }
    if let Some(rows) = merged["placement_corrections"].as_array_mut() {
        for (index, row) in rows.iter_mut().enumerate() {
            let pointer = format!("/values/placement_corrections/{index}");
            if let Some(angle) = row["rotation"].as_str() {
                row["rotation"] =
                    serde_json::json!(reda_model::geom::Millideg::parse(angle).map_err(|e| {
                        CommandError::invalid_params(&format!("{pointer}/rotation"), e.to_string())
                    })?);
            }
            for axis in ["x", "y"] {
                if let Some(length) = row["offset"][axis].as_str() {
                    row["offset"][axis] =
                        serde_json::json!(reda_model::geom::Nm::parse(length).map_err(|e| {
                            CommandError::invalid_params(
                                &format!("{pointer}/offset/{axis}"),
                                e.to_string(),
                            )
                        })?);
                }
            }
        }
    }
    serde_json::from_value(merged)
        .map_err(|e| CommandError::invalid_params("/values", format!("not a preset value: {e}")))
}

/// A Construction is replaced as a whole at its existing position. New names follow the
/// existing rows, and a null entry removes only the named Construction.
fn patch_constructions(
    current: &[reda_model::Construction],
    patch: &serde_json::Map<String, serde_json::Value>,
) -> Result<Vec<reda_model::Construction>, CommandError> {
    let pointer = "/values/constructions";
    let mut rows = current.to_vec();
    let mut names = std::collections::BTreeSet::new();
    for (name, value) in patch {
        if name.trim().is_empty() || !names.insert(name.to_ascii_lowercase()) {
            return Err(CommandError::invalid_params(
                pointer,
                format!("Construction name {name:?} is empty or repeated"),
            ));
        }
        let at = rows
            .iter()
            .position(|row| row.name.eq_ignore_ascii_case(name));
        if value.is_null() {
            if let Some(at) = at {
                rows.remove(at);
            }
            continue;
        }
        let mut values = value.as_object().cloned().ok_or_else(|| {
            CommandError::invalid_params(
                pointer,
                format!("expected an object or null for {name:?}"),
            )
        })?;
        if let Some(stored) = values.get("name")
            && !stored
                .as_str()
                .is_some_and(|stored| stored.eq_ignore_ascii_case(name))
        {
            return Err(CommandError::invalid_params(
                pointer,
                format!("the Construction name must match its key {name:?}"),
            ));
        }
        values.insert("name".into(), serde_json::json!(name));
        let build = serde_json::from_value(serde_json::Value::Object(values)).map_err(|error| {
            CommandError::invalid_params(pointer, format!("invalid Construction {name:?}: {error}"))
        })?;
        if let Some(at) = at {
            rows[at] = build;
        } else {
            rows.push(build);
        }
    }
    let mut defaults = std::collections::BTreeSet::new();
    for build in &rows {
        if build.default && !defaults.insert(build.layer_count()) {
            return Err(CommandError::invalid_params(
                pointer,
                format!(
                    "more than one default Construction for {} Layers",
                    build.layer_count()
                ),
            ));
        }
    }
    Ok(rows)
}

/// The pattern can be patched by itself. A supplied Layer list replaces the ordinary overrides.
fn patch_file_names(
    current: &reda_model::GerberFileNames,
    patch: &serde_json::Map<String, serde_json::Value>,
) -> Result<serde_json::Value, CommandError> {
    use serde_json::Value;
    const POINTER: &str = "/values/gerber/file_names";
    if let Some(key) = patch
        .keys()
        .find(|k| !matches!(k.as_str(), "inner_copper" | "layers"))
    {
        return Err(CommandError::invalid_params(
            POINTER,
            format!("unknown file_names field {key:?}"),
        ));
    }
    let layers = patch
        .get("layers")
        .cloned()
        .unwrap_or_else(|| serde_json::json!(current.layers));
    if !layers.is_array() {
        return Err(CommandError::invalid_params(
            POINTER,
            "expected an array of Layer overrides",
        ));
    }
    let pattern = match patch.get("inner_copper") {
        Some(Value::Null) => None,
        Some(Value::String(value)) => Some(value),
        Some(_) => {
            return Err(CommandError::invalid_params(
                POINTER,
                "expected an inner copper pattern or null",
            ));
        }
        None => current.inner_copper.as_ref(),
    };
    Ok(match pattern {
        Some(inner) => serde_json::json!({"inner_copper": inner, "layers": layers}),
        None => layers,
    })
}

/// Lays `values` over the user preset `name` ([`edited`]) and writes its file; returns
/// the file.
pub fn edit_user(
    dirs: &UserDirs,
    name: &str,
    values: &serde_json::Value,
    replaces: Replaces<'_>,
) -> Result<PathBuf, CommandError> {
    let (preset, path) = user_preset(dirs, name)?;
    let preset = edited(&preset, values)?;
    replaces(&path)?;
    write_user(&path, &preset)?;
    Ok(path)
}
