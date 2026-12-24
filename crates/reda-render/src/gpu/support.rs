//! Which quality levels a device can draw ([`Support`]), read from what its adapter says of
//! the textures each needs.

use reda_model::{Antialiasing, Shadows};
use wgpu::{Features, TextureFormat, TextureFormatFeatureFlags, TextureUsages};

use crate::quality::{Level, Support};

use super::mesh::DEPTH_FORMAT;
use super::mesh::post::SUM_FORMAT;

/// The features to ask of a device of `adapter` for every quality level it has: without
/// them wgpu allows 4 coverage samples a pixel and no other count.
pub fn wanted_features(adapter: &wgpu::Adapter) -> Features {
    adapter.features() & Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES
}

impl Support {
    /// What the 3D pass can draw on `device`, one of `adapter`.
    pub(super) fn of(adapter: &wgpu::Adapter, device: &wgpu::Device) -> Support {
        // As wgpu itself decides what the device may do with a format.
        let own = (device.features()).contains(Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
            || !(adapter.get_downlevel_capabilities().flags)
                .contains(wgpu::DownlevelFlags::WEBGPU_TEXTURE_FORMAT_SUPPORT);
        let features = |format: TextureFormat| match own {
            true => adapter.get_texture_format_features(format),
            false => format.guaranteed_format_features(device.features()),
        };
        let takes = |format, usages| features(format).allowed_usages.contains(usages);
        let samples = |format, count| features(format).flags.sample_count_supported(count);
        // A window's pictures are in one of these, an image's in the first.
        let pictures = [TextureFormat::Rgba8Unorm, TextureFormat::Bgra8Unorm]
            .into_iter()
            .filter(|f| takes(*f, TextureUsages::RENDER_ATTACHMENT));
        let sums = takes(
            SUM_FORMAT,
            TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
        ) && (features(SUM_FORMAT).flags).contains(TextureFormatFeatureFlags::BLENDABLE);
        let traces = takes(
            TextureFormat::Rgba32Uint,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        );
        let maps = takes(
            DEPTH_FORMAT,
            TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
        );
        let mut support = Support::default();
        for shadows in Shadows::ALL {
            if shadows.rays() > 0 && !traces {
                let why = "the GPU can't read integer textures, which shadows are traced through";
                support = support.without(Level::Shadows(shadows), why);
            }
            if shadows.mapped() && !maps {
                let why = "the GPU can't read a depth texture it has drawn";
                support = support.without(Level::Shadows(shadows), why);
            }
        }
        for antialiasing in Antialiasing::ALL {
            let count = antialiasing.coverage();
            if !(samples(DEPTH_FORMAT, count) && pictures.clone().all(|f| samples(f, count))) {
                let why = format!("the GPU can't draw {count} coverage samples a pixel");
                support = support.without(Level::Antialiasing(antialiasing), why);
            }
            if antialiasing.passes() > 1 && !sums {
                let why = "the GPU can't add pictures up in half floats";
                support = support.without(Level::Antialiasing(antialiasing), why);
            }
            if antialiasing.temporal() && !maps {
                let why = "the GPU can't read a depth texture it has drawn";
                support = support.without(Level::Antialiasing(antialiasing), why);
            }
        }
        support
    }
}
