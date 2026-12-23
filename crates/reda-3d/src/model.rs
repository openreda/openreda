//! Embedded Models as the 3D Scene draws them: a
//! Model's triangles in its own coordinates, one mesh per colour it carries, built once
//! per Model and shared by every Model Body that places it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use reda_model::{Body, Material, ModelHash, NamedMaterial};
use reda_render::Rgba;
use reda_step::{Circle, Hotspot, MeshedModel};

use crate::colour::material_colour;
use crate::scene::{FaceHotspots, Mesh};

/// The colour a Model Body is drawn in where its Model names none and the Body has no
/// Material: grey plastic.
pub const MODEL_COLOUR: Material = Material::Named(NamedMaterial::GreyPlastic);

/// One Model, meshed: everything it draws in its own coordinates (mm), grouped by colour.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Model {
    /// One mesh per colour, in the order the Model first uses each; `None` for the faces
    /// that carry no colour. Each mesh carries its faces' Hotspots ([`Mesh::hotspots`]).
    pub meshes: Vec<(Option<Rgba>, Arc<Mesh>)>,
}

impl Model {
    /// A meshed Model, its assembly flattened into its own coordinates.
    pub fn of(meshed: &MeshedModel) -> Model {
        let mut groups: Vec<(Option<Rgba>, Mesh, FaceHotspots)> = Vec::new();
        let mut group_of: HashMap<Option<[u8; 4]>, usize> = HashMap::new();
        for instance in meshed.instances() {
            let t = instance.transform;
            for solid in &instance.part.solids {
                let m = &solid.mesh;
                for face in &m.faces {
                    let colour = face.colour.map(rgba);
                    let at = *group_of.entry(colour.map(|c| c.0)).or_insert_with(|| {
                        groups.push((colour, Mesh::default(), FaceHotspots::default()));
                        groups.len() - 1
                    });
                    let (_, out, hotspots) = &mut groups[at];
                    let at_face = hotspots.faces.len() as u32;
                    hotspots.faces.push(
                        (face.hotspots.iter())
                            .map(|h| Hotspot {
                                point: t.apply(h.point),
                                kind: h.kind,
                            })
                            .collect(),
                    );
                    hotspots.planes.push(face.plane.map(|n| t.apply_vector(n)));
                    hotspots.circles.push(
                        (face.circles.iter())
                            .map(|c| Circle {
                                centre: t.apply(c.centre),
                                axis: t.apply_vector(c.axis),
                                radius: c.radius,
                            })
                            .collect(),
                    );
                    let mut index: HashMap<u32, u32> = HashMap::new();
                    for triangle in &m.triangles[face.triangles.clone()] {
                        let [a, b, c] = triangle.map(|v| {
                            *index.entry(v).or_insert_with(|| {
                                let i = v as usize;
                                out.vertex(t.apply(m.positions[i]), t.apply_vector(m.normals[i]))
                            })
                        });
                        out.triangle(a, b, c);
                        hotspots.triangle_face.push(at_face);
                    }
                }
            }
        }
        Model {
            meshes: groups
                .into_iter()
                .filter(|(_, m, _)| !m.is_empty())
                .map(|(c, mut m, hotspots)| {
                    // A face with no exact geometry offers the triangles' vertices instead.
                    let exact = |i: usize| {
                        !hotspots.faces[i].is_empty()
                            || hotspots.planes[i].is_some()
                            || !hotspots.circles[i].is_empty()
                    };
                    if (0..hotspots.faces.len()).any(exact) {
                        m.hotspots = Some(Arc::new(hotspots));
                    }
                    (c, Arc::new(m))
                })
                .collect(),
        }
    }

    /// A Model from its STEP file's bytes (`.step` text or `.stpz`), read, converted to
    /// millimetres and meshed with the default options. `Err` when it is not STEP.
    pub fn from_step(bytes: &[u8]) -> Result<Model, String> {
        Ok(Model::of(&crate::step::mesh(bytes)?))
    }

    /// Whether it draws nothing, so a Footprint with only such Models shows its Stand-in
    /// Body.
    pub fn draws_nothing(&self) -> bool {
        self.meshes.is_empty()
    }

    /// The colour of its mesh `colour` on a Body with Material `material`: the Material
    /// overrides every colour; else the Model's own, or [`MODEL_COLOUR`] where it has none.
    pub fn colour(colour: Option<Rgba>, material: Option<Material>) -> Rgba {
        match (material, colour) {
            (Some(material), _) => material_colour(material),
            (None, Some(colour)) => colour,
            (None, None) => material_colour(MODEL_COLOUR),
        }
    }
}

fn rgba(c: reda_step::Colour) -> Rgba {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgba([byte(c.red), byte(c.green), byte(c.blue), byte(c.alpha)])
}

/// The embedded Models a build draws, by hash. A Model Body whose Model is not here draws
/// nothing, as one whose Model draws nothing. Two sets are equal when they hold the same
/// Models by identity, so comparing inputs stays cheap.
#[derive(Clone, Debug, Default)]
pub struct Models(pub BTreeMap<ModelHash, Arc<Model>>);

impl Models {
    pub fn get(&self, hash: &str) -> Option<&Arc<Model>> {
        self.0.get(hash)
    }

    pub fn insert(&mut self, hash: impl Into<ModelHash>, model: Arc<Model>) {
        self.0.insert(hash.into(), model);
    }
}

impl PartialEq for Models {
    fn eq(&self, other: &Models) -> bool {
        self.0.len() == other.0.len()
            && self
                .0
                .iter()
                .zip(&other.0)
                .all(|((a, m), (b, n))| a == b && Arc::ptr_eq(m, n))
    }
}

/// The Models every Body of `bodies` places, each once.
pub(crate) fn wanted<'a>(bodies: impl Iterator<Item = &'a Body>) -> BTreeSet<ModelHash> {
    bodies.filter_map(Body::model).cloned().collect()
}
