//! What a running Command sees: the session, the injected inputs and, for edits, the open
//! transaction.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use reda_model::{Project, Scope, Transaction, TxError, Uuid};

use crate::command::NO_PROJECT;
use crate::{
    Authority, Clock, CommandError, ElementLocation, Files, Fonts, FootprintCopyData, History,
    IdSource, Models, PartCopy, PartSource, Signals, Timestamp, Trash, UserDirs, ViewState,
};

/// The engine's mutable state between Commands.
#[derive(Debug, Default)]
pub struct Session {
    /// The open Project, if any.
    pub project: Option<Project>,
    /// The Library elements open for editing while no Project is open, held in a blank
    /// Project that nothing else sees. Opening a Project takes them over.
    pub workbench: Option<Project>,
    /// The Project folder on disk, once the Project has one.
    pub location: Option<PathBuf>,
    /// The undo stacks and dirty state of the open Project.
    pub history: History,
    /// The per-user folders, or `None` when there is no home folder (or in tests that
    /// keep away from disk). Preferences and `state.json` live here.
    pub user_dirs: Option<UserDirs>,
    /// The folder of the starter Library that ships with REDA, if this front end has one.
    pub starter_library: Option<PathBuf>,
    /// The Library collection that ships with REDA, if this front end has one.
    pub collection: Option<PathBuf>,
    /// The Documents' files on disk in the Project folder, by Document UUID, as REDA last
    /// read or wrote them. Saving compares it with the Project to rename the files of
    /// renamed Documents and trash those of deleted ones.
    pub files_on_disk: BTreeMap<Uuid, String>,
    /// Where deleted Documents' files go on save; `None` leaves them on disk.
    pub trash: Option<Arc<dyn Trash>>,
    /// The front end's GUI state, which view Commands change. Empty headless.
    pub view: ViewState,
    /// The embedded Models read this session, by hash: attached ones wait here until a
    /// save writes them.
    pub models: Models,
    /// How the Zone fill caches are written.
    pub files: Files,
}

impl Session {
    /// The Project holding the open Library elements: the open Project, else the
    /// workbench.
    pub fn elements(&self) -> Option<&Project> {
        self.project.as_ref().or(self.workbench.as_ref())
    }

    /// [`Session::elements`], to open or close an element in.
    pub fn elements_mut(&mut self) -> Option<&mut Project> {
        self.project.as_mut().or(self.workbench.as_mut())
    }
}

/// The `conflict` for an undo or redo that would restore `uuid`, which now lives in
/// `scope`: it says which stack to step first, and `details.first` names it as `edit.undo`
/// and `edit.redo` take it (a Document's UUID, or `"project"`).
fn elsewhere(project: &Project, step: Step, uuid: Uuid, scope: Scope) -> CommandError {
    let verb = match step {
        Step::Undo(_) => "undo",
        Step::Redo(_) => "redo",
    };
    let (place, first) = match scope {
        Scope::Project => ("the Project".to_owned(), "project".to_owned()),
        Scope::Document(d) | Scope::Element(d) => {
            let name = project
                .document(d)
                .map_or(d.to_string(), |e| e.title.clone());
            (format!("\"{name}\""), d.to_string())
        }
    };
    let mut err = CommandError::conflict(format!(
        "cannot {verb} here: it would restore object {uuid}, which is now on {place}; \
         {verb} on {place} first"
    ));
    err.details = Some(serde_json::json!({ "uuid": uuid, "first": first }));
    err
}

/// The injected inputs a Command run needs besides the session.
pub struct Env<'a> {
    pub ids: &'a mut dyn IdSource,
    pub clock: &'a dyn Clock,
    /// The registered Libraries, for Commands that copy a Part into a Document.
    pub parts: &'a dyn PartSource,
    /// The font bytes the front end handed over, for text in installed fonts.
    pub fonts: &'a Fonts,
    /// The REDA version output files name as their generator. Tests inject a fixed one,
    /// so goldens survive releases.
    pub version: &'a str,
    /// No GUI: view Commands are unavailable.
    pub headless: bool,
    /// Who runs the Command, and what they may do. The registry asks it before every run.
    pub authority: &'a dyn Authority,
}

pub(crate) enum Access<'a> {
    Edit(Transaction<'a>, &'a History),
    /// A query step inside a batch: it reads the transaction's Project but cannot edit it.
    ReadInEdit(Transaction<'a>),
    Read(Option<&'a Project>),
    /// A view Command: it reads the Project and changes the front end's view state.
    View(Option<&'a Project>, &'a mut ViewState),
    File(&'a mut Session),
}

impl Access<'_> {
    fn project(&self) -> Result<&Project, CommandError> {
        let project = match self {
            Access::Edit(tx, _) | Access::ReadInEdit(tx) => Some(tx.project()),
            Access::Read(project) | Access::View(project, _) => *project,
            Access::File(session) => session.project.as_ref(),
        };
        project.ok_or_else(|| CommandError::unavailable(NO_PROJECT))
    }
}

/// Handed to [`crate::Command::run`]. What it grants follows the Command's kind; asking
/// for more is an `internal` error, because it is a bug in the Command.
pub struct Context<'a> {
    pub(crate) access: Access<'a>,
    pub(crate) ids: &'a mut dyn IdSource,
    pub(crate) clock: &'a dyn Clock,
    pub(crate) parts: &'a dyn PartSource,
    pub(crate) fonts: &'a Fonts,
    pub(crate) version: &'a str,
    pub(crate) signals: &'a Signals,
    pub(crate) authority: &'a dyn Authority,
    /// The per-user folders, for Commands other than file Commands (which read them from
    /// the session).
    pub(crate) user_dirs: Option<&'a UserDirs>,
    /// Set when an edit replays an undo or redo entry instead of making a new change.
    pub(crate) step: Option<Step>,
}

