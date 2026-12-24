//! `contacts.json` and the largest sizes of `configurations.json`: every contact seated
//! on a surface that is there, in every configuration it is in.

use std::collections::{BTreeMap, BTreeSet};

use reda_model::Uuid;

use super::Finder;
use crate::files::Document;
use crate::geometry::Shape;
use crate::issue::{Code, Issue};
use crate::package::{Package, resolve};
use crate::records::{Region, Scope, Seat};
use crate::solid::arc_miss;

/// Contact numbers several contacts may share, as Pads do: shield and mounting tabs.
const SHARED_NUMBERS: [&str; 2] = ["SH", "MP"];

pub(super) fn check(p: &Package, issues: &mut Vec<Issue>) {
    let mut find = Finder::new(Document::Contacts, issues);
    let mut numbers: BTreeSet<(Uuid, &str)> = BTreeSet::new();
    let mut unproven = BTreeSet::new();
    for (id, contact) in &p.contacts {
        if contact.seats.windows(2).any(|w| w[0].state >= w[1].state) {
            let why = "the seats are not sorted by configuration, or one has two";
            find.add(Code::ContactState, *id, "/seats", why);
        }
        for (i, s) in contact.seats.iter().enumerate() {
            let at = format!("/seats/{i}");
            let shared = SHARED_NUMBERS.contains(&contact.number.as_str());
            if !shared && !numbers.insert((s.state, &contact.number)) {
                let why = format!(
                    "another contact is number {} in this configuration",
                    contact.number
                );
                find.add(Code::ContactNumber, *id, "/number", why);
            }
            if let Some((solid, region)) =
                target(p, s.state, &s.path, s.region, *id, &at, &mut find)
            {
                if !region.is_surface() {
                    let why = format!("the region is a {}, not a surface", region.scope.name());
                    find.add(Code::PathRegion, *id, format!("{at}/region"), why);
                } else {
                    let shape = &p.geometry[&solid].shape;
                    match seated(p, solid, region, s) {
                        Some(None) => {}
                        Some(Some(why)) => {
                            find.add(Code::ContactSeat, *id, format!("{at}/seat"), why)
                        }
                        None if unproven.insert(solid) => {
                            let why = format!(
                                "REDA can't check that a seat lies on this {}, as it isn't proven",
                                shape.name()
                            );
                            find.add(Code::ContactUnproven, *id, format!("{at}/seat"), why);
                        }
                        None => {}
                    }
                }
            }
        }
    }
    maxima(p, &mut Finder::new(Document::Configurations, issues));
}

/// The solid and region that a state, path and region name together, or why they don't.
pub(super) fn target<'p>(
    p: &'p Package,
    state: Uuid,
    path: &[Uuid],
    region: Uuid,
    row: Uuid,
    at: &str,
    find: &mut Finder<'_>,
) -> Option<(Uuid, &'p Region)> {
    let Some(configuration) = p.configurations.get(&state) else {
        let why = format!("there is no configuration {state}");
        find.add(Code::ReferenceMissing, row, format!("{at}/state"), why);
        return None;
    };
    let rooted = path
        .first()
        .is_some_and(|root| configuration.roots.contains(root));
    let Some((solid, _)) = resolve(&p.geometry, path).filter(|_| rooted) else {
        let why = "the path leads to no solid in this configuration";
        find.add(Code::PathUnknown, row, format!("{at}/path"), why);
        return None;
    };
    match p.surfaces.get(&region) {
        None => {
            let why = format!("there is no region {region}");
            find.add(Code::ReferenceMissing, row, format!("{at}/region"), why);
            None
        }
        Some(r) if r.solid != solid => {
            let why = format!(
                "the region is on {}, but the path leads to {solid}",
                r.solid
            );
            find.add(Code::PathRegion, row, format!("{at}/region"), why);
            None
        }
        Some(r) => Some((solid, r)),
    }
}

/// Whether a seat is on its region: `Some(Some(why))` when it isn't, `None` when the
/// solid can't be measured yet.
fn seated(p: &Package, solid: Uuid, region: &Region, seat: &Seat) -> Option<Option<String>> {
    // An arc may run between its two radii, and the seat be worked out from either.
    let arcs = match p.solid(solid) {
        Some(Shape::Prism(prism)) => arc_miss(prism),
        _ => 0.0,
    };
    let tolerance = p.manifest.tolerance as f64 + arcs;
    let at = seat.seat.f64();
    let off = p.distance_to_surface(solid, at)?;
    if off > tolerance {
        return Some(Some(format!("it is {off:.1} nm off the solid's surface")));
    }
    // How far inside a halfspace the seat is.
    let depth = |r: &Region| match &r.scope {
        Scope::Halfspace { plane } => {
            let [x, y, z, d] = plane.f64();
            let long = (x * x + y * y + z * z).sqrt();
            Some((d - x * at[0] - y * at[1] - z * at[2]) / long)
        }
        _ => None,
    };
    let elsewhere = match depth(region) {
        Some(depth) => depth < -tolerance,
        None => p
            .regions(region.solid)
            .filter_map(depth)
            .any(|d| d > tolerance),
    };
    Some(elsewhere.then(|| "it lies on another region of the solid".to_owned()))
}

/// A largest size is no smaller than what is modelled.
fn maxima(p: &Package, find: &mut Finder<'_>) {
    let mut unmeasured = BTreeMap::new();
    for (id, c) in &p.configurations {
        let Some(maximum) = &c.maximum else {
            continue;
        };
        match p.bounds(c) {
            Ok(bounds) => {
                let [length, width, _] = bounds.size();
                // A side rounded outwards may be up to 1 nm over at either end.
                let slack = if bounds.exact { 0 } else { 2 };
                let sizes = [
                    ("length", maximum.length, length),
                    ("width", maximum.width, width),
                    ("height", maximum.height, bounds.max[2]),
                ];
                for (name, largest, modelled) in sizes {
                    if largest.is_some_and(|l| l < modelled - slack) {
                        let why = format!("it is below the modelled {modelled} nm");
                        find.add(
                            Code::ConfigurationMaximum,
                            *id,
                            format!("/maximum/{name}"),
                            why,
                        );
                    }
                }
            }
            Err(why) => {
                unmeasured.insert(*id, why.message);
            }
        }
    }
    for (id, why) in unmeasured {
        let why = format!("the largest size can't be compared: {why}");
        find.add(Code::ConfigurationUnproven, id, "/maximum", why);
    }
}
