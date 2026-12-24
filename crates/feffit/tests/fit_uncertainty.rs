//! An uncertainty or reduced χ² a fit does not define is absent, with the
//! reason: no NaN, no "± 0" and no negative reduced χ².

use std::path::PathBuf;

use feffit::feffdat::FeffPath;
use feffit::params::Parameters;
use feffit::xasdata::process::peakfit::{Lineshape, PeakSpace, Shape, peak_fit};
use feffit::xasdata::{Window, XasGroup};
use feffit::xasproc::{LincomboParams, lincombo_fit};
use feffit::{
    DataSet, FeffitResult, FitDataSet, FitSpace, NoErrors, PathSpec, Spec, Transform, feffit,
};

/// A fit of one Cu path, `amp` = 0.9 and `σ²` = 0.004, over k from 3 to `kmax`
/// with the variables and definitions of `params`, and `specs` for its e0,
/// deltar, σ² and third.
fn fitted(params: &mut Parameters, kmax: f64, specs: [&str; 4]) -> FeffitResult {
    fitted_with(1e-3, params, kmax, specs)
}

fn fitted_with(noise: f64, params: &mut Parameters, kmax: f64, specs: [&str; 4]) -> FeffitResult {
    fitted_to([0.9, 0.004], noise, params, kmax, specs)
}

