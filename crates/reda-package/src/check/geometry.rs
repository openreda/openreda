//! `geometry.json` and the configurations' roots: what refers to what, and whether each
//! solid's numbers make one.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use reda_model::Uuid;

use super::{Finder, ProvedBy};
use crate::brep::{self, Flaw, Proof};
use crate::files::Document;
use crate::geometry::{Curve, EdgeCurve, Frame, Geometry, Shape, Span, Trace};
use crate::issue::{Code, Issue};
use crate::package::{Package, Stop, walk};
use crate::profile;
use crate::real::Real;
use crate::rigid::{FRAME_TOLERANCE, residual};

/// Checks the rows, and returns each `brep` proved to be a sound solid.
pub(super) fn check(
    p: &Package,
    unswept: Vec<(Uuid, Flaw)>,
    issues: &mut Vec<Issue>,
) -> BTreeMap<Uuid, Arc<brep::Solid>> {
    let mut proven = BTreeMap::new();
    let before = issues.len();
    let mut find = Finder::new(Document::Geometry, issues);
    for (id, row) in &p.geometry {
        references(p, *id, &row.shape, &mut find);
        numbers(p, *id, &row.shape, &mut find);
    }
    if find.issues.len() > before {
        return proven;
    }
    cycles(p, &mut find);
    if find.issues.len() > before {
        return proven;
    }
    let used = configurations(p, &mut Finder::new(Document::Configurations, issues));
    let mut find = Finder::new(Document::Geometry, issues);
    for (id, row) in &p.geometry {
        if !used.contains(id) {
            let why = format!("no configuration uses this {}", row.shape.name());
            find.add(Code::GeometryUnreachable, *id, "", why);
            continue;
        }
        let swept = p.sweep(*id).is_some();
        if let Some(solid) = p.topology(*id) {
            match brep::prove(solid, p.manifest.tolerance as f64) {
                Proof::Proven(solid) => {
                    proven.insert(*id, Arc::from(solid));
                }
                Proof::Wrong(flaws) | Proof::Open(flaws) => {
                    // The first few say what to look at; a broken solid may have thousands.
                    let more = flaws.len().saturating_sub(FLAWS);
                    for (i, flaw) in flaws.into_iter().take(FLAWS).enumerate() {
                        let why = match more > 0 && i + 1 == FLAWS {
                            true => format!("{} (and {more} more like it)", flaw.why),
                            false => flaw.why,
                        };
                        // A sweep's own row has none of the faces it makes.
                        let (at, why) = match swept {
                            true => (String::new(), format!("as it is swept, {}: {why}", flaw.at)),
                            false => (flaw.at, why),
                        };
                        find.add(flaw.code, *id, at, why);
                    }
                }
            }
        }
    }
    for (id, flaw) in unswept {
        find.add(flaw.code, id, flaw.at, flaw.why);
    }
    windings(p, &mut find);
    proven
}

/// The solids that were proved before, `how` says which way, worked out again from their rows
/// without proving them; `None` when the rows can't be what was proved.
pub(super) fn solids_again(
    p: &Package,
    how: &BTreeMap<Uuid, ProvedBy>,
) -> Option<BTreeMap<Uuid, Arc<brep::Solid>>> {
    let tolerance = p.manifest.tolerance as f64;
    let solid = |(id, by): (&Uuid, &ProvedBy)| {
        let solid = brep::again(p.topology(*id)?, tolerance, *by)?;
        Some((*id, Arc::new(solid)))
    };
    how.iter().map(solid).collect()
}

/// A wire and its insulation follow one trace: where both are placed alike, no two such
/// sweeps may take the same room. Equal radii are the wall they share.
fn windings(p: &Package, find: &mut Finder<'_>) {
    let mut told = BTreeSet::new();
    for configuration in p.configurations.values() {
        let mut sweeps = Vec::new();
        for placed in p.occurrences(configuration) {
            if let Some(Shape::RoundSweep(sweep)) = p.solid(placed.solid) {
                sweeps.push((placed.solid, sweep, placed.placement));
            }
        }
        for (i, (a, first, at)) in sweeps.iter().enumerate() {
            for (b, second, place) in &sweeps[..i] {
                let apart = first.radii[0] >= second.radii[1] || second.radii[0] >= first.radii[1];
                let same = first.trace == second.trace && at == place;
                if same && !apart && told.insert((*a.max(b), *a.min(b))) {
                    let why =
                        format!("it takes the room of {b}, which is swept along the same trace");
                    find.add(Code::GeometryContact, *a, "/radii", why);
                }
            }
        }
    }
}

/// The most findings listed for one `brep`.
const FLAWS: usize = 20;

