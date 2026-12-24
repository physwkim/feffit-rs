//! The HDF5 form of the tree. No other file knows rust-hdf5.
//!
//! Every value lies under a checksum of HDF5, so that a damaged file is
//! noticed: a single number, flag or text is in the header of its dataset,
//! which has one, and an array is one compressed piece with a Fletcher-32
//! sum. Texts have a fixed length, padded with NUL characters. h5py reads one
//! that holds a NUL itself only up to there, so such a text is stored as JSON.
//! Equal bytes, such as one FEFF file in many fits, are one dataset with a hard
//! link for each other place.

use std::collections::BTreeSet;
use std::collections::hash_map::{Entry, HashMap};
use std::fmt::Display;
use std::hash::{DefaultHasher, Hasher};
use std::io::{Read, Seek};
use std::num::NonZero;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver};
use std::thread::Builder;
use std::time::{Duration, Instant};
use std::{fs, io, thread};

use rust_hdf5::format::FormatResult;
use rust_hdf5::format::messages::filter::{
    FILTER_DEFLATE, FILTER_FLETCHER32, FILTER_SHUFFLE, Filter, FilterPipeline, apply_filters_masked,
};
use rust_hdf5::format::superblock::HDF5_SIGNATURE;
use rust_hdf5::{
    DatatypeMessage, FileLocking, H5Attribute, H5Dataset, H5File, H5Group, H5Type, HBool,
    Hdf5Error, LinkClass, MAX_COMPACT_DATA, StorageLayout, VarLenUnicode,
};

use super::ProjectError;
use super::tree::{Attribute, Attributes, Data, Grid, Group, Link, Member, Value};

type Done<T> = Result<T, ProjectError>;

/// The attribute that says how a text is stored where it is not as itself.
const ENCODING: &str = "encoding";
const JSON: &str = "json";
const UTF_8: &str = "utf-8";

/// The most bytes deflate gives for one.
const MOST_FROM_ONE: u64 = 1032;

/// The fewest bytes a hard link takes, one with a name of one letter.
const LEAST_LINK: u64 = 16;

/// The most bytes that become a link where they are there already. The reader
/// counts them once more for the link, and allows no more for it than this.
const MOST_LINKED: usize = (LEAST_LINK * MOST_FROM_ONE) as usize;

/// The fewest bytes a link, an attribute or a text in a list of an attribute
/// takes besides its letters.
const LEAST_ENTRY: usize = 10;

/// The most bytes of the name of an attribute. HDF5 counts them, and a NUL
/// character after them, in 16 bits.
const MOST_NAME: usize = u16::MAX as usize - 1;

/// The most bytes of the place a link leads to, which HDF5 counts so as well.
const MOST_TARGET: usize = u16::MAX as usize;

/// The most texts of an attribute. HDF5 gives all of them at once, each as
/// long as the file at most, whatever length the file says it has.
const MOST_WORDS: usize = 256;

/// The most texts of a list that is packed. In memory each takes more than its
/// letters, for which the reader needs more of the file than deflate can leave
/// of a longer list. The head of its dataset is enough for these.
const MOST_PACKED_TEXTS: usize = 4096;

/// The deepest group. A hard link can make a group its own member.
const DEEPEST: usize = 32;

/// The most threads that read a project at a time.
const MOST_THREADS: usize = 4;

/// The length of a file for which one more thread reads it. Each keeps a list
/// of its own of what the file has, so that a small one is left to one.
const FOR_A_THREAD: u64 = 4 << 20;

/// The most arrays that wait for the writing once they are packed.
const MOST_AHEAD: usize = 32;

/// The most bytes of an array that is packed ahead. So much, for each that
/// waits, is what the memory has to hold beside the project.
const LARGEST_AHEAD: usize = 1 << 20;

fn goes_ahead(values: &[f64]) -> bool {
    size_of_val(values) <= LARGEST_AHEAD
}

/// As many threads as the machine has for them, up to `most`.
fn threads(most: usize) -> usize {
    thread::available_parallelism()
        .map_or(1, NonZero::get)
        .min(most)
}

/// How long a lock can still be there that was only just given back.
pub(super) const SOON: Duration = Duration::from_millis(100);

/// Where `link`, which is at `place` of `root`, leads to.
fn target(root: &Group, place: &str, link: &Link) -> Done<String> {
    let problem = match link.target(place) {
        None => format!("leads to {link}, out of the project"),
        Some(target) => match root.member(&target) {
            Some(Member::Group(_) | Member::Data(_)) if target.len() <= MOST_TARGET => {
                return Ok(target);
            }
            Some(Member::Group(_) | Member::Data(_)) => {
                let length = target.len();
                format!("leads to a place with a name of {length} bytes, over {MOST_TARGET}")
            }
            Some(Member::Link(_)) => format!("leads to {target}, which is a link itself"),
            None => format!("leads to {target}, where nothing is"),
        },
    };
    Err(ProjectError::at(place, problem))
}

