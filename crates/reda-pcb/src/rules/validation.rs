//! Rule validation: the one function behind Board Setup, `pcb.rules.set` and
//! `pcb.rules.validate`. Blocking problems are judged on a record's effective values;
//! notes never block.

use reda_model::geom::Nm;
use reda_model::{DesignRule, Limit, PcbDocument, RuleField, RuleKind, Uuid};
use schemars::JsonSchema;
use serde::Serialize;

use super::presets::{PresetRules, outside_presets};
use super::{ProblemKind, blocking_problems, range_problems, triples};

/// A rule record that cannot be used as it stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Problem {
    /// The record.
    pub rule: Uuid,
    pub kind: RuleKind,
    /// The record's Net Class; left out for a board-wide record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_class: Option<Uuid>,
    /// The record's Differential Pair, for a record scoped to one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff_pair: Option<Uuid>,
    /// The record's Rule Area, for a record scoped to one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<Uuid>,
    /// Which value, such as `diameter.min`.
    pub value: String,
    pub problem: ProblemKind,
    /// The problem in words.
    pub message: String,
}

/// What a note is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind {
    /// A value allows less than a Fab Preset limit (`preset` names it).
    OutsidePreset,
    /// A Net Class record allows less than the board-wide record.
    WeakerThanBoard,
    /// A Net Class that no Net is in.
    ClassWithoutNets,
    /// A Net Class record value equal to the board-wide one it would inherit.
    SameAsInherited,
    /// A disabled board-wide `mask_expansion` or `paste_expansion` record, which changes
    /// the outputs.
    OutputsChange,
    /// A Net whose classes combine into an invalid range, though neither is wrong alone.
    NetRangeInvalid,
    NoMatchingLayers,
    PairBelowClass,
    /// A Rule Area that no rule record names, so it changes nothing.
    AreaWithoutRecords,
    /// An area record value lower than a Net Class or class pair value it overrides
    /// inside the area.
    AreaBelowClass,
}

/// Something worth knowing about the rules that never blocks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Note {
    pub note: NoteKind,
    /// The record it is about, if one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<RuleKind>,
    /// The Net Class it is about, if one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_class: Option<Uuid>,
    /// The Net it is about (`net_range_invalid`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<Uuid>,
    /// The Rule Area it is about, if one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<Uuid>,
    /// The Net Class or class pair record whose value it goes below (`area_below_class`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overrides: Option<Uuid>,
    /// Which value, such as `min`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// The Fab Preset (`outside_preset`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// The note in words.
    pub message: String,
}

impl Note {
    fn new(note: NoteKind, message: String) -> Note {
        Note {
            note,
            rule: None,
            kind: None,
            net_class: None,
            net: None,
            area: None,
            overrides: None,
            value: None,
            preset: None,
            message,
        }
    }

    fn overriding(mut self, record: &DesignRule) -> Note {
        self.overrides = Some(record.uuid);
        self
    }

    fn on(mut self, record: &DesignRule) -> Note {
        self.rule = Some(record.uuid);
        self.kind = Some(record.kind);
        self.net_class = record.scope.net_class;
        self.area = record.scope.area;
        self
    }

    fn value(mut self, field: RuleField) -> Note {
        self.value = Some(field.path().to_owned());
        self
    }
}

/// The result of validating the rules.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Validation {
    /// Blocking problems, record by record in file order.
    pub problems: Vec<Problem>,
    /// Notes, which never block.
    pub notes: Vec<Note>,
}

/// The blocking problems of every record, in file order.
pub fn problems(pcb: &PcbDocument) -> Vec<Problem> {
    let records: Vec<_> = pcb.rules().collect();
    problems_for(pcb, &records)
}

