//! The shapes this checker has proved, kept so that none is proved twice:
//! the one way that loading a board and
//! resolving a Library read a package.
//!
//! An entry is named for the digest of a `package.json`, which holds the digest of every file
//! it is about. It has the proof of the shape and what else was found out about it, each kind
//! of finding under its own name with the digest of the code that found it. So a new kind is
//! one more [`Finding`], and a change to the drawing code doesn't prove a shape again. Nothing
//! but that is taken from an entry: a package's files are read and held against their digests
//! every time. An entry that isn't whole, or is another checker's, is taken for none, and a
//! folder of them can be deleted at any time.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use reda_model::Uuid;
use reda_package::{
    Code, Issue, Known, Package, PackageFiles, ProvedBy, Reading, ShapeProof, read_known,
    sha256_hex,
};
use reda_step::Transform;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::disk::{Folder, Stored};
use crate::native::{
    ContactFooting, ContactShapes, Flat, Footing, Footings, Lead, PrintFace, RoundWall, Support,
    Unprintable, print_faces,
};

/// The digest of the code that proves a shape, which `build.rs` works out.
const CHECKER: &str = env!("REDA_CHECKER");
/// The digest of the code behind every [`Finding`].
const FINDER: &str = env!("REDA_FINDER");
/// The most bytes of proofs kept in the user's cache folder. One takes 1 to 50 KB.
const LIMIT: u64 = 256 << 20;
/// The largest entry read.
const LARGEST: usize = 64 << 20;

/// The face for print on each region of a shape that has any, or why there is none.
pub type Faces = BTreeMap<Uuid, Result<PrintFace, Unprintable>>;

/// The issues that say which solids run into each other.
pub type Overlaps = Vec<Issue>;

/// What is known of a proven shape besides its proof.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Findings {
    pub faces: Faces,
    /// Where its contacts meet the board.
    pub footings: Footings,
    /// Its solids that run into each other.
    pub overlaps: Overlaps,
}

/// How far a shape is proved when it is read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum How {
    /// Whole, unless that was done before.
    #[default]
    Known,
    /// Whole, whatever was done before.
    Again,
    /// Only by what was proved before: its files, digests and links are checked, and its
    /// geometry isn't.
    Quick,
}

/// What reading a shape did about its proof.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Did {
    #[default]
    Proved,
    Reused,
    Skipped,
}

/// A package that was read and proved, now or before.
#[derive(Clone, Debug, Default)]
pub struct Proven {
    /// The package, when nothing refuses it.
    pub package: Option<Package>,
    /// Everything [`reda_package::read`] gives, and the overlaps when findings were asked for.
    pub issues: Vec<Issue>,
    /// When they were asked for, and the shape was proved.
    pub findings: Option<Findings>,
    pub did: Did,
}

/// Where proofs are kept: they are looked for in each folder in turn. Cheap to clone. The
/// default keeps none.
#[derive(Clone, Debug, Default)]
pub struct Proofs(Vec<Place>);

#[derive(Clone, Debug)]
struct Place {
    folder: Arc<Folder>,
    /// Whether new proofs are kept here too.
    keep: bool,
}

/// The cache folders in use, so that each knows how much it holds.
static OPEN: Mutex<BTreeMap<PathBuf, Arc<Folder>>> = Mutex::new(BTreeMap::new());

impl Proofs {
    /// The proofs in the cache folder `path`, which needn't exist yet. The least recently used
    /// go when it is full.
    pub fn in_cache(path: &Path) -> Proofs {
        Proofs::in_cache_of(path, LIMIT)
    }

    /// [`in_cache`](Self::in_cache), with room for `limit` bytes.
    pub fn in_cache_of(path: &Path, limit: u64) -> Proofs {
        let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = (open.entry(path.to_owned()))
            .or_insert_with(|| Arc::new(Folder::new(path, "json", Some(limit))));
        folder.set_limit(limit);
        Proofs(vec![Place {
            folder: folder.clone(),
            keep: true,
        }])
    }

    /// These after those of the folder `path`, which has room for every one. New ones are kept
    /// there too only with `keep`.
    pub fn after(&self, path: &Path, keep: bool) -> Proofs {
        let own = Place {
            folder: Arc::new(Folder::new(path, "json", None)),
            keep,
        };
        Proofs(std::iter::once(own).chain(self.0.iter().cloned()).collect())
    }

