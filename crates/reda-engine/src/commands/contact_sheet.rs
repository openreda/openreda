//! `library.contact_sheet`: every distinct look of a family's Parts in one picture, for a
//! person to check. It draws what
//! [`crate::resolve::looks`] gives, which is what `library.resolve` checks.

use std::collections::BTreeMap;
use std::path::PathBuf;

use reda_3d::camera::{Projection, Turn};
use reda_3d::{MeshCache, NativeModel, Show, Tile, sheet};
use reda_command::{Command, CommandError, Context, Kind, Meta, Need, Permission, Registry};
use reda_model::{FaceView, Uuid};
use reda_package::Package;
use reda_render::{Quality, Theme};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::inspection::numbered;
use super::library::library_folder;
use super::model_package::accepted;
use crate::board_image::{self, Board3d, Shot};
use crate::fs::write_atomic;
use crate::resolve::{Of, PartLook, Problem, Tools, looks};

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(ContactSheet);
}

pub struct ContactSheet;

/// The most tiles beside each other, and the pixels a tile may be wide.
const COLUMNS: std::ops::RangeInclusive<u32> = 1..=12;
const TILE: std::ops::RangeInclusive<u32> = 64..=1024;
/// The longest side of a picture in pixels, as `document.render` has it.
const LONGEST: u32 = 8192;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetParams {
    /// A registered Library. Give this or `path`.
    #[serde(default)]
    pub library: Option<Uuid>,
    /// The folder of a Library, registered or not.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// Folders to find the Libraries in that `dependencies.json` pins, besides the
    /// registered ones.
    #[serde(default)]
    pub dependencies: Vec<PathBuf>,
    /// The family to draw.
    pub family: Uuid,
    /// The `.png` file to write. Pages after the first get `-2`, `-3` and so on before the
    /// extension.
    pub file: PathBuf,
    /// How many tiles are beside each other, 1 to 12; a page has as many rows.
    #[serde(default = "columns")]
    #[schemars(range(min = 1, max = 12))]
    pub columns: u32,
    /// How wide a tile is in pixels, 64 to 1024. Less when a page would be over 8192 pixels.
    #[serde(default = "tile")]
    #[schemars(range(min = 64, max = 1024))]
    pub tile: u32,
}

fn columns() -> u32 {
    6
}

fn tile() -> u32 {
    400
}

/// The pictures written, and what is on them.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SheetDrawn {
    pub files: Vec<PathBuf>,
    /// One for each distinct look, in the order they are drawn: row by row, page by page.
    pub tiles: Vec<SheetTile>,
    /// What can't be read or drawn, with its file.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<Problem>,
}

/// Parts that look the same: one shape, in the same finishes, with the same print.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SheetTile {
    /// Which of `files` it is on, from 0.
    pub page: usize,
    /// The family's name for the size.
    pub size: String,
    pub shape: Uuid,
    /// What is printed, by the role of its place.
    pub print: Vec<SheetPrint>,
    /// The Parts it stands for, by MPN.
    pub parts: Vec<String>,
    /// What keeps these Parts from being ready. A text that can't be printed isn't drawn.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub why: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
pub struct SheetPrint {
    pub role: String,
    /// The text, or the colours of its bands in reading order.
    pub text: String,
}

/// What makes two Parts look the same.
type Same = (Uuid, Vec<(String, Uuid)>, Vec<SheetPrint>, Vec<String>);

/// The Parts of each distinct look, those of one shape together, each in the order its first
/// Part is in.
fn distinct(parts: Vec<PartLook>) -> Vec<(PartLook, SheetTile)> {
    let mut shapes: Vec<Uuid> = Vec::new();
    let mut seen: BTreeMap<Same, usize> = BTreeMap::new();
    let mut out: Vec<(PartLook, SheetTile)> = Vec::new();
    for part in parts {
        let texts = part.texts.iter().map(|t| (&t.role, t.text.clone()));
        let bands = part.bands.iter().map(|b| (&b.role, b.colours.join(" ")));
        let print: Vec<SheetPrint> = (texts.chain(bands))
            .map(|(role, text)| SheetPrint {
                role: role.clone(),
                text,
            })
            .collect();
        let finishes = part.finishes.iter().map(|(role, m)| (role.clone(), m.id));
        let same = (
            part.shape,
            finishes.collect(),
            print.clone(),
            part.why.clone(),
        );
        if let Some(i) = seen.get(&same) {
            out[*i].1.parts.push(part.name);
            continue;
        }
        seen.insert(same, out.len());
        if !shapes.contains(&part.shape) {
            shapes.push(part.shape);
        }
        let tile = SheetTile {
            page: 0,
            size: part.size.clone(),
            shape: part.shape,
            print,
            parts: vec![part.name.clone()],
            why: part.why.clone(),
        };
        out.push((part, tile));
    }
    out.sort_by_key(|(part, _)| shapes.iter().position(|s| *s == part.shape));
    out
}

/// The Model of `part` in its finishes with its print, from the shapes `read` so far, in the
/// meshes `meshes` has.
fn model(
    meshes: &MeshCache,
    part: &PartLook,
    read: &mut BTreeMap<Uuid, Result<(Package, NativeModel), String>>,
) -> Result<NativeModel, String> {
    let shape = read.entry(part.shape).or_insert_with(|| {
        let package = accepted(&part.folder, meshes.proofs()).map_err(|e| e.message)?;
        let configuration = package.configuration(None).map_err(|e| e.message)?;
        let model = NativeModel::cached(meshes, &package, configuration, None);
        Ok((package, model))
    });
    let (package, model) = shape.as_ref().map_err(Clone::clone)?;
    Ok(model.dressed(package, &part.finishes, &part.texts, &part.bands))
}