/// What a row's references must lead to.
fn references(p: &Package, id: Uuid, shape: &Shape, find: &mut Finder<'_>) {
    let mut must = |at: &str, target: Uuid, what: &str, fits: fn(&Shape) -> bool| match p
        .geometry
        .get(&target)
    {
        None => find.add(
            Code::ReferenceMissing,
            id,
            at,
            format!("there is no row {target}"),
        ),
        Some(row) if !fits(&row.shape) => {
            let why = format!("{target} is a {}, not {what}", row.shape.name());
            find.add(Code::ReferenceKind, id, at, why);
        }
        Some(_) => {}
    };
    let support = |s: &Shape| matches!(s, Shape::Support { .. });
    match shape {
        Shape::Instance(_) | Shape::Placement(_) => {
            let target = shape.target().expect("an occurrence has a target");
            must("/target", target, "a solid or an assembly", |s| {
                s.is_solid() || matches!(s, Shape::Assembly { .. })
            });
        }
        Shape::Assembly { children } => {
            for (i, child) in children.iter().enumerate() {
                let at = format!("/children/{i}");
                must(&at, *child, "an occurrence", |s| s.target().is_some());
            }
            let mut seen = BTreeSet::new();
            if let Some(i) = children.iter().position(|c| !seen.insert(*c)) {
                find.add(
                    Code::IdDuplicate,
                    id,
                    format!("/children/{i}"),
                    "the child is there twice",
                );
            }
        }
        Shape::RoundSweep(s) => must("/trace/support", s.trace.support, "a support", support),
        Shape::TraceExtrusion(e) => must("/support", e.support, "a support", support),
        Shape::Brep(b) => {
            for (i, edge) in b.edges.iter().enumerate() {
                if let Some(EdgeCurve::Trace(trace)) = &edge.curve {
                    must(
                        &format!("/edges/{i}/3/support"),
                        trace.support,
                        "a support",
                        support,
                    );
                }
            }
        }
        Shape::Prism(_) | Shape::Cylinder(_) | Shape::Support { .. } => {}
    }
}

/// Whether a row's own numbers make sense.
fn numbers(p: &Package, id: Uuid, shape: &Shape, find: &mut Finder<'_>) {
    let mut add = |code, at: String, why: &str| find.add(code, id, at, why);
    match shape {
        Shape::Prism(prism) => {
            for (code, corner, why) in profile::check(prism, p.manifest.tolerance) {
                add(code, format!("/profile/{corner}"), &why);
            }
        }
        Shape::Placement(placement) => frame(&placement.frame, "/frame", &mut add),
        Shape::Support { surface } => {
            if let Some(f) = surface.frame() {
                frame(f, "/surface/frame", &mut add);
            }
        }
        Shape::RoundSweep(sweep) => {
            if sweep.radii[0] < 0 || sweep.radii[0] >= sweep.radii[1] {
                let why = "the inner radius must be zero or more, and below the outer one";
                add(Code::GeometryDimension, "/radii".into(), why);
            }
            if sweep.tails.iter().any(|t| *t < 0) {
                add(
                    Code::GeometryDimension,
                    "/tails".into(),
                    "a tail can't be negative",
                );
            }
            trace(&sweep.trace, "/trace", &mut add);
        }
        Shape::TraceExtrusion(e) => {
            if e.vector.f64() == [0.0; 3] {
                add(
                    Code::GeometryDimension,
                    "/vector".into(),
                    "the vector has no length",
                );
            }
            let allowance = e.allowance_nm.f64();
            if !(0.0..=1000.0).contains(&allowance) {
                add(
                    Code::GeometryDimension,
                    "/allowanceNm".into(),
                    "must be from 0 to 1,000",
                );
            }
            spans(&e.loops, "/loops", &mut add);
        }
        // `brep::prove` looks into this one.
        Shape::Brep(_) | Shape::Cylinder(_) | Shape::Instance(_) | Shape::Assembly { .. } => {}
    }
}

type Add<'a> = dyn FnMut(Code, String, &str) + 'a;

fn frame(f: &Frame, at: &str, add: &mut Add<'_>) {
    if residual(f.x.f64(), f.y.f64()) > FRAME_TOLERANCE {
        add(
            Code::GeometryFrame,
            at.into(),
            "X and Y are not square and of unit length",
        );
    }
}

fn increasing(interval: &[Real; 2], at: String, add: &mut Add<'_>) {
    if interval[0].f64() >= interval[1].f64() {
        add(Code::GeometryDimension, at, "the interval doesn't increase");
    }
}

fn trace(t: &Trace, at: &str, add: &mut Add<'_>) {
    increasing(&t.interval.0, format!("{at}/interval"), add);
    curve(&t.uv, format!("{at}/uv"), add);
}

/// The trims of `loops`: each span's interval and curve.
pub(super) fn spans(loops: &[Vec<Span>], at: &str, add: &mut Add<'_>) {
    for (i, list) in loops.iter().enumerate() {
        for (j, span) in list.iter().enumerate() {
            increasing(&span.interval.0, format!("{at}/{i}/{j}/interval"), add);
            curve(&span.uv, format!("{at}/{i}/{j}"), add);
        }
    }
}

