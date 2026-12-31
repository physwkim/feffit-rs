//! The name and the write of every file XAFSView puts on disk. A path the user
//! named in a dialog is written as it is ([`write_named`]); a stem typed into a
//! field goes over XAFSView's own files alone ([`Outputs::write_typed`]). Under
//! a name of XAFSView's own choosing ([`Outputs::place`]) a file is replaced
//! only when it is ours to replace ([`Owner`]); anything else keeps its name and
//! the output takes the first free `_2`, `_3`, …. The files of a group that share
//! a name are those of one run ([`Places::write`]). A program that names its
//! files itself runs in a folder of its own first ([`run_into`]). Every file is
//! whole beside its place before it takes it, and those of a set take theirs
//! together or not at all ([`put`], [`put_run`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{File, TryLockError};
use std::io::{self, BufRead as _, BufReader, Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use feffit::newfile::{NewFile, followed, is_at};
use feffit::xasdata::XasGroup;

use crate::chi_io::{
    XMU_COLUMNS, XMU_SOURCE, is_provenance, one_line, provenance_identity, source_of,
};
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

/// A file of the program's own state, `new` or there already, to be held by a
/// lock.
pub(crate) fn own_file(path: &Path, new: bool) -> io::Result<File> {
    let mut options = File::options();
    options.read(true).write(true).create_new(new).open(path)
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
    /// A group, whose files start with these two and so tell in a later session
    /// too: its [`provenance_identity`], and a line with its [`made_id`] if it has
    /// one.
    Group { identity: String, id: String },
    /// The scan a `.xmu` was built from, by its name alone if that is beside it.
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
    /// Whether the group was read from no file.
    made: bool,
}

impl Row {
    pub(crate) fn of(groups: &Groups, i: usize) -> Self {
        let g = &groups[i];
        let id = made_id(groups, i);
        let told = id.as_ref().map(|id| format!(", id {id}"));
        Self {
            label: g.label.clone(),
            named: format!(
                "{ITEMS_GROUP}{}, from {}{}",
                one_line(&g.label),
                source_of(g),
                told.unwrap_or_default()
            ),
            made: id.is_some(),
        }
    }
}

/// The id of the group at `i` if it was read from no file, which it has in its
/// project file too. A group made alike has the same name and sources.
fn made_id(groups: &Groups, i: usize) -> Option<String> {
    let made = groups[i].filename.is_none();
    made.then(|| format!("{:016x}", groups.stamp(i).id()))
}

fn starts_with(file: &File, start: &str) -> bool {
    let mut head = Vec::new();
    (file.take(start.len() as u64).read_to_end(&mut head)).is_ok_and(|_| head == start.as_bytes())
}

impl Owner {
    pub(crate) fn of_group(groups: &Groups, i: usize) -> Self {
        let id = made_id(groups, i).map(|id| format!("# id    : {id}\r\n"));
        Self::Group {
            identity: provenance_identity(&groups[i]),
            id: id.unwrap_or_default(),
        }
    }

    /// The `contents` as they are written for this owner, by which it knows them.
    fn signed<const N: usize>(&self, mut contents: [Option<String>; N]) -> [Option<String>; N] {
        if let Self::Group { identity, id } = self {
            for text in contents.iter_mut().flatten() {
                if text.starts_with(identity) {
                    text.insert_str(identity.len(), id);
                }
            }
        }
        contents
    }

    /// Whether the `file`, just opened, was written for this owner. One that
    /// cannot be read was not.
    fn wrote(&self, file: &File) -> bool {
        match self {
            Self::Group { identity, id } => starts_with(file, &format!("{identity}{id}")),
            Self::Scan(scan) => {
                let lines = BufReader::new(file).lines().map_while(Result::ok);
                let head = lines.take_while(|line| line.starts_with('#')).skip(1);
                match head.collect::<Vec<_>>().as_slice() {
                    // XAFSView 0.4.1 and older recorded no scan: a file of
                    // theirs is replaced, as they did.
                    [columns] if columns == XMU_COLUMNS => true,
                    [from, .., columns] if columns == XMU_COLUMNS => {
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
                text.starts_with(ITEMS_TITLE)
                    && if told.peek().is_some() {
                        told.all(|line| own.iter().any(|row| row.named == line))
                    } else {
                        // XAFSView 0.4.1 and older named the groups by their
                        // rows alone, and made none without a file.
                        let read = || own.iter().filter(|row| !row.made);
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

    /// Whether a group's file may go over the `file` at `path` where the user
    /// typed its name: the user may well mean the files of another group.
    fn spare(&self, path: &Path, mut file: &File) -> bool {
        let of_a_group = |_| is_provenance(file);
        !self.hold(path) && (is_empty(file) || file.rewind().is_ok_and(of_a_group))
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
    ) -> FirstFree<'_, 1> {
        FirstFree {
            used: Some(self.used.entry(dir.clone()).or_default()),
            from: XMU.under(label, dir, Owner::Scan(scan)),
            sources: &self.sources,
        }
    }
}

/// The first place where one set of files can go, which the write finds.
pub(crate) struct FirstFree<'a, const N: usize> {
    from: Place<N>,
    sources: &'a Sources,
    /// The [`Stem::folded`] of the sets written beside this one.
    used: Option<&'a mut HashSet<String>>,
}

impl<const N: usize> FirstFree<'_, N> {
    pub(crate) fn write(self, contents: [Option<String>; N]) -> Written {
        let mut lost = HashSet::new();
        let used = self.used.unwrap_or(&mut lost);
        let mut place = self.from;
        let contents = place.owner.signed(contents);
        let mut tries = 1..TRIES;
        loop {
            place = place.free(self.sources, used);
            used.insert(place.stem().folded());
            let last = tries.next().is_none();
            if let Some(written) = place.write(self.sources, &contents, false, last) {
                return written;
            }
        }
    }
}

/// How many places in a row can be another's by the time of the write. More are
/// so only where files or locks are not what they seem, for each place.
const TRIES: u32 = 100;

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
    /// The [`Stem::folded`] of the `first`, and of the places lost to somebody else.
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
const NO_FOLDER: &str = "no folder to write to; set one on the Folders step";

impl Written {
    /// Of a set of files that were `put` at these `paths` or were not, for the
    /// reason of one of them or of their folder.
    fn of(paths: impl Iterator<Item = PathBuf>, put: Put) -> Self {
        let mut written = Self::default();
        let (at, e) = match put {
            Ok(()) => {
                written.paths.extend(paths);
                return written;
            }
            Err(failed) => failed,
        };
        for path in paths {
            let why = if path == at || path.parent() == Some(&at) {
                e.to_string()
            } else {
                format!("not written without {}", file_name(&at))
            };
            // The reason comes first.
            let slot = if path == at { 0 } else { written.failed.len() };
            (written.failed).insert(slot, format!("{}: {why}", file_name(&path)));
        }
        written
    }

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
        self.places_beside(None, groups, wanted, dir)
    }

    /// The [`session_places`](Self::session_places) that leave the name `typed`
    /// for another of the groups to that one, written with them.
    pub(crate) fn places_beside(
        &self,
        typed: Option<&Stem>,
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
        let mut used = HashSet::from_iter(typed.map(Stem::folded));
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
    pub(crate) fn place<'a>(
        &self,
        sources: &'a Sources,
        label: &str,
        dir: Option<PathBuf>,
        owner: Owner,
    ) -> FirstFree<'a, N> {
        FirstFree {
            from: self.under(label, dir, owner),
            sources,
            used: None,
        }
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

    /// The name of each file that has contents, in the order of the suffixes.
    fn named<'a>(
        &self,
        Stem(stem): &Stem,
        contents: &'a [Option<String>; N],
    ) -> Vec<(String, &'a [u8])> {
        let files = self.suffixes.iter().zip(contents);
        files
            .filter_map(|(suffix, content)| {
                Some((format!("{stem}{suffix}"), content.as_ref()?.as_bytes()))
            })
            .collect()
    }

    /// Have the files of the `stem` that have contents `put` in `dir`, which is
    /// made if it is missing.
    fn write(
        &self,
        dir: Option<&Path>,
        stem: &Stem,
        contents: &[Option<String>; N],
        put: impl FnOnce(&[(PathBuf, &[u8])]) -> Put,
    ) -> Written {
        let files = self.named(stem, contents);
        if files.is_empty() {
            return Written::default();
        }
        let Some(dir) = dir else {
            let failed = files.iter().map(|(name, _)| format!("{name}: {NO_FOLDER}"));
            return Written {
                failed: failed.collect(),
                ..Written::default()
            };
        };
        let path = |(name, content)| (dir.join(name), content);
        let files: Vec<(PathBuf, &[u8])> = files.into_iter().map(path).collect();
        let put = match std::fs::create_dir_all(dir) {
            Ok(()) => put(&files),
            Err(e) => Err((dir.to_owned(), e)),
        };
        Written::of(files.into_iter().map(|(path, _)| path), put)
    }

    /// Write the files of a `stem` the user typed, all or none, over none but
    /// XAFSView's own.
    pub(crate) fn write_typed(
        &self,
        dir: Option<&Path>,
        stem: &Stem,
        owner: &Owner,
        contents: [Option<String>; N],
        sources: &Sources,
    ) -> Written {
        self.write(dir, stem, &owner.signed(contents), |files| {
            put_typed(files, |path, file| sources.spare(path, file))
        })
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
        let contents = self.first[&i].owner.signed(contents);
        let made = contents.each_ref().map(Option::is_some);
        let of_one_run =
            |place: &&Place<N>| !place.holds_others(made) || place.holds_already(&contents);
        let mut tries = 1..TRIES;
        loop {
            let first = self.first[&i].clone();
            let place = if of_one_run(&&first) {
                first.clone()
            } else {
                let places = &self.further(made)[&i];
                let place = places.iter().find(of_one_run).or(places.last());
                place.unwrap().clone()
            };
            let last = tries.next().is_none();
            if let Some(mut written) = place.write(&self.sources, &contents, true, last) {
                if place.number != first.number {
                    written.beside.push((place.stem().0, first.stem().0));
                }
                return written;
            }
            self.lose(i, &place);
        }
    }

    /// Have the group at `i` go elsewhere than to `place`, past the places of the
    /// others.
    fn lose(&mut self, i: usize, place: &Place<N>) {
        self.used.insert(place.stem().folded());
        let mut used = self.used.clone();
        let further = self
            .further
            .iter()
            .flat_map(|(_, further)| further.values());
        used.extend(further.filter_map(|places| Some(places.last()?.stem().folded())));
        let first = self.first.get_mut(&i).unwrap();
        if place.number == first.number {
            *first = place.clone().free(&self.sources, &used);
            self.used.insert(first.stem().folded());
        } else if let Some((made, further)) = &mut self.further {
            let places = further.get_mut(&i).unwrap();
            places.retain(|other| other.number != place.number);
            first.add_further(places, *made, &self.sources, &used);
        }
    }

    /// Those of all groups, so that a group's do not rest on which others are
    /// written with it.
    fn further(&mut self, made: [bool; N]) -> &ByGroup<Vec<Place<N>>> {
        if self.further.as_ref().is_none_or(|(of, _)| *of != made) {
            let mut used = self.used.clone();
            let mut further = ByGroup::new();
            for (&i, first) in &self.first {
                let mut places = Vec::new();
                first.add_further(&mut places, made, &self.sources, &used);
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
                path.symlink_metadata().is_err()
                    || path.is_file()
                        && File::open(path).is_ok_and(|file| self.may_replace(path, &file, sources))
            };
            if !used.contains(&self.stem().folded()) && self.paths().iter().flatten().all(free) {
                return self;
            }
            self.number += 1;
        }
    }

    /// Add to the `places` after this first one, up to one that holds no file of
    /// the set but those `made`.
    fn add_further(
        &self,
        places: &mut Vec<Self>,
        made: [bool; N],
        sources: &Sources,
        used: &HashSet<String>,
    ) {
        while places.last().is_none_or(|place| place.holds_others(made)) {
            let mut next = places.last().unwrap_or(self).clone();
            next.number += 1;
            places.push(next.free(sources, used));
        }
    }

    /// Whether a file of the set is here that is not one of the `made`.
    fn holds_others(&self, made: [bool; N]) -> bool {
        let here = |(path, made): (&PathBuf, bool)| !made && is_taken(path);
        self.paths().iter().flatten().zip(made).any(here)
    }

    fn holds_already(&self, contents: &[Option<String>; N]) -> bool {
        let there = |(path, content): (&PathBuf, &Option<String>)| {
            (content.as_ref()).is_none_or(|content| holds(path, content.as_bytes()))
        };
        (self.paths()).is_some_and(|paths| paths.iter().zip(contents).all(there))
    }

    /// Whether the files of this place may go over the `file` at `path`.
    fn may_replace(&self, path: &Path, mut file: &File, sources: &Sources) -> bool {
        let wrote = |_| self.owner.wrote(file);
        !sources.hold(path) && (is_empty(file) || file.rewind().is_ok_and(wrote))
    }

    /// Write the files of the set that have contents, all or none, in a folder
    /// that is made if it is missing. `None` if a name is another's by now and
    /// this is not the `last` place to try. So is the name of one without contents,
    /// if the files of a stem are to be `of_one_run`.
    fn write(
        &self,
        sources: &Sources,
        contents: &[Option<String>; N],
        of_one_run: bool,
        last: bool,
    ) -> Option<Written> {
        let others: Vec<PathBuf> = match self.paths() {
            Some(paths) if of_one_run => (paths.into_iter().zip(contents))
                .filter_map(|(path, content)| content.is_none().then_some(path))
                .collect(),
            _ => Vec::new(),
        };
        let ours = |path: &Path, file: &File| self.may_replace(path, file, sources);
        let mut passed = false;
        let dir = self.dir.as_deref();
        let written = self.set.write(dir, &self.stem(), contents, |files| {
            let put = put(files, &others, ours);
            passed = !last && matches!(&put, Err((_, e)) if is_anothers(e));
            put
        });
        (!passed).then_some(written)
    }
}

fn file_name(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name().unwrap_or_default().to_string_lossy()
}

/// Whether the file at `path` has this `content`.
fn holds(path: &Path, content: &[u8]) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.len() == content.len() as u64)
        && std::fs::read(path).is_ok_and(|now| now == content)
}

