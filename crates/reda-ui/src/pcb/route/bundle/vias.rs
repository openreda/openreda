//! The Multi-Track Tool's Layer change:
//! `V`, `+`, `-`, `*`, `2` and `E` place one Via per Track at the cursor, all of one type
//! (the one the Track Tool's keys pick, which every Net must be allowed) and one size (the
//! largest the Via size mode gives any Net), set out by `pcb.route.bundle_via_pattern` and
//! staggered by `pcb.route.via_stagger`, through [`bundle::propose_change`].

use reda_engine::model::geom::{Nm, Point};
use reda_engine::model::{PcbDocument, Uuid, ViaDiameter, ViaType};
use reda_engine::pcb::route::bundle::{self, BundleChange};
use reda_engine::pcb::route::pair::ChangeRefused;

use super::super::{Router, board};
use crate::shell::Shell;
use crate::snap::Snapped;
use crate::tr;

/// The status note for a Layer change the Bundle can't make.
fn change_refused_text(why: &ChangeRefused) -> String {
    match why {
        ChangeRefused::NotStarted => tr!("bundle-via-not-started"),
        ChangeRefused::Blocked => tr!("bundle-via-blocked"),
        ChangeRefused::Vias | ChangeRefused::OwnHole => tr!("bundle-via-breaks-rules"),
        ChangeRefused::NoRoom => tr!("route-via-stagger-no-room"),
    }
}

impl Router {
    /// The Layer the Bundle in flight runs on.
    pub(in crate::pcb::route) fn bundle_layer(&self) -> Option<Uuid> {
        Some(self.bundle.as_ref()?.route.as_ref()?.layer)
    }

    /// The Bundle's Nets, one per Track.
    pub(in crate::pcb::route) fn bundle_nets(&self) -> Option<Vec<Uuid>> {
        Some(self.bundle.as_ref()?.route.as_ref()?.nets())
    }

    /// The size every Via of `kind` a Bundle places has: the largest the Via size mode (or
    /// the size chosen with Shift+V) gives any of its Nets.
    pub(in crate::pcb::route) fn bundle_via_for(
        &self,
        pcb: &PcbDocument,
        nets: &[Uuid],
        kind: &ViaType,
        at: Point,
    ) -> (ViaDiameter, Nm) {
        nets.iter()
            .map(|&net| self.via_for(pcb, Some(net), kind, at))
            .max_by_key(|(d, h)| (d.start, *h))
            .unwrap_or_else(|| self.via_for(pcb, None, kind, at))
    }

    /// `V`, `+`, `-`, `*`, `2` and `E` with a Bundle: one Via per Track at the cursor; the
    /// run spreads into them and, with `switch`, the Bundle goes on along `to` from them in
    /// the same order. Says why and places nothing when they can't be placed.
    pub(in crate::pcb::route) fn bundle_jump(
        &mut self,
        shell: &mut Shell,
        to: Uuid,
        switch: bool,
    ) -> bool {
        self.notice_cancel(shell);
        let Some(Snapped { at, .. }) = self.cursor else {
            return false;
        };
        let Some(from) = self.bundle_layer() else {
            return false;
        };
        if from == to {
            return false;
        }
        let refuse = |router: &mut Router, shell: &mut Shell, note: String| {
            shell.report(note.clone());
            router.note = Some(note);
            false
        };
        let Some(members) = self.members(shell, to).filter(|m| !m.is_empty()) else {
            return refuse(self, shell, tr!("route-no-via"));
        };
        let (Some((project, _)), Some(copper)) = (board(shell), self.copper(shell)) else {
            return false;
        };
        let pcb = project.pcb().expect("a board");
        let prefs = &shell.preferences().pcb.route;
        let change = BundleChange {
            to_layer: to,
            members,
            pattern: prefs.bundle_via_pattern,
            stagger: prefs.via_stagger,
            stay: !switch,
        };
        let settings = self.bundle_settings(shell);
        let run = self.bundle.as_ref().expect("routing a Bundle");
        let route = run.route.as_ref().expect("routing a Bundle");
        let proposed = bundle::propose_change(&copper, pcb, route, at, &change, &settings);
        drop(copper);
        if proposed.vias.is_none() || !proposed.places() {
            let note = proposed
                .refused
                .as_ref()
                .map_or_else(|| tr!("route-no-via"), change_refused_text);
            self.hits = proposed.obstacles.copper.clone();
            self.keepouts = proposed.obstacles.keepouts.clone();
            self.bundle_proposed = Some(proposed);
            return refuse(self, shell, note);
        }
        let run = self.bundle.as_mut().expect("routing a Bundle");
        let route = run.route.as_mut().expect("routing a Bundle");
        run.marks.push((route.clone(), at, Some(change)));
        bundle::place_change(pcb, route, &proposed);
        if switch {
            super::super::vias::activate(shell, to);
        }
        self.chooser = None;
        self.hovered_layer = None;
        self.picked_target = None;
        self.bundle_check(shell, at);
        true
    }
}
