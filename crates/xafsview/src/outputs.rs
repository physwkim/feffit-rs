//! The name and the write of every file XAFSView puts on disk. A path the user
//! named is written as it is ([`write_named`], [`Outputs::write_typed`]). Under
//! a name of XAFSView's own choosing ([`Outputs::place`]) a file is replaced
//! only when it is ours to replace; anything else keeps its name and the output
//! takes the first free `_2`, `_3`, …. A program that names its files itself
//! runs in a folder of its own first ([`run_into`]).

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};

use feffit::xasdata::XasGroup;

use crate::chi_io::{XMU_COLUMNS, XMU_SOURCE, provenance_identity};
use crate::feffit_batch::{ITEMS_GROUP, ITEMS_TITLE, items_row_label};

/// The files one kind of result goes to, `<stem><suffix>` each. They share one
/// stem, so a name taken by a file of one suffix is taken for all.
pub(crate) struct Outputs<const N: usize> {
    /// The stem of a result without a name.
    pub(crate) blank: &'static str,
    pub(crate) suffixes: [&'static str; N],
}

/// AUTOBK's χ(k), χ(R), μ₀(E) and μ₀−μ in k.
pub(crate) const CHI: Outputs<4> = Outputs {
    blank: "chi",
    suffixes: ["k.chi", "r.chi", "e.bkg", "k.bkg"],
};
/// FEFFIT's data, then model, in k, R and q.
pub(crate) const FEFFIT: Outputs<6> = Outputs {
    blank: "feffit",
    suffixes: ["k.dat", "r.dat", "q.dat", "k.fit", "r.fit", "q.fit"],
};
/// The μ(E) built from a scan.
pub(crate) const XMU: Outputs<1> = Outputs {
    blank: "group",
    suffixes: [".xmu"],
};

/// The batch window's Save Items, one file per item.
pub(crate) const SAVE_ITEMS: Outputs<8> = Outputs {
    blank: "save_items",
    suffixes: [
        "_e0.txt",
        "_delr.txt",
        "_n.txt",
        "_sigma2.txt",
        "_third.txt",
        "_fourth.txt",
        "_ei.txt",
        "_reff_delr.txt",
    ],
};

/// `text` as one file name in a folder. The folders are shared between systems,
/// so what Windows refuses is replaced on each. Nothing is left of dots alone.
pub(crate) fn plain_name(text: &str) -> String {
    let plain = |c: char| {
        if c.is_control() || r#"/\<>:"|?*"#.contains(c) {
            '_'
        } else {
            c
        }
    };
    let name: String = text.trim().chars().map(plain).collect();
    let name = name.trim_end_matches(['.', ' ']);
    if is_device(name) {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

/// Whether Windows opens a device under `name`, whatever its extension.
fn is_device(name: &str) -> bool {
    const PORTS: [&str; 12] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "¹", "²", "³"];
    let first = name.split('.').next().unwrap_or_default();
    let first = first.trim_end().to_uppercase();
    let port = ["COM", "LPT"].iter().find_map(|of| first.strip_prefix(of));
    ["CON", "PRN", "AUX", "NUL"].contains(&first.as_str())
        || port.is_some_and(|number| PORTS.contains(&number))
}

/// What the names of a set's files start with: a [`plain_name`] by itself.
#[derive(Debug, PartialEq)]
pub(crate) struct Stem(String);

impl Stem {
    fn of(text: &str) -> Option<Self> {
        Some(plain_name(text))
            .filter(|name| !name.is_empty())
            .map(Self)
    }

    /// The stem of a file name the user typed, which is taken as it is or
    /// refused.
    pub(crate) fn typed(name: &str) -> Result<Self, String> {
        let plain = plain_name(name);
        let stem = Path::new(&plain).file_stem();
        match stem.and_then(|stem| Self::of(&stem.to_string_lossy())) {
            Some(stem) if plain == name.trim().trim_end_matches(['.', ' ']) => Ok(stem),
            Some(_) => Err(format!(
                "\"{name}\" is not a file name; \"{plain}\" would be one"
            )),
            None => Err(format!("\"{name}\" is not a file name")),
        }
    }

