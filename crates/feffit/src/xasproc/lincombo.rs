//! XANES linear-combination fitting — port of
//! `larch.math.lincombo_fitting.lincombo_fit` (`vary_e0=False`), with or
//! without `sum_to_one` and with or without Athena's 0 to 1 bounds on every
//! weight (larch's `minvals` / `maxvals` of 0 and 1).
//!
//! Given a target spectrum `ydat` and `ncomps` component spectra `ycomps[i]`
//! (all already on the target's energy grid — `groups2matrix`'s cubic
//! interpolation onto a common grid is the caller's job), find weights `c_i`
//! minimizing `|| sum_i c_i*ycomps[i] - ydat ||`. Under `sum_to_one` the last
//! weight is derived, `c_{n-1} = 1 - sum(c_0..c_{n-2})`, so only `n-1` vary.
//!
//! larch searches with `lmfit.minimize` from an unconstrained least-squares
//! seed. The model is linear, so the weights of least misfit are solved for
//! here instead: lmfit's search agrees to ~1e-9 where it gets there, but with
//! bounds it can stop at a weight on 0 that the least misfit has not.
//!
//! Under `sum_to_one` the last weight of a bounded fit is clipped to the bounds
//! as lmfit clips a constrained parameter, so the weights may sum to more than
//! 1; Athena's own template leaves that weight unbounded. The least misfit is
//! then the lesser of two: of weights that sum to 1, and of others that sum to
//! more while the last is 0.
//! `vary_e0` would need an energy-shift cubic re-interpolation and is not
//! ported.

use crate::lm::{Bounds, Spread};
use crate::number;
use nalgebra::{DMatrix, DVector};

use crate::xasproc::error::{ReduceError, Region};
use crate::xasproc::mathutils::{index_of, interp_cubic, lstsq};

/// `larch.math.lincombo_fitting.groups2matrix` for energy/`norm`-style arrays
/// (`interp_kind='cubic'`).
///
/// `curves[0]` is the reference whose native x-grid — sliced to `[xmin, xmax]`
/// by [`index_of`] — becomes the common grid; its y is taken **as-is** (not
/// interpolated, exactly as larch leaves the first group). Every other curve is
/// cubic-interpolated onto that grid via [`interp_cubic`] (larch
/// `interp(kind='cubic')`).
///
/// Returns `(xdat, rows)` where `rows[0]` is the reference y on `xdat` and
/// `rows[i]` is curve `i` interpolated onto `xdat`. The slice may hold one
/// point or none, as numpy's does; the fits that read it set their own
/// minimum. Fails if `xmin` or `xmax` is NaN, `curves` is empty, the reference
/// has no point, a curve pairs arrays of different lengths, or
/// [`interp_cubic`] refuses a curve.
///
/// A curve that ends inside the slice is carried on past its end by
/// [`interp_cubic`], as larch does, and nothing says so: a caller that fits the
/// rows has to keep to the energies every curve has.
///
/// This is the regridding step shared by LCF ([`lincombo_fit`], reference =
/// the unknown) and PCA ([`pca_train`](crate::xasproc::pca::pca_train), reference = the
/// first training standard). It replaces a uniform-grid + linear resample, which
/// diverged from larch on both the grid choice and the interpolation kind.
pub fn groups2matrix(
    curves: &[(&[f64], &[f64])],
    xmin: f64,
    xmax: f64,
) -> Result<(Vec<f64>, Vec<Vec<f64>>), ReduceError> {
    number::end("xmin", xmin)?;
    number::end("xmax", xmax)?;
    let &(x0, y0) = curves
        .first()
        .ok_or(ReduceError::TooFewComponents { need: 1, got: 0 })?;
    number::paired(x0, ("y", y0))?;
    number::whole("x", x0)?;
    if x0.is_empty() {
        return Err(ReduceError::TooFewPoints {
            region: Region::Spectrum,
            need: 1,
            got: 0,
        });
    }
    let imin = index_of(x0, xmin);
    let imax = (index_of(x0, xmax) + 1).max(imin);
    number::finite_at(("x", x0), ("y", y0), imin..imax, "a finite number")?;
    let xdat = x0[imin..imax].to_vec();
    let mut rows = Vec::with_capacity(curves.len());
    rows.push(y0[imin..imax].to_vec());
    for &(x, y) in &curves[1..] {
        rows.push(interp_cubic(x, y, &xdat)?);
    }
    Ok((xdat, rows))
}

