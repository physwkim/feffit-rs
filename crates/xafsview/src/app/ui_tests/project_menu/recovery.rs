//! The recovery file: what a program that was stopped leaves to the next.

use std::fs;
use std::path::{MAIN_SEPARATOR, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use eframe::App as _;
use serde_json::json;

use super::super::super::recovery::{FOLDER, HELD as PROJECT_HELD, LATER};
use super::super::super::unsaved::digest;
use super::super::project_file::with_room;
use super::*;

/// The program's own folder.
fn own() -> PathBuf {
    FOLDER.with_borrow(Clone::clone).unwrap()
}

/// What there is in it, each without the number of the program.
fn files() -> Vec<String> {
    let files = fs::read_dir(own()).into_iter().flatten();
    let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names
        .map(|name| {
            name.trim_start_matches(|c: char| c.is_ascii_digit() || c == '-')
                .to_owned()
        })
        .collect();
    names.sort();
    names
}

/// The file with the work, where there is one.
fn work() -> Option<PathBuf> {
    let files = fs::read_dir(own()).into_iter().flatten();
    let mut files = files.map(|file| file.unwrap().path());
    files.find(|file| file.extension().is_some_and(|e| e == "h5"))
}

/// How many groups that has.
fn kept() -> Option<usize> {
    let root = feffit::project::open(work()?).unwrap().0;
    Some(root.members.len() - 1)
}

const ALL: [&str; 2] = [".h5", ".lock"];

impl User {
    /// Before a program that has a folder of its own.
    fn at_work(test: &str) -> Self {
        FOLDER.set(Some(folder(&format!("{test}own"), &[]).join("own")));
        Self::new(test)
    }

    /// Before another one, beside the first or after it.
    fn start(dir: &std::path::Path) -> Self {
        let mut user = Self {
            h: harness(),
            dir: dir.to_owned(),
            closed: false,
        };
        user.rest();
        user.step();
        user
    }

    /// Stop the program where it is, and start it again.
    fn killed(self) -> Self {
        let Self { h, dir, .. } = self;
        drop(h);
        Self::start(&dir)
    }

    /// Wait until nothing of the program's own is read or written.
    fn rest(&mut self) {
        let started = Instant::now();
        while self.h.state().recovery.under_way() {
            assert!(started.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(5));
            self.step();
        }
    }

    fn key(&mut self) {
        self.h.key_press(egui::Key::F12);
        self.step();
    }

    /// Add a group, with a key.
    fn work(&mut self) {
        self.add();
        self.key();
    }

    /// Let the time go by.
    fn after(&mut self, seconds: u64) {
        LATER.set(LATER.get() + Duration::from_secs(seconds));
        self.step();
        self.rest();
    }

    /// Add a group, and stop the program once that is kept.
    fn work_and_killed(mut self) -> Self {
        self.work();
        self.after(130);
        assert!(kept().is_some());
        self.killed()
    }

    /// What the window says of the work it offers.
    fn offered(&self) -> Vec<String> {
        let labels = self
            .h
            .query_all_by_label_contains("kept less than a minute ago, ");
        labels
            .map(|label| label.accesskit_node().value().unwrap())
            .collect()
    }

    fn choose(&mut self, button: &str) {
        self.h.get_by_label(button).click();
        self.step();
        self.step();
    }

    /// Close the window, answer, and end the program.
    fn leave(mut self, answer: Option<&str>) {
        let stays = self.close();
        assert_eq!(stays, answer.is_some());
        if let Some(answer) = answer {
            self.answer(answer);
            self.wait();
            assert!(self.closed);
        }
        self.h.state_mut().on_exit();
        self.gone();
    }

    fn over(self) {
        fs::remove_dir_all(own().parent().unwrap()).unwrap();
        self.gone();
    }

    fn call_text(&mut self, args: serde_json::Value) -> Result<String, String> {
        let answer = self.call(args);
        self.wait();
        answer.text()
    }
}

#[test]
fn work_in_no_file_is_offered_at_the_next_start() {
    with_room(|| {
        let mut user = User::at_work("recnew").work_and_killed();
        let offer = "2 group(s), kept less than a minute ago, in no project file";
        assert_eq!(user.offered(), [offer]);
        assert_eq!(user.groups(), 0);
        user.choose("Open");
        assert_eq!(user.told(), "recovered work: opened 2 group(s).");
        assert_eq!((user.groups(), user.offered()), (2, vec![]));

        // It is as unsaved as it was, and offered until it is not.
        assert!(user.close());
        user.answer("Cancel");
        let mut user = user.killed();
        assert_eq!(user.offered(), [offer]);
        user.choose("Open");
        user.wait();
        crate::desktop::SAVE_TO.set(Some(user.dir.join("a.h5")));
        user.save();
        assert_eq!(user.told(), "Saved 2 group(s) to a.h5.");
        assert_eq!(files(), Vec::<String>::new());
        let user = user.killed();
        assert_eq!(user.offered(), Vec::<String>::new());
        user.over();
    });
}

/// What becomes of the project after its session was kept, and why that has no
/// file then.
type Meanwhile<'a> = (fn(&mut User), &'a str);

