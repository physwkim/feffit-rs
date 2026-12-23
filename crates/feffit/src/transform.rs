//! The feffit FT configuration, a port of `larch.xafs.feffit.TransformGroup`.
//!
//! Holds the k- and R-space transform parameters and the cached window arrays,
//! and provides the internal `fftf` (forward) / `fftr` (reverse) transforms used
//! to build the fit residual. The FFT kernels come from `xafsft`
//! (`xftf_fast` / `xftr_fast`), so this layer only owns the windowing and
//! k-weighting that larch's `TransformGroup.fftf`/`fftr` apply before the FFT.

use std::f64::consts::PI;

use crate::number::{self, BadNumber, require};
use crate::xafsft::{FtGrid, Taper, Window, listed};
use num_complex::Complex64;

/// Which space the fit residual is evaluated in (larch `fitspace`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitSpace {
    /// fit in k-space (`'k'`).
    K,
    /// fit in R-space (`'r'`) — the larch default.
    R,
    /// fit in back-transformed q-space (`'q'`).
    Q,
    /// fit in the Cauchy-wavelet transform (`'w'`).
    W,
}

impl FitSpace {
    /// Whether a fit at `kweight` reads the data through the k window: larch
    /// takes χ(k) as it is for a wavelet at k-weight 0.
    pub(crate) fn reads_k_window(self, kweight: i32) -> bool {
        match self {
            FitSpace::K => false,
            FitSpace::R | FitSpace::Q => true,
            FitSpace::W => kweight != 0,
        }
    }
}

/// FT parameters plus cached k/R windows (`TransformGroup`). The windows are
/// built from the parameters, so a change of one is a new transform.
#[derive(Debug, Clone)]
pub struct Transform {
    grid: FtGrid,
    k_taper: Taper,
    kweight: Vec<i32>,
    /// The R window's range, from `max(rbkg, rmin)`.
    r_taper: Taper,
    rmin: f64,
    rbkg: f64,
    fitspace: FitSpace,

    /// `kstep * arange(nfft)` — the full FFT-grid k array.
    k_: Vec<f64>,
    kwin: Vec<f64>,
    rwin: Vec<f64>,
}

