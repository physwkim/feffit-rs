//! The file of the session: saving to it, and opening another, while the
//! window goes on.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

use eframe::egui;
use feffit::project::{Group, ProjectError};

use super::project::{Project, Saved};
use super::{JOB_BUSY, XafsViewApp, file_name_of};
use crate::desktop::FileDialog;
use crate::group_tools::{note_counts, note_line};
use crate::status_log::LogEntry;

/// The file the session was opened from or last saved to, and what is under way
/// with that or another.
#[derive(Default)]
pub(super) struct ProjectFile {
    at: Option<PathBuf>,
    doing: Doing,
}

#[derive(Default)]
enum Doing {
    #[default]
    Nothing,
    /// On the app's job slot, which it has to itself.
    Reading(PathBuf),
    Saving(Saving),
}

struct Saving {
    writing: Save,
    written: Receiver<Result<Option<String>, ProjectError>>,
    /// The session as it was when each was asked for, none twice to one file.
    waiting: Vec<(Save, Group)>,
    /// What waits for the last of them, and is dropped when one fails.
    then: Option<Then>,
}

struct Save {
    path: PathBuf,
    groups: usize,
    left_out: Vec<(&'static str, ProjectError)>,
}

enum Then {
    Open(PathBuf),
    Close,
}

impl Then {
    fn not_done(&self) -> String {
        match self {
            Then::Open(path) => format!("; {} is not opened", file_name_of(path)),
            Then::Close => "; the window stays open".to_owned(),
        }
    }
}

impl Saving {
    fn start(writing: Save, root: Group, waiting: Vec<(Save, Group)>, then: Option<Then>) -> Self {
        let (tx, written) = channel();
        let path = writing.path.clone();
        #[cfg(test)]
        let held = HELD.take();
        std::thread::spawn(move || {
            #[cfg(test)]
            wait(held);
            let version = env!("CARGO_PKG_VERSION");
            let _ = tx.send(feffit::project::save(path, &root, "XAFSView", version));
        });
        Self {
            writing,
            written,
            waiting,
            then,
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
            _ => self.at.as_deref(),
        }
    }

    /// The file being written.
    pub(super) fn saving(&self) -> Option<&Path> {
        match &self.doing {
            Doing::Saving(saving) => Some(&saving.writing.path),
            _ => None,
        }
    }

    pub(super) fn reading(&self) -> bool {
        matches!(self.doing, Doing::Reading(_))
    }
}

impl XafsViewApp {
    pub(super) fn open_project_dialog(&mut self, ctx: &egui::Context) {
        if let Some(path) = self.project_dialog().pick_file() {
            self.open_project_at(path, ctx);
        }
    }

    /// Save to the file of the session; to one asked for where it has none.
    pub(super) fn save_project(&mut self) {
        match self.project_file.target() {
            Some(path) => self.save_project_at(path.to_owned()),
            None => self.save_project_dialog(),
        }
    }

