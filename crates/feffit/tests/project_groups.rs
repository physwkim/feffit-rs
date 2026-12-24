//! Spectra in a project file: all that a group holds comes back to the last
//! bit, and a file with anything missing, added or changed is refused with
//! the place.

#[path = "common/record.rs"]
mod record;
#[path = "common/tree.rs"]
mod tree;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use feffit::project::{
    Attribute, Data, Group, Member, ProjectError, Value, open, put_groups, save, take_groups,
};
use feffit::xafsft::Window;
use feffit::xasdata::athena::{AthenaArgs, AthenaProject, AthenaStatement, PerlValue};
use feffit::xasdata::process::align::AlignWith;
use feffit::xasdata::process::e0::E0BeforeShift;
use feffit::xasdata::process::merge::MergeSpace;
use feffit::xasdata::xmu::{ColumnsRead, EnergyColumn, MonitorPolicy, MuSpec, ReferenceColumns};
use feffit::xasdata::{
    DataType, EnergyUnit, FtParams, ReduceParams, Reference, XasGroup, XftrParams, reduce_group,
};
use feffit::xasproc::{AutobkParams, PreEdgeParams};
use record::{
    a_member_gone_is_missed, a_member_of_another_kind_is_refused,
    a_value_that_stands_for_nothing_is_refused, data, member_at, places, refused, split,
    what_is_not_known_is_refused,
};
use tree::{Folder, Rng, contents};

/// A group with every field set, no two numbers of it alike.
fn full() -> XasGroup {
    let last = Cell::new(0.0);
    let x = || {
        last.set(last.get() + 0.125);
        last.get()
    };
    let points = |n: usize| (0..n).map(|_| x()).collect::<Vec<f64>>();
    let text = |text: &str| text.to_owned();
    let args = |key: &str, standard| AthenaArgs {
        key: text(key),
        args: vec![
            (text("bkg_e0"), PerlValue::Str(text("7112"))),
            (text("bkg_stan"), PerlValue::Undef),
            (
                text("titles"),
                PerlValue::List(vec![
                    PerlValue::Str(text("구리 \"foil\"")),
                    PerlValue::List(Vec::new()),
                ]),
            ),
        ],
        other: vec![text("@xdi = ()"), text("")],
        project: 0,
        standard: Some(standard),
        journal: vec![text("first"), text(""), text("last")],
        statements: vec![
            AthenaStatement {
                text: text("%plot_features = ()"),
                names: vec![text("abcd"), text("a/b")],
            },
            AthenaStatement {
                text: text("@LCF = ()"),
                names: Vec::new(),
            },
        ],
    };
    XasGroup {
        label: text("Cu foil/철 1"),
        filename: Some("data/구리 foil.dat".into()),
        columns_read: Some(ColumnsRead {
            spec: MuSpec::Fluorescence {
                energy: EnergyColumn {
                    index: 1,
                    unit: Some(EnergyUnit::Kev),
                },
                i0: 2,
                channels: vec![7, 3, 5],
            },
            unit: EnergyUnit::Ev,
            reference: Some(ReferenceColumns { it: 4, iref: 6 }),
            monitors: MonitorPolicy::ClampNonPositive,
            skip: Some(11),
            labels: BTreeMap::from([(1, text("Energy(keV)")), (7, text("If/1"))]),
        }),
        made_from: Some(text("merge of a, b")),
        energy: points(4),
        energy_shift: x(),
        energy_shift_error: Some(x()),
        mu: points(4),
        i0: Some(points(4)),
        it: Some(points(4)),
        iflu: Some(points(4)),
        iref: Some(points(4)),
        signal: Some(points(4)),
        stddev: Some(points(4)),
        reference: Some(Reference {
            mu: points(4),
            e0: Some(x()),
            athena: Some(args("bcde", (points(2), points(2)))),
        }),
        data_type: DataType::Xanes,
        normalized: true,
        e0: Some(x()),
        edge_step: Some(x()),
        pre_edge: Some(points(4)),
        post_edge: Some(points(4)),
        norm: Some(points(4)),
        flat: Some(points(4)),
        dmude: Some(points(4)),
        bkg: Some(points(4)),
        bkg_gave_up: Some(1500),
        delta_bkg: Some(points(4)),
        k: Some(points(5)),
        chi: Some(points(5)),
        delta_chi: Some(points(5)),
        r: Some(points(6)),
        chir_mag: Some(points(6)),
        chir_re: Some(points(6)),
        chir_im: Some(points(6)),
        q: Some(points(3)),
        chiq_mag: Some(points(3)),
        chiq_re: Some(points(3)),
        chiq_im: Some(points(3)),
        source_header: vec![text("# scan 1"), text(""), text("# 철 K")],
        pre1: Some(x()),
        pre2: Some(x()),
        norm1: Some(x()),
        norm2: Some(x()),
        nnorm: Some(2),
        rbkg: Some(x()),
        reduced_with: Some(ReduceParams {
            pre: PreEdgeParams {
                e0: Some(x()),
                step: Some(x()),
                nnorm: Some(3),
                nvict: -1,
                npre: 4,
                pre1: Some(x()),
                pre2: Some(x()),
                norm1: Some(x()),
                norm2: Some(x()),
                make_flat: false,
            },
            autobk: AutobkParams {
                rbkg: x(),
                nknots: Some(12),
                ek0: Some(x()),
                edge_step: Some(x()),
                kmin: x(),
                kmax: Some(x()),
                kweight: 5,
                dk: x(),
                win: Window::Parzen,
                nfft: 1024,
                kstep: x(),
                nclamp: 6,
                clamp_lo: x(),
                clamp_hi: x(),
                k_std: Some(points(2)),
                chi_std: Some(points(2)),
            },
            ft: FtParams {
                kmin: x(),
                kmax: x(),
                kweight: 7,
                dk: x(),
                window: Window::Welch,
                rmax_out: x(),
                nfft: 4096,
                kstep: x(),
            },
            xftr: XftrParams {
                rmin: x(),
                rmax: x(),
                dr: x(),
                rweight: 8,
                window: Window::Sine,
                qmax_out: x(),
                nfft: 512,
            },
        }),
        athena: Some(args("abcd", (points(3), points(3)))),
        importance: Some(x()),
        absorber: Some((text("Cu"), text("K"))),
        merged: Some(MergeSpace::Norm),
        e0_before_shift: vec![
            E0BeforeShift {
                of: text("a"),
                spectrum: AlignWith::Mu,
                e0: x(),
                shift: x(),
                found: x(),
            },
            E0BeforeShift {
                of: text("b/1"),
                spectrum: AlignWith::Reference,
                e0: x(),
                shift: x(),
                found: x(),
            },
        ],
        edits: vec![text("a: smoothed"), text("moved")],
        file_number: Some(7),
    }
}

