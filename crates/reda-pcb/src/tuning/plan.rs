//! Laying a pattern on a stretch without touching the board: what `pcb.tuning.add`
//! commits and what the Tuning Tool shows while the cursor grows it ([`super::tool`]).
//!
//! [`Prepared::new`] checks the stretch (no Via, Pad or T-junction on it), works out the
//! outline where it is known beforehand (an accordion's box, a sawtooth's band) and
//! refuses one that overlaps another pattern; [`Prepared::lay`] lays the shape's copper,
//! adding up to a target length where nothing is in the way, and refuses a trombone whose
//! runs overlap another pattern.

use std::collections::BTreeSet;

use reda_command::CommandError;
use reda_model::geom::{Nm, Point, Vertex};
use reda_model::{AccordionSettings, PcbDocument, Track, TrackGeometry, TuningSettings, Uuid};

use super::accordion::{Accordion, Frame};
use super::joins::Ends;
use super::pair::{Body, Walk, chains, rails_of, snapped};
use super::path::{Path, Seg, pt};
use super::sawtooth::Sawtooth;
use super::stretch::Stretch;
use super::trombone::Trombone;
use super::{outline, outlines_overlap};
use crate::copper::Item;
use crate::copper::shape::{BoardShape as _, Shape};
use crate::route::pair::rails::Pitch;
use crate::route::pair::rails::Side;

/// Refuses a stretch that crosses a Pad, a Via or a T-junction: a Track of the Net that
/// meets it anywhere but at an end of one of its Tracks.
fn refuse_crossing(
    pcb: &PcbDocument,
    copper: &crate::Copper,
    track: &Track,
    stretch: &Stretch,
) -> Result<(), CommandError> {
    let own: BTreeSet<Uuid> = stretch.tracks().into_iter().collect();
    let ends: Vec<Point> = stretch
        .links
        .iter()
        .flat_map(|l| {
            let (a, b) = l.track.geometry.ends();
            [a, b]
        })
        .collect();
    for piece in &stretch.path {
        let shape = Shape::track(piece, track.width);
        for item in copper.items_touching(track.layer, &shape) {
            let what = match item {
                Item::Pad { .. } | Item::FreePad { .. } => "a Pad",
                Item::Via { .. } => "a Via",
                Item::Track { uuid } if !own.contains(&uuid) => {
                    let Some(other) = pcb.track(uuid) else {
                        continue;
                    };
                    let (a, b) = other.geometry.ends();
                    // A Track joined at an end of the route's Tracks continues it.
                    if [a, b].iter().any(|p| ends.contains(p)) {
                        continue;
                    }
                    if other.net == track.net {
                        "a T-junction"
                    } else {
                        continue;
                    }
                }
                _ => continue,
            };
            return Err(CommandError::rejected(format!(
                "the stretch crosses {what}: a pattern can't cross a Via, a Pad or a \
                 T-junction, so choose a stretch clear of it"
            )));
        }
    }
    Ok(())
}

/// The refusal of an outline that overlaps a pattern already on `layer`, if any.
fn overlapping(pcb: &PcbDocument, layer: Uuid, shape: &[Vertex]) -> Option<CommandError> {
    pcb.tuning_patterns()
        .find(|o| o.layer == layer && outlines_overlap(shape, &o.outline))
        .map(|o| {
            CommandError::rejected(format!(
                "it would overlap Tuning Pattern {}: patterns can't overlap",
                o.uuid
            ))
        })
}

/// What a shape's fill made.
#[derive(Clone, Debug)]
pub(crate) struct Laid {
    /// The segments from `from` to `to`.
    pub segments: Vec<TrackGeometry>,
    /// The copper it adds over the straight stretch, nm.
    pub extra: f64,
    /// Whether it landed on the target.
    pub reached: bool,
    pub outline: Vec<Vertex>,
    /// On a pair, the partner's segments from its `from` to its `to`.
    pub partner: Option<Vec<TrackGeometry>>,
}

/// A stretch checked for a pattern of `settings`, ready to lay.
pub(crate) struct Prepared {
    /// The clicked Track's stretch.
    pub stretch: Stretch,
    /// What the shape folds: the Track's centreline, or a pair's.
    pub walk: Path,
    pub settings: TuningSettings,
    /// The outline worked out beforehand: none for a trombone, whose extent is the runs
    /// it lays.
    pub planned: Option<Vec<Vertex>>,
    /// On a pair's coupled stretch, both Tracks folded as one body.
    pub body: Option<BodyPlan>,
    /// How far from the route a trombone's given outline lets its runs reach, to the
    /// copper's edge, nm.
    pub limit: Option<f64>,
}