    /// Removes every proof from the folder `path` but those of the packages with these
    /// digests.
    pub fn tidy(path: &Path, used: &BTreeSet<String>) {
        Folder::new(path, "json", None)
            .retain(&|digest| digest.len() != 64 || used.contains(digest));
    }

    /// What is kept, over all folders.
    pub fn stored(&self) -> Stored {
        let mut all = Stored::default();
        for one in self.0.iter().map(|place| place.folder.stored()) {
            all.entries += one.entries;
            all.bytes += one.bytes;
        }
        all
    }

    /// Reads and checks the package `files`, proving its shape unless that was done. With
    /// `findings` it says what is known of the shape besides. Without, the package has its
    /// proven solids, to be measured and drawn.
    pub fn read(&self, files: PackageFiles, how: How, findings: bool) -> Proven {
        let before = RefCell::new(None);
        let reading = read_known(files, &|digest| {
            let found = match how {
                How::Again => return None,
                How::Known | How::Quick => self.find(digest),
            };
            let known = match &found {
                Some((_, entry)) => Known {
                    proof: entry.proof.clone(),
                    solids: how != How::Quick && !(findings && entry.is_whole()),
                },
                None if how == How::Quick => Known::default(),
                None => return None,
            };
            before.replace(found);
            Some(known)
        });
        let (Some(package), Some(proof)) = (reading.package, reading.proof) else {
            return Proven {
                issues: reading.issues,
                ..Proven::default()
            };
        };
        let mut did = Did::Proved;
        let mut findings_known = None;
        let before = before.into_inner().filter(|_| reading.reused);
        if how == How::Quick {
            // Nothing new is worked out or kept.
            let entry = before.map(|(_, entry)| entry);
            did = match &entry {
                Some(entry) if entry.is_whole() => Did::Reused,
                _ => Did::Skipped,
            };
            findings_known = entry.and_then(|entry| entry.findings());
        } else {
            let (place, mut entry) = match before {
                Some((place, entry)) => (Some(place), entry),
                None => (None, Entry::of(proof)),
            };
            let had = entry.others.len();
            if findings {
                findings_known = Some(Findings {
                    faces: entry.get(&package),
                    footings: entry.get(&package),
                    overlaps: entry.get(&package),
                });
            }
            let same = place.is_some() && entry.others.len() == had;
            if same {
                did = Did::Reused;
            }
            // Kept everywhere when there is news, else where it was looked for in vain.
            let lacking = match (same, place) {
                (true, Some(place)) => &self.0[..place],
                _ => &self.0[..],
            };
            if lacking.iter().any(|place| place.keep) {
                let text = entry.written(&package.revision);
                for place in lacking.iter().filter(|place| place.keep) {
                    place.folder.write(&package.revision, text.as_bytes());
                }
            }
        }
        let mut issues = reading.issues;
        if let Some(found) = findings_known.as_ref().filter(|_| findings) {
            issues.extend(found.overlaps.iter().cloned());
        }
        Proven {
            package: Some(package),
            issues,
            findings: findings_known,
            did,
        }
    }

    /// The package in `folder` and its files, read as a board reads it.
    pub fn read_dir(&self, folder: &Path) -> (Reading, PackageFiles) {
        let (files, unread) = PackageFiles::from_dir(folder);
        let mut reading = Reading::default();
        if unread.is_empty() {
            let read = self.read(files.clone(), How::Known, false);
            (reading.package, reading.issues) = (read.package, read.issues);
        } else {
            reading.issues = unread;
        }
        (reading, files)
    }

    /// The first whole entry of the package with this `digest`, and which folder has it.
    fn find(&self, digest: &str) -> Option<(usize, Entry)> {
        (self.0.iter().enumerate()).find_map(|(i, place)| {
            let bytes = place.folder.read(digest).filter(|b| b.len() <= LARGEST)?;
            Some((i, Entry::read(digest, &bytes)?))
        })
    }
}

/// Something found out about a proven shape, kept with its proof.
trait Finding: Sized {
    /// What it is called in an entry.
    const NAME: &'static str;
    /// Finds it out. The package has its proven solids.
    fn find(package: &Package) -> Self;
    fn written(&self) -> Value;
    fn read(value: &Value) -> Option<Self>;
}

/// Every kind of finding there is.
const FINDINGS: [&str; 3] = [Faces::NAME, Footings::NAME, Overlaps::NAME];

