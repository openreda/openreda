//! Differential Pairs in the schematic:
//! two Nets are a pair when their names share a base and end in the two halves of one
//! suffix pair of the Project's list, such as `USB_P` and `USB_N`. Nothing is placed or
//! stored but the Project's settings (`schematic.differential_pairs` in `.reda`), which
//! `project.differential_pairs.set` changes. Sync carries the pairs to the board.
//!
//! - Suffix pairs are tried in list order, and the Nets in name order within each, so the
//!   first match takes a Net: `USB_P` pairs with `USB_N` by `_P`/`_N` before `P`/`N` could
//!   see base `USB_`. Styles do not mix, and the base is never empty.
//! - Both Nets are global, or both are Local Nets on one sheet. The match runs on the
//!   schematic name, before any sheet suffix; a local pair's name then takes the suffix
//!   its Nets' board names have (`USB_2` with Append Sheet Numbers on).
//! - Only Nets a user named (a Net Label, Port or Power Port) take part, never auto-names.
//! - There are no pair ERC checks.

use std::collections::{BTreeMap, BTreeSet};

use reda_command::{Command, CommandError, Context, Kind, Meta};
use reda_model::net_name::name_key;
use reda_model::{Object, PairDetection, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::connectivity::{NameSource, ProjectNet, project_nets};

/// A pair the schematic defines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct SchematicPair {
    /// The pair's board name: the base, with the sheet suffix on a local pair whose Nets
    /// take one.
    pub name: String,
    /// The positive Net's schematic name.
    pub positive: String,
    /// The negative Net's schematic name.
    pub negative: String,
    /// The positive Net's board name.
    pub positive_board: String,
    /// The negative Net's board name.
    pub negative_board: String,
    /// The sheet of a local pair; left out for a global one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet: Option<Uuid>,
    /// Whether the Project's settings exclude it, so Sync leaves it off the board.
    pub excluded: bool,
}

/// The pairs `suffixes` finds among `nets`, sorted by name; those named in `excluded`
/// are marked. Two pairs over the same board Nets (Local Nets that merge on the board)
/// are one.
pub fn detect(
    nets: &[ProjectNet],
    suffixes: &[(String, String)],
    excluded: &[String],
) -> Vec<SchematicPair> {
    // The named Nets of each scope by name: `None` for the global Nets, else the sheet.
    let mut scopes: BTreeMap<Option<Uuid>, BTreeMap<&str, &ProjectNet>> = BTreeMap::new();
    for net in nets {
        if matches!(net.name_source, None | Some(NameSource::AutoName)) {
            continue;
        }
        let (Some(name), Some(_)) = (&net.name, &net.board_name) else {
            continue;
        };
        let scope = match net.local {
            true => match net.sheets.first() {
                Some(&sheet) => Some(sheet),
                None => continue,
            },
            false => None,
        };
        scopes
            .entry(scope)
            .or_default()
            .entry(name.as_str())
            .or_insert(net);
    }
    let mut out = Vec::new();
    let mut boards: BTreeSet<(String, String)> = BTreeSet::new();
    for (scope, by_name) in &scopes {
        let mut used: BTreeSet<&str> = BTreeSet::new();
        for (plus, minus) in suffixes {
            if plus.is_empty() || minus.is_empty() || plus == minus {
                continue;
            }
            for (&name, &positive) in by_name {
                let Some(base) = name.strip_suffix(plus.as_str()) else {
                    continue;
                };
                if base.is_empty() {
                    continue;
                }
                let partner = format!("{base}{minus}");
                let Some((&partner, &negative)) = by_name.get_key_value(partner.as_str()) else {
                    continue;
                };
                if name == partner || used.contains(name) || used.contains(partner) {
                    continue;
                }
                used.extend([name, partner]);
                let positive_board = positive.board_name.clone().unwrap_or_default();
                let negative_board = negative.board_name.clone().unwrap_or_default();
                if !boards.insert((name_key(&positive_board), name_key(&negative_board))) {
                    continue;
                }
                let suffix = positive_board.strip_prefix(name).unwrap_or_default();
                let pair_name = format!("{base}{suffix}");
                out.push(SchematicPair {
                    excluded: excluded.contains(&pair_name),
                    name: pair_name,
                    positive: name.to_owned(),
                    negative: partner.to_owned(),
                    positive_board,
                    negative_board,
                    sheet: *scope,
                });
            }
        }
    }
    out.sort_by(|a, b| {
        (a.name.as_str(), &a.positive_board).cmp(&(b.name.as_str(), &b.positive_board))
    });
    out
}

