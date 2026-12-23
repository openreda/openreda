//! Auto-shrink: where the route won't fit
//! a gap at its own width, it narrows to the Net's `min` through the gap and returns to
//! its width past it.
//!
//! The mode runs once more at `min`, from the same budget, when the route at its own width
//! fell back or had to leave the corner path. The narrow result is taken when it works and
//! its total route is shorter. Then each of its segments goes back to the full width
//! wherever that keeps the rules: a segment that breaks them only through a gap keeps the
//! full width up to the gap and from the gap on, and only the stretch through it stays
//! narrow. A full-width piece no longer than the Net's `micro_segment` length stays narrow
//! too, so the necks leave no micro-segment.

use reda_model::geom::{Nm, Point};
use reda_model::{PcbDocument, RuleField, RuleKind, Uuid};
use reda_router::Budget;

use super::modes::{self, Found, distance, length};
use super::width::{WidthMode, mode_width_on};
use super::{Request, Step, checker, last_clear, push, vias};
use crate::copper::Copper;

/// `found`, the mode's result at the route's width, or the route narrowed through the gap
/// it would not fit.
#[allow(clippy::too_many_arguments, reason = "the move's whole setting")]
pub(super) fn shrink(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    corners: &[Point],
    found: Found,
    budget: &mut Budget,
) -> Found {
    let Some(min) = mode_width_on(pcb, r.net, Some(r.layer), WidthMode::Min, None) else {
        return found;
    };
    if min >= r.width {
        return found;
    }
    // The route's own length: the gap is what the route goes round, not what it pushes.
    let full = (found.fell_back.is_none()).then(|| found.route_length());
    if full.is_some_and(|c| c <= length(corners) + 1.0) {
        return found;
    }
    let narrow_r = Request {
        width: min,
        auto_shrink: false,
        layer_changes: r
            .layer_changes
            .iter()
            .map(|c| super::LayerChange {
                width: mode_width_on(pcb, r.net, Some(c.to_layer), WidthMode::Min, None)
                    .map_or(c.width, |m| m.min(c.width)),
                ..c.clone()
            })
            .collect(),
        ..r.clone()
    };
    let mut narrow = modes::run(copper, pcb, &narrow_r, steps, ends, corners, budget);
    if narrow.fell_back.is_some() || full.is_some_and(|c| narrow.route_length() >= c - 1.0) {
        return found;
    }
    // Widen back, on the Layer the narrow path runs on, at that Layer's full width.
    let (on, on_steps, on_ends, full_width) = match &mut narrow.via {
        Some(change) => {
            let full_width = r
                .layer_changes
                .iter()
                .find(|c| c.to_layer == change.to_layer)
                .map_or(change.width, |c| c.width);
            let (on, on_steps, on_ends) = modes::across(&narrow_r, steps, ends, change);
            change.width = full_width;
            (on, on_steps, on_ends, full_width)
        }
        None => (narrow_r.clone(), steps.to_vec(), ends.to_vec(), r.width),
    };
    let moved = push::Moved::of(&narrow.pushed);
    let restorations = vias::restored_lands(copper, pcb, &on, &on_steps, &on_ends, &narrow.path);
    // Widening back is not charged: it checks the path the mode found, as `finish` does.
    let unpaid = super::Tally::default();
    let check = checker(copper, pcb, &on, &restorations, &moved, &unpaid);
    let clear = |a: Point, b: Point| check(a, b, full_width).is_empty();
    let short = micro_segment(pcb, r.net);
    let (path, widths) = widen(
        &narrow.path,
        full_width,
        on.width,
        short,
        &clear,
        &|a, b| last_clear(&|x, y| check(x, y, full_width), a, b),
    );
    Found {
        path,
        widths,
        ..narrow
    }
}

/// The longest segment DRC flags as a micro-segment on `net`, or nothing.
fn micro_segment(pcb: &PcbDocument, net: Option<Uuid>) -> f64 {
    crate::rules::resolve(pcb, net, RuleKind::MicroSegment, RuleField::MaxLength)
        .and_then(|limit| limit.value.length())
        .map_or(0.0, |l| l.0 as f64)
}

/// `path`, a route at `narrow` width, split so every stretch that keeps the rules at
/// `full` width (`clear`) has it: each segment that doesn't is cut where it stops being
/// clear from either end (`reach(from, to)`, the last clear point from `from`), and only
/// the stretch between stays narrow. Full pieces no longer than `short` stay narrow.
/// Returns the points and each segment's width.
fn widen(
    path: &[Point],
    full: Nm,
    narrow: Nm,
    short: f64,
    clear: &impl Fn(Point, Point) -> bool,
    reach: &impl Fn(Point, Point) -> Point,
) -> (Vec<Point>, Vec<Nm>) {
    let mut points = vec![path[0]];
    let mut widths = Vec::new();
    for w in path.windows(2) {
        let (a, b) = (w[0], w[1]);
        if clear(a, b) {
            points.push(b);
            widths.push(full);
            continue;
        }
        let p = reach(a, b);
        let q = reach(b, a);
        let total = distance(a, b);
        let (ap, qb) = (distance(a, p), distance(q, b));
        if ap + qb >= total {
            points.push(b);
            widths.push(narrow);
            continue;
        }
        if ap > short {
            points.push(p);
            widths.push(full);
        }
        if qb > short {
            points.push(q);
            widths.push(narrow);
            points.push(b);
            widths.push(full);
        } else {
            points.push(b);
            widths.push(narrow);
        }
    }
    (points, widths)
}
