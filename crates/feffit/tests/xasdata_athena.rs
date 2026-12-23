//! Athena projects (`.prj`) against Athena's own reduction.
//!
//! `athena_larch.prj` and `ref_athena.txt` come from `scripts/ref_athena.py`:
//! a larch-written project of the Cu foil μ(E) in two records with their own
//! settings, the first the second's background standard, and what larch
//! computes from each with the arguments Demeter's larch templates pass.

use std::collections::HashMap;
use std::path::PathBuf;

use feffit::xasdata::process::change_data_type;
use feffit::xasdata::{
    AthenaProject, AthenaRecord, DataType, ReduceParams, Reference as Foil, Session, Window,
    XasGroup, normalize, reduce_group,
};
use feffit::xasdata::{AutobkParams, FtParams, PreEdgeParams, ReduceError, XftrParams};

#[path = "common/range_cases.rs"]
mod range_cases;
use range_cases::{cu_foil_within, range_cases};

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

/// What Athena reduces each record with, and what that gives, by label.
struct Reference {
    scalars: HashMap<String, f64>,
    fft_kwindow: String,
    chi: Vec<(f64, f64)>,
    chir_mag: Vec<(f64, f64)>,
}

fn reference() -> HashMap<String, Reference> {
    let text = std::fs::read_to_string(data("ref_athena.txt")).unwrap();
    let mut out = HashMap::new();
    let mut label = String::new();
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let (key, rest) = line.split_once(' ').unwrap();
        if key == "group" {
            label = rest.to_owned();
            out.insert(
                label.clone(),
                Reference {
                    scalars: HashMap::new(),
                    fft_kwindow: String::new(),
                    chi: Vec::new(),
                    chir_mag: Vec::new(),
                },
            );
            continue;
        }
        let r = out.get_mut(&label).unwrap();
        let pair = || {
            let (a, b) = rest.split_once(' ').unwrap();
            (a.parse().unwrap(), b.parse().unwrap())
        };
        match key {
            "fft_kwindow" => r.fft_kwindow = rest.to_owned(),
            "chi" => r.chi.push(pair()),
            "chir_mag" => r.chir_mag.push(pair()),
            _ => {
                r.scalars.insert(key.to_owned(), rest.parse().unwrap());
            }
        }
    }
    out
}

fn base() -> ReduceParams {
    ReduceParams {
        pre: PreEdgeParams::default(),
        autobk: AutobkParams::default(),
        ft: FtParams::default(),
        xftr: XftrParams::default(),
    }
}

fn nearest(grid: &[f64], x: f64) -> usize {
    (0..grid.len())
        .min_by(|&a, &b| (grid[a] - x).abs().total_cmp(&(grid[b] - x).abs()))
        .unwrap()
}

#[test]
fn each_record_reduces_with_its_own_settings_as_athena_reads_them() {
    let project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    assert_eq!(project.records.len(), 2);
    let refs = reference();
    let imported = project.to_groups(&base());
    assert_eq!(imported.groups.len(), 2);
    let params: Vec<ReduceParams> = imported.groups.iter().map(|g| g.params.clone()).collect();
    let reduced = imported.reduce(|| {});
    assert!(reduced.notes.is_empty(), "{:?}", reduced.notes);
    for ((g, outcome), p) in reduced.groups.into_iter().zip(params) {
        outcome.unwrap();
        let r = &refs[&g.label];
        let s = |k: &str| r.scalars[k];
        assert_eq!(g.energy.len(), s("npts") as usize, "{}", g.label);
        assert_eq!(p.pre.e0, Some(s("bkg_e0")));
        assert_eq!(
            (p.pre.pre1, p.pre.pre2, p.pre.norm1, p.pre.norm2),
            (
                Some(s("bkg_pre1")),
                Some(s("bkg_pre2")),
                Some(s("bkg_nor1")),
                Some(s("bkg_nor2"))
            )
        );
        assert_eq!(p.pre.nnorm, Some(s("bkg_nnorm") as usize));
        assert_eq!(p.autobk.rbkg, s("bkg_rbkg"));
        assert_eq!(
            (p.autobk.kmin, p.autobk.kmax),
            (s("bkg_spl1"), Some(s("bkg_spl2")))
        );
        assert_eq!(p.autobk.kweight, s("bkg_kw") as i32);
        assert_eq!(p.autobk.dk, s("bkg_dk"));
        assert_eq!(
            (p.autobk.clamp_lo, p.autobk.clamp_hi, p.autobk.nclamp),
            (s("bkg_clamp1"), s("bkg_clamp2"), s("bkg_nclamp") as usize)
        );
        assert_eq!((p.ft.kmin, p.ft.kmax), (s("fft_kmin"), s("fft_kmax")));
        assert_eq!(p.ft.kweight, s("ft_kweight") as i32);
        assert_eq!(p.ft.dk, s("fft_dk"));
        assert_eq!(Some(p.ft.window), Window::from_name(&r.fft_kwindow));

        let mut used = g.reduced_with.clone().unwrap();
        let k_std = used.autobk.k_std.take();
        used.autobk.chi_std = None;
        assert_eq!(used, p);
        assert_eq!(k_std.is_some(), s("bkg_stan") != 0.0, "{}", g.label);
        // Within 1e-6 of each curve's size: larch's spline fit lands about
        // 3e-9 from this one, while one setting read wrong moves χ by far more.
        let close = |got: f64, want: f64, scale: f64, what: &str| {
            assert!(
                (got - want).abs() <= 1e-6 * scale,
                "{} {what}: {got} vs larch {want}",
                g.label
            );
        };
        let scale = |pts: &[(f64, f64)]| pts.iter().map(|p| p.1.abs()).fold(0.0, f64::max);
        close(
            g.edge_step.unwrap(),
            s("edge_step"),
            s("edge_step"),
            "edge step",
        );
        let (k, chi) = (g.k.as_ref().unwrap(), g.chi.as_ref().unwrap());
        for &(kx, want) in &r.chi {
            let i = nearest(k, kx);
            close(chi[i], want, scale(&r.chi), &format!("χ at k = {kx}"));
        }
        let (rr, mag) = (g.r.as_ref().unwrap(), g.chir_mag.as_ref().unwrap());
        for &(rx, want) in &r.chir_mag {
            let i = nearest(rr, rx);
            close(
                mag[i],
                want,
                scale(&r.chir_mag),
                &format!("|χ(R)| at R = {rx}"),
            );
        }
    }
}

/// A record that does not fix its edge step is normalized with larch's own,
/// whatever step the base fixes.
#[test]
fn an_unfixed_step_is_not_the_bases() {
    let project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let mut fixed = base();
    fixed.pre.step = Some(0.5);
    for g in project.to_groups(&fixed).groups {
        assert_eq!(g.params.pre.step, None, "{}", g.group.label);
    }
}

/// A record that fixes its step at 0 is normalized with the fitted one, as
/// Demeter does.
#[test]
fn a_step_fixed_at_zero_is_the_fitted_one() {
    let read = |fixed: &str, step: &str| {
        let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
        project.records[0].set_arg("bkg_fixstep", fixed);
        project.records[0].set_arg("bkg_step", step);
        let read = project.to_groups(&base()).reduce(|| {}).groups.remove(0).0;
        computed(&read)
    };
    let fitted = read("0", "0");
    assert_eq!(read("1", "0"), fitted);
    assert_eq!(read("1", "0.0"), fitted);
    assert_eq!(read("1", "1.5").1, Some(1.5));
}

/// Beside a fixed edge step a save holds the fitted one, from which Athena
/// flattens the spectrum: over the fixed one it is the height ours has there.
#[test]
fn a_save_holds_the_fitted_step_beside_a_fixed_one() {
    let read = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let saved = |fix: &str, step: f64| {
        let mut project = read.clone();
        project.records.truncate(1);
        project.records[0].set_arg("bkg_fixstep", fix);
        project.records[0].set_arg("bkg_step", step);
        let g = project.to_groups(&base()).reduce(|| {}).groups.remove(0).0;
        let r = AthenaProject::from_groups([&g], &base(), "test").project;
        let steps = ["bkg_step", "bkg_fitted_step"].map(|k| r.records[0].arg_f64(k).unwrap());
        (steps, g)
    };
    let ([step, fitted], g) = saved("0", 0.0);
    assert_eq!((Some(step), step), (g.edge_step, fitted));
    let ([step, still], g) = saved("1", 1.5 * fitted);
    assert_eq!((step, still), (1.5 * fitted, fitted));
    let last = *g.flat.unwrap().last().unwrap();
    assert!((last - still / step).abs() < 0.02, "{last}");
}

/// A setting of NaN or an infinity is read as not set.
#[test]
fn a_non_finite_setting_is_not_used() {
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let r = &mut project.records[0];
    r.set_arg("bkg_nnorm", "nan");
    r.set_arg("bkg_e0", "inf");
    r.set_arg("bkg_clamp1", "nan");
    let imported = project.to_groups(&base());
    let p = &imported.groups[0].params;
    assert_eq!(p.pre.nnorm, Some(2), "Demeter's 3 terms");
    assert_eq!(p.pre.e0, base().pre.e0);
    assert_eq!(p.autobk.clamp_lo, 0.0);
}

/// A record that fixes no E0 and no step has them found from its data, not
/// taken from the settings it is read beside, which are another group's.
#[test]
fn a_record_takes_no_other_groups_edge() {
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let r = &mut project.records[0];
    r.args.retain(|(k, _)| k != "bkg_e0" && k != "bkg_step");
    r.set_arg("bkg_fixstep", "1");
    let mut panel = base();
    panel.pre.e0 = Some(1.0);
    panel.pre.step = Some(0.8);
    panel.autobk.edge_step = Some(0.8);
    let p = &project.to_groups(&panel).groups[0].params;
    assert_eq!((p.pre.e0, p.pre.step), (None, None));
    assert_eq!((p.autobk.ek0, p.autobk.edge_step), (None, None));
}

/// A record's absorber and edge are those of the groups made from its group,
/// here and once saved, as Athena's tabulated E0 needs; their foils' too.
#[test]
fn a_made_group_keeps_the_absorber_and_edge() {
    use feffit::xasdata::process::e0::recorded_edge;
    use feffit::xasdata::process::merge::{MergeSpace, MergeWeight, merge_groups};
    use feffit::xasdata::process::rebin::{RebinGrid, rebin_and_compute};
    use feffit::xasdata::process::{How, compute_like};
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    project.records.truncate(1);
    project.records[0].set_arg("bkg_z", "La");
    project.records[0].set_arg("fft_edge", "l3");
    let mut foil = project.records[0].clone();
    foil.key = "foil".to_owned();
    foil.set_arg("label", "  Ref scan");
    foil.set_arg("reference", project.records[0].key.as_str());
    project.records.push(foil);
    let scan = project.to_groups(&base()).reduce(|| {}).groups.remove(0).0;
    let edge = Some(("La".to_owned(), "L3".to_owned()));
    assert_eq!(recorded_edge(&scan), edge);
    assert_eq!(recorded_edge(&XasGroup::default()), None);

    let (scans, weight) = ([&scan, &scan], MergeWeight::Importance);
    let mut merge = merge_groups(&scans, MergeSpace::Mu, weight).unwrap().group;
    compute_like(&mut merge, &scan, How::Merge(MergeSpace::Mu), &base()).unwrap();
    let rebinned = rebin_and_compute(&scan, &RebinGrid::default(), &base()).unwrap();
    let how = How::CorrectedMu;
    let mut made = XasGroup::made(
        &scan,
        &[],
        how,
        "made",
        scan.energy.clone(),
        scan.mu.clone(),
    );
    compute_like(&mut made, &scan, how, &base()).unwrap();
    let groups = [scan, merge, rebinned, made];
    for g in &groups {
        assert_eq!(recorded_edge(g), edge, "{}", g.label);
    }
    let out = AthenaProject::from_groups(&groups, &base(), "test").project;
    let all = out.records.len();
    assert_eq!(all, 7, "the scan, its merge and its rebinned have a foil");
    for r in &out.records {
        let saved = (r.arg_str("bkg_z"), r.arg_str("fft_edge"));
        assert_eq!(saved, (Some("La"), Some("l3")), "{:?}", r.arg_str("label"));
    }
}

/// A record without `bkg_nnorm`, as Athena 0.8 wrote every one, is
/// normalized as Demeter reads it: with 3 terms, a quadratic, whatever the
/// settings it is read beside.
#[test]
fn a_record_without_its_post_edge_order_takes_athenas() {
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    project.records[0].args.retain(|(k, _)| k != "bkg_nnorm");
    let mut auto = base();
    auto.pre.nnorm = None;
    let imported = project.to_groups(&auto);
    assert_eq!(imported.groups[0].params.pre.nnorm, Some(2));
}