/// The file at `path` if it has this `content`, which no XAFSView changes as long
/// as it is open.
fn holding(path: &Path, content: &[u8]) -> Option<File> {
    // Looked at first, not to be in the way of who writes another's.
    let mut file = holds(path, content).then(|| File::open(path).ok())??;
    let own = !matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock));
    let mut now = Vec::new();
    let still = own && is_at(&file, path).is_ok_and(|at| at) && file.read_to_end(&mut now).is_ok();
    (still && now == content).then_some(file)
}

/// An empty file is nobody's: a program that was stopped can have left it.
fn is_empty(file: &File) -> bool {
    file.metadata().is_ok_and(|m| m.is_file() && m.len() == 0)
}

/// Whether something is at `path` that is no empty file.
fn is_taken(path: &Path) -> bool {
    path.symlink_metadata().is_ok() && !path.metadata().is_ok_and(|m| m.is_file() && m.len() == 0)
}

/// Whether the `file` is in no set that another XAFSView is writing, and from now
/// on in none but this one's. Not known on a file system without locks.
fn lock(file: &File) -> bool {
    !matches!(file.try_lock(), Err(TryLockError::WouldBlock))
}

/// How a write of several files ended: the path of the one in the way of all, and
/// the reason.
type Put = Result<(), (PathBuf, io::Error)>;

