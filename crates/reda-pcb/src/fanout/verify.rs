//! The last word on a planned fanout: DRC on the scratch board with the fanouts in place
//! ([`super::scratch`]: the copper round them, which holds all any check that can name a
//! fanout would see on the whole board). The Track Tool's checks the plan uses leave out what only DRC measures (hole to
//! hole, the values inside Rule Areas, silkscreen and the rest), so a fanout that any
//! check flags is dropped, and DRC runs again until none is.
//!
//! - **What a fanout may leave:** `dangling` (its Via joins nothing yet: it waits for its
//!   route), `unrouted` (the Ratsnest now ends at the Via) and `via_under_smd` for a Via
//!   under its own Pad (`under_pad` puts it there).
//! - **What was there before** does not count: a Violation that names a fanout and other
//!   objects is the fanout's only if DRC on the board as it was has no Violation of that
//!   check naming just those other objects.
//! - **Which fanout goes:** of the fanouts a Violation names, the one planned last, so the
//!   earlier one keeps its place as it did in the plan.
//! - **Zone fills** are left out of both runs: they make way for new copper when refilled.

use std::collections::{BTreeMap, BTreeSet};

use reda_command::Fonts;
use reda_model::{DrcCheck, PcbDocument, Transaction, Uuid, Violation, ZoneFills};

use super::Fanned;

/// The fanouts of `fanned` (by index, ascending) that DRC flags on the board `tx` holds,
/// which already has them placed. Each one found is taken out of `tx`. `before` is the
/// scratch board as it was.
pub(super) fn failing(
    before_fanouts: &PcbDocument,
    tx: &mut Transaction<'_>,
    fonts: &Fonts,
    fanned: &[Fanned],
) -> Vec<usize> {
    let mut owner: BTreeMap<Uuid, usize> = BTreeMap::new();
    for (i, f) in fanned.iter().enumerate() {
        owner.insert(f.via.uuid, i);
        if let Some(t) = &f.track {
            owner.insert(t.uuid, i);
        }
    }
    let fills = ZoneFills::default();
    let mut before: Option<BTreeSet<(String, Vec<Uuid>)>> = None;
    let mut failed = BTreeSet::new();
    while let Some(pcb) = tx.project().pcb() {
        let found = crate::drc::check_only(pcb, &fills, fonts, None);
        let mut drop = BTreeSet::new();
        for v in &found {
            let mine: BTreeSet<usize> = v
                .objects
                .iter()
                .filter_map(|o| owner.get(o).copied())
                .filter(|i| !failed.contains(i))
                .collect();
            let Some(&last) = mine.last() else {
                continue;
            };
            if allowed(v, &fanned[last]) {
                continue;
            }
            let others: Vec<Uuid> = v
                .objects
                .iter()
                .filter(|o| !owner.contains_key(o))
                .copied()
                .collect();
            if !others.is_empty() {
                let before = before.get_or_insert_with(|| baseline(before_fanouts, &fills, fonts));
                if before.contains(&(v.check.clone(), sorted(&others))) {
                    continue;
                }
            }
            drop.insert(last);
        }
        if drop.is_empty() {
            break;
        }
        for &i in &drop {
            let f = &fanned[i];
            let _ = tx.remove(f.via.uuid);
            if let Some(t) = &f.track {
                let _ = tx.remove(t.uuid);
            }
        }
        failed.extend(drop);
    }
    failed.into_iter().collect()
}

/// What a fanout may leave on the board: see the module notes.
fn allowed(v: &Violation, fanned: &Fanned) -> bool {
    let is = |check: DrcCheck| v.check == check.id();
    is(DrcCheck::Dangling)
        || is(DrcCheck::Unrouted)
        || (is(DrcCheck::ViaUnderSmd)
            && fanned.track.is_none()
            && v.objects.contains(&fanned.pad.pad)
            && v.objects.contains(&fanned.via.uuid))
}

/// The Violations on the board as it was, each as its check and sorted objects.
fn baseline(pcb: &PcbDocument, fills: &ZoneFills, fonts: &Fonts) -> BTreeSet<(String, Vec<Uuid>)> {
    crate::drc::check_only(pcb, fills, fonts, None)
        .into_iter()
        .map(|v| (v.check, sorted(&v.objects)))
        .collect()
}

fn sorted(objects: &[Uuid]) -> Vec<Uuid> {
    let mut out = objects.to_vec();
    out.sort();
    out.dedup();
    out
}
