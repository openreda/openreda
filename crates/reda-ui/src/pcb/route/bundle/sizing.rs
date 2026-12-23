//! The Multi-Track Tool's spacing and widths,
//! from [`bundle::sizing`] in `reda-pcb`.
//!
//! - **Spacing.** `pcb.route.bundle_spacing` holds the mode and the last `user` value.
//!   `B` and `Shift+B` step the spacing a grid step closer or wider and switch to `user`;
//!   `Mod+B` returns to `rule`. A `user` gap whose Nets need more clearance is raised, with
//!   a note. Free parallel Track ends pick up their spacing for this route only; a
//!   change to the Preference drops it.
//! - **Widths.** Each Track takes what its start picked up, else its Net's remembered
//!   width, else `pcb.route.width_mode`'s value for its Net. `3` steps that mode for every
//!   Track and writes it; a width typed for the Bundle (`pcb.route.width`) is `user`,
//!   clipped per Net and never written to the Nets. `L` before the first click moves the
//!   Bundle to the next Layer every start reaches, where the widths are resolved again.
//! - **Again on every check.** [`Router::bundle_resize`] resolves both from the
//!   Preferences on each check; where they changed (a key, a button, Properties, the
//!   Settings window, an agent) the Bundle in flight is laid again through its clicks,
//!   so it commits at one spacing and one width per Track.
//! - [`Router::bundle_readout`] gives the Routing Bar and Properties their figures from
//!   the route in flight: no board copy, no measuring.

use reda_engine::model::geom::Nm;
use reda_engine::model::{PcbDocument, Uuid};
use reda_engine::pcb::route::WidthMode;
use reda_engine::pcb::route::bundle::sizing::{self, Gap, SpacingMode};
use reda_engine::pcb::route::bundle::{
    self, BundleRoute, BundleSettings, BundleSizing, BundleStart,
};
use reda_engine::pcb::rules::place::Place;
use serde_json::json;

use super::super::{Router, board};
use crate::shell::Shell;
use crate::snap::Snapped;
use crate::tr;

/// What the Bundle starts from, its Layer, the Rule Areas it runs in and its order.
type Parts = (Vec<BundleStart>, Uuid, Vec<Uuid>, Vec<usize>);

/// The Bundle's figures, as the Routing Bar and Properties show them.
#[derive(Clone, Debug, PartialEq)]
pub struct BundleReadout {
    pub layer: Uuid,
    /// One per Track, in the order of the starts.
    pub nets: Vec<Uuid>,
    /// Each Track's width, by start.
    pub widths: Vec<Nm>,
    /// The Tracks left to right across the run, once known.
    pub order: Vec<usize>,
    /// The spacing as one figure: the `user` or picked value, else the rule's least gap.
    pub spacing: Nm,
    /// `pcb.route.bundle_spacing.mode`.
    pub spacing_mode: SpacingMode,
    /// The spacing was picked up from the starts.
    pub picked: bool,
    /// The gaps a one-value spacing was raised at.
    pub raised: Vec<Gap>,
    /// `pcb.route.width_mode`, which `3` steps for every Track.
    pub width_mode: WidthMode,
    /// The size of the Bundle's Vias: the largest starting through-Via size of its Nets.
    pub via: Option<(Nm, Nm)>,
}

/// The grid step `B` and `Shift+B` move the spacing by where no grid is set.
pub(in crate::pcb) const GRIDLESS_STEP: Nm = Nm(10_000);

/// "Gap D1 to D2 raised to 0.35 mm: its Nets need more clearance", for the first of
/// `gaps`, with how many more there are.
pub(super) fn raised_note(
    shell: &Shell,
    pcb: &PcbDocument,
    starts: &[BundleStart],
    gaps: &[Gap],
) -> Option<String> {
    let first = gaps.first()?;
    let name = |t: usize| {
        pcb.net(starts[t].net)
            .map(|n| n.name.clone())
            .unwrap_or_default()
    };
    let gap = crate::pcb::view::format_length(first.gap, shell.board_view().units);
    Some(tr!(
        "bundle-gap-raised",
        left = name(first.left),
        right = name(first.right),
        gap = gap,
        more = gaps.len() as i64 - 1
    ))
}