/// The place in the file of the member `name` of the group at `place`.
fn member(place: &str, name: &str) -> Done<String> {
    if name.is_empty() || name == "." || name.contains(['/', '\0']) {
        return Err(ProjectError::at(
            place,
            format!("has a member named {name:?}, which is not a name HDF5 can hold"),
        ));
    }
    Ok(match place {
        "/" => format!("/{name}"),
        _ => format!("{place}/{name}"),
    })
}

trait Placed<T> {
    fn at(self, place: &str, doing: &str) -> Done<T>;
}

impl<T, E: Display> Placed<T> for Result<T, E> {
    fn at(self, place: &str, doing: &str) -> Done<T> {
        self.map_err(|e| ProjectError::at(place, format!("cannot be {doing}: {e}")))
    }
}

/// Writes the project to `made`, the new file at `path`. Where another save has
/// put its own file there since, it is refused.
pub(super) fn write(path: &Path, made: &fs::File, head: &Attributes, root: &Group) -> Done<()> {
    // HDF5 opens the file again and has to get the lock itself.
    let locking = if own(made, SOON)? {
        made.unlock()?;
        FileLocking::Enabled
    } else {
        FileLocking::Disabled
    };
    let file = H5File::options().locking(locking).create(path);
    let is_locked = |e: &io::Error| e.kind() == io::ErrorKind::WouldBlock;
    if matches!(&file, Err(Hdf5Error::Io(e)) if is_locked(e)) || !is_at(made, path)? {
        return Err(busy().into());
    }
    let file = file.at("/", "written")?;
    let top = file.root_group();
    for (name, attribute) in head {
        write_attribute(&top, "/", name, attribute)?;
    }
    let mut reals = Vec::new();
    add_reals(root, &mut reals);
    reals.retain(|values| !values.is_empty() && goes_ahead(values));
    let (ahead, packed) = mpsc::sync_channel(MOST_AHEAD);
    let pack_all = move || {
        for values in reals {
            if ahead.send(pack(values)).is_err() {
                return;
            }
        }
    };
    thread::scope(|scope| {
        // Without the thread, the writing packs every array itself.
        let packing = (threads(2) > 1).then(|| Builder::new().spawn_scoped(scope, pack_all));
        let done = {
            let mut written = Written {
                root,
                ahead: Ahead(packed),
                bytes_at: HashMap::new(),
            };
            write_group(&top, "/", root, 0, &mut written)
        };
        if let Some(Ok(packing)) = packing {
            // What it cannot pack was left to the writing.
            _ = packing.join();
        }
        done
    })?;
    file.close().at("/", "written")
}

/// An array of reals, its bytes as they are stored and the filters that were
/// left out of them.
type Packed<'a> = (&'a [f64], FormatResult<(Vec<u8>, u32)>);

fn pack(values: &[f64]) -> Packed<'_> {
    let mut filters = with_sum(for_numbers());
    for filter in &mut filters.filters {
        // HDF5 adds this itself where it does the packing.
        if filter.id == FILTER_SHUFFLE {
            filter.cd_values = vec![size_of::<f64>() as u32];
        }
    }
    let bytes: Vec<u8> = values.iter().flat_map(|x| x.to_le_bytes()).collect();
    (values, apply_filters_masked(&filters, &bytes))
}

/// Adds the arrays of reals within `group` in the order they are written in.
fn add_reals<'a>(group: &'a Group, reals: &mut Vec<&'a [f64]>) {
    for member in group.members.values() {
        match member {
            Member::Group(group) => add_reals(group, reals),
            Member::Data(data) => match &data.value {
                Value::Reals(values) => reals.push(values),
                Value::Grid(grid) => reals.push(grid.values()),
                _ => {}
            },
            Member::Link(_) => {}
        }
    }
}

/// The arrays of reals that another thread packs, in the order they are
/// written in.
struct Ahead<'a>(Receiver<Packed<'a>>);

impl Ahead<'_> {
    fn packed(&self, values: &[f64]) -> FormatResult<(Vec<u8>, u32)> {
        match goes_ahead(values).then(|| self.0.recv()) {
            Some(Ok((of, packed))) if std::ptr::eq(of, values) => packed,
            _ => pack(values).1,
        }
    }
}

struct Written<'a> {
    root: &'a Group,
    ahead: Ahead<'a>,
    /// The place of each array of bytes that is written.
    bytes_at: HashMap<&'a [u8], String>,
}

fn write_group<'a>(
    to: &H5Group,
    place: &str,
    group: &'a Group,
    depth: usize,
    written: &mut Written<'a>,
) -> Done<()> {
    if depth > DEEPEST {
        return Err(ProjectError::at(place, "is too deep in the project"));
    }
    for (name, attribute) in &group.attributes {
        write_attribute(to, place, name, attribute)?;
    }
    for (name, of) in &group.members {
        let place = member(place, name)?;
        match of {
            Member::Group(group) => {
                let made = to.create_group(name).at(&place, "written")?;
                write_group(&made, &place, group, depth + 1, written)?;
            }
            Member::Data(data) => {
                let bytes = match &data.value {
                    Value::Bytes(bytes)
                        if data.attributes.is_empty() && bytes.len() <= MOST_LINKED =>
                    {
                        Some(written.bytes_at.entry(bytes))
                    }
                    _ => None,
                };
                match bytes {
                    Some(Entry::Occupied(first)) => {
                        to.link(name, first.get()).at(&place, "written")?;
                    }
                    first => {
                        write_data(to, &place, name, data, &written.ahead)?;
                        if let Some(Entry::Vacant(first)) = first {
                            first.insert(place);
                        }
                    }
                }
            }
            Member::Link(link) => {
                let target = target(written.root, &place, link)?;
                to.create_soft_link(name, &target).at(&place, "written")?;
            }
        }
    }
    Ok(())
}

