//! Principal Component Analysis of a set of XAS spectra — port of
//! `larch.math.pca.pca_train` and `pca_fit` (the default numpy/lmfit path, not
//! the optional scikit-learn `pca_train_sklearn`).
//!
//! [`pca_train`] takes a matrix of `narr` training spectra (each already sampled
//! on a common `nfreq`-point grid — `groups2matrix`'s cubic interpolation onto a
//! shared grid is the caller's job) and returns the principal components, their
//! eigenvalues/variances, the Malinowski IND statistic, and the suggested
//! significant-component count `nsig`. [`pca_fit`] fits one unknown spectrum
//! against a trained model, optionally re-scaling the unknown.
//!
//! Parity is *not* bit-exact: the eigendecomposition (`np.linalg.eigh`) uses
//! `nalgebra`'s `SymmetricEigen` and the least-squares solves (`np.linalg.lstsq`)
//! Jacobi rotations in place of LAPACK, so results agree to ~1e-11 rather than round-off.
//! Two structural points the test must respect:
//!   * eigenvector **signs** are arbitrary (LAPACK vs nalgebra may differ), so
//!     `components` matches larch only up to a per-component sign. Everything
//!     eigenvalue-derived (`eigenvalues`, `variances`, `ind`, `nsig`) and the
//!     `mean` are sign-independent, as is `pca_fit`'s `yfit`/`chi_square`/`scale`
//!     (a component sign flip flips its weight, leaving the product invariant).
//!   * `pca_fit(rescale=true)` fits a `scale` parameter bounded `min=0` through
//!     lmfit's MINUIT lower-bound transform.

use crate::lm::{Bounds, LmfitConfig, bounded_leastsq, exact_fit};
use crate::number;
use nalgebra::{DMatrix, DVector, SymmetricEigen};

use crate::xasproc::error::{ReduceError, Region};
use crate::xasproc::mathutils::{Lstsq, lstsq};

/// A trained PCA model — the output of [`pca_train`], consumed by [`pca_fit`].
#[derive(Debug, Clone)]
pub struct PcaModel {
    /// the training matrix actually decomposed, `narr` rows × `nfreq` columns.
    pub ydat: Vec<Vec<f64>>,
    /// per-frequency mean over the training spectra (`nfreq`).
    pub mean: Vec<f64>,
    /// principal components in descending-eigenvalue order, `narr` × `nfreq`.
    /// Each row is defined only up to an overall sign.
    pub components: Vec<Vec<f64>>,
    /// eigenvalues in descending order (`narr`).
    pub eigenvalues: Vec<f64>,
    /// `eigenvalues / eigenvalues.sum()` (`narr`).
    pub variances: Vec<f64>,
    /// Malinowski IND statistic (`narr`; larch duplicates the first value),
    /// 0 where rounding leaves eigenvalues of 0 below it and larch gives NaN.
    pub ind: Vec<f64>,
    /// suggested number of significant components, `argmin(ind)`.
    pub nsig: usize,
}

/// The result of fitting one unknown spectrum with [`pca_fit`].
#[derive(Debug, Clone)]
pub struct PcaFit {
    /// component weights from the final least-squares solve (`ncomps`).
    pub weights: Vec<f64>,
    /// the fitted spectrum `components.T @ weights + mean` (`nfreq`).
    pub yfit: Vec<f64>,
    /// the unknown after re-scaling (`nfreq`).
    pub ydat: Vec<f64>,
    /// `|| components.T @ weights - (ydat - mean) ||^2`.
    pub chi_square: f64,
    /// the fitted `scale` (1.0 when `rescale = false`).
    pub data_scale: f64,
    /// after how many evaluations the search for the scale gave up, with a
    /// misfit left and the best scale it had by then.
    pub gave_up: Option<i32>,
}

impl PcaFit {
    /// That the search for the scale gave up.
    pub fn note(&self) -> Option<String> {
        self.gave_up.map(|nfev| {
            format!(
                "the search for the scale of the unknown gave up after {nfev} evaluations: \
                 the scale and the weights are the best it had by then"
            )
        })
    }
}

