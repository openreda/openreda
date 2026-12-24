//! A contact sheet: many Models side by side, seen from above, each with a line or two of
//! text below it.

use std::sync::Arc;

use reda_render::{LetterFont, Lettering, Rgba, SurfaceMaterial};

use crate::Transform;
use crate::scene::{Mesh, Scene, SceneMesh, Source};
use crate::vec3::{cross, mul, unit};

use super::NativeModel;
use super::print::on_card;

/// The paper, the ink on it, and the ink of a caption that says something is wrong.
const PAPER: SurfaceMaterial = SurfaceMaterial::matte(Rgba([0xc4, 0xc8, 0xcc, 0xff]));
const INK: SurfaceMaterial = SurfaceMaterial::matte(Rgba([0x18, 0x1a, 0x1c, 0xff]));
const WARNING: SurfaceMaterial = SurfaceMaterial::matte(Rgba([0xa0, 0x10, 0x10, 0xff]));

/// The height of a caption's capitals, and from one line to the next, in shares of a
/// tile's width.
const LETTER: f64 = 0.045;
const LINE: f64 = 0.085;

/// One Model of a sheet.
#[derive(Clone, Debug)]
pub struct Tile {
    pub model: NativeModel,
    /// What is written below it, a line each. A line too long for the tile is cut, with `…`.
    pub lines: Vec<String>,
    /// Whether the lines say that something is wrong.
    pub warning: bool,
}

/// The Scene of `tiles` in rows of `columns`, all at one scale, the first at the top left. Each
/// Model lies so that its print can be read.
pub fn sheet(tiles: &[Tile], columns: usize) -> Scene {
    let mut scene = Scene::default();
    let columns = columns.clamp(1, tiles.len().max(1));
    let placed: Vec<_> = (tiles.iter())
        .map(|tile| {
            let turn = turned(&tile.model);
            let bounds = tile.model.drawn_bounds().map(|b| b.transformed(&turn));
            (turn, bounds)
        })
        .collect();
    let largest = (placed.iter().filter_map(|(_, b)| *b))
        .map(|b| (b.max[0] - b.min[0]).max(b.max[1] - b.min[1]))
        .fold(0.0, f64::max);
    if largest <= 0.0 {
        return scene;
    }
    // A Model takes most of its tile's width; the lines go below it.
    let width = largest * 1.15;
    let lines = tiles.iter().map(|t| t.lines.len()).max().unwrap_or(0);
    let height = width + LINE * width * (lines as f64 + 0.5);
    let (letter, line) = (LETTER * width, LINE * width);
    for (i, (tile, (turn, bounds))) in tiles.iter().zip(&placed).enumerate() {
        let x = (i % columns) as f64 * width;
        let y = -((i / columns) as f64) * height;
        if let Some(b) = bounds {
            let middle = b.centre();
            let at = Transform {
                translation: [x - middle[0], y - middle[1], -b.min[2]],
                ..Transform::IDENTITY
            };
            scene
                .meshes
                .extend(tile.model.scene_meshes(&at.compose(turn)));
        }
        let ink = if tile.warning { WARNING } else { INK };
        let written = (tile.lines.iter().enumerate()).filter_map(|(n, text)| {
            let line_y = y - width / 2.0 - line * n as f64 - letter;
            let text = fitting(text, letter, width * 0.92)?;
            Some(on_card(text, letter, [x - width * 0.46, line_y]))
        });
        let prints: Arc<[_]> = written.collect();
        let mut materials = vec![PAPER];
        materials.extend(prints.iter().map(|_| ink));
        scene.meshes.push(SceneMesh {
            source: Source::Board,
            object: None,
            transform: Transform::IDENTITY,
            materials: materials.into(),
            prints,
            textures: Arc::default(),
            mesh: Arc::new(card(
                [x - width / 2.0, y + width / 2.0 - height],
                [x + width / 2.0, y + width / 2.0],
            )),
        });
    }
    // The last row is as wide as the others.
    for i in tiles.len()..tiles.len().next_multiple_of(columns) {
        let x = (i % columns) as f64 * width;
        let y = -((i / columns) as f64) * height;
        scene.meshes.push(SceneMesh {
            source: Source::Board,
            object: None,
            transform: Transform::IDENTITY,
            materials: Arc::from([PAPER]),
            prints: Arc::default(),
            textures: Arc::default(),
            mesh: Arc::new(card(
                [x - width / 2.0, y + width / 2.0 - height],
                [x + width / 2.0, y + width / 2.0],
            )),
        });
    }
    scene
}

/// How a Model lies: as it is when some of its text looks up, else turned over or rolled so
/// that its first text does; and turned so that this text reads from left to right. Marks
/// only count on a Model without text, and bands read the same from every side.
fn turned(model: &NativeModel) -> Transform {
    // Each line's way out and the way it reads, in the Model's coordinates.
    let lines = |mark: bool| -> Vec<[[f64; 3]; 2]> {
        let prints = (model.parts.iter())
            .flat_map(|part| (part.prints.iter()).map(move |p| (&part.transform.rotation, p)));
        prints
            .filter(|(_, p)| p.mark == mark)
            .filter_map(|(rotation, p)| {
                let [out, reads] = p.print.facing()?;
                let way = |v: [f32; 3]| unit(mul(rotation, v.map(f64::from)));
                Some([way(out)?, way(reads)?])
            })
            .collect()
    };
    let texts = lines(false);
    let lines = if texts.is_empty() {
        lines(true)
    } else {
        texts.clone()
    };
    let still = Transform::IDENTITY;
    // Up to a slant of 45 degrees it can be read as it is.
    let up = lines.iter().find(|[out, _]| out[2] > 0.7);
    let Some([out, reads]) = up.or(lines.first()).copied() else {
        return still;
    };
    let (x, z) = match up.is_some() {
        // It stays upright, however its marks lie.
        true if texts.is_empty() => return still,
        true => (unit([reads[0], reads[1], 0.0]), [0.0, 0.0, 1.0]),
        false => (Some(reads), out),
    };
    let Some(x) = x else {
        return still;
    };
    Transform {
        rotation: [x, cross(z, x), z],
        ..still
    }
}

/// `text` in capitals `letter` mm high, cut to be no longer than `room` mm.
fn fitting(text: &str, letter: f64, room: f64) -> Option<Lettering> {
    let font = LetterFont::inter_medium();
    let set = |text: &str| Lettering::new(font, text, (letter * 1e6) as i64, 0.0).ok();
    let fits = |line: &Lettering| {
        let [left, _, right, _] = line.bounds().unwrap_or_default().map(f64::from);
        (right - left) * letter <= room
    };
    let whole = set(text)?;
    if fits(&whole) {
        return Some(whole);
    }
    let mut kept: Vec<char> = text.chars().collect();
    while kept.pop().is_some() {
        let cut: String = kept.iter().chain(['…'].iter()).collect();
        if let Some(line) = set(&cut).filter(fits) {
            return Some(line);
        }
    }
    None
}

/// A flat sheet at z = 0 that looks up, between two corners in mm.
fn card([x0, y0]: [f64; 2], [x1, y1]: [f64; 2]) -> Mesh {
    let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
    Mesh {
        positions: corners.map(|[x, y]| [x as f32, y as f32, 0.0]).to_vec(),
        normals: vec![[0.0, 0.0, 1.0]; 4],
        indices: vec![0, 1, 2, 0, 2, 3],
        ..Mesh::default()
    }
}
