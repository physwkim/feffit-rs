//! MBACK normalization — port of `larch.xafs.mback.mback` and
//! `larch.xafs.mback.mback_norm`.
//!
//! Both routines match measured `mu(E)` to the tabulated imaginary scattering
//! factor `f''(E)` (Chantler `f2`) by a least-squares fit, then derive an edge
//! step and normalized spectrum from the matched curve.
//!
//! The tabulated `f2` (and optional `f1`) are *inputs* here rather than looked
//! up internally: larch pulls them from `xraydb.f2_chantler`, and isolating the
//! table source keeps the algorithm bit-exact verifiable independent of which
//! atomic-data library supplies the factors. Feed the same `f2` array larch
//! would compute (`xraydb.f2_chantler(z, energy)` on the *deduplicated* energy
//! grid) to reproduce larch to round-off.
//!
//! Only the default `fit_erfc=False` MBACK is implemented: with the error
//! function amplitude `a` fixed at 0 the `erfc` term drops out entirely, so no
//! special function or emission-line energy is needed. `fit_erfc=True` would
//! additionally require an `erfc` and lmfit's bounded-parameter transform (the
//! `xi` width carries `min=0`), which the unbounded `lm` solve does not model.
//!
//! Larch fits with `lmfit.minimize(method='leastsq')`, every parameter varying
//! and none bounded, which reduces exactly to `scipy.optimize.leastsq` — the
//! `lm` crate reproduces that bit-for-bit. `mback_norm`'s fit is linear, so it is
//! solved outright: from larch's start the search can stop at a scale below 0
//! where the best is above it.

use nalgebra::DVector;

use crate::lm::{LmfitConfig, lmfit_leastsq};
use crate::number::{self, require};

use crate::xasproc::e0::resolve_e0;
use crate::xasproc::error::{ReduceError, Region};
use crate::xasproc::mathutils::{index_nearest, index_of, py_slice, remove_dups};
use crate::xasproc::preedge::{PreEdgeParams, PreedgeCore, check_edge, pre_edge, preedge_core};

/// smallest tolerated energy step, in eV (`larch` `TINY_ENERGY`).
const TINY_ENERGY: f64 = 0.00050;
/// `larch` `mback`'s `MAXORDER` cap on the normalization polynomial order.
const MAXORDER: usize = 6;

/// lmfit's `leastsq` tolerances as passed by `mback` / `mback_norm`.
fn mback_lmcfg() -> LmfitConfig {
    LmfitConfig {
        ftol: 1.0e-5,
        xtol: 1.0e-5,
        gtol: 1.0e-5,
        epsfcn: 1.0e-5,
    }
}

/// `numpy.linspace(start, stop, num)` with `endpoint=True`: the last sample is
/// pinned exactly to `stop`, and `num == 1` yields `[start]`.
fn linspace(start: f64, stop: f64, num: usize) -> Vec<f64> {
    if num == 0 {
        return Vec::new();
    }
    if num == 1 {
        return vec![start];
    }
    let step = (stop - start) / (num - 1) as f64;
    let mut v: Vec<f64> = (0..num).map(|i| start + i as f64 * step).collect();
    v[num - 1] = stop;
    v
}

/// Refuses a fit of `variables` whose `weights` leave it fewer points.
fn require_points(weights: &[f64], variables: usize) -> Result<(), ReduceError> {
    let got = weights.iter().filter(|w| **w > 0.0).count();
    if got >= variables {
        Ok(())
    } else {
        Err(ReduceError::TooFewPoints {
            region: Region::EdgeRanges,
            need: variables,
            got,
        })
    }
}

/// A curve that has to step up at E0, and what to check where it does not.
type Curve = (&'static str, &'static str);
const MU: Curve = ("μ(E)", "E0 and the ranges");
const F2: Curve = ("f2", "the element, the edge, E0 and the ranges");
const FITTED: Curve = ("the fitted f2", "the element, the edge and the ranges");

/// [`preedge_core`] of a curve that steps up at E0.
fn stepped(
    curve: Curve,
    energy: &[f64],
    y: &[f64],
    p: &PreEdgeParams,
) -> Result<PreedgeCore, ReduceError> {
    let found = preedge_core(energy, y, p)?;
    let step = found.post_edge[found.ie0] - found.pre_edge[found.ie0];
    require_step(curve, y, found.e0, step)?;
    Ok(found)
}

/// Refuses a `step` of `y` that is one down or lost in rounding: larch takes
/// the size of the one, and puts 1e-12 for the other.
fn require_step((curve, check): Curve, y: &[f64], e0: f64, step: f64) -> Result<(), ReduceError> {
    let top = y.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    if step > 1.0e-12 && step > 1.0e-9 * top {
        Ok(())
    } else {
        Err(ReduceError::NoEdge {
            curve,
            e0,
            step,
            check,
        })
    }
}

