//! The sawtooth's copper: small teeth along the route, following it round corners.
//!
//! A tooth stands on a straight piece of the route: it rises at `angle` from the route to
//! its height, runs `tooth_width` along its top, and falls back at the same angle. Teeth
//! alternate sides (all on the left, looking from `from` to `to`, with `single_side`), and
//! a straight run of at least `min_joint` comes before the first tooth and between teeth.
//! Arcs carry no teeth, and a tooth keeps its height plus the Track width clear of each
//! corner of the route, so it never reaches the next piece.
//!
//! A tooth lowers to clear what is in the way, down to `height.min`, and a slot where even
//! that won't fit stays straight. With `fixed_size` every tooth is exactly `height.max`.
//! A tooth that would touch the route past a sharp corner is in the way too: Signal Length
//! would cut across the touch (`joins`).

use reda_model::geom::{Nm, Vertex};
use reda_model::{SawtoothSettings, TrackGeometry};

use super::joins::{apart_along, floor, off_route};
use super::path::{Cut, F, Path, Seg, Step, draw};

/// How close the fill lands on its target extra length, nm: below this it is reached.
const LANDED: f64 = 8.0;

/// How finely a tooth's clear height is searched for, nm.
const HEIGHT_STEP: f64 = 1_000.0;

/// A place for a tooth: the piece of the route, how far along it the tooth starts to
/// rise, and its side (+1 left, −1 right).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Slot {
    piece: usize,
    x: f64,
    side: f64,
}

/// A tooth in its slot at its height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Tooth {
    slot: Slot,
    height: f64,
}

/// A sawtooth laid on a stretch of route.
#[derive(Clone, Debug)]
pub(crate) struct Sawtooth<'a> {
    pub path: &'a Path,
    /// The Track width, nm.
    pub width: f64,
    pub settings: SawtoothSettings,
}

/// What a fill made.
#[derive(Clone, Debug)]
pub(crate) struct Filled {
    /// The pattern's segments from `from` to `to`.
    pub segments: Vec<TrackGeometry>,
    /// How much longer than the route they are, nm.
    pub extra: f64,
    /// Whether the extra length landed on the target.
    pub reached: bool,
}