/// What an attribute can be written to.
trait Named {
    fn whole(&self, name: &str, value: i64) -> rust_hdf5::Result<()>;
    fn text(&self, name: &str, value: &str) -> rust_hdf5::Result<()>;
    fn texts(&self, name: &str, values: &[&str]) -> rust_hdf5::Result<()>;
}

impl Named for H5Group {
    fn whole(&self, name: &str, value: i64) -> rust_hdf5::Result<()> {
        self.set_attr_numeric(name, &value)
    }

    fn text(&self, name: &str, value: &str) -> rust_hdf5::Result<()> {
        self.set_attr_string(name, value)
    }

    fn texts(&self, name: &str, values: &[&str]) -> rust_hdf5::Result<()> {
        self.set_attr_string_array(name, values)
    }
}

impl Named for H5Dataset {
    fn whole(&self, name: &str, value: i64) -> rust_hdf5::Result<()> {
        self.new_attr::<i64>()
            .shape(())
            .create(name)?
            .write_numeric(&value)
    }

    fn text(&self, name: &str, value: &str) -> rust_hdf5::Result<()> {
        self.new_attr::<VarLenUnicode>()
            .shape(())
            .create(name)?
            .write_string(value)
    }

    fn texts(&self, name: &str, values: &[&str]) -> rust_hdf5::Result<()> {
        self.new_attr::<VarLenUnicode>()
            .shape([values.len() as u64])
            .create(name)?
            .write_string_array(values)
    }
}

fn write_attribute(to: &impl Named, place: &str, name: &str, attribute: &Attribute) -> Done<()> {
    if name.len() > MOST_NAME {
        let length = name.len();
        let problem = format!("has an attribute with a name of {length} bytes, over {MOST_NAME}");
        return Err(ProjectError::at(place, problem));
    }
    let at = format!("{place}@{name}");
    let texts = match attribute {
        Attribute::Whole(_) => &[][..],
        Attribute::Text(text) => std::slice::from_ref(text),
        Attribute::Texts(texts) => texts,
    };
    if texts.len() > MOST_WORDS {
        let problem = format!("has {} texts, over {MOST_WORDS}", texts.len());
        return Err(ProjectError::at(at, problem));
    }
    if name.is_empty() || name.contains('\0') || texts.iter().any(|text| text.contains('\0')) {
        return Err(ProjectError::at(at, "has a NUL character or no name"));
    }
    match attribute {
        Attribute::Whole(value) => to.whole(name, *value),
        Attribute::Text(text) => to.text(name, text),
        Attribute::Texts(texts) => {
            to.texts(name, &texts.iter().map(String::as_str).collect::<Vec<_>>())
        }
    }
    .at(&at, "written")
}

fn write_data(to: &H5Group, place: &str, name: &str, data: &Data, ahead: &Ahead) -> Done<()> {
    if data.attributes.contains_key(ENCODING) {
        return Err(ProjectError::at(
            format!("{place}@{ENCODING}"),
            "is written by the saving itself",
        ));
    }
    let (made, encoding) = match &data.value {
        Value::Flag(flag) => (single(to, name, HBool(u8::from(*flag))), None),
        Value::Whole(whole) => (single(to, name, *whole), None),
        Value::Real(real) => (single(to, name, *real), None),
        Value::Wholes(values) => (array(to, name, &[values.len()], values), None),
        Value::Reals(values) => (reals(to, name, &[values.len()], values, ahead), None),
        Value::Grid(grid) => {
            let shape = [grid.rows(), grid.columns()];
            (reals(to, name, &shape, grid.values(), ahead), None)
        }
        Value::Bytes(bytes) => (array(to, name, &[bytes.len()], bytes), None),
        Value::Text(value) if value.contains('\0') => text(to, name, &json(value), Some(JSON), 1),
        Value::Text(value) => text(to, name, value, None, 1),
        Value::Texts(values) if !fit_one_length(values) => {
            text(to, name, &json(values), Some(JSON), values.len())
        }
        Value::Texts(values) => (texts(to, name, values), None),
    };
    let made = made.at(place, "written")?;
    if let Some(encoding) = encoding {
        write_attribute(
            &made,
            place,
            ENCODING,
            &Attribute::Text(encoding.to_owned()),
        )?;
    }
    for (name, attribute) in &data.attributes {
        write_attribute(&made, place, name, attribute)?;
    }
    Ok(())
}

