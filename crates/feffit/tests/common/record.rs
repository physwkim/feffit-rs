//! What the tests of records in a project share: chance for their fields, and
//! every way a field of a file can be damaged.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use feffit::project::{Attribute, Data, Grid, Group, Link, Member, ProjectError, Value};
use feffit::xafsft::Window;

use crate::tree::{Rng, contents};

pub fn data(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

impl Rng {
    pub fn of<T: Clone>(&mut self, words: &[T]) -> T {
        words[self.below(words.len())].clone()
    }

    pub fn number(&mut self) -> f64 {
        let odd = [0.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
        match self.below(4) {
            0 => f64::from_bits(self.next()),
            1 => self.of(&odd),
            // Below the least normal number.
            2 => f64::from_bits(self.next() >> 12),
            _ => self.below(80_000) as f64 / 8.0,
        }
    }

    pub fn maybe<T>(&mut self, make: impl FnOnce(&mut Rng) -> T) -> Option<T> {
        (self.below(3) > 0).then(|| make(self))
    }

    pub fn list<T>(&mut self, make: impl Fn(&mut Rng) -> T) -> Vec<T> {
        (0..self.below(4)).map(|_| make(self)).collect()
    }

    pub fn name(&mut self) -> String {
        match self.below(4) {
            0 => self
                .of(&["", "/", "..", "g00001", "a/b", "구리"])
                .to_owned(),
            _ => self.text(),
        }
    }

    /// The last is the most a place can be, which a file counts from 1.
    pub fn index(&mut self) -> usize {
        self.of(&[0, 1, 7, i64::MAX as usize - 1])
    }

    pub fn whole(&mut self) -> i32 {
        self.of(&[0, -1, 3, i32::MIN, i32::MAX])
    }

    pub fn window(&mut self) -> Window {
        use Window::*;
        self.of(&[Hanning, Fha, Parzen, Welch, Kaiser, Bes, Sine, Gaussian])
    }
}

/// Reads what a root holds and makes the root of it again.
pub type Through<'a> = &'a dyn Fn(Group) -> Result<Group, ProjectError>;

/// What is said of `root`, which has to be refused, and of which place.
#[track_caller]
pub fn refused(through: Through, root: Group) -> (String, String) {
    match through(root) {
        Err(ProjectError::At { place, problem }) => (place, problem),
        other => panic!("{other:?}"),
    }
}

/// The place of every member of a member of `root`, however deep.
pub fn places(root: &Group) -> Vec<String> {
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

/// The places that are said to be unset in one of `roots`.
fn optional(roots: &[Group]) -> BTreeSet<String> {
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
    roots.iter().for_each(|root| below(root, "", &mut found));
    found
}

pub fn split(place: &str) -> (&str, &str) {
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

pub fn member_at<'a>(root: &'a mut Group, place: &str) -> &'a mut Member {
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

/// The last of a numbered list: without it, the list is a shorter one.
fn is_last_of_list(root: &mut Group, place: &str) -> bool {
    let (group, name) = split(place);
    let last = group_at(root, group).members.keys().next_back().unwrap();
    name.parse::<u32>().is_ok() && name == last
}

/// Every member of `root` gone, with and without a word that it is unset,
/// which is right for those that are so in one of `bare`.
pub fn a_member_gone_is_missed(root: &Group, bare: &[Group], through: Through) {
    let optional = optional(bare);
    let all = places(root);
    let missing: Vec<&String> = optional.iter().filter(|p| !all.contains(p)).collect();
    assert!(missing.is_empty(), "never set: {missing:?}");
    for place in all {
        let mut cut = root.clone();
        if is_last_of_list(&mut cut, &place) {
            continue;
        }
        let (group, name) = split(&place);
        group_at(&mut cut, group).members.remove(name);
        assert_eq!(refused(through, cut.clone()).0, place);

        let names = Attribute::Texts(vec![name.to_owned()]);
        group_at(&mut cut, group)
            .attributes
            .insert("unset".into(), names.clone());
        if !optional.contains(&place) {
            let (at, _) = refused(through, cut);
            assert!([&place, &format!("{group}@unset")].contains(&&at), "{at}");
        } else if let Ok(back) = through(cut.clone()) {
            assert_eq!(contents(&back), contents(&cut), "{place}");
        } else {
            // A curve goes with its axis, and what draws it with the curve, as
            // does a link that leads to it. The settings are said again by the
            // k-weight of what they made.
            let (at, problem) = refused(through, cut.clone());
            let led_to = match cut.member(&at) {
                Some(Member::Link(link)) => link.target(&at),
                _ => None,
            };
            assert!(
                at.starts_with(&format!("{group}@"))
                    || at.starts_with(group) && problem.starts_with("is there without ")
                    || led_to.as_ref() == Some(&place)
                    || at.ends_with("@kweight"),
                "{place}: {at}: {problem}"
            );
        }

        let mut both = root.clone();
        group_at(&mut both, group)
            .attributes
            .insert("unset".into(), names);
        let said = refused(through, both);
        let said = (&*said.0, &*said.1);
        if optional.contains(&place) {
            assert_eq!(said, (&*place, "is there, and said to be unset"));
        } else {
            let unset = format!("{group}@unset");
            assert_eq!(said, (&*unset, "is not known to this program"));
        }
    }
}

/// Every member of `root` with a value of every other kind in its place.
pub fn a_member_of_another_kind_is_refused(root: &Group, through: Through) {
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
    kinds.push(Member::Link(Link::new("/a/b", "/a/c")));
    let kind_of = |member: &Member| match member {
        Member::Data(Data { value, .. }) => {
            let text = format!("{value:?}");
            text.split('(').next().unwrap().to_owned()
        }
        Member::Group(_) => "Group".to_owned(),
        Member::Link(_) => "Link".to_owned(),
    };
    for place in places(root) {
        for other in &kinds {
            let mut changed = root.clone();
            let member = member_at(&mut changed, &place);
            if kind_of(member) == kind_of(other) {
                continue;
            }
            *member = other.clone();
            let (at, _) = refused(through, changed);
            // Some are a group of one of several kinds as well.
            assert!(
                at == place || at == format!("{place}/kind"),
                "{}: {at}",
                kind_of(other)
            );
        }
    }
}

/// Every group of `root` with a member too many, and every member with an
/// attribute too many, changed or gone.
pub fn what_is_not_known_is_refused(root: &Group, through: Through) {
    let mut all = places(root);
    all.extend(root.members.keys().map(|name| format!("/{name}")));
    for place in all {
        let mut more = root.clone();
        match member_at(&mut more, &place) {
            Member::Link(to) => {
                *to = Link::new(&place, "/elsewhere");
                assert_eq!(refused(through, more).0, place);
                continue;
            }
            Member::Group(group) => {
                let listed = group.members.keys().all(|name| name.parse::<u32>().is_ok());
                let next = format!("{place}/{:05}", group.members.len() + 1);
                let unknown = format!("{place}/unknown");
                group
                    .members
                    .insert("unknown".into(), Value::Flag(true).into());
                let said = refused(through, more.clone());
                let said = (&*said.0, &*said.1);
                if !listed || said.0 == unknown {
                    assert_eq!(said, (&*unknown, "is not known to this program"));
                } else {
                    assert_eq!(said, (&*next, "is not there"));
                }
                group_at(&mut more, &place).members.remove("unknown");
            }
            Member::Data(_) => {}
        }
        let whole = attributes_at(&mut more, &place).clone();
        let mut check = |attributes, name: &str| {
            *attributes_at(&mut more, &place) = attributes;
            assert_eq!(refused(through, more.clone()).0, format!("{place}@{name}"));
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

/// Every whole number of `root` out of range, and every text no such word.
/// Gives the places where only certain words can be.
pub fn a_value_that_stands_for_nothing_is_refused(root: &Group, through: Through) -> Vec<String> {
    let mut words = Vec::new();
    for place in places(root) {
        let with = |value: Value| {
            let mut changed = root.clone();
            *member_at(&mut changed, &place) = value.into();
            changed
        };
        match member_at(&mut root.clone(), &place) {
            Member::Data(Data {
                value: Value::Text(_),
                attributes,
            }) => {
                assert!(attributes.is_empty(), "{place}");
                let changed = with(Value::Text("no such word".into()));
                if through(changed.clone()).is_err() {
                    assert_eq!(refused(through, changed).0, place);
                    words.push(place);
                }
            }
            Member::Data(Data {
                value: Value::Whole(_),
                attributes,
            }) => {
                assert!(attributes.is_empty(), "{place}");
                // A count is not below 0, a place not below 1, and an `i32`
                // not beyond its own.
                let mut said = with(Value::Whole(-1));
                if through(said.clone()).is_ok() || refused(through, said.clone()).0 != place {
                    said = with(Value::Whole(i64::MAX));
                }
                let (at, problem) = refused(through, said);
                assert_eq!(at, place);
                if problem.ends_with("counted from 1") {
                    let (at, problem) = refused(through, with(Value::Whole(0)));
                    assert_eq!(at, place);
                    assert_eq!(problem, "is 0, and a place in a list is counted from 1");
                } else {
                    assert!(
                        problem.ends_with("out of the range of what it stands for"),
                        "{problem}"
                    );
                }
            }
            _ => {}
        }
    }
    words
}
