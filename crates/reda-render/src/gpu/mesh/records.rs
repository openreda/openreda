//! Data the 3D shaders look things up in: an integer texture of four words a record, which
//! every device can read from a fragment shader, where storage buffers are optional.

use crate::memory::MemoryLimits;

use super::super::context::{GpuContext, Reservation};
use super::super::failure::{FailureKind, GpuFailure, Resource};

pub(super) type Record = [u32; 4];

const RECORD_SIZE: u64 = 16;
/// The narrowest the texture gets, as a power of two: every device takes 2048 texels.
const NARROW: u32 = 11;

pub(super) const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Uint;

/// A texture of records, row after row.
pub(super) struct Records {
    pub view: wgpu::TextureView,
    _reserved: Reservation,
}

/// The width (as a power of two) and height of a texture of `records`, both at most `max`;
/// `None` when none is large enough.
pub(super) fn shape(records: usize, max: u32) -> Option<(u32, u32)> {
    if records <= 1 {
        return Some((0, 1));
    }
    (NARROW..=max.max(1 << NARROW).ilog2()).find_map(|shift| {
        let rows = records.div_ceil(1 << shift);
        (rows <= max as usize).then_some((shift, rows as u32))
    })
}

impl Records {
    /// `records` put up for `resource` within `limits`, their texture's width as a power of
    /// two written in the last word of the first. `too_many` says what there is too much of
    /// when no texture holds them all.
    pub fn new(
        context: &GpuContext,
        limits: &MemoryLimits,
        resource: Resource,
        mut records: Vec<Record>,
        too_many: &str,
    ) -> Result<Records, GpuFailure> {
        let max = context.device.limits().max_texture_dimension_2d;
        let Some((shift, rows)) = shape(records.len(), max) else {
            let size = records.len() as u64 * RECORD_SIZE;
            return Err(context.failure(
                limits,
                FailureKind::Unsupported,
                resource,
                size,
                too_many,
            ));
        };
        let width = 1u32 << shift;
        records.resize(rows as usize * width as usize, Record::default());
        records[0][3] = shift;
        let size = records.len() as u64 * RECORD_SIZE;
        let row = width * RECORD_SIZE as u32;
        let cap = context.buffer_cap(limits);
        let staging = GpuContext::staging(size, cap).max(row.into());
        let mut reserved = context.reserve(limits, resource, size + staging)?;
        let texture = context.guarded(limits, resource, size, || {
            context.admit(limits, resource, size)?;
            Ok(context.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("reda mesh records"),
                size: wgpu::Extent3d {
                    width,
                    height: rows,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            }))
        })?;
        let bytes: Vec<u8> = (records.iter().flatten())
            .flat_map(|word| word.to_le_bytes())
            .collect();
        drop(records);
        context.guarded(limits, resource, size, || {
            let mut copier = context.copier(limits, resource, cap);
            copier.texture(&texture, width, row, &bytes)?;
            copier.finish()
        })?;
        reserved.keep(size);
        Ok(Records {
            view: texture.create_view(&Default::default()),
            _reserved: reserved,
        })
    }
}