fn json<T: serde::Serialize + ?Sized>(value: &T) -> String {
    serde_json::to_string(value).expect("texts have a JSON form")
}

fn single<T: H5Type>(to: &H5Group, name: &str, value: T) -> rust_hdf5::Result<H5Dataset> {
    let made = to.new_dataset::<T>().scalar().compact().create(name)?;
    made.write_raw(&[value])?;
    Ok(made)
}

fn array<T: H5Type>(
    to: &H5Group,
    name: &str,
    shape: &[usize],
    values: &[T],
) -> rust_hdf5::Result<H5Dataset> {
    array_through(for_numbers(), to, name, shape, values)
}

fn reals(
    to: &H5Group,
    name: &str,
    shape: &[usize],
    values: &[f64],
    ahead: &Ahead,
) -> rust_hdf5::Result<H5Dataset> {
    let made = one_piece(to.new_dataset::<f64>(), shape, for_numbers()).create(name)?;
    if !values.is_empty() {
        let (bytes, left_out) = ahead.packed(values)?;
        made.write_chunk_raw(0, &bytes, left_out)?;
    }
    Ok(made)
}

/// What packs numbers. Higher levels take much longer and leave hardly less.
fn for_numbers() -> FilterPipeline {
    FilterPipeline::shuffle_deflate(1)
}

fn array_through<T: H5Type>(
    filters: FilterPipeline,
    to: &H5Group,
    name: &str,
    shape: &[usize],
    values: &[T],
) -> rust_hdf5::Result<H5Dataset> {
    let made = one_piece(to.new_dataset::<T>(), shape, filters).create(name)?;
    if !values.is_empty() {
        made.write_raw(values)?;
    }
    Ok(made)
}

/// `made` as an array of `shape` that is one piece, through `filters` and
/// with a sum to check it by. An empty array has no piece.
fn one_piece<T: H5Type>(
    made: rust_hdf5::dataset::DatasetBuilder<T>,
    shape: &[usize],
    filters: FilterPipeline,
) -> rust_hdf5::dataset::DatasetBuilder<T> {
    let shape: Vec<u64> = shape.iter().map(|&n| n as u64).collect();
    if shape.contains(&0) {
        return made.shape(shape);
    }
    made.shape(&shape)
        .chunk(&shape)
        .filter_pipeline(with_sum(filters))
}

fn with_sum(mut filters: FilterPipeline) -> FilterPipeline {
    filters.filters.push(Filter {
        id: FILTER_FLETCHER32,
        flags: 0,
        cd_values: Vec::new(),
        name: None,
    });
    filters
}

/// The type of a text of `length` bytes, padded with NUL characters.
fn text_type(length: usize) -> DatatypeMessage {
    DatatypeMessage::FixedString {
        size: length as u32,
        padding: 1,
        charset: 1,
    }
}

/// What packs `count` texts.
fn packed(count: usize) -> FilterPipeline {
    match count {
        0..=MOST_PACKED_TEXTS => FilterPipeline::deflate(4),
        _ => FilterPipeline { filters: vec![] },
    }
}

/// One text, which stands for `count`, and how it is stored where that is not
/// as itself.
fn text(
    to: &H5Group,
    name: &str,
    text: &str,
    encoding: Option<&'static str>,
    count: usize,
) -> (rust_hdf5::Result<H5Dataset>, Option<&'static str>) {
    if text.len() > MAX_COMPACT_DATA {
        let bytes = text.as_bytes();
        return (
            array_through(packed(count), to, name, &[bytes.len()], bytes),
            encoding.or(Some(UTF_8)),
        );
    }
    let mut bytes = text.as_bytes().to_vec();
    bytes.resize(text.len().max(1), 0);
    let made = to
        .new_dataset::<u8>()
        .datatype(text_type(bytes.len()))
        .scalar()
        .compact()
        .create(name)
        .and_then(|made| made.write_raw_bytes(&bytes).map(|()| made));
    (made, encoding)
}

/// The length a list of texts is stored with, that of the longest.
fn longest(texts: &[String]) -> usize {
    texts.iter().map(String::len).max().unwrap_or(0).max(1)
}

/// Whether a list of texts can be stored as texts of one length: none of them
/// ends early at a NUL, and a long one among many does not make them all long.
fn fit_one_length(texts: &[String]) -> bool {
    let used: usize = texts.iter().map(|text| text.len() + 8).sum();
    !texts.iter().any(|text| text.contains('\0'))
        && longest(texts) <= MAX_COMPACT_DATA
        && longest(texts) * texts.len() <= MAX_COMPACT_DATA.max(16 * used)
}

fn texts(to: &H5Group, name: &str, texts: &[String]) -> rust_hdf5::Result<H5Dataset> {
    let length = longest(texts);
    let mut bytes = Vec::with_capacity(length * texts.len());
    for (i, text) in texts.iter().enumerate() {
        bytes.extend_from_slice(text.as_bytes());
        bytes.resize((i + 1) * length, 0);
    }
    let made = to.new_dataset::<u8>().datatype(text_type(length));
    let made = one_piece(made, &[texts.len()], packed(texts.len())).create(name)?;
    if !bytes.is_empty() {
        made.write_raw_bytes(&bytes)?;
    }
    Ok(made)
}

