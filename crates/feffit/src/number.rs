//! The numbers a caller chooses: which of them a function can compute with,
//! and what it says of one it cannot.

use std::fmt;

/// A parameter whose value a function cannot compute a finite result from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadNumber {
    /// The parameter, as the function or its settings struct names it.
    pub name: &'static str,
    /// What the function needs it to be.
    pub needs: &'static str,
}

impl fmt::Display for BadNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} must be {}", self.name, self.needs)
    }
}

impl std::error::Error for BadNumber {}

pub(crate) fn require(ok: bool, name: &'static str, needs: &'static str) -> Result<(), BadNumber> {
    if ok {
        Ok(())
    } else {
        Err(BadNumber { name, needs })
    }
}

/// The step of a grid.
pub(crate) fn step(name: &'static str, v: f64) -> Result<(), BadNumber> {
    require(
        (1e-12..=1e12).contains(&v),
        name,
        "a number between 1e-12 and 1e12",
    )
}

/// A number whose squares, and their sums over a spectrum, stay finite.
pub(crate) fn size(name: &'static str, v: f64) -> Result<(), BadNumber> {
    require(
        (-1e12..=1e12).contains(&v),
        name,
        "a number between -1e12 and 1e12",
    )
}
