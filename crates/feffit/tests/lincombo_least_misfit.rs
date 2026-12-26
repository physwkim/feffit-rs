//! `lincombo_fit` against the least misfit over every choice of the weights
//! that are on a bound, and against itself with the standards in another order.

use feffit::xasproc::lincombo::{Lincombo, LincomboParams, groups2matrix, lincombo_fit};
use nalgebra::{DMatrix, DVector};

struct Rng(u64);

impl Rng {
    fn unit(&mut self) -> f64 {
        self.0 = (self.0)
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    fn within(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }

    /// An edge with a white line.
    fn standard(&mut self) -> Vec<f64> {
        let (edge, width) = (self.within(-3.0, 3.0), self.within(0.5, 3.0));
        let (peak, height) = (edge + self.within(1.0, 6.0), self.within(0.0, 1.5));
        let at = |e: f64| {
            0.5 + ((e - edge) / width).atan() / std::f64::consts::PI
                + height * (-((e - peak) / 2.0).powi(2)).exp()
        };
        (0..60).map(|i| at(f64::from(i) - 20.0)).collect()
    }
}

fn mixed(standards: &[Vec<f64>], weights: &[f64]) -> Vec<f64> {
    let at = |j: usize| standards.iter().zip(weights).map(|(s, w)| w * s[j]).sum();
    (0..standards[0].len()).map(at).collect()
}

/// `n` standards and data of them, by `kind`.
fn data(kind: &str, n: usize, rng: &mut Rng) -> (Vec<f64>, Vec<Vec<f64>>) {
    let mut standards: Vec<Vec<f64>> = (0..n).map(|_| rng.standard()).collect();
    if kind == "alike" && n > 1 {
        standards[n - 1] = standards[0].clone();
        if n > 3 {
            standards[1] = mixed(&standards[2..4], &[0.5, 0.5]);
        }
    }
    let mut weights: Vec<f64> = (0..n).map(|_| rng.unit()).collect();
    let total: f64 = weights.iter().sum();
    weights.iter_mut().for_each(|w| *w /= total);
    match kind {
        "a standard" => weights = (0..n).map(|i| f64::from(i == n / 2)).collect(),
        "outside" => weights.iter_mut().for_each(|w| *w = 3.0 * *w - 0.8),
        "too much" => weights.iter_mut().for_each(|w| *w *= 1.4),
        _ => {}
    }
    let noise = if kind == "a standard" { 0.0 } else { 0.01 };
    let mut y = mixed(&standards, &weights);
    y.iter_mut().for_each(|y| *y += rng.within(-noise, noise));
    (y, standards)
}

/// The least square misfit to `y` of `a`, each weight 0, 1 if `bounded`, or
/// solved for. Of standards alike, one alone does as well.
fn least(a: &DMatrix<f64>, y: &DVector<f64>, p: &LincomboParams) -> f64 {
    let (n, bounded, whole) = (a.ncols(), p.bounded, p.sum_to_one);
    let mut most = f64::INFINITY;
    let (squares, with_y) = (a.tr_mul(a), a.tr_mul(y));
    let states = if bounded { 3_usize } else { 2 };
    for choice in 0..states.pow(n as u32) {
        let state = |i: usize| choice / states.pow(i as u32) % states;
        let free: Vec<usize> = (0..n).filter(|&i| state(i) == 1).collect();
        let mut w = DVector::from_fn(n, |i, _| f64::from(state(i) == 2));
        let (k, rows) = (free.len(), free.len() + usize::from(whole));
        let matrix = DMatrix::from_fn(rows, rows, |i, j| match (i < k, j < k) {
            (true, true) => squares[(free[i], free[j])],
            (false, false) => 0.0,
            _ => 1.0,
        });
        let known = &with_y - &squares * &w;
        let left = 1.0 - w.sum();
        let right = DVector::from_fn(rows, |i, _| if i < k { known[free[i]] } else { left });
        if rows > 0 {
            let Some(solved) = matrix.lu().solve(&right) else {
                continue;
            };
            for (&i, s) in free.iter().zip(&solved) {
                w[i] = *s;
            }
        }
        let within = !bounded || w.iter().all(|w| (-1e-12..=1.0 + 1e-12).contains(w));
        let summed = !whole || (w.sum() - 1.0).abs() < 1e-9;
        if within && summed {
            most = most.min((a * &w - y).norm_squared());
        }
    }
    most
}

#[test]
fn the_weights_are_those_of_least_misfit() {
    let mut wrong = Vec::new();
    for kind in ["mixed", "alike", "a standard", "outside", "too much"] {
        for n in 1..=6 {
            for seed in 0..5 {
                let mut rng = Rng(100 * n as u64 + seed);
                let (y, standards) = data(kind, n, &mut rng);
                let a = DMatrix::from_fn(y.len(), n, |i, j| standards[j][i]);
                let of = DVector::from_vec(y.clone());
                for (sum_to_one, bounded) in
                    [(true, true), (true, false), (false, true), (false, false)]
                {
                    let params = LincomboParams {
                        sum_to_one,
                        bounded,
                    };
                    let want = least(&a, &of, &params);
                    let fit = lincombo_fit(&y, &standards, &params).unwrap();
                    let (w, total) = (&fit.weights, fit.weights.iter().sum::<f64>());
                    let what = format!("{kind} {n} {seed} {params:?}: {w:?}");
                    assert!(
                        !bounded || w.iter().all(|w| (0.0..=1.0).contains(w)),
                        "{what}"
                    );
                    assert!(!sum_to_one || (total - 1.0).abs() < 1e-12, "{what}");
                    if fit.chisqr > want * (1.0 + 1e-9) + 1e-20 * of.norm_squared() {
                        wrong.push(format!("{what}: {:e} for {want:e}", fit.chisqr));
                    }
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{}: {:#?}",
        wrong.len(),
        &wrong[..wrong.len().min(9)]
    );
}

/// Data and standards, each on a grid of its own, in a range that cuts them. The
/// last standard is the first but for a share `near` of another, and the noise
/// is as small when `quiet`.
fn cut(n: usize, seed: u64, near: Option<f64>, quiet: bool) -> (Vec<f64>, Vec<Vec<f64>>) {
    let mut rng = Rng(1000 * n as u64 + seed);
    let mut standards: Vec<Vec<f64>> = (0..n).map(|_| rng.standard()).collect();
    let share = near.unwrap_or(1.0);
    if near.is_some() {
        standards[n - 1] = mixed(
            &[standards[0].clone(), standards[n - 1].clone()],
            &[1.0 - share, share],
        );
    }
    let least = if quiet { 0.05 } else { -0.3 };
    let mut weights: Vec<f64> = (0..n).map(|_| rng.within(least, 1.0)).collect();
    let total = weights.iter().sum::<f64>().max(0.3);
    let amount = if quiet { 1.0 } else { rng.within(0.9, 1.1) };
    weights.iter_mut().for_each(|w| *w *= amount / total);
    let noise = 0.01 * if quiet { share } else { 1.0 };
    let mut y = mixed(&standards, &weights);
    y.iter_mut().for_each(|y| *y += rng.within(-noise, noise));
    let grid = |shift: f64| (0..60).map(|i| f64::from(i) - 20.0 + shift).collect();
    let shift = if near.is_some() { 0.0 } else { 0.2 };
    let grids: Vec<Vec<f64>> = (0..=n).map(|k| grid(shift * k as f64)).collect();
    let curves: Vec<(&[f64], &[f64])> = (grids.iter().zip([&y].into_iter().chain(&standards)))
        .map(|(x, y)| (&x[..], &y[..]))
        .collect();
    let from = rng.within(-15.0, -5.0);
    let (_, mut rows) = groups2matrix(&curves, from, from + rng.within(15.0, 40.0)).unwrap();
    (rows.remove(0), rows)
}

const NEAR: [(Option<f64>, bool); 8] = [
    (None, false),
    (Some(1e-2), false),
    (Some(1e-2), true),
    (Some(1e-4), true),
    (Some(1e-6), false),
    (Some(1e-6), true),
    (Some(1e-8), false),
    (Some(0.0), false),
];

const BOTH: LincomboParams = LincomboParams {
    sum_to_one: true,
    bounded: true,
};

fn orders(n: usize) -> Vec<Vec<usize>> {
    if n == 0 {
        return vec![Vec::new()];
    }
    let with =
        |order: Vec<usize>| (0..n).map(move |at| [&order[..at], &[n - 1], &order[at..]].concat());
    orders(n - 1).into_iter().flat_map(with).collect()
}

#[test]
fn the_order_of_the_standards_changes_nothing() {
    let mut wrong = Vec::new();
    for (near, quiet) in NEAR {
        for (n, seed) in (2..=4).flat_map(|n| (0..20).map(move |seed| (n, seed))) {
            let (y, standards) = cut(n, seed, near, quiet);
            let fit = |order: &[usize]| {
                let of: Vec<Vec<f64>> = order.iter().map(|&i| standards[i].clone()).collect();
                lincombo_fit(&y, &of, &BOTH).unwrap()
            };
            let first = fit(&(0..n).collect::<Vec<_>>());
            for order in orders(n) {
                let other = fit(&order);
                let close = |a: f64, b: f64| (a - b).abs() <= 1e-6 * a.abs().max(b.abs());
                let same = |(k, &i): (usize, &usize)| {
                    let errors = match (first.stderr[i], other.stderr[k]) {
                        (Some(a), Some(b)) => close(a, b),
                        (a, b) => a == b,
                    };
                    errors
                        && (first.weights[i] - other.weights[k]).abs() < 1e-7
                        && first.on_bound.contains(&i) == other.on_bound.contains(&k)
                };
                let told = |f: &Lincombo| [f.chisqr, f.redchi, f.rfactor];
                if !order.iter().enumerate().all(same)
                    || !(told(&first).iter().zip(told(&other))).all(|(a, b)| close(*a, b))
                    || (other.total - 1.0).abs() > 1e-12
                {
                    wrong.push(format!(
                        "{near:?} {quiet} {n} {seed} {order:?}: {:?} ± {:?}, {:?} ± {:?}",
                        first.weights, first.stderr, other.weights, other.stderr
                    ));
                }
            }
        }
    }
    let some = &wrong[..wrong.len().min(9)];
    assert!(wrong.is_empty(), "{}: {some:#?}", wrong.len());
}

/// Where the misfit is least it changes alike with every weight off 0, and with
/// one on 0 no better than with those.
#[test]
fn no_part_of_a_weight_is_better_given_to_another() {
    let mut wrong = Vec::new();
    for (near, quiet) in NEAR {
        for (n, seed) in (2..=4).flat_map(|n| (0..20).map(move |seed| (n, seed))) {
            let (y, standards) = cut(n, seed, near, quiet);
            let fit = lincombo_fit(&y, &standards, &BOTH).unwrap();
            let left = fit.yfit.iter().zip(&y).map(|(f, y)| f - y);
            let slope = |s: &Vec<f64>| left.clone().zip(s).map(|(r, s)| r * s).sum::<f64>();
            let slopes: Vec<f64> = standards.iter().map(slope).collect();
            let least = slopes.iter().copied().fold(f64::INFINITY, f64::min);
            let rounding = 1e-13 * y.iter().map(|y| y * y).sum::<f64>();
            let level = |(w, s): (&f64, &f64)| *w == 0.0 || s - least <= rounding;
            if !fit.weights.iter().zip(&slopes).all(level) {
                wrong.push(format!(
                    "{near:?} {quiet} {n} {seed}: {:?} {slopes:?}",
                    fit.weights
                ));
            }
        }
    }
    let some = &wrong[..wrong.len().min(9)];
    assert!(wrong.is_empty(), "{}: {some:#?}", wrong.len());
}

#[test]
fn no_weights_of_a_grid_have_less_misfit() {
    const STEPS: usize = 40;
    for (n, seed) in (2..=4).flat_map(|n| (0..20).map(move |seed| (n, seed))) {
        let (y, standards) = cut(n, seed, None, false);
        let fit = lincombo_fit(&y, &standards, &BOTH).unwrap();
        assert!((fit.total - 1.0).abs() < 1e-12, "{:?}", fit.weights);
        let mut parts = vec![0; n - 1];
        loop {
            let used: usize = parts.iter().sum();
            if used <= STEPS {
                let of = parts.iter().copied().chain([STEPS - used]);
                let weights: Vec<f64> = of.map(|p| p as f64 / STEPS as f64).collect();
                let model = mixed(&standards, &weights);
                let misfit: f64 = model.iter().zip(&y).map(|(m, y)| (m - y).powi(2)).sum();
                assert!(
                    fit.chisqr <= misfit * (1.0 + 1e-12),
                    "{n} {seed}: {:?} {:e}, {weights:?} {misfit:e}",
                    fit.weights,
                    fit.chisqr
                );
            }
            let Some(k) = parts.iter().position(|&p| p < STEPS) else {
                break;
            };
            parts[k] += 1;
            parts[..k].fill(0);
        }
    }
}

/// The weights of standards nearly alike are large numbers of either sign.
#[test]
fn free_weights_of_standards_nearly_alike_sum_to_1() {
    let free = LincomboParams {
        sum_to_one: true,
        bounded: false,
    };
    for near in [1e-2, 1e-4, 1e-6, 1e-8] {
        for (n, seed) in (2..=4).flat_map(|n| (0..20).map(move |seed| (n, seed))) {
            let (y, standards) = cut(n, seed, Some(near), false);
            let fit = lincombo_fit(&y, &standards, &free).unwrap();
            let most = fit.weights.iter().fold(1.0, |m: f64, w| m.max(w.abs()));
            assert!(
                (fit.total - 1.0).abs() < 1e-12 * most,
                "{near:e} {n} {seed}: {:?} sum to {}",
                fit.weights,
                fit.total
            );
        }
    }
}