/// The same of a path with this `amp` and `σ²`.
fn fitted_to(
    truth: [f64; 2],
    noise: f64,
    params: &mut Parameters,
    kmax: f64,
    specs: [&str; 4],
) -> FeffitResult {
    let k: Vec<f64> = (0..300).map(|i| 0.05 * f64::from(i)).collect();
    let transform = Transform::new(
        3.0,
        kmax,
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
    let own = PathSpec::defaults(path.feffdat().degen);
    let truth = PathSpec {
        s02: Spec::Const(truth[0]),
        sigma2: Spec::Const(truth[1]),
        ..own.clone()
    };
    let [e0, deltar, sigma2, third] = specs.map(|s| Spec::Expr(s.to_owned()));
    let model = PathSpec {
        s02: Spec::Expr("amp".to_owned()),
        e0,
        deltar,
        sigma2,
        third,
        ..own
    };
    let set = |chi: Vec<f64>, specs| FitDataSet {
        dataset: DataSet::new(
            k.clone(),
            chi,
            vec![path.clone()],
            transform.clone().unwrap(),
        ),
        specs: vec![specs],
        epsilon_k: Some(1e-3),
    };
    let mut of_truth = [set(vec![0.0; k.len()], truth)];
    feffit::feffit_eval(&mut Parameters::new(), &mut of_truth).unwrap();
    let mut chi = of_truth[0].dataset.model_chi_sum().unwrap();
    for (i, chi) in chi.iter_mut().enumerate() {
        *chi += noise * (1.7 * i as f64).sin();
    }
    feffit(params, &mut [set(chi, model)]).unwrap()
}

fn variables(of: &[(&str, f64)]) -> Parameters {
    let mut params = Parameters::new();
    for (name, value) in of {
        params.add_var(name, *value);
    }
    params
}

/// The reason `fit` gives for its uncertainties, none of which it may have but
/// a constant's.
fn reason(fit: &FeffitResult) -> String {
    let said = format!("{fit:?}");
    assert!(!said.contains("NaN") && !said.contains(": inf"), "{said}");
    let constants = ["degen", "ei", "fourth"];
    for of in said.split("PathParam {").skip(1) {
        let constant = constants.iter().any(|c| of.contains(&format!("{c:?}")));
        let told = if constant {
            "stderr: Some(0.0)"
        } else {
            "stderr: None"
        };
        assert!(of.contains(told), "{of}");
    }
    assert_eq!(
        said.matches("stderr: Some").count(),
        constants.len(),
        "{said}"
    );
    said.split_once("covar: Err(").expect(&said).1.to_owned()
}

#[test]
fn a_fit_of_more_variables_than_points_has_no_uncertainties() {
    let of = [
        ("amp", 0.8),
        ("e", 0.1),
        ("dr", 0.001),
        ("ss", 0.003),
        ("c3", 1e-6),
    ];
    let mut params = variables(&of);
    params.add_expr("twice", "2*ss");
    let fit = fitted(&mut params, 5.0, ["e", "dr", "ss", "c3"]);
    assert!(fit.n_idp < 5.0, "{}", fit.n_idp);
    let why = reason(&fit);
    assert!(why.starts_with("Points"), "{why}");
    assert!(format!("{fit:?}").contains("chi2_reduced: None"));
}

#[test]
fn a_variable_without_effect_is_named_for_the_missing_uncertainties() {
    let mut params = variables(&[("amp", 0.8), ("ss", 0.003), ("idle", 0.5)]);
    let fit = fitted(&mut params, 13.0, ["0*idle", "0*amp", "ss", "0*amp"]);
    let said = format!("{fit:?}");
    assert!(said.contains("chi2_reduced: Some("), "{said}");
    assert!(said.contains(r#"covar: Err(Flat(["idle"]))"#), "{said}");
    assert!(!said.contains("NaN"), "{said}");
}

/// `amp` and `ss` with these bounds, and definitions of either and of both.
fn bounded(amp: [f64; 3], ss: [f64; 3]) -> Parameters {
    let mut params = Parameters::new();
    for (name, [start, min, max]) in [("amp", amp), ("ss", ss)] {
        params.add_var_bounded(name, start, min, max).unwrap();
    }
    params.add_expr("twice_amp", "2*amp");
    params.add_expr("twice_ss", "2*ss");
    params.add_expr("both", "amp/100 + ss");
    params
}

const FREE: [f64; 2] = [f64::NEG_INFINITY, f64::INFINITY];

fn errors(fit: &FeffitResult) -> Vec<Option<f64>> {
    let derived = fit.derived.iter().map(|d| d.stderr);
    fit.best.iter().map(|b| b.stderr).chain(derived).collect()
}

/// The error of what does not follow from the held variable alone is the one it
/// has in a fit that ends at the same values without bounds, whose data these
/// values made.
#[test]
fn a_variable_on_its_bound_leaves_the_others_their_uncertainties() {
    let specs = ["0", "0", "ss", "0"];
    for [min, max] in [
        [f64::NEG_INFINITY, 0.5],
        [0.0, 0.5],
        [1.5, f64::INFINITY],
        [1.5, 4.0],
    ] {
        let on = if max == 0.5 { max } else { min };
        for start in [on, on + if on == max { -0.3 } else { 0.3 }] {
            let mut params = bounded([start, min, max], [0.003, FREE[0], FREE[1]]);
            let fit = fitted(&mut params, 13.0, specs);
            let said = format!("{fit:?}");
            assert!(said.contains(r#"on_bound: ["amp"]"#), "{said}");
            assert!(
                said.contains("covar: Ok([[None, None], [None, Some("),
                "{said}"
            );
            assert!((fit.best[0].value - on).abs() < 1e-6, "{said}");

            let truth = [fit.best[0].value, fit.best[1].value];
            let mut params = bounded([on, FREE[0], FREE[1]], [0.003, FREE[0], FREE[1]]);
            let beside = fitted_to(truth, 1e-3, &mut params, 13.0, specs);
            let noise = (fit.chi2_reduced.unwrap() / beside.chi2_reduced.unwrap()).sqrt();
            let [amp, ss, twice_amp, twice_ss, both] = errors(&fit)[..] else {
                panic!("{said}")
            };
            assert_eq!((amp, twice_amp), (None, None), "{said}");
            for (got, want) in [ss, twice_ss, both]
                .into_iter()
                .zip([1, 3, 4].map(|k| errors(&beside)[k]))
            {
                let (got, want) = (got.unwrap(), noise * want.unwrap());
                assert!((got / want - 1.0).abs() < 0.01, "{got} {want} {said}");
            }
            let of_path = |name: &str| fit.path_params.iter().find(|p| p.name == name).unwrap();
            assert_eq!(of_path("s02").stderr, None);
            assert_eq!(of_path("sigma2").stderr, ss);
        }
    }
}

#[test]
fn variables_all_on_their_bounds_have_no_uncertainties() {
    let specs = ["0", "0", "ss", "0"];
    for (amp, ss) in [
        ([0.5, FREE[0], 0.5], [0.02, 0.02, FREE[1]]),
        ([0.4, 0.0, 0.5], [0.021, 0.02, 0.03]),
    ] {
        let fit = fitted(&mut bounded(amp, ss), 13.0, specs);
        let said = format!("{fit:?}");
        assert!(said.contains(r#"on_bound: ["amp", "ss"]"#), "{said}");
        assert!(
            said.contains("covar: Ok([[None, None], [None, None]])"),
            "{said}"
        );
        assert_eq!(errors(&fit), [None; 5], "{said}");
        assert!(fit.chi2_reduced.is_some_and(|v| v > 0.0));
    }
    for ((min, max), start) in [
        ((FREE[0], 0.5), 0.5),
        ((FREE[0], 0.01), 0.01),
        ((FREE[0], 0.01), -0.49),
        ((1.5, FREE[1]), 1.5),
        ((1.5, FREE[1]), 2.0),
        ((5.0, FREE[1]), 5.5),
    ] {
        let mut params = Parameters::new();
        params.add_var_bounded("amp", start, min, max).unwrap();
        let fit = fitted(&mut params, 13.0, ["0", "0", "0.003", "0"]);
        let said = format!("{fit:?}");
        assert!(said.contains(r#"on_bound: ["amp"]"#), "{said}");
        assert_eq!(fit.best[0].stderr, None, "{said}");
    }
}

/// The fit of `amp`, `ss` and two more, each with its start, min and max, to
/// data of e0 and ΔR 0.
fn with_two(two: [[f64; 3]; 2], e0: &str, deltar: &str) -> FeffitResult {
    let mut params = variables(&[("amp", 0.8), ("ss", 0.003)]);
    for (name, [start, min, max]) in ["e1", "e2"].into_iter().zip(two) {
        params.add_var_bounded(name, start, min, max).unwrap();
    }
    fitted(&mut params, 13.0, [e0, deltar, "ss", "0*amp"])
}

fn flat(fit: &FeffitResult) -> bool {
    fit.covar == Err(NoErrors::Flat(vec!["e1".to_owned(), "e2".to_owned()]))
}

/// Two variables of which the model takes a sum can be anywhere in their
/// ranges, narrow or wide: neither is on an end, and neither has an uncertainty.
#[test]
fn variables_known_only_by_their_sum_are_named_and_on_no_bound() {
    let [none, inf] = FREE;
    let mut wrong = Vec::new();
    for (two, best) in [
        ([[0.35, 0.0, 1.0], [0.6, 0.0, 1.0]], [0.5, 0.4]),
        ([[0.3, none, inf], [0.4, none, inf]], [0.0, 0.0]),
        ([[0.3, -5.0, 5.0], [0.3, -5.0, 5.0]], [0.0, 0.0]),
        ([[0.3, -5.0, 5.0], [0.4, -8.0, 9.0]], [0.0, 0.0]),
        ([[0.3, -5.0, 1e4], [0.3, -5.0, 1e4]], [0.0, 0.0]),
        ([[0.3, -5.0, 1e4], [0.4, -5.0, 1e4]], [0.0, 0.0]),
        ([[0.3, -5.0, 1e3], [0.4, -5.0, 1e4]], [0.0, 0.0]),
        ([[0.3, -5.0, 1e4], [0.4, -5.0, 5.0]], [0.0, 0.0]),
        ([[0.3, -1e9, 1e9], [0.4, -1e9, 1e9]], [0.0, 0.0]),
        ([[0.3, -5.0, inf], [0.4, -5.0, inf]], [0.0, 0.0]),
        ([[0.3, -5.0, inf], [0.4, none, inf]], [0.0, 0.0]),
        ([[0.3, -5.0, 5.0], [0.4, none, inf]], [0.0, 0.0]),
        ([[-4.0, -5.0, 5.0], [0.4, -5.0, 0.4]], [0.0, 0.0]),
        // The one can only leave its min when the other falls.
        ([[0.3, 0.3, 5.0], [0.4, -5.0, 5.0]], [0.3, -0.3]),
    ] {
        for plus in ["+", "- 2*", "+ 1e-3*"] {
            let e0 = format!("(e1 - {}) {plus} (e2 - {})", best[0], best[1]);
            let fit = with_two(two, &e0, "0*amp");
            let near = (fit.best[0].value - 0.9).abs() < 1e-4;
            if !near || !fit.on_bound.is_empty() || !flat(&fit) {
                let FeffitResult {
                    on_bound, covar, ..
                } = &fit;
                wrong.push(format!(
                    "{e0} {two:?}: on {on_bound:?}, {covar:?}, {:?}",
                    fit.best
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Where both are at the end that keeps them from sliding they are on it, and the
/// others have the uncertainties that they have with one variable for the sum.
#[test]
fn variables_known_by_their_sum_are_on_the_bounds_that_hold_both() {
    let mut params = variables(&[("amp", 0.8), ("ss", 0.003)]);
    params.add_var_bounded("e", 0.3, 0.0, 1.0).unwrap();
    let alone = fitted(&mut params, 13.0, ["e", "0*amp", "ss", "0*amp"]);
    for two in [
        [[0.3, 0.0, 1.0], [0.4, 0.0, 1.0]],
        [[0.3, 0.0, 1e4], [0.4, 0.0, FREE[1]]],
    ] {
        let fit = with_two(two, "e1 + e2", "0*amp");
        let said = format!("{two:?} {fit:?}");
        assert_eq!(fit.on_bound, ["e1", "e2"], "{said}");
        for (got, want) in fit.best.iter().zip(&alone.best).take(2) {
            let noise = fit.chi2_reduced.unwrap() / alone.chi2_reduced.unwrap();
            let (got, want) = (got.stderr.unwrap(), want.stderr.unwrap() * noise.sqrt());
            assert!((got / want - 1.0).abs() < 0.01, "{got}, not {want}: {said}");
        }
    }
}

/// What else tells the two apart, here ever less of ΔR, gives each the
/// uncertainty that follows from the sum's and ΔR's own, or none.
#[test]
fn variables_all_but_known_by_their_sum_have_no_false_uncertainty() {
    let of_two = with_two(
        [[0.3, FREE[0], FREE[1]], [0.0, FREE[0], FREE[1]]],
        "e1",
        "e2",
    );
    let covar = of_two.covar.unwrap();
    let of = |i: usize, j: usize| covar[i][j].unwrap();
    let mut wrong = Vec::new();
    for range in [FREE, [-1e3, 1e3], [-1e3, FREE[1]]] {
        for tenths in 10..=100 {
            let share = 10_f64.powf(-0.1 * f64::from(tenths));
            let of_1 = of(2, 2) + of(3, 3) / share / share - 2.0 * of(2, 3) / share;
            let want = [of_1.sqrt(), of(3, 3).sqrt() / share];
            let two = [[0.3, range[0], range[1]], [0.4, range[0], range[1]]];
            let fit = with_two(two, "e1 + e2", &format!("{share:e}*e2"));
            let told = fit.best[2..]
                .iter()
                .zip(want)
                .all(|(b, want)| b.stderr.is_some_and(|e| (e / want - 1.0).abs() < 0.1));
            let known = tenths <= 40;
            if !fit.on_bound.is_empty() || !(told || flat(&fit) && !known) {
                let FeffitResult {
                    on_bound, covar, ..
                } = &fit;
                let best = &fit.best[2..];
                wrong.push(format!(
                    "{share:e} {range:?}: {best:?}, not {want:?}, on {on_bound:?}, {:?}",
                    covar.as_ref().err()
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// An uncertainty of ten thousand times the range brings neither end nearer: `e`,
/// which the last digits of the data can take anywhere, is on one only when there.
#[test]
fn a_variable_that_the_data_hardly_tell_is_not_on_its_bound() {
    let mut params = variables(&[("amp", 0.8), ("ss", 0.003), ("e", 0.0)]);
    let known = fitted_with(5.0, &mut params, 13.0, ["e", "0*amp", "ss", "0*amp"]);
    let e0 = format!("{} + 1e-5*(e - 0.35)", known.best[2].value);
    for [min, max] in [[0.0, 1.0], [0.0, FREE[1]], [FREE[0], 1.0]] {
        for start in [0.35, 0.6] {
            let mut params = variables(&[("amp", 0.8), ("ss", 0.003)]);
            params.add_var_bounded("e", start, min, max).unwrap();
            let fit = fitted_with(5.0, &mut params, 13.0, [&e0, "0*amp", "ss", "0*amp"]);
            let said = format!("{start} in {min}..{max}: {:?} {:?}", fit.best, fit.covar);
            let e = &fit.best[2];
            let there = (e.value - min).min(max - e.value) <= 1e-4;
            assert_eq!(fit.on_bound, vec!["e"; usize::from(there)], "{said}");
            assert_eq!(e.stderr.is_none_or(|e| e < 100.0), there, "{said}");
        }
    }
}

/// Two peaks at one place, of which only the sum of the heights is known.
#[test]
fn peaks_known_only_by_their_sum_have_no_error_and_are_on_no_end() {
    let energy: Vec<f64> = (0..200).map(|i| 0.1 * f64::from(i)).collect();
    let mut group = XasGroup::from_mu("g", energy.clone(), vec![0.0; 200]);
    group.e0 = Some(10.0);
    let peak = |e: f64| (-(e - 10.0).powi(2) / 2.0).exp();
    group.flat = Some(
        energy
            .iter()
            .map(|&e| peak(e) + 0.01 * (31.0 * e).cos())
            .collect(),
    );
    let of = |name: &str, height: f64| Lineshape {
        name: name.to_owned(),
        shape: Shape::Gaussian,
        values: [height, 10.0, 1.0, 0.0],
        fixed: [false, true, true, true],
    };
    let of = [of("one", 0.7), of("two", 1.4)];
    let fit = peak_fit(&group, PeakSpace::Flat, -10.0, 10.0, &of, true).unwrap();
    assert!(fit.rfactor < 1e-3, "{fit:?}");
    assert_eq!((fit.on_bound, fit.errors), (Vec::new(), vec![[None; 4]; 2]));
}

/// Two standards that differ by some millionths can stand for each other: where
/// the data leave the weights inside their range they are on no end of it.
#[test]
fn weights_known_only_by_their_sum_are_on_no_bound() {
    let points = |f: fn(f64) -> f64| (0..150).map(move |i| f(0.02 * f64::from(i)));
    let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
    let one: Vec<f64> = points(|x| (3.0 * x).sin()).collect();
    let apart: Vec<f64> = points(|x| (-x).exp()).collect();
    let less = dot(&apart, &one) / dot(&one, &one);
    let apart: Vec<f64> = apart.iter().zip(&one).map(|(a, b)| a - less * b).collect();
    let mut noise: Vec<f64> = points(|x| 0.05 * (1550.0 * x).cos()).collect();
    for of in [&one, &apart] {
        let has = dot(&noise, of) / dot(of, of);
        noise.iter_mut().zip(of).for_each(|(n, a)| *n -= has * a);
    }
    for (weights, sum_to_one) in [([0.35, 0.6], false), ([0.35, 0.65], true)] {
        for share in [1e-3, 1e-5, 1e-7] {
            let two: Vec<f64> = one.iter().zip(&apart).map(|(a, b)| a + share * b).collect();
            let mix = one.iter().zip(&two).zip(&noise);
            let mix: Vec<f64> = mix
                .map(|((a, b), n)| weights[0] * a + weights[1] * b + n)
                .collect();
            let p = LincomboParams {
                sum_to_one,
                bounded: true,
            };
            let fit = lincombo_fit(&mix, &[one.clone(), two], &p).unwrap();
            let said = format!("{share} {fit:?}");
            assert!((fit.weights[0] - 0.35).abs() < 0.01, "{said}");
            assert!(fit.on_bound.is_empty(), "{said}");
            let within = 0.05 / 2_f64.sqrt() / dot(&apart, &apart).sqrt() / share;
            assert!(
                fit.stderr
                    .iter()
                    .flatten()
                    .all(|e| (e / within - 1.0).abs() < 0.1),
                "{within} {said}"
            );
        }
    }
}

/// A standard that is absent from the mix, or all of it.
#[test]
fn a_weight_on_its_bound_leaves_the_others_their_uncertainties() {
    let x = |i: i32| 0.02 * f64::from(i);
    let of = |f: fn(f64) -> f64| (0..150).map(|i| f(x(i))).collect::<Vec<f64>>();
    let standards = [
        of(|x| (3.0 * x).sin()),
        of(|x| (-x).exp()),
        of(|x| x / (1.0 + x * x)),
    ];
    let of_mix = |w: [f64; 3]| {
        let point = |i: usize| {
            let mix: f64 = w.iter().zip(&standards).map(|(w, s)| w * s[i]).sum();
            mix + 0.01 * (31.0 * i as f64).cos()
        };
        (0..150).map(point).collect::<Vec<f64>>()
    };
    for (mix, sum_to_one, on, errors) in [
        ([-0.2, 0.5, 0.7], true, "[0]", "[None, Some(_), Some(_)]"),
        ([-0.2, 0.5, 0.7], false, "[0]", "[None, Some(_), Some(_)]"),
        ([0.5, 0.7, -0.2], false, "[2]", "[Some(_), Some(_), None]"),
        ([0.5, 0.7, -0.2], true, "[2]", "[Some(_), Some(_), None]"),
        ([1.3, -0.2, -0.1], true, "[0, 1, 2]", "[None, None, None]"),
        ([0.3, 0.3, 0.4], true, "[]", "[Some(_), Some(_), Some(_)]"),
    ] {
        let p = LincomboParams {
            sum_to_one,
            bounded: true,
        };
        let fit = lincombo_fit(&of_mix(mix), &standards, &p).unwrap();
        let said = format!("{fit:?}");
        assert!(said.contains(&format!("on_bound: {on}")), "{mix:?} {said}");
        let given = said.split_once("stderr: ").unwrap().1;
        let given = given.split_once(']').unwrap().0;
        let mut told = String::new();
        for (k, part) in given.split("Some(").enumerate() {
            let rest = if k == 0 {
                part
            } else {
                part.split_once(')').unwrap().1
            };
            told += if k == 0 { "" } else { "Some(_)" };
            told += rest;
        }
        assert_eq!(format!("{told}]"), errors, "{mix:?} {said}");
    }
}

/// The noise is told by the misfit: where none is left but rounding, an
/// uncertainty would say that the values are known exactly.
#[test]
fn a_fit_without_misfit_has_no_uncertainties() {
    let truth = [0.9, 0.0, 0.0, 0.004, 0.0];
    let near = [0.8, 0.5, 0.01, 0.005, 1e-5];
    for start in [truth, near] {
        let names = ["amp", "e", "dr", "ss", "c3"];
        let of: Vec<_> = names.into_iter().zip(start).collect();
        let mut params = variables(&of);
        params.add_expr("twice", "2*ss");
        let fit = fitted_with(0.0, &mut params, 13.0, ["e", "dr", "ss", "c3"]);
        assert!(fit.rfactor < 1e-15, "{}", fit.rfactor);
        let why = reason(&fit);
        assert!(why.starts_with("NoMisfit"), "{why}");
    }
}

/// A misfit of some millionths of the data is small, and is one.
#[test]
fn a_small_misfit_has_its_uncertainties() {
    let mut params = variables(&[("amp", 0.8), ("ss", 0.005)]);
    let fit = fitted_with(1e-3, &mut params, 13.0, ["0", "0", "ss", "0"]);
    assert!(fit.covar.is_ok(), "{fit:?}");
    assert!(fit.rfactor < 1e-9, "{}", fit.rfactor);
    assert!((fit.best[0].value - 0.9).abs() < 1e-5);
    assert!(fit.best[0].stderr.is_some_and(|e| e > 0.0 && e < 1e-5));
}

/// What nothing was searched for misses no uncertainty.
#[test]
fn a_fit_of_fixed_variables_gives_no_reason() {
    let mut params = Parameters::new();
    params.add_fixed("amp", 0.8);
    params.add_fixed("ss", 0.003);
    let fit = fitted(&mut params, 13.0, ["0", "0", "ss", "0"]);
    assert_eq!(fit.covar, Ok(Vec::new()));
    let of_paths = fit.path_params.iter().map(|p| p.stderr);
    assert!(of_paths.eq([Some(0.0); 8]), "{:?}", fit.path_params);
    assert!(fit.chi2_reduced.is_some_and(|v| v > 0.0));
}

/// larch's values, from the least χ² lmfit counts with, 1e-250 a point.
#[test]
fn a_fit_without_misfit_has_information_criteria() {
    let mut params = variables(&[("amp", 0.9)]);
    let fit = fitted_with(0.0, &mut params, 13.0, ["0", "0", "0.004", "0"]);
    assert_eq!((fit.chi_square, fit.best[0].value), (0.0, 0.9));
    let least = fit.n_idp * 1e-250_f64.ln();
    let near = |got: f64, want: f64| (got - want).abs() < 1e-9 * want.abs();
    assert!(near(fit.aic, least + 2.0), "{}", fit.aic);
    assert!(near(fit.bic, least + fit.n_idp.ln()), "{}", fit.bic);
}

/// `sqrt(amp - amp)` has no slope, where first-order propagation has nothing
/// to give; the others keep theirs.
#[test]
fn a_definition_without_a_slope_has_no_uncertainty() {
    let mut params = variables(&[("amp", 0.8), ("ss", 0.003)]);
    params.add_expr("root", "sqrt(amp - amp)");
    let fit = fitted(&mut params, 13.0, ["0", "root", "ss", "0"]);
    let said = format!("{fit:?}");
    assert!(!said.contains("NaN"), "{said}");
    assert_eq!(said.matches("stderr: None").count(), 2, "{said}");
    assert!(said.contains("covar: Ok("), "{said}");
}

/// larch's uncertainties, for a temperature difference `dT` that is fixed at 0.
#[test]
fn a_fixed_parameter_adds_nothing_to_an_uncertainty() {
    let (of_amp, of_b) = (3.2053e-6, 2.3196495599e-8);
    for (amp, ss, amp_error, ss_error) in [
        ("a", "b + 0.001*sqrt(dT)", of_amp, of_b),
        ("a*(1 + sqrt(dT*b))", "b + sqrt(a*dT)", of_amp, of_b),
        ("a + b*sqrt(dT)", "b", of_amp, of_b),
        ("a*(1 + dT**0.5)", "b*exp(0.1*sqrt(dT))", of_amp, of_b),
        (
            "a*(1 + acos(1 + dT))",
            "b*(1 + asin(1 + dT) - pi/2)",
            of_amp,
            of_b,
        ),
    ] {
        let mut params = variables(&[("a", 0.8), ("b", 0.003)]);
        params.add_fixed("dT", 0.0);
        params.add_expr("amp", amp);
        params.add_expr("ss", ss);
        let fit = fitted(&mut params, 13.0, ["0", "0", ss, "0"]);
        let of_path = |name: &str| fit.path_params.iter().find(|p| p.name == name).unwrap();
        for (got, want) in [
            (fit.derived[0].stderr, amp_error),
            (fit.derived[1].stderr, ss_error),
            (of_path("s02").stderr, amp_error),
            (of_path("sigma2").stderr, ss_error),
        ] {
            let near = got.is_some_and(|e| (e / want - 1.0).abs() < 1e-3);
            assert!(near, "{got:?}, not {want}: {amp}, {ss}");
        }
    }
}
