//! Reduction orchestration: run the `feffit-rs` engines on a [`XasGroup`] and
//! store every stage back into the group's fields.
//!
//! These are thin adapters over `xasproc`/`xafsft` — the math (and its parity
//! with larch) lives in those crates and is tested there. Here we only wire the
//! engine outputs into the [`XasGroup`] model the GUI and batch drivers share,
//! so a tab can call `normalize` → `autobk` → `xftf` and then plot the fields.

use num_complex::Complex64;

use crate::number::{BadNumber, require};
use crate::xafsft::{FtGrid, Taper, Window, k_window, r_window, xftf, xftr};
use crate::xasproc::e0::resolve_e0;
use crate::xasproc::mathutils::dmude;
use crate::xasproc::{
    AutobkParams, PreEdgeParams, ReduceError, autobk, autobk_delta_chi, energy_rows, pre_edge,
};

use crate::xasdata::group::XasGroup;

impl PreEdgeParams {
    /// These, as set for `g`, with what its normalization found for those on
    /// auto: [`normalize`] with them gives the same again. What it found for a
    /// range that was set may not, being cut to the data and put in order.
    ///
    /// All are as found when `g` was computed by [`normalize`] alone: without
    /// [`reduced_with`](XasGroup::reduced_with) it does not tell what was set.
    pub fn or_found(&self, g: &XasGroup) -> PreEdgeParams {
        let auto = PreEdgeParams {
            nvict: self.nvict,
            npre: self.npre,
            make_flat: self.make_flat,
            ..PreEdgeParams::default()
        };
        let told = g.reduced_with.is_some() || g.nnorm.is_none();
        let set = if told { self } else { &auto };
        // The one found for an end on auto is whichever is not the end set.
        let ends = |set: [Option<f64>; 2], [lo, hi]: [Option<f64>; 2]| match set {
            [Some(a), None] if hi == Some(a) => [Some(a), lo],
            [None, Some(b)] if lo == Some(b) => [hi, Some(b)],
            [a, b] => [a.or(lo), b.or(hi)],
        };
        let [pre1, pre2] = ends([set.pre1, set.pre2], [g.pre1, g.pre2]);
        let [norm1, norm2] = ends([set.norm1, set.norm2], [g.norm1, g.norm2]);
        PreEdgeParams {
            e0: set.e0.or(g.e0),
            step: set.step.or(g.edge_step),
            nnorm: set.nnorm.or(g.nnorm),
            pre1,
            pre2,
            norm1,
            // Below 0 it would count from the data's end.
            norm2: set.norm2.or(norm2.map(|v| v.max(0.0))),
            ..auto
        }
    }
}

/// `v`, of the `rows` of a group of `n`, on all its rows: NaN on the others.
fn on_rows(n: usize, rows: &[usize], v: Vec<f64>) -> Vec<f64> {
    let mut a = vec![f64::NAN; n];
    for (&i, x) in rows.iter().zip(v) {
        a[i] = x;
    }
    a
}

/// Pre-edge subtraction + edge-step normalization.
///
/// Fills `e0`, `edge_step`, `pre_edge`, `post_edge`, `norm`, `flat`, and
/// `dmude`, each on the group's own rows and NaN on a row `pre_edge` drops (a
/// non-finite energy or μ). If `params.e0` is `None`, `pre_edge` finds the edge
/// itself. On failure the group is left untouched.
///
/// A group [`normalized`](XasGroup::normalized) already is its own
/// normalization, as Athena takes one: edge step 1, no pre-edge line, and an
/// E0 set within the data or else found; no fitted ranges are recorded.
pub fn normalize(group: &mut XasGroup, params: &PreEdgeParams) -> Result<(), ReduceError> {
    if group.normalized {
        let e0 = resolve_e0(&group.energy, &group.mu, params.e0)?;
        let n = group.energy.len();
        group.reduced_with = None;
        group.e0 = Some(e0);
        group.edge_step = Some(1.0);
        group.pre1 = None;
        group.pre2 = None;
        group.norm1 = None;
        group.norm2 = None;
        group.nnorm = None;
        group.pre_edge = Some(vec![0.0; n]);
        group.post_edge = Some(vec![1.0; n]);
        group.norm = Some(group.mu.clone());
        group.flat = Some(group.mu.clone());
        let (rows, energy) = energy_rows(&group.energy, &group.mu);
        let mu: Vec<f64> = rows.iter().map(|&i| group.mu[i]).collect();
        group.dmude = Some(on_rows(n, &rows, dmude(&mu, &energy)));
        return Ok(());
    }
    let out = pre_edge(&group.energy, &group.mu, params)?;
    group.reduced_with = None;
    group.e0 = Some(out.e0);
    group.edge_step = Some(out.edge_step);
    // Record the (resolved, e0-relative) pre-edge and normalization ranges and
    // the polynomial order used — provenance for the output header, and what a
    // UI shows for the ranges while they are on "auto".
    group.pre1 = Some(out.pre1);
    group.pre2 = Some(out.pre2);
    group.norm1 = Some(out.norm1);
    group.norm2 = Some(out.norm2);
    group.nnorm = Some(out.nnorm);
    let n = group.energy.len();
    let on_rows = |v| Some(on_rows(n, &out.rows, v));
    group.pre_edge = on_rows(out.pre_edge);
    group.post_edge = on_rows(out.post_edge);
    group.norm = on_rows(out.norm);
    group.flat = on_rows(out.flat);
    group.dmude = on_rows(out.dmude);
    Ok(())
}

