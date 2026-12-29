//! The project file as a user and other programs meet it: what comes back,
//! what is refused and with which words, and what a failed save leaves.

#[path = "common/tree.rs"]
mod tree;

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};
use std::{env, io, thread};

use feffit::project::{
    self, Attribute, Attributes, Data, FORMAT_VERSION, FileState, Grid, Group, Link, Member,
    ProjectError, Value, save,
};
use rust_hdf5::format::messages::filter::FilterPipeline;
use rust_hdf5::{DatatypeMessage, H5Dataset, H5File, H5Group, HBool, StorageLayout};
use tree::{Folder, Rng, contents};

/// Notes the largest single request for memory, and the most that was held
/// at a time.
struct Watched;

static LARGEST: AtomicUsize = AtomicUsize::new(0);
static HELD: AtomicUsize = AtomicUsize::new(0);
static MOST_HELD: AtomicUsize = AtomicUsize::new(0);

impl Watched {
    fn take(size: usize) {
        LARGEST.fetch_max(size, Ordering::Relaxed);
        let held = HELD.fetch_add(size, Ordering::Relaxed) + size;
        MOST_HELD.fetch_max(held, Ordering::Relaxed);
    }
}

unsafe impl GlobalAlloc for Watched {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        Watched::take(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(memory, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        Watched::take(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, memory: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        Watched::take(size);
        HELD.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.realloc(memory, layout, size) }
    }
}

#[global_allocator]
static MEMORY: Watched = Watched;

/// Opens `path` and returns what was asked for in one piece at most, too.
fn open_watched(path: &Path) -> (Result<Group, ProjectError>, usize) {
    LARGEST.store(0, Ordering::Relaxed);
    let opened = open(path);
    (opened, LARGEST.load(Ordering::Relaxed))
}

/// Opens `path` and returns the most memory that took at a time, too.
fn open_held(path: &Path) -> (Result<Group, ProjectError>, usize) {
    let before = HELD.load(Ordering::Relaxed);
    MOST_HELD.store(before, Ordering::Relaxed);
    let opened = open(path);
    (opened, MOST_HELD.load(Ordering::Relaxed) - before)
}

/// Replaces whatever project is at `path`.
fn write(path: &Path, root: &Group) -> Result<Option<String>, ProjectError> {
    write_over(path, root, None).map(|(_, note)| note)
}

fn write_over(
    path: &Path,
    root: &Group,
    expected: Option<FileState>,
) -> Result<(FileState, Option<String>), ProjectError> {
    save(path, root, "a test", "1.2.3", expected)
}

fn open(path: impl AsRef<Path>) -> Result<Group, ProjectError> {
    project::open(path).map(|(root, _)| root)
}

fn group<const N: usize>(members: [(&str, Member); N]) -> Group {
    Group {
        members: members
            .map(|(name, member)| (name.to_owned(), member))
            .into(),
        ..Group::default()
    }
}

fn text(text: &str) -> Value {
    Value::Text(text.to_owned())
}

fn texts(texts: &[&str]) -> Value {
    Value::Texts(texts.iter().map(|text| text.to_string()).collect())
}

/// Numbers that a text, a comparison or a careless conversion changes.
fn odd_numbers() -> Vec<f64> {
    vec![
        0.0,
        -0.0,
        f64::NAN,
        f64::from_bits(0xfff8_0000_0000_0001),
        f64::from_bits(0x7ff0_0000_0000_0001),
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(1),
        -f64::MIN_POSITIVE / 3.0,
        f64::MAX,
        0.1 + 0.2,
    ]
}

/// A little of everything a tree can hold.
fn everything() -> Group {
    let grid = |rows, columns, values| Value::Grid(Grid::new(rows, columns, values).unwrap());
    let long = |n: usize| "가나다".chars().cycle().take(n).collect::<String>();
    let mut described = Data::from(Value::Reals(vec![1.5, 2.5]));
    described
        .attributes
        .insert("units".into(), Attribute::Text("eV".into()));
    described
        .attributes
        .insert("empty".into(), Attribute::Text(String::new()));
    let mut noted_bytes = Data::from(Value::Bytes((0..=255).collect()));
    noted_bytes
        .attributes
        .insert("note".into(), Attribute::Whole(1));
    let mut numbers = BTreeMap::new();
    for (i, x) in odd_numbers().into_iter().enumerate() {
        numbers.insert(format!("n{i}"), Value::Real(x).into());
    }
    let mut root = group([
        (
            "numbers",
            Member::Group(Group {
                members: numbers,
                ..Group::default()
            }),
        ),
        ("no", Value::Flag(false).into()),
        ("yes", Value::Flag(true).into()),
        ("least", Value::Whole(i64::MIN).into()),
        ("most", Value::Whole(i64::MAX).into()),
        ("reals", Value::Reals(odd_numbers()).into()),
        ("reals none", Value::Reals(vec![]).into()),
        ("reals all alike", Value::Reals(vec![0.0; 2_000_000]).into()),
        (
            "wholes",
            Value::Wholes(vec![i64::MIN, -1, 0, i64::MAX]).into(),
        ),
        ("wholes none", Value::Wholes(vec![]).into()),
        ("grid", grid(2, 5, odd_numbers()[..10].to_vec()).into()),
        ("grid of one", grid(1, 1, vec![-0.0]).into()),
        ("grid without rows", grid(0, 3, vec![]).into()),
        ("grid without columns", grid(3, 0, vec![]).into()),
        ("bytes", Value::Bytes((0..=255).collect()).into()),
        ("bytes again", Value::Bytes((0..=255).collect()).into()),
        (
            "bytes elsewhere",
            group([("..", Value::Bytes((0..=255).collect()).into())]).into(),
        ),
        ("bytes noted", noted_bytes.into()),
        ("bytes none", Value::Bytes(vec![]).into()),
        ("bytes none again", Value::Bytes(vec![]).into()),
        ("text", text("Fe foil / 철 \"300 K\"\r\n\t").into()),
        ("text none", text("").into()),
        ("text blank", text("  ").into()),
        ("text with a nul", text("a\0b").into()),
        ("text ending in nul", text("a\0").into()),
        ("text of one nul", text("\0").into()),
        ("text that looks like json", text("[\"a\"]").into()),
        (
            "text at the limit",
            text(&"x".repeat(rust_hdf5::MAX_COMPACT_DATA)).into(),
        ),
        (
            "text over the limit",
            text(&"x".repeat(rust_hdf5::MAX_COMPACT_DATA + 1)).into(),
        ),
        ("text long", text(&long(100_000)).into()),
        ("text long with a nul", text(&(long(100_000) + "\0")).into()),
        ("texts", texts(&["", "a", "철", "a", "", "/", "a/b"]).into()),
        ("texts none", texts(&[]).into()),
        ("texts of one empty", texts(&[""]).into()),
        ("texts with a nul", texts(&["a", "b\0", ""]).into()),
        (
            "texts uneven",
            Value::Texts(
                (0..3000)
                    .map(|i| if i == 7 { long(20_000) } else { i.to_string() })
                    .collect(),
            )
            .into(),
        ),
        ("described", described.into()),
        ("empty group", Group::default().into()),
        (
            "철 / foil".replace('/', "-").as_str(),
            Value::Whole(1).into(),
        ),
        ("..", Value::Whole(2).into()),
        ("link", Member::Link(Link::new("/link", "/described"))),
        (
            "links",
            group([
                ("a", Value::Whole(3).into()),
                (
                    "beside",
                    Member::Link(Link::new("/links/beside", "/links/a")),
                ),
                ("around", Member::Link(Link::new("/links/around", "/links"))),
                ("out", Member::Link(Link::new("/links/out", "/.."))),
                (
                    "over",
                    Member::Link(Link::new("/links/over", "/numbers/n1")),
                ),
            ])
            .into(),
        ),
    ]);
    root.attributes = [
        ("whole".to_owned(), Attribute::Whole(-7)),
        ("text".to_owned(), Attribute::Text("철".into())),
        (
            "texts".to_owned(),
            Attribute::Texts(vec!["a".into(), "".into(), "a".into()]),
        ),
        ("texts none".to_owned(), Attribute::Texts(vec![])),
    ]
    .into();
    root
}

#[test]
fn everything_comes_back_as_it_was() {
    let folder = Folder::new("everything");
    let path = folder.join("a.h5");
    let root = everything();
    write(&path, &root).unwrap();
    let back = contents(&open(&path).unwrap());
    for (place, value) in contents(&root) {
        assert_eq!(back.get(&place), Some(&value), "{place}");
    }
    assert_eq!(back.len(), contents(&root).len());
}

impl Rng {
    fn some_numbers(&mut self) -> Vec<f64> {
        let n = [0, 1, 2, 3, 700][self.below(5)];
        self.numbers(n)
    }

