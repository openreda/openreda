//! What agents may do: the
//! requests refused for want of a grant and the grants there are, on the Preferences
//! dialog's Agents page.
//!
//! An agent is never kept waiting for the user: its request fails at once, and a note in
//! the status bar says so. The user may then allow it here, and the agent tries again.

use egui::{Role, Ui, WidgetInfo};
use reda_engine::Actor;
use reda_engine::command::CommandError;
use reda_engine::command::permission::{Grant, GrantScope};
use serde_json::{Value, json};

use crate::settings::layout;
use crate::shell::Shell;
use crate::tr;
use crate::widgets;

/// How many refused requests are kept, the newest first.
const KEPT: usize = 20;

/// A request refused for want of a grant.
#[derive(Clone, Debug, PartialEq)]
pub struct Refused {
    pub agent: String,
    /// The Permission's id.
    pub permission: String,
    pub command: String,
    /// The file or folder it was for.
    pub place: Option<String>,
    /// The digest of the candidate it was for.
    pub candidate: Option<String>,
    /// The program it would start.
    pub program: Option<String>,
}

impl Refused {
    fn from_error(actor: &Actor, error: &CommandError) -> Option<Refused> {
        let details = error.details.as_ref()?;
        let text = |key: &str| details[key].as_str().map(str::to_owned);
        (details["diagnostic"] == "permission.required").then(|| Refused {
            agent: actor.name.clone(),
            permission: text("permission").unwrap_or_default(),
            command: text("command").unwrap_or_default(),
            place: text("place"),
            candidate: text("candidate"),
            program: None,
        })
    }

    /// The params of the `permission.grant` that allows just this: this agent, this
    /// Command, this candidate, and this file. A lasting grant is for the file's folder,
    /// since the next file has another name.
    fn grant(&self, scope: GrantScope) -> Value {
        let mut params = json!({
            "actor": self.agent,
            "permission": self.permission,
            "scope": scope,
            "commands": [self.command],
        });
        if let Some(place) = &self.place {
            let folder = std::path::Path::new(place).parent();
            params["roots"] = match (scope, folder) {
                (GrantScope::Once, _) | (_, None) => json!([place]),
                (_, Some(folder)) => json!([folder]),
            };
        }
        if let Some(candidate) = &self.candidate {
            params["candidate"] = json!(candidate);
        }
        params
    }
}

impl Shell {
    /// Keeps a bridged request that was refused for want of a grant, and says so.
    pub(crate) fn note_denied(&mut self, actor: &Actor, error: &CommandError) {
        let Some(mut refused) = Refused::from_error(actor, error) else {
            return;
        };
        refused.program = self.program_for(&refused);
        self.set_note(tr!(
            "permission-refused-note",
            agent = refused.agent.as_str(),
            permission = permission_text(&refused.permission)
        ));
        self.refused.retain(|r| *r != refused);
        self.refused.insert(0, refused);
        self.refused.truncate(KEPT);
    }

    /// The program a refused request would start, as it is registered now.
    fn program_for(&mut self, refused: &Refused) -> Option<String> {
        if refused.permission != "generator_run" {
            return None;
        }
        let list = self.run("library.generator.list", json!({})).ok()?;
        let found = (list["generators"].as_array()?.iter())
            .find(|g| g["approval"].as_str() == refused.candidate.as_deref())?;
        let path = |file: &Value| file["path"].as_str().unwrap_or_default().to_owned();
        let (name, script) = (found["name"].as_str()?, path(&found["script"]));
        let program = path(&found["executable"]);
        Some(format!("{name}: {program} {script}").trim_end().to_owned())
    }

    /// The bridged requests refused for want of a grant and not answered yet, newest first.
    pub fn refused(&self) -> &[Refused] {
        &self.refused
    }

    /// Allows the refused request at `index` for `scope`; the agent has to ask again.
    pub fn allow_refused(&mut self, index: usize, scope: GrantScope) -> Result<(), CommandError> {
        let Some(refused) = self.refused.get(index).cloned() else {
            return Ok(());
        };
        self.run_reporting("permission.grant", refused.grant(scope))?;
        self.refused.retain(|r| *r != refused);
        Ok(())
    }

