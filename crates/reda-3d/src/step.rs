//! A Model's STEP file for the rest of the app. Part 21 lives in `reda-step`, which only
//! `reda-3d` and `reda-output` use; the
//! engine reads, packs and rescales embedded Models through here.

pub use reda_step::{MeshedModel, pack, unpack};

use reda_step::MeshOptions;

/// STEP text (or a `.stpz`) read, converted to millimetres and meshed with the default
/// options, as the 3D Scene draws it. `Err` names why it is not STEP Part 21.
pub fn mesh(text: &[u8]) -> Result<MeshedModel, String> {
    let loaded = reda_step::load(text, &MeshOptions::default()).map_err(|e| e.message)?;
    Ok(loaded.meshed)
}

/// The mesh cache's key of what [`mesh`] makes of `text`: its bytes and how it is meshed.
pub(crate) fn key(text: &[u8]) -> crate::mesh_cache::Key {
    let options = format!("{:?}", MeshOptions::default());
    crate::mesh_cache::Key::of("step", &[text, options.as_bytes()])
}

/// The STEP file `bytes` (`.step` text or `.stpz`) scaled by `factor` about its origin and
/// written back out as Part 21 text in millimetres.
pub fn scaled(bytes: &[u8], factor: f64) -> Result<Vec<u8>, String> {
    let text = unpack(bytes).map_err(|e| e.message)?;
    let mut model = reda_step::read(&text).map_err(|e| e.message)?.model;
    model.scale_to_millimetres(factor);
    Ok(reda_step::write(&model).into_bytes())
}
