//! Picked and marked groups in a project file: each by its
//! [`Stamp::id`](crate::session::Stamp::id), which the group opened from the
//! same file has too. What was said, with the settings it was said for.

use feffit::project::{Field, Group, Member, ProjectError, Stored, Tag};

use super::{KeptE0Note, Marks, Pick, Said, Saying};

impl Field for Pick {
    fn put(&self, name: &str, attributes: &[Tag], group: &mut Group) -> Result<(), ProjectError> {
        self.0.put(name, attributes, group)
    }

    fn take(name: &str, group: &Group) -> Result<Self, ProjectError> {
        Field::take(name, group).map(Self)
    }
}

feffit::record! {
    struct KeptE0Note: "NXcollection" { of, line }
}

impl Stored for Marks {
    fn store(&self) -> Result<Member, ProjectError> {
        let mut ids: Vec<u64> = self.0.iter().copied().collect();
        ids.sort_unstable();
        let ids: Vec<String> = ids.iter().map(u64::to_string).collect();
        ids.store()
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let ids = Vec::<String>::read(member)?;
        let ids = ids.iter().map(|id| u64::read(&id.store()?));
        ids.collect::<Result<_, _>>().map(Self)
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
    use feffit::project::{put, take};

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
        let marks = |ids: &[&str]| {
            let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
            let mut root = Group::default();
            put(&mut root, "marks", &ids).unwrap();
            take::<Marks>(&mut root, "marks").map_err(|e| e.to_string())
        };
        assert!(marks(&["7", "9"]).is_ok());
        assert_eq!(
            marks(&["7", "x"]).unwrap_err(),
            "/marks: is \"x\", not a whole number"
        );
        assert_eq!(
            marks(&["7", "7"]).unwrap_err(),
            "/marks: is not as this program writes it"
        );
    }
}
