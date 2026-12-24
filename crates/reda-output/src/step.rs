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
//! - **Bodies:** each Extruded Body as the solid of its native construction
//!   ([`reda_3d::extrusion`]), the one the 3D view draws, in its Material's colour, numbered by its place in the Footprint's `bodies`. A bottom-side
//!   Footprint's Bodies are turned over about y as the 3D view turns them
//!   ([`reda_3d::Placed`]), never mirrored.
//!
//! The tree is `<board>` holding `<board>_PCB` and one `<Designator>` per Component, which
//! holds `<model file name>` or `<Designator> body <n>`; each of
//! those names takes the name prefix (a Model's own products inside keep theirs). Coordinates are mm from the Output Origin (design zero without one), as DXF
//! export measures them, with z = 0 at the board's bottom face.
//!
//! - **Model Bodies:** each Model is read from its STEP text ([`StepInput::models`]) and
//!   written from its records, in mm and AP214 ([`AssemblyBuilder::model`]), as a product
//!   named by its file name, placed by the Body's rotation and offset, in its own colours or
//!   all in the Body's Material. A Model used by several Components is one product placed
//!   in each. A Model that parses but draws nothing is still written. One that is missing or
//!   does not parse is left out and listed in `problems` with its file.
//!   One of REDA's own Models is first written as exact STEP and checked
//!   ([`crate::model_step`]), then goes the same way.
//! - **Nothing is made up:** a Component with no Body is not in the file. It is listed in
//!   `problems` when it should have one ([`Placed::expects_body`]). Old files asked for a
//!   box in its place with `stand_ins`, which format 5 drops.

mod profile;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use reda_3d::{
    BodyShape, Colours, Fault, Placeable, Placed, Proofs, known_colour, material_colour,
    write_solid,
};
use reda_model::geom::{Millideg, Nm, Point, Vertex};
use reda_model::{
    FootprintInstance, ModelUse, NativeUse, PadKind, PcbDocument, Side, StepOptions, Uuid,
};
use reda_package::records::Material;
use reda_pcb::placed::{self, PlacedPad};
pub use reda_step::Compression as StepCompression;
use reda_step::build::{Arc2, AssemblyBuilder, Prism, ProductId, ProfileEdge, Rgba};
use reda_step::{Header, StepModel, Transform};
use schemars::JsonSchema;
use serde::Serialize;

use crate::model_step::{ModelStepInput, model_step};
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
    /// The STEP text (plain or gzip) of the Model with this hash, or the record of a native
    /// Model with it, as the Project's or a
    /// Library's `models/` holds it; `None` when there is none.
    pub models: &'a dyn Fn(&str) -> Option<Arc<[u8]>>,
    /// The finishes that a Footprint instance's Part chooses for its Model, as the 3D view
    /// shows them; `Err` says why they can't be told.
    pub finishes: &'a dyn Fn(&FootprintInstance) -> Result<Option<PartFinishes>, String>,
    /// The shapes that were proved before.
    pub proofs: &'a Proofs,
}

/// The finishes a Part chooses for its Model.
#[derive(Clone, Debug, PartialEq)]
pub struct PartFinishes {
    /// The Model they are for: the persistent UUID of its shape. Another is left as it is.
    pub shape: Uuid,
    /// By the role of a surface.
    pub by_role: BTreeMap<String, Material>,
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

/// One thing the export left out, or an option it did not follow.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct StepProblem {
    /// The Component's Designator; left out for a problem of no one Component.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub designator: Option<String>,
    /// The Body left out; left out for a Component whose Footprint has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Uuid>,
    /// The Model's file name, for a problem with a Model Body.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub message: String,
}