/// A pair pattern's other half: the partner's stretch and how the body lies.
pub(crate) struct BodyPlan {
    pub partner: Stretch,
    /// A Track of the partner's stretch, whose Layer, width and Net its segments take.
    pub partner_track: Track,
    pub pitch: Nm,
    /// The pitch as the two Tracks are laid at it.
    pub spacing: Pitch,
    /// How far apart, centre to centre, two pieces still run coupled.
    pub reach: f64,
    /// The side of the walk the positive Net runs on, which rounds first.
    pub positive: Side,
    /// The clicked Track is the positive Net's.
    pub clicked_positive: bool,
    /// The centreline just before and after the walk, in its direction.
    pub before: Option<Seg>,
    pub after: Option<Seg>,
}

/// Where one Net's new copper may go: clear of other Nets' copper and of its own Net's
/// beyond the stretch, with no micro-segment.
struct NetCheck<'a> {
    pcb: &'a PcbDocument,
    copper: &'a crate::Copper,
    track: &'a Track,
    net: Uuid,
    /// The Tracks the pattern replaces, which are no obstacle.
    own: Vec<Uuid>,
    /// The Tracks joined at either end of its stretch.
    joined: BTreeSet<Uuid>,
    ends: Ends,
    micro: f64,
}

impl<'a> NetCheck<'a> {
    fn new(
        pcb: &'a PcbDocument,
        copper: &'a crate::Copper,
        track: &'a Track,
        stretch: &Stretch,
        own: Vec<Uuid>,
    ) -> Result<NetCheck<'a>, CommandError> {
        let Some(net) = track.net else {
            return Err(CommandError::rejected(
                "the Track is on no Net, so nothing measures it",
            ));
        };
        let joined: BTreeSet<Uuid> = [stretch.links.first(), stretch.links.last()]
            .into_iter()
            .flatten()
            .flat_map(|l| copper.contacts(Item::Track { uuid: l.track.uuid }))
            .filter_map(|i| match i {
                Item::Track { uuid } => Some(uuid),
                _ => None,
            })
            .collect();
        // The Tracks beyond each end, which the pattern may touch only where the route
        // meets them: Signal Length would cut across any other touch.
        let ends = Ends::new(pcb, copper, stretch);
        // No piece as short as a micro-segment, which DRC would flag: a fold end at a
        // corner of the route can cut one down to a few nanometres.
        let micro = crate::route::smoothing::micro_segment(pcb, Some(net)).0 as f64;
        Ok(NetCheck {
            pcb,
            copper,
            track,
            net,
            own,
            joined,
            ends,
            micro,
        })
    }

    fn clear(&self, geometry: &[TrackGeometry]) -> bool {
        let (track, copper, net) = (self.track, self.copper, self.net);
        let width = track.width.0 as f64;
        self.ends.clear(geometry, width)
            && geometry
                .iter()
                .all(|g| self.micro <= 0.0 || g.length() > self.micro)
            && geometry.iter().all(|g| {
                let ours = (track.layer, track.width, Some(net));
                crate::route::obstacles(copper, self.pcb, ours, &self.own, g).is_empty()
                    && !copper
                        .items_touching(track.layer, &Shape::track(g, track.width))
                        .into_iter()
                        .any(|i| {
                            copper.net(i) == Some(net)
                                && match i {
                                    Item::Track { uuid } => {
                                        !self.own.contains(&uuid) && !self.joined.contains(&uuid)
                                    }
                                    _ => true,
                                }
                        })
            })
    }
}

impl Prepared {
    /// Checks `stretch` on `track` for a pattern of `settings`: refuses a stretch that
    /// crosses a Via, a Pad or a T-junction, teeth whose band folds back on itself, and an
    /// outline that overlaps another pattern.
    pub(crate) fn new(
        pcb: &PcbDocument,
        copper: &crate::Copper,
        track: &Track,
        stretch: Stretch,
        settings: TuningSettings,
    ) -> Result<Prepared, CommandError> {
        refuse_crossing(pcb, copper, track, &stretch)?;
        let walk = stretch.walk();
        let width = track.width.0 as f64;
        let (a, b) = if stretch.forward {
            (stretch.lo, stretch.hi)
        } else {
            (stretch.hi, stretch.lo)
        };
        let planned = planned(settings, &walk, width, (a, b))?;
        if let Some(err) = planned
            .as_deref()
            .and_then(|o| overlapping(pcb, track.layer, o))
        {
            return Err(err);
        }
        Ok(Prepared {
            stretch,
            walk,
            settings,
            planned,
            body: None,
            limit: None,
        })
    }

