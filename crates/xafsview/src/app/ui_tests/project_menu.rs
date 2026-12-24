//! Saving and opening a project from the File menu.

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use eframe::App as _;
use egui::{ViewportCommand, ViewportEvent, ViewportId};
use feffit::project::{Group, Member, Stored as _};

use serde_json::json;

use super::super::project::Saved;
use super::super::project_file::HELD;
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
        ("gone.h5", "No such file"),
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
    let dir = user.dir.display().to_string();
    for (name, why) in [
        ("folder.h5", format!("{dir}/folder.h5: this is a folder")),
        ("no/a.h5", format!("{dir}/no/a.h5: no folder {dir}/no")),
    ] {
        user.save_as(name);
        let name = name.trim_start_matches("no/");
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
    let why = "/project/feffit/fit/paths/00002/number: is 1, as of a path before it";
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
    user.closed = false;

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
    user.save_as("b.h5");
    assert_eq!(user.h.state().status.line(), waits);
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
    user.open("b.h5");
    assert_eq!(user.h.state().status.line(), instead);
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
            "unknown action \"close\"; one of open, add, save",
        ),
    ] {
        assert_eq!(user.call(args).text().unwrap_err(), why);
        assert!(!user.under_way());
    }
    assert_eq!((user.log(), user.files()), (before, vec![]));

    let dir = user.dir.display().to_string();
    for (name, opens, why) in [
        (
            "no/a.h5",
            false,
            format!("{dir}/no/a.h5: no folder {dir}/no"),
        ),
        ("gone.h5", true, "No such file".to_owned()),
        ("cu.dat", true, "not an XAFSView project: ".to_owned()),
    ] {
        let answer = match opens {
            true => user.call_open_dropping(name),
            false => user.call_save(name),
        };
        user.wait();
        let told = answer.text().unwrap_err();
        let name = name.trim_start_matches("no/");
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

impl User {
    /// The question's window, without its buttons.
    fn question(&mut self) -> Vec<String> {
        // It is seen, and where it stays, from its third frame on.
        self.step();
        self.step();
        let Some(heading) = self.h.query_by_label(ASKED) else {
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
    assert!(!user.close());
    user.open("other.h5");
    assert_eq!(user.told(), "other.h5: opened 1 group(s).");
    assert!(!user.close());
    user.open("other.h5");
    assert_eq!(user.told(), "other.h5: opened 1 group(s).");
    user.add();
    user.save_as("own.h5");
    user.wait();
    assert!(!user.close());
    user.open("other.h5");
    assert_eq!(user.told(), "other.h5: opened 1 group(s).");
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
    // Nor is what comes after "Don't save".
    let word = User::hold();
    user.answer("Don't save");
    user.add();
    word.send(()).unwrap();
    user.wait();
    assert_eq!(user.question()[3], "3 groups");
    user.answer("Don't save");
    assert_eq!(user.told(), "a.h5: opened 1 group(s).");
    assert_eq!(user.groups(), 1);

    // Of a reading that ends with the window, nothing is asked.
    let _never_read = User::hold();
    user.open("a.h5");
    assert!(!user.close());
    user.add();
    assert!(user.close());
    assert_eq!(user.line(), "a.h5: not opened; the window closes.");
    assert_eq!(user.question()[1], "The window closes.");
    assert!(!user.under_way());
    user.gone();
}

#[test]
fn work_let_go_of_is_asked_about_once() {
    let mut user = User::new("asktwice");
    user.copy("a.h5");
    user.copy("b.h5");
    user.add();
    let _never_read = User::hold();
    user.open("a.h5");
    user.answer("Don't save");
    user.open("b.h5");
    assert_eq!(user.told(), "b.h5: opened 1 group(s).");

    user.add();
    let _never_read = User::hold();
    user.open("a.h5");
    user.answer("Don't save");
    assert!(user.under_way() && !user.close());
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
fn a_question_gives_way_to_what_answers_it() {
    let mut user = User::new("askgone");
    user.h.state_mut().show_all_groups = false;
    user.copy("a.h5");
    user.add();
    user.open("a.h5");
    assert_eq!(user.question()[3], "2 groups");
    let answer = user.call_save("b.h5");
    user.wait();
    assert_eq!(answer.text().unwrap(), "Saved 2 group(s) to b.h5.");
    assert!(user.question().is_empty());
    assert_eq!(user.line(), "a.h5: opened 1 group(s).");

    user.add();
    user.open("a.h5");
    let answer = user.call_open_dropping("b.h5");
    let instead = "a.h5: not opened; b.h5 is opened instead.";
    assert_eq!(user.line(), instead);
    user.wait();
    assert!(user.question().is_empty());
    assert_eq!(answer.text().unwrap(), "b.h5: opened 2 group(s).");

    user.add();
    assert!(user.close());
    let answer = user.call_open_dropping("a.h5");
    let stays = "The window stays open; a.h5 is opened instead.";
    assert_eq!(user.line(), stays);
    user.wait();
    assert!(user.question().is_empty() && !user.closed);
    assert_eq!(answer.text().unwrap(), "a.h5: opened 1 group(s).");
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
    user.close();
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
