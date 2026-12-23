//! The Extruded Bodies a generator makes from its package dimensions:
//! the case, then a lead per pin, each a
//! box raised along Z only. Every box comes from nominal dimensions (the mean of each
//! least and greatest), with Z measured from the board surface.
//!
//! - **Gull-wing and L leads** (SOIC, SSOP, TSSOP, QFP, SOT, molded): a foot box on the
//!   Pad, one lead thickness high, and a shoulder box from the case edge out to the heel
//!   and one thickness past it, up to the case's middle plus half a thickness, where the
//!   lead leaves the case. An L lead whose heel is under the case runs its shoulder out
//!   to the tip.
//! - **Flush terminals** (QFN, DFN): one terminal thickness high, ending at the case
//!   edge, and the exposed pad under the case.
//! - **Through-hole leads** (DIP, header) reach [`BELOW_BOARD`] under the board surface.
//! - Cases are black plastic and leads tin unless the family says otherwise.

use reda_command::{CommandError, Length};
use reda_model::geom::{Nm, Point};
use reda_model::{Body, BodyOutline, ExtrudedBody, Material, NamedMaterial, Uuid};

use super::ipc;

/// How far below the board surface a through-hole lead reaches: a fixed 3 mm, whatever
/// the board's thickness.
pub const BELOW_BOARD: Nm = Nm(-3_000_000);
/// A flush terminal's and an exposed pad's thickness (JEDEC MO-220's A3, 0.20 REF).
pub const TERMINAL_THICKNESS: Nm = Nm(200_000);

pub const TIN: Material = Material::Named(NamedMaterial::Tin);
pub const GOLD: Material = Material::Named(NamedMaterial::Gold);
pub const CERAMIC: Material = Material::Named(NamedMaterial::Ceramic);
pub const BLACK_PLASTIC: Material = Material::BLACK_PLASTIC;

/// One Body a plan makes, before it has a UUID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedBody {
    /// The pin whose lead it is; `None` for the case. A lead of an absent pin goes with
    /// its Pad.
    pub pin: Option<String>,
    pub outline: BodyOutline,
    pub bottom: Nm,
    pub top: Nm,
    pub material: Material,
}

impl PlannedBody {
    pub fn into_body(self, uuid: Uuid) -> Body {
        Body::Extruded(ExtrudedBody {
            uuid,
            outline: self.outline,
            bottom: self.bottom,
            top: self.top,
            material: self.material,
        })
    }
}

/// The rectangle with corners `(x0, y0)` and `(x1, y1)`, counter-clockwise.
pub fn rect(x0: i64, y0: i64, x1: i64, y1: i64) -> BodyOutline {
    let (x0, x1) = (x0.min(x1), x0.max(x1));
    let (y0, y1) = (y0.min(y1), y0.max(y1));
    let p = |x: i64, y: i64| Point::new(Nm(x), Nm(y));
    BodyOutline::Polygon {
        points: vec![p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)],
    }
}

/// The case: `x` × `y` centred on the origin, from `standoff` to `height`.
pub fn case(x: Nm, y: Nm, standoff: Nm, height: Nm, material: Material) -> PlannedBody {
    PlannedBody {
        pin: None,
        outline: rect(-x.0 / 2, -y.0 / 2, x.0 / 2, y.0 / 2),
        bottom: standoff,
        top: height,
        material,
    }
}

/// Which way a lead points, out from the case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toward {
    Left,
    Right,
    Down,
    Up,
}

/// A lead's place: the way it points, its centre along the row of leads, and its width
/// along that row.
#[derive(Clone, Copy, Debug)]
pub struct LeadAt {
    pub toward: Toward,
    pub along: Nm,
    pub width: Nm,
}

