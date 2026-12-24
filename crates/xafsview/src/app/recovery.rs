//! The recovery file: the unsaved work of the program that is running, in the
//! program's own folder. One that was stopped leaves it there, and the next
//! start offers it.

use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use feffit::project::{Attribute, Attributes, Group};

use super::project::Saved;
use super::project_file::Known;
use super::unsaved::digest;
use super::{XafsViewApp, file_name_of};
use crate::outputs::own_file;

/// The least time from one gathering of the work to the next.
const APART: Duration = Duration::from_secs(120);

/// That time, too, in gatherings: each holds the window still.
const SHARE: u32 = 100;

/// How long nothing was typed, clicked or moved before one.
const QUIET: Duration = Duration::from_secs(2);

/// How long recovered work waits for the project it came from.
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });

/// What a recovery file says at its root beside what a project file does.
const OF: &str = "recovery_of";
const KEPT: &str = "recovery_kept";
const GROUPS: &str = "recovery_groups";
const WITHOUT: &str = "recovery_without";
const NOTES: [&str; 4] = [OF, KEPT, GROUPS, WITHOUT];

/// The files of one session. That with its work is offered for as long as the
/// lock file is there and no program holds that locked.
#[derive(Clone)]
struct Files {
    folder: PathBuf,
    name: String,
}

impl Files {
    fn lock(&self) -> PathBuf {
        self.folder.join(format!("{}.lock", self.name))
    }

    fn work(&self) -> PathBuf {
        self.folder.join(format!("{}.h5", self.name))
    }

    /// The name of those that `file` is one of.
    fn name_of(file: &str) -> Option<&str> {
        let name = (file.strip_suffix(".lock"))
            .or_else(|| file.strip_prefix('.')?.strip_suffix(".h5.saving"))
            .or_else(|| file.strip_suffix(".h5"))?;
        let (process, number) = name.split_once('-')?;
        let is_number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        (is_number(process) && is_number(number)).then_some(name)
    }

    fn clear(&self) {
        let _ = fs::remove_file(self.lock());
        self.clear_work();
    }

    fn clear_work(&self) {
        let _ = fs::remove_file(self.work());
        let _ = fs::remove_file(self.folder.join(format!(".{}.h5.saving", self.name)));
    }

    /// Write `root`, unless its [`digest`] is that of what these files have, or
    /// that beside the `project` file, which is still there.
    fn write(
        &self,
        mut root: Group,
        notes: &Notes,
        has: Option<u64>,
        project: Option<(Known, u64)>,
    ) -> Result<Kept, String> {
        let digest = digest(&root);
        if project.is_some_and(|(known, clean)| clean == digest && known.look().is_ok()) {
            return Ok(Kept::InProject(digest));
        }
        if has == Some(digest) && self.work().exists() {
            return Ok(Kept::Here(digest));
        }
        notes.put(&mut root.attributes);
        let version = env!("CARGO_PKG_VERSION");
        let written = feffit::project::save(self.work(), &root, "XAFSView", version, None);
        if !self.lock().exists() {
            self.clear_work();
            return Err("its folder was cleared".to_owned());
        }
        (written.map(|_| Kept::Here(digest))).map_err(|e| e.to_string())
    }
}

/// Where the work was found or put, by its [`digest`].
enum Kept {
    /// In the recovery file.
    Here(u64),
    /// In the project file as that was when the work was gathered. The recovery
    /// file has something else, or there is none.
    InProject(u64),
}

/// The [`Files`] this program holds locked, until it ends or drops this.
struct Place {
    files: Files,
    _lock: File,
}

impl Place {
    fn new(folder: &Path) -> io::Result<Place> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let mut made = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut made, 0o700);
        made.recursive(true).create(folder)?;
        for _ in 0..100 {
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let files = Files {
                folder: folder.to_owned(),
                name: format!("{}-{number}", std::process::id()),
            };
            let lock = match own_file(&files.lock(), true) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                lock => lock?,
            };
            match lock.try_lock() {
                // Unless another program took it for one left behind.
                Ok(()) if files.lock().exists() => return Ok(Place { files, _lock: lock }),
                Ok(()) | Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(e)) => {
                    files.clear();
                    return Err(e);
                }
            }
        }
        Err(io::Error::other("no name in it is free"))
    }

    /// That of `files`, where no program holds them any more.
    fn left(files: Files) -> Option<Place> {
        let lock = own_file(&files.lock(), false).ok()?;
        lock.try_lock().ok()?;
        (files.lock().exists()).then_some(Place { files, _lock: lock })
    }
}

