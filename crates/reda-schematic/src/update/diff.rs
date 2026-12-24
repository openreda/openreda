//! What an Update from Library changes on one Component, aspect by aspect: the Part's
//! name, the Symbol with its Units and Pins (with the Nets each Pin leaves or joins), and
//! the alternate Footprints with their Pads, pin map and the Footprint choice.

use std::collections::BTreeSet;

use reda_model::look::Likeness;
use reda_model::{Body, Footprint, Pad, PinMap, PinType, Symbol, Unit, Uuid};
use schemars::JsonSchema;
use serde::Serialize;

use super::look::relaid;
use super::status::{Aspect, Content};

/// A value before and after.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct FromTo<T> {
    pub from: T,
    pub to: T,
}

/// One difference an update makes, under the aspect that brings it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PartChange {
    /// Fields: the Part was renamed.
    Name { from: String, to: String },
    /// Symbol: the Symbol changed; `name` is its name after, and `graphics` whether its
    /// drawing changed.
    Symbol {
        name: String,
        #[serde(default, skip_serializing_if = "is_false")]
        graphics: bool,
    },
    /// Symbol: a Unit new in the Symbol. It appears as unplaced.
    UnitAdded { unit: String },
    /// Symbol: a Unit gone from the Symbol. A placed one blocks the Component until the
    /// user deletes that Unit.
    UnitRemoved {
        unit: String,
        #[serde(default, skip_serializing_if = "is_false")]
        placed: bool,
    },
    /// Symbol: a Pin added, removed, renamed, retyped or moved, matched by number within
    /// its Unit. On a placed Unit, `leaves` and `joins` name the Nets the Pin leaves and
    /// joins: Wires never move, so a moved Pin may leave its Net.
    Pin {
        unit: String,
        number: String,
        #[serde(default, skip_serializing_if = "is_false")]
        added: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        removed: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<FromTo<String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        electrical_type: Option<FromTo<PinType>>,
        #[serde(default, skip_serializing_if = "is_false")]
        moved: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        leaves: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        joins: Option<String>,
    },
    /// Footprints: an alternate added, removed or changed. On a changed one, the Pad
    /// numbers added or removed and the Pads (by number) moved or resized. The PCB gets
    /// the change through Sync, not through the update.
    Footprint {
        footprint: Uuid,
        name: String,
        change: FootprintChange,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        pads_added: Vec<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        pads_removed: Vec<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        pads_moved: Vec<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        pads_resized: Vec<String>,
        /// Whether its Silkscreen, Courtyard, Assembly drawing or texts changed.
        #[serde(default, skip_serializing_if = "is_false")]
        graphics: bool,
        /// Its Bodies that changed other than in their looks.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        bodies: Vec<BodyChange>,
    },
    /// Footprints: the alternates kept are in a new order; the first is the default.
    FootprintOrder,
    /// Footprints: the pin-pad map overrides, old and new.
    PinMap { from: PinMap, to: PinMap },
    /// Appearance: a Body that keeps its layout looks otherwise. `revision` is the digest of
    /// its Model before and after, `finishes` says whether the finishes at hand changed,
    /// `finish` which one it shows (`null` = its base one), and `material` whether the colour
    /// put over it did.
    Look {
        footprint: Uuid,
        footprint_name: String,
        body: Uuid,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        revision: Option<FromTo<String>>,
        #[serde(default, skip_serializing_if = "is_false")]
        finishes: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        finish: Option<FromTo<Option<Uuid>>>,
        #[serde(default, skip_serializing_if = "is_false")]
        material: bool,
    },
    /// Appearance: what the Part prints and the finishes it asks for, by the digests of the
    /// records that say so.
    Print {
        from: Option<String>,
        to: Option<String>,
    },
    /// Footprints: the Component's Footprint choice changes (`null` = none).
    FootprintChoice {
        from: Option<Uuid>,
        to: Option<Uuid>,
    },
}

/// A Body of a Footprint that changed other than in its looks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct BodyChange {
    pub body: Uuid,
    /// The name of its Model, or `Extruded Body`.
    pub name: String,
    pub change: FootprintChange,
    /// For a modified one: what of it changed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<BodyPart>,
}

/// A part of a Body, each compared by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BodyPart {
    /// Its exact shape.
    Geometry,
    /// Its Named configurations, the largest size each may have, or which one is shown by default.
    Configurations,
    /// Where its contacts are, their numbers or the surfaces they are.
    Contacts,
    /// Where it stands.
    Placement,
    /// Which Pads its contacts are soldered to.
    Pads,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FootprintChange {
    Added,
    Removed,
    Modified,
}

