//! Stamps two digests into the build, of the code that proves a shape and of the code that
//! finds out more about a proven one. What an earlier build found counts only for the same
//! digest.

#[path = "../reda-package/checker.rs"]
mod checker;

fn main() {
    let shapes = ["reda-package/src", "reda-package/schemas"];
    let findings = [&shapes[..], &["reda-3d/src"]].concat();
    println!("cargo:rustc-env=REDA_CHECKER={}", checker::digest(&shapes));
    println!("cargo:rustc-env=REDA_FINDER={}", checker::digest(&findings));
}
