//! Two-terminal rectangular chips (resistors, capacitors, inductors), 0201 to 2512.
//!
//! Zero orientation: the body lies along x with terminal 1 on the left.

use reda_command::{CommandError, Kind, Length, Meta};
use reda_model::Uuid;
use reda_model::geom::{Nm, Point};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::bodies::{self, PlannedBody};
use super::ipc::{self, Goals, Tol};
use super::sections::{
    Applies, GoalsParams, OutputsParams, PadsParams, SmdResolved, TolerancesParams,
};
use super::{FootprintFamily, FootprintPlan, Target, TolParam, hundredths};
use crate::generate::pattern::{Body, PadSpec, Resolved, polarity_mark, side_lines};

pub struct Chip;

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChipParams {
    /// The registered Library to write the Footprint into.
    pub library: Uuid,
    /// The Footprint's name. Omitted, it gets its IPC-7351 name, such as `RESC1608X55N`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The Footprint's description. Omitted, it gets one naming the package and density.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// A standard EIA size, with typical body dimensions. Give `size` or `dimensions`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<ChipSize>,
    /// The body dimensions from a datasheet, for a chip of no standard size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<ChipDimensions>,
    /// What the chip is, which sets the name prefix (`RESC`, `CAPC`, `INDC`).
    #[serde(default)]
    pub class: ChipClass,
    /// Mark terminal 1 with a Silkscreen bar beyond its Pad, for a polarised chip such
    /// as a tantalum capacitor. Off by default.
    #[serde(default)]
    pub polarity_mark: bool,
    /// The least standoff: the gap under the case, above the board surface. None by
    /// default.
    #[serde(default = "super::bodies::no_standoff")]
    pub standoff: Length,
    #[serde(default)]
    pub goals: GoalsParams,
    #[serde(default)]
    pub tolerances: TolerancesParams,
    #[serde(default)]
    pub pads: PadsParams,
    #[serde(default)]
    pub outputs: OutputsParams,
}

/// A chip's body dimensions.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChipDimensions {
    /// The body length, terminal end to terminal end.
    pub length: TolParam,
    /// The body width.
    pub width: TolParam,
    /// The length of each terminal along the body.
    pub terminal: TolParam,
    /// The greatest body height.
    pub height: Length,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChipClass {
    #[default]
    Resistor,
    Capacitor,
    Inductor,
}

impl ChipClass {
    /// The body's Material: a capacitor's is ceramic, a resistor's (its coat) and an
    /// inductor's black.
    fn material(self) -> reda_model::Material {
        match self {
            ChipClass::Capacitor => bodies::CERAMIC,
            ChipClass::Resistor | ChipClass::Inductor => bodies::BLACK_PLASTIC,
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            ChipClass::Resistor => "RESC",
            ChipClass::Capacitor => "CAPC",
            ChipClass::Inductor => "INDC",
        }
    }

    fn noun(self) -> &'static str {
        match self {
            ChipClass::Resistor => "Chip resistor",
            ChipClass::Capacitor => "Chip capacitor",
            ChipClass::Inductor => "Chip inductor",
        }
    }
}

/// A standard chip size by its imperial (EIA) code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub enum ChipSize {
    #[serde(rename = "0201")]
    S0201,
    #[serde(rename = "0402")]
    S0402,
    #[serde(rename = "0603")]
    S0603,
    #[serde(rename = "0805")]
    S0805,
    #[serde(rename = "1206")]
    S1206,
    #[serde(rename = "1210")]
    S1210,
    #[serde(rename = "1812")]
    S1812,
    #[serde(rename = "2010")]
    S2010,
    #[serde(rename = "2512")]
    S2512,
}

/// A standard size's typical body: imperial code, metric code, length, width, terminal
/// length, greatest height (mm).
struct Standard {
    imperial: &'static str,
    metric: &'static str,
    length: Tol,
    width: Tol,
    terminal: Tol,
    height: Nm,
}

