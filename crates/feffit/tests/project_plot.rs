//! The plots of a program's own records: curves of unequal length are refused
//! at their place, and other programs are told what to draw against what.

#[path = "common/tree.rs"]
mod tree;

use feffit::project::{Attribute, Group, Member, ProjectError, open, put, save, take};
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
    "weights": "NXcollection" { standards as "standard", places as "place", weights as "weight" }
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
    save(&path, &tree_of(&whole).unwrap(), "test", "1").unwrap();
    let root = open(&path).unwrap();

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
        Member::Link("/mixture/sum/energy".into())
    );
    assert_eq!(
        said(&root, "weights"),
        [text("NXcollection"), None, None, None]
    );
    assert_eq!(take::<Mixture>(&mut { root }, "mixture").unwrap(), whole);
}

#[test]
fn a_programs_records_come_back_from_the_file() {
    let folder = Folder::new("plot_file");
    let path = folder.join("a.h5");
    for seed in 1..=20 {
        let tree = tree_of(&by_chance(&mut Rng(seed))).unwrap();
        save(&path, &tree, "test", "1").unwrap();
        let mut root = open(&path).unwrap();
        assert_eq!(contents(&root), contents(&tree), "seed {seed}");
        let back: Mixture = take(&mut root, "mixture").unwrap();
        let again = tree_of(&back).unwrap();
        assert_eq!(contents(&again), contents(&tree), "seed {seed}");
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
