//! How a placed Component looks, where that isn't its Footprint's own doing.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};

use crate::{
    Body, Footprint, ModelBody, ModelHash, ModelUse, NativeUse, Part, PinnedVariant, Uuid,
};

/// What a Component shows on its Bodies. Nothing here means what the Footprint says.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Appearance {
    /// The record in `models/` that says how the Part looks, by digest: its
    /// [`Part::appearance`](crate::Part) as it was last synced. On a sheet it is left out,
    /// as the part table has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<ModelHash>,
    /// What the Component chose for the Bodies of its Footprints, sorted by Body. The PCB
    /// has those of the Footprint in use.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bodies: Vec<BodyChoice>,
}

/// The configuration and finish a Component chose for one native Model on its Footprint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BodyChoice {
    /// The Model Body.
    pub body: Uuid,
    /// The Named configuration, by UUID; the Footprint's when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<Uuid>,
    /// The finish; when left out, the Part's or else the Footprint's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<FinishChoice>,
}

/// A finish of a native Model, written as its UUID or as `base`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum FinishChoice {
    /// The one the Model was made in, whatever its Part or Footprint says.
    Base,
    Variant(Uuid),
}

const BASE: &str = "base";

impl TryFrom<String> for FinishChoice {
    type Error = String;

    fn try_from(text: String) -> Result<FinishChoice, String> {
        if text == BASE {
            return Ok(FinishChoice::Base);
        }
        let id = text.parse();
        id.map(FinishChoice::Variant)
            .map_err(|_| format!("a finish is a UUID or `{BASE}`, not {text:?}"))
    }
}

impl From<FinishChoice> for String {
    fn from(finish: FinishChoice) -> String {
        match finish {
            FinishChoice::Base => BASE.into(),
            FinishChoice::Variant(id) => id.to_string(),
        }
    }
}

impl JsonSchema for FinishChoice {
    fn schema_name() -> Cow<'static, str> {
        "FinishChoice".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let uuid = generator.subschema_for::<Uuid>();
        json_schema!({
            "description": "The UUID of one of the Model's finishes, or `base` for the one it was made in.",
            "anyOf": [{"const": BASE}, uuid],
        })
    }
}

impl BodyChoice {
    /// Whether it chooses nothing, and so isn't kept.
    fn is_empty(&self) -> bool {
        self.configuration.is_none() && self.finish.is_none()
    }
}

impl Appearance {
    /// How a Component that was just placed from `part` looks on a PCB.
    pub fn of(part: &Part) -> Appearance {
        Appearance {
            part: part.appearance.clone(),
            bodies: Vec::new(),
        }
    }

    /// Whether it says nothing, and so isn't written.
    pub fn is_default(&self) -> bool {
        *self == Appearance::default()
    }

    /// Why it is not valid, if it is not.
    pub fn problem(&self) -> Option<String> {
        if let Some(part) = &self.part
            && !crate::is_digest(part)
        {
            return Some(format!("its appearance {part:?} is not a SHA-256 hash"));
        }
        if !self.bodies.is_sorted_by(|a, b| a.body < b.body) {
            return Some("its choices for Bodies are not sorted, or repeat".into());
        }
        let empty = self.bodies.iter().find(|c| c.is_empty())?;
        Some(format!("its choice for Body {} says nothing", empty.body))
    }

    /// What was chosen for Body `body`.
    pub fn choice(&self, body: Uuid) -> Option<&BodyChoice> {
        let at = self.bodies.binary_search_by_key(&body, |c| c.body).ok()?;
        self.bodies.get(at)
    }

    /// Changes what is chosen for Body `body`; one that then chooses nothing goes away.
    pub fn choose(&mut self, body: Uuid, change: impl FnOnce(&mut BodyChoice)) {
        let at = match self.bodies.binary_search_by_key(&body, |c| c.body) {
            Ok(at) => at,
            Err(at) => {
                let new = BodyChoice {
                    body,
                    configuration: None,
                    finish: None,
                };
                self.bodies.insert(at, new);
                at
            }
        };
        change(&mut self.bodies[at]);
        if self.bodies[at].is_empty() {
            self.bodies.remove(at);
        }
    }

    /// Forgets what was chosen for Bodies that none of `footprints` has.
    pub fn keep_on<'a>(&mut self, footprints: impl IntoIterator<Item = &'a Footprint> + Clone) {
        self.bodies.retain(|c| {
            let mut all = footprints.clone().into_iter();
            all.any(|f| f.body(c.body).is_some())
        });
    }

    /// The Model of `body` as the Component shows it. A chosen configuration or finish the Model
    /// hasn't got is asked for all the same: loading it then says so, and nothing else is
    /// shown in its place.
    pub fn uses(&self, body: &ModelBody) -> ModelUse {
        let mut uses = body.uses();
        let (Some(native), Some(choice)) = (&mut uses.native, self.choice(body.uuid)) else {
            return uses;
        };
        if let Some(configuration) = choice.configuration {
            native.configuration = configuration;
        }
        let mut own = body.native.iter().flat_map(|n| &n.variants);
        match choice.finish {
            None => {}
            Some(FinishChoice::Base) => native.finish = None,
            Some(FinishChoice::Variant(id)) => {
                let known = own.find(|v| v.id == id).cloned();
                native.finish = Some(known.unwrap_or(PinnedVariant {
                    id,
                    record: NativeUse::GONE.into(),
                }));
            }
        }
        uses
    }

    /// The Models `footprint` places, as the Component shows them.
    pub fn models(&self, footprint: &Footprint) -> impl Iterator<Item = ModelUse> {
        footprint.bodies.iter().filter_map(|b| match b {
            Body::Model(m) => Some(self.uses(m)),
            Body::Extruded(_) => None,
        })
    }
}