const fn standard(
    imperial: &'static str,
    metric: &'static str,
    length: (f64, f64),
    width: (f64, f64),
    terminal: (f64, f64),
    height: f64,
) -> Standard {
    Standard {
        imperial,
        metric,
        length: Tol::mm(length.0, length.1),
        width: Tol::mm(width.0, width.1),
        terminal: Tol::mm(terminal.0, terminal.1),
        height: ipc::mm(height),
    }
}

impl ChipSize {
    /// Typical thick-film chip dimensions, as most manufacturers publish them.
    fn standard(self) -> Standard {
        match self {
            ChipSize::S0201 => standard(
                "0201",
                "0603",
                (0.57, 0.63),
                (0.27, 0.33),
                (0.10, 0.20),
                0.26,
            ),
            ChipSize::S0402 => standard(
                "0402",
                "1005",
                (0.95, 1.05),
                (0.45, 0.55),
                (0.15, 0.35),
                0.40,
            ),
            ChipSize::S0603 => standard(
                "0603",
                "1608",
                (1.45, 1.75),
                (0.65, 0.95),
                (0.10, 0.50),
                0.55,
            ),
            ChipSize::S0805 => standard(
                "0805",
                "2012",
                (1.80, 2.20),
                (1.05, 1.45),
                (0.20, 0.60),
                0.60,
            ),
            ChipSize::S1206 => standard(
                "1206",
                "3216",
                (3.00, 3.40),
                (1.40, 1.80),
                (0.25, 0.75),
                0.65,
            ),
            ChipSize::S1210 => standard(
                "1210",
                "3225",
                (3.00, 3.40),
                (2.30, 2.70),
                (0.25, 0.75),
                0.65,
            ),
            ChipSize::S1812 => standard(
                "1812",
                "4532",
                (4.30, 4.70),
                (3.00, 3.40),
                (0.25, 0.75),
                0.65,
            ),
            ChipSize::S2010 => standard(
                "2010",
                "5025",
                (4.80, 5.20),
                (2.30, 2.70),
                (0.35, 0.85),
                0.65,
            ),
            ChipSize::S2512 => standard(
                "2512",
                "6332",
                (6.15, 6.55),
                (3.00, 3.40),
                (0.35, 0.85),
                0.65,
            ),
        }
    }
}

impl FootprintFamily for Chip {
    const META: Meta = Meta {
        id: "library.footprint.generate.chip",
        title: "Generate Chip Footprint",
        description: "Generates an IPC-7351 Footprint for a two-terminal \
                      rectangular chip (resistor, capacitor or inductor) of a standard size \
                      from 0201 to 2512, or of the body `dimensions` given, writes it into a \
                      registered Library and runs the Library check on it. `goals.density` \
                      picks the IPC density level, Nominal by default.",
        category: "library",
        icon: "footprint_generate",
        kind: Kind::File,
    };
    type Params = ChipParams;

    fn target(p: &ChipParams) -> Target {
        Target {
            library: p.library,
            name: p.name.clone(),
            description: p.description.clone(),
        }
    }

    fn resolve_package(p: &ChipParams) -> Result<ChipParams, CommandError> {
        let Some(size) = p.size else {
            return Ok(p.clone());
        };
        let s = size.standard();
        Ok(ChipParams {
            size: None,
            dimensions: Some(ChipDimensions {
                length: TolParam::of(s.length),
                width: TolParam::of(s.width),
                terminal: TolParam::of(s.terminal),
                height: Length(s.height),
            }),
            ..p.clone()
        })
    }

