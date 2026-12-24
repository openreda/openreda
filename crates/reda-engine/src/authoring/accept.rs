//! Accepting a draft: the records
//! somebody chose, all of them in one step or none.
//!
//! An approval is for a candidate, the digest of everything that was looked at: the
//! definition, the records it would make, every Part they change, what the checks say and
//! what people said about the claims. It is worked out again just before anything is
//! written. If one of those has changed, the approval is for something else and is refused.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use reda_command::CommandError;
use reda_model::Uuid;
use reda_package::sha256_hex;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};

use super::completeness::uuids;
use super::definition::{Definition, Table, name_of};
use super::folder::{self, Laid};
use super::patch::{Change as Difference, between};
use super::review::{Claim, Review, Standing, claims};
use super::store::{Author, Draft, Held, Origin, Status};
use super::validate::{
    Affected, Asked, Bench, Checked, Coverage, Diagnostic, Level, Pointer, Weight, check,
    diagnostic,
};
use crate::resolve::{
    Entry, MANIFEST, Pin, RESOLVED, RecordKind, Snapshot, files, manifest_of, tables,
};
use crate::store::transaction::{self, Change, Disk};

/// A record that would be accepted.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Proposed {
    pub id: Uuid,
    pub kind: &'static str,
    pub name: String,
    /// The revision the Library has accepted; `null` for a new record.
    pub from: Option<String>,
    pub to: String,
}

/// A record that the Library and the draft both changed.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Drifted {
    pub id: Uuid,
    pub name: String,
    pub files: Vec<String>,
}

/// What accepting a draft would do.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Preview {
    pub draft: Uuid,
    pub revision: String,
    /// The digest an approval is given for.
    pub candidate: String,
    /// The records that were chosen, with those they need.
    pub selection: Vec<Uuid>,
    /// How each differs from the Library's files.
    pub changes: Vec<Difference>,
    pub records: Vec<Proposed>,
    /// Every Part that would become another, also those the draft doesn't have.
    pub affected: Vec<Affected>,
    pub diagnostics: Vec<Diagnostic>,
    /// The warnings to acknowledge, by their `id`.
    pub to_acknowledge: Vec<String>,
    /// The records that changed in the Library since the draft took them up.
    pub drifted: Vec<Drifted>,
    pub coverage: Coverage,
    /// The files of the Library that would change, besides its accepted state.
    pub files: Vec<String>,
    /// Whether it could be accepted, once the warnings are acknowledged.
    pub eligible: bool,
}

/// What was accepted.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Accepted {
    pub draft: Uuid,
    pub candidate: String,
    pub records: Vec<Proposed>,
    pub affected: Vec<Affected>,
    /// The Library's revision before and after.
    pub library_from: String,
    pub library_to: String,
    pub files: Vec<String>,
    /// What went wrong after the Library had it all.
    pub problems: Vec<String>,
}

/// A preview, with what is needed to carry it out.
struct Plan {
    preview: Preview,
    definition: Definition,
    checked: Checked,
}

fn invalid(why: String) -> CommandError {
    CommandError::rejected(why)
}

/// The definition with only `selection` and what that needs; all of it when nothing is said.
fn select(
    draft: &Draft,
    mut definition: Definition,
    selection: Option<&BTreeSet<Uuid>>,
) -> Result<Definition, CommandError> {
    if let Some(selection) = selection {
        if selection.is_empty() {
            return Err(CommandError::invalid_params("/selection", "it is empty"));
        }
        let mut keep = BTreeSet::new();
        let mut open: Vec<Uuid> = selection.iter().copied().collect();
        if let Some(other) = open.iter().find(|id| definition.get(**id).is_none()) {
            let why = format!("the draft has no record {other}");
            return Err(CommandError::invalid_params("/selection", why));
        }
        while let Some(id) = open.pop() {
            let Some((table, value)) = definition.get(id) else {
                continue;
            };
            // Another Part that a rule or a finish names comes along only when it is chosen.
            let wanted = selection.contains(&id) || table != Table::Parts;
            if wanted && keep.insert(id) {
                uuids(value, &mut open);
            }
        }
        definition = definition.only(&keep);
    }
    definition.resources = folder::named(&definition, &|digest| draft.content(digest));
    Ok(definition)
}

