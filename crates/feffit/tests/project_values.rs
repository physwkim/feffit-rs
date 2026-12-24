//! Types of values that are not one value of the file by themselves: each
//! comes back as it was, and what stands for no value of it is refused with
//! its place.

#[path = "common/tree.rs"]
mod tree;

use feffit::project::{
    Attribute, Data, Grid, Group, Link, Member, ProjectError, Value, open, put, save, take,
};
use tree::{Folder, Rng, contents};

#[derive(Debug)]
struct Inner {
    x: f64,
}

#[derive(Debug)]
struct All {
    range: (f64, f64),
    places: Vec<usize>,
    count: usize,
    known: Vec<Option<f64>>,
    table: Vec<Vec<f64>>,
    small: u16,
    smalls: Vec<u16>,
    wide: u32,
    wides: Vec<u32>,
    fit: Result<Inner, String>,
}

feffit::record! {
    struct Inner: "NXcollection" { x }
}

feffit::record! {
    struct All: "NXcollection" {
        range: ends as "e" in "eV", places: place, count: number, known, table, small, smalls, wide, wides, fit,
    }
}

fn plain() -> All {
    All {
        range: (-20.0, 30.0),
        places: vec![0, 3],
        count: 3,
        known: vec![Some(0.5), None],
        table: vec![vec![1.0, 2.0, 3.0], vec![4.0, 5.0, 6.0]],
        small: 1,
        smalls: vec![2, 3],
        wide: 4,
        wides: vec![5],
        fit: Ok(Inner { x: 1.0 }),
    }
}

fn root(all: &All) -> Group {
    let mut root = Group::default();
    put(&mut root, "all", all).unwrap();
    root
}

/// Every number by its bits, which `==` does not compare.
fn text(all: &All) -> String {
    let bits = |x: f64| format!("{:016x}", x.to_bits());
    let known: Vec<_> = all.known.iter().map(|x| x.map(bits)).collect();
    let rows = all.table.iter();
    let table: Vec<Vec<_>> = rows
        .map(|row| row.iter().copied().map(bits).collect())
        .collect();
    let fit = all.fit.as_ref().map(|inner| bits(inner.x));
    let All {
        range,
        places,
        count,
        small,
        smalls,
        wide,
        wides,
        ..
    } = all;
    let range = (bits(range.0), bits(range.1));
    format!(
        "{range:?} {places:?} {count} {known:?} {table:?} {small} {smalls:?} {wide} {wides:?} {fit:?}"
    )
}

fn edges() -> Vec<All> {
    let other_nan = f64::from_bits(0xfff8_0000_0000_0123);
    let none: Vec<f64> = Vec::new();
    vec![
        plain(),
        All {
            range: (-0.0, other_nan),
            places: Vec::new(),
            count: 0,
            known: Vec::new(),
            table: Vec::new(),
            small: 0,
            smalls: Vec::new(),
            wide: 0,
            wides: Vec::new(),
            fit: Err(String::new()),
        },
        All {
            range: (f64::NEG_INFINITY, f64::INFINITY),
            places: vec![0, i64::MAX as usize - 1],
            count: i64::MAX as usize,
            known: vec![None, None, Some(-0.0), Some(f64::INFINITY)],
            table: vec![none.clone(), none.clone(), none],
            small: u16::MAX,
            smalls: vec![0, u16::MAX],
            wide: u32::MAX,
            wides: vec![0, u32::MAX],
            fit: Err("a\0b\n\"구리\"".into()),
        },
        All {
            table: vec![vec![other_nan]],
            fit: Ok(Inner { x: other_nan }),
            ..plain()
        },
    ]
}

fn some(rng: &mut Rng) -> All {
    let columns = rng.below(4);
    All {
        range: (f64::from_bits(rng.next()), f64::from_bits(rng.next())),
        places: (0..rng.below(4))
            .map(|_| rng.next() as usize >> 2)
            .collect(),
        count: rng.next() as usize >> 1,
        known: (0..rng.below(5))
            .map(|_| Some(f64::from_bits(rng.next())).filter(|x| !x.is_nan() && rng.below(3) > 0))
            .collect(),
        table: (0..rng.below(4)).map(|_| rng.numbers(columns)).collect(),
        small: rng.next() as u16,
        smalls: (0..rng.below(3)).map(|_| rng.next() as u16).collect(),
        wide: rng.next() as u32,
        wides: (0..rng.below(3)).map(|_| rng.next() as u32).collect(),
        fit: match rng.below(2) {
            0 => Err(rng.text()),
            _ => Ok(Inner {
                x: f64::from_bits(rng.next()),
            }),
        },
    }
}