/// What of `y`, times the `weights` of the fit, no polynomial of `order` in the
/// energy takes: MBACK matches μ(E) and f2 by that alone, so the scale it finds has
/// the sign of the product of the two. A line or parabola carried from a short range
/// to E0 instead follows the noise and the oscillations in the range.
fn above_background(
    (curve, check): Curve,
    e0: f64,
    energy: &[f64],
    y: &[f64],
    weights: &[f64],
    order: usize,
) -> Result<DVector<f64>, ReduceError> {
    let fitted = || energy.iter().zip(weights).filter(|(_, w)| **w > 0.0);
    let lo = fitted().fold(f64::INFINITY, |m, (e, _)| m.min(*e));
    let hi = fitted().fold(f64::NEG_INFINITY, |m, (e, _)| m.max(*e));
    let (middle, half) = (0.5 * (lo + hi), 0.5 * (hi - lo));
    let weighted = |j: usize, v: f64| weights[j] * v;
    let power = |i: usize| {
        DVector::from_fn(energy.len(), |j, _| {
            weighted(j, ((energy[j] - middle) / half).powi(i as i32))
        })
    };
    // The part of `v` across `basis`, unless rounding is all that is left of it.
    let across = |basis: &[DVector<f64>], mut v: DVector<f64>| {
        let size = v.norm();
        for b in basis {
            v.axpy(-b.dot(&v), b, 1.0);
        }
        (v.norm() > 1.0e-9 * size).then_some(v)
    };
    let mut basis = Vec::new();
    for i in 0..=order {
        basis.extend(across(&basis, power(i)).map(|v| v.normalize()));
    }
    let y = DVector::from_fn(y.len(), |j, _| weighted(j, y[j]));
    across(&basis, y).ok_or(ReduceError::NoEdge {
        curve,
        e0,
        step: 0.0,
        check,
    })
}

/// The slope and the value at 0 of the line nearest to `y`, each point times its
/// `weights`.
fn weighted_line(x: &[f64], y: &[f64], weights: &[f64]) -> (f64, f64) {
    let sum = |of: &dyn Fn(usize) -> f64| -> f64 {
        let of = weights.iter().enumerate().map(|(j, w)| w * w * of(j));
        of.sum()
    };
    let all = sum(&|_| 1.0);
    let (xm, ym) = (sum(&|j| x[j]) / all, sum(&|j| y[j]) / all);
    let slope = sum(&|j| (x[j] - xm) * (y[j] - ym)) / sum(&|j| (x[j] - xm).powi(2));
    (slope, ym - slope * xm)
}

/// The points and ranges are taken by their place among the energies.
fn require_order(energy: &[f64]) -> Result<(), ReduceError> {
    if energy.windows(2).any(|w| w[0] > w[1]) {
        return Err(ReduceError::NotIncreasing);
    }
    Ok(())
}

/// Refuses a fit that matches f2 to no spectrum, or to one turned over.
fn require_scale(scale: f64) -> Result<(), ReduceError> {
    if scale > 0.0 {
        Ok(())
    } else {
        Err(ReduceError::NoMatch { scale })
    }
}

/// Tunable inputs to [`mback`]; defaults reproduce larch's `mback` defaults.
#[derive(Debug, Clone)]
pub struct MbackParams {
    /// edge energy (eV); `None` (or out of `[energy[1], energy[-2]]`) runs
    /// `find_e0`.
    pub e0: Option<f64>,
    /// low pre-edge range relative to `e0`; `None` uses `min(energy) - e0`.
    pub pre1: Option<f64>,
    /// high pre-edge range relative to `e0`. Default -50.
    pub pre2: f64,
    /// low post-edge range relative to `e0`. Default 100.
    pub norm1: f64,
    /// high post-edge range relative to `e0`; `None` uses `max(energy) - e0`.
    pub norm2: Option<f64>,
    /// order of the normalization polynomial (clamped to `[0, 6]`). Default 3.
    pub order: usize,
    /// use the Lee & Xiang residual extension. Default false.
    pub leexiang: bool,
}

impl Default for MbackParams {
    fn default() -> Self {
        MbackParams {
            e0: None,
            pre1: None,
            pre2: -50.0,
            norm1: 100.0,
            norm2: None,
            order: 3,
            leexiang: false,
        }
    }
}

/// Output of [`mback`], on the deduplicated energy grid.
#[derive(Debug, Clone)]
pub struct Mback {
    /// edge energy used (snapped to the grid).
    pub e0: f64,
    /// edge step `pre_f2.edge_step / s`.
    pub edge_step: f64,
    /// matched spectrum `s*mu - norm_function`.
    pub fpp: Vec<f64>,
    /// normalized spectrum `(s*mu - pre_f2.pre_edge) / pre_f2.edge_step`.
    pub norm: Vec<f64>,
    /// the normalization curve `a*erfc(...) + sum c_i*(E-e0)^i` (here `a=0`).
    pub norm_function: Vec<f64>,
    /// fitted data scale `s`.
    pub s: f64,
    /// fitted polynomial coefficients `c0 .. c_order`.
    pub coefs: Vec<f64>,
    /// echoed tabulated `f2`.
    pub f2: Vec<f64>,
    /// echoed tabulated `f1` (if supplied).
    pub f1: Option<Vec<f64>>,
}

