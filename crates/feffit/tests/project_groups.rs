//! Spectra in a project file: all that a group holds comes back to the last
//! bit, and a file with anything missing, added or changed is refused with
//! the place.

#[path = "common/tree.rs"]
mod tree;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use feffit::project::{
    Attribute, Data, FORMAT_VERSION, Grid, Group, Member, ProjectError, Value, open, put_groups,
    save, take_groups,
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
    fn of<T: Clone>(&mut self, words: &[T]) -> T {
        words[self.below(words.len())].clone()
    }

    fn number(&mut self) -> f64 {
        let odd = [0.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
        match self.below(4) {
            0 => f64::from_bits(self.next()),
            1 => self.of(&odd),
            // Below the least normal number.
            2 => f64::from_bits(self.next() >> 12),
            _ => self.below(80_000) as f64 / 8.0,
        }
    }

    fn maybe<T>(&mut self, make: impl FnOnce(&mut Rng) -> T) -> Option<T> {
        (self.below(3) > 0).then(|| make(self))
    }

    fn list<T>(&mut self, make: impl Fn(&mut Rng) -> T) -> Vec<T> {
        (0..self.below(4)).map(|_| make(self)).collect()
    }

    fn name(&mut self) -> String {
        match self.below(4) {
            0 => self
                .of(&["", "/", "..", "g00001", "a/b", "구리"])
                .to_owned(),
            _ => self.text(),
        }
    }

    fn index(&mut self) -> usize {
        self.of(&[0, 1, 7, i64::MAX as usize])
    }

    fn whole(&mut self) -> i32 {
        self.of(&[0, -1, 3, i32::MIN, i32::MAX])
    }

    fn window(&mut self) -> Window {
        use Window::*;
        self.of(&[Hanning, Fha, Parzen, Welch, Kaiser, Bes, Sine, Gaussian])
    }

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

/// `groups` with the readings their Athena records are of numbered in turn:
/// opening a project gives them other numbers.
fn numbered(groups: &[XasGroup]) -> Vec<XasGroup> {
    let mut groups = groups.to_vec();
    let mut seen: Vec<u64> = Vec::new();
    for record in records(&mut groups) {
        let place = seen.iter().position(|&reading| reading == record.project);
        let place = place.unwrap_or_else(|| {
            seen.push(record.project);
            seen.len() - 1
        });
        record.project = place as u64;
    }
    groups
}

#[track_caller]
fn assert_same(found: &[XasGroup], wanted: &[XasGroup], what: impl std::fmt::Display) {
    let (found, wanted) = (numbered(found), numbered(wanted));
    assert_eq!(found.len(), wanted.len(), "{what}");
    for (found, wanted) in found.iter().zip(&wanted) {
        assert_eq!(format!("{found:?}"), format!("{wanted:?}"), "{what}");
    }
    // `Debug` has one word for every NaN.
    assert_eq!(
        contents(&tree_of(&found)),
        contents(&tree_of(&wanted)),
        "{what}"
    );
}

/// `groups` saved to a file at `path` and opened again.
#[track_caller]
fn through(path: &Path, groups: &[XasGroup]) -> Vec<XasGroup> {
    save(path, &tree_of(groups), "a test", "1.2.3").unwrap();
    let mut root = open(path).unwrap();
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

/// The place of every member below the entries of `root`.
fn places(root: &Group) -> Vec<String> {
    fn below(group: &Group, place: &str, found: &mut Vec<String>) {
        for (name, member) in &group.members {
            let place = format!("{place}/{name}");
            if let Member::Group(group) = member {
                below(group, &place, found);
            }
            found.push(place);
        }
    }
    let mut found = Vec::new();
    below(root, "", &mut found);
    found.retain(|place| place.rfind('/') > Some(0));
    found
}

fn split(place: &str) -> (&str, &str) {
    place.rsplit_once('/').unwrap()
}

fn group_at<'a>(root: &'a mut Group, place: &str) -> &'a mut Group {
    place
        .split('/')
        .skip(1)
        .fold(root, |group, name| match group.members.get_mut(name) {
            Some(Member::Group(group)) => group,
            other => panic!("{place}: {other:?}"),
        })
}

fn member_at<'a>(root: &'a mut Group, place: &str) -> &'a mut Member {
    let (group, name) = split(place);
    group_at(root, group).members.get_mut(name).unwrap()
}

