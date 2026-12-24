//! What varies the materials of a native package over a surface, as the 3D pass takes it:
//! its recipes, height images and
//! maps. What can't be drawn on a surface is named by the field of the material, and the
//! material keeps its plain values there.

use std::sync::Arc;

use reda_package::geometry::{CadSurface, Point, Shape};
use reda_package::recipe::{Node, Recipe, Space};
use reda_package::records::{self, Material, Region, Scope};
use reda_package::{Package, Real};
use reda_render::{
    Art, Channel, Chart, Field, FieldOutputs, FieldStep, Map, Picture, Print, Profile, ProfileMode,
    Round, Texture, Wrap,
};

use crate::scene::Mesh;

/// Where pictures lie on `mesh`, the drawn part of `region`: on flat faces, round a plain
/// cylinder, or as the one flat piece of a partition says. `None` on any other shape, which
/// only takes recipes in its own coordinates.
pub(super) fn chart(package: &Package, region: &Region, mesh: &Mesh) -> Option<Chart> {
    let shape = package.solid(region.solid)?;
    if let (Scope::Partition { pieces }, Shape::Brep(b)) = (&region.scope, shape) {
        let [piece] = &pieces[..] else {
            return None;
        };
        let mut faces = b.shells.iter().flat_map(|s| &s.1);
        let face = faces.find(|f| f.id == piece.face)?;
        let CadSurface::Plane(basis) = &face.surface else {
            return None;
        };
        let (from, x, y) = (basis.0.f64(), basis.1.f64(), basis.2.f64());
        let across = |axis: [f64; 3]| {
            let shift: f64 = (0..3).map(|i| axis[i] * from[i]).sum();
            [axis[0] * 1e6, axis[1] * 1e6, axis[2] * 1e6, -shift]
        };
        let (u, v) = (across(x), across(y));
        let [a, b, c, d, e, f] = piece.chart.f64();
        let row = |a: f64, b: f64, c: f64| {
            std::array::from_fn(|i| (a * u[i] + b * v[i] + if i == 3 { c } else { 0.0 }) as f32)
        };
        return Some(Chart::Rows([row(a, b, c), row(d, e, f)]));
    }
    if let Shape::Cylinder(c) = shape {
        return Some(Chart::Around((c.radius as f64 / 1e6) as f32));
    }
    let flat = |t: &[u32]| {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| mesh.normals[i as usize]);
        a == b && b == c
    };
    mesh.indices
        .chunks_exact(3)
        .all(flat)
        .then_some(Chart::Faces)
}

/// The chart of a line of text or a mark: along its baseline and up from it, in nm. Round a
/// wall it goes along the surface.
pub(super) fn print_chart(print: &Print) -> Option<Chart> {
    let letter = print.lettering()?.height() as f32;
    if let Art::Round(_, round) = &print.art {
        let round = Round {
            rows: round.rows.map(|row| row.map(|v| v * letter)),
            ..*round
        };
        return Some(Chart::Round(print.rows, round));
    }
    let [along, up, _] = print.rows;
    Some(Chart::Rows([along, up].map(|row| row.map(|v| v * letter))))
}

/// The texture of `m` on a surface with this `chart`, and the fields of `m` it leaves out.
pub(super) fn texture(
    package: &Package,
    m: &Material,
    chart: Option<Chart>,
) -> (Option<Texture>, Vec<&'static str>) {
    let mut left = Vec::new();
    let mut maps = Vec::new();
    for (name, map) in &m.maps {
        match chart.and_then(|_| self::map(package, m, name, map)) {
            Some(map) => maps.push(map),
            None if left.is_empty() => left.push("maps"),
            None => {}
        }
    }
    if let Some(height) = &m.height {
        let picture = || {
            let bytes = package.picture(&height.resource)?;
            Picture::heights(bytes, height.low, height.high).ok()
        };
        match chart.and_then(|_| picture()) {
            Some(picture) => maps.push(Map {
                channel: Channel::Height,
                picture: Arc::new(picture),
                wrap: wrap(&height.wrap),
                nearest: false,
                part: 0,
                rows: rows(&height.transform),
            }),
            None => left.push("height"),
        }
    }
    let field = m.texture.as_ref().and_then(|t| {
        let recipe = package.recipe(&t.resource)?;
        let charted = recipe.space == Space::Surface;
        (!charted || chart.is_some()).then(|| field(&recipe))?
    });
    if m.texture.is_some() && field.is_none() {
        left.push("texture");
    }
    let texture = (field.is_some() || !maps.is_empty()).then(|| Texture {
        field: field.map(Arc::new),
        maps,
        chart: chart.unwrap_or(Chart::Faces),
    });
    (texture, left)
}

