//! Drawing Board Setup's rule pages and DRC page; the Net Classes page is in
//! [`grid`].

use egui::{Role, Ui, WidgetInfo};
use reda_engine::model::{DrcCheck, Limit, RuleKind, Severity, SilkMaskMode, ZoneNameScheme};

use super::length::mm;
use super::model::{
    ANGLES, BoardSetupDraft, ClassKey, PasteMode, RecordKey, RuleField, SPOKES, STYLES, ValueKind,
    class_field, connection_value_name, kind_name, style_name, target_name,
};
use super::{DrcPage, Rule, Section};
use crate::settings::layout;
use crate::settings::{PageCx, Problem, choice_toggle, field, strong};
use crate::show_on_board::Shown;
use crate::theme::TokensExt as _;
use crate::tr;
use crate::widgets::{self, Column};

mod actions;
mod grid;
mod profile;
mod scoped;
mod stackup;
mod teardrops;

pub use grid::net_classes_page;
pub use stackup::stackup_page;

const SEVERITIES: [Severity; 3] = [Severity::Error, Severity::Warning, Severity::Off];
/// A length field: room for a value such as `-0.125` in the body text.
const LENGTH_WIDTH: f32 = 96.0;
/// The Zone naming scheme's dropdown: the longest scheme fits.
const ZONE_SCHEME_WIDTH: f32 = 220.0;
/// The silkscreen-to-mask mode's dropdown.
const SILK_MODE_WIDTH: f32 = 180.0;

pub(super) fn severity_name(severity: Severity) -> String {
    match severity {
        Severity::Error => tr!("severity-error"),
        Severity::Warning => tr!("severity-warning"),
        Severity::Off => tr!("severity-off"),
    }
}

