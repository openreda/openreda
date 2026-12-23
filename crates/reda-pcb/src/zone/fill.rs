//! Filling one Zone: its outline, cut back from the board edge, Keepouts, Zone Cutouts,
//! other Nets' copper and higher-priority fills, thinned to the minimum width, joined to
//! the Pads and Vias of its Net as the `zone_connection` rule says, with islands dropped
//! as `remove_unconnected` and `min_island_area` say. `pour_over` decides whether
//! same-Net Tracks and Zones merge with the fill or keep clear of it.

use crate::copper::shape::BoardShape as _;
use reda_model::geom::{Millideg, Nm};
use reda_model::{
    ConnectionStyle, ConnectionTarget, FillShape, PadKind, PcbDocument, PourOver, Restriction,
    Uuid, Zone, ZoneConnection,
};

use super::poly::{
    self, Area, Contour, bounds, difference, dilated, edge_band, grown, intersection, ip, opened,
    overlaps, union,
};
use crate::copper::shape::{self as copper_shape, Core, P, Prim, Shape};
use crate::copper::{Copper, Item};
use crate::placed;
use crate::rules::place::Areas;
use crate::rules::{Connection, clearance_between_in, net_rules, net_rules_on, zone_connection_on};

/// A fill already made on the same Layer by a Zone of higher priority.
pub(super) struct Filled<'a> {
    pub zone: &'a Zone,
    pub area: Area,
}

/// The clearance `zone` keeps from copper on `net`: the rule's, or the Zone's own where
/// that is larger.
fn clearance_to(pcb: &PcbDocument, zone: &Zone, net: Option<Uuid>) -> Nm {
    clearance_to_in(pcb, zone, net, &[])
}

/// [`clearance_to`] where both the fill and the copper are inside `areas`.
fn clearance_to_in(pcb: &PcbDocument, zone: &Zone, net: Option<Uuid>, areas: &[Uuid]) -> Nm {
    let rule =
        clearance_between_in(pcb, zone.net, net, Some(zone.layer), areas).unwrap_or(Nm::ZERO);
    zone.clearance.map_or(rule, |own| own.max(rule))
}

/// The Rule Areas' cells round a fill, and the clearance each obstacle keeps in each:
/// the fill keeps, from
/// each part of an obstacle, the clearance that applies where both are.
struct Places {
    areas: Areas,
    /// The largest clearance any record asks for.
    reach: i64,
    /// The cells covering the fill's box, each in one set of areas; empty with no area
    /// record of clearance near the fill.
    cells: Vec<(Vec<Uuid>, Area)>,
}

impl Places {
    fn of(pcb: &PcbDocument, (lo, hi): (P, P)) -> Places {
        let areas = Areas::named_by(
            pcb,
            &[
                reda_model::RuleKind::Clearance,
                reda_model::RuleKind::DiffPair,
            ],
        );
        let reach = crate::rules::largest(
            pcb,
            reda_model::RuleKind::Clearance,
            reda_model::RuleField::Value,
        )
        .0;
        let cells = if areas.near((lo, hi), reach) {
            areas.cells((lo, hi))
        } else {
            Vec::new()
        };
        Places {
            areas,
            reach,
            cells,
        }
    }

    /// Whether the obstacle with these bounds needs measuring part by part.
    fn matter(&self, bounds: (P, P), reach: i64) -> bool {
        !self.cells.is_empty() && self.areas.near(bounds, reach)
    }

    /// The fill's knockout round obstacle `parts` (each with the areas it is in): each
    /// part grown by `clearance` of the areas it shares with each cell, kept in that cell.
    fn knockout<T>(
        &self,
        parts: &[(Vec<Uuid>, T)],
        clearance: impl Fn(&[Uuid]) -> Nm,
        grow: impl Fn(&T, i64) -> Vec<Vec<Contour>>,
    ) -> Vec<Vec<Contour>> {
        let mut out = Vec::new();
        for (inside, part) in parts {
            let wants: Vec<Nm> = self
                .cells
                .iter()
                .map(|(cell, _)| clearance(&crate::rules::place::common(cell, inside)))
                .collect();
            if wants.windows(2).all(|w| w[0] == w[1]) {
                out.extend(grow(part, wants.first().map_or(0, |n| n.0)));
                continue;
            }
            for ((_, region), want) in self.cells.iter().zip(wants) {
                out.extend(intersection(&union(grow(part, want.0)), region));
            }
        }
        out
    }
}

