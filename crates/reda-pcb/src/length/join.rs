//! Where Signal Length's graph joins two Tracks' copper:
//! an end of one on the other's copper joins it where it is nearest, and two straight
//! centrelines that cross join there. The graph builds its links from [`joins`], and the
//! Tuning Patterns check their copper with it (`tuning::joins`), so the two can't drift.

use reda_model::TrackGeometry;
use reda_model::geom::Point;
use reda_model::geom::grown::ArcCore;

use super::graph::SAME_T;

/// A Track's centreline.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Centre {
    Line {
        a: [f64; 2],
        b: [f64; 2],
    },
    Arc {
        c: [f64; 2],
        r: f64,
        start: f64,
        sweep: f64,
    },
}

pub(crate) fn f(p: Point) -> [f64; 2] {
    [p.x.0 as f64, p.y.0 as f64]
}

pub(crate) fn dist(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

impl Centre {
    pub(crate) fn of(geometry: &TrackGeometry) -> Centre {
        match *geometry {
            TrackGeometry::Line { from, to } => Centre::Line {
                a: f(from),
                b: f(to),
            },
            TrackGeometry::Arc { from, to, sweep } => {
                // The exact arc core DRC and the outputs measure, so the lengths agree with
                // where the copper is.
                match ArcCore::through([from.x.0, from.y.0], [to.x.0, to.y.0], sweep) {
                    Some(arc) => Centre::Arc {
                        c: arc.centre,
                        r: arc.radius,
                        start: arc.start,
                        sweep: arc.sweep,
                    },
                    None => Centre::Line {
                        a: f(from),
                        b: f(to),
                    },
                }
            }
        }
    }

    pub(crate) fn at(&self, t: f64) -> [f64; 2] {
        match *self {
            Centre::Line { a, b } => [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t],
            Centre::Arc { c, r, start, sweep } => {
                let angle = start + sweep * t;
                [c[0] + r * angle.cos(), c[1] + r * angle.sin()]
            }
        }
    }

    /// The parameter of the centreline point nearest `p`, and its distance.
    pub(crate) fn nearest(&self, p: [f64; 2]) -> (f64, f64) {
        let t = match *self {
            Centre::Line { a, b } => {
                let d = [b[0] - a[0], b[1] - a[1]];
                let len2 = d[0] * d[0] + d[1] * d[1];
                if len2 == 0.0 {
                    0.0
                } else {
                    (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / len2).clamp(0.0, 1.0)
                }
            }
            Centre::Arc {
                c, start, sweep, ..
            } => {
                let angle = (p[1] - c[1]).atan2(p[0] - c[0]);
                let turn = std::f64::consts::TAU;
                let along = ((angle - start) * sweep.signum()).rem_euclid(turn);
                if along <= sweep.abs() {
                    along / sweep.abs()
                } else if dist(p, self.at(0.0)) <= dist(p, self.at(1.0)) {
                    0.0
                } else {
                    1.0
                }
            }
        };
        (t, dist(p, self.at(t)))
    }
}

/// Where two straight centrelines cross, as parameters along each, strictly inside both.
pub(crate) fn crossing(a: &Centre, b: &Centre) -> Option<(f64, f64)> {
    let (Centre::Line { a: p, b: p2 }, Centre::Line { a: q, b: q2 }) = (a, b) else {
        return None;
    };
    let r = [p2[0] - p[0], p2[1] - p[1]];
    let s = [q2[0] - q[0], q2[1] - q[1]];
    let denom = r[0] * s[1] - r[1] * s[0];
    if denom == 0.0 {
        return None;
    }
    let qp = [q[0] - p[0], q[1] - p[1]];
    let t = (qp[0] * s[1] - qp[1] * s[0]) / denom;
    let u = (qp[0] * r[1] - qp[1] * r[0]) / denom;
    let inside = |v: f64| v > SAME_T && v < 1.0 - SAME_T;
    (inside(t) && inside(u)).then_some((t, u))
}

/// How far an end of a Track `wa` wide may be from the centreline of one `wb` wide and
/// still join it: its copper touches the other's.
pub(crate) fn reach(wa: f64, wb: f64) -> f64 {
    (wa + wb) / 2.0 + 1.0
}

/// One join between two Tracks: where it meets each, as parameters along each (0 to 1),
/// and its length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Join {
    pub a: f64,
    pub b: f64,
    pub length: f64,
}

/// The joins Signal Length makes between Tracks `a` (`wa` wide) and `b` (`wb` wide) on one
/// Layer whose copper touches: each end of one within [`reach`] of the other joins it
/// where it is nearest, and two straights that cross join there.
pub(crate) fn joins(a: &Centre, wa: f64, b: &Centre, wb: f64) -> Vec<Join> {
    let reach = reach(wa, wb);
    let mut out = Vec::new();
    for t in [0.0, 1.0] {
        let (s, d) = b.nearest(a.at(t));
        if d <= reach {
            out.push(Join {
                a: t,
                b: s,
                length: d,
            });
        }
        let (s, d) = a.nearest(b.at(t));
        if d <= reach {
            out.push(Join {
                a: s,
                b: t,
                length: d,
            });
        }
    }
    if let Some((t, u)) = crossing(a, b) {
        out.push(Join {
            a: t,
            b: u,
            length: 0.0,
        });
    }
    out
}
