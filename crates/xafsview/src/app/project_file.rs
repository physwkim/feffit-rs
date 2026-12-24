//! The file of the session: saving to it, and opening another, while the
//! window goes on.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use feffit::project::{FileState, Group, ProjectError};

use super::project::{Project, Saved};
use super::recovery::{self, Left, Notes};
use super::unsaved::{Answer, LetGo, Lost, Question, digest};
use super::{JOB_BUSY, McpCall, XafsViewApp, file_name_of};
use crate::desktop::FileDialog;
use crate::group_tools::{note_counts, note_line};
use crate::mcp::ProjectArgs;
use crate::outputs::check_named;
use crate::status_log::LogEntry;

/// How long whoever looks at the file of the session waits for the drive.
const PATIENCE: Duration = Duration::from_secs(2);

/// The file the session was opened from or last saved to, and what is under way
/// with that or another.
#[derive(Default)]
pub(super) struct ProjectFile {
    /// Beside it, the [`digest`] of the session as it was opened or last saved,
    /// which is not that of the file where the file is without a part this program
    /// has. Nothing is unsaved while the session is so and the file
    /// [is there](Known::look).
    at: Option<(Known, u64)>,
    doing: Doing,
    /// What is to be done once every save is.
    next: Option<Next>,
    /// What the last save to each file said of the one it replaced, for the log
    /// of the session after this one.
    notes: BTreeMap<PathBuf, LogEntry>,
}

/// A project file as this program last read or wrote it.
#[derive(Clone)]
pub(super) struct Known {
    path: PathBuf,
    state: FileState,
    seen: Option<Seen>,
    /// The [`digest`] of what it has.
    kept: u64,
}

/// What a file system says of a file without reading it. While that is the same,
/// so is what the file has.
#[derive(Clone, Copy, PartialEq)]
struct Seen {
    length: u64,
    modified: SystemTime,
    /// Which file it is, and when anything of it last changed.
    #[cfg(unix)]
    file: (u64, u64, i64, i64),
}

impl Seen {
    fn of(path: &Path) -> io::Result<Seen> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        let file = std::fs::metadata(path)?;
        Ok(Seen {
            length: file.len(),
            modified: file.modified()?,
            #[cfg(unix)]
            file: (file.dev(), file.ino(), file.ctime(), file.ctime_nsec()),
        })
    }
}

impl Known {
    fn new(path: PathBuf, state: FileState, root: &Group) -> Known {
        // Looked at before it is read, so that a change in between is noticed.
        let seen = Seen::of(&path).ok();
        Known {
            seen: seen.filter(|_| state.is_at(&path).is_ok_and(|is_there| is_there)),
            path,
            state,
            kept: digest(root),
        }
    }

    /// The one at `path`, and what it has.
    pub(super) fn read(path: PathBuf) -> Result<(Known, Group), ProjectError> {
        let (root, state) = feffit::project::open(&path)?;
        Ok((Known::new(path, state, &root), root))
    }

    pub(super) fn kept(&self) -> u64 {
        self.kept
    }

    /// Look whether the file is there as it is known, or else say what became of
    /// it. Only then is anything saved that this program saved there. It does not
    /// wait longer than [`PATIENCE`] for the drive.
    pub(super) fn look(&self) -> Result<(), String> {
        let (tx, found) = channel();
        let Known {
            path, state, seen, ..
        } = self.clone();
        #[cfg(test)]
        let held = LOOK_HELD.take();
        std::thread::spawn(move || {
            #[cfg(test)]
            wait(held);
            let is_as_seen = seen.is_some() && Seen::of(&path).ok() == seen;
            let _ = tx.send(match is_as_seen {
                true => Ok(true),
                false => state.is_at(&path),
            });
        });
        let file = file_name_of(&self.path);
        match found.recv_timeout(PATIENCE) {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => Err(format!("{file} was changed by another program")),
            Ok(Err(e)) if e.kind() == io::ErrorKind::NotFound => Err(format!("{file} is gone")),
            Ok(Err(e)) => Err(format!("{file} cannot be read: {e}")),
            Err(_) => Err(format!("{file} could not be read in time")),
        }
    }

    /// Its path for a program that runs in another folder.
    pub(super) fn absolute(&self) -> PathBuf {
        std::path::absolute(&self.path).unwrap_or_else(|_| self.path.clone())
    }
}

struct Next {
    then: Then,
    /// What the user, and nobody else, has to answer before it is done.
    question: Option<Question>,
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
    /// The window, with nothing left to ask. Nothing changes the session then.
    Closing,
}

