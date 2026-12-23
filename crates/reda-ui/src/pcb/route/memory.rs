//! The Track Tool's side of a Net's routing memory:
//! the `user` width mode on a Net that remembers a
//! width, `3` changing the current route only there, the remembered Via size, the Routing
//! Bar's marks, and what a finished route writes back. With `pcb.route.remember_per_net`
//! off none of it applies and `user` is the board's last chosen width, as in v0.1.

use super::*;
use reda_engine::model::RememberedVia;

impl Router {
    /// Whether the Net memory is on (`pcb.route.remember_per_net`).
    fn remembers(shell: &Shell) -> bool {
        shell.preferences().pcb.route.remember_per_net
    }

    /// What the route's Net remembers, with the memory on.
    fn memory(&self, shell: &Shell) -> Option<reda_engine::model::NetRouting> {
        let net = self.route.as_ref()?.net?;
        let pcb = shell.engine().project()?.pcb()?;
        Self::remembers(shell)
            .then(|| pcb.net(net).map(|n| n.routing))
            .flatten()
    }

    /// The width mode the route follows: its own on a Net with a remembered width (where
    /// `3` changes the current route only), else `pcb.route.width_mode` (a stored `user`
    /// read as `preferred` while the memory is on).
    pub fn width_mode(&self, shell: &Shell) -> route::WidthMode {
        let own = self.route.as_ref().and_then(|r| r.width_mode);
        match own {
            Some(mode) if self.memory(shell).is_some_and(|m| m.width.is_some()) => mode,
            _ => shell.preferences().pcb.route.width_mode(),
        }
    }

    /// The route's Net when the route's width comes from that Net's memory: the Routing
    /// Bar marks it as remembered, with a clear button.
    pub fn width_remembered(&self, shell: &Shell) -> Option<Uuid> {
        let route = self.route.as_ref()?;
        (route.width_remembered && self.memory(shell)?.width.is_some()).then_some(route.net?)
    }

    /// The route's Net when the next Via's size comes from that Net's memory (a drilled
    /// Via: a Micro Via never takes it).
    pub fn via_remembered(&self, shell: &Shell) -> Option<Uuid> {
        let route = self.route.as_ref()?;
        if !self.via_remembered
            || self.via_mode != route::WidthMode::User
            || self.memory(shell)?.via.is_none()
        {
            return None;
        }
        let pcb = shell.engine().project()?.pcb()?;
        let micro = self
            .via_candidate
            .as_ref()
            .and_then(|c| c.members.first())
            .and_then(|m| pcb.stackup().type_for_span(m.span))
            .is_some_and(|t| t.micro);
        (!micro).then_some(route.net?)
    }

    /// `3`: the next width mode, skipping an absent limit and an empty `user`. On a Net
    /// with a remembered width it changes the current route only, and `user` is the
    /// remembered width; elsewhere it writes `pcb.route.width_mode`.
    pub(super) fn next_width_mode(&mut self, shell: &mut Shell) {
        let Some((project, _)) = board(shell) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let net = self.route.as_ref().and_then(|r| r.net);
        let layer = self
            .route
            .as_ref()
            .map(|r| r.leg.layer)
            .or_else(|| shell.board_view().active_layer(project));
        let remember = Self::remembers(shell);
        let memory = remember
            .then(|| route::memory::remembered_width(pcb, net))
            .flatten();
        let user = route::memory::user_width(pcb, net, remember, self.user_width);
        let current = self.width_mode(shell);
        // The width the mode gives where the route's head is: a Rule Area's there.
        let areas = self.head_areas(pcb);
        let next = route::width::next_mode_in(pcb, net, layer, &areas, current, user);
        let width = route::width::mode_width_in(pcb, net, layer, &areas, next, user);
        let own = memory.is_some() && self.route.is_some();
        if !own {
            let _ = shell.run_reporting(
                "app.preferences.set",
                json!({ "key": "pcb.route.width_mode", "value": next }),
            );
        }
        let Some(width) = width else {
            return;
        };
        let chosen = match next {
            route::WidthMode::Preferred => None,
            route::WidthMode::User if memory.is_some() => memory,
            _ => Some(width),
        };
        self.apply_width(shell, width, chosen);
        if let Some(route) = self.route.as_mut() {
            if own {
                route.width_mode = Some(next);
            }
            route.width_remembered = memory.is_some() && next == route::WidthMode::User;
            route.widths.push((route.steps.len(), None));
        }
    }

    /// At a route's start, with the memory on: the Via size is the Net's remembered one,
    /// else the Net's starting size. No size chosen on another route carries over.
    pub(super) fn start_via_size(&mut self, pcb: &PcbDocument, net: Option<Uuid>) {
        let remembered = route::memory::remembered_via_size(pcb, net);
        self.via_size = remembered.map(|v| ViaSize {
            diameter: v.diameter,
            hole: v.hole,
        });
        self.via_mode = if remembered.is_some() {
            route::WidthMode::User
        } else {
            route::WidthMode::Preferred
        };
        self.via_remembered = remembered.is_some();
    }

    /// The Via Tool's size at `at` from the memory of the Net there, clipped to its
    /// limits; `None` with nothing remembered, a Micro Via, or the memory off.
    pub(super) fn stitching_memory(&self, shell: &Shell, at: Point) -> Option<(Nm, Nm)> {
        if !Self::remembers(shell) {
            return None;
        }
        let pcb = shell.engine().project()?.pcb()?;
        let copper = self.copper(shell)?;
        let kind = shell.board_view().stitching_type(pcb);
        let net = pcb
            .span_layers(kind.span())
            .into_iter()
            .find_map(|l| copper.net_at(l, at));
        let areas = route::areas::via_areas(pcb).at(at);
        let (diameter, hole) = route::memory::remembered_via_in(pcb, net, kind, &areas)?;
        Some((diameter.start, hole))
    }
}

/// Whether `steps[from..to]` places copper: a leg of two points or more.
fn places_leg(steps: &[Step], from: usize, to: usize) -> bool {
    let to = to.min(steps.len());
    from < to
        && steps[from..to]
            .iter()
            .any(|s| matches!(s, Step::Leg(l) if l.points.len() > 1))
}

/// The last typed or chosen width that copper was placed at, of a route's `widths`
/// changes (each by the step its copper starts at); `steps` ends with the last leg.
pub(super) fn typed_width_placed(widths: &[(usize, Option<Nm>)], steps: &[Step]) -> Option<Nm> {
    widths
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, (from, typed))| {
            let to = widths.get(i + 1).map_or(usize::MAX, |next| next.0);
            typed.filter(|_| places_leg(steps, *from, to))
        })
}

/// The size of the first drilled Via placed after the last typed or chosen Via size that
/// a Via was placed at; a Micro Via is never remembered.
pub(super) fn chosen_via_placed(
    pcb: &PcbDocument,
    sizes: &[(usize, bool)],
    steps: &[Step],
) -> Option<RememberedVia> {
    sizes
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, (from, chosen))| {
            if !chosen {
                return None;
            }
            let to = sizes.get(i + 1).map_or(usize::MAX, |next| next.0);
            steps
                .get(*from..to.min(steps.len()))?
                .iter()
                .find_map(|step| match step {
                    Step::Via(_, members) => members
                        .iter()
                        .find(|m| pcb.stackup().type_for_span(m.span).is_none_or(|t| !t.micro))
                        .map(|m| RememberedVia {
                            diameter: m.diameter.start,
                            hole: m.hole,
                        }),
                    Step::Leg(_) => None,
                })
        })
}