/// Refuses what is not a regular file, such as a named pipe, where opening can
/// wait for ever.
pub(super) fn is_regular(path: &Path) -> io::Result<()> {
    match fs::metadata(path)?.is_file() {
        true => Ok(()),
        false => Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file")),
    }
}

/// Whether `file` is the one at `path`, where another can have come since it
/// was opened.
pub(super) fn is_at(file: &fs::File, path: &Path) -> io::Result<bool> {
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

/// What a file holds, for a program to tell whether another one has changed it
/// since. Neither its time nor its number tells that: a file can change twice in
/// one tick of the clock, and the same one can be copied back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileState {
    length: u64,
    sum: u64,
}

impl FileState {
    pub(super) fn of(mut file: &fs::File) -> io::Result<FileState> {
        file.rewind()?;
        let (mut length, mut sum) = (0, DefaultHasher::new());
        let mut bytes = Vec::new();
        while file.take(1 << 16).read_to_end(&mut bytes)? > 0 {
            length += bytes.len() as u64;
            sum.write(&bytes);
            bytes.clear();
        }
        Ok(FileState {
            length,
            sum: sum.finish(),
        })
    }

    pub(super) fn is_of(self, file: &fs::File) -> io::Result<bool> {
        Ok(file.metadata()?.len() == self.length && FileState::of(file)? == self)
    }
}

/// Whether `file` can be one that a save left when it was stopped. HDF5 writes
/// the start of a file last.
pub(super) fn is_left(file: &fs::File) -> io::Result<bool> {
    let mut start = Vec::new();
    file.take(HDF5_SIGNATURE.len() as u64)
        .read_to_end(&mut start)?;
    Ok(start == HDF5_SIGNATURE || start.iter().all(|byte| *byte == 0))
}

pub(super) fn busy() -> io::Error {
    let kind = io::ErrorKind::WouldBlock;
    io::Error::new(kind, "another program is writing the file")
}

/// Has no other program write `file` for as long as it is open, if the file
/// system has locks. Where one is writing it, it is refused.
pub(super) fn hold(file: &fs::File) -> io::Result<()> {
    locked(SOON, || file.try_lock_shared()).map(|_| ())
}

