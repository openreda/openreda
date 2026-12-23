//! The routing Tool (T) and the stitching Via Tool: manual single Tracks with 45° or 90°
//! corners, and Vias placed mid-route or on their own for stitching.
//!
//! - A click starts a route on copper under the pointer, preferring the active Layer, as wide as that Net's Class says. Each further click places
//!   the corner path to the cursor; `/` cycles the corner mode, `pcb.route.width` changes
//!   the width mid-route, Backspace takes back the last click, and V places the
//!   proposed Via or stack and continues on the Previous Layer.
//! - The preview comes from [`route::propose`] in `reda-pcb`, a pure function of the
//!   Copper index: in `push` (the default `pcb.route.obstacle_mode`) the path goes where
//!   the cursor leads and unlocked other-Net Tracks move aside, previewed translucent at
//!   their new place with the originals dimmed; in `stop` the path ahead is clipped at its
//!   last clear point, and a click places only up to there. What a click pushed stays
//!   pushed for the rest of the route, frozen as a level of the route's [`Overlay`]; each
//!   move works from the board plus every level. Backspace takes back the last click (or
//!   Via) whole, and drops its level, so the neighbours it pushed go back. With
//!   `pcb.route.follow_previous` on, each move passes the router the last result as a
//!   hint. The route's width starts as [`route::width::start_width`] says.
//! - A changed setting proposes again at the cursor at once: the Tool's own keys and
//!   buttons check again themselves, and a Preference changed anywhere (a key, a
//!   Properties dropdown, the Settings window, an agent) reaches [`Router::sync`]. So
//!   does a board edit, undo or redo made elsewhere, at the start of the next frame.
//! - Reaching copper of the route's own Net ends the route, and so do Enter
//!   (`pcb.route.finish`) and a second click on the last corner. The route then commits
//!   as [`route::commit`] plans it: one `pcb.track.add`, or one `batch` (loop-removal
//!   deletes first, then the pushed neighbours' `pcb.track.set`, `.add` and `.delete`)
//!   when there is more, so it is one undo step. Nothing runs before that.
//! - The route's preview depends on the copper under its corners: it registers them with
//!   [`Shell::begin_tool`], so an agent's edit to them cancels the route.
//!
//! The Via Tool previews a Via at the cursor, checked the same way, and each click runs
//! `pcb.via.add` there (taking the Net of the copper under it).

use std::sync::Arc;

use reda_engine::model::geom::{Nm, Point};
use reda_engine::model::{
    LayerKind, PcbDocument, Project, RuleKind, Scope, Side, TrackGeometry, Uuid,
};
use reda_engine::pcb::route::{
    self, CornerMode, Overlay, Posture, Proposed, Pushed, Request, Status, Step, ViaChoice,
    ViaSize, WidthChoice,
};
use reda_engine::pcb::{ClearanceHit, Copper, Halo, Laid, keepout};
use reda_engine::preferences::ClearanceDisplay;
use reda_engine::render;
use serde_json::json;

use super::route_commands::{ChooserKind, RouteMode};
use crate::canvas::ShadeHandle;
use crate::shell::{Shell, ToolPreview};
use crate::snap::Snapped;
use crate::tools::Tool;
use crate::tr;

pub mod bundle;
mod memory;
pub mod pair;
mod vias;
pub use route::Leg;
use route::RouteVia;
pub(crate) use vias::PAGE_SIZE;
use vias::PairCandidates;

/// One step of `pcb.route.arc_radius` with the display in mm: 0.025 mm.
const ARC_RADIUS_STEP_MM: Nm = Nm(25_000);
/// One step with the display in mil: 1 mil.
const ARC_RADIUS_STEP_MIL: Nm = Nm(25_400);

#[derive(Clone, Debug)]
struct Route {
    net: Option<Uuid>,
    /// The width the user chose, which each new Layer clips into its range; `None`
    /// while the route follows each Layer's preferred width.
    chosen_width: Option<Nm>,
    /// The route's own width mode on a Net with a remembered width, where `3` changes the
    /// current route only; `None` follows `pcb.route.width_mode`.
    width_mode: Option<route::WidthMode>,
    /// The width comes from the Net's memory (the `user` mode there).
    width_remembered: bool,
    /// Each width change, by the index in `steps` its copper starts at: `Some` a typed or
    /// chosen width, `None` one from elsewhere (`3`, a step through the board's widths).
    widths: Vec<(usize, Option<Nm>)>,
    /// Each Via size change the same way: `true` a typed or chosen size, `false` `4`.
    via_sizes: Vec<(usize, bool)>,
    /// Earlier legs and Vias.
    steps: Vec<Step>,
    /// The leg being routed; its last point is where the path ahead starts.
    leg: Leg,
    /// Connectable copper under the start, left out of the clearance check while
    /// the route has no Net.
    start_objects: Vec<Uuid>,
    /// Objects the preview depends on, for [`ToolPreview`].
    objects: Vec<Uuid>,
    /// What the placed clicks pushed: one level per click.
    overlay: Overlay,
    /// What Backspace goes back to: the route as it was before each click or Via.
    marks: Vec<Mark>,
}

/// The route before a click or Via placed: what Backspace restores.
#[derive(Clone, Debug)]
struct Mark {
    steps: Vec<Step>,
    leg: Leg,
    /// How many overlay levels there were.
    levels: usize,
}

impl Route {
    /// Remembers the route as it is, before a click or Via changes it.
    fn mark(&mut self) {
        self.marks.push(Mark {
            steps: self.steps.clone(),
            leg: self.leg.clone(),
            levels: self.overlay.len(),
        });
    }

    fn last(&self) -> Point {
        *self.leg.points.last().expect("a leg has its start")
    }

    /// What a click or Via pushed stays pushed, frozen as a level, and the route depends
    /// on those Tracks.
    fn freeze(&mut self, pushed: &[Pushed]) {
        for line in pushed {
            for track in &line.tracks {
                if !self.objects.contains(track) {
                    self.objects.push(*track);
                }
            }
        }
        self.overlay.freeze(pushed);
    }

    /// Every vertex that will become a Track endpoint, including the path to a proposed Via.
    fn track_ends(&self, ahead: &[Point]) -> Vec<(Uuid, Point)> {
        self.steps
            .iter()
            .filter_map(|step| match step {
                Step::Leg(leg) => Some((leg.layer, leg.points.as_slice())),
                Step::Via(..) => None,
            })
            .chain([
                (self.leg.layer, self.leg.points.as_slice()),
                (self.leg.layer, ahead),
            ])
            .filter(|(_, points)| points.len() > 1)
            .flat_map(|(layer, points)| points.iter().map(move |&point| (layer, point)))
            .collect()
    }

    fn segments(&self) -> usize {
        self.steps
            .iter()
            .map(|s| match s {
                Step::Leg(l) => l.points.len() - 1,
                Step::Via(..) => 1,
            })
            .sum::<usize>()
            + self.leg.points.len()
            - 1
    }
}

/// The route in flight, as the canvas draws it and tests read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    /// The Layer being routed.
    pub layer: Uuid,
    pub net: Option<Uuid>,
    /// The width being routed.
    pub width: Nm,
    /// The current leg's placed points.
    pub placed: Vec<Point>,
    /// The rounded corners among them (`45_arc` and `90_arc`).
    pub placed_arcs: Vec<route::ArcCorner>,
    /// The path ahead, from the last placed point to the cursor.
    pub ahead: Vec<Point>,
    /// Whether the path ahead breaks a rule (clipped in `stop`, violating otherwise).
    pub blocked: bool,
    /// What the next click places, the look-ahead tail and the part out of reach, as
    /// `propose` says.
    pub proposed: Option<Proposed>,
    /// Earlier legs.
    pub legs: Vec<Leg>,
    /// The Vias placed.
    pub vias: Vec<Point>,
    /// The geometry of all stack members at each placed centre, in route order.
    pub via_stacks: Vec<(Point, Vec<RouteVia>)>,
    /// The placed Vias a loop the next click takes out removes, drawn red with the rest of
    /// the copper loop removal deletes. They are left out of `vias` and `via_stacks`, as
    /// the legs that go are left out of `legs`.
    pub removed_vias: Vec<Point>,
    /// The complete single Via or stack available at the snapped cursor.
    pub via_candidate: Option<ViaPreview>,
    /// The neighbours moved once the next click is placed, in their new places.
    pub pushed: Vec<Pushed>,
    /// Where those neighbours are on the board, as `(points, width)`: drawn dimmed.
    pub pushed_from: Vec<(Vec<Point>, Nm)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViaPreview {
    pub at: Point,
    pub target: Uuid,
    pub members: Vec<RouteVia>,
    /// How `V` places the members: a Via Stack at the cursor, or Staggered Vias from it
    /// (`pcb.route.via_stagger`) with their joining Tracks. A stack where no direction
    /// clears, which `blocked` then says.
    pub chain: route::Chain,
    /// The plated bores and physically retained land diameters at the cursor.
    pub rings: Vec<Nm>,
    /// The same at each centre of a Staggered Vias chain past the cursor.
    pub beyond: Vec<(Point, Vec<Nm>)>,
    pub label: String,
    /// What would prevent placement in Stop mode.
    pub blocked: Option<String>,
}

/// The Via the Via Tool would place at the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViaCursor {
    pub at: Point,
    pub diameter: Nm,
    pub blocked: bool,
}

/// A chooser open over the canvas, with its rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Chooser {
    /// Shift+W: the Track widths.
    Width(Vec<WidthChoice>),
    /// Shift+V: the Via sizes.
    Via(Vec<ViaChoice>),
    /// The pair Tool's gaps: the pair's `min`, `preferred` and `max`.
    Gap(Vec<WidthChoice>),
    Candidates {
        target: Uuid,
        selected: usize,
        page: usize,
        count: usize,
    },
}

/// How far from the cursor the clearance display reaches in `near`.
pub const CLEARANCE_NEAR: Nm = Nm::from_mm(5);