/// What the review says that somebody has to see before they accept.
fn reviewed(definition: &Definition, claims: &[Claim]) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let of = |standing| claims.iter().filter(move |c| c.standing == standing);
    let place = |claim: &Claim| Pointer {
        record: claim.record,
        path: claim.path.clone(),
    };
    for claim in of(Standing::Rejected) {
        out.push(diagnostic(
            ("evidence.rejected", Weight::Error),
            format!("{} was rejected in the review", claim.about),
            vec![claim.record],
            vec![place(claim)],
        ));
    }
    for (standing, code, said) in [
        (
            Standing::Stale,
            "evidence.stale_review",
            "changed since their review",
        ),
        (
            Standing::Unreviewed,
            "evidence.unreviewed",
            "not yet compared with a document",
        ),
        (
            Standing::Unknown,
            "evidence.unknown",
            "looked for and still not known",
        ),
    ] {
        let mut by: BTreeMap<Uuid, Vec<&Claim>> = BTreeMap::new();
        for claim in of(standing) {
            by.entry(claim.record).or_default().push(claim);
        }
        for (record, claims) in by {
            let name = definition.get(record);
            let name = name.map_or(String::new(), |(table, value)| name_of(table, value));
            let about: Vec<&str> = claims.iter().map(|c| c.about.as_str()).collect();
            let message = format!("{name}: {} {said}: {}", about.len(), about.join(", "));
            let places = claims.into_iter().map(place).collect();
            out.push(diagnostic(
                (code, Weight::Warning),
                message,
                vec![record],
                places,
            ));
        }
    }
    out
}

fn plan(
    draft: &Draft,
    bench: &Bench,
    selection: Option<&BTreeSet<Uuid>>,
) -> Result<Plan, CommandError> {
    let whole = draft.definition(None)?;
    let definition = select(draft, whole, selection)?;
    draft.without_photos(&definition)?;
    let asked = Asked {
        level: Level::Full,
        incremental: false,
        again: false,
    };
    let checked = check(draft, &definition, bench, asked)?;
    let review = Review::of(draft)?;
    let mut diagnostics = checked.report.diagnostics.clone();
    diagnostics.extend(reviewed(&definition, &claims(&definition, &review)));
    diagnostics.sort_by(|a, b| (a.severity, a.group, &a.id).cmp(&(b.severity, b.group, &b.id)));

    let found = |id: Uuid| checked.shelf.records.get(&id);
    let mut drifted = Vec::new();
    for (table, id, value) in definition.iter() {
        let now = found(id).map(|f| folder::digest(&f.value));
        let then = draft.head.against.get(&id).map(|o| o.digest.clone());
        if now != then && now.as_deref() != Some(&folder::digest(value)) {
            drifted.push(Drifted {
                id,
                name: name_of(table, value),
                files: found(id).map(|f| f.files.clone()).unwrap_or_default(),
            });
        }
    }
    let changes: Vec<Difference> = (definition.iter())
        .filter_map(|(table, id, value)| {
            let from = found(id).map(|f| (f.table, &f.value));
            between(id, from, Some((table, value)))
        })
        .collect();
    let answer = &checked.answer;
    let accepted = |id: Uuid| {
        let base = answer.base.as_ref()?;
        let mut there = base.revisions(id);
        there.next().map(|e| e.pin.revision.to_string())
    };
    let records: Vec<Proposed> = (answer.judged.iter())
        .filter_map(|one| {
            let to = one.pin.as_ref()?.revision.to_string();
            let from = accepted(one.id);
            (from.as_ref() != Some(&to)).then(|| Proposed {
                id: one.id,
                kind: one.kind.name(),
                name: one.name.clone(),
                from,
                to,
            })
        })
        .collect();
    let files = match drifted.is_empty() {
        true => sources(draft, bench, &definition, &checked)?.map_or_else(Vec::new, |planned| {
            planned.changes.into_iter().map(|c| c.path).collect()
        }),
        false => Vec::new(),
    };
    let to_acknowledge: Vec<String> = (diagnostics.iter())
        .filter(|d| d.severity == Weight::Warning)
        .map(|d| d.id.clone())
        .collect();
    let sound = diagnostics.iter().all(|d| d.severity != Weight::Error);
    let ids: Vec<&str> = diagnostics.iter().map(|d| d.id.as_str()).collect();
    let selected: Vec<Uuid> = definition.iter().map(|(_, id, _)| id).collect();
    let against: Vec<_> = (selected.iter())
        .map(|id| (id, found(*id).map(|f| folder::digest(&f.value))))
        .collect();
    let candidate = json!({
        "draft": draft.head.id, "revision": draft.head.revision, "selection": selected,
        "records": records, "affected": checked.report.affected, "diagnostics": ids,
        "review": review.digest(&definition), "library": against,
    });
    let preview = Preview {
        draft: draft.head.id,
        revision: draft.head.revision.clone(),
        candidate: sha256_hex(candidate.to_string().as_bytes()),
        selection: selected,
        changes,
        records,
        affected: checked.report.affected.clone(),
        to_acknowledge,
        eligible: sound && checked.report.eligible && drifted.is_empty() && bench.library.is_some(),
        diagnostics,
        drifted,
        coverage: checked.report.coverage.clone(),
        files,
    };
    Ok(Plan {
        preview,
        definition,
        checked,
    })
}