    fn value(&mut self) -> Value {
        match self.below(9) {
            0 => Value::Flag(self.below(2) == 1),
            1 => Value::Whole(self.next() as i64),
            2 => Value::Real(f64::from_bits(self.next())),
            3 => Value::Text(self.text()),
            4 => Value::Wholes((0..self.below(5)).map(|_| self.next() as i64).collect()),
            5 => Value::Reals(self.some_numbers()),
            6 => {
                let (values, rows) = (self.some_numbers(), 1 + self.below(3));
                let columns = values.len() / rows;
                let values = values[..rows * columns].to_vec();
                Value::Grid(Grid::new(rows, columns, values).unwrap())
            }
            7 => Value::Texts((0..self.below(5)).map(|_| self.text()).collect()),
            _ => Value::Bytes((0..self.below(300)).map(|_| self.next() as u8).collect()),
        }
    }

    fn group(&mut self, depth: usize) -> Group {
        let mut group = Group::default();
        for _ in 0..self.below(7) {
            let name = self.text().replace(['/', '\0'], "_") + "n";
            let member = match self.below(4) {
                0 if depth < 4 => Member::Group(self.group(depth + 1)),
                _ => Member::Data(Data::from(self.value())),
            };
            group.members.insert(name, member);
        }
        let texts = [self.text(), self.text()].map(|text| text.replace('\0', ""));
        match self.below(4) {
            0 => group
                .attributes
                .insert("a".into(), Attribute::Whole(self.next() as i64)),
            1 => group
                .attributes
                .insert("b".into(), Attribute::Texts(texts.into())),
            2 => group
                .attributes
                .insert("c".into(), Attribute::Text(texts.concat())),
            _ => None,
        };
        group
    }

