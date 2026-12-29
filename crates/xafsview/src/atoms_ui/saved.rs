//! The Atoms and Feff steps in a project file: the cell, and the backend with the
//! last run that succeeded.

use std::sync::Arc;

use feffit::feffinp::Edge;
use feffit::project::{Group, PlaceInList, ProjectError, record};

use super::{
    A, ALPHA, AtomsTab, B, BETA, BackendSel, C, CLUSTER_SIZE, FeffTab, GAMMA, RunSummary,
    SPACE_GROUP, SiteRow, X, Y, Z,
};
use crate::group_tools::Said;
use crate::project::{Part, within};
use crate::widgets::Numbered;

pub struct AtomsSaved {
    title: String,
    a: f64,
    b: f64,
    c: f64,
    alpha: f64,
    beta: f64,
    gamma: f64,
    edge: Edge,
    space_group: u32,
    cluster_size: f64,
    absorber: usize,
    /// Of each site, as its coordinates are.
    element: Vec<String>,
    x: Vec<f64>,
    y: Vec<f64>,
    z: Vec<f64>,
}

record! {
    struct AtomsSaved: "NXcollection" {
        title,
        a in "angstrom",
        b in "angstrom",
        c in "angstrom",
        alpha in "degree",
        beta in "degree",
        gamma in "degree",
        edge,
        space_group,
        cluster_size in "angstrom",
        absorber: place as "absorber_site",
    } "sites": "NXcollection" {
        element,
        x [fraction_of = "a"],
        y [fraction_of = "b"],
        z [fraction_of = "c"],
    } with a_cell_the_fields_take
}

fn a_cell_the_fields_take(cell: &AtomsSaved, group: &mut Group) -> Result<(), ProjectError> {
    for (limit, value) in [
        (A, cell.a),
        (B, cell.b),
        (C, cell.c),
        (ALPHA, cell.alpha),
        (BETA, cell.beta),
        (GAMMA, cell.gamma),
        (CLUSTER_SIZE, cell.cluster_size),
    ] {
        within(&limit, &value, &format!("/{}", limit.name))?;
    }
    within(&SPACE_GROUP, &cell.space_group, "/space_group")?;
    for (limit, values) in [(X, &cell.x), (Y, &cell.y), (Z, &cell.z)] {
        let column = format!("sites/{}", limit.name);
        group.check_length(&column, "sites/element")?;
        for value in values {
            within(&limit, value, &format!("/{column}"))?;
        }
    }
    let sites = cell.element.len();
    // Without a site the tab has it at the first, which is still to be added.
    if cell.absorber >= sites.max(1) {
        let problem = format!("is {}, of {sites} sites", PlaceInList(cell.absorber));
        return Err(ProjectError::at("/absorber_site", problem));
    }
    Ok(())
}

impl Part for AtomsTab {
    const PLACE: &'static str = "atoms";
    type Saved = AtomsSaved;

    fn saved(&self) -> AtomsSaved {
        let AtomsTab {
            title,
            a,
            b,
            c,
            alpha,
            beta,
            gamma,
            edge,
            space_group,
            cluster_size,
            absorber,
            sites,
            built: _,
            preview_key: _,
            preview: _,
        } = self;
        let mut saved = AtomsSaved {
            title: title.clone(),
            a: *a,
            b: *b,
            c: *c,
            alpha: *alpha,
            beta: *beta,
            gamma: *gamma,
            edge: *edge,
            space_group: *space_group,
            cluster_size: *cluster_size,
            absorber: *absorber,
            element: Vec::new(),
            x: Vec::new(),
            y: Vec::new(),
            z: Vec::new(),
        };
        for site in sites {
            let SiteRow { element, x, y, z } = &**site;
            saved.element.push(element.clone());
            saved.x.push(*x);
            saved.y.push(*y);
            saved.z.push(*z);
        }
        saved
    }

    fn restore(&mut self, saved: AtomsSaved) {
        let AtomsSaved {
            title,
            a,
            b,
            c,
            alpha,
            beta,
            gamma,
            edge,
            space_group,
            cluster_size,
            absorber,
            element,
            x,
            y,
            z,
        } = saved;
        let places = x.into_iter().zip(y).zip(z);
        let sites = element.into_iter().zip(places);
        *self = AtomsTab {
            title,
            a,
            b,
            c,
            alpha,
            beta,
            gamma,
            edge,
            space_group,
            cluster_size,
            absorber,
            sites: sites
                .map(|(element, ((x, y), z))| Numbered::new(SiteRow { element, x, y, z }))
                .collect(),
            built: Said::default(),
            preview_key: String::new(),
            preview: Ok(String::new()),
        };
    }
}

record! {
    enum BackendSel { Feff10 = "feff10", Feff8l = "feff8l" }
}

record! {
    struct RunSummary: "NXcollection" { workdir as "folder", dat_names as "files" }
}

#[derive(Clone)]
pub struct FeffSaved {
    backend: BackendSel,
    last: Option<RunSummary>,
}

record! {
    struct FeffSaved: "NXcollection" { backend, last as "last_run" }
}

impl Part for FeffTab {
    const PLACE: &'static str = "feff";
    type Saved = FeffSaved;

    fn saved(&self) -> FeffSaved {
        let FeffTab {
            backend,
            running: _,
            rx: _,
            last,
        } = self;
        let last = last.as_ref().and_then(|run| run.as_ref().ok());
        FeffSaved {
            backend: *backend,
            last: last.map(|run| RunSummary::clone(run)),
        }
    }

