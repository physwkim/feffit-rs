//! The MBACK window in a project file: its fields and the last result.

use feffit::project::{Group, ProjectError, record};

use super::{EdgeSel, MbackResult, MbackSettings, MbackWindow, Z};
use crate::group_tools::{Pick, Said};
use crate::project::{Part, within};
use crate::session::Kept;

record! {
    enum EdgeSel { K = "K", L1 = "L1", L2 = "L2", L3 = "L3" }
}

record! {
    struct MbackSettings: "NXparameters" { spectrum, z, edge } with an_element
}

fn an_element(settings: &MbackSettings, _: &mut Group) -> Result<(), ProjectError> {
    settings.z.map_or(Ok(()), |z| within(&Z, &z, "/z"))
}

record! {
    struct MbackResult: "NXprocess" {
        settings,
        edge_step,
        edge_step_poly as "polynomial_edge_step",
    } "curves": "NXdata" {
        energy in "eV",
        norm as "mback",
        poly as "polynomial",
    } with curves_over_the_energies
}

fn curves_over_the_energies(_: &MbackResult, group: &mut Group) -> Result<(), ProjectError> {
    group.check_length("curves/mback", "curves/energy")?;
    group.check_length("curves/polynomial", "curves/energy")?;
    group.plot("curves", "curves/energy", &["mback", "polynomial"]);
    Ok(())
}

pub struct MbackSaved {
    target: Pick,
    z: Option<u16>,
    edge: Option<EdgeSel>,
    given: bool,
    result: Kept<MbackResult>,
}

record! {
    struct MbackSaved: "NXcollection" {
        target as "spectrum",
        z,
        edge,
        given as "set_by_hand",
        result,
    } with an_element_picked
}

fn an_element_picked(window: &MbackSaved, _: &mut Group) -> Result<(), ProjectError> {
    window.z.map_or(Ok(()), |z| within(&Z, &z, "/z"))
}

impl Part for MbackWindow {
    const PLACE: &'static str = "mback";
    type Saved = MbackSaved;

    fn saved(&self) -> MbackSaved {
        let MbackWindow {
            open: _,
            db: _,
            plot: _,
            target,
            z,
            edge,
            given,
            result,
            failed: _,
            dirty: _,
            drawn: _,
        } = self;
        MbackSaved {
            target: *target,
            z: *z,
            edge: *edge,
            given: *given,
            result: result.clone(),
        }
    }

    fn restore(&mut self, saved: MbackSaved) {
        let MbackWindow {
            open: _,
            db: _,
            plot: _,
            target,
            z,
            edge,
            given,
            result,
            failed,
            dirty,
            drawn: _,
        } = self;
        MbackSaved {
            target: *target,
            z: *z,
            edge: *edge,
            given: *given,
            result: *result,
        } = saved;
        *failed = Said::default();
        *dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui;
    use eframe::egui_wgpu::RenderState;
    use feffit::project::Stored;
    use feffit::xasdata::{ReduceParams, XasGroup, normalize};

    use super::*;
    use crate::project::refused;
    use crate::project::stage::{FATES, Screen, Shown, Stage, damaged, is_marked, opened, screen};
    use crate::session::Session;

    impl Shown for MbackWindow {
        fn started(render_state: &RenderState) -> Self {
            let mut window = MbackWindow::new(render_state);
            window.open = true;
            window
        }

        fn shown(&mut self, ui: &mut egui::Ui, session: &Session) {
            self.show(ui.ctx(), &session.groups);
        }
    }

    /// Two spectra at the edge of iron, the second not normalized.
    fn session() -> Session {
        let energy: Vec<f64> = (0..300).map(|i| 6900.0 + 3.0 * f64::from(i)).collect();
        let edge = |e: &f64| 0.2 + 1.0 / (1.0 + (-(e - 7112.0) / 2.0).exp());
        let mu: Vec<f64> = energy.iter().map(edge).collect();
        let mut session = Session::new();
        let mut group = XasGroup::from_mu("foil", energy, mu);
        let raw = XasGroup {
            label: "raw".to_owned(),
            ..group.clone()
        };
        normalize(&mut group, &ReduceParams::default().pre).unwrap();
        session.add_group(group);
        session.add_group(raw);
        session
    }

    fn call(h: &mut Screen<MbackWindow>, args: serde_json::Value) -> Result<String, String> {
        let Stage { window, session } = h.state_mut();
        window.apply_mcp(&session.groups, &serde_json::from_value(args).unwrap())
    }

    #[test]
    fn a_window_opens_as_it_was_saved() {
        opened(&mut screen::<MbackWindow>(Session::new()));

        let as_guessed = FATES.map(|fate| ("foil", None, fate));
        let others = [("raw", None, FATES[0]), ("foil", Some(26), FATES[0])];
        for (spectrum, z, (mark, happens)) in as_guessed.into_iter().chain(others) {
            let mut h = screen::<MbackWindow>(session());
            let args = serde_json::json!({ "spectrum": spectrum, "z": z });
            call(&mut h, args).unwrap();
            happens(&mut h.state_mut().session, 0);
            let mut other = opened(&mut h);
            is_marked(&other, mark, spectrum);
            let told = |h| call(h, serde_json::json!({ "run": false }));
            assert_eq!(told(&mut other), told(&mut h));
        }
    }

    #[test]
    fn what_a_file_has_wrong_is_refused_or_shown() {
        let mut h = screen::<MbackWindow>(session());
        call(&mut h, serde_json::json!({ "spectrum": "foil" })).unwrap();
        let taken = damaged(&mut h, |window, session| {
            let args = serde_json::from_value(serde_json::json!({ "run": false }));
            let _ = window.apply_mcp(&session.groups, &args.unwrap());
            window.run(&session.groups);
        });
        assert!(taken.is_empty(), "{taken:?}");

        let e = refused(&h.state().window, |part| {
            part.members.insert("z".to_owned(), 99.store().unwrap());
        });
        assert_eq!(e, "/project/mback/z: is 99, outside 1 to 98");
    }
}