fn is_false(b: &bool) -> bool {
    !b
}

impl PartChange {
    /// The aspect that brings this change.
    pub fn aspect(&self) -> Aspect {
        match self {
            PartChange::Name { .. } => Aspect::Fields,
            PartChange::Symbol { .. }
            | PartChange::UnitAdded { .. }
            | PartChange::UnitRemoved { .. }
            | PartChange::Pin { .. } => Aspect::Symbol,
            PartChange::Look { .. } | PartChange::Print { .. } => Aspect::Appearance,
            _ => Aspect::Footprints,
        }
    }

    /// Whether this change stops the update: a placed Unit gone from the Symbol.
    pub fn blocks(&self) -> bool {
        matches!(self, PartChange::UnitRemoved { placed: true, .. })
    }
}

/// Where a placed Pin's Net is, before and after the update: `None` for a Pin connected
/// to nothing.
pub(crate) trait PinNets {
    /// The Net of Pin `pin` (by UUID) of placed Unit `unit` before the update.
    fn before(&self, unit: Uuid, pin: Uuid) -> Option<String>;
    /// The same after it.
    fn after(&self, unit: Uuid, pin: Uuid) -> Option<String>;
}

/// How the Units of a Symbol before and after an update correspond.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnitMatch {
    /// By UUID: Update from Library.
    Uuid,
    /// By position in the Symbol's list: Replace Part.
    Index,
}

impl UnitMatch {
    /// The Unit of `new` that Unit `unit` of `old` becomes, if any.
    pub fn of<'a>(self, old: &Symbol, new: &'a Symbol, unit: Uuid) -> Option<&'a Unit> {
        match self {
            UnitMatch::Uuid => new.units.iter().find(|u| u.uuid == unit),
            UnitMatch::Index => {
                let i = old.units.iter().position(|u| u.uuid == unit)?;
                new.units.get(i)
            }
        }
    }

    /// The Unit of `old` that Unit `unit` of `new` comes from, if any.
    fn from<'a>(self, old: &'a Symbol, new: &Symbol, unit: Uuid) -> Option<&'a Unit> {
        self.of(new, old, unit)
    }
}

/// The Symbol changes from `old` to `new` for a Component whose placed Units are
/// `placed` (Unit instance UUID, Symbol Unit UUID in `old`), Units matched by `matching`.
pub(crate) fn symbol_changes(
    old: &Symbol,
    new: &Symbol,
    matching: UnitMatch,
    placed: &[(Uuid, Uuid)],
    nets: &dyn PinNets,
    out: &mut Vec<PartChange>,
) {
    if old == new {
        return;
    }
    out.push(PartChange::Symbol {
        name: new.name.clone(),
        graphics: old.graphics != new.graphics,
    });
    let instance = |unit: Uuid| placed.iter().find(|(_, u)| *u == unit).map(|(i, _)| *i);
    for unit in &old.units {
        if matching.of(old, new, unit.uuid).is_none() {
            out.push(PartChange::UnitRemoved {
                unit: unit.name.clone(),
                placed: instance(unit.uuid).is_some(),
            });
        }
    }
    for unit in &new.units {
        if matching.from(old, new, unit.uuid).is_none() {
            out.push(PartChange::UnitAdded {
                unit: unit.name.clone(),
            });
        }
    }
    for unit in &new.units {
        let Some(before) = matching.from(old, new, unit.uuid) else {
            continue;
        };
        let at = instance(before.uuid);
        let olds: Vec<_> = old.unit_pins(before.uuid).collect();
        let news: Vec<_> = new.unit_pins(unit.uuid).collect();
        let mut numbers: Vec<&str> = olds.iter().map(|p| p.number.as_str()).collect();
        for p in &news {
            if !numbers.contains(&p.number.as_str()) {
                numbers.push(&p.number);
            }
        }
        for number in numbers {
            let o = olds.iter().find(|p| p.number == number);
            let n = news.iter().find(|p| p.number == number);
            let before = at.zip(o).and_then(|(i, p)| nets.before(i, p.uuid));
            let after = at.zip(n).and_then(|(i, p)| nets.after(i, p.uuid));
            let name = (o.zip(n))
                .filter(|(o, n)| o.name != n.name)
                .map(|(o, n)| FromTo {
                    from: o.name.clone(),
                    to: n.name.clone(),
                });
            let electrical_type = (o.zip(n))
                .filter(|(o, n)| o.electrical_type != n.electrical_type)
                .map(|(o, n)| FromTo {
                    from: o.electrical_type,
                    to: n.electrical_type,
                });
            let moved = o.zip(n).is_some_and(|(o, n)| o.at != n.at);
            let (added, removed) = (o.is_none(), n.is_none());
            let changed = added || removed || name.is_some() || electrical_type.is_some() || moved;
            let net_changed = before != after;
            if !changed && !net_changed {
                continue;
            }
            let (leaves, joins) = if net_changed {
                (before, after)
            } else {
                (None, None)
            };
            out.push(PartChange::Pin {
                unit: unit.name.clone(),
                number: number.to_owned(),
                added,
                removed,
                name,
                electrical_type,
                moved,
                leaves,
                joins,
            });
        }
    }
}

