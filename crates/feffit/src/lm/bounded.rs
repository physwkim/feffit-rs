//! lmfit's `leastsq` for values with a range.

use std::f64::consts::{FRAC_PI_2, PI};

use nalgebra::DMatrix;

use super::lmdif::{LmResult, LmfitConfig, enorm, lmfit_leastsq};
use super::{exact_fit, uncertainty};

/// lmfit's snap-to-zero threshold for the internal coordinate (`tiny` in
/// `setup_bounds`): an internal value with `|v| < TINY` is set to exactly 0.
const TINY: f64 = 1.0e-15;

/// How far off a bound, in the internal coordinate, a search starts whose
/// variable gives no better distance.
const INSIDE: f64 = 0.1;

/// How near a bound, in uncertainties of the value, the value is on it. A
/// search whose best is past the bound stops within some 1e-6 of it.
const ON: f64 = 1e-4;

/// How far in the internal coordinate a value on or beside its bound is moved
/// to see what it does to the residual.
const OFF: f64 = 1e-3;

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

    /// Whether the value at `u` is on a bound as far as a search with `cfg`
    /// can tell: the difference it takes there is not the transform's slope, or
    /// is that only by its rounding.
    fn holds(self, u: f64, cfg: &LmfitConfig) -> bool {
        let slope = self.scale_gradient(u);
        let h = cfg.step(u);
        let summed = match (self.min.is_finite(), self.max.is_finite()) {
            (true, true) => self.max - self.min,
            (false, false) => 0.0,
            _ => 1.0,
        };
        let rounding = f64::EPSILON * self.to_external(u).abs().max(summed) / h;
        (self.taken(u, h) - slope).abs().max(rounding) >= 0.1 * slope.abs()
    }

    /// Whether the value at `u` is nearer to a bound than the step [`OFF`] it.
    fn beside(self, u: f64) -> bool {
        self.scale_gradient(u).abs() < self.scale_gradient(self.inside(u, OFF)).abs()
    }

    /// The slope that a difference by the step `h` takes for the transform's.
    fn taken(self, u: f64, h: f64) -> f64 {
        (self.to_external(u + h) - self.to_external(u)) / h
    }

    /// A step from `u` on or near a bound that changes the value by more than
    /// its rounding.
    fn off(self, u: f64) -> f64 {
        let moved = |h: f64| (self.to_external(u + h) - self.to_external(u)).abs();
        let seen = 1e-10 * self.to_external(u).abs();
        let mut steps = (0..32).map(|i| {
            let h = OFF * f64::from(1u32 << i);
            if moved(h) >= moved(-h) { h } else { -h }
        });
        steps.find(|&h| moved(h) > seen).unwrap_or(OFF)
    }

    /// The bound that the value at `u` is on.
    fn nearest(self, u: f64) -> f64 {
        let v = self.to_external(u);
        let on_min = v - self.min <= self.max - v;
        self.to_internal(if on_min { self.min } else { self.max })
    }

    /// Whether `value`, known to `within`, is on its min or max.
    pub(crate) fn on(self, value: f64, within: f64) -> bool {
        (value - self.min).min(self.max - value) <= ON * within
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
    /// follows from a value held there gets an uncertainty of any size; beside
    /// it, lmfit's step may change the residual by no more than its rounding.
    /// The difference is therefore taken over a longer step there, and set
    /// against the value's own change. All differences are taken with a held
    /// value on the bound itself: where the search stopped, a rounding beside
    /// it, would decide what a value does that acts only through it, as the σ²
    /// of a path whose amplitude is held at 0. On the bound such a value changes
    /// the residual by no more than its rounding, and is left out. The search
    /// has its result by now, so a step that the model refuses tells nothing
    /// either.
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
        let mut held: Vec<bool> = (0..n).map(|j| bounds[j].holds(u[j], cfg)).collect();
        let mut lost = vec![false; n];
        let freedom = search.fvec.len().saturating_sub(n).max(1);
        let noise = search.fnorm / (freedom as f64).sqrt();
        let lmfits = search.covar().filter(|_| n > 0);
        let covar = loop {
            if n == 0 || !search.converged() {
                break Err(Vec::new());
            }
            let slope = |j: usize| bounds[j].scale_gradient(u[j]);
            let mut covar = vec![vec![0.0; n]; n];
            if let (Some(of), false) = (&lmfits, held.contains(&true)) {
                for (i, row) in covar.iter_mut().enumerate() {
                    (row.iter_mut().enumerate())
                        .for_each(|(j, c)| *c = of[i][j] * slope(i) * slope(j));
                }
            } else {
                let at: Vec<f64> = (0..n)
                    .map(|j| {
                        if held[j] {
                            bounds[j].nearest(u[j])
                        } else {
                            u[j]
                        }
                    })
                    .collect();
                let there = resid(&at).ok().filter(|r| enorm(r).is_finite());
                let end = there.map_or_else(|| (u.clone(), search.fvec.clone()), |r| (at, r));
                let mut column = |j: usize| {
                    if !held[j] && !bounds[j].beside(u[j]) {
                        return column(&mut resid, &end, j, cfg.step(u[j]), |h| slope(j) * h);
                    }
                    let by = |h: f64| bounds[j].taken(end.0[j], h) * h;
                    column(&mut resid, &end, j, bounds[j].off(end.0[j]), by)
                };
                let columns: Vec<_> = (0..n).map(&mut column).collect();
                lost = columns.iter().map(Option::is_none).collect();
                let told: Vec<usize> = (0..n).filter(|&j| !lost[j]).collect();
                let end = search.of(&told, columns.into_iter().flatten().collect());
                let Some(of) = end.covar() else {
                    break Err(end.flat().into_iter().map(|k| told[k]).collect());
                };
                for (row, &i) in of.iter().zip(&told) {
                    row.iter().zip(&told).for_each(|(c, &j)| covar[i][j] = *c);
                }
            }
            let near = |&j: &usize| {
                let within = noise * covar[j][j].sqrt();
                !held[j] && !lost[j] && bounds[j].on(bounds[j].to_external(u[j]), within)
            };
            let near: Vec<usize> = (0..n).filter(near).collect();
            if !near.is_empty() {
                near.into_iter().for_each(|j| held[j] = true);
            } else if lmfits.is_none() && !held.contains(&true) {
                break Err(search.flat());
            } else {
                break Ok(covar);
            }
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

/// How the residual changes with the variable `j` from `end`, its variables and
/// its residual, by differences over `h` and `2h`, which change the value `by` so
/// much. `None` where they are not of one slope, as those of rounding are not.
fn column<F, E>(
    resid: &mut F,
    end: &(Vec<f64>, Vec<f64>),
    j: usize,
    h: f64,
    by: impl Fn(f64) -> f64,
) -> Option<Vec<f64>>
where
    F: FnMut(&[f64]) -> Result<Vec<f64>, E>,
{
    let mut rate = |h: f64| {
        let mut x = end.0.clone();
        x[j] += h;
        let there = resid(&x).ok()?;
        let change = there.iter().zip(&end.1).map(|(a, b)| (a - b) / by(h));
        Some(change.collect::<Vec<f64>>())
    };
    let (once, twice) = (rate(h)?, rate(2.0 * h)?);
    let apart: Vec<f64> = once.iter().zip(&twice).map(|(a, b)| a - b).collect();
    (enorm(&apart) < 0.5 * enorm(&once).max(enorm(&twice))).then_some(once)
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

/// [`lmfit_leastsq`] of values with `bounds`, in their internal coordinates.
///
/// The transform is flat on a bound: from there lmfit's search keeps the value
/// or leaves by rounding, and may run off. A start on a bound is therefore
/// searched a second time from inside it, as is the best end while that takes
/// more off the misfit, and the least misfit is kept: it is never above
/// lmfit's. A start off the bounds is lmfit's search and no more.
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
    let misfit = |r: &Result<LmResult, E>| r.as_ref().map_or(f64::INFINITY, |r| r.fnorm);
    let mut best = lmfit_leastsq(&mut resid, x0, cfg, &nonfinite);
    let mut from = x0.to_vec();
    let mut before = f64::INFINITY;
    while let Some(start) = off_the_bounds(&mut resid, &from, bounds, cfg) {
        let next = lmfit_leastsq(&mut resid, &start, cfg, &nonfinite);
        if best.is_err() || misfit(&next) < misfit(&best) {
            best = next;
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
    Ok(BoundedFit::ended(best?, resid, bounds, cfg))
}

/// `x` with each variable that is on a bound moved inside, `None` when none is.
fn off_the_bounds<F, E>(
    resid: &mut F,
    x: &[f64],
    bounds: &[Bounds],
    cfg: &LmfitConfig,
) -> Option<Vec<f64>>
where
    F: FnMut(&[f64]) -> Result<Vec<f64>, E>,
{
    let mut on: Vec<usize> = (0..x.len())
        .filter(|&j| bounds[j].holds(x[j], cfg))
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
            let curve = |t: f64| height * (-rate * t).exp() - 2.0 * (-0.05 * t).exp();
            Ok((0..20).map(|t| curve(f64::from(t))).collect())
        };
        let x0 = [1.0, bounds.to_internal(start)];
        let found = by(&mut resid, &x0, &[free, bounds]);
        (found, evaluations)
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
        for (min, max, start, on) in cases {
            let bounds = Bounds { min, max };
            let what = format!("{start} in {bounds:?}");
            assert_eq!(bounds.holds(bounds.to_internal(start), &cfg), on, "{what}");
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
                let end = |fit: Fit<LmResult>| fit.map(|r| (r.x, r.fnorm, r.nfev));
                assert_eq!(end(ours), end(lmfits), "{what}");
                // more for the uncertainties where it ends on a bound: one
                // there and two for each variable
                assert!([least, least + 5].contains(&evaluations), "{what}");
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
        let cfg = LmfitConfig::default();
        for at in [0.0, 3.0] {
            for (min, max) in [(at, NONE), (at, at + 5.0), (-NONE, at), (at - 5.0, at)] {
                let bounds = Bounds { min, max };
                let on: Vec<bool> = (0..2000)
                    .map(|i| 10f64.powf(-12.0 + f64::from(i) / 200.0))
                    .map(|d| bounds.holds(bounds.inside(bounds.to_internal(at), d), &cfg))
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
                let told = |lost: &[bool; 3]| !lost[0] || beside <= 1e-12;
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
