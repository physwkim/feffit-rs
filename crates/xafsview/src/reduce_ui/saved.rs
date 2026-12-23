//! What a project file has of the Autobk tab: the settings are in each group.

use feffit::project::{Group, ProjectError};
use feffit::record;

use super::{ReductionUi, TheoryStd};
use crate::project::Part;

record! {
    struct TheoryStd: "NXcollection" { name }
    "chi_k": "NXdata" { k in "1/angstrom", chi }
    with drawn
}

fn drawn(_: &TheoryStd, group: &mut Group) -> Result<(), ProjectError> {
    group.check_length("chi_k/chi", "chi_k/k")?;
    group.plot("chi_k", "chi_k/k", &["chi"]);
    Ok(())
}

/// What a project keeps of [`ReductionUi`].
pub struct Standard {
    theory: Option<TheoryStd>,
}

record! {
    struct Standard: "NXcollection" { theory }
}

impl Part for ReductionUi {
    const PLACE: &'static str = "autobk";
    type Saved = Standard;

    fn saved(&self) -> Standard {
        let ReductionUi {
            e0_auto: _,
            e0: _,
            step_auto: _,
            step: _,
            rbkg: _,
            spl_kmin: _,
            spl_kmax: _,
            spl_kweight: _,
            spl_dk: _,
            spl_window: _,
            kweight: _,
            kmin: _,
            kmax: _,
            dk: _,
            window: _,
            rmin: _,
            rmax: _,
            dr: _,
            rwindow: _,
            clamp_lo: _,
            clamp_hi: _,
            nclamp: _,
            graph: _,
            show_range: _,
            pre_norm_auto: _,
            pre1: _,
            pre2: _,
            norm1: _,
            norm2: _,
            nnorm: _,
            theory,
            typed_output: _,
            followed: _,
            e0_note: _,
            loaded: _,
            edit: _,
        } = self;
        Standard {
            theory: theory.clone(),
        }
    }

    /// The other fields are then to take the settings of the current group
    /// ([`follow_group`](Self::follow_group)): the standard is no edit of them.
    fn restore(&mut self, saved: Standard) {
        let Standard { theory } = saved;
        *self = ReductionUi {
            theory,
            ..ReductionUi::default()
        };
        self.loaded = self.reduce_params();
    }
}

#[cfg(test)]
mod tests {
    use feffit::project::{Data, Member, Value};
    use feffit::xasdata::XasGroup;

    use super::super::tests::edited;
    use super::*;
    use crate::group_tools::Pick;
    use crate::project::{refused, restored};
    use crate::session::Groups;

    #[test]
    fn a_standard_comes_back_and_no_other_field_does() {
        let plain = ReductionUi::default().reduce_params();
        for from in [ReductionUi::default(), edited()] {
            let mut into = edited();
            into.theory = None;
            restored(&from, &mut into);
            let name = |ui: &ReductionUi| ui.theory.as_ref().map(|t| t.name.clone());
            assert_eq!(name(&into), name(&from));
            let mut wanted = plain.clone();
            wanted.autobk.k_std = from.autobk_params().k_std;
            wanted.autobk.chi_std = from.autobk_params().chi_std;
            assert_eq!(into.reduce_params(), wanted);
        }
    }

    #[test]
    fn after_opening_the_fields_show_the_current_group() {
        let with = edited().reduce_params();
        let mut without = with.clone();
        (without.autobk.k_std, without.autobk.chi_std) = (None, None);
        let groups = Groups::from(vec![XasGroup::default()]);
        for (own, standard) in [
            (Some(with), Some("feff.chi")),
            (Some(without), None),
            (None, Some("feff.chi")),
        ] {
            let group = XasGroup {
                reduced_with: own.clone(),
                ..XasGroup::default()
            };
            let mut ui = edited();
            restored(&edited(), &mut ui);
            ui.follow_group(Some((Pick::of(&groups, Some(0)), &group)));
            assert_eq!(ui.theory.as_ref().map(|t| t.name.as_str()), standard);
            if let Some(own) = own {
                assert_eq!(ui.reduce_params(), own);
            }
        }
    }

    #[test]
    fn a_standard_with_a_point_missing_is_refused_with_its_place() {
        let told = refused(&edited(), |tab| {
            let mut home = tab;
            for section in ["theory", "chi_k"] {
                let Some(Member::Group(group)) = home.members.get_mut(section) else {
                    panic!("no {section}");
                };
                home = group;
            }
            let chi = Data::from(Value::Reals(vec![0.0, 0.01]));
            home.members.insert("chi".to_owned(), Member::Data(chi));
        });
        assert_eq!(
            told,
            "/project/autobk/theory/chi_k/chi: has 2 points and chi_k/k 3"
        );
    }
}
