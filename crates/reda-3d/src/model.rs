//! Embedded Models as the 3D Scene draws them: a
//! Model's triangles in its own coordinates, one mesh per colour it carries, built once
//! per Model and shared by every Model Body that places it.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use reda_model::{Material, ModelBox, ModelUse, NamedMaterial, NativeUse, Uuid};
use reda_package::records::{Configuration, Variant};
use reda_package::{Lost, Package, PackageFiles};
use reda_render::Rgba;
use reda_step::{Circle, Hotspot, MeshedModel, Transform};

use crate::colour::material_colour;
use crate::mesh_cache::{Made, MeshCache, Part};
use crate::missing::Fault;
use crate::native::NativeModel;
use crate::proofs::{How, Proofs};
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
    /// One of REDA's own Models, in the configuration and finish it is used in; `meshes` is empty
    /// then. `None` for STEP.
    pub native: Option<NativeModel>,
    /// The package `native` was made from, for what a Part puts on it.
    pub package: Option<Arc<Package>>,
    /// What of it can't be drawn; `None` for a Model drawn whole.
    pub fault: Option<Fault>,
}

impl Model {
    /// A meshed Model, its assembly flattened into its own coordinates.
    pub fn of(meshed: &MeshedModel) -> Model {
        Model::of_made(by_colour(meshed))
    }

    /// A Model of STEP from its meshes by colour.
    fn of_made(made: Made) -> Model {
        let fault = match (made.meshes.is_empty(), made.undrawn) {
            (true, _) => Some(Fault::DrawsNothing),
            (false, Some((first, count))) => Some(Fault::Partly {
                first,
                count: count as usize,
            }),
            (false, None) => None,
        };
        let meshes = made
            .meshes
            .into_iter()
            .filter_map(|(part, mesh)| match part {
                Part::Colour(colour) => Some((colour, mesh)),
                Part::Region(_) => None,
            });
        Model {
            meshes: meshes.collect(),
            native: None,
            package: None,
            fault,
        }
    }

    /// `native` as a Body places it.
    pub fn of_native(native: NativeModel) -> Model {
        Model {
            meshes: Vec::new(),
            fault: native.fault(),
            native: Some(native),
            package: None,
        }
    }

    /// A Model that can't be drawn at all, and why.
    pub fn failed(fault: Fault) -> Model {
        Model {
            fault: Some(fault),
            ..Model::default()
        }
    }

    /// `model` as it is used, its bytes found by `bytes`, which gives the STEP text or the
    /// native Model's record with a hash: always a Model, which says what is wrong with it
    /// ([`Model::fault`]). Its meshes come from `cache` where it has them.
    pub fn load(
        cache: &MeshCache,
        model: &ModelUse,
        bytes: &dyn Fn(&str) -> Option<Arc<[u8]>>,
    ) -> Model {
        if let Some(native) = &model.native {
            return match Placeable::load(&model.model, native, bytes, cache.proofs()) {
                Ok(placeable) => {
                    let model = Model::of_native(placeable.model(cache));
                    let package = Some(Arc::new(placeable.package));
                    Model { package, ..model }
                }
                Err(fault) => Model::failed(fault),
            };
        }
        match bytes(&model.model).map(|text| Model::cached(cache, &text)) {
            Some(Ok(model)) => model,
            Some(Err(why)) => Model::failed(Fault::Unreadable(why)),
            None => Model::failed(Fault::NotFound),
        }
    }

    /// Everything it draws, in its own coordinates (mm).
    pub fn points(&self) -> impl Iterator<Item = [f64; 3]> + '_ {
        let step = (self.meshes.iter()).map(|(_, mesh)| (&**mesh, Transform::IDENTITY));
        let native = self.native.iter().flat_map(|n| &n.parts);
        step.chain(native.map(|p| (&*p.mesh, p.transform)))
            .flat_map(|(mesh, at)| (mesh.positions.iter()).map(move |p| at.apply(p.map(f64::from))))
    }

    /// A Model from its STEP file's bytes (`.step` text or `.stpz`), read, converted to
    /// millimetres and meshed with the default options. `Err` when it is not STEP.
    pub fn from_step(bytes: &[u8]) -> Result<Model, String> {
        Ok(Model::of(&crate::step::mesh(bytes)?))
    }

    /// [`from_step`](Self::from_step) with the meshes `cache` has, and keeping there those it
    /// hasn't.
    pub fn cached(cache: &MeshCache, bytes: &[u8]) -> Result<Model, String> {
        let mut refused = None;
        let made = cache.get(&crate::step::key(bytes), || {
            match crate::step::mesh(bytes) {
                Ok(meshed) => Some(by_colour(&meshed)),
                Err(why) => {
                    refused = Some(why);
                    None
                }
            }
        });
        match made {
            Some(made) => Ok(Model::of_made(made)),
            None => Err(refused.unwrap_or_default()),
        }
    }

    /// Whether it draws nothing.
    pub fn draws_nothing(&self) -> bool {
        self.meshes.is_empty() && self.native.as_ref().is_none_or(|n| n.parts.is_empty())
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

/// A meshed STEP Model flattened into its own coordinates: a mesh per colour, and what of it
/// can't be drawn.
fn by_colour(meshed: &MeshedModel) -> Made {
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
    let meshes: Vec<_> = groups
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
            (Part::Colour(c), Arc::new(m))
        })
        .collect();
    Made {
        meshes,
        undrawn: (meshed.warnings.first()).map(|w| (w.clone(), meshed.warnings.len() as u32)),
    }
}

