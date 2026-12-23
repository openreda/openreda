//! Place with cursor: `tool.place_dxf` keeps the import's params and makes the Place DXF
//! Tool active; its next click on the board runs them as one `pcb.import_dxf` with `at`
//! there (the drawing's lower-left corner), while the drawing's bounds follow the cursor.

use reda_engine::command::{Command, CommandError, Context, Kind, Length, Meta, Registry};
use reda_engine::model::geom::Nm;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::placement::Placement;
use crate::shell::Shell;
use crate::tools::{ActiveTool, Tool, ToolCommand};

/// The import Place with cursor carries, in the engine's view state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PendingDxf(pub Option<Pending>);

/// A `pcb.import_dxf` waiting for its `at`.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    /// Its params, `at` left out.
    pub params: Value,
    /// The drawing's width and height as it lands.
    pub size: (Nm, Nm),
}

/// Adds `tool.place_dxf`.
pub(crate) fn register_tool(registry: &mut Registry) {
    registry.add(PlaceDxf);
}

/// The import the Place DXF Tool carries.
pub(crate) fn pending(shell: &Shell) -> Option<Pending> {
    shell.engine().view().get::<PendingDxf>()?.0.clone()
}

/// The drawing was put down: the Tool lets go of it and Select is back.
pub(crate) fn placed(shell: &mut Shell) {
    if let Some(p) = shell.engine_mut().view_mut().get_mut::<PendingDxf>() {
        p.0 = None;
    }
    let _ = shell.run("tool.activate", json!({"tool": Tool::Select}));
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceDxfParams {
    /// The `pcb.import_dxf` params, `at` left out.
    import: serde_json::Map<String, Value>,
    /// The drawing's width as it lands, for the bounds that follow the cursor.
    #[serde(default)]
    width: Option<Length>,
    /// The drawing's height as it lands.
    #[serde(default)]
    height: Option<Length>,
}

#[derive(Serialize, JsonSchema)]
pub struct PlaceDxfResult {
    tool: Tool,
}

struct PlaceDxf;

impl Command for PlaceDxf {
    const META: Meta = Meta {
        id: ToolCommand::PlaceDxf.id(),
        title: "Place DXF with Cursor",
        description: "Place with cursor for a DXF import: keeps `import`, the \
                      `pcb.import_dxf` params, and makes the Place DXF Tool active. Its \
                      next click on the board runs them as one `pcb.import_dxf` with `at` \
                      there, the drawing's lower-left corner, and Select is back; \
                      `width` and `height` size the bounds that follow the cursor.",
        category: "tool",
        icon: "library_import",
        kind: Kind::View,
    };
    type Params = PlaceDxfParams;
    type Output = PlaceDxfResult;

    fn run(&self, cx: &mut Context<'_>, p: PlaceDxfParams) -> Result<PlaceDxfResult, CommandError> {
        if !p.import.contains_key("path") {
            return Err(CommandError::invalid_params(
                "/import/path",
                "give the DXF file to place, as pcb.import_dxf takes it",
            ));
        }
        if p.import.contains_key("at") {
            return Err(CommandError::invalid_params(
                "/import/at",
                "the click gives `at`: leave it out",
            ));
        }
        let size = (
            p.width.map_or(Nm::ZERO, Length::nm),
            p.height.map_or(Nm::ZERO, Length::nm),
        );
        cx.view::<PendingDxf>()?.0 = Some(Pending {
            params: Value::Object(p.import),
            size,
        });
        cx.view::<ActiveTool>()?.0 = Tool::PlaceDxf;
        cx.view::<Placement>()?.placing = None;
        Ok(PlaceDxfResult {
            tool: Tool::PlaceDxf,
        })
    }
}