/// The routing and Via Tools' state between events.
#[derive(Debug)]
pub struct Router {
    route: Option<Route>,
    corner: CornerMode,
    posture: Posture,
    /// The cursor, snapped.
    cursor: Option<Snapped>,
    /// What the path ahead (or the Via at the cursor) hits.
    hits: Vec<ClearanceHit>,
    keepouts: Vec<Uuid>,
    via: Option<ViaCursor>,
    /// What `propose` said about the path ahead.
    proposed: Option<Proposed>,
    /// What `V` at the cursor places on the route's Layer, as the last check found it
    /// (see `path_to_via`), or why no path there keeps the rules.
    via_path: Result<Proposed, Option<String>>,
    /// Look-ahead: a click places only the first of the two segments.
    lookahead: bool,
    /// The last width typed or chosen, for the `user` width mode.
    user_width: Option<Nm>,
    /// The Via size chosen with Shift+V, or the Net's remembered one; `None` is the Net's
    /// starting size.
    via_size: Option<ViaSize>,
    via_mode: route::WidthMode,
    /// `via_size` is the Net's remembered size, not one typed or chosen.
    via_remembered: bool,
    chooser: Option<Chooser>,
    candidates: Option<PairCandidates>,
    via_candidate: Option<ViaPreview>,
    stack_rings: Vec<(Point, std::collections::BTreeSet<Nm>)>,
    hovered_layer: Option<Uuid>,
    picked_target: Option<Uuid>,
    /// What the clearance display shades.
    halos: Arc<Vec<Halo>>,
    /// The halos of the board's own copper on a Layer for a Net, as `all` shows them with
    /// nothing pushed: worked out once while the copper index stays the same.
    board_halos: Option<BoardHalos>,
    /// The clearance display's shade as the canvas last got it.
    shade: Option<Shade>,
    /// Where the pushed neighbours are on the board.
    pushed_from: Vec<(Vec<Point>, Nm)>,
    /// The Tool's note, shown above the Routing Bar.
    note: Option<String>,
    /// How many moves `propose` has worked.
    moves: u64,
    /// The request of the last move, as `propose` got it.
    request: Option<Request>,
    /// The length gauge of the route in flight, as the last move left it.
    gauge: Option<reda_engine::pcb::length::gauge::Gauge>,
    /// The Differential Pair Tool's route in flight.
    pair: Option<pair::PairRun>,
    /// What `pair::propose` said about the pair's path ahead.
    pair_proposed: Option<reda_engine::pcb::route::pair::PairProposed>,
    /// The pair width and gap last typed or chosen, which the pair Tool's `user` modes
    /// mean; kept for the session, as the Track Tool's `user_width` is.
    pair_user: pair::Typed,
    /// The pair's running uncoupled length and skew, as the last move left them.
    pair_readout: Option<pair::PairReadout>,
    /// The board copy the Track or pair in flight is measured on.
    gauge_board: super::gauge::RouteBoard,
    /// The Multi-Track Tool's Bundle, picked or in flight.
    bundle: Option<bundle::BundleRun>,
    /// What `bundle::propose` said about the Bundle's path ahead.
    bundle_proposed: Option<reda_engine::pcb::route::bundle::BundleProposed>,
    /// The width last typed for a whole Bundle, which the Multi-Track Tool's `user` mode
    /// means; kept for the session, as the Track Tool's `user_width` is.
    bundle_user_width: Option<Nm>,
    /// How far from a click a Ratsnest line still starts a pair: the canvas's pick
    /// distance.
    pick: Nm,
    /// [`Shell::preferences_generation`] as the last check read the Preferences: when it
    /// has moved on, [`Router::sync`] proposes again.
    preferences_seen: u64,
    /// The undo states of the Project's stacks as the last check read the board: an edit,
    /// undo or redo made elsewhere (an agent, Board Setup, the Edit menu) moves them on,
    /// and [`Router::sync`] proposes again.
    board_seen: Vec<(Scope, u64)>,
}

impl Default for Router {
    fn default() -> Router {
        Router {
            route: None,
            corner: CornerMode::default(),
            posture: Posture::default(),
            cursor: None,
            hits: Vec::new(),
            keepouts: Vec::new(),
            via: None,
            proposed: None,
            via_path: Err(None),
            lookahead: true,
            user_width: None,
            via_size: None,
            via_mode: route::WidthMode::Preferred,
            via_remembered: false,
            chooser: None,
            candidates: None,
            via_candidate: None,
            stack_rings: Vec::new(),
            hovered_layer: None,
            picked_target: None,
            halos: Arc::default(),
            board_halos: None,
            shade: None,
            pushed_from: Vec::new(),
            note: None,
            moves: 0,
            request: None,
            gauge: None,
            pair: None,
            pair_proposed: None,
            pair_user: pair::Typed::default(),
            pair_readout: None,
            gauge_board: Default::default(),
            bundle: None,
            bundle_proposed: None,
            bundle_user_width: None,
            pick: Nm::from_um(100),
            preferences_seen: 0,
            board_seen: Vec::new(),
        }
    }
}

/// The clearance display's shade: built again only when the halos or their colour change,
/// so a move that leaves them as they were uploads nothing.
#[derive(Debug)]
struct Shade {
    halos: Arc<Vec<Halo>>,
    color: [u8; 3],
    handle: ShadeHandle,
}

/// [`Copper::halos`] of one copper index on one Layer for one Net. Holding the index keeps
/// its identity: a new index (an edit) is never taken for this one.
#[derive(Debug)]
struct BoardHalos {
    copper: Arc<Copper>,
    layer: Uuid,
    net: Option<Uuid>,
    halos: Arc<Vec<Halo>>,
}

/// How opaque the clearance display's shade is over the board.
pub const CLEARANCE_SHADE: f32 = 0.2;

/// The title of the route's [`ToolPreview`].
fn title() -> String {
    tr!("tool-route")
}

impl Router {
    /// The corner mode (`/`).
    pub fn corner(&self) -> CornerMode {
        self.corner
    }

    /// Which leg comes first (Space).
    pub fn posture(&self) -> Posture {
        self.posture
    }

    /// Whether look-ahead (`1`) is on.
    pub fn lookahead(&self) -> bool {
        self.lookahead
    }

    /// Whether a route is in flight.
    pub fn routing(&self) -> bool {
        self.route.is_some() || self.pair.is_some() || self.bundle_routing()
    }

    /// Sets how far from a click a Ratsnest line still starts a pair.
    pub fn set_pick(&mut self, pick: Nm) {
        self.pick = pick;
    }

    /// The chooser open over the canvas.
    pub fn chooser(&self) -> Option<&Chooser> {
        self.chooser.as_ref()
    }

    /// Closes the chooser.
    pub fn close_chooser(&mut self) {
        self.chooser = None;
    }

    /// What the clearance display shades now: other-Net copper on the routed Layer,
    /// grown by its clearance.
    pub fn halos(&self) -> &[Halo] {
        &self.halos
    }

    /// The halos shaded in `color` (sRGB), as the canvas blends them over the board: one
    /// even shade over their union. `None` while nothing is shaded.
    pub fn shade(&mut self, color: [u8; 3]) -> Option<ShadeHandle> {
        if self.halos.is_empty() {
            self.shade = None;
            return None;
        }
        let fresh = (self.shade.as_ref()).is_some_and(|s| {
            s.color == color && (Arc::ptr_eq(&s.halos, &self.halos) || s.halos == self.halos)
        });
        if !fresh {
            let shapes = self.halos.iter().map(|h| &h.shape);
            let scene = render::shade_scene(shapes, render::ColorKey::Fixed(color));
            self.shade = Some(Shade {
                halos: self.halos.clone(),
                color,
                handle: ShadeHandle::new(scene, CLEARANCE_SHADE),
            });
        }
        self.shade.as_ref().map(|s| s.handle.clone())
    }

    /// The Tool's note, such as why a loop stays or why the obstacle mode fell back.
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// What the obstacle mode fell back to on the last move, and why: the Routing Bar
    /// shows it in the warning colour.
    pub fn fell_back(&self) -> Option<route::FellBack> {
        if let Some(p) = &self.bundle_proposed {
            return p.fell_back;
        }
        match &self.pair_proposed {
            Some(p) => p.fell_back,
            None => self.proposed.as_ref().and_then(|p| p.fell_back),
        }
    }

    /// The request the last move gave `propose`.
    pub fn last_request(&self) -> Option<&Request> {
        self.request.as_ref()
    }

    /// The levels of the route's overlay: what each placed click pushed.
    pub fn overlay(&self) -> Option<&Overlay> {
        self.route.as_ref().map(|r| &r.overlay)
    }

    /// Where the cursor last snapped, for the snap marker.
    pub fn snap(&self) -> Option<Snapped> {
        self.cursor
    }

    /// The Via the Via Tool would place at the cursor.
    pub fn via_cursor(&self) -> Option<ViaCursor> {
        self.via
    }