    /// A tree with links from any group to any member.
    fn tree(&mut self) -> Group {
        let mut root = self.group(0);
        let found = contents(&root);
        let places: Vec<&String> = found.keys().filter(|place| !place.contains('@')).collect();
        let homes: Vec<&&String> = places.iter().filter(|p| p.ends_with('/')).collect();
        for n in 0..self.below(6) {
            let target = places[self.below(places.len())];
            if target == "/" {
                continue;
            }
            let home = homes[self.below(homes.len())];
            let place = format!("{home}link{n}");
            let link = Member::Link(Link::new(&place, target));
            let mut group = &mut root;
            for name in home.split('/').filter(|name| !name.is_empty()) {
                group = match group.members.get_mut(name) {
                    Some(Member::Group(group)) => group,
                    other => panic!("{home}: {other:?}"),
                };
            }
            group.members.insert(format!("link{n}"), link);
        }
        root
    }
}

#[test]
fn a_tree_made_at_random_comes_back_as_it_was() {
    let folder = Folder::new("random");
    let path = folder.join("a.h5");
    for seed in 1..=300 {
        let root = Rng(seed).tree();
        write(&path, &root).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        let back = open(&path).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        assert_eq!(contents(&back), contents(&root), "seed {seed}");
    }
}

/// Every dataset below `from`.
fn datasets(file: &H5File, from: &H5Group, place: &str, found: &mut Vec<(String, H5Dataset)>) {
    for name in from.dataset_names().unwrap() {
        let place = format!("{place}/{name}");
        if let Ok(dataset) = file.dataset(&place) {
            found.push((place, dataset));
        }
    }
    for name in from.group_names().unwrap() {
        datasets(
            file,
            &from.group(&name).unwrap(),
            &format!("{place}/{name}"),
            found,
        );
    }
}

/// As many members as `count` with `bytes` in each, their names as short as
/// they can be.
fn copies(bytes: &[u8], count: usize) -> Group {
    let letters: Vec<char> = ('!'..='~').filter(|c| !"./".contains(*c)).collect();
    let name = |i: usize| match i.checked_sub(letters.len()) {
        None => letters[i].to_string(),
        Some(i) => String::from_iter([letters[i / letters.len()], letters[i % letters.len()]]),
    };
    let copies = (0..count).map(|i| (name(i), Value::Bytes(bytes.to_vec()).into()));
    Group {
        members: copies.collect(),
        ..Group::default()
    }
}

#[test]
fn equal_bytes_are_in_the_file_once_unless_they_are_many() {
    let folder = Folder::new("equal");
    let path = folder.join("a.h5");
    let mut rng = Rng(5);
    let size = |bytes: &[u8], count| {
        let root = copies(bytes, count);
        write(&path, &root).unwrap();
        assert!(open(&path).unwrap() == root, "{count} of {}", bytes.len());
        fs::metadata(&path).unwrap().len() as usize
    };
    for (length, once) in [(5_000, true), (16_512, true), (16_513, false)] {
        let bytes: Vec<u8> = (0..length).map(|_| rng.next() as u8).collect();
        let (one, more) = (size(&bytes, 1), size(&bytes, 101));
        assert!(one > length);
        assert_eq!(more - one < length, once, "{length}: {one}, {more}");
    }
    // The most to read from the shortest file.
    size(&[0; 16_512], 1_000);
}

#[test]
fn every_value_lies_under_a_checksum() {
    let folder = Folder::new("checksum");
    let path = folder.join("a.h5");
    write(&path, &everything()).unwrap();
    let file = H5File::open(&path).unwrap();
    let mut found = Vec::new();
    datasets(&file, &file.root_group(), "", &mut found);
    assert!(found.len() > 40, "{}", found.len());
    for (place, dataset) in found {
        let checked = match dataset.storage_layout().unwrap() {
            StorageLayout::Compact => true,
            StorageLayout::Chunked => dataset.filters().unwrap().iter().any(|f| f.id == 3),
            _ => dataset.total_elements().unwrap() == 0,
        };
        assert!(checked, "{place}");
    }
}

#[test]
fn what_the_file_cannot_hold_is_refused_with_its_place() {
    let folder = Folder::new("refused");
    let path = folder.join("a.h5");
    let mut encoded = Data::from(text("x"));
    encoded
        .attributes
        .insert("encoding".into(), Attribute::Text("json".into()));
    let mut noted = Group::default();
    noted.attributes.insert(
        "note".into(),
        Attribute::Texts(vec!["a".into(), "a\0b".into()]),
    );
    let mut listed = Group::default();
    let many = Attribute::Texts(vec![String::new(); 257]);
    listed.attributes.insert("list".into(), many);
    let mut nested = Group::default();
    for _ in 0..40 {
        nested = group([("g", nested.into())]);
    }
    let mut headed = Group::default();
    headed
        .attributes
        .insert("format".into(), Attribute::Text("x".into()));
    let one = || Member::from(Value::Whole(1));
    let link = |place: &str, target: &str| Member::Link(Link::new(place, target));
    for (root, message) in [
        (group([("", one())]), "/: has a member named \"\""),
        (group([(".", one())]), "/: has a member named \".\""),
        (
            group([("g", group([("a/b", one())]).into())]),
            "/g: has a member named \"a/b\"",
        ),
        (group([("a\0b", one())]), "/: has a member named \"a\\0b\""),
        (group([("g", noted.into())]), "/g@note: has a NUL"),
        (
            group([("g", listed.into())]),
            "/g@list: has 257 texts, over 256",
        ),
        (
            group([("t", encoded.into())]),
            "/t@encoding: is written by the saving itself",
        ),
        (
            group([("g", group([("l", link("/g/l", "/t"))]).into())]),
            "/g/l: leads to /t, where nothing is",
        ),
        (
            group([("l", link("/l", "/"))]),
            "/l: leads to /, where nothing is",
        ),
        (
            group([("l", link("/g/l", "/t")), ("t", one())]),
            "/l: leads to ../t, out of the project",
        ),
        (
            group([("a", link("/a", "/b")), ("b", link("/b", "/a"))]),
            "/a: leads to /b, which is a link itself",
        ),
        (
            group([
                ("a", link("/a", "/g")),
                ("b", link("/b", "/a/x")),
                ("g", group([("x", one())]).into()),
            ]),
            "/b: leads to /a/x, where nothing is",
        ),
        (nested, "/g/g/g"),
        (headed, "/@format: is written by the saving itself"),
    ] {
        let error = write(&path, &root).unwrap_err().to_string();
        assert!(error.starts_with(message), "{error}");
        assert!(!path.exists(), "{message}");
    }
}

#[test]
fn a_name_longer_than_the_file_can_keep_is_refused() {
    let folder = Folder::new("names");
    let path = folder.join("a.h5");
    let noted = |length: usize| {
        let name = "é".repeat(length / 2) + &"x".repeat(length % 2);
        Attributes::from([(name, Attribute::Whole(1))])
    };
    let on_group = |length| {
        let attributes = noted(length);
        let members = BTreeMap::new();
        group([(
            "g",
            Member::Group(Group {
                attributes,
                members,
            }),
        )])
    };
    let on_value = |length| {
        let mut value = Data::from(text("x"));
        value.attributes = noted(length);
        group([("t", value.into())])
    };
    let led_to = |length: usize| {
        let name = "x".repeat(length - 1);
        let link = Member::Link(Link::new("/l", &format!("/{name}")));
        group([("l", link), (&name, Value::Whole(1).into())])
    };
    let check = |most: usize, root: &dyn Fn(usize) -> Group, message| {
        write(&path, &root(most)).unwrap();
        assert_eq!(contents(&open(&path).unwrap()), contents(&root(most)));
        let error = write(&path, &root(most + 1)).unwrap_err().to_string();
        assert!(error.starts_with(message), "{error}");
    };
    check(
        65_534,
        &on_group,
        "/g: has an attribute with a name of 65535 bytes",
    );
    check(
        65_534,
        &on_value,
        "/t: has an attribute with a name of 65535 bytes",
    );
    check(
        65_535,
        &led_to,
        "/l: leads to a place with a name of 65536 bytes",
    );
}

/// A file made by `fill` that says it is a project of `version`.
fn foreign(path: &Path, version: i64, fill: impl FnOnce(&H5File)) {
    let file = H5File::create(path).unwrap();
    file.set_attr_string("format", "xafsview-project").unwrap();
    file.set_attr_numeric("format_version", &version).unwrap();
    file.set_attr_string("creator", "XAFSView").unwrap();
    file.set_attr_string("creator_version", "9.8.7").unwrap();
    fill(&file);
    file.close().unwrap();
}

#[test]
fn the_format_and_its_version_are_asked_before_the_rest() {
    let folder = Folder::new("version");
    let path = folder.join("a.h5");
    // Nothing a project of this version can hold.
    let unknown = |file: &H5File| {
        file.new_dataset::<f32>().shape([3]).create("x").unwrap();
    };
    foreign(&path, 2, unknown);
    assert_eq!(
        open(&path).unwrap_err().to_string(),
        "the project has format version 2, written by XAFSView 9.8.7; \
         this program reads up to version 1"
    );
    foreign(&path, 0, unknown);
    assert_eq!(
        open(&path).unwrap_err().to_string(),
        "the project has format version 0, from before the format was \
         complete; this program reads version 1"
    );
    foreign(&path, -1, unknown);
    assert_eq!(
        open(&path).unwrap_err().to_string(),
        "/@format_version: is not a version number"
    );

    let file = H5File::create(&path).unwrap();
    unknown(&file);
    file.close().unwrap();
    let not_ours = "not an XAFSView project: it does not say that its format is xafsview-project";
    assert_eq!(open(&path).unwrap_err().to_string(), not_ours);
    let file = H5File::create(&path).unwrap();
    file.set_attr_string("format", "xafsview-projects").unwrap();
    file.set_attr_numeric("format_version", &FORMAT_VERSION)
        .unwrap();
    file.close().unwrap();
    assert_eq!(open(&path).unwrap_err().to_string(), not_ours);

    for bytes in [&b""[..], b"{\"version\": 1}", b"\x1f\x8b\x08", &[0; 5000]] {
        fs::write(&path, bytes).unwrap();
        let error = open(&path).unwrap_err().to_string();
        assert!(
            error.starts_with("not an XAFSView project: it cannot be read as HDF5"),
            "{error}"
        );
    }
    assert!(matches!(
        open(folder.join("none.h5")),
        Err(ProjectError::Io(_))
    ));
}

#[test]
fn the_attributes_of_the_root_are_read_without_the_rest() {
    let folder = Folder::new("head");
    let path = folder.join("a.h5");
    let names = ["of", "at", "format", "none"];
    let read = |path: &Path| feffit::project::head(path, &names);

    let mut root = small();
    let (of, at) = (Attribute::Text("b.h5".into()), Attribute::Whole(5));
    let own = [("of".to_owned(), of), ("at".to_owned(), at)];
    root.attributes.extend(own.clone());
    root.attributes.insert("other".into(), Attribute::Whole(1));
    write(&path, &root).unwrap();
    let mut expected = Attributes::from(own);
    let format = Attribute::Text("xafsview-project".into());
    expected.insert("format".into(), format);
    assert_eq!(read(&path).unwrap(), expected);

    let unknown = |file: &H5File| {
        file.new_dataset::<f32>().shape([3]).create("x").unwrap();
        file.set_attr_numeric("at", &5i64).unwrap();
        file.set_attr_numeric("of", &0.5f64).unwrap();
    };
    foreign(&path, FORMAT_VERSION, unknown);
    assert!(open(&path).is_err());
    expected.remove("of");
    assert_eq!(read(&path).unwrap(), expected);

    let same_refusal = |path: &Path| {
        let refusal = read(path).unwrap_err().to_string();
        assert_eq!(refusal, open(path).unwrap_err().to_string());
    };
    for version in [FORMAT_VERSION + 1, 0, -1] {
        foreign(&path, version, unknown);
        same_refusal(&path);
    }
    let file = H5File::create(&path).unwrap();
    unknown(&file);
    file.close().unwrap();
    same_refusal(&path);
    fs::write(&path, "text").unwrap();
    same_refusal(&path);
    same_refusal(&folder.join("none.h5"));
}

/// What another program may put into a file.
type Write<'a> = Box<dyn Fn(&H5File) + 'a>;

#[test]
fn a_foreign_value_is_refused_with_its_place() {
    let folder = Folder::new("foreign");
    let path = folder.join("a.h5");
    let fixed = |size, padding, charset| DatatypeMessage::FixedString {
        size,
        padding,
        charset,
    };
    let raw = |file: &H5File, kind: DatatypeMessage, bytes: &[u8]| {
        file.new_dataset::<u8>()
            .datatype(kind)
            .scalar()
            .compact()
            .create("x")
            .unwrap()
            .write_raw_bytes(bytes)
            .unwrap();
    };
    let cases: Vec<(&str, Write)> = vec![
        (
            "a real of four bytes",
            Box::new(|file| {
                file.new_dataset::<f32>()
                    .scalar()
                    .create("x")
                    .unwrap()
                    .write_raw(&[1f32])
                    .unwrap();
            }),
        ),
        (
            "a whole number of four bytes",
            Box::new(|file| {
                file.new_dataset::<i32>()
                    .shape([2])
                    .create("x")
                    .unwrap()
                    .write_raw(&[1, 2])
                    .unwrap();
            }),
        ),
        (
            "a cube",
            Box::new(|file| {
                file.new_dataset::<f64>()
                    .shape([1, 1, 1])
                    .create("x")
                    .unwrap()
                    .write_raw(&[1.0])
                    .unwrap();
            }),
        ),
        (
            "a list of flags",
            Box::new(|file| {
                file.new_dataset::<HBool>()
                    .shape([1])
                    .create("x")
                    .unwrap()
                    .write_raw(&[HBool(1)])
                    .unwrap();
            }),
        ),
        (
            "a flag of 2",
            Box::new(|file| {
                file.new_dataset::<HBool>()
                    .scalar()
                    .create("x")
                    .unwrap()
                    .write_raw(&[HBool(2)])
                    .unwrap();
            }),
        ),
        (
            "a text that is not UTF-8",
            Box::new(move |file| raw(file, fixed(2, 1, 1), b"\xb0\xa1")),
        ),
        (
            "a text of the other padding",
            Box::new(move |file| raw(file, fixed(2, 0, 1), b"a\0")),
        ),
        (
            "a text of the other letters",
            Box::new(move |file| raw(file, fixed(2, 1, 0), b"ab")),
        ),
        (
            "a text that goes on after a NUL",
            Box::new(move |file| raw(file, fixed(3, 1, 1), b"a\0b")),
        ),
        (
            "a text of no fixed length",
            Box::new(|file| {
                file.write_vlen_strings("x", &["a"]).unwrap();
            }),
        ),
        (
            "a link that starts nowhere",
            Box::new(|file| {
                file.root_group()
                    .create_soft_link("x", "elsewhere")
                    .unwrap();
            }),
        ),
        (
            "a link into another file",
            Box::new(|file| {
                file.root_group()
                    .create_external_link("x", "b.h5", "/y")
                    .unwrap();
            }),
        ),
        (
            "a group within itself",
            Box::new(|file| {
                let group = file.root_group().create_group("x").unwrap();
                group.link("x", "/x").unwrap();
            }),
        ),
        (
            "more pieces than one",
            Box::new(|file| {
                let made = file
                    .new_dataset::<f64>()
                    .shape([4])
                    .chunk(&[2])
                    .create("x")
                    .unwrap();
                made.write_raw(&[1.0; 4]).unwrap();
            }),
        ),
        (
            "packed another way",
            Box::new(|file| {
                let made = file
                    .new_dataset::<f64>()
                    .shape([4])
                    .chunk(&[4])
                    .filter_pipeline(FilterPipeline::nbit());
                made.create("x").unwrap().write_raw(&[1.0; 4]).unwrap();
            }),
        ),
        (
            "an encoding without a text",
            Box::new(|file| {
                let made = file.new_dataset::<f64>().scalar().create("x").unwrap();
                made.write_raw(&[1.0]).unwrap();
                made.new_attr::<rust_hdf5::VarLenUnicode>()
                    .shape(())
                    .create("encoding")
                    .unwrap()
                    .write_string("json")
                    .unwrap();
            }),
        ),
        (
            "an attribute of eight bytes, a real",
            Box::new(|file| {
                file.root_group()
                    .create_group("x")
                    .unwrap()
                    .set_attr_numeric("r", &1.5f64)
                    .unwrap();
            }),
        ),
    ];
    for (what, fill) in cases {
        foreign(&path, FORMAT_VERSION, fill);
        let error = open(&path).expect_err(what).to_string();
        assert!(error.starts_with("/x"), "{what}: {error}");
    }
}

#[test]
fn a_size_the_file_does_not_hold_is_refused_before_it_is_asked_for() {
    let folder = Folder::new("size");
    let path = folder.join("a.h5");
    // As large as a piece can be, and larger than any file.
    for (what, count, piece) in [
        ("in one piece that is not there", 1u64 << 28, true),
        ("in one piece of a few bytes", 1 << 28, true),
        ("without pieces", 1 << 50, false),
    ] {
        foreign(&path, FORMAT_VERSION, |file| {
            let data = file.new_dataset::<f64>().shape([count]);
            if !piece {
                data.create("x").unwrap();
                return;
            }
            let data = data.chunk(&[count]);
            let data = data.filter_pipeline(FilterPipeline::deflate(4));
            let data = data.create("x").unwrap();
            if what.ends_with("bytes") {
                data.write_chunk_raw(0, &[1; 100], 0).unwrap();
            }
        });
        let (opened, largest) = open_watched(&path);
        let error = opened.expect_err(what).to_string();
        assert!(error.starts_with("/x: "), "{what}: {error}");
        assert!(largest < 1 << 20, "{what}: {largest} bytes at once");
    }
}

/// A file of `links` hard links to what `fill` makes at `/a`.
fn linked(path: &Path, links: usize, fill: impl FnOnce(&H5File)) {
    foreign(path, FORMAT_VERSION, |file| {
        fill(file);
        for n in 0..links {
            file.root_group().link(&format!("b{n}"), "/a").unwrap();
        }
    });
}

#[test]
fn what_many_links_lead_to_is_not_kept_for_each() {
    let folder = Folder::new("many_links");
    let path = folder.join("a.h5");
    let long = "x".repeat(1 << 20);
    let name = "x".repeat(60_000);
    let cases: [(&str, usize, Write); 6] = [
        (
            "a text of a group",
            200,
            Box::new(|file| {
                let made = file.root_group().create_group("a").unwrap();
                made.set_attr_string("n", &long).unwrap();
            }),
        ),
        (
            "a text of a value",
            200,
            Box::new(|file| {
                let made = file.new_dataset::<i64>().scalar().create("a").unwrap();
                made.write_raw(&[1]).unwrap();
                let made = made.new_attr::<rust_hdf5::VarLenUnicode>().shape(());
                made.create("n").unwrap().write_string(&long).unwrap();
            }),
        ),
        (
            "a list of texts",
            200,
            Box::new(|file| {
                let made = file.root_group().create_group("a").unwrap();
                made.set_attr_string_array("n", &["a", &long]).unwrap();
            }),
        ),
        (
            "the name of an attribute",
            2000,
            Box::new(|file| {
                let made = file.root_group().create_group("a").unwrap();
                made.set_attr_numeric(&name, &1i64).unwrap();
            }),
        ),
        (
            "the name of a member",
            2000,
            Box::new(|file| {
                let made = file.root_group().create_group("a").unwrap();
                made.create_group(&name).unwrap();
            }),
        ),
        (
            "where a link leads",
            2000,
            Box::new(|file| {
                let made = file.root_group().create_group("a").unwrap();
                made.create_soft_link("x", &format!("/{name}")).unwrap();
            }),
        ),
    ];
    for (what, links, fill) in cases {
        linked(&path, links, fill);
        let (opened, held) = open_held(&path);
        let Err(error) = opened else {
            panic!("{what}: was opened, {held} bytes held");
        };
        let error = error.to_string();
        assert!(error.starts_with('/'), "{what}: {error}");
        // The HDF5 library keeps the attributes of an object itself, once for
        // each link.
        if !what.ends_with("attribute") {
            assert!(held < 1 << 23, "{what}: {held}");
        }
    }
}

#[test]
fn a_list_of_empty_texts_is_no_larger_than_the_file_can_hold() {
    let folder = Folder::new("empty_texts");
    let path = folder.join("a.h5");
    let many = 1 << 20;
    for encoded in [false, true] {
        let bytes = match encoded {
            true => format!("[{}\"\"]", "\"\",".repeat(many - 1)).into_bytes(),
            false => vec![0; many],
        };
        foreign(&path, FORMAT_VERSION, |file| {
            let data = file.new_dataset::<u8>();
            let data = match encoded {
                true => data,
                false => data.datatype(DatatypeMessage::FixedString {
                    size: 1,
                    padding: 1,
                    charset: 1,
                }),
            };
            let length = [bytes.len() as u64];
            let data = data.shape(length).chunk(&length);
            let data = data.filter_pipeline(FilterPipeline::deflate(9));
            let data = data.create("x").unwrap();
            data.write_raw_bytes(&bytes).unwrap();
            if encoded {
                let encoding = data.new_attr::<rust_hdf5::VarLenUnicode>().shape(());
                let encoding = encoding.create("encoding").unwrap();
                encoding.write_string("json").unwrap();
            }
        });
        let (opened, held) = open_held(&path);
        let error = opened.expect_err("empty texts").to_string();
        assert_eq!(error, "/x: is more than the file can hold");
        assert!(held < 16 * many, "{encoded}: {held}");
    }

    for count in [4096, 4097, many] {
        let mut some = vec![String::new(); count];
        let mut root = group([("x", Value::Texts(some.clone()).into())]);
        some[0] = "\0".to_owned();
        root.members.insert("y".into(), Value::Texts(some).into());
        write(&path, &root).unwrap();
        assert!(open(&path).unwrap() == root, "{count}");
    }
}

#[test]
fn a_file_of_names_alone_is_read() {
    let folder = Folder::new("names");
    let path = folder.join("a.h5");
    let long = "x".repeat(60_000);
    let mut attributed = Group::default();
    let one = Attribute::Whole(1);
    attributed.attributes.insert("n".repeat(60_000), one);
    let text = Attribute::Text("x".repeat(1 << 20));
    attributed.attributes.insert("text".into(), text);
    let texts = Attribute::Texts(vec![String::new(); 256]);
    attributed.attributes.insert("texts".into(), texts);
    let leads = Member::Link(Link::new("/l", &format!("/{long}")));
    let mut root = group([(&*long, attributed.into()), ("l", leads)]);
    for n in 0..3000 {
        root.members.insert(n.to_string(), Group::default().into());
    }
    write(&path, &root).unwrap();
    assert!(open(&path).unwrap() == root);
}

/// A small tree with one of each way to store a value.
fn small() -> Group {
    let mut root = group([
        ("flag", Value::Flag(true).into()),
        ("whole", Value::Whole(12).into()),
        ("real", Value::Real(7112.5).into()),
        ("text", text("Fe 철").into()),
        ("nul", text("a\0b").into()),
        ("texts", texts(&["a", "bc"]).into()),
        (
            "reals",
            Value::Reals((0..40).map(|i| f64::from(i) * 0.1).collect()).into(),
        ),
        ("none", Value::Reals(vec![]).into()),
        ("bytes", Value::Bytes(b"feff0001".to_vec()).into()),
        ("bytes again", Value::Bytes(b"feff0001".to_vec()).into()),
        (
            "grid",
            Value::Grid(Grid::new(2, 2, vec![1.0, 2.0, 3.0, 4.0]).unwrap()).into(),
        ),
        (
            "group",
            group([("link", Member::Link(Link::new("/group/link", "/real")))]).into(),
        ),
    ]);
    root.attributes
        .insert("a".into(), Attribute::Text("b".into()));
    root
}

#[test]
fn a_file_cut_anywhere_is_refused() {
    let folder = Folder::new("cut");
    let path = folder.join("a.h5");
    write(&path, &small()).unwrap();
    let whole = fs::read(&path).unwrap();
    for length in 0..whole.len() {
        fs::write(&path, &whole[..length]).unwrap();
        let (opened, largest) = open_watched(&path);
        assert!(opened.is_err(), "cut to {length} of {}", whole.len());
        assert!(
            largest < 1 << 26,
            "cut to {length}: {largest} bytes at once"
        );
    }
}

#[test]
fn a_wrong_byte_is_refused_or_changes_no_value() {
    let folder = Folder::new("byte");
    let path = folder.join("a.h5");
    write(&path, &small()).unwrap();
    let whole = fs::read(&path).unwrap();
    let values = |root: &Group| {
        let mut found = contents(root);
        found.retain(|place, _| !place.contains('@'));
        found
    };
    let right = values(&small());
    for at in 0..whole.len() {
        let mut bytes = whole.clone();
        bytes[at] ^= [0x01, 0x80, 0xff][at % 3];
        fs::write(&path, &bytes).unwrap();
        let (opened, largest) = open_watched(&path);
        if let Ok(root) = opened {
            assert_eq!(values(&root), right, "byte {at}");
        }
        assert!(largest < 1 << 26, "byte {at}: {largest} bytes at once");
    }
}

/// A project of more than 8 MB, which several threads read. Its numbers leave
/// deflate little to do.
fn large(seed: u64) -> Group {
    let mut rng = Rng(seed);
    let mut root = Group::default();
    for n in 0..240 {
        let numbers = (0..5_000).map(|_| rng.next() as f64).collect();
        let curve = group([("mu", Value::Reals(numbers).into())]);
        let of = group([
            ("curve", curve.into()),
            ("label", text(&format!("scan {n}")).into()),
        ]);
        root.members.insert(format!("g{n:03}"), of.into());
    }
    let map = (0..160_000).map(|_| rng.next() as f64).collect();
    let map = Value::Grid(Grid::new(400, 400, map).unwrap());
    root.members.insert("g100 map".to_owned(), map.into());
    root
}

#[test]
fn a_large_project_comes_back_as_it_was() {
    let folder = Folder::new("large");
    let path = folder.join("a.h5");
    let root = large(1);
    write(&path, &root).unwrap();
    assert!(fs::metadata(&path).unwrap().len() > 8 << 20);
    assert!(open(&path).unwrap() == root);
}

#[test]
fn the_first_of_many_wrong_values_in_a_large_file_is_named() {
    let folder = Folder::new("large foreign");
    let path = folder.join("a.h5");
    foreign(&path, FORMAT_VERSION, |file| {
        for n in 0..100 {
            let group = file.root_group().create_group(&format!("g{n:02}")).unwrap();
            if n < 50 {
                let made = group.new_dataset::<f64>().shape([15_000]).create("x");
                made.unwrap().write_raw(&[1f64; 15_000]).unwrap();
            } else {
                let made = group.new_dataset::<f32>().shape([30_000]).create("x");
                made.unwrap().write_raw(&[1f32; 30_000]).unwrap();
            }
        }
    });
    assert!(fs::metadata(&path).unwrap().len() > 8 << 20);
    for _ in 0..20 {
        let error = open(&path).unwrap_err().to_string();
        assert!(error.starts_with("/g50/x: is "), "{error}");
    }
}

/// The names in the folder of `path`.
fn beside(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_failed_save_leaves_the_folder_as_it_was() {
    let folder = Folder::new("failed");
    let path = folder.join("a.h5");
    write(&path, &small()).unwrap();
    let old = fs::read(&path).unwrap();
    let mut bad = group([
        ("a", Value::Reals(vec![1.0; 100_000]).into()),
        ("b/c", Value::Whole(1).into()),
    ]);
    for n in 0..500 {
        let numbers = Value::Reals(vec![1.0; 100]);
        bad.members.insert(format!("c{n}"), numbers.into());
    }
    let error = write(&path, &bad).unwrap_err().to_string();
    assert!(error.contains(r#""b/c""#), "{error}");
    assert_eq!(fs::read(&path).unwrap(), old);
    assert_eq!(beside(&path), ["a.h5"]);

    fs::create_dir(folder.join("folder.h5")).unwrap();
    let error = write(&folder.join("folder.h5"), &small()).unwrap_err();
    assert!(matches!(error, ProjectError::Io(_)), "{error}");
    let error = write(&folder.join("none").join("a.h5"), &small()).unwrap_err();
    assert!(matches!(error, ProjectError::Io(_)), "{error}");
    assert_eq!(beside(&path), ["a.h5", "folder.h5"]);
}

#[test]
fn a_save_replaces_the_whole_file() {
    let folder = Folder::new("replaced");
    // As long as a name can be.
    let path = folder.join("x".repeat(252) + ".h5");
    write(&path, &everything()).unwrap();
    write(&path, &group([("a", Value::Whole(1).into())])).unwrap();
    assert_eq!(open(&path).unwrap().members.len(), 1);
    assert_eq!(beside(&path).len(), 1);
}

#[test]
fn a_file_that_is_no_project_is_not_replaced() {
    let folder = Folder::new("not_ours");
    let path = folder.join("a.h5");
    let scan = |format: Option<&str>| {
        let file = H5File::create(&path).unwrap();
        if let Some(format) = format {
            file.set_attr_string("format", format).unwrap();
        }
        let made = file.new_dataset::<f64>().shape([3]).create("x");
        made.unwrap().write_raw(&[1f64, 2.0, 3.0]).unwrap();
        file.close().unwrap();
        fs::read(&path).unwrap()
    };
    let files = [
        scan(None),
        scan(Some("measured")),
        b"# energy mu\n8979 0.1\n".to_vec(),
        vec![0; 5000],
    ];
    for bytes in files {
        fs::write(&path, &bytes).unwrap();
        let error = write(&path, &small()).unwrap_err();
        assert!(matches!(error, ProjectError::Foreign(_)), "{error}");
        let words = "a file is there that is not an XAFSView project, and it is not replaced: it ";
        assert!(error.to_string().starts_with(words), "{error}");
        assert!(fs::read(&path).unwrap() == bytes);
        assert_eq!(beside(&path), ["a.h5"]);
    }

    fs::write(&path, "").unwrap();
    write(&path, &small()).unwrap();
    assert_eq!(contents(&open(&path).unwrap()), contents(&small()));
}

#[test]
fn a_project_that_cannot_be_opened_is_replaced_if_it_says_what_it_is() {
    let folder = Folder::new("not_opened");
    let path = folder.join("a.h5");
    foreign(&path, 7, |_| {});
    assert!(matches!(open(&path), Err(ProjectError::Newer { .. })));
    write(&path, &small()).unwrap();
    let whole = fs::read(&path).unwrap();
    let mut seen = [0, 0];
    for at in (0..whole.len()).step_by(37) {
        let mut bytes = whole.clone();
        bytes[at] ^= 0x10;
        fs::write(&path, &bytes).unwrap();
        let saved = |saved| match saved {
            Ok(_) => contents(&open(&path).unwrap()) == contents(&small()),
            Err(_) => fs::read(&path).unwrap() == bytes,
        };
        let is_foreign = match open(&path) {
            Ok(_) => continue,
            Err(e) => matches!(e, ProjectError::NotAProject(_)),
        };
        let written = write(&path, &small());
        assert_eq!(
            matches!(written, Err(ProjectError::Foreign(_))),
            is_foreign,
            "{at}: {written:?}"
        );
        assert!(saved(written), "{at}");
        seen[usize::from(is_foreign)] += 1;
    }
    assert!(seen.iter().all(|count| *count > 0), "{seen:?}");
}

/// Runs `then` while `root` is written to `path`, before it takes its place.
fn write_while(
    path: &Path,
    root: &Group,
    expected: Option<FileState>,
    then: impl FnOnce(),
) -> Result<(), ProjectError> {
    thread::scope(|scope| {
        let saver = scope.spawn(|| write_over(path, root, expected));
        while !beside(path).iter().any(|name| name.starts_with('.')) {
            assert!(!saver.is_finished());
        }
        then();
        saver.join().unwrap().map(|_| ())
    })
}

#[test]
fn a_file_that_came_during_the_writing_is_not_replaced_unless_it_is_a_project() {
    let folder = Folder::new("came");
    let [path, scan, other] = ["a.h5", "scan.h5", "b.h5"].map(|name| folder.join(name));
    let root = large(1);
    fs::write(&scan, "# energy mu").unwrap();
    for before in [None, Some(small())] {
        _ = fs::remove_file(&path);
        if let Some(before) = before {
            write(&path, &before).unwrap();
        }
        let error = write_while(&path, &root, None, || {
            fs::copy(&scan, &other).unwrap();
            fs::rename(&other, &path).unwrap();
        });
        let error = error.unwrap_err();
        assert!(matches!(error, ProjectError::Foreign(_)), "{error}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "# energy mu");
        assert_eq!(beside(&path), ["a.h5", "scan.h5"]);
    }

    fs::remove_file(&path).unwrap();
    write(&other, &small()).unwrap();
    let come = || fs::rename(&other, &path).unwrap();
    write_while(&path, &root, None, come).unwrap();
    assert_eq!(open(&path).unwrap().members.len(), root.members.len());
}

/// Changes what the file at `path` holds and leaves its time.
fn change(path: &Path, change: impl Fn(&mut Vec<u8>)) {
    let time = fs::metadata(path).unwrap().modified().unwrap();
    let mut bytes = fs::read(path).unwrap();
    change(&mut bytes);
    fs::write(path, bytes).unwrap();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
}

fn change_a_byte(path: &Path) {
    change(path, |bytes| *bytes.last_mut().unwrap() ^= 1);
}

#[test]
fn a_file_is_replaced_only_as_it_was_last_seen() {
    let folder = Folder::new("seen");
    let [path, beside_it] = ["a.h5", "b.h5"].map(|name| folder.join(name));
    let new = group([("a", Value::Whole(1).into())]);
    let copy = || {
        fs::copy(&path, &beside_it).unwrap();
        fs::rename(&beside_it, &path).unwrap();
    };
    let another = || {
        write(&beside_it, &everything()).unwrap();
        fs::rename(&beside_it, &path).unwrap();
    };
    let touch = || {
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
    };
    type Change<'a> = (&'a str, &'a dyn Fn(), bool);
    let changes: [Change; 8] = [
        ("nothing", &|| {}, false),
        ("touched", &touch, false),
        ("copied back", &copy, false),
        ("deleted", &|| fs::remove_file(&path).unwrap(), false),
        ("a byte", &|| change_a_byte(&path), true),
        ("another project", &another, true),
        ("emptied", &|| change(&path, Vec::clear), true),
        ("longer", &|| change(&path, |bytes| bytes.push(0)), true),
    ];
    for (what, happens, is_conflict) in changes {
        for is_read in [false, true] {
            let (mut state, _) = write_over(&path, &small(), None).unwrap();
            if is_read {
                state = project::open(&path).unwrap().1;
            }
            assert!(state.is_at(&path).unwrap());
            happens();
            let changed = fs::read(&path).ok();
            match state.is_at(&path) {
                Ok(is_there) => assert_eq!(is_there, !is_conflict, "{what}"),
                Err(e) => {
                    let gone = io::ErrorKind::NotFound;
                    assert_eq!((what, e.kind()), ("deleted", gone));
                }
            }
            let saved = write_over(&path, &new, Some(state));
            if !is_conflict {
                let (state, _) = saved.unwrap();
                assert_eq!(contents(&open(&path).unwrap()), contents(&new), "{what}");
                write_over(&path, &small(), Some(state)).unwrap();
                continue;
            }
            let error = saved.unwrap_err();
            assert!(matches!(error, ProjectError::Changed), "{what}: {error}");
            assert!(error.to_string().ends_with(", and it is not replaced"));
            assert!(fs::read(&path).ok() == changed, "{what}");
            assert_eq!(beside(&path), ["a.h5"], "{what}");
            fs::remove_file(&path).unwrap();
        }
    }

    let (state, _) = write_over(&path, &small(), None).unwrap();
    fs::write(&path, "# energy mu").unwrap();
    let error = write_over(&path, &new, Some(state)).unwrap_err();
    assert!(matches!(error, ProjectError::Foreign(_)), "{error}");
}

#[test]
fn a_file_changed_during_the_writing_is_not_replaced() {
    let folder = Folder::new("changed");
    let [path, other] = ["a.h5", "b.h5"].map(|name| folder.join(name));
    let root = large(1);
    let replace = || {
        fs::remove_file(&path).unwrap();
        fs::rename(&other, &path).unwrap();
    };
    let mut changes: Vec<&dyn Fn()> = vec![&replace];
    // Windows lets nobody write to a file that the save has locked.
    let change = || change_a_byte(&path);
    if !cfg!(windows) {
        changes.push(&change);
    }
    for happens in changes {
        write(&other, &everything()).unwrap();
        let (state, _) = write_over(&path, &small(), None).unwrap();
        let error = write_while(&path, &root, Some(state), happens).unwrap_err();
        assert!(matches!(error, ProjectError::Changed), "{error}");
        assert!(fs::metadata(&path).unwrap().len() < 1 << 20);
        assert!(!beside(&path).iter().any(|name| name.starts_with('.')));
    }
}

#[test]
fn of_two_programs_that_count_in_a_file_none_loses_what_the_other_counted() {
    let folder = Folder::new("count");
    let path = folder.join("a.h5");
    let count = |n: i64| group([("n", Value::Whole(n).into())]);
    write(&path, &count(0)).unwrap();
    let one_more = || {
        let (root, state) = project::open(&path)?;
        let Member::Data(Data {
            value: Value::Whole(n),
            ..
        }) = root.members["n"]
        else {
            panic!("{root:?}")
        };
        write_over(&path, &count(n + 1), Some(state))
    };
    let is_other = |e: &ProjectError| match e {
        ProjectError::Io(e) => e.kind() == std::io::ErrorKind::WouldBlock,
        e => matches!(e, ProjectError::Changed),
    };
    thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                for _ in 0..20 {
                    while let Err(e) = one_more() {
                        assert!(is_other(&e), "{e}");
                    }
                }
            });
        }
    });
    assert_eq!(contents(&open(&path).unwrap()), contents(&count(60)));
}

