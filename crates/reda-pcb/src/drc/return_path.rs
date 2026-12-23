//! `return_path`: a Track covered by a
//! `return_path` record must have unbroken copper on each of its Reference Layers.
//!
//! - **Which Tracks:** every straight or arc Track on a Net, judged part by part where it
//!   crosses a Rule Area's edge: each part takes the record that covers it there, and a
//!   part no record covers is not checked. Vias are not checked.
//! - **Reference Layers** come from the profile row the Net's width follows, else the
//!   nearest plane or mixed Layer each way ([`references`]). A part with none is skipped.
//! - **Reference copper** is what the clearance check reads on that Layer: every Zone fill
//!   (a Shelved Zone has none), Track, Pad, Via, text and graphic that is not on the
//!   Track's own Net. The holes it leaves round the Net's own Pads and Vias (and their
//!   bores) count as covered, and so does the Net's own Pad or Via copper there.
//! - **A break** is a stretch along the centreline where the Track's outline, grown by
//!   `margin`, is not wholly over that copper. A break running on across the joint into
//!   the next segment of the same Track is one break.
//! - **One Violation per continuous break per Reference Layer** at least `ignore_length`
//!   long: it names the segments, carries the length as `measured` with `ignore_length`
//!   as `required`, and is drawn along the break only (`path`).

use std::collections::BTreeMap;

use reda_model::geom::grown::ArcCore;
use reda_model::geom::{Nm, Point};
use reda_model::{DrcCheck, Limit, PcbDocument, RuleKind, Track, TrackGeometry, Uuid};

use super::{Board, Report};
use crate::copper::Item;
use crate::copper::shape::{BoardShape as _, Shape};
use crate::impedance::rules::references;
use crate::rules::place::Areas;
use crate::rules::return_path::{ReturnPath, return_path_in};
use crate::zone::poly::{self, Area, Contour};

/// How much further a hole round the Net's own Pad or Via is taken to reach than the
/// clearance the fill keeps: the fill's knockout circumscribes the grown copper, so the
/// hole may stand a little proud of the exact clearance.
const VOID_TOLERANCE: i64 = 5_000;

/// A piece of the uncovered outline narrower than this on average is a sliver left by
/// polygon rounding along a coincident edge, not a break.
const SLIVER: f64 = 1_000.0;

/// Breaks closer than this along a Track are one.
const JOIN: f64 = 1.0;

pub(super) fn check(board: &Board<'_>, report: &mut Report) {
    if report.is_off(DrcCheck::ReturnPath) {
        return;
    }
    let pcb = board.pcb;
    if !pcb
        .rules()
        .any(|r| r.kind == RuleKind::ReturnPath && r.enabled)
    {
        return;
    }
    let areas = Areas::named_by(
        pcb,
        &[
            RuleKind::ReturnPath,
            RuleKind::TrackWidth,
            RuleKind::DiffPair,
        ],
    );
    let mut layers: BTreeMap<Uuid, Reference> = BTreeMap::new();
    let mut found = Vec::new();
    for track in pcb.tracks().filter(|t| t.net.is_some()) {
        let line = Line::of(&track.geometry);
        for (reference, rule, spans) in checked(pcb, track, &line, &areas) {
            let layer = layers
                .entry(reference)
                .or_insert_with(|| Reference::of(board, reference));
            let uncovered = layer.uncovered(board, track, &line, rule.margin);
            for (s0, s1) in clip(&uncovered, &spans) {
                found.push(Break {
                    track: track.uuid,
                    net: track.net,
                    layer: track.layer,
                    reference,
                    rule,
                    length: s1 - s0,
                    start: (s0 <= JOIN).then(|| line.point(0.0)),
                    end: (s1 >= line.length() - JOIN).then(|| line.point(line.length())),
                    path: line.path(s0, s1),
                });
            }
        }
    }
    for group in joined(found) {
        let first = &group[0];
        let length: f64 = group.iter().map(|b| b.length).sum();
        if length < first.rule.ignore_length.0 as f64 {
            continue;
        }
        let measured = Nm(length.round() as i64);
        let path = chained(&group);
        let at = middle(&path);
        let net = first
            .net
            .and_then(|n| pcb.net(n))
            .map_or("", |n| n.name.as_str());
        // The Layer's own name, else its copper number, such as `L2`.
        let reference = pcb
            .layers()
            .layer(first.reference)
            .and_then(|l| l.name.clone())
            .or_else(|| pcb.copper_number(first.reference).map(|n| format!("L{n}")))
            .unwrap_or_default();
        let rule = first.rule;
        let (track_layer, reference_layer) = (first.layer, first.reference);
        let tracks: Vec<Uuid> = group.iter().map(|b| b.track).collect();
        report.add(DrcCheck::ReturnPath, |v| {
            let mut v = v
                .length(measured, rule.ignore_length, Limit::Min, rule.rule)
                .arg("net", net)
                .arg("reference", reference.as_str())
                .arg("actual", measured)
                .arg("minimum", rule.ignore_length)
                .objects(tracks)
                .located(pcb.uuid, at)
                .on_layers([track_layer, reference_layer]);
            v.path = path;
            v
        });
    }
}

