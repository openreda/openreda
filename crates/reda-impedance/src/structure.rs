//! What the solver is given: the Track or pair, its copper, the solder mask over it, any
//! same-Layer reference copper beside it, and the Dielectrics and Reference Layers below
//! and above it. All lengths are in mm.

use reda_model::geom::Nm;
use reda_model::{CopperEntry, SolderMask};

use crate::material::Material;

/// How wide the reference copper beside a coplanar Track is modelled on each side, mm.
pub const SIDE_COPPER: f64 = 5.0;

/// A length in mm.
pub fn mm(length: Nm) -> f64 {
    length.0 as f64 / 1e6
}

/// One Dielectric sheet: its thickness and its Dk at the frequency being quoted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sheet {
    pub thickness: f64,
    pub dk: f64,
}

/// What lies on one side of the Track, nearest sheet first.
///
/// With `reference`, a solid Reference Layer lies beyond the last sheet. Without, the last
/// sheet meets air.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Side {
    pub sheets: Vec<Sheet>,
    pub reference: bool,
}

impl Side {
    /// Sheets ending in a Reference Layer.
    pub fn to_reference(sheets: impl Into<Vec<Sheet>>) -> Self {
        Self {
            sheets: sheets.into(),
            reference: true,
        }
    }

    /// Sheets ending in air. With none, the Track is on the surface.
    pub fn open(sheets: impl Into<Vec<Sheet>>) -> Self {
        Self {
            sheets: sheets.into(),
            reference: false,
        }
    }

    pub(crate) fn height(&self) -> f64 {
        self.sheets.iter().map(|s| s.thickness).sum()
    }
}

/// One Track, or an edge-coupled pair of equal Tracks with `gap` between their edges.
///
/// Widths and gaps are measured on the wide face of the copper, W1, which is what a Track
/// stores and the Gerbers carry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tracks {
    Single { width: f64 },
    Pair { width: f64, gap: f64 },
}

impl Tracks {
    pub fn width(self) -> f64 {
        match self {
            Self::Single { width } | Self::Pair { width, .. } => width,
        }
    }
}

/// The copper's cross-section: a trapezoid whose wide face is W1 and narrow face
/// W2 = W1 − 2 × `factor` × copper thickness (the Stackup's `etch`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Etch {
    /// `0.5 × (W1 − W2) / T`; 0 is a rectangle.
    pub factor: f64,
    /// The narrow face, not the wide one, lies on the copper's base.
    pub inverted: bool,
}

impl Etch {
    pub const RECTANGLE: Self = Self {
        factor: 0.0,
        inverted: false,
    };

    /// A Stackup copper entry's `etch` (thousandths) and `etch_inverted`.
    pub fn from_stackup(copper: &CopperEntry) -> Self {
        Self {
            factor: f64::from(copper.etch) / 1e3,
            inverted: copper.etch_inverted,
        }
    }
}

/// Solder mask over a surface Track: `thickness` over bare laminate, `over_copper` over
/// the copper's top face and down its sides, and its Dk at the frequency being quoted.
///
/// The mask fills everything between the laminate and the higher of its surface over
/// laminate and the copper's outline grown by `over_copper`, so it fills a gap narrower
/// than twice that and the space under the overhang of inverted copper.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mask {
    pub thickness: f64,
    pub over_copper: f64,
    pub dk: f64,
}

impl Mask {
    /// One side's Stackup mask entry, with its Dk at `frequency`, Hz, through the wideband
    /// Debye model.
    pub fn from_stackup(mask: &SolderMask, frequency: f64) -> Self {
        Self {
            thickness: mm(mask.thickness),
            over_copper: mm(mask.thickness_over_copper),
            dk: Material::from_mask(mask).dk_at(frequency),
        }
    }
}

/// A cross-section to solve.
///
/// The Track's base lies on the first sheet of `below`. Its copper, `thickness` thick plus
/// any `finish`, rises into the first sheet of `above`, which fills round it: a sheet's
/// `thickness` is the clear gap between copper faces, as in the Stackup. With no sheet
/// above, the copper stands in air, or under `mask`.
#[derive(Clone, Debug, PartialEq)]
pub struct Structure {
    pub tracks: Tracks,
    /// The copper thickness, which `etch` is measured against.
    pub thickness: f64,
    pub etch: Etch,
    /// Surface finish thickness added to the copper's height; 0 for none.
    pub finish: f64,
    /// Solder mask over the Track. Only a Track with nothing above it can have one.
    pub mask: Option<Mask>,
    /// Coplanar: the gap from each outer Track edge to same-Layer reference copper,
    /// modelled [`SIDE_COPPER`] wide on each side. A coplanar Track needs no Reference
    /// Layer.
    pub coplanar: Option<f64>,
    pub below: Side,
    pub above: Side,
}

