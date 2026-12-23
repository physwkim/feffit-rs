//! Numerical primitives shared across the XAS preprocessing ports, matching
//! `larch.math.utils` (and the bits of numpy/scipy it leans on) closely enough
//! to reproduce larch's results to floating-point round-off.
//!
//! Ported here: [`index_of`], [`index_nearest`], [`gradient`] (numpy
//! `np.gradient`, unit spacing), [`remove_dups`], [`remove_nans2`],
//! [`find_energy_step`], [`polyfit`] (numpy `Polynomial.fit` ordering),
//! [`interp_linear`] (numpy `np.interp`, edge-clamped), [`interp_cubic`]
//! (`larch.math.utils.interp` cubic), and [`smooth`] (Lorentzian/Gaussian
//! convolution smoothing).

use nalgebra::{DMatrix, DVector};
use num_complex::Complex64;
use rustfft::FftDirection;
use rusty_fitpack::{splev, splrep};

pub use crate::feffdat::constants::{ETOK, KTOE};
use crate::linear::{Outside, interp, interp_extrapolated};
use crate::number::{self, BadNumber, require};
use crate::xafsft::transform::{dft, inverse};
use crate::xasproc::error::{ReduceError, Region};

/// The most rounds of rotations over all pairs of columns; some 10 are enough.
const MAX_SWEEPS: usize = 60;

/// The longest grid laid out over a caller's data, or from a width or step:
/// seconds of work.
pub(crate) const MAX_GRID: usize = 1 << 21;

/// The length of the grid that has `points` in `region`, a number the span of
/// the data or a step decides: past `most` it is refused.
pub(crate) fn grid_len(points: f64, region: Region, most: usize) -> Result<usize, ReduceError> {
    let n = points as usize;
    if n > most {
        return Err(ReduceError::TooManyPoints { region, most });
    }
    Ok(n)
}

/// `larch.xafs.xafsutils.etok`: photo-electron energy (eV) → wavenumber
/// (`sqrt(E·ETOK)`); returns 0 for negative energy, matching larch's guard.
pub fn etok(energy: f64) -> f64 {
    if energy < 0.0 {
        0.0
    } else {
        (energy * ETOK).sqrt()
    }
}

/// `larch.xafs.xafsutils.ktoe`: wavenumber → photo-electron energy (`k²·KTOE`).
pub fn ktoe(k: f64) -> f64 {
    k * k * KTOE
}

/// The smallest and largest finite value, if there is one: what a column of
/// energies, k or x spans, in any order and with some of it missing.
pub fn finite_span(vs: impl IntoIterator<Item = f64>) -> Option<(f64, f64)> {
    vs.into_iter()
        .filter(|v| v.is_finite())
        .fold(None, |span, v| match span {
            None => Some((v, v)),
            Some((lo, hi)) => Some((f64::min(lo, v), f64::max(hi, v))),
        })
}

/// The indices Python's `seq[start:stop]` takes from a sequence of `len` items:
/// a negative bound counts from the end, bounds clamp to the sequence, and a
/// stop at or before the start takes nothing.
pub(crate) fn py_slice(len: usize, start: i64, stop: i64) -> std::ops::Range<usize> {
    let len = len as i64;
    let bound = |i: i64| (if i < 0 { (i + len).max(0) } else { i.min(len) }) as usize;
    let (a, b) = (bound(start), bound(stop));
    a..b.max(a)
}

/// `larch.math.index_of`: index of `array` *at or below* `value`; `0` if
/// `value < min(array)`, for a NaN `value` and for no array. Works on unsorted
/// arrays (max index satisfying `<=`).
pub fn index_of(array: &[f64], value: f64) -> usize {
    if array.is_empty() {
        return 0;
    }
    let amin = array.iter().cloned().fold(f64::INFINITY, f64::min);
    if value < amin {
        return 0;
    }
    let mut idx = 0;
    for (i, &a) in array.iter().enumerate() {
        if a <= value {
            idx = i;
        }
    }
    idx
}