/// Stretches along a Track's centreline: from and to, in nm.
type Spans = Vec<(f64, f64)>;

/// A box: its lowest and highest corner.
type BoxNm = ([i64; 2], [i64; 2]);

/// The parts of `track` a record covers, grouped by Reference Layer and record: each
/// with the stretches it covers.
fn checked(
    pcb: &PcbDocument,
    track: &Track,
    line: &Line,
    areas: &Areas,
) -> Vec<(Uuid, ReturnPath, Spans)> {
    let parts: Vec<(f64, f64, Vec<Uuid>)> = if areas.is_empty() {
        vec![(0.0, line.length(), Vec::new())]
    } else {
        areas
            .split_path(&super::copper::track_points(&track.geometry))
            .into_iter()
            .map(|part| {
                let (a, b) = (part.points[0], part.points[part.points.len() - 1]);
                let (s0, s1) = (line.along(a), line.along(b));
                (s0.min(s1), s0.max(s1), part.areas)
            })
            .collect()
    };
    let mut out: Vec<(Uuid, ReturnPath, Spans)> = Vec::new();
    for (s0, s1, inside) in parts {
        let Some(rule) = return_path_in(pcb, track.net, Some(track.layer), &inside) else {
            continue;
        };
        let (top, bottom) = references(pcb, track.net, track.layer, &inside);
        for reference in [top, bottom].into_iter().flatten() {
            if reference == track.layer {
                continue;
            }
            match out
                .iter_mut()
                .find(|(r, record, _)| *r == reference && *record == rule)
            {
                Some((_, _, spans)) => spans.push((s0, s1)),
                None => out.push((reference, rule, vec![(s0, s1)])),
            }
        }
    }
    for (_, _, spans) in &mut out {
        *spans = merged(std::mem::take(spans));
    }
    out
}

/// One stretch of a Track off the reference copper.
#[derive(Clone, Debug)]
struct Break {
    track: Uuid,
    net: Option<Uuid>,
    layer: Uuid,
    reference: Uuid,
    rule: ReturnPath,
    length: f64,
    /// The Track's start, where the break reaches it.
    start: Option<Point>,
    /// The Track's end, where the break reaches it.
    end: Option<Point>,
    /// Along the centreline.
    path: Vec<Point>,
}

impl Break {
    fn ends(&self) -> impl Iterator<Item = Point> {
        self.start.into_iter().chain(self.end)
    }
}