/// Why a [`Structure`] cannot be solved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    /// Neither side ends in a Reference Layer, and there is no coplanar copper.
    NoReference,
    /// A width, gap, thickness, etch or Dk is not finite, or not positive where it must
    /// be, or the etch leaves no narrow face.
    Dimension,
    /// A side ends in a Reference Layer with no Dielectric between it and the Track.
    TouchesReference,
    /// Solder mask on a Track that has a sheet or a Reference Layer above it.
    MaskNotOnSurface,
    /// The dimension to solve is not in the structure: a gap needs a pair, a side gap
    /// coplanar copper.
    NoDimension,
}

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoReference => "no Reference Layer on either side and no coplanar copper",
            Self::Dimension => "a dimension or Dk out of range",
            Self::TouchesReference => "the Track touches a Reference Layer",
            Self::MaskNotOnSurface => "solder mask on a Track that is not on the surface",
            Self::NoDimension => "the structure has no such dimension to solve",
        })
    }
}

impl std::error::Error for Invalid {}

impl Structure {
    /// Rectangular copper with no finish, no mask and no coplanar copper.
    pub fn new(tracks: Tracks, thickness: f64, below: Side, above: Side) -> Self {
        Self {
            tracks,
            thickness,
            etch: Etch::RECTANGLE,
            finish: 0.0,
            mask: None,
            coplanar: None,
            below,
            above,
        }
    }

    pub fn with_etch(mut self, etch: Etch) -> Self {
        self.etch = etch;
        self
    }

    pub fn with_finish(mut self, finish: f64) -> Self {
        self.finish = finish;
        self
    }

    pub fn with_mask(mut self, mask: Mask) -> Self {
        self.mask = Some(mask);
        self
    }

    pub fn with_coplanar(mut self, side_gap: f64) -> Self {
        self.coplanar = Some(side_gap);
        self
    }

    pub(crate) fn check(&self) -> Result<(), Invalid> {
        let positive = |x: f64| x.is_finite() && x > 0.0;
        let non_negative = |x: f64| x.is_finite() && x >= 0.0;
        let width_ok = match self.tracks {
            Tracks::Single { width } => positive(width),
            Tracks::Pair { width, gap } => positive(width) && positive(gap),
        };
        let dk_ok = |dk: f64| dk.is_finite() && dk >= 1.0;
        let sheets_ok = self
            .below
            .sheets
            .iter()
            .chain(&self.above.sheets)
            .all(|s| positive(s.thickness) && dk_ok(s.dk));
        let copper_ok = non_negative(self.thickness)
            && non_negative(self.finish)
            && non_negative(self.etch.factor)
            && width_ok
            && self.tracks.width() - 2.0 * self.run() > 0.0;
        let mask_ok = self
            .mask
            .is_none_or(|m| positive(m.thickness) && positive(m.over_copper) && dk_ok(m.dk));
        let side_ok = self.coplanar.is_none_or(positive);
        if !(width_ok && sheets_ok && copper_ok && mask_ok && side_ok) {
            return Err(Invalid::Dimension);
        }
        if !self.below.reference && !self.above.reference && self.coplanar.is_none() {
            return Err(Invalid::NoReference);
        }
        if [&self.below, &self.above]
            .iter()
            .any(|side| side.reference && side.sheets.is_empty())
        {
            return Err(Invalid::TouchesReference);
        }
        if self.mask.is_some() && (self.above.reference || !self.above.sheets.is_empty()) {
            return Err(Invalid::MaskNotOnSurface);
        }
        Ok(())
    }

    /// The copper's height: its thickness and any finish.
    pub(crate) fn height(&self) -> f64 {
        self.thickness + self.finish
    }

    /// How far each side of the copper runs in from the wide face to the narrow one.
    pub(crate) fn run(&self) -> f64 {
        self.etch.factor * self.thickness
    }

    /// Whether there is a Reference Layer, which the lower one's image stands for.
    pub(crate) fn has_plane(&self) -> bool {
        self.below.reference || self.above.reference
    }

    /// The height of the Track's base over the bottom of `below`.
    pub(crate) fn base(&self) -> f64 {
        self.below.height()
    }

    /// The top of `above`, or of the mask, from the bottom of `below`; the base when
    /// nothing is above.
    pub(crate) fn top(&self) -> f64 {
        if !self.above.sheets.is_empty() {
            self.base() + self.height() + self.above.height()
        } else if let Some(m) = self.mask {
            self.base() + m.thickness.max(self.height() + m.over_copper)
        } else {
            self.base()
        }
    }
}