#[test]
fn a_file_that_must_not_be_written_is_not_replaced() {
    let folder = Folder::new("read_only");
    let path = folder.join("a.h5");
    write(&path, &small()).unwrap();
    let old = fs::read(&path).unwrap();
    let writable = fs::metadata(&path).unwrap().permissions();
    let mut read_only = writable.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&path, read_only).unwrap();
    // The administrator can write it all the same.
    if fs::OpenOptions::new().write(true).open(&path).is_err() {
        assert!(matches!(
            write(&path, &everything()),
            Err(ProjectError::Io(_))
        ));
        assert_eq!(fs::read(&path).unwrap(), old);
        assert_eq!(beside(&path), ["a.h5"]);
    }
    fs::set_permissions(&path, writable).unwrap();
}

#[test]
fn a_file_another_program_writes_is_not_read() {
    let folder = Folder::new("held");
    let path = folder.join("a.h5");
    let (state, _) = write_over(&path, &small(), None).unwrap();
    let held = fs::File::options()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    held.lock().unwrap();
    let errors = [
        open(&path).unwrap_err().to_string(),
        state.is_at(&path).unwrap_err().to_string(),
    ];
    assert_eq!(errors, ["another program is writing the file"; 2]);
    held.unlock().unwrap();
    open(&path).unwrap();
    assert!(state.is_at(&path).unwrap());
}

