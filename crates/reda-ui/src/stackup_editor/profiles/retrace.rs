//! Retrace on a profile's card: offered when a
//! solve has moved a figure that placed copper uses, with the Nets and pairs it is about.
//! Nothing changes copper unasked: the button in the list runs both retrace Commands as one
//! `batch`.

use std::collections::BTreeMap;

use egui::{Rect, Role, Ui, WidgetInfo, pos2, vec2};
use reda_engine::model::{ImpedanceProfile, PcbDocument, Project, Uuid};
use reda_engine::pcb::Copper;
use reda_engine::pcb::route::retrace::{self, Moved};
use serde_json::{Value, json};

use super::super::fields::Edits;
use crate::shell::Shell;
use crate::theme::TokensExt as _;
use crate::widgets::Tooltip as _;
use crate::{tr, widgets};

/// The most Nets and pairs the list names.
const LISTED: usize = 12;

/// Per profile of `pcb`, the placed copper that is not at its figures, where there is some.
pub(in crate::stackup_editor) fn moved(
    shell: &Shell,
    project: &Project,
    pcb: &PcbDocument,
) -> BTreeMap<Uuid, Moved> {
    let profiles = &pcb.stackup().impedance_profiles;
    if profiles.is_empty() {
        return BTreeMap::new();
    }
    let Some(copper) = Copper::of_with_fonts(project, shell.engine().fonts()) else {
        return BTreeMap::new();
    };
    (profiles.iter())
        .map(|p| (p.uuid, retrace::moved(&copper, pcb, p)))
        .filter(|(_, moved)| !moved.is_empty())
        .collect()
}

/// The Commands that retrace `moved`: the pairs first, then every Net, the pairs' too, whose
/// uncoupled Tracks are Nets' own.
fn commands(pcb: &PcbDocument, moved: &Moved) -> Value {
    let halves = (moved.pairs.iter())
        .filter_map(|p| pcb.diff_pair(*p))
        .flat_map(|p| [p.positive, p.negative]);
    let nets: Vec<Uuid> = moved.nets.iter().copied().chain(halves).collect();
    let mut commands = Vec::new();
    if !moved.pairs.is_empty() {
        commands.push(json!({"id": "pcb.diff_pair.retrace", "params": {"pairs": moved.pairs}}));
    }
    commands.push(json!({"id": "pcb.track.retrace", "params": {"nets": nets}}));
    json!({ "commands": commands })
}

/// The button on the card at `card` and the list it opens.
pub(super) fn offer(
    ui: &mut Ui,
    card: Rect,
    pcb: &PcbDocument,
    profile: &ImpedanceProfile,
    moved: &Moved,
    edits: &mut Edits,
) {
    let t = ui.tokens();
    let side = t.size.of(20.0);
    let inset = t.size.of(2.0);
    let at = Rect::from_min_size(
        pos2(card.right() - side - inset, card.bottom() - side - inset),
        vec2(side, side),
    );
    let name = profile.name.as_str();
    let button = ui.put(at, widgets::icon_button("track").side(side));
    let label = tr!("stackup-profile-retrace", name = name);
    button.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
    let button = button.tooltip(tr!("stackup-profile-retrace-tooltip"));
    widgets::menu(&button).stay_open().show(|ui| {
        ui.label(tr!("stackup-profile-retrace-intro", name = name));
        let nets = (moved.nets.iter())
            .filter_map(|n| pcb.net(*n))
            .map(|n| tr!("stackup-profile-retrace-net", name = n.name.as_str()));
        let pairs = (moved.pairs.iter())
            .filter_map(|p| pcb.diff_pair(*p))
            .map(|p| tr!("stackup-profile-retrace-pair", name = p.name.as_str()));
        let lines: Vec<String> = pairs.chain(nets).collect();
        for line in lines.iter().take(LISTED) {
            ui.label(t.ty.small.rich(line.as_str()));
        }
        if lines.len() > LISTED {
            let more = tr!("stackup-profile-retrace-more", count = lines.len() - LISTED);
            ui.label(t.ty.small.rich(more).color(t.color.text.muted));
        }
        ui.add_space(t.space.gap);
        let run = ui.add(widgets::button(tr!("stackup-profile-retrace-run")).primary());
        if run.clicked() {
            edits.commands.push((None, "batch", commands(pcb, moved)));
            ui.close();
        }
    });
}