/// A DRC check's name for the user.
pub fn check_name(check: DrcCheck) -> String {
    match check {
        DrcCheck::Clearance => tr!("check-clearance"),
        DrcCheck::ShortCircuit => tr!("check-short-circuit"),
        DrcCheck::ShortedCopper => tr!("check-shorted-copper"),
        DrcCheck::NetTieNotJoined => tr!("check-net-tie-not-joined"),
        DrcCheck::TrackWidth => tr!("check-track-width"),
        DrcCheck::DiffPairUncoupled => tr!("check-diff-pair-uncoupled"),
        DrcCheck::DiffPairSkew => tr!("check-diff-pair-skew"),
        DrcCheck::BrokenSignalPath => tr!("check-broken-signal-path"),
        DrcCheck::Length => tr!("check-length"),
        DrcCheck::MatchedLength => tr!("check-matched-length"),
        DrcCheck::LengthUnmeasured => tr!("check-length-unmeasured"),
        DrcCheck::PackageDelayMissing => tr!("check-package-delay-missing"),
        DrcCheck::ImpedanceUncovered => tr!("check-impedance-uncovered"),
        DrcCheck::ReturnPath => tr!("check-return-path"),
        DrcCheck::ReturnVia => tr!("check-return-via"),
        DrcCheck::ViaCount => tr!("check-via-count"),
        DrcCheck::AcuteAngle => tr!("check-acute-angle"),
        DrcCheck::ViaSpan => tr!("check-via-span"),
        DrcCheck::MicroviaSize => tr!("check-microvia-size"),
        DrcCheck::AspectRatio => tr!("check-aspect-ratio"),
        DrcCheck::MaxStack => tr!("check-max-stack"),
        DrcCheck::SilkWidth => tr!("check-silk-width"),
        DrcCheck::SilkTextHeight => tr!("check-silk-text-height"),
        DrcCheck::ViaSize => tr!("check-via-size"),
        DrcCheck::HoleSize => tr!("check-hole-size"),
        DrcCheck::AnnularRing => tr!("check-annular-ring"),
        DrcCheck::HoleToHole => tr!("check-hole-to-hole"),
        DrcCheck::EdgeClearance => tr!("check-edge-clearance"),
        DrcCheck::EdgeConnectorWithoutPads => tr!("check-edge-connector-without-pads"),
        DrcCheck::PlatedEdgeNetsDiffer => tr!("check-plated-edge-nets-differ"),
        DrcCheck::EdgeConnectorOnPlatedEdge => tr!("check-edge-connector-on-plated-edge"),
        DrcCheck::PlatedEdgeWithoutNet => tr!("check-plated-edge-without-net"),
        DrcCheck::PlatedEdgeUnconnected => tr!("check-plated-edge-unconnected"),
        DrcCheck::Keepout => tr!("check-keepout"),
        DrcCheck::FootprintOutsideBoard => tr!("check-footprint-outside-board"),
        DrcCheck::ComponentHeight => tr!("check-component-height"),
        DrcCheck::HeightUnknown => tr!("check-height-unknown"),
        DrcCheck::Unrouted => tr!("check-unrouted"),
        DrcCheck::CopperWithoutNet => tr!("check-copper-without-net"),
        DrcCheck::Dangling => tr!("check-dangling"),
        DrcCheck::PoorConnection => tr!("check-poor-connection"),
        DrcCheck::ViaUnderSmd => tr!("check-via-under-smd"),
        DrcCheck::CourtyardOverlap => tr!("check-courtyard-overlap"),
        DrcCheck::SilkToMask => tr!("check-silk-to-mask"),
        DrcCheck::SilkToEdge => tr!("check-silk-to-edge"),
        DrcCheck::ZeroLengthTrack => tr!("check-zero-length-track"),
        DrcCheck::MicroSegment => tr!("check-micro-segment"),
        DrcCheck::DuplicateCopper => tr!("check-duplicate-copper"),
        DrcCheck::ZeroAreaZone => tr!("check-zero-area-zone"),
        DrcCheck::DeadCopper => tr!("check-dead-copper"),
        DrcCheck::EmptyZone => tr!("check-empty-zone"),
        DrcCheck::ShelvedZone => tr!("check-shelved-zone"),
        DrcCheck::OutOfSync => tr!("check-out-of-sync"),
        DrcCheck::OpeningCollapsed => tr!("check-opening-collapsed"),
        DrcCheck::RuleInvalid => tr!("check-rule-invalid"),
        DrcCheck::RuleOutsidePreset => tr!("check-rule-outside-preset"),
    }
}

/// Error / Warning / Off for `check`, each announced as "<check>: <severity>".
fn severity_choice(ui: &mut Ui, board: &mut BoardSetupDraft, check: DrcCheck) {
    let name = check_name(check);
    ui.horizontal(|ui| {
        for severity in SEVERITIES {
            let label = severity_name(severity);
            let chosen = board.severity(check) == severity;
            let accessible = tr!(
                "board-setup-severity-choice",
                check = name.as_str(),
                severity = label.as_str()
            );
            if choice_toggle(ui, chosen, &label, &accessible).clicked() {
                board.set_severity(check, severity);
            }
        }
    });
}

fn no_pcb(ui: &mut Ui, board: &BoardSetupDraft) -> bool {
    if board.has_pcb() {
        return false;
    }
    layout::muted(ui, tr!("board-setup-no-pcb"));
    true
}

/// The strictest job preset limit on `f`, as shown beside its value: "JLCPCB: at least
/// 0.1". Empty when no job preset limits it.
pub fn limit_text(board: &BoardSetupDraft, f: RuleField) -> Option<String> {
    let (limit, value, preset) = board.strictest(f)?;
    let value = mm(value);
    Some(match limit {
        Limit::Min => tr!("board-setup-limit-min", preset = preset, value = value),
        Limit::Max => tr!("board-setup-limit-max", preset = preset, value = value),
    })
}

