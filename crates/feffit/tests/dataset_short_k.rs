//! Fits whose data end below the transform's k-range (an AUTOBK kmax under
//! the Feffit kmax). The residual must stop at the data's last k, as larch's
//! `[iqmin:iqmax]` slice of `_chi` does, instead of indexing past it; a range
//! holding no data at all, or fewer points than variables, is an error rather
//! than an optimizer panic.

use feffit::feffdat::{FeffPath, Interp, KGrid, PathParams, ff2chi};
use feffit::params::Parameters;
use feffit::transform::FitSpace;
use feffit::xafsft::Window;
use feffit::{DataSet, FitDataSet, PathSpec, Spec, Transform, feffit};

const PATH: &str = "tests/data/feff0001.dat";

/// Synthetic first-shell χ(k) from `feff0001.dat`, cut at `kmax_data`.
fn short_data(kmax_data: f64) -> (Vec<f64>, Vec<f64>, f64) {
    let probe = FeffPath::from_path(PATH).unwrap();
    let degen = probe.feffdat().degen;
    let mut truth = probe.with_params(PathParams {
        s02: 0.9,
        sigma2: 0.005,
        ..PathParams::defaults(degen)
    });
    let (k, chi) = ff2chi(
        std::slice::from_mut(&mut truth),
        &KGrid::default_step(),
        Interp::Cubic,
    )
    .unwrap();
    let n = k.iter().position(|&kk| kk > kmax_data).unwrap();
    (k[..n].to_vec(), chi[..n].to_vec(), degen)
}

fn transform(kmin: f64, kmax: f64, space: FitSpace) -> Transform {
    over_r(kmin, kmax, 1.0, 4.0, space)
}

fn over_r(kmin: f64, kmax: f64, rmin: f64, rmax: f64, space: FitSpace) -> Transform {
    Transform::new(
        kmin,
        kmax,
        vec![2],
        1.0,
        None,
        Window::Hanning,
        2048,
        0.05,
        rmin,
        rmax,
        0.0,
        None,
        Window::Hanning,
        0.0,
        space,
    )
    .expect("a transform")
}

fn k_transform(kmin: f64, kmax: f64) -> Transform {
    transform(kmin, kmax, FitSpace::K)
}

/// One first-shell path with `amp`, `sig2` (and `de0` when asked) varied.
fn fit_dataset(
    data_k: Vec<f64>,
    data_chi: Vec<f64>,
    degen: f64,
    trans: Transform,
    with_e0: bool,
) -> FitDataSet {
    let path = FeffPath::from_path(PATH).unwrap();
    let mut spec = PathSpec::defaults(degen);
    spec.s02 = Spec::Expr("amp".into());
    spec.sigma2 = Spec::Expr("sig2".into());
    if with_e0 {
        spec.e0 = Spec::Expr("de0".into());
    }
    FitDataSet {
        dataset: DataSet::new(data_k, data_chi, vec![path], trans),
        specs: vec![spec],
        epsilon_k: None,
    }
}

#[test]
fn k_space_residual_stops_at_the_data_kmax() {
    let (data_k, data_chi, _) = short_data(10.0);
    let path = FeffPath::from_path(PATH).unwrap();
    let mut ds = DataSet::new(data_k, data_chi, vec![path], k_transform(2.0, 17.0));
    ds.prepare_fit(None).unwrap();

    // The model grid ends at the data: int(1.01 + 10/0.05) = 201 points; the
    // fit window starts at int(0.01 + 2/0.05) = 40.
    assert_eq!(ds.model_k().len(), 201);
    let r = ds.residual(true).unwrap();
    assert_eq!(r.len(), 201 - 40, "one k-weight, data-limited window");
    assert!(r.iter().all(|v| v.is_finite()));
}

