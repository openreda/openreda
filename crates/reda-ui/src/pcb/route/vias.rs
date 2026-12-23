//! The requested Layer pair, its permitted choices, and atomic placement of a stack.
use super::*;
use crate::view_state::ViaPairChoice;
use reda_engine::pcb::route::ViaCandidates;
use reda_engine::pcb::rules::{via_ranges_in, via_starting_size_in};

#[derive(Debug)]
pub(super) struct PairCandidates {
    generation: u64,
    document: Uuid,
    /// Every Net whose Vias are of the type chosen.
    nets: Vec<Option<Uuid>>,
    positions: [usize; 2],
    choices: ViaCandidates,
}

pub(super) fn activate(shell: &mut Shell, layer: Uuid) {
    if let Some(pcb) = shell.engine().project().and_then(Project::pcb) {
        let set = pcb.layers().clone();
        shell.board_view_mut().activate(&set, layer);
    }
}

pub(crate) const PAGE_SIZE: usize = 16;

impl Router {
    /// The diameter and hole of the route's next Via, as the Routing Bar shows them: the
    /// proposed stack's first member, else the board's through Via at the Via size mode.
    pub fn via_size_shown(&self, shell: &Shell) -> Option<(Nm, Nm)> {
        let route = self.route.as_ref()?;
        if let Some(member) = self.via_candidate.as_ref().and_then(|c| c.members.first()) {
            return Some((member.diameter.start, member.hole));
        }
        let pcb = shell.engine().project()?.pcb()?;
        let kind = pcb.stackup().through_type();
        let at = self.cursor.map_or_else(|| route.last(), |c| c.at);
        let (diameter, hole) = self.via_for(pcb, route.net, kind, at);
        Some((diameter.start, hole))
    }

    /// The Layer changes `auto_multilayer` may try from the route's Layer: a Via of the
    /// route's current Via size (its mode, or the size chosen with Shift+V) onto each other
    /// Layer the Net may use, the route at its width there.
    pub(super) fn layer_changes(
        &self,
        pcb: &PcbDocument,
        route: &Route,
    ) -> Vec<route::LayerChange> {
        let net = route.net;
        route::layer_changes(
            pcb,
            net,
            route.leg.layer,
            |layer| {
                route::width::changed_layer_at(
                    pcb,
                    net,
                    layer,
                    Some(route.last()),
                    route.chosen_width,
                )
            },
            |kind| self.via_for(pcb, net, kind, route.last()),
        )
    }

    /// The Via size mode (`4`).
    pub fn via_mode(&self) -> route::WidthMode {
        self.via_mode
    }

    /// The size of the route's next Via of `kind` at `at`: its Via size mode's, else its
    /// starting size, for the Rule Areas `at` is in. A Micro Via never takes the Net's
    /// remembered size.
    pub(super) fn via_for(
        &self,
        pcb: &PcbDocument,
        net: Option<Uuid>,
        kind: &reda_engine::model::ViaType,
        at: Point,
    ) -> (reda_engine::model::ViaDiameter, Nm) {
        let areas = route::areas::via_areas(pcb).at(at);
        if kind.micro && self.via_remembered && self.via_mode == route::WidthMode::User {
            return via_starting_size_in(pcb, net, kind, &areas);
        }
        mode_size(pcb, net, kind, &areas, self.via_mode, self.via_size)
            .unwrap_or_else(|| via_starting_size_in(pcb, net, kind, &areas))
    }

    /// The Layer the route in flight is on: the Track's, or the pair's.
    pub(in crate::pcb) fn routing_layer(&self) -> Option<Uuid> {
        match (&self.route, &self.pair) {
            (Some(route), _) => Some(route.leg.layer),
            (None, Some(_)) => self.pair_layer(),
            (None, None) => self.bundle_layer(),
        }
    }

