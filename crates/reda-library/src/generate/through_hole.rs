//! Through-hole packages: DIP, and 1×N and 2×N pin headers and sockets.
//!
//! The hole is the lead's greatest diagonal plus 0.20 mm and the Pad the hole plus twice
//! a 0.25 mm annular allowance, the IPC-2222 / IPC-7251 Nominal (level B) values, each
//! rounded up to the 0.05 mm grid. Where that Pad would come closer than 0.25 mm to its
//! neighbour, as on 1.27 mm headers, it is shrunk, keeping at least a 0.10 mm ring.
//! Pin 1's Pad is square, the others round.
//!
//! Through-hole families stay at level B: the IPC sources REDA follows give no other
//! through-hole levels. Their names take the published through-hole form, ending in `B`;
//! the sources give examples rather than a rule, so the reading of each field is REDA's.
//!
//! Zero orientation: pin 1 at the upper left.

use reda_command::{CommandError, Kind, Length, Meta};
use reda_model::Uuid;
use reda_model::geom::{Nm, Point};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::bodies::{self, LeadAt, PlannedBody, Toward};
use super::gull_wing::{self, Side};
use super::ipc::{self, Tol};
use super::pattern::{
    Body, Finish, FootprintPlan, LandKind, PadSpec, Resolved, SILKSCREEN_CLEARANCE, check_absent,
    clip_silkscreen, rectangle, remove_absent,
};
use super::sections::{OutputsParams, ThPadsParams, ThResolved, ThTolerancesParams, check_outputs};
use super::{FootprintFamily, Target, TolParam, hundredths};

/// Added to the lead's greatest diagonal for the hole.
pub const HOLE_ALLOWANCE: Nm = Nm(200_000);
/// Added to the hole for the Pad: twice the annular ring.
pub const LAND_ALLOWANCE: Nm = Nm(500_000);
/// The least copper gap between neighbouring Pads.
pub const MIN_LAND_GAP: Nm = Nm(250_000);
/// The least annular ring.
pub const MIN_ANNULAR_RING: Nm = Nm(100_000);
/// The courtyard excess around a through-hole part.
pub const COURTYARD_EXCESS: Nm = Nm(250_000);

/// A rectangular lead's width and thickness, each as least and greatest.
#[derive(Clone, Copy, Debug)]
struct LeadSection {
    width: Tol,
    thickness: Tol,
}

impl LeadSection {
    const fn mm(width: (f64, f64), thickness: (f64, f64)) -> LeadSection {
        LeadSection {
            width: Tol::mm(width.0, width.1),
            thickness: Tol::mm(thickness.0, thickness.1),
        }
    }

    /// The hole and Pad diameters for this lead with neighbours `pitch` away, or as
    /// `pads` overrides them.
    fn hole_and_pad(self, pitch: Nm, pads: &ThPadsParams) -> Result<(Nm, Nm), CommandError> {
        for (field, value) in [("/pads/hole", pads.hole), ("/pads/diameter", pads.diameter)] {
            if value.is_some_and(|v| v.nm().0 <= 0) {
                return Err(CommandError::invalid_params(
                    field,
                    "the value must be greater than zero",
                ));
            }
        }
        let (w, t) = (self.width.max.0 as f64, self.thickness.max.0 as f64);
        let diagonal = (w * w + t * t).sqrt().ceil() as i64;
        let hole = pads.hole.map_or_else(
            || ipc::round_up(Nm(diagonal + HOLE_ALLOWANCE.0)),
            Length::nm,
        );
        let spec = match pads.diameter {
            Some(diameter) => {
                if diameter.nm() <= hole {
                    return Err(CommandError::invalid_params(
                        "/pads/diameter",
                        "the Pad must be larger than its hole",
                    ));
                }
                return Ok((hole, diameter.nm()));
            }
            None => ipc::round_up(Nm(hole.0 + LAND_ALLOWANCE.0))
                .min(ipc::round_down(Nm(pitch.0 - MIN_LAND_GAP.0))),
        };
        if spec.0 < hole.0 + 2 * MIN_ANNULAR_RING.0 {
            return Err(CommandError::invalid_params(
                "/pitch",
                "the pitch leaves no room for a Pad around the hole",
            ));
        }
        Ok((hole, spec))
    }
}

