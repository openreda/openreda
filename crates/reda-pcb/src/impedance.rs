//! The Stackup editor's Z0 column. The solver lives in `reda-impedance`; this module
//! supplies the Track width each Layer is quoted at: the Default Net Class's, as the
//! rules resolve it on that Layer. [`profiles`] fits, solves and reports the Impedance
//! Profiles; [`rules`] links rule records to them.

pub use reda_impedance::readout::{LayerImpedance, Z0};
use reda_model::{PcbDocument, RuleField, RuleKind, StackupInfo};

pub mod profiles;
pub mod rules;
pub mod table;

pub fn layers(pcb: &PcbDocument, info: &StackupInfo) -> Vec<LayerImpedance> {
    reda_impedance::readout::layers(pcb, info, |layer| {
        // The typed width: a profile's width would make the Layer's default its own.
        crate::rules::first_typed(
            crate::rules::candidates(pcb, &[], Some(layer), RuleKind::TrackWidth),
            RuleField::Preferred,
        )
        .and_then(|r| r.value.length())
        .expect("board-wide preferred Track width")
    })
}