    fn numbered(&self, n: u32) -> Self {
        Self(numbered(&self.0, n))
    }
}

/// What a set of files is written for, as the files themselves tell it.
pub(crate) enum Owner {
    /// The group's [`provenance_identity`], which its files start with.
    Group(String),
    /// The name of the scan a `.xmu` was built from.
    Scan(Option<String>),
    /// The groups of a Save Items table: the label of each one's row and the
    /// header line that names it.
    Table(Vec<(String, String)>),
}

impl Owner {
    /// Whether the file at `path` was written for this owner. One that cannot be
    /// read was not.
    fn wrote(&self, path: &Path) -> bool {
        let Ok(file) = File::open(path) else {
            return false;
        };
        match self {
            Self::Group(identity) => {
                let mut head = Vec::new();
                file.take(identity.len() as u64)
                    .read_to_end(&mut head)
                    .is_ok_and(|_| head == identity.as_bytes())
            }
            Self::Scan(scan) => {
                let head: Result<Vec<String>, _> =
                    BufReader::new(file).lines().skip(1).take(2).collect();
                match head.unwrap_or_default().as_slice() {
                    // XAFSView 0.4.1 and older recorded no scan: a file of
                    // theirs is replaced, as they did.
                    [columns, ..] if columns == XMU_COLUMNS => true,
                    [from, columns] if columns == XMU_COLUMNS => {
                        scan.is_some() && from.strip_prefix(XMU_SOURCE) == scan.as_deref()
                    }
                    _ => false,
                }
            }
            // Every row of it is written anew, so no other group's is lost.
            Self::Table(groups) => {
                let Ok(text) = io::read_to_string(file) else {
                    return false;
                };
                let named = |start| text.lines().filter(move |line| line.starts_with(start));
                let mut told = named(ITEMS_GROUP).peekable();
                let mut rows = named("  ").peekable();
                text.starts_with(ITEMS_TITLE)
                    && if told.peek().is_some() {
                        told.all(|line| groups.iter().any(|(_, own)| own == line))
                    } else {
                        // XAFSView 0.4.1 and older named the groups by their
                        // rows alone.
                        rows.peek().is_some()
                            && rows.all(|row| {
                                let of = |(label, _): &(String, String)| {
                                    row.starts_with(&items_row_label(label))
                                };
                                groups.iter().any(of)
                            })
                    }
            }
        }
    }
}

/// The files the session's groups were read from, which no output replaces.
pub(crate) struct Sources(HashSet<PathBuf>);

impl Sources {
    pub(crate) fn of(groups: &[XasGroup]) -> Self {
        let paths = groups.iter().filter_map(|g| g.filename.as_deref());
        Self(paths.filter_map(|p| p.canonicalize().ok()).collect())
    }

    fn hold(&self, path: &Path) -> bool {
        path.canonicalize().is_ok_and(|p| self.0.contains(&p))
    }
}

/// Where one set of files goes: a stem at which every one of them is free.
pub(crate) struct Place<const N: usize> {
    stem: Stem,
    paths: [PathBuf; N],
    owner: Owner,
}

/// The files a write put on disk, and each one it did not with the reason.
#[derive(Default)]
pub(crate) struct Written {
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) failed: Vec<String>,
}

impl Written {
    pub(crate) fn add(&mut self, other: Self) {
        self.paths.extend(other.paths);
        self.failed.extend(other.failed);
    }

    /// The paths of a set of which every file was written, else the first reason.
    pub(crate) fn whole(self) -> Result<Vec<PathBuf>, String> {
        self.failed.into_iter().next().map_or(Ok(self.paths), Err)
    }
}

impl<const N: usize> Outputs<N> {
    /// Where the files of each of the session's `groups` go, in order, each
    /// under its label in its folder `dir`. No two share a name, compared
    /// without case as Windows and macOS compare file names. A writer of some of
    /// the groups still places them among all, or it takes the name of one it
    /// left out.
    pub(crate) fn session_places(
        &self,
        groups: &[XasGroup],
        dir: impl Fn(&XasGroup) -> PathBuf,
    ) -> Vec<Place<N>> {
        let sources = Sources::of(groups);
        let mut used = HashSet::new();
        groups
            .iter()
            .map(|g| {
                self.first_free(
                    &sources,
                    &g.label,
                    dir(g),
                    Owner::Group(provenance_identity(g)),
                    |stem| used.insert(stem.0.to_lowercase()),
                )
            })
            .collect()
    }