/// Has no other save touch `file` for as long as it is open, and returns
/// whether the file system has locks for that. Where one is writing it for
/// longer than `patience`, it is refused.
pub(super) fn own(file: &fs::File, patience: Duration) -> io::Result<bool> {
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

/// A file open for reading.
pub(super) struct Project {
    path: PathBuf,
    file: H5File,
    length: u64,
    held: fs::File,
}

impl Project {
    pub(super) fn open(path: &Path) -> Done<Project> {
        // A file is opened as HDF5 by its name alone, under which a save can
        // have put another one since it was held.
        for _ in 0..10 {
            is_regular(path)?;
            let held = fs::File::open(path)?;
            hold(&held)?;
            let opened = H5File::options().no_locking().open(path);
            if !is_at(&held, path)? {
                continue;
            }
            let unreadable = |e| format!("it cannot be read as HDF5: {e}");
            return Ok(Project {
                path: path.to_path_buf(),
                file: opened.map_err(|e| ProjectError::NotAProject(unreadable(e)))?,
                length: held.metadata()?.len(),
                held,
            });
        }
        let kind = io::ErrorKind::WouldBlock;
        Err(io::Error::new(kind, "other programs keep replacing the file").into())
    }

    /// What the file holds. Nothing read after this is older, so a change in
    /// between shows as one.
    pub(super) fn state(&mut self) -> Done<FileState> {
        let state = FileState::of(&self.held)?;
        // HDF5 has kept the start of the file since it opened it.
        if let Some(file) = opened_again(&self.path, &self.held) {
            self.file = file;
        }
        Ok(state)
    }

    /// Those of the root's attributes `names` that can be read.
    pub(super) fn head(&self, names: &[&str]) -> Attributes {
        let root = self.file.root_group();
        let room = Room::of(self.length);
        let reader = Reader {
            file: &self.file,
            length: self.length,
            room: &room,
        };
        let read = |name: &&str| {
            let attribute = reader.attribute(name, root.attr(name), name).ok()?;
            Some((name.to_string(), attribute))
        };
        names.iter().filter_map(read).collect()
    }

    pub(super) fn read(&self) -> Done<Group> {
        let most = (1 + self.length / FOR_A_THREAD).min(MOST_THREADS as u64);
        match threads(most as usize) {
            1 => self.read_with(1),
            // Which of several threads meets something first is chance. Alone,
            // one always ends at the same place.
            threads => match catch_unwind(AssertUnwindSafe(|| self.read_with(threads))) {
                Ok(Ok(root)) => Ok(root),
                _ => self.read_with(1),
            },
        }
    }

    /// Reads the groups of each depth with up to `threads` threads.
    fn read_with(&self, threads: usize) -> Done<Group> {
        let room = Room::of(self.length);
        let mut root = Group::default();
        let mut found = vec![("/".to_owned(), &mut root)];
        let mut depth = 0;
        while let Some((place, _)) = found.first() {
            if depth > DEEPEST {
                return Err(ProjectError::at(place, "is too deep in the project"));
            }
            self.fill(&mut found, &room, threads)?;
            let mut below = Vec::new();
            for (place, group) in found {
                for (name, found) in &mut group.members {
                    if let Member::Group(group) = found {
                        below.push((member(&place, name)?, group));
                    }
                }
            }
            found = below;
            depth += 1;
        }
        Ok(root)
    }

    /// Reads each of `groups` up to the groups within it.
    fn fill(&self, groups: &mut [(String, &mut Group)], room: &Room, threads: usize) -> Done<()> {
        let threads = threads.min(groups.len());
        let (path, held, length) = (&*self.path, &self.held, self.length);
        let left = Mutex::new(groups.iter_mut());
        let read = |file: &H5File| {
            let reader = Reader { file, length, room };
            loop {
                let Some((place, group)) = left.lock().unwrap().next() else {
                    return Ok(());
                };
                match reader.group(place) {
                    Ok(read) => **group = read,
                    Err(e) => {
                        left.lock().unwrap().by_ref().for_each(drop);
                        return Err(e);
                    }
                }
            }
        };
        // HDF5 keeps a file to the thread that opened it. One that cannot open
        // it leaves its part to the others.
        let help = || opened_again(path, held).map_or(Ok(()), |file| read(&file));
        thread::scope(|scope| {
            let helpers: Vec<_> = (1..threads)
                .map_while(|_| thread::Builder::new().spawn_scoped(scope, help).ok())
                .collect();
            let own = read(&self.file);
            helpers.into_iter().fold(own, |all, helper| {
                all.and(helper.join().unwrap_or_else(|panic| resume_unwind(panic)))
            })
        })
    }
}

/// The file `held` as HDF5 opens it, by `path`, unless another one is there now.
fn opened_again(path: &Path, held: &fs::File) -> Option<H5File> {
    let file = H5File::options().no_locking().open(path).ok()?;
    is_at(held, path).ok()?.then_some(file)
}

/// How many more bytes a file can hold. Whatever the reader keeps is counted
/// here first.
struct Room {
    /// Of links, names and attributes, which HDF5 does not pack.
    plain: Mutex<u64>,
    /// Of values, as they are in memory.
    values: Mutex<u64>,
}

impl Room {
    fn of(length: u64) -> Room {
        Room {
            plain: length.into(),
            values: length.saturating_mul(MOST_FROM_ONE).into(),
        }
    }

    fn plain(&self, bytes: usize, place: &str) -> Done<()> {
        Room::take(&self.plain, bytes, place)
    }

    fn values(&self, bytes: usize, place: &str) -> Done<()> {
        Room::take(&self.values, bytes, place)
    }

    fn take(left: &Mutex<u64>, bytes: usize, place: &str) -> Done<()> {
        let mut left = left.lock().unwrap();
        *left = left
            .checked_sub(bytes as u64)
            .ok_or_else(|| ProjectError::at(place, "is more than the file can hold"))?;
        Ok(())
    }
}

/// What reads the tree. It gives up before it reads more than a file of this
/// length can hold, whatever the sizes in the file say.
struct Reader<'a> {
    file: &'a H5File,
    length: u64,
    room: &'a Room,
}