fn rgba(c: reda_step::Colour) -> Rgba {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgba([byte(c.red), byte(c.green), byte(c.blue), byte(c.alpha)])
}

/// A native Model a Body places, read and checked: the one way the 3D view, a Board Image,
/// its measures and the STEP export come to it.
#[derive(Clone, Debug)]
pub struct Placeable {
    pub package: Package,
    pub configuration: Uuid,
    pub finish: Option<Uuid>,
}

impl Placeable {
    /// The package pinned by `pin` in the configuration and finish `chosen`, its records found by
    /// `record`. A shape that `proofs` have isn't proved again.
    pub fn load(
        pin: &str,
        chosen: &NativeUse,
        record: &dyn Fn(&str) -> Option<Arc<[u8]>>,
        proofs: &Proofs,
    ) -> Result<Placeable, Fault> {
        let finish = chosen.finish.as_ref();
        let gone = |what: &str| {
            let why = format!("the {what} chosen for it is not in it any more; choose another");
            Fault::Refused(why)
        };
        if finish.is_some_and(|v| v.record == NativeUse::GONE) {
            return Err(gone("finish"));
        }
        let variants: Vec<(String, String)> = (finish.into_iter())
            .map(|v| (v.id.to_string(), v.record.to_string()))
            .collect();
        let files =
            PackageFiles::of_records(pin, &variants, record).map_err(|lost| match lost {
                Lost::Missing(digest) if digest == pin => Fault::NotFound,
                lost => Fault::Refused(lost.to_string()),
            })?;
        let read = proofs.read(files, How::Known, false);
        let refusal = read.issues.iter().find(|i| i.refuses());
        let refusal = refusal.map(ToString::to_string);
        let package = (read.package)
            .ok_or_else(|| Fault::Refused(refusal.unwrap_or_else(|| "it is damaged".into())))?;
        (package.configuration(Some(chosen.configuration))).map_err(|_| gone("configuration"))?;
        (package.variant(finish.map(|v| v.id))).map_err(|_| gone("finish"))?;
        Ok(Placeable {
            package,
            configuration: chosen.configuration,
            finish: finish.map(|v| v.id),
        })
    }

    pub fn configuration(&self) -> &Configuration {
        &self.package.configurations[&self.configuration]
    }

    pub fn variant(&self) -> Option<&Variant> {
        self.package.variants.get(&self.finish?)
    }

    /// It as it is drawn, with the meshes `cache` has.
    pub fn model(&self, cache: &MeshCache) -> NativeModel {
        NativeModel::cached(cache, &self.package, self.configuration(), self.variant())
    }

    /// The exact box around it, in mm; `None` when a solid of it isn't proven.
    pub fn bounds(&self) -> Option<ModelBox> {
        self.package.bounds(self.configuration()).ok().map(boxed)
    }

    /// The same, as large as the part's drawing allows where the Model records that.
    pub fn largest_bounds(&self) -> Option<ModelBox> {
        let b = self.package.largest_bounds(self.configuration());
        b.ok().map(boxed)
    }
}

/// `b`, given in nm, in mm.
fn boxed(b: reda_package::Bounds) -> ModelBox {
    let mm = |v: [i64; 3]| v.map(|n| n as f64 / 1e6);
    ModelBox {
        min: mm(b.min),
        max: mm(b.max),
    }
}

/// The embedded Models a build draws, by what they are used as. One that is known to be missing is here as a
/// [`Model::failed`]; a Model Body whose Model is not here draws nothing and is taken as
/// still to be loaded. Two sets are equal when they hold the same
/// Models by identity, so comparing inputs stays cheap.
#[derive(Clone, Debug, Default)]
pub struct Models(pub BTreeMap<ModelUse, Arc<Model>>);

impl Models {
    pub fn get(&self, model: &ModelUse) -> Option<&Arc<Model>> {
        self.0.get(model)
    }

    pub fn insert(&mut self, what: impl Into<ModelUse>, model: Arc<Model>) {
        self.0.insert(what.into(), model);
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