/// What is written under a tile: its first Part and how many more, then its size or what is
/// wrong.
fn lines(tile: &SheetTile) -> Vec<String> {
    let more = match tile.parts.len() {
        1 => String::new(),
        n => format!(" +{}", n - 1),
    };
    let below = tile.why.first().unwrap_or(&tile.size);
    vec![format!("{}{more}", tile.parts[0]), below.clone()]
}

impl Command for ContactSheet {
    const META: Meta = Meta {
        id: "library.contact_sheet",
        title: "Draw Contact Sheet",
        description: "Draws every distinct look of a family's Parts from above, as PNG \
                      pictures for a person to check: each shape with each print and finish \
                      its Parts have, as their files are now. The checks, the texts and the \
                      font are those of `library.resolve`; a Part that isn't ready is there \
                      with the reason in red. Returns what is on each tile and the Parts it \
                      stands for. Accepts and changes nothing in the Library.",
        category: "library",
        icon: "library_add",
        kind: Kind::File,
    };
    type Params = SheetParams;
    type Output = SheetDrawn;

    fn paths(&self) -> &'static [&'static str] {
        &["file", "path", "dependencies"]
    }

    fn needs(&self, params: &serde_json::Value) -> Vec<Need> {
        let mut needs = vec![Need::own(Permission::Read)];
        needs.extend(Need::writes(params, &["file"]));
        needs.extend(Need::reads(params, &["path"]));
        needs.extend(Need::reads_each(params, "dependencies"));
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: SheetParams) -> Result<SheetDrawn, CommandError> {
        if !COLUMNS.contains(&p.columns) {
            return Err(CommandError::invalid_params(
                "/columns",
                "it is not 1 to 12",
            ));
        }
        if !TILE.contains(&p.tile) {
            return Err(CommandError::invalid_params(
                "/tile",
                "it is not 64 to 1024",
            ));
        }
        if p.file
            .extension()
            .is_none_or(|e| !e.eq_ignore_ascii_case("png"))
        {
            return Err(CommandError::invalid_params(
                "/file",
                "it is not a .png file",
            ));
        }
        let (root, registered) = library_folder(cx.session()?, p.library, p.path, p.dependencies)?;
        let tools = Tools::of(cx);
        let found = looks(&root, &registered, Of::Family(p.family), &tools);
        let (parts, mut problems) = found.map_err(|why| tools.refused(why))?;
        let mut tiles = distinct(parts);
        if tiles.is_empty() {
            let why = problems
                .iter()
                .map(|p| format!(": {} {}", p.path, p.message));
            let why = why.into_iter().next().unwrap_or_default();
            return Err(CommandError::not_found(format!(
                "there are no Parts to draw of a family {}{why}",
                p.family
            )));
        }
        let page = (p.columns * p.columns) as usize;
        let limits = board_image::memory_limits(cx);
        let (quality, _) = board_image::nearest_quality(Quality::default())?;
        let meshes = crate::mesh_cache::mesh_cache(cx.user_dirs());
        let mut read = BTreeMap::new();
        let mut files = Vec::new();
        let pages = tiles.len().div_ceil(page);
        for (n, tiles) in tiles.chunks_mut(page).enumerate() {
            cx.check_cancelled()?;
            cx.progress(n as f64, Some(pages as f64), "Drawing the contact sheet");
            let mut shown = Vec::new();
            for (part, tile) in tiles.iter_mut() {
                tile.page = n;
                let model = model(&meshes, part, &mut read).unwrap_or_else(|why| {
                    if !tile.why.contains(&why) {
                        tile.why.push(why);
                    }
                    NativeModel::default()
                });
                shown.push(Tile {
                    model,
                    lines: lines(tile),
                    warning: !tile.why.is_empty(),
                });
            }
            let scene = sheet(&shown, p.columns as usize);
            if scene.meshes.is_empty() {
                problems.push(Problem {
                    path: format!("families/{}", p.family),
                    id: Some(p.family),
                    message: format!("page {} has nothing that can be drawn", n + 1),
                });
                continue;
            }
            // A tile is higher than it is wide by its lines.
            let across = p.columns.min(shown.len() as u32) * p.tile;
            let down = (shown.len() as u32).div_ceil(p.columns) * p.tile * 5 / 4;
            let shot = Shot {
                turn: Turn::of(FaceView::Top),
                projection: Projection::Orthographic,
                objects: None,
                show: Show::default(),
                highlight: Default::default(),
                size: across.max(down).min(LONGEST),
                theme: Theme::Light,
                transparent: false,
            };
            let board = Board3d {
                scene,
                problems: Vec::new(),
            };
            let framed = board_image::frame(&board, &shot)?;
            let png = board_image::draw(&framed, &limits, quality)?;
            let file = numbered(&p.file, n);
            write_atomic(&file, &png).map_err(|e| {
                CommandError::internal(format!("could not write {}: {e}", file.display()))
            })?;
            files.push(file);
        }
        Ok(SheetDrawn {
            files,
            tiles: tiles.into_iter().map(|(_, tile)| tile).collect(),
            problems,
        })
    }
}
