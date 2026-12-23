//! A value that is wholly a length or wholly a time, set by the unit typed (`"5mm"` or
//! `"50ps"`). It is stored as text with its unit, so the unit typed is kept.

use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::Nm;
use crate::length::exact_decimal;
use crate::units::{UnitError, parse};

/// A unit a [`LengthOrTime`] is typed in, and how many base units (nanometres or
/// femtoseconds) one of it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Unit {
    Nm,
    Um,
    Mm,
    Mil,
    In,
    Fs,
    Ps,
    Ns,
}

impl Unit {
    const ALL: [Unit; 8] = [
        Unit::Nm,
        Unit::Um,
        Unit::Mm,
        Unit::Mil,
        Unit::In,
        Unit::Fs,
        Unit::Ps,
        Unit::Ns,
    ];

    fn name(self) -> &'static str {
        match self {
            Unit::Nm => "nm",
            Unit::Um => "um",
            Unit::Mm => "mm",
            Unit::Mil => "mil",
            Unit::In => "in",
            Unit::Fs => "fs",
            Unit::Ps => "ps",
            Unit::Ns => "ns",
        }
    }

    fn factor(self) -> i64 {
        match self {
            Unit::Nm | Unit::Fs => 1,
            Unit::Um | Unit::Ps => 1_000,
            Unit::Mm | Unit::Ns => 1_000_000,
            Unit::Mil => 25_400,
            Unit::In => 25_400_000,
        }
    }

    fn is_time(self) -> bool {
        matches!(self, Unit::Fs | Unit::Ps | Unit::Ns)
    }

    /// The unit a typed name means; `µm` and `μm` are `um`.
    fn named(name: &str) -> Option<Unit> {
        let name = match name {
            "µm" | "μm" => "um",
            n => n,
        };
        Unit::ALL.into_iter().find(|u| u.name() == name)
    }
}

/// A length in nanometres or a time in femtoseconds, with the unit it was typed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LengthOrTime {
    /// Nanometres for a length, femtoseconds for a time.
    amount: i64,
    unit: Unit,
}

impl LengthOrTime {
    /// Parses a number and a unit: a length in nm, um (µm), mm, mil or in, or a time in fs,
    /// ps or ns. A bare number is refused, since it would be neither. A value that is not a
    /// whole nanometre or femtosecond is refused rather than rounded.
    pub fn parse(text: &str) -> Result<LengthOrTime, UnitError> {
        let trimmed = text.trim();
        let split = trimmed
            .find(|c: char| c.is_alphabetic())
            .unwrap_or(trimmed.len());
        let unit = Unit::named(&trimmed[split..]).ok_or_else(|| {
            UnitError(format!(
                "{text:?} is not a length or a time: give a unit, one of nm, um, mm, mil, in, \
                 fs, ps or ns"
            ))
        })?;
        let table = [
            (unit.name(), i128::from(unit.factor())),
            ("µm", 1_000),
            ("μm", 1_000),
        ];
        let base = if unit.is_time() {
            "femtosecond"
        } else {
            "nanometre"
        };
        let amount = parse(trimmed, &table, "length or time", base)?;
        Ok(LengthOrTime { amount, unit })
    }

    /// The length, for a value typed in a length unit.
    pub fn length(self) -> Option<Nm> {
        (!self.unit.is_time()).then_some(Nm(self.amount))
    }

    /// The time in whole femtoseconds, for a value typed in a time unit.
    pub fn time_fs(self) -> Option<i64> {
        self.unit.is_time().then_some(self.amount)
    }

    pub fn is_time(self) -> bool {
        self.unit.is_time()
    }

    pub fn is_negative(self) -> bool {
        self.amount < 0
    }
}

impl fmt::Display for LengthOrTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let factor = i128::from(self.unit.factor());
        // Parsed from a decimal, the amount over the factor is a finite decimal: scale it
        // up by powers of ten until it divides.
        let mut scale: i128 = 1;
        while (i128::from(self.amount) * scale) % factor != 0 && scale < 10i128.pow(18) {
            scale *= 10;
        }
        let scaled = i64::try_from(i128::from(self.amount) * scale / factor).unwrap_or(i64::MAX);
        write!(
            f,
            "{}{}",
            exact_decimal(scaled, scale as u64),
            self.unit.name()
        )
    }
}

impl Serialize for LengthOrTime {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for LengthOrTime {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<LengthOrTime, D::Error> {
        let text = String::deserialize(deserializer)?;
        LengthOrTime::parse(&text).map_err(de::Error::custom)
    }
}

impl JsonSchema for LengthOrTime {
    fn schema_name() -> Cow<'static, str> {
        "LengthOrTime".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "description": "A length or a time as text with its unit, such as \"5mm\" or \"50ps\": a length in nm, um, mm, mil or in, or a time in fs, ps or ns.",
            "type": "string",
            "pattern": "^\\s*[-+]?[0-9]*\\.?[0-9]*\\s*(nm|um|µm|μm|mm|mil|in|fs|ps|ns)\\s*$"
        })
    }
}
