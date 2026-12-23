//! Typed values as members of a project's tree.
//!
//! [`record!`](crate::record) lists the fields of a type once, for both ways.
//! [`take`] accepts only the very member [`put`] writes for the value it
//! read, so that nothing in a file is passed over or put right in silence.

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::ProjectError;
use super::tree::{Attribute, Attributes, Data, Grid, Group, Member, Value};

type Done<T> = Result<T, ProjectError>;

/// The attribute of a group that names those of its fields that are not set.
const UNSET: &str = "unset";

/// A value that is one member of the tree.
pub trait Stored: Sized {
    /// The member that holds it. A link in it is a place in the member that
    /// [`put`] makes of the whole value, or in the root if it starts with `/`.
    fn store(&self) -> Result<Member, ProjectError>;

    /// The value `member` holds. Whether `member` holds anything else is for
    /// [`take`] to say.
    fn read(member: &Member) -> Result<Self, ProjectError>;
}

/// A value whose member is a group of its fields, as
/// [`record!`](crate::record) makes it. A list of them is a group of numbered
/// members.
pub trait Record: Stored {}

/// A field of a record: a [`Stored`] value, or an `Option` of one, which the
/// attribute `unset` of its group names where it is `None`.
pub trait Field: Sized {
    fn put(&self, name: &str, units: Option<&str>, group: &mut Group) -> Result<(), ProjectError>;

    fn take(name: &str, group: &Group) -> Result<Self, ProjectError>;
}

fn is_unset(name: &str, group: &Group) -> bool {
    matches!(group.attributes.get(UNSET), Some(Attribute::Texts(names)) if names.iter().any(|n| n == name))
}

fn not_there(name: &str) -> ProjectError {
    ProjectError::at("", "is not there").inside(name)
}

impl<T: Stored> Field for T {
    fn put(&self, name: &str, units: Option<&str>, group: &mut Group) -> Done<()> {
        let mut member = self.store().map_err(|e| e.inside(name))?;
        if let (Member::Data(data), Some(units)) = (&mut member, units) {
            let units = Attribute::Text(units.to_owned());
            data.attributes.insert("units".to_owned(), units);
        }
        match group.members.insert(name.to_owned(), member) {
            None => Ok(()),
            Some(_) => Err(ProjectError::at("", "is there twice").inside(name)),
        }
    }

    fn take(name: &str, group: &Group) -> Done<T> {
        let member = group.members.get(name).ok_or_else(|| not_there(name))?;
        T::read(member).map_err(|e| e.inside(name))
    }
}

impl<T: Stored> Field for Option<T> {
    fn put(&self, name: &str, units: Option<&str>, group: &mut Group) -> Done<()> {
        if let Some(value) = self {
            return value.put(name, units, group);
        }
        let unset = group.attributes.entry(UNSET.to_owned());
        if let Attribute::Texts(names) = unset.or_insert(Attribute::Texts(Vec::new())) {
            names.push(name.to_owned());
        }
        Ok(())
    }

    fn take(name: &str, group: &Group) -> Done<Option<T>> {
        match (group.members.contains_key(name), is_unset(name, group)) {
            (true, false) => T::take(name, group).map(Some),
            (false, true) => Ok(None),
            (true, true) => {
                Err(ProjectError::at("", "is there, and said to be unset").inside(name))
            }
            (false, false) => {
                Err(ProjectError::at("", "is not there, nor said to be unset").inside(name))
            }
        }
    }
}

