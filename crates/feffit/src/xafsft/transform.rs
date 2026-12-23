//! XAFS Fourier transforms, a port of `larch.xafs.xafsft`:
//! `xftf_fast`, `xftr_fast`, `xftf_prep`, `xftf`, `xftr`.
//!
//! FFT parity note: larch uses `scipy.fftpack.fft/ifft`; this port uses
//! `rustfft`. Both compute the same unnormalized DFT (forward `exp(-2πi)`),
//! so results agree to FFT round-off (~1e-13), not bit-for-bit. scipy `ifft`
//! is normalized by `1/N`; rustfft's inverse is not, so we divide by `nfft`.

use std::f64::consts::PI;

use num_complex::Complex64;
use rustfft::{FftDirection, FftPlanner};

use crate::linear::{Outside, interp};
use crate::number::{self, BadNumber, require};
use crate::xafsft::window::{Taper, Window, listed, uniform};

pub(crate) const MAX_NFFT: usize = 1 << 20;

/// The grid a transform runs on: `nfft` points, `kstep` apart in k and
/// π/(`kstep`·`nfft`) apart in R. Nothing transforms without one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FtGrid {
    nfft: usize,
    kstep: f64,
}

impl FtGrid {
    pub(crate) fn new(nfft: usize, kstep: f64) -> Result<Self, BadNumber> {
        require(
            (2..=MAX_NFFT).contains(&nfft),
            "nfft",
            "a number of points between 2 and 1048576",
        )?;
        number::step("kstep", kstep)?;
        Ok(Self { nfft, kstep })
    }

    /// The grid whose R points are as far apart as those of `r`.
    pub(crate) fn of_r(nfft: usize, r: &[f64]) -> Result<Self, BadNumber> {
        let rstep = if r.len() < 2 { f64::NAN } else { r[1] - r[0] };
        Self::new(nfft, PI / (rstep * nfft as f64)).map_err(|e| match e.name {
            "kstep" => BadNumber {
                name: "r",
                needs: "a rising grid of two points or more",
                ..e
            },
            _ => e,
        })
    }

    pub(crate) fn nfft(self) -> usize {
        self.nfft
    }

    pub(crate) fn kstep(self) -> f64 {
        self.kstep
    }

    pub(crate) fn rstep(self) -> f64 {
        PI / (self.kstep * self.nfft as f64)
    }

    /// [`xftf_fast`] on this grid.
    pub(crate) fn forward(self, chi: &[Complex64]) -> Vec<Complex64> {
        let buf = dft(chi, self.nfft, FftDirection::Forward);
        let scale = self.kstep / PI.sqrt();
        buf[..self.nfft / 2].iter().map(|c| c * scale).collect()
    }

    /// [`xftr_fast`] on this grid.
    pub(crate) fn reverse(self, chir: &[Complex64]) -> Vec<Complex64> {
        let buf = dft(chir, self.nfft, FftDirection::Inverse);
        // rustfft inverse is unnormalized -> divide by nfft for scipy.ifft parity
        let scale = (4.0 * PI.sqrt() / self.kstep) / self.nfft as f64;
        buf[..self.nfft / 2].iter().map(|c| c * scale).collect()
    }

    /// [`fft_padded`] to twice this grid's points.
    pub(crate) fn fft_doubled(self, input: &[Complex64]) -> Vec<Complex64> {
        dft(input, 2 * self.nfft, FftDirection::Forward)
    }

    /// [`ifft_padded`] to twice this grid's points.
    pub(crate) fn ifft_doubled(self, input: &[Complex64]) -> Vec<Complex64> {
        inverse(input, 2 * self.nfft)
    }
}

/// The unnormalized DFT of `input`, zero-padded or cut to `n` points.
pub(crate) fn dft(input: &[Complex64], n: usize, direction: FftDirection) -> Vec<Complex64> {
    let mut buf = vec![Complex64::new(0.0, 0.0); n];
    let m = input.len().min(n);
    buf[..m].copy_from_slice(&input[..m]);
    FftPlanner::new().plan_fft(n, direction).process(&mut buf);
    buf
}

pub(crate) fn inverse(input: &[Complex64], n: usize) -> Vec<Complex64> {
    let mut buf = dft(input, n, FftDirection::Inverse);
    let inv = 1.0 / n as f64;
    for c in &mut buf {
        *c *= inv;
    }
    buf
}

/// Forward FT of an already-prepared (windowed, k-weighted) array.
/// Returns `(kstep/sqrt(pi)) * fft(zero_pad(chi))[..nfft/2]`.
pub fn xftf_fast(chi: &[Complex64], nfft: usize, kstep: f64) -> Result<Vec<Complex64>, BadNumber> {
    number::whole("chi", chi)?;
    Ok(FtGrid::new(nfft, kstep)?.forward(chi))
}