/// What accepting `selection` of the draft would do, and the digest to approve.
pub fn preview(
    draft: &Draft,
    bench: &Bench,
    selection: Option<&BTreeSet<Uuid>>,
) -> Result<Preview, CommandError> {
    plan(draft, bench, selection).map(|plan| plan.preview)
}

/// Why nothing is accepted when the accepted state isn't the one that was checked against.
const MEANWHILE: &str = "the Library was resolved meanwhile; preview the draft again";

/// The changes to the Library's own files; `None` for a draft of no Library.
fn sources(
    draft: &Draft,
    bench: &Bench,
    definition: &Definition,
    checked: &Checked,
) -> Result<Option<folder::Planned>, CommandError> {
    let Some((root, _)) = &bench.library else {
        return Ok(None);
    };
    let laid: Vec<Laid<'_>> = (definition.iter())
        .map(|(table, id, value)| Laid {
            table,
            id,
            value,
            found: checked.shelf.records.get(&id),
        })
        .collect();
    let content = |digest: &str| draft.content(digest);
    let planned = folder::changes(
        root,
        &laid,
        &definition.resources,
        &definition.corrections,
        &content,
    );
    planned.map(Some).map_err(invalid)
}

/// What somebody approved.
pub struct Approval<'a> {
    pub candidate: &'a str,
    pub selection: Option<&'a BTreeSet<Uuid>>,
    /// The warnings they have seen.
    pub acknowledged: &'a BTreeSet<String>,
    pub author: &'a Author,
}