/// Fields inherited by a record on a Layer (`None` for a kind with no Layer scope),
/// excluding its own values. Within an owner and area only less specific records supply
/// inherited values; then, for an area record of a Net Class or pair, the area's own
/// record; then, for an area record, the same owner's outside every area; then the
/// board-wide records.
fn inherited(
    records: &[&DesignRule],
    record: &DesignRule,
    layer: Option<&reda_model::Layer>,
) -> reda_model::RuleValues {
    let specificity = |r: &DesignRule| match &r.scope.layers {
        None => Some(0),
        Some(layers) => layers.priority(layer?),
    };
    let owner = |r: &DesignRule| (r.scope.net_class, r.scope.net_class_pair, r.scope.diff_pair);
    let nobody = (None, None, None);
    let area = record.scope.area;
    let tier = |r: &DesignRule, rank: u8| {
        let same = owner(r) == owner(record);
        if same && r.scope.area == area {
            return (Some(rank) < specificity(record)).then_some(0);
        }
        if area.is_some() && r.scope.area == area && owner(r) == nobody {
            return Some(1);
        }
        if area.is_some() && r.scope.area.is_none() && same {
            return Some(2);
        }
        (r.scope.area.is_none() && owner(r) == nobody).then_some(3)
    };
    let mut lower: Vec<_> = records
        .iter()
        .copied()
        .filter(|r| r.kind == record.kind && r.uuid != record.uuid)
        .filter_map(|r| {
            let rank = specificity(r)?;
            Some(((tier(r, rank)?, std::cmp::Reverse(rank)), r))
        })
        .collect();
    lower.sort_by_key(|(rank, _)| *rank);
    let mut result = reda_model::RuleValues::default();
    for &field in record.kind.fields() {
        let value = lower
            .iter()
            .filter(|(_, r)| r.enabled || r.scope.is_board_wide() && field.is_preferred())
            .find_map(|(_, r)| r.values.get(field));
        result.set(field, value).expect("same field");
    }
    result
}

pub(crate) fn problems_for(pcb: &PcbDocument, records: &[&DesignRule]) -> Vec<Problem> {
    let mut out = Vec::new();
    for &record in records {
        // A `length` or `via_count` record has no board-wide record to inherit from; its
        // own problems are structural (`DesignRule::problem`).
        if record.kind.needs_owner() {
            continue;
        }
        let mut blockers = Vec::new();
        if record.kind.accepts_layers() && !record.scope.is_board_wide() {
            for layer in pcb.copper_layers().filter(|l| {
                record
                    .scope
                    .layers
                    .as_ref()
                    .is_none_or(|s| s.priority(l).is_some())
            }) {
                let mut fallback = record.clone();
                fallback.values = inherited(records, record, Some(layer));
                for p in blocking_problems(&fallback, record) {
                    if !blockers.contains(&p) {
                        blockers.push(p);
                    }
                }
            }
        } else if record.scope.area.is_some() {
            // Judged on the values that apply inside the area.
            let mut fallback = record.clone();
            fallback.values = inherited(records, record, None);
            blockers = blocking_problems(&fallback, record);
        } else {
            let board = records
                .iter()
                .copied()
                .find(|r| r.kind == record.kind && r.scope.is_board_wide())
                .or_else(|| pcb.board_rule_of(record.kind))
                // A kind no board holds a record of (`return_path`) inherits nothing.
                .unwrap_or(record);
            blockers = blocking_problems(board, record);
        }
        for p in blockers {
            out.push(Problem {
                rule: record.uuid,
                kind: record.kind,
                net_class: record.scope.net_class,
                diff_pair: record.scope.diff_pair,
                area: record.scope.area,
                value: p.field.path().to_owned(),
                problem: p.problem,
                message: p.message(),
            });
        }
    }
    out
}

