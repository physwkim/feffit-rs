//! The numbers a caller chooses: which of them a function can compute with,
//! and what it says of one it cannot.

use std::fmt;
use std::ops::Range;

/// A parameter whose value a function cannot compute a finite result from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BadNumber {
    /// The parameter, as the function or its settings struct names it.
    pub name: &'static str,
    /// Which number of it, where it is an array and one of them is wrong.
    pub at: Option<Place>,
    /// What the function needs it to be.
    pub needs: &'static str,
}

/// Where in an array a number is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place {
    Index(usize),
    /// At the point of a curve whose `x` is `value`.
    X {
        x: &'static str,
        value: f64,
    },
}

impl fmt::Display for BadNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)?;
        match self.at {
            None => {}
            Some(Place::Index(i)) => write!(f, "[{i}]")?,
            Some(Place::X { x, value }) => write!(f, " at {x} {value}")?,
        }
        write!(f, " must be {}", self.needs)
    }
}

impl std::error::Error for BadNumber {}

pub(crate) fn require(ok: bool, name: &'static str, needs: &'static str) -> Result<(), BadNumber> {
    if ok {
        Ok(())
    } else {
        Err(BadNumber {
            name,
            at: None,
            needs,
        })
    }
}

/// The numbers of the array `v` at `rows`, all finite, told by index.
pub(crate) fn finite(
    name: &'static str,
    v: &[f64],
    rows: Range<usize>,
    needs: &'static str,
) -> Result<(), BadNumber> {
    match rows.clone().find(|&i| !v[i].is_finite()) {
        None => Ok(()),
        Some(i) => Err(BadNumber {
            name,
            at: Some(Place::Index(i)),
            needs,
        }),
    }
}

/// The y of a curve at `rows`, all finite, told by the x of the point.
pub(crate) fn finite_at(
    (x_name, x): (&'static str, &[f64]),
    (name, y): (&'static str, &[f64]),
    rows: Range<usize>,
    needs: &'static str,
) -> Result<(), BadNumber> {
    finite(name, y, rows, needs).map_err(|e| BadNumber {
        at: e.at.map(|at| match at {
            Place::Index(i) => Place::X {
                x: x_name,
                value: x[i],
            },
            x => x,
        }),
        ..e
    })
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

/// A number spectra are divided by.
pub(crate) fn divisor(name: &'static str, v: f64) -> Result<(), BadNumber> {
    require(
        (1e-12..=1e12).contains(&v.abs()),
        name,
        "a number between 1e-12 and 1e12 in size",
    )
}

/// An end of a range on the data, or a level looked for in it: one past the
/// data takes them to their end.
pub(crate) fn end(name: &'static str, v: f64) -> Result<(), BadNumber> {
    require(!v.is_nan(), name, "a number")
}

/// How far an output grid runs from 0; one past its end takes all of it.
pub(crate) fn extent(name: &'static str, v: f64) -> Result<(), BadNumber> {
    require(v >= 0.0, name, "a number of 0 or more")
}

/// The power of k or R that weights a transform.
pub(crate) fn weight(name: &'static str, w: i32) -> Result<(), BadNumber> {
    require(
        (0..=10).contains(&w),
        name,
        "a whole number between 0 and 10",
    )
}