/// What is kept of one shape.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    proof: ShapeProof,
    /// The findings of this build's code, as written.
    others: Map<String, Value>,
}

impl Entry {
    fn of(proof: ShapeProof) -> Entry {
        Entry {
            proof,
            others: Map::new(),
        }
    }

    /// Whether it has every kind of finding.
    fn is_whole(&self) -> bool {
        FINDINGS.iter().all(|name| self.others.contains_key(*name))
    }

    fn known<F: Finding>(&self) -> Option<F> {
        F::read(self.others.get(F::NAME)?)
    }

    fn findings(&self) -> Option<Findings> {
        Some(Findings {
            faces: self.known()?,
            footings: self.known()?,
            overlaps: self.known()?,
        })
    }

    /// The finding `F`, found out now unless it is known.
    fn get<F: Finding>(&mut self, package: &Package) -> F {
        self.known().unwrap_or_else(|| {
            let found = F::find(package);
            self.others.insert(F::NAME.into(), found.written());
            found
        })
    }

    /// The file of the package with this `digest`: a line of JSON, and a line with its digest.
    fn written(&self, digest: &str) -> String {
        let open: Vec<Value> = (self.proof.open.iter()).map(issue_written).collect();
        let solids: Map<String, Value> = (self.proof.solids.iter())
            .map(|(id, by)| {
                let by = match by {
                    ProvedBy::Closed => "closed",
                    ProvedBy::Cells => "cells",
                };
                (id.to_string(), by.into())
            })
            .collect();
        let others: Map<String, Value> = (self.others.iter())
            .map(|(name, found)| (name.clone(), json!({"finder": FINDER, "found": found})))
            .collect();
        let entry = json!({
            "format": 2, "package": digest,
            "shape": {"checker": CHECKER, "open": open, "solids": solids},
            "findings": others,
        });
        let entry = entry.to_string();
        let own = sha256_hex(entry.as_bytes());
        format!("{entry}\n{own}\n")
    }

    /// The entry of the package with this `digest` in a file, when that is whole and this
    /// checker proved the shape. A finding of other code is left out.
    fn read(digest: &str, bytes: &[u8]) -> Option<Entry> {
        let (entry, own) = std::str::from_utf8(bytes).ok()?.split_once('\n')?;
        if own.strip_suffix('\n')? != sha256_hex(entry.as_bytes()) {
            return None;
        }
        let mut whole: Value = serde_json::from_str(entry).ok()?;
        let shape = &whole["shape"];
        if whole["format"] != 2 || whole["package"] != digest || shape["checker"] != CHECKER {
            return None;
        }
        let solids = shape["solids"].as_object()?.iter().map(|(id, by)| {
            let by = match by.as_str()? {
                "closed" => ProvedBy::Closed,
                "cells" => ProvedBy::Cells,
                _ => return None,
            };
            Some((id.parse().ok()?, by))
        });
        let proof = ShapeProof {
            open: (shape["open"].as_array()?.iter())
                .map(issue)
                .collect::<Option<_>>()?,
            solids: solids.collect::<Option<_>>()?,
        };
        // A proof never lets a refused shape through.
        if proof.open.iter().any(Issue::refuses) {
            return None;
        }
        let Value::Object(findings) = whole["findings"].take() else {
            return None;
        };
        let others = (findings.into_iter())
            .filter(|(_, found)| found["finder"] == FINDER)
            .map(|(name, mut found)| (name, found["found"].take()))
            .collect();
        Some(Entry { proof, others })
    }
}

fn issue_written(issue: &Issue) -> Value {
    json!({
        "code": issue.code.as_str(), "file": issue.file, "row": issue.row, "path": issue.path,
        "message": issue.message,
    })
}

fn issue(value: &Value) -> Option<Issue> {
    let text = |key: &str| value[key].as_str().map(str::to_owned);
    let code = text("code")?;
    let code = Code::ALL.iter().copied().find(|c| c.as_str() == code)?;
    let mut issue = Issue::new(code, text("file")?, text("message")?);
    issue.row = text("row");
    issue.path = text("path")?;
    Some(issue)
}

impl Finding for Faces {
    const NAME: &'static str = "print_faces";

    fn find(package: &Package) -> Faces {
        print_faces(package)
    }

