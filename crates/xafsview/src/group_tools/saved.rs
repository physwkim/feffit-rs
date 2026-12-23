//! Picked and marked groups in a project file: each by its
//! [`Stamp::id`](crate::session::Stamp::id), which the group opened from the
//! same file has too.

use feffit::project::{Field, Group, Member, ProjectError, Stored};

use super::{Marks, Pick};

impl Field for Pick {
    fn put(&self, name: &str, units: Option<&str>, group: &mut Group) -> Result<(), ProjectError> {
        self.0.put(name, units, group)
    }

    fn take(name: &str, group: &Group) -> Result<Self, ProjectError> {
        Field::take(name, group).map(Self)
    }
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
