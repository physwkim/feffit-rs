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

/// The attribute of a group that says which member of it other programs show.
pub(super) const DEFAULT: &str = "default";

/// A value that is one member of the tree.
#[diagnostic::on_unimplemented(
    note = "a field that is a `usize` is marked `place` or `number` in `record!`"
)]
pub trait Stored: Sized {
    /// The member that holds it.
    fn store(&self) -> Result<Member, ProjectError>;

    /// The value `member` holds. Whether `member` holds anything else is for
    /// [`take`] to say.
    fn read(member: &Member) -> Result<Self, ProjectError>;
}

/// A value whose member is a group of its fields, as
/// [`record!`](crate::record) makes it.
pub trait Record: Sized {
    /// The NeXus class of the group.
    const CLASS: &'static str;

    fn put_fields(&self, group: &mut Group) -> Result<(), ProjectError>;

    fn take_fields(group: &Group) -> Result<Self, ProjectError>;

    /// A list of them is numbered members, or a list of each field if
    /// [`record!`](crate::record) says that it is `in columns`.
    fn put_list(list: &[Self], group: &mut Group) -> Result<(), ProjectError> {
        for (name, one) in numbered("").zip(list) {
            one.put(&name, &[], group)?;
        }
        Ok(())
    }

    fn take_list(group: &Group) -> Result<Vec<Self>, ProjectError> {
        let names = numbered("").take(group.members.len());
        names.map(|name| Self::take(&name, group)).collect()
    }
}

impl<T: Record> Stored for T {
    fn store(&self) -> Done<Member> {
        let mut group = Group::of_class(T::CLASS);
        self.put_fields(&mut group)?;
        Ok(group.into())
    }

    fn read(member: &Member) -> Done<T> {
        T::take_fields(member.as_group()?)
    }
}

/// The name of an attribute and its text.
pub type Tag<'a> = (&'a str, &'a str);

/// A field of a record: a [`Stored`] value, or an `Option` of one, which the
/// attribute `unset` of its group names where it is `None`.
pub trait Field: Sized {
    /// Puts it into `group`, a value with the `attributes` given.
    fn put(&self, name: &str, attributes: &[Tag], group: &mut Group) -> Result<(), ProjectError>;

    fn take(name: &str, group: &Group) -> Result<Self, ProjectError>;
}

/// A place in a list, or places in it. The program counts it from 0 and a file
/// from 1, as the names of the members of a list are, so that it is the number
/// in the name of the member it stands for. It is shown as the file has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlaceInList<T>(pub T);

/// The two ends of a range, or none: a member each, `emin` and `emax` for the
/// name `e`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ends<T>(pub T);

/// A [`Record`], or a list of them, whose fields are among those of what has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flat<T>(pub T);

/// A whole number that is no [`PlaceInList`]: a count, or one that a user typed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Number<T>(pub T);

fn is_unset(name: &str, group: &Group) -> bool {
    matches!(group.attributes.get(UNSET), Some(Attribute::Texts(names)) if names.iter().any(|n| n == name))
}

fn not_there(name: &str) -> ProjectError {
    ProjectError::at("", "is not there").inside(name)
}

impl<T: Stored> Field for T {
    fn put(&self, name: &str, attributes: &[Tag], group: &mut Group) -> Done<()> {
        let mut member = self.store().map_err(|e| e.inside(name))?;
        if let Member::Data(data) = &mut member {
            let said = attributes.iter().map(|&(name, text)| {
                let text = Attribute::Text(text.to_owned());
                (name.to_owned(), text)
            });
            data.attributes.extend(said);
        }
        group.add(name, member)
    }

    fn take(name: &str, group: &Group) -> Done<T> {
        let member = group.members.get(name).ok_or_else(|| not_there(name))?;
        T::read(member).map_err(|e| e.inside(name))
    }
}

impl<T: Clone> Field for PlaceInList<Option<T>>
where
    PlaceInList<T>: Stored,
{
    fn put(&self, name: &str, attributes: &[Tag], group: &mut Group) -> Done<()> {
        self.0.clone().map(PlaceInList).put(name, attributes, group)
    }

    fn take(name: &str, group: &Group) -> Done<PlaceInList<Option<T>>> {
        let place: Option<PlaceInList<T>> = Field::take(name, group)?;
        Ok(PlaceInList(place.map(|PlaceInList(place)| place)))
    }
}

