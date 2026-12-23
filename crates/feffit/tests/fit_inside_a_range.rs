//! A range with the best value inside it changes nothing of a fit, wherever the
//! fit starts and however wide the range is: the misfit, the values and the
//! uncertainties are those of the fit without it, and nothing is told as on its
//! min or max.

use std::path::PathBuf;

use feffit::feffdat::FeffPath;
use feffit::params::Parameters;
use feffit::xasdata::Window;
use feffit::{
    Best, DataSet, FeffitResult, FitDataSet, FitError, FitSpace, PathSpec, Spec, Transform, feffit,
    feffit_eval,
};

const NONE: f64 = f64::INFINITY;
const REFF: f64 = 2.5478;
/// The variables, their starts, and how far from those their values may be.
const OF: [(&str, f64, f64); 4] = [
    ("amp", 1.0, 1.0),
    ("e", 0.1, 5.0),
    ("ss", 0.003, 0.01),
    ("r", 2.55, 0.05),
];
const TRUTHS: [[f64; 4]; 3] = [
    [0.9, 0.0, 0.004, REFF],
    [0.9, 1.0, 0.005, REFF + 0.01],
    [0.7, -3.0, 0.009, REFF - 0.02],
];

/// The first Cu shell with the values `of`, on χ(k) data.
fn set(chi: Vec<f64>, of: [Spec; 4]) -> [FitDataSet; 1] {
    let k = (0..300).map(|i| 0.05 * f64::from(i)).collect();
    let transform = Transform::new(
        3.0,
        13.0,
        vec![2],
        1.0,
        None,
        Window::Hanning,
        2048,
        0.05,
        1.4,
        3.0,
        0.0,
        None,
        Window::Hanning,
        0.0,
        FitSpace::R,
    );
    let feff = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/feff0001.dat");
    let path = FeffPath::from_path(feff).unwrap();
    let [s02, e0, sigma2, deltar] = of;
    let spec = PathSpec {
        s02,
        e0,
        sigma2,
        deltar,
        ..PathSpec::defaults(path.feffdat().degen)
    };
    [FitDataSet {
        dataset: DataSet::new(k, chi, vec![path], transform.unwrap()),
        specs: vec![spec],
        epsilon_k: Some(1e-3),
    }]
}

/// The χ(k) of `truth`, with noise that the fit range has little of, and `more`
/// that it has.
fn data(truth: [f64; 4], more: f64) -> Vec<f64> {
    let [amp, e, ss, r] = truth;
    let mut model = set(vec![0.0; 300], [amp, e, ss, r - REFF].map(Spec::Const));
    feffit_eval(&mut Parameters::new(), &mut model).unwrap();
    let chi = model[0].dataset.model_chi_sum().unwrap();
    let wave = |i: usize| 1e-2 * (1.7 * i as f64).sin() + more * (1.0 + 0.22 * i as f64).sin();
    chi.iter().enumerate().map(|(i, c)| c + wave(i)).collect()
}

/// A variable's start, min and max.
type From = (f64, f64, f64);

fn fit(chi: &[f64], of: [From; 4]) -> Result<FeffitResult, FitError> {
    let mut params = Parameters::new();
    for ((name, ..), (start, min, max)) in OF.iter().zip(of) {
        params.add_var_bounded(name, start, min, max).unwrap();
    }
    let specs = ["amp", "e", "ss", "r - reff"].map(|def| Spec::Expr(def.to_owned()));
    feffit(&mut params, &mut set(chi.to_vec(), specs))
}

fn free() -> [From; 4] {
    OF.map(|(_, start, _)| (start, -NONE, NONE))
}

/// Data and the fit of it without a range.
struct Of {
    chi: Vec<f64>,
    free: FeffitResult,
}

fn all() -> Vec<Of> {
    let of = |truth| {
        let chi = data(truth, 1e-4);
        let free = fit(&chi, free()).unwrap();
        Of { chi, free }
    };
    TRUTHS.map(of).into()
}

impl Of {
    fn best(&self, j: usize) -> f64 {
        self.free.best[j].value
    }

    /// The fit with the variable `j` from a value in a range, the others from
    /// their starts, or from the best where it is.
    fn within(&self, j: usize, from: From) -> Result<FeffitResult, FitError> {
        let mut of = free();
        if from.0 == self.best(j) {
            of = [0, 1, 2, 3].map(|j| (self.best(j), -NONE, NONE));
        }
        of[j] = from;
        fit(&self.chi, of)
    }

    /// What a fit told of its bounds, and what it lost of its uncertainties.
    fn told(fit: &FeffitResult) -> Option<String> {
        let none = fit.best.iter().any(|b| b.stderr.is_none());
        let told = none || !fit.on_bound.is_empty() || !fit.without_effect.is_empty();
        told.then(|| {
            let (on, without) = (&fit.on_bound, &fit.without_effect);
            let errors: Vec<_> = fit.best.iter().map(|b| b.stderr).collect();
            format!("on {on:?}, without effect {without:?}, {errors:?}")
        })
    }