    /// The first Net of the route in flight: the Track's, the pair's positive Net or a
    /// Bundle's first ([`Router::routing_nets`] has every one).
    pub(super) fn routing_net(&self) -> Option<Option<Uuid>> {
        match (&self.route, &self.pair) {
            (Some(route), _) => Some(route.net),
            (None, Some(_)) => self.pair_nets().map(|n| Some(n[0])),
            (None, None) => self
                .bundle_nets()
                .and_then(|n| n.first().copied().map(Some)),
        }
    }

    /// Every Net the Tool in use routes: one for the Track Tool, both of a pair, each of a
    /// Bundle. The Vias of a Layer change are of one type, which all of them may use.
    fn routing_nets(&self) -> Option<Vec<Option<Uuid>>> {
        if let Some(route) = &self.route {
            return Some(vec![route.net]);
        }
        let nets = match self.pair_nets() {
            Some(nets) => nets.to_vec(),
            None => self.bundle_nets()?,
        };
        (!nets.is_empty()).then(|| nets.into_iter().map(Some).collect())
    }

    fn previous_layer(&self, shell: &Shell) -> Option<Uuid> {
        let pcb = shell.engine().project()?.pcb()?;
        let from = self.routing_layer()?;
        shell
            .board_view()
            .layers
            .previous
            .filter(|&l| l != from && pcb.copper_number(l).is_some())
            .or_else(|| {
                let outer = pcb.stackup().through_type().span();
                Some(if from == outer.to {
                    outer.from
                } else {
                    outer.to
                })
            })
    }

    fn candidates_for(&mut self, shell: &Shell, to: Uuid) -> Option<(&PairCandidates, usize)> {
        let pcb = shell.engine().project()?.pcb()?;
        let from = self.routing_layer()?;
        let nets = self.routing_nets()?;
        let mut positions = [pcb.copper_number(from)?, pcb.copper_number(to)?];
        positions.sort_unstable();
        let generation = shell.design_generation();
        if self.candidates.as_ref().is_none_or(|p| {
            p.generation != generation
                || p.document != pcb.uuid
                || p.nets != nets
                || p.positions != positions
        }) {
            let choices = match nets[..] {
                [net] => ViaCandidates::between(pcb, net, from, to),
                _ => {
                    let nets: Vec<Uuid> = nets.iter().flatten().copied().collect();
                    ViaCandidates::shared(pcb, &nets, from, to)
                }
            };
            self.candidates = Some(PairCandidates {
                generation,
                document: pcb.uuid,
                nets,
                positions,
                choices,
            });
        }
        let pair = self.candidates.as_ref()?;
        let index = shell
            .board_view()
            .layers
            .via_choices
            .iter()
            .find(|c| c.positions == positions)
            .and_then(|c| pair.choices.index_of(&c.types))
            .unwrap_or(0);
        Some((pair, index))
    }

    pub(crate) fn cycle_via(&mut self, shell: &mut Shell) {
        let Some(to) = self.candidate_target(shell) else {
            return;
        };
        let Some((pair, index)) = self.candidates_for(shell, to) else {
            return;
        };
        if pair.choices.is_empty() {
            self.no_candidate(shell);
            return;
        }
        let index = (index + 1) % pair.choices.len();
        self.pick_via(
            shell,
            super::super::route_commands::PickViaParams {
                target: Some(to),
                index: Some(index),
                page: None,
            },
        );
    }

    pub(crate) fn pick_via(
        &mut self,
        shell: &mut Shell,
        params: super::super::route_commands::PickViaParams,
    ) {
        let Some(target) = params.target.or_else(|| self.candidate_target(shell)) else {
            return;
        };
        let Some((pair, selected)) = self.candidates_for(shell, target) else {
            return;
        };
        let count = pair.choices.len();
        if let Some(index) = params.index {
            let Some(types) = pair.choices.get(index) else {
                self.no_candidate(shell);
                return;
            };
            let choice = ViaPairChoice {
                positions: pair.positions,
                types,
            };
            let choices = &mut shell.board_view_mut().layers.via_choices;
            choices.retain(|c| c.positions != choice.positions);
            choices.push(choice);
            self.picked_target = Some(target);
            self.chooser = None;
        } else {
            let page = params
                .page
                .unwrap_or(selected / PAGE_SIZE)
                .min(count.saturating_sub(1) / PAGE_SIZE);
            self.chooser = Some(Chooser::Candidates {
                target,
                selected,
                page,
                count,
            });
        }
        self.recheck(shell);
    }

