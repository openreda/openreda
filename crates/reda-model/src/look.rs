//! What a Footprint looks like, apart from what it physically is:
//! the finishes and print of
//! its Models and the colours put over them. Pads, graphics, where a Body stands, its
//! exact shape, its configurations and the Pads its contacts are soldered to are its layout.
//!
//! [`with_look_of`] is the one place that splits the two, for Update from Library on a sheet
//! and on a board, the Library Status and Sync.

use crate::{Body, Footprint, ModelHash};

/// The digests of what a revision of a native Model physically is. Names, the order of rows
/// and everything about how it looks have no part in them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelParts {
    /// Its solids and how they are put together.
    pub geometry: String,
    /// Its configurations: what each has, and the largest size it may have.
    pub configurations: String,
    /// Its contacts, with the surfaces they are.
    pub contacts: String,
}

/// Tells whether two Models, or two records of print, are alike when they aren't the same.
pub trait Likeness {
    /// What the native Model `model` physically is; `None` when it isn't at hand or can't be
    /// read.
    fn model_parts(&self, _model: &ModelHash) -> Option<ModelParts> {
        None
    }

    /// Whether two native Models are physically the same. What isn't known isn't alike.
    fn same_shape(&self, a: &ModelHash, b: &ModelHash) -> bool {
        a == b || (self.model_parts(a)).is_some_and(|a| Some(a) == self.model_parts(b))
    }

    /// Whether two records of how a Part looks say the same, a manufacturer's logos aside.
    fn same_print(&self, a: Option<&ModelHash>, b: Option<&ModelHash>) -> bool {
        a == b
    }
}

/// Takes only what is the same for alike.
#[derive(Clone, Copy, Debug, Default)]
pub struct Exactly;

impl Likeness for Exactly {}

/// `footprint` with the looks of `look`, Body by Body. A Body that `look` doesn't have, or
/// has in another shape, keeps its own.
pub fn with_look_of(footprint: &Footprint, look: &Footprint, alike: &dyn Likeness) -> Footprint {
    let mut out = footprint.clone();
    for body in &mut out.bodies {
        let uuid = body.uuid();
        let other = look.bodies.iter().find(|b| b.uuid() == uuid);
        match (body, other) {
            (Body::Extruded(body), Some(Body::Extruded(other))) => body.material = other.material,
            (Body::Model(body), Some(Body::Model(other))) => {
                match (&mut body.native, &other.native) {
                    (None, None) if body.model == other.model => {}
                    (Some(native), Some(theirs))
                        if native.id == theirs.id
                            && alike.same_shape(&body.model, &other.model) =>
                    {
                        native.variants.clone_from(&theirs.variants);
                        native.finish = theirs.finish;
                        body.model = other.model.clone();
                        body.file_name.clone_from(&other.file_name);
                    }
                    _ => continue,
                }
                body.material = other.material;
            }
            _ => {}
        }
    }
    out
}

/// Whether two Footprints differ in their looks alone, if at all.
pub fn same_layout(a: &Footprint, b: &Footprint, alike: &dyn Likeness) -> bool {
    with_look_of(b, a, alike) == *a
}

/// Whether `new` has looks that `old` could take and hasn't.
pub fn other_look(old: &Footprint, new: &Footprint, alike: &dyn Likeness) -> bool {
    with_look_of(old, new, alike) != *old
}
