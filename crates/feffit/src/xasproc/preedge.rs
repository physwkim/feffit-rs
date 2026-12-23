//! Pre-edge subtraction and normalization — port of `larch.xafs.pre_edge`
//! (`preedge` core + the `pre_edge` group wrapper).
//!
//! Steps: find `E0` (if not given), fit a line (or constant) to the pre-edge
//! region of `mu*E^nvict`, fit a polynomial to the post-edge region, take the
//! extrapolated jump at `E0` as the edge step, and normalize. The wrapper adds
//! the flattened spectrum and the first/second derivatives.

use crate::number::{self, BadNumber, require};
use crate::xasproc::e0::resolve_e0;
use crate::xasproc::error::{ReduceError, Region};
use crate::xasproc::mathutils::{
    gradient, index_nearest, index_of, polyfit, py_slice, remove_dups, remove_nans2,
};

const TINY_ENERGY: f64 = 0.00050;
const MAX_NNORM: usize = 5;

/// Round half to even (Python `round` / `numpy.round` semantics), used by
/// larch's `5.0*round(.../5.0)` range snapping.
fn round_half_even(x: f64) -> f64 {
    let f = x.floor();
    let diff = x - f;
    if diff < 0.5 {
        f
    } else if diff > 0.5 {
        f + 1.0
    } else if (f as i64) % 2 == 0 {
        f
    } else {
        f + 1.0
    }
}

/// Tunable inputs to [`pre_edge`]; `None` reproduces larch's auto-defaults.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PreEdgeParams {
    pub e0: Option<f64>,
    pub step: Option<f64>,
    pub nnorm: Option<usize>,
    pub nvict: i32,
    pub npre: i32,
    pub pre1: Option<f64>,
    pub pre2: Option<f64>,
    pub norm1: Option<f64>,
    pub norm2: Option<f64>,
    pub make_flat: bool,
}

impl Default for PreEdgeParams {
    /// larch's `pre_edge` defaults: a linear pre-edge (`npre=1`) and a flattened
    /// post-edge (`make_flat=true`); `E0`/step/ranges/`nnorm` auto-chosen.
    ///
    /// `npre`/`make_flat` are deliberately *not* the all-zero/false values a
    /// `derive(Default)` would give — those produce a constant pre-edge and skip
    /// flattening (`flat == norm`), silently diverging from larch. This is the
    /// single canonical constructor so no call site can pick the non-larch one.
    fn default() -> Self {
        PreEdgeParams {
            e0: None,
            step: None,
            nnorm: None,
            nvict: 0,
            npre: 1,
            pre1: None,
            pre2: None,
            norm1: None,
            norm2: None,
            make_flat: true,
        }
    }
}

impl PreEdgeParams {
    fn check(&self) -> Result<(), BadNumber> {
        check_edge(self.e0, self.pre1, self.pre2, self.norm1, self.norm2)?;
        if let Some(step) = self.step {
            number::divisor("step", step)?;
        }
        require(
            (-10..=10).contains(&self.nvict),
            "nvict",
            "a whole number between -10 and 10",
        )
    }
}

/// The edge energy and fit ranges of any normalization. An E0 past the data
/// is one it finds itself.
pub(crate) fn check_edge(
    e0: Option<f64>,
    pre1: Option<f64>,
    pre2: Option<f64>,
    norm1: Option<f64>,
    norm2: Option<f64>,
) -> Result<(), BadNumber> {
    if let Some(e0) = e0 {
        number::end("e0", e0)?;
    }
    for (name, v) in [
        ("pre1", pre1),
        ("pre2", pre2),
        ("norm1", norm1),
        ("norm2", norm2),
    ] {
        if let Some(v) = v {
            number::size(name, v)?;
        }
    }
    Ok(())
}

