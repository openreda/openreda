//! Whether the contacts of a Model sit on the Pads of a Footprint:
//! the one check of it, for a family
//! that is resolved, a Model that is attached and the links of a Model Body. A Model and its
//! Footprint share their coordinates, so each contact is held against the Pads where it is.
//! Equal numbers in an equal box prove nothing: another grid with as many balls, or two
//! exchanged numbers, have those too.
//!
//! Which Pads a contact is soldered to is one thing, [`ContactPads`], and whether it fits
//! them another. The numbers are only what the first links are made from: a link that was
//! made by hand may join different ones, and a contact may have several Pads, or share one.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use reda_3d::{ContactShapes, Footing, Footings, Lead, THROUGH, Transform};
use reda_command::{CommandError, Contacts};
use reda_model::geom::{Nm, Point};
use reda_model::{Body, ContactPads, Footprint, ModelBody, ModelUse, Pad, Side, Uuid};
use reda_package::Package;
use schemars::JsonSchema;
use serde::Serialize;

use crate::resolve::listed;

/// The least of a contact's flat underside that has to lie on its Pads.
const ON_COPPER: f64 = 0.5;
/// How far the outline of a Pad may be from its arcs, in nm.
const CHORD: Nm = Nm(1_000);

/// What is wrong between a contact and its Pads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FaultCode {
    /// It has no Pad yet.
    Unlinked,
    /// The Footprint no longer has a Pad it is linked to.
    PadMissing,
    /// It isn't on any of its Pads.
    OffPad,
    /// One of its several Pads isn't under it.
    PadUntouched,
    /// Its Pad is on the other side of the board.
    OtherSide,
    /// It goes through the board, and its Pad has no hole.
    NoHole,
    /// It has no room in the hole.
    NoRoom,
    /// Most of its underside isn't on its Pads.
    OffCopper,
    /// It hangs above the board.
    Lifted,
}

impl FaultCode {
    pub const ALL: [FaultCode; 9] = [
        FaultCode::Unlinked,
        FaultCode::PadMissing,
        FaultCode::OffPad,
        FaultCode::PadUntouched,
        FaultCode::OtherSide,
        FaultCode::NoHole,
        FaultCode::NoRoom,
        FaultCode::OffCopper,
        FaultCode::Lifted,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            FaultCode::Unlinked => "contact.unlinked",
            FaultCode::PadMissing => "contact.pad_missing",
            FaultCode::OffPad => "contact.off_pad",
            FaultCode::PadUntouched => "contact.pad_untouched",
            FaultCode::OtherSide => "contact.other_side",
            FaultCode::NoHole => "contact.no_hole",
            FaultCode::NoRoom => "contact.no_room",
            FaultCode::OffCopper => "contact.off_copper",
            FaultCode::Lifted => "contact.lifted",
        }
    }

    /// What is wrong with the contacts named after it.
    fn sentence(self) -> &'static str {
        match self {
            FaultCode::Unlinked => "these contacts have no Pad",
            FaultCode::PadMissing => "these contacts are linked to a Pad that is gone",
            FaultCode::OffPad => "these contacts aren't on their Pads",
            FaultCode::PadUntouched => "these contacts don't reach all of their Pads",
            FaultCode::OtherSide => {
                "these contacts are on the other side of the board than their Pads"
            }
            FaultCode::NoHole => {
                "these contacts go through the board where their Pads have no hole"
            }
            FaultCode::NoRoom => "these contacts don't fit the holes of their Pads",
            FaultCode::OffCopper => "less than half of these contacts lies on their Pads",
            FaultCode::Lifted => "these contacts hang above the board",
        }
    }
}

/// One fault of one contact.
#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub code: FaultCode,
    /// How much, or where it is instead.
    pub detail: Option<String>,
}

impl Fault {
    fn new(code: FaultCode) -> Fault {
        Fault { code, detail: None }
    }

    fn by(code: FaultCode, detail: String) -> Fault {
        Fault {
            code,
            detail: Some(detail),
        }
    }
}

/// How a contact meets the board.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Meets {
    /// It lies on it, on the side the part is on.
    OnTop,
    /// It goes through.
    Through,
    /// It lies against the other side.
    Underneath,
}

/// One contact in one configuration, on the Pads it is linked to.
#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub configuration: Uuid,
    /// In nm, in the Footprint's coordinates; z from the board's surface.
    pub seat: [f64; 3],
    pub meets: Meets,
    /// How much of its flat underside lies on its Pads, from 0 to 1; `None` for a lead, a
    /// ball, or a solid that couldn't be measured.
    pub on_copper: Option<f64>,
    /// How much of each Pad it covers, from 0 to 1, for the Pads that `on_copper` is about.
    pub covers: Vec<(Uuid, f64)>,
    /// The narrowest gap between the lead and the wall of its hole, in nm: less than zero
    /// when it doesn't fit.
    pub room: Option<f64>,
    pub faults: Vec<Fault>,
}

