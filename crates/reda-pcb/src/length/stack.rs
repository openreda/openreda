//! The height a Via or plated Pad adds between two copper Layers:
//! the used span from the middle of one Layer's
//! copper to the middle of the other's, and its delay from the Dielectrics it crosses.

use std::collections::BTreeMap;

use reda_impedance::stackup::MISSING_DK;
use reda_model::{PcbDocument, StackupEntry, Uuid};

/// The speed of light in vacuum, in nm per fs.
const LIGHT: f64 = 299.792_458;

/// Each copper Layer's place in the Stackup.
pub(crate) struct Heights {
    /// Per copper Layer: the height of the middle of its copper from the top of the
    /// Stackup, in nm, and its index among the entries.
    copper: BTreeMap<Uuid, (f64, usize)>,
    /// Per entry, top first: the delay across it, in fs (0 for copper).
    delays: Vec<f64>,
    /// Per entry, top first: a Dielectric's √εr, `None` for copper.
    roots: Vec<Option<f64>>,
}

impl Heights {
    pub(crate) fn of(pcb: &PcbDocument) -> Heights {
        let stack = pcb.stackup();
        let info = stack.info();
        let mut copper = BTreeMap::new();
        let mut delays = Vec::new();
        let mut roots = Vec::new();
        let mut top = 0.0;
        for (i, (entry, resolved)) in stack.entries.iter().zip(&info.entries).enumerate() {
            let thickness = resolved.thickness;
            match entry {
                StackupEntry::Copper(c) => {
                    copper.insert(c.layer, (top + thickness / 2.0, i));
                    delays.push(0.0);
                    roots.push(None);
                }
                StackupEntry::Dielectric(d) => {
                    let er = d.dk.map_or(MISSING_DK, |dk| f64::from(dk) / 1000.0);
                    delays.push(thickness * er.sqrt() / LIGHT);
                    roots.push(Some(er.sqrt()));
                }
            }
            top += thickness;
        }
        Heights {
            copper,
            delays,
            roots,
        }
    }

    /// The height of the middle of Layer `layer`'s copper from the top of the Stackup,
    /// in nm; `None` for a Layer not in the Stackup.
    pub(crate) fn height(&self, layer: Uuid) -> Option<f64> {
        self.copper.get(&layer).map(|(z, _)| *z)
    }

    /// The span between the copper middles of Layers `a` and `b`, in nm, and its delay
    /// in fs: the Dielectrics between them, thickness × √εr / c each. `None` for a Layer
    /// not in the Stackup.
    pub(super) fn span(&self, a: Uuid, b: Uuid) -> Option<(f64, f64)> {
        let (za, ia) = *self.copper.get(&a)?;
        let (zb, ib) = *self.copper.get(&b)?;
        let (lo, hi) = (ia.min(ib), ia.max(ib));
        let delay = self.delays[lo..=hi].iter().sum();
        Some(((za - zb).abs(), delay))
    }

    /// The bulk speed beside Layer `layer`, in fs per mm: √εr / c of the Dielectric next to
    /// it, the mean of the two for an inner Layer. The Layer default where none can be
    /// solved, as on a board with one copper Layer. `None` for a Layer with no Dielectric
    /// beside it.
    pub(super) fn bulk(&self, layer: Uuid) -> Option<u64> {
        let (_, i) = *self.copper.get(&layer)?;
        let beside: Vec<f64> = [i.checked_sub(1), Some(i + 1)]
            .into_iter()
            .flatten()
            .filter_map(|j| self.roots.get(j).copied().flatten())
            .collect();
        if beside.is_empty() {
            return None;
        }
        let root = beside.iter().sum::<f64>() / beside.len() as f64;
        Some((1e6 * root / LIGHT).round() as u64)
    }

    /// The copper Layers from `a` to `b` (both included) in Stackup order.
    pub(super) fn between(&self, a: Uuid, b: Uuid) -> Vec<Uuid> {
        let (Some(&(_, ia)), Some(&(_, ib))) = (self.copper.get(&a), self.copper.get(&b)) else {
            return Vec::new();
        };
        let (lo, hi) = (ia.min(ib), ia.max(ib));
        let mut out: Vec<(usize, Uuid)> = self
            .copper
            .iter()
            .filter(|(_, (_, i))| (lo..=hi).contains(i))
            .map(|(layer, (_, i))| (*i, *layer))
            .collect();
        out.sort();
        out.into_iter().map(|(_, l)| l).collect()
    }

    /// Layers in Stackup order.
    pub(super) fn order(&self, layers: &mut [Uuid]) {
        layers.sort_by_key(|l| self.copper.get(l).map_or(usize::MAX, |(_, i)| *i));
    }
}