    /// The route in flight.
    pub fn preview(&self) -> Option<Preview> {
        let route = self.route.as_ref()?;
        let ahead = match self.cursor {
            Some(Snapped { at, .. }) => {
                route::corner_path(route.last(), at, self.corner, self.posture)
            }
            None => vec![route.last()],
        };
        // A loop through the route's own Vias that the next click takes out: the steps
        // from the leg it comes back onto go, and that leg, cut, is the placed leg.
        let back = (self.proposed.as_ref())
            .and_then(|p| p.back.as_ref())
            .filter(|b| matches!(route.steps.get(b.step), Some(Step::Leg(_))));
        let (steps, gone) = route
            .steps
            .split_at(back.map_or(route.steps.len(), |b| b.step));
        let vias_of = |steps: &[Step]| -> Vec<(Point, Vec<RouteVia>)> {
            steps
                .iter()
                .filter_map(|s| match s {
                    Step::Via(at, members) => Some((*at, members.clone())),
                    Step::Leg(_) => None,
                })
                .collect()
        };
        let via_stacks = vias_of(steps);
        let removed_vias = vias_of(gone).into_iter().map(|(at, _)| at).collect();
        Some(Preview {
            layer: route.leg.layer,
            net: route.net,
            width: route.leg.width,
            // What smoothing reshapes (`strong`, or a fold) shows as part of the proposed path.
            placed: {
                let leg = back.map_or(&route.leg.points, |b| &b.leg);
                match self.proposed.as_ref().and_then(|p| p.kept) {
                    Some(kept) => leg[..kept].to_vec(),
                    None => leg.clone(),
                }
            },
            placed_arcs: route.leg.arcs.clone(),
            ahead,
            blocked: self
                .proposed
                .as_ref()
                .is_some_and(|p| p.status != Status::Clear)
                || !self.hits.is_empty()
                || !self.keepouts.is_empty(),
            proposed: self.proposed.clone(),
            legs: steps
                .iter()
                .filter_map(|s| match s {
                    Step::Leg(l) => Some(l.clone()),
                    Step::Via(..) => None,
                })
                .collect(),
            via_candidate: self.via_candidate.clone(),
            vias: via_stacks.iter().map(|(at, _)| *at).collect(),
            via_stacks,
            removed_vias,
            pushed: self
                .proposed
                .as_ref()
                .map_or_else(|| route.overlay.moved(), |p| p.pushed.clone()),
            pushed_from: self.pushed_from.clone(),
        })
    }

    /// The length gauge of the route in flight: `None` with no route, or where no
    /// `length` record or Matched Group covers its Net.
    pub fn gauge(&self) -> Option<&reda_engine::pcb::length::gauge::Gauge> {
        if !self.routing() {
            return None;
        }
        self.gauge.as_ref()
    }

    /// How many moves the Tool has worked with `propose`: one per frame at most, as the
    /// canvas hands it only the newest cursor position of each frame.
    pub fn moves(&self) -> u64 {
        self.moves
    }

    /// The cursor is at `at`: snaps it and checks the path ahead (or the Via) there.
    pub fn hover(&mut self, shell: &mut Shell, at: Point) {
        self.notice_cancel(shell);
        let at = self.snap_to(shell, at);
        self.check(shell, at);
    }

    /// A click at `at`: starts a route, places a corner, or ends the route; with the Via
    /// Tool, places a Via.
    pub fn click(&mut self, shell: &mut Shell, at: Point) {
        self.notice_cancel(shell);
        let at = self.snap_to(shell, at);
        if shell.tool() == Tool::Via {
            self.check(shell, at);
            self.place_via(shell, at);
            return;
        }
        if shell.tool() == Tool::DiffPair {
            self.pair_click(shell, at);
            return;
        }
        if shell.tool() == Tool::MultiTrack {
            self.bundle_click(shell, at);
            return;
        }
        if self.route.is_none() {
            self.start(shell, at);
            return;
        }
        self.check(shell, at);
        let route = self.route.as_ref().expect("routing");
        if at == route.last() {
            if route.segments() > 0 {
                self.finish(shell);
            }
            return;
        }
        let Some(proposed) = self.proposed.clone() else {
            return;
        };
        if !proposed.places() {
            if let Some(why) = self.why_blocked(shell) {
                shell.report(why);
            }
            return;
        }
        let end = *proposed.place.last().expect("placed");
        let route = self.route.as_mut().expect("routing");
        route.mark();
        // The `auto_multilayer` Via first, then each stretch at its width.
        route::place(&mut route.steps, &mut route.leg, &proposed);
        if let Some(change) = &proposed.via {
            vias::activate(shell, change.to_layer);
        }
        self.route
            .as_mut()
            .expect("routing")
            .freeze(&proposed.pushed);
        self.depend_on(shell, end);
        if proposed.ends_route {
            self.finish(shell);
        } else {
            self.check(shell, at);
        }
    }

    /// Backspace: takes back the last click (or Via) whole, and drops the overlay level it
    /// made, so the neighbours it pushed go back; with nothing left, drops the route.
    pub fn undo_segment(&mut self, shell: &mut Shell) {
        self.notice_cancel(shell);
        if self.pair.is_some() {
            self.pair_undo(shell);
            return;
        }
        if self.bundle.is_some() {
            self.bundle_undo(shell);
            return;
        }
        let Some(route) = self.route.as_mut() else {
            return;
        };
        let Some(mark) = route.marks.pop() else {
            self.cancel(shell);
            return;
        };
        let layer = route.leg.layer;
        route.steps = mark.steps;
        route.leg = mark.leg;
        route.overlay.truncate(mark.levels);
        if route.leg.layer != layer {
            let layer = route.leg.layer;
            vias::activate(shell, layer);
        }
        if let Some(Snapped { at, .. }) = self.cursor {
            self.check(shell, at);
        }
    }

    /// `/`: the next corner mode.
    pub fn cycle_corner(&mut self, shell: &mut Shell) {
        self.corner = self.corner.next();
        self.recheck(shell);
    }

    /// `,` and `.` (ten with Shift): lowers or raises `pcb.route.arc_radius` by `steps`
    /// steps of 0.025 mm, or of 1 mil with the display in mil, never below one step. The
    /// path ahead is proposed again at the cursor.
    pub fn step_arc_radius(&mut self, shell: &mut Shell, steps: i64) {
        let step = match shell.board_view().units {
            reda_engine::preferences::Units::Mm => ARC_RADIUS_STEP_MM,
            reda_engine::preferences::Units::Mil => ARC_RADIUS_STEP_MIL,
        };
        let now = shell.preferences().pcb.route.arc_radius.0;
        let radius = Nm((now.0 + steps * step.0).max(step.0));
        if radius != now {
            let _ = shell.run_reporting(
                "app.preferences.set",
                json!({ "key": "pcb.route.arc_radius", "value": radius.0 }),
            );
        }
        self.recheck(shell);
    }

    /// Checks the path ahead again at the cursor, after a mode changed.
    pub fn recheck(&mut self, shell: &mut Shell) {
        self.notice_cancel(shell);
        if let Some(Snapped { at, .. }) = self.cursor {
            self.check(shell, at);
        }
    }

    /// Proposes again at the cursor when a Preference the proposal reads (the obstacle
    /// mode, smoothing, loop removal, auto-shrink and the others) changed since the last
    /// check, wherever it changed: a key, a Routing Bar button, a Properties dropdown, the
    /// Settings window, an agent or another instance; or when the board changed since,
    /// by an edit, undo or redo made elsewhere (an agent, Board Setup, the Edit menu). The
    /// Shell calls it each time the Preferences change and at the start of each frame, so
    /// the next frame shows the new result without a move.
    pub fn sync(&mut self, shell: &mut Shell) {
        let active = self.routing() || shell.tool() == Tool::Via;
        if active
            && (self.preferences_seen != shell.preferences_generation()
                || self.board_seen != shell.engine().history().states())
        {
            self.recheck(shell);
        }
    }

    /// The Corner mode, posture and look-ahead the Tools share.
    fn steering(&self) -> route::Steering {
        route::Steering {
            corner: self.corner,
            posture: self.posture,
            lookahead: self.lookahead,
        }
    }

    /// A key or Routing Bar button: toggles or steps `mode`. Modes kept in Preferences
    /// are set through `app.preferences.set`.
    pub fn change_mode(&mut self, shell: &mut Shell, mode: RouteMode) {
        let prefs = shell.preferences().pcb.route.clone();
        let set = |shell: &mut Shell, key: &str, value: serde_json::Value| {
            let _ = shell.run_reporting(
                "app.preferences.set",
                json!({ "key": format!("pcb.route.{key}"), "value": value }),
            );
        };
        match mode {
            RouteMode::Lookahead => self.lookahead = !self.lookahead,
            RouteMode::Posture => self.posture = self.posture.flipped(),
            // The pair Tool offers five modes, and acts in `push` for the automatic ones.
            RouteMode::ObstacleMode
                if matches!(shell.tool(), Tool::DiffPair | Tool::MultiTrack) =>
            {
                let next =
                    route::pair::next_obstacle_mode(prefs.obstacle_mode, &prefs.obstacle_modes);
                set(shell, "obstacle_mode", json!(next));
            }
            RouteMode::ObstacleMode => {
                set(shell, "obstacle_mode", json!(prefs.next_obstacle_mode()));
            }
            RouteMode::Smoothing => set(shell, "smoothing", json!(prefs.smoothing.next())),
            RouteMode::SmoothingNeighbours => set(
                shell,
                "smoothing_neighbours",
                json!(prefs.smoothing_neighbours.next()),
            ),
            RouteMode::ViaStagger => set(shell, "via_stagger", json!(prefs.via_stagger.next())),
            RouteMode::PairViaPattern => set(
                shell,
                "pair_via_pattern",
                json!(prefs.pair_via_pattern.next()),
            ),
            RouteMode::PairSplit => set(shell, "pair_split", json!(!prefs.pair_split)),
            RouteMode::BundleViaPattern => set(
                shell,
                "bundle_via_pattern",
                json!(prefs.bundle_via_pattern.next()),
            ),
            RouteMode::AutoTerminate => set(shell, "auto_terminate", json!(!prefs.auto_terminate)),
            RouteMode::LoopRemoval => set(shell, "loop_removal", json!(!prefs.loop_removal)),
            RouteMode::ClearanceDisplay => set(
                shell,
                "clearance_display",
                json!(prefs.clearance_display.next()),
            ),
            // A Bundle has many targets at once, so its Tool has no gauge to show or hide.
            RouteMode::ShowGauge if shell.tool() == Tool::MultiTrack => {}
            RouteMode::ShowGauge => set(shell, "show_gauge", json!(!prefs.show_gauge)),
            RouteMode::ViaSize => self.cycle_via_size(shell),
            // The pair Tool's `3` steps its own width mode, never the Track Tool's.
            RouteMode::WidthMode if shell.tool() == Tool::DiffPair => {
                self.pair_next_mode(shell, pair::Dimension::Width);
            }
            RouteMode::WidthMode if shell.tool() == Tool::MultiTrack => {
                self.bundle_next_width_mode(shell);
            }
            RouteMode::WidthMode => self.next_width_mode(shell),
            RouteMode::GapMode if shell.tool() == Tool::DiffPair => {
                self.pair_next_mode(shell, pair::Dimension::Gap);
            }
            RouteMode::GapMode => {}
            RouteMode::SpacingDown | RouteMode::SpacingUp if shell.tool() == Tool::MultiTrack => {
                let step = if mode == RouteMode::SpacingUp { 1 } else { -1 };
                self.bundle_step_spacing(shell, step);
            }
            RouteMode::SpacingRule if shell.tool() == Tool::MultiTrack => {
                self.bundle_spacing_rule(shell);
            }
            RouteMode::SpacingDown | RouteMode::SpacingUp | RouteMode::SpacingRule => {}
        }
        self.recheck(shell);
    }