/// One contact and its Pads.
#[derive(Clone, Debug, PartialEq)]
pub struct Reviewed {
    pub contact: Uuid,
    pub number: String,
    /// What it is linked to, whether or not the Footprint has it.
    pub pads: Vec<Uuid>,
    /// What is wrong in every configuration.
    pub faults: Vec<Fault>,
    /// One per configuration it is in.
    pub fits: Vec<Fit>,
}

impl Reviewed {
    /// Everything wrong with it, each code once.
    pub fn all_faults(&self) -> Vec<&Fault> {
        let mut out: Vec<&Fault> = Vec::new();
        for fault in (self.faults.iter()).chain(self.fits.iter().flat_map(|f| &f.faults)) {
            if !out.iter().any(|f| f.code == fault.code) {
                out.push(fault);
            }
        }
        out
    }
}

/// Every contact of a Model on a Footprint, and the Pads that none is linked to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Review {
    /// In the order of their numbers.
    pub contacts: Vec<Reviewed>,
    /// Pads with a number that no linked Pad has.
    pub bare: Vec<Uuid>,
}

/// Holds the contacts at `footings` against `footprint`, each on the Pads `links` gives it.
pub fn review(footings: &Footings, footprint: &Footprint, links: &[ContactPads]) -> Review {
    let slack = footings.tolerance as f64;
    let pads: BTreeMap<Uuid, &Pad> = footprint.pads.iter().map(|p| (p.uuid, p)).collect();
    let mut contacts: Vec<Reviewed> = (footings.contacts.iter())
        .map(|contact| {
            let link = links.iter().find(|l| l.contact == contact.id);
            let linked = link.map_or(&[][..], |l| &l.pads);
            let own: Vec<&Pad> = linked.iter().filter_map(|p| pads.get(p).copied()).collect();
            let mut faults = Vec::new();
            if linked.is_empty() {
                faults.push(Fault::new(FaultCode::Unlinked));
            }
            if own.len() < linked.len() {
                faults.push(Fault::new(FaultCode::PadMissing));
            }
            Reviewed {
                contact: contact.id,
                number: contact.number.clone(),
                pads: linked.to_vec(),
                faults,
                fits: (contact.seats.iter())
                    .map(|seat| fit(seat, &own, footprint, slack))
                    .collect(),
            }
        })
        .collect();
    contacts.sort_by(|a, b| {
        reda_schematic::natural_cmp(&a.number, &b.number).then(a.contact.cmp(&b.contact))
    });
    let linked: BTreeSet<Uuid> = contacts
        .iter()
        .flat_map(|c| c.pads.iter().copied())
        .collect();
    // Pads with one number are one electrically, such as a thermal Pad and its vias.
    let served: BTreeSet<&str> = (footprint.pads.iter())
        .filter(|p| linked.contains(&p.uuid))
        .map(|p| p.number.as_str())
        .collect();
    let bare = footprint.pads.iter();
    let bare = bare.filter(|p| !p.number.is_empty() && !served.contains(p.number.as_str()));
    Review {
        contacts,
        bare: bare.map(|p| p.uuid).collect(),
    }
}

