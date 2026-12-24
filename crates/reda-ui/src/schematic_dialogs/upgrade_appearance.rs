//! Upgrade Appearance: the STEP Models of the Project and the native ones the Libraries offer
//! for them (`migration.preview` with the kind `appearance`), chosen one by one or for every
//! Component of a Part. Nothing is chosen
//! beforehand. Each choice is previewed by the guarded Edit that takes it, its mechanical
//! differences have to be ticked as compared, and Upgrade runs the Edits with those previews'
//! hashes, all of them or none.

mod draw;

use std::collections::BTreeMap;

use reda_engine::command::CommandError;
use reda_engine::model::Uuid;
use reda_engine::model::local_edit::LocalEdit;
use reda_engine::schematic::Mechanical;
use serde_json::{Value, json};

use super::update::{Pictures, Section, describe_change, describe_problem, review};
use crate::shell::Shell;

/// One Component, or one Footprint on the board alone, with a STEP Model.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub of: Uuid,
    pub designator: String,
    /// Whether it has a Component.
    pub linked: bool,
    /// Its placement and candidates, as `migration.preview` gives them.
    placement: Value,
    pub choice: Option<Choice>,
}

/// The candidate chosen for a row, as the Edit that takes it previews it.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// The Part and the Footprint of the candidate, which name it.
    pub key: Key,
    pub changes: Vec<(Section, String)>,
    pub problems: Vec<String>,
    pub lost_local_edits: Vec<LocalEdit>,
    /// A Problem or something not looked at stops it.
    pub blocked: bool,
    /// The mechanical differences to look at, and whether that is done.
    pub review: Vec<Mechanical>,
    pub reviewed: bool,
    preview_hash: String,
}

/// A candidate's Part and Footprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub part: Uuid,
    pub footprint: Uuid,
}

fn uuid(v: &Value) -> Option<Uuid> {
    v.as_str()?.parse().ok()
}

fn key(candidate: &Value) -> Option<Key> {
    Some(Key {
        part: uuid(&candidate["part"])?,
        footprint: uuid(&candidate["footprint"])?,
    })
}

impl Row {
    fn new(placement: Value) -> Option<Row> {
        Some(Row {
            of: uuid(&placement["of"])?,
            designator: placement["designator"].as_str()?.to_owned(),
            linked: placement["linked"] == true,
            placement,
            choice: None,
        })
    }

    fn candidates(&self) -> &[Value] {
        self.placement["candidates"]
            .as_array()
            .map_or(&[], Vec::as_slice)
    }

    /// What it can take, the best founded first.
    pub fn keys(&self) -> Vec<Key> {
        self.candidates().iter().filter_map(key).collect()
    }

    fn candidate(&self, wanted: Key) -> Option<&Value> {
        self.candidates().iter().find(|c| key(c) == Some(wanted))
    }

    /// The candidate that is chosen.
    fn chosen(&self) -> Option<&Value> {
        self.candidate(self.choice.as_ref()?.key)
    }

    /// Whether it can be taken as it is.
    pub fn ready(&self) -> bool {
        self.choice.as_ref().is_some_and(|c| !c.blocked)
    }

    /// Whether `other` is the same Part: the same maker's order code, on the same Footprint.
    fn same_part(&self, other: &Row) -> bool {
        ["linked", "manufacturer", "mpn", "footprint"]
            .iter()
            .all(|key| self.placement[key] == other.placement[key])
    }

    /// Whether who compared this one has seen all there is to see on `other`: the same
    /// placed Footprint, the same candidate and the same differences. Local edits are each
    /// one's own.
    fn compares_like(&self, other: &Row) -> bool {
        let (Some(own), Some(its)) = (&self.choice, &other.choice) else {
            return false;
        };
        let shape = ["footprint_hash", "models", "measured"];
        let differences = [
            "evidence",
            "review",
            "measured",
            "contacts",
            "configurations",
            "layout",
            "looks",
        ];
        let same = |a: &Value, b: &Value, keys: &[&str]| keys.iter().all(|k| a[k] == b[k]);
        let (Some(a), Some(b)) = (self.chosen(), other.chosen()) else {
            return false;
        };
        !its.review.contains(&Mechanical::LocalEdits)
            && same(&self.placement, &other.placement, &shape)
            && same(a, b, &differences)
            && (own.key, &own.changes, &own.problems, &own.review)
                == (its.key, &its.changes, &its.problems, &its.review)
    }
}

