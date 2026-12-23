//! Reading a placed Tuning Pattern to change it:
//! where it starts and ends, the
//! route it can be slid or lengthened along, the handles on its outline, and the stretch
//! and reach an outline asks for. The canvas previews a drag from the same [`Line`] the
//! Commands read, so what it shows is what they do.

use reda_model::geom::{Nm, Point, Vertex};
use reda_model::{PcbDocument, Track, TrackGeometry, TuningPattern, TuningSettings, Uuid};

use super::path::{F, Path, Seg, fp, pt};
use super::stretch::{onto_track, route};
use crate::copper::Item;

/// A handle on a pattern's outline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    /// The end it grows from, and the other.
    From,
    To,
    /// The side left of the way from `from` to `to`, and the right one.
    Left,
    Right,
}

impl Handle {
    pub const ALL: [Handle; 4] = [Handle::From, Handle::To, Handle::Left, Handle::Right];
}

/// The straight path of a pattern, each piece the way from its `from` to its `to`.
fn walk(pattern: &TuningPattern) -> Path {
    let mut pieces: Vec<Seg> = pattern.path.iter().filter_map(Seg::of).collect();
    let near = |a: F, b: F| (a[0] - b[0]).hypot(a[1] - b[1]) <= 1.0;
    // Each piece runs its own Track's way: turned to follow the one before.
    if pieces.len() > 1 {
        let next = pieces[1];
        let end = pieces[0].end();
        if !near(end, next.start()) && !near(end, next.end()) {
            pieces[0] = pieces[0].reversed();
        }
        for k in 1..pieces.len() {
            if !near(pieces[k].start(), pieces[k - 1].end()) {
                pieces[k] = pieces[k].reversed();
            }
        }
    }
    let path = Path::new(pieces);
    // The outline's first and last corners lie either side of `from`.
    let (Some(a), Some(b)) = (pattern.outline.first(), pattern.outline.last()) else {
        return path;
    };
    let mid = [(a.x.0 + b.x.0) as f64 / 2.0, (a.y.0 + b.y.0) as f64 / 2.0];
    let off = |p: F| (p[0] - mid[0]).hypot(p[1] - mid[1]);
    if off(path.at(0.0)) <= off(path.at(path.length)) {
        path
    } else {
        Path::new(path.pieces.iter().rev().map(Seg::reversed).collect())
    }
}

/// How far a pattern's outline reaches from its route, to the copper's edge, nm; `width`
/// is the copper's (a pair body's from outer edge to outer edge).
fn reach(pattern: &TuningPattern, width: f64) -> f64 {
    let (Some(a), Some(b)) = (pattern.outline.first(), pattern.outline.last()) else {
        return width / 2.0;
    };
    let across = ((a.x.0 - b.x.0) as f64).hypot((a.y.0 - b.y.0) as f64);
    if single_side(&pattern.settings) {
        across - width / 2.0
    } else {
        across / 2.0
    }
}

fn single_side(settings: &TuningSettings) -> bool {
    match settings {
        TuningSettings::Accordion(s) => s.single_side,
        TuningSettings::Trombone(s) => s.single_side,
        TuningSettings::Sawtooth(s) => s.single_side,
    }
}

/// A placed pattern on the route it can be slid and lengthened along.
#[derive(Clone, Debug)]
pub struct Line {
    path: Path,
    /// Where the pattern starts and ends along it.
    from: f64,
    to: f64,
    /// How far its outline reaches from the route, to the copper's edge, nm.
    reach: f64,
    /// The width of the copper it folds: the Track's, or a pair body's.
    width: f64,
    /// How far left of the route a pair's centreline lies.
    offset: f64,
    single_side: bool,
}

/// Where a pattern stands on its route: each end, and a point a little in from it on the
/// same Track, which tells two Tracks that meet at the end apart.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stand {
    pub from: [Point; 2],
    pub to: [Point; 2],
}

/// What an outline asks of a pattern: where it stands, and how far it may reach.
pub(crate) struct Asked {
    pub stand: Stand,
    pub reach: f64,
    pub width: f64,
}

/// Whether `b` runs on the way `a` does, to the rounding of their ends.
fn straight_on(a: F, b: F) -> bool {
    let (la, lb) = (a[0].hypot(a[1]).max(1.0), b[0].hypot(b[1]).max(1.0));
    let slack = 1e-6 + 4.0 / la.min(lb);
    (a[0] * b[1] - a[1] * b[0]).abs() <= slack * la * lb && a[0] * b[0] + a[1] * b[1] > 0.0
}