/// The narrowest copper `zone` may leave: its own, else its Net's `track_width` minimum.
pub(super) fn min_width(pcb: &PcbDocument, zone: &Zone) -> Nm {
    zone.min_width.unwrap_or_else(|| {
        let range = net_rules_on(pcb, zone.net, Some(zone.layer)).track_width;
        range.min.unwrap_or(range.preferred)
    })
}

/// The area the Zone is intended to cover, before any copper or thermal clearances.
pub(crate) fn outline_area(pcb: &PcbDocument, zone: &Zone) -> Area {
    let layer = zone.layer;
    let vertices = pcb.zone_vertices(zone);
    if vertices.is_empty() {
        return Vec::new();
    }
    let mut area = poly::polygon(poly::contour(vertices));
    area = within_board(pcb, zone, area);
    // Keepouts restricting Zones, grown by the clearance (none under
    // `zero_keepout_clearance`), and Zone Cutouts, which cut exactly to their edge.
    let keepout_clearance = if crate::keepout::zero_clearance(pcb) {
        0
    } else {
        clearance_to(pcb, zone, None).0
    };
    let keepouts: Vec<Vec<Contour>> = pcb
        .keepouts()
        .filter(|k| k.restricts(Restriction::Zones) && k.on_layer(layer))
        .flat_map(|k| crate::keepout::grown(k, keepout_clearance))
        .chain(
            pcb.zone_cutouts()
                .filter(|c| c.layer == layer)
                .map(|c| vec![poly::contour(&c.vertices)]),
        )
        .collect();
    if !keepouts.is_empty() {
        area = difference(&area, &union(keepouts));
    }
    area
}