/// The breaks grouped into continuous ones: two join where each reaches an end of its
/// segment at the same point, on the same Net, Reference Layer and record.
fn joined(found: Vec<Break>) -> Vec<Vec<Break>> {
    let n = found.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for i in 0..n {
        for j in i + 1..n {
            let (a, b) = (&found[i], &found[j]);
            if a.track == b.track
                || a.net != b.net
                || a.reference != b.reference
                || a.rule != b.rule
                || a.layer != b.layer
            {
                continue;
            }
            if a.ends().any(|p| b.ends().any(|q| p == q)) {
                let (ri, rj) = (root(&mut parent, i), root(&mut parent, j));
                parent[ri] = rj;
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<Break>> = BTreeMap::new();
    let mut order = Vec::new();
    for (i, b) in found.into_iter().enumerate() {
        let r = root(&mut parent, i);
        if !groups.contains_key(&r) {
            order.push(r);
        }
        groups.entry(r).or_default().push(b);
    }
    order
        .into_iter()
        .map(|r| groups.remove(&r).expect("a group"))
        .collect()
}

/// The paths of a group's breaks end to end, each turned to follow on from the last.
fn chained(group: &[Break]) -> Vec<Point> {
    let mut left: Vec<Vec<Point>> = group.iter().map(|b| b.path.clone()).collect();
    // Start from a path whose first or last point no other path shares.
    let shared = |p: Point, me: usize, paths: &[Vec<Point>]| {
        paths
            .iter()
            .enumerate()
            .any(|(i, q)| i != me && (q.first() == Some(&p) || q.last() == Some(&p)))
    };
    let start = (0..left.len())
        .find(|&i| {
            let path = &left[i];
            !shared(path[0], i, &left) || !shared(path[path.len() - 1], i, &left)
        })
        .unwrap_or(0);
    let mut path = left.remove(start);
    if shared(path[0], usize::MAX, &left) {
        path.reverse();
    }
    while !left.is_empty() {
        let tail = path[path.len() - 1];
        let next = left
            .iter()
            .position(|q| q.first() == Some(&tail) || q.last() == Some(&tail))
            .unwrap_or(0);
        let mut q = left.remove(next);
        if q.last() == Some(&tail) {
            q.reverse();
        }
        if q.first() == Some(&tail) {
            q.remove(0);
        }
        path.extend(q);
    }
    path
}

/// The point halfway along a path.
fn middle(path: &[Point]) -> Point {
    let len = |a: Point, b: Point| ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64);
    let mut half = path.windows(2).map(|w| len(w[0], w[1])).sum::<f64>() / 2.0;
    for w in path.windows(2) {
        let l = len(w[0], w[1]);
        if half <= l && l > 0.0 {
            let t = half / l;
            return Point::new(
                Nm((w[0].x.0 as f64 + (w[1].x.0 - w[0].x.0) as f64 * t).round() as i64),
                Nm((w[0].y.0 as f64 + (w[1].y.0 - w[0].y.0) as f64 * t).round() as i64),
            );
        }
        half -= l;
    }
    path[0]
}

/// Intervals sorted and joined where they meet or overlap.
fn merged(mut spans: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (a, b) in spans {
        match out.last_mut() {
            Some(last) if a <= last.1 + JOIN => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// The parts of `uncovered` inside `spans`.
fn clip(uncovered: &[(f64, f64)], spans: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for &(a, b) in uncovered {
        for &(c, d) in spans {
            let (lo, hi) = (a.max(c), b.min(d));
            if hi > lo {
                out.push((lo, hi));
            }
        }
    }
    merged(out)
}

/// A Track's centreline, measured in nm from its start.
enum Line {
    Straight {
        from: [f64; 2],
        dir: [f64; 2],
        length: f64,
        ends: (Point, Point),
    },
    Arc {
        arc: ArcCore,
        length: f64,
    },
}

impl Line {
    fn of(geometry: &TrackGeometry) -> Line {
        if let Some(arc) = geometry.arc() {
            return Line::Arc {
                length: arc.length(),
                arc,
            };
        }
        let (a, b) = geometry.ends();
        let from = [a.x.0 as f64, a.y.0 as f64];
        let d = [b.x.0 as f64 - from[0], b.y.0 as f64 - from[1]];
        let length = d[0].hypot(d[1]);
        let dir = if length > 0.0 {
            [d[0] / length, d[1] / length]
        } else {
            [1.0, 0.0]
        };
        Line::Straight {
            from,
            dir,
            length,
            ends: (a, b),
        }
    }

    fn length(&self) -> f64 {
        match self {
            Line::Straight { length, .. } | Line::Arc { length, .. } => *length,
        }
    }

    /// How far along the centreline the point nearest `p` lies, within the Track.
    fn along_f(&self, p: [f64; 2]) -> f64 {
        match self {
            Line::Straight {
                from, dir, length, ..
            } => ((p[0] - from[0]) * dir[0] + (p[1] - from[1]) * dir[1]).clamp(0.0, *length),
            Line::Arc { arc, length } => {
                let angle = (p[1] - arc.centre[1]).atan2(p[0] - arc.centre[0]);
                let mid = arc.start + arc.sweep / 2.0;
                let turned = (angle - mid + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU)
                    - std::f64::consts::PI;
                let t = 0.5 + turned * arc.sweep.signum() / arc.sweep.abs().max(f64::MIN_POSITIVE);
                t.clamp(0.0, 1.0) * length
            }
        }
    }

    fn along(&self, p: Point) -> f64 {
        self.along_f([p.x.0 as f64, p.y.0 as f64])
    }

    /// The point `s` nm along; the Track's own ends exactly.
    fn point(&self, s: f64) -> Point {
        let round = |q: [f64; 2]| Point::new(Nm(q[0].round() as i64), Nm(q[1].round() as i64));
        match self {
            Line::Straight {
                from,
                dir,
                length,
                ends,
            } => {
                if s <= 0.0 {
                    ends.0
                } else if s >= *length {
                    ends.1
                } else {
                    round([from[0] + dir[0] * s, from[1] + dir[1] * s])
                }
            }
            Line::Arc { arc, length } => {
                let t = if *length > 0.0 { s / length } else { 0.0 };
                round(arc.at(t))
            }
        }
    }

    /// The centreline from `s0` to `s1`: its ends, and an arc's points within 1 µm.
    fn path(&self, s0: f64, s1: f64) -> Vec<Point> {
        match self {
            Line::Straight { .. } => vec![self.point(s0), self.point(s1)],
            Line::Arc { arc, length } => {
                let (t0, t1) = (s0 / length, s1 / length);
                let part = arc.part(t0, t1);
                let mut points: Vec<Point> = part
                    .points(reda_model::geom::grown::ARC_TOLERANCE.0 as f64)
                    .into_iter()
                    .map(|q| Point::new(Nm(q[0].round() as i64), Nm(q[1].round() as i64)))
                    .collect();
                if let Some(first) = points.first_mut() {
                    *first = self.point(s0);
                }
                if let Some(last) = points.last_mut() {
                    *last = self.point(s1);
                }
                points
            }
        }
    }
}

/// One Reference Layer's copper, gathered once per DRC run.
struct Reference {
    layer: Uuid,
    /// Each Zone fill on it that is not shelved: its Net, its area and its box.
    zones: Vec<(Option<Uuid>, Area, BoxNm)>,
    /// The Rule Areas a clearance record names: a fill keeps their value inside them.
    areas: std::sync::Arc<Areas>,
    /// How far the holes round each Net's own copper reach past it, by Net and the Rule
    /// Areas the copper meets: Pads and Vias, then bores.
    voids: BTreeMap<(Uuid, Vec<Uuid>), (i64, i64)>,
}

impl Reference {
    fn of(board: &Board<'_>, layer: Uuid) -> Reference {
        let pcb = board.pcb;
        let zones = board
            .copper
            .zone_fills()
            .map(|fills| {
                fills
                    .zones
                    .iter()
                    .filter_map(|(uuid, fill)| {
                        let zone = pcb.zone(*uuid).filter(|z| !z.shelved && z.layer == layer)?;
                        let area = crate::zone::fill::to_area(&fill.shapes);
                        let bounds = poly::bounds(&area)?;
                        Some((zone.net, area, bounds))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Reference {
            layer,
            zones,
            areas: Areas::named_by_cached(pcb, &[RuleKind::Clearance, RuleKind::DiffPair]),
            voids: BTreeMap::new(),
        }
    }

    /// How far the reference copper keeps from the copper of `net` with the box `bounds` on
    /// this Layer, for a land and for a bore: the largest clearance any other Net's fill
    /// there keeps, or the rule's where there is no fill, inside a Rule Area the copper
    /// meets or outside.
    fn void(&mut self, pcb: &PcbDocument, net: Uuid, bounds: BoxNm) -> (i64, i64) {
        let areas = self.areas.meeting(bounds);
        let layer = self.layer;
        let zones: Vec<Uuid> = pcb
            .zones()
            .filter(|z| z.layer == layer && !z.shelved && z.net != Some(net))
            .map(|z| z.uuid)
            .collect();
        *self.voids.entry((net, areas.clone())).or_insert_with(|| {
            // Outside every area, in all it meets, and in each alone where they overlap
            // only in part.
            let places: Vec<&[Uuid]> = [&[][..], &areas[..]]
                .into_iter()
                .chain(areas.chunks(1))
                .collect();
            let rule = |other: Option<Uuid>| {
                (places.iter())
                    .filter_map(|at| {
                        crate::rules::clearance_between_in(pcb, other, Some(net), Some(layer), at)
                    })
                    .max()
                    .unwrap_or(Nm::ZERO)
            };
            let hole = |other: Option<Uuid>| {
                [
                    reda_model::RuleField::HoleVia,
                    reda_model::RuleField::HolePad,
                ]
                .into_iter()
                .flat_map(|field| places.iter().map(move |at| (field, *at)))
                .filter_map(|(field, at)| {
                    crate::rules::resolve_pair_in(
                        pcb,
                        other,
                        Some(net),
                        Some(layer),
                        at,
                        RuleKind::Clearance,
                        field,
                    )
                    .and_then(|v| v.value.length())
                })
                .max()
                .unwrap_or(Nm::ZERO)
            };
            let (mut land, mut bore) = (rule(None), rule(None).max(hole(None)));
            for zone in zones.iter().filter_map(|z| pcb.zone(*z)) {
                let own = zone.clearance.unwrap_or(Nm::ZERO);
                land = land.max(rule(zone.net)).max(own);
                bore = bore.max(hole(zone.net)).max(rule(zone.net)).max(own);
            }
            (land.0 + VOID_TOLERANCE, bore.0 + VOID_TOLERANCE)
        })
    }

    /// The stretches (from, to, in nm along the centreline) where `track`'s outline grown
    /// by `margin` is not wholly over this Layer's reference copper.
    fn uncovered(
        &mut self,
        board: &Board<'_>,
        track: &Track,
        line: &Line,
        margin: Nm,
    ) -> Vec<(f64, f64)> {
        let pcb = board.pcb;
        let own = track.net;
        let shape = Shape::track(&track.geometry, track.width);
        let outline = poly::union(poly::grown(&shape, margin.0));
        let Some((lo, hi)) = poly::bounds(&outline) else {
            return Vec::new();
        };
        let window: Area = poly::polygon(
            [
                [lo[0] - 1, lo[1] - 1],
                [hi[0] + 1, lo[1] - 1],
                [hi[0] + 1, hi[1] + 1],
                [lo[0] - 1, hi[1] + 1],
            ]
            .into_iter()
            .map(poly::ip)
            .collect::<Contour>(),
        );
        let mut cover: Vec<Vec<Contour>> = Vec::new();
        for (net, area, bounds) in &self.zones {
            if *net != own && poly::boxes_within(*bounds, (lo, hi), 0) {
                cover.extend(poly::intersection(area, &window));
            }
        }
        let envelope = rstar::AABB::from_corners(lo, hi);
        let box_of = |piece: &Shape| {
            let b = piece.envelope();
            (b.lower(), b.upper())
        };
        for (item, piece) in board.copper.pieces_in(self.layer, envelope) {
            if matches!(item, Item::Zone { .. }) {
                continue;
            }
            if board.copper.net(item) != own || own.is_none() {
                cover.extend(poly::grown(piece, 0));
            } else if matches!(
                item,
                Item::Pad { .. } | Item::FreePad { .. } | Item::Via { .. }
            ) && let Some(net) = own
            {
                let (land, _) = self.void(pcb, net, box_of(piece));
                cover.extend(poly::grown(piece, land));
            }
        }
        for (_, net, _, piece) in board.copper.bores_in(self.layer, envelope) {
            if let Some(net) = net.filter(|n| Some(*n) == own) {
                let (_, bore) = self.void(pcb, net, box_of(piece));
                cover.extend(poly::grown(piece, bore));
            }
        }
        let open = poly::difference(&outline, &poly::union(cover));
        let mut spans = Vec::new();
        for piece in &open {
            let along: Vec<f64> = piece
                .iter()
                .flatten()
                .map(|q| line.along_f([q.x as f64, q.y as f64]))
                .collect();
            let (a, b) = along
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), s| {
                    (a.min(*s), b.max(*s))
                });
            if !a.is_finite() || b <= a {
                continue;
            }
            // Mean width across the Track: a sliver is no break.
            if crate::zone::fill::shape_area(piece) / (b - a) < SLIVER {
                continue;
            }
            spans.push((a, b));
        }
        merged(spans)
    }
}
