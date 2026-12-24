//! Picked and marked groups in a project file, by their
//! [`Stamp::id`](crate::session::Stamp::id), which the groups opened from the
//! same file have too. What was said, with the settings it was said for.

use feffit::project::{Field, Group, Member, ProjectError, Stored, Tag};

use super::{KeptE0Note, Marks, Pick, Said, Saying};

/// Whichever state it is in.
#[derive(Clone)]
struct OfGroup {
    id: u64,
}

feffit::record! {
    struct OfGroup: "NXcollection" in columns { id: number }
}

impl Field for Pick {
    fn put(&self, name: &str, attributes: &[Tag], group: &mut Group) -> Result<(), ProjectError> {
        let of = self.0.map(|id| OfGroup { id });
        of.put(name, attributes, group)
    }

    fn take(name: &str, group: &Group) -> Result<Self, ProjectError> {
        let of: Option<OfGroup> = Field::take(name, group)?;
        Ok(Self(of.map(|OfGroup { id }| id)))
    }
}

feffit::record! {
    struct KeptE0Note: "NXcollection" in columns { of: flat, line }
}

impl Stored for Marks {
    fn store(&self) -> Result<Member, ProjectError> {
        let mut ids: Vec<u64> = self.0.iter().copied().collect();
        ids.sort_unstable();
        let of = ids.into_iter().map(|id| OfGroup { id });
        of.collect::<Vec<_>>().store()
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let of = Vec::<OfGroup>::read(member)?;
        Ok(Self(of.into_iter().map(|OfGroup { id }| id).collect()))
    }
}

impl<S: Field, T: Field> Stored for Saying<S, T> {
    fn store(&self) -> Result<Member, ProjectError> {
        let Saying { with, said } = self;
        let mut group = Group::of_class("NXcollection");
        with.put("settings", &[], &mut group)?;
        said.put("result", &[], &mut group)?;
        Ok(group.into())
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let group = member.as_group()?;
        Ok(Saying {
            with: Field::take("settings", group)?,
            said: Field::take("result", group)?,
        })
    }
}

impl<S, T> Said<S, T> {
    pub fn settings(&self) -> Option<&S> {
        self.0.as_ref().map(|saying| &saying.with)
    }
}

impl<S: Field, T: Field> Field for Said<S, T> {
    fn put(&self, name: &str, attributes: &[Tag], group: &mut Group) -> Result<(), ProjectError> {
        self.0.put(name, attributes, group)
    }

    fn take(name: &str, group: &Group) -> Result<Self, ProjectError> {
        Field::take(name, group).map(Self)
    }
}

#[cfg(test)]
mod tests {
    use feffit::project::{Value, put, take};

    use super::*;
    use crate::project::reopened;
    use crate::session::Groups;

    struct Picked {
        one: Pick,
        none: Pick,
        some: Marks,
        nothing: Marks,
    }

    feffit::record! {
        struct Picked: "NXcollection" { one, none, some, nothing }
    }

    #[test]
    fn a_pick_and_the_marks_are_of_the_same_groups_once_opened() {
        let group = |label| feffit::xasdata::XasGroup::from_mu(label, vec![1.0], vec![0.1]);
        let groups = Groups::from(vec![group("A"), group("B"), group("C")]);
        let mut root = Group::default();
        let picked = Picked {
            one: Pick::of(&groups, Some(1)),
            none: Pick::default(),
            some: Marks::of(&groups, [2, 0]),
            nothing: Marks::default(),
        };
        put(&mut root, "picked", &picked).unwrap();
        let picked: Picked = take(&mut reopened(&root), "picked").unwrap();
        assert_eq!(picked.one.at(&groups), Some(1));
        assert_eq!(picked.none, Pick::default());
        assert_eq!(picked.some.places(&groups), [0, 2]);
        assert_eq!(picked.nothing, Marks::default());
    }

    struct Sayings {
        value: Said<String, f64>,
        none: Said<String, f64>,
        without: Said<Option<f64>, Option<f64>>,
    }

    feffit::record! {
        struct Sayings: "NXcollection" { value, none, without }
    }

    fn sayings() -> Sayings {
        Sayings {
            value: Said::new("settings".to_owned(), 1.5),
            none: Said::default(),
            without: Said::new(None, None),
        }
    }

    #[test]
    fn what_was_said_is_said_for_the_same_settings_once_opened() {
        let mut root = Group::default();
        put(&mut root, "sayings", &sayings()).unwrap();
        let Sayings {
            value,
            none,
            without,
        } = take(&mut reopened(&root), "sayings").unwrap();
        assert_eq!(value.get(&"settings".to_owned()), Some(&1.5));
        assert_eq!(value.get(&"others".to_owned()), None);
        assert!(none.0.is_none());
        assert_eq!(without.get(&None), Some(&None));
        assert_eq!(without.get(&Some(1.0)), None);
    }

    #[test]
    fn a_saying_without_its_settings_or_what_was_said_is_refused_with_its_place() {
        for gone in ["settings", "result"] {
            let mut root = Group::default();
            put(&mut root, "sayings", &sayings()).unwrap();
            let Some(Member::Group(group)) = root.members.get_mut("sayings") else {
                panic!("no sayings");
            };
            let Some(Member::Group(value)) = group.members.get_mut("value") else {
                panic!("no value");
            };
            value.members.remove(gone).unwrap();
            assert_eq!(
                (take::<Sayings>(&mut root, "sayings").err().unwrap()).to_string(),
                format!("/sayings/value/{gone}: is not there")
            );
        }
    }

    #[test]
    fn a_mark_that_is_no_number_or_there_twice_is_refused() {
        let marks = |ids: Value| {
            let mut marks = Group::of_class("NXcollection");
            marks.members.insert("id".to_owned(), ids.into());
            let mut root = Group::default();
            root.members.insert("marks".to_owned(), marks.into());
            take::<Marks>(&mut root, "marks").map_err(|e| e.to_string())
        };
        assert!(marks(Value::Wholes(vec![7, 9])).is_ok());
        for (ids, problem) in [
            (
                Value::Wholes(vec![7, -1]),
                "is -1, out of the range of what it stands for",
            ),
            (
                Value::Wholes(vec![7, 7]),
                "is not as this program writes it",
            ),
            (
                Value::Whole(7),
                "is a whole number, not a list of whole numbers",
            ),
        ] {
            let problem = format!("/marks/id: {problem}");
            assert_eq!(marks(ids).unwrap_err(), problem);
        }
    }
}
