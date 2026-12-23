//! STEP export for MCAD: the board as one exact solid and
//! each exported Component's Bodies, as an AP214 assembly written by `reda-step`.
//!
//! - **The board:** the Board Outline swept through the Stackup's thickness, less its Board
//!   Cutouts and holes, as planes and cylinders ([`profile`]). The top and bottom faces are
//!   the solder mask's colour, the edge and cut-out walls the substrate's, plated hole walls
//!   the finish's.
//! - **Holes:** every Pad and Free Pad hole; through Vias only with `via_holes`; round holes
//!   under `skip_holes_under` left uncut (slots always cut); blind and buried Vias never.
//! - **Components:** every Footprint on the board, Mechanical ones included; Not Fitted
//!   ones with `include_not_fitted`; only the selected ones for `selection_only`.
//! - **Bodies:** each Extruded Body as an exact prism (a cylinder for a Circle outline) in
//!   its Material's colour, numbered by its place in the Footprint's `bodies`. A Component
//!   with no Body gets its Stand-in Body in neutral grey when `stand_ins` is on. A bottom-side
//!   Footprint's Bodies are turned over about y as the 3D view turns them
//!   ([`reda_3d::stand_in::placement`]), never mirrored.
//!
//! The tree is `<board>` holding `<board>_PCB` and one `<Designator>` per Component, which
//! holds `<model file name>`, `<Designator> body <n>` or `<Designator> stand-in`; each of
//! those names takes the name prefix (a Model's own products inside keep theirs). Coordinates are mm from the Output Origin (design zero without one), as DXF
//! export measures them, with z = 0 at the board's bottom face.
//!
//! - **Model Bodies:** each Model is read from its STEP text ([`StepInput::models`]) and
//!   written from its records, in mm and AP214 ([`AssemblyBuilder::model`]), as a product
//!   named by its file name, placed by the Body's rotation and offset, in its own colours or
//!   all in the Body's Material. A Model used by several Components is one product placed
//!   in each. A Model that parses but draws nothing is still written. One that is missing or
//!   does not parse is left out and listed in `problems` with its file; a Component left
//!   with no Body gets its Stand-in Body.

mod profile;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use reda_3d::{Colours, Placed, known_colour, material_colour, stand_in};
use reda_model::geom::{Millideg, Nm, Point, Vertex};
use reda_model::{
    Body, BodyOutline, ExtrudedBody, ModelBody, ModelHash, PadKind, PcbDocument, Side, StepOptions,
    Uuid,
};
use reda_pcb::placed::{self, PlacedPad};
pub use reda_step::Compression as StepCompression;
use reda_step::build::{Arc2, AssemblyBuilder, Prism, ProductId, ProfileEdge, Rgba};
use reda_step::{Header, StepModel, Transform};
use schemars::JsonSchema;
use serde::Serialize;

use profile::{Region, Seg, Wall};

/// What a STEP export is made from besides the board and its options.
#[derive(Clone, Copy)]
pub struct StepInput<'a> {
    /// The PCB Document's name: the top assembly's.
    pub name: &'a str,
    /// The REDA version, for the header's originating system.
    pub version: &'a str,
    /// Only these Footprint instances (or the Footprints of these Components) are
    /// exported; every one when `None`.
    pub selection: Option<&'a BTreeSet<Uuid>>,
    /// The STEP text (plain or gzip) of the Model with this hash, as the Project's or a
    /// Library's `models/` holds it; `None` when there is none.
    pub models: &'a dyn Fn(&str) -> Option<Arc<[u8]>>,
}

impl std::fmt::Debug for StepInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StepInput")
            .field("name", &self.name)
            .field("version", &self.version)
            .field("selection", &self.selection)
            .finish_non_exhaustive()
    }
}

/// A written STEP export: the model, ready for [`StepExport::encode`], and what it left
/// out.
#[derive(Clone, Debug)]
pub struct StepExport {
    pub model: StepModel,
    /// The Designators of the Components written, in the order written.
    pub components: Vec<String>,
    pub problems: Vec<StepProblem>,
}