    fn plan(p: &ChipParams) -> Result<FootprintPlan, CommandError> {
        let (length, width, terminal, height, size) = match (p.size, p.dimensions) {
            (Some(size), None) => {
                let s = size.standard();
                (s.length, s.width, s.terminal, s.height, Some(s))
            }
            (None, Some(d)) => (
                d.length.tol("/dimensions/length")?,
                d.width.tol("/dimensions/width")?,
                d.terminal.tol("/dimensions/terminal")?,
                d.height.nm(),
                None,
            ),
            (Some(_), Some(_)) => {
                return Err(CommandError::invalid_params(
                    "/dimensions",
                    "give `size` or `dimensions`, not both",
                ));
            }
            (None, None) => {
                return Err(CommandError::invalid_params(
                    "/size",
                    "give a standard `size` or the body `dimensions`",
                ));
            }
        };
        let smd = p.smd();
        smd.check(Applies::default())?;
        let density = p.goals.density;
        let goals = smd.goals(Goals::chip(length, width, density));
        let span = ipc::span(length, terminal, goals)
            .map_err(|why| CommandError::invalid_params("/dimensions/terminal", why))?;
        let span = smd.span(span, false)?;
        let pad_width = smd.pad_width(ipc::pad_width(width, goals));
        let (cl, cs) = ipc::tolerances(length, terminal, goals);
        let resolved = Resolved::Smd(SmdResolved {
            goals,
            tolerances: (cl, cs, ipc::width_tolerance(width, goals)),
            span,
            y: None,
            pad_width,
            exposed_pad: None,
        });
        let offset = span.pad_offset();
        let spec = |number: &str, x: i64| {
            PadSpec::smd(
                number,
                Point::new(Nm(x), Nm(0)),
                span.pad_length(),
                pad_width,
            )
        };
        let code = match &size {
            Some(s) => s.metric.to_owned(),
            None => format!(
                "{:02}{:02}",
                (length.nominal().0 + 50_000) / 100_000,
                (width.nominal().0 + 50_000) / 100_000
            ),
        };
        let name = format!(
            "{}{code}X{}{}",
            p.class.prefix(),
            hundredths(height),
            density.letter()
        );
        let description = match &size {
            Some(s) => format!(
                "{}, {} ({} metric), IPC-7351 {}",
                p.class.noun(),
                s.imperial,
                s.metric,
                density.title()
            ),
            None => format!(
                "{}, {code} metric, IPC-7351 {}",
                p.class.noun(),
                density.title()
            ),
        };
        let pad_specs = vec![spec("1", -offset.0), spec("2", offset.0)];
        let finish = smd.finish();
        let silk = finish.silkscreen_width;
        let mut silkscreen = match p.polarity_mark {
            true => polarity_mark(&pad_specs[0], Nm(width.max.0 / 2), silk),
            false => vec![],
        };
        silkscreen.extend(side_lines(
            &pad_specs[0],
            Nm(width.max.0 / 2 + silk.0 / 2),
            Nm(length.max.0 / 2),
            &finish,
        ));
        let standoff = p.standoff.nm();
        bodies::check_standoff(standoff, height)?;
        let (half, cap) = (length.nominal().0 / 2, terminal.nominal().0);
        if 2 * cap >= 2 * half {
            return Err(CommandError::invalid_params(
                "/dimensions/terminal",
                "the terminals leave no body between them",
            ));
        }
        let w = width.nominal().0 / 2;
        let block = |pin: Option<&str>, x0: i64, x1: i64, material| PlannedBody {
            pin: pin.map(str::to_owned),
            outline: bodies::rect(x0, -w, x1, w),
            bottom: standoff,
            top: height,
            material,
        };
        let inner = half - cap;
        let planned = vec![
            block(None, -inner, inner, p.class.material()),
            block(Some("1"), -half, -inner, bodies::TIN),
            block(Some("2"), inner, half, bodies::TIN),
        ];
        Ok(FootprintPlan {
            name,
            description,
            pad_specs,
            bodies: planned,
            body: Body {
                nominal: (length.nominal(), width.nominal()),
                max: (length.max, width.max),
                chamfered: false,
            },
            silkscreen,
            courtyard_excess: goals.courtyard,
            height: Some(height),
            warnings: vec![],
            finish,
            resolved,
        })
    }
}
