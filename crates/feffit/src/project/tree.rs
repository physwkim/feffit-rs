//! What a project file holds, as a tree in memory.

use std::collections::BTreeMap;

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
    /// The path, from the root, of another member. Nothing has to be there:
    /// a result can name a scan that was removed.
    Link(String),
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
