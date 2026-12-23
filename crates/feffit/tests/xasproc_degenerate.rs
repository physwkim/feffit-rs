//! Short, disordered or out-of-range spectra reduce where larch reduces them and
//! are refused with a `ReduceError` where larch raises, never panicking.

use feffit::xafsft::{Window, ftwindow, xftf, xftf_prep};
use feffit::xasdata::process::align::{AlignWith, apply_alignment, calibrate_group};
use feffit::xasdata::process::e0::{E0Method, check_e0, set_e0};
use feffit::xasdata::process::merge::{MergeSpace, MergeWeight, merge_groups};
use feffit::xasdata::{
    ColumnFile, EnergyColumn, FtParams, MonitorPolicy, MuSpec, RangeSide, ReduceParams, Reference,
    Session, SmoothForm, Stages, XasGroup, XftrParams, auto_deglitch, build_mu, deglitch_point,
    deglitch_range, find_glitches, normalize, read_chi_dat, reduce_group, smooth_mu, trim,
    xftf_group, xftr_group,
};
use feffit::xasproc::mathutils::{interp_cubic, interp_linear, polyfit, smooth};
use feffit::xasproc::rebin::{RebinMethod, sort_xafs};
use feffit::xasproc::xanes::{centroid, peak, valley, x_at_y};
use feffit::xasproc::{
    Autobk, AutobkParams, ConvParams, DeconvParams, MbackNormParams, MbackParams, PreEdgeParams,
    RebinParams, ReduceError, Region, autobk, autobk_delta_chi, diffkk, energy_rows, find_e0,
    find_energy_step, mback, mback_norm, pca_fit, pca_train, pre_edge, rebin_xafs, xas_convolve,
    xas_deconvolve,
};
use feffit::{DataSet, Transform};
use rayon::prelude::*;

/// A step edge at the midpoint over `n` points `step` eV apart from 8900 eV.
fn edge(n: usize, step: f64) -> (Vec<f64>, Vec<f64>) {
    let e = (0..n).map(|i| 8900.0 + i as f64 * step).collect();
    let mu = (0..n)
        .map(|i| {
            if i < n / 2 {
                0.1
            } else {
                1.0 + 0.01 * i as f64
            }
        })
        .collect();
    (e, mu)
}

fn too_few(region: Region, need: usize, got: usize) -> ReduceError {
    ReduceError::TooFewPoints { region, need, got }
}

#[test]
fn every_short_or_disordered_spectrum_reduces_or_is_refused() {
    let mut cases = Vec::new();
    for n in [0, 1, 2, 3, 4, 5, 7, 8, 9, 12, 16, 21, 40] {
        for step in [0.0005, 1.0, 10.0] {
            let (e, edge_mu) = edge(n, step);
            let mut nan_mu = edge_mu.clone();
            nan_mu.iter_mut().step_by(3).for_each(|v| *v = f64::NAN);
            let flat = vec![1.0; n];
            let dup_e: Vec<f64> = (0..n).map(|i| 8900.0 + (i / 2) as f64 * step).collect();
            let desc_e: Vec<f64> = e.iter().rev().copied().collect();
            cases.push((e.clone(), edge_mu.clone()));
            cases.push((e.clone(), nan_mu));
            cases.push((e, flat));
            cases.push((dup_e, edge_mu.clone()));
            cases.push((desc_e, edge_mu));
        }
    }
    cases.par_iter().for_each(|(e, mu)| {
        let mut g = XasGroup::from_mu("g", e.clone(), mu.clone());
        // Stages from an earlier reduction, which a failed one must not keep.
        g.norm = Some(vec![0.0]);
        g.k = Some(vec![0.0]);
        g.r = Some(vec![0.0]);
        let outcome = reduce_group(
            &mut g,
            &PreEdgeParams::default(),
            &AutobkParams::default(),
            &FtParams::default(),
            &XftrParams::default(),
            1.0,
        );
        if outcome.is_err() {
            // What a group without μ(E) holds is its data, which it keeps.
            assert!(
                mu.is_empty()
                    || g.norm.is_none_or(|n| n.len() == e.len()) && g.k.is_none() && g.r.is_none()
            );
            let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert_eq!((bits(&g.energy), bits(&g.mu)), (bits(e), bits(mu)));
        }
        let f2: Vec<f64> = mu.iter().map(|&m| 0.5 + 3.0 * m).collect();
        let f1: Vec<f64> = e.iter().map(|&x| -1.0e3 / x).collect();
        let _ = mback_norm(e, mu, &f2, &MbackNormParams::defaults());
        let _ = diffkk(e, mu, &f1, &f2, &Default::default());
        let _ = find_e0(e, mu);

        let k: Vec<f64> = (0..e.len()).map(|i| i as f64 * 0.05).collect();
        let mut chi_only = XasGroup::from_chi("c", k, mu.clone());
        let _ = xftf_group(&mut chi_only, &FtParams::default());
        let _ = xftr_group(&mut chi_only, &XftrParams::default());
    });
}

#[test]
fn find_e0_needs_fourteen_points() {
    let (e, mu) = edge(13, 1.0);
    assert_eq!(find_e0(&e, &mu), Err(too_few(Region::Spectrum, 14, 13)));
    let (e, mu) = edge(14, 1.0);
    assert_eq!(find_e0(&e, &mu), Ok(8905.0));
}

#[test]
fn find_e0_refuses_energies_with_no_step_in_order() {
    let (e, mu) = edge(20, 1.0);
    let desc: Vec<f64> = e.iter().rev().copied().collect();
    assert_eq!(find_e0(&desc, &mu), Err(ReduceError::NotIncreasing));
}

#[test]
fn pre_edge_needs_a_point_in_the_normalization_range() {
    let (e, mu) = edge(3, 1.0);
    let p = PreEdgeParams {
        e0: Some(e[1]),
        ..PreEdgeParams::default()
    };
    assert_eq!(
        pre_edge(&e, &mu, &p).err(),
        Some(too_few(Region::PostEdge, 1, 0))
    );
}

#[test]
fn points_nudged_out_of_order_reduce_as_in_larch() {
    // Three steps closer than 0.5 meV push their points up by 0.5 meV each;
    // the next point, 0.6 meV on, is left below them.
    let mut e: Vec<f64> = [0.0, 0.0001, 0.0002, 0.0003, 0.0009]
        .iter()
        .map(|d| 8900.0 + d)
        .collect();
    e.extend((1..20).map(|i| 8900.0 + i as f64));
    let mu: Vec<f64> = (0..e.len()).map(|i| i as f64).collect();
    let p = pre_edge(&e, &mu, &PreEdgeParams::default()).expect("pre_edge");
    assert_eq!((p.e0, p.edge_step), (8901.0, 11.0));
    let a = autobk(&e, &mu, &AutobkParams::default()).expect("autobk");
    assert_eq!(a.k.len(), 43);
}

#[test]
fn autobk_needs_increasing_energies_above_e0() {
    // Steps at the 0.5 meV duplicate tolerance, which nudging leaves out of order.
    let (e, _) = edge(200, 0.0005);
    let p = AutobkParams {
        edge_step: Some(1.0),
        ..Default::default()
    };
    assert_eq!(
        autobk(&e, &[1.0; 200], &p).err(),
        Some(ReduceError::NotIncreasing)
    );
}

/// 600 energies 0.5 eV apart from 17000.5 eV with `twice` measured twice, the
/// index of its second point, 0.01 higher, and a μ(E) with its edge at 17100.5 eV.
fn measured_twice(twice: f64) -> (Vec<f64>, usize, Vec<f64>) {
    let mut e: Vec<f64> = (0..600).map(|i| 17000.5 + 0.5 * i as f64).collect();
    let again = e.iter().position(|&x| x == twice).unwrap() + 1;
    e.insert(again, twice);
    let mut mu: Vec<f64> = e.iter().map(|&x| rise(x, 0.2, -1e-4, 1.0, 1.0)).collect();
    mu[again] += 0.01;
    (e, again, mu)
}

fn rise(e: f64, base: f64, slope: f64, height: f64, width: f64) -> f64 {
    let d = e - 17100.5;
    base + slope * d + height * f64::from(d > 0.0) * d / (d.abs() + width)
}

fn near(got: &[f64], larch: &[f64]) {
    assert_eq!(got.len(), larch.len());
    for (g, w) in got.iter().zip(larch) {
        assert!((g - w).abs() < 1e-10, "{got:?} vs {larch:?}");
    }
}

/// Rounding leaves a repeat of 17150.5 eV less than 0.5 meV above it once nudged,
/// and larch's inner fit nudges it again: what goes with that fit does not. The
/// numbers are larch 2026.3.1's.
#[test]
fn a_repeated_energy_is_nudged_once_outside_the_fit() {
    let reduced = |e: &[f64], mu: &[f64], e0| {
        let p = PreEdgeParams {
            e0: Some(e0),
            ..PreEdgeParams::default()
        };
        let p = pre_edge(e, mu, &p).unwrap();
        assert_eq!(p.energy, energy_rows(e, mu).1);
        p
    };
    let (e, i, mu) = measured_twice(17150.5);
    let p = reduced(&e, &mu, 17100.5);
    let slopes = [
        0.00040268034429469246,
        0.020914681654623988,
        0.00039095179057779816,
        -0.009886201925207679,
    ];
    near(&p.dmude[i - 2..i + 2], &slopes);
    let curvatures = [
        0.020503906625940514,
        -2.343367376010896e-05,
        -0.06160176715966333,
        -1.1175638978829542e-05,
        0.01025878352098148,
    ];
    near(&p.d2mude[i - 2..i + 3], &curvatures);
    // An E0 nearest the repeat nudged once, and its first point where twice.
    let (e, i, mu) = measured_twice(17100.5);
    let flat = reduced(&e, &mu, 17100.5004).flat;
    near(&flat[i..i + 2], &[0.010269591014925528, 0.3422499913359376]);
}

#[test]
fn diffkk_transforms_on_the_energies_given() {
    let (e, i, mu) = measured_twice(17101.0);
    let f2: Vec<f64> = e.iter().map(|&x| rise(x, 4.0, -1e-3, 6.0, 1e-3)).collect();
    let f1: Vec<f64> = e.iter().map(|&x| rise(x, -5.0, -1e-3, 0.0, 1.0)).collect();
    let p = MbackParams {
        e0: Some(17100.5),
        ..Default::default()
    };
    let kk = diffkk(&e, &mu, &f1, &f2, &p).unwrap();
    // larch 2026.3.1's.
    let fpp = [
        3.9861926000745633,
        6.023562973192645,
        6.08470383729406,
        7.0419121412971855,
    ];
    let fp = [
        -2.795270397576796,
        -3.1743077239430413,
        -3.1743077239430413,
        -3.9319899602680786,
    ];
    near(&kk.fpp[i - 2..i + 2], &fpp);
    near(&kk.fp[i - 2..i + 2], &fp);
}

