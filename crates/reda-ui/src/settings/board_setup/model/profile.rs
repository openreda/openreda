//! The Impedance Profile each `track_width` and `diff_pair` record names, as drafted, and
//! the values it supplies. A profile is one value for
//! the whole record, so it is drafted beside the [`RuleField`]s, not as one of them.

use std::collections::{BTreeMap, BTreeSet};

use reda_engine::model::geom::Nm;
use reda_engine::model::{DesignRule, PcbDocument, RuleKind, RuleScope, RuleValues, Uuid};
use serde_json::{Value, json};

use super::super::length::mm;
use super::{BoardSetupDraft, ClassKey, Draft, RuleField};
use crate::properties::rules::layer_name;

/// The kinds whose records take a profile.
const KINDS: [RuleKind; 2] = [RuleKind::TrackWidth, RuleKind::DiffPair];

/// A rule record as the dialog knows it: the board-wide one or a Net Class's, by its row,
/// or one of a narrower scope.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RecordKey {
    Row(ClassKey),
    Scoped(Box<RuleScope>),
}

impl RecordKey {
    pub const BOARD: RecordKey = RecordKey::Row(ClassKey::Default);

    fn scope(&self) -> RuleScope {
        match self {
            RecordKey::Row(ClassKey::Existing(class)) => RuleScope::class(*class),
            RecordKey::Row(_) => RuleScope::BOARD,
            RecordKey::Scoped(scope) => (**scope).clone(),
        }
    }
}

impl From<&RuleScope> for RecordKey {
    fn from(scope: &RuleScope) -> RecordKey {
        RecordKey::Scoped(Box::new(scope.clone()))
    }
}

/// The drafted profile name of each record that can name one; `None` for typed values.
pub(super) type Profiles = BTreeMap<(RecordKey, RuleKind), Draft<Option<String>>>;

/// What the profile a record names supplies for one of its values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Solved {
    /// The value in mm, or the least and the greatest where the Layers differ; empty where
    /// the profile covers none of the record's Layers.
    pub text: String,
    /// Each of the record's Layers and its value; `None` on one the profile leaves out or
    /// has no solution for.
    pub layers: Vec<(String, Option<Nm>)>,
}

impl BoardSetupDraft {
    pub(super) fn load_profiles(&mut self, pcb: &PcbDocument, reset: bool) {
        let keys: BTreeSet<(RecordKey, RuleKind)> = std::iter::once(ClassKey::Default)
            .chain(self.classes.iter().map(|c| c.key))
            .flat_map(|key| KINDS.map(|kind| (RecordKey::Row(key), kind)))
            .chain(
                (self.scoped.keys())
                    .filter(|(_, kind)| kind.accepts_profile())
                    .map(|(scope, kind)| (scope.into(), *kind)),
            )
            .collect();
        self.profiles.retain(|key, _| keys.contains(key));
        for (key, kind) in keys {
            let fresh = match &key {
                RecordKey::Row(ClassKey::New(_)) => None,
                key => pcb.scoped_rule(kind, &key.scope()),
            }
            .and_then(|r| r.values.profile.clone());
            (self.profiles.entry((key, kind)).or_default()).load(fresh, reset);
        }
    }

    /// The profile `key`'s record of `kind` names, as drafted.
    pub fn profile(&self, key: &RecordKey, kind: RuleKind) -> Option<&str> {
        self.profiles.get(&(key.clone(), kind))?.value().as_deref()
    }

    /// Gives `key`'s record of `kind` the profile `name`, or takes it away.
    pub fn set_profile(&mut self, key: &RecordKey, kind: RuleKind, name: Option<String>) {
        if kind.accepts_profile() {
            if let RecordKey::Scoped(scope) = key {
                self.scoped.entry(((**scope).clone(), kind)).or_default();
            }
            (self.profiles.entry((key.clone(), kind)).or_default()).set(name);
        }
    }

    /// Takes `key`'s profile back to the one its record has on the board.
    pub(super) fn reset_profile(&mut self, key: &RecordKey, kind: RuleKind) {
        if let Some(draft) = self.profiles.get_mut(&(key.clone(), kind)) {
            let base = draft.base().clone();
            draft.set(base);
        }
    }

    /// The `profile` param where the draft differs from the board: a name, or `null` to
    /// clear it.
    pub(super) fn changed_profile(&self, key: &RecordKey, kind: RuleKind) -> Option<Value> {
        let draft = self.profiles.get(&(key.clone(), kind))?;
        draft.changed().then(|| json!(draft.value()))
    }

    /// Every record of `row` whose profile differs from the board.
    pub(super) fn changed_row_profiles(&self, row: ClassKey) -> Vec<(RuleKind, Value)> {
        KINDS
            .into_iter()
            .filter_map(|kind| Some((kind, self.changed_profile(&RecordKey::Row(row), kind)?)))
            .collect()
    }

    /// The names of the board's profiles that fit a record of `kind`, in the board's order.
    pub fn fitting_profiles(pcb: &PcbDocument, kind: RuleKind) -> Vec<String> {
        (pcb.stackup().impedance_profiles.iter())
            .filter(|p| p.kind.fits(kind))
            .map(|p| p.name.clone())
            .collect()
    }

    /// What the profile `key`'s record names supplies for `field`: `None` where it names
    /// none, or for a value no profile supplies.
    pub fn solved(&self, pcb: &PcbDocument, key: &RecordKey, field: RuleField) -> Option<Solved> {
        use RuleField as F;
        let (kind, value) = field.rule();
        let name = self.profile(key, kind)?;
        if !matches!(
            field,
            F::TrackWidth
                | F::TrackPreferred
                | F::TrackMax
                | F::PairWidth
                | F::PairWidthPreferred
                | F::PairWidthMax
                | F::PairGapPreferred
        ) {
            return None;
        }
        let scope = key.scope();
        let record = DesignRule {
            uuid: Uuid::NIL,
            kind,
            scope: scope.clone(),
            values: RuleValues {
                profile: Some(name.to_owned()),
                ..RuleValues::default()
            },
            enabled: true,
            comment: None,
        };
        let layers: Vec<(String, Option<Nm>)> = pcb
            .copper_layers()
            .filter(|l| (scope.layers.as_ref()).is_none_or(|layers| layers.priority(l).is_some()))
            .map(|l| {
                let value =
                    reda_engine::pcb::impedance::rules::supplied(pcb, &record, Some(l.uuid), value);
                (layer_name(pcb, l.uuid), value)
            })
            .collect();
        let found = || layers.iter().filter_map(|(_, v)| *v);
        let text = match (found().min(), found().max()) {
            (Some(least), Some(greatest)) if least < greatest => {
                format!("{} – {}", short(least), short(greatest))
            }
            (Some(value), _) => short(value),
            _ => String::new(),
        };
        Some(Solved { text, layers })
    }
}

/// A solved length in mm, to a tenth of a µm: the solver's figure is no finer than that.
pub(crate) fn short(value: Nm) -> String {
    mm(Nm((value.0 + 50).div_euclid(100) * 100))
}
