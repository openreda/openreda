//! What a PCB Scene needs from `reda-pcb`: placed Pads and Footprint drawing, laid-out
//! text, Dimensions as lines and text, the Ratsnest and Zone fill states. `reda-render`
//! does not depend on `reda-pcb`, so the engine works these out and hands them over ([`reda_render::BoardParts`]).

use reda_command::Fonts;
use reda_model::{FootprintInstance, PcbDocument, PcbText, Project, Shape, Uuid};
use reda_pcb::placed::{self, PlacedPad};
use reda_pcb::zone::{self, FillState};
use reda_pcb::{Copper, PlacedText, board_layer, footprint_texts, text_geometry};
use reda_pcb::{Item, RatsnestEnds};
use reda_render::{
    BoardGeometry, BoardGraphic, BoardOpening, BoardPad, BoardStyle, BoardText, RatsnestLine,
    ZoneFillState,
};

mod sheet_labels;
use reda_render::{Mesh, Segment};

/// Everything `reda_render::pcb_scene` needs from PCB behaviour for `pcb`, its Ratsnest
/// starting as `style` says.
pub(crate) fn board_geometry(
    project: &Project,
    pcb: &PcbDocument,
    fonts: &Fonts,
    style: &BoardStyle,
) -> BoardGeometry {
    let mut out = BoardGeometry::default();
    for instance in pcb.footprints() {
        footprint(pcb, instance, fonts, &mut out);
    }
    out.pads.extend(
        pcb.free_pads()
            .map(|p| board_pad(p.uuid, placed::placed_free_pad(p))),
    );
    out.texts.extend(
        pcb.texts()
            .map(|t| board_text(t.uuid, t, text_geometry(t, fonts))),
    );
    for dimension in pcb.dimensions() {
        let drawn = reda_pcb::dimension::drawing(dimension, fonts);
        out.graphics
            .extend(drawn.lines.iter().map(|line| BoardGraphic {
                object: dimension.uuid,
                layer: dimension.layer,
                shape: Shape::Line {
                    start: line.from,
                    end: line.to,
                },
                width: line.width,
                fill: false,
            }));
        out.texts.extend(
            drawn
                .text
                .map(|t| board_text(dimension.uuid, &t, text_geometry(&t, fonts))),
        );
    }
    let copper = Copper::of_with_fonts(project, fonts).expect("the Project's PCB Document");
    out.omitted_lands = omitted_lands(&copper);
    out.ratsnest = copper
        .ratsnest_with(ratsnest_ends(style))
        .into_iter()
        .map(ratsnest_line)
        .collect();
    out.sheet_labels = sheet_labels::labels(project, pcb);
    if style.fab_openings {
        out.openings = Some(fab_openings(pcb));
    }
    out.zones = zone_states(project, pcb, fonts);
    out
}

/// What [`reda_render::pcb_scene_part`] needs to draw `part`: its Free Pads, the
/// Ratsnest lines of its Nets, the board's omitted lands and `zones`' fill states.
pub(crate) fn part_geometry(
    project: &Project,
    pcb: &PcbDocument,
    fonts: &Fonts,
    style: &BoardStyle,
    part: &reda_render::ScenePart,
    zones: &std::collections::BTreeMap<Uuid, ZoneFillState>,
) -> BoardGeometry {
    let copper = Copper::of_with_fonts(project, fonts).expect("the Project's PCB Document");
    let ends = ratsnest_ends(style);
    BoardGeometry {
        pads: (part.free_pads.iter())
            .filter_map(|p| pcb.free_pad(*p))
            .map(|p| board_pad(p.uuid, placed::placed_free_pad(p)))
            .collect(),
        omitted_lands: part_lands(&copper, part),
        ratsnest: (part.nets.iter())
            .flat_map(|net| copper.net_ratsnest_with(*net, ends))
            .map(ratsnest_line)
            .collect(),
        zones: zones.clone(),
        // The resolved openings of the part's Vias and Free Pads, as the whole board's
        // Scene draws them when it draws the fabricated openings.
        openings: style.fab_openings.then(|| {
            (fab_openings(pcb).into_iter())
                .filter(|o| part.vias.contains(&o.object) || part.free_pads.contains(&o.object))
                .collect()
        }),
        ..BoardGeometry::default()
    }
}

/// The copper the board leaves out, as the Scene skips it: (owner, child Pad if placed,
/// Layer).
pub(crate) fn omitted_lands(
    copper: &Copper,
) -> std::collections::BTreeSet<(Uuid, Option<Uuid>, Uuid)> {
    (copper.unused_lands().iter())
        .map(|(item, layer)| {
            let child = match item {
                Item::Pad { pad, .. } => Some(pad),
                _ => None,
            };
            (item.object(), child, layer)
        })
        .collect()
}

