//! Decimal numbers from KiCad files, read straight into fixed point without floats: lengths
//! in millimetres become nanometres, angles in degrees become millidegrees.

use reda_model::geom::{Millideg, Nm};

/// `text` as an integer count of `10^-decimals` units, rounding half away from zero past
/// the last kept digit. Only plain decimals are accepted: an optional sign, digits and an
/// optional fraction. `None` for anything else, or on overflow.
pub fn fixed(text: &str, decimals: u32) -> Option<i64> {
    let (negative, rest) = match text.as_bytes().first()? {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    let (int, frac) = rest.split_once('.').unwrap_or((rest, ""));
    if int.is_empty() && frac.is_empty() {
        return None;
    }
    if !int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut value: i64 = 0;
    for b in int.bytes() {
        value = value.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
    }
    let mut digits = frac.bytes();
    for _ in 0..decimals {
        let d = digits.next().map_or(0, |b| b - b'0');
        value = value.checked_mul(10)?.checked_add(i64::from(d))?;
    }
    if digits.next().is_some_and(|b| b >= b'5') {
        value = value.checked_add(1)?;
    }
    Some(if negative { -value } else { value })
}

/// Millimetres as nanometres.
pub fn mm(text: &str) -> Option<Nm> {
    fixed(text, 6).map(Nm)
}

/// Degrees as millidegrees.
pub fn degrees(text: &str) -> Option<Millideg> {
    fixed(text, 3).map(Millideg)
}