impl StepExport {
    /// The file's bytes: Part 21 text, gzipped for `.stpz` ([`StepCompression::for_path`]).
    pub fn encode(&self, compression: StepCompression) -> Vec<u8> {
        reda_step::encode(&self.model, compression)
    }
}

/// One thing the export left out or swapped for a Stand-in Body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct StepProblem {
    /// The Component's Designator.
    pub designator: String,
    /// The Model's file name, for a problem with a Model Body.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub message: String,
}

/// Why there is no export at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepRefusal {
    /// The board has no Board Outline.
    NoOutline,
    /// The Board Outline is open or crosses itself.
    OpenOutline(String),
    /// The outline, Cutouts and holes do not make a solid.
    Board(String),
}

impl std::fmt::Display for StepRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StepRefusal::NoOutline => {
                f.write_str("the board has no Board Outline to make its solid from; draw one first")
            }
            StepRefusal::OpenOutline(why) => write!(
                f,
                "the Board Outline is not one closed shape ({why}); close it first"
            ),
            StepRefusal::Board(why) => write!(f, "the board solid can't be made: {why}"),
        }
    }
}

/// Neutral grey, opaque: a Stand-in Body in STEP.
pub const STAND_IN_COLOUR: [u8; 4] = {
    let [r, g, b, _] = reda_3d::STAND_IN.0;
    [r, g, b, 0xff]
};