/// `larch.xafs.mback.mback` (default `fit_erfc=False`).
///
/// `f2` is the tabulated `f''(E)` on the deduplicated `energy` grid (larch:
/// `xraydb.f2_chantler(z, energy)`); `f1` is the optional `f'(E)`, echoed back
/// untouched. `energy`/`mu`/`f2` must share the same length.
///
/// Fails on non-finite `energy`/`mu`/`f2`, which larch cannot align either, on
/// energies that run back, on the [`pre_edge`] failures, and, as lmfit does, on a
/// fit residual that turns non-finite. Unlike larch it also fails where `f2` does
/// not step up at `e0`, `mu` is no more than a background, or the two match only at
/// a scale of 0 or below.
pub fn mback(
    energy_in: &[f64],
    mu_in: &[f64],
    f2: &[f64],
    f1: Option<&[f64]>,
    p: &MbackParams,
) -> Result<Mback, ReduceError> {
    check_edge(p.e0, p.pre1, Some(p.pre2), Some(p.norm1), p.norm2)?;
    let order = p.order.min(MAXORDER);

    let energy = remove_dups(energy_in, TINY_ENERGY);
    let n = energy.len();
    for len in [mu_in.len(), f2.len()] {
        if len != n {
            return Err(ReduceError::LengthMismatch { x: n, y: len });
        }
    }
    let mu = mu_in;
    number::curve(("energy", &energy), ("mu", mu))?;
    number::curve(("energy", &energy), ("f2", f2))?;
    require_order(energy_in)?;

    let emin = energy.iter().cloned().fold(f64::INFINITY, f64::min);
    let emax = energy.iter().cloned().fold(f64::NEG_INFINITY, f64::max);

    // resolve e0, then snap to the nearest grid point
    let e0 = resolve_e0(&energy, mu, p.e0)?;
    let ie0 = index_nearest(&energy, e0);
    let e0 = energy[ie0];

    // pre-/post-edge ranges (relative to e0), matching mback's own resolution
    let mut pre1 = p.pre1.unwrap_or(emin - e0);
    let mut pre2 = p.pre2;
    let mut norm1 = p.norm1;
    let mut norm2 = p.norm2.unwrap_or(emax - e0);
    if norm2 < 0.0 {
        norm2 = emax - e0 - norm2;
    }
    pre1 = pre1.max(emin - e0);
    norm2 = norm2.min(emax - e0);
    if pre1 > pre2 {
        std::mem::swap(&mut pre1, &mut pre2);
    }
    if norm1 > norm2 {
        std::mem::swap(&mut norm1, &mut norm2);
    }

    let p1 = index_of(&energy, pre1 + e0);
    let mut p2 = index_nearest(&energy, pre2 + e0);
    let n1 = index_nearest(&energy, norm1 + e0);
    let n2 = index_of(&energy, norm2 + e0);
    if (p2 as i64 - p1 as i64) < 2 {
        p2 = n.min(p1 + 2);
    }
    // larch quirk: the n2-n1 check writes p2 (not n2). Replicated for parity.
    if (n2 as i64 - n1 as i64) < 2 {
        p2 = n.min(p1 + 2);
    }

    // theta: 1 where the fit is evaluated, 0 elsewhere
    let mut theta = vec![0.0f64; n];
    let pre_hi = (p2 + 1).min(n);
    // Repeats nudged apart may end above the next point, and n2 lie before n1.
    let post = py_slice(n, n1 as i64, n2 as i64 + 1);
    for t in &mut theta[p1..pre_hi] {
        *t = 1.0;
    }
    for t in &mut theta[post.clone()] {
        *t = 1.0;
    }

    require_points(&theta, order + 2)?;

    // weights: sqrt of the included-point count in each region
    let mut weight = vec![1.0f64; n];
    let wpre = weight[p1..pre_hi].iter().sum::<f64>().sqrt();
    for w in &mut weight[p1..pre_hi] {
        *w = wpre;
    }
    let wnor = weight[post.clone()].iter().sum::<f64>().sqrt();
    for w in &mut weight[post] {
        *w = wnor;
    }

    let edge = PreEdgeParams {
        e0: Some(e0),
        nnorm: Some(2),
        nvict: 0,
        npre: 1,
        pre1: Some(pre1),
        pre2: Some(pre2),
        norm1: Some(norm1),
        norm2: Some(norm2),
        ..Default::default()
    };
    stepped(F2, &energy, f2, &edge)?;

    // The fit starts from a scale of 1, so it is given a μ(E) as high as f2.
    let weights: Vec<f64> = (0..n)
        .map(|j| theta[j] / weight[j] * if p.leexiang { mu[j].abs() } else { 1.0 })
        .collect();
    let edge_of = |curve, y| above_background(curve, e0, &energy, y, &weights, order);
    let (of_mu, of_f2) = (edge_of(MU, mu)?, edge_of(F2, f2)?);
    let shared = of_mu.dot(&of_f2);
    let unit = if p.leexiang {
        of_f2.norm_squared() / shared
    } else {
        shared / of_mu.norm_squared()
    };
    require_scale(unit)?;
    let mu_fit: Vec<f64> = mu.iter().map(|m| m * unit).collect();

    // eoff = energy - e0, precomputed for the residual and norm_function
    let eoff: Vec<f64> = energy.iter().map(|&e| e - e0).collect();

    // residual over [s, c0, c1, ..., c_order]
    let resid = |v: &[f64]| -> Vec<f64> {
        let s = v[0];
        (0..n)
            .map(|j| {
                let mut norm = v[1]; // c0 (a*erfc term is 0 with a=0)
                let mut pw = eoff[j];
                for c in v.iter().skip(2) {
                    norm += c * pw;
                    pw *= eoff[j];
                }
                let mut func = (f2[j] + norm - s * mu_fit[j]) * theta[j] / weight[j];
                if p.leexiang {
                    func = func / s * mu_fit[j];
                }
                func
            })
            .collect()
    };

    let mut v0 = vec![0.0f64; order + 2];
    v0[0] = 1.0; // s
    let result = lmfit_leastsq(
        |v| Ok(resid(v)),
        &v0,
        &mback_lmcfg(),
        || ReduceError::NonFinite,
    )?;
    let s = result.x[0] * unit;
    require_scale(s)?;
    let coefs: Vec<f64> = result.x[1..].to_vec();

    // norm_function = c0 + sum_{i=1..order} c_i * eoff^i  (a*erfc term = 0)
    let norm_function: Vec<f64> = (0..n)
        .map(|j| {
            let mut nf = coefs[0];
            let mut pw = eoff[j];
            for c in coefs.iter().skip(1) {
                nf += c * pw;
                pw *= eoff[j];
            }
            nf
        })
        .collect();

    let fpp: Vec<f64> = (0..n).map(|j| s * mu[j] - norm_function[j]).collect();

    // edge step / normalization from f2 + norm_function
    let f2_plus: Vec<f64> = (0..n).map(|j| f2[j] + norm_function[j]).collect();
    let pre_f2 = stepped(FITTED, &energy, &f2_plus, &edge)?;
    let edge_step = pre_f2.edge_step / s;
    let norm: Vec<f64> = (0..n)
        .map(|j| (s * mu[j] - pre_f2.pre_edge[j]) / pre_f2.edge_step)
        .collect();

    Ok(Mback {
        e0,
        edge_step,
        fpp,
        norm,
        norm_function,
        s,
        coefs,
        f2: f2.to_vec(),
        f1: f1.map(|a| a.to_vec()),
    })
}