/// A round Pad, square for pin 1.
fn spec(number: usize, at: Point, diameter: Nm, drill: Nm) -> PadSpec {
    PadSpec {
        number: number.to_string(),
        at,
        width: diameter,
        height: diameter,
        kind: LandKind::ThroughHole {
            drill,
            square: number == 1,
        },
    }
}

/// The distance from a Pad's centre at which Silkscreen centre lines `width` wide may
/// run.
fn silkscreen_offset(diameter: Nm, width: Nm) -> i64 {
    diameter.0 / 2 + SILKSCREEN_CLEARANCE.0 + width.0 / 2
}

/// The courtyard excess, or its override.
fn courtyard_excess(tolerances: &ThTolerancesParams) -> Result<Nm, CommandError> {
    match tolerances.courtyard_excess {
        Some(excess) if excess.nm().0 < 0 => Err(CommandError::invalid_params(
            "/tolerances/courtyard_excess",
            "the value must not be negative",
        )),
        Some(excess) => Ok(excess.nm()),
        None => Ok(COURTYARD_EXCESS),
    }
}

/// MS-001 / MS-011 DIP leads.
const DIP_LEAD: LeadSection = LeadSection::mm((0.36, 0.56), (0.20, 0.36));
const DIP_PITCH: Nm = ipc::mm(2.54);
/// The greatest seated height (A), 0.210 in.
const DIP_HEIGHT: Nm = ipc::mm(5.33);

pub struct Dip;

/// A DIP's body dimensions, with the JEDEC letters in brackets.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DipDimensions {
    /// The body length along the rows (D).
    pub body_length: TolParam,
    /// The body width between the rows, without the leads (E1).
    pub body_width: TolParam,
    /// The greatest seated height (A).
    pub height: Length,
}

/// A DIP body: its length (y) and width (x), and its greatest height.
struct DipBody {
    length: Tol,
    width: Tol,
    height: Nm,
}

impl DipParams {
    fn row_spacing(&self) -> Nm {
        if self.wide {
            ipc::mm(15.24)
        } else {
            ipc::mm(7.62)
        }
    }

