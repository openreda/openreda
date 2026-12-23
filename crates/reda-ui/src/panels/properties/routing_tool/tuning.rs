//! The Tuning Tool in Properties (prototype
//! `props-tool-tuning`, variants B and C).
//!
//! - **Head:** the member tuned and its Layer, the length gauge narrow with the figure in
//!   words, and the chosen shape drawn with its settings tagged on it, following the
//!   fields ([`tuning_art`](super::tuning_art)).
//! - **Shape:** the shape and the corner style as tiles, then the shape's own settings.
//!   They are the Tuning Pattern record, `defaults.pcb.tuning_pattern`, written as a
//!   Tool's options are ([`crate::object_defaults::edit`]).
//! - **Aim:** the member the pattern is narrowed to, the aim's mode and its value, the
//!   window and who sets each end (`pcb.tuning.aim`), under One Track
//!   (`pcb.tuning.mode:one_track`); Stop at the aim
//!   (`pcb.tuning.clip_to_aim`) and the gauge by the cursor (`pcb.route.show_gauge`).
//!
//! In the compact layout the Shape tab holds the tiles, the drawing and the settings as
//! two-column cells; the Aim tab the rest.

use egui::Ui;
use reda_engine::model::geom::Nm;
use reda_engine::model::{
    CornerStyle, Member, MemberKind, TuningAim, TuningPattern, TuningSettings, TuningShape, Uuid,
};
use reda_engine::pcb::length::gauge::Gauge;
use reda_engine::pcb::tuning::tool::Placed;
use reda_engine::preferences::ToolLayout;
use serde_json::{Value, json};

use super::tuning_art as art;
use super::{Head, Out, card_gauge, compact, note, row, section, summary, units};
use crate::shell::Shell;
use crate::{tr, widgets};

/// The record's prefix.
const RECORD: &str = "defaults.pcb.tuning_pattern";

/// Whose settings and aim the controls show and change.
#[derive(Clone, Copy)]
enum Of<'a> {
    /// The Tuning Tool's: the record and the Tool's own aim.
    Tool,
    /// A placed pattern's, each change one `pcb.tuning.set`.
    Pattern(&'a TuningPattern),
}

impl Of<'_> {
    /// Asks for shape setting `key` (`amplitude.max`) of `shape` to be `value`.
    fn setting(self, shell: &Shell, shape: TuningShape, key: &str, value: Value) -> Out {
        match self {
            Of::Tool => set(shell, &format!("{}.{key}", shape.name()), value),
            Of::Pattern(p) => {
                let nested = (key.rsplit('.')).fold(value, |inner, name| json!({ name: inner }));
                Out::Run(
                    "pcb.tuning.set",
                    json!({"pattern": p.uuid, "settings": nested}),
                )
            }
        }
    }

    fn shape(self, shell: &Shell, shape: TuningShape) -> Out {
        match self {
            Of::Tool => set(shell, "shape", json!(shape)),
            Of::Pattern(p) => {
                Out::Run("pcb.tuning.set", json!({"pattern": p.uuid, "shape": shape}))
            }
        }
    }

    fn aim(self, aim: TuningAim, member: Option<Member>) -> Out {
        match self {
            Of::Tool => Out::Run("pcb.tuning.aim", json!({"aim": aim, "member": member})),
            Of::Pattern(p) => Out::Run(
                "pcb.tuning.set",
                json!({"pattern": p.uuid, "aim": aim, "member": member}),
            ),
        }
    }

    /// Tells one owner's controls and drafts from another's.
    fn salt(self, name: &str) -> String {
        match self {
            Of::Tool => name.to_owned(),
            Of::Pattern(p) => format!("{name}-{}", p.uuid),
        }
    }
}

/// The shape and the settings of placed `pattern`, as the Tool shows its own, each change
/// one `pcb.tuning.set`; disabled while the pattern is locked.
pub(in crate::panels::properties) fn pattern_shape(
    ui: &mut Ui,
    shell: &Shell,
    pattern: &TuningPattern,
    out: &mut Vec<Out>,
) {
    let (of, settings) = (Of::Pattern(pattern), pattern.settings);
    ui.add_enabled_ui(!pattern.locked, |ui| {
        art::drawing(ui, &settings, true);
        let w = ui.available_width();
        shape_tiles(ui, shell, of, settings, true, w, out);
        corner_tiles(ui, shell, of, settings, true, w, out);
        fields(ui, shell, of, settings, false, out);
    });
}

