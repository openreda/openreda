//! The Multi-Track Tool (B) on the Router: a Bundle, one
//! Track for each of several Nets side by side, from [`route::bundle`] in `reda-pcb`.
//!
//! - **Starts.** With Pads, Vias or Track ends selected, `B` begins at once from them.
//!   With nothing selected, each click on a Pad, Via or free Track end adds a start, and a
//!   drag boxes them in; Enter or a click in free space begins. A second start on one Net,
//!   copper only on another Layer and copper on no Net are refused with a status note; with
//!   fewer than two starts the note points to the Track Tool.
//! - **Each move** proposes again ([`bundle::propose`]): the Lead-ins follow the cursor
//!   until the first click places them (leaving out any start whose Lead-in can't reach
//!   the Bundle, with a note), then the run goes on from its end, the cursor steering its
//!   middle. The preview draws as the Track Tool's does, each Track at its own width.
//! - **Ending:** reaching a row of targets ends the route; Enter, a second click on the
//!   last corner, Esc or a right-click end it level. It commits as one `batch`
//!   ([`bundle::commit`]). Backspace takes back the last click for the whole Bundle.
//! - **Spacing and widths** ([`sizing`]): `B`, `Shift+B` and `Mod+B` step the spacing or
//!   return it to the rule, `3` steps the width mode for every Track, and free parallel
//!   Track ends pick up their spacing and widths. Each check resolves them again from the
//!   Preferences, and a change lays the Bundle in flight again through its clicks.
//! - **Layer changes** ([`vias`]): the Track Tool's Via keys place one Via per Track in
//!   the Via pattern (`5`, `pcb.route.bundle_via_pattern`), and the Bundle goes on from
//!   them. Backspace takes a change back whole.
//! - The length gauge does not show. Like the Track Tool it records the Preferences and
//!   the board it read, so [`Router::sync`] proposes again when they change.

use reda_engine::model::geom::{Nm, Point};
use reda_engine::model::{LayerKind, Side, Uuid};
use reda_engine::pcb::copper::Item;
use reda_engine::pcb::route::RouteVia;
use reda_engine::pcb::route::Status;
use reda_engine::pcb::route::WidthMode;
use reda_engine::pcb::route::bundle::{
    self, BundleChange, BundleProposed, BundleRoute, BundleSettings, BundleStart, Refusal,
};
use reda_engine::preferences::BundleSpacing;

use super::{Router, board, fallback_note, note_text};
use crate::shell::{Shell, ToolPreview};
use crate::snap::Snapped;
use crate::tr;

pub mod sizing;
mod vias;

/// A Bundle being picked or routed.
#[derive(Clone, Debug)]
pub(super) struct BundleRun {
    /// The Layer the Bundle runs on: the active copper Layer when the Tool began.
    layer: Uuid,
    /// The starts picked so far, one per Net.
    starts: Vec<BundleStart>,
    /// A box being dragged over starts.
    band: Option<(Point, Point)>,
    /// The route, once it began.
    route: Option<BundleRoute>,
    /// The route before each click, for Backspace, where that click was and the Layer
    /// change it made.
    marks: Vec<(BundleRoute, Point, Option<BundleChange>)>,
    /// The spacing the starts picked up (free parallel Track ends), for this route.
    picked_spacing: Option<Nm>,
    /// `pcb.route.bundle_spacing` when the route began: a change to it drops the pickup.
    spacing_seen: BundleSpacing,
    /// `pcb.route.width_mode` when the route began: a change to it, from anywhere, chooses
    /// the mode for every Track.
    width_mode_seen: WidthMode,
    /// The width mode was chosen during this route (`3`, a typed width): every Track
    /// follows it, not its pickup or its Net's memory.
    mode_chosen: bool,
}

impl BundleRun {
    /// Picking starts on `layer`, from `starts`.
    fn picking(layer: Uuid, starts: Vec<BundleStart>) -> BundleRun {
        BundleRun {
            layer,
            starts,
            band: None,
            route: None,
            marks: Vec::new(),
            picked_spacing: None,
            spacing_seen: BundleSpacing::default(),
            width_mode_seen: WidthMode::default(),
            mode_chosen: false,
        }
    }
}