    pub(super) fn save_project_dialog(&mut self) {
        let name = (self.project_file.target()).map_or("xafsview.h5".to_owned(), file_name_of);
        if let Some(path) = self.project_dialog().set_file_name(name).save_file() {
            self.save_project_at(path);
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

    /// Save the session as it is now to `path`. One save is written at a time;
    /// this one waits for that, and an opening for this one.
    fn save_project_at(&mut self, path: PathBuf) {
        self.end_edits();
        let file = file_name_of(&path);
        let Saved { root, left_out } = match self.put_project() {
            Ok(saved) => saved,
            Err(e) => return self.status.error(format!("{file}: not saved: {e}.")),
        };
        let save = Save {
            path,
            groups: self.session.groups.len(),
            left_out,
        };
        let saving = match std::mem::take(&mut self.project_file.doing) {
            Doing::Nothing => Saving::start(save, root, Vec::new(), None),
            Doing::Reading(path) => {
                self.jobs = Default::default();
                let next = file_name_of(&path);
                (self.status).info(format!("{next}: will be opened once {file} is saved."));
                Saving::start(save, root, Vec::new(), Some(Then::Open(path)))
            }
            Doing::Saving(mut saving) => {
                (saving.waiting).retain(|(waiting, _)| waiting.path != save.path);
                saving.waiting.push((save, root));
                (self.status).info(format!(
                    "{file}: will be saved as it is now, once the save under way is done."
                ));
                saving
            }
        };
        self.project_file.doing = Doing::Saving(saving);
    }

    /// Open the project at `path` in place of the session, once every save is
    /// done. What was to be opened before gives way to it.
    fn open_project_at(&mut self, path: PathBuf, ctx: &egui::Context) {
        let file = file_name_of(&path);
        if self.jobs.busy() && !self.project_file.reading() {
            return (self.status).error(format!("{file}: not opened: {JOB_BUSY}"));
        }
        let before = match &mut self.project_file.doing {
            Doing::Nothing => None,
            Doing::Reading(before) => {
                self.jobs = Default::default();
                Some(std::mem::take(before))
            }
            Doing::Saving(saving) => {
                let last = file_name_of(saving.last());
                (self.status).info(format!("{file}: will be opened once {last} is saved."));
                match saving.then.replace(Then::Open(path.clone())) {
                    Some(Then::Open(before)) => Some(before),
                    _ => None,
                }
            }
        };
        if let Some(before) = before.filter(|before| *before != path) {
            let before = file_name_of(&before);
            (self.status).info(format!("{before}: not opened; {file} is opened instead."));
        }
        if self.project_file.saving().is_some() {
            return;
        }

        let from = path.clone();
        let ctx = ctx.clone();
        #[cfg(test)]
        let held = HELD.take();
        self.jobs.start(&format!("Opening {file}"), 0, move |_| {
            #[cfg(test)]
            wait(held);
            let read = feffit::project::open(from).and_then(Project::take);
            let read = read.map_err(|e| e.to_string());
            Box::new(move |app: &mut Self| app.end_opening(read, &ctx))
        });
        self.project_file.doing = Doing::Reading(path);
    }

    /// Put what was read in place of the session, or say why there is nothing.
    pub(super) fn end_opening(&mut self, read: Result<Project, String>, ctx: &egui::Context) {
        let Doing::Reading(path) = std::mem::take(&mut self.project_file.doing) else {
            return;
        };
        let file = file_name_of(&path);
        let project = match read {
            Ok(project) => project,
            Err(e) => return self.status.error(format!("{file}: not opened: {e}.")),
        };
        let gpu = self.gpu.clone();
        self.open_project(project, &gpu, ctx);
        self.project_file.at = Some(path);
        let groups = &self.session.groups;
        let opened = format!(
            "{file}: opened {} group(s){}.",
            groups.len(),
            note_counts(groups.iter())
        );
        let notes = groups.iter().filter_map(|g| note_line(g, &[]));
        let notes = notes.map(LogEntry::info).collect();
        // The outcome is on the status line.
        let _ = self.status.report(Ok(opened), notes);
    }

    /// Take note of a finished save, start the next, and do what waited for the
    /// last. Once per frame, also of a window that is hidden.
    pub(super) fn poll_saves(&mut self, ctx: &egui::Context) {
        let Doing::Saving(saving) = &self.project_file.doing else {
            return;
        };
        match saving.written.try_recv() {
            Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
            written => match self.end_save(written.ok()) {
                Some(Then::Open(path)) => self.open_project_at(path, ctx),
                Some(Then::Close) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                None => {}
            },
        }
    }

    /// Keep a window that is to close open until every save is done.
    pub(super) fn close_after_saves(&mut self, ctx: &egui::Context) {
        let Doing::Saving(saving) = &mut self.project_file.doing else {
            return;
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        if !matches!(saving.then.replace(Then::Close), Some(Then::Close)) {
            let last = file_name_of(saving.last());
            (self.status).info(format!("The window closes once {last} is saved."));
        }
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
    /// and start the next. Returns what to do now that all are done.
    fn end_save(&mut self, written: Option<Result<Option<String>, ProjectError>>) -> Option<Then> {
        let Doing::Saving(saving) = std::mem::take(&mut self.project_file.doing) else {
            return None;
        };
        let Saving {
            writing,
            mut waiting,
            then,
            ..
        } = saving;
        let Save {
            path,
            groups,
            left_out,
        } = writing;
        let file = file_name_of(&path);
        let outcome = match written {
            Some(Ok(note)) => {
                self.project_file.at = Some(path);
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
            Some(Err(e)) => Err(format!("{file}: not saved: {e}")),
            None => Err(format!(
                "{file}: not saved: the writing stopped unexpectedly"
            )),
        };
        let left_out = left_out.iter().map(|(name, e)| {
            let name = name.replace('_', " ");
            LogEntry::error(format!("{file}: {name} is not in it: {e}"))
        });
        let (outcome, then) = match outcome {
            Ok(saved) => (Ok(format!("{saved}.")), then),
            Err(e) => {
                let not_done = then.map_or_else(String::new, |then| then.not_done());
                (Err(format!("{e}{not_done}.")), None)
            }
        };
        // The outcome is on the status line.
        let _ = self.status.report(outcome, left_out.collect());

        if waiting.is_empty() {
            return then;
        }
        let (save, root) = waiting.remove(0);
        self.project_file.doing = Doing::Saving(Saving::start(save, root, waiting, then));
        None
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