/// `pcb.route.bundle_spacing` in `user` at `spacing`: the value first, so the mode never
/// takes an old one.
fn set_spacing(shell: &mut Shell, spacing: Nm) {
    let mut set = |key: &str, value| {
        let _ = shell.run_reporting(
            "app.preferences.set",
            json!({ "key": format!("pcb.route.bundle_spacing.{key}"), "value": value }),
        );
    };
    set("value", json!(format!("{}nm", spacing.0)));
    set("mode", json!(SpacingMode::User));
}

impl Router {
    /// What the Bundle's spacing and widths follow now: the Preferences, what its starts
    /// picked up and what was chosen during the route. `None` with no Bundle.
    pub fn bundle_sizing(&self, shell: &Shell) -> Option<BundleSizing> {
        let run = self.bundle.as_ref()?;
        let prefs = &shell.preferences().pcb.route;
        let picked = run
            .picked_spacing
            .filter(|_| prefs.bundle_spacing == run.spacing_seen);
        let user_width = self
            .bundle_user_width
            .or(self.user_width.filter(|_| !prefs.remember_per_net));
        Some(BundleSizing {
            spacing: picked.or(prefs.bundle_spacing.user()),
            width_mode: prefs.width_mode,
            user_width,
            remember: prefs.remember_per_net,
            pickup: prefs.pickup_width,
            mode_chosen: run.mode_chosen || prefs.width_mode != run.width_mode_seen,
        })
    }

    /// Lays the Bundle in flight again where its spacing or widths changed: from its
    /// starts at the new values, through the same clicks. A click it no longer reaches is
    /// dropped with those after it.
    pub(super) fn bundle_resize(&mut self, shell: &Shell) {
        let Some(sizing) = self.bundle_sizing(shell) else {
            return;
        };
        let settings = BundleSettings {
            auto_terminate: false,
            ..self.bundle_settings(shell)
        };
        let (Some((project, _)), Some(copper)) = (board(shell), self.copper(shell)) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let Some(run) = self.bundle.as_mut() else {
            return;
        };
        let Some(route) = run.route.as_ref() else {
            return;
        };
        let widths = sizing::paired_widths(
            pcb,
            &route.starts,
            &route.pairs,
            (route.layer, &route.areas),
            &sizing,
        );
        if widths == route.widths && sizing.spacing == route.spacing {
            return;
        }
        // Before the first click the starts left out are back.
        let starts = run
            .marks
            .first()
            .map_or_else(|| route.starts.clone(), |m| m.0.starts.clone());
        let mut fresh = BundleRoute::sized(pcb, route.layer, starts, &sizing);
        let clicks: Vec<_> = run.marks.iter().map(|m| (m.1, m.2.clone())).collect();
        let mut marks = Vec::with_capacity(clicks.len());
        for (at, change) in clicks {
            if let Some(change) = change {
                let proposed = bundle::propose_change(&copper, pcb, &fresh, at, &change, &settings);
                if proposed.vias.is_none() || !proposed.places() {
                    break;
                }
                marks.push((fresh.clone(), at, Some(change)));
                bundle::place_change(pcb, &mut fresh, &proposed);
                continue;
            }
            let proposed = bundle::propose(&copper, pcb, &fresh, at, None, &settings);
            if !proposed.places() {
                break;
            }
            marks.push((fresh.clone(), at, None));
            bundle::place_on(&copper, pcb, &mut fresh, proposed, (at, None), &settings);
        }
        run.route = Some(fresh);
        run.marks = marks;
    }

    /// The starts, Layer, Rule Areas and order the Bundle has: the route's once it began.
    fn bundle_parts(&self, pcb: &PcbDocument) -> Option<Parts> {
        let run = self.bundle.as_ref()?;
        Some(match &run.route {
            Some(r) => {
                let order = if r.placed() {
                    r.order.clone()
                } else {
                    self.bundle_proposed
                        .as_ref()
                        .map(|p| p.order.clone())
                        .unwrap_or_default()
                };
                (r.starts.clone(), r.layer, r.areas.clone(), order)
            }
            None => {
                let areas = bundle::start_areas(pcb, &run.starts);
                (run.starts.clone(), run.layer, areas, Vec::new())
            }
        })
    }

