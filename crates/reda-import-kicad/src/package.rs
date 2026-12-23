//! A footprint Pad's pad-to-die length and delay, carried onto the Part's Pin with the
//! Pad's number.
//!
//! KiCad's writer puts `(die_length <mm>)` and, from KiCad 10, `(die_delay <ps>)` inside
//! the `(pad …)` list, each only when it is not zero. KiCad 10 files before format
//! 20251027 wrote the delay as a length, but KiCad keeps both in units of 10^-6 (nm and
//! attoseconds), so the number in the file is picoseconds in every version. A zero is
//! what KiCad means by "not set", so it reads as unset here too.

use reda_model::geom::{Nm, exact_decimal};
use reda_model::{Package, PinMap, PinPads};

use crate::node::{self, Read, fail};
use crate::number;
use crate::sexpr::Sexp;

/// One copper Pad's values, in file order.
#[derive(Clone, Debug)]
pub struct PadPackage {
    pub number: String,
    pub package: Package,
}

/// The `die_length` and `die_delay` of `pad`. A negative value is dropped with a warning,
/// since a Pin's in-package values are never negative.
pub fn read(pad: &Sexp, number: &str, warnings: &mut Vec<String>) -> Read<Package> {
    let mut nonnegative = |value: i64, token: &str| {
        if value < 0 {
            warnings.push(format!(
                "pad {number:?}: dropped its negative {token}, as a Pin's in-package value \
                 cannot be negative"
            ));
        }
        (value > 0).then_some(value)
    };
    let length = match pad.child("die_length") {
        None => None,
        Some(node) => nonnegative(node::mm(node, 0)?.0, "die_length").map(Nm),
    };
    let delay = match pad.child("die_delay") {
        None => None,
        Some(node) => {
            let text = node::text(node, 0)?;
            // Picoseconds to femtoseconds.
            let Some(fs) = number::fixed(text, 3) else {
                return fail(&node.args()[0], format!("{text:?} is not a number"));
            };
            nonnegative(fs, "die_delay")
        }
    };
    Ok(Package { length, delay })
}

/// The Part's pin map for Pins numbered `pins`, which bind to Pads by number: an entry
/// for each Pin whose first Pad has a value. Pads whose values differ from the first
/// Pad of their number, and Pads with values and no Pin, are reported in `warnings`.
pub fn pin_map(pads: &[PadPackage], pins: &[&str], warnings: &mut Vec<String>) -> PinMap {
    let mut entries: Vec<PinPads> = Vec::new();
    let mut first: Vec<(&str, Package, usize)> = Vec::new();
    for pad in pads {
        let number = pad.number.as_str();
        if !pins.contains(&number) {
            if !pad.package.is_empty() {
                warnings.push(format!(
                    "pad {number:?}: no Pin has its number, so its in-package values ({}) were \
                     dropped",
                    describe(pad.package),
                ));
            }
            continue;
        }
        if let Some((_, kept, seen)) = first.iter_mut().find(|(n, ..)| *n == number) {
            *seen += 1;
            if pad.package != *kept {
                warnings.push(format!(
                    "pad {number:?}, Pad {seen} with that number: its in-package values ({}) \
                     differ from the first Pad's ({}), so the first Pad's were kept",
                    describe(pad.package),
                    describe(*kept),
                ));
            }
            continue;
        }
        first.push((number, pad.package, 1));
        if pad.package.is_empty() {
            continue;
        }
        entries.push(PinPads {
            pin: number.to_owned(),
            pads: None,
            package_length: pad.package.length,
            package_delay: pad.package.delay,
        });
    }
    entries.sort_by(|a, b| a.pin.cmp(&b.pin));
    PinMap {
        pins: entries,
        unconnected: Vec::new(),
    }
}

/// `length 1.2 mm, delay 8.5 ps`, with `none` for an unset value.
fn describe(package: Package) -> String {
    let length = package
        .length
        .map_or_else(|| "none".to_owned(), |l| format!("{} mm", l.mm_exact()));
    let delay = package.delay.map_or_else(
        || "none".to_owned(),
        |d| format!("{} ps", exact_decimal(d, 1_000)),
    );
    format!("length {length}, delay {delay}")
}
