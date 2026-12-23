//! A Dielectric's Dk and Df across frequency, by the wideband Debye model of Djordjevic,
//! Biljić, Likar-Smiljanić and Sarkar, "Wideband frequency-domain characterization of FR-4
//! and time-domain causality", IEEE Trans. EMC 43(4), 2001.
//!
//! The complex permittivity is ε(f) = ε∞ + A ln((f2 + jf) / (f1 + jf)), with the corner
//! frequencies f1 = 1 kHz and f2 = 1 THz the field-solver prototype used.
//! One measured pair, Dk and Df at the test frequency, fixes A and ε∞. Between the corners
//! Df is nearly constant and Dk falls by the same amount each decade.

use reda_model::{DielectricEntry, SolderMask};

use crate::structure::Sheet;

/// The model's lower corner frequency, Hz.
const F1: f64 = 1e3;
/// The model's upper corner frequency, Hz.
const F2: f64 = 1e12;

/// A Dielectric as the Stackup stores it: Dk and Df measured at one frequency.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub dk: f64,
    pub df: f64,
    /// Hz.
    pub test_frequency: f64,
}

impl Material {
    /// The test frequency taken when the Stackup gives none, Hz.
    pub const DEFAULT_TEST_FREQUENCY: f64 = 1e9;

    /// `test_frequency` in Hz; `None` is taken as 1 GHz.
    pub fn new(dk: f64, df: f64, test_frequency: Option<f64>) -> Self {
        Self {
            dk,
            df,
            test_frequency: test_frequency.unwrap_or(Self::DEFAULT_TEST_FREQUENCY),
        }
    }

    /// A Stackup Dielectric, or `None` when it has no Dk. A missing Df is taken as 0, a
    /// Dk that does not change with frequency.
    pub fn from_dielectric(d: &DielectricEntry) -> Option<Self> {
        Some(Self::new(
            milli(d.dk?),
            micro(d.df.unwrap_or(0)),
            d.test_frequency.map(|f| f as f64),
        ))
    }

    /// One side's solder mask.
    pub fn from_mask(m: &SolderMask) -> Self {
        Self::new(milli(m.dk), micro(m.df), m.test_frequency.map(|f| f as f64))
    }

    /// The model's slope, A, and ε∞.
    fn fit(&self) -> (f64, f64) {
        let a = self.dk * self.df / loss(self.test_frequency);
        (a, self.dk - a * spread(self.test_frequency))
    }

    /// Dk at `frequency`, Hz.
    pub fn dk_at(&self, frequency: f64) -> f64 {
        if self.df == 0.0 {
            return self.dk;
        }
        let (a, inf) = self.fit();
        inf + a * spread(frequency)
    }

    /// Df at `frequency`, Hz.
    pub fn df_at(&self, frequency: f64) -> f64 {
        let (a, _) = self.fit();
        a * loss(frequency) / self.dk_at(frequency)
    }
}

/// Re ln((f2 + jf) / (f1 + jf)).
fn spread(f: f64) -> f64 {
    0.5 * ((F2 * F2 + f * f) / (F1 * F1 + f * f)).ln()
}

/// −Im ln((f2 + jf) / (f1 + jf)), positive.
fn loss(f: f64) -> f64 {
    (f / F1).atan() - (f / F2).atan()
}

fn milli(v: u32) -> f64 {
    f64::from(v) / 1e3
}

fn micro(v: u32) -> f64 {
    f64::from(v) / 1e6
}

impl Sheet {
    /// A sheet of `material`, `thickness` mm thick, with its Dk at `frequency`, Hz.
    pub fn of(thickness: f64, material: &Material, frequency: f64) -> Self {
        Self {
            thickness,
            dk: material.dk_at(frequency),
        }
    }
}