/// The Footprints changes from `old` to `new`, and the Footprint choice change.
pub(crate) fn footprint_changes(
    old: &Content<'_>,
    new: &Content<'_>,
    (from, to): (Option<Uuid>, Option<Uuid>),
    alike: &dyn Likeness,
    out: &mut Vec<PartChange>,
) {
    let footprint = |fp: &Footprint, change: FootprintChange| PartChange::Footprint {
        footprint: fp.uuid,
        name: fp.name.clone(),
        change,
        pads_added: vec![],
        pads_removed: vec![],
        pads_moved: vec![],
        pads_resized: vec![],
        graphics: false,
        bodies: vec![],
    };
    for fp in new.footprints {
        match old.footprints.iter().find(|o| o.uuid == fp.uuid) {
            None => out.push(footprint(fp, FootprintChange::Added)),
            Some(o) if relaid(o, fp, alike) => out.push(footprint_change(o, fp, alike)),
            Some(_) => {}
        }
    }
    for fp in old.footprints {
        if !new.footprints.iter().any(|n| n.uuid == fp.uuid) {
            out.push(footprint(fp, FootprintChange::Removed));
        }
    }
    let kept = |a: &Content<'_>, b: &Content<'_>| -> Vec<Uuid> {
        (a.part.footprints.iter())
            .filter(|f| b.part.footprints.contains(f))
            .copied()
            .collect()
    };
    if kept(old, new) != kept(new, old) {
        out.push(PartChange::FootprintOrder);
    }
    if old.part.pin_map != new.part.pin_map {
        out.push(PartChange::PinMap {
            from: old.part.pin_map.clone(),
            to: new.part.pin_map.clone(),
        });
    }
    if from != to {
        out.push(PartChange::FootprintChoice { from, to });
    }
}

/// The name of a Body, as a change list shows it.
pub(crate) fn body_name(body: &Body) -> String {
    match body {
        Body::Model(body) => body.file_name.clone(),
        Body::Extruded(_) => "Extruded Body".into(),
    }
}

/// How the Bodies of `new` differ from those of `old`, but for their looks.
fn body_changes(old: &Footprint, new: &Footprint, alike: &dyn Likeness) -> Vec<BodyChange> {
    let row = |body: &Body, change, parts| BodyChange {
        body: body.uuid(),
        name: body_name(body),
        change,
        parts,
    };
    let mut out = Vec::new();
    for body in &new.bodies {
        match old.bodies.iter().find(|b| b.uuid() == body.uuid()) {
            None => out.push(row(body, FootprintChange::Added, vec![])),
            Some(before) => {
                let parts = body_parts(before, body, alike);
                if !parts.is_empty() {
                    out.push(row(body, FootprintChange::Modified, parts));
                }
            }
        }
    }
    let kept = |body: &&Body| new.bodies.iter().any(|b| b.uuid() == body.uuid());
    let removed = old.bodies.iter().filter(|b| !kept(b));
    out.extend(removed.map(|b| row(b, FootprintChange::Removed, vec![])));
    out
}

