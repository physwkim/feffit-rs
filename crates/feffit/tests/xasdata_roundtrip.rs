//! Groups taken through random edits, saved as an Athena project and read
//! again by a reader with other settings: each must come back as it was shown
//! and as its own settings compute it, unless a note says what was not kept.

use std::sync::Mutex;

use feffit::xasdata::process::align::{AlignWith, apply_alignment, calibrate_group, shift_group};
use feffit::xasdata::process::difference::{DiffForm, difference};
use feffit::xasdata::process::e0::{E0Method, set_e0};
use feffit::xasdata::process::merge::{MergeSpace, MergeWeight, merge_groups};
use feffit::xasdata::process::rebin::{RebinGrid, rebin_and_compute};
use feffit::xasdata::process::{How, change_data_type, compute_like};
use feffit::xasdata::{
    AthenaProject, AutobkParams, ColumnFile, DataType, EnergyColumn, FtParams, MonitorPolicy,
    MuSpec, PreEdgeParams, ReduceParams, Reference, SmoothForm, Stages, Window, XasGroup,
    XftrParams, build_mu, deglitch_point, reduce_group, smooth_mu, trim,
};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        for _ in 0..5 {
            r.next();
        }
        r
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 >> 11
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn of<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }

    fn within(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next() as f64 / (1u64 << 53) as f64
    }

    fn maybe(&mut self, one_in: usize, lo: f64, hi: f64) -> Option<f64> {
        (self.below(one_in) == 0).then(|| self.within(lo, hi))
    }
}

fn defaults() -> ReduceParams {
    let mut p = ReduceParams::default();
    // As Athena clamps, which a record cannot say otherwise.
    p.autobk.nclamp = 5;
    (p.autobk.nfft, p.ft.nfft, p.xftr.nfft) = (512, 512, 512);
    p
}

fn settings(r: &mut Rng) -> ReduceParams {
    const WINDOWS: [Window; 6] = [
        Window::Hanning,
        Window::Parzen,
        Window::Welch,
        Window::Kaiser,
        Window::Sine,
        Window::Gaussian,
    ];
    let p = defaults();
    let e0 = r.maybe(2, 8975.0, 8985.0);
    let (pre, norm) = (r.below(2) == 0, r.below(2) == 0);
    ReduceParams {
        pre: PreEdgeParams {
            e0,
            step: r.maybe(3, 0.5, 3.0),
            nnorm: (r.below(2) == 0).then(|| r.below(3)),
            pre1: pre.then(|| r.within(-90.0, -70.0)),
            pre2: pre.then(|| r.within(-60.0, -30.0)),
            norm1: norm.then(|| r.within(50.0, 150.0)),
            norm2: norm.then(|| r.within(300.0, 420.0)),
            ..p.pre
        },
        autobk: AutobkParams {
            rbkg: r.within(0.8, 1.2),
            ek0: e0,
            // Above kmax, or past the data, the background is refused.
            kmin: match r.below(4) {
                0 => r.within(11.0, 12.0),
                1 => r.within(0.0, 1.0),
                _ => 0.0,
            },
            kmax: r.maybe(2, 8.0, 10.0),
            kweight: r.below(4) as i32,
            dk: r.within(0.1, 1.0),
            win: r.of(&WINDOWS),
            clamp_lo: r.below(20) as f64,
            clamp_hi: r.below(30) as f64,
            ..p.autobk
        },
        ft: FtParams {
            kmin: r.within(1.0, 3.0),
            kmax: r.within(7.0, 10.0),
            dk: r.within(0.1, 2.0),
            window: r.of(&WINDOWS),
            ..p.ft
        },
        xftr: XftrParams {
            rmin: r.within(0.8, 1.5),
            rmax: r.within(2.0, 4.0),
            dr: r.within(0.1, 0.5),
            window: r.of(&WINDOWS),
            ..p.xftr
        },
    }
}

/// A group and what was done to it.
struct Made {
    g: XasGroup,
    did: Vec<String>,
}

fn cu() -> XasGroup {
    let file = ColumnFile::from_text(include_str!("data/cu.xmu")).unwrap();
    let spec = MuSpec::Raw {
        energy: EnergyColumn::guessed(0),
        mu: 1,
    };
    let (energy, mu) = build_mu(&file, &spec, MonitorPolicy::AsRecorded).unwrap();
    XasGroup::from_mu("cu", energy, mu)
}