/// A suffix list as given at `pointer`, checked: not empty, no empty suffix, and the two
/// halves of a suffix pair differ.
pub fn check_suffixes(
    list: &[[String; 2]],
    pointer: &str,
) -> Result<Vec<(String, String)>, CommandError> {
    if list.is_empty() {
        return Err(CommandError::invalid_params(
            pointer,
            "the suffix list is empty; turn detection off with `detect: false` instead",
        ));
    }
    PairDetection::check_suffixes(list)
        .map_err(|(i, why)| CommandError::invalid_params(&format!("{pointer}/{i}"), why))
}

/// The settings to change; those left out keep their value.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiffPairsSetParams {
    /// Whether pairs are detected from Net names at all. On by default.
    #[serde(default)]
    pub detect: Option<bool>,
    /// The suffix list as `[positive, negative]` pairs, tried in order. Starts as
    /// `_P`/`_N`, `+`/`-`, `P`/`N`.
    #[serde(default)]
    pub suffixes: Option<Vec<[String; 2]>>,
    /// The names of detected pairs to exclude, replacing the list. `[]` excludes none.
    #[serde(default)]
    pub excluded: Option<Vec<String>>,
}

/// The Project's detection settings, and the pairs they detect.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DiffPairsSettings {
    pub detect: bool,
    /// The suffix list; left out while it is the shipped one (`_P`/`_N`, `+`/`-`,
    /// `P`/`N`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suffixes: Option<Vec<[String; 2]>>,
    /// The excluded pair names, sorted.
    pub excluded: Vec<String>,
    /// What the suffix list finds, sorted by name, excluded ones marked; listed even
    /// while detection is off.
    pub pairs: Vec<SchematicPair>,
}

pub struct DiffPairsSet;

impl Command for DiffPairsSet {
    const META: Meta = Meta {
        id: "project.differential_pairs.set",
        title: "Set Differential Pair Detection",
        description: "Sets how the schematic defines Differential Pairs by Net names: \
                      `detect` turns detection on or off, `suffixes` is the suffix list \
                      tried in order, and `excluded` the detected pair names Sync leaves \
                      off the board. Settings left out keep their value; with none it \
                      changes nothing. Stored in the Project; returns the settings and the \
                      pairs the suffix list detects.",
        category: "project",
        icon: "net",
        kind: Kind::Edit,
    };
    type Params = DiffPairsSetParams;
    type Output = DiffPairsSettings;

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: DiffPairsSetParams,
    ) -> Result<DiffPairsSettings, CommandError> {
        let suffixes = match &p.suffixes {
            Some(list) => Some(check_suffixes(list, "/suffixes")?),
            None => None,
        };
        let before = cx.project()?.props().clone();
        let mut props = before.clone();
        let settings: &mut PairDetection = &mut props.schematic.differential_pairs;
        if let Some(detect) = p.detect {
            settings.detect = detect;
        }
        if let Some(list) = &suffixes {
            settings.set_suffixes(list);
        }
        if let Some(names) = p.excluded {
            let names: BTreeSet<String> = (names.iter())
                .map(|n| n.trim().to_owned())
                .filter(|n| !n.is_empty())
                .collect();
            settings.excluded = names.into_iter().collect();
        }
        let settings = settings.clone();
        if before != props {
            cx.tx()?.replace(Object::Project(props))?;
        }
        let nets = project_nets(cx.project()?);
        Ok(DiffPairsSettings {
            pairs: detect(&nets, &settings.suffixes(), &settings.excluded),
            detect: settings.detect,
            suffixes: settings.suffixes,
            excluded: settings.excluded,
        })
    }
}