/// Output of [`pre_edge`], on the cleaned (sorted, deduped) energy grid.
#[derive(Debug, Clone)]
pub struct PreEdge {
    pub energy: Vec<f64>,
    /// The input row each output point comes from: rows with a non-finite
    /// energy or μ are dropped, and the rest put in energy order.
    pub rows: Vec<usize>,
    pub e0: f64,
    pub edge_step: f64,
    pub norm: Vec<f64>,
    pub flat: Vec<f64>,
    pub pre_edge: Vec<f64>,
    pub post_edge: Vec<f64>,
    pub dmude: Vec<f64>,
    pub d2mude: Vec<f64>,
    pub norm_coefs: Vec<f64>,
    pub precoefs: [f64; 2],
    pub nvict: i32,
    pub nnorm: usize,
    pub norm1: f64,
    pub norm2: f64,
    pub pre1: f64,
    pub pre2: f64,
}

/// Result of the inner `preedge` (no flattening / derivatives).
pub(crate) struct PreedgeCore {
    pub(crate) energy: Vec<f64>,
    pub(crate) e0: f64,
    pub(crate) ie0: usize,
    pub(crate) edge_step: f64,
    pub(crate) norm: Vec<f64>,
    pub(crate) pre_edge: Vec<f64>,
    pub(crate) post_edge: Vec<f64>,
    pub(crate) norm_coefs: Vec<f64>,
    pub(crate) precoefs: [f64; 2],
    pub(crate) nvict: i32,
    pub(crate) nnorm: usize,
    pub(crate) norm1: f64,
    pub(crate) norm2: f64,
    pub(crate) pre1: f64,
    pub(crate) pre2: f64,
}

/// The rows [`pre_edge`] reduces, as [`PreEdge::rows`] gives them: those with a
/// finite energy and `y`, in energy order (ties kept in row order). Returns them
/// with their energies, repeats nudged apart as larch's `remove_dups` does.
pub fn energy_rows(energy: &[f64], y: &[f64]) -> (Vec<usize>, Vec<f64>) {
    let mut rows: Vec<usize> = (0..energy.len().min(y.len()))
        .filter(|&i| energy[i].is_finite() && y[i].is_finite())
        .collect();
    rows.sort_by(|&i, &j| energy[i].total_cmp(&energy[j]));
    let e: Vec<f64> = rows.iter().map(|&i| energy[i]).collect();
    (rows, remove_dups(&e, TINY_ENERGY))
}

/// larch's normalization range, relative to E0, for data reaching `above`
/// eV past E0: `norm1` and `norm2` as given, each on "auto" when `None`.
///
/// Fails on a number it cannot compute with, which the error names.
pub fn norm_range(
    above: f64,
    norm1: Option<f64>,
    norm2: Option<f64>,
) -> Result<(f64, f64), BadNumber> {
    number::size("above", above)?;
    check_edge(None, None, None, norm1, norm2)?;
    let mut norm2 = norm2.unwrap_or_else(|| 5.0 * round_half_even(above / 5.0));
    if norm2 < 0.0 {
        norm2 = above - norm2;
    }
    norm2 = norm2.min(above);
    let mut norm1 = norm1.unwrap_or_else(|| 25.0_f64.min(5.0 * round_half_even(norm2 / 15.0)));
    if norm1 > norm2 {
        std::mem::swap(&mut norm1, &mut norm2);
    }
    Ok((norm1.min(norm2 - 2.0), norm2))
}

/// A curve that has to have an edge at E0, and what to check where it does not.
pub(crate) type Curve = (&'static str, &'static str);
pub(crate) const MU: Curve = ("μ(E)", "E0 and the ranges");

pub(crate) fn no_edge((curve, check): Curve, e0: f64, step: f64) -> ReduceError {
    ReduceError::NoEdge {
        curve,
        e0,
        step,
        check,
    }
}

/// The size of the `step`, up or down, found by a fit to `y` with `weights`;
/// fails on one lost in the rounding of the points with a weight, for which larch
/// puts 1e-12.
pub(crate) fn require_step(
    curve: Curve,
    y: &[f64],
    weights: &[f64],
    e0: f64,
    step: f64,
) -> Result<f64, ReduceError> {
    let fitted = y.iter().zip(weights).filter(|(_, w)| **w > 0.0);
    let top = fitted.fold(0.0f64, |m, (v, _)| m.max(v.abs()));
    let size = step.abs();
    if size > 1.0e-12 && size > 1.0e-9 * top {
        Ok(size)
    } else {
        Err(no_edge(curve, e0, step))
    }
}