/// `larch.math.index_nearest`: index of `array` nearest `value` (first on ties,
/// matching `np.abs(array-value).argmin()`); `0` when none is, as for a NaN
/// `value` and for no array.
pub fn index_nearest(array: &[f64], value: f64) -> usize {
    let mut best = 0;
    let mut bestd = f64::INFINITY;
    for (i, &a) in array.iter().enumerate() {
        let d = (a - value).abs();
        if d < bestd {
            bestd = d;
            best = i;
        }
    }
    best
}

/// `np.gradient(f)` with unit spacing and `edge_order=1`: central differences
/// in the interior, one-sided at the two ends.
pub fn gradient(f: &[f64]) -> Vec<f64> {
    let n = f.len();
    let mut g = vec![0.0; n];
    if n < 2 {
        return g;
    }
    g[0] = f[1] - f[0];
    g[n - 1] = f[n - 1] - f[n - 2];
    for i in 1..n - 1 {
        g[i] = (f[i + 1] - f[i - 1]) / 2.0;
    }
    g
}

/// `d(mu)/d(energy)` the way larch computes it: `np.gradient(mu)/np.gradient(energy)`
/// (the unit-spacing index gradients divide out, leaving the chain-rule derivative).
/// A lone point has a slope of 0. Unlike larch's, it is NaN, never infinite,
/// where the energy does not change from the point before to the one after.
pub fn dmude(mu: &[f64], energy: &[f64]) -> Vec<f64> {
    if energy.len() == 1 {
        return gradient(energy);
    }
    let gm = gradient(mu);
    let ge = gradient(energy);
    let slope = |(rise, step): (&f64, &f64)| if *step == 0.0 { f64::NAN } else { rise / step };
    gm.iter().zip(&ge).map(slope).collect()
}

/// `larch.math.remove_dups`: nudge repeated/too-close successive values of a
/// (nominally increasing) array up by `tiny` so it is strictly increasing.
/// Returns the input unchanged when the minimum step already exceeds `10*tiny`.
///
/// A `tiny` that is not a finite number above 0 nudges nothing.
pub fn remove_dups(arr: &[f64], tiny: f64) -> Vec<f64> {
    let n = arr.len();
    if n <= 1 || !(tiny > 0.0 && tiny.is_finite()) {
        return arr.to_vec();
    }
    let min_step = (1..n)
        .map(|i| arr[i] - arr[i - 1])
        .fold(f64::INFINITY, f64::min);
    if min_step > 10.0 * tiny {
        return arr.to_vec();
    }
    let mut add = vec![0.0; n];
    let mut previous_val = f64::NAN;
    let mut previous_add = 0.0;
    for i in 1..n {
        if !arr[i - 1].is_nan() {
            previous_val = arr[i - 1];
            previous_add = add[i - 1];
        }
        let val = arr[i];
        if val.is_nan() || previous_val.is_nan() {
            continue;
        }
        if (val - previous_val).abs() < tiny {
            add[i] = previous_add + tiny;
        }
    }
    arr.iter().zip(&add).map(|(a, d)| a + d).collect()
}

/// Smallest tolerated energy step, in eV (`larch.xafs.xafsutils.TINY_ENERGY`).
const TINY_ENERGY: f64 = 0.00050;

/// `energy` with its repeats nudged apart. Nudged again they can move again, as
/// rounding leaves some less than [`TINY_ENERGY`] apart: the second of two points
/// at 17150.5 eV goes 0.5 meV up, then 1 meV. A fit that nudges for itself keeps
/// those energies to itself, as larch's do.
pub(crate) fn nudge_repeats(energy: &[f64]) -> Vec<f64> {
    remove_dups(energy, TINY_ENERGY)
}

/// `larch.math.remove_nans2`: drop every index where either `a` or `b` is
/// non-finite, returning the two filtered arrays.
pub fn remove_nans2(a: &[f64], b: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let mut ao = Vec::with_capacity(a.len());
    let mut bo = Vec::with_capacity(b.len());
    for (&x, &y) in a.iter().zip(b.iter()) {
        if x.is_finite() && y.is_finite() {
            ao.push(x);
            bo.push(y);
        }
    }
    (ao, bo)
}