/// The reason why no file goes over another's.
fn another() -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        "another file has this name already",
    )
}

fn busy() -> io::Error {
    let kind = io::ErrorKind::WouldBlock;
    io::Error::new(kind, "another program is writing the file")
}

/// Whether a name is not to be had, for `e`, where others may be.
fn is_anothers(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::AlreadyExists | io::ErrorKind::WouldBlock
    )
}

/// How long another program can be on its way out of a name.
const SOON: Duration = Duration::from_millis(100);

/// The new file for the name `target`, which is this program's as long as it is
/// there. With locks held no `patience` may be had: the other could wait for them.
fn claim(target: &Path, replaces: bool, patience: Duration) -> io::Result<NewFile> {
    let begun = Instant::now();
    loop {
        let patience = patience.saturating_sub(begun.elapsed());
        let made = NewFile::beside(target, replaces, patience, |_| Ok(true));
        match made.and_then(|mut new| new.own(patience).map(|()| new)) {
            // Another program took it for one that is left before it had its lock.
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && !patience.is_zero() => {}
            Err(e) if e.kind() != io::ErrorKind::WouldBlock => {
                let why = format!("no new file can be made in its folder: {e}");
                return Err(io::Error::new(e.kind(), why));
            }
            made => return made,
        }
    }
}

