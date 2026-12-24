//! The plots of a program's own records: curves of unequal length are refused
//! at their place, and other programs are told what to draw against what.

#[path = "common/tree.rs"]
mod tree;

use feffit::project::{Attribute, Group, Link, Member, ProjectError, Value, open, put, save, take};
use tree::{Folder, Rng, contents};

/// A sum of standards as a program keeps it, `misfit` against the axis of
/// `sum` and `weights` a table.
#[derive(Debug, Clone, PartialEq)]
struct Mixture {
    energy: Vec<f64>,
    data: Vec<f64>,
    fitted: Option<Vec<f64>>,
    misfit: Vec<f64>,
    standards: Vec<String>,
    places: Vec<usize>,
    weights: Vec<f64>,
}

feffit::record! {
    struct Mixture: "NXprocess" {}
    "sum": "NXdata" { energy in "eV", data, fitted }
    "misfit": "NXdata" { misfit as "difference" }
    "weights": "NXcollection" { standards as "standard", places: place as "place", weights as "weight" }
    with plots
}

fn plots(_: &Mixture, group: &mut Group) -> Result<(), ProjectError> {
    for place in ["sum/data", "sum/fitted", "misfit/difference"] {
        group.check_length(place, "sum/energy")?;
    }
    for column in ["weights/place", "weights/weight"] {
        group.check_length(column, "weights/standard")?;
    }
    group.plot("sum", "sum/energy", &["data", "fitted"]);
    group.plot("misfit", "sum/energy", &["difference"]);
    Ok(())
}

fn mixture() -> Mixture {
    Mixture {
        energy: vec![7112.0, 7113.0, 7114.5],
        data: vec![0.0, 0.5, 1.0],
        fitted: Some(vec![0.1, 0.4, 1.0]),
        misfit: vec![-0.1, 0.1, 0.0],
        standards: vec!["FeO".into(), "Fe₂O₃".into()],
        places: vec![2, 0],
        weights: vec![0.25, 0.75],
    }
}

fn by_chance(rng: &mut Rng) -> Mixture {
    let (points, standards) = (1 + rng.below(5), rng.below(4));
    Mixture {
        energy: rng.numbers(points),
        data: rng.numbers(points),
        fitted: Some(rng.numbers(points)),
        misfit: rng.numbers(points),
        standards: (0..standards).map(|_| rng.text()).collect(),
        places: (0..standards).map(|_| rng.below(9)).collect(),
        weights: rng.numbers(standards),
    }
}

fn tree_of(mixture: &Mixture) -> Result<Group, ProjectError> {
    let mut root = Group::default();
    put(&mut root, "mixture", mixture)?;
    Ok(root)
}

/// What the section says of itself: its class, the main curve, what it is
/// drawn against and the other curves.
fn said(root: &Group, section: &str) -> [Option<Attribute>; 4] {
    let section = root.section("mixture").unwrap().section(section).unwrap();
    ["NX_class", "signal", "axes", "auxiliary_signals"]
        .map(|name| section.attributes.get(name).cloned())
}

fn text(text: &str) -> Option<Attribute> {
    Some(Attribute::Text(text.into()))
}

#[test]
fn a_program_says_what_to_draw_of_its_own_records() {
    let folder = Folder::new("plot_said");
    let path = folder.join("a.h5");
    let whole = mixture();
    save(&path, &tree_of(&whole).unwrap(), "test", "1", None).unwrap();
    let root = open(&path).unwrap().0;

    let fitted = Some(Attribute::Texts(vec!["fitted".into()]));
    let plot = |signal, beside| [text("NXdata"), text(signal), text("energy"), beside];
    assert_eq!(said(&root, "sum"), plot("data", fitted));
    assert_eq!(said(&root, "misfit"), plot("difference", None));
    assert_eq!(
        root.section("mixture")
            .unwrap()
            .section("misfit")
            .unwrap()
            .members["energy"],
        Member::Link(Link::new("/misfit/energy", "/sum/energy"))
    );
    assert_eq!(
        said(&root, "weights"),
        [text("NXcollection"), None, None, None]
    );
    assert_eq!(take::<Mixture>(&mut { root }, "mixture").unwrap(), whole);
}