/// `argsort` (ascending, stable). For strictly-increasing input this is the
/// identity, matching numpy's `argsort` on distinct values.
fn argsort(a: &[f64]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..a.len()).collect();
    idx.sort_by(|&i, &j| a[i].total_cmp(&a[j]));
    idx
}

/// `larch.xafs.pre_edge.find_energy_step`: robust energy step, ignoring the
/// smallest `frac_ignore` fraction of steps and averaging the next `nave`; NaN
/// when that leaves none, as `frac_ignore` does of fewer than 1/`frac_ignore`
/// energies.
pub fn find_energy_step(energy: &[f64], frac_ignore: f64, nave: usize) -> f64 {
    let nskip = ((frac_ignore * energy.len() as f64) as usize).min(energy.len());
    // positions where the argsort order advances by exactly 1 (locally in order)
    let order = argsort(energy);
    let e_ordered: Vec<usize> = (0..order.len().saturating_sub(1))
        .filter(|&i| order[i + 1] as i64 - order[i] as i64 == 1)
        .collect();
    let evals: Vec<f64> = e_ordered.iter().map(|&i| energy[i]).collect();
    // larch's `[nskip:-nskip]`: below 100 points `nskip` is 0, and `[0:-0]` takes
    // nothing, so the step is NaN there.
    let trimmed = &evals[py_slice(evals.len(), nskip as i64, -(nskip as i64))];
    let mut ediff: Vec<f64> = (1..trimmed.len())
        .map(|i| trimmed[i] - trimmed[i - 1])
        .collect();
    // mean of ediff sorted-ascending over [nskip : nskip+nave]
    ediff.sort_by(f64::total_cmp);
    let s = nskip.min(ediff.len());
    let e = s + nave.min(ediff.len() - s);
    let win = &ediff[s..e];
    win.iter().sum::<f64>() / win.len() as f64
}

