//! Where an inspection view looks from: a preset, a detail looked for on what is drawn, or an
//! exact camera. The camera worked out is given back exactly, so a view can be asked for again.

use reda_3d::Bounds3;
use reda_3d::camera::{Camera, FIELD_OF_VIEW, FIT_SHARE, FaceView, Projection, Turn};
use reda_3d::vec3::{cross, dist, dot, sub, unit};
use reda_command::{CommandError, Length};
use reda_render::RenderProjection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::subject::{Anchor, Subject};
use crate::board_image;

/// One view of what is drawn.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ViewParams {
    /// A preset by its name.
    Named(Preset),
    /// A preset with its options.
    Preset(PresetView),
    /// An exact camera.
    Camera(CameraView),
}

/// A view by name. `top` to `right` look straight at a face, `three_quarter` as the 3D view
/// opens, `isometric` from the front right with all three axes alike. `pin_one` looks at
/// contact 1 (or A1) from its own corner, `contacts` at the contacts (a Model's from below,
/// Pads from low in front), and `marking` straight at the print, the right way up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    Top,
    Bottom,
    Front,
    Back,
    Left,
    Right,
    ThreeQuarter,
    Isometric,
    PinOne,
    Contacts,
    Marking,
}

impl Preset {
    /// Its name in params and results.
    pub fn name(self) -> &'static str {
        match self {
            Preset::Top => "top",
            Preset::Bottom => "bottom",
            Preset::Front => "front",
            Preset::Back => "back",
            Preset::Left => "left",
            Preset::Right => "right",
            Preset::ThreeQuarter => "three_quarter",
            Preset::Isometric => "isometric",
            Preset::PinOne => "pin_one",
            Preset::Contacts => "contacts",
            Preset::Marking => "marking",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PresetView {
    pub preset: Preset,
    /// Which detail, where there are several: a Designator on a board, a contact's or Pad's
    /// number, or the text printed. `U1.3` is one of a Component's. For `pin_one`, `contacts`
    /// and `marking` only.
    #[serde(default)]
    pub reference: Option<String>,
    /// `orthographic` (the default) or `perspective`.
    #[serde(default)]
    pub projection: RenderProjection,
}

/// An exact camera, in the coordinates of what is drawn: a Model's or Footprint's own, or the
/// board's with y and z up.
#[derive(Clone, Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CameraView {
    /// Where the viewer is. In orthographic only the way from here to `target` counts.
    pub eye: [Length; 3],
    /// What is in the middle of the picture.
    pub target: [Length; 3],
    /// Which way is up in the picture; z by default, or y when looking straight up or down.
    #[serde(default)]
    pub up: Option<[f64; 3]>,
    #[serde(default)]
    pub projection: RenderProjection,
    /// Orthographic: how high a strip the picture shows. All that is drawn when left out.
    #[serde(default)]
    pub span: Option<Length>,
    /// Perspective: how wide an angle the picture shows from top to bottom, 1 to 120 degrees;
    /// 35, as the 3D view has it, when left out.
    #[serde(default)]
    pub field_of_view: Option<f64>,
}

/// The camera a view was drawn with, as `views` takes it: lengths in nm.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UsedCamera {
    pub eye: [i64; 3],
    pub target: [i64; 3],
    pub up: [f64; 3],
    pub projection: RenderProjection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_of_view: Option<f64>,
}

/// Why a view has no camera.
#[derive(Clone, Debug, PartialEq)]
pub enum NoView {
    /// What it looks for isn't there, or is there more than once: the other views are drawn.
    Missing(String),
    /// The view itself is wrong, at this pointer within it.
    Bad(&'static str, String),
}

impl ViewParams {
    /// What the view is called in the results.
    pub fn name(&self) -> &'static str {
        match self {
            ViewParams::Named(preset) => preset.name(),
            ViewParams::Preset(view) => view.preset.name(),
            ViewParams::Camera(_) => "camera",
        }
    }