/// Accepts what was approved: every record in the Library's files and in its accepted state,
/// in one step.
pub fn accept(
    draft: &mut Draft,
    held: &Held,
    bench: &Bench,
    approval: &Approval<'_>,
    disk: &mut Disk<'_>,
) -> Result<Accepted, CommandError> {
    let Some((root, _)) = &bench.library else {
        return Err(CommandError::rejected(
            "the draft belongs to no Library, so there is nothing to accept it into. Export it, \
             and submit it to a draft of the Library it is for",
        ));
    };
    let plan = plan(draft, bench, approval.selection)?;
    let preview = &plan.preview;
    allowed(preview, approval)?;
    let base = plan.checked.answer.base.as_ref();
    let base = base.ok_or_else(|| invalid("the Library has no accepted state".into()))?;
    let planned = sources(draft, bench, &plan.definition, &plan.checked)?;
    let planned = planned.unwrap_or_else(|| unreachable!("it has a Library"));
    let state = accepted_state(base, &plan.checked, root)?;

    let mut changes = planned.changes;
    changes.extend(state.changes);
    let unchanged = |_: &dyn Fn(&str) -> std::io::Result<Vec<u8>>| {
        // This runs while the Library is held and before anything in it is replaced.
        for (file, seen) in &planned.seen {
            let now = files::read(root, file)?.as_deref().map(sha256_hex);
            if now != *seen {
                return Err(format!("{file} changed meanwhile; preview the draft again"));
            }
        }
        let now = files::read_up_to(&base.root, MANIFEST, files::MANIFEST_LIMIT)?;
        match now.as_deref().map(sha256_hex) == Some(base.revision.clone()) {
            true => Ok(()),
            false => Err(MEANWHILE.into()),
        }
    };
    // The last moment to stop: from here on the Library gets all of it.
    if bench.tools.signals.cancel.is_cancelled() {
        return Err(CommandError::cancelled());
    }
    (bench.tools.signals).report(95.0, Some(100.0), "Writing");
    transaction::commit(root, changes, &[], None, &unchanged, disk)?;
    for folder in &state.emptied {
        // Only a folder with nothing left in it goes.
        let mut folder = Some(folder.as_path());
        while let Some(empty) = folder.filter(|f| f.starts_with(&base.root)) {
            if std::fs::remove_dir(empty).is_err() {
                break;
            }
            folder = empty.parent();
        }
    }

    // The Library has it all. What follows only says so in the draft.
    let mut out = Accepted {
        draft: draft.head.id,
        candidate: preview.candidate.clone(),
        records: preview.records.clone(),
        affected: preview.affected.clone(),
        library_from: base.revision.clone(),
        library_to: state.revision,
        files: preview.files.clone(),
        problems: Vec::new(),
    };
    let against = origins(root, &plan.definition);
    let noted = against.map_err(invalid).and_then(|against| {
        draft.note(held, ("accept", approval.author), |head, step| {
            head.status = Status::Accepted;
            head.saved = Some(head.revision.clone());
            head.against.extend(against);
            step.candidate = Some(preview.candidate.clone());
            step.acknowledged = preview.to_acknowledge.clone();
        })
    });
    if let Err(why) = noted {
        out.problems.push(format!(
            "the Library has it, but the draft couldn't be marked as accepted: {}",
            why.message
        ));
    }
    Ok(out)
}

/// How the records of `definition` are in the Library's files now.
pub fn origins(root: &Path, definition: &Definition) -> Result<BTreeMap<Uuid, Origin>, String> {
    let wants = (definition.iter())
        .map(|(table, id, value)| folder::Want::of(table, id, value))
        .collect();
    let shelf = folder::read(root, &wants)?;
    let records = shelf.records.iter();
    Ok(records.map(|(id, found)| (*id, found.origin())).collect())
}

/// Refuses an approval of something else, and one that leaves something open.
fn allowed(preview: &Preview, approval: &Approval<'_>) -> Result<(), CommandError> {
    let details = |diagnostic: &str, more: Value| {
        let mut out = json!({
            "diagnostic": diagnostic, "draft": preview.draft, "revision": preview.revision,
            "candidate": preview.candidate,
        });
        if let (Some(out), Value::Object(more)) = (out.as_object_mut(), more) {
            out.extend(more);
        }
        Some(out)
    };
    if !preview.drifted.is_empty() {
        let names: Vec<&str> = preview.drifted.iter().map(|d| d.name.as_str()).collect();
        let mut error = CommandError::conflict(format!(
            "the Library changed since the draft was made: {}. Run authoring.draft.rebase, then \
             preview it again. Nothing was accepted",
            names.join(", ")
        ));
        error.details = details("draft.library_changed", json!({"changed": preview.drifted}));
        return Err(error);
    }
    if preview.candidate != approval.candidate {
        let mut error = CommandError::conflict(
            "what was approved isn't what the draft is now: it, the Library, a check or the \
             review changed since. Preview it and approve it again. Nothing was accepted",
        );
        error.details = details("approval.stale", json!({"approved": approval.candidate}));
        return Err(error);
    }
    if !preview.eligible {
        let errors: Vec<&Diagnostic> = (preview.diagnostics.iter())
            .filter(|d| d.severity == Weight::Error)
            .collect();
        let first = errors
            .first()
            .map_or("some checks couldn't be made", |d| &d.message);
        let more = match errors.len() {
            0 | 1 => String::new(),
            n => format!(" (and {} more, in details.errors)", n - 1),
        };
        let why = format!("the draft can't be accepted: {first}{more}. Nothing was accepted");
        let mut error = CommandError::rejected(why);
        error.details = details("draft.not_eligible", json!({"errors": errors}));
        return Err(error);
    }
    let open: Vec<&String> = (preview.to_acknowledge.iter())
        .filter(|id| !approval.acknowledged.contains(*id))
        .collect();
    if !open.is_empty() {
        let mut error = CommandError::rejected(format!(
            "{} warnings weren't acknowledged; give their ids in `acknowledgements`. Nothing \
             was accepted",
            open.len()
        ));
        error.details = details("approval.unacknowledged", json!({"warnings": open}));
        return Err(error);
    }
    Ok(())
}