/// Tunable inputs to [`lincombo_fit`].
#[derive(Debug, Clone)]
pub struct LincomboParams {
    /// force the weights to sum to 1 via a derived last weight. Default true.
    pub sum_to_one: bool,
    /// keep every weight between 0 and 1, Athena's default (larch's default
    /// leaves them free). Default false.
    pub bounded: bool,
}

impl Default for LincomboParams {
    fn default() -> Self {
        LincomboParams {
            sum_to_one: true,
            bounded: false,
        }
    }
}

/// Output of [`lincombo_fit`].
#[derive(Debug, Clone)]
pub struct Lincombo {
    /// fitted component weights `c_i`.
    pub weights: Vec<f64>,
    /// each weight's uncertainty, lmfit's `stderr` (the covariance scaled by
    /// the reduced chi-square, the derived last weight's propagated): `None`
    /// for a weight [`on_bound`](Self::on_bound), and for every weight where
    /// lmfit gives none, no weight varies or the covariance is singular, and
    /// where the fit leaves no misfit to take them from.
    pub stderr: Vec<Option<f64>>,
    /// the weights the fit left on 0 or 1, in a fit that gives uncertainties.
    pub on_bound: Vec<usize>,
    /// unconstrained least-squares seed weights (`np.linalg.lstsq`).
    pub weights_lstsq: Vec<f64>,
    /// sum of the fitted weights (1 when `sum_to_one`).
    pub total: f64,
    /// `sum(resid^2)` at the solution.
    pub chisqr: f64,
    /// reduced chi-square `chisqr / (npts - nvarys)`.
    pub redchi: f64,
    /// `sum((ydat-yfit)^2) / sum(ydat^2)`.
    pub rfactor: f64,
    /// the fitted spectrum `sum_i c_i*ycomps[i]`.
    pub yfit: Vec<f64>,
}

/// `larch.math.lincombo_fitting.lincombo_fit` (default config).
///
/// `ycomps[i]` is component `i` sampled on the same grid as `ydat`. Fails, as
/// larch does, with no component, fewer points than varied weights, or a
/// non-finite value, and where larch's R factor is NaN: with no point, or
/// data that are all 0.
pub fn lincombo_fit(
    ydat: &[f64],
    ycomps: &[Vec<f64>],
    p: &LincomboParams,
) -> Result<Lincombo, ReduceError> {
    let npts = ydat.len();
    let ncomps = ycomps.len();
    if ncomps == 0 {
        return Err(ReduceError::TooFewComponents { need: 1, got: 0 });
    }
    number::finite("ydat", ydat, 0..npts, number::squared("a finite number"))?;
    number::rows("ycomps", ycomps, npts)?;
    // varying weights: all of them, or all-but-last under sum_to_one
    let nvary = if p.sum_to_one { ncomps - 1 } else { ncomps };
    let need = nvary.max(1);
    if npts < need {
        return Err(ReduceError::TooFewPoints {
            region: Region::FitRange,
            need,
            got: npts,
        });
    }
    let denom: f64 = ydat.iter().map(|&y| y * y).sum();
    if denom == 0.0 {
        return Err(ReduceError::NoSignal);
    }

    let a = DMatrix::from_fn(npts, ncomps, |r, c| ycomps[c][r]);
    let ls_vals: Vec<f64> = lstsq(&a, &DVector::from_row_slice(ydat), Some(-1.0))
        .x
        .iter()
        .copied()
        .collect();

    let bounds = if p.bounded {
        Bounds { min: 0.0, max: 1.0 }
    } else {
        Bounds {
            min: f64::NEG_INFINITY,
            max: f64::INFINITY,
        }
    };
    let (weights, clipped) = if p.bounded || p.sum_to_one {
        least_misfit(&a, ydat, p.sum_to_one, bounds)
    } else {
        (ls_vals.clone(), false)
    };
    let yfit: Vec<f64> = (0..npts)
        .map(|j| weights.iter().zip(ycomps).map(|(w, y)| w * y[j]).sum())
        .collect();
    let total: f64 = weights.iter().sum();

    let chisqr: f64 = (0..npts).map(|j| (yfit[j] - ydat[j]).powi(2)).sum();
    // lmfit divides by max(1, nfree)
    let redchi = chisqr / (npts - nvary).max(1) as f64;
    let rfactor = (0..npts).map(|j| (ydat[j] - yfit[j]).powi(2)).sum::<f64>() / denom;

    if !chisqr.is_finite() {
        return Err(ReduceError::NonFinite);
    }

    let mut rates = a.columns(0, nvary).into_owned();
    if p.sum_to_one && !clipped {
        (rates.column_iter_mut()).for_each(|mut rate| rate -= a.column(nvary));
    }
    let spread = Spread::linear(
        &rates,
        &weights[..nvary],
        bounds,
        ROUNDING * a.norm(),
        redchi,
        rfactor,
    );
    let mut on_bound = spread.as_ref().map_or_else(Vec::new, Spread::held);
    let mut stderr = (spread.as_ref()).map_or_else(|| vec![None; nvary], Spread::each);
    if p.sum_to_one {
        // lmfit propagates by a numerical derivative whose step, relative to
        // each weight, falls below rounding for a weight near 0; this is exact.
        let last = spread.as_ref().and_then(|s| s.of(&vec![1.0; nvary]));
        let on = |s: f64| bounds.on(weights[nvary], s);
        if p.bounded && spread.is_some() && last.is_none_or(on) {
            on_bound.push(nvary);
        }
        stderr.push(last.filter(|_| !on_bound.contains(&nvary)));
    }

    Ok(Lincombo {
        weights,
        stderr,
        on_bound,
        weights_lstsq: ls_vals,
        total,
        chisqr,
        redchi,
        rfactor,
        yfit,
    })
}

