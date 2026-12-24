//! What a tool keeps of the group it works on, swept over every field of
//! [`XasGroup`]: the names come from the struct as it is serialized, so a new
//! field fails here until a table below says what becomes of it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use feffit::xasdata::process::align::{AlignWith, apply_alignment, calibrate_group, shift_group};
use feffit::xasdata::process::difference::DiffForm;
use feffit::xasdata::process::e0::{E0BeforeShift, E0Method, set_e0};
use feffit::xasdata::process::merge::{MergeSpace, MergeWeight, merge_groups};
use feffit::xasdata::process::rebin::{RebinGrid, rebin_group};
use feffit::xasdata::process::{How, change_data_type, compute_like};
use feffit::xasdata::{
    AthenaArgs, AthenaProject, AthenaStatement, AutobkParams, ColumnFile, ColumnsRead, DataType,
    EnergyColumn, EnergyUnit, FtParams, MonitorPolicy, MuSpec, PreEdgeParams, RangeSide,
    ReduceParams, Reference, ReferenceColumns, SmoothForm, Stages, Window, XasGroup, XftrParams,
    auto_deglitch, autobk_group, build_group, deglitch_point, deglitch_range, normalize,
    reduce_all, reduce_group, smooth_mu, trim, xftf_group, xftr_group,
};
use serde_json::Value;

/// A group's fields by name, those of its reference, its Athena record and
/// the settings it was reduced with each on its own; one that is not there
/// has no entry.
type Fields = BTreeMap<String, Value>;

fn fields(g: &XasGroup) -> Fields {
    fn add(out: &mut Fields, name: String, v: Value) {
        match v {
            Value::Object(m) => m
                .into_iter()
                .for_each(|(k, v)| add(out, format!("{name}.{k}"), v)),
            Value::Null => {}
            v => {
                out.insert(name, v);
            }
        }
    }
    let Value::Object(top) = serde_json::to_value(g).unwrap() else {
        panic!("a group is an object");
    };
    let mut out = Fields::new();
    for (k, v) in top {
        add(&mut out, k, v);
    }
    out
}

/// A group without anything of its own, but settings, each at its default.
fn blank() -> Fields {
    fields(&XasGroup {
        reduced_with: Some(ReduceParams::default()),
        ..XasGroup::default()
    })
}

/// Settings that each differ from the default.
fn settings() -> ReduceParams {
    let k: Vec<f64> = (0..300).map(|i| 0.05 * f64::from(i)).collect();
    let chi = k.iter().map(|k| 0.1 * (4.4 * k).sin()).collect();
    ReduceParams {
        pre: PreEdgeParams {
            e0: Some(8980.5),
            step: Some(2.5),
            nnorm: Some(1),
            nvict: 1,
            npre: 0,
            pre1: Some(-140.0),
            pre2: Some(-40.0),
            norm1: Some(120.0),
            norm2: Some(700.0),
            make_flat: false,
        },
        autobk: AutobkParams {
            rbkg: 1.1,
            nknots: Some(9),
            ek0: Some(8980.5),
            edge_step: Some(2.5),
            kmin: 0.5,
            kmax: Some(13.5),
            kweight: 2,
            dk: 0.5,
            win: Window::Kaiser,
            nfft: 1024,
            kstep: 0.04,
            nclamp: 4,
            clamp_lo: 2.0,
            clamp_hi: 12.0,
            k_std: Some(k),
            chi_std: Some(chi),
        },
        ft: FtParams {
            kmin: 2.5,
            kmax: 11.5,
            kweight: 3,
            dk: 1.5,
            window: Window::Parzen,
            rmax_out: 8.0,
            nfft: 1024,
            kstep: 0.04,
        },
        xftr: XftrParams {
            rmin: 1.2,
            rmax: 2.8,
            dr: 0.3,
            rweight: 1,
            window: Window::Welch,
            qmax_out: 13.0,
            nfft: 1024,
        },
    }
}

fn record(key: &str) -> AthenaArgs {
    AthenaArgs {
        key: key.to_owned(),
        args: vec![
            ("bkg_z".to_owned(), "cu".into()),
            ("fft_edge".to_owned(), "k".into()),
            ("importance".to_owned(), "3".into()),
        ],
        other: vec!["$xdi = ''".to_owned()],
        project: 7,
        standard: Some((vec![0.0, 1.0], vec![0.1, 0.2])),
        journal: vec!["a line".to_owned()],
        statements: vec![AthenaStatement {
            text: "%plot_features = ('e_mu' => 'm')".to_owned(),
            names: Vec::new(),
        }],
    }
}

/// How a fluorescence scan with a foil was read, by every choice there is.
fn columns_read() -> Option<ColumnsRead> {
    let text = "8.98 1 2 3 4 5\n8.99 1 2 3 4 5\n9.00 1 2 3 4 5\n";
    let file = ColumnFile::from_text_skip(text, Some(1)).unwrap();
    let spec = MuSpec::Fluorescence {
        energy: EnergyColumn {
            index: 0,
            unit: Some(EnergyUnit::Kev),
        },
        i0: 1,
        channels: vec![2, 3],
    };
    let foil = Some(ReferenceColumns { it: 4, iref: 5 });
    let read = build_group(&file, &spec, foil, MonitorPolicy::ClampNonPositive);
    read.unwrap().0.columns_read
}

