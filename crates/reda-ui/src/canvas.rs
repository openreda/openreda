//! The Document canvas: REDA's wgpu renderer (`reda_render::gpu`) inside an `egui_wgpu`
//! paint callback.
//!
//! - [`Camera`]: the view transform and the input that moves it (wheel zoom at the cursor,
//!   right/middle-drag pan).
//! - [`CanvasResources`]: the GPU side, kept in egui-wgpu's callback resources. Each canvas
//!   renders into its own 4× MSAA offscreen target, re-recorded only when the Scene,
//!   theme, view, size or grid changed, and copied into the window every frame.
//! - [`canvas`]: the widget that ties them together for a Document tab.

pub mod alignment;
pub mod auto_pan;
mod camera;
mod gpu;
mod guides;
pub mod interact;
mod local_grids;
pub mod markers;
mod widget;

pub use camera::{Camera, CanvasInput, grid_pitch, grid_pitch_xy, pixel_size};
pub use gpu::{
    BoardFrame, BoardGpu, BoardStatus, BoardView, CanvasFrame, CanvasGpu, CanvasResources,
    LiveHandle, PaletteHandle, PatchFrom, SceneHandle, SelectionHandle, ShadeHandle, paint,
    paint_board,
};
pub use guides::guides_of;
pub(crate) use markers::MARKER_RADIUS;
pub use widget::{
    CanvasInputs, Cutter, Overlay, RubberBand, SEGMENT_HANDLE, canvas, canvas_id, canvas_input,
    canvas_paint,
};
