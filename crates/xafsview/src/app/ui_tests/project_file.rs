//! The whole session in a project file.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use serde_json::json;

use super::super::project::{Project, Saved};
use super::super::unsaved::{LOOKED_AT, digest};
use super::*;
use crate::feffit_ui::{InpPath, PathNumber};
use crate::project::{Part as _, WITHOUT};
use feffit::feffdat::FeffPath;
use feffit::project::{Attribute, Data, Grid, Group, Member, Stored as _, Value};

/// A program a project can be opened in.
pub(super) struct Program {
    pub(super) bench: ToolBench,
    gpu: RenderState,
}

impl Program {
    /// Just started, with `folders`.
    pub(super) fn started(folders: Folders) -> Self {
        let mut gpu = None;
        let mut h = harness_with(|cc| gpu.clone_from(&cc.wgpu_render_state));
        h.state_mut().session.folders = folders;
        let client = crate::mcp::TestClient::new(h.ctx.clone());
        let dir = Default::default();
        let bench = ToolBench { h, client, dir };
        let gpu = gpu.unwrap();
        Self { bench, gpu }
    }

    /// With something in all that a file has of a session, and nothing else.
    pub(super) fn full(test: &str) -> Self {
        let mut gpu = None;
        let harness = || harness_with(|cc| gpu.clone_from(&cc.wgpu_render_state));
        let mut bench = ToolBench::with(harness, test);
        let app = bench.h.state_mut();
        app.saving = Default::default();
        app.open_data = Default::default();
        app.atoms_tab.restore(app.atoms_tab.saved());
        let theory = bench.dir.join("theory.chi");
        let lcf = json!({"target": "cu_001", "standards": ["cu_000", "cu_002"], "series": true});
        let step = json!([{"shape": "atan"}]);
        let peak = json!({"groups": ["cu_000", "cu_001"], "lineshapes": step});
        let highlight = json!({
            "window": "plot_data", "action": "legend_click", "label": "cu_000",
        });
        for (tool, args) in [
            ("theory", json!({"path": theory})),
            ("run_multi_autobk", json!({})),
            ("select_groups", json!({"indices": [1, 0, 2]})),
            ("set_params", json!({"feffit": {"kmin": 3.5, "kweight": 2}})),
            ("run_fit", json!({"mode": "fit"})),
            ("feffit_graph", json!({"space": "r", "show_all_fits": true})),
            (
                "plot_data",
                json!({"graph_item": "r.chi", "action": "add_groups"}),
            ),
            ("plot_data", json!({"action": "send_fit", "stack": 0.5})),
            ("graph", highlight),
            ("feffit_batch", json!({"action": "run_all", "path_to": 1})),
            ("insitu_map", json!({"scan": 1, "x": 9000})),
            ("wavelet", json!({"rmin": 0.5, "rmax": 4})),
            ("mback", json!({"spectrum": "cu_001"})),
            ("lcf", lcf),
            ("peak_fit", peak),
            (
                "watcher",
                json!({"action": "status", "pattern": "cu_*", "kind": "wildcard"}),
            ),
            ("set_tab", json!({"tab": "Autobk"})),
        ] {
            bench.call(tool, &args).unwrap();
            bench.h.step();
        }
        bench.set_windows(false);
        let app = bench.h.state_mut();
        // It said how many groups it added.
        app.plot_data.restore(app.plot_data.saved());
        // A group does not keep the name of the file its standard came from.
        app.reduction = Default::default();
        let gpu = gpu.unwrap();
        Self { bench, gpu }
    }

    fn app(&self) -> &XafsViewApp {
        self.bench.h.state()
    }

    /// The session as a file has it.
    pub(super) fn file(&self) -> Group {
        let Saved { root, left_out } = self.app().put_project().unwrap();
        assert!(left_out.is_empty(), "{left_out:?}");
        root
    }

    pub(super) fn open(&mut self, root: &Group) {
        let project = Project::take(crate::project::reopened(root)).unwrap();
        let h = &mut self.bench.h;
        let ctx = h.ctx.clone();
        h.state_mut().open_project(project, &self.gpu, &ctx);
    }

    /// Calls the tool and opens `root` before what it started is done.
    fn open_during(
        &mut self,
        tool: &str,
        args: &serde_json::Value,
        root: &Group,
    ) -> Result<String, String> {
        let Self { bench, gpu } = self;
        let ctx = bench.h.ctx.clone();
        let mut project = Some(Project::take(root.clone()).unwrap());
        bench.client.call(tool, args, |req| match req {
            Some(req) => bench.h.state_mut().handle_mcp_request(req, &ctx),
            None => {
                let project = project.take().expect("the call is not answered");
                bench.h.state_mut().open_project(project, gpu, &ctx);
            }
        })
    }

    /// Another program that opened `root`, with the folders of this one.
    fn beside(&self, root: &Group) -> Self {
        let mut other = Self::started(self.app().session.folders.clone());
        other.open(root);
        let app = other.bench.h.state_mut();
        (app.step, app.show_all_groups) = (self.app().step, self.app().show_all_groups);
        other
    }

