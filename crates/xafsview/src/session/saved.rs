//! The session in a project file. The file has the [`Stamp`] of each group and
//! of each group a result was computed from as it is, so what became of a
//! result's groups is told from the stamps alone, before the project is saved
//! and after it is opened.

use std::collections::HashSet;

use feffit::project::{
    Field, Group, Member, PlaceInList, ProjectError, Stored, Tag, put_groups, record, take_groups,
};
use feffit::xasdata::Folders;

use super::{Groups, Held, Holding, Input, Kept, Session, Stamp, fresh};
use crate::project::{put_value, take_value};

/// As its three numbers.
impl Stored for Stamp {
    fn store(&self) -> Result<Member, ProjectError> {
        let Stamp { id, rev, name } = self;
        format!("{id} {rev} {name}").store()
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let text = String::read(member)?;
        let numbers: Result<Vec<u64>, _> = text.split(' ').map(str::parse).collect();
        match numbers.as_deref() {
            Ok(&[id, rev, name]) => Ok(Stamp { id, rev, name }),
            _ => {
                let problem = format!("is {text:?}, not three whole numbers");
                Err(ProjectError::at("", problem))
            }
        }
    }
}

record! {
    struct Input: "NXcollection" { stamp, label }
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
        Stamps(of.clone()).put("stamps", &[], &mut group)?;
        Ok(group.into())
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let group = member.as_group()?;
        let Stamps(of) = Field::take("stamps", group)?;
        Ok(Holding {
            value: Field::take("value", group)?,
            of,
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
    stamps: Stamps,
    current: Option<usize>,
    checked: Vec<usize>,
}

struct Stamps(Vec<Stamp>);

record! {
    struct Selection: "NXparameters" { stamps, current: place, checked: place } with of_its_groups
}

impl Stored for Stamps {
    fn store(&self) -> Result<Member, ProjectError> {
        let mut texts = Vec::new();
        for stamp in &self.0 {
            texts.push(String::read(&stamp.store()?)?);
        }
        texts.store()
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let texts = Vec::<String>::read(member)?;
        let stamps = texts.iter().map(|text| Stamp::read(&text.store()?));
        stamps.collect::<Result<_, _>>().map(Self)
    }
}

fn of_its_groups(selection: &Selection, _: &mut Group) -> Result<(), ProjectError> {
    let Selection {
        stamps: Stamps(stamps),
        current,
        checked,
    } = selection;
    let mut seen = HashSet::new();
    if let Some(i) = stamps.iter().position(|stamp| !seen.insert(stamp.id)) {
        let problem = format!("has the group at {} twice", PlaceInList(i));
        return Err(ProjectError::at("/stamps", problem));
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
    Ok(())
}

const SELECTION: &str = "selection";

impl Session {
    /// Puts the groups into `root`, for a project file, with their stamps and
    /// which of them are current and checked.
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
        let selection = Selection {
            stamps: Stamps(stamps.clone()),
            current: *current,
            checked: self.checked(),
        };
        put_value(root, SELECTION, &selection)
    }

    /// The session [`put`](Self::put) put into `root`, with nothing to undo.
    /// The folders are the program's and not the project's.
    ///
    /// It takes the place of the session there is. The groups of a file that
    /// are to join one go in by [`add_group`](Self::add_group), as others: the
    /// same file may be there already, and its stamps with it.
    pub fn take(root: &mut Group, folders: Folders) -> Result<Session, ProjectError> {
        let list = take_groups(root)?;
        let Selection {
            stamps: Stamps(stamps),
            current,
            checked,
        } = take_value(root, SELECTION)?;
        if stamps.len() != list.len() {
            let problem = format!("is of {} groups, not of {}", stamps.len(), list.len());
            let place = format!("/project/{SELECTION}/stamps");
            return Err(ProjectError::at(place, problem));
        }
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

            let mut root = saved(&s);
            put_value(&mut root, "results", &results).unwrap();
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
            let Some(Member::Group(project)) = root.members.get_mut("project") else {
                panic!("no parts");
            };
            let Some(Member::Group(selection)) = project.members.get_mut(SELECTION) else {
                panic!("no selection");
            };
            selection.members.insert(field.to_owned(), value);
            opened(&root).err().expect(field)
        };
        let stamps = |texts: &[&str]| {
            let texts: Vec<String> = texts.iter().map(|text| text.to_string()).collect();
            texts.store().unwrap()
        };
        let places = |places: &[i64]| places.to_vec().store().unwrap();
        for (field, value, problem) in [
            (
                "stamps",
                stamps(&["1 2 3", "1 4 5"]),
                "has the group at 2 twice",
            ),
            (
                "stamps",
                stamps(&["1 2 3", "2 4"]),
                "is \"2 4\", not three whole numbers",
            ),
            (
                "stamps",
                stamps(&["1 2 3", "02 4 5"]),
                "is not as this program writes it",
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
            "/project/selection/stamps: is of 2 groups, not of 1"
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
