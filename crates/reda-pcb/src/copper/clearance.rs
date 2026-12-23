//! The clearance query: would proposed copper come too close to copper of another Net?
//!
//! The required clearance between two pieces of copper is the larger of their Net Classes'
//! clearances (the board-wide rule where a class sets none). Copper on no Net keeps its
//! clearance from everything, other unassigned copper included.

use crate::copper::shape::BoardShape as _;
use reda_model::geom::grown::Work;
use reda_model::geom::{Nm, Point};
use reda_model::{FreePad, PadKind, PcbDocument, TrackGeometry, Uuid};
use rstar::AABB;
use schemars::JsonSchema;
use serde::Serialize;

use super::shape::Shape;
use super::{Copper, Item};
use crate::placed::placed_free_pad;
use crate::rules::place::{self, Areas, Place};
use crate::rules::{
    PairMemo, Sourced, bore_clearance, clearance_between_on, largest, resolve_pair_in,
    resolve_pair_on,
};
use reda_model::RuleValue;
use reda_model::{RuleField, RuleKind};

/// Copper the routing Tool is about to add.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Proposal {
    /// A Track segment on one copper Layer.
    Track {
        layer: Uuid,
        geometry: TrackGeometry,
        width: Nm,
        net: Option<Uuid>,
    },
    /// A Via on the copper Layers of its span.
    Via {
        span: reda_model::LayerSpan,
        /// Layers traversed by the bore without a copper land.
        omitted: Vec<Uuid>,
        at: Point,
        diameter: reda_model::ViaDiameter,
        hole: Nm,
        net: Option<Uuid>,
    },
    /// A Free Pad, its copper in its own shape on each Layer.
    Pad {
        pad: Box<FreePad>,
        /// Inner Layers its hole crosses without a copper land.
        omitted: Vec<Uuid>,
    },
}

impl Proposal {
    /// Whether the proposal contains copper on this Layer of its span.
    pub fn has_land(&self, layer: Uuid) -> bool {
        match self {
            Self::Track { .. } => true,
            Self::Via { omitted, .. } => !omitted.contains(&layer),
            Self::Pad { pad, omitted } => {
                pad.kind != PadKind::NonPlated && !omitted.contains(&layer)
            }
        }
    }

    /// Its plated bore, with the rule field that says how far other copper keeps from it.
    pub(crate) fn bore(&self) -> Option<(Shape, RuleField)> {
        match self {
            Proposal::Track { .. } => None,
            Proposal::Via { at, hole, .. } => Some((Shape::disc(*at, *hole), RuleField::HoleVia)),
            Proposal::Pad { pad, .. } => crate::drill::free_pad_hole(pad)
                .filter(|h| h.ring.is_some())
                .map(|h| (h.shape, RuleField::HolePad)),
        }
    }

    /// The physical span and retained land diameters of a proposed Via, in board order.
    pub fn via_layers(&self, pcb: &PcbDocument) -> Vec<(Uuid, Option<Nm>)> {
        let Self::Via { span, diameter, .. } = *self else {
            return Vec::new();
        };
        pcb.span_layers(span)
            .into_iter()
            .map(|layer| {
                (
                    layer,
                    self.has_land(layer).then(|| diameter.on(span, layer)),
                )
            })
            .collect()
    }

    /// The physical outline on every traversed Layer, including the bare bore.
    pub(crate) fn pieces(&self, pcb: &PcbDocument) -> (Vec<(Uuid, Shape)>, Option<Uuid>) {
        if let Proposal::Pad { pad, .. } = self {
            let placed = placed_free_pad(pad);
            let hole = crate::drill::free_pad_hole(pad).map(|h| h.shape);
            let pieces = (pcb.copper_layers())
                .filter(|l| placed.side.is_none() || placed.side == l.side)
                .filter_map(|l| {
                    if self.has_land(l.uuid) {
                        Some((l.uuid, super::lands::pad_shape(&placed, l.side)))
                    } else {
                        Some((l.uuid, hole.clone()?))
                    }
                })
                .collect();
            return (pieces, pad.net);
        }
        match *self {
            Proposal::Pad { .. } => unreachable!("handled above"),
            Proposal::Track {
                layer,
                geometry,
                width,
                net,
            } => (vec![(layer, Shape::track(&geometry, width))], net),
            Proposal::Via { at, hole, net, .. } => (
                self.via_layers(pcb)
                    .into_iter()
                    .map(|(layer, land)| (layer, Shape::disc(at, land.unwrap_or(hole))))
                    .collect(),
                net,
            ),
        }
    }
}