/// The Upgrade Appearance dialog.
#[derive(Debug)]
pub struct UpgradeAppearanceDialog {
    rows: Vec<Row>,
    shown: Option<Uuid>,
    pictures: Pictures,
    error: Option<String>,
}

impl UpgradeAppearanceDialog {
    pub fn new(shell: &mut Shell) -> UpgradeAppearanceDialog {
        let mut dialog = UpgradeAppearanceDialog {
            rows: Vec::new(),
            shown: None,
            pictures: Pictures::default(),
            error: None,
        };
        match placements(shell, None) {
            Ok(rows) => dialog.rows = rows,
            Err(e) => dialog.error = Some(e.message),
        }
        dialog.shown = dialog.rows.first().map(|r| r.of);
        dialog
    }

    /// What shows a STEP Model, by Designator.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn row(&self, of: Uuid) -> Option<&Row> {
        self.rows.iter().find(|r| r.of == of)
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Shows the comparison of `of`.
    pub fn show_row(&mut self, of: Uuid) {
        self.shown = Some(of);
    }

    /// Chooses the candidate `wanted` for each of `these`, or keeps their STEP Models. What
    /// the Libraries offer is read again, so what shows and what its Edit previews are of
    /// one moment.
    pub fn choose(&mut self, shell: &mut Shell, these: &[Uuid], wanted: Option<Key>) {
        self.error = None;
        let Some(wanted) = wanted else {
            for row in self.rows.iter_mut().filter(|r| these.contains(&r.of)) {
                row.choice = None;
            }
            return;
        };
        let asked: Vec<&Row> = self.rows.iter().filter(|r| these.contains(&r.of)).collect();
        let fresh = match placements(shell, Some(&asked)) {
            Ok(fresh) => fresh,
            Err(e) => {
                self.error = Some(e.message);
                return;
            }
        };
        for mut row in fresh {
            match previewed(shell, &row, wanted, None) {
                Ok(choice) => row.choice = choice,
                Err(e) => self.error = Some(e.message),
            }
            if let Some(old) = self.rows.iter_mut().find(|r| r.of == row.of) {
                *old = row;
            }
        }
    }

    /// Says that the mechanical differences of the choice for `of` were compared, or takes
    /// it back. When something moved on since they were shown they have to be compared again.
    pub fn set_reviewed(&mut self, shell: &mut Shell, of: Uuid, on: bool) {
        let Some(row) = self.row(of) else { return };
        let Some(choice) = &row.choice else { return };
        let seen = on.then(|| choice.review.clone());
        match previewed(shell, row, choice.key, seen) {
            Ok(Some(now)) if now.preview_hash == choice.preview_hash => {
                if let Some(row) = self.rows.iter_mut().find(|r| r.of == of) {
                    row.choice = Some(now);
                }
            }
            Ok(_) => {
                let key = choice.key;
                self.choose(shell, &[of], Some(key));
            }
            Err(e) => self.error = Some(e.message),
        }
    }

    /// The other rows of the shown one's Part that are offered what it chose and have not
    /// chosen it.
    pub fn others(&self, of: Uuid) -> Vec<Uuid> {
        let Some(row) = self.row(of) else {
            return Vec::new();
        };
        let Some(choice) = &row.choice else {
            return Vec::new();
        };
        (self.rows.iter())
            .filter(|r| r.of != of && r.same_part(row) && r.candidate(choice.key).is_some())
            .filter(|r| r.choice.as_ref().is_none_or(|c| c.key != choice.key))
            .map(|r| r.of)
            .collect()
    }

