//! The file of the session: saving to it, and opening another, while the
//! window goes on.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

use eframe::egui;
use feffit::project::{FileState, Group, ProjectError};

use super::project::{Project, Saved};
use super::unsaved::{Answer, Unsaved, digest};
use super::{JOB_BUSY, McpCall, XafsViewApp, file_name_of};
use crate::desktop::FileDialog;
use crate::group_tools::{note_counts, note_line};
use crate::mcp::ProjectArgs;
use crate::outputs::check_named;
use crate::status_log::LogEntry;

/// The file the session was opened from or last saved to, and what is under way
/// with that or another.
#[derive(Default)]
pub(super) struct ProjectFile {
    at: Option<Known>,
    doing: Doing,
    /// What is to be done once every save is.
    next: Option<Next>,
}

/// A project file as this program last read or wrote it.
pub(super) struct Known {
    path: PathBuf,
    state: FileState,
    /// The [`digest`] of what it has, unless another program changed that.
    kept: Option<u64>,
}

struct Next {
    then: Then,
    /// The work the user is asked about before it is done.
    question: Option<Unsaved>,
}

impl From<Then> for Next {
    fn from(then: Then) -> Next {
        Next {
            then,
            question: None,
        }
    }
}

#[derive(Default)]
enum Doing {
    #[default]
    Nothing,
    /// On the app's job slot, which it has to itself.
    Reading(Opening),
    Saving(Saving),
    /// The window, with nothing left to ask.
    Closing,
}

struct Opening {
    path: PathBuf,
    /// Those who asked for it over MCP, not answered yet.
    calls: Vec<McpCall>,
    /// Whether the user did, who can be asked about unsaved work.
    by_user: bool,
    /// The [`digest`] of the session that need not be saved before.
    let_go: Option<u64>,
}

struct Saving {
    writing: Save,
    written: Receiver<Written>,
    /// The session as it was when each was asked for, none twice to one file.
    waiting: Vec<(Save, Group)>,
}

/// The file, and the note on it.
type Written = Result<(Known, Option<String>), ProjectError>;

struct Save {
    path: PathBuf,
    /// Whether that is the file of the session, to be replaced only as it is
    /// known.
    own: bool,
    groups: usize,
    left_out: Vec<(&'static str, ProjectError)>,
    /// Those who asked for it over MCP, not answered yet.
    calls: Vec<McpCall>,
}

enum Then {
    Open(Opening),
    Close {
        /// As of an [`Opening`].
        let_go: Option<u64>,
    },
}

impl Then {
    fn not_done(&self) -> String {
        match self {
            Then::Open(opening) => format!("; {} is not opened", file_name_of(&opening.path)),
            Then::Close { .. } => "; the window stays open".to_owned(),
        }
    }
}

impl Saving {
    fn start(
        writing: Save,
        root: Group,
        waiting: Vec<(Save, Group)>,
        known: Option<&Known>,
    ) -> Self {
        let (tx, written) = channel();
        let path = writing.path.clone();
        let known = known.filter(|known| writing.own && known.path == path);
        let expected = known.map(|known| known.state);
        #[cfg(test)]
        let held = HELD.take();
        std::thread::spawn(move || {
            #[cfg(test)]
            wait(held);
            let version = env!("CARGO_PKG_VERSION");
            let named = check_named(&path).map_err(|e| io::Error::other(e).into());
            let saved = named
                .and_then(|()| feffit::project::save(&path, &root, "XAFSView", version, expected));
            let _ = tx.send(saved.map(|(state, note)| {
                let kept = Some(digest(&root));
                (Known { path, state, kept }, note)
            }));
        });
        Self {
            writing,
            written,
            waiting,
        }
    }

    /// The file of the save asked for last.
    fn last(&self) -> &Path {
        let waiting = self.waiting.last().map(|(save, _)| save);
        &waiting.unwrap_or(&self.writing).path
    }
}

impl ProjectFile {
    /// Where "Save project" saves to.
    pub(super) fn target(&self) -> Option<&Path> {
        match &self.doing {
            Doing::Saving(saving) => Some(saving.last()),
            _ => self.at.as_ref().map(|known| known.path.as_path()),
        }
    }