/// Reverse FT of a complex chi(R). Returns
/// `(4*sqrt(pi)/kstep) * ifft(zero_pad(chir))[..nfft/2]`, where `ifft` is the
/// `1/N`-normalized inverse (matching `scipy.fftpack.ifft`).
pub fn xftr_fast(chir: &[Complex64], nfft: usize, kstep: f64) -> Result<Vec<Complex64>, BadNumber> {
    number::whole("chir", chir)?;
    Ok(FtGrid::new(nfft, kstep)?.reverse(chir))
}

/// Forward DFT with numpy `fft(a, n)` semantics: zero-pad (or truncate) `input`
/// to length `n`, then the unnormalized forward transform (`exp(-2πi)`). Returns
/// all `n` bins; the caller slices what it needs. Used by the Cauchy-wavelet
/// transform, which works on raw (un-XAFS-scaled) FFTs of size `2*nfft`.
pub fn fft_padded(input: &[Complex64], n: usize) -> Result<Vec<Complex64>, BadNumber> {
    number::whole("input", input)?;
    dft_points(n)?;
    Ok(dft(input, n, FftDirection::Forward))
}

/// Inverse DFT with numpy `ifft(a, n)` semantics: zero-pad (or truncate) `input`
/// to length `n`, the inverse transform (`exp(+2πi)`), normalized by `1/n`
/// (rustfft's inverse is unnormalized). Returns all `n` points.
pub fn ifft_padded(input: &[Complex64], n: usize) -> Result<Vec<Complex64>, BadNumber> {
    number::whole("input", input)?;
    dft_points(n)?;
    Ok(inverse(input, n))
}

fn dft_points(n: usize) -> Result<(), BadNumber> {
    require(
        (1..=2 * MAX_NFFT).contains(&n),
        "n",
        "a number of points between 1 and 2097152",
    )
}

/// Build the weighted chi(k) on a uniform grid plus the FT window
/// (`xftf_prep`). Returns `(weighted_chi, win)` on the grid up to the last `k`,
/// or as far as the `nfft` points a transform takes.
#[allow(clippy::too_many_arguments)]
pub fn xftf_prep(
    k: &[f64],
    chi: &[f64],
    kmin: f64,
    kmax: f64,
    kweight: i32,
    dk: f64,
    dk2: Option<f64>,
    window: Window,
    nfft: usize,
    kstep: f64,
) -> Result<(Vec<f64>, Vec<f64>), BadNumber> {
    number::curve(("k", k), ("chi", chi))?;
    let grid = FtGrid::new(nfft, kstep)?;
    let dk2 = dk2.unwrap_or(dk);
    let taper = Taper::new(["kmin", "kmax", "dk", "dk2"], [kmin, kmax, dk, dk2], window)?;
    prepare(k, chi, &taper, kweight, grid)
}

fn prepare(
    k: &[f64],
    chi: &[f64],
    taper: &Taper,
    kweight: i32,
    grid: FtGrid,
) -> Result<(Vec<f64>, Vec<f64>), BadNumber> {
    number::weight("kweight", kweight)?;
    let (at, win) = k_window(k, taper, grid);
    let weighted = (at.iter())
        .map(|&kq| interp(kq, k, chi, Outside::Held) * kq.powi(kweight))
        .collect();
    Ok((weighted, win))
}

/// The points of `grid` up to the last `k`, and the window over them.
pub(crate) fn k_window(
    k: &[f64],
    taper: &Taper,
    FtGrid { nfft, kstep }: FtGrid,
) -> (Vec<f64>, Vec<f64>) {
    let kmaxv = max_of(k);
    let npts = ((1.01 + kmaxv / kstep) as usize).min(nfft);
    // the window's shape depends on the grid it ends on, which reaches kmax + dk2
    let k_max = kmaxv.max(taper.end());
    let nk = (1.01 + k_max / kstep) as usize;
    let at = (0..npts).map(|i| kstep * i as f64).collect();
    (at, taper.over(&uniform(kstep, nk, npts)))
}

/// `nfft` points as far apart as those of `r`, and the window over them.
pub(crate) fn r_window(r: &[f64], taper: &Taper, nfft: usize) -> (Vec<f64>, Vec<f64>) {
    let rstep = r[1] - r[0];
    let at: Vec<f64> = (0..nfft).map(|i| rstep * i as f64).collect();
    let win = taper.over(&listed(&at));
    (at, win)
}

/// Output of a forward transform `xftf`.
#[derive(Debug, Clone)]
pub struct XftfOut {
    pub kwin: Vec<f64>,
    pub r: Vec<f64>,
    pub chir: Vec<Complex64>,
    pub chir_mag: Vec<f64>,
    pub chir_re: Vec<f64>,
    pub chir_im: Vec<f64>,
}