/// A rule's page: "Apply Fab Preset Rules…", then each check with its board-wide values
/// (and the strictest Fab Preset limit beside each), its Net Class overrides and its
/// severity.
pub fn rule_page(ui: &mut Ui, cx: &mut PageCx<'_>, rule: Rule, board: &mut BoardSetupDraft) {
    if no_pcb(ui, board) {
        return;
    }
    let t = ui.tokens();
    // The rows mark what the notes say about them.
    if let Some(project) = cx.shell.engine().project() {
        let _ = board.drafted(project);
    }
    if rule.has_fab_preset() {
        actions::rule_actions(ui, cx, board, Some(rule));
    }
    if rule == Rule::Teardrops {
        teardrops::outcomes(ui, cx);
    }
    if rule == Rule::ZoneConnections {
        ui.add_space(t.space.stack);
        zone_scheme(ui, board);
    }
    for (i, section) in rule.sections().iter().enumerate() {
        match section_heading(rule, i, section) {
            Some(heading) => layout::group(ui, &heading),
            None => ui.add_space(t.space.section),
        }
        ui.add_space(t.space.stack);
        section_ui(ui, cx, section, board);
        let kind = section.fields[0].rule().0;
        if scoped::has_children(kind)
            && let Some(project) = cx.shell.engine().project()
            && project.pcb().is_some()
        {
            ui.push_id(("layer-rules", i), |ui| {
                scoped::rule_section(ui, project, board, kind, section.fields)
            });
        }
    }
    for &check in rule.extra_checks() {
        ui.add_space(t.space.stack);
        ui.horizontal(|ui| {
            layout::text(ui, tr!("board-setup-severity", check = check_name(check)));
            severity_choice(ui, board, check);
        });
    }
    if rule == Rule::ComponentHeight {
        ui.add_space(t.space.stack);
        layout::muted(ui, tr!("board-setup-height-note"));
    }
    if rule == Rule::DiffPairs {
        ui.add_space(t.space.stack);
        layout::muted(ui, tr!("board-setup-pairs-note"));
    }
    if rule == Rule::ReturnPath {
        ui.add_space(t.space.stack);
        layout::muted(ui, tr!("board-setup-return-path-note"));
    }
    let kinds: Vec<RuleKind> = rule
        .sections()
        .iter()
        .map(|s| s.fields[0].rule().0)
        .collect();
    notes(ui, cx, board, |n| {
        n.kind.is_some_and(|k| kinds.contains(&k))
    });
    if std::mem::take(&mut board.show_rule_areas) {
        cx.show_rule_areas();
    }
    ui.add_space(t.space.section);
    layout::muted(ui, tr!("board-setup-units"));
}

/// The validation notes `keep` picks, on the rules as drafted, under a heading: each a
/// warning mark and the note. Nothing when there are none.
pub fn notes(
    ui: &mut Ui,
    cx: &PageCx<'_>,
    board: &BoardSetupDraft,
    keep: impl Fn(&reda_engine::pcb::rules::validation::Note) -> bool,
) {
    let Some(drafted) = cx.shell.engine().project().and_then(|p| board.drafted(p)) else {
        return;
    };
    let notes: Vec<_> = drafted.notes.iter().filter(|n| keep(n)).collect();
    if notes.is_empty() {
        return;
    }
    let t = ui.tokens();
    ui.add_space(t.space.section);
    layout::group(ui, &tr!("board-setup-notes"));
    ui.add_space(t.space.stack);
    for note in notes {
        note_line(ui, &note.message);
    }
}

/// One note: the warning mark, then the text, wrapped.
pub fn note_line(ui: &mut Ui, text: &str) {
    let t = ui.tokens();
    ui.horizontal_top(|ui| {
        ui.add(widgets::status_mark(widgets::Status::Warning));
        let text = t.ty.body.rich(text).color(t.color.text.primary);
        ui.add(egui::Label::new(text).wrap());
    });
}