    pub(crate) fn candidate_label(&self, pcb: &PcbDocument, index: usize) -> Option<String> {
        let ids = self.candidates.as_ref()?.choices.get(index)?;
        Some(
            ids.into_iter()
                .filter_map(|id| {
                    pcb.stackup()
                        .via_types
                        .iter()
                        .find(|t| t.uuid == id)
                        .map(|t| crate::pcb::via_type_name(pcb, t))
                })
                .collect::<Vec<_>>()
                .join(" + "),
        )
    }

    fn no_candidate(&mut self, shell: &mut Shell) {
        let note = tr!("route-no-via");
        shell.report(note.clone());
        self.note = Some(note);
    }

    pub(super) fn members(&mut self, shell: &Shell, to: Uuid) -> Option<Vec<RouteVia>> {
        let (pair, rank) = self.candidates_for(shell, to)?;
        let ids = pair.choices.get(rank)?.clone();
        let pcb = shell.engine().project()?.pcb()?;
        let net = self.routing_net()?;
        let at = self.cursor.map(|c| c.at)?;
        ids.iter()
            .map(|id| {
                let kind = pcb.stackup().via_types.iter().find(|v| v.uuid == *id)?;
                // A pair's two Vias have one size: the larger of its two Nets'.
                let (diameter, hole) = match (self.pair_nets(), self.bundle_nets()) {
                    (Some(nets), _) if self.route.is_none() => {
                        self.pair_via_for(pcb, nets, kind, at)
                    }
                    // A Bundle's Vias have one size: the largest of its Nets'.
                    (None, Some(nets)) if self.route.is_none() => {
                        self.bundle_via_for(pcb, &nets, kind, at)
                    }
                    _ => self.via_for(pcb, net, kind, at),
                };
                Some(RouteVia {
                    span: kind.span(),
                    diameter,
                    hole,
                    unused_layers: kind.unused_layers,
                })
            })
            .collect()
    }

    pub(super) fn candidate_target(&self, shell: &Shell) -> Option<Uuid> {
        match self.chooser {
            Some(Chooser::Candidates { target, .. }) => Some(target),
            _ => self
                .hovered_layer
                .or(self.picked_target)
                .or_else(|| self.previous_layer(shell)),
        }
    }

    pub(crate) fn hover_layer(&mut self, shell: &mut Shell, layer: Option<Uuid>) {
        let target = layer.filter(|l| {
            self.routing_layer().is_some_and(|from| from != *l)
                && shell
                    .engine()
                    .project()
                    .and_then(Project::pcb)
                    .and_then(|p| p.copper_number(*l))
                    .is_some()
        });
        if self.hovered_layer != target {
            self.hovered_layer = target;
            self.recheck(shell);
        }
    }