/// χ(q) has nfft/2 = 1024 points, to q = 51.15, however far kmax + 2 lies.
#[test]
fn chi_of_q_ends_with_its_transform_at_any_kmax() {
    let (data_k, data_chi, _) = short_data(10.0);
    for (kmax, points) in [(17.0, 381), (49.0, 1021), (50.0, 1024), (1e12, 1024)] {
        let path = FeffPath::from_path(PATH).unwrap();
        let trans = k_transform(2.0, kmax);
        let mut ds = DataSet::new(data_k.clone(), data_chi.clone(), vec![path], trans);
        ds.prepare_fit(None).unwrap();
        let out = ds.save_outputs(6.0, false).unwrap().data;
        assert_eq!(out.q.len(), points, "kmax {kmax:e}");
        assert_eq!(out.chiq_re.len(), points, "kmax {kmax:e}");
    }
}

/// A background refined from now on is laid out, and its points counted, in a
/// data set prepared before without one.
#[test]
fn a_background_is_refined_whenever_it_is_asked_for() {
    let (data_k, data_chi, _) = short_data(10.0);
    let residual = |prepare_first: bool| {
        let path = FeffPath::from_path(PATH).unwrap();
        let trans = transform(2.0, 9.0, FitSpace::R);
        let mut ds = DataSet::new(data_k.clone(), data_chi.clone(), vec![path], trans);
        if prepare_first {
            ds.prepare_fit(None).unwrap();
        }
        ds.enable_refine_bkg();
        (ds.residual(false).unwrap(), ds.bkg_nspline(), ds.n_idp())
    };
    assert_eq!(residual(true), residual(false));
}

/// Data running past the transform's 2048 points are cut there.
#[test]
fn the_model_grid_ends_with_the_transform() {
    for last in [102.4, 110.0, 1e300] {
        let path = FeffPath::from_path(PATH).unwrap();
        let trans = k_transform(2.0, 17.0);
        let mut ds = DataSet::new(vec![0.0, last], vec![0.0, 1.0], vec![path], trans);
        ds.prepare_fit(None).unwrap();
        assert_eq!(ds.model_k().len(), 2048, "{last:e}");
    }
}

#[test]
fn k_space_fit_runs_with_data_below_kmax() {
    let (data_k, data_chi, degen) = short_data(10.0);
    let mut fds = vec![fit_dataset(
        data_k,
        data_chi,
        degen,
        k_transform(2.0, 17.0),
        false,
    )];
    let mut p = Parameters::new();
    p.add_var("amp", 1.0);
    p.add_var("sig2", 0.003);

    let res = feffit(&mut p, &mut fds).expect("feffit");
    let amp = res.best.iter().find(|b| b.name == "amp").unwrap().value;
    assert!((amp - 0.9).abs() < 0.02, "amp {amp} vs 0.9");
}

/// Data to k = 3 with the fit starting at k = 4: no data point lies in the
/// fit range, in any fit space. Before the check this was an optimizer panic
/// (k) or a result with a NaN χ² (R, q).
#[test]
fn fit_range_without_data_is_an_error_in_every_space() {
    for space in [FitSpace::K, FitSpace::R, FitSpace::Q] {
        let (data_k, data_chi, degen) = short_data(3.0);
        let mut fds = vec![fit_dataset(
            data_k,
            data_chi,
            degen,
            transform(4.0, 17.0, space),
            false,
        )];
        let mut p = Parameters::new();
        p.add_var("amp", 1.0);
        p.add_var("sig2", 0.003);

        let Err(err) = feffit(&mut p, &mut fds) else {
            panic!("{space:?}: fit ran");
        };
        let msg = err.to_string();
        assert!(msg.contains("no data"), "{space:?}: {msg}");
    }
}

