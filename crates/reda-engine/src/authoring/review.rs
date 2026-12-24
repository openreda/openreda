//! Comparing a draft with its sources: each value that somebody read somewhere, with the
//! document it is from and what a person said about it, and photos to lay over the views.
//!
//! What a person said is bound to the value and to the document as they were. After a
//! change of either it no longer counts. The photos are private: they are in the draft's
//! folder and in nothing that leaves it.

use std::collections::{BTreeMap, BTreeSet};

use reda_command::CommandError;
use reda_model::Uuid;
use reda_package::sha256_hex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::definition::{Definition, Table};
use super::folder::family_of;
use super::store::{Author, Draft, Held, PRIVATE};
use crate::fs::write_atomic;
use crate::resolve::fault::step;
use reda_model::is_digest;

const FILE: &str = "review.json";
/// The largest photo kept.
const LARGEST: usize = 64 << 20;

/// What a person says about a claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The document says so.
    Confirmed,
    /// The document says something else, or doesn't say it.
    Rejected,
    /// It was looked for, and nobody can tell from the sources there are.
    Unknown,
}

/// What was said about one claim.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Said {
    /// The digest of the claim it was said about.
    digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verdict: Option<Verdict>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    note: String,
    by: String,
    at: String,
}

/// The side of the Part a photo shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Top,
    Bottom,
    Front,
    Back,
    Left,
    Right,
    /// Any other direction.
    Angled,
}

/// Where a photo lies over the view of its side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    /// Its centre in the view, in nm from the Model's origin.
    pub center: [i64; 2],
    /// How wide it is, in nm.
    pub width: i64,
    /// Counter-clockwise, in millidegrees.
    pub turn: i64,
    pub mirrored: bool,
    /// From 0, unseen, to 100.
    pub opacity: u8,
    /// Straightens a photo that wasn't taken squarely on: how much smaller, in thousandths,
    /// its right edge is to be than its left one, and its top edge than its bottom one.
    #[serde(default)]
    pub perspective: [i32; 2],
}

impl Placement {
    /// `Err` says why a photo can't lie so.
    pub fn check(&self) -> Result<(), &'static str> {
        const FAR: u64 = 1_000_000_000;
        if self.width <= 0 || self.width > FAR as i64 {
            return Err("the width must be over 0 and at most 1 m");
        }
        if self.center.iter().any(|v| v.unsigned_abs() > FAR) {
            return Err("the centre must be within 1 m of the Model's origin");
        }
        if self.opacity > 100 {
            return Err("the opacity goes from 0 to 100");
        }
        if self.perspective.iter().any(|v| v.unsigned_abs() > 900) {
            return Err("the perspective goes from -900 to 900 thousandths");
        }
        Ok(())
    }

    /// Where the point `s` of its width from the left and `t` of its height from the top is
    /// in the view, in nm right and up of the Model's origin. `shape` is its height over its
    /// width.
    pub fn at(&self, shape: f64, s: f64, t: f64) -> [f64; 2] {
        let [across, up] = self.perspective.map(|v| f64::from(v) / 1000.0);
        let (x, y) = (s - 0.5, 0.5 - t);
        let far = 1.0 + across * x + up * y;
        let width = self.width as f64 / far;
        let (x, y) = (x * width, y * shape * width);
        let x = if self.mirrored { -x } else { x };
        let (sin, cos) = (self.turn as f64 / 1000.0).to_radians().sin_cos();
        [
            self.center[0] as f64 + x * cos - y * sin,
            self.center[1] as f64 + x * sin + y * cos,
        ]
    }
}

impl Default for Placement {
    fn default() -> Placement {
        Placement {
            center: [0, 0],
            width: 5_000_000,
            turn: 0,
            mirrored: false,
            opacity: 50,
            perspective: [0, 0],
        }
    }
}

/// A photo kept for comparing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Photo {
    pub id: Uuid,
    pub name: String,
    pub sha256: String,
    pub side: Side,
    pub placement: Placement,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

/// `review.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    format: u32,
    claims: BTreeMap<String, Said>,
    pub photos: Vec<Photo>,
}

/// Where a claim stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    Rejected,
    /// The value or its document changed after somebody looked.
    Stale,
    Unreviewed,
    Unknown,
    Confirmed,
}