/// `larch.xafs.pre_edge.preedge`: the pure-numeric pre/post-edge fit.
pub(crate) fn preedge_core(
    curve: Curve,
    energy_in: &[f64],
    mu_in: &[f64],
    p: &PreEdgeParams,
) -> Result<PreedgeCore, ReduceError> {
    p.check()?;
    let (energy, mu) = remove_nans2(energy_in, mu_in);
    let energy = remove_dups(&energy, TINY_ENERGY);
    let n = energy.len();

    let e0 = resolve_e0(&energy, &mu, p.e0)?;
    let ie0 = index_nearest(&energy, e0);

    let emin = energy.iter().cloned().fold(f64::INFINITY, f64::min);
    let emax = energy.iter().cloned().fold(f64::NEG_INFINITY, f64::max);

    // pre-edge range
    let mut pre1 = p.pre1.unwrap_or_else(|| {
        if ie0 > 20 {
            5.0 * round_half_even((energy[1] - e0) / 5.0)
        } else {
            2.0 * round_half_even((energy[1] - e0) / 2.0)
        }
    });
    pre1 = pre1.max(emin - e0);
    let mut pre2 = p.pre2.unwrap_or(0.5 * pre1);
    if pre1 > pre2 {
        std::mem::swap(&mut pre1, &mut pre2);
    }

    let e_shift: Vec<f64> = energy.iter().map(|&e| e - e0).collect();
    let ipre1 = index_of(&e_shift, pre1);
    let ipre2 = index_of(&e_shift, pre2);
    let mut nvict = p.nvict;
    let mut npre = p.npre;
    if (ipre2 as i64 - ipre1 as i64) < 3 {
        nvict = 0;
        npre = 0;
    }

    let (norm1, norm2) = norm_range(emax - e0, p.norm1, p.norm2)?;

    let mut nnorm = match p.nnorm {
        Some(v) => v,
        None if norm2 - norm1 < 30.0 => 0,
        None if norm2 - norm1 < 300.0 => 1,
        None => 2,
    };
    nnorm = nnorm.min(MAX_NNORM);

    // ---- pre-edge fit ----
    // The indices are larch's Python ints, sliced by Python's rules.
    let n_i = n as i64;
    let mut p1 = index_of(&energy, pre1 + e0) as i64;
    let mut p2 = index_nearest(&energy, pre2 + e0) as i64;
    let mut precoefs = [0.0f64; 2];
    let pre_edge: Vec<f64> = if npre == 0 {
        if p2 == p1 {
            p2 += 1;
        }
        let mu_pre = &mu[py_slice(n, p1, p2)];
        if mu_pre.is_empty() {
            return Err(ReduceError::TooFewPoints {
                region: Region::PreEdge,
                need: 1,
                got: 0,
            });
        }
        let mu_mean = mu_pre.iter().sum::<f64>() / mu_pre.len() as f64;
        precoefs = [mu_mean, 0.0];
        vec![mu_mean; n]
    } else {
        if p2 - p1 < 2 {
            p2 = n_i.min(p1 + 2);
        }
        let omu: Vec<f64> = energy
            .iter()
            .zip(&mu)
            .map(|(&e, &m)| m * e.powi(nvict))
            .collect();
        let pre = py_slice(n, p1, p2);
        let ex = &energy[pre.clone()];
        let mx = &omu[pre];
        let c = polyfit(ex, mx, 1)?;
        precoefs[0] = c[0];
        precoefs[1] = if c.len() > 1 { c[1] } else { 0.0 };
        energy
            .iter()
            .map(|&e| (precoefs[0] + e * precoefs[1]) * e.powi(-nvict))
            .collect()
    };

    let pre = py_slice(n, p1, p2);

    // ---- normalization (post-edge) fit ----
    p1 = index_of(&energy, norm1 + e0) as i64;
    p2 = index_nearest(&energy, norm2 + e0) as i64;
    if p1 > n_i - 3 {
        p1 = n_i - 3;
    }
    if p2 - p1 < 2 {
        p1 -= 2;
        nnorm = 0;
    } else if p2 - p1 < 5 {
        nnorm = nnorm.min(1);
    }
    let post = py_slice(n, p1, p2);
    if post.is_empty() {
        // numpy's polynomial fit refuses an empty range.
        return Err(ReduceError::TooFewPoints {
            region: Region::PostEdge,
            need: 1,
            got: 0,
        });
    }
    // numpy picks one of the polynomials too few points leave open.
    nnorm = nnorm.min(post.len() - 1);
    let presub: Vec<f64> = post.clone().map(|i| mu[i] - pre_edge[i]).collect();
    let coefs = polyfit(&energy[post.clone()], &presub, nnorm)?;

    let mut post_edge = pre_edge.clone();
    for (deg, &c) in coefs.iter().enumerate() {
        for (pe, &e) in post_edge.iter_mut().zip(&energy) {
            *pe += c * e.powi(deg as i32);
        }
    }
    let edge_step = match p.step {
        Some(step) => step.abs(),
        None => {
            let mut weights = vec![0.0; n];
            weights[pre].fill(1.0);
            weights[post].fill(1.0);
            require_step(curve, &mu, &weights, e0, post_edge[ie0] - pre_edge[ie0])?
        }
    };
    let norm: Vec<f64> = mu
        .iter()
        .zip(&pre_edge)
        .map(|(&m, &pe)| (m - pe) / edge_step)
        .collect();

    Ok(PreedgeCore {
        energy,
        e0,
        ie0,
        edge_step,
        norm,
        pre_edge,
        post_edge,
        norm_coefs: coefs,
        precoefs,
        nvict,
        nnorm,
        norm1,
        norm2,
        pre1,
        pre2,
    })
}

