//! Athena's processing tools against Demeter's larch templates, computed by
//! `scripts/ref_athena_tools.py` on the same inputs these tests rebuild.

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;

use feffit::xasdata::process::align::{
    ALIGN_RANGE, AlignFit, AlignWith, Spectrum, align_groups, align_spectra, apply_alignment,
    shift_group,
};
use feffit::xasdata::process::difference::{DiffForm, difference, spline_area};
use feffit::xasdata::process::e0::{E0Method, e0_by, set_e0};
use feffit::xasdata::process::logratio::{ChiQ, log_ratio, log_ratio_groups};
use feffit::xasdata::process::merge::{MergeSpace, MergeWeight, merge_groups};
use feffit::xasdata::process::peakfit::{Lineshape, PeakFit, PeakSpace, Shape, peak_fit};
use feffit::xasdata::process::rebin::{RebinGrid, rebin_group};
use feffit::xasdata::process::selfabs::{Sample, XrayTables, atoms, booth, fluo, troger};
use feffit::xasdata::process::whiteline::white_line;
use feffit::xasdata::process::{How, compute_like};
use feffit::xasdata::{
    AthenaArgs, AthenaProject, FtParams, PreEdgeParams, ReduceParams, Reference, Stages, XasGroup,
    XftrParams, normalize,
};
use feffit::xasproc::mathutils::interp_linear;
use feffit::xasproc::{RebinParams, find_e0, rebin_xafs};

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

fn reference(name: &str) -> HashMap<String, Vec<f64>> {
    let text = std::fs::read_to_string(data(name)).unwrap();
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let mut it = l.split_whitespace();
            let key = it.next().unwrap().to_owned();
            (key, it.map(|v| v.parse().unwrap()).collect())
        })
        .collect()
}

fn cu() -> (Vec<f64>, Vec<f64>) {
    let text = std::fs::read_to_string(data("cu.xmu")).unwrap();
    text.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
        .map(|s| {
            let mut it = s.split_whitespace().map(|v| v.parse::<f64>().unwrap());
            (it.next().unwrap(), it.next().unwrap())
        })
        .unzip()
}

fn assert_close(what: &str, got: &[f64], want: &[f64], tol: f64) {
    assert_eq!(got.len(), want.len(), "{what}: length");
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        assert!(
            (g - w).abs() <= tol * w.abs().max(1.0),
            "{what}[{i}]: {g} vs {w}"
        );
    }
}

fn wave(n: usize, amp: f64, f: fn(f64) -> f64, step: f64) -> Vec<f64> {
    (0..n).map(|i| amp * f(step * i as f64)).collect()
}

fn add(a: &[f64], b: &[f64]) -> Vec<f64> {
    a.iter().zip(b).map(|(x, y)| x + y).collect()
}

#[test]
fn merges_as_athena_does() {
    let r = reference("ref_merge.txt");
    let (e, mu) = cu();
    let n = e.len();
    let scans = [
        XasGroup::from_mu("s0", e.clone(), mu.clone()),
        XasGroup::from_mu(
            "s1",
            e[3..n - 4].to_vec(),
            add(&mu[3..n - 4], &wave(n - 7, 0.004, f64::sin, 0.7)),
        ),
        XasGroup::from_mu(
            "s2",
            e.iter().map(|v| v + 0.37).collect(),
            add(&mu, &wave(n, 0.003, f64::cos, 1.3)),
        ),
        XasGroup::from_mu("s3", e[..n - 25].to_vec(), mu[..n - 25].to_vec()),
    ];
    let refs: Vec<&XasGroup> = scans.iter().collect();
    let m = merge_groups(&refs, MergeSpace::Mu, MergeWeight::Importance).unwrap();
    assert_eq!(m.used, [0, 1, 2]);
    assert_eq!(m.excluded, [3]);
    assert_close("μ grid", &m.group.energy, &r["mu_equal.x"], 1e-12);
    assert_close("μ mean", &m.group.mu, &r["mu_equal.y"], 1e-12);
    assert_close(
        "μ stddev",
        m.group.stddev.as_deref().unwrap(),
        &r["mu_equal.stddev"],
        1e-10,
    );

    let k: Vec<f64> = (0..301).map(|i| 0.05 * i as f64).collect();
    let chi: Vec<f64> = k
        .iter()
        .map(|&k| (5.0 * k).sin() * (-0.01 * k * k).exp() * k)
        .collect();
    let m = k.len();
    let mut chis = [
        XasGroup::from_chi("c0", k.clone(), chi.clone()),
        XasGroup::from_chi(
            "c1",
            k[..m - 6].to_vec(),
            add(&chi[..m - 6], &wave(m - 6, 0.02, f64::sin, 0.9)),
        ),
        XasGroup::from_chi(
            "c2",
            k[2..].iter().map(|v| v + 0.01).collect(),
            add(&chi[2..], &wave(m - 2, 0.015, f64::cos, 0.4)),
        ),
    ];
    for (g, step) in chis.iter_mut().zip([1.0, 0.8, 1.3]) {
        g.edge_step = Some(step);
    }
    let refs: Vec<&XasGroup> = chis.iter().collect();
    let merged = merge_groups(&refs, MergeSpace::Chi, MergeWeight::EdgeStep).unwrap();
    assert_eq!(merged.used, [0, 1, 2]);
    let g = merged.group;
    assert_close("k grid", g.k.as_deref().unwrap(), &r["chi_step.x"], 1e-12);
    assert_close("χ mean", g.chi.as_deref().unwrap(), &r["chi_step.y"], 1e-12);
    assert_close(
        "χ stddev",
        g.stddev.as_deref().unwrap(),
        &r["chi_step.stddev"],
        1e-10,
    );
}

/// A merge has the foils of its scans, merged as they are: a scan aligned to
/// it by reference is put where the first scan's foil has it.
#[test]
fn a_merge_merges_the_reference_foils() {
    let (e, mu) = cu();
    let scan = |label: &str, foil: Option<(f64, f64, &str)>| {
        let mut g = XasGroup::from_mu(label, e.clone(), mu.clone());
        g.reference = foil.map(|(scale, e0, importance)| Reference {
            mu: mu.iter().map(|m| scale * m).collect(),
            e0: Some(e0),
            athena: Some(AthenaArgs {
                key: label.to_owned(),
                args: vec![
                    ("importance".to_owned(), importance.into()),
                    ("bkg_fixstep".to_owned(), "1".into()),
                    ("bkg_step".to_owned(), scale.into()),
                ],
                ..AthenaArgs::default()
            }),
        });
        normalize(&mut g, &PreEdgeParams::default()).unwrap();
        g
    };
    let a = scan("a", Some((1.0, 8979.0, "1")));
    let b = scan("b", None);
    let c = scan("c", Some((3.0, 8985.0, "3")));
    let merge = |scans: &[&XasGroup], space, weight| {
        let merged = merge_groups(scans, space, weight).unwrap().group;
        if let Some(foil) = &merged.reference {
            assert_eq!(
                foil.mu.len(),
                merged.energy.len(),
                "one foil point a scan point"
            );
        }
        merged
    };
    let foil = |g: &XasGroup| g.reference.clone().expect("a foil");
    let times = |f: f64| mu[..e.len() - 1].iter().map(|m| f * m).collect::<Vec<_>>();

    let m = merge(&[&a, &b, &c], MergeSpace::Mu, MergeWeight::Importance);
    assert_close("foil", &foil(&m).mu, &times(2.5), 1e-12);
    assert_eq!(foil(&m).e0, Some(8979.0), "the first one's");
    assert_eq!(foil(&m).athena, foil(&a).athena, "the first one's");
    let fit = align_groups(&m, &a, AlignWith::Reference, &AlignFit::default()).unwrap();
    assert!(fit.shift.abs() < 1e-6, "{fit:?}");

    let alone = merge(&[&a, &b], MergeSpace::Mu, MergeWeight::EdgeStep);
    assert_close("one foil", &foil(&alone).mu, &times(1.0), 1e-12);

    let norm = foil(&merge(&[&a, &c], MergeSpace::Norm, MergeWeight::Importance));
    let pre = PreEdgeParams {
        e0: norm.e0,
        ..PreEdgeParams::default()
    };
    let mut again = XasGroup::from_mu("foil", e[..e.len() - 1].to_vec(), norm.mu);
    normalize(&mut again, &pre).unwrap();
    let step = again.edge_step.unwrap();
    let one = a.edge_step.unwrap();
    assert!((step - one).abs() < 0.02, "each at its own step: {step}");
    let fixed = norm.athena.unwrap().args;
    assert_eq!(fixed[1], ("bkg_fixstep".to_owned(), "0".into()));

    let bare = merge(&[&b, &a], MergeSpace::Mu, MergeWeight::Importance);
    assert_eq!(bare.reference, None, "the first scan has none");
}

/// A merge names each scan whose foil is not in its own.
#[test]
fn a_merge_names_the_foils_it_leaves_out() {
    let (e, mu) = cu();
    let scan = |label: &str, foil: Option<(Vec<f64>, &str)>| {
        let mut g = XasGroup::from_mu(label, e.clone(), mu.clone());
        g.reference = foil.map(|(mu, importance)| Reference {
            mu,
            e0: None,
            athena: Some(AthenaArgs {
                args: vec![("importance".to_owned(), importance.into())],
                ..AthenaArgs::default()
            }),
        });
        normalize(&mut g, &PreEdgeParams::default()).unwrap();
        g
    };
    let good = scan("good", Some((mu.clone(), "1")));
    let dead = scan("dead", Some((vec![f64::INFINITY; e.len()], "1")));
    let light = scan("weighs nothing", Some((mu.clone(), "0")));
    let none = scan("none", None);
    let (mu, norm, chi) = (MergeSpace::Mu, MergeSpace::Norm, MergeSpace::Chi);
    let (importance, edge_step) = (MergeWeight::Importance, MergeWeight::EdgeStep);
    for (scans, space, weight, foil, left_out) in [
        ([&none, &good, &good], mu, importance, false, &[1, 2][..]),
        ([&good, &none, &good], norm, importance, true, &[]),
        ([&good, &none, &dead], norm, importance, true, &[2]),
        ([&dead, &good, &none], mu, edge_step, true, &[0]),
        ([&dead, &none, &dead], mu, edge_step, false, &[0, 2]),
        ([&good, &none, &dead], mu, importance, true, &[2]),
        ([&dead, &good, &none], mu, importance, true, &[0]),
        ([&light, &none, &light], mu, importance, false, &[0, 2]),
    ] {
        let m = merge_groups(&scans, space, weight).unwrap();
        let made = (m.group.reference.is_some(), &m.foils_left_out[..]);
        assert_eq!(made, (foil, left_out), "{space:?} by {weight:?}");
        let foil = m.group.reference.iter().flat_map(|r| &r.mu);
        assert!(foil.into_iter().all(|v| v.is_finite()), "{space:?}");
    }
    let mut chis = [good, dead];
    for g in &mut chis {
        g.k = Some(vec![0.0, 0.05, 0.1]);
        g.chi = Some(vec![0.0, 1.0, 2.0]);
    }
    let m = merge_groups(&[&chis[0], &chis[1]], chi, importance).unwrap();
    assert_eq!((m.group.reference, m.foils_left_out), (None, Vec::new()));
}

/// A merge has a foil only where Align can compare it with that of a scan: a
/// foil of a few numbers is left out of it, and foils that share too few give
/// the merge none.
#[test]
fn a_merges_foil_can_be_aligned_by() {
    let (e, mu) = cu();
    let part = |label: &str, of: Range<usize>| {
        let mut g = XasGroup::from_mu(label, e.clone(), mu.clone());
        let foil = (0..e.len()).map(|i| if of.contains(&i) { mu[i] } else { f64::NAN });
        g.reference = Some(Reference {
            mu: foil.collect(),
            e0: None,
            athena: None,
        });
        g
    };
    let edge = (e.iter().position(|e| *e > 8970.0)).unwrap();
    let whole = part("whole", 0..e.len());
    let below = |n: usize| part("below", 0..edge + n);
    let above = part("above", edge..e.len());
    let (importance, mu) = (MergeWeight::Importance, MergeSpace::Mu);
    let none = &[0, 1][..];
    for (a, b, left_out) in [
        (&whole, &above, Some(&[][..])),
        (&below(0), &above, None),
        (&below(15), &above, None),
        (&below(16), &above, Some(&[])),
        (&whole, &part("few", edge..edge + 15), Some(&[1])),
        (&part("few", edge..edge + 15), &whole, Some(&[0])),
        (&whole, &part("enough", edge..edge + 16), Some(&[])),
    ] {
        let case = format!("{:?}, {:?}", a.label, b.label);
        let m = merge_groups(&[a, b], mu, importance).unwrap();
        assert_eq!(m.foils_left_out, left_out.unwrap_or(none), "{case}");
        assert_eq!(m.group.reference.is_some(), left_out.is_some(), "{case}");
        if left_out.is_some() {
            let fit = AlignFit {
                range: (0.0, 5.0),
                ..AlignFit::default()
            };
            let by = AlignWith::Reference;
            let foil = align_groups(&m.group, &m.group, by, &fit);
            assert!(foil.unwrap().shift.abs() < 1e-6, "{case}");
        }
    }
}

