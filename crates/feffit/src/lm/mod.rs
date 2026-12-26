//! `lm` — a faithful Rust port of MINPACK's `lmdif` (Levenberg-Marquardt least
//! squares with a forward-difference Jacobian), ported from
//! `fortran-lang/minpack`. This is the minimiser `scipy.optimize.leastsq`
//! wraps; `feffit` uses it to fit EXAFS path parameters.
//!
//! ```
//! use feffit::lm::{lmdif, LmConfig};
//! // fit a*exp(b*t) to data with a single exponential
//! let t = [0.0, 1.0, 2.0, 3.0, 4.0];
//! let y = [1.0, 2.0, 4.0, 8.0, 16.0];
//! let res = lmdif(
//!     |p: &[f64]| t.iter().zip(y).map(|(&ti, yi)| p[0] * (p[1] * ti).exp() - yi).collect(),
//!     &[1.0, 0.5],
//!     &LmConfig::default(),
//! );
//! let (best, gave_up) = res.best().expect("a finite residual");
//! assert_eq!(gave_up, None);
//! assert!((best[1] - 2.0_f64.ln()).abs() < 1e-6);
//! ```

mod bounded;
mod linear;
mod lmdif;

pub(crate) use bounded::{Bounds, NoSpread, Spread, bounded_leastsq};
pub(crate) use linear::{Linear, ways};

/// The misfit, Σ residual² over Σ data², up to which a fit matches its data
/// exactly: 1e-7 of them, as a file in single precision rounds them and about
/// as near as a search comes to exact data. No measurement repeats so well.
const EXACT: f64 = 1e-14;

/// Whether a fit with this misfit (see [`EXACT`]) leaves nothing to tell the
/// noise of its data by.
pub(crate) fn exact_fit(misfit: f64) -> bool {
    misfit <= EXACT
}

/// The uncertainty of a value by its `variance` in a fit with this `misfit`,
/// Σ residual² over Σ data². A variance of 0 gives none, as no fitted value is
/// known exactly, nor does a misfit up to 1e-14, which is the data's rounding.
pub fn uncertainty(variance: f64, misfit: f64) -> Option<f64> {
    (misfit > EXACT && variance > 0.0 && variance.is_finite()).then(|| variance.sqrt())
}

pub use lmdif::{LmConfig, LmResult, LmfitConfig, enorm, lmdif, lmfit_leastsq, try_lmdif};