    pub(super) fn preview_vias(
        &mut self,
        shell: &Shell,
        copper: &Copper,
        at: Point,
        target: Uuid,
    ) -> Option<ViaPreview> {
        let members = self.members(shell, target).unwrap_or_default();
        let route = self.route.as_ref()?;
        let pcb = shell.engine().project()?.pcb()?;
        // `V` is refused when no path on this Layer that keeps the rules reaches the Via.
        let mut blocked = match &self.via_path {
            Ok(path) => {
                let found = &path.obstacles;
                super::refusal(shell, &found.copper, &found.keepouts, &found.edges)
            }
            Err(why) => Some(why.clone().unwrap_or_else(|| tr!("route-via-no-path"))),
        };
        let mut names = Vec::new();
        let mut rings = std::collections::BTreeSet::new();
        let display = shell.preferences().pcb.route.clearance_display;
        let near = (display == ClearanceDisplay::Near).then_some((at, CLEARANCE_NEAR));
        // The Via goes where `V` puts it: at the end of the path it places, with the
        // pushed Tracks where they are once it is placed (every level, and what this path
        // pushes). With no such path (`V` refused) the corner path over the levels shows
        // where it would be.
        let (path, moved) = match &self.via_path {
            Ok(p) => (p.place.clone(), p.pushed.clone()),
            Err(_) => (
                route::corner_path(route.last(), at, self.corner, self.posture),
                route.overlay.moved(),
            ),
        };
        let ends = route.track_ends(&path);
        let laid = Laid::of(&moved);
        for member in &members {
            if let Some(t) = pcb.stackup().type_for_span(member.span) {
                names.push(crate::pcb::via_type_name(pcb, t));
            }
            let proposal = copper.propose_via(pcb, at, route.net, *member, &ends);
            rings.insert(member.hole);
            for (layer, land) in proposal.via_layers(pcb) {
                rings.extend(land);
                if display != ClearanceDisplay::Off {
                    Arc::make_mut(&mut self.halos).extend(copper.via_halos_over(
                        pcb,
                        layer,
                        route.net,
                        near,
                        (land, member.hole),
                        &laid,
                    ));
                }
            }
            let found = route::via_obstacles(copper, pcb, &proposal, &[], &moved);
            if !member.diameter.fits_hole(member.hole) {
                blocked = Some(tr!("route-via-invalid-size"));
            } else if let Some(hit) = found.copper.first() {
                let units = shell.board_view().units;
                blocked.get_or_insert_with(|| {
                    tr!(
                        "route-blocked",
                        actual = super::super::view::format_length(hit.actual, units),
                        required = super::super::view::format_length(hit.required, units)
                    )
                });
            } else if !found.keepouts.is_empty() {
                blocked.get_or_insert_with(|| tr!("route-keepout"));
            } else if !found.edges.is_empty() {
                blocked.get_or_insert_with(|| tr!("route-edge"));
            }
        }
        let label = if members.is_empty() {
            let note = tr!("route-no-via");
            blocked = Some(note.clone());
            note
        } else if pcb.copper_layers().nth(2).is_some() {
            names.join(" + ")
        } else {
            String::new()
        };
        // A stack `pcb.route.via_stagger` splits is set out as Staggered Vias from the
        // cursor, ahead of the segment that arrives there.
        let mode = shell.preferences().pcb.route.obstacle_mode;
        let mut leg = route.leg.points.clone();
        for p in path.iter().chain([&at]) {
            if leg.last() != Some(p) {
                leg.push(*p);
            }
        }
        let change = route::Change {
            at,
            from: route.leg.layer,
            arriving: route::arriving(&route.steps, &leg),
            net: route.net,
            members: &members,
            stagger: shell.preferences().pcb.route.via_stagger,
            ignore: &[],
            moved: &moved,
            ends: &ends,
            earlier: &route.steps,
            violates: mode.violates(),
        };
        let width = |layer| {
            route::width::changed_layer_at(pcb, route.net, layer, Some(at), route.chosen_width)
        };
        let chain = route::set_out(copper, pcb, &change, &width).unwrap_or_else(|_| {
            blocked.get_or_insert_with(|| tr!("route-via-stagger-no-room"));
            route::Chain::stack(at, members.clone())
        });
        if chain.crowds(pcb, route.net, &route.steps, true) {
            blocked.get_or_insert_with(|| tr!("route-via-own-hole"));
        }
        let mut chain_ends = ends.clone();
        chain_ends.extend(chain.join_ends());
        let beyond = (chain.centres.iter().skip(1))
            .map(|(centre, members)| {
                let mut rings = std::collections::BTreeSet::new();
                for member in members {
                    let proposal =
                        copper.propose_via(pcb, *centre, route.net, *member, &chain_ends);
                    rings.insert(member.hole);
                    rings.extend(proposal.via_layers(pcb).into_iter().filter_map(|(_, d)| d));
                }
                (*centre, rings.into_iter().collect())
            })
            .collect();
        Some(ViaPreview {
            at,
            target,
            members,
            chain,
            label,
            rings: rings.into_iter().collect(),
            beyond,
            blocked,
        })
    }

