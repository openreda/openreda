//! The JSON Schemas of the format, applied to parsed rows. The files in `schemas/` are
//! copies of the ones in the design notes and package-v2/, kept the same by
//! this crate's tests, so the crate needs no spec folder to build. Only the keywords
//! those files use are understood; an unknown one fails to compile the schema, which the
//! tests catch.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde_json::Value;

use crate::files::Document;
use crate::issue::Code;
use crate::real::Real;

/// The most findings of one row that are reported; a row of the wrong shape altogether
/// would otherwise bury the rest.
const MAX_FINDINGS: usize = 20;

/// What a schema says about a value.
#[derive(Debug)]
enum Node {
    Object {
        properties: BTreeMap<String, Node>,
        required: Vec<String>,
        /// The values of names not in `properties`, and the names allowed.
        extra: Option<(Box<Node>, Names)>,
        min_properties: usize,
        /// At least one of these groups of names must be there; empty for no such rule.
        any_of: Vec<Vec<String>>,
    },
    /// Every item alike.
    List {
        item: Box<Node>,
        min: usize,
        max: usize,
    },
    /// Exactly these items.
    Tuple(Vec<Node>),
    Integer {
        min: i64,
        max: i64,
    },
    Text {
        pattern: Option<Pattern>,
        min: usize,
        max: usize,
    },
    /// One of these values.
    OneOf(Vec<Value>),
    Null,
    Boolean,
    /// An integer, a fraction or binary64 bits.
    Real,
    /// One of several forms, told apart by a tag, a length or a type.
    Forms(Vec<Node>),
}

/// Which names an object's further fields may have.
#[derive(Debug)]
enum Names {
    Any,
    Listed(Vec<String>),
    /// Those this text rule takes.
    Like(Box<Node>),
}

