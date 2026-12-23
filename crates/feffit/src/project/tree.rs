//! What a project file holds, as a tree in memory.

use std::collections::BTreeMap;
use std::fmt;

/// Named attributes. They hold the program's own words only: what a user
/// types belongs in a [`Data`], whose stored form has a checksum.
pub type Attributes = BTreeMap<String, Attribute>;

/// A group of the file, its members by name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Group {
    pub attributes: Attributes,
    pub members: BTreeMap<String, Member>,
}

/// A member of a [`Group`].
#[derive(Debug, Clone, PartialEq)]
pub enum Member {
    Group(Group),
    Data(Data),
    Link(Link),
}

/// The way from a group to another member of its tree. It leads to the same
/// member wherever the tree is put, so that whoever puts it somewhere has
/// nothing to do for the links in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    /// How many groups outwards.
    outwards: usize,
    /// The names from there on.
    names: Vec<String>,
}

/// The names of the groups on the way to `place`, and its own. HDF5 allows
/// more than one slash between them, and a `.` that stands for no step.
fn split(place: &str) -> (Vec<&str>, Option<&str>) {
    let names = place.split('/').filter(|name| !matches!(*name, "" | "."));
    let mut names: Vec<&str> = names.collect();
    let own = names.pop();
    (names, own)
}

impl Link {
    /// The link at `place` that leads to `target`, both paths from one group,
    /// such as `"chi_k/k"`.
    pub fn new(place: &str, target: &str) -> Link {
        let (home, _) = split(place);
        let (around, name) = split(target);
        let common = (home.iter().zip(&around))
            .take_while(|(home, around)| home == around)
            .count();
        let names = around[common..].iter().copied().chain(name);
        Link {
            outwards: home.len() - common,
            names: names.map(str::to_owned).collect(),
        }
    }

    /// The path the link at `place` leads to, from the group `place` is a path
    /// from. `None` where it leads out of that group.
    pub fn target(&self, place: &str) -> Option<String> {
        let (home, _) = split(place);
        let around = &home[..home.len().checked_sub(self.outwards)?];
        let names = self.names.iter().map(String::as_str);
        let path: Vec<&str> = around.iter().copied().chain(names).collect();
        Some(format!("/{}", path.join("/")))
    }
}

/// As a path, `..` for each group outwards.
impl fmt::Display for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", "../".repeat(self.outwards), self.names.join("/"))
    }
}

impl Group {
    /// The member at `place`, a path such as `"chi_k/k"`, by way of groups
    /// alone.
    pub fn member(&self, place: &str) -> Option<&Member> {
        let (groups, name) = split(place);
        let mut within = self;
        for group in groups {
            within = match within.members.get(group)? {
                Member::Group(group) => group,
                Member::Data(_) | Member::Link(_) => return None,
            };
        }
        within.members.get(name?)
    }
}

/// A value of the file.
#[derive(Debug, Clone, PartialEq)]
pub struct Data {
    pub value: Value,
    pub attributes: Attributes,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Flag(bool),
    Whole(i64),
    Real(f64),
    Text(String),
    Wholes(Vec<i64>),
    Reals(Vec<f64>),
    Grid(Grid),
    Texts(Vec<String>),
    Bytes(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Attribute {
    Whole(i64),
    Text(String),
    Texts(Vec<String>),
}

/// Numbers in rows of one length.
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    rows: usize,
    columns: usize,
    values: Vec<f64>,
}

impl Grid {
    /// `None` unless `values`, row after row, are as many as `rows` rows of
    /// `columns` numbers.
    pub fn new(rows: usize, columns: usize, values: Vec<f64>) -> Option<Grid> {
        (rows.checked_mul(columns)? == values.len()).then_some(Grid {
            rows,
            columns,
            values,
        })
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    /// The numbers, row after row.
    pub fn values(&self) -> &[f64] {
        &self.values
    }
}

impl From<Value> for Data {
    fn from(value: Value) -> Data {
        Data {
            value,
            attributes: Attributes::new(),
        }
    }
}

impl From<Group> for Member {
    fn from(group: Group) -> Member {
        Member::Group(group)
    }
}

impl From<Data> for Member {
    fn from(data: Data) -> Member {
        Member::Data(data)
    }
}

impl From<Value> for Member {
    fn from(value: Value) -> Member {
        Member::Data(value.into())
    }
}