/// Groups in which every field that can be unset is so in one of them, and
/// what holds such fields is there in another.
fn bare() -> [XasGroup; 3] {
    let foil = |athena| {
        Some(Reference {
            mu: Vec::new(),
            e0: None,
            athena,
        })
    };
    let with_foil = XasGroup {
        reference: foil(None),
        ..XasGroup::default()
    };
    let mut settings = full().reduced_with.unwrap();
    settings.pre = PreEdgeParams {
        e0: None,
        step: None,
        nnorm: None,
        pre1: None,
        pre2: None,
        norm1: None,
        norm2: None,
        ..settings.pre
    };
    settings.autobk = AutobkParams {
        nknots: None,
        ek0: None,
        edge_step: None,
        kmax: None,
        k_std: None,
        chi_std: None,
        ..settings.autobk
    };
    let holding = XasGroup {
        columns_read: Some(ColumnsRead {
            spec: MuSpec::Raw {
                energy: EnergyColumn {
                    index: 0,
                    unit: None,
                },
                mu: 1,
            },
            unit: EnergyUnit::Ev,
            reference: None,
            monitors: MonitorPolicy::AsRecorded,
            skip: None,
            labels: BTreeMap::new(),
        }),
        reference: foil(Some(AthenaArgs::default())),
        reduced_with: Some(settings),
        athena: Some(AthenaArgs::default()),
        ..XasGroup::default()
    };
    [XasGroup::default(), with_foil, holding]
}

/// A group of χ(k) alone, as a loaded chi.dat is, that is a merge of others.
fn only_chi() -> XasGroup {
    let mut group = XasGroup::from_chi("χ", vec![0.0, 0.05, 0.1], vec![-0.0, 0.5, f64::NAN]);
    group.stddev = Some(vec![0.25, f64::INFINITY, 0.0]);
    group.merged = Some(MergeSpace::Chi);
    group
}

impl Rng {
    fn perl(&mut self, depth: usize) -> PerlValue {
        match self.below(4) {
            0 => PerlValue::Undef,
            1 if depth < 3 => PerlValue::List(self.list(|rng| rng.perl(depth + 1))),
            _ => PerlValue::Str(self.name()),
        }
    }

