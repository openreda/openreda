//! What a publisher asks for: the definition of a collection, which is tracked in Git
//! beside its lock.

use std::path::Path;

use reda_model::{ComponentType, Uuid, is_digest};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::format::compatibility::{FIRST_RELEASE, is_later};
use crate::resolve::parse_strict;

/// The format of definitions and locks.
pub(super) const FORMAT: u32 = 1;

/// The definition of a collection: a `.redacollection.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Definition {
    pub format: u32,
    /// The collection's UUID, which is the Library's in REDA. It never changes.
    pub id: Uuid,
    pub name: String,
    pub publisher: Publisher,
    #[serde(default)]
    pub description: String,
    /// Its own version: `1.2.0` or `1.2.0-beta.1`.
    pub version: String,
    /// The first REDA release that can open it.
    pub minimum_reda: String,
    /// What a reader must know. None is defined yet.
    #[serde(default)]
    pub required: Vec<String>,
    /// What a reader may leave out. None is defined yet.
    #[serde(default)]
    pub optional: Vec<String>,
    /// Whether the makers' logos go in.
    #[serde(default)]
    pub logos: bool,
    /// Libraries that must be there, each at this accepted revision.
    #[serde(default)]
    pub dependencies: Vec<LibraryPin>,
    /// A Part goes in when one of these takes it…
    pub include: Vec<Filter>,
    /// …and none of these does.
    #[serde(default)]
    pub exclude: Vec<Filter>,
}

/// Who publishes a collection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Publisher {
    pub id: Uuid,
    pub name: String,
}

/// A Library at the revision of its accepted state, which `library.resolve` returns.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibraryPin {
    pub library: Uuid,
    pub revision: String,
}

/// Some Parts: those that have one of the values in every list given.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase", default)]
pub struct Filter {
    /// Libraries, by UUID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library: Option<Vec<Uuid>>,
    /// The Manufacturer field, exactly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<Vec<String>>,
    /// Families, by UUID: one maker's series each.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family: Option<Vec<Uuid>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component_type: Option<Vec<ComponentType>>,
    /// The free-form field `Category`, exactly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<Vec<String>>,
    /// Parts, by UUID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<Vec<Uuid>>,
}

impl Definition {
    /// Reads the definition at `path`.
    pub fn read(path: &Path) -> Result<Definition, String> {
        let said = |why: String| format!("{}: {why}", path.display());
        let bytes = std::fs::read(path).map_err(|e| said(format!("can't be read: {e}")))?;
        Definition::parse(&bytes).map_err(said)
    }

    /// The definition in `bytes`, checked.
    pub fn parse(bytes: &[u8]) -> Result<Definition, String> {
        let value = parse_strict(bytes)?;
        match value["format"].as_u64() {
            Some(format) if format == u64::from(FORMAT) => {}
            Some(format) => {
                return Err(format!(
                    "is format {format}; this version of REDA reads {FORMAT}"
                ));
            }
            None => return Err("`format` is missing".into()),
        }
        let definition: Definition = serde_json::from_value(value).map_err(|e| e.to_string())?;
        definition.check()?;
        Ok(definition)
    }

    fn check(&self) -> Result<(), String> {
        for (name, text) in [("name", &self.name), ("publisher", &self.publisher.name)] {
            if text.trim().is_empty() || text.chars().any(char::is_control) {
                return Err(format!("`{name}` must be a line of text"));
            }
        }
        check_version(&self.version)?;
        if !is_release(&self.minimum_reda) {
            return Err(format!(
                "`minimumReda` {:?} isn't a release such as {FIRST_RELEASE}",
                self.minimum_reda
            ));
        }
        if is_later(FIRST_RELEASE, &self.minimum_reda) {
            return Err(format!(
                "`minimumReda` is {}, but the first REDA that opens a collection is \
                 {FIRST_RELEASE}",
                self.minimum_reda
            ));
        }
        if let Some(id) = self.required.iter().chain(&self.optional).next() {
            return Err(format!("this version of REDA knows no capability {id:?}"));
        }
        if let Some(pin) = (self.dependencies.iter()).find(|p| !is_digest(&p.revision)) {
            return Err(format!(
                "the revision of Library {} isn't a SHA-256 digest",
                pin.library
            ));
        }
        let mut pinned: Vec<Uuid> = self.dependencies.iter().map(|p| p.library).collect();
        pinned.sort();
        if let Some(twice) = pinned.windows(2).find(|w| w[0] == w[1]) {
            return Err(format!("`dependencies` pins Library {} twice", twice[0]));
        }
        if self.include.is_empty() {
            return Err("`include` is empty, so no Part would go in".into());
        }
        let named = [("include", &self.include), ("exclude", &self.exclude)];
        for (name, filters) in named {
            for (i, filter) in filters.iter().enumerate() {
                (filter.check()).map_err(|why| format!("filter {} of `{name}` {why}", i + 1))?;
            }
        }
        Ok(())
    }
}

impl Filter {
    fn check(&self) -> Result<(), String> {
        fn one<T: PartialEq>(name: &str, list: Option<&Vec<T>>) -> Result<usize, String> {
            let Some(list) = list else {
                return Ok(0);
            };
            if list.is_empty() {
                return Err(format!("has an empty list {name}"));
            }
            match (list.iter().enumerate()).any(|(i, v)| list[..i].contains(v)) {
                true => Err(format!("says the same {name} twice")),
                false => Ok(1),
            }
        }
        let keys = one("library", self.library.as_ref())?
            + one("manufacturer", self.manufacturer.as_ref())?
            + one("family", self.family.as_ref())?
            + one("componentType", self.component_type.as_ref())?
            + one("category", self.category.as_ref())?
            + one("part", self.part.as_ref())?;
        match keys {
            0 => Err("says nothing; use a `library` to take all of one".into()),
            _ => Ok(()),
        }
    }

    /// The Libraries it names, when it names nothing else: every Part of them.
    pub(super) fn whole_libraries(&self) -> &[Uuid] {
        let only = Filter {
            library: self.library.clone(),
            ..Filter::default()
        };
        match &self.library {
            Some(libraries) if *self == only => libraries,
            _ => &[],
        }
    }
}

/// Whether `text` is a release such as `0.4.5`.
fn is_release(text: &str) -> bool {
    let numbers: Vec<&str> = text.split('.').collect();
    numbers.len() == 3 && numbers.iter().all(|n| is_number(n))
}

fn is_number(text: &str) -> bool {
    let plain = text.len() == 1 || !text.starts_with('0');
    !text.is_empty() && text.len() < 9 && plain && text.bytes().all(|b| b.is_ascii_digit())
}

/// A Semantic Version without a build suffix.
fn check_version(text: &str) -> Result<(), String> {
    let (release, pre) = match text.split_once('-') {
        Some((release, pre)) => (release, Some(pre)),
        None => (text, None),
    };
    let letters = |word: &str| {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
        let number = word.bytes().all(|b| b.is_ascii_digit());
        !word.is_empty() && word.bytes().all(plain) && (!number || is_number(word))
    };
    match is_release(release) && pre.is_none_or(|p| p.split('.').all(letters)) {
        true => Ok(()),
        false => Err(format!(
            "`version` {text:?} isn't a version such as 1.2.0 or 1.2.0-beta.1"
        )),
    }
}