    /// Leaves the refused request at `index` refused.
    pub fn dismiss_refused(&mut self, index: usize) {
        if index < self.refused.len() {
            self.refused.remove(index);
        }
    }
}

/// The Permission `id` in words.
fn permission_text(id: &str) -> String {
    match id {
        "read" => tr!("permission-read"),
        "draft_edit" => tr!("permission-draft-edit"),
        "acceptance" => tr!("permission-acceptance"),
        "generator_run" => tr!("permission-generator-run"),
        "file_read" => tr!("permission-file-read"),
        "file_write" => tr!("permission-file-write"),
        "installation" => tr!("permission-installation"),
        "trust_management" => tr!("permission-trust-management"),
        "signing" => tr!("permission-signing"),
        "publication" => tr!("permission-publication"),
        id => id.to_owned(),
    }
}

fn scope_text(scope: GrantScope) -> String {
    match scope {
        GrantScope::Once => tr!("permission-once"),
        GrantScope::Session => tr!("permission-session"),
        GrantScope::Project => tr!("permission-project"),
        GrantScope::Policy => tr!("permission-policy"),
    }
}

/// `text`, then what it is limited to.
fn limited(mut text: String, limits: impl IntoIterator<Item = String>) -> String {
    for limit in limits {
        text.push_str(" · ");
        text.push_str(&limit);
    }
    text
}

fn grant_text(grant: &Grant) -> String {
    let who = match &grant.actor {
        Some(name) => name.clone(),
        None => tr!("permission-every-agent"),
    };
    let text = format!("{who}: {}", permission_text(grant.permission.id()));
    let limits = (grant.commands.iter().cloned())
        .chain(grant.roots.iter().map(|root| root.display().to_string()))
        .chain([scope_text(grant.scope)]);
    limited(text, limits)
}

/// The refused requests and the grants, as groups of the Agents page.
pub(crate) fn page(ui: &mut Ui, shell: &mut Shell) {
    if !shell.refused().is_empty() {
        layout::group(ui, &tr!("permission-refused"));
    }
    let mut answer = None;
    for (i, refused) in shell.refused().iter().enumerate() {
        let text = limited(
            format!(
                "{}: {}",
                refused.agent,
                permission_text(&refused.permission)
            ),
            [refused.command.clone()]
                .into_iter()
                .chain(refused.place.clone())
                .chain(refused.program.clone()),
        );
        layout::text(ui, text.as_str());
        ui.horizontal_wrapped(|ui| {
            for scope in [
                GrantScope::Once,
                GrantScope::Session,
                GrantScope::Project,
                GrantScope::Policy,
            ] {
                let label = tr!("permission-allow", scope = scope_text(scope));
                let button = ui.add(widgets::button(label.clone()));
                let label = format!("{label}: {text}");
                button.widget_info(|| WidgetInfo::labeled(Role::Button, true, label.clone()));
                if button.clicked() {
                    answer = Some((i, Some(scope)));
                }
            }
            if (ui.add(widgets::button(tr!("permission-dismiss")).flat())).clicked() {
                answer = Some((i, None));
            }
        });
    }
    match answer {
        // A failure is in the status bar, and the request stays.
        Some((i, Some(scope))) => drop(shell.allow_refused(i, scope)),
        Some((i, None)) => shell.dismiss_refused(i),
        None => {}
    }

    layout::group(ui, &tr!("permission-grants"));
    layout::text(ui, tr!("permission-grants-intro"));
    let grants = match shell.engine().grants() {
        Ok(grants) => grants,
        Err(error) => {
            layout::error(ui, error.message);
            return;
        }
    };
    if grants.is_empty() {
        layout::muted(ui, tr!("permission-none"));
    }
    let mut revoke = None;
    for grant in &grants {
        let text = grant_text(grant);
        ui.horizontal(|ui| {
            layout::text(ui, text.as_str());
            let button = ui.add(widgets::button(tr!("permission-revoke")).flat());
            let label = tr!("permission-revoke-named", grant = text.as_str());
            button.widget_info(|| WidgetInfo::labeled(Role::Button, true, label.clone()));
            if button.clicked() {
                revoke = Some(grant.id);
            }
        });
    }
    if let Some(id) = revoke {
        let _ = shell.run_reporting("permission.revoke", json!({ "grant": id }));
    }
}
