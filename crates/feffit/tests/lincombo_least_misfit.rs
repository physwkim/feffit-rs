//! `lincombo_fit` against the least misfit over every choice of the weights
//! that are on a bound.

use feffit::xasproc::lincombo::{LincomboParams, lincombo_fit};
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

/// What the weights must sum to.
#[derive(Clone, Copy, PartialEq)]
enum Sum {
    Any,
    One,
    Above,
}

/// The least square misfit to `y` of the first `n` of `a`, each weight 0, 1 if
/// `bounded`, or solved for. Of standards alike, one alone does as well.
fn least(a: &DMatrix<f64>, y: &DVector<f64>, n: usize, bounded: bool, sum: Sum) -> f64 {
    let a = &a.columns(0, n).into_owned();
    let mut most = f64::INFINITY;
    let (squares, with_y) = (a.tr_mul(a), a.tr_mul(y));
    let states = if bounded { 3_usize } else { 2 };
    for choice in 0..states.pow(n as u32) {
        let state = |i: usize| choice / states.pow(i as u32) % states;
        let free: Vec<usize> = (0..n).filter(|&i| state(i) == 1).collect();
        let mut w = DVector::from_fn(n, |i, _| f64::from(state(i) == 2));
        let (k, rows) = (free.len(), free.len() + usize::from(sum == Sum::One));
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
        let summed = match sum {
            Sum::Any => true,
            Sum::One => (w.sum() - 1.0).abs() < 1e-9,
            Sum::Above => w.sum() > 1.0,
        };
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
                    let sum = if sum_to_one { Sum::One } else { Sum::Any };
                    let mut want = least(&a, &of, n, bounded, sum);
                    if sum_to_one && bounded {
                        want = want.min(least(&a, &of, n - 1, true, Sum::Above));
                    }
                    let params = LincomboParams {
                        sum_to_one,
                        bounded,
                    };
                    let fit = lincombo_fit(&y, &standards, &params).unwrap();
                    let (w, total) = (&fit.weights, fit.weights.iter().sum::<f64>());
                    let what = format!("{kind} {n} {seed} {params:?}: {w:?}");
                    assert!(
                        !bounded || w.iter().all(|w| (0.0..=1.0).contains(w)),
                        "{what}"
                    );
                    let whole = (total - 1.0).abs() < 1e-12;
                    let clipped = bounded && w[n - 1] == 0.0 && total > 1.0;
                    assert!(!sum_to_one || whole || clipped, "{what}");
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
