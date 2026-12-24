//! SMAA at its High preset: edge detection, blending weights and neighbourhood blending,
//! by the `smaa` crate. Its pipelines are slow to make and come with its textures, so what
//! a target used is kept, a pixel large, for the next one.

use std::sync::{Arc, Mutex, PoisonError};

use ::smaa::{SmaaMode, SmaaTarget};

use crate::memory::MemoryLimits;

use super::super::context::{GpuContext, Reservation};
use super::super::failure::{GpuFailure, Resource};

/// What the last target to be dropped used.
pub(super) type Spare = Arc<Mutex<Option<(SmaaTarget, Reservation)>>>;

/// The crate's two lookup tables: 160 × 560 of 2 bytes and 64 × 16 of 1.
const TABLES: u64 = 160 * 560 * 2 + 64 * 16;
/// A pixel's colour, edges and blending weights.
const PIXEL: u64 = 4 + 2 + 4;

/// SMAA for pictures of one size.
pub(super) struct Smaa {
    /// Always there until it is dropped.
    target: Mutex<Option<SmaaTarget>>,
    reserved: Option<Reservation>,
    context: GpuContext,
    spare: Spare,
}

impl Smaa {
    /// What it takes for a picture of `size`.
    pub fn bytes(size: (u32, u32)) -> u64 {
        TABLES + PIXEL * u64::from(size.0) * u64::from(size.1)
    }

    /// For pictures of `size` in `format`, holding `reserved`, its [`bytes`](Self::bytes).
    /// The caller catches what the GPU refuses.
    pub fn new(
        context: &GpuContext,
        limits: &MemoryLimits,
        spare: &Spare,
        format: wgpu::TextureFormat,
        size: (u32, u32),
        reserved: Reservation,
    ) -> Result<Smaa, GpuFailure> {
        let largest = 4 * u64::from(size.0) * u64::from(size.1);
        context.admit(limits, Resource::Target, largest)?;
        let (device, queue) = (&context.device, &context.queue);
        let kept = spare.lock().unwrap_or_else(PoisonError::into_inner).take();
        let target = match kept {
            Some((mut target, _)) => {
                target.resize(device, size.0, size.1);
                target
            }
            None => SmaaTarget::new(device, queue, size.0, size.1, format, SmaaMode::Smaa1X),
        };
        Ok(Smaa {
            target: Mutex::new(Some(target)),
            reserved: Some(reserved),
            context: context.clone(),
            spare: spare.clone(),
        })
    }

    /// Has `draw` draw the picture into the view it is given, then smooths it into `out`.
    pub fn draw(&self, out: &wgpu::TextureView, draw: impl FnOnce(&wgpu::TextureView)) {
        let mut target = self.target.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(target) = target.as_mut() {
            let frame = target.start_frame(&self.context.device, &self.context.queue, out);
            draw(&frame);
            frame.resolve();
        }
    }
}

impl Drop for Smaa {
    fn drop(&mut self) {
        let target = (self.target.get_mut())
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let (Some(mut target), Some(mut reserved)) = (target, self.reserved.take()) else {
            return;
        };
        let (context, limits) = (&self.context, &MemoryLimits::AUTO);
        let small = Smaa::bytes((1, 1));
        let kept = context.guarded(limits, Resource::Target, small, || {
            target.resize(&context.device, 1, 1);
            Ok(target)
        });
        // Nothing on a lost device is worth keeping.
        if let Ok(target) = kept {
            reserved.keep(small);
            let mut spare = self.spare.lock().unwrap_or_else(PoisonError::into_inner);
            *spare = Some((target, reserved));
        }
    }
}
