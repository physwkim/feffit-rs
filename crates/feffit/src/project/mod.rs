//! A project file: one HDF5 file that holds the work of a session.
//!
//! [`save`] and [`open`] take and give the content as a [`Group`], a tree in
//! memory. [`put`] and [`take`] turn a value into a part of the tree and back,
//! [`put_groups`] and [`take_groups`] the spectra. The file is written whole
//! beside the old one and then takes its place, and it is read whole and
//! closed, so that nothing keeps it open.

#[cfg(unix)]
mod access;
mod analyses;
mod file;
mod fits;
mod groups;
mod plot;
mod record;
mod tree;

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

pub use crate::record;
pub use file::FileState;
pub use groups::{put_groups, take_groups};
pub use record::{Field, Number, PlaceInList, Record, Stored, put, take};
pub use tree::{Attribute, Attributes, Data, Grid, Group, Link, Member, Value};

/// The version of the layout [`save`] writes. It is 0 until the layout is
/// complete, and no later version reads a file of version 0.
pub const FORMAT_VERSION: i64 = 0;

const FORMAT: &str = "xafsview-project";

/// The attributes of the root that say what the file is. [`save`] writes them
/// and [`open`] takes them off again.
const HEAD: [&str; 6] = [
    "NX_class",
    "format",
    "format_version",
    "creator",
    "creator_version",
    "file_time",
];

type Step = fn(&mut Group) -> Result<(), ProjectError>;

/// What brings an older file to [`FORMAT_VERSION`]: `STEPS[0]` turns the
/// layout of version 1 into that of version 2, and so on.
const STEPS: &[Step] = &[];

const _: () = assert!(
    STEPS.len() as i64
        == if FORMAT_VERSION > 1 {
            FORMAT_VERSION - 1
        } else {
            0
        }
);

/// Why a project was not saved or not opened.
#[derive(Debug)]
pub enum ProjectError {
    /// The operating system would not write or read the file.
    Io(io::Error),
    /// The file is something else, for the reason given.
    NotAProject(String),
    /// The file to replace is something else, for the reason given.
    Foreign(String),
    /// The file to replace is no longer as the program knew it.
    Changed,
    /// A later version of the program wrote the file.
    Newer { version: i64, creator: String },
    /// The file is of a version from before the layout was complete.
    Trial { version: i64 },
    /// Something in the project is damaged, missing or not as it has to be.
    /// `place` is its path in the file.
    At { place: String, problem: String },
}

impl ProjectError {
    pub fn at(place: impl Into<String>, problem: impl Into<String>) -> ProjectError {
        ProjectError::At {
            place: place.into(),
            problem: problem.into(),
        }
    }
}

impl fmt::Display for ProjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProjectError::Io(e) => write!(f, "{e}"),
            ProjectError::NotAProject(why) => write!(f, "not an XAFSView project: {why}"),
            ProjectError::Foreign(why) => write!(
                f,
                "a file is there that is not an XAFSView project, and it is not replaced: {why}"
            ),
            ProjectError::Changed => f.write_str(
                "another program has changed the file since it was last read or saved, \
                 and it is not replaced",
            ),
            ProjectError::Newer { version, creator } => write!(
                f,
                "the project has format version {version}, written by {creator}; \
                 this program reads up to version {FORMAT_VERSION}"
            ),
            ProjectError::Trial { version } => write!(
                f,
                "the project has format version {version}, from before the format was \
                 complete; this program reads version {FORMAT_VERSION}"
            ),
            ProjectError::At { place, problem } => write!(f, "{place}: {problem}"),
        }
    }
}

impl std::error::Error for ProjectError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ProjectError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for ProjectError {
    fn from(e: io::Error) -> ProjectError {
        ProjectError::Io(e)
    }
}