/// Makes a type [`Stored`](crate::project::Stored).
///
/// A struct is a group of the NeXus class given, a field a member of it, by
/// its own name or another and with units if it has some:
///
/// ```
/// use feffit::project::{Group, put, take};
///
/// #[derive(Debug, PartialEq)]
/// struct Peak {
///     label: String,
///     center: f64,
///     width: Option<f64>,
///     shape: Shape,
/// }
///
/// #[derive(Debug, PartialEq)]
/// enum Shape {
///     Gauss,
///     Lorentz,
/// }
///
/// feffit::record! {
///     struct Peak: "NXparameters" { label as "name", center in "eV", width in "eV", shape }
/// }
/// feffit::record! {
///     enum Shape { Gauss = "gaussian", Lorentz = "lorentzian" }
/// }
///
/// let peak = Peak { label: "1/2".into(), center: 7112.0, width: None, shape: Shape::Lorentz };
/// let mut root = Group::default();
/// put(&mut root, "peak", &peak)?;
/// assert_eq!(take::<Peak>(&mut root, "peak")?, peak);
/// # Ok::<(), feffit::project::ProjectError>(())
/// ```
///
/// Sections after the fields put the fields they list in a group of their
/// own, and `with` names a function that is given the value and its group
/// after them all. An enum whose variants have fields is a group as well,
/// with the word of the variant in `kind`; a field without a name of its own
/// is given one, as in `"flat" = Flat(names)`.
///
/// Every field and variant has to be listed: a new one does not compile until
/// it is.
#[macro_export]
macro_rules! record {
    (struct $of:ident: $class:literal {
        $($field:ident $(as $name:literal)? $(in $units:literal)?),* $(,)?
    } $($section:literal: $section_class:literal {
        $($inner:ident $(as $inner_name:literal)? $(in $inner_units:literal)?),* $(,)?
    })* $(with $finish:path)?) => {
        impl $crate::project::Stored for $of {
            fn store(&self) -> Result<$crate::project::Member, $crate::project::ProjectError> {
                let $of { $($field,)* $($($inner,)*)* } = self;
                let mut group = $crate::project::Group::of_class($class);
                $($crate::project::Field::put(
                    $field,
                    $crate::record!(@name $field $($name)?),
                    $crate::record!(@units $($units)?),
                    &mut group,
                )?;)*
                $(
                    let mut section = $crate::project::Group::of_class($section_class);
                    $($crate::project::Field::put(
                        $inner,
                        $crate::record!(@name $inner $($inner_name)?),
                        $crate::record!(@units $($inner_units)?),
                        &mut section,
                    ).map_err(|e| e.inside($section))?;)*
                    group.members.insert($section.to_owned(), section.into());
                )*
                $($finish(self, &mut group)?;)?
                Ok(group.into())
            }

            fn read(
                member: &$crate::project::Member,
            ) -> Result<Self, $crate::project::ProjectError> {
                let group = member.as_group()?;
                Ok($of {
                    $($field: $crate::project::Field::take(
                        $crate::record!(@name $field $($name)?),
                        group,
                    )?,)*
                    $($($inner: $crate::project::Field::take(
                        $crate::record!(@name $inner $($inner_name)?),
                        group.section($section)?,
                    ).map_err(|e| e.inside($section))?,)*)*
                })
            }
        }

        impl $crate::project::Record for $of {}
    };

    (enum $of:ident: $class:literal {
        $($word:literal = $variant:ident $({
            $($field:ident $(as $name:literal)? $(in $units:literal)?),* $(,)?
        })? $(($($part:ident),*))?),* $(,)?
    }) => {
        impl $crate::project::Stored for $of {
            fn store(&self) -> Result<$crate::project::Member, $crate::project::ProjectError> {
                let mut group = $crate::project::Group::of_class($class);
                let kind = match self {
                    $($of::$variant $({ $($field),* })? $(($($part),*))? => {
                        $($($crate::project::Field::put(
                            $field,
                            $crate::record!(@name $field $($name)?),
                            $crate::record!(@units $($units)?),
                            &mut group,
                        )?;)*)?
                        $($($crate::project::Field::put(
                            $part,
                            stringify!($part),
                            None,
                            &mut group,
                        )?;)*)?
                        $word
                    })*
                };
                $crate::project::Field::put(&kind.to_owned(), "kind", None, &mut group)?;
                Ok(group.into())
            }

            fn read(
                member: &$crate::project::Member,
            ) -> Result<Self, $crate::project::ProjectError> {
                let group = member.as_group()?;
                let kind: String = $crate::project::Field::take("kind", group)?;
                match kind.as_str() {
                    $($word => Ok($of::$variant $({
                        $($field: $crate::project::Field::take(
                            $crate::record!(@name $field $($name)?),
                            group,
                        )?,)*
                    })? $((
                        $($crate::project::Field::take(stringify!($part), group)?,)*
                    ))?),)*
                    _ => Err($crate::project::ProjectError::not_of(&kind, &[$($word),*])
                        .inside("kind")),
                }
            }
        }

        impl $crate::project::Record for $of {}
    };

    (enum $of:ident { $($variant:ident = $word:literal),* $(,)? }) => {
        impl $crate::project::Stored for $of {
            fn store(&self) -> Result<$crate::project::Member, $crate::project::ProjectError> {
                let word = match self {
                    $($of::$variant => $word,)*
                };
                $crate::project::Stored::store(&word.to_owned())
            }

            fn read(
                member: &$crate::project::Member,
            ) -> Result<Self, $crate::project::ProjectError> {
                let word: String = $crate::project::Stored::read(member)?;
                match word.as_str() {
                    $($word => Ok($of::$variant),)*
                    _ => Err($crate::project::ProjectError::not_of(&word, &[$($word),*])),
                }
            }
        }
    };

    (@name $field:ident) => { stringify!($field) };
    (@name $field:ident $name:literal) => { $name };
    (@units) => { None };
    (@units $units:literal) => { Some($units) };
}

