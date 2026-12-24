//! How a 3D picture is drawn, as the 3D pass takes it.
//! The choices themselves are `reda-model`'s, so the Preferences, `document.render` and
//! Output Jobs name them alike.

use std::fmt;

use reda_model::{Antialiasing, Shadows};
use schemars::JsonSchema;
use serde::Serialize;

/// The quality one picture is drawn at. The 3D view and Board Images hand the 3D pass the
/// same one; neither has settings of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Quality {
    pub antialiasing: Antialiasing,
    pub shadows: Shadows,
}

impl Quality {
    /// The plainest and fastest picture.
    pub const OFF: Quality = Quality {
        antialiasing: Antialiasing::Off,
        shadows: Shadows::Off,
    };
}

/// One setting of a [`Quality`] at one of its levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Antialiasing(Antialiasing),
    Shadows(Shadows),
}

impl Level {
    /// The setting's name, as `document.render` takes it.
    pub fn setting(self) -> &'static str {
        match self {
            Level::Antialiasing(_) => "antialiasing",
            Level::Shadows(_) => "shadows",
        }
    }

    /// The level's name.
    pub fn name(self) -> &'static str {
        match self {
            Level::Antialiasing(a) => a.name(),
            Level::Shadows(s) => s.name(),
        }
    }

    /// What the 3D view uses where the GPU can't do this one; `None` for off.
    fn fallback(self) -> Option<Level> {
        match self {
            Level::Antialiasing(a) => a.fallback().map(Level::Antialiasing),
            Level::Shadows(s) => s.fallback().map(Level::Shadows),
        }
    }

    /// Every level of the same setting, off first.
    fn all(self) -> Vec<Level> {
        match self {
            Level::Antialiasing(_) => Antialiasing::ALL.map(Level::Antialiasing).to_vec(),
            Level::Shadows(_) => Shadows::ALL.map(Level::Shadows).to_vec(),
        }
    }
}

/// What a GPU can draw: every level but those noted as missing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Support {
    missing: Vec<(Level, String)>,
}

impl Support {
    /// The same without `level`, because of `reason`: a clause such as "the GPU can't read
    /// depth textures". The first reason given for a level stays.
    pub fn without(mut self, level: Level, reason: impl Into<String>) -> Support {
        if self.reason(level).is_none() {
            self.missing.push((level, reason.into()));
        }
        self
    }

    /// Why `level` can't be drawn; `None` when it can.
    pub fn reason(&self, level: Level) -> Option<&str> {
        (self.missing.iter())
            .find(|(missing, _)| *missing == level)
            .map(|(_, reason)| reason.as_str())
    }

    /// The nearest level at or below `level` that can be drawn, and what was given up.
    fn nearest(&self, level: Level) -> (Level, Option<QualityFallback>) {
        let Some(reason) = self.reason(level) else {
            return (level, None);
        };
        let effective = std::iter::successors(level.fallback(), |l| l.fallback())
            .find(|l| self.reason(*l).is_none())
            .unwrap_or(level.all()[0]);
        let fallback = QualityFallback {
            setting: level.setting(),
            requested: level.name(),
            effective: effective.name(),
            reason: reason.to_owned(),
        };
        (effective, Some(fallback))
    }

    /// The antialiasing drawn when `asked` is asked for, as the 3D view falls back: a
    /// smaller count of the same technique, then off.
    pub fn antialiasing(&self, asked: Antialiasing) -> (Antialiasing, Option<QualityFallback>) {
        match self.nearest(Level::Antialiasing(asked)) {
            (Level::Antialiasing(effective), fallback) => (effective, fallback),
            _ => unreachable!("a level falls back within its own setting"),
        }
    }

    /// The shadows drawn when `asked` are asked for, as the 3D view falls back: one level
    /// after another down to off.
    pub fn shadows(&self, asked: Shadows) -> (Shadows, Option<QualityFallback>) {
        match self.nearest(Level::Shadows(asked)) {
            (Level::Shadows(effective), fallback) => (effective, fallback),
            _ => unreachable!("a level falls back within its own setting"),
        }
    }

    /// `quality` as this GPU can draw it, each setting on its own, and what was given up.
    /// For the 3D view and its saved images; whoever asks for a level by name is told no
    /// ([`check`](Self::check)).
    pub fn resolve(&self, quality: Quality) -> (Quality, Vec<QualityFallback>) {
        let (antialiasing, edges) = self.antialiasing(quality.antialiasing);
        let (shadows, light) = self.shadows(quality.shadows);
        let effective = Quality {
            antialiasing,
            shadows,
        };
        (effective, edges.into_iter().chain(light).collect())
    }

    /// Refuses a `quality` this GPU can't draw as asked, naming the first setting.
    pub fn check(&self, quality: Quality) -> Result<(), UnsupportedQuality> {
        for level in [
            Level::Antialiasing(quality.antialiasing),
            Level::Shadows(quality.shadows),
        ] {
            if let Some(reason) = self.reason(level) {
                return Err(UnsupportedQuality {
                    setting: level.setting(),
                    requested: level.name(),
                    reason: reason.to_owned(),
                    supported: (level.all().into_iter())
                        .filter(|l| self.reason(*l).is_none())
                        .map(Level::name)
                        .collect(),
                });
            }
        }
        Ok(())
    }
}

/// A setting drawn at a lower level than asked, because the GPU can't do that one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct QualityFallback {
    /// `antialiasing` or `shadows`.
    pub setting: &'static str,
    pub requested: &'static str,
    /// What was drawn instead.
    pub effective: &'static str,
    /// Why the GPU can't draw what was asked for.
    pub reason: String,
}

/// A level the GPU can't draw, asked for where nothing else will do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsupportedQuality {
    pub setting: &'static str,
    pub requested: &'static str,
    pub reason: String,
    /// The levels it can draw.
    pub supported: Vec<&'static str>,
}

impl UnsupportedQuality {
    /// The `details` of the Command error that reports it.
    pub fn details(&self) -> serde_json::Value {
        serde_json::json!({
            "cause": "quality_unsupported",
            "setting": self.setting,
            "requested": self.requested,
            "reason": self.reason,
            "supported": self.supported,
        })
    }
}

impl fmt::Display for UnsupportedQuality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} \"{}\" can't be drawn here: {}; this GPU can draw {}",
            self.setting,
            self.requested,
            self.reason,
            self.supported.join(", ")
        )
    }
}

impl std::error::Error for UnsupportedQuality {}