#[test]
fn every_value_comes_back_as_it_was() {
    let folder = Folder::new("values");
    let path = folder.join("a.h5");
    for all in edges() {
        let written = root(&all);
        save(&path, &written, "a test", "1.2.3", None).unwrap();
        let mut opened = open(&path).unwrap().0;
        assert_eq!(contents(&opened), contents(&written), "{}", text(&all));
        let back: All = take(&mut opened, "all").unwrap();
        assert_eq!(text(&back), text(&all));
    }
    let mut rng = Rng(0x7a11);
    for _ in 0..500 {
        let all = some(&mut rng);
        let back: All = take(&mut root(&all), "all").unwrap();
        assert_eq!(text(&back), text(&all));
    }
}

#[derive(Debug, PartialEq)]
struct Picked {
    current: Option<usize>,
    of: usize,
    left: Vec<usize>,
    points: Option<usize>,
}

feffit::record! {
    struct Picked: "NXcollection" {
        current: place, of: place as "group", left: place, points: number,
    }
}

#[derive(Debug, PartialEq)]
struct Ranges {
    of_the_fit: (f64, f64),
    of_the_plot: Option<(f64, f64)>,
}

feffit::record! {
    struct Ranges: "NXcollection" {
        of_the_fit: ends as "e" in "eV" [relative_to = "e0", from = "the edge"],
        of_the_plot: ends as "k" in "1/angstrom",
    }
}

#[test]
fn a_range_is_stored_as_its_two_ends() {
    let mut ranges = Ranges {
        of_the_fit: (-20.0, 30.0),
        of_the_plot: Some((3.0, 12.0)),
    };
    let mut root = Group::default();
    put(&mut root, "ranges", &ranges).unwrap();
    let relative: &[_] = &[("from", "the edge"), ("relative_to", "e0"), ("units", "eV")];
    let of_k: &[_] = &[("units", "1/angstrom")];
    for (name, wanted, attributes) in [
        ("emin", -20.0, relative),
        ("emax", 30.0, relative),
        ("kmin", 3.0, of_k),
        ("kmax", 12.0, of_k),
    ] {
        let Some(Member::Data(end)) = root.member(&format!("ranges/{name}")) else {
            panic!("{name}: {root:?}");
        };
        assert_eq!(end.value, Value::Real(wanted), "{name}");
        let said = end.attributes.iter().map(|(name, text)| match text {
            Attribute::Text(text) => (name.as_str(), text.as_str()),
            other => panic!("{name}: {other:?}"),
        });
        assert_eq!(said.collect::<Vec<_>>(), attributes, "{name}");
    }
    assert_eq!(take::<Ranges>(&mut root, "ranges").unwrap(), ranges);

    ranges.of_the_plot = None;
    put(&mut root, "ranges", &ranges).unwrap();
    let mut half = root.clone();
    assert_eq!(take::<Ranges>(&mut root, "ranges").unwrap(), ranges);
    let Some(Member::Group(stored)) = half.members.get_mut("ranges") else {
        unreachable!("it was put there");
    };
    let kmax = Attribute::Texts(vec!["kmax".to_owned()]);
    stored.attributes.insert("unset".to_owned(), kmax);
    let kmin = Value::Real(3.0).into();
    stored.members.insert("kmin".to_owned(), kmin);
    let refused = message(take::<Ranges>(&mut half, "ranges"));
    assert!(refused.starts_with("/ranges@unset: "), "{refused}");
}

