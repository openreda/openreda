//! The accordion's copper: switchbacks either side of one straight stretch.
//!
//! The stretch runs along an axis from `from` (x = 0) to `to` (x = `length`), with the
//! left normal as +y. A fold is a U of two legs `pitch` apart (the Track width plus
//! `space`) joined by a run at its height, measured centreline to centreline from the
//! axis. Two-sided, the folds alternate sides one pitch apart and share their legs, which
//! cross the axis; one-sided, every fold is on the left and the axis runs one pitch
//! between them. A fold that can't clear what is in the way at `amplitude.min` is left
//! out, and its stretch stays straight.
//!
//! Corners: each 90° corner is cut by `miter` percent of half the pitch, as a straight
//! (`mitered`) or a quarter arc (`mitered_arcs`); with `rounded` each fold's turn is a half
//! circle across the pitch, and the joins with the axis follow `miter`. A corner never
//! takes more than its share of either straight it joins.

use reda_model::geom::{Millideg, Nm, Point};
use reda_model::{AccordionSettings, CornerStyle, TrackGeometry};

use super::joins::floor;

/// How close the fill lands on its target extra length, nm: below this it is reached.
const LANDED: f64 = 8.0;

/// How finely a fold's clear height is searched for, nm.
const HEIGHT_STEP: f64 = 1_000.0;

/// The axis a pattern is laid along, in board nm.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frame {
    origin: [f64; 2],
    u: [f64; 2],
    n: [f64; 2],
}

impl Frame {
    /// The axis from `from` towards `to`, with its left normal.
    pub(crate) fn along(from: Point, to: Point) -> Frame {
        let (dx, dy) = ((to.x.0 - from.x.0) as f64, (to.y.0 - from.y.0) as f64);
        let len = dx.hypot(dy).max(1.0);
        let u = [dx / len, dy / len];
        Frame {
            origin: [from.x.0 as f64, from.y.0 as f64],
            u,
            n: [-u[1], u[0]],
        }
    }

    /// The board point at `x` along the axis and `y` to its left.
    pub(crate) fn at(&self, x: f64, y: f64) -> [f64; 2] {
        [
            self.origin[0] + self.u[0] * x + self.n[0] * y,
            self.origin[1] + self.u[1] * x + self.n[1] * y,
        ]
    }

    pub(crate) fn point(&self, x: f64, y: f64) -> Point {
        let p = self.at(x, y);
        Point::new(Nm(p[0].round() as i64), Nm(p[1].round() as i64))
    }
}

/// One fold: its first leg's place along the axis, its side (+1 left, −1 right) and its
/// height, nm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fold {
    pub x: f64,
    pub side: f64,
    pub height: f64,
}

/// An accordion laid on a stretch.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Accordion {
    pub frame: Frame,
    /// The stretch's length, nm.
    pub length: f64,
    /// The Track width, nm.
    pub width: f64,
    pub settings: AccordionSettings,
}

/// What a fill made.
#[derive(Clone, Debug)]
pub(crate) struct Filled {
    /// The pattern's segments from `from` to `to`.
    pub segments: Vec<TrackGeometry>,
    /// How much longer than the straight stretch they are, nm.
    pub extra: f64,
    /// Whether the extra length landed on the target.
    pub reached: bool,
}

/// A vertex of the square-cornered centreline and the corner cut it asks for.
#[derive(Clone, Copy, Debug)]
struct Corner {
    at: [f64; 2],
    cut: f64,
}

impl Accordion {
    /// The distance between a fold's two legs, centreline to centreline.
    pub(crate) fn pitch(&self) -> f64 {
        self.settings.space.0 as f64 + self.width
    }

    /// The corner cut at a fold's turn and where a leg meets the axis.
    fn cuts(&self) -> (f64, f64) {
        let half = self.pitch() / 2.0;
        let base = half * f64::from(self.settings.miter.min(100)) / 100.0;
        let top = match self.settings.corner_style {
            CornerStyle::Rounded => half,
            CornerStyle::Mitered | CornerStyle::MiteredArcs => base,
        };
        (top, base)
    }

    /// The accordion with no fold lower than its own copper allows ([`floor`]), or `None`
    /// where even the highest is.
    pub(crate) fn sound(self) -> Option<Accordion> {
        let slots = self.slots();
        let drawn = |h: Nm, max: Nm| -> Vec<Vec<TrackGeometry>> {
            let fold = |k: usize, h: Nm| {
                slots.get(k).map(|&(x, side)| Fold {
                    x,
                    side,
                    height: h.0 as f64,
                })
            };
            [
                vec![fold(0, h)],
                vec![fold(0, h), fold(1, h)],
                vec![fold(0, max), fold(1, h)],
                vec![fold(0, h), fold(1, max)],
            ]
            .into_iter()
            .map(|folds| self.geometry(&folds.into_iter().flatten().collect::<Vec<_>>()))
            .collect()
        };
        let a = self.settings.amplitude;
        let min = floor(self.width, (a.min, a.max), &drawn)?;
        let mut out = self;
        out.settings.amplitude.min = min;
        Some(out)
    }

