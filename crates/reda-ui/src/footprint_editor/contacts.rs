//! The contacts of a Footprint's native Models beside its canvas:
//! a row per
//! contact with the Pads it is linked to and whether it fits them. A click on a row selects
//! those Pads on the canvas, and a Pad selected there marks the rows of its contacts, so
//! either finds the other. The buttons link the chosen contacts to the selected Pads
//! (`library.footprint.body.link_contacts`), take the link away, or link by number again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use egui::{Id, Ui};
use reda_engine::commands::contacts::{ContactLink, ContactReview};
use reda_engine::model::{Body, Footprint, ModelBody, Uuid};
use serde_json::json;

use super::inspector::cmd;
use crate::element_editor::Invocation;
use crate::settings::layout;
use crate::shell::Shell;
use crate::tr;
use crate::widgets::{self, Status, Tooltip as _};

/// A Footprint and what checking a Body of it found, so that nothing is measured again until
/// the Footprint changes.
type Checked = (Footprint, Result<ContactReview, String>);

/// The contacts of every native Model on `footprint`. `selected` is the editor's selection.
pub(super) fn sections(
    ui: &mut Ui,
    id: Id,
    shell: &Shell,
    footprint: &Footprint,
    selected: &[Uuid],
    out: &mut Vec<Invocation>,
) {
    let native = footprint.bodies.iter().filter_map(|b| match b {
        Body::Model(m) if m.native.is_some() => Some(m),
        _ => None,
    });
    for body in native {
        section(ui, id, shell, footprint, body, selected, out);
    }
}

fn section(
    ui: &mut Ui,
    id: Id,
    shell: &Shell,
    footprint: &Footprint,
    body: &ModelBody,
    selected: &[Uuid],
    out: &mut Vec<Invocation>,
) {
    let id = id.with(("contacts", body.uuid));
    let known: Option<Arc<Checked>> = ui.data(|d| d.get_temp(id));
    let checked = match known.filter(|known| known.0 == *footprint) {
        Some(known) => known,
        None => {
            let found = shell.engine().contact_review(footprint, body);
            let checked = Arc::new((footprint.clone(), found.map_err(|e| e.message)));
            ui.data_mut(|d| d.insert_temp(id, checked.clone()));
            checked
        }
    };
    let review = match &checked.1 {
        Ok(review) if review.contacts.is_empty() => return,
        Ok(review) => review,
        Err(why) => {
            crate::settings::strong(ui, tr!("footprint-contacts"));
            layout::warning(ui, why.clone());
            return;
        }
    };
    ui.separator();
    crate::settings::strong(ui, tr!("footprint-contacts"));
    if review.faults == 0 {
        layout::muted(ui, tr!("footprint-contacts-fit"));
    }
    let numbers: BTreeMap<Uuid, &str> = (footprint.pads.iter())
        .map(|p| (p.uuid, p.number.as_str()))
        .collect();
    let chosen_id = id.with("chosen");
    let chosen: BTreeSet<Uuid> = ui.data(|d| d.get_temp(chosen_id)).unwrap_or_default();
    let mut next = None;
    widgets::rows(ui, |ui| {
        for contact in &review.contacts {
            let of_selected = contact.pads.iter().any(|p| selected.contains(p));
            let fault = first_fault(contact);
            let mut row = widgets::list_row(label(contact, &numbers))
                .selected(match chosen.is_empty() {
                    true => of_selected,
                    false => chosen.contains(&contact.contact),
                })
                .status(match fault {
                    Some(_) => Status::Warning,
                    None => Status::Success,
                });
            if let Some(measure) = measure(contact) {
                row = row.trailing(measure);
            }
            let response = ui.add(row);
            let response = match fault {
                Some(why) => response.tooltip(why),
                None => response,
            };
            if response.clicked() {
                let more = ui.input(|i| i.modifiers.shift || i.modifiers.command);
                let mut now = if more {
                    chosen.clone()
                } else {
                    BTreeSet::new()
                };
                // A click on the only chosen one lets go of it.
                let again = chosen.contains(&contact.contact) && (more || chosen.len() == 1);
                match again {
                    true => now.remove(&contact.contact),
                    false => now.insert(contact.contact),
                };
                next = Some(now);
            }
        }
        for bare in &review.bare {
            let row = widgets::list_row(tr!("footprint-contact-bare", pad = bare.number.as_str()))
                .selected(selected.contains(&bare.pad))
                .status(Status::Warning);
            if ui.add(row).clicked() {
                out.push(cmd("selection.set", json!({"objects": [bare.pad]})));
            }
        }
    });
    if let Some(now) = next {
        let linked = review.contacts.iter().filter(|c| now.contains(&c.contact));
        let pads: BTreeSet<Uuid> = (linked.flat_map(|c| &c.pads).copied())
            .filter(|p| numbers.contains_key(p))
            .collect();
        out.push(cmd("selection.set", json!({ "objects": pads })));
        ui.data_mut(|d| d.insert_temp(chosen_id, now));
    }
    // What is wrong with the chosen ones in words: a list row has room for a mark only.
    for contact in review
        .contacts
        .iter()
        .filter(|c| chosen.contains(&c.contact))
    {
        if let Some(why) = first_fault(contact) {
            layout::warning(ui, format!("{}: {why}", contact.number));
        }
    }
    buttons(ui, footprint, body, &chosen, selected, out);
}

