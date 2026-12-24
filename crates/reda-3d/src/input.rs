//! What a build reads: the parts of the PCB Document the 3D Scene needs, its 2D Scene and
//! the view's options, owned so a build can run on another thread.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use reda_model::geom::{Nm, Point, Vertex};
use reda_model::{
    Keepout, KeepoutShape, LayerKind, ModelUse, PcbDocument, Project, Side, StackupEntry, Uuid,
};

use crate::colour::{Colours, known_colour};
use crate::model::Models;
use crate::native::NativeModel;
use crate::placed::{Placed, PlacedBody};

/// Everything one build of a board's 3D Scene reads. Making it is cheap (it copies the
/// outline, the Stackup's few numbers and one entry per Footprint); the meshes are made
/// by [`Builder::build`](crate::Builder::build), on any thread.
#[derive(Clone, Debug, PartialEq)]
pub struct Input {
    pub document: Uuid,
    /// The board's 2D Scene, the source of its copper, silkscreen, mask openings and
    /// holes, so the 3D view shows what the 2D canvas shows. It should be the plain
    /// Scene, without a view's Net colours or filters, and with the fabricated mask
    /// openings: `reda_engine::board_scene` in [`flat_style`].
    pub flat: Arc<reda_render::Scene>,
    pub board: Board,
    pub options: Options,
    /// The embedded Models the Footprints' Model Bodies place, meshed. [`Input::new`]
    /// leaves it empty; the caller loads [`Input::wanted_models`] (from the
    /// Library or Project `models/`) once each and hands them in with
    /// [`Input::with_models`]. A Model Body whose Model is missing draws nothing.
    pub models: Models,
    /// What Parts print on them. [`Input::new`] leaves it empty.
    pub dressed: Dressed,
}

/// The native Models that a placed Part shows with print or finishes of its own.
#[derive(Clone, Debug, Default)]
pub struct Dressed {
    /// By placed Footprint and Body: drawn instead of the Body's Model, and made from it, so
    /// their meshes are the same ones.
    pub bodies: BTreeMap<(Uuid, Uuid), Arc<NativeModel>>,
    /// The placed Footprints whose print is lost, and why.
    pub lost: BTreeMap<Uuid, String>,
}

/// Two are equal when they hold the same Models by identity, as two sets of
/// [`Models`] are.
impl PartialEq for Dressed {
    fn eq(&self, other: &Dressed) -> bool {
        self.lost == other.lost
            && self.bodies.len() == other.bodies.len()
            && (self.bodies.iter().zip(&other.bodies))
                .all(|((a, m), (b, n))| a == b && Arc::ptr_eq(m, n))
    }
}

/// How a 3D view draws, beyond the board.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// The Layers hidden in the Layers panel, which are hidden in 3D too.
    pub hidden: BTreeSet<Uuid>,
    /// The material colours the Stackup doesn't name.
    pub colours: Colours,
    /// Each Body's meshes select the Body itself rather than its Footprint: the Footprint
    /// editor's view, where a Body is what is edited. A board's view leaves it off, so a
    /// click on a Body selects its Component.
    pub select_bodies: bool,
    /// Not Fitted Components are drawn too. Off (the default), they are left out, Bodies
    /// and all, as a Board Image and the 3D view leave them out unless asked
    /// (`include_not_fitted`, the `pcb.view3d.show_not_fitted` Preference).
    pub show_not_fitted: bool,
    /// The manufacturers' logos that Parts brought with them aren't drawn. Off (the
    /// default), they are (`logos`, the `pcb.view3d.logos` Preference).
    pub hide_logos: bool,
}

/// The parts of a PCB Document the 3D Scene reads besides its 2D Scene.
#[derive(Clone, Debug, PartialEq)]
pub struct Board {
    pub outline: Option<Vec<Vertex>>,
    pub cutouts: Vec<Vec<Vertex>>,
    /// The finished thickness, in mm.
    pub thickness: f64,
    /// The outer Layers drawn in 3D, top then bottom.
    pub sides: [Films; 2],
    /// The inner copper Layers drawn in 3D, top to bottom, each where the Stackup puts
    /// it; a hidden one is left out.
    pub inner: Vec<InnerLayer>,
    /// The mask and silkscreen colours, the Stackup's where it names a known colour.
    pub mask: reda_render::Rgba,
    pub silk: reda_render::Rgba,
    /// Free Pads, whose copper is drawn in the finish colour.
    pub free_pads: BTreeSet<Uuid>,
    /// Zones, of which only the fill is drawn.
    pub zones: BTreeSet<Uuid>,
    /// Zone Cutouts and Keepouts, whose outlines on copper are 2D aids: never drawn.
    pub outlined: BTreeSet<Uuid>,
    pub footprints: Vec<Placed>,
    /// The Height Areas, one per side each applies on, in Keepout order; one on a side
    /// whose copper Layer it applies to is hidden is left out.
    pub height_areas: Vec<HeightArea>,
    /// The blind and buried Vias' holes, each with the copper Layers it is drilled
    /// through. Through holes come from the 2D Scene's drill items.
    pub part_holes: Vec<PartHole>,
}