/// Copper of another Net that a proposal comes too close to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ClearanceHit {
    pub item: Item,
    /// The copper Layer where they come too close.
    pub layer: Uuid,
    /// The other copper's Net; left out for none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<Uuid>,
    /// The clearance the rules require: the larger of the two Net Classes'.
    pub required: Nm,
    /// The gap there is, 0 where the copper overlaps.
    pub actual: Nm,
}

impl Copper {
    /// The physical proposal for the board's Free Pad moved to `pad`'s place, its unused
    /// lands left out where the board leaves them out.
    pub fn propose_pad(&self, pcb: &PcbDocument, pad: &FreePad) -> Proposal {
        let item = Item::FreePad { uuid: pad.uuid };
        Proposal::Pad {
            pad: Box::new(pad.clone()),
            omitted: (pcb.copper_layers().map(|l| l.uuid))
                .filter(|&l| self.unused.contains(item, l))
                .collect(),
        }
    }

    /// The physical proposal for a new Via, including connections from unfinished Tracks.
    pub fn propose_via(
        &self,
        pcb: &PcbDocument,
        at: Point,
        net: Option<Uuid>,
        via: crate::route::RouteVia,
        route_ends: &[(Uuid, Point)],
    ) -> Proposal {
        let intent = super::lands::ViaIntent {
            via: None,
            at,
            net,
            span: via.span,
            diameter: via.diameter,
            mode: via.unused_layers,
            connection: None,
        };
        Proposal::Via {
            at,
            net,
            span: via.span,
            diameter: via.diameter,
            hole: via.hole,
            omitted: intent.omitted(pcb, &self.land_connections, route_ends),
        }
    }

    /// Every piece of copper that `proposal` would come closer to than the clearance
    /// rules allow, sorted by item and Layer. Copper of the proposal's own Net never
    /// conflicts, and the objects in `ignore` (such as the segment being dragged) are left
    /// out, and so are Zone fills, which make way when they are refilled. An empty result
    /// means the proposal is clear.
    pub fn clearance(
        &self,
        pcb: &PcbDocument,
        proposal: &Proposal,
        ignore: &[Uuid],
    ) -> Vec<ClearanceHit> {
        self.clearance_and_work(pcb, proposal, ignore).0
    }

