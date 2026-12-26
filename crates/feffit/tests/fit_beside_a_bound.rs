//! Fits of a shell that is not there: its amplitude ends on a bound of 0, where
//! its own e0, ΔR, σ², cumulants or ei change nothing. None is refused, and the
//! others have their uncertainties, those larch gives them where
//! `scripts/ref_feffit_held.py` made the fit.

use std::path::PathBuf;

use feffit::feffdat::FeffPath;
use feffit::params::Parameters;
use feffit::xasdata::Window;
use feffit::{
    DataSet, FeffitResult, FitDataSet, FitError, FitSpace, PathSpec, Spec, Transform, feffit,
    feffit_eval,
};

const POINTS: usize = 320;
/// The first shell's variables and their starts.
const SHELL: [(&str, f64); 4] = [("amp", 0.8), ("e", 0.0), ("dr", 0.0), ("ss", 0.004)];
/// The second shell's own values, what it takes without, and what they are of
/// its path.
const OWN: [[&str; 3]; 6] = [
    ["e2", "e", "e0"],
    ["dr2", "dr", "deltar"],
    ["ss2", "ss", "sigma2"],
    ["c32", "0", "third"],
    ["c42", "0", "fourth"],
    ["ei2", "0", "ei"],
];

fn data(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    dir.join(name)
}

/// One fit of the script's file.
struct Line {
    data: String,
    own: Vec<String>,
    most: f64,
    rfactor: f64,
    of: Vec<Of>,
}

struct Of {
    name: String,
    /// The value at the least misfit, and larch's uncertainty there.
    value: f64,
    least: Option<f64>,
    /// The uncertainty in larch's fit with the second shell's own values fixed.
    beside: Option<f64>,
}

fn lines() -> Vec<Line> {
    let text = std::fs::read_to_string(data("ref_feffit_held.txt")).unwrap();
    let line = |l: &str| {
        let words: Vec<&str> = l.split_whitespace().collect();
        let own = words[1].split('+').filter(|&own| own != "none");
        let of = words[4..].as_chunks::<4>().0.iter().map(|w| Of {
            name: w[0].to_owned(),
            value: w[1].parse().unwrap(),
            least: w[2].parse().ok(),
            beside: w[3].parse().ok(),
        });
        Line {
            data: words[0].to_owned(),
            own: own.map(str::to_owned).collect(),
            most: words[2].parse().unwrap(),
            rfactor: words[3].parse().unwrap(),
            of: of.collect(),
        }
    };
    text.lines().map(line).collect()
}

fn set(chi: Vec<f64>, specs: [[Spec; 7]; 2]) -> [FitDataSet; 1] {
    let k = (0..POINTS).map(|i| 0.05 * i as f64).collect();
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
        3.6,
        0.0,
        None,
        Window::Hanning,
        0.0,
        FitSpace::R,
    );
    let paths: Vec<FeffPath> = ["feff0001.dat", "feff0002.dat"]
        .map(|name| FeffPath::from_path(data(name)).unwrap())
        .into();
    let specs = specs.into_iter().zip(&paths).map(
        |([s02, e0, deltar, sigma2, third, fourth, ei], path)| PathSpec {
            s02,
            e0,
            deltar,
            sigma2,
            third,
            fourth,
            ei,
            ..PathSpec::defaults(path.feffdat().degen)
        },
    );
    let specs = specs.collect();
    [FitDataSet {
        dataset: DataSet::new(k, chi, paths, transform.unwrap()),
        specs,
        epsilon_k: Some(1e-3),
    }]
}

/// χ(k) of the script's `shells`.
fn shells(amp2: f64) -> Vec<f64> {
    let first = [0.9, 1.0, 0.01, 0.005, 0.0, 0.0, 0.0].map(Spec::Const);
    let second = [amp2, 1.0, 0.01, 0.007, 0.0, 0.0, 0.0].map(Spec::Const);
    let mut of = set(vec![0.0; POINTS], [first, second]);
    feffit_eval(&mut Parameters::new(), &mut of).unwrap();
    of[0].dataset.model_chi_sum().unwrap()
}

/// The script's `normal`.
fn normal(seed: &mut u64) -> f64 {
    let draws = (0..12).map(|_| {
        *seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (*seed >> 11) as f64 / (1u64 << 53) as f64
    });
    draws.sum::<f64>() - 6.0
}

