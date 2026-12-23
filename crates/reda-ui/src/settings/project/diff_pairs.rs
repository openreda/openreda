//! The Differential Pairs page:
//! the switch that turns detection from Net names on or off, the suffix list, and the
//! pairs the list detects with a tick each; unticking one excludes it, so Sync leaves it
//! off the board. Applied with `project.differential_pairs.set`.

use std::collections::BTreeSet;

use egui::Ui;
use reda_engine::model::{PairDetection, Project};
use reda_engine::schematic::connectivity::{ProjectNet, project_nets};
use reda_engine::schematic::diff_pairs::{SchematicPair, detect};
use serde_json::{Map, Value, json};

use crate::pcb::pair_names::{parse_suffixes, suffix_text};
use crate::settings::{Draft, Page, PageCx, Problem, Step, field, layout};
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets;

/// The suffix field.
const SUFFIX_WIDTH: f32 = 260.0;

/// The page's drafts, and the Project's Nets to detect pairs among.
#[derive(Clone, Debug, Default)]
pub struct DiffPairsPage {
    /// Whether pairs are detected at all.
    pub detect: Draft<bool>,
    /// The suffix list as typed: `_P/_N, +/-, P/N`.
    pub suffixes: Draft<String>,
    /// The excluded pair names.
    excluded: Draft<BTreeSet<String>>,
    /// The Project's Nets, as last loaded.
    nets: Vec<ProjectNet>,
}

impl DiffPairsPage {
    /// The pairs the typed suffix list detects, excluded ones marked; `None` while the list
    /// is invalid.
    pub fn pairs(&self) -> Option<Vec<SchematicPair>> {
        let suffixes = parse_suffixes(self.suffixes.value()).ok()?;
        let excluded: Vec<String> = self.excluded.value().iter().cloned().collect();
        Some(detect(&self.nets, &suffixes, &excluded))
    }

    /// Ticks (includes) or unticks (excludes) the detected pair named `name`.
    pub fn set_ticked(&mut self, name: &str, on: bool) {
        let excluded = self.excluded.value_mut();
        if on {
            excluded.remove(name);
        } else {
            excluded.insert(name.to_owned());
        }
    }

    /// Whether the detected pair named `name` is ticked.
    pub fn ticked(&self, name: &str) -> bool {
        !self.excluded.value().contains(name)
    }
}

impl Page for DiffPairsPage {
    fn title(&self) -> String {
        tr!("settings-page-diff-pairs")
    }

    fn load(&mut self, project: &Project, reset: bool) {
        let settings = &project.props().schematic.differential_pairs;
        self.detect.load(settings.detect, reset);
        let typed = parse_suffixes(self.suffixes.value()).ok();
        let fresh = suffix_text(&settings.suffixes());
        // A list typed differently but meaning what the Project has follows the Project.
        let same = typed.is_some_and(|list| list == settings.suffixes());
        self.suffixes.load(fresh, reset || same);
        self.excluded
            .load(settings.excluded.iter().cloned().collect(), reset);
        self.nets = project_nets(project);
    }

    fn steps(&self) -> Vec<Step> {
        let mut params = Map::new();
        if self.detect.changed() {
            params.insert("detect".into(), json!(self.detect.value()));
        }
        if let Ok(list) = parse_suffixes(self.suffixes.value())
            && parse_suffixes(self.suffixes.base()).ok() != Some(list.clone())
        {
            let list: Vec<[String; 2]> = list.into_iter().map(|(p, n)| [p, n]).collect();
            params.insert("suffixes".into(), json!(list));
        }
        if self.excluded.changed() {
            params.insert("excluded".into(), json!(self.excluded.value()));
        }
        if params.is_empty() {
            return Vec::new();
        }
        vec![Step::new(
            "project.differential_pairs.set",
            Value::Object(params),
        )]
    }

    fn has_defaults(&self) -> bool {
        true
    }

    /// Detection on, the shipped suffix list, nothing excluded.
    fn reset_to_defaults(&mut self, _shell: &mut crate::shell::Shell) {
        self.detect.set(true);
        self.suffixes
            .set(suffix_text(&PairDetection::shipped_suffixes()));
        self.excluded.set(BTreeSet::new());
    }

    fn problems(&self) -> Vec<Problem> {
        match parse_suffixes(self.suffixes.value()) {
            Ok(_) => Vec::new(),
            Err(why) => vec![Problem::new("suffixes", why)],
        }
    }

    fn show(&mut self, ui: &mut Ui, cx: &mut PageCx<'_>) {
        let t = ui.tokens();
        layout::muted(ui, tr!("settings-diff-pairs-note"));
        ui.add_space(t.space.stack);
        ui.add(widgets::checkbox(
            self.detect.value_mut(),
            tr!("settings-diff-pairs-detect"),
        ));
        let on = *self.detect.value();
        ui.add_enabled_ui(on, |ui| {
            let problem = cx.problem("suffixes").cloned();
            widgets::form("settings-diff-pairs-form").show(ui, |ui| {
                let label = tr!("pair-names-suffixes");
                ui.add(widgets::form_name(&label));
                field(
                    ui,
                    &label,
                    self.suffixes.value_mut(),
                    SUFFIX_WIDTH,
                    problem.as_ref(),
                );
                ui.end_row();
            });
            layout::group(ui, &tr!("settings-diff-pairs-detected"));
            let Some(pairs) = self.pairs() else {
                return;
            };
            if pairs.is_empty() {
                layout::muted(ui, tr!("settings-diff-pairs-none"));
                return;
            }
            for pair in &pairs {
                let mut ticked = self.ticked(&pair.name);
                let text = tr!(
                    "pair-names-row",
                    name = pair.name.clone(),
                    positive = pair.positive_board.clone(),
                    negative = pair.negative_board.clone()
                );
                if ui.add(widgets::checkbox(&mut ticked, text)).changed() {
                    self.set_ticked(&pair.name, ticked);
                }
            }
        });
    }
}
