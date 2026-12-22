//! An uncertainty or reduced χ² a fit does not define is absent, with the
//! reason: no NaN, no "± 0" and no negative reduced χ².

use std::path::PathBuf;

use feffit::feffdat::FeffPath;
use feffit::params::Parameters;
use feffit::xasdata::Window;
use feffit::{DataSet, FeffitResult, FitDataSet, FitSpace, PathSpec, Spec, Transform, feffit};

/// A fit of one Cu path, `amp` = 0.9 and `σ²` = 0.004, over k from 3 to `kmax`
/// with the variables and definitions of `params`, and `specs` for its e0,
/// deltar, σ² and third.
fn fitted(params: &mut Parameters, kmax: f64, specs: [&str; 4]) -> FeffitResult {
    fitted_with(1e-3, params, kmax, specs)
}

fn fitted_with(noise: f64, params: &mut Parameters, kmax: f64, specs: [&str; 4]) -> FeffitResult {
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
        s02: Spec::Const(0.9),
        sigma2: Spec::Const(0.004),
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

/// The search ends on the bound or a hair's breadth from it. Only on it does the
/// fit no longer change with the variable, which is then the one named.
#[test]
fn a_variable_ending_on_its_bound_is_named_for_the_missing_uncertainties() {
    let below = |max| (f64::NEG_INFINITY, max);
    let above = |min| (min, f64::INFINITY);
    let mut on_it = 0;
    for ((min, max), start) in [
        (below(0.5), 0.5),
        (below(0.01), 0.01),
        (below(0.01), -0.49),
        (above(1.5), 1.5),
        (above(1.5), 2.0),
        (above(5.0), 5.5),
    ] {
        let mut params = Parameters::new();
        params.add_var_bounded("amp", start, min, max).unwrap();
        let fit = fitted(&mut params, 13.0, ["0", "0", "0.003", "0"]);
        let said = format!("{fit:?}");
        assert!(!said.contains("NaN"), "{said}");
        assert_ne!(fit.best[0].stderr, Some(0.0), "{said}");
        if !said.contains("covar: Ok(") {
            assert!(said.contains(r#"covar: Err(OnBound(["amp"]))"#), "{said}");
            on_it += 1;
        }
    }
    assert!(on_it > 0);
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