impl Names {
    fn allow(&self, name: &str) -> bool {
        match self {
            Names::Any => true,
            Names::Listed(names) => names.iter().any(|n| n == name),
            Names::Like(rule) => {
                let mut found = Vec::new();
                check(rule, &name.into(), &mut String::new(), &mut found);
                found.is_empty()
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Pattern {
    Uuid,
    Digest,
    Role,
    Decimal,
}

/// Something wrong with a value: the rule, the JSON pointer to it, and why.
pub(crate) type Finding = (Code, String, String);

/// A JSON Schema written with the keywords the package's own schemas use, such as the
/// editable Library's.
#[derive(Debug)]
pub struct Schema(Node);

impl Schema {
    /// `Err` names the keyword or form that isn't understood.
    pub fn compile(schema: &Value) -> Result<Schema, String> {
        compile(schema).map(Schema)
    }

    /// Everything wrong with `value`: the JSON pointer to it, and why.
    pub fn check(&self, value: &Value) -> Vec<(String, String)> {
        let mut out = Vec::new();
        check(&self.0, value, &mut String::new(), &mut out);
        out.into_iter().map(|(_, at, why)| (at, why)).collect()
    }
}

/// What the schema of `document` in `format` finds wrong with one of its rows; `None`
/// for a format that has no schema.
pub fn check_row(document: Document, format: i64, row: &Value) -> Option<Vec<(String, String)>> {
    let found = table(document, format)?.check(row);
    Some(found.into_iter().map(|(_, at, why)| (at, why)).collect())
}

/// The schema of a Document's rows.
#[derive(Debug)]
pub(crate) struct Table {
    pub min: usize,
    pub max: usize,
    row: Node,
}

impl Table {
    /// Everything wrong with `row`, up to [`MAX_FINDINGS`].
    pub fn check(&self, row: &Value) -> Vec<Finding> {
        let mut out = Vec::new();
        check(&self.row, row, &mut String::new(), &mut out);
        out
    }
}

/// Everything wrong with a recipe Document.
pub(crate) fn check_recipe(recipe: &Value) -> Vec<Finding> {
    static RECIPE: OnceLock<Node> = OnceLock::new();
    let node = RECIPE.get_or_init(|| {
        let schema = parse(include_str!("../schemas/v2-recipe.json"));
        compile(&schema).expect("the recipe schema compiles")
    });
    let mut out = Vec::new();
    check(node, recipe, &mut String::new(), &mut out);
    out
}

/// The rows of `document` in its format `format`; `None` for a format that has no schema.
pub(crate) fn table(document: Document, format: i64) -> Option<&'static Table> {
    static TABLES: OnceLock<BTreeMap<(Document, i64), Table>> = OnceLock::new();
    let tables = TABLES.get_or_init(|| {
        SCHEMAS
            .iter()
            .map(|(document, format, text)| {
                let schema = parse(text);
                let rows = &schema["properties"][document.table()];
                let table = Table {
                    min: size(rows, "minItems").unwrap_or(0),
                    max: size(rows, "maxItems").unwrap_or(usize::MAX),
                    row: compile(&rows["items"]).expect("the schema compiles"),
                };
                ((*document, *format), table)
            })
            .collect()
    });
    tables.get(&(document, format))
}

macro_rules! schemas {
    ($($document:ident $format:literal $file:literal,)+) => {
        /// Every schema: its Document, format and text.
        const SCHEMAS: &[(Document, i64, &str)] = &[
            $((Document::$document, $format, include_str!(concat!("../schemas/", $file))),)+
        ];
    };
}

schemas! {
    Package 1 "v1-package.json",
    Geometry 1 "v1-geometry.json",
    Contacts 1 "v1-contacts.json",
    Configurations 1 "v1-configurations.json",
    Surfaces 1 "v1-surfaces.json",
    Materials 1 "v1-materials.json",
    Evidence 1 "v1-evidence.json",
    Variants 1 "v1-variants.json",
    Package 2 "v2-package.json",
    Surfaces 2 "v2-surfaces.json",
    Materials 2 "v2-materials.json",
    Evidence 2 "v2-evidence.json",
    Variants 2 "v2-variants.json",
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).expect("an embedded schema is JSON")
}

fn size(schema: &Value, key: &str) -> Option<usize> {
    schema[key].as_u64().map(|v| v as usize)
}

fn names(list: &Value) -> Vec<String> {
    let list = list.as_array().map_or(&[][..], Vec::as_slice);
    (list.iter().filter_map(Value::as_str).map(str::to_owned)).collect()
}

/// The [`Node`] a schema stands for, or the part that isn't understood.
fn compile(schema: &Value) -> Result<Node, String> {
    const KNOWN: &[&str] = &[
        "$schema",
        "additionalProperties",
        "anyOf",
        "const",
        "enum",
        "items",
        "maxItems",
        "maxLength",
        "maximum",
        "minItems",
        "minLength",
        "minProperties",
        "minimum",
        "oneOf",
        "pattern",
        "prefixItems",
        "properties",
        "propertyNames",
        "required",
        "type",
    ];
    let object = schema.as_object().ok_or("not a schema")?;
    if let Some(key) = object.keys().find(|k| !KNOWN.contains(&k.as_str())) {
        return Err(format!("the keyword {key}"));
    }
    if let Some(value) = object.get("const") {
        return Ok(Node::OneOf(vec![value.clone()]));
    }
    if let Some(values) = object.get("enum") {
        return Ok(Node::OneOf(values.as_array().ok_or("an enum")?.clone()));
    }
    if let Some(forms) = object.get("oneOf") {
        let forms = forms.as_array().ok_or("a oneOf")?;
        let real = forms.len() == 3
            && forms[0]["type"] == "integer"
            && forms[1]["pattern"]
                .as_str()
                .is_some_and(|p| p.contains('/'))
            && forms[2]["pattern"]
                .as_str()
                .is_some_and(|p| p.starts_with("^f:"));
        return match real {
            true => Ok(Node::Real),
            false => {
                // A form that is itself one of several, such as an edge's curve beside
                // `null`, brings its own forms along, so that `pick` sees every tag.
                let mut all = Vec::new();
                for form in forms {
                    match compile(form)? {
                        Node::Forms(inner) => all.extend(inner),
                        node => all.push(node),
                    }
                }
                Ok(Node::Forms(all))
            }
        };
    }
    match schema["type"].as_str() {
        Some("object") => {
            let properties = match object.get("properties") {
                Some(p) => (p.as_object().ok_or("properties")?.iter())
                    .map(|(k, v)| Ok((k.clone(), compile(v)?)))
                    .collect::<Result<_, String>>()?,
                None => BTreeMap::new(),
            };
            let extra = match &schema["additionalProperties"] {
                Value::Object(_) => Some((
                    Box::new(compile(&schema["additionalProperties"])?),
                    match object.get("propertyNames") {
                        None => Names::Any,
                        Some(rule) if rule.get("enum").is_some() => {
                            Names::Listed(names(&rule["enum"]))
                        }
                        Some(rule) => Names::Like(Box::new(compile(rule)?)),
                    },
                )),
                Value::Bool(false) => None,
                _ => return Err("an open object".into()),
            };
            Ok(Node::Object {
                properties,
                required: names(&schema["required"]),
                extra,
                min_properties: size(schema, "minProperties").unwrap_or(0),
                any_of: (schema["anyOf"]
                    .as_array()
                    .map_or(&[][..], Vec::as_slice)
                    .iter())
                .map(|group| names(&group["required"]))
                .collect(),
            })
        }
        Some("array") => match object.get("prefixItems") {
            Some(items) if schema["items"] == Value::Bool(false) => Ok(Node::Tuple(
                (items.as_array().ok_or("prefixItems")?.iter())
                    .map(compile)
                    .collect::<Result<_, _>>()?,
            )),
            Some(_) => Err("an open tuple".into()),
            None => Ok(Node::List {
                item: Box::new(compile(&schema["items"])?),
                min: size(schema, "minItems").unwrap_or(0),
                max: size(schema, "maxItems").unwrap_or(usize::MAX),
            }),
        },
        Some("integer") => Ok(Node::Integer {
            min: schema["minimum"].as_i64().unwrap_or(i64::MIN),
            max: schema["maximum"].as_i64().unwrap_or(i64::MAX),
        }),
        Some("string") => Ok(Node::Text {
            pattern: match schema["pattern"].as_str() {
                None => None,
                Some("^[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}$") => Some(Pattern::Uuid),
                Some("^[a-f0-9]{64}$" | "^[0-9a-f]{64}$") => Some(Pattern::Digest),
                Some("^[a-z][a-z0-9-]*$") => Some(Pattern::Role),
                Some("^-?(0|[1-9][0-9]*)(\\.[0-9]+)?$") => Some(Pattern::Decimal),
                Some(pattern) => return Err(format!("the pattern {pattern}")),
            },
            min: size(schema, "minLength").unwrap_or(0),
            max: size(schema, "maxLength").unwrap_or(usize::MAX),
        }),
        Some("null") => Ok(Node::Null),
        Some("boolean") => Ok(Node::Boolean),
        None if schema["type"].is_array() => Ok(Node::Forms(
            (names(&schema["type"]).iter())
                .map(|t| compile(&serde_json::json!({ "type": t })))
                .collect::<Result<_, _>>()?,
        )),
        _ => Err(format!("the type {}", schema["type"])),
    }
}

impl Pattern {
    fn matches(self, text: &str) -> bool {
        let hex = |s: &str| s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        match self {
            Pattern::Uuid => {
                let parts: Vec<&str> = text.split('-').collect();
                parts.iter().map(|p| p.len()).eq([8, 4, 4, 4, 12]) && parts.iter().all(|p| hex(p))
            }
            Pattern::Digest => text.len() == 64 && hex(text),
            Pattern::Role => {
                text.starts_with(|c: char| c.is_ascii_lowercase())
                    && (text.bytes()).all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
            }
            Pattern::Decimal => {
                let text = text.strip_prefix('-').unwrap_or(text);
                let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
                let (whole, rest) = match text.split_once('.') {
                    Some((whole, rest)) => (whole, Some(rest)),
                    None => (text, None),
                };
                digits(whole)
                    && (whole == "0" || !whole.starts_with('0'))
                    && rest.is_none_or(digits)
            }
        }
    }

    fn name(self) -> &'static str {
        match self {
            Pattern::Uuid => "a lowercase UUID",
            Pattern::Digest => "a lowercase SHA-256",
            Pattern::Role => "a lowercase name of letters, digits and dashes",
            Pattern::Decimal => "a decimal number",
        }
    }
}

/// Runs `inner` with `key` added to `path`.
fn within(path: &mut String, key: impl std::fmt::Display, inner: impl FnOnce(&mut String)) {
    use std::fmt::Write as _;
    let length = path.len();
    write!(path, "/{key}").expect("writing to a String");
    inner(path);
    path.truncate(length);
}

fn check(node: &Node, value: &Value, path: &mut String, out: &mut Vec<Finding>) {
    if out.len() >= MAX_FINDINGS {
        return;
    }
    let mut add =
        |code: Code, path: &str, message: String| out.push((code, path.to_owned(), message));
    match node {
        Node::Object {
            properties,
            required,
            extra,
            min_properties,
            any_of,
        } => {
            let Some(object) = value.as_object() else {
                return add(Code::StructureType, path, "must be an object".into());
            };
            for name in required {
                if !object.contains_key(name) {
                    add(Code::StructureMissing, path, format!("`{name}` is missing"));
                }
            }
            if object.len() < *min_properties {
                add(
                    Code::StructureMissing,
                    path,
                    "needs at least one field".into(),
                );
            }
            if !any_of.is_empty()
                && !any_of
                    .iter()
                    .any(|g| g.iter().all(|n| object.contains_key(n)))
            {
                let groups: Vec<String> = any_of
                    .iter()
                    .map(|g| format!("`{}`", g.join("` and `")))
                    .collect();
                add(
                    Code::StructureMissing,
                    path,
                    format!("needs {}", groups.join(" or ")),
                );
            }
            for (name, item) in object {
                let node = match (properties.get(name), extra) {
                    (Some(node), _) => node,
                    (None, Some((node, allowed))) if allowed.allow(name) => node,
                    _ => {
                        let name: String = name.chars().take(64).collect();
                        out.push((
                            Code::StructureUnknown,
                            path.clone(),
                            format!("`{name}` is not a field here"),
                        ));
                        continue;
                    }
                };
                within(path, name, |path| check(node, item, path, out));
            }
        }
        Node::List { item, min, max } => {
            let Some(list) = value.as_array() else {
                return add(Code::StructureType, path, "must be a list".into());
            };
            if list.len() < *min || list.len() > *max {
                let bounds = match (*min, *max) {
                    (a, b) if a == b => format!("{a}"),
                    (a, usize::MAX) => format!("at least {a}"),
                    (a, b) => format!("{a} to {b}"),
                };
                add(
                    Code::StructureLength,
                    path,
                    format!("has {} items, not {bounds}", list.len()),
                );
            }
            for (i, value) in list.iter().enumerate() {
                within(path, i, |path| check(item, value, path, out));
            }
        }
        Node::Tuple(items) => {
            let Some(list) = value.as_array() else {
                return add(Code::StructureType, path, "must be a list".into());
            };
            if list.len() != items.len() {
                return add(
                    Code::StructureLength,
                    path,
                    format!("has {} items, not {}", list.len(), items.len()),
                );
            }
            for (i, (node, value)) in items.iter().zip(list).enumerate() {
                within(path, i, |path| check(node, value, path, out));
            }
        }
        Node::Integer { min, max } => match value.as_i64() {
            None => add(Code::StructureType, path, "must be an integer".into()),
            Some(v) if v < *min || v > *max => {
                add(
                    Code::StructureValue,
                    path,
                    format!("{v} is not from {min} to {max}"),
                );
            }
            Some(_) => {}
        },
        Node::Text { pattern, min, max } => {
            let Some(text) = value.as_str() else {
                return add(Code::StructureType, path, "must be text".into());
            };
            let length = text.chars().count();
            if length < *min || length > *max {
                add(
                    Code::StructureLength,
                    path,
                    format!("has {length} characters, not {min} to {max}"),
                );
            } else if let Some(pattern) = pattern
                && !pattern.matches(text)
            {
                add(
                    Code::StructureValue,
                    path,
                    format!("is not {}", pattern.name()),
                );
            }
        }
        Node::OneOf(values) => {
            if !values.contains(value) {
                let list: Vec<String> = values.iter().map(Value::to_string).collect();
                add(
                    Code::StructureValue,
                    path,
                    format!("must be {}", list.join(" or ")),
                );
            }
        }
        Node::Null => {
            if !value.is_null() {
                add(Code::StructureType, path, "must be null".into());
            }
        }
        Node::Boolean => {
            if !value.is_boolean() {
                add(Code::StructureType, path, "must be true or false".into());
            }
        }
        Node::Real => {
            let bad = match value {
                Value::Number(_) => match value.as_i64() {
                    Some(v) if v.unsigned_abs() < 1 << 53 => None,
                    Some(_) => Some("is beyond 2^53 - 1"),
                    None => Some("is not an integer; write a fraction or `f:` bits"),
                },
                Value::String(text) => Real::parse(text).err().map(|e| e.reason()),
                _ => Some("must be a number"),
            };
            if let Some(reason) = bad {
                add(Code::NumberInvalid, path, reason.into());
            }
        }
        Node::Forms(forms) => match pick(forms, value) {
            Picked::Form(node) => check(node, value, path, out),
            Picked::UnknownTag(key, tag) => {
                let at = match key {
                    Some(key) => format!("{path}/{key}"),
                    None => format!("{path}/0"),
                };
                add(
                    Code::StructureKind,
                    &at,
                    format!("this version of REDA doesn't know `{tag}`"),
                );
            }
            Picked::None => add(
                Code::StructureType,
                path,
                "fits none of the allowed forms".into(),
            ),
        },
    }
}

enum Picked<'a> {
    Form(&'a Node),
    /// The tag's key (`None` for the first item of a tuple) and its unknown value.
    UnknownTag(Option<&'static str>, String),
    None,
}

/// The form `value` is written in, by its tag, else its length, else its type.
fn pick<'a>(forms: &'a [Node], value: &Value) -> Picked<'a> {
    let tag_is =
        |node: &Node, tag: &Value| matches!(node, Node::OneOf(values) if values.contains(tag));
    match value {
        Value::Object(object) => {
            for key in ["scope", "type", "op", "kind", "mode"] {
                let tagged = |node: &&Node| matches!(node, Node::Object { properties, .. } if properties.contains_key(key));
                if !forms.iter().any(|f| tagged(&f)) {
                    continue;
                }
                let Some(tag) = object.get(key) else {
                    // The first form says that the tag is missing.
                    return forms.iter().find(tagged).map_or(Picked::None, Picked::Form);
                };
                let form = forms.iter().find(|node| match node {
                    Node::Object { properties, .. } => {
                        properties.get(key).is_some_and(|n| tag_is(n, tag))
                    }
                    _ => false,
                });
                return match (form, tag.as_str()) {
                    (Some(form), _) => Picked::Form(form),
                    (None, Some(tag)) => {
                        Picked::UnknownTag(Some(key), tag.chars().take(64).collect())
                    }
                    (None, None) => Picked::None,
                };
            }
            let mut objects = forms.iter().filter(|n| matches!(n, Node::Object { .. }));
            match (objects.next(), objects.next()) {
                (Some(only), None) => Picked::Form(only),
                _ => Picked::None,
            }
        }
        Value::Array(list) => {
            let tagged = |node: &Node| matches!(node, Node::Tuple(items) if matches!(items.first(), Some(Node::OneOf(_))));
            if let (true, Some(tag)) = (forms.iter().any(tagged), list.first()) {
                let form = forms.iter().find(|node| {
                    matches!(node, Node::Tuple(items) if items.first().is_some_and(|n| tag_is(n, tag)))
                });
                return match (form, tag.as_str()) {
                    (Some(form), _) => Picked::Form(form),
                    (None, Some(tag)) => Picked::UnknownTag(None, tag.chars().take(64).collect()),
                    (None, None) => Picked::None,
                };
            }
            (forms.iter())
                .find(|node| match node {
                    Node::Tuple(items) => items.len() == list.len(),
                    Node::List { min, max, .. } => (*min..=*max).contains(&list.len()),
                    _ => false,
                })
                .map_or(Picked::None, Picked::Form)
        }
        Value::Null => {
            (forms.iter().find(|n| matches!(n, Node::Null))).map_or(Picked::None, Picked::Form)
        }
        Value::Number(_) => {
            let v = value.as_i64();
            let holds = |n: &&Node| matches!((n, v), (Node::Integer { min, max }, Some(v)) if (*min..=*max).contains(&v));
            (forms.iter().find(holds))
                .or_else(|| (forms.iter()).find(|n| matches!(n, Node::Integer { .. } | Node::Real)))
                .map_or(Picked::None, Picked::Form)
        }
        Value::String(_) => (forms.iter())
            .find(|n| matches!(n, Node::Text { .. } | Node::Real))
            .map_or(Picked::None, Picked::Form),
        Value::Bool(_) => {
            (forms.iter().find(|n| matches!(n, Node::Boolean))).map_or(Picked::None, Picked::Form)
        }
    }
}
