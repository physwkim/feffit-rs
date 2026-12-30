//! Saving and opening a project from the File menu.

mod recovery;

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use eframe::App as _;
use egui::{ViewportCommand, ViewportEvent, ViewportId};
use feffit::project::{Group, Member, Stored as _};

use serde_json::json;

use super::super::project::Saved;
use super::super::project_file::{HELD, LOOK_HELD, NOTED};
use super::project_file::without;
use super::*;
use crate::feffit_ui::{InpPath, PathNumber};
use feffit::feffdat::FeffPath;

/// A program with a group loaded, and whoever sits before it.
struct User {
    h: Harness<'static, XafsViewApp>,
    dir: PathBuf,
    /// Whether the program has closed its window.
    closed: bool,
}

impl User {
    fn new(test: &str) -> Self {
        let dir = folder(test, &[("cu.dat", CU_XMU)]);
        let mut h = harness();
        load(&mut h, &[dir.join("cu.dat")]);
        let closed = false;
        Self { h, dir, closed }
    }

    /// What no file holds. Nothing a user does brings it about.
    fn two_paths_of_one_number(&mut self) {
        let feff = include_str!("../../../../feffit/tests/data/feff0001.dat");
        put_files(&self.dir, &[("feff0001.dat", feff)]);
        let path = FeffPath::from_path(self.dir.join("feff0001.dat")).unwrap();
        let number = PathNumber::new(1).unwrap();
        let of_inp = InpPath {
            number,
            ..InpPath::default()
        };
        for label in ["one", "another"] {
            let feffit = &mut self.h.state_mut().feffit;
            feffit.add_inp_path(label.to_owned(), path.clone(), &of_inp);
        }
    }

    /// Add one more group.
    fn add(&mut self) {
        let session = &mut self.h.state_mut().session;
        session.add_group(session.groups[0].clone());
    }

    /// A new program, whose session comes from a file of the folder.
    fn start_again(&mut self, name: &str) {
        self.h = harness();
        self.closed = false;
        self.open(name);
        self.wait();
    }

    fn click(&mut self, entry: &str) {
        for label in ["File", entry] {
            self.h.get_by_label(label).click();
            self.step();
            self.step();
        }
    }

    fn save(&mut self) {
        self.click("Save project");
    }

    fn save_as(&mut self, name: &str) {
        crate::desktop::SAVE_TO.set(Some(self.dir.join(name)));
        self.click("Save project as…");
        assert!(crate::desktop::SAVE_TO.take().is_none());
    }

    /// A file in a folder that is not there, and why it cannot be written.
    fn in_no_folder(&self) -> (PathBuf, String) {
        let folder = self.dir.join("no");
        let path = folder.join("a.h5");
        let why = format!("{}: no folder {}", path.display(), folder.display());
        (path, why)
    }

    fn open(&mut self, name: &str) {
        crate::desktop::PICKED.set(Some(self.dir.join(name)));
        self.click("Open project (.h5)…");
        assert!(crate::desktop::PICKED.take().is_none());
    }

    /// The next write or read of a project waits for word from what is returned,
    /// and dies when that is dropped.
    fn hold() -> Sender<()> {
        let (word, held) = channel();
        HELD.set(Some(held));
        word
    }

    /// Call the tool `project`. Its answer may still be to come.
    fn call(&mut self, args: serde_json::Value) -> Answer {
        let args = serde_json::from_value(args).unwrap();
        let (reply, answer) = tokio::sync::oneshot::channel();
        let ctx = self.h.ctx.clone();
        let app = self.h.state_mut();
        app.handle_mcp_request(crate::mcp::McpRequest::Project { args, reply }, &ctx);
        Answer(answer)
    }

    fn call_save(&mut self, name: &str) -> Answer {
        self.call(json!({"action": "save", "path": self.dir.join(name)}))
    }

    fn call_open(&mut self, name: &str) -> Answer {
        self.call(json!({"action": "open", "path": self.dir.join(name)}))
    }

    fn step(&mut self) {
        self.h.step();
        self.closed |= self.commands().contains(&ViewportCommand::Close);
    }

    fn under_way(&self) -> bool {
        let app = self.h.state();
        app.jobs.busy() || app.project_file.saving().is_some()
    }

    /// Wait for the saves alone.
    fn saves(&mut self) {
        let started = Instant::now();
        while self.h.state().project_file.saving().is_some() {
            assert!(started.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(5));
            self.step();
        }
        self.step();
    }

    fn wait(&mut self) {
        let started = Instant::now();
        while self.under_way() {
            assert!(started.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(5));
            self.step();
        }
        self.step();
    }

    /// The status line once nothing is under way.
    fn told(&mut self) -> String {
        self.wait();
        assert!(self.h.query_by_label_contains("ing a.h5…").is_none());
        self.h.state().status.line().to_owned()
    }

    fn log(&self) -> String {
        self.h.state().status.text(None)
    }

    fn groups(&self) -> usize {
        self.h.state().session.groups.len()
    }

    /// How many groups the file has.
    fn groups_in(&self, name: &str) -> usize {
        let root = feffit::project::open(self.dir.join(name)).unwrap().0;
        root.members.len() - 1
    }

    /// Without those of its scan.
    fn files(&self) -> Vec<String> {
        let files = std::fs::read_dir(&self.dir).unwrap();
        let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.filter(|name| !name.starts_with("cu")).collect();
        names.sort();
        names
    }

    /// Click the window's cross. Returns whether the window stays.
    fn close(&mut self) -> bool {
        let root = ViewportId::ROOT;
        let events = |h: &mut Harness<'static, XafsViewApp>| {
            let viewports = &mut h.input_mut().viewports;
            std::mem::take(&mut viewports.get_mut(&root).unwrap().events)
        };
        events(&mut self.h);
        let viewport = self.h.input_mut().viewports.get_mut(&root).unwrap();
        viewport.events.push(ViewportEvent::Close);
        self.step();
        events(&mut self.h);
        self.commands().contains(&ViewportCommand::CancelClose)
    }

    fn commands(&self) -> &[ViewportCommand] {
        &self.h.output().viewport_output[&ViewportId::ROOT].commands
    }

    fn gone(self) {
        drop(self.h);
        std::fs::remove_dir_all(self.dir).unwrap();
    }
}

struct Answer(tokio::sync::oneshot::Receiver<Result<String, String>>);

impl Answer {
    fn is_there(&self) -> bool {
        !self.0.is_empty()
    }

    fn text(mut self) -> Result<String, String> {
        self.0.try_recv().expect("no answer")
    }
}

#[test]
fn a_project_is_saved_and_opened_from_the_menu() {
    let mut user = User::new("menusave");
    // Whoever cancels a dialog changes nothing.
    let before = user.log();
    for entry in ["Save project", "Save project as…", "Open project (.h5)…"] {
        user.click(entry);
        assert!(!user.under_way(), "{entry}");
    }
    assert_eq!((user.log(), user.files()), (before, vec![]));

    crate::desktop::SAVE_TO.set(Some(user.dir.join("a.h5")));
    user.save();
    assert_eq!(user.told(), "Saved 1 group(s) to a.h5.");
    user.add();
    user.save();
    assert_eq!(user.told(), "Saved 2 group(s) to a.h5.");
    user.save_as("b.h5");
    assert_eq!(user.told(), "Saved 2 group(s) to b.h5.");
    user.add();
    user.save();
    assert_eq!(user.told(), "Saved 3 group(s) to b.h5.");
    assert_eq!([user.groups_in("a.h5"), user.groups_in("b.h5")], [2, 3]);

    user.open("a.h5");
    assert_eq!(user.told(), "a.h5: opened 2 group(s).");
    assert_eq!(user.groups(), 2);
    user.add();
    user.open("a.h5");
    user.answer("Don't save");
    assert_eq!(user.told(), "a.h5: opened 2 group(s).");
    assert_eq!(user.groups(), 2);
    std::fs::remove_file(user.dir.join("a.h5")).unwrap();
    user.save();
    assert_eq!(user.told(), "Saved 2 group(s) to a.h5.");
    assert_eq!([user.groups_in("a.h5"), user.groups_in("b.h5")], [2, 3]);
    assert_eq!(user.files(), ["a.h5", "b.h5"]);
    user.gone();
}

#[test]
fn a_session_with_nothing_in_it_is_saved_and_opened() {
    let mut user = User::new("menunothing");
    user.save_as("one.h5");
    user.wait();
    user.h.state_mut().remove_group(0);
    user.save_as("a.h5");
    assert_eq!(user.told(), "Saved 0 group(s) to a.h5.");
    user.open("one.h5");
    user.wait();
    assert_eq!(user.groups(), 1);
    user.open("a.h5");
    assert_eq!(user.told(), "a.h5: opened 0 group(s).");
    assert_eq!(user.groups(), 0);
    user.gone();
}