struct Opening {
    from: Source,
    /// Those who asked for it over MCP, not answered yet.
    calls: Vec<McpCall>,
    /// Whether the user did, who can be asked what may be lost.
    by_user: bool,
    /// By the user's word where it is `by_user`, else by that of the client who
    /// asked last.
    let_go: LetGo,
    /// What the file has, while the user is asked whether it may take the
    /// session's place.
    read: Option<Box<Read>>,
}

enum Source {
    File(PathBuf),
    /// The work of a program that was stopped.
    Left(Left),
}

impl Source {
    fn path(&self) -> PathBuf {
        match self {
            Source::File(path) => path.clone(),
            Source::Left(left) => left.path(),
        }
    }

    /// What it is called on the screen.
    fn name(&self) -> String {
        match self {
            Source::File(path) => file_name_of(path),
            Source::Left(left) => left.name(),
        }
    }
}

/// What was read for an [`Opening`].
pub(super) struct Read {
    project: Project,
    digest: u64,
    /// Whether it is work that no project file has: that of a recovery file.
    recovered: bool,
    /// The file of the session from then on, or why it has none.
    at: Result<Option<Known>, String>,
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
    asked: Instant,
    path: PathBuf,
    /// Whether that is the file of the session, to be replaced only as it is
    /// known.
    own: bool,
    /// Whether that session has [let go](ProjectFile::let_go) of its file since.
    ended: bool,
    groups: usize,
    left_out: Vec<(&'static str, ProjectError)>,
    /// Those who asked for it over MCP, not answered yet.
    calls: Vec<McpCall>,
}

enum Then {
    Open(Opening),
    Close { let_go: LetGo },
}

impl Then {
    fn let_go(&mut self) -> &mut LetGo {
        match self {
            Then::Open(opening) => &mut opening.let_go,
            Then::Close { let_go } => let_go,
        }
    }

    fn closes(&self) -> bool {
        matches!(self, Then::Close { .. })
    }

    fn not_done(&self) -> String {
        match self {
            Then::Open(opening) => format!("; {} is not opened", opening.from.name()),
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
        let (held, noted) = (HELD.take(), NOTED.take());
        std::thread::spawn(move || {
            #[cfg(test)]
            wait(held);
            let version = env!("CARGO_PKG_VERSION");
            let named = check_named(&path).map_err(|e| io::Error::other(e).into());
            let saved = named
                .and_then(|()| feffit::project::save(&path, &root, "XAFSView", version, expected));
            #[cfg(test)]
            let saved = saved.map(|(state, note)| (state, note.or(noted)));
            let _ = tx.send(saved.map(|(state, note)| (Known::new(path, state, &root), note)));
        });
        Self {
            writing,
            written,
            waiting,
        }
    }

    /// The save asked for last.
    fn last(&self) -> &Save {
        let waiting = self.waiting.last().map(|(save, _)| save);
        waiting.unwrap_or(&self.writing)
    }
}

impl ProjectFile {
    /// Where "Save project" saves to.
    pub(super) fn target(&self) -> Option<&Path> {
        match &self.doing {
            Doing::Saving(saving) if !saving.last().ended => Some(&saving.last().path),
            _ => self.known().map(|known| known.path.as_path()),
        }
    }

    /// Have no file from now on. Each save under way is written, and its file
    /// does not become that of the session.
    pub(super) fn let_go(&mut self) {
        self.at = None;
        if let Doing::Saving(saving) = &mut self.doing {
            let waiting = saving.waiting.iter_mut().map(|(save, _)| save);
            for save in waiting.chain([&mut saving.writing]) {
                save.ended = true;
            }
        }
    }

    /// The file being written.
    pub(super) fn saving(&self) -> Option<&Path> {
        match &self.doing {
            Doing::Saving(saving) => Some(&saving.writing.path),
            _ => None,
        }
    }

    /// The file of the session.
    pub(super) fn known(&self) -> Option<&Known> {
        self.at.as_ref().map(|(known, _)| known)
    }

    /// The [`digest`] of the session with nothing done since it was in that.
    pub(super) fn clean(&self) -> Option<u64> {
        self.at.as_ref().map(|&(_, clean)| clean)
    }

    pub(super) fn reading(&self) -> bool {
        matches!(self.doing, Doing::Reading(_))
    }

    pub(super) fn closing(&self) -> bool {
        matches!(self.doing, Doing::Closing)
    }