/// The Bundle in flight, as the canvas draws it and tests read it.
#[derive(Clone, Debug, PartialEq)]
pub struct BundlePreview {
    pub layer: Uuid,
    /// The starts: those picked, or the route's once it began.
    pub starts: Vec<BundleStart>,
    /// Whether the route began; before, starts are still being picked.
    pub routing: bool,
    /// Each Track's width, in the order of `starts`.
    pub widths: Vec<Nm>,
    /// Each Track as placed (its Lead-in and run).
    pub placed: Vec<Vec<Point>>,
    /// What `propose` said at the cursor.
    pub proposed: Option<BundleProposed>,
    /// A box being dragged over starts.
    pub band: Option<(Point, Point)>,
    /// The Vias of its Layer changes, as placed: centre and member.
    pub vias: Vec<(Point, RouteVia)>,
    /// The Tracks joining Staggered Vias, as placed: points and width.
    pub joins: Vec<(Vec<Point>, Nm)>,
    /// Where each neighbour the Bundle pushes stands on the board now, and its width.
    pub pushed_from: Vec<(Vec<Point>, Nm)>,
}

/// The title of the Bundle's [`ToolPreview`].
pub(super) fn title() -> String {
    tr!("tool-multi-track")
}

/// The status note for a refused start.
fn refusal_text(refusal: Refusal) -> String {
    match refusal {
        Refusal::FreeSpace => tr!("bundle-start-free-space"),
        Refusal::NoNet => tr!("bundle-start-no-net"),
        Refusal::SameNet => tr!("bundle-start-same-net"),
        Refusal::OtherLayer => tr!("bundle-start-other-layer"),
    }
}

impl Router {
    /// The Bundle in flight, picked or routed.
    pub fn bundle_preview(&self) -> Option<BundlePreview> {
        let run = self.bundle.as_ref()?;
        Some(match &run.route {
            Some(r) => BundlePreview {
                layer: r.layer,
                starts: r.starts.clone(),
                routing: true,
                widths: r.widths.clone(),
                placed: match &self.bundle_proposed {
                    Some(p) if p.tracks.len() == r.starts.len() => {
                        p.tracks.iter().map(|t| t.placed.clone()).collect()
                    }
                    _ => r.tracks(),
                },
                proposed: self.bundle_proposed.clone(),
                band: None,
                vias: r.placed_vias().into_iter().map(|v| (v.1, v.2)).collect(),
                joins: r.via_joins().into_iter().map(|j| (j.3, j.2)).collect(),
                pushed_from: self.pushed_from.clone(),
            },
            None => BundlePreview {
                layer: run.layer,
                starts: run.starts.clone(),
                routing: false,
                widths: Vec::new(),
                placed: Vec::new(),
                proposed: None,
                band: run.band,
                vias: Vec::new(),
                joins: Vec::new(),
                pushed_from: Vec::new(),
            },
        })
    }

    /// Whether the Multi-Track Tool is picking starts (it has not begun routing).
    pub fn bundle_picking(&self) -> bool {
        self.bundle.as_ref().is_some_and(|b| b.route.is_none())
    }

    pub(super) fn bundle_routing(&self) -> bool {
        self.bundle.as_ref().is_some_and(|b| b.route.is_some())
    }

    /// The Tool became active: picks its starts from the selection, and with two or more
    /// begins at once; with nothing selected, waits for clicks or a box.
    pub(crate) fn bundle_activate(&mut self, shell: &mut Shell) {
        let Some((project, _)) = board(shell) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let active = shell.board_view().active_layer(project).filter(|l| {
            pcb.layers()
                .layer(*l)
                .is_some_and(|x| x.kind == LayerKind::Copper)
        });
        let Some(layer) = active.or_else(|| {
            pcb.layers()
                .find(LayerKind::Copper, Some(Side::Top))
                .map(|l| l.uuid)
        }) else {
            return;
        };
        let Some(copper) = self.copper(shell) else {
            return;
        };
        let selection = shell.selection();
        let items: Vec<Item> = selection
            .pads
            .iter()
            .map(|p| Item::Pad {
                footprint: p.footprint,
                pad: p.pad,
            })
            .chain(selection.objects.iter().filter_map(|&o| {
                if pcb.via(o).is_some() {
                    Some(Item::Via { uuid: o })
                } else if pcb.track(o).is_some() {
                    Some(Item::Track { uuid: o })
                } else if pcb.free_pad(o).is_some() {
                    Some(Item::FreePad { uuid: o })
                } else {
                    None
                }
            }))
            .collect();
        let selected = !items.is_empty();
        let mut starts = Vec::new();
        let mut refused = None;
        for item in items {
            let found = bundle::start_of(pcb, &copper, layer, item, None)
                .and_then(|s| bundle::add(&mut starts, s));
            if let Err(why) = found {
                refused = refused.or(Some(why));
            }
        }
        drop(copper);
        self.bundle = Some(BundleRun::picking(layer, starts));
        if let Some(why) = refused {
            shell.report(refusal_text(why));
        }
        if selected {
            self.bundle_begin(shell);
        }
    }