    /// The body: `dimensions`, or the standard one.
    fn body(&self) -> Result<DipBody, CommandError> {
        let body = match self.dimensions {
            Some(d) => {
                let height = d.height.nm();
                if height.0 <= 0 {
                    return Err(CommandError::invalid_params(
                        "/dimensions/height",
                        "the dimension must be greater than zero",
                    ));
                }
                DipBody {
                    length: d.body_length.tol("/dimensions/body_length")?,
                    width: d.body_width.tol("/dimensions/body_width")?,
                    height,
                }
            }
            None => {
                // A typical body is as long as its leads take: half the count times the
                // pitch.
                let length = Nm(self.pins as i64 / 2 * DIP_PITCH.0);
                DipBody {
                    length: Tol {
                        min: length,
                        max: length,
                    },
                    width: if self.wide {
                        Tol::mm(12.32, 14.73)
                    } else {
                        Tol::mm(6.10, 7.11)
                    },
                    height: DIP_HEIGHT,
                }
            }
        };
        if body.width.max >= self.row_spacing() {
            return Err(CommandError::invalid_params(
                "/dimensions/body_width",
                "the body must fit between the lead rows",
            ));
        }
        Ok(body)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DipParams {
    /// The registered Library to write the Footprint into.
    pub library: Uuid,
    /// The Footprint's name. Omitted, it is
    /// `DIP<row spacing>W<lead width>P<pitch>L<body length>H<height>Q<pins>B`, such as
    /// `DIP762W46P254L1016H533Q8B`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The Footprint's description. Omitted, it gets one naming the package and density.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The number of leads: even, 4 to 64.
    pub pins: usize,
    /// Rows 15.24 mm (600 mil, JEDEC MS-011) apart instead of 7.62 mm (300 mil, MS-001).
    #[serde(default)]
    pub wide: bool,
    /// The body's dimensions. Omitted, JEDEC MS-001's (MS-011's when `wide`): E1 6.10–7.11
    /// mm (12.32–14.73 mm), A 5.33 mm, and a body as long as its leads take, half the
    /// count times the pitch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<DipDimensions>,
    /// Lead positions left without a Pad, by number; the other Pads keep their numbers.
    #[serde(default)]
    pub absent_pins: Vec<u32>,
    /// Chamfer the Assembly outline's corner at pin 1. On by default.
    #[serde(default = "super::sections::yes")]
    pub chamfer: bool,
    /// The least standoff: the gap under the case, above the board surface. JEDEC
    /// MS-001's least, 0.38 mm (0.015 in), by default.
    #[serde(default = "super::bodies::dip_standoff")]
    pub standoff: Length,
    #[serde(default)]
    pub tolerances: ThTolerancesParams,
    #[serde(default)]
    pub pads: ThPadsParams,
    #[serde(default)]
    pub outputs: OutputsParams,
}

impl FootprintFamily for Dip {
    const META: Meta = Meta {
        id: "library.footprint.generate.dip",
        title: "Generate DIP Footprint",
        description: "Generates an IPC-7251 Nominal through-hole Footprint for a 2.54 mm \
                      pitch DIP with rows 7.62 or 15.24 mm apart, writes it into a registered \
                      Library and runs the Library check on it.",
        category: "library",
        icon: "footprint_generate",
        kind: Kind::File,
    };
    type Params = DipParams;

    fn target(p: &DipParams) -> Target {
        Target {
            library: p.library,
            name: p.name.clone(),
            description: p.description.clone(),
        }
    }

    fn resolve_package(p: &DipParams) -> Result<DipParams, CommandError> {
        let body = p.body()?;
        Ok(DipParams {
            dimensions: Some(DipDimensions {
                body_length: TolParam::of(body.length),
                body_width: TolParam::of(body.width),
                height: Length(body.height),
            }),
            ..p.clone()
        })
    }

    fn plan(p: &DipParams) -> Result<FootprintPlan, CommandError> {
        if !(4..=64).contains(&p.pins) || !p.pins.is_multiple_of(2) {
            return Err(CommandError::invalid_params(
                "/pins",
                "a DIP needs an even number of 4 to 64 leads",
            ));
        }
        let row_spacing = p.row_spacing();
        let body = p.body()?;
        let standoff = p.standoff.nm();
        bodies::check_standoff(standoff, body.height)?;
        check_absent(&p.absent_pins, p.pins)?;
        check_outputs(&p.outputs)?;
        let finish = Finish::outputs(&p.outputs);
        let silk = finish.silkscreen_width;
        let (hole, diameter) = DIP_LEAD.hole_and_pad(DIP_PITCH, &p.pads)?;
        let x = row_spacing.0 / 2;
        let pad_specs: Vec<PadSpec> = gull_wing::dual_row(p.pins, DIP_PITCH, DIP_LEAD.width)
            .iter()
            .enumerate()
            .map(|(i, lead)| {
                let x = match lead.side {
                    Side::Left => -x,
                    Side::Right => x,
                };
                spec(i + 1, Point::new(Nm(x), lead.y), diameter, hole)
            })
            .collect();
        let outline = rectangle(
            Nm(x - silkscreen_offset(diameter, silk)),
            Nm(body.length.max.0 / 2 + silk.0 / 2),
        );
        let planned = dip_bodies(&body, standoff, &pad_specs);
        let silkscreen = clip_silkscreen(&outline, &pad_specs, silk);
        let excess = courtyard_excess(&p.tolerances)?;
        let mut plan = FootprintPlan {
            name: format!(
                "DIP{}W{}P{}L{}H{}Q{}B",
                hundredths(row_spacing),
                hundredths(DIP_LEAD.width.nominal()),
                hundredths(DIP_PITCH),
                hundredths(body.length.nominal()),
                hundredths(body.height),
                p.pins - p.absent_pins.len()
            ),
            description: format!(
                "DIP-{}, {} mm row spacing, IPC-7251 Nominal",
                p.pins,
                row_spacing.0 as f64 / 1e6
            ),
            pad_specs,
            bodies: planned,
            body: Body {
                nominal: (body.width.nominal(), body.length.nominal()),
                max: (body.width.max, body.length.max),
                chamfered: p.chamfer,
            },
            silkscreen,
            courtyard_excess: excess,
            height: Some(body.height),
            warnings: vec![],
            finish,
            resolved: Resolved::Th(ThResolved {
                courtyard_excess: excess,
                hole,
                diameter,
            }),
        };
        remove_absent(&mut plan, &p.absent_pins);
        Ok(plan)
    }
}

/// A DIP's case and a lead per Pad: each lead from [`bodies::BELOW_BOARD`] up to where
/// it leaves the case, and a shoulder across to the case at that height.
fn dip_bodies(body: &DipBody, standoff: Nm, pad_specs: &[PadSpec]) -> Vec<PlannedBody> {
    let mut out = vec![bodies::case(
        body.width.nominal(),
        body.length.nominal(),
        standoff,
        body.height,
        bodies::BLACK_PLASTIC,
    )];
    let (t, b) = (DIP_LEAD.thickness.nominal(), DIP_LEAD.width.nominal());
    let exit_top = bodies::exit_top(standoff, body.height, t);
    let edge = body.width.nominal().0 / 2;
    for spec in pad_specs {
        let x = spec.at.x.0;
        let pin = LeadAt {
            toward: Toward::Right,
            along: spec.at.y,
            width: b,
        };
        out.push(pin.reach(
            &spec.number,
            x - t.0 / 2,
            x + t.0 / 2,
            (bodies::BELOW_BOARD, exit_top),
            bodies::TIN,
        ));
        let shoulder = LeadAt {
            toward: if x < 0 { Toward::Left } else { Toward::Right },
            ..pin
        };
        out.push(shoulder.reach(
            &spec.number,
            edge,
            x.abs() + t.0 / 2,
            (Nm(exit_top.0 - t.0), exit_top),
            bodies::TIN,
        ));
    }
    out
}

pub struct Header;

/// A header's or socket's housing and height.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HeaderDimensions {
    /// The housing's length along the rows (L).
    pub body_length: Length,
    /// The housing's width across them (T).
    pub body_width: Length,
    /// The housing's height, from the standoff.
    pub body_height: Length,
    /// The greatest height above the board (H): a pin header's post tops, a socket's
    /// housing top.
    pub height: Length,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub enum HeaderPitch {
    /// 2.54 mm (0.1 in), with 0.64 mm square posts.
    #[serde(rename = "2.54")]
    P254,
    /// 1.27 mm (0.05 in), with 0.40 mm square posts.
    #[serde(rename = "1.27")]
    P127,
}

impl HeaderPitch {
    fn pitch(self) -> Nm {
        match self {
            HeaderPitch::P254 => ipc::mm(2.54),
            HeaderPitch::P127 => ipc::mm(1.27),
        }
    }

    /// The usual height of a pin header's housing.
    fn housing(self) -> Nm {
        match self {
            HeaderPitch::P254 => ipc::mm(2.50),
            HeaderPitch::P127 => ipc::mm(1.00),
        }
    }

    /// The typical height of a straight header or socket above the board.
    fn height(self) -> Nm {
        match self {
            HeaderPitch::P254 => ipc::mm(8.50),
            HeaderPitch::P127 => ipc::mm(4.00),
        }
    }

    fn post(self) -> LeadSection {
        match self {
            HeaderPitch::P254 => LeadSection::mm((0.64, 0.64), (0.64, 0.64)),
            HeaderPitch::P127 => LeadSection::mm((0.40, 0.40), (0.40, 0.40)),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HeaderParams {
    /// The registered Library to write the Footprint into.
    pub library: Uuid,
    /// The Footprint's name. Omitted, it is
    /// `HDRV<row span>W<post width>P<pitch>R<rows>L<length>T<width>H<height>B`, such as
    /// `HDRV254W64P254R2L1270T508H850B`, or `SKTV…` for a socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The Footprint's description. Omitted, it gets one naming the package and density.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 1 or 2 rows.
    pub rows: usize,
    /// The pins in each row, 1 to 50.
    pub pins_per_row: usize,
    pub pitch: HeaderPitch,
    /// A socket (female) rather than a pin header (male). The Pads are the same.
    #[serde(default)]
    pub socket: bool,
    /// The housing's dimensions. Omitted, the usual sizes: a pitch per pin each way, 8.50
    /// mm high (4.00 mm at 1.27 mm pitch), a pin header's housing 2.50 mm (1.00 mm) of
    /// it, a socket's all of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<HeaderDimensions>,
    /// Lead positions left without a Pad, by number; the other Pads keep their numbers.
    #[serde(default)]
    pub absent_pins: Vec<u32>,
    /// Chamfer the Assembly outline's corner at pin 1. On by default.
    #[serde(default = "super::sections::yes")]
    pub chamfer: bool,
    /// Mirror-numbered, for a header fitted on the bottom side: pin 1 at the upper right
    /// and the rows swapped, so that the Footprint, mirrored onto the bottom, puts each
    /// Pad where the standard Footprint puts it on top. The name ends in `_Mirrored`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mirrored: bool,
    /// The least standoff: the gap under the case, above the board surface. None by
    /// default.
    #[serde(default = "super::bodies::no_standoff")]
    pub standoff: Length,
    #[serde(default)]
    pub tolerances: ThTolerancesParams,
    #[serde(default)]
    pub pads: ThPadsParams,
    #[serde(default)]
    pub outputs: OutputsParams,
}

impl FootprintFamily for Header {
    const META: Meta = Meta {
        id: "library.footprint.generate.header",
        title: "Generate Header Footprint",
        description: "Generates a through-hole Footprint for a straight 1×N or 2×N pin header \
                      or socket at 2.54 or 1.27 mm pitch, writes it into a registered Library \
                      and runs the Library check on it.",
        category: "library",
        icon: "footprint_generate",
        kind: Kind::File,
    };
    type Params = HeaderParams;

    fn target(p: &HeaderParams) -> Target {
        Target {
            library: p.library,
            name: p.name.clone(),
            description: p.description.clone(),
        }
    }

    fn resolve_package(p: &HeaderParams) -> Result<HeaderParams, CommandError> {
        Ok(HeaderParams {
            dimensions: Some(p.dimensions()),
            ..p.clone()
        })
    }

    fn plan(p: &HeaderParams) -> Result<FootprintPlan, CommandError> {
        if !(1..=2).contains(&p.rows) {
            return Err(CommandError::invalid_params(
                "/rows",
                "a header has 1 or 2 rows",
            ));
        }
        if !(1..=50).contains(&p.pins_per_row) {
            return Err(CommandError::invalid_params(
                "/pins_per_row",
                "a header row has 1 to 50 pins",
            ));
        }
        let pitch = p.pitch.pitch();
        check_absent(&p.absent_pins, p.rows * p.pins_per_row)?;
        check_outputs(&p.outputs)?;
        let finish = Finish::outputs(&p.outputs);
        let silk = finish.silkscreen_width;
        let (hole, diameter) = p.pitch.post().hole_and_pad(pitch, &p.pads)?;
        let (rows, count) = (p.rows as i64, p.pins_per_row as i64);
        // Pins count across the rows first: 1 and 2 side by side at the top, 1 on the left,
        // or on the right when mirror-numbered.
        let side = if p.mirrored { -1 } else { 1 };
        let mut pad_specs = vec![];
        for i in 0..count {
            for r in 0..rows {
                let x = side * (2 * r - (rows - 1)) * pitch.0 / 2;
                let y = ((count - 1) - 2 * i) * pitch.0 / 2;
                let number = (i * rows + r + 1) as usize;
                pad_specs.push(spec(number, Point::new(Nm(x), Nm(y)), diameter, hole));
            }
        }
        let dims = p.dimensions();
        let standoff = p.standoff.nm();
        let height = dims.height.nm();
        for (field, value) in [
            ("body_length", dims.body_length),
            ("body_width", dims.body_width),
            ("body_height", dims.body_height),
            ("height", dims.height),
        ] {
            if value.nm().0 <= 0 {
                return Err(CommandError::invalid_params(
                    &format!("/dimensions/{field}"),
                    "the dimension must be greater than zero",
                ));
            }
        }
        bodies::check_standoff(standoff, height)?;
        let housing_top = Nm(standoff.0 + dims.body_height.nm().0);
        if housing_top > height {
            return Err(CommandError::invalid_params(
                "/dimensions/body_height",
                "the housing must not rise above `height`",
            ));
        }
        let body = (dims.body_width.nm(), dims.body_length.nm());
        let mut planned = vec![bodies::case(
            body.0,
            body.1,
            standoff,
            housing_top,
            bodies::BLACK_PLASTIC,
        )];
        // Gold posts: a pin header's up to `height`, a socket's tails up to the housing.
        let post = p.pitch.post().width.nominal();
        let post_top = if p.socket { standoff } else { height };
        for spec in &pad_specs {
            let at = LeadAt {
                toward: Toward::Right,
                along: spec.at.y,
                width: post,
            };
            planned.push(at.reach(
                &spec.number,
                spec.at.x.0 - post.0 / 2,
                spec.at.x.0 + post.0 / 2,
                (bodies::BELOW_BOARD, post_top),
                bodies::GOLD,
            ));
        }
        // The body's outline, pushed out where it would come too close to the outer Pads,
        // whose centres are `outer` from the middle.
        let outline = |outer: i64, side: Nm| {
            Nm((side.0 / 2 + silk.0 / 2).max(outer + silkscreen_offset(diameter, silk)))
        };
        let silkscreen = clip_silkscreen(
            &rectangle(
                outline((rows - 1) * pitch.0 / 2, body.0),
                outline((count - 1) * pitch.0 / 2, body.1),
            ),
            &pad_specs,
            silk,
        );
        let (prefix, noun) = if p.socket {
            ("SKTV", "Socket")
        } else {
            ("HDRV", "Pin header")
        };
        let excess = courtyard_excess(&p.tolerances)?;
        let (suffix, note) = if p.mirrored {
            ("_Mirrored", ", mirror-numbered for the bottom side")
        } else {
            ("", "")
        };
        let mut plan = FootprintPlan {
            name: format!(
                "{prefix}{}W{}P{}R{rows}L{}T{}H{}B{suffix}",
                hundredths(Nm((rows - 1) * pitch.0)),
                hundredths(p.pitch.post().width.nominal()),
                hundredths(pitch),
                hundredths(body.1),
                hundredths(body.0),
                hundredths(height)
            ),
            description: format!(
                "{noun}, {rows} × {count}, {} mm pitch{note}",
                pitch.0 as f64 / 1e6
            ),
            pad_specs,
            bodies: planned,
            body: Body {
                nominal: body,
                max: body,
                chamfered: p.chamfer,
            },
            silkscreen,
            courtyard_excess: excess,
            height: Some(height),
            warnings: vec![],
            finish,
            resolved: Resolved::Th(ThResolved {
                courtyard_excess: excess,
                hole,
                diameter,
            }),
        };
        remove_absent(&mut plan, &p.absent_pins);
        Ok(plan)
    }
}

impl HeaderParams {
    /// `dimensions`, or the usual ones.
    fn dimensions(&self) -> HeaderDimensions {
        if let Some(d) = self.dimensions {
            return d;
        }
        let pitch = self.pitch.pitch();
        let height = self.pitch.height();
        HeaderDimensions {
            body_length: Length(Nm(self.pins_per_row as i64 * pitch.0)),
            body_width: Length(Nm(self.rows as i64 * pitch.0)),
            body_height: Length(if self.socket {
                Nm(height.0 - self.standoff.nm().0)
            } else {
                self.pitch.housing()
            }),
            height: Length(height),
        }
    }
}