#[test]
fn recovered_work_has_its_file_again_only_where_that_is_as_it_was() {
    with_room(|| {
        let cases: [Meanwhile; 5] = [
            (|_| (), ""),
            (
                |user| user.changed_by_another("a.h5"),
                "it has changed since.",
            ),
            (
                |user| fs::remove_file(user.dir.join("a.h5")).unwrap(),
                &missing(),
            ),
            (
                |user| put_files(&user.dir, &[("a.h5", "damaged")]),
                "not an XAFSView project: ",
            ),
            // On a drive that does not answer.
            (
                |_| {
                    let (word, held) = channel();
                    PROJECT_HELD.set(Some(held));
                    std::mem::forget(word);
                },
                "it could not be read in time.",
            ),
        ];
        for (meanwhile, why) in cases {
            let mut user = User::at_work("recfile");
            user.save_as("a.h5");
            user.wait();
            user.work();
            user.after(130);
            meanwhile(&mut user);
            is_opened(user.killed(), why);
        }
    });
}

#[test]
fn recovered_work_has_no_file_where_another_program_had_changed_that() {
    with_room(|| {
        let mut user = User::at_work("recchanged");
        user.save_as("a.h5");
        user.wait();
        user.changed_by_another("a.h5");
        user.work();
        user.save();
        assert!(user.told().starts_with("a.h5: not saved: "));
        user.after(130);
        is_opened(user.killed(), "it has changed since.");
    });
}

#[test]
#[cfg(unix)]
fn a_session_whose_file_is_not_there_as_it_was_is_kept() {
    use std::os::unix::fs::PermissionsExt as _;
    with_room(|| {
        let mut user = User::at_work("recgone");
        user.save_as("a.h5");
        user.wait();
        let path = user.dir.join("a.h5");
        let right = |mode| fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        right(0o000);
        user.key();
        user.after(130);
        assert_eq!(kept(), Some(1));
        // Until it is there again.
        right(0o600);
        user.key();
        user.after(130);
        assert_eq!(files(), Vec::<String>::new());

        // Nor is it lost where the program ends unasked.
        fs::remove_file(&path).unwrap();
        user.h.state_mut().on_exit();
        let user = user.killed();
        let offer = format!(
            "1 group(s), kept less than a minute ago, not saved to {}",
            path.display()
        );
        assert_eq!(user.offered(), [offer]);
        user.over();
    });
}

/// It is in no file, though the project open before it has the same.
#[test]
fn recovered_work_is_not_saved_by_the_project_before_it() {
    with_room(|| {
        let mut user = User::at_work("recsame");
        user.save_as("a.h5");
        user.wait();
        user.copy("b.h5");
        fs::remove_file(user.dir.join("a.h5")).unwrap();
        user.key();
        user.after(130);
        let mut user = user.killed();
        user.call_open("b.h5");
        assert_eq!(user.told(), "b.h5: opened 1 group(s).");
        user.choose("Open");
        user.wait();
        assert!(user.close());
        let asked = "The session is in no project file. It holds:";
        assert_eq!(user.question()[2..], [asked, "1 group"]);
        user.answer("Cancel");
        user.over();
    });
}

/// Open the two groups that came from a.h5, and save them.
fn is_opened(mut user: User, why: &str) {
    let path = user.dir.join("a.h5").display().to_string();
    let offer = format!("2 group(s), kept less than a minute ago, not saved to {path}");
    assert_eq!(user.offered(), [offer]);
    user.choose("Open");
    let told = user.told();
    assert!(user.close());
    user.answer("Cancel");
    let opened = "a.h5 (recovered): opened 2 group(s).";
    if why.is_empty() {
        assert_eq!(told, opened);
        user.save();
        assert_eq!(user.told(), "Saved 2 group(s) to a.h5.");
    } else {
        let without = "The session has no file, and \"Save project\" asks for one";
        let without = format!("{opened} {without}: {path}: {why}");
        assert!(told.starts_with(&without), "{told}\n{without}");
        crate::desktop::SAVE_TO.set(Some(user.dir.join("b.h5")));
        user.save();
        assert_eq!(user.told(), "Saved 2 group(s) to b.h5.");
    }
    assert_eq!(files(), Vec::<String>::new());
    user.over();
}