/// Data that are 0 have no noise to weight a fit by, nor, with one given, a
/// size for the R factor.
#[test]
fn data_of_zeros_are_named_as_what_a_fit_cannot_use() {
    for epsilon_k in [None, Some(0.01)] {
        for space in [FitSpace::K, FitSpace::R, FitSpace::Q, FitSpace::W] {
            let (data_k, _, degen) = short_data(10.0);
            let zeros = vec![0.0; data_k.len()];
            let trans = transform(3.0, 10.0, space);
            let mut fds = vec![fit_dataset(data_k, zeros, degen, trans, false)];
            fds[0].epsilon_k = epsilon_k;
            let mut p = Parameters::new();
            p.add_var("amp", 1.0);
            p.add_var("sig2", 0.003);

            let said = feffit(&mut p, &mut fds).map(|done| done.rfactor);
            let said = said.map_err(|e| e.to_string());
            assert!(
                matches!(&said, Err(e) if e.contains("χ(k)")),
                "{space:?} {epsilon_k:?}: {said:?}"
            );
        }
    }
}

#[test]
fn an_r_range_without_a_point_is_an_error() {
    for space in [FitSpace::R, FitSpace::Q, FitSpace::W] {
        for (rmin, rmax) in [(4.0, 1.0), (40.0, 41.0), (2.0, 2.0)] {
            let (data_k, data_chi, degen) = short_data(10.0);
            let trans = over_r(3.0, 10.0, rmin, rmax, space);
            let mut fds = vec![fit_dataset(data_k, data_chi, degen, trans, false)];
            let mut p = Parameters::new();
            p.add_var("amp", 1.0);
            p.add_var("sig2", 0.003);

            let Err(err) = feffit(&mut p, &mut fds) else {
                panic!("{space:?} {rmin}-{rmax}: fit ran");
            };
            let msg = err.to_string();
            assert!(msg.contains("R-range"), "{space:?} {rmin}-{rmax}: {msg}");
        }
    }
}

/// Kaiser windows in k and R with the tapers `dk` and `dr`.
fn kaiser(dk: f64, dr: f64, rbkg: f64, space: FitSpace) -> Transform {
    kaiser_at(vec![2], dk, dr, rbkg, space)
}

fn kaiser_at(kweight: Vec<i32>, dk: f64, dr: f64, rbkg: f64, space: FitSpace) -> Transform {
    let kaiser = Window::Kaiser;
    let (k, r) = ((3.0, 10.0), (1.36, 4.58));
    Transform::new(
        k.0, k.1, kweight, dk, None, kaiser, 2048, 0.05, r.0, r.1, dr, None, kaiser, rbkg, space,
    )
    .expect("a transform")
}

/// The fits of the first shell through each of `trans`, together: what they are
/// refused for.
fn refused(trans: Vec<Transform>, epsilon_k: Option<f64>) -> Option<String> {
    let mut sets: Vec<FitDataSet> = trans
        .into_iter()
        .map(|trans| {
            let (data_k, data_chi, degen) = short_data(10.0);
            let mut set = fit_dataset(data_k, data_chi, degen, trans, false);
            set.epsilon_k = epsilon_k;
            set
        })
        .collect();
    let mut p = Parameters::new();
    p.add_var("amp", 1.0);
    p.add_var("sig2", 0.003);
    feffit(&mut p, &mut sets).err().map(|e| e.to_string())
}

/// A Kaiser window without a taper is 0 at every point, those of its range too.
#[test]
fn a_window_that_lets_nothing_through_is_named_as_the_reason() {
    let every = [FitSpace::K, FitSpace::R, FitSpace::Q, FitSpace::W];
    for epsilon_k in [None, Some(0.01)] {
        for space in every {
            let what = format!("{space:?} {epsilon_k:?}");
            let blank = |taper: &str, dk, dr| {
                let said = refused(vec![kaiser(dk, dr, 0.0, space)], epsilon_k);
                let said = said.unwrap_or_else(|| panic!("{what}: fit ran"));
                let reason = format!("{taper} must be a wider taper");
                assert!(said.contains(&reason), "{what}: {said}");
            };
            // the noise of the data is read through the k window
            if space != FitSpace::K || epsilon_k.is_none() {
                blank("dk", 0.0, 0.2);
            }
            if space == FitSpace::Q {
                blank("dr", 1.0, 0.0);
            }
            for (dk, dr) in [(1e-6, 0.2), (1.0, 1e-6), (1.0, 0.2)] {
                let said = refused(vec![kaiser(dk, dr, 0.0, space)], epsilon_k);
                assert_eq!(said, None, "{what} dk {dk} dr {dr}");
            }
        }
    }
}