#[test]
fn a_file_another_program_writes_is_not_replaced() {
    let folder = Folder::new("written");
    let path = folder.join("a.h5");
    write(&path, &small()).unwrap();
    let old = fs::read(&path).unwrap();
    let other = fs::File::options()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    other.lock().unwrap();
    let error = write(&path, &everything()).unwrap_err().to_string();
    assert_eq!(error, "another program is writing the file");
    assert_eq!(beside(&path), ["a.h5"]);
    other.unlock().unwrap();
    assert_eq!(fs::read(&path).unwrap(), old);

    // One that reads it goes on with the old file.
    other.lock_shared().unwrap();
    write(&path, &everything()).unwrap();
    assert_ne!(fs::read(&path).unwrap(), old);
}

/// Where the program that [`Saver`] starts saves to.
const SAVE_TO: &str = "FEFFIT_TEST_SAVE_TO";

/// What [`Saver`] starts. Without a place to save to it does nothing.
#[test]
fn a_program_that_saves() {
    if let Some(path) = env::var_os(SAVE_TO) {
        let value = Data::from(Value::Whole(1));
        let members = (0..3_000).map(|i| (i.to_string(), Member::Data(value.clone())));
        let root = Group {
            members: members.collect(),
            ..Group::default()
        };
        write(Path::new(&path), &root).unwrap();
    }
}

