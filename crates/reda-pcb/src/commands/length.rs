//! `pcb.length.report`: each member's
//! Routed Length, Signal Length, delay and whether it is incomplete, from
//! [`crate::length::Meter`], with the `length` limits that apply and the Matched Groups it
//! is matched in, each with its source and the margin to it.

use std::collections::BTreeSet;

use reda_command::{AvailabilityContext, Command, CommandError, Context, Kind, Meta, Unavailable};
use reda_model::Uuid;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{board_copper, needs_pcb, pcb};
use crate::length::report::{ReportRow, row};
use crate::length::{Member, Meter};

pub struct Report;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReportParams {
    /// The members to measure, in this order. Left out with `groups`, every Signal
    /// Path, then every Differential Pair, then every Net, each by name.
    #[serde(default)]
    pub members: Option<Vec<Member>>,
    /// Matched Groups, by UUID, whose members are measured too, group by group in
    /// member order after `members`; a member already listed is not repeated.
    #[serde(default)]
    pub groups: Option<Vec<Uuid>>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ReportResult {
    pub members: Vec<ReportRow>,
}

impl Command for Report {
    const META: Meta = Meta {
        id: "pcb.length.report",
        title: "Length Report",
        description: "Each member's Routed Length, Signal Length and delay, and whether it is \
                      incomplete, with the `length` limits that apply and the Matched Groups \
                      it is in, each with its source and the margin to it. A member is a \
                      Net, a Differential Pair or a Signal Path; `groups` reports every \
                      member of the named groups. Lengths are in nm and delay in whole fs. \
                      A broken Signal Path and a Net with more than two Pads have no Signal \
                      Length; a pair is the average of its two Nets.",
        category: "pcb",
        icon: "measure",
        kind: Kind::Query,
    };
    type Params = ReportParams;
    type Output = ReportResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: ReportParams) -> Result<ReportResult, CommandError> {
        let pcb = pcb(cx)?;
        let copper = board_copper(cx)?;
        let meter = Meter::new(pcb, &copper);
        let mut members = match (&p.members, &p.groups) {
            (None, None) => meter.every_member(),
            (members, _) => members.clone().unwrap_or_default(),
        };
        let given = members.len();
        let mut seen: BTreeSet<Member> = members.iter().copied().collect();
        for (i, uuid) in p.groups.iter().flatten().enumerate() {
            let group = pcb.matched_group(*uuid).ok_or_else(|| {
                CommandError::invalid_params(
                    &format!("/groups/{i}"),
                    format!("no Matched Group has UUID {uuid}"),
                )
            })?;
            for m in &group.members {
                if seen.insert(m.member()) {
                    members.push(m.member());
                }
            }
        }
        let mut rows = Vec::new();
        for (i, m) in members.iter().enumerate() {
            let Some(lengths) = meter.member(*m) else {
                debug_assert!(i < given, "a group lists only members on the board");
                return Err(CommandError::invalid_params(
                    &format!("/members/{i}/id"),
                    format!("no {} has UUID {}", m.kind.title(), m.id),
                ));
            };
            rows.push(row(pcb, &meter, *m, lengths));
        }
        Ok(ReportResult { members: rows })
    }
}