fn attributes_at<'a>(root: &'a mut Group, place: &str) -> &'a mut BTreeMap<String, Attribute> {
    match member_at(root, place) {
        Member::Group(group) => &mut group.attributes,
        Member::Data(data) => &mut data.attributes,
        Member::Link(to) => panic!("{place} leads to {to}"),
    }
}

/// What is said of `root`, which has to be refused, and of which place.
#[track_caller]
fn refused(mut root: Group) -> (String, String) {
    match take_groups(&mut root) {
        Err(ProjectError::At { place, problem }) => (place, problem),
        other => panic!("{other:?}"),
    }
}

/// The places that can be unset, less the entry's own name.
fn optional() -> BTreeSet<String> {
    fn below(group: &Group, place: &str, found: &mut BTreeSet<String>) {
        if let Some(Attribute::Texts(names)) = group.attributes.get("unset") {
            found.extend(names.iter().map(|name| format!("{place}/{name}")));
        }
        for (name, member) in &group.members {
            if let Member::Group(group) = member {
                below(group, &format!("{place}/{name}"), found);
            }
        }
    }
    let mut found = BTreeSet::new();
    for group in bare() {
        below(&tree_of(&[group]), "", &mut found);
    }
    found
}

/// The last of a numbered list: without it, the list is a shorter one.
fn is_last_of_list(root: &mut Group, place: &str) -> bool {
    let (group, name) = split(place);
    let last = group_at(root, group).members.keys().next_back().unwrap();
    name.parse::<u32>().is_ok() && name == last
}

#[test]
fn a_member_that_is_gone_is_missed_unless_it_is_said_to_be_unset() {
    let root = tree_of(&[full()]);
    let optional = optional();
    let mut unset = 0;
    for place in places(&root) {
        let mut cut = root.clone();
        if is_last_of_list(&mut cut, &place) {
            continue;
        }
        let (group, name) = split(&place);
        group_at(&mut cut, group).members.remove(name);
        assert_eq!(refused(cut.clone()).0, place);

        let names = Attribute::Texts(vec![name.to_owned()]);
        group_at(&mut cut, group)
            .attributes
            .insert("unset".into(), names.clone());
        if !optional.contains(&place) {
            let (at, _) = refused(cut);
            assert!([&place, &format!("{group}@unset")].contains(&&at), "{at}");
        } else if ["chi_k/k", "chi_r/r", "chi_q/q"]
            .iter()
            .any(|axis| place.ends_with(axis))
        {
            let (at, problem) = refused(cut);
            assert!(at.starts_with(group), "{place}: {at}");
            assert!(
                problem.starts_with("is there without "),
                "{place}: {problem}"
            );
        } else {
            unset += 1;
            // What draws a section goes with the curve that is gone.
            if let Ok(back) = take_groups(&mut cut.clone()) {
                assert_eq!(
                    contents(&tree_of(&numbered(&back))),
                    contents(&cut),
                    "{place}"
                );
            } else {
                let (at, _) = refused(cut);
                assert!(at.starts_with(&format!("{group}@")), "{place}: {at}");
            }
        }

        let mut both = root.clone();
        group_at(&mut both, group)
            .attributes
            .insert("unset".into(), names);
        let (at, problem) = refused(both);
        if optional.contains(&place) {
            assert_eq!((at, &*problem), (place, "is there, and said to be unset"));
        } else {
            assert_eq!(
                (at, &*problem),
                (format!("{group}@unset"), "is not known to this program")
            );
        }
    }
    assert_eq!(unset, optional.len() - 3);
}

