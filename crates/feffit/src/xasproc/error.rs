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
    /// The 1 eV grid diffKK transforms on.
    KkGrid,
}

/// Why [`pre_edge`](super::pre_edge), [`find_e0`](super::find_e0),
/// [`autobk`](fn@super::autobk) or the MBACK steps could not reduce a spectrum.
/// larch raises on these inputs; the port reports them instead of panicking.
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
}

impl fmt::Display for Region {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Region::Spectrum => "the spectrum",
            Region::PostEdge => "the normalization range",
            Region::AboveE0 => "the k range above E0",
            Region::KkGrid => "the 1 eV Kramers-Kronig grid",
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
        }
    }
}

impl std::error::Error for ReduceError {}
