//! Per-Project view state: `.reda/view.json` holds the layout, the open tabs, and each
//! Document's camera, Layer state and working state (grid, units, snap mode, Gridless and
//! Selection Filter), and for a board or Footprint its open Document views (each one's
//! mode, projection, 2D camera and grid) and its 3D Show set. The selection and the 3D
//! camera are not kept.
//!
//! The file is disposable. What of it cannot be read is left out without a word, and
//! without a layout the default one is used. Another version's is read the same way, so the
//! layout of a Project outlives an update of REDA. Writing it never touches a Document, so
//! viewing never makes one dirty.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reda_engine::command::Files;
use reda_engine::model::geom::Nm;
use reda_engine::model::{ObjectType, Uuid};
use reda_engine::pcb::RatsnestVisibility;
use reda_engine::preferences::{InactiveLayerMode, Units};
use serde::{Deserialize, Serialize};

use crate::canvas::Camera;
use crate::layout::Layout;
use crate::view3d::{Projection, ViewMode};
use crate::working_state::SnapMode;

/// How long the view must stay unchanged before it is saved.
pub const VIEW_SAVE_DELAY: Duration = Duration::from_secs(1);

/// The REDA version written into the file.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A choice for the same pair of copper positions in either routing direction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViaPairChoice {
    pub positions: [usize; 2],
    pub types: Vec<Uuid>,
}

/// One Document's Layer state in its view.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LayerView {
    /// Last known physical order, used to recover a removed active Layer after
    /// a script changed the board while the editor was closed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub copper_order: Vec<Uuid>,
    /// The Layers hidden, by UUID.
    pub hidden: BTreeSet<Uuid>,
    /// How Layers other than the active one are drawn; unset follows the Preference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inactive_mode: Option<InactiveLayerMode>,
    /// The Layer edited; unset is the top copper.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<Uuid>,
    /// The copper Layer edited before the current one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<Uuid>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub via_choices: Vec<ViaPairChoice>,
    /// The most recently active copper while a non-copper Layer is active.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_copper: Option<Uuid>,
    /// The board is seen from below: mirrored, with the physical Layer order reversed.
    #[serde(skip_serializing_if = "is_default")]
    pub from_bottom: bool,
    /// The kinds of object not drawn, such as `track`.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub hidden_types: BTreeSet<ObjectType>,
    /// Which Ratsnest lines show.
    #[serde(skip_serializing_if = "is_default")]
    pub ratsnest: RatsnestVisibility,
    /// Pinned Layers: still shown in single-Layer mode.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub pinned: BTreeSet<Uuid>,
    /// Per-kind display: transparency and Draft.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub kinds: BTreeMap<ObjectType, KindDisplay>,
    /// `F5`: Net colours on copper too.
    #[serde(skip_serializing_if = "is_default")]
    pub net_colors: bool,
    /// The Net label toggles.
    #[serde(skip_serializing_if = "is_default")]
    pub labels: LabelView,
    /// The Layer whose content is highlighted (`Mod`+click on a Layer chip): drawn on
    /// top at full strength while the others fade. Session only, never saved.
    #[serde(skip)]
    pub highlighted: Option<Uuid>,
}

/// How one kind of board object is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KindDisplay {
    /// 0 (opaque) to 100 percent.
    #[serde(skip_serializing_if = "is_default")]
    pub transparency: u8,
    /// Outline only.
    #[serde(skip_serializing_if = "is_default")]
    pub draft: bool,
}

/// The view-only Net label toggles, each hidden below the usual minimum on-screen size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LabelView {
    pub pad_nets: bool,
    pub via_nets: bool,
    pub via_spans: bool,
    pub repeated_net_names: bool,
}

impl Default for LabelView {
    fn default() -> LabelView {
        LabelView {
            pad_nets: true,
            via_nets: true,
            via_spans: false,
            repeated_net_names: false,
        }
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// What `view.json` keeps of one Document.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DocumentView {
    /// Zoom and pan; unset fits the Document.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera: Option<Camera>,
    pub layers: LayerView,
    /// The snap grid picked; unset is the Document type's default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grid: Option<Nm>,
    /// The picked grid's Step Y, when it differs from `grid` (a board or Footprint row).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grid_y: Option<Nm>,
    /// The units lengths show in (the board's); unset follows the Preference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub units: Option<Units>,
    /// The object snap mode; unset is the Document type's default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snap_mode: Option<SnapMode>,
    /// The grid level of snapping is off.
    #[serde(skip_serializing_if = "is_default")]
    pub gridless: bool,
    /// The Hotspot kinds turned off in the snap checklist; unset follows the Preference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hotspots_off: Option<BTreeSet<String>>,
    /// The Guide level of snapping; unset follows the Preference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snap_guides: Option<bool>,
    /// The Local Grid level of snapping; unset follows the Preference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snap_local_grids: Option<bool>,
    /// The Alignment Guide level of snapping; unset follows the Preference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snap_alignment_guides: Option<bool>,
    /// The kinds the Selection Filter turns off.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub selection_filter_off: BTreeSet<String>,
    /// A board's: the folder the last DXF was imported from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dxf_folder: Option<std::path::PathBuf>,
    /// A board's or Footprint's open Document views, by their number, each with its own
    /// state: the mode it was last in, its projection, 2D camera and grid. The 3D camera
    /// is not kept.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<SavedView>,
    /// A board's or Footprint's 3D Show set, shared by its views, as `document.render`
    /// takes it; left out at its defaults.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show: Option<reda_engine::render::RenderShow>,
}

/// One Document view as `view.json` keeps it: its own state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedView {
    pub mode: SavedMode,
    pub projection: SavedProjection,
    /// The view's 2D zoom and pan; unset fits the Document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<Camera>,
    /// The snap grid the view picked; unset is the Document type's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<Nm>,
    /// The picked grid's Step Y, when it differs from `grid`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_y: Option<Nm>,
}