    fn picture(&mut self, tab: Step, window: Option<&str>) -> Vec<u8> {
        let bench = &mut self.bench;
        bench.set_windows(false);
        let app = bench.h.state_mut();
        let was = std::mem::replace(&mut app.step, tab);
        // The drawer is under every step; it is drawn once each way.
        app.drawer = match tab {
            Step::Paths => Some(Drawer::Result),
            Step::Fit => Some(Drawer::Report),
            _ => None,
        };
        if let Some(name) = window {
            *app.mcp_window_slot(name).unwrap().0 = true;
        }
        bench.h.ctx.memory_mut(egui::Memory::reset_areas);
        for _ in 0..4 {
            bench.h.step();
        }
        let picture = bench.h.render().unwrap().into_raw();
        bench.set_windows(false);
        (bench.h.state_mut().step, bench.h.state_mut().drawer) = (was, None);
        picture
    }
}

/// The first lines two files do not both have. As text, where a NaN is the
/// same as another.
pub(super) fn difference(a: &Group, b: &Group) -> Option<String> {
    let [a, b] = [a, b]
        .map(|root| -> Vec<String> { format!("{root:#?}").lines().map(str::to_owned).collect() });
    (a != b).then(|| changed(&a, &b))
}

/// The windows and tabs that draw what a file has of them.
const DRAWN: [(Step, Option<&str>); 11] = [
    (Step::Background, None),
    (Step::Paths, None),
    (Step::Fit, None),
    (Step::Atoms, None),
    (Step::Folders, Some("wavelet")),
    (Step::Folders, Some("mback")),
    (Step::Folders, Some("lcf")),
    (Step::Folders, Some("pca")),
    (Step::Folders, Some("peak_fit")),
    (Step::Folders, Some("insitu_map")),
    (Step::Folders, Some("plot_data")),
];