/// The aim of placed `pattern`, `now` its figures, as [`pattern_shape`].
pub(in crate::panels::properties) fn pattern_aim(
    ui: &mut Ui,
    shell: &Shell,
    pattern: &TuningPattern,
    now: &Placed,
    out: &mut Vec<Out>,
) {
    let gauge = now.gauge.as_ref();
    let view = AimView {
        of: Of::Pattern(pattern),
        members: now.members.clone(),
        narrowed: pattern.member,
        mode: pattern.aim,
        net: Some(pattern.net),
        figure: gauge.and_then(|g| Some((g.main.aim?, g.main.time))),
        gauge,
    };
    ui.add_enabled_ui(!pattern.locked, |ui| {
        aim_rows(ui, shell, view, false, out);
        if gauge.is_none() {
            note(ui, tr!("properties-tuning-no-aim"));
        }
    });
}

/// The Tool's options in `layout`; returns what its edits ask for.
pub(super) fn show(ui: &mut Ui, shell: &Shell, layout: ToolLayout) -> Vec<Out> {
    let mut out = Vec::new();
    let settings = settings(shell);
    let head = head(shell, settings);
    match layout {
        ToolLayout::Summary => summary(ui, head, |ui| {
            widgets::section(tr!("properties-tuning-tool-tab-shape"))
                .count(shape_name(settings.shape()))
                .id_salt(("routing-tool-section", "tuning-shape"))
                .default_open(true)
                .show(ui, |ui| {
                    let w = ui.available_width();
                    shape_tiles(ui, shell, Of::Tool, settings, true, w, &mut out);
                    corner_tiles(ui, shell, Of::Tool, settings, true, w, &mut out);
                    fields(ui, shell, Of::Tool, settings, false, &mut out);
                });
            section(
                ui,
                tr!("properties-tuning-tool-aim-section"),
                "tuning-aim",
                |ui| {
                    aim(ui, shell, false, &mut out);
                },
            );
        }),
        ToolLayout::Compact => {
            let tabs = [
                tr!("properties-tuning-tool-tab-shape"),
                tr!("properties-tuning-tool-tab-aim"),
            ];
            compact(ui, "tuning", head, &tabs, |ui, tab, drawing| match tab {
                0 => {
                    let w = ui.available_width();
                    shape_tiles(ui, shell, Of::Tool, settings, true, w, &mut out);
                    drawing(ui, true);
                    corner_tiles(ui, shell, Of::Tool, settings, false, w, &mut out);
                    fields(ui, shell, Of::Tool, settings, true, &mut out);
                }
                _ => aim(ui, shell, true, &mut out),
            });
        }
    }
    out
}

/// The settings the Tool places with now: the pattern in flight's, else the record's.
fn settings(shell: &Shell) -> TuningSettings {
    shell
        .tuner()
        .laid_settings()
        .copied()
        .unwrap_or_else(|| crate::pcb::tuning::record(shell).current())
}

fn shape_name(shape: TuningShape) -> String {
    match shape {
        TuningShape::Accordion => tr!("properties-tuning-tool-accordion"),
        TuningShape::Trombone => tr!("properties-tuning-tool-trombone"),
        TuningShape::Sawtooth => tr!("properties-tuning-tool-sawtooth"),
    }
}

/// The member tuned and its Layer, the gauge and the drawing.
fn head(shell: &Shell, settings: TuningSettings) -> Head<'_> {
    let pcb = shell.engine().project().and_then(|p| p.pcb());
    let subject = shell.tuner().picked().zip(pcb).map(|(picked, pcb)| {
        let layer = pcb
            .layers()
            .layer(picked.track.layer)
            .map(|l| crate::pcb::layer_control::chip_name(pcb, l))
            .unwrap_or_default();
        (picked.aim.name.clone(), layer)
    });
    Head {
        tool: tr!("properties-tuning-tool-title"),
        subject,
        idle: tr!("properties-tuning-tool-idle"),
        figures: Vec::new(),
        gauge: card_gauge(shell),
        drawing: Box::new(move |ui: &mut Ui, well: bool| art::drawing(ui, &settings, well)),
    }
}

/// Writes `key` (under the record) as a Tool option.
fn set(shell: &Shell, key: &str, value: Value) -> Out {
    let (id, params) = crate::object_defaults::edit(shell, &format!("{RECORD}.{key}"), value);
    Out::Run(id, params)
}