/// The route on from `p`, the way the pattern leaves it: the plain Tracks joined there one
/// after another, or for an `accordion` the one Track straight on.
fn beyond(
    pcb: &PcbDocument,
    copper: &crate::Copper,
    segment: &Track,
    p: Point,
    accordion: Option<F>,
) -> Vec<Seg> {
    let mut others = copper.items_at(segment.layer, p).into_iter().filter(|i| {
        !i.is_artwork()
            && !matches!(i, Item::Zone { .. })
            && !matches!(i, Item::Track { uuid } if pcb.pattern_of_track(*uuid)
                .is_some_and(|o| o.all_segments().any(|s| *s == segment.uuid)))
    });
    let (Some(Item::Track { uuid }), None) = (others.next(), others.next()) else {
        return Vec::new();
    };
    let Some(next) = pcb.track(uuid) else {
        return Vec::new();
    };
    if next.locked
        || next.width != segment.width
        || next.net != segment.net
        || pcb.pattern_of_track(uuid).is_some()
    {
        return Vec::new();
    }
    if let Some(dir) = accordion {
        let Some(seg @ Seg::Line(..)) = Seg::of(&next.geometry) else {
            return Vec::new();
        };
        let seg = if pt(seg.start()) == p {
            seg
        } else {
            seg.reversed()
        };
        let d = seg.dir(0.0);
        let along = seg.length();
        let on = straight_on([d[0] * along, d[1] * along], [dir[0] * 1e6, dir[1] * 1e6]);
        return if on { vec![seg] } else { Vec::new() };
    }
    let links = route(pcb, copper, next);
    let along: Vec<Seg> = links.iter().filter_map(|l| Seg::of(&l.along())).collect();
    match (along.first(), along.last()) {
        (Some(a), _) if pt(a.start()) == p => along,
        (_, Some(b)) if pt(b.end()) == p => along.iter().rev().map(Seg::reversed).collect(),
        _ => Vec::new(),
    }
}

impl Line {
    /// The route `pattern` lies on, as far as it can be slid or lengthened: the straight
    /// Track of an accordion, the route round corners for the others, up to a Pad, a Via, a
    /// branch or another pattern.
    pub fn of(pcb: &PcbDocument, copper: &crate::Copper, pattern: &TuningPattern) -> Option<Line> {
        let segment = pcb.track(*pattern.segments.first()?)?;
        let own = walk(pattern);
        if own.pieces.is_empty() {
            return None;
        }
        let (a, b) = (own.at(0.0), own.at(own.length));
        let accordion = !pattern.settings.shape().follows_corners();
        let ahead = own
            .pieces
            .last()?
            .dir(f64::MAX.min(own.pieces.last()?.length()));
        let back = own.pieces.first()?.dir(0.0);
        let after = beyond(pcb, copper, segment, pt(b), accordion.then_some(ahead));
        let before = beyond(
            pcb,
            copper,
            segment,
            pt(a),
            accordion.then_some([-back[0], -back[1]]),
        );
        let from: f64 = before.iter().map(Seg::length).sum();
        let to = from + own.length;
        let width = segment.width.0 as f64;
        let (mut body, mut offset) = (width, 0.0);
        if let Some(partner) = &pattern.partner
            && let Some(other) = partner.path.iter().filter_map(Seg::of).next()
        {
            // Signed, positive on the left of the way it runs.
            let mid = other.at(other.length() / 2.0);
            let across = own.across(mid).1;
            offset = across / 2.0;
            body = width + across.abs();
        }
        let pieces: Vec<Seg> = (before.iter().rev().map(Seg::reversed))
            .chain(own.pieces.iter().copied())
            .chain(after)
            .collect();
        Some(Line {
            path: Path::new(pieces),
            from,
            to,
            reach: reach(pattern, body),
            width: body,
            offset,
            single_side: single_side(&pattern.settings),
        })
    }

    /// The outline of the pattern from `from` to `to` along the route reaching `reach`.
    fn outline(&self, from: f64, to: f64, reach: f64) -> Vec<Vertex> {
        let right = if self.single_side {
            -self.width / 2.0
        } else {
            -reach
        };
        // Straight pieces that run on are one, as they are in a placed pattern's path.
        let mut pieces: Vec<Seg> = Vec::new();
        for next in self.path.between(from, to) {
            if let (Some(Seg::Line(a, b)), Seg::Line(c, d)) = (pieces.last_mut(), next)
                && straight_on([b[0] - a[0], b[1] - a[1]], [d[0] - c[0], d[1] - c[1]])
            {
                *b = d;
            } else {
                pieces.push(next);
            }
        }
        Path::new(pieces)
            .band(reach + self.offset, right + self.offset)
            .unwrap_or_default()
    }