/// The script's data `noise{run}`.
fn noise(run: usize) -> Vec<f64> {
    let (mut chi, mut seed) = (shells(0.0), 12345);
    (0..run * POINTS).for_each(|_| _ = normal(&mut seed));
    chi.iter_mut()
        .for_each(|chi| *chi += 1e-3 * normal(&mut seed));
    chi
}

/// `chi` with the script's sine.
fn with_sine(mut chi: Vec<f64>) -> Vec<f64> {
    for (i, chi) in chi.iter_mut().enumerate() {
        *chi += 1e-3 * (1.7 * i as f64).sin();
    }
    chi
}

/// `chi` as the first shell and a second whose amplitude `amp2` is
/// `[start, min, max]`, and which has `own` values; `add` adds the others.
fn fitted(
    chi: Vec<f64>,
    amp2: [f64; 3],
    own: &[String],
    add: impl Fn(&mut Parameters, &str),
) -> Result<FeffitResult, FitError> {
    let mut params = Parameters::new();
    for (name, _) in SHELL {
        add(&mut params, name);
    }
    for own in own {
        add(&mut params, own);
        params.add_expr(&format!("ss_and_{own}"), &format!("ss + {own}"));
    }
    let [start, min, max] = amp2;
    params.add_var_bounded("amp2", start, min, max).unwrap();
    let expr = |s: &str| Spec::Expr(s.to_owned());
    let first = ["amp", "e", "dr", "ss", "0", "0", "0"].map(expr);
    let second = OWN.map(|[name, other, _]| {
        let has = own.iter().any(|own| own == name);
        expr(if has { name } else { other })
    });
    let [e0, deltar, sigma2, third, fourth, ei] = second;
    let second = [expr("amp2"), e0, deltar, sigma2, third, fourth, ei];
    feffit(&mut params, &mut set(chi, [first, second]))
}

fn free(params: &mut Parameters, name: &str) {
    let mut starts = SHELL.iter().chain(&[("ss2", 0.005)]);
    let start = starts.find(|(of, _)| *of == name);
    params.add_var(name, start.map_or(0.0, |(_, start)| *start));
}

fn error(fit: &FeffitResult, name: &str) -> Option<f64> {
    fit.best.iter().find(|b| b.name == name).unwrap().stderr
}

/// The uncertainties of the others are those of the fit with the second shell's
/// own values fixed where they ended, but for the count of the variables.
#[test]
fn a_value_that_acts_only_through_one_on_its_bound_costs_the_others_nothing() {
    for (amp2, bounds) in [(-0.1, [0.5, 0.0, 1.0]), (0.1, [-0.5, -1.0, 0.0])] {
        let chi = with_sine(shells(amp2));
        for own in [&["c32"][..], &["c42"], &["ss2"], &["dr2"], &["ss2", "c42"]] {
            let own: Vec<String> = own.iter().map(|&own| own.to_owned()).collect();
            let what = format!("{amp2} {own:?}");
            let fit = fitted(chi.clone(), bounds, &own, free);
            let fit = fit.unwrap_or_else(|e| panic!("{what}: {e}"));
            let said = format!("{fit:?}");
            for told in [
                r#"on_bound: ["amp2"]"#.to_owned(),
                format!("without_effect: {own:?}"),
            ] {
                assert!(said.contains(&told), "{what}: no {told} in {said}");
            }

            let end = |name: &str| fit.best.iter().find(|b| b.name == name).unwrap().value;
            let beside = fitted(chi.clone(), bounds, &own, |params, name| {
                if own.iter().any(|own| own == name) {
                    params.add_fixed(name, end(name));
                } else {
                    free(params, name);
                }
            });
            let beside = beside.unwrap();
            let of_noise = |fit: &FeffitResult| fit.chi2_reduced.unwrap().sqrt();
            let scale = of_noise(&fit) / of_noise(&beside);
            for (name, _) in SHELL {
                let (got, want) = (error(&fit, name), error(&beside, name));
                let (got, want) = (got.unwrap(), scale * want.unwrap());
                assert!(
                    (got / want - 1.0).abs() < 1e-3,
                    "{what} {name}: {got} {want}"
                );
            }
            for own in ["amp2".to_owned()].iter().chain(&own) {
                assert_eq!(error(&fit, own), None, "{what} {own}");
            }
            assert!(fit.derived.iter().all(|d| d.stderr.is_none()), "{what}");
            for [name, _, of] in OWN {
                let mut second = fit.path_params.iter().filter(|p| p.path == 1);
                let error = second.find(|p| p.name == of).unwrap().stderr;
                let none = own.iter().any(|own| own == name);
                assert_eq!(error.is_none(), none, "{what} {of}");
            }
        }
    }
}

