//! Footprint generators: one Command per package family that computes an IPC-7351
//! Footprint at a chosen density level (through-hole families at level B), writes it into a chosen Library and runs the
//! Library check on it.
//!
//! A family is a [`FootprintFamily`]: its Command metadata, its params, and a pure
//! function from params to a [`FootprintPlan`]. [`Generator`] turns any family into a
//! Command; the courtyard, Assembly outline, text and UUIDs are added the same way for
//! all of them. To add a family, write a module with a `FootprintFamily` impl and add one
//! line to [`register_generators`].
//!
//! Writing to disk is the engine's job: it hands [`register_generators`] a
//! [`FootprintStore`], so this crate stays free of file IO.

mod bodies;
mod chip;
mod gull_wing;
pub mod ipc;
mod molded;
mod no_lead;
mod pattern;
mod qfp;
mod quad;
mod regenerate;
pub mod sections;
mod small_outline;
mod sot;
mod through_hole;

use std::marker::PhantomData;
use std::path::PathBuf;

use reda_command::{Command, CommandError, Context, Length, Meta, Registry, Session};
use reda_model::{
    Footprint, FootprintGenerator, LibraryElement, LibrarySeverities, Part, Symbol, Uuid, Violation,
};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub use chip::{Chip, ChipClass, ChipDimensions, ChipParams, ChipSize};
pub use gull_wing::GullWingDimensions;
pub use ipc::Density;
pub use molded::{Molded, MoldedClass, MoldedDimensions, MoldedPackage, MoldedParams};
pub use no_lead::{Dfn, ExposedPadDimensions, NoLeadDimensions, NoLeadParams, Qfn};
pub use pattern::{Body, FootprintPlan, GeneratorWarning, PadSpec, Resolved, WarningCode};
pub use qfp::{Qfp, QfpDimensions, QfpParams};
pub use quad::Pin1Location;
pub use regenerate::{
    Change, Lost, Regenerate, RegenerateParams, RegeneratePreview, Regenerated,
    regenerate_footprint, still_made,
};
pub use small_outline::{SmallOutlineParams, Soic, SoicParams, Ssop, Tssop};
pub use sot::{Sot, SotPackage, SotParams};
pub use through_hole::{
    Dip, DipDimensions, DipParams, Header, HeaderDimensions, HeaderParams, HeaderPitch,
};

use crate::{Elements, check, check_element_name};
use sections::{Sections, smd_compliant};

/// The [`Sections`] of a surface-mount family's params, and its [`sections::Smd`] view.
macro_rules! smd_sections {
    ($($params:ty),*) => {$(
        impl $params {
            pub(crate) fn smd(&self) -> sections::Smd<'_> {
                sections::Smd {
                    goals: &self.goals,
                    tolerances: &self.tolerances,
                    pads: &self.pads,
                    outputs: &self.outputs,
                }
            }
        }

        impl Sections for $params {
            const IPC_VALUES: &'static [&'static str] = sections::SMD_IPC_VALUES;
            const DERIVED: &'static [&'static str] = sections::SMD_DERIVED;

            fn underived(&self) -> Self {
                let pads = sections::PadsParams {
                    length: None,
                    length_y: None,
                    width: None,
                    spacing: None,
                    spacing_y: None,
                    ..self.pads
                };
                Self { pads, ..self.clone() }
            }

            fn compliant(&self) -> Self {
                let (goals, tolerances, pads) =
                    smd_compliant(&self.goals, &self.pads);
                Self { goals, tolerances, pads, ..self.clone() }
            }

            fn resolved_sections(&self, resolved: Resolved) -> Self {
                let (goals, tolerances, pads) =
                    resolved.smd().sections(&self.goals, &self.pads);
                Self { goals, tolerances, pads, ..self.clone() }
            }

            fn named(&self, name: String, description: String) -> Self {
                Self { name: Some(name), description: Some(description), ..self.clone() }
            }
        }
    )*};
}

/// The [`Sections`] of a through-hole family's params.
macro_rules! th_sections {
    ($($params:ty),*) => {$(
        impl Sections for $params {
            const IPC_VALUES: &'static [&'static str] = sections::TH_IPC_VALUES;
            const DERIVED: &'static [&'static str] = sections::TH_DERIVED;

            fn underived(&self) -> Self {
                let pads = sections::ThPadsParams { diameter: None, ..self.pads };
                Self { pads, ..self.clone() }
            }

            fn compliant(&self) -> Self {
                Self {
                    tolerances: Default::default(),
                    pads: Default::default(),
                    ..self.clone()
                }
            }

            fn resolved_sections(&self, resolved: Resolved) -> Self {
                let (tolerances, pads) = resolved.th().sections();
                Self { tolerances, pads, ..self.clone() }
            }

            fn named(&self, name: String, description: String) -> Self {
                Self { name: Some(name), description: Some(description), ..self.clone() }
            }
        }
    )*};
}