/// The STEP export of `pcb` with `options`.
pub fn step_export(
    pcb: &PcbDocument,
    options: &StepOptions,
    input: &StepInput<'_>,
) -> Result<StepExport, StepRefusal> {
    let outline = pcb.outline().ok_or(StepRefusal::NoOutline)?;
    reda_model::geom::check_contour(&outline.vertices)
        .map_err(|e| StepRefusal::OpenOutline(e.to_string()))?;
    let origin = crate::dxf_origin(pcb);
    let to = To { origin };
    let thickness = mm(pcb.stackup().thickness);
    let prefix = options.prefix();

    let add = vec![to.contour(&outline.vertices, Wall::Substrate)];
    let mut cut: Vec<Vec<Seg>> = pcb
        .cutouts()
        .map(|c| to.contour(&c.vertices, Wall::Substrate))
        .collect();
    cut.extend(holes(pcb, options, &to));
    let regions = profile::regions(&add, &cut).map_err(StepRefusal::Board)?;
    if regions.is_empty() {
        return Err(StepRefusal::Board("nothing of the board is left".into()));
    }

    let version = format!("REDA {}", input.version);
    let mut b = AssemblyBuilder::new(Header {
        name: input.name.to_owned(),
        originating_system: version,
        ..Header::default()
    });
    let top = b.product(&format!("{prefix}{}", input.name));
    let board = b.product(&format!("{prefix}{}_PCB", input.name));
    b.place(
        top,
        board,
        &format!("{prefix}{}_PCB", input.name),
        &Transform::IDENTITY,
    );
    let colours = Colours::default();
    let mask = Rgba(
        known_colour(pcb.stackup().mask_color.as_deref())
            .unwrap_or(colours.mask)
            .0,
    );
    let (core, finish) = (Rgba(colours.core.0), Rgba(colours.finish.0));
    for region in &regions {
        let prism = prism(region, 0.0, thickness);
        let faces = b
            .prism(board, &prism)
            .map_err(|e| StepRefusal::Board(e.to_string()))?;
        b.colour(faces.top, mask);
        b.colour(faces.bottom, mask);
        let walls = std::iter::once((&region.outer, &faces.outer))
            .chain(region.holes.iter().zip(&faces.holes));
        for (segs, faces) in walls {
            for (seg, &face) in segs.iter().zip(faces) {
                b.colour(
                    face,
                    match seg.wall {
                        Wall::Substrate => core,
                        Wall::Plated => finish,
                    },
                );
            }
        }
    }

    let mut components = Vec::new();
    let mut problems = Vec::new();
    let mut models = Models::default();
    for instance in pcb.footprints() {
        if instance.not_fitted && !options.include_not_fitted {
            continue;
        }
        if let Some(selection) = input.selection {
            let component = instance.component.as_ref().map(|c| c.uuid);
            if !selection.contains(&instance.uuid)
                && !component.is_some_and(|c| selection.contains(&c))
            {
                continue;
            }
        }
        let Some(footprint) = pcb.footprint_copy(instance.footprint).map(|c| &c.footprint) else {
            continue;
        };
        let designator = if instance.designator.is_empty() {
            footprint.name.clone()
        } else {
            instance.designator.clone()
        };
        let placed = Placed {
            instance: instance.uuid,
            at: instance.at,
            rotation: instance.rotation,
            side: instance.side,
            body_box: footprint.body_box(),
            height: footprint.height,
            bodies: footprint.bodies.clone(),
        };
        let mut parts: Vec<(String, ProductId, Transform)> = Vec::new();
        let mut left_out: Vec<(&str, String)> = Vec::new();
        for (i, body) in footprint.bodies.iter().enumerate() {
            let extruded = match body {
                Body::Extruded(extruded) => extruded,
                Body::Model(body) => {
                    let name = format!("{prefix}{}", body.file_name);
                    match models.product(&mut b, body, &name, input) {
                        Ok(product) => {
                            let at = Transform {
                                rotation: body.rotation_matrix(),
                                translation: body.translation(),
                            };
                            parts.push((name, product, at));
                        }
                        Err(why) => left_out.push((&body.file_name, why)),
                    }
                    continue;
                }
            };
            // Checked before its product is added, so a Body left out leaves nothing behind.
            match extruded_prism(extruded).and_then(|p| p.check().map(|()| p).map_err(|e| e.0)) {
                Ok(p) => {
                    let name = format!("{prefix}{designator} body {}", i + 1);
                    let product = b.product(&name);
                    let faces = b.prism(product, &p).expect("checked");
                    b.colour(faces.solid, Rgba(material_colour(extruded.material).0));
                    parts.push((name, product, Transform::IDENTITY));
                }
                Err(why) => problems.push(StepProblem {
                    designator: designator.clone(),
                    file: None,
                    message: format!("body {} is left out: {why}", i + 1),
                }),
            }
        }
        let stand_in = parts.is_empty() && options.stand_ins;
        if stand_in {
            match placed.body_box {
                Some(body) => {
                    let name = format!("{prefix}{designator} stand-in");
                    let h = stand_in::height(placed.height);
                    let (x0, y0, x1, y1) = (
                        mm(body.min.x),
                        mm(body.min.y),
                        mm(body.max.x),
                        mm(body.max.y),
                    );
                    let rect = profile::contour([
                        Seg::line([x0, y0], [x1, y0], Wall::Substrate),
                        Seg::line([x1, y0], [x1, y1], Wall::Substrate),
                        Seg::line([x1, y1], [x0, y1], Wall::Substrate),
                        Seg::line([x0, y1], [x0, y0], Wall::Substrate),
                    ]);
                    let built = profile::regions(&[rect], &[])
                        .ok()
                        .and_then(|r| r.into_iter().next())
                        .map(|r| prism(&r, 0.0, h))
                        .filter(|p| p.check().is_ok());
                    match built {
                        Some(p) => {
                            let product = b.product(&name);
                            let faces = b.prism(product, &p).expect("checked");
                            b.colour(faces.solid, Rgba(STAND_IN_COLOUR));
                            parts.push((name, product, Transform::IDENTITY));
                        }
                        None => problems.push(StepProblem {
                            designator: designator.clone(),
                            file: None,
                            message: "its body box has no area, so it has no Stand-in Body".into(),
                        }),
                    }
                }
                None => problems.push(StepProblem {
                    designator: designator.clone(),
                    file: None,
                    message: "it has no body box, so it has no Stand-in Body".into(),
                }),
            }
        }
        let stood_in = stand_in && !parts.is_empty();
        for (file, why) in left_out {
            let instead = if stood_in {
                format!(", so {designator} has its Stand-in Body")
            } else {
                String::new()
            };
            problems.push(StepProblem {
                designator: designator.clone(),
                file: Some(file.to_owned()),
                message: format!("{file} is left out: {why}{instead}"),
            });
        }
        if parts.is_empty() {
            continue;
        }
        let name = format!("{prefix}{designator}");
        let assembly = b.product(&name);
        for (part_name, part, at) in &parts {
            b.place(assembly, *part, part_name, at);
        }
        let mut at = stand_in::placement(&placed, thickness);
        at.translation[0] -= mm(origin.x);
        at.translation[1] -= mm(origin.y);
        b.place(top, assembly, &name, &at);
        components.push(designator);
    }
    Ok(StepExport {
        model: b.finish(),
        components,
        problems,
    })
}