#[test]
fn a_recovery_file_opened_as_a_project_is_work_to_be_saved() {
    with_room(|| {
        for saving in [Saving::default(), Saving::Text] {
            let mut user = User::at_work("reccopied");
            user.save_as("a.h5");
            user.wait();
            user.work();
            user.after(130);
            let root = feffit::project::open(work().unwrap()).unwrap().0;
            let copied = user.dir.join("copied.h5");
            feffit::project::save(&copied, &root, "other", "1", None).unwrap();
            user.call_open_dropping("a.h5");
            user.wait();
            assert_eq!(files(), Vec::<String>::new());

            user.h.state_mut().saving = saving;
            user.open("copied.h5");
            let opened = "copied.h5: opened 2 group(s). The session has no file, and \"Save \
                          project\" asks for one: it is recovered work.";
            assert_eq!(user.told(), opened);
            assert!(user.close());
            let asked = "The session is in no project file. It holds:";
            assert_eq!(user.question()[2..], [asked, "2 groups"]);
            user.answer("Cancel");
            user.after(130);
            assert_eq!(kept(), Some(2));
            crate::desktop::SAVE_TO.set(Some(user.dir.join("b.h5")));
            user.save();
            assert_eq!(user.told(), "Saved 2 group(s) to b.h5.");
            assert_eq!(files(), Vec::<String>::new());

            let added = user.call_text(json!({"action": "add", "path": copied}));
            assert_eq!(
                added.unwrap().lines().next(),
                Some("copied.h5: added 2 group(s).")
            );
            user.over();
        }
    });
}

#[test]
fn work_left_on_purpose_is_not_kept() {
    with_room(|| {
        for answer in ["Don't save", "Save"] {
            let mut user = User::at_work("recleave");
            user.save_as("a.h5");
            user.wait();
            user.work();
            user.after(130);
            assert_eq!(files(), ALL);
            user.leave(Some(answer));
            assert_eq!(files(), Vec::<String>::new(), "{answer}");
        }
        // With no question, for nothing is unsaved any more.
        let mut user = User::at_work("recleave");
        user.save_as("a.h5");
        user.wait();
        user.work();
        user.after(130);
        user.h.state_mut().remove_group(1);
        user.leave(None);
        assert_eq!(files(), Vec::<String>::new());

        let mut user = User::at_work("recleave");
        user.copy("b.h5");
        for dropping in [false, true] {
            user.work();
            user.after(130);
            assert_eq!(files(), ALL);
            if dropping {
                user.call_open_dropping("b.h5");
            } else {
                user.open("b.h5");
                user.answer("Don't save");
            }
            assert_eq!(user.told(), "b.h5: opened 1 group(s).");
            assert_eq!(files(), Vec::<String>::new());
        }
        user.over();
    });
}

/// The system may end the program without a word to the window.
#[test]
fn work_is_offered_where_the_program_ends_unasked() {
    with_room(|| {
        let ended = |mut user: User| {
            user.h.state_mut().on_exit();
            user.killed()
        };
        // Before the recovery file was due.
        let mut user = User::at_work("recended");
        user.work();
        let mut user = ended(user);
        assert!(user.offered()[0].starts_with("2 group(s), "));
        user.choose("Open");
        user.wait();

        // With more than there is in it, and a question not answered.
        user.work();
        assert!(user.close());
        let mut user = ended(user);
        assert!(user.offered()[0].starts_with("3 group(s), "));
        user.choose("Open");
        user.wait();

        // While it is written.
        user.work();
        let word = User::hold();
        LATER.set(LATER.get() + Duration::from_secs(130));
        user.step();
        assert!(user.h.state().recovery.under_way());
        user.work();
        // What is older is not written last.
        let given = std::sync::Arc::new(AtomicBool::new(false));
        let later = given.clone();
        let giver = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            later.store(true, Ordering::SeqCst);
            word.send(()).unwrap();
        });
        user.h.state_mut().on_exit();
        assert!(given.load(Ordering::SeqCst));
        giver.join().unwrap();
        let mut user = user.killed();
        assert!(user.offered()[0].starts_with("5 group(s), "));
        user.choose("Open");
        user.wait();

        // With nothing that is in no file, once the save is done.
        user.after(130);
        let word = User::hold();
        user.save_as("a.h5");
        word.send(()).unwrap();
        let mut user = ended(user);
        assert_eq!((user.offered(), files()), (vec![], vec![]));
        user.open("a.h5");
        user.wait();
        user.work();
        user.after(130);
        assert_eq!(files(), ALL);
        user.h.state_mut().remove_group(5);
        let user = ended(user);
        assert_eq!((user.offered(), files()), (vec![], vec![]));
        user.over();
    });
}