    /// Esc or right-click: closes an open chooser, else ends the route and keeps what is
    /// placed; with only the start point, drops it; with no route, returns to Select.
    pub fn end(&mut self, shell: &mut Shell) {
        self.notice_cancel(shell);
        if self.chooser.take().is_some() {
            return;
        }
        if self.pair.is_some() {
            self.pair_end(shell);
            return;
        }
        if self.bundle.is_some() {
            self.bundle_end(shell);
            return;
        }
        match &self.route {
            None => {
                let _ = shell.run_reporting("tool.activate:select", json!({}));
            }
            Some(route) if route.segments() == 0 => self.cancel(shell),
            Some(_) => self.finish(shell),
        }
    }

    /// Shift+W or Shift+V: opens a chooser for the route in flight.
    pub fn open_chooser(&mut self, shell: &Shell, kind: ChooserKind) {
        if shell.tool() == Tool::DiffPair && kind != ChooserKind::Via {
            self.chooser = self.pair_chooser(shell, kind);
            return;
        }
        // A Bundle's width is typed for every Track (Properties, `pcb.route.width`) or
        // stepped with `3`: it has no chooser.
        if shell.tool() == Tool::MultiTrack && kind != ChooserKind::Via {
            return;
        }
        let Some((project, _)) = board(shell) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let net = self.route.as_ref().and_then(|r| r.net);
        self.chooser = Some(match kind {
            ChooserKind::Width => Chooser::Width(route::width::width_choices_in(
                pcb,
                net,
                self.route
                    .as_ref()
                    .map(|r| r.leg.layer)
                    .or_else(|| shell.board_view().active_layer(project)),
                &self.head_areas(pcb),
                &shell.preferences().pcb.route.favourites(),
            )),
            ChooserKind::Gap => return,
            ChooserKind::Via => {
                let net = self.routing_net().flatten();
                let members = self.next_vias(shell).unwrap_or_default();
                let types = members
                    .iter()
                    .filter_map(|v| pcb.stackup().type_for_span(v.span));
                let areas = self
                    .cursor
                    .map(|c| route::areas::via_areas(pcb).at(c.at))
                    .unwrap_or_default();
                Chooser::Via(route::width::via_choices_in(pcb, net, types, &areas))
            }
        });
    }

    /// The Via size chosen or typed, clipped to the Net's range, for the Vias placed from
    /// here on.
    pub fn set_via_size(&mut self, shell: &mut Shell, diameter: Nm, hole: Nm) {
        self.chooser = None;
        self.via_size = Some(ViaSize { diameter, hole });
        self.via_mode = route::WidthMode::User;
        self.via_remembered = false;
        if let Some(route) = self.route.as_mut() {
            route.via_sizes.push((route.steps.len(), true));
        }
        self.recheck(shell);
        if let Some(clipped) = self
            .via_candidate
            .iter()
            .flat_map(|c| &c.members)
            .find(|m| m.diameter.start != diameter || m.hole != hole)
        {
            let units = shell.board_view().units;
            shell.report(tr!(
                "route-via-clipped",
                diameter = super::view::format_length(clipped.diameter.start, units),
                hole = super::view::format_length(clipped.hole, units)
            ));
        }
    }

    /// The Rule Areas the route's head is in, whose width limits hold there.
    pub(super) fn head_areas(&self, pcb: &PcbDocument) -> Vec<Uuid> {
        (self.route.as_ref())
            .map(|r| route::width::width_areas_at(pcb, r.last()))
            .unwrap_or_default()
    }

    /// Changes the width from here on: `width`, or with `step` the board's next or
    /// previous Track width (its rule and Net Classes').
    pub fn set_width(&mut self, shell: &mut Shell, width: Option<Nm>, step: Option<i32>) {
        self.notice_cancel(shell);
        self.chooser = None;
        if shell.tool() == Tool::DiffPair {
            if let Some(width) = width {
                self.pair_type(shell, pair::Dimension::Width, width);
            }
            return;
        }
        if shell.tool() == Tool::MultiTrack {
            if let Some(width) = width {
                self.bundle_type_width(shell, width);
                self.recheck(shell);
            }
            return;
        }
        let Some(current) = self.route.as_ref().map(|r| r.leg.width) else {
            return;
        };
        let width = match (width, step) {
            (Some(w), _) => {
                let Some((project, _)) = board(shell) else {
                    return;
                };
                let pcb = project.pcb().expect("a board");
                let net = self.route.as_ref().and_then(|r| r.net);
                let layer = self.route.as_ref().map(|r| r.leg.layer);
                // The route takes the width clipped to the limits where it is: the clip of
                // a Rule Area is the route's, never the chosen width's (nor the memory's).
                // The width chosen is the one typed where it fits here; else it is clipped
                // to the Net's limits outside every Rule Area.
                let areas = self.head_areas(pcb);
                let clip = |on: &[Uuid], w| route::width::clip_width_in(pcb, net, layer, on, w);
                let here = clip(&areas, w);
                let chosen = if here.limit.is_none() {
                    here
                } else {
                    clip(&[], w)
                };
                let clipped = clip(&areas, chosen.width);
                if let Some(limit) = clipped.limit.or(chosen.limit) {
                    let units = shell.board_view().units;
                    shell.report(tr!(
                        "route-width-clipped",
                        width = super::view::format_length(clipped.width, units),
                        limit = format!("{limit:?}").to_lowercase()
                    ));
                }
                self.user_width = Some(chosen.width);
                self.apply_width(shell, clipped.width, Some(chosen.width));
                let route = self.route.as_mut().expect("routing");
                route.width_remembered = false;
                route.widths.push((route.steps.len(), Some(chosen.width)));
                return;
            }
            (None, Some(step)) => {
                let Some((project, _)) = board(shell) else {
                    return;
                };
                let widths = widths(project.pcb().expect("a board"));
                let found = if step > 0 {
                    widths.iter().copied().find(|w| *w > current)
                } else {
                    widths.iter().rev().copied().find(|w| *w < current)
                };
                let pcb = project.pcb().expect("a board");
                route::width::clip_width_in(
                    pcb,
                    self.route.as_ref().and_then(|r| r.net),
                    self.route.as_ref().map(|r| r.leg.layer),
                    &self.head_areas(pcb),
                    found.unwrap_or(current),
                )
                .width
            }
            (None, None) => return,
        };
        self.apply_width(shell, width, Some(width));
        let route = self.route.as_mut().expect("routing");
        route.width_remembered = false;
        route.widths.push((route.steps.len(), None));
    }

    /// The Multi-Track Tool's typed spacing; the other Tools have none.
    pub fn set_spacing(&mut self, shell: &mut Shell, spacing: Nm) {
        self.notice_cancel(shell);
        if shell.tool() == Tool::MultiTrack {
            self.bundle_type_spacing(shell, spacing);
            self.recheck(shell);
        }
    }

    /// The pair Tool's typed or chosen gap; the Track Tool has none.
    pub fn set_gap(&mut self, shell: &mut Shell, gap: Nm) {
        self.notice_cancel(shell);
        self.chooser = None;
        if shell.tool() == Tool::DiffPair {
            self.pair_type(shell, pair::Dimension::Gap, gap);
        }
    }

    /// Routes on at `width` from the last placed vertex. `chosen` is what a Layer change
    /// clips on the next Layer; `None` follows each Layer's preferred width.
    fn apply_width(&mut self, shell: &mut Shell, width: Nm, chosen: Option<Nm>) {
        let Some(route) = self.route.as_mut() else {
            return;
        };
        route.chosen_width = chosen;
        if width == route.leg.width {
            return;
        }
        if route.leg.points.len() > 1 {
            let next = Leg {
                layer: route.leg.layer,
                width,
                points: vec![route.last()],
                arcs: Vec::new(),
            };
            let done = std::mem::replace(&mut route.leg, next);
            route.steps.push(Step::Leg(done));
        } else {
            route.leg.width = width;
        }
        if let Some(Snapped { at, .. }) = self.cursor {
            self.check(shell, at);
        }
    }

    /// Enter: commits what is placed (the path ahead is dropped).
    pub fn finish(&mut self, shell: &mut Shell) {
        self.notice_cancel(shell);
        if self.pair.is_some() {
            self.pair_finish(shell);
            return;
        }
        if self.bundle.is_some() {
            self.bundle_finish(shell);
            return;
        }
        let Some(route) = self.route.take() else {
            return;
        };
        shell.end_tool();
        self.hits.clear();
        self.keepouts.clear();
        self.proposed = None;
        let net = route.net;
        let (widths, via_sizes) = (route.widths, route.via_sizes);
        let mut steps = route.steps;
        steps.push(Step::Leg(route.leg));
        let (Some((project, _)), Some(copper)) = (board(shell), self.copper(shell)) else {
            return;
        };
        let loops = shell.preferences().pcb.route.loops();
        let mut plan = route::commit(
            &copper,
            project.pcb().expect("a board"),
            net,
            &steps,
            &route.overlay.moved(),
            &loops,
        );
        if shell.preferences().pcb.route.remember_per_net && !plan.steps.is_empty() {
            let pcb = project.pcb().expect("a board");
            let width = memory::typed_width_placed(&widths, &steps);
            let via = memory::chosen_via_placed(pcb, &via_sizes, &steps);
            plan.steps
                .extend(route::memory::remember_step(net, width, via));
        }
        self.chooser = None;
        self.halos = Arc::default();
        self.pushed_from.clear();
        self.note = plan.note.map(note_text);
        if let Some(note) = &self.note {
            shell.report(note.clone());
        }
        // Nothing may hold the copper index while the commit runs: the Project carries it
        // across the edit, and a second holder makes it copy the whole index.
        drop(copper);
        self.gauge_board = Default::default();
        self.board_halos = None;
        if let Some((id, params)) = plan.command() {
            let _ = shell.run_reporting(&id, params);
        }
    }