smd_sections!(
    ChipParams,
    MoldedParams,
    SotParams,
    SoicParams,
    SmallOutlineParams,
    NoLeadParams,
    QfpParams
);
th_sections!(DipParams, HeaderParams);

/// Writes a generated Footprint into the registered Library `library` and returns its
/// file. It refuses a Library that is not registered or is read-only, and a file that
/// already exists.
pub type FootprintStore = fn(
    session: &mut Session,
    library: Uuid,
    footprint: &Footprint,
) -> Result<PathBuf, CommandError>;

/// The user's Library check severities, for checking what a generator made.
pub type SeveritiesOf = fn(session: &Session) -> LibrarySeverities;

/// How generators reach the engine: where they write, and the severities they check with.
#[derive(Clone, Copy)]
pub struct GeneratorHost {
    pub store: FootprintStore,
    pub severities: SeveritiesOf,
}

/// Adds every generator Command, each writing through `host` and checking what it wrote
/// with the user's severities.
pub fn register_generators(registry: &mut Registry, host: GeneratorHost) {
    registry.add(Generator::<Chip>::new(host));
    registry.add(Generator::<Molded>::new(host));
    registry.add(Generator::<Sot>::new(host));
    registry.add(Generator::<Soic>::new(host));
    registry.add(Generator::<Ssop>::new(host));
    registry.add(Generator::<Tssop>::new(host));
    registry.add(Generator::<Dfn>::new(host));
    registry.add(Generator::<Qfn>::new(host));
    registry.add(Generator::<Qfp>::new(host));
    registry.add(Generator::<Dip>::new(host));
    registry.add(Generator::<Header>::new(host));
}

/// Every generator Command's id, in the order [`register_generators`] adds them.
pub const GENERATORS: [&str; 11] = [
    <Chip as FootprintFamily>::META.id,
    <Molded as FootprintFamily>::META.id,
    <Sot as FootprintFamily>::META.id,
    <Soic as FootprintFamily>::META.id,
    <Ssop as FootprintFamily>::META.id,
    <Tssop as FootprintFamily>::META.id,
    <Dfn as FootprintFamily>::META.id,
    <Qfn as FootprintFamily>::META.id,
    <Qfp as FootprintFamily>::META.id,
    <Dip as FootprintFamily>::META.id,
    <Header as FootprintFamily>::META.id,
];

type Build = fn(
    &serde_json::Value,
    &mut dyn FnMut() -> Uuid,
) -> Result<(Footprint, Vec<GeneratorWarning>), CommandError>;

/// Each of [`GENERATORS`]' builds, in the same order.
const BUILDS: [Build; 11] = [
    build_of::<Chip>,
    build_of::<Molded>,
    build_of::<Sot>,
    build_of::<Soic>,
    build_of::<Ssop>,
    build_of::<Tssop>,
    build_of::<Dfn>,
    build_of::<Qfn>,
    build_of::<Qfp>,
    build_of::<Dip>,
    build_of::<Header>,
];

fn build_of<F: FootprintFamily>(
    params: &serde_json::Value,
    new_id: &mut dyn FnMut() -> Uuid,
) -> Result<(Footprint, Vec<GeneratorWarning>), CommandError> {
    let p: F::Params = serde_json::from_value(params.clone())
        .map_err(|e| CommandError::invalid_params("", e.to_string()))?;
    build::<F>(&p, new_id)
}

/// The Footprint the generator Command `command` makes from `params`, taking UUIDs from
/// `new_id`, and its warnings, without writing anything. `None` when `command` is not a
/// generator.
pub fn rebuild(
    command: &str,
    params: &serde_json::Value,
    new_id: &mut dyn FnMut() -> Uuid,
) -> Option<Result<(Footprint, Vec<GeneratorWarning>), CommandError>> {
    let i = GENERATORS.iter().position(|id| *id == command)?;
    Some(BUILDS[i](params, new_id))
}

/// What a generator would write, computed without writing anything: the Footprint (its
/// UUIDs count up from 1) and the warnings that go with it.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub footprint: Footprint,
    pub warnings: Vec<GeneratorWarning>,
}