/// Full forward XAFS Fourier transform chi(k) -> chi(R) (`xftf`).
#[allow(clippy::too_many_arguments)]
pub fn xftf(
    k: &[f64],
    chi: &[f64],
    kmin: f64,
    kmax: f64,
    kweight: i32,
    dk: f64,
    dk2: Option<f64>,
    window: Window,
    rmax_out: f64,
    nfft: usize,
    kstep: Option<f64>,
) -> Result<XftfOut, BadNumber> {
    number::curve(("k", k), ("chi", chi))?;
    let kstep = match (kstep, k) {
        (Some(kstep), _) => kstep,
        (None, [first, second, ..]) => second - first,
        (None, _) => f64::NAN,
    };
    let grid = FtGrid::new(nfft, kstep)?;
    number::extent("rmax_out", rmax_out)?;
    let taper = Taper::new(
        ["kmin", "kmax", "dk", "dk2"],
        [kmin, kmax, dk, dk2.unwrap_or(dk)],
        window,
    )?;
    let (cchi, win) = prepare(k, chi, &taper, kweight, grid)?;
    let weighted: Vec<Complex64> = cchi
        .iter()
        .zip(&win)
        .map(|(&c, &w)| Complex64::new(c * w, 0.0))
        .collect();
    let out = grid.forward(&weighted);

    let rstep = grid.rstep();
    let irmax = ((nfft as f64 / 2.0).min(1.01 + rmax_out / rstep)) as usize;
    let r: Vec<f64> = (0..irmax).map(|i| rstep * i as f64).collect();
    let chir: Vec<Complex64> = out[..irmax].to_vec();
    let chir_mag = chir.iter().map(|c| c.norm()).collect();
    let chir_re = chir.iter().map(|c| c.re).collect();
    let chir_im = chir.iter().map(|c| c.im).collect();
    let kwin_len = win.len().min(chi.len());
    Ok(XftfOut {
        kwin: win[..kwin_len].to_vec(),
        r,
        chir,
        chir_mag,
        chir_re,
        chir_im,
    })
}

/// Output of a reverse transform `xftr`.
#[derive(Debug, Clone)]
pub struct XftrOut {
    pub rwin: Vec<f64>,
    pub q: Vec<f64>,
    pub chiq: Vec<Complex64>,
    pub chiq_mag: Vec<f64>,
    pub chiq_re: Vec<f64>,
    pub chiq_im: Vec<f64>,
}

/// Full reverse XAFS Fourier transform chi(R) -> chi(q) (`xftr`).
///
/// `chir` is taken as complex (larch's `complex128` branch), so `scale = 0.5`.
#[allow(clippy::too_many_arguments)]
pub fn xftr(
    r: &[f64],
    chir: &[Complex64],
    rmin: f64,
    rmax: f64,
    dr: f64,
    dr2: Option<f64>,
    rw: i32,
    window: Window,
    qmax_out: f64,
    nfft: usize,
) -> Result<XftrOut, BadNumber> {
    number::whole("r", r)?;
    number::whole("chir", chir)?;
    let grid = FtGrid::of_r(nfft, r)?;
    let kstep = grid.kstep();
    number::extent("qmax_out", qmax_out)?;
    number::weight("rw", rw)?;
    let taper = Taper::new(
        ["rmin", "rmax", "dr", "dr2"],
        [rmin, rmax, dr, dr2.unwrap_or(dr)],
        window,
    )?;
    let scale = 0.5; // complex chir branch

    let (r_, win) = r_window(r, &taper, nfft);

    let m = chir.len().min(nfft);
    let prepped: Vec<Complex64> = (0..nfft)
        .map(|i| {
            if i < m {
                chir[i] * win[i] * r_[i].powi(rw)
            } else {
                Complex64::new(0.0, 0.0)
            }
        })
        .collect();
    let raw = grid.reverse(&prepped);
    let out: Vec<Complex64> = raw.iter().map(|c| c * scale).collect();

    let nq = (1.05 + qmax_out / kstep).trunc();
    let nkpts = (nq as usize).min(out.len());
    let last = nq - 1.0;
    let q: Vec<f64> = (0..nkpts)
        .map(|i| {
            if (1.0..1e15).contains(&last) {
                qmax_out * i as f64 / last
            } else {
                kstep * i as f64
            }
        })
        .collect();

    let chiq = out[..nkpts].to_vec();
    let chiq_mag = chiq.iter().map(|c| c.norm()).collect();
    let chiq_re = chiq.iter().map(|c| c.re).collect();
    let chiq_im = chiq.iter().map(|c| c.im).collect();
    let rwin_len = win.len().min(chir.len());
    Ok(XftrOut {
        rwin: win[..rwin_len].to_vec(),
        q,
        chiq,
        chiq_mag,
        chiq_re,
        chiq_im,
    })
}

fn max_of(x: &[f64]) -> f64 {
    x.iter().copied().fold(f64::NEG_INFINITY, f64::max)
}