impl ProjectError {
    /// The same of something in the member `name`.
    pub fn inside(self, name: &str) -> ProjectError {
        match self {
            ProjectError::At { place, problem } => ProjectError::At {
                place: format!("/{name}{place}"),
                problem,
            },
            other => other,
        }
    }

    /// `word` is none of the `words` it could be.
    pub fn not_of(word: &str, words: &[&str]) -> ProjectError {
        let words: Vec<String> = words.iter().map(|word| format!("{word:?}")).collect();
        ProjectError::at("", format!("is {word:?}, not one of {}", words.join(", ")))
    }
}

impl Group {
    /// An empty group of the NeXus class `class`.
    pub fn of_class(class: &str) -> Group {
        let class = Attribute::Text(class.to_owned());
        Group {
            attributes: Attributes::from([("NX_class".to_owned(), class)]),
            members: BTreeMap::new(),
        }
    }

    /// Its member `name`, a group.
    pub fn section(&self, name: &str) -> Result<&Group, ProjectError> {
        let member = self.members.get(name).ok_or_else(|| not_there(name))?;
        member.as_group().map_err(|e| e.inside(name))
    }
}

impl Member {
    pub fn as_group(&self) -> Result<&Group, ProjectError> {
        match self {
            Member::Group(group) => Ok(group),
            _ => Err(self.is_not("a group")),
        }
    }

    pub(super) fn is_not(&self, wanted: &str) -> ProjectError {
        let is = match self {
            Member::Group(_) => "a group",
            Member::Link(_) => "a link",
            Member::Data(data) => match data.value {
                Value::Flag(_) => "true or false",
                Value::Whole(_) => "a whole number",
                Value::Real(_) => "a real number",
                Value::Text(_) => "a text",
                Value::Wholes(_) => "a list of whole numbers",
                Value::Reals(_) => "a list of real numbers",
                Value::Grid(_) => "a table",
                Value::Texts(_) => "a list of texts",
                Value::Bytes(_) => "bytes",
            },
        };
        ProjectError::at("", format!("is {is}, not {wanted}"))
    }
}

/// Puts `value` into `root` as its member `name`.
pub fn put<T: Stored>(root: &mut Group, name: &str, value: &T) -> Result<(), ProjectError> {
    let member = placed(name, value)?;
    // Never a file that does not open again.
    read_whole::<T>(name, &member)?;
    match root.members.insert(name.to_owned(), member) {
        None => Ok(()),
        Some(_) => Err(ProjectError::at("", "is there twice").inside(name)),
    }
}

/// Takes the member `name` out of `root`. It is refused if it is anything
/// other than what [`put`] writes for the value.
pub fn take<T: Stored>(root: &mut Group, name: &str) -> Result<T, ProjectError> {
    let member = root.members.remove(name).ok_or_else(|| not_there(name))?;
    read_whole(name, &member)
}

fn read_whole<T: Stored>(name: &str, member: &Member) -> Done<T> {
    let value = T::read(member).map_err(|e| e.inside(name))?;
    same(member, &placed(name, &value)?).map_err(|e| e.inside(name))?;
    Ok(value)
}

/// The member of `value`, its links those of the member `name` of the root.
fn placed<T: Stored>(name: &str, value: &T) -> Done<Member> {
    fn place(member: &mut Member, name: &str) {
        match member {
            Member::Group(group) => group.members.values_mut().for_each(|m| place(m, name)),
            Member::Link(to) if !to.starts_with('/') => *to = format!("/{name}/{to}"),
            Member::Link(_) | Member::Data(_) => {}
        }
    }
    let mut member = value.store().map_err(|e| e.inside(name))?;
    place(&mut member, name);
    Ok(member)
}