    fn asks(&self) -> bool {
        let next = self.next.as_ref();
        next.is_some_and(|next| next.question.is_some())
    }
}

impl XafsViewApp {
    pub(super) fn open_project_dialog(&mut self, ctx: &egui::Context) {
        if let Some(path) = self.project_dialog().pick_file() {
            self.open_for_user(Source::File(path), ctx);
        }
    }

    pub(super) fn open_left(&mut self, left: Left, ctx: &egui::Context) {
        self.open_for_user(Source::Left(left), ctx);
    }

    fn open_for_user(&mut self, from: Source, ctx: &egui::Context) {
        let opening = Opening {
            from,
            calls: Vec::new(),
            by_user: true,
            let_go: LetGo::default(),
            read: None,
        };
        self.open_project_at(opening, false, ctx);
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
            let read = feffit::project::open(path).and_then(|(mut root, _)| {
                Notes::take(&mut root.attributes);
                Project::take(root)
            });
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
    /// Returns whether it will be written.
    pub(super) fn save_project(&mut self) -> bool {
        match self.project_file.target() {
            Some(path) => self.save_project_at(path.to_owned(), true, None),
            None => self.save_project_dialog(),
        }
    }

    /// Returns whether it will be written.
    pub(super) fn save_project_dialog(&mut self) -> bool {
        let name = (self.project_file.target()).map_or("xafsview.h5".to_owned(), file_name_of);
        match self.project_dialog().set_file_name(name).save_file() {
            Some(path) => self.save_project_at(path, false, None),
            None => false,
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
            ("open", path) => {
                let from = match (path, args.recovery) {
                    (Some(path), None) => Ok(Source::File(path)),
                    (None, Some(id)) => self.recovery.take(&id).map(Source::Left),
                    (None, None) => Err("path: the file to open is needed".to_owned()),
                    (Some(_), Some(_)) => Err("path, recovery: only one can be opened".to_owned()),
                };
                match from {
                    Ok(from) => {
                        let opening = Opening {
                            from,
                            calls: vec![call],
                            by_user: false,
                            let_go: LetGo::default(),
                            read: None,
                        };
                        let drops = args.drop_unsaved == Some(true);
                        return self.open_project_at(opening, drops, ctx);
                    }
                    Err(e) => e,
                }
            }
            ("add", Some(path)) => return self.add_groups_at(path, Some(call)),
            ("add", None) => "path: the file to open is needed".to_owned(),
            ("list_recovery", _) => {
                let all = self.recovery.list();
                return self.answer(call, Ok(all));
            }
            ("delete_recovery", _) => {
                let id = args.recovery.unwrap_or_default();
                match self.recovery.take(&id) {
                    Ok(left) => {
                        let deleted = recovery::delete(left);
                        return self.tell_outcome(vec![call], Ok(deleted), Vec::new());
                    }
                    Err(e) => e,
                }
            }
            ("save", path) => {
                let own = path.is_none();
                match path.or_else(|| self.project_file.target().map(Path::to_owned)) {
                    Some(path) => {
                        self.save_project_at(path, own, Some(call));
                        return;
                    }
                    None => "path: the file to save to is needed, for the session has none yet"
                        .to_owned(),
                }
            }
            (other, _) => format!(
                "unknown action {other:?}; one of open, add, save, list_recovery, delete_recovery"
            ),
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
    /// file is not replaced where another program has changed it. Returns whether
    /// it will be written.
    fn save_project_at(&mut self, path: PathBuf, own: bool, call: Option<McpCall>) -> bool {
        self.end_edits();
        let file = file_name_of(&path);
        let calls = Vec::from_iter(call);
        let Saved { root, left_out } = match self.put_project() {
            Ok(saved) => saved,
            Err(e) => {
                let refused = format!("{file}: not saved: {e}.");
                self.tell_outcome(calls, Err(refused), Vec::new());
                return false;
            }
        };
        if let Some(Then::Open(opening)) = (self.project_file.next.as_mut()).map(|n| &mut n.then) {
            // It may be the file this writes.
            opening.read = None;
        }
        let mut save = Save {
            asked: recovery::now(),
            path,
            own,
            ended: false,
            groups: self.session.groups.len(),
            left_out,
            calls,
        };
        let known = self.project_file.at.as_ref().map(|(known, _)| known);
        let saving = match std::mem::take(&mut self.project_file.doing) {
            Doing::Nothing | Doing::Closing => Saving::start(save, root, Vec::new(), known),
            Doing::Reading(opening) => {
                self.jobs = Default::default();
                let next = opening.from.name();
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
        true
    }

    /// Open a project in place of the session, once every save is done. What was
    /// to be done before gives way to it, unless the user is asked about that.
    /// A client who `drops` the session lets go of it as it is now.
    fn open_project_at(&mut self, mut opening: Opening, drops: bool, ctx: &egui::Context) {
        self.apply_ended(ctx);
        let file = opening.from.name();
        if self.jobs.busy() && !self.project_file.reading() {
            return self.refuse_opening(opening, JOB_BUSY);
        }
        if !opening.by_user {
            // Refused, it leaves what is under way alone.
            if self.project_file.asks() {
                let asked = "the user is being asked about unsaved work.";
                return self.refuse_opening(opening, asked);
            }
            let lost = self.lost(false);
            if drops {
                opening.let_go = LetGo::all_of(&lost);
            }
            if self.project_file.saving().is_none() && !opening.let_go.covers(&lost) {
                return self.ask_first(Then::Open(opening), lost, ctx);
            }
        }
        let next = self.project_file.next.take().map(|next| next.then);
        match next.or_else(|| self.stop_reading().map(Then::Open)) {
            Some(Then::Open(before)) if before.from.path() == opening.from.path() => {
                if before.by_user {
                    opening.by_user = true;
                    opening.let_go = before.let_go;
                }
                opening.calls.extend(before.calls);
            }
            Some(Then::Open(before)) => {
                self.drop_opening(before, &format!("{file} is opened instead"));
            }
            Some(Then::Close { .. }) => {
                let instead = format!("The window stays open; {file} is opened instead.");
                self.status.info(instead);
            }
            None => {}
        }
        if let Doing::Saving(saving) = &self.project_file.doing {
            let last = file_name_of(&saving.last().path);
            let waits = format!("{file}: will be opened once {last} is saved.");
            self.status.info(waits);
            self.project_file.next = Some(Then::Open(opening).into());
        } else {
            self.end_session(Then::Open(opening), None, ctx);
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

    /// The one way to end the session, for `then` to come: once what has ended is
    /// applied, and where nothing is lost but what whoever wants it let go of.
    /// That is all of it if the user's answer to what was `asked` is one to this.
    fn end_session(&mut self, mut then: Then, asked: Option<&Lost>, ctx: &egui::Context) {
        self.apply_ended(ctx);
        let lost = self.lost(then.closes());
        let answered = asked.is_some_and(|asked| lost.is_no_more_than(asked));
        if answered {
            *then.let_go() = LetGo::all_of(&lost);
        }
        let agreed = answered || then.let_go().covers(&lost);
        match then {
            Then::Open(opening) if self.jobs.busy() => self.refuse_opening(opening, JOB_BUSY),
            then if !agreed => self.ask_first(then, lost, ctx),
            // It comes back here when that is done.
            then if self.project_file.saving().is_some() => {
                self.project_file.next = Some(then.into());
            }
            Then::Open(opening) => self.read_project(opening, ctx),
            Then::Close { .. } => self.close_window(ctx),
        }
    }

    fn close_window(&mut self, ctx: &egui::Context) {
        self.project_file.doing = Doing::Closing;
        // Whoever waits is told that the program closes.
        self.mcp_job_reply = None;
        self.mcp_feff_reply = None;
        self.mcp_shot_replies.clear();
        self.recovery.leave();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Ask the user what is to become of what is `lost` before `then` is done, or
    /// refuse it where it is not the user who wants it.
    fn ask_first(&mut self, then: Then, lost: Lost, ctx: &egui::Context) {
        match then {
            Then::Open(opening) if !opening.by_user => {
                let since = match opening.let_go.work {
                    Some(work) if work != lost.digest => ", changed since it was to be dropped",
                    _ => "",
                };
                let missing = lost.missing.map(|why| format!("{why}; "));
                let missing = missing.unwrap_or_default();
                let work = lost.work.join(", ");
                let why = if lost.left_out.is_empty() {
                    format!(
                        "{missing}the session has unsaved work{since}: {work}. Save it first, or \
                         set drop_unsaved to lose it."
                    )
                } else {
                    // What it is to let go of cannot be told from what comes after.
                    format!(
                        "{missing}the session has unsaved work: {work}. Its user alone can lose \
                         it, in the window, for no file can hold all of it: {}.",
                        lost.left_out.join(", ")
                    )
                };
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
                    question: Some(lost.into()),
                });
            }
        }
    }

    /// The question of what may be lost, where there is one, and what its answer
    /// brings. Drawn last, for the session ends with it.
    pub(super) fn unsaved_question(&mut self, ctx: &egui::Context) {
        let Some(Next {
            then,
            question: Some(question),
        }) = &self.project_file.next
        else {
            return;
        };
        let (go_on, what_comes) = match then {
            Then::Open(opening) => ("Open", format!("{} takes its place.", opening.from.name())),
            Then::Close { .. } => ("Close", "The window closes.".to_owned()),
        };
        let file = (self.project_file.known()).map(|known| file_name_of(&known.path));
        let under_way = if then.closes() {
            self.under_way()
        } else {
            Vec::new()
        };
        if !under_way.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        match question.ask(ctx, (go_on, &what_comes), file.as_deref(), &under_way) {
            None => {}
            Some(Answer::Save) => {
                // Where nothing will be written, the user has not answered.
                if self.save_project()
                    && let Some(next) = &mut self.project_file.next
                {
                    next.question = None;
                    next.then.let_go().add_runs();
                }
            }
            Some(answer) => {
                let Some(Next {
                    then,
                    question: Some(question),
                }) = self.project_file.next.take()
                else {
                    return;
                };
                match (then, answer) {
                    (then, Answer::GoOn) => {
                        self.end_session(then, Some(&question.lost), ctx);
                    }
                    (Then::Open(opening), _) => self.drop_opening(opening, "it was cancelled"),
                    (Then::Close { .. }, _) => {}
                }
            }
        }
    }

    /// Read what is to take the place of the session, and put it there if that
    /// is done.
    fn read_project(&mut self, mut opening: Opening, ctx: &egui::Context) {
        if let Some(read) = opening.read.take() {
            return self.take_place(opening, *read, ctx);
        }
        let file = opening.from.name();
        let path = opening.from.path();
        let find_project = match &opening.from {
            Source::File(_) => None,
            Source::Left(left) => Some(left.notes().find_project()),
        };
        let ctx = ctx.clone();
        #[cfg(test)]
        let held = HELD.take();
        self.jobs.start(&format!("Opening {file}"), 0, move |_| {
            #[cfg(test)]
            wait(held);
            let read = Known::read(path).and_then(|(known, mut root)| {
                let noted = Notes::take(&mut root.attributes).is_some();
                let recovered = noted || find_project.is_some();
                Ok(Read {
                    digest: digest(&root),
                    project: Project::take(root)?,
                    recovered,
                    at: match find_project {
                        Some(find_project) => find_project(),
                        None if recovered => Err("it is recovered work".to_owned()),
                        None => Ok(Some(known)),
                    },
                })
            });
            let read = read.map_err(|e| e.to_string());
            Box::new(move |app: &mut Self| app.end_opening(read, &ctx))
        });
        self.project_file.doing = Doing::Reading(opening);
    }

    fn refuse_opening(&mut self, opening: Opening, why: &str) {
        let refused = format!("{}: not opened: {why}", opening.from.name());
        self.tell_outcome(opening.calls, Err(refused), Vec::new());
        self.offer_again(opening.from);
    }

    fn offer_again(&mut self, from: Source) {
        if let Source::Left(left) = from {
            self.recovery.give_back(left);
        }
    }

    /// Tell that something else came before `opening`.
    fn drop_opening(&mut self, opening: Opening, why: &str) {
        let told = format!("{}: not opened; {why}.", opening.from.name());
        self.status.info(told.clone());
        for call in opening.calls {
            self.answer(call, Err(told.clone()));
        }
        self.offer_again(opening.from);
    }

    /// Have what was read take the place of the session, or say why there is
    /// nothing.
    pub(super) fn end_opening(&mut self, read: Result<Read, String>, ctx: &egui::Context) {
        let Some(mut opening) = self.stop_reading() else {
            return;
        };
        match read {
            Ok(read) => {
                opening.read = Some(Box::new(read));
                self.end_session(Then::Open(opening), None, ctx);
            }
            Err(e) => {
                if let Source::Left(left) = &mut opening.from {
                    left.is_damaged(&e);
                }
                self.refuse_opening(opening, &format!("{e}."));
            }
        }
    }

    fn take_place(&mut self, opening: Opening, read: Read, ctx: &egui::Context) {
        let Read {
            project,
            digest,
            recovered,
            at,
        } = read;
        let of_saves = std::mem::take(&mut self.project_file.notes);
        let gpu = self.gpu.clone();
        self.open_project(project, &gpu, ctx);
        let Opening { from, calls, .. } = opening;
        let groups = 0..self.session.groups.len();
        let (mut opened, of_groups) = self.told_of(&from.name(), "opened", groups);
        let notes = of_saves.into_values().chain(of_groups).collect();
        let at = at.unwrap_or_else(|why| {
            opened +=
                &format!(" The session has no file, and \"Save project\" asks for one: {why}.");
            None
        });
        self.project_file.at = at.map(|known| {
            let is_that = known.kept == digest;
            let clean = if is_that { self.state().0 } else { known.kept };
            (known, clean)
        });
        let left = match from {
            Source::Left(left) => Some((left, digest)),
            Source::File(_) => None,
        };
        self.recovery.begin(left, recovered, &self.session.groups);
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
                if self.project_file.saving().is_some() {
                    return;
                }
                match self.project_file.next.take() {
                    None => {}
                    Some(Next {
                        then,
                        question: None,
                    }) => self.end_session(then, None, ctx),
                    // A client's save is no answer.
                    Some(Next {
                        then,
                        question: Some(before),
                    }) => {
                        let lost = self.lost(then.closes());
                        let was_not = before.saved_in.is_some() || !before.lost.work.is_empty();
                        let known = self.project_file.known();
                        let saved_in = known.filter(|_| was_not && lost.work.is_empty());
                        let saved_in = saved_in.map(|known| file_name_of(&known.path));
                        self.project_file.next = Some(Next {
                            then,
                            question: Some(Question { lost, saved_in }),
                        });
                    }
                }
            }
        }
    }

    /// Keep a window that is to close open until every save is done, and the
    /// user has said what may be lost.
    pub(super) fn before_closing(&mut self, ctx: &egui::Context) {
        let closing = Then::Close {
            let_go: LetGo::default(),
        };
        let next = self.project_file.next.as_ref();
        // The cross brings no answer, and nothing new.
        let known = next.is_some_and(|next| next.question.is_some() || next.then.closes());
        match &self.project_file.doing {
            Doing::Closing => return,
            _ if known => {}
            Doing::Saving(saving) => {
                let last = file_name_of(&saving.last().path);
                let before = self.project_file.next.replace(closing.into());
                if let Some(Then::Open(opening)) = before.map(|next| next.then) {
                    self.drop_opening(opening, "the window closes");
                }
                (self.status).info(format!("The window closes once {last} is saved."));
            }
            Doing::Nothing | Doing::Reading(_) => {
                if let Some(opening) = self.stop_reading() {
                    self.drop_opening(opening, "the window closes");
                }
                self.end_session(closing, None, ctx);
                if self.project_file.closing() {
                    return;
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
            asked,
            path,
            ended,
            groups,
            left_out,
            mut calls,
            ..
        } = writing;
        let file = file_name_of(&path);
        let mut instead = "";
        let outcome = match written {
            Some(Ok((known, note))) => {
                self.recovery.saved(asked);
                if !ended {
                    let clean = known.kept;
                    self.project_file.at = Some((known, clean));
                }
                self.project_file.notes.remove(&path);
                let note = note.map_or_else(String::new, |note| {
                    let told = LogEntry::info(format!("{file}: {note}."));
                    self.project_file.notes.insert(path, told);
                    format!("; {note}")
                });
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
                        self.recovery.touch();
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
                let next = &mut self.project_file.next;
                let then = next.take_if(|next| next.question.is_none());
                let then = then.map(|next| next.then);
                let not_done = then.as_ref().map_or_else(String::new, Then::not_done);
                if let Some(Then::Open(opening)) = then {
                    calls.extend(opening.calls);
                    self.offer_again(opening.from);
                }
                Err(format!("{e}{not_done}.{instead}"))
            }
        };
        self.tell_outcome(calls, outcome, left_out.collect());

        if !waiting.is_empty() {
            let (save, root) = waiting.remove(0);
            let known = self.project_file.known();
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
    /// The same for the next look at the file of the session.
    pub(super) static LOOK_HELD: std::cell::RefCell<Option<Receiver<()>>> =
        const { std::cell::RefCell::new(None) };
    /// What the next save started on this thread says of the file it replaced.
    pub(super) static NOTED: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn wait(held: Option<Receiver<()>>) {
    if let Some(held) = held {
        held.recv().expect("the test lets this die");
    }
}
