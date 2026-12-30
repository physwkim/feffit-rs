//! A new file that takes the name of an old one in one step, once it is whole.
//! It is behind the feature `hdf5`, as [`project::save`](crate::project::save) is.
//!
//! Until then the [`NewFile`] is a hidden one in the same folder, and the old one
//! is as it was at every moment. Its lock says who may write to the name: of
//! two programs that write so to one place at a time, one is refused. A program
//! that is stopped leaves the hidden file, which the next to write there removes.
//! Whether the old file may be replaced is for the caller to say.

#[cfg(unix)]
mod access;

use std::ffi::{OsStr, OsString};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{fs, io, thread};

/// Who may open a file is for its folder to say here.
#[cfg(not(unix))]
mod access {
    use std::fs::OpenOptions;
    use std::path::Path;

    pub(super) fn private(_: &mut OpenOptions) {}

    pub(super) fn share(_: &Path, _: &Path) -> Option<String> {
        None
    }
}

/// How long a lock can still be there that was only just given back.
pub(crate) const SOON: Duration = Duration::from_millis(100);

/// `path`, or what it leads to where it is a symbolic link, whether or not
/// there is a file yet.
pub fn followed(path: &Path) -> io::Result<PathBuf> {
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

/// A file that is to take the name `target`. Every one for that name has the
/// same hidden name, so that no more than one is ever left there, and none for
/// another name has it. Dropped before it took its place, it is removed.
pub struct NewFile {
    target: PathBuf,
    path: PathBuf,
    file: fs::File,
    owned: bool,
}

impl NewFile {
    /// An empty file in the folder of `target`, which is no symbolic link (see
    /// [`followed`]): only within one folder does a rename replace a file in one
    /// step. Where it `replaces` a file, nobody else may open it until
    /// [`share`](NewFile::share).
    ///
    /// A file that has its name is removed if it `is_left` of a program that was
    /// stopped. If another program has the lock of that file, and keeps it for
    /// longer than `patience`, this is refused as [`io::ErrorKind::WouldBlock`].
    pub fn beside(
        target: &Path,
        replaces: bool,
        patience: Duration,
        is_left: IsLeft,
    ) -> io::Result<NewFile> {
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        if replaces {
            access::private(&mut options);
        }
        let make = |name| -> io::Result<NewFile> {
            let path = target.with_file_name(name);
            Ok(NewFile {
                file: NewFile::at(&path, &options, patience, is_left)?,
                target: target.to_path_buf(),
                path,
                owned: false,
            })
        };
        let name = target.file_name().unwrap_or_default();
        let mut whole = OsString::from(".");
        whole.push(name);
        whole.push(".saving");
        match make(whole) {
            // `name` can be as long as the system allows without the rest.
            Err(e) if e.kind() == io::ErrorKind::InvalidFilename => {
                make(NewFile::short(name).into())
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

    fn at(
        path: &Path,
        options: &fs::OpenOptions,
        patience: Duration,
        is_left: IsLeft,
    ) -> io::Result<fs::File> {
        for _ in 0..10 {
            match settled(path, || options.open(path)) {
                // Of a folder there Windows says that access is denied.
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists || path.is_dir() => {
                    NewFile::clear(path, patience, is_left)?
                }
                made => return made,
            }
        }
        Err(busy())
    }

    /// Removes the file that a program left at `path` when it was stopped. What
    /// is being written or is something else is refused.
    fn clear(path: &Path, patience: Duration, is_left: IsLeft) -> io::Result<()> {
        let clear = || {
            if !fs::symlink_metadata(path)?.is_file() {
                return Err(io::Error::other("this is not a file"));
            }
            let left = fs::File::options().read(true).write(true).open(path)?;
            own(&left, patience)?;
            if !is_left(&left)? {
                return Err(io::Error::other("this file is not of a save"));
            }
            match is_at(&left, path)? {
                true => fs::remove_file(path),
                false => Ok(()),
            }
        };
        settled(path, clear).or_else(|e| match e.kind() {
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

    /// Where it is until it takes its place.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn file(&self) -> &fs::File {
        &self.file
    }

    /// Keeps the hidden name from every other program for as long as this is
    /// there, where the file system has locks. If another one has it by now, or
    /// keeps the lock for longer than `patience`, this is refused as
    /// [`io::ErrorKind::WouldBlock`].
    pub fn own(&mut self, patience: Duration) -> io::Result<()> {
        own(&self.file, patience)?;
        self.owned = is_at(&self.file, &self.path)?;
        match self.owned {
            true => Ok(()),
            false => Err(busy()),
        }
    }

    /// Writes `content` to its end. An error that Linux tells only when a file is
    /// closed, as it can where the disk is another machine's, is returned too. It
    /// does not wait for the disk.
    pub fn write(&self, content: &[u8]) -> io::Result<()> {
        (&self.file).write_all(content)?;
        closed(&self.file)
    }

    /// Opens it to those the file at its target is open to, as far as the system
    /// lets it, and to nobody else. Returns what to say where it does not.
    pub fn share(&self) -> Option<String> {
        access::share(&self.path, &self.target)
    }

    /// Has it be the file at its target, in place of one that is there. It keeps
    /// its lock. Not every system replaces a file that is open.
    pub fn take_place(&self) -> io::Result<()> {
        fs::rename(&self.path, &self.target)
    }
}

impl Drop for NewFile {
    fn drop(&mut self) {
        // Another program can be about to clear it and to make its own there.
        let owned = self.owned || self.own(Duration::ZERO).is_ok();
        if owned && is_at(&self.file, &self.path).unwrap_or(false) {
            let _ = fs::remove_file(&self.path);
        }
        // A program that is being started here has the file open until it runs.
        let _ = self.file.unlock();
    }
}

/// Puts a file that `write` writes in the place of the one at `path`, or at the
/// end of the link that is there, and returns what `seen` says of it and what
/// to say where it is not open to those the old one was open to. Where this
/// fails, the old one is as it was and nothing is left beside it.
///
/// `may_go` is asked before the writing and again after it, with the place
/// `path` leads to and the old file there, which no other program writes until
/// then, if the file system has locks.
pub(crate) fn replace<T, E: From<io::Error>>(
    path: &Path,
    is_left: IsLeft,
    may_go: impl Fn(&Path, &fs::File) -> Result<(), E>,
    write: impl FnOnce(&NewFile) -> Result<(), E>,
    seen: impl FnOnce(&fs::File) -> io::Result<T>,
) -> Result<(T, Option<String>), E> {
    let target = followed(path)?;
    let before = replaceable(&target, &may_go)?;
    let mut new = NewFile::beside(&target, before.is_some(), SOON, is_left)?;
    let written = write(&new);
    // From here on no other save takes its place. A program that is being started
    // here shares the lock until it runs.
    if let Err(lost) = new.own(Duration::from_secs(5)) {
        return written.and(Err(lost.into()));
    }
    let arrived = written.and_then(|()| {
        let seen = seen(new.file())?;
        // Another save can have been first, and not every program knows locks.
        let old = replaceable(&target, &may_go)?;
        let note = old.as_ref().and_then(|_| new.share());
        drop((before, old));
        new.take_place()?;
        Ok((seen, note))
    });
    drop(new);
    if arrived.is_ok() {
        // The disk can take its time: others may open the file by now.
        sync_names_beside(&target);
    }
    arrived
}

/// The file at `target`, if there is one, once it `may_go`. No other program
/// writes it for as long as it is open, if the file system has locks.
fn replaceable<E: From<io::Error>>(
    target: &Path,
    may_go: impl Fn(&Path, &fs::File) -> Result<(), E>,
) -> Result<Option<fs::File>, E> {
    // Only the folder has to allow a rename: ask the file as well.
    let open = |()| fs::File::options().read(true).write(true).open(target);
    let old = match is_regular(target).and_then(open) {
        Ok(old) => old,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    hold(&old)?;
    may_go(target, &old)?;
    match is_at(&old, target)? {
        true => Ok(Some(old)),
        false => Err(busy().into()),
    }
}

/// Refuses what is not a regular file, such as a named pipe, where opening can
/// wait for ever.
pub(crate) fn is_regular(path: &Path) -> io::Result<()> {
    match fs::metadata(path)?.is_file() {
        true => Ok(()),
        false => Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file")),
    }
}

/// What the system says of `file` at a close, which a [`fs::File`] does not tell.
#[cfg(target_os = "linux")]
fn closed(file: &fs::File) -> io::Result<()> {
    use std::os::fd::IntoRawFd as _;
    Ok(rustix::io::retry_on_intr(|| {
        let another = rustix::io::fcntl_dupfd_cloexec(file, 0)?.into_raw_fd();
        // SAFETY: nothing else has this descriptor.
        unsafe { rustix::io::try_close(another) }
    })?)
}

#[cfg(not(target_os = "linux"))]
fn closed(_: &fs::File) -> io::Result<()> {
    Ok(())
}

/// Has the new file at `target` still be the one there after a power cut. The
/// save is done without that, and not every file system can do it.
#[cfg(unix)]
fn sync_names_beside(target: &Path) {
    let folder = Path::new(".").join(target.parent().unwrap_or(Path::new("")));
    let _ = fs::File::open(folder).and_then(|folder| folder.sync_all());
}

#[cfg(not(unix))]
fn sync_names_beside(_: &Path) {}

/// Whether `file` is the one at `path`, where another can have come since it
/// was opened.
pub fn is_at(file: &fs::File, path: &Path) -> io::Result<bool> {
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

/// What `look` says of the hidden file at `path`. While another program is
/// removing the one there, Windows says that access is denied, as it does where
/// that is to stay so.
fn settled<T>(path: &Path, look: impl Fn() -> io::Result<T>) -> io::Result<T> {
    let is_passing = |e: &io::Error| {
        cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied && !path.is_dir()
    };
    // `look` itself can wait for a lock.
    let mut denied = None;
    loop {
        match look() {
            Err(e)
                if is_passing(&e) && denied.get_or_insert_with(Instant::now).elapsed() <= SOON =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            settled => return settled,
        }
    }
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