    fn athena(&mut self) -> AthenaArgs {
        AthenaArgs {
            key: self.name(),
            args: self.list(|rng| (rng.name(), rng.perl(0))),
            other: self.list(Rng::name),
            project: self.of(&[0, 1, u64::MAX]),
            standard: self.maybe(|rng| {
                let n = rng.below(4);
                (rng.numbers(n), rng.numbers(n))
            }),
            journal: self.list(Rng::name),
            statements: self.list(|rng| AthenaStatement {
                text: rng.name(),
                names: rng.list(Rng::name),
            }),
        }
    }

    fn columns(&mut self) -> ColumnsRead {
        let units = [EnergyUnit::Ev, EnergyUnit::Kev];
        let energy = EnergyColumn {
            index: self.index(),
            unit: self.maybe(|rng| rng.of(&units)),
        };
        let (a, b) = (self.index(), self.index());
        let policies = [MonitorPolicy::AsRecorded, MonitorPolicy::ClampNonPositive];
        ColumnsRead {
            spec: match self.below(4) {
                0 => MuSpec::Transmission {
                    energy,
                    i0: a,
                    it: b,
                },
                1 => MuSpec::Fluorescence {
                    energy,
                    i0: a,
                    channels: self.list(Rng::index),
                },
                2 => MuSpec::Reference {
                    energy,
                    it: a,
                    iref: b,
                },
                _ => MuSpec::Raw { energy, mu: a },
            },
            unit: self.of(&units),
            reference: self.maybe(|rng| ReferenceColumns {
                it: rng.index(),
                iref: rng.index(),
            }),
            monitors: self.of(&policies),
            skip: self.maybe(Rng::index),
            labels: self
                .list(|rng| (rng.index(), rng.name()))
                .into_iter()
                .collect(),
        }
    }

    fn settings(&mut self) -> ReduceParams {
        ReduceParams {
            pre: PreEdgeParams {
                e0: self.maybe(Rng::number),
                step: self.maybe(Rng::number),
                nnorm: self.maybe(Rng::index),
                nvict: self.whole(),
                npre: self.whole(),
                pre1: self.maybe(Rng::number),
                pre2: self.maybe(Rng::number),
                norm1: self.maybe(Rng::number),
                norm2: self.maybe(Rng::number),
                make_flat: self.below(2) == 0,
            },
            autobk: AutobkParams {
                rbkg: self.number(),
                nknots: self.maybe(Rng::index),
                ek0: self.maybe(Rng::number),
                edge_step: self.maybe(Rng::number),
                kmin: self.number(),
                kmax: self.maybe(Rng::number),
                kweight: self.whole(),
                dk: self.number(),
                win: self.window(),
                nfft: self.index(),
                kstep: self.number(),
                nclamp: self.index(),
                clamp_lo: self.number(),
                clamp_hi: self.number(),
                k_std: self.maybe(|rng| rng.numbers(3)),
                chi_std: self.maybe(|rng| rng.numbers(2)),
            },
            ft: FtParams {
                kmin: self.number(),
                kmax: self.number(),
                kweight: self.whole(),
                dk: self.number(),
                window: self.window(),
                rmax_out: self.number(),
                nfft: self.index(),
                kstep: self.number(),
            },
            xftr: XftrParams {
                rmin: self.number(),
                rmax: self.number(),
                dr: self.number(),
                rweight: self.whole(),
                window: self.window(),
                qmax_out: self.number(),
                nfft: self.index(),
            },
        }
    }