/// A value of every kind.
fn kinds() -> Vec<Member> {
    let values = [
        Value::Flag(true),
        Value::Whole(1),
        Value::Real(1.5),
        Value::Text("a".into()),
        Value::Wholes(vec![1]),
        Value::Reals(vec![1.5]),
        Value::Grid(Grid::new(1, 1, vec![1.5]).unwrap()),
        Value::Texts(vec!["a".into()]),
        Value::Bytes(b"a".into()),
    ];
    let mut kinds: Vec<Member> = values.map(Member::from).into();
    kinds.push(Member::Group(Group::default()));
    kinds.push(Member::Link("/x".into()));
    kinds
}

fn kind_of(member: &Member) -> String {
    match member {
        Member::Data(Data { value, .. }) => {
            let text = format!("{value:?}");
            text.split('(').next().unwrap().to_owned()
        }
        Member::Group(_) => "Group".to_owned(),
        Member::Link(_) => "Link".to_owned(),
    }
}

#[test]
fn a_member_of_another_kind_is_refused_at_its_place() {
    let root = tree_of(&[full()]);
    for place in places(&root) {
        for other in kinds() {
            let mut changed = root.clone();
            let member = member_at(&mut changed, &place);
            if kind_of(member) == kind_of(&other) {
                continue;
            }
            let kind = kind_of(&other);
            *member = other;
            assert_eq!(refused(changed).0, place, "{kind}");
        }
    }
}