/// Athena computes the background with a k-weight of 1.5 too, so a record
/// read as another is named.
#[test]
fn a_background_k_weight_between_whole_ones_is_named() {
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    project.records.truncate(1);
    let label = project.records[0].arg_str("label").unwrap().to_owned();
    let mut read = |kw: &str| {
        project.records[0].set_arg("bkg_kw", kw);
        let imported = project.to_groups(&base());
        (imported.groups[0].params.autobk.kweight, imported.notes)
    };
    assert_eq!(read("1"), (1, vec![]));
    assert_eq!(read("2.0"), (2, vec![]));
    let note = format!("'{label}': bkg_kw 1.5 is not a whole number; 2 used");
    assert_eq!(read("1.5"), (2, vec![note]));
}

/// A Kaiser window's taper below 0.1 is widened to 0.1 for the spline and
/// both transforms, as Demeter does before calling larch.
#[test]
fn a_narrow_kaiser_taper_is_athenas() {
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let r = &mut project.records[0];
    for (w, t) in [
        ("bkg_kwindow", "bkg_dk"),
        ("fft_kwindow", "fft_dk"),
        ("bft_rwindow", "bft_dr"),
    ] {
        r.set_arg(w, "kaiser-bessel");
        r.set_arg(t, "0");
    }
    let imported = project.to_groups(&base());
    let p = &imported.groups[0].params;
    assert_eq!((p.autobk.dk, p.ft.dk, p.xftr.dr), (0.1, 0.1, 0.1));
}

/// A taper Athena widens is saved as it is and named, as the transforms it
/// shows are not those computed here.
#[test]
fn a_narrow_kaiser_taper_is_named_in_a_save() {
    let project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let read = project.to_groups(&base()).groups.remove(0).group;
    let scan = XasGroup::from_mu("scan", read.energy.clone(), read.mu.clone());
    let saved = |w: Window, tapers: [f64; 3]| {
        let mut p = base();
        (p.autobk.win, p.ft.window, p.xftr.window) = (w, w, w);
        p.autobk.nclamp = 5;
        [p.autobk.dk, p.ft.dk, p.xftr.dr] = tapers;
        let out = AthenaProject::from_groups([&scan], &p, "test");
        let r = &out.project.records[0];
        let held = ["bkg_dk", "fft_dk", "bft_dr"].map(|k| r.arg_f64(k).unwrap());
        assert_eq!(held, tapers);
        out.notes
    };
    assert_eq!(saved(Window::Kaiser, [0.1, 1.0, 0.2]), [""; 0]);
    assert_eq!(saved(Window::Hanning, [0.0, 0.05, 0.0]), [""; 0]);
    let note = |what: &str| {
        format!("'scan': its {what} is below 0.1, which Athena computes a Kaiser window with")
    };
    assert_eq!(
        saved(Window::Kaiser, [0.05, 0.0, 0.09]),
        [
            note("background dk of 0.05"),
            note("transform's dk of 0"),
            note("back-transform's dr of 0.09"),
        ]
    );
}

/// Data called `Ref …` themselves keep the foil measured with them, wherever
/// Athena's user moved its record; two spectra tied by hand stay two.
#[test]
fn data_named_as_a_foil_keep_their_own() {
    let project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let mut scan = project.to_groups(&base()).groups.remove(0).group;
    for label in ["Ref foil", "Ref", " Ref  Ref foil"] {
        scan.label = label.to_owned();
        let foil: Vec<f64> = scan.mu.iter().map(|m| 2.0 * m).collect();
        scan.reference = Some(Foil {
            mu: foil.clone(),
            e0: None,
            athena: None,
        });
        let mut saved = AthenaProject::from_groups([&scan], &base(), "test").project;
        for _ in 0..2 {
            let read = AthenaProject::parse(&saved.to_text())
                .unwrap()
                .to_groups(&base());
            assert_eq!(read.notes, [""; 0], "{label:?}");
            let [item] = &read.groups[..] else {
                panic!("{label:?}: {} groups", read.groups.len());
            };
            assert_eq!(item.group.label.trim(), label.trim());
            assert_eq!(item.group.mu, scan.mu, "{label:?}");
            let kept = item.group.reference.as_ref().map(|f| &f.mu);
            assert_eq!(kept, Some(&foil), "{label:?}");
            saved.records.reverse();
        }
    }
    let mut pair = AthenaProject::from_groups([&scan], &base(), "test").project;
    pair.records[0].set_arg("label", "Ref A");
    pair.records[1].set_arg("label", "Ref B");
    let read = pair.to_groups(&base());
    assert_eq!(read.groups.len(), 2);
    assert!(
        read.notes[0].contains("do not tell which is the foil"),
        "{:?}",
        read.notes
    );
}

/// A foil measured over part of its data's energies has no value at the rest
/// and is saved as the points it has; one that reaches none stays a group.
#[test]
fn a_foil_has_no_value_where_it_was_not_measured() {
    let project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let mut scan = project.to_groups(&base()).groups.remove(0).group;
    scan.label = "scan".to_owned();
    scan.reference = Some(Foil {
        mu: scan.mu.iter().map(|m| 2.0 * m).collect(),
        e0: None,
        athena: None,
    });
    let whole = AthenaProject::from_groups([&scan], &base(), "test").project;
    let n = scan.energy.len();
    for kept in [0..n - 40, 1..n] {
        let mut cut = whole.clone();
        let foil = &mut cut.records[1];
        foil.x = foil.x[kept.clone()].to_vec();
        foil.y = foil.y[kept.clone()].to_vec();
        let (x, y) = (foil.x.clone(), foil.y.clone());
        let (from, to) = (scan.energy[kept.start], scan.energy[kept.end - 1]);
        for _ in 0..2 {
            let read = cut.to_groups(&base());
            assert_eq!(
                read.notes,
                [format!(
                    "'scan': its reference 'Ref scan' was measured on other energies; it is \
                     interpolated onto these, with no value outside {from:.1} to {to:.1} eV"
                )]
            );
            let [item] = &read.groups[..] else {
                panic!("{kept:?}: {} groups", read.groups.len());
            };
            let foil = &item.group.reference.as_ref().unwrap().mu;
            assert_eq!(foil.len(), n);
            for (i, v) in foil.iter().enumerate() {
                assert_eq!(v.is_finite(), kept.contains(&i), "{kept:?}: point {i}");
            }
            cut = AthenaProject::from_groups([&item.group], &base(), "test").project;
            assert_eq!((&cut.records[1].x, &cut.records[1].y), (&x, &y), "{kept:?}");
        }
    }

    let mut away = whole.clone();
    away.records[1].x.iter_mut().for_each(|e| *e += 1e4);
    let read = away.to_groups(&base());
    let labels: Vec<&str> = read.groups.iter().map(|i| i.group.label.trim()).collect();
    assert_eq!(labels, ["scan", "Ref scan"]);
    assert_eq!(
        read.notes,
        [format!(
            "'scan': its reference 'Ref scan', measured from {:.1} to {:.1} eV, reaches none of \
             its energies, so it is kept as a group",
            scan.energy[0] + 1e4,
            scan.energy[n - 1] + 1e4
        )]
    );

    let foil = scan.reference.as_mut().unwrap();
    foil.mu.fill(f64::NAN);
    let saved = AthenaProject::from_groups([&scan], &base(), "test");
    assert_eq!(saved.project.records.len(), 1);
    assert_eq!(
        saved.notes,
        ["'scan': its reference foil has no value at its energies and is not saved"]
    );
}

/// A foil's points without an energy are none of it: it reaches from its first
/// energy to its last, and is a group of its own only where it has none.
#[test]
fn a_foil_with_a_missing_energy_reaches_where_it_has_one() {
    let project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let mut scan = project.to_groups(&base()).groups.remove(0).group;
    scan.label = "scan".to_owned();
    scan.reference = Some(Foil {
        mu: scan.mu.iter().map(|m| 2.0 * m).collect(),
        e0: None,
        athena: None,
    });
    let whole = AthenaProject::from_groups([&scan], &base(), "test").project;
    let n = scan.energy.len();
    for (kept, none) in [
        (0..n - 1, f64::NAN),
        (0..n - 1, f64::INFINITY),
        (1..n, f64::NEG_INFINITY),
        (1..n, -f64::NAN),
        (100..101, f64::NAN),
        (100..101, f64::NEG_INFINITY),
        (0..0, f64::NAN),
    ] {
        let what = format!("{none} but at {kept:?}");
        let mut project = whole.clone();
        for (i, e) in project.records[1].x.iter_mut().enumerate() {
            if !kept.contains(&i) {
                *e = none;
            }
        }
        let read = project.to_groups(&base());
        let foil = read.groups[0].group.reference.as_ref();
        let Some(foil) = foil else {
            assert!(kept.is_empty(), "{what}: {:?}", read.notes);
            assert_eq!(read.groups.len(), 2);
            continue;
        };
        for (i, v) in foil.mu.iter().enumerate() {
            assert_eq!(v.is_finite(), kept.contains(&i), "{what}: point {i}");
        }
        let (from, to) = (scan.energy[kept.start], scan.energy[kept.end - 1]);
        let outside = format!("with no value outside {from:.1} to {to:.1} eV");
        assert!(
            read.notes[0].ends_with(&outside),
            "{what}: {:?}",
            read.notes
        );
    }
}

/// Athena's range of a record, and the end of its background found from that,
/// are of the energies that are numbers.
#[test]
fn a_record_is_saved_with_the_range_of_the_energies_it_has() {
    let read = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let whole = read.to_groups(&base()).groups.remove(0).group;
    let args = |energy: &[f64], mu: &[f64]| {
        let g = XasGroup::from_mu("cu", energy.to_vec(), mu.to_vec());
        let saved = AthenaProject::from_groups([&g], &base(), "test");
        let r = &saved.project.records[0];
        ["xmin", "xmax", "bkg_spl2"].map(|k| r.arg_f64(k))
    };
    let n = whole.energy.len();
    let (first, last) = (whole.energy[0], whole.energy[n - 1]);
    let own = args(&whole.energy, &whole.mu);
    assert_eq!(own[..2], [Some(first), Some(last)]);
    assert!(own[2].unwrap() > 1.0);
    for (at, none) in [
        (n, f64::NAN),
        (n, f64::INFINITY),
        (0, f64::NEG_INFINITY),
        (0, -f64::NAN),
    ] {
        let (mut energy, mut mu) = (whole.energy.clone(), whole.mu.clone());
        energy.insert(at, none);
        mu.insert(at, 0.5);
        assert_eq!(args(&energy, &mu), own, "{none} at {at}");
    }

    let one = [f64::NEG_INFINITY, first, f64::NAN];
    assert_eq!(args(&one, &[0.5; 3])[..2], [Some(first); 2]);
    let [lo, hi, spl2] = args(&[f64::NAN; 3], &[0.5; 3]);
    assert_eq!((lo, hi), (None, None));
    assert!(spl2.is_none_or(f64::is_finite), "{spl2:?}");
}

/// A foil measured from its group's second point on, with a point missing
/// farther in, is saved and read again with these two missing and no other.
#[test]
fn a_foil_loses_no_point_beside_a_missing_one() {
    let project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let mut scan = project.to_groups(&base()).groups.remove(0).group;
    let mut mu: Vec<f64> = scan.mu.iter().map(|m| 2.0 * m).collect();
    (mu[0], mu[50]) = (f64::NAN, f64::NAN);
    scan.reference = Some(Foil {
        mu,
        e0: None,
        athena: None,
    });
    let saved = AthenaProject::from_groups([&scan], &base(), "test").project;
    let read = AthenaProject::parse(&saved.to_text()).unwrap();
    let back = read.to_groups(&base()).groups.remove(0).group;
    let foil = &back.reference.as_ref().unwrap().mu;
    let missing: Vec<usize> = (0..foil.len()).filter(|&i| foil[i].is_nan()).collect();
    assert_eq!(missing, [0, 50]);
}