/// The Cu foil with a value of its own in every field, but for the data type
/// a μ(E) has.
fn mu_group() -> XasGroup {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/cu.xmu");
    let (energy, mu): (Vec<f64>, Vec<f64>) = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim().starts_with('#'))
        .map(|l| {
            let mut it = l.split_whitespace().map(|v| v.parse::<f64>().unwrap());
            (it.next().unwrap(), it.next().unwrap())
        })
        .unzip();
    let ramp = |a: f64| Some((0..mu.len()).map(|i| a + 1e-3 * i as f64).collect());
    let mut g = XasGroup {
        filename: Some("cu.xmu".into()),
        columns_read: columns_read(),
        made_from: Some("merge of a, b".to_owned()),
        source_header: vec!["# Beamline: 13-BM-D".to_owned()],
        energy_shift: 0.5,
        energy_shift_error: Some(0.125),
        i0: ramp(1.0),
        it: ramp(2.0),
        iflu: ramp(3.0),
        iref: ramp(4.0),
        signal: ramp(5.0),
        stddev: ramp(6.0),
        ..XasGroup::from_mu("cu", energy, mu.clone())
    };
    let p = settings();
    reduce_group(&mut g, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0).unwrap();
    g.bkg_gave_up = Some(26_003);
    g.reference = Some(Reference {
        mu: mu.iter().map(|m| 0.5 * m + 1.0).collect(),
        e0: Some(8979.0),
        athena: Some(record("foil")),
    });
    g.athena = Some(record("data"));
    g.importance = Some(3.0);
    g.absorber = Some(("Cu".to_owned(), "K".to_owned()));
    g.merged = Some(MergeSpace::Chi);
    g.e0_before_shift = vec![E0BeforeShift {
        of: "a".to_owned(),
        spectrum: AlignWith::Mu,
        e0: 8980.5,
        shift: 1.5,
        found: 8982.0,
    }];
    g.edits = vec!["trimmed".to_owned()];
    g.file_number = Some(4);
    g
}

/// The same as a XANES spectrum normalized already: a value of its own in
/// every field.
fn xanes_group() -> XasGroup {
    XasGroup {
        data_type: DataType::Xanes,
        normalized: true,
        merged: Some(MergeSpace::Norm),
        ..mu_group()
    }
}

/// What is computed of a spectrum with its settings.
const DERIVED: &str = "e0 edge_step pre1 pre2 norm1 norm2 nnorm rbkg pre_edge post_edge norm flat \
     dmude bkg bkg_gave_up delta_bkg k chi delta_chi r chir_mag chir_re chir_im q chiq_mag chiq_re chiq_im";

/// The names of a table's `row`; `x.*` is every field below `x`.
fn names<'a>(row: &'a str, all: &'a BTreeSet<String>) -> impl Iterator<Item = &'a str> {
    row.split_whitespace().flat_map(move |name| {
        let below = name.strip_suffix('*');
        all.iter().map(String::as_str).filter(move |f| match below {
            Some(below) => f.starts_with(below),
            None => *f == name,
        })
    })
}

/// A field without a value of its own cannot be seen lost: name it here.
#[test]
fn the_sweeps_group_has_a_value_of_its_own_in_every_field() {
    let (full, blank) = (fields(&xanes_group()), blank());
    let same: Vec<_> = full
        .iter()
        .filter(|(k, v)| blank.get(*k) == Some(v))
        .collect();
    assert!(same.is_empty(), "at the default: {same:?}");
    let Value::Object(all) = serde_json::to_value(XasGroup::default()).unwrap() else {
        panic!("a group is an object");
    };
    let held = |name: &String| full.keys().any(|k| k.split('.').next() == Some(name));
    let missing: Vec<_> = all.keys().filter(|k| !held(k)).collect();
    assert!(missing.is_empty(), "without a value: {missing:?}");
}

/// The columns of the tables of made groups.
fn column(how: How) -> usize {
    match how {
        How::Merge(MergeSpace::Mu) => 0,
        How::Merge(MergeSpace::Norm) => 1,
        How::Merge(MergeSpace::Chi) => 2,
        How::Rebin => 3,
        How::Difference(DiffForm::Mu) => 4,
        How::Difference(_) => 5,
        How::CorrectedMu => 6,
        How::CorrectedChi => 7,
    }
}

const COLUMNS: usize = 8;

fn hows() -> Vec<How> {
    let mut hows = vec![
        How::Merge(MergeSpace::Mu),
        How::Merge(MergeSpace::Norm),
        How::Merge(MergeSpace::Chi),
        How::Rebin,
        How::CorrectedMu,
        How::CorrectedChi,
    ];
    hows.extend(DiffForm::ALL.map(How::Difference));
    let columns: BTreeSet<usize> = hows.iter().map(|&h| column(h)).collect();
    assert!(columns.into_iter().eq(0..COLUMNS), "a tool is not swept");
    hows
}

