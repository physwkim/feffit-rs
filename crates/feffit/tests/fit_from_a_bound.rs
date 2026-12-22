//! Fits that start with a variable on its min or max, or next to it. Where
//! lmfit's transform is flat its search keeps the value or runs off; the fit
//! ends with no more misfit than that search, and off the bound when the data
//! are.

use std::path::PathBuf;

use feffit::feffdat::FeffPath;
use feffit::params::Parameters;
use feffit::xasdata::Window;
use feffit::{
    DataSet, FeffitResult, FitDataSet, FitError, FitSpace, PathSpec, Spec, Transform, feffit,
};

const NONE: f64 = f64::INFINITY;
/// amp, e0, deltar, σ², third and fourth of the data without a cumulant.
const PLAIN: [f64; 6] = [0.9, 1.0, 0.01, 0.009, 0.0, 0.0];

fn third(c3: f64) -> [f64; 6] {
    let [amp, e0, dr, ss, _, c4] = PLAIN;
    [amp, e0, dr, ss, c3, c4]
}

fn fourth(c4: f64) -> [f64; 6] {
    let [amp, e0, dr, ss, c3, _] = PLAIN;
    [amp, e0, dr, ss, c3, c4]
}

/// One Cu path with the values `of`, on χ(k) data.
fn set(chi: Vec<f64>, of: [Spec; 6]) -> [FitDataSet; 1] {
    let k = (0..320).map(|i| 0.05 * f64::from(i)).collect();
    let transform = Transform::new(
        3.0,
        14.0,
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
    let [s02, e0, deltar, sigma2, third, fourth] = of;
    let spec = PathSpec {
        s02,
        e0,
        deltar,
        sigma2,
        third,
        fourth,
        ..PathSpec::defaults(path.feffdat().degen)
    };
    [FitDataSet {
        dataset: DataSet::new(k, chi, vec![path], transform.unwrap()),
        specs: vec![spec],
        epsilon_k: Some(1e-3),
    }]
}

fn data(truth: [f64; 6]) -> Vec<f64> {
    let mut model = set(vec![0.0; 320], truth.map(Spec::Const));
    feffit::feffit_eval(&mut Parameters::new(), &mut model).unwrap();
    let chi = model[0].dataset.model_chi_sum().unwrap();
    let noise = |i: usize| 1e-3 * (1.7 * i as f64).sin();
    chi.iter().enumerate().map(|(i, c)| c + noise(i)).collect()
}

/// The four variables of the first shell, and `which` of them, or a cumulant
/// beside them, from `start` in `min..max`.
fn variables(which: &str, (start, min, max): (f64, f64, f64)) -> Parameters {
    let mut params = Parameters::new();
    for (name, v) in [("amp", 0.8), ("e", 0.0), ("dr", 0.0), ("ss", 0.005)] {
        if name != which {
            params.add_var(name, v);
        } else {
            params.add_var_bounded(name, start, min, max).unwrap();
        }
    }
    if which.starts_with('c') {
        params.add_var_bounded(which, start, min, max).unwrap();
    }
    params
}

fn fit(which: &str, params: &mut Parameters, chi: &[f64]) -> Result<FeffitResult, FitError> {
    let of = ["amp", "e", "dr", "ss", "c3", "c4"].map(|name| {
        let free = name == which || !name.starts_with('c');
        Spec::Expr(if free { name } else { "0" }.to_owned())
    });
    feffit(params, &mut set(chi.to_vec(), of))
}

/// `NONE`: larch stops with an error.
struct Case {
    which: &'static str,
    truth: [f64; 6],
    from: (f64, f64, f64),
    larch: f64,
    least: f64,
}

/// The R factor of larch's fit and the least one there is in the range.
fn cases() -> Vec<Case> {
    let of = |which, truth, least, of: &[(f64, f64, f64, f64)]| -> Vec<Case> {
        let case = |&(start, min, max, larch)| Case {
            which,
            truth,
            from: (start, min, max),
            larch,
            least,
        };
        of.iter().map(case).collect()
    };
    [
        of(
            "c3",
            third(1e-4),
            1.3532e-10,
            &[
                (0.0, -NONE, NONE, 1.3532e-10),
                (0.0, 0.0, NONE, 1.3532e-10),
                (1e-7, 0.0, NONE, 1.3532e-10),
                (4e-7, 0.0, NONE, 1.3532e-10),
                (1e-5, 0.0, NONE, 1.3532e-10),
                (1e-4, 0.0, NONE, 1.3532e-10),
                (0.0, 0.0, 1e-3, 2.1197e-10),
                (0.0, 0.0, 0.01, 1.3534e-10),
                (0.0, 0.0, 1.0, 1.3532e-10),
            ],
        ),
        of(
            "c3",
            third(0.0),
            1.3687e-10,
            &[
                (0.0, -NONE, NONE, 1.3687e-10),
                (0.0, 0.0, NONE, 1.3687e-10),
                (1e-7, 0.0, NONE, 1.3687e-10),
                (4e-7, 0.0, NONE, 1.3687e-10),
                (1e-5, 0.0, NONE, 1.3687e-10),
                (1e-4, 0.0, NONE, 1.3687e-10),
                (0.0, 0.0, 1e-3, 1.4054e-10),
                (0.0, 0.0, 0.01, 1.3687e-10),
                (0.0, 0.0, 1.0, 1.3687e-10),
            ],
        ),
        of(
            "c3",
            third(-1e-4),
            2.4489e-4,
            &[
                (0.0, 0.0, NONE, 2.4489e-4),
                (1e-7, 0.0, NONE, 2.4489e-4),
                (4e-7, 0.0, NONE, 2.4489e-4),
                (1e-5, 0.0, NONE, 2.4489e-4),
                (1e-4, 0.0, NONE, 2.4489e-4),
                (0.0, 0.0, 1e-3, 2.4621e-4),
                (0.0, 0.0, 0.01, 2.9247e-1),
                (0.0, 0.0, 1.0, 2.4489e-4),
            ],
        ),
        of(
            "c4",
            fourth(1e-5),
            1.3347e-10,
            &[
                (0.0, -NONE, NONE, 1.3347e-10),
                (0.0, 0.0, NONE, NONE),
                (1e-7, 0.0, NONE, 1.3347e-10),
                (4e-7, 0.0, NONE, 1.3347e-10),
                (1e-5, 0.0, NONE, 1.3347e-10),
                (1e-4, 0.0, NONE, 1.3347e-10),
                (0.0, 0.0, 1e-3, 1.2358e-8),
                (0.0, 0.0, 0.01, 2.2701e-1),
                (0.0, 0.0, 1.0, NONE),
            ],
        ),
        of(
            "c4",
            fourth(0.0),
            1.4432e-10,
            &[
                (0.0, 0.0, NONE, NONE),
                (1e-7, 0.0, NONE, 1.4431e-10),
                (4e-7, 0.0, NONE, 1.4432e-10),
                (1e-5, 0.0, NONE, 1.4432e-10),
                (1e-4, 0.0, NONE, 1.4432e-10),
                (0.0, 0.0, 1e-3, 2.5075e-9),
                (0.0, 0.0, 0.01, 2.7289e-1),
                (0.0, 0.0, 1.0, NONE),
            ],
        ),
        of(
            "ss",
            PLAIN,
            1.4431e-10,
            &[(0.003, -NONE, NONE, 1.4431e-10), (0.0, 0.0, NONE, 1.0)],
        ),
        of(
            "ss",
            PLAIN,
            2.6039e-2,
            &[
                (0.003, 0.0, 0.006, 2.6039e-2),
                (0.006, 0.0, 0.006, 1.0821e-1),
                (0.003, -NONE, 0.006, 2.6039e-2),
            ],
        ),
        of("ss", PLAIN, 2.2619e-3, &[(0.012, 0.01, NONE, 2.2619e-3)]),
        of(
            "amp",
            PLAIN,
            2.2893e-3,
            &[
                (0.7, 0.0, 0.8, 2.2893e-3),
                (0.8, 0.0, 0.8, 2.2893e-3),
                (0.7, -NONE, 0.8, 2.2893e-3),
            ],
        ),
        of(
            "amp",
            PLAIN,
            1.8542e-3,
            &[(1.0, 1.0, NONE, 7.4544e-1), (1.2, 1.0, NONE, 1.8542e-3)],
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[test]
fn a_fit_from_a_bound_has_no_more_misfit_than_larchs_and_leaves_it() {
    let mut wrong = Vec::new();
    for case in cases() {
        let mut params = variables(case.which, case.from);
        let said = match fit(case.which, &mut params, &data(case.truth)) {
            Ok(f) if f.rfactor <= case.larch * 1.001 && f.rfactor <= 1.02 * case.least => continue,
            Ok(f) => format!("R = {:.4e} at {:?}", f.rfactor, params.symbols()),
            Err(e) => e.to_string(),
        };
        let Case {
            which,
            truth,
            from,
            larch,
            least,
        } = case;
        wrong.push(format!(
            "{which} from {from:?} for {truth:?}: {said}; larch {larch:e}, least {least:e}"
        ));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// "Use fit as guess", over and over: the variable that ended on its bound
/// starts there.
#[test]
fn a_fit_from_its_own_result_stays_there() {
    let mut wrong = Vec::new();
    for (which, truth, start) in [
        ("c3", third(-1e-4), 1e-5),
        ("c4", fourth(-1e-6), 1e-6),
        ("c4", fourth(0.0), 1e-6),
        ("c3", third(0.0), 1e-6),
    ] {
        let chi = data(truth);
        let mut params = variables(which, (start, 0.0, NONE));
        let first = fit(which, &mut params, &chi).unwrap().rfactor;
        for run in 1..3 {
            let said = match fit(which, &mut params, &chi) {
                Ok(f) if f.rfactor <= first * 1.001 => continue,
                Ok(f) => format!("R = {:.4e}", f.rfactor),
                Err(e) => e.to_string(),
            };
            wrong.push(format!(
                "{which} for {truth:?}, refit {run}: {said} after R = {first:.4e}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
