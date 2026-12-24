//! The scalars of a package:
//! an integer, a reduced fraction, or the bits of a finite binary64. The value is kept as
//! written, so nothing is rounded silently; [`Real::f64`] gives the nearest binary64.

use std::cmp::Ordering;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The most digits a fraction's numerator or denominator can have.
const MAX_DIGITS: usize = 120;

/// An exact real number of a package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Real {
    Int(i64),
    /// `"-5/3"`: reduced, its denominator above one.
    Ratio(Box<str>),
    /// `"f:3ff8000000000000"`: the bits of a finite binary64, its sign of zero included.
    Bits(u64),
}

/// Why a string is not a [`Real`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadReal {
    Syntax,
    TooManyDigits,
    /// A common factor, or a denominator of one.
    NotReduced,
    NotFinite,
}

impl BadReal {
    pub fn reason(self) -> &'static str {
        match self {
            BadReal::Syntax => "is neither a fraction nor `f:` and 16 hex digits",
            BadReal::TooManyDigits => "has more than 120 digits in one part",
            BadReal::NotReduced => "is not a reduced fraction with a denominator above one",
            BadReal::NotFinite => "is not a finite number",
        }
    }
}

impl Real {
    /// The number `text` writes, as a package's string scalars do.
    pub fn parse(text: &str) -> Result<Real, BadReal> {
        if let Some(hex) = text.strip_prefix("f:") {
            let digits =
                hex.len() == 16 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            let bits = (digits.then(|| u64::from_str_radix(hex, 16).ok()).flatten())
                .ok_or(BadReal::Syntax)?;
            return match f64::from_bits(bits).is_finite() {
                true => Ok(Real::Bits(bits)),
                false => Err(BadReal::NotFinite),
            };
        }
        let (_, n, d) = split(text).ok_or(BadReal::Syntax)?;
        if n.len().max(d.len()) > MAX_DIGITS {
            return Err(BadReal::TooManyDigits);
        }
        let (n, d) = (Big::decimal(n), Big::decimal(d));
        if d == Big::one() || gcd(n, d) != Big::one() {
            return Err(BadReal::NotReduced);
        }
        Ok(Real::Ratio(text.into()))
    }

    /// The nearest binary64, ties to even.
    pub fn f64(&self) -> f64 {
        match self {
            Real::Int(i) => *i as f64,
            Real::Bits(bits) => f64::from_bits(*bits),
            Real::Ratio(text) => {
                let Some((negative, n, d)) = split(text) else {
                    return f64::NAN;
                };
                let value = quotient(Big::decimal(n), Big::decimal(d));
                if negative { -value } else { value }
            }
        }
    }

    /// How far the decimal that reads back as [`Real::f64`] may be from the value: zero
    /// for all but a fraction no finite decimal writes, such as 5/3.
    pub fn decimal_error(&self) -> f64 {
        let Real::Ratio(text) = self else {
            return 0.0;
        };
        let Some((_, n, d)) = split(text) else {
            return f64::INFINITY;
        };
        // Only twos and fives divide a power of ten; the more of either is how many
        // decimals the fraction has.
        let mut rest = Big::decimal(d);
        let mut decimals = 0;
        for prime in [2, 5] {
            let mut count = 0;
            while let Some(less) = rest.over(prime) {
                rest = less;
                count += 1;
            }
            decimals = decimals.max(count);
        }
        // Up to 15 digits every decimal is the shortest one for its binary64.
        match rest == Big::one() && n.len() + decimals <= 15 {
            true => 0.0,
            false => self.f64().abs() * f64::EPSILON,
        }
    }

    /// The value when it is written as an integer.
    pub fn int(&self) -> Option<i64> {
        match self {
            Real::Int(i) => Some(*i),
            _ => None,
        }
    }
}

/// The sign and digits of `-?N/D`, neither part with a leading zero.
fn split(text: &str) -> Option<(bool, &str, &str)> {
    let (negative, rest) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (n, d) = rest.split_once('/')?;
    let whole =
        |s: &str| !s.is_empty() && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit());
    (whole(n) && whole(d)).then_some((negative, n, d))
}

impl From<i64> for Real {
    fn from(value: i64) -> Real {
        Real::Int(value)
    }
}

impl Serialize for Real {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Real::Int(i) => s.serialize_i64(*i),
            Real::Ratio(text) => s.serialize_str(text),
            Real::Bits(bits) => s.serialize_str(&format!("f:{bits:016x}")),
        }
    }
}

