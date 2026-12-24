//! lmfit's `leastsq` for values with a range.

use std::cell::Cell;
use std::f64::consts::{FRAC_PI_2, PI};

use nalgebra::{DMatrix, DVector};

use super::linear::Linear;
use super::lmdif::{LmResult, LmfitConfig, enorm, lmfit_leastsq};
use super::{exact_fit, uncertainty};

/// lmfit's snap-to-zero threshold for the internal coordinate (`tiny` in
/// `setup_bounds`): an internal value with `|v| < TINY` is set to exactly 0.
const TINY: f64 = 1.0e-15;

/// How far off a bound, in the internal coordinate, a search starts whose
/// variable gives no better distance.
const INSIDE: f64 = 0.1;

/// How near a bound, in uncertainties of the value and in its range, the value is
/// on it. A search whose best is past the bound stops within some 1e-6 of it.
const ON: f64 = 1e-4;

/// How many times the uncertainty that a value has with the others fixed its own
/// may be, for lmfit's differences to tell it: they may be off by a hundredth.
const APART: f64 = 100.0;

/// How many times what its slopes are off by a mix of values must change the
/// residual by, for them to tell the values apart.
const TELLS: f64 = 10.0;

/// How near a bound, in roundings of the value, the value is the bound's.
const AT: f64 = 10.0;

/// How near a bound, in roundings of the value, a search does not start: the
/// transform is so flat there that it finds no slope, or one it runs off by.
const FLAT: f64 = 2e6;

/// The share of χ² up to which a step can still take off a minimum. It moves a
/// value by no more than some hundredths of its uncertainty.
const LEFT: f64 = 1e-4;

/// The share of the most that a value has changed the residual by in a search below
/// which it changes it no more, as one that acts only through another beside 0.
const SEEN: f64 = 1e-6;

/// A value's `[min, max]`, with lmfit's MINUIT transform between the value
/// and the unbounded coordinate a minimiser works in (`Parameter.setup_bounds`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Bounds {
    pub min: f64,
    pub max: f64,
}

impl Bounds {
    /// External (user) value → internal (unbounded) coordinate the minimiser
    /// optimises over (lmfit `Parameter.setup_bounds`). The value is first
    /// clamped to `[min, max]` (lmfit clamps on assignment). The four branches
    /// — both/upper-only/lower-only/no bound — match lmfit exactly.
    pub(crate) fn to_internal(self, value: f64) -> f64 {
        let (min, max) = (self.min, self.max);
        let v = value.clamp(min, max);
        let internal = if min == f64::NEG_INFINITY && max == f64::INFINITY {
            v
        } else if max == f64::INFINITY {
            ((v - min + 1.0).powi(2) - 1.0).sqrt()
        } else if min == f64::NEG_INFINITY {
            ((max - v + 1.0).powi(2) - 1.0).sqrt()
        } else {
            (2.0 * (v - min) / (max - min) - 1.0).asin()
        };
        if internal.abs() < TINY { 0.0 } else { internal }
    }

    /// Internal coordinate → external (bounded) value (lmfit
    /// `Parameter.from_internal`).
    pub(crate) fn to_external(self, val: f64) -> f64 {
        let (min, max) = (self.min, self.max);
        let v = if min == f64::NEG_INFINITY && max == f64::INFINITY {
            val
        } else if max == f64::INFINITY {
            min - 1.0 + (val * val + 1.0).sqrt()
        } else if min == f64::NEG_INFINITY {
            max + 1.0 - (val * val + 1.0).sqrt()
        } else {
            min + (val.sin() + 1.0) * (max - min) / 2.0
        };
        // The sums above may round to past the bound.
        v.clamp(min, max)
    }

    /// d(external)/d(internal) at internal value `val` — the MINUIT gradient
    /// scaling lmfit applies to transform the covariance to external space
    /// (lmfit `Parameter.scale_gradient`). `1.0` for an unbounded variable.
    pub(crate) fn scale_gradient(self, val: f64) -> f64 {
        let (min, max) = (self.min, self.max);
        if min == f64::NEG_INFINITY && max == f64::INFINITY {
            1.0
        } else if max == f64::INFINITY {
            val / (val * val + 1.0).sqrt()
        } else if min == f64::NEG_INFINITY {
            -val / (val * val + 1.0).sqrt()
        } else {
            val.cos() * (max - min) / 2.0
        }
    }

    /// What the transform's sums are of: the range, or the 1 it has for one side.
    fn unit(self) -> f64 {
        match (self.min.is_finite(), self.max.is_finite()) {
            (true, true) => self.max - self.min,
            (false, false) => 0.0,
            _ => 1.0,
        }
    }

    /// How far the value at `u` may be off by the rounding of the transform.
    fn rounding(self, u: f64) -> f64 {
        f64::EPSILON * self.to_external(u).abs().max(self.unit())
    }

    /// Whether the value at `u` is within so many roundings of a bound.
    fn within(self, u: f64, roundings: f64) -> bool {
        let v = self.to_external(u);
        (v - self.min).min(self.max - v) <= roundings * self.rounding(u)
    }

    /// The share by which a difference over `h` misses the transform's slope at
    /// `u`: a longer one bends, and a shorter one is lost in the value's rounding.
    fn misses(self, u: f64, h: f64) -> f64 {
        let slope = self.scale_gradient(u);
        let taken = (self.to_external(u + h) - self.to_external(u)) / h;
        (taken - slope).abs().max(self.rounding(u) / h) / slope.abs()
    }

    /// The step of `u` for the share of the value, or of its distance from the
    /// bound, that lmfit takes of `u`, and for enough of the value's roundings.
    fn own_step(self, u: f64, cfg: &LmfitConfig) -> f64 {
        let v = self.to_external(u);
        let scale = v.abs().min(v - self.min).min(self.max - v);
        let by = (cfg.step(1.0) * scale).max(1e3 * self.rounding(u));
        by / self.scale_gradient(u).abs()
    }

    /// Whether lmfit's step at `u`, a share of `u`, tells how the residual changes
    /// with the value: it follows the transform, and is not so small beside the
    /// value's own, as near the middle of a range, that only rounding is left.
    fn tells(self, u: f64, cfg: &LmfitConfig) -> bool {
        let lmfits = cfg.step(u);
        self.misses(u, lmfits) < 0.01 && lmfits > 1e-3 * self.own_step(u, cfg)
    }

    /// Steps of the value at `u` into its range, from a long one down to one that
    /// its rounding is seen in: where each and twice it lead, and by how much.
    /// None for one without bounds.
    fn steps(self, u: f64) -> impl Iterator<Item = [(f64, f64); 2]> {
        let v = self.to_external(u);
        let into = if v - self.min <= self.max - v {
            1.0
        } else {
            -1.0
        };
        let first = match self.unit() {
            0.0 => 0.0,
            unit => (1e-6 * unit).max(1e-10 * v.abs()),
        };
        let to = move |by: f64| {
            let there = self.to_internal(v + into * by);
            (there, self.to_external(there) - v)
        };
        std::iter::successors(Some(first), |by| Some(by / 8.0))
            .take_while(move |&by| by > 30.0 * self.rounding(u))
            .map(move |by| [to(by), to(2.0 * by)])
    }

