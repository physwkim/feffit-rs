//! The EXAFS path sum, a port of `larch.xafs.feffdat.FeffPathGroup._calc_chi`,
//! `path2chi`, and `ff2chi`.

use std::path::Path;
use std::sync::Arc;

use num_complex::Complex64;

use crate::feffdat::constants::{ETOK, SMALL_ENERGY};
use crate::feffdat::interp::{CubicSpline, Interp, interp_linear};
use crate::feffdat::parser::{FeffDatError, FeffDatFile, TABLE, content};
use crate::number::{self, BadNumber, require};
use crate::xafsft::MAX_NFFT;

/// The seven adjustable path parameters (`degen` plus the six refined ones).
///
/// Defaults match `init_path_params`: `degen` from the feff.dat file,
/// `s02 = 1`, everything else `0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathParams {
    pub degen: f64,
    pub s02: f64,
    pub e0: f64,
    pub ei: f64,
    pub deltar: f64,
    pub sigma2: f64,
    pub third: f64,
    pub fourth: f64,
}

impl PathParams {
    /// larch defaults, with `degen` taken from the file's tabulated degeneracy.
    pub fn defaults(file_degen: f64) -> Self {
        PathParams {
            degen: file_degen,
            s02: 1.0,
            e0: 0.0,
            ei: 0.0,
            deltar: 0.0,
            sigma2: 0.0,
            third: 0.0,
            fourth: 0.0,
        }
    }

    pub(crate) fn check(&self) -> Result<(), BadNumber> {
        for (name, v) in [
            ("degen", self.degen),
            ("s02", self.s02),
            ("e0", self.e0),
            ("ei", self.ei),
            ("deltar", self.deltar),
            ("sigma2", self.sigma2),
            ("third", self.third),
            ("fourth", self.fourth),
        ] {
            number::size(name, v)?;
        }
        Ok(())
    }
}

/// How to build the output wavenumber grid.
#[derive(Debug, Clone)]
pub enum KGrid {
    /// Use an explicit k array verbatim.
    Explicit(Vec<f64>),
    /// `k = kstep * arange(int(1.01 + kmax/kstep))`, with
    /// `kmax = min(max(feff.k), kmax_cap.unwrap_or(30))`.
    Step { kstep: f64, kmax_cap: Option<f64> },
}

impl KGrid {
    /// The `ff2chi` / `path2chi` default: `kstep = 0.05`, `kmax` capped by the file.
    pub fn default_step() -> Self {
        KGrid::Step {
            kstep: 0.05,
            kmax_cap: None,
        }
    }

    fn points(&self, file_kmax: f64) -> Result<Vec<f64>, BadNumber> {
        match self {
            KGrid::Explicit(k) => {
                number::whole("k", k)?;
                Ok(k.clone())
            }
            KGrid::Step { kstep, kmax_cap } => {
                number::step("kstep", *kstep)?;
                let cap = kmax_cap.unwrap_or(30.0);
                number::extent("kmax_cap", cap)?;
                let n = (1.01 + cap.min(file_kmax) / kstep).trunc();
                require(
                    n <= MAX_NFFT as f64,
                    "kstep",
                    "a step that lays 1048576 points or fewer",
                )?;
                Ok((0..n as usize).map(|i| kstep * i as f64).collect())
            }
        }
    }
}

/// A Feff path: the parsed file plus its path parameters and cached splines.
#[derive(Debug, Clone)]
pub struct FeffPath {
    feffdat: FeffDatFile,
    file_bytes: Option<Arc<[u8]>>,
    pub params: PathParams,
    pub use_path: bool,

    spline_pha: CubicSpline,
    spline_amp: CubicSpline,
    spline_rep: CubicSpline,
    spline_lam: CubicSpline,

    /// Output wavenumber grid from the last `calc_chi`.
    pub k: Vec<f64>,
    /// Imag part of the complex path sum — i.e. chi(k).
    pub chi: Vec<f64>,
    /// `-real` part of the complex path sum.
    pub chi_imag: Vec<f64>,
}

