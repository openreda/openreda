//! In-package length and delay: each
//! placed Pad carries the `package_length` and `package_delay` of the Part's Pin that
//! reaches it. A value set on the board is an override that Sync leaves alone, so only
//! the carried values make rows.

use std::collections::BTreeMap;

use reda_model::{Package, PcbDocument, PinMap};

use super::components::{Components, linked_instances};
use super::{Change, ChangeKind, Status, change_id, component_key};

/// The carried values by Pad number: each Pin entry's, on every Pad the Pin reaches. Where
/// two Pins reach one Pad, the lower Pin number's values hold.
pub(crate) fn by_pad(map: &PinMap) -> BTreeMap<&str, Package> {
    let mut out = BTreeMap::new();
    for entry in map.pins.iter().filter(|e| !e.package().is_empty()) {
        for pad in map.pads_of(&entry.pin) {
            out.entry(pad).or_insert_with(|| entry.package());
        }
    }
    out
}

/// One `pad_package` row per Pad whose carried values differ from its Part's Pin's. A new
/// Footprint instance, or one whose Footprint changes, starts with none.
pub(crate) fn changes(pcb: &PcbDocument, components: &Components) -> Vec<Change> {
    let linked = linked_instances(pcb);
    let mut out = Vec::new();
    for c in components.in_sheet_order() {
        let key = component_key(&c.key);
        let instance = linked.get(&c.key).copied();
        let swapped = instance.is_some_and(|i| {
            pcb.footprint_copy(i.footprint)
                .is_some_and(|copy| components.swaps_pads(c, copy))
        });
        let wanted = by_pad(&c.pin_map);
        let mut pads: Vec<_> = c.copy.footprint.pads.iter().collect();
        pads.sort_by_key(|p| p.uuid);
        for pad in pads {
            let to = wanted.get(pad.number.as_str()).copied().unwrap_or_default();
            let from = match instance {
                Some(i) if !swapped => i.pad_entry(pad.uuid).map(|e| e.carried()),
                _ => None,
            }
            .unwrap_or_default();
            if from == to {
                continue;
            }
            let requires = match instance {
                None => vec![change_id("add_component", &[&key])],
                Some(_) if swapped => vec![change_id("change_footprint", &[&key])],
                Some(_) => vec![],
            };
            out.push(Change {
                id: change_id("pad_package", &[&key, &pad.uuid.to_string()]),
                requires,
                status: Status::Ok,
                message: None,
                change: ChangeKind::PadPackage {
                    component: c.key.clone(),
                    instance: instance.map(|i| i.uuid),
                    designator: c.designator.clone(),
                    pad: pad.uuid,
                    number: pad.number.clone(),
                    from,
                    to,
                },
            });
        }
    }
    out
}