    /// The bound that the value at `u` is on.
    fn nearest(self, u: f64) -> f64 {
        let v = self.to_external(u);
        let on_min = v - self.min <= self.max - v;
        self.to_internal(if on_min { self.min } else { self.max })
    }

    /// Whether `value`, known to `within`, is on its min or max. That it is near
    /// it by an uncertainty beyond its range, or beyond itself where that has one
    /// side, tells nothing.
    pub(crate) fn on(self, value: f64, within: f64) -> bool {
        let own = if self.two_sided() {
            self.unit()
        } else {
            value.abs().max(self.unit())
        };
        (value - self.min).min(self.max - value) <= ON * within.min(own)
    }

    fn two_sided(self) -> bool {
        self.min.is_finite() && self.max.is_finite()
    }

    /// The coordinate `d` off the bound that `u` is on.
    fn inside(self, u: f64, d: f64) -> f64 {
        if self.two_sided() {
            (FRAC_PI_2 - d).copysign(u)
        } else {
            d
        }
    }
}

/// What [`bounded_leastsq`] found.
pub(crate) struct BoundedFit {
    pub search: LmResult,
    /// The values on their min or max.
    held: Vec<bool>,
    /// The values that change nothing beside one on its min or max.
    lost: Vec<bool>,
    /// The unscaled covariance of the values themselves, 0 with one that is
    /// lost, or those the residual does not change with.
    covar: Result<Vec<Vec<f64>>, Vec<usize>>,
}

/// Why a fit gives none of its values an uncertainty.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NoSpread {
    NoMisfit,
    Search,
    Flat(Vec<usize>),
}

/// How the noise of the data spreads the values of a fit.
#[derive(Default)]
pub(crate) struct Spread {
    misfit: f64,
    covar: Vec<Vec<f64>>,
    /// The values on their min or max: how far the noise takes one of them is
    /// for the bound to say, so it has no uncertainty of its own.
    held: Vec<bool>,
    /// The values that change nothing beside one on its min or max, as the σ²
    /// of a path whose amplitude ended at 0: the noise tells nothing of them.
    lost: Vec<bool>,
}

impl BoundedFit {
    /// What a `search` found by where it ended.
    ///
    /// The covariance is lmfit's, which takes a value for free however near its
    /// bound it is. On the bound itself, where the transform is flat, lmfit's
    /// own sets a slope of nearly 0 against a difference that is not, and what
    /// follows from a value held there gets an uncertainty of any size. There,
    /// and where else lmfit's step does not tell the slope, the difference is
    /// taken over a step of the value itself and set against the value's own
    /// change. All differences are taken with a held value on the bound itself:
    /// where the search stopped, a rounding beside it, would decide what a value
    /// does that acts only through it, as the σ² of a path whose amplitude is
    /// held at 0. On the bound such a value changes the residual by no more than
    /// its rounding, and is left out. The search has its result by now, so a step
    /// that the model refuses tells nothing either.
    ///
    /// Of values that do the same, as two of which the model takes the sum, any
    /// difference is what the steps are off by. lmfit's covariance has one for
    /// each, of no meaning, so the values are [asked](alike) whether they are told
    /// apart; those that are not have none. Where bounds keep all of them from
    /// moving together, one stands for them.
    fn ended<F, E>(
        search: LmResult,
        mut resid: F,
        bounds: &[Bounds],
        cfg: &LmfitConfig,
    ) -> BoundedFit
    where
        F: FnMut(&[f64]) -> Result<Vec<f64>, E>,
    {
        let n = bounds.len();
        let u = &search.x;
        let mut held = held(&mut resid, u, bounds);
        let mut lost = vec![false; n];
        let freedom = search.fvec.len().saturating_sub(n).max(1);
        let noise = search.fnorm / (freedom as f64).sqrt();
        let told = (0..n).all(|j| bounds[j].tells(u[j], cfg));
        let lmfits = search.covar();
        let apart = lmfits.as_ref().is_some_and(|of| {
            (search.ipvt.iter().zip(&search.fjac).enumerate())
                .all(|(k, (&j, r))| of[j][j].sqrt() * enorm(&r[..=k]) < APART)
        });
        let mut stood_for = vec![false; n];
        let covar = loop {
            if n == 0 || !search.converged() {
                break Err(Vec::new());
            }
            let none_held = !held.contains(&true);
            let mut covar = vec![vec![0.0; n]; n];
            let mut flat = Vec::new();
            if let (Some(of), true) = (&lmfits, told && apart && none_held) {
                let slope = |j: usize| bounds[j].scale_gradient(u[j]);
                for (i, row) in covar.iter_mut().enumerate() {
                    (row.iter_mut().enumerate())
                        .for_each(|(j, c)| *c = of[i][j] * slope(i) * slope(j));
                }
            } else {
                let at = at(u, &held, bounds);
                let there = resid(&at).ok().filter(|r| enorm(r).is_finite());
                let end = there.map_or_else(|| (u.clone(), search.fvec.clone()), |r| (at, r));
                let rates = columns(&mut resid, &end, bounds, cfg);
                lost = (rates.iter().zip(&stood_for))
                    .map(|(rate, &other)| rate.is_none() || other)
                    .collect();
                let kept: Vec<usize> = (0..n).filter(|&j| !lost[j]).collect();
                let slopes = rates.iter().zip(&lost).filter(|(_, lost)| !**lost);
                let slopes = slopes.filter_map(|(rate, _)| Some(rate.as_ref()?.slope.clone()));
                let mut end = search.of(&kept, slopes.collect());
                for (k, r) in end.fjac.iter_mut().enumerate() {
                    // Not even a rounding is left of it beside the others.
                    if r[k] == 0.0 {
                        r[k] = f64::EPSILON * enorm(&r[..k]);
                    }
                }
                let Some(of) = end.covar() else {
                    break Err(end.flat().into_iter().map(|k| kept[k]).collect());
                };
                for (row, &i) in of.iter().zip(&kept) {
                    row.iter().zip(&kept).for_each(|(c, &j)| covar[i][j] = *c);
                }
                flat = alike(&covar, &rates);
            }
            let near = |&j: &usize| {
                let within = match flat.contains(&j) {
                    true => f64::INFINITY,
                    false => noise * covar[j][j].sqrt(),
                };
                !held[j] && !lost[j] && bounds[j].on(bounds[j].to_external(u[j]), within)
            };
            let near: Vec<usize> = (0..n).filter(near).collect();
            if !near.is_empty() {
                near.into_iter().for_each(|j| held[j] = true);
                continue;
            }
            // Which way each of them can go: up from its min and down from its max.
            let ways: Vec<f64> = (0..n)
                .map(|j| match bounds[j].to_external(u[j]) {
                    _ if !held[j] => 0.0,
                    v if v - bounds[j].min <= bounds[j].max - v => 1.0,
                    _ => -1.0,
                })
                .collect();
            if let Some(&last) = flat.last()
                && !moves(&covar, &flat, &ways)
            {
                stood_for[last] = true;
                continue;
            }
            let untold = |j: &usize| flat.contains(j) || none_held && lost[*j];
            let untold: Vec<usize> = (0..n).filter(untold).collect();
            break if !untold.is_empty() {
                Err(untold)
            } else if none_held && told && lmfits.is_none() {
                Err(search.flat())
            } else {
                Ok(covar)
            };
        };
        BoundedFit {
            search,
            held,
            lost,
            covar,
        }
    }