/// A section's heading: its check's name on a page with several, else what it is about.
fn section_heading(rule: Rule, i: usize, section: &Section) -> Option<String> {
    if let Some(RuleField::Teardrop(kind, _)) = section.fields.first() {
        return Some(super::model::tear_target_name(*kind));
    }
    if let Some(target) = section.target {
        return Some(target_name(target));
    }
    match section.check {
        Some(DrcCheck::ViaSize) => Some(tr!("board-setup-drilled-vias")),
        Some(DrcCheck::MicroviaSize) => Some(tr!("board-setup-micro-vias")),
        Some(check) if rule.sections().len() > 1 => Some(check_name(check)),
        Some(_) => None,
        None if rule == Rule::MaskPaste && i == 0 => Some(tr!("board-setup-solder-mask")),
        None => Some(tr!("board-setup-paste-heading")),
    }
}

fn section_ui(ui: &mut Ui, cx: &mut PageCx<'_>, section: &Section, board: &mut BoardSetupDraft) {
    let t = ui.tokens();
    let salt = section.fields[0];
    let kind = salt.rule().0;
    let project = cx.shell.engine().project();
    let pcb = project.and_then(|p| p.pcb());
    widgets::form(("board-setup-rule", salt)).show(ui, |ui| {
        if kind.accepts_profile()
            && let Some(pcb) = pcb
        {
            let label = tr!("board-rule-profile-board-wide");
            ui.add(widgets::form_name(&label));
            profile::picker(ui, pcb, board, &RecordKey::BOARD, kind, &label);
            ui.end_row();
        }
        for f in section.board_fields() {
            if f == RuleField::PastePercent {
                continue;
            }
            if f == RuleField::PasteExpansion {
                paste(ui, cx, board);
                ui.end_row();
                continue;
            }
            let label = f.board_wide_label();
            ui.add(widgets::form_name(&label));
            let problem = cx.problem(&f.problem_field());
            let mut text = board.rule(f).to_owned();
            ui.horizontal(|ui| {
                let cell = profile::Cell {
                    key: &RecordKey::BOARD,
                    field: f,
                    label: &label,
                    problem,
                };
                profile::value_cell(ui, pcb, board, &cell, &mut text);
                if f == RuleField::MaskTop {
                    mask_link(ui, board);
                }
                if let Some(limit) = limit_text(board, f) {
                    layout::muted(ui, limit);
                }
            });
            if text != board.rule(f) {
                board.set_rule(f, text);
            }
            ui.end_row();
        }
        if section.check == Some(DrcCheck::SilkToMask) {
            silk_mode(ui, board);
            ui.end_row();
        }
    });
    if scoped::has_children(kind)
        && let Some(pcb) = pcb
    {
        let fields: Vec<RuleField> = section.fields.to_vec();
        ui.push_id(("board-children", salt), |ui| {
            scoped::child_table(ui, pcb, board, &scoped::Owner::board(), kind, &fields);
        });
    }
    let what = tr!("board-setup-board-wide-kind", kind = kind_name(kind));
    show_button(
        ui,
        cx,
        &what,
        board.shown(kind, ClassKey::Default).into_iter().collect(),
    );
    ui.add_space(t.space.section);
    if kind.accepts_net_class() {
        class_overrides(ui, cx, section, board);
    }
    if let Some(check) = section.check {
        ui.add_space(t.space.stack);
        ui.horizontal(|ui| {
            layout::text(ui, tr!("board-setup-severity", check = check_name(check)));
            severity_choice(ui, board, check);
        });
    }
}