#[test]
fn what_the_groups_opened_say_of_themselves_is_told() {
    let mut user = User::new("menunotes");
    let session = &mut user.h.state_mut().session;
    session.change(0, |g| {
        g.reduced_with.as_mut().unwrap().pre.e0 = Some(1.0);
    });
    let note = session.groups[0].notes().join("; ");
    user.save_as("a.h5");
    user.wait();
    user.h.state_mut().status.clear();
    user.open("a.h5");
    let told = user.told();
    assert_eq!(
        told,
        "a.h5: opened 1 group(s), 1 with an E₀ set outside the data or before a shift."
    );
    assert_eq!(user.log(), format!("INFO: cu: {note}\nINFO: {told}"));
    user.gone();
}

/// How the system says that a file is not there.
fn missing() -> String {
    std::io::Error::from_raw_os_error(2).to_string()
}

#[test]
fn a_refused_file_leaves_the_session_as_it_was() {
    let mut user = User::new("menurefused");
    user.save_as("a.h5");
    user.wait();
    let mut later = feffit::project::open(user.dir.join("a.h5")).unwrap().0;
    let Some(Member::Group(project)) = later.members.get_mut("project") else {
        panic!("no parts");
    };
    let member: Member = 1.store().unwrap();
    project.members.insert("later".to_owned(), member);
    let save = |name: &str, root: &Group| {
        feffit::project::save(user.dir.join(name), root, "other", "1", None).unwrap();
    };
    save("later.h5", &later);
    std::fs::create_dir(user.dir.join("folder.h5")).unwrap();
    save(
        "written.h5",
        &feffit::project::open(user.dir.join("a.h5")).unwrap().0,
    );
    let written = std::fs::File::open(user.dir.join("written.h5")).unwrap();
    written.lock().unwrap();
    user.add();
    user.save();
    user.wait();

    for (name, why) in [
        ("gone.h5", &*missing()),
        ("folder.h5", "not a file."),
        ("cu.dat", "not an XAFSView project: "),
        ("later.h5", "/project/later: is not known to this program."),
        ("written.h5", "another program is writing the file."),
    ] {
        user.open(name);
        let told = user.told();
        let refused = format!("{name}: not opened: {why}");
        assert!(told.starts_with(&refused), "{told}");
        assert_eq!((user.groups(), user.h.state().status.error_count()), (2, 1));
        user.h.state_mut().status.clear();
    }
    user.save();
    assert_eq!(user.told(), "Saved 2 group(s) to a.h5.");
    user.gone();
}

#[test]
fn a_save_that_fails_leaves_the_file_and_the_session_with_its_own() {
    let mut user = User::new("menufails");
    user.save_as("a.h5");
    user.wait();
    user.add();
    std::fs::create_dir(user.dir.join("folder.h5")).unwrap();
    let folder = user.dir.join("folder.h5");
    let (inside, no_folder) = user.in_no_folder();
    for (path, why) in [
        (&folder, format!("{}: this is a folder", folder.display())),
        (&inside, no_folder),
    ] {
        user.save_as(path.to_str().unwrap());
        let name = path.file_name().unwrap().display();
        assert_eq!(user.told(), format!("{name}: not saved: {why}."));
    }

    let held = std::fs::File::open(user.dir.join("a.h5")).unwrap();
    held.lock().unwrap();
    user.save();
    let why = "another program is writing the file";
    assert_eq!(user.told(), format!("a.h5: not saved: {why}."));
    drop(held);
    assert_eq!(user.groups_in("a.h5"), 1);
    assert_eq!(user.h.state().status.error_count(), 3);
    user.save();
    assert_eq!(user.told(), "Saved 2 group(s) to a.h5.");
    assert_eq!(user.files(), ["a.h5", "folder.h5"]);
    user.gone();
}

#[test]
#[cfg(unix)]
fn a_file_without_the_right_to_write_it_is_not_replaced() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut user = User::new("menuright");
    user.save_as("a.h5");
    user.wait();
    let path = user.dir.join("a.h5");
    let old = std::fs::read(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
    user.add();
    user.save();
    let told = user.told();
    let refused = "a.h5: not saved: Permission denied";
    assert!(told.starts_with(refused), "{told}");
    assert_eq!(std::fs::read(&path).unwrap(), old);
    user.gone();
}

#[test]
fn what_could_not_be_stored_is_named() {
    let mut user = User::new("menuleft");
    user.two_paths_of_one_number();
    user.h.state_mut().status.clear();

    let told = "Saved 1 group(s) to a.h5 without feffit (see the log)";
    user.save_as("a.h5");
    assert_eq!(user.told(), format!("{told}."));
    let log = user.log();
    let (part, _) = log.split_once('\n').unwrap();
    let why = "/project/feffit/paths/00002/number: is 1, as of a path before it";
    assert_eq!(part, format!("ERROR: a.h5: feffit is not in it: {why}"));

    let answer = user.call_save("a.h5");
    user.wait();
    let item = format!("a.h5: feffit is not in it: {why}");
    assert_eq!(answer.text(), Err(format!("{told}.\n{item}")));

    // Nor does the window close on it unseen.
    let word = User::hold();
    user.save();
    assert!(user.close());
    word.send(()).unwrap();
    assert_eq!(user.told(), format!("{told}; the window stays open."));
    assert!(!user.closed);
    user.gone();
}

/// A save has the session as it was when it was asked for.
#[test]
fn a_save_asked_for_while_one_is_written_comes_after_it() {
    let mut user = User::new("menusecond");
    let word = User::hold();
    user.save_as("a.h5");
    user.h.get_by_label("Saving a.h5…");
    user.add();
    user.save();
    let line = "a.h5: will be saved as it is now, once the save under way is done.";
    assert_eq!(user.h.state().status.line(), line);
    user.save_as("b.h5");
    // The first save to it that waits gives way to this.
    user.add();
    user.save_as("a.h5");
    user.h.state_mut().remove_group(0);
    user.h.state_mut().status.clear();
    assert_eq!(user.files(), Vec::<String>::new());

    word.send(()).unwrap();
    assert_eq!(user.told(), "Saved 3 group(s) to a.h5.");
    let saved = [(1, "a.h5"), (2, "b.h5"), (3, "a.h5")];
    let saved = saved.map(|(n, name)| format!("INFO: Saved {n} group(s) to {name}."));
    assert_eq!(user.log(), saved.join("\n"));
    assert_eq!([user.groups_in("a.h5"), user.groups_in("b.h5")], [3, 2]);
    user.gone();
}

/// The next sample does not go over the project of the one before.
#[test]
fn a_session_whose_last_group_is_removed_has_no_file() {
    let ends: [fn(&mut XafsViewApp); 2] = [|app| app.clear_groups(), |app| app.remove_group(0)];
    for (n, end) in ends.into_iter().enumerate() {
        for under_way in [false, true] {
            let mut user = User::new(&format!("menuanew{n}{under_way}"));
            let word = under_way.then(User::hold);
            user.save_as("a.h5");
            if !under_way {
                user.wait();
            }
            let app = user.h.state_mut();
            let next = app.session.groups[0].clone();
            end(app);
            app.session.add_group(next);
            user.add();
            if let Some(word) = word {
                word.send(()).unwrap();
                assert_eq!(user.told(), "Saved 1 group(s) to a.h5.");
            }
            let refused = user.call(json!({"action": "save"})).text().unwrap_err();
            assert!(refused.ends_with("the session has none yet"), "{refused}");
            crate::desktop::SAVE_TO.set(Some(user.dir.join("b.h5")));
            user.save();
            assert_eq!(user.told(), "Saved 2 group(s) to b.h5.");
            assert_eq!([user.groups_in("a.h5"), user.groups_in("b.h5")], [1, 2]);
            user.add();
            user.save();
            assert_eq!(user.told(), "Saved 3 group(s) to b.h5.");
            user.gone();
        }
    }
}

#[test]
fn a_writer_that_dies_has_not_saved() {
    let mut user = User::new("menudies");
    drop(User::hold());
    user.save_as("a.h5");
    let died = "not saved: the writing stopped unexpectedly";
    assert_eq!(user.told(), format!("a.h5: {died}."));
    // The session has no file yet.
    user.save();
    assert!(!user.under_way());
    assert_eq!(user.files(), Vec::<String>::new());

    // The save that waited is written all the same.
    let word = User::hold();
    user.save_as("a.h5");
    user.save_as("b.h5");
    user.h.state_mut().status.clear();
    drop(word);
    assert_eq!(user.told(), "Saved 1 group(s) to b.h5.");
    assert_eq!(
        user.log(),
        format!("ERROR: a.h5: {died}.\nINFO: Saved 1 group(s) to b.h5.")
    );
    assert_eq!(user.files(), ["b.h5"]);

    user.add();
    user.save();
    user.wait();
    drop(User::hold());
    user.open("b.h5");
    assert_eq!(
        user.told(),
        "b.h5: not opened: the reading stopped unexpectedly."
    );
    assert_eq!(user.groups(), 2);
    user.save();
    assert_eq!(user.told(), "Saved 2 group(s) to b.h5.");
    user.gone();
}