    /// Where the files of what is called `label` go in `dir`, written for
    /// `owner`.
    pub(crate) fn place(
        &self,
        sources: &Sources,
        label: &str,
        dir: PathBuf,
        owner: Owner,
    ) -> Place<N> {
        self.first_free(sources, label, dir, owner, |_| true)
    }

    /// `take` claims a stem that is free on disk, and says whether it could.
    fn first_free(
        &self,
        sources: &Sources,
        label: &str,
        dir: PathBuf,
        owner: Owner,
        mut take: impl FnMut(&Stem) -> bool,
    ) -> Place<N> {
        // A path that cannot be looked at is left to the write, which says why.
        let free = |path: &Path| {
            path.symlink_metadata().is_err() || (owner.wrote(path) && !sources.hold(path))
        };
        let base = Stem::of(label).unwrap_or_else(|| Stem(self.blank.to_owned()));
        let mut n = 1;
        loop {
            let stem = base.numbered(n);
            let paths = self.paths(&dir, &stem);
            if paths.iter().all(|path| free(path)) && take(&stem) {
                return Place { stem, paths, owner };
            }
            n += 1;
        }
    }

    fn paths(&self, dir: &Path, Stem(stem): &Stem) -> [PathBuf; N] {
        self.suffixes
            .map(|suffix| dir.join(format!("{stem}{suffix}")))
    }

    /// Write the files of a `stem` the user typed, over whatever has the names.
    pub(crate) fn write_typed(
        &self,
        dir: &Path,
        stem: &Stem,
        contents: [Option<String>; N],
    ) -> Written {
        write_set(&self.paths(dir, stem), contents, write_named)
    }
}

impl<const N: usize> Place<N> {
    pub(crate) fn stem(&self) -> &str {
        &self.stem.0
    }

    /// Write the files of the set that have contents, in the order of its
    /// suffixes.
    pub(crate) fn write(&self, contents: [Option<String>; N]) -> Written {
        write_set(&self.paths, contents, |path, content| {
            let mut file = match File::create_new(path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && self.owner.wrote(path) => {
                    File::create(path)
                }
                file => file,
            }?;
            file.write_all(content.as_bytes())
        })
    }
}

fn numbered(base: &str, n: u32) -> String {
    if n == 1 {
        base.to_owned()
    } else {
        format!("{base}_{n}")
    }
}