/// `at` on `own`, its Pads on `footprint`.
fn fit(at: &Footing, own: &[&Pad], footprint: &Footprint, slack: f64) -> Fit {
    let meets = match (at.is_under(), at.goes_through()) {
        (true, _) => Meets::Underneath,
        (_, true) => Meets::Through,
        _ => Meets::OnTop,
    };
    let mut out = Fit {
        configuration: at.configuration,
        seat: at.seat,
        meets,
        on_copper: None,
        covers: Vec::new(),
        room: None,
        faults: Vec::new(),
    };
    if meets == Meets::OnTop && at.seat[2] > THROUGH {
        let height = format!("{:.3} mm", at.seat[2] / 1e6);
        out.faults.push(Fault::by(FaultCode::Lifted, height));
    }
    if own.is_empty() {
        return out;
    }
    let here: Vec<&Pad> = own
        .iter()
        .copied()
        .filter(|p| is_beside(p, meets))
        .collect();
    if here.is_empty() {
        out.faults.push(Fault::new(FaultCode::OtherSide));
    }
    // A Pad on the wrong side is still held against the place, to name both faults.
    let near: &[&Pad] = if here.is_empty() { own } else { &here };
    let seat = Point::new(Nm(at.seat[0].round() as i64), Nm(at.seat[1].round() as i64));
    let gap = |pads: &[&Pad]| nearest(pads, seat, meets == Meets::Through);
    let flat = at.flat.as_ref().filter(|_| meets != Meets::Through);
    if let Some(flat) = flat {
        let outlines: Vec<Vec<[i64; 2]>> = near.iter().map(|p| outline(p)).collect();
        let size = flat.size();
        out.on_copper = Some(flat.on(&outlines) / size);
        out.covers = (near.iter().zip(&outlines))
            .map(|(pad, outline)| {
                let covered = flat.on(std::slice::from_ref(outline));
                (pad.uuid, (covered / ring_size(outline)).min(1.0))
            })
            .collect();
    }
    // The middle of a contact may be over the gap between two of its Pads.
    let held = out.on_copper.is_some_and(|on| on >= ON_COPPER);
    let off = gap(near);
    if off > slack && !held {
        let numbered = footprint.pads.iter().filter(|p| !p.number.is_empty());
        let mut others = numbered.filter(|p| is_beside(p, meets));
        let other = others.find(|p| gap(&[p]) <= slack);
        out.faults.push(Fault::by(
            FaultCode::OffPad,
            match other {
                Some(other) => format!("on Pad {}", other.number),
                None => format!("{:.3} mm off", off / 1e6),
            },
        ));
        return out;
    }
    if meets == Meets::Through {
        if near.iter().all(|p| p.hole.is_none()) {
            out.faults.push(Fault::new(FaultCode::NoHole));
        } else if let Some(lead) = &at.lead {
            let room = near.iter().map(|pad| room(lead, pad));
            let room = room.fold(f64::NEG_INFINITY, f64::max);
            out.room = Some(room);
            if room < -slack {
                let over = format!("{:.3} mm too tight", -room / 1e6);
                out.faults.push(Fault::by(FaultCode::NoRoom, over));
            }
        }
    }
    if let Some(on) = out.on_copper.filter(|on| *on < ON_COPPER) {
        let share = format!("{:.0} %", on * 100.0);
        out.faults.push(Fault::by(FaultCode::OffCopper, share));
    }
    let missed = |pad: &&Pad| match out.covers.iter().find(|(id, _)| *id == pad.uuid) {
        Some((_, covered)) => *covered == 0.0,
        None => gap(&[pad]) > slack,
    };
    if own.len() > 1 && own.iter().any(missed) {
        out.faults.push(Fault::new(FaultCode::PadUntouched));
    }
    out
}

/// Whether a contact that `meets` the board can reach `pad` from where it is. A hole goes
/// to both sides.
fn is_beside(pad: &Pad, meets: Meets) -> bool {
    pad.hole.is_some()
        || match meets {
            Meets::OnTop => pad.copper_side() != Some(Side::Bottom),
            Meets::Underneath => pad.copper_side() == Some(Side::Bottom),
            // A lead comes out below any Pad: that it has no hole is said instead.
            Meets::Through => true,
        }
}

/// The copper of `pad`, in nm, in the Footprint's coordinates.
fn outline(pad: &Pad) -> Vec<[i64; 2]> {
    let points = pad.outline().polygon(CHORD).into_iter();
    points
        .map(|p| (p + pad.at).rotated_about(pad.at, pad.rotation))
        .map(|p| [p.x.0, p.y.0])
        .collect()
}

/// The area inside `ring`, in nm².
fn ring_size(ring: &[[i64; 2]]) -> f64 {
    let next = ring.iter().cycle().skip(1);
    let twice: i128 = (ring.iter().zip(next))
        .map(|(a, b)| i128::from(a[0]) * i128::from(b[1]) - i128::from(b[0]) * i128::from(a[1]))
        .sum();
    twice.abs() as f64 / 2.0
}

/// The narrowest gap between the wall of the hole of `pad` and `lead`, where it goes in and
/// at its thickest; no room at all without a hole.
fn room(lead: &Lead, pad: &Pad) -> f64 {
    let Some(hole) = pad.hole else {
        return f64::NEG_INFINITY;
    };
    // A hole is round at its ends, so what is in it is so when its corners are.
    let (a, b) = hole.ends();
    let radius = hole.diameter().0 as f64 / 2.0;
    let point = |[x, y]: &[f64; 2]| Point::new(Nm(x.round() as i64), Nm(y.round() as i64));
    let entry = lead.entry.iter().map(|c| own_frame(pad, point(c)));
    // Below that it may be bent to the side, but not be thicker than the hole.
    let thickest = lead.girth.iter().map(|c| own_frame(pad, point(c) + pad.at));
    let gaps = (entry.chain(thickest)).map(|corner| radius - from_segment(corner, a, b));
    gaps.fold(f64::INFINITY, f64::min)
}