    /// Takes what `of` chose for its [`others`](Self::others). Those that compare exactly
    /// alike count as compared when `of` does.
    pub fn choose_for_others(&mut self, shell: &mut Shell, of: Uuid) {
        let others = self.others(of);
        let Some(choice) = self.row(of).and_then(|r| r.choice.clone()) else {
            return;
        };
        self.choose(shell, &others, Some(choice.key));
        if !choice.reviewed {
            return;
        }
        let Some(row) = self.row(of) else { return };
        let alike: Vec<Uuid> = (self.rows.iter())
            .filter(|r| others.contains(&r.of) && row.compares_like(r))
            .map(|r| r.of)
            .collect();
        for other in alike {
            self.set_reviewed(shell, other, true);
        }
    }

    /// Whether something is chosen, and nothing chosen still waits or is stopped.
    pub fn can_apply(&self) -> bool {
        let mut chosen = self.rows.iter().filter(|r| r.choice.is_some()).peekable();
        chosen.peek().is_some() && chosen.all(Row::ready)
    }

    /// Takes what is chosen, as one Edit: when one no longer matches its preview, none
    /// is taken.
    pub fn apply(&mut self, shell: &mut Shell) -> Result<(), CommandError> {
        let mut steps = Vec::new();
        for row in &self.rows {
            let (Some(choice), Some(candidate)) = (&row.choice, row.chosen()) else {
                continue;
            };
            let mut params = candidate["params"].clone();
            params["preview_hash"] = json!(choice.preview_hash);
            if choice.reviewed {
                let what = BTreeMap::from([(row.of, choice.review.clone())]);
                params["reviewed"] = review::given(&what);
            }
            steps.push(json!({"id": candidate["command"], "params": params}));
        }
        shell.run_reporting("batch", json!({ "commands": steps }))?;
        Ok(())
    }
}

/// The rows of `migration.preview`: all of them, or `only` these.
fn placements(shell: &mut Shell, only: Option<&[&Row]>) -> Result<Vec<Row>, CommandError> {
    let mut params = json!({"kind": "appearance"});
    if let Some(only) = only {
        for (key, linked) in [("components", true), ("footprints", false)] {
            let these = only.iter().filter(|r| r.linked == linked);
            let these: Vec<Uuid> = these.map(|r| r.of).collect();
            if !these.is_empty() {
                params[key] = json!(these);
            }
        }
    }
    let mut out = shell.run("migration.preview", params)?;
    let rows = match out["appearance"]["placements"].take() {
        Value::Array(rows) => rows,
        _ => Vec::new(),
    };
    Ok(rows.into_iter().filter_map(Row::new).collect())
}

/// `wanted` for `row` as its Edit previews it, with the differences in `seen` compared;
/// `None` when it isn't offered any more.
fn previewed(
    shell: &mut Shell,
    row: &Row,
    wanted: Key,
    seen: Option<Vec<Mechanical>>,
) -> Result<Option<Choice>, CommandError> {
    let Some(candidate) = row.candidate(wanted) else {
        return Ok(None);
    };
    let preview = match candidate["command"].as_str() {
        Some("schematic.component.replace_part") => "schematic.component.replace_preview",
        Some("pcb.footprint.update_from_library") => "pcb.footprint.update_preview",
        _ => "schematic.component.update_preview",
    };
    let mut params = candidate["params"].clone();
    if let Some(what) = seen {
        params["reviewed"] = review::given(&BTreeMap::from([(row.of, what)]));
    }
    let out = shell.run(preview, params)?;
    let rows = if row.linked {
        "components"
    } else {
        "footprints"
    };
    let report = &out[rows][0];
    if report.is_null() {
        return Ok(None);
    }
    let (review, reviewed) = review::of(report);
    let each = |key: &str| report[key].as_array().into_iter().flatten();
    Ok(Some(Choice {
        key: wanted,
        changes: each("changes").map(describe_change).collect(),
        problems: each("problems").map(describe_problem).collect(),
        lost_local_edits: serde_json::from_value(report["lost_local_edits"].clone())
            .unwrap_or_default(),
        blocked: report["blocked"] == true,
        review,
        reviewed,
        preview_hash: out["preview_hash"].as_str().unwrap_or_default().to_owned(),
    }))
}