    fn spectrum(&mut self) -> XasGroup {
        let n = self.of(&[0, 1, 2, 5]);
        let mut on = |points: Option<usize>| {
            let points = points?;
            self.maybe(|rng| rng.numbers(points))
        };
        let on_energy: [Option<Vec<f64>>; 13] = std::array::from_fn(|_| on(Some(n)));
        let [
            i0,
            it,
            iflu,
            iref,
            signal,
            stddev,
            pre_edge,
            post_edge,
            norm,
            flat,
            dmude,
            bkg,
            delta_bkg,
        ] = on_energy;
        let k = on(Some(3));
        let points = k.as_ref().map(Vec::len);
        let (chi, delta_chi) = (on(points), on(points));
        let r = on(Some(4));
        let points = r.as_ref().map(Vec::len);
        let [chir_mag, chir_re, chir_im] = std::array::from_fn(|_| on(points));
        let q = on(Some(0));
        let points = q.as_ref().map(Vec::len);
        let [chiq_mag, chiq_re, chiq_im] = std::array::from_fn(|_| on(points));
        // With no energies a spread is that of χ(k).
        let stddev = if n == 0 && chi.is_some() {
            chi.clone()
        } else {
            stddev
        };
        let spaces = [MergeSpace::Mu, MergeSpace::Norm, MergeSpace::Chi];
        XasGroup {
            label: self.name(),
            filename: self.maybe(|rng| rng.name().into()),
            columns_read: self.maybe(Rng::columns),
            made_from: self.maybe(Rng::name),
            energy: self.numbers(n),
            energy_shift: self.number(),
            energy_shift_error: self.maybe(Rng::number),
            mu: self.numbers(n),
            i0,
            it,
            iflu,
            iref,
            signal,
            stddev,
            reference: self.maybe(|rng| Reference {
                mu: rng.numbers(n),
                e0: rng.maybe(Rng::number),
                athena: rng.maybe(Rng::athena),
            }),
            data_type: self.of(&[DataType::Mu, DataType::Xanes]),
            normalized: self.below(2) == 0,
            e0: self.maybe(Rng::number),
            edge_step: self.maybe(Rng::number),
            pre_edge,
            post_edge,
            norm,
            flat,
            dmude,
            bkg,
            bkg_gave_up: self.maybe(Rng::whole),
            delta_bkg,
            k,
            chi,
            delta_chi,
            r,
            chir_mag,
            chir_re,
            chir_im,
            q,
            chiq_mag,
            chiq_re,
            chiq_im,
            source_header: self.list(Rng::name),
            pre1: self.maybe(Rng::number),
            pre2: self.maybe(Rng::number),
            norm1: self.maybe(Rng::number),
            norm2: self.maybe(Rng::number),
            nnorm: self.maybe(Rng::index),
            rbkg: self.maybe(Rng::number),
            reduced_with: self.maybe(Rng::settings),
            athena: self.maybe(Rng::athena),
            importance: self.maybe(Rng::number),
            absorber: self.maybe(|rng| (rng.name(), rng.name())),
            merged: self.maybe(|rng| rng.of(&spaces)),
            e0_before_shift: self.list(|rng| E0BeforeShift {
                of: rng.name(),
                spectrum: rng.of(&[AlignWith::Mu, AlignWith::Reference]),
                e0: rng.number(),
                shift: rng.number(),
                found: rng.number(),
            }),
            edits: self.list(Rng::name),
            file_number: self.maybe(Rng::index),
        }
    }
}

fn tree_of(groups: &[XasGroup]) -> Group {
    let mut root = Group::default();
    put_groups(&mut root, groups).unwrap();
    root
}

/// The records of Athena projects in `groups`.
fn records(groups: &mut [XasGroup]) -> impl Iterator<Item = &mut AthenaArgs> {
    groups.iter_mut().flat_map(|group| {
        let foil = group
            .reference
            .as_mut()
            .and_then(|foil| foil.athena.as_mut());
        group.athena.iter_mut().chain(foil)
    })
}

/// `groups` with the readings their Athena records are of numbered in turn, as
/// in a file: opening a project gives them other numbers.
fn numbered(groups: &[XasGroup]) -> Vec<XasGroup> {
    let mut groups = groups.to_vec();
    let mut seen: Vec<u64> = Vec::new();
    for record in records(&mut groups) {
        let place = seen.iter().position(|&reading| reading == record.project);
        let place = place.unwrap_or_else(|| {
            seen.push(record.project);
            seen.len() - 1
        });
        record.project = place as u64 + 1;
    }
    groups
}

#[track_caller]
fn assert_same(found: &[XasGroup], wanted: &[XasGroup], what: impl std::fmt::Display) {
    // `Debug` has one word for every NaN.
    assert_eq!(
        contents(&tree_of(found)),
        contents(&tree_of(wanted)),
        "{what}"
    );
    let (found, wanted) = (numbered(found), numbered(wanted));
    assert_eq!(found.len(), wanted.len(), "{what}");
    for (found, wanted) in found.iter().zip(&wanted) {
        assert_eq!(format!("{found:?}"), format!("{wanted:?}"), "{what}");
    }
}

/// `groups` saved to a file at `path` and opened again.
#[track_caller]
fn through(path: &Path, groups: &[XasGroup]) -> Vec<XasGroup> {
    save(path, &tree_of(groups), "a test", "1.2.3", None).unwrap();
    let mut root = open(path).unwrap().0;
    let back = take_groups(&mut root).unwrap();
    assert_eq!(root, Group::default());
    back
}

#[test]
fn a_group_comes_back_as_it_was() {
    let folder = Folder::new("groups");
    let path = folder.join("a.h5");
    let mut all = vec![full(), only_chi(), full()];
    all.extend(bare());
    for groups in [vec![], vec![full()], all] {
        assert_same(&through(&path, &groups), &groups, groups.len());
    }
    for seed in 1..=500 {
        let mut rng = Rng(seed);
        let groups = rng.list(Rng::spectrum);
        let back = if seed <= 40 {
            through(&path, &groups)
        } else {
            take_groups(&mut tree_of(&groups)).unwrap()
        };
        assert_same(&back, &groups, format!("seed {seed}"));
    }
}

