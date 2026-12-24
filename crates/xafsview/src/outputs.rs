//! The name and the write of every file XAFSView puts on disk. A path the user
//! named is written as it is ([`write_named`], [`Outputs::write_typed`]). Under
//! a name of XAFSView's own choosing ([`Outputs::place`]) a file is replaced
//! only when it is ours to replace ([`Owner`]); anything else keeps its name and
//! the output takes the first free `_2`, `_3`, …. The files of a group that share
//! a name are those of one run ([`Places::write`]). A program that names its
//! files itself runs in a folder of its own first ([`run_into`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Read as _};
use std::path::{Path, PathBuf};

use feffit::xasdata::XasGroup;

use crate::chi_io::{NO_VALUE, XMU_COLUMNS, XMU_SOURCE, one_line, provenance_identity};
use crate::feffit_batch::{ITEMS_GROUP, ITEMS_TITLE, items_row_label};
use crate::session::Groups;

/// How the work is kept, chosen in Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Saving {
    #[default]
    Project,
    Text,
    Both,
}

impl Saving {
    pub(crate) const ALL: [Self; 3] = [Self::Project, Self::Text, Self::Both];

    /// Whether an import, a reduction and a fit write their text files unasked.
    pub(crate) fn runs_write(self) -> bool {
        self != Self::Project
    }

    /// Whether the work is to be kept in a project file, also when it is in none
    /// yet.
    pub(crate) fn keeps_project(self) -> bool {
        self != Self::Text
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Project => "HDF5 project",
            Self::Text => "Text files",
            Self::Both => "Both",
        }
    }

    /// Its name over MCP.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Text => "text",
            Self::Both => "both",
        }
    }

    pub(crate) fn named(name: &str) -> Result<Self, String> {
        let same = |saving: &Self| saving.name().eq_ignore_ascii_case(name);
        Self::ALL.into_iter().find(same).ok_or_else(|| {
            let names = Self::ALL.map(Self::name).join(", ");
            format!("unknown saving {name:?}; one of {names}")
        })
    }

    pub(crate) fn hint(self) -> String {
        let runs = if self.runs_write() {
            "An import, a reduction and a fit write their .xmu, .chi, .bkg, .dat and .fit \
             files into the folders."
        } else {
            "An import, a reduction and a fit write no file: File > Write text files writes \
             them."
        };
        let project = if self.keeps_project() {
            "Work that is in no project file is asked about before it is lost."
        } else {
            "Work is asked about before it is lost only if it was opened from a project file \
             or saved to one."
        };
        format!("{runs}\n{project}")
    }
}

/// The files one kind of result goes to, `<stem><suffix>` each. They share one
/// stem, so a name taken by a file of one suffix is taken for all.
#[derive(Clone, Copy)]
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
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Stem(String);

impl Stem {
    fn of(text: &str) -> Option<Self> {
        Some(plain_name(text))
            .filter(|name| !name.is_empty())
            .map(Self)
    }

    fn numbered(&self, n: u32) -> Self {
        Self(numbered(&self.0, n))
    }

    /// The same for two stems that Windows or macOS takes for one.
    fn folded(&self) -> String {
        let upper = self.0.chars().flat_map(char::to_uppercase);
        upper.flat_map(char::to_lowercase).collect()
    }
}

/// What a set of files is written for.
#[derive(Clone)]
pub(crate) enum Owner {
    /// The [`provenance_identity`] of a group read from a file, which its files
    /// start with and so tell in a later session too.
    Group(String),
    /// The [`made_id`] and the [`provenance_identity`] of a group without one.
    Made(u64, String),
    /// The name of the scan a `.xmu` was built from.
    Scan(Option<String>),
    /// The groups of a Save Items table.
    Table(Vec<Row>),
}

/// A group's row in a Save Items table.
#[derive(Clone)]
pub(crate) struct Row {
    pub(crate) label: String,
    /// The header line that names the group.
    pub(crate) named: String,
    pub(crate) made: Option<u64>,
}

/// The id of the group at `i` if it was read from no file. A group made alike,
/// in this session or another, has the same name in its files, so theirs are
/// told apart by [`record`] alone.
pub(crate) fn made_id(groups: &Groups, i: usize) -> Option<u64> {
    let made = groups[i].filename.is_none();
    made.then(|| groups.stamp(i).id())
}

/// Which files this process wrote for groups without a source file.
mod record {
    use std::collections::BTreeMap;
    use std::fs::File;
    use std::io::{self, Write as _};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    /// The [`made_id`](super::made_id) of each group that a file is for.
    static MADE: Mutex<BTreeMap<PathBuf, Vec<u64>>> = Mutex::new(BTreeMap::new());