/// That `found` is what this program writes, `written`, to the last bit.
fn same(found: &Member, written: &Member) -> Done<()> {
    let other = || ProjectError::at("", "is not as this program writes it");
    match (found, written) {
        (Member::Group(found), Member::Group(written)) => {
            same_attributes(&found.attributes, &written.attributes)?;
            for (name, member) in &found.members {
                match written.members.get(name) {
                    Some(written) => same(member, written).map_err(|e| e.inside(name))?,
                    None => {
                        let unknown = ProjectError::at("", "is not known to this program");
                        return Err(unknown.inside(name));
                    }
                }
            }
            let gone = |name: &&String| !found.members.contains_key(*name);
            match written.members.keys().find(gone) {
                Some(name) => Err(not_there(name)),
                None => Ok(()),
            }
        }
        (Member::Data(found), Member::Data(written)) => {
            same_attributes(&found.attributes, &written.attributes)?;
            let bits = |found: &[f64], written: &[f64]| {
                (found.iter().map(|x| x.to_bits())).eq(written.iter().map(|x| x.to_bits()))
            };
            let same = match (&found.value, &written.value) {
                (Value::Real(found), Value::Real(written)) => bits(&[*found], &[*written]),
                (Value::Reals(found), Value::Reals(written)) => bits(found, written),
                (Value::Grid(found), Value::Grid(written)) => {
                    (found.rows(), found.columns()) == (written.rows(), written.columns())
                        && bits(found.values(), written.values())
                }
                (found, written) => found == written,
            };
            if same { Ok(()) } else { Err(other()) }
        }
        (Member::Link(found), Member::Link(written)) if found == written => Ok(()),
        (Member::Link(found), Member::Link(written)) => Err(ProjectError::at(
            "",
            format!("leads to {found:?}, not to {written:?}"),
        )),
        _ => Err(other()),
    }
}

fn same_attributes(found: &Attributes, written: &Attributes) -> Done<()> {
    let at = |name: &str, problem: String| Err(ProjectError::at(format!("@{name}"), problem));
    for (name, attribute) in found {
        match written.get(name) {
            Some(written) if written == attribute => {}
            Some(written) => return at(name, format!("is {attribute:?}, not {written:?}")),
            None => return at(name, "is not known to this program".to_owned()),
        }
    }
    match written.keys().find(|name| !found.contains_key(*name)) {
        Some(name) => at(name, "is not there".to_owned()),
        None => Ok(()),
    }
}

/// The form of types one [`Value`] holds as it is.
macro_rules! value {
    ($($of:ty = $value:ident, $wanted:literal;)*) => {$(
        impl Stored for $of {
            fn store(&self) -> Done<Member> {
                Ok(Value::$value(self.clone()).into())
            }

            fn read(member: &Member) -> Done<$of> {
                match member {
                    Member::Data(Data { value: Value::$value(value), .. }) => Ok(value.clone()),
                    _ => Err(member.is_not($wanted)),
                }
            }
        }
    )*};
}

value! {
    bool = Flag, "true or false";
    i64 = Whole, "a whole number";
    f64 = Real, "a real number";
    String = Text, "a text";
    Vec<i64> = Wholes, "a list of whole numbers";
    Vec<f64> = Reals, "a list of real numbers";
    Vec<String> = Texts, "a list of texts";
    Vec<u8> = Bytes, "bytes";
}

/// `value` as a whole number of another width, if it holds it.
fn whole<A: TryInto<B> + Copy + std::fmt::Display, B>(value: A) -> Done<B> {
    value.try_into().map_err(|_| {
        ProjectError::at(
            "",
            format!("is {value}, out of the range of what it stands for"),
        )
    })
}

macro_rules! whole {
    ($($of:ty),*) => {$(
        impl Stored for $of {
            fn store(&self) -> Done<Member> {
                whole::<_, i64>(*self)?.store()
            }

            fn read(member: &Member) -> Done<$of> {
                whole(i64::read(member)?)
            }
        }

        impl Stored for Vec<$of> {
            fn store(&self) -> Done<Member> {
                self.iter().map(|&n| whole(n)).collect::<Done<Vec<i64>>>()?.store()
            }

            fn read(member: &Member) -> Done<Vec<$of>> {
                Vec::<i64>::read(member)?.into_iter().map(whole).collect()
            }
        }
    )*};
}

whole!(i32, usize, u16, u32);

/// The names of the members of a list, in its order.
pub(super) fn numbered(prefix: &'static str) -> impl Iterator<Item = String> {
    (1..).map(move |n| format!("{prefix}{n:05}"))
}

/// As its digits: a number of the file has a sign.
impl Stored for u64 {
    fn store(&self) -> Done<Member> {
        self.to_string().store()
    }