/// What a recovery file says of its work.
#[derive(Clone, Default)]
pub(super) struct Notes {
    /// The file of the session it was.
    project: Option<PathBuf>,
    /// The [`digest`] of what that had.
    kept: Option<u64>,
    groups: i64,
    /// What could not be stored.
    without: Vec<String>,
}

impl Notes {
    fn put(&self, attributes: &mut Attributes) {
        let mut put = |name: &str, note| attributes.insert(name.to_owned(), note);
        if let Some(path) = &self.project {
            put(OF, Attribute::Text(path.to_string_lossy().into_owned()));
        }
        if let Some(kept) = self.kept {
            put(KEPT, Attribute::Whole(kept.cast_signed()));
        }
        put(GROUPS, Attribute::Whole(self.groups));
        if !self.without.is_empty() {
            put(WITHOUT, Attribute::Texts(self.without.clone()));
        }
    }

    /// Those of a recovery file, which a project file has none of.
    pub(super) fn take(attributes: &mut Attributes) -> Option<Notes> {
        let [of, kept, groups, without] = NOTES.map(|name| attributes.remove(name));
        let Some(Attribute::Whole(groups)) = groups else {
            return None;
        };
        Some(Notes {
            project: match of {
                Some(Attribute::Text(path)) => Some(path.into()),
                _ => None,
            },
            kept: match kept {
                Some(Attribute::Whole(kept)) => Some(kept.cast_unsigned()),
                _ => None,
            },
            groups,
            without: match without {
                Some(Attribute::Texts(names)) => names,
                _ => Vec::new(),
            },
        })
    }

    /// Read, while the work is, the project that came from. It is the file of the
    /// session again only as it was then; what is returned says so or why not,
    /// also where the drive with it does not answer.
    pub(super) fn find_project(self) -> impl FnOnce() -> Result<Option<Known>, String> {
        let (tx, found) = channel();
        let of = self.project.clone();
        #[cfg(test)]
        let held = HELD.take();
        std::thread::spawn(move || {
            #[cfg(test)]
            super::project_file::wait(held);
            let _ = tx.send(match (self.project, self.kept) {
                (None, _) => Ok(None),
                (Some(path), kept) => match Known::read(path) {
                    Ok((known, _)) if Some(known.kept()) == kept => Ok(Some(known)),
                    Ok(_) => Err("it has changed since".to_owned()),
                    Err(e) => Err(e.to_string()),
                },
            });
        });
        move || {
            let found = found.recv_timeout(PATIENCE);
            let found = found.unwrap_or_else(|_| Err("it could not be read in time".to_owned()));
            found.map_err(|e| format!("{}: {e}", of.unwrap_or_default().display()))
        }
    }
}

/// The work of a program that was stopped.
pub(super) struct Left {
    place: Place,
    written: Option<SystemTime>,
    /// What there is to say of it, or why it cannot be read.
    notes: Result<Notes, String>,
    /// Whether the user is asked if it is to be deleted.
    deleting: bool,
}

impl Left {
    fn new(place: Place) -> Self {
        let work = place.files.work();
        let written = fs::metadata(&work).and_then(|file| file.modified()).ok();
        let notes = feffit::project::head(&work, &NOTES);
        Self {
            place,
            written,
            notes: (notes.map(|mut notes| Notes::take(&mut notes).unwrap_or_default()))
                .map_err(|e| e.to_string()),
            deleting: false,
        }
    }

    /// All that no program holds in `folder`. What else is there and offered to
    /// nobody is removed.
    fn all(folder: &Path) -> Vec<Left> {
        let Ok(files) = fs::read_dir(folder) else {
            return Vec::new();
        };
        let names = files.filter_map(|file| {
            let file = file.ok()?.file_name();
            Files::name_of(file.to_str()?).map(str::to_owned)
        });
        let mut all = Vec::new();
        for name in names.collect::<BTreeSet<_>>() {
            let files = Files {
                folder: folder.to_owned(),
                name,
            };
            if !files.lock().exists() {
                files.clear_work();
            } else if let Some(place) = Place::left(files) {
                match place.files.work().exists() {
                    true => all.push(Left::new(place)),
                    false => place.files.clear(),
                }
            }
        }
        all
    }

    pub(super) fn path(&self) -> PathBuf {
        self.place.files.work()
    }

    pub(super) fn notes(&self) -> Notes {
        self.notes.clone().unwrap_or_default()
    }