    /// The file being written.
    pub(super) fn saving(&self) -> Option<&Path> {
        match &self.doing {
            Doing::Saving(saving) => Some(&saving.writing.path),
            _ => None,
        }
    }

    pub(super) fn kept(&self) -> Option<u64> {
        self.at.as_ref().and_then(|known| known.kept)
    }

    pub(super) fn reading(&self) -> bool {
        matches!(self.doing, Doing::Reading(_))
    }
}

impl XafsViewApp {
    pub(super) fn open_project_dialog(&mut self, ctx: &egui::Context) {
        if let Some(path) = self.project_dialog().pick_file() {
            let opening = Opening {
                path,
                calls: Vec::new(),
                by_user: true,
                let_go: None,
            };
            self.open_project_at(opening, ctx);
        }
    }

    /// Add the groups of a project, and nothing else of it, to the session.
    pub(super) fn add_groups_dialog(&mut self) {
        if let Some(path) = self.project_dialog().pick_file() {
            self.add_groups_at(path, None);
        }
    }

    fn add_groups_at(&mut self, path: PathBuf, call: Option<McpCall>) {
        let file = file_name_of(&path);
        let busy = format!("{file}: not opened: {JOB_BUSY}");
        let started = self.jobs.start(&format!("Reading {file}"), 0, move |_| {
            let read = feffit::project::open(path).and_then(|(root, _)| Project::take(root));
            Box::new(move |app: &mut Self| {
                let (outcome, notes) = match read {
                    Ok(project) => {
                        let added = app.add_groups_of(&project);
                        let (added, notes) = app.told_of(&file, "added", added);
                        (Ok(added), notes)
                    }
                    Err(e) => (Err(format!("{file}: not opened: {e}.")), Vec::new()),
                };
                let calls = app.mcp_job_reply.take().into_iter().collect();
                app.tell_outcome(calls, outcome, notes);
            })
        });
        if started {
            self.mcp_job_reply = call;
        } else {
            self.tell_outcome(Vec::from_iter(call), Err(busy), Vec::new());
        }
    }

    /// What to tell of the `groups` that came from `file`.
    fn told_of(
        &self,
        file: &str,
        came: &str,
        groups: std::ops::Range<usize>,
    ) -> (String, Vec<LogEntry>) {
        let groups = &self.session.groups[groups];
        let counts = note_counts(groups.iter());
        let notes = groups.iter().filter_map(|g| note_line(g, &[]));
        (
            format!("{file}: {came} {} group(s){counts}.", groups.len()),
            notes.map(LogEntry::info).collect(),
        )
    }

    /// Save to the file of the session; to one asked for where it has none.
    pub(super) fn save_project(&mut self) {
        match self.project_file.target() {
            Some(path) => self.save_project_at(path.to_owned(), true, None),
            None => self.save_project_dialog(),
        }
    }

    pub(super) fn save_project_dialog(&mut self) {
        let name = (self.project_file.target()).map_or("xafsview.h5".to_owned(), file_name_of);
        if let Some(path) = self.project_dialog().set_file_name(name).save_file() {
            self.save_project_at(path, false, None);
        }
    }

    fn project_dialog(&self) -> FileDialog {
        let dialog = FileDialog::new().add_filter("XAFSView project", &["h5"]);
        let folders = &self.session.folders;
        let dir = (self.project_file.target().and_then(Path::parent))
            .or(folders.results_dir.as_deref())
            .or(folders.data_dir.as_deref());
        match dir {
            Some(dir) => dialog.set_directory(dir),
            None => dialog,
        }
    }