impl FeffPath {
    /// Read a feff.dat file and wrap it as a path with default parameters.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, FeffDatError> {
        let (name, bytes) = content(path.as_ref())?;
        Self::from_bytes(name, bytes)
    }

    /// The path [`from_path`](Self::from_path) gives of a file called `name`
    /// that holds `bytes`.
    pub fn from_bytes(
        name: impl Into<String>,
        bytes: impl Into<Arc<[u8]>>,
    ) -> Result<Self, FeffDatError> {
        let bytes = bytes.into();
        let feffdat = FeffDatFile::from_bytes(name.into(), &bytes)?;
        Ok(FeffPath {
            file_bytes: Some(bytes),
            ..Self::new(feffdat)?
        })
    }

    /// Build a path from an already-parsed file, with default parameters.
    /// Fails when the file lacks a part of a path.
    pub fn new(feffdat: FeffDatFile) -> Result<Self, FeffDatError> {
        feffdat.check()?;
        let params = PathParams::defaults(feffdat.degen);
        // pre-calculate spline coefficients (larch: create_spline_coefs)
        let spline = |column: &[f64]| {
            CubicSpline::new(&feffdat.k, column).ok_or_else(|| feffdat.lacks(TABLE))
        };
        let spline_pha = spline(&feffdat.pha)?;
        let spline_amp = spline(&feffdat.amp)?;
        let spline_rep = spline(&feffdat.rep)?;
        let spline_lam = spline(&feffdat.lam)?;
        Ok(FeffPath {
            feffdat,
            file_bytes: None,
            params,
            use_path: true,
            spline_pha,
            spline_amp,
            spline_rep,
            spline_lam,
            k: Vec::new(),
            chi: Vec::new(),
            chi_imag: Vec::new(),
        })
    }

    /// The file the path is computed from.
    pub fn feffdat(&self) -> &FeffDatFile {
        &self.feffdat
    }

    /// The bytes of the file it was read from, as they were then; `None` of a
    /// path of no file.
    pub fn file_bytes(&self) -> Option<&Arc<[u8]>> {
        self.file_bytes.as_ref()
    }

    /// Hold `other`'s copy of the file's bytes where that is of the same ones.
    pub fn share_file_bytes(&mut self, other: &Self) {
        if self.file_bytes == other.file_bytes {
            self.file_bytes.clone_from(&other.file_bytes);
        }
    }

    /// Replace the path parameters (builder-style).
    pub fn with_params(mut self, params: PathParams) -> Self {
        self.params = params;
        self
    }

    /// Compute chi(k), writing `self.k`, `self.chi`, `self.chi_imag`, or
    /// leaving them as they are when the parameters give no finite chi(k) or
    /// the path is shorter than 0.05 Å, where larch prints a line instead.
    /// Mirrors `_calc_chi` exactly (the EXAFS equation).
    pub fn calc_chi(&mut self, grid: &KGrid, interp: Interp) -> Result<(), BadNumber> {
        let fdat = &self.feffdat;
        self.params.check()?;
        let k = grid.points(fdat.k_max())?;
        let n = k.len();

        if !self.use_path {
            self.k = k;
            self.chi = vec![0.0; n];
            self.chi_imag = vec![0.0; n];
            return Ok(());
        }

        let reff = fdat.reff;
        require(reff >= 0.05, "reff", "0.05 Å or more")?;
        let p = self.params;

        // e0-shifted energy, with the |e0|~=0 guard.
        let mut en: Vec<f64> = k.iter().map(|kk| kk * kk - p.e0 * ETOK).collect();
        let min_abs = en.iter().fold(f64::INFINITY, |acc, &e| acc.min(e.abs()));
        if min_abs < SMALL_ENERGY {
            for e in en.iter_mut() {
                if e.abs() < 1.5 * SMALL_ENERGY {
                    *e = SMALL_ENERGY;
                }
            }
        }
        // e0-shifted wavenumber q = sign(en) * sqrt(|en|)  (numpy sign: sign(0)=0)
        let q: Vec<f64> = en.iter().map(|&e| npsign(e) * e.abs().sqrt()).collect();

        let mut cchi = vec![Complex64::new(0.0, 0.0); n];
        for i in 0..n {
            let qi = q[i];
            let (pha, amp, rep, lam) = match interp {
                Interp::Linear => (
                    interp_linear(qi, &fdat.k, &fdat.pha),
                    interp_linear(qi, &fdat.k, &fdat.amp),
                    interp_linear(qi, &fdat.k, &fdat.rep),
                    interp_linear(qi, &fdat.k, &fdat.lam),
                ),
                Interp::Cubic => (
                    self.spline_pha.eval(qi),
                    self.spline_amp.eval(qi),
                    self.spline_rep.eval(qi),
                    self.spline_lam.eval(qi),
                ),
            };

            // p = complex wavenumber; pp = p^2
            let base = Complex64::new(rep, 1.0 / lam);
            let pp = base * base + Complex64::new(0.0, p.ei * ETOK);
            let pcx = pp.sqrt();

            // the xafs equation (exponent assembled term by term)
            let term_a = Complex64::new(-2.0 * reff * pcx.im, 0.0);
            let term_b = -2.0 * pp * (Complex64::new(p.sigma2, 0.0) - pp * (p.fourth / 3.0));
            let inner_p =
                Complex64::new(p.deltar - 2.0 * p.sigma2 / reff, 0.0) - pp * (2.0 * p.third / 3.0);
            let imag_arg = Complex64::new(2.0 * qi * reff + pha, 0.0) + 2.0 * pcx * inner_p;
            let expo = term_a + term_b + Complex64::new(0.0, 1.0) * imag_arg;

            let denom = qi * (reff + p.deltar) * (reff + p.deltar);
            let scale = p.degen * p.s02 * amp / denom;
            cchi[i] = expo.exp() * scale;
        }

        // fix the k=0 singularity by linear extrapolation
        if n >= 3 {
            cchi[0] = 2.0 * cchi[1] - cchi[2];
        }
        require(
            cchi.iter().all(|c| c.is_finite()),
            "e0, ei, deltar, sigma2, third or fourth",
            "one that keeps χ(k) finite",
        )?;

        self.k = k;
        self.chi = cchi.iter().map(|c| c.im).collect();
        self.chi_imag = cchi.iter().map(|c| -c.re).collect();
        Ok(())
    }
}