    /// [`clearance`](Self::clearance), with the work it took: the pairs of primitives it
    /// measured and the box tests that ruled the rest out, which the router's budget pays
    /// for.
    pub fn clearance_and_work(
        &self,
        pcb: &PcbDocument,
        proposal: &Proposal,
        ignore: &[Uuid],
    ) -> (Vec<ClearanceHit>, Work) {
        let mut work = Work::default();
        let mut distance = |a: &Shape, b: &Shape| {
            let (d, w) = a.distance_and_work(b);
            work.measured += w.measured;
            work.boxes += w.boxes;
            d
        };
        let (pieces, net) = proposal.pieces(pcb);
        let reach = max_clearance(pcb)
            .0
            .max(largest(pcb, RuleKind::Clearance, RuleField::HoleVia).0)
            .max(largest(pcb, RuleKind::Clearance, RuleField::HolePad).0);
        let (planned_bore, bore_field) = proposal.bore().unzip();
        let bore_field = bore_field.unwrap_or(RuleField::HoleVia);
        // Inside Rule Areas each rule is measured where the copper is, as DRC measures it:
        // copper part by part,
        // a bore by its centre.
        let areas = Areas::named_by_cached(pcb, &[RuleKind::Clearance, RuleKind::DiffPair]);
        let hole_areas = Areas::named_by_cached(pcb, &[RuleKind::Clearance]);
        let bores = &self.bores;
        let ties = super::ties::Ties::of(pcb);
        let mut hits = Vec::new();
        for (layer, shape) in pieces {
            let has_land = proposal.has_land(layer);
            let mut env = shape.envelope();
            if let Some(bore) = &planned_bore {
                use rstar::Envelope;
                env.merge(&bore.envelope());
            }
            let (lo, hi) = (env.lower(), env.upper());
            let search = AABB::from_corners(
                [lo[0] - reach, lo[1] - reach],
                [hi[0] + reach, hi[1] + reach],
            );
            let near_areas = areas.near((lo, hi), reach);
            let mut mine: Option<Vec<(Vec<Uuid>, Shape)>> = None;
            let mut my_holes: Option<Vec<(Vec<Uuid>, Shape)>> = None;
            for bore in bores.near(layer, search).filter(|_| has_land) {
                if ignore.contains(&bore.item.object())
                    || ties.tie_pad_on(net, bore.item)
                    || (net.is_some()
                        && net == bore.net
                        && self.joins_bore(pcb, layer, bore, proposal))
                {
                    continue;
                }
                let gap = distance(&shape, &bore.shape);
                let required =
                    bore_clearance(pcb, net, bore.net, Place { layer, areas: &[] }, bore.field);
                let measured = if !hole_areas.is_empty() && hole_areas.near(shape.bounds(), reach) {
                    // The bore by its centre, the proposal part by part.
                    let centre = hole_areas.at(centre_of(&bore.shape));
                    let parts = my_holes.get_or_insert_with(|| hole_areas.split_shape(&shape));
                    worst(parts.iter().map(|(inside, part)| {
                        let shared = place::common(&centre, inside);
                        let required = bore_clearance(
                            pcb,
                            net,
                            bore.net,
                            Place {
                                layer,
                                areas: &shared,
                            },
                            bore.field,
                        );
                        (distance(part, &bore.shape), required)
                    }))
                } else {
                    (gap < required.0 as f64).then_some((gap, required))
                };
                if let Some((gap, required)) = measured {
                    hits.push(ClearanceHit {
                        item: bore.item,
                        layer,
                        net: bore.net,
                        required,
                        actual: Nm(gap.max(0.).floor() as i64),
                    });
                }
            }
            for piece in self.candidates(layer, search) {
                let other = self.net(piece.item);
                // Zone fills make way for new copper when they are refilled.
                if matches!(piece.item, Item::Zone { .. })
                    || (has_land && net.is_some() && other == net)
                    || ignore.contains(&piece.item.object())
                {
                    continue;
                }
                let gap = distance(&shape, &piece.shape);
                // A Net Tie's other Pads need no clearance, but touching one is a short.
                if ties.tie_pad_on(net, piece.item) && !shape.touches(&piece.shape) {
                    continue;
                }
                if let Some(bore) = &planned_bore
                    && !ties.tie_pad_on(net, piece.item)
                {
                    let bore_limit =
                        bore_clearance(pcb, net, other, Place { layer, areas: &[] }, bore_field);
                    let actual = distance(bore, &piece.shape);
                    let measured =
                        if !hole_areas.is_empty() && hole_areas.near(piece.shape.bounds(), reach) {
                            let centre = hole_areas.at(centre_of(bore));
                            worst(hole_areas.split_shape(&piece.shape).iter().map(
                                |(inside, part)| {
                                    let shared = place::common(&centre, inside);
                                    let required = bore_clearance(
                                        pcb,
                                        net,
                                        other,
                                        Place {
                                            layer,
                                            areas: &shared,
                                        },
                                        bore_field,
                                    );
                                    (distance(bore, part), required)
                                },
                            ))
                        } else {
                            (actual < bore_limit.0 as f64).then_some((actual, bore_limit))
                        };
                    if let Some((actual, required)) = measured {
                        hits.push(ClearanceHit {
                            item: piece.item,
                            layer,
                            net: other,
                            required,
                            actual: Nm(actual.max(0.).floor() as i64),
                        });
                    }
                }
                if !has_land {
                    continue;
                }
                let touching = piece.item.is_artwork() && gap <= reda_model::geom::grown::TOUCH;
                // Past the largest clearance any rule asks for, there is none to look up.
                if gap >= reach as f64 && !touching {
                    continue;
                }
                let measured = if near_areas && areas.near(piece.shape.bounds(), reach) {
                    // Each pair of parts keeps the clearance where both are.
                    let parts = mine.get_or_insert_with(|| areas.split_shape(&shape));
                    let theirs = areas.split_shape(&piece.shape);
                    worst(parts.iter().flat_map(|(a_in, a)| {
                        theirs.iter().map(move |(b_in, b)| {
                            let shared = place::common(a_in, b_in);
                            let required = crate::rules::clearance_between_in(
                                pcb,
                                net,
                                other,
                                Some(layer),
                                &shared,
                            )
                            .unwrap_or(Nm::ZERO);
                            (a.distance(b), required)
                        })
                    }))
                } else {
                    let required =
                        clearance_between_on(pcb, net, other, Some(layer)).unwrap_or(Nm::ZERO);
                    (gap < required.0 as f64).then_some((gap, required))
                };
                let found = match measured {
                    Some(found) => Some(found),
                    None if touching => Some((
                        gap,
                        clearance_between_on(pcb, net, other, Some(layer)).unwrap_or(Nm::ZERO),
                    )),
                    None => None,
                };
                if let Some((gap, required)) = found {
                    hits.push(ClearanceHit {
                        item: piece.item,
                        layer,
                        net: other,
                        required,
                        actual: Nm(gap.max(0.0).floor() as i64),
                    });
                }
            }
        }
        // One hit per item and Layer, showing the measurement furthest below its limit.
        hits.sort_by_key(|h| (h.item, h.layer, h.actual.0 - h.required.0));
        hits.dedup_by_key(|h| (h.item, h.layer));
        (hits, work)
    }
}