/// Three points at one energy have a slope by their nudged energies, whether
/// the group is normalized here or was before.
#[test]
fn a_normalized_group_has_a_slope_at_an_energy_measured_three_times() {
    let (mut e, i, mut mu) = measured_twice(17150.5);
    e.insert(i, e[i]);
    mu.insert(i, mu[i]);
    for normalized in [false, true] {
        let mut g = XasGroup::from_mu("u", e.clone(), mu.clone());
        g.normalized = normalized;
        normalize(&mut g, &PreEdgeParams::default()).unwrap();
        let slopes = g.dmude.unwrap();
        assert_eq!(slopes.len(), e.len());
        assert!(slopes.iter().all(|v| v.is_finite()), "{normalized}");
    }
}

/// What `check_e0` lets through is what `normalize` takes, also where the second
/// energy is a repeat that the fit nudges again.
#[test]
fn an_e0_let_through_is_the_one_normalized_at() {
    let (e, _, mu) = measured_twice(17000.5);
    let g = XasGroup::from_mu("u", e, mu);
    for (e0, taken) in [(17000.5007, false), (17000.5012, true)] {
        let mut done = g.clone();
        let p = PreEdgeParams {
            e0: Some(e0),
            ..PreEdgeParams::default()
        };
        normalize(&mut done, &p).unwrap();
        assert_eq!(done.e0 == Some(e0), taken, "{e0}");
        assert_eq!(check_e0(&g, e0).is_ok(), taken, "{e0}");
    }
}

/// Boundaries on the size of a step, up or down: 1e-12, and 1e-9 of the largest
/// μ the two lines are fitted to.
#[test]
fn an_edge_step_lost_in_rounding_is_refused() {
    let energy: Vec<f64> = (0..400).map(|i| 8800.0 + 2.0 * i as f64).collect();
    let p = PreEdgeParams {
        e0: Some(9000.0),
        ..Default::default()
    };
    let of = |mu: &dyn Fn(f64) -> f64| {
        let mu: Vec<f64> = energy.iter().map(|&e| mu(e)).collect();
        match pre_edge(&energy, &mu, &p) {
            Ok(pe) => Some(pe.edge_step),
            Err(ReduceError::NoEdge { e0: 9000.0, .. }) => None,
            Err(e) => panic!("{e}"),
        }
    };
    let step = |base: f64, h: f64| of(&|e| if e < 9000.0 { base } else { base + h });
    for (base, least) in [(0.0, 1e-12), (1.0, 1e-9), (-1e6, 1e-3)] {
        for h in [least, -least] {
            assert_eq!(step(base, 0.98 * h), None, "{base} {h}");
            let found = step(base, 1.02 * h).unwrap();
            assert!((found / least - 1.02).abs() < 1e-3, "{base} {h}: {found}");
        }
    }
    assert_eq!(of(&|_| 0.0), None);
    assert_eq!(of(&|_| 0.5), None);
    assert_eq!(of(&|e| 0.5 + 1e-4 * (e - 9000.0)), None);
    // No line is fitted to a point between the ranges.
    let glitch = |e| {
        if e == 9010.0 {
            1e12
        } else {
            f64::from(e >= 9000.0)
        }
    };
    assert!((of(&glitch).unwrap() - 1.0).abs() < 1e-9);
}

/// Neither MBACK fits a point between the ranges, so one there takes nothing
/// from the step, however high it is; a step lost in the rounding of the points
/// fitted is refused.
#[test]
fn mback_judges_a_step_by_the_points_it_fits() {
    let e0 = 8979.0;
    let energy: Vec<f64> = (0..700).map(|i| 8800.0 + i as f64).collect();
    let curve = |base: f64, slope: f64, h: f64, glitch: f64| -> Vec<f64> {
        let at = |&e: &f64| {
            if e == e0 + 10.0 {
                glitch
            } else {
                base + slope * (e - e0) + h * f64::from(e >= e0)
            }
        };
        energy.iter().map(at).collect()
    };
    let f2 = curve(0.5, -2e-4, 3.4, 3.9);
    let full = |mu: &[f64], leexiang| {
        let p = MbackParams {
            e0: Some(e0),
            leexiang,
            ..Default::default()
        };
        mback(&energy, mu, &f2, None, &p).map(|m| m.edge_step)
    };
    let steps = |mu: &[f64]| {
        let p = MbackNormParams {
            e0: Some(e0),
            ..MbackNormParams::defaults()
        };
        let norm = mback_norm(&energy, mu, &f2, &p).map(|m| m.edge_step);
        [norm, full(mu, false), full(mu, true)]
    };
    let clean = steps(&curve(0.2, -1e-4, 1.0, 1.2));
    for step in &clean {
        assert!((step.as_ref().unwrap() - 1.0).abs() < 0.1, "{clean:?}");
    }
    for glitch in [2e8, 1e9, -1e12] {
        assert_eq!(steps(&curve(0.2, -1e-4, 1.0, glitch)), clean, "{glitch}");
    }
    for step in steps(&curve(1e10, 0.0, 1.0, 1e10)) {
        let told = matches!(step, Err(ReduceError::NoEdge { .. }));
        assert!(told, "{step:?}");
    }
}

#[test]
fn a_flat_spectrum_is_normalized_by_the_step_given_alone() {
    let (energy, mu) = (edge(400, 2.0).0, vec![1.0; 400]);
    let refused =
        |e: ReduceError| matches!(e, ReduceError::NoEdge { step, .. } if step.abs() < 1e-9);
    let normalized = |step| {
        let p = PreEdgeParams {
            step,
            ..Default::default()
        };
        pre_edge(&energy, &mu, &p)
    };
    assert!(refused(normalized(None).unwrap_err()));
    for step in [0.5, -0.5, 1e-12] {
        let pe = normalized(Some(step)).unwrap();
        assert_eq!(pe.edge_step, step.abs());
        assert!(pe.norm.iter().all(|v| v.abs() < 1e-14 / step.abs()));
    }
    for step in [0.0, 0.9e-12] {
        let told = normalized(Some(step)).unwrap_err().to_string();
        assert!(told.starts_with("step must be"), "{told}");
    }
    let background = |ek0, edge_step| {
        let p = AutobkParams {
            ek0,
            edge_step,
            ..Default::default()
        };
        autobk(&energy, &mu, &p)
    };
    let e0 = Some(9000.0);
    assert!(refused(background(None, None).unwrap_err()));
    assert!(refused(background(e0, None).unwrap_err()));
    for ek0 in [None, e0] {
        let bk = background(ek0, Some(0.5)).unwrap();
        assert_eq!(bk.edge_step, 0.5);
        assert!(bk.chi.iter().all(|v| v.abs() < 1e-12), "{ek0:?}");
    }
}

/// A point without a number from E0 up (no counts in It make μ infinite)
/// would reach every k through the background's spline, as it does in larch.
/// The background says where it is; the normalization, which leaves the point
/// out, stands.
#[test]
fn a_dead_point_above_the_edge_costs_the_background_alone() {
    let cf = ColumnFile::from_text(include_str!("data/cu.xmu")).unwrap();
    let columns = MuSpec::Raw {
        energy: EnergyColumn::guessed(0),
        mu: 1,
    };
    let (energy, mu) = build_mu(&cf, &columns, MonitorPolicy::AsRecorded).unwrap();
    let reduced = |energy: &[f64], mu: &[f64], e0: Option<f64>, kmax: Option<f64>| {
        let mut p = ReduceParams::default();
        p.pre.e0 = e0;
        p.autobk.kmax = kmax;
        let mut g = XasGroup::from_mu("cu", energy.to_vec(), mu.to_vec());
        let done = reduce_group(&mut g, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0);
        (g, done.map_err(|e| e.to_string()))
    };
    let finite = |v: &Option<Vec<f64>>| v.iter().flatten().filter(|v| v.is_finite()).count();
    let n = energy.len();
    let e0 = reduced(&energy, &mu, None, None).0.e0;
    let edge = energy.iter().rposition(|&e| Some(e) <= e0).unwrap();
    for dead in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for i in [edge, edge + 1, (edge + n) / 2, n - 1] {
            let mut bad = mu.clone();
            bad[i] = dead;
            let (mut g, done) = reduced(&energy, &bad, e0, None);
            let told = done.unwrap_err();
            let want = format!("mu at energy {} must be a finite number", energy[i]);
            assert!(told.starts_with(&want), "{dead} at {i}: {told}");
            assert_eq!(finite(&g.norm), n - 1, "{dead} at {i}");
            assert_eq!((finite(&g.bkg), finite(&g.chi)), (0, 0), "{dead} at {i}");
            let fallback = ReduceParams::default();
            assert_eq!(g.settings(&fallback).pre.e0, e0, "{dead} at {i}");
            let e0 = e0.unwrap() + 1.0;
            set_e0(&mut g, E0Method::Tabulated(e0), &fallback).unwrap();
            assert_eq!((g.e0, finite(&g.norm)), (Some(e0), n - 1));

            let mut bad = energy.clone();
            bad[i] = dead;
            let told = reduced(&bad, &mu, Some(e0 - 1.0), None).1.unwrap_err();
            assert!(told.starts_with(&format!("energy[{i}] must be")), "{told}");
        }
        for i in [0, edge / 2] {
            let mut bad = mu.clone();
            bad[i] = dead;
            let (g, done) = reduced(&energy, &bad, e0, None);
            assert_eq!(done, Ok(()), "{dead} at {i}");
            assert_eq!(finite(&g.chi), g.k.unwrap().len(), "{dead} at {i}");
        }
        // Past the range fitted it is no part of the background.
        let mut bad = mu.clone();
        bad[n - 1] = dead;
        let (whole, bad) = (
            reduced(&energy, &mu, e0, Some(10.0)).0,
            reduced(&energy, &bad, e0, Some(10.0)),
        );
        assert_eq!((bad.1, finite(&bad.0.chi)), (Ok(()), finite(&whole.chi)));
    }
}

