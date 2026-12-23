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
use std::io;
use std::path::Path;

use rust_hdf5::format::messages::filter::{
    FILTER_DEFLATE, FILTER_FLETCHER32, FILTER_SHUFFLE, Filter, FilterPipeline,
};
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

/// The fewest bytes a member of a group takes: a hard link with a name of one
/// letter.
const LEAST_MEMBER: u64 = 16;

/// The most bytes that become a link where they are there already. The reader
/// counts them once more for the link, and allows no more for it than this.
const MOST_LINKED: usize = (LEAST_MEMBER * MOST_FROM_ONE) as usize;

/// The deepest group. A hard link can make a group its own member.
const DEEPEST: usize = 32;

/// Where `link`, which is at `place` of `root`, leads to.
fn target(root: &Group, place: &str, link: &Link) -> Done<String> {
    let problem = match link.target(place) {
        None => format!("leads to {link}, out of the project"),
        Some(target) => match root.member(&target) {
            Some(Member::Group(_) | Member::Data(_)) => return Ok(target),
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

pub(super) fn write(path: &Path, head: &Attributes, root: &Group) -> Done<()> {
    let file = H5File::options()
        .locking(FileLocking::BestEffort)
        .create(path)
        .at("/", "written")?;
    let top = file.root_group();
    for (name, attribute) in head {
        write_attribute(&top, "/", name, attribute)?;
    }
    let mut written = Written {
        root,
        bytes_at: HashMap::new(),
    };
    write_group(&top, "/", root, 0, &mut written)?;
    file.close().at("/", "written")
}

struct Written<'a> {
    root: &'a Group,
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
                        write_data(to, &place, name, data)?;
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
    let at = format!("{place}@{name}");
    let texts = match attribute {
        Attribute::Whole(_) => &[][..],
        Attribute::Text(text) => std::slice::from_ref(text),
        Attribute::Texts(texts) => texts,
    };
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

fn write_data(to: &H5Group, place: &str, name: &str, data: &Data) -> Done<()> {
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
        Value::Reals(values) => (array(to, name, &[values.len()], values), None),
        Value::Grid(grid) => (
            array(to, name, &[grid.rows(), grid.columns()], grid.values()),
            None,
        ),
        Value::Bytes(bytes) => (array(to, name, &[bytes.len()], bytes), None),
        Value::Text(value) if value.contains('\0') => text(to, name, &json(value), Some(JSON)),
        Value::Text(value) => text(to, name, value, None),
        Value::Texts(values) if !fit_one_length(values) => {
            text(to, name, &json(values), Some(JSON))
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
    let made = one_piece(
        to.new_dataset::<T>(),
        shape,
        FilterPipeline::shuffle_deflate(4),
    )
    .create(name)?;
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
    mut filters: FilterPipeline,
) -> rust_hdf5::dataset::DatasetBuilder<T> {
    let shape: Vec<u64> = shape.iter().map(|&n| n as u64).collect();
    if shape.contains(&0) {
        return made.shape(shape);
    }
    filters.filters.push(Filter {
        id: FILTER_FLETCHER32,
        flags: 0,
        cd_values: Vec::new(),
        name: None,
    });
    made.shape(&shape).chunk(&shape).filter_pipeline(filters)
}

/// The type of a text of `length` bytes, padded with NUL characters.
fn text_type(length: usize) -> DatatypeMessage {
    DatatypeMessage::FixedString {
        size: length as u32,
        padding: 1,
        charset: 1,
    }
}

/// One text, and how it is stored where that is not as itself.
fn text(
    to: &H5Group,
    name: &str,
    text: &str,
    encoding: Option<&'static str>,
) -> (rust_hdf5::Result<H5Dataset>, Option<&'static str>) {
    if text.len() > MAX_COMPACT_DATA {
        return (
            array(to, name, &[text.len()], text.as_bytes()),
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
    let made = one_piece(made, &[texts.len()], FilterPipeline::deflate(4)).create(name)?;
    if !bytes.is_empty() {
        made.write_raw_bytes(&bytes)?;
    }
    Ok(made)
}

/// A file open for reading.
pub(super) struct Project {
    file: H5File,
    length: u64,
}

impl Project {
    pub(super) fn open(path: &Path) -> Done<Project> {
        let length = std::fs::File::open(path)?.metadata()?.len();
        let opened = |locking| H5File::options().locking(locking).open(path);
        let file = match opened(FileLocking::Enabled) {
            Err(Hdf5Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                return Err(io::Error::new(e.kind(), "another program is writing the file").into());
            }
            // A file system without locks.
            Err(Hdf5Error::Io(_)) => opened(FileLocking::BestEffort),
            opened => opened,
        }
        .map_err(|e| ProjectError::NotAProject(format!("it cannot be read as HDF5: {e}")))?;
        Ok(Project { file, length })
    }

    /// Those of the root's attributes `names` that can be read.
    pub(super) fn head(&self, names: &[&str]) -> Attributes {
        let root = self.file.root_group();
        let read = |name: &&str| {
            let attribute = read_attribute(&root.attr(name).ok()?, name).ok()?;
            Some((name.to_string(), attribute))
        };
        names.iter().filter_map(read).collect()
    }

    pub(super) fn read(&self) -> Done<Group> {
        Reader {
            file: &self.file,
            length: self.length,
            objects: self.length / LEAST_MEMBER,
            bytes: self.length.saturating_mul(MOST_FROM_ONE),
        }
        .group(&self.file.root_group(), "/", 0)
    }
}

/// What reads the tree. It gives up before it reads more than a file of this
/// length can hold, whatever the sizes in the file say.
struct Reader<'a> {
    file: &'a H5File,
    length: u64,
    /// How many more objects there can be.
    objects: u64,
    /// How many more bytes of values there can be.
    bytes: u64,
}

impl Reader<'_> {
    fn group(&mut self, from: &H5Group, place: &str, depth: usize) -> Done<Group> {
        if depth > DEEPEST {
            return Err(ProjectError::at(place, "is too deep in the project"));
        }
        let mut group = Group::default();
        for name in from.attr_names().at(place, "read")? {
            let place = format!("{place}@{name}");
            let attribute = from.attr(&name).at(&place, "read")?;
            group
                .attributes
                .insert(name, read_attribute(&attribute, &place)?);
        }
        let set = |names: rust_hdf5::Result<Vec<String>>| -> Done<BTreeSet<String>> {
            Ok(names.at(place, "read")?.into_iter().collect())
        };
        let groups = set(from.group_names())?;
        let datasets = set(from.dataset_names())?;
        for name in from.link_names().at(place, "read")? {
            let place = member(place, &name)?;
            self.objects = self.objects.checked_sub(1).ok_or_else(|| {
                ProjectError::at(&place, "is one more object than the file can hold")
            })?;
            let found = match from.link_class(&name).at(&place, "read")? {
                LinkClass::Soft { path } if path.starts_with('/') => {
                    Member::Link(Link::new(&place, &path))
                }
                LinkClass::Hard if groups.contains(&name) => {
                    let member = from.group(&name).at(&place, "read")?;
                    Member::Group(self.group(&member, &place, depth + 1)?)
                }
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

    fn data(&mut self, from: &H5Dataset, place: &str) -> Done<Data> {
        let mut attributes = Attributes::new();
        for name in from.attr_names().at(place, "read")? {
            let place = format!("{place}@{name}");
            let attribute = from.attr(&name).at(&place, "read")?;
            attributes.insert(name, read_attribute(&attribute, &place)?);
        }
        let encoding = attributes.remove(ENCODING);
        let value = self.value(from, place)?;
        let value = match (value, encoding) {
            (value, None) => value,
            (Value::Text(text), Some(Attribute::Text(encoding))) if encoding == JSON => {
                from_json(&text, place)?
            }
            (Value::Bytes(bytes), Some(Attribute::Text(encoding)))
                if encoding == JSON || encoding == UTF_8 =>
            {
                let text = String::from_utf8(bytes).at(place, "read")?;
                match encoding.as_str() {
                    JSON => from_json(&text, place)?,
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

    fn value(&mut self, from: &H5Dataset, place: &str) -> Done<Value> {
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
    fn count(&mut self, from: &H5Dataset, shape: &[u64], place: &str) -> Done<usize> {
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
        self.bytes = self.bytes.checked_sub(bytes).ok_or_else(too_much)?;
        usize::try_from(count).map_err(|_| too_much())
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

fn from_json(text: &str, place: &str) -> Done<Value> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Texts {
        One(String),
        Many(Vec<String>),
    }
    Ok(match serde_json::from_str(text).at(place, "read")? {
        Texts::One(text) => Value::Text(text),
        Texts::Many(texts) => Value::Texts(texts),
    })
}

fn read_attribute(from: &H5Attribute, place: &str) -> Done<Attribute> {
    let kind = from.datatype().at(place, "read")?;
    let shape = from.shape().at(place, "read")?;
    let null = from.is_null().at(place, "read")?;
    Ok(match (&kind, &shape[..]) {
        (DatatypeMessage::VarLenString { .. }, []) if !null => {
            Attribute::Text(from.read_string().at(place, "read")?)
        }
        (DatatypeMessage::VarLenString { .. }, [count]) => {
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
