//! `authoring.draft.submit` and `authoring.definition.*`: putting a whole definition in a
//! draft, and reading it back whole or in part.

use std::path::PathBuf;

use reda_command::{Command, CommandError, Context, Kind, Meta, Need, Registry};
use reda_model::Uuid;
use reda_package::sha256_hex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::draft::{pins_fit, taken_up};
use super::{Edited, Source, author, find, reads, revision_of, takes_source};
use crate::authoring::definition::{Definition, Table, canonical, name_of};
use crate::authoring::folder;
use crate::authoring::patch::diff;
use crate::authoring::store::Draft;

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(Submit);
    registry.add(Get);
    registry.add(Export);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Detail {
    /// The records by name, without what they hold.
    #[default]
    Summary,
    /// Everything, with the bytes of its files. Only this can be submitted again.
    Full,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Content {
    draft: Uuid,
    revision: String,
    /// Whether it is only a part of the definition, which can't take its place.
    partial: bool,
    /// The lists that were left out or shortened.
    omitted: Vec<String>,
    definition: Value,
}

/// The definition as asked for, and the lists that aren't whole in it.
fn content(
    draft: &Draft,
    definition: &Definition,
    detail: Detail,
    lists: Option<&[String]>,
    records: &[Uuid],
) -> Result<(Value, Vec<String>), CommandError> {
    draft.without_photos(definition)?;
    if let Some(other) = lists.into_iter().flatten().find(|l| {
        !matches!(
            l.as_str(),
            "resources" | "pins" | "omissions" | "corrections"
        ) && Table::ALL.iter().all(|t| t.name() != l.as_str())
    }) {
        let why = format!("a definition has no list {other:?}");
        return Err(CommandError::invalid_params("/lists", why));
    }
    if let Some(other) = records.iter().find(|id| definition.get(**id).is_none()) {
        let why = format!("the draft has no record {other}");
        return Err(CommandError::invalid_params("/records", why));
    }
    let whole = lists.is_none() && records.is_empty();
    if detail == Detail::Full && whole {
        // What the definition doesn't name any more isn't handed on.
        let mut definition = definition.clone();
        definition.resources = folder::named(&definition, &|digest| draft.content(digest));
        let bytes = |digest: &str| {
            let why = || format!("the draft's file {digest} is missing or damaged");
            draft.content(digest).ok_or_else(why)
        };
        let value = definition.whole(&bytes).map_err(CommandError::rejected)?;
        return Ok((value, Vec::new()));
    }
    let mut out = definition.value();
    let mut omitted = vec!["content".to_owned()];
    let mut summarised = false;
    let wanted = |name: &str| lists.is_none_or(|lists| lists.iter().any(|l| l == name));
    let mut left_out = Vec::new();
    for table in Table::ALL {
        let name = table.name();
        let had = out[name].as_array().map_or(0, Vec::len);
        if !wanted(name) {
            left_out.push((name, had));
            continue;
        }
        let rows = definition.records.get(&table).into_iter().flatten();
        let rows: Vec<&Value> = rows
            .filter(|(id, _)| records.is_empty() || records.contains(id))
            .map(|(_, value)| value)
            .collect();
        // Records asked for by name are given whole.
        let short = detail == Detail::Summary && records.is_empty();
        if rows.len() != had || (short && had > 0) {
            omitted.push(name.to_owned());
        }
        summarised |= short;
        out[name] = match short {
            true => (rows.into_iter())
                .map(|value| json!({"id": table.id(value), "name": name_of(table, value)}))
                .collect(),
            false => rows.into_iter().cloned().collect(),
        };
    }
    for name in ["resources", "pins", "omissions", "corrections"] {
        if !wanted(name) {
            left_out.push((name, out[name].as_array().map_or(0, Vec::len)));
        }
    }
    // Not as an empty list, which would say that the draft has none of them.
    let fields = out.as_object_mut().expect("a definition is an object");
    for (name, had) in left_out {
        fields.remove(name);
        if had > 0 {
            omitted.push(name.to_owned());
        }
    }
    out["partial"] = true.into();
    out["summary"] = summarised.into();
    Ok((out, omitted))
}

struct Submit;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SubmitParams {
    draft: Uuid,
    /// The revision the definition takes the place of.
    expected_revision: String,
    /// The whole definition. A summary or an export of some fields is refused.
    source: Source,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

impl Command for Submit {
    const META: Meta = Meta {
        id: "authoring.draft.submit",
        title: "Submit Part Definition",
        description: "Puts a whole definition in place of the one in the draft, and returns what is \
         different. Every record must be one a Library could hold and every file must have \
         the digest it is named by; if one isn't, the draft stays as it was. Files the draft \
         has already needn't be given again.",
        category: "library",
        icon: "part_edit",
        kind: Kind::File,
    };
    type Params = SubmitParams;
    type Output = Edited;

    fn paths(&self) -> &'static [&'static str] {
        &["path", "source/path", "source/folder"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        takes_source(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: SubmitParams) -> Result<Edited, CommandError> {
        let author = author(cx)?;
        let (mut draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        let held = draft.hold()?;
        draft.expect(&p.expected_revision)?;
        let before = draft.definition(None)?;
        let (after, content) = p.source.read(&|digest| draft.content(digest))?;
        draft.without_photos(&after)?;
        pins_fit(&bench, &after)?;
        let changed = diff(&before, &after);
        if after != before {
            let mut against = taken_up(&bench, &after)?;
            against.retain(|id, _| before.get(*id).is_none());
            draft.advance(&held, &after, &content, against, ("submit", &author))?;
        }
        drop(held);
        Edited::of(&draft, &bench, changed)
    }
}

struct Get;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetParams {
    draft: Uuid,
    /// A checkpoint's name, `saved` or a revision. Defaults to the current one.
    #[serde(default)]
    revision: Option<String>,
    /// Defaults to a summary.
    #[serde(default)]
    detail: Detail,
    /// Only these lists, such as `materials`.
    #[serde(default)]
    lists: Option<Vec<String>>,
    /// Only these records, whole.
    #[serde(default)]
    records: Vec<Uuid>,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

impl Command for Get {
    const META: Meta = Meta {
        id: "authoring.definition.get",
        title: "Get Part Definition",
        description: "Returns the definition in a draft: a summary, some of its lists or \
                      records, or with `detail: full` all of it with the bytes of its files, \
                      which `authoring.draft.submit` takes back unchanged. What isn't whole is \
                      marked `partial` and can't be submitted.",
        category: "library",
        icon: "part_edit",
        kind: Kind::File,
    };
    type Params = GetParams;
    type Output = Content;

    fn needs(&self, params: &Value) -> Vec<Need> {
        reads(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: GetParams) -> Result<Content, CommandError> {
        let (draft, _) = find(cx, p.draft, p.path.as_deref())?;
        let revision = revision_of(&draft, p.revision.as_deref())?;
        let definition = draft.definition(Some(&revision))?;
        let lists = p.lists.as_deref();
        let (value, omitted) = content(&draft, &definition, p.detail, lists, &p.records)?;
        Ok(Content {
            draft: p.draft,
            revision,
            partial: !omitted.is_empty(),
            omitted,
            definition: value,
        })
    }
}

struct Export;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExportParams {
    draft: Uuid,
    /// The file to write. One that is there is replaced.
    path: PathBuf,
    /// A checkpoint's name, `saved` or a revision. Defaults to the current one.
    #[serde(default)]
    revision: Option<String>,
    /// Defaults to `full`.
    #[serde(default = "full")]
    detail: Detail,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    library: Option<PathBuf>,
}

fn full() -> Detail {
    Detail::Full
}

#[derive(Debug, Serialize, JsonSchema)]
struct Exported {
    draft: Uuid,
    revision: String,
    path: PathBuf,
    /// The digest of the file.
    sha256: String,
    partial: bool,
    omitted: Vec<String>,
}

impl Command for Export {
    const META: Meta = Meta {
        id: "authoring.definition.export",
        title: "Export Part Definition…",
        description: "Writes the definition in a draft to one JSON file with everything it \
                      needs, to submit to another Library or draft. The same definition is \
                      always the same file. The photos of its review stay in the draft.",
        category: "library",
        icon: "part_edit",
        kind: Kind::File,
    };
    type Params = ExportParams;
    type Output = Exported;

    fn paths(&self) -> &'static [&'static str] {
        &["library", "path"]
    }

    fn needs(&self, params: &Value) -> Vec<Need> {
        let mut needs = vec![Need::own(reda_command::Permission::Read)];
        needs.extend(Need::reads(params, &["library"]));
        needs.extend(Need::writes(params, &["path"]));
        needs
    }

    fn run(&self, cx: &mut Context<'_>, p: ExportParams) -> Result<Exported, CommandError> {
        let (draft, _) = find(cx, p.draft, p.library.as_deref())?;
        let revision = revision_of(&draft, p.revision.as_deref())?;
        let definition = draft.definition(Some(&revision))?;
        let (value, omitted) = content(&draft, &definition, p.detail, None, &[])?;
        let text = canonical(&value);
        crate::fs::write_in_folder(&p.path, text.as_bytes())
            .map_err(|e| CommandError::internal(format!("writing {}: {e}", p.path.display())))?;
        Ok(Exported {
            draft: p.draft,
            revision,
            path: p.path,
            sha256: sha256_hex(text.as_bytes()),
            partial: !omitted.is_empty(),
            omitted,
        })
    }
}