/// A foil whose E0 is set outside its data is normalized at the one found: the
/// merge says so where its foil depends on it.
#[test]
fn a_merge_tells_the_e0_a_foil_was_not_normalized_at() {
    let (e, mu) = cu();
    let tall: Vec<f64> = mu.iter().map(|m| 3.0 * m).collect();
    let scan = |label: &str, points: usize, foil: &[f64], e0: Option<f64>, is_nor: &str| {
        let mut g = XasGroup::from_mu(label, e[..points].to_vec(), mu[..points].to_vec());
        g.reference = Some(Reference {
            mu: foil[..points].to_vec(),
            e0,
            athena: Some(AthenaArgs {
                args: vec![("is_nor".to_owned(), is_nor.into())],
                ..AthenaArgs::default()
            }),
        });
        normalize(&mut g, &PreEdgeParams::default()).unwrap();
        g
    };
    let all = e.len();
    let first = scan("first", all, &mu, Some(8979.0), "0");
    let short = scan("short", all - 20, &mu, Some(100.0), "0");
    let dead = vec![f64::INFINITY; all];
    let found = find_e0(&e, &tall).unwrap();
    let (mu, norm) = (MergeSpace::Mu, MergeSpace::Norm);
    let (importance, edge_step) = (MergeWeight::Importance, MergeWeight::EdgeStep);
    for (space, weight, foil, e0, is_nor, told) in [
        (norm, importance, &tall, Some(100.0), "0", true),
        (mu, edge_step, &tall, Some(100.0), "0", true),
        (norm, importance, &tall, Some(e[0]), "0", true),
        (norm, importance, &tall, Some(e[1]), "0", false),
        (norm, importance, &tall, Some(e[all - 2]), "0", false),
        (norm, importance, &tall, Some(e[all - 1]), "0", true),
        (norm, importance, &tall, None, "0", false),
        (mu, importance, &tall, Some(100.0), "0", false),
        (norm, importance, &tall, Some(100.0), "1", false),
        (norm, importance, &dead, Some(100.0), "0", false),
    ] {
        let case = format!("{space:?} by {weight:?}, E0 {e0:?}, is_nor {is_nor}");
        let last = scan("last", all, foil, e0, is_nor);
        let m = merge_groups(&[&first, &short, &last], space, weight).unwrap();
        assert_eq!(m.used, [0, 2], "{case}");
        let of: Vec<usize> = m.foil_notes.iter().map(|(i, _)| *i).collect();
        assert_eq!(of, if told { &[2][..] } else { &[] }, "{case}");
        for (_, note) in &m.foil_notes {
            let (set, used) = (e0.unwrap(), format!("computed at {found:.2} eV"));
            assert!(note.contains(&format!("E0 {set:.2}")), "{case}: {note}");
            assert!(note.contains(&used), "{case}: {note}");
        }
    }
}

/// Where one scan was not measured the merge has no point, and it is computed
/// as any scan without those points, whichever is the standard.
#[test]
fn a_merge_has_no_point_where_a_scan_was_not_measured() {
    let (e, mu) = cu();
    let taller: Vec<f64> = mu.iter().map(|m| 1.1 * m + 0.05).collect();
    let params = ReduceParams::default();
    let edge = e.iter().position(|e| *e > 8979.0).unwrap();
    let last = e.len();
    for (what, dead) in [
        ("a point", 300..301),
        ("a stretch", 250..290),
        ("the edge", edge - 3..edge + 3),
        ("the start", 0..4),
        ("the end", last - 30..last),
    ] {
        // A merge ends a point before its scans do, as Athena's.
        let ends = dead.end.min(last - 1);
        let measured = |v: &[f64]| [&v[..dead.start], &v[ends..last - 1]].concat();
        let mut gap = taller.clone();
        gap[dead.clone()].fill(f64::INFINITY);
        let whole = normalized(e.clone(), mu.clone());
        let gap = normalized(e.clone(), gap);
        for (space, pair) in [
            (MergeSpace::Mu, [&whole, &gap]),
            (MergeSpace::Mu, [&gap, &whole]),
            (MergeSpace::Norm, [&whole, &gap]),
            (MergeSpace::Norm, [&gap, &whole]),
        ] {
            let read = |g: &XasGroup| match space {
                MergeSpace::Norm => measured(g.norm.as_deref().unwrap()),
                _ => measured(&g.mu),
            };
            let sum = add(&read(&whole), &read(&gap));
            let mean: Vec<f64> = sum.iter().map(|v| 0.5 * v).collect();
            let mut m = merge_groups(&pair, space, MergeWeight::Importance)
                .unwrap()
                .group;
            compute_like(&mut m, pair[0], How::Merge(space), &params)
                .unwrap_or_else(|e| panic!("{what}, {space:?}: {e}"));
            assert_close(what, &m.energy, &measured(&e), 0.0);
            assert_close(what, &m.mu, &mean, 1e-12);
            assert_eq!(m.stddev.unwrap().len(), m.energy.len());
            assert!(m.chi.unwrap().iter().all(|v| v.is_finite()), "{what}");
        }
    }

    let k: Vec<f64> = (0..240).map(|i| 0.05 * f64::from(i)).collect();
    let mut chi: Vec<f64> = k.iter().map(|k| (4.4 * k).sin()).collect();
    let whole = XasGroup::from_chi("whole", k.clone(), chi.clone());
    chi[100] = f64::NAN;
    let gap = XasGroup::from_chi("gap", k.clone(), chi);
    let mut m = merge_groups(&[&whole, &gap], MergeSpace::Chi, MergeWeight::Importance)
        .unwrap()
        .group;
    compute_like(&mut m, &whole, How::Merge(MergeSpace::Chi), &params).unwrap();
    assert_eq!(m.k.unwrap(), [&k[..100], &k[101..239]].concat());
}

/// A foil's own gap stays one in the merge's foil, and costs the merge no
/// point; a scan with no number at all, or with none for an energy, is refused
/// by name.
#[test]
fn a_merge_keeps_a_foils_gap_and_refuses_a_scan_without_a_number() {
    let (e, mu) = cu();
    let scan = |label: &str, mu: &[f64], foil: &[f64]| {
        let mut g = XasGroup::from_mu(label, e.clone(), mu.to_vec());
        g.reference = Some(Reference {
            mu: foil.to_vec(),
            e0: None,
            athena: None,
        });
        g
    };
    let merge = |other: &XasGroup| {
        let good = scan("good", &mu, &mu);
        merge_groups(&[&good, other], MergeSpace::Mu, MergeWeight::Importance)
    };
    for bad in [f64::NAN, f64::INFINITY] {
        let mut gap = mu.clone();
        gap[300] = bad;
        let gaps = |y: &[f64]| y.iter().filter(|v| !v.is_finite()).count();
        for (own, foil, points, want) in [
            (&gap, &mu, e.len() - 2, (0, 0)),
            (&mu, &gap, e.len() - 1, (0, 1)),
        ] {
            let m = merge(&scan("gap", own, foil)).unwrap();
            assert!(m.foils_left_out.is_empty());
            let foil = m.group.reference.unwrap().mu;
            assert_eq!((m.group.mu.len(), foil.len()), (points, points));
            assert_eq!((gaps(&m.group.mu), gaps(&foil)), want);
        }
        let dead = vec![bad; e.len()];
        let refused = merge(&scan("dead", &dead, &mu)).unwrap_err();
        assert_eq!(refused.to_string(), "'dead' has no μ(E)");
        let mut nowhere = scan("nowhere", &mu, &mu);
        nowhere.energy[300] = bad;
        let refused = merge(&nowhere).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "'nowhere': energy[300] must be a finite number"
        );
    }
}

/// A point beside a missing one keeps its value wherever a spectrum is read
/// off at its own energies, as numpy's interp has it: only the missing one is
/// lost.
#[test]
fn a_missing_point_costs_no_neighbour_its_value() {
    let (e, mu) = cu();
    let dead = 300;
    let mut gap = mu.clone();
    gap[dead] = f64::NAN;
    let missing = |v: &[f64]| -> Vec<usize> { (0..v.len()).filter(|&i| v[i].is_nan()).collect() };

    assert_eq!(missing(&interp_linear(&e, &e, &gap)), [dead]);

    let scan = |mu: &[f64]| XasGroup::from_mu("scan", e.clone(), mu.to_vec());
    let whole = scan(&mu);
    let diff = difference(&whole, &scan(&gap), DiffForm::Mu, 1.0, false).unwrap();
    assert_eq!(diff.energy[missing(&diff.diff)[0]], e[dead]);
    assert_eq!(missing(&diff.diff).len(), 1);

    let last = e.len() - 1;
    let mut end = mu.clone();
    end[last - 1] = f64::NAN;
    let diff = difference(&whole, &scan(&end), DiffForm::Mu, 1.0, false).unwrap();
    assert_eq!(missing(&diff.diff), [last - 1]);

    // A grid of 5 eV on points 5 eV apart: each new point is a point.
    let e: Vec<f64> = (0..200).map(|i| 8800.0 + 5.0 * f64::from(i)).collect();
    let mut mu: Vec<f64> = e.iter().map(|e| e * 1e-3).collect();
    mu[10] = f64::NAN;
    let p = RebinParams {
        pre1: Some(-150.0),
        pre2: -30.0,
        pre_step: 5.0,
        ..RebinParams::new(8980.0)
    };
    let rebinned = rebin_xafs(&e, &mu, &p).unwrap();
    let of = rebinned.energy.iter().position(|v| *v == e[10]).unwrap();
    assert_eq!(missing(&rebinned.mu), [of]);
    let spread = &rebinned.delta_mu;
    assert_eq!((spread[of - 1], spread[of + 1]), (0.0, 0.0), "larch's");
}

#[test]
fn aligns_as_athena_does() {
    let r = reference("ref_align.txt");
    let (e, mu) = cu();
    let de: Vec<f64> = e.iter().map(|v| v - 2.25).collect();
    let dmu: Vec<f64> = mu
        .iter()
        .enumerate()
        .map(|(i, m)| 0.83 * m + 0.01 + 0.002 * (0.9 * i as f64).sin())
        .collect();
    let plain = AlignFit {
        range: ALIGN_RANGE,
        smooth: false,
    };
    let short = AlignFit {
        range: (-20.0, 10.0),
        smooth: true,
    };
    for (case, fit) in [
        ("", plain),
        ("_smooth", AlignFit::default()),
        ("_short", short),
    ] {
        let a = align_spectra(
            Spectrum {
                energy: &e,
                mu: &mu,
                e0: r["e0_std"][0],
            },
            Spectrum {
                energy: &de,
                mu: &dmu,
                e0: r["e0_dat"][0],
            },
            &fit,
        )
        .unwrap();
        let want = |name: &str| r[&format!("{name}{case}")][0];
        assert!((a.shift - want("esh")).abs() < 1e-6, "{case}: {a:?}");
        assert!((a.scale - want("scale")).abs() < 1e-6, "{case}: {a:?}");
        let d = a.delta_shift.unwrap();
        assert!((d - want("delta_esh")).abs() < 1e-3 * d, "{case}: {a:?}");
    }
}

/// Nothing but rounding is left of a scan on itself to tell the noise by.
#[test]
fn a_scan_aligned_with_itself_has_no_uncertainty() {
    let (energy, mu) = cu();
    for (off, smooth) in [(0.0, false), (0.0, true), (-1.7, false), (-1.7, true)] {
        let moved: Vec<f64> = energy.iter().map(|e| e + off).collect();
        let at = |energy, e0| Spectrum {
            energy,
            mu: &mu,
            e0,
        };
        let range = ALIGN_RANGE;
        let fit = AlignFit { range, smooth };
        let a = align_spectra(at(&energy, 8979.0), at(&moved, 8979.0 + off), &fit).unwrap();
        assert!((a.shift + off).abs() < 1e-6, "{}", a.shift);
        assert_eq!(a.delta_shift, None, "{off} {smooth}");
    }
}

#[test]
fn finds_white_lines_as_athena_does() {
    let r = reference("ref_whiteline.txt");
    for case in ["cu", "peak"] {
        let get = |k: &str| &r[&format!("{case}.{k}")];
        let wl = white_line(get("energy"), get("mu"), get("flat"), get("e0")[0])
            .unwrap()
            .unwrap();
        assert!((wl - get("wl")[0]).abs() < 1e-9, "{case}: {wl}");
    }
}

