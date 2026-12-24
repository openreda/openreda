//! `library.footprint.body.contacts` and `.link_contacts`: which Pads the contacts of one of
//! REDA's own Models are soldered to, and whether they fit there.
//! The two are apart: a link says
//! what somebody means, and the fit is measured on the Model's own solids.

use std::collections::BTreeSet;

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, Registry, Unavailable,
};
use reda_library::edit::{edit_footprint, find_body_mut};
use reda_model::{Body, ContactPads, Footprint, LibraryElement, ModelBody, Offset3, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::models::{model_body, nm};
use crate::contacts::{
    Fault, Fit, Measured, Meets, Review, contact_pads, placement, review, shapes,
};

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(Contacts);
    registry.add(LinkContacts);
}

const fn meta(id: &'static str, title: &'static str, description: &'static str) -> Meta {
    Meta {
        id,
        title,
        description,
        category: "library",
        icon: "footprint_edit",
        kind: Kind::Edit,
    }
}

/// Something wrong between a contact and its Pads.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ContactFault {
    /// `contact.unlinked` (it has no Pad), `contact.pad_missing` (a Pad it is linked to is
    /// gone), `contact.off_pad`, `contact.pad_untouched` (one of its Pads isn't under it),
    /// `contact.other_side`, `contact.no_hole`, `contact.no_room`,
    /// `contact.off_copper` (less than half of it is on its Pads) or `contact.lifted`.
    pub code: &'static str,
    /// How much, or where the contact is instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl From<&Fault> for ContactFault {
    fn from(fault: &Fault) -> ContactFault {
        ContactFault {
            code: fault.code.as_str(),
            detail: fault.detail.clone(),
        }
    }
}

/// How much of a Pad a contact covers.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Covered {
    pub pad: Uuid,
    /// From 0 to 1.
    pub covered: f64,
}

/// A contact in one Named configuration of its Model.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ContactFit {
    /// The Named configuration.
    pub configuration: Uuid,
    /// Where it meets the board, or where a lead ends, in nm: x and y in the Footprint's
    /// frame, z from the board's surface.
    pub seat: Offset3,
    pub meets: Meets,
    /// How much of its flat underside lies on its Pads, from 0 to 1. Left out for a lead, a
    /// contact that isn't flat there, and one with no Pad.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_copper: Option<f64>,
    /// How much of each of its Pads it covers, as `on_copper` is given.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<Covered>,
    /// The narrowest gap between a lead and the wall of its hole, in nm: below zero when
    /// the lead does not fit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room: Option<i64>,
    pub faults: Vec<ContactFault>,
}

impl From<&Fit> for ContactFit {
    fn from(fit: &Fit) -> ContactFit {
        let share = |v: f64| (v * 1e4).round() / 1e4;
        let [x, y, z] = fit.seat.map(|v| nm(v / 1e6));
        ContactFit {
            configuration: fit.configuration,
            seat: Offset3 { x, y, z },
            meets: fit.meets,
            on_copper: fit.on_copper.map(share),
            covers: (fit.covers.iter())
                .map(|(pad, covered)| Covered {
                    pad: *pad,
                    covered: share(*covered),
                })
                .collect(),
            room: fit.room.map(|r| r.round() as i64),
            faults: fit.faults.iter().map(ContactFault::from).collect(),
        }
    }
}

/// One contact of a Model and its Pads.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ContactLink {
    pub contact: Uuid,
    /// Its number, as the Model has it.
    pub number: String,
    /// The Pads it is soldered to, sorted.
    pub pads: Vec<Uuid>,
    /// Whether one of its Pads has another number than it has. Nothing is wrong with that
    /// by itself; the Pin map goes by the numbers of the Pads.
    pub numbers_differ: bool,
    /// What is wrong in whichever configuration.
    pub faults: Vec<ContactFault>,
    /// One per configuration it is in.
    pub fits: Vec<ContactFit>,
}

/// A Pad no contact is linked to.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BarePad {
    pub pad: Uuid,
    pub number: String,
}

/// The contacts of a Model Body and their Pads.
#[derive(Debug, Serialize, JsonSchema)]
pub struct ContactReview {
    /// In the order of their numbers.
    pub contacts: Vec<ContactLink>,
    /// The Pads with a number that no linked Pad has.
    pub bare: Vec<BarePad>,
    /// How many contacts have a fault, and Pads are bare. 0 when everything fits.
    pub faults: usize,
}

impl ContactReview {
    pub(crate) fn of(found: &Review, footprint: &Footprint) -> ContactReview {
        let number = |pad: &Uuid| {
            let pad = footprint.pads.iter().find(|p| p.uuid == *pad)?;
            Some(pad.number.clone())
        };
        let contacts: Vec<ContactLink> = (found.contacts.iter())
            .map(|c| ContactLink {
                contact: c.contact,
                number: c.number.clone(),
                pads: c.pads.clone(),
                numbers_differ: c.pads.iter().filter_map(number).any(|n| n != c.number),
                faults: c.faults.iter().map(ContactFault::from).collect(),
                fits: c.fits.iter().map(ContactFit::from).collect(),
            })
            .collect();
        let wrong = found.contacts.iter().filter(|c| !c.all_faults().is_empty());
        let bare = found.bare.iter().map(|pad| BarePad {
            pad: *pad,
            number: number(pad).unwrap_or_default(),
        });
        ContactReview {
            faults: wrong.count() + found.bare.len(),
            contacts,
            bare: bare.collect(),
        }
    }
}