impl LeadAt {
    /// The box `from`..`to` out from the centre line of the package, `bottom`..`top`.
    pub fn reach(
        self,
        pin: &str,
        from: i64,
        to: i64,
        z: (Nm, Nm),
        material: Material,
    ) -> PlannedBody {
        let (a0, a1) = (
            self.along.0 - self.width.0 / 2,
            self.along.0 + self.width.0 / 2,
        );
        let outline = match self.toward {
            Toward::Right => rect(from, a0, to, a1),
            Toward::Left => rect(-to, a0, -from, a1),
            Toward::Up => rect(a0, from, a1, to),
            Toward::Down => rect(a0, -to, a1, -from),
        };
        PlannedBody {
            pin: Some(pin.to_owned()),
            outline,
            bottom: z.0,
            top: z.1,
            material,
        }
    }
}

/// A gull-wing or L lead's thickness, which the families' dimensions leave out: typical
/// for the pitch.
pub fn lead_thickness(pitch: Nm) -> Nm {
    if pitch.0 < 1_000_000 {
        Nm(150_000)
    } else if pitch.0 < 2_000_000 {
        Nm(200_000)
    } else {
        Nm(250_000)
    }
}

/// Where a lead `thickness` thick leaves a case from `standoff` to `height`: the top of
/// the lead there, at the case's middle plus half a thickness.
pub fn exit_top(standoff: Nm, height: Nm, thickness: Nm) -> Nm {
    Nm((standoff.0 + height.0) / 2 + thickness.0 / 2)
}

/// A bent lead's foot and shoulder (see the module docs): the tip `tip` out from the
/// centre line, the foot `foot` long, the case edge `edge` out.
pub struct BentLead {
    pub tip: Nm,
    pub foot: Nm,
    pub edge: Nm,
    pub thickness: Nm,
    pub exit_top: Nm,
}

impl BentLead {
    pub fn bodies(&self, pin: &str, at: LeadAt) -> Vec<PlannedBody> {
        let (tip, edge, c) = (self.tip.0, self.edge.0, self.thickness.0);
        let heel = tip - self.foot.0;
        let mut out = vec![at.reach(pin, heel, tip, (Nm(0), self.thickness), TIN)];
        let outer = if heel > edge {
            (heel + c).min(tip)
        } else {
            tip
        };
        if outer > edge {
            out.push(at.reach(pin, edge, outer, (Nm(0), self.exit_top), TIN));
        }
        out
    }
}

/// A flush terminal `length` long, ending at the case edge `edge` out.
pub fn flush_terminal(pin: &str, at: LeadAt, edge: Nm, length: Nm) -> PlannedBody {
    at.reach(
        pin,
        edge.0 - length.0,
        edge.0,
        (Nm(0), TERMINAL_THICKNESS),
        TIN,
    )
}

/// The exposed pad `(length along y, width along x)` under the case, numbered `pin`.
pub fn exposed_pad(pin: usize, exposed: Option<(ipc::Tol, ipc::Tol)>) -> Option<PlannedBody> {
    let (length, width) = exposed?;
    let (x, y) = (width.nominal().0 / 2, length.nominal().0 / 2);
    Some(PlannedBody {
        pin: Some(pin.to_string()),
        outline: rect(-x, -y, x, y),
        bottom: Nm(0),
        top: TERMINAL_THICKNESS,
        material: TIN,
    })
}

/// Refuses a `standoff` that is negative or does not leave the case below `height`.
pub fn check_standoff(standoff: Nm, height: Nm) -> Result<(), CommandError> {
    if standoff.0 < 0 {
        return Err(CommandError::invalid_params(
            "/standoff",
            "the standoff must not be negative",
        ));
    }
    if standoff >= height {
        return Err(CommandError::invalid_params(
            "/standoff",
            "the standoff must be less than the package's height",
        ));
    }
    Ok(())
}

/// The default `standoff` of chip, molded and no-lead packages: none.
pub fn no_standoff() -> Length {
    Length(Nm(0))
}

/// The default `standoff` of gull-wing packages (SOIC, SSOP, TSSOP, SOT, QFP): 0.1 mm.
pub fn gull_wing_standoff() -> Length {
    Length(Nm(100_000))
}

/// The default `standoff` of a DIP: JEDEC MS-001's least A1, 0.015 in.
pub fn dip_standoff() -> Length {
    Length(Nm(381_000))
}