    /// Before the first segment, L picks another land of the same starting Pad or Via.
    pub(crate) fn start_layer(&mut self, shell: &mut Shell) {
        if self.pair.is_some() {
            self.pair_start_layer(shell);
            return;
        }
        if self.bundle.is_some() {
            self.bundle_start_layer(shell);
            return;
        }
        let Some(route) = self.route.as_ref().filter(|r| r.segments() == 0) else {
            return;
        };
        let Some(pcb) = shell.engine().project().and_then(Project::pcb) else {
            return;
        };
        let Some(copper) = self.copper(shell) else {
            return;
        };
        let at = route.last();
        let origin = route.leg.layer;
        let starts: Vec<_> = copper
            .items_at(origin, at)
            .into_iter()
            .filter(|i| {
                matches!(
                    i,
                    reda_engine::pcb::Item::Pad { .. }
                        | reda_engine::pcb::Item::FreePad { .. }
                        | reda_engine::pcb::Item::Via { .. }
                ) && copper.net(*i) == route.net
            })
            .collect();
        let layers: Vec<_> = pcb.copper_layers().map(|l| l.uuid).collect();
        let Some(pos) = layers.iter().position(|&l| l == origin) else {
            return;
        };
        let Some(next) = layers
            .iter()
            .cycle()
            .skip(pos + 1)
            .take(layers.len() - 1)
            .find(|&&l| copper.items_at(l, at).iter().any(|i| starts.contains(i)))
            .copied()
        else {
            return;
        };
        let route = self.route.as_mut().expect("a route");
        route.leg.layer = next;
        route.leg.width =
            route::width::changed_layer_at(pcb, route.net, next, Some(at), route.chosen_width);
        activate(shell, next);
        self.depend_on(shell, at);
        self.recheck(shell);
    }

    pub fn add_via(&mut self, shell: &mut Shell) {
        if let Some(to) = self.previous_layer(shell) {
            self.jump(shell, to, true);
        }
    }

    pub(crate) fn via_stay(&mut self, shell: &mut Shell) {
        if let Some(to) = self.candidate_target(shell) {
            self.jump(shell, to, false);
        }
    }

    /// The Vias the next Layer change places at each centre: the Track's candidate at the
    /// cursor, or the change `V` makes for a pair or a Bundle, which propose none.
    pub(super) fn next_vias(&mut self, shell: &Shell) -> Option<Vec<RouteVia>> {
        match &self.via_candidate {
            Some(candidate) => Some(candidate.members.clone()),
            None if self.pair.is_some() || self.bundle_routing() => {
                let to = self.candidate_target(shell)?;
                Some(self.members(shell, to).unwrap_or_default())
            }
            None => None,
        }
    }

    pub(super) fn cycle_via_size(&mut self, shell: &Shell) {
        use route::WidthMode::*;
        let Some(pcb) = shell.engine().project().and_then(Project::pcb) else {
            return;
        };
        let Some(members) = self.next_vias(shell) else {
            return;
        };
        let net = self.routing_net().flatten();
        let areas = self
            .cursor
            .map(|c| route::areas::via_areas(pcb).at(c.at))
            .unwrap_or_default();
        let modes = [Min, Preferred, Max, User];
        let at = modes
            .iter()
            .position(|m| *m == self.via_mode)
            .expect("a mode");
        if let Some(next) = (1..=4).map(|i| modes[(i + at) % 4]).find(|&m| {
            members
                .iter()
                .filter_map(|v| pcb.stackup().type_for_span(v.span))
                .any(|kind| mode_size(pcb, net, kind, &areas, m, self.via_size).is_some())
        }) {
            self.via_mode = next;
            if let Some(route) = self.route.as_mut() {
                route.via_sizes.push((route.steps.len(), false));
            }
        }
    }