impl Sawtooth<'_> {
    /// How far a tooth of `height` runs along the route while it rises or falls.
    fn slope(&self, height: f64) -> f64 {
        let a = (self.settings.angle.0 as f64 / 1000.0).to_radians();
        height * a.cos() / a.sin()
    }

    /// How far along the route a tooth of `height` stands.
    fn footprint(&self, height: f64) -> f64 {
        self.settings.tooth_width.0 as f64 + 2.0 * self.slope(height)
    }

    /// The settings with no tooth lower than its own copper allows ([`floor`]), or `None`
    /// where even the highest is.
    pub(crate) fn sound(&self) -> Option<SawtoothSettings> {
        let drawn = |h: Nm, max: Nm| -> Vec<Vec<TrackGeometry>> {
            let mut settings = self.settings;
            settings.height.max = max;
            let mut teeth = Sawtooth {
                settings,
                ..self.clone()
            };
            // Two teeth on a straight piece of route.
            let foot = teeth.footprint(max.0 as f64) + settings.min_joint.0 as f64;
            let end = 2.0 * foot + settings.min_joint.0 as f64 + 10.0;
            let path = Path::new(vec![Seg::Line([0.0, 0.0], [end, 0.0])]);
            teeth.path = &path;
            let slots = teeth.slots();
            let tooth = |k: usize, h: Nm| {
                slots.get(k).map(|&slot| Tooth {
                    slot,
                    height: h.0 as f64,
                })
            };
            [
                vec![tooth(0, h)],
                vec![tooth(0, h), tooth(1, h)],
                vec![tooth(0, max), tooth(1, h)],
                vec![tooth(0, h), tooth(1, max)],
            ]
            .into_iter()
            .map(|line| teeth.geometry(&line.into_iter().flatten().collect::<Vec<_>>()))
            .collect()
        };
        let mut settings = self.settings;
        let h = settings.height;
        let lowest = if settings.fixed_size { h.max } else { h.min };
        settings.height.min = floor(self.width, (lowest, h.max), &drawn)?.min(h.max);
        Some(settings)
    }

    /// The outline: the band the teeth may reach, either side or on the left only.
    pub(crate) fn outline(&self) -> Option<Vec<Vertex>> {
        let reach = self.settings.height.max.0 as f64 + self.width / 2.0;
        let right = if self.settings.single_side {
            -self.width / 2.0
        } else {
            -reach
        };
        self.path.band(reach, right)
    }

    /// Where teeth may go, in order from `from`.
    pub(crate) fn slots(&self) -> Vec<Slot> {
        let s = self.settings;
        let joint = s.min_joint.0 as f64;
        let high = s.height.max.0 as f64;
        let corner = joint.max(high + self.width);
        let foot = self.footprint(high);
        let last = self.path.pieces.len().saturating_sub(1);
        let mut out = Vec::new();
        let mut k = 0usize;
        for (i, piece) in self.path.pieces.iter().enumerate() {
            if !matches!(piece, Seg::Line(..)) {
                continue;
            }
            let (a, b) = self.path.span(i);
            let before = if i == 0 { joint } else { corner };
            let after = if i == last { joint } else { corner };
            let mut x = before;
            while x + foot <= b - a - after + 1e-6 {
                let side = if s.single_side || k.is_multiple_of(2) {
                    1.0
                } else {
                    -1.0
                };
                out.push(Slot { piece: i, x, side });
                k += 1;
                x += foot + joint;
            }
        }
        out
    }

    /// The four corners of a tooth, from where it leaves the route to where it returns.
    fn corners(&self, tooth: Tooth) -> [F; 4] {
        let Seg::Line(a, _) = self.path.pieces[tooth.slot.piece] else {
            unreachable!("teeth stand on straight pieces");
        };
        let piece = self.path.pieces[tooth.slot.piece];
        let u = piece.dir(0.0);
        let n = [-u[1], u[0]];
        let at = |x: f64, y: f64| {
            [
                a[0] + u[0] * x + n[0] * y * tooth.slot.side,
                a[1] + u[1] * x + n[1] * y * tooth.slot.side,
            ]
        };
        let (x, h, r) = (tooth.slot.x, tooth.height, self.slope(tooth.height));
        let w = self.settings.tooth_width.0 as f64;
        [
            at(x, 0.0),
            at(x + r, h),
            at(x + r + w, h),
            at(x + 2.0 * r + w, 0.0),
        ]
    }

    /// The centreline with `teeth` (in order), from `from` to `to`.
    pub(crate) fn geometry(&self, teeth: &[Tooth]) -> Vec<TrackGeometry> {
        let mut steps = Vec::new();
        for (i, piece) in self.path.pieces.iter().enumerate() {
            let Seg::Line(a, b) = *piece else {
                steps.push(Step {
                    seg: *piece,
                    cut: 0.0,
                });
                continue;
            };
            let mut at = a;
            for tooth in teeth.iter().filter(|t| t.slot.piece == i) {
                for c in self.corners(*tooth) {
                    steps.push(Step {
                        seg: Seg::Line(at, c),
                        cut: 0.0,
                    });
                    at = c;
                }
            }
            steps.push(Step {
                seg: Seg::Line(at, b),
                cut: 0.0,
            });
        }
        draw(&steps, Cut::Straight)
    }

    /// One tooth by itself: everything it puts on the board, for the obstacle check.
    fn tooth_copper(&self, tooth: Tooth) -> Vec<TrackGeometry> {
        let c = self.corners(tooth);
        let steps: Vec<Step> = c
            .windows(2)
            .map(|w| Step {
                seg: Seg::Line(w[0], w[1]),
                cut: 0.0,
            })
            .collect();
        draw(&steps, Cut::Straight)
    }

    /// How much longer than the route the centreline with `teeth` is, nm.
    pub(crate) fn extra(&self, teeth: &[Tooth]) -> f64 {
        let total: f64 = self.geometry(teeth).iter().map(|g| g.length()).sum();
        total - self.path.length
    }

    /// The highest tooth in `[height.min, height.max]` at `slot` that `clear` passes (only
    /// `height.max` with `fixed_size`), or `None` where even the lowest is in the way.
    fn clear_height(
        &self,
        slot: Slot,
        placed: &[(TrackGeometry, (f64, f64))],
        clear: &mut dyn FnMut(&[TrackGeometry]) -> bool,
    ) -> Option<f64> {
        let h = self.settings.height;
        let (lo, hi) = (h.min.0 as f64, h.max.0 as f64);
        // Clear of what is in the way, and touching the route and the teeth already laid
        // only where it stands: near a sharp corner a tooth can reach the route or a tooth
        // past it, and Signal Length would cut across there.
        let start = self.path.span(slot.piece).0 + slot.x;
        let mut fits = |height: f64| {
            let copper = self.tooth_copper(Tooth { slot, height });
            let span = (start, start + self.footprint(height));
            off_route(&copper, self.width, self.path, span)
                && apart_along(&copper, self.width, span, placed)
                && clear(&copper)
        };
        if fits(hi) {
            return Some(hi);
        }
        if self.settings.fixed_size || !fits(lo) {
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

    /// Lays teeth from `from` until the extra length reaches `target` nm, each as high as
    /// what is in the way lets it be, and makes the last tooth lower so it lands there.
    /// Where even the lowest last tooth would go past, the ones before are lowered too;
    /// failing that (and always with `fixed_size`) the last tooth is left out and the fill
    /// stops short.
    pub(crate) fn fill(
        &self,
        target: f64,
        clear: &mut dyn FnMut(&[TrackGeometry]) -> bool,
    ) -> Filled {
        let mut teeth: Vec<Tooth> = Vec::new();
        let mut highest: Vec<f64> = Vec::new();
        let mut reached = false;
        // The copper of the teeth laid so far, each with where it stands along the route.
        let mut placed: Vec<(TrackGeometry, (f64, f64))> = Vec::new();
        for slot in self.slots() {
            let Some(height) = self.clear_height(slot, &placed, clear) else {
                continue;
            };
            let start = self.path.span(slot.piece).0 + slot.x;
            let span = (start, start + self.footprint(height));
            let tooth = Tooth { slot, height };
            placed.extend(self.tooth_copper(tooth).into_iter().map(|g| (g, span)));
            teeth.push(tooth);
            highest.push(height);
            let extra = self.extra(&teeth);
            if extra < target - LANDED {
                continue;
            }
            let last = teeth.len() - 1;
            reached = if self.settings.fixed_size {
                extra <= target + LANDED
            } else {
                (0..=last).rev().any(|i| self.land(&mut teeth, i, target))
            };
            if !reached {
                teeth.pop();
                for (tooth, &h) in teeth.iter_mut().zip(&highest) {
                    tooth.height = h;
                }
            }
            break;
        }
        let segments = self.geometry(&teeth);
        let extra = segments.iter().map(|g| g.length()).sum::<f64>() - self.path.length;
        Filled {
            segments,
            extra,
            reached: reached || (extra - target).abs() <= LANDED,
        }
    }

    /// Sets tooth `i`'s height in `[height.min, its height]` so the extra length lands on
    /// `target`; false (leaving it at the minimum) when even the minimum goes past.
    fn land(&self, teeth: &mut [Tooth], i: usize, target: f64) -> bool {
        let min = self.settings.height.min.0 as f64;
        let top = teeth[i].height;
        teeth[i].height = min;
        if self.extra(teeth) > target + LANDED {
            return false;
        }
        let (mut lo, mut hi) = (min, top);
        for _ in 0..60 {
            let mid = (lo + hi) / 2.0;
            teeth[i].height = mid;
            if self.extra(teeth) > target {
                hi = mid;
            } else {
                lo = mid;
            }
            if hi - lo < 0.25 {
                break;
            }
        }
        teeth[i].height = lo;
        true
    }
}