/// Each way of setting E0 from larch's, as Demeter starts from the E0 a
/// group has.
#[test]
fn sets_e0_as_athena_does() {
    let r = reference("ref_athena_e0.txt");
    let w = reference("ref_whiteline.txt");
    let params = feffit::xasdata::batch::ReduceParams {
        pre: feffit::xasproc::PreEdgeParams::default(),
        autobk: feffit::xasproc::AutobkParams::default(),
        ft: feffit::xasdata::FtParams::default(),
        xftr: feffit::xasdata::XftrParams::default(),
    };
    for case in ["cu", "peak"] {
        let key = |k: &str| format!("{case}.{k}");
        let mut g = XasGroup::from_mu(case, w[&key("energy")].clone(), w[&key("mu")].clone());
        feffit::xasdata::normalize(&mut g, &params.pre).unwrap();
        assert_eq!(g.e0, Some(r[&key("e0")][0]), "{case}");
        let by = |m| e0_by(&g, m, &params).unwrap().e0;
        for f in ["0.5", "0.3", "1"] {
            let e0 = by(E0Method::Fraction(f.parse().unwrap()));
            let want = r[&key(&format!("fraction.{f}"))][0];
            assert!((e0 - want).abs() < 1e-9, "{case} {f}: {e0} {want}");
        }
        let e0 = by(E0Method::ZeroCrossing);
        assert!((e0 - r[&key("zero")][0]).abs() < 1e-9, "{case}: {e0}");
        assert_eq!(by(E0Method::Default), r[&key("e0")][0]);
        let wl = by(E0Method::WhiteLine);
        assert!((wl - w[&key("wl")][0]).abs() < 1e-9, "{case}: {wl}");
    }
}

/// Each normalization of the fraction method moves E0, and E0 the ranges of the
/// next: over a wavy scan the last may still move it.
#[test]
fn an_e0_by_a_fraction_says_that_it_did_not_settle() {
    let p = ReduceParams::default();
    for (wave, at, last) in [
        (0.0, 0.0, None),
        (0.05, 2.35, None),
        (0.2, 1.95, Some("0.03")),
        (1.0, 1.15, Some("0.12")),
    ] {
        let x = (-13..27).map(|j| 5.0 * f64::from(j));
        let mu = |x: f64| 1.0 / (1.0 + (at - x).exp()) + wave * (x / 50.0).sin();
        let mu = x.clone().map(|x| (mu(x) * 1e3).round() / 1e3).collect();
        let mut g = XasGroup::from_mu("g", x.map(|x| 9000.0 + x).collect(), mu);
        Stages::Normalize.run(&mut g, &p).unwrap();
        for method in [E0Method::Default, E0Method::ZeroCrossing] {
            assert_eq!(e0_by(&g, method, &p).unwrap().note(), None);
        }
        let by = set_e0(&mut g, E0Method::Fraction(0.5), &p).unwrap();
        assert_eq!(g.e0, Some(by.e0));
        let want = last.map(|last| {
            format!(
                "the E0 at that fraction of the edge step did not settle in \
                 5 normalizations: the last moved it by {last} eV"
            )
        });
        assert_eq!(by.note(), want, "{wave}: {by:?}");
    }
}

/// A shift leaves the E0 set for a group where it is, as Athena's does, and the
/// group tells so until E0 is set again. One read from a project tells it too,
/// but of half the step: that moves with the pre-edge range, which a project
/// has as it was about the E0 from before.
#[test]
fn an_e0_from_before_a_shift_is_told() {
    let (mut energy, mut mu) = cu();
    energy.retain(|e| *e < 9430.0);
    mu.truncate(energy.len());
    let p = ReduceParams::default();
    let shifted = |g: &XasGroup, by: f64| {
        let mut g = g.clone();
        shift_group(&mut g, by, None, &p).unwrap();
        g
    };
    let read = |g: &XasGroup, shift: Option<f64>| {
        let mut project = AthenaProject::from_groups([g], &p, "test").project;
        if let Some(shift) = shift {
            project.records[0].set_arg("bkg_eshift", shift);
        }
        project.to_groups(&p).groups.remove(0).group
    };
    let cu = XasGroup::from_mu("cu", energy, mu);
    assert_eq!(shifted(&cu, 5.0).e0_note(), None, "none set");
    for method in [
        E0Method::Default,
        E0Method::Fraction(0.5),
        E0Method::ZeroCrossing,
        E0Method::WhiteLine,
    ] {
        let mut g = cu.clone();
        let set = set_e0(&mut g, method, &p).unwrap().e0;
        assert_eq!(g.e0_note(), None, "{method:?}: not shifted");
        for shift in [-40.0, -1.0, 0.6, 5.0] {
            let case = format!("{method:?}, {shift} eV");
            let mut g = shifted(&g, shift);
            let found = find_e0(&g.energy, &g.mu).unwrap();
            let want = format!(
                "E0 {set:.2} eV is from before its energy shift of {shift:.2} eV: \
                 the edge is now found at {found:.2} eV, set E0 again"
            );
            assert_eq!(g.e0_note().as_ref(), Some(&want), "{case}");
            if method != E0Method::Fraction(0.5) {
                assert_eq!(read(&g, None).e0_note(), Some(want), "{case}: read");
            }
            assert_eq!(read(&g, Some(0.0)).e0_note(), None, "{case}: no shift");
            for method in [E0Method::Default, method] {
                set_e0(&mut g, method, &p).unwrap();
                assert_eq!(g.e0_note(), None, "{case}: set again by {method:?}");
            }
        }
    }

    let mut g = cu;
    set_e0(&mut g, E0Method::Default, &p).unwrap();
    let note = shifted(&g, 0.4).e0_note();
    assert_eq!(note, None, "less than scans of one sample differ by");
    let note = shifted(&g, 200.0).e0_note().unwrap();
    assert!(note.contains(" is outside its energies: "), "{note}");
}

/// A group made of one whose E0 is from before its energy shift is computed at
/// that E0 on energies that are the shifted ones, and tells so: also when it is
/// saved and read again, until its E0 is another or it is moved back. Of an E0
/// outside the data it was made of, which it did not take, it tells nothing.
#[test]
fn a_made_group_tells_the_e0_it_took_from_before_a_shift() {
    let p = ReduceParams::default();
    let (mut energy, mut mu) = cu();
    energy.retain(|e| *e < 9430.0);
    mu.truncate(energy.len());
    let computed = |label: &str, moved: f64, shift: f64| {
        let e = energy.iter().map(|e| e + moved).collect();
        let mut g = XasGroup::from_mu(label, e, mu.clone());
        g.reference = Some(Reference {
            mu: mu.clone(),
            e0: Some(find_e0(&g.energy, &mu).unwrap()),
            athena: None,
        });
        Stages::Background.run(&mut g, &p).unwrap();
        set_e0(&mut g, E0Method::Default, &p).unwrap();
        apply_alignment(&mut g, shift, None, &p).unwrap();
        g
    };
    let made = |how: How, of: &[&XasGroup]| {
        let less = |y: &[f64]| y.iter().map(|v| 0.9 * v).collect::<Vec<_>>();
        let mut g = match how {
            How::Merge(space) => {
                merge_groups(of, space, MergeWeight::Importance)
                    .unwrap()
                    .group
            }
            How::Rebin => rebin_group(of[0], &RebinGrid::default()).unwrap(),
            How::CorrectedChi => {
                let (k, chi) = (of[0].k.clone().unwrap(), of[0].chi.as_ref().unwrap());
                XasGroup::made(of[0], &[], how, "made", k, less(chi))
            }
            How::Difference(_) | How::CorrectedMu => {
                let (e, y) = (of[0].energy.clone(), less(&of[0].mu));
                XasGroup::made(of[0], &of[1..], how, "made", e, y)
            }
        };
        compute_like(&mut g, of[0], how, &p).unwrap();
        g
    };
    let project = |g: &XasGroup, e0: Option<f64>| {
        let mut project = AthenaProject::from_groups([g], &p, "test").project;
        if let Some(e0) = e0 {
            project.records[0].set_arg("bkg_e0", e0);
        }
        let read = AthenaProject::parse(&project.to_text()).unwrap();
        let mut read = read.to_groups(&p).reduce(|| {}).groups;
        read.remove(0).0
    };
    let session = |g: &XasGroup| -> XasGroup {
        serde_json::from_str(&serde_json::to_string(g).unwrap()).unwrap()
    };

    let (cu, high) = (
        computed("cu", 0.0, 0.0),
        computed("Cu's \"높은\"", 2.0, -2.0),
    );
    let set = high.e0.unwrap();
    let left = |whose: &str, shift: f64| {
        format!(
            "E0 {set:.2} eV{whose} is from before its energy shift of {shift:.2} eV: \
             the edge is now found at {:.2} eV",
            set + shift
        )
    };
    let taken = |shift| left(", taken from Cu's \"높은\",", shift) + ", set E0 again";
    let of_chi =
        left(", of Cu's \"높은\",", -2.0) + ", set it again there and make this χ(k) again";
    assert_eq!(high.e0_note(), Some(left("", -2.0) + ", set E0 again"));
    let foil = AlignWith::Reference;
    let calibrate = ", calibrate by the foil from there";
    let mut outside = cu.clone();
    let mut set_outside = p.clone();
    set_outside.pre.e0 = Some(5000.0);
    Stages::Background.run(&mut outside, &set_outside).unwrap();
    assert!(
        outside
            .e0_note()
            .unwrap()
            .contains(" is outside its energies: ")
    );
    let of_foil = format!("the foil's {}{calibrate}", left("", -2.0));
    assert_eq!(foil.e0_note(&high), Some(of_foil));
    let foil_taken = format!(
        "the foil's {}{calibrate}",
        left(", taken from Cu's \"높은\",", -2.0)
    );

    let hows = [
        How::Merge(MergeSpace::Mu),
        How::Merge(MergeSpace::Norm),
        How::Merge(MergeSpace::Chi),
        How::Rebin,
        How::Difference(DiffForm::Mu),
        How::Difference(DiffForm::Norm),
        How::CorrectedMu,
        How::CorrectedChi,
    ];
    for how in hows {
        let whole = made(how, &[&cu, &cu]);
        assert_eq!(whole.e0_note(), None, "{how:?} of cu");
        assert_eq!(foil.e0_note(&whole), None, "{how:?} of cu");
        assert!(!whole.tells_e0_of(&cu), "{how:?} of cu");
        let whole = made(how, &[&outside, &cu]);
        assert_eq!(whole.e0_note(), None, "{how:?} of an E0 outside");
        assert!(!whole.tells_e0_of(&outside), "{how:?} of an E0 outside");
        let mut g = made(how, &[&high, &cu]);
        let (note, of_foil) = match how {
            How::Rebin => (None, Some(&foil_taken)),
            How::Merge(MergeSpace::Chi) | How::CorrectedChi => (Some(of_chi.clone()), None),
            How::Merge(_) => (Some(taken(-2.0)), Some(&foil_taken)),
            _ => (Some(taken(-2.0)), None),
        };
        for (what, g) in [
            ("made", &g),
            ("from a session", &session(&g)),
            ("from a project", &project(&g, None)),
        ] {
            assert_eq!(g.e0_note(), note, "{how:?}, {what}");
            assert_eq!(foil.e0_note(g).as_ref(), of_foil, "{how:?}, {what}");
            assert_eq!(g.tells_e0_of(&high), note.is_some(), "{how:?}, {what}");
        }
        if g.mu.is_empty() || note.is_none() {
            continue;
        }
        let read = project(&g, Some(set - 2.0));
        assert_eq!(read.e0_note(), None, "{how:?}: another E0 in the file");
        let again = made(How::CorrectedMu, &[&g]);
        assert_eq!(again.e0_note(), note, "{how:?}, and one made of it");
        shift_group(&mut g, 1.0, None, &p).unwrap();
        assert_eq!(g.e0_note(), Some(taken(-1.0)), "{how:?}: moved");
        assert_eq!(project(&g, None).e0_note(), Some(taken(-1.0)), "{how:?}");
        let mut back = g.clone();
        shift_group(&mut back, 1.0, None, &p).unwrap();
        assert_eq!(back.e0_note(), None, "{how:?}: moved back");
        set_e0(&mut g, E0Method::Tabulated(set - 1.0), &p).unwrap();
        assert_eq!(g.e0_note(), None, "{how:?}: set again");
        assert!(!g.tells_e0_of(&high), "{how:?}: set again");
    }

    let of_second = made(How::Merge(MergeSpace::Chi), &[&cu, &high]);
    assert_eq!(of_second.e0_note(), Some(of_chi));
    let of_second = made(How::Merge(MergeSpace::Mu), &[&cu, &high]);
    assert_eq!(of_second.e0_note(), None, "computed at the first scan's E0");
    assert!(!of_second.tells_e0_of(&high));
    let of_both = made(How::Merge(MergeSpace::Chi), &[&outside, &high]);
    assert!(of_both.tells_e0_of(&high) && !of_both.tells_e0_of(&outside));

    // Of the points above the edge alone, whose E0 it did not take either.
    let n = high.energy.iter().position(|e| *e > set + 5.0).unwrap();
    let (e, y) = (high.energy[n..].to_vec(), high.mu[n..].to_vec());
    let mut above = XasGroup::made(&high, &[], How::CorrectedMu, "above", e, y);
    compute_like(&mut above, &high, How::CorrectedMu, &p).unwrap();
    assert!(
        above
            .e0_note()
            .unwrap()
            .contains(" is outside its energies: ")
    );
    assert!(!above.tells_e0_of(&high));
}