    /// Where `handle` is on the pattern's outline.
    pub fn handle(&self, handle: Handle) -> Point {
        let middle = (self.from + self.to) / 2.0;
        let (s, left) = match handle {
            Handle::From => (self.from, self.offset),
            Handle::To => (self.to, self.offset),
            Handle::Left => (middle, self.offset + self.reach),
            Handle::Right if self.single_side => (middle, self.offset - self.width / 2.0),
            Handle::Right => (middle, self.offset - self.reach),
        };
        pt(self.path.beside(s, left))
    }

    /// The handles that can be dragged: a one-sided pattern has no right side to widen.
    pub fn handles(&self) -> impl Iterator<Item = Handle> + '_ {
        (Handle::ALL.into_iter()).filter(|h| !(self.single_side && *h == Handle::Right))
    }

    /// The outline once `handle` is dragged to `cursor`: an end anywhere along the route,
    /// a side out from it, both sides at once where the pattern folds either way.
    pub fn resized(&self, handle: Handle, cursor: Point) -> Vec<Vertex> {
        let least = 2.0 * self.width;
        let (mut from, mut to, mut out) = (self.from, self.to, self.reach);
        match handle {
            Handle::From => from = self.path.across(fp(cursor)).0.min(to - least).max(0.0),
            Handle::To => {
                to = (self.path.across(fp(cursor)).0)
                    .max(from + least)
                    .min(self.path.length);
            }
            Handle::Left | Handle::Right => {
                let side =
                    Path::new(self.path.between(from, to)).across(fp(cursor)).1 - self.offset;
                let side = if handle == Handle::Left { side } else { -side };
                out = side.max(self.width);
            }
        }
        self.outline(from, to, out)
    }

    /// How far the pattern can be slid back and on along the route, nm.
    pub fn room(&self) -> (Nm, Nm) {
        let nm = |v: f64| Nm(v.floor() as i64);
        (nm(self.from), nm(self.path.length - self.to))
    }

    /// How far along the route a drag from `press` to `cursor` slides the pattern, within
    /// its [`room`](Line::room).
    pub fn slid(&self, press: Point, cursor: Point) -> Nm {
        let by = self.path.across(fp(cursor)).0 - self.path.across(fp(press)).0;
        let (back, on) = self.room();
        Nm((by.round() as i64).clamp(-back.0, on.0))
    }

    /// The outline once the pattern is slid `along`.
    pub fn moved(&self, along: Nm) -> Vec<Vertex> {
        let by = along.0 as f64;
        self.outline(self.from + by, self.to + by, self.reach)
    }

    /// Where the pattern stands as it is, or slid `along`.
    pub(crate) fn stand(&self, along: Nm) -> Stand {
        let by = along.0 as f64;
        self.standing(self.from + by, self.to + by)
    }

    fn standing(&self, from: f64, to: f64) -> Stand {
        let at = |s: f64| pt(self.path.at(s));
        let spans = || (0..self.path.pieces.len()).map(|i| self.path.span(i));
        // The piece the way on from `from` is on, and the one into `to`.
        let first = spans().find(|(_, end)| *end > from + 1.0);
        let last = spans().rfind(|(start, _)| *start < to - 1.0);
        let inner = first.map_or(to, |(_, end)| end.min(to));
        let outer = last.map_or(from, |(start, _)| start.max(from));
        Stand {
            from: [at(from), at((from + inner) / 2.0)],
            to: [at(to), at((outer + to) / 2.0)],
        }
    }

    /// How far the pattern's outline reaches from the route, to the copper's edge.
    pub(crate) fn reach(&self) -> f64 {
        self.reach
    }

    /// What `outline` asks of the pattern: the stretch of the route inside it (the one the
    /// pattern is on, else the longest), and the furthest it may reach either side and stay
    /// inside. `None` where no route is inside it.
    pub(crate) fn asked(&self, outline: &[Vertex]) -> Option<Asked> {
        let ring = crate::zone::poly::contour(outline);
        let ring: Vec<F> = ring.iter().map(|p| [p.x as f64, p.y as f64]).collect();
        let centre = |s: f64| self.path.beside(s, self.offset);
        let inside = |s: f64| inside(&ring, centre(s));
        const STEPS: usize = 2_000;
        let at = |k: usize| self.path.length * k as f64 / STEPS as f64;
        let edge = |mut inner: f64, mut outer: f64| {
            for _ in 0..60 {
                let mid = (inner + outer) / 2.0;
                if inside(mid) {
                    inner = mid;
                } else {
                    outer = mid;
                }
            }
            inner
        };
        let mut runs: Vec<(f64, f64)> = Vec::new();
        let mut start: Option<f64> = None;
        for k in 0..=STEPS {
            match (inside(at(k)), start) {
                (true, None) => {
                    start = Some(if k == 0 { 0.0 } else { edge(at(k), at(k - 1)) });
                }
                (false, Some(s)) => {
                    runs.push((s, edge(at(k - 1), at(k))));
                    start = None;
                }
                _ => {}
            }
        }
        runs.extend(start.map(|s| (s, self.path.length)));
        let shared = |r: &(f64, f64)| (r.1.min(self.to) - r.0.max(self.from)).max(0.0);
        let (from, to) = runs.into_iter().max_by(|x, y| {
            (shared(x).total_cmp(&shared(y))).then((x.1 - x.0).total_cmp(&(y.1 - y.0)))
        })?;
        // The least way out to either side, clear of the ends, whose edges run across.
        let mut out = f64::INFINITY;
        for k in 1..64 {
            let s = from + (to - from) * k as f64 / 64.0;
            let p = centre(s);
            let left = self.path.beside(s, self.offset + 1.0);
            let normal = [left[0] - p[0], left[1] - p[1]];
            let sides: &[f64] = if self.single_side {
                &[1.0]
            } else {
                &[1.0, -1.0]
            };
            for side in sides {
                let dir = [normal[0] * side, normal[1] * side];
                out = out.min(way_out(&ring, p, dir));
            }
        }
        Some(Asked {
            stand: self.standing(from, to),
            // Its corners are rounded to the nanometre.
            reach: out.round(),
            width: self.width,
        })
    }
}