impl Reader<'_> {
    /// The group at `place`, in which each group is still an empty one.
    fn group(&self, place: &str) -> Done<Group> {
        let from = self.file.root_group().group(place).at(place, "read")?;
        let mut group = Group::default();
        for name in from.attr_names().at(place, "read")? {
            let attribute = self.attribute(&name, from.attr(&name), &format!("{place}@{name}"))?;
            group.attributes.insert(name, attribute);
        }
        let links = from.link_names().at(place, "read")?;
        for name in &links {
            self.room.plain(LEAST_ENTRY + name.len(), place)?;
        }
        let set = |names: rust_hdf5::Result<Vec<String>>| -> Done<BTreeSet<String>> {
            Ok(names.at(place, "read")?.into_iter().collect())
        };
        let groups = set(from.group_names())?;
        let datasets = set(from.dataset_names())?;
        for name in links {
            let place = member(place, &name)?;
            let found = match from.link_class(&name).at(&place, "read")? {
                LinkClass::Soft { path } if path.starts_with('/') => {
                    self.room.plain(path.len(), &place)?;
                    Member::Link(Link::new(&place, &path))
                }
                LinkClass::Hard if groups.contains(&name) => Member::Group(Group::default()),
                LinkClass::Hard if datasets.contains(&name) => {
                    let member = self.file.dataset(&place).at(&place, "read")?;
                    Member::Data(self.data(&member, &place)?)
                }
                _ => {
                    let reason = from.unreadable_reason(&name).ok().flatten();
                    return Err(ProjectError::at(
                        place,
                        match reason {
                            Some(reason) => format!("cannot be read: {reason}"),
                            None => "is neither a group, a value nor a link within the file".into(),
                        },
                    ));
                }
            };
            if group.members.insert(name, found).is_some() {
                return Err(ProjectError::at(place, "is there twice"));
            }
        }
        Ok(group)
    }

    fn data(&self, from: &H5Dataset, place: &str) -> Done<Data> {
        let mut attributes = Attributes::new();
        for name in from.attr_names().at(place, "read")? {
            let attribute = self.attribute(&name, from.attr(&name), &format!("{place}@{name}"))?;
            attributes.insert(name, attribute);
        }
        let encoding = attributes.remove(ENCODING);
        let value = self.value(from, place)?;
        let value = match (value, encoding) {
            (value, None) => value,
            (Value::Text(text), Some(Attribute::Text(encoding))) if encoding == JSON => {
                self.decoded(&text, place)?
            }
            (Value::Bytes(bytes), Some(Attribute::Text(encoding)))
                if encoding == JSON || encoding == UTF_8 =>
            {
                let text = String::from_utf8(bytes).at(place, "read")?;
                match encoding.as_str() {
                    JSON => self.decoded(&text, place)?,
                    _ => Value::Text(text),
                }
            }
            (_, Some(encoding)) => {
                return Err(ProjectError::at(
                    format!("{place}@{ENCODING}"),
                    format!("is {encoding:?}, which does not go with the value"),
                ));
            }
        };
        Ok(Data { value, attributes })
    }

    fn value(&self, from: &H5Dataset, place: &str) -> Done<Value> {
        let kind = from.datatype().at(place, "read")?;
        let shape = from.shape().at(place, "read")?;
        if from.is_null() {
            return Err(ProjectError::at(place, "has no value"));
        }
        let count = self.count(from, &shape, place)?;
        let value = match shape[..] {
            [] if kind == f64::hdf5_type() => Value::Real(one(from, place)?),
            [] if kind == i64::hdf5_type() => Value::Whole(one(from, place)?),
            [] if is_flag(&kind) => match from.read_raw_bytes().at(place, "read")?[..] {
                [0] => Value::Flag(false),
                [1] => Value::Flag(true),
                _ => return Err(ProjectError::at(place, "is neither true nor false")),
            },
            [] if text_length(&kind).is_some() => {
                Value::Text(read_texts(from, &kind, count, place)?.remove(0))
            }
            [_] if kind == f64::hdf5_type() => Value::Reals(all(from, count, place)?),
            [_] if kind == i64::hdf5_type() => Value::Wholes(all(from, count, place)?),
            [_] if kind == u8::hdf5_type() => Value::Bytes(all(from, count, place)?),
            [_] if text_length(&kind).is_some() => {
                self.list(count, place)?;
                Value::Texts(read_texts(from, &kind, count, place)?)
            }
            [rows, columns] if kind == f64::hdf5_type() => {
                let grid = Grid::new(rows as usize, columns as usize, all(from, count, place)?);
                Value::Grid(grid.ok_or_else(|| ProjectError::at(place, "is cut short"))?)
            }
            _ => {
                return Err(ProjectError::at(
                    place,
                    format!("is {kind} of shape {shape:?}, which a project does not have"),
                ));
            }
        };
        Ok(value)
    }

    /// The number of elements of a dataset of `shape`, once the file holds
    /// enough for them.
    fn count(&self, from: &H5Dataset, shape: &[u64], place: &str) -> Done<usize> {
        let size = from.element_size() as u64;
        let product = |dims: &[u64]| dims.iter().try_fold(1u64, |n, &dim| n.checked_mul(dim));
        let too_much = || {
            ProjectError::at(
                place,
                format!("says it is of shape {shape:?}, more than the file holds"),
            )
        };
        let count = product(shape).ok_or_else(too_much)?;
        let bytes = count.checked_mul(size).ok_or_else(too_much)?;
        if bytes == 0 {
            return Ok(0);
        }
        let most = match from.storage_layout().at(place, "read")? {
            StorageLayout::Compact => MAX_COMPACT_DATA as u64,
            StorageLayout::Contiguous if from.external_files().at(place, "read")?.is_empty() => {
                self.length
            }
            StorageLayout::Chunked => {
                let filters = from.filters().at(place, "read")?;
                if let Some(filter) = filters.iter().find(|filter| {
                    ![FILTER_DEFLATE, FILTER_SHUFFLE, FILTER_FLETCHER32].contains(&filter.id)
                }) {
                    return Err(ProjectError::at(
                        place,
                        format!(
                            "is packed by HDF5 filter {}, which a project does not use",
                            filter.id
                        ),
                    ));
                }
                let piece = from.chunk_dims().unwrap_or_default();
                if piece.len() != shape.len() || piece.iter().zip(shape).any(|(p, n)| p < n) {
                    return Err(ProjectError::at(place, "is stored in more than one piece"));
                }
                let (stored, _) = from
                    .read_chunk_raw_at(&vec![0; shape.len()])
                    .at(place, "read")?;
                let most = (stored.len() as u64).saturating_mul(MOST_FROM_ONE);
                let piece = product(&piece).and_then(|count| count.checked_mul(size));
                if piece.is_none_or(|piece| piece > most) {
                    return Err(too_much());
                }
                most
            }
            _ => return Err(ProjectError::at(place, "is kept in another file")),
        };
        if bytes > most {
            return Err(too_much());
        }
        let bytes = usize::try_from(bytes).map_err(|_| too_much())?;
        self.room.values(bytes, place).map_err(|_| too_much())?;
        usize::try_from(count).map_err(|_| too_much())
    }

    /// Makes room for a list of `count` texts, besides their letters.
    fn list(&self, count: usize, place: &str) -> Done<()> {
        let bytes = count.saturating_mul(size_of::<String>());
        self.room.values(bytes, place)
    }

    fn decoded(&self, text: &str, place: &str) -> Done<Value> {
        if !text.starts_with('[') {
            return serde_json::from_str(text)
                .map(Value::Text)
                .at(place, "read");
        }
        let mut quotes = 0;
        let mut letters = text.bytes();
        while let Some(letter) = letters.next() {
            match letter {
                b'"' => quotes += 1,
                b'\\' => _ = letters.next(),
                _ => {}
            }
        }
        self.list(quotes / 2, place)?;
        serde_json::from_str(text)
            .map(Value::Texts)
            .at(place, "read")
    }

    fn attribute(
        &self,
        name: &str,
        from: rust_hdf5::Result<H5Attribute>,
        place: &str,
    ) -> Done<Attribute> {
        self.room.plain(LEAST_ENTRY + name.len(), place)?;
        let attribute = read_attribute(&from.at(place, "read")?, place)?;
        match &attribute {
            Attribute::Whole(_) => {}
            Attribute::Text(text) => self.room.plain(text.len(), place)?,
            Attribute::Texts(texts) => {
                let letters: usize = texts.iter().map(String::len).sum();
                self.room
                    .plain(LEAST_ENTRY * texts.len() + letters, place)?;
            }
        }
        Ok(attribute)
    }
}

