//! A new file that takes the name of an old one in one step, once it is whole.

#[cfg(unix)]
mod access;

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{fs, io, thread};

/// Who may open a file is for its folder to say here.
#[cfg(not(unix))]
mod access {
    use std::fs::OpenOptions;
    use std::path::Path;

    pub(crate) fn private(_: &mut OpenOptions) {}

    pub(crate) fn share(_: &Path, _: &Path) -> Option<String> {
        None
    }
}

pub(crate) use access::{private, share};

/// How long a lock can still be there that was only just given back.
pub(crate) const SOON: Duration = Duration::from_millis(100);

/// `path`, or what it leads to where it is a symbolic link, whether or not
/// there is a file yet.
pub(crate) fn followed(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    // As many links as Linux follows.
    for _ in 0..40 {
        match fs::read_link(&path) {
            Ok(to) => path = path.parent().unwrap_or(Path::new("")).join(to),
            Err(_) => return Ok(path),
        }
    }
    Err(io::Error::other("too many symbolic links"))
}

type IsLeft = fn(&fs::File) -> io::Result<bool>;

/// The new file of a save. Every save to one place gives it the same name, so
/// that no more than one is ever left there, and no save to another place does.
pub(crate) struct NewFile {
    pub(crate) path: PathBuf,
    pub(crate) file: fs::File,
}

impl NewFile {
    /// An empty file made with `options` in the folder of `target`: only within
    /// one folder does a rename replace a file in one step. A file that has its
    /// name is removed if it `is_left` of a save that was stopped.
    pub(crate) fn beside(
        target: &Path,
        options: &fs::OpenOptions,
        is_left: IsLeft,
    ) -> io::Result<NewFile> {
        let name = target.file_name().unwrap_or_default();
        let folder = target.parent().unwrap_or(Path::new(""));
        let mut whole = OsString::from(".");
        whole.push(name);
        whole.push(".saving");
        match NewFile::at(folder.join(whole), options, is_left) {
            // `name` can be as long as the system allows without the rest.
            Err(e) if e.kind() == io::ErrorKind::InvalidFilename => {
                NewFile::at(folder.join(NewFile::short(name)), options, is_left)
            }
            made => made,
        }
    }

    /// What stands for a `name` that is too long. Other versions of the program
    /// have to come to the same, and the end is one no whole name gets.
    fn short(name: &OsStr) -> String {
        let mut sum = flate2::Crc::new();
        sum.update(name.as_encoded_bytes());
        let mut start = name.to_string_lossy().into_owned();
        while start.len() > 100 {
            start.pop();
        }
        format!(".{start}.saving-{:08x}", sum.sum())
    }

    fn at(path: PathBuf, options: &fs::OpenOptions, is_left: IsLeft) -> io::Result<NewFile> {
        for _ in 0..10 {
            match options.open(&path) {
                Ok(file) => return Ok(NewFile { path, file }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    NewFile::clear(&path, is_left)?
                }
                Err(e) => return Err(e),
            }
        }
        Err(busy())
    }

    /// Removes the file that a save left at `path` when it was stopped. What is
    /// being written or is not of a save is refused.
    fn clear(path: &Path, is_left: IsLeft) -> io::Result<()> {
        let clear = || {
            if !fs::symlink_metadata(path)?.is_file() {
                return Err(io::Error::other("this is not a file"));
            }
            let left = fs::File::options().read(true).write(true).open(path)?;
            own(&left, SOON)?;
            if !is_left(&left)? {
                return Err(io::Error::other("this file is not of a save"));
            }
            match is_at(&left, path)? {
                true => fs::remove_file(path),
                false => Ok(()),
            }
        };
        clear().or_else(|e| match e.kind() {
            // Another save was there first.
            io::ErrorKind::NotFound => Ok(()),
            io::ErrorKind::WouldBlock => Err(e),
            kind => {
                let place = path.display();
                let problem = format!("{place}, where the new file is written first: {e}");
                Err(io::Error::new(kind, problem))
            }
        })
    }

    /// Keeps the file, once it is written, from other saves for as long as it
    /// is open. Where one has put its own in its place, this is refused.
    pub(crate) fn own(&self) -> io::Result<()> {
        // A program that is being started here shares the lock until it runs.
        own(&self.file, Duration::from_secs(5))?;
        match is_at(&self.file, &self.path)? {
            true => Ok(()),
            false => Err(busy()),
        }
    }
}

/// Has the new file at `target` still be the one there after a power cut. The
/// save is done without that, and not every file system can do it.
#[cfg(unix)]
pub(crate) fn sync_names_beside(target: &Path) {
    let folder = Path::new(".").join(target.parent().unwrap_or(Path::new("")));
    let _ = fs::File::open(folder).and_then(|folder| folder.sync_all());
}

#[cfg(not(unix))]
pub(crate) fn sync_names_beside(_: &Path) {}

/// Whether `file` is the one at `path`, where another can have come since it
/// was opened.
pub(crate) fn is_at(file: &fs::File, path: &Path) -> io::Result<bool> {
    match fs::metadata(path) {
        Ok(found) => Ok(which(&file.metadata()?) == which(&found)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// What a file that is open shares with no other.
#[cfg(unix)]
fn which(file: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (file.dev(), file.ino())
}

/// What a new file does not share with the one it replaces. A number for each
/// file is not to be had everywhere.
#[cfg(not(unix))]
fn which(file: &fs::Metadata) -> (u64, Option<std::time::SystemTime>) {
    (file.len(), file.modified().ok())
}

pub(crate) fn busy() -> io::Error {
    let kind = io::ErrorKind::WouldBlock;
    io::Error::new(kind, "another program is writing the file")
}

/// Has no other program write `file` for as long as it is open, if the file
/// system has locks. Where one is writing it, it is refused.
pub(crate) fn hold(file: &fs::File) -> io::Result<()> {
    locked(SOON, || file.try_lock_shared()).map(|_| ())
}

/// Has no other save touch `file` for as long as it is open, and returns
/// whether the file system has locks for that. Where one is writing it for
/// longer than `patience`, it is refused.
pub(crate) fn own(file: &fs::File, patience: Duration) -> io::Result<bool> {
    locked(patience, || file.try_lock())
}

fn locked(patience: Duration, lock: impl Fn() -> Result<(), fs::TryLockError>) -> io::Result<bool> {
    let begun = Instant::now();
    loop {
        match lock() {
            Ok(()) => return Ok(true),
            Err(fs::TryLockError::Error(_)) => return Ok(false),
            Err(fs::TryLockError::WouldBlock) if begun.elapsed() > patience => return Err(busy()),
            Err(fs::TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
        }
    }
}