    /// What it is called on the screen.
    pub(super) fn name(&self) -> String {
        match &self.notes {
            Ok(Notes {
                project: Some(path),
                ..
            }) => format!("{} (recovered)", file_name_of(path)),
            _ => "recovered work".to_owned(),
        }
    }

    pub(super) fn is_damaged(&mut self, why: &str) {
        self.notes = Err(why.to_owned());
    }

    fn about(&self) -> String {
        let when = self.written.and_then(|at| at.elapsed().ok());
        let when = when.map_or("at an unknown time".to_owned(), |since| {
            match since.as_secs() / 60 {
                0 => "less than a minute ago".to_owned(),
                min @ 1..120 => format!("{min} min ago"),
                min @ 120..2880 => format!("{} hours ago", min / 60),
                min => format!("{} days ago", min / 1440),
            }
        });
        match &self.notes {
            Ok(notes) => {
                let without = match notes.without.is_empty() {
                    true => String::new(),
                    false => format!(" without {}", notes.without.join(", ")),
                };
                let project = match &notes.project {
                    Some(path) => format!("not saved to {}", path.display()),
                    None => "in no project file".to_owned(),
                };
                format!("{} group(s){without}, kept {when}, {project}", notes.groups)
            }
            Err(e) => {
                let path = self.path();
                format!("kept {when}, cannot be read: {}: {e}", path.display())
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui) -> Option<Choice> {
        let mut choice = None;
        ui.strong(self.name());
        ui.label(self.about());
        ui.horizontal(|ui| {
            if self.deleting {
                ui.label("There is no other copy of it.");
                if ui.button("Delete it").clicked() {
                    choice = Some(Choice::Delete);
                }
                self.deleting = !ui.button("Keep it").clicked();
            } else {
                let open = ui.add_enabled(self.notes.is_ok(), egui::Button::new("Open"));
                if open.clicked() {
                    choice = Some(Choice::Open);
                }
                self.deleting = ui.button("Delete…").clicked();
            }
        });
        choice
    }
}

enum Choice {
    Open,
    Delete,
}

/// The recovery file of the session, and what programs that were stopped left.
pub(super) struct Recovery {
    /// Without one there is no recovery file.
    folder: Option<PathBuf>,
    /// Where the session's is, once there was something to keep.
    own: Option<Place>,
    /// The [`digest`] of the work in it.
    has: Option<u64>,
    writing: Option<Writing>,
    /// When the work was last gathered, and how long that took.
    gathered: Instant,
    took: Duration,
    /// When something was first done since.
    touched: Option<Instant>,
    /// When something was last typed, clicked or moved.
    input: Instant,
    /// Whether FEFF was running in the last frame.
    feff: bool,
    /// Whether the session is that of a recovery file, and in no other file yet.
    taken_up: bool,
    /// Whether the user knows that it cannot be written.
    told: bool,
    looking: Option<Receiver<Vec<Left>>>,
    /// What the user is offered.
    left: Vec<Left>,
}

struct Writing {
    written: Receiver<Result<Kept, String>>,
    /// Whether the work is all there is.
    whole: bool,
    /// The [`digest`] of what was saved since it was gathered.
    saved: Option<u64>,
}

impl Recovery {
    pub(super) fn new(folder: Option<PathBuf>) -> Self {
        Self {
            folder,
            own: None,
            has: None,
            writing: None,
            gathered: now(),
            took: Duration::ZERO,
            touched: None,
            input: now(),
            feff: false,
            taken_up: false,
            told: false,
            looking: None,
            left: Vec::new(),
        }
    }

    /// The one of a program that starts, which offers what others left.
    pub(super) fn start(ctx: &egui::Context) -> Self {
        let mut recovery = Self::new(own_folder());
        if let Some(folder) = recovery.folder.clone() {
            let (tx, looking) = channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Left::all(&folder));
                ctx.request_repaint();
            });
            recovery.looking = Some(looking);
        }
        recovery
    }

    pub(super) fn taken_up(&self) -> bool {
        self.taken_up
    }

    /// Take note that something was done which the session can hold.
    pub(super) fn touch(&mut self) {
        self.touched.get_or_insert_with(now);
    }

    /// How long the work is not to be gathered yet. The release of a button that
    /// is down asks again.
    fn wait(&self, ctx: &egui::Context) -> Option<Duration> {
        let touched = self.touched?;
        let windows = viewports(ctx);
        let drags = |&id: &egui::ViewportId| ctx.input_for(id, |i| i.pointer.any_down());
        if self.folder.is_none() || self.writing.is_some() || windows.iter().any(drags) {
            return None;
        }
        // What this frame brings is noted at its end only.
        let has_input = |&id: &egui::ViewportId| ctx.input_for(id, |i| !i.raw.events.is_empty());
        let input = if windows.iter().any(has_input) {
            now()
        } else {
            self.input
        };
        let due = touched.max(self.gathered + APART.max(SHARE * self.took));
        // Whoever never pauses is held up all the same.
        let at = due.max((input + QUIET).min(due + APART));
        Some(at.saturating_duration_since(now()))
    }

    /// Take note that the session as it was at `asked` is in its file, which has
    /// the [`digest`] `kept`.
    pub(super) fn saved(&mut self, asked: Instant, kept: u64) {
        if self.gathered <= asked || (self.writing.is_none() && self.has == Some(kept)) {
            self.leave();
        } else if let Some(writing) = &mut self.writing {
            writing.saved = Some(kept);
        }
    }

    /// Take note that the save asked for at `asked` changed what the project file
    /// has: work gathered since was compared with what it had before.
    pub(super) fn look_again(&mut self, asked: Instant) {
        if self.gathered > asked {
            self.touch();
        }
    }

    /// Remove the recovery file: nobody is to miss its work.
    pub(super) fn leave(&mut self) {
        // A writer under way finds no lock file, and removes what it wrote.
        self.writing = None;
        self.has = None;
        self.taken_up = false;
        if let Some(place) = self.own.take() {
            place.files.clear();
        }
    }

    /// Another session took the place of the one there was: that of `left`, which
    /// has the [`digest`], or of another file. That may be `recovered` too.
    pub(super) fn begin(&mut self, left: Option<(Left, u64)>, recovered: bool) {
        self.leave();
        self.gathered = now();
        self.touched = None;
        self.taken_up = recovered;
        match left {
            Some((left, has)) => {
                self.own = Some(left.place);
                self.has = Some(has);
            }
            None if recovered => self.touch(),
            None => {}
        }
    }

    /// Offer `left` again.
    pub(super) fn give_back(&mut self, left: Left) {
        self.offer([left]);
    }

    fn offer(&mut self, left: impl IntoIterator<Item = Left>) {
        self.left.extend(left);
        self.left
            .sort_by_key(|left| std::cmp::Reverse(left.written));
    }

    /// What the window does not offer, now that this program has looked.
    fn others(&mut self) -> Vec<Left> {
        if let Some(looking) = self.looking.take() {
            self.offer(looking.recv().into_iter().flatten());
        }
        self.folder.as_deref().map(Left::all).unwrap_or_default()
    }

    /// Name all that programs left, for MCP.
    pub(super) fn list(&mut self) -> String {
        let others = self.others();
        let all: Vec<&Left> = self.left.iter().chain(&others).collect();
        if all.is_empty() {
            return "There is no recovered work.".to_owned();
        }
        let line = |left: &&Left| {
            let (id, name) = (&left.place.files.name, left.name());
            format!("{id}: {name}: {}", left.about())
        };
        let lines: Vec<String> = all.iter().map(line).collect();
        lines.join("\n")
    }

    /// Take the one that [`list`](Self::list) calls `id`.
    pub(super) fn take(&mut self, id: &str) -> Result<Left, String> {
        let mut others = self.others();
        for left in [&mut self.left, &mut others] {
            if let Some(at) = left.iter().position(|left| left.place.files.name == id) {
                return Ok(left.remove(at));
            }
        }
        Err(format!(
            "recovery: no such work {id:?}; list_recovery names what there is"
        ))
    }

    /// Whether the recovery files are being read, or that of the session written.
    #[cfg(test)]
    pub(super) fn under_way(&self) -> bool {
        self.looking.is_some() || self.writing.is_some()
    }

    fn write(
        &mut self,
        saved: Saved,
        mut notes: Notes,
        project: Option<(Known, u64)>,
        then: impl FnOnce() + Send + 'static,
    ) -> io::Result<()> {
        let Some(folder) = &self.folder else {
            return Ok(());
        };
        let own = match self.own.take() {
            Some(own) => own,
            None => Place::new(folder)?,
        };
        let files = self.own.insert(own).files.clone();
        let Saved { root, left_out } = saved;
        let whole = left_out.is_empty();
        let has = self.has;
        let project = project.filter(|_| whole);
        let names = left_out.iter().map(|(name, _)| name.replace('_', " "));
        notes.without = names.collect();
        let (tx, written) = channel();
        #[cfg(test)]
        let held = super::project_file::HELD.take();
        std::thread::spawn(move || {
            #[cfg(test)]
            super::project_file::wait(held);
            let _ = tx.send(files.write(root, &notes, has, project));
            then();
        });
        self.writing = Some(Writing {
            written,
            whole,
            saved: None,
        });
        Ok(())
    }
}

