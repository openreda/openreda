//! The Parts of a family as a grid: a row for each Manufacturer and MPN, a column for each
//! property. The grid shows the Library's
//! rows with what a draft changes over them. An edit takes only the rows it changes into the
//! draft, however many the family has, and goes to where a value comes from: the row itself,
//! the family's default, or an exception with its reason.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use reda_command::CommandError;
use reda_library::{OrderCode, searchable};
use reda_model::Uuid;
use reda_schematic::natural_cmp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::definition::{Definition, Table, normal};
use super::folder::{Want, family_of, family_rows, pending, read};

/// What tells a Part from every other in its Library.
pub(super) const IDENTITY: [&str; 2] = ["Manufacturer", "MPN"];

/// Where the values of a column come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Given {
    /// Each row gives its own.
    Row,
    /// The family's default, for every row that has no exception.
    Default,
    /// Only the rows with an exception have one.
    Exception,
}

#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Column {
    pub name: String,
    pub from: Given,
    /// The family's default, when it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
}

/// How a row stands to the Library.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    /// As the Library has it.
    Library,
    /// The draft changes it.
    Changed,
    /// The draft adds it.
    New,
}

/// A row of a family, by its Part.
#[derive(Clone, Debug)]
pub struct Row {
    pub id: Uuid,
    /// As in the family's `parts.json`.
    pub value: Value,
    pub standing: Standing,
}

/// A row as the grid shows it.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Shown {
    pub id: Uuid,
    pub standing: Standing,
    /// The value in each column, `null` where there is none.
    pub values: Vec<Value>,
    /// The exceptions among them by their property: value, reason and evidence.
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub exceptions: Map<String, Value>,
    /// What was corrected, the oldest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub corrections: Vec<Value>,
}

/// A family with all its rows.
pub struct Grid {
    pub family: Uuid,
    /// As its `family.json`.
    pub value: Value,
    pub rows: Vec<Row>,
}

/// The column to sort by.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sort {
    pub column: String,
    #[serde(default)]
    pub descending: bool,
}

fn own_value<'a>(row: &'a Value, name: &str) -> Option<&'a Value> {
    let exception = row["exceptions"].get(name).map(|e| &e["value"]);
    exception.or_else(|| row["properties"].get(name))
}

/// The value of the property `name` that the Part `value` has, a row of a family or a file of
/// its own; `family` finds families.
pub(super) fn part_value<'a>(
    value: &'a Value,
    name: &str,
    family: &dyn Fn(Uuid) -> Option<&'a Value>,
) -> Option<Value> {
    let Some(row) = value.get("row") else {
        return value["fields"].get(name.to_lowercase()).cloned();
    };
    let whole = || family_of(value).and_then(family)?["defaults"].get(name);
    own_value(row, name).or_else(whole).cloned()
}

impl Grid {
    /// The family `id` as `definition` has it over the Library at `library`.
    pub fn of(
        library: Option<&Path>,
        definition: &Definition,
        id: Uuid,
    ) -> Result<Grid, CommandError> {
        let unreadable = |why: String| CommandError::rejected(why);
        let own = (definition.records.get(&Table::Families)).and_then(|f| f.get(&id));
        let value = match (own, library) {
            (Some(own), _) => Some(own.clone()),
            (None, None) => None,
            (None, Some(root)) => {
                let want = Want {
                    table: Table::Families,
                    id,
                    family: None,
                };
                let mut shelf = read(root, &BTreeSet::from([want])).map_err(unreadable)?;
                shelf.records.remove(&id).map(|found| found.value)
            }
        };
        let value = value.ok_or_else(|| {
            CommandError::not_found(format!(
                "neither the draft nor its Library has a family {id}"
            ))
        })?;
        let there = library.map_or(Ok(Vec::new()), |root| family_rows(root, id));
        let there = there.map_err(unreadable)?;
        let mut mine: BTreeMap<Uuid, &Value> = definition.parts().collect();
        let mut rows = Vec::new();
        for row in there {
            let Some(part) = row["id"].as_str().and_then(|id| id.parse().ok()) else {
                continue; // The check of the Library says so.
            };
            let (value, standing) = match mine.remove(&part) {
                None => (row, Standing::Library),
                // The draft moves it to another family.
                Some(own) if family_of(own) != Some(id) => continue,
                Some(own) if own["row"] == row => (row, Standing::Library),
                Some(own) => (own["row"].clone(), Standing::Changed),
            };
            rows.push(Row {
                id: part,
                value,
                standing,
            });
        }
        let new = mine.into_iter().filter(|(_, v)| family_of(v) == Some(id));
        rows.extend(new.map(|(part, value)| Row {
            id: part,
            value: value["row"].clone(),
            standing: Standing::New,
        }));
        Ok(Grid {
            family: id,
            value,
            rows,
        })
    }