/// Validates every rule record of `pcb`, comparing limits with `presets` (the Fab Presets
/// of its Output Jobs).
pub fn validate(pcb: &PcbDocument, presets: &[PresetRules]) -> Validation {
    let mut notes = Vec::new();
    let class_name = |record: &DesignRule| {
        record
            .scope
            .net_class
            .and_then(|c| pcb.net_class(c))
            .map_or_else(
                || "the board".to_owned(),
                |c| format!("Net Class {:?}", c.name),
            )
    };
    for f in outside_presets(pcb, presets) {
        let way = match f.limit {
            Limit::Min => "below",
            Limit::Max => "above",
        };
        let mut note = Note::new(
            NoteKind::OutsidePreset,
            format!(
                "`{}` {} of {} is {way} {}'s limit {}",
                f.field.path(),
                f.record.kind.id(),
                class_name(f.record),
                f.preset,
                match f.preset_limit {
                    reda_model::Measurement::Length(n) => mm(n),
                    reda_model::Measurement::Count(n) => n.to_string(),
                    reda_model::Measurement::RatioMillionths(n) =>
                        format!("{}:1", reda_model::geom::exact_decimal(n, 1_000_000)),
                    reda_model::Measurement::Area(n) => format!("{n} nm²"),
                    reda_model::Measurement::Delay(n) => format!("{n} fs"),
                    reda_model::Measurement::Angle(a) => format!("{} millidegrees", a.0),
                }
            ),
        )
        .on(f.record)
        .value(f.field);
        note.preset = Some(f.preset);
        notes.push(note);
    }
    let records: Vec<_> = pcb.rules().collect();
    // A `return_path` record supplies all its values and inherits none, and a `length`
    // record has no board-wide record to inherit from, so neither equals or undercuts an
    // inherited value.
    for record in pcb
        .rules()
        .filter(|r| !r.scope.is_board_wide() && r.kind.has_board_record())
    {
        if record.scope.layers.is_some()
            || record.scope.net_class_pair.is_some()
            || record.scope.diff_pair.is_some()
            || record.scope.area.is_some()
        {
            let layers: Vec<_> = pcb
                .copper_layers()
                .filter(|l| {
                    record
                        .scope
                        .layers
                        .as_ref()
                        .is_none_or(|s| s.priority(l).is_some())
                })
                .collect();
            if layers.is_empty() {
                notes.push(
                    Note::new(
                        NoteKind::NoMatchingLayers,
                        "No copper Layer matches this rule".into(),
                    )
                    .on(record),
                );
                continue;
            }
            for field in record.values.set_fields() {
                let Some(value) = record.values.get(field) else {
                    continue;
                };
                if let Some(pair) = record.scope.net_class_pair {
                    let below = layers.iter().any(|l| {
                        pair.iter().any(|&class| {
                            super::resolve_for_classes(
                                pcb,
                                &[class],
                                Some(l.uuid),
                                record.kind,
                                field,
                            )
                            .is_some_and(|s| s.value.length() > value.length())
                        })
                    });
                    if below && record.enabled {
                        notes.push(
                            Note::new(
                                NoteKind::PairBelowClass,
                                format!(
                                    "Pair clearance {} is lower than a class's own",
                                    field.path()
                                ),
                            )
                            .on(record)
                            .value(field),
                        );
                    }
                }
                if layers.iter().all(|l| {
                    let parent = match &record.scope.net_class_pair {
                        Some([a, b]) => {
                            let classes =
                                [Some(std::slice::from_ref(a)), Some(std::slice::from_ref(b))];
                            let at = |area| {
                                super::resolve_class_pair(
                                    pcb,
                                    classes,
                                    Some(l.uuid),
                                    area,
                                    record.kind,
                                    field,
                                    Some(record.uuid),
                                )
                            };
                            at(record.scope.area)
                                .or_else(|| record.scope.area.and_then(|_| at(None)))
                                .map(|s| s.value)
                        }
                        None => {
                            let layer = record.kind.accepts_layers().then_some(*l);
                            inherited(&records, record, layer).get(field)
                        }
                    };
                    parent == Some(value)
                }) {
                    notes.push(
                        Note::new(
                            NoteKind::SameAsInherited,
                            format!(
                                "{} equals the inherited value on each matching Layer",
                                field.path()
                            ),
                        )
                        .on(record)
                        .value(field),
                    );
                }
            }
            continue;
        }
        let board = pcb.board_rule(record.kind);
        for field in record.values.set_fields() {
            let (Some(mine), Some(theirs)) = (record.values.get(field), board.values.get(field))
            else {
                continue;
            };
            if mine == theirs {
                notes.push(
                    Note::new(
                        NoteKind::SameAsInherited,
                        format!(
                            "`{}` of {} equals the board's",
                            field.path(),
                            class_name(record)
                        ),
                    )
                    .on(record)
                    .value(field),
                );
                continue;
            }
            if !record.enabled || field.is_preferred() {
                continue;
            }
            let (Some(mine), Some(theirs)) = (mine.length(), theirs.length()) else {
                continue;
            };
            if matches!(
                record.kind,
                RuleKind::MaskExpansion | RuleKind::PasteExpansion
            ) {
                continue;
            }
            let is_max = matches!(
                field,
                RuleField::Max
                    | RuleField::DiameterMax
                    | RuleField::HoleMax
                    | RuleField::WidthMax
                    | RuleField::GapMax
                    | RuleField::UncoupledLengthMax
            );
            let weaker = if is_max { mine > theirs } else { mine < theirs };
            if weaker {
                notes.push(
                    Note::new(
                        NoteKind::WeakerThanBoard,
                        format!(
                            "`{}` of {} allows less than the board's {}",
                            field.path(),
                            class_name(record),
                            mm(theirs)
                        ),
                    )
                    .on(record)
                    .value(field),
                );
            }
        }
    }
    notes.extend(area_notes(pcb));
    for class in pcb.net_classes() {
        if !pcb.nets().any(|n| n.classes.contains(&class.uuid)) {
            let mut note = Note::new(
                NoteKind::ClassWithoutNets,
                format!("Net Class {:?} has no Nets", class.name),
            );
            note.net_class = Some(class.uuid);
            notes.push(note);
        }
    }
    for kind in [RuleKind::MaskExpansion, RuleKind::PasteExpansion] {
        let record = pcb.board_rule(kind);
        if !record.enabled {
            notes.push(
                Note::new(
                    NoteKind::OutputsChange,
                    format!(
                        "the board-wide `{}` rule is disabled, so the outputs have no expansion{}",
                        kind.id(),
                        if kind == RuleKind::MaskExpansion {
                            " and untented Vias"
                        } else {
                            ""
                        }
                    ),
                )
                .on(record),
            );
        }
    }
    let problems = problems(pcb);
    notes.extend(net_range_notes(pcb, &problems));
    Validation { problems, notes }
}