/// Solve a small dense linear system `A x = b` in place by Gaussian elimination
/// with partial pivoting (`A` is `n x n` row-major). Used by [`polyfit`] and the
/// Savitzky–Golay normal equations.
pub(crate) fn solve_linear(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Vec<f64> {
    let n = b.len();
    for col in 0..n {
        // partial pivot
        let mut piv = col;
        let mut best = a[col][col].abs();
        for (r, row) in a.iter().enumerate().skip(col + 1) {
            if row[col].abs() > best {
                best = row[col].abs();
                piv = r;
            }
        }
        a.swap(col, piv);
        b.swap(col, piv);
        let pivot_row = a[col].clone();
        let pivot_b = b[col];
        let d = pivot_row[col];
        for (row, bv) in a.iter_mut().zip(b.iter_mut()).skip(col + 1) {
            let factor = row[col] / d;
            if factor != 0.0 {
                for (c, pv) in pivot_row.iter().enumerate().skip(col) {
                    row[c] -= factor * pv;
                }
                *bv -= factor * pivot_b;
            }
        }
    }
    let mut x = vec![0.0; n];
    for col in (0..n).rev() {
        let dot: f64 = a[col][col + 1..]
            .iter()
            .zip(&x[col + 1..])
            .map(|(aij, xj)| aij * xj)
            .sum();
        x[col] = (b[col] - dot) / a[col][col];
    }
    x
}

/// `larch.math.polyfit`: least-squares polynomial fit returning monomial
/// coefficients **lowest-degree first** (matching `numpy.polynomial.Polynomial.fit`
/// after `.convert()`). The fit is done on the `[-1, 1]`-mapped domain (numpy's
/// default) for conditioning, then converted back to the unscaled basis.
///
/// Fails on a `deg` above 20 or that the distinct `x` do not determine, for
/// which numpy warns of a poorly conditioned fit.
pub fn polyfit(x: &[f64], y: &[f64], deg: usize) -> Result<Vec<f64>, BadNumber> {
    number::curve(("x", x), ("y", y))?;
    let mut distinct = x.to_vec();
    distinct.sort_by(f64::total_cmp);
    distinct.dedup();
    require(
        deg <= 20 && deg < distinct.len(),
        "deg",
        "20 or less, and below the number of distinct x values",
    )?;
    let xmin = x.iter().cloned().fold(f64::INFINITY, f64::min);
    let xmax = x.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    // map x -> u in [-1, 1]:  u = scl_a * x + scl_b
    let (scl_a, scl_b) = if xmax > xmin {
        (2.0 / (xmax - xmin), -(xmax + xmin) / (xmax - xmin))
    } else {
        (1.0, 0.0)
    };
    let nc = deg + 1;
    // Vandermonde in u, then normal equations (V^T V) c = V^T y.
    let us: Vec<f64> = x.iter().map(|&xi| scl_a * xi + scl_b).collect();
    let mut vtv = vec![vec![0.0; nc]; nc];
    let mut vty = vec![0.0; nc];
    for (k, &u) in us.iter().enumerate() {
        let mut pows = vec![1.0; nc];
        for j in 1..nc {
            pows[j] = pows[j - 1] * u;
        }
        for i in 0..nc {
            vty[i] += pows[i] * y[k];
            for j in 0..nc {
                vtv[i][j] += pows[i] * pows[j];
            }
        }
    }
    let cu = solve_linear(vtv, vty); // coefficients in u, low->high
    // convert poly in u = a*x + b back to poly in x:  sum_j cu[j] (a x + b)^j
    let mut cx = vec![0.0; nc];
    for (j, &cj) in cu.iter().enumerate() {
        // expand (a x + b)^j via binomial: sum_{m=0..j} C(j,m) a^m b^(j-m) x^m
        let mut comb = 1.0; // C(j, 0)
        for (m, cxm) in cx.iter_mut().take(j + 1).enumerate() {
            let term = comb * scl_a.powi(m as i32) * scl_b.powi((j - m) as i32);
            *cxm += cj * term;
            // C(j, m+1) = C(j, m) * (j - m) / (m + 1)
            comb = comb * (j - m) as f64 / (m + 1) as f64;
        }
    }
    Ok(cx)
}

/// `np.interp(xnew, x, y)`: piecewise-linear interpolation with the endpoints
/// held constant outside `[x[0], x[-1]]` (no extrapolation), a point's own
/// value at it whatever its neighbours', and NaN at a NaN `xnew`. `x` must be
/// increasing. Where numpy raises, of arrays of unequal
/// length the points both have are used, and of none the values are NaN.
pub fn interp_linear(xnew: &[f64], x: &[f64], y: &[f64]) -> Vec<f64> {
    xnew.iter()
        .map(|&xq| interp(xq, x, y, Outside::Held))
        .collect()
}

/// `np.linalg.lstsq(a, b, rcond)` output.
pub(crate) struct Lstsq {
    /// the minimum-norm least-squares solution.
    pub x: DVector<f64>,
    /// the effective rank of `a`.
    pub rank: usize,
    /// `||a x - b||^2`, which numpy reports only when `a` has full column
    /// rank and more rows than columns.
    pub residuals: Option<f64>,
}

/// `np.linalg.lstsq(a, b, rcond)`, with one-sided Jacobi rotations in place of
/// LAPACK `gelsd`: singular values at or below `rcond` times the largest count as
/// zero. `None` is numpy's default `eps * max(m, n)`; a negative `rcond` is
/// machine precision, as `gelsd` takes it.
pub(crate) fn lstsq(a: &DMatrix<f64>, b: &DVector<f64>, rcond: Option<f64>) -> Lstsq {
    let (m, n) = a.shape();
    let rcond = match rcond {
        None => f64::EPSILON * m.max(n) as f64,
        Some(r) if r < 0.0 => f64::EPSILON,
        Some(r) => r,
    };
    let (x, rank) = if m == 0 || n == 0 {
        (DVector::zeros(n), 0)
    } else {
        // Squares of numbers below 1e-154 are 0.
        let size = |most: f64| if most > 0.0 { most } else { 1.0 };
        let (of_a, of_b) = (size(a.amax()), size(b.amax()));
        let (us, v) = turned(&(a / of_a));
        let b = b / of_b;
        let sizes: Vec<f64> = us.column_iter().map(|c| c.norm()).collect();
        let cutoff = rcond * sizes.iter().copied().fold(0.0, f64::max);
        let seen: Vec<usize> = (0..n).filter(|&k| sizes[k] > cutoff).collect();
        let mut x = DVector::zeros(n);
        for &k in &seen {
            let part = us.column(k).dot(&b) / sizes[k] / sizes[k];
            x.axpy(part, &v.column(k), 1.0);
        }
        (x * (of_b / of_a), seen.len())
    };
    let residuals = (rank == n && m > n).then(|| (a * &x - b).norm_squared());
    Lstsq { x, rank, residuals }
}

/// `a v` with columns at right angles, and the rotation `v`: the singular value
/// decomposition of `a`, by one-sided Jacobi rotations. `nalgebra`'s own is
/// wrong where columns depend on each other.
fn turned(a: &DMatrix<f64>) -> (DMatrix<f64>, DMatrix<f64>) {
    let (m, n) = a.shape();
    let (mut us, mut v) = (a.clone(), DMatrix::identity(n, n));
    let square = f64::EPSILON * m as f64;
    for _ in 0..MAX_SWEEPS {
        let mut still = true;
        for p in 0..n {
            for q in p + 1..n {
                let (pp, qq) = (us.column(p).norm(), us.column(q).norm());
                let along = us.column(p).dot(&us.column(q));
                if along.abs() <= square * pp * qq {
                    continue;
                }
                still = false;
                let half = (qq - pp) * (qq + pp) / (2.0 * along);
                let tan = 1f64.copysign(half) / (half.abs() + half.hypot(1.0));
                let cos = 1.0 / tan.hypot(1.0);
                for of in [&mut us, &mut v] {
                    let (mut x, mut y) = of.columns_range_pair_mut(p, q);
                    x.zip_apply(&y.clone_owned(), |x, y| *x = cos * (*x - tan * y));
                    y.zip_apply(&x, |y, x| *y = *y / cos + tan * x);
                }
            }
        }
        if still {
            break;
        }
    }
    (us, v)
}

/// `larch.math.utils.interp(x, y, xnew, kind='cubic')`: a FITPACK `splrep(s=0)`
/// cubic spline inside the data range, with larch's endpoint extrapolation
/// using an interpolating spline through the first/last 5 points (only when both
/// `x` and `xnew` are ascending; otherwise out-of-range values are left as NaN).
///
/// Argument order matches larch's `interp`: `(x, y, xnew)`. Fails where scipy's
/// `interp1d` does: `x` and `y` of different lengths, fewer than four points, or
/// a repeated `x`; and on a point that is no number, for which larch returns
/// NaN everywhere.
pub fn interp_cubic(x: &[f64], y: &[f64], xnew: &[f64]) -> Result<Vec<f64>, ReduceError> {
    let order = 3;
    number::curve(("x", x), ("y", y))?;
    number::whole("xnew", xnew)?;
    if x.len() <= order {
        return Err(ReduceError::TooFewPoints {
            region: Region::Spectrum,
            need: order + 1,
            got: x.len(),
        });
    }
    // scipy's interp1d sorts the points and refuses a repeated x.
    let mut idx: Vec<usize> = (0..x.len()).collect();
    idx.sort_by(|&i, &j| x[i].total_cmp(&x[j]));
    let xs: Vec<f64> = idx.iter().map(|&i| x[i]).collect();
    let ys: Vec<f64> = idx.iter().map(|&i| y[i]).collect();
    if xs.windows(2).any(|w| w[0] >= w[1]) {
        return Err(ReduceError::NotIncreasing);
    }
    let (t, c, k) = splrep(
        xs.clone(),
        ys,
        None,
        None,
        None,
        Some(order),
        None,
        None,
        None,
        None,
        None,
        None,
    );
    // in-range values; out-of-range filled below
    let mut out = splev(t, c, k, xnew.to_vec(), 0);
    let (x0, xl) = (xs[0], xs[xs.len() - 1]);
    let below: Vec<usize> = (0..xnew.len()).filter(|&i| xnew[i] < x0).collect();
    let above: Vec<usize> = (0..xnew.len()).filter(|&i| xnew[i] > xl).collect();
    if below.is_empty() && above.is_empty() {
        return Ok(out);
    }
    let ascending = |a: &[f64]| a.windows(2).all(|w| w[1] >= w[0]);
    if !ascending(x) || !ascending(xnew) {
        for &i in below.iter().chain(&above) {
            out[i] = f64::NAN;
        }
        return Ok(out);
    }
    let ncoef = 5.min(x.len());
    for (span, sel_lo) in [(below, 0usize), (above, x.len() - ncoef)] {
        if span.is_empty() {
            continue;
        }
        let sx = x[sel_lo..sel_lo + ncoef].to_vec();
        let sy = y[sel_lo..sel_lo + ncoef].to_vec();
        let (t2, c2, k2) = splrep(
            sx,
            sy,
            None,
            None,
            None,
            Some(order),
            None,
            None,
            None,
            None,
            None,
            None,
        );
        let xs: Vec<f64> = span.iter().map(|&i| xnew[i]).collect();
        let vals = splev(t2, c2, k2, xs, 0);
        for (&i, v) in span.iter().zip(vals) {
            out[i] = v;
        }
    }
    Ok(out)
}

/// Full discrete convolution `a * v` (numpy `np.convolve(a, v)`), length
/// `a.len() + v.len() - 1`; nothing of an empty array. A NaN spoils the sums it
/// is part of; of long arrays, which go through a transform, all of them.
pub fn convolve_full(a: &[f64], v: &[f64]) -> Vec<f64> {
    if a.is_empty() || v.is_empty() {
        return Vec::new();
    }
    let n = a.len() + v.len() - 1;
    if a.len().saturating_mul(v.len()) > MOST_PRODUCTS {
        return convolve_by_dft(a, v, n);
    }
    let mut out = vec![0.0; n];
    for (i, &ai) in a.iter().enumerate() {
        for (j, &vj) in v.iter().enumerate() {
            out[i + j] += ai * vj;
        }
    }
    out
}

/// The products summed one by one, as numpy does; more, up to hours of them,
/// go through a transform, equal to rounding.
const MOST_PRODUCTS: usize = 1 << 26;

fn convolve_by_dft(a: &[f64], v: &[f64], n: usize) -> Vec<f64> {
    let transform = |y: &[f64]| {
        let y: Vec<Complex64> = y.iter().map(|&y| Complex64::new(y, 0.0)).collect();
        dft(&y, n.next_power_of_two(), FftDirection::Forward)
    };
    let mut product = transform(a);
    for (p, v) in product.iter_mut().zip(transform(v)) {
        *p *= v;
    }
    let sums = inverse(&product, product.len());
    sums[..n].iter().map(|s| s.re).collect()
}

/// `np.convolve(a, v, mode='valid')`: the central part where the windows fully
/// overlap, length `max(M,N) - min(M,N) + 1`.
pub fn convolve_valid(a: &[f64], v: &[f64]) -> Vec<f64> {
    let full = convolve_full(a, v);
    if full.is_empty() {
        return full;
    }
    let (m, n) = (a.len(), v.len());
    let minlen = m.min(n);
    let maxlen = m.max(n);
    full[(minlen - 1)..maxlen].to_vec()
}

/// lmfit `s2pi` = sqrt(2*pi).
const S2PI: f64 = 2.506_628_274_631_000_2;
/// lmfit `tiny` floor used in the line-shape denominators.
const LS_TINY: f64 = 1.0e-15;

/// `lmfit.lineshapes.gaussian(x, amplitude=1, center, sigma)`.
pub(crate) fn gaussian(x: f64, center: f64, sigma: f64) -> f64 {
    (1.0 / (LS_TINY).max(S2PI * sigma))
        * (-(x - center) * (x - center) / (LS_TINY).max(2.0 * sigma * sigma)).exp()
}

/// `lmfit.lineshapes.lorentzian(x, amplitude=1, center, sigma)`.
pub(crate) fn lorentzian(x: f64, center: f64, sigma: f64) -> f64 {
    let t = (x - center) / (LS_TINY).max(sigma);
    (1.0 / (1.0 + t * t)) / (LS_TINY).max(std::f64::consts::PI * sigma)
}

/// Convolution-window form for [`smooth`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmoothForm {
    Lorentzian,
    Gaussian,
}