#[test]
fn a_point_without_a_number_in_the_standard_is_refused_by_its_k() {
    let (energy, mu) = edge(400, 1.0);
    let path = std::env::temp_dir().join(format!("feffit_standard_{}.dat", std::process::id()));
    let reduced = |k: [&str; 3], chi: [&str; 3]| {
        let rows: String = (0..3).map(|i| format!("{} {}\n", k[i], chi[i])).collect();
        std::fs::write(&path, format!("# k chi\n{rows}")).unwrap();
        let (k, chi) = read_chi_dat(&path).unwrap();
        let mut p = ReduceParams::default();
        (p.autobk.k_std, p.autobk.chi_std) = (Some(k), Some(chi));
        let mut g = XasGroup::from_mu("cu", energy.clone(), mu.clone());
        let done = reduce_group(&mut g, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0);
        (g, done.map_err(|e| e.to_string()))
    };
    let (k, chi) = (["0", "2.5", "9"], ["0", "0.1", "0"]);
    assert_eq!(reduced(k, chi).1, Ok(()));
    for bad in ["nan", "inf", "-inf"] {
        for i in 0..3 {
            let mut chi = chi;
            chi[i] = bad;
            let (g, told) = reduced(k, chi);
            let want = format!("chi_std at k_std {} must be a finite number", k[i]);
            assert!(told.clone().unwrap_err().starts_with(&want), "{told:?}");
            assert!(g.norm.is_some() && g.bkg.is_none() && g.chi.is_none());
            let mut k = k;
            k[i] = bad;
            let told = reduced(k, ["0", "0.1", "0"]).1.unwrap_err();
            // Its place in the k read, which is sorted.
            let at = if bad == "-inf" { 0 } else { 2 };
            assert!(told.starts_with(&format!("k_std[{at}] must be")), "{told}");
        }
    }
    std::fs::remove_file(&path).unwrap();
}

/// A reduction finds its own E0 where the one set is not between the second
/// energy and the last but one, as larch does; the group tells both.
#[test]
fn an_e0_set_outside_the_data_is_told() {
    let (energy, mu) = edge(400, 1.0);
    let reduced = |e0: Option<f64>| {
        let mut p = ReduceParams::default();
        p.pre.e0 = e0;
        let mut g = XasGroup::from_mu("cu", energy.clone(), mu.clone());
        reduce_group(&mut g, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0).unwrap();
        g
    };
    let own = reduced(None);
    assert_eq!(own.e0_note(), None);
    let used = own.e0.unwrap();
    assert_eq!(reduced(Some(used + 3.5)).e0_note(), None);
    let last = energy.len() - 1;
    for outside in [energy[0], energy[last], 9.0] {
        let mut g = reduced(Some(outside));
        let want = format!(
            "E0 {outside:.2} eV is outside its energies: computed at {used:.2} eV, \
             the one found on its μ(E)"
        );
        assert_eq!(g.e0_note(), Some(want.clone()));
        // A merge finds an E0 of its own, so it cannot tell.
        for (space, weight, of_second) in [
            (MergeSpace::Mu, MergeWeight::Importance, false),
            (MergeSpace::Mu, MergeWeight::EdgeStep, true),
            (MergeSpace::Norm, MergeWeight::Importance, true),
            (MergeSpace::Chi, MergeWeight::Importance, true),
        ] {
            let notes =
                |scans: [&XasGroup; 2]| merge_groups(&scans, space, weight).unwrap().e0_notes;
            let case = format!("{space:?} by {weight:?}, {outside}");
            assert_eq!(notes([&g, &own]), [(0, want.clone())], "{case}");
            let second = of_second.then(|| (1, want.clone()));
            assert_eq!(notes([&own, &g]), Vec::from_iter(second), "{case}");
        }
        g.clear_derived();
        assert_eq!(g.e0_note(), None, "computed at none");
    }
}

/// An alignment moves a group's foil with it and leaves both E0s set where they
/// are: each is told of the spectrum it is of, and by a merge that normalizes
/// the foil at it.
#[test]
fn a_foils_e0_from_before_a_shift_is_told() {
    let file = ColumnFile::from_text(include_str!("data/cu.xmu")).unwrap();
    let spec = MuSpec::Raw {
        energy: EnergyColumn::guessed(0),
        mu: 1,
    };
    let (energy, mu) = build_mu(&file, &spec, MonitorPolicy::AsRecorded).unwrap();
    let found = find_e0(&energy, &mu).unwrap();
    let mut g = XasGroup::from_mu("cu", energy, mu.clone());
    let notes = |g: &XasGroup| [AlignWith::Mu, AlignWith::Reference].map(|with| with.e0_note(g));
    let foil = |e0| {
        Some(Reference {
            mu: mu.clone(),
            e0,
            athena: None,
        })
    };
    g.reference = foil(Some(found));
    assert_eq!(notes(&g), [None, None], "not shifted");
    apply_alignment(&mut g, 5.0, None, &ReduceParams::default()).unwrap();
    let want = format!(
        "E0 {found:.2} eV is from before its energy shift of 5.00 eV: \
         the edge is now found at {:.2} eV, calibrate by the foil from there",
        found + 5.0
    );
    assert_eq!(notes(&g), [None, Some(format!("the foil's {want}"))]);
    let mut scan = g.clone();
    normalize(&mut scan, &PreEdgeParams::default()).unwrap();
    let told = [(0, want.clone()), (1, want)];
    for (space, told) in [(MergeSpace::Norm, &told[..]), (MergeSpace::Mu, &[])] {
        let merged = merge_groups(&[&scan, &scan], space, MergeWeight::Importance).unwrap();
        assert_eq!(merged.foil_notes, told, "{space:?}");
    }
    set_e0(
        &mut scan,
        E0Method::Tabulated(found),
        &ReduceParams::default(),
    )
    .unwrap();
    let own = scan.e0_note().unwrap();
    let told = [(0, own.clone()), (1, own)];
    for (space, weight, told) in [
        (MergeSpace::Mu, MergeWeight::Importance, &told[..1]),
        (MergeSpace::Mu, MergeWeight::EdgeStep, &told),
        (MergeSpace::Norm, MergeWeight::Importance, &told),
    ] {
        let merged = merge_groups(&[&scan, &scan], space, weight).unwrap();
        assert_eq!(merged.e0_notes, told, "{space:?} by {weight:?}");
    }
    for e0 in [None, Some(found + 5.0)] {
        g.reference = foil(e0);
        assert_eq!(notes(&g), [None, None], "{e0:?}");
    }
    g.reference = None;
    assert_eq!(notes(&g), [None, None], "no foil");
}

/// A group is calibrated between energies its spectrum, or the foil it is
/// calibrated by, can have its E0 at, and is left as it was by any other.
#[test]
fn a_calibration_outside_the_data_is_refused() {
    let (energy, mu) = edge(400, 1.0);
    let mut foil = mu.clone();
    foil[..20].fill(f64::NAN);
    let foiled = |foil: Option<&Vec<f64>>| {
        let mut g = XasGroup::from_mu("cu", energy.clone(), mu.clone());
        g.reference = foil.map(|mu| Reference {
            mu: mu.clone(),
            e0: None,
            athena: None,
        });
        g
    };
    let calibrated = |g: &XasGroup, from: f64, to: f64, with| {
        let mut g = g.clone();
        let done = calibrate_group(&mut g, from, to, with, &ReduceParams::default());
        let foil_e0 = g.reference.as_ref().and_then(|r| r.e0);
        let e0 = g.e0_or_setting().or(foil_e0);
        match done {
            Ok(()) => assert_eq!(e0, Some(to), "{with:?} {from} to {to}"),
            Err(_) => assert_eq!((g.energy, g.energy_shift, e0), (energy.clone(), 0.0, None)),
        }
        done.map_err(|e| e.to_string())
    };
    let g = foiled(Some(&foil));
    let (by_mu, by_foil) = (AlignWith::Mu, AlignWith::Reference);
    let measured = XasGroup::from_mu("cu", energy.clone(), foil.clone());
    for (with, spectrum, first) in [(by_mu, &g, 8901.0), (by_foil, &measured, 8921.0)] {
        for from in [first, 9298.0] {
            assert_eq!(calibrated(&g, from, from + 1.5, with), Ok(()));
        }
        for from in [first - 1.0, 9299.0, 9.0] {
            let want = check_e0(spectrum, from).unwrap_err().to_string();
            assert!(want.contains("is outside its energies"), "{want}");
            assert_eq!(calibrated(&g, from, 9100.0, with), Err(want));
        }
        // A shift of 0.0004 eV is held as none.
        let want = check_e0(spectrum, first - 0.0004).unwrap_err().to_string();
        assert_eq!(calibrated(&g, first, first - 0.0004, with), Err(want));
    }
    assert_eq!(
        calibrated(&foiled(None), 9100.0, 9101.0, by_foil),
        Err("'cu' has no reference foil".into())
    );
}

/// AUTOBK carries a standard on at its end value, as larch does; the group
/// tells which k that is.
#[test]
fn a_standard_shorter_than_the_background_is_told() {
    let (energy, mu) = edge(400, 1.0);
    let reduced = |k: Option<[f64; 2]>| {
        let mut p = ReduceParams::default();
        p.autobk.k_std = k.map(|k| k.to_vec());
        p.autobk.chi_std = k.map(|_| vec![0.0, 0.0]);
        let mut g = XasGroup::from_mu("cu", energy.clone(), mu.clone());
        reduce_group(&mut g, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0).unwrap();
        g
    };
    let g = reduced(None);
    assert_eq!(g.standard_note(), None);
    let end = *g.k.as_ref().unwrap().last().unwrap();
    let step = AutobkParams::default().kstep;
    for whole in [[0.0, end], [0.9 * step, end - 0.9 * step], [-1.0, 40.0]] {
        assert_eq!(reduced(Some(whole)).standard_note(), None, "{whole:?}");
    }
    for short in [[0.0, end - 1.1 * step], [1.1 * step, end]] {
        assert!(reduced(Some(short)).standard_note().is_some(), "{short:?}");
    }
    let mut g = reduced(Some([0.0, 5.0]));
    let want = format!(
        "the χ(k) standard of the background covers k 0.00 to 5.00 Å⁻¹ of 0.00 to {end:.2}: \
         outside it, it counts as its end value"
    );
    assert_eq!(g.standard_note(), Some(want));
    g.clear_derived();
    assert_eq!(g.standard_note(), None, "no background");
}