    /// The spread of the values by noise of the variance `noise`, in a fit with
    /// this `misfit` (see [`uncertainty`]).
    pub(crate) fn spread(&self, noise: f64, misfit: f64) -> Result<Spread, NoSpread> {
        if exact_fit(misfit) {
            return Err(NoSpread::NoMisfit);
        }
        if !self.search.converged() {
            return Err(NoSpread::Search);
        }
        let mut covar = self.covar.clone().map_err(NoSpread::Flat)?;
        covar.iter_mut().flatten().for_each(|c| *c *= noise);
        let unknown = |&i: &usize| !self.lost[i] && uncertainty(covar[i][i], misfit).is_none();
        let flat: Vec<usize> = (0..covar.len()).filter(unknown).collect();
        if !flat.is_empty() {
            return Err(NoSpread::Flat(flat));
        }
        Ok(Spread {
            misfit,
            covar,
            held: self.held.clone(),
            lost: self.lost.clone(),
        })
    }
}

/// The values at `u`, those `held` on the bound itself.
fn at(u: &[f64], held: &[bool], bounds: &[Bounds]) -> Vec<f64> {
    let place = |((&u, &held), b): ((&f64, &bool), &Bounds)| match held {
        true => b.nearest(u),
        false => b.to_internal(b.to_external(u)),
    };
    u.iter().zip(held).zip(bounds).map(place).collect()
}

/// Which of the values at `u` are on a bound, or better there where the
/// transform is too flat to take them to it.
fn held<F, E>(resid: &mut F, u: &[f64], bounds: &[Bounds]) -> Vec<bool>
where
    F: FnMut(&[f64]) -> Result<Vec<f64>, E>,
{
    let within = |(&u, b): (&f64, &Bounds)| b.within(u, AT);
    let mut held: Vec<bool> = u.iter().zip(bounds).map(within).collect();
    for j in (0..u.len()).filter(|&j| bounds[j].within(u[j], FLAT)) {
        let mut misfit =
            |held: &[bool]| resid(&at(u, held, bounds)).map_or(f64::NAN, |r| enorm(&r));
        let mut on = held.clone();
        on[j] = true;
        if !held[j] && misfit(&on) < misfit(&held) {
            held = on;
        }
    }
    held
}

/// Which of the values do no more than others do: when one of them moves and the
/// others follow, the residual changes by no more than their `rates` are off by.
/// Each is taken by what it changes the residual by, so that one which only
/// correlates with them is not among them.
fn alike(covar: &[Vec<f64>], rates: &[Option<Rate>]) -> Vec<usize> {
    let sizes: Vec<f64> = rates.iter().map(size).collect();
    let flat = |&j: &usize| {
        let alone = covar[j][j] * sizes[j];
        let with = |(k, rate): (usize, &Option<Rate>)| {
            let off = rate.as_ref().map_or(0.0, |rate| rate.off / sizes[k]);
            off * (covar[k][j].abs() * sizes[k] / alone).min(1.0)
        };
        let off: f64 = rates.iter().enumerate().map(with).sum();
        alone > 0.0 && 1.0 <= TELLS * covar[j][j].sqrt() * sizes[j] * off
    };
    (0..covar.len()).filter(flat).collect()
}

/// Whether some of the values that are `flat` can move with the others of them,
/// when those on a bound go only their `ways` and the others, 0 there, go both.
fn moves(covar: &[Vec<f64>], flat: &[usize], ways: &[f64]) -> bool {
    let to = |j: usize, k: usize| covar[k][j] / (covar[j][j] * covar[k][k]).sqrt();
    let open = |j: usize, way: f64| (flat.iter()).all(|&k| way * ways[k] * to(j, k) > -0.1);
    (flat.iter()).any(|&j| ways[j] == 0.0 || open(j, 1.0) || open(j, -1.0))
}

/// How the residual changes with a value.
struct Rate {
    /// By a step and one twice as long: over one it is off by the bend, and two
    /// values that do the same would seem to differ.
    slope: Vec<f64>,
    /// How far the slopes over the two are apart.
    off: f64,
}

fn size(rate: &Option<Rate>) -> f64 {
    rate.as_ref().map_or(0.0, |rate| enorm(&rate.slope))
}

/// How the residual changes with each value from `end`, as [`column()`]: over
/// lmfit's step where that tells it, or else over one of the value itself. That
/// of one without bounds is what lmfit takes at 0, beside which a share of the
/// value is none.
fn columns<F, E>(
    resid: &mut F,
    end: &(Vec<f64>, Vec<f64>),
    bounds: &[Bounds],
    cfg: &LmfitConfig,
) -> Vec<Option<Rate>>
where
    F: FnMut(&[f64]) -> Result<Vec<f64>, E>,
{
    let of = |(j, (b, &u)): (usize, (&Bounds, &f64))| {
        let by = |h: f64| (u + h, b.scale_gradient(u) * h);
        let over = |h: f64| [by(h), by(2.0 * h)];
        let lmfits = b.tells(u, cfg).then(|| over(cfg.step(u)));
        let at_0 = (b.unit() == 0.0).then(|| over(cfg.step(0.0)));
        let steps = lmfits.into_iter().chain(at_0).chain(b.steps(u));
        column(resid, end, j, steps)
    };
    bounds.iter().zip(&end.0).enumerate().map(of).collect()
}

/// How the residual changes with the variable `j` from `end`, its variables and
/// its residual. Each of the `steps` is where the variable goes and how much the
/// value changes by that, and the same of one twice as long: the first over
/// which both have one slope is taken, or else the one that comes nearest.
/// `None` where that is not near, as the slopes of rounding are not.
fn column<F, E>(
    resid: &mut F,
    end: &(Vec<f64>, Vec<f64>),
    j: usize,
    steps: impl IntoIterator<Item = [(f64, f64); 2]>,
) -> Option<Rate>
where
    F: FnMut(&[f64]) -> Result<Vec<f64>, E>,
{
    let mut rate = |(to, by): (f64, f64)| {
        let mut x = end.0.clone();
        x[j] = to;
        let there = resid(&x).ok()?;
        let change = there.iter().zip(&end.1).map(|(a, b)| (a - b) / by);
        Some(change.collect::<Vec<f64>>())
    };
    let mut nearest = (0.5, None);
    for [once, twice] in steps {
        let (Some(once), Some(twice)) = (rate(once), rate(twice)) else {
            continue;
        };
        let bend: Vec<f64> = once.iter().zip(&twice).map(|(a, b)| a - b).collect();
        let most = enorm(&once).max(enorm(&twice));
        let off = enorm(&bend).max(f64::EPSILON * most);
        let apart = off / most;
        if apart < nearest.0 {
            let slope = once.iter().zip(&bend).map(|(a, b)| a + b).collect();
            nearest = (apart, Some(Rate { slope, off }));
        }
        if apart < 0.01 {
            break;
        }
    }
    nearest.1
}

