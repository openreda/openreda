//! `authoring.family.*`: the Parts of a family as a grid, seen and edited in a draft.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use reda_command::{Command, CommandError, Context, Kind, Meta, Need, Registry};
use reda_model::Uuid;
use reda_schematic::natural_cmp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::draft::{Named, taken_up};
use super::{Edited, author, edits, find, reads, revision_of};
use crate::authoring::definition::{Content, Definition, Table, name_of};
use crate::authoring::family::{Around, Column, Edit as Step, Grid, Shown, Sort, edit};
use crate::authoring::folder::{self, Want, family_of};
use crate::authoring::patch::diff;
use crate::authoring::validate::OrderCodes;
use crate::resolve::scoped::documents_in;

/// The most rows returned at once.
const MOST: usize = 100_000;

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(List);
    registry.add(Get);
    registry.add(Edit);
}

/// The family that is meant: the one given, or else the draft's only one.
fn family(definition: &Definition, given: Option<Uuid>) -> Result<Uuid, CommandError> {
    if let Some(given) = given {
        return Ok(given);
    }
    let is_family = |id: &Uuid| matches!(definition.get(*id), Some((Table::Families, _)));
    if let Some(root) = definition.root.filter(is_family) {
        return Ok(root);
    }
    let own = definition.records.get(&Table::Families).into_iter();
    let mut found: Vec<Uuid> = own.flat_map(|families| families.keys().copied()).collect();
    found.extend(definition.parts().filter_map(|(_, value)| family_of(value)));
    found.sort();
    found.dedup();
    match found[..] {
        [one] => Ok(one),
        [] => Err(CommandError::invalid_params(
            "/family",
            "the draft has nothing of a family; give the UUID of one of its Library",
        )),
        _ => {
            let named: Vec<String> = (found.iter())
                .map(|id| match definition.get(*id) {
                    Some((table, value)) => format!("{id} ({})", name_of(table, value)),
                    None => id.to_string(),
                })
                .collect();
            Err(CommandError::invalid_params(
                "/family",
                format!("say which family: {}", named.join(", ")),
            ))
        }
    }
}

const fn meta(id: &'static str, title: &'static str, description: &'static str) -> Meta {
    Meta {
        id,
        title,
        description,
        category: "library",
        icon: "part_edit",
        kind: Kind::File,
    }
}

