//! A project file kept in the repository, which the app has to open for good,
//! and the list of the names, units and words in it.
//!
//! A version that changes the layout gets a file and a list of its own, made by
//! `cargo test -p xafsview make_the_kept_project -- --ignored`, and those of
//! the older ones stay as they are.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::project_file::{Program, difference, member, with_room};
use super::*;
use crate::app::project::Project;
use crate::project::reopened;
use feffit::project::{Attribute, Attributes, Data, FORMAT_VERSION, Grid, Group, Member, Value};
use feffit::xasdata::process::merge::MergeSpace;
use feffit::xasdata::*;

fn kept(version: i64, ending: &str) -> PathBuf {
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data");
    PathBuf::from(data).join(format!("project_v{version}.{ending}"))
}

fn opened(version: i64) -> Group {
    feffit::project::open(kept(version, "h5")).unwrap().0
}

#[test]
fn a_kept_project_opens_and_is_saved_the_same() {
    with_room(|| {
        for version in 0..=FORMAT_VERSION {
            let root = opened(version);
            let mut program = Program::started(Folders::default());
            program.open(&root);
            if version == FORMAT_VERSION {
                let again = reopened(&program.file());
                assert_eq!(difference(&root, &again), None);
            }
        }
    });
}

#[test]
fn the_names_in_the_kept_project_are_those_listed() {
    let listed = std::fs::read_to_string(kept(FORMAT_VERSION, "txt")).unwrap();
    let now = layout(&opened(FORMAT_VERSION));
    let [listed, now] = [&listed, &now].map(|list| list.lines().collect::<BTreeSet<_>>());
    let gone: Vec<_> = listed.difference(&now).collect();
    let new: Vec<_> = now.difference(&listed).collect();
    assert!(
        gone.is_empty() && new.is_empty(),
        "gone: {gone:#?}\nnew: {new:#?}"
    );
}

/// The kinds that the kept file has no place for, in the names of this version.
#[test]
fn a_project_with_the_other_kinds_opens() {
    let mut root = opened(FORMAT_VERSION);
    let covariance = "project/feffit_fits/groups/00001/run/result/covariance";
    let settings = "project/peak_fit/remarks/settings/fitted";
    let target = member(&mut root, "project/lcf/target").clone();
    let target = vec![("target", target)];
    let real = |value| Member::from(Value::Real(value));
    let whole = |value| Member::from(Value::Whole(value));
    let points = vec![("n_idp", real(2.5)), ("nvarys", whole(3))];
    let nfev = vec![("nfev", whole(9))];
    let amp = Value::Texts(vec!["amp".to_owned()]);
    let variables = vec![("variables", amp.into())];
    let map = "project/insitu_map/result/source";
    let marked = vec![("marked", Value::Flag(true).into())];
    let collection = "NXcollection";
    for (place, class, kind, holds) in [
        (covariance, collection, "too_few_points", points),
        (covariance, collection, "no_misfit", vec![]),
        (covariance, collection, "search_gave_up", nfev),
        (covariance, collection, "no_effect", variables),
        (map, collection, "file", marked),
        (settings, "NXparameters", "target", target),
    ] {
        let mut group = Group::of_class(class);
        let kind_is = Value::Text(kind.to_owned()).into();
        group.members.insert("kind".to_owned(), kind_is);
        for (name, value) in holds {
            group.members.insert(name.to_owned(), value);
        }
        let mut root = root.clone();
        *member(&mut root, place) = group.into();
        if let Err(e) = Project::take(root) {
            panic!("{kind}: {e}");
        }
    }
    let Member::Group(parts) = root.members.get_mut("project").unwrap() else {
        panic!("no parts");
    };
    parts.members.remove("mback").unwrap();
    let without = Attribute::Texts(vec!["mback".to_owned()]);
    root.attributes.insert("without".to_owned(), without);
    Project::take(root).map(drop).unwrap();
}

/// What is at each place of `root`, a line each: its kind, its attributes and,
/// for a word, all that can stand there. Of a list whose members are numbered
/// it is what any of them has.
fn layout(root: &Group) -> String {
    let mut lines = Lines::new();
    let mut texts = BTreeMap::new();
    list(root, "", "", &mut lines, &mut texts);
    for (listed, place) in texts {
        let mut wrong = root.clone();
        let Member::Data(data) = member(&mut wrong, &place) else {
            unreachable!();
        };
        match &mut data.value {
            Value::Texts(texts) => texts[0] = "?".to_owned(),
            text => *text = Value::Text("?".to_owned()),
        }
        let refused = Project::take(wrong).err().map(|e| e.to_string());
        if let Some((_, words)) = refused.as_deref().and_then(|e| e.split_once("not one of ")) {
            lines
                .get_mut(&listed)
                .unwrap()
                .insert(format!("one of {words}"));
        }
    }
    let line = |(place, said): (String, BTreeSet<String>)| {
        let said: Vec<_> = said.into_iter().collect();
        format!("{place}: {}\n", said.join(" "))
    };
    lines.into_iter().map(line).collect()
}