/// Why the contacts of `package` don't sit on the Pads of `footprint`: none when each fits
/// Pads of its own number in every configuration it is in, and every numbered Pad has a
/// contact. `package` lies where its own coordinates put it.
pub fn contact_faults(package: &Package, footprint: &Footprint) -> Vec<String> {
    let footings = ContactShapes::of(package).placed(&Transform::IDENTITY);
    numbered_faults(&footings, footprint)
}

/// [`contact_faults`] of a package whose contacts are at `footings`.
pub(crate) fn numbered_faults(footings: &Footings, footprint: &Footprint) -> Vec<String> {
    faults(
        footings,
        footprint,
        &contact_pads(footings, footprint),
        true,
    )
}

/// Why `body`, which places the package whose contacts are `shapes`, doesn't fit the Pads it
/// is linked to on `footprint`.
pub(crate) fn linked_faults(
    shapes: &ContactShapes,
    body: &ModelBody,
    footprint: &Footprint,
) -> Vec<String> {
    let links = body.native.as_ref().map_or(&[][..], |n| &n.contacts);
    faults(&shapes.placed(&placement(body)), footprint, links, false)
}

/// The faults of a [`review`], each code in one sentence. `numbered` links were made from
/// the numbers, so what they lack is said of those.
fn faults(
    footings: &Footings,
    footprint: &Footprint,
    links: &[ContactPads],
    numbered: bool,
) -> Vec<String> {
    let found = review(footings, footprint, links);
    let mut by_code: BTreeMap<FaultCode, BTreeSet<String>> = BTreeMap::new();
    for contact in &found.contacts {
        for fault in contact.all_faults() {
            by_code
                .entry(fault.code)
                .or_default()
                .insert(match &fault.detail {
                    Some(detail) => format!("{} ({detail})", contact.number),
                    None => contact.number.clone(),
                });
        }
    }
    let name = &footprint.name;
    let mut out: Vec<String> = (by_code.into_iter())
        .map(|(code, contacts)| match code {
            FaultCode::Unlinked if numbered => {
                format!(
                    "Footprint {name} has no Pad for contact {}",
                    listed(contacts)
                )
            }
            FaultCode::OffPad if numbered => format!(
                "on Footprint {name} these contacts aren't on the Pad of their number: {}",
                listed(contacts)
            ),
            code => format!(
                "on Footprint {name} {}: {}",
                code.sentence(),
                listed(contacts)
            ),
        })
        .collect();
    let number = |pad: &Uuid| footprint.pads.iter().find(|p| p.uuid == *pad);
    let bare: BTreeSet<String> = (found.bare.iter().filter_map(number))
        .map(|p| p.number.clone())
        .collect();
    if !bare.is_empty() {
        out.push(format!(
            "Footprint {name} has Pads the shape has no contact for: {}",
            listed(bare)
        ));
    }
    out
}

/// Measures the contacts of a Model, or has them; `None` when the Model isn't there.
pub(crate) type Measured<'a> = &'a dyn Fn(&ModelUse) -> Option<Result<Contacts, String>>;

/// The contacts of the Model that `body` places, which `find` has measured.
pub(crate) fn shapes(
    body: &ModelBody,
    find: Measured<'_>,
) -> Result<Arc<ContactShapes>, CommandError> {
    let name = &body.file_name;
    if body.native.is_none() {
        return Err(CommandError::rejected(format!(
            "{name} is a STEP file, which has no contacts; only one of REDA's own Models has"
        )));
    }
    let found = find(&body.uses()).ok_or_else(|| {
        CommandError::not_found(format!(
            "Model {} is in no registered Library, the Project or this session",
            body.model
        ))
    })?;
    let found = found.map_err(|why| CommandError::rejected(format!("{name}: {why}")))?;
    (found.downcast()).map_err(|_| CommandError::internal("contacts of another kind"))
}

/// Where `body` puts its Model on the Footprint (mm).
pub(crate) fn placement(body: &ModelBody) -> Transform {
    Transform {
        rotation: body.rotation_matrix(),
        translation: body.translation(),
    }
}