/// What the generator Command `command` would write with `params`, for a generator form's
/// preview. `None` when `command` is not a generator; `invalid_params` when the params do
/// not work.
pub fn preview(command: &str, params: &serde_json::Value) -> Option<Result<Preview, CommandError>> {
    let mut next = 0;
    let built = rebuild(command, params, &mut || {
        next += 1;
        Uuid::from_u128(next)
    })?;
    Some(built.map(|(footprint, warnings)| Preview {
        footprint,
        warnings,
    }))
}

/// The values of generator `command`'s params, as JSON pointers, that it calculates when
/// they are left out: IPC-7351's for a surface-mount family, IPC-7251's for a
/// through-hole one. `None` when `command` is not a generator.
pub fn calculated(command: &str) -> Option<&'static [&'static str]> {
    let i = GENERATORS.iter().position(|id| *id == command)?;
    Some(CALCULATED[i])
}

/// Each of [`GENERATORS`]' calculated values, in the same order.
const CALCULATED: [&[&str]; 11] = [
    calculated_of::<Chip>(),
    calculated_of::<Molded>(),
    calculated_of::<Sot>(),
    calculated_of::<Soic>(),
    calculated_of::<Ssop>(),
    calculated_of::<Tssop>(),
    calculated_of::<Dfn>(),
    calculated_of::<Qfn>(),
    calculated_of::<Qfp>(),
    calculated_of::<Dip>(),
    calculated_of::<Header>(),
];

const fn calculated_of<F: FootprintFamily>() -> &'static [&'static str] {
    <F::Params as Sections>::IPC_VALUES
}

/// The Footprint family `F` makes from `p`, taking UUIDs from `new_id`, and the warnings
/// that go with it. The Footprint records `p` with every value resolved.
fn build<F: FootprintFamily>(
    p: &F::Params,
    new_id: impl FnMut() -> Uuid,
) -> Result<(Footprint, Vec<GeneratorWarning>), CommandError> {
    let target = F::target(p);
    let pattern = F::plan(p)?;
    let mut warnings = pattern.warnings.clone();
    let sections = p.resolved_sections(pattern.resolved);
    let compliant = p.compliant();
    let ipc = F::plan(&compliant)?;
    if !pattern.same_land_pattern(&ipc) {
        // A value is overridden when it differs from IPC-7351's, or, for a derived one,
        // from what the other values give.
        let resolved_json = |params: &F::Params| -> Result<serde_json::Value, CommandError> {
            let plan = F::plan(params)?;
            serde_json::to_value(params.resolved_sections(plan.resolved)).map_err(internal)
        };
        let ours = serde_json::to_value(&sections).map_err(internal)?;
        let theirs = resolved_json(&compliant)?;
        let derived = resolved_json(&p.underived())?;
        let params: Vec<String> = F::Params::IPC_VALUES
            .iter()
            .filter(|pointer| {
                let against = if F::Params::DERIVED.contains(pointer) {
                    &derived
                } else {
                    &theirs
                };
                ours.pointer(pointer) != against.pointer(pointer)
            })
            .map(|pointer| (*pointer).to_owned())
            .collect();
        if !params.is_empty() {
            warnings.push(GeneratorWarning {
                code: WarningCode::NotIpcCompliant,
                message: "the overridden values give a land pattern other than IPC-7351's; \
                          the name still reads as IPC-7351's"
                    .into(),
                pads: vec![],
                params,
            });
        }
    }
    let name = target.name.unwrap_or_else(|| pattern.name.clone());
    let description = target
        .description
        .unwrap_or_else(|| pattern.description.clone());
    let resolved = F::resolve_package(&sections.named(name.clone(), description.clone()))?;
    let mut footprint = pattern.into_footprint(name, new_id)?;
    footprint.description = description;
    footprint.generator = Some(Box::new(generator_of::<F>(&resolved)?));
    Ok((footprint, warnings))
}

fn internal(e: serde_json::Error) -> CommandError {
    CommandError::internal(e.to_string())
}

/// One package family.
pub trait FootprintFamily: Send + Sync + 'static {
    /// The Command's metadata; its kind must be `Kind::File`, since it writes a file.
    const META: Meta;
    type Params: DeserializeOwned + Serialize + JsonSchema + Sections;

    /// Where the Footprint goes and what it is called.
    fn target(params: &Self::Params) -> Target;

    /// The Footprint, or `invalid_params` saying which param does not work.
    fn plan(params: &Self::Params) -> Result<FootprintPlan, CommandError>;

    /// `params` with a standard package written out as the dimensions it stands for,
    /// where the family takes dimensions.
    fn resolve_package(params: &Self::Params) -> Result<Self::Params, CommandError> {
        Ok(params.clone())
    }
}