#[test]
fn the_window_closes_once_every_save_is_written() {
    let mut user = User::new("menuclose");
    let word = User::hold();
    user.save_as("a.h5");
    user.save_as("b.h5");
    assert!(user.close());
    let line = "The window closes once b.h5 is saved.";
    assert_eq!(user.h.state().status.line(), line);
    // Asked once more, it is not told once more.
    assert!(user.close());
    assert_eq!(user.log().matches(line).count(), 1);
    assert!(!user.closed);

    word.send(()).unwrap();
    user.wait();
    assert_eq!(user.files(), ["a.h5", "b.h5"]);
    assert!(user.closed && !user.close());

    user.start_again("b.h5");
    let word = User::hold();
    user.save();
    assert!(user.close());
    drop(word);
    let died = "b.h5: not saved: the writing stopped unexpectedly";
    assert_eq!(user.told(), format!("{died}; the window stays open."));
    assert!(!user.closed);

    // The system may end the program without a word to the window.
    user.add();
    let word = User::hold();
    user.save();
    user.save_as("a.h5");
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        word.send(()).unwrap();
    });
    user.h.state_mut().on_exit();
    assert_eq!([user.groups_in("a.h5"), user.groups_in("b.h5")], [2, 2]);
    user.gone();
}

/// A job that ends at the word of what is returned, with a third group.
fn batch(user: &mut User) -> Sender<()> {
    let (word, held) = channel::<()>();
    let started = user.h.state_mut().jobs.start("Batch", 1, move |_| {
        held.recv().unwrap();
        Box::new(|app: &mut XafsViewApp| {
            let group = app.session.groups[0].clone();
            app.session.add_group(group);
        })
    });
    assert!(started);
    word
}

/// A job that has ended, its results not yet in the session.
fn ended_batch(user: &mut User) {
    thread_local! {
        static ALIVE: std::cell::RefCell<Option<Sender<()>>> =
            const { std::cell::RefCell::new(None) };
    }
    let (alive, ended) = channel::<()>();
    let started = user.h.state_mut().jobs.start("Batch", 1, move |_| {
        ALIVE.set(Some(alive));
        Box::new(|app: &mut XafsViewApp| {
            let group = app.session.groups[0].clone();
            app.session.add_group(group);
        })
    });
    assert!(started);
    // Its thread ends once it has handed them over.
    assert!(ended.recv().is_err());
}

#[test]
fn a_batch_goes_on_while_the_session_is_saved_and_none_is_opened() {
    let mut user = User::new("menubatch");
    user.save_as("a.h5");
    user.wait();
    user.add();
    let batch = batch(&mut user);
    let word = User::hold();
    user.save();
    user.h.get_by_label("Saving a.h5…");
    user.h.get_by_label("Batch: 0/1");
    user.open("a.h5");
    let refused = "a.h5: not opened: A background job is already running — wait for it to finish.";
    assert_eq!(user.h.state().status.line(), refused);
    word.send(()).unwrap();
    while user.h.state().project_file.saving().is_some() {
        user.step();
    }
    assert!(user.h.state().jobs.busy());
    assert_eq!(user.groups_in("a.h5"), 2);
    user.open("a.h5");
    assert_eq!(user.h.state().status.line(), refused);
    batch.send(()).unwrap();
    user.wait();
    assert_eq!(user.groups(), 3);
    user.gone();
}

#[test]
fn a_project_is_opened_once_the_session_is_saved() {
    let mut user = User::new("menuopenlater");
    user.save_as("a.h5");
    user.wait();
    user.add();
    let waits = "a.h5: will be opened once b.h5 is saved.";

    // Asked for before the file is written, and before the other is read.
    let word = User::hold();
    user.save_as("b.h5");
    user.open("a.h5");
    assert_eq!(user.h.state().status.line(), waits);
    assert_eq!(user.groups(), 2);
    word.send(()).unwrap();
    assert_eq!(user.told(), "a.h5: opened 1 group(s).");
    assert_eq!((user.groups(), user.groups_in("b.h5")), (1, 2));

    user.add();
    user.add();
    let _never_read = User::hold();
    user.open("a.h5");
    user.answer("Don't save");
    user.h.get_by_label("Opening a.h5…");
    let word = User::hold();
    user.save_as("b.h5");
    assert_eq!(user.h.state().status.line(), waits);
    word.send(()).unwrap();
    assert_eq!(user.told(), "a.h5: opened 1 group(s).");
    assert_eq!((user.groups(), user.groups_in("b.h5")), (1, 3));

    // It would take the place of what is in no file.
    let word = User::hold();
    user.save_as("b.h5");
    user.open("a.h5");
    user.add();
    drop(word);
    let died = "b.h5: not saved: the writing stopped unexpectedly";
    assert_eq!(user.told(), format!("{died}; a.h5 is not opened."));
    assert_eq!(user.groups(), 2);
    user.gone();
}

#[test]
fn of_two_projects_the_one_asked_for_last_is_opened() {
    let mut user = User::new("menuopentwo");
    user.save_as("a.h5");
    user.wait();
    user.add();
    user.save_as("b.h5");
    user.wait();
    let instead = "a.h5: not opened; b.h5 is opened instead.";

    let _never_read = User::hold();
    user.open("a.h5");
    let word = User::hold();
    user.open("b.h5");
    assert_eq!(user.h.state().status.line(), instead);
    word.send(()).unwrap();
    assert_eq!(user.told(), "b.h5: opened 2 group(s).");

    let word = User::hold();
    user.save();
    for name in ["a.h5", "a.h5", "b.h5"] {
        user.open(name);
    }
    assert_eq!(user.log().matches("not opened").count(), 1);
    assert!(user.log().contains(instead));
    word.send(()).unwrap();
    assert_eq!(user.told(), "b.h5: opened 2 group(s).");
    user.gone();
}

/// Of a session that is gone, the log alone can name what a run left.
#[test]
fn a_feff_run_under_way_when_a_project_is_opened_is_told_of_in_the_log() {
    use crate::outputs::run_into;
    let mut user = User::new("menufeff");
    user.save_as("a.h5");
    user.wait();
    let runs = [0, 1].map(|_| {
        let run = user.h.state_mut().feff_tab.run_by_hand();
        user.open("a.h5");
        user.wait();
        run
    });
    let app = user.h.state_mut();
    assert_eq!(app.feff_tab.mcp_poll(), Some(Err("No run yet.".to_owned())));
    app.status.clear();

    let (mut folders, mut told) = (Vec::new(), Vec::new());
    for (n, run) in runs.iter().enumerate().rev() {
        let ran = run_into(&user.dir, "feff", |dir| {
            folders.push(dir.to_owned());
            put_files(dir, &[("log.dat", "unknown card")]);
            Err(format!("unknown card {n}"))
        });
        run.send(ran.map(|(_, ran)| ran)).unwrap();
        user.step();
        user.step();
        let folder = folders.last().unwrap().display();
        told.push(format!(
            "ERROR: FEFF, under way when a project was opened: Run failed: unknown card {n} \
             (its files are in {folder})"
        ));
        assert_eq!(user.log(), told.join("\n"));
    }
    for folder in folders {
        assert!(folder.join("log.dat").exists());
        std::fs::remove_dir_all(folder).unwrap();
    }

    let run = user.h.state_mut().feff_tab.run_by_hand();
    user.open("a.h5");
    user.wait();
    user.h.state_mut().status.clear();
    drop(run);
    user.step();
    user.step();
    let died = "ERROR: FEFF, under way when a project was opened: \
                Run failed: FEFF stopped unexpectedly";
    assert_eq!(user.log(), died);
    user.gone();
}

#[test]
fn the_tool_project_answers_once_the_file_is_written_or_read() {
    let mut user = User::new("toolproject");
    let word = User::hold();
    let answer = user.call_save("a.h5");
    user.step();
    assert!(!answer.is_there());
    assert_eq!(user.files(), Vec::<String>::new());
    word.send(()).unwrap();
    user.wait();
    assert_eq!(answer.text().unwrap(), "Saved 1 group(s) to a.h5.");
    assert_eq!(user.groups_in("a.h5"), 1);

    // The file is the session's, for the menu as for the tool.
    user.add();
    user.h.state_mut().show_all_groups = false;
    let answer = user.call(json!({"action": "save"}));
    user.wait();
    assert_eq!(answer.text().unwrap(), "Saved 2 group(s) to a.h5.");
    user.add();
    user.save();
    assert_eq!(user.told(), "Saved 3 group(s) to a.h5.");

    user.add();
    let word = User::hold();
    let answer = user.call_open_dropping("a.h5");
    user.step();
    assert!(!answer.is_there());
    assert_eq!(user.groups(), 4);
    word.send(()).unwrap();
    user.wait();
    assert_eq!(answer.text().unwrap(), "a.h5: opened 3 group(s).");
    assert_eq!(user.groups(), 3);

    // What else is not on the screen as it was is told of any call.
    user.h.state_mut().show_all_groups = true;
    let answer = user.call_open("a.h5");
    user.wait();
    let told = answer.text().unwrap();
    let switched = "a.h5: opened 3 group(s).\nswitched: show all groups = false";
    assert!(told.starts_with(switched), "{told}");
    user.gone();
}