impl<'de> Deserialize<'de> for Real {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Real, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = Real;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an integer, a reduced fraction or binary64 bits")
            }

            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Real, E> {
                Ok(Real::Int(v))
            }

            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Real, E> {
                (i64::try_from(v).map(Real::Int)).map_err(|_| E::custom("the integer is too large"))
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Real, E> {
                Real::parse(v).map_err(|e| E::custom(format!("{v:?} {}", e.reason())))
            }
        }
        d.deserialize_any(Visitor)
    }
}

/// An unsigned integer, its 32-bit digits lowest first with no zero at the top.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Big(Vec<u32>);

impl Big {
    fn one() -> Big {
        Big(vec![1])
    }

    fn decimal(digits: &str) -> Big {
        let mut out = Vec::new();
        for b in digits.bytes() {
            let mut carry = u64::from(b - b'0');
            for limb in &mut out {
                let v = u64::from(*limb) * 10 + carry;
                *limb = v as u32;
                carry = v >> 32;
            }
            if carry > 0 {
                out.push(carry as u32);
            }
        }
        Big(out)
    }

    /// It divided by `small`, when that leaves nothing over.
    fn over(&self, small: u32) -> Option<Big> {
        let mut left = 0u64;
        let mut out = self.0.clone();
        for limb in out.iter_mut().rev() {
            let v = left << 32 | u64::from(*limb);
            *limb = (v / u64::from(small)) as u32;
            left = v % u64::from(small);
        }
        while out.last() == Some(&0) {
            out.pop();
        }
        (left == 0 && !out.is_empty()).then_some(Big(out))
    }

    fn is_zero(&self) -> bool {
        self.0.is_empty()
    }

    fn bits(&self) -> i32 {
        match self.0.last() {
            Some(top) => self.0.len() as i32 * 32 - top.leading_zeros() as i32,
            None => 0,
        }
    }

    fn even(&self) -> bool {
        self.0.first().is_none_or(|l| l & 1 == 0)
    }

    fn cmp(&self, other: &Big) -> Ordering {
        (self.0.len().cmp(&other.0.len()))
            .then_with(|| self.0.iter().rev().cmp(other.0.iter().rev()))
    }

    /// Takes `other`, which is not larger, off.
    fn subtract(&mut self, other: &Big) {
        let mut borrow = 0i64;
        for (i, limb) in self.0.iter_mut().enumerate() {
            let v = i64::from(*limb) - i64::from(other.0.get(i).copied().unwrap_or(0)) - borrow;
            borrow = i64::from(v < 0);
            *limb = v as u32;
        }
        while self.0.last() == Some(&0) {
            self.0.pop();
        }
    }

    fn halve(&mut self) {
        let mut carry = 0;
        for limb in self.0.iter_mut().rev() {
            let low = *limb & 1;
            *limb = *limb >> 1 | carry << 31;
            carry = low;
        }
        while self.0.last() == Some(&0) {
            self.0.pop();
        }
    }

    fn double(&mut self) {
        let mut carry = 0;
        for limb in &mut self.0 {
            let high = *limb >> 31;
            *limb = *limb << 1 | carry;
            carry = high;
        }
        if carry > 0 {
            self.0.push(carry);
        }
    }
}

/// The greatest common divisor of two positive integers.
fn gcd(mut a: Big, mut b: Big) -> Big {
    let mut twos = 0;
    while a.even() && b.even() {
        a.halve();
        b.halve();
        twos += 1;
    }
    while !a.is_zero() {
        while a.even() {
            a.halve();
        }
        while b.even() {
            b.halve();
        }
        if a.cmp(&b) == Ordering::Less {
            std::mem::swap(&mut a, &mut b);
        }
        a.subtract(&b);
    }
    for _ in 0..twos {
        b.double();
    }
    b
}

/// `n / d` rounded to the nearest binary64, both positive with at most [`MAX_DIGITS`]
/// digits: 64 bits of the quotient by long division, the last one set when anything is
/// left, so the one rounding is the conversion.
fn quotient(mut n: Big, mut d: Big) -> f64 {
    let shift = n.bits() - d.bits();
    for _ in 0..shift.max(0) {
        d.double();
    }
    for _ in 0..(-shift).max(0) {
        n.double();
    }
    let mut q = 0u64;
    for _ in 0..64 {
        q <<= 1;
        if n.cmp(&d) != Ordering::Less {
            n.subtract(&d);
            q |= 1;
        }
        n.double();
    }
    q |= u64::from(!n.is_zero());
    // The quotient's first bit stands for 2^shift, and q has 63 bits after it.
    q as f64 * 2f64.powi(shift - 63)
}
