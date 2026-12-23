//! Refreshing the board after an edit of its copper by what the edit changed, not by
//! the board. An edit that changed only Tracks and Vias, worked out from the undo
//! history ([`CopperEdit`]), patches the board's Scene ([`Shell::patched_board_scene`]):
//! only those objects, the Ratsnest of their Nets and the lands they keep or omit on
//! Vias and Free Pads are drawn again, and the canvas writes only their instances. Any
//! other edit, a Zone's fill state changing, or a view change builds the Scene afresh.
//!
//! A patched object is drawn after what was already on its Layer, so until the Scene is
//! next built afresh a new Track lies over the Pads it ends on rather than under them:
//! the same colour, so it shows only where a kind is drawn transparent.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use reda_engine::model::{Object, Project, Scope, Uuid};
use reda_engine::render::{BoardStyle, ScenePart, ScenePatch, ZoneFillState};

use super::Shell;
use crate::canvas::{PatchFrom, SceneHandle};
use crate::view_state::LayerView;

/// What one edit changed on a board, when it changed only Tracks and Vias.
#[derive(Debug, Default)]
pub(super) struct CopperEdit {
    /// The Tracks created, changed or deleted.
    pub tracks: BTreeSet<Uuid>,
    /// The Vias created, changed or deleted.
    pub vias: BTreeSet<Uuid>,
    /// Their Nets, before and after.
    pub nets: BTreeSet<Uuid>,
    /// The same, with `None` when any is on no Net: the copper whose lands can change.
    pub keys: BTreeSet<Option<Uuid>>,
}

/// What a board's Scene was built from, to tell whether the next edit can patch it.
#[derive(Clone, Debug)]
pub(super) struct SceneBase {
    /// The Scene's generation.
    pub generation: u64,
    /// Every undo stack's state when it was built.
    pub states: Vec<(Scope, u64)>,
    /// How it was drawn: the view's style, Layers and inactive Layer mode.
    pub style: BoardStyle,
    pub layers: LayerView,
    pub inactive: reda_engine::preferences::InactiveLayerMode,
    /// The stored Zone fills it drew ([`fills_key`]) and the fonts it laid text in.
    pub fills: Vec<(Uuid, String)>,
    pub fonts: usize,
    /// The lands it left out, by the Net of their copper, and the Zones' fill states it
    /// drew.
    pub omitted: BTreeMap<Option<Uuid>, BTreeSet<Land>>,
    pub zones: BTreeMap<Uuid, ZoneFillState>,
}

/// What a board's drawing depends on in its stored Zone fills: each fill's input hash
/// and the Teardrops (their Tracks). Cheap to compare, where the fills are large.
fn fills_key(project: &Project, pcb: Uuid) -> Vec<(Uuid, String)> {
    let Some(fills) = project.zone_fills(pcb) else {
        return Vec::new();
    };
    (fills.zones.iter())
        .map(|(zone, fill)| (*zone, fill.inputs.clone()))
        .chain((fills.teardrops.iter()).map(|t| {
            (
                t.location.track,
                format!("{} {}", t.location.target, t.inputs),
            )
        }))
        .collect()
}

/// A land a board omits: (owner, its Pad if a Footprint's, Layer).
pub(super) type Land = (Uuid, Option<Uuid>, Uuid);

/// `lands` by the Net of the copper each is on: the Via, Free Pad or Footprint Pad.
pub(super) fn lands_by_net(
    pcb: &reda_engine::model::PcbDocument,
    lands: BTreeSet<Land>,
) -> BTreeMap<Option<Uuid>, BTreeSet<Land>> {
    let mut by_net: BTreeMap<Option<Uuid>, BTreeSet<Land>> = BTreeMap::new();
    for land in lands {
        let (owner, pad, _) = land;
        let net = match (pcb.via(owner), pcb.free_pad(owner), pcb.footprint(owner)) {
            (Some(via), _, _) => via.net,
            (_, Some(free), _) => free.net,
            (_, _, Some(instance)) => (instance.pads.iter())
                .find(|p| Some(p.pad) == pad)
                .and_then(|p| p.net),
            _ => None,
        };
        by_net.entry(net).or_default().insert(land);
    }
    by_net
}

/// `states` as a lookup, a scope with no stack at state 0.
fn state_of(states: &[(Scope, u64)], scope: Scope) -> u64 {
    (states.iter())
        .find(|(s, _)| *s == scope)
        .map_or(0, |(_, state)| *state)
}

impl Shell {
    /// The edit that took the design from undo states `from` to now, when it was one
    /// step of PCB Document `pcb`'s stack (an edit, undo or redo) that changed only
    /// Tracks and Vias, and every other stack is where it was.
    pub(super) fn copper_edit_since(&self, from: &[(Scope, u64)], pcb: Uuid) -> Option<CopperEdit> {
        let project = self.engine.project()?;
        let board = project.pcb_document(pcb)?;
        let history = self.engine.history();
        let now = history.states();
        let scope = Scope::Document(pcb);
        let scopes: BTreeSet<Scope> = (now.iter().chain(from)).map(|(s, _)| *s).collect();
        if scopes
            .iter()
            .any(|s| *s != scope && state_of(&now, *s) != state_of(from, *s))
        {
            return None;
        }
        let step = history.step_since(scope, state_of(from, scope))?;
        let mut edit = CopperEdit::default();
        for (uuid, change) in step.changes.iter() {
            if change.scope != scope || change.moved_from().is_some() {
                return None;
            }
            for object in change.before.iter().chain(&change.after) {
                match object {
                    Object::Track(t) => {
                        edit.tracks.insert(*uuid);
                        edit.nets.extend(t.object.net);
                        edit.keys.insert(t.object.net);
                    }
                    Object::Via(v) => {
                        edit.vias.insert(*uuid);
                        edit.nets.extend(v.object.net);
                        edit.keys.insert(v.object.net);
                    }
                    _ => return None,
                }
            }
        }
        // A Tuning Pattern draws its Tracks as itself: a change to one of them redraws
        // the pattern, which a patch does not.
        if (board.tuning_patterns()).any(|p| p.all_segments().any(|s| edit.tracks.contains(s))) {
            return None;
        }
        Some(edit)
    }