/// The contacts of the Model that `body` places on `footprint`, measured by `find`, on the
/// Pads they are linked to.
pub(crate) fn check(
    footprint: &Footprint,
    body: &ModelBody,
    find: Measured<'_>,
) -> Result<ContactReview, CommandError> {
    let shapes = shapes(body, find)?;
    let links = body.native.as_ref().map_or(&[][..], |n| &n.contacts);
    let found = review(&shapes.placed(&placement(body)), footprint, links);
    Ok(ContactReview::of(&found, footprint))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContactsParams {
    /// The open Footprint.
    pub footprint: Uuid,
    /// One of its Model Bodies, with one of REDA's own Models.
    pub body: Uuid,
}

pub struct Contacts;

impl Command for Contacts {
    const META: Meta = Meta {
        kind: Kind::Query,
        ..meta(
            "library.footprint.body.contacts",
            "Check Contacts",
            "The contacts of one of REDA's own Models on an open Footprint: the Pads each is \
             linked to, and in every Named configuration of the Model whether it fits them. A contact that \
             lies on the board gives how much of it is on copper and how much of each Pad it \
             covers; a lead gives the narrowest gap to the wall of its hole. Both are \
             measured on the Model's solids where the Body puts them. What is wrong is in \
             `faults`, by code.",
        )
    };
    type Params = ContactsParams;
    type Output = ContactReview;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(&self, cx: &mut Context<'_>, p: ContactsParams) -> Result<ContactReview, CommandError> {
        let body = model_body(cx, p.footprint, p.body, "checked")?;
        let Some(LibraryElement::Footprint(footprint)) = cx.project()?.element(p.footprint) else {
            return Err(CommandError::internal("the Footprint was open"));
        };
        check(footprint, &body, &|model| cx.model_contacts(model))
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkContactsParams {
    /// The open Footprint.
    pub footprint: Uuid,
    /// One of its Model Bodies, with one of REDA's own Models.
    pub body: Uuid,
    /// The contacts to link. Left out, every contact of the Model.
    #[serde(default)]
    pub contacts: Option<Vec<Uuid>>,
    /// The Pads each of them is soldered to, in place of those it has; none takes its link
    /// away. Left out, the Pads with the number of the contact that it touches.
    #[serde(default)]
    pub pads: Option<Vec<Uuid>>,
}

pub struct LinkContacts;

impl Command for LinkContacts {
    const META: Meta = meta(
        "library.footprint.body.link_contacts",
        "Link Contacts to Pads",
        "Says which Pads the contacts of one of REDA's own Models are soldered to. Every \
         contact in `contacts` gets exactly the Pads in `pads`: one contact may have several, \
         as on a split thermal Pad, and several may share one. Without `pads` each is linked \
         by number and place, as when the Model was attached. The link is taken as it is \
         given, whether or not the contact fits there: the result says that, as \
         library.footprint.body.contacts does. The Pin map of the Part is not changed.",
    );
    type Params = LinkContactsParams;
    type Output = ContactReview;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: LinkContactsParams,
    ) -> Result<ContactReview, CommandError> {
        let body = model_body(cx, p.footprint, p.body, "linked")?;
        let shapes = shapes(&body, &|model| cx.model_contacts(model))?;
        let footings = shapes.placed(&placement(&body));
        let all: BTreeSet<Uuid> = footings.contacts.iter().map(|c| c.id).collect();
        let chosen: BTreeSet<Uuid> = match p.contacts {
            Some(contacts) => contacts.into_iter().collect(),
            None => all.clone(),
        };
        if let Some(unknown) = chosen.difference(&all).next() {
            return Err(CommandError::not_found(format!(
                "the Model has no contact {unknown}"
            )));
        }
        edit_footprint(cx, p.footprint, |footprint| {
            let pads = p.pads.map(|p| p.into_iter().collect::<BTreeSet<Uuid>>());
            let there = |pad: &&Uuid| !footprint.pads.iter().any(|p| p.uuid == **pad);
            if let Some(unknown) = pads.iter().flatten().find(there) {
                return Err(CommandError::not_found(format!(
                    "the Footprint has no Pad {unknown}"
                )));
            }
            let links: Vec<ContactPads> = match pads {
                Some(pads) => (chosen.iter())
                    .filter(|_| !pads.is_empty())
                    .map(|contact| ContactPads {
                        contact: *contact,
                        pads: pads.iter().copied().collect(),
                    })
                    .collect(),
                None => (contact_pads(&footings, footprint).into_iter())
                    .filter(|l| chosen.contains(&l.contact))
                    .collect(),
            };
            let Body::Model(ModelBody {
                native: Some(native),
                ..
            }) = find_body_mut(footprint, p.body)?
            else {
                return Err(CommandError::internal("the Body has contacts"));
            };
            native.contacts.retain(|c| !chosen.contains(&c.contact));
            native.contacts.extend(links);
            native.contacts.sort_by_key(|c| c.contact);
            let links = native.contacts.clone();
            Ok(ContactReview::of(
                &review(&footings, footprint, &links),
                footprint,
            ))
        })
    }
}
