//! Types of values that are not one value of the file by themselves: each
//! comes back as it was, and what stands for no value of it is refused with
//! its place.

#[path = "common/tree.rs"]
mod tree;

use feffit::project::{
    Data, Grid, Group, Link, Member, ProjectError, Value, open, put, save, take,
};
use tree::{Folder, Rng, contents};

#[derive(Debug)]
struct Inner {
    x: f64,
}

#[derive(Debug)]
struct All {
    range: (f64, f64),
    pairs: Vec<(usize, usize)>,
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
        range in "eV", pairs, known, table, small, smalls, wide, wides, fit,
    }
}

fn plain() -> All {
    All {
        range: (-20.0, 30.0),
        pairs: vec![(0, 3), (2, 1)],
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
        pairs,
        small,
        smalls,
        wide,
        wides,
        ..
    } = all;
    let range = (bits(range.0), bits(range.1));
    format!("{range:?} {pairs:?} {known:?} {table:?} {small} {smalls:?} {wide} {wides:?} {fit:?}")
}

fn edges() -> Vec<All> {
    let other_nan = f64::from_bits(0xfff8_0000_0000_0123);
    let none: Vec<f64> = Vec::new();
    vec![
        plain(),
        All {
            range: (-0.0, other_nan),
            pairs: Vec::new(),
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
            pairs: vec![(0, i64::MAX as usize)],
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
        pairs: (0..rng.below(4))
            .map(|_| (rng.next() as usize >> 1, rng.below(5)))
            .collect(),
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
        save(&path, &written, "a test", "1.2.3").unwrap();
        let mut opened = open(&path).unwrap();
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

fn message(done: Result<impl Sized, ProjectError>) -> String {
    match done {
        Ok(_) => panic!("is not refused"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn what_has_no_form_in_the_file_is_not_saved() {
    let far = i64::MAX as usize + 1;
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
                pairs: vec![(1, far)],
                ..plain()
            },
            "/all/pairs: is 9223372036854775808, out of the range of what it stands for",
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
    let cases: [(&str, Member, &str); 15] = [
        (
            "range",
            Value::Reals(vec![1.0]).into(),
            "has 1 numbers, not two",
        ),
        (
            "range",
            Value::Reals(vec![1.0, 2.0, 3.0]).into(),
            "has 3 numbers, not two",
        ),
        (
            "pairs",
            Value::Wholes(vec![1, 2, 3]).into(),
            "has 3 numbers, which are not pairs",
        ),
        (
            "pairs",
            Value::Wholes(vec![1, -2]).into(),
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