    /// What `document`'s Scene is drawn from now, as a [`SceneBase`] of `generation`,
    /// with the omitted lands and Zone states it drew.
    pub(super) fn scene_base(
        &self,
        document: Uuid,
        generation: u64,
        omitted: BTreeMap<Option<Uuid>, BTreeSet<Land>>,
        zones: BTreeMap<Uuid, ZoneFillState>,
    ) -> Option<SceneBase> {
        let project = self.engine.project()?;
        let prefs = self.preferences.values();
        Some(SceneBase {
            generation,
            states: self.engine.history().states(),
            style: self.board_view().style(prefs),
            layers: self.board_view().layers.clone(),
            inactive: prefs.display.inactive_layer_mode,
            fills: fills_key(project, document),
            fonts: self.engine.fonts().families().count(),
            omitted,
            zones,
        })
    }

    /// `old`, the Scene PCB Document `document`'s tabs show, patched with what the last
    /// edit changed, when that edit changed only Tracks and Vias and nothing else the
    /// Scene is drawn from moved since it was built; `None` to build it afresh. `zones`
    /// are the Zones' fill states now, when the board has Zones.
    pub(super) fn patched_board_scene(
        &mut self,
        document: Uuid,
        old: SceneHandle,
        zones: Option<&BTreeMap<Uuid, ZoneFillState>>,
    ) -> Result<SceneHandle, SceneHandle> {
        // Taken: a Scene built afresh records its own.
        let Some(mut base) = self.scene_bases.remove(&document) else {
            return Err(old);
        };
        let Some(now) =
            self.scene_base(document, base.generation, BTreeMap::new(), BTreeMap::new())
        else {
            return Err(old);
        };
        if base.generation != old.generation
            || old.layers.is_none()
            || now.style != base.style
            || now.layers != base.layers
            || now.inactive != base.inactive
            || now.fills != base.fills
            || now.fonts != base.fonts
        {
            return Err(old);
        }
        let Some(edit) = self.copper_edit_since(&base.states, document) else {
            return Err(old);
        };
        let project = self.engine.project().expect("checked above");
        let pcb = project.pcb_document(document).expect("checked above");
        let fonts = self.engine.fonts();
        let mut part = ScenePart {
            tracks: edit.tracks,
            vias: edit.vias,
            nets: edit.nets,
            ..ScenePart::default()
        };
        // Lands an edit keeps or omits are drawn again with their owner; a Footprint's
        // would redraw the Footprint, which a patch does not.
        // Only the copper on the edit's Nets can keep or lose a land: a land is kept for
        // what reaches it on its own Net. Those Nets' lands, before and now.
        let mut now_on = reda_engine::board_omitted_lands(project, fonts, &edit.keys);
        let mut changed = BTreeSet::new();
        for key in &edit.keys {
            let was = base.omitted.remove(key).unwrap_or_default();
            let now = now_on.remove(key).unwrap_or_default();
            changed.extend(was.symmetric_difference(&now).map(|(owner, _, _)| *owner));
            if !now.is_empty() {
                base.omitted.insert(*key, now);
            }
        }
        for owner in &changed {
            if let Some(via) = pcb.via(*owner) {
                part.vias.insert(*owner);
                part.nets.extend(via.net);
            } else if pcb.free_pad(*owner).is_some() {
                part.free_pads.insert(*owner);
            } else if !part.tracks.contains(owner) && !part.vias.contains(owner) {
                return Err(old);
            }
        }
        // A Zone gone stale, or fresh again, is drawn again under the copper on its Layer,
        // where a patch would lay it over that copper: the Scene is built afresh. Routing
        // on a filled Zone's Layer does this once; the Zone stays stale after.
        let zones = zones.cloned().unwrap_or_default();
        if zones != base.zones {
            return Err(old);
        }
        let style = &base.style;
        let Ok(mut drawn) =
            reda_engine::board_scene_part(project, document, fonts, style, &part, &zones)
        else {
            return Err(old);
        };
        let board = self.board_view();
        board.filter_scene(project, &mut drawn);
        let layers = old.layers.clone().expect("checked above");
        crate::pcb::view::filter_drills(pcb, &mut drawn, &layers);
        let patch = ScenePatch {
            removed: part.objects(),
            items: drawn.items,
        };
        let SceneHandle {
            generation: from,
            mut scene,
            layers,
            guides,
            local_grids,
            patch: _,
        } = old;
        Arc::make_mut(&mut scene).patch(&patch);
        self.generation += 1;
        let generation = self.generation;
        self.scene_bases.insert(
            document,
            SceneBase {
                generation,
                states: now.states,
                zones,
                ..base
            },
        );
        Ok(SceneHandle {
            generation,
            scene,
            layers,
            guides,
            local_grids,
            patch: Some(Arc::new(PatchFrom { from, patch })),
        })
    }
}
