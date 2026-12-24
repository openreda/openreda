//! For the build scripts that stamp a checker into the build: the digest of its code, so that
//! what an older one found isn't taken for its own.

use std::path::{Path, PathBuf};

#[path = "src/sha256.rs"]
mod sha256;

/// Every file below `folder`, by its path.
fn files(folder: &Path, out: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(folder).unwrap_or_else(|e| panic!("{}: {e}", folder.display()));
    for entry in entries {
        let path = entry.expect("a folder can be listed").path();
        match path.is_dir() {
            true => files(&path, out),
            false => out.push(path),
        }
    }
}

/// The digest of every file of the code in `folders`, and of the lock file, which has the
/// version of the polygon code it leans on.
pub fn digest(folders: &[&str]) -> String {
    let here = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let crates = Path::new(&here).join("..");
    let mut read = vec![crates.join("../Cargo.lock")];
    for folder in folders {
        let folder = crates.join(folder);
        println!("cargo:rerun-if-changed={}", folder.display());
        match folder.is_dir() {
            true => files(&folder, &mut read),
            false => read.push(folder),
        }
    }
    println!("cargo:rerun-if-changed={}", read[0].display());
    read.sort();
    let digests: String = (read.iter())
        .map(|path| {
            let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            // A checkout on Windows may end its lines differently.
            let text: Vec<u8> = bytes.into_iter().filter(|b| *b != b'\r').collect();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            format!("{name} {}\n", sha256::sha256_hex(&text))
        })
        .collect();
    sha256::sha256_hex(digests.as_bytes())
}