/// Other-Net copper grown by the clearance a route on one Net must keep from it: the
/// Track Tool's clearance display (`C`). Where the route's centre line may not go is the
/// halo grown by a further half route width.
#[derive(Clone, Debug, PartialEq)]
pub struct Halo {
    pub item: Item,
    /// The copper's outline, each primitive grown by `clearance`.
    pub shape: reda_model::geom::grown::Shape,
    pub clearance: Nm,
}

impl Halo {
    /// `item`'s copper `shape` grown by `clearance`.
    fn grown(item: Item, shape: &Shape, clearance: Nm) -> Halo {
        let mut shape = shape.clone();
        for prim in &mut shape.prims {
            prim.radius += clearance.0;
        }
        Halo {
            item,
            shape,
            clearance,
        }
    }
}

/// Copper a route holds over the Copper index, for its clearance display: the Tracks a push
/// moved are `removed`, and their copper `added` where they went, each piece as `(item,
/// Layer, Net, shape)`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Laid {
    pub removed: Vec<Uuid>,
    pub added: Vec<(Item, Uuid, Option<Uuid>, Shape)>,
}

impl Laid {
    /// The pushed lines laid over the board: their Tracks removed, their new segments
    /// added, each under the line's first Track.
    pub fn of(pushed: &[crate::route::Pushed]) -> Laid {
        Laid {
            removed: pushed.iter().flat_map(|p| p.objects()).collect(),
            added: pushed
                .iter()
                .flat_map(|p| {
                    let item = p.item();
                    (p.copper().into_iter()).map(move |(layer, shape)| (item, layer, p.net, shape))
                })
                .collect(),
        }
    }
}

impl Copper {
    /// The clearance halos on `layer` for a route on `net`: every piece of copper of
    /// another Net (or of no Net) other than Zone fills, grown by the clearance between the
    /// two Nets, sorted by item. With `near`, only copper within that distance of the
    /// point.
    pub fn halos(
        &self,
        pcb: &PcbDocument,
        layer: Uuid,
        net: Option<Uuid>,
        near: Option<(Point, Nm)>,
    ) -> Vec<Halo> {
        self.halos_over(pcb, layer, net, near, &Laid::default())
    }

    /// [`Copper::halos`] with `laid` over the index: a Track a push moved has its halo
    /// where it is now, not where the board has it.
    pub fn halos_over(
        &self,
        pcb: &PcbDocument,
        layer: Uuid,
        net: Option<Uuid>,
        near: Option<(Point, Nm)>,
        laid: &Laid,
    ) -> Vec<Halo> {
        self.route_halos(pcb, (layer, net), near, None, laid)
    }

    /// [`Copper::halos_over`] with no `near`, from `board`, this index's own
    /// [`Copper::halos`] on `layer` for `net` with no `near`: only the Tracks `laid` moved
    /// are worked out again, so a push previewed under the clearance display's `all` costs
    /// what it moved, not the whole board.
    pub fn halos_laid(
        &self,
        pcb: &PcbDocument,
        layer: Uuid,
        net: Option<Uuid>,
        board: &[Halo],
        laid: &Laid,
    ) -> Vec<Halo> {
        let ties = super::ties::Ties::of(pcb);
        let removed = |item: Item| matches!(item, Item::Track { uuid } | Item::Via { uuid } if laid.removed.contains(&uuid));
        let mut out: Vec<Halo> = (board.iter())
            .filter(|h| !removed(h.item))
            .cloned()
            .collect();
        let mut by_net: std::collections::HashMap<Option<Uuid>, Nm> = Default::default();
        for (item, _, other, shape) in laid.added.iter().filter(|(_, l, ..)| *l == layer) {
            let item = *item;
            if net.is_some() && *other == net {
                continue;
            }
            let clearance = if ties.tie_pad_on(net, item) {
                Nm::ZERO
            } else {
                *by_net.entry(*other).or_insert_with(|| {
                    clearance_between_on(pcb, net, *other, Some(layer)).unwrap_or(Nm::ZERO)
                })
            };
            out.push(Halo::grown(item, shape, clearance));
        }
        out.sort_by_key(|h| h.item);
        out
    }

    /// Halos for a proposed Via land on this Layer. A larger bore-to-copper gap
    /// can set the exclusion boundary even where copper-to-copper clearance is small.
    pub fn via_halos(
        &self,
        pcb: &PcbDocument,
        layer: Uuid,
        net: Option<Uuid>,
        near: Option<(Point, Nm)>,
        diameter: Option<Nm>,
        hole: Nm,
    ) -> Vec<Halo> {
        self.via_halos_over(pcb, layer, net, near, (diameter, hole), &Laid::default())
    }