/// Where the program keeps its preferences too.
fn own_folder() -> Option<PathBuf> {
    #[cfg(test)]
    return FOLDER.with_borrow(Clone::clone);
    #[cfg(not(test))]
    eframe::storage_dir("XAFSView").map(|dir| dir.join("recovery"))
}

pub(super) fn now() -> Instant {
    #[cfg(test)]
    return Instant::now() + LATER.get();
    #[cfg(not(test))]
    Instant::now()
}

fn viewports(ctx: &egui::Context) -> Vec<egui::ViewportId> {
    ctx.input(|i| i.raw.viewports.keys().copied().collect())
}

impl XafsViewApp {
    /// Take note of what the user does, in any window. Once per frame, after all
    /// of them.
    pub(super) fn note_input(&mut self, ctx: &egui::Context) {
        let recovery = &mut self.recovery;
        for id in viewports(ctx) {
            ctx.input_for(id, |i| {
                for event in &i.raw.events {
                    recovery.input = now();
                    let does_nothing = matches!(
                        event,
                        egui::Event::PointerMoved(_)
                            | egui::Event::MouseMoved(_)
                            | egui::Event::PointerGone
                            | egui::Event::WindowFocused(_)
                            | egui::Event::ModifiersChanged(_)
                    );
                    if !does_nothing {
                        recovery.touch();
                    }
                }
            });
        }
        if let Some(wait) = self.recovery_due(ctx) {
            ctx.request_repaint_after(wait);
        }
    }