/// Tunable inputs to [`mback_norm`]; `None` reproduces larch's auto-defaults.
#[derive(Debug, Clone, Default)]
pub struct MbackNormParams {
    /// edge energy (eV); `None` uses the `pre_edge` value.
    pub e0: Option<f64>,
    /// low pre-edge range relative to `e0`; `None` uses the `pre_edge` value.
    pub pre1: Option<f64>,
    /// high pre-edge range relative to `e0`; `None` uses the `pre_edge` value.
    pub pre2: Option<f64>,
    /// low post-edge range relative to `e0`; `None` uses the `pre_edge` value.
    pub norm1: Option<f64>,
    /// high post-edge range relative to `e0`; `None` uses the `pre_edge` value.
    pub norm2: Option<f64>,
    /// post-edge polynomial degree; `None` uses the `pre_edge` value.
    pub nnorm: Option<usize>,
    /// energy exponent for the pre-edge fit. Default 1.
    pub nvict: i32,
    /// next-higher absorption-edge energy (eV) for L2/L3 `norm2` capping
    /// (`xray_edge(z, 'L2'/'L1')`); unused for K edges.
    pub next_edge_energy: Option<f64>,
    /// the absorption edge label; only its leading 'l'/'l2'/'l3' matters.
    pub edge: Edge,
}

impl MbackNormParams {
    /// larch's defaults (`nvict=1`, K edge, all ranges auto).
    pub fn defaults() -> Self {
        MbackNormParams {
            nvict: 1,
            edge: Edge::K,
            ..Default::default()
        }
    }
}

/// Absorption edge label, distinguishing only the cases `mback_norm` branches on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Edge {
    /// K edge (default; no `norm2` capping).
    #[default]
    K,
    /// L3 edge — cap `norm2` below the L2 edge.
    L3,
    /// L2 edge — cap `norm2` below the L1 edge.
    L2,
    /// L1 edge — no capping.
    L1,
}