fn class_overrides(
    ui: &mut Ui,
    cx: &mut PageCx<'_>,
    section: &Section,
    board: &mut BoardSetupDraft,
) {
    let salt = section.fields[0];
    let kind = salt.rule().0;
    let overrides = section.fields;
    let classes: Vec<(ClassKey, String)> = board
        .live_classes()
        .map(|c| (c.key(), c.name().to_owned()))
        .collect();
    strong(ui, tr!("board-setup-overrides"));
    let children = scoped::has_children(kind);
    let mut show: Option<Vec<Shown>> = None;
    if classes.is_empty() {
        layout::muted(ui, tr!("board-setup-no-classes"));
    } else {
        let columns = std::iter::repeat_n(
            Column::auto(),
            3 + overrides.len() + usize::from(kind.accepts_profile()),
        );
        let pcb = cx.shell.engine().project().and_then(|p| p.pcb());
        // A table of many values is wider than the page: it scrolls sideways on its own.
        egui::ScrollArea::horizontal()
            .id_salt(("board-setup-overrides-scroll", salt))
            .show(ui, |ui| {
                widgets::table(("board-setup-overrides", salt))
                    .columns(columns)
                    .show(ui, |table| {
                        table.header(|h| {
                            h.text(tr!("board-setup-net-class"));
                            h.empty();
                            if kind.accepts_profile() {
                                h.text(tr!("board-rule-profile"));
                            }
                            for f in overrides {
                                h.text(column_name(*f));
                            }
                            h.empty();
                        });
                        for (key, name) in classes {
                            let owner = match key {
                                ClassKey::Existing(class) if children => Some(scoped::Owner {
                                    scope: reda_engine::model::RuleScope::class(class),
                                    name: name.clone(),
                                }),
                                _ => None,
                            };
                            let mut open = false;
                            table.row(|row| {
                                row.ui(|ui| {
                                    if let Some(owner) = &owner {
                                        open = scoped::expander(ui, owner, kind);
                                    }
                                    ui.label(&name);
                                    if let Some(owner) = &owner {
                                        let below = board.area_values_below(&owner.scope, kind);
                                        scoped::area_below_mark(ui, &below);
                                    }
                                });
                                let what = tr!(
                                    "board-setup-override",
                                    class = name.as_str(),
                                    rule = kind_name(kind)
                                );
                                let shown: Vec<Shown> =
                                    board.shown(kind, key).into_iter().collect();
                                row.ui(|ui| {
                                    if show_button_ui(ui, &what, !shown.is_empty()) {
                                        show = Some(shown);
                                    }
                                });
                                let record = RecordKey::Row(key);
                                if kind.accepts_profile() {
                                    row.ui(|ui| {
                                        if let Some(pcb) = pcb {
                                            let label = profile::label(&name, kind);
                                            profile::picker(ui, pcb, board, &record, kind, &label);
                                        }
                                    });
                                }
                                for &f in overrides {
                                    let label = tr!(
                                        "board-setup-override",
                                        class = name.as_str(),
                                        rule = f.name()
                                    );
                                    let problem = cx.problem(&class_field(key, &f.id()));
                                    row.ui(|ui| {
                                        let old = board.class_override(key, f).to_owned();
                                        let mut value = old.clone();
                                        let cell = profile::Cell {
                                            key: &record,
                                            field: f,
                                            label: &label,
                                            problem,
                                        };
                                        profile::value_cell(ui, pcb, board, &cell, &mut value);
                                        if value != old {
                                            board.set_class_override(key, f, &value);
                                        }
                                    });
                                }
                                row.empty();
                            });
                            if open && let (Some(owner), Some(pcb)) = (&owner, pcb) {
                                scoped::child_rows(table, pcb, board, owner, kind, overrides, 2);
                            }
                        }
                    });
            });
    }
    if let Some(shown) = show {
        cx.shell.show_on_board(&shown);
    }
    let note = match section.check {
        Some(DrcCheck::ViaSize) => tr!("board-setup-via-overrides-note"),
        Some(DrcCheck::MicroviaSize) => tr!("board-setup-microvia-overrides-note"),
        _ => tr!("board-setup-overrides-note"),
    };
    layout::muted(ui, note);
}

