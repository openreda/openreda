//! The photos of a Part draft, laid over its Model to compare them. They are private to the
//! draft: `authoring.reference.align` keeps where each lies, and nothing else has them.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use egui::{
    Color32, ColorImage, Context, Mesh, Painter, Rect, Shape, TextureHandle, TextureOptions, Ui,
    pos2,
};
use reda_3d::camera::{FaceView, Projection, Turn};
use reda_engine::authoring::review::{Photo, Placement, Side};
use reda_engine::model::Uuid;
use reda_engine::render::gpu::Image;
use serde_json::json;

use crate::inspection::shrunk;
use crate::settings::layout;
use crate::shell::Shell;
use crate::view3d::{Orbit, measure::project};
use crate::{tr, widgets};

/// How finely a photo is cut up to be drawn in perspective.
const CUTS: usize = 12;
/// The most pixels of a photo that is read.
const MOST_PIXELS: u64 = 120_000_000;

struct Laid {
    photo: Photo,
    texture: Result<TextureHandle, String>,
}

/// What the thread made of each photo.
type Read = Vec<(Photo, Result<ColorImage, String>)>;

pub(super) struct Photos {
    draft: Uuid,
    /// What the thread that reads them will send.
    reading: Option<Receiver<Read>>,
    /// `None` until they are read.
    laid: Option<Result<Vec<Laid>, String>>,
    chosen: usize,
    shown: bool,
    /// Whether the view was turned to the first one.
    faced: bool,
    /// Whether the chosen one was moved, and that is still to be kept.
    moved: bool,
    failed: Option<String>,
}

impl Photos {
    pub(super) fn new(draft: Uuid) -> Photos {
        Photos {
            draft,
            reading: None,
            laid: None,
            chosen: 0,
            shown: true,
            faced: false,
            moved: false,
            failed: None,
        }
    }

    fn chosen(&self) -> Option<&Laid> {
        self.laid.as_ref()?.as_ref().ok()?.get(self.chosen)
    }

    /// Whether the photos are still being read.
    pub(super) fn is_loading(&self) -> bool {
        self.laid.is_none()
    }