/// Another program in the middle of a save.
struct Saver {
    program: Child,
    /// The file it writes first.
    new: PathBuf,
}

impl Saver {
    fn to(path: &Path) -> Saver {
        let begun = SystemTime::now();
        let mut program = Command::new(env::current_exe().unwrap())
            .args(["--exact", "a_program_that_saves"])
            .env(SAVE_TO, path)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let written = |new: &PathBuf| {
            let new = fs::metadata(new);
            new.is_ok_and(|new| new.len() > 0 && new.modified().unwrap() > begun)
        };
        while program.try_wait().unwrap().is_none() {
            let files = fs::read_dir(path.parent().unwrap()).unwrap();
            let mut hidden = files.map(|file| file.unwrap().path()).filter(|file| {
                let name = file.file_name().unwrap();
                name.as_encoded_bytes().starts_with(b".")
            });
            if let Some(new) = hidden.find(written) {
                return Saver { program, new };
            }
            thread::sleep(Duration::from_millis(1));
        }
        panic!("it saved without a file beside {}", path.display());
    }

    /// Stops it, and returns the file it leaves.
    fn stop(mut self) -> PathBuf {
        self.program.kill().unwrap();
        self.program.wait().unwrap();
        self.new
    }
}

#[test]
fn a_save_that_is_stopped_leaves_one_file_until_the_next() {
    let folder = Folder::new("stopped");
    let path = folder.join("a.h5");
    write(&path, &small()).unwrap();
    let old = fs::read(&path).unwrap();
    for _ in 0..2 {
        Saver::to(&path).stop();
        assert_eq!(beside(&path).len(), 2, "{:?}", beside(&path));
        assert_eq!(fs::read(&path).unwrap(), old);
    }
    let last = group([("a", Value::Whole(1).into())]);
    write(&path, &last).unwrap();
    assert_eq!(beside(&path), ["a.h5"]);
    assert_eq!(contents(&open(&path).unwrap()), contents(&last));
}