    /// Checks a pair's `walk` along `body` for a pattern of `settings` folding both
    /// Tracks as one: neither Net's stretch may cross a Via, a Pad or a T-junction, and
    /// the outline may not overlap another pattern.
    pub(crate) fn body(
        pcb: &PcbDocument,
        copper: &crate::Copper,
        track: &Track,
        body: &Body,
        walk: Walk,
        settings: TuningSettings,
    ) -> Result<Prepared, CommandError> {
        let Walk {
            path,
            stretches: [own, partner],
            side,
            before,
            after,
        } = walk;
        refuse_crossing(pcb, copper, track, &own)?;
        let partner_track = partner.links[0].track.clone();
        refuse_crossing(pcb, copper, &partner_track, &partner)?;
        let micro = crate::route::smoothing::micro_segment(pcb, track.net).0 as f64;
        let settings = super::pair::body_settings(settings, body.pitch, track.width, micro);
        let width = body.body_width();
        let (a, b) = (pt(path.at(0.0)), pt(path.at(path.length)));
        let planned = planned(settings, &path, width, (a, b))?;
        if let Some(err) = planned
            .as_deref()
            .and_then(|o| overlapping(pcb, track.layer, o))
        {
            return Err(err);
        }
        let positive = if body.clicked_positive {
            side
        } else {
            side.other()
        };
        Ok(Prepared {
            stretch: own,
            walk: path,
            settings,
            planned,
            body: Some(BodyPlan {
                partner,
                partner_track,
                pitch: body.pitch,
                spacing: body.spacing,
                reach: body.reach,
                positive,
                clicked_positive: body.clicked_positive,
                before,
                after,
            }),
            limit: None,
        })
    }

    /// Lays the shape on the stretch, adding `target` nm of copper where nothing is in the
    /// way (`f64::INFINITY` fills the whole stretch). Its segments run from `from` to
    /// `to`. Refuses a trombone whose runs overlap another pattern.
    pub(crate) fn lay(
        &self,
        pcb: &PcbDocument,
        copper: &crate::Copper,
        track: &Track,
        target: f64,
    ) -> Result<Laid, CommandError> {
        if let Some(body) = &self.body {
            return self.lay_body(pcb, copper, track, body, target);
        }
        let stretch = &self.stretch;
        let width = track.width.0 as f64;
        let check = NetCheck::new(pcb, copper, track, stretch, stretch.tracks())?;
        // No fold or tooth so low that its own copper touches past its corners; where every
        // one would be, none is laid.
        let sound = sound(self.settings, &self.walk, width);
        let mut clear = |geometry: &[TrackGeometry]| sound.is_some() && check.clear(geometry);
        let cut = check.ends.cut();
        let mut laid = lay(
            &self.walk,
            width,
            sound.unwrap_or(self.settings),
            (self.planned.clone(), self.limit, cut),
            edges(stretch, &self.walk),
            // The copper makes up for what the split takes.
            target + cut,
            &mut clear,
        );
        if !laid.segments.is_empty() {
            laid.extra -= cut;
        }
        if self.planned.is_none()
            && let Some(err) = overlapping(pcb, track.layer, &laid.outline)
        {
            return Err(err);
        }
        Ok(laid)
    }