#[test]
fn groups_keep_their_order_past_ten_and_with_one_label() {
    let folder = Folder::new("order");
    let groups: Vec<XasGroup> = (0..25)
        .map(|i| XasGroup::from_mu("같은 이름", vec![1.0], vec![f64::from(i)]))
        .collect();
    let back = through(&folder.join("a.h5"), &groups);
    assert!((0..25).map(f64::from).eq(back.iter().map(|g| g.mu[0])));
}

#[cfg(unix)]
#[test]
fn a_file_name_that_is_not_unicode_comes_back() {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::OsStr::from_bytes(b"/data/\xb1\xb8\xb8\xae/a\0b.dat");
    let mut group = full();
    group.filename = Some(name.into());
    let folder = Folder::new("name");
    let back = through(&folder.join("a.h5"), std::slice::from_ref(&group));
    assert_same(&back, &[group], "");
}

/// The groups of `root` as the project they make.
fn again(mut root: Group) -> Result<Group, ProjectError> {
    take_groups(&mut root).map(|groups| tree_of(&groups))
}

#[test]
fn a_member_that_is_gone_is_missed_unless_it_is_said_to_be_unset() {
    let bare = bare().map(|group| tree_of(&[group]));
    a_member_gone_is_missed(&tree_of(&[full()]), &bare, &again);
}

#[test]
fn a_member_of_another_kind_is_refused_at_its_place() {
    a_member_of_another_kind_is_refused(&tree_of(&[full()]), &again);
}

#[test]
fn what_the_program_does_not_know_is_refused_at_its_place() {
    what_is_not_known_is_refused(&tree_of(&[full()]), &again);
}

#[test]
fn an_array_is_as_long_as_what_it_is_drawn_against() {
    let root = tree_of(&[full()]);
    let mut checked = 0;
    for place in places(&root) {
        for longer in [false, true] {
            let mut changed = root.clone();
            let Member::Data(Data {
                value: Value::Reals(values),
                ..
            }) = member_at(&mut changed, &place)
            else {
                continue;
            };
            if longer {
                values.push(0.0);
            } else {
                values.pop();
            }
            checked += 1;
            // AUTOBK says it of the settings it is given.
            if place.contains("/settings/") {
                assert!(take_groups(&mut changed).is_ok(), "{place}");
                continue;
            }
            let (at, problem) = refused(&again, changed);
            let (section, name) = split(&place);
            if !["energy", "k", "r", "q"].contains(&name) {
                assert_eq!(at, place);
            } else if name != "energy" {
                assert!(at.starts_with(section), "{place}: {at}");
            }
            assert!(problem.starts_with("has "), "{place}: {problem}");
        }
    }
    assert_eq!(checked, 2 * 33);

    let mut root = Group::default();
    let mut short = full();
    short.mu.pop();
    let error = put_groups(&mut root, &[full(), short]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "/g00002/raw/mu: has 3 points and raw/energy 4"
    );
    let mut without = full();
    without.k = None;
    let error = put_groups(&mut Group::default(), &[without]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "/g00001/chi_k/chi: is there without chi_k/k"
    );
    let mut spread = only_chi();
    spread.stddev = Some(vec![1.0]);
    let error = put_groups(&mut Group::default(), &[spread]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "/g00001/raw/stddev: has 1 points and chi_k/k 3"
    );
}

#[test]
fn a_word_or_a_number_that_stands_for_nothing_is_refused_at_its_place() {
    let root = tree_of(&[full()]);
    let words = a_value_that_stands_for_nothing_is_refused(&root, &again);
    let words: Vec<&str> = words
        .iter()
        .map(|place| &place["/g00001/".len()..])
        .collect();
    assert_eq!(
        words,
        [
            "athena/args",
            "foil/athena/args",
            "settings/autobk/kwindow",
            "settings/ft/kwindow",
            "settings/xftr/rwindow",
            "source/columns/monitors",
            "source/columns/read_as/energy/unit_in_file",
            "source/columns/read_as/kind",
            "source/columns/unit_in_file",
            "source/data_type",
            "source/e0_before_shift/00001/spectrum",
            "source/e0_before_shift/00002/spectrum",
            "source/merged",
        ]
    );
    let mut changed = root.clone();
    *member_at(&mut changed, "/g00001/source/data_type") = Value::Text("XANES".into()).into();
    let (_, problem) = refused(&again, changed);
    assert_eq!(problem, r#"is "XANES", not one of "mu", "xanes""#);

    // A column has one label.
    let mut changed = root.clone();
    let columns = "/g00001/source/columns/labels/column";
    *member_at(&mut changed, columns) = Value::Wholes(vec![1, 1]).into();
    assert_eq!(refused(&again, changed).0, columns);

    let mut group = full();
    group.nnorm = Some(usize::MAX);
    let error = put_groups(&mut Group::default(), &[group]).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "/g00001/found/nnorm: is {}, out of the range of what it stands for",
            usize::MAX
        )
    );
}