#[test]
fn a_save_beside_another_is_refused_and_does_not_disturb_it() {
    let folder = Folder::new("two");
    let path = folder.join("a.h5");
    write(&path, &small()).unwrap();
    let other = Saver::to(&path);
    let error = write(&path, &small()).unwrap_err().to_string();
    assert_eq!(error, "another program is writing the file");
    let Saver { mut program, new } = other;
    let new = fs::File::open(new).unwrap();
    // It comes to this when the other one has written it.
    new.lock_shared().unwrap();
    thread::sleep(Duration::from_millis(300));
    drop(new);
    assert!(program.wait().unwrap().success());
    assert_eq!(open(&path).unwrap().members.len(), 3_000);
    assert_eq!(beside(&path), ["a.h5"]);
}

/// Saves to `second` while another program saves to `first`, which stays closed
/// to other saves until that is done. Returns the file the other one wrote.
fn save_beside(first: &Path, second: &Path) -> PathBuf {
    let new = Saver::to(first).stop();
    let writing = fs::File::open(&new).unwrap();
    writing.lock().unwrap();
    let error = write(first, &small()).unwrap_err().to_string();
    assert_eq!(error, "another program is writing the file");
    write(second, &small()).unwrap();
    assert!(new.exists());
    drop(writing);
    write(first, &small()).unwrap();
    assert!(!new.exists());
    new
}

/// A name can have 255 bytes. That of the file written first is made in the
/// same way by every program, or they do not see each other.
#[test]
fn a_save_does_not_hinder_one_to_a_similar_name() {
    let folder = Folder::new("names");
    let long = "x".repeat(251);
    let cut = |sum: &str| format!(".{}.saving-{sum}", &long[..100]);
    for (length, new) in [
        (4, ".1.h5.saving".to_owned()),
        (247, format!(".{}1.h5.saving", &long[..243])),
        (248, cut("1154ea6b")),
        (255, cut("f1e48910")),
    ] {
        let named = |end| folder.join(format!("{}{end}", &long[..length - 4]));
        let written = save_beside(&named("1.h5"), &named("2.h5"));
        assert_eq!(written.file_name().unwrap(), &new[..], "{length}");
    }
}

#[test]
fn of_saves_at_the_same_time_each_is_whole_or_refused() {
    let folder = Folder::new("many");
    let path = folder.join("a.h5");
    let roots = [small(), group([("a", Value::Whole(1).into())])];
    let saved = thread::scope(|scope| {
        let savers = roots.each_ref().map(|root| {
            scope.spawn(|| {
                let saves = (0..40).map(|_| write(&path, root));
                let refused = saves.filter_map(Result::err).map(|e| e.to_string());
                refused.collect::<Vec<_>>()
            })
        });
        savers.map(|saver| saver.join().unwrap())
    });
    for error in saved.iter().flatten() {
        assert_eq!(error, "another program is writing the file");
    }
    assert!(saved.iter().map(Vec::len).sum::<usize>() < 80);
    let last = contents(&open(&path).unwrap());
    assert!(roots.iter().any(|root| contents(root) == last));
    assert_eq!(beside(&path), ["a.h5"]);
}