    fn written(&self) -> Value {
        let face = |face: &Result<PrintFace, Unprintable>| match face {
            Ok(PrintFace { support, area }) => match support {
                Support::Flat { up, z } => json!({"up": up, "z": z, "area": area}),
                Support::Wall(c) => json!({"rows": c.rows, "radius": c.radius, "area": area}),
            },
            Err(Unprintable::NotFlat) => "not flat".into(),
            Err(Unprintable::NotRound) => "not round".into(),
            Err(_) => "not drawn".into(),
        };
        let faces = self.iter().map(|(anchor, f)| (anchor.to_string(), face(f)));
        Value::Object(faces.collect())
    }

    fn read(value: &Value) -> Option<Faces> {
        let faces = value.as_object()?.iter();
        faces
            .map(|(anchor, face)| Some((anchor.parse().ok()?, face_read(face)?)))
            .collect()
    }
}

fn face_read(value: &Value) -> Option<Result<PrintFace, Unprintable>> {
    if let Some(why) = value.as_str() {
        return match why {
            "not flat" => Some(Err(Unprintable::NotFlat)),
            "not round" => Some(Err(Unprintable::NotRound)),
            "not drawn" => Some(Err(Unprintable::NotDrawn)),
            _ => None,
        };
    }
    let support = match value.get("rows") {
        Some(rows) => Support::Wall(RoundWall {
            rows: Deserialize::deserialize(rows).ok()?,
            radius: value["radius"].as_f64()?,
        }),
        None => Support::Flat {
            up: value["up"].as_bool()?,
            z: value["z"].as_f64()? as f32,
        },
    };
    Some(Ok(PrintFace {
        support,
        area: Vec::deserialize(&value["area"]).ok()?,
    }))
}

impl Finding for Footings {
    const NAME: &'static str = "contacts";

    fn find(package: &Package) -> Footings {
        ContactShapes::of(package).placed(&Transform::IDENTITY)
    }

    fn written(&self) -> Value {
        let seat = |s: &Footing| {
            let flat = s.flat.as_ref().map(|f| json!({"up": f.up, "area": f.area}));
            let lead = (s.lead.as_ref()).map(|l| json!({"entry": l.entry, "girth": l.girth}));
            json!({
                "configuration": s.configuration, "seat": s.seat, "measured": s.measured,
                "flat": flat, "lead": lead,
            })
        };
        let contacts = self.contacts.iter().map(|c| {
            let seats: Vec<Value> = c.seats.iter().map(seat).collect();
            json!({"id": c.id, "number": c.number, "seats": seats})
        });
        json!({"tolerance": self.tolerance, "contacts": contacts.collect::<Vec<_>>()})
    }

    fn read(value: &Value) -> Option<Footings> {
        let contacts = value["contacts"].as_array()?.iter().map(|c| {
            Some(ContactFooting {
                id: c["id"].as_str()?.parse().ok()?,
                number: c["number"].as_str()?.to_owned(),
                seats: (c["seats"].as_array()?.iter())
                    .map(footing)
                    .collect::<Option<_>>()?,
            })
        });
        Some(Footings {
            tolerance: value["tolerance"].as_i64()?,
            contacts: contacts.collect::<Option<_>>()?,
        })
    }
}

impl Finding for Overlaps {
    const NAME: &'static str = "overlaps";

    fn find(package: &Package) -> Overlaps {
        package.overlap_issues(&|id| id.to_string())
    }

    fn written(&self) -> Value {
        self.iter().map(issue_written).collect()
    }

    fn read(value: &Value) -> Option<Overlaps> {
        value.as_array()?.iter().map(issue).collect()
    }
}

fn footing(value: &Value) -> Option<Footing> {
    let flat = match &value["flat"] {
        Value::Null => None,
        flat => Some(Flat {
            up: flat["up"].as_bool()?,
            area: Vec::deserialize(&flat["area"]).ok()?,
        }),
    };
    let lead = match &value["lead"] {
        Value::Null => None,
        lead => Some(Lead {
            entry: Vec::deserialize(&lead["entry"]).ok()?,
            girth: Vec::deserialize(&lead["girth"]).ok()?,
        }),
    };
    Some(Footing {
        configuration: value["configuration"].as_str()?.parse().ok()?,
        seat: <[f64; 3]>::deserialize(&value["seat"]).ok()?,
        measured: value["measured"].as_bool()?,
        flat,
        lead,
    })
}