/// Athena computes a record with a point that has no value wrong or not at all:
/// each group, foil and χ(k) with one is named, and the points come back missing.
#[test]
fn a_group_with_missing_points_is_named_in_a_save() {
    let project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let mut scan = project.to_groups(&base()).groups.remove(0).group;
    let n = scan.energy.len();
    scan.label = "scan".to_owned();
    scan.reference = Some(Foil {
        mu: scan.mu.iter().map(|m| 2.0 * m).collect(),
        e0: None,
        athena: None,
    });
    let whole = AthenaProject::from_groups([&scan], &base(), "test");
    assert_eq!(whole.notes, [""; 0]);

    let gaps = [0, 40, n / 2];
    let foil = &mut scan.reference.as_mut().unwrap().mu;
    // Those before a foil's first value are not saved.
    (foil[0], foil[50]) = (f64::NAN, f64::NAN);
    for i in gaps {
        scan.mu[i] = f64::NAN;
    }
    let wave = XasGroup::from_chi("wave", vec![0.0, 0.05, 0.1], vec![0.1, f64::NAN, 0.2]);
    let saved = AthenaProject::from_groups([&scan, &wave], &base(), "test");
    let note = |label: &str, missing: usize, of: usize| {
        format!(
            "'{label}': no value at {missing} of its {of} points, saved as they are; Athena \
             computes the group wrong or not at all"
        )
    };
    assert_eq!(
        saved.notes,
        [
            note("scan", 3, n),
            note("  Ref scan", 1, n - 1),
            note("wave", 1, 3)
        ]
    );

    let read = AthenaProject::parse(&saved.project.to_text()).unwrap();
    let groups = read.to_groups(&base()).groups;
    let missing = |v: &[f64]| -> Vec<usize> { (0..v.len()).filter(|&i| v[i].is_nan()).collect() };
    let [back, chi] = &groups[..] else {
        panic!("{} groups", groups.len());
    };
    assert_eq!(missing(&back.group.mu), gaps);
    assert_eq!(missing(chi.group.chi.as_ref().unwrap()), [1]);
}

/// So is one with a point that has no energy, or no k, and each group whose
/// background standard it is: one below the edge leaves it a χ(k) here. The
/// arrays Athena computes nothing from are not looked at.
#[test]
fn a_group_with_points_without_an_energy_is_named_in_a_save() {
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    project.records.push(project.records[1].clone());
    project.records[2].key = "xanes".to_owned();
    let key = project.records[0].key.clone();
    for (r, label) in project.records.iter_mut().zip(["scan", "served", "xanes"]) {
        r.set_arg("label", label);
        (r.i0, r.signal) = (Some(r.y.clone()), Some(r.y.clone()));
        r.stddev = Some(vec![0.1; r.y.len()]);
    }
    project.records[1].set_arg("bkg_stan", key.as_str());
    project.records[2].set_arg("bkg_stan", key.as_str());
    project.records[2].set_arg("is_xanes", "1");
    let foil = project.records[0].y.clone();
    let n = foil.len();
    let save = |at: usize, energy: f64, mu: f64, others: f64| {
        let mut project = project.clone();
        let r = &mut project.records[0];
        (r.x[at], r.y[at]) = (energy, mu);
        for array in [&mut r.i0, &mut r.signal, &mut r.stddev] {
            array.as_mut().unwrap()[at] = others;
        }
        let reduced = project.to_groups(&base()).reduce(|| {}).groups;
        let mut groups: Vec<XasGroup> = reduced.into_iter().map(|(g, _)| g).collect();
        groups[0].reference = Some(Foil {
            mu: foil.clone(),
            e0: None,
            athena: None,
        });
        AthenaProject::from_groups(&groups, &base(), "test")
    };
    let (e, mu) = (project.records[0].x[n - 1], project.records[0].y[n - 1]);
    for others in [1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(save(n - 1, e, mu, others).notes, [""; 0], "{others}");
    }
    let wrong = |label: &str, gaps: &str| {
        format!(
            "'{label}': {gaps}, saved as they are; Athena computes the group wrong or not at all"
        )
    };
    let served = |label: &str, gaps: &str| {
        format!(
            "'{label}': its χ(k) background standard 'scan' may have another χ(k) in Athena: \
             'scan' has {gaps}"
        )
    };
    for (at, energy) in [
        (n - 1, f64::NAN),
        (n - 1, f64::INFINITY),
        (0, f64::NEG_INFINITY),
    ] {
        let no_energy = format!("no energy at 1 of its {n} points");
        for (mu, gaps) in [
            (mu, no_energy.clone()),
            (
                f64::NAN,
                format!("no energy at 1 and no value at 1 of its {n} points"),
            ),
        ] {
            let saved = save(at, energy, mu, 1.0);
            let mut told = vec![wrong("scan", &gaps), wrong("  Ref scan", &no_energy)];
            if at == 0 {
                told.extend(["served", "xanes"].map(|g| served(g, &gaps)));
            }
            assert_eq!(saved.notes, told, "{energy}");
            let read = AthenaProject::parse(&saved.project.to_text()).unwrap();
            let back = &read.records[0].x;
            assert_eq!(back.iter().filter(|e| !e.is_finite()).count(), 1);
        }
    }

    for k in [f64::NAN, f64::INFINITY] {
        let wave = XasGroup::from_chi("wave", vec![0.0, 0.05, k], vec![0.1, 0.3, 0.2]);
        let saved = AthenaProject::from_groups([&wave], &base(), "test");
        assert_eq!(saved.notes, [wrong("wave", "no k at 1 of its 3 points")]);
    }
}

/// An E0 set outside the energies is saved as it was set, of a group and of its
/// foil; read, the group is computed at the one found, as it was.
#[test]
fn an_e0_outside_the_energies_is_saved_as_set() {
    let project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let read = project.to_groups(&base()).groups.remove(0).group;
    let mut p = base();
    p.autobk.nclamp = 5;
    let scan = |label: &str, set: Option<f64>, foil: Option<Option<f64>>| {
        let mut g = XasGroup::from_mu(label, read.energy.clone(), read.mu.clone());
        g.reference = foil.map(|e0| Foil {
            mu: read.mu.clone(),
            e0,
            athena: None,
        });
        let mut p = p.clone();
        p.pre.e0 = set;
        reduce_group(&mut g, &p.pre, &p.autobk, &p.ft, &p.xftr, 0.0).unwrap();
        g
    };
    let (first, last) = (read.energy[0], *read.energy.last().unwrap());
    let mut uncomputed = scan("not computed", Some(last + 0.5), None);
    uncomputed.clear_derived();
    let mut record = project.clone();
    record.records[0].set_arg("bkg_e0", "5000");
    record.records[0].set_arg("label", "record");
    let groups = [
        scan("auto", None, Some(None)),
        scan("inside", Some(8980.0), Some(Some(8979.0))),
        scan("below", Some(first - 0.5), None),
        scan("foil", None, Some(Some(100.0))),
        uncomputed,
        record.to_groups(&base()).groups.remove(0).group,
    ];
    let saved = AthenaProject::from_groups(&groups, &base(), "test");
    assert_eq!(saved.notes, [""; 0]);

    let back = AthenaProject::parse(&saved.project.to_text()).unwrap();
    let back = back.to_groups(&base()).reduce(|| {});
    let set = |i: usize| back.groups[i].0.reduced_with.as_ref().unwrap().pre.e0;
    assert_eq!(
        [0, 1, 2, 3, 4, 5].map(set),
        [
            Some(8977.58),
            Some(8980.0),
            Some(first - 0.5),
            Some(8977.58),
            Some(last + 0.5),
            Some(5000.0)
        ]
    );
    let below = &back.groups[2].0;
    assert_eq!(below.e0, Some(8977.58));
    assert_eq!(computed(below), computed(&groups[2]));
    let foils = |i: usize| back.groups[i].0.reference.as_ref().unwrap().e0;
    assert_eq!((foils(1), foils(3)), (Some(8979.0), Some(100.0)));
}

/// Its energies, step, pre-edge and post-edge curves and χ(k), if computed.
type Computed = (Vec<f64>, Option<f64>, [Option<Vec<f64>>; 3]);

fn computed(g: &XasGroup) -> Computed {
    let curves = [&g.pre_edge, &g.post_edge, &g.chi].map(Clone::clone);
    (g.energy.clone(), g.edge_step, curves)
}

/// A project holds the ranges and the post-edge order that were set, wherever
/// the data end, and those on auto as found: read, the group computes as it
/// did.
#[test]
fn a_saved_project_holds_the_ranges_set_not_the_ones_they_were_cut_to() {
    let ends = |p: &PreEdgeParams| [p.pre1, p.pre2, p.norm1, p.norm2];
    let cases = range_cases();
    let mut wrong = Vec::new();
    for (case, g) in &cases {
        let set = ends(&g.reduced_with.as_ref().unwrap().pre);
        let saved = AthenaProject::from_groups([g], &base(), "test").project;
        let read = AthenaProject::parse(&saved.to_text()).unwrap();
        let read = read.to_groups(&base()).reduce(|| {}).groups.remove(0).0;
        let held = ends(&read.reduced_with.as_ref().unwrap().pre);
        let kept = set.iter().zip(held).all(|(s, h)| s.is_none() || *s == h);
        if !kept || computed(&read) != computed(g) {
            wrong.push(format!(
                "{case}: step {:?} is {:?}",
                g.edge_step, read.edge_step
            ));
        }
    }
    let n = wrong.len();
    assert!(
        wrong.is_empty(),
        "{n} of {}:\n{}",
        cases.len(),
        wrong.join("\n")
    );
}

/// The Cu foil's first `points` from each place a save takes settings from:
/// its record, settings it was reduced with, or none; `set` is their E0 and
/// `step` their fixed edge step.
fn saved_sources(points: usize, set: f64, step: f64) -> Vec<(&'static str, XasGroup)> {
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    project.records.truncate(1);
    let r = &mut project.records[0];
    r.x.truncate(points);
    r.y.truncate(points);
    (r.i0, r.signal, r.stddev) = (None, None, None);
    let read = |args: &[(&str, &str)]| {
        let mut project = project.clone();
        for &(k, v) in args {
            project.records[0].set_arg(k, v);
        }
        project.to_groups(&base()).groups.remove(0).group
    };
    let record = read(&[]);
    let plain = XasGroup::from_mu("plain", record.energy.clone(), record.mu.clone());
    let with = |g: &XasGroup, e0: Option<f64>, step: Option<f64>| {
        let mut p = base();
        p.autobk.nclamp = 5;
        (p.pre.e0, p.pre.step) = (e0, step);
        let mut g = g.clone();
        g.reduced_with = Some(p);
        g
    };
    let step = Some(step);
    vec![
        ("record", record.clone()),
        ("record, no E0", read(&[("bkg_e0", "0")])),
        ("record, fixed step", read(&[("bkg_fixstep", "1")])),
        ("none", plain.clone()),
        ("reduced, E0", with(&plain, Some(set), None)),
        ("reduced, auto", with(&plain, None, None)),
        ("reduced, E0 and step", with(&plain, Some(set), step)),
        ("record reduced, E0", with(&record, Some(set), None)),
        ("record reduced, auto", with(&record, None, None)),
        ("record reduced, step", with(&record, None, step)),
    ]
}

/// Ranges on auto have no number without an edge: a save does not give the
/// group those of the record it was read from.
#[test]
fn a_range_on_auto_without_an_edge_is_not_the_records() {
    for (name, g) in saved_sources(12, 8790.0, 2.0) {
        let auto = g.reduced_with.is_some();
        let saved = AthenaProject::from_groups([&g], &base(), "test").project;
        let read = saved.to_groups(&base()).groups.remove(0).params.pre;
        let ranges = [read.pre1, read.pre2, read.norm1, read.norm2];
        let set = !auto && g.athena.is_some();
        assert_eq!(ranges.map(|v| v.is_some()), [set; 4], "{name}: {ranges:?}");
    }
}

/// A group that only `normalize` computed does not tell which of its ranges
/// were set, so those it was computed with are saved, not the fallback's.
#[test]
fn a_group_normalized_alone_is_saved_with_the_ranges_it_shows() {
    let mut g = cu_foil_within(-150.0, 700.0, 1.0);
    let ranges = |norm1: f64, norm2: f64, order: usize| PreEdgeParams {
        norm1: Some(norm1),
        norm2: Some(norm2),
        nnorm: Some(order),
        ..PreEdgeParams::default()
    };
    normalize(&mut g, &ranges(50.0, 200.0, 1)).unwrap();
    let mut fallback = base();
    fallback.pre = ranges(150.0, 600.0, 2);
    let saved = AthenaProject::from_groups([&g], &fallback, "test").project;
    let read = saved.to_groups(&base()).reduce(|| {}).groups.remove(0).0;
    assert_eq!((read.norm1, read.norm2), (Some(50.0), Some(200.0)));
    assert_eq!((read.nnorm, read.edge_step), (Some(1), g.edge_step));
}