    /// Lays the shape along a pair's centreline at the body's width, both Tracks its
    /// rails: each clear as its own Net's copper, and of the partner's copper beyond the
    /// stretch by the pitch.
    fn lay_body(
        &self,
        pcb: &PcbDocument,
        copper: &crate::Copper,
        track: &Track,
        body: &BodyPlan,
        target: f64,
    ) -> Result<Laid, CommandError> {
        let both: Vec<Uuid> = self
            .stretch
            .tracks()
            .into_iter()
            .chain(body.partner.tracks())
            .collect();
        let checks = [
            NetCheck::new(pcb, copper, track, &self.stretch, both.clone())?,
            NetCheck::new(pcb, copper, &body.partner_track, &body.partner, both)?,
        ];
        let kept =
            |s: &Stretch| -> Vec<TrackGeometry> { s.before.into_iter().chain(s.after).collect() };
        let beyond = [kept(&body.partner), kept(&self.stretch)];
        let pitch = body.pitch.0 as f64;
        let width = track.width;
        // Rails as the clicked Net's, then the partner's.
        let ours = |rails: [Vec<TrackGeometry>; 2]| -> [Vec<TrackGeometry>; 2] {
            let [positive, negative] = rails;
            if body.clicked_positive {
                [positive, negative]
            } else {
                [negative, positive]
            }
        };
        // The shape starts and ends a lead inside the stretch: a turn right at its end
        // would set a Track's corner back past it.
        let micro = crate::route::smoothing::micro_segment(pcb, track.net).0 as f64;
        let lead = super::pair::lead(body.pitch, width, micro);
        let length = self.walk.length;
        let (inner, head, tail) = if length > 4.0 * lead {
            let head = self.walk.between(0.0, lead);
            let tail = self.walk.between(length - lead, length);
            let inner = Path::new(self.walk.between(lead, length - lead));
            (inner, head, tail)
        } else {
            (self.walk.clone(), Vec::new(), Vec::new())
        };
        let walk = &self.walk;
        let mut clear = |geometry: &[TrackGeometry]| {
            // A shape checks a piece with whatever else it could put down beside it (an
            // accordion its square legs): each run of joined copper has its own rails.
            chains(geometry).into_iter().all(|chain| {
                let chain = super::pair::led(chain, walk, lead);
                let Some(rails) = rails_of(&chain, body.positive, body.spacing, width, body.reach)
                else {
                    return false;
                };
                let rails = ours(rails);
                (0..2).all(|i| {
                    // Its order without the leads, whose far ends lie on the route and are
                    // no ends of the pattern's copper.
                    let inside = match rails[i].len() {
                        n if n > 2 => &rails[i][1..n - 1],
                        _ => &rails[i][..],
                    };
                    checks[i].clear(&rails[i])
                        && in_order(inside, width)
                        && super::pair::apart_from(&rails[i], &beyond[i], pitch)
                })
            })
        };
        let ends = (
            head.last().copied().or(body.before),
            tail.first().copied().or(body.after),
        );
        let mut centre = lay(
            &inner,
            pitch + width.0 as f64,
            self.settings,
            (self.planned.clone(), self.limit, 0.0),
            ends,
            target,
            &mut clear,
        );
        if !centre.segments.is_empty() {
            let whole: Vec<TrackGeometry> = head
                .iter()
                .map(Seg::geometry)
                .chain(centre.segments.iter().copied())
                .chain(tail.iter().map(Seg::geometry))
                .collect();
            centre.segments = super::pair::joined(whole);
        }
        let refused = || {
            CommandError::rejected(
                "the pair's two Tracks can't hold their gap through this pattern: choose \
                 another stretch or other settings",
            )
        };
        let centreline = if centre.segments.is_empty() {
            vec![TrackGeometry::Line {
                from: pt(self.walk.at(0.0)),
                to: pt(self.walk.at(self.walk.length)),
            }]
        } else {
            centre.segments.clone()
        };
        let rails = ours(
            rails_of(&centreline, body.positive, body.spacing, width, body.reach)
                .ok_or_else(refused)?,
        );
        if !rails.iter().all(|r| in_order(r, width)) {
            return Err(refused());
        }
        let [mine, theirs] = rails;
        let ends = |s: &Stretch| {
            if s.forward {
                (s.lo, s.hi)
            } else {
                (s.hi, s.lo)
            }
        };
        let (a, b) = ends(&self.stretch);
        let mine = snapped(mine, a, b).ok_or_else(refused)?;
        let (c, d) = ends(&body.partner);
        let theirs = snapped(theirs, c, d).ok_or_else(refused)?;
        if self.planned.is_none()
            && let Some(err) = overlapping(pcb, track.layer, &centre.outline)
        {
            return Err(err);
        }
        // What the pair's average gains: each Track's own copper over its stretch, the
        // centreline's corners rounded once for each Track.
        let total = |g: &[TrackGeometry]| g.iter().map(TrackGeometry::length).sum::<f64>();
        let extra = if centre.segments.is_empty() {
            0.0
        } else {
            (total(&mine) - total(&self.stretch.path) + total(&theirs) - total(&body.partner.path))
                / 2.0
        };
        Ok(Laid {
            segments: mine,
            partner: Some(theirs),
            extra,
            ..centre
        })
    }
}

/// Whether one of a body's Tracks, `width` wide, never joins itself shorter than the way
/// along it, so Signal Length runs the whole of it.
fn in_order(rail: &[TrackGeometry], width: Nm) -> bool {
    let pieces: Vec<(TrackGeometry, f64)> = rail.iter().map(|g| (*g, width.0 as f64)).collect();
    super::joins::in_order(&pieces)
}

