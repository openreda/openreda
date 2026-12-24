//! The inspection renders kept for whoever has their handle: in the user's cache folder, so
//! that a later run of REDA finds them, or in memory without one.
//!
//! A handle is the digest of what the render says of itself, its pictures' digests included.
//! So the same request for the same revision has the same handle, and what a handle gives is
//! never of something newer. Renders go when they are a week old, and the oldest when there
//! are more than [`MOST`].

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use reda_command::{CommandError, UserDirs};
use reda_package::sha256_hex;
use reda_render::{Antialiasing, Image, Shadows};
use serde::{Deserialize, Serialize};

use super::subject::DrawProblem;
use super::view::UsedCamera;
use crate::fs::write_atomic;

/// How many renders are kept.
pub const MOST: usize = 64;
/// How long one is kept.
const KEEP: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How long a handle is.
const HANDLE: usize = 32;
const MANIFEST: &str = "render.json";

/// What a kept render says of itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u8,
    /// The kind of target, and its revision.
    pub kind: String,
    pub revision: String,
    pub width: u32,
    pub height: u32,
    pub antialiasing: Antialiasing,
    pub shadows: Shadows,
    pub views: Vec<KeptView>,
    pub problems: Vec<DrawProblem>,
}

/// One view of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeptView {
    pub name: String,
    /// `None` for a view that isn't drawn.
    pub camera: Option<UsedCamera>,
    /// The digest of its PNG.
    pub sha256: Option<String>,
    /// Why it isn't drawn.
    pub problem: Option<String>,
}

/// The PNG of each view, for those that are drawn.
pub type Pictures = Vec<Option<Vec<u8>>>;

type Kept = (String, Manifest, Pictures);

static MEMORY: Mutex<VecDeque<Kept>> = Mutex::new(VecDeque::new());

fn folder(dirs: &UserDirs) -> PathBuf {
    dirs.cache.join("inspections")
}

fn view_file(i: usize) -> String {
    format!("view-{}.png", i + 1)
}

/// Keeps `manifest` with the PNG of each of its views that has one, and gives its handle.
pub fn keep(
    dirs: Option<&UserDirs>,
    manifest: Manifest,
    pictures: Pictures,
) -> Result<String, CommandError> {
    let text = serde_json::to_vec(&manifest).map_err(|e| CommandError::internal(e.to_string()))?;
    let handle = sha256_hex(&text)[..HANDLE].to_owned();
    let Some(dirs) = dirs else {
        let mut memory = MEMORY.lock().unwrap_or_else(PoisonError::into_inner);
        memory.retain(|(kept, ..)| *kept != handle);
        memory.push_back((handle.clone(), manifest, pictures));
        while memory.len() > MOST {
            memory.pop_front();
        }
        return Ok(handle);
    };
    let all = folder(dirs);
    let own = all.join(&handle);
    let failed = |e: std::io::Error| {
        CommandError::internal(format!(
            "could not keep the render in {}: {e}",
            own.display()
        ))
    };
    std::fs::create_dir_all(&own).map_err(failed)?;
    for (i, png) in pictures.iter().enumerate() {
        if let Some(png) = png {
            write_atomic(&own.join(view_file(i)), png).map_err(failed)?;
        }
    }
    // Last: a render without it isn't there.
    write_atomic(&own.join(MANIFEST), &text).map_err(failed)?;
    tidy(&all, &handle);
    Ok(handle)
}

/// Removes the renders in `all` that are past their time, never `newest`.
fn tidy(all: &Path, newest: &str) {
    let Ok(entries) = std::fs::read_dir(all) else {
        return;
    };
    let mut kept: Vec<(SystemTime, PathBuf)> = (entries.flatten())
        .filter(|e| is_handle(&e.file_name().to_string_lossy()))
        .filter(|e| e.file_name() != newest)
        .filter_map(|e| {
            let made = |m: std::fs::Metadata| m.modified().ok();
            // One without a manifest is being written, or was left half done.
            let at = std::fs::metadata(e.path().join(MANIFEST)).or_else(|_| e.metadata());
            Some((at.ok().and_then(made)?, e.path()))
        })
        .collect();
    kept.sort();
    let over = (kept.len() + 1).saturating_sub(MOST);
    let now = SystemTime::now();
    for (i, (at, path)) in kept.iter().enumerate() {
        let old = now.duration_since(*at).is_ok_and(|age| age > KEEP);
        if i < over || old {
            // Another REDA may be removing it too.
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

fn is_handle(name: &str) -> bool {
    name.len() == HANDLE && (name.bytes()).all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The render `handle` names, and its pictures' PNGs.
pub fn find(dirs: Option<&UserDirs>, handle: &str) -> Result<(Manifest, Pictures), CommandError> {
    let gone = || {
        CommandError::not_found(format!(
            "there is no render {handle}: it has expired or never was; run inspection.render again"
        ))
    };
    if !is_handle(handle) {
        return Err(CommandError::invalid_params(
            "/render",
            "it is no handle that inspection.render gave",
        ));
    }
    let Some(dirs) = dirs else {
        let memory = MEMORY.lock().unwrap_or_else(PoisonError::into_inner);
        let kept = memory.iter().find(|(kept, ..)| kept == handle);
        return (kept.map(|(_, m, p)| (m.clone(), p.clone()))).ok_or_else(gone);
    };
    let own = folder(dirs).join(handle);
    let text = std::fs::read(own.join(MANIFEST)).map_err(|_| gone())?;
    let damaged = || {
        CommandError::rejected(format!(
            "the render {handle} is damaged; run inspection.render again"
        ))
    };
    if sha256_hex(&text)[..HANDLE] != *handle {
        return Err(damaged());
    }
    let manifest: Manifest = serde_json::from_slice(&text).map_err(|_| damaged())?;
    let picture = |(i, view): (usize, &KeptView)| {
        let Some(digest) = &view.sha256 else {
            return Ok(None);
        };
        let png = std::fs::read(own.join(view_file(i))).map_err(|_| damaged())?;
        match sha256_hex(&png) == *digest {
            true => Ok(Some(png)),
            false => Err(damaged()),
        }
    };
    let pictures = (manifest.views.iter().enumerate())
        .map(picture)
        .collect::<Result<_, _>>()?;
    Ok((manifest, pictures))
}

/// The picture in `png`, one of a kept render's.
pub fn decoded(png: &[u8]) -> Result<Image, CommandError> {
    Image::from_png(png).map_err(CommandError::internal)
}
