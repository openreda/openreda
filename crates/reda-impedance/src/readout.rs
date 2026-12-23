//! The Stackup editor's Z0 column: the
//! single-ended impedance on each copper Layer at a Track width the caller resolves per
//! Layer, from the field solver, with an Impedance Profile row's defaults.

use reda_model::geom::Nm;
use reda_model::{CopperRole, PcbDocument, StackupEntry, StackupInfo, Uuid};
use schemars::JsonSchema;
use serde::Serialize;

use crate::cache::solve_cached;
use crate::stackup::{Row, section};
use crate::structure::{Tracks, mm};

/// A Layer's single-ended impedance.
#[derive(Clone, Debug, PartialEq, JsonSchema, Serialize)]
pub struct Z0 {
    /// Ω.
    pub ohms: f64,
    /// The Layer's default delay per length, in fs per mm: the time a signal takes along
    /// 1 mm of this Track, which delay rules use for a Net whose record names no
    /// Impedance Profile.
    pub delay: u64,
    /// Reference Layer UUIDs, in physical order.
    pub references: Vec<Uuid>,
    /// At least one Dielectric in the field has no Dk and was taken as 4.5.
    pub missing_dk: bool,
}

/// One copper Layer's row of the Z0 column.
#[derive(Clone, Debug, PartialEq, JsonSchema, Serialize)]
pub struct LayerImpedance {
    pub layer: Uuid,
    /// The Track width the impedance is quoted at.
    pub width: Nm,
    /// Left out on a plane Layer, on a Layer with no other copper Layer, and where the
    /// structure cannot be solved, such as a Track touching its reference. A Layer with
    /// no plane or mixed Layer either way is solved against the nearest copper Layers
    /// ([`Row::layer_default`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub z0: Option<Z0>,
}

/// The Z0 column: each copper Layer, top first, at the Track width `width` gives for it,
/// with the row defaults ([`Row::layer_default`]): the nearest references, mask on,
/// finish off, quoted at 1 GHz.
/// Sheet thicknesses are the Stackup's resolved, possibly fractional, values.
pub fn layers(
    pcb: &PcbDocument,
    info: &StackupInfo,
    width: impl Fn(Uuid) -> Nm,
) -> Vec<LayerImpedance> {
    pcb.stackup()
        .entries
        .iter()
        .filter_map(|entry| {
            let StackupEntry::Copper(copper) = entry else {
                return None;
            };
            let role = pcb.layers().layer(copper.layer).map(|l| l.role);
            let width = width(copper.layer);
            let z0 = (role != Some(CopperRole::Plane))
                .then(|| {
                    let row = Row::layer_default(pcb, copper.layer);
                    let tracks = Tracks::Single { width: mm(width) };
                    let section = section(pcb, info, copper.layer, &row, tracks)?;
                    let solution = solve_cached(&section.structure).ok()?;
                    Some(Z0 {
                        ohms: solution.impedance,
                        delay: crate::profile::femtoseconds(solution.delay),
                        references: section.references,
                        missing_dk: section.missing_dk,
                    })
                })
                .flatten();
            Some(LayerImpedance {
                layer: copper.layer,
                width,
                z0,
            })
        })
        .collect()
}