/// Run `work` in an empty folder, then put every file it left there in `dir` or,
/// where one of the names is another file's, in the first of `<name>_2`,
/// `<name>_3`, … in `dir` where none is. Its files carry no mark of the run they
/// come from, so a file is ours only if it is the same to the byte, which makes
/// the same run again go to the same folder. Returns that folder and what `work`
/// did; files not delivered stay where they are.
pub(crate) fn run_into<T>(
    dir: &Path,
    name: &str,
    work: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<(PathBuf, T), FailedRun> {
    let made = empty_folder(name).map_err(|e| FailedRun {
        why: format!("no folder to run in: {e}"),
        left: None,
    })?;
    let ran = work(&made).and_then(|did| Ok((deliver(&made, dir, name)?, did)));
    match ran {
        Ok(ran) => {
            let _ = std::fs::remove_dir_all(&made);
            Ok(ran)
        }
        Err(why) => {
            let files = listing(&made).ok();
            let left = Some((made, files));
            Err(FailedRun { why, left })
        }
    }
}

/// Why a run failed, and the folder [`run_into`] made for it with the files the
/// run left there.
pub(crate) struct FailedRun {
    why: String,
    left: Option<(PathBuf, Option<Listing>)>,
}

type Listing = Vec<(OsString, u64, std::time::SystemTime)>;

impl FailedRun {
    /// Remove the folder, unless somebody has worked in it since.
    pub(crate) fn clear(self) {
        if let Some((folder, Some(files))) = self.left
            && listing(&folder).is_ok_and(|now| now == files)
        {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

impl std::fmt::Display for FailedRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.why)?;
        match &self.left {
            Some((folder, _)) => write!(f, " (its files are in {})", folder.display()),
            None => Ok(()),
        }
    }
}

/// The name, size and time of each file in `folder`.
fn listing(folder: &Path) -> io::Result<Listing> {
    let entry = |entry: io::Result<std::fs::DirEntry>| {
        let entry = entry?;
        let meta = entry.metadata()?;
        Ok((entry.file_name(), meta.len(), meta.modified()?))
    };
    let mut files: Listing = std::fs::read_dir(folder)?
        .map(entry)
        .collect::<io::Result<_>>()?;
    files.sort();
    Ok(files)
}

/// The folders in which [`run_into`] may have put a run, in the order it tries
/// them.
pub(crate) fn run_folders(dir: &Path, name: &str) -> Vec<PathBuf> {
    let number = |entry: std::fs::DirEntry| {
        let entry = entry.file_name();
        let number = entry.to_str()?.strip_prefix(name)?.strip_prefix('_')?;
        number.parse().ok().filter(|&n| n > 1)
    };
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut numbers: Vec<u32> = entries.filter_map(number).collect();
    numbers.push(1);
    numbers.sort_unstable();
    let folder = |n| run_folder(dir, name, n);
    numbers.into_iter().map(folder).collect()
}

fn run_folder(dir: &Path, name: &str, n: u32) -> PathBuf {
    if n == 1 {
        dir.to_path_buf()
    } else {
        dir.join(numbered(name, n))
    }
}

fn empty_folder(name: &str) -> io::Result<PathBuf> {
    let base = format!("xafsview_{name}_{}", std::process::id());
    let mut n = 1;
    loop {
        let folder = std::env::temp_dir().join(numbered(&base, n));
        match std::fs::create_dir(&folder) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            made => return made.map(|()| folder),
        }
    }
}

fn deliver(made: &Path, dir: &Path, name: &str) -> Result<PathBuf, String> {
    let read = |entry: io::Result<std::fs::DirEntry>| {
        let entry = entry?;
        Ok((entry.file_name(), std::fs::read(entry.path())?))
    };
    let files: Vec<(OsString, Vec<u8>)> = std::fs::read_dir(made)
        .and_then(|entries| entries.map(read).collect())
        .map_err(|e| format!("read {}: {e}", made.display()))?;
    let there = |path: &Path, content: &[u8]| {
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.len() == content.len() as u64)
            && std::fs::read(path).is_ok_and(|now| now == content)
    };
    let mut n = 1;
    let folder = loop {
        let folder = run_folder(dir, name, n);
        let free = |path: &Path| path.symlink_metadata().is_err();
        if (free(&folder) || folder.is_dir())
            && files.iter().all(|(file, content)| {
                let path = folder.join(file);
                free(&path) || there(&path, content)
            })
        {
            break folder;
        }
        n += 1;
    };
    std::fs::create_dir_all(&folder).map_err(|e| format!("create {}: {e}", folder.display()))?;
    for (file, content) in files {
        let path = folder.join(file);
        if !there(&path, &content) {
            File::create_new(&path)
                .and_then(|mut file| file.write_all(&content))
                .map_err(|e| format!("write {}: {e}", path.display()))?;
        }
    }
    Ok(folder)
}

/// Write to a path the user named, in a folder that exists: a Save dialog's or
/// an MCP argument's.
pub(crate) fn write_named(path: &Path, content: &str) -> io::Result<()> {
    std::fs::write(path, content)
}

/// An error where [`write_named`] can write no file: in a folder that does not
/// exist, or in place of a folder.
pub(crate) fn check_named(path: &Path) -> Result<(), String> {
    let shown = path.display();
    if path.is_dir() {
        return Err(format!("{shown}: this is a folder"));
    }
    match path.parent() {
        Some(dir) if dir.as_os_str().is_empty() || dir.is_dir() => Ok(()),
        Some(dir) => Err(format!("{shown}: no folder {}", dir.display())),
        None => Err("names no file".to_owned()),
    }
}