/// A window that is 0 at every point leaves χ(R) or χ(q) 0, and the background
/// to its clamps. The group tells which and why, from a saved session as well.
#[test]
fn a_window_that_lets_nothing_through_is_told() {
    type Change = fn(&mut ReduceParams);
    const TAPER: &str = "a wider taper: with this one the window is 0 at every point, \
                         as a Kaiser window without a taper is";
    const RANGE: &str = "above where the window starts, with a point of the curve between them";
    let bkg = "the background was not fitted to χ(R) below rbkg: its";
    let [ft, back] = ["R", "q"].map(|x| format!("χ({x}) is 0 at every point: its"));
    let (energy, mu) = edge(400, 1.0);
    let cases: [(&str, Change, Vec<String>); 11] = [
        ("defaults", |_| {}, vec![]),
        (
            "background",
            |p| (p.autobk.win, p.autobk.dk) = (Window::Kaiser, 0.0),
            vec![format!("{bkg} dk must be {TAPER}")],
        ),
        (
            "background, tapered",
            |p| (p.autobk.win, p.autobk.dk) = (Window::Kaiser, 0.1),
            vec![],
        ),
        (
            "FT",
            |p| (p.ft.window, p.ft.dk) = (Window::Kaiser, 0.0),
            vec![format!("{ft} dk must be {TAPER}")],
        ),
        (
            "FT, tapered",
            |p| (p.ft.window, p.ft.dk) = (Window::Kaiser, 0.1),
            vec![],
        ),
        (
            "FT, above the data",
            |p| (p.ft.kmin, p.ft.kmax) = (9.0, 12.0),
            vec![format!("{ft} kmax must be {RANGE}")],
        ),
        (
            "back FT",
            |p| (p.xftr.window, p.xftr.dr) = (Window::Kaiser, 0.0),
            vec![format!("{back} dr must be {TAPER}")],
        ),
        (
            "back FT, tapered",
            |p| (p.xftr.window, p.xftr.dr) = (Window::Kaiser, 0.1),
            vec![],
        ),
        (
            "back FT, above the end of χ(R)",
            |p| (p.xftr.rmin, p.xftr.rmax) = (12.0, 14.0),
            vec![format!("{back} rmax must be {RANGE}")],
        ),
        (
            "all three",
            |p| {
                (p.autobk.win, p.autobk.dk) = (Window::Kaiser, 0.0);
                (p.ft.window, p.ft.dk) = (Window::Kaiser, 0.0);
                (p.xftr.window, p.xftr.dr) = (Window::Kaiser, 0.0);
            },
            vec![
                format!("{bkg} dk must be {TAPER}"),
                format!("{ft} dk must be {TAPER}"),
                format!("{back} dr must be {TAPER}"),
            ],
        ),
        (
            "all three, at weight 0",
            |p| {
                (p.autobk.win, p.autobk.dk) = (Window::Kaiser, 0.0);
                (p.ft.window, p.ft.dk) = (Window::Kaiser, 0.0);
                (p.xftr.window, p.xftr.dr) = (Window::Kaiser, 0.0);
                (p.autobk.kweight, p.ft.kweight, p.xftr.rweight) = (0, 0, 0);
            },
            vec![
                format!("{bkg} dk must be {TAPER}"),
                format!("{ft} dk must be {TAPER}"),
                format!("{back} dr must be {TAPER}"),
            ],
        ),
    ];
    let mut session = Session::default();
    for (label, change, _) in &cases {
        let mut p = ReduceParams::default();
        change(&mut p);
        let mut g = XasGroup::from_mu(*label, energy.clone(), mu.clone());
        reduce_group(&mut g, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0).unwrap();
        session.groups.push(g);
    }
    let read = Session::from_json(&session.to_json().unwrap()).unwrap();
    for ((label, _, want), (g, read)) in cases.iter().zip(session.groups.iter().zip(&read.groups)) {
        assert_eq!(&g.notes(), want, "{label}");
        assert_eq!(&read.notes(), want, "{label}, read back");
        let blank = |mag: &Option<Vec<f64>>| mag.iter().flatten().all(|m| *m == 0.0);
        let told = |of: &str| want.iter().any(|note| note.starts_with(of));
        assert_eq!(blank(&g.chir_mag), told(&ft), "{label}");
        assert_eq!(blank(&g.chiq_mag), told(&ft) || told(&back), "{label}");
    }
}

/// A χ(k) that is 0 has transforms that are 0 behind any window.
#[test]
fn a_transform_of_nothing_is_not_laid_on_its_window() {
    let k: Vec<f64> = (0..200).map(|i| 0.05 * i as f64).collect();
    let mut g = XasGroup::from_chi("flat", k, vec![0.0; 200]);
    (Stages::Transform.run(&mut g, &ReduceParams::default())).unwrap();
    assert!(g.chiq_mag.as_ref().unwrap().iter().all(|m| *m == 0.0));
    assert_eq!(g.notes(), [""; 0]);
}

/// The background AUTOBK had at its limit of evaluations is kept, and the group
/// says so until it is computed again.
#[test]
fn a_background_whose_search_gave_up_is_told() {
    let above = |i: i32| f64::from(if i < 9 { 10 * i - 100 } else { 4 * i - 46 });
    let mu = |e: f64| {
        let k = (0.2624683 * e.max(0.0)).sqrt();
        let wave = 3.0 * (4.4 * k + 0.5).sin() * (-0.1 * k).exp() / (1.0 + k);
        0.2 + 1.0 / (1.0 + (-e / 1.5).exp()) + wave - 0.0005 * e.max(0.0)
    };
    let energy = (0..27).map(|i| 8979.0 + above(i)).collect();
    let mu = (0..27).map(|i| mu(above(i))).collect();
    let mut g = XasGroup::from_mu("g", energy, mu);
    let mut reduce = |clamp_hi: f64| {
        let mut p = ReduceParams::default();
        (p.pre.e0, p.pre.step) = (Some(8979.0), Some(1.0));
        (p.autobk.clamp_hi, p.autobk.nfft) = (clamp_hi, 512);
        reduce_group(&mut g, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0).unwrap();
        assert!(g.bkg.is_some() && g.chi.is_some());
        let after = serde_json::to_value(&g).unwrap()["bkg_gave_up"].as_i64();
        (after, g.delta_chi.is_some())
    };
    assert_eq!(reduce(1.0), (None, true));
    let (after, band) = reduce(1000.0);
    assert!(after.is_some_and(|nfev| nfev >= 20_000), "{after:?}");
    assert!(!band, "an uncertainty of no minimum");
    assert_eq!(reduce(1.0), (None, true), "computed again");
}

/// An unknown of next to nothing beside the spectra moves the misfit by its
/// rounding only, whatever its scale. One that all the spectra make up exactly
/// leaves nothing else either, but has its scale.
#[test]
fn a_pca_fit_whose_search_gave_up_is_told() {
    let fit = |spectra: &[&[f64]], unknown: &[f64], ncomps: usize| {
        let spectra: Vec<Vec<f64>> = spectra.iter().map(|s| s.to_vec()).collect();
        pca_fit(unknown, &pca_train(&spectra).unwrap(), ncomps, true).unwrap()
    };
    let spectra: [&[f64]; 2] = [&[-0.6, -0.8, -1.4, -1.1, -0.8], &[0.1, 1.4, 1.0, 1.3, 0.5]];
    let shape = [1.0, -2.0, 4.0, -8.0, -9.0];
    for (size, gave_up) in [(1e-13, true), (1e-6, false), (1.0, false)] {
        let fit = fit(&spectra, &shape.map(|v| v * size), 1);
        let said = "the search for the scale of the unknown gave up after ";
        let told = fit.note().map(|note| note.starts_with(said));
        assert_eq!(told, gave_up.then_some(true), "{size}: {fit:?}");
    }
    let spectra: [&[f64]; 4] = [
        &[0.67, 0.2, 0.46, 0.39],
        &[0.61, -0.8, -0.71, -0.18],
        &[0.53, -0.03, -0.01, 0.14],
        &[-0.38, 0.04, -0.26, -0.35],
    ];
    let fit = fit(&spectra, &[0.11, -0.81, 0.96, -0.22], 3);
    assert!((fit.data_scale - 2.0).abs() < 1e-9, "{fit:?}");
    assert_eq!(fit.note(), None);
}

/// The search for the match of a bent line without a step ends at its limit of
/// evaluations; that of f2 itself does not.
#[test]
fn a_match_to_f2_whose_search_gave_up_is_told() {
    let energy: Vec<f64> = (-4..10).map(|j| 9000.0 + 10.0 * f64::from(j)).collect();
    let f2: Vec<f64> = (-4..10).map(|j| if j < 0 { 0.5 } else { 3.9 }).collect();
    let p = MbackParams {
        e0: Some(9000.0),
        order: 1,
        leexiang: true,
        pre2: -10.0,
        norm1: 10.0,
        ..MbackParams::default()
    };
    let bent = [
        1252.369, 1252.144, 1251.902, 1251.642, 1251.366, 1251.071, 1250.759, 1250.429, 1250.082,
        1249.718, 1249.336, 1248.936, 1248.519, 1248.084,
    ];
    let edge = f2.iter().map(|f| 1.0 + f).collect();
    for (mu, gave_up) in [(bent.to_vec(), true), (edge, false)] {
        let matched = mback(&energy, &mu, &f2, None, &p).unwrap();
        let after = "the search for the match to f2 gave up after 8000 evaluations";
        let told = |note: Option<String>| note.map(|n| n.starts_with(after));
        assert_eq!(told(matched.note()), gave_up.then_some(true));
        let through = diffkk(&energy, &mu, &f2, &f2, &p).unwrap();
        assert_eq!(through.note(), matched.note());
    }
}

#[test]
fn autobk_refuses_three_points_above_e0() {
    let (e, mu) = edge(31, 1.0);
    let p = AutobkParams {
        ek0: Some(e[28]),
        edge_step: Some(1.0),
        ..AutobkParams::default()
    };
    assert_eq!(
        autobk(&e, &mu, &p).err(),
        Some(too_few(Region::AboveE0, 4, 3))
    );
}