/// The Rule Area notes: a Rule Area that no
/// record names, and an area record value lower than a Net Class or class pair value it
/// overrides inside the area (an area record of no class overrides every class; one of a
/// class, that class and the class pairs with it).
fn area_notes(pcb: &PcbDocument) -> Vec<Note> {
    let mut notes = Vec::new();
    for area in pcb.rule_areas() {
        if crate::rule_area::naming_records(pcb, area.uuid).is_empty() {
            let mut note = Note::new(
                NoteKind::AreaWithoutRecords,
                format!("{}: no record names it, so it changes nothing.", area.name),
            );
            note.area = Some(area.uuid);
            notes.push(note);
        }
    }
    let class_name = |id: Uuid| {
        pcb.net_class(id)
            .map_or_else(|| crate::DEFAULT_NET_CLASS.to_owned(), |c| c.name.clone())
    };
    for record in pcb
        .rules()
        .filter(|r| r.enabled && r.scope.area.is_some() && r.scope.net_class_pair.is_none())
    {
        let area = pcb
            .rule_area(record.scope.area.expect("an area record"))
            .map_or_else(String::new, |a| a.name.clone());
        let overridden = pcb.rules().filter(|r| {
            r.kind == record.kind
                && r.enabled
                && r.scope.area.is_none()
                && r.scope.diff_pair.is_none()
                && r.scope.layers == record.scope.layers
                && match (r.scope.net_class, r.scope.net_class_pair) {
                    (Some(c), None) => record.scope.net_class.is_none_or(|own| own == c),
                    (None, Some(pair)) => record
                        .scope
                        .net_class
                        .is_none_or(|own| pair.contains(&own) || pair.contains(&Uuid::NIL)),
                    _ => false,
                }
        });
        for other in overridden {
            for field in record.values.set_fields() {
                if field.is_preferred() {
                    continue;
                }
                let (Some(mine), Some(theirs)) =
                    (record.values.length(field), other.values.length(field))
                else {
                    continue;
                };
                if mine >= theirs {
                    continue;
                }
                let whose = match (other.scope.net_class, other.scope.net_class_pair) {
                    (Some(c), _) => format!("Net Class {:?}", class_name(c)),
                    (_, Some([a, b])) => {
                        format!("class pair {:?} to {:?}", class_name(a), class_name(b))
                    }
                    _ => unreachable!("only class and class pair records are overridden"),
                };
                notes.push(
                    Note::new(
                        NoteKind::AreaBelowClass,
                        format!(
                            "`{}` of {} in Rule Area {area:?} is {}, below {whose}'s {}",
                            field.path(),
                            record.kind.id(),
                            mm(mine),
                            mm(theirs)
                        ),
                    )
                    .overriding(other)
                    .on(record)
                    .value(field),
                );
            }
        }
    }
    notes
}