/// The user keeps the work in text files.
#[test]
fn a_session_kept_in_text_files_has_a_recovery_file_only_with_a_project() {
    with_room(|| {
        let mut user = User::at_work("rectext");
        user.h.state_mut().saving = Saving::Text;
        user.work();
        user.after(130);
        assert_eq!(files(), Vec::<String>::new());
        user.h.state_mut().on_exit();
        assert_eq!(files(), Vec::<String>::new());
        user.save_as("a.h5");
        user.wait();
        user.work();
        user.after(130);
        assert_eq!(
            (files(), kept()),
            (ALL.map(str::to_owned).to_vec(), Some(3))
        );
        fs::remove_file(user.dir.join("a.h5")).unwrap();

        // Recovered, it is in no file, and is still asked about.
        let mut user = user.killed();
        user.h.state_mut().saving = Saving::Text;
        user.choose("Open");
        user.wait();
        assert_eq!(user.h.state().project_file.target(), None);
        user.work();
        user.after(130);
        assert_eq!(kept(), Some(4));
        user.leave(Some("Don't save"));
        assert_eq!(files(), Vec::<String>::new());
        fs::remove_dir_all(own().parent().unwrap()).unwrap();
    });
}

#[test]
fn a_program_is_not_offered_the_work_of_one_that_runs() {
    with_room(|| {
        let mut one = User::at_work("rectwo");
        one.work();
        one.after(130);
        let mut two = User::start(&one.dir);
        assert_eq!(two.offered(), Vec::<String>::new());
        load(&mut two.h, &[one.dir.join("cu.dat")]);
        two.key();
        two.after(130);
        assert_eq!(files(), [".h5", ".h5", ".lock", ".lock"]);
        let none = "There is no recovered work.";
        let list = json!({"action": "list_recovery"});
        assert_eq!(two.call_text(list).unwrap(), none);

        two.save_as("two.h5");
        two.wait();
        assert_eq!(
            (files(), kept()),
            (ALL.map(str::to_owned).to_vec(), Some(2))
        );
        let one = one.killed();
        assert_eq!(one.offered().len(), 1);
        // It is offered by one program at a time.
        let three = User::start(&one.dir);
        assert_eq!(three.offered(), Vec::<String>::new());
        drop((two, three));
        one.over();
    });
}

#[test]
fn work_put_off_is_offered_at_the_next_start() {
    with_room(|| {
        let mut user = User::at_work("reclater").work_and_killed();
        user.choose("Later");
        assert_eq!(user.offered(), Vec::<String>::new());
        user.after(130);
        assert_eq!(files(), ALL);
        load(&mut user.h, &[user.dir.join("cu.dat")]);
        user.key();
        user.after(130);
        let mut user = user.killed();
        let offers = ["1 group(s), ", "2 group(s), "];
        let offered = user.offered();
        assert_eq!(offered.len(), 2);
        for (offer, offered) in offers.iter().zip(offered) {
            assert!(offered.starts_with(offer), "{offered}");
        }
        user.h.get_all_by_label("Open").last().unwrap().click();
        user.step();
        assert_eq!(user.told(), "recovered work: opened 2 group(s).");
        let offered = user.offered();
        assert!(offered.len() == 1 && offered[0].starts_with(offers[0]));
        user.over();
    });
}

#[test]
fn a_damaged_recovery_file_is_named_and_deleted_when_told_to() {
    with_room(|| {
        let user = User::at_work("recdamaged");
        let mut user = user.work_and_killed();
        // Seen to be damaged only once it is read.
        let path = work().unwrap();
        let mut root = feffit::project::open(&path).unwrap().0;
        let Some(Member::Group(project)) = root.members.get_mut("project") else {
            panic!("no parts");
        };
        let member: Member = 1.store().unwrap();
        project.members.insert("later".to_owned(), member);
        feffit::project::save(&path, &root, "other", "1", None).unwrap();
        user.choose("Open");
        let why = "/project/later: is not known to this program";
        assert_eq!(user.told(), format!("recovered work: not opened: {why}."));
        assert_eq!(user.groups(), 0);
        let damaged = "kept less than a minute ago, cannot be read";
        let path = path.display();
        assert_eq!(user.offered(), [format!("{damaged}: {path}: {why}")]);

        let name = work().unwrap().file_name().unwrap().to_owned();
        put_files(&own(), &[(name.to_str().unwrap(), "damaged")]);
        let mut user = user.killed();
        let offered = user.offered();
        let named = format!("{damaged}: {path}: not an XAFSView project: ");
        assert!(offered[0].starts_with(&named), "{offered:?}");
        assert!(user.h.get_by_label("Open").accesskit_node().is_disabled());
        load(&mut user.h, &[user.dir.join("cu.dat")]);

        user.choose("Delete…");
        user.choose("Keep it");
        user.choose("Delete…");
        assert_eq!(files(), ALL);
        user.choose("Delete it");
        assert_eq!(user.line(), "recovered work: deleted.");
        assert_eq!((user.offered(), files()), (vec![], vec![]));
        user.over();
    });
}