/// The Models read so far, by hash, and the products made of them, so each Model is read
/// once and written once for each Material and name it is used with.
#[derive(Default)]
struct Models {
    read: HashMap<ModelHash, Result<StepModel, String>>,
    products: HashMap<(ModelHash, Option<Rgba>, String), ProductId>,
}

impl Models {
    /// The product of Model Body `body`, named `name`, or why its Model is left out.
    fn product(
        &mut self,
        b: &mut AssemblyBuilder,
        body: &ModelBody,
        name: &str,
        input: &StepInput<'_>,
    ) -> Result<ProductId, String> {
        let model = self.read.entry(body.model.clone()).or_insert_with(|| {
            let text = (input.models)(&body.model)
                .ok_or_else(|| "its Model is not in the Project or a Library".to_owned())?;
            reda_step::read(&text)
                .map(|read| read.model)
                .map_err(|e| format!("it can't be read as STEP ({e})"))
        });
        let model = model.as_ref().map_err(Clone::clone)?;
        let colour = body.material.map(|m| Rgba(material_colour(m).0));
        let key = (body.model.clone(), colour, name.to_owned());
        Ok(*self
            .products
            .entry(key)
            .or_insert_with(|| b.model(model, name, colour)))
    }
}

/// Board nanometres to mm from the export's origin.
struct To {
    origin: Point,
}

impl To {
    fn p(&self, p: Point) -> profile::P {
        [mm(p.x - self.origin.x), mm(p.y - self.origin.y)]
    }

    /// A closed contour of lines and arcs.
    fn contour(&self, vertices: &[Vertex], wall: Wall) -> Vec<Seg> {
        let n = vertices.len();
        profile::contour((0..n).filter_map(|i| {
            let (v, w) = (vertices[i], vertices[(i + 1) % n]);
            let (from, to) = (Point::new(v.x, v.y), Point::new(w.x, w.y));
            if v.sweep == Millideg::ZERO {
                return Some(Seg::line(self.p(from), self.p(to), wall));
            }
            if v.sweep.0.abs() >= Millideg::TURN.0 || from == to {
                return None;
            }
            let c = arc_centre(self.p(from), self.p(to), v.sweep);
            Some(Seg::arc(self.p(from), self.p(to), c, v.sweep.0 > 0, wall))
        }))
    }

    /// A round hole or a slot whose centre line runs from `a` to `b`.
    fn hole(&self, a: Point, b: Point, radius: f64, wall: Wall) -> Vec<Seg> {
        let (pa, pb) = (self.p(a), self.p(b));
        if a == b {
            return profile::circle(pa, radius, wall);
        }
        let (dx, dy) = (pb[0] - pa[0], pb[1] - pa[1]);
        let l = dx.hypot(dy);
        let n = [-dy / l * radius, dx / l * radius];
        let (a0, a1) = ([pa[0] - n[0], pa[1] - n[1]], [pa[0] + n[0], pa[1] + n[1]]);
        let (b0, b1) = ([pb[0] - n[0], pb[1] - n[1]], [pb[0] + n[0], pb[1] + n[1]]);
        profile::contour([
            Seg::line(a0, b0, wall),
            Seg::arc(b0, b1, pb, true, wall),
            Seg::line(b1, a1, wall),
            Seg::arc(a1, a0, pa, true, wall),
        ])
    }
}