/// How the accepted state changes.
struct NextState {
    changes: Vec<Change>,
    revision: String,
    /// The folders of the records that go.
    emptied: Vec<std::path::PathBuf>,
}

/// The accepted state with the checked records in place of the ones they replace, as
/// `library.resolve` would leave it.
fn accepted_state(
    base: &Snapshot,
    checked: &Checked,
    root: &Path,
) -> Result<NextState, CommandError> {
    let answer = &checked.answer;
    let mut entries: BTreeMap<Pin, Entry> = base.entries.clone();
    for (pin, (entry, _)) in &answer.records {
        entries.insert(pin.clone(), entry.clone());
    }
    let replaced: BTreeSet<Uuid> = answer.judged.iter().map(|j| j.id).collect();
    let foreign = foreign(base, root, &replaced).map_err(CommandError::rejected)?;
    let gone = unneeded(base, &entries, (&replaced, &foreign), answer.records.keys());
    for pin in &gone {
        entries.remove(pin);
    }
    let next = Snapshot {
        root: base.root.clone(),
        revision: String::new(),
        entries,
    };
    let broken = |why: String| invalid(format!("the Library would be left broken: {why}"));
    next.sound().map_err(broken)?;

    let bytes = files::read_up_to(&base.root, MANIFEST, files::MANIFEST_LIMIT);
    let bytes = bytes.ok().flatten().unwrap_or_default();
    if sha256_hex(&bytes) != base.revision {
        return Err(invalid(MEANWHILE.into()));
    }
    // Every record that stays keeps its line; a big Library has very many.
    let old = tables::lines("manifest", &bytes).map_err(broken)?;
    let old: BTreeMap<&Pin, &str> = match old.len() == base.entries.len() {
        true => base.entries.keys().zip(old).collect(),
        false => return Err(broken("its manifest lists a record twice".into())),
    };
    let new = answer.records.values().map(|(entry, files)| {
        let main = files.first().map_or(0, |(_, bytes)| bytes.len() as u64);
        (entry, main)
    });
    let new = manifest_of(new);
    let new = tables::lines("manifest", &new).map_err(broken)?;
    let new: BTreeMap<&Pin, &str> = answer.records.keys().zip(new).collect();
    // The new line first: a record can keep its revision while what it needs changes.
    let rows: Vec<&str> = (next.entries.keys())
        .filter_map(|pin| new.get(pin).or_else(|| old.get(pin)).copied())
        .collect();
    let manifest = format!("{{\"format\":1,\"manifest\":[\n{}\n]}}\n", rows.join(",\n"));
    let revision = sha256_hex(manifest.as_bytes());

    let mut changes = Vec::new();
    for (pin, (entry, files)) in &answer.records {
        if base.entries.contains_key(pin) {
            continue;
        }
        changes.extend(files.iter().map(|(name, bytes)| Change {
            path: format!("{RESOLVED}/{}/{name}", entry.folder()),
            new: Some(bytes.clone()),
        }));
    }
    let mut emptied = Vec::new();
    for pin in &gone {
        let Some(entry) = base.entries.get(pin) else {
            continue;
        };
        let folder = entry.folder();
        for name in files::tree(&base.root, &folder).map_err(broken)? {
            let path = Path::new(&name)
                .parent()
                .map(|p| base.root.join(&folder).join(p));
            emptied.extend(path);
            changes.push(Change {
                path: format!("{RESOLVED}/{folder}/{name}"),
                new: None,
            });
        }
    }
    // The deepest folder first, or its parent isn't empty yet.
    emptied.sort_by_key(|folder| std::cmp::Reverse(folder.components().count()));
    emptied.dedup();
    changes.push(Change {
        path: format!("{RESOLVED}/{MANIFEST}"),
        new: Some(manifest.into_bytes()),
    });
    debug_assert!(base.root.starts_with(root));
    Ok(NextState {
        changes,
        revision,
        emptied,
    })
}