    /// The Bundle's figures for the Routing Bar and Properties.
    pub fn bundle_readout(&self, shell: &Shell) -> Option<BundleReadout> {
        let pcb = shell.engine().project()?.pcb()?;
        let (starts, layer, areas, order) = self.bundle_parts(pcb)?;
        let place = Place {
            layer,
            areas: &areas,
        };
        let s = self.bundle_sizing(shell)?;
        let prefs = &shell.preferences().pcb.route;
        let run = self.bundle.as_ref()?;
        let widths = match &run.route {
            Some(r) => r.widths.clone(),
            None => sizing::widths_in(pcb, &starts, (layer, &areas), &s),
        };
        let raised = s
            .spacing
            .map(|v| sizing::raised(pcb, &starts, &order, place, v))
            .unwrap_or_default();
        let kind = pcb.stackup().through_type();
        let via_areas = (self.cursor)
            .map(|c| reda_engine::pcb::route::areas::via_areas(pcb).at(c.at))
            .unwrap_or_default();
        let size =
            |net| reda_engine::pcb::rules::via_starting_size_in(pcb, Some(net), kind, &via_areas);
        let via = starts
            .iter()
            .map(|st| size(st.net))
            .map(|(diameter, hole)| (diameter.start, hole))
            .max();
        Some(BundleReadout {
            layer,
            nets: starts.iter().map(|st| st.net).collect(),
            widths,
            spacing: sizing::spacing_figure(pcb, &starts, &order, place, s.spacing),
            spacing_mode: prefs.bundle_spacing.mode,
            picked: run.picked_spacing.is_some() && s.spacing == run.picked_spacing,
            raised,
            width_mode: prefs.width_mode,
            order,
            via,
        })
    }

    /// The width modes `3` and Properties offer the Bundle: those that give any Track a
    /// value of its own.
    pub fn bundle_width_modes(&self, shell: &Shell) -> Vec<WidthMode> {
        let pcb = shell.engine().project().and_then(|p| p.pcb());
        let parts = pcb.and_then(|pcb| self.bundle_parts(pcb));
        let (Some((starts, layer, areas, _)), Some(pcb), Some(s)) =
            (parts, pcb, self.bundle_sizing(shell))
        else {
            return vec![WidthMode::Min, WidthMode::Preferred, WidthMode::Max];
        };
        let place = Place {
            layer,
            areas: &areas,
        };
        [
            WidthMode::Min,
            WidthMode::Preferred,
            WidthMode::Max,
            WidthMode::User,
        ]
        .into_iter()
        .filter(|&m| m == WidthMode::Preferred || sizing::mode_offered(pcb, &starts, place, m, &s))
        .collect()
    }

    /// `B` (`step` −1) and `Shift+B` (+1): the spacing a grid step closer or wider, never
    /// under the rule's least gap, and the mode `user`. The pickup is dropped.
    pub(in crate::pcb::route) fn bundle_step_spacing(&mut self, shell: &mut Shell, step: i64) {
        let Some(readout) = self.bundle_readout(shell) else {
            return;
        };
        let Some(pcb) = shell.engine().project().and_then(|p| p.pcb()) else {
            return;
        };
        let Some((starts, layer, areas, order)) = self.bundle_parts(pcb) else {
            return;
        };
        let place = Place {
            layer,
            areas: &areas,
        };
        let floor = if starts.len() > 1 {
            sizing::spacing_figure(pcb, &starts, &order, place, None)
        } else {
            Nm::ZERO
        };
        let grid = shell.grid(pcb.uuid).x;
        let grid = if grid > Nm::ZERO { grid } else { GRIDLESS_STEP };
        let next = Nm(readout.spacing.0 + step * grid.0).max(floor).max(Nm(1));
        if let Some(run) = self.bundle.as_mut() {
            run.picked_spacing = None;
        }
        set_spacing(shell, next);
    }

    /// A typed spacing (`pcb.route.spacing`): `user` at that value; the pickup is dropped.
    pub(in crate::pcb::route) fn bundle_type_spacing(&mut self, shell: &mut Shell, spacing: Nm) {
        if let Some(run) = self.bundle.as_mut() {
            run.picked_spacing = None;
        }
        set_spacing(shell, spacing);
    }