    pub fn via_end(&mut self, shell: &mut Shell) {
        if let Some(to) = self.candidate_target(shell)
            && self.jump(shell, to, false)
        {
            self.finish(shell);
        }
    }

    pub(crate) fn jump(&mut self, shell: &mut Shell, to: Uuid, switch: bool) -> bool {
        if self.pair.is_some() {
            return self.pair_jump(shell, to, switch);
        }
        if self.bundle_routing() {
            return self.bundle_jump(shell, to, switch);
        }
        self.notice_cancel(shell);
        let (Some(route), Some(Snapped { at, .. })) = (&self.route, self.cursor) else {
            return false;
        };
        let from = route.leg.layer;
        let net = route.net;
        if from == to
            || shell
                .engine()
                .project()
                .and_then(Project::pcb)
                .and_then(|p| p.copper_number(to))
                .is_none()
        {
            return false;
        }
        self.check_to(shell, at, Some(to));
        let Some(candidate) = self.via_candidate.as_ref() else {
            return false;
        };
        let invalid = candidate.members.is_empty()
            || candidate
                .members
                .iter()
                .any(|v| !v.diameter.fits_hole(v.hole));
        // With no path on this Layer that keeps the rules to the Via, `V` places nothing
        // in any mode: it never lays copper the preview didn't check.
        let path = self.via_path.as_ref().ok().cloned();
        if let Some(why) = &candidate.blocked
            && (invalid
                || path.is_none()
                || shell.preferences().pcb.route.obstacle_mode.without_path()
                    == route::ObstacleMode::Stop)
        {
            shell.report(why.clone());
            self.note = Some(why.clone());
            return false;
        }
        let chain = candidate.chain.clone();
        let pcb = shell
            .engine()
            .project()
            .and_then(Project::pcb)
            .expect("routing a board");
        let path = path.expect("a refused V returned");
        let route = self.route.as_mut().expect("routing");
        route.mark();
        // `V` places what the preview checked: the path to the cursor on this Layer, and
        // what it pushes becomes a level, as with a click (Backspace takes both back).
        route::place(&mut route.steps, &mut route.leg, &path);
        route.freeze(&path.pushed);
        // The route goes on from the Vias' last centre on the new Layer; with `2` or `E`
        // from the click on this one.
        let (layer, start) = if switch {
            (to, chain.end())
        } else {
            (from, chain.start())
        };
        let next = Leg {
            layer,
            width: route::width::changed_layer_at(pcb, net, layer, Some(start), route.chosen_width),
            points: vec![start],
            arcs: Vec::new(),
        };
        let done = std::mem::replace(&mut route.leg, next);
        route.steps.push(Step::Leg(done));
        route.steps.extend(chain.steps());
        if switch {
            self.picked_target = None;
            activate(shell, to);
        }
        self.chooser = None;
        self.hovered_layer = None;
        self.depend_on(shell, start);
        self.check(shell, at);
        true
    }
}

fn mode_size(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    kind: &reda_engine::model::ViaType,
    areas: &[Uuid],
    mode: route::WidthMode,
    user: Option<ViaSize>,
) -> Option<(reda_engine::model::ViaDiameter, Nm)> {
    use route::WidthMode::*;
    if mode == Preferred {
        return Some(via_starting_size_in(pcb, net, kind, areas));
    }
    let (diameters, holes) = via_ranges_in(pcb, net, kind, areas);
    let (pad, hole) = match mode {
        Min => (diameters.min, holes.min),
        Max => (diameters.max, holes.max),
        User => {
            let size = user?;
            (Some(size.diameter), Some(size.hole))
        }
        Preferred => unreachable!(),
    };
    if pad.is_none() && hole.is_none() {
        return None;
    }
    Some((
        pad.map_or_else(
            || via_starting_size_in(pcb, net, kind, areas).0,
            |size| diameters.clip(size).into(),
        ),
        holes.clip(hole.unwrap_or(holes.preferred)),
    ))
}