impl Spread {
    /// The spread of the `values` of a linear fit, each in `bounds`, with which
    /// the residual changes by the columns of `rates`; `noise` and `misfit` as
    /// for [`BoundedFit::spread`]. `None` where the noise tells none of them:
    /// without misfit, without values, or with a mix of them that changes the
    /// residual by no more than its `rounding`.
    pub(crate) fn linear(
        rates: &DMatrix<f64>,
        values: &[f64],
        bounds: Bounds,
        rounding: f64,
        noise: f64,
        misfit: f64,
    ) -> Option<Spread> {
        let n = values.len();
        if exact_fit(misfit) || n == 0 || rates.nrows() < n {
            return None;
        }
        let r = rates.clone().qr().r();
        if r.diagonal().iter().any(|d| d.abs() <= rounding) {
            return None;
        }
        let back = r.solve_upper_triangular(&DMatrix::identity(n, n))?;
        let between = |i: usize, j: usize| back.row(i).dot(&back.row(j)) * noise;
        let covar: Vec<Vec<f64>> = (0..n)
            .map(|i| (0..n).map(|j| between(i, j)).collect())
            .collect();
        let on = |(i, &v): (usize, &f64)| bounds.on(v, covar[i][i].sqrt());
        Some(Spread {
            misfit,
            held: values.iter().enumerate().map(on).collect(),
            lost: vec![false; n],
            covar,
        })
    }

    /// The uncertainty of what changes by `slopes` with the values, `None` when
    /// it changes with none but those on their bounds, or with one that is lost.
    pub(crate) fn of(&self, slopes: &[f64]) -> Option<f64> {
        let mut with = (0..slopes.len()).filter(|&i| slopes[i] != 0.0 && !self.held[i]);
        if with.clone().next().is_none() || with.any(|i| self.lost[i]) {
            return None;
        }
        let mut variance = 0.0;
        for (row, a) in self.covar.iter().zip(slopes) {
            for (c, b) in row.iter().zip(slopes) {
                variance += a * c * b;
            }
        }
        uncertainty(variance, self.misfit)
    }

    /// The values on their min or max.
    pub(crate) fn held(&self) -> Vec<usize> {
        (0..self.held.len()).filter(|&i| self.held[i]).collect()
    }

    /// The values that change nothing beside those.
    pub(crate) fn lost(&self) -> Vec<usize> {
        (0..self.held.len())
            .filter(|&i| self.lost[i] && !self.held[i])
            .collect()
    }

    /// The uncertainty of each value.
    pub(crate) fn each(&self) -> Vec<Option<f64>> {
        let of = |i: usize| self.between(i, i).and_then(|v| uncertainty(v, self.misfit));
        (0..self.held.len()).map(of).collect()
    }

    /// The covariance of two values, `None` with one on its bound or lost.
    pub(crate) fn between(&self, i: usize, j: usize) -> Option<f64> {
        let told = |i: usize| !self.held[i] && !self.lost[i];
        (told(i) && told(j)).then(|| self.covar[i][j])
    }
}

/// A Gauss-Newton step of the values.
struct Onward {
    to: Vec<f64>,
    /// The share of χ² that it takes if the residual is linear in the values.
    share: f64,
    /// How many times what the slopes and the rounding of the values are off by
    /// it changes the residual.
    told: f64,
}

/// A place in a search of the values themselves, with how the residual changes
/// from there with each, `None` where that is not told.
struct Place {
    x: Vec<f64>,
    fvec: Vec<f64>,
    rates: Vec<Option<Rate>>,
}

impl Place {
    fn at<F, E>(
        (x, fvec): (Vec<f64>, Vec<f64>),
        resid: &mut F,
        bounds: &[Bounds],
        cfg: &LmfitConfig,
    ) -> Place
    where
        F: FnMut(&[f64]) -> Result<Vec<f64>, E>,
    {
        let end = (x, fvec);
        let rates = columns(resid, &end, bounds, cfg);
        let (x, fvec) = end;
        Place { x, fvec, rates }
    }

    /// How much the residual changes with each value.
    fn sizes(&self) -> Vec<f64> {
        self.rates.iter().map(size).collect()
    }

    /// A Gauss-Newton step of the values inside their `bounds`. `damp` shortens it,
    /// as Levenberg and Marquardt do, by the `sizes` of the most that each has
    /// changed the residual.
    fn onward(&self, bounds: &[Bounds], damp: f64, sizes: &[f64]) -> Onward {
        let (n, misfit) = (bounds.len(), enorm(&self.fvec));
        if misfit == 0.0 {
            return Onward {
                to: self.x.clone(),
                share: 0.0,
                told: 0.0,
            };
        }
        // In units of the misfit and, for a value, of what changes it by that.
        let unit: Vec<f64> = (sizes.iter())
            .map(|&s| if s > 0.0 { misfit / s } else { 1.0 })
            .collect();
        let off = |j: usize| (self.rates[j].as_ref()).map_or(0.0, |r| r.off / misfit * unit[j]);
        // The whole step tells what is left to go: not by a mix of values that does
        // no more than their slopes are off by.
        let trusted = |j: usize| if damp > 0.0 { 0.0 } else { TELLS * off(j) };
        let damp = damp.max(SEEN.powi(2));
        let of = DMatrix::from_fn(self.fvec.len(), n + 1, |i, j| match self.rates.get(j) {
            Some(rate) => rate.as_ref().map_or(0.0, |r| r.slope[i] / misfit * unit[j]),
            None => -self.fvec[i] / misfit,
        });
        let r = of.qr().r();
        let m = r.nrows();
        let (a, y) = (r.columns(0, n), r.column(n));
        let value: Vec<f64> = (self.x.iter().zip(bounds))
            .map(|(&u, b)| b.to_external(u))
            .collect();
        let step = Linear {
            a: DMatrix::from_fn(m + n, n, |i, j| match i.checked_sub(m) {
                None => a[(i, j)],
                Some(i) if i == j => damp.sqrt().hypot(trusted(j)),
                Some(_) => 0.0,
            }),
            y: DVector::from_fn(m + n, |i, _| if i < m { y[i] } else { 0.0 }),
            bounds: (0..n)
                .map(|j| Bounds {
                    min: (bounds[j].min - value[j]) / unit[j],
                    max: (bounds[j].max - value[j]) / unit[j],
                })
                .collect(),
            whole: false,
        };
        let (step, _) = step.solve(DVector::zeros(n));
        let to = |j: usize| bounds[j].to_internal(value[j] + step[j] * unit[j]);
        let change = a * &step;
        let rounding = |j: usize| bounds[j].rounding(self.x[j]) / unit[j];
        let off = |j: usize| off(j) * step[j].abs() + a.column(j).norm() * rounding(j);
        Onward {
            to: (0..n).map(to).collect(),
            share: 1.0 - (&change - y).norm_squared(),
            told: change.norm() / (0..n).map(off).sum::<f64>().max(f64::MIN_POSITIVE),
        }
    }
}

