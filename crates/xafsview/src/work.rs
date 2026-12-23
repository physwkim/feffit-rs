//! What the user made with the parts of the program, in the words of the screen.

use std::fmt;

use crate::session::Groups;

/// A part of the program that may hold work of the user's.
pub trait Work {
    /// The results it holds, and what was loaded or typed into it. A setting is
    /// none, nor is what it starts with.
    fn work(&self, groups: &Groups) -> Vec<Made>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Made {
    One(&'static str),
    /// So many of what the word names one of.
    Many(usize, &'static str),
    /// Made of so many groups, each on its own.
    OfGroups(&'static str, usize),
}

impl Made {
    pub fn is_none(&self) -> bool {
        matches!(self, Made::Many(0, _) | Made::OfGroups(_, 0))
    }
}

impl fmt::Display for Made {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = |n| if n == 1 { "" } else { "s" };
        match *self {
            Made::One(name) => f.write_str(name),
            Made::Many(n, name) => write!(f, "{n} {name}{}", s(n)),
            Made::OfGroups(name, n) => write!(f, "{name} of {n} group{}", s(n)),
        }
    }
}