/// A view's mode: `2d` or `3d`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SavedMode {
    #[default]
    #[serde(rename = "2d")]
    TwoD,
    #[serde(rename = "3d")]
    ThreeD,
}

/// A view's 3D projection: `orthographic` or `perspective`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SavedProjection {
    #[default]
    Orthographic,
    Perspective,
}

impl SavedView {
    /// What `view.json` keeps of a view in `mode` and `projection`.
    pub fn of(mode: ViewMode, projection: Projection) -> SavedView {
        SavedView {
            mode: match mode {
                ViewMode::TwoD => SavedMode::TwoD,
                ViewMode::ThreeD => SavedMode::ThreeD,
            },
            projection: match projection {
                Projection::Orthographic => SavedProjection::Orthographic,
                Projection::Perspective => SavedProjection::Perspective,
            },
            ..SavedView::default()
        }
    }

    /// This view with its 2D `camera` and the grid it `picked`.
    pub fn in_2d(self, camera: Option<Camera>, picked: Option<crate::grid::Step>) -> SavedView {
        SavedView {
            camera,
            grid: picked.map(|g| g.x),
            grid_y: picked.and_then(|g| g.y_if_not_square()),
            ..self
        }
    }

    pub fn mode(self) -> ViewMode {
        match self.mode {
            SavedMode::TwoD => ViewMode::TwoD,
            SavedMode::ThreeD => ViewMode::ThreeD,
        }
    }

    pub fn projection(self) -> Projection {
        match self.projection {
            SavedProjection::Orthographic => Projection::Orthographic,
            SavedProjection::Perspective => Projection::Perspective,
        }
    }
}

/// The contents of `view.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewFile {
    /// The REDA version that wrote the file.
    reda: String,
    pub layout: Layout,
    #[serde(default)]
    pub documents: BTreeMap<Uuid, DocumentView>,
}

impl ViewFile {
    pub fn new(layout: Layout, documents: BTreeMap<Uuid, DocumentView>) -> ViewFile {
        ViewFile {
            reda: VERSION.to_owned(),
            layout,
            documents,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = serde_json::to_vec_pretty(self).expect("view state serialises");
        bytes.push(b'\n');
        bytes
    }
}

/// `.reda/view.json` in the Project folder `folder`.
pub fn path(folder: &Path) -> PathBuf {
    folder.join(".reda").join("view.json")
}

/// The view state saved in `folder`, what `files` has yet to write included, or `None`
/// when there is none with a layout this version can use. A Document whose view it can't
/// read starts anew.
pub fn read(files: &Files, folder: &Path) -> Option<ViewFile> {
    let bytes = reda_engine::fs::read(files, &path(folder)).ok()?;
    let mut file: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let layout = serde_json::from_value(file.get_mut("layout")?.take()).ok()?;
    let documents = (file.get("documents").and_then(|d| d.as_object()))
        .into_iter()
        .flatten()
        .filter_map(|(uuid, view)| {
            let view = DocumentView::deserialize(view).ok()?;
            Some((uuid.parse().ok()?, view))
        })
        .collect();
    Some(ViewFile::new(layout, documents))
}

/// When to save: after the view has stayed unchanged for [`VIEW_SAVE_DELAY`].
#[derive(Debug, Default)]
pub struct Debounce {
    /// What was last read from the file or handed to its writer.
    written: Option<Vec<u8>>,
    /// The latest unsaved state and when it was first seen.
    pending: Option<(Vec<u8>, Instant)>,
}

impl Debounce {
    /// Takes `bytes` as what the file holds, or is about to.
    pub fn saved(&mut self, bytes: Vec<u8>) {
        self.written = Some(bytes);
        self.pending = None;
    }

    /// Notes the state at `now`; returns the bytes to write once they have settled.
    pub fn poll(&mut self, bytes: Vec<u8>, now: Instant) -> Option<Vec<u8>> {
        if self.written.as_ref() == Some(&bytes) {
            self.pending = None;
            return None;
        }
        match &self.pending {
            Some((pending, since)) if *pending == bytes => {
                (now.saturating_duration_since(*since) >= VIEW_SAVE_DELAY).then_some(bytes)
            }
            _ => {
                self.pending = Some((bytes, now));
                None
            }
        }
    }
}