/// AUTOBK background removal.
///
/// Fills `bkg`, `k`, `chi`, and (when `err_sigma > 0`) the uncertainty bands
/// `delta_bkg` / `delta_chi`. Missing `ek0`/`edge_step` in `params` default to
/// the group's `e0`/`edge_step` (so call [`normalize`] first), and the values
/// AUTOBK settles on are written back to the group; a group
/// [`normalized`](XasGroup::normalized) already has a step of 1 whatever
/// `params` says. On failure the group is left untouched.
pub fn autobk_group(
    group: &mut XasGroup,
    params: &AutobkParams,
    err_sigma: f64,
) -> Result<(), ReduceError> {
    // t.ppf of a probability of 1 is infinite, which leaves no band.
    require(err_sigma <= 8.0, "err_sigma", "a number up to 8")?;
    let mut p = params.clone();
    if p.ek0.is_none() {
        p.ek0 = group.e0;
    }
    if group.normalized {
        p.edge_step = Some(1.0);
    } else if p.edge_step.is_none() {
        p.edge_step = group.edge_step;
    }

    let out = autobk(&group.energy, &group.mu, &p)?;
    group.reduced_with = None;

    let delta = (err_sigma > 0.0)
        .then(|| autobk_delta_chi(&out, err_sigma))
        .flatten();
    (group.delta_bkg, group.delta_chi) = match delta {
        Some(d) => (Some(d.delta_bkg), Some(d.delta_chi)),
        None => (None, None),
    };

    group.e0 = Some(out.ek0);
    group.edge_step = Some(out.edge_step);
    // Record the rbkg AUTOBK settled on, for the output provenance header.
    group.rbkg = Some(out.rbkg);
    group.bkg_gave_up = out.gave_up;
    group.bkg = Some(out.bkg);
    group.k = Some(out.k);
    group.chi = Some(out.chi);
    Ok(())
}

/// Parameters for the forward Fourier transform `chi(k) → chi(R)`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FtParams {
    /// Window lower bound, Å⁻¹.
    pub kmin: f64,
    /// Window upper bound, Å⁻¹.
    pub kmax: f64,
    /// k-weight applied before transforming.
    pub kweight: i32,
    /// Window taper width, Å⁻¹.
    pub dk: f64,
    /// Window function.
    pub window: Window,
    /// Maximum output R, Å.
    pub rmax_out: f64,
    /// FFT array size.
    pub nfft: usize,
    /// Output k step, Å⁻¹.
    pub kstep: f64,
}

impl Default for FtParams {
    fn default() -> Self {
        Self {
            kmin: 2.0,
            kmax: 12.0,
            kweight: 2,
            dk: 1.0,
            window: Window::Hanning,
            rmax_out: 10.0,
            nfft: 2048,
            kstep: 0.05,
        }
    }
}

impl FtParams {
    /// Refuses a window that lets nothing of a χ(k) over `k` through.
    pub(crate) fn check_window(&self, k: &[f64]) -> Result<(), BadNumber> {
        let range = [self.kmin, self.kmax, self.dk, self.dk];
        let taper = Taper::new(["kmin", "kmax", "dk", "dk2"], range, self.window)?;
        let (k, window) = k_window(k, &taper, FtGrid::new(self.nfft, self.kstep)?);
        taper.lets_through(&k, &window)
    }
}

/// Forward FT of `chi(k)` into `chi(R)`.
///
/// Fills `r`, `chir_mag`, `chir_re`, `chir_im`. Does nothing (returns `false`)
/// if the group has no `k`/`chi` yet — run [`autobk_group`] first — or its
/// `k` grid is empty. Fails, leaving `group` untouched, on parameters no
/// transform can run with.
pub fn xftf_group(group: &mut XasGroup, params: &FtParams) -> Result<bool, BadNumber> {
    let (Some(k @ [_, ..]), Some(chi)) = (group.k.as_deref(), group.chi.as_ref()) else {
        return Ok(false);
    };
    let out = xftf(
        k,
        chi,
        params.kmin,
        params.kmax,
        params.kweight,
        params.dk,
        None,
        params.window,
        params.rmax_out,
        params.nfft,
        Some(params.kstep),
    )?;
    group.reduced_with = None;
    group.r = Some(out.r);
    group.chir_mag = Some(out.chir_mag);
    group.chir_re = Some(out.chir_re);
    group.chir_im = Some(out.chir_im);
    Ok(true)
}