    /// The camera that looks at `subject` on a picture `size` pixels large.
    pub fn camera(&self, subject: &Subject, size: [f64; 2]) -> Result<Camera, NoView> {
        match self {
            ViewParams::Named(preset) => {
                preset_camera(subject, size, *preset, None, RenderProjection::default())
            }
            ViewParams::Preset(view) => {
                let reference = view.reference.as_deref();
                preset_camera(subject, size, view.preset, reference, view.projection)
            }
            ViewParams::Camera(view) => view.camera(subject.bounds, size),
        }
    }
}

/// The camera at a preset, on a picture `size` pixels large.
fn preset_camera(
    subject: &Subject,
    size: [f64; 2],
    preset: Preset,
    reference: Option<&str>,
    projection: RenderProjection,
) -> Result<Camera, NoView> {
    let detail = matches!(preset, Preset::PinOne | Preset::Contacts | Preset::Marking);
    if reference.is_some() && !detail {
        return Err(NoView::Bad(
            "/reference",
            format!(
                "{} shows all of it: only pin_one, contacts and marking take a reference",
                preset.name()
            ),
        ));
    }
    let face = |face| (Turn::of(face), subject.bounds);
    let (turn, bounds) = match preset {
        Preset::Top => face(FaceView::Top),
        Preset::Bottom => face(FaceView::Bottom),
        Preset::Front => face(FaceView::Front),
        Preset::Back => face(FaceView::Back),
        Preset::Left => face(FaceView::Left),
        Preset::Right => face(FaceView::Right),
        Preset::ThreeQuarter => face(FaceView::ThreeQuarter),
        Preset::Isometric => (isometric(45.0), subject.bounds),
        Preset::PinOne => pin_one(subject, reference)?,
        Preset::Contacts => contacts(subject, reference)?,
        Preset::Marking => marking(subject, reference)?,
    };
    let mut camera = Camera {
        target: [0.0; 3],
        turn,
        mm_per_unit: 1.0,
        projection: board_image::projection(projection),
        field_of_view: FIELD_OF_VIEW,
    };
    camera.fit(size, bounds);
    Ok(camera)
}

/// From `azimuth` degrees round, at the height that shows all three axes alike.
fn isometric(azimuth: f64) -> Turn {
    Turn::from_angles(azimuth, (1.0 / 2.0f64.sqrt()).atan().to_degrees())
}

/// Those of `anchors` that `reference` names, all of them without one; or what there is.
fn named<'a>(
    anchors: &[&'a Anchor],
    reference: Option<&str>,
    what: &str,
) -> Result<Vec<&'a Anchor>, NoView> {
    if anchors.is_empty() {
        return Err(NoView::Missing(format!("there is no {what} on it")));
    }
    let Some(asked) = reference else {
        return Ok(anchors.to_vec());
    };
    let is = |a: &&&Anchor| {
        a.owner == asked || a.name == asked || (!a.owner.is_empty() && a.full_name() == asked)
    };
    let found: Vec<_> = anchors.iter().filter(is).copied().collect();
    match found.is_empty() {
        true => Err(NoView::Missing(format!(
            "no {what} is called \"{asked}\"; there {}",
            listed(anchors.iter().map(|a| a.full_name()))
        ))),
        false => Ok(found),
    }
}