    /// Starts reading the photos on a thread, or takes what it has read.
    fn read(&mut self, ctx: &Context, shell: &mut Shell) {
        let Some(reading) = &self.reading else {
            match photos_of(shell, self.draft) {
                Ok(photos) => self.reading = Some(start(ctx, photos)),
                Err(why) => self.laid = Some(Err(why)),
            }
            return;
        };
        let read = match reading.try_recv() {
            Ok(read) => read,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.reading = None;
                self.laid = Some(Err(tr!("photos-unreadable")));
                return;
            }
        };
        self.reading = None;
        let laid = read.into_iter().map(|(photo, image)| {
            let name = format!("draft-photo-{}", photo.id);
            let texture = image.map(|i| ctx.load_texture(name, i, TextureOptions::LINEAR));
            Laid { photo, texture }
        });
        self.laid = Some(Ok(laid.collect()));
    }

    /// Reads the photos the first time, and keeps where one was moved to once the pointer
    /// lets go of it.
    pub(super) fn work(&mut self, ctx: &Context, shell: &mut Shell) {
        if self.laid.is_none() {
            self.read(ctx, shell);
        }
        if !self.moved || ctx.input(|i| i.pointer.any_down()) {
            return;
        }
        self.moved = false;
        let Some(laid) = self.chosen() else {
            return;
        };
        let params = json!({
            "draft": self.draft, "photo": laid.photo.id,
            "side": laid.photo.side, "placement": laid.photo.placement,
        });
        let done = shell.run("authoring.reference.align", params);
        self.failed = done.err().map(|e| e.message);
    }

    /// Turns the view to the side the chosen photo shows.
    pub(super) fn face(&self, orbit: &mut Orbit) {
        if let Some(laid) = self.chosen() {
            orbit.turn = turn(laid.photo.side);
            orbit.projection = Projection::Orthographic;
        }
    }

    /// Lays the chosen photo over the view.
    pub(super) fn paint(&self, painter: &Painter, rect: Rect, orbit: &Orbit) {
        let Some(laid) = self.chosen().filter(|_| self.shown) else {
            return;
        };
        let Ok(texture) = &laid.texture else {
            return;
        };
        let basis = turn(laid.photo.side).basis();
        let [width, height] = texture.size().map(|v| v as f64);
        let placement = &laid.photo.placement;
        let share = |i: usize| i as f64 / CUTS as f64;
        let mut mesh = Mesh::with_texture(texture.id());
        // theme-exempt: a photo is shown in its own colours, only thinned
        let colour = Color32::from_white_alpha((u16::from(placement.opacity) * 255 / 100) as u8);
        for (row, column) in (0..=CUTS).flat_map(|r| (0..=CUTS).map(move |c| (r, c))) {
            let (s, t) = (share(column), share(row));
            let [x, y] = placement.at(height / width, s, t).map(|v| v / 1e6);
            let at = std::array::from_fn(|i| basis.right[i] * x + basis.up[i] * y);
            let Some(at) = project(orbit, rect, at) else {
                return;
            };
            mesh.vertices.push(egui::epaint::Vertex {
                pos: at,
                uv: pos2(s as f32, t as f32),
                color: colour,
            });
        }
        let corner = |row: usize, column: usize| (row * (CUTS + 1) + column) as u32;
        for (row, column) in (0..CUTS).flat_map(|r| (0..CUTS).map(move |c| (r, c))) {
            let [a, b] = [corner(row, column), corner(row, column + 1)];
            let [c, d] = [corner(row + 1, column), corner(row + 1, column + 1)];
            mesh.add_triangle(a, b, c);
            mesh.add_triangle(b, d, c);
        }
        painter.add(Shape::mesh(mesh));
    }

    /// Which photo is shown and where it lies. Returns whether the view should turn to it.
    pub(super) fn controls(&mut self, ui: &mut Ui) -> bool {
        layout::group(ui, &tr!("photos-title"));
        let laid = match &mut self.laid {
            None => {
                layout::muted(ui, tr!("photos-reading"));
                return false;
            }
            Some(Err(why)) => {
                layout::error(ui, why.as_str());
                return false;
            }
            Some(Ok(laid)) if laid.is_empty() => {
                layout::muted(ui, tr!("photos-none"));
                return false;
            }
            Some(Ok(laid)) => laid,
        };
        if let Some(why) = &self.failed {
            layout::error(ui, why);
        }
        ui.add(widgets::checkbox(&mut self.shown, tr!("photos-show")));
        let before = self.chosen;
        widgets::rows(ui, |ui| {
            for (i, one) in laid.iter().enumerate() {
                let row = widgets::list_row(&one.photo.name).selected(i == self.chosen);
                let side = side_name(one.photo.side);
                if row.trailing(side).show(ui).response.clicked() {
                    self.chosen = i;
                }
            }
        });
        let mut face = self.chosen != before || !std::mem::replace(&mut self.faced, true);
        let Some(one) = laid.get_mut(self.chosen) else {
            return face;
        };
        if let Err(why) = &one.texture {
            layout::error(ui, why.as_str());
        }
        let was = (one.photo.side, one.photo.placement);
        widgets::dropdown("photo-side", side_name(one.photo.side)).show(ui, |ui| {
            for side in SIDES {
                widgets::choice_value(ui, &mut one.photo.side, side, side_name(side));
            }
        });
        place(ui, &mut one.photo.placement);
        ui.add(widgets::checkbox(
            &mut one.photo.placement.mirrored,
            tr!("photos-mirrored"),
        ));
        face |= one.photo.side != was.0;
        self.moved |= was != (one.photo.side, one.photo.placement);
        if ui.add(widgets::button(tr!("photos-face"))).clicked() {
            face = true;
        }
        face
    }
}