#[test]
fn the_tool_project_says_why_nothing_was_written_or_read() {
    let mut user = User::new("toolrefused");
    let before = user.log();
    for (args, why) in [
        (
            json!({"action": "save"}),
            "path: the file to save to is needed, for the session has none yet",
        ),
        (
            json!({"action": "open"}),
            "path: the file to open is needed",
        ),
        (
            json!({"action": "close", "path": user.dir.join("a.h5")}),
            "unknown action \"close\"; one of open, add, save, list_recovery, delete_recovery",
        ),
    ] {
        assert_eq!(user.call(args).text().unwrap_err(), why);
        assert!(!user.under_way());
    }
    assert_eq!((user.log(), user.files()), (before, vec![]));

    let (inside, no_folder) = user.in_no_folder();
    for (path, opens, why) in [
        (inside, false, &*no_folder),
        ("gone.h5".into(), true, &missing()),
        ("cu.dat".into(), true, "not an XAFSView project: "),
    ] {
        let name = path.to_str().unwrap();
        let answer = match opens {
            true => user.call_open_dropping(name),
            false => user.call_save(name),
        };
        user.wait();
        let told = answer.text().unwrap_err();
        let name = path.file_name().unwrap().display();
        let not_done = if opens { "not opened" } else { "not saved" };
        assert!(
            told.starts_with(&format!("{name}: {not_done}: {why}")),
            "{told}"
        );
        assert_eq!(user.h.state().status.line(), told);
    }

    drop(User::hold());
    let answer = user.call_save("a.h5");
    user.wait();
    let died = "stopped unexpectedly.";
    let writing = format!("a.h5: not saved: the writing {died}");
    assert_eq!(answer.text(), Err(writing));
    user.save_as("a.h5");
    user.wait();
    drop(User::hold());
    let answer = user.call_open("a.h5");
    user.wait();
    let reading = format!("a.h5: not opened: the reading {died}");
    assert_eq!(answer.text(), Err(reading));

    let batch = batch(&mut user);
    let refused = user.call_open("a.h5").text().unwrap_err();
    assert_eq!(refused, format!("a.h5: not opened: {JOB_BUSY}"));
    batch.send(()).unwrap();
    user.wait();
    user.gone();
}

/// Whoever asked for what then gave way to something else is told so.
#[test]
fn every_call_of_the_tool_project_is_answered() {
    let mut user = User::new("toolanswers");
    user.h.state_mut().show_all_groups = false;
    for name in ["a.h5", "b.h5"] {
        user.save_as(name);
        user.wait();
    }
    let word = User::hold();
    let first = user.call_save("c.h5");
    let second = user.call_save("a.h5");
    user.add();
    let third = user.call_save("a.h5");
    let instead = user.call_open("b.h5");
    let opened = [user.call_open("a.h5"), user.call_open("a.h5")];
    let dropped = "b.h5: not opened; a.h5 is opened instead.";
    assert_eq!(instead.text(), Err(dropped.to_owned()));
    let waits = "a.h5: will be opened once a.h5 is saved.";
    assert_eq!(user.h.state().status.line(), waits);
    word.send(()).unwrap();
    user.wait();
    assert_eq!(first.text().unwrap(), "Saved 1 group(s) to c.h5.");
    for answer in [second, third] {
        assert_eq!(answer.text().unwrap(), "Saved 2 group(s) to a.h5.");
    }
    for answer in opened {
        assert_eq!(answer.text().unwrap(), "a.h5: opened 2 group(s).");
    }

    let word = User::hold();
    let saved = user.call_save("a.h5");
    let opened = user.call_open("b.h5");
    drop(word);
    user.wait();
    let died = "a.h5: not saved: the writing stopped unexpectedly; b.h5 is not opened.";
    for answer in [saved, opened] {
        assert_eq!(answer.text(), Err(died.to_owned()));
    }

    let word = User::hold();
    let saved = user.call_save("a.h5");
    let opened = user.call_open("b.h5");
    assert!(user.close());
    let closes = "b.h5: not opened; the window closes.";
    assert_eq!(opened.text(), Err(closes.to_owned()));
    let opened = user.call_open("b.h5");
    let stays = "The window stays open; b.h5 is opened instead.";
    assert!(user.log().contains(stays));
    word.send(()).unwrap();
    user.wait();
    assert_eq!(saved.text().unwrap(), "Saved 2 group(s) to a.h5.");
    assert_eq!(opened.text().unwrap(), "b.h5: opened 1 group(s).");
    assert!(!user.closed);
    user.gone();
}

#[test]
fn the_groups_of_a_project_are_added_to_those_there_are() {
    let mut user = User::new("askadd");
    user.save_as("a.h5");
    user.wait();
    user.add();
    let add = |user: &mut User, name: &str| {
        crate::desktop::PICKED.set(Some(user.dir.join(name)));
        user.click("Add groups from project…");
        assert!(crate::desktop::PICKED.take().is_none());
    };
    let call_add = |user: &mut User, name: &str| {
        let path = user.dir.join(name);
        user.call(json!({"action": "add", "path": path}))
    };
    add(&mut user, "a.h5");
    assert_eq!(user.told(), "a.h5: added 1 group(s).");
    assert_eq!(user.groups(), 3);
    let added = call_add(&mut user, "a.h5");
    assert_eq!(user.told(), "a.h5: added 1 group(s).");
    assert_eq!(added.text().unwrap(), user.line());
    assert_eq!(user.groups(), 4);
    let refused = call_add(&mut user, "cu.dat");
    user.wait();
    assert_eq!(refused.text(), Err(user.line().to_owned()));
    assert!(user.line().starts_with("cu.dat: not opened: "));
    add(&mut user, "cu.dat");
    let told = user.told();
    let refused = "cu.dat: not opened: not an XAFSView project: ";
    assert!(told.starts_with(refused), "{told}");
    let batch = batch(&mut user);
    add(&mut user, "a.h5");
    assert_eq!(
        user.h.state().status.line(),
        format!("a.h5: not opened: {JOB_BUSY}")
    );
    let refused = call_add(&mut user, "a.h5");
    assert_eq!(refused.text(), Err(user.line().to_owned()));
    batch.send(()).unwrap();
    user.wait();
    // The file of the session is the one it had.
    user.save();
    assert_eq!(user.told(), "Saved 5 group(s) to a.h5.");
    user.gone();
}

const ASKED: &str = "Save the session first?";
const RUNNING: &str = "Still running, its result will be lost: Batch.";

impl User {
    /// The question's window, without its buttons.
    fn question(&mut self) -> Vec<String> {
        // It is seen, and where it stays, from its third frame on.
        self.step();
        self.step();
        let headings = [ASKED, "Close now?", "Open now?"];
        let mut asked = headings.iter().filter_map(|h| self.h.query_by_label(h));
        let Some(heading) = asked.next() else {
            return Vec::new();
        };
        let of_window = heading.parent().unwrap();
        let labels = of_window.children_recursive();
        labels
            .filter(|node| node.accesskit_node().role() == egui::accesskit::Role::Label)
            .filter_map(|node| node.accesskit_node().value())
            .collect()
    }

    fn answer(&mut self, button: &str) {
        assert!(!self.question().is_empty(), "nothing is asked");
        (self.h.get_all_by_label(button).last().unwrap()).click();
        self.step();
        self.step();
    }

    /// A file of the session that is not the session's.
    fn copy(&self, name: &str) {
        let Saved { root, .. } = self.h.state().put_project().unwrap();
        feffit::project::save(self.dir.join(name), &root, "other", "1", None).unwrap();
    }

    fn line(&self) -> &str {
        self.h.state().status.line()
    }

    fn call_open_dropping(&mut self, name: &str) -> Answer {
        let path = self.dir.join(name);
        self.call(json!({"action": "open", "path": path, "drop_unsaved": true}))
    }
}

#[test]
fn work_in_no_file_is_asked_about_before_a_project_takes_its_place() {
    let mut user = User::new("askopen");
    user.copy("one.h5");
    user.open("one.h5");
    let question = [
        ASKED,
        "one.h5 takes its place.",
        "The session is in no project file. It holds:",
        "1 group",
    ];
    assert_eq!(user.question(), question);
    assert!(!user.under_way());

    user.answer("Cancel");
    assert_eq!(user.question(), Vec::<String>::new());
    assert_eq!(user.line(), "one.h5: not opened; it was cancelled.");
    assert!(!user.under_way());

    // Whoever names no file has not answered.
    user.add();
    user.open("one.h5");
    user.answer("Save");
    assert_eq!(user.question()[3], "2 groups");
    crate::desktop::SAVE_TO.set(Some(user.dir.join("two.h5")));
    user.answer("Save");
    assert_eq!(user.told(), "one.h5: opened 1 group(s).");
    assert_eq!((user.groups(), user.groups_in("two.h5")), (1, 2));

    user.add();
    user.add();
    user.open("two.h5");
    let changed = "The session is not as it was saved to one.h5. It holds:";
    assert_eq!(user.question()[2..], [changed, "3 groups"]);
    user.answer("Don't save");
    assert_eq!(user.told(), "two.h5: opened 2 group(s).");
    assert_eq!((user.groups(), user.groups_in("one.h5")), (2, 1));

    user.add();
    user.open("one.h5");
    user.answer("Save");
    assert_eq!(user.told(), "one.h5: opened 1 group(s).");
    assert_eq!((user.groups(), user.groups_in("two.h5")), (1, 3));
    user.gone();
}