/// The group the tool makes of `source` as `how`, not computed yet.
fn make(source: &XasGroup, how: How) -> XasGroup {
    let less = |y: &[f64]| y.iter().map(|v| 0.9 * v).collect::<Vec<_>>();
    match how {
        How::Merge(space) => {
            let mut second = source.clone();
            second.label = "second".to_owned();
            second.importance = Some(1.0);
            second.absorber = Some(("Fe".to_owned(), "L3".to_owned()));
            second.source_header = vec!["# Beamline: another".to_owned()];
            second.mu = less(&source.mu);
            second.norm = source.norm.as_deref().map(less);
            second.chi = source.chi.as_deref().map(less);
            if let Some(foil) = &mut second.reference {
                foil.mu = less(&foil.mu);
                foil.e0 = Some(8978.0);
                foil.athena = None;
            }
            merge_groups(&[source, &second], space, MergeWeight::Importance)
                .unwrap()
                .group
        }
        How::Rebin => rebin_group(source, &RebinGrid::default()).unwrap(),
        How::Difference(_) | How::CorrectedMu | How::CorrectedChi => {
            let (x, y) = match how {
                How::CorrectedChi => (&source.k, &source.chi),
                _ => (&Some(source.energy.clone()), &Some(source.mu.clone())),
            };
            let (x, y) = (x.as_deref().unwrap(), y.as_deref().unwrap());
            XasGroup::made(source, &[], how, "made", x[2..].to_vec(), less(&y[2..]))
        }
    }
}

/// Fields and what each tool makes of the source's, a letter for a column
/// each — `K`ept, `S`et anew or `.` dropped — and why.
type Table = &'static [(&'static str, &'static str, &'static str)];