/// A group whose edge is not found is saved with its own E0 and step, not
/// those of the record it was read from, and the note tells which.
#[test]
fn a_save_note_tells_the_e0_and_step_held_without_an_edge() {
    let old = 2.2987522766566517;
    let expected = [
        ("record", Some(8977.58), Some(old)),
        ("record, no E0", None, Some(old)),
        ("record, fixed step", Some(8977.58), Some(old)),
        ("none", None, None),
        ("reduced, E0", Some(8790.0), None),
        ("reduced, auto", None, None),
        ("reduced, E0 and step", Some(8790.0), Some(2.0)),
        ("record reduced, E0", Some(8790.0), None),
        ("record reduced, auto", None, None),
        ("record reduced, step", None, Some(2.0)),
    ];
    let mut cases: Vec<_> = saved_sources(3, 8790.0, 2.0)
        .into_iter()
        .zip(expected)
        .map(|((what, g), (of, e0, step))| {
            assert_eq!(what, of);
            (what, g, 0, e0, step)
        })
        .collect();
    let (_, record, ..) = cases[0].clone();
    for (what, e0, step) in [
        ("foil", Some(8977.58), Some(old)),
        ("foil, another E0", Some(8790.0), None),
        ("foil, no E0", None, None),
    ] {
        let mut g = record.clone();
        g.reference = Some(Foil {
            mu: g.mu.clone(),
            e0,
            athena: g.athena.clone(),
        });
        cases.push((what, g, 1, e0, step));
    }

    let mut fallback = base();
    (fallback.pre.e0, fallback.pre.step) = (Some(8788.0), Some(3.0));
    fallback.autobk.nclamp = 5;
    for (what, g, at, e0, step) in cases {
        let saved = AthenaProject::from_groups([&g], &fallback, "test");
        let r = &saved.project.records[at];
        let held = r.arg_f64("bkg_e0").filter(|&e0| e0 != 0.0);
        assert_eq!((held, r.arg_f64("bkg_step")), (e0, step), "{what}");
        let note = format!(
            "'{}': its edge was not found; it is saved with {} and {}",
            r.arg_str("label").unwrap(),
            e0.map_or("no E0".to_owned(), |v| format!("E0 {v:.2} eV")),
            match step {
                None => "no edge step",
                Some(2.0) => "edge step 2.0000",
                _ => "edge step 2.298752277",
            }
        );
        assert_eq!(saved.notes[at], note, "{what}");
        assert_eq!(saved.notes.len(), at + 1, "{what}");

        if at == 0 {
            let back = AthenaProject::parse(&saved.project.to_text()).unwrap();
            let pre = back.to_groups(&base()).groups.remove(0).params.pre;
            let fixed = match (&g.reduced_with, what) {
                (Some(p), _) => p.pre.step,
                (None, "record, fixed step") => step,
                _ => None,
            };
            assert_eq!((pre.e0, pre.step), (e0, fixed), "{what}");
        }
    }
}

/// What a save names as left out is not in the file, and what it names as
/// held is all the file holds.
#[test]
fn a_save_note_names_the_columns_its_records_hold() {
    let columns = [
        (false, false, false, "μ(E)"),
        (true, false, false, "μ(E), I0"),
        (true, true, false, "μ(E), I0, signal"),
        (false, false, true, "μ(E), spread"),
        (true, true, true, "μ(E), I0, signal, spread"),
    ];
    for (what, g) in saved_sources(usize::MAX, 8980.0, 2.0) {
        for (i0, signal, stddev, held) in columns {
            let mut g = g.clone();
            let column = |has: bool| has.then(|| vec![1.5; g.mu.len()]);
            let (i0, signal, stddev) = (column(i0), column(signal), column(stddev));
            let none = AthenaProject::from_groups([&g], &base(), "test").notes;
            (g.it, g.iflu, g.iref) = (column(true), column(true), column(true));
            (g.i0, g.signal, g.stddev) = (i0.clone(), signal.clone(), stddev.clone());
            let saved = AthenaProject::from_groups([&g], &base(), "test");
            let note = format!("It, If, Iref not saved: the project holds only {held}");
            assert_eq!(saved.notes, [none, vec![note]].concat(), "{what}");

            let back = AthenaProject::parse(&saved.project.to_text()).unwrap();
            let back = back.to_groups(&base()).groups.remove(0).group;
            assert_eq!((back.i0, back.signal, back.stddev), (i0, signal, stddev));
            assert_eq!((back.it, back.iflu, back.iref), (None, None, None));
        }
    }
}

/// Each note of a value saved as another, or kept, names what the record
/// holds, wherever the settings are from.
#[test]
fn a_save_note_of_another_value_names_the_one_held() {
    for (what, mut g) in saved_sources(usize::MAX, 8980.0, 2.0) {
        let mut p = g.reduced_with.clone().unwrap_or_else(base);
        (p.pre.nnorm, p.autobk.nclamp) = (Some(3), 2);
        (p.autobk.clamp_hi, p.autobk.rbkg) = (2.5, f64::NAN);
        (p.autobk.win, p.ft.window) = (Window::Fha, Window::Bes);
        (p.ft.kmin, p.xftr.dr) = (f64::INFINITY, f64::NAN);
        if g.reduced_with.is_some() {
            g.reduced_with = Some(p.clone());
        }
        g.importance = Some(f64::NAN);
        g.energy_shift_error = Some(f64::NAN);
        g.mu[7] = f64::NAN;
        g.reference = Some(Foil {
            mu: vec![f64::NAN; g.mu.len()],
            e0: None,
            athena: None,
        });
        let saved = AthenaProject::from_groups([&g], &p, "test");
        let [r] = &saved.project.records[..] else {
            panic!("{what}: the foil is saved");
        };
        let told = |text: &str| saved.notes.iter().any(|n| n.contains(text));
        let held = |key: &str| r.arg_str(key).unwrap_or("not set").to_owned();
        assert!(r.y[7].is_nan() && told("no value at 1 of its 612 points, saved as they are"));
        assert!(told(
            "reference foil has no value at its energies and is not saved"
        ));
        assert_eq!(held("reference"), "", "{what}");

        let of_a_record = g.reduced_with.is_none() && g.athena.is_some();
        for key in ["importance", "bkg_delta_eshift"] {
            assert!(told(&format!("{key} stays {}", held(key))), "{what}: {key}");
        }
        for key in ["bkg_rbkg", "fft_kmin", "bft_dr"] {
            let kept = told(&format!("{key} stays {}", held(key)));
            assert_eq!(kept, !of_a_record, "{what}: {key}");
        }
        for (text, key, value) in [
            ("order 3 is saved as 2", "bkg_nnorm", "3"),
            ("is saved as Athena's hanning", "bkg_kwindow", "hanning"),
            (
                "is saved as Athena's kaiser-bessel",
                "fft_kwindow",
                "kaiser-bessel",
            ),
            ("Athena reads it as 2", "bkg_clamp2", "2.5"),
            ("other than 5, which Athena always uses", "bkg_nclamp", "5"),
        ] {
            assert_eq!(told(text), !of_a_record, "{what}: {text}");
            assert!(of_a_record || held(key) == value, "{what}: {key}");
        }
    }
}

/// A record's points are read in ascending order, whatever order the project
/// has them in, and saved so.
#[test]
fn records_are_read_in_ascending_order() {
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    project.records.truncate(1);
    let reduced = project.to_groups(&base()).reduce(|| {}).groups.remove(0).0;
    let spectrum = project.records.remove(0);
    let record = |key: &str, x: &[f64], y: &[f64], args: &[(&str, &str)]| {
        let mut r = spectrum.clone();
        let column = |a: f64| Some((0..x.len()).map(|i| a + i as f64).collect());
        r.key = key.to_owned();
        (r.x, r.y) = (x.to_vec(), y.to_vec());
        (r.i0, r.signal, r.stddev) = (column(1e3), column(2e3), column(3e3));
        r.set_arg("label", key);
        for &(k, v) in args {
            r.set_arg(k, v);
        }
        r
    };
    let (e, mu) = (&spectrum.x, &spectrum.y);
    let (k, chi) = (reduced.k.unwrap(), reduced.chi.unwrap());
    let foil: Vec<f64> = mu.iter().map(|v| 0.5 * v + 0.1).collect();
    let link = |to| [("reference", to), ("referencegroup", to)];
    project.records = vec![
        record("mu", e, mu, &link("foil")),
        record("foil", e, &foil, &link("mu")),
        record("norm", e, &reduced.norm.unwrap(), &[("is_nor", "1")]),
        record("chi", &k, &chi, &[("is_xmu", "0"), ("is_chi", "1")]),
    ];
    let foil = &mut project.records[1];
    foil.set_arg("label", "  Ref mu");
    (foil.i0, foil.signal, foil.stddev) = (None, None, None);
    let read = |p: &AthenaProject| {
        let read = p.to_groups(&base());
        assert_eq!(read.notes, [""; 0]);
        let reduced = read.reduce(|| {}).groups;
        assert_eq!(reduced.len(), 3);
        reduced
    };
    let rising = read(&project);
    let of_chi = &rising[2].0;
    assert_eq!((&of_chi.k, &of_chi.chi), (&Some(k), &Some(chi)));
    let save = |groups: &[(XasGroup, _)]| {
        let groups = groups.iter().map(|(g, _): &(XasGroup, _)| g);
        AthenaProject::from_groups(groups, &base(), "test").project
    };
    let falling = |n: usize| (0..n).rev().collect::<Vec<_>>();
    let mixed = |n: usize| (0..n).step_by(2).chain((1..n).step_by(2)).collect();
    for (what, order) in [
        ("falling", falling as fn(usize) -> Vec<usize>),
        ("mixed", mixed),
    ] {
        for only in [None, Some(1)] {
            let mut other = project.clone();
            for (i, r) in other.records.iter_mut().enumerate() {
                if only.is_none_or(|only| only == i) {
                    let order = order(r.x.len());
                    for a in arrays(r) {
                        *a = order.iter().map(|&i| a[i]).collect();
                    }
                }
            }
            let other = read(&other);
            for ((g, _), (of, _)) in other.iter().zip(&rising) {
                let what = format!("{what}, {only:?}: {}", g.label);
                assert_eq!((&g.energy, &g.mu), (&of.energy, &of.mu), "{what}");
                assert_eq!((&g.i0, &g.signal), (&of.i0, &of.signal), "{what}");
                assert_eq!(g.stddev, of.stddev, "{what}");
                assert_eq!((&g.k, &g.chi), (&of.k, &of.chi), "{what}");
                assert!(of.chir_mag.is_some(), "{what}");
                assert_eq!((g.e0, &g.chir_mag), (of.e0, &of.chir_mag), "{what}");
                let foil = |g: &XasGroup| g.reference.as_ref().map(|f| (f.e0, f.mu.clone()));
                assert_eq!(foil(g), foil(of), "{what}");
                assert_eq!(foil(g).is_some(), g.label == "mu", "{what}");
            }
            let saved = save(&other);
            assert_eq!(saved, save(&rising), "{what}, {only:?}");
            assert!(saved.records.iter().all(|r| r.x.is_sorted()));
        }
    }
}

/// The Cu foil's first record with an I0, a signal and a spread, in rising
/// energy, or in falling.
fn cu_foil(falling: bool) -> AthenaProject {
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    project.records.truncate(1);
    let r = &mut project.records[0];
    let column = |a: f64| (0..r.x.len()).map(|i| a + i as f64).collect::<Vec<_>>();
    let (i0, signal, stddev) = (column(1e3), column(2e3), column(3e3));
    (r.i0, r.signal, r.stddev) = (Some(i0), Some(signal), Some(stddev));
    if falling {
        arrays(r).into_iter().for_each(|a| a.reverse());
    }
    project
}

/// Its x, y, I0, signal and spread.
fn arrays(r: &mut AthenaRecord) -> Vec<&mut Vec<f64>> {
    let rest = [&mut r.i0, &mut r.signal, &mut r.stddev];
    let mut arrays = vec![&mut r.x, &mut r.y];
    arrays.extend(rest.into_iter().flatten());
    arrays
}

/// What a group has of a record's arrays.
fn arrays_read(g: &XasGroup) -> [Option<Vec<f64>>; 5] {
    let (energy, mu) = (Some(g.energy.clone()), Some(g.mu.clone()));
    [energy, mu, g.i0.clone(), g.signal.clone(), g.stddev.clone()]
}

