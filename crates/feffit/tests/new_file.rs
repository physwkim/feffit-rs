//! A file that takes the name of another in one step, as those meet it who write
//! to one name at a time or after a program that was stopped.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs, process};

use feffit::newfile::{NewFile, followed};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = env::temp_dir().join(format!("feffit_new_file_{name}_{}", process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    fn names(&self) -> Vec<String> {
        let names = fs::read_dir(&self.0).unwrap();
        let mut names: Vec<_> = names
            .map(|found| found.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn beside(target: &Path) -> std::io::Result<NewFile> {
    let mut new = NewFile::beside(target, target.exists(), Duration::ZERO, |_| Ok(true))?;
    new.own(Duration::ZERO)?;
    Ok(new)
}

#[test]
fn a_new_file_takes_the_place_of_the_old_one_when_it_is_told_to() {
    let folder = Folder::new("place");
    let target = folder.0.join("a.txt");
    fs::write(&target, "old").unwrap();

    let new = beside(&target).unwrap();
    new.write(b"new").unwrap();
    assert_eq!(folder.names(), [".a.txt.saving", "a.txt"]);
    assert_eq!(fs::read_to_string(&target).unwrap(), "old");
    drop(new);
    assert_eq!(folder.names(), ["a.txt"]);
    assert_eq!(fs::read_to_string(&target).unwrap(), "old");

    let new = beside(&target).unwrap();
    new.write(b"new").unwrap();
    new.share();
    new.take_place().unwrap();
    drop(new);
    assert_eq!(folder.names(), ["a.txt"]);
    assert_eq!(fs::read_to_string(&target).unwrap(), "new");
}

#[test]
fn of_two_new_files_for_one_name_the_second_is_refused() {
    let folder = Folder::new("two");
    let target = folder.0.join("a.txt");
    let first = beside(&target).unwrap();
    first.write(b"first").unwrap();
    for _ in 0..2 {
        let refused = beside(&target).err().unwrap();
        assert_eq!(refused.kind(), ErrorKind::WouldBlock);
        assert_eq!(refused.to_string(), "another program is writing the file");
    }
    // Another name is not in its way.
    beside(&folder.0.join("b.txt")).unwrap();
    first.take_place().unwrap();
    // Windows lets nobody read a file that another has locked.
    drop(first);
    assert_eq!(fs::read_to_string(&target).unwrap(), "first");
    assert_eq!(folder.names(), ["a.txt"]);
}

#[test]
fn what_a_stopped_program_left_goes_with_the_next_new_file() {
    let folder = Folder::new("stopped");
    let target = folder.0.join("a.txt");
    fs::write(folder.0.join(".a.txt.saving"), "half of a fi").unwrap();
    // What the caller does not take for a leftover stays.
    let refused = NewFile::beside(&target, false, Duration::ZERO, |_| Ok(false));
    assert!(refused.is_err());
    assert_eq!(folder.names(), [".a.txt.saving"]);

    let new = beside(&target).unwrap();
    new.write(b"whole").unwrap();
    new.take_place().unwrap();
    drop(new);
    assert_eq!(folder.names(), ["a.txt"]);
    assert_eq!(fs::read_to_string(&target).unwrap(), "whole");
}

/// Removes the file at `path`, whose name Windows keeps for as long as somebody
/// has it open.
#[cfg(windows)]
fn remove(path: &Path) {
    use std::os::windows::fs::OpenOptionsExt as _;
    const DELETE: u32 = 0x0001_0000;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;

    let mut removing = fs::File::options();
    removing.access_mode(DELETE);
    removing.custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    drop(removing.open(path).unwrap());
    let denied = fs::File::create_new(path).unwrap_err();
    assert_eq!(denied.kind(), ErrorKind::PermissionDenied);
}

#[cfg(windows)]
#[test]
fn a_name_whose_file_is_being_removed_is_waited_for() {
    let folder = Folder::new("removed");
    let target = folder.0.join("a.txt");
    let hidden = folder.0.join(".a.txt.saving");
    let removed = || {
        fs::write(&hidden, "").unwrap();
        let open = fs::File::open(&hidden).unwrap();
        remove(&hidden);
        open
    };

    let open = removed();
    let closing = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        drop(open);
    });
    let new = beside(&target).unwrap();
    closing.join().unwrap();
    new.write(b"new").unwrap();
    new.take_place().unwrap();
    drop(new);
    assert_eq!(folder.names(), ["a.txt"]);
    assert_eq!(fs::read_to_string(&target).unwrap(), "new");

    // Not for ever.
    let open = removed();
    let denied = beside(&target).err().unwrap();
    assert_eq!(denied.kind(), ErrorKind::PermissionDenied);
    drop(open);
}

/// Who waits for the lock of a file has it open, and is what keeps its name.
#[cfg(windows)]
#[test]
fn a_file_that_is_removed_while_its_lock_is_waited_for_is_not_in_the_way() {
    let folder = Folder::new("removed_locked");
    let target = folder.0.join("a.txt");
    let first = beside(&target).unwrap();
    let patience = Duration::from_secs(5);
    std::thread::scope(|s| {
        let second = s.spawn(|| NewFile::beside(&target, false, patience, |_| Ok(true)));
        std::thread::sleep(Duration::from_millis(200));
        remove(first.path());
        drop(first);
        let second = second.join().unwrap().unwrap();
        second.write(b"second").unwrap();
        second.take_place().unwrap();
    });
    assert_eq!(folder.names(), ["a.txt"]);
    assert_eq!(fs::read_to_string(&target).unwrap(), "second");
}

#[cfg(unix)]
#[test]
fn a_new_file_goes_where_a_link_leads() {
    let folder = Folder::new("link");
    let link = folder.0.join("link.txt");
    std::os::unix::fs::symlink("real.txt", &link).unwrap();
    let new = beside(&followed(&link).unwrap()).unwrap();
    new.write(b"text").unwrap();
    new.take_place().unwrap();
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(
        fs::read_to_string(folder.0.join("real.txt")).unwrap(),
        "text"
    );
}
