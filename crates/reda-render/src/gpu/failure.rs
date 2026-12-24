//! Why the 3D pass could not draw:
//! the cause, what was asked for and the limits in force, as the 3D view and the Commands
//! report it. Nothing is drawn in part or at a lower quality instead.

use std::fmt;

use serde_json::{Value, json};

use crate::memory::MIB;

/// What the GPU was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    /// The board's meshes, materials and placed copies.
    Geometry,
    /// What shadows are traced through.
    Shadows,
    /// The textures a frame is drawn into.
    Target,
    /// The buffer an image is read back through.
    Readback,
    /// Drawing the frame.
    Frame,
}

impl Resource {
    pub fn name(self) -> &'static str {
        match self {
            Resource::Geometry => "board geometry",
            Resource::Shadows => "shadow data",
            Resource::Target => "image",
            Resource::Readback => "image transfer",
            Resource::Frame => "frame",
        }
    }
}

/// What went wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    /// The 3D memory budget does not allow it.
    Budget,
    /// The driver refused the memory.
    Allocation,
    /// The device cannot do it at any size: too large an image, too small a buffer limit.
    Unsupported,
    /// The meshes are broken.
    Geometry,
    /// The device is gone: reset, removed or crashed.
    DeviceLost,
}

impl FailureKind {
    /// The `details.cause` a Command gives.
    pub fn cause(self) -> &'static str {
        match self {
            FailureKind::Budget => "gpu_budget",
            FailureKind::Allocation => "gpu_allocation",
            FailureKind::Unsupported => "gpu_unsupported",
            FailureKind::Geometry => "gpu_geometry",
            FailureKind::DeviceLost => "gpu_device_lost",
        }
    }
}

/// A 3D upload, frame or read-back that failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuFailure {
    pub kind: FailureKind,
    pub resource: Resource,
    /// The bytes asked for; for [`FailureKind::Budget`], the whole peak, what is in use
    /// included. 0 when size was not the matter.
    pub required: u64,
    /// The 3D memory budget in force, in bytes; `None` for no ceiling.
    pub budget: Option<u64>,
    /// The largest 3D buffer allowed, in bytes.
    pub max_buffer: u64,
    /// The driver's or REDA's own words, when there are any.
    pub reason: String,
}

/// `bytes` in whole MiB, rounded up, so what is asked for never reads as 0.
fn mib_up(bytes: u64) -> u64 {
    bytes.div_ceil(MIB)
}

impl GpuFailure {
    /// What was asked for, in whole MiB rounded up.
    pub fn required_mib(&self) -> u64 {
        mib_up(self.required)
    }

    /// The budget in whole MiB.
    pub fn budget_mib(&self) -> Option<u64> {
        self.budget.map(|b| b / MIB)
    }

    /// The largest buffer allowed in whole MiB, rounded up.
    pub fn max_buffer_mib(&self) -> u64 {
        mib_up(self.max_buffer)
    }

    /// The `details` of the Command error that reports it.
    pub fn details(&self) -> Value {
        json!({
            "cause": self.kind.cause(),
            "resource": self.resource.name(),
            "required_mib": self.required_mib(),
            "budget_mib": self.budget_mib(),
            "max_buffer_mib": self.max_buffer_mib(),
        })
    }
}

impl fmt::Display for GpuFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what = self.resource.name();
        match self.kind {
            FailureKind::Budget => write!(
                f,
                "the {what} needs {} MiB of 3D GPU memory in all, but the 3D memory budget \
                 allows {} MiB; raise pcb.view3d.memory_budget or close other 3D views",
                self.required_mib(),
                self.budget_mib().unwrap_or(0),
            ),
            FailureKind::Allocation => {
                write!(
                    f,
                    "the GPU driver refused {} MiB for the {what}, in buffers of up to {} MiB",
                    self.required_mib(),
                    self.max_buffer_mib(),
                )?;
                if !self.reason.is_empty() {
                    write!(f, " ({})", self.reason)?;
                }
                Ok(())
            }
            FailureKind::Unsupported => {
                write!(f, "the GPU cannot make the {what}: {}", self.reason)
            }
            FailureKind::Geometry => {
                write!(f, "the 3D geometry is broken: {}", self.reason)
            }
            FailureKind::DeviceLost => {
                write!(f, "the GPU device was lost")?;
                if !self.reason.is_empty() {
                    write!(f, " ({})", self.reason)?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for GpuFailure {}