/// The records that those of `replaced` needed, through others too, and that aren't in the
/// Library's own files: they were taken in from another Library.
fn foreign(
    base: &Snapshot,
    root: &Path,
    replaced: &BTreeSet<Uuid>,
) -> Result<BTreeSet<Uuid>, String> {
    let needed = |id: Uuid| base.revisions(id).flat_map(|e| &e.dependencies);
    let mut open: Vec<&Pin> = replaced.iter().flat_map(|id| needed(*id)).collect();
    let mut wants = BTreeMap::new();
    while let Some(pin) = open.pop() {
        let table = base.entries.get(pin).and_then(|e| Table::of(e.kind));
        let Some(table) = table.filter(|_| !replaced.contains(&pin.id)) else {
            continue;
        };
        let want = folder::Want {
            table,
            id: pin.id,
            family: None,
        };
        if wants.insert(pin.id, want).is_none() {
            open.extend(needed(pin.id));
        }
    }
    if wants.is_empty() {
        return Ok(BTreeSet::new());
    }
    let ids: BTreeSet<Uuid> = wants.keys().copied().collect();
    let own = folder::read(root, &wants.into_values().collect())?;
    Ok((ids.into_iter())
        .filter(|id| !own.records.contains_key(id))
        .collect())
}

/// The accepted records that nothing needs once those of `replaced` are others: their old
/// revisions, the finishes of an old Model, and files and records of other Libraries that
/// only they needed.
fn unneeded<'a>(
    base: &Snapshot,
    entries: &BTreeMap<Pin, Entry>,
    (replaced, foreign): (&BTreeSet<Uuid>, &BTreeSet<Uuid>),
    new: impl Iterator<Item = &'a Pin>,
) -> BTreeSet<Pin> {
    let new: BTreeSet<&Pin> = new.collect();
    let mut doubtful: BTreeSet<&Pin> = (base.entries.keys())
        .filter(|pin| replaced.contains(&pin.id) && !new.contains(pin))
        .collect();
    // What only those needed, and whatever hangs on an old Model, is doubtful too. A record
    // of the Library itself that nothing needs any more stays: its file is still there.
    let mut open: Vec<&Pin> = doubtful.iter().copied().collect();
    while let Some(pin) = open.pop() {
        for needed in base
            .entries
            .get(pin)
            .into_iter()
            .flat_map(|e| &e.dependencies)
        {
            let kind = base.entries.get(needed).map(|e| e.kind);
            if (kind == Some(RecordKind::Resource) || foreign.contains(&needed.id))
                && !new.contains(needed)
                && doubtful.insert(needed)
            {
                open.push(needed);
            }
        }
    }
    let finishes = (base.entries.values())
        .filter(|e| e.kind == RecordKind::Appearance && !new.contains(&e.pin))
        .filter(|e| e.dependencies.iter().any(|d| doubtful.contains(d)));
    let finishes: Vec<&Pin> = finishes.map(|e| &e.pin).collect();
    doubtful.extend(finishes);
    // One that something which stays needs isn't gone.
    let mut kept: BTreeSet<&Pin> = BTreeSet::new();
    let mut open: Vec<&Pin> = (entries.iter())
        .filter(|(pin, _)| !doubtful.contains(pin))
        .flat_map(|(_, entry)| &entry.dependencies)
        .collect();
    while let Some(pin) = open.pop() {
        if doubtful.contains(pin) && kept.insert(pin) {
            open.extend(entries.get(pin).into_iter().flat_map(|e| &e.dependencies));
        }
    }
    (doubtful.into_iter().filter(|pin| !kept.contains(pin)))
        .cloned()
        .collect()
}