/// What the two save, say, list and, on `views`, draw is the same.
fn assert_same(one: &mut Program, other: &mut Program, views: &[(Step, Option<&str>)]) {
    assert_eq!(difference(&one.file(), &other.file()), None);

    let [a, b] = [&mut *one, other].map(|program| {
        // The windows find their places over a few frames.
        program.bench.everything();
        program.bench.everything();
        program.bench.everything()
    });
    assert!(a == b, "{}", changed(&a, &b));

    let mut wrong = Vec::new();
    for &(tab, window) in views {
        let [a, b] = [&mut *one, other].map(|program| program.picture(tab, window));
        // The letters are at other places of their texture, so a point on the
        // edge of one may be rounded the other way.
        let differing = a.iter().zip(&b).filter(|(a, b)| a.abs_diff(**b) > 1);
        let view = (tab.label(), window);
        let differing = differing.count();
        if (a.len(), differing) != (b.len(), 0) {
            wrong.push(format!("{view:?}: {differing} of {}", a.len()));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

fn project(root: &Group) -> &BTreeMap<String, Member> {
    match root.member("project") {
        Some(Member::Group(project)) => &project.members,
        other => panic!("{other:?}"),
    }
}

pub(super) fn project_mut(root: &mut Group) -> &mut BTreeMap<String, Member> {
    match root.members.get_mut("project") {
        Some(Member::Group(project)) => &mut project.members,
        other => panic!("{other:?}"),
    }
}

/// A file that could not take `parts`.
pub(super) fn without(mut root: Group, parts: &[&str]) -> Group {
    let Some(Member::Group(project)) = root.members.get_mut("project") else {
        panic!("no parts");
    };
    let there = |name: &String| !parts.contains(&name.as_str());
    project.members.retain(|name, _| there(name));
    let shown = |name: &str, shown: &Attribute| match shown {
        Attribute::Text(shown) if name == "default" => there(shown),
        _ => true,
    };
    project.attributes.retain(|name, text| shown(name, text));
    let parts = parts.iter().map(|name| (*name).to_owned());
    let parts = Attribute::Texts(parts.collect());
    root.attributes.insert(WITHOUT.to_owned(), parts);
    root
}

/// The file of a program without anything but the groups of this one.
fn groups_alone(root: Group) -> Group {
    let parts = project(&root).keys().filter(|name| *name != "selection");
    let parts: Vec<String> = parts.cloned().collect();
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    without(root, &parts)
}

/// The stack of a test has no room for two programs.
pub(super) fn with_room(test: fn()) {
    let test = std::thread::Builder::new().stack_size(32 << 20).spawn(test);
    test.unwrap().join().unwrap();
}

#[test]
fn a_project_opens_as_it_was_saved() {
    with_room(|| {
        let mut program = Program::full("projectfull");
        let root = program.file();
        let bare = Program::started(Folders::default()).file();
        for (name, member) in project(&bare) {
            let full = &project(&root)[name];
            assert_ne!(format!("{full:?}"), format!("{member:?}"), "{name}");
        }
        let mut other = program.beside(&root);
        // A file has the settings of this map alone.
        other.bench.call("wavelet", &json!({})).unwrap();
        assert_same(&mut program, &mut other, &DRAWN);
        std::fs::remove_dir_all(&program.bench.dir).unwrap();
    });
}

/// Not as unsaved work, for one. The groups are of every kind there is, those
/// of an Athena project opened twice among them.
#[test]
fn a_project_opened_and_saved_is_the_file_it_was() {
    with_room(|| {
        let mut program = Program::full("projectagain");
        let dir = program.bench.dir.clone();
        let copper = ["cu_000", "cu_001", "cu_002"];
        let difference_of = json!({"mode": "difference", "standard": "cu_000",
            "data": "cu_001", "form": "norm", "multiplier": 1, "xmin": -20, "xmax": 30,
            "make_group": true});
        let align = json!({"mode": "align", "standard": "cu_001", "data": ["cu_002"],
            "emin": -20, "emax": 50, "apply": true});
        let import = |mode: &str| {
            json!({"dir": dir, "clear": true, "stage": ["raw.dat"], "mode": mode,
                "energy": "0", "i0": "1", "it": "2", "iref": "3", "channels": ["2"],
                "import": true})
        };
        for (tool, args) in [
            (
                "merge",
                json!({"space": "mu", "weight": "importance", "groups": copper}),
            ),
            (
                "merge",
                json!({"space": "norm", "weight": "edge_step", "groups": copper}),
            ),
            (
                "merge",
                json!({"space": "chi", "weight": "importance", "groups": copper}),
            ),
            ("difference", difference_of),
            ("align", align),
            (
                "align",
                json!({"mode": "calibrate", "group": "cu_001", "from": 8979, "to": 8980}),
            ),
            ("rebin", json!({"groups": ["cu_000"], "make_group": true})),
            ("data_type", json!({"to": "xanes", "groups": ["cu_001"]})),
            ("athena", json!({"action": "open", "path": ATHENA_PRJ})),
            ("athena", json!({"action": "open", "path": ATHENA_PRJ})),
            ("open_data", import("transmission")),
            ("open_data", import("fluorescence")),
            ("load_data", json!({"path": dir.join("theory.chi")})),
        ] {
            program.bench.call(tool, &args).unwrap();
        }
        let root = program.file();
        let mut other = Program::started(Folders::default());
        for _ in 0..2 {
            other.open(&root);
            assert_eq!(difference(&root, &other.file()), None);
        }
        let digests = [&program, &other].map(|program| digest(&program.file()));
        assert_eq!(digests[0], digests[1]);
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// The group has another fit by then, and is another itself.
#[test]
fn a_fit_sent_to_plot_data_is_in_the_file() {
    with_room(|| {
        let mut program = Program::full("projectplotdata");
        for (tool, args) in [
            ("set_params", json!({"feffit": {"kmin": 4.5}})),
            ("run_fit", json!({"mode": "fit"})),
            ("run_autobk", json!({})),
        ] {
            program.bench.call(tool, &args).unwrap();
        }
        let mut other = program.beside(&program.file());
        let [here, there] =
            [&mut program, &mut other].map(|p| p.bench.call("plot_data", &json!({})).unwrap());
        let sent = "3 group(s), fit Feffit fit — cu_001 (shown)";
        assert!(here.contains(sent), "{here}");
        assert_eq!(there, here);
        std::fs::remove_dir_all(&program.bench.dir).unwrap();
    });
}

/// What the tab has that no group was reduced with is not in the file.
#[test]
fn the_autobk_tab_opens_with_the_settings_of_the_current_group() {
    with_room(|| {
        let mut program = Program::full("projectautobk");
        let dir = program.bench.dir.clone();
        put_files(&dir, &[("cu.003", CU_XMU)]);
        for (tool, args) in [
            ("load_data", json!({"paths": [dir.join("cu.003")]})),
            ("select_groups", json!({"indices": [1]})),
            ("theory", json!({"clear": true})),
            (
                "set_params",
                json!({"autobk": {"rbkg": 1.3, "spline_kmax_auto": true}}),
            ),
            ("run_autobk", json!({})),
        ] {
            program.bench.call(tool, &args).unwrap();
        }
        let not_reduced = ReductionUi::default().reduce_params();
        let mut other = Program::started(Folders::default());
        for (current, standard, rbkg, end) in [
            (0, Some(4), 1.0, Some(14.0)),
            (1, None, 1.3, None),
            (3, None, 1.0, Some(14.0)),
        ] {
            let current = json!({"indices": [current]});
            program.bench.call("select_groups", &current).unwrap();
            program.bench.h.step();
            let root = program.file();
            for (tool, args) in [
                ("theory", json!({"path": dir.join("theory.chi")})),
                (
                    "set_params",
                    json!({"autobk": {"rbkg": 0.7, "spline_kmax": 9}}),
                ),
            ] {
                program.bench.call(tool, &args).unwrap();
            }
            assert_eq!(difference(&program.file(), &root), None);

            other.open(&root);
            other.bench.everything();
            let app = other.app();
            let fields = app.reduction.reduce_params();
            let points = fields.autobk.k_std.as_ref().map(Vec::len);
            let shown = (points, fields.autobk.rbkg, fields.autobk.kmax);
            assert_eq!(shown, (standard, rbkg, end), "{current}");
            let own = app.session.current_group().unwrap().reduced_with.as_ref();
            let own = own.unwrap_or(&not_reduced);
            assert_eq!(*own, fields, "{current}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    });
}

/// The group or the value at `place`.
pub(super) fn member<'a>(root: &'a mut Group, place: &str) -> &'a mut Member {
    let mut names = place.split('/');
    let first = names.next().unwrap();
    names.fold(root.members.get_mut(first).unwrap(), |member, name| {
        let Member::Group(group) = member else {
            panic!("{place}: {name} is in no group");
        };
        group.members.get_mut(name).unwrap()
    })
}

/// The places of all in `group`, which is at `at`.
fn places(group: &Group, at: &str, found: &mut Vec<String>) {
    for (name, member) in &group.members {
        let place = format!("{at}{name}");
        if let Member::Group(group) = member {
            places(group, &format!("{place}/"), found);
        }
        found.push(place);
    }
}

#[test]
fn a_project_of_nothing_opens_as_a_new_program() {
    with_room(|| {
        let mut program = Program::started(Folders::default());
        let root = program.file();
        let mut other = program.beside(&root);
        assert_same(&mut program, &mut other, &DRAWN);
        let mut other = program.beside(&groups_alone(root));
        assert_same(&mut program, &mut other, &[]);
    });
}

/// The session there was has something of every tool; the project opened over it
/// has groups alone.
#[test]
fn nothing_is_left_of_the_session_before() {
    with_room(|| {
        let mut program = Program::full("projectbefore");
        let bench = &mut program.bench;
        let mut refused = Vec::new();
        for (tool, args) in bench.examples() {
            bench.h.state_mut().step = Step::Background;
            if bench.call_and_undo(tool, &args).is_err() {
                refused.push(tool);
            }
        }
        // Each follows from the examples before it: FEFF fails on one's feff.inp.
        // No program left work to delete.
        let refusals = [
            "graph",
            "open_data",
            "plot_sites",
            "run_feff",
            "project",
            "watcher",
        ];
        assert_eq!(refused, refusals);
        let trim = json!({"action": "trim", "lo": 8800, "hi": 9900});
        bench.call("edit_mu", &trim).unwrap();
        let look = |program: &mut Program| {
            let app = program.bench.h.state_mut();
            (app.dark_mode, app.ui_scale, app.saving) = (false, 1.25, Saving::Both);
            program.bench.h.step();
        };
        look(&mut program);
        let around = |program: &Program| {
            let app = program.app();
            let prefs = serde_json::to_string(&Prefs::capture(app)).unwrap();
            let mut program = String::from(app.step.label());
            program.push_str(&prefs);
            program
        };
        let before = around(&program);

        let root = groups_alone(program.file());
        program.open(&root);
        assert_eq!(around(&program), before);
        // The width of the last legend moves the next one by a point.
        (program.bench.h.ctx).memory_mut(egui::Memory::reset_areas);

        let mut other = Program::started(program.app().session.folders.clone());
        look(&mut other);
        other.open(&root);
        other.bench.h.state_mut().step = program.app().step;
        other.bench.h.state_mut().show_all_groups = program.app().show_all_groups;
        let said = |program: &Program| program.app().status.text(None);
        assert_eq!(said(&program), said(&other));
        let views = Step::ALL.map(|step| (step, None)).into_iter();
        let windows = crate::mcp::GRAPH_WINDOWS.map(|name| (Step::Folders, Some(name)));
        let views: Vec<_> = views.chain(windows).collect();
        assert_same(&mut program, &mut other, &views);
        std::fs::remove_dir_all(&program.bench.dir).unwrap();
    });
}

#[test]
fn a_part_that_cannot_be_stored_is_left_out_and_named() {
    with_room(|| {
        let mut program = Program::full("projectleft");
        // Nothing the program does gives two paths one number.
        let path = FeffPath::from_path(program.bench.dir.join("feff/feff0001.dat")).unwrap();
        let number = PathNumber::new(1).unwrap();
        let again = InpPath {
            number,
            ..InpPath::default()
        };
        let feffit = &mut program.bench.h.state_mut().feffit;
        feffit.add_inp_path("again".to_owned(), path, &again);

        let Saved { root, left_out } = program.app().put_project().unwrap();
        let left_out: Vec<String> = left_out.iter().map(|(n, e)| format!("{n}: {e}")).collect();
        let why = "/project/feffit/paths/00002/number: is 1, as of a path before it";
        assert_eq!(left_out, [format!("feffit: {why}")]);
        let bare = Program::started(Folders::default()).file();
        let (all, there) = (project(&bare).keys(), project(&root));
        let missing: Vec<_> = all.filter(|name| !there.contains_key(*name)).collect();
        assert_eq!(missing, ["feffit"]);
        let named = Attribute::Texts(vec!["feffit".to_owned()]);
        assert_eq!(root.attributes.get(WITHOUT), Some(&named));

        let refused = |root: Group| Project::take(root).err().unwrap().to_string();
        let mut unnamed = root.clone();
        unnamed.attributes.remove(WITHOUT);
        assert_eq!(refused(unnamed), "/project/feffit: is not there");
        let mut both = bare.clone();
        both.attributes.insert(WITHOUT.to_owned(), named);
        let told = "/project/feffit: is there, and named in /@without";
        assert_eq!(refused(both), told);
        let told = "/@without: names \"other\", which is no part of a project";
        assert_eq!(refused(without(bare.clone(), &["other"])), told);

        let opened = program.beside(&root).file();
        let feffit = |root: &Group| format!("{:?}", project(root)["feffit"]);
        assert_eq!(feffit(&opened), feffit(&bare));
        assert_eq!(opened.attributes.get(WITHOUT), None);
        let others = without(opened, &["feffit"]);
        assert_eq!(difference(&others, &root), None);
        std::fs::remove_dir_all(&program.bench.dir).unwrap();
    });
}

/// Whatever is wrong in it, a file is refused before anything of the session
/// is touched.
#[test]
fn a_damaged_project_is_refused_with_its_place() {
    with_room(|| {
        let mut program = Program::full("projectdamaged");
        // The watcher's window names a standard once it is drawn.
        program.bench.everything();
        let before = program.bench.everything();
        let root = program.file();
        let refused = |damaged: Group| match Project::take(damaged) {
            Ok(_) => String::from("taken"),
            Err(e) => e.to_string(),
        };
        let mut found = Vec::new();
        places(&root, "", &mut found);
        let mut wrong = Vec::new();
        for place in &found {
            let mut damaged = root.clone();
            let at = member(&mut damaged, place);
            *at = match at {
                Member::Group(_) => 1.store().unwrap(),
                Member::Data(_) | Member::Link(_) => Group::default().into(),
            };
            let problem = refused(damaged);
            let (at, _) = problem.split_once(": ").unwrap_or(("", ""));
            let place = format!("/{place}");
            if at.is_empty() || !(place.starts_with(at) || at.starts_with(&place)) {
                wrong.push(format!("{place}: {problem}"));
            }
        }
        assert!(
            wrong.is_empty(),
            "{} of {}: {wrong:#?}",
            wrong.len(),
            found.len()
        );

        let mut more = root.clone();
        project_mut(&mut more).insert("later".to_owned(), 1.store().unwrap());
        assert_eq!(
            refused(more),
            "/project/later: is not known to this program"
        );

        assert_eq!(difference(&program.file(), &root), None);
        assert_eq!(changed(&before, &program.bench.everything()), "");
        std::fs::remove_dir_all(&program.bench.dir).unwrap();
    });
}

/// Nor into one with the very groups it was started on.
#[test]
fn nothing_under_way_lands_in_the_project_opened() {
    with_room(|| {
        let mut program = Program::full("projectjobs");
        // The watcher's window names a standard once it is drawn.
        program.bench.everything();
        let root = program.file();
        program.open(&root);
        program.bench.everything();
        let everything = program.bench.everything();
        let dir = program.bench.dir.clone();
        let scans = ["cu.003", "cu.004"];
        put_files(&dir, &scans.map(|name| (name, CU_XMU)));
        let scans = scans.map(|name| dir.join(name));
        let unlike_the_file = |program: &mut Program| {
            let args = json!({"autobk": {"rbkg": 1.3, "norm1": 100}, "feffit": {"kmin": 4}});
            program.bench.call("set_params", &args).unwrap();
            let app = program.bench.h.state_mut();
            app.feff_inp = app.feff_inp.replacen("TITLE ", "TITLE another ", 1);
        };
        let check = |program: &mut Program, under_way: &str| {
            settle(&mut program.bench.h);
            program.bench.set_windows(false);
            program.bench.h.state_mut().step = Step::Background;
            assert_eq!(difference(&program.file(), &root), None, "{under_way}");
            let now = program.bench.everything();
            assert_eq!(changed(&everything, &now), "", "{under_way}");
        };
        for (tool, args) in [
            ("run_autobk", json!({})),
            ("run_multi_autobk", json!({})),
            ("load_data", json!({"paths": scans})),
            ("athena", json!({"action": "open", "path": ATHENA_PRJ})),
            ("run_fit", json!({"mode": "fit"})),
            ("feffit_batch", json!({"action": "run_all"})),
            ("run_feff", json!({})),
        ] {
            unlike_the_file(&mut program);
            let answer = program.open_during(tool, &args, &root).unwrap_err();
            let gone = "a project was opened before this was done; its result is dropped";
            assert_eq!(answer.lines().next(), Some(gone), "{tool}");
            if tool == "run_feff" {
                // It runs on to its end, into the folder removed below, and is told
                // of on the status line, which is compared.
                let started = Instant::now();
                while !program.app().left_runs.is_empty() {
                    assert!(started.elapsed() < Duration::from_secs(60));
                    std::thread::sleep(Duration::from_millis(20));
                    program.bench.h.step();
                }
            }
            check(&mut program, tool);
        }

        let stage = json!({"dir": dir, "stage": ["raw.dat"]});
        program.bench.call("open_data", &stage).unwrap();
        let watch = json!({"action": "start", "dir": dir, "pattern": "cu"});
        program.bench.call("watcher", &watch).unwrap();
        program.bench.set_windows(false);
        program.open(&root);
        check(&mut program, "watcher");

        // The map is made again once the reduction this starts is done.
        unlike_the_file(&mut program);
        program.bench.set_windows(false);
        let h = &mut program.bench.h;
        *h.state_mut().mcp_window_slot("insitu_map").unwrap().0 = true;
        h.step();
        h.step();
        h.get_by_label("Re-reduce & build").click();
        h.step();
        assert!(h.state().jobs.busy());
        program.open(&root);
        check(&mut program, "insitu_map");
        unlike_the_file(&mut program);
        program.bench.call("run_autobk", &json!({})).unwrap();
        let map = |root: &Group| format!("{:?}", project(root)["insitu_map"]);
        assert!(map(&program.file()) == map(&root));
        std::fs::remove_dir_all(dir).unwrap();
    });
}

#[test]
fn a_text_field_does_not_take_back_what_was_opened() {
    with_room(|| {
        let mut program = Program::started(Folders::default());
        program.bench.h.state_mut().feff_inp = "TITLE opened\n".to_owned();
        let root = program.file();
        program.bench.h.state_mut().step = Step::Feff;
        program.bench.h.state_mut().feff_inp = "TITLE before\n".to_owned();
        let h = &mut program.bench.h;
        h.step();
        h.get_by_role(egui::accesskit::Role::MultilineTextInput)
            .click();
        h.step();
        for typed in ["a", "b"] {
            h.event(egui::Event::Text(typed.to_owned()));
            h.step();
        }
        assert_ne!(h.state().feff_inp, "TITLE before\n");
        program.open(&root);
        let h = &mut program.bench.h;
        h.step();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        h.step();
        assert_eq!(h.state().feff_inp, "TITLE opened\n");
    });
}

/// How many fits it has, and how many groups the last run of the Fit step and
/// that of the batch.
fn fits(root: &Group) -> [usize; 3] {
    let fits = match root.member("project/feffit_fits/groups") {
        Some(Member::Group(fits)) => fits.members.len(),
        other => panic!("{other:?}"),
    };
    let run = |tab: &str| match root.member(&format!("project/{tab}/last_run/id")) {
        Some(Member::Data(Data {
            value: Value::Wholes(ids),
            ..
        })) => ids.len(),
        other => panic!("{tab}: {other:?}"),
    };
    [fits, run("feffit"), run("feffit_batch")]
}

/// Fits the groups one after the other, each with a setup of its own: whichever
/// is made the current one shows its own, also after opening, and its files are
/// written.
#[test]
fn every_group_has_its_own_last_fit() {
    fn shown(program: &mut Program) -> [String; 3] {
        let h = &mut program.bench.h;
        h.state_mut().drawer = Some(Drawer::Report);
        h.state_mut().session.current = Some(1);
        h.run();
        [0, 1, 2].map(|i| {
            h.state_mut().session.current = Some(i);
            h.run();
            let title = format!("Text report of the last FEFFIT fit of cu_00{i}");
            assert!(h.query_by_label(&title).is_some(), "{title}");
            let ui = &h.state().feffit;
            format!("{}\n{}", ui.shown_fit().unwrap().told(), ui.report_text())
        })
    }
    with_room(|| {
        let mut gpu = None;
        let harness = || harness_with(|cc| gpu.clone_from(&cc.wgpu_render_state));
        let bench = ToolBench::with(harness, "eachfit");
        let gpu = gpu.unwrap();
        let mut program = Program { bench, gpu };
        let fit = |program: &mut Program, i: usize, kmin: f64| {
            for (tool, args) in [
                ("set_params", json!({"feffit": {"kmin": kmin}})),
                ("select_groups", json!({"indices": [i]})),
                ("run_fit", json!({"mode": "fit"})),
            ] {
                program.bench.call(tool, &args).unwrap();
            }
        };
        fit(&mut program, 2, 2.5);
        fit(&mut program, 0, 3.0);
        fit(&mut program, 1, 3.5);
        let was = shown(&mut program);
        assert!(was[0] != was[1] && was[1] != was[2] && was[2] != was[0]);

        let root = program.file();
        program.open(&root);
        assert_eq!(difference(&program.file(), &root), None);
        assert_eq!(shown(&mut program), was);
        let said = program.bench.h.state_mut().write_text_files().unwrap();
        assert!(said.contains(" 18 .dat/.fit file(s)"), "{said}");

        fit(&mut program, 1, 4.0);
        let now = shown(&mut program);
        assert!(now[1] != was[1]);
        assert_eq!([&now[0], &now[2]], [&was[0], &was[2]]);
        std::fs::remove_dir_all(&program.bench.dir).unwrap();
    });
}

#[test]
fn a_fit_of_no_group_of_the_file_is_not_opened() {
    with_room(|| {
        let mut program = Program::full("projectnogroup");
        let mut root = program.file();
        assert_eq!(fits(&root), [3; 3]);
        let groups = Session::take(&mut root, Folders::default()).unwrap().groups;
        let mut others = Session::new();
        for group in groups.iter() {
            others.add_group(group.clone());
        }
        others.put(&mut root).unwrap();
        program.open(&root);
        assert_eq!(fits(&program.file()), [0; 3]);
        std::fs::remove_dir_all(&program.bench.dir).unwrap();
    });
}

/// The results and the settings of the session are its own; the file it adds
/// from may be its own too.
#[test]
fn groups_alone_are_added_to_the_session() {
    with_room(|| {
        let mut program = Program::full("projectadd");
        let root = program.file();
        let other = json!({"autobk": {"rbkg": 1.3}, "feffit": {"kmin": 4}});
        program.bench.call("set_params", &other).unwrap();
        program.bench.h.state_mut().show_all_groups = false;
        let before = program.file();
        let there = program.app().session.groups.len();

        let saved = Project::take(crate::project::reopened(&root)).unwrap();
        program.bench.h.state_mut().add_groups_of(&saved);
        assert!(program.app().show_all_groups);
        let mut after = program.file();
        for n in 1..=there {
            let [added, saved] = [(&after, there + n), (&root, n)]
                .map(|(root, n)| format!("{:?}", root.members[&format!("g{n:05}")]));
            assert!(added == saved, "{n}");
        }
        assert_eq!(program.app().session.groups.len(), 2 * there);

        // The selection goes by the groups there are.
        let mut own = before.clone();
        let selection = project_mut(&mut own).remove("selection");
        assert!(project_mut(&mut after).remove("selection") != selection);
        let kept = |root: &Group| format!("{:#?}", project(root));
        assert!(kept(&after) == kept(&own));

        // Nor is a fit of the session's groups one of those added.
        assert_eq!(fits(&root), [3; 3]);
        for _ in 0..there {
            program.bench.h.state_mut().remove_group(0);
        }
        assert_eq!(fits(&program.file()), [0; 3]);
        std::fs::remove_dir_all(&program.bench.dir).unwrap();
    });
}

/// A question about unsaved work goes by this.
#[test]
fn whatever_differs_in_a_project_makes_it_another() {
    with_room(|| {
        let mut program = Program::full("projectdigest");
        let mut root = program.file();
        let path = program.bench.dir.join("full.h5");
        feffit::project::save(&path, &root, "XAFSView", "1", None).unwrap();
        let whole = digest(&root);
        assert_eq!(digest(&feffit::project::open(path).unwrap().0), whole);
        program.open(&root);
        assert_eq!(program.bench.h.state_mut().state(), (whole, vec![]));

        let mut found = Vec::new();
        places(&root, "", &mut found);
        let mut nowhere = LOOKED_AT.to_vec();
        nowhere.retain(|place| !found.iter().any(|there| there == place));
        assert_eq!(nowhere, Vec::<&str>::new());
        let mut wrong = Vec::new();
        for place in &found {
            let before = member(&mut root, place).clone();
            let looked_at = LOOKED_AT.iter().any(|of| is_within(place, of));
            // Of the group it is in alone, for there are thousands of them, but
            // where that has something that does not count.
            let parent = place.rsplit_once('/').map(|(parent, _)| parent);
            let parent = parent.filter(|parent| !LOOKED_AT.iter().any(|of| is_within(of, parent)));
            let around = |root: &mut Group| match parent {
                Some(parent) if !looked_at => match member(root, parent) {
                    Member::Group(group) => digest(group),
                    _ => unreachable!(),
                },
                _ => digest(root),
            };
            let as_it_was = around(&mut root);
            for (what, other) in others(&before) {
                *member(&mut root, place) = other;
                if (around(&mut root) == as_it_was) != looked_at {
                    wrong.push(format!("{place}: {what}"));
                }
            }
            *member(&mut root, place) = before;
        }
        assert_eq!(wrong, Vec::<String>::new());
        assert_eq!(digest(&root), whole);
        std::fs::remove_dir_all(&program.bench.dir).unwrap();
    });
}

/// The places where `a` and `b`, two groups that are at `at`, differ.
fn differing(a: &Group, b: &Group, at: &str, found: &mut BTreeSet<String>) {
    let names: BTreeSet<_> = a.members.keys().chain(b.members.keys()).collect();
    for name in names {
        let place = format!("{at}{name}");
        match (a.members.get(name), b.members.get(name)) {
            (Some(Member::Group(a)), Some(Member::Group(b))) => {
                differing(a, b, &format!("{place}/"), found);
            }
            // A NaN is the same as another.
            (a, b) if a != b && format!("{a:?}") != format!("{b:?}") => _ = found.insert(place),
            _ => {}
        }
    }
}

fn is_within(place: &str, of: &str) -> bool {
    let rest = place.strip_prefix(of);
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[test]
fn what_is_only_looked_at_is_no_work() {
    with_room(|| {
        let mut program = Program::full("projectlooked");
        let root = program.file();
        program.open(&root);
        let as_opened = program.bench.h.state_mut().state();
        for (tab, window) in DRAWN {
            program.picture(tab, window);
            let shown = program.bench.h.state_mut().state();
            assert!(shown == as_opened, "{} {window:?}", tab.label());
        }

        let highlight = json!({
            "window": "plot_data", "action": "legend_click", "label": "cu_001",
        });
        let mut seen = BTreeSet::new();
        let mut before = program.file();
        let mut look = |program: &mut Program, what: &str| {
            let now = program.file();
            let mut changed = BTreeSet::new();
            differing(&before, &now, "", &mut changed);
            assert!(!changed.is_empty(), "{what}");
            assert!(
                program.bench.h.state_mut().state() == as_opened,
                "{what}: {changed:?}"
            );
            seen.extend(changed);
            before = now;
        };
        for (tool, args) in [
            ("data", json!({"current": 2})),
            ("data", json!({"check": "none"})),
            ("feffit_graph", json!({"space": "k"})),
            ("feffit_graph", json!({"part": "im"})),
            ("feffit_graph", json!({"show_range": true})),
            ("feffit_graph", json!({"show_all_fits": false})),
            ("feffit_batch", json!({"show_all_fits": false})),
            ("insitu_map", json!({"scan": 2, "x": 9000})),
            ("plot_data", json!({"view": "3D lines"})),
            ("plot_data", json!({"view": "2D", "show_fit": false})),
            ("graph", highlight.clone()),
            // None again, which the project lists among what is not set.
            ("graph", highlight),
        ] {
            program.bench.call(tool, &args).unwrap();
            program.bench.h.step();
            look(&mut program, &format!("{tool} {args}"));
        }
        for (window, label) in [
            ("lcf", "fit"),
            ("peak_fit", "Plot components"),
            ("peak_fit", "Plot residual"),
            ("insitu_map", "Time trace"),
            ("insitu_map", "Marker"),
            ("insitu_map", "Autoscale"),
        ] {
            program.bench.set_windows(false);
            let h = &mut program.bench.h;
            *h.state_mut().mcp_window_slot(window).unwrap().0 = true;
            h.run_steps(2);
            h.get_by_label(label).click();
            h.run_steps(2);
            look(&mut program, &format!("{window} {label}"));
        }
        for limit in ["min", "max"] {
            type_in(&mut program.bench.h, limit, "0.5");
            look(&mut program, limit);
        }
        let mut left = LOOKED_AT.to_vec();
        left.retain(|place| !seen.iter().any(|seen| is_within(seen, place)));
        assert_eq!(left, Vec::<&str>::new());
        std::fs::remove_dir_all(&program.bench.dir).unwrap();
    });
}

/// `member` with one thing changed, each of those it has of its own.
fn others(member: &Member) -> Vec<(&'static str, Member)> {
    let mut found = Vec::new();
    match member {
        Member::Group(group) => {
            let mut other = group.clone();
            other.members.insert("other".to_owned(), 1.store().unwrap());
            found.push(("members", other.into()));
        }
        Member::Data(data) => {
            let mut other = data.clone();
            match &mut other.value {
                Value::Flag(flag) => *flag = !*flag,
                Value::Whole(n) => *n += 1,
                Value::Real(x) => *x = other_number(*x),
                Value::Text(text) => text.push('x'),
                Value::Wholes(numbers) => match numbers.last_mut() {
                    Some(n) => *n += 1,
                    None => numbers.push(1),
                },
                Value::Reals(numbers) => match numbers.last_mut() {
                    Some(x) => *x = other_number(*x),
                    None => numbers.push(1.0),
                },
                Value::Grid(grid) => {
                    let mut values = grid.values().to_vec();
                    match values.last_mut() {
                        Some(x) => *x = other_number(*x),
                        None => values.push(1.0),
                    }
                    let columns = grid.columns().max(1);
                    *grid = Grid::new(values.len() / columns, columns, values).unwrap();
                }
                Value::Texts(texts) => texts.push(String::new()),
                Value::Bytes(bytes) => bytes.push(0),
            }
            found.push(("value", other.into()));
        }
        Member::Link(_) => found.push(("link", Group::default().into())),
    }
    let attributes = match member {
        Member::Group(group) => &group.attributes,
        Member::Data(data) => &data.attributes,
        Member::Link(_) => return found,
    };
    // Those of its fields that are not there, which its members tell.
    for name in attributes.keys().filter(|name| *name != "unset") {
        let mut other = member.clone();
        let (Member::Group(Group { attributes, .. }) | Member::Data(Data { attributes, .. })) =
            &mut other
        else {
            unreachable!()
        };
        match attributes.get_mut(name).unwrap() {
            Attribute::Whole(n) => *n += 1,
            Attribute::Text(text) => text.push('x'),
            Attribute::Texts(texts) => texts.push(String::new()),
        }
        found.push(("an attribute", other));
    }
    found
}

/// The next one, for a number.
fn other_number(x: f64) -> f64 {
    if x.is_finite() { x.next_up() } else { 0.0 }
}