/// The readings of Athena projects in `root`, a group after the other.
fn readings_in(root: &Group) -> Vec<(String, i64)> {
    let whole = |place: String| match root.member(&place)? {
        Member::Data(Data {
            value: Value::Whole(number),
            ..
        }) => Some((place, *number)),
        other => panic!("{place}: {other:?}"),
    };
    let records = ["athena/reading", "foil/athena/reading"];
    let places = (1..=root.members.len())
        .flat_map(|group| records.map(|record| format!("/g{group:05}/{record}")));
    places.filter_map(whole).collect()
}

/// By the first group of each, so that what is opened and saved again is the
/// file it was.
#[test]
fn the_readings_of_athena_projects_are_counted_from_1() {
    let mut groups = vec![full(), only_chi(), full(), full()];
    let projects = [7, u64::MAX, u64::MAX, 0, 7, 7];
    for (record, project) in records(&mut groups).zip(projects) {
        record.project = project;
    }
    let root = tree_of(&groups);
    let numbers = [1, 2, 2, 3, 1, 1];
    let counted: Vec<i64> = readings_in(&root).into_iter().map(|(_, n)| n).collect();
    assert_eq!(counted, numbers);

    for (i, (place, number)) in readings_in(&root).into_iter().enumerate() {
        let next = 1 + numbers[..i].iter().max().unwrap_or(&0);
        for wrong in [0, next + 1] {
            let mut changed = root.clone();
            *member_at(&mut changed, &place) = Value::Whole(wrong).into();
            let problem = format!("is {wrong}, not one from 1 to {next}");
            assert_eq!(
                refused(&again, changed),
                (place.clone(), problem),
                "{number}"
            );
        }
    }
}

/// What a curve is of and is not said by its name.
#[test]
fn a_curve_says_its_unit_and_its_k_weight() {
    let mut no_settings = full();
    no_settings.reduced_with = None;
    let root = tree_of(&[full(), only_chi(), no_settings]);
    let said = |place: &str, name: &str| {
        let attributes = match root.member(place) {
            Some(Member::Group(group)) => &group.attributes,
            Some(Member::Data(data)) => &data.attributes,
            other => panic!("{place}: {other:?}"),
        };
        attributes.get(name).cloned()
    };
    for (place, unit) in [
        ("g00001/normalization/dmude", "1/eV"),
        ("g00001/athena/standard/k", "1/angstrom"),
    ] {
        assert_eq!(said(place, "units"), Some(Attribute::Text(unit.into())));
    }
    let used = full().reduced_with.unwrap().ft.kweight;
    assert_ne!(used, 0);
    for (section, kweight) in [
        ("g00001/chi_k", Some(0)),
        ("g00001/chi_r", Some(used)),
        ("g00001/chi_q", Some(used)),
        ("g00002/chi_k", Some(0)),
        ("g00003/chi_k", Some(0)),
        ("g00003/chi_r", None),
    ] {
        let kweight = kweight.map(|kweight| Attribute::Whole(kweight.into()));
        assert_eq!(said(section, "kweight"), kweight, "{section}");
    }
}

/// As the lists of a project number their members.
#[test]
fn the_columns_of_a_group_are_counted_from_1() {
    let mut foil = full();
    foil.columns_read.as_mut().unwrap().spec = MuSpec::Reference {
        energy: EnergyColumn {
            index: 0,
            unit: None,
        },
        it: 2,
        iref: 3,
    };
    let mut raw = foil.clone();
    raw.columns_read.as_mut().unwrap().spec = MuSpec::Raw {
        energy: EnergyColumn {
            index: 0,
            unit: None,
        },
        mu: 1,
    };
    let root = tree_of(&[full(), foil, raw]);
    for (place, counted) in [
        ("/g00001/source/columns/read_as/energy/index", vec![2]),
        ("/g00001/source/columns/read_as/i0", vec![3]),
        ("/g00001/source/columns/read_as/channels", vec![8, 4, 6]),
        ("/g00001/source/columns/reference/it", vec![5]),
        ("/g00001/source/columns/reference/iref", vec![7]),
        ("/g00001/source/columns/labels/column", vec![2, 8]),
        ("/g00002/source/columns/read_as/energy/index", vec![1]),
        ("/g00002/source/columns/read_as/it", vec![3]),
        ("/g00002/source/columns/read_as/iref", vec![4]),
        ("/g00003/source/columns/read_as/mu", vec![2]),
    ] {
        let with = |numbers: &[i64]| {
            let mut root = root.clone();
            let Member::Data(data) = member_at(&mut root, place) else {
                panic!("{place}");
            };
            let single = matches!(data.value, Value::Whole(_));
            data.value = match numbers {
                &[number] if single => Value::Whole(number),
                _ => Value::Wholes(numbers.to_vec()),
            };
            root
        };
        assert!(with(&counted) == root, "{place}");

        let last = counted.len() - 1;
        let mut from_zero = counted;
        from_zero[last] = 0;
        let (at, problem) = refused(&again, with(&from_zero));
        assert_eq!(at, place);
        assert!(problem.starts_with("is 0, "), "{place}: {problem}");
    }
}