/// Five knots at least are spread evenly in k, each on the data point nearest
/// it; points too far apart there for a knot each give no spline.
#[test]
fn autobk_needs_a_point_for_each_knot() {
    for (e_end, kmax, got) in [(15.0, None, 4), (200.0, Some(2.0), 4)] {
        let e: Vec<f64> = (0..)
            .map(|i| 8900.0 + 2.0 * i as f64)
            .take_while(|&e| e <= 9000.0 + e_end)
            .collect();
        let mu: Vec<f64> = e
            .iter()
            .map(|&e| 1.0 / (1.0 + (-(e - 9000.0) / 1.5).exp()))
            .collect();
        let p = AutobkParams {
            ek0: Some(9001.5),
            edge_step: Some(1.0),
            kmax,
            ..AutobkParams::default()
        };
        assert_eq!(
            autobk(&e, &mu, &p).err(),
            Some(too_few(Region::Knots, 5, got)),
            "to {e_end} eV, kmax {kmax:?}"
        );
    }
}

#[test]
fn autobk_refuses_a_kmin_beyond_the_data() {
    let (e, mu) = edge(200, 1.0);
    let p = AutobkParams {
        kmin: 6.0,
        ..AutobkParams::default()
    };
    assert_eq!(
        autobk(&e, &mu, &p).err(),
        Some(too_few(Region::AboveE0, 4, 0))
    );
}

#[test]
fn autobk_needs_as_many_residuals_as_spline_knots() {
    let (e, mu) = edge(400, 1.0);
    let params = |rbkg: f64, nclamp: usize| AutobkParams {
        ek0: Some(e[199]),
        edge_step: Some(1.0),
        rbkg,
        nclamp,
        ..AutobkParams::default()
    };
    for (nclamp, got) in [(0, 2), (1, 4)] {
        assert_eq!(
            autobk(&e, &mu, &params(0.2, nclamp)).err(),
            Some(too_few(Region::BelowRbkg, 5, got))
        );
    }
    let fitted = autobk(&e, &mu, &params(0.2, 2)).expect("autobk");
    assert_ne!(fitted.bkg, fitted.init_bkg);
}

#[test]
fn autobk_drops_the_band_without_degrees_of_freedom() {
    // Five points above E0 evenly spaced in k, one for each knot.
    let (mut e, mu) = edge(9, 1.0);
    for (i, above) in [0.25, 1.0, 2.25, 4.0].into_iter().enumerate() {
        e[5 + i] = e[4] + above;
    }
    let p = AutobkParams {
        ek0: Some(e[4]),
        edge_step: Some(1.0),
        ..AutobkParams::default()
    };
    let out = autobk(&e, &mu, &p).expect("autobk");
    assert_eq!(out.k.len(), 21);
    assert!(out.iemax - out.iek0 < out.nspl);
    assert!(autobk_delta_chi(&out, 1.0).is_none());
}

/// A background whose parts were changed since its fit has no band.
#[test]
fn a_background_whose_parts_do_not_fit_has_no_band() {
    let (e, mu) = edge(300, 2.0);
    let out = autobk(&e, &mu, &AutobkParams::default()).expect("autobk");
    assert!(autobk_delta_chi(&out, 1.0).is_some());
    type Edit = (&'static str, fn(&mut Autobk));
    let edits: [Edit; 15] = [
        ("bkg", |o| o.bkg.truncate(3)),
        ("nspl", |o| o.nspl += 1),
        ("nspl", |o| o.nspl = 0),
        ("iek0", |o| o.iek0 += 1),
        ("iek0", |o| o.iek0 = usize::MAX),
        ("iemax", |o| o.iemax = 0),
        ("iemax", |o| o.iemax = usize::MAX),
        ("order", |o| o.order = 0),
        ("order", |o| o.order += 1),
        ("coefs", |o| o.coefs.truncate(3)),
        ("coefs_std", |o| o.coefs_std.clear()),
        ("kraw_fit", |o| o.kraw_fit.truncate(4)),
        ("mu_fit", |o| o.mu_fit.clear()),
        ("knots", |o| o.knots.clear()),
        ("covar", |o| o.covar.as_mut().unwrap()[1].clear()),
    ];
    for (part, edit) in edits {
        let mut changed = out.clone();
        edit(&mut changed);
        assert!(autobk_delta_chi(&changed, 1.0).is_none(), "{part}");
    }
}

/// The transform behind the background fit holds `nfft` points of χ(k): larch
/// raises on a longer grid.
#[test]
fn autobk_refuses_a_k_grid_longer_than_its_transform() {
    let (e, mu) = edge(200, 1.0);
    let points = |kstep: f64, nfft: usize| {
        let p = AutobkParams {
            kstep,
            nfft,
            ..AutobkParams::default()
        };
        autobk(&e, &mu, &p)
            .map(|a| a.k.len())
            .map_err(|e| e.to_string())
    };
    let refused = |most: usize| {
        Err(format!(
            "more than {most} points in the k range above E0 (kmin to kmax in steps of kstep): \
             the energies lie too far apart or the step is too small"
        ))
    };
    assert_eq!(points(0.002, 2048), refused(2048));
    let n = points(0.05, 2048).expect("autobk");
    assert_eq!(points(0.05, n), Ok(n));
    assert_eq!(points(0.05, n - 1), refused(n - 1));
}

/// From some Rbkg on, the background has the most knots there are and is
/// fitted over the whole transform, so a larger one changes nothing.
#[test]
fn autobk_takes_an_rbkg_beyond_its_transform_as_all_of_it() {
    let (e, mu) = edge(1000, 0.5);
    let chi = |rbkg: f64| {
        let p = AutobkParams {
            rbkg,
            kmin: 2.0,
            nfft: 512,
            ..AutobkParams::default()
        };
        autobk(&e, &mu, &p).expect("autobk").chi
    };
    let all = chi(1e3);
    for rbkg in [1e17, 1e300] {
        assert_eq!(chi(rbkg), all, "{rbkg:e}");
    }
}

/// Boundary on the degrees of freedom: a knot for every residual leaves none.
#[test]
fn a_background_with_a_knot_a_residual_keeps_a_finite_redchi() {
    let (e, mu) = edge(4000, 0.2);
    let with = |nknots| {
        let p = AutobkParams {
            rbkg: 0.5,
            nknots,
            nclamp: 0,
            ..AutobkParams::default()
        };
        autobk(&e, &mu, &p).expect("autobk")
    };
    let residuals = 2 * with(None).irbkg;
    for nknots in [residuals - 1, residuals] {
        let done = with(Some(nknots));
        assert_eq!(done.nspl, nknots);
        assert!(done.redchi.is_finite(), "{nknots}: {}", done.redchi);
    }
}

#[test]
fn diffkk_needs_two_points_on_its_kk_grid() {
    let (e, mu) = edge(14, 0.0005);
    let f2 = mu.clone();
    let f1: Vec<f64> = e.iter().map(|&x| -1.0e3 / x).collect();
    // As many variables as the points MBACK fits here.
    let mb = MbackParams {
        order: 2,
        ..Default::default()
    };
    assert_eq!(
        diffkk(&e, &mu, &f1, &f2, &mb).err(),
        Some(too_few(Region::KkGrid, 2, 0))
    );
}

#[test]
fn ftwindow_off_the_grid_stays_on_the_grid() {
    let x: Vec<f64> = (0..21).map(|i| i as f64 * 0.05).collect();
    // window entirely above the grid
    let ftwindow = |x: &[f64], xmin, xmax, dx| {
        ftwindow(x, Some(xmin), Some(xmax), dx, None, Window::Hanning).expect("a window")
    };
    let w = ftwindow(&x, 2.0, 12.0, 1.0);
    assert_eq!(w.len(), x.len());
    // window ending below the grid's start
    let w = ftwindow(&x, 0.0, 0.1, 1.0);
    assert_eq!(w.len(), x.len());
    // a one-point grid
    let w = ftwindow(&[0.0], 0.0, 1.0, 0.1);
    assert_eq!(w.len(), 1);
}

/// The wider its taper, the narrower a Kaiser window is about its middle, past
/// the taper whose Bessel function is too large a number too.
#[test]
fn a_kaiser_window_narrows_on_past_a_taper_of_713() {
    let x: Vec<f64> = (0..201).map(|i| f64::from(i) * 0.05).collect();
    for window in [Window::Kaiser, Window::Bes] {
        let at = |dx: f64| ftwindow(&x, Some(0.0), Some(10.0), dx, None, window).expect("a window");
        let (near, far) = (at(700.0), at(700.0 + 1e-9));
        assert!(
            near.iter().zip(&far).all(|(a, b)| (a - b).abs() < 1e-9),
            "{window:?}: {near:?} {far:?}"
        );
        let mut width = f64::INFINITY;
        for dx in [600.0, 712.0, 714.0, 1e4, 1e6] {
            let sum: f64 = at(dx).iter().sum();
            assert!((1.0..width).contains(&sum), "{window:?} {dx}: {sum}");
            width = sum;
        }
        let middle: Vec<f64> = (0..201).map(|i| f64::from(u8::from(i == 100))).collect();
        assert_eq!(at(1e300), middle, "{window:?}");
    }
}

#[test]
fn xftf_group_skips_an_empty_k_grid_and_refuses_nan_k() {
    let mut empty = XasGroup::from_chi("e", vec![], vec![]);
    assert_eq!(xftf_group(&mut empty, &FtParams::default()), Ok(false));

    let k: Vec<f64> = (0..200)
        .map(|i| if i == 50 { f64::NAN } else { i as f64 * 0.05 })
        .collect();
    let chi = vec![0.1; 200];
    let mut g = XasGroup::from_chi("n", k, chi);
    let refused = xftf_group(&mut g, &FtParams::default()).expect_err("no k at one point");
    assert_eq!(refused.to_string(), "k[50] must be a finite number");
}

/// Each point of a χ(k) goes into all of its transform and into the noise its
/// fit is weighted by: one that is missing is told, not turned into a χ(R)
/// without a number in it.
#[test]
fn a_chi_with_a_point_missing_is_refused_by_name() {
    const HAN: Window = Window::Hanning;
    let k: Vec<f64> = (0..200).map(|i| f64::from(i) * 0.05).collect();
    let own: Vec<f64> = k.iter().map(|k| (4.0 * k).sin() * 0.1).collect();
    let said_of = |chi: &[f64]| {
        let mut g = XasGroup::from_chi("c", k.clone(), chi.to_vec());
        let mut fit = DataSet::new(k.clone(), chi.to_vec(), Vec::new(), Transform::defaults());
        let done = [
            xftf(&k, chi, 2.0, 9.0, 2, 1.0, None, HAN, 10.0, 2048, None).map(|_| ()),
            xftf_prep(&k, chi, 2.0, 9.0, 2, 1.0, None, HAN, 2048, 0.05).map(|_| ()),
            fit.prepare_fit(Some(1e-3)),
            fit.prepare_fit(None),
        ];
        let group = xftf_group(&mut g, &FtParams::default());
        let mut said: Vec<String> = done
            .into_iter()
            .map(|r| r.map_or_else(|e| e.to_string(), |()| "computed".to_owned()))
            .collect();
        said.push(group.map_or_else(|e| e.to_string(), |_| "computed".to_owned()));
        said
    };
    assert_eq!(said_of(&own), ["computed"; 5]);
    for n in [0, 100, 199, 201] {
        let mut chi = own.clone();
        chi.resize(n, 0.0);
        for said in said_of(&chi) {
            assert!(said.contains("chi must be as long as"), "{n}: {said}");
        }
    }
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for (i, at) in [(0, "k 0 "), (100, "k 5 "), (199, "k 9.9")] {
            let mut chi = own.clone();
            chi[i] = bad;
            for said in said_of(&chi) {
                assert!(said.contains("chi at ") && said.contains(at), "{i}: {said}");
            }
        }
    }
}

