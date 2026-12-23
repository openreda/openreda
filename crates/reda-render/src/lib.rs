//! Canvas rendering.
//!
//! Each Document is turned into a GPU-free [`Scene`]: a flat list of primitives (capsules,
//! rects, rings, triangle lists and glyph runs), each tagged with its object UUID and
//! Layer. The wgpu backend, `document.render` and the PDF and SVG writers all draw from it.
//! [`Scene::to_text`] serialises a Scene for snapshot tests.

mod arc;
mod base64;
mod color;
mod command;
#[cfg(feature = "gpu")]
pub mod gpu;
mod layers;
mod outline;
mod pcb;
mod pdf;
mod polygon;
mod scene;
mod schematic;
mod shade;
mod snapshot;
mod svg;
mod text;
mod transform;
mod view;
mod viewport;

pub use color::{BoardColor, ColorKey, Palette, Rgba, SchematicColor, Theme};
pub use command::{
    BoardImage, BoardParts, CameraAngles, Derive, DocumentRender, DocumentRenderParams,
    DocumentRenderResult, FaceView, Junctions, Render3d, RenderBackground, RenderCamera,
    RenderFormat, RenderMode, RenderPoint, RenderProblem, RenderProjection, RenderShow,
    RenderTheme, RenderView, Rendered3d, RenderedCamera, ShowRow, board_scene, document_scene,
    no_renderer, register_all,
};
pub use layers::{
    Composite, DIMMED_OPACITY, InactiveLayers, LayerView, NORMAL_OPACITY, board_composites,
};
pub use pcb::{
    BoardGeometry, BoardGraphic, BoardOpening, BoardPad, BoardStyle, BoardText, NET_COLOR_ZOOM_OUT,
    NetColorPattern, NetColorStyle, NetColorZoomOut, NetLabels, RatsnestLine, ScenePart,
    SheetLabel, ZoneFillState, pcb_scene, pcb_scene_part, pcb_scene_styled,
};
pub use pdf::{Bookmark, PdfInfo, to_pdf};
pub use reda_text::{GlyphPlace, Mesh, Segment};
pub use scene::{
    Align, Child, GlyphRun, HAlign, Item, Link, Look, Primitive, Scene, SceneLayer, ScenePatch,
    SceneSource, VAlign,
};
pub use schematic::{
    NoteLink, SchematicStyle, schematic_scene, schematic_scene_styled, symbol_scene,
};
pub use shade::shade_scene;
pub use svg::{to_svg, to_svg_layers};
pub use view::View;
pub use viewport::Viewport;
