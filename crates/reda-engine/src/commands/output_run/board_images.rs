//! A run's Board images: the board
//! built in 3D once, then framed and drawn from each ticked view, `<stem>-<view>.png`
//! beside the zip. Meshing the Models is the slow part, so it is done once for all views.

use std::collections::BTreeSet;

use reda_command::{CommandError, Context};
use reda_model::{FaceView, OutputJob, RenderBackground};
use reda_render::{Quality, RenderCamera, RenderProblem, RenderProjection, Theme};

use crate::board_image::{self, Shot};

/// What the output writes for every view a job may tick, so unticking one drops its file.
pub(super) fn every_name(stem: &str) -> impl Iterator<Item = String> + '_ {
    FaceView::ALL.into_iter().map(move |face| name(stem, face))
}

fn name(stem: &str, face: FaceView) -> String {
    format!("{stem}-{}.png", face.name())
}

/// The images drawn and what they left out.
pub(super) struct Drawn {
    /// Each image as the run writes it: name, function and PNG bytes, in the order the
    /// views are ticked.
    pub files: Vec<(String, &'static str, Vec<u8>)>,
    pub problems: Vec<RenderProblem>,
}

/// Draws `job`'s Board images named from `stem`, before the run writes anything, so one the
/// GPU can't draw leaves the last run's files: `unavailable` then, with the cause
/// (`no_renderer` on a machine with no GPU or software adapter).
pub(super) fn draw(
    cx: &mut Context<'_>,
    job: &OutputJob,
    stem: &str,
) -> Result<Drawn, CommandError> {
    let options = &job.board_images;
    let show = board_image::show_set(&options.show).map_err(|e| {
        CommandError::rejected(format!(
            "Output Job \"{}\" cannot draw its board images: {}; fix it with \
             `output.job.set {{board_images: {{show}}}}`",
            job.name, e.message
        ))
    })?;
    let board = {
        let project = cx.project()?;
        let models = |hash: &str| cx.model_text(hash);
        board_image::build(
            project,
            job.pcb,
            cx.fonts(),
            &models,
            &crate::mesh_cache::mesh_cache(cx.user_dirs()),
            options.include_not_fitted,
            options.logos,
        )?
    };
    let limits = board_image::memory_limits(cx);
    // The job's own, whatever the user prefers on screen.
    let quality = Quality {
        antialiasing: options.antialiasing,
        shadows: options.shadows,
    };
    let mut files = Vec::new();
    for &face in &options.views {
        cx.check_cancelled()?;
        let shot = Shot {
            turn: board_image::turn(RenderCamera::Face(face)),
            projection: board_image::projection(RenderProjection::Orthographic),
            objects: None,
            show,
            highlight: BTreeSet::new(),
            size: options.size,
            // The job's background is the dark canvas, as `document.render`'s default.
            theme: Theme::Dark,
            transparent: options.background == RenderBackground::Transparent,
        };
        let framed = board_image::frame(&board, &shot)?;
        let png = board_image::draw(&framed, &limits, quality)?;
        files.push((name(stem, face), "board_image", png));
    }
    Ok(Drawn {
        files,
        problems: board.problems,
    })
}