    fn read(member: &Member) -> Done<u64> {
        let digits = String::read(member)?;
        let number = digits.parse();
        number.map_err(|_| ProjectError::at("", format!("is {digits:?}, not a whole number")))
    }
}

/// `values` as the numbered members of a group.
fn list<T: Record>(values: &[T]) -> Done<Member> {
    let mut group = Group::of_class("NXcollection");
    for (name, value) in numbered("").zip(values) {
        value.put(&name, None, &mut group)?;
    }
    Ok(group.into())
}

/// The first `count` of the list `member` is.
fn listed<T: Record>(member: &Member, count: impl FnOnce(&Group) -> usize) -> Done<Vec<T>> {
    let group = member.as_group()?;
    let names = numbered("").take(count(group));
    names.map(|name| T::take(&name, group)).collect()
}

impl<T: Record> Stored for Vec<T> {
    fn store(&self) -> Done<Member> {
        list(self)
    }

    fn read(member: &Member) -> Done<Vec<T>> {
        listed(member, |group| group.members.len())
    }
}

impl<T: Record, const N: usize> Stored for [T; N] {
    fn store(&self) -> Done<Member> {
        list(self)
    }

    fn read(member: &Member) -> Done<[T; N]> {
        let values = listed(member, |_| N)?;
        Ok((values.try_into()).unwrap_or_else(|_| unreachable!("there are {N}")))
    }
}

/// As a list of two numbers.
impl Stored for (f64, f64) {
    fn store(&self) -> Done<Member> {
        vec![self.0, self.1].store()
    }

    fn read(member: &Member) -> Done<(f64, f64)> {
        let numbers = Vec::<f64>::read(member)?;
        let [first, last] = <[f64; 2]>::try_from(numbers).map_err(|numbers| {
            ProjectError::at("", format!("has {} numbers, not two", numbers.len()))
        })?;
        Ok((first, last))
    }
}

/// As one list, pair after pair.
impl Stored for Vec<(usize, usize)> {
    fn store(&self) -> Done<Member> {
        let numbers = self.iter().flat_map(|&(first, last)| [first, last]);
        numbers.collect::<Vec<usize>>().store()
    }

    fn read(member: &Member) -> Done<Vec<(usize, usize)>> {
        let numbers = Vec::<usize>::read(member)?;
        let (pairs, rest) = numbers.as_chunks::<2>();
        if !rest.is_empty() {
            let problem = format!("has {} numbers, which are not pairs", numbers.len());
            return Err(ProjectError::at("", problem));
        }
        Ok(pairs.iter().map(|&[first, last]| (first, last)).collect())
    }
}

/// NaN stands in the file for a value that is not known.
pub(super) fn known(value: &Option<f64>) -> Done<f64> {
    match value {
        Some(value) if value.is_nan() => {
            let problem = "has a NaN, which stands for a value that is not known";
            Err(ProjectError::at("", problem))
        }
        value => Ok(value.unwrap_or(f64::NAN)),
    }
}

pub(super) fn if_known(value: &f64) -> Option<f64> {
    (!value.is_nan()).then_some(*value)
}

impl Stored for Vec<Option<f64>> {
    fn store(&self) -> Done<Member> {
        self.iter().map(known).collect::<Done<Vec<f64>>>()?.store()
    }

    fn read(member: &Member) -> Done<Vec<Option<f64>>> {
        Ok(Vec::<f64>::read(member)?.iter().map(if_known).collect())
    }
}

/// Rows without a number take no room in a file, so nothing else tells a
/// damaged count of them.
const MOST_EMPTY_ROWS: usize = 1 << 20;

/// As the rows of a table, all of one length.
impl Stored for Vec<Vec<f64>> {
    fn store(&self) -> Done<Member> {
        let columns = self.first().map_or(0, Vec::len);
        if let Some(row) = self.iter().position(|row| row.len() != columns) {
            let problem = format!(
                "has {} numbers in row {} and {columns} in the first",
                self[row].len(),
                row + 1
            );
            return Err(ProjectError::at("", problem));
        }
        let table = Grid::new(self.len(), columns, self.concat());
        Ok(Value::Grid(table.expect("every row is as long as the first")).into())
    }