    /// Where folds may go, in order from `from`: each first leg's place and side.
    pub(crate) fn slots(&self) -> Vec<(f64, f64)> {
        let (_, base) = self.cuts();
        let pitch = self.pitch();
        let period = if self.settings.single_side {
            2.0 * pitch
        } else {
            pitch
        };
        let mut out = Vec::new();
        let mut k = 0usize;
        loop {
            let x = base + k as f64 * period;
            if x + pitch + base > self.length + 1e-6 {
                break;
            }
            let side = if self.settings.single_side || k.is_multiple_of(2) {
                1.0
            } else {
                -1.0
            };
            out.push((x, side));
            k += 1;
        }
        out
    }

    /// The centreline with `folds` (in order along the axis), from `from` to `to`.
    pub(crate) fn geometry(&self, folds: &[Fold]) -> Vec<TrackGeometry> {
        let pitch = self.pitch();
        let (top, base) = self.cuts();
        let mut corners = vec![Corner {
            at: [0.0, 0.0],
            cut: 0.0,
        }];
        for (i, f) in folds.iter().enumerate() {
            let y = f.side * f.height;
            let shared_lead = i > 0 && (folds[i - 1].x + pitch - f.x).abs() < 1e-6;
            let shared_trail = folds
                .get(i + 1)
                .is_some_and(|next| (f.x + pitch - next.x).abs() < 1e-6);
            if !shared_lead {
                corners.push(Corner {
                    at: [f.x, 0.0],
                    cut: base,
                });
            }
            corners.push(Corner {
                at: [f.x, y],
                cut: top,
            });
            corners.push(Corner {
                at: [f.x + pitch, y],
                cut: top,
            });
            if !shared_trail {
                corners.push(Corner {
                    at: [f.x + pitch, 0.0],
                    cut: base,
                });
            }
        }
        corners.push(Corner {
            at: [self.length, 0.0],
            cut: 0.0,
        });
        self.draw(&corners)
    }

    /// One fold by itself, both legs meeting the axis, from just before its first leg's
    /// join to just after its second's, with its square legs as well: everything it could
    /// put on the board, for the obstacle check.
    fn fold_copper(&self, fold: Fold) -> Vec<TrackGeometry> {
        let pitch = self.pitch();
        let (top, base) = self.cuts();
        let y = fold.side * fold.height;
        let x = fold.x;
        let corners = [
            Corner {
                at: [x - base, 0.0],
                cut: 0.0,
            },
            Corner {
                at: [x, 0.0],
                cut: base,
            },
            Corner {
                at: [x, y],
                cut: top,
            },
            Corner {
                at: [x + pitch, y],
                cut: top,
            },
            Corner {
                at: [x + pitch, 0.0],
                cut: base,
            },
            Corner {
                at: [x + pitch + base, 0.0],
                cut: 0.0,
            },
        ];
        let mut out = self.draw(&corners);
        let square = [[x, 0.0], [x, y], [x + pitch, y], [x + pitch, 0.0]];
        for w in square.windows(2) {
            let (a, b) = (
                self.frame.point(w[0][0], w[0][1]),
                self.frame.point(w[1][0], w[1][1]),
            );
            if a != b {
                out.push(TrackGeometry::Line { from: a, to: b });
            }
        }
        out
    }

    /// Draws the square-cornered centreline through `corners`, cutting each corner.
    fn draw(&self, corners: &[Corner]) -> Vec<TrackGeometry> {
        let n = corners.len();
        let dist = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
        // Each corner's cut, no more than its share of either straight it joins.
        let mut cut: Vec<f64> = corners.iter().map(|c| c.cut.max(0.0)).collect();
        for i in 0..n.saturating_sub(1) {
            let len = dist(corners[i].at, corners[i + 1].at);
            let (a, b) = (corners[i].cut.max(0.0), corners[i + 1].cut.max(0.0));
            if a + b > len && a + b > 0.0 {
                let scale = len / (a + b);
                cut[i] = cut[i].min(a * scale);
                cut[i + 1] = cut[i + 1].min(b * scale);
            }
        }
        let style = self.settings.corner_style;
        let mut out = Vec::new();
        let mut at = self.frame.point(corners[0].at[0], corners[0].at[1]);
        let line_to = |out: &mut Vec<TrackGeometry>, at: &mut Point, to: Point| {
            if *at != to {
                out.push(TrackGeometry::Line { from: *at, to });
                *at = to;
            }
        };
        for i in 1..n {
            let v = corners[i].at;
            let c = cut[i];
            if i == n - 1 || c <= 0.0 {
                line_to(&mut out, &mut at, self.frame.point(v[0], v[1]));
                continue;
            }
            let (p, q) = (corners[i - 1].at, corners[i + 1].at);
            let (lin, lout) = (dist(p, v), dist(v, q));
            if lin == 0.0 || lout == 0.0 {
                line_to(&mut out, &mut at, self.frame.point(v[0], v[1]));
                continue;
            }
            let din = [(v[0] - p[0]) / lin, (v[1] - p[1]) / lin];
            let dout = [(q[0] - v[0]) / lout, (q[1] - v[1]) / lout];
            let cross = din[0] * dout[1] - din[1] * dout[0];
            if cross.abs() < 1e-9 {
                line_to(&mut out, &mut at, self.frame.point(v[0], v[1]));
                continue;
            }
            let a = self.frame.point(v[0] - din[0] * c, v[1] - din[1] * c);
            let b = self.frame.point(v[0] + dout[0] * c, v[1] + dout[1] * c);
            line_to(&mut out, &mut at, a);
            if a == b {
                continue;
            }
            match style {
                CornerStyle::Mitered => line_to(&mut out, &mut at, b),
                CornerStyle::MiteredArcs | CornerStyle::Rounded => {
                    // The frame keeps turns: a left turn in it is a left turn on the board.
                    let sweep = if cross > 0.0 { 90_000 } else { -90_000 };
                    out.push(TrackGeometry::Arc {
                        from: a,
                        to: b,
                        sweep: Millideg(sweep),
                    });
                    at = b;
                }
            }
        }
        out
    }