    /// Esc, or another Tool: drops the route (or the Via at the cursor) unplaced.
    pub fn cancel(&mut self, shell: &mut Shell) {
        if self.route.take().is_some() && shell.tool_preview().is_some_and(|t| t.title == title()) {
            shell.end_tool();
        }
        self.pair_drop(shell);
        self.bundle_drop(shell);
        self.gauge = None;
        self.hits.clear();
        self.keepouts.clear();
        self.via = None;
        self.proposed = None;
        self.chooser = None;
        self.halos = Arc::default();
        self.board_halos = None;
        self.pushed_from.clear();
        self.hovered_layer = None;
        self.picked_target = None;
        self.via_candidate = None;
        self.note = None;
    }

    /// Drops the route when an agent's edit cancelled its preview.
    fn notice_cancel(&mut self, shell: &Shell) {
        if self.bundle_cancelled(shell) {
            self.bundle = None;
            self.bundle_proposed = None;
            self.hits.clear();
            self.keepouts.clear();
            self.halos = Arc::default();
            self.note = None;
        }
        if self.pair_cancelled(shell) {
            self.pair = None;
            self.pair_proposed = None;
            self.hits.clear();
            self.keepouts.clear();
            self.halos = Arc::default();
            self.note = None;
            self.gauge = None;
        }
        if self.route.is_some() && shell.tool_preview().is_none_or(|t| t.title != title()) {
            self.route = None;
            self.hits.clear();
            self.keepouts.clear();
            self.proposed = None;
            self.chooser = None;
            self.via_candidate = None;
            self.halos = Arc::default();
            self.pushed_from.clear();
            self.note = None;
        }
    }

    fn snap_to(&mut self, shell: &Shell, at: Point) -> Point {
        let snapped = super::tool::snap_board_near(shell, at);
        self.cursor = Some(snapped);
        snapped.at
    }

    /// The board's copper index, kept in the Project between edits.
    fn copper(&self, shell: &Shell) -> Option<std::sync::Arc<Copper>> {
        let (project, _) = board(shell)?;
        Copper::of_with_fonts(project, shell.engine().fonts())
    }

    /// Checks the path ahead to `at` (or, with the Via Tool, a Via at `at`).
    fn check(&mut self, shell: &Shell, at: Point) {
        if shell.tool() == Tool::DiffPair {
            self.pair_check(shell, at);
            return;
        }
        if shell.tool() == Tool::MultiTrack {
            self.bundle_check(shell, at);
            return;
        }
        let to = self.candidate_target(shell);
        self.check_to(shell, at, to);
    }

    fn check_to(&mut self, shell: &Shell, at: Point, target: Option<Uuid>) {
        self.preferences_seen = shell.preferences_generation();
        self.board_seen = shell.engine().history().states();
        self.via_candidate = None;
        self.via_path = Err(None);
        self.hits.clear();
        self.keepouts.clear();
        if shell.tool() == Tool::Via && self.route.is_none() {
            let Some((project, _)) = board(shell) else {
                return;
            };
            let pcb = project.pcb().expect("a board");
            let kind = shell.board_view().stitching_type(pcb);
            let span = kind.span();
            let Some(copper) = self.copper(shell) else {
                return;
            };
            let net = pcb
                .span_layers(span)
                .into_iter()
                .find_map(|l| copper.net_at(l, at));
            let remember = shell.preferences().pcb.route.remember_per_net;
            // A Via placed inside a Rule Area takes its `via_size`.
            let areas = route::areas::via_areas(pcb).at(at);
            let (diameter, hole) = route::memory::via_start_in(pcb, net, kind, remember, &areas);
            let allowed = reda_engine::pcb::rules::via_type_allowed(pcb, net, kind.uuid);
            let proposal = copper.propose_via(
                pcb,
                at,
                net,
                RouteVia {
                    span,
                    diameter,
                    hole,
                    unused_layers: kind.unused_layers,
                },
                &[],
            );
            self.note = (!allowed).then(|| tr!("via-type-disallowed"));
            let hits = copper.clearance(pcb, &proposal, &[]);
            let keepouts = keepout::keepouts_hit(pcb, &proposal);
            let active = shell
                .board_view()
                .active_layer(project)
                .unwrap_or(span.from);
            self.via = Some(ViaCursor {
                at,
                diameter: if proposal.has_land(active) {
                    diameter.on(span, active)
                } else {
                    hole
                },
                blocked: !allowed || !hits.is_empty() || !keepouts.is_empty(),
            });
            self.hits = hits;
            self.keepouts = keepouts;
            return;
        }
        self.via = None;
        // The last result, the hint `pcb.route.follow_previous` passes.
        let last = self.proposed.take();
        self.halos = Arc::default();
        self.pushed_from.clear();
        let Some(route) = &self.route else {
            return;
        };
        let (Some((project, _)), Some(copper)) = (board(shell), self.copper(shell)) else {
            return;
        };
        let prefs = &shell.preferences().pcb.route;
        let origin = route
            .steps
            .iter()
            .find_map(|s| match s {
                Step::Leg(l) => Some(l),
                Step::Via(..) => None,
            })
            .unwrap_or(&route.leg);
        let narrowest = route
            .steps
            .iter()
            .filter_map(|s| match s {
                Step::Leg(l) => Some(l.width),
                Step::Via(..) => None,
            })
            .min();
        let request = Request {
            origin: Some(route::RouteEnd {
                layer: origin.layer,
                at: origin.points[0],
            }),
            narrowest,
            ignore: if route.net.is_none() {
                route.start_objects.clone()
            } else {
                Vec::new()
            },
            moved: route.overlay.moved(),
            leg: route.leg.points.clone(),
            leg_arcs: route.leg.arcs.clone(),
            layer_changes: if prefs.obstacle_mode == route::ObstacleMode::AutoMultilayer {
                self.layer_changes(project.pcb().expect("a board"), route)
            } else {
                Vec::new()
            },
            previous: last.filter(|_| prefs.follow_previous).map(Box::new),
            follow: route::areas::Follow::new(route.chosen_width),
            ..prefs.settings().request(
                self.steering(),
                (route.last(), at),
                route.leg.layer,
                route.leg.width,
                route.net,
            )
        };
        let pcb = project.pcb().expect("a board");
        let ends = route.track_ends(&[]);
        let proposed = route::propose_with_vias(&copper, pcb, &request, &route.steps, &ends);
        self.moves += 1;
        if target.is_some() {
            self.via_path = self.path_to_via(shell, &copper, &request, &proposed, at);
        }
        self.request = Some(request);
        self.stack_rings.clear();
        for step in &route.steps {
            let Step::Via(at, members) = step else {
                continue;
            };
            let mut rings = std::collections::BTreeSet::new();
            for &via in members {
                let proposal = copper.propose_via(pcb, *at, route.net, via, &ends);
                rings.insert(via.hole);
                rings.extend(
                    proposal
                        .via_layers(pcb)
                        .into_iter()
                        .filter_map(|(_, diameter)| diameter),
                );
            }
            self.stack_rings.push((*at, rings));
        }
        let display = prefs.clearance_display;
        let layer = route.leg.layer;
        let net = route.net;
        self.note = proposed
            .fell_back
            .map(|f| fallback_note(prefs.obstacle_mode, f))
            .or(proposed.note.map(note_text));
        self.hits = proposed.obstacles.copper.clone();
        self.keepouts = proposed.obstacles.keepouts.clone();
        self.pushed_from = pushed_from(pcb, &proposed.pushed);
        self.proposed = Some(proposed);
        let preview = self.preview();
        self.gauge = net
            .zip(preview)
            .and_then(|(net, preview)| self.gauge_board.measure_route(shell, net, &preview));
        self.via_candidate = target.and_then(|to| self.preview_vias(shell, &copper, at, to));
        let near = (display == ClearanceDisplay::Near).then_some((at, CLEARANCE_NEAR));
        if display != ClearanceDisplay::Off
            && self
                .via_candidate
                .as_ref()
                .is_none_or(|c| c.members.is_empty())
        {
            // Pushed neighbours have their halos where the preview shows them: every
            // level, and what this move pushes.
            let pushed = self.proposed.as_ref().map(|p| p.pushed.as_slice());
            let laid = Laid::of(pushed.unwrap_or_default());
            self.halos = match near {
                // `all`: the board's own halos are worked out once per copper index, and a
                // push lays only the Tracks it moved over them.
                None => {
                    let board = self.board_halos(&copper, pcb, layer, net);
                    if laid == Laid::default() {
                        board
                    } else {
                        Arc::new(copper.halos_laid(pcb, layer, net, &board, &laid))
                    }
                }
                Some(_) => Arc::new(copper.halos_over(pcb, layer, net, near, &laid)),
            };
        }
    }

    /// [`Copper::halos`] of `copper` on `layer` for `net`, with no `near`: kept while the
    /// copper index is the same one.
    fn board_halos(
        &mut self,
        copper: &Arc<Copper>,
        pcb: &PcbDocument,
        layer: Uuid,
        net: Option<Uuid>,
    ) -> Arc<Vec<Halo>> {
        let kept = (self.board_halos.as_ref())
            .filter(|b| Arc::ptr_eq(&b.copper, copper) && b.layer == layer && b.net == net);
        if let Some(b) = kept {
            return b.halos.clone();
        }
        let halos = Arc::new(copper.halos(pcb, layer, net, None));
        self.board_halos = Some(BoardHalos {
            copper: copper.clone(),
            layer,
            net,
            halos: halos.clone(),
        });
        halos
    }