#[test]
fn nothing_is_asked_where_nothing_would_be_lost() {
    let mut user = User::new("asknothing");
    user.copy("other.h5");
    // Settings are no work.
    user.h.state_mut().remove_group(0);
    user.h.state_mut().show_all_groups = true;
    for _ in 0..2 {
        user.open("other.h5");
        assert_eq!(user.told(), "other.h5: opened 1 group(s).");
    }
    user.add();
    user.save_as("own.h5");
    user.wait();
    user.open("other.h5");
    assert_eq!(user.told(), "other.h5: opened 1 group(s).");
    assert!(!user.close());

    user.start_again("own.h5");
    user.add();
    user.save();
    user.wait();
    assert!(!user.close());

    user.h = harness();
    user.h.state_mut().show_all_groups = true;
    assert!(!user.close());
    user.gone();
}

#[test]
fn a_file_without_a_part_is_asked_about_only_once_something_is_done() {
    let mut user = User::new("askpart");
    let Saved { root, .. } = user.h.state().put_project().unwrap();
    let Some(Member::Group(all)) = root.members.get("project") else {
        panic!("no parts");
    };
    let mut opened = "";
    for part in all.members.keys().filter(|part| *part != "selection") {
        let without = without(root.clone(), &[part]);
        let (name, path) = match opened {
            "a.h5" => ("b.h5", user.dir.join("b.h5")),
            _ => ("a.h5", user.dir.join("a.h5")),
        };
        let _ = std::fs::remove_file(&path);
        feffit::project::save(&path, &without, "other", "1", None).unwrap();
        match opened {
            "" => _ = user.call_open_dropping(name),
            "a.h5" => _ = user.call_open(name),
            _ => user.open(name),
        }
        assert_eq!(user.told(), format!("{name}: opened 1 group(s)."), "{part}");
        let named = part.replace('_', " ");
        let named = format!("The project was saved without {named}, which could not be stored.");
        assert!(user.log().contains(&named), "{named}\n{}", user.log());
        opened = name;
    }
    assert!(!user.close());

    user.start_again("a.h5");
    user.add();
    assert!(user.close());
    let changed = "The session is not as it was saved to a.h5. It holds:";
    assert_eq!(user.question()[2..], [changed, "2 groups"]);
    user.answer("Cancel");
    user.h.state_mut().remove_group(1);
    assert!(!user.close());
    user.gone();
}

#[test]
fn work_in_no_file_is_asked_about_before_the_window_closes() {
    let mut user = User::new("askclose");
    assert!(user.close());
    assert_eq!(user.question()[1], "The window closes.");
    // The cross brings no answer.
    assert!(user.close());
    user.answer("Cancel");
    assert!(user.question().is_empty() && !user.closed);
    assert!(user.close());
    user.h.key_press(egui::Key::Escape);
    user.step();
    assert!(user.question().is_empty() && !user.closed);

    assert!(user.close());
    crate::desktop::SAVE_TO.set(Some(user.dir.join("folder/a.h5")));
    user.answer("Save");
    let told = user.told();
    assert!(
        told.ends_with(&format!(
            "no folder {}; the window stays open.",
            user.dir.join("folder").display()
        )),
        "{told}"
    );
    assert!(user.question().is_empty() && !user.closed);

    assert!(user.close());
    crate::desktop::SAVE_TO.set(Some(user.dir.join("a.h5")));
    let word = User::hold();
    user.answer("Save");
    assert!(user.question().is_empty() && !user.closed);
    // What is done while it is written is in no file either.
    user.add();
    word.send(()).unwrap();
    user.wait();
    assert_eq!(user.question()[1], "The window closes.");
    user.answer("Save");
    user.wait();
    assert!(user.closed && !user.close());
    assert_eq!(user.groups_in("a.h5"), 2);
    user.gone();
}

#[test]
fn a_window_closes_without_the_work_let_go_of() {
    let mut user = User::new("askleave");
    user.save_as("a.h5");
    user.wait();
    user.add();
    assert!(user.close());
    let changed = "The session is not as it was saved to a.h5. It holds:";
    assert_eq!(user.question()[2..], [changed, "2 groups"]);
    // More has come since, from a batch or over MCP.
    user.add();
    user.answer("Don't save");
    assert_eq!(user.question()[3], "3 groups");
    assert!(!user.closed);
    user.answer("Don't save");
    assert!(user.closed && !user.close());
    assert_eq!(user.groups_in("a.h5"), 1);
    user.gone();
}

#[test]
fn an_answer_during_a_save_waits_for_what_that_leaves() {
    let mut user = User::new("askduring");
    user.save_as("a.h5");
    user.wait();
    user.add();
    assert!(user.close());
    let word = User::hold();
    let saved = user.call(json!({"action": "save"}));
    std::fs::remove_file(user.dir.join("a.h5")).unwrap();
    user.answer("Don't save");
    assert!(user.question().is_empty() && !user.closed);
    word.send(()).unwrap();
    user.wait();
    assert_eq!(saved.text().unwrap(), "Saved 2 group(s) to a.h5.");
    assert!(user.question().is_empty() && user.closed);
    user.gone();
}

#[test]
fn what_is_done_while_a_project_is_read_is_asked_about() {
    let mut user = User::new("askreading");
    user.save_as("a.h5");
    user.wait();
    let word = User::hold();
    user.open("a.h5");
    user.add();
    word.send(()).unwrap();
    user.wait();
    assert_eq!(user.question()[1], "a.h5 takes its place.");
    // So is what a client does before the answer.
    user.add();
    user.answer("Don't save");
    assert_eq!(user.question()[3], "3 groups");
    // And what becomes of its file, though that is not read once more.
    std::fs::remove_file(user.dir.join("a.h5")).unwrap();
    user.answer("Don't save");
    let gone = "a.h5 is gone. The session holds:";
    assert_eq!(user.question()[2..], [gone, "3 groups"]);
    user.answer("Don't save");
    assert_eq!(user.line(), "a.h5: opened 1 group(s).");
    assert_eq!((user.groups(), user.under_way()), (1, false));

    // But it is where a save may have changed it.
    user.save();
    user.wait();
    let word = User::hold();
    user.open("a.h5");
    user.add();
    word.send(()).unwrap();
    user.wait();
    user.answer("Save");
    assert_eq!(user.told(), "a.h5: opened 2 group(s).");

    // Of a reading that ends with the window, nothing is asked.
    let _never_read = User::hold();
    user.open("a.h5");
    assert!(!user.close());
    assert_eq!(user.line(), "a.h5: not opened; the window closes.");

    user.start_again("a.h5");
    let _never_read = User::hold();
    user.open("a.h5");
    user.add();
    assert!(user.close());
    assert_eq!(user.line(), "a.h5: not opened; the window closes.");
    assert_eq!(user.question()[1], "The window closes.");
    assert!(!user.under_way());
    user.gone();
}

/// The log it was told in is gone with the session.
#[test]
fn what_a_save_says_of_its_file_is_told_after_an_opening_too() {
    let mut user = User::new("asknote");
    user.copy("b.h5");
    user.open("b.h5");
    let note = "the new file could not be given the owner of the one it replaced";
    NOTED.set(Some(note.to_owned()));
    let word = User::hold();
    crate::desktop::SAVE_TO.set(Some(user.dir.join("a.h5")));
    user.answer("Save");
    let reading = User::hold();
    word.send(()).unwrap();
    user.saves();
    let saved = format!("Saved 1 group(s) to a.h5; {note}.");
    assert_eq!(user.line(), saved);
    reading.send(()).unwrap();
    let opened = "b.h5: opened 1 group(s).";
    assert_eq!(user.told(), opened);
    assert_eq!(user.log(), format!("INFO: a.h5: {note}.\nINFO: {opened}"));
    user.open("b.h5");
    user.wait();
    assert_eq!(user.log(), format!("INFO: {opened}"));

    // Of each file, what the last save said.
    for (last, told) in [
        (Some(note), format!("INFO: b.h5: {note}.\nINFO: {opened}")),
        (None, format!("INFO: {opened}")),
    ] {
        for note in [Some(note), last] {
            NOTED.set(note.map(str::to_owned));
            user.save();
            user.saves();
        }
        user.open("b.h5");
        user.wait();
        assert_eq!(user.log(), told);
    }
    user.gone();
}