#[test]
fn every_group_with_a_plot_shows_the_first() {
    let shown = |group: &Group| group.attributes.get("default").cloned();
    let at = |root: &Group, name: &str| shown(root.section(name).unwrap());
    let mut root = Group::default();
    put(&mut root, "note", &"no plot".to_owned()).unwrap();
    put(&mut root, "more", &vec![mixture(), mixture()]).unwrap();
    put(&mut root, "a_later_one", &mixture()).unwrap();
    assert_eq!(shown(&root), text("more"));
    assert_eq!(at(&root, "more"), text("00001"));
    assert_eq!(at(&root, "a_later_one"), text("sum"));

    // Another program may choose another, but none that is not there.
    let choose = |name: &str| {
        let mut root = root.clone();
        let Some(Member::Group(more)) = root.members.get_mut("more") else {
            panic!("no group");
        };
        let name = Attribute::Text(name.into());
        more.attributes.insert("default".into(), name);
        take::<Vec<Mixture>>(&mut root, "more").map(|taken| (taken, root))
    };
    let (taken, left) = choose("00002").unwrap();
    assert_eq!(taken, [mixture(), mixture()]);
    assert_eq!(shown(&left), None);
    let refused = choose("00003").unwrap_err().to_string();
    assert!(refused.starts_with("/more@default: "), "{refused}");
}

#[test]
fn a_programs_records_come_back_from_the_file() {
    let folder = Folder::new("plot_file");
    let path = folder.join("a.h5");
    for seed in 1..=20 {
        let tree = tree_of(&by_chance(&mut Rng(seed))).unwrap();
        save(&path, &tree, "test", "1", None).unwrap();
        let mut root = open(&path).unwrap().0;
        assert_eq!(contents(&root), contents(&tree), "seed {seed}");
        let back: Mixture = take(&mut root, "mixture").unwrap();
        let again = tree_of(&back).unwrap();
        assert_eq!(contents(&again), contents(&tree), "seed {seed}");
    }
}

/// The record in every place a record can have.
#[derive(Debug, Clone, PartialEq)]
struct Everywhere {
    field: Mixture,
    set: Option<Mixture>,
    list: Vec<Mixture>,
    done: Result<Mixture, String>,
    way: Way,
    within: Within,
}

#[derive(Debug, Clone, PartialEq)]
enum Way {
    Mixed(Mixture),
}

#[derive(Debug, Clone, PartialEq)]
struct Within {
    list: Vec<Mixture>,
}

feffit::record! {
    struct Everywhere: "NXcollection" { field, set, list }
    "section": "NXcollection" { done, way, within }
}
feffit::record! {
    enum Way: "NXcollection" { "mixed" = Mixed(mixture) }
}
feffit::record! {
    struct Within: "NXcollection" { list }
}

#[test]
fn a_curve_finds_its_axis_wherever_its_record_is() {
    let folder = Folder::new("plot_everywhere");
    let path = folder.join("a.h5");
    let of = |first: f64| Mixture {
        energy: vec![first, first + 1.0, first + 2.0],
        ..mixture()
    };
    let everywhere = Everywhere {
        field: of(1.0),
        set: Some(of(2.0)),
        list: vec![of(3.0), of(4.0)],
        done: Ok(of(5.0)),
        way: Way::Mixed(of(6.0)),
        within: Within {
            list: vec![of(7.0), of(8.0)],
        },
    };
    // A group below the top, as a program makes for its own parts.
    let mut part = Group::default();
    put(&mut part, "everywhere", &everywhere).unwrap();
    let mut tree = tree_of(&of(0.0)).unwrap();
    tree.members.insert("part".into(), part.into());
    save(&path, &tree, "test", "1", None).unwrap();

    let root = open(&path).unwrap().0;
    let file = rust_hdf5::H5File::open(&path).unwrap();
    let places = [
        "/mixture",
        "/part/everywhere/field",
        "/part/everywhere/set",
        "/part/everywhere/list/00001",
        "/part/everywhere/list/00002",
        "/part/everywhere/section/done",
        "/part/everywhere/section/way/mixture",
        "/part/everywhere/section/within/list/00001",
        "/part/everywhere/section/within/list/00002",
    ];
    for (place, first) in places.iter().zip(0..) {
        let axis = format!("{place}/misfit/energy");
        let Some(Member::Link(link)) = root.member(&axis) else {
            panic!("{axis}: {:?}", root.member(&axis));
        };
        let Some(Member::Data(energy)) = root.member(&link.target(&axis).unwrap()) else {
            panic!("{axis} leads to {link}");
        };
        let wanted = of(f64::from(first)).energy;
        assert_eq!(energy.value, Value::Reals(wanted.clone()), "{axis}");
        // As a program that knows nothing but HDF5 finds it.
        let read = file.dataset(&axis).unwrap().read_raw::<f64>().unwrap();
        assert_eq!(read, wanted, "{axis}");
    }
}

