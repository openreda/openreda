//! Which file a path in a Command's params means. The permission check, the audit history
//! and the Command itself all go by [`Places`], so a Command writes where the check looked.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::permission::real_path;
use crate::{CommandError, Session};

/// Where a relative path starts: the open Project's folder, or with no Project open the
/// folder the program runs in.
#[derive(Clone, Debug, Default)]
pub struct Places {
    folder: Option<PathBuf>,
    /// A Project is open that has no folder yet.
    unsaved: bool,
}

impl Places {
    pub fn of(session: &Session) -> Places {
        Places {
            folder: session.location.clone(),
            unsaved: session.project.is_some() && session.location.is_none(),
        }
    }

    /// For a caller that knows only the open Project's folder.
    pub fn in_folder(folder: Option<PathBuf>) -> Places {
        Places {
            folder,
            unsaved: false,
        }
    }

    /// `path`, absolute. `..` and links stay in it: [`real_path`] follows them.
    pub fn place(&self, path: &Path) -> PathBuf {
        if path.is_absolute() || path.as_os_str().is_empty() {
            return path.to_owned();
        }
        let from = match &self.folder {
            Some(folder) => folder.join(path),
            None => path.to_owned(),
        };
        std::path::absolute(&from).unwrap_or(from)
    }

    /// [`Places::place`] for a Command that goes on to use the file: refused while there is
    /// no Project folder for it to start from.
    pub fn sure(&self, path: &Path) -> Result<PathBuf, CommandError> {
        if self.unsaved && path.is_relative() && !path.as_os_str().is_empty() {
            return Err(CommandError::rejected(
                "the Project has no folder yet: give an absolute path",
            ));
        }
        Ok(self.place(path))
    }

    /// Every place that writing to `path` can change: where it leads through links, and,
    /// since a file that is replaced takes the place of a link to it, the link itself.
    pub fn written(&self, path: &Path) -> Vec<PathBuf> {
        let path = self.place(path);
        let mut out = vec![real_path(&path)];
        if let (Some(folder), Some(name)) = (path.parent(), path.file_name()) {
            let link = real_path(folder).join(name);
            if link != out[0] {
                out.push(link);
            }
        }
        out
    }

    /// Makes every path in `params` absolute that `names` says ([`crate::Command::paths`]).
    pub(crate) fn put(&self, names: &[&str], params: &mut Value) -> Result<(), CommandError> {
        for name in names {
            let mut value = Some(&mut *params);
            for key in name.split('/') {
                value = value.and_then(|v| v.get_mut(key));
            }
            match value {
                Some(Value::Array(paths)) => paths.iter_mut().try_for_each(|p| self.put_one(p))?,
                Some(Value::Object(paths)) => {
                    paths.values_mut().try_for_each(|p| self.put_one(p))?;
                }
                Some(path) => self.put_one(path)?,
                None => {}
            }
        }
        Ok(())
    }

    fn put_one(&self, value: &mut Value) -> Result<(), CommandError> {
        let Value::String(text) = value else {
            return Ok(());
        };
        let given = Path::new(text.as_str());
        let path = self.sure(given)?;
        if path != given {
            *text = path.into_os_string().into_string().map_err(|path| {
                CommandError::rejected(format!(
                    "{} isn't text: give an absolute path",
                    path.display()
                ))
            })?;
        }
        Ok(())
    }
}