    /// How much longer than the straight stretch the centreline with `folds` is, nm.
    pub(crate) fn extra(&self, folds: &[Fold]) -> f64 {
        let total: f64 = self.geometry(folds).iter().map(|g| g.length()).sum();
        total - self.length
    }

    /// The highest fold in `[amplitude.min, amplitude.max]` at slot `(x, side)` that
    /// `clear` passes, or `None` where even the minimum is in the way.
    fn clear_height(
        &self,
        (x, side): (f64, f64),
        clear: &mut dyn FnMut(&[TrackGeometry]) -> bool,
    ) -> Option<f64> {
        let a = self.settings.amplitude;
        let (lo, hi) = (a.min.0 as f64, a.max.0 as f64);
        let mut fits = |h: f64| clear(&self.fold_copper(Fold { x, side, height: h }));
        if fits(hi) {
            return Some(hi);
        }
        if !fits(lo) {
            return None;
        }
        let (mut good, mut bad) = (lo, hi);
        while bad - good > HEIGHT_STEP {
            let mid = (good + bad) / 2.0;
            if fits(mid) {
                good = mid;
            } else {
                bad = mid;
            }
        }
        Some(good)
    }

    /// Lays folds from `from` until the extra length reaches `target` nm, each as high as
    /// what is in the way lets it be, and makes the last fold shallower so it lands there.
    /// Where even the shallowest last fold would go past, the ones before are lowered too;
    /// failing that the last fold is left out and the fill stops short.
    pub(crate) fn fill(
        &self,
        target: f64,
        clear: &mut dyn FnMut(&[TrackGeometry]) -> bool,
    ) -> Filled {
        let mut folds: Vec<Fold> = Vec::new();
        let mut highest: Vec<f64> = Vec::new();
        let mut reached = false;
        for slot in self.slots() {
            let Some(h) = self.clear_height(slot, clear) else {
                continue;
            };
            folds.push(Fold {
                x: slot.0,
                side: slot.1,
                height: h,
            });
            highest.push(h);
            if self.extra(&folds) < target - LANDED {
                continue;
            }
            let last = folds.len() - 1;
            reached = (0..=last).rev().any(|i| self.land(&mut folds, i, target));
            if !reached {
                folds.pop();
                for (fold, &h) in folds.iter_mut().zip(&highest) {
                    fold.height = h;
                }
            }
            break;
        }
        // The pattern whole, its lead and run-out along the route too, must clear: a fold
        // that ends a hair before `to` leaves a run-out too short to lay (a micro-segment).
        // Folds are dropped from the end until it does.
        while !folds.is_empty() && !clear(&self.geometry(&folds)) {
            folds.pop();
            reached = false;
        }
        let extra = self.extra(&folds);
        reached = reached || (extra - target).abs() <= LANDED;
        Filled {
            segments: self.geometry(&folds),
            extra,
            reached,
        }
    }

    /// Sets fold `i`'s height in `[amplitude.min, its height]` so the extra length lands
    /// on `target`; false (leaving it at the minimum) when even the minimum goes past.
    fn land(&self, folds: &mut [Fold], i: usize, target: f64) -> bool {
        let min = self.settings.amplitude.min.0 as f64;
        let top = folds[i].height;
        folds[i].height = min;
        if self.extra(folds) > target + LANDED {
            return false;
        }
        let (mut lo, mut hi) = (min, top);
        for _ in 0..60 {
            let mid = (lo + hi) / 2.0;
            folds[i].height = mid;
            if self.extra(folds) > target {
                hi = mid;
            } else {
                lo = mid;
            }
            if hi - lo < 0.25 {
                break;
            }
        }
        folds[i].height = lo;
        true
    }
}
