//! What `project.open` re-solved: Impedance Profile rows whose stored figures moved, as
//! after a solver refinement. The figures
//! are re-solved in memory on open; this dialog tells the user which rows moved, naming
//! the profile and Layer with the stored and new figures.

use egui::{Id, Role, WidgetInfo};
use reda_engine::model::{Project, RowSolved, Uuid};
use serde::Deserialize;
use serde_json::Value;

use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::widgets::{self, Column};
use crate::{modal, tr};

/// One moved row, as `project.open` reports it.
#[derive(Deserialize)]
struct Moved {
    name: String,
    layer: Uuid,
    #[serde(default)]
    stored: Option<RowSolved>,
    #[serde(default)]
    now: Option<RowSolved>,
}

/// One moved row as the dialog lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub profile: String,
    pub layer: String,
    pub stored: String,
    pub now: String,
}

/// A length in mm to the micrometre.
fn mm(nm: i64) -> String {
    format!("{:.3}", nm as f64 / 1e6)
}

/// A row record as one line of figures: the dimensions it used and the impedance; `none`
/// stands for no record.
fn figures(solved: Option<&RowSolved>, none: String) -> String {
    match solved {
        None => none,
        Some(RowSolved::NoSolution(_)) => tr!("impedance-moved-no-solution"),
        Some(RowSolved::Figures(f)) => {
            let mut parts = Vec::new();
            if let Some(width) = f.width {
                parts.push(tr!("impedance-moved-width", width = mm(width.0)));
            }
            if let Some(gap) = f.gap {
                parts.push(tr!("impedance-moved-gap", gap = mm(gap.0)));
            }
            if let Some(gap) = f.side_gap {
                parts.push(tr!("impedance-moved-side-gap", gap = mm(gap.0)));
            }
            parts.push(format!("{:.2} Ω", f.impedance as f64 / 1e3));
            parts.join(", ")
        }
    }
}

/// The lines for `project.open`'s result `out`, naming Layers as `project`'s board does.
pub(crate) fn lines(project: Option<&Project>, out: &Value) -> Vec<Line> {
    // `project.open` is no edit, so its result comes without the `{changes, result}` envelope.
    let result = out.get("result").unwrap_or(out);
    let moved: Vec<Moved> =
        serde_json::from_value(result["impedance_moved"].clone()).unwrap_or_default();
    let pcb = project.and_then(Project::pcb);
    moved
        .into_iter()
        .map(|m| Line {
            layer: pcb
                .and_then(|pcb| {
                    let layer = pcb.layers().layer(m.layer)?;
                    Some(crate::panels::layers::layer_name(pcb, layer))
                })
                .unwrap_or_else(|| m.layer.to_string()),
            profile: m.name,
            stored: figures(m.stored.as_ref(), tr!("impedance-moved-no-record")),
            now: figures(m.now.as_ref(), tr!("impedance-moved-none")),
        })
        .collect()
}

/// Draws the dialog while rows that moved on open wait to be seen.
pub(crate) fn show(ctx: &egui::Context, shell: &mut Shell) {
    if shell.impedance_moved().is_empty() {
        return;
    }
    let lines = shell.impedance_moved().to_vec();
    let mut done = false;
    let modal = modal::Dialog::new(
        Id::NULL.with("impedance-moved"),
        tr!("impedance-moved-title"),
    )
    .width(560.0)
    .show(ctx, |ui| {
        let t = ui.tokens();
        ui.label(tr!("impedance-moved-intro"));
        ui.add_space(t.space.stack);
        widgets::table("impedance-moved")
            .columns([
                Column::fixed(t.size.of(72.0)),
                Column::fixed(t.size.of(80.0)),
                Column::fill(),
                Column::fill(),
            ])
            .show(ui, |table| {
                table.header(|h| {
                    h.text(tr!("impedance-moved-profile"));
                    h.text(tr!("impedance-moved-layer"));
                    h.text(tr!("impedance-moved-stored"));
                    h.text(tr!("impedance-moved-now"));
                });
                for line in &lines {
                    let row = table.row_with(widgets::RowLook::default(), |row| {
                        row.text(&line.profile);
                        row.text(&line.layer);
                        row.text(&line.stored);
                        row.text(&line.now);
                    });
                    let label = tr!(
                        "impedance-moved-row",
                        profile = line.profile.as_str(),
                        layer = line.layer.as_str(),
                        stored = line.stored.as_str(),
                        now = line.now.as_str()
                    );
                    row.widget_info(|| WidgetInfo::labeled(Role::Row, true, &label));
                }
            });
        modal::buttons(ui, |ui| {
            if ui
                .add(widgets::button(tr!("impedance-moved-ok")).primary())
                .clicked()
            {
                done = true;
            }
        });
    });
    if done || modal.should_close() {
        shell.dismiss_impedance_moved();
    }
}