    /// How long the recovery file is not to be written yet, if it is at all.
    fn recovery_due(&self, ctx: &egui::Context) -> Option<Duration> {
        let kept = self.keeps_work() && !self.project_file.closing();
        kept.then(|| self.recovery.wait(ctx)).flatten()
    }

    /// Write the recovery file where it is time to, and take note of what was
    /// written and found. Once per frame, also of a window that is hidden.
    pub(super) fn keep_recovery(&mut self, ctx: &egui::Context) {
        if let Some(looking) = &self.recovery.looking {
            match looking.try_recv() {
                Err(TryRecvError::Empty) => {}
                found => {
                    self.recovery.looking = None;
                    self.recovery.offer(found.into_iter().flatten());
                }
            }
        }
        if let Some(writing) = &self.recovery.writing {
            match writing.written.try_recv() {
                Err(TryRecvError::Empty) => {}
                written => self.end_recovery(written.ok()),
            }
        }
        let feff = self.feff_tab.running();
        if std::mem::replace(&mut self.recovery.feff, feff) && !feff {
            self.recovery.touch();
        }
        match self.recovery_due(ctx) {
            None => return,
            Some(Duration::ZERO) => {}
            Some(wait) => return ctx.request_repaint_after(wait),
        }
        self.recovery.touched = None;
        if !self.work().is_empty() {
            let ctx = ctx.clone();
            self.write_recovery(move || ctx.request_repaint());
        }
    }

    /// Leave to the next start what is in no file, where the program ends without
    /// its window having been closed.
    pub(super) fn leave_behind(&mut self) {
        if self.project_file.closing() {
            return;
        }
        if self.lost(false).work.is_empty() {
            return self.recovery.leave();
        }
        self.recovery.told = false;
        self.finish_recovery();
        self.write_recovery(|| ());
        self.finish_recovery();
        if self.recovery.told {
            eprintln!("{}", self.status.line());
        }
    }

    fn finish_recovery(&mut self) {
        if let Some(writing) = &self.recovery.writing {
            let written = writing.written.recv().ok();
            self.end_recovery(written);
        }
    }