fn shape_tiles(
    ui: &mut Ui,
    shell: &Shell,
    of: Of<'_>,
    settings: TuningSettings,
    captions: bool,
    w: f32,
    out: &mut Vec<Out>,
) {
    let options: [(TuningShape, String, widgets::TilePaint); 3] = [
        (
            TuningShape::Accordion,
            shape_name(TuningShape::Accordion),
            art::shape_accordion,
        ),
        (
            TuningShape::Trombone,
            shape_name(TuningShape::Trombone),
            art::shape_trombone,
        ),
        (
            TuningShape::Sawtooth,
            shape_name(TuningShape::Sawtooth),
            art::shape_sawtooth,
        ),
    ];
    let current = settings.shape();
    let mut value = current;
    // The Tool's shape is chosen before the first click; the pattern in flight keeps its own.
    let placing = matches!(of, Of::Tool) && shell.tuner().placing();
    let response = ui.add_enabled(
        !placing,
        widgets::tile_picker(&mut value, &options)
            .width(w)
            .captions(captions),
    );
    if response.changed() && value != current {
        out.push(of.shape(shell, value));
    }
}

fn corner_style(settings: &TuningSettings) -> Option<CornerStyle> {
    match settings {
        TuningSettings::Accordion(s) => Some(s.corner_style),
        TuningSettings::Trombone(s) => Some(s.corner_style),
        TuningSettings::Sawtooth(_) => None,
    }
}