/// A made group and its foil tell of an E0 from before a shift once saved and
/// read, whatever the digits of that E0: some above 9007 eV take 17.
#[test]
fn an_e0_of_all_digits_is_told_of_once_read() {
    let p = ReduceParams::default();
    let (mut energy, mut mu) = cu();
    energy.retain(|e| *e < 9430.0);
    mu.truncate(energy.len());
    let scan = |label: &str, moved: f64, method: E0Method| {
        let e: Vec<f64> = energy.iter().map(|e| e + moved).collect();
        let foil = XasGroup::from_mu("foil", e.clone(), mu.clone());
        let mut g = XasGroup::from_mu(label, e, mu.clone());
        g.reference = Some(Reference {
            mu: mu.clone(),
            e0: Some(e0_by(&foil, method, &p).unwrap().e0),
            athena: None,
        });
        Stages::Normalize.run(&mut g, &p).unwrap();
        set_e0(&mut g, method, &p).unwrap();
        g
    };
    let notes = |g: &XasGroup| [AlignWith::Mu, AlignWith::Reference].map(|with| with.e0_note(g));
    let mut lost = Vec::new();
    for (edge, at) in [
        ("Zn K", 9659.0),
        ("Pt L3", 11564.0),
        ("Se K", 12658.0),
        ("Pb L3", 13035.0),
    ] {
        for method in [
            E0Method::Default,
            E0Method::Fraction(0.5),
            E0Method::ZeroCrossing,
            E0Method::WhiteLine,
        ] {
            for i in 0..2 {
                let moved = at - 8979.0 + 0.37 * f64::from(i);
                let mut before = scan("before", moved, method);
                apply_alignment(&mut before, -5.0, None, &p).unwrap();
                let after = scan("after", moved - 5.0, method);
                let how = How::Merge(MergeSpace::Mu);
                let merged =
                    merge_groups(&[&before, &after], MergeSpace::Mu, MergeWeight::Importance);
                let mut g = merged.unwrap().group;
                compute_like(&mut g, &before, how, &p).unwrap();
                let told = notes(&g);
                assert!(
                    told.iter().all(Option::is_some),
                    "{edge}, {method:?}: {told:?}"
                );

                let text = AthenaProject::from_groups([&g], &p, "test")
                    .project
                    .to_text();
                let read = AthenaProject::parse(&text).unwrap();
                let read = read.to_groups(&p).reduce(|| {}).groups.remove(0).0;
                if notes(&read) != told || read.e0_before_shift != g.e0_before_shift {
                    lost.push(format!("{edge}, {method:?}, {i}: {:?}", notes(&read)));
                }
            }
        }
    }
    assert!(
        lost.is_empty(),
        "{} of 32:\n{}",
        lost.len(),
        lost.join("\n")
    );
}

fn f_std(e: f64) -> f64 {
    0.5 + ((e - 8980.0) / 3.0).atan() / std::f64::consts::PI
        + 0.10 * (-((e - 8992.0) / 4.0).powi(2)).exp()
}

fn f_dat(e: f64) -> f64 {
    0.5 + ((e - 8980.5) / 3.0).atan() / std::f64::consts::PI
        + 0.16 * (-((e - 8993.0) / 4.0).powi(2)).exp()
}

#[test]
fn takes_differences_and_their_areas_as_athena_does() {
    let r = reference("ref_diff.txt");
    let xs: Vec<f64> = (0..401).map(|i| 8900.0 + 0.5 * i as f64).collect();
    let xd: Vec<f64> = (0..450).map(|i| 8899.8 + 0.45 * i as f64).collect();
    let group = |x: &[f64], f: fn(f64) -> f64| {
        let y: Vec<f64> = x.iter().map(|&v| f(v)).collect();
        let mut g = XasGroup::from_mu("g", x.to_vec(), y.clone());
        g.norm = Some(y);
        g
    };
    let (standard, data) = (group(&xs, f_std), group(&xd, f_dat));
    for (name, mult, invert) in [("plain", 1.0, false), ("scaled_inverted", 0.9, true)] {
        let diff = difference(&standard, &data, DiffForm::Norm, mult, invert).unwrap();
        assert_close(name, &diff.diff, &r[&format!("{name}.diff")], 1e-12);
        assert_eq!((&diff.energy, diff.cut), (&xs, None));
        let area = spline_area(&xs, &diff.diff, 8960.0, 9010.0).unwrap();
        let want = r[&format!("{name}.area")][0];
        assert!((area - want).abs() < 1e-12, "{name} area {area} vs {want}");
    }
}

