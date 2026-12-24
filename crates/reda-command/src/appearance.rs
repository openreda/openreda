//! Choosing the configuration and finish a Component shows its native Models in.
//! The sheet's Command and the
//! board's both change a choice here.

use reda_model::{Appearance, Body, FinishChoice, Footprint, ModelBody, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use crate::{CommandError, Context};

/// The configurations and finishes a native Model has, each list by name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ModelChoices {
    /// Its Named configurations, such as a latch open and closed.
    pub configurations: Vec<ModelChoice>,
    /// Its finishes besides the one it was made in.
    pub finishes: Vec<ModelChoice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ModelChoice {
    pub id: Uuid,
    pub name: String,
}

/// A change to what a Component chose for one Body: each field left out keeps what there
/// is, and `null` goes back to what the Footprint and the Part say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BodyChoiceEdit {
    /// The Body; it may be left out when only one can be meant.
    pub body: Option<Uuid>,
    pub configuration: Option<Option<Uuid>>,
    pub finish: Option<Option<FinishChoice>>,
}

/// Reads a field that may be `null`, apart from one that was left out.
pub fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(deserializer).map(Some)
}

impl BodyChoiceEdit {
    pub fn is_empty(&self) -> bool {
        self.configuration.is_none() && self.finish.is_none()
    }

    /// Changes `appearance`, that of `who` on `footprint`. A configuration or finish the Model
    /// hasn't got is `invalid_params`, with those it has.
    pub fn apply(
        &self,
        cx: &Context<'_>,
        who: &str,
        footprint: Option<&Footprint>,
        appearance: &mut Appearance,
    ) -> Result<(), CommandError> {
        if self.is_empty() {
            return match self.body {
                Some(_) => Err(CommandError::invalid_params(
                    "/body",
                    "give a `configuration` or a `finish` for the Body",
                )),
                None => Ok(()),
            };
        }
        let footprint = footprint.ok_or_else(|| {
            CommandError::rejected(format!("{who} has no Footprint, so it shows no Model"))
        })?;
        let body = self.find(cx, who, footprint)?;
        if let Some(Some(id)) = self.configuration {
            let there = configurations(cx, who, body)?;
            if !there.iter().any(|s| s.id == id) {
                return Err(unknown("/configuration", "configuration", id, &there));
            }
        }
        if let Some(Some(FinishChoice::Variant(id))) = self.finish
            && !has_finish(body, id)
        {
            let there = cx.model_choices(body).and_then(Result::ok);
            let there = there.unwrap_or_default().finishes;
            return Err(unknown("/finish", "finish", id, &there));
        }
        appearance.choose(body.uuid, |choice| {
            if let Some(configuration) = self.configuration {
                choice.configuration = configuration;
            }
            if let Some(finish) = self.finish {
                choice.finish = finish;
            }
        });
        Ok(())
    }

    /// The Body that is meant.
    fn find<'f>(
        &self,
        cx: &Context<'_>,
        who: &str,
        footprint: &'f Footprint,
    ) -> Result<&'f ModelBody, CommandError> {
        let native: Vec<&ModelBody> = (footprint.bodies.iter())
            .filter_map(|b| match b {
                Body::Model(m) if m.native.is_some() => Some(m),
                _ => None,
            })
            .collect();
        if let Some(body) = self.body {
            return native.into_iter().find(|m| m.uuid == body).ok_or_else(|| {
                let name = &footprint.name;
                let why = format!("Footprint {name} of {who} has no native Model Body {body}");
                CommandError::invalid_params("/body", why)
            });
        }
        let has = |m: &&&ModelBody| {
            let configuration = self.configuration.flatten();
            let configuration = configuration.is_none_or(|id| {
                let there = configurations(cx, who, m).unwrap_or_default();
                there.iter().any(|s| s.id == id)
            });
            let finish = match self.finish.flatten() {
                Some(FinishChoice::Variant(id)) => has_finish(m, id),
                _ => true,
            };
            configuration && finish
        };
        match native.as_slice() {
            [] => Err(CommandError::rejected(format!(
                "Footprint {} of {who} has none of REDA's own Models, so there is no \
                 configuration or finish to choose",
                footprint.name
            ))),
            [one] => Ok(one),
            several => match several.iter().filter(has).collect::<Vec<_>>()[..] {
                [one] => Ok(one),
                _ => {
                    let bodies: Vec<String> = (several.iter())
                        .map(|m| format!("{} ({})", m.uuid, m.file_name))
                        .collect();
                    let why = format!("say which Body of {who}: {}", bodies.join(", "));
                    Err(CommandError::invalid_params("/body", why))
                }
            },
        }
    }
}

fn has_finish(body: &ModelBody, id: Uuid) -> bool {
    let native = body.native.as_ref();
    native.is_some_and(|n| n.variants.iter().any(|v| v.id == id))
}

fn configurations(
    cx: &Context<'_>,
    who: &str,
    body: &ModelBody,
) -> Result<Vec<ModelChoice>, CommandError> {
    let lost = |why: String| CommandError::rejected(format!("the Model of {who} {why}"));
    match cx.model_choices(body) {
        Some(Ok(choices)) => Ok(choices.configurations),
        Some(Err(why)) => Err(lost(format!("can't be read: {why}"))),
        None => Err(lost("is not in the Project or a Library".into())),
    }
}

fn unknown(pointer: &str, what: &str, id: Uuid, there: &[ModelChoice]) -> CommandError {
    let there: Vec<String> = (there.iter())
        .map(|c| format!("{} ({})", c.name, c.id))
        .collect();
    let there = match there.is_empty() {
        true => "it has none".to_owned(),
        false => format!("it has {}", there.join(", ")),
    };
    CommandError::invalid_params(pointer, format!("the Model has no {what} {id}; {there}"))
}
