//! What a pair route commits: the arcs that still keep the rules, a free end that is no
//! poor connection, loop removal for both Nets, and the one `batch` of steps.

use super::super::laid::{LaidPiece, chain_pieces};
use super::*;

/// What loop removal takes when the route joins its starts (on the Layer it started on) to
/// `ends` (on the Layer it is on): each Net's old path, and only when both can go. A Net
/// whose old path must stay keeps both, with its note. The route's narrowest width is
/// what the old path is compared with.
pub(super) fn removal(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    ends: [Point; 2],
    options: &LoopOptions,
) -> (Removal, Option<Note>) {
    let mut out = Removal::default();
    let stretches = r.stretches();
    let origin = stretches[0];
    let width = stretches.iter().map(|s| s.width).min().unwrap_or(r.width);
    for (i, &end) in ends.iter().enumerate() {
        let (removes, note) = loops::plan(
            pcb,
            copper,
            r.nets[i],
            RouteEnd {
                layer: origin.layer,
                at: origin.starts[i],
            },
            RouteEnd {
                layer: r.layer,
                at: end,
            },
            width,
            options,
        );
        if note.is_some() {
            return (Removal::default(), note);
        }
        out.objects.extend(removes.objects);
        out.keep.extend(removes.keep);
        out.removed.extend(removes.removed);
    }
    out.objects.sort();
    out.objects.dedup();
    (out, None)
}

/// `r` as [`commit`] lays it: sharp where a rounded corner's arcs would break the rules,
/// on every Layer, and a free end that would be a poor connection dropped back.
pub fn as_laid(copper: &Copper, pcb: &PcbDocument, r: &PairRoute) -> PairRoute {
    let mut out = r.clone();
    for i in 0..out.left.len() {
        let mut stretch = PairRoute {
            pushed: r.pushed.clone(),
            left: r.left[..i].to_vec(),
            ..r.left[i].route.clone()
        };
        stretch = arcs_kept(copper, pcb, &stretch);
        let left = &mut out.left[i];
        left.route.centre_arcs = stretch.centre_arcs;
        left.laid = left.route.geometry();
    }
    free_end_kept(copper, pcb, arcs_kept(copper, pcb, &out))
}

/// The steps that commit `r`, one `batch`: each split Track broken at the start, loop
/// removal's deletes and kept pieces for both Nets, then one `pcb.track.add` per Net.
pub fn commit(copper: &Copper, pcb: &PcbDocument, r: &PairRoute, options: &LoopOptions) -> Commit {
    commit_laid(copper, pcb, &as_laid(copper, pcb, r), options)
}

/// [`commit`] for a route already [laid](as_laid).
pub fn commit_laid(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &PairRoute,
    options: &LoopOptions,
) -> Commit {
    let mut out = Commit::default();
    let tracks = r.tracks();
    if tracks.iter().all(|t| t.len() < 2) && r.left.is_empty() {
        return out;
    }
    let ends = [0, 1].map(|i| *tracks[i].last().unwrap_or(&r.starts[i]));
    let (removes, note) = removal(copper, pcb, r, ends, options);
    out.removes = removes;
    out.note = note;
    let origin = r.stretches()[0];
    if let Some(split) = origin.split {
        for (track, at) in split.into_iter().zip(origin.starts) {
            if !out.removes.objects.contains(&track) {
                out.steps.push(json!({"id": "pcb.track.break",
                    "params": {"track": track, "at": point(at)}}));
            }
        }
    }
    out.steps.extend(out.removes.deletes(pcb));
    for piece in &out.removes.keep {
        let mut from = point(piece.from);
        if piece.sweep.0 != 0 {
            from["sweep"] = json!(piece.sweep.0);
        }
        out.steps.push(json!({"id": "pcb.track.add", "params": {
            "net": piece.net, "layer": piece.layer,
            "points": [from, point(piece.to)], "width": piece.width.0,
        }}));
    }
    for line in &r.pushed {
        out.steps.extend(super::super::push::commit_line(line));
    }
    out.route_start = out.steps.len();
    out.steps.extend(laid_pieces(r).iter().map(LaidPiece::step));
    out
}

/// The route's own copper as `laid` ([`as_laid`]) commits it, Layer by Layer: each Net's
/// Track there, then the Vias the route left it by.
pub fn laid_pieces(laid: &PairRoute) -> Vec<LaidPiece> {
    let mut out = Vec::new();
    for (i, stretch) in laid.stretches().into_iter().enumerate() {
        for ((points, fillets), net) in stretch.laid().into_iter().zip(laid.nets) {
            if points.len() < 2 {
                continue;
            }
            out.push(LaidPiece::Track {
                net,
                layer: stretch.layer,
                width: stretch.width,
                points,
                fillets,
            });
        }
        if let Some(left) = laid.left.get(i) {
            for (chain, net) in left.vias.iter().zip(laid.nets) {
                out.extend(chain_pieces(net, chain));
            }
        }
    }
    out
}

/// `r` with only the rounded corners whose arcs, on both Tracks, keep the rules with every
/// neighbour where the route leaves it, and with the other Net's Track: a later click may
/// have pushed one into the inside of an earlier bend, or brought the run back past it,
/// which then commits sharp, its gap still exact.
pub(super) fn arcs_kept(copper: &Copper, pcb: &PcbDocument, r: &PairRoute) -> PairRoute {
    let mut out = r.clone();
    let Some(first) = r.first else {
        return out;
    };
    let moved = Moved::of(&r.pushed);
    let board = (copper, pcb, &moved);
    let rails = Rails::of(r, first, &r.centre, &r.centre_arcs);
    let bad: Vec<Point> = (0..2)
        .flat_map(|n| {
            rails.fillets[n]
                .iter()
                .filter(move |f| !shape_hits(board, r, n, &f.geometry()).is_empty())
                .map(|f| r.centre[f.vertex])
                .collect::<Vec<_>>()
        })
        .collect();
    out.centre_arcs.retain(|a| !bad.contains(&a.at));
    loop {
        let rails = Rails::of(&out, first, &out.centre, &out.centre_arcs);
        let bad: Vec<Point> = (crowded(pcb, &out, &rails).into_iter())
            .map(|v| out.centre[v])
            .collect();
        if bad.is_empty() {
            return out;
        }
        out.centre_arcs.retain(|a| !bad.contains(&a.at));
    }
}