/// Output of [`mback_norm`], on the deduplicated energy grid.
#[derive(Debug, Clone)]
pub struct MbackNorm {
    /// normalized spectrum `mu_pre / edge_step_mback`.
    pub norm: Vec<f64>,
    /// MBACK edge step (`preedge(model).edge_step`).
    pub edge_step: f64,
    /// the `pre_edge` polynomial edge step (`edge_step_poly`).
    pub edge_step_poly: f64,
    /// matched spectrum `model + pre_edge`.
    pub mback_mu: Vec<f64>,
    /// the scaled/shifted `f2` model `(offset + slope*E + f2) * scale`.
    pub model: Vec<f64>,
    /// fitted slope.
    pub slope: f64,
    /// fitted offset.
    pub offset: f64,
    /// fitted scale.
    pub scale: f64,
    /// fit weights.
    pub weights: Vec<f64>,
}

/// `larch.xafs.mback.mback_norm`: simplified MBACK for normalization.
///
/// `f2` is the tabulated `f''(E)` on `energy` (`xraydb.f2_chantler(z, energy)`).
/// Unlike [`mback`], larch fits on the energies as given, so a repeated one stands;
/// only its `pre_edge` steps merge repeats. Runs `pre_edge` internally for the
/// polynomial normalization and edge ranges, and fails where [`mback`] does.
pub fn mback_norm(
    energy: &[f64],
    mu_in: &[f64],
    f2: &[f64],
    p: &MbackNormParams,
) -> Result<MbackNorm, ReduceError> {
    let n = energy.len();
    for len in [mu_in.len(), f2.len()] {
        if len != n {
            return Err(ReduceError::LengthMismatch { x: n, y: len });
        }
    }
    let mu = mu_in;
    number::curve(("energy", energy), ("mu", mu))?;
    number::curve(("energy", energy), ("f2", f2))?;
    require_order(energy)?;

    // pre_edge for the polynomial normalization (larch passes nvict through,
    // everything else auto).
    let pe = pre_edge(
        energy,
        mu,
        &PreEdgeParams {
            e0: p.e0,
            nnorm: p.nnorm,
            nvict: p.nvict,
            npre: 1,
            pre1: p.pre1,
            pre2: p.pre2,
            norm1: p.norm1,
            norm2: p.norm2,
            make_flat: true,
            ..Default::default()
        },
    )?;

    let e0 = p.e0.unwrap_or(pe.e0);
    let pre1 = p.pre1.unwrap_or(pe.pre1);
    let pre2 = p.pre2.unwrap_or(pe.pre2);
    let nvict = p.nvict; // larch default 1 (not None) → stays as given
    let norm1 = p.norm1.unwrap_or(pe.norm1);
    let mut norm2 = p.norm2.unwrap_or(pe.norm2);
    let nnorm = p.nnorm.unwrap_or(pe.nnorm);

    let mu_pre: Vec<f64> = (0..n).map(|j| mu[j] - pe.pre_edge[j]).collect();

    let emax = energy.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    if norm2 < 0.0 {
        norm2 = emax - e0 - norm2;
    }
    // avoid L2 and higher edges
    let next_edge = match p.edge {
        Edge::L3 | Edge::L2 => p.next_edge_energy,
        Edge::K | Edge::L1 => None,
    };
    let uncapped = norm2;
    if let Some(en) = next_edge {
        number::end("next_edge_energy", en)?;
        norm2 = norm2.min(en - e0);
    }
    let ipre2 = index_of(energy, e0 + pre2);
    let inor1 = index_of(energy, e0 + norm1);
    let inor2 = (index_of(energy, e0 + norm2) + 1).min(n);
    // numpy's linspace refuses the negative count of a reversed range, as when
    // an L2/L3 cap at a next edge below e0 pulls norm2 under norm1.
    if inor2 < inor1 {
        require(
            norm2 == uncapped,
            "next_edge_energy",
            "an energy above norm1's",
        )?;
        return Err(ReduceError::TooFewPoints {
            region: Region::PostEdge,
            need: 1,
            got: 0,
        });
    }

    let edge = PreEdgeParams {
        e0: Some(e0),
        nnorm: Some(nnorm),
        nvict,
        npre: 1,
        pre1: Some(pre1),
        pre2: Some(pre2),
        norm1: Some(norm1),
        norm2: Some(norm2),
        ..Default::default()
    };
    let f2_step = stepped(F2, energy, f2, &edge)?.edge_step;

    let mut weights = vec![1.0f64; n];
    for w in &mut weights[ipre2.min(n)..] {
        *w = 0.0;
    }
    let ramp = linspace(0.1, 1.0, inor2.saturating_sub(inor1));
    for (w, &r) in weights[inor1..inor2].iter_mut().zip(&ramp) {
        *w = r;
    }
    require_points(&weights, 3)?;

    let edge_of = |curve, y| above_background(curve, e0, energy, y, &weights, 1);
    let (of_mu, of_f2) = (edge_of(MU, &mu_pre)?, edge_of(F2, f2)?);
    let scale = of_mu.dot(&of_f2) / of_f2.norm_squared();
    let step = scale * f2_step;
    require_step(MU, mu, e0, step.abs())?;
    require_scale(scale)?;

    // The rest of (offset + slope*E + f2) * scale, fitted to mu_pre
    let left: Vec<f64> = (0..n).map(|j| mu_pre[j] - scale * f2[j]).collect();
    let (slope, offset) = weighted_line(energy, &left, &weights);
    let (slope, offset) = (slope / scale, offset / scale);

    let model: Vec<f64> = (0..n)
        .map(|j| (offset + slope * energy[j] + f2[j]) * scale)
        .collect();
    let mback_mu: Vec<f64> = (0..n).map(|j| model[j] + pe.pre_edge[j]).collect();

    let step_new = stepped(FITTED, energy, &model, &edge)?.edge_step;
    let norm: Vec<f64> = mu_pre.iter().map(|&m| m / step_new).collect();

    Ok(MbackNorm {
        norm,
        edge_step: step_new,
        edge_step_poly: pe.edge_step,
        mback_mu,
        model,
        slope,
        offset,
        scale,
        weights,
    })
}