/// `larch.xafs.pre_edge.pre_edge`: full pre-edge subtraction + normalization,
/// adding the flattened spectrum and first/second derivatives.
///
/// Fails on too few points to find E0 or to fit the post-edge, as larch's own
/// step would, on a parameter it cannot compute with, which the error names, and
/// where no `step` is given and the one found, up or down, is lost in rounding:
/// larch takes 1e-12 for it.
pub fn pre_edge(
    energy_in: &[f64],
    mu_in: &[f64],
    p: &PreEdgeParams,
) -> Result<PreEdge, ReduceError> {
    let (rows, energy) = energy_rows(energy_in, mu_in);
    let mu: Vec<f64> = rows.iter().map(|&i| mu_in[i]).collect();

    let core = preedge_core(MU, &energy, &mu, p)?;
    let ie0 = core.ie0;

    // flattened spectrum: subtract (post_edge - pre_edge)/edge_step, pinned at ie0
    let mut flat = core.norm.clone();
    if p.make_flat {
        let flat_residue_ie0 = (core.post_edge[ie0] - core.pre_edge[ie0]) / core.edge_step;
        for (((fl, &nm), &po), &pr) in flat
            .iter_mut()
            .zip(&core.norm)
            .zip(&core.post_edge)
            .zip(&core.pre_edge)
        {
            let flat_residue = (po - pr) / core.edge_step;
            *fl = nm - flat_residue + flat_residue_ie0;
        }
        flat[..ie0].copy_from_slice(&core.norm[..ie0]);
    }

    let dmude = {
        let gn = gradient(&core.norm);
        let ge = gradient(&core.energy);
        gn.iter().zip(&ge).map(|(a, b)| a / b).collect::<Vec<_>>()
    };
    let d2mude = {
        let gd = gradient(&dmude);
        let ge = gradient(&core.energy);
        gd.iter().zip(&ge).map(|(a, b)| a / b).collect::<Vec<_>>()
    };

    Ok(PreEdge {
        energy: core.energy,
        rows,
        e0: core.e0,
        edge_step: core.edge_step,
        norm: core.norm,
        flat,
        pre_edge: core.pre_edge,
        post_edge: core.post_edge,
        dmude,
        d2mude,
        norm_coefs: core.norm_coefs,
        precoefs: core.precoefs,
        nvict: core.nvict,
        nnorm: core.nnorm,
        norm1: core.norm1,
        norm2: core.norm2,
        pre1: core.pre1,
        pre2: core.pre2,
    })
}