#[test]
fn the_groups_of_a_project_are_numbered_without_a_gap() {
    let root = tree_of(&[full(), only_chi(), XasGroup::default()]);
    let moved = |from: &str, to: &str| {
        let mut root = root.clone();
        let group = root.members.remove(from).unwrap();
        root.members.insert(to.into(), group);
        refused(&again, root).0
    };
    assert_eq!(moved("g00002", "g00004"), "/g00002");
    assert_eq!(moved("g00001", "g1"), "/g00001");
    assert_eq!(moved("g00003", "g3"), "/g00003");
    let shows = |name: &str| {
        let mut root = root.clone();
        let name = Attribute::Text(name.into());
        root.attributes.insert("default".into(), name);
        root
    };
    assert_eq!(contents(&shows("g00001")), contents(&root));
    let saved = again(shows("g00002")).unwrap();
    assert_eq!(contents(&saved), contents(&root));
    let (place, problem) = refused(&again, shows("g00004"));
    assert_eq!(place, "/@default");
    assert_eq!(problem, "does not name a member that is there");

    // Another part of a project stays for whoever knows it.
    let mut more = root.clone();
    let other = Member::from(Value::Text("a note".into()));
    more.members.insert("gnotes".into(), other.clone());
    more.attributes.insert("shown".into(), Attribute::Whole(2));
    assert_eq!(take_groups(&mut more).unwrap().len(), 3);
    assert_eq!(more.members, BTreeMap::from([("gnotes".into(), other)]));
    assert_eq!(
        more.attributes,
        BTreeMap::from([("shown".into(), Attribute::Whole(2))])
    );

    let mut twice = root.clone();
    let error = put_groups(&mut twice, &[full()]).unwrap_err();
    assert_eq!(error.to_string(), "/g00001: is there twice");
}

/// The number of points of what is at `place`, over the links on the way.
fn length_at(root: &Group, place: &str) -> usize {
    match member_at(&mut root.clone(), place) {
        Member::Data(Data {
            value: Value::Reals(values),
            ..
        }) => values.len(),
        Member::Link(link) => length_at(root, &link.target(place).unwrap()),
        other => panic!("{place}: {other:?}"),
    }
}

/// What a NeXus program draws of `root` when it opens it.
fn drawn(root: &Group) -> Vec<String> {
    let mut found = Vec::new();
    for (entry, member) in &root.members {
        let Member::Group(member) = member else {
            continue;
        };
        for (section, member) in &member.members {
            let Member::Group(member) = member else {
                continue;
            };
            let text = |name: &str| match member.attributes.get(name) {
                Some(Attribute::Text(text)) => Some(text.clone()),
                None => None,
                other => panic!("{section}: {other:?}"),
            };
            let is_plot = text("NX_class").as_deref() == Some("NXdata");
            assert_eq!(is_plot, member.attributes.contains_key("signal"));
            assert_eq!(is_plot, member.attributes.contains_key("axes"));
            let Some(signal) = text("signal") else {
                continue;
            };
            let mut signals = vec![signal];
            if let Some(Attribute::Texts(more)) = member.attributes.get("auxiliary_signals") {
                signals.extend(more.iter().cloned());
            }
            let axis = text("axes").unwrap();
            for signal in &signals {
                let points = length_at(root, &format!("/{entry}/{section}/{signal}"));
                let against = length_at(root, &format!("/{entry}/{section}/{axis}"));
                assert!(points > 0);
                assert_eq!(points, against);
            }
            found.push(format!(
                "{entry}/{section}: {} over {axis}",
                signals.join(", ")
            ));
        }
        match member.attributes.get("default") {
            Some(Attribute::Text(section)) => found.push(format!("{entry} shows {section}")),
            None => assert!(!found.iter().any(|plot| plot.starts_with(entry))),
            other => panic!("{entry}: {other:?}"),
        }
    }
    found
}

