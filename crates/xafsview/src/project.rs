//! What a project file holds beside the spectra: the parts of the program, each
//! a member of the one group `project`.

use std::fmt::Display;

use feffit::project::{Group, Member, ProjectError, Stored, put, take};
use feffit::xasdata::process::peakfit::PeakSpace;

use crate::limit::Limit;
use crate::work::Work;

#[cfg(test)]
pub(crate) mod stage;

const PROJECT: &str = "project";

/// The attribute of the root that names the parts that could not be stored.
pub const WITHOUT: &str = "without";

/// A part of the program, such as a window, that a project file keeps.
///
/// [`saved`](Self::saved) and [`restore`](Self::restore) take the part and its
/// saved form apart by patterns without `..`: a new field does not compile
/// until it is decided whether the file has it.
pub trait Part: Work {
    /// Its name in the group of the parts.
    const PLACE: &'static str;

    /// What the file has of it.
    type Saved: Stored;

    fn saved(&self) -> Self::Saved;

    /// Makes it as it was when `saved` was made. What the file does not have,
    /// such as a job, a preview or a message, is as in a program just started,
    /// whatever was there.
    fn restore(&mut self, saved: Self::Saved);
}

#[cfg(test)]
pub fn put_part<P: Part>(root: &mut Group, part: &P) -> Result<(), ProjectError> {
    put_value(root, P::PLACE, &part.saved())
}

/// The saved form of a part. It is restored only once every part is taken, so
/// that a file refused changes nothing.
#[cfg(test)]
pub fn take_part<P: Part>(root: &mut Group) -> Result<P::Saved, ProjectError> {
    take_value(root, P::PLACE)
}

/// Puts `value` into the group of the parts, as its member `name`.
pub fn put_value<T: Stored>(root: &mut Group, name: &str, value: &T) -> Result<(), ProjectError> {
    let project = (root.members.entry(PROJECT.to_owned()))
        .or_insert_with(|| Group::of_class("NXentry").into());
    let Member::Group(project) = project else {
        return Err(ProjectError::at(format!("/{PROJECT}"), "is no group"));
    };
    put(project, name, value).map_err(|e| e.inside(PROJECT))
}

/// Takes what [`put_value`] put out of `root`.
pub fn take_value<T: Stored>(root: &mut Group, name: &str) -> Result<T, ProjectError> {
    let taken = match parts(root) {
        Some(project) => take(project, name),
        None => take(&mut Group::default(), name),
    };
    taken.map_err(|e| e.inside(PROJECT))
}

/// Of a setting that takes the flattened spectra where it is on, the form it
/// takes, which the file has as a word.
pub struct Normalized(pub bool);

impl Stored for Normalized {
    fn store(&self) -> Result<Member, ProjectError> {
        let form = if self.0 {
            PeakSpace::Flat
        } else {
            PeakSpace::Norm
        };
        form.store()
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        Ok(Normalized(PeakSpace::read(member)? == PeakSpace::Flat))
    }
}

/// The group of the parts.
fn parts(root: &mut Group) -> Option<&mut Group> {
    match root.members.get_mut(PROJECT) {
        Some(Member::Group(project)) => Some(project),
        _ => None,
    }
}

/// Does `to` to every group within the parts that has a member `name`.
pub fn each_with(
    name: &str,
    root: &mut Group,
    to: &mut impl FnMut(&mut Group) -> Result<(), ProjectError>,
) -> Result<(), ProjectError> {
    let Some(project) = parts(root) else {
        return Ok(());
    };
    each_within(name, project, to).map_err(|e| e.inside(PROJECT))
}

fn each_within(
    name: &str,
    group: &mut Group,
    to: &mut impl FnMut(&mut Group) -> Result<(), ProjectError>,
) -> Result<(), ProjectError> {
    for (place, member) in &mut group.members {
        if let Member::Group(inner) = member {
            each_within(name, inner, to).map_err(|e| e.inside(place))?;
        }
    }
    if group.members.contains_key(name) {
        to(group)?;
    }
    Ok(())
}

/// [`take_value`], unless `name` is one of those the file is `without`, which it
/// is then taken from.
pub fn take_unless<T: Stored>(
    without: &mut Vec<String>,
    root: &mut Group,
    name: &str,
) -> Result<Option<T>, ProjectError> {
    let Some(at) = without.iter().position(|gone| gone == name) else {
        return take_value(root, name).map(Some);
    };
    without.remove(at);
    match parts(root) {
        Some(project) if project.members.contains_key(name) => {
            let place = format!("/{PROJECT}/{name}");
            let problem = format!("is there, and named in /@{WITHOUT}");
            Err(ProjectError::at(place, problem))
        }
        _ => Ok(None),
    }
}

/// That the field `limit` is of can have the `value` found at `place`.
pub fn within<T: PartialOrd + Display>(
    limit: &Limit<T>,
    value: &T,
    place: &str,
) -> Result<(), ProjectError> {
    if limit.range.contains(value) {
        return Ok(());
    }
    let (from, to) = (limit.range.start(), limit.range.end());
    let problem = format!("is {value}, outside {from} to {to}");
    Err(ProjectError::at(place, problem))
}