/// The sliders for where a photo lies.
fn place(ui: &mut Ui, placement: &mut Placement) {
    const MM: f64 = 1e6;
    // As far as its own width, so that a small Part can be set finely.
    let reach = (placement.width as f64 / MM).max(1.0);
    let mut slide = |name: String, value: f64, range, suffix: &str| -> Option<f64> {
        let mut now = value;
        let slider = widgets::slider(&mut now, range).suffix(suffix).text(name);
        (ui.add(slider).changed() && now != value).then_some(now)
    };
    let nm = |mm: f64| (mm * MM).round() as i64;
    let [x, y] = placement.center.map(|v| v as f64 / MM);
    if let Some(now) = slide(tr!("photos-x"), x, -reach..=reach, " mm") {
        placement.center[0] = nm(now);
    }
    if let Some(now) = slide(tr!("photos-y"), y, -reach..=reach, " mm") {
        placement.center[1] = nm(now);
    }
    let width = placement.width as f64 / MM;
    if let Some(now) = slide(tr!("photos-width"), width, 0.1..=200.0, " mm") {
        placement.width = nm(now).max(1);
    }
    let turn = placement.turn as f64 / 1000.0;
    if let Some(now) = slide(tr!("photos-turn"), turn, -180.0..=180.0, "°") {
        placement.turn = (now * 1000.0).round() as i64;
    }
    let opacity = f64::from(placement.opacity);
    if let Some(now) = slide(tr!("photos-opacity"), opacity, 0.0..=100.0, " %") {
        placement.opacity = now.round() as u8;
    }
    let [across, up] = placement.perspective.map(f64::from);
    if let Some(now) = slide(tr!("photos-across"), across, -900.0..=900.0, "") {
        placement.perspective[0] = now.round() as i32;
    }
    if let Some(now) = slide(tr!("photos-up"), up, -900.0..=900.0, "") {
        placement.perspective[1] = now.round() as i32;
    }
}

const SIDES: [Side; 7] = [
    Side::Top,
    Side::Bottom,
    Side::Front,
    Side::Back,
    Side::Left,
    Side::Right,
    Side::Angled,
];

fn side_name(side: Side) -> String {
    match side {
        Side::Top => tr!("photos-side-top"),
        Side::Bottom => tr!("photos-side-bottom"),
        Side::Front => tr!("photos-side-front"),
        Side::Back => tr!("photos-side-back"),
        Side::Left => tr!("photos-side-left"),
        Side::Right => tr!("photos-side-right"),
        Side::Angled => tr!("photos-side-angled"),
    }
}

fn turn(side: Side) -> Turn {
    Turn::of(match side {
        Side::Top => FaceView::Top,
        Side::Bottom => FaceView::Bottom,
        Side::Front => FaceView::Front,
        Side::Back => FaceView::Back,
        Side::Left => FaceView::Left,
        Side::Right => FaceView::Right,
        Side::Angled => FaceView::ThreeQuarter,
    })
}

/// The photos of `draft`, each with its file.
fn photos_of(shell: &mut Shell, draft: Uuid) -> Result<Vec<(Photo, PathBuf)>, String> {
    let out = shell.run("authoring.draft.get", json!({"draft": draft}));
    let out = out.map_err(|e| e.message)?;
    let folder = PathBuf::from(out["location"].as_str().unwrap_or_default());
    let photos: Vec<Photo> =
        serde_json::from_value(out["photos"].clone()).map_err(|e| e.to_string())?;
    let file = |photo: &Photo| reda_engine::authoring::review::photo_file(&folder, photo);
    Ok((photos.into_iter())
        .map(|photo| {
            let file = file(&photo);
            (photo, file)
        })
        .collect())
}

/// Reads `photos` on a thread: a large one takes seconds to unpack.
fn start(ctx: &Context, photos: Vec<(Photo, PathBuf)>) -> Receiver<Read> {
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let read = photos.into_iter().map(|(photo, file)| {
            let bytes = std::fs::read(file).map_err(|e| e.to_string());
            let image = bytes.and_then(|bytes| picture(&bytes, MOST_PIXELS));
            (photo, image.map(|image| shrunk(&image)))
        });
        // The window may be closed by now.
        let _ = tx.send(read.collect());
        ctx.request_repaint();
    });
    rx
}

/// A PNG or a JPEG as pixels, when it has at most `most`.
fn picture(bytes: &[u8], most: u64) -> Result<Image, String> {
    use zune_jpeg::JpegDecoder;
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    if bytes.starts_with(b"\x89PNG") {
        return Image::from_png_up_to(bytes, most)?.ok_or_else(|| tr!("photos-large"));
    }
    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().map_err(|e| e.to_string())?;
    let (width, height) = decoder
        .dimensions()
        .ok_or_else(|| tr!("photos-unreadable"))?;
    if width as u64 * height as u64 > most {
        return Err(tr!("photos-large"));
    }
    let rgba = decoder.decode().map_err(|e| e.to_string())?;
    Ok(Image {
        width: width as u32,
        height: height as u32,
        rgba,
    })
}
