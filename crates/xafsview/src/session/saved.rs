//! The session in a project file. The file has the [`Stamp`] of each group and
//! of each group a result was computed from as it is, so what became of a
//! result's groups is told from the stamps alone, before the project is saved
//! and after it is opened.
//!
//! A reference to a group is a group of the file with an `id`, or a list of
//! them with a list of `id`s, and nothing else has that name. Beside it is the
//! place of the group in the file, `group`, for other programs: the session
//! puts it there and takes it off again, so that no part has to know it.

use std::collections::{HashMap, HashSet};

use feffit::project::{
    Data, Field, Group, Member, Number, PlaceInList, ProjectError, Stored, Tag, Value,
    place_of_group, put_groups, record, take_groups,
};
use feffit::xasdata::Folders;

use super::{Groups, Held, Holding, Input, Kept, Session, Stamp, fresh};
use crate::project::{each_with, put_value, take_value};

record! {
    struct Stamp: "NXcollection" in columns {
        id: number,
        rev: number as "revision",
        name: number as "name_revision",
    }
}

record! {
    struct Input: "NXcollection" in columns { stamp: flat, label }
}

const ID: &str = "id";
const GROUP: &str = "group";

/// The places of the groups in the file, by their [`Stamp::id`].
struct Places(HashMap<i64, String>);

/// What `group` is beside an `id`, or beside a list of them. That of a group
/// which is gone is unset, or an empty text.
enum Named {
    One(Option<String>),
    Each(Vec<String>),
}

impl Places {
    fn of(stamps: &[Stamp]) -> Result<Self, ProjectError> {
        let places = stamps.iter().enumerate();
        let places = places.map(|(i, stamp)| {
            let id = i64::read(&Number(stamp.id).store()?)?;
            Ok((id, place_of_group(i)))
        });
        places.collect::<Result<_, _>>().map(Self)
    }