/// Whether `p` lies inside `ring`.
fn inside(ring: &[F], p: F) -> bool {
    let mut odd = false;
    for (i, a) in ring.iter().enumerate() {
        let b = ring[(i + 1) % ring.len()];
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x = a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
            odd ^= p[0] < x;
        }
    }
    odd
}

/// How far from `p` along `dir` the first edge of `ring` is.
fn way_out(ring: &[F], p: F, dir: F) -> f64 {
    let mut best = f64::INFINITY;
    for (i, a) in ring.iter().enumerate() {
        let b = ring[(i + 1) % ring.len()];
        let e = [b[0] - a[0], b[1] - a[1]];
        let w = [a[0] - p[0], a[1] - p[1]];
        let den = dir[0] * e[1] - dir[1] * e[0];
        if den.abs() < 1e-9 {
            continue;
        }
        let t = (w[0] * e[1] - w[1] * e[0]) / den;
        let u = (w[0] * dir[1] - w[1] * dir[0]) / den;
        if t > 0.0 && (0.0..=1.0).contains(&u) {
            best = best.min(t);
        }
    }
    best
}

/// The straight plain Track of `net` on `layer` that `p` is on, or was before a retrace
/// moved it, and `p` on its line. `inner` is a point a
/// little in from it ([`Stand`]).
pub(crate) fn track_at(
    pcb: &PcbDocument,
    (net, layer): (Uuid, Uuid),
    [p, inner]: [Point; 2],
) -> Option<(Uuid, Point)> {
    let (track, _) = pcb
        .tracks()
        .filter(|t| {
            t.net == Some(net)
                && t.layer == layer
                && matches!(t.geometry, TrackGeometry::Line { .. })
                && pcb.pattern_of_track(t.uuid).is_none()
        })
        .filter_map(|t| {
            let seg = Seg::of(&t.geometry)?;
            let off = seg.off(fp(inner));
            (off <= 2.0 * t.width.0 as f64).then_some((t, off))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    let ends = track.geometry.ends();
    // Onto the line however far a retrace moved it.
    let far = Nm(i64::MAX / 4);
    let (p, _) = onto_track(p, ends, far, "/pattern").ok()?;
    Some((track.uuid, p))
}
