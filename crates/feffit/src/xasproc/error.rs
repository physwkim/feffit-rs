//! Why a reduction step refused a spectrum.

use std::fmt;

use crate::digits::{given, statistic};
use crate::number::BadNumber;

/// The part of a spectrum a reduction step found too short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Region {
    /// The whole spectrum: its finite points, repeats merged.
    Spectrum,
    /// The range the pre-edge line is fitted over.
    PreEdge,
    /// The post-edge normalization range.
    PostEdge,
    /// The points from E0 up to the AUTOBK `kmax`.
    AboveE0,
    /// The points from E0 up to the AUTOBK `kmax`, one for each spline knot.
    Knots,
    /// What AUTOBK fits: the real and imaginary χ(R) below `rbkg`, and the
    /// clamps.
    BelowRbkg,
    /// The points a smoothing window runs over.
    Smoothing,
    /// The 1 eV grid diffKK transforms on.
    KkGrid,
    /// The 0.02 eV grid the white line is looked for on.
    WhiteLine,
    /// The LCF or PCA fit range, on the reference spectrum's grid.
    FitRange,
    /// The pre-edge and normalization ranges together, which MBACK fits.
    EdgeRanges,
}

/// Why a reduction, fitting or interpolation step refused its input. larch
/// raises on these inputs; the port reports them instead of panicking.
#[derive(Debug, Clone, PartialEq)]
pub enum ReduceError {
    /// The group holds no μ(E), as one of χ(k) alone.
    NoMu,
    /// `region` holds `got` points where the step needs `need`.
    TooFewPoints {
        region: Region,
        need: usize,
        got: usize,
    },
    /// The energies do not increase, even after points closer than the
    /// smallest tolerated step are nudged apart.
    NotIncreasing,
    /// The spectrum holds a NaN or infinite value the step cannot drop.
    NonFinite,
    /// `got` components (LCF standards, PCA training spectra or PCA
    /// components) were given where the step needs `need`.
    TooFewComponents { need: usize, got: usize },
    /// An x array of length `x` was paired with a y array of length `y`.
    LengthMismatch { x: usize, y: usize },
    /// A spectrum is constant over the fit range once the mean spectrum is
    /// removed, so PCA cannot standardize it.
    NoVariation,
    /// The spectrum to fit is 0 over the whole fit range.
    NoSignal,
    /// `ncomps` PCA components were chosen but only `rank` of them are
    /// linearly independent over the fit range.
    DependentComponents { rank: usize, ncomps: usize },
    /// `curve`, a μ(E) or what MBACK matches to it, has no edge at `e0`: the
    /// `step` there is lost in rounding or, for MBACK, down.
    NoEdge {
        curve: &'static str,
        e0: f64,
        step: f64,
        /// What the caller can look at.
        check: &'static str,
    },
    /// MBACK matches f2 to the spectrum only at `scale`, which is not above 0.
    NoMatch { scale: f64 },
    /// The E0 given is not one of a spectrum measured from `from` to `to`.
    E0Outside { e0: f64, from: f64, to: f64 },
    /// A parameter is a number the step cannot compute with.
    BadNumber(BadNumber),
    /// The energies, or the width, step or range given, ask for more than
    /// `most` points in `region`.
    TooManyPoints { region: Region, most: usize },
}

impl fmt::Display for Region {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Region::Spectrum => "the spectrum",
            Region::PreEdge => "the pre-edge range (pre1 to pre2)",
            Region::PostEdge => "the normalization range (norm1 to norm2)",
            Region::AboveE0 => "the k range above E0 (kmin to kmax in steps of kstep)",
            Region::Knots => {
                "the k range (kmin to kmax) for the spline knots rbkg or nknots asks for"
            }
            Region::BelowRbkg => "the background fit below Rbkg",
            Region::Smoothing => {
                "the grid under the smoothing window (sgwindow, or esigma by default)"
            }
            Region::KkGrid => "the 1 eV Kramers-Kronig grid",
            Region::WhiteLine => "the 0.02 eV grid about the white line",
            Region::FitRange => "the fit range",
            Region::EdgeRanges => "what MBACK fits about E0 (pre1 to pre2 and norm1 to norm2)",
        })
    }
}

impl fmt::Display for ReduceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReduceError::NoMu => f.write_str("the group has no μ(E)"),
            ReduceError::TooFewPoints { region, need, got } => {
                write!(f, "{region} has {got} usable point(s); {need} needed")
            }
            ReduceError::NotIncreasing => f.write_str("the energies do not increase"),
            ReduceError::NonFinite => f.write_str("the spectrum has NaN or infinite values"),
            ReduceError::TooFewComponents { need, got } => {
                write!(f, "{got} component(s) given; {need} needed")
            }
            ReduceError::LengthMismatch { x, y } => {
                write!(f, "{x} x values paired with {y} y values")
            }
            ReduceError::NoVariation => {
                f.write_str("a spectrum is constant over the fit range once the mean is removed")
            }
            ReduceError::NoSignal => f.write_str("the spectrum is 0 over the fit range"),
            ReduceError::DependentComponents { rank, ncomps } => {
                write!(
                    f,
                    "{ncomps} component(s) chosen (ncomps); only {rank} are independent"
                )
            }
            ReduceError::NoEdge {
                curve,
                e0,
                step,
                check,
            } => {
                let lost = if *step > 0.0 {
                    ", lost in rounding"
                } else {
                    ""
                };
                let step = statistic(*step, 3);
                write!(
                    f,
                    "{curve} does not step up at E0 = {e0:.1} eV from the pre-edge range (pre1 to \
                     pre2) to the normalization range (norm1 to norm2): its edge step is {step}{lost}; \
                     check {check}"
                )
            }
            ReduceError::NoMatch { scale } => {
                let scale = statistic(*scale, 3);
                write!(
                    f,
                    "f2 matches the spectrum only at a scale of {scale}, which has to be above 0; \
                     check the element, the edge, the sign of μ(E) and the ranges (pre1 to pre2, \
                     norm1 to norm2)"
                )
            }
            ReduceError::E0Outside { e0, from, to } => {
                let [e0, from, to] = [e0, from, to].map(|&e| given(e, format!("{e:.2}")));
                write!(f, "E0 {e0} eV is outside its energies, {from} to {to} eV")
            }
            ReduceError::BadNumber(e) => write!(f, "{e}"),
            ReduceError::TooManyPoints { region, most } => {
                write!(
                    f,
                    "more than {most} points in {region}: the energies lie too far apart or the \
                     step is too small"
                )
            }
        }
    }
}

impl std::error::Error for ReduceError {}

impl From<BadNumber> for ReduceError {
    fn from(e: BadNumber) -> Self {
        ReduceError::BadNumber(e)
    }
}