    /// A click with the Multi-Track Tool: while picking, adds the start under it or, in
    /// free space, begins; while routing, places the run to the cursor or ends.
    pub(super) fn bundle_click(&mut self, shell: &mut Shell, at: Point) {
        if self.bundle.is_none() {
            self.bundle_activate(shell);
        }
        if self.bundle_picking() {
            self.bundle_pick(shell, at);
            return;
        }
        let Some(route) = self.bundle.as_ref().and_then(|b| b.route.as_ref()) else {
            return;
        };
        // A double-click: the second click lands where the last one did, though a short
        // jog there may have left the run's end short of it.
        let last = self
            .bundle
            .as_ref()
            .and_then(|b| b.marks.last())
            .map(|m| m.1);
        if route.placed() && (route.centre.last() == Some(&at) || last == Some(at)) {
            self.bundle_finish(shell);
            return;
        }
        self.bundle_check(shell, at);
        let Some(proposed) = self.bundle_proposed.clone() else {
            return;
        };
        if !proposed.places() {
            shell.report(self.note.clone().unwrap_or_else(|| tr!("bundle-blocked")));
            return;
        }
        let left_out = proposed.left_out.len();
        let (Some((project, _)), Some(copper)) = (board(shell), self.copper(shell)) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let settings = self.bundle_settings(shell);
        let run = self.bundle.as_mut().expect("routing a Bundle");
        let route = run.route.as_mut().expect("routing a Bundle");
        run.marks.push((route.clone(), at, None));
        // Past each Rule Area edge the run crosses, on to the cursor with the new side's
        // widths and spacing: one click, which Backspace takes back whole.
        let proposed = bundle::place_on(&copper, pcb, route, proposed, (at, None), &settings);
        drop(copper);
        if left_out > 0 {
            shell.report(tr!("bundle-left-out", count = left_out));
        }
        if proposed.ends_route {
            self.bundle_finish(shell);
        } else {
            self.bundle_check(shell, at);
        }
    }

    /// A click while picking: the start under `at`, or in free space the route begins.
    fn bundle_pick(&mut self, shell: &mut Shell, at: Point) {
        let (Some((project, _)), Some(copper)) = (board(shell), self.copper(shell)) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let run = self.bundle.as_mut().expect("picking");
        let found = bundle::start_at(pcb, &copper, run.layer, at);
        drop(copper);
        match found {
            Ok(start) => {
                if let Err(why) = bundle::add(&mut run.starts, start) {
                    shell.report(refusal_text(why));
                }
            }
            Err(Refusal::FreeSpace) => self.bundle_begin(shell),
            Err(why) => shell.report(refusal_text(why)),
        }
    }

    /// A drag while picking: the box from `from` to `at`; `done` when the button is up,
    /// which takes every start inside it.
    pub(crate) fn bundle_band(&mut self, shell: &mut Shell, from: Point, at: Point, done: bool) {
        let Some(run) = self.bundle.as_mut().filter(|b| b.route.is_none()) else {
            return;
        };
        if !done {
            run.band = Some((from, at));
            return;
        }
        run.band = None;
        let layer = run.layer;
        let (Some((project, _)), Some(copper)) = (board(shell), self.copper(shell)) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let (found, refused) = bundle::starts_in(pcb, &copper, layer, (from, at));
        drop(copper);
        let run = self.bundle.as_mut().expect("picking");
        let mut refused = refused.first().copied();
        for start in found {
            if let Err(why) = bundle::add(&mut run.starts, start) {
                refused = refused.or(Some(why));
            }
        }
        if let Some(why) = refused {
            shell.report(refusal_text(why));
        }
    }

