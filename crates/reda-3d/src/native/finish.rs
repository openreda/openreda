//! The materials of a native package as the 3D pass shades them.

use reda_package::Real;
use reda_package::geometry::Point;
use reda_package::records::Material;
use reda_render::{Coat, Grain, Rgba, SurfaceMaterial};

use super::{NativePart, Undrawn, texture};
use reda_package::Package;
use reda_package::records::Region;

/// What of `m` the 3D pass draws nowhere yet: it bends no light.
pub(super) fn undrawn(m: &Material) -> impl Iterator<Item = Undrawn> + use<> {
    let is = |v: &Option<Real>, usual: f64| v.as_ref().is_some_and(|v| v.f64() != usual);
    let clear = |c: &Point<3>| c.f64() == [100.0; 3];
    let row = m.id;
    [
        ("transmission", is(&m.transmission, 0.0)),
        ("ior", is(&m.ior, 1.5)),
        (
            "attenuation",
            m.attenuation.as_ref().is_some_and(|c| !clear(c)),
        ),
    ]
    .into_iter()
    .filter(|(_, there)| *there)
    .map(move |(kind, _)| Undrawn { row, kind })
}

/// The kinds that say how something looks, not whether it is there: those of [`undrawn`],
/// and what a surface has no place for.
pub(super) const EFFECTS: [&str; 6] = [
    "transmission",
    "ior",
    "attenuation",
    "maps",
    "height",
    "texture",
];

impl NativePart {
    /// Finishes it in `m`, and says what of it isn't drawn on this surface.
    pub(super) fn finish(
        &mut self,
        package: &Package,
        region: &Region,
        m: &Material,
    ) -> Vec<Undrawn> {
        let chart = texture::chart(package, region, &self.mesh);
        let (texture, left) = texture::texture(package, m, chart);
        self.material = m.id;
        self.finish = shaded(m);
        // One with gaps is drawn as a see-through one is.
        if texture.as_ref().is_some_and(|t| t.thins()) {
            self.finish.base.0[3] = self.finish.base.0[3].min(254);
        }
        self.texture = texture;
        let left = left.into_iter().map(|kind| Undrawn { row: m.id, kind });
        undrawn(m).chain(left).collect()
    }
}

/// A material as the 3D pass shades it. What light passes through is drawn see-through,
/// so a clear lens doesn't hide what is under it.
pub(super) fn shaded(m: &Material) -> SurfaceMaterial {
    let byte = |linear: f64| {
        let v = (linear / 100.0).clamp(0.0, 1.0);
        let srgb = match v <= 0.003_130_8 {
            true => v * 12.92,
            false => 1.055 * v.powf(1.0 / 2.4) - 0.055,
        };
        (srgb * 255.0).round() as u8
    };
    let share = |v: &Option<Real>, default: f64| v.as_ref().map_or(default, |v| v.f64() / 100.0);
    // A clear body still shows a fifth of itself.
    let solid = 1.0 - 0.8 * share(&m.transmission, 0.0);
    let alpha = (share(&m.opacity, 1.0) * solid).clamp(0.0, 1.0);
    let [r, g, b] = m.base.f64().map(byte);
    let part = |v: f64| (v / 100.0).clamp(0.0, 1.0) as f32;
    let coat = m.coat.as_ref().map(|c| {
        let [strength, rough] = c.f64();
        Coat {
            strength: part(strength),
            roughness: part(rough),
        }
    });
    let grain = m.anisotropy.as_ref().map(|a| {
        let [strength, angle] = a.f64();
        Grain {
            strength: part(strength),
            angle: (angle / 1000.0).to_radians() as f32,
        }
    });
    let emission = (m.emission.as_ref()).map_or([0.0; 3], |e| e.f64().map(|c| (c / 100.0) as f32));
    SurfaceMaterial {
        metallic: part(m.metal.f64()),
        coat: coat.filter(|c| c.strength > 0.0),
        grain: grain.filter(|g| g.strength > 0.0),
        emission,
        ..SurfaceMaterial::dielectric(
            Rgba([r, g, b, (alpha * 255.0).round() as u8]),
            part(m.rough.f64()),
        )
    }
}