/// `search`, which ended or, with an error, began at `start`, led on to a minimum:
/// to where a whole Gauss-Newton step of the values inside their `bounds` takes no
/// more than [`LEFT`] of χ², or changes no more than their slopes and rounding are
/// off by. lmfit's asks this only of the step it takes, which may be cut short. A
/// search that does not get there has not converged.
fn to_a_minimum<F, E>(
    search: Result<LmResult, E>,
    start: &[f64],
    resid: &mut F,
    bounds: &[Bounds],
    cfg: &LmfitConfig,
) -> Result<LmResult, E>
where
    F: FnMut(&[f64]) -> Result<Vec<f64>, E>,
{
    let nfev = Cell::new(0);
    let mut resid = |x: &[f64]| {
        nfev.set(nfev.get() + 1);
        resid(x)
            .ok()
            .filter(|r| enorm(r).powi(2).is_finite())
            .ok_or(())
    };
    let (begun, from) = match &search {
        Ok(end) => {
            let on = at(&end.x, &held(&mut resid, &end.x, bounds), bounds);
            let there = resid(&on).ok().filter(|r| enorm(r) <= end.fnorm);
            let beside = || {
                (
                    at(&end.x, &vec![false; end.x.len()], bounds),
                    end.fvec.clone(),
                )
            };
            (end.nfev, there.map_or_else(beside, |r| (on, r)))
        }
        Err(_) => match resid(start) {
            Ok(there) => (0, (start.to_vec(), there)),
            Err(()) => return search,
        },
    };
    if !enorm(&from.1).powi(2).is_finite() {
        return search;
    }
    let n = bounds.len();
    let mut place = Place::at(from, &mut resid, bounds, cfg);
    let ended = |step: &Onward, least| step.share <= least || step.told <= 1.0;
    let mut sizes = place.sizes();
    let mut left = place.onward(bounds, 0.0, &sizes);
    let widen = |sizes: &mut Vec<f64>, by: &Place| {
        let each = sizes.iter_mut().zip(by.sizes());
        each.for_each(|(most, size)| *most = size.max(*most));
    };
    if !ended(&left, LEFT)
        && let Ok(there) = resid(start)
    {
        let from = (start.to_vec(), there);
        widen(&mut sizes, &Place::at(from, &mut resid, bounds, cfg));
        left = place.onward(bounds, 0.0, &sizes);
    }
    if ended(&left, LEFT) && search.as_ref().is_ok_and(LmResult::converged) {
        return search;
    }
    let (mut damp, mut harder) = (1e-3, 2.0);
    while !ended(&left, cfg.ftol) && damp < 1e12 && nfev.get() < cfg.maxfev(n) {
        let Onward { to, share, .. } = place.onward(bounds, damp, &sizes);
        let took = |r: &Vec<f64>| 1.0 - (enorm(r) / enorm(&place.fvec)).powi(2);
        let there = resid(&to).ok().map(|r| (took(&r) / share, r));
        if let Some((kept, there)) = there.filter(|(kept, _)| *kept > 1e-4) {
            damp *= (1.0 - (2.0 * kept - 1.0).powi(3)).clamp(0.1, 2.0);
            harder = 2.0;
            place = Place::at((to, there), &mut resid, bounds, cfg);
            widen(&mut sizes, &place);
            left = place.onward(bounds, 0.0, &sizes);
        } else {
            damp *= harder;
            harder *= 2.0;
        }
    }
    let m = place.fvec.len();
    let slope = |(j, rate): (usize, Option<Rate>)| {
        let by = bounds[j].scale_gradient(place.x[j]);
        rate.map_or(vec![0.0; m], |r| r.slope.iter().map(|r| r * by).collect())
    };
    let fjac = place.rates.into_iter().enumerate().map(slope).collect();
    let end = LmResult {
        fnorm: enorm(&place.fvec),
        x: place.x,
        fvec: place.fvec,
        nfev: begun + nfev.get(),
        info: if left.share <= LEFT || left.told <= TELLS {
            1
        } else {
            5
        },
        ipvt: Vec::new(),
        fjac: Vec::new(),
    };
    Ok(end.of(&(0..n).collect::<Vec<_>>(), fjac))
}

/// [`lmfit_leastsq`] of values with `bounds`, in their internal coordinates.
///
/// lmfit's search takes its steps by the internal coordinate, which tells nothing
/// of the value's own scale: it is 0 in the middle of a range, and its rounding is
/// that of a wide one. So whether it ended in a minimum is asked of the values
/// themselves, and from any other end [they are searched](to_a_minimum). The
/// misfit is never above lmfit's, and a fit without bounds is lmfit's search and
/// no more.
///
/// On a bound the transform is flat: from there lmfit's search keeps the value or
/// leaves by rounding, and may run off. A start there is searched from inside too,
/// as is the best end while that takes more off the misfit.
pub(crate) fn bounded_leastsq<F, E>(
    mut resid: F,
    x0: &[f64],
    bounds: &[Bounds],
    cfg: &LmfitConfig,
    nonfinite: impl Fn() -> E,
) -> Result<BoundedFit, E>
where
    F: FnMut(&[f64]) -> Result<Vec<f64>, E>,
{
    let bounded = bounds.iter().any(|b| b.unit() > 0.0);
    let search = |resid: &mut F, start: &[f64]| {
        let lmfits = lmfit_leastsq(&mut *resid, start, cfg, &nonfinite);
        if !bounded || lmfits.as_ref().is_ok_and(|end| end.info == 0) {
            return lmfits;
        }
        to_a_minimum(lmfits, start, resid, bounds, cfg)
    };
    let mut best = search(&mut resid, x0);
    let mut from = x0.to_vec();
    let mut before = f64::INFINITY;
    let mut inside = x0.to_vec();
    while let Some(start) = off_the_bounds(&mut resid, &from, bounds) {
        let misfit = |r: &Result<LmResult, E>| r.as_ref().map_or(f64::INFINITY, |r| r.fnorm);
        let other = search(&mut resid, &start);
        if before == f64::INFINITY {
            inside = start;
        }
        if misfit(&other) < misfit(&best) || best.is_err() {
            best = other;
        }
        let Ok(end) = &best else { break };
        if end.fnorm >= 0.9 * before {
            break;
        }
        before = end.fnorm;
        from = (end.x.iter().zip(bounds))
            .map(|(&u, b)| b.to_internal(b.to_external(u)))
            .collect();
    }
    let fit = BoundedFit::ended(best?, &mut resid, bounds, cfg);
    if !bounded || (fit.covar.is_ok() && !fit.lost.contains(&true)) {
        return Ok(fit);
    }
    // No step says where a value should be that changes nothing at the end.
    let other = to_a_minimum(Err(nonfinite()), &inside, &mut resid, bounds, cfg);
    match other.ok().filter(|other| other.fnorm < fit.search.fnorm) {
        Some(other) => Ok(BoundedFit::ended(other, resid, bounds, cfg)),
        None => Ok(fit),
    }
}