/// The part of the standards that is only their rounding.
const ROUNDING: f64 = 1e-12;

/// The weights of the columns of `a` with the least misfit to `y`, and whether
/// the last is 0 because the others sum to more than 1. Where several have it,
/// as with two standards alike, those near equal weights are taken.
fn least_misfit(a: &DMatrix<f64>, y: &[f64], sum_to_one: bool, bounds: Bounds) -> (Vec<f64>, bool) {
    let n = a.ncols();
    let mut with_y = a.clone().insert_column(n, 0.0);
    with_y.column_mut(n).copy_from_slice(y);
    let unit = with_y.amax();
    with_y.unscale_mut(unit);
    let r = with_y.qr().r();
    let of = |k: usize, bounds: Bounds, whole: bool| Linear {
        a: r.columns(0, k).into_owned(),
        y: r.column(n).into_owned(),
        bounds,
        whole,
    };
    let equal = DVector::from_element(n, 1.0 / n as f64);
    if !sum_to_one {
        let (each, _) = of(n, bounds, false).solve(equal);
        return (each.iter().copied().collect(), false);
    }
    // The sum keeps each to 1; one of them is always off 0.
    let max = f64::INFINITY;
    let (whole, misfit) = of(n, Bounds { max, ..bounds }, true).solve(equal.clone());
    if bounds.max.is_finite() {
        let (others, less) = of(n - 1, bounds, false).solve(equal.rows(0, n - 1).into_owned());
        if others.sum() > 1.0 && less < misfit {
            return (others.iter().copied().chain([0.0]).collect(), true);
        }
    }
    (whole.iter().map(|w| w.min(bounds.max)).collect(), false)
}

/// The least misfit of `a w` to `y` with every weight in `bounds` and, for
/// `whole`, their sum 1.
struct Linear {
    a: DMatrix<f64>,
    y: DVector<f64>,
    bounds: Bounds,
    whole: bool,
}

impl Linear {
    /// The weights, from `w` by the active-set method, and their misfit.
    ///
    /// The problem is convex: where no weight on a bound lowers the misfit by
    /// leaving it, the misfit is the least there is. Each round lowers it, so
    /// no set of weights on bounds comes twice.
    fn solve(&self, mut w: DVector<f64>) -> (DVector<f64>, f64) {
        let mut free: Vec<usize> = (0..w.len()).collect();
        self.settle(&mut w, &mut free);
        let mut misfit = self.misfit(&w);
        while let Some(next) = self.released(&w, &free, misfit) {
            (w, free, misfit) = next;
        }
        (w, misfit)
    }

    fn misfit(&self, w: &DVector<f64>) -> f64 {
        (&self.a * w - &self.y).norm()
    }