/// [`omitted_lands`] of the part's Vias and Free Pads, read for them alone.
fn part_lands(
    copper: &Copper,
    part: &reda_render::ScenePart,
) -> std::collections::BTreeSet<(Uuid, Option<Uuid>, Uuid)> {
    let vias = (part.vias.iter()).map(|uuid| Item::Via { uuid: *uuid });
    let pads = (part.free_pads.iter()).map(|uuid| Item::FreePad { uuid: *uuid });
    (vias.chain(pads))
        .flat_map(|item| {
            (copper.unused_lands().layers_of(item)).map(move |layer| (item.object(), None, layer))
        })
        .collect()
}

/// Every Zone's fill state, as the Scene draws it.
pub(crate) fn zone_states(
    project: &Project,
    pcb: &PcbDocument,
    fonts: &Fonts,
) -> std::collections::BTreeMap<Uuid, ZoneFillState> {
    fill_states(&zone::status_with_fonts(
        pcb,
        project.zone_fills(pcb.uuid),
        fonts,
    ))
}

/// Each Zone's fill state in `status`, as the Scene draws it.
pub(crate) fn fill_states(
    status: &zone::FillStatus,
) -> std::collections::BTreeMap<Uuid, ZoneFillState> {
    (status.zones.iter())
        .map(|z| {
            let state = match z.state {
                FillState::Filled => ZoneFillState::Filled,
                FillState::Stale => ZoneFillState::Stale,
                FillState::Unfilled | FillState::Shelved => ZoneFillState::Unfilled,
            };
            (z.zone, state)
        })
        .collect()
}

fn ratsnest_ends(style: &BoardStyle) -> RatsnestEnds {
    if style.smart_track_ends {
        RatsnestEnds::SmartTrackEnds
    } else {
        RatsnestEnds::Pads
    }
}

fn ratsnest_line(l: reda_pcb::RatsnestLine) -> RatsnestLine {
    let footprint = |item: Item| match item {
        Item::Pad { footprint, .. } => Some(footprint),
        _ => None,
    };
    RatsnestLine {
        net: l.net,
        from: l.from,
        to: l.to,
        footprints: [footprint(l.from_item), footprint(l.to_item)],
    }
}

/// The board's resolved Solder Mask and Paste openings, as Gerbers plot them; an opening
/// a negative expansion closed is left out.
fn fab_openings(pcb: &PcbDocument) -> Vec<BoardOpening> {
    reda_pcb::openings::resolve(pcb)
        .into_iter()
        .filter_map(|o| {
            let g = o.geometry?;
            Some(BoardOpening {
                object: o.objects.first().copied().unwrap_or(g.pad),
                side: o.side,
                paste: o.kind == reda_pcb::openings::Kind::Paste,
                at: g.at,
                rotation: g.rotation,
                outline: g.outline,
            })
        })
        .collect()
}

/// One Footprint's Pads, drawing, Designator and value text.
fn footprint(
    pcb: &PcbDocument,
    instance: &FootprintInstance,
    fonts: &Fonts,
    out: &mut BoardGeometry,
) {
    let object = instance.uuid;
    out.pads.extend(
        placed::placed_pads(pcb, instance)
            .into_iter()
            .map(|p| board_pad(object, p)),
    );
    for g in placed::placed_graphics(pcb, instance) {
        if matches!(g.shape, Shape::Text { .. }) {
            continue;
        }
        let Some(layer) = board_layer(pcb, g.layer) else {
            continue;
        };
        out.graphics.push(BoardGraphic {
            object,
            layer,
            shape: g.shape,
            width: g.width,
            fill: g.fill,
        });
    }
    out.texts
        .extend(footprint_texts(pcb, instance, fonts).iter().map(|t| {
            let mut text = board_text(object, t, text_geometry(t, fonts));
            if pcb.footprint_copy(instance.footprint).is_some_and(|copy| {
                copy.footprint
                    .texts
                    .iter()
                    .any(|entry| entry.uuid == t.uuid)
            }) {
                text.child = Some(reda_render::Child::FootprintText {
                    footprint: object,
                    text: t.uuid,
                });
            }
            text
        }));
}

fn board_pad(object: Uuid, p: PlacedPad) -> BoardPad {
    BoardPad {
        child: (object != p.pad).then_some(reda_render::Child::Pad {
            footprint: object,
            pad: p.pad,
        }),
        object,
        number: p.number,
        kind: p.kind,
        at: p.at,
        rotation: p.rotation,
        outline: p.outline,
        middle: p.middle.map(|(_, outline)| outline),
        bottom: p.bottom.map(|(_, outline)| outline),
        hole: p.hole,
        side: p.side,
        net: p.net,
    }
}

fn board_text(object: Uuid, text: &PcbText, laid: PlacedText) -> BoardText {
    BoardText {
        align: text.justify.into(),
        child: None,
        object,
        layer: text.layer,
        text: text.text.clone(),
        at: text.position,
        height: text.height,
        rotation: text.rotation,
        strokes: laid
            .strokes
            .iter()
            .map(|s| Segment::new(s.a, s.b))
            .collect(),
        stroke_width: laid.stroke_width,
        fill: Mesh {
            points: laid.fill.points,
            indices: laid.fill.indices,
        },
    }
}