#[test]
#[cfg(unix)]
fn a_recovery_file_that_cannot_be_written_is_told_of_once() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut user = User::at_work("recright");
    user.h.state_mut().status.clear();
    let above = own().parent().unwrap().to_owned();
    put_files(&above, &[("own", "")]);
    for _ in 0..2 {
        user.work();
        user.after(130);
    }
    let not_kept = "ERROR: Unsaved work is not kept for a recovery now: ";
    let log = user.log();
    assert!(log.starts_with(&format!("{not_kept}{}: ", own().display())));
    assert_eq!(user.h.state().status.error_count(), 1, "{log}");
    user.save_as("a.h5");
    assert_eq!(user.told(), "Saved 3 group(s) to a.h5.");

    fs::remove_file(own()).unwrap();
    user.work();
    user.after(130);
    assert_eq!(kept(), Some(4));
    let rights = fs::metadata(own()).unwrap().permissions();
    assert_eq!(rights.mode() & 0o777, 0o700);
    // It was kept in between.
    fs::set_permissions(own(), fs::Permissions::from_mode(0o500)).unwrap();
    for _ in 0..2 {
        user.work();
        user.after(130);
    }
    assert_eq!(user.h.state().status.error_count(), 2);
    assert_eq!(kept(), Some(4));
    fs::set_permissions(own(), rights).unwrap();
    user.work();
    user.after(130);
    assert_eq!((kept(), files().len()), (Some(7), 2));
    user.over();
}

#[test]
fn a_folder_cleared_under_the_program_is_made_again() {
    let mut user = User::at_work("reccleared");
    user.work();
    user.after(130);
    fs::remove_dir_all(own()).unwrap();
    user.work();
    user.after(130);
    user.work();
    user.after(130);
    assert_eq!((kept(), files().len()), (Some(4), 2));
    user.over();
}

/// A program killed while it wrote its first leaves no work.
#[test]
fn what_is_no_work_is_cleared_away_and_not_offered() {
    let mut user = User::at_work("recrest");
    fs::create_dir(own()).unwrap();
    let rest = ["1-0.lock", ".1-0.h5.saving", "2-0.h5", "3-0.lock"];
    let others = ["notes.txt", "a-b.lock", "1-0.h5.old"];
    put_files(&own(), &rest.map(|name| (name, "")));
    put_files(&own(), &others.map(|name| (name, "")));
    let list = json!({"action": "list_recovery"});
    let none = "There is no recovered work.".to_owned();
    assert_eq!(user.call_text(list), Ok(none));
    assert_eq!(files(), [".h5.old", "a-b.lock", "notes.txt"]);
    user.over();
}

#[test]
fn the_recovery_file_waits_for_its_time_and_for_a_pause() {
    let mut user = User::at_work("recwhen");
    user.work();
    user.after(60);
    assert_eq!(kept(), None);
    user.after(70);
    assert_eq!(kept(), Some(2));

    user.work();
    user.after(60);
    assert_eq!(kept(), Some(2));
    // Nor is it written between two keys, unless that goes on.
    user.h.key_press(egui::Key::F12);
    user.after(70);
    assert_eq!(kept(), Some(2));
    user.h.key_press(egui::Key::F12);
    user.after(130);
    assert_eq!(kept(), Some(3));

    // The first key after a long rest is as good as any.
    user.after(130);
    user.after(3600);
    user.add();
    user.h.key_press(egui::Key::F12);
    user.step();
    user.step();
    user.rest();
    assert_eq!(kept(), Some(3));
    user.after(3);
    assert_eq!(kept(), Some(4));
    user.over();
}

#[test]
fn nothing_is_gathered_while_a_button_is_held_down() {
    let mut user = User::at_work("recdrag");
    user.work();
    let at = egui::pos2(1390.0, 5.0);
    user.h.hover_at(at);
    user.step();
    user.h.drag_at(at);
    user.step();
    user.after(600);
    assert_eq!(kept(), None);
    user.h.drop_at(at);
    user.step();
    user.after(3);
    assert_eq!(kept(), Some(2));
    user.over();
}

#[test]
fn nothing_is_written_where_nothing_was_done() {
    let mut user = User::at_work("recnothing");
    user.work();
    user.after(130);
    let written = || fs::metadata(work().unwrap()).unwrap().modified().unwrap();
    let before = written();
    user.after(600);
    user.h.hover_at(egui::pos2(700.0, 5.0));
    user.after(600);
    // The same again.
    user.add();
    user.h.state_mut().remove_group(2);
    user.key();
    user.after(600);
    assert_eq!(written(), before);

    // As it is in its file.
    user.save_as("a.h5");
    user.wait();
    user.key();
    user.after(130);
    assert_eq!(files(), Vec::<String>::new());
    user.work();
    user.after(130);
    assert_eq!(files(), ALL);
    user.h.state_mut().remove_group(2);
    user.key();
    user.after(130);
    assert_eq!(files(), Vec::<String>::new());
    user.over();
}