/// A spline's knots and poles in the numbers its degree needs.
fn curve<const N: usize>(c: &Curve<N>, at: String, add: &mut Add<'_>) {
    if let Curve::Spline { axis, poles } = c
        && let Some(why) = spline(axis.degree, axis.periodic, &axis.knots, poles.len())
    {
        add(Code::GeometryDimension, at, why);
    }
}

/// Why a spline axis can't be evaluated, if it can't.
fn spline(
    degree: u32,
    periodic: bool,
    knots: &[(Real, u32)],
    poles: usize,
) -> Option<&'static str> {
    let rising = knots.windows(2).all(|w| w[0].0.f64() < w[1].0.f64());
    let expanded: usize = knots.iter().map(|k| k.1 as usize).sum();
    let ends = (knots.first()?.1, knots.last()?.1);
    if !rising {
        return Some("the knots don't increase");
    }
    match periodic {
        false if expanded != poles + degree as usize + 1 => Some(
            "the knots, with their multiplicities, must number the poles plus the degree plus one",
        ),
        true if ends.0 != ends.1 => {
            Some("a periodic spline's end knots need the same multiplicity")
        }
        true if expanded - ends.1 as usize != poles => {
            Some("a periodic spline needs as many poles as knots before its last")
        }
        _ => None,
    }
}

/// No occurrence reaches itself.
fn cycles(p: &Package, find: &mut Finder<'_>) {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Open,
        Done,
    }
    let next = |id: Uuid| -> Vec<Uuid> {
        match &p.geometry[&id].shape {
            Shape::Assembly { children } => children.clone(),
            shape => shape.target().into_iter().collect(),
        }
    };
    let mut marks: BTreeMap<Uuid, Mark> = BTreeMap::new();
    for start in p.geometry.keys() {
        if marks.contains_key(start) {
            continue;
        }
        // An explicit stack: a long chain must not overflow the thread's.
        let mut stack = vec![(*start, next(*start))];
        marks.insert(*start, Mark::Open);
        while let Some((id, rest)) = stack.last_mut() {
            let id = *id;
            match rest.pop() {
                None => {
                    marks.insert(id, Mark::Done);
                    stack.pop();
                }
                Some(to) => match marks.get(&to) {
                    None => {
                        marks.insert(to, Mark::Open);
                        stack.push((to, next(to)));
                    }
                    Some(Mark::Open) => {
                        find.add(
                            Code::GeometryCycle,
                            id,
                            "",
                            format!("it places itself, through {to}"),
                        );
                        return;
                    }
                    Some(Mark::Done) => {}
                },
            }
        }
    }
}

/// Each configuration's roots, and every row some configuration reaches.
fn configurations(p: &Package, find: &mut Finder<'_>) -> BTreeSet<Uuid> {
    let mut used = BTreeSet::new();
    for (id, c) in &p.configurations {
        if c.roots.windows(2).any(|w| w[0] >= w[1]) {
            find.add(
                Code::JsonOrder,
                *id,
                "/roots",
                "the roots are not sorted, or repeat",
            );
        }
        let mut sound = true;
        for (i, root) in c.roots.iter().enumerate() {
            let (code, why) = match p.geometry.get(root).map(|g: &Geometry| &g.shape) {
                Some(shape) if shape.target().is_some() => continue,
                Some(shape) => {
                    let why = format!("{root} is a {}, not an occurrence", shape.name());
                    (Code::ReferenceKind, why)
                }
                None => (Code::ReferenceMissing, format!("there is no row {root}")),
            };
            sound = false;
            find.add(code, *id, format!("/roots/{i}"), why);
        }
        if !sound {
            continue;
        }
        match walk(&p.geometry, &c.roots, &mut |_, _, _| {}) {
            Ok(()) => {}
            Err(Stop::TooDeep) => {
                find.add(
                    Code::BudgetDepth,
                    *id,
                    "/roots",
                    "occurrences nest more than 32 deep",
                );
            }
            Err(Stop::TooMany | Stop::Broken) => {
                find.add(
                    Code::BudgetOccurrences,
                    *id,
                    "/roots",
                    "it places over a million solids",
                );
            }
        }
        let mut open = c.roots.clone();
        while let Some(at) = open.pop() {
            if !used.insert(at) {
                continue;
            }
            match &p.geometry[&at].shape {
                Shape::Assembly { children } => open.extend(children),
                Shape::RoundSweep(s) => open.push(s.trace.support),
                Shape::TraceExtrusion(e) => open.push(e.support),
                Shape::Brep(b) => {
                    open.extend(b.edges.iter().filter_map(|e| match &e.curve {
                        Some(EdgeCurve::Trace(t)) => Some(t.support),
                        _ => None,
                    }));
                }
                shape => open.extend(shape.target()),
            }
        }
    }
    used
}