/// A place in a document that a claim is from.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Cited {
    pub document: Uuid,
    /// The document's title; `null` when the draft doesn't have it.
    pub title: Option<String>,
    /// The revision of the drawing.
    pub revision: Option<String>,
    pub url: Option<String>,
    pub page: Option<String>,
    pub place: Option<String>,
    /// The measurement as the document gives it.
    pub measurement: Option<Value>,
}

/// A value somebody read in a document, or assumed.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Claim {
    /// What it is called in `authoring.review.set`: the record and the place in it.
    pub id: String,
    pub record: Uuid,
    /// The JSON Pointer in the record.
    pub path: String,
    /// What it is about, such as `Voltage` or `height`.
    pub about: String,
    pub value: Value,
    pub sources: Vec<Cited>,
    /// How it was come by, such as `nominal`, `scaled` or `illustrative`.
    pub basis: Option<String>,
    /// Whether it was assumed, and no document gives it.
    pub assumption: bool,
    pub standing: Standing,
    pub note: Option<String>,
    pub by: Option<String>,
    pub at: Option<String>,
    #[serde(skip)]
    digest: String,
}

struct Claims<'a> {
    definition: &'a Definition,
    out: Vec<Claim>,
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

impl Claims<'_> {
    fn document(&self, id: &Value) -> Option<(Uuid, Option<&Value>)> {
        let id: Uuid = id.as_str()?.parse().ok()?;
        let rows = self.definition.records.get(&Table::Evidence);
        Some((id, rows.and_then(|rows| rows.get(&id))))
    }

    /// A `{evidence, page, place}`, or a `{evidence, name}` of a measurement.
    fn cited(&self, source: &Value) -> Option<Cited> {
        let (document, row) = self.document(&source["evidence"])?;
        let measured = (row
            .and_then(|row| row["values"].as_array())
            .into_iter()
            .flatten())
        .find(|v| source["name"].is_string() && v["name"] == source["name"]);
        let at = |key: &str| text(&source[key]).or_else(|| text(&measured?[key]));
        let of = |key: &str| text(&row?[key]);
        Some(Cited {
            document,
            title: of("title"),
            revision: of("revision"),
            url: of("url"),
            page: at("page"),
            place: at("place"),
            measurement: measured.cloned(),
        })
    }

    fn all(&self, evidence: &Value) -> Vec<Cited> {
        let ids = evidence.as_array().into_iter().flatten();
        ids.filter_map(|id| self.cited(&json!({"evidence": id})))
            .collect()
    }

    fn add(
        &mut self,
        (record, path): (Uuid, String),
        about: &str,
        value: Value,
        sources: Vec<Cited>,
        basis: Option<&str>,
    ) {
        let rows: Vec<Option<&Value>> = (sources.iter())
            .map(|cited| {
                let rows = self.definition.records.get(&Table::Evidence)?;
                rows.get(&cited.document)
            })
            .collect();
        let pages: Vec<_> = sources.iter().map(|c| (&c.page, &c.place)).collect();
        let digest = json!([value, basis, pages, rows]).to_string();
        self.out.push(Claim {
            id: format!("{record}#{path}"),
            record,
            path,
            about: about.to_owned(),
            value,
            assumption: matches!(basis, Some("illustrative" | "unknown")) || sources.is_empty(),
            sources,
            basis: basis.map(str::to_owned),
            standing: Standing::Unreviewed,
            note: None,
            by: None,
            at: None,
            digest: sha256_hex(digest.as_bytes()),
        });
    }

    fn dimensions(&mut self, record: Uuid, at: &str, dimensions: &Value) {
        for (i, one) in dimensions.as_array().into_iter().flatten().enumerate() {
            if one.get("from").is_some() {
                continue; // It is worked out from the others.
            }
            let source = match one.get("value") {
                Some(value) => value,
                None => &one["source"],
            };
            let sources = self.cited(source).into_iter().collect();
            let about = one["name"].as_str().unwrap_or_default();
            let basis = one["basis"].as_str();
            let place = (record, format!("{at}/{i}"));
            self.add(place, about, one["nm"].clone(), sources, basis);
        }
    }

    fn row(&mut self, id: Uuid, value: &Value) {
        let row = &value["row"];
        let rows = self.definition.records.get(&Table::Families);
        let family = family_of(value).and_then(|f| rows?.get(&f)).cloned();
        for (name, given) in row["properties"].as_object().into_iter().flatten() {
            if name == "size" {
                continue; // Which of the sizes it is, not something a document says.
            }
            let source = match row.get("source") {
                Some(own) => Some(own),
                None => family.as_ref().map(|f| &f["sources"][name]),
            };
            let sources = source.and_then(|s| self.cited(s)).into_iter().collect();
            let path = format!("/row/properties{}", step(name));
            self.add((id, path), name, given.clone(), sources, None);
        }
        for (name, exception) in row["exceptions"].as_object().into_iter().flatten() {
            let sources = self.all(&exception["evidence"]);
            let path = format!("/row/exceptions{}", step(name));
            self.add((id, path), name, exception["value"].clone(), sources, None);
        }
    }

    fn family(&mut self, id: Uuid, family: &Value) {
        for (name, given) in family["defaults"].as_object().into_iter().flatten() {
            let sources = self.cited(&family["sources"][name]).into_iter().collect();
            let path = format!("/defaults{}", step(name));
            self.add((id, path), name, given.clone(), sources, None);
        }
        for (i, pinout) in (family["pinouts"].as_array().into_iter().flatten()).enumerate() {
            let sources = self.cited(&pinout["source"]).into_iter().collect();
            let about = format!("pinout {}", pinout["name"].as_str().unwrap_or_default());
            let value = json!({
                "symbol": pinout["symbol"], "pins": pinout["pins"],
                "unconnected": pinout["unconnected"],
            });
            self.add((id, format!("/pinouts/{i}")), &about, value, sources, None);
        }
        for (i, size) in (family["sizes"].as_array().into_iter().flatten()).enumerate() {
            let named = size["name"].as_str().unwrap_or_default();
            let footprints = size["footprints"].as_array().into_iter().flatten();
            for (j, footprint) in footprints.enumerate() {
                let sources = self.cited(&footprint["source"]).into_iter().collect();
                let place = (id, format!("/sizes/{i}/footprints/{j}"));
                let about = format!("Footprint of {named}");
                self.add(place, &about, footprint["id"].clone(), sources, None);
            }
            self.dimensions(id, &format!("/sizes/{i}/dimensions"), &size["dimensions"]);
        }
    }
}