/// `is A` or `are A, B and 7 more`, each name once.
fn listed(names: impl Iterator<Item = String>) -> String {
    const MOST: usize = 12;
    let mut once: Vec<String> = Vec::new();
    for name in names {
        if !once.contains(&name) {
            once.push(name);
        }
    }
    let verb = if once.len() == 1 { "is" } else { "are" };
    let more = once.len().saturating_sub(MOST);
    once.truncate(MOST);
    let more = match more {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    format!("{verb} {}{more}", once.join(", "))
}

/// Refuses anchors on more than one Component.
fn one_owner(anchors: &[&Anchor], what: &str) -> Result<(), NoView> {
    if anchors.windows(2).all(|w| w[0].owner == w[1].owner) {
        return Ok(());
    }
    Err(NoView::Missing(format!(
        "several Components have a {what}: give the Designator of one as `reference`; there {}",
        listed(anchors.iter().map(|a| a.owner.clone()))
    )))
}

/// The box round `anchors`.
fn around(anchors: &[&Anchor]) -> Option<Bounds3> {
    (anchors.iter()).map(|a| a.bounds).reduce(Bounds3::union)
}

/// `bounds` with what is near it: `share` of its own size on every side, and never less than a
/// tenth of `whole`, so one can tell where on it that is.
fn near(bounds: Bounds3, share: f64, whole: Bounds3) -> Bounds3 {
    let largest = |b: Bounds3| (0..3).map(|i| b.max[i] - b.min[i]).fold(0.0, f64::max);
    let by = (largest(bounds) * share).max(largest(whole) / 10.0);
    Bounds3 {
        min: bounds.min.map(|v| v - by),
        max: bounds.max.map(|v| v + by),
    }
}

fn pin_one(subject: &Subject, reference: Option<&str>) -> Result<(Turn, Bounds3), NoView> {
    let first = |a: &&Anchor| matches!(a.name.as_str(), "1" | "A1");
    let firsts: Vec<&Anchor> = subject.contacts.iter().filter(first).collect();
    let found = named(&firsts, reference, "contact numbered 1 or A1")?;
    one_owner(&found, "contact 1")?;
    let bounds = around(&found).expect("one at least");
    // From the side it is on, seen from the middle of its Component.
    let own = subject
        .contacts
        .iter()
        .filter(|a| a.owner == found[0].owner);
    let own: Vec<&Anchor> = own.collect();
    let middle = around(&own).unwrap_or(subject.bounds).centre();
    let [x, y, _] = sub(bounds.centre(), middle);
    let azimuth = match x.hypot(y) > 1e-6 {
        true => x.atan2(-y).to_degrees(),
        false => 0.0,
    };
    let mut turn = isometric(azimuth);
    if found[0].out[2] < 0.0 {
        // On the bottom of a board: from as far below.
        turn = Turn::from_angles(azimuth, -turn.elevation());
    }
    Ok((turn, near(bounds, 0.5, subject.bounds)))
}

fn contacts(subject: &Subject, reference: Option<&str>) -> Result<(Turn, Bounds3), NoView> {
    let all: Vec<&Anchor> = subject.contacts.iter().collect();
    let found = named(&all, reference, "contact")?;
    one_owner(&found, "contact")?;
    let bounds = around(&found).expect("one at least");
    let bounds = match reference {
        Some(_) => near(bounds, 0.5, subject.bounds),
        None => bounds,
    };
    let turn = match (subject.on_board, found[0].out[2] < 0.0) {
        // Nothing is under a Model.
        (false, _) => Turn::of(FaceView::Bottom),
        (true, below) => Turn::from_angles(0.0, if below { -20.0 } else { 20.0 }),
    };
    Ok((turn, bounds))
}

fn marking(subject: &Subject, reference: Option<&str>) -> Result<(Turn, Bounds3), NoView> {
    let all: Vec<&Anchor> = subject.prints.iter().collect();
    let found = named(&all, reference, "print")?;
    one_owner(&found, "print")?;
    let out = found[0].out;
    if found.iter().any(|a| dot(a.out, out) < 0.999) {
        return Err(NoView::Missing(format!(
            "its print looks several ways: give one text as `reference`; there {}",
            listed(found.iter().map(|a| a.name.clone()))
        )));
    }
    let turn = Turn::looking(out.map(|v| -v), cross(out, found[0].reads));
    let turn = turn.ok_or_else(|| NoView::Missing("its print has no way up".into()))?;
    // A board is no measure of the print on it.
    let whole = match subject.on_board {
        true => around(&found).expect("one at least"),
        false => subject.bounds,
    };
    let bounds = near(around(&found).expect("one at least"), 0.05, whole);
    Ok((turn, bounds))
}

impl CameraView {
    fn camera(&self, bounds: Bounds3, size: [f64; 2]) -> Result<Camera, NoView> {
        let mm = |p: [Length; 3]| p.map(|v| v.nm().0 as f64 / 1e6);
        let (eye, target) = (mm(self.eye), mm(self.target));
        let away = dist(eye, target);
        let forward = unit(sub(target, eye))
            .ok_or_else(|| NoView::Bad("/eye", "it is where the target is".into()))?;
        let up = self.up.unwrap_or(match forward[2].abs() > 1.0 - 1e-9 {
            true => [0.0, 1.0, 0.0],
            false => [0.0, 0.0, 1.0],
        });
        let turn = Turn::looking(forward, up).ok_or_else(|| {
            NoView::Bad(
                "/up",
                "it is no direction across the way the view looks".into(),
            )
        })?;
        let mut camera = Camera {
            target,
            turn,
            mm_per_unit: 1.0,
            projection: board_image::projection(self.projection),
            field_of_view: FIELD_OF_VIEW,
        };
        let [w, h] = size;
        match self.projection {
            RenderProjection::Perspective => {
                if self.span.is_some() {
                    return Err(NoView::Bad(
                        "/span",
                        "perspective takes a field_of_view, not a span".into(),
                    ));
                }
                if let Some(angle) = self.field_of_view {
                    if !(1.0..=120.0).contains(&angle) {
                        return Err(NoView::Bad(
                            "/field_of_view",
                            format!("{angle} is not 1 to 120 degrees"),
                        ));
                    }
                    camera.field_of_view = angle.to_radians();
                }
                camera.mm_per_unit = away * 2.0 * (camera.field_of_view / 2.0).tan() / h;
            }
            RenderProjection::Orthographic => {
                if self.field_of_view.is_some() {
                    return Err(NoView::Bad(
                        "/field_of_view",
                        "orthographic takes a span, not a field_of_view".into(),
                    ));
                }
                camera.mm_per_unit = match self.span {
                    Some(span) if span.nm().0 <= 0 => {
                        return Err(NoView::Bad("/span", "it is not more than 0".into()));
                    }
                    Some(span) => span.nm().0 as f64 / 1e6 / h,
                    None => {
                        let b = turn.basis();
                        let corners = (0..8)
                            .map(|n| [0, 1, 2].map(|i| [bounds.min[i], bounds.max[i]][n >> i & 1]));
                        let need = corners.map(|c| {
                            let v = sub(c, target);
                            (dot(v, b.right).abs() / w).max(dot(v, b.up).abs() / h)
                        });
                        (need.fold(0.0, f64::max) * 2.0 / FIT_SHARE).max(1e-9)
                    }
                };
            }
        }
        Ok(camera)
    }
}

impl UsedCamera {
    /// What `camera` was on a picture `size` pixels large of something within `bounds`.
    pub fn of(camera: &Camera, size: [f64; 2], bounds: Bounds3) -> UsedCamera {
        let nm = |v: f64| (v * 1e6).round() as i64;
        let b = camera.basis();
        let perspective = camera.projection == Projection::Perspective;
        let eye = camera.eye(size).unwrap_or_else(|| {
            // Clear of everything drawn.
            let away = dist(bounds.min, bounds.max) + dist(bounds.centre(), camera.target);
            [0, 1, 2].map(|i| camera.target[i] - b.forward[i] * away.max(1.0))
        });
        UsedCamera {
            eye: eye.map(nm),
            target: camera.target.map(nm),
            up: b.up,
            projection: match perspective {
                true => RenderProjection::Perspective,
                false => RenderProjection::Orthographic,
            },
            span: (!perspective).then(|| nm(camera.mm_per_unit * size[1])),
            field_of_view: perspective.then(|| camera.field_of_view.to_degrees()),
        }
    }
}

impl NoView {
    /// The error for a view that is wrong itself, the `i`th.
    pub fn refusal(pointer: &str, why: String, i: usize) -> CommandError {
        CommandError::invalid_params(&format!("/views/{i}{pointer}"), why)
    }
}