/// A record in order is read as it is, two points at one energy too; one
/// value that is no number leaves every other where it was.
#[test]
fn records_with_a_gap_keep_every_other_point() {
    let mut rising = cu_foil(false);
    rising.records[0].x[299] = rising.records[0].x[298];
    let own: Vec<Vec<f64>> = arrays(&mut rising.records[0])
        .into_iter()
        .map(|a| a.clone())
        .collect();
    let read = |p: &AthenaProject| {
        let g = p.to_groups(&base()).groups.remove(0).group;
        arrays_read(&g).map(Option::unwrap)
    };
    assert_eq!(read(&rising).to_vec(), own);

    let n = own[0].len();
    for falling in [false, true] {
        for (array, at) in [1, 2, 3, 4].into_iter().flat_map(|a| [(a, 0), (a, 298)]) {
            let mut project = cu_foil(falling);
            let place = if falling { n - 1 - at } else { at };
            let whole = read(&project);
            arrays(&mut project.records[0])[array][place] = f64::NAN;
            for (i, (now, whole)) in read(&project).iter().zip(&whole).enumerate() {
                let gaps: Vec<usize> = (0..n).filter(|&j| now[j] != whole[j]).collect();
                let expected = if i == array { vec![at] } else { vec![] };
                assert_eq!(gaps, expected, "array {array} at {at}: {i}, {falling}");
                assert!(gaps.iter().all(|&j| now[j].is_nan()));
            }
        }
    }
}

/// A point whose energy is no number goes to an end, and the others compute
/// as without it. At +∞ or NaN that is the last, which a background, fitted
/// up to the last energy, refuses.
#[test]
fn records_with_an_energy_that_is_no_number_compute_as_without_it() {
    let reduce = |p: &AthenaProject| p.to_groups(&base()).reduce(|| {}).groups.remove(0);
    for at in [0, 100, 149, 298, 611] {
        let mut without = cu_foil(false);
        for a in arrays(&mut without.records[0]) {
            a.remove(at);
        }
        let (without, done) = reduce(&without);
        done.unwrap();
        assert!(without.e0.is_some() && without.chir_mag.is_some());
        for energy in [f64::NEG_INFINITY, f64::INFINITY, f64::NAN] {
            let mut project = cu_foil(false);
            project.records[0].x[at] = energy;
            let (g, done) = reduce(&project);
            let what = format!("{energy} at {at}");
            assert_eq!(
                (g.e0, g.edge_step),
                (without.e0, without.edge_step),
                "{what}"
            );
            if energy == f64::NEG_INFINITY {
                done.unwrap();
                assert_eq!((&g.k, &g.chi), (&without.k, &without.chi), "{what}");
                assert_eq!(g.chir_mag, without.chir_mag, "{what}");
            } else {
                let refused = done.unwrap_err().to_string();
                assert!(refused.contains("energy"), "{what}: {refused}");
                assert_eq!((g.chi, g.chir_mag), (None, None), "{what}");
            }
        }
    }
}

/// An array that does not run along x is not read, and the rest is sorted;
/// where y does not, there are no points to sort.
#[test]
fn records_with_an_array_of_another_length_are_sorted_without_it() {
    let whole = arrays_read(&cu_foil(false).to_groups(&base()).groups[0].group);
    let resize = |a: &mut Vec<f64>, longer: bool| {
        if longer {
            a.push(0.5);
        } else {
            a.pop();
        }
    };
    for longer in [false, true] {
        for (array, name) in [(2, "i0"), (3, "signal"), (4, "stddev")] {
            let mut project = cu_foil(true);
            resize(arrays(&mut project.records[0])[array], longer);
            let read = project.to_groups(&base());
            let n = if longer { 613 } else { 611 };
            let note =
                format!("'cu_foil': its {name} has {n} points for 612 energies, so it is not read");
            assert_eq!(read.notes, [note]);
            let mut expected = whole.clone();
            expected[array] = None;
            assert_eq!(arrays_read(&read.groups[0].group), expected);
        }
        let mut project = cu_foil(true);
        resize(&mut project.records[0].y, longer);
        let g = project.to_groups(&base()).groups.remove(0).group;
        let r = &project.records[0];
        assert_eq!((&g.energy, &g.mu), (&r.x, &r.y));
    }
}

/// Points at one energy keep the file's order.
#[test]
fn records_read_in_ascending_order_keep_equal_points_as_written() {
    let record = AthenaRecord {
        key: "abcde".to_owned(),
        args: vec![("is_xmu".to_owned(), "1".into())],
        x: vec![9003.0, 9002.0, 9001.0, 9002.0],
        y: vec![0.3, 0.21, 0.1, 0.22],
        i0: Some(vec![3.0, 2.1, 1.0, 2.2]),
        ..Default::default()
    };
    let project = AthenaProject {
        records: vec![record],
        ..Default::default()
    };
    let g = project.to_groups(&base()).groups.remove(0).group;
    assert_eq!(g.energy, [9001.0, 9002.0, 9002.0, 9003.0]);
    assert_eq!(g.mu, [0.1, 0.21, 0.22, 0.3]);
    assert_eq!(g.i0, Some(vec![1.0, 2.1, 2.2, 3.0]));
}

/// Two readings of one project, both reduced, have twin standards of the
/// same χ(k): each saved group names the standard of its own reading.
#[test]
fn a_standard_is_named_from_its_own_reading() {
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let key = project.records[0].key.clone();
    project.records[1].set_arg("bkg_stan", key.as_str());
    let reading = || {
        let mut groups: Vec<XasGroup> = project
            .to_groups(&base())
            .reduce(|| {})
            .groups
            .into_iter()
            .map(|(g, _)| g)
            .collect();
        groups.truncate(2);
        groups
    };
    let (one, two) = (reading(), reading());
    let saved = AthenaProject::from_groups(one.iter().chain(&two), &base(), "test");
    let r = &saved.project.records;
    assert_eq!(r[1].arg_str("bkg_stan"), Some(r[0].key.as_str()));
    assert_eq!(r[3].arg_str("bkg_stan"), Some(r[2].key.as_str()));
}

/// The χ(k) of a record that is a group's reference foil serves as a
/// background standard as any record's does, from its own settings, and the
/// save names it again. While it does, it has no standard of its own.
#[test]
fn a_reference_foil_is_a_background_standard() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let read = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let record = |of: usize, key: &str, label: &str, stan: &str| {
        let mut r = read.records[of].clone();
        r.key = key.to_owned();
        r.set_arg("label", label);
        r.set_arg("bkg_stan", stan);
        r
    };
    let project = |foil_label: &str, foil_standard: &str| {
        let mut foil = record(0, "foil", foil_label, foil_standard);
        foil.set_arg("bkg_rbkg", 1.4);
        (foil.i0, foil.signal) = (None, None);
        let mut data = record(1, "data", "data", "foil");
        for (r, to) in [(&mut foil, "data"), (&mut data, "foil")] {
            r.set_arg("reference", to);
        }
        let mut xanes = record(1, "xanes", "xanes", "foil");
        xanes.set_arg("is_xanes", "1");
        AthenaProject {
            records: vec![
                foil,
                data,
                record(1, "other", "other", "foil"),
                xanes,
                record(1, "extra", "extra", "None"),
            ],
            ..read.clone()
        }
    };
    let reduce = |p: &AthenaProject| {
        let imported = p.to_groups(&base());
        let (total, done) = (imported.groups.len(), AtomicUsize::new(0));
        let reduced = imported.reduce(|| {
            done.fetch_add(1, Ordering::Relaxed);
        });
        assert_eq!(done.into_inner(), total);
        assert!(reduced.groups.iter().all(|(_, done)| done.is_ok()));
        let groups: Vec<XasGroup> = reduced.groups.into_iter().map(|(g, _)| g).collect();
        (groups, reduced.notes)
    };
    let standard = |g: &XasGroup| {
        let bk = &g.reduced_with.as_ref().unwrap().autobk;
        (bk.k_std.clone(), bk.chi_std.clone())
    };

    for foil_standard in ["None", "extra", "gone"] {
        // Named as no foil is, it stays a group, whose χ(k) is the one to use.
        let (apart, told) = reduce(&project("foil", foil_standard));
        let (groups, notes) = reduce(&project("  Ref data", foil_standard));
        let told: Vec<String> = (told.iter().filter(|n| !n.contains("tied")))
            .map(|n| n.replace("'foil'", "'  Ref data'"))
            .collect();
        assert_eq!(notes, told);
        assert_eq!(notes.is_empty(), foil_standard == "None", "{notes:?}");
        assert_eq!((apart.len(), groups.len()), (5, 4));
        assert!(groups[0].reference.is_some());
        for (g, apart) in groups.iter().zip(&apart[1..]) {
            assert_eq!(g.label, apart.label);
            assert_eq!(g.chi, apart.chi, "{}", g.label);
            assert_eq!(standard(g), standard(apart), "{}", g.label);
        }

        let saved = AthenaProject::from_groups(&groups, &base(), "test");
        assert_eq!(saved.notes, [""; 0]);
        let stans: Vec<_> = (saved.project.records.iter())
            .map(|r| (r.key.as_str(), r.arg_str("bkg_stan").unwrap()))
            .collect();
        assert_eq!(
            stans,
            [
                ("data", "foil"),
                ("foil", "None"),
                ("other", "foil"),
                ("xanes", "foil"),
                ("extra", "None")
            ]
        );
        let (again, notes) = reduce(&saved.project);
        assert_eq!(notes, [""; 0]);
        for (g, again) in groups.iter().zip(again) {
            assert_eq!(g.chi, again.chi, "{}", g.label);
        }
    }

    let (mut groups, _) = reduce(&project("  Ref data", "None"));
    let named = |groups: &[&XasGroup]| {
        let saved = AthenaProject::from_groups(groups.iter().copied(), &base(), "test");
        let other = saved.project.records.iter().find(|r| r.key == "other");
        let stan = other.unwrap().arg_str("bkg_stan").unwrap().to_owned();
        (stan, saved.notes)
    };
    let lost = "'other': its χ(k) background standard is not a group saved with it, \
                so Athena will not use it";
    assert_eq!(
        named(&[&groups[1]]),
        ("None".to_owned(), vec![lost.to_owned()])
    );
    let mut again = |with: &dyn Fn(&mut ReduceParams)| {
        let mut p = groups[1].reduced_with.clone().unwrap();
        with(&mut p);
        reduce_group(&mut groups[1], &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0).unwrap();
        named(&[&groups[0], &groups[1]])
    };
    assert_eq!(again(&|p| p.autobk.rbkg = 1.2), ("foil".to_owned(), vec![]));
    let none = again(&|p| (p.autobk.k_std, p.autobk.chi_std) = (None, None));
    assert_eq!(none, ("None".to_owned(), vec![]));
}

