//! How much GPU memory the 3D views and Board Images may take:
//! the user's two limits, without a GPU.

/// Bytes in a MiB.
pub const MIB: u64 = 1 << 20;

/// The largest 3D buffer REDA makes unless the user says otherwise.
pub const AUTO_MAX_BUFFER: u64 = 256 * MIB;

/// The user's limits on 3D GPU memory, in bytes; `None` is Auto. Every 3D upload and Board
/// Image takes them, so a changed Preference applies from the next one on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryLimits {
    /// The most REDA's live 3D allocations may add up to; Auto sets no ceiling.
    pub budget: Option<u64>,
    /// The largest single 3D buffer; Auto is [`AUTO_MAX_BUFFER`].
    pub max_buffer: Option<u64>,
}

impl MemoryLimits {
    /// No limit of the user's.
    pub const AUTO: MemoryLimits = MemoryLimits {
        budget: None,
        max_buffer: None,
    };

    /// Limits given in whole MiB.
    pub fn from_mib(budget: Option<u32>, max_buffer: Option<u32>) -> MemoryLimits {
        // A u32 of MiB always fits a u64 of bytes.
        let bytes = |mib: u32| u64::from(mib) * MIB;
        MemoryLimits {
            budget: budget.map(bytes),
            max_buffer: max_buffer.map(bytes),
        }
    }

    /// The largest 3D buffer on a device that allows `device_limit` bytes in one: what the
    /// user asked for, or Auto, clamped to the device and to what a draw can address.
    pub fn effective_buffer(&self, device_limit: u64) -> u64 {
        (self.max_buffer.unwrap_or(AUTO_MAX_BUFFER))
            .min(device_limit)
            .min(i32::MAX as u64)
    }
}