const SMOOTHS: &str = "a number above 0 that leaves a window to smooth by";

/// `larch.math.smooth`: smooth `y(x)` by convolving with a Lorentzian or
/// Gaussian of width `sigma` (in x-units), on a uniform grid of step `xstep`
/// with `npad` padding points, then interpolate back onto the input `x`. With
/// an `npad` of 0 the grid can end short of `x`: a point beyond it is on the
/// line through the grid's two end points, or NaN if `x` does not ascend.
/// A `sigma` far below `xstep` gives `y` back.
///
/// Fails, as larch does, on an empty `x` or an `xstep` below `1e-12` or NaN;
/// and on a `sigma` not above 0, or so large that the window sums to 0, for
/// which larch returns `y` or NaN.
pub fn smooth(
    x: &[f64],
    y: &[f64],
    sigma: f64,
    xstep: f64,
    npad: usize,
    form: SmoothForm,
) -> Result<Vec<f64>, ReduceError> {
    if x.is_empty() {
        return Err(ReduceError::TooFewPoints {
            region: Region::Spectrum,
            need: 1,
            got: 0,
        });
    }
    number::curve(("x", x), ("y", y))?;
    number::step("xstep", xstep)?;
    require(sigma > 0.0, "sigma", SMOOTHS)?;
    let xmin0 = x.iter().cloned().fold(f64::INFINITY, f64::min);
    let xmax0 = x.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    // xmin/xmax snapped to the xstep grid (Python int() truncates toward zero)
    let xmin = xstep * ((xmin0 - npad as f64 * xstep) / xstep).trunc();
    let xmax = xstep * ((xmax0 + npad as f64 * xstep) / xstep).trunc();
    let npts1 = 1usize.saturating_add(((xmax - xmin + xstep * 0.1).abs() / xstep) as usize);
    let npts = npts1.min(50 * x.len());
    // x0 = linspace(xmin, xmax, npts)
    let x0: Vec<f64> = (0..npts)
        .map(|i| {
            if npts == 1 {
                xmin
            } else {
                xmin + (xmax - xmin) * i as f64 / (npts - 1) as f64
            }
        })
        .collect();
    let y0 = interp_linear(&x0, x, y);

    let sig = sigma / xstep;
    // window over wx = 0..2*npts, centered at npts
    let nwin = 2 * npts;
    let win: Vec<f64> = (0..nwin)
        .map(|i| match form {
            SmoothForm::Lorentzian => lorentzian(i as f64, npts as f64, sig),
            SmoothForm::Gaussian => gaussian(i as f64, npts as f64, sig),
        })
        .collect();
    let wsum: f64 = win.iter().sum();
    require(wsum.is_finite() && wsum > 0.0, "sigma", SMOOTHS)?;
    let winn: Vec<f64> = win.iter().map(|w| w / wsum).collect();

    // y1 = concat(y0[npts:0:-1], y0, y0[-1:-npts-1:-1])
    let mut y1 = Vec::with_capacity(3 * npts);
    for i in (1..npts).rev() {
        y1.push(y0[i]); // y0[npts-1 .. 1]
    }
    y1.extend_from_slice(&y0); // y0[0 .. npts-1]
    for i in (0..npts).rev() {
        y1.push(y0[i]); // y0[npts-1 .. 0]
    }

    let mut y2 = convolve_valid(&winn, &y1);
    if y2.len() > x0.len() {
        let nex = (y2.len() - x0.len()) / 2;
        y2 = y2[nex..nex + x0.len()].to_vec();
    }
    Ok(interp_extrapolated(&x0, &y2, x, f64::NAN))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_span_skips_values_that_are_not_finite() {
        let (nan, inf) = (f64::NAN, f64::INFINITY);
        assert_eq!(finite_span([2.0, nan, -1.0, inf]), Some((-1.0, 2.0)));
        assert_eq!(finite_span([-inf, 1.0, 2.0, nan]), Some((1.0, 2.0)));
        assert_eq!(finite_span([-nan, 1.0, inf]), Some((1.0, 1.0)));
        assert_eq!(finite_span([-inf, nan]), None);
        assert_eq!(finite_span([]), None);
    }

    #[test]
    fn gradient_unit_spacing() {
        let f = [1.0, 4.0, 9.0, 16.0]; // x^2 at 1,2,3,4
        let g = gradient(&f);
        assert_eq!(g[0], 3.0); // 4-1
        assert_eq!(g[1], 4.0); // (9-1)/2
        assert_eq!(g[2], 6.0); // (16-4)/2
        assert_eq!(g[3], 7.0); // 16-9
    }

    #[test]
    fn polyfit_recovers_line() {
        let x = [0.0, 1.0, 2.0, 3.0, 4.0];
        let y: Vec<f64> = x.iter().map(|&xi| 2.0 + 3.0 * xi).collect();
        let c = polyfit(&x, &y, 1).unwrap();
        assert!((c[0] - 2.0).abs() < 1e-10, "c0={}", c[0]);
        assert!((c[1] - 3.0).abs() < 1e-10, "c1={}", c[1]);
    }

    #[test]
    fn polyfit_recovers_quadratic_shifted() {
        // large x to exercise the domain mapping
        let x: Vec<f64> = (0..20).map(|i| 8000.0 + 5.0 * i as f64).collect();
        let y: Vec<f64> = x
            .iter()
            .map(|&xi| 1.5 - 2e-3 * xi + 4e-7 * xi * xi)
            .collect();
        let c = polyfit(&x, &y, 2).unwrap();
        assert!((c[0] - 1.5).abs() < 1e-6, "c0={}", c[0]);
        assert!((c[1] + 2e-3).abs() < 1e-9, "c1={}", c[1]);
        assert!((c[2] - 4e-7).abs() < 1e-13, "c2={}", c[2]);
    }

    #[test]
    fn interp_linear_clamps_edges() {
        let x = [0.0, 1.0, 2.0];
        let y = [0.0, 10.0, 20.0];
        assert_eq!(interp_linear(&[-1.0], &x, &y)[0], 0.0);
        assert_eq!(interp_linear(&[3.0], &x, &y)[0], 20.0);
        assert_eq!(interp_linear(&[0.5], &x, &y)[0], 5.0);
    }

    #[test]
    fn smooth_refuses_what_larch_refuses() {
        let f = SmoothForm::Lorentzian;
        let refused = |x: &[f64], step: f64| smooth(x, x, 1.0, step, 5, f).is_err();
        assert!(refused(&[], 1.0));
        assert!(refused(&[1.0, 2.0], 0.0));
        assert!(refused(&[1.0, 2.0], f64::NAN));
        let one = smooth(&[1.0], &[3.0], 1.0, 1.0, 5, f).expect("one point");
        assert!(one.len() == 1 && (one[0] - 3.0).abs() < 1e-14, "{one:?}");
    }

    #[test]
    fn interp_linear_gives_nan_at_a_nan_point() {
        assert!(interp_linear(&[f64::NAN], &[1.0], &[2.0])[0].is_nan());
        assert!(interp_linear(&[f64::NAN], &[1.0, 2.0], &[2.0, 3.0])[0].is_nan());
    }

    #[test]
    fn py_slice_follows_python() {
        assert_eq!(py_slice(5, 1, 3), 1..3);
        assert_eq!(py_slice(5, -2, 5), 3..5);
        assert_eq!(py_slice(5, -9, 2), 0..2);
        assert_eq!(py_slice(5, 2, 9), 2..5);
        assert_eq!(py_slice(5, 3, 1), 3..3);
        assert_eq!(py_slice(5, -1, 2), 4..4);
    }

    #[test]
    fn remove_dups_nudges_repeats() {
        let x = [1.0, 2.0, 3.0, 3.0, 3.0, 4.0];
        let out = remove_dups(&x, 1e-6);
        assert_eq!(out[2], 3.0);
        assert!((out[3] - 3.000001).abs() < 1e-12);
        assert!((out[4] - 3.000002).abs() < 1e-12);
        assert_eq!(out[5], 4.0);
    }
}