/// Nets in Net Classes whose resolved ranges are invalid, where no single record of the
/// kind on the Net has a blocking problem of its own.
fn net_range_notes(pcb: &PcbDocument, problems: &[Problem]) -> Vec<Note> {
    let mut notes = Vec::new();
    for net in pcb.nets().filter(|n| !n.classes.is_empty()) {
        for kind in [
            RuleKind::TrackWidth,
            RuleKind::ViaSize,
            RuleKind::MicroviaSize,
            RuleKind::HoleSize,
        ] {
            if problems
                .iter()
                .any(|p| p.kind == kind && p.net_class.is_none_or(|c| net.classes.contains(&c)))
            {
                continue;
            }
            for layer in pcb.copper_layers() {
                for &triple in triples(kind) {
                    let get = |field: RuleField| {
                        super::resolve_on(pcb, Some(net.uuid), Some(layer.uuid), kind, field)
                            .and_then(|s| s.value.length())
                            .or_else(|| match field {
                                RuleField::DiameterPreferred if kind == RuleKind::ViaSize => {
                                    Some(pcb.stackup().through_type().diameter.start)
                                }
                                RuleField::HolePreferred if kind == RuleKind::ViaSize => {
                                    Some(pcb.stackup().through_type().hole)
                                }
                                _ => None,
                            })
                    };
                    for p in range_problems(triple, get) {
                        let mut note = Note::new(
                        NoteKind::NetRangeInvalid,
                        format!(
                            "the classes of Net {:?} combine into an invalid `{}` range: `{}` {}",
                            net.name,
                            kind.id(),
                            p.field.path(),
                            match p.problem {
                                ProblemKind::MinAboveMax => "is above the maximum",
                                _ => "is outside the range",
                            }
                        ),
                    )
                    .value(p.field);
                        note.kind = Some(kind);
                        note.net = Some(net.uuid);
                        if !notes.contains(&note) {
                            notes.push(note);
                        }
                    }
                }
            }
        }
    }
    notes
}

/// A length in mm, for messages.
fn mm(n: Nm) -> String {
    let s = format!("{:.4}", n.0 as f64 / 1e6);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{s} mm")
}