/// The fill of `zone`, as `i_overlay` shapes.
pub(super) fn fill_zone(
    pcb: &PcbDocument,
    copper: &Copper,
    zone: &Zone,
    before: &[Filled<'_>],
    holes: &[crate::drill::DrillHole],
) -> Area {
    let layer = zone.layer;
    let area = outline_area(pcb, zone);
    let Some((lo, hi)) = bounds(&area) else {
        return Vec::new();
    };

    let min_width = min_width(pcb, zone);
    let places = Places::of(pcb, (lo, hi));
    let same_net = |net: Option<Uuid>| zone.net.is_some() && net == zone.net;
    let mut others: Vec<Vec<Contour>> = Vec::new();
    let mut gaps: Vec<Vec<Contour>> = Vec::new();
    let mut relieved = Vec::new();
    let mut connectors: Vec<&Shape> = Vec::new();
    for (item, shape) in copper.pieces_on(layer) {
        let net = copper.net(item);
        if same_net(net) {
            if let Some(frame) = frame(pcb, zone.net, layer, item) {
                match frame.connection.style {
                    ConnectionStyle::Relief => {
                        connectors.push(shape);
                        gaps.extend(grown(shape, frame.connection.gap.0));
                        relieved.push(frame);
                    }
                    ConnectionStyle::None => gaps.extend(grown(shape, frame.connection.gap.0)),
                    ConnectionStyle::Solid => connectors.push(shape),
                }
                continue;
            }
            // A Zone fills up to a Plated Edge of its Net and joins it.
            if zone.pour_over == PourOver::All || item.is_plated_edge() {
                connectors.push(shape);
                continue;
            }
        }
        // Even at zero rule clearance the fill must not touch a netless drawing.
        let floor = |clearance: Nm| {
            if item.is_artwork() {
                clearance.max(Nm(1))
            } else {
                clearance
            }
        };
        // A Track whose Net follows a coplanar Impedance Profile keeps the row's side gap
        // from the fill instead of the clearance.
        let coplanar = matches!(item, Item::Track { .. }) && !same_net(net);
        let keep = |inside: &[Uuid]| {
            coplanar
                .then(|| crate::impedance::rules::side_gap(pcb, net, layer, inside))
                .flatten()
                .unwrap_or_else(|| clearance_to_in(pcb, zone, net, inside))
        };
        let clearance = floor(keep(&[]));
        let reach = clearance.0.max(places.reach);
        if places.matter(shape.bounds(), reach) {
            if near(shape, reach, lo, hi) {
                others.extend(places.knockout(
                    &places.areas.split_shape(shape),
                    |inside| floor(keep(inside)),
                    grown,
                ));
            }
            continue;
        }
        if !near(shape, clearance.0, lo, hi) {
            continue;
        }
        others.extend(grown(shape, clearance.0));
    }
    for drop in copper.teardrops() {
        let loc = &drop.location;
        if loc.layer != layer
            || drop.shapes.is_empty()
            || !same_net(pcb.track(loc.track).and_then(|t| t.net))
        {
            continue;
        }
        let target = if let Some(pad) = loc.pad {
            Item::Pad {
                footprint: loc.target,
                pad,
            }
        } else if pcb.via(loc.target).is_some() {
            Item::Via { uuid: loc.target }
        } else if pcb.free_pad(loc.target).is_some() {
            Item::FreePad { uuid: loc.target }
        } else {
            continue;
        };
        if let Some(frame) = frame(pcb, zone.net, layer, target)
            && matches!(
                frame.connection.style,
                ConnectionStyle::Relief | ConnectionStyle::None
            )
        {
            gaps.extend(dilated(&to_area(&drop.shapes), frame.connection.gap.0));
        }
    }
    // A v0.1 board migrates without clearance.hole until an explicit edit or preset
    // Apply. Its plots must reproduce v0.1 byte-for-byte: that filler grew the
    // non-plated Pad outline by copper clearance. DRC has always used the bore
    // and edge_clearance. New boards start with the preset's hole rules.
    let legacy = !pcb
        .rules()
        .any(|r| r.kind == reda_model::RuleKind::Clearance && r.values.hole.is_some());
    if legacy {
        let clearance = clearance_to(pcb, zone, None);
        for shape in legacy_bare_pads(pcb) {
            if near(&shape, clearance.0, lo, hi) {
                others.extend(grown(&shape, clearance.0));
            }
        }
    }
    for hole in holes.iter().filter(|h| h.layers(pcb).contains(&layer)) {
        let clearance = if hole.ring.is_none() {
            if legacy {
                continue;
            }
            net_rules(pcb, zone.net)
                .edge_clearance
                .unwrap_or_default()
                .max(zone.clearance.unwrap_or_default())
        } else {
            let mut gap = Nm::ZERO;
            if same_net(hole.net) {
                let connection = hole.connection(pcb, layer);
                let has_land = copper
                    .item_pieces(hole.item)
                    .iter()
                    .any(|(l, _)| *l == layer);
                if has_land && connection.style != ConnectionStyle::None {
                    continue;
                }
                if !has_land && connection.style == ConnectionStyle::None {
                    gap = connection.gap;
                }
            }
            let limit = |inside: &[Uuid]| {
                crate::rules::resolve_pair_in(
                    pcb,
                    zone.net,
                    hole.net,
                    Some(layer),
                    inside,
                    reda_model::RuleKind::Clearance,
                    hole.field(),
                )
                .and_then(|v| v.value.length())
            };
            let reach = limit(&[]).unwrap_or_default().0.max(places.reach);
            // A bore is judged by its centre.
            if places.matter(hole.shape.bounds(), reach) {
                if near(&hole.shape, reach.max(gap.0), lo, hi) {
                    let parts = [(places.areas.at(hole.centre()), &hole.shape)];
                    others.extend(places.knockout(
                        &parts,
                        |inside| limit(inside).unwrap_or_default().max(gap),
                        |part, by| if by > 0 { grown(part, by) } else { Vec::new() },
                    ));
                }
                continue;
            }
            let limit = limit(&[]);
            if limit.is_none() && gap == Nm::ZERO {
                continue;
            }
            limit.unwrap_or_default().max(gap)
        };
        if near(&hole.shape, clearance.0, lo, hi) {
            others.extend(grown(&hole.shape, clearance.0));
        }
    }
    let merges = |prior: &Filled<'_>| same_net(prior.zone.net) && zone.pour_over != PourOver::None;
    for prior in before {
        if merges(prior) {
            continue;
        }
        let clearance = |inside: &[Uuid]| {
            let rule = clearance_between_in(pcb, zone.net, prior.zone.net, Some(layer), inside)
                .unwrap_or(Nm::ZERO);
            [zone.clearance, prior.zone.clearance]
                .into_iter()
                .flatten()
                .fold(rule, Nm::max)
        };
        if let Some(bounds) = bounds(&prior.area)
            && places.matter(bounds, places.reach)
        {
            // The earlier fill cut into the cells, each part keeping the clearance where
            // both fills are.
            let parts: Vec<(Vec<Uuid>, Area)> = (places.cells.iter())
                .map(|(inside, cell)| (inside.clone(), intersection(&prior.area, cell)))
                .filter(|(_, part)| !part.is_empty())
                .collect();
            others.extend(places.knockout(&parts, clearance, dilated));
            continue;
        }
        others.extend(dilated(&prior.area, clearance(&[]).0));
    }

    let allowed = difference(&area, &union(others));
    let mut fill = if gaps.is_empty() {
        allowed.clone()
    } else {
        difference(&allowed, &union(gaps))
    };
    fill = opened(&fill, min_width.0 / 2);

    let spokes: Vec<Vec<Contour>> = relieved
        .iter()
        .flat_map(|frame| spokes(frame, min_width))
        .map(|c| vec![c])
        .collect();
    let mut kept = Vec::new();
    for spoke in spokes {
        let piece = intersection(&vec![spoke], &allowed);
        if overlaps(&piece, &fill) {
            kept.extend(piece);
        }
    }
    if !kept.is_empty() {
        fill.extend(kept);
        fill = union(fill);
    }

    if zone.remove_unconnected && zone.net.is_some() {
        let touch: Vec<Area> = connectors
            .iter()
            .map(|s| union(grown(s, 1)))
            .chain(before.iter().filter(|p| merges(p)).map(|p| p.area.clone()))
            .collect();
        fill.retain(|island| {
            let island = vec![island.clone()];
            touch.iter().any(|t| overlaps(&island, t))
        });
    }
    if zone.min_island_area > 0 {
        fill.retain(|island| shape_area(island) >= zone.min_island_area as f64);
    }
    fill
}

/// The area of one shape (outer contour less holes), in square nanometres.
pub(crate) fn shape_area(shape: &[Contour]) -> f64 {
    let ring = |ring: &Contour| {
        let n = ring.len();
        ((0..n)
            .map(|i| {
                let (a, b) = (ring[i], ring[(i + 1) % n]);
                a.x as f64 * b.y as f64 - b.x as f64 * a.y as f64
            })
            .sum::<f64>()
            / 2.0)
            .abs()
    };
    let mut rings = shape.iter();
    let outer = rings.next().map_or(0.0, ring);
    outer - rings.map(ring).sum::<f64>()
}

/// Whether `shape` grown by `clearance` can reach the box `lo`–`hi`.
fn near(shape: &Shape, clearance: i64, lo: P, hi: P) -> bool {
    let env = shape.envelope();
    let (a, b) = (env.lower(), env.upper());
    a[0] - clearance <= hi[0]
        && b[0] + clearance >= lo[0]
        && a[1] - clearance <= hi[1]
        && b[1] + clearance >= lo[1]
}

/// `area` cut back to the board: inside the Board Outline and outside the Board Cutouts,
/// keeping the zone's Net's edge clearance from both. Without an outline, only the
/// cutouts cut.
fn within_board(pcb: &PcbDocument, zone: &Zone, mut area: Area) -> Area {
    let edge = net_rules(pcb, zone.net)
        .edge_clearance
        .unwrap_or(Nm::ZERO)
        .0;
    let mut cut: Vec<Vec<Contour>> = Vec::new();
    if let Some(outline) = pcb.outline() {
        let board = poly::polygon(poly::contour(&outline.vertices));
        area = intersection(&area, &board);
        match own_plating(zone, &outline.vertices, &outline.plated) {
            Some(own) => cut.extend(band_except(&outline.vertices, &own, edge)),
            None => cut.extend(edge_band(&board, edge)),
        }
    }
    for cutout in pcb.cutouts() {
        let hole = poly::polygon(poly::contour(&cutout.vertices));
        match own_plating(zone, &cutout.vertices, &cutout.plated) {
            Some(own) => {
                cut.extend(hole);
                cut.extend(band_except(&cutout.vertices, &own, edge));
            }
            None => cut.extend(dilated(&hole, edge)),
        }
    }
    if cut.is_empty() {
        area
    } else {
        difference(&area, &union(cut))
    }
}

/// The edges of a contour that are Plated Edges of `zone`'s Net, by the vertex that starts
/// them; `None` when there are none, so the edge band is the contour's own.
fn own_plating(
    zone: &Zone,
    vertices: &[reda_model::geom::Vertex],
    plated: &reda_model::PlatedEdges,
) -> Option<Vec<usize>> {
    let net = zone.net?;
    let own: Vec<usize> = (plated.iter())
        .filter(|(i, mark)| **i < vertices.len() && mark.net == Some(net))
        .map(|(i, _)| *i)
        .collect();
    (!own.is_empty()).then_some(own)
}

/// The band `distance` wide along every edge of a contour but those in `except`, which the
/// fill may run up to: each edge's chords grown on both sides.
fn band_except(
    vertices: &[reda_model::geom::Vertex],
    except: &[usize],
    distance: i64,
) -> Vec<Vec<Contour>> {
    let n = vertices.len();
    let mut out = Vec::new();
    for (i, v) in vertices.iter().enumerate() {
        if except.contains(&i) {
            continue;
        }
        let points = copper_shape::arc_points(v.point(), vertices[(i + 1) % n].point(), v.sweep);
        out.extend(grown(&Shape::chain(&points, 0), distance));
    }
    out
}

/// Where a Pad or Via sits on the board: its copper's centre, its turn, its copper's half
/// sizes and how the fill joins it.
struct Frame {
    centre: P,
    angle: Millideg,
    half: (i64, i64),
    connection: Connection,
}

/// The frame of a Pad, Free Pad or Via item, with its resolved Zone connection; `None`
/// for other copper.
fn frame(pcb: &PcbDocument, net: Option<Uuid>, layer: Uuid, item: Item) -> Option<Frame> {
    let side = pcb.layers().layer(layer)?.side;
    let placed = match item {
        Item::Pad { footprint, pad } => {
            let instance = pcb.footprint(footprint)?;
            placed::placed_pads_on(pcb, instance, side).find(|p| p.pad == pad)?
        }
        Item::FreePad { uuid } => placed::placed_free_pad_on(pcb.free_pad(uuid)?, side),
        Item::Via { uuid } => {
            let via = pcb.via(uuid)?;
            let r = via.diameter_on(layer).0 / 2;
            return Some(Frame {
                centre: [via.at.x.0, via.at.y.0],
                angle: Millideg::ZERO,
                half: (r, r),
                connection: zone_connection_on(
                    pcb,
                    net,
                    Some(layer),
                    ConnectionTarget::Via,
                    via.zone_connection.as_ref(),
                ),
            });
        }
        _ => return None,
    };
    let target = match placed.kind {
        PadKind::Smd => ConnectionTarget::Smd,
        PadKind::PlatedThroughHole | PadKind::NonPlated => ConnectionTarget::ThroughHole,
    };
    let own: Option<ZoneConnection> = placed.zone_connection;
    let centre = placed.copper_center();
    Some(Frame {
        centre: [centre.x.0, centre.y.0],
        angle: placed.rotation,
        half: (placed.outline.width.0 / 2, placed.outline.height.0 / 2),
        connection: zone_connection_on(pcb, net, Some(layer), target, own.as_ref()),
    })
}

pub(super) fn connection_style(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Uuid,
    item: Item,
) -> Option<ConnectionStyle> {
    frame(pcb, net, layer, item).map(|f| f.connection.style)
}

/// The outlines of the non-plated Pads (Footprint and Free), which have no copper.
fn legacy_bare_pads(pcb: &PcbDocument) -> Vec<Shape> {
    let mut holes = Vec::new();
    for instance in pcb.footprints() {
        if let Some(copy) = pcb.footprint_copy(instance.footprint) {
            holes.extend(
                copy.footprint
                    .pads
                    .iter()
                    .filter(|p| p.kind == PadKind::NonPlated)
                    .map(|p| Shape::pad(instance, p)),
            );
        }
    }
    holes.extend(
        pcb.free_pads()
            .filter(|p| p.kind == PadKind::NonPlated)
            .map(Shape::free_pad),
    );
    holes
}

/// The spokes of a relieved Pad or Via: 2 or 4 bars of the spoke width from its centre,
/// turned by the connection's angle in its own frame, out past the gap into the fill.
/// With 2 spokes they run along the frame's x axis (turned by the angle).
fn spokes(frame: &Frame, min_width: Nm) -> Vec<Contour> {
    let c = frame.connection;
    let reach = (c.gap.0 + min_width.0.max(c.spoke_width.0)) as f64;
    let half = (c.spoke_width.0 / 2) as f64;
    let (hw, hh) = (frame.half.0 as f64, frame.half.1 as f64);
    let step = 360_000 / i64::from(c.spokes.max(1));
    (0..i64::from(c.spokes))
        .map(|k| {
            let a = ((c.angle.0 + k * step) as f64 / 1000.0).to_radians();
            let (dx, dy) = (a.cos(), a.sin());
            // How far the direction runs inside the copper's box before it leaves it.
            let exit = match (dx.abs() < 1e-9, dy.abs() < 1e-9) {
                (true, _) => hh,
                (_, true) => hw,
                _ => (hw / dx.abs()).min(hh / dy.abs()),
            };
            let len = exit + reach;
            let (nx, ny) = (-dy * half, dx * half);
            [
                (nx, ny),
                (dx * len + nx, dy * len + ny),
                (dx * len - nx, dy * len - ny),
                (-nx, -ny),
            ]
            .iter()
            .map(|&(x, y)| {
                let p = copper_shape::rotate([x.round() as i64, y.round() as i64], frame.angle);
                ip([p[0] + frame.centre[0], p[1] + frame.centre[1]])
            })
            .collect()
        })
        .collect()
}

/// Stored shapes back as an area.
pub(crate) fn to_area(shapes: &[FillShape]) -> Area {
    shapes
        .iter()
        .map(|shape| {
            std::iter::once(&shape.outer)
                .chain(&shape.holes)
                .map(|ring| ring.iter().map(|p| ip([p.x.0, p.y.0])).collect())
                .collect()
        })
        .collect()
}

/// The fill as stored shapes.
pub(crate) fn to_shapes(area: &Area) -> Vec<FillShape> {
    area.iter()
        .map(|shape| FillShape {
            outer: shape[0].iter().map(|p| poly::point(*p)).collect(),
            holes: shape[1..]
                .iter()
                .map(|h| h.iter().map(|p| poly::point(*p)).collect())
                .collect(),
        })
        .collect()
}

/// A shape of the fill as copper primitives: the triangles of its triangulation.
pub(crate) fn shape_copper(shape: &FillShape) -> Shape {
    use i_triangle::int::triangulatable::IntTriangulatable;
    let rings: Vec<Contour> = std::iter::once(&shape.outer)
        .chain(&shape.holes)
        .map(|ring| ring.iter().map(|p| ip([p.x.0, p.y.0])).collect())
        .collect();
    let triangulation = rings.triangulate().into_triangulation::<u32>();
    let points = triangulation.points;
    let prims = triangulation
        .indices
        .chunks(3)
        .map(|t| Prim {
            core: Core::Poly(
                t.iter()
                    .map(|i| {
                        let p = points[*i as usize];
                        [p.x, p.y]
                    })
                    .collect(),
            ),
            radius: 0,
        })
        .collect();
    Shape { prims }
}