#[test]
fn other_programs_find_the_curves_to_draw() {
    let mut normalized = XasGroup::from_mu("a", vec![1.0, 2.0], vec![0.0, 1.0]);
    normalized.norm = Some(vec![0.0, 1.0]);
    assert_eq!(
        drawn(&tree_of(&[full(), only_chi(), normalized])),
        [
            "g00001/background: bkg over energy",
            "g00001/chi_k: chi over k",
            "g00001/chi_q: magnitude, real, imaginary over q",
            "g00001/chi_r: magnitude, real, imaginary over r",
            "g00001/foil: mu over energy",
            "g00001/normalization: norm, flat over energy",
            "g00001/raw: mu over energy",
            "g00001 shows raw",
            "g00002/chi_k: chi over k",
            "g00002 shows chi_k",
            "g00003/normalization: norm over energy",
            "g00003/raw: mu over energy",
            "g00003 shows raw",
        ]
    );
    for seed in 1..=300 {
        drawn(&tree_of(&[Rng(seed).spectrum()]));
    }
}

#[test]
fn other_programs_find_the_errors_of_the_curve() {
    let mut without = [full(), only_chi(), XasGroup::default()];
    without[0].stddev = None;
    without[1].stddev = None;
    without[2].stddev = Some(Vec::new());
    let [mu, chi] = [full(), only_chi()];
    let mut groups = vec![mu.clone(), chi.clone()];
    groups.extend(without);
    let folder = Folder::new("errors");
    let path = folder.join("a.h5");
    save(&path, &tree_of(&groups), "a test", "1.2.3", None).unwrap();

    let file = rust_hdf5::H5File::open(&path).unwrap();
    let errors = |place: &str| file.dataset(place).ok()?.read_raw::<f64>().ok();
    assert_eq!(errors("g00001/raw/mu_errors"), mu.stddev);
    assert_eq!(errors("g00002/chi_k/errors"), chi.stddev);
    let found = [1, 2, 3, 4, 5].map(|n| {
        ["raw/mu_errors", "chi_k/errors"].map(|place| errors(&format!("g{n:05}/{place}")).is_some())
    });
    let none = [false, false];
    assert_eq!(found, [[true, false], [false, true], none, none, none]);
}

#[test]
fn an_athena_project_is_exported_as_it_was_after_a_project_file() {
    let folder = Folder::new("athena");
    let path = folder.join("a.h5");
    let base = ReduceParams::default();
    let read = AthenaProject::read(&data("athena_larch.prj")).unwrap();
    let mut groups: Vec<XasGroup> = read
        .to_groups(&base)
        .groups
        .into_iter()
        .map(|item| item.group)
        .collect();
    let settings = groups[0].settings(&base).into_owned();
    let ReduceParams {
        pre,
        autobk,
        ft,
        xftr,
    } = &settings;
    reduce_group(&mut groups[0], pre, autobk, ft, xftr, 1.0).unwrap();
    let export = |groups: &[XasGroup]| {
        let out = AthenaProject::from_groups(groups, &base, "test");
        (out.project.to_text(), out.notes)
    };
    let mut first = through(&path, &groups);
    assert_same(&first, &groups, "");
    assert_eq!(export(&first), export(&groups));

    // Two copies of one project are two readings, each with its own keys.
    let mut second = take_groups(&mut open(&path).unwrap().0).unwrap();
    let readings = |groups: &mut [XasGroup]| -> BTreeSet<u64> {
        records(groups).map(|record| record.project).collect()
    };
    let (first, second) = (readings(&mut first), readings(&mut second));
    assert_eq!((first.len(), second.len()), (1, 1));
    assert_ne!(first, second);
}

#[test]
fn a_wrong_byte_is_an_error_or_a_value() {
    let folder = Folder::new("byte");
    let path = folder.join("a.h5");
    let mut groups = vec![full(), only_chi()];
    groups.extend(bare());
    save(&path, &tree_of(&groups), "a test", "1.2.3", None).unwrap();
    let whole = std::fs::read(&path).unwrap();
    for at in (0..whole.len()).step_by(whole.len() / 120) {
        let mut bytes = whole.clone();
        bytes[at] ^= 1 << (at % 8);
        std::fs::write(&path, &bytes).unwrap();
        let Ok((mut root, _)) = open(&path) else {
            continue;
        };
        if let Ok(groups) = take_groups(&mut root) {
            tree_of(&groups);
        }
    }
}