    /// [`Copper::via_halos`] for a Via land of `(diameter, hole)`, with `laid` over the
    /// index.
    pub fn via_halos_over(
        &self,
        pcb: &PcbDocument,
        layer: Uuid,
        net: Option<Uuid>,
        near: Option<(Point, Nm)>,
        size: (Option<Nm>, Nm),
        laid: &Laid,
    ) -> Vec<Halo> {
        self.route_halos(pcb, (layer, net), near, Some(size), laid)
    }

    fn route_halos(
        &self,
        pcb: &PcbDocument,
        (layer, net): (Uuid, Option<Uuid>),
        near: Option<(Point, Nm)>,
        via_size: Option<(Option<Nm>, Nm)>,
        laid: &Laid,
    ) -> Vec<Halo> {
        let envelope = match near {
            Some((at, reach)) => AABB::from_corners(
                [at.x.0 - reach.0, at.y.0 - reach.0],
                [at.x.0 + reach.0, at.y.0 + reach.0],
            ),
            None => AABB::from_corners([i64::MIN / 4, i64::MIN / 4], [i64::MAX / 4, i64::MAX / 4]),
        };
        let ties = super::ties::Ties::of(pcb);
        let areas = Areas::named_by_cached(pcb, &[RuleKind::Clearance, RuleKind::DiffPair]);
        let mut out: Vec<Halo> = Vec::new();
        let bare_bore = matches!(via_size, Some((None, _)));
        // The rules are worked out once per other Net, and each Net through its Net
        // Classes: `all` on a large board shades thousands of pieces of thousands of Nets
        // in a few classes.
        let mut by_net: std::collections::HashMap<Option<Uuid>, Nm> = Default::default();
        let memo = |field| PairMemo::new(pcb, net, Some(layer), RuleKind::Clearance, field);
        let (mut copper_rules, mut drill_rules) =
            (memo(RuleField::Value), memo(RuleField::HoleVia));
        let length = |s: Option<Sourced<RuleValue>>| s.and_then(|s| s.value.length());
        let removed = |item: Item| matches!(item, Item::Track { uuid } | Item::Via { uuid } if laid.removed.contains(&uuid));
        let added = laid
            .added
            .iter()
            .filter(|(_, l, ..)| *l == layer)
            .map(|(item, _, n, shape)| (*item, *n, shape));
        // The whole Layer is read straight from its pieces, not searched for.
        let pieces: Box<dyn Iterator<Item = &super::Piece>> = match near {
            Some(_) => Box::new(self.candidates(layer, envelope)),
            None => Box::new(self.layer_pieces(layer)),
        };
        let pieces = pieces
            .filter(|piece| !removed(piece.item))
            .map(|piece| (piece.item, self.net(piece.item), &piece.shape));
        for (item, other, piece_shape) in pieces.chain(added) {
            if matches!(item, Item::Zone { .. })
                || (!bare_bore && net.is_some() && other == net)
                || (bare_bore && ties.tie_pad_on(net, item))
            {
                continue;
            }
            if let Some((at, reach)) = near
                && piece_shape.distance(&Shape::disc(at, Nm::ZERO)) > reach.0 as f64
            {
                continue;
            }
            // Inside Rule Areas each part of the copper is grown by the clearance there.
            if !areas.is_empty()
                && !ties.tie_pad_on(net, item)
                && areas.near(piece_shape.bounds(), 0)
            {
                let drill =
                    via_size.map(|size| (size, length(drill_rules.get(other)).unwrap_or(Nm::ZERO)));
                let mut shape = Shape { prims: Vec::new() };
                let mut most = Nm::ZERO;
                for (inside, part) in areas.split_shape(piece_shape) {
                    let copper =
                        crate::rules::clearance_between_in(pcb, net, other, Some(layer), &inside)
                            .unwrap_or(Nm::ZERO);
                    let clearance = drill.map_or(copper, |((diameter, hole), drill)| {
                        diameter.map_or(drill, |pad| {
                            copper.max(Nm(drill.0 + hole.0 / 2 - pad.0 / 2))
                        })
                    });
                    shape.prims.extend(part.prims.into_iter().map(|mut prim| {
                        prim.radius += clearance.0;
                        prim
                    }));
                    most = most.max(clearance);
                }
                out.push(Halo {
                    item,
                    shape,
                    clearance: most,
                });
                continue;
            }
            let clearance = if ties.tie_pad_on(net, item) {
                Nm::ZERO
            } else {
                *by_net.entry(other).or_insert_with(|| {
                    let copper = length(copper_rules.get(other)).unwrap_or(Nm::ZERO);
                    via_size.map_or(copper, |(diameter, hole)| {
                        let drill = length(drill_rules.get(other)).unwrap_or(Nm::ZERO);
                        // The land's outline will be compared to this displayed halo.
                        diameter.map_or(drill, |pad| {
                            copper.max(Nm(drill.0 + hole.0 / 2 - pad.0 / 2))
                        })
                    })
                })
            };
            out.push(Halo::grown(item, piece_shape, clearance));
        }
        let bores = &self.bores;
        let land_halos: std::collections::HashMap<_, _> =
            out.iter().enumerate().map(|(i, h)| (h.item, i)).collect();
        let mut by_bore: std::collections::HashMap<_, Nm> = Default::default();
        let mut bore_rules: std::collections::HashMap<RuleField, PairMemo> = Default::default();
        for bore in bores.near(layer, envelope).filter(|_| !bare_bore) {
            if removed(bore.item)
                || (net.is_some() && net == bore.net && !self.unused.contains(bore.item, layer))
                || ties.tie_pad_on(net, bore.item)
                || near.is_some_and(|(at, r)| {
                    bore.shape.distance(&Shape::disc(at, Nm::ZERO)) > r.0 as f64
                })
            {
                continue;
            }
            let clearance = *(by_bore.entry((bore.net, bore.field))).or_insert_with(|| {
                let rules = (bore_rules.entry(bore.field)).or_insert_with(|| memo(bore.field));
                length(rules.get(bore.net)).unwrap_or(Nm::ZERO)
            });
            if clearance == Nm::ZERO {
                continue;
            }
            let mut shape = bore.shape.clone();
            for p in &mut shape.prims {
                p.radius += clearance.0;
            }
            if let Some(&slot) = land_halos.get(&bore.item) {
                let existing = &mut out[slot];
                for prim in shape.prims {
                    if let Some(same) = existing
                        .shape
                        .prims
                        .iter_mut()
                        .find(|p| p.core == prim.core)
                    {
                        same.radius = same.radius.max(prim.radius);
                    } else {
                        existing.shape.prims.push(prim);
                    }
                }
                existing.clearance = existing.clearance.max(clearance);
            } else {
                out.push(Halo {
                    item: bore.item,
                    shape,
                    clearance,
                });
            }
        }
        out.sort_by_key(|h| h.item);
        out
    }
}

