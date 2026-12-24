//! `pcb.zone.fill`: fills every Zone, keeps the fills beside the PCB Document and writes
//! them to the Project's `.reda/` cache. Also reading that cache when a Project opens.
//!
//! The cache is one file per PCB Document, `.reda/<document uuid>.zonefill`, in the byte
//! format of [`reda_pcb::zone::encode`]. It carries the hash of the board the fills came
//! from, so a cache older than the board reads as stale fills, which still draw (dimmed)
//! until the next fill. A cache that does not decode is ignored.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Files, Kind, Meta, NO_PROJECT, Registry,
    Unavailable,
};
use reda_model::{Project, Uuid};
use reda_pcb::zone::FillState;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(ZoneFill);
}

/// The cache file of PCB Document `document` in the Project folder `folder`.
pub fn cache_path(folder: &Path, document: Uuid) -> PathBuf {
    folder.join(".reda").join(format!("{document}.zonefill"))
}

/// Reads every PCB Document's fill cache from `folder` into `project`, skipping caches
/// that are missing or do not decode. One `files` has yet to write is read as it will be.
pub fn load_caches(project: &mut Project, folder: &Path, files: &Files) {
    let pcbs: Vec<Uuid> = project.pcb().map(|p| p.uuid).into_iter().collect();
    for doc in pcbs {
        let fills = crate::fs::read(files, &cache_path(folder, doc))
            .ok()
            .and_then(|bytes| reda_pcb::zone::decode(&bytes));
        project.set_zone_fills(doc, fills);
    }
}

pub struct ZoneFill;

/// One filled Zone.
#[derive(Debug, Serialize, JsonSchema)]
pub struct FilledZone {
    pub zone: Uuid,
    /// The separate pieces of copper its fill came to.
    pub islands: usize,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ZoneFillParams {
    /// Refill these Zones and those that depend on them (the lower-priority Zones on the
    /// same Layer overlapping them), current or not. Left out, every stale or unfilled
    /// Zone.
    #[serde(default)]
    pub zones: Option<Vec<Uuid>>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ZoneFillResult {
    /// The Zones it filled, in fill order (priority, highest first); the others kept
    /// their fills.
    pub zones: Vec<FilledZone>,
    /// Whether the fills were written to the `.reda/` cache (not when the Project has no
    /// folder or the write failed).
    pub cached: bool,
    /// Junction counts and locations when this fill generated or removed Teardrops.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub teardrops: Option<reda_pcb::teardrop::TeardropStatus>,
}

impl Command for ZoneFill {
    const META: Meta = Meta {
        id: "pcb.zone.fill",
        title: "Fill Zones",
        description: "Regenerates stale Teardrops, then fills stale or unfilled Zones. With \
                      `zones`, refills the named Zones and their dependents. Skips shelved \
                      Zones and stores the generated copper in the Project’s `.reda/` cache. \
                      Reports progress and preserves the previous fills when cancelled.",
        category: "pcb",
        icon: "zone_fill",
        kind: Kind::File,
    };
    type Params = ZoneFillParams;
    type Output = ZoneFillResult;

    fn needs(&self, _params: &serde_json::Value) -> Vec<reda_command::Need> {
        vec![reda_command::Need::own(reda_command::Permission::DraftEdit)]
    }

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        let reason = match cx.project {
            None => NO_PROJECT,
            Some(p) if p.pcb().is_none() => "the Project has no PCB Document",
            Some(_) => return Ok(()),
        };
        Err(Unavailable {
            reason: reason.into(),
        })
    }

    fn run(&self, cx: &mut Context<'_>, p: ZoneFillParams) -> Result<ZoneFillResult, CommandError> {
        let project = cx.session()?.project.as_ref();
        let pcb = project
            .and_then(|p| p.pcb())
            .cloned()
            .ok_or_else(|| CommandError::unavailable("the Project has no PCB Document"))?;
        let stored = project.and_then(|p| p.zone_fills(pcb.uuid)).cloned();
        if let Some(zones) = &p.zones {
            for (i, uuid) in zones.iter().enumerate() {
                if pcb.zone(*uuid).is_none() {
                    return Err(CommandError::invalid_params(
                        &format!("/zones/{i}"),
                        format!("no Zone has UUID {uuid}"),
                    ));
                }
            }
        }
        let refilled: BTreeSet<Uuid> = match &p.zones {
            Some(zones) => reda_pcb::zone::dependents(&pcb, zones),
            None => reda_pcb::zone::status_with_fonts(&pcb, stored.as_ref(), cx.fonts())
                .zones
                .into_iter()
                .filter(|z| matches!(z.state, FillState::Stale | FillState::Unfilled))
                .map(|z| z.zone)
                .collect(),
        };
        let fonts = cx.fonts().clone();
        let fills = reda_pcb::zone::refill_with_fonts(
            &pcb,
            stored.as_ref(),
            p.zones.as_deref(),
            &fonts,
            &mut |done, total| {
                cx.progress(done as f64, Some(total as f64), "Filling Zones");
                !cx.is_cancelled()
            },
        )
        .ok_or_else(CommandError::cancelled)?;
        let zones = reda_pcb::zone::fill_order(&pcb)
            .into_iter()
            .filter(|z| refilled.contains(&z.uuid))
            .map(|z| FilledZone {
                zone: z.uuid,
                islands: fills.zones.get(&z.uuid).map_or(0, |f| f.shapes.len()),
            })
            .collect();
        let session = cx.session()?;
        let cached = session.location.as_ref().is_some_and(|folder| {
            let path = cache_path(folder, pcb.uuid);
            crate::fs::write(&session.files, &path, reda_pcb::zone::encode(&fills)).is_ok()
        });
        let teardrops = (!fills.teardrops.is_empty()
            || stored.as_ref().is_some_and(|s| !s.teardrops.is_empty()))
        .then(|| reda_pcb::teardrop::status(Some(&fills)));
        if let Some(project) = session.project.as_mut() {
            project.set_zone_fills(pcb.uuid, Some(fills));
        }
        Ok(ZoneFillResult {
            zones,
            cached,
            teardrops,
        })
    }
}