/// A configured output folder that is missing is made on demand.
fn write_set<const N: usize>(
    paths: &[PathBuf; N],
    contents: [Option<String>; N],
    write: impl Fn(&Path, &str) -> io::Result<()>,
) -> Written {
    let mut written = Written::default();
    for (path, content) in paths.iter().zip(contents) {
        let Some(content) = content else { continue };
        let folder = path.parent().map_or(Ok(()), std::fs::create_dir_all);
        match folder.and_then(|()| write(path, &content)) {
            Ok(()) => written.paths.push(path.clone()),
            Err(e) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                written.failed.push(format!("{name}: {e}"));
            }
        }
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stems<const N: usize>(places: &[Place<N>]) -> Vec<&str> {
        places.iter().map(Place::stem).collect()
    }

    #[test]
    fn session_places_never_repeat_a_file_name() {
        let groups = ["a", "a", "A", "a_2", "", " ", "chi"]
            .map(|label| XasGroup::from_chi(label, Vec::new(), Vec::new()));
        assert_eq!(
            stems(&CHI.session_places(&groups, |_| "absent".into())),
            ["a", "a_2", "A_3", "a_2_2", "chi", "chi_2", "chi_3"]
        );
    }

    #[test]
    fn session_places_never_name_a_file_a_group_was_read_from() {
        let dir = std::env::temp_dir().join(format!("xafsview_places_{}", std::process::id()));
        let read = |label: &str, path: &str| {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            let mut g = XasGroup::from_chi(label, Vec::new(), Vec::new());
            g.filename = Some(path);
            g
        };
        let groups = [
            read("a", "in/a.dat"),
            read("ak", "out/ak.chi"),
            read("b", "in/bk.chi"),
            read("c", "out/c_2e.bkg"),
            read("c", "out/ck.dat"),
        ];
        let out = |_: &XasGroup| dir.join("in/../out");
        assert_eq!(
            stems(&CHI.session_places(&groups, out)),
            ["a_2", "ak", "b", "c", "c_3"]
        );
        assert_eq!(
            stems(&FEFFIT.session_places(&groups, out)),
            ["a", "ak", "b", "c_2", "c_3"]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A write anywhere else would not ask whose file it replaces, nor would a
    /// name made up elsewhere have to be a [`plain_name`].
    #[test]
    fn no_other_module_writes_a_file() {
        const WRITES: [&str; 8] = [
            "fs::write",
            "fs::copy",
            "fs::rename",
            "fs::hard_link",
            "File::create",
            "File::options",
            "OpenOptions",
            "set_file_name(format!",
        ];
        fn scan(dir: &Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    scan(&path, found);
                    continue;
                }
                if path.ends_with("src/outputs.rs") || path.ends_with("app/ui_tests.rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let code = text.split("#[cfg(test)]\nmod ").next().unwrap();
                for (i, line) in code.lines().enumerate() {
                    if WRITES.iter().any(|write| line.contains(write)) {
                        found.push(format!("{}:{}: {line}", path.display(), i + 1));
                    }
                }
            }
        }
        let mut found = Vec::new();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        scan(&src, &mut found);
        assert!(found.is_empty(), "{found:#?}");
    }

    #[test]
    fn a_missing_output_folder_is_created() {
        let root = std::env::temp_dir().join(format!("xafsview_missing_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (dir, typed) in [("Feffit/own", false), ("Autobk/typed", true)] {
            let dir = root.join(dir);
            let content = [Some("e mu\n".to_owned())];
            let written = if typed {
                XMU.write_typed(&dir, &Stem::typed("out.xmu").unwrap(), content)
            } else {
                let sources = Sources::of(&[]);
                XMU.place(&sources, "out", dir.clone(), Owner::Scan(None))
                    .write(content)
            };
            assert_eq!(written.whole(), Ok(vec![dir.join("out.xmu")]));
            assert_eq!(
                std::fs::read_to_string(dir.join("out.xmu")).unwrap(),
                "e mu\n"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