/// Where the search stops beside the bound follows the last digit of the data,
/// and so the library of the elementary functions that is linked.
#[test]
fn the_last_digit_of_the_data_costs_no_uncertainty() {
    let (chi, own) = (noise(4), ["ss2", "c42"].map(str::to_owned));
    let mut seed = 7;
    let mut last_digits = || {
        let round = |chi: &f64| chi * (1.0 + 0.5 * f64::EPSILON * normal(&mut seed));
        fitted(
            chi.iter().map(round).collect(),
            [0.5, 0.0, f64::INFINITY],
            &own,
            free,
        )
        .unwrap()
    };
    let errors = |fit: &FeffitResult| {
        assert_eq!(fit.on_bound, ["amp2"], "{:?}", fit.covar);
        assert_eq!(fit.without_effect, own);
        SHELL.map(|(name, _)| error(fit, name).unwrap())
    };
    let first = errors(&last_digits());
    for _ in 0..40 {
        for (got, want) in errors(&last_digits()).iter().zip(&first) {
            assert!((got / want - 1.0).abs() < 1e-3, "{got} {want}");
        }
    }
}

/// The fit of `chi` against larch's `line`: whether larch has uncertainties to
/// compare with where the fit ends, and at the least misfit.
///
/// A second shell that follows the noise has a long flat valley of `amp2`. Where
/// a search stops in it follows the last digit of the data, and the uncertainty
/// of `amp2` is up to 70 % off there. Those of the second shell are therefore
/// compared in a fit from the least misfit.
fn as_larch(chi: Vec<f64>, line: &Line) -> [bool; 2] {
    let what = format!("{} {:?} {}", line.data, line.own, line.most);
    let fit = |start, add: &dyn Fn(&mut Parameters, &str)| {
        let fit = fitted(chi.clone(), [start, 0.0, line.most], &line.own, add);
        fit.unwrap_or_else(|e| panic!("{what}: {e}"))
    };
    let compared = |fit: &FeffitResult, name: &str, larchs: Option<f64>, within: f64| {
        let ours = error(fit, name).unwrap();
        let apart = larchs.map(|larchs| (ours / larchs - 1.0).abs());
        assert!(
            apart.is_none_or(|apart| apart < within),
            "{what} {name}: {ours} {larchs:?}"
        );
        apart.is_some()
    };

    let ended = fit(0.5, &free);
    assert!(
        ended.rfactor <= line.rfactor * 1.0001,
        "{what}: {} {}",
        ended.rfactor,
        line.rfactor
    );
    let on = ended.on_bound == ["amp2"];
    for Of { name, .. } in &line.of {
        let none = on && (name == "amp2" || line.own.contains(name));
        assert_eq!(
            error(&ended, name).is_none(),
            none,
            "{what} {name}: {:?}",
            ended.covar
        );
    }
    let of = |name: &str| line.of.iter().find(|of| of.name == name).unwrap();
    let any = SHELL.iter().map(|(name, _)| {
        let larchs = if on { of(name).beside } else { of(name).least };
        compared(&ended, name, larchs, 0.005)
    });
    let any: Vec<bool> = any.collect();
    if on {
        return [any.contains(&true), false];
    }

    let least = fit(of("amp2").value, &|params, name| {
        params.add_var(name, of(name).value);
    });
    let all = line.of.iter();
    let all = all.map(|of| compared(&least, &of.name, of.least, 1e-5));
    let all: Vec<bool> = all.collect();
    [any.contains(&true), !all.contains(&false)]
}

#[test]
fn a_shell_of_negative_amplitude_leaves_the_others_larchs_uncertainties() {
    let mut any = Vec::new();
    for line in lines() {
        if let Ok(amp2) = line.data.parse() {
            any.push(as_larch(with_sine(shells(amp2)), &line)[0]);
        }
    }
    let compared = any.iter().filter(|&&any| any).count();
    assert!(2 * compared > any.len(), "{compared} of {}", any.len());
}

#[test]
fn a_shell_of_noise_leaves_the_others_larchs_uncertainties() {
    let mut any = Vec::new();
    for line in lines() {
        if let Some(run) = line.data.strip_prefix("noise") {
            any.push(as_larch(noise(run.parse().unwrap()), &line));
        }
    }
    for of in 0..2 {
        let compared = any.iter().filter(|any| any[of]).count();
        assert!(2 * compared > any.len(), "{compared} of {}", any.len());
    }
}
