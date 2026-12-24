//! The Footprint editor's 3D view. What
//! it draws is worked out by [`reda_engine::scene3d::footprint_input`], where every other
//! 3D Scene's input is; this is the job that runs it on the worker's thread.

use reda_3d::Models;
use reda_engine::command::Fonts;
use reda_engine::model::Footprint;
use reda_engine::scene3d::footprint_input;

use super::models::ModelLoad;

/// The job that makes `footprint`'s 3D input on the worker's thread, with text in
/// `fonts` and the Models its Model Bodies place meshed from `models`
/// ([`super::models::ModelCache::prepare`] with [`super::models::wanted`] of its Bodies).
pub fn footprint_job(
    footprint: Footprint,
    fonts: Fonts,
    options: reda_3d::Options,
    models: ModelLoad,
) -> impl FnOnce(&mut reda_3d::Early<'_>) -> Option<reda_3d::Input> + Send + 'static {
    move |early| {
        let input = |models: Models| footprint_input(&footprint, &fonts, options.clone(), models);
        let wanted: Vec<_> = (super::models::wanted(&footprint.bodies).into_iter()).collect();
        let models = models.load(&wanted, &mut |models| {
            input(models.clone()).is_none_or(&mut *early)
        })?;
        input(models)
    }
}