/// Show on board for one row, announced as "Show <what> on board"; disabled for a
/// class not applied yet.
pub fn show_button(ui: &mut Ui, cx: &mut PageCx<'_>, what: &str, shown: Vec<Shown>) {
    if show_button_ui(ui, what, !shown.is_empty()) {
        cx.shell.show_on_board(&shown);
    }
}

/// Show on board for one row, enabled when `on`; whether it was clicked.
fn show_button_ui(ui: &mut Ui, what: &str, on: bool) -> bool {
    let label = tr!("board-setup-show-of", what = what);
    let button = ui.add_enabled(on, widgets::button(tr!("board-setup-show")));
    button.widget_info(|| WidgetInfo::labeled(Role::Button, on, &label));
    button.clicked()
}

/// A value's column in an override table: a Zone connection's value without its
/// target, which the section heading names.
fn column_name(f: RuleField) -> String {
    match f {
        RuleField::Connection(_, v) => connection_value_name(v),
        f => f.name(),
    }
}

/// The widget for one value, announced as `label`: a text field for lengths,
/// percentages, ratios and counts, a checkbox for a board-wide flag, else a drop-down. With `inherit` (a
/// Net Class override) every drop-down also offers "Inherited", which leaves it empty.
pub fn value_field(
    ui: &mut Ui,
    f: RuleField,
    label: &str,
    value: &mut String,
    inherit: bool,
    problem: Option<&Problem>,
) {
    let options: &[&str] = match f.kind() {
        ValueKind::Length
        | ValueKind::Signed
        | ValueKind::Percent
        | ValueKind::SizePercent
        | ValueKind::Ratio
        | ValueKind::Count
        | ValueKind::Degrees
        | ValueKind::Measure => {
            field(ui, label, value, LENGTH_WIDTH, problem);
            return;
        }
        ValueKind::Flag if !inherit => {
            let mut on = value == "true";
            let response = ui.add(widgets::checkbox(&mut on, ""));
            response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, label));
            if response.changed() {
                *value = on.to_string();
            }
            return;
        }
        ValueKind::Flag => &["true", "false"],
        ValueKind::Style => &STYLES,
        ValueKind::Spokes => &SPOKES,
        ValueKind::Angle => &ANGLES,
    };
    let shown = |option: &str| match option {
        "" => tr!("board-setup-inherited"),
        "true" => tr!("board-setup-yes"),
        "false" => tr!("board-setup-no"),
        other if f.kind() == ValueKind::Style => style_name(other),
        other => other.to_owned(),
    };
    let mut chosen = value.clone();
    let combo = widgets::dropdown(("board-setup-value", label), shown(value))
        .width(LENGTH_WIDTH)
        .show(ui, |ui| {
            if inherit {
                widgets::choice_value(ui, &mut chosen, String::new(), shown(""));
            }
            for option in options {
                widgets::choice_value(ui, &mut chosen, (*option).to_owned(), shown(option));
            }
        });
    combo
        .response
        .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, label));
    if let Some(problem) = problem {
        crate::settings::problem_label(ui, problem);
    }
    if chosen != *value {
        *value = chosen;
    }
}

/// The toggle that links the top and bottom mask expansions.
fn mask_link(ui: &mut Ui, board: &mut BoardSetupDraft) {
    let mut linked = board.mask_linked();
    let label = tr!("board-setup-mask-link");
    if ui.add(widgets::checkbox(&mut linked, label)).changed() {
        board.set_mask_linked(linked);
    }
}