/// Whoever opens a project is told what is known of the χ(k) of a standard with
/// each group it serves: a foil taken into its group has nobody else to say it.
#[test]
fn what_is_known_of_a_standard_is_told_with_the_groups_it_serves() {
    let read = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let above = |i: i32| f64::from(if i < 9 { 10 * i - 100 } else { 4 * i - 46 });
    let mu = |e: f64| {
        let k = (0.2624683 * e.max(0.0)).sqrt();
        let wave = 3.0 * (4.4 * k + 0.5).sin() * (-0.1 * k).exp() / (1.0 + k);
        0.2 + 1.0 / (1.0 + (-e / 1.5).exp()) + wave - 0.0005 * e.max(0.0)
    };
    let mut few = read.records[0].clone();
    few.x = (0..27).map(|i| 8979.0 + above(i)).collect();
    few.y = (0..27).map(|i| mu(above(i))).collect();
    few.stddev = None;
    let gives_up = [
        ("bkg_e0", "8979"),
        ("bkg_step", "1"),
        ("bkg_fixstep", "1"),
        ("bkg_clamp1", "0"),
        ("bkg_clamp2", "1000"),
        ("bkg_rbkg", "1"),
        ("bkg_spl1", "0"),
        ("bkg_spl2", "20"),
        ("bkg_kw", "1"),
        ("bkg_kwindow", "hanning"),
        ("bkg_dk", "0.1"),
    ];
    let mut base = base();
    base.autobk.nfft = 512;

    type Args<'a> = &'a [(&'a str, &'a str)];
    let notes = |foil: &AthenaRecord, args: Args, label: &str| {
        let record = |of: &AthenaRecord, key: &str, label: &str, standard: &str| {
            let mut r = of.clone();
            r.key = key.to_owned();
            (r.i0, r.signal) = (None, None);
            r.set_arg("label", label);
            r.set_arg("bkg_stan", standard);
            r
        };
        let served = |key: &str| record(&read.records[1], key, key, "foil");
        let mut records = vec![
            record(foil, "foil", label, "None"),
            served("data"),
            served("other"),
            served("xanes"),
        ];
        for (key, value) in args {
            records[0].set_arg(key, *value);
        }
        records[0].set_arg("reference", "data");
        records[1].set_arg("reference", "foil");
        records[3].set_arg("is_xanes", "1");
        let project = AthenaProject {
            records,
            ..read.clone()
        };
        let reduced = project.to_groups(&base).reduce(|| {});
        for (g, done) in &reduced.groups {
            assert!(done.is_ok(), "{args:?}: {}: {done:?}", g.label);
        }
        let labels = reduced.groups.iter().map(|(g, _)| g.label.clone());
        let labels: Vec<String> = labels.collect();
        let mut told = reduced.notes;
        told.retain(|note| note.contains("standard"));
        (labels, told)
    };

    let cases: [(&AthenaRecord, Args, Option<&str>); 5] = [
        (&read.records[0], &[], None),
        (
            &read.records[0],
            &[("bkg_e0", "5000")],
            Some("E0 5000.00 eV is outside its energies: computed at "),
        ),
        // A peak between two points of the k grid.
        (
            &read.records[0],
            &[
                ("bkg_kwindow", "gaussian"),
                ("bkg_dk", "0.0005"),
                ("bkg_spl1", "0"),
                ("bkg_spl2", "10.05"),
                ("bkg_clamp1", "0"),
                ("bkg_clamp2", "0"),
            ],
            Some("the background was not fitted to χ(R) below rbkg: its "),
        ),
        // Its transform serves nobody.
        (
            &read.records[0],
            &[("fft_kmin", "90"), ("fft_kmax", "99")],
            None,
        ),
        (
            &few,
            &gives_up,
            Some("the search for the background gave up after "),
        ),
    ];
    for (foil, args, said) in cases {
        for (label, stays) in [("foil", true), ("  Ref data", false)] {
            let (labels, told) = notes(foil, args, label);
            assert_eq!(labels.contains(&label.to_owned()), stays);
            let want: Vec<String> = (said.iter())
                .flat_map(|said| {
                    ["data", "other", "xanes"]
                        .map(|g| format!("'{g}': its background standard '{label}': {said}"))
                })
                .collect();
            assert_eq!(told.len(), want.len(), "{args:?}: {told:?}");
            for (told, want) in told.iter().zip(&want) {
                assert!(told.starts_with(want), "{told}\n{want}");
            }
        }
    }
}

/// A group whose standard's χ(k) has been computed anew is not saved as if
/// its background had been computed with that.
#[test]
fn a_standard_computed_anew_is_not_the_one_used() {
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let key = project.records[0].key.clone();
    project.records[1].set_arg("bkg_stan", key.as_str());
    project.records.truncate(2);
    let reduced = project.to_groups(&base()).reduce(|| {}).groups;
    let mut groups: Vec<XasGroup> = reduced.into_iter().map(|(g, _)| g).collect();
    let mut p = groups[0].reduced_with.clone().unwrap();
    p.autobk.rbkg += 0.4;
    reduce_group(&mut groups[0], &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0).unwrap();
    let saved = AthenaProject::from_groups(&groups, &base(), "test");
    assert_eq!(saved.notes.len(), 1, "{:?}", saved.notes);
    assert_eq!(saved.project.records[1].arg_str("bkg_stan"), Some("None"));
}

/// A record never computed, calibrated, is saved with the E0 the
/// calibration gives it, as Athena sets its `bkg_e0`, and keeps its kind.
#[test]
fn a_record_never_computed_keeps_its_calibrated_e0() {
    use feffit::xasdata::Stages;
    use feffit::xasdata::process::align::{AlignWith, calibrate_group};
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let mut raw = project.records[0].clone();
    raw.set_arg("is_xmu", "0");
    project.records = vec![raw];
    let (mut g, _) = project.to_groups(&base()).reduce(|| {}).groups.remove(0);

    let (_, edge) = AlignWith::Mu.edge(&g).unwrap();
    calibrate_group(&mut g, edge, edge - 1.5, AlignWith::Mu, &base()).unwrap();
    assert_eq!(Stages::of(&g), Stages::Raw);
    let saved = AthenaProject::from_groups([&g], &base(), "test").project;
    let r = &saved.records[0];
    assert_eq!(r.arg_f64("bkg_e0"), Some(edge - 1.5));
    assert!(!r.arg_flag("is_xmu") && !r.arg_flag("is_xanes"));
}

/// A record never computed is aligned and calibrated from the E0 it holds,
/// as Athena's calibration starts from a record's `bkg_e0`.
#[test]
fn a_record_never_computed_has_the_e0_it_holds() {
    use feffit::xasdata::process::align::AlignWith;
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let mut raw = project.records[0].clone();
    raw.set_arg("is_xmu", "0");
    raw.set_arg("bkg_e0", 8979.0);
    project.records = vec![raw];
    let (g, _) = project.to_groups(&base()).reduce(|| {}).groups.remove(0);
    assert_eq!(g.e0, None);
    assert_eq!(AlignWith::Mu.edge(&g).unwrap().1, 8979.0);
}

#[test]
fn each_record_is_computed_as_athena_does_for_its_kind() {
    use feffit::xasdata::Stages;
    use feffit::xasdata::athena::Standard;
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let key = project.records[0].key.clone();
    project.records[1].set_arg("bkg_stan", key.as_str());
    let mut xanes = project.records[0].clone();
    xanes.key = "xanes".to_owned();
    xanes.set_arg("label", "xanes");
    xanes.set_arg("is_xanes", "1");
    xanes.set_arg("bkg_stan", key.as_str());
    let mut raw = xanes.clone();
    project.records.push(xanes);
    // No kind at all, as some Athena 0.8 records: Demeter computes nothing.
    raw.key = "raw".to_owned();
    raw.set_arg("label", "raw");
    for k in ["is_xanes", "is_xmu"] {
        raw.set_arg(k, "0");
    }
    project.records.push(raw);

    let imported = project.to_groups(&base());
    let kinds: Vec<(Stages, Standard)> = imported
        .groups
        .iter()
        .map(|g| (g.stages, g.standard))
        .collect();
    assert_eq!(
        kinds,
        [
            (Stages::Background, Standard::Unset),
            (Stages::Background, Standard::Group(0)),
            (Stages::Normalize, Standard::Group(0)),
            (Stages::Raw, Standard::Group(0)),
        ]
    );
    let reduced = imported.reduce(|| {});
    assert!(reduced.notes.is_empty(), "{:?}", reduced.notes);
    let [(standard, r0), (served, r1), (xanes, r2), (raw, r3)] = &reduced.groups[..] else {
        panic!("four groups");
    };
    assert!(r0.is_ok() && r1.is_ok() && r2.is_ok() && r3.is_ok());
    assert!(raw.norm.is_none() && raw.e0.is_none());
    let bk = &served.reduced_with.as_ref().unwrap().autobk;
    assert_eq!(bk.k_std, standard.k);
    assert_eq!(bk.chi_std, standard.chi);
    assert!(xanes.norm.is_some() && xanes.chi.is_none());
    let named = &xanes.reduced_with.as_ref().unwrap().autobk;
    assert_eq!((&named.k_std, &named.chi_std), (&bk.k_std, &bk.chi_std));

    // The standard is saved as a link only to a group saved with it.
    let both = AthenaProject::from_groups([standard, served], &base(), "test");
    assert!(both.notes.is_empty(), "{:?}", both.notes);
    assert_eq!(
        both.project.records[1].arg_str("bkg_stan"),
        Some(key.as_str())
    );
    let lost = |g: &XasGroup| {
        format!(
            "'{}': its χ(k) background standard is not a group saved with it, \
             so Athena will not use it",
            g.label
        )
    };
    let alone = AthenaProject::from_groups([served], &base(), "test");
    assert_eq!(alone.notes, [lost(served)]);
    assert_eq!(alone.project.records[0].arg_str("bkg_stan"), Some("None"));

    // Saved, the XANES group keeps its record's settings, not the fallback's.
    let mut fallback = base();
    fallback.autobk.rbkg = 1.7;
    fallback.ft.kmax = 9.0;
    let saved = AthenaProject::from_groups([xanes], &fallback, "test");
    assert_eq!(saved.notes, [lost(xanes)]);
    let r = &saved.project.records[0];
    let record = &project.records[2];
    for k in ["bkg_rbkg", "fft_kmax", "is_xanes", "is_xmu"] {
        assert_eq!(r.arg_f64(k), record.arg_f64(k), "{k}");
    }
    let saved = AthenaProject::from_groups([raw], &fallback, "test");
    assert_eq!(saved.project.records[0].arg_f64("is_xmu"), Some(0.0));
    // Reduced here, it stays XANES: normalized only, and saved so.
    let mut whole = xanes.clone();
    let p = base();
    reduce_group(&mut whole, &p.pre, &p.autobk, &p.ft, &p.xftr, 0.0).unwrap();
    assert!(whole.norm.is_some() && whole.chi.is_none());
    let flags = |g: &XasGroup| {
        let saved = AthenaProject::from_groups([g], &fallback, "test");
        let r = &saved.project.records[0];
        (r.arg_f64("is_xanes"), r.arg_f64("is_xmu"))
    };
    assert_eq!(flags(&whole), (Some(1.0), Some(1.0)));
    // Changed to μ(E), it has its background removed and is saved as μ(E).
    change_data_type(&mut whole, DataType::Mu, false, &p).unwrap();
    assert!(whole.chi.is_some());
    assert_eq!(flags(&whole), (Some(0.0), Some(1.0)));
    // A record of no kind made XANES is saved with both of a XANES record's.
    let mut made = raw.clone();
    change_data_type(&mut made, DataType::Xanes, false, &p).unwrap();
    assert_eq!(flags(&made), (Some(1.0), Some(1.0)));
}

/// A group names the settings its import computed it with, whatever its kind
/// and also where only its normalization succeeded, not those of the caller
/// that asks later.
#[test]
fn an_imported_group_names_the_settings_it_was_computed_with() {
    use feffit::xasdata::Stages;
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let spectrum = project.records[0].clone();
    let of = |name: &str, args: &[(&str, &str)]| {
        let mut r = spectrum.clone();
        r.key = name.to_owned();
        for (k, v) in [("label", name)].iter().chain(args) {
            r.set_arg(k, *v);
        }
        r
    };
    let mut chi = of("chi", &[("is_xmu", "0"), ("is_chi", "1")]);
    chi.x = (0..320).map(|i| 0.05 * f64::from(i)).collect();
    chi.y = chi.x.iter().map(|k| (4.4 * k).sin() / (1.0 + k)).collect();
    (chi.i0, chi.signal, chi.stddev) = (None, None, None);
    project.records = vec![
        of("whole", &[]),
        chi,
        of("xanes", &[("is_xanes", "1")]),
        of("failed", &[("bkg_spl1", "6"), ("bkg_spl2", "5")]),
    ];
    // Neither is in a record.
    let with = |kweight: i32, nvict: i32| {
        let mut p = base();
        (p.ft.kweight, p.pre.nvict) = (kweight, nvict);
        p
    };
    for (asked, later) in [(with(2, 0), with(3, 1)), (with(3, 1), with(2, 0))] {
        for (g, done) in project.to_groups(&asked).reduce(|| {}).groups {
            assert_eq!(done.is_err(), g.label == "failed", "{done:?}");
            let own = g.settings(&later).into_owned();
            let set = (own.ft.kweight, own.pre.nvict);
            assert_eq!(set, (asked.ft.kweight, asked.pre.nvict), "{}", g.label);
            let mut again = g.clone();
            Stages::of(&g).run(&mut again, &own).unwrap();
            assert_eq!(again.norm, g.norm, "{}", g.label);
            assert_eq!(again.chir_mag, g.chir_mag, "{}", g.label);
            let saved = AthenaProject::from_groups([&g], &later, "test").project;
            let kweight = saved.records[0].arg_f64("fft_kw");
            assert_eq!(kweight, Some(f64::from(asked.ft.kweight)), "{}", g.label);
        }
    }
}