    /// Enter or a click in free space while picking: the route begins from the starts,
    /// or with fewer than two the note points to the Track Tool.
    fn bundle_begin(&mut self, shell: &mut Shell) {
        let Some(run) = self.bundle.as_ref() else {
            return;
        };
        if run.starts.len() < 2 {
            shell.report(tr!("bundle-needs-two"));
            return;
        }
        let Some((project, _)) = board(shell) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let prefs = &shell.preferences().pcb.route;
        let picked_spacing = prefs
            .pickup_width
            .then(|| bundle::sizing::picked_spacing(pcb, &run.starts))
            .flatten();
        let (spacing_seen, width_mode_seen) = (prefs.bundle_spacing, prefs.width_mode);
        let objects: Vec<Uuid> = run
            .starts
            .iter()
            .map(|s| s.object)
            .chain([pcb.stackup().uuid, pcb.layers().uuid])
            .collect();
        let layer = run.layer;
        let activate = shell.board_view().active_layer(project) != Some(layer);
        let run = self.bundle.as_mut().expect("picking");
        run.picked_spacing = picked_spacing;
        run.spacing_seen = spacing_seen;
        run.width_mode_seen = width_mode_seen;
        run.mode_chosen = false;
        let Some(sizing) = self.bundle_sizing(shell) else {
            return;
        };
        let run = self.bundle.as_mut().expect("picking");
        run.route = Some(BundleRoute::sized(
            pcb,
            run.layer,
            run.starts.clone(),
            &sizing,
        ));
        if activate {
            let _ =
                shell.run_reporting("pcb.layer.activate", serde_json::json!({ "layer": layer }));
        }
        shell.begin_tool(ToolPreview::new(title(), objects));
        if let Some(Snapped { at, .. }) = self.cursor {
            self.bundle_check(shell, at);
        }
    }

    /// Proposes the Bundle's next click at `at`.
    pub(super) fn bundle_check(&mut self, shell: &Shell, at: Point) {
        self.preferences_seen = shell.preferences_generation();
        self.board_seen = shell.engine().history().states();
        self.hits.clear();
        self.keepouts.clear();
        self.halos = std::sync::Arc::default();
        self.pushed_from.clear();
        self.gauge = None;
        if self.bundle_routing() {
            self.bundle_resize(shell);
        }
        let Some(route) = self.bundle.as_ref().and_then(|b| b.route.as_ref()) else {
            return;
        };
        let (Some((project, _)), Some(copper)) = (board(shell), self.copper(shell)) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let settings = self.bundle_settings(shell);
        let proposed = bundle::propose(&copper, pcb, route, at, None, &settings);
        self.moves += 1;
        let raised = || {
            let order = if route.placed() {
                &route.order
            } else {
                &proposed.order
            };
            let spacing = route.spacing?;
            let gaps = bundle::sizing::raised(pcb, &route.starts, order, route.place(), spacing);
            sizing::raised_note(shell, pcb, &route.starts, &gaps)
        };
        let other = proposed
            .fell_back
            .map(|f| fallback_note(settings.mode(), f))
            .or(proposed.note.map(note_text))
            .or_else(|| {
                (!proposed.left_out.is_empty())
                    .then(|| tr!("bundle-left-out", count = proposed.left_out.len()))
            });
        // A raised gap is said beside any other note, never hidden by one.
        self.note = match (other, raised()) {
            (Some(other), Some(raised)) => Some(format!("{other} · {raised}")),
            (other, raised) => other.or(raised),
        };
        self.pushed_from = super::pushed_from(pcb, &proposed.pushed);
        self.hits = proposed.obstacles.copper.clone();
        self.keepouts = proposed.obstacles.keepouts.clone();
        self.bundle_proposed = Some(proposed);
    }

    /// What [`bundle::propose`] reads: the obstacle mode, the Corner mode, arc radius and
    /// posture, look-ahead, auto-terminate, loop removal, smoothing and auto-shrink.
    pub(in crate::pcb::route) fn bundle_settings(&self, shell: &Shell) -> BundleSettings {
        let settings = shell.preferences().pcb.route.settings();
        settings.bundle(self.steering())
    }

    /// Backspace: takes back the last click for the whole Bundle; with nothing placed,
    /// drops the route; while picking, drops the last start.
    pub(super) fn bundle_undo(&mut self, shell: &mut Shell) {
        let Some(run) = self.bundle.as_mut() else {
            return;
        };
        let Some(route) = run.route.as_mut() else {
            run.starts.pop();
            return;
        };
        let Some((mark, _, _)) = run.marks.pop() else {
            self.cancel(shell);
            return;
        };
        let layer = route.layer;
        *route = mark;
        // Taking back a Layer change goes back to the Layer the Bundle was on.
        if route.layer != layer {
            let layer = route.layer;
            super::vias::activate(shell, layer);
        }
        if let Some(Snapped { at, .. }) = self.cursor {
            self.bundle_check(shell, at);
        }
    }