    fn key(path: &Path) -> PathBuf {
        path.canonicalize().unwrap_or_else(|_| path.to_owned())
    }

    /// The made groups that the file at `path` was last written for.
    pub(super) fn made(path: &Path) -> Vec<u64> {
        let of = MADE.lock().unwrap();
        of.get(&key(path)).cloned().unwrap_or_default()
    }

    /// Write `content`, which is for the groups `made`, to the `file` at `path`,
    /// just opened and empty. Every write ends here: whom the file was for ends
    /// with it, and whom it is for is known once it is whole.
    pub(super) fn fill(
        path: &Path,
        mut file: File,
        content: &[u8],
        made: Vec<u64>,
    ) -> io::Result<()> {
        let key = key(path);
        MADE.lock().unwrap().remove(&key);
        file.write_all(content)?;
        if !made.is_empty() {
            MADE.lock().unwrap().insert(key, made);
        }
        Ok(())
    }
}

fn starts_with(file: File, start: &str) -> bool {
    let mut head = Vec::new();
    (file.take(start.len() as u64).read_to_end(&mut head)).is_ok_and(|_| head == start.as_bytes())
}

impl Owner {
    pub(crate) fn of_group(groups: &Groups, i: usize) -> Self {
        let identity = provenance_identity(&groups[i]);
        match made_id(groups, i) {
            Some(id) => Self::Made(id, identity),
            None => Self::Group(identity),
        }
    }

    fn made(&self) -> Vec<u64> {
        match self {
            Self::Group(_) | Self::Scan(_) => Vec::new(),
            Self::Made(id, _) => vec![*id],
            Self::Table(rows) => rows.iter().filter_map(|row| row.made).collect(),
        }
    }