/// A window reaching far past the data is the one whose taper lies out of
/// sight, however far that is; a χ(k) running past the transform is cut there.
#[test]
fn xftf_group_takes_any_kmax_taper_and_k_range() {
    let chir = |last: f64, kmax: f64, dk: f64, window: Window| {
        let k: Vec<f64> = (0..300).map(|i| last * i as f64 / 299.0).collect();
        let chi = k.iter().map(|k| (4.0 * k).sin()).collect();
        let mut g = XasGroup::from_chi("c", k, chi);
        let p = FtParams {
            kmax,
            dk,
            window,
            ..FtParams::default()
        };
        assert_eq!(xftf_group(&mut g, &p), Ok(true));
        g.chir_mag.expect("transformed")
    };
    let far = chir(15.0, 60.0, 1.0, Window::Hanning);
    for kmax in [1e10, 1e300, f64::INFINITY] {
        assert_eq!(chir(15.0, kmax, 1.0, Window::Hanning), far, "{kmax:e}");
    }
    let finite = |r: Vec<f64>| r.len() == far.len() && r.iter().all(|v| v.is_finite());
    assert!(finite(chir(15.0, 12.0, 1e300, Window::Hanning)));
    assert!(finite(chir(15.0, 1e300, 1.0, Window::Kaiser)));
    assert!(finite(chir(15.0, 1e300, 1.0, Window::Sine)));
    assert!(finite(chir(1e300, 12.0, 1.0, Window::Hanning)));
}

#[test]
fn rebin_xafs_refuses_a_step_that_lays_no_grid() {
    let (e, mu) = edge(500, 1.0);
    let with = |pre_step: f64, xanes_step: f64, exafs_kstep: f64| {
        let p = RebinParams {
            pre_step,
            xanes_step: Some(xanes_step),
            exafs_kstep,
            ..RebinParams::new(9150.0)
        };
        rebin_xafs(&e, &mu, &p).map(|r| r.energy.len())
    };
    assert!(with(2.0, 0.35, 0.05).is_ok_and(|n| n > 100));
    for (step, why) in [
        (0.0, "step must be a number between"),
        (-1.0, "step must be a number between"),
        (f64::NAN, "step must be a number between"),
        (f64::INFINITY, "step must be a number between"),
        (1e-300, "step must be a number between"),
        (1e-9, "step must be a step that lays at most"),
    ] {
        for got in [
            with(step, 0.35, 0.05),
            with(2.0, step, 0.05),
            with(2.0, 0.35, step),
        ] {
            let err = got.expect_err("no grid");
            assert!(err.to_string().contains(why), "{step:e}: {err}");
        }
    }
}

#[test]
fn xftr_group_ends_q_where_chi_of_q_ends() {
    let k: Vec<f64> = (0..300).map(|i| 0.05 * i as f64).collect();
    let chi = k.iter().map(|k| (4.0 * k).sin()).collect();
    let mut g = XasGroup::from_chi("c", k, chi);
    assert_eq!(xftf_group(&mut g, &FtParams::default()), Ok(true));
    for qmax_out in [14.0, 51.0, 52.0, 1e300] {
        let p = XftrParams {
            qmax_out,
            ..XftrParams::default()
        };
        assert_eq!(xftr_group(&mut g, &p), Ok(true));
        let q = g.q.as_deref().expect("q");
        assert_eq!(q.len(), g.chiq_re.as_ref().expect("chi(q)").len());
        assert!((q[20] - 1.0).abs() < 1e-3, "{qmax_out:e}: {}", q[20]);
    }
}

#[test]
fn find_energy_step_below_100_points_is_nan_as_in_larch() {
    let e: Vec<f64> = (0..100).map(|i| 8900.0 + i as f64).collect();
    assert!(find_energy_step(&e[..99]).is_nan());
    assert_eq!(find_energy_step(&e), 1.0);
}

#[test]
fn find_energy_step_of_descending_energies_is_nan() {
    let e: Vec<f64> = (0..300).rev().map(|i| 8900.0 + i as f64).collect();
    assert!(find_energy_step(&e).is_nan());
}

#[test]
fn pca_refuses_what_larch_cannot_train_on() {
    let a: Vec<f64> = (0..10).map(|i| (i as f64 * 0.4).sin()).collect();
    let b: Vec<f64> = (0..10).map(|i| (i as f64 * 0.7).cos()).collect();
    assert_eq!(
        pca_train(std::slice::from_ref(&a)).err(),
        Some(ReduceError::TooFewComponents { need: 2, got: 1 })
    );
    assert_eq!(
        pca_train(&[vec![1.0], vec![2.0]]).err(),
        Some(too_few(Region::FitRange, 2, 1))
    );
    assert_eq!(
        pca_train(&[a.clone(), a.clone()]).err(),
        Some(ReduceError::NoVariation)
    );
    let mut nan = b.clone();
    nan[3] = f64::NAN;
    let told = |e: Option<ReduceError>| e.unwrap().to_string();
    assert_eq!(
        told(pca_train(&[a.clone(), nan.clone()]).err()),
        "ydat[1][3] must be a finite number"
    );
    assert_eq!(
        told(pca_train(&[a.clone(), b[..9].to_vec()]).err()),
        "ydat[1] must be as long as the grid it is on"
    );

    let model = pca_train(&[a.clone(), b.clone()]).expect("two varying spectra");
    assert_eq!(
        told(pca_fit(&nan, &model, 1, true).err()),
        "unknown[3] must be a finite number"
    );
    assert_eq!(
        told(pca_fit(&b[..9], &model, 1, true).err()),
        "unknown must be as long as the array it goes with"
    );
}

/// A model whose parts were changed since its training is refused.
#[test]
fn a_model_whose_parts_do_not_fit_is_refused() {
    let a: Vec<f64> = (0..10).map(|i| (i as f64 * 0.4).sin()).collect();
    let b: Vec<f64> = (0..10).map(|i| (i as f64 * 0.7).cos()).collect();
    let model = pca_train(&[a.clone(), b]).expect("two varying spectra");

    let mut short = model.clone();
    short.components[0].pop();
    let refused = |model| pca_fit(&a, model, 1, false).unwrap_err().to_string();
    assert_eq!(
        refused(&short),
        "components[0] must be as long as the grid it is on"
    );

    let mut nan = model;
    nan.mean[3] = f64::NAN;
    assert_eq!(refused(&nan), "mean[3] must be a finite number");
}

/// larch's `pca_fit` on the same arrays: no component fits the mean alone;
/// both components, or more than there are, raise IndexError at `chi2[0]`
/// because the second one depends on the first once the mean is removed.
#[test]
fn pca_fit_takes_the_component_counts_larch_takes() {
    let a: Vec<f64> = (0..10).map(|i| (i as f64 * 0.4).sin()).collect();
    let b: Vec<f64> = (0..10).map(|i| (i as f64 * 0.7).cos()).collect();
    let c: Vec<f64> = (0..10)
        .map(|i| (i as f64 * 0.9).sin() + 0.1 * i as f64)
        .collect();
    let model = pca_train(&[a, b]).expect("two varying spectra");
    let close = |got: f64, want: f64, tol: f64| (got - want).abs() <= tol * want.abs();
    for (ncomps, rescale, chi, scale, weight, tol) in [
        (0, false, 5.697019486859055, 1.0, None::<f64>, 1e-12),
        (
            0,
            true,
            0.47489664398967263,
            0.25846900173099274,
            None,
            1e-6,
        ),
        (
            1,
            false,
            4.373900101735535,
            1.0,
            Some(0.5144160544002336),
            1e-9,
        ),
        (
            1,
            true,
            0.4736648570974291,
            0.2515993702287267,
            Some(-0.018330132992357136),
            1e-6,
        ),
    ] {
        let fit = pca_fit(&c, &model, ncomps, rescale).expect("larch fits these");
        let case = format!("ncomps {ncomps}, rescale {rescale}");
        assert!(
            close(fit.chi_square, chi, tol),
            "{case}: chi2 {}",
            fit.chi_square
        );
        assert!(
            close(fit.data_scale, scale, tol),
            "{case}: scale {}",
            fit.data_scale
        );
        assert_eq!(fit.weights.len(), ncomps, "{case}");
        // a component's sign is arbitrary, and so is its weight's
        if let Some(w) = weight {
            assert!(
                close(fit.weights[0].abs(), w.abs(), tol),
                "{case}: {:?}",
                fit.weights
            );
        }
    }
    for ncomps in [2, 5] {
        assert_eq!(
            pca_fit(&c, &model, ncomps, true).err(),
            Some(ReduceError::DependentComponents { rank: 1, ncomps: 2 }),
            "ncomps {ncomps}"
        );
    }
}

#[test]
fn rebin_takes_one_point_as_larch_does_and_refuses_none() {
    let p = RebinParams::new(8980.0);
    assert_eq!(
        rebin_xafs(&[], &[], &p).err(),
        Some(too_few(Region::Spectrum, 1, 0))
    );
    let one = rebin_xafs(&[8980.0], &[1.0], &p).expect("one point");
    assert!(one.energy.is_empty() && one.mu.is_empty());
    let two = rebin_xafs(&[8900.0, 9000.0], &[0.0, 1.0], &p).expect("two points");
    assert_eq!(two.energy.len(), 159);
}

