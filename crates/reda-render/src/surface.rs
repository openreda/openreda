//! What a 3D surface is made of,
//! without a GPU: the
//! material of each surface region of a mesh, as the 3D pass shades it.

use crate::color::Rgba;

/// The metallic-roughness material of one surface region, with what may lie on it or come
/// from it: a clear coat, a grain and light of its own.
///
/// The finish is stated, never worked out from the colour: gold-coloured paint is a
/// [dielectric](SurfaceMaterial::dielectric), and a see-through one says nothing of a lens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceMaterial {
    /// Its colour, sRGB with straight alpha: what a metal reflects, what anything else
    /// scatters. Below 255 alpha it is see-through.
    pub base: Rgba,
    /// 0 for a dielectric to 1 for a metal.
    pub metallic: f32,
    /// 0 for a mirror to 1 for chalk.
    pub roughness: f32,
    /// A clear lacquer over it; `None` for bare.
    pub coat: Option<Coat>,
    /// How a brushed surface stretches what it reflects; `None` for one alike every way.
    pub grain: Option<Grain>,
    /// The light it gives off itself: linear sRGB, 1 as bright as a white surface in full
    /// light, and more than that for a lamp.
    pub emission: [f32; 3],
    /// Drawn in `base` as it is, whatever the light.
    pub unlit: bool,
}

/// A clear coat of refractive index 1.5.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coat {
    /// 0 for none to 1 for a whole one.
    pub strength: f32,
    /// 0 for a gloss to 1 for a matt lacquer.
    pub roughness: f32,
}

/// The direction highlights are stretched in, across the grain of a brushed metal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grain {
    /// 0 for none to 1 for stretched as far as a chalky surface spreads them.
    pub strength: f32,
    /// The way they are stretched, in radians counter-clockwise from the surface's own
    /// horizontal: the way round a wall, or x on a flat end (see `tangent_of` in
    /// `gpu/mesh.wgsl`).
    pub angle: f32,
}

/// The roughness of a surface whose finish nothing states.
pub const UNKNOWN_ROUGHNESS: f32 = 0.7;

impl SurfaceMaterial {
    /// A surface of colour `base` whose finish is not known: a matte dielectric.
    pub const fn matte(base: Rgba) -> SurfaceMaterial {
        SurfaceMaterial::dielectric(base, UNKNOWN_ROUGHNESS)
    }

    /// Plastic, ceramic, glass or paint.
    pub const fn dielectric(base: Rgba, roughness: f32) -> SurfaceMaterial {
        SurfaceMaterial {
            base,
            metallic: 0.0,
            roughness,
            coat: None,
            grain: None,
            emission: [0.0; 3],
            unlit: false,
        }
    }

    /// Bare metal.
    pub const fn metal(base: Rgba, roughness: f32) -> SurfaceMaterial {
        SurfaceMaterial {
            metallic: 1.0,
            ..SurfaceMaterial::dielectric(base, roughness)
        }
    }

    /// A flat colour the light does not change.
    pub const fn unlit(base: Rgba) -> SurfaceMaterial {
        SurfaceMaterial {
            unlit: true,
            ..SurfaceMaterial::matte(base)
        }
    }

    /// The same finish in another colour.
    pub fn recoloured(self, base: Rgba) -> SurfaceMaterial {
        SurfaceMaterial { base, ..self }
    }

    /// The same surface giving off `share` of its own light.
    pub fn glowing(self, share: f32) -> SurfaceMaterial {
        SurfaceMaterial {
            emission: self.emission.map(|c| c * share),
            ..self
        }
    }

    pub fn is_translucent(&self) -> bool {
        self.base.0[3] < 255
    }
}