/// A hole drilled through some of the board's copper Layers only: a blind or buried Via's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartHole {
    pub via: Uuid,
    pub at: Point,
    pub radius: Nm,
    /// The copper Layers it goes through, top to bottom.
    pub layers: Vec<Uuid>,
}

/// A Height Area on one side of the board: a Keepout with a `max_height`
/// (component-height.md#in-3d).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeightArea {
    pub keepout: Uuid,
    pub side: Side,
    /// The area it covers: inside a polygon, or within half the width of a line.
    pub shape: KeepoutShape,
    /// How far out from the board surface it reaches.
    pub max_height: Nm,
}

/// One side's outer Layers, each `None` when the board has none or it is hidden.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Films {
    pub copper: Option<Uuid>,
    pub mask: Option<Uuid>,
    pub silk: Option<Uuid>,
    /// The outer copper's thickness, in mm.
    pub copper_thickness: f64,
}

/// An inner copper Layer inside the board solid. The board solid stands for everything
/// between the outer copper, so the Stackup's entries between them are scaled to its
/// thickness.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InnerLayer {
    pub layer: Uuid,
    /// The height of the copper's middle above the board's bottom surface, in mm.
    pub z: f64,
    /// Its thickness, scaled as the stack is, in mm.
    pub thickness: f64,
}

/// The style to build [`Input::flat`] in: the default `BoardStyle`, so no view's Net
/// colours or labels, with the fabricated Solder Mask openings on the mask Layers (each
/// Pad's grown by its mask expansion, none where it or the Via tenting rule tents), so
/// the 3D mask is the one the fab makes rather than the Pads' copper shapes.
pub fn flat_style() -> reda_render::BoardStyle {
    reda_render::BoardStyle {
        fab_openings: true,
        ..Default::default()
    }
}

impl Input {
    /// The input for PCB Document `document` of `project`, drawn from its 2D Scene
    /// `flat`; `None` when the Project has no such PCB.
    pub fn new(
        project: &Project,
        document: Uuid,
        flat: Arc<reda_render::Scene>,
        options: Options,
    ) -> Option<Input> {
        let pcb = project.pcb_document(document)?;
        Some(Input {
            document,
            flat,
            board: Board::of(pcb, &options),
            options,
            models: Models::default(),
            dressed: Dressed::default(),
        })
    }

    /// The Models the placed Footprints' Model Bodies place, as they are used.
    pub fn wanted_models(&self) -> BTreeSet<ModelUse> {
        (self.board.footprints.iter())
            .flat_map(|f| &f.bodies)
            .filter_map(PlacedBody::model)
            .cloned()
            .collect()
    }

    /// How many of the [`wanted_models`](Self::wanted_models) are not there yet, whole or
    /// failed.
    pub fn pending_models(&self) -> usize {
        (self.wanted_models().iter())
            .filter(|m| self.models.get(m).is_none())
            .count()
    }

    /// The input drawing `models`.
    pub fn with_models(self, models: Models) -> Input {
        Input { models, ..self }
    }
}

