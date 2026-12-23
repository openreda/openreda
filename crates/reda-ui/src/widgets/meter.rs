//! The bar meter: a running figure against its limit (prototype `props-*` variants B and C). The routing Tools' Properties show their live
//! figures this way: the pair's uncoupled length and skew, a Bundle's, a pattern's.
//!
//! - **The bar** is a progress rail. The limit is a tick three quarters along, so a figure
//!   over it still shows by how much. Under the limit the fill is the pass colour; over
//!   it, the colour the caller says (a Tool warns, a check is an error).
//! - **No limit:** the rail is empty and has no tick; the figure is written alone.
//! - **No figure** (a skew not measured yet): an empty rail and the figure's text as given.
//! - **The figures** are text the caller formats: the value, then ` / limit` muted, the
//!   value in the over colour past the limit.
//!
//! [`meter_block`] puts the name and figures on a line over the bar, for the summary
//! card; [`meter_line`] puts name, bar and figures on one line, for a compact status
//! strip. To assistive technology each is a meter named by its name and figures.

use egui::{Align2, Color32, Rect, Response, Role, Sense, Stroke, Ui, pos2, vec2};

use super::mark::Status;
use super::paint;
use super::range::PROGRESS_RAIL;
use crate::theme::{Tokens, TokensExt as _};

/// Where along the bar the limit's tick sits.
pub const METER_LIMIT_AT: f32 = 0.75;
/// The bar's height, the tick's included.
const METER_HEIGHT: f32 = 12.0;
/// The tick's width.
const TICK: f32 = 1.5;
/// The width of a [`meter_line`]'s name column.
const LINE_NAME: f32 = 64.0;

/// One figure for a meter: its name, its value and limit as text, and how far the value
/// is along the limit.
#[derive(Clone, Debug, PartialEq)]
pub struct MeterFigure {
    pub name: String,
    pub value: String,
    /// The limit as text, unit included (`5.00 mm`).
    pub limit: Option<String>,
    /// The value over the limit: 1 at the limit. `None` with no limit or no value.
    pub share: Option<f32>,
    /// The colour of a value past its limit.
    pub over: Status,
}

/// A figure `name` of `value`, with no limit yet.
pub fn meter_figure(name: impl Into<String>, value: impl Into<String>) -> MeterFigure {
    MeterFigure {
        name: name.into(),
        value: value.into(),
        limit: None,
        share: None,
        over: Status::Warning,
    }
}

impl MeterFigure {
    /// The limit as text and the value's share of it (`value / limit`, `None` where the
    /// value is unknown).
    pub fn limit(mut self, text: impl Into<String>, share: Option<f32>) -> Self {
        self.limit = Some(text.into());
        self.share = share;
        self
    }

    /// Past the limit is an error, not a warning.
    pub fn error_over(mut self) -> Self {
        self.over = Status::Error;
        self
    }

    /// Whether the value is past its limit.
    pub fn is_over(&self) -> bool {
        self.share.is_some_and(|s| s > 1.0)
    }

    /// What a screen reader hears.
    fn spoken(&self) -> String {
        let mut text = format!("{} {}", self.name, self.value);
        if let Some(limit) = &self.limit {
            text.push_str(" / ");
            text.push_str(limit);
        }
        text
    }
}

fn status_ink(t: &Tokens, status: Status) -> Color32 {
    match status {
        Status::Error => t.color.error.solid,
        Status::Warning => t.color.warning.solid,
        _ => t.color.success.solid,
    }
}

fn paint_bar(ui: &Ui, t: &Tokens, rect: Rect, f: &MeterFigure) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let w = rect.width();
    let rail = Rect::from_center_size(rect.center(), vec2(w, PROGRESS_RAIL));
    let round = PROGRESS_RAIL / 2.0;
    let p = ui.painter();
    p.rect_filled(rail, round, t.color.fill.control);
    if let Some(share) = f.share {
        let part = (share * METER_LIMIT_AT).clamp(0.0, 1.0);
        let ink = if f.is_over() {
            status_ink(t, f.over)
        } else {
            status_ink(t, Status::Success)
        };
        if part > 0.0 {
            let fill = rail.with_max_x(rail.left() + (w * part).max(round * 2.0));
            p.rect_filled(fill, round, ink);
        }
    }
    if f.limit.is_some() {
        let x = rail.left() + w * METER_LIMIT_AT;
        p.vline(x, rect.y_range(), Stroke::new(TICK, t.color.text.primary));
    }
}

/// Paints the figures right-aligned at `right` on the line `y`: the value, then the limit
/// muted. Returns where they start.
fn paint_figures(ui: &Ui, t: &Tokens, right: egui::Pos2, f: &MeterFigure) -> f32 {
    let p = ui.painter();
    let style = &t.ty.numeric_small;
    let mut left = right.x;
    if let Some(limit) = &f.limit {
        let tail = format!(" / {limit}");
        let r = p.text(
            right,
            Align2::RIGHT_CENTER,
            tail,
            style.font_id(),
            t.color.text.muted,
        );
        left = r.left();
    }
    let ink = if f.is_over() {
        status_ink(t, f.over)
    } else {
        t.color.text.primary
    };
    let r = p.text(
        pos2(left, right.y),
        Align2::RIGHT_CENTER,
        &f.value,
        style.font_id(),
        ink,
    );
    r.left()
}

/// A named meter over two lines, as wide as the `Ui`: the name and the figures, then the
/// bar.
pub fn meter_block(ui: &mut Ui, f: &MeterFigure) -> Response {
    let t = ui.tokens();
    let w = ui.available_width();
    let line = t.ty.small.line;
    let (rect, response) = ui.allocate_exact_size(vec2(w, line + METER_HEIGHT), Sense::hover());
    if ui.is_rect_visible(rect) {
        let head = rect.with_max_y(rect.top() + line);
        let ink = t.color.text.muted;
        paint::text_in(ui, head, Align2::LEFT_CENTER, &t.ty.small, &f.name, ink);
        paint_figures(ui, &t, head.right_center(), f);
        paint_bar(ui, &t, rect.with_min_y(head.bottom()), f);
    }
    crate::a11y::name(&response, Role::Meter, true, &f.spoken(), None, None);
    response
}

/// A named meter on one line, as wide as the `Ui`: the name, the bar, the figures.
pub fn meter_line(ui: &mut Ui, f: &MeterFigure) -> Response {
    let t = ui.tokens();
    let w = ui.available_width();
    let h = t.ty.small.line.max(METER_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let ink = t.color.text.muted;
        paint::text_in(ui, rect, Align2::LEFT_CENTER, &t.ty.small, &f.name, ink);
        let figures = paint_figures(ui, &t, rect.right_center(), f);
        let gap = t.space.gap;
        let left = rect.left() + LINE_NAME;
        let right = figures - gap;
        if right > left {
            let at = Rect::from_min_max(pos2(left, rect.top()), pos2(right, rect.bottom()));
            paint_bar(ui, &t, at, f);
        }
    }
    crate::a11y::name(&response, Role::Meter, true, &f.spoken(), None, None);
    response
}
