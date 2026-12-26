//! Fourier-transform windows, a port of `larch.xafs.xafsft.ftwindow`.

use std::f64::consts::PI;

use crate::number::{self, BadNumber, require};
use crate::xafsft::bessel::{i0, i0_scaled};

/// The taper from which a Kaiser window is computed with I0 scaled: I0
/// overflows from 713 on, and its 1 has been nothing to it since 40.
const KAISER_FAR: f64 = 700.0;

/// FT window type. Parsed from a name by its first three lowercased letters,
/// matching larch's `FT_WINDOWS_SHORT` keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Window {
    /// `hanning` — cosine-squared taper (also the `fha` flat-hanning variant).
    Hanning,
    /// flat-top hanning (`fha`).
    Fha,
    /// `parzen` — linear taper.
    Parzen,
    /// `welch` — quadratic taper.
    Welch,
    /// `kaiser` — Kaiser-Bessel (the "better" `(I0-1)/(I0(dx)-1)` form).
    Kaiser,
    /// `bes` — ifeffit-1.0 Kaiser-Bessel form.
    Bes,
    /// `sine` — sine taper.
    Sine,
    /// `gaussian` — normal-function window.
    Gaussian,
}

impl Window {
    /// Parse a window name (uses the first three lowercased characters).
    pub fn from_name(name: &str) -> Option<Window> {
        let nam: String = name.trim().to_lowercase().chars().take(3).collect();
        Some(match nam.as_str() {
            "han" => Window::Hanning,
            "fha" => Window::Fha,
            "par" => Window::Parzen,
            "wel" => Window::Welch,
            "kai" => Window::Kaiser,
            "bes" => Window::Bes,
            "sin" => Window::Sine,
            "gau" => Window::Gaussian,
            _ => return None,
        })
    }
}

/// The `n` points a window is taken over and how many of them, from the first,
/// are wanted. `at(i)` gives a point, so `n` may be more than fit in memory.
pub(crate) struct Points<F> {
    n: usize,
    wanted: usize,
    min: f64,
    max: f64,
    at: F,
}

/// The points `step·i`, `i < n`, of which the first `wanted` are kept.
pub(crate) fn uniform(step: f64, n: usize, wanted: usize) -> Points<impl Fn(usize) -> f64> {
    let n = n.min(i64::MAX as usize);
    let at = move |i: usize| step * i as f64;
    let end = at(n.saturating_sub(1));
    Points {
        n,
        wanted: wanted.min(n),
        min: end.min(0.0),
        max: end.max(0.0),
        at,
    }
}

/// The points `x`, all of them wanted.
pub(crate) fn listed(x: &[f64]) -> Points<impl Fn(usize) -> f64> {
    Points {
        n: x.len(),
        wanted: x.len(),
        min: min_of(x),
        max: max_of(x),
        at: |i: usize| x[i],
    }
}

/// A window's range, from `xmin` to `xmax`, and the widths of its tapers. No
/// window is built without one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Taper {
    pub(crate) xmin: f64,
    pub(crate) xmax: f64,
    pub(crate) dx: f64,
    pub(crate) dx2: f64,
    pub(crate) window: Window,
    /// The caller's names for the four, in their order.
    names: [&'static str; 4],
}

/// Build a Fourier-transform window over `x` (port of `ftwindow`).
///
/// `xmin`/`xmax` default to `min(x)`/`max(x)` when `None`; `dx2` defaults to `dx`.
pub fn ftwindow(
    x: &[f64],
    xmin: Option<f64>,
    xmax: Option<f64>,
    dx: f64,
    dx2: Option<f64>,
    window: Window,
) -> Result<Vec<f64>, BadNumber> {
    number::whole("x", x)?;
    let points = listed(x);
    let (xmin, xmax) = (xmin.unwrap_or(points.min), xmax.unwrap_or(points.max));
    let taper = Taper::new(
        ["xmin", "xmax", "dx", "dx2"],
        [xmin, xmax, dx, dx2.unwrap_or(dx)],
        window,
    )?;
    Ok(taper.over(&points))
}