    /// What `V` at `at` places on the route's Layer up to its Via, and what it pushes: the
    /// proposal when it reaches `at` there; when `auto_multilayer` changed Layer instead,
    /// the route on this Layer, proposed again without the change. Either way a path the
    /// preview checked over the board and every level; `Err` (with why) when none reaches,
    /// so `V` never places unchecked copper.
    fn path_to_via(
        &self,
        shell: &Shell,
        copper: &Copper,
        request: &Request,
        proposed: &Proposed,
        at: Point,
    ) -> Result<Proposed, Option<String>> {
        if let Some(whole) = reaching(proposed, at) {
            return Ok(whole);
        }
        let short = if proposed.via.is_some()
            && let Some((route, pcb)) = self
                .route
                .as_ref()
                .zip(shell.engine().project().and_then(Project::pcb))
        {
            // `multilayer`'s route on this Layer: with no Layer change to try it is
            // exactly what it compared the changes with.
            let here = Request {
                change_layer: false,
                layer_changes: Vec::new(),
                ..request.clone()
            };
            let ends = route.track_ends(&[]);
            let here = route::propose_with_vias(copper, pcb, &here, &route.steps, &ends);
            if let Some(whole) = reaching(&here, at) {
                return Ok(whole);
            }
            here
        } else {
            proposed.clone()
        };
        let found = &short.obstacles;
        Err(refusal(shell, &found.copper, &found.keepouts, &found.edges))
    }

    /// Why the last check refused, for the status bar.
    fn why_blocked(&self, shell: &Shell) -> Option<String> {
        let edges = self.proposed.as_ref().map(|p| p.obstacles.edges.as_slice());
        refusal(shell, &self.hits, &self.keepouts, edges.unwrap_or_default())
    }

    /// Starts a route at `at` on the active copper Layer.
    fn start(&mut self, shell: &mut Shell, at: Point) {
        let Some((project, _)) = board(shell) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let active = shell.board_view().active_layer(project).filter(|l| {
            pcb.layers()
                .layer(*l)
                .is_some_and(|x| x.kind == LayerKind::Copper)
        });
        let Some(default_layer) = active.or_else(|| {
            pcb.layers()
                .find(LayerKind::Copper, Some(Side::Top))
                .map(|l| l.uuid)
        }) else {
            return;
        };
        let Some(copper) = self.copper(shell) else {
            return;
        };
        // A land removed as unused is live: the route brings it back on its Layer.
        let pickups = |layer| {
            let mut items: Vec<_> = copper
                .items_at(layer, at)
                .into_iter()
                .filter(|i| !i.is_artwork() && !matches!(i, reda_engine::pcb::Item::Zone { .. }))
                .collect();
            items.extend(copper.removed_lands_at(pcb, layer, at));
            items
        };
        let (layer, items) = std::iter::once(default_layer)
            .chain(
                pcb.copper_layers()
                    .map(|l| l.uuid)
                    .filter(|&l| l != default_layer),
            )
            .find_map(|layer| {
                let items = pickups(layer);
                (!items.is_empty()).then_some((layer, items))
            })
            .unwrap_or((default_layer, Vec::new()));
        let net = items.iter().find_map(|&i| copper.net(i));
        let start_objects: Vec<_> = items.iter().map(|i| i.object()).collect();
        let prefs = &shell.preferences().pcb.route;
        let remember = prefs.remember_per_net;
        // The width for where the route starts: inside a Rule Area that sets one, its.
        let areas = route::width::width_areas_at(pcb, at);
        let started = route::width::start_width_in(
            pcb,
            &copper,
            net,
            (layer, at),
            route::width::WidthStart {
                mode: prefs.width_mode(),
                user: self.user_width,
                pickup: prefs.pickup_width,
                remember,
            },
            &areas,
        );
        let width = started.width;
        let user = route::memory::user_width(pcb, net, remember, self.user_width);
        let mode =
            route::width::mode_width_in(pcb, net, Some(layer), &areas, prefs.width_mode(), user);
        let remembered = started.from == route::width::WidthFrom::Remembered;
        let follows_preferred_width = !remembered
            && (prefs.width_mode() == route::WidthMode::Preferred || mode.is_none())
            && width == route::width::changed_layer_at(pcb, net, layer, Some(at), None);
        if remember {
            // No board-wide last chosen Via size: each route starts from its Net's.
            self.start_via_size(pcb, net);
        }
        self.picked_target = None;
        self.hovered_layer = None;
        self.route = Some(Route {
            net,
            // A remembered width is clipped again on each Layer, from what is stored.
            chosen_width: if remembered {
                route::memory::remembered_width(pcb, net)
            } else {
                (!follows_preferred_width).then_some(width)
            },
            width_mode: remembered.then_some(route::WidthMode::User),
            width_remembered: remembered,
            widths: Vec::new(),
            via_sizes: Vec::new(),
            steps: Vec::new(),
            leg: Leg {
                layer,
                width,
                points: vec![at],
                arcs: Vec::new(),
            },
            objects: start_objects
                .iter()
                .copied()
                .chain([pcb.stackup().uuid, pcb.layers().uuid])
                .collect(),
            start_objects,
            overlay: Overlay::default(),
            marks: Vec::new(),
        });
        if shell.board_view().active_layer(project) != Some(layer) {
            let _ = shell.run_reporting("pcb.layer.activate", json!({"layer":layer}));
        }
        shell.begin_tool(ToolPreview::new(title(), self.objects()));
        self.check(shell, at);
    }

    fn objects(&self) -> Vec<Uuid> {
        self.route
            .as_ref()
            .map(|r| r.objects.clone())
            .unwrap_or_default()
    }

    /// Adds the copper under `at` to what the preview depends on.
    fn depend_on(&mut self, shell: &mut Shell, at: Point) {
        let Some(layer) = self.route.as_ref().map(|r| r.leg.layer) else {
            return;
        };
        let found: Vec<Uuid> = self
            .copper(shell)
            .map(|c| c.items_at(layer, at).iter().map(|i| i.object()).collect())
            .unwrap_or_default();
        let route = self.route.as_mut().expect("routing");
        for o in found {
            if !route.objects.contains(&o) {
                route.objects.push(o);
            }
        }
        shell.begin_tool(ToolPreview::new(title(), self.objects()));
    }

    /// The Via Tool's click: a stitching Via at `at` unless it breaks clearance.
    fn place_via(&mut self, shell: &mut Shell, at: Point) {
        if let Some(why) = self.why_blocked(shell) {
            shell.report(why);
            return;
        }
        if self.via.is_some_and(|v| v.blocked) {
            if let Some(why) = &self.note {
                shell.report(why.clone());
            }
            return;
        }
        let Some(pcb) = shell.engine().project().and_then(|p| p.pcb()) else {
            return;
        };
        let kind = shell.board_view().stitching_type(pcb);
        let teardrop = crate::object_defaults::current(shell).pcb.via.teardrop;
        let mut params = json!({"at": {"x": at.x, "y": at.y}, "from": kind.from, "to": kind.to,
                                "teardrop": teardrop});
        // A Via placed on its own takes its Net's remembered size.
        if let Some((diameter, hole)) = self.stitching_memory(shell, at) {
            params["diameter"] = json!(diameter);
            params["hole"] = json!(hole);
        }
        // As for a route: the commit carries the copper index only while no one holds it.
        self.board_halos = None;
        let _ = shell.run_reporting("pcb.via.add", params);
        self.check(shell, at);
    }
}

/// Whether a right-click on the board ends the route rather than opening the context
/// menu: while the Track Tool is active. The
/// measure Tool takes it too, to end measuring (pcb.md#measuring).
pub fn takes_right_click(shell: &Shell) -> bool {
    matches!(
        shell.tool(),
        Tool::Route | Tool::DiffPair | Tool::MultiTrack | Tool::Measure | Tool::Tuning
    )
}

/// The status-bar text for a `propose` or `commit` note.
fn note_text(note: route::Note) -> String {
    match note {
        route::Note::LoopNarrower => tr!("route-loop-narrower"),
        route::Note::LoopBranch => tr!("route-loop-branch"),
        route::Note::LoopThroughVias => tr!("route-loop-through-vias"),
        route::Note::LoopLocked => tr!("route-loop-locked"),
        route::Note::ZoneNotConnected => tr!("route-zone-not-connected"),
    }
}

/// An obstacle mode's name as the Routing Bar and Preferences write it: "Walk around".
pub fn obstacle_mode_label(mode: route::ObstacleMode) -> String {
    match mode {
        route::ObstacleMode::Push => tr!("pref-pcb-route-obstacle-mode-push"),
        route::ObstacleMode::HugPush => tr!("pref-pcb-route-obstacle-mode-hug-push"),
        route::ObstacleMode::Auto => tr!("pref-pcb-route-obstacle-mode-auto"),
        route::ObstacleMode::AutoMultilayer => {
            tr!("pref-pcb-route-obstacle-mode-auto-multilayer")
        }
        route::ObstacleMode::Walkaround => tr!("pref-pcb-route-obstacle-mode-walkaround"),
        route::ObstacleMode::Stop => tr!("pref-pcb-route-obstacle-mode-stop"),
        route::ObstacleMode::Ignore => tr!("pref-pcb-route-obstacle-mode-ignore"),
        route::ObstacleMode::Highlight => tr!("pref-pcb-route-obstacle-mode-highlight"),
    }
}