/// At k-weight 0 a wavelet reads no k window; the other transforms, and the
/// noise estimate, read theirs at every k-weight.
#[test]
fn a_blank_window_is_refused_at_the_k_weights_that_read_it() {
    use FitSpace::{K, Q, R, W};
    for epsilon_k in [None, Some(0.01)] {
        for space in [K, R, Q, W] {
            let told = |kweight: &[i32], dk, dr, taper: &str, reads: bool| {
                let trans = kaiser_at(kweight.to_vec(), dk, dr, 0.0, space);
                let said = refused(vec![trans], epsilon_k);
                let reason = format!("{taper} must be a wider taper");
                let named = said.as_ref().is_some_and(|e| e.contains(&reason));
                let what = format!("{space:?} {kweight:?} {epsilon_k:?}: {said:?}");
                assert_eq!((named, said.is_some()), (reads, reads), "{what}");
            };
            for kweight in [&[0][..], &[2], &[0, 2], &[2, 0]] {
                let fit_reads = match space {
                    K => false,
                    R | Q => true,
                    W => kweight.contains(&2),
                };
                told(kweight, 0.0, 0.2, "dk", fit_reads || epsilon_k.is_none());
            }
            told(&[0], 1.0, 0.0, "dr", space == Q);
        }
    }
}

/// The R window starts at `rbkg` where that is above `rmin`.
#[test]
fn a_background_past_the_r_range_is_named_as_the_reason() {
    let said = refused(vec![kaiser(1.0, 0.0, 5.0, FitSpace::Q)], None);
    let said = said.expect("a refusal");
    assert!(said.contains("rmax must be above where"), "{said}");
}

/// A blank k window is refused beside data that another lets through, too, where
/// their fit would pass for one of both. A fit in k space reads none.
#[test]
fn a_blank_window_is_named_with_its_data_set_beside_one_that_is_not() {
    for epsilon_k in [None, Some(0.01)] {
        for space in [FitSpace::K, FitSpace::R, FitSpace::Q, FitSpace::W] {
            for blank in [0, 1] {
                let taper = |i| if i == blank { 0.0 } else { 1.0 };
                let sets = [0, 1].map(|i| kaiser(taper(i), 0.2, 0.0, space));
                let said = refused(sets.into(), epsilon_k);
                let what = format!("{space:?} {epsilon_k:?} {blank}: {said:?}");
                if space == FitSpace::K && epsilon_k.is_some() {
                    assert_eq!(said, None, "{what}");
                    continue;
                }
                let said = said.unwrap_or_else(|| panic!("{what}"));
                let of = format!("dataset {blank}: ");
                assert!(said.contains(&of), "{what}");
                assert!(said.contains("dk must be a wider taper"), "{what}");
            }
        }
    }
}

/// Two data points in the fit range (k = 4.00, 4.05) for three variables:
/// MINPACK refuses the problem, which must surface as an error, not as a
/// result pinned at the start values.
#[test]
fn fewer_points_than_variables_is_an_error() {
    let (data_k, data_chi, degen) = short_data(4.06);
    let mut fds = vec![fit_dataset(
        data_k,
        data_chi,
        degen,
        k_transform(4.0, 17.0),
        true,
    )];
    let mut p = Parameters::new();
    p.add_var("amp", 1.0);
    p.add_var("sig2", 0.003);
    p.add_var("de0", 0.0);

    let Err(err) = feffit(&mut p, &mut fds) else {
        panic!("fit ran");
    };
    let msg = err.to_string();
    assert!(
        msg.contains("2 residual points") && msg.contains("3 variables"),
        "{msg}"
    );
}