fn scan(r: &mut Rng, label: String) -> Made {
    let XasGroup {
        mut energy, mut mu, ..
    } = cu();
    energy.retain(|e| *e < 9430.0);
    let n = energy.len();
    mu.truncate(n);
    let foil = mu.iter().map(|m| m * 0.7).collect();
    let scale = r.within(0.5, 2.0);
    mu.iter_mut().for_each(|m| *m *= scale);
    let mut did = vec!["read".to_owned()];
    if r.below(5) == 0 {
        let (i, v) = (r.below(n), r.of(&[f64::NAN, f64::INFINITY]));
        mu[i] = v;
        did.push(format!("point {i} is {v}"));
    }
    if r.below(5) == 0 {
        let i = 1 + r.below(n - 1);
        energy[i] = energy[i - 1];
        did.push(format!("energy {i} repeats"));
    }
    let mut g = XasGroup::from_mu(label, energy, mu);
    g.i0 = (r.below(2) == 0).then(|| (0..n).map(|i| 100.0 + i as f64).collect());
    g.reference = (r.below(2) == 0).then_some(Reference {
        mu: foil,
        e0: None,
        athena: None,
    });
    if r.below(3) == 0 {
        g.data_type = DataType::Xanes;
    }
    g.importance = r.maybe(2, 0.5, 3.0);
    g.absorber = (r.below(2) == 0).then(|| ("Cu".into(), "K".into()));
    Made { g, did }
}

/// One random edit of a group, or a group made of one or two, with its place;
/// `None` where the tool picked refuses the groups picked.
fn edit(r: &mut Rng, all: &[Made], base: &ReduceParams) -> Option<(usize, Made)> {
    let (i, j) = (r.below(all.len()), r.below(all.len()));
    let label = format!("g{}", all.len());
    let mut g = all[i].g.clone();
    let with = |g: XasGroup, how: String| {
        let mut did = all[i].did.clone();
        did.push(how);
        Made { g, did }
    };
    let new = |g: XasGroup, how: String| Some((all.len(), with(g, how)));
    let tool = r.below(13);
    if tool == 0 && i != j {
        let space = r.of(&[MergeSpace::Mu, MergeSpace::Norm, MergeSpace::Chi]);
        let weight = r.of(&[MergeWeight::Importance, MergeWeight::EdgeStep]);
        let mut m = merge_groups(&[&g, &all[j].g], space, weight).ok()?.group;
        m.label = label;
        let ran = compute_like(&mut m, &g, How::Merge(space), base);
        return new(m, format!("merged in {space:?} with group {j}: {ran:?}"));
    }
    // A merge of χ(k) has no μ(E) for the other tools.
    if g.energy.is_empty() {
        return None;
    }
    let did = match tool {
        1 if i != j && !all[j].g.energy.is_empty() => {
            let (form, of) = (r.of(&[DiffForm::Mu, DiffForm::Norm]), &all[j].g);
            let y = difference(of, &g, form, 1.0, false).ok()?;
            let how = How::Difference(form);
            let mut m = XasGroup::made(&g, &[of], how, label, y.energy, y.diff);
            let ran = compute_like(&mut m, &g, how, base);
            return new(m, format!("{form:?} less group {j}: {ran:?}"));
        }
        2 => {
            let mut m = rebin_and_compute(&g, &RebinGrid::default(), base).ok()?;
            m.label = label;
            return new(m, "rebinned".into());
        }
        3 => {
            let e = r.within(9050.0, 9300.0);
            format!("deglitch at {e}: {:?}", deglitch_point(&mut g, e))
        }
        4 => {
            let (lo, hi) = (g.energy[0] + 5.0, g.energy[g.energy.len() - 1] - 10.0);
            format!("trim to {lo}..{hi}: {:?}", trim(&mut g, lo, hi))
        }
        5 => format!("smooth: {:?}", smooth_mu(&mut g, 1.0, SmoothForm::Gaussian)),
        6 => {
            let by = r.within(-3.0, 3.0);
            format!("shift by {by}: {:?}", shift_group(&mut g, by, None, base))
        }
        7 => {
            let by = r.within(-2.0, 2.0);
            let ran = apply_alignment(&mut g, by, Some(0.0123), base);
            format!("align by {by}: {ran:?}")
        }
        8 => {
            let by = match g.reference {
                Some(_) => r.of(&[AlignWith::Mu, AlignWith::Reference]),
                None => AlignWith::Mu,
            };
            let ran = calibrate_group(&mut g, r.within(8978.0, 8980.0), 8979.0, by, base);
            format!("calibrate {by:?}: {ran:?}")
        }
        9 => {
            let by = r.of(&[
                E0Method::Default,
                E0Method::Fraction(0.5),
                E0Method::ZeroCrossing,
                E0Method::Tabulated(8979.0),
            ]);
            format!("E0 {by:?}: {:?}", set_e0(&mut g, by, base))
        }
        10 => {
            let (to, normalized) = r.of(&[
                (DataType::Mu, false),
                (DataType::Xanes, false),
                (DataType::Mu, true),
            ]);
            let ran = change_data_type(&mut g, to, normalized, base);
            format!("to {to:?}, normalized {normalized}: {ran:?}")
        }
        _ => {
            let mut p = settings(r);
            if let (true, Some(k), Some(chi)) = (i != j, &all[j].g.k, &all[j].g.chi) {
                p.autobk.k_std = Some(k.clone());
                p.autobk.chi_std = Some(chi.clone());
            }
            let ran = reduce_group(&mut g, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0);
            format!("reduce with {p:?}: {ran:?}")
        }
    };
    Some((i, with(g, did)))
}