/// A recipe as the shader evaluates it; `None` for one that needs too many values at once.
pub(super) fn field(recipe: &Recipe) -> Option<Field> {
    let steps: Vec<FieldStep> = (recipe.nodes.iter())
        .map(|node| match *node {
            Node::Constant { value } => FieldStep::Constant(value),
            Node::Axis { axis } => FieldStep::Axis(axis),
            Node::Add { a, b } => FieldStep::Add([a, b]),
            Node::Multiply { a, b } => FieldStep::Multiply([a, b]),
            Node::Mix { a, b, mask } => FieldStep::Mix([a, b, mask]),
            Node::Gradient { a, low, high } => FieldStep::Gradient { of: a, low, high },
            Node::Noise { xyz, spacing, seed } => FieldStep::Noise {
                at: xyz,
                spacing,
                seed,
            },
        })
        .collect();
    let outputs = FieldOutputs {
        base: recipe.outputs.base,
        rough: recipe.outputs.rough,
        metal: recipe.outputs.metal,
        cover: recipe.outputs.mask,
        height: recipe.outputs.height,
    };
    let charted = recipe.space == Space::Surface;
    Field::new(charted, recipe.origin, recipe.axes, &steps, &outputs)
}

/// One of the pictures of `m`; `None` for what the 3D pass doesn't vary, and for one that
/// can't be read.
fn map(package: &Package, m: &Material, name: &str, map: &records::Map) -> Option<Map> {
    let bytes = package.picture(&map.resource)?;
    let channel = match name {
        "base" => Channel::Base,
        "emission" => Channel::Emission,
        "rough" => Channel::Rough,
        "metal" => Channel::Metal,
        "opacity" | "mask" => Channel::Cover,
        "coat" => Channel::Coat,
        "anisotropy" => Channel::Grain,
        "normal" => Channel::Normal,
        _ => return None,
    };
    let picture = match channel {
        Channel::Normal => {
            let scale = m.normal_scale.as_ref().map_or(1.0, Real::f64);
            Picture::normals(bytes, scale as f32)
        }
        _ => Picture::values(bytes, map.space == "srgb"),
    };
    Some(Map {
        channel,
        picture: Arc::new(picture.ok()?),
        wrap: wrap(&map.wrap),
        nearest: map.filter == "nearest",
        part: match map.channel.as_str() {
            "g" => 1,
            "b" => 2,
            "a" => 3,
            _ => 0,
        },
        rows: rows(&map.transform),
    })
}

fn wrap(name: &str) -> Wrap {
    match name {
        "clamp" => Wrap::Clamp,
        "mirror" => Wrap::Mirror,
        _ => Wrap::Repeat,
    }
}

fn rows(transform: &Point<6>) -> [[f32; 3]; 2] {
    let [a, b, c, d, e, f] = transform.f64().map(|v| v as f32);
    [[a, b, c], [d, e, f]]
}

/// A paint profile as the 3D pass draws it.
pub(super) fn profile(p: &records::Profile) -> Profile {
    Profile {
        mode: match p.mode {
            records::ProfileMode::Conformal => ProfileMode::Conformal,
            records::ProfileMode::Levelling => ProfileMode::Levelling,
            records::ProfileMode::Recessed => ProfileMode::Recessed,
        },
        thickness: p.thickness as f32,
        edge: p.edge as f32,
        smoothing: p.smoothing as f32 / 100.0,
    }
}