#[test]
fn another_choice_of_what_is_seen_is_no_work_but_is_saved() {
    with_room(|| {
        let mut user = User::at_work("reclooked");
        user.add();
        user.h.state_mut().session.current = Some(0);
        user.save_as("a.h5");
        user.wait();
        let seen = |user: &User| {
            let app = user.h.state();
            let session = &app.session;
            (session.current, session.checked(), app.feffit_show_all_fits)
        };
        let before = seen(&user);
        user.h.state_mut().session.current = Some(1);
        user.h.state_mut().feffit_show_all_fits = true;
        user.h.state_mut().data_window_open = true;
        user.step();
        user.step();
        user.choose("None");
        user.h.state_mut().data_window_open = false;
        user.step();
        let after = (Some(1), vec![], true);
        assert_eq!(seen(&user), after);
        assert_ne!(before, after);
        user.after(130);
        assert_eq!(files(), Vec::<String>::new());

        user.save();
        assert_eq!(user.told(), "Saved 2 group(s) to a.h5.");
        user.start_again("a.h5");
        assert_eq!(seen(&user), after);
        user.h.state_mut().session.current = Some(0);
        user.h.state_mut().data_window_open = true;
        user.step();
        user.step();
        user.choose("All");
        user.leave(None);
    });
}

/// Opened, the session has a part that its file is without.
#[test]
fn a_file_without_a_part_has_a_recovery_file_only_once_something_is_done() {
    with_room(|| {
        let mut user = User::at_work("recpart");
        let Saved { root, .. } = user.h.state().put_project().unwrap();
        let root = without(root, &["plot_data"]);
        feffit::project::save(user.dir.join("a.h5"), &root, "other", "1", None).unwrap();
        user.call_open_dropping("a.h5");
        user.wait();
        user.key();
        user.after(130);
        assert_eq!(files(), Vec::<String>::new());
        user.work();
        user.after(130);
        // The file is known again by what it has.
        is_opened(user.killed(), "");
    });
}

#[test]
fn a_job_or_a_save_under_way_does_not_stop_the_recovery_file() {
    let mut user = User::at_work("recjob");
    let word = batch(&mut user);
    user.work();
    user.after(130);
    assert_eq!(kept(), Some(2));
    // What it did is kept as well, with no key.
    word.send(()).unwrap();
    user.wait();
    user.after(130);
    assert_eq!(kept(), Some(3));

    let word = User::hold();
    user.save_as("a.h5");
    user.work();
    user.after(130);
    assert_eq!(kept(), Some(4));
    // The save does not have all of that.
    word.send(()).unwrap();
    assert_eq!(user.told(), "Saved 3 group(s) to a.h5.");
    user.after(130);
    assert_eq!(kept(), Some(4));
    user.save();
    user.wait();
    assert_eq!(files(), Vec::<String>::new());
    user.over();
}

/// Done with no key, by a client and by FEFF.
#[test]
fn what_the_user_did_not_do_is_kept_as_well() {
    use crate::mcp::McpRequest;
    let mut user = User::at_work("recunseen");
    user.work();
    user.after(130);
    let has = || digest(&feffit::project::open(work().unwrap()).unwrap().0);
    let before = has();
    let args = json!({"feffit": {"params": [{"name": "de", "kind": "vary", "value": 1.0}]}});
    let args = Box::new(serde_json::from_value(args).unwrap());
    output_files::ask(&mut user.h, |reply| McpRequest::SetParams { args, reply }).unwrap();
    user.after(130);
    let by_client = has();
    assert_ne!(by_client, before);

    let run = user.h.state_mut().feff_tab.run_by_hand();
    user.after(130);
    assert_eq!(has(), by_client);
    let ran = crate::atoms_ui::RunSummary::of_no_paths(user.dir.clone());
    run.send(Ok(ran)).unwrap();
    user.step();
    user.after(130);
    assert_ne!(has(), by_client);
    user.over();
}

#[test]
fn recovered_work_that_is_not_opened_is_offered_again() {
    with_room(|| {
        let mut user = User::at_work("recagain").work_and_killed();
        let offer = user.offered();
        assert_eq!(offer.len(), 1);
        let word = {
            load(&mut user.h, &[user.dir.join("cu.dat")]);
            batch(&mut user)
        };
        user.choose("Open");
        let refused = "recovered work: not opened: A background job is already running";
        assert!(user.line().starts_with(refused), "{}", user.line());
        assert_eq!(user.offered(), offer);
        word.send(()).unwrap();
        user.wait();

        user.choose("Open");
        user.answer("Cancel");
        let cancelled = "recovered work: not opened; it was cancelled.";
        assert_eq!(user.line(), cancelled);
        user.step();
        assert_eq!(user.offered(), offer);

        user.choose("Open");
        crate::desktop::SAVE_TO.set(Some(user.dir.join("no/a.h5")));
        user.answer("Save");
        assert!(user.told().contains("; recovered work is not opened."));
        assert_eq!(
            (user.offered(), files()),
            (offer, ALL.map(str::to_owned).to_vec())
        );
        user.over();
    });
}