/// numpy `sign`: `sign(0) == 0` (Rust `f64::signum` returns ±1 for zero).
#[inline]
fn npsign(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// Compute chi(k) for a single path (port of `path2chi`).
pub fn path2chi(path: &mut FeffPath, grid: &KGrid, interp: Interp) -> Result<(), BadNumber> {
    path.calc_chi(grid, interp)
}

/// Sum chi(k) over a list of paths on a common grid (port of `ff2chi`), a
/// [`KGrid::Step`] one ending where the shortest table of the paths does;
/// larch sums only paths whose tables end alike. Returns `(k, chi)`.
pub fn ff2chi(
    paths: &mut [FeffPath],
    grid: &KGrid,
    interp: Interp,
) -> Result<(Vec<f64>, Vec<f64>), BadNumber> {
    let Some(end) = paths.iter().map(|p| p.feffdat.k_max()).reduce(f64::min) else {
        grid.points(20.0)?;
        // larch returns a default 0..20 / 401-point zero array
        let k: Vec<f64> = (0..401).map(|i| 20.0 * i as f64 / 400.0).collect();
        let chi = vec![0.0; 401];
        return Ok((k, chi));
    };
    let k = grid.points(end)?;
    let mut chi = vec![0.0; k.len()];
    let common = KGrid::Explicit(k.clone());
    for path in paths {
        path.calc_chi(&common, interp)?;
        for (sum, c) in chi.iter_mut().zip(&path.chi) {
            *sum += c;
        }
    }
    Ok((k, chi))
}