    /// The MCP tool `project`, answered once the file is written or read.
    pub(super) fn mcp_project(&mut self, args: ProjectArgs, call: McpCall, ctx: &egui::Context) {
        let path = args.path.map(|path| path.to_path_buf());
        let refused = match (args.action.as_str(), path) {
            ("open", Some(path)) => {
                let dropped = args.drop_unsaved == Some(true);
                let opening = Opening {
                    path,
                    calls: vec![call],
                    by_user: false,
                    let_go: dropped.then(|| self.state().0),
                };
                return self.open_project_at(opening, ctx);
            }
            ("add", Some(path)) => return self.add_groups_at(path, Some(call)),
            ("open" | "add", None) => "path: the file to open is needed".to_owned(),
            ("save", path) => {
                let own = path.is_none();
                match path.or_else(|| self.project_file.target().map(Path::to_owned)) {
                    Some(path) => return self.save_project_at(path, own, Some(call)),
                    None => "path: the file to save to is needed, for the session has none yet"
                        .to_owned(),
                }
            }
            (other, _) => format!("unknown action {other:?}; one of open, add, save"),
        };
        self.answer(call, Err(refused));
    }

    /// Tell what became of a save or an opening, and those who asked for it.
    fn tell_outcome(
        &mut self,
        calls: Vec<McpCall>,
        outcome: Result<String, String>,
        items: Vec<LogEntry>,
    ) {
        let told = self.status.report(outcome, items);
        for call in calls {
            self.answer(call, told.clone());
        }
    }

    /// Save the session as it is now to `path`. One save is written at a time;
    /// this one waits for that, and an opening for this one. The session's `own`
    /// file is not replaced where another program has changed it.
    fn save_project_at(&mut self, path: PathBuf, own: bool, call: Option<McpCall>) {
        self.end_edits();
        let file = file_name_of(&path);
        let calls = Vec::from_iter(call);
        let Saved { root, left_out } = match self.put_project() {
            Ok(saved) => saved,
            Err(e) => {
                let refused = format!("{file}: not saved: {e}.");
                return self.tell_outcome(calls, Err(refused), Vec::new());
            }
        };
        let mut save = Save {
            path,
            own,
            groups: self.session.groups.len(),
            left_out,
            calls,
        };
        let known = self.project_file.at.as_ref();
        let saving = match std::mem::take(&mut self.project_file.doing) {
            Doing::Nothing | Doing::Closing => Saving::start(save, root, Vec::new(), known),
            Doing::Reading(opening) => {
                self.jobs = Default::default();
                let next = file_name_of(&opening.path);
                (self.status).info(format!("{next}: will be opened once {file} is saved."));
                self.project_file.next = Some(Then::Open(opening).into());
                Saving::start(save, root, Vec::new(), known)
            }
            Doing::Saving(mut saving) => {
                let mut waiting = saving.waiting.iter();
                if let Some(at) = waiting.position(|(waiting, _)| waiting.path == save.path) {
                    let (before, _) = saving.waiting.remove(at);
                    save.own &= before.own;
                    save.calls.extend(before.calls);
                }
                saving.waiting.push((save, root));
                (self.status).info(format!(
                    "{file}: will be saved as it is now, once the save under way is done."
                ));
                saving
            }
        };
        self.project_file.doing = Doing::Saving(saving);
    }

