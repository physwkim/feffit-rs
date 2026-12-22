//! Why a reduction step refused a spectrum.

use std::fmt;

/// The part of a spectrum a reduction step found too short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Region {
    /// The whole spectrum: its finite points, repeats merged.
    Spectrum,
    /// The post-edge normalization range.
    PostEdge,
    /// The points from E0 up to the AUTOBK `kmax`.
    AboveE0,
    /// What AUTOBK fits: the real and imaginary χ(R) below `rbkg`, and the
    /// clamps.
    BelowRbkg,
    /// The 1 eV grid diffKK transforms on.
    KkGrid,
    /// The LCF or PCA fit range, on the reference spectrum's grid.
    FitRange,
}

/// Why a reduction, fitting or interpolation step refused its input. larch
/// raises on these inputs; the port reports them instead of panicking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReduceError {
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
    /// `ncomps` PCA components were chosen but only `rank` of them are
    /// linearly independent over the fit range.
    DependentComponents { rank: usize, ncomps: usize },
    /// The width to smooth by is not above 0, or so large that its line shape
    /// is 0 everywhere.
    SmoothingWidth,
    /// The width, step or range given asks for more than `most` points in
    /// `region`.
    TooManyPoints { region: Region, most: usize },
    /// A step of the grid to lay out is not a number above 0.
    GridStep,
}

impl fmt::Display for Region {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Region::Spectrum => "the spectrum",
            Region::PostEdge => "the normalization range",
            Region::AboveE0 => "the k range above E0",
            Region::BelowRbkg => "the background fit below Rbkg",
            Region::KkGrid => "the 1 eV Kramers-Kronig grid",
            Region::FitRange => "the fit range",
        })
    }
}

impl fmt::Display for ReduceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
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
            ReduceError::DependentComponents { rank, ncomps } => {
                write!(
                    f,
                    "{ncomps} component(s) chosen; only {rank} are independent"
                )
            }
            ReduceError::SmoothingWidth => {
                f.write_str("the smoothing width is not above 0, or is too large")
            }
            ReduceError::GridStep => f.write_str("a grid step is not a number above 0"),
            ReduceError::TooManyPoints { region, most } => {
                write!(
                    f,
                    "the settings ask for more than {most} points in {region}"
                )
            }
        }
    }
}

impl std::error::Error for ReduceError {}