/// The holes cut through the board: Pad and Free Pad holes, and through Vias when asked.
fn holes(pcb: &PcbDocument, options: &StepOptions, to: &To) -> Vec<Vec<Seg>> {
    let skip = |diameter: Nm, round: bool| {
        round
            && options
                .skip_holes_under
                .is_some_and(|under| diameter < under)
    };
    let mut out = Vec::new();
    if options.via_holes {
        for via in pcb.vias() {
            let through = via.span.reaches(pcb, Side::Top) && via.span.reaches(pcb, Side::Bottom);
            if through && via.hole.0 > 0 && !skip(via.hole, true) {
                out.push(profile::circle(
                    to.p(via.at),
                    mm(via.hole) / 2.0,
                    Wall::Plated,
                ));
            }
        }
    }
    let mut pad = |pad: &PlacedPad| {
        let (Some(hole), Some((a, b))) = (pad.hole, pad.hole_ends()) else {
            return;
        };
        let diameter = hole.diameter();
        if diameter.0 <= 0 || skip(diameter, a == b) {
            return;
        }
        let wall = match pad.kind {
            PadKind::NonPlated => Wall::Substrate,
            _ => Wall::Plated,
        };
        out.push(to.hole(a, b, mm(diameter) / 2.0, wall));
    };
    for instance in pcb.footprints() {
        for placed in placed::placed_pads(pcb, instance) {
            pad(&placed);
        }
    }
    for free in pcb.free_pads() {
        pad(&placed::placed_free_pad(free));
    }
    out
}

/// An Extruded Body's prism in its Footprint's frame.
fn extruded_prism(body: &ExtrudedBody) -> Result<Prism, String> {
    let contour = match &body.outline {
        BodyOutline::Polygon { points } => {
            let n = points.len();
            let p = |i: usize| [mm(points[i % n].x), mm(points[i % n].y)];
            profile::contour((0..n).map(|i| Seg::line(p(i), p(i + 1), Wall::Substrate)))
        }
        BodyOutline::Circle { center, radius } => {
            profile::circle([mm(center.x), mm(center.y)], mm(*radius), Wall::Substrate)
        }
    };
    let regions = profile::regions(&[contour], &[])?;
    let mut regions = regions.into_iter();
    match (regions.next(), regions.next()) {
        (Some(region), None) => Ok(prism(&region, mm(body.bottom), mm(body.top))),
        (None, _) => Err("its outline has no area".into()),
        (Some(_), Some(_)) => Err("its outline falls apart into separate pieces".into()),
    }
}

/// A region swept from `bottom` to `top`.
fn prism(region: &Region, bottom: f64, top: f64) -> Prism {
    let edges = |segs: &[Seg]| {
        segs.iter()
            .map(|s| ProfileEdge {
                from: s.a,
                arc: s.arc.map(|a| Arc2 {
                    centre: a.c,
                    ccw: a.ccw,
                }),
            })
            .collect()
    };
    Prism {
        outer: edges(&region.outer),
        holes: region.holes.iter().map(|h| edges(h)).collect(),
        bottom,
        top,
    }
}

/// The centre of the arc from `from` to `to` sweeping `sweep` (non-zero, under a full
/// turn).
fn arc_centre(from: profile::P, to: profile::P, sweep: Millideg) -> profile::P {
    let half = (sweep.0 as f64 / 1000.0).to_radians() / 2.0;
    let k = half.cos() / half.sin();
    [
        (from[0] + to[0]) / 2.0 - k * (to[1] - from[1]) / 2.0,
        (from[1] + to[1]) / 2.0 + k * (to[0] - from[0]) / 2.0,
    ]
}

fn mm(nm: Nm) -> f64 {
    nm.0 as f64 / 1e6
}
