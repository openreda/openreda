//! Solids with splines and turned or pushed curves, as CAD kernels write them. Each was
//! drawn in CadQuery by `shapes/make.py`, which says what each one is.

use serde_json::Value;

use super::cad;
use crate::files::{Document, Rows};

macro_rules! shapes {
    ($($name:literal),* $(,)?) => {
        /// Every shape there is.
        pub const NAMES: &[&str] = &[$($name),*];

        fn text(name: &str) -> &'static str {
            match name {
                $($name => include_str!(concat!("shapes/", $name, ".json")),)*
                _ => panic!("there is no shape {name}"),
            }
        }
    };
}

shapes!(
    "bean",
    "bent",
    "bullet",
    "coil",
    "crossing",
    "dome",
    "film",
    "free-top",
    "hollow-dome",
    "loft",
    "oval",
    "slant",
    "tight-coil",
);

/// The solid `name`, a row of `geometry.json`.
pub fn row(name: &str) -> Value {
    serde_json::from_str(text(name)).expect("written by make.py")
}

/// A format 2 package of the solid `name`, placed once at the origin.
pub fn package(name: &str) -> Rows {
    cad(row(name))
}

/// The solid of a [`package`], to be changed before it is sealed.
pub fn solid(rows: &mut Rows) -> &mut Value {
    (rows.table(Document::Geometry).iter_mut())
        .find(|row| row["type"] == "brep")
        .expect("it has one")
}

/// The first face of a solid with a surface of this kind.
pub fn face<'a>(solid: &'a mut Value, surface: &str) -> &'a mut Value {
    (solid["shells"].as_array_mut().into_iter().flatten())
        .flat_map(|shell| shell[1].as_array_mut().into_iter().flatten())
        .find(|face| face[2][0] == surface)
        .expect("it has one")
}