/// A XANES record's link to its standard is saved while the group's settings
/// hold that standard, also one computed again since; a group run with another
/// standard, or with none, is not saved as naming the record's.
#[test]
fn a_xanes_record_names_its_standard_while_its_settings_hold_it() {
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    project.records.truncate(1);
    let key = project.records[0].key.clone();
    let mut xanes = project.records[0].clone();
    xanes.key = "xanes".to_owned();
    xanes.set_arg("label", "xanes");
    xanes.set_arg("is_xanes", "1");
    xanes.set_arg("bkg_stan", key.as_str());
    project.records.push(xanes);
    let mut groups = project.to_groups(&base()).reduce(|| {}).groups;
    let xanes = groups.pop().unwrap().0;
    let mut standard = groups.pop().unwrap().0;
    let run = |g: &mut XasGroup, p: &ReduceParams| {
        reduce_group(g, &p.pre, &p.autobk, &p.ft, &p.xftr, 0.0).unwrap();
    };
    let own = xanes.settings(&base()).into_owned();
    let mut other = own.clone();
    other.autobk.chi_std = Some(
        own.autobk
            .chi_std
            .iter()
            .flatten()
            .map(|v| 2.0 * v)
            .collect(),
    );
    let mut without = own.clone();
    (without.autobk.k_std, without.autobk.chi_std) = (None, None);
    let mut p = standard.settings(&base()).into_owned();
    p.autobk.rbkg += 0.3;
    run(&mut standard, &p);

    let saved = |p: &ReduceParams| {
        let mut g = xanes.clone();
        run(&mut g, p);
        let out = AthenaProject::from_groups([&standard, &g], &base(), "test");
        let link = out.project.records[1].arg_str("bkg_stan").unwrap();
        (link.to_owned(), out.notes)
    };
    assert_eq!(saved(&own), (key, vec![]));
    let lost = "'xanes': its χ(k) background standard is not a group saved with it, \
                so Athena will not use it";
    assert_eq!(saved(&other), ("None".to_owned(), vec![lost.to_owned()]));
    assert_eq!(saved(&without), ("None".to_owned(), vec![]));
}

/// The settings an export writes from the group; the rest are written back
/// as they were read.
const SET_BY_EXPORT: &[&str] = &[
    "datagroup",
    "tag",
    "old_group",
    "reference",
    "label",
    "is_xmu",
    "is_chi",
    "npts",
    "xmin",
    "xmax",
    "bkg_e0",
    "bkg_step",
    "bkg_fitted_step",
    "bkg_pre1",
    "bkg_pre2",
    "bkg_nor1",
    "bkg_nor2",
    "bkg_nnorm",
    "bkg_fixstep",
    "bkg_eshift",
    "bkg_rbkg",
    "bkg_spl1",
    "bkg_spl2",
    "bkg_spl1e",
    "bkg_spl2e",
    "bkg_kw",
    "bkg_dk",
    "bkg_kwindow",
    "bkg_win",
    "bkg_nclamp",
    "bkg_clamp1",
    "bkg_clamp2",
    "fft_kmin",
    "fft_kmax",
    "fft_kw",
    "fft_dk",
    "fft_kwindow",
    "fft_win",
    "bft_rmin",
    "bft_rmax",
    "bft_dr",
    "bft_rwindow",
    "bft_win",
];

#[test]
fn a_saved_project_reads_back_with_its_settings_and_unknown_args() {
    let project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let groups: Vec<XasGroup> = project
        .to_groups(&base())
        .reduce(|| {})
        .groups
        .into_iter()
        .map(|(g, outcome)| outcome.map(|()| g).unwrap())
        .collect();
    let exported = AthenaProject::from_groups(&groups, &base(), "XAFSView test");
    assert!(exported.notes.is_empty(), "{:?}", exported.notes);
    let path = std::env::temp_dir().join(format!("feffit_athena_{}.prj", std::process::id()));
    exported.project.write(&path).unwrap();
    let back = AthenaProject::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();

    for (old, new) in project.records.iter().zip(&back.records) {
        assert_eq!(new.key, old.key);
        assert_eq!(new.x, old.x);
        assert_eq!(new.y, old.y);
        for (k, v) in old
            .args
            .iter()
            .filter(|(k, _)| !SET_BY_EXPORT.contains(&k.as_str()))
        {
            assert_eq!(new.arg(k), Some(v), "'{}' {k}", old.key);
        }
    }
    // The background standard included: it links to the same record.
    let again = back.to_groups(&base()).reduce(|| {});
    for (g, (h, _)) in groups.iter().zip(&again.groups) {
        assert_eq!(h.label, g.label);
        assert_eq!(h.reduced_with, g.reduced_with);
    }
}

/// A flat scan is saved and read with its μ(E) and its settings, and computed
/// where one of them is the edge step.
#[test]
fn a_flat_scan_keeps_its_place_in_a_project() {
    let mut own = base();
    own.pre.step = Some(1.0);
    own.autobk.rbkg = 1.3;
    let energy: Vec<f64> = (0..400).map(|i| 8800.0 + 2.0 * i as f64).collect();
    let mut flat = XasGroup::from_mu("flat", energy, vec![0.5; 400]);
    reduce_group(&mut flat, &own.pre, &own.autobk, &own.ft, &own.xftr, 1.0).unwrap();
    let again = |g: &XasGroup| {
        let saved = AthenaProject::from_groups([g], &base(), "test");
        let mut read = saved.project.to_groups(&base()).reduce(|| {});
        let (h, done) = read.groups.remove(0);
        assert_eq!((&h.energy, &h.mu), (&g.energy, &g.mu));
        assert_eq!(h.settings(&base()).autobk.rbkg, 1.3);
        (h, done, saved.notes.join("; "))
    };
    let (mut read, done, _) = again(&flat);
    assert_eq!((done, read.edge_step), (Ok(()), Some(1.0)));

    own.pre.step = None;
    let run = |g: &mut XasGroup| reduce_group(g, &own.pre, &own.autobk, &own.ft, &own.xftr, 1.0);
    assert!(run(&mut read).is_err());
    read.reduced_with.as_mut().unwrap().pre.step = None;
    let (read, done, notes) = again(&read);
    assert!(matches!(done, Err(ReduceError::NoEdge { .. })), "{done:?}");
    assert!(read.norm.is_none() && read.chi.is_none());
    assert!(notes.contains("'flat': its edge was not found"), "{notes}");
}

/// A record names the data file its group or foil was read from, and still
/// does after the project is read and saved again.
#[test]
fn a_record_names_the_file_its_data_were_read_from() {
    let scan = std::path::absolute(data("cu.xmu")).unwrap();
    let scan = scan.to_string_lossy().into_owned();
    let mut read = XasGroup::from_mu("cu", vec![1.0, 2.0, 3.0], vec![0.1, 0.5, 1.0]);
    read.filename = Some(scan.clone().into());
    read.reference = Some(Foil {
        mu: read.mu.clone(),
        e0: None,
        athena: None,
    });
    let made = XasGroup::from_mu("made", read.energy.clone(), read.mu.clone());
    let saved = |groups: &[XasGroup]| AthenaProject::from_groups(groups, &base(), "test").project;
    let sources = |project: &AthenaProject| -> Vec<[Option<String>; 2]> {
        let of = |r: &AthenaRecord| ["source", "file"].map(|k| r.arg_str(k).map(str::to_owned));
        project.records.iter().map(of).collect()
    };
    let named = [Some(scan.clone()), Some(scan)];
    let first = saved(&[read, made]);
    assert_eq!(sources(&first), [named.clone(), named, [None, None]]);

    let again = AthenaProject::parse(&first.to_text()).unwrap();
    let opened = again.to_groups(&base()).groups.into_iter();
    let opened = opened.map(|g| XasGroup {
        filename: Some("project.prj".into()),
        ..g.group
    });
    let second = saved(&opened.collect::<Vec<_>>());
    assert_eq!(sources(&second), sources(&first));
}

/// The groups' projects' journals are saved with them, one after another and
/// each once, whichever of a project's groups are saved.
#[test]
fn a_journal_is_saved_with_the_groups_of_its_project() {
    let read = |lines: &[&str]| -> Vec<XasGroup> {
        let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
        project.journal = lines.iter().map(|&l| l.to_owned()).collect();
        let reduced = project.to_groups(&base()).reduce(|| {});
        reduced.groups.into_iter().map(|(g, _)| g).collect()
    };
    let first = read(&["시료 A, 20 K", "", "glitch in scan 3"]);
    let second = read(&["second beamtime"]);
    let blank = read(&[""]);
    let here = XasGroup::from_mu("here", first[0].energy.clone(), first[0].mu.clone());
    let saved = |groups: &[&XasGroup]| {
        AthenaProject::from_groups(groups.iter().copied(), &base(), "test")
            .project
            .journal
    };
    assert_eq!(
        saved(&[&first[1]]),
        ["시료 A, 20 K", "", "glitch in scan 3"]
    );
    assert_eq!(
        saved(&[&here, &first[0], &blank[0], &second[0], &first[1]]),
        ["시료 A, 20 K", "", "glitch in scan 3", "second beamtime"]
    );
    assert!(saved(&[&here, &blank[0]]).is_empty());
}

/// The groups' projects' other statements are saved with them as they were,
/// one project's after another's and none twice. One that names groups is saved
/// only where each of them is, under the key it gives.
#[test]
fn a_projects_statements_are_saved_with_its_groups() {
    const PLOT: &str = "%plot_features = ('e_mu' => 'm','kmin' => '0')";
    const LINE: &str = "@lineshape = ('function','Gaussian')";
    let first = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let keys: Vec<&str> = first.records.iter().map(|r| r.key.as_str()).collect();
    let fit = format!(
        "%lcf_data = ('gone' => {{'order' => ['{}','away'],'results' => [['{0},{}']]}})",
        keys[0], keys[1]
    );
    let read = |project: &AthenaProject, extra: &[&str]| -> Vec<XasGroup> {
        let mut project = project.clone();
        project.extra = extra.iter().map(|&s| s.to_owned()).collect();
        let imported = project.to_groups(&base());
        imported.groups.into_iter().map(|g| g.group).collect()
    };
    let saved = |groups: &[&XasGroup]| {
        let saved = AthenaProject::from_groups(groups.iter().copied(), &base(), "test");
        let again = AthenaProject::parse(&saved.project.to_text()).unwrap();
        let told = (saved.notes.iter()).filter(|n| n.starts_with("Athena's "));
        (again.extra, told.cloned().collect::<Vec<_>>())
    };
    let own = read(&first, &[PLOT, &fit, LINE, LINE]);
    let all: Vec<&XasGroup> = own.iter().collect();
    let none: Vec<String> = Vec::new();
    assert_eq!(
        saved(&all),
        (
            [PLOT, &fit, LINE, LINE].map(str::to_owned).to_vec(),
            none.clone()
        )
    );

    let lost = "Athena's %lcf_data is not saved: a group it names is not in the file, \
                or not under its key";
    let without = [PLOT, LINE, LINE].map(str::to_owned).to_vec();
    assert_eq!(saved(&all[1..]), (without, vec![lost.to_owned()]));

    let mut second = first.clone();
    second.records.truncate(1);
    let other = read(&second, &["%plot_features = ('e_mu' => 'n')", LINE]);
    let here = XasGroup::from_mu("here", own[0].energy.clone(), own[0].mu.clone());
    let both = [&[&here], &all[..], &[&other[0]]].concat();
    let joined = [PLOT, &fit, LINE, LINE, "%plot_features = ('e_mu' => 'n')"];
    assert_eq!(
        saved(&both),
        (joined.map(str::to_owned).to_vec(), none.clone())
    );

    // The key the statement gives is the other project's group in this file.
    let joined = ["%plot_features = ('e_mu' => 'n')", LINE, PLOT];
    let both = [&[&other[0]], &all[..]].concat();
    assert_eq!(
        saved(&both),
        (joined.map(str::to_owned).to_vec(), vec![lost.to_owned()])
    );
    assert_eq!(saved(&[&here]), (none.clone(), none));
}

/// A record normalized only has its background computed with its record's
/// standard when it is made μ(E), as Athena does, whatever became of the
/// standard meanwhile; the standard's own standard is still used.
#[test]
fn a_record_made_mu_is_computed_with_its_standard() {
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    project.records.truncate(2);
    let key = project.records[0].key.clone();
    project.records[1].set_arg("bkg_stan", "None");
    for (name, xanes) in [("mu", "0"), ("xanes", "1")] {
        let mut r = project.records[1].clone();
        r.key = name.to_owned();
        r.set_arg("label", name);
        r.set_arg("is_xanes", xanes);
        r.set_arg("bkg_stan", key.as_str());
        project.records.push(r);
    }
    let mut served = project.records[3].clone();
    served.key = "served".to_owned();
    served.set_arg("bkg_stan", "mu");
    project.records.push(served);
    let reduced = project.to_groups(&base()).reduce(|| {});
    assert!(reduced.notes.is_empty(), "{:?}", reduced.notes);
    let mut groups: Vec<XasGroup> = reduced.groups.into_iter().map(|(g, _)| g).collect();
    let plain = groups[1].chi.clone().unwrap();
    let with_standard = groups[2].chi.clone().unwrap();
    assert!(plain != with_standard);

    groups[0].clear_derived();
    for i in [3, 4] {
        change_data_type(&mut groups[i], DataType::Mu, false, &base()).unwrap();
    }
    assert!(groups[3].chi.as_ref() == Some(&with_standard));
    let mu = (groups[2].k.clone(), groups[2].chi.clone());
    let bk = &groups[4].reduced_with.as_ref().unwrap().autobk;
    assert!((bk.k_std.clone(), bk.chi_std.clone()) == mu);
    let out = AthenaProject::from_groups(&groups[2..], &base(), "test").project;
    assert_eq!(out.records[2].arg_str("bkg_stan"), Some("mu"));
}