#[test]
fn a_spline_rebin_refuses_a_repeated_energy_as_larch_does() {
    let (mut energy, mu) = edge(1000, 0.5);
    let e0 = energy[500];
    energy[201] = energy[200];
    let rebinned = |method| {
        let mut p = RebinParams::new(e0);
        p.method = method;
        rebin_xafs(&energy, &mu, &p)
    };
    for method in [RebinMethod::Boxcar, RebinMethod::Centroid] {
        let done = rebinned(method).unwrap();
        assert!(done.mu.iter().all(|v| v.is_finite()), "{method:?}");
    }
    assert_eq!(
        rebinned(RebinMethod::Spline).err(),
        Some(ReduceError::NotIncreasing)
    );
}

#[test]
fn deconvolve_refuses_what_larch_refuses() {
    let p = DeconvParams::default();
    assert_eq!(
        xas_deconvolve(&[], &[], &p).err(),
        Some(too_few(Region::Spectrum, 4, 0))
    );
    // 0.0005 eV steps give a grid shorter than the smoothing window; numpy's
    // padding then returns the wrong length and larch's interp refuses it.
    let (e, mu) = edge(8, 0.0005);
    assert!(matches!(
        xas_deconvolve(&e, &mu, &p),
        Err(ReduceError::TooFewPoints {
            region: Region::Smoothing,
            ..
        })
    ));
    let (e, mu) = edge(60, 1.0);
    assert_eq!(xas_deconvolve(&e, &mu, &p).map(|d| d.len()), Ok(60));
}

/// The padding is 50 widths long: larch runs out of memory on it.
#[test]
fn a_convolution_width_is_refused_before_its_grid_is_laid_out() {
    let (e, mu) = edge(60, 0.5);
    let broadened = |esigma: f64| {
        let p = ConvParams {
            esigma,
            ..ConvParams::default()
        };
        xas_convolve(&e, &mu, &p)
            .map(|v| v.len())
            .map_err(|e| e.to_string())
    };
    for esigma in [1e17, 1e100, f64::INFINITY, 1.4e6, 2.1e4] {
        let refused = broadened(esigma).unwrap_err();
        assert!(
            refused.starts_with("esigma must be "),
            "{esigma:e}: {refused}"
        );
    }
    assert_eq!(broadened(20.0), Ok(60));
}

/// larch smooths 60 grid points by a window of up to 119 and refuses the
/// length numpy gives it above that.
#[test]
fn a_deconvolution_window_is_refused_before_it_is_laid_out() {
    let (e, mu) = edge(60, 0.5);
    let sharpened = |esigma: f64, sgwindow: Option<usize>| {
        let p = DeconvParams {
            esigma,
            sgwindow,
            ..DeconvParams::default()
        };
        xas_deconvolve(&e, &mu, &p).map(|v| v.len())
    };
    for (esigma, window) in [(1e12, None), (1.0, Some(usize::MAX)), (1.0, Some(121))] {
        assert!(
            matches!(
                sharpened(esigma, window),
                Err(ReduceError::TooFewPoints {
                    region: Region::Smoothing,
                    got: 60,
                    ..
                })
            ),
            "{esigma:e} {window:?}"
        );
    }
    assert_eq!(sharpened(1.0, Some(119)), Ok(60));
}

/// Both cap the points of their grid. Below 10 eV the deconvolution's step
/// comes out 0 on points under 0.01 eV apart; three points then fail for being
/// three, as they do at any energy.
#[test]
fn a_grid_capped_in_points_takes_the_cap_at_a_vanishing_step() {
    for first in [-0.05, 1.0, 8900.0] {
        let e: Vec<f64> = (0..3).map(|i| first + 0.005 * i as f64).collect();
        assert_eq!(
            xas_deconvolve(&e, &[1.0, 2.0, 3.0], &DeconvParams::default()).err(),
            Some(too_few(Region::Spectrum, 4, 3)),
            "{first}"
        );
    }

    let (e, mu) = edge(60, 1e6);
    let smoothed = |step: f64| smooth(&e, &mu, 1e6, step, 5, SmoothForm::Lorentzian);
    let (cut, near) = (
        smoothed(1e-12).expect("smooth"),
        smoothed(1e-11).expect("smooth"),
    );
    assert!(
        cut.iter().zip(&near).all(|(a, b)| (a - b).abs() < 1e-12),
        "{cut:?} {near:?}"
    );
}

/// Every width larch smooths by gives finite numbers here too: the spectrum
/// itself far below the energy step, a plain mean far above its range. One
/// that is no width, or that leaves no window, is refused and changes nothing.
#[test]
fn smoothing_takes_the_widths_larch_does_and_refuses_no_width() {
    let (e, mu) = edge(60, 0.5);
    let mut g = XasGroup::from_mu("scan", e, mu.clone());
    g.e0 = Some(8915.0);
    for form in [SmoothForm::Lorentzian, SmoothForm::Gaussian] {
        let smoothed = |sigma: f64| {
            let mut g = g.clone();
            let done = smooth_mu(&mut g, sigma, form).map_err(|e| e.to_string());
            (done, g.mu, g.e0)
        };
        for sigma in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::MAX] {
            let refused = "sigma must be a number above 0 that leaves a window to smooth by";
            assert_eq!(
                smoothed(sigma),
                (Err(refused.to_owned()), mu.clone(), g.e0),
                "{form:?} {sigma:e}"
            );
        }
        for sigma in [5e-324, 1e-200, 1e-160, 1e-9] {
            let (done, same, _) = smoothed(sigma);
            assert_eq!(done, Ok(()), "{form:?} {sigma:e}");
            assert!(
                same.iter().zip(&mu).all(|(a, b)| (a - b).abs() < 1e-12),
                "{form:?} {sigma:e}: {same:?}"
            );
        }
        for sigma in [1e9, 1e160, 1e307] {
            let (done, wide, _) = smoothed(sigma);
            assert_eq!(done, Ok(()), "{form:?} {sigma:e}");
            let larch = [
                (0, 0.7935),
                (29, 0.791_428_571_428_571_5),
                (30, 0.782_857_142_857_142_8),
                (59, 0.782_857_142_857_142_8),
            ];
            assert!(
                larch.iter().all(|&(i, v)| (wide[i] - v).abs() < 1e-12),
                "{form:?} {sigma:e}: {wide:?}"
            );
        }
    }
}

/// Weights whose sum is not a finite number above 0 average nothing.
#[test]
fn a_merge_refuses_weights_with_no_finite_sum() {
    let (e, mu) = edge(60, 0.5);
    let merged = |importance: f64| {
        let mut g = XasGroup::from_mu("scan", e.clone(), mu.clone());
        g.importance = Some(importance);
        merge_groups(&[&g, &g], MergeSpace::Mu, MergeWeight::Importance)
            .map(|m| m.group.mu)
            .map_err(|e| e.to_string())
    };
    for (importance, sum) in [(f64::MAX, "inf"), (0.0, "0")] {
        assert_eq!(
            merged(importance),
            Err(format!(
                "the scans' weights sum to {sum}; a merge needs a finite sum above 0"
            ))
        );
    }
    assert!(merged(1e300).is_ok_and(|m| m.iter().zip(&mu).all(|(a, b)| (a - b).abs() < 1e-12)));
}

/// A scan of a negative weight would take the spread's root of a negative
/// number, though the weights sum to more than 0.
#[test]
fn a_merge_refuses_a_scan_whose_weight_is_no_weight() {
    let (e, mu) = edge(60, 0.5);
    let scan = |label: &str, share: f64, importance: f64| {
        let mu = mu.iter().map(|m| share * m).collect();
        let mut g = XasGroup::from_mu(label, e.clone(), mu);
        g.importance = Some(importance);
        g.edge_step = Some(importance);
        g
    };
    for (by, what) in [
        (MergeWeight::Importance, "importance"),
        (MergeWeight::EdgeStep, "edge step"),
    ] {
        for w in [-1.0, f64::NAN, f64::INFINITY] {
            let (a, b) = (scan("a", 1.0, w), scan("b", 1.1, 3.0));
            let got = merge_groups(&[&a, &b], MergeSpace::Mu, by).map(|m| m.group.stddev);
            assert_eq!(
                got.map_err(|e| e.to_string()),
                Err(format!(
                    "'a' has an {what} of {w}; a merge weighs a scan by a number of 0 or more"
                ))
            );
        }
    }
}

#[test]
fn mback_norm_fits_the_energies_as_given() {
    // Points closer than the repeat tolerance: larch's mback_norm merges them
    // only inside pre_edge, so its polynomial step is pre_edge's own.
    let mut e: Vec<f64> = [0.0, 0.0001, 0.0002, 0.0003, 0.0009]
        .iter()
        .map(|d| 8900.0 + d)
        .collect();
    e.extend((1..20).map(|i| 8900.0 + i as f64));
    let mu: Vec<f64> = (0..e.len()).map(|i| i as f64).collect();
    let f2: Vec<f64> = mu.iter().map(|&m| 0.5 + 0.1 * m).collect();
    let p = MbackNormParams::defaults();
    let pe = pre_edge(
        &e,
        &mu,
        &PreEdgeParams {
            nvict: p.nvict,
            ..PreEdgeParams::default()
        },
    )
    .expect("pre_edge");
    let mb = mback_norm(&e, &mu, &f2, &p).expect("mback_norm");
    assert_eq!(mb.edge_step_poly, pe.edge_step);
}

#[test]
fn a_spectrum_without_a_pre_edge_is_refused_as_such() {
    // Repeats 0.0005 eV apart leave pre_edge an empty pre-edge range.
    let (_, mu) = edge(20, 0.0005);
    let e: Vec<f64> = (0..20).map(|i| 8900.0 + (i / 2) as f64 * 0.0005).collect();
    let f2: Vec<f64> = e.iter().map(|&x| 1.0e4 / x).collect();
    for refused in [
        pre_edge(&e, &mu, &PreEdgeParams::default()).err(),
        mback_norm(&e, &mu, &f2, &MbackNormParams::defaults()).err(),
    ] {
        assert_eq!(
            refused
                .expect("a line fitted to no points is NaN")
                .to_string(),
            "the pre-edge range (pre1 to pre2) has 0 usable point(s); 1 needed"
        );
    }
}