impl Transform {
    /// Construct a transform; the k/R windows are built eagerly (they depend
    /// only on the FT parameters, not on the data, exactly as larch caches them).
    ///
    /// `kweight` is the k-weight(s) the fit is evaluated at. larch's is either
    /// a scalar or a list; this port takes a list, of at least one. When more
    /// than one is given the residual is the per-k-weight residuals
    /// concatenated, exactly larch's list-valued `kweight`
    /// (`FeffitDataSet._residual`).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        kmin: f64,
        kmax: f64,
        kweight: Vec<i32>,
        dk: f64,
        dk2: Option<f64>,
        window: Window,
        nfft: usize,
        kstep: f64,
        rmin: f64,
        rmax: f64,
        dr: f64,
        dr2: Option<f64>,
        rwindow: Window,
        rbkg: f64,
        fitspace: FitSpace,
    ) -> Result<Self, BadNumber> {
        let grid = FtGrid::new(nfft, kstep)?;
        require(!kweight.is_empty(), "kweight", "one k-weight or more")?;
        for &kw in &kweight {
            number::weight("kweight", kw)?;
        }
        for (name, v) in [
            ("kmin", kmin),
            ("kmax", kmax),
            ("rmin", rmin),
            ("rmax", rmax),
            ("rbkg", rbkg),
        ] {
            number::size(name, v)?;
        }
        require(
            kmin <= kstep * (nfft - 1) as f64,
            "kmin",
            "on the k grid, which ends at kstep·(nfft - 1)",
        )?;
        require(
            kmax >= 0.0 && kmax - kmin >= 0.999 * kstep,
            "kmax",
            "0 or more, and a kstep or more above kmin",
        )?;
        let k_taper = Taper::new(
            ["kmin", "kmax", "dk", "dk2"],
            [kmin, kmax, dk, dk2.unwrap_or(dk)],
            window,
        )?;
        let r_taper = Taper::new(
            ["rmin", "rmax", "dr", "dr2"],
            [rbkg.max(rmin), rmax, dr, dr2.unwrap_or(dr)],
            rwindow,
        )?;
        let k_: Vec<f64> = (0..nfft).map(|i| kstep * i as f64).collect();
        // larch builds the k window on the whole of self.k_.
        let kwin = k_taper.over(&listed(&k_));
        let transform = Transform {
            grid,
            k_taper,
            kweight,
            r_taper,
            rmin,
            rbkg,
            fitspace,
            k_,
            kwin,
            rwin: r_window(grid, &r_taper),
        };
        if fitspace == FitSpace::W {
            transform.wavelet_fits()?;
        }
        Ok(transform)
    }

    /// larch's default transform: kmin=0, kmax=20, kweight=2, dk=4, kaiser k-win;
    /// rmin=0, rmax=10, dr=0, hanning R-win; nfft=2048, kstep=0.05, fit in R.
    pub fn defaults() -> Self {
        Transform::new(
            0.0,
            20.0,
            vec![2],
            4.0,
            None,
            Window::Kaiser,
            2048,
            0.05,
            0.0,
            10.0,
            0.0,
            None,
            Window::Hanning,
            0.0,
            FitSpace::R,
        )
        .expect("larch's defaults lay a grid")
    }

    pub fn kmin(&self) -> f64 {
        self.k_taper.xmin
    }

    pub fn kmax(&self) -> f64 {
        self.k_taper.xmax
    }

    pub fn kweight(&self) -> &[i32] {
        &self.kweight
    }

    pub fn dk(&self) -> f64 {
        self.k_taper.dx
    }

    pub fn dk2(&self) -> f64 {
        self.k_taper.dx2
    }

    pub fn window(&self) -> Window {
        self.k_taper.window
    }

    pub fn nfft(&self) -> usize {
        self.grid.nfft()
    }

    pub fn kstep(&self) -> f64 {
        self.grid.kstep()
    }

    pub fn rmin(&self) -> f64 {
        self.rmin
    }

    pub fn rmax(&self) -> f64 {
        self.r_taper.xmax
    }

    pub fn dr(&self) -> f64 {
        self.r_taper.dx
    }

    pub fn dr2(&self) -> f64 {
        self.r_taper.dx2
    }

    pub fn rwindow(&self) -> Window {
        self.r_taper.window
    }

    pub fn rbkg(&self) -> f64 {
        self.rbkg
    }

    pub fn fitspace(&self) -> FitSpace {
        self.fitspace
    }

    /// `rstep = pi / (kstep * nfft)`.
    pub fn rstep(&self) -> f64 {
        self.grid.rstep()
    }

    /// Apply larch's `refine_bkg` transform adjustments (`prepare_fit`):
    /// `rbkg = max(rbkg, rmin)`, then `rmin = rstep`, so the low-R region (where
    /// the refined background lives) enters the R-space residual. The R-window
    /// is rebuilt with the new `xmin = max(rbkg, rmin)`, matching larch building
    /// `rwin` lazily *after* the mutation.
    pub fn enable_refine_bkg(&mut self) {
        self.rbkg = self.rbkg.max(self.rmin);
        self.rmin = self.rstep();
        self.r_taper.xmin = self.rbkg.max(self.rmin);
        self.rwin = r_window(self.grid, &self.r_taper);
    }

    /// The full FFT-grid k array (`kstep * arange(nfft)`).
    pub fn k_grid(&self) -> &[f64] {
        &self.k_
    }

    /// The cached k-window over the full FFT grid.
    pub fn kwin(&self) -> &[f64] {
        &self.kwin
    }

    /// The cached R-window over the full FFT grid.
    pub fn rwin(&self) -> &[f64] {
        &self.rwin
    }

    /// Whether the k window lets some of the first `n` points through.
    pub(crate) fn check_k_window(&self, n: usize) -> Result<(), BadNumber> {
        self.k_taper.lets_through(&self.k_[..n], &self.kwin[..n])
    }

    /// Whether the R window lets some of the first `n` points of χ(R) through.
    pub(crate) fn check_r_window(&self, n: usize) -> Result<(), BadNumber> {
        self.r_taper
            .lets_through(&r_grid(self.grid)[..n], &self.rwin[..n])
    }

    /// Forward FT of `chi` (on the `k_` grid), windowed and k-weighted:
    /// `xftf_fast(chi * kwin * k_**kweight)`. Port of `TransformGroup.fftf`.
    pub fn fftf(&self, chi: &[f64], kweight: i32) -> Result<Vec<Complex64>, BadNumber> {
        number::whole("chi", chi)?;
        number::weight("kweight", kweight)?;
        Ok(self.forward(chi, kweight))
    }

    /// [`fftf`](Self::fftf) at one of the transform's own k-weights.
    pub(crate) fn forward(&self, chi: &[f64], kweight: i32) -> Vec<Complex64> {
        let m = chi.len().min(self.k_.len());
        let cx: Vec<Complex64> = (0..m)
            .map(|i| Complex64::new(chi[i] * self.kwin[i] * self.k_[i].powi(kweight), 0.0))
            .collect();
        self.grid.forward(&cx)
    }

    /// Reverse FT of `chir`, windowed by the R-window: `xftr_fast(chir * rwin)`.
    /// Port of `TransformGroup.fftr`.
    pub fn fftr(&self, chir: &[Complex64]) -> Result<Vec<Complex64>, BadNumber> {
        number::whole("chir", chir)?;
        Ok(self.reverse(chir))
    }

    /// [`fftr`](Self::fftr) of a χ(R) that [`forward`](Self::forward) gave.
    pub(crate) fn reverse(&self, chir: &[Complex64]) -> Vec<Complex64> {
        let m = chir.len().min(self.rwin.len());
        let cx: Vec<Complex64> = (0..m).map(|i| chir[i] * self.rwin[i]).collect();
        self.grid.reverse(&cx)
    }

    /// The Cauchy-wavelet transform of `chi`, restricted to the fit's
    /// (R, k) window. Port of `TransformGroup.cwt`.
    ///
    /// Returns the complex wavelet on the masked region as a flat row-major
    /// (R outer, k inner) buffer of length `nrows * ncols`, paired with `ncols`
    /// so the caller can recover the 2-D shape. Only the rows/cols inside the
    /// `[rmin, rmax) × [kmin, kmax)` mask are computed (larch zeroes the rest
    /// with `_cauchymask` and then slices to exactly this region).
    pub fn cwt(&self, chi: &[f64], kweight: i32) -> Result<(Vec<Complex64>, usize), BadNumber> {
        number::whole("chi", chi)?;
        number::weight("kweight", kweight)?;
        self.wavelet_fits()?;
        Ok(self.wavelet(chi, kweight))
    }

    fn wavelet_fits(&self) -> Result<(), BadNumber> {
        let nfft = self.nfft() as f64;
        let orders = self.rmax() / self.rstep();
        require(
            orders <= nfft && orders.min(nfft / 2.0) * 2.0 * nfft <= (1u32 << 26) as f64,
            "rmax",
            "one whose wavelet takes 2^26 points or fewer (2·nfft for each step of R)",
        )
    }

    /// [`cwt`](Self::cwt) at one of the transform's own k-weights.
    pub(crate) fn wavelet(&self, chi: &[f64], kweight: i32) -> (Vec<Complex64>, usize) {
        let nkpts = chi.len().min(self.k_.len());
        let nfft = self.nfft();
        let kstep = self.kstep();
        let rstep = self.rstep();

        let weighted: Vec<f64> = if FitSpace::W.reads_k_window(kweight) {
            (0..nkpts)
                .map(|i| chi[i] * self.kwin[i] * self.k_[i].powi(kweight))
                .collect()
        } else {
            chi.to_vec()
        };

        // chix: length nfft/2, zero-padded, then FFT to length 2*nfft, keep [:nfft]
        let half = nfft / 2;
        let m = nkpts.min(half);
        let chix: Vec<Complex64> = (0..half)
            .map(|i| {
                if i < m {
                    Complex64::new(weighted[i], 0.0)
                } else {
                    Complex64::new(0.0, 0.0)
                }
            })
            .collect();
        let ffchi_full = self.grid.fft_doubled(&chix);
        let ffchi = &ffchi_full[..nfft];

        // nrpts is the FULL R-grid count: it enters the Cauchy filter (the wavelet
        // order) and the normalisation, independent of which rows we keep.
        let nrpts = (self.rmax() / rstep).round() as usize;
        let omega: Vec<f64> = (0..nfft)
            .map(|j| PI * j as f64 / (kstep * nfft as f64))
            .collect();
        // cauchy_sum = log(2π) - log(nrpts!) = log(2π) - Σ_{j=1..nrpts} log(j)
        let log_fact: f64 = (1..=nrpts).map(|j| (j as f64).ln()).sum();
        let cauchy_sum = (2.0 * PI).ln() - log_fact;

        // mask / slice bounds (larch make_cwt_arrays); int() truncates toward 0
        let nfft_half = nfft as f64 / 2.0;
        let ikmin = (0.0f64.max(0.01 + self.kmin() / kstep)) as usize;
        let ikmax = ((nfft_half.min(0.01 + self.kmax() / kstep)) as usize).min(nkpts);
        let irmin = (0.0f64.max(0.01 + self.rmin / rstep)) as usize;
        let irmax = (nfft_half.min(0.01 + self.rmax() / rstep)) as usize;
        let ncols = ikmax.saturating_sub(ikmin);
        if ncols == 0 {
            return (Vec::new(), 0);
        }

        let mut out = Vec::with_capacity(irmax.saturating_sub(irmin) * ncols);
        for i in irmin..irmax {
            // r[0] is forced to 1e-19 in larch to avoid a divide-by-zero in alpha
            let r_i = if i == 0 { 1.0e-19 } else { rstep * i as f64 };
            let alpha = nrpts as f64 / (2.0 * r_i);
            let prod: Vec<Complex64> = (0..nfft)
                .map(|j| {
                    let aom = alpha * omega[j];
                    // omega[0]=0 -> ln(0)=-inf -> exp=0, matching numpy
                    let filt = cauchy_sum + nrpts as f64 * aom.ln() - aom;
                    ffchi[j] * filt.exp()
                })
                .collect();
            let row = self.grid.ifft_doubled(&prod);
            out.extend_from_slice(&row[ikmin..ikmax]);
        }
        (out, ncols)
    }
}

fn r_grid(grid: FtGrid) -> Vec<f64> {
    (0..grid.nfft()).map(|i| grid.rstep() * i as f64).collect()
}

fn r_window(grid: FtGrid, taper: &Taper) -> Vec<f64> {
    taper.over(&listed(&r_grid(grid)))
}