/// What was done during a save is compared with what the file had before it.
#[test]
fn work_taken_back_during_a_save_is_kept() {
    with_room(|| {
        for (written_after, refused) in [(false, false), (true, false), (false, true)] {
            let mut user = User::at_work("recback");
            user.save_as("a.h5");
            user.wait();
            user.work();
            user.work();
            user.after(130);
            assert_eq!(kept(), Some(3));
            user.h.state_mut().remove_group(2);
            let save = User::hold();
            user.save();
            if refused {
                user.changed_by_another("a.h5");
            }
            user.h.state_mut().remove_group(1);
            user.key();
            let writer = written_after.then(User::hold);
            LATER.set(LATER.get() + Duration::from_secs(130));
            user.step();
            if !written_after {
                user.rest();
            }
            save.send(()).unwrap();
            user.saves();
            let not = if refused {
                "a.h5: not saved: "
            } else {
                "Saved 2 "
            };
            assert!(user.line().starts_with(not), "{}", user.line());
            if let Some(writer) = writer {
                writer.send(()).unwrap();
            }
            user.rest();
            user.after(130);
            assert_eq!(kept(), Some(1), "{written_after} {refused}");
            user.over();
        }
    });
}

/// Taken for that of the project before, it would be saved over that unasked.
#[test]
fn recovered_work_is_that_of_the_project_saved_last() {
    with_room(|| {
        let at = |name| format!("{MAIN_SEPARATOR}{name}");
        for (whole, gathered_during) in [(true, true), (false, false)] {
            let mut user = User::at_work("reclast");
            user.save_as("a.h5");
            user.wait();
            if !whole {
                user.two_paths_of_one_number();
            }
            user.work();
            user.after(130);
            assert_eq!(kept(), Some(2));
            let save = User::hold();
            user.save_as("b.h5");
            if gathered_during {
                user.work();
                user.after(130);
                assert_eq!(kept(), Some(3));
            }
            save.send(()).unwrap();
            user.saves();
            user.rest();
            let of_a = work().map(|work| feffit::project::open(work).unwrap().0);
            let of_a = of_a.is_some_and(|root| format!("{root:?}").contains(&*at("a.h5")));
            assert!(!of_a, "{whole}");
            user.key();
            user.after(130);

            let mut user = user.killed();
            let offered = user.offered();
            assert!(offered[0].ends_with(&*at("b.h5")), "{offered:?}");
            user.choose("Open");
            user.wait();
            user.save();
            user.wait();
            let saved = if gathered_during { 3 } else { 2 };
            assert_eq!((user.groups_in("a.h5"), user.groups_in("b.h5")), (1, saved));
            user.over();
        }
    });
}

#[test]
fn what_would_not_be_asked_about_is_not_kept_either() {
    with_room(|| {
        let ends: [fn(&mut XafsViewApp); 2] = [
            |app| app.saving = Saving::Text,
            |app| {
                app.clear_groups();
            },
        ];
        for end in ends {
            let mut user = User::at_work("recnone");
            user.work();
            user.after(130);
            assert_eq!(kept(), Some(2));
            end(user.h.state_mut());
            user.step();
            user.after(130);
            assert_eq!(files(), Vec::<String>::new());
            user.over();
        }
    });
}

/// The Data watcher aligns a scan in the frame after that which adds it.
#[test]
fn what_the_watcher_aligned_is_kept_so() {
    with_room(|| {
        use crate::mcp::WatcherArgs;
        let mut user = User::at_work("recwatch");
        let dir = user.dir.join("scans");
        fs::create_dir(&dir).unwrap();
        put_files(&dir, &[("s.000", &foil_scan(0.0, 0.0))]);
        user.h.state_mut().clear_groups();
        load(&mut user.h, &[dir.join("s.000")]);
        let watch = |user: &mut User, action: &str| {
            let app = user.h.state_mut();
            let args = WatcherArgs {
                action: action.into(),
                dir: Some(dir.display().to_string().into()),
                pattern: Some("s".into()),
                kind: None,
                interval: Some(3600.into()),
                stop_after: None,
                align: None,
                emin: None,
                emax: None,
                standard: None,
            };
            let groups = &app.session.groups;
            let told = app.watcher.apply_mcp(groups, app.import.as_ref(), &args);
            told.unwrap();
            settle(&mut user.h);
        };
        watch(&mut user, "start");
        user.after(130);
        put_files(&dir, &[("s.001", &foil_scan(3.0, 1.5))]);
        watch(&mut user, "check");
        // The next one begins, and only then is the first one read.
        LATER.set(LATER.get() + Duration::from_secs(900));
        put_files(&dir, &[("s.002", &foil_scan(0.0, 0.0))]);
        watch(&mut user, "check");
        user.after(130);
        let shifts = |user: &User| {
            let groups = &user.h.state().session.groups;
            let shifts = groups.iter().map(|group| group.energy_shift);
            shifts.collect::<Vec<_>>()
        };
        let aligned = shifts(&user);
        assert!(aligned.iter().any(|&shift| shift != 0.0), "{aligned:?}");
        let mut user = user.killed();
        user.choose("Open");
        user.wait();
        assert_eq!(shifts(&user), aligned);
        user.over();
    });
}