    /// `None` where `id` is no whole number, which whoever takes it refuses.
    fn named(&self, id: &Member) -> Option<Named> {
        let place = |id| self.0.get(id).cloned();
        match id {
            Member::Data(Data { value, .. }) => match value {
                Value::Whole(id) => Some(Named::One(place(id))),
                Value::Wholes(ids) => {
                    let places = ids.iter().map(|id| place(id).unwrap_or_default());
                    Some(Named::Each(places.collect()))
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn put(&self, root: &mut Group) -> Result<(), ProjectError> {
        each_with(ID, root, &mut |of| match self.named(&of.members[ID]) {
            Some(Named::One(place)) => place.put(GROUP, &[], of),
            Some(Named::Each(places)) => places.put(GROUP, &[], of),
            None => Ok(()),
        })
    }

    fn take(&self, root: &mut Group) -> Result<(), ProjectError> {
        each_with(ID, root, &mut |of| match self.named(&of.members[ID]) {
            Some(Named::One(place)) => {
                let found: Option<String> = of.take_field(GROUP)?;
                is_that_of_the_id(found.as_deref(), place.as_deref())
            }
            Some(Named::Each(places)) => {
                let found: Vec<String> = of.take_field(GROUP)?;
                if found.len() != places.len() {
                    let problem = format!("has {} places for {} ids", found.len(), places.len());
                    return Err(ProjectError::at("/group", problem));
                }
                let mut pairs = found.iter().zip(&places);
                pairs.try_for_each(|(found, place)| {
                    let [found, place] =
                        [found, place].map(|p| Some(p.as_str()).filter(|p| !p.is_empty()));
                    is_that_of_the_id(found, place)
                })
            }
            None => Ok(()),
        })
    }
}

fn is_that_of_the_id(found: Option<&str>, place: Option<&str>) -> Result<(), ProjectError> {
    if found == place {
        return Ok(());
    }
    let said = |place: Option<&str>| place.map_or("no group".to_owned(), |p| format!("{p:?}"));
    let problem = format!("has {}, and the id is of {}", said(found), said(place));
    Err(ProjectError::at("/group", problem))
}

impl<T> Kept<T> {
    /// Without what became of the groups since, for the check of a file.
    pub fn of_the_file(&self) -> Option<&T> {
        self.0.as_ref()
    }
}

impl<T: Stored> Field for Kept<T> {
    fn put(&self, name: &str, attributes: &[Tag], group: &mut Group) -> Result<(), ProjectError> {
        self.0.put(name, attributes, group)
    }

    fn take(name: &str, group: &Group) -> Result<Self, ProjectError> {
        Field::take(name, group).map(Self)
    }
}

impl<T: Field> Stored for Holding<T> {
    fn store(&self) -> Result<Member, ProjectError> {
        let Holding { value, of } = self;
        let mut group = Group::of_class("NXcollection");
        value.put("value", &[], &mut group)?;
        of.put("groups", &[], &mut group)?;
        Ok(group.into())
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let group = member.as_group()?;
        Ok(Holding {
            value: Field::take("value", group)?,
            of: Field::take("groups", group)?,
        })
    }
}

impl<T: Field> Field for Held<T> {
    fn put(&self, name: &str, attributes: &[Tag], group: &mut Group) -> Result<(), ProjectError> {
        self.0.put(name, attributes, group)
    }

    fn take(name: &str, group: &Group) -> Result<Self, ProjectError> {
        Field::take(name, group).map(Self)
    }
}

/// The groups of the session beside their contents: the stamp of each, in the
/// order of the list, and the places in it of the current and the checked.
struct Selection {
    stamps: Vec<Stamp>,
    current: Option<usize>,
    checked: Vec<usize>,
}

record! {
    struct Selection: "NXparameters" { stamps as "groups", current: place, checked: place }
    with of_its_groups
}

fn of_its_groups(selection: &Selection, group: &mut Group) -> Result<(), ProjectError> {
    let Selection {
        stamps,
        current,
        checked,
    } = selection;
    let mut seen = HashSet::new();
    if let Some(i) = stamps.iter().position(|stamp| !seen.insert(stamp.id)) {
        let problem = format!("has the group at {} twice", PlaceInList(i));
        return Err(ProjectError::at("/groups/id", problem));
    }
    let count = stamps.len();
    if let Some(i) = current.filter(|&i| i >= count) {
        let problem = format!("is {}, of {count} groups", PlaceInList(i));
        return Err(ProjectError::at("/current", problem));
    }
    if let Some(&i) = checked.iter().find(|&&i| i >= count) {
        let problem = format!("has {}, of {count} groups", PlaceInList(i));
        return Err(ProjectError::at("/checked", problem));
    }
    if !checked.is_sorted_by(|a, b| a < b) {
        let problem = "is not in the order of the groups, each once";
        return Err(ProjectError::at("/checked", problem));
    }
    if let Some(Member::Group(groups)) = group.members.get_mut("groups") {
        let places: Vec<String> = (0..count).map(place_of_group).collect();
        places.put(GROUP, &[], groups)?;
    }
    Ok(())
}

const SELECTION: &str = "selection";

impl Session {
    /// Puts the groups into `root`, for a project file, with their stamps and
    /// which of them are current and checked. The parts are in it already, so
    /// that what they have of a group is given its place.
    pub fn put(&self, root: &mut Group) -> Result<(), ProjectError> {
        let Session {
            groups:
                Groups {
                    list,
                    stamps,
                    rev: _,
                },
            current,
            selected: _,
            folders: _,
            undo: _,
        } = self;
        put_groups(root, list)?;
        Places::of(stamps)?.put(root)?;
        let selection = Selection {
            stamps: stamps.clone(),
            current: *current,
            checked: self.checked(),
        };
        put_value(root, SELECTION, &selection)
    }

    /// The session [`put`](Self::put) put into `root`, with nothing to undo,
    /// taken before the parts are.
    /// The folders are the program's and not the project's.
    ///
    /// It takes the place of the session there is. The groups of a file that
    /// are to join one go in by [`add_group`](Self::add_group), as others: the
    /// same file may be there already, and its stamps with it.
    pub fn take(root: &mut Group, folders: Folders) -> Result<Session, ProjectError> {
        let list = take_groups(root)?;
        let Selection {
            stamps,
            current,
            checked,
        } = take_value(root, SELECTION)?;
        if stamps.len() != list.len() {
            let problem = format!("is of {} groups, not of {}", stamps.len(), list.len());
            let place = format!("/project/{SELECTION}/groups");
            return Err(ProjectError::at(place, problem));
        }
        Places::of(&stamps)?.take(root)?;
        Ok(Session {
            groups: Groups {
                list,
                stamps,
                rev: fresh(),
            },
            current,
            selected: checked.into_iter().collect(),
            folders,
            undo: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use feffit::project::Attribute;
    use feffit::xasdata::XasGroup;

    use super::super::{Computed, Found, first, start};
    use super::*;
    use crate::project::{all_taken, reopened};

    fn group(label: &str) -> XasGroup {
        XasGroup::from_mu(label, vec![1.0, 2.0], vec![0.1, 0.2])
    }

    fn session(labels: &[&str]) -> Session {
        let mut s = Session::new();
        for label in labels {
            s.add_group(group(label));
        }
        s
    }

    fn saved(s: &Session) -> Group {
        let mut root = Group::default();
        s.put(&mut root).unwrap();
        root
    }

    fn inner<'a>(group: &'a mut Group, name: &str) -> &'a mut Group {
        match group.members.get_mut(name) {
            Some(Member::Group(inner)) => inner,
            other => panic!("{name}: {other:?}"),
        }
    }

    fn part<'a>(root: &'a mut Group, name: &str) -> &'a mut Group {
        inner(inner(root, "project"), name)
    }

    fn opened_with<T: Stored>(root: &Group, name: &str) -> Result<T, String> {
        let mut root = reopened(root);
        Session::take(&mut root, Folders::default()).map_err(|e| e.to_string())?;
        let part = take_value(&mut root, name).map_err(|e| e.to_string())?;
        all_taken(&root).unwrap();
        Ok(part)
    }

    fn opened(root: &Group) -> Result<Session, String> {
        let mut root = reopened(root);
        let s = Session::take(&mut root, Folders::default()).map_err(|e| e.to_string())?;
        all_taken(&root).unwrap();
        Ok(s)
    }

    #[derive(Default)]
    struct Results {
        run: Kept<Run>,
        not_run: Kept<Run>,
    }

    struct Run {
        inputs: Vec<Input>,
    }

    record! {
        struct Results: "NXcollection" { run, not_run }
    }

    record! {
        struct Run: "NXprocess" { inputs }
    }

    impl Computed for Run {
        fn used(&self) -> Vec<&Input> {
            self.inputs.iter().collect()
        }

        fn skipped(&self) -> Vec<&Input> {
            Vec::new()
        }
    }

    #[test]
    fn a_result_is_as_current_after_opening_as_it_was() {
        for (what, mark) in [
            ("nothing", None),
            ("name", None),
            ("change", Some("changed since the run: B")),
            ("removal", Some("removed since the run: B")),
            ("change and name", Some("changed since the run: B (now B2)")),
        ] {
            let mut s = session(&["A", "B", "C"]);
            let results = Results {
                run: Kept::new(Run {
                    inputs: s.groups.inputs(&[0, 1]),
                }),
                ..Results::default()
            };
            if what.contains("change") {
                s.change(1, |g| g.mu[0] = 0.5);
            }
            if what.contains("name") {
                s.rename(1, "B2".to_owned());
            }
            if what == "removal" {
                s.remove_group(1);
            }
            let marked = |results: &Results, s: &Session| {
                assert!(results.not_run.get(&s.groups).is_none());
                results.run.get(&s.groups).unwrap().1.mark()
            };
            assert_eq!(marked(&results, &s).as_deref(), mark, "{what}");

            let mut root = Group::default();
            put_value(&mut root, "results", &results).unwrap();
            s.put(&mut root).unwrap();
            let mut root = reopened(&root);
            let mut s = Session::take(&mut root, Folders::default()).unwrap();
            let results: Results = take_value(&mut root, "results").unwrap();
            assert_eq!(marked(&results, &s).as_deref(), mark, "{what}, opened");

            s.change(0, |g| g.mu[0] = 0.5);
            assert!(
                marked(&results, &s)
                    .unwrap()
                    .starts_with("changed since the run: A"),
                "{what}, opened and changed"
            );
        }
    }

    struct References {
        one: Input,
        gone: Input,
        each: Vec<Input>,
        none: Vec<Input>,
    }

    record! {
        struct References: "NXcollection" { one: flat, gone, each, none }
    }

    /// What an undamaged file refers to is taken, and what `damage` made of it
    /// refused.
    fn references(damage: impl FnOnce(&mut Group)) -> Result<Group, String> {
        let mut s = session(&["A", "B", "C"]);
        let [one, gone] = [1, 0].map(|i| s.groups.input(i));
        let each = s.groups.inputs(&[2, 0, 1]);
        s.remove_group(0);
        let references = References {
            one,
            gone,
            each,
            none: Vec::new(),
        };
        let mut root = Group::default();
        put_value(&mut root, "references", &references).unwrap();
        s.put(&mut root).unwrap();
        let put = part(&mut root, "references").clone();
        damage(part(&mut root, "references"));
        opened_with::<References>(&root, "references")?;
        Ok(put)
    }

    #[test]
    fn a_reference_says_where_its_group_is() {
        let put = references(|_| ()).unwrap();
        let group = |place: &str| match put.member(place) {
            Some(Member::Data(data)) => data.value.clone(),
            other => panic!("{place}: {other:?}"),
        };
        let unset = Attribute::Texts(vec![GROUP.to_owned()]);
        assert_eq!(group("group"), Value::Text("/g00001".to_owned()));
        assert!(put.member("gone/group").is_none());
        let gone = put.member("gone").unwrap().as_group().unwrap();
        assert_eq!(gone.attributes.get("unset"), Some(&unset));
        let each = ["/g00002", "", "/g00001"].map(str::to_owned).to_vec();
        assert_eq!(group("each/group"), Value::Texts(each));
        assert_eq!(group("none/group"), Value::Texts(Vec::new()));
    }

    #[test]
    fn a_reference_to_another_group_than_its_id_is_refused_with_its_place() {
        let texts = |texts: &[&str]| {
            let texts = texts.iter().map(|text| text.to_string()).collect();
            Member::from(Value::Texts(texts))
        };
        let text = |text: &str| Member::from(Value::Text(text.to_owned()));
        for (place, group, problem) in [
            (
                "/group",
                Some(text("/g00002")),
                "has \"/g00002\", and the id is of \"/g00001\"",
            ),
            ("/group", None, "is not there, nor said to be unset"),
            (
                "/gone/group",
                Some(text("/g00001")),
                "is there, and said to be unset",
            ),
            (
                "/each/group",
                Some(texts(&["/g00002", "/g00003", "/g00001"])),
                "has \"/g00003\", and the id is of no group",
            ),
            (
                "/each/group",
                Some(texts(&["/g00002", ""])),
                "has 2 places for 3 ids",
            ),
            ("/each/group", None, "is not there"),
        ] {
            let damaged = references(|part| {
                let (home, name) = place.rsplit_once('/').unwrap();
                let home = match home.trim_start_matches('/') {
                    "" => part,
                    home => inner(part, home),
                };
                match group {
                    Some(group) => home.members.insert(name.to_owned(), group),
                    None => home.members.remove(name),
                };
            });
            let problem = format!("/project/references{place}: {problem}");
            assert_eq!(damaged.unwrap_err(), problem);
        }
    }

    #[test]
    fn a_session_is_opened_with_its_groups_and_nothing_to_undo() {
        let none = opened(&saved(&Session::new())).unwrap();
        assert_eq!((none.groups.len(), none.current), (0, None));

        let mut s = session(&["A", "B", "C"]);
        s.set_selected(1, false);
        s.current = Some(1);
        s.edit(0, group("A"));
        assert!(s.can_undo(0));
        let mut root = reopened(&saved(&s));
        let folders = Folders {
            data_dir: Some(PathBuf::from("here")),
            ..Folders::default()
        };
        let again = Session::take(&mut root, folders).unwrap();
        let labels: Vec<&str> = again.groups.iter().map(|g| g.label.as_str()).collect();
        assert_eq!(labels, ["A", "B", "C"]);
        assert_eq!((again.current, again.checked()), (Some(1), vec![0, 2]));
        assert_eq!(again.folders.data_dir, Some(PathBuf::from("here")));
        assert!(!again.can_undo(0));
        for i in 0..3 {
            assert_eq!(again.groups.find(s.groups.stamp(i)), Found::Same(i));
        }

        s.clear_selected();
        assert!(opened(&saved(&s)).unwrap().checked().is_empty());
    }

    #[test]
    fn a_file_added_twice_gives_other_groups_each_time() {
        let file = saved(&session(&["A", "B"]));
        let mut s = opened(&file).unwrap();
        let first = s.groups.inputs(&[0, 1]);
        for _ in 0..2 {
            for group in take_groups(&mut reopened(&file)).unwrap() {
                s.add_group(group);
            }
        }
        let ids: HashSet<u64> = (0..6).map(|i| s.groups.stamp(i).id()).collect();
        assert_eq!(ids.len(), 6);
        s.remove_group(0);
        assert_eq!(s.groups.place_of(&first[0]), None);
        assert_eq!(s.groups.place_of(&first[1]), Some(0));
    }

    #[test]
    fn a_selection_that_is_not_of_the_groups_is_refused_with_its_place() {
        let refused = |field: &str, value: Member| {
            let mut root = saved(&session(&["A", "B"]));
            let selection = part(&mut root, SELECTION);
            let (group, field) = match field.split_once('/') {
                Some((group, field)) => (inner(selection, group), field),
                None => (selection, field),
            };
            group.members.insert(field.to_owned(), value);
            opened(&root).err().expect(field)
        };
        let places = |places: &[i64]| places.to_vec().store().unwrap();
        for (field, value, problem) in [
            ("groups/id", places(&[7, 7]), "has the group at 2 twice"),
            ("groups/revision", places(&[7]), "has 1 rows, and group 2"),
            (
                "groups/name_revision",
                places(&[7, -7]),
                "is -7, out of the range of what it stands for",
            ),
            ("current", 3_i64.store().unwrap(), "is 3, of 2 groups"),
            (
                "current",
                0_i64.store().unwrap(),
                "is 0, and a place in a list is counted from 1",
            ),
            ("checked", places(&[1, 3]), "has 3, of 2 groups"),
            (
                "checked",
                places(&[2, 1]),
                "is not in the order of the groups, each once",
            ),
            (
                "checked",
                places(&[1, 1]),
                "is not in the order of the groups, each once",
            ),
        ] {
            let place = format!("/project/{SELECTION}/{field}");
            assert_eq!(refused(field, value), format!("{place}: {problem}"));
        }
        let mut root = saved(&session(&["A", "B"]));
        root.members.remove("g00002");
        assert_eq!(
            opened(&root).err().unwrap(),
            "/project/selection/groups: is of 2 groups, not of 1"
        );
    }

    #[test]
    fn the_numbers_of_two_runs_do_not_meet() {
        let (one, other) = (first(), first());
        assert!(one.abs_diff(other) > 1 << 32, "{one} {other}");
        assert!([one, other].iter().all(|n| (1..=1 << 62).contains(n)));
    }

    #[test]
    fn a_number_of_a_run_is_a_whole_number_of_a_project() {
        const COUNTED: u64 = (1 << 62) - 1;
        for random in [0, u64::MAX] {
            assert!(start(random) > 0);
            assert!(i64::try_from(start(random) + COUNTED).is_ok(), "{random}");
        }
    }
}