/// The paste expansion: absolute or a percentage, then the value.
fn paste(ui: &mut Ui, cx: &PageCx<'_>, board: &mut BoardSetupDraft) {
    ui.add(widgets::form_name(tr!("board-setup-paste-mode")));
    ui.horizontal(|ui| {
        let mut mode = board.paste_mode();
        for (m, name) in [
            (PasteMode::Absolute, tr!("board-setup-paste-absolute")),
            (PasteMode::Percent, tr!("board-setup-paste-percent-mode")),
        ] {
            if choice_toggle(ui, mode == m, &name, &name).clicked() {
                mode = m;
            }
        }
        if mode != board.paste_mode() {
            board.set_paste_mode(mode);
        }
        let f = match mode {
            PasteMode::Absolute => RuleField::PasteExpansion,
            PasteMode::Percent => RuleField::PastePercent,
        };
        let label = f.board_wide_label();
        let problem = cx.problem(&f.problem_field());
        value_field(ui, f, &label, board.rule_mut(f), false, problem);
    });
}

/// The board's Zone naming scheme.
fn zone_scheme(ui: &mut Ui, board: &mut BoardSetupDraft) {
    let label = tr!("board-setup-zone-scheme");
    ui.horizontal(|ui| {
        layout::text(ui, &label);
        let mut scheme = board.zone_name_scheme();
        let name = |s: ZoneNameScheme| {
            serde_json::to_value(s)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default()
        };
        let combo = widgets::dropdown("board-setup-zone-scheme", name(scheme))
            .width(ZONE_SCHEME_WIDTH)
            .show(ui, |ui| {
                for s in [
                    ZoneNameScheme::NetLxxPxxx,
                    ZoneNameScheme::LxxNetPxxx,
                    ZoneNameScheme::NetLayernamePxxx,
                    ZoneNameScheme::LayernameNetPxxx,
                ] {
                    widgets::choice_value(ui, &mut scheme, s, name(s));
                }
            });
        combo
            .response
            .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, &label));
        if scheme != board.zone_name_scheme() {
            board.set_zone_name_scheme(scheme);
        }
    });
    layout::muted(ui, tr!("board-setup-zone-scheme-note"));
}

/// What `silk_to_mask` measures silkscreen against.
fn silk_mode(ui: &mut Ui, board: &mut BoardSetupDraft) {
    let label = tr!("board-setup-silk-mode");
    ui.add(widgets::form_name(&label));
    let name = |mode: SilkMaskMode| match mode {
        SilkMaskMode::ExposedCopper => tr!("board-setup-silk-mode-copper"),
        SilkMaskMode::MaskOpening => tr!("board-setup-silk-mode-opening"),
    };
    let mut mode = board.silk_mode();
    let combo = widgets::dropdown("board-setup-silk-mode", name(mode))
        .width(SILK_MODE_WIDTH)
        .show(ui, |ui| {
            for m in [SilkMaskMode::ExposedCopper, SilkMaskMode::MaskOpening] {
                widgets::choice_value(ui, &mut mode, m, name(m));
            }
        });
    combo
        .response
        .widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, &label));
    if mode != board.silk_mode() {
        board.set_silk_mode(mode);
    }
}

/// The DRC page: every check's severity, with the values that sit beside their checks.
pub fn drc_page(ui: &mut Ui, cx: &mut PageCx<'_>, board: &mut BoardSetupDraft) {
    if no_pcb(ui, board) {
        return;
    }
    let t = ui.tokens();
    widgets::table("board-setup-drc")
        .columns([Column::auto(), Column::auto(), Column::auto()])
        .show(ui, |table| {
            for &check in DrcCheck::ALL {
                table.row(|row| {
                    row.text(check_name(check));
                    row.ui(|ui| severity_choice(ui, board, check));
                    match DrcPage::VALUES.iter().find(|(c, _)| *c == check) {
                        Some(&(_, f)) => row.ui(|ui| {
                            let label = f.board_wide_label();
                            layout::text(ui, &label);
                            let problem = cx.problem(&f.problem_field());
                            field(ui, &label, board.rule_mut(f), LENGTH_WIDTH, problem);
                        }),
                        None => row.empty(),
                    }
                });
            }
        });
    ui.add_space(t.space.section);
    layout::muted(ui, tr!("board-setup-units"));
}
