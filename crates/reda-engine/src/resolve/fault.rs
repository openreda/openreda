//! What is wrong with a record, in words for people and with a code and a place for programs.

use std::borrow::Cow;

use reda_model::Uuid;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One thing wrong with a record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Fault {
    /// Its name, which never changes, such as `dependency.missing`. What comes before the
    /// dot says what it is about.
    pub code: Cow<'static, str>,
    /// Where in the record, as a JSON Pointer; empty for the whole of it.
    pub at: String,
    pub message: String,
    /// What was expected there and what is there, where that can be said in a word.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Box<(Value, Value)>>,
    /// The record that has the fault this one comes from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<Uuid>,
}

impl Fault {
    pub fn new(code: &'static str, message: impl Into<String>) -> Fault {
        Fault {
            code: code.into(),
            at: String::new(),
            message: message.into(),
            values: None,
            cause: None,
        }
    }

    pub fn values(mut self, expected: impl Into<Value>, actual: impl Into<Value>) -> Fault {
        self.values = Some(Box::new((expected.into(), actual.into())));
        self
    }

    pub fn cause(mut self, record: Uuid) -> Fault {
        self.cause = Some(record);
        self
    }

    pub fn at(mut self, at: impl Into<String>) -> Fault {
        self.at = at.into();
        self
    }

    /// What a schema found. The checker puts the place before the reason.
    pub fn schema(said: &str) -> Fault {
        let (at, _) = said.split_once(' ').unwrap_or_default();
        let at = if at.starts_with('/') { at } else { "" };
        Fault::new("record.invalid", said).at(at)
    }

    /// The faults of one kind in `said`.
    pub fn all(
        code: &'static str,
        said: impl IntoIterator<Item = String>,
    ) -> impl Iterator<Item = Fault> {
        said.into_iter().map(move |said| Fault::new(code, said))
    }
}

/// `key` as one step of a JSON Pointer.
pub(crate) fn step(key: &str) -> String {
    format!("/{}", key.replace('~', "~0").replace('/', "~1"))
}