    pub fn name(&self) -> &str {
        self.value["name"].as_str().unwrap_or_default()
    }

    fn default(&self, name: &str) -> Option<&Value> {
        self.value["defaults"].get(name)
    }

    fn is_input(&self, name: &str) -> bool {
        let mut inputs = self.value["inputs"].as_array().into_iter().flatten();
        inputs.any(|input| input == name)
    }

    /// The value `row` has for the property `name`, its own or the family's.
    pub fn value_of<'a>(&'a self, row: &'a Value, name: &str) -> Option<&'a Value> {
        own_value(row, name).or_else(|| self.default(name))
    }

    /// The columns: what tells Parts apart, what each row gives, the defaults, and what only
    /// exceptions have.
    pub fn columns(&self) -> Vec<Column> {
        let inputs = self.value["inputs"].as_array().into_iter().flatten();
        let mut names: Vec<&str> = inputs.filter_map(Value::as_str).collect();
        let defaults = self.value["defaults"].as_object().into_iter().flatten();
        names.extend(defaults.map(|(name, _)| name.as_str()));
        let exceptions = self
            .rows
            .iter()
            .filter_map(|r| r.value["exceptions"].as_object());
        let exceptions: BTreeSet<&str> = exceptions
            .flat_map(|e| e.keys().map(String::as_str))
            .collect();
        names.extend(exceptions);
        let mut seen = BTreeSet::new();
        names.retain(|name| seen.insert(*name));
        names.sort_by_key(|name| IDENTITY.iter().position(|i| i == name).unwrap_or(2));
        let column = |name: &str| Column {
            name: name.to_owned(),
            from: match (self.is_input(name), self.default(name)) {
                (true, _) => Given::Row,
                (false, Some(_)) => Given::Default,
                (false, None) => Given::Exception,
            },
            default: self.default(name).cloned(),
        };
        names.into_iter().map(column).collect()
    }

    /// The rows with every word of `filter` in one of their values, in the order of `sort`.
    pub fn picked(&self, filter: &str, sort: Option<&Sort>) -> Vec<&Row> {
        let words: Vec<String> = filter.split_whitespace().map(searchable).collect();
        let columns = self.columns();
        let fits = |row: &&Row| {
            let mut text = String::new();
            if !words.is_empty() {
                for column in &columns {
                    text += &searchable(&plain(self.value_of(&row.value, &column.name)));
                    text.push('\n');
                }
            }
            words.iter().all(|word| text.contains(word.as_str()))
        };
        let mut rows: Vec<&Row> = self.rows.iter().filter(fits).collect();
        if let Some(sort) = sort {
            let mut keyed: Vec<(String, &Row)> = (rows.into_iter())
                .map(|row| (plain(self.value_of(&row.value, &sort.column)), row))
                .collect();
            keyed.sort_by(|a, b| match sort.descending {
                false => natural_cmp(&a.0, &b.0),
                true => natural_cmp(&b.0, &a.0),
            });
            rows = keyed.into_iter().map(|(_, row)| row).collect();
        }
        rows
    }

    /// `row` with its value in each of `columns`.
    pub fn shown(&self, row: &Row, columns: &[Column], corrections: &[Value]) -> Shown {
        let id = row.id.to_string();
        let values = columns.iter().map(|column| {
            let value = self.value_of(&row.value, &column.name);
            value.cloned().unwrap_or_default()
        });
        Shown {
            id: row.id,
            standing: row.standing,
            values: values.collect(),
            exceptions: row.value["exceptions"]
                .as_object()
                .cloned()
                .unwrap_or_default(),
            corrections: (corrections.iter())
                .filter(|c| c["target"] == id.as_str())
                .cloned()
                .collect(),
        }
    }
}