#[test]
fn a_save_does_not_wait_for_the_recovery_file() {
    let mut user = User::at_work("recheld");
    let word = User::hold();
    user.work();
    LATER.set(Duration::from_secs(130));
    user.step();
    assert!(user.h.state().recovery.under_way());
    user.save_as("a.h5");
    assert_eq!(user.told(), "Saved 2 group(s) to a.h5.");
    // Written after all, it is nobody's. The writer asks for a frame at its end.
    let (ended, end) = channel();
    let at_once = |user: &User| {
        let window = &user.h.output().viewport_output[&ViewportId::ROOT];
        window.repaint_delay.is_zero()
    };
    while at_once(&user) {
        user.step();
    }
    let ended = std::sync::Mutex::new(ended);
    let tell = move |_| {
        let _ = ended.lock().unwrap().send(());
    };
    user.h.ctx.set_request_repaint_callback(tell);
    word.send(()).unwrap();
    end.recv_timeout(Duration::from_secs(60)).unwrap();
    assert_eq!(files(), Vec::<String>::new());
    user.over();
}

#[test]
fn work_saved_without_all_is_kept_as_well() {
    with_room(|| {
        let mut user = User::at_work("recwithout");
        user.two_paths_of_one_number();
        user.key();
        user.after(130);
        user.save_as("a.h5");
        assert!(user.told().contains(" without feffit "));
        user.key();
        user.after(130);
        let user = user.killed();
        let offered = user.offered();
        let without = "1 group(s) without feffit, kept less than a minute ago, not saved to ";
        assert!(offered[0].starts_with(without), "{offered:?}");
        user.over();
    });
}

#[test]
fn the_tool_project_lists_opens_and_deletes_recovered_work() {
    with_room(|| {
        let mut user = User::at_work("recmcp").work_and_killed();
        let list = |user: &mut User| user.call_text(json!({"action": "list_recovery"})).unwrap();
        let named = |user: &mut User| -> Vec<(String, String)> {
            let listed = list(user);
            let lines = listed.lines().map(|line| line.split_once(": ").unwrap());
            lines
                .map(|(id, about)| (id.to_owned(), about.to_owned()))
                .collect()
        };
        let about = "recovered work: 2 group(s), kept less than a minute ago, in no project file";
        // Listed also while it is not offered in the window.
        assert_eq!(named(&mut user)[0].1, about);
        user.choose("Later");
        let work = named(&mut user);
        assert_eq!((work.len(), work[0].1.as_str()), (1, about));
        let id = &work[0].0;

        load(&mut user.h, &[user.dir.join("cu.dat")]);
        user.h.state_mut().show_all_groups = false;
        let refused = "recovered work: not opened: the session has unsaved work: 1 group. \
                       Save it first, or set drop_unsaved to lose it.";
        let mut open = json!({"action": "open", "recovery": id});
        assert_eq!(user.call_text(open.clone()), Err(refused.to_owned()));
        assert_eq!(named(&mut user), work);
        open["drop_unsaved"] = json!(true);
        let opened = "recovered work: opened 2 group(s).".to_owned();
        assert_eq!(user.call_text(open.clone()), Ok(opened));
        assert_eq!(list(&mut user), "There is no recovered work.");
        let unknown = format!("recovery: no such work {id:?}; list_recovery names what there is");
        assert_eq!(user.call_text(open), Err(unknown));

        let mut user = user.killed();
        let id = &named(&mut user)[0].0;
        for (args, refused) in [
            (
                json!({"action": "open", "recovery": id, "path": "a.h5"}),
                "path, recovery: only one can be opened",
            ),
            (
                json!({"action": "delete_recovery"}),
                "recovery: no such work \"\"; list_recovery names what there is",
            ),
        ] {
            assert_eq!(user.call_text(args), Err(refused.to_owned()));
        }
        let delete = json!({"action": "delete_recovery", "recovery": id});
        let deleted = "recovered work: deleted.".to_owned();
        assert_eq!(user.call_text(delete), Ok(deleted));
        assert_eq!((user.offered(), files()), (vec![], vec![]));
        user.over();
    });
}