#[test]
fn an_answer_is_to_what_was_asked_alone() {
    let mut user = User::new("askonce");
    user.copy("a.h5");
    user.copy("b.h5");
    user.add();
    let mut never_read = Vec::new();
    for (name, asked) in [("a.h5", true), ("a.h5", false), ("b.h5", true)] {
        never_read.push(User::hold());
        user.open(name);
        assert_eq!(!user.question().is_empty(), asked, "{name}");
        if asked {
            user.answer("Don't save");
        }
        assert!(user.under_way());
    }
    assert!(user.close());
    assert_eq!(user.question()[1], "The window closes.");
    user.answer("Don't save");
    assert!(user.closed);
    user.gone();
}

/// What a client says may be lost is not what the user says.
#[test]
fn what_a_client_drops_is_asked_about_before_the_user_ends_the_session() {
    let mut user = User::new("askwhose");
    user.save_as("a.h5");
    user.wait();
    user.copy("b.h5");
    // The user reads, a client wants the same file and drops what was done since.
    let _never_read = User::hold();
    user.open("a.h5");
    user.add();
    let word = User::hold();
    let answer = user.call_open_dropping("a.h5");
    word.send(()).unwrap();
    user.wait();
    assert_eq!(user.question()[1], "a.h5 takes its place.");
    assert!(!answer.is_there());
    user.answer("Cancel");
    let cancelled = "a.h5: not opened; it was cancelled.";
    assert_eq!(answer.text(), Err(cancelled.to_owned()));

    for name in ["a.h5", "b.h5"] {
        let _never_read = User::hold();
        let answer = user.call_open_dropping("a.h5");
        assert!(user.under_way());
        user.open(name);
        assert_eq!(user.question()[1], format!("{name} takes its place."));
        user.answer("Cancel");
        assert!(answer.text().is_err());
    }

    let _never_read = User::hold();
    let answer = user.call_open_dropping("a.h5");
    assert!(user.under_way() && user.close());
    assert_eq!(user.question()[1], "The window closes.");
    assert!(answer.text().is_err() && !user.closed);
    assert_eq!(user.groups(), 2);
    user.gone();
}

#[test]
fn a_part_no_file_holds_is_asked_about() {
    let mut user = User::new("askleft");
    user.two_paths_of_one_number();
    user.save_as("a.h5");
    user.wait();
    user.copy("b.h5");
    user.open("b.h5");
    assert_eq!(user.question()[3..], ["1 group", "2 FEFF paths"]);
    user.answer("Save");
    let told = "Saved 1 group(s) to a.h5 without feffit (see the log); b.h5 is not opened.";
    assert_eq!(user.told(), told);
    assert!(user.close());
    user.answer("Don't save");
    assert!(user.closed);
    user.gone();
}

#[test]
fn a_table_of_variables_alone_is_asked_about() {
    use crate::mcp::McpRequest;
    use egui::accesskit::Role;
    let mut user = User::new("askvariables");
    user.h.state_mut().remove_group(0);
    user.h.state_mut().step = Step::Fit;
    user.step();
    let asked = |user: &mut User, held: &[&str]| {
        assert_eq!(user.close(), !held.is_empty());
        assert_eq!(user.question().get(3..).unwrap_or(&[]), held);
        if !held.is_empty() {
            user.answer("Cancel");
        }
    };
    // One taken away, and all as they were.
    user.h.get_all_by_label("Remove").last().unwrap().click();
    user.step();
    user.step();
    asked(&mut user, &["the global variables"]);
    let set = |user: &mut User, name: &str, value: f64| {
        let row = json!({"name": name, "kind": "vary", "value": value});
        let args = json!({"feffit": {"params": [row]}});
        let args = Box::new(serde_json::from_value(args).unwrap());
        output_files::ask(&mut user.h, |reply| McpRequest::SetParams { args, reply }).unwrap();
    };
    set(&mut user, "alpha", 0.0);
    let functions = |user: &mut User, text: &str| {
        let boxes = user.h.get_all_by_role(Role::MultilineTextInput);
        let typed = boxes.last().unwrap();
        typed.focus();
        typed.type_text(text);
        user.step();
        user.step();
    };
    functions(&mut user, "%set x = 1");
    asked(&mut user, &["the user defined functions"]);
    set(&mut user, "alpha", 0.001);
    asked(
        &mut user,
        &["the global variables", "the user defined functions"],
    );

    user.h = harness();
    set(&mut user, "alpha", 0.0);
    asked(&mut user, &[]);
    user.gone();
}

/// It is not in what a session is known again by.
#[test]
fn a_part_no_file_holds_is_let_go_of_as_it_is_at_the_answer() {
    let mut user = User::new("askleftread");
    user.h.state_mut().show_all_groups = false;
    user.two_paths_of_one_number();
    user.save_as("a.h5");
    user.wait();
    user.copy("b.h5");
    let word = User::hold();
    user.open("b.h5");
    user.answer("Don't save");
    user.two_paths_of_one_number();
    word.send(()).unwrap();
    user.wait();
    assert_eq!(user.question()[3..], ["1 group", "4 FEFF paths"]);

    // Nor does a client know what it is to lose.
    user.answer("Cancel");
    let answer = user.call_open_dropping("b.h5").text().unwrap_err();
    let why = "b.h5: not opened: the session has unsaved work: 1 group, 4 FEFF paths. Its user \
               alone can lose it, in the window, for no file can hold all of it: feffit: /project/";
    assert!(answer.starts_with(why), "{answer}");
    assert!(!user.under_way());

    user.open("b.h5");
    user.answer("Don't save");
    user.wait();
    std::fs::remove_file(user.dir.join("b.h5")).unwrap();
    user.answer("Don't save");
    assert_eq!(user.line(), "b.h5: opened 1 group(s).");
    assert!(user.question().is_empty() && !user.under_way());
    user.gone();
}

#[test]
fn the_tool_project_drops_work_in_no_file_only_when_told_to() {
    let mut user = User::new("askmcp");
    user.h.state_mut().show_all_groups = false;
    user.copy("a.h5");
    let refused = "a.h5: not opened: the session has unsaved work: 1 group. \
                   Save it first, or set drop_unsaved to lose it.";
    let answer = user.call_open("a.h5").text();
    assert_eq!(answer, Err(refused.to_owned()));
    assert_eq!(user.line(), refused);
    assert!(user.question().is_empty() && !user.under_way());

    let answer = user.call_open_dropping("a.h5");
    user.wait();
    assert_eq!(answer.text().unwrap(), "a.h5: opened 1 group(s).");
    let answer = user.call_open("a.h5");
    user.wait();
    assert_eq!(answer.text().unwrap(), "a.h5: opened 1 group(s).");

    for (dropping, since) in [(false, ""), (true, ", changed since it was to be dropped")] {
        let word = User::hold();
        let answer = match dropping {
            true => user.call_open_dropping("a.h5"),
            false => user.call_open("a.h5"),
        };
        user.add();
        word.send(()).unwrap();
        user.wait();
        let refused = answer.text().unwrap_err();
        let work = format!(
            "the session has unsaved work{since}: {} groups. ",
            user.groups()
        );
        assert!(refused.contains(&work), "{refused}");
        user.save();
        user.wait();
    }

    // Refused, it leaves what the user opens alone.
    user.add();
    let word = User::hold();
    user.open("a.h5");
    user.answer("Don't save");
    assert!(user.call_open("b.h5").text().is_err());
    word.send(()).unwrap();
    assert_eq!(user.told(), "a.h5: opened 3 group(s).");
    user.gone();
}

#[test]
fn a_question_is_answered_by_the_user_alone() {
    let mut user = User::new("askalone");
    user.h.state_mut().show_all_groups = false;
    user.copy("a.h5");
    user.add();
    let saves = |user: &mut User, heading: &str| {
        assert_eq!(user.question()[0], ASKED);
        let refused = "a.h5: not opened: the user is being asked about unsaved work.";
        let opened = user.call_open_dropping("a.h5");
        assert_eq!(opened.text(), Err(refused.to_owned()));
        let word = User::hold();
        let answer = user.call_save("b.h5");
        assert_eq!(user.question()[0], ASKED);
        word.send(()).unwrap();
        user.wait();
        let count = user.groups();
        let saved = format!("Saved {count} group(s) to b.h5.");
        assert_eq!(answer.text().unwrap(), saved);
        let question = user.question();
        assert_eq!(
            [&question[0], &question[2]],
            [heading, "Saved in b.h5 meanwhile."]
        );
        assert_eq!((question.len(), user.under_way()), (3, false));
    };
    user.open("a.h5");
    saves(&mut user, "Open now?");
    user.answer("Open");
    assert_eq!(user.told(), "a.h5: opened 1 group(s).");

    user.add();
    assert!(user.close());
    saves(&mut user, "Close now?");
    user.answer("Cancel");
    assert!(user.question().is_empty() && !user.closed);

    user.add();
    assert!(user.close());
    saves(&mut user, "Close now?");
    // What came after that save is in no file.
    user.add();
    user.answer("Close");
    assert_eq!(user.question()[3], "4 groups");
    // One that fails is no reason to stop asking.
    drop(User::hold());
    let answer = user.call_save("b.h5");
    user.wait();
    let died = "b.h5: not saved: the writing stopped unexpectedly.";
    assert_eq!(answer.text(), Err(died.to_owned()));
    assert_eq!(user.question()[3], "4 groups");
    let word = User::hold();
    let answer = user.call_save("b.h5");
    // The answer waits for the save.
    user.answer("Don't save");
    assert!(user.question().is_empty() && !user.closed);
    word.send(()).unwrap();
    user.wait();
    assert_eq!(answer.text().unwrap(), "Saved 4 group(s) to b.h5.");
    assert!(user.closed);
    user.gone();
}