/// `proposed` when it reaches `at` on the route's Layer (no `auto_multilayer` Via, not
/// clipped), with its look-ahead placed too.
fn reaching(proposed: &Proposed, at: Point) -> Option<Proposed> {
    let mut whole = proposed.clone();
    if let Some((_, tail)) = whole.look_ahead.split_first() {
        whole.place.extend_from_slice(tail);
        whole.look_ahead.clear();
    }
    (whole.via.is_none() && whole.blocked.is_empty() && whole.place.last() == Some(&at))
        .then_some(whole)
}

/// Why a path that hits these is refused, for the status bar.
fn refusal(
    shell: &Shell,
    hits: &[ClearanceHit],
    keepouts: &[Uuid],
    edges: &[Uuid],
) -> Option<String> {
    if let Some(hit) = hits.first() {
        let units = shell.board_view().units;
        return Some(tr!(
            "route-blocked",
            actual = super::view::format_length(hit.actual, units),
            required = super::view::format_length(hit.required, units)
        ));
    }
    if !keepouts.is_empty() {
        return Some(tr!("route-keepout"));
    }
    if !edges.is_empty() {
        return Some(tr!("route-edge"));
    }
    None
}

/// The note above the Routing Bar when `mode` fell back: the reason, blocked or too
/// complex, and what the route does instead.
fn fallback_note(mode: route::ObstacleMode, fell: route::FellBack) -> String {
    let (mode, to) = (obstacle_mode_label(mode), obstacle_mode_label(fell.to));
    match fell.reason {
        route::FallbackReason::Blocked => {
            tr!(
                "route-fallback-blocked",
                mode = mode.as_str(),
                to = to.as_str()
            )
        }
        route::FallbackReason::Budget => {
            tr!(
                "route-fallback-budget",
                mode = mode.as_str(),
                to = to.as_str()
            )
        }
    }
}

/// The board's Track widths to step through: the preferred width of every `track_width`
/// record, the board-wide one's and every enabled Net Class's, sorted.
fn widths(pcb: &PcbDocument) -> Vec<Nm> {
    let mut out: Vec<Nm> = pcb
        .rules()
        .filter(|r| r.kind == RuleKind::TrackWidth && (r.enabled || r.scope.is_board_wide()))
        .filter_map(|r| r.values.preferred)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The open Project and its PCB Document's UUID.
fn board(shell: &Shell) -> Option<(&Project, Uuid)> {
    let project = shell.engine().project()?;
    Some((project, project.pcb()?.uuid))
}

/// How a piece of the route's preview is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// Held by the Tool: solid.
    Placed,
    /// What the next click places: translucent, not hatched.
    Proposed,
    /// Proposed but breaking a rule (`ignore`, `highlight`): translucent in the violation
    /// colour.
    Violating,
    /// The look-ahead tail the next click doesn't place: hollow.
    LookAhead,
    /// Out of reach in `stop`: a thin ghost to the cursor, an X at its end.
    Blocked,
    /// What loop removal deletes when the route ends: red.
    Removed,
    /// A pushed neighbour at its new place: translucent.
    Pushed,
    /// A pushed neighbour where the board has it: dimmed under the canvas background.
    Dimmed,
}

impl Look {
    /// The colour, from the theme's `accent`, violation colour `refused` and the canvas
    /// `background`.
    pub fn color(
        self,
        accent: egui::Color32,
        refused: egui::Color32,
        background: egui::Color32,
    ) -> egui::Color32 {
        match self {
            Look::Pushed => accent.gamma_multiply(0.4),
            Look::Dimmed => background.gamma_multiply(0.7),
            Look::Placed => accent,
            Look::Proposed => accent.gamma_multiply(0.55),
            Look::Violating => refused.gamma_multiply(0.55),
            Look::LookAhead => accent,
            Look::Blocked => refused.gamma_multiply(0.7),
            Look::Removed => refused,
        }
    }

    /// Drawn as an outline at its width rather than filled.
    pub fn hollow(self) -> bool {
        matches!(self, Look::LookAhead | Look::Removed)
    }
}

/// One piece of the preview: a path at a width, drawn its [`Look`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewStroke {
    pub look: Look,
    pub points: Vec<Point>,
    /// The copper width; zero draws a hairline.
    pub width: Nm,
}

/// Where the board has what `pushed` moves, with its width: each Track, and each Via as a
/// dot (a path that goes nowhere).
pub(super) fn pushed_from(pcb: &PcbDocument, pushed: &[route::Pushed]) -> Vec<(Vec<Point>, Nm)> {
    let mut tracks: Vec<Uuid> = Vec::new();
    for t in pushed.iter().flat_map(|p| p.tracks.iter().chain(&p.cut)) {
        if !tracks.contains(t) {
            tracks.push(*t);
        }
    }
    let vias = (pushed.iter()).filter_map(|p| Some((pcb.via(p.via.as_ref()?.uuid)?, p.width)));
    (tracks.into_iter().filter_map(|t| pcb.track(t)))
        .map(|t| (curve(&[t.geometry]), t.width))
        .chain(vias.map(|(via, width)| (vec![via.at; 2], width)))
        .collect()
}

/// The path `pushed` is drawn as at its new place: a line's own, a Via's as a dot.
pub(super) fn pushed_path(pushed: &route::Pushed) -> Vec<Point> {
    match pushed.via {
        Some(_) => vec![pushed.points[0]; 2],
        None => curve(&pushed.pieces()),
    }
}

/// What every routing Tool's preview says about copper other than the route's own, and how
/// its path ahead stands: drawn one way for the Track, pair and Multi-Track Tools.
pub(super) struct PreviewCommon<'a> {
    /// Where the pushed neighbours are on the board, and where they go.
    pub pushed_from: &'a [(Vec<Point>, Nm)],
    pub pushed: &'a [route::Pushed],
    /// What loop removal deletes.
    pub removes: Option<&'a route::Removal>,
    /// The part of the way to the cursor out of reach.
    pub blocked: &'a [Point],
    pub status: Status,
}

impl PreviewCommon<'_> {
    /// What lies under the route, in paint order: the pushed neighbours' places on the
    /// board dimmed, their new places, and the old path loop removal deletes.
    pub fn under(&self) -> Vec<PreviewStroke> {
        let from = (self.pushed_from.iter()).map(|(points, w)| (Look::Dimmed, points.clone(), *w));
        let to = (self.pushed.iter()).map(|p| (Look::Pushed, pushed_path(p), p.width));
        let gone = (self.removes.iter().flat_map(|r| &r.removed))
            .map(|p| (Look::Removed, p.points(), p.width));
        from.chain(to)
            .chain(gone)
            .filter(|(_, points, _)| points.len() > 1)
            .map(|(look, points, width)| PreviewStroke {
                look,
                points,
                width,
            })
            .collect()
    }

    /// How what the next click places is drawn.
    pub fn next(&self) -> Look {
        if self.status == Status::Violating {
            Look::Violating
        } else {
            Look::Proposed
        }
    }

    /// The part out of reach, over the route.
    pub fn over(&self) -> Option<PreviewStroke> {
        (self.blocked.len() > 1).then(|| PreviewStroke {
            look: Look::Blocked,
            points: self.blocked.to_vec(),
            width: Nm::ZERO,
        })
    }
}