    /// Open a project in place of the session, once every save is done and the
    /// session holds nothing its user would miss. What was to be done before
    /// gives way to it.
    fn open_project_at(&mut self, mut opening: Opening, ctx: &egui::Context) {
        let file = file_name_of(&opening.path);
        if self.jobs.busy() && !self.project_file.reading() {
            return self.refuse_opening(opening, JOB_BUSY);
        }
        let waits = self.project_file.saving().is_some();
        if !waits && !opening.by_user {
            // Refused, it leaves what is under way alone.
            if let Some(unsaved) = self.unsaved(opening.let_go) {
                return self.ask_first(Then::Open(opening), unsaved, ctx);
            }
        }
        let next = self.project_file.next.take().map(|next| next.then);
        match next.or_else(|| self.stop_reading().map(Then::Open)) {
            Some(Then::Open(before)) => {
                if opening.by_user && before.by_user {
                    opening.let_go = before.let_go;
                }
                if before.path == opening.path {
                    opening.by_user |= before.by_user;
                    opening.calls.extend(before.calls);
                } else {
                    self.drop_opening(before, &format!("{file} is opened instead"));
                }
            }
            Some(Then::Close { .. }) => {
                let instead = format!("The window stays open; {file} is opened instead.");
                self.status.info(instead);
            }
            None => {}
        }
        if let Doing::Saving(saving) = &self.project_file.doing {
            let last = file_name_of(saving.last());
            let waits = format!("{file}: will be opened once {last} is saved.");
            self.status.info(waits);
            self.project_file.next = Some(Then::Open(opening).into());
        } else if opening.by_user {
            self.go_on(Then::Open(opening), ctx);
        } else {
            self.read_project(opening, ctx);
        }
    }

    /// Stop reading, for something else is to be done first.
    fn stop_reading(&mut self) -> Option<Opening> {
        match std::mem::take(&mut self.project_file.doing) {
            Doing::Reading(opening) => {
                self.jobs = Default::default();
                Some(opening)
            }
            other => {
                self.project_file.doing = other;
                None
            }
        }
    }

    /// Do what no save is in the way of any more, unless the session holds work
    /// its user would miss.
    fn go_on(&mut self, then: Then, ctx: &egui::Context) {
        let let_go = match &then {
            Then::Open(opening) => opening.let_go,
            Then::Close { let_go } => *let_go,
        };
        if let Some(unsaved) = self.unsaved(let_go) {
            return self.ask_first(then, unsaved, ctx);
        }
        match then {
            Then::Open(opening) => self.read_project(opening, ctx),
            Then::Close { .. } => self.close_window(ctx),
        }
    }