/// Every claim of `definition`, with what was said about it.
pub fn claims(definition: &Definition, review: &Review) -> Vec<Claim> {
    let mut found = Claims {
        definition,
        out: Vec::new(),
    };
    for (table, id, value) in definition.iter() {
        let whole = |found: &mut Claims<'_>, about: &str, held: &Value, basis: Option<&str>| {
            let sources = found.all(&value["evidence"]);
            found.add((id, String::new()), about, held.clone(), sources, basis);
        };
        let name = value["name"].as_str().unwrap_or_default();
        match table {
            Table::Parts if value.get("row").is_some() => found.row(id, value),
            Table::Families => found.family(id, value),
            Table::Models => {
                let source = &value["source"];
                found.dimensions(id, "/source/dimensions", &source["dimensions"]);
            }
            Table::Materials => whole(&mut found, name, &value["finish"], None),
            Table::Fonts => whole(&mut found, name, &value["resource"], None),
            Table::Codes => whole(&mut found, name, &value["entries"], None),
            Table::Markings => {
                let bases = [&value["contentBasis"], &value["placementBasis"]];
                let bases = bases.map(|b| b.as_str().unwrap_or("unknown"));
                let weakest = ["unknown", "illustrative", "observed", "documented"];
                let basis = weakest.into_iter().find(|b| bases.contains(b));
                let about = match value["role"].as_str() {
                    Some(role) => format!("print {role}"),
                    None => "print".to_owned(),
                };
                let held = json!({"content": value["content"], "style": value["style"]});
                whole(&mut found, &about, &held, basis);
            }
            Table::Parts | Table::Symbols | Table::Footprints | Table::Evidence => {}
        }
    }
    for claim in &mut found.out {
        let Some(said) = review.claims.get(&claim.id) else {
            continue;
        };
        claim.standing = match said.verdict {
            None => Standing::Unreviewed,
            Some(_) if said.digest != claim.digest => Standing::Stale,
            Some(Verdict::Confirmed) => Standing::Confirmed,
            Some(Verdict::Rejected) => Standing::Rejected,
            Some(Verdict::Unknown) => Standing::Unknown,
        };
        claim.note = Some(said.note.clone()).filter(|n| !n.is_empty());
        claim.by = Some(said.by.clone());
        claim.at = Some(said.at.clone());
    }
    found.out
}

/// What somebody says about a claim.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Saying {
    /// The claim's `id` from `authoring.review.list`.
    pub claim: String,
    /// Left out, only the note is kept.
    #[serde(default)]
    pub verdict: Option<Verdict>,
    #[serde(default)]
    pub note: Option<String>,
}