/// Every Part of `definition` by its UUID, each with all it has: what its row gives, the
/// exceptions, and what comes from its family.
pub fn resolved_parts(
    library: Option<&Path>,
    definition: &Definition,
) -> Result<Vec<Value>, CommandError> {
    let families: BTreeSet<Uuid> = (definition.parts())
        .filter_map(|(_, value)| family_of(value))
        .collect();
    let own = definition.records.get(&Table::Families);
    let own = |id: &Uuid| own.and_then(|own| own.get(id));
    let wants = (families.iter().copied())
        .filter(|id| own(id).is_none())
        .map(|id| Want {
            table: Table::Families,
            id,
            family: None,
        })
        .collect();
    let shelf = library.map(|root| read(root, &wants)).transpose();
    let shelf = shelf.map_err(CommandError::rejected)?.unwrap_or_default();
    let out = definition.parts().map(|(id, value)| {
        let Some(row) = value.get("row") else {
            return json!({"id": id, "properties": value["fields"]});
        };
        let family = family_of(value);
        let whole = family.and_then(|id| {
            let there = || shelf.records.get(&id).map(|found| &found.value);
            own(&id).or_else(there)
        });
        let mut all = whole
            .and_then(|whole| whole["defaults"].as_object().cloned())
            .unwrap_or_default();
        all.extend(row["properties"].as_object().cloned().unwrap_or_default());
        for (name, exception) in row["exceptions"].as_object().into_iter().flatten() {
            all.insert(name.clone(), exception["value"].clone());
        }
        json!({"id": id, "family": family, "properties": all})
    });
    Ok(out.collect())
}

/// A value as a cell shows it.
pub(crate) fn plain(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// A place in a document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Place {
    /// The document, one of the draft's or the Library's evidence.
    pub evidence: Uuid,
    pub page: String,
    /// The table, figure or heading.
    pub place: String,
}

/// One edit of a family.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    /// Gives Parts this value. Where the family has a default or declares nothing, that is an
    /// exception, which needs a `reason` and `evidence`.
    Set {
        parts: Vec<Uuid>,
        property: String,
        /// Text, a whole number, or true or false.
        value: Value,
        #[serde(default)]
        reason: Option<String>,
        /// The documents that say so.
        #[serde(default)]
        evidence: Vec<Uuid>,
    },
    /// Takes the own value or the exception of Parts away, so that the family's default holds.
    Clear { parts: Vec<Uuid>, property: String },
    /// Changes the family's default, for every Part without a value of its own.
    Default { property: String, value: Value },
    /// Adds a Part: a Manufacturer and MPN the Library doesn't have yet, such as the same
    /// device on another reel.
    Add {
        /// Its UUID; a new one when left out.
        #[serde(default)]
        id: Option<Uuid>,
        /// A Part to start from. Everything but what `properties` has is copied.
        #[serde(default)]
        like: Option<Uuid>,
        properties: BTreeMap<String, Value>,
    },
    /// Corrects a value that was read wrong. The Part stays the same one, and the old value
    /// goes into its history.
    Correct {
        part: Uuid,
        property: String,
        value: Value,
        reason: String,
        /// Where the right value stands.
        source: Place,
    },
    /// Takes back all the draft does to Parts. One it added is gone.
    TakeBack { parts: Vec<Uuid> },
}

/// What an edit looks things up in besides the grid.
pub struct Around<'a> {
    pub library: Option<&'a Path>,
    /// Who has a Manufacturer's order code in the Library.
    pub taken: &'a dyn Fn(&str, &str) -> Option<Uuid>,
    /// Whether the Library has a document.
    pub documented: &'a dyn Fn(Uuid) -> bool,
    /// The corrections the Library has.
    pub corrections: &'a [Value],
}