impl Taper {
    /// `names` are the caller's for the range's ends and the two widths. An
    /// end may lie anywhere past the points, a width may be any number.
    pub(crate) fn new(
        names: [&'static str; 4],
        [xmin, xmax, dx, dx2]: [f64; 4],
        window: Window,
    ) -> Result<Self, BadNumber> {
        require(!xmin.is_nan(), names[0], "a number")?;
        require(!xmax.is_nan(), names[1], "a number")?;
        require(dx.is_finite(), names[2], "a finite number")?;
        require(dx2.is_finite(), names[3], "a finite number")?;
        Ok(Self {
            xmin,
            xmax,
            dx,
            dx2,
            window,
            names,
        })
    }

    /// Refuses the window `built` over `x` if it lets nothing through, and
    /// names what makes it so: the range, or else the taper.
    pub(crate) fn lets_through(&self, x: &[f64], built: &[f64]) -> Result<(), BadNumber> {
        let open = built.iter().sum::<f64>() > 0.0;
        let reached = open || x.iter().any(|x| (self.xmin..=self.xmax).contains(x));
        require(
            reached,
            self.names[1],
            "above where the window starts, with a point of the curve between them",
        )?;
        require(
            open,
            self.names[2],
            "a wider taper: with this one the window is 0 at every point, \
             as a Kaiser window without a taper is",
        )
    }

    /// Where the upper taper would end.
    pub(crate) fn end(&self) -> f64 {
        self.xmax + self.dx2
    }

    /// [`ftwindow`] over `points`, at the wanted ones.
    pub(crate) fn over<F: Fn(usize) -> f64>(&self, points: &Points<F>) -> Vec<f64> {
        let Taper {
            xmin,
            xmax,
            dx,
            mut dx2,
            window,
            ..
        } = *self;
        let Points { n, wanted, .. } = *points;
        let x = &points.at;
        let mut fwin = vec![0.0; wanted];
        if wanted == 0 {
            return fwin;
        }

        let mut dx1 = dx;

        let mut xstep = (x(n - 1) - x(0)) / (n as f64 - 1.0);
        if xstep <= 0.0 || xstep.is_nan() {
            xstep = 1.0e-3;
        }
        let xeps = 1.0e-4 * xstep;

        let mut x1 = points.min.max(xmin - dx1 / 2.0);
        let mut x2 = xmin + dx1 / 2.0 + xeps;
        let mut x3 = xmax - dx2 / 2.0 - xeps;
        let mut x4 = points.max.min(xmax + dx2 / 2.0);

        match window {
            Window::Fha => {
                if dx1 < 0.0 {
                    dx1 = 0.0;
                }
                if dx2 > 1.0 {
                    dx2 = 1.0;
                }
                x2 = x1 + xeps + dx1 * (xmax - xmin) / 2.0;
                x3 = x4 - xeps - dx2 * (xmax - xmin) / 2.0;
            }
            Window::Gaussian => {
                dx1 = dx1.max(xeps);
            }
            _ => {}
        }

        let asint = |val: f64| -> i64 { ((val + xeps) / xstep) as i64 };
        let (mut i1, mut i2, mut i3, mut i4) = (asint(x1), asint(x2), asint(x3), asint(x4));
        let last = n as i64 - 1;
        i1 = i1.clamp(0, last);
        i2 = i2.clamp(0, last);
        i3 = i3.clamp(0, last);
        i4 = i4.clamp(0, last);
        if i2 == i1 {
            i1 = (i2 - 1).max(0);
        }
        if i4 == i3 {
            i3 = (i4 - 1).max(i2);
        }
        let (i1, i2, i3, i4) = (i1 as usize, i2 as usize, i3 as usize, i4 as usize);
        x1 = x(i1);
        x2 = x(i2);
        x3 = x(i3);
        x4 = x(i4);
        if x1 == x2 {
            x2 += xeps;
        }
        if x3 == x4 {
            x4 += xeps;
        }

        // initial flat top
        if i3 > i2 {
            for v in fwin.iter_mut().take(i3).skip(i2) {
                *v = 1.0;
            }
        }

        let mut set = |from: usize, to: usize, value: &dyn Fn(f64) -> f64| {
            for (i, w) in fwin.iter_mut().enumerate().take(to + 1).skip(from) {
                *w = value(x(i));
            }
        };
        match window {
            Window::Hanning | Window::Fha => {
                set(i1, i2, &|x| {
                    (((PI / 2.0) * (x - x1) / (x2 - x1)).sin()).powi(2)
                });
                set(i3, i4, &|x| {
                    (((PI / 2.0) * (x - x3) / (x4 - x3)).cos()).powi(2)
                });
            }
            Window::Parzen => {
                set(i1, i2, &|x| (x - x1) / (x2 - x1));
                set(i3, i4, &|x| 1.0 - (x - x3) / (x4 - x3));
            }
            Window::Welch => {
                set(i1, i2, &|x| 1.0 - ((x - x2) / (x2 - x1)).powi(2));
                set(i3, i4, &|x| 1.0 - ((x - x3) / (x4 - x3)).powi(2));
            }
            Window::Kaiser | Window::Bes => {
                let cen = (x4 + x1) / 2.0;
                let wid = (x4 - x1) / 2.0;
                let arg = |xi: f64| {
                    let a = 1.0 - (xi - cen).powi(2) / (wid * wid);
                    if a >= 0.0 { a } else { 0.0 }
                };
                let denom = i0(dx);
                let scale = (denom - 1.0).max(1.0e-10);
                let taper = |s: f64| {
                    if dx.abs() > KAISER_FAR {
                        i0_scaled(dx * s) / i0_scaled(dx) * (dx.abs() * (s - 1.0)).exp()
                    } else if window == Window::Bes {
                        i0(dx * s) / denom
                    } else {
                        (i0(dx * s) - 1.0) / scale
                    }
                };
                set(0, n - 1, &|x| {
                    if window == Window::Bes && (x <= x1 || x >= x4) {
                        0.0
                    } else {
                        taper(arg(x).sqrt())
                    }
                });
            }
            Window::Sine if x4 != x1 => {
                set(i1, i4, &|x| (PI * (x4 - x) / (x4 - x1)).sin());
            }
            Window::Sine => {}
            Window::Gaussian => {
                let cen = (x4 + x1) / 2.0;
                set(0, n - 1, &|x| {
                    (-((x - cen).powi(2)) / (2.0 * dx1 * dx1)).exp()
                });
            }
        }
        fwin
    }
}

fn min_of(x: &[f64]) -> f64 {
    x.iter().copied().fold(f64::INFINITY, f64::min)
}
fn max_of(x: &[f64]) -> f64 {
    x.iter().copied().fold(f64::NEG_INFINITY, f64::max)
}
