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

pub(crate) trait Finite {
    fn is_finite(&self) -> bool;
}

impl Finite for f64 {
    fn is_finite(&self) -> bool {
        f64::is_finite(*self)
    }
}

impl Finite for Complex64 {
    fn is_finite(&self) -> bool {
        self.re.is_finite() && self.im.is_finite()
    }
}

/// The numbers of the array `v` at `rows`, all finite, told by index.
pub(crate) fn finite<T: Finite>(
    name: &'static str,
    v: &[T],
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
pub(crate) fn finite_at<T: Finite>(
    (x_name, x): (&'static str, &[f64]),
    (name, y): (&'static str, &[T]),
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
/// on, told by curve and point.
pub(crate) fn rows(name: &'static str, rows: &[Vec<f64>], n: usize) -> Result<(), BadNumber> {
    for (row, v) in rows.iter().enumerate() {
        if v.len() != n {
            return Err(BadNumber {
                name,
                at: Some(Place::Index(row)),
                needs: "as long as the grid it is on",
            });
        }
        whole(name, v).map_err(|e| BadNumber {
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