/// Makes every edit of the family `family` in `from`, or none. `Err` says which one failed.
pub fn edit(
    from: &Definition,
    family: Uuid,
    edits: &[Edit],
    around: &Around<'_>,
    new_id: &mut dyn FnMut() -> Uuid,
) -> Result<Definition, CommandError> {
    let mut work = Work {
        grid: Grid::of(around.library, from, family)?,
        out: from.clone(),
        around,
        touched: BTreeSet::new(),
        places: BTreeMap::new(),
    };
    for (at, row) in work.grid.rows.iter().enumerate() {
        work.places.insert(row.id, at);
    }
    for (i, edit) in edits.iter().enumerate() {
        work.one(edit, new_id).map_err(|(code, why)| {
            let mut error = CommandError::rejected(format!("edit {i}: {why}. Nothing was changed"));
            error.details = Some(json!({"diagnostic": code, "edit": i}));
            error
        })?;
    }
    work.finish()
}

/// Why an edit is refused: a diagnostic's code, and the words.
type Refused = (&'static str, String);

fn refused<T>(why: impl Into<String>) -> Result<T, Refused> {
    Err(("family.edit", why.into()))
}

struct Work<'a> {
    grid: Grid,
    out: Definition,
    around: &'a Around<'a>,
    /// The rows that changed.
    touched: BTreeSet<Uuid>,
    /// Where each Part is among the rows.
    places: BTreeMap<Uuid, usize>,
}