#[test]
fn a_place_in_a_list_is_stored_as_the_number_of_the_member_there() {
    let picked = Picked {
        current: Some(1),
        of: 0,
        left: vec![4, 2],
        points: Some(2),
    };
    let mut root = Group::default();
    put(&mut root, "picked", &picked).unwrap();
    let Some(Member::Group(stored)) = root.members.get("picked") else {
        panic!("{root:?}");
    };
    for (name, wanted) in [
        ("current", Value::Whole(2)),
        ("group", Value::Whole(1)),
        ("left", Value::Wholes(vec![5, 3])),
        ("points", Value::Whole(2)),
    ] {
        match stored.members.get(name) {
            Some(Member::Data(data)) => assert_eq!(data.value, wanted, "{name}"),
            other => panic!("{name}: {other:?}"),
        }
    }
    assert_eq!(take::<Picked>(&mut root, "picked").unwrap(), picked);

    for name in ["current", "group"] {
        let mut root = Group::default();
        put(&mut root, "picked", &picked).unwrap();
        let Some(Member::Group(stored)) = root.members.get_mut("picked") else {
            unreachable!("it was put there");
        };
        stored.members.insert(name.into(), Value::Whole(0).into());
        assert_eq!(
            message(take::<Picked>(&mut root, "picked")),
            format!("/picked/{name}: is 0, and a place in a list is counted from 1")
        );
    }

    let nothing = Picked {
        current: None,
        points: None,
        ..picked
    };
    let mut root = Group::default();
    put(&mut root, "picked", &nothing).unwrap();
    assert_eq!(take::<Picked>(&mut root, "picked").unwrap(), nothing);
}

/// A spectrum as another record knows it.
#[derive(Debug, Clone, PartialEq)]
struct Known {
    id: u64,
    revision: i64,
}

feffit::record! {
    struct Known: "NXparameters" in columns { id: number, revision }
}

/// One of a list, and one alone.
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    known: Known,
    place: usize,
    label: String,
    peak: Option<f64>,
}

feffit::record! {
    struct Shown: "NXparameters" in columns {
        known: flat, place: place, label, peak in "eV" [relative_to = "e0"],
    }
}

#[derive(Debug, PartialEq)]
struct Drawn {
    shown: Vec<Shown>,
    known: Vec<Known>,
    main: Known,
}

feffit::record! {
    struct Drawn: "NXcollection" { shown, known: flat, main }
}

fn drawn(count: usize) -> Drawn {
    let known = |id| Known {
        id,
        revision: -(id as i64),
    };
    let shown = |at: usize| Shown {
        known: known(10 + at as u64),
        place: at,
        label: format!("구리 {at}"),
        peak: (at > 0).then_some(at as f64),
    };
    Drawn {
        shown: (0..count).map(shown).collect(),
        known: (0..count as u64).map(known).collect(),
        main: known(3),
    }
}

#[test]
fn a_list_of_records_in_columns_is_a_list_of_each_field() {
    for count in [0, 1, 3] {
        let all = drawn(count);
        let mut root = Group::default();
        put(&mut root, "drawn", &all).unwrap();
        let Some(Member::Group(shown)) = root.member("drawn/shown") else {
            panic!("{root:?}");
        };
        let names: Vec<&String> = shown.members.keys().collect();
        assert_eq!(names, ["id", "label", "peak", "place", "revision"]);
        let Some(Member::Data(peak)) = shown.members.get("peak") else {
            panic!("{shown:?}");
        };
        let said: Vec<&String> = peak.attributes.keys().collect();
        assert_eq!(said, ["relative_to", "units"]);
        let ids = Value::Wholes((0..count as i64).map(|at| 10 + at).collect());
        assert_eq!(shown.members["id"], ids.into());
        let Some(Member::Group(drawn)) = root.members.get("drawn") else {
            panic!("{root:?}");
        };
        // One of them is a group with the same names, one marked `flat` none.
        let names: Vec<&String> = drawn.members.keys().collect();
        assert_eq!(names, ["id", "main", "revision", "shown"]);
        let main = drawn.section("main").unwrap();
        assert_eq!(main.members["id"], Value::Whole(3).into());
        assert_eq!(take::<Drawn>(&mut root, "drawn").unwrap(), all);
    }
}

#[test]
fn columns_that_are_no_table_are_refused_with_their_place() {
    let cases = [
        ("label", None, "/drawn/shown/label: is not there"),
        (
            "label",
            Some(Value::Texts(vec!["a".into()])),
            "/drawn/shown/label: has 1 rows, and id 3",
        ),
        (
            "label",
            Some(Value::Text("a".into())),
            "/drawn/shown/label: is a text, not a list of texts",
        ),
        (
            "place",
            Some(Value::Wholes(vec![1, 0, 2])),
            "/drawn/shown/place: is 0, and a place in a list is counted from 1",
        ),
        (
            "other",
            Some(Value::Wholes(vec![1, 0, 2])),
            "/drawn/shown/other: is not known to this program",
        ),
    ];
    for (name, value, wanted) in cases {
        let mut root = Group::default();
        put(&mut root, "drawn", &drawn(3)).unwrap();
        let Some(Member::Group(drawn)) = root.members.get_mut("drawn") else {
            unreachable!("it was put there");
        };
        let Some(Member::Group(shown)) = drawn.members.get_mut("shown") else {
            unreachable!("it was put there");
        };
        shown.members.remove(name);
        shown
            .members
            .extend(value.map(|value| (name.to_owned(), value.into())));
        assert_eq!(message(take::<Drawn>(&mut root, "drawn")), wanted);
    }
}

