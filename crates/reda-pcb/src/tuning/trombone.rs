//! The trombone's copper: long runs beside the route, folded back and forth, following
//! the route round corners.
//!
//! Each run is the route moved sideways by a whole number of pitches (the Track width
//! plus `space`), so two runs sit `space` apart edge to edge round every corner. The
//! pattern leaves the route a short lead after `from`, climbs to its outermost run, and
//! folds back and forth inwards over a body of length `run`:
//!
//! - **One side** (`single_side`): `2n` runs on the left, looking from `from` to `to`.
//!   The innermost folds back down onto the route itself, which carries on to `to`.
//! - **Both sides**: `n` runs on the left, the route, and `n` on the right; the last run
//!   on the right comes back up onto the route one pitch past the body, or up to three
//!   where a corner there would bring it too close to the run beside it.
//!
//! Either way `n` pairs of runs add about `4n` pitches plus `2n` times the body. The pattern
//! has no amplitude: its extent is its outline, the band its outermost runs reach. Pairs
//! are added until the aim is in reach, and the body is then shortened so the figure lands
//! on it. Runs never push: a body that would meet an obstacle is shortened, and a pair that
//! can't clear at the shortest body is not added.
//!
//! The extra length jumps where a fold's end passes a corner of the route, since a run on
//! the outside of a corner is longer than the route and one on the inside shorter. Where
//! the aim falls in such a jump, the pattern leaves the route further along instead, so its
//! fold ends sit clear of the corner and the body lands on the aim.

use reda_model::geom::Vertex;
use reda_model::{CornerStyle, TrackGeometry, TromboneSettings};

use super::joins::in_order_within;
use super::path::{Cut, F, Path, Seg, Step, draw, keeps_apart};

/// How close the fill lands on its target extra length, nm: below this it is reached.
const LANDED: f64 = 8.0;

/// The most pairs of runs a pattern takes.
const MAX_PAIRS: usize = 32;

/// A trombone laid on a stretch of route.
#[derive(Clone, Debug)]
pub(crate) struct Trombone<'a> {
    pub path: &'a Path,
    /// The Track width, nm.
    pub width: f64,
    pub settings: TromboneSettings,
    /// The Track just before and after the stretch, kept clear of the runs too.
    pub before: Option<Seg>,
    pub after: Option<Seg>,
    /// The furthest its runs may reach from the route, to the copper's edge, where its
    /// outline is given, nm. One pair of runs is always tried.
    pub limit: Option<f64>,
    /// What splitting the route takes from Signal Length whatever is laid, nm.
    pub cut: f64,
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
    /// The outline: the band the outermost runs reach.
    pub outline: Vec<Vertex>,
}