/// Parameters for the reverse Fourier transform `chi(R) → chi(q)` — the
/// Fourier-filtered EXAFS isolated by an R-window (the back-transform of the
/// peaks selected between `rmin` and `rmax`).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct XftrParams {
    /// R-window lower bound, Å.
    pub rmin: f64,
    /// R-window upper bound, Å.
    pub rmax: f64,
    /// R-window taper width, Å.
    pub dr: f64,
    /// R-weight applied before transforming (larch's `rw`; normally 0).
    pub rweight: i32,
    /// Window function.
    pub window: Window,
    /// Maximum output q, Å⁻¹ (larch uses `kmax + 2`).
    pub qmax_out: f64,
    /// FFT array size.
    pub nfft: usize,
}

impl Default for XftrParams {
    fn default() -> Self {
        Self {
            rmin: 1.0,
            rmax: 3.0,
            dr: 0.2,
            rweight: 0,
            window: Window::Hanning,
            qmax_out: 14.0,
            nfft: 2048,
        }
    }
}

impl XftrParams {
    /// Refuses a window that lets nothing of a χ(R) over `r` through.
    pub(crate) fn check_window(&self, r: &[f64]) -> Result<(), BadNumber> {
        FtGrid::of_r(self.nfft, r)?;
        let range = [self.rmin, self.rmax, self.dr, self.dr];
        let taper = Taper::new(["rmin", "rmax", "dr", "dr2"], range, self.window)?;
        let (_, window) = r_window(r, &taper, self.nfft);
        taper.lets_through(r, &window[..r.len().min(self.nfft)])
    }
}