/// For each state of a batch, and a session that is in a file and one that is
/// not.
fn with_batches(test: &str, case: impl Fn(&mut User, &str, bool)) {
    for batch_is in ["under way", "ended", "none"] {
        for saved in [true, false] {
            let mut user = User::new(test);
            user.h.state_mut().show_all_groups = false;
            user.copy("b.h5");
            if saved {
                user.save_as("a.h5");
                user.wait();
            }
            let _word = match batch_is {
                "under way" => Some(batch(&mut user)),
                "ended" => {
                    ended_batch(&mut user);
                    None
                }
                _ => None,
            };
            println!("batch {batch_is}, saved {saved}");
            case(&mut user, batch_is, saved);
            user.gone();
        }
    }
}

#[test]
fn a_batch_is_asked_about_before_the_window_closes() {
    let in_file = "The session is not as it was saved to a.h5. It holds:";
    let in_none = "The session is in no project file. It holds:";
    with_batches("askbatchclose", |user, batch_is, saved| {
        let held = if saved { in_file } else { in_none };
        let question = match (batch_is, saved) {
            ("under way", true) => vec!["Close now?", "The window closes.", RUNNING],
            ("under way", false) => {
                vec![ASKED, "The window closes.", held, "1 group", RUNNING]
            }
            ("ended", _) => vec![ASKED, "The window closes.", held, "2 groups"],
            (_, true) => vec![],
            (_, false) => vec![ASKED, "The window closes.", held, "1 group"],
        };
        assert_eq!(user.close(), !question.is_empty());
        if !question.is_empty() {
            assert_eq!(user.question(), question);
            let go_on = if question[0] == ASKED {
                "Don't save"
            } else {
                "Close"
            };
            user.answer(go_on);
        }
        assert!(user.closed && !user.close());
    });
}

#[test]
fn a_batch_is_not_lost_to_a_project_the_user_opens() {
    with_batches("askbatchopen", |user, batch_is, saved| {
        user.open("b.h5");
        let question = user.question();
        match (batch_is, saved) {
            ("under way", _) => {
                assert_eq!(user.line(), format!("b.h5: not opened: {JOB_BUSY}"));
                assert!(question.is_empty());
            }
            ("ended", _) => assert_eq!(question[3], "2 groups"),
            (_, true) => assert_eq!(user.told(), "b.h5: opened 1 group(s)."),
            (_, false) => assert_eq!(question[3], "1 group"),
        }
    });
}

#[test]
fn a_batch_is_not_lost_to_a_project_a_client_opens() {
    with_batches("askbatchcall", |user, batch_is, saved| {
        let answer = user.call_open("b.h5");
        if batch_is == "none" && saved {
            user.wait();
            assert_eq!(answer.text().unwrap(), "b.h5: opened 1 group(s).");
            return;
        }
        let refused = answer.text().unwrap_err();
        let why = match batch_is {
            "under way" => JOB_BUSY,
            "ended" => "the session has unsaved work: 2 groups. ",
            _ => "the session has unsaved work: 1 group. ",
        };
        assert!(refused.contains(why), "{refused}");
        assert!(user.question().is_empty());
    });
}

#[test]
fn a_batch_under_way_is_lost_to_the_answer_alone() {
    let mut user = User::new("askbatch");
    user.save_as("a.h5");
    user.wait();
    let word = batch(&mut user);
    assert!(user.close());
    user.answer("Cancel");
    word.send(()).unwrap();
    user.wait();
    assert_eq!((user.groups(), user.closed), (2, false));

    // The one that ends before the answer has brought what the user has not seen.
    let word = batch(&mut user);
    user.save();
    user.saves();
    assert!(user.close());
    assert_eq!(
        user.question(),
        ["Close now?", "The window closes.", RUNNING]
    );
    word.send(()).unwrap();
    user.wait();
    assert_eq!(user.question(), ["Close now?", "The window closes."]);
    user.answer("Close");
    assert_eq!(user.question()[3], "3 groups");

    // Nor does the save have what comes while it is written.
    for (ends, closes) in [(true, false), (false, true)] {
        let word = batch(&mut user);
        user.close();
        assert_eq!(user.question().last().unwrap(), RUNNING);
        let written = User::hold();
        user.answer("Save");
        if ends {
            word.send(()).unwrap();
            while user.h.state().jobs.busy() {
                user.step();
            }
        }
        written.send(()).unwrap();
        user.saves();
        assert_eq!(user.closed, closes);
        assert_eq!(user.question().is_empty(), closes);
    }
    assert_eq!((user.groups(), user.groups_in("a.h5")), (4, 4));

    // What starts after the answer is not what the user was asked about.
    user.start_again("a.h5");
    user.add();
    user.close();
    let written = User::hold();
    user.answer("Save");
    let _word = batch(&mut user);
    written.send(()).unwrap();
    user.saves();
    assert!(!user.closed);
    let asked = ["Close now?", "The window closes.", RUNNING];
    assert_eq!(user.question(), asked);
    // It was saved before, and not by this.
    drop(User::hold());
    user.call_save("b.h5");
    user.saves();
    assert_eq!(user.question(), asked);
    user.gone();
}

#[test]
fn a_run_of_feff_is_asked_about_before_the_window_closes() {
    let mut user = User::new("askfeff");
    user.save_as("a.h5");
    user.wait();
    let left = user.h.state_mut().feff_tab.run_by_hand();
    assert!(user.close());
    let running = "Still running, its result will be lost: FEFF.";
    assert_eq!(
        user.question(),
        ["Close now?", "The window closes.", running]
    );
    user.answer("Cancel");
    // A project takes the session's place, not the run's.
    user.open("a.h5");
    assert_eq!(user.told(), "a.h5: opened 1 group(s).");
    let run = user.h.state_mut().feff_tab.run_by_hand();
    assert!(user.close());
    let running = "Still running, their results will be lost: FEFF, FEFF of an earlier session.";
    assert_eq!(user.question()[2], running);
    user.answer("Cancel");

    drop(left);
    let ran = crate::atoms_ui::RunSummary::of_no_paths(user.dir.clone());
    run.send(Ok(ran)).unwrap();
    assert!(user.close());
    let changed = "The session is not as it was saved to a.h5. It holds:";
    assert_eq!(user.question()[2..], [changed, "1 group", "the FEFF run"]);
    // One that starts after the answer is not what the user was asked about.
    let written = User::hold();
    user.answer("Save");
    let _run = user.h.state_mut().feff_tab.run_by_hand();
    written.send(()).unwrap();
    user.saves();
    assert!(!user.closed);
    let running = "Still running, its result will be lost: FEFF.";
    assert_eq!(user.question()[2..], [running]);
    user.answer("Close");
    assert!(user.closed);
    user.gone();
}

#[test]
fn nothing_changes_the_session_once_the_window_is_to_close() {
    let mut user = User::new("askclosing");
    let client = crate::mcp::TestClient::new(user.h.ctx.clone());
    user.save_as("a.h5");
    user.wait();
    let word = batch(&mut user);
    let (reply, mut of_batch) = tokio::sync::oneshot::channel();
    let app = user.h.state_mut();
    app.mcp_job_reply = Some(McpCall {
        reply,
        shown: app.shown(),
    });
    assert!(user.close());
    user.answer("Close");
    assert!(user.closed);
    let left = tokio::sync::oneshot::error::TryRecvError::Closed;
    assert_eq!(of_batch.try_recv(), Err(left));

    word.send(()).unwrap();
    let ctx = user.h.ctx.clone();
    for (tool, args) in [
        ("edit_mu", json!({"action": "trim", "lo": 8900, "hi": 9700})),
        (
            "project",
            json!({"action": "open", "path": user.dir.join("a.h5")}),
        ),
        ("screenshot", json!({})),
    ] {
        let told = client.call(tool, &args, |request| {
            if let Some(request) = request {
                user.h.state_mut().handle_mcp_request(request, &ctx);
            }
            user.h.step();
        });
        let told = told.unwrap_err();
        assert!(told.contains("the program is closing"), "{tool}: {told}");
    }
    let app = user.h.state();
    assert_eq!((app.session.groups.len(), app.jobs.busy()), (1, true));
    assert!(user.h.query_by_label("File").is_none());
    assert_eq!(user.line(), "Saved 1 group(s) to a.h5.");
    assert!(!user.close());
    user.gone();
}