impl Trombone<'_> {
    /// The distance between two runs, centreline to centreline.
    pub(crate) fn pitch(&self) -> f64 {
        self.settings.space.0 as f64 + self.width
    }

    /// The corner cut at a fold's turn and where the pattern meets the route.
    fn cuts(&self) -> (f64, f64) {
        let half = self.pitch() / 2.0;
        let base = half * f64::from(self.settings.miter.min(100)) / 100.0;
        let top = match self.settings.corner_style {
            CornerStyle::Rounded => half,
            CornerStyle::Mitered | CornerStyle::MiteredArcs => base,
        };
        (top, base)
    }

    fn style(&self) -> Cut {
        match self.settings.corner_style {
            CornerStyle::Mitered => Cut::Straight,
            CornerStyle::MiteredArcs | CornerStyle::Rounded => Cut::Arc,
        }
    }

    /// The longest body the stretch has room for, with the pattern leaving the route
    /// `shift` further along than it needs to and the last run on the right coming back to it
    /// `gap` past the body.
    fn longest(&self, gap: f64, shift: f64) -> f64 {
        let (_, base) = self.cuts();
        self.path.length - base - shift - 2.0 * self.pitch() - gap
    }

    /// How far the outermost runs of `pairs` reach on the left and the right, centreline
    /// out to the copper's edge.
    pub(crate) fn reach(&self, pairs: usize) -> (f64, f64) {
        let (p, half) = (self.pitch(), self.width / 2.0);
        let n = pairs as f64;
        if self.settings.single_side {
            (2.0 * n * p + half, -half)
        } else {
            (n * p + half, -(n * p + half))
        }
    }

    /// The outline of `pairs` pairs of runs.
    pub(crate) fn outline(&self, pairs: usize) -> Option<Vec<Vertex>> {
        let (left, right) = self.reach(pairs);
        self.path.band(left, right)
    }

    /// The square-cornered centreline with `pairs` pairs of runs over a body `run` long,
    /// leaving the route `shift` past the shortest lead, each corner with the cut it asks
    /// for; `None` where a run folds back on itself.
    fn steps(&self, pairs: usize, run: f64, gap: f64, shift: f64) -> Option<Vec<Step>> {
        let path = self.path;
        if pairs == 0 {
            return Some(plain(&path.between(0.0, path.length)));
        }
        let (top, base) = self.cuts();
        let p = self.pitch();
        let lead = base + shift;
        let l = lead + p;
        let e = l + run;
        let n = pairs as i64;
        // Each run: its offset in pitches, where it starts and ends along the route, and
        // whether it runs backwards.
        let mut runs: Vec<(i64, f64, f64, bool)> = Vec::new();
        let tail_from = if self.settings.single_side {
            for k in (1..=2 * n).rev() {
                let start = if k == 2 * n { lead } else { l };
                runs.push((k, start, e, k % 2 == 1));
            }
            l
        } else {
            for k in (-n..=n).rev() {
                let start = if k == n { lead } else { l };
                let end = if k == -n { e + gap } else { e };
                runs.push((k, start, end, (n - k) % 2 == 1));
            }
            e + gap
        };
        let mut steps = plain(&path.between(0.0, lead));
        let mut at = path.at(lead);
        // Whether the corner just reached is on the route.
        let mut on_route = true;
        for (k, a, b, back) in runs {
            let mut row = path.row(a, b, k as f64 * p)?;
            if back {
                row = row.iter().rev().map(Seg::reversed).collect();
            }
            let start = row.first()?.start();
            leg(
                &mut steps,
                at,
                start,
                if on_route { base } else { top },
                top,
            );
            at = row.last()?.end();
            steps.extend(plain(&row));
            on_route = false;
        }
        let tail = path.between(tail_from, path.length);
        let start = tail.first().map_or(path.at(path.length), Seg::start);
        leg(&mut steps, at, start, top, base);
        steps.extend(plain(&tail));
        Some(steps)
    }

    /// How much longer than the route the drawn centreline of `steps` is, nm.
    fn extra_of(&self, steps: &[Step]) -> f64 {
        let total: f64 = draw(steps, self.style()).iter().map(|g| g.length()).sum();
        total - self.path.length
    }

    /// The extra length of `pairs` pairs over a body `run` long, ignoring obstacles.
    fn extra(&self, pairs: usize, run: f64, gap: f64, shift: f64) -> Option<f64> {
        self.steps(pairs, run, gap, shift)
            .map(|s| self.extra_of(&s))
    }

    /// Whether `pairs` pairs over a body `run` long keep their runs apart and clear what
    /// is in the way.
    fn fits(
        &self,
        pairs: usize,
        run: f64,
        gap: f64,
        shift: f64,
        clear: &mut dyn FnMut(&[TrackGeometry]) -> bool,
    ) -> bool {
        let Some(steps) = self.steps(pairs, run, gap, shift) else {
            return false;
        };
        let mut line: Vec<Seg> = self.before.into_iter().collect();
        line.extend(steps.iter().map(|s| s.seg));
        line.extend(self.after);
        if !keeps_apart(&line, self.pitch()) {
            return false;
        }
        // The copper as drawn, with the Tracks either side, never joins itself out of
        // order, so Signal Length runs the whole pattern.
        let drawn = draw(&steps, self.style());
        let line: Vec<(TrackGeometry, f64)> = self
            .before
            .iter()
            .map(Seg::geometry)
            .chain(drawn.iter().copied())
            .chain(self.after.iter().map(Seg::geometry))
            .map(|g| (g, self.width))
            .collect();
        in_order_within(&line, self.cut) && clear(&drawn)
    }

    /// Where a body for `pairs` pairs lands the extra length on `target`, ignoring
    /// obstacles: the extra length only grows with the body.
    fn landing(&self, pairs: usize, target: f64, gap: f64, shift: f64) -> Land {
        let (p, longest) = (self.pitch(), self.longest(gap, shift));
        if self
            .extra(pairs, p, gap, shift)
            .is_some_and(|x| x > target + LANDED)
        {
            return Land::Over;
        }
        let step = (p / 2.0).max((longest - p) / 64.0);
        let mut below = p;
        let mut d = p;
        loop {
            if self
                .extra(pairs, d, gap, shift)
                .is_some_and(|x| x >= target - LANDED)
            {
                break;
            }
            if d >= longest {
                return Land::Short;
            }
            below = d;
            d = (d + step).min(longest);
        }
        let (mut lo, mut hi) = (below, d);
        for _ in 0..80 {
            let mid = (lo + hi) / 2.0;
            if self
                .extra(pairs, mid, gap, shift)
                .is_some_and(|x| x > target)
            {
                hi = mid;
            } else {
                lo = mid;
            }
            if hi - lo < 0.25 {
                break;
            }
        }
        // The extra length jumps where a fold's end passes a corner of the route: a target
        // in the jump can't be landed on with this many pairs.
        if self
            .extra(pairs, lo, gap, shift)
            .is_some_and(|x| (x - target).abs() <= LANDED)
        {
            Land::At(lo)
        } else {
            Land::Gap(lo)
        }
    }

    /// The longest body for `pairs` pairs, up to `run`, that fits and stays within
    /// `target`, tried in steps down to the shortest: a fold's end too near the inside of a
    /// corner doesn't fit, though a longer or shorter body may; and where a fold's end
    /// passes a corner a shorter body can be the longer pattern, so each is held to the
    /// target too.
    fn fitting(
        &self,
        pairs: usize,
        run: f64,
        gap: f64,
        target: f64,
        clear: &mut dyn FnMut(&[TrackGeometry]) -> bool,
    ) -> Option<f64> {
        let p = self.pitch();
        let step = (p / 2.0).max((self.longest(gap, 0.0) - p) / 64.0);
        let mut d = run;
        loop {
            let within = self
                .extra(pairs, d, gap, 0.0)
                .is_some_and(|x| x <= target + LANDED);
            if within && self.fits(pairs, d, gap, 0.0, clear) {
                return Some(d);
            }
            if d <= p {
                return None;
            }
            d = (d - step).max(p);
        }
    }

    /// Adds pairs of runs from `from` until the extra length reaches `target` nm, then
    /// shortens the body so it lands there. Where the next pair would go past the target
    /// even at its shortest, or can't clear what is in the way, the fill stops short with
    /// the longest runs that fit.
    pub(crate) fn fill(
        &self,
        target: f64,
        clear: &mut dyn FnMut(&[TrackGeometry]) -> bool,
    ) -> Filled {
        let p = self.pitch();
        // Where the last run on the right comes back to the route: a pitch past the body,
        // or further where a corner there brings the two legs too close.
        let gaps: Vec<f64> = if self.settings.single_side {
            vec![p]
        } else {
            vec![p, 1.5 * p, 2.0 * p, 3.0 * p]
        };
        // Pairs, body, gap and shift.
        let mut best: (usize, f64, f64, f64) = (0, 0.0, p, 0.0);
        let mut best_extra = 0.0;
        let mut keep = |pairs: usize, run: f64, gap: f64, best: &mut (usize, f64, f64, f64)| {
            if let Some(x) = self.extra(pairs, run, gap, 0.0)
                && x > best_extra
                && x <= target + LANDED
            {
                best_extra = x;
                *best = (pairs, run, gap, 0.0);
            }
        };
        let mut reached = false;
        'pairs: for pairs in 1..=MAX_PAIRS {
            // A nanometre or two of rounding in a stored outline.
            if pairs > 1 && self.limit.is_some_and(|l| self.reach(pairs).0 > l + 5.0) {
                break;
            }
            if self.outline(pairs).is_none() {
                break;
            }
            let mut any = false;
            // Whether this many pairs land on the target but for a jump at a corner, or a
            // body that doesn't fit there; and whether any body fits at all.
            let mut near = false;
            let mut over = false;
            for &gap in &gaps {
                let longest = self.longest(gap, 0.0);
                if longest < p {
                    continue;
                }
                match self.landing(pairs, target, gap, 0.0) {
                    Land::Over => {
                        over = true;
                        break;
                    }
                    Land::Short => {
                        if let Some(run) = self.fitting(pairs, longest, gap, target, clear) {
                            keep(pairs, run, gap, &mut best);
                            any = true;
                            break;
                        }
                    }
                    Land::At(run) if self.fits(pairs, run, gap, 0.0, clear) => {
                        best = (pairs, run, gap, 0.0);
                        reached = true;
                        break 'pairs;
                    }
                    Land::At(run) | Land::Gap(run) => {
                        near = true;
                        if let Some(run) = self.fitting(pairs, run, gap, target, clear) {
                            keep(pairs, run, gap, &mut best);
                            any = true;
                        }
                    }
                }
            }
            // Starting later can also clear a run that folds back on itself where the body
            // starts just before a corner, so that no body fits from where it starts.
            if (near || (!any && !over))
                && let Some(landed) = self.later(pairs, target, &gaps, clear)
            {
                best = landed;
                reached = true;
                break;
            }
            // More runs go further past it; not one body fits: nor will more runs.
            if over || !any {
                break;
            }
        }
        let (pairs, run, gap, shift) = best;
        let steps = self
            .steps(pairs, run, gap, shift)
            .unwrap_or_else(|| plain(&self.path.between(0.0, self.path.length)));
        let segments = draw(&steps, self.style());
        let extra = segments.iter().map(|g| g.length()).sum::<f64>() - self.path.length;
        let outline = (self.limit)
            .and_then(|l| {
                let left = l.max(self.reach(pairs).0);
                let right = match self.settings.single_side {
                    true => -self.width / 2.0,
                    false => -left,
                };
                self.path.band(left, right)
            })
            .or_else(|| self.outline(pairs))
            .or_else(|| self.outline(0))
            .unwrap_or_default();
        Filled {
            segments,
            extra,
            reached,
            outline,
        }
    }

    /// Where `pairs` pairs land on `target` with the pattern leaving the route later, in
    /// steps of a quarter pitch, the least shift first: a fold end that met a corner moves
    /// clear of it. `None` where no later start lands and fits.
    fn later(
        &self,
        pairs: usize,
        target: f64,
        gaps: &[f64],
        clear: &mut dyn FnMut(&[TrackGeometry]) -> bool,
    ) -> Option<(usize, f64, f64, f64)> {
        let p = self.pitch();
        let step = p / 4.0;
        let mut shift = step;
        while self.longest(gaps[0], shift) >= p {
            for &gap in gaps {
                if self.longest(gap, shift) < p {
                    continue;
                }
                if let Land::At(run) = self.landing(pairs, target, gap, shift)
                    && self.fits(pairs, run, gap, shift, clear)
                {
                    return Some((pairs, run, gap, shift));
                }
            }
            shift += step;
        }
        None
    }
}

/// Where a pair count lands its target.
enum Land {
    /// Even the shortest body goes past it.
    Over,
    /// Even the longest body falls short of it.
    Short,
    /// The body that lands on it.
    At(f64),
    /// The longest body short of it, where a corner makes the extra length jump past it.
    Gap(f64),
}

/// Pieces with no corner cut.
fn plain(segs: &[Seg]) -> Vec<Step> {
    segs.iter().map(|&seg| Step { seg, cut: 0.0 }).collect()
}

/// Adds a straight leg from `from` to `to`, cutting the corner before it by `cut_in` and
/// the one after it by `cut_out`.
fn leg(steps: &mut Vec<Step>, from: F, to: F, cut_in: f64, cut_out: f64) {
    if let Some(last) = steps.last_mut() {
        last.cut = cut_in;
    }
    steps.push(Step {
        seg: Seg::Line(from, to),
        cut: cut_out,
    });
}