/// Every field of `of(source, how)` against `table`, for each tool, on a μ(E)
/// and on a XANES spectrum, for which a field is kept or dropped only when it
/// is for both.
fn check(table: Table, among: impl Fn(&str) -> bool, of: impl Fn(&XasGroup, How) -> XasGroup) {
    let sources = [mu_group(), xanes_group()].map(|g| (fields(&g), g));
    let blank = blank();
    let mut all: BTreeSet<String> = sources[0].0.keys().cloned().collect();
    all.extend(blank.keys().cloned());
    all.retain(|f| among(f));
    let mut wrong = Vec::new();
    let mut listed = BTreeSet::new();
    for (row, _, why) in table {
        for f in names(row, &all) {
            assert!(listed.insert(f), "{f} is in two rows");
        }
        assert!(!why.is_empty());
    }
    for f in &all {
        if !listed.contains(f.as_str()) {
            wrong.push(format!("{f} is not in the table"));
        }
    }
    for how in hows() {
        let made = sources.each_ref().map(|(s, g)| (s, fields(&of(g, how))));
        for (row, fates, why) in table {
            assert_eq!(fates.len(), COLUMNS, "{row}");
            for f in names(row, &all) {
                let fate = if made.iter().all(|(s, m)| m.get(f) == s.get(f)) {
                    'K'
                } else if made.iter().all(|(_, m)| m.get(f) == blank.get(f)) {
                    '.'
                } else {
                    'S'
                };
                let want = fates.as_bytes()[column(how)] as char;
                if fate != want {
                    wrong.push(format!("{how:?}: {f} is {fate}, not {want} ({why})"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Merged as μ(E), normalized μ(E), χ(k); rebinned; difference in μ(E), in
/// another form; μ(E), χ(k) corrected for self-absorption.
const MADE: Table = &[
    ("label", "SSSSSSSS", "the tool names it"),
    ("made_from", "SSSSSSSS", "of the source, not of its sources"),
    ("energy mu", "SS.SSSS.", "the spectrum the tool computed"),
    ("k chi", "..S....S", "the spectrum the tool computed"),
    ("stddev", "SSS.....", "the spread is a merge's"),
    ("merged", "SSS.....", "Athena's is_merge"),
    ("absorber", "KKKKKKKK", "it is the source's element still"),
    (
        "source_header",
        "KKKKKKKK",
        "Demeter's xdi_make_clone keeps it",
    ),
    (
        "importance",
        "KKKK....",
        "Athena clones these, not the others",
    ),
    ("data_type", "KK.K.SK.", "a difference is XANES but in μ(E)"),
    ("normalized", "KK.K.S..", "a corrected spectrum is μ(E)"),
    ("i0 signal", "...S....", "the source's on the new energies"),
    (
        "reference.mu",
        "SS.S....",
        "the source's on the new energies, or the scans' merged",
    ),
    (
        "reference.e0 reference.athena.*",
        "KK.K....",
        "it is the first foil",
    ),
    ("it iflu iref", "........", "columns μ(E) was made of"),
    (
        "filename file_number columns_read.* athena.*",
        "........",
        "it is of no file and no record",
    ),
    ("edits", "SSSSSSSS", "each source's, with its label"),
    (
        "energy_shift energy_shift_error",
        "........",
        "its energies are the shifted ones",
    ),
    (
        "e0_before_shift",
        "SSS.SSSS",
        "the source's, less its energy shift; a rebinned one finds its own",
    ),
];

/// `made` keeps only what the table says of the source.
#[test]
fn a_made_group_keeps_what_the_table_says_of_its_source() {
    let derived = |f: &str| DERIVED.split_whitespace().any(|d| d == f);
    check(
        MADE,
        |f| !f.starts_with("reduced_with") && (!derived(f) || matches!(f, "k" | "chi")),
        make,
    );
}

/// The settings a made group is computed with.
const COMPUTED: Table = &[
    (
        "reduced_with.pre.pre1 reduced_with.pre.pre2 reduced_with.pre.norm1 reduced_with.pre.norm2 \
         reduced_with.pre.nnorm reduced_with.pre.nvict reduced_with.pre.npre reduced_with.pre.make_flat",
        "KKKKKKKK",
        "any group's",
    ),
    (
        "reduced_with.autobk.rbkg reduced_with.autobk.nknots reduced_with.autobk.kmin \
         reduced_with.autobk.kmax reduced_with.autobk.kweight reduced_with.autobk.dk \
         reduced_with.autobk.win reduced_with.autobk.nfft reduced_with.autobk.kstep \
         reduced_with.autobk.nclamp reduced_with.autobk.clamp_lo reduced_with.autobk.clamp_hi",
        "KKKKKKKK",
        "any group's",
    ),
    (
        "reduced_with.ft.* reduced_with.xftr.*",
        "KKKKKKKK",
        "any group's",
    ),
    (
        "reduced_with.pre.e0",
        "KKK.KKK.",
        "at the source's E0; a rebinned one finds its own, χ(k) has none",
    ),
    (
        "reduced_with.pre.step",
        "K.KK....",
        "a step on the scale of the source's μ(E)",
    ),
    (
        "reduced_with.autobk.k_std reduced_with.autobk.chi_std",
        "KKKK....",
        "a standard for the source's χ(k)",
    ),
];

/// A program that writes NXxas leaves them out, also after an Athena project.
#[test]
fn a_difference_spectrum_is_known_as_one() {
    let source = mu_group();
    for how in hows() {
        let is_difference = matches!(how, How::Difference(_));
        let made = make(&source, how);
        assert_eq!(made.is_difference(), is_difference, "{how:?}");
        let project = AthenaProject::from_groups([&made], &settings(), "a test").project;
        let read = AthenaProject::parse(&project.to_text()).unwrap();
        let read = &read.to_groups(&settings()).groups[0].group;
        assert_eq!(read.made_from, None);
        assert_eq!(
            read.is_difference(),
            is_difference,
            "{how:?} from a project"
        );
    }
    let of_athena = |text: &str| {
        let mut group = source.clone();
        group.made_from = None;
        let record = group.athena.as_mut().unwrap();
        record.args.push(("source".to_owned(), text.into()));
        group.is_difference()
    };
    assert!(of_athena("Computed difference spectrum"));
    assert!(!of_athena("/data/difference spectrum.dat"));
}

#[test]
fn a_made_group_is_computed_with_the_settings_the_table_says() {
    check(
        COMPUTED,
        |f| f.starts_with("reduced_with"),
        |source, how| {
            let mut made = make(source, how);
            compute_like(&mut made, source, how, &ReduceParams::default()).unwrap();
            made
        },
    );
}

/// What an edit of a group in place leaves of its derived stages.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Computed {
    /// Computed again with its settings, which then hold the standard its
    /// record held for its first background.
    Again,
    /// Dropped: the spectrum is another.
    Dropped,
}

/// A function that edits a group in place, by its name before anything else
/// in `name`, and the fields it is about.
struct Edit {
    name: &'static str,
    run: fn(&mut XasGroup),
    about: &'static str,
    computed: Computed,
}

const E0: &str = "reduced_with.pre.e0";
const POINTS: &str = "energy mu i0 it iflu iref signal stddev reference.mu edits";

fn edits() -> Vec<Edit> {
    use Computed::{Again, Dropped};
    let edit = |name, run, about, computed| Edit {
        name,
        run,
        about,
        computed,
    };
    const SETTINGS: &str = "reduced_with.*";
    vec![
        edit(
            "normalize",
            |g| normalize(g, &settings().pre).unwrap(),
            SETTINGS,
            Again,
        ),
        edit(
            "autobk_group",
            |g| autobk_group(g, &settings().autobk, 1.0).unwrap(),
            SETTINGS,
            Again,
        ),
        edit(
            "xftf_group",
            |g| assert!(xftf_group(g, &settings().ft).unwrap()),
            SETTINGS,
            Again,
        ),
        edit(
            "xftr_group",
            |g| assert!(xftr_group(g, &settings().xftr).unwrap()),
            SETTINGS,
            Again,
        ),
        edit(
            "reduce_all",
            |g| {
                let p = settings();
                let gs = std::slice::from_mut(g);
                let done = reduce_all(gs, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0);
                assert!(done[0].1.is_ok());
            },
            "",
            Again,
        ),
        edit(
            "run of a record's Stages",
            |g| Stages::Background.run(g, &settings()).unwrap(),
            "",
            Again,
        ),
        edit(
            "shift_group",
            |g| shift_group(g, 0.25, None, &ReduceParams::default()).unwrap(),
            "energy energy_shift energy_shift_error edits",
            Again,
        ),
        edit(
            "apply_alignment",
            |g| apply_alignment(g, 0.25, Some(0.5), &ReduceParams::default()).unwrap(),
            "energy energy_shift energy_shift_error edits",
            Again,
        ),
        edit(
            "calibrate_group",
            |g| {
                calibrate_group(g, 8980.0, 8979.0, AlignWith::Mu, &ReduceParams::default()).unwrap()
            },
            "energy energy_shift energy_shift_error reduced_with.pre.e0 edits",
            Again,
        ),
        edit(
            "calibrate_group by the foil",
            |g| {
                calibrate_group(
                    g,
                    8980.0,
                    8978.0,
                    AlignWith::Reference,
                    &ReduceParams::default(),
                )
                .unwrap()
            },
            "energy energy_shift energy_shift_error reference.e0 edits",
            Again,
        ),
        edit(
            "set_e0",
            |g| {
                set_e0(g, E0Method::Default, &ReduceParams::default()).unwrap();
            },
            E0,
            Again,
        ),
        edit(
            "change_data_type",
            |g| change_data_type(g, DataType::Mu, true, &ReduceParams::default()).unwrap(),
            "normalized",
            Again,
        ),
        edit(
            "change_data_type to XANES",
            |g| change_data_type(g, DataType::Xanes, false, &ReduceParams::default()).unwrap(),
            "data_type",
            Again,
        ),
        edit(
            "deglitch_point",
            |g| assert_eq!(deglitch_point(g, 9100.0).unwrap(), 1),
            POINTS,
            Dropped,
        ),
        edit(
            "deglitch_range",
            |g| assert!(deglitch_range(g, RangeSide::Between, 9100.0, 9110.0).unwrap() > 0),
            POINTS,
            Dropped,
        ),
        edit(
            "auto_deglitch",
            |g| assert!(auto_deglitch(g, 3.0).unwrap() > 0),
            POINTS,
            Dropped,
        ),
        edit(
            "trim",
            |g| assert!(trim(g, 8800.0, 9500.0).unwrap() > 0),
            POINTS,
            Dropped,
        ),
        edit(
            "smooth_mu",
            |g| smooth_mu(g, 1.0, SmoothForm::Gaussian).unwrap(),
            "mu edits",
            Dropped,
        ),
        edit(
            "reduce_group, failing",
            |g| {
                let mut p = settings();
                p.pre.e0 = Some(f64::NAN);
                reduce_group(g, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0).unwrap_err();
            },
            "reduced_with.pre.e0",
            Dropped,
        ),
    ]
}

/// A tool that edits a group in place changes the fields it is about, and no
/// other.
#[test]
fn an_edit_in_place_changes_only_what_it_is_about() {
    let source = mu_group();
    let before = fields(&source);
    let all: BTreeSet<String> = fields(&xanes_group())
        .into_keys()
        .chain(blank().into_keys())
        .collect();
    let mut wrong = Vec::new();
    for edit in edits() {
        let mut g = source.clone();
        (edit.run)(&mut g);
        let after = fields(&g);
        for f in &all {
            let derived = DERIVED.split_whitespace().any(|d| d == f);
            let changed = before.get(f) != after.get(f);
            if edit.computed == Computed::Again && f == "athena.standard" {
                continue;
            }
            if !derived && changed != names(edit.about, &all).any(|a| a == f) {
                let what = if changed { "changes" } else { "leaves" };
                wrong.push(format!("{} {what} {f}", edit.name));
            }
            if derived && edit.computed == Computed::Dropped && after.contains_key(f) {
                wrong.push(format!("{} leaves {f} of the spectrum before", edit.name));
            }
        }
        if edit.computed == Computed::Again && g.norm.is_none() {
            wrong.push(format!("{} does not compute it again", edit.name));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A group tells what was done to its μ(E), in order, and nothing of an edit
/// that did nothing or failed.
#[test]
fn a_group_tells_what_was_done_to_its_mu() {
    let mut g = XasGroup {
        edits: Vec::new(),
        ..mu_group()
    };
    let any = ReduceParams::default();
    let at = g.energy[3];
    let removed = deglitch_range(&mut g, RangeSide::Below, at, 0.0).unwrap();
    assert_eq!(removed, 3);
    deglitch_point(&mut g, at).unwrap();
    let above = g.energy[g.energy.len() - 1];
    deglitch_range(&mut g, RangeSide::Above, above, f64::NAN).unwrap();
    assert_eq!(auto_deglitch(&mut g, 3.0), Ok(1));
    trim(&mut g, 9500.0, 8800.0).unwrap();
    smooth_mu(&mut g, 1.5, SmoothForm::Lorentzian).unwrap();
    shift_group(&mut g, 0.25, None, &any).unwrap();
    apply_alignment(&mut g, -0.1234, None, &any).unwrap();
    let told = [
        format!("removed 3 points below {at:.2} eV"),
        format!("removed the point at {at:.2} eV"),
        format!("removed 1 point from {above:.2} eV up"),
        "removed 1 glitch point found at 3 sigma".to_owned(),
        "trimmed to 8800.00 to 9500.00 eV".to_owned(),
        "smoothed with a Lorentzian of sigma 1.50 eV".to_owned(),
        "energies moved by 0.250 eV".to_owned(),
        "energies moved by -0.123 eV".to_owned(),
    ];
    assert_eq!(g.edits, told);

    // An end that is left open is where the data end.
    let (first, last) = (g.energy[0], g.energy[g.energy.len() - 1]);
    let mut open = g.clone();
    trim(&mut open, 9000.0, f64::INFINITY).unwrap();
    trim(&mut open, 9300.0, f64::NEG_INFINITY).unwrap();
    let told_open = [
        format!("trimmed to 9000.00 to {last:.3} eV"),
        format!("trimmed to {:.3} to 9300.00 eV", open.energy[0]),
    ];
    assert_eq!(open.edits[told.len()..], told_open);
    assert!(first < 9000.0);

    trim(&mut g, 0.0, 1e5).unwrap();
    trim(&mut g, 1.0, 2.0).unwrap_err();
    smooth_mu(&mut g, f64::NAN, SmoothForm::Gaussian).unwrap_err();
    shift_group(&mut g, 0.0, None, &any).unwrap();
    change_data_type(&mut g, DataType::Xanes, false, &any).unwrap();
    set_e0(&mut g, E0Method::Default, &any).unwrap();
    assert_eq!(g.edits, told);

    let mut second = XasGroup {
        label: "b".to_owned(),
        edits: vec!["smoothed".to_owned()],
        ..g.clone()
    };
    second.mu.iter_mut().for_each(|m| *m *= 0.9);
    g.edits.truncate(2);
    let merged = merge_groups(&[&g, &second], MergeSpace::Mu, MergeWeight::Importance);
    let told = [
        format!("cu: {}", told[0]),
        format!("cu: {}", told[1]),
        "b: smoothed".to_owned(),
    ];
    assert_eq!(merged.unwrap().group.edits, told);
}

/// A public function that takes a group to change has a case above, or a
/// reason here for none.
#[test]
fn every_function_that_edits_a_group_is_swept() {
    let elsewhere = [(
        "compute_like",
        "a_made_group_is_computed_with_the_settings_the_table_says",
    )];
    let swept: BTreeSet<&str> = edits()
        .iter()
        .map(|e| e.name.split([' ', ',']).next().unwrap())
        .chain(elsewhere.map(|(name, _)| name))
        .collect();
    let found = editors();
    let found: BTreeSet<&str> = found.iter().map(String::as_str).collect();
    assert_eq!(found, swept, "the functions, and those with a case");
}

/// The public functions that take a group to change, as the sources have them.
fn editors() -> BTreeSet<String> {
    let mut dirs = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
    let mut found = BTreeSet::new();
    while let Some(dir) = dirs.pop() {
        for path in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for item in text.split("pub fn ").skip(1) {
                let signature = item.split('{').next().unwrap();
                let takes = signature.rsplit_once("->").map_or(signature, |(p, _)| p);
                let name = signature.split(['(', '<']).next().unwrap();
                let edits = ["&mut XasGroup", "&mut [XasGroup]"]
                    .iter()
                    .any(|group| takes.contains(group));
                if edits {
                    found.insert(name.to_owned());
                }
            }
        }
    }
    found
}

/// What a function that edits a group does to one of χ(k) alone.
enum OnChi {
    /// Fails so, and leaves it as it was.
    Refuses(&'static str),
    /// Finds nothing to do, and leaves it as it was.
    Nothing,
    Transforms,
}

type Run = fn(&mut XasGroup) -> Result<(), String>;

/// By the function's name before anything else.
fn on_chi() -> Vec<(&'static str, Run, OnChi)> {
    use OnChi::{Nothing, Refuses, Transforms};
    fn told<T, E: std::fmt::Display>(done: Result<T, E>) -> Result<(), String> {
        done.map(|_| ()).map_err(|e| e.to_string())
    }
    const NO_MU: OnChi = Refuses("the group has no μ(E)");
    const NO_POINTS: OnChi = Refuses("the spectrum has 0 usable point(s); 14 needed");
    vec![
        (
            "normalize",
            |g| told(normalize(g, &settings().pre)),
            NO_POINTS,
        ),
        (
            "autobk_group",
            |g| told(autobk_group(g, &settings().autobk, 1.0)),
            NO_POINTS,
        ),
        (
            "xftf_group",
            |g| told(xftf_group(g, &settings().ft)),
            Transforms,
        ),
        (
            "xftr_group",
            |g| told(xftr_group(g, &settings().xftr)),
            Transforms,
        ),
        (
            "reduce_group",
            |g| {
                let p = settings();
                told(reduce_group(g, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0))
            },
            NO_MU,
        ),
        (
            "reduce_all",
            |g| {
                let (p, gs) = (settings(), std::slice::from_mut(g));
                let done = reduce_all(gs, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0);
                done.into_iter().try_for_each(|(_, r)| told(r))
            },
            Nothing,
        ),
        (
            "run of Stages::Background",
            |g| told(Stages::Background.run(g, &settings())),
            NO_MU,
        ),
        (
            "run of Stages::Normalize",
            |g| told(Stages::Normalize.run(g, &settings())),
            NO_POINTS,
        ),
        (
            "run of Stages::Transform",
            |g| told(Stages::Transform.run(g, &settings())),
            Transforms,
        ),
        (
            "shift_group",
            |g| told(shift_group(g, 1.0, Some(8980.0), &settings())),
            NO_MU,
        ),
        (
            "apply_alignment",
            |g| told(apply_alignment(g, 1.0, None, &settings())),
            NO_MU,
        ),
        (
            "calibrate_group",
            |g| {
                let with = AlignWith::Mu;
                told(calibrate_group(g, 8979.0, 8980.0, with, &settings()))
            },
            Refuses("'chi': the spectrum has 0 usable point(s); 3 needed"),
        ),
        (
            "calibrate_group by the foil",
            |g| {
                let with = AlignWith::Reference;
                told(calibrate_group(g, 8979.0, 8980.0, with, &settings()))
            },
            Refuses("'chi' has no reference foil"),
        ),
        (
            "set_e0",
            |g| told(set_e0(g, E0Method::Default, &settings())),
            Refuses("'chi' has no μ(E)"),
        ),
        (
            "set_e0 to a tabulated one",
            |g| told(set_e0(g, E0Method::Tabulated(8979.0), &settings())),
            Refuses("'chi' has no μ(E)"),
        ),
        (
            "change_data_type",
            |g| told(change_data_type(g, DataType::Mu, true, &settings())),
            NO_MU,
        ),
        (
            "change_data_type to XANES",
            |g| told(change_data_type(g, DataType::Xanes, false, &settings())),
            NO_MU,
        ),
        (
            "compute_like, as μ(E)",
            |g| told(compute_like(g, &mu_group(), How::Rebin, &settings())),
            NO_MU,
        ),
        (
            "compute_like, as χ(k)",
            |g| {
                let how = How::Merge(MergeSpace::Chi);
                told(compute_like(g, &mu_group(), how, &settings()))
            },
            Transforms,
        ),
        (
            "deglitch_point",
            |g| told(deglitch_point(g, 9100.0)),
            Nothing,
        ),
        (
            "deglitch_range",
            |g| told(deglitch_range(g, RangeSide::Between, 9100.0, 9110.0)),
            Nothing,
        ),
        ("auto_deglitch", |g| told(auto_deglitch(g, 3.0)), Nothing),
        ("trim", |g| told(trim(g, 8800.0, 9500.0)), Nothing),
        (
            "smooth_mu",
            |g| told(smooth_mu(g, 1.0, SmoothForm::Gaussian)),
            Refuses("the energies do not increase"),
        ),
    ]
}

/// The χ(k) of a group without μ(E) is its data and comes from nowhere else:
/// every public function that takes a group to change keeps it, and one that
/// cannot do its work without μ(E) leaves the whole group as it was.
#[test]
fn a_chi_alone_is_kept_by_every_edit() {
    let k: Vec<f64> = (0..200).map(|i| 0.05 * f64::from(i)).collect();
    let chi = k.iter().map(|k| (4.4 * k).sin() * (-0.02 * k * k).exp());
    let chi = XasGroup::from_chi("chi", k.clone(), chi.collect());
    let mut wrong = Vec::new();
    for (name, run, does) in on_chi() {
        for stages in [Stages::Raw, Stages::Transform] {
            let mut g = chi.clone();
            stages.run(&mut g, &settings()).unwrap();
            let before = fields(&g);
            let said = run(&mut g);
            let refusal = match does {
                OnChi::Refuses(why) => Err(why.to_owned()),
                OnChi::Nothing | OnChi::Transforms => Ok(()),
            };
            if said != refusal {
                wrong.push(format!("{name} on {stages:?} says {said:?}"));
            }
            let after = fields(&g);
            let kept = |f: &str| !matches!(does, OnChi::Transforms) || ["k", "chi"].contains(&f);
            let changed: BTreeSet<&String> = before
                .keys()
                .chain(after.keys())
                .filter(|f| kept(f) && before.get(*f) != after.get(*f))
                .collect();
            if !changed.is_empty() {
                wrong.push(format!("{name} on {stages:?} changes {changed:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let cases = on_chi();
    let swept: BTreeSet<&str> = cases
        .iter()
        .map(|(name, ..)| name.split([' ', ',']).next().unwrap())
        .collect();
    let found = editors();
    let found: BTreeSet<&str> = found.iter().map(String::as_str).collect();
    assert_eq!(found, swept, "the functions, and those with a case");
}

/// What an Athena project does not give back of a group saved in one, by the
/// kind of the group: `M` μ(E), `X` XANES, `C` χ(k); and why.
const NOT_IN_A_PROJECT: &[(&str, &str, &str)] = &[
    ("filename", "MXC", "the project is its file"),
    ("columns_read.*", "MX", "a record has no columns of a file"),
    ("edits", "MXC", "it is read from the project as it is there"),
    ("file_number", "MX", "no import of numbered files read it"),
    (
        "made_from",
        "MXC",
        "its record's source, which may be a file",
    ),
    ("it iflu iref", "MX", "a record holds μ(E) and I0"),
    (
        "athena.project reference.athena.project",
        "MXC",
        "new for each reading",
    ),
    (
        "athena.args reference.athena.args",
        "MXC",
        "they say how it is reduced now",
    ),
    (
        "athena.standard",
        "MXC",
        "the settings hold the standard, which its own record gives",
    ),
    (
        "reference.athena.standard",
        "MX",
        "a foil has no background; its record names it still",
    ),
    (
        "reduced_with.autobk.k_std reduced_with.autobk.chi_std",
        "C",
        "a χ(k) has no background",
    ),
    (
        "reduced_with.autobk.nclamp",
        "MX",
        "Athena uses 5 whatever a record says",
    ),
    (
        "reduced_with.ft.kweight",
        "MX",
        "Athena transforms with the plot's k-weight",
    ),
    (
        "reduced_with.pre.nvict reduced_with.pre.npre reduced_with.pre.make_flat \
         reduced_with.xftr.rweight",
        "MX",
        "Athena has one for all",
    ),
    (
        "reduced_with.autobk.nknots reduced_with.autobk.nfft reduced_with.autobk.kstep \
         reduced_with.ft.rmax_out reduced_with.ft.nfft reduced_with.ft.kstep \
         reduced_with.xftr.qmax_out reduced_with.xftr.nfft",
        "MX",
        "Athena's grids are its own",
    ),
];

/// `g`, with the settings the next tool computes it with.
fn with_its_settings(mut g: XasGroup) -> Fields {
    g.reduced_with = Some(g.settings(&ReduceParams::default()).into_owned());
    fields(&g)
}

/// A χ(k) with a value of its own in each field it can have.
fn chi_group() -> XasGroup {
    let mu = mu_group();
    let mut record = record("data");
    record.args.push(("is_chi".to_owned(), "1".into()));
    XasGroup {
        filename: mu.filename,
        made_from: mu.made_from,
        source_header: mu.source_header,
        stddev: mu.chi.as_ref().map(|c| vec![0.5; c.len()]),
        athena: Some(record),
        importance: mu.importance,
        absorber: mu.absorber,
        merged: mu.merged,
        e0_before_shift: mu.e0_before_shift,
        edits: mu.edits,
        ..XasGroup::from_chi("chi", mu.k.unwrap(), mu.chi.unwrap())
    }
}

/// A group saved in an Athena project with its background standard comes back
/// as it was, but for the fields the table names.
#[test]
fn an_athena_project_gives_back_what_the_table_does_not_name() {
    let AutobkParams { k_std, chi_std, .. } = settings().autobk;
    let standard = XasGroup::from_chi("standard", k_std.unwrap(), chi_std.unwrap());
    let mut wrong = Vec::new();
    for (kind, g) in [('M', mu_group()), ('X', xanes_group()), ('C', chi_group())] {
        let base = ReduceParams::default();
        let saved = AthenaProject::from_groups([&g, &standard], &base, "test").project;
        let read = AthenaProject::parse(&saved.to_text()).unwrap();
        let mut back = read.to_groups(&base).reduce(|| {}).groups;
        back[0].1.as_ref().unwrap();
        let back = with_its_settings(back.remove(0).0);
        let before = with_its_settings(g);
        let all: BTreeSet<String> = before.keys().chain(back.keys()).cloned().collect();
        for f in &all {
            let read = kind == 'C' && (f == "k" || f == "chi");
            if !read && DERIVED.split_whitespace().any(|d| d == f) {
                continue;
            }
            let lost = before.get(f) != back.get(f);
            let row = NOT_IN_A_PROJECT
                .iter()
                .find(|(row, kinds, _)| kinds.contains(kind) && names(row, &all).any(|n| n == f));
            match (lost, row) {
                (true, None) => wrong.push(format!("{kind}: {f} does not come back")),
                (false, Some((.., why))) => wrong.push(format!("{kind}: {f} comes back ({why})")),
                _ => {}
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