/// That nothing is left in `root` once every part is taken. Whatever is left
/// would be lost, unsaid, when the project is saved again.
pub fn all_taken(root: &Group) -> Result<(), ProjectError> {
    let unknown = |place: String| Err(ProjectError::at(place, "is not known to this program"));
    if let Some(name) = root.attributes.keys().next() {
        return unknown(format!("/@{name}"));
    }
    for (name, member) in &root.members {
        match member {
            Member::Group(project) if name == PROJECT => {
                if let Some(name) = project.members.keys().next() {
                    return unknown(format!("/{PROJECT}/{name}"));
                }
                if project.attributes != Group::of_class("NXentry").attributes {
                    return unknown(format!("/{PROJECT}@"));
                }
            }
            _ => return unknown(format!("/{name}")),
        }
    }
    Ok(())
}

/// `root` as the file it is saved to gives it back.
#[cfg(test)]
pub(crate) fn reopened(root: &Group) -> Group {
    let file = std::env::temp_dir().join(format!(
        "xafsview-project-{}-{}.h5",
        std::process::id(),
        crate::session::fresh()
    ));
    feffit::project::save(&file, root, "xafsview", "test", None).unwrap();
    let root = feffit::project::open(&file);
    std::fs::remove_file(&file).unwrap();
    root.unwrap().0
}

/// `part` saved to a file and `into` made of it, after which it must save the
/// same.
#[cfg(test)]
pub(crate) fn restored<P: Part>(part: &P, into: &mut P) {
    let mut root = Group::default();
    put_part(&mut root, part).unwrap();
    let mut opened = reopened(&root);
    into.restore(take_part::<P>(&mut opened).unwrap());
    all_taken(&opened).unwrap();

    let mut again = Group::default();
    put_part(&mut again, into).unwrap();
    // As text, where a NaN is the same as another.
    assert_eq!(format!("{again:#?}"), format!("{root:#?}"));
}

/// Why `part` is refused once `damage` is done to its group in the file.
#[cfg(test)]
pub(crate) fn refused<P: Part>(part: &P, damage: impl FnOnce(&mut Group)) -> String {
    let mut root = Group::default();
    put_part(&mut root, part).unwrap();
    let Some(Member::Group(project)) = root.members.get_mut(PROJECT) else {
        panic!("no group of the parts");
    };
    let Some(Member::Group(group)) = project.members.get_mut(P::PLACE) else {
        panic!("the part is no group");
    };
    damage(group);
    match take_part::<P>(&mut reopened(&root)) {
        Ok(_) => panic!("not refused"),
        Err(e) => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Groups;
    use crate::work::Made;

    /// A window with a setting, a result and a job.
    #[derive(Default)]
    struct Window {
        setting: String,
        result: Option<f64>,
        job: Option<u8>,
    }

    #[derive(Debug)]
    struct Saved {
        setting: String,
        result: Option<f64>,
    }

    feffit::record! {
        struct Saved: "NXcollection" { setting, result }
    }

    impl Work for Window {
        fn work(&self, _: &Groups) -> Vec<Made> {
            Vec::new()
        }
    }

    impl Part for Window {
        const PLACE: &'static str = "window";
        type Saved = Saved;

        fn saved(&self) -> Saved {
            let Window {
                setting,
                result,
                job: _,
            } = self;
            Saved {
                setting: setting.clone(),
                result: *result,
            }
        }

        fn restore(&mut self, saved: Saved) {
            let Saved { setting, result } = saved;
            *self = Window {
                setting,
                result,
                job: None,
            };
        }
    }

    #[test]
    fn a_part_comes_back_without_what_it_did_not_save() {
        for result in [None, Some(f64::NAN)] {
            let part = Window {
                setting: "a/b".to_owned(),
                result,
                job: Some(1),
            };
            let mut into = Window {
                setting: "old".to_owned(),
                result: Some(1.0),
                job: Some(2),
            };
            restored(&part, &mut into);
            assert_eq!((into.setting.as_str(), into.job), ("a/b", None));
        }
    }

    #[test]
    fn a_part_that_is_not_as_it_was_saved_is_refused_with_its_place() {
        let part = Window::default();
        let gone = |group: &mut Group| {
            group.members.remove("setting");
        };
        assert_eq!(
            refused(&part, gone),
            "/project/window/setting: is not there"
        );
        for mut root in [Group::default(), {
            let mut root = Group::default();
            put_value(&mut root, "other", &1.5).unwrap();
            root
        }] {
            assert_eq!(
                take_part::<Window>(&mut root).unwrap_err().to_string(),
                "/project/window: is not there"
            );
        }
    }

    #[test]
    fn a_part_nobody_took_is_told_and_not_lost() {
        let mut root = Group::default();
        put_value(&mut root, "one", &1.5).unwrap();
        put_value(&mut root, "two", &2.5).unwrap();
        assert!(put_value(&mut root, "two", &2.5).is_err());
        assert_eq!(take_value::<f64>(&mut root, "one").unwrap(), 1.5);
        assert_eq!(
            all_taken(&root).unwrap_err().to_string(),
            "/project/two: is not known to this program"
        );
        assert_eq!(take_value::<f64>(&mut root, "two").unwrap(), 2.5);
        all_taken(&root).unwrap();
        put(&mut root, "later", &true).unwrap();
        assert_eq!(
            all_taken(&root).unwrap_err().to_string(),
            "/later: is not known to this program"
        );
    }
}