impl Work<'_> {
    fn row(&self, part: Uuid) -> Result<usize, Refused> {
        let at = self.places.get(&part).copied();
        at.ok_or_else(|| ("family.edit", format!("the family has no Part {part}")))
    }

    fn name(&self, at: usize) -> String {
        let row = &self.grid.rows[at];
        match plain(self.grid.value_of(&row.value, "MPN")) {
            mpn if mpn.is_empty() => row.id.to_string(),
            mpn => mpn,
        }
    }

    /// Whether the Library has the Part, so that others may use it.
    fn is_accepted(&self, at: usize) -> bool {
        self.grid.rows[at].standing != Standing::New
    }

    fn one(&mut self, edit: &Edit, new_id: &mut dyn FnMut() -> Uuid) -> Result<(), Refused> {
        match edit {
            Edit::Set {
                parts,
                property,
                value,
                reason,
                evidence,
            } => {
                fits(value)?;
                for part in parts {
                    let at = self.row(*part)?;
                    let now = self.grid.value_of(&self.grid.rows[at].value, property);
                    if now == Some(value) {
                        continue;
                    }
                    if self.is_accepted(at) && IDENTITY.contains(&property.as_str()) {
                        return Err((
                            "identity.changed",
                            format!(
                                "{} is in the Library, and its {property} tells it from others. \
                                 If it was read wrong, use `correct`; for another product, `add` \
                                 a Part",
                                self.name(at)
                            ),
                        ));
                    }
                    self.set(at, property, value, reason.as_deref(), evidence)?;
                }
                self.check_codes(parts, property)
            }
            Edit::Clear { parts, property } => {
                for part in parts {
                    let at = self.row(*part)?;
                    if self.grid.is_input(property) && !has_exception(&self.grid.rows[at], property)
                    {
                        return refused(format!(
                            "every row gives its own {property}, so {} can't be without",
                            self.name(at)
                        ));
                    }
                    let row = &mut self.grid.rows[at].value;
                    if let Some(exceptions) = row["exceptions"].as_object_mut()
                        && exceptions.remove(property).is_some()
                    {
                        self.touched.insert(*part);
                    }
                }
                self.check_codes(parts, property)
            }
            Edit::Default { property, value } => {
                fits(value)?;
                if self.grid.is_input(property) {
                    return refused(format!(
                        "every row gives its own {property}, so the family has no default for it"
                    ));
                }
                let defaults = &mut self.grid.value["defaults"];
                if defaults.is_null() {
                    *defaults = json!({});
                }
                defaults[property.as_str()] = value.clone();
                let family = self.grid.value.clone();
                self.out.put(Table::Families, self.grid.family, family);
                Ok(())
            }
            Edit::Add {
                id,
                like,
                properties,
            } => {
                let id = id.unwrap_or_else(&mut *new_id);
                if self.places.contains_key(&id) || self.out.get(id).is_some() {
                    return Err((
                        "identity.duplicate",
                        format!("there is a record {id} already"),
                    ));
                }
                let mut value = match like {
                    Some(like) => self.grid.rows[self.row(*like)?].value.clone(),
                    None => json!({"properties": {}, "exceptions": {}}),
                };
                value["id"] = json!(id);
                let at = self.grid.rows.len();
                self.grid.rows.push(Row {
                    id,
                    value,
                    standing: Standing::New,
                });
                self.places.insert(id, at);
                self.touched.insert(id);
                for (property, value) in properties {
                    fits(value)?;
                    if self.grid.value_of(&self.grid.rows[at].value, property) != Some(value) {
                        if !self.grid.is_input(property) {
                            return refused(format!(
                                "{property} isn't something each row gives. Add the Part, then \
                                 `set` it with a reason"
                            ));
                        }
                        self.set(at, property, value, None, &[])?;
                    }
                }
                self.check_codes(&[id], IDENTITY[0])
            }
            Edit::Correct {
                part,
                property,
                value,
                reason,
                source,
            } => {
                fits(value)?;
                let at = self.row(*part)?;
                self.correct(at, property, value, (reason, source), new_id())?;
                self.check_codes(&[*part], property)
            }
            Edit::TakeBack { parts } => {
                for part in parts {
                    self.row(*part)?;
                    if let Some(rows) = self.out.records.get_mut(&Table::Parts) {
                        rows.remove(part);
                    }
                    self.touched.remove(part);
                    let part = part.to_string();
                    let new = pending(self.around.corrections, &self.out.corrections);
                    (self.out.corrections)
                        .retain(|c| c["target"] != part.as_str() || !new.contains(c));
                }
                // The rows as the Library has them are read again.
                self.flush()?;
                self.grid = Grid::of(self.around.library, &self.out, self.grid.family)
                    .map_err(|e| ("family.edit", e.message))?;
                let rows = self.grid.rows.iter().enumerate();
                self.places = rows.map(|(at, row)| (row.id, at)).collect();
                Ok(())
            }
        }
    }

    /// Gives the row at `at` this value, where the property is given.
    fn set(
        &mut self,
        at: usize,
        property: &str,
        value: &Value,
        reason: Option<&str>,
        evidence: &[Uuid],
    ) -> Result<(), Refused> {
        let is_input = self.grid.is_input(property);
        // An exception goes when the family says the same.
        let same = !is_input && self.grid.default(property) == Some(value);
        let name = self.name(at);
        let row = &mut self.grid.rows[at];
        self.touched.insert(row.id);
        if !row.value["exceptions"].is_object() {
            row.value["exceptions"] = json!({});
        }
        if is_input || same {
            if is_input {
                row.value["properties"][property] = value.clone();
            }
            if let Some(exceptions) = row.value["exceptions"].as_object_mut() {
                exceptions.remove(property);
            }
            return Ok(());
        }
        let known = row.value["exceptions"].get(property);
        let reason = (reason.map(str::trim).filter(|r| !r.is_empty()))
            .or_else(|| known.and_then(|k| k["reason"].as_str()));
        let evidence = match (evidence, known) {
            ([], Some(known)) => known["evidence"].clone(),
            (given, _) => json!(given),
        };
        let documented = evidence.as_array().is_some_and(|e| !e.is_empty());
        let (Some(reason), true) = (reason, documented) else {
            return Err((
                "family.exception",
                format!(
                    "{property} of {name} would be an exception from its family, which needs a \
                     `reason` and the `evidence` for it"
                ),
            ));
        };
        let exception = json!({"value": value, "reason": reason, "evidence": evidence});
        row.value["exceptions"][property] = exception;
        Ok(())
    }

    fn correct(
        &mut self,
        at: usize,
        property: &str,
        value: &Value,
        (reason, source): (&str, &Place),
        id: Uuid,
    ) -> Result<(), Refused> {
        let name = self.name(at);
        if !self.is_accepted(at) {
            return refused(format!(
                "{name} isn't in the Library yet, so there is nothing to correct; `set` it"
            ));
        }
        if reason.trim().is_empty() {
            return refused("a correction needs a `reason`");
        }
        let there = |id| match self.out.get(id) {
            Some((table, _)) => table == Table::Evidence,
            None => (self.around.documented)(id),
        };
        if !there(source.evidence) {
            return Err((
                "evidence.missing",
                format!(
                    "neither the draft nor the Library has the document {}",
                    source.evidence
                ),
            ));
        }
        let row = &mut self.grid.rows[at];
        let Some(old) = own_value(&row.value, property).cloned() else {
            return refused(format!(
                "{name} has no {property} of its own. Correct the family's default for all its \
                 Parts, or `set` an exception"
            ));
        };
        if old == *value {
            return refused(format!(
                "the {property} of {name} is {} already",
                plain(Some(value))
            ));
        }
        match row.value["exceptions"].get_mut(property) {
            Some(exception) => exception["value"] = value.clone(),
            None => row.value["properties"][property] = value.clone(),
        }
        self.touched.insert(row.id);
        let part = row.id;
        let target = part.to_string();
        let mut known: BTreeSet<&str> = BTreeSet::new();
        for one in (self.around.corrections.iter()).chain(&self.out.corrections) {
            if one["target"] == target.as_str() {
                known.extend(one["id"].as_str());
            }
        }
        let index = known.len();
        self.out.corrections.push(json!({
            "id": id, "target": part, "index": index, "property": property,
            "old": old, "new": value, "reason": reason.trim(), "source": source,
        }));
        Ok(())
    }

    /// Refuses `parts` that have the Manufacturer and MPN of another Part, after a change of
    /// `property`.
    fn check_codes(&self, parts: &[Uuid], property: &str) -> Result<(), Refused> {
        if !IDENTITY.contains(&property) {
            return Ok(());
        }
        let code = |value: &Value| IDENTITY.map(|name| plain(self.grid.value_of(value, name)));
        let key = |[maker, mpn]: &[String; 2]| OrderCode::new(maker, mpn);
        let mut here: BTreeMap<OrderCode, Vec<Uuid>> = BTreeMap::new();
        for row in &self.grid.rows {
            (here.entry(key(&code(&row.value))).or_default()).push(row.id);
        }
        for part in parts {
            let own = code(&self.grid.rows[self.row(*part)?].value);
            let [maker, mpn] = &own;
            let own = key(&own);
            if !own.is_whole() {
                continue;
            }
            let other = here[&own].iter().copied().find(|id| id != part);
            // One of this family is here as the draft has it.
            let other = other.or_else(|| {
                let taken = (self.around.taken)(maker, mpn);
                taken.filter(|id| !self.places.contains_key(id))
            });
            if let Some(other) = other {
                return Err((
                    "identity.order_code",
                    format!("{maker} {mpn} is Part {other} already"),
                ));
            }
        }
        Ok(())
    }

    /// Puts the changed rows in the definition.
    fn flush(&mut self) -> Result<(), Refused> {
        for part in std::mem::take(&mut self.touched) {
            let row = &self.grid.rows[self.row(part)?].value;
            let value = json!({"family": self.grid.family, "row": row});
            let value = normal(Table::Parts, &value).map_err(|(at, why)| {
                let why = format!("the row of {part}: {at} {why}");
                ("family.edit", why)
            })?;
            self.out.put(Table::Parts, part, value);
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Definition, CommandError> {
        (self.flush())
            .map_err(|(_, why)| CommandError::rejected(format!("{why}. Nothing was changed")))?;
        let family = self.grid.family;
        if let Some((table, value)) = self.out.get(family) {
            let value = normal(table, value).map_err(|(at, why)| {
                CommandError::rejected(format!("the family: {at} {why}. Nothing was changed"))
            })?;
            self.out.put(table, family, value);
        }
        Ok(self.out)
    }
}

fn has_exception(row: &Row, property: &str) -> bool {
    row.value["exceptions"].get(property).is_some()
}

/// Whether a property can have this value.
fn fits(value: &Value) -> Result<(), Refused> {
    let fits = value.is_i64() || value.is_boolean() || value.as_str().is_some();
    match fits {
        true => Ok(()),
        false => refused(format!(
            "a property is text, a whole number, or true or false, and not {value}"
        )),
    }
}