    /// Esc or a right-click: ends the Bundle level at its last click; with nothing placed,
    /// drops it; with no start picked, returns to Select.
    pub(super) fn bundle_end(&mut self, shell: &mut Shell) {
        let Some(run) = &self.bundle else {
            return;
        };
        match &run.route {
            Some(r) if r.placed() => self.bundle_finish(shell),
            None if run.starts.is_empty() => {
                let _ = shell.run_reporting("tool.activate:select", serde_json::json!({}));
            }
            _ => {
                self.cancel(shell);
                self.bundle_activate_empty(shell);
            }
        }
    }

    /// Picking again from nothing, on the Layer the Tool had.
    fn bundle_activate_empty(&mut self, shell: &Shell) {
        let layer = board(shell).and_then(|(project, _)| {
            let pcb = project.pcb()?;
            shell.board_view().active_layer(project).or_else(|| {
                pcb.layers()
                    .find(LayerKind::Copper, Some(Side::Top))
                    .map(|l| l.uuid)
            })
        });
        if let Some(layer) = layer {
            self.bundle = Some(BundleRun::picking(layer, Vec::new()));
        }
    }

    /// Enter: while picking, begins; while routing, commits every Track as placed, as one
    /// `batch` (the path ahead is dropped), and picks again from nothing.
    pub(super) fn bundle_finish(&mut self, shell: &mut Shell) {
        if self.bundle_picking() {
            self.bundle_begin(shell);
            return;
        }
        let Some(run) = self.bundle.take() else {
            return;
        };
        shell.end_tool();
        self.bundle_proposed = None;
        self.hits.clear();
        self.keepouts.clear();
        self.halos = std::sync::Arc::default();
        self.gauge = None;
        self.bundle_activate_empty(shell);
        let Some(route) = run.route.filter(|r| r.placed()) else {
            self.note = None;
            return;
        };
        let (Some((project, _)), Some(copper)) = (board(shell), self.copper(shell)) else {
            return;
        };
        let loops = shell.preferences().pcb.route.loops();
        let plan = bundle::commit(&copper, project.pcb().expect("a board"), &route, &loops);
        self.note = plan.note.map(note_text);
        if let Some(note) = &self.note {
            shell.report(note.clone());
        }
        // Nothing may hold the copper index while the commit runs.
        drop(copper);
        self.board_halos = None;
        if let Some((id, params)) = plan.command() {
            let _ = shell.run_reporting(&id, params);
        }
    }

    /// Drops the Bundle in flight unplaced.
    pub(super) fn bundle_drop(&mut self, shell: &mut Shell) {
        let routing = self.bundle_routing();
        if self.bundle.take().is_some()
            && routing
            && shell.tool_preview().is_some_and(|t| t.title == title())
        {
            shell.end_tool();
        }
        self.bundle_proposed = None;
    }

    /// Whether an agent's edit cancelled the Bundle's preview.
    pub(super) fn bundle_cancelled(&self, shell: &Shell) -> bool {
        self.bundle_routing() && shell.tool_preview().is_none_or(|t| t.title != title())
    }
}

/// What the canvas draws for the Bundle, each Track at its own width, in the Track Tool's
/// looks; while picking, a ring on each start.
pub fn strokes(preview: &BundlePreview) -> Vec<super::PreviewStroke> {
    use super::{Look, PreviewStroke};
    let proposed = preview.proposed.as_ref();
    let common = super::PreviewCommon {
        pushed_from: &preview.pushed_from,
        pushed: proposed.map_or(&[], |p| &p.pushed),
        removes: proposed.map(|p| &p.removes),
        blocked: proposed.map_or(&[], |p| &p.blocked),
        status: proposed.map_or(Status::Clear, |p| p.status),
    };
    let mut out = common.under();
    let mut push = |look, points: &[Point], width| {
        if points.len() > 1 {
            out.push(PreviewStroke {
                look,
                points: points.to_vec(),
                width,
            });
        }
    };
    let width = |t: usize| preview.widths.get(t).copied().unwrap_or(Nm::ZERO);
    for (t, track) in preview.placed.iter().enumerate() {
        push(Look::Placed, track, width(t));
    }
    if let Some(proposed) = &preview.proposed {
        let look = common.next();
        for (t, track) in proposed.tracks.iter().enumerate() {
            push(look, &track.place, width(t));
            push(Look::LookAhead, &track.look_ahead, width(t));
        }
    }
    out.extend(common.over());
    out
}