#[test]
fn mismatched_array_lengths_are_refused_not_asserted() {
    let (e, mu) = edge(200, 1.0);
    let f: Vec<f64> = e.iter().map(|&x| 1.0e4 / x).collect();
    let short = &mu[..199];
    let mismatch = Some(ReduceError::LengthMismatch { x: 200, y: 199 });
    assert_eq!(autobk(&e, short, &AutobkParams::default()).err(), mismatch);
    assert_eq!(
        mback_norm(&e, &mu, &f[..199], &MbackNormParams::defaults()).err(),
        mismatch
    );
    assert_eq!(
        diffkk(&e, &mu, &f[..199], &f, &Default::default()).err(),
        mismatch
    );
}

/// `np.interp`, and so larch, reads a standard that does not rise at the wrong
/// k, and larch passes over one array without the other.
#[test]
fn a_standard_that_cannot_be_read_by_its_k_is_refused_by_name() {
    let (e, mu) = edge(400, 1.0);
    let told = |k: Option<&[f64]>, chi: Option<&[f64]>| {
        let p = AutobkParams {
            k_std: k.map(<[f64]>::to_vec),
            chi_std: chi.map(<[f64]>::to_vec),
            ..AutobkParams::default()
        };
        let told = autobk(&e, &mu, &p).map(|_| ()).map_err(|e| e.to_string());
        if let (Some(k), Some(chi)) = (k, chi) {
            let alone = feffit::xasproc::check_standard(k, chi).map_err(|e| e.to_string());
            assert_eq!(alone, told);
        }
        told
    };
    let chi = [0.0, 0.1, 0.0];
    for (k, at) in [([20.0, 5.0, 0.0], 1), ([0.0, 20.0, 5.0], 2)] {
        let want = format!("k_std[{at}] must be no less than the k before it");
        let why = told(Some(&k), Some(&chi)).unwrap_err();
        assert!(why.starts_with(&want), "{why}");
    }
    let k = [0.0, 5.0, 20.0];
    let refused = [
        (Some(&k[..]), None, "chi_std must be given with k_std"),
        (None, Some(&chi[..]), "k_std must be given with chi_std"),
        (Some(&[][..]), Some(&[][..]), "k_std must be one k or more"),
        (
            Some(&k[..]),
            Some(&chi[..2]),
            "chi_std must be as long as the array it goes with",
        ),
    ];
    for (k, chi, want) in refused {
        assert_eq!(told(k, chi), Err(want.to_owned()));
    }
    // A repeated k is a step, and one point is the same χ at every k.
    assert_eq!(told(Some(&[0.0, 5.0, 5.0]), Some(&chi)), Ok(()));
    assert_eq!(told(Some(&k[..1]), Some(&chi[..1])), Ok(()));
}

#[test]
fn a_spectrum_with_a_point_missing_is_not_convolved() {
    let (e, good) = edge(60, 1.0);
    for bad in [f64::NAN, f64::INFINITY] {
        let mut norm = good.clone();
        norm[20] = bad;
        let got = [
            xas_deconvolve(&e, &norm, &DeconvParams::default()),
            xas_convolve(&e, &norm, &ConvParams::default()),
        ];
        for got in got {
            assert_eq!(
                got.expect_err("the missing point is in every sum")
                    .to_string(),
                "norm at energy 8920 must be a finite number"
            );
        }
    }
}

/// Where one point is in all of the answer, the refusal names it.
#[test]
fn a_point_that_is_no_number_is_named_by_what_it_would_spoil() {
    let (e, mu) = edge(200, 1.0);
    let f: Vec<f64> = e.iter().map(|&x| 1.0e4 / x).collect();
    let with = |y: &[f64], bad: f64| {
        let mut y = y.to_vec();
        y[150] = bad;
        y
    };
    let p = MbackNormParams::defaults();
    for bad in [f64::NAN, f64::INFINITY] {
        let (e_bad, mu_bad, f_bad) = (with(&e, bad), with(&mu, bad), with(&f, bad));
        let lorentzian = SmoothForm::Lorentzian;
        let cases = [
            (
                "y at x 9050",
                polyfit(&e, &mu_bad, 2)
                    .map_err(ReduceError::from)
                    .map(|_| ()),
            ),
            (
                "y at x 9050",
                smooth(&e, &mu_bad, 1.0, 1.0, 5, lorentzian).map(|_| ()),
            ),
            ("y at x 9050", interp_cubic(&e, &mu_bad, &e).map(|_| ())),
            ("xnew[150]", interp_cubic(&e, &mu, &e_bad).map(|_| ())),
            (
                "mu at energy 9050",
                mback_norm(&e, &mu_bad, &f, &p).map(|_| ()),
            ),
            (
                "f2 at energy 9050",
                mback_norm(&e, &mu, &f_bad, &p).map(|_| ()),
            ),
            (
                "f1 at energy 9050",
                diffkk(&e, &mu, &f_bad, &f, &Default::default()).map(|_| ()),
            ),
            (
                "energy[150]",
                rebin_xafs(&e_bad, &mu, &RebinParams::new(9000.0)).map(|_| ()),
            ),
        ];
        for (at, got) in cases {
            let why = got.expect_err(at).to_string();
            assert_eq!(why, format!("{at} must be a finite number"));
        }
    }
}

/// The cursors read the points that are numbers.
#[test]
fn a_cursor_passes_over_a_point_that_is_no_number() {
    let e: Vec<f64> = (0..7).map(f64::from).collect();
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let y = [bad, 1.0, 2.0, bad, 4.0, 1.0, bad];
        assert_eq!(peak(&e, &y, 0.0, 6.0), Some((4.0, 4.0)));
        assert_eq!(valley(&e, &y, 0.0, 6.0), Some((1.0, 1.0)));
        assert_eq!(peak(&e, &y, 3.0, 3.0), None);
        assert_eq!(x_at_y(&e, &y, 3.0), Some(3.0));
        assert_eq!(centroid(&e, &y), None);
    }
}

#[test]
fn sorting_unequal_arrays_keeps_the_points_both_have() {
    let sorted = sort_xafs(&[3.0, 1.0, 2.0], &[30.0, 10.0], true, true);
    assert_eq!(sorted, (vec![1.0, 3.0], vec![10.0, 30.0]));
}

/// No edit can say which energy a μ of such a group is at.
#[test]
fn a_group_with_more_energies_than_mu_is_not_edited() {
    let (e, mut mu) = edge(60, 1.0);
    mu.truncate(50);
    let g = XasGroup::from_mu("g", e, mu);
    let (nsig, side) = (3.0, RangeSide::Above);
    for refused in [
        deglitch_point(&mut g.clone(), 8955.0).err(),
        deglitch_range(&mut g.clone(), side, 8940.0, 0.0).err(),
        find_glitches(&g, nsig).err().map(Into::into),
        auto_deglitch(&mut g.clone(), nsig).err(),
        trim(&mut g.clone(), 8910.0, 8930.0).err(),
    ] {
        assert_eq!(
            refused.expect("a μ of no energy").to_string(),
            "mu must be as long as the array it goes with"
        );
    }
}

/// An edit that would take every point is refused with what was asked for and
/// what was measured, and the group stays whole.
#[test]
fn an_edit_that_would_leave_no_point_is_refused() {
    type Edit = fn(&mut XasGroup) -> Result<usize, String>;
    fn told<E: std::fmt::Display>(done: Result<usize, E>) -> Result<usize, String> {
        done.map_err(|e| e.to_string())
    }
    let (e, mu) = edge(60, 1.0);
    let (first, last) = (e[0], e[59]);
    let mut whole = XasGroup::from_mu("g", e, mu);
    whole.i0 = Some(vec![1.0; 60]);
    whole.e0 = Some(first + 30.0);
    let mut dead = whole.clone();
    dead.mu.fill(f64::NAN);
    let one = XasGroup::from_mu("one", vec![first], vec![1.0]);
    let refused: [(&XasGroup, Edit, &str); 6] = [
        (
            &whole,
            |g| told(trim(g, 1.0, 2.0)),
            "trimming to 1.00 to 2.00 eV (lo to hi)",
        ),
        (
            &whole,
            |g| told(trim(g, 1e5, f64::INFINITY)),
            "trimming to 100000.00 to inf eV (lo to hi)",
        ),
        (
            &whole,
            |g| told(trim(g, g.energy[7] + 0.25, g.energy[7] + 0.125)),
            "trimming to ",
        ),
        (
            &whole,
            |g| told(deglitch_range(g, RangeSide::Above, 1.5, 0.0)),
            "removing the points from 1.50 eV (e1) up",
        ),
        (
            &one,
            |g| told(deglitch_point(g, 3.0)),
            "removing the point nearest 3.00 eV (e)",
        ),
        (
            &dead,
            |g| told(auto_deglitch(g, 10.0)),
            "removing the glitches found at 10σ (nsig)",
        ),
    ];
    for (of, edit, asked) in refused {
        let mut g = of.clone();
        let why = edit(&mut g).expect_err(asked);
        assert!(why.starts_with(asked), "{why}");
        let to = if std::ptr::eq(of, &one) { first } else { last };
        let measured = format!(
            " would leave no point of the spectrum, measured from {first:.2} to {to:.2} eV"
        );
        assert!(why.ends_with(&measured), "{why}");
        assert_eq!(format!("{g:?}"), format!("{of:?}"), "{asked}");
    }

    // One point is enough, and a group without any has none to lose.
    let mut g = whole.clone();
    assert_eq!(trim(&mut g, first, first).unwrap(), 59);
    assert_eq!((g.energy.len(), g.i0.unwrap().len()), (1, 1));
    let mut g = whole.clone();
    assert_eq!(
        deglitch_range(&mut g, RangeSide::Below, 1e5, 0.0).unwrap(),
        59
    );
    let mut none = XasGroup::from_mu("none", Vec::new(), Vec::new());
    assert_eq!(trim(&mut none, 1.0, 2.0).unwrap(), 0);
}

/// numpy raises for both; arrays of unequal length have the points both have.
#[test]
fn interpolating_among_no_points_gives_no_number() {
    let (x, y) = ([1.0, 2.0, 3.0], [5.0, 7.0]);
    assert!(feffit::feffdat::interp_linear(1.5, &[], &[]).is_nan());
    assert!(interp_linear(&[1.5], &[], &[])[0].is_nan());
    assert_eq!(feffit::feffdat::interp_linear(1.5, &x, &y), 6.0);
    assert_eq!(interp_linear(&[1.5, 9.0], &x, &y), [6.0, 7.0]);
}
