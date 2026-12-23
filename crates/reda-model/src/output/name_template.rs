//! An Output Job's Name Template: the stem of its zip and its BOM and CPL files.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::text::{self, TextError};

/// The tokens a Name Template may use. `${variant}` is reserved for later.
pub const NAME_TEMPLATE_TOKENS: [&str; 5] = ["project", "job", "revision", "date", "preset"];

/// Characters a Name Template may not hold outside its tokens: a path separator, or one
/// that some file systems refuse.
const REFUSED: &[char] = &['<', '>', ':', '"', '\\', '|', '?', '*', '/'];

impl super::GerberSettings {
    /// Resolves the preset's inner copper pattern for one physical Layer.
    /// At least one unescaped position token must distinguish the inner Layers.
    pub fn inner_copper_file_name(
        pattern: &str,
        project: &str,
        position: usize,
    ) -> Result<String, String> {
        let mut uses_position = false;
        let name = text::resolve(pattern, |token| match token {
            "project" => Some(project.to_owned()),
            "position" | "inner" => {
                uses_position = true;
                let number = if token == "inner" {
                    position.checked_sub(1)?
                } else {
                    position
                };
                Some(number.to_string())
            }
            _ => None,
        })
        .map_err(|e| e.to_string())?;
        if !uses_position {
            return Err("an inner copper file name must include ${position} or ${inner}".into());
        }
        if let Some(c) = name.chars().find(|c| REFUSED.contains(c) || c.is_control()) {
            return Err(format!("the file name {name:?} cannot hold {c:?}"));
        }
        if name.ends_with([' ', '.']) {
            return Err("a file name cannot end in a dot or a space".into());
        }
        Ok(name)
    }
}

/// A checked Name Template: only known tokens, and no character a file name can't hold.
/// Commands and file loading both build it through [`NameTemplate::new`], so a stored
/// template is always valid.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NameTemplate(String);

/// Why a Name Template is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameTemplateError(String);

impl fmt::Display for NameTemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NameTemplateError {}

impl NameTemplate {
    /// Checks `raw` and wraps it.
    pub fn new(raw: impl Into<String>) -> Result<Self, NameTemplateError> {
        let raw = raw.into();
        if raw.trim().is_empty() {
            return Err(NameTemplateError("the name template is empty".into()));
        }
        let known = |name: &str| NAME_TEMPLATE_TOKENS.contains(&name).then(String::new);
        let literal = text::resolve(&raw, known).map_err(|e| {
            NameTemplateError(match e {
                TextError::Unknown { name, at } if name == "variant" => {
                    format!("\"${{variant}}\" at character {at} is reserved for a later version")
                }
                e => e.to_string(),
            })
        })?;
        if let Some(c) = literal.chars().find(|c| REFUSED.contains(c)) {
            return Err(NameTemplateError(format!("a file name can't hold {c:?}")));
        }
        Ok(Self(raw))
    }

    /// The template with its tokens replaced by `values` (one per [`NAME_TEMPLATE_TOKENS`]
    /// name). A value may still bring in a character a file name can't hold, such as a
    /// `/` in the revision, which is refused here.
    pub fn resolve(
        &self,
        values: impl Fn(&str) -> Option<String>,
    ) -> Result<String, NameTemplateError> {
        let name = text::resolve(&self.0, values).map_err(|e| NameTemplateError(e.to_string()))?;
        if let Some(c) = name.chars().find(|c| REFUSED.contains(c)) {
            return Err(NameTemplateError(format!(
                "the name \"{name}\" can't hold {c:?}"
            )));
        }
        if name.trim().is_empty() {
            return Err(NameTemplateError(
                "the name template resolves to nothing".into(),
            ));
        }
        Ok(name)
    }

    /// The raw template, tokens unresolved.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for NameTemplate {
    /// `${project}-${job}`.
    fn default() -> Self {
        Self("${project}-${job}".into())
    }
}

impl TryFrom<String> for NameTemplate {
    type Error = NameTemplateError;

    fn try_from(raw: String) -> Result<Self, Self::Error> {
        Self::new(raw)
    }
}

impl From<NameTemplate> for String {
    fn from(template: NameTemplate) -> Self {
        template.0
    }
}

impl fmt::Display for NameTemplate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