type Lines = BTreeMap<String, BTreeSet<String>>;

/// `texts` gets one place of a text for each that is listed.
fn list(
    group: &Group,
    at: &str,
    listed: &str,
    lines: &mut Lines,
    texts: &mut BTreeMap<String, String>,
) {
    for (name, member) in &group.members {
        let place = format!("{at}{name}");
        let listed = format!("{listed}/{}", numbered(name));
        let none = Attributes::new();
        let (kind, attributes) = match member {
            Member::Link(_) => ("link", &none),
            Member::Group(group) => {
                list(group, &format!("{place}/"), &listed, lines, texts);
                ("group", &group.attributes)
            }
            Member::Data(Data { value, attributes }) => {
                let kind = match value {
                    Value::Flag(_) => "flag",
                    Value::Whole(_) => "whole",
                    Value::Real(_) => "real",
                    Value::Text(_) => "text",
                    Value::Wholes(_) => "wholes",
                    Value::Reals(_) => "reals",
                    Value::Grid(_) => "grid",
                    Value::Texts(_) => "texts",
                    Value::Bytes(_) => "bytes",
                };
                let empty = matches!(value, Value::Texts(texts) if texts.is_empty());
                if kind.starts_with("text") && !empty {
                    texts.entry(listed.clone()).or_insert(place);
                }
                (kind, attributes)
            }
        };
        let mut said = BTreeSet::from([kind.to_owned()]);
        for (name, value) in attributes {
            said.insert(match value {
                Attribute::Texts(names) if name == "unset" => {
                    for name in names {
                        let line = lines.entry(format!("{listed}/{name}")).or_default();
                        line.insert("unset".to_owned());
                    }
                    continue;
                }
                Attribute::Whole(value) => format!("@{name}={value}"),
                Attribute::Text(text) => format!("@{name}={text:?}"),
                Attribute::Texts(texts) => format!("@{name}={texts:?}"),
            });
        }
        lines.entry(listed).or_default().extend(said);
    }
}

/// `name`, or what stands for all that are numbered like it.
fn numbered(name: &str) -> String {
    let start = name.trim_end_matches(|c: char| c.is_ascii_digit());
    match start {
        "" | "g" if start != name => format!("{start}#"),
        _ => name.to_owned(),
    }
}

/// Makes the file and the list of [`FORMAT_VERSION`].
#[test]
#[ignore = "writes to the repository"]
fn make_the_kept_project() {
    with_room(|| {
        let file = kept(FORMAT_VERSION, "h5");
        assert!(!file.exists(), "{file:?} is what this version has to open");
        let mut program = Program::started(Folders::default());
        program.open(&session());
        let version = env!("CARGO_PKG_VERSION");
        feffit::project::save(&file, &program.file(), "XAFSView", version, None).unwrap();
        let list = layout(&opened(FORMAT_VERSION));
        let name = format!("project_v{FORMAT_VERSION}.txt");
        put_files(file.parent().unwrap(), &[(&name, &list)]);
    });
}

