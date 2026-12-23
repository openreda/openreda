//! What the board's `pcb.guide.*` and the Footprint editor's `library.footprint.guide.*`
//! share: a new Guide from its params, an edit of
//! one, and the refusal a locked object gives.

use reda_model::geom::Point;
use reda_model::{Guide, GuideKind, Uuid, line_angle};
use serde_json::json;

use crate::{Angle, CommandError};

/// A new Guide from add params: a line needs `angle` (kept in `[0°, 180°)`) and a point
/// is refused one, at `/angle`; a blank name is refused at `/name`. `shown` and `enabled`
/// are on when left out.
pub struct NewGuide {
    pub kind: GuideKind,
    pub at: Point,
    pub angle: Option<Angle>,
    pub name: Option<String>,
    pub shown: Option<bool>,
    pub enabled: Option<bool>,
    pub locked: bool,
}

impl NewGuide {
    /// The Guide, with a UUID from `new_id` once the params are known to be good.
    pub fn guide(self, new_id: impl FnOnce() -> Uuid) -> Result<Guide, CommandError> {
        let angle = match (self.kind, self.angle) {
            (GuideKind::Line, Some(a)) => Some(line_angle(a.millideg())),
            (GuideKind::Line, None) => {
                return Err(CommandError::invalid_params(
                    "/angle",
                    "a line Guide needs an angle",
                ));
            }
            (GuideKind::Point, Some(_)) => return Err(no_angle()),
            (GuideKind::Point, None) => None,
        };
        let name = name(self.name)?;
        Ok(Guide {
            uuid: new_id(),
            kind: self.kind,
            at: self.at,
            angle,
            name,
            shown: self.shown.unwrap_or(true),
            enabled: self.enabled.unwrap_or(true),
            locked: self.locked,
        })
    }
}

/// The fields an edit changes; `None` keeps one, and `name: Some(None)` clears the name.
#[derive(Default)]
pub struct GuideEdit {
    pub at: Option<Point>,
    pub angle: Option<Angle>,
    pub name: Option<Option<String>>,
    pub shown: Option<bool>,
    pub enabled: Option<bool>,
    pub locked: Option<bool>,
}

impl GuideEdit {
    /// Whether the edit moves or turns the Guide, which a lock refuses.
    pub fn moves(&self) -> bool {
        self.at.is_some() || self.angle.is_some()
    }

    /// Applies the edit to `g`: a new angle is refused on a point at `/angle`, a blank
    /// name at `/name`.
    pub fn apply(self, g: &mut Guide) -> Result<(), CommandError> {
        if let Some(angle) = self.angle {
            if g.kind == GuideKind::Point {
                return Err(no_angle());
            }
            g.angle = Some(line_angle(angle.millideg()));
        }
        if let Some(at) = self.at {
            g.at = at;
        }
        if let Some(n) = self.name {
            g.name = name(n)?;
        }
        if let Some(shown) = self.shown {
            g.shown = shown;
        }
        if let Some(enabled) = self.enabled {
            g.enabled = enabled;
        }
        if let Some(locked) = self.locked {
            g.locked = locked;
        }
        Ok(())
    }
}

fn no_angle() -> CommandError {
    CommandError::invalid_params("/angle", "a point Guide has no angle")
}

/// `name` as stored: refused when blank.
fn name(name: Option<String>) -> Result<Option<String>, CommandError> {
    match name {
        Some(n) if n.trim().is_empty() => Err(CommandError::invalid_params(
            "/name",
            "a Guide's name can't be blank; leave it out (or null) for none",
        )),
        Some(n) => {
            CommandError::check_text("/name", &n)?;
            Ok(Some(n))
        }
        None => Ok(None),
    }
}

/// The `rejected` a change gives when `locked` (each a UUID and how a refusal names it)
/// is not empty and `include_locked` was not passed. `doing` names the change ("move",
/// "delete"…); `details.locked` lists the UUIDs in order.
pub fn refuse_locked(locked: &[(Uuid, String)], doing: &str) -> Result<(), CommandError> {
    if locked.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = locked.iter().map(|(_, n)| n.as_str()).collect();
    let mut err = CommandError::rejected(format!(
        "{} {} locked; unlock to {doing}, or pass include_locked",
        names.join(", "),
        if locked.len() == 1 { "is" } else { "are" }
    ));
    let uuids: Vec<Uuid> = locked.iter().map(|(u, _)| *u).collect();
    err.details = Some(json!({ "locked": uuids }));
    Err(err)
}