fn message(done: Result<impl Sized, ProjectError>) -> String {
    match done {
        Ok(_) => panic!("is not refused"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn what_has_no_form_in_the_file_is_not_saved() {
    let far = i64::MAX as usize;
    let cases = [
        (
            All {
                known: vec![Some(1.0), Some(f64::NAN)],
                ..plain()
            },
            "/all/known: has a NaN, which stands for a value that is not known",
        ),
        (
            All {
                table: vec![vec![1.0, 2.0], vec![3.0, 4.0], vec![5.0]],
                ..plain()
            },
            "/all/table: has 1 numbers in row 3 and 2 in the first",
        ),
        (
            All {
                table: vec![vec![], vec![1.0]],
                ..plain()
            },
            "/all/table: has 1 numbers in row 2 and 0 in the first",
        ),
        (
            All {
                table: vec![vec![1.0], vec![]],
                ..plain()
            },
            "/all/table: has 0 numbers in row 2 and 1 in the first",
        ),
        (
            All {
                places: vec![1, far],
                ..plain()
            },
            "/all/places: is 9223372036854775808, out of the range of what it stands for",
        ),
        (
            All {
                count: far + 1,
                ..plain()
            },
            "/all/count: is 9223372036854775808, out of the range of what it stands for",
        ),
    ];
    for (all, wanted) in cases {
        let mut root = Group::default();
        assert_eq!(message(put(&mut root, "all", &all)), wanted);
        assert!(root.members.is_empty(), "{wanted}");
    }
}

#[test]
fn what_stands_for_no_value_is_refused_with_its_place() {
    let other_nan = f64::from_bits(0xfff8_0000_0000_0123);
    let table = |rows, columns, values| Value::Grid(Grid::new(rows, columns, values).unwrap());
    let cases: [(&str, Member, &str); 13] = [
        (
            "places",
            Value::Wholes(vec![1, 0]).into(),
            "is 0, and a place in a list is counted from 1",
        ),
        (
            "count",
            Value::Whole(-2).into(),
            "is -2, out of the range of what it stands for",
        ),
        (
            "known",
            Value::Reals(vec![other_nan]).into(),
            "is not as this program writes it",
        ),
        (
            "table",
            table(0, 5, vec![]).into(),
            "is not as this program writes it",
        ),
        (
            "table",
            table(1 << 40, 0, vec![]).into(),
            "says it has 1099511627776 rows, without a number",
        ),
        (
            "table",
            Value::Reals(vec![1.0]).into(),
            "is a list of real numbers, not a table",
        ),
        (
            "small",
            Value::Whole(1 << 16).into(),
            "is 65536, out of the range of what it stands for",
        ),
        (
            "smalls",
            Value::Wholes(vec![1, -1]).into(),
            "is -1, out of the range of what it stands for",
        ),
        (
            "wide",
            Value::Whole(1 << 32).into(),
            "is 4294967296, out of the range of what it stands for",
        ),
        (
            "wides",
            Value::Wholes(vec![-1]).into(),
            "is -1, out of the range of what it stands for",
        ),
        (
            "fit",
            Value::Real(1.0).into(),
            "is a real number, not a group, or a text that says why there is none",
        ),
        (
            "fit",
            Member::Link(Link::new("/all/fit", "/all")),
            "is a link, not a group, or a text that says why there is none",
        ),
        ("fit", Group::default().into(), "/x: is not there"),
    ];
    for (name, mut member, wanted) in cases {
        let mut root = root(&plain());
        let Some(Member::Group(all)) = root.members.get_mut("all") else {
            unreachable!("it was put there");
        };
        if let (Member::Data(new), Some(Member::Data(Data { attributes, .. }))) =
            (&mut member, all.members.get(name))
        {
            new.attributes = attributes.clone();
        }
        all.members.insert(name.into(), member);
        let gap = if wanted.starts_with('/') { "" } else { ": " };
        let message = message(take::<All>(&mut root, "all"));
        assert_eq!(message, format!("/all/{name}{gap}{wanted}"));
    }
}
