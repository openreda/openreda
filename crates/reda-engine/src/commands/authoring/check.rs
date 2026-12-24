//! `authoring.validate` and `authoring.completeness`: what is wrong with a draft, and what it
//! still needs. Neither changes it.

use std::path::PathBuf;

use reda_command::{Command, CommandError, Context, Kind, Meta, Need, Registry};
use reda_model::Uuid;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use super::{find, reads, revision_of};
use crate::authoring::completeness::{Completeness, completeness};
use crate::authoring::review::{Review, claims};
use crate::authoring::validate::{Asked, Level, Report, check};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(Validate);
    registry.add(Complete);
}

struct Validate;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ValidateParams {
    draft: Uuid,
    /// A checkpoint's name, `saved` or a revision. Defaults to the current one.
    #[serde(default)]
    revision: Option<String>,
    /// Defaults to `full`.
    #[serde(default)]
    level: Level,
    /// Use what an earlier full check found, where nothing it is about has changed. Without
    /// it every check is made again from nothing.
    #[serde(default)]
    incremental: bool,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

impl Command for Validate {
    const META: Meta = Meta {
        id: "authoring.validate",
        title: "Validate Part Draft",
        description: "Checks a draft, and every Part of its Library that needs something the \
                      draft changes, the way `library.resolve` would, on all alternate \
                      Footprints. `quick` checks schemas, links and properties; `full` also \
                      proves the geometry and checks contacts, mappings, Materials and print; \
                      `release` lists what a release needs besides. Returns each fault with \
                      the property to correct, and which checks were performed, reused, \
                      skipped or blocked. A skipped or blocked check is no pass.",
        category: "library",
        icon: "rule",
        kind: Kind::File,
    };
    type Params = ValidateParams;
    type Output = Report;

    fn needs(&self, params: &Value) -> Vec<Need> {
        reads(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: ValidateParams) -> Result<Report, CommandError> {
        let (draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        let revision = revision_of(&draft, p.revision.as_deref())?;
        let definition = draft.definition(Some(&revision))?;
        let asked = Asked {
            level: p.level,
            incremental: p.incremental,
            again: !p.incremental,
        };
        check(&draft, &definition, &bench, asked).map(|checked| checked.report)
    }
}

struct Complete;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CompleteParams {
    draft: Uuid,
    /// A checkpoint's name, `saved` or a revision. Defaults to the current one.
    #[serde(default)]
    revision: Option<String>,
    /// How thoroughly to look. Defaults to `quick`, which leaves the geometry unchecked and
    /// says so.
    #[serde(default = "quick")]
    level: Level,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

fn quick() -> Level {
    Level::Quick
}

impl Command for Complete {
    const META: Meta = Meta {
        id: "authoring.completeness",
        title: "What a Part Draft Needs",
        description: "Lists for each Part of a draft where its properties, geometry, \
                      mappings, finishes, markings, evidence and reviews stand: complete, \
                      missing, uncertain, left out on purpose or invalid. Each open point has \
                      its reason and the property to correct, and tells what a person looked \
                      for and couldn't settle from what nobody has looked at.",
        category: "library",
        icon: "rule",
        kind: Kind::File,
    };
    type Params = CompleteParams;
    type Output = Completeness;

    fn needs(&self, params: &Value) -> Vec<Need> {
        reads(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: CompleteParams) -> Result<Completeness, CommandError> {
        let (draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        let revision = revision_of(&draft, p.revision.as_deref())?;
        let definition = draft.definition(Some(&revision))?;
        let asked = Asked {
            level: p.level,
            incremental: true,
            again: false,
        };
        let report = check(&draft, &definition, &bench, asked)?.report;
        let claims = claims(&definition, &Review::of(&draft)?);
        Ok(completeness(&definition, &report, &claims))
    }
}