/// Two pieces of stored copper that violate the clearance rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Gap {
    pub layers: Vec<Uuid>,
    pub rule: Uuid,
    /// The lesser item of the pair.
    pub a: Item,
    pub b: Item,
    /// The clearance the rules require: the larger of the two Net Classes'.
    pub required: Nm,
    /// The smallest gap on any Layer they share, floored to the nanometre.
    pub actual: Nm,
    /// Where it is, for copper measured by parts inside Rule Areas: the closest points of
    /// the parts at fault. `None` where the whole copper is measured.
    pub points: Option<[Point; 2]>,
}

impl Copper {
    /// Every pair of copper pieces of different Nets (or on no Net) that comes closer than
    /// the clearance rules allow, sorted by pair. Touching artwork violates clearance
    /// since it never connects. Other contacts are handled by the connection checks.
    /// Zone fills keep clear by construction, but are also checked against artwork.
    pub(crate) fn gaps(&self, pcb: &PcbDocument) -> Vec<Gap> {
        let reach = max_clearance(pcb).0;
        let ties = super::ties::Ties::of(pcb);
        let areas = Areas::named_by(pcb, &[RuleKind::Clearance, RuleKind::DiffPair]);
        let mut parts = std::collections::HashMap::new();
        let mut found: std::collections::BTreeMap<(Item, Item, Uuid), Gap> = Default::default();
        for (&layer, tree) in &self.index {
            for entry in tree.iter() {
                let piece = self.piece(entry.slot);
                // Zone fills are checked from the artwork side of each pair. Copper near
                // a Plated Edge keeps the larger of this clearance and `edge_clearance`,
                // which the edge check measures.
                if matches!(piece.item, Item::Zone { .. } | Item::PlatedEdge { .. }) {
                    continue;
                }
                let (lo, hi) = (entry.envelope.lower(), entry.envelope.upper());
                let search = AABB::from_corners(
                    [lo[0] - reach, lo[1] - reach],
                    [hi[0] + reach, hi[1] + reach],
                );
                for other in self.candidates(layer, search) {
                    let artwork = piece.item.is_artwork() || other.item.is_artwork();
                    if other.item <= piece.item
                        || other.item.is_plated_edge()
                        || (!artwork && matches!(other.item, Item::Zone { .. }))
                    {
                        continue;
                    }
                    let (na, nb) = (self.net(piece.item), self.net(other.item));
                    if na.is_some() && na == nb {
                        continue;
                    }
                    if !areas.is_empty()
                        && areas.near(piece.shape.bounds(), reach)
                        && areas.near(other.shape.bounds(), reach)
                    {
                        if exempt_pair(pcb, &ties, (piece.item, na), (other.item, nb)) {
                            continue;
                        }
                        let mut split = |item: Item, shape: &Shape| {
                            parts
                                .entry((item, layer))
                                .or_insert_with(|| areas.split_shape(shape))
                                .clone()
                        };
                        let mine = split(piece.item, &piece.shape);
                        let theirs = split(other.item, &other.shape);
                        let at = PartsAt {
                            layer,
                            nets: [na, nb],
                            artwork,
                        };
                        for hit in part_gaps(pcb, &mine, &theirs, at) {
                            let gap = Gap {
                                layers: vec![layer],
                                rule: hit.rule,
                                a: piece.item,
                                b: other.item,
                                required: hit.required,
                                actual: hit.actual,
                                points: Some(hit.points),
                            };
                            found
                                .entry((piece.item, other.item, hit.rule))
                                .and_modify(|g| {
                                    if hit.actual < g.actual {
                                        g.actual = hit.actual;
                                        g.points = Some(hit.points);
                                    }
                                    if !g.layers.contains(&layer) {
                                        g.layers.push(layer);
                                    }
                                })
                                .or_insert(gap);
                        }
                        continue;
                    }

                    let Some(source) = resolve_pair_on(
                        pcb,
                        na,
                        nb,
                        Some(layer),
                        RuleKind::Clearance,
                        RuleField::Value,
                    ) else {
                        continue;
                    };
                    let required = source.value.length().expect("clearance is a length");
                    let gap = piece.shape.distance(&other.shape);
                    if !breaches_clearance(gap, required, artwork)
                        || exempt_pair(pcb, &ties, (piece.item, na), (other.item, nb))
                    {
                        continue;
                    }
                    let actual = Nm(gap.max(0.0).floor() as i64);
                    let gap = Gap {
                        layers: vec![layer],
                        rule: source.rule,
                        a: piece.item,
                        b: other.item,
                        required,
                        actual,
                        points: None,
                    };
                    found
                        .entry((piece.item, other.item, source.rule))
                        .and_modify(|g| {
                            g.actual = g.actual.min(actual);
                            if !g.layers.contains(&layer) {
                                g.layers.push(layer);
                            }
                        })
                        .or_insert(gap);
                }
            }
        }
        found.into_values().collect()
    }
}