impl<T: Clone> Field for Number<Option<T>>
where
    Number<T>: Stored,
{
    fn put(&self, name: &str, attributes: &[Tag], group: &mut Group) -> Done<()> {
        self.0.clone().map(Number).put(name, attributes, group)
    }

    fn take(name: &str, group: &Group) -> Done<Number<Option<T>>> {
        let number: Option<Number<T>> = Field::take(name, group)?;
        Ok(Number(number.map(|Number(number)| number)))
    }
}

impl<T: Stored> Field for Option<T> {
    fn put(&self, name: &str, attributes: &[Tag], group: &mut Group) -> Done<()> {
        if let Some(value) = self {
            return value.put(name, attributes, group);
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

impl Ends<Option<(f64, f64)>> {
    fn both(name: &str) -> [String; 2] {
        ["min", "max"].map(|end| format!("{name}{end}"))
    }
}

impl Field for Ends<Option<(f64, f64)>> {
    fn put(&self, name: &str, attributes: &[Tag], group: &mut Group) -> Done<()> {
        let (min, max) = self.0.unzip();
        for (name, end) in Self::both(name).iter().zip([min, max]) {
            end.put(name, attributes, group)?;
        }
        Ok(())
    }

    fn take(name: &str, group: &Group) -> Done<Self> {
        let [min, max] = Self::both(name);
        let (min, max): (Option<f64>, _) = (Field::take(&min, group)?, Field::take(&max, group)?);
        Ok(Ends(min.zip(max)))
    }
}

impl Field for Ends<(f64, f64)> {
    fn put(&self, name: &str, attributes: &[Tag], group: &mut Group) -> Done<()> {
        Ends(Some(self.0)).put(name, attributes, group)
    }

    fn take(name: &str, group: &Group) -> Done<Self> {
        let [min, max] = Ends::both(name);
        Ok(Ends((Field::take(&min, group)?, Field::take(&max, group)?)))
    }
}

impl<T: Record> Field for Flat<T> {
    fn put(&self, _: &str, _: &[Tag], group: &mut Group) -> Done<()> {
        self.0.put_fields(group)
    }

    fn take(_: &str, group: &Group) -> Done<Self> {
        T::take_fields(group).map(Flat)
    }
}

impl<T: Record> Field for Flat<Vec<T>> {
    fn put(&self, _: &str, _: &[Tag], group: &mut Group) -> Done<()> {
        T::put_list(&self.0, group)
    }

    fn take(_: &str, group: &Group) -> Done<Self> {
        T::take_list(group).map(Flat)
    }
}

/// Makes a type a [`Record`](crate::project::Record), or an enum without fields
/// [`Stored`](crate::project::Stored) as a word.
///
/// A struct is a group of the NeXus class given, a field a member of it, by
/// its own name or another, with units if it has some and what else is to be
/// said of it, as in `pre1 in "eV" [relative_to = "e0"]`:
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
/// A field that is a `usize`, or a list of them, says which it is: `at: place`
/// is a [`PlaceInList`](crate::project::PlaceInList), counted from 1 in the
/// file, and `points: number` a [`Number`](crate::project::Number) as it is. It
/// does not compile without. A pair of numbers is a range and two members, `emin`
/// and `emax` for `range: ends as "e"`. A record marked `flat` has no group of
/// its own: its fields are among the others. Any other mark, as in
/// `code: Word`, is a tuple struct that has the field's value in the file.
///
/// A list of records is a group of numbered members. For a record of a few
/// numbers and texts, `struct Peak: "NXparameters" in columns` makes it one group
/// with a list for each field.
///
/// Sections after the fields put the fields they list in a group of their
/// own. `with` names a function that is given the value and its group after
/// them all, to refuse what does not fit together ([`Group::check_length`])
/// or to say what is a plot ([`Group::plot`]). An enum whose variants have
/// fields is a group as well, with the word of the variant in `kind`; a field
/// without a name of its own is given one, as in `"flat" = Flat(names)`.
///
/// Every field and variant has to be listed: a new one does not compile until
/// it is.
#[macro_export]
macro_rules! record {
    (struct $of:ident: $class:literal $(in $columns:ident)? {
        $($field:ident $(: $mark:ident)? $(as $name:literal)? $(in $units:literal)?
            $([$($tag:ident = $text:literal),+])?),* $(,)?
    } $($section:literal: $section_class:literal {
        $($inner:ident $(: $inner_mark:ident)? $(as $inner_name:literal)?
            $(in $inner_units:literal)? $([$($inner_tag:ident = $inner_text:literal),+])?),* $(,)?
    })* $(with $finish:path)?) => {
        impl $crate::project::Record for $of {
            const CLASS: &'static str = $class;

            fn put_fields(
                &self,
                group: &mut $crate::project::Group,
            ) -> Result<(), $crate::project::ProjectError> {
                let $of { $($field,)* $($($inner,)*)* } = self;
                $($crate::project::Field::put(
                    $crate::record!(@put [$($mark)?] $field),
                    $crate::record!(@name $field $($name)?),
                    $crate::record!(@tags [$($units)?] $($($tag = $text),+)?),
                    group,
                )?;)*
                $(
                    let mut section = $crate::project::Group::of_class($section_class);
                    $($crate::project::Field::put(
                        $crate::record!(@put [$($inner_mark)?] $inner),
                        $crate::record!(@name $inner $($inner_name)?),
                        $crate::record!(@tags [$($inner_units)?] $($($inner_tag = $inner_text),+)?),
                        &mut section,
                    ).map_err(|e| e.inside($section))?;)*
                    group.add($section, section.into())?;
                )*
                $($finish(self, group)?;)?
                Ok(())
            }

            fn take_fields(
                group: &$crate::project::Group,
            ) -> Result<Self, $crate::project::ProjectError> {
                Ok($of {
                    $($field: $crate::record!(@take [$($mark)?] $crate::project::Field::take(
                        $crate::record!(@name $field $($name)?),
                        group,
                    )?),)*
                    $($($inner: $crate::record!(@take [$($inner_mark)?] $crate::project::Field::take(
                        $crate::record!(@name $inner $($inner_name)?),
                        group.section($section)?,
                    ).map_err(|e| e.inside($section))?),)*)*
                })
            }

            $crate::record!(@list [$($columns)?] $(
                $field [$($mark)?] ($crate::record!(@name $field $($name)?))
                    ($crate::record!(@tags [$($units)?] $($($tag = $text),+)?));
            )*);
        }
    };

    (enum $of:ident: $class:literal {
        $($word:literal = $variant:ident $({
            $($field:ident $(: $mark:ident)? $(as $name:literal)? $(in $units:literal)?
            $([$($tag:ident = $text:literal),+])?),* $(,)?
        })? $(($($part:ident),*))?),* $(,)?
    }) => {
        impl $crate::project::Record for $of {
            const CLASS: &'static str = $class;

            fn put_fields(
                &self,
                group: &mut $crate::project::Group,
            ) -> Result<(), $crate::project::ProjectError> {
                let kind = match self {
                    $($of::$variant $({ $($field),* })? $(($($part),*))? => {
                        $($($crate::project::Field::put(
                            $crate::record!(@put [$($mark)?] $field),
                            $crate::record!(@name $field $($name)?),
                            $crate::record!(@tags [$($units)?] $($($tag = $text),+)?),
                            group,
                        )?;)*)?
                        $($($crate::project::Field::put(
                            $part,
                            stringify!($part),
                            &[],
                            group,
                        )?;)*)?
                        $word
                    })*
                };
                $crate::project::Field::put(&kind.to_owned(), "kind", &[], group)
            }

            fn take_fields(
                group: &$crate::project::Group,
            ) -> Result<Self, $crate::project::ProjectError> {
                let kind: String = $crate::project::Field::take("kind", group)?;
                match kind.as_str() {
                    $($word => Ok($of::$variant $({
                        $($field: $crate::record!(@take [$($mark)?] $crate::project::Field::take(
                            $crate::record!(@name $field $($name)?),
                            group,
                        )?),)*
                    })? $((
                        $($crate::project::Field::take(stringify!($part), group)?,)*
                    ))?),)*
                    _ => Err($crate::project::ProjectError::not_of(&kind, &[$($word),*])
                        .inside("kind")),
                }
            }
        }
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

    (@list [] $($one:tt)*) => {};
    (@list [columns] $($field:ident [$($mark:ident)?] ($name:expr) ($tags:expr);)*) => {
        fn put_list(
            list: &[Self],
            group: &mut $crate::project::Group,
        ) -> Result<(), $crate::project::ProjectError> {
            $(
                let column: &Vec<_> = &list.iter().map(|one| one.$field.clone()).collect();
                $crate::project::Field::put(
                    $crate::record!(@put [$($mark)?] column), $name, $tags, group,
                )?;
            )*
            Ok(())
        }

        fn take_list(
            group: &$crate::project::Group,
        ) -> Result<Vec<Self>, $crate::project::ProjectError> {
            $(
                let column: Vec<_> = $crate::record!(
                    @take [$($mark)?] $crate::project::Field::take($name, group)?
                );
                let mut $field = column.into_iter();
            )*
            let rows = group.rows()?;
            let one = |_| Some(Self { $($field: $field.next()?,)* });
            Ok((0..rows).map_while(one).collect())
        }
    };
    (@name $field:ident) => { stringify!($field) };
    (@name $field:ident $name:literal) => { $name };
    (@put [] $value:ident) => { $value };
    (@put [place] $value:ident) => { &$crate::project::PlaceInList($value.clone()) };
    (@put [flat] $value:ident) => { &$crate::project::Flat($value.clone()) };
    (@put [ends] $value:ident) => { &$crate::project::Ends($value.clone()) };
    (@put [number] $value:ident) => { &$crate::project::Number($value.clone()) };
    (@put [$mark:ident] $value:ident) => { &$mark($value.clone()) };
    (@take [] $taken:expr) => { $taken };
    (@take [place] $taken:expr) => {{ let $crate::project::PlaceInList(value) = $taken; value }};
    (@take [flat] $taken:expr) => {{ let $crate::project::Flat(value) = $taken; value }};
    (@take [ends] $taken:expr) => {{ let $crate::project::Ends(value) = $taken; value }};
    (@take [number] $taken:expr) => {{ let $crate::project::Number(value) = $taken; value }};
    (@take [$mark:ident] $taken:expr) => {{ let $mark(value) = $taken; value }};
    (@tags [] $($tag:ident = $text:literal),*) => { &[$((stringify!($tag), $text)),*] };
    (@tags [$units:literal] $($tag:ident = $text:literal),*) => {
        &[("units", $units) $(, (stringify!($tag), $text))*]
    };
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

    /// Puts `member` into it as `name`. Of a plot, or a group with one in it,
    /// the first there is its `default`, what other programs show of it.
    pub fn add(&mut self, name: &str, member: Member) -> Result<(), ProjectError> {
        let has_plot = matches!(&member, Member::Group(group)
            if ["signal", DEFAULT].iter().any(|says| group.attributes.contains_key(*says)));
        if self.members.insert(name.to_owned(), member).is_some() {
            return Err(ProjectError::at("", "is there twice").inside(name));
        }
        if has_plot {
            self.show_first(name);
        }
        Ok(())
    }

    /// Makes its member `name` its `default` unless it has one.
    pub(super) fn show_first(&mut self, name: &str) {
        let shown = self.attributes.entry(DEFAULT.to_owned());
        shown.or_insert_with(|| Attribute::Text(name.to_owned()));
    }

    /// The member that is its `default`, if it is there.
    pub(super) fn shown(&self) -> Option<&str> {
        match self.attributes.get(DEFAULT) {
            Some(Attribute::Text(name)) if self.members.contains_key(name) => Some(name),
            _ => None,
        }
    }

    fn remove(&mut self, name: &str) -> Option<Member> {
        if self.shown() == Some(name) {
            self.attributes.remove(DEFAULT);
        }
        self.members.remove(name)
    }

    /// Its member `name`, a group.
    pub fn section(&self, name: &str) -> Result<&Group, ProjectError> {
        let member = self.members.get(name).ok_or_else(|| not_there(name))?;
        member.as_group().map_err(|e| e.inside(name))
    }

    /// Takes the field `name` out of it, which [`Field::put`] put there after
    /// all others. It is refused if it is anything other than what was put.
    pub fn take_field<T: Field>(&mut self, name: &str) -> Result<T, ProjectError> {
        let value = T::take(name, self)?;
        let mut found = Group::default();
        if let Some(member) = self.remove(name) {
            found.add(name, member)?;
        }
        if let Some(Attribute::Texts(names)) = self.attributes.get_mut(UNSET)
            && names.last().is_some_and(|last| last == name)
        {
            let of_it = Attribute::Texts(names.split_off(names.len() - 1));
            found.attributes.insert(UNSET.to_owned(), of_it);
            if names.is_empty() {
                self.attributes.remove(UNSET);
            }
        }
        let mut written = Group::default();
        value.put(name, &[], &mut written)?;
        same(&found.into(), &written.into())?;
        Ok(value)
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
    let member = value.store().map_err(|e| e.inside(name))?;
    // Never a file that does not open again.
    read_whole::<T>(name, &member)?;
    root.add(name, member)
}

/// Takes the member `name` out of `root`, and the `default` that names it. It
/// is refused if it is anything other than what [`put`] writes for the value,
/// but for which of its members are the `default` ones.
pub fn take<T: Stored>(root: &mut Group, name: &str) -> Result<T, ProjectError> {
    let member = root.remove(name).ok_or_else(|| not_there(name))?;
    read_whole(name, &member)
}

fn read_whole<T: Stored>(name: &str, member: &Member) -> Done<T> {
    let value = T::read(member).map_err(|e| e.inside(name))?;
    let again = value.store().and_then(|again| same(member, &again));
    again.map_err(|e| e.inside(name))?;
    Ok(value)
}

/// That `found` is what this program writes, `written`, to the last bit.
fn same(found: &Member, written: &Member) -> Done<()> {
    let other = || ProjectError::at("", "is not as this program writes it");
    match (found, written) {
        (Member::Group(found), Member::Group(written)) => {
            let another = found.shown().is_some() && written.attributes.contains_key(DEFAULT);
            same_attributes(&found.attributes, &written.attributes, |name| {
                another && name == DEFAULT
            })?;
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
            same_attributes(&found.attributes, &written.attributes, |_| false)?;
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
            format!("leads to {found}, not to {written}"),
        )),
        _ => Err(other()),
    }
}

fn same_attributes(
    found: &Attributes,
    written: &Attributes,
    may_differ: impl Fn(&str) -> bool,
) -> Done<()> {
    let at = |name: &str, problem: String| Err(ProjectError::at(format!("@{name}"), problem));
    for (name, attribute) in found {
        match written.get(name) {
            Some(written) if written == attribute || may_differ(name) => {}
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

whole!(i32, u16, u32);

macro_rules! number {
    ($($of:ty),*) => {$(
        impl Stored for Number<$of> {
            fn store(&self) -> Done<Member> {
                whole::<_, i64>(self.0)?.store()
            }

            fn read(member: &Member) -> Done<Number<$of>> {
                whole(i64::read(member)?).map(Number)
            }
        }

        impl Stored for Number<Vec<$of>> {
            fn store(&self) -> Done<Member> {
                self.0.iter().map(|&n| whole(n)).collect::<Done<Vec<i64>>>()?.store()
            }

            fn read(member: &Member) -> Done<Number<Vec<$of>>> {
                let numbers: Done<_> = Vec::<i64>::read(member)?.into_iter().map(whole).collect();
                numbers.map(Number)
            }
        }
    )*};
}

number!(usize, u64);

impl PlaceInList<usize> {
    /// The name of the member of a list at this place.
    pub fn member(self) -> String {
        format!("{self:05}")
    }

    fn counted(self) -> u128 {
        self.0 as u128 + 1
    }

    fn from_counted(counted: i64) -> Done<usize> {
        if counted < 1 {
            let problem = format!("is {counted}, and a place in a list is counted from 1");
            return Err(ProjectError::at("", problem));
        }
        whole(counted - 1)
    }
}

impl std::fmt::Display for PlaceInList<usize> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.counted().fmt(f)
    }
}

impl Stored for PlaceInList<usize> {
    fn store(&self) -> Done<Member> {
        whole::<_, i64>(self.counted())?.store()
    }

    fn read(member: &Member) -> Done<PlaceInList<usize>> {
        PlaceInList::from_counted(i64::read(member)?).map(PlaceInList)
    }
}

impl Stored for PlaceInList<Vec<usize>> {
    fn store(&self) -> Done<Member> {
        let counted = self.0.iter().map(|&at| whole(PlaceInList(at).counted()));
        counted.collect::<Done<Vec<i64>>>()?.store()
    }

    fn read(member: &Member) -> Done<PlaceInList<Vec<usize>>> {
        let counted = Vec::<i64>::read(member)?.into_iter();
        let places: Done<_> = counted.map(PlaceInList::from_counted).collect();
        places.map(PlaceInList)
    }
}

/// The names of the members of a list, in its order.
pub(super) fn numbered(prefix: &'static str) -> impl Iterator<Item = String> {
    (0..).map(move |at| format!("{prefix}{}", PlaceInList(at).member()))
}

impl<T: Record> Stored for Vec<T> {
    fn store(&self) -> Done<Member> {
        let mut group = Group::of_class("NXcollection");
        T::put_list(self, &mut group)?;
        Ok(group.into())
    }

    fn read(member: &Member) -> Done<Vec<T>> {
        T::take_list(member.as_group()?)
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