/// `settings` for a Track `width` wide along `walk` with the least height raised to where
/// Signal Length runs the whole of each fold or tooth; `None` where the highest is lower.
/// A trombone checks its own order, and a pair's body its two Tracks'.
fn sound(settings: TuningSettings, walk: &Path, width: f64) -> Option<TuningSettings> {
    Some(match settings {
        TuningSettings::Accordion(s) => {
            let laid = accordion(s, walk, width).sound()?;
            TuningSettings::Accordion(laid.settings)
        }
        TuningSettings::Trombone(_) => settings,
        TuningSettings::Sawtooth(settings) => TuningSettings::Sawtooth(
            Sawtooth {
                path: walk,
                width,
                settings,
            }
            .sound()?,
        ),
    })
}

/// An accordion of `settings` along `walk`.
fn accordion(settings: AccordionSettings, walk: &Path, width: f64) -> Accordion {
    let (a, b) = (pt(walk.at(0.0)), pt(walk.at(walk.length)));
    Accordion {
        frame: Frame::along(a, b),
        length: walk.length,
        width,
        settings,
    }
}

/// The outline of a pattern of `settings` worked out beforehand on `walk` from `a` to `b`
/// at `width`: an accordion's box, a sawtooth's band; none for a trombone.
fn planned(
    settings: TuningSettings,
    walk: &Path,
    width: f64,
    (a, b): (Point, Point),
) -> Result<Option<Vec<Vertex>>, CommandError> {
    Ok(match settings {
        TuningSettings::Accordion(s) => {
            let reach = s.amplitude.max.0 as f64 + width / 2.0;
            Some(outline(a, b, reach, width, s.single_side))
        }
        TuningSettings::Trombone(_) => None,
        TuningSettings::Sawtooth(s) => Some(
            Sawtooth {
                path: walk,
                width,
                settings: s,
            }
            .outline()
            .ok_or_else(|| {
                CommandError::rejected(
                    "the teeth's band folds back on itself at a corner of the route: \
                     choose a stretch with gentler corners or lower teeth",
                )
            })?,
        ),
    })
}

/// The Track just outside `stretch` at each end, running the way of travel along `walk`:
/// into the stretch before it, away from it after.
fn edges(stretch: &Stretch, walk: &Path) -> (Option<Seg>, Option<Seg>) {
    let (start, end) = (pt(walk.at(0.0)), pt(walk.at(walk.length)));
    let (before, after) = if stretch.forward {
        (stretch.before, stretch.after)
    } else {
        (stretch.after, stretch.before)
    };
    let before = before.and_then(|g| Seg::of(&g)).map(|seg| {
        if pt(seg.end()) == start {
            seg
        } else {
            seg.reversed()
        }
    });
    let after = after.and_then(|g| Seg::of(&g)).map(|seg| {
        if pt(seg.start()) == end {
            seg
        } else {
            seg.reversed()
        }
    });
    (before, after)
}

/// Lays the shape of `settings` on `walk` (the stretch from `from` to `to`), adding
/// `target` nm where `clear` lets it. `planned` is the outline worked out beforehand,
/// `limit` a trombone's reach, `cut` what splitting the route takes from Signal Length;
/// `edges` the Track just outside each end, in the walk's direction.
fn lay(
    walk: &Path,
    width: f64,
    settings: TuningSettings,
    (planned, limit, cut): (Option<Vec<Vertex>>, Option<f64>, f64),
    (before, after): (Option<Seg>, Option<Seg>),
    target: f64,
    clear: &mut dyn FnMut(&[TrackGeometry]) -> bool,
) -> Laid {
    match settings {
        TuningSettings::Accordion(s) => {
            let filled = accordion(s, walk, width).fill(target, clear);
            Laid {
                segments: filled.segments,
                extra: filled.extra,
                reached: filled.reached,
                outline: planned.unwrap_or_default(),
                partner: None,
            }
        }
        TuningSettings::Trombone(s) => {
            let filled = Trombone {
                path: walk,
                width,
                settings: s,
                before,
                after,
                limit,
                cut,
            }
            .fill(target, clear);
            Laid {
                segments: filled.segments,
                extra: filled.extra,
                reached: filled.reached,
                outline: filled.outline,
                partner: None,
            }
        }
        TuningSettings::Sawtooth(s) => {
            let filled = Sawtooth {
                path: walk,
                width,
                settings: s,
            }
            .fill(target, clear);
            Laid {
                segments: filled.segments,
                extra: filled.extra,
                reached: filled.reached,
                outline: planned.unwrap_or_default(),
                partner: None,
            }
        }
    }
}