#[test]
fn a_curve_that_is_not_set_or_has_no_point_is_not_drawn() {
    let alone = Mixture {
        fitted: None,
        ..mixture()
    };
    let root = tree_of(&alone).unwrap();
    let plot = [text("NXdata"), text("data"), text("energy"), None];
    assert_eq!(said(&root, "sum"), plot);

    let empty = Mixture {
        energy: vec![],
        data: vec![],
        fitted: Some(vec![]),
        misfit: vec![],
        ..mixture()
    };
    let root = tree_of(&empty).unwrap();
    for section in ["sum", "misfit"] {
        let plain = [text("NXcollection"), None, None, None];
        assert_eq!(said(&root, section), plain, "{section}");
    }
    assert_eq!(take::<Mixture>(&mut { root }, "mixture").unwrap(), empty);
}

#[test]
fn a_list_of_another_length_is_refused_at_its_place() {
    type Change = fn(&mut Mixture);
    let changes: [(&str, Change); 6] = [
        ("sum/data", |m| m.data.push(0.0)),
        ("sum/fitted", |m| m.fitted = Some(vec![])),
        ("misfit/difference", |m| m.misfit.truncate(1)),
        ("weights/place", |m| m.places.push(1)),
        ("weights/weight", |m| m.weights.clear()),
        // The axis itself: the first that is drawn against it.
        ("sum/data", |m| m.energy.push(7115.0)),
    ];
    for (place, change) in changes {
        let mut wrong = mixture();
        change(&mut wrong);
        match tree_of(&wrong) {
            Err(ProjectError::At { place: at, problem }) => {
                assert_eq!(at, format!("/mixture/{place}"));
                assert!(problem.contains(" points and "), "{problem}");
            }
            other => panic!("{place}: {other:?}"),
        }
    }
}

/// Spectra on one axis, which stands outside the section that is drawn.
#[derive(Debug, Clone, PartialEq)]
struct Stack {
    energy: Vec<f64>,
    mean: Vec<f64>,
    spectra: Vec<Vec<f64>>,
}

feffit::record! {
    struct Stack: "NXprocess" { energy in "eV", mean }
    "map": "NXdata" { spectra }
    with map
}

fn map(stack: &Stack, group: &mut Group) -> Result<(), ProjectError> {
    group.check_length("mean", "energy")?;
    group.check_length("map/spectra", "energy")?;
    group.plot("map", "energy", &["spectra"]);
    let labels: &[&str] = match stack.spectra.len() {
        0 => &[],
        _ => &["foil", "oxide"],
    };
    group.label_rows("map/spectra", labels)
}

fn stack() -> Stack {
    Stack {
        energy: vec![7112.0, 7113.0, 7114.5],
        mean: vec![0.0, 0.5, 1.0],
        spectra: vec![vec![0.0, 0.4, 1.0], vec![0.0, 0.6, 1.0]],
    }
}