#[test]
fn what_the_program_does_not_know_is_refused_at_its_place() {
    let root = tree_of(&[full()]);
    let mut all = places(&root);
    all.push("/g00001".into());
    for place in all {
        let mut more = root.clone();
        match member_at(&mut more, &place) {
            Member::Link(to) => {
                *to += "x";
                assert_eq!(refused(more).0, place);
                continue;
            }
            Member::Group(group) => {
                let listed = group.members.keys().all(|name| name.parse::<u32>().is_ok());
                let next = format!("{:05}", group.members.len() + 1);
                group
                    .members
                    .insert("unknown".into(), Value::Flag(true).into());
                let (at, problem) = refused(more.clone());
                if listed {
                    assert_eq!((at, &*problem), (format!("{place}/{next}"), "is not there"));
                } else {
                    let unknown = format!("{place}/unknown");
                    assert_eq!((at, &*problem), (unknown, "is not known to this program"));
                }
                group_at(&mut more, &place).members.remove("unknown");
            }
            Member::Data(_) => {}
        }
        let whole = attributes_at(&mut more, &place).clone();
        let mut check = |attributes, name: &str| {
            *attributes_at(&mut more, &place) = attributes;
            assert_eq!(refused(more.clone()).0, format!("{place}@{name}"));
        };
        let mut added = whole.clone();
        added.insert("note".into(), Attribute::Whole(1));
        check(added, "note");
        for name in whole.keys() {
            let mut changed = whole.clone();
            changed.insert(name.clone(), Attribute::Text("x".into()));
            check(changed, name);
            let mut cut = whole.clone();
            cut.remove(name);
            check(cut, name);
        }
    }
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
            let (at, problem) = refused(changed);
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
    let mut words = Vec::new();
    for place in places(&root) {
        let mut changed = root.clone();
        let Member::Data(data) = member_at(&mut changed, &place) else {
            continue;
        };
        match &mut data.value {
            Value::Text(text) => {
                *text = "no such word".into();
                if take_groups(&mut changed.clone()).is_err() {
                    assert_eq!(refused(changed).0, place);
                    words.push(place["/g00001/".len()..].to_owned());
                }
            }
            Value::Whole(whole) => {
                // An index is not below 0, and an `i32` not beyond its own.
                *whole = -1;
                let index = take_groups(&mut changed.clone()).is_err();
                let Member::Data(data) = member_at(&mut changed, &place) else {
                    unreachable!()
                };
                data.value = Value::Whole(if index { -1 } else { i64::MAX });
                let (at, problem) = refused(changed);
                assert_eq!(at, place);
                assert!(
                    problem.ends_with("out of the range of what it stands for"),
                    "{problem}"
                );
            }
            _ => {}
        }
    }
    assert_eq!(
        words,
        [
            "athena/args",
            "athena/reading",
            "foil/athena/args",
            "foil/athena/reading",
            "settings/autobk/window",
            "settings/ft/window",
            "settings/xftr/window",
            "source/columns/monitors",
            "source/columns/mu/energy/unit",
            "source/columns/mu/kind",
            "source/columns/unit",
            "source/data_type",
            "source/e0_before_shift/00001/spectrum",
            "source/e0_before_shift/00002/spectrum",
            "source/merged",
        ]
    );
    let mut changed = root.clone();
    *member_at(&mut changed, "/g00001/source/data_type") = Value::Text("XANES".into()).into();
    let (_, problem) = refused(changed);
    assert_eq!(problem, r#"is "XANES", not one of "mu", "xanes""#);

    // A column has one label.
    let mut changed = root.clone();
    let columns = "/g00001/source/columns/labels/columns";
    *member_at(&mut changed, columns) = Value::Wholes(vec![1, 1]).into();
    assert_eq!(refused(changed).0, columns);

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

#[test]
fn the_groups_of_a_project_are_numbered_without_a_gap() {
    let root = tree_of(&[full(), only_chi(), XasGroup::default()]);
    let moved = |from: &str, to: &str| {
        let mut root = root.clone();
        let group = root.members.remove(from).unwrap();
        root.members.insert(to.into(), group);
        refused(root).0
    };
    assert_eq!(moved("g00002", "g00004"), "/g00002");
    assert_eq!(moved("g00001", "g1"), "/g00001");
    assert_eq!(moved("g00003", "g3"), "/g00003");
    for default in [None, Some("g00002"), Some("g00004")] {
        let mut root = root.clone();
        root.attributes.remove("default");
        if let Some(name) = default {
            root.attributes
                .insert("default".into(), Attribute::Text(name.into()));
        }
        let (place, problem) = refused(root);
        assert_eq!((&*place, &*problem), ("/@default", "is not g00001"));
    }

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
        Member::Link(to) => length_at(root, to),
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

fn data(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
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
    let mut second = take_groups(&mut open(&path).unwrap()).unwrap();
    let readings = |groups: &mut [XasGroup]| -> BTreeSet<u64> {
        records(groups).map(|record| record.project).collect()
    };
    let (first, second) = (readings(&mut first), readings(&mut second));
    assert_eq!((first.len(), second.len()), (1, 1));
    assert_ne!(first, second);
}

/// What the kept file holds.
fn kept() -> Vec<XasGroup> {
    let mut groups = vec![full(), only_chi()];
    groups.extend(bare());
    groups
}

const KEPT: &str = "project_v0.h5";

/// The layout as it is: a change of it shows here. Until version 1 the file
/// is then written anew, by the test below; from there on it stays, with a
/// step from its version to the next, and one of the new version is added.
#[test]
fn the_kept_project_opens() {
    let mut root = open(data(KEPT)).unwrap();
    assert_eq!(contents(&root), contents(&tree_of(&kept())));
    assert_same(&take_groups(&mut root).unwrap(), &kept(), "");
}

#[test]
#[ignore = "writes the file the test above reads"]
fn write_the_kept_project() {
    let name = format!("project_v{FORMAT_VERSION}.h5");
    save(data(&name), &tree_of(&kept()), "feffit", "0").unwrap();
}

#[test]
fn a_wrong_byte_is_an_error_or_a_value() {
    let folder = Folder::new("byte");
    let path = folder.join("a.h5");
    let whole = std::fs::read(data(KEPT)).unwrap();
    for at in (0..whole.len()).step_by(whole.len() / 120) {
        let mut bytes = whole.clone();
        bytes[at] ^= 1 << (at % 8);
        std::fs::write(&path, &bytes).unwrap();
        let Ok(mut root) = open(&path) else {
            continue;
        };
        if let Ok(groups) = take_groups(&mut root) {
            tree_of(&groups);
        }
    }
}
