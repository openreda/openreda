//! The rules as drafted, validated: the notes Board Setup shows on its pages
//! (with the v0.1 and v0.2 notes), and the
//! records that name each Rule Area. Worked out again only when the drafts or the board's
//! rules, areas, classes, Impedance Profiles or Net membership change.

use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use reda_engine::model::{PcbDocument, Project, RuleKind, RuleScope, Uuid};
use reda_engine::pcb::rules::validation::{Note, NoteKind, validate};

use super::BoardSetupDraft;

/// The board as drafted and what validating it found.
#[derive(Debug)]
pub struct Drafted {
    pub pcb: PcbDocument,
    pub notes: Vec<Note>,
}

impl Drafted {
    /// How many rule records name the Rule Area `area`, as drafted.
    pub fn records_naming(&self, area: Uuid) -> usize {
        reda_engine::pcb::rule_area::naming_records(&self.pcb, area).len()
    }

    /// The notes on Rule Areas that no record names.
    pub fn unnamed_areas(&self) -> impl Iterator<Item = &Note> {
        self.notes
            .iter()
            .filter(|n| n.note == NoteKind::AreaWithoutRecords)
    }
}

/// The last [`Drafted`] and the key it was worked out for.
pub(crate) type DraftedCache = RefCell<Option<(u64, Rc<Drafted>)>>;

impl BoardSetupDraft {
    /// The board with the drafted rule records in place, and its validation notes.
    pub fn drafted(&self, project: &Project) -> Option<Rc<Drafted>> {
        let pcb = project.pcb()?;
        let key = self.drafted_key(pcb);
        if let Some((k, drafted)) = &*self.drafted.borrow()
            && *k == key
        {
            return Some(drafted.clone());
        }
        let pcb = self.drafted_pcb(project)?;
        let notes = validate(&pcb, &self.job_presets).notes;
        let drafted = Rc::new(Drafted { pcb, notes });
        *self.drafted.borrow_mut() = Some((key, drafted.clone()));
        Some(drafted)
    }

    /// The notes on Rule Area values of `kind` that go below those of the Net Class or
    /// class pair record scoped `owner`, from the board last [`drafted`](Self::drafted),
    /// which the page asks for before it draws its rows.
    pub(in crate::settings::board_setup) fn area_values_below(
        &self,
        owner: &RuleScope,
        kind: RuleKind,
    ) -> Vec<String> {
        let drafted = self.drafted.borrow();
        let Some((_, drafted)) = &*drafted else {
            return Vec::new();
        };
        (drafted.notes.iter())
            .filter(|n| n.note == NoteKind::AreaBelowClass && n.kind == Some(kind))
            .filter(|n| {
                (n.overrides.and_then(|r| drafted.pcb.rule(r))).is_some_and(|r| {
                    RuleScope {
                        layers: None,
                        ..r.scope.clone()
                    } == *owner
                })
            })
            .map(|n| n.message.clone())
            .collect()
    }

    /// What the drafted board depends on: the pending steps, and the board's rules,
    /// Rule Areas, Net Classes, Impedance Profiles and which classes each Net is in.
    fn drafted_key(&self, pcb: &PcbDocument) -> u64 {
        let mut h = DefaultHasher::new();
        format!("{:?}", self.steps()).hash(&mut h);
        format!("{:?}", self.job_presets).hash(&mut h);
        for rule in pcb.rules() {
            format!("{rule:?}").hash(&mut h);
        }
        format!("{:?}", pcb.stackup().impedance_profiles).hash(&mut h);
        for area in pcb.rule_areas() {
            (area.uuid, &area.name, area.rank).hash(&mut h);
        }
        for class in pcb.net_classes() {
            format!("{class:?}").hash(&mut h);
        }
        for net in pcb.nets() {
            (net.uuid, &net.classes).hash(&mut h);
        }
        h.finish()
    }
}