/// An undo or redo an edit Command carried out, for the registry to move on the stack.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Step {
    Undo(Scope),
    Redo(Scope),
}

impl reda_model::look::Likeness for Context<'_> {
    fn model_parts(&self, model: &reda_model::ModelHash) -> Option<reda_model::look::ModelParts> {
        self.parts.model_parts(model)
    }

    fn same_print(
        &self,
        a: Option<&reda_model::ModelHash>,
        b: Option<&reda_model::ModelHash>,
    ) -> bool {
        self.parts.same_print(a, b)
    }
}

impl<'a> Context<'a> {
    /// The open Project. For an edit, as the steps so far have left it.
    pub fn project(&self) -> Result<&Project, CommandError> {
        self.access.project()
    }

    /// Borrow the Project and its ID source together when planning a structural edit.
    pub fn project_and_ids(&mut self) -> Result<(&Project, &mut dyn IdSource), CommandError> {
        Ok((self.access.project()?, self.ids))
    }

    /// The edit's transaction. Only edit Commands get one.
    pub fn tx(&mut self) -> Result<&mut Transaction<'a>, CommandError> {
        match &mut self.access {
            Access::Edit(tx, _) => Ok(tx),
            _ => Err(CommandError::internal(
                "only edit Commands can change design data",
            )),
        }
    }

    /// The whole session, to open, replace or save the Project. Only file Commands get it.
    pub fn session(&mut self) -> Result<&mut Session, CommandError> {
        match &mut self.access {
            Access::File(session) => Ok(session),
            _ => Err(CommandError::internal(
                "only file Commands can open, close or save a Project",
            )),
        }
    }

    /// The front end's view state of type `T`, such as the app's docking Layout. Only view
    /// Commands get it. A session without one (an engine with no app) is `unavailable`.
    pub fn view<T: std::any::Any + Send>(&mut self) -> Result<&mut T, CommandError> {
        match &mut self.access {
            Access::View(_, view) => view
                .get_mut::<T>()
                .ok_or_else(|| CommandError::unavailable("requires the REDA app")),
            _ => Err(CommandError::internal(
                "only view Commands can change the view state",
            )),
        }
    }

    /// Undoes the newest entry on `scope`'s stack and returns its label. Only edit
    /// Commands can, and only once per run. Fails as `unavailable` when the stack is
    /// empty, and as `conflict` when the entry no longer fits the data.
    pub fn undo(&mut self, scope: Scope) -> Result<String, CommandError> {
        self.replay(Step::Undo(scope))
    }

    /// Redoes the newest undone entry on `scope`'s stack and returns its label. See
    /// [`Context::undo`].
    pub fn redo(&mut self, scope: Scope) -> Result<String, CommandError> {
        self.replay(Step::Redo(scope))
    }

    fn replay(&mut self, step: Step) -> Result<String, CommandError> {
        let Access::Edit(tx, history) = &mut self.access else {
            return Err(CommandError::internal(
                "only edit Commands can undo or redo",
            ));
        };
        if self.step.is_some() {
            return Err(CommandError::internal("an edit can undo or redo only once"));
        }
        let (entry, changes, nothing) = match step {
            Step::Undo(scope) => {
                let entry = history.next_undo(scope);
                (
                    entry,
                    entry.map(|e| e.changes.inverted()),
                    "nothing to undo",
                )
            }
            Step::Redo(scope) => {
                let entry = history.next_redo(scope);
                (entry, entry.map(|e| e.changes.clone()), "nothing to redo")
            }
        };
        let (Some(entry), Some(changes)) = (entry, changes) else {
            return Err(CommandError::unavailable(nothing));
        };
        if let Err(err) = tx.apply(&changes) {
            return Err(match err {
                TxError::Elsewhere { uuid, scope } => elsewhere(tx.project(), step, uuid, scope),
                err => err.into(),
            });
        }
        self.step = Some(step);
        Ok(entry.label.clone())
    }

    /// A fresh UUID from the injected `IdSource`.
    pub fn new_id(&mut self) -> Uuid {
        self.ids.next_id()
    }

    /// The Part with this UUID from the registered Libraries, copied with its Symbol and
    /// Footprints, or `not_found`.
    pub fn library_part(&self, uuid: Uuid) -> Result<PartCopy, CommandError> {
        self.parts.part(uuid)
    }

    /// Each of these Parts, as [`Context::library_part`] would give it, in the same order,
    /// reading the Libraries once.
    pub fn library_parts(&self, uuids: &[Uuid]) -> Vec<Result<PartCopy, CommandError>> {
        self.parts.parts(uuids)
    }

    /// Library Footprints by UUID, as [`PartSource::footprints`] gives them.
    pub fn library_footprints(
        &self,
        uuids: &[Uuid],
    ) -> Vec<Result<FootprintCopyData, CommandError>> {
        self.parts.footprints(uuids)
    }

    /// The Parts with their own version of a Footprint, as [`PartSource::placing`] gives them.
    pub fn library_parts_placing(
        &self,
        footprint: Uuid,
        placed: Option<(&reda_model::Footprint, &reda_model::Fields)>,
    ) -> Result<Vec<Uuid>, CommandError> {
        self.parts.placing(footprint, placed)
    }

    /// The Board Template with this Library element UUID from the registered Libraries,
    /// or `not_found`.
    pub fn library_board_template(
        &self,
        element: Uuid,
    ) -> Result<reda_model::BoardTemplate, CommandError> {
        self.parts.board_template(element)
    }

    /// Where each of these Library elements is on disk, in the same order; `None` for one
    /// no registered Library holds.
    pub fn library_locations(&self, elements: &[Uuid]) -> Vec<Option<ElementLocation>> {
        self.parts.locate(elements)
    }

    /// The bytes of the embedded Model `hash`, or of one record of a native one, as [`PartSource::model_text`] finds it.
    pub fn model_text(&self, hash: &str) -> Option<Arc<[u8]>> {
        self.parts.model_text(hash)
    }

    /// What is known of the embedded Model `model`, as [`PartSource::model_info`] gives it.
    pub fn model_info(&self, model: &reda_model::ModelUse) -> Option<reda_model::ModelInfo> {
        self.parts.model_info(model)
    }

    /// The points the mesh of the embedded Model `model` draws, as
    /// [`PartSource::model_points`] gives them.
    pub fn model_points(
        &self,
        model: &reda_model::ModelUse,
    ) -> Option<Result<crate::Points, String>> {
        self.parts.model_points(model)
    }

    /// The contacts of the native Model `model`, as [`PartSource::model_contacts`] gives them.
    pub fn model_contacts(
        &self,
        model: &reda_model::ModelUse,
    ) -> Option<Result<crate::Contacts, String>> {
        self.parts.model_contacts(model)
    }

    /// The configurations and finishes of the Model of `body`, as [`PartSource::model_choices`] gives
    /// them.
    pub fn model_choices(
        &self,
        body: &reda_model::ModelBody,
    ) -> Option<Result<crate::ModelChoices, String>> {
        self.parts.model_choices(body)
    }

    /// Keeps a Model just read for the save that embeds it ([`PartSource::keep_model`]).
    pub fn keep_model(&self, hash: &str, text: Arc<[u8]>, info: reda_model::ModelInfo) {
        self.parts.keep_model(hash, text, info);
    }

    /// Keeps a record of a native Model just read ([`PartSource::keep_record`]).
    pub fn keep_record(&self, digest: &str, bytes: Arc<[u8]>) {
        self.parts.keep_record(digest, bytes);
    }

    /// The time from the injected `Clock`.
    pub fn now(&self) -> Timestamp {
        self.clock.now()
    }

    /// The per-user folders, if there are any: user Fab Presets, Preferences, `state.json`.
    /// Every kind of Command can read them.
    pub fn user_dirs(&self) -> Option<&UserDirs> {
        match &self.access {
            Access::File(session) => session.user_dirs.as_ref(),
            _ => self.user_dirs,
        }
    }

    /// The font bytes the front end handed over.
    pub fn fonts(&self) -> &Fonts {
        self.fonts
    }

    /// The REDA version, as injected: what output files name as their generator.
    pub fn version(&self) -> &str {
        self.version
    }

    /// Who runs the Command and the grants there are, for the `permission.*` Commands.
    /// Any other asks it only for a place that its params don't tell: the registry has
    /// already checked those.
    pub fn authority(&self) -> &dyn Authority {
        self.authority
    }

    /// The run's cancellation token and progress reporter.
    pub fn signals(&self) -> &Signals {
        self.signals
    }

    /// Reports progress to the caller, if it listens. `progress` should increase between
    /// reports; `total` is optional.
    pub fn progress(&self, progress: f64, total: Option<f64>, message: &str) {
        self.signals.report(progress, total, message);
    }

    /// Whether the caller has asked this run to stop.
    pub fn is_cancelled(&self) -> bool {
        self.signals.cancel.is_cancelled()
    }

    /// `Err(CommandError::cancelled())` once the caller has asked this run to stop. A
    /// long-running Command calls it between steps and returns the error with `?`, which
    /// rolls an edit back fully.
    pub fn check_cancelled(&self) -> Result<(), CommandError> {
        if self.is_cancelled() {
            return Err(CommandError::cancelled());
        }
        Ok(())
    }
}