impl StepProblem {
    /// What a caller that asks for Stand-in Bodies is told: the option is retired.
    pub fn stand_ins_retired() -> StepProblem {
        StepProblem {
            message: "`stand_ins` is no longer supported and has no effect: a Component \
                      without a Model is listed here, and no Stand-in Body is written for it"
                .into(),
            ..StepProblem::default()
        }
    }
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
        let placed = Placed::of_instance(pcb, instance);
        let mut parts: Vec<(String, ProductId, Transform)> = Vec::new();
        let finishes = (input.finishes)(instance).unwrap_or_else(|why| {
            problems.push(StepProblem {
                designator: Some(designator.clone()),
                message: format!("its Models are without the finishes of its Part: {why}"),
                ..StepProblem::default()
            });
            None
        });
        for (i, body) in placed.bodies.iter().enumerate() {
            let extruded = match &body.shape {
                BodyShape::Extruded(extruded) => extruded,
                BodyShape::Model { model, file_name } => {
                    let name = format!("{prefix}{file_name}");
                    let colour = body.material.map(|m| Rgba(material_colour(m).0));
                    // One chosen for this Component stands in place of its Part's.
                    let choice = instance.appearance.choice(body.body);
                    let chose = choice.is_some_and(|c| c.finish.is_some());
                    let finishes = finishes.as_ref().filter(|_| !chose);
                    match models.product(&mut b, (model, finishes), colour, &name, input) {
                        Ok(product) => parts.push((name, product, body.local)),
                        Err(why) => problems.push(StepProblem {
                            designator: Some(designator.clone()),
                            body: Some(body.body),
                            file: Some(file_name.clone()),
                            message: format!("{file_name} is left out: {why}"),
                        }),
                    }
                    continue;
                }
            };
            // Its construction is checked before its product is added, so a Body left out
            // leaves nothing behind.
            match reda_3d::extrusion(extruded) {
                Ok(package) => {
                    let name = format!("{prefix}{designator} body {}", i + 1);
                    let product = b.product(&name);
                    let solid = reda_package::extrusion::id(extruded.uuid, "solid");
                    let written = write_solid(&mut b, product, &package, solid)
                        .expect("an outline that was checked");
                    b.colour(written.solid, Rgba(body.colour(None).0));
                    parts.push((name, product, body.local));
                }
                Err(why) => problems.push(StepProblem {
                    designator: Some(designator.clone()),
                    body: Some(body.body),
                    file: None,
                    message: format!("body {} is left out: {why}", i + 1),
                }),
            }
        }
        if placed.bodies.is_empty() && placed.expects_body {
            problems.push(StepProblem {
                designator: Some(designator.clone()),
                message: format!("it is left out: {}", Fault::NoBody),
                ..StepProblem::default()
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
        let mut at = placed.frame;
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

/// A Model as it is used, and the finishes of its Part that it is in, written out.
type Finished = (ModelUse, String);

/// The Models read so far, by hash, and the products made of them, so each Model is read
/// once for each set of finishes and written once for each Material and name it is used with.
#[derive(Default)]
struct Models {
    read: HashMap<Finished, Result<StepModel, String>>,
    products: HashMap<(Finished, Option<Rgba>, String), ProductId>,
}

impl Models {
    /// The product of `what`, named `name`, all in `colour` or in its own colours, some of
    /// which its Part may choose, or why it is left out.
    fn product(
        &mut self,
        b: &mut AssemblyBuilder,
        (what, finishes): (&ModelUse, Option<&PartFinishes>),
        colour: Option<Rgba>,
        name: &str,
        input: &StepInput<'_>,
    ) -> Result<ProductId, String> {
        // In one colour they don't show, and only a native Model has roles to finish.
        let finishes = finishes.filter(|_| colour.is_none() && what.native.is_some());
        let said = finishes.map(|f| format!("{f:?}")).unwrap_or_default();
        let key: Finished = (what.clone(), said);
        let model = self.read.entry(key.clone()).or_insert_with(|| {
            let text = match &what.native {
                Some(native) => native_step(&what.model, native, finishes, input)?.into(),
                None => (input.models)(&what.model).ok_or_else(|| Fault::NotFound.to_string())?,
            };
            reda_step::read(&text)
                .map(|read| read.model)
                .map_err(|e| Fault::Unreadable(e.to_string()).to_string())
        });
        let model = model.as_ref().map_err(Clone::clone)?;
        let key = (key, colour, name.to_owned());
        Ok(*self
            .products
            .entry(key)
            .or_insert_with(|| b.model(model, name, colour)))
    }
}

/// One of REDA's own Models as exact STEP text, checked against the Model it was made from
/// ([`model_step`]), or why it is left out.
fn native_step(
    pin: &str,
    chosen: &NativeUse,
    finishes: Option<&PartFinishes>,
    input: &StepInput<'_>,
) -> Result<Vec<u8>, String> {
    let placed = Placeable::load(pin, chosen, input.models, input.proofs)
        .map_err(|fault| fault.to_string())?;
    let finishes = finishes.filter(|f| f.shape == placed.package.manifest.id);
    let step = model_step(&ModelStepInput {
        package: &placed.package,
        configuration: placed.configuration(),
        variant: placed.variant(),
        finishes: finishes.map(|f| &f.by_role),
        name: pin,
        version: input.version,
        compression: StepCompression::Plain,
    })?;
    Ok(step.bytes)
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

/// A region swept from `bottom` to `top`.
fn prism(region: &Region, bottom: f64, top: f64) -> Prism {
    let edges = |segs: &[Seg]| {
        segs.iter()
            .map(|s| ProfileEdge {
                from: s.a,
                arc: s.arc.map(|a| Arc2 {
                    centre: a.c,
                    radius: None,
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