struct List;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListParams {
    draft: Uuid,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct ListResult {
    /// By name.
    families: Vec<Listed>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Listed {
    #[serde(flatten)]
    family: Named,
    /// Whether the draft has the family or a Part of it.
    in_draft: bool,
}

impl Command for List {
    const META: Meta = meta(
        "authoring.family.list",
        "List Part Families",
        "Lists the families a draft can edit: those of its Library and those it brings itself.",
    );
    type Params = ListParams;
    type Output = ListResult;

    fn needs(&self, params: &Value) -> Vec<Need> {
        reads(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: ListParams) -> Result<ListResult, CommandError> {
        let (draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        let definition = draft.definition(None)?;
        let library = bench.library.as_ref().map(|(root, _)| root.as_path());
        let there = library.map_or(Ok(BTreeMap::new()), folder::families);
        let mut names = there.map_err(CommandError::rejected)?;
        let own = definition.records.get(&Table::Families).into_iter();
        let own = own
            .flatten()
            .map(|(id, v)| (*id, name_of(Table::Families, v)));
        names.extend(own);
        let used: BTreeSet<Uuid> = (definition.parts())
            .filter_map(|(_, value)| family_of(value))
            .chain(
                definition
                    .records
                    .get(&Table::Families)
                    .into_iter()
                    .flat_map(|f| f.keys().copied()),
            )
            .collect();
        let mut families: Vec<Listed> = (names.into_iter())
            .map(|(id, name)| Listed {
                family: Named { id, name },
                in_draft: used.contains(&id),
            })
            .collect();
        families.sort_by(|a, b| natural_cmp(&a.family.name, &b.family.name));
        Ok(ListResult { families })
    }
}

struct Get;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetParams {
    draft: Uuid,
    /// The family. Defaults to the only one the draft has something of.
    #[serde(default)]
    family: Option<Uuid>,
    /// Only the rows with each of these words in one of their values.
    #[serde(default)]
    filter: String,
    /// Defaults to the order of the Library's file.
    #[serde(default)]
    sort: Option<Sort>,
    #[serde(default)]
    offset: usize,
    /// How many rows, up to 100,000.
    #[serde(default = "hundred")]
    limit: usize,
    /// A checkpoint's name, `saved` or a revision. Defaults to the current one.
    #[serde(default)]
    revision: Option<String>,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

fn hundred() -> usize {
    100
}

#[derive(Debug, Serialize, JsonSchema)]
struct GetResult {
    draft: Uuid,
    revision: String,
    family: Uuid,
    name: String,
    columns: Vec<Column>,
    /// How many Parts the family has, and how many of them the filter lets through.
    total: usize,
    found: usize,
    rows: Vec<Shown>,
    /// The documents the family and the draft name, for a correction or an exception.
    documents: Vec<Named>,
}

/// The documents of `definition`, and those `family` names, by name.
fn documents(
    library: Option<&Path>,
    definition: &Definition,
    family: &Value,
) -> Result<Vec<Named>, CommandError> {
    let mut wanted = BTreeSet::new();
    documents_in(family, &mut wanted);
    let own = definition
        .records
        .get(&Table::Evidence)
        .into_iter()
        .flatten();
    let mut names: BTreeMap<Uuid, String> = own
        .map(|(id, value)| (*id, name_of(Table::Evidence, value)))
        .collect();
    if let Some(root) = library {
        let wants = (wanted.into_iter())
            .filter(|id| !names.contains_key(id))
            .map(|id| Want {
                table: Table::Evidence,
                id,
                family: None,
            })
            .collect();
        let shelf = folder::read(root, &wants).map_err(CommandError::rejected)?;
        let found = shelf.records.iter();
        names.extend(found.map(|(id, found)| (*id, name_of(found.table, &found.value))));
    }
    let mut out: Vec<Named> = (names.into_iter())
        .map(|(id, name)| Named { id, name })
        .collect();
    out.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    Ok(out)
}

impl Command for Get {
    const META: Meta = meta(
        "authoring.family.get",
        "Get Part Family",
        "Returns the Parts of a family as a grid: a row for each Manufacturer and \
                      MPN, a column for each property, and for each value whether the row gives \
                      it, the family's default does, or an exception with its reason. The rows \
                      are the Library's with what the draft changes over them. `filter`, `sort`, \
                      `offset` and `limit` pick what is returned.",
    );
    type Params = GetParams;
    type Output = GetResult;

    fn needs(&self, params: &Value) -> Vec<Need> {
        reads(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: GetParams) -> Result<GetResult, CommandError> {
        let (draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        let revision = revision_of(&draft, p.revision.as_deref())?;
        let definition = draft.definition(Some(&revision))?;
        let library = bench.library.as_ref().map(|(root, _)| root.as_path());
        let grid = Grid::of(library, &definition, family(&definition, p.family)?)?;
        let columns = grid.columns();
        if let Some(sort) = &p.sort
            && columns.iter().all(|c| c.name != sort.column)
        {
            let why = format!("the family has no column {:?}", sort.column);
            return Err(CommandError::invalid_params("/sort/column", why));
        }
        let history = library.map(folder::corrections).transpose();
        let mut history = history.map_err(CommandError::rejected)?.unwrap_or_default();
        let new = folder::pending(&history, &definition.corrections);
        history.extend(new);
        let documents = documents(library, &definition, &grid.value)?;
        let rows = grid.picked(&p.filter, p.sort.as_ref());
        Ok(GetResult {
            draft: p.draft,
            revision,
            family: grid.family,
            name: grid.name().to_owned(),
            total: grid.rows.len(),
            found: rows.len(),
            rows: (rows.into_iter().skip(p.offset))
                .take(p.limit.min(MOST))
                .map(|row| grid.shown(row, &columns, &history))
                .collect(),
            columns,
            documents,
        })
    }
}

struct Edit;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditParams {
    draft: Uuid,
    /// The revision the edits were made from. Refused with `conflict` when the draft has
    /// another now.
    expected_revision: String,
    /// The family. Defaults to the only one the draft has something of.
    #[serde(default)]
    family: Option<Uuid>,
    edits: Vec<Step>,
    /// The folder of its Library, when that isn't registered.
    #[serde(default)]
    path: Option<PathBuf>,
}

impl Command for Edit {
    const META: Meta = meta(
        "authoring.family.edit",
        "Edit Part Family",
        "Edits Parts of a family in a draft: `set` a value on any number of them, \
                      `clear` an exception, change the family's `default`, `add` a Part such as \
                      the same device on another reel, `correct` a value that was read wrong \
                      with the old one kept in its history, or `take_back` what the draft does \
                      to a Part. Only the rows it changes come into the draft. A Manufacturer \
                      and MPN that another Part has are refused. All edits are made, or none.",
    );
    type Params = EditParams;
    type Output = Edited;

    fn needs(&self, params: &Value) -> Vec<Need> {
        edits(params)
    }

    fn run(&self, cx: &mut Context<'_>, p: EditParams) -> Result<Edited, CommandError> {
        let author = author(cx)?;
        let (mut draft, bench) = find(cx, p.draft, p.path.as_deref())?;
        let held = draft.hold()?;
        draft.expect(&p.expected_revision)?;
        let before = draft.definition(None)?;
        let family = family(&before, p.family)?;
        let library = bench.library.as_ref().map(|(root, _)| root.as_path());
        let corrections = library.map(folder::corrections).transpose();
        let corrections = corrections
            .map_err(CommandError::rejected)?
            .unwrap_or_default();
        // Read once, and only for an edit that asks.
        let codes = OnceCell::new();
        let codes = || codes.get_or_init(|| OrderCodes::of(library));
        let around = Around {
            library,
            taken: &|maker, mpn| codes().part(maker, mpn),
            documented: &|id| codes().has_document(id),
            corrections: &corrections,
        };
        let after = edit(&before, family, &p.edits, &around, &mut || cx.new_id())?;
        let changed = diff(&before, &after);
        if after != before {
            let mut against = taken_up(&bench, &after)?;
            against.retain(|id, _| before.get(*id).is_none());
            draft.advance(&held, &after, &Content::new(), against, ("family", &author))?;
        }
        drop(held);
        Edited::of(&draft, &bench, changed)
    }
}