/// Of a hidden window, this is all that runs.
#[test]
fn a_batch_that_ends_behind_a_hidden_window_is_in_the_session() {
    let mut user = User::new("askhidden");
    ended_batch(&mut user);
    let ctx = user.h.ctx.clone();
    let mut frame = eframe::Frame::_new_kittest();
    user.h.state_mut().logic(&ctx, &mut frame);
    assert_eq!((user.groups(), user.under_way()), (2, false));
    user.gone();
}

#[test]
fn a_session_kept_in_text_files_is_asked_about_only_where_it_has_a_project() {
    let mut user = User::new("asktext");
    user.copy("a.h5");
    user.h.state_mut().saving = Saving::Text;
    user.add();
    user.open("a.h5");
    assert_eq!(user.told(), "a.h5: opened 1 group(s).");
    user.add();
    let _word = batch(&mut user);
    assert!(user.close());
    let changed = "The session is not as it was saved to a.h5. It holds:";
    assert_eq!(user.question()[2..], [changed, "2 groups", RUNNING]);

    user.h = harness();
    load(&mut user.h, &[user.dir.join("cu.dat")]);
    user.h.state_mut().saving = Saving::Text;
    let _word = batch(&mut user);
    assert!(!user.close());
    user.gone();
}

const CHANGED: &str = "a.h5: not saved: another program has changed the file since it was last \
                       read or saved, and it is not replaced";
const INSTEAD: &str = ". \"Save project as…\" goes to another file, or replaces this one if it is \
                       chosen there.";

/// The file is the session's from an opening and from a save.
#[test]
fn a_project_another_program_changed_is_not_saved_over() {
    let mut user = User::new("askchanged");
    user.save_as("a.h5");
    user.wait();
    let save = |user: &mut User| {
        user.save();
        user.told()
    };
    let (saved, changed) = ("Saved 1 group(s) to a.h5.", format!("{CHANGED}{INSTEAD}"));
    assert_eq!(save(&mut user), saved);
    user.changed_by_another("a.h5");
    assert_eq!(save(&mut user), changed);
    let refused = user.call(json!({"action": "save"}));
    user.wait();
    assert_eq!(refused.text(), Err(changed.clone()));
    assert_eq!(user.groups_in("a.h5"), 3);
    // Neither is it by whoever leaves.
    assert!(user.close());
    let changed_by = "a.h5 was changed by another program. The session holds:";
    assert_eq!(user.question()[2..], [changed_by, "1 group"]);
    user.answer("Save");
    let stays = format!("{CHANGED}; the window stays open{INSTEAD}");
    assert_eq!(user.told(), stays);
    assert!(!user.closed);

    user.save_as("a.h5");
    assert_eq!(user.told(), saved);
    assert_eq!(save(&mut user), saved);

    user.open("a.h5");
    user.wait();
    user.changed_by_another("a.h5");
    assert_eq!(save(&mut user), changed);
    let named = user.call_save("a.h5");
    user.wait();
    assert_eq!(named.text().unwrap(), saved);
    assert_eq!(save(&mut user), saved);

    // One that is gone is made again.
    std::fs::remove_file(user.dir.join("a.h5")).unwrap();
    assert_eq!(save(&mut user), saved);

    put_files(&user.dir, &[("beam.h5", "a scan")]);
    user.save_as("beam.h5");
    let refused = user.told();
    let why = "beam.h5: not saved: a file is there that is not an XAFSView project, and it is \
               not replaced: ";
    assert!(refused.starts_with(why), "{refused}");
    let instead = ". \"Save project as…\" goes to another file.";
    assert!(refused.ends_with(instead), "{refused}");
    assert_eq!(save(&mut user), saved);
    user.gone();
}

/// What becomes of the project file, and what is said of it.
type Becomes = (fn(&mut User), &'static str);

/// The session is as it was saved or opened, and that file has it no more.
#[test]
fn a_session_whose_file_is_not_there_as_it_was_is_asked_about() {
    let mut user = User::new("askgone");
    user.h.state_mut().show_all_groups = false;
    user.copy("b.h5");
    let cases: [Becomes; 4] = [
        (
            |user| put_files(&user.dir, &[("a.h5", "")]),
            "a.h5 was changed by another program",
        ),
        (
            |user| user.changed_by_another("a.h5"),
            "a.h5 was changed by another program",
        ),
        (
            |user| std::fs::remove_file(user.dir.join("a.h5")).unwrap(),
            "a.h5 is gone",
        ),
        (
            |user| {
                std::fs::remove_file(user.dir.join("a.h5")).unwrap();
                std::fs::create_dir(user.dir.join("a.h5")).unwrap();
            },
            "a.h5 cannot be read: not a file",
        ),
    ];
    for (becomes, why) in cases {
        for opened in [false, true] {
            let _ = std::fs::remove_dir(user.dir.join("a.h5"));
            user.save_as("a.h5");
            assert_eq!(user.told(), "Saved 1 group(s) to a.h5.");
            if opened {
                user.open("a.h5");
                assert_eq!(user.told(), "a.h5: opened 1 group(s).");
            }
            becomes(&mut user);
            let question = [format!("{why}. The session holds:"), "1 group".to_owned()];
            assert!(user.close(), "{why}, {opened}");
            assert_eq!(user.question()[2..], question);
            user.answer("Cancel");
            user.open("b.h5");
            assert_eq!(user.question()[2..], question);
            user.answer("Cancel");
            let refused = format!(
                "b.h5: not opened: {why}; the session has unsaved work: 1 group. Save it first, \
                 or set drop_unsaved to lose it."
            );
            assert_eq!(user.call_open("b.h5").text(), Err(refused));
        }
    }
    std::fs::remove_dir(user.dir.join("a.h5")).unwrap();

    // The file is made again where the user says so.
    user.open("b.h5");
    user.answer("Save");
    assert_eq!(user.told(), "b.h5: opened 1 group(s).");
    assert_eq!(user.groups_in("a.h5"), 1);

    // Who let go of what was done since had the file before the eyes.
    user.open("a.h5");
    user.wait();
    let word = User::hold();
    let answer = user.call_open_dropping("b.h5");
    std::fs::remove_file(user.dir.join("a.h5")).unwrap();
    word.send(()).unwrap();
    user.wait();
    let refused = answer.text().unwrap_err();
    let why = "b.h5: not opened: a.h5 is gone; the session has unsaved work: 1 group. ";
    assert!(refused.starts_with(why), "{refused}");
    let answer = user.call_open_dropping("b.h5");
    user.wait();
    assert_eq!(answer.text().unwrap(), "b.h5: opened 1 group(s).");

    std::fs::remove_file(user.dir.join("b.h5")).unwrap();
    assert!(user.close());
    user.answer("Don't save");
    assert!(user.closed);
    user.gone();
}

#[test]
fn a_file_is_there_as_it_was_whoever_touched_it() {
    let mut user = User::new("asktouched");
    user.save_as("a.h5");
    user.wait();
    let file = user.dir.join("a.h5");
    set_date(&file, std::time::UNIX_EPOCH);
    user.open("a.h5");
    assert_eq!(user.told(), "a.h5: opened 1 group(s).");
    set_date(&file, std::time::SystemTime::now());
    assert!(!user.close());
    user.gone();
}

#[test]
fn a_drive_that_does_not_answer_holds_no_question_up() {
    let mut user = User::new("askdrive");
    user.save_as("a.h5");
    user.wait();
    let (_word, held) = channel();
    LOOK_HELD.set(Some(held));
    assert!(user.close());
    let why = "a.h5 could not be read in time. The session holds:";
    assert_eq!(user.question()[2..], [why, "1 group"]);
    user.answer("Cancel");
    assert!(!user.close());
    user.gone();
}

/// A save that waits is of the file as the one before it leaves that, or as its
/// user chose it.
#[test]
fn a_save_that_waits_knows_the_file_of_the_one_before() {
    let mut user = User::new("askchangedwait");
    user.two_paths_of_one_number();
    let word = User::hold();
    user.save_as("a.h5");
    user.save();
    word.send(()).unwrap();
    let without = "Saved 1 group(s) to a.h5 without feffit (see the log).";
    assert_eq!(user.told(), without);
    user.save();
    assert_eq!(user.told(), without);

    let word = User::hold();
    user.save_as("b.h5");
    user.save_as("a.h5");
    user.save();
    user.changed_by_another("a.h5");
    drop(word);
    assert_eq!(user.told(), without);
    assert_eq!(user.groups_in("a.h5"), 1);
    user.gone();
}

impl User {
    /// Let another program put its work, of three groups, in the place of a file.
    fn changed_by_another(&mut self, name: &str) {
        let count = self.groups();
        while self.groups() < 3 {
            self.add();
        }
        let Saved { root, .. } = self.h.state().put_project().unwrap();
        feffit::project::save(self.dir.join(name), &root, "other", "1", None).unwrap();
        while self.groups() > count {
            self.h.state_mut().remove_group(count);
        }
    }
}