    fn close_window(&mut self, ctx: &egui::Context) {
        self.project_file.doing = Doing::Closing;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Ask the user what is to become of the work that is `unsaved` before `then`
    /// is done, or refuse it where it is not the user who wants it.
    fn ask_first(&mut self, then: Then, unsaved: Unsaved, ctx: &egui::Context) {
        match then {
            Then::Open(opening) if !opening.by_user => {
                let since = match opening.let_go {
                    Some(_) => ", changed since it was to be dropped",
                    None => "",
                };
                let work = unsaved.work.join(", ");
                let why = format!(
                    "the session has unsaved work{since}: {work}. Save it first, or set \
                     drop_unsaved to lose it."
                );
                self.refuse_opening(opening, &why);
            }
            then => {
                for command in [
                    egui::ViewportCommand::Minimized(false),
                    egui::ViewportCommand::Focus,
                ] {
                    ctx.send_viewport_cmd(command);
                }
                self.project_file.next = Some(Next {
                    then,
                    question: Some(unsaved),
                });
            }
        }
    }

    /// The question about unsaved work, where there is one, and what its answer
    /// brings.
    pub(super) fn unsaved_question(&mut self, ctx: &egui::Context) {
        if self.project_file.saving().is_some() {
            return;
        }
        let Some(Next {
            then,
            question: Some(unsaved),
        }) = &self.project_file.next
        else {
            return;
        };
        let what_comes = match then {
            Then::Open(opening) => {
                format!("{} takes its place.", file_name_of(&opening.path))
            }
            Then::Close { .. } => "The window closes.".to_owned(),
        };
        let file = self.project_file.target().map(file_name_of);
        let let_go = Some(unsaved.digest);
        match unsaved.ask(ctx, &what_comes, file.as_deref()) {
            None => {}
            // What comes waits for the save, or for another answer where the
            // user chose no file.
            Some(Answer::Save) => self.save_project(),
            Some(answer) => match (self.project_file.next.take().map(|next| next.then), answer) {
                (Some(Then::Open(opening)), Answer::Cancel) => {
                    self.drop_opening(opening, "it was cancelled");
                }
                (Some(Then::Open(opening)), _) => {
                    self.go_on(Then::Open(Opening { let_go, ..opening }), ctx);
                }
                (Some(Then::Close { .. }), Answer::DoNotSave) => {
                    self.go_on(Then::Close { let_go }, ctx);
                }
                _ => {}
            },
        }
    }

    fn read_project(&mut self, opening: Opening, ctx: &egui::Context) {
        if self.jobs.busy() {
            return self.refuse_opening(opening, JOB_BUSY);
        }
        let file = file_name_of(&opening.path);
        let from = opening.path.clone();
        let ctx = ctx.clone();
        #[cfg(test)]
        let held = HELD.take();
        self.jobs.start(&format!("Opening {file}"), 0, move |_| {
            #[cfg(test)]
            wait(held);
            let read = feffit::project::open(&from).and_then(|(root, state)| {
                let known = Known {
                    path: from,
                    state,
                    kept: Some(digest(&root)),
                };
                Ok((Project::take(root)?, known))
            });
            let read = read.map_err(|e| e.to_string());
            Box::new(move |app: &mut Self| app.end_opening(read, &ctx))
        });
        self.project_file.doing = Doing::Reading(opening);
    }

    fn refuse_opening(&mut self, opening: Opening, why: &str) {
        let refused = format!("{}: not opened: {why}", file_name_of(&opening.path));
        self.tell_outcome(opening.calls, Err(refused), Vec::new());
    }

    /// Tell that something else came before `opening`.
    fn drop_opening(&mut self, opening: Opening, why: &str) {
        let told = format!("{}: not opened; {why}.", file_name_of(&opening.path));
        self.status.info(told.clone());
        for call in opening.calls {
            self.answer(call, Err(told.clone()));
        }
    }

    /// Put what was read in place of the session, or say why there is nothing.
    pub(super) fn end_opening(
        &mut self,
        read: Result<(Project, Known), String>,
        ctx: &egui::Context,
    ) {
        let Some(opening) = self.stop_reading() else {
            return;
        };
        let (project, known) = match read {
            Ok(read) => read,
            Err(e) => return self.refuse_opening(opening, &format!("{e}.")),
        };
        // The user went on working while it was read.
        if let Some(unsaved) = self.unsaved(opening.let_go) {
            return self.ask_first(Then::Open(opening), unsaved, ctx);
        }
        let gpu = self.gpu.clone();
        self.open_project(project, &gpu, ctx);
        let Opening { path, calls, .. } = opening;
        let groups = 0..self.session.groups.len();
        let (opened, notes) = self.told_of(&file_name_of(&path), "opened", groups);
        self.project_file.at = Some(known);
        self.tell_outcome(calls, Ok(opened), notes);
    }

    /// Take note of a finished save, start the next, and do what waited for the
    /// last. Once per frame, also of a window that is hidden.
    pub(super) fn poll_saves(&mut self, ctx: &egui::Context) {
        let Doing::Saving(saving) = &self.project_file.doing else {
            return;
        };
        match saving.written.try_recv() {
            Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
            written => {
                self.end_save(written.ok());
                if self.project_file.saving().is_none()
                    && let Some(next) = self.project_file.next.take()
                {
                    self.go_on(next.then, ctx);
                }
            }
        }
    }

    /// Keep a window that is to close open until every save is done, and the
    /// user has said what is to become of the work that is in no file.
    pub(super) fn before_closing(&mut self, ctx: &egui::Context) {
        let closing = Then::Close { let_go: None };
        let project_file = &mut self.project_file;
        match &project_file.doing {
            Doing::Closing => return,
            Doing::Saving(saving) => {
                let last = file_name_of(saving.last());
                match project_file.next.replace(closing.into()) {
                    Some(Next {
                        then: Then::Close { .. },
                        ..
                    }) => {}
                    before => {
                        if let Some(Then::Open(opening)) = before.map(|next| next.then) {
                            self.drop_opening(opening, "the window closes");
                        }
                        (self.status).info(format!("The window closes once {last} is saved."));
                    }
                }
            }
            Doing::Nothing | Doing::Reading(_) => {
                let (let_go, asked) = match (&project_file.doing, &project_file.next) {
                    (Doing::Reading(opening), _) => (opening.let_go, false),
                    (_, next) => (None, next.is_some()),
                };
                if !asked {
                    let Some(unsaved) = self.unsaved(let_go) else {
                        return;
                    };
                    if let Some(opening) = self.stop_reading() {
                        self.drop_opening(opening, "the window closes");
                    }
                    self.ask_first(closing, unsaved, ctx);
                }
            }
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
    }

    /// Wait for every save, for a program that ends without its window being
    /// closed first.
    pub(super) fn finish_saves(&mut self) {
        while let Doing::Saving(saving) = &self.project_file.doing {
            let written = saving.written.recv().ok();
            self.end_save(written);
            eprintln!("{}", self.status.line());
        }
    }

    /// End the save being written, whose writer died where there is no `written`,
    /// and start the next. What was to come after it does not, had it failed.
    fn end_save(&mut self, written: Option<Written>) {
        let Doing::Saving(saving) = std::mem::take(&mut self.project_file.doing) else {
            return;
        };
        let Saving {
            writing,
            mut waiting,
            ..
        } = saving;
        let Save {
            path,
            groups,
            left_out,
            mut calls,
            ..
        } = writing;
        let file = file_name_of(&path);
        let mut instead = "";
        let outcome = match written {
            Some(Ok((known, note))) => {
                self.project_file.at = Some(known);
                let note = note.map_or_else(String::new, |note| format!("; {note}"));
                let saved = format!("Saved {groups} group(s) to {file}");
                if left_out.is_empty() {
                    Ok(format!("{saved}{note}"))
                } else {
                    let names = left_out.iter().map(|(name, _)| name.replace('_', " "));
                    let names = names.collect::<Vec<_>>().join(", ");
                    Err(format!("{saved} without {names} (see the log){note}"))
                }
            }
            Some(Err(e)) => {
                match e {
                    ProjectError::Foreign(_) => {
                        instead = " \"Save project as…\" goes to another file.";
                    }
                    ProjectError::Changed => {
                        instead = " \"Save project as…\" goes to another file, or replaces \
                                   this one if it is chosen there.";
                        // What was saved there is in no file now.
                        if let Some(known) = &mut self.project_file.at {
                            known.kept = None;
                        }
                    }
                    _ => {}
                }
                Err(format!("{file}: not saved: {e}"))
            }
            None => Err(format!(
                "{file}: not saved: the writing stopped unexpectedly"
            )),
        };
        let left_out = left_out.iter().map(|(name, e)| {
            let name = name.replace('_', " ");
            LogEntry::error(format!("{file}: {name} is not in it: {e}"))
        });
        let outcome = match outcome {
            Ok(saved) => Ok(format!("{saved}.")),
            Err(e) => {
                let then = self.project_file.next.take().map(|next| next.then);
                let not_done = then.as_ref().map_or_else(String::new, Then::not_done);
                if let Some(Then::Open(opening)) = then {
                    calls.extend(opening.calls);
                }
                Err(format!("{e}{not_done}.{instead}"))
            }
        };
        self.tell_outcome(calls, outcome, left_out.collect());

        if !waiting.is_empty() {
            let (save, root) = waiting.remove(0);
            let known = self.project_file.at.as_ref();
            self.project_file.doing = Doing::Saving(Saving::start(save, root, waiting, known));
        }
    }
}

#[cfg(test)]
thread_local! {
    /// What the next write or read of a project started on this thread waits
    /// for. It dies where the sender is dropped unused.
    pub(super) static HELD: std::cell::RefCell<Option<Receiver<()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn wait(held: Option<Receiver<()>>) {
    if let Some(held) = held {
        held.recv().expect("the test lets this die");
    }
}