fn broken(what: impl std::fmt::Display) -> CommandError {
    CommandError::internal(format!("the draft's review: {what}"))
}

impl Review {
    pub fn of(draft: &Draft) -> Result<Review, CommandError> {
        match std::fs::read(draft.folder.join(FILE)) {
            Ok(bytes) => Review::read(&bytes).map_err(|why| {
                CommandError::rejected(format!(
                    "{} can't be read: {why}. Move it away to start the review again",
                    draft.folder.join(FILE).display()
                ))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Review::default()),
            Err(e) => Err(broken(e)),
        }
    }

    fn read(bytes: &[u8]) -> Result<Review, String> {
        let review: Review = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        // Each names a file in the draft's folder.
        match review.photos.iter().find(|p| !is_digest(&p.sha256)) {
            Some(photo) => Err(format!("{:?} is no photo's digest", photo.sha256)),
            None => Ok(review),
        }
    }

    pub fn write(&mut self, draft: &Draft, _held: &Held) -> Result<(), CommandError> {
        self.format = 1;
        let mut text = serde_json::to_vec(self).map_err(broken)?;
        text.push(b'\n');
        write_atomic(&draft.folder.join(FILE), &text).map_err(broken)
    }

    /// The digest of every verdict that still counts, which an approval is bound to.
    pub fn digest(&self, definition: &Definition) -> String {
        let said: BTreeSet<(String, Standing)> = (claims(definition, self).into_iter())
            .map(|claim| (claim.id, claim.standing))
            .collect();
        sha256_hex(json!(said).to_string().as_bytes())
    }

    /// Notes what `by` says about some claims, or nothing when one isn't there.
    pub fn say(
        &mut self,
        definition: &Definition,
        sayings: &[Saying],
        by: &Author,
    ) -> Result<(), CommandError> {
        let claims = claims(definition, self);
        for (i, saying) in sayings.iter().enumerate() {
            let claim = claims.iter().find(|c| c.id == saying.claim);
            let claim = claim.ok_or_else(|| {
                CommandError::invalid_params(
                    &format!("/claims/{i}/claim"),
                    format!("the draft makes no claim {:?}", saying.claim),
                )
            })?;
            let before = self.claims.get(&claim.id).cloned();
            let mut said = before.unwrap_or_else(|| Said {
                digest: claim.digest.clone(),
                verdict: None,
                note: String::new(),
                by: by.name.clone(),
                at: by.at.clone(),
            });
            if let Some(verdict) = saying.verdict {
                said = Said {
                    digest: claim.digest.clone(),
                    verdict: Some(verdict),
                    note: said.note,
                    by: by.name.clone(),
                    at: by.at.clone(),
                };
            }
            // Whoever adds a note to a person's verdict doesn't become the one who gave it.
            if let Some(note) = &saying.note {
                said.note.clone_from(note);
            }
            self.claims.insert(claim.id.clone(), said);
        }
        Ok(())
    }
}

/// Keeps a photo in the draft's private folder; its digest.
pub fn keep_photo(draft: &Draft, _held: &Held, bytes: &[u8]) -> Result<String, CommandError> {
    let png = bytes.starts_with(b"\x89PNG\r\n\x1a\n");
    if !png && !bytes.starts_with(b"\xff\xd8\xff") {
        return Err(CommandError::rejected(
            "a photo must be a PNG or a JPEG file",
        ));
    }
    if bytes.len() > LARGEST {
        return Err(CommandError::rejected("the photo is over 64 MiB"));
    }
    let digest = sha256_hex(bytes);
    let folder = draft.folder.join(PRIVATE);
    std::fs::create_dir_all(&folder)
        .and_then(|()| write_atomic(&folder.join(&digest), bytes))
        .map_err(broken)?;
    Ok(digest)
}

/// Deletes the photos nothing names.
pub fn forget_photos(draft: &Draft, _held: &Held, review: &Review) {
    for digest in draft.private() {
        if review.photos.iter().all(|p| p.sha256 != digest) {
            let _ = std::fs::remove_file(draft.folder.join(PRIVATE).join(digest));
        }
    }
}

/// The file of `photo` in the draft's `folder`, for whoever shows it.
pub fn photo_file(folder: &std::path::Path, photo: &Photo) -> std::path::PathBuf {
    folder.join(PRIVATE).join(&photo.sha256)
}