    /// Begin to write the recovery file, `then` to come at its end.
    fn write_recovery(&mut self, then: impl FnOnce() + Send + 'static) {
        let notes = Notes {
            project: self.project_file.known().map(Known::absolute),
            kept: self.project_file.known().map(Known::kept),
            groups: self.session.groups.len() as i64,
            without: Vec::new(),
        };
        let begun = Instant::now();
        let gathered = self.put_project();
        self.recovery.took = begun.elapsed();
        self.recovery.gathered = now();
        let known = self.project_file.known().cloned();
        let project = known.zip(self.project_file.clean());
        let begun = match gathered {
            Ok(saved) => {
                (self.recovery.write(saved, notes, project, then)).map_err(|e| e.to_string())
            }
            Err(e) => Err(e.to_string()),
        };
        if let Err(e) = begun {
            self.not_kept(&e);
        }
    }

    /// Take note of the recovery file `written`, whose writer died where there is
    /// nothing.
    fn end_recovery(&mut self, written: Option<Result<Kept, String>>) {
        let writing = self.recovery.writing.take();
        let whole = writing.as_ref().is_some_and(|writing| writing.whole);
        let saved = writing.and_then(|writing| writing.saved);
        let died = || Err("the writing stopped unexpectedly".to_owned());
        match written.unwrap_or_else(died) {
            Ok(Kept::InProject(digest)) if self.project_file.clean() == Some(digest) => {
                self.recovery.leave();
            }
            Ok(Kept::Here(digest)) if whole && saved == Some(digest) => self.recovery.leave(),
            Ok(Kept::InProject(_)) => {}
            Ok(Kept::Here(has)) => {
                self.recovery.has = Some(has);
                self.recovery.told = false;
            }
            Err(e) => {
                let own = self.recovery.own.as_ref();
                if own.is_some_and(|own| !own.files.lock().exists()) {
                    (self.recovery.own, self.recovery.has) = (None, None);
                }
                self.not_kept(&e);
            }
        }
    }

    /// Say once that there is no recovery file, or an old one. It is tried again
    /// after what is done next.
    fn not_kept(&mut self, why: &str) {
        if !std::mem::replace(&mut self.recovery.told, true) {
            let folder = self.recovery.folder.clone().unwrap_or_default();
            self.status.detail_error(format!(
                "Unsaved work is not kept for a recovery now: {}: {why}.",
                folder.display()
            ));
        }
    }

    /// The window that offers what programs that were stopped left.
    pub(super) fn recovered_window(&mut self, ctx: &egui::Context) {
        if self.recovery.left.is_empty() {
            return;
        }
        let left = &mut self.recovery.left;
        let (mut open, mut later, mut chosen) = (true, false, None);
        let title = "Recovered work";
        crate::window::detached(ctx, "recovered", title, &mut open, [560.0, 240.0], |ui| {
            ui.label("The program ended before this work was saved:");
            for (i, left) in left.iter_mut().enumerate() {
                ui.separator();
                if let Some(choice) = left.ui(ui) {
                    chosen = Some((i, choice));
                }
            }
            ui.separator();
            let button = ui.button("Later");
            later |= (button.on_hover_text("Offer it again at the next start")).clicked();
        });
        match chosen {
            Some((i, choice)) => {
                let left = self.recovery.left.remove(i);
                match choice {
                    Choice::Open => self.open_left(left, ctx),
                    Choice::Delete => {
                        let deleted = delete(left);
                        self.status.info(deleted);
                    }
                }
            }
            None if later || !open => self.recovery.left.clear(),
            None => {}
        }
    }
}

/// Delete the work of `left`, and say so.
pub(super) fn delete(left: Left) -> String {
    left.place.files.clear();
    format!("{}: deleted.", left.name())
}

#[cfg(test)]
thread_local! {
    /// The program's own folder in this test.
    pub(super) static FOLDER: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
    /// How much later it is than on the clock.
    pub(super) static LATER: std::cell::Cell<Duration> =
        const { std::cell::Cell::new(Duration::ZERO) };
    /// As that of a project file, for the project that recovered work came from.
    pub(super) static HELD: std::cell::RefCell<Option<Receiver<()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session that holds the window still for long is gathered seldom.
    #[test]
    fn a_gathering_takes_a_hundredth_of_the_time_at_most() {
        let ctx = egui::Context::default();
        let mut recovery = Recovery::new(Some(PathBuf::new()));
        for (took, apart) in [(0, 120), (1, 120), (2, 200), (10, 1000)] {
            recovery.gathered = now();
            recovery.took = Duration::from_secs(took);
            recovery.touch();
            let wait = recovery.wait(&ctx).unwrap().as_secs_f64();
            assert!(
                (apart as f64 - 5.0..=apart as f64).contains(&wait),
                "{wait}"
            );
        }
    }
}
