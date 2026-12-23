//! The ends of `lmdif` that are no fit. On an improper problem (MINPACK
//! `info = 0`: here an empty residual vector) no factorization ran, so the
//! covariance is undefined and `covar` must say so instead of indexing the
//! empty Jacobian columns.

use feffit::lm::{LmConfig, lmdif};

#[test]
fn covar_is_none_when_the_input_was_rejected() {
    let cfg = LmConfig {
        ftol: 1.0e-6,
        xtol: 1.0e-6,
        gtol: 1.0e-6,
        maxfev: 100,
        epsfcn: 1.0e-10,
        factor: 100.0,
    };
    let res = lmdif(|_x: &[f64]| Vec::new(), &[1.0, 2.0], &cfg);
    assert_eq!(res.info, 0);
    assert_eq!(res.best(), None);
    assert!(res.covar().is_none());
}

/// MINPACK takes a NaN gradient, or one over an infinite norm, for 0 and ends
/// with `info = 4` where it is.
#[test]
fn a_search_with_no_finite_residual_or_slope_has_no_best_values() {
    let none = |case, fcn: fn(&[f64]) -> Vec<f64>| {
        let res = lmdif(fcn, &[1.0, 2.0], &LmConfig::default());
        assert_eq!((res.info, res.best()), (4, None), "{case}");
    };
    none("NaN", |x| vec![x[0], x[1], f64::NAN]);
    none("infinite", |x| vec![x[0], x[1], f64::INFINITY]);
    none("infinite norm", |x| vec![x[0], x[1], f64::MAX, f64::MAX]);
    none("NaN beside the start", |x| {
        vec![x[0] - 1.0, if x[1] == 2.0 { 0.5 } else { f64::NAN }]
    });
}

/// The line 1.05 + 2x is the nearest to the points. Tolerances of 0 are met by
/// nothing, and MINPACK then ends as near as a double tells, `info` 6 to 8.
#[test]
fn a_search_that_settled_or_gave_up_has_its_best_values() {
    let off = |p: &[f64]| -> Vec<f64> {
        let points = [(0.0, 1.0), (1.0, 3.2), (2.0, 4.9), (3.0, 7.1)];
        points.map(|(x, y)| p[0] + p[1] * x - y).to_vec()
    };
    let cases = [
        ([0.0, 0.0], 1.0e-8, 100, 1..=3),
        ([0.0, 0.0], 0.0, 100, 6..=8),
        ([1.0, 1.0], 0.0, 100, 6..=8),
        ([0.0, 0.0], 0.0, 6, 5..=5),
    ];
    for (start, tolerance, maxfev, ends) in cases {
        let cfg = LmConfig {
            ftol: tolerance,
            xtol: tolerance,
            gtol: 0.0,
            maxfev,
            epsfcn: 1.0e-6,
            factor: 100.0,
        };
        let res = lmdif(off, &start, &cfg);
        assert!(ends.contains(&res.info), "{ends:?}: {}", res.info);
        let (best, gave_up) = res.best().unwrap();
        assert!((best[0] - 1.05).abs() < 1e-3, "{ends:?}: {best:?}");
        assert!((best[1] - 2.0).abs() < 1e-3, "{ends:?}: {best:?}");
        assert_eq!(gave_up, (ends == (5..=5)).then_some(res.nfev), "{ends:?}");
    }
}