#[cfg(test)]
mod tests {
    use super::super::diffkk::diffkk;
    use super::*;

    /// A synthetic K edge at 6539 eV on a 6400–7000 eV grid, with a `f2` of the
    /// same step shape (the fit only has to run, not match larch).
    fn edge_spectrum() -> (Vec<f64>, Vec<f64>, Vec<f64>) {
        let energy: Vec<f64> = (0..301).map(|i| 6400.0 + 2.0 * i as f64).collect();
        let step = |e: f64, lo: f64, hi: f64| {
            if e < 6539.0 {
                lo + 1e-5 * (e - 6400.0)
            } else {
                hi - 2e-5 * (e - 6539.0)
            }
        };
        let mu = energy.iter().map(|&e| step(e, 0.1, 1.1)).collect();
        let f2 = energy.iter().map(|&e| step(e, 0.5, 4.0)).collect();
        (energy, mu, f2)
    }

    /// The first grid point above the step.
    const E0: f64 = 6540.0;

    fn params(leexiang: bool) -> MbackParams {
        MbackParams {
            e0: Some(E0),
            leexiang,
            ..Default::default()
        }
    }

    fn norm_params() -> MbackNormParams {
        MbackNormParams {
            e0: Some(E0),
            ..MbackNormParams::defaults()
        }
    }

    /// Why each of the three fits refuses `mu` against `f2`.
    fn refusals(energy: &[f64], mu: &[f64], f2: &[f64]) -> Vec<String> {
        let mback = [false, true].map(|lee| mback(energy, mu, f2, None, &params(lee)).err());
        let norm = mback_norm(energy, mu, f2, &norm_params()).err();
        mback
            .into_iter()
            .chain([norm])
            .map(|e| e.expect("no edge to match").to_string())
            .collect()
    }

    /// An f2 of 0 fits at a scale of 0, by which the edge step was then
    /// divided, and a μ(E) turned over at a scale below 0.
    #[test]
    fn a_curve_without_an_edge_is_refused_by_name() {
        let (energy, mu, f2) = edge_spectrum();
        let level = |v: f64| vec![v; energy.len()];
        let over: Vec<f64> = mu.iter().map(|m| -m).collect();
        for (mu, f2, curve) in [
            (&mu, &level(0.0), "f2"),
            (&mu, &level(3.9), "f2"),
            (&level(0.0), &f2, "μ(E)"),
            (&level(0.7), &f2, "μ(E)"),
        ] {
            let named = format!("{curve} does not step up at E0 = 6540.0 eV");
            for refused in refusals(&energy, mu, f2) {
                assert!(refused.starts_with(&named), "{named}: {refused}");
            }
        }
        for refused in refusals(&energy, &over, &f2) {
            let named = "f2 matches the spectrum only at a scale of -";
            assert!(refused.starts_with(named), "{refused}");
            assert!(refused.contains("the sign of μ(E)"), "{refused}");
        }
    }

