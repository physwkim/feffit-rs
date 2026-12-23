//! XANES linear-combination fitting — port of
//! `larch.math.lincombo_fitting.lincombo_fit` (`vary_e0=False`), with or
//! without `sum_to_one` and with or without Athena's 0 to 1 bounds on every
//! weight (larch's `minvals` / `maxvals` of 0 and 1).
//!
//! Given a target spectrum `ydat` and `ncomps` component spectra `ycomps[i]`
//! (all already on the target's energy grid — `groups2matrix`'s cubic
//! interpolation onto a common grid is the caller's job), find weights `c_i`
//! minimizing `|| sum_i c_i*ycomps[i] - ydat ||`. Under `sum_to_one` one weight
//! follows from the others, so only `n-1` vary.
//!
//! larch searches with `lmfit.minimize` from an unconstrained least-squares
//! seed. The model is linear, so the weights of least misfit are solved for
//! here instead: lmfit's search agrees to ~1e-9 where it gets there, but with
//! bounds it can stop at a weight on 0 that the least misfit has not.
//!
//! larch derives the last weight, 1 minus the others, and lmfit clips it to its
//! bounds: where the others pass 1 it is 0, the sum is more than 1, and the
//! answer changes with the standard listed last. Here every weight is bounded
//! and the sum kept, so the order of the standards changes nothing.
//!
//! `vary_e0` would need an energy-shift cubic re-interpolation and is not
//! ported.

use crate::lm::{Bounds, Linear, Spread, ways};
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
    /// force the weights to sum to 1. Default true.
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
    /// the reduced chi-square, all weights taken as free of their bounds): `None`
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
    let ways = ways(ncomps, p.sum_to_one);
    let nvary = ways.ncols();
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
        FREE
    };
    let weights = if p.bounded || p.sum_to_one {
        least_misfit(&a, ydat, p.sum_to_one, bounds)
    } else {
        ls_vals.clone()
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

    // Only the last way moves the last weight, so each is put last in turn. From
    // a sum over the ways, beside two standards nearly alike, rounding is left.
    let error = |k: usize| {
        let others = (0..ncomps).filter(|&i| i != k);
        let order: Vec<usize> = others.chain([k]).collect();
        let rates = a.select_columns(&order) * &ways;
        let slopes: Vec<f64> = ways.row(ncomps - 1).iter().copied().collect();
        let (from, rounding) = (vec![0.0; nvary], Linear::ROUNDING * a.norm());
        Spread::linear(&rates, &from, FREE, rounding, redchi, rfactor)?.of(&slopes)
    };
    let errors: Option<Vec<f64>> = (0..ncomps).map(error).collect();
    let on = |k: usize| (errors.as_ref()).is_some_and(|e| bounds.on(weights[k], e[k]));
    let on_bound: Vec<usize> = (0..ncomps).filter(|&k| on(k)).collect();
    let told = |k: usize| errors.as_ref().filter(|_| !on(k)).map(|e| e[k]);
    let stderr = (0..ncomps).map(told).collect();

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

const FREE: Bounds = Bounds {
    min: f64::NEG_INFINITY,
    max: f64::INFINITY,
};

/// The weights of the columns of `a` with the least misfit to `y`. Where
/// several have it, as with two standards alike, those near equal weights are
/// taken.
fn least_misfit(a: &DMatrix<f64>, y: &[f64], whole: bool, bounds: Bounds) -> Vec<f64> {
    let n = a.ncols();
    let mut with_y = a.clone().insert_column(n, 0.0);
    with_y.column_mut(n).copy_from_slice(y);
    let unit = with_y.amax();
    with_y.unscale_mut(unit);
    let r = with_y.qr().r();
    // The sum keeps each to 1; one of them is always off 0.
    let max = if whole { f64::INFINITY } else { bounds.max };
    let fit = Linear {
        a: r.columns(0, n).into_owned(),
        y: r.column(n).into_owned(),
        bounds: vec![Bounds { max, ..bounds }; n],
        whole,
    };
    let (weights, _) = fit.solve(DVector::from_element(n, 1.0 / n as f64));
    weights.iter().map(|w| w.min(bounds.max)).collect()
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