/// `larch.math.pca.pca_train` (default numpy path).
///
/// `ydat[i]` is training spectrum `i`, all `narr` of them sampled on the same
/// `nfreq`-point grid. Fails, where larch raises or returns only NaN, with
/// fewer than 2 spectra or points, a non-finite value, or a spectrum that does
/// not vary once the mean is removed.
pub fn pca_train(ydat: &[Vec<f64>]) -> Result<PcaModel, ReduceError> {
    let narr = ydat.len();
    if narr < 2 {
        return Err(ReduceError::TooFewComponents { need: 2, got: narr });
    }
    let nfreq = ydat[0].len();
    number::rows("ydat", ydat, nfreq)?;
    if nfreq < 2 {
        return Err(ReduceError::TooFewPoints {
            region: Region::FitRange,
            need: 2,
            got: nfreq,
        });
    }
    let nf = nfreq as f64;
    let na = narr as f64;

    // ymean over spectra (axis=0); a = ydat - ymean
    let mut mean = vec![0.0; nfreq];
    for row in ydat {
        for (j, &v) in row.iter().enumerate() {
            mean[j] += v;
        }
    }
    for m in &mut mean {
        *m /= na;
    }
    let a: Vec<Vec<f64>> = ydat
        .iter()
        .map(|row| row.iter().zip(&mean).map(|(&v, &m)| v - m).collect())
        .collect();

    // standardize each spectrum (row of `a`) to zero mean / unit population std,
    // then transpose: z has shape (nfreq, narr), z[:, i] is spectrum i.
    // larch: ynorm = (ynorm.T - ynorm.mean(axis=1)) / ynorm.std(axis=1)
    let mut z = DMatrix::<f64>::zeros(nfreq, narr);
    for (i, row) in a.iter().enumerate() {
        let rmean = row.iter().sum::<f64>() / nf;
        let var = row.iter().map(|&v| (v - rmean).powi(2)).sum::<f64>() / nf;
        let rstd = var.sqrt();
        if rstd == 0.0 {
            return Err(ReduceError::NoVariation);
        }
        for (j, &v) in row.iter().enumerate() {
            z[(j, i)] = (v - rmean) / rstd;
        }
    }

    // cov = z.T @ z / narr  (narr x narr), then eigh (ascending eigenvalues)
    let cov = (z.transpose() * &z) / na;
    let (eval_asc, evec_asc) = eigh_ascending(&cov);

    // eigvec = (z @ -evec_ / narr).T  -> row m corresponds to ascending eval m
    let m = (&z * (-&evec_asc)) / na; // (nfreq, narr)
    // reverse to descending eigenvalue order
    let mut eigenvalues = vec![0.0; narr];
    let mut components = vec![vec![0.0; nfreq]; narr];
    for k in 0..narr {
        let src = narr - 1 - k;
        eigenvalues[k] = eval_asc[src];
        for j in 0..nfreq {
            components[k][j] = m[(j, src)];
        }
    }

    let esum: f64 = eigenvalues.iter().sum();
    let variances: Vec<f64> = eigenvalues.iter().map(|&e| e / esum).collect();

    // Malinowski IND statistic. larch's loop seeds `ind=[indval]` on the first
    // iteration and then unconditionally appends, so ind[0] is duplicated and
    // len(ind) == narr.
    let mut ind: Vec<f64> = Vec::new();
    for r in 0..narr - 1 {
        let nr = (narr - r - 1) as f64;
        let suffix: f64 = eigenvalues[r..].iter().sum();
        let indval = (nf * suffix.max(0.0) / nr).sqrt() / nr.powi(2);
        if ind.is_empty() {
            ind.push(indval);
        }
        ind.push(indval);
    }

    // nsig = argmin(ind), first occurrence (matches np.argmin)
    let mut nsig = 0;
    let mut best = ind[0];
    for (i, &v) in ind.iter().enumerate().skip(1) {
        if v < best {
            best = v;
            nsig = i;
        }
    }

    Ok(PcaModel {
        ydat: ydat.to_vec(),
        mean,
        components,
        eigenvalues,
        variances,
        ind,
        nsig,
    })
}