/// Two items' copper on one Layer, measured part by part.
#[derive(Clone, Copy)]
struct PartsAt {
    layer: Uuid,
    nets: [Option<Uuid>; 2],
    artwork: bool,
}

/// A clearance breach between two parts of copper.
struct PartGap {
    rule: Uuid,
    required: Nm,
    actual: Nm,
    points: [Point; 2],
}

/// The breaches between two items' copper cut at the Rule Areas' edges:
/// each pair of parts keeps
/// the clearance that applies where both are, the areas they share. One breach per
/// record, at the closest pair of parts.
fn part_gaps(
    pcb: &PcbDocument,
    mine: &[(Vec<Uuid>, Shape)],
    theirs: &[(Vec<Uuid>, Shape)],
    at: PartsAt,
) -> Vec<PartGap> {
    let mut out: Vec<PartGap> = Vec::new();
    for (areas_a, a) in mine {
        for (areas_b, b) in theirs {
            let shared = place::common(areas_a, areas_b);
            let Some(source) = resolve_pair_in(
                pcb,
                at.nets[0],
                at.nets[1],
                Some(at.layer),
                &shared,
                RuleKind::Clearance,
                RuleField::Value,
            ) else {
                continue;
            };
            let required = source.value.length().expect("clearance is a length");
            let gap = a.distance(b);
            if !breaches_clearance(gap, required, at.artwork) {
                continue;
            }
            let actual = Nm(gap.max(0.0).floor() as i64);
            let points = a.closest_points(b);
            match out.iter_mut().find(|g| g.rule == source.rule) {
                Some(g) if actual < g.actual => {
                    g.actual = actual;
                    g.required = required;
                    g.points = points;
                }
                Some(_) => {}
                None => out.push(PartGap {
                    rule: source.rule,
                    required,
                    actual,
                    points,
                }),
            }
        }
    }
    out
}