/// What the canvas draws for `preview`, in paint order: the pushed neighbours' places on
/// the board dimmed and their new places, the old path loop removal deletes, placed legs,
/// the proposed segments, the look-ahead tail and the ghost.
pub fn strokes(preview: &Preview) -> Vec<PreviewStroke> {
    let proposed = preview.proposed.as_ref();
    let common = PreviewCommon {
        pushed_from: &preview.pushed_from,
        pushed: &preview.pushed,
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
    for leg in &preview.legs {
        if leg.arcs.is_empty() {
            push(Look::Placed, &leg.points, leg.width);
        } else {
            push(Look::Placed, &curve(&leg.geometry()), leg.width);
        }
    }
    let rounded = !preview.placed_arcs.is_empty()
        || preview
            .proposed
            .as_ref()
            .is_some_and(|p| !p.arcs.is_empty());
    if !rounded {
        push(Look::Placed, &preview.placed, preview.width);
    }
    match &preview.proposed {
        Some(proposed) if rounded => {
            for stroke in rounded_strokes(preview, proposed) {
                push(stroke.look, &stroke.points, stroke.width);
            }
        }
        None if rounded => {
            let leg = Leg {
                layer: preview.layer,
                width: preview.width,
                points: preview.placed.clone(),
                arcs: preview.placed_arcs.clone(),
            };
            push(Look::Placed, &curve(&leg.geometry()), preview.width);
            push(Look::Proposed, &preview.ahead, preview.width);
        }
        Some(proposed) => {
            let look = common.next();
            // Each run of segments at one width: auto-shrink narrows some, and beyond an
            // `auto_multilayer` Via the route has that Layer's width.
            let width = proposed.via.as_ref().map_or(preview.width, |c| c.width);
            let width_at = |i: usize| proposed.widths.get(i).copied().unwrap_or(width);
            let mut from = 0;
            let place = &proposed.place;
            for i in 1..place.len() {
                if i + 1 == place.len() || width_at(i) != width_at(from) {
                    push(look, &place[from..=i], width_at(from));
                    from = i;
                }
            }
            let tail = place.len().saturating_sub(1);
            push(Look::LookAhead, &proposed.look_ahead, width_at(tail));
        }
        None => push(Look::Proposed, &preview.ahead, preview.width),
    }
    out.extend(common.over());
    out
}

/// How finely an arc of the preview is drawn: a chord every 5°.
const CHORD_STEP: f64 = std::f64::consts::PI / 36.0;

/// `pieces` end to end as one line of points, each arc as its chords.
pub(super) fn curve(pieces: &[TrackGeometry]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::new();
    for piece in pieces {
        for p in route::arcs::chords(piece, CHORD_STEP) {
            if out.last() != Some(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// The route's copper on the Layer it is on, from the current leg's first point (or the
/// `auto_multilayer` Via) to the cursor: what is placed, what the next click places and the
/// look-ahead tail, each segment and rounded corner in order.
pub(super) struct Rounded {
    /// How many segments are placed, and how many the click places.
    placed: usize,
    place: usize,
    /// Each piece with its width.
    pub pieces: Vec<(route::arcs::Part, Nm, TrackGeometry)>,
}

pub(super) fn rounded(preview: &Preview, proposed: &Proposed) -> Rounded {
    use route::arcs::{self, Part};
    let width = proposed.via.as_ref().map_or(preview.width, |c| c.width);
    // Past Staggered Vias the route goes on from the chain's last centre.
    let placed: &[Point] = if proposed.via.as_ref().is_some_and(|c| c.chain.is_some()) {
        &proposed.place[..proposed.place.len().min(1)]
    } else if proposed.via.is_some() {
        &preview.placed[preview.placed.len().saturating_sub(1)..]
    } else {
        &preview.placed
    };
    let p = placed.len().saturating_sub(1);
    let q = proposed.place.len().saturating_sub(1);
    let points: Vec<Point> = placed
        .iter()
        .chain(proposed.place.iter().skip(1))
        .chain(proposed.look_ahead.iter().skip(1))
        .copied()
        .collect();
    let was = arcs::recorded(&preview.placed_arcs, preview.width);
    let now = arcs::recorded(&proposed.arcs, width);
    let want = |i: usize| {
        let at = points[i];
        if i < p { was(at) } else { now(at) }
    };
    let fillets = arcs::fit(&points, &want, Nm::ZERO, &mut |_, _| true);
    let pieces = (arcs::pieces(&points, &fillets).into_iter())
        .map(|(part, g)| {
            let (Part::Segment(i) | Part::Corner(i)) = part;
            let width = if i < p {
                preview.width
            } else {
                proposed.widths.get(i - p).copied().unwrap_or(width)
            };
            (part, width, g)
        })
        .collect();
    Rounded {
        placed: p,
        place: q,
        pieces,
    }
}

/// The current leg and the proposal in `45_arc` and `90_arc`, with their corners'
/// arcs: the placed copper solid up to where the arc at the click it ends on begins, the
/// arc there and what the click places translucent, and the arc where the look-ahead
/// tail turns off and the tail hollow, as `propose` fitted them.
fn rounded_strokes(preview: &Preview, proposed: &Proposed) -> Vec<PreviewStroke> {
    use route::arcs::{self, Part};
    let next = if proposed.status == Status::Violating {
        Look::Violating
    } else {
        Look::Proposed
    };
    let laid = rounded(preview, proposed);
    let mut out: Vec<PreviewStroke> = Vec::new();
    for (part, width, piece) in laid.pieces {
        let (Part::Segment(i) | Part::Corner(i)) = part;
        let look = if i < laid.placed {
            Look::Placed
        } else if i < laid.placed + laid.place {
            next
        } else {
            Look::LookAhead
        };
        let chords = arcs::chords(&piece, CHORD_STEP);
        match out.last_mut() {
            Some(s) if s.look == look && s.width == width && s.points.last() == chords.first() => {
                s.points.extend_from_slice(&chords[1..]);
            }
            _ => out.push(PreviewStroke {
                look,
                points: chords,
                width,
            }),
        }
    }
    out
}

/// Gives the board canvas of `document` the clearance display's shade in `color`, or none
/// with no colour (a view-only canvas) ("Clearance display"). The
/// canvas blends it over the board, so it is round where copper is grown and one even
/// shade where halos overlap.
pub fn shade(shell: &mut Shell, document: Uuid, color: Option<egui::Color32>) {
    let shade = color.and_then(|c| shell.router_mut().shade([c.r(), c.g(), c.b()]));
    if let Some(tab) = shell.document_tab_mut(document) {
        tab.shade = shade;
    }
}

/// Draws the route in flight (placed legs, the path ahead in red while it breaks
/// clearance, its Vias) or the Via Tool's Via at the cursor, over the board canvas.
pub fn draw(ui: &egui::Ui, shell: &Shell, input: &crate::canvas::CanvasInputs) {
    use egui::{Color32, Stroke};
    let router = shell.router();
    let painter = ui.painter_at(input.rect);
    let crate::theme::CanvasInks {
        accent,
        refused,
        background,
    } = crate::theme::canvas_inks(ui);
    let screen = |p: Point| input.screen_point((p.x.0 as f64, p.y.0 as f64));
    let points = |n: Nm| (n.0 as f64 / input.camera.nm_per_point).max(1.0) as f32;
    let path = |pts: &[Point], width: Nm, color: Color32| {
        for pair in pts.windows(2) {
            painter.line_segment(
                [screen(pair[0]), screen(pair[1])],
                Stroke::new(points(width), color),
            );
        }
    };
    // Pushed copper: a pushed Via is a path that goes nowhere, drawn as a dot.
    let filled = |stroke: &PreviewStroke, color: Color32| match stroke.points[..] {
        [a, b] if a == b && matches!(stroke.look, Look::Pushed | Look::Dimmed) => {
            painter.circle_filled(screen(a), points(stroke.width) / 2.0, color);
        }
        _ => path(&stroke.points, stroke.width, color),
    };
    // A hollow path: the two edges of each segment at `width` apart.
    let outline = |pts: &[Point], width: Nm, color: Color32| {
        let half = points(width) / 2.0;
        for pair in pts.windows(2) {
            let (a, b) = (screen(pair[0]), screen(pair[1]));
            let along = (b - a).normalized();
            let side = egui::vec2(-along.y, along.x) * half;
            let stroke = Stroke::new(1.0, color);
            painter.line_segment([a + side, b + side], stroke);
            painter.line_segment([a - side, b - side], stroke);
        }
        // Round ends, and a round joint where the path turns sharply; an arc's chords turn
        // a little at each point and need none.
        for (i, &p) in pts.iter().enumerate() {
            let turns = match (i.checked_sub(1).map(|j| pts[j]), pts.get(i + 1)) {
                (Some(a), Some(&b)) => {
                    route::arcs::turn(a, p, b).is_some_and(|t| t.abs() > 2.0 * CHORD_STEP)
                }
                _ => true,
            };
            if turns {
                painter.circle_stroke(screen(p), half, Stroke::new(1.0, color));
            }
        }
    };
    let via = |at: Point, diameter: Nm, color: Color32| {
        painter.circle_stroke(screen(at), points(diameter) / 2.0, Stroke::new(2.0, color));
    };
    // A preview's strokes, the way out of reach ending in a cross.
    let lay = |strokes: Vec<PreviewStroke>| {
        for stroke in strokes {
            let color = stroke.look.color(accent, refused, background);
            if stroke.look.hollow() {
                outline(&stroke.points, stroke.width, color);
            } else {
                filled(&stroke, color);
            }
            if stroke.look == Look::Blocked
                && let Some(end) = stroke.points.last()
            {
                let c = screen(*end);
                let d = 4.0;
                let x = Stroke::new(1.5, color);
                painter.line_segment([c + egui::vec2(-d, -d), c + egui::vec2(d, d)], x);
                painter.line_segment([c + egui::vec2(-d, d), c + egui::vec2(d, -d)], x);
            }
        }
    };
    if let Some(p) = router.bundle_preview() {
        lay(bundle::strokes(&p));
        // The Vias of its Layer changes, and the Tracks joining Staggered Vias, as placed.
        let placed = Look::Placed.color(accent, refused, background);
        for (points, width) in &p.joins {
            path(points, *width, placed);
        }
        for (at, member) in &p.vias {
            via(*at, member.diameter.start, placed);
        }
        // While picking: a ring on each start, and the box being dragged.
        if !p.routing {
            for start in &p.starts {
                painter.circle_stroke(screen(start.at), 6.0, Stroke::new(2.0, accent));
            }
            if let Some((a, b)) = p.band {
                let rect = egui::Rect::from_two_pos(screen(a), screen(b));
                painter.rect_stroke(
                    rect,
                    0.0,
                    Stroke::new(1.0, accent),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }
    if let Some(p) = router.pair_preview() {
        lay(pair::strokes(&p));
        // The Vias of its Layer changes, as placed.
        let placed = Look::Placed.color(accent, refused, background);
        for (at, member) in p.vias.iter().flatten() {
            via(*at, member.diameter.start, placed);
        }
    }
    if let Some(p) = router.preview() {
        let placed = accent.gamma_multiply(0.8);
        lay(strokes(&p));
        let removed = Look::Removed.color(accent, refused, background);
        for (at, rings) in &router.stack_rings {
            let color = if p.removed_vias.contains(at) {
                removed
            } else {
                placed
            };
            for &ring in rings {
                via(*at, ring, color);
            }
        }
        // The Vias `auto_multilayer` places first, translucent as the path is: a Via, a
        // Via Stack or Staggered Vias with their joining Tracks.
        if let Some(proposed) = &p.proposed
            && let (Some(change), Some(at)) = (&proposed.via, proposed.place.first())
        {
            let color = Look::Proposed.color(accent, refused, background);
            let chain = change.chain_at(*at);
            for join in &chain.joins {
                path(&join.points, join.width, color);
            }
            for (at, members) in &chain.centres {
                for member in members {
                    via(*at, member.diameter.start, color);
                    via(*at, member.hole, color);
                }
            }
        }
        if let Some(candidate) = p.via_candidate {
            let color = if candidate.blocked.is_some() {
                refused
            } else {
                accent
            };
            for join in &candidate.chain.joins {
                path(&join.points, join.width, color);
            }
            for ring in candidate.rings {
                via(candidate.at, ring, color);
            }
            for (at, rings) in &candidate.beyond {
                for &ring in rings {
                    via(*at, ring, color);
                }
            }
            if !candidate.label.is_empty() {
                painter.text(
                    screen(candidate.at) + egui::vec2(12., -10.),
                    egui::Align2::LEFT_BOTTOM,
                    candidate.label,
                    egui::TextStyle::Body.resolve(ui.style()),
                    color,
                );
            }
        }
    } else if shell.tool() == Tool::Via
        && let Some(v) = router.via_cursor()
    {
        via(v.at, v.diameter, if v.blocked { refused } else { accent });
    }
}