/// `x` with each variable that is on a bound, or as good as, moved inside, `None`
/// when none is.
fn off_the_bounds<F, E>(resid: &mut F, x: &[f64], bounds: &[Bounds]) -> Option<Vec<f64>>
where
    F: FnMut(&[f64]) -> Result<Vec<f64>, E>,
{
    let mut on: Vec<usize> = (0..x.len())
        .filter(|&j| bounds[j].within(x[j], FLAT))
        .collect();
    if on.is_empty() {
        return None;
    }
    let mut x = x.to_vec();
    // One without effect waits for the others: σ² has none at an amplitude of 0.
    loop {
        let waiting = on.len();
        on.retain(|&j| {
            let step = step_inside(resid, &x, j, bounds[j]);
            if let Some(d) = step {
                x[j] = bounds[j].inside(x[j], d);
            }
            step.is_none()
        });
        if on.len() == waiting {
            break;
        }
    }
    for j in on {
        x[j] = bounds[j].inside(x[j], INSIDE);
    }
    Some(x)
}

/// How far inside the variable `j`, on a bound at `x`, changes the residual by
/// half its norm, or by half of the most it can. `None` when it has no effect.
fn step_inside<F, E>(resid: &mut F, x: &[f64], j: usize, bounds: Bounds) -> Option<f64>
where
    F: FnMut(&[f64]) -> Result<Vec<f64>, E>,
{
    let here = resid(x).ok()?;
    let half = 0.5 * enorm(&here);
    let mut at = x.to_vec();
    let mut difference = |d: f64| {
        at[j] = bounds.inside(x[j], d);
        let there = resid(&at).ok()?;
        let by: Vec<f64> = there.iter().zip(&here).map(|(a, b)| a - b).collect();
        Some(enorm(&by)).filter(|c| c.is_finite())
    };
    // A model that is refused or not finite there has changed too much.
    let mut change = |d: f64| difference(d).unwrap_or(f64::INFINITY);

    let mut d = INSIDE;
    while d > 1e-8 && change(d) > half {
        d /= 2.0;
    }
    if d < INSIDE {
        return Some(d);
    }
    let furthest = if bounds.two_sided() { PI } else { 1e4 };
    let mut tried = Vec::new();
    while d < furthest {
        let c = change(d);
        if c > half {
            break;
        }
        tried.push((d, c));
        d *= 2.0;
    }
    let most = tried.iter().fold(0.0, |most: f64, t| most.max(t.1));
    let mut enough = tried.iter().filter(|t| most > 0.0 && t.1 >= 0.5 * most);
    enough.next().map(|t| t.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: f64 = f64::INFINITY;
    type Fit<T> = Result<T, ()>;

    /// The search `by` for a height and a rate, 2 and 0.05 in the data, from 1
    /// and from `start` in `bounds`, and the evaluations it took.
    fn search(
        by: impl Fn(&mut dyn FnMut(&[f64]) -> Fit<Vec<f64>>, &[f64], &[Bounds]) -> Fit<LmResult>,
        start: f64,
        bounds: Bounds,
    ) -> (Fit<LmResult>, usize) {
        let free = Bounds {
            min: -NONE,
            max: NONE,
        };
        let mut evaluations = 0;
        let mut resid = |u: &[f64]| {
            evaluations += 1;
            let (height, rate) = (u[0], bounds.to_external(u[1]));
            let data = |t: f64| 2.0 * (-0.05 * t).exp() + 0.01 * (1.7 * t).sin();
            let miss = |t: f64| height * (-rate * t).exp() - data(t);
            Ok((0..20).map(|t| miss(f64::from(t))).collect())
        };
        let x0 = [1.0, bounds.to_internal(start)];
        let found = by(&mut resid, &x0, &[free, bounds]);
        (found, evaluations)
    }

    /// Whatever its uncertainty, a value far from an end by the range, or by its
    /// own size where there is no other, is not on it.
    #[test]
    fn a_value_is_on_a_bound_near_it_both_by_its_uncertainty_and_its_range() {
        for (min, max, end, own) in [
            (0.0, 1.0, 0.0, 1.0),
            (0.0, 1.0, 1.0, 1.0),
            (-5.0, 1e4, -5.0, 1e4),
            (0.0, NONE, 0.0, 1.0),
            (-NONE, 0.0, 0.0, 1.0),
            (1e6, NONE, 1e6, 1e6),
            (-NONE, -1e6, -1e6, 1e6),
        ] {
            let b = Bounds { min, max };
            let into = if end == min { 1.0 } else { -1.0 };
            for within in [1e-3 * own, 0.9 * own, own, 1e3 * own, 1e12 * own, NONE] {
                let near = ON * within.min(own);
                let on = |share: f64| b.on(end + into * share * near, within);
                assert!(on(0.0) && on(0.99), "{b:?} {within}");
                assert!(!on(1.01), "{b:?} {within}");
            }
        }
        let free = Bounds {
            min: -NONE,
            max: NONE,
        };
        assert!(!free.on(0.0, 1.0) && !free.on(0.0, NONE));
    }

    #[test]
    fn a_start_off_the_bounds_is_lmfits_search_and_no_more() {
        let cfg = LmfitConfig::default();
        let cases = [
            (0.0, NONE, 0.0, true),
            (0.0, NONE, 3e-14, true),
            (0.0, NONE, 1e-9, false),
            (0.0, NONE, 1e-7, false),
            (0.0, NONE, 0.3, false),
            (0.1, NONE, 0.1, true),
            (-NONE, 0.0, 0.0, true),
            (-NONE, 0.3, 0.3, true),
            (-NONE, 0.3, 0.3 - 1e-7, false),
            (0.0, 1.0, 1.0, true),
            (0.0, 1.0, 1e-7, false),
            (0.0, 1e-3, 0.0, true),
            (0.0, 1e-3, 1e-10, false),
            (-NONE, NONE, 0.0, false),
        ];
        let mut led_on = Vec::new();
        for (min, max, start, on) in cases {
            let bounds = Bounds { min, max };
            let what = format!("{start} in {bounds:?}");
            assert_eq!(bounds.within(bounds.to_internal(start), FLAT), on, "{what}");
            let (lmfits, least) = search(|r, x, _| lmfit_leastsq(r, x, &cfg, || ()), start, bounds);
            let (ours, evaluations) = search(
                |r, x, b| bounded_leastsq(r, x, b, &cfg, || ()).map(|f| f.search),
                start,
                bounds,
            );
            if on {
                let misfit = |fit: Fit<LmResult>| fit.map_or(NONE, |r| r.fnorm);
                let ours = misfit(ours);
                assert!(ours.is_finite() && ours <= misfit(lmfits), "{what}");
                assert!(evaluations > least, "{what}");
            } else {
                let Ok(lmfits) = lmfits else {
                    assert!(ours.unwrap().fnorm < 0.04, "{what}");
                    continue;
                };
                let ours = ours.unwrap();
                if 1.0 - (ours.fnorm / lmfits.fnorm).powi(2) > LEFT {
                    led_on.push(start);
                    continue;
                }
                let end = |r: LmResult| (r.x, r.fnorm, r.nfev);
                assert_eq!(end(ours), end(lmfits), "{what}");
                // of one in a range, whether it is a minimum: one there and two
                // for each variable
                let more = if bounds.unit() > 0.0 { 5 } else { 0 };
                assert_eq!(evaluations, least + more, "{what}");
            }
        }
        // this one has its least on the other bound
        assert_eq!(led_on, [1e-10]);
    }

    /// Everywhere lmfit's step or one of the value itself tells how the residual
    /// changes with it, and only a value at a bound is on it.
    #[test]
    fn a_step_tells_the_change_everywhere_in_a_range() {
        let cfg = LmfitConfig::default();
        let decades = |of: std::ops::Range<i32>| of.map(|d| 10f64.powi(d));
        let mut ranges = vec![(1.0, NONE, 1.0), (-NONE, 1.0, 1.0)];
        for width in decades(-3..13) {
            ranges.push((1.0, 1.0 + width, 1.0));
            ranges.push((1.0 - width, 1.0, 1.0));
            ranges.push((1.0 - width / 2.0, 1.0 + width / 2.0, 1.0));
            ranges.push((-0.3 * width, width, 0.0));
        }
        for (min, max, value) in ranges {
            let b = Bounds { min, max };
            let toward = if value == max { -1.0 } else { 1.0 };
            let middle = if b.two_sided() {
                decades(-17..0)
            } else {
                decades(0..0)
            };
            let off = decades(-15..1).map(|d| b.to_internal(value + toward * d * value.max(1e-3)));
            for u in middle.flat_map(|u| [u, -u]).chain(off).chain([0.0, 0.3]) {
                let what = format!("{b:?} at {u}");
                let v = b.to_external(u);
                let lmfits = cfg.step(u);
                let by = b.to_external(u + lmfits) - v;
                let told = (by / lmfits / b.scale_gradient(u) - 1.0).abs() < 0.01;
                assert!(told || !b.tells(u, &cfg), "{what}");
                let steps: Vec<_> = b.steps(u).flatten().collect();
                assert!(!steps.is_empty(), "{what}");
                for (to, by) in steps {
                    assert_eq!(b.to_external(to) - v, by, "{what}");
                    assert!(by.abs() > 10.0 * b.rounding(u), "{what}: {by}");
                }
                let gap = (v - min).min(max - v);
                let least = f64::EPSILON * v.abs().max(b.unit());
                assert_eq!(b.within(u, AT), gap <= 10.0 * least, "{what}");
            }
        }
    }

    /// The fit of a line, level at `best`, to noise it cannot follow, its
    /// height in `bounds` and either variable first: the uncertainties of the
    /// height and the slope over those of a line free of bounds, and which of
    /// the two is held.
    fn of_a_line(best: f64, bounds: Bounds, order: [usize; 2]) -> ([Option<f64>; 2], [bool; 2]) {
        let free = Bounds {
            min: f64::NEG_INFINITY,
            max: f64::INFINITY,
        };
        let of = order.map(|j| [bounds, free][j]);
        let at = |i: u32| (0.1 * f64::from(i), [0.1, -0.1, -0.1, 0.1][i as usize % 4]);
        let resid = |u: &[f64]| {
            let v = order.map(|j| of[j].to_external(u[j]));
            let miss = |i| v[0] - best + v[1] * at(i).0 + at(i).1;
            Ok::<_, ()>((0..40).map(miss).collect())
        };
        let start = order.map(|j| [bounds.to_internal(best), 0.0][j]);
        let fit = bounded_leastsq(resid, &start, &of, &LmfitConfig::default(), || ()).unwrap();
        let noise = fit.search.fnorm.powi(2) / 38.0;
        let spread = fit.spread(noise, 1.0).unwrap();
        let (each, held) = (spread.each(), spread.held());
        let (mean, squares) = (1.95, (0..40).map(|i| at(i).0.powi(2)).sum::<f64>());
        let about = squares - 40.0 * mean * mean;
        let want = [noise * squares / 40.0 / about, noise / about];
        (
            [0, 1].map(|k| each[order[k]].map(|e| e / want[k].sqrt())),
            order.map(|j| held.contains(&j)),
        )
    }

    #[test]
    fn a_value_on_its_bound_leaves_the_other_its_uncertainty() {
        for at in [0.0, 3.0, -1e4, 1e7] {
            for (min, max, past) in [
                (at, f64::INFINITY, -1.0),
                (at, at + 5.0, -1.0),
                (f64::NEG_INFINITY, at, 1.0),
                (at - 5.0, at, 1.0),
            ] {
                for order in [[0, 1], [1, 0]] {
                    let of = of_a_line(at + past, Bounds { min, max }, order);
                    let ([None, Some(slope)], [true, false]) = of else {
                        panic!("{min} {max} {order:?}: {of:?}");
                    };
                    assert!((slope - 1.0).abs() < 1e-3, "{min} {max} {order:?}: {slope}");
                }
            }
        }
    }

    #[test]
    fn a_value_near_its_bound_is_on_it_by_its_uncertainty() {
        // 0.1 a point, over 40 points and 38 degrees of freedom
        let sigma = 0.0322;
        for max in [f64::INFINITY, 5.0] {
            let bounds = Bounds { min: 0.0, max };
            for (off, held) in [(0.5e-4, true), (2e-4, false), (1.0, false)] {
                let (each, on) = of_a_line(off * sigma, bounds, [0, 1]);
                assert_eq!(on, [held, false], "{off} {max}");
                assert_eq!(each[0].is_none(), held, "{off} {max}");
                // lmfit's own is off by its step where the transform bends
                let near = |e: &Option<f64>| e.is_none_or(|e| (e - 1.0).abs() < 0.01);
                assert!(each.iter().all(near), "{off} {max}: {each:?}");
            }
        }
    }

    #[test]
    fn a_value_is_on_its_bound_up_to_one_distance_from_it() {
        for at in [0.0, 3.0] {
            for (min, max) in [(at, NONE), (at, at + 5.0), (-NONE, at), (at - 5.0, at)] {
                let bounds = Bounds { min, max };
                let on: Vec<bool> = (0..2000)
                    .map(|i| 10f64.powf(-12.0 + f64::from(i) / 200.0))
                    .map(|d| bounds.within(bounds.inside(bounds.to_internal(at), d), FLAT))
                    .collect();
                assert!(on[0] && !on[1999], "{bounds:?}");
                assert!(on.is_sorted_by(|a, b| a >= b), "{bounds:?}");
            }
        }
    }

    /// A level and a decay whose amplitude is on its bound of 0, or as far from
    /// it as a search stops, where its rate is nothing: the level has the
    /// uncertainty it has with the rate fixed, however the misfit is rounded.
    /// The model may refuse a rate, and even the one there.
    #[test]
    fn a_value_that_acts_only_through_one_on_its_bound_is_lost() {
        let free = Bounds {
            min: -NONE,
            max: NONE,
        };
        let rates = [
            (-NONE..=NONE, [false, true, false]),
            (0.5..=0.5, [false, true, false]),
            (1.0..=2.0, [true; 3]),
        ];
        let bounds = [(0.0, NONE), (0.0, 1.0), (-NONE, 0.0), (-1.0, 0.0)];
        let summed = [0.0, 1000.0].map(|summed| bounds.map(|b| (b, summed)));
        let stops: Vec<f64> = (0..200)
            .map(|i| 10f64.powf(-16.0 + f64::from(i) / 20.0))
            .collect();
        for ((min, max), summed) in summed.concat() {
            let of = [free, free, Bounds { min, max }];
            let toward = if min == 0.0 { 1.0 } else { -1.0 };
            let model = |u: &[f64]| {
                let [level, rate, amp] = [0, 1, 2].map(|j| of[j].to_external(u[j]));
                let miss = |i: u32| {
                    let t = 0.1 * f64::from(i);
                    summed + level + amp * (-rate * t).exp() + 0.2 * toward * (-t).exp()
                        - 0.1 * (1.7 * f64::from(i)).sin()
                        - summed
                };
                (0..40).map(miss).collect::<Vec<f64>>()
            };
            let cfg = LmfitConfig::default();
            let start = [0.0, 0.5, of[2].to_internal(0.5 * toward)];
            let fit = bounded_leastsq(|u| Ok::<_, ()>(model(u)), &start, &of, &cfg, || ());
            let decays: Vec<f64> = (0..40).map(|i| (-0.05 * f64::from(i)).exp()).collect();
            let sum = decays.iter().sum::<f64>();
            let squares = decays.iter().map(|d| d * d).sum::<f64>();
            let want = squares / (40.0 * squares - sum * sum);
            let search = fit.unwrap().search;
            for &beside in [0.0].iter().chain(&stops) {
                let mut x = vec![search.x[0], 0.5, of[2].to_internal(beside * toward)];
                let fvec = model(&x);
                let rates_there = (0..3).map(|j| {
                    let (at, h) = (x[j], cfg.step(x[j]));
                    x[j] += h;
                    let moved = model(&x);
                    x[j] = at;
                    moved.iter().zip(&fvec).map(|(a, b)| (a - b) / h).collect()
                });
                let there = search.of(&[0, 1, 2], rates_there.collect());
                let search = LmResult { x, fvec, ..there };
                // of a model that refuses all, only the search tells
                let told = |lost: &[bool; 3]| !lost[0] || beside <= 2e-15;
                for (taken, lost) in rates.iter().filter(|r| told(&r.1)) {
                    let what = format!("{min} {max} {summed} {beside} {taken:?}");
                    let resid = |u: &[f64]| taken.contains(&u[1]).then(|| model(u)).ok_or(());
                    let fit = BoundedFit::ended(search.clone(), resid, &of, &cfg);
                    assert_eq!(fit.held, [false, false, true], "{what}");
                    assert_eq!(fit.lost, *lost, "{what}");
                    let level = fit.covar.unwrap()[0][0];
                    let want = if lost[0] { 0.0 } else { want };
                    assert!(
                        (level - want).abs() <= 1e-3 * want,
                        "{what}: {level} {want}"
                    );
                }
            }
        }
    }

    /// The search from `start` of values that each are in `bounds`.
    fn all_in(
        bounds: Bounds,
        start: &[f64],
        model: impl Fn(&[f64]) -> Vec<f64>,
    ) -> (Vec<f64>, BoundedFit) {
        let of = vec![bounds; start.len()];
        let values = |u: &[f64]| u.iter().map(|&u| bounds.to_external(u)).collect::<Vec<_>>();
        let resid = |u: &[f64]| Ok::<_, ()>(model(&values(u)));
        let x0: Vec<f64> = start.iter().map(|&v| bounds.to_internal(v)).collect();
        let fit = bounded_leastsq(resid, &x0, &of, &LmfitConfig::default(), || ()).unwrap();
        (values(&fit.search.x), fit)
    }

    /// At a kink no step takes what it should, though each may be so short that it
    /// should take next to nothing.
    #[test]
    fn an_end_that_is_no_minimum_has_not_converged() {
        for (min, max) in [(0.0, 1.0), (0.0, NONE), (-NONE, 1.0)] {
            for start in [0.5, 0.5 + 1e-12, 0.9, 0.01] {
                let kink = |v: &[f64]| vec![1.0 + (v[0] - 0.3).abs(), 0.1];
                let (end, fit) = all_in(Bounds { min, max }, &[start], kink);
                let what = format!("{start} in {min}..{max}: {end:?}");
                assert!((end[0] - 0.3).abs() < 1e-3, "{what}");
                let told = fit.spread(1.0, 1.0);
                assert!(matches!(told, Err(NoSpread::Search)), "{what}");
            }
        }
    }

    /// Of a decay by the sum of two rates, only that is known.
    #[test]
    fn values_that_change_nothing_or_the_same_leave_the_misfit_the_least() {
        let decay = |rate: f64| {
            let at = |i: u32| (0.1 * f64::from(i), 0.01 * (1.7 * f64::from(i)).sin());
            let miss = move |i| (-rate * at(i).0).exp() - (-0.7 * at(i).0).exp() + at(i).1;
            (0..40).map(miss).collect::<Vec<f64>>()
        };
        let free = Bounds {
            min: -NONE,
            max: NONE,
        };
        let (rate, least) = all_in(free, &[0.6], |v| decay(v[0]));
        let beside = [0.0, 1e-15, 1e-14, 1e-12, 1e-10, 1e-8, 1e-3];
        for (beside, max) in beside
            .iter()
            .flat_map(|b| [1.0, 1e4, NONE].map(|max| (b, max)))
        {
            for idle in [0.0, 0.5, 0.5 + beside] {
                let middle = 0.5 + beside;
                let bounds = Bounds { min: 0.0, max };
                let sum = |v: &[f64]| decay(v[1] + v[2]);
                let (end, fit) = all_in(bounds, &[idle, middle, middle], sum);
                let what = format!("{middle:e} {idle:e} below {max:e}: {end:?}");
                assert!(fit.search.converged(), "{what}");
                assert!((end[1] + end[2] - rate[0]).abs() < 1e-5, "{what}");
                let over = fit.search.fnorm / least.search.fnorm - 1.0;
                assert!(over < 1e-9, "{what}: {over}");
            }
        }
    }

    #[test]
    fn the_transform_keeps_a_value_in_its_range() {
        for (min, max) in [(1e-15, NONE), (0.1, 0.7), (-NONE, 0.3), (-1e-15, 1e-15)] {
            let b = Bounds { min, max };
            for u in [0.0, 1e-9, 0.1, 1.0, -1.5, 1.57, 1e8] {
                let v = b.to_external(u);
                assert!(min <= v && v <= max, "{b:?} at {u}: {v}");
            }
            for v in [min, max].into_iter().filter(|v| v.is_finite()) {
                assert!((b.to_external(b.to_internal(v)) - v).abs() < 1e-14);
            }
        }
        let free = Bounds {
            min: -NONE,
            max: NONE,
        };
        assert_eq!(free.to_external(1e300), 1e300);
    }
}