/// The file at `target`, locked, if there is one and it is `ours` to replace.
fn to_replace(target: &Path, ours: impl Fn(&File) -> bool) -> io::Result<Option<File>> {
    match target.symlink_metadata() {
        Ok(found) if found.is_file() => {}
        Ok(_) => return Err(another()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let file = match File::options().read(true).write(true).open(target) {
        Ok(file) => file,
        Err(e) if File::open(target).is_ok_and(|file| ours(&file)) => return Err(e),
        Err(_) => return Err(another()),
    };
    // Looked at before as well: a lock on another's file could be in the way of who
    // just made it.
    if !ours(&file) {
        return Err(another());
    }
    if lock(&file) && is_at(&file, target)? && ours(&file) {
        Ok(Some(file))
    } else {
        Err(busy())
    }
}

/// Write each of `files` to its path: all of them or none.
/// One that is there already with the same bytes counts as written. Any other has
/// to be `ours` to replace, and nothing may be at `others` if a file is written.
///
/// Every new file is written whole beside its place first, so what is there stays
/// as it is up to a rename. A program that is stopped between two of these leaves
/// files of two runs, each of them whole.
fn put(files: &[(PathBuf, &[u8])], others: &[PathBuf], ours: impl Fn(&Path, &File) -> bool) -> Put {
    let (mut new, mut there) = (Vec::new(), Vec::new());
    for (path, content) in files {
        match holding(path, content) {
            Some(file) => there.push(file),
            None => new.push(Name::claim(path, content, &ours).map_err(|e| (path.clone(), e))?),
        }
    }
    if let Some(first) = new.first()
        && let Some(other) = others.iter().find(|path| is_taken(path))
    {
        let why = format!("{} beside it is of another run", file_name(other));
        let e = io::Error::new(io::ErrorKind::AlreadyExists, why);
        return Err((first.path.to_owned(), e));
    }
    for name in &new {
        let written = name.new.write(name.content);
        written.map_err(|e| (name.path.to_owned(), e))?;
    }
    let ready = |name: Name| {
        let path = name.path.to_owned();
        name.ready().map_err(|e| (path, e))
    };
    move_all(new.into_iter().map(ready).collect::<Result<_, _>>()?)
}

/// The name of a file that is written, which is this program's.
struct Name<'a> {
    path: &'a Path,
    content: &'a [u8],
    /// Where `path` leads to.
    target: PathBuf,
    new: NewFile,
    old: Option<File>,
}

/// A [`Name`] whose new file is whole, with what the old one had.
struct Ready {
    path: PathBuf,
    target: PathBuf,
    new: NewFile,
    was: Option<Vec<u8>>,
    note: Option<String>,
}

impl<'a> Name<'a> {
    fn claim(
        path: &'a Path,
        content: &'a [u8],
        ours: impl Fn(&Path, &File) -> bool,
    ) -> io::Result<Self> {
        let target = followed(path)?;
        let replaces = target.symlink_metadata().is_ok();
        let new = claim(&target, replaces, Duration::ZERO)?;
        let old = to_replace(&target, |file| ours(path, file))?;
        if old.is_some() != replaces {
            return Err(busy());
        }
        Ok(Self {
            path,
            content,
            target,
            new,
            old,
        })
    }

    /// Asks again whether nobody has come between, and closes the old file: not
    /// every system replaces one that is open.
    fn ready(self) -> io::Result<Ready> {
        let mut note = None;
        let was = match self.old {
            None if self.target.symlink_metadata().is_err() => None,
            Some(mut old) if is_at(&old, &self.target)? => {
                note = self.new.share();
                let mut was = Vec::new();
                old.rewind()?;
                old.read_to_end(&mut was)?;
                Some(was)
            }
            _ => return Err(busy()),
        };
        Ok(Ready {
            path: self.path.to_owned(),
            target: self.target,
            new: self.new,
            was,
            note,
        })
    }
}

/// Have the `new` files take their places. If one cannot, those before it leave
/// theirs again.
fn move_all(new: Vec<Ready>) -> Put {
    let mut moved: Vec<Ready> = Vec::new();
    for name in new {
        let Err(e) = name.new.take_place() else {
            moved.push(name);
            continue;
        };
        let mut left = String::new();
        for before in moved {
            let path = before.path.clone();
            if let Err(e) = before.put_back() {
                left += &format!("; {} is a new one now: {e}", file_name(&path));
            }
        }
        if !left.is_empty() {
            return Err((name.path, io::Error::other(format!("{e}{left}"))));
        }
        return Err((name.path, e));
    }
    let note = |name: Ready| {
        let folder = name.target.parent()?.display();
        Some(format!("{folder}: {}", name.note?))
    };
    NOTES
        .lock()
        .unwrap()
        .extend(moved.into_iter().filter_map(note));
    Ok(())
}

impl Ready {
    /// Have the target be what it was before the new file took its place, unless
    /// somebody else has replaced that since.
    fn put_back(self) -> io::Result<()> {
        let Some(was) = self.was else {
            if is_at(self.new.file(), &self.target)? {
                drop(self.new);
                std::fs::remove_file(self.target)?;
            }
            return Ok(());
        };
        let back = claim(&self.target, true, SOON)?;
        back.write(&was)?;
        back.share();
        if is_at(self.new.file(), &self.target)? {
            drop(self.new);
            back.take_place()?;
        }
        Ok(())
    }
}

/// What to say of files that were written, one line for a folder.
pub(crate) static NOTES: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// The [`NOTES`] since this was asked last.
pub(crate) fn take_notes() -> BTreeSet<String> {
    std::mem::take(&mut *NOTES.lock().unwrap())
}

/// [`put`] at paths the user named. What is no regular file, as a pipe or
/// `/dev/stdout`, cannot be replaced by one: it is written to.
fn put_typed(files: &[(PathBuf, &[u8])], may_replace: impl Fn(&Path, &File) -> bool) -> Put {
    let is_file = |path: &PathBuf| path.metadata().map_or(true, |found| found.is_file());
    let (files, others): (Vec<_>, Vec<_>) = files.iter().cloned().partition(|(p, _)| is_file(p));
    for (path, content) in others {
        let written = File::create(&path).and_then(|mut file| file.write_all(content));
        written.map_err(|e| (path, e))?;
    }
    put(&files, &[], may_replace)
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
/// the same run again go to the same folder ([`UNSET`] are left as they are
/// there). Returns that folder and what `work` did; files not delivered stay where
/// they are.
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
    let mut files: Vec<(OsString, Vec<u8>)> = std::fs::read_dir(made)
        .and_then(|entries| entries.map(read).collect())
        .map_err(|e| format!("read {}: {e}", made.display()))?;
    files.sort();
    let mut n = 1;
    loop {
        let folder = run_folder(dir, name, n);
        n += 1;
        let new = match std::fs::create_dir(&folder) {
            Ok(()) => true,
            Err(_) if folder.is_dir() => false,
            // A file has its name.
            Err(_) if folder.symlink_metadata().is_ok() => continue,
            Err(_) => {
                let made = std::fs::create_dir_all(&folder);
                made.map_err(|e| format!("create {}: {e}", folder.display()))?;
                true
            }
        };
        let Err((path, e)) = put_run(&files, &folder) else {
            return Ok(folder);
        };
        if new {
            // It stays if another run has come to it.
            let _ = std::fs::remove_dir(&folder);
        }
        let next = match e.kind() {
            io::ErrorKind::AlreadyExists => true,
            // Nobody writes for that long to a new one.
            io::ErrorKind::WouldBlock => !new,
            _ => false,
        };
        if !next {
            return Err(format!("write {}: {e}", path.display()));
        }
    }
}

/// The files in which FEFF10 writes memory it never set, unless its FMS is asked
/// for: they differ between two runs of one input.
const UNSET: [&str; 4] = ["fms.bin", "gg.bin", "gg.dat", "gtr.dat"];

/// How long a run waits for another to get its files into the same folder.
const A_RUN: Duration = Duration::from_secs(5);

/// Put the `files` of a run in `folder`, all of them or none, as [`put`] does. A run
/// can have more files than a program may hold open, so one lock is for all that
/// go there, and they are written in a hidden folder of their own first.
fn put_run(files: &[(OsString, Vec<u8>)], folder: &Path) -> Put {
    let files: Vec<(PathBuf, &[u8])> = files
        .iter()
        .map(|(name, content)| (folder.join(name), &**content))
        .collect();
    let there = |(path, content): &&(PathBuf, &[u8])| holds(path, content);
    let unset = |path: &Path| UNSET.iter().any(|name| path.ends_with(name));
    let missing = || {
        let mut new: Vec<_> = files.iter().filter(|file| !there(file)).collect();
        if new.iter().all(|(path, _)| unset(path)) {
            new.retain(|(path, _)| !is_taken(path));
        }
        new
    };
    if let Some((first, _)) = missing().first() {
        let lock = claim(&folder.join("feff"), false, A_RUN).map_err(|e| (first.clone(), e))?;
        let new = missing();
        if let Some((path, _)) = new.iter().find(|(path, _)| is_taken(path)) {
            return Err((path.clone(), another()));
        }
        let beside = Beside(lock.path().with_extension("files"));
        beside.fill(&new)?;
        let mut moved = Vec::new();
        for (path, content) in new {
            let free = to_replace(path, is_empty).map(drop);
            if let Err(e) = free.and_then(|()| std::fs::rename(beside.of(path), path)) {
                for (path, _) in moved.iter().filter(there) {
                    let _ = std::fs::remove_file(path);
                }
                return Err((path.clone(), e));
            }
            moved.push((path.clone(), *content));
        }
    }
    Ok(())
}

/// The folder where the files of a run are written first.
struct Beside(PathBuf);

impl Beside {
    fn of(&self, path: &Path) -> PathBuf {
        self.0.join(path.file_name().unwrap_or_default())
    }

    fn fill(&self, files: &[&(PathBuf, &[u8])]) -> Put {
        // Left by a program that was stopped.
        let _ = std::fs::remove_dir_all(&self.0);
        std::fs::create_dir(&self.0).map_err(|e| (self.0.clone(), e))?;
        for (path, content) in files {
            let new = claim(&self.of(path), false, Duration::ZERO);
            let written = new.and_then(|new| new.write(content).and_then(|()| new.take_place()));
            written.map_err(|e| (path.clone(), e))?;
        }
        Ok(())
    }
}

impl Drop for Beside {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Write to a path the user named, in a folder that exists: a Save dialog's or
/// an MCP argument's.
pub(crate) fn write_named(path: &Path, content: &(impl AsRef<[u8]> + ?Sized)) -> io::Result<()> {
    let file = (path.to_owned(), content.as_ref());
    put_typed(&[file], |_, _| true).map_err(|(_, e)| e)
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
            std::fs::write(dir.join(name), "theirs").unwrap();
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
                    let contents = Owner::of_group(&groups, i).signed(contents);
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

    /// What each file in `dir` holds.
    fn texts(dir: &Path) -> BTreeMap<String, String> {
        let entries = std::fs::read_dir(dir).unwrap();
        let paths = entries.map(|entry| entry.unwrap().path());
        let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_owned();
        paths
            .map(|path| (name(&path), std::fs::read_to_string(path).unwrap()))
            .collect()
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
        std::fs::write(&theirs, provenance_identity(&groups[0]) + "theirs").unwrap();
        let written = write(&mut places, &groups, 0);
        assert_eq!(written.failed, [""; 0]);
        assert_eq!(written.beside, [], "the file is of no earlier run");
        let files = ["a_2e.bkg", "a_2k.bkg", "a_2k.chi", "a_2r.chi", "ar.chi"];
        assert!(texts(&dir).keys().eq(files));
        assert_eq!(stem(), "a_2");
        std::fs::remove_file(&theirs).unwrap();
        assert_eq!(stem(), "a");
        assert_eq!(write(&mut of_group(), &groups, 0).failed, [""; 0]);
        assert_eq!(stem(), "a");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The name may be taken since the place was asked for.
    #[test]
    fn a_file_made_before_the_write_is_passed_over() {
        let dir = std::env::temp_dir().join(format!("xafsview_before_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let theirs = |name: &str| std::fs::write(dir.join(name), "theirs").unwrap();
        let of = |stem: &str, written: Written, theirs: &str| {
            assert_eq!(written.failed, [""; 0]);
            for path in &written.paths {
                let name = path.file_name().unwrap().to_str().unwrap();
                assert!(name.starts_with(stem), "{name}");
            }
            assert_eq!(texts(&dir)[theirs], "theirs");
            std::fs::remove_dir_all(&dir).unwrap();
            std::fs::create_dir_all(&dir).unwrap();
        };
        let text = || Some("text".to_owned());

        let mut scans = ScanPlaces::of(&[]);
        let place = scans.place("cu", Some(dir.clone()), None);
        theirs("cu.xmu");
        of("cu_2.xmu", place.write([text()]), "cu.xmu");

        let sources = Sources::of(&[]);
        let owner = Owner::Table(Vec::new());
        let place = SAVE_ITEMS.place(&sources, "", Some(dir.clone()), owner);
        theirs("save_items_ei.txt");
        let written = place.write(std::array::from_fn(|_| text()));
        of("save_items_2_", written, "save_items_ei.txt");

        // Fits without the model beside earlier ones with it: the places of both
        // are looked for with the first.
        let groups = groups_of(&["cu", "cu"], |_| Some("cu.dat".into()));
        let mut places = FEFFIT.session_places(&groups, &[0, 1], |_| Some(dir.clone()));
        let mut write = |i, full| {
            let text = format!("{}\n{full}", provenance_identity(&groups[i]));
            places.write(
                i,
                std::array::from_fn(|n| (full || n < 3).then(|| text.clone())),
            )
        };
        write(0, true);
        write(1, true);
        assert_eq!(
            write(0, false).beside,
            [("cu_3".to_owned(), "cu".to_owned())]
        );
        theirs("cu_4q.dat");
        let written = write(1, false);
        assert_eq!(written.beside, [("cu_5".to_owned(), "cu_2".to_owned())]);
        of("cu_5", written, "cu_4q.dat");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Two windows write a set for one group at a time, one of them without a part
    /// of it: the files under one stem are still of one run.
    #[test]
    fn sets_written_at_the_same_time_do_not_mix() {
        let dir = std::env::temp_dir().join(format!("xafsview_mix_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let groups = groups_of(&["cu"], |_| Some("cu.dat".into()));
        let identity = provenance_identity(&groups[0]);
        std::fs::create_dir_all(&dir).unwrap();
        for round in 0..300 {
            if round % 3 == 0 {
                std::fs::remove_dir_all(&dir).unwrap();
                std::fs::create_dir_all(&dir).unwrap();
            }
            let at_once = std::sync::Barrier::new(2);
            let write = |window: usize| {
                let mut places = FEFFIT.session_places(&groups, &[0], |_| Some(dir.clone()));
                let text = format!("{identity}\n{}", format!("{round} {window}\n").repeat(500));
                let contents = |i| (window == 0 || i < 3).then(|| text.clone());
                at_once.wait();
                let written = places.write(0, std::array::from_fn(contents));
                assert_eq!(written.failed, [""; 0]);
                (written.paths.len(), window)
            };
            std::thread::scope(|s| {
                let windows = [0, 1].map(|window| s.spawn(move || write(window)));
                let written = windows.map(|window| window.join().unwrap());
                assert_eq!(written, [(6, 0), (3, 1)]);
            });
            let mut runs: BTreeMap<String, HashSet<String>> = BTreeMap::new();
            for (name, text) in texts(&dir) {
                assert!(name.starts_with("cu"), "{name} is left");
                let stem = name.rsplit_once('.').unwrap().0;
                let stem = stem[..stem.len() - 1].to_owned();
                runs.entry(stem).or_default().insert(text);
            }
            assert!(runs.values().all(|of| of.len() == 1), "{:?}", runs.keys());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A file of the set that cannot be replaced: those beside it stay as they
    /// are, and no new one is left there.
    #[cfg(unix)]
    #[test]
    fn a_set_that_cannot_be_written_changes_no_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("xafsview_set_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let groups = groups_of(&["cu"], |_| Some("cu.dat".into()));
        let text = |run: &str| format!("{}{run}", provenance_identity(&groups[0]));
        for name in ["cur.chi", "cue.bkg"] {
            std::fs::write(dir.join(name), text("earlier")).unwrap();
        }
        let locked = std::fs::Permissions::from_mode(0o400);
        std::fs::set_permissions(dir.join("cue.bkg"), locked).unwrap();
        let before = texts(&dir);
        let mut places = CHI.session_places(&groups, &[0], |_| Some(dir.clone()));
        let written = places.write(0, std::array::from_fn(|_| Some(text("now"))));
        assert_eq!(written.paths, [""; 0].map(PathBuf::from));
        let failed = [
            "cue.bkg: Permission denied (os error 13)",
            "cuk.chi: not written without cue.bkg",
            "cur.chi: not written without cue.bkg",
            "cuk.bkg: not written without cue.bkg",
        ];
        assert_eq!(written.failed, failed);
        assert_eq!(texts(&dir), before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An empty file of a name, as older versions left them, does not send a run to
    /// another name, nor does a hidden one, which goes with the write.
    #[test]
    fn what_a_stopped_program_left_is_in_nobodys_way() {
        let dir = std::env::temp_dir().join(format!("xafsview_stopped_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".feff.files")).unwrap();
        let left = [
            "cuk.chi",
            "cue.bkg",
            "cuq.dat",
            "feff0001.dat",
            ".feff.saving",
        ];
        for name in left {
            std::fs::write(dir.join(name), "").unwrap();
        }
        for name in [".cuk.chi.saving", ".cur.chi.saving", ".cuk.dat.saving"] {
            std::fs::write(dir.join(name), "a part").unwrap();
        }
        std::fs::write(dir.join(".feff.files/feff0002.dat"), "a part").unwrap();
        let groups = groups_of(&["cu"], |_| Some("cu.dat".into()));
        let text = provenance_identity(&groups[0]);
        let of_group = CHI.session_places(&groups, &[0], |_| Some(dir.clone()));
        let written = { of_group }.write(0, std::array::from_fn(|_| Some(text.clone())));
        assert_eq!(written.failed, [""; 0]);
        let of_group = FEFFIT.session_places(&groups, &[0], |_| Some(dir.clone()));
        let data = std::array::from_fn(|i| (i != 2 && i < 4).then(|| text.clone()));
        let written = { of_group }.write(0, data);
        assert_eq!(written.failed, [""; 0]);
        let ran = run_into(&dir, "feff", |made| {
            std::fs::write(made.join("feff0001.dat"), "a path").map_err(|e| e.to_string())
        });
        assert_eq!(ran.unwrap_or_else(|e| panic!("{e}")).0, dir);
        let now = texts(&dir);
        let whole = |(name, text): (&'static str, &str)| (name.to_owned(), text.to_owned());
        let set = ["cue.bkg", "cuk.bkg", "cuk.chi", "cur.chi"];
        let data = ["cuk.dat", "cuk.fit", "cur.dat"];
        let of_group = set.iter().chain(&data).map(|&name| whole((name, &text)));
        let others = [("cuq.dat", ""), ("feff0001.dat", "a path")].map(whole);
        assert_eq!(now, of_group.chain(others).collect());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The set goes on to its next place, and a typed name is refused.
    #[test]
    fn a_name_that_another_program_writes_is_not_waited_for() {
        let dir = std::env::temp_dir().join(format!("xafsview_held_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let groups = groups_of(&["cu"], |_| Some("cu.dat".into()));
        let owner = Owner::of_group(&groups, 0);
        let text = provenance_identity(&groups[0]);
        let contents = || std::array::from_fn(|_| Some(text.clone()));
        let write = || {
            let mut places = CHI.session_places(&groups, &[0], |_| Some(dir.clone()));
            places.write(0, contents()).whole().unwrap().paths[0].clone()
        };
        let typed = || {
            let stem = CHI.typed_stem("cu").unwrap();
            CHI.write_typed(Some(&dir), &stem, &owner, contents(), &Sources::of(&groups))
        };
        let theirs = claim(&dir.join("cur.chi"), false, Duration::ZERO).unwrap();
        assert_eq!(write(), dir.join("cu_2k.chi"));
        let failed = [
            "cur.chi: another program is writing the file",
            "cuk.chi: not written without cur.chi",
            "cue.bkg: not written without cur.chi",
            "cuk.bkg: not written without cur.chi",
        ];
        assert_eq!(typed().failed, failed);
        let of_another = "# data  : theirs\r\n# chi: from theirs.dat\r\n";
        theirs.write(of_another.as_bytes()).unwrap();
        theirs.take_place().unwrap();
        let mut failed = failed;
        if cfg!(windows) {
            // Nobody can read there whose it is until it is given back.
            failed[0] = "cur.chi: another file has this name already";
        }
        assert_eq!(typed().failed, failed, "a set is not whole with one of it");
        drop(theirs);
        assert_eq!(write(), dir.join("cu_2k.chi"));
        assert_eq!(texts(&dir)["cur.chi"], of_another);
        assert_eq!(typed().whole().unwrap().paths.len(), 4);
        assert_eq!(write(), dir.join("cuk.chi"));
        assert_eq!(texts(&dir).len(), 8);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// One of them cannot take its place at the last moment.
    #[test]
    fn files_that_took_their_places_leave_them_again() {
        let dir = std::env::temp_dir().join(format!("xafsview_back_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), "earlier").unwrap();
        let ready = |name: &str| {
            let path = dir.join(name);
            let name = Name::claim(&path, b"new", |_, _| true).unwrap();
            name.new.write(name.content).unwrap();
            let mut ready = name.ready().unwrap();
            ready.note = Some("not as before".to_owned());
            ready
        };
        let new = ["a", "b", "c", "d"].map(ready);
        std::fs::create_dir_all(dir.join("c/theirs")).unwrap();
        let (path, _) = move_all(new.into()).unwrap_err();
        assert_eq!(path, dir.join("c"));
        std::fs::remove_dir_all(dir.join("c")).unwrap();
        assert_eq!(texts(&dir), [("a".to_owned(), "earlier".to_owned())].into());
        assert_eq!(take_notes(), BTreeSet::new());

        move_all(["a", "b", "c"].map(ready).into()).unwrap();
        assert!(texts(&dir).into_values().eq(["new"; 3]));
        let note = format!("{}: not as before", dir.display());
        assert_eq!(take_notes(), [note].into(), "one of all in a folder");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Runs itself again where a file cannot grow past 8 blocks, which looks like a
    /// full disk.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_full_disk_leaves_every_file_as_it_was() {
        const DIR: &str = "XAFSVIEW_FULL_DISK_TEST";
        const TOO_LARGE: &str = "File too large (os error 27)";
        let Some(dir) = std::env::var_os(DIR).map(PathBuf::from) else {
            let dir = std::env::temp_dir().join(format!("xafsview_full_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("large"), "a path\n".repeat(9000)).unwrap();
            let again = std::process::Command::new("/bin/sh")
                .args([
                    "-c",
                    "trap '' XFSZ; ulimit -f 8; exec \"$0\" --exact \"$1\"",
                ])
                .arg(std::env::current_exe().unwrap())
                .arg("outputs::tests::a_full_disk_leaves_every_file_as_it_was")
                .env(DIR, &dir)
                .output()
                .unwrap();
            std::fs::remove_dir_all(dir).unwrap();
            let told = String::from_utf8_lossy(&again.stdout);
            assert!(told.contains("1 passed"), "{told}");
            return;
        };
        let out = dir.join("out");
        let groups = groups_of(&["cu"], |_| None);
        let of_run = |run: &str| -> [Option<String>; 4] {
            let text = format!("{}{run}", provenance_identity(&groups[0]));
            let large = text.repeat(9000);
            [&text, &text, &large, &text].map(|text| Some(text.clone()))
        };
        let small = |run| of_run(run).map(|text| text.filter(|text| text.len() < 8000));
        let write = |contents| {
            let mut places = CHI.session_places(&groups, &[0], |_| Some(out.clone()));
            places.write(0, contents)
        };
        assert_eq!(write(small("earlier")).failed, [""; 0]);
        let before = texts(&out);
        assert!(before.keys().eq(["cuk.bkg", "cuk.chi", "cur.chi"]));
        let failed = [
            format!("cue.bkg: {TOO_LARGE}"),
            "cuk.chi: not written without cue.bkg".to_owned(),
            "cur.chi: not written without cue.bkg".to_owned(),
            "cuk.bkg: not written without cue.bkg".to_owned(),
        ];
        assert_eq!(write(of_run("now")).failed, failed);
        assert_eq!(texts(&out), before);
        let stem = CHI.typed_stem("cu").unwrap();
        let owner = Owner::of_group(&groups, 0);
        let typed = CHI.write_typed(
            Some(&out),
            &stem,
            &owner,
            of_run("now"),
            &Sources::of(&groups),
        );
        assert_eq!(typed.failed, failed);
        let path = out.join("cuk.chi");
        let e = write_named(&path, &"text".repeat(9000)).unwrap_err();
        assert_eq!(e.to_string(), TOO_LARGE);
        assert_eq!(texts(&out), before);
        // They are still the group's.
        assert_eq!(write(small("now")).paths[0], path);

        let before = texts(&out);
        let ran = run_into(&out, "feff", |made| {
            for (name, of) in [("a.dat", "out/cuk.chi"), ("cuk.chi", "large")] {
                std::os::unix::fs::symlink(dir.join(of), made.join(name)).unwrap();
            }
            Ok(())
        });
        let Err(failed) = ran else {
            panic!("it is written");
        };
        let path = out.join("feff_2/cuk.chi");
        let why = format!("write {}: {TOO_LARGE}", path.display());
        assert!(failed.to_string().starts_with(&why), "{failed}");
        failed.clear();
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), before.len());
        assert_eq!(texts(&out), before);
    }

    #[test]
    fn a_run_that_differs_in_unset_memory_alone_is_the_same_run() {
        let dir = std::env::temp_dir().join(format!("xafsview_unset_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let run = |path: &str, memory: &str| {
            let ran = run_into(&dir, "feff", |made| {
                let all = UNSET.map(|name| (name, memory));
                for (name, text) in all.into_iter().chain([("feff0001.dat", path)]) {
                    std::fs::write(made.join(name), text).map_err(|e| e.to_string())?;
                }
                Ok(())
            });
            ran.unwrap_or_else(|e| panic!("{e}")).0
        };
        assert_eq!(run("a path", "0.0"), dir);
        let first = texts(&dir);
        assert_eq!(run("a path", "4E+25"), dir);
        assert_eq!(texts(&dir), first);
        std::fs::remove_file(dir.join("gg.dat")).unwrap();
        assert_eq!(run("a path", "0.0"), dir);
        assert_eq!(texts(&dir), first);

        let second = dir.join("feff_2");
        assert_eq!(run("another", "0.0"), second);
        assert_eq!(run("another", "4E+25"), second);
        assert_eq!(
            std::fs::read_to_string(second.join("gg.dat")).unwrap(),
            "0.0"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The same run again is written there, and any other is not.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_takes_no_new_file_keeps_what_it_has() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let dir = std::env::temp_dir().join(format!("xafsview_closed_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let groups = groups_of(&["cu"], |_| Some("cu.dat".into()));
        let owner = Owner::of_group(&groups, 0);
        let of_run = |run: &str| -> [Option<String>; 4] {
            let text = format!("{}{run}", provenance_identity(&groups[0]));
            std::array::from_fn(|_| Some(text.clone()))
        };
        let write = |typed: bool, run: &str| {
            if typed {
                let stem = CHI.typed_stem("cu").unwrap();
                CHI.write_typed(
                    Some(&dir),
                    &stem,
                    &owner,
                    of_run(run),
                    &Sources::of(&groups),
                )
            } else {
                let mut places = CHI.session_places(&groups, &[0], |_| Some(dir.clone()));
                places.write(0, of_run(run))
            }
        };
        let run = |text: &str| {
            let ran = run_into(&dir, "feff", |made| {
                std::fs::write(made.join("feff0001.dat"), text).map_err(|e| e.to_string())
            });
            ran.map(|(folder, ())| folder).map_err(|failed| {
                let why = failed.why.clone();
                failed.clear();
                why
            })
        };
        assert_eq!(write(false, "earlier").paths.len(), 4);
        assert_eq!(run("a path"), Ok(dir.clone()));
        let which = || dir.join("cuk.chi").metadata().unwrap().ino();
        let (before, first) = (texts(&dir), which());
        let mode = |mode| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode));
        for closed in [false, true] {
            mode(if closed { 0o500 } else { 0o700 }).unwrap();
            for typed in [false, true] {
                assert_eq!(write(typed, "earlier").paths.len(), 4, "typed: {typed}");
            }
            assert_eq!(run("a path"), Ok(dir.clone()));
            assert_eq!(which(), first, "it is left as it is");
        }
        let why = "no new file can be made in its folder: Permission denied (os error 13)";
        for typed in [false, true] {
            let written = write(typed, "now");
            assert_eq!(written.failed[0], format!("cuk.chi: {why}"));
            assert_eq!(written.paths.len(), 0);
        }
        let first = dir.join("feff0001.dat");
        let refused = format!("write {}: {why}", first.display());
        assert_eq!(run("another"), Err(refused));
        assert_eq!(texts(&dir), before);
        mode(0o700).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_typed_name_stays_the_link_or_the_pipe_it_is() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("xafsview_link_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("there")).unwrap();
        let there = dir.join("there/cu.dat");
        std::fs::write(&there, "earlier").unwrap();
        std::fs::set_permissions(&there, std::fs::Permissions::from_mode(0o640)).unwrap();
        for (link, to) in [("a.dat", "there/cu.dat"), ("b.dat", "there/none.dat")] {
            std::os::unix::fs::symlink(to, dir.join(link)).unwrap();
            write_named(&dir.join(link), "now").unwrap();
            assert_eq!(dir.join(link).read_link().unwrap(), Path::new(to));
            assert_eq!(std::fs::read_to_string(dir.join(to)).unwrap(), "now");
        }
        let mode = there.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
        let names = || std::fs::read_dir(dir.join("there")).unwrap().count();
        assert_eq!(names(), 2);

        let pipe = dir.join("pipe");
        let made = std::process::Command::new("/usr/bin/mkfifo")
            .arg(&pipe)
            .status();
        assert!(made.unwrap().success());
        let reads = {
            let pipe = pipe.clone();
            std::thread::spawn(move || std::fs::read_to_string(pipe).unwrap())
        };
        write_named(&pipe, "text").unwrap();
        assert_eq!(reads.join().unwrap(), "text");
        assert!(!pipe.metadata().unwrap().is_file());
        assert!(write_named(&dir.join("there"), "text").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A Save Items table with rows of made groups is replaced only by one that
    /// has a row of each of them.
    #[test]
    fn a_table_of_made_groups_goes_over_one_of_the_same() {
        let dir = std::env::temp_dir().join(format!("xafsview_made_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // The first is read from a file, the others are made alike.
        let groups = groups_of(&["cu", "m", "m", "m"], |i| {
            (i == 0).then(|| "cu.dat".into())
        });
        let save = |dir: &Path, of: &[usize]| {
            let rows: Vec<Row> = of.iter().map(|&i| Row::of(&groups, i)).collect();
            let row = |row: &Row| format!("{}\n{}1\n", row.named, items_row_label(&row.label));
            let text = format!(
                "{ITEMS_TITLE}n\n{}",
                rows.iter().map(row).collect::<String>()
            );
            let no_sources = Sources::of(&[]);
            let place = SAVE_ITEMS.place(&no_sources, "", Some(dir.to_owned()), Owner::Table(rows));
            let written = place.write([(); 8].map(|()| Some(text.clone())));
            assert_eq!(written.failed, [""; 0]);
            let first = |n: &u32| dir.join(format!("{}_e0.txt", numbered("save_items", *n)));
            (1..).find(|n| written.paths[0] == first(n)).unwrap()
        };
        assert_eq!(save(&dir, &[0]), 1);
        assert_eq!(save(&dir, &[0, 1]), 1, "a made group more");
        assert_eq!(save(&dir, &[0, 1]), 1, "again");
        assert_eq!(save(&dir, &[0, 2]), 2, "another in its place");
        assert_eq!(save(&dir, &[0, 1, 2]), 1, "both");
        assert_eq!(save(&dir, &[0, 1]), 3, "one of the two");
        assert_eq!(save(&dir, &[0]), 4, "none of them");
        assert_eq!(save(&dir, &[3, 2, 0, 1]), 1, "one more");
        // In another folder, or by the next start of the program.
        let earlier = dir.join("earlier");
        std::fs::create_dir(&earlier).unwrap();
        let table = "save_items_n.txt";
        std::fs::copy(dir.join(table), earlier.join(table)).unwrap();
        assert_eq!(save(&earlier, &[3, 2, 0, 1]), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A write anywhere else would not ask whose file it replaces, nor would a
    /// name made up elsewhere have to be a [`plain_name`].
    #[test]
    fn no_other_module_writes_a_file() {
        const WRITES: [&str; 9] = [
            "fs::write",
            "fs::copy",
            "fs::rename",
            "fs::hard_link",
            "File::create",
            "File::options",
            "OpenOptions",
            "NewFile",
            "set_file_name(format!",
        ];
        let found = found_outside("outputs.rs", &WRITES);
        assert!(found.is_empty(), "{found:#?}");
        // Here one goes to what is no regular file, and the others through `claim`.
        let own = code_of(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/outputs.rs"));
        let writes = [
            "fs::write(",
            "File::create(",
            "write_all(",
            "NewFile::beside(",
        ];
        let writes = writes.map(|write| own.matches(write).count());
        assert_eq!(writes, [0, 1, 1, 1]);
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
        let sources = Sources::of(&[]);
        XMU.place(&sources, "out", Some(root.clone()), Owner::Scan(None))
            .write([None]);
        assert!(!root.exists(), "there is no output");
        for (dir, typed) in [("Feffit/own", false), ("Autobk/typed", true)] {
            let dir = root.join(dir);
            let content = [Some("e mu\n".to_owned())];
            let written = if typed {
                let stem = XMU.typed_stem("out.xmu").unwrap();
                XMU.write_typed(Some(&dir), &stem, &Owner::Scan(None), content, &sources)
            } else {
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