/// What differs between two groups by more than the project file's digits.
fn differ(a: &XasGroup, b: &XasGroup) -> Vec<String> {
    let mut out = Vec::new();
    let mut check = |name: &str, off: f64, within: f64| {
        if off.is_nan() || off > within {
            out.push(format!("{name} by {off:.2e}"));
        }
    };
    let curve = |a: Option<&Vec<f64>>, b: Option<&Vec<f64>>| match (a, b) {
        (None, None) => 0.0,
        (Some(a), Some(b)) if a.len() == b.len() => {
            let finite = a.iter().filter(|v| v.is_finite());
            let size = finite.fold(1e-12, |m: f64, v| m.max(v.abs()));
            let off = |(x, y): (&f64, &f64)| match x == y || (x.is_nan() && y.is_nan()) {
                true => 0.0,
                false => (x - y).abs() / size,
            };
            let worst = |m: f64, v: f64| if v.is_nan() { f64::INFINITY } else { m.max(v) };
            a.iter().zip(b).map(off).fold(0.0, worst)
        }
        _ => f64::INFINITY,
    };
    let number = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (None, None) => 0.0,
        (Some(a), Some(b)) => (a - b).abs(),
        _ => f64::INFINITY,
    };
    check("energy", curve(Some(&a.energy), Some(&b.energy)), 1e-9);
    check("μ", curve(Some(&a.mu), Some(&b.mu)), 1e-9);
    check("norm", curve(a.norm.as_ref(), b.norm.as_ref()), 1e-6);
    check("flat", curve(a.flat.as_ref(), b.flat.as_ref()), 1e-6);
    check("χ(k)", curve(a.chi.as_ref(), b.chi.as_ref()), 1e-3);
    check(
        "χ(R)",
        curve(a.chir_mag.as_ref(), b.chir_mag.as_ref()),
        1e-3,
    );
    check("i0", curve(a.i0.as_ref(), b.i0.as_ref()), 1e-9);
    check("stddev", curve(a.stddev.as_ref(), b.stddev.as_ref()), 1e-9);
    check("E0", number(a.e0, b.e0), 1e-6);
    check("edge step", number(a.edge_step, b.edge_step), 1e-6);
    let one = |v: Option<f64>| v.or(Some(1.0));
    check(
        "importance",
        number(one(a.importance), one(b.importance)),
        0.0,
    );
    check("shift", (a.energy_shift - b.energy_shift).abs(), 1e-9);
    let errors = (a.energy_shift_error, b.energy_shift_error);
    check("shift's ±", number(errors.0, errors.1), 1e-9);
    let foil = |g: &XasGroup| g.reference.as_ref().map(|r| r.mu.clone());
    check("foil", curve(foil(a).as_ref(), foil(b).as_ref()), 1e-9);
    let foil = |g: &XasGroup| g.reference.as_ref().and_then(|r| r.e0);
    if foil(a).is_some() {
        check("foil's E0", number(foil(a), foil(b)), 1e-6);
    }
    let kind = |g: &XasGroup| (g.label.clone(), g.data_type, g.normalized, g.merged);
    if kind(a) != kind(b) {
        out.push(format!("{:?} is {:?}", kind(a), kind(b)));
    }
    if a.absorber.is_some() && a.absorber != b.absorber {
        out.push(format!("{:?} is {:?}", a.absorber, b.absorber));
    }
    out
}

