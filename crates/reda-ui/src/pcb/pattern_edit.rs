//! Dragging a placed Tuning Pattern.
//!
//! The one selected pattern shows a handle at each end of its outline and on each side it
//! folds to: an end runs along the route, round bends for a trombone or a sawtooth, and a
//! side moves out from it. The release runs one `pcb.tuning.resize`, which refills the
//! pattern up to its aim. Dragging the copper between them slides the pattern along its
//! Track by one `pcb.tuning.move`. A locked pattern shows no handles and does not slide.
//!
//! What a drag previews is the outline: [`Line`] draws it as the Commands read it.

use reda_engine::model::geom::{Nm, Point, Vertex};
use reda_engine::model::{PcbDocument, Project, Uuid};
use reda_engine::pcb::Copper;
use reda_engine::pcb::tuning::edit::{Handle, Line};
use serde_json::{Value, json};

use crate::shell::Shell;
use crate::snap::Snapped;

/// What was grabbed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab {
    Handle(Handle),
    /// The copper: dragging slides the pattern.
    Body,
}

/// A drag of a pattern in flight.
#[derive(Clone, Debug)]
pub struct PatternEdit {
    pub document: Uuid,
    pattern: Uuid,
    line: Line,
    grab: Grab,
    press: Point,
    /// How far along its route a body drag has slid it.
    along: Nm,
    outline: Vec<Vertex>,
}

fn unlocked_line(project: &Project, pcb: &PcbDocument, pattern: Uuid) -> Option<Line> {
    let pattern = pcb.tuning_pattern(pattern).filter(|p| !p.locked)?;
    Line::of(pcb, &*Copper::of(project)?, pattern)
}

/// The one selected pattern on its route, unless it is locked.
pub fn selected(shell: &Shell) -> Option<(Uuid, Line)> {
    let [object] = shell.selection().objects[..] else {
        return None;
    };
    let project = shell.engine().project()?;
    Some((object, unlocked_line(project, project.pcb()?, object)?))
}

/// The handle of the selected pattern within `tolerance` of `at`, nearest first.
pub fn grab_at(shell: &Shell, at: Point, tolerance: Nm) -> Option<PatternEdit> {
    let (pattern, line) = selected(shell)?;
    let d = |h: Handle| {
        let p = line.handle(h);
        ((p.x.0 - at.x.0) as f64).hypot((p.y.0 - at.y.0) as f64)
    };
    let handle = (line.handles())
        .filter(|h| d(*h) <= tolerance.0 as f64)
        .min_by(|a, b| d(*a).total_cmp(&d(*b)))?;
    start(shell, pattern, line, Grab::Handle(handle), at)
}

/// A press at `at` on the copper of `pattern`, to slide it; `None` when `pattern` is no
/// unlocked Tuning Pattern, or is selected with other objects.
pub fn grab_body(shell: &Shell, pattern: Uuid, at: Point) -> Option<PatternEdit> {
    let selection = &shell.selection().objects;
    if selection.len() > 1 && selection.contains(&pattern) {
        return None;
    }
    let project = shell.engine().project()?;
    let line = unlocked_line(project, project.pcb()?, pattern)?;
    start(shell, pattern, line, Grab::Body, at)
}

fn start(
    shell: &Shell,
    pattern: Uuid,
    line: Line,
    grab: Grab,
    press: Point,
) -> Option<PatternEdit> {
    Some(PatternEdit {
        document: shell.engine().project()?.pcb()?.uuid,
        pattern,
        outline: line.moved(Nm::ZERO),
        line,
        grab,
        press,
        along: Nm::ZERO,
    })
}

impl PatternEdit {
    pub fn pattern(&self) -> Uuid {
        self.pattern
    }

    pub fn grab(&self) -> Grab {
        self.grab
    }

    /// The outline as the drag leaves it.
    pub fn outline(&self) -> &[Vertex] {
        &self.outline
    }

    /// The pointer is at `to`: the grabbed end or side follows where it snaps, and a slide
    /// stops where the route does.
    pub fn follow(&mut self, shell: &Shell, to: Point) -> Snapped {
        let snapped = super::tool::snap_board_near(shell, to);
        let outline = match self.grab {
            Grab::Handle(handle) => self.line.resized(handle, snapped.at),
            Grab::Body => {
                self.along = self.line.slid(self.press, to);
                self.line.moved(self.along)
            }
        };
        // A band too wide for a corner on its inside has no outline: the last one stays.
        if !outline.is_empty() {
            self.outline = outline;
        }
        snapped
    }

    /// The one Command the drag runs; `None` when nothing changed.
    pub fn command(&self) -> Option<(&'static str, Value)> {
        match self.grab {
            Grab::Body => (self.along != Nm::ZERO).then(|| {
                (
                    "pcb.tuning.move",
                    json!({"pattern": self.pattern, "along": self.along}),
                )
            }),
            Grab::Handle(_) => (self.outline != self.line.moved(Nm::ZERO)).then(|| {
                let outline: Vec<Value> = (self.outline.iter())
                    .map(|v| {
                        let mut p = json!({"x": v.x, "y": v.y});
                        if v.sweep.0 != 0 {
                            p["sweep"] = json!(v.sweep);
                        }
                        p
                    })
                    .collect();
                (
                    "pcb.tuning.resize",
                    json!({"pattern": self.pattern, "outline": outline}),
                )
            }),
        }
    }
}

/// Draws the selected pattern's outline and handles, and while one is dragged the outline
/// as it would be.
pub fn draw(ui: &egui::Ui, shell: &Shell, input: &crate::canvas::CanvasInputs) {
    if shell.tool() != crate::tools::Tool::Select {
        return;
    }
    let edit = shell.pcb_tool().pattern_edit();
    let selected = selected(shell);
    let (outline, dragged) = match (edit, &selected) {
        (Some(e), _) => (e.outline().to_vec(), true),
        (None, Some((_, line))) => (line.moved(Nm::ZERO), false),
        (None, None) => return,
    };
    let painter = ui.painter_at(input.rect);
    let t = crate::theme::TokensExt::tokens(ui);
    let screen = |p: Point| input.screen_point((p.x.0 as f64, p.y.0 as f64));
    let mut points: Vec<egui::Pos2> = (super::polygon_edit::outline_points(&outline).into_iter())
        .map(screen)
        .collect();
    points.extend(points.first().copied());
    let ink = t.color.text.primary;
    let line = egui::Stroke::new(
        if dragged {
            t.stroke.accent_line
        } else {
            t.stroke.hairline.max(1.0)
        },
        ink,
    );
    if dragged {
        painter.add(egui::Shape::line(points, line));
        return;
    }
    painter.extend(egui::Shape::dashed_line(&points, line, 4.0, 3.0));
    let Some((_, line)) = selected else { return };
    let fill = t.color.surface.well;
    for handle in line.handles() {
        let rect = egui::Rect::from_center_size(screen(line.handle(handle)), egui::vec2(8.0, 8.0));
        let stroke = egui::Stroke::new(t.stroke.hairline.max(1.0), ink);
        painter.rect(rect, 0.0, fill, stroke, egui::StrokeKind::Middle);
    }
}