/// The Library a generated Footprint is written into, and its name and description if
/// the caller gave them in place of the suggested ones.
pub struct Target {
    pub library: Uuid,
    pub name: Option<String>,
    pub description: Option<String>,
}

/// The Command for family `F`.
pub struct Generator<F> {
    host: GeneratorHost,
    family: PhantomData<fn() -> F>,
}

impl<F> Generator<F> {
    pub fn new(host: GeneratorHost) -> Generator<F> {
        Generator {
            host,
            family: PhantomData,
        }
    }
}

/// What a generator returns.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Generated {
    /// The new Footprint's UUID.
    pub footprint: Uuid,
    pub name: String,
    /// The Library it was written into.
    pub library: Uuid,
    /// The file written.
    pub file: PathBuf,
    /// What the Library check found in the new Footprint.
    pub violations: Vec<Violation>,
    /// Where the Footprint departs from IPC-7351, and Pads the generator trimmed.
    pub warnings: Vec<GeneratorWarning>,
}

/// A Footprint references no other element, so the check needs no lookups.
struct NoElements;

impl Elements for NoElements {
    fn symbol(&self, _: Uuid) -> Option<&Symbol> {
        None
    }

    fn footprint(&self, _: Uuid) -> Option<&Footprint> {
        None
    }

    fn parts(&self) -> Vec<&Part> {
        vec![]
    }
}

impl<F: FootprintFamily> Command for Generator<F> {
    const META: Meta = F::META;
    type Params = F::Params;
    type Output = Generated;

    fn run(&self, cx: &mut Context<'_>, p: F::Params) -> Result<Generated, CommandError> {
        let target = F::target(&p);
        if let Some(name) = &target.name {
            check_element_name(name).map_err(|why| CommandError::invalid_params("/name", why))?;
        }
        let (footprint, warnings) = build::<F>(&p, || cx.new_id())?;
        let session = cx.session()?;
        let file = (self.host.store)(session, target.library, &footprint)?;
        let severities = (self.host.severities)(session);
        let element = LibraryElement::Footprint(footprint.clone());
        let violations = check(&NoElements, &element, &severities);
        Ok(Generated {
            footprint: footprint.uuid,
            name: footprint.name,
            library: target.library,
            file,
            violations,
            warnings,
        })
    }
}

/// What a Footprint made by family `F` from `params` records about it: the Command and its
/// params, with every default filled in and every length in nanometres.
fn generator_of<F: FootprintFamily>(
    params: &F::Params,
) -> Result<FootprintGenerator, CommandError> {
    let params = serde_json::to_value(params).map_err(|e| CommandError::internal(e.to_string()))?;
    Ok(FootprintGenerator {
        command: F::META.id.to_owned(),
        params,
    })
}

/// A dimension param: its least and greatest value, each an integer in nanometres or a
/// length string.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TolParam {
    pub min: Length,
    pub max: Length,
}

impl TolParam {
    /// The param for `tol`.
    pub fn of(tol: ipc::Tol) -> TolParam {
        TolParam {
            min: Length(tol.min),
            max: Length(tol.max),
        }
    }

    /// The dimension, or `invalid_params` at `pointer` when it is not positive or its
    /// minimum exceeds its maximum.
    pub fn tol(self, pointer: &str) -> Result<ipc::Tol, CommandError> {
        let (min, max) = (self.min.nm(), self.max.nm());
        if min.0 <= 0 {
            return Err(CommandError::invalid_params(
                &format!("{pointer}/min"),
                "the dimension must be greater than zero",
            ));
        }
        if min > max {
            return Err(CommandError::invalid_params(
                &format!("{pointer}/max"),
                "the maximum must not be less than the minimum",
            ));
        }
        Ok(ipc::Tol { min, max })
    }
}

/// `value` in tenths of a millimetre, rounded, two digits at least, for the body codes
/// of IPC-7351 names such as `1608`.
pub(crate) fn tenths(value: reda_model::geom::Nm) -> String {
    format!("{:02}", (value.0 + 50_000) / 100_000)
}

/// `value` in hundredths of a millimetre, rounded, for IPC-7351 names.
pub(crate) fn hundredths(value: reda_model::geom::Nm) -> i64 {
    (value.0 + 5_000) / 10_000
}