/// `g` computed anew with its own settings.
fn anew(g: &XasGroup, base: &ReduceParams) -> XasGroup {
    let mut out = g.clone();
    let stages = match (g.energy.is_empty(), g.data_type) {
        (true, _) => Stages::Transform,
        (_, DataType::Xanes) => Stages::Normalize,
        _ => Stages::Background,
    };
    let settings = g.settings(base).into_owned();
    if stages.run(&mut out, &settings).is_err() && Stages::of(&out) != Stages::Normalize {
        out.clear_derived();
    }
    out
}

/// Save the groups, read them with other settings and compare; they are then
/// the ones read.
fn save_and_read(seed: u64, all: &mut [Made], base: &ReduceParams, wrong: &mut Vec<String>) {
    let saved = AthenaProject::from_groups(all.iter().map(|m| &m.g), base, "test");
    let mut others = settings(&mut Rng::new(seed + 1000));
    (others.pre.e0, others.autobk.ek0) = (Some(9000.0), Some(9000.0));
    (others.pre.step, others.autobk.edge_step) = (Some(5.0), Some(5.0));
    others.autobk.k_std = Some(vec![0.0, 20.0]);
    others.autobk.chi_std = Some(vec![0.3, 0.1]);
    let read = AthenaProject::parse(&saved.project.to_text()).unwrap();
    let read = read.to_groups(&others).reduce(|| {});
    assert_eq!(
        read.groups.len(),
        all.len(),
        "seed {seed}: {:?}",
        read.notes
    );
    for (Made { g, did }, (back, ran)) in all.iter_mut().zip(read.groups) {
        let named = format!("'{}'", g.label);
        let notes = saved.notes.iter().chain(&read.notes);
        let told: Vec<_> = notes.filter(|n| n.starts_with(&named)).collect();
        let excused = |n: &&String| n.contains("not use") || n.contains("not a group saved");
        let mut off = differ(&anew(g, base), &back);
        if Stages::of(g) != Stages::Raw {
            let mut read = back.clone();
            // A group whose background was refused shows its normalization
            // alone; read, it is computed with the background it had.
            if Stages::of(g) == Stages::Normalize {
                (read.chi, read.chir_mag) = (None, None);
            }
            off.extend(differ(g, &read).into_iter().map(|d| format!("shown {d}")));
        }
        if !off.is_empty() && !told.iter().any(excused) {
            wrong.push(format!(
                "seed {seed} {named}: {}\n  did {}\n  read: {ran:?}, notes {told:?}",
                off.join(", "),
                did.join("\n      ")
            ));
        }
        *g = back;
        did.push("saved and read".into());
    }
}

/// A background refused at another E0 leaves the group that normalization and
/// all the settings asked for: they are refused again, here and read back, and
/// with the one at fault put right compute it all at the one E0.
#[test]
fn a_group_has_one_e0_after_a_background_was_refused() {
    let base = ReduceParams::default();
    let run = |g: &mut XasGroup, p: &ReduceParams| {
        reduce_group(g, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0)
    };
    let at = |e0, kmin| {
        let mut p = base.clone();
        (p.pre.e0, p.autobk.ek0) = (e0, e0);
        (p.autobk.kmin, p.autobk.kmax) = (kmin, Some(14.0));
        p
    };
    for (first, then) in [
        (Some(8979.0), Some(8985.0)),
        (Some(8985.0), None),
        (None, Some(8985.0)),
    ] {
        let mut want = cu();
        run(&mut want, &at(then, 0.0)).unwrap();
        let mut g = cu();
        run(&mut g, &at(first, 0.0)).unwrap();
        let refused = run(&mut g, &at(then, 15.0)).unwrap_err();

        let saved = AthenaProject::from_groups([&g], &base, "test").project;
        let read = saved.to_groups(&base).reduce(|| {}).groups.remove(0).0;
        for (how, mut g) in [("here", g), ("read", read)] {
            let how = format!("E0 {first:?}, then {then:?}, {how}");
            g.label.clone_from(&want.label);
            assert!(g.norm.is_some() && g.chi.is_none(), "{how}");
            change_data_type(&mut g, DataType::Xanes, false, &base).unwrap();
            let again = change_data_type(&mut g, DataType::Mu, false, &base);
            assert_eq!(again, Err(refused.clone()), "{how}");
            let own = &mut g.reduced_with.as_mut().unwrap().autobk;
            assert_eq!(std::mem::replace(&mut own.kmin, 0.0), 15.0, "{how}");
            change_data_type(&mut g, DataType::Mu, false, &base).unwrap();
            let off = differ(&want, &g);
            assert!(off.is_empty(), "{how}: {off:?}");
        }
    }
}