/// Which parts of a Body differ.
fn body_parts(old: &Body, new: &Body, alike: &dyn Likeness) -> Vec<BodyPart> {
    let mut out = Vec::new();
    match (old, new) {
        (Body::Extruded(a), Body::Extruded(b)) => {
            if (&a.outline, a.bottom, a.top) != (&b.outline, b.bottom, b.top) {
                out.push(BodyPart::Geometry);
            }
        }
        (Body::Model(a), Body::Model(b)) => {
            if a.model != b.model {
                match (alike.model_parts(&a.model)).zip(alike.model_parts(&b.model)) {
                    Some((a, b)) => {
                        let parts = [
                            (a.geometry != b.geometry, BodyPart::Geometry),
                            (
                                a.configurations != b.configurations,
                                BodyPart::Configurations,
                            ),
                            (a.contacts != b.contacts, BodyPart::Contacts),
                        ];
                        out.extend(parts.into_iter().filter(|(d, _)| *d).map(|(_, p)| p));
                    }
                    // STEP, or one that can't be read: it may be anything.
                    None => out.push(BodyPart::Geometry),
                }
            }
            if (a.offset, a.rotation) != (b.offset, b.rotation) {
                out.push(BodyPart::Placement);
            }
            if let (Some(a), Some(b)) = (&a.native, &b.native) {
                if a.configuration != b.configuration && !out.contains(&BodyPart::Configurations) {
                    out.push(BodyPart::Configurations);
                }
                if a.contacts != b.contacts {
                    out.push(BodyPart::Pads);
                }
            }
        }
        _ => out.push(BodyPart::Geometry),
    }
    out
}

/// How the layout of Footprint `new` differs from `old`'s, as an update preview lists it: a
/// `footprint` change (`modified`) with the Pad numbers added or removed, the Pads moved or
/// resized, and its Bodies.
pub fn footprint_change(old: &Footprint, new: &Footprint, alike: &dyn Likeness) -> PartChange {
    let numbers =
        |fp: &Footprint| -> BTreeSet<String> { fp.pads.iter().map(|p| p.number.clone()).collect() };
    let (o, n) = (numbers(old), numbers(new));
    let mut moved = BTreeSet::new();
    let mut resized = BTreeSet::new();
    let another = old.uuid != new.uuid;
    if another {
        // Another Footprint has Pads of its own, which only their numbers tell; several may
        // share one.
        for number in o.intersection(&n) {
            let of = |fp: &Footprint| -> Vec<Pad> {
                let own = fp.pads.iter().filter(|p| p.number == *number);
                own.cloned().collect()
            };
            let places = |pads: &[Pad]| {
                let mut out: Vec<_> = (pads.iter())
                    .map(|p| (p.at.x, p.at.y, p.rotation))
                    .collect();
                out.sort();
                out
            };
            let (before, after) = (of(old), of(new));
            if places(&before) != places(&after) {
                moved.insert(number.clone());
            }
            let fits = |a: &Pad, others: &[Pad]| others.iter().any(|b| same_size(a, b));
            if !(before.iter().all(|p| fits(p, &after)) && after.iter().all(|p| fits(p, &before))) {
                resized.insert(number.clone());
            }
        }
    }
    for pad in new.pads.iter().filter(|_| !another) {
        if let Some(before) = old.pads.iter().find(|p| p.uuid == pad.uuid) {
            if (before.at, before.rotation) != (pad.at, pad.rotation) {
                moved.insert(pad.number.clone());
            }
            if !same_size(before, pad) {
                resized.insert(pad.number.clone());
            }
        }
    }
    PartChange::Footprint {
        footprint: new.uuid,
        name: new.name.clone(),
        change: FootprintChange::Modified,
        pads_added: n.difference(&o).cloned().collect(),
        pads_removed: o.difference(&n).cloned().collect(),
        pads_moved: moved.into_iter().collect(),
        pads_resized: resized.into_iter().collect(),
        graphics: old.graphics != new.graphics || old.texts != new.texts,
        bodies: body_changes(old, new, alike),
    }
}

/// Whether two Pads have the same size and shape.
fn same_size(a: &Pad, b: &Pad) -> bool {
    a.shape == b.shape
        && a.width == b.width
        && a.height == b.height
        && a.corner_ratio == b.corner_ratio
        && a.chamfer_ratio == b.chamfer_ratio
        && a.corners == b.corners
        && a.hole == b.hole
}

/// The Pins of `symbol` (other than Not Connected ones) that reach no Pad of `footprint`
/// through `pin_map`, as (Unit name, Pin number).
pub(crate) fn pins_without_pads(
    symbol: &Symbol,
    pin_map: &PinMap,
    footprint: &Footprint,
) -> Vec<(String, String)> {
    (symbol.pins.iter())
        .filter(|p| p.electrical_type != PinType::NotConnected)
        .filter(|p| {
            !(pin_map.pads_of(&p.number).iter())
                .any(|n| footprint.pads.iter().any(|pad| pad.number == *n))
        })
        .map(|p| {
            let unit = symbol.units.iter().find(|u| u.uuid == p.unit);
            (
                unit.map(|u| u.name.clone()).unwrap_or_default(),
                p.number.clone(),
            )
        })
        .collect()
}