    /// Whether the file at `path` was written for this owner. One that cannot be
    /// read was not.
    fn wrote(&self, path: &Path) -> bool {
        let Ok(file) = File::open(path) else {
            return false;
        };
        match self {
            Self::Group(identity) => starts_with(file, identity),
            // Somebody may have put another file there since.
            Self::Made(id, identity) => record::made(path) == [*id] && starts_with(file, identity),
            Self::Scan(scan) => {
                let lines = BufReader::new(file).lines().skip(1);
                let told = lines.filter(|line| {
                    let note = line.as_ref().ok().and_then(|line| line.strip_prefix("# "));
                    note != Some(NO_VALUE)
                });
                let head: Result<Vec<String>, _> = told.take(2).collect();
                match head.unwrap_or_default().as_slice() {
                    // XAFSView 0.4.1 and older recorded no scan: a file of
                    // theirs is replaced, as they did.
                    [columns, ..] if columns == XMU_COLUMNS => true,
                    [from, columns] if columns == XMU_COLUMNS => {
                        let scan = scan.as_deref().map(one_line);
                        scan.is_some() && from.strip_prefix(XMU_SOURCE) == scan.as_deref()
                    }
                    _ => false,
                }
            }
            // Every row of it is written anew, so no other group's is lost.
            Self::Table(own) => {
                let Ok(text) = io::read_to_string(file) else {
                    return false;
                };
                let named = |start| text.lines().filter(move |line| line.starts_with(start));
                let mut told = named(ITEMS_GROUP).peekable();
                let mut rows = named("  ").peekable();
                let made = record::made(path);
                let known = |row: &&Row| row.made.is_none_or(|id| made.contains(&id));
                text.starts_with(ITEMS_TITLE)
                    && (made.iter()).all(|&id| own.iter().any(|row| row.made == Some(id)))
                    && if told.peek().is_some() {
                        told.all(|line| own.iter().filter(known).any(|row| row.named == line))
                    } else {
                        // XAFSView 0.4.1 and older named the groups by their
                        // rows alone, and made none without a file.
                        let read = || own.iter().filter(|row| row.made.is_none());
                        let of =
                            |row: &Row, line: &str| line.starts_with(&items_row_label(&row.label));
                        rows.peek().is_some() && rows.all(|line| read().any(|row| of(row, line)))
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

/// Where the `.xmu` files written together go: no two under one name in a
/// folder, also where two groups were built from one scan.
pub(crate) struct ScanPlaces {
    sources: Sources,
    used: HashMap<Option<PathBuf>, HashSet<String>>,
}

impl ScanPlaces {
    pub(crate) fn of(groups: &[XasGroup]) -> Self {
        Self {
            sources: Sources::of(groups),
            used: HashMap::new(),
        }
    }

    /// The place in `dir` of what was built from `scan` and is called `label`.
    pub(crate) fn place(
        &mut self,
        label: &str,
        dir: Option<PathBuf>,
        scan: Option<String>,
    ) -> Place<1> {
        let used = self.used.entry(dir.clone()).or_default();
        let place = (XMU.under(label, dir, Owner::Scan(scan))).free(&self.sources, used);
        used.insert(place.stem().folded());
        place
    }
}

/// Where one set of files goes: a stem at which every one of them is free.
#[derive(Clone)]
pub(crate) struct Place<const N: usize> {
    set: Outputs<N>,
    base: Stem,
    number: u32,
    /// Without one the files have names, and are not written.
    dir: Option<PathBuf>,
    owner: Owner,
}

/// By the group's index, in the session's order.
type ByGroup<T> = BTreeMap<usize, T>;

/// Where the files of a session's groups go ([`Outputs::session_places`]).
pub(crate) struct Places<const N: usize> {
    first: ByGroup<Place<N>>,
    /// Each group's places after the first, up to one that holds no other file
    /// of the set than those told, which are the ones a run makes.
    further: Option<([bool; N], ByGroup<Vec<Place<N>>>)>,
    /// The [`Stem::folded`] of the `first`.
    used: HashSet<String>,
    sources: Sources,
}

/// The files a write put on disk, and each one it did not with the reason.
#[derive(Default)]
pub(crate) struct Written {
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) failed: Vec<String>,
    /// The stem of each set that did not go to its group's first place, and the
    /// stem of that place, which holds the files of an earlier run.
    pub(crate) beside: Vec<(String, String)>,
}

/// Why a file is not written without a folder. The program's own folder is
/// none: it is wherever it was started from.
const NO_FOLDER: &str = "no folder to write to; set one in the Folders tab";

impl Written {
    pub(crate) fn add(&mut self, other: Self) {
        self.paths.extend(other.paths);
        self.failed.extend(other.failed);
        self.beside.extend(other.beside);
    }

    /// The first reason, if a file was not written.
    pub(crate) fn whole(mut self) -> Result<Self, String> {
        if self.failed.is_empty() {
            Ok(self)
        } else {
            Err(self.failed.swap_remove(0))
        }
    }
}

impl<const N: usize> Outputs<N> {
    /// Where the files of the `wanted` of the session's `groups` go, by index,
    /// each under its label in its folder `dir`. No two of the session share a
    /// name, compared without case as Windows and macOS compare file names. So
    /// the groups whose names can meet a wanted one's are placed with it, in the
    /// session's order; the disk is asked about no others.
    pub(crate) fn session_places(
        &self,
        groups: &Groups,
        wanted: &[usize],
        dir: impl Fn(&XasGroup) -> Option<PathBuf>,
    ) -> Places<N> {
        let base = |g: &XasGroup| self.base(&g.label).folded();
        let bases: Vec<String> = groups.iter().map(base).collect();
        let taken: HashSet<&str> = bases.iter().map(String::as_str).collect();
        // Two bases meet if one is the other numbered.
        let first = |i: usize| {
            let mut first = bases[i].as_str();
            while let Some(base) = unnumbered(first).filter(|base| taken.contains(base)) {
                first = base;
            }
            first
        };
        let families: HashSet<&str> = wanted.iter().map(|&i| first(i)).collect();
        let sources = Sources::of(groups);
        let mut used = HashSet::new();
        let first = (groups.iter().enumerate())
            .filter(|&(i, _)| families.contains(first(i)))
            .map(|(i, g)| {
                let owner = Owner::of_group(groups, i);
                let place = self.under(&g.label, dir(g), owner).free(&sources, &used);
                used.insert(place.stem().folded());
                (i, place)
            })
            .collect();
        Places {
            first,
            further: None,
            used,
            sources,
        }
    }

    /// Where the files of what is called `label` go in `dir`, written for
    /// `owner`. Each of them stands for itself: Save Items are saved one after
    /// another, so what this write leaves out says nothing of a file there.
    pub(crate) fn place(
        &self,
        sources: &Sources,
        label: &str,
        dir: Option<PathBuf>,
        owner: Owner,
    ) -> Place<N> {
        self.under(label, dir, owner).free(sources, &HashSet::new())
    }

    /// The stem of a file name the user typed, which is taken as it is, but for
    /// an extension the set's files have themselves, or refused.
    pub(crate) fn typed_stem(&self, name: &str) -> Result<Stem, String> {
        let plain = plain_name(name);
        let of_the_set = |ext: &str| {
            let mut own = self.suffixes.iter().filter_map(|s| s.rsplit_once('.'));
            own.any(|(_, own)| own.eq_ignore_ascii_case(ext))
        };
        let stem = match plain.rsplit_once('.') {
            Some((stem, ext)) if of_the_set(ext) => stem,
            _ => &plain,
        };
        match Stem::of(stem) {
            Some(stem) if plain == name.trim().trim_end_matches(['.', ' ']) => Ok(stem),
            Some(_) => Err(format!(
                "\"{name}\" is not a file name; \"{plain}\" would be one"
            )),
            None => Err(format!("\"{name}\" is not a file name")),
        }
    }

    fn base(&self, label: &str) -> Stem {
        Stem::of(label).unwrap_or_else(|| Stem(self.blank.to_owned()))
    }

    fn under(&self, label: &str, dir: Option<PathBuf>, owner: Owner) -> Place<N> {
        Place {
            set: *self,
            base: self.base(label),
            number: 1,
            dir,
            owner,
        }
    }

    fn paths(&self, dir: &Path, Stem(stem): &Stem) -> [PathBuf; N] {
        self.suffixes
            .map(|suffix| dir.join(format!("{stem}{suffix}")))
    }

    /// Write the files of a `stem` the user typed, over whatever has the names.
    pub(crate) fn write_typed(
        &self,
        dir: Option<&Path>,
        stem: &Stem,
        owner: &Owner,
        contents: [Option<String>; N],
    ) -> Written {
        self.write_set(dir, stem, owner, contents, |path| File::create(path))
    }

    /// A configured output folder that is missing is made on demand. `open` says
    /// what a file may replace.
    fn write_set(
        &self,
        dir: Option<&Path>,
        Stem(stem): &Stem,
        owner: &Owner,
        contents: [Option<String>; N],
        open: impl Fn(&Path) -> io::Result<File>,
    ) -> Written {
        let mut written = Written::default();
        for (suffix, content) in self.suffixes.iter().zip(contents) {
            let Some(content) = content else { continue };
            let name = format!("{stem}{suffix}");
            let Some(dir) = dir else {
                written.failed.push(format!("{name}: {NO_FOLDER}"));
                continue;
            };
            let path = dir.join(&name);
            let write = |file| record::fill(&path, file, content.as_bytes(), owner.made());
            let made = std::fs::create_dir_all(dir).and_then(|()| open(&path));
            match made.and_then(write) {
                Ok(()) => written.paths.push(path),
                Err(e) => written.failed.push(format!("{name}: {e}")),
            }
        }
        written
    }
}

impl<const N: usize> Places<N> {
    /// The stem of each group's first place.
    pub(crate) fn stems(&self) -> impl Iterator<Item = (usize, String)> {
        self.first.iter().map(|(&i, place)| (i, place.stem().0))
    }

    /// Write the files of the group at `i` that have contents. Those of the set
    /// that have none are not touched, and the others go beside them only if
    /// they are there already, the same to the byte: the files under one stem
    /// are of one run. Else they go to the group's next place.
    pub(crate) fn write(&mut self, i: usize, contents: [Option<String>; N]) -> Written {
        let made = contents.each_ref().map(Option::is_some);
        let of_one_run =
            |place: &&Place<N>| !place.holds_others(made) || place.holds_already(&contents);
        let first = &self.first[&i];
        if of_one_run(&first) {
            return first.write(contents);
        }
        let beside = first.stem();
        let places = &self.further(made)[&i];
        let place = places.iter().find(of_one_run).or(places.last()).unwrap();
        Written {
            beside: vec![(place.stem().0, beside.0)],
            ..place.write(contents)
        }
    }

    /// Those of all groups, so that a group's do not rest on which others are
    /// written with it.
    fn further(&mut self, made: [bool; N]) -> &ByGroup<Vec<Place<N>>> {
        if self.further.as_ref().is_none_or(|(of, _)| *of != made) {
            let mut used = self.used.clone();
            let mut further = ByGroup::new();
            for (&i, first) in &self.first {
                let mut places: Vec<Place<N>> = Vec::new();
                while places.last().is_none_or(|place| place.holds_others(made)) {
                    let mut next = places.last().unwrap_or(first).clone();
                    next.number += 1;
                    places.push(next.free(&self.sources, &used));
                }
                used.extend(places.last().map(|place| place.stem().folded()));
                further.insert(i, places);
            }
            self.further = Some((made, further));
        }
        &self.further.as_ref().unwrap().1
    }
}

impl<const N: usize> Place<N> {
    fn stem(&self) -> Stem {
        self.base.numbered(self.number)
    }

    fn paths(&self) -> Option<[PathBuf; N]> {
        let dir = self.dir.as_ref()?;
        Some(self.set.paths(dir, &self.stem()))
    }

    /// This place or, if its [`Stem::folded`] is `used` or one of its files is
    /// not free, the first after it where neither is so.
    fn free(mut self, sources: &Sources, used: &HashSet<String>) -> Self {
        loop {
            // A path that cannot be looked at is left to the write, which says why.
            let free = |path: &PathBuf| {
                path.symlink_metadata().is_err() || (self.owner.wrote(path) && !sources.hold(path))
            };
            if !used.contains(&self.stem().folded()) && self.paths().iter().flatten().all(free) {
                return self;
            }
            self.number += 1;
        }
    }

    /// Whether a file of the set is here that is not one of the `made`.
    fn holds_others(&self, made: [bool; N]) -> bool {
        let here = |(path, made): (&PathBuf, bool)| !made && path.symlink_metadata().is_ok();
        self.paths().iter().flatten().zip(made).any(here)
    }

    fn holds_already(&self, contents: &[Option<String>; N]) -> bool {
        let there = |(path, content): (&PathBuf, &Option<String>)| {
            (content.as_ref()).is_none_or(|content| holds(path, content.as_bytes()))
        };
        (self.paths()).is_some_and(|paths| paths.iter().zip(contents).all(there))
    }

    /// Write the files of the set that have contents, in the order of its
    /// suffixes.
    pub(crate) fn write(&self, contents: [Option<String>; N]) -> Written {
        let (dir, stem) = (self.dir.as_deref(), self.stem());
        let open = |path: &Path| match File::create_new(path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && self.owner.wrote(path) => {
                File::create(path)
            }
            file => file,
        };
        self.set.write_set(dir, &stem, &self.owner, contents, open)
    }
}

/// Whether the file at `path` has this `content`.
fn holds(path: &Path, content: &[u8]) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.len() == content.len() as u64)
        && std::fs::read(path).is_ok_and(|now| now == content)
}

fn numbered(base: &str, n: u32) -> String {
    if n == 1 {
        base.to_owned()
    } else {
        format!("{base}_{n}")
    }
}

/// The base that [`numbered`] makes `name` of with a number.
fn unnumbered(name: &str) -> Option<&str> {
    let (base, n) = name.rsplit_once('_')?;
    let n = n.parse().ok()?;
    (n > 1 && numbered(base, n) == name).then_some(base)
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
    /// Of a run whose thread ended without a word.
    pub(crate) fn died() -> Self {
        let why = "FEFF stopped unexpectedly".to_owned();
        Self { why, left: None }
    }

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
/// them. Without case, as the disk may keep the spelling of a folder it found.
pub(crate) fn run_folders(dir: &Path, name: &str) -> Vec<PathBuf> {
    let folder = |entry: std::fs::DirEntry| {
        let entry = entry.file_name();
        let entry = entry.to_str()?;
        let n = entry.rsplit_once('_')?.1.parse().ok().filter(|&n| n > 1)?;
        let made = entry.eq_ignore_ascii_case(&numbered(name, n));
        made.then(|| (n, dir.join(entry)))
    };
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let mut folders: Vec<(u32, PathBuf)> = entries.filter_map(folder).collect();
    folders.push((1, dir.to_path_buf()));
    folders.sort_unstable();
    folders.into_iter().map(|(_, folder)| folder).collect()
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
    let mut n = 1;
    let folder = loop {
        let folder = run_folder(dir, name, n);
        let free = |path: &Path| path.symlink_metadata().is_err();
        if (free(&folder) || folder.is_dir())
            && files.iter().all(|(file, content)| {
                let path = folder.join(file);
                free(&path) || holds(&path, content)
            })
        {
            break folder;
        }
        n += 1;
    };
    std::fs::create_dir_all(&folder).map_err(|e| format!("create {}: {e}", folder.display()))?;
    for (file, content) in files {
        let path = folder.join(file);
        if !holds(&path, &content) {
            File::create_new(&path)
                .and_then(|file| record::fill(&path, file, &content, Vec::new()))
                .map_err(|e| format!("write {}: {e}", path.display()))?;
        }
    }
    Ok(folder)
}

/// Write to a path the user named, in a folder that exists: a Save dialog's or
/// an MCP argument's.
pub(crate) fn write_named(path: &Path, content: &str) -> io::Result<()> {
    record::fill(path, File::create(path)?, content.as_bytes(), Vec::new())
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

/// The code of a source file without its tests, whichever line ends git gave it.
#[cfg(test)]
pub(crate) fn code_of(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    let mut modules = text.match_indices("#[cfg(test)]\nmod ");
    // One in a file of its own may be declared above the code.
    let tests = modules.find(|(at, _)| text[*at..].lines().nth(1).unwrap().ends_with('{'));
    let end = tests.map_or(text.len(), |(at, _)| at);
    text[..end].to_owned()
}

/// The lines of the app's code outside `owner` that hold one of `calls`.
#[cfg(test)]
pub(crate) fn found_outside(owner: &str, calls: &[&str]) -> Vec<String> {
    fn scan(dir: &Path, owner: &Path, calls: &[&str], found: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan(&path, owner, calls, found);
                continue;
            }
            if path == owner || path.ends_with("app/ui_tests.rs") {
                continue;
            }
            for (i, line) in code_of(&path).lines().enumerate() {
                if calls.iter().any(|call| line.contains(call)) {
                    found.push(format!("{}:{}: {line}", path.display(), i + 1));
                }
            }
        }
    }
    let mut found = Vec::new();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    scan(&src, &src.join(owner), calls, &mut found);
    found
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn stems<const N: usize>(
        of: &Outputs<N>,
        groups: &Groups,
        dir: impl Fn(&XasGroup) -> Option<PathBuf>,
    ) -> Vec<String> {
        let all: Vec<usize> = (0..groups.len()).collect();
        let places = of.session_places(groups, &all, dir);
        places.stems().map(|(_, stem)| stem).collect()
    }

    /// Groups of these labels, read from the file `of` names for each, or made.
    fn groups_of(labels: &[&str], of: impl Fn(usize) -> Option<PathBuf>) -> Groups {
        let group = |(i, label): (usize, &&str)| {
            let mut g = XasGroup::from_chi(*label, Vec::new(), Vec::new());
            g.filename = of(i);
            g
        };
        Groups::from(labels.iter().enumerate().map(group).collect::<Vec<_>>())
    }

    #[test]
    fn a_module_declared_for_tests_does_not_end_the_code() {
        let path = std::env::temp_dir().join(format!("xafsview_code_{}.rs", std::process::id()));
        let code = "#[cfg(test)]\nmod saved;\n\nfn shipped() {}\n\n";
        let text = format!("{code}#[cfg(test)]\nmod tests {{\n    use super::*;\n}}\n");
        for text in [text.replace('\n', "\r\n"), text] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(code_of(&path), code);
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn session_places_never_repeat_a_file_name() {
        let groups = groups_of(&["a", "a", "A", "a_2", "", " ", "chi"], |_| None);
        assert_eq!(
            stems(&CHI, &groups, |_| Some("absent".into())),
            ["a", "a_2", "A_3", "a_2_2", "chi", "chi_2", "chi_3"]
        );
    }

    /// Whichever groups a writer asks for, they go where they go among all, past
    /// the files that other groups have on disk.
    #[test]
    fn session_places_of_some_are_those_of_all() {
        let dir = std::env::temp_dir().join(format!("xafsview_some_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["ak.chi", "a_2_2r.chi", "b_3e.bkg", "chi_2k.chi"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let labels = [
            "a", "A", "a_2", "a_3", "a_02", "a_2_2", "a_2_2_2", "a_1", "a_+2", "b", "b_2", "b_3",
            "", "chi_2", "_2", "_",
        ];
        let mut state = 1u64;
        for _ in 0..300 {
            let mut below = |n: u64| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                ((state >> 33) % n) as usize
            };
            let label = |_| labels[below(labels.len() as u64)];
            let groups = groups_of(&(0..12).map(label).collect::<Vec<_>>(), |_| None);
            let of_all = stems(&CHI, &groups, |_| Some(dir.clone()));
            let some = [below(12), below(12)];
            for wanted in [&some[..1], &some] {
                let places = CHI.session_places(&groups, wanted, |_| Some(dir.clone()));
                let places: HashMap<usize, String> = places.stems().collect();
                for i in wanted {
                    let labels: Vec<&str> = groups.iter().map(|g| g.label.as_str()).collect();
                    assert_eq!(places[i], of_all[*i], "{i} of {labels:?}");
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// However full runs and runs that make the data files alone follow one
    /// another, for one group or several, some of one label and source: nothing is
    /// removed, no other's file changes, a model stands beside its own data, and
    /// what a group's last run of either kind wrote stays as long as it makes no
    /// other.
    #[test]
    fn files_under_one_stem_are_of_one_run() {
        const N_DATA: usize = 3;
        let dir = std::env::temp_dir().join(format!("xafsview_runs_{}", std::process::id()));
        let labels = ["a", "a", "A", "a_2", "a_3", "b", "b"];
        let theirs = ["ak.fit", "a_3r.dat", "b_2q.fit", "b_5k.dat", "a_4"];
        let mut state = 1u64;
        let mut below = |n: usize| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 33) as usize % n
        };
        for round in 0..40 {
            let groups = groups_of(&labels, |_| (round % 2 == 0).then(|| "scan.dat".into()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            for name in theirs.iter().filter(|_| below(4) == 0) {
                std::fs::write(dir.join(name), "theirs").unwrap();
            }
            let on_disk = || -> BTreeMap<PathBuf, String> {
                let entries = std::fs::read_dir(&dir).unwrap();
                let paths = entries.map(|entry| entry.unwrap().path());
                paths
                    .map(|path| (path.clone(), std::fs::read_to_string(path).unwrap()))
                    .collect()
            };
            let mut last: BTreeMap<(usize, bool), Vec<(PathBuf, String)>> = BTreeMap::new();
            for _ in 0..12 {
                let wanted: Vec<usize> = (0..=below(2)).map(|_| below(labels.len())).collect();
                let (full, settings) = (below(2) == 0, below(3));
                let before = on_disk();
                let mut places = FEFFIT.session_places(&groups, &wanted, |_| Some(dir.clone()));
                for &i in &wanted {
                    let own = format!("{}{settings}", provenance_identity(&groups[i]));
                    let contents = std::array::from_fn(|at| {
                        let file = format!("{own} {}", at < N_DATA);
                        (full || at < N_DATA).then_some(file)
                    });
                    let written = places.write(i, contents.clone());
                    assert_eq!(written.failed, [""; 0]);
                    if full {
                        assert_eq!(written.beside, [], "a full run goes to the first place");
                    }
                    let made: Vec<(PathBuf, String)> = written
                        .paths
                        .into_iter()
                        .zip(contents.into_iter().flatten())
                        .collect();
                    last.retain(|&(of, _), files| {
                        let kept = |(path, text): &(PathBuf, String)| {
                            made.iter().all(|(to, now)| to != path || now == text)
                        };
                        of != i || files.iter().all(kept)
                    });
                    last.insert((i, full), made);
                }
                let now = on_disk();
                for (path, text) in &before {
                    assert!(now.contains_key(path), "{} is gone", path.display());
                    assert!(
                        text != "theirs" || now[path] == "theirs",
                        "{}",
                        path.display()
                    );
                }
                for ((i, full), files) in &last {
                    for (path, text) in files {
                        assert_eq!(
                            &now[path],
                            text,
                            "group {i}, full {full}: {}",
                            path.display()
                        );
                    }
                }
                for (path, text) in now.iter().filter(|(_, text)| *text != "theirs") {
                    let Some(stem) = path.to_str().unwrap().strip_suffix("k.fit") else {
                        continue;
                    };
                    let run = text.strip_suffix(" false").unwrap();
                    for space in ["k", "r", "q"] {
                        let data = &now[Path::new(&format!("{stem}{space}.dat"))];
                        assert_eq!(*data, format!("{run} true"), "beside {}", path.display());
                    }
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn session_places_never_name_a_file_a_group_was_read_from() {
        let dir = std::env::temp_dir().join(format!("xafsview_places_{}", std::process::id()));
        let read = [
            "in/a.dat",
            "out/ak.chi",
            "in/bk.chi",
            "out/c_2e.bkg",
            "out/ck.dat",
        ];
        let groups = groups_of(&["a", "ak", "b", "c", "c"], |i| {
            let path = dir.join(read[i]);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            Some(path)
        });
        let out = |_: &XasGroup| Some(dir.join("in/../out"));
        assert_eq!(stems(&CHI, &groups, out), ["a_2", "ak", "b", "c", "c_3"]);
        assert_eq!(stems(&FEFFIT, &groups, out), ["a", "ak", "b", "c_2", "c_3"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Write every file of the set for the group at `i`.
    fn write(places: &mut Places<4>, groups: &Groups, i: usize) -> Written {
        let identity = provenance_identity(&groups[i]);
        places.write(i, std::array::from_fn(|_| Some(identity.clone())))
    }

    /// A file that was not written does not become the group's, and those beside
    /// it stay so.
    #[test]
    fn a_made_groups_files_are_those_written_whole() {
        let dir = std::env::temp_dir().join(format!("xafsview_whole_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let groups = groups_of(&["a"], |_| None);
        let of_group = || CHI.session_places(&groups, &[0], |_| Some(dir.clone()));
        let stem = || of_group().stems().next().unwrap().1;
        let mut places = of_group();
        let theirs = dir.join("ar.chi");
        std::fs::write(&theirs, provenance_identity(&groups[0])).unwrap();
        let written = write(&mut places, &groups, 0);
        assert_eq!((written.paths.len(), written.failed.len()), (3, 1));
        assert_eq!(stem(), "a_2");
        std::fs::remove_file(&theirs).unwrap();
        assert_eq!(stem(), "a");
        assert_eq!(write(&mut of_group(), &groups, 0).failed, [""; 0]);
        assert_eq!(stem(), "a");

        // A disk that fills up.
        #[cfg(target_os = "linux")]
        {
            let full = File::options().write(true).open("/dev/full").unwrap();
            let owner = Owner::of_group(&groups, 0);
            assert!(owner.wrote(&theirs));
            record::fill(&theirs, full, b"a", owner.made()).unwrap_err();
            assert_eq!(stem(), "a_2");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A Save Items table with rows of made groups is replaced only by one that
    /// has a row of each of them, whatever they are called.
    #[test]
    fn a_table_of_made_groups_goes_over_one_of_the_same() {
        let dir = std::env::temp_dir().join(format!("xafsview_made_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // The first is read from a file, the others have one line between them.
        let groups = groups_of(&["cu", "m", "m", "m"], |i| {
            (i == 0).then(|| "cu.dat".into())
        });
        let save = |dir: &Path, of: &[usize]| {
            let row = |&i: &usize| Row {
                label: groups[i].label.clone(),
                named: format!("{ITEMS_GROUP}{}, from there", groups[i].label),
                made: made_id(&groups, i),
            };
            let rows: Vec<Row> = of.iter().map(row).collect();
            let row = |row: &Row| format!("{}\n{}1\n", row.named, items_row_label(&row.label));
            let text = format!(
                "{ITEMS_TITLE}n\n{}",
                rows.iter().map(row).collect::<String>()
            );
            let place = SAVE_ITEMS.place(
                &Sources::of(&[]),
                "",
                Some(dir.to_owned()),
                Owner::Table(rows),
            );
            let number = place.number;
            let written = place.write([(); 8].map(|()| Some(text.clone())));
            assert_eq!(written.failed, [""; 0]);
            number
        };
        assert_eq!(save(&dir, &[0]), 1);
        assert_eq!(save(&dir, &[0, 1]), 1, "a made group more");
        assert_eq!(save(&dir, &[0, 1]), 1, "again");
        assert_eq!(save(&dir, &[0, 2]), 2, "another in its place");
        assert_eq!(save(&dir, &[0, 1, 2]), 1, "both");
        assert_eq!(save(&dir, &[0, 1]), 3, "one of the two");
        assert_eq!(save(&dir, &[0]), 4, "none of them");
        assert_eq!(save(&dir, &[3, 2, 0, 1]), 1, "one more");
        // The same text, of another session.
        let earlier = dir.join("earlier");
        std::fs::create_dir(&earlier).unwrap();
        let table = "save_items_n.txt";
        std::fs::copy(dir.join(table), earlier.join(table)).unwrap();
        assert_eq!(save(&earlier, &[3, 2, 0, 1]), 2);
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
        let found = found_outside("outputs.rs", &WRITES);
        assert!(found.is_empty(), "{found:#?}");
        // Here each goes through the record of whom a file is for.
        let own = code_of(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/outputs.rs"));
        let writes = ["fs::write(", "write_all("].map(|write| own.matches(write).count());
        assert_eq!(writes, [0, 1]);
    }

    /// A dialog of any other module would open in a test.
    #[test]
    fn no_other_module_opens_a_dialog() {
        let found = found_outside("desktop.rs", &["rfd::"]);
        assert!(found.is_empty(), "{found:#?}");
    }

    /// A number field of any other module would round its value when left.
    #[test]
    fn no_other_module_makes_a_number_field_of_its_own() {
        let found = found_outside("widgets.rs", &["DragValue", "Slider::", "drag_angle"]);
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
                let stem = XMU.typed_stem("out.xmu").unwrap();
                XMU.write_typed(Some(&dir), &stem, &Owner::Scan(None), content)
            } else {
                let sources = Sources::of(&[]);
                XMU.place(&sources, "out", Some(dir.clone()), Owner::Scan(None))
                    .write(content)
            };
            let paths = written.whole().map(|written| written.paths);
            assert_eq!(paths, Ok(vec![dir.join("out.xmu")]));
            assert_eq!(
                std::fs::read_to_string(dir.join("out.xmu")).unwrap(),
                "e mu\n"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