    /// Take the `free` weights to their least misfit, leaving on its bound, and
    /// out of `free`, each that meets one on the way.
    fn settle(&self, w: &mut DVector<f64>, free: &mut Vec<usize>) {
        loop {
            let mut a = self.a.select_columns(&*free);
            if self.whole {
                let mean = a.column_mean();
                a.column_iter_mut().for_each(|mut c| c -= &mean);
            }
            let rounding = ROUNDING * self.a.norm() / a.norm();
            let step = lstsq(&a, &(&self.y - &self.a * &*w), Some(rounding)).x;
            let part = |k: usize| {
                let end = match step[k] {
                    s if s < 0.0 => self.bounds.min,
                    s if s > 0.0 => self.bounds.max,
                    _ => return f64::INFINITY,
                };
                (end - w[free[k]]) / step[k]
            };
            let first = (0..free.len()).min_by(|&i, &j| part(i).total_cmp(&part(j)));
            let first = first.map(|k| (k, part(k))).filter(|f| f.1 < 1.0);
            let by = first.map_or(1.0, |f| f.1);
            for (&i, s) in free.iter().zip(&step) {
                w[i] = (w[i] + by * s).clamp(self.bounds.min, self.bounds.max);
            }
            let Some((k, _)) = first else { return };
            let i = free.remove(k);
            w[i] = if step[k] < 0.0 {
                self.bounds.min
            } else {
                self.bounds.max
            };
        }
    }