    fn read(member: &Member) -> Done<Vec<Vec<f64>>> {
        let Member::Data(Data {
            value: Value::Grid(table),
            ..
        }) = member
        else {
            return Err(member.is_not("a table"));
        };
        let (rows, columns) = (table.rows(), table.columns());
        if columns == 0 && rows > MOST_EMPTY_ROWS {
            let problem = format!("says it has {rows} rows, without a number");
            return Err(ProjectError::at("", problem));
        }
        let row = |i| table.values()[i * columns..][..columns].to_vec();
        Ok((0..rows).map(row).collect())
    }
}

/// The value, or a text that says why there is none.
impl<T: Record> Stored for Result<T, String> {
    fn store(&self) -> Done<Member> {
        match self {
            Ok(value) => value.store(),
            Err(why) => why.store(),
        }
    }

    fn read(member: &Member) -> Done<Result<T, String>> {
        match member {
            Member::Group(_) => T::read(member).map(Ok),
            Member::Data(Data {
                value: Value::Text(why),
                ..
            }) => Ok(Err(why.clone())),
            _ => Err(member.is_not("a group, or a text that says why there is none")),
        }
    }
}

impl Stored for PathBuf {
    fn store(&self) -> Done<Member> {
        match self.to_str() {
            Some(text) => text.to_owned().store(),
            None => match bytes_of(self) {
                Some(bytes) => Ok(Value::Bytes(bytes).into()),
                None => Err(ProjectError::at("", "is not a file name in Unicode")),
            },
        }
    }

    fn read(member: &Member) -> Done<PathBuf> {
        match member {
            Member::Data(Data {
                value: Value::Bytes(bytes),
                ..
            }) => path_of(bytes).ok_or_else(|| member.is_not("a file name")),
            _ => String::read(member).map(PathBuf::from),
        }
    }
}

// The bytes of a file name that is not Unicode, such as one in the Korean
// letters of an older system. On Windows, where a name is of 16-bit units,
// each byte that is not of a character is the unit 0xDC00 with it, as in
// Python, so that the name goes back to the same bytes.

#[cfg(unix)]
fn bytes_of(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    Some(path.as_os_str().as_bytes().to_vec())
}

#[cfg(unix)]
fn path_of(bytes: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    Some(std::ffi::OsStr::from_bytes(bytes).into())
}

#[cfg(windows)]
fn bytes_of(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::os::windows::ffi::OsStrExt;
    narrow(&path.as_os_str().encode_wide().collect::<Vec<u16>>())
}

#[cfg(windows)]
fn path_of(bytes: &[u8]) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    Some(std::ffi::OsString::from_wide(&wide(bytes)).into())
}

#[cfg(not(any(unix, windows)))]
fn bytes_of(_: &std::path::Path) -> Option<Vec<u8>> {
    None
}

#[cfg(not(any(unix, windows)))]
fn path_of(_: &[u8]) -> Option<PathBuf> {
    None
}

#[cfg(any(windows, test))]
fn wide(bytes: &[u8]) -> Vec<u16> {
    let mut wide = Vec::with_capacity(bytes.len());
    for piece in bytes.utf8_chunks() {
        wide.extend(piece.valid().encode_utf16());
        wide.extend(piece.invalid().iter().map(|&byte| 0xDC00 + u16::from(byte)));
    }
    wide
}

/// The bytes [`wide`] makes `units` of, if there are any.
#[cfg(any(windows, test))]
fn narrow(units: &[u16]) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(units.len());
    for unit in char::decode_utf16(units.iter().copied()) {
        match unit.map_err(|e| e.unpaired_surrogate()) {
            Ok(letter) => bytes.extend(letter.encode_utf8(&mut [0; 4]).as_bytes()),
            Err(unit) => bytes.push(u8::try_from(unit.checked_sub(0xDC00)?).ok()?),
        }
    }
    (wide(&bytes) == units).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_name_that_is_not_unicode_has_a_form_on_windows() {
        let names: [&[u8]; 6] = [
            b"\xc3\xb6.dat",
            b"\xb1\xb8\xb8\xae.dat",
            b"a\xff",
            b"\xed\xb0\x80",
            "\u{ad6c}\u{b9ac}\u{1f600}".as_bytes(),
            b"",
        ];
        for name in names {
            assert_eq!(narrow(&wide(name)).as_deref(), Some(name), "{name:x?}");
        }
        assert_eq!(wide(b"a\xffb"), [0x61, 0xdcff, 0x62]);
        // A half of a pair that stands for no byte, and two that are a letter.
        for units in [&[0xd800][..], &[0xdd00], &[0xdcc3, 0xdcb6]] {
            assert_eq!(narrow(units), None, "{units:x?}");
        }
    }
}