    /// μ(E) of an edge of step 1 at 6539 eV, measured from 6389 eV to `end` eV past
    /// it, and its f2. Where the scan is short, its oscillation bends the parabola
    /// through the normalization range to below the pre-edge line at E0.
    fn scan(end: f64, noise: f64) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
        let n = 1 + (150.0 + end) as usize;
        let energy: Vec<f64> = (0..n).map(|i| 6389.0 + i as f64).collect();
        let past = |e: f64| (e - 6539.0).max(0.0);
        let height = |e: f64| 0.5 + ((e - 6539.0) / 1.5).atan() / std::f64::consts::PI;
        let mu = energy.iter().enumerate().map(|(i, &e)| {
            let k = (0.262_468 * past(e)).sqrt();
            let fine = 0.05 * (3.6 * k).sin() * (-0.05 * k).exp();
            let random = (i as f64 * 12.9898).sin() * 43758.5453;
            let noise = noise * (random - random.floor() - 0.5);
            1.5 - 2e-4 * (e - 6389.0) + height(e) * (1.0 + fine) + noise
        });
        let mu = mu.collect();
        let f2 = energy
            .iter()
            .map(|&e| 0.5 + 3.4 * height(e) - 1e-3 * past(e));
        let f2 = f2.collect();
        (energy, mu, f2)
    }

    #[test]
    fn a_short_scan_with_an_edge_is_matched() {
        let steps = |energy: &[f64], mu: &[f64], f2: &[f64]| {
            let mback = [false, true].map(|lee| {
                let found = mback(energy, mu, f2, None, &params(lee));
                found.unwrap().edge_step
            });
            let p = MbackNormParams {
                pre2: Some(-50.0),
                norm1: Some(100.0),
                nnorm: Some(2),
                ..norm_params()
            };
            let norm = mback_norm(energy, mu, f2, &p).unwrap();
            [mback[0], mback[1], norm.edge_step]
        };
        let mut lowest = f64::INFINITY;
        for end in (108..=200).step_by(4).chain([400, 800]) {
            for noise in [0.0, 0.02] {
                let (energy, mu, f2) = scan(end.into(), noise);
                let edge = PreEdgeParams {
                    e0: Some(6539.0),
                    nnorm: Some(2),
                    pre1: Some(-150.0),
                    pre2: Some(-50.0),
                    norm1: Some(100.0),
                    norm2: Some(end.into()),
                    ..Default::default()
                };
                let found = preedge_core(&energy, &mu, &edge).unwrap();
                lowest = lowest.min(found.post_edge[found.ie0] - found.pre_edge[found.ie0]);
                for step in steps(&energy, &mu, &f2) {
                    let told = format!("{step} to {end} eV with noise {noise}");
                    assert!((0.7..1.4).contains(&step), "{told}");
                }
            }
        }
        assert!(
            lowest < 0.0,
            "no parabola goes below the pre-edge: {lowest}"
        );
    }

    /// The fit takes a line of its own, so one in f2 changes neither the step it finds
    /// nor whether there is one.
    #[test]
    fn a_line_added_to_f2_does_not_change_the_match() {
        let (energy, mu, f2) = scan(400.0, 0.0);
        let steps = |level: f64, slope: f64| {
            let line = |e: f64| level + slope * (e - 6539.0);
            let f2: Vec<f64> = energy.iter().zip(&f2).map(|(&e, f)| f + line(e)).collect();
            let full = |lee| mback(&energy, &mu, &f2, None, &params(lee)).map(|m| m.edge_step);
            let norm = mback_norm(&energy, &mu, &f2, &norm_params()).map(|m| m.edge_step);
            [full(false), full(true), norm]
        };
        let alone = steps(0.0, 0.0).map(Result::unwrap);
        for level in [0.0, 2.0, 5.0, 10.0, 20.0, 40.0] {
            for slope in [0.0, -1e-3, -3e-3, -1e-2, -3e-2] {
                for (name, (got, want)) in ["mback", "leexiang", "mback_norm"]
                    .iter()
                    .zip(steps(level, slope).iter().zip(alone))
                {
                    let told = format!("{name} with {level} and {slope} a eV: {got:?} for {want}");
                    assert!(
                        matches!(got, Ok(s) if (s / want - 1.0).abs() < 1e-9),
                        "{told}"
                    );
                }
            }
        }
    }

    #[test]
    fn energies_out_of_order_are_refused() {
        let (energy, mu, f2) = edge_spectrum();
        let with = |i: usize, new: &[f64]| {
            let mut energy = energy.clone();
            energy[i..i + new.len()].copy_from_slice(new);
            energy
        };
        // The point nearest to norm1 comes after the last one below norm2.
        let narrow = MbackParams {
            norm1: 110.0,
            norm2: Some(110.3),
            ..params(false)
        };
        let crossed = with(125, &[6655.0, 6651.2, 6656.0, 6657.0]);
        assert_eq!(
            mback(&crossed, &mu, &f2, None, &narrow).err(),
            Some(ReduceError::NotIncreasing)
        );
        for run_back in [
            with(0, &[6402.0, 6400.0]),
            with(299, &[7000.0, 6998.0]),
            crossed,
        ] {
            for refused in [
                mback(&run_back, &mu, &f2, None, &params(false)).err(),
                mback_norm(&run_back, &mu, &f2, &norm_params()).err(),
                diffkk(&run_back, &mu, &f2, &f2, &params(false)).err(),
            ] {
                assert_eq!(refused, Some(ReduceError::NotIncreasing));
            }
        }
        // Nudged apart, the last repeat comes to lie above the point after it.
        let close = with(125, &[6650.0, 6650.0, 6650.0, 6650.0008]);
        for in_order in [with(150, &[6702.0]), close.clone()] {
            assert!(mback(&in_order, &mu, &f2, None, &params(false)).is_ok());
            assert!(mback_norm(&in_order, &mu, &f2, &norm_params()).is_ok());
        }
        let between = MbackParams {
            norm1: 110.0007,
            norm2: Some(110.0007),
            ..params(false)
        };
        assert_eq!(
            mback(&close, &mu, &f2, None, &between).err(),
            Some(ReduceError::TooFewPoints {
                region: Region::EdgeRanges,
                need: 5,
                got: 3
            })
        );
    }

    /// A raw signal is matched as its rescaled copy is, however large.
    #[test]
    fn the_unit_of_mu_does_not_change_the_match() {
        let (energy, mu, f2) = edge_spectrum();
        let steps = |k: f64| {
            let mu: Vec<f64> = mu.iter().map(|m| m * k).collect();
            let full = |leexiang| {
                mback(&energy, &mu, &f2, None, &params(leexiang))
                    .unwrap()
                    .edge_step
            };
            let norm = mback_norm(&energy, &mu, &f2, &norm_params()).unwrap();
            [full(false) / k, full(true) / k, norm.edge_step / k]
        };
        let one = steps(1.0);
        for k in [1e-9, 1e-7, 1e7, 1e9] {
            for (name, (got, want)) in ["mback", "leexiang", "mback_norm"]
                .iter()
                .zip(steps(k).iter().zip(&one))
            {
                assert!(
                    (got / want - 1.0).abs() < 1e-9,
                    "{name} at {k:e}: {got} for {want}"
                );
            }
        }
    }

    /// The scale and a background of `order` take `order + 2` points, which
    /// ranges of a few eV do not hold.
    #[test]
    fn ranges_with_fewer_points_than_variables_are_refused() {
        let (energy, mu, f2) = edge_spectrum();
        let mback = |order: usize| {
            let p = MbackParams {
                pre1: Some(-60.0),
                pre2: -58.0,
                norm1: 100.0,
                norm2: Some(101.0),
                order,
                ..params(false)
            };
            mback(&energy, &mu, &f2, None, &p).map(|_| ())
        };
        assert_eq!(
            mback(3).unwrap_err().to_string(),
            "what MBACK fits about E0 (pre1 to pre2 and norm1 to norm2) has 4 usable point(s); 5 needed"
        );
        assert_eq!(mback(2), Ok(()));

        let norm = |norm2: f64| {
            let p = MbackNormParams {
                pre1: Some(-140.0),
                pre2: Some(-138.0),
                norm1: Some(100.0),
                norm2: Some(norm2),
                ..norm_params()
            };
            mback_norm(&energy, &mu, &f2, &p).map(|_| ())
        };
        assert_eq!(
            norm(100.0).unwrap_err().to_string(),
            "what MBACK fits about E0 (pre1 to pre2 and norm1 to norm2) has 2 usable point(s); 3 needed"
        );
        assert_eq!(norm(102.0), Ok(()));
    }

    /// Noise can step up at E0 by chance and still run against f2.
    #[test]
    fn a_scale_below_0_is_refused() {
        let (energy, _, f2) = edge_spectrum();
        let noise = |seed: usize| -> Vec<f64> {
            let at = |i: usize| ((i * i * seed) % 101) as f64 / 101.0;
            (0..energy.len()).map(at).collect()
        };
        for refused in [
            mback(&energy, &noise(12), &f2, None, &params(false)).err(),
            mback_norm(&energy, &noise(56), &f2, &norm_params()).err(),
        ] {
            let refused = refused.expect("noise has no edge").to_string();
            assert!(
                refused.starts_with("f2 matches the spectrum only at a scale of -0.04"),
                "{refused}"
            );
        }
    }

    /// The L3 cap at a next-higher edge below `e0` (Mn L2 at 650 eV against Mn
    /// K data) reverses the normalization range, which larch's
    /// `numpy.linspace` refuses with a negative sample count.
    #[test]
    fn mback_norm_rejects_a_next_edge_below_e0() {
        let (energy, mu, f2) = edge_spectrum();
        let p = MbackNormParams {
            e0: Some(6539.0),
            edge: Edge::L3,
            next_edge_energy: Some(650.0),
            ..MbackNormParams::defaults()
        };
        assert_eq!(
            mback_norm(&energy, &mu, &f2, &p)
                .err()
                .map(|e| e.to_string()),
            Some("next_edge_energy must be an energy above norm1's".to_owned())
        );
    }

    /// Boundary on the range's indices, as larch's: `norm2 == norm1` still
    /// spans one grid point and fits a one-point ramp; a range reversed by more
    /// than a grid step is refused.
    #[test]
    fn mback_norm_norm_range_boundary() {
        let (energy, mu, f2) = edge_spectrum();
        let at = |norm2: f64| {
            mback_norm(
                &energy,
                &mu,
                &f2,
                &MbackNormParams {
                    e0: Some(6539.0),
                    norm1: Some(100.0),
                    norm2: Some(norm2),
                    ..MbackNormParams::defaults()
                },
            )
        };
        let one = at(100.0).expect("one grid point is a range");
        // The ramp is `linspace(0.1, 1.0, 1)` on that point.
        assert!(one.weights.contains(&0.1), "{:?}", one.weights);
        assert!(one.edge_step.is_finite());
        assert!(at(90.0).is_err());
    }
}
