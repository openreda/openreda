//! `model.package.measure`: how high one of REDA's own Models stands, how large it is, how
//! far two of its solids are apart and how wide it is where a plane cuts it.
//! All of it comes from the exact
//! geometry, and what can't be pinned down is said to be so.

use std::path::PathBuf;

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, Registry, Unavailable,
};
use reda_model::Uuid;
use reda_package::Package;
use reda_package::measure::{Cut, Mechanical, Within};
use reda_package::records::Configuration;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::model_package::accepted;

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(MeasurePackage);
}

pub struct MeasurePackage;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MeasurePackageParams {
    /// The Model's folder: the one that holds its `package.json`.
    pub path: PathBuf,
    /// The configuration that is measured. Left out, the first.
    #[serde(default)]
    pub configuration: Option<Uuid>,
    /// Measures it as large as its drawing allows, where the configuration records that.
    #[serde(default)]
    pub largest: bool,
    /// Two solids or occurrences, for the least distance between them. One solid may be
    /// given alone, for its own reach and cut.
    #[serde(default)]
    #[schemars(length(max = 2))]
    pub between: Vec<Uuid>,
    /// A plane to cut it with.
    #[serde(default)]
    pub plane: Option<CutPlane>,
}

/// A plane, in the Model's coordinates.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CutPlane {
    /// A point on it, in nm.
    pub origin: [f64; 3],
    /// The direction in it the width is measured along, of any length.
    pub x: [f64; 3],
    /// The direction in it square to `x`.
    pub y: [f64; 3],
}

/// What was measured. Lengths are in nm.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PackageMeasured {
    /// How far it reaches: the least and the most along X, Y and Z. The most along Z is its
    /// height above the seating plane.
    pub reach: [[Length; 2]; 3],
    /// The distance between the two of `between`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance: Option<Distance>,
    /// The cut `plane` makes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<Section>,
}

/// A length that surely lies between two values.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Length {
    /// `exact`, pinned down to a nm, or `bounded`.
    pub status: &'static str,
    pub low: f64,
    pub high: f64,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Distance {
    /// 0 where they touch or one is in the other.
    #[serde(flatten)]
    pub length: Length,
    /// The two nearest places found, one on each.
    pub points: [[f64; 3]; 2],
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Section {
    /// `cut`, `missed`, or `indeterminate` where the plane touches it or comes too near to
    /// tell.
    pub status: &'static str,
    /// How wide the cut is along the plane's X and Y.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<[Length; 2]>,
}

impl From<Within> for Length {
    fn from(w: Within) -> Length {
        Length {
            status: match w.is_exact() {
                true => "exact",
                false => "bounded",
            },
            low: w.low,
            high: w.high,
        }
    }
}

impl Command for MeasurePackage {
    const META: Meta = Meta {
        id: "model.package.measure",
        title: "Measure Model Package",
        description: "Measures one of REDA's own Models from its folder by its exact geometry: \
                      how far it reaches along X, Y and Z, the least distance between two of \
                      its solids, and how wide it is where a plane cuts it. Each length is \
                      `exact` to a nm or `bounded` between two values that surely hold it, \
                      and nothing is taken from a mesh. Needs no Project, Library or \
                      network, and changes nothing.",
        category: "library",
        icon: "measure",
        kind: Kind::Query,
    };
    type Params = MeasurePackageParams;
    type Output = PackageMeasured;

    /// Always: it reads a folder, not the Project other queries ask for.
    fn available(&self, _: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        Ok(())
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: MeasurePackageParams,
    ) -> Result<PackageMeasured, CommandError> {
        if p.between.len() > 2 {
            return Err(CommandError::invalid_params(
                "/between",
                "`between` takes two solids or occurrences",
            ));
        }
        let plane = p.plane.as_ref().map(CutPlane::axes).transpose()?;
        let proofs = crate::mesh_cache::proofs(cx.user_dirs());
        let package = accepted(&p.path, &proofs)?;
        let configuration = (package.configuration(p.configuration))
            .map_err(|e| CommandError::not_found(e.message))?;
        let named = (p.between.iter())
            .map(|id| part(&package, configuration, p.largest, *id))
            .collect::<Result<Vec<_>, _>>()?;
        let whole = match &named[..] {
            [one] => one.clone(),
            _ => Mechanical::of(&package, configuration, p.largest).map_err(refused)?,
        };
        let distance = match &named[..] {
            [a, b] => a.distance(b).map(|found| Distance {
                length: found.distance.into(),
                points: found.points,
            }),
            _ => None,
        };
        let nothing = || CommandError::rejected("the configuration places nothing");
        let along = |axis: usize| {
            let mut way = [0.0; 3];
            way[axis] = 1.0;
            let most = whole.reach(way).ok_or_else(nothing)?;
            let back = whole.reach(way.map(|v| -v)).ok_or_else(nothing)?;
            let least = Within {
                low: 0.0 - back.high,
                high: 0.0 - back.low,
            };
            Ok::<_, CommandError>([least.into(), most.into()])
        };
        Ok(PackageMeasured {
            reach: [along(0)?, along(1)?, along(2)?],
            distance,
            section: plane.map(|[origin, x, y]| match whole.section(origin, x, y) {
                Cut::Missed => Section::without("missed"),
                Cut::Unclear => Section::without("indeterminate"),
                Cut::Through(cut) => Section {
                    status: "cut",
                    size: Some(cut.size().map(Into::into)),
                },
            }),
        })
    }
}

impl Section {
    fn without(status: &'static str) -> Section {
        Section { status, size: None }
    }
}

impl CutPlane {
    /// Its origin and its two axes, each one long.
    fn axes(&self) -> Result<[[f64; 3]; 3], CommandError> {
        let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let one = |v: [f64; 3]| {
            let long = dot(v, v).sqrt();
            (long > 0.0 && long.is_finite()).then(|| v.map(|c| c / long))
        };
        let (Some(x), Some(y)) = (one(self.x), one(self.y)) else {
            return Err(CommandError::invalid_params(
                "/plane",
                "`plane.x` and `plane.y` need a direction",
            ));
        };
        if dot(x, y).abs() > 1e-9 {
            return Err(CommandError::invalid_params(
                "/plane",
                "`plane.x` and `plane.y` must be square to each other",
            ));
        }
        // Square to the last digit, as the exact cut takes them to be.
        let off = dot(x, y);
        let y = one([0, 1, 2].map(|i| y[i] - off * x[i])).unwrap_or(y);
        Ok([self.origin, x, y])
    }
}

/// What `configuration` places of the solid or occurrence `id`.
fn part(
    package: &Package,
    configuration: &Configuration,
    largest: bool,
    id: Uuid,
) -> Result<Mechanical, CommandError> {
    let found = Mechanical::part_of(package, configuration, largest, |o| {
        o.solid == id || o.path.contains(&id)
    })
    .map_err(refused)?;
    match found.is_empty() {
        true => Err(CommandError::not_found(format!(
            "the configuration places no solid or occurrence {id}"
        ))),
        false => Ok(found),
    }
}

fn refused(issue: reda_package::Issue) -> CommandError {
    CommandError::rejected(issue.to_string())
}