/// A session with something in all that a file can have at once, made by use of
/// the app where a few calls do it.
fn session() -> Group {
    let mut program = Program::full("projectv1");
    let dir = program.bench.dir.clone();
    let merge = json!({"space": "mu", "weight": "importance", "groups": [0, 1]});
    program.bench.call("merge", &merge).unwrap();
    // It cannot be fitted.
    program
        .bench
        .h
        .state_mut()
        .session
        .change(3, |group| group.clear_derived());
    for (tool, args) in [
        ("set_params", json!({"feffit": {"kmin": 2.5}})),
        ("select_groups", json!({"indices": [2]})),
        ("run_fit", json!({"mode": "fit"})),
        ("set_params", json!({"feffit": {"kmin": 3.5}})),
        ("set_path", json!({"index": 0, "s02": "amp"})),
        ("select_groups", json!({"indices": [0, 1, 3]})),
    ] {
        program
            .bench
            .call(tool, &args)
            .unwrap_or_else(|e| panic!("{tool} {args}: {e}"));
        program.bench.h.step();
    }
    let all = json!({"action": "run_all"});
    let failed = program.bench.call("feffit_batch", &all).unwrap_err();
    assert!(failed.contains("fit 2/3 group(s); 1 failed"), "{failed}");
    for (tool, args) in [
        ("select_groups", json!({"indices": [1, 0, 2]})),
        (
            "lcf",
            json!({"target": "cu_001", "standards": ["cu_000", "cu_002"], "emin": 8950, "emax": 9050}),
        ),
        (
            "pca",
            json!({"action": "train", "training": ["cu_000", "cu_001", "cu_002"], "emin": 8950, "emax": 9100}),
        ),
        (
            "pca",
            json!({"action": "fit", "ncomps": 1, "unknown": "cu_001"}),
        ),
        (
            "insitu_map",
            json!({"channel": "xanes", "e_start": 9005, "e_stop": 9035, "e_steps": 40, "reference": 1}),
        ),
        ("insitu_map", json!({"scan": 2, "x": 9005})),
        ("feffit_graph", json!({"space": "k"})),
        ("plot_data", json!({"action": "send_fit"})),
        (
            "open_data",
            json!({"clear": true, "stage": [dir.join("cu.000")]}),
        ),
        (
            "watcher",
            json!({"action": "start", "dir": dir, "pattern": "none", "kind": "wildcard"}),
        ),
        ("watcher", json!({"action": "stop"})),
        ("open_data", json!({"clear": true})),
        (
            "watcher",
            json!({"action": "status", "stop_after": 20, "standard": "cu_000", "emin": -20, "emax": 50}),
        ),
    ] {
        program
            .bench
            .call(tool, &args)
            .unwrap_or_else(|e| panic!("{tool} {args}: {e}"));
        program.bench.h.step();
    }
    let h = &mut program.bench.h;
    *h.state_mut().mcp_window_slot("insitu_map").unwrap().0 = true;
    settle(h);
    h.get_by_label("Fit peaks").click_accesskit();
    settle(h);
    program.bench.set_windows(false);
    let app = program.bench.h.state_mut();
    let energy = |index| EnergyColumn {
        index,
        unit: Some(EnergyUnit::Kev),
    };
    let specs = [
        MuSpec::Transmission {
            energy: energy(0),
            i0: 1,
            it: 2,
        },
        MuSpec::Fluorescence {
            energy: energy(0),
            i0: 1,
            channels: vec![2, 3],
        },
        MuSpec::Reference {
            energy: energy(0),
            it: 2,
            iref: 3,
        },
    ];
    for (i, spec) in specs.into_iter().enumerate() {
        app.session.change(i, |group| {
            let read = group.columns_read.as_mut().unwrap();
            (read.spec, read.unit, read.skip) = (spec, EnergyUnit::Ev, Some(3));
            read.reference = Some(ReferenceColumns { it: 2, iref: 3 });
        });
    }
    app.session.change(0, |group| {
        let mu = Some(group.mu.clone());
        group.i0 = mu.clone();
        group.it = mu.clone();
        group.iflu = mu.clone();
        group.iref = mu.clone();
        group.signal = mu.clone();
        group.stddev = mu;
        group.reference = Some(Reference {
            mu: group.mu.clone(),
            e0: Some(8979.0),
            athena: Some(args()),
        });
        group.athena = Some(args());
        group.made_from = Some("a, b".to_owned());
        group.merged = Some(MergeSpace::Mu);
        group.energy_shift_error = Some(0.125);
        group.file_number = Some(7);
        group.importance = Some(1.5);
        group.absorber = Some(("Cu".to_owned(), "K".to_owned()));
        group.bkg_gave_up = Some(1500);
        let settings = group.reduced_with.as_mut().unwrap();
        let pre = &mut settings.pre;
        (pre.e0, pre.step, pre.nnorm) = (Some(8979.0), Some(1.0), Some(2));
        (pre.pre1, pre.pre2) = (Some(-150.0), Some(-30.0));
        (pre.norm1, pre.norm2) = (Some(100.0), Some(300.0));
        let autobk = &mut settings.autobk;
        (autobk.nknots, autobk.ek0, autobk.edge_step) = (Some(9), Some(8979.0), Some(1.0));
    });
    let mut root = program.file();
    few_points(&mut root);
    rest(&mut root);
    elsewhere(&mut root, dir.to_str().unwrap());
    std::fs::remove_dir_all(&dir).unwrap();
    root
}

/// Lists of a few points each, as they are quick to read and to look at.
fn few_points(group: &mut Group) {
    for (name, member) in &mut group.members {
        match member {
            Member::Group(group) => few_points(group),
            Member::Data(data) => match &mut data.value {
                Value::Reals(values) => values.truncate(8),
                Value::Grid(table) => {
                    let (columns, short) = (table.columns(), table.columns().min(8));
                    let rows = table.values().chunks(columns.max(1));
                    let values = rows.flat_map(|row| &row[..short]).copied().collect();
                    *table = Grid::new(table.rows(), short, values).unwrap();
                }
                Value::Whole(n) if name == "ndata" => *n = 8,
                _ => {}
            },
            Member::Link(_) => {}
        }
    }
}