    /// What is other in a fit than without the range: a value by more than the
    /// share `most` of its uncertainty, or that by more than this share of it.
    fn differs(&self, fit: Result<FeffitResult, FitError>, most: f64) -> Option<String> {
        let fit = match fit {
            Ok(fit) => fit,
            Err(e) => return Some(e.to_string()),
        };
        if fit.chi_square > self.free.chi_square * (1.0 + 1e-3) {
            let more = fit.chi_square / self.free.chi_square;
            let told = Of::told(&fit).unwrap_or_default();
            return Some(format!("{more} times the misfit {told}"));
        }
        if let Some(told) = Of::told(&fit) {
            return Some(told);
        }
        let each = fit.best.iter().zip(&self.free.best);
        let off = |(a, b): (&Best, &Best)| {
            let (now, was) = (a.stderr.unwrap(), b.stderr.unwrap());
            let off = (a.value - b.value).abs() > most * was || (now / was - 1.0).abs() > most;
            let (name, value) = (&a.name, a.value);
            off.then(|| format!("{name} {value} +- {now}, not {} +- {was}", b.value))
        };
        let off: Vec<String> = each.filter_map(off).collect();
        (!off.is_empty()).then(|| off.join(", "))
    }
}

/// What larch gives from 2.551, off the middle, in the first of these ranges.
#[test]
fn a_distance_from_the_middle_of_its_range_ends_where_larchs_does() {
    let larch = [
        (0.89997555, 3.7089e-5),
        (-0.00009831, 4.9328e-4),
        (0.00399977, 2.6828e-7),
        (2.54779926, 2.3546e-6),
    ];
    let chi = data(TRUTHS[0], 0.0);
    let mut wrong = Vec::new();
    for r in [
        (2.551, 2.35, 2.75),
        (2.55, 2.35, 2.75),
        (2.55, 2.5, 2.6),
        (2.53, 2.48, 2.58),
        (2.56, 2.46, 2.66),
        (2.57, 2.52, 2.62),
    ] {
        let mut of = free();
        of[1].0 = 0.0;
        of[3] = r;
        let fit = fit(&chi, of).unwrap();
        let same = |(b, (value, error)): (&Best, (f64, f64))| {
            let within = |a: f64, b: f64, by: f64| (a - b).abs() <= by * error;
            within(b.value, value, 0.05) && b.stderr.is_some_and(|e| within(e, error, 0.01))
        };
        if !fit.on_bound.is_empty() || !fit.best.iter().zip(larch).all(same) {
            let of = fit.best.iter().map(|b| (b.value, b.stderr));
            let of: Vec<_> = of.collect();
            wrong.push(format!("{r:?}: {of:?} on {:?}", fit.on_bound));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Runs a case for each of the data and variables, and names those that differ.
fn sweep(cases: impl Fn(&Of, usize, &mut dyn FnMut(&str, From, f64)) + Sync) {
    let all = all();
    let cases = &cases;
    let wrong: Vec<String> = std::thread::scope(|s| {
        let each = all.iter().map(|of| {
            s.spawn(move || {
                let mut wrong = Vec::new();
                for (j, (name, ..)) in OF.iter().enumerate() {
                    cases(of, j, &mut |what, from, most| {
                        let best = of.best(j);
                        assert!(from.1 < best && best < from.2, "{what} {from:?} {best}");
                        if let Some(said) = of.differs(of.within(j, from), most) {
                            wrong.push(format!("{name} {what} {from:?}: {said}"));
                        }
                    });
                }
                wrong
            })
        });
        let each: Vec<_> = each.collect();
        each.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    assert!(wrong.is_empty(), "{}: {wrong:#?}", wrong.len());
}

#[test]
fn a_start_on_a_bound_beside_it_or_in_the_middle_changes_nothing() {
    sweep(|_, j, run| {
        let (_, middle, half) = OF[j];
        let (min, max) = (middle - half, middle + half);
        for (min, max) in [(min, max), (min, NONE), (-NONE, max)] {
            for beside in [0.0, 1e-15, 1e-12] {
                let off = beside * half;
                if min.is_finite() {
                    run("from its min", (min + off, min, max), 0.02);
                }
                if max.is_finite() {
                    run("from its max", (max - off, min, max), 0.02);
                }
            }
        }
        let mut beside = middle;
        for _ in 0..4 {
            run("by rounding beside the middle", (beside, min, max), 0.02);
            beside = beside.next_up();
        }
        for decade in -15..-3 {
            let off = half * 10f64.powi(decade);
            run("beside the middle", (middle + off, min, max), 0.02);
            run("beside the middle", (middle - off, min, max), 0.02);
        }
    });
}

#[test]
fn an_end_in_the_middle_changes_nothing() {
    sweep(|of, j, run| {
        let (_, start, half) = OF[j];
        let best = of.best(j);
        for decade in [-17, -15, -13, -11, -9, -7, -5] {
            let middle = best + half * 10f64.powi(decade);
            let range = (middle - 1.1 * half, middle + 1.1 * half);
            run("to the middle", (start, range.0, range.1), 0.02);
            run("from there", (best, range.0, range.1), 0.02);
        }
    });
}

/// The next of a fixed run of numbers from 0 to 1.
fn next(seed: &mut u64) -> f64 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*seed >> 11) as f64 / (1_u64 << 53) as f64
}

#[test]
fn a_range_of_any_width_changes_nothing() {
    sweep(|of, j, run| {
        let (_, start, half) = OF[j];
        let (best, mut seed) = (of.best(j), 7 + j as u64);
        for decade in 0..12 {
            let mut random = |least: f64| half * (least + next(&mut seed));
            let width = random(1.0) * 10f64.powi(decade);
            let (near, off) = (random(1.0), random(0.0) * 1e-3);
            for (min, max) in [
                (start - near, start - near + width),
                (start + near - width, start + near),
                (start - width, start + width),
            ] {
                if !(min < best - 0.1 * half && best + 0.1 * half < max) {
                    continue;
                }
                // In a range that is so much wider than its value, lmfit's own
                // search from elsewhere ends beside the least misfit, and by
                // more yet the value has as few digits as is said here.
                let from = if decade < 6 { start + off } else { best };
                let most = if decade < 10 { 0.05 } else { 0.1 };
                run(&format!("in 1e{decade} times"), (from, min, max), most);
            }
        }
    });
}

/// The shares by which the uncertainties of `fit` are above those of `of`, for
/// the values that have one in both.
fn above(fit: &FeffitResult, of: &FeffitResult) -> Vec<f64> {
    let each = fit.best.iter().zip(&of.best);
    each.filter_map(|(a, b)| Some(a.stderr? / b.stderr? - 1.0))
        .collect()
}

/// lmfit's own search may end beside the least misfit in such a range, but the
/// value is far from its min.
#[test]
fn a_range_from_0_to_far_above_the_value_costs_no_uncertainty() {
    let mut wrong = Vec::new();
    for of in all() {
        for (j, most) in [
            (0, 1e6),
            (0, 1e8),
            (0, 1e9),
            (0, 1e10),
            (2, 1e4),
            (2, 1e6),
            (2, 1e7),
            (2, 1e8),
        ] {
            let (name, start, _) = OF[j];
            let fit = of.within(j, (start, 0.0, most)).unwrap();
            let above = above(&fit, &of.free);
            if Of::told(&fit).is_some() || above.iter().any(|a| a.abs() > 0.15) {
                wrong.push(format!(
                    "{name} to {most:e}: {:?} {above:?}",
                    Of::told(&fit)
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The best value is outside of these ranges, beside where the fit starts.
#[test]
fn a_value_on_its_bound_is_told_so_in_a_range_of_any_width() {
    let mut wrong = Vec::new();
    for of in all() {
        for (j, (name, _, half)) in OF.into_iter().enumerate() {
            for half in [half, -half] {
                let bound = of.best(j) + 0.2 * half;
                let ends = |decade: i32| {
                    let far = bound + 1.7 * half * 10f64.powi(decade);
                    let from = (bound + 0.1 * half, bound.min(far), bound.max(far));
                    let mut start = free();
                    start[j] = from;
                    (fit(&of.chi, start).unwrap(), from)
                };
                let near = ends(0).0;
                for decade in 0..10 {
                    let (fit, from) = ends(decade);
                    let above = above(&fit, &near);
                    let told = fit.on_bound == [name] && fit.without_effect.is_empty();
                    if !told || above.len() != 3 || above.iter().any(|a| a.abs() > 0.05) {
                        let on = &fit.on_bound;
                        wrong.push(format!("{name} from {from:?}: on {on:?} {above:?}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}: {wrong:#?}", wrong.len());
}

#[test]
fn a_start_anywhere_in_a_range_changes_nothing() {
    sweep(|of, j, run| {
        let (_, start, half) = OF[j];
        let mut seed = 77 + j as u64;
        for i in 0..24 {
            let (width, side) = (half * (1.0 + next(&mut seed)), next(&mut seed) - 0.5);
            let off = match i % 4 {
                0 => 0.8 * side,
                _ => side.signum() * 10f64.powf(-17.0 + 9.0 * next(&mut seed)),
            };
            let middle = start + half * 0.5 * (next(&mut seed) - 0.5);
            let range = (middle - width, middle + width);
            if (range.0 + 0.1 * half..range.1 - 0.1 * half).contains(&of.best(j)) {
                run(
                    "from anywhere",
                    (middle + off * width, range.0, range.1),
                    0.02,
                );
            }
        }
    });
}