impl Board {
    fn of(pcb: &PcbDocument, options: &Options) -> Board {
        let stackup = pcb.stackup();
        let shown = |kind: LayerKind, side: Side| {
            pcb.layers()
                .find(kind, Some(side))
                .map(|l| l.uuid)
                .filter(|l| !options.hidden.contains(l))
        };
        let copper_thickness = |side: Side| {
            let layer = pcb.layers().find(LayerKind::Copper, Some(side));
            let entry = stackup.entries.iter().find_map(|e| match e {
                StackupEntry::Copper(c) if Some(c.layer) == layer.map(|l| l.uuid) => {
                    Some(c.thickness)
                }
                _ => None,
            });
            mm(entry.unwrap_or(reda_model::DEFAULT_COPPER))
        };
        let films = |side: Side| Films {
            copper: shown(LayerKind::Copper, side),
            mask: shown(LayerKind::SolderMask, side),
            silk: shown(LayerKind::Silkscreen, side),
            copper_thickness: copper_thickness(side),
        };
        let colours = &options.colours;
        Board {
            outline: pcb.outline().map(|o| o.vertices.clone()),
            cutouts: pcb.cutouts().map(|c| c.vertices.clone()).collect(),
            thickness: mm(stackup.thickness),
            sides: [films(Side::Top), films(Side::Bottom)],
            inner: inner_layers(pcb, mm(stackup.thickness), options),
            mask: known_colour(stackup.mask_color.as_deref()).unwrap_or(colours.mask),
            silk: known_colour(stackup.silk_color.as_deref()).unwrap_or(colours.silk),
            free_pads: pcb.free_pads().map(|p| p.uuid).collect(),
            zones: pcb.zones().map(|z| z.uuid).collect(),
            outlined: pcb
                .zone_cutouts()
                .map(|c| c.uuid)
                .chain(pcb.keepouts().map(|k| k.uuid))
                .collect(),
            footprints: pcb
                .footprints()
                .filter(|i| options.show_not_fitted || !i.not_fitted)
                .map(|instance| Placed::of_instance(pcb, instance))
                .map(|placed| match options.select_bodies {
                    true => placed.selecting_bodies(),
                    false => placed,
                })
                .collect(),
            height_areas: height_areas(pcb, options),
            part_holes: {
                let through = pcb.stackup().through_type().span();
                (pcb.vias())
                    .filter(|v| !v.span.joins(through))
                    .map(|v| PartHole {
                        via: v.uuid,
                        at: v.at,
                        radius: Nm(v.hole.0 / 2),
                        layers: pcb.span_layers(v.span),
                    })
                    .collect()
            },
        }
    }

    /// The films of `side`.
    pub fn films(&self, side: Side) -> &Films {
        match side {
            Side::Top => &self.sides[0],
            Side::Bottom => &self.sides[1],
        }
    }
}

/// The board's inner copper Layers, top to bottom, at their places in the Stackup: the
/// entries between the outer copper (blank sheets at their share) scaled to fill the
/// board solid's `thickness` mm.
fn inner_layers(pcb: &PcbDocument, thickness: f64, options: &Options) -> Vec<InnerLayer> {
    let copper = |uuid: Uuid, outer: bool| {
        pcb.layers()
            .layer(uuid)
            .is_some_and(|l| l.kind == LayerKind::Copper && l.side.is_some() == outer)
    };
    // Each entry between the outer copper, with its thickness in mm.
    let between: Vec<(Uuid, f64)> = (pcb.stackup().info().entries.iter())
        .filter(|e| !copper(e.uuid, true))
        .map(|e| (e.uuid, e.thickness / 1e6))
        .collect();
    let total: f64 = between.iter().map(|(_, t)| t).sum();
    let count = between.len().max(1) as f64;
    let mut depth = 0.0;
    let mut out = Vec::new();
    for (i, (uuid, t)) in between.iter().enumerate() {
        // With no thicknesses to go by, every entry takes an equal share.
        let (above, own) = if total > 0.0 {
            (depth / total, t / total)
        } else {
            (i as f64 / count, 1.0 / count)
        };
        depth += t;
        if copper(*uuid, false) && !options.hidden.contains(uuid) {
            out.push(InnerLayer {
                layer: *uuid,
                z: thickness * (1.0 - above - own / 2.0),
                thickness: thickness * own,
            });
        }
    }
    out
}

/// The board's Height Areas, on each side they apply on ([`PcbDocument::keepout_sides`]),
/// left out on a side whose copper Layer it applies to is hidden: its own Layer, or for
/// one on every copper Layer, that side's outer copper.
fn height_areas(pcb: &PcbDocument, options: &Options) -> Vec<HeightArea> {
    let shown = |keepout: &Keepout, side: Side| {
        let layer = keepout.layer.or_else(|| {
            pcb.layers()
                .find(LayerKind::Copper, Some(side))
                .map(|l| l.uuid)
        });
        layer.is_none_or(|l| !options.hidden.contains(&l))
    };
    pcb.keepouts()
        .filter_map(|k| Some((k, k.height_area()?)))
        .flat_map(|(k, max_height)| {
            pcb.keepout_sides(k)
                .into_iter()
                .filter(move |side| shown(k, *side))
                .map(move |side| HeightArea {
                    keepout: k.uuid,
                    side,
                    shape: k.shape.clone(),
                    max_height,
                })
        })
        .collect()
}

/// Nanometres as millimetres.
pub(crate) fn mm(nm: Nm) -> f64 {
    nm.0 as f64 / 1e6
}
