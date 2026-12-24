//! The records rays are traced through ([`SceneTree`]) on the GPU.

use crate::memory::MemoryLimits;
use crate::tree::{Caster, SceneTree};

use super::super::context::GpuContext;
use super::super::failure::{GpuFailure, Resource};
use super::records::Records;

pub(super) use super::records::FORMAT;

/// A texture of the scene's trees.
pub(super) struct Trace(Records);

impl Trace {
    /// The records of `casters`, uploaded within `limits`.
    pub fn new(
        context: &GpuContext,
        limits: &MemoryLimits,
        casters: &[Caster],
    ) -> Result<Trace, GpuFailure> {
        let why = "the board has too many triangles to trace shadows through";
        let records = SceneTree::records(casters);
        Records::new(context, limits, Resource::Shadows, records, why).map(Trace)
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.0.view
    }
}