/// The corner style as tiles: a sawtooth has none.
fn corner_tiles(
    ui: &mut Ui,
    shell: &Shell,
    of: Of<'_>,
    settings: TuningSettings,
    captions: bool,
    w: f32,
    out: &mut Vec<Out>,
) {
    let Some(current) = corner_style(&settings) else {
        return;
    };
    let word = crate::pcb::tuning::corner_style_word;
    let heading = if captions {
        tr!("properties-tuning-tool-corner-style")
    } else {
        format!(
            "{} · {}",
            tr!("properties-tuning-tool-corner-style"),
            capitalised(&word(current))
        )
    };
    let t = crate::theme::TokensExt::tokens(ui);
    ui.label(t.ty.small.rich(heading).color(t.color.text.muted));
    let options: [(CornerStyle, String, widgets::TilePaint); 3] = [
        (
            CornerStyle::Mitered,
            capitalised(&word(CornerStyle::Mitered)),
            art::style_mitered,
        ),
        (
            CornerStyle::MiteredArcs,
            capitalised(&word(CornerStyle::MiteredArcs)),
            art::style_mitered_arcs,
        ),
        (
            CornerStyle::Rounded,
            capitalised(&word(CornerStyle::Rounded)),
            art::style_rounded,
        ),
    ];
    let mut value = current;
    let response = ui.add(
        widgets::tile_picker(&mut value, &options)
            .width(w)
            .captions(captions),
    );
    if response.changed() && value != current {
        out.push(of.setting(shell, settings.shape(), "corner_style", json!(value)));
    }
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// One setting of the shape: its tag and name, what it shows, its unit and its key.
struct Field {
    name: String,
    shown: String,
    unit: &'static str,
    key: String,
    kind: Kind,
    enabled: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Length,
    Percent,
    Degrees,
}

/// The shape's settings as fields: rows in the summary layout, two-column cells in the
/// compact one; then its checks.
fn fields(
    ui: &mut Ui,
    shell: &Shell,
    of: Of<'_>,
    settings: TuningSettings,
    cells: bool,
    out: &mut Vec<Out>,
) {
    let units = units(shell);
    let unit = match units {
        reda_engine::preferences::Units::Mm => "mm",
        reda_engine::preferences::Units::Mil => "mil",
    };
    let length = |n: Nm| super::number(n, units);
    let shape = settings.shape();
    let field = |tag: &str, name: String, shown: String, key: &str, kind: Kind| Field {
        name: format!("{tag}  {name}"),
        shown,
        unit: match kind {
            Kind::Length => unit,
            Kind::Percent => "%",
            Kind::Degrees => "°",
        },
        key: key.to_owned(),
        kind,
        enabled: true,
    };
    let space_name = |style: CornerStyle| {
        if style == CornerStyle::Rounded {
            tr!("properties-tuning-tool-radius")
        } else {
            tr!("properties-tuning-tool-space")
        }
    };
    let miter = |m: u32, style: CornerStyle| Field {
        enabled: style != CornerStyle::Rounded,
        ..field(
            "M",
            tr!("properties-tuning-tool-miter"),
            m.to_string(),
            "miter",
            Kind::Percent,
        )
    };
    let (list, single, fixed) = match settings {
        TuningSettings::Accordion(s) => (
            vec![
                field(
                    "A",
                    tr!("properties-tuning-tool-amplitude"),
                    length(s.amplitude.max),
                    "amplitude.max",
                    Kind::Length,
                ),
                field(
                    "a",
                    tr!("properties-tuning-tool-minimum"),
                    length(s.amplitude.min),
                    "amplitude.min",
                    Kind::Length,
                ),
                field(
                    "S",
                    space_name(s.corner_style),
                    length(s.space),
                    "space",
                    Kind::Length,
                ),
                miter(s.miter, s.corner_style),
            ],
            s.single_side,
            None,
        ),
        TuningSettings::Trombone(s) => (
            vec![
                field(
                    "S",
                    space_name(s.corner_style),
                    length(s.space),
                    "space",
                    Kind::Length,
                ),
                miter(s.miter, s.corner_style),
            ],
            s.single_side,
            None,
        ),
        TuningSettings::Sawtooth(s) => (
            vec![
                field(
                    "W",
                    tr!("properties-tuning-tool-tooth-width"),
                    length(s.tooth_width),
                    "tooth_width",
                    Kind::Length,
                ),
                field(
                    "H",
                    tr!("properties-tuning-tool-height"),
                    length(s.height.max),
                    "height.max",
                    Kind::Length,
                ),
                field(
                    " ",
                    tr!("properties-tuning-tool-minimum"),
                    length(s.height.min),
                    "height.min",
                    Kind::Length,
                ),
                field(
                    "α",
                    tr!("properties-tuning-tool-angle"),
                    (s.angle.0 / 1000).to_string(),
                    "angle",
                    Kind::Degrees,
                ),
                field(
                    "J",
                    tr!("properties-tuning-tool-min-joint"),
                    length(s.min_joint),
                    "min_joint",
                    Kind::Length,
                ),
            ],
            s.single_side,
            Some(s.fixed_size),
        ),
    };
    let edit = |ui: &mut Ui, f: &Field, w: f32, out: &mut Vec<Out>| {
        let key = of.salt(&format!("tuning-{}.{}", shape.name(), f.key));
        let (response, committed) = super::super::draft_number_field(
            ui,
            &key,
            Some(f.shown.clone()),
            None,
            f.unit,
            w,
            f.enabled,
        );
        let label = f.name.trim().to_owned();
        response.ctx.accesskit_node_builder(response.id, |node| {
            node.set_label(label);
        });
        let Some(text) = committed else { return };
        let value = match f.kind {
            Kind::Length => super::super::parse_length(&text, units)
                .filter(|v| *v > Nm::ZERO)
                .map(|v| json!(typed(v, units))),
            Kind::Percent => text.trim().parse::<u32>().ok().map(|v| json!(v.min(100))),
            Kind::Degrees => text
                .trim()
                .trim_end_matches('°')
                .parse::<u32>()
                .ok()
                .map(|v| json!(v)),
        };
        if let Some(value) = value {
            out.push(of.setting(shell, shape, &f.key, value));
        }
    };
    if cells {
        // Each cell is drawn by one call to `widgets::cells`: they share the edits.
        let edits = std::cell::RefCell::new(Vec::new());
        let list: Vec<widgets::Cell<'_>> = list
            .iter()
            .map(|f| {
                let edits = &edits;
                let edit = &edit;
                widgets::cell(f.name.clone(), move |ui: &mut Ui, w: f32| {
                    edit(ui, f, w, &mut edits.borrow_mut());
                })
            })
            .collect();
        widgets::cells(ui, list);
        out.extend(edits.into_inner());
    } else {
        for f in &list {
            row(ui, &f.name, |ui, w| edit(ui, f, w, out));
        }
    }
    ui.horizontal_wrapped(|ui| {
        let mut on = single;
        if ui
            .add(widgets::checkbox(
                &mut on,
                tr!("properties-tuning-tool-single-side"),
            ))
            .changed()
        {
            out.push(of.setting(shell, shape, "single_side", json!(on)));
        }
        if let Some(fixed) = fixed {
            let mut on = fixed;
            if ui
                .add(widgets::checkbox(
                    &mut on,
                    tr!("properties-tuning-tool-fixed-size"),
                ))
                .changed()
            {
                out.push(of.setting(shell, shape, "fixed_size", json!(on)));
            }
        }
    });
    if settings.shape() == TuningShape::Trombone {
        note(ui, tr!("properties-tuning-tool-trombone-note"));
    }
}

/// One Track (`pcb.tuning.mode:one_track`, the `5` key) and what it does.
fn one_track(ui: &mut Ui, shell: &Shell, out: &mut Vec<Out>) {
    let on = shell.tuner().one_track();
    let mut value = on;
    if ui
        .add(widgets::checkbox(
            &mut value,
            tr!("properties-tuning-tool-one-track"),
        ))
        .changed()
        && value != on
    {
        out.push(Out::Run("pcb.tuning.mode", json!({"mode": "one_track"})));
    }
    note(ui, tr!("properties-tuning-tool-one-track-note"));
}

/// A value that is only read, in a row or a cell.
fn read(ui: &mut Ui, text: String) {
    let t = crate::theme::TokensExt::tokens(ui);
    ui.add(egui::Label::new(t.ty.body.rich(text).color(t.color.text.primary)).wrap());
}

/// A length as the record keeps it: in the units it was typed in.
fn typed(v: Nm, units: reda_engine::preferences::Units) -> String {
    match units {
        reda_engine::preferences::Units::Mm => format!("{}mm", v.0 as f64 / 1e6),
        reda_engine::preferences::Units::Mil => format!("{}mil", v.0 as f64 / 25_400.0),
    }
}

/// The member's name for a menu: "D0 · Net".
fn member_name(name: &str, member: Member) -> String {
    let kind = match member.kind {
        MemberKind::Net => tr!("properties-tuning-tool-kind-net"),
        MemberKind::DiffPair => tr!("properties-tuning-tool-kind-pair"),
        MemberKind::SignalPath => tr!("properties-tuning-tool-kind-path"),
    };
    format!("{name} · {kind}")
}

/// Every Differential Pair, Signal Path and Net on the board but the Net tuned, by name:
/// what a Member aim may follow.
fn others(shell: &Shell, tuned: Option<Uuid>) -> Vec<(Member, String)> {
    let Some(pcb) = shell.engine().project().and_then(|p| p.pcb()) else {
        return Vec::new();
    };
    let member = |kind, id| Member { kind, id };
    let mut out: Vec<(Member, String)> = pcb
        .diff_pairs()
        .map(|d| (member(MemberKind::DiffPair, d.uuid), d.name.clone()))
        .chain(
            pcb.signal_paths()
                .map(|s| (member(MemberKind::SignalPath, s.uuid), s.name.clone())),
        )
        .chain(
            pcb.nets()
                .filter(|n| Some(n.uuid) != tuned)
                .map(|n| (member(MemberKind::Net, n.uuid), n.name.to_string())),
        )
        .collect();
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

/// A row's value, drawn given the width left.
type RowValue<'a> = Box<dyn FnOnce(&mut Ui, f32) + 'a>;

/// What the aim's rows show.
struct AimView<'a> {
    of: Of<'a>,
    /// Every member it tunes, and the one it is narrowed to.
    members: Vec<(Member, String)>,
    narrowed: Option<Member>,
    mode: TuningAim,
    /// The Net tuned, once one is.
    net: Option<Uuid>,
    /// The aim worked out, and whether it is a time.
    figure: Option<(i64, bool)>,
    /// The member's gauge, for the window.
    gauge: Option<&'a Gauge>,
}

/// The Tool's aim, then Stop at the aim, the gauge by the cursor and One Track.
fn aim(ui: &mut Ui, shell: &Shell, cells: bool, out: &mut Vec<Out>) {
    let tuner = shell.tuner();
    let picked = tuner.picked();
    let view = AimView {
        of: Of::Tool,
        members: picked.map(|p| p.members.clone()).unwrap_or_default(),
        narrowed: tuner.member(),
        mode: *tuner.aim(),
        net: picked.map(|p| p.net),
        figure: picked.map(|p| (p.aim.aim, p.aim.time)),
        gauge: picked.and_then(|p| p.gauge.as_ref()),
    };
    aim_rows(ui, shell, view, cells, out);
    // A member nothing covers: a typed aim only.
    if let Some(p) = picked
        && p.gauge.is_none()
    {
        note(
            ui,
            tr!("properties-tuning-tool-no-rule", name = p.aim.name.as_str()),
        );
    }
    let clip = shell.preferences().pcb.tuning.clip_to_aim;
    super::check(
        ui,
        "pcb.tuning.clip_to_aim",
        clip,
        tr!("properties-tuning-tool-stop-at-aim"),
        out,
    );
    let gauge_on = shell.preferences().pcb.route.show_gauge;
    super::check(
        ui,
        "pcb.route.show_gauge",
        gauge_on,
        tr!("properties-tuning-tool-show-gauge"),
        out,
    );
    one_track(ui, shell, out);
}

/// The aim: the member narrowed to, the mode and its value, the window and who sets each
/// end.
fn aim_rows(ui: &mut Ui, shell: &Shell, view: AimView<'_>, cells: bool, out: &mut Vec<Out>) {
    let units = units(shell);
    let AimView {
        of,
        members,
        narrowed,
        mode,
        net,
        figure,
        gauge,
    } = view;
    let run_aim = |aim: TuningAim, member: Option<Member>| of.aim(aim, member);
    // Tunes for: every member through the Track, or one of them.
    // What a Member aim may follow: every other Net, pair and path on the board.
    let others = others(shell, net);
    let others = &others;
    // The rows' edits, one call drawing them all.
    let edits = std::cell::RefCell::new(Vec::<Out>::new());
    let edits = &edits;
    let mut rows: Vec<(String, RowValue<'_>)> = Vec::new();
    let every = tr!(
        "properties-tuning-tool-every-member",
        count = members.len() as i64
    );
    let shown_for = narrowed
        .and_then(|m| members.iter().find(|(x, _)| *x == m))
        .map_or(every.clone(), |(m, name)| member_name(name, *m));
    let members = &members;
    rows.push((
        tr!("properties-tuning-tool-tunes-for"),
        Box::new(move |ui: &mut Ui, w: f32| {
            let menu = widgets::dropdown(of.salt("tuning-tunes-for"), shown_for)
                .width(w)
                .max_width(w)
                .show(ui, |ui| {
                    if ui.add(widgets::choice(narrowed.is_none(), every)).clicked() {
                        edits.borrow_mut().push(run_aim(mode, None));
                    }
                    for (m, name) in members {
                        let on = narrowed == Some(*m);
                        if ui.add(widgets::choice(on, member_name(name, *m))).clicked() {
                            edits.borrow_mut().push(run_aim(mode, Some(*m)));
                        }
                    }
                });
            crate::a11y::name(
                &menu.response,
                egui::Role::ComboBox,
                true,
                &tr!("properties-tuning-tool-tunes-for"),
                None,
                None,
            );
        }),
    ));
    // Aim: rules, a typed value or a member's figure.
    #[derive(Clone, Copy, PartialEq)]
    enum M {
        Rules,
        Value,
        Member,
    }
    let current = match mode {
        TuningAim::Rules => M::Rules,
        TuningAim::Value { .. } => M::Value,
        TuningAim::Member { .. } => M::Member,
    };
    rows.push((
        tr!("properties-tuning-tool-aim"),
        Box::new(move |ui: &mut Ui, _: f32| {
            let mut value = current;
            let options = [
                (M::Rules, tr!("properties-tuning-tool-aim-rules")),
                (M::Value, tr!("properties-tuning-tool-aim-value")),
                (M::Member, tr!("properties-tuning-tool-aim-member")),
            ];
            let response = ui.add(widgets::segmented(&mut value, &options));
            if response.changed() && value != current {
                let next = match value {
                    M::Rules => Some(TuningAim::Rules),
                    // A typed value starts at the aim the rules give, or the figure now.
                    M::Value => figure
                        .and_then(|(v, time)| {
                            let unit = if time { "fs" } else { "nm" };
                            let text = format!("{v}{unit}");
                            reda_engine::model::geom::LengthOrTime::parse(&text).ok()
                        })
                        .map(|value| TuningAim::Value { value }),
                    M::Member => others.first().map(|(m, _)| TuningAim::Member {
                        kind: m.kind,
                        id: m.id,
                    }),
                };
                if let Some(aim) = next {
                    edits.borrow_mut().push(run_aim(aim, narrowed));
                }
            }
        }),
    ));
    let aim_text = figure.map(|(v, time)| crate::pcb::gauge::figure(v, time, units));
    match mode {
        TuningAim::Rules => rows.push((
            tr!("properties-tuning-tool-aims-at"),
            Box::new(move |ui: &mut Ui, _| {
                let text = aim_text.map_or_else(
                    || tr!("properties-tuning-tool-aims-at-idle"),
                    |a| tr!("properties-tuning-tool-aims-at-middle", aim = a.as_str()),
                );
                read(ui, text);
            }),
        )),
        TuningAim::Value { value } => rows.push((
            tr!("properties-tuning-tool-value"),
            Box::new(move |ui: &mut Ui, w: f32| {
                let shown = value.to_string();
                let (response, committed) = super::super::draft_field(
                    ui,
                    &of.salt("tuning-aim-value"),
                    Some(shown),
                    None,
                    w.min(160.0),
                    true,
                );
                let label = tr!("properties-tuning-tool-value");
                response.ctx.accesskit_node_builder(response.id, |node| {
                    node.set_label(label);
                });
                if let Some(text) = committed {
                    let text = text.trim().to_owned();
                    let with_unit = if text.chars().last().is_some_and(|c| c.is_ascii_digit()) {
                        match units {
                            reda_engine::preferences::Units::Mm => format!("{text}mm"),
                            reda_engine::preferences::Units::Mil => format!("{text}mil"),
                        }
                    } else {
                        text
                    };
                    if let Ok(value) = reda_engine::model::geom::LengthOrTime::parse(&with_unit) {
                        edits
                            .borrow_mut()
                            .push(run_aim(TuningAim::Value { value }, narrowed));
                    }
                }
            }),
        )),
        TuningAim::Member { kind, id } => rows.push((
            tr!("properties-tuning-tool-aim-member"),
            Box::new(move |ui: &mut Ui, w: f32| {
                let on = Member { kind, id };
                let shown = others
                    .iter()
                    .find(|(m, _)| *m == on)
                    .map_or_else(String::new, |(m, name)| member_name(name, *m));
                let menu = widgets::dropdown(of.salt("tuning-aim-member"), shown)
                    .width(w)
                    .max_width(w)
                    .show(ui, |ui| {
                        for (m, name) in others {
                            if ui
                                .add(widgets::choice(*m == on, member_name(name, *m)))
                                .clicked()
                                && *m != on
                            {
                                let aim = TuningAim::Member {
                                    kind: m.kind,
                                    id: m.id,
                                };
                                edits.borrow_mut().push(run_aim(aim, narrowed));
                            }
                        }
                    });
                crate::a11y::name(
                    &menu.response,
                    egui::Role::ComboBox,
                    true,
                    &tr!("properties-tuning-tool-aim-member"),
                    None,
                    None,
                );
            }),
        )),
    }
    // The window and who sets each end, from the gauge.
    let view = gauge.map(|g| crate::pcb::gauge::view(g, units));
    if let Some(view) = &view {
        if let (Some(lo), Some(hi)) = (&view.min, &view.max) {
            let unit = match (gauge.is_some_and(|g| g.main.time), units) {
                (true, _) => "ps",
                (false, reda_engine::preferences::Units::Mm) => "mm",
                (false, reda_engine::preferences::Units::Mil) => "mil",
            };
            let window = format!("{} – {} {unit}", lo.value, hi.value);
            rows.push((
                tr!("properties-tuning-tool-window"),
                Box::new(move |ui: &mut Ui, _| {
                    read(ui, window);
                }),
            ));
        }
        for (name, end) in [
            (tr!("properties-tuning-tool-min-from"), &view.min),
            (tr!("properties-tuning-tool-max-from"), &view.max),
        ] {
            if let Some(end) = end {
                let source = end.source.clone();
                rows.push((
                    name,
                    Box::new(move |ui: &mut Ui, _| {
                        read(ui, source);
                    }),
                ));
            }
        }
    }
    if cells {
        let list = rows
            .into_iter()
            .map(|(name, add)| widgets::wide_cell(name, add))
            .collect();
        widgets::cells(ui, list);
    } else {
        for (name, add) in rows {
            row(ui, &name, add);
        }
    }
    out.extend(edits.take());
}