/// The Pads each contact at `footings` is soldered to, by number and place: of the Pads of
/// `footprint` with its number, those it is on. One that is on none of them has them all,
/// for the check to say how far off they are.
pub(crate) fn contact_pads(footings: &Footings, footprint: &Footprint) -> Vec<ContactPads> {
    let slack = footings.tolerance as f64;
    let mut out = Vec::new();
    for contact in &footings.contacts {
        let own: Vec<&Pad> = same_number(footprint, &contact.number).collect();
        let reached = |pad: &&&Pad| contact.seats.iter().any(|seat| reaches(seat, pad, slack));
        let on: Vec<Uuid> = own.iter().filter(reached).map(|p| p.uuid).collect();
        let pads = match on.is_empty() {
            true => own.iter().map(|p| p.uuid).collect(),
            false => on,
        };
        out.extend(link(contact.id, pads));
    }
    out.sort_by_key(|c| c.contact);
    out
}

/// The Pads each of `contacts` has by its number alone, as [`contact_pads`] gives them where
/// no number has several.
pub(crate) fn numbered_pads<'a>(
    contacts: impl IntoIterator<Item = (Uuid, &'a str)>,
    footprint: &Footprint,
) -> Vec<ContactPads> {
    let mut out: Vec<ContactPads> = (contacts.into_iter())
        .filter_map(|(contact, number)| {
            let pads = same_number(footprint, number).map(|p| p.uuid).collect();
            link(contact, pads)
        })
        .collect();
    out.sort_by_key(|c| c.contact);
    out
}

/// The contacts of `footings` with their numbers.
pub(crate) fn numbers(footings: &Footings) -> impl Iterator<Item = (Uuid, &str)> {
    footings.contacts.iter().map(|c| (c.id, c.number.as_str()))
}

fn same_number<'f>(footprint: &'f Footprint, number: &str) -> impl Iterator<Item = &'f Pad> {
    let number = number.to_owned();
    (footprint.pads.iter()).filter(move |p| !number.is_empty() && p.number == number)
}

fn link(contact: Uuid, mut pads: Vec<Uuid>) -> Option<ContactPads> {
    pads.sort();
    pads.dedup();
    (!pads.is_empty()).then_some(ContactPads { contact, pads })
}

/// Whether the contact at `seat` touches `pad`.
fn reaches(seat: &Footing, pad: &Pad, slack: f64) -> bool {
    let meets = match (seat.is_under(), seat.goes_through()) {
        (true, _) => Meets::Underneath,
        (_, true) => Meets::Through,
        _ => Meets::OnTop,
    };
    let at = Point::new(
        Nm(seat.seat[0].round() as i64),
        Nm(seat.seat[1].round() as i64),
    );
    if !is_beside(pad, meets) {
        return false;
    }
    let flat = seat.flat.as_ref().filter(|_| meets != Meets::Through);
    nearest(&[pad], at, meets == Meets::Through) <= slack
        || flat.is_some_and(|flat| flat.on(&[outline(pad)]) > 0.0)
}

/// The Model Body of `footprint` that places the Model `shape`, if one does.
pub(crate) fn own_body(footprint: &Footprint, shape: Uuid) -> Option<&ModelBody> {
    footprint.bodies.iter().find_map(|body| match body {
        Body::Model(b) if b.native.as_ref().is_some_and(|n| n.id == shape) => Some(b),
        _ => None,
    })
}

/// How far `p` is from the segment from `a` to `b`, in nm.
fn from_segment(p: Point, a: Point, b: Point) -> f64 {
    let [px, py, bx, by] = [p.x - a.x, p.y - a.y, b.x - a.x, b.y - a.y].map(|v| v.0 as f64);
    let long = bx * bx + by * by;
    let share = match long == 0.0 {
        true => 0.0,
        false => ((px * bx + py * by) / long).clamp(0.0, 1.0),
    };
    (px - bx * share).hypot(py - by * share)
}

/// `at` in the frame of `pad`, about its anchor.
fn own_frame(pad: &Pad, at: Point) -> Point {
    let own = at.rotated_about(pad.at, -pad.rotation);
    Point::new(own.x - pad.at.x, own.y - pad.at.y)
}

/// How far `at` is outside the nearest of `pads`, in nm: zero or less on its copper or in
/// its hole. A `lead`, which goes into the board, has to be in the hole of a Pad that has one:
/// one that stands on the ring around it doesn't fit.
fn nearest(pads: &[&Pad], at: Point, lead: bool) -> f64 {
    let outside = |pad: &&Pad| {
        let own = own_frame(pad, at);
        let copper = -pad.outline().edge_distance(own);
        let Some(hole) = pad.hole else {
            return copper;
        };
        let (a, b) = hole.ends();
        let hole = from_segment(own, a, b) - hole.diameter().0 as f64 / 2.0;
        if lead { hole } else { hole.min(copper) }
    };
    pads.iter().map(outside).fold(f64::INFINITY, f64::min)
}