#[test]
fn what_no_save_left_is_not_removed() {
    let folder = Folder::new("foreign beside");
    let path = folder.join("a.h5");
    let new = Saver::to(&path).stop();
    let refused = || {
        let names = beside(&path);
        let error = write(&path, &small()).unwrap_err().to_string();
        let name = new.file_name().unwrap().to_str().unwrap();
        assert!(error.contains(name), "{error}");
        assert_eq!(beside(&path), names);
    };
    fs::write(&new, "notes of mine").unwrap();
    refused();
    assert_eq!(fs::read_to_string(&new).unwrap(), "notes of mine");

    fs::remove_file(&new).unwrap();
    fs::create_dir(&new).unwrap();
    refused();
    fs::remove_dir(&new).unwrap();

    #[cfg(unix)]
    {
        let project = folder.join("another.h5");
        write(&project, &small()).unwrap();
        std::os::unix::fs::symlink(&project, &new).unwrap();
        refused();
        assert!(fs::symlink_metadata(&new).unwrap().is_symlink());
        assert_eq!(contents(&open(&project).unwrap()), contents(&small()));
        fs::remove_file(&new).unwrap();
    }

    write(&path, &small()).unwrap();
    assert!(!new.exists());
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
    use std::sync::mpsc;

    #[test]
    fn what_is_not_a_file_is_neither_read_nor_replaced() {
        let folder = Folder::new("kind");
        let [pipe, inner] = ["pipe.h5", "folder.h5"].map(|name| folder.join(name));
        let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
        assert!(made.success());
        fs::create_dir(&inner).unwrap();
        let known = folder.join("known.h5");
        let (state, _) = write_over(&known, &small(), None).unwrap();
        fs::remove_file(known).unwrap();
        for path in [pipe, inner] {
            let (told, hears) = mpsc::channel();
            let of = path.clone();
            // To open a pipe waits for another program to write into it.
            thread::spawn(move || {
                told.send([
                    write(&of, &small()).unwrap_err().to_string(),
                    open(&of).unwrap_err().to_string(),
                    state.is_at(&of).unwrap_err().to_string(),
                ])
            });
            let errors = hears.recv_timeout(Duration::from_secs(5));
            assert_eq!(errors.unwrap(), ["not a file"; 3], "{}", path.display());
        }
        assert_eq!(beside(&folder.join("a.h5")), ["folder.h5", "pipe.h5"]);
    }

    #[test]
    fn a_file_replaced_while_it_is_opened_is_read_as_the_new_one() {
        let folder = Folder::new("overtaken");
        let [path, next] = ["a.h5", "b.h5"].map(|name| folder.join(name));
        let mut new = small();
        let long = Attribute::Text("x".repeat(100_000));
        new.attributes.insert("note".into(), long);
        let opened = || {
            write(&path, &small()).unwrap();
            write(&next, &new).unwrap();
            let old = fs::File::options().read(true).write(true).open(&path);
            let old = old.unwrap();
            old.lock().unwrap();
            let of = path.clone();
            let reader = thread::spawn(move || open(&of));
            // It has opened the old file by now and waits to be let read it.
            thread::sleep(Duration::from_millis(30));
            fs::rename(&next, &path).unwrap();
            old.unlock().unwrap();
            reader.join().unwrap()
        };
        // On a busy computer it can have given up before.
        let given_up = |opened: &Result<Group, ProjectError>| match opened {
            Err(e) => e.to_string() == "another program is writing the file",
            Ok(_) => false,
        };
        let mut tries = std::iter::repeat_with(opened).take(20);
        let opened = tries.find(|opened| !given_up(opened)).unwrap();
        assert_eq!(contents(&opened.unwrap()), contents(&new));
    }

    #[test]
    fn a_large_file_replaced_while_it_is_read_is_not_mixed_with_the_new_one() {
        let folder = Folder::new("large overtaken");
        let [path, next] = ["a.h5", "next.h5"].map(|name| folder.join(name));
        let [one, other] = [1, 2].map(|seed| {
            let (root, path) = (large(seed), folder.join(format!("{seed}.h5")));
            write(&path, &root).unwrap();
            (root, path)
        });
        fs::copy(&one.1, &path).unwrap();
        thread::scope(|scope| {
            let reader = scope.spawn(|| {
                for _ in 0..8 {
                    let read = open(&path).unwrap();
                    assert!(read == one.0 || read == other.0);
                }
            });
            for from in [&other.1, &one.1].into_iter().cycle() {
                if reader.is_finished() {
                    break;
                }
                fs::copy(from, &next).unwrap();
                fs::rename(&next, &path).unwrap();
                thread::sleep(Duration::from_millis(20));
            }
        });
    }

    #[test]
    fn a_link_is_followed_to_the_file_it_leads_to() {
        let folder = Folder::new("link");
        fs::create_dir(folder.join("there")).unwrap();
        let there = folder.join("there").join("a.h5");
        let link = folder.join("a.h5");
        symlink("b.h5", &link).unwrap();
        symlink("there/a.h5", folder.join("b.h5")).unwrap();
        let known = folder.join("known.h5");
        let (state, _) = write_over(&known, &small(), None).unwrap();
        fs::remove_file(known).unwrap();
        let error = state.is_at(&link).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        // First to nothing yet, then to a file.
        for n in [1, 2] {
            let root = group([("a", Value::Whole(n).into())]);
            let (state, _) = write_over(&link, &root, None).unwrap();
            assert!(state.is_at(&link).unwrap());
            assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
            assert!(fs::symlink_metadata(&there).unwrap().is_file());
            let root = open(&there).unwrap();
            assert_eq!(root.members["a"], Value::Whole(n).into());
        }
        assert_eq!(beside(&there), ["a.h5"]);
        assert_eq!(beside(&link), ["a.h5", "b.h5", "there"]);

        symlink("c.h5", folder.join("d.h5")).unwrap();
        symlink("d.h5", folder.join("c.h5")).unwrap();
        assert!(matches!(
            write(&folder.join("c.h5"), &small()),
            Err(ProjectError::Io(_))
        ));
    }

    #[test]
    fn the_new_file_keeps_who_may_read_the_old_one() {
        let folder = Folder::new("mode");
        let path = folder.join("a.h5");
        write(&path, &small()).unwrap();
        for mode in [0o600, 0o664] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            write(&path, &small()).unwrap();
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                mode
            );
        }
    }

    #[test]
    fn the_new_file_keeps_the_group_of_the_old_one() {
        let folder = Folder::new("group");
        let path = folder.join("a.h5");
        write(&path, &small()).unwrap();
        let own = fs::metadata(&path).unwrap().gid();
        let groups = Command::new("id").arg("-G").output().unwrap();
        let groups = String::from_utf8(groups.stdout).unwrap();
        let mut groups = groups.split_whitespace().map(|id| id.parse().unwrap());
        let Some(other) = groups.find(|id| *id != own) else {
            eprintln!("in one group alone");
            return;
        };
        chown(&path, None, Some(other)).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o660)).unwrap();
        assert_eq!(write(&path, &small()).unwrap(), None);
        let new = fs::metadata(&path).unwrap();
        assert_eq!((new.gid(), new.mode() & 0o777), (other, 0o660));
    }

    /// The names in a folder that cannot be read cannot be synced either.
    #[test]
    fn a_save_does_not_need_its_folder_synced() {
        let folder = Folder::new("unread");
        let inner = folder.join("inner");
        fs::create_dir(&inner).unwrap();
        fs::set_permissions(&inner, fs::Permissions::from_mode(0o300)).unwrap();
        let path = inner.join("a.h5");
        assert_eq!(write(&path, &small()).unwrap(), None);
        assert_eq!(open(&path).unwrap(), small());
        fs::set_permissions(&inner, fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// Not every system has files with such names.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_save_does_not_hinder_one_to_a_name_that_is_no_text_either() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let folder = Folder::new("no text");
        for before in [0, 250] {
            let [first, second] = [b"\xfe.h5", b"\xff.h5"].map(|end| {
                let name = [&vec![b'x'; before][..], end].concat();
                folder.join("a").with_file_name(OsStr::from_bytes(&name))
            });
            save_beside(&first, &second);
        }
    }

    /// As another save does it where the file system has no locks.
    #[test]
    fn a_save_that_loses_its_new_file_to_another_changes_nothing() {
        let folder = Folder::new("lost");
        let path = folder.join("a.h5");
        write(&path, &small()).unwrap();
        let old = fs::read(&path).unwrap();
        let Saver { mut program, new } = Saver::to(&path);
        fs::remove_file(&new).unwrap();
        fs::write(&new, "of another").unwrap();
        assert!(!program.wait().unwrap().success());
        assert_eq!(fs::read(&path).unwrap(), old);
        assert_eq!(fs::read_to_string(&new).unwrap(), "of another");
    }

    /// Whoever could open what a stopped save left can be anybody.
    #[test]
    fn who_has_what_a_save_left_open_does_not_see_the_next_one() {
        let folder = Folder::new("open left");
        let path = folder.join("a.h5");
        let left = fs::File::open(Saver::to(&path).stop()).unwrap();
        let length = left.metadata().unwrap().len();
        write(&path, &small()).unwrap();
        assert_eq!(left.metadata().unwrap().len(), length);
        assert_eq!(left.metadata().unwrap().nlink(), 0);
    }

    /// Runs itself again where a file cannot grow past 8 blocks, which looks
    /// like a full disk to the save.
    #[test]
    fn a_full_disk_leaves_the_old_file() {
        const PATH: &str = "FEFFIT_FULL_DISK_TEST";
        let large = group([(
            "a",
            Value::Texts((0..9000).map(|i| i.to_string()).collect()).into(),
        )]);
        if let Some(path) = std::env::var_os(PATH) {
            let error = write(path.as_ref(), &large).unwrap_err();
            assert!(error.to_string().starts_with('/'), "{error}");
            return;
        }
        let folder = Folder::new("full");
        let path = folder.join("a.h5");
        write(&path, &group([("a", Value::Whole(1).into())])).unwrap();
        let old = fs::read(&path).unwrap();
        let again = Command::new("sh")
            .args(["-c", "trap '' XFSZ; ulimit -f 8; exec \"$0\" --exact unix::a_full_disk_leaves_the_old_file"])
            .arg(std::env::current_exe().unwrap())
            .env(PATH, &path)
            .output()
            .unwrap();
        assert!(
            again.status.success(),
            "{}",
            String::from_utf8_lossy(&again.stdout)
        );
        assert_eq!(fs::read(&path).unwrap(), old);
        assert_eq!(beside(&path), ["a.h5"]);
    }
}