    /// The weights, those free and their misfit after one now on its bound was
    /// let go, if that lowers the `misfit`.
    fn released(
        &self,
        w: &DVector<f64>,
        free: &[usize],
        misfit: f64,
    ) -> Option<(DVector<f64>, Vec<usize>, f64)> {
        let slopes = self.a.tr_mul(&(&self.a * w - &self.y));
        let level = if self.whole {
            free.iter().map(|&i| slopes[i]).sum::<f64>() / free.len() as f64
        } else {
            0.0
        };
        let mut inward: Vec<(f64, usize)> = (0..w.len())
            .filter(|i| !free.contains(i))
            .map(|i| match slopes[i] - level {
                s if w[i] == self.bounds.min => (-s, i),
                s => (s, i),
            })
            .filter(|&(gain, _)| gain > 0.0)
            .collect();
        inward.sort_by(|a, b| b.0.total_cmp(&a.0));
        inward.into_iter().find_map(|(_, i)| {
            let (mut w, mut free) = (w.clone(), free.to_vec());
            free.push(i);
            self.settle(&mut w, &mut free);
            let less = self.misfit(&w);
            (less < misfit).then_some((w, free, less))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups2matrix_uses_reference_native_grid_sliced() {
        // The reference (curves[0]) keeps its own x-points within [xmin, xmax];
        // index_of is "at or below", so xmax=3.0 includes the node at 3.0.
        let x0 = [0.0, 1.0, 2.0, 3.0, 4.0];
        let y0 = [10.0, 11.0, 12.0, 13.0, 14.0];
        let xc = [0.0, 1.0, 2.0, 3.0, 4.0];
        let yc = [0.0, 2.0, 4.0, 6.0, 8.0];
        let (grid, rows) =
            groups2matrix(&[(&x0[..], &y0[..]), (&xc[..], &yc[..])], 1.0, 3.0).expect("matrix");
        assert_eq!(grid, vec![1.0, 2.0, 3.0]);
        // reference row is the native slice, untouched
        assert_eq!(rows[0], vec![11.0, 12.0, 13.0]);
        // a component sampled on a coincident grid interpolates to itself
        for (got, want) in rows[1].iter().zip([2.0, 4.0, 6.0]) {
            assert!((got - want).abs() < 1e-9, "got {got}, want {want}");
        }
    }

    #[test]
    fn groups2matrix_cubic_interp_off_grid() {
        // Component on a finer/offset grid is cubic-interpolated onto the
        // reference grid; a quadratic is reproduced (cubic spline exact on a
        // cubic-or-lower polynomial sampled densely enough).
        let x0 = [0.0, 1.0, 2.0, 3.0, 4.0];
        let y0 = [0.0; 5];
        let xc: Vec<f64> = (0..=40).map(|i| i as f64 * 0.1).collect();
        let yc: Vec<f64> = xc.iter().map(|&x| x * x).collect();
        let (grid, rows) =
            groups2matrix(&[(&x0[..], &y0[..]), (&xc[..], &yc[..])], 0.0, 4.0).expect("matrix");
        assert_eq!(grid, x0.to_vec());
        for (&g, r) in grid.iter().zip(&rows[1]) {
            assert!((r - g * g).abs() < 1e-6, "x={g}: got {r}, want {}", g * g);
        }
    }

    #[test]
    fn groups2matrix_slices_the_range_as_numpy_does() {
        let x0 = [0.0, 1.0, 2.0, 3.0];
        let y0 = [0.0, 1.0, 2.0, 3.0];
        let curves = [(&x0[..], &y0[..]), (&x0[..], &y0[..])];
        assert_eq!(
            groups2matrix(&[], 0.0, 1.0),
            Err(ReduceError::TooFewComponents { need: 1, got: 0 })
        );
        assert_eq!(
            groups2matrix(&[(&[][..], &[][..])], 0.0, 1.0),
            Err(ReduceError::TooFewPoints {
                region: Region::Spectrum,
                need: 1,
                got: 0,
            })
        );
        // xmin above the whole grid keeps the last point
        let (grid, rows) = groups2matrix(&curves, 9.0, 10.0).expect("one point");
        assert_eq!(grid, vec![3.0]);
        assert_eq!(rows[0], vec![3.0]);
        assert!((rows[1][0] - 3.0).abs() < 1e-12);
        // an inverted range is empty
        let (grid, rows) = groups2matrix(&curves, 3.0, 0.0).expect("no point");
        assert!(grid.is_empty() && rows.iter().all(|r| r.is_empty()));
    }

    /// larch's `lincombo_fit` on these curves over the one-point range 9000 to
    /// 9000 eV: lmfit fits as long as no more weights vary than there are
    /// points. Over the empty range 9010 to 9000 eV it fits too when none
    /// varies, with an R factor of NaN; here no fit is made.
    #[test]
    fn lincombo_fits_the_ranges_larch_fits() {
        let e: Vec<f64> = (0..=100).map(|i| 8950.0 + i as f64).collect();
        let curve = |a: f64, b: f64| -> Vec<f64> {
            e.iter()
                .map(|&x| 1.0 / (1.0 + (-(x - 9000.0 - a) / 3.0).exp()) + b * (x / 7.0).sin())
                .collect()
        };
        let (unknown, g0, g2) = (curve(1.0, 0.015), curve(0.0, 0.01), curve(2.0, 0.02));
        let fit = |xmin: f64, xmax: f64, ncomps: usize, sum_to_one: bool| {
            let curves = [(&e[..], &unknown[..]), (&e[..], &g0[..]), (&e[..], &g2[..])];
            groups2matrix(&curves[..=ncomps], xmin, xmax).and_then(|(_, rows)| {
                lincombo_fit(
                    &rows[0],
                    &rows[1..],
                    &LincomboParams {
                        sum_to_one,
                        bounded: false,
                    },
                )
            })
        };
        let too_few = |need, got| {
            Some(ReduceError::TooFewPoints {
                region: Region::FitRange,
                need,
                got,
            })
        };
        let close = |got: &[f64], want: &[f64]| {
            got.len() == want.len() && got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-9)
        };

        let one = fit(9000.0, 9000.0, 1, true).expect("no weight varies");
        assert_eq!(one.weights, vec![1.0]);
        assert!(
            (one.chisqr - 0.00742475890502249).abs() < 1e-12,
            "{}",
            one.chisqr
        );
        let two = fit(9000.0, 9000.0, 2, true).expect("one weight, one point");
        assert!(
            close(&two.weights, &[0.4869483680080929, 0.5130516319919072]),
            "{:?}",
            two.weights
        );
        let free = fit(9000.0, 9000.0, 1, false).expect("one weight, one point");
        assert!(
            close(&free.weights, &[0.8251502969750927]),
            "{:?}",
            free.weights
        );
        assert_eq!(fit(9000.0, 9000.0, 2, false).err(), too_few(2, 1));

        assert_eq!(fit(9010.0, 9000.0, 1, true).err(), too_few(1, 0));
        assert_eq!(fit(9010.0, 9000.0, 2, true).err(), too_few(1, 0));
        assert_eq!(fit(9010.0, 9000.0, 1, false).err(), too_few(1, 0));
    }

    #[test]
    fn data_that_are_0_are_refused() {
        let fit = lincombo_fit(&[0.0; 3], &[vec![1.0; 3]], &LincomboParams::default());
        assert_eq!(fit.err(), Some(ReduceError::NoSignal));
    }

    #[test]
    fn groups2matrix_refuses_a_component_scipy_cannot_spline() {
        let x0 = [0.0, 1.0, 2.0, 3.0];
        let short = [0.0, 1.0, 2.0];
        let dup = [0.0, 1.0, 1.0, 2.0];
        let matrix = |x: &[f64], y: &[f64]| groups2matrix(&[(&x0[..], &x0[..]), (x, y)], 0.0, 3.0);
        let told = |m: Result<_, ReduceError>| m.unwrap_err().to_string();
        assert_eq!(
            matrix(&short, &short),
            Err(ReduceError::TooFewPoints {
                region: Region::Spectrum,
                need: 4,
                got: 3,
            })
        );
        assert_eq!(matrix(&dup, &dup), Err(ReduceError::NotIncreasing));
        assert_eq!(
            told(matrix(&x0, &short)),
            "y must be as long as the array it goes with"
        );
        assert_eq!(
            told(matrix(&[0.0, f64::NAN, 2.0, 3.0], &x0)),
            "x[1] must be a finite number"
        );
    }

    #[test]
    fn groups2matrix_sorts_a_component_as_scipy_does() {
        let x0 = [0.0, 1.0, 2.0, 3.0, 4.0];
        let xc = [4.0, 3.0, 2.0, 1.0, 0.0];
        let yc: Vec<f64> = xc.iter().map(|x| 2.0 * x).collect();
        let (_, rows) =
            groups2matrix(&[(&x0[..], &x0[..]), (&xc[..], &yc[..])], 0.0, 4.0).expect("matrix");
        for (got, want) in rows[1].iter().zip([0.0, 2.0, 4.0, 6.0, 8.0]) {
            assert!((got - want).abs() < 1e-9, "got {got}, want {want}");
        }
    }

    #[test]
    fn lincombo_on_coincident_grid_recovers_known_weights() {
        // Build a target as 0.3*A + 0.7*B on the same grid → fit recovers it.
        let x: Vec<f64> = (0..50).map(|i| i as f64 * 0.2).collect();
        let a: Vec<f64> = x.iter().map(|&v| (v * 0.5).sin()).collect();
        let b: Vec<f64> = x.iter().map(|&v| (v * 0.3).cos()).collect();
        let target: Vec<f64> = (0..x.len()).map(|i| 0.3 * a[i] + 0.7 * b[i]).collect();
        let (_grid, rows) = groups2matrix(
            &[(&x[..], &target[..]), (&x[..], &a[..]), (&x[..], &b[..])],
            -f64::INFINITY,
            f64::INFINITY,
        )
        .expect("matrix");
        let comps = rows[1..].to_vec();
        let lc = lincombo_fit(
            &rows[0],
            &comps,
            &LincomboParams {
                sum_to_one: true,
                bounded: false,
            },
        )
        .expect("fit");
        assert!((lc.weights[0] - 0.3).abs() < 1e-6, "w0={}", lc.weights[0]);
        assert!((lc.weights[1] - 0.7).abs() < 1e-6, "w1={}", lc.weights[1]);
    }

    #[test]
    fn lincombo_fits_one_component_as_larch_does() {
        let y: Vec<f64> = (0..20).map(|i| (i as f64 * 0.3).sin()).collect();
        let comp = vec![y.iter().map(|v| 0.9 * v).collect::<Vec<f64>>()];
        let fixed = lincombo_fit(
            &y,
            &comp,
            &LincomboParams {
                sum_to_one: true,
                bounded: false,
            },
        )
        .expect("fit");
        assert_eq!(fixed.weights, vec![1.0]);
        let free = lincombo_fit(
            &y,
            &comp,
            &LincomboParams {
                sum_to_one: false,
                bounded: false,
            },
        )
        .expect("fit");
        assert!(
            (free.weights[0] - 1.0 / 0.9).abs() < 1e-9,
            "{:?}",
            free.weights
        );
    }

    #[test]
    fn lincombo_refuses_what_larch_refuses() {
        let y = vec![1.0, 2.0];
        let comps = vec![vec![1.0, 0.0], vec![0.0, 1.0], vec![1.0, 1.0]];
        let free = LincomboParams {
            sum_to_one: false,
            bounded: false,
        };
        let summed = LincomboParams {
            sum_to_one: true,
            bounded: false,
        };
        assert_eq!(
            lincombo_fit(&y, &[], &summed).err(),
            Some(ReduceError::TooFewComponents { need: 1, got: 0 })
        );
        assert_eq!(
            lincombo_fit(&y, &comps, &free).err(),
            Some(ReduceError::TooFewPoints {
                region: Region::FitRange,
                need: 3,
                got: 2,
            })
        );
        let fit = lincombo_fit(&y, &comps, &summed).expect("two points, two varied weights");
        assert!(fit.redchi.is_finite());
        assert_eq!(
            lincombo_fit(&[1.0, f64::NAN], &comps, &summed)
                .unwrap_err()
                .to_string(),
            "ydat[1] must be a finite number"
        );
    }
}