/// Of groups each the next one's background standard, a note names every one
/// that comes back with another χ(k), however far the standard that is not
/// used is from it.
#[test]
fn a_group_is_named_when_its_standard_comes_back_another() {
    let base = defaults();
    let reduced = |label: &str, rbkg: f64, standard: Option<&XasGroup>| {
        let mut g = cu();
        g.label = label.to_owned();
        let mut p = base.clone();
        p.autobk.rbkg = rbkg;
        p.autobk.k_std = standard.and_then(|s| s.k.clone());
        p.autobk.chi_std = standard.and_then(|s| s.chi.clone());
        reduce_group(&mut g, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0).unwrap();
        g
    };
    let first = reduced("first", 0.6, None);
    let again = reduced("first", 1.3, None);
    let second = reduced("second", 0.8, Some(&first));
    let third = reduced("third", 1.0, Some(&second));
    let fourth = reduced("fourth", 1.2, Some(&third));
    let beside = reduced("beside", 1.2, Some(&first));
    let chain = ["second", "third", "fourth"];
    let all = ["second", "third", "fourth", "beside"];
    let cases = [
        ("saved with it", Some(&first), false, &chain[..]),
        ("reduced again", Some(&again), false, &all),
        ("not saved", None, false, &all),
        ("its record gone", Some(&first), true, &all),
    ];
    for (case, first, gone, named) in cases {
        let had = first.into_iter().chain([&second, &third, &fourth, &beside]);
        let had: Vec<_> = had.collect();
        let mut saved = AthenaProject::from_groups(had.iter().copied(), &base, "test");
        if gone {
            saved.project.records.remove(0);
        }
        let read = saved.project.to_groups(&base).reduce(|| {});
        let notes = [saved.notes, read.notes].concat();
        let (mut told, mut changed) = (Vec::new(), Vec::new());
        for (g, _) in &read.groups {
            let about = format!("'{}': its ", g.label);
            let of = |n: &&String| n.starts_with(&about) && n.contains("standard");
            if notes.iter().any(|n| of(&n)) {
                told.push(g.label.as_str());
            }
            let was = had.iter().find(|h| h.label == g.label).unwrap();
            if !differ(was, g).is_empty() {
                changed.push(g.label.as_str());
            }
        }
        assert_eq!(changed, named, "{case}");
        assert_eq!(told, named, "{case}: {notes:#?}");
    }
}

#[test]
fn a_group_comes_back_from_a_project_as_it_was_whatever_was_done_to_it() {
    const SEEDS: std::ops::RangeInclusive<u64> = 1..=40;
    // The AUTOBK fits of these take thousands of evaluations, as larch's do.
    const SLOW: [u64; 7] = [9, 13, 14, 26, 27, 32, 38];
    let wrong = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for seed in SEEDS.filter(|s| !SLOW.contains(s)) {
            let wrong = &wrong;
            s.spawn(move || {
                let (mut r, base, mut found) = (Rng::new(seed), defaults(), Vec::new());
                let n = 2 + r.below(2);
                let mut all: Vec<_> = (0..n).map(|i| scan(&mut r, format!("g{i}"))).collect();
                for _ in 0..2 {
                    for _ in 0..4 {
                        if let Some((at, made)) = edit(&mut r, &all, &base) {
                            match all.get_mut(at) {
                                Some(was) => *was = made,
                                None => all.push(made),
                            }
                        }
                    }
                    save_and_read(seed, &mut all, &base, &mut found);
                }
                // What is wrong once is so after each later save.
                wrong.lock().unwrap().extend(found.into_iter().take(1));
            });
        }
    });
    let wrong = wrong.into_inner().unwrap();
    assert!(
        wrong.is_empty(),
        "{} seeds:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}
