//! Stamps `REDA_PART_CHECKER` into the build: the digest of the code that checks a Part, whose
//! results a draft keeps.

#[path = "../reda-package/checker.rs"]
mod checker;

fn main() {
    let code = [
        "reda-package/src",
        "reda-package/schemas",
        "reda-3d/src",
        "reda-engine/src/resolve",
        "reda-engine/src/resolve.rs",
        "reda-engine/src/contacts.rs",
        "reda-engine/src/part_print.rs",
        "reda-engine/schemas/editable",
        "reda-library/src/check.rs",
        "reda-model/src",
        "reda-render/src/lettering.rs",
        "reda-text/src",
    ];
    let parts = checker::digest(&code);
    println!("cargo:rustc-env=REDA_PART_CHECKER={parts}");
}
