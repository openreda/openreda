//! From a board's Stackup to the cross-section the solver takes: one copper Layer, the
//! Dielectrics between it and its Reference Layers at the quoted frequency, its etch, and
//! the solder mask and finish over an outer Layer.

use reda_model::{CopperRole, DielectricKind, PcbDocument, StackupEntry, StackupInfo, Uuid};

use crate::material::Material;
use crate::structure::{Etch, Mask, Sheet, Side, Structure, Tracks, mm};

/// The frequency the Z0 column and a new profile quote impedance at, Hz.
pub const GHZ: f64 = 1e9;

/// The Dk taken for a Dielectric that has none, as the v0.2 readout did.
pub const MISSING_DK: f64 = 4.5;

/// How one copper Layer is set up for a solve: an Impedance Profile row's references,
/// mask and finish, and the frequency it is quoted at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    /// The Reference Layer above the Track, or `None` for none that way. Any copper Layer
    /// above it can be named; a signal Layer named here is taken to be solid copper.
    pub top_reference: Option<Uuid>,
    /// The Reference Layer below the Track, likewise.
    pub bottom_reference: Option<Uuid>,
    /// An outer Layer's Track is under the Stackup's solder mask on its side.
    pub mask: bool,
    /// An outer Layer's copper is raised by the Stackup's finish thickness.
    pub finish: bool,
    /// Hz.
    pub frequency: f64,
}

impl Row {
    /// A row's defaults, which the Z0 column uses: the nearest Layer each way whose role
    /// is plane or mixed, mask on, finish off, quoted at 1 GHz.
    pub fn defaults(pcb: &PcbDocument, layer: Uuid) -> Self {
        let entries = &pcb.stackup().entries;
        let at = position(pcb, layer);
        let nearest = |mut indices: Box<dyn Iterator<Item = usize>>| {
            indices.find_map(|i| match &entries[i] {
                StackupEntry::Copper(c)
                    if pcb.layers().layer(c.layer).map(|l| l.role) != Some(CopperRole::Signal) =>
                {
                    Some(c.layer)
                }
                _ => None,
            })
        };
        let (top_reference, bottom_reference) = match at {
            Some(i) => (
                nearest(Box::new((0..i).rev())),
                nearest(Box::new(i + 1..entries.len())),
            ),
            None => (None, None),
        };
        Self {
            top_reference,
            bottom_reference,
            mask: true,
            finish: false,
            frequency: GHZ,
        }
    }
}

impl Row {
    /// The Z0 column's row, which the Layer's default delay comes from: [`Row::defaults`],
    /// or, where those find no Reference Layer either way, the nearest copper Layer each
    /// way whatever its role, so a plain 2-Layer board still has a default.
    /// A Layer with no other copper keeps
    /// the defaults.
    pub fn layer_default(pcb: &PcbDocument, layer: Uuid) -> Self {
        let row = Self::defaults(pcb, layer);
        if row.top_reference.is_some() || row.bottom_reference.is_some() {
            return row;
        }
        let entries = &pcb.stackup().entries;
        let Some(at) = position(pcb, layer) else {
            return row;
        };
        let copper = |i: usize| match &entries[i] {
            StackupEntry::Copper(c) => Some(c.layer),
            StackupEntry::Dielectric(_) => None,
        };
        Self {
            top_reference: (0..at).rev().find_map(copper),
            bottom_reference: (at + 1..entries.len()).find_map(copper),
            ..row
        }
    }
}

/// A copper Layer's cross-section, ready to solve.
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub structure: Structure,
    /// The Reference Layers found, in physical order, top first.
    pub references: Vec<Uuid>,
    /// A Dielectric between the Track and a reference, or the stack's edge, has no Dk and
    /// was taken as [`MISSING_DK`].
    pub missing_dk: bool,
}

/// One way from the Track: its sheets, nearest first, and the reference it ends in.
struct Way {
    sheets: Vec<Sheet>,
    reference: Option<Uuid>,
    /// The sheet against the Track is a core, which copper is etched on.
    on_core: bool,
}

impl Way {
    fn side(&self) -> Side {
        Side {
            sheets: self.sheets.clone(),
            reference: self.reference.is_some(),
        }
    }
}

/// The cross-section of `tracks` on `layer` as `row` sets it up, or `None` when `layer` is
/// not in the Stackup. The Track's base lies on the core where one side of an inner Layer
/// is core and the other is not, else on the side below it; an outer Layer's Track stands
/// on the board. Copper Layers between the Track and a reference are passed through, as
/// the v0.2 readout did, and a Dielectric whose resolved thickness is zero is skipped.
/// Whether the result can be solved is the solver's to say.
pub fn section(
    pcb: &PcbDocument,
    info: &StackupInfo,
    layer: Uuid,
    row: &Row,
    tracks: Tracks,
) -> Option<Section> {
    let stack = pcb.stackup();
    let entries = &stack.entries;
    let i = position(pcb, layer)?;
    let StackupEntry::Copper(copper) = &entries[i] else {
        return None;
    };
    let mut missing_dk = false;
    let mut way = |indices: &mut dyn Iterator<Item = usize>, reference: Option<Uuid>| {
        let mut way = Way {
            sheets: Vec::new(),
            reference: None,
            on_core: false,
        };
        let mut first = true;
        for j in indices {
            match &entries[j] {
                StackupEntry::Copper(c) => {
                    if Some(c.layer) == reference {
                        way.reference = reference;
                        break;
                    }
                }
                StackupEntry::Dielectric(d) => {
                    if first {
                        way.on_core = d.kind == DielectricKind::Core;
                        first = false;
                    }
                    let thickness = info.entries[j].thickness / 1e6;
                    if thickness <= 0.0 {
                        continue;
                    }
                    let dk = match Material::from_dielectric(d) {
                        Some(m) => m.dk_at(row.frequency),
                        None => {
                            missing_dk = true;
                            MISSING_DK
                        }
                    };
                    way.sheets.push(Sheet { thickness, dk });
                }
            }
        }
        way
    };
    let up = way(&mut (0..i).rev(), row.top_reference);
    let down = way(&mut (i + 1..entries.len()), row.bottom_reference);
    let (top, bottom) = (i == 0, i + 1 == entries.len());
    let outer = top || bottom;
    let base_up = bottom || (!top && up.on_core && !down.on_core);
    let (below, above) = if base_up { (&up, &down) } else { (&down, &up) };
    let mut structure = Structure::new(tracks, mm(copper.thickness), below.side(), above.side())
        .with_etch(Etch::from_stackup(copper));
    if outer && row.mask {
        let mask = if top {
            &stack.mask.top
        } else {
            &stack.mask.bottom
        };
        structure = structure.with_mask(Mask::from_stackup(mask, row.frequency));
    }
    if outer && row.finish {
        structure = structure.with_finish(stack.finish_thickness.map(mm).unwrap_or(0.0));
    }
    Some(Section {
        structure,
        references: [up.reference, down.reference]
            .into_iter()
            .flatten()
            .collect(),
        missing_dk,
    })
}

/// `layer`'s index among the Stackup's entries.
fn position(pcb: &PcbDocument, layer: Uuid) -> Option<usize> {
    pcb.stackup()
        .entries
        .iter()
        .position(|e| matches!(e, StackupEntry::Copper(c) if c.layer == layer))
}