/// `np.linalg.eigh` of a symmetric matrix: eigenvalues ascending, eigenvectors
/// as columns (`nalgebra` `SymmetricEigen` + an explicit ascending sort, since
/// nalgebra does not guarantee the order LAPACK's `syevd` returns).
fn eigh_ascending(cov: &DMatrix<f64>) -> (Vec<f64>, DMatrix<f64>) {
    let n = cov.nrows();
    let se = SymmetricEigen::new(cov.clone());
    let mut idx: Vec<usize> = (0..n).collect();
    idx.sort_by(|&i, &j| se.eigenvalues[i].total_cmp(&se.eigenvalues[j]));
    let evals: Vec<f64> = idx.iter().map(|&i| se.eigenvalues[i]).collect();
    let mut evecs = DMatrix::<f64>::zeros(n, n);
    for (col, &src) in idx.iter().enumerate() {
        evecs.set_column(col, &se.eigenvectors.column(src));
    }
    (evals, evecs)
}

/// `larch.math.pca.pca_fit`.
///
/// Fits `unknown` (already on `model`'s grid) against the first `ncomps`
/// components; with none, the mean alone is the fit. With `rescale`, a
/// non-negative `scale` on the unknown is fitted by least-squares (lmfit
/// `leastsq`, all tolerances `1e-5`) before the final component weights are
/// solved. Fails, as larch does, on a non-finite value, and where numpy's
/// `lstsq` reports no residual for larch's `chi2[0]`: when the components
/// outnumber the points or depend on each other, as all `narr` of them always
/// do once the mean is removed.
pub fn pca_fit(
    unknown: &[f64],
    model: &PcaModel,
    ncomps: usize,
    rescale: bool,
) -> Result<PcaFit, ReduceError> {
    let nfreq = model.mean.len();
    number::paired(&model.mean, ("unknown", unknown))?;
    number::finite(
        "unknown",
        unknown,
        0..nfreq,
        number::squared("a finite number"),
    )?;
    number::whole("mean", &model.mean)?;
    number::rows("components", &model.components, nfreq)?;
    let ncomps = ncomps.min(model.components.len());

    // comps = components[:ncomps].T  -> (nfreq, ncomps)
    let comps = DMatrix::from_fn(nfreq, ncomps, |r, c| model.components[c][r]);
    let mean = DVector::from_row_slice(&model.mean);
    let unk = DVector::from_row_slice(unknown);

    let (scale, gave_up) = if rescale {
        let bounds = Bounds {
            min: 0.0,
            max: f64::INFINITY,
        };
        let resid = |p: &[f64]| -> Vec<f64> {
            let sc = bounds.to_external(p[0]);
            let b = &unk * sc - &mean;
            let w = lstsq(&comps, &b, None).x;
            let yfit = &comps * &w + &mean;
            (&unk * sc - yfit).iter().copied().collect()
        };
        let cfg = LmfitConfig {
            ftol: 1.0e-5,
            xtol: 1.0e-5,
            gtol: 1.0e-5,
            epsfcn: 1.0e-5,
        };
        let seed = [bounds.to_internal(1.0)];
        let result = bounded_leastsq(
            |p| Ok(resid(p)),
            &seed,
            &[bounds],
            &cfg,
            || ReduceError::NonFinite,
        )?;
        let (best, gave_up) = result.search.best().ok_or(ReduceError::NonFinite)?;
        (bounds.to_external(best[0]), gave_up)
    } else {
        (1.0, None)
    };

    let ydat_scaled = &unk * scale;
    let b = &ydat_scaled - &mean;
    let Lstsq {
        x: w,
        rank,
        residuals,
    } = lstsq(&comps, &b, None);
    let chi_square = residuals.ok_or(if nfreq <= ncomps {
        ReduceError::TooFewPoints {
            region: Region::FitRange,
            need: ncomps + 1,
            got: nfreq,
        }
    } else {
        ReduceError::DependentComponents { rank, ncomps }
    })?;
    let yfit = &comps * &w + &mean;
    let misfit = chi_square / ydat_scaled.norm_squared();

    Ok(PcaFit {
        weights: w.iter().copied().collect(),
        yfit: yfit.iter().copied().collect(),
        ydat: ydat_scaled.iter().copied().collect(),
        chi_square,
        data_scale: scale,
        gave_up: gave_up.filter(|_| !exact_fit(misfit)),
    })
}