/// Every element of a dataset that has `count`.
fn all<T: H5Type>(from: &H5Dataset, count: usize, place: &str) -> Done<Vec<T>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let values = from.read_raw::<T>().at(place, "read")?;
    if values.len() != count {
        return Err(ProjectError::at(place, "is cut short"));
    }
    Ok(values)
}

fn one<T: H5Type>(from: &H5Dataset, place: &str) -> Done<T> {
    Ok(all(from, 1, place)?.remove(0))
}

/// Whether `kind` is what h5py reads as `bool`. It writes one itself on a
/// signed byte, this program on an unsigned one.
fn is_flag(kind: &DatatypeMessage) -> bool {
    let DatatypeMessage::Enum { members, .. } = kind else {
        return false;
    };
    members.len() == 2
        && members[0].name == "FALSE"
        && members[0].value == [0]
        && members[1].name == "TRUE"
        && members[1].value == [1]
}

/// The length `kind` has where it is a text as this program stores it.
fn text_length(kind: &DatatypeMessage) -> Option<usize> {
    match kind {
        DatatypeMessage::FixedString {
            size,
            padding: 1,
            charset: 1,
        } if *size > 0 => Some(*size as usize),
        _ => None,
    }
}

fn read_texts(
    from: &H5Dataset,
    kind: &DatatypeMessage,
    count: usize,
    place: &str,
) -> Done<Vec<String>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let length = text_length(kind).unwrap_or(1);
    let bytes = from.read_raw_bytes().at(place, "read")?;
    if Some(bytes.len()) != length.checked_mul(count) {
        return Err(ProjectError::at(place, "is cut short"));
    }
    bytes
        .chunks_exact(length)
        .map(|text| {
            let end = text.iter().position(|&b| b == 0).unwrap_or(length);
            if text[end..].iter().any(|&b| b != 0) {
                return Err(ProjectError::at(place, "goes on after a NUL character"));
            }
            String::from_utf8(text[..end].to_vec()).at(place, "read")
        })
        .collect()
}

fn read_attribute(from: &H5Attribute, place: &str) -> Done<Attribute> {
    let kind = from.datatype().at(place, "read")?;
    let shape = from.shape().at(place, "read")?;
    let null = from.is_null().at(place, "read")?;
    Ok(match (&kind, &shape[..]) {
        (DatatypeMessage::VarLenString { .. }, []) if !null => {
            Attribute::Text(from.read_string().at(place, "read")?)
        }
        (DatatypeMessage::VarLenString { .. }, [count]) if *count <= MOST_WORDS as u64 => {
            let texts = from.read_strings().at(place, "read")?;
            if texts.len() as u64 != *count {
                return Err(ProjectError::at(place, "is cut short"));
            }
            Attribute::Texts(texts)
        }
        (_, []) if !null && kind == i64::hdf5_type() => {
            Attribute::Whole(from.read_numeric().at(place, "read")?)
        }
        _ => {
            return Err(ProjectError::at(
                place,
                format!("is {kind} of shape {shape:?}, which a project does not have"),
            ));
        }
    })
}
