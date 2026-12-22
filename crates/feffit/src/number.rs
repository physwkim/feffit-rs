//! The numbers a caller chooses: which of them a function can compute with,
//! and what it says of one it cannot.

use std::fmt;
use std::ops::Range;

use num_complex::Complex64;

/// A parameter whose value a function cannot compute a finite result from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BadNumber {
    /// The parameter, as the function or its settings struct names it.
    pub name: &'static str,
    /// Which number of it, where it is an array and one of them is wrong.
    pub at: Option<Place>,
    /// What the function needs it to be.
    pub needs: &'static str,
    /// The number itself, where it is one but too far from 0.
    pub found: Option<f64>,
}

/// Where in an array a number is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place {
    Index(usize),
    /// At a point of one of several curves on the same grid.
    Row {
        row: usize,
        point: usize,
    },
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
            Some(Place::Row { row, point }) => write!(f, "[{row}][{point}]")?,
            Some(Place::X { x, value }) => write!(f, " at {x} {value}")?,
        }
        if let Some(v) = self.found {
            write!(f, ", {v:e},")?;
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
            found: None,
        })
    }
}

/// What the numbers of an array must be: finite, as `what` says, and no
/// further from 0 than `most`.
pub(crate) struct Needs {
    what: &'static str,
    most: f64,
}

impl From<&'static str> for Needs {
    fn from(what: &'static str) -> Self {
        Needs {
            what,
            most: f64::MAX,
        }
    }
}

/// The needs of a tool that sums the squares of an array, which overflow long
/// before its numbers do.
pub(crate) fn squared(what: &'static str) -> Needs {
    Needs { what, most: 1e140 }
}

pub(crate) trait Finite {
    /// The number of it that is not finite, or further from 0 than `most`.
    fn past(&self, most: f64) -> Option<f64>;
}

impl Finite for f64 {
    fn past(&self, most: f64) -> Option<f64> {
        (self.is_nan() || self.abs() > most).then_some(*self)
    }
}

impl Finite for Complex64 {
    fn past(&self, most: f64) -> Option<f64> {
        self.re.past(most).or(self.im.past(most))
    }
}

/// The numbers of the array `v` at `rows`, all as `needs` says, told by index.
pub(crate) fn finite<T: Finite>(
    name: &'static str,
    v: &[T],
    rows: Range<usize>,
    needs: impl Into<Needs>,
) -> Result<(), BadNumber> {
    let Needs { what, most } = needs.into();
    match rows.clone().find_map(|i| Some((i, v[i].past(most)?))) {
        None => Ok(()),
        Some((i, v)) => Err(BadNumber {
            name,
            at: Some(Place::Index(i)),
            needs: if v.is_finite() {
                "between -1e140 and 1e140: look for a wrong unit or a wrong column"
            } else {
                what
            },
            found: v.is_finite().then_some(v),
        }),
    }
}

/// The y of a curve at `rows`, all as `needs` says, told by the x of the
/// point.
pub(crate) fn finite_at<T: Finite>(
    (x_name, x): (&'static str, &[f64]),
    (name, y): (&'static str, &[T]),
    rows: Range<usize>,
    needs: impl Into<Needs>,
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

/// An array each point of which the whole result depends on.
pub(crate) fn whole<T: Finite>(name: &'static str, v: &[T]) -> Result<(), BadNumber> {
    finite(name, v, 0..v.len(), "a finite number")
}

/// From the first number of `v` to its last, whatever is missing between.
pub(crate) fn measured(v: &[f64]) -> Range<usize> {
    let first = v.iter().position(|x| x.is_finite()).unwrap_or(v.len());
    let last = v.iter().rposition(|x| x.is_finite());
    first..last.map_or(first, |i| i + 1)
}

/// A `y` for each point of `x`.
pub(crate) fn paired<T>(x: &[f64], (y_name, y): (&'static str, &[T])) -> Result<(), BadNumber> {
    require(
        x.len() == y.len(),
        y_name,
        "as long as the array it goes with",
    )
}

/// A curve each point of which the whole result depends on: as many `y` as
/// `x`, and all of them numbers.
pub(crate) fn curve<T: Finite>(
    (x_name, x): (&'static str, &[f64]),
    (y_name, y): (&'static str, &[T]),
) -> Result<(), BadNumber> {
    paired(x, (y_name, y))?;
    whole(x_name, x)?;
    finite_at((x_name, x), (y_name, y), 0..x.len(), "a finite number")
}

/// Curves on one grid of `n` points, each of which the whole result depends
/// on, for a tool that sums their squares, told by curve and point.
pub(crate) fn rows(name: &'static str, rows: &[Vec<f64>], n: usize) -> Result<(), BadNumber> {
    for (row, v) in rows.iter().enumerate() {
        if v.len() != n {
            return Err(BadNumber {
                name,
                at: Some(Place::Index(row)),
                needs: "as long as the grid it is on",
                found: None,
            });
        }
        finite(name, v, 0..n, squared("a finite number")).map_err(|e| BadNumber {
            at: e.at.map(|at| match at {
                Place::Index(point) => Place::Row { row, point },
                at => at,
            }),
            ..e
        })?;
    }
    Ok(())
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