/// The buttons under the rows. Those for some contacts need one chosen.
fn buttons(
    ui: &mut Ui,
    footprint: &Footprint,
    body: &ModelBody,
    chosen: &BTreeSet<Uuid>,
    selected: &[Uuid],
    out: &mut Vec<Invocation>,
) {
    const LINK: &str = "library.footprint.body.link_contacts";
    let params = json!({"footprint": footprint.uuid, "body": body.uuid});
    let pads: Vec<Uuid> = (footprint.pads.iter())
        .map(|p| p.uuid)
        .filter(|p| selected.contains(p))
        .collect();
    let mut link = |pads: &[Uuid]| {
        let mut params = params.clone();
        params["contacts"] = json!(chosen);
        params["pads"] = json!(pads);
        out.push(cmd(LINK, params));
    };
    if chosen.is_empty() {
        layout::muted(ui, tr!("footprint-contacts-hint"));
    }
    ui.horizontal(|ui| {
        let live = !chosen.is_empty() && !pads.is_empty();
        let button = ui.add_enabled(live, widgets::button(tr!("footprint-contacts-link")));
        if button.clicked() {
            link(&pads);
        }
        let live = !chosen.is_empty();
        let button = ui.add_enabled(live, widgets::button(tr!("footprint-contacts-unlink")));
        if button.clicked() {
            link(&[]);
        }
    });
    let button = ui.add(widgets::button(tr!("footprint-contacts-by-number")));
    if button.clicked() {
        out.push(cmd(LINK, params.clone()));
    }
}

/// A contact and the numbers of its Pads.
fn label(contact: &ContactLink, numbers: &BTreeMap<Uuid, &str>) -> String {
    let pads: Vec<&str> = (contact.pads.iter())
        .map(|p| numbers.get(p).copied().unwrap_or("?"))
        .collect();
    let number = contact.number.as_str();
    match pads.is_empty() {
        true => tr!("footprint-contact-unlinked", contact = number),
        false => tr!(
            "footprint-contact-linked",
            contact = number,
            pads = pads.join(", ")
        ),
    }
}

/// The tightest of its measures over the configurations: how much of it is on copper, or the room
/// its lead has.
fn measure(contact: &ContactLink) -> Option<String> {
    let fits = contact.fits.iter();
    let share = fits.clone().filter_map(|f| f.on_copper);
    if let Some(share) = share.reduce(f64::min) {
        return Some(tr!(
            "footprint-contact-on-copper",
            share = format!("{:.0}", share * 100.0)
        ));
    }
    let room = fits.filter_map(|f| f.room).min()?;
    let mm = format!("{:.2}", (room as f64 / 1e6).abs());
    Some(match room < 0 {
        true => tr!("footprint-contact-tight", over = mm),
        false => tr!("footprint-contact-room", room = mm),
    })
}

/// The first thing wrong with a contact, in words.
fn first_fault(contact: &ContactLink) -> Option<String> {
    let all = contact.faults.iter();
    let fault = all
        .chain(contact.fits.iter().flat_map(|f| &f.faults))
        .next()?;
    let why = match fault.code {
        "contact.unlinked" => tr!("footprint-contact-fault-unlinked"),
        "contact.pad_missing" => tr!("footprint-contact-fault-pad-missing"),
        "contact.off_pad" => tr!("footprint-contact-fault-off-pad"),
        "contact.pad_untouched" => tr!("footprint-contact-fault-pad-untouched"),
        "contact.other_side" => tr!("footprint-contact-fault-other-side"),
        "contact.no_hole" => tr!("footprint-contact-fault-no-hole"),
        "contact.no_room" => tr!("footprint-contact-fault-no-room"),
        "contact.off_copper" => tr!("footprint-contact-fault-off-copper"),
        "contact.lifted" => tr!("footprint-contact-fault-lifted"),
        code => code.to_owned(),
    };
    Some(match &fault.detail {
        Some(detail) => format!("{why} ({detail})"),
        None => why,
    })
}