/// Reverse FT of `chi(R)` into the Fourier-filtered `chi(q)`.
///
/// Fills `q`, `chiq_mag`, `chiq_re`, `chiq_im`. Clears them and returns `false`
/// if the group has no `chi(R)` yet — run [`xftf_group`] first — or its R grid
/// has fewer than two points, so no step to transform with. Fails, leaving
/// `group` untouched, on parameters no transform can run with.
pub fn xftr_group(group: &mut XasGroup, params: &XftrParams) -> Result<bool, BadNumber> {
    let (Some(r @ [_, _, ..]), Some(re), Some(im)) = (
        group.r.as_deref(),
        group.chir_re.as_ref(),
        group.chir_im.as_ref(),
    ) else {
        group.reduced_with = None;
        group.q = None;
        group.chiq_mag = None;
        group.chiq_re = None;
        group.chiq_im = None;
        return Ok(false);
    };
    let chir: Vec<Complex64> = re
        .iter()
        .zip(im)
        .map(|(&a, &b)| Complex64::new(a, b))
        .collect();
    let out = xftr(
        r,
        &chir,
        params.rmin,
        params.rmax,
        params.dr,
        None,
        params.rweight,
        params.window,
        params.qmax_out,
        params.nfft,
    )
    .map_err(|e| match e.name {
        "rw" => BadNumber {
            name: "rweight",
            ..e
        },
        _ => e,
    })?;
    group.reduced_with = None;
    group.q = Some(out.q);
    group.chiq_mag = Some(out.chiq_mag);
    group.chiq_re = Some(out.chiq_re);
    group.chiq_im = Some(out.chiq_im);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run whose fit gives no uncertainty leaves no band from an earlier
    /// run beside its χ(k).
    #[test]
    fn a_run_without_uncertainty_drops_the_old_bands() {
        let cf =
            crate::xasdata::ColumnFile::from_text(include_str!("../../tests/data/cu.xmu")).unwrap();
        let (energy, mu) = crate::xasdata::build_mu(
            &cf,
            &crate::xasdata::MuSpec::Raw {
                energy: crate::xasdata::EnergyColumn::guessed(0),
                mu: 1,
            },
            crate::xasdata::MonitorPolicy::AsRecorded,
        )
        .unwrap();
        let mut g = XasGroup::from_mu("cu", energy, mu);
        let pre = PreEdgeParams::default();
        normalize(&mut g, &pre).unwrap();
        g.delta_chi = Some(vec![9.0]);
        g.delta_bkg = Some(vec![9.0]);
        let bk = AutobkParams {
            kmax: Some(1.0),
            kstep: 0.25,
            ..AutobkParams::default()
        };
        autobk_group(&mut g, &bk, 1.0).unwrap();
        assert_eq!((g.delta_chi, g.delta_bkg), (None, None));
    }

    /// A set E0 outside a normalized group's energies is found again, as
    /// for a group normalized here.
    #[test]
    fn a_normalized_groups_e0_outside_its_data_is_found() {
        let energy: Vec<f64> = (0..400).map(|i| 8800.0 + 2.0 * f64::from(i)).collect();
        let mu: Vec<f64> = energy
            .iter()
            .map(|&e| 0.5 + ((e - 8980.0) / 3.0).atan() / std::f64::consts::PI)
            .collect();
        let mut g = XasGroup::from_mu("nor", energy, mu);
        g.normalized = true;
        let found = crate::xasproc::find_e0(&g.energy, &g.mu).unwrap();
        for (set, want) in [(Some(0.0), found), (Some(8990.0), 8990.0)] {
            let p = PreEdgeParams {
                e0: set,
                ..PreEdgeParams::default()
            };
            normalize(&mut g, &p).unwrap();
            assert_eq!(g.e0, Some(want));
        }
    }

    /// A reduce-pipeline round-trip: normalize → autobk → xftf → xftr fills the
    /// q-space fields, and a tight R-window around a single-frequency χ(k) returns
    /// a χ(q) that tracks the input over the windowed k-range (Fourier filtering
    /// passes the band it selects). Uses a pure sinusoid so the test owns its
    /// expectation without a reference file.
    #[test]
    fn xftr_group_fills_q_space_and_filters() {
        // χ(k) = sin(2 R0 k) → a single |χ(R)| peak at R0; window R around it.
        let k: Vec<f64> = (0..=280).map(|i| i as f64 * 0.05).collect();
        let r0 = 2.0;
        let chi: Vec<f64> = k.iter().map(|&kk| (2.0 * r0 * kk).sin()).collect();
        let mut g = XasGroup {
            k: Some(k.clone()),
            chi: Some(chi.clone()),
            ..Default::default()
        };

        let ft = FtParams {
            kmin: 2.0,
            kmax: 12.0,
            kweight: 0,
            dk: 1.0,
            ..FtParams::default()
        };
        assert_eq!(xftf_group(&mut g, &ft), Ok(true));

        let xr = XftrParams {
            rmin: r0 - 0.4,
            rmax: r0 + 0.4,
            dr: 0.2,
            rweight: 0,
            window: Window::Hanning,
            qmax_out: 14.0,
            nfft: 2048,
        };
        assert_eq!(xftr_group(&mut g, &xr), Ok(true));

        let q = g.q.as_ref().expect("q grid filled");
        let chiq_re = g.chiq_re.as_ref().expect("chiq_re filled");
        let chiq_mag = g.chiq_mag.as_ref().expect("chiq_mag filled");
        assert_eq!(q.len(), chiq_re.len());
        assert_eq!(q.len(), chiq_mag.len());
        assert!(q.len() > 100, "q grid should be densely sampled");

        // The filtered χ(q) must carry real signal in the windowed band and be a
        // sinusoid of the same R0 frequency as the input. Compare against the
        // input sin(2 R0 q) where the FT k-window has full weight (k≈6, mid-band)
        // by correlation over the flat-top region.
        let (mut num, mut da, mut db) = (0.0, 0.0, 0.0);
        for (i, &qq) in q.iter().enumerate() {
            if (5.0..=9.0).contains(&qq) {
                let a = chiq_re[i];
                let b = (2.0 * r0 * qq).sin();
                num += a * b;
                da += a * a;
                db += b * b;
            }
        }
        let corr = num / (da.sqrt() * db.sqrt());
        assert!(
            corr > 0.9,
            "filtered χ(q) should track the input sinusoid in-band (corr {corr:.3})"
        );
    }

    /// `xftr_group` is a no-op when χ(R) has not been computed yet.
    #[test]
    fn xftr_group_without_chir_is_a_noop() {
        let mut g = XasGroup::default();
        assert_eq!(xftr_group(&mut g, &XftrParams::default()), Ok(false));
        assert!(g.q.is_none());
    }

    #[test]
    fn a_one_point_r_grid_gives_no_chiq() {
        let k: Vec<f64> = (0..=280).map(|i| i as f64 * 0.05).collect();
        let chi: Vec<f64> = k.iter().map(|&kk| (4.0 * kk).sin()).collect();
        let mut g = XasGroup {
            k: Some(k),
            chi: Some(chi),
            q: Some(vec![0.0, 0.05]),
            ..Default::default()
        };
        let ft = FtParams {
            rmax_out: 0.0,
            ..FtParams::default()
        };
        assert_eq!(xftf_group(&mut g, &ft), Ok(true));
        assert_eq!(g.r.as_ref().map(Vec::len), Some(1));
        assert_eq!(xftr_group(&mut g, &XftrParams::default()), Ok(false));
        assert!(g.q.is_none() && g.chiq_re.is_none());
    }
}
