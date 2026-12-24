//! A range with the best value inside it changes nothing of a fit, wherever the
//! fit starts and however wide the range is: the misfit, the values and the
//! uncertainties are those of the fit without it, and nothing is told as on its
//! min or max. With the best value past a bound they are those of the fit with the
//! value held there.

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

/// A variable's start, min and max, all the same where its value is held.
type From = (f64, f64, f64);

fn fit(chi: &[f64], of: [From; 4]) -> Result<FeffitResult, FitError> {
    let mut params = Parameters::new();
    let specs = [0, 1, 2, 3].map(|j| {
        let (start, min, max) = of[j];
        if min == max {
            return Spec::Const(start - [0.0, 0.0, 0.0, REFF][j]);
        }
        params.add_var_bounded(OF[j].0, start, min, max).unwrap();
        Spec::Expr(["amp", "e", "ss", "r - reff"][j].to_owned())
    });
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

/// lmfit's search has no scale for its first step where every variable is in the
/// middle of its range or at 0, whether the others have a range or are held.
#[test]
fn any_variables_in_the_middle_of_their_ranges_change_nothing() {
    let ranges = [(1.0, 0.5), (0.0, 10.0), (0.005, 0.005), (2.55, 0.05)];
    let mut wrong = Vec::new();
    for mut of in all() {
        let best = [0, 1, 2, 3].map(|j| of.best(j));
        for which in 1..16 {
            let is = |j: usize| which & (1 << j) != 0;
            let mut held = best.map(|best| (best, best, best));
            (0..4).filter(|&j| is(j)).for_each(|j| held[j] = free()[j]);
            of.free = fit(&of.chi, free()).unwrap();
            let least = [0, 1, 2, 3].map(|j| (free()[j].0, best[j] - 0.5 * OF[j].2, NONE));
            for others in [least, free(), held] {
                of.free = fit(&of.chi, if others == held { held } else { free() }).unwrap();
                for beside in [0.0, 1e-15, 1e-12] {
                    let start = [0, 1, 2, 3].map(|j| match is(j) {
                        true => {
                            let (middle, half) = ranges[j];
                            (middle + beside * half, middle - half, middle + half)
                        }
                        false => others[j],
                    });
                    if let Some(said) = of.differs(fit(&of.chi, start), 0.02) {
                        wrong.push(format!("{start:?}: {said}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}: {wrong:#?}", wrong.len());
}

#[test]
fn a_distance_alone_in_the_middle_of_its_range_changes_nothing() {
    let mut wrong = Vec::new();
    for mut of in all() {
        let best = [0, 1, 2, 3].map(|j| of.best(j));
        let mut alone = best.map(|best| (best, best, best));
        alone[3] = free()[3];
        of.free = fit(&of.chi, alone).unwrap();
        // As they are typed: the middle of these is off them by rounding.
        let typed = |v: f64| (v * 1e2).round() / 1e2;
        for middle in (250..262).map(|r| typed(0.01 * f64::from(r))) {
            for half in [0.02, 0.05, 0.1, 0.15, 0.2] {
                if (best[3] - middle).abs() < 0.9 * half {
                    alone[3] = (middle, typed(middle - half), typed(middle + half));
                    if let Some(said) = of.differs(fit(&of.chi, alone), 0.02) {
                        wrong.push(format!("{middle} +- {half}: {said}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}: {wrong:#?}", wrong.len());
}

/// Nothing but rounding is left of data that the model gives exactly.
#[test]
fn exact_data_are_matched_from_the_middle_of_any_ranges() {
    let ranges = [(1.0, 0.5), (0.0, 10.0), (0.005, 0.005), (2.55, 0.05)];
    let mut wrong = Vec::new();
    for truth in TRUTHS {
        let [amp, e, ss, r] = truth;
        let mut model = set(vec![0.0; 300], [amp, e, ss, r - REFF].map(Spec::Const));
        feffit_eval(&mut Parameters::new(), &mut model).unwrap();
        let chi = model[0].dataset.model_chi_sum().unwrap();
        for beside in [0.0, 1e-15, 1e-12, 1e-3] {
            let start = ranges.map(|(m, h)| (m + beside * h, m - h, m + h));
            let fit = fit(&chi, start).unwrap();
            let off = |(b, (truth, of)): (&Best, (f64, (&str, f64, f64)))| {
                (b.value - truth).abs() > 1e-6 * of.2 || b.stderr.is_some()
            };
            if fit.best.iter().zip(truth.into_iter().zip(OF)).any(off) {
                wrong.push(format!("{truth:?} from {start:?}: {:?}", fit.best));
            }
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
                // The widest leave the value hardly more digits than are asked
                // for here, and a search over them as few.
                let coarse = width * f64::EPSILON > 0.01 * of.free.best[j].stderr.unwrap();
                let from = if coarse { best } else { start + off };
                let most = if coarse { 0.1 } else { 0.05 };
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

/// The misfit of the values `of`, which are held.
fn misfit(chi: &[f64], of: [f64; 4]) -> f64 {
    let [amp, e, ss, r] = of;
    let mut set = set(chi.to_vec(), [amp, e, ss, r - REFF].map(Spec::Const));
    feffit_eval(&mut Parameters::new(), &mut set).unwrap();
    let left = set[0].dataset.residual(false).unwrap();
    left.iter().map(|v| v * v).sum()
}

/// The values of `fit`, and those that `of` holds.
fn values(fit: &FeffitResult, of: [From; 4]) -> [f64; 4] {
    let mut best = fit.best.iter().map(|b| b.value);
    of.map(|(held, min, max)| {
        if min == max {
            held
        } else {
            best.next().unwrap()
        }
    })
}

/// The least misfit inside the ranges `of` that searches without any reach from
/// `start`, and the variables on a bound there: where a search ends past bounds,
/// one of these values is on its own.
fn least(chi: &[f64], start: [f64; 4], of: [From; 4]) -> (f64, Vec<&'static str>) {
    let held = |j: usize| of[j].1 == of[j].2;
    let free = [0, 1, 2, 3].map(|j| {
        if held(j) {
            of[j]
        } else {
            (start[j], -NONE, NONE)
        }
    });
    if (0..4).all(held) {
        return (misfit(chi, of.map(|o| o.0)), Vec::new());
    }
    let ends = values(&fit(chi, free).unwrap(), free);
    let past = |j: &usize| ends[*j] < of[*j].1 || of[*j].2 < ends[*j];
    let on = |j: usize| {
        let bound = ends[j].clamp(of[j].1, of[j].2);
        let mut of = of;
        of[j] = (bound, bound, bound);
        let (least, mut on) = least(chi, start, of);
        on.push(OF[j].0);
        (least, on)
    };
    let past = (0..4).filter(past).map(on);
    past.min_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap_or_else(|| (misfit(chi, ends), Vec::new()))
}

/// A fit of some of the variables, the others held at the truth, in random ranges
/// and from starts of every kind that a range has.
struct Random {
    chi: Vec<f64>,
    truth: [f64; 4],
    of: [From; 4],
    kinds: Vec<&'static str>,
}

impl Random {
    fn new(seed: &mut u64) -> Random {
        let mut truth = [0.0; 4];
        for (truth, (least, most)) in truth.iter_mut().zip([
            (0.6, 1.1),
            (-4.0, 4.0),
            (0.002, 0.012),
            (REFF - 0.03, REFF + 0.03),
        ]) {
            *truth = least + next(seed) * (most - least);
        }
        let chi = data(truth, 1e-4 + 1e-3 * next(seed));
        let two_sided = (4.0 * next(seed)) as usize;
        let (mut of, mut kinds) = (truth.map(|v| (v, v, v)), Vec::new());
        for j in 0..4 {
            if j != two_sided && next(seed) < 0.3 {
                continue;
            }
            let (min, max) = Random::range(truth[j], j, j == two_sided, seed);
            let (start, kind) = Random::start(truth[j], (min, max), j, seed);
            of[j] = (start, min, max);
            kinds.push(kind);
        }
        Random {
            chi,
            truth,
            of,
            kinds,
        }
    }

    /// A range of few digits about `truth`, in one of 4 cases beside it.
    fn range(truth: f64, j: usize, two_sided: bool, seed: &mut u64) -> (f64, f64) {
        let half = OF[j].2;
        let digits = [1e3, 1e2, 1e4, 1e3][j];
        let round = |v: f64| (v * digits).round() / digits;
        let (below, above) = (next(seed), next(seed));
        let by = match next(seed) {
            ..0.12 => 1.1 * below,
            ..0.24 => -1.1 * above,
            _ => 0.0,
        };
        let mut min = round(truth + (by - below) * half);
        let mut max = round(truth + (by + above) * half).max(min + 2.0 / digits);
        if j != 1 && j != 3 && (min < 0.0 || next(seed) < 0.3) {
            (min, max) = (0.0, if max > 0.0 { max } else { half });
        }
        if j == 1 && next(seed) < 0.3 {
            max = max.abs().max(min.abs());
            min = -max;
        }
        match next(seed) {
            _ if two_sided => (min, max),
            ..0.2 => (-NONE, max),
            ..0.4 => (min, NONE),
            ..0.55 => (-NONE, NONE),
            _ => (min, max),
        }
    }

    fn start(truth: f64, (min, max): (f64, f64), j: usize, seed: &mut u64) -> (f64, &'static str) {
        let (half, middle) = (OF[j].2, 0.5 * (min + max));
        let (two, one) = (middle.is_finite(), min.is_finite() || max.is_finite());
        // a distance of 0 has no χ(k)
        let zero = j != 3 && (min..=max).contains(&0.0);
        let beside = 10f64.powf(-6.0 - 11.0 * next(seed)) * (next(seed) - 0.5).signum();
        let inside = |by: f64| match max.is_finite() && (!min.is_finite() || beside > 0.0) {
            true => (max - by).max(min),
            false => (min + by).min(max),
        };
        match (7.0 * next(seed)) as usize {
            0 | 1 if two => (middle, "the middle"),
            2 | 3 if two => (middle + beside * (max - min), "beside the middle"),
            4 if one => (inside(0.0), "a bound"),
            5 if one => (inside(1e3 * beside.abs() * half), "beside a bound"),
            0 | 6 if zero => (0.0, "0"),
            1 | 5 if zero => ((beside * half).clamp(min, max), "beside 0"),
            _ if two => (min + next(seed) * (max - min), "anywhere"),
            _ => {
                let start = truth + half * (next(seed) - 0.5);
                (start.clamp(min, max), "anywhere")
            }
        }
    }
}

/// Whether no small step of one value inside its range takes misfit away.
fn is_minimum(chi: &[f64], ends: [f64; 4], of: [From; 4]) -> bool {
    let least = misfit(chi, ends) * (1.0 - 1e-3);
    (0..4).filter(|&j| of[j].1 != of[j].2).all(|j| {
        [1e-2, 1e-3, 1e-4, 1e-5].iter().all(|step| {
            [-step, *step].iter().all(|step| {
                let mut near = ends;
                near[j] = (ends[j] + step * OF[j].2).clamp(of[j].1, of[j].2);
                misfit(chi, near) >= least
            })
        })
    })
}

/// Random data, variables, ranges and starts: a fit ends at the least misfit in
/// its ranges, or tells that it has no uncertainties. A start as far off as these
/// may lie nearer to another minimum, and from an amplitude next to 0 the last
/// digit decides which is found, so that a few may end in another.
#[test]
fn a_fit_from_anywhere_in_any_ranges_ends_at_the_least_misfit() {
    let case = |i: u64| {
        let mut seed = 1000 + i;
        (0..5).for_each(|_| _ = next(&mut seed));
        let Random {
            chi,
            truth,
            of,
            kinds,
        } = Random::new(&mut seed);
        let what = format!("{i}: {of:?} from {kinds:?}");
        let fit = match fit(&chi, of) {
            Ok(fit) => fit,
            Err(e) => return Some((true, format!("{what}: {e}"))),
        };
        let (least, on) = least(&chi, truth, of);
        let over = misfit(&chi, values(&fit, of)) / least - 1.0;
        let more = format!("{what}: {over:e} more misfit, on {:?}", fit.on_bound);
        if let Err(why) = &fit.covar {
            return (over > 1e-3).then(|| (false, format!("{more}, {why}")));
        }
        // The last step to a bound may be one that takes next to nothing.
        let same = on.len() == fit.on_bound.len()
            && on.iter().all(|n| fit.on_bound.contains(&n.to_string()));
        let without: Vec<_> = fit.best.iter().filter(|b| b.stderr.is_none()).collect();
        let sound = without.len() == fit.on_bound.len();
        let ended = over < 1e-3 && sound && (same || over > 1e-6);
        let another = over > 1e-3 && sound && is_minimum(&chi, values(&fit, of), of);
        (!ended).then(|| (!another, format!("{more}, not {on:?}")))
    };
    let cases: Vec<u64> = (0..400).collect();
    let each: Vec<_> = std::thread::scope(|s| {
        let some = cases
            .chunks(25)
            .map(|some| s.spawn(move || some.iter().filter_map(|&i| case(i)).collect::<Vec<_>>()));
        let some: Vec<_> = some.collect();
        some.into_iter().flat_map(|s| s.join().unwrap()).collect()
    });
    let (wrong, elsewhere): (Vec<_>, Vec<_>) = each.into_iter().partition(|(wrong, _)| *wrong);
    assert!(wrong.is_empty(), "{}: {wrong:#?}", wrong.len());
    assert!(elsewhere.len() <= 4, "{elsewhere:#?}");
}
