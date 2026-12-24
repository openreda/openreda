//! `sync.preview` and `sync.apply`: Update PCB from Schematic.

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, NO_PROJECT, NoParams,
    Registry, Unavailable,
};
use reda_model::{ComponentRef, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::sync::{self, ChangeList, NO_PCB};

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(SyncPreview);
    registry.add(SyncApply);
}

/// Both Commands need an open Project with a PCB Document.
fn needs_pcb(cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
    let reason = match cx.project {
        None => NO_PROJECT,
        Some(project) if project.pcb().is_none() => NO_PCB,
        Some(_) => return Ok(()),
    };
    Err(Unavailable {
        reason: reason.into(),
    })
}

pub struct SyncPreview;

impl Command for SyncPreview {
    const META: Meta = Meta {
        id: "sync.preview",
        title: "Preview Update PCB from Schematic",
        description: "Compares the Schematic Sheets with the PCB Document and returns the \
                      pending Change List, one group per kind of change in a fixed order \
                      (add_components, remove_components, change_footprints, designators, \
                      fields, component_types, in_bom, in_cpl, not_fitted, appearances, add_nets, \
                      rename_nets, remove_nets, pad_nets, add_pairs, change_pairs, \
                      remove_pairs). Each change has a stable id, the \
                      ids it requires (unticking a change also unticks every change that \
                      requires it) and a status: `ok`, `note` (applies; `message` says what \
                      follows) or `problem` (can't apply; `message` says why). `count` is \
                      the out-of-sync count and leaves out Problem rows; `hash` goes to \
                      `sync.apply`; `duplicate_nets` is set while that ERC Violation stands \
                      and blocks the apply. Nothing is stored.",
        category: "sync",
        icon: "sync",
        kind: Kind::Query,
    };
    type Params = NoParams;
    type Output = ChangeList;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, _: NoParams) -> Result<ChangeList, CommandError> {
        sync::plan(cx.project()?, cx).ok_or_else(|| CommandError::unavailable(NO_PCB))
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SyncApplyParams {
    /// The `hash` of the previewed Change List.
    pub hash: String,
    /// Ids of changes to leave out; the changes that require them are left out too.
    /// Problem rows are always left out.
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// What `sync.apply` did.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SyncApplyResult {
    /// The ids of the changes carried out, in list order.
    pub applied: Vec<String>,
    /// The ids left out (excluded, Problem rows, or depending on one of those), in list
    /// order. They show up again in the next preview.
    pub left_out: Vec<String>,
    /// The Footprints added, in the order they were placed (sheet, then Designator).
    pub footprints: Vec<AddedFootprint>,
    /// The Nets added, in Change List order.
    pub nets: Vec<AddedNet>,
    /// The Differential Pairs added, in Change List order; left out when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pairs: Vec<AddedPair>,
}

/// A Differential Pair `sync.apply` added (or took over from the board).
#[derive(Debug, Serialize, JsonSchema)]
pub struct AddedPair {
    pub name: String,
    pub pair: Uuid,
}

/// A Footprint `sync.apply` added for a Component.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AddedFootprint {
    pub component: ComponentRef,
    /// The new Footprint instance.
    pub footprint: Uuid,
}

/// A Net `sync.apply` added.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AddedNet {
    pub name: String,
    pub net: Uuid,
}

pub struct SyncApply;

impl Command for SyncApply {
    const META: Meta = Meta {
        id: "sync.apply",
        title: "Update PCB from Schematic",
        description: "Applies the Change List of `sync.preview` to the PCB Document in one \
                      transaction, leaving out the `exclude`d changes and every change that \
                      requires one. New Footprints go into a fresh cluster outside the Board \
                      Outline (at the origin with no outline), grouped by sheet and sorted \
                      by Designator. Problem rows are skipped, with the changes requiring \
                      them, and reported in `left_out`. Fails with `conflict` when the \
                      Change List no longer matches `hash`, and is rejected while a \
                      `duplicate_nets` Violation stands (with the check Off or the \
                      Violation waived, Nets with one board name merge into one PCB Net).",
        category: "sync",
        icon: "sync",
        kind: Kind::Edit,
    };
    type Params = SyncApplyParams;
    type Output = SyncApplyResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: SyncApplyParams,
    ) -> Result<SyncApplyResult, CommandError> {
        let done = sync::apply(cx, &p.hash, &p.exclude)?;
        Ok(SyncApplyResult {
            applied: done.applied,
            left_out: done.left_out,
            footprints: done
                .created
                .footprints
                .into_iter()
                .map(|(component, footprint)| AddedFootprint {
                    component,
                    footprint,
                })
                .collect(),
            nets: done
                .created
                .nets
                .into_iter()
                .map(|(name, net)| AddedNet { name, net })
                .collect(),
            pairs: done
                .created
                .pairs
                .into_iter()
                .map(|(name, pair)| AddedPair { name, pair })
                .collect(),
        })
    }
}