/// Writes `root` to the file at `path`, for the program `creator` of version
/// `creator_version`. An older file there is replaced only by a complete new
/// one: when this fails, it is as it was and nothing else is left beside it.
/// One that another program is writing is not replaced, and neither is one that
/// is no project, unless it is empty; that is [`ProjectError::Foreign`]. A project
/// that [`open`] refuses, of a later version or damaged, is replaced as long as
/// its root says what it is.
///
/// `expected` is the state in which the last [`open`] or save here left the file
/// at `path`. One that holds anything else by now is not replaced, which is
/// [`ProjectError::Changed`]; one that is gone is no hindrance. Without it,
/// whatever project is there is replaced.
///
/// The new file is a hidden one in the same folder until it is complete. A
/// program that is stopped while it writes leaves that one, and the next save
/// removes it. Of two saves to one place at a time the later one is refused,
/// or, on a file system without locks, the earlier one when it is done.
///
/// A link that leads to no value and no group of `root` is refused.
/// Where `path` is a symbolic link, the file it leads to is the one replaced.
///
/// The new file is open to those the old one was open to. Where the system does
/// not let it be, it is open to fewer, and the text returned beside its state
/// says so.
pub fn save(
    path: impl AsRef<Path>,
    root: &Group,
    creator: &str,
    creator_version: &str,
    expected: Option<FileState>,
) -> Result<(FileState, Option<String>), ProjectError> {
    if let Some(name) = HEAD
        .iter()
        .find(|name| root.attributes.contains_key(**name))
    {
        return Err(ProjectError::at(
            format!("/@{name}"),
            "is written by the saving itself",
        ));
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let text = |s: &str| Attribute::Text(s.to_owned());
    let head: Attributes = HEAD
        .into_iter()
        .map(str::to_owned)
        .zip([
            text("NXroot"),
            text(FORMAT),
            Attribute::Whole(FORMAT_VERSION),
            text(creator),
            text(creator_version),
            text(&utc(now)),
        ])
        .collect();
    let target = followed(path.as_ref())?;
    let before = replaceable(&target, expected)?;
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    if before.is_some() {
        access::private(&mut options);
    }
    let new = New::beside(&target, &options)?;
    let written = file::write(&new.path, &new.file, &head, root);
    // From here on no other save takes its place.
    if let Err(lost) = new.own() {
        return written.and(Err(lost.into()));
    }
    let arrived = written.and_then(|()| {
        let state = FileState::of(&new.file)?;
        // Another save can have been first, and not every program knows locks.
        let old = replaceable(&target, expected)?;
        let note = match old {
            Some(_) => access::share(&new.path, &target),
            None => None,
        };
        // Not every system replaces a file that is open.
        drop((before, old));
        fs::rename(&new.path, &target)?;
        Ok((state, note))
    });
    if arrived.is_err() {
        let _ = fs::remove_file(&new.path);
    } else {
        // The disk can take its time: others may open the file by now.
        drop(new);
        sync_names_beside(&target);
    }
    arrived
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

/// The file at `target`, if there is one, once a project may take its place: one
/// as `expected` or, without that, any project. No other program writes it for as
/// long as it is open, if the file system has locks.
fn replaceable(
    target: &Path,
    expected: Option<FileState>,
) -> Result<Option<fs::File>, ProjectError> {
    // Only the folder has to allow a rename: ask the file as well.
    let open = |()| fs::File::options().read(true).write(true).open(target);
    let old = match file::is_regular(target).and_then(open) {
        Ok(old) => old,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    file::hold(&old)?;
    let is_known = expected.map_or(Ok(false), |state| state.is_of(&old))?;
    if !is_known {
        if old.metadata()?.len() > 0 {
            let file = file::Project::open(target);
            let is_ours = file.and_then(|file| is_project(&file.head(&HEAD)));
            is_ours.map_err(|e| match e {
                ProjectError::NotAProject(why) => ProjectError::Foreign(why),
                e => e,
            })?;
        }
        if expected.is_some() {
            return Err(ProjectError::Changed);
        }
    }
    match file::is_at(&old, target)? {
        true => Ok(Some(old)),
        false => Err(file::busy().into()),
    }
}

/// Reads the project at `path` whole and closes the file. The state is the one
/// [`save`] asks for.
pub fn open(path: impl AsRef<Path>) -> Result<(Group, FileState), ProjectError> {
    let mut file = file::Project::open(path.as_ref())?;
    let version = version(&file.head(&HEAD), FORMAT_VERSION)?;
    let state = file.state()?;
    let mut root = file.read()?;
    root.attributes
        .retain(|name, _| !HEAD.contains(&name.as_str()));
    upgrade(&mut root, version, STEPS)?;
    Ok((root, state))
}

/// The attributes `names` at the root of the project at `path`, without a look
/// at the rest of it: a file that [`open`] refuses only for its content is not
/// refused here. A name that is not there or cannot be read is left out.
pub fn head(path: impl AsRef<Path>, names: &[&str]) -> Result<Attributes, ProjectError> {
    let file = file::Project::open(path.as_ref())?;
    version(&file.head(&HEAD), FORMAT_VERSION)?;
    Ok(file.head(names))
}

/// Brings `root` from the layout of `version` to that after the last of `steps`.
fn upgrade(root: &mut Group, version: i64, steps: &[Step]) -> Result<(), ProjectError> {
    let done = usize::try_from(version - 1).unwrap_or(0);
    steps.iter().skip(done).try_for_each(|step| step(root))
}

/// Refuses a file with `head` at its root that is no project of any version.
fn is_project(head: &Attributes) -> Result<(), ProjectError> {
    match head.get("format") {
        Some(Attribute::Text(format)) if format == FORMAT => Ok(()),
        _ => Err(ProjectError::NotAProject(format!(
            "it does not say that its format is {FORMAT}"
        ))),
    }
}

/// The format version of a file with `head` at its root, once it is one that
/// a program whose own is `latest` reads.
fn version(head: &Attributes, latest: i64) -> Result<i64, ProjectError> {
    is_project(head)?;
    let version = match head.get("format_version") {
        Some(&Attribute::Whole(version)) if version >= 0 => version,
        _ => {
            return Err(ProjectError::at(
                "/@format_version",
                "is not a version number",
            ));
        }
    };
    if version > latest {
        let text = |name| match head.get(name) {
            Some(Attribute::Text(text)) => Some(text.as_str()),
            _ => None,
        };
        let creator = [text("creator"), text("creator_version")];
        let creator: Vec<&str> = creator.into_iter().flatten().collect();
        return Err(ProjectError::Newer {
            version,
            creator: if creator.is_empty() {
                "another program".to_owned()
            } else {
                creator.join(" ")
            },
        });
    }
    if version == 0 && latest > 0 {
        return Err(ProjectError::Trial { version });
    }
    Ok(version)
}

/// `path`, or what it leads to where it is a symbolic link, whether or not
/// there is a file yet.
fn followed(path: &Path) -> io::Result<PathBuf> {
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

/// The new file of a save. Every save to one place gives it the same name, so
/// that no more than one is ever left there, and no save to another place does.
struct New {
    path: PathBuf,
    file: fs::File,
}

impl New {
    /// An empty file made with `options` in the folder of `target`: only within
    /// one folder does a rename replace a file in one step.
    fn beside(target: &Path, options: &fs::OpenOptions) -> io::Result<New> {
        let name = target.file_name().unwrap_or_default();
        let folder = target.parent().unwrap_or(Path::new(""));
        let mut whole = OsString::from(".");
        whole.push(name);
        whole.push(".saving");
        match New::at(folder.join(whole), options) {
            // `name` can be as long as the system allows without the rest.
            Err(e) if e.kind() == io::ErrorKind::InvalidFilename => {
                New::at(folder.join(New::short(name)), options)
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

    fn at(path: PathBuf, options: &fs::OpenOptions) -> io::Result<New> {
        for _ in 0..10 {
            match options.open(&path) {
                Ok(file) => return Ok(New { path, file }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => New::clear(&path)?,
                Err(e) => return Err(e),
            }
        }
        Err(file::busy())
    }

    /// Removes the file that a save left at `path` when it was stopped. What is
    /// being written or is not of a save is refused.
    fn clear(path: &Path) -> io::Result<()> {
        let clear = || {
            if !fs::symlink_metadata(path)?.is_file() {
                return Err(io::Error::other("this is not a file"));
            }
            let left = fs::File::options().read(true).write(true).open(path)?;
            file::own(&left, file::SOON)?;
            if !file::is_left(&left)? {
                return Err(io::Error::other("this file is not of a save"));
            }
            match file::is_at(&left, path)? {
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
    fn own(&self) -> io::Result<()> {
        // A program that is being started here shares the lock until it runs.
        file::own(&self.file, Duration::from_secs(5))?;
        match file::is_at(&self.file, &self.path)? {
            true => Ok(()),
            false => Err(file::busy()),
        }
    }
}

/// `seconds` since 1970 as ISO 8601 writes them, in UTC.
fn utc(seconds: u64) -> String {
    let (days, second) = ((seconds / 86_400) as i64, seconds % 86_400);
    // Years counted from a 1 March, which puts the leap day at their end.
    let day = days + 719_468;
    let (era, of_era) = (day / 146_097, day % 146_097);
    let year = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let date = of_year - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 {
        (month + 3, 0)
    } else {
        (month - 9, 1)
    };
    format!(
        "{:04}-{month:02}-{date:02}T{:02}:{:02}:{:02}Z",
        era * 400 + year + next,
        second / 3_600,
        second / 60 % 60,
        second % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_read_from_one_to_the_programs_own() {
        let ask = |version, latest| {
            let head = Attributes::from([
                ("format".to_owned(), Attribute::Text(FORMAT.to_owned())),
                ("format_version".to_owned(), Attribute::Whole(version)),
            ]);
            super::version(&head, latest)
        };
        for (version, latest) in [(0, 0), (1, 1), (1, 3), (3, 3)] {
            assert_eq!(ask(version, latest).unwrap(), version);
        }
        for (version, latest) in [(1, 0), (4, 3), (i64::MAX, 3)] {
            let newer = ask(version, latest).unwrap_err();
            assert!(matches!(newer, ProjectError::Newer { version: v, .. } if v == version));
        }
        for latest in [1, 3] {
            let trial = ask(0, latest).unwrap_err();
            assert!(matches!(trial, ProjectError::Trial { version: 0 }));
        }
        for version in [-1, i64::MIN] {
            let damaged = ask(version, 3).unwrap_err();
            assert!(matches!(damaged, ProjectError::At { .. }));
        }
    }

    #[test]
    fn an_older_layout_goes_through_every_later_step_in_turn() {
        fn note(root: &mut Group, step: &str) -> Result<(), ProjectError> {
            let name = format!("{}{step}", root.members.len());
            root.members.insert(name, Value::Flag(true).into());
            Ok(())
        }
        let steps: &[Step] = &[
            |root| note(root, " to 2"),
            |root| note(root, " to 3"),
            |root| note(root, " to 4"),
        ];
        for (version, taken) in [
            (1, &["0 to 2", "1 to 3", "2 to 4"][..]),
            (2, &["0 to 3", "1 to 4"]),
            (4, &[]),
        ] {
            let mut root = Group::default();
            upgrade(&mut root, version, steps).unwrap();
            assert!(
                root.members.keys().eq(taken),
                "{version}: {:?}",
                root.members
            );
        }
        let failing: &[Step] = &[|_| Err(ProjectError::at("/a", "is not there"))];
        assert!(upgrade(&mut Group::default(), 1, failing).is_err());
    }

    #[test]
    fn a_time_is_written_in_utc() {
        for (seconds, text) in [
            (0, "1970-01-01T00:00:00Z"),
            (951_782_399, "2000-02-28T23:59:59Z"),
            (951_782_400, "2000-02-29T00:00:00Z"),
            (951_868_800, "2000-03-01T00:00:00Z"),
            (1_798_761_599, "2026-12-31T23:59:59Z"),
            (4_107_542_400, "2100-03-01T00:00:00Z"),
        ] {
            assert_eq!(utc(seconds), text);
        }
    }
}