#[test]
fn a_table_is_drawn_as_a_map_against_its_axis() {
    let folder = Folder::new("plot_map");
    let path = folder.join("a.h5");
    let mut tree = Group::default();
    put(&mut tree, "stack", &stack()).unwrap();
    save(&path, &tree, "test", "1", None).unwrap();
    let mut root = open(&path).unwrap().0;

    let drawn = root.section("stack").unwrap().section("map").unwrap();
    let axes = Attribute::Texts(vec![".".into(), "energy".into()]);
    assert_eq!(drawn.attributes["signal"], text("spectra").unwrap());
    assert_eq!(drawn.attributes["axes"], axes);
    let axis = Member::Link(Link::new("/map/energy", "/energy"));
    assert_eq!(drawn.members["energy"], axis);
    let labels = Value::Texts(vec!["foil".into(), "oxide".into()]);
    assert_eq!(drawn.members["labels"], labels.into());
    assert_eq!(take::<Stack>(&mut root, "stack").unwrap(), stack());

    let empty = Stack {
        spectra: vec![],
        ..stack()
    };
    let mut root = Group::default();
    put(&mut root, "stack", &empty).unwrap();
    let drawn = root.section("stack").unwrap().section("map").unwrap();
    assert_eq!(drawn.attributes["NX_class"], text("NXcollection").unwrap());
    assert_eq!(take::<Stack>(&mut root, "stack").unwrap(), empty);
}

#[test]
fn a_table_has_as_many_rows_as_labels() {
    let mut three = stack();
    three.spectra.push(vec![0.0, 0.5, 1.0]);
    let refused = put(&mut Group::default(), "stack", &three).unwrap_err();
    let problem = "/stack/map/spectra: has 3 rows for 2 labels";
    assert_eq!(refused.to_string(), problem);
}

/// Its axis belongs to the whole and its curves to a part.
#[derive(Debug, Clone, PartialEq)]
struct Whole {
    energy: Vec<f64>,
    part: Part,
}

#[derive(Debug, Clone, PartialEq)]
struct Part {
    data: Vec<f64>,
    fit: Vec<f64>,
}

feffit::record! {
    struct Whole: "NXprocess" {}
    "axis": "NXcollection" { energy }
    "parts": "NXcollection" { part }
    with against_its_own_axis
}

feffit::record! {
    struct Part: "NXcollection" {}
    "curves": "NXcollection" { data, fit }
}

fn against_its_own_axis(_: &Whole, group: &mut Group) -> Result<(), ProjectError> {
    for curve in ["parts/part/curves/data", "parts/part/curves/fit"] {
        group.check_length(curve, "axis/energy")?;
    }
    group.plot("parts/part/curves", "axis/energy", &["data", "fit"]);
    Ok(())
}

#[test]
fn the_curves_of_a_part_are_drawn_against_the_axis_of_the_whole() {
    let mut whole = Whole {
        energy: vec![1.0, 2.0],
        part: Part {
            data: vec![0.0, 1.0],
            fit: vec![0.1, 0.9],
        },
    };
    let mut root = Group::default();
    put(&mut root, "whole", &whole).unwrap();
    let Some(Member::Group(curves)) = root.member("whole/parts/part/curves") else {
        panic!("no curves");
    };
    assert_eq!(curves.attributes["NX_class"], text("NXdata").unwrap());
    assert_eq!(curves.attributes["signal"], text("data").unwrap());
    let link = Link::new("/parts/part/curves/energy", "/axis/energy");
    assert_eq!(curves.members["energy"], Member::Link(link));
    assert_eq!(take::<Whole>(&mut root, "whole").unwrap(), whole);

    whole.part.fit.push(1.0);
    let wrong = put(&mut Group::default(), "whole", &whole).unwrap_err();
    assert_eq!(
        wrong.to_string(),
        "/whole/parts/part/curves/fit: has 3 points and axis/energy 2"
    );
}

#[test]
fn a_table_and_a_list_outside_a_section_are_refused_at_their_place() {
    type Change = fn(&mut Stack);
    let changes: [(&str, Change); 4] = [
        ("mean", |s| s.mean.push(0.0)),
        ("mean", |s| s.energy.truncate(1)),
        ("map/spectra", |s| s.spectra = vec![vec![0.0; 2]; 3]),
        ("map/spectra", |s| s.spectra = vec![vec![]]),
    ];
    for (place, change) in changes {
        let mut wrong = stack();
        change(&mut wrong);
        match put(&mut Group::default(), "stack", &wrong) {
            Err(ProjectError::At { place: at, problem }) => {
                assert_eq!(at, format!("/stack/{place}"));
                assert!(problem.contains(" points and energy "), "{problem}");
            }
            other => panic!("{place}: {other:?}"),
        }
    }
}