/// A standard AUTOBK would refuse costs no group its background, nor does it
/// wait in the settings of a XANES record for the day that is made μ(E).
#[test]
fn a_standard_no_background_can_be_computed_with_is_not_used() {
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let mut mu = project.records.swap_remove(0);
    mu.set_arg("label", "mu");
    let mut xanes = mu.clone();
    xanes.key = "xanes".to_owned();
    xanes.set_arg("label", "xanes");
    xanes.set_arg("is_xanes", "1");
    let mut chi = mu.clone();
    chi.key = "chi".to_owned();
    chi.set_arg("label", "chi");
    chi.set_arg("is_xmu", "0");
    chi.set_arg("is_chi", "1");
    chi.x = (0..300).map(|i| 0.05 * f64::from(i)).collect();
    chi.y = chi.x.iter().map(|k| (4.0 * k).sin()).collect();
    (chi.i0, chi.signal, chi.stddev) = (None, None, None);
    let reduce = |standard: &str, at_50: f64| {
        let mut records = vec![mu.clone(), xanes.clone(), chi.clone()];
        for r in &mut records[..2] {
            r.set_arg("bkg_stan", standard);
        }
        records[2].y[50] = at_50;
        let project = AthenaProject {
            records,
            ..project.clone()
        };
        let mut reduced = project.to_groups(&base()).reduce(|| {});
        reduced.groups.truncate(2);
        let groups = reduced.groups.into_iter().map(|(mut g, done)| {
            done.unwrap();
            change_data_type(&mut g, DataType::Mu, false, &base()).unwrap();
            let bk = &g.reduced_with.as_ref().unwrap().autobk;
            (bk.k_std.is_some(), g.chi.unwrap())
        });
        (groups.collect::<Vec<_>>(), reduced.notes)
    };
    let (plain, notes) = reduce("None", 0.0);
    assert_eq!(notes, [""; 0]);
    let (with_it, notes) = reduce("chi", 0.0);
    assert_eq!(notes, [""; 0]);
    assert!(with_it.iter().zip(&plain).all(|(w, p)| w.0 && w.1 != p.1));
    for (value, why) in [
        (
            f64::NAN,
            "has no χ(k), so it is not used: chi at k 2.5 must be a finite number",
        ),
        (
            1e200,
            "is not used: chi_std at k_std 2.5, 1e200, must be between -1e140 and 1e140: \
             look for a wrong unit or a wrong column",
        ),
    ] {
        let (without, notes) = reduce("chi", value);
        assert!(without == plain, "{value}");
        let told = |g| format!("'{g}': its background standard 'chi' {why}");
        assert_eq!(notes, ["mu", "xanes"].map(told));
    }
}

/// A group whose standard is not used is saved naming none, whatever its kind
/// and whatever is wrong with the standard: read again, the project gives what
/// it gave, with nothing more to tell.
#[test]
fn a_standard_not_used_is_not_saved() {
    let read = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let record = |key: &str, stan: &str, args: &[(&str, &str)]| {
        let mut r = read.records[0].clone();
        r.key = key.to_owned();
        (r.i0, r.signal, r.stddev) = (None, None, None);
        for (k, v) in [("label", key), ("bkg_stan", stan)].iter().chain(args) {
            r.set_arg(k, *v);
        }
        r
    };
    let chi = |key: &str, stan: &str, at_50: f64| {
        let mut r = record(key, stan, &[("is_xmu", "0"), ("is_chi", "1")]);
        r.x = (0..300).map(|i| 0.05 * f64::from(i)).collect();
        r.y = r.x.iter().map(|k| (4.0 * k).sin()).collect();
        r.y[50] = at_50;
        r
    };
    let project = |records: &[AthenaRecord]| AthenaProject {
        records: records.to_vec(),
        ..read.clone()
    };
    let save = |groups: &[XasGroup]| {
        let saved = AthenaProject::from_groups(groups, &base(), "test");
        let link = |r: &AthenaRecord| r.arg_str("bkg_stan").unwrap().to_owned();
        let links: Vec<String> = saved.project.records.iter().map(link).collect();
        (links, saved)
    };
    let reduce = |p: &AthenaProject| {
        let reduced = p.to_groups(&base()).reduce(|| {});
        let groups: Vec<XasGroup> = reduced.groups.into_iter().map(|(g, _)| g).collect();
        (groups, reduced.notes)
    };
    let told = |notes: &[String]| -> Vec<String> {
        let of_a_standard = |n: &&String| n.contains("standard");
        notes.iter().filter(of_a_standard).cloned().collect()
    };

    // With whether a background is computed.
    let kinds: [(&[(&str, &str)], bool); 5] = [
        (&[("is_xanes", "1")], false),
        (&[("is_xmu", "0")], false),
        (&[], true),
        (&[("is_nor", "1")], true),
        (&[("bkg_spl1", "30"), ("bkg_spl2", "31")], false),
    ];
    let ways = [
        (
            None,
            "s",
            "is not a record of the project, so it is not used",
        ),
        (None, "g", "is this record itself, so it is not used"),
        (
            Some(record("s", "None", &[("is_rsp", "1")])),
            "s",
            "is a record that is not read, so it is not used",
        ),
        (
            Some(record("s", "None", &[("is_xanes", "1")])),
            "s",
            "has no χ(k), so it is not used",
        ),
        (
            Some(chi("s", "None", 1e200)),
            "s",
            "is not used: chi_std at k_std 2.5, 1e200, must be between -1e140 and 1e140: \
             look for a wrong unit or a wrong column",
        ),
    ];
    for (kind, computed) in kinds {
        for (standard, named, why) in &ways {
            let g = record("g", named, kind);
            let p = project(&[&[g][..], standard.as_slice()].concat());
            let (groups, notes) = reduce(&p);
            assert_eq!(groups[0].chi.is_some(), computed, "{kind:?}: {why}");
            let (links, saved) = save(&groups);
            assert_eq!(links[0], "None", "{kind:?}: {why}");
            let note = format!("'g': its background standard '{named}' {why}");
            assert_eq!(told(&notes), [note], "{kind:?}");
            assert_eq!(told(&saved.notes), [""; 0], "{kind:?}: {why}");
            let (again, notes) = reduce(&saved.project);
            assert_eq!(told(&notes), [""; 0], "{kind:?}: {why}");
            assert!(again[0].chi == groups[0].chi, "{kind:?}: {why}");
        }
    }

    // One the import leaves out already, for a group saved as it was read.
    for named in ["s", "g"] {
        let read = project(&[record("g", named, &[("is_xanes", "1")])]).to_groups(&base());
        assert_eq!(read.notes.len(), 1, "{:?}", read.notes);
        let (links, saved) = save(&[read.groups[0].group.clone()]);
        assert_eq!(
            (&links[..], &saved.notes[..]),
            (&["None".to_owned()][..], &[][..])
        );
    }

    // A foil that serves no group and a χ(k) have no background computed here,
    // so each keeps the name it was read with. Saved without that standard, the
    // foil alone has another χ(k) in Athena.
    let foil = record("foil", "s", &[("label", "  Ref g"), ("reference", "g")]);
    let (groups, notes) = reduce(&project(&[
        record("g", "None", &[("reference", "foil")]),
        foil,
        chi("chi", "s", 0.0),
        chi("s", "None", 1e200),
    ]));
    assert_eq!(told(&notes), [""; 0]);
    let (links, saved) = save(&groups);
    assert_eq!(links, ["None", "s", "s", "None"]);
    assert_eq!(told(&saved.notes), [""; 0]);
    let (links, saved) = save(&groups[..2]);
    assert_eq!(links, ["None"; 3]);
    let lost = "'  Ref g': its χ(k) background standard is not a group saved with it, \
                so Athena will not use it";
    assert_eq!(told(&saved.notes), [lost]);
}

/// A record with no background computed here keeps its link to its standard
/// when a tool computes it again; one computed without a standard names none.
#[test]
fn a_record_keeps_its_standard_until_a_background_is_computed() {
    use feffit::xasdata::Stages;
    use feffit::xasdata::process::align::{AlignWith, calibrate_group};
    use feffit::xasdata::process::change_data_type;
    let mut project = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    project.records.truncate(1);
    let key = project.records[0].key.clone();
    let k: Vec<f64> = (0..300).map(|i| 0.05 * f64::from(i)).collect();
    for (name, flag) in [("xanes", "is_xanes"), ("chi", "is_chi"), ("mu", "is_xmu")] {
        let mut r = project.records[0].clone();
        r.key = name.to_owned();
        r.set_arg("label", name);
        for f in ["is_xanes", "is_chi", "is_xmu"] {
            r.set_arg(f, if f == flag { "1" } else { "0" });
        }
        r.set_arg("bkg_stan", key.as_str());
        if name == "chi" {
            r.y = k.iter().map(|k| (4.0 * k).sin()).collect();
            r.x = k.clone();
            (r.i0, r.signal, r.stddev) = (None, None, None);
        }
        project.records.push(r);
    }
    let mut groups: Vec<XasGroup> = project
        .to_groups(&base())
        .reduce(|| {})
        .groups
        .into_iter()
        .map(|(g, r)| r.map(|()| g).unwrap())
        .collect();
    let saved = |groups: &[XasGroup]| -> Vec<String> {
        let out = AthenaProject::from_groups(groups, &base(), "test");
        assert!(out.notes.is_empty(), "{:?}", out.notes);
        let links = out.project.records.iter().skip(1);
        links
            .map(|r| r.arg_str("bkg_stan").unwrap().to_owned())
            .collect()
    };
    assert_eq!(saved(&groups), [key.as_str(); 3]);

    let (_, edge) = AlignWith::Mu.edge(&groups[1]).unwrap();
    calibrate_group(&mut groups[1], edge, edge - 1.5, AlignWith::Mu, &base()).unwrap();
    let p = groups[2].settings(&base()).into_owned();
    Stages::Transform.run(&mut groups[2], &p).unwrap();
    assert!(groups[1].reduced_with.is_some() && groups[2].reduced_with.is_some());
    assert_eq!(saved(&groups), [key.as_str(); 3]);

    let mut p = groups[3].reduced_with.clone().unwrap();
    (p.autobk.k_std, p.autobk.chi_std) = (None, None);
    Stages::Background.run(&mut groups[3], &p).unwrap();
    assert_eq!(saved(&groups)[2], "None");
    let xanes = feffit::xasdata::DataType::Xanes;
    change_data_type(&mut groups[3], xanes, false, &base()).unwrap();
    assert_eq!(saved(&groups)[2], "None");
}

/// A session and a project in JSON are read as they were written, to the last
/// digit of each number.
#[test]
fn a_number_written_in_json_is_the_one_read() {
    let numbers: Vec<f64> = [7112.0, 8979.0, 9659.0, 12658.0, 17998.0]
        .iter()
        .flat_map(|edge| (0..200).map(move |i| edge + 0.37 / 7.0 * f64::from(i)))
        .chain((0..200).map(|i| (0.37 / 7.0 * f64::from(i)).sin()))
        .collect();

    let mut session = Session::new();
    session.add_group(XasGroup::from_mu("a", numbers.clone(), numbers.clone()));
    let read = Session::from_json(&session.to_json().unwrap()).unwrap();
    assert!(read.groups[0].energy == numbers, "a session's");

    let list = format!("{numbers:?}");
    let args: Vec<String> = (numbers.iter().enumerate())
        .map(|(i, v)| format!("\"a{i}\": {v:?}"))
        .collect();
    let text = format!(
        "{{\"_____header1\": \"# Athena project file -- Demeter version 0.9.26\",
\"abcde\": {{\"args\": {{{}}}, \"x\": {list}, \"y\": {list}}}}}",
        args.join(", ")
    );
    let record = &AthenaProject::parse(&text).unwrap().records[0];
    assert!(record.x == numbers && record.y == numbers, "a project's");
    for (i, v) in numbers.iter().enumerate() {
        assert_eq!(record.arg_f64(&format!("a{i}")), Some(*v));
    }
}