    /// `Mod+B`: the spacing from the rule again; the pickup is dropped.
    pub(in crate::pcb::route) fn bundle_spacing_rule(&mut self, shell: &mut Shell) {
        if let Some(run) = self.bundle.as_mut() {
            run.picked_spacing = None;
        }
        let _ = shell.run_reporting(
            "app.preferences.set",
            json!({ "key": "pcb.route.bundle_spacing.mode", "value": SpacingMode::Rule }),
        );
    }

    /// `3`: the next width mode for every Track, skipping one no Track has a value for,
    /// written to `pcb.route.width_mode`. Pickups and the Nets' memory no longer lead.
    pub(in crate::pcb::route) fn bundle_next_width_mode(&mut self, shell: &mut Shell) {
        let current = shell.preferences().pcb.route.width_mode;
        let offered = self.bundle_width_modes(shell);
        const ORDER: [WidthMode; 4] = [
            WidthMode::Min,
            WidthMode::Preferred,
            WidthMode::Max,
            WidthMode::User,
        ];
        let at = ORDER.iter().position(|m| *m == current).unwrap_or(1);
        let next = (1..=ORDER.len())
            .map(|i| ORDER[(at + i) % ORDER.len()])
            .find(|m| offered.contains(m))
            .unwrap_or(WidthMode::Preferred);
        if let Some(run) = self.bundle.as_mut() {
            run.mode_chosen = true;
        }
        let _ = shell.run_reporting(
            "app.preferences.set",
            json!({ "key": "pcb.route.width_mode", "value": next }),
        );
    }

    /// A width typed for the whole Bundle (`pcb.route.width`): every Track at it, clipped
    /// per Net with a note where one is, in `user`. It is never written to the Nets.
    pub(in crate::pcb::route) fn bundle_type_width(&mut self, shell: &mut Shell, width: Nm) {
        self.bundle_user_width = Some(width);
        if let Some(run) = self.bundle.as_mut() {
            run.mode_chosen = true;
        }
        let _ = shell.run_reporting(
            "app.preferences.set",
            json!({ "key": "pcb.route.width_mode", "value": WidthMode::User }),
        );
        let Some(pcb) = shell.engine().project().and_then(|p| p.pcb()) else {
            return;
        };
        let Some((starts, layer, areas, _)) = self.bundle_parts(pcb) else {
            return;
        };
        let clipped = starts
            .iter()
            .filter(|st| {
                let range =
                    reda_engine::pcb::rules::net_rules_in(pcb, Some(st.net), Some(layer), &areas)
                        .track_width;
                range.clip(width) != width
            })
            .count();
        if clipped > 0 {
            let units = shell.board_view().units;
            let text = tr!(
                "bundle-width-clipped",
                width = crate::pcb::view::format_length(width, units),
                count = clipped as i64
            );
            shell.report(text);
        }
    }

    /// `L` before the first click: the Bundle moves to the next copper Layer where every
    /// start has copper, and its widths are resolved there.
    pub(in crate::pcb::route) fn bundle_start_layer(&mut self, shell: &mut Shell) {
        let Some(route) = self
            .bundle
            .as_ref()
            .and_then(|b| b.route.as_ref())
            .filter(|r| !r.placed())
        else {
            return;
        };
        let (Some((project, _)), Some(copper)) = (board(shell), self.copper(shell)) else {
            return;
        };
        let pcb = project.pcb().expect("a board");
        let layers: Vec<Uuid> = pcb.copper_layers().map(|l| l.uuid).collect();
        let Some(at) = layers.iter().position(|&l| l == route.layer) else {
            return;
        };
        let on = |layer: Uuid, st: &BundleStart| {
            copper
                .items_at(layer, st.at)
                .iter()
                .any(|item| item.object() == st.object)
        };
        let Some(next) = layers
            .iter()
            .cycle()
            .skip(at + 1)
            .take(layers.len() - 1)
            .copied()
            .find(|&l| route.starts.iter().all(|st| on(l, st)))
        else {
            return;
        };
        drop(copper);
        let run = self.bundle.as_mut().expect("a Bundle");
        run.layer = next;
        if let Some(route) = run.route.as_mut() {
            route.layer = next;
        }
        self.bundle_resize(shell);
        let _ = shell.run_reporting("pcb.layer.activate", json!({ "layer": next }));
        if let Some(Snapped { at, .. }) = self.cursor {
            self.bundle_check(shell, at);
        }
    }
}