fn args() -> AthenaArgs {
    let text = |text: &str| text.to_owned();
    AthenaArgs {
        key: text("abcd"),
        args: vec![
            (text("bkg_e0"), PerlValue::Str(text("8979"))),
            (text("bkg_stan"), PerlValue::Undef),
            (
                text("titles"),
                PerlValue::List(vec![PerlValue::Str(text("foil"))]),
            ),
        ],
        other: vec![text("@xdi = ()")],
        project: 0,
        standard: Some((vec![0.0, 0.05], vec![0.0, 0.125])),
        journal: vec![text("a line")],
        statements: vec![AthenaStatement {
            text: text("@LCF = ()"),
            names: vec![text("abcd")],
        }],
    }
}

/// Puts `value` where the file says that there is none.
fn set(root: &mut Group, place: &str, name: &str, value: Member) {
    let Member::Group(group) = member(root, place) else {
        panic!("{place} is no group");
    };
    let Some(Attribute::Texts(unset)) = group.attributes.get_mut("unset") else {
        panic!("{place} has all");
    };
    let count = unset.len();
    unset.retain(|unset| unset != name);
    assert_eq!(unset.len() + 1, count, "{place}/{name}");
    if unset.is_empty() {
        group.attributes.remove("unset");
    }
    group.members.insert(name.to_owned(), value);
}

/// Puts in what the calls of [`session`] leave out: the shapes that a fit of
/// theirs would not end with, a search that gave up, energies that a curve
/// passes over, and a curve that was read from a file.
fn rest(root: &mut Group) {
    let text = |text: &str| Member::from(Value::Text(text.to_owned()));
    for place in ["pca/reconstruction/fit", "peak_fit/fit/fit"] {
        let place = format!("project/{place}");
        set(root, &place, "gave_up_after", Value::Whole(1500).into());
    }

    let shapes = members(root, "project/peak_fit/lineshapes");
    for (number, shape, own, like) in [
        ("00002", "voigt", "gamma", "sigma"),
        ("00003", "pvoigt", "fraction", "height"),
        ("00004", "pearson7", "exponent", "height"),
    ] {
        let mut row = shapes["00001"].clone();
        let Member::Group(group) = &mut row else {
            panic!("no shape");
        };
        let shown = members(group, "lineshape");
        shown.insert(own.to_owned(), shown[like].clone());
        shown.insert("shape".to_owned(), text(shape));
        shapes.insert(number.to_owned(), row);
    }

    let curve = "project/plot_data/plotted/groups/00001";
    let mut of_a_file = member(root, curve).clone();
    set(root, curve, "gaps", text("2 of 8 energies"));
    let Member::Group(group) = &mut of_a_file else {
        panic!("no curve");
    };
    group.attributes.remove("unset");
    for name in ["group", "id"] {
        group.members.remove(name).unwrap();
    }
    for (name, said) in [
        ("path", "/data/cu.chir"),
        ("label", "cu.chir"),
        ("x_label", "R"),
        ("y_label", "chi(R)"),
        ("left_out", "1 line"),
    ] {
        group.members.insert(name.to_owned(), text(said));
    }
    let Some(Member::Group(curve)) = group.members.get_mut("curve") else {
        panic!("no curve");
    };
    let clamped = curve.members["y"].clone();
    curve.members.insert("clamped".to_owned(), clamped);
    let clamped = Attribute::Texts(vec!["clamped".to_owned()]);
    curve
        .attributes
        .insert("auxiliary_signals".to_owned(), clamped);
    members(root, "project/plot_data/plotted/files").insert("00001".to_owned(), of_a_file);
    for (place, shown) in [("plotted/files", "00001"), ("plotted", "files")] {
        let Member::Group(group) = member(root, &format!("project/plot_data/{place}")) else {
            panic!("no curves");
        };
        let shown = Attribute::Text(shown.to_owned());
        group.attributes.insert("default".to_owned(), shown);
    }
}

fn members<'a>(root: &'a mut Group, place: &str) -> &'a mut BTreeMap<String, Member> {
    match member(root, place) {
        Member::Group(group) => &mut group.members,
        _ => panic!("{place} is no group"),
    }
}

/// The paths of the file without the folder this test ran in.
fn elsewhere(group: &mut Group, dir: &str) {
    for member in group.members.values_mut() {
        match member {
            Member::Group(group) => elsewhere(group, dir),
            Member::Data(data) => match &mut data.value {
                Value::Text(text) => *text = text.replace(dir, "/data"),
                Value::Texts(texts) => {
                    for text in texts {
                        *text = text.replace(dir, "/data");
                    }
                }
                _ => {}
            },
            Member::Link(_) => {}
        }
    }
}