/// The area under a curve times c is c times the area: to rounding where the
/// curve stays below 1, and to Athena's stop, a change of 1e-5, above.
#[test]
fn an_area_is_as_good_in_any_unit() {
    let r = reference("ref_diff.txt");
    let xs: Vec<f64> = (0..401).map(|i| 8900.0 + 0.5 * f64::from(i)).collect();
    let smooth = xs.iter().map(|x| (-((x - 8980.0) / 20.0).powi(2)).exp());
    let smooth: Vec<f64> = smooth.collect();
    let curves = [
        ("plain", &r["plain.diff"]),
        ("scaled_inverted", &r["scaled_inverted.diff"]),
        ("smooth", &smooth),
    ];
    let mut wrong = Vec::new();
    for (name, y) in curves {
        for (lo, hi) in [(8960.0, 9010.0), (9010.0, 8960.0), (8979.1, 8979.4)] {
            let area = |c: f64| {
                let y: Vec<f64> = y.iter().map(|y| c * y).collect();
                spline_area(&xs, &y, lo, hi).unwrap() / c
            };
            let whole = area(1.0);
            for n in -12..=6 {
                let off = area(10f64.powi(n)) / whole - 1.0;
                if off.abs() > if n > 0 { 1e-6 } else { 1e-12 } {
                    wrong.push(format!("{name}, {lo} to {hi}, times 1e{n}: {off:.1e} off"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Where only one of two spectra was measured they have no difference, and a
/// difference no area; the range used and the one that ends there are told.
#[test]
fn a_difference_keeps_to_what_both_spectra_cover() {
    let group = |label: &str, from: i32, to: i32| {
        let e: Vec<f64> = (from..=to).map(f64::from).collect();
        let mu = e.iter().map(|&e| f_std(e)).collect();
        XasGroup::from_mu(label, e, mu)
    };
    let of = |s: (i32, i32), d: (i32, i32)| {
        let (standard, data) = (group("s", s.0, s.1), group("d", d.0, d.1));
        let form = DiffForm::Mu;
        difference(&standard, &data, form, 1.0, false).map_err(|e| e.to_string())
    };
    for (s, d, range, cut) in [
        ((8900, 9100), (8900, 9100), (8900, 9100), None),
        ((8900, 9000), (8850, 9100), (8900, 9000), None),
        (
            (8900, 9100),
            (8880, 9000),
            (8900, 9000),
            Some("E range used [8900.0, 9000.0] eV: 'd' was measured from 8880.0 to 9000.0 eV"),
        ),
        (
            (8900, 9100),
            (8950, 9200),
            (8950, 9100),
            Some("E range used [8950.0, 9100.0] eV: 'd' was measured from 8950.0 to 9200.0 eV"),
        ),
    ] {
        let made = of(s, d).unwrap();
        let want: Vec<f64> = (range.0..=range.1).map(f64::from).collect();
        assert_eq!((made.energy, made.cut.as_deref()), (want, cut));
        assert!(made.diff.iter().all(|v| v.abs() < 1e-12));
    }
    assert_eq!(
        of((8900, 9000), (9001, 9100)),
        Err(
            "no energy of 's', 8900.0 to 9000.0 eV, was measured in both: \
             'd' was measured from 9001.0 to 9100.0 eV"
                .to_owned()
        )
    );

    let x: Vec<f64> = (0..=10).map(f64::from).collect();
    let area = |lo, hi| spline_area(&x, &[1.0; 11], lo, hi).map_err(|e| e.to_string());
    assert!((area(0.0, 10.0).unwrap() - 10.0).abs() < 1e-12);
    assert!((area(10.0, 0.0).unwrap() + 10.0).abs() < 1e-12);
    for (lo, hi, end) in [
        (-0.1, 5.0, "lo, -0.10"),
        (5.0, 10.1, "hi, 10.10"),
        (10.1, 5.0, "lo, 10.10"),
    ] {
        let why = format!("the area's {end} eV, is not in the difference, 0.00 to 10.00 eV");
        assert_eq!(area(lo, hi), Err(why));
    }
}

/// What a tool says of a curve with a point that is no number, where that
/// point is in all of its answer.
#[test]
fn a_tool_names_the_point_a_curve_misses() {
    let r = reference("ref_diff.txt");
    let xs: Vec<f64> = (0..401).map(|i| 8900.0 + 0.5 * i as f64).collect();
    let mut diff = r["plain.diff"].clone();
    diff[100] = f64::NAN;
    let area = spline_area(&xs, &diff, 8960.0, 9010.0).unwrap_err();
    assert_eq!(area.to_string(), "y at x 8950 must be a finite number");
    let area = spline_area(&xs, &diff[1..], 8960.0, 9010.0).unwrap_err();
    assert_eq!(
        area.to_string(),
        "y must be as long as the array it goes with"
    );

    let cu = [("Cu".to_owned(), 1.0)];
    let k: Vec<f64> = (1..200).map(|i| 0.05 * i as f64).collect();
    let mut chi: Vec<f64> = k.iter().map(|k| (4.0 * k).sin() / k).collect();
    chi[99] = f64::INFINITY;
    let t = Elam(xraydb::XrayDb::new());
    let s = || Sample {
        formula: &cu,
        absorber: "Cu",
        edge: "K",
        angle_in: 45.0,
        angle_out: 45.0,
    };
    for (tool, refused) in [
        ("booth", booth(&t, s(), &k, &chi, 8.94, 1e5).err()),
        ("troger", troger(&t, s(), &k, &chi).err()),
        ("atoms", atoms(&t, s(), &k, &chi).err()),
    ] {
        assert_eq!(
            refused.expect(tool).to_string(),
            "χ(k) at k 5 must be a finite number",
            "{tool}"
        );
    }

    let r = reference("ref_logratio.txt");
    let mut re = r["std.chiq_re"].clone();
    re[0] = f64::NAN;
    let lr = |re: &[f64]| {
        let (std_im, dat_re, dat_im) = (&r["std.chiq_im"], &r["dat.chiq_re"], &r["dat.chiq_im"]);
        let (standard, data) = (
            ChiQ { re, im: std_im },
            ChiQ {
                re: dat_re,
                im: dat_im,
            },
        );
        log_ratio(&r["q"], standard, data, 4.0, 12.0, 0)
    };
    assert_eq!(
        lr(&re).unwrap_err().to_string(),
        "standard.re at q 0 must be a finite number"
    );
}

/// An alignment compares the energies both scans were measured at. Going on
/// along the data's last two points it was up to 0.6 eV off here.
#[test]
fn an_alignment_ends_where_the_data_end() {
    let (e, mu) = cu();
    let e0 = 8977.58;
    let shift = |from: f64, to: f64, smooth: bool| {
        // The scan on energies of its own, 3 eV low, its edge read 0.8 eV off.
        let points = e.windows(2).zip(mu.windows(2)).map(|(e, mu)| {
            let at = |v: &[f64]| 0.63 * v[0] + 0.37 * v[1];
            (at(e), 0.9 * at(mu) + 2e-4 * (at(e) - e0))
        });
        let measured = points.filter(|(e, _)| (from..=to).contains(&(e - e0)));
        let (de, dmu): (Vec<f64>, Vec<f64>) = measured.map(|(e, mu)| (e - 3.0, mu)).unzip();
        let standard = Spectrum {
            energy: &e,
            mu: &mu,
            e0,
        };
        let data = Spectrum {
            energy: &de,
            mu: &dmu,
            e0: e0 - 2.2,
        };
        let range = ALIGN_RANGE;
        align_spectra(standard, data, &AlignFit { range, smooth }).map(|a| a.shift)
    };
    for smooth in [true, false] {
        for (from, to) in [
            (-100.0, 200.0),
            (-100.0, 30.0),
            (-100.0, 20.0),
            (-100.0, 10.0),
            (-10.0, 200.0),
            (-5.0, 200.0),
        ] {
            let found = shift(from, to, smooth).unwrap();
            assert!((found - 3.0).abs() < 0.03, "{from} to {to}: {found}");
        }
        let why = shift(-100.0, -30.0, smooth).unwrap_err().to_string();
        assert_eq!(
            why,
            "the data, 8877.08135 to 8944.3152 eV, shifted by +2.2 eV, reach fewer \
             than 2 points of the alignment range about the standard's E0"
        );
    }
}

/// What an alignment compares is what the scans cover at the shift it finds,
/// whatever E0 it started from. Cut at the start, the scan that ends 20 eV
/// past the edge was 0.03 eV off, and its range was told short.
#[test]
fn an_alignment_compares_what_its_shift_brings_into_range() {
    let (e, mu) = cu();
    let e0 = 8977.58;
    let standard = Spectrum {
        energy: &e,
        mu: &mu,
        e0,
    };
    for (from, to, used) in [
        (-100.0, 30.0, "[-20.3, 29.5]"),
        (-100.0, 20.0, "[-20.3, 19.8]"),
        (-10.0, 200.0, "[-9.7, 47.9]"),
    ] {
        // The scan 3 eV high, on energies of its own.
        let points = e.windows(2).zip(mu.windows(2)).map(|(e, mu)| {
            let at = |v: &[f64]| 0.63 * v[0] + 0.37 * v[1];
            (at(e), at(mu))
        });
        let measured = points.filter(|(e, _)| (from..=to).contains(&(e - e0)));
        let (de, dmu): (Vec<f64>, Vec<f64>) = measured.map(|(e, mu)| (e + 3.0, mu)).unzip();
        let read = |off: f64| {
            let data = Spectrum {
                energy: &de,
                mu: &dmu,
                e0: e0 + 3.0 + off,
            };
            align_spectra(standard, data, &AlignFit::default()).unwrap()
        };
        let right = read(0.0);
        for off in [-4.0, 5.0] {
            let found = read(off);
            assert!((found.shift - right.shift).abs() < 1e-3, "{off}: {found:?}");
            assert_eq!(found.cut, right.cut);
        }
        assert!((right.shift + 3.0).abs() < 0.03, "{right:?}");
        let cut = right.cut.unwrap();
        assert!(cut.contains(used), "{from} to {to}: {cut}");
    }
}

/// The derivatives of these two, a step of 1 eV apart, meet at whole eV, where
/// the misfit has a kink that the search circles until its limit.
#[test]
fn an_alignment_says_that_it_gave_up() {
    let energy: Vec<f64> = (0..33).map(|i| 8989.0 + f64::from(i)).collect();
    let edge = |at: f64, width: f64, tilt: f64| -> Vec<f64> {
        let mu = |e: &f64| {
            let x = e - 9000.0;
            let mu = 1.0 / (1.0 + (-(x - at) / width).exp()) + tilt * x;
            (mu * 1e3).round() / 1e3
        };
        energy.iter().map(mu).collect()
    };
    let standard = edge(-2.5, 1.9, -0.01);
    let fit = AlignFit {
        smooth: false,
        ..AlignFit::default()
    };
    let to = |mu: &[f64]| {
        let of = |mu| Spectrum {
            energy: &energy,
            mu,
            e0: 9000.0,
        };
        align_spectra(of(&standard), of(mu), &fit).unwrap()
    };
    let gave_up = to(&edge(-5.4, 7.9, 0.02));
    assert!((gave_up.shift + 2.0).abs() < 0.01, "{gave_up:?}");
    assert_eq!(gave_up.delta_shift, None);
    let notes = gave_up.notes();
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert_eq!(Some(&notes[0]), gave_up.cut.as_ref());
    let said = "the search for the shift gave up after ";
    assert!(notes[1].starts_with(said), "{notes:?}");

    let settled = to(&edge(-3.6, 1.9, 0.02));
    assert_eq!(settled.notes(), Vec::from_iter(settled.cut.clone()));
}

/// An E0 that is set stays where it is when its energies are shifted. Taken
/// for the edge they have now, it sent a scan 10 eV high, once aligned, 10.8
/// eV on, and one 40 eV high out of the range.
#[test]
fn a_scan_aligned_stays_there_when_aligned_again() {
    let (e, mu) = cu();
    let near = e.iter().filter(|e| **e < 9300.0).count();
    let (e, mu) = (&e[..near], &mu[..near]);
    let e0 = 8977.58;
    let params = ReduceParams::default();
    let scan = |high: f64| {
        // On energies of its own.
        let points = e.windows(2).zip(mu.windows(2)).map(|(e, mu)| {
            let at = |v: &[f64]| 0.63 * v[0] + 0.37 * v[1];
            (at(e) + high, at(mu))
        });
        let (energy, mu): (Vec<f64>, Vec<f64>) = points.unzip();
        let mut g = XasGroup::from_mu("scan", energy, mu);
        g.reference = Some(Reference {
            mu: g.mu.iter().map(|mu| 0.4 * mu).collect(),
            e0: Some(e0 + high),
            athena: None,
        });
        let mut settings = params.clone();
        settings.pre.e0 = Some(e0 + high);
        Stages::Background.run(&mut g, &settings).unwrap();
        g
    };
    let standard = scan(0.0);
    let saved = |g: &XasGroup| {
        let project = AthenaProject::from_groups([g], &params, "test").project;
        project.to_groups(&params).groups.remove(0).group
    };
    for with in [AlignWith::Mu, AlignWith::Reference] {
        for off in [2.0, 5.0, 10.0, 20.0, 40.0] {
            for high in [off, -off] {
                let mut data = scan(high);
                for smooth in [true, false] {
                    let range = ALIGN_RANGE;
                    let fit = AlignFit { range, smooth };
                    let shift = |data: &XasGroup| {
                        let found = align_groups(&standard, data, with, &fit);
                        found.unwrap().shift
                    };
                    if smooth {
                        let first = shift(&data);
                        assert!((first + high).abs() < 0.01, "{with:?} {high}: {first}");
                        apply_alignment(&mut data, first, None, &params).unwrap();
                        assert_eq!(data.e0, Some(e0 + high));
                    }
                    for (read, data) in [("", &data), (" from its project", &saved(&data))] {
                        let again = shift(data);
                        let said = format!("{with:?} {high}{read}: {again} eV again");
                        assert!(again.abs() < 0.01, "{said}");
                    }
                }
            }
        }
    }
}

/// A foil with no value at the ends of its group's energies aligns by the
/// points it has, and the plot shows its derivative at each of them.
#[test]
fn a_foil_aligns_over_the_energies_it_was_measured_at() {
    let (e, mu) = cu();
    let e0 = 8977.58;
    let foil = |low: f64, from: f64, to: f64| {
        let mut g = XasGroup::from_mu("scan", e.iter().map(|e| e - low).collect(), mu.clone());
        let measured = |e: &f64| (from..=to).contains(&(e - e0));
        let part = e.iter().zip(&mu);
        let mu = part.map(|(e, mu)| if measured(e) { *mu } else { f64::NAN });
        g.reference = Some(Reference {
            mu: mu.collect(),
            e0: Some(e0 - low),
            athena: None,
        });
        g
    };
    let whole = foil(0.0, -200.0, 1000.0);
    for smooth in [true, false] {
        let range = ALIGN_RANGE;
        let fit = AlignFit { range, smooth };
        let align = |standard: &XasGroup, data: &XasGroup| {
            align_groups(standard, data, AlignWith::Reference, &fit).unwrap()
        };
        for (from, to, end, begin) in [
            (-200.0, 12.0, true, false),
            (-8.0, 1000.0, false, true),
            (-8.0, 12.0, true, true),
        ] {
            for (found, who) in [
                (align(&whole, &foil(3.0, from, to)), "the data"),
                (align(&foil(-3.0, from, to), &whole), "the standard"),
            ] {
                assert!(
                    (found.shift - 3.0).abs() < 0.03,
                    "{from} to {to}: {found:?}"
                );
                let cut = found.cut.unwrap();
                assert_eq!(cut.contains(&format!("{who} end")), end, "{cut}");
                assert_eq!(cut.contains(&format!("{who} begin")), begin, "{cut}");
            }
        }
        let part = foil(0.0, -8.0, 12.0);
        let seen = &part.reference.as_ref().unwrap().mu;
        let d = fit.derivative(seen, &part.energy).unwrap();
        for (d, mu) in d.iter().zip(seen) {
            assert_eq!(d.is_finite(), mu.is_finite());
        }
    }
}

/// An alignment compares only the points in its range.
#[test]
fn an_alignment_needs_no_point_outside_its_range() {
    let r = reference("ref_align.txt");
    let (e, mu) = cu();
    let de: Vec<f64> = e.iter().map(|v| v - 2.25).collect();
    let fit = AlignFit {
        range: ALIGN_RANGE,
        smooth: false,
    };
    let align = |smu: &[f64], dmu: &[f64]| {
        let (standard, data) = (
            Spectrum {
                energy: &e,
                mu: smu,
                e0: r["e0_std"][0],
            },
            Spectrum {
                energy: &de,
                mu: dmu,
                e0: r["e0_dat"][0],
            },
        );
        align_spectra(standard, data, &fit)
    };
    let missing = |at: f64| {
        let mut mu = mu.clone();
        mu[e.partition_point(|&e| e < at)] = f64::NAN;
        mu
    };
    let whole = align(&mu, &mu).unwrap();
    assert!((whole.shift - 2.25).abs() < 1e-6, "{whole:?}");
    assert_eq!(align(&missing(9300.0), &mu), Ok(whole.clone()));
    assert_eq!(align(&mu, &missing(9300.0)), Ok(whole));

    let e0 = r["e0_std"][0];
    for (who, refused) in [
        ("the standard", align(&missing(e0 + 20.0), &mu)),
        ("the data", align(&mu, &missing(e0 + 20.0))),
        ("the data's mu", align(&mu, &mu[1..])),
    ] {
        let why = refused.unwrap_err().to_string();
        assert!(why.contains(who), "{who}: {why}");
    }
}

#[test]
fn fits_log_ratio_cumulants_as_athena_does() {
    let r = reference("ref_logratio.txt");
    let lr = log_ratio(
        &r["q"],
        ChiQ {
            re: &r["std.chiq_re"],
            im: &r["std.chiq_im"],
        },
        ChiQ {
            re: &r["dat.chiq_re"],
            im: &r["dat.chiq_im"],
        },
        4.0,
        12.0,
        0,
    )
    .unwrap();
    assert_close("cumulants", &lr.cumulants, &r["cumulants"], 1e-6);
    let errors: Vec<f64> = lr.errors.iter().map(|e| e.unwrap()).collect();
    assert_close("errors", &errors, &r["errors"], 1e-4);
    // The data is the standard damped by Δσ² = 0.003 Å² and scaled by 0.9.
    assert!((lr.cumulants[2] - 0.003).abs() < 2e-4, "{:?}", lr.cumulants);
}

/// The uncertainties are the misfit's. Without one but rounding, as for a group
/// against itself, there is nothing to tell them by.
#[test]
fn a_log_ratio_without_a_misfit_has_no_uncertainty() {
    let r = reference("ref_logratio.txt");
    let chi = |of: &str, scale: f64| {
        let part = |p: &str| -> Vec<f64> {
            let part = &r[&format!("{of}.chiq_{p}")];
            part.iter().map(|v| scale * v).collect()
        };
        (part("re"), part("im"))
    };
    let errors = |(re, im): (Vec<f64>, Vec<f64>), qmax: f64| {
        let standard = ChiQ {
            re: &r["std.chiq_re"],
            im: &r["std.chiq_im"],
        };
        let data = ChiQ { re: &re, im: &im };
        let fit = log_ratio(&r["q"], standard, data, 4.0, qmax, 0).unwrap();
        fit.errors.map(|e| e.is_some())
    };
    let odd = [false, true, false, true, false];
    for scale in [1.0, 3.0, 0.7] {
        assert_eq!(errors(chi("std", scale), 12.0), [false; 5], "{scale}");
    }
    // Upside down it has the same amplitude and another phase.
    assert_eq!(errors(chi("std", -1.0), 12.0), odd);
    assert_eq!(errors(chi("dat", 1.0), 12.0), [true; 5]);
    // Three points for the three even cumulants and the two odd ones.
    assert_eq!(errors(chi("dat", 1.0), 4.16), odd);
}

/// No range of χ(q) has an amplitude behind a window that is 0 everywhere.
#[test]
fn a_log_ratio_behind_a_window_that_is_0_everywhere_names_the_window() {
    let k: Vec<f64> = (0..401).map(|i| 0.05 * f64::from(i)).collect();
    let chi: Vec<f64> = k.iter().map(|k| (5.0 * k).sin()).collect();
    let shell = XasGroup::from_chi("shell", k, chi);
    let window = feffit::xasdata::Window::Kaiser;
    let said = |dk: f64, dr: f64, rmin: f64| {
        let ft = FtParams {
            dk,
            window,
            ..FtParams::default()
        };
        let xftr = XftrParams {
            dr,
            rmin,
            rmax: rmin + 2.0,
            window,
            ..XftrParams::default()
        };
        let refused = log_ratio_groups(&shell, &shell, &ft, &xftr, 4.0, 12.0, 0);
        refused.map_or_else(|e| e.to_string(), |_| String::new())
    };
    assert_eq!(said(1.0, 0.2, 1.0), "");
    let (dk, dr) = (said(0.0, 0.2, 1.0), said(1.0, 0.0, 1.0));
    assert!(dk.contains("dk must be a wider taper"), "{dk}");
    assert!(dr.contains("dr must be a wider taper"), "{dr}");
    // Past rmax_out there is no χ(R) for it.
    let past = said(1.0, 0.2, 12.0);
    assert!(past.contains("rmax must be above"), "{past}");
}

/// ln 0 is no number to fit: the refusal says whose χ(q) it is and where.
#[test]
fn a_log_ratio_of_a_chi_of_0_says_whose_it_is_and_where() {
    let k: Vec<f64> = (0..401).map(|i| 0.05 * f64::from(i)).collect();
    let chi: Vec<f64> = k.iter().map(|k| (5.0 * k).sin()).collect();
    let shell = XasGroup::from_chi("shell", k.clone(), chi);
    let empty = XasGroup::from_chi("empty", k.clone(), vec![0.0; k.len()]);
    let (ft, xftr) = (FtParams::default(), XftrParams::default());
    for (standard, data) in [(&shell, &empty), (&empty, &shell)] {
        let refused = log_ratio_groups(standard, data, &ft, &xftr, 4.0, 12.0, 0);
        assert_eq!(
            refused.unwrap_err().to_string(),
            "the χ(q) of 'empty' is 0 from q = 4.000 to 11.950 Å⁻¹, which has no logarithm; \
             fit a range where it has an amplitude"
        );
    }

    let r = reference("ref_logratio.txt");
    let (mut re, mut im) = (r["dat.chiq_re"].clone(), r["dat.chiq_im"].clone());
    let at = r["q"].iter().position(|q| *q > 6.0).unwrap();
    (re[at], im[at]) = (0.0, 0.0);
    let standard = ChiQ {
        re: &r["std.chiq_re"],
        im: &r["std.chiq_im"],
    };
    let data = ChiQ { re: &re, im: &im };
    let fit = |qmin: f64| log_ratio(&r["q"], standard, data, qmin, 12.0, 0);
    let refused = fit(4.0).unwrap_err().to_string();
    let named = format!("the χ(q) of 'data' is 0 at q = {:.3} Å⁻¹", r["q"][at]);
    assert!(refused.starts_with(&named), "{refused}");
    assert!(fit(7.0).is_ok(), "no such point in the range");
}

struct Elam(xraydb::XrayDb);

impl XrayTables for Elam {
    fn cross_section(&self, element: &str, energies: &[f64]) -> Vec<f64> {
        let mu = self
            .0
            .mu_elam(element, energies, xraydb::CrossSectionKind::Total)
            .unwrap();
        let amu = self.0.molar_mass(element).unwrap();
        mu.iter().map(|m| m * amu / 0.602214076).collect()
    }
    fn atomic_weight(&self, element: &str) -> Option<f64> {
        self.0.molar_mass(element).ok()
    }
    fn edges(&self, element: &str) -> Vec<(String, f64)> {
        self.0
            .xray_edges(element)
            .unwrap()
            .into_iter()
            .map(|(l, e)| (l, e.energy))
            .collect()
    }
    fn lines(&self, element: &str) -> Vec<(String, f64, f64)> {
        self.0
            .xray_lines(element, None, None)
            .unwrap()
            .into_iter()
            .map(|(l, x)| (l, x.energy, x.intensity))
            .collect()
    }
}

/// An edge the absorber has not has no energy to compute at.
#[test]
fn an_edge_the_absorber_lacks_is_refused_by_name() {
    let t = Elam(xraydb::XrayDb::new());
    let oxide = [("Al".to_owned(), 2.0), ("O".to_owned(), 3.0)];
    let (k, chi) = ([2.0, 3.0, 4.0], [0.1, -0.1, 0.1]);
    let (energy, norm) = ([1500.0, 1600.0, 1700.0], [0.0, 1.0, 1.0]);
    for edge in ["K", "k", "M5", "Q", ""] {
        let s = Sample {
            formula: &oxide,
            absorber: "Al",
            edge,
            angle_in: 45.0,
            angle_out: 45.0,
        };
        for (name, done) in [
            (
                "fluo",
                fluo(&t, s, &energy, &norm, 1560.0, 100.0, 0.0).err(),
            ),
            ("booth", booth(&t, s, &k, &chi, 4.0, 1e5).err()),
            ("troger", troger(&t, s, &k, &chi).err()),
            ("atoms", atoms(&t, s, &k, &chi).err()),
        ] {
            let lacks = (!edge.eq_ignore_ascii_case("k")).then(|| format!("'{edge}'"));
            let said = done.map(|e| e.to_string());
            assert_eq!(
                said.is_some(),
                lacks.is_some(),
                "{name} at {edge:?}: {said:?}"
            );
            if let (Some(said), Some(edge)) = (said, lacks) {
                assert!(said.contains(&edge), "{name}: {said}");
            }
        }
    }
}

#[test]
fn corrects_self_absorption_as_athena_does() {
    let r = reference("ref_selfabs.txt");
    let t = Elam(xraydb::XrayDb::new());
    let (energy, _) = cu();
    let cuo = [("Cu".to_owned(), 1.0), ("O".to_owned(), 1.0)];
    let cu = [("Cu".to_owned(), 1.0)];
    let sample = |formula, angle_in, angle_out| Sample {
        formula,
        absorber: "Cu",
        edge: "K",
        angle_in,
        angle_out,
    };
    let f = fluo(
        &t,
        sample(&cuo, 45.0, 45.0),
        &energy,
        &r["norm"],
        8979.0,
        100.0,
        0.0,
    )
    .unwrap();
    assert_close("fluo", &f.mu, &r["fluo"], 1e-9);
    let short = &r["norm"][1..];
    let e = fluo(
        &t,
        sample(&cuo, 45.0, 45.0),
        &energy,
        short,
        8979.0,
        100.0,
        0.0,
    )
    .unwrap_err();
    assert!(
        e.to_string().contains("normalized μ(E) must be as long"),
        "{e}"
    );

    let (k, chi) = (&r["k"], &r["chi"]);
    let (thin, thick) = booth(&t, sample(&cu, 49.0, 41.0), k, chi, 8.94, 4.6).unwrap();
    assert!(!thick);
    assert_close("booth thin", &thin, &r["booth_thin"], 1e-9);
    let (thick_chi, thick) = booth(&t, sample(&cuo, 45.0, 45.0), k, chi, 6.31, 1e5).unwrap();
    assert!(thick);
    assert_close("booth thick", &thick_chi, &r["booth_thick"], 1e-9);
    let tr = troger(&t, sample(&cuo, 45.0, 45.0), k, chi).unwrap();
    assert_close("troger", &tr, &r["troger"], 1e-9);

    let a = atoms(&t, sample(&cuo, 45.0, 45.0), k, chi).unwrap();
    let got = [a.amplitude, a.sigma2_self, a.sigma2_norm, a.sigma2_i0];
    assert_close("atoms", &got, &r["atoms"], 1e-9);
    assert_close("atoms χ", &a.chi, &r["atoms_chi"], 1e-9);
    // Demeter's own test values for Cu K (t/105_fluo.t), from its Elam tables.
    assert!((a.sigma2_norm - 0.000463).abs() < 1e-5);
    assert!((a.sigma2_i0 - 0.0006166).abs() < 1e-6);

    // Next to nothing of the fluorescence comes from below these depths, so
    // the χ(k) is the thick sample's; from k = 1, as the background left
    // near 0 is more than any true χ would give.
    for (angle_in, angle_out) in [(49.0, 41.0), (80.0, 10.0), (88.0, 2.0)] {
        let s = || sample(&cu, angle_in, angle_out);
        let (finite, thick) = booth(&t, s(), k, chi, 8.94, 65.0).unwrap();
        assert!(!thick);
        let (infinite, thick) = booth(&t, s(), k, chi, 8.94, 1e5).unwrap();
        assert!(thick);
        assert_close("booth at depth", &finite[20..], &infinite[20..], 1e-7);
    }

    // A χ(k) shorter than its k is refused, not read past its end.
    let short = &chi[..chi.len() - 1];
    assert!(booth(&t, sample(&cu, 49.0, 41.0), k, short, 8.94, 4.6).is_err());
    assert!(troger(&t, sample(&cuo, 45.0, 45.0), k, short).is_err());
    assert!(atoms(&t, sample(&cuo, 45.0, 45.0), k, short).is_err());
}

/// A formula may name an element more than once, as CH3CH2OH does, or at 0,
/// as the undoped end of a series. Zn's edge is in Atoms' range above Cu's.
#[test]
fn an_element_counts_with_the_sum_of_its_amounts() {
    let r = reference("ref_selfabs.txt");
    let t = Elam(xraydb::XrayDb::new());
    let (energy, _) = cu();
    let (k, chi) = (&r["k"], &r["chi"]);
    let corrected = |formula: &[(&str, f64)]| {
        let formula: Vec<_> = formula.iter().map(|(el, n)| (el.to_string(), *n)).collect();
        let s = Sample {
            formula: &formula,
            absorber: "Cu",
            edge: "K",
            angle_in: 45.0,
            angle_out: 45.0,
        };
        let a = atoms(&t, s, k, chi).unwrap();
        [
            ("fluo", {
                let f = fluo(&t, s, &energy, &r["norm"], 8979.0, 100.0, 0.0);
                f.unwrap().mu
            }),
            ("booth thin", booth(&t, s, k, chi, 6.31, 4.6).unwrap().0),
            ("booth thick", booth(&t, s, k, chi, 6.31, 1e5).unwrap().0),
            ("troger", troger(&t, s, k, chi).unwrap()),
            ("atoms", vec![a.amplitude, a.sigma2_self, a.sigma2_net]),
            ("atoms χ", a.chi),
        ]
    };
    let once = corrected(&[("Cu", 2.0), ("O", 40.0)]);
    for same in [
        [("Cu", 0.5), ("O", 40.0), ("Cu", 1.5)].as_slice(),
        &[("O", 25.0), ("Cu", 2.0), ("O", 15.0), ("Cu", 0.0)],
        &[("Cu", 2.0), ("O", 40.0), ("Zn", 0.0)],
    ] {
        for ((name, got), (_, want)) in corrected(same).iter().zip(&once) {
            assert_close(name, got, want, 1e-12);
        }
    }
}

#[test]
fn an_absorber_at_amount_0_is_not_in_the_sample() {
    let t = Elam(xraydb::XrayDb::new());
    let formula = [("Cu".to_owned(), 0.0), ("O".to_owned(), 1.0)];
    let s = Sample {
        formula: &formula,
        absorber: "Cu",
        edge: "K",
        angle_in: 45.0,
        angle_out: 45.0,
    };
    let (k, chi) = ([2.0, 3.0, 4.0], [0.1, -0.1, 0.1]);
    let (energy, norm) = ([8900.0, 9000.0, 9100.0], [0.0, 1.0, 1.0]);
    for (name, refused) in [
        (
            "fluo",
            fluo(&t, s, &energy, &norm, 8979.0, 100.0, 0.0).err(),
        ),
        ("booth", booth(&t, s, &k, &chi, 4.0, 1e5).err()),
        ("troger", troger(&t, s, &k, &chi).err()),
        ("atoms", atoms(&t, s, &k, &chi).err()),
    ] {
        let said = refused.map(|e| e.to_string());
        assert!(
            said.as_ref()
                .is_some_and(|e| e.contains("the formula holds no Cu")),
            "{name}: {said:?}"
        );
    }
}

#[test]
fn rebins_as_athena_does() {
    let r = reference("ref_athena_rebin.txt");
    let (e, mu) = cu();
    let mut g = XasGroup::from_mu("cu", e, mu);
    g.e0 = Some(8979.0);
    let out = rebin_group(&g, &RebinGrid::default()).unwrap();
    assert_close("energy", &out.energy, &r["energy"], 1e-12);
    assert_close("mu", &out.mu, &r["mu"], 1e-12);
}

/// Athena shows a record's `source` as where its data came from: for a group made
/// here the tool and the groups it used, not a scan too short to be merged.
#[test]
fn a_made_groups_record_says_what_it_was_made_of() {
    let (e, mu) = cu();
    let scan = |label: &str, n: usize| XasGroup::from_mu(label, e[..n].to_vec(), mu[..n].to_vec());
    let scans = [
        ("a", e.len()),
        ("b", e.len()),
        ("short", 200),
        ("c", e.len()),
    ];
    let scans = scans.map(|(label, n)| scan(label, n));
    let made = merge_groups(&scans.each_ref(), MergeSpace::Mu, MergeWeight::Importance).unwrap();
    assert_eq!(made.excluded, [2]);
    let mut merge = made.group;
    merge.label = "mean".to_owned();
    let rebinned = rebin_group(&merge, &RebinGrid::default()).unwrap();
    let groups = [&scans[0], &merge, &rebinned];
    let saved = AthenaProject::from_groups(groups, &ReduceParams::default(), "test").project;
    let read = AthenaProject::parse(&saved.to_text()).unwrap();
    let sources = read.records.iter().map(|r| r.arg_str("source"));
    let sources: Vec<_> = sources.collect();
    assert_eq!(
        sources,
        [None, Some("merge of a, b, c"), Some("rebin of mean")]
    );

    let again = read.to_groups(&ReduceParams::default()).reduce(|| {});
    let groups = again.groups.iter().map(|(g, _)| g);
    let again = AthenaProject::from_groups(groups, &ReduceParams::default(), "test").project;
    let kept = again.records.iter().map(|r| r.arg_str("source"));
    assert!(kept.eq(sources), "read and saved again");
}

/// A lineshape's shape, start values and fixed flags.
type Start = (Shape, [f64; 4], [bool; 4]);

/// The script's `PEAK_CASES`: a step and a peak.
fn peak_cases() -> Vec<[Start; 2]> {
    let (t, f) = (true, false);
    let atan = |fix_c| (Shape::Atan, [1.0, 8980.0, 2.0, 0.0], [f, fix_c, f, t]);
    vec![
        [
            atan(t),
            (Shape::Gaussian, [0.3, 8984.0, 1.0, 0.0], [f, f, f, t]),
        ],
        [
            (Shape::Erf, [0.45, 8981.0, 1.5, 0.0], [f, f, f, t]),
            (Shape::Lorentzian, [0.3, 8984.0, 1.0, 0.0], [f, f, f, t]),
        ],
        [
            (Shape::Logistic, [0.9, 8981.0, 1.5, 0.0], [f, f, f, t]),
            (Shape::Voigt, [0.3, 8984.0, 1.0, 0.5], [f; 4]),
        ],
        [
            (Shape::Atan, [0.9, 8981.0, 2.0, 0.0], [f, f, f, t]),
            (Shape::PseudoVoigt, [0.3, 8984.0, 1.0, 0.5], [f; 4]),
        ],
        [atan(t), (Shape::Pearson7, [0.3, 8984.0, 1.0, 1.5], [f; 4])],
        [
            atan(t),
            (Shape::StudentsT, [0.3, 8984.0, 2.0, 0.0], [f, f, f, t]),
        ],
    ]
}

/// The end of a parameter's range nearest 0, whether it is in the range, and
/// a value past the other end if there is one. The name tells the parameter.
fn ends(shape: Shape, i: usize) -> (f64, bool, Option<f64>) {
    match (shape.param_name(i), shape) {
        ("width", _) | ("gamma", _) => (0.0, true, None),
        ("sigma", Shape::StudentsT) => (0.0, false, Some(100.5)),
        ("sigma", _) => (0.0, false, None),
        ("fraction", _) => (0.0, true, Some(1.01)),
        ("exponent", _) => (0.5, false, Some(100.5)),
        (name, _) => panic!("{}: no range for {name:?}", shape.name()),
    }
}

/// `shape` with every value where it is a curve.
fn sound(shape: Shape) -> Lineshape {
    let extra = if shape == Shape::Pearson7 { 1.5 } else { 0.5 };
    Lineshape {
        name: "white line".into(),
        shape,
        values: [1.0, 8980.0, 2.0, extra],
        fixed: [false; 4],
    }
}

fn normalized(energy: Vec<f64>, mu: Vec<f64>) -> XasGroup {
    let mut g = XasGroup::from_mu("cu", energy, mu);
    normalize(&mut g, &PreEdgeParams::default()).unwrap();
    g
}

fn finite_fit(out: &PeakFit) -> bool {
    let of_fit = [out.rfactor, out.chi_square, out.chi_reduced];
    let values = out.lineshapes.iter().flat_map(|l| l.values);
    let errors = out.errors.iter().flatten().filter_map(|e| *e);
    let curves = out.model.iter().chain(&out.residual).copied();
    of_fit
        .into_iter()
        .chain(values)
        .chain(errors)
        .chain(curves)
        .all(f64::is_finite)
}

/// Every value of `ls` is inside its range or on an end that belongs to it.
fn in_range(ls: &Lineshape) -> bool {
    (2..ls.shape.nparams()).all(|i| {
        let ((low, included, past), v) = (ends(ls.shape, i), ls.values[i]);
        (v > low || (included && v == low)) && past.is_none_or(|past| v < past)
    })
}

/// A search for a width runs from any sound start, on any lineshape, without
/// leaving the widths it is a curve of: a Voigt from a width of 2 went to
/// -28 eV and a γ of -107, and overflowed.
#[test]
fn a_peak_fit_stays_where_each_lineshape_is_a_curve() {
    let (energy, mu) = cu();
    let moved: Vec<f64> = energy.iter().map(|e| e - 3.0).collect();
    let shifted = interp_linear(&moved, &energy, &mu);
    let mixed: Vec<f64> = mu
        .iter()
        .zip(shifted)
        .map(|(a, b)| 0.8 * a + 0.2 * b)
        .collect();
    let near = energy.partition_point(|&e| e < 9700.0);
    let groups = [mu, mixed].map(|m| normalized(energy[..near].to_vec(), m[..near].to_vec()));
    for shape in Shape::ALL {
        for (g, group) in groups.iter().enumerate() {
            for (emin, emax) in [(-15.0, 15.0), (-14.0, 16.0)] {
                for (height, width) in [(1.0, 2.0), (2.0, 2.0), (1.0, 0.5)] {
                    let mut ls = sound(shape);
                    ls.values[0] = height;
                    ls.values[2] = width;
                    ls.fixed[1] = true;
                    let at = format!("{shape:?} {height} {width}, group {g}, {emin}..{emax}");
                    let out = peak_fit(group, PeakSpace::Norm, emin, emax, &[ls], true)
                        .unwrap_or_else(|e| panic!("{at}: {e}"));
                    let fitted = &out.lineshapes[0];
                    assert!(finite_fit(&out), "{at}: {out:?}");
                    assert!(in_range(fitted), "{at}: {:?}", fitted.values);
                }
            }
        }
    }
}

/// Outside its range a value is refused by name, fitted, fixed or only
/// summed; on an end that belongs to the range, and just inside one that does
/// not, it makes a curve.
#[test]
fn a_lineshape_takes_only_the_values_it_is_a_curve_of() {
    let (energy, mu) = cu();
    let g = normalized(energy, mu);
    let above = g.energy.iter().find(|&&e| e > 8980.0);
    let at_a_point = *above.unwrap();
    for shape in Shape::ALL {
        for i in 2..shape.nparams() {
            let (low, included, past) = ends(shape, i);
            let on = [low, low + 1e-14];
            let refused = [Some(low - 1.0), Some(low - 1e-9), past]
                .into_iter()
                .flatten()
                .chain((!included).then_some(low));
            let taken = on.into_iter().filter(|&v| included || v != low);
            let past_or_in = refused.map(|v| (v, false)).chain(taken.map(|v| (v, true)));
            for (v, ok) in past_or_in {
                for (fit, fixed) in [(false, false), (true, false), (true, true)] {
                    let mut ls = sound(shape);
                    (ls.values[1], ls.fixed[1]) = (at_a_point, true);
                    ls.values[i] = v;
                    ls.fixed[i] = fixed;
                    let name = shape.param_name(i);
                    let at = format!("{shape:?} {name} {v} fit {fit} fixed {fixed}");
                    match peak_fit(&g, PeakSpace::Norm, -15.0, 15.0, &[ls], fit) {
                        Ok(out) => assert!(ok && finite_fit(&out), "{at}: {out:?}"),
                        Err(e) => {
                            let said = format!("white line: {name} must be ");
                            assert!(!ok && e.to_string().contains(&said), "{at}: {e}");
                        }
                    }
                }
            }
        }
    }
}

/// A value that starts on an end of its range is fitted like any other.
#[test]
fn a_value_starting_on_the_end_of_its_range_is_fitted() {
    for (shape, i, truth, starts) in [
        (Shape::Atan, 2, 1.5, vec![0.0]),
        (Shape::Voigt, 3, 0.6, vec![0.0]),
        (Shape::PseudoVoigt, 3, 0.3, vec![0.0, 1.0]),
        (Shape::StudentsT, 2, 3.0, vec![100.0]),
    ] {
        let mut ls = sound(shape);
        ls.values[i] = truth;
        let energy: Vec<f64> = (0..101).map(|i| 8960.0 + 0.5 * f64::from(i)).collect();
        let mut g = XasGroup::from_mu("made", energy.clone(), vec![0.0; energy.len()]);
        g.e0 = Some(8980.0);
        g.flat = Some(vec![0.0; energy.len()]);
        let made = peak_fit(&g, PeakSpace::Flat, -20.5, 40.0, &[ls.clone()], false).unwrap();
        assert_eq!(made.energy, energy);
        let wiggle = |(i, v): (usize, &f64)| v + 1e-6 * (i as f64).sin();
        g.flat = Some(made.model.iter().enumerate().map(wiggle).collect());
        for start in starts {
            ls.values[i] = start;
            let out = peak_fit(&g, PeakSpace::Flat, -15.0, 15.0, &[ls.clone()], true).unwrap();
            let v = out.lineshapes[0].values[i];
            assert!((v - truth).abs() < 1e-3, "{shape:?} from {start}: {v}");
            assert!(out.errors[0][i].is_some(), "{shape:?} from {start}");
        }
    }
}

/// The middle of a range is where lmfit's search has no scale for a value that is
/// fitted alone.
#[test]
fn a_value_starting_beside_the_middle_of_its_range_is_fitted() {
    let energy: Vec<f64> = (0..101).map(|i| 8960.0 + 0.5 * f64::from(i)).collect();
    let mut g = XasGroup::from_mu("made", energy.clone(), vec![0.0; energy.len()]);
    g.e0 = Some(8980.0);
    for (shape, i, truth, middle) in [
        (Shape::PseudoVoigt, 3, 0.3, 0.5),
        (Shape::StudentsT, 2, 30.0, 50.0),
        (Shape::Pearson7, 3, 20.0, 50.25),
    ] {
        let mut ls = sound(shape);
        ls.values[i] = truth;
        g.flat = Some(vec![0.0; energy.len()]);
        let made = peak_fit(&g, PeakSpace::Flat, -20.5, 40.0, &[ls.clone()], false).unwrap();
        let wiggle = |(i, v): (usize, &f64)| v + 1e-4 * (i as f64).sin();
        g.flat = Some(made.model.iter().enumerate().map(wiggle).collect());
        ls.fixed = [true; 4];
        ls.fixed[i] = false;
        let mut fit = |start: f64| {
            ls.values[i] = start;
            let out = peak_fit(&g, PeakSpace::Flat, -15.0, 15.0, &[ls.clone()], true).unwrap();
            (out.lineshapes[0].values[i], out.errors[0][i].unwrap())
        };
        let (best, error) = fit(1.3 * middle);
        assert!((best - truth).abs() < 0.1 * truth, "{shape:?}: {best}");
        for beside in [0.0, 1e-15, 1e-14, 1e-13, 1e-12, 1e-11, 1e-9] {
            let (v, e) = fit(middle * (1.0 + beside));
            let same = (v - best).abs() < 0.01 * error && (e / error - 1.0).abs() < 0.01;
            assert!(
                same,
                "{shape:?} {beside:e}: {v} +- {e}, not {best} +- {error}"
            );
        }
    }
}

/// A step sharper than the points has no center: anywhere between two of them
/// it is the same curve. Its height is that of the data all the same.
#[test]
fn a_sharp_step_has_no_error_but_its_heights() {
    let energy: Vec<f64> = (0..101).map(|i| 8960.0 + 0.5 * f64::from(i)).collect();
    let mut g = XasGroup::from_mu("made", energy.clone(), vec![0.0; energy.len()]);
    g.e0 = Some(8980.0);
    let noise = |i: usize| 0.01 * (1.7 * i as f64).sin();
    let step = |(i, e): (usize, &f64)| noise(i) + if *e > 8980.2 { 1.0 } else { 0.0 };
    g.flat = Some(energy.iter().enumerate().map(step).collect());
    for shape in [Shape::Atan, Shape::Logistic] {
        let mut ls = sound(shape);
        (ls.values[1], ls.values[2]) = (8980.3, 0.0);
        let out = peak_fit(&g, PeakSpace::Flat, -15.0, 15.0, &[ls], true).unwrap();
        // 0.01/√2 a point, over the 29 points above the step
        let [Some(height), None, None, None] = out.errors[0] else {
            panic!("{shape:?}: {:?}", out.errors);
        };
        assert!((height / 0.0013 - 1.0).abs() < 0.1, "{shape:?}: {height}");
        assert_eq!(out.on_bound, [(0, 2)], "{shape:?}");
        let told = out.report();
        assert!(told.contains("(no effect) width = "), "{told}");
        assert!(told.contains("(on its bound)"), "{told}");
    }
}

/// Nothing but rounding is left of a peak on itself to tell the noise by.
#[test]
fn a_peak_matched_exactly_has_no_errors() {
    let energy: Vec<f64> = (0..101).map(|i| 8960.0 + 0.5 * f64::from(i)).collect();
    let mut g = XasGroup::from_mu("made", energy.clone(), vec![0.0; energy.len()]);
    g.e0 = Some(8980.0);
    for shape in Shape::ALL {
        g.flat = Some(vec![0.0; energy.len()]);
        let mut ls = [sound(shape)];
        let made = peak_fit(&g, PeakSpace::Flat, -20.5, 40.0, &ls, false).unwrap();
        g.flat = Some(made.model);
        for off in [1.0, 1.01] {
            ls[0].values[0] = off;
            let out = peak_fit(&g, PeakSpace::Flat, -15.0, 15.0, &ls, true).unwrap();
            assert_eq!(out.errors, [[None; 4]], "{shape:?} {:e}", out.rfactor);
        }
    }
}

/// The start decides neither the misfit nor whether the shape moves: from the
/// ends of its range the search finds what it finds from the middle.
#[test]
fn a_mixing_starting_on_the_end_of_its_range_fits_as_well_as_one_inside() {
    let (energy, mu) = cu();
    let near = energy.partition_point(|&e| e < 9700.0);
    let g = normalized(energy[..near].to_vec(), mu[..near].to_vec());
    for shape in [Shape::Voigt, Shape::PseudoVoigt] {
        for emax in [15.0, -10.0] {
            let misfit = |mixing: f64| {
                let mut ls = sound(shape);
                ls.values[3] = mixing;
                let out = peak_fit(&g, PeakSpace::Norm, -15.0, emax, &[ls], true);
                out.unwrap().chi_square
            };
            let inside = misfit(0.5);
            for end in [0.0, 1.0] {
                let at = misfit(end);
                let what = format!("{shape:?} to {emax} from {end}");
                assert!(at <= 1.02 * inside, "{what}: {at:e}, inside {inside:e}");
            }
        }
    }
}

/// A fit that has no misfit to go by is refused for what it is about.
#[test]
fn a_peak_fit_says_what_it_cannot_compute() {
    let (energy, mu) = cu();
    let g = normalized(energy, mu);
    let with = |scale: f64, spread: Option<f64>| {
        let mut g = g.clone();
        let y = g.norm.iter_mut().flatten();
        y.for_each(|v| *v *= scale);
        g.stddev = spread.map(|s| vec![s; g.energy.len()]);
        g
    };
    let zero = Lineshape {
        values: [0.0, 8980.0, 2.0, 0.0],
        ..sound(Shape::Gaussian)
    };
    let one = sound(Shape::Gaussian);
    let too_large = "normalized μ(E) is too large to fit";
    let over = "normalized μ(E) over its stddev is too large to fit";
    for (group, ls, fit, why) in [
        (with(1e200, None), &one, true, too_large),
        (with(1e200, None), &one, false, too_large),
        (with(1.0, Some(1e-200)), &one, true, over),
        (
            with(0.0, Some(1e-200)),
            &one,
            true,
            "the misfit of white line",
        ),
        (with(1.0, None), &zero, false, "the lineshapes add up to 0"),
    ] {
        let e = peak_fit(
            &group,
            PeakSpace::Norm,
            -15.0,
            15.0,
            std::slice::from_ref(ls),
            fit,
        );
        let said = e.map(|out| out.rfactor).unwrap_err().to_string();
        assert!(said.contains(why), "{why}: {said}");
    }
}

/// The caller says which group the reason is about.
#[test]
fn rebin_leaves_the_groups_name_out_of_its_reason() {
    let energy = vec![8970.0, 8980.0, 8975.0, 8990.0, 9000.0];
    let g = XasGroup::from_mu("copper foil", energy, vec![0.0, 0.5, 0.4, 1.0, 1.0]);
    let err = rebin_group(&g, &RebinGrid::default()).unwrap_err();
    let reason = err.to_string();
    assert!(reason.contains("do not rise point by point"), "{reason}");
    assert!(!reason.contains("copper foil"), "{reason}");
}

/// Of width 0 a step is sharp and half up at its centre, a point of the data.
#[test]
fn a_step_of_width_0_is_a_sharp_step() {
    let energy: Vec<f64> = (0..101).map(|i| 8960.0 + 0.5 * f64::from(i)).collect();
    let y = energy.iter().map(|&e| f64::from(u8::from(e > 8979.0)));
    let y: Vec<f64> = y.collect();
    let mut g = XasGroup::from_mu("made", energy, y.clone());
    g.e0 = Some(8979.0);
    g.flat = Some(y);
    for (shape, top) in [
        (Shape::Atan, 1.0),
        (Shape::Erf, 2.0),
        (Shape::Logistic, 1.0),
    ] {
        for (fit, fixed_width) in [(false, true), (true, true), (true, false)] {
            let step = Lineshape {
                name: shape.name().into(),
                shape,
                values: [1.0 / top, 8979.0, 0.0, 0.0],
                fixed: [false, true, fixed_width, true],
            };
            let out = peak_fit(&g, PeakSpace::Flat, -10.0, 10.0, &[step], fit).unwrap();
            let height = out.lineshapes[0].values[0] * top;
            assert!((height - 1.0).abs() < 0.02, "{shape:?}: {height}");
            assert!(out.rfactor < 0.02, "{shape:?}: {}", out.rfactor);
            assert!(out.model.iter().all(|v| v.is_finite()), "{shape:?}");
        }
    }
}

/// What the report says of a fixed value is what the fit was made with.
#[test]
fn a_peak_fit_tells_its_fixed_values_whole() {
    let energy: Vec<f64> = (0..200).map(|i| 8950.0 + 0.5 * f64::from(i)).collect();
    let bump = |e: f64| 2e-5 * (-(e - 8979.0).powi(2) / 8.0).exp();
    let mut g = XasGroup::from_mu("g", energy.clone(), vec![0.0; energy.len()]);
    g.e0 = Some(8979.0);
    g.flat = Some(energy.iter().map(|&e| bump(e)).collect());
    let report = |values: [f64; 4], fixed: [bool; 4]| {
        let peak = Lineshape {
            name: "peak".into(),
            shape: Shape::Gaussian,
            values,
            fixed,
        };
        let out = peak_fit(&g, PeakSpace::Flat, -20.0, 20.0, &[peak], true).unwrap();
        (out.report(), out.lineshapes[0].values)
    };
    for (values, want) in [
        (
            [0.25, 8979.5, 2.0, 0.0],
            "height = 0.250(fixed) e0 = 8979.50(fixed) sigma = 2.000(fixed)\n  area = 0.250\n",
        ),
        (
            [0.12345, 8979.1234, 0.1 + 0.2, 0.0],
            "height = 0.12345(fixed) e0 = 8979.1234(fixed) sigma = 0.300(fixed)\n  area = 0.12345\n",
        ),
        (
            [2.5e-10, 8979.0 + 1.0 / 3.0, 1.0005, 0.0],
            "height = 2.5e-10(fixed) e0 = 8979.333333(fixed) sigma = 1.0005(fixed)\n  area = 2.5e-10\n",
        ),
    ] {
        let (said, _) = report(values, [true; 4]);
        assert!(said.ends_with(want), "{want}: {said}");
    }
}

/// A peak at the end of the range fits the better the further it runs off.
#[test]
fn a_peak_fit_says_that_it_gave_up() {
    for (at, gives_up) in [(5.0, true), (0.0, false)] {
        let x: Vec<f64> = (-6..6).map(f64::from).collect();
        let bump = |x: &f64| (-0.5 * ((x - at) / 0.7).powi(2)).exp() + 0.3;
        let mut g = XasGroup::from_mu("g", x.iter().map(|x| 9000.0 + x).collect(), vec![0.0; 12]);
        g.e0 = Some(9000.0);
        g.norm = Some(x.iter().map(bump).collect());
        let peak = Lineshape {
            name: "peak".into(),
            shape: Shape::PseudoVoigt,
            values: [1.0, 9001.0, 1.0, 0.5],
            fixed: [false; 4],
        };
        let out = peak_fit(&g, PeakSpace::Norm, -50.0, 50.0, &[peak], true).unwrap();
        let said = out.report();
        let told = said.contains("12 data points, 4 varied; the search gave up after ");
        assert_eq!(told, gives_up, "{at}: {said}");
        assert_eq!(
            out.errors[0].iter().all(Option::is_none),
            gives_up,
            "{said}"
        );
    }
}

/// A number the fit found shows two digits at least, however small, and the
/// value it has as far as its error.
#[test]
fn a_peak_fit_tells_what_it_found_by_its_digits() {
    let energy: Vec<f64> = (0..200).map(|i| 8950.0 + 0.5 * f64::from(i)).collect();
    let bump = |e: f64| (-(e - 8979.3).powi(2) / 8.0).exp() * (1.0 + 0.02 * (7.0 * e).sin());
    let mut g = XasGroup::from_mu("g", energy.clone(), vec![0.0; energy.len()]);
    g.e0 = Some(8979.0);
    for scale in [1.0, 3e-4, 1e-7] {
        g.flat = Some(energy.iter().map(|&e| scale * bump(e)).collect());
        let peak = Lineshape {
            name: "peak".into(),
            shape: Shape::Gaussian,
            values: [4.0 * scale, 8979.5, 2.5, 0.0],
            fixed: [false, false, false, true],
        };
        let out = peak_fit(&g, PeakSpace::Flat, -20.0, 20.0, &[peak], true).unwrap();
        let said = out.report();
        let tells = |text: &str, v: f64| {
            let read: f64 = text.parse().unwrap();
            assert!(
                v != 0.0 && (read / v - 1.0).abs() < 0.05,
                "{text}, {v}: {said}"
            );
        };
        let after = |name: &str| {
            let (_, rest) = said.split_once(&format!("{name} = ")).unwrap();
            rest.split_whitespace().next().unwrap().to_owned()
        };
        for (name, v) in [
            ("R-factor", out.rfactor),
            ("\nchi-square", out.chi_square),
            ("reduced chi-square", out.chi_reduced),
            ("area", out.lineshapes[0].values[0]),
        ] {
            tells(&after(name), v);
        }
        for (i, name) in ["height", "e0", "sigma"].into_iter().enumerate() {
            let (v, err) = (out.lineshapes[0].values[i], out.errors[0][i].unwrap());
            let text = after(name);
            let (value, error) = text.trim_end_matches(')').split_once('(').unwrap();
            tells(value, v);
            tells(error, err);
            assert!(
                (value.parse::<f64>().unwrap() - v).abs() < 0.1 * err,
                "{name}: {said}"
            );
        }
    }
}

/// The last case is the first, weighted by the group's stddev.
#[test]
fn peak_fits_as_athena_does() {
    let r = reference("ref_peakfit.txt");
    let mut cases = peak_cases();
    cases.push(cases[0]);
    let weighted = cases.len() - 1;
    for (c, case) in cases.into_iter().enumerate() {
        let y = r[&format!("case{c}_y")].clone();
        let mut g = XasGroup::from_mu("made", r["energy"].clone(), y.clone());
        g.e0 = Some(8979.0);
        g.flat = Some(y);
        if c == weighted {
            g.stddev = Some(r["stddev"].clone());
        }
        let lineshapes: Vec<Lineshape> = case
            .iter()
            .map(|&(shape, values, fixed)| Lineshape {
                name: shape.name().into(),
                shape,
                values,
                fixed,
            })
            .collect();
        let out = peak_fit(&g, PeakSpace::Flat, -20.0, 30.0, &lineshapes, true).unwrap();
        let values: Vec<f64> = out.lineshapes.iter().flat_map(|l| l.values).collect();
        let errors: Vec<f64> = out
            .errors
            .iter()
            .flatten()
            .map(|e| e.unwrap_or(-1.0))
            .collect();
        let stats = [
            out.chi_square,
            out.chi_reduced,
            out.rfactor,
            out.ndata as f64,
            out.nvarys as f64,
        ];
        assert_close(
            &format!("case{c} values"),
            &values,
            &r[&format!("case{c}_values")],
            1e-7,
        );
        assert_close(
            &format!("case{c} errors"),
            &errors,
            &r[&format!("case{c}_errors")],
            1e-6,
        );
        assert_close(
            &format!("case{c} stats"),
            &stats,
            &r[&format!("case{c}_stats")],
            1e-7,
        );
        assert_close(
            &format!("case{c} model"),
            &out.model,
            &r[&format!("case{c}_model")],
            1e-8,
        );
    }
}
