//! `appearance.choices`: the configurations and finishes a Component can show its Models in, and
//! those it shows. They are
//! chosen with `schematic.component.set` and `pcb.footprint.set`.

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, ModelChoice, ModelChoices,
    NO_PROJECT, Registry, Unavailable,
};
use reda_model::{Appearance, Body, FinishChoice, Footprint, ModelBody, Project, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(Choices);
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChoicesParams {
    /// A Component, as its sheet has it, or a placed Footprint, as the PCB does.
    pub target: Uuid,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ChoicesResult {
    /// The Models on its Footprint that have configurations and finishes: REDA's own.
    pub bodies: Vec<BodyChoices>,
}

/// What one Body can show, and what it does.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct BodyChoices {
    pub body: Uuid,
    /// The name of its Model.
    pub name: String,
    /// Every Named configuration, by name.
    pub configurations: Vec<ModelChoice>,
    /// Every finish besides the one it was made in, by name.
    pub finishes: Vec<ModelChoice>,
    /// The configuration its Footprint shows it in.
    pub default_configuration: Uuid,
    /// The finish its Footprint shows it in; left out for the one it was made in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_finish: Option<Uuid>,
    /// The configuration its Component chose instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configuration: Option<Uuid>,
    /// The finish its Component chose instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish: Option<FinishChoice>,
    /// The chosen configuration isn't in the Model any more. Nothing is shown until another
    /// is chosen.
    pub configuration_gone: bool,
    /// The same for the chosen finish.
    pub finish_gone: bool,
    /// Why its configurations can't be listed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// What the native Models on `footprint` can show, and what `appearance` chose. `find` gives
/// what a Model offers, as `Engine::model_choices` does.
pub fn choices(
    footprint: &Footprint,
    appearance: &Appearance,
    find: &dyn Fn(&ModelBody) -> Option<Result<ModelChoices, String>>,
) -> Vec<BodyChoices> {
    let native = footprint.bodies.iter().filter_map(|b| match b {
        Body::Model(m) => Some((m, m.native.as_ref()?)),
        Body::Extruded(_) => None,
    });
    native
        .map(|(body, native)| {
            let lost = || Err("its Model is not in the Project or a Library".to_owned());
            let (offered, problem) = match find(body).unwrap_or_else(lost) {
                Ok(offered) => (offered, None),
                Err(why) => (ModelChoices::default(), Some(why)),
            };
            let chosen = appearance.choice(body.uuid);
            let configuration = chosen.and_then(|c| c.configuration);
            let finish = chosen.and_then(|c| c.finish);
            let there = |id| native.variants.iter().any(|v| v.id == id);
            BodyChoices {
                body: body.uuid,
                name: body.file_name.clone(),
                default_configuration: native.configuration,
                default_finish: native.finish,
                configuration,
                finish,
                configuration_gone: problem.is_none()
                    && configuration
                        .is_some_and(|c| !offered.configurations.iter().any(|s| s.id == c)),
                finish_gone: matches!(finish, Some(FinishChoice::Variant(id)) if !there(id)),
                configurations: offered.configurations,
                finishes: offered.finishes,
                problem,
            }
        })
        .collect()
}

/// The Footprint `target` has in use and what was chosen on it: a Component's on its sheet,
/// a placed Footprint's on the PCB.
pub fn in_use(project: &Project, target: Uuid) -> Option<(&Footprint, &Appearance)> {
    if let Some(pcb) = project.pcb()
        && let Some(instance) = pcb.footprint(target)
    {
        let copy = pcb.footprint_copy(instance.footprint)?;
        return Some((&copy.footprint, &instance.appearance));
    }
    let mut sheets = (project.documents()).filter_map(|d| project.schematic_sheet(d.uuid));
    let (sheet, unit) = sheets.find_map(|sheet| {
        let unit = sheet.units().find(|u| u.component.uuid == target)?;
        Some((sheet.uuid, unit))
    })?;
    let footprint = reda_schematic::chosen_footprint(project, sheet, unit)?;
    Some((footprint, &unit.appearance))
}

pub struct Choices;

impl Command for Choices {
    const META: Meta = Meta {
        id: "appearance.choices",
        title: "Configurations and Finishes",
        description: "Lists, for a Component or a placed Footprint, each of REDA's own Models \
                      on it with the configurations and finishes it has, by name and UUID, those its \
                      Footprint shows and those the Component chose. Choose one with \
                      `schematic.component.set` or, from the board, `pcb.footprint.set`.",
        category: "library",
        icon: "footprint_edit",
        kind: Kind::Query,
    };
    type Params = ChoicesParams;
    type Output = ChoicesResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        match cx.project {
            Some(_) => Ok(()),
            None => Err(Unavailable {
                reason: NO_PROJECT.into(),
            }),
        }
    }

    fn run(&self, cx: &mut Context<'_>, p: ChoicesParams) -> Result<ChoicesResult, CommandError> {
        let (footprint, appearance) = in_use(cx.project()?, p.target).ok_or_else(|| {
            let what = "is no Component with a Footprint, nor a placed Footprint";
            CommandError::not_found(format!("{} {what}", p.target))
        })?;
        Ok(ChoicesResult {
            bodies: choices(footprint, appearance, &|body| cx.model_choices(body)),
        })
    }
}