/// How copper `a` on `net` breaks the clearance to copper `b` on `other` on `layer`, the
/// clearance taken where they are (part by part inside Rule Areas, as DRC measures it):
/// the gap and the clearance of the measurement furthest below its limit, `None` where it
/// keeps it. The router's checks against copper it lays over the board (pushed lines, its
/// own placed copper) measure with this.
/// `gap` is the distance between the two, already measured.
pub(crate) fn breach_between(
    pcb: &PcbDocument,
    (a, net): (&Shape, Option<Uuid>),
    (b, other): (&Shape, Option<Uuid>),
    layer: Uuid,
    gap: f64,
) -> Option<(f64, Nm)> {
    let areas = Areas::named_by_cached(pcb, &[RuleKind::Clearance, RuleKind::DiffPair]);
    let reach = max_clearance(pcb).0;
    if !areas.is_empty()
        && gap < reach as f64
        && areas.near(a.bounds(), reach)
        && areas.near(b.bounds(), reach)
    {
        let theirs = areas.split_shape(b);
        let mine = areas.split_shape(a);
        return worst(mine.iter().flat_map(|(a_in, a)| {
            theirs.iter().map(move |(b_in, b)| {
                let shared = place::common(a_in, b_in);
                let required =
                    crate::rules::clearance_between_in(pcb, net, other, Some(layer), &shared)
                        .unwrap_or(Nm::ZERO);
                (a.distance(b), required)
            })
        }));
    }
    let required = clearance_between_on(pcb, net, other, Some(layer)).unwrap_or(Nm::ZERO);
    (gap < required.0 as f64).then_some((gap, required))
}

/// How the hole `bore`, on Net `bored`, breaks its clearance (by `field`) to copper on `net`
/// on `layer`: the gap and the clearance of the measurement furthest below its limit, `None`
/// where it keeps it. Inside Rule Areas the hole is judged by its centre and the copper part
/// by part, as DRC measures them. `gap` is the distance between the two, already measured.
pub(crate) fn bore_breach_between(
    pcb: &PcbDocument,
    (bore, bored, field): (&Shape, Option<Uuid>, RuleField),
    (copper, net): (&Shape, Option<Uuid>),
    layer: Uuid,
    gap: f64,
) -> Option<(f64, Nm)> {
    let areas = Areas::named_by_cached(pcb, &[RuleKind::Clearance]);
    let centre = areas.at(centre_of(bore));
    let required = |on: &[Uuid]| {
        let areas = &place::common(&centre, on);
        bore_clearance(pcb, net, bored, Place { layer, areas }, field)
    };
    if centre.is_empty() {
        let required = required(&[]);
        return (gap < required.0 as f64).then_some((gap, required));
    }
    let parts = areas.split_shape(copper);
    worst(
        parts
            .iter()
            .map(|(on, part)| (part.distance(bore), required(on))),
    )
}

/// Of the measurements `(gap, required)`, the one furthest below its limit; `None` where
/// none is below.
fn worst(measured: impl Iterator<Item = (f64, Nm)>) -> Option<(f64, Nm)> {
    measured
        .filter(|(gap, required)| *gap < required.0 as f64)
        .min_by(|a, b| (a.0 - a.1.0 as f64).total_cmp(&(b.0 - b.1.0 as f64)))
}

/// The middle of `shape`'s box: a bore's centre.
fn centre_of(shape: &Shape) -> Point {
    let (lo, hi) = shape.bounds();
    Point::new(
        Nm(lo[0] + (hi[0] - lo[0]) / 2),
        Nm(lo[1] + (hi[1] - lo[1]) / 2),
    )
}

/// Ordinary copper contacts are handled by connectivity checks. Free artwork has
/// no electrical connection, so its contact is itself a clearance breach.
pub(crate) fn breaches_clearance(distance: f64, required: Nm, artwork: bool) -> bool {
    if distance <= reda_model::geom::grown::TOUCH {
        artwork
    } else {
        distance < required.0 as f64
    }
}

/// The largest clearance any enabled record asks for: a pair's `gap.min` replaces the
/// clearance between its two Nets, and may be the larger.
fn max_clearance(pcb: &PcbDocument) -> Nm {
    largest(pcb, RuleKind::Clearance, RuleField::Value).max(largest(
        pcb,
        RuleKind::DiffPair,
        RuleField::GapMin,
    ))
}

/// Net Ties and the within-Footprint exception apply to both land and hole clearance.
pub(crate) fn exempt_pair(
    pcb: &PcbDocument,
    ties: &super::ties::Ties,
    a: (Item, Option<Uuid>),
    b: (Item, Option<Uuid>),
) -> bool {
    use crate::rules::net_rules;
    ties.no_clearance(a, b)
        || (matches!((a.0, b.0),
            (Item::Pad { footprint: fa, .. }, Item::Pad { footprint: fb, .. }) if fa == fb)
            && (net_rules(pcb, a.1).ignore_pad_to_pad || net_rules(pcb, b.1).ignore_pad_to_pad))
}