/// `r` ending free (on no targets) with no Track's end a poor connection, as the
/// `poor_connection` check sees one: a last leg so short after a corner that a Track's end
/// cap touches its own copper before the corner, its centre off it, goes, and the run ends
/// at the corner, judged the same way, as long as both Tracks' new last pieces run on
/// forward, longer than a micro-segment and clear of the board. The run's first leg goes
/// back to where the Lead-ins meet it, the Tracks ending on their Lead-ins; on a Layer the
/// route changed to, the run may go back past its first leg to the Vias, the route ending
/// at them with nothing on that Layer. Where no shorter run does, `r` stays as it is.
///
/// A Rule Area's edge has no Vias to end at: where what is past the edge ends nowhere
/// sound, the edge goes too, and the stretch before it ends free, its end Lead-ins dropped.
pub(super) fn free_end_kept(copper: &Copper, pcb: &PcbDocument, r: PairRoute) -> PairRoute {
    let out = trimmed(copper, pcb, r);
    let at_edge = out.left.last().is_some_and(LeftLayer::is_edge);
    if !at_edge || (out.first.is_some() && !poor_end(copper, pcb, &out)) {
        return out;
    }
    let mut left = out.left;
    let edge = left.pop().expect("an edge");
    free_end_kept(
        copper,
        pcb,
        PairRoute {
            left,
            pushed: out.pushed,
            end_lead_ins: None,
            ..edge.route
        },
    )
}

fn trimmed(copper: &Copper, pcb: &PcbDocument, r: PairRoute) -> PairRoute {
    if r.end_lead_ins.is_some() {
        return r;
    }
    let changed = r.left.last().is_some_and(|l| !l.is_edge());
    parallel::trim_free_end(
        r,
        |out: &mut PairRoute| {
            // One point left would carry no heading to lay the Lead-ins' joints square
            // across, so from a run of one leg the route goes back to its Vias.
            if changed && (1..=2).contains(&out.centre.len()) {
                out.centre.clear();
                out.centre_arcs.clear();
                out.lead_ins = [Vec::new(), Vec::new()];
                out.first = None;
                return true;
            }
            // A run of one leg goes too where it ends poorly, and the Tracks end where
            // their Lead-ins meet it: a run shorter than a Track's width, as Any Angle
            // Lead-ins lay to a click near the starts, leaves no corner a free end clears.
            if out.centre.len() == 2 && out.lead_ins.iter().all(|l| l.len() >= 2) {
                out.centre.pop();
                out.centre_arcs.clear();
                return true;
            }
            if out.centre.len() <= 2 {
                return false;
            }
            out.centre.pop();
            let n = out.centre.len();
            let inner = if n > 2 {
                out.centre[1..n - 1].to_vec()
            } else {
                Vec::new()
            };
            out.centre_arcs.retain(|a| inner.contains(&a.at));
            true
        },
        |r| poor_end(copper, pcb, r),
        |r| sound_end(copper, pcb, r),
    )
}

/// Whether either Track of `r` ends in a poor connection with its own copper, the lines
/// it pushed in their new places.
pub(super) fn poor_end(copper: &Copper, pcb: &PcbDocument, r: &PairRoute) -> bool {
    let hidden: Vec<Uuid> = r.pushed.iter().flat_map(|p| p.objects()).collect();
    r.laid()
        .iter()
        .zip(r.nets)
        .enumerate()
        .any(|(i, ((points, fillets), net))| {
            let pieces = arcs::pieces(points, fillets);
            let Some(((_, last), before)) = pieces.split_last() else {
                return false;
            };
            let mut own: Vec<Shape> = before
                .iter()
                .map(|(_, g)| Shape::track(g, r.width))
                .collect();
            own.extend(change::own_copper(pcb, r, i, r.layer));
            super::super::clipped::poor_end(
                copper,
                (r.layer, Some(net)),
                &hidden,
                &own,
                last.ends().1,
                r.width,
            )
        })
}

/// Whether both Tracks' last pieces run on in the run's last direction, longer than a
/// micro-segment, and keep the rules with the board and what `r` pushed. With no run, only
/// the Lead-ins, any direction does; with nothing after a Layer change, the route ends
/// soundly at its Vias.
pub(super) fn sound_end(copper: &Copper, pcb: &PcbDocument, r: &PairRoute) -> bool {
    if r.first.is_none() {
        return r.left.last().is_some_and(|l| !l.is_edge());
    }
    let n = r.centre.len();
    let way = (n >= 2).then(|| delta(r.centre[n - 2], r.centre[n - 1]));
    let moved = Moved::of(&r.pushed);
    let board = (copper, pcb, &moved);
    r.laid().iter().enumerate().all(|(i, (points, _))| {
        let [.., a, b] = points.as_slice() else {
            return false;
        };
        let along = way.map_or(1, |way| {
            (b.x.0 - a.x.0) as i128 * way.0 as i128 + (b.y.0 - a.y.0) as i128 * way.1 as i128
        });
        along > 0
            && start::distance(*a, *b) > r.micro.0 as f64
            && hits(board, r, i, *a, *b).is_empty()
    })
}