    fn restore(&mut self, saved: FeffSaved) {
        let FeffSaved { backend, last } = saved;
        self.forget_last();
        *self = FeffTab {
            backend,
            running: false,
            rx: None,
            last: last.map(|run| Ok(Arc::new(run))),
        };
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::mpsc::channel;

    use eframe::egui;
    use eframe::egui_wgpu::RenderState;
    use feffit::project::{Member, Stored};

    use super::*;
    use crate::outputs::{FailedRun, run_into};
    use crate::project::refused;
    use crate::project::stage::{Screen, Shown, damaged, opened, said, screen};
    use crate::session::Session;

    impl Shown for AtomsTab {
        fn started(_: &RenderState) -> Self {
            Self::default()
        }

        fn shown(&mut self, ui: &mut egui::Ui, _: &Session) {
            self.form(ui, &mut String::new());
            self.preview(ui);
        }
    }

    impl Shown for FeffTab {
        fn started(_: &RenderState) -> Self {
            Self::default()
        }

        fn shown(&mut self, ui: &mut egui::Ui, _: &Session) {
            let mut input = "TITLE".to_owned();
            self.form(ui, &mut input, None);
            self.editor(ui, &mut input);
        }
    }

    /// Rutile, with oxygen the absorber.
    fn rutile() -> AtomsTab {
        let mut tab = AtomsTab::default();
        let args = serde_json::json!({
            "title": "rutile", "a": 4.594, "b": 4.594, "c": 2.959,
            "alpha": 90.0, "beta": 90.0, "gamma": 90.0, "edge": "L3",
            "space_group": 136, "cluster_size": 4.5, "absorber": 1,
            "sites": [
                {"element": "Ti", "x": 0.0, "y": 0.0, "z": 0.0},
                {"element": "O", "x": 0.305, "y": 0.305, "z": 0.0},
            ],
        });
        let args = serde_json::from_value(args).unwrap();
        tab.apply_mcp(&args, &mut String::new()).unwrap();
        tab.built = Said::default();
        tab
    }

    #[test]
    fn a_cell_comes_back_and_makes_the_same_feff_inp() {
        let mut h = screen::<AtomsTab>(Session::new());
        opened(&mut h);
        h.state_mut().window = rutile();
        let other = opened(&mut h);
        let [there, here] = [&other, &h].map(|h| h.state().window.generate().unwrap());
        assert_eq!(there, here);
        assert!(there.0.contains("rutile"), "{}", there.0);

        let tab = &mut h.state_mut().window;
        tab.remove_site(0);
        tab.remove_site(0);
        opened(&mut h);
    }

    #[test]
    fn a_cell_no_field_takes_is_refused_at_its_place() {
        let mut h = screen::<AtomsTab>(Session::new());
        h.state_mut().window = rutile();
        let taken = damaged(&mut h, |tab, _| {
            tab.input_key();
        });
        assert!(taken.is_empty(), "{taken:?}");

        let set = |name: &str, value: Result<Member, ProjectError>| {
            refused(&h.state().window, |part| {
                part.members.insert(name.to_owned(), value.unwrap());
            })
        };
        for (name, value, problem) in [
            ("alpha", 180.0.store(), "is 180, outside 1 to 179"),
            ("space_group", 231.store(), "is 231, outside 1 to 230"),
            ("absorber_site", 3.store(), "is 3, of 2 sites"),
        ] {
            assert_eq!(
                set(name, value),
                format!("/project/atoms/{name}: {problem}")
            );
        }
    }

    fn ran(folder: &str) -> FeffTab {
        FeffTab {
            backend: BackendSel::Feff8l,
            last: Some(Ok(Arc::new(RunSummary {
                workdir: PathBuf::from(folder),
                dat_names: vec!["feff0001.dat".to_owned(), "xmu.dat".to_owned()],
            }))),
            ..FeffTab::default()
        }
    }

    #[test]
    fn a_run_that_succeeded_comes_back_with_its_files() {
        let mut h = screen::<FeffTab>(Session::new());
        opened(&mut h);
        h.state_mut().window = ran("runs/feff_2");
        let other = opened(&mut h);
        let files = |h: &Screen<FeffTab>| -> Vec<PathBuf> {
            h.state().window.last_run().unwrap().path_files().collect()
        };
        assert_eq!(files(&other), [PathBuf::from("runs/feff_2/feff0001.dat")]);
        let taken = damaged(&mut h, |tab, _| {
            tab.folders(None);
        });
        assert_eq!(taken, ["last_run/files: one fewer"]);
    }

    /// A run that failed, and the folder it left its files in.
    fn failed() -> (FailedRun, PathBuf) {
        let mut made = PathBuf::new();
        let failed = run_into(&std::env::temp_dir(), "xafsview_saved", |folder| {
            made = folder.to_path_buf();
            Err::<(), _>("no potentials".to_owned())
        });
        (failed.unwrap_err(), made)
    }

    #[test]
    fn a_run_that_did_not_succeed_is_not_there_after_opening() {
        let started = |running, rx, last| {
            let mut h = screen::<FeffTab>(Session::new());
            h.state_mut().window = FeffTab {
                backend: BackendSel::Feff8l,
                running,
                rx,
                last,
            };
            h.step();
            h
        };
        let new = said(&started(false, None, None));
        let restored = |mut h: Screen<FeffTab>| {
            assert_ne!(said(&h), new);
            let saved = h.state().window.saved();
            h.state_mut().window.restore(saved);
            h.run();
            assert_eq!(said(&h), new);
        };

        let (failed, left) = failed();
        assert!(left.is_dir());
        restored(started(false, None, Some(Err(failed))));
        assert!(!left.exists());

        let (tx, rx) = channel();
        restored(started(true, Some(rx), None));
        drop(tx);
    }
}
