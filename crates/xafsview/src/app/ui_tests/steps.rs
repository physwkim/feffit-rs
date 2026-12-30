//! The steps down the left of the main window, the values of the one picked
//! and the drawer under the graph.

use super::*;
use egui::accesskit::Role;

type App = Harness<'static, XafsViewApp>;

const FEFF: &str = include_str!("../../../../feffit/tests/data/feff0001.dat");

fn entry(h: &App, step: Step) -> egui::Rect {
    h.get_by_label(&step.entry()).rect()
}

/// What the entry says of its step beside the name.
fn mark(h: &App, step: Step) -> String {
    let name = step.entry();
    let entry = h.get_by_label(&name);
    entry.accesskit_node().value().unwrap_or_default()
}

fn marks(h: &App) -> [String; 9] {
    Step::ALL.map(|step| mark(h, step))
}

fn set_tab(h: &mut App, tab: &str) -> Result<String, String> {
    let tab = tab.to_owned();
    output_files::ask(h, |reply| crate::mcp::McpRequest::SetTab { tab, reply })
}

/// `cu.dat` loaded, with a path added.
fn with_path(test: &str) -> (std::path::PathBuf, App) {
    let dir = folder(
        test,
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-3.0)),
            ("feff0001.dat", FEFF),
        ],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let path = serde_json::json!({ "path": dir.join("feff0001.dat") });
    let path = serde_json::from_value(path).unwrap();
    h.state_mut().mcp_add_path(path).unwrap();
    h.run();
    (dir, h)
}

fn fit(h: &mut App) {
    let mode = Some("fit".to_owned());
    output_files::ask(h, |reply| crate::mcp::McpRequest::RunFit { mode, reply }).unwrap();
    h.run();
}

#[test]
fn the_steps_go_down_the_left_in_the_order_of_the_work() {
    let mut h = harness();
    h.run();
    let names = Step::ALL.map(Step::entry);
    let order = [
        "1 Folders",
        "2 Data",
        "3 Normalize",
        "4 Background",
        "5 FT",
        "6 Atoms",
        "7 Feff",
        "8 Paths",
        "9 Fit",
    ];
    assert_eq!(names, order);
    let places = Step::ALL.map(|step| entry(&h, step));
    assert!(places.windows(2).all(|p| p[0].bottom() <= p[1].top()));

    let has = [
        ("Sub base folder", Role::TextInput),
        ("Output file", Role::TextInput),
        ("Nor1", Role::SpinButton),
        ("Rbkg", Role::SpinButton),
        ("Window", Role::ComboBox),
        ("Build feff.inp", Role::Button),
        ("Run FEFF", Role::Button),
        ("Add feff path…", Role::Button),
        ("Batch…", Role::Button),
    ];
    for (step, (field, role)) in Step::ALL.into_iter().zip(has) {
        click(&mut h, &step.entry());
        assert_eq!(h.state().step, step);
        let there = |(field, role)| h.query_all_by_role_and_label(role, field).count();
        assert_eq!(there((field, role)), 1, "{step:?}");
        let others = has.iter().filter(|(other, _)| *other != field);
        for other in others {
            assert_eq!(there(*other), 0, "{other:?} on {step:?}");
        }
        assert!(entry(&h, step).right() < h.get_by_role_and_label(role, field).rect().left());
        assert_eq!(Step::ALL.map(|step| entry(&h, step)), places, "{step:?}");
    }
}

#[test]
fn an_entry_says_how_far_its_step_is() {
    let mut h = harness();
    h.run();
    assert_eq!(marks(&h), [""; 9]);

    let (dir, mut h) = with_path("stepmarks");
    assert_eq!(marks(&h), ["", "2", "✓", "✓", "✓", "", "", "1/1", ""]);
    fit(&mut h);
    assert_eq!(mark(&h, Step::Fit), "✓");

    let past = serde_json::json!({"autobk": {"norm1": 90_000, "norm2": 95_000}});
    let past = serde_json::from_value(past).unwrap();
    h.state_mut().apply_mcp_params(past).unwrap();
    h.state_mut().step = Step::Background;
    output_files::ask(&mut h, |reply| crate::mcp::McpRequest::RunAutobk { reply }).unwrap();
    h.run();
    let told = mark(&h, Step::Normalize);
    assert!(told.contains("past the data"), "{told}");
    let changed = mark(&h, Step::Fit);
    assert!(changed.contains("changed since this run"), "{changed}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_drawer_opens_over_the_graph_alone_and_warns_when_closed() {
    let (dir, mut h) = with_path("stepdrawer");
    h.state_mut().step = Step::Fit;
    fit(&mut h);
    h.state_mut().drawer = None;
    h.run();
    let chi2 = |h: &App| h.query_all_by_label("red. χ²").count();
    assert_eq!(chi2(&h), 0);
    let places = Step::ALL.map(|step| entry(&h, step));

    click(&mut h, "Result");
    assert_eq!(h.state().drawer, Some(Drawer::Result));
    assert!(chi2(&h) > 0);
    click(&mut h, "Report");
    assert_eq!(h.state().drawer, Some(Drawer::Report));
    assert_eq!(Step::ALL.map(|step| entry(&h, step)), places);
    click(&mut h, "Report");
    assert_eq!(h.state().drawer, None);

    let stale = "Parameters changed since this run";
    let warned = |h: &App| h.query_all_by_label_contains(stale).count();
    assert_eq!(warned(&h), 0);
    let kmax = serde_json::from_value(serde_json::json!({"feffit": {"kmax": 9}})).unwrap();
    h.state_mut().apply_mcp_params(kmax).unwrap();
    h.run();
    assert_eq!(warned(&h), 1);
    click(&mut h, "Result");
    assert_eq!(warned(&h), 1);
    click(&mut h, "Result");
    // The graph there is of the reduction.
    turn_to(&mut h, Step::Background);
    assert_eq!(warned(&h), 0);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn everything_fits_the_window_at_the_size_it_opens_with() {
    let (dir, mut h) = with_path("stepfit");
    h.state_mut().step = Step::Fit;
    fit(&mut h);
    h.set_size(egui::vec2(1200.0, 800.0) / crate::app::DEFAULT_UI_SCALE);
    h.state_mut().drawer = Some(Drawer::Result);
    h.run();
    let status = h.get_by_label("Log").rect().top();
    let drawer = h.get_by_label("Result").rect().left();
    for step in Step::ALL {
        let entry = entry(&h, step);
        assert!(entry.bottom() < status, "{step:?} {entry} {status}");
        assert!(entry.right() < drawer, "{step:?} {entry} {drawer}");
    }
    turn_to(&mut h, Step::Transform);
    let graph = h.state().plot.data_area().unwrap();
    assert!(graph.height() > 150.0, "{graph}");
    for label in ["Show k/R range", "Show all groups"] {
        let row = h.get_by_label(label).rect();
        assert!(row.height() < 30.0, "{label} {row}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// What stands over the graph does not push it under the values beside it, and
/// can be reached in a window too narrow for it.
#[test]
fn the_graph_keeps_within_its_panel() {
    let (dir, mut h) = with_path("stepwidth");
    h.state_mut().step = Step::Fit;
    fit(&mut h);
    let state = h.state_mut();
    (state.show_all_groups, state.show_bkg) = (true, true);
    for size in [egui::vec2(1200.0, 800.0), egui::vec2(1024.0, 768.0)] {
        h.set_size(size / crate::app::DEFAULT_UI_SCALE);
        for (step, values, last) in [
            (Step::Background, "Open New file", "Show all groups"),
            (Step::Fit, "Run", "Show all fits"),
        ] {
            turn_to(&mut h, step);
            h.get_by_label(last).scroll_to_me();
            h.run();
            let values = h.get_by_label(values).rect().left();
            let graph = h.state().plot.data_area().unwrap();
            assert!(graph.right() < values, "{size} {step:?} {graph} {values}");
            let last = h.get_by_label(last).rect();
            assert!(last.right() < values, "{size} {step:?} {last} {values}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The whole of the longest menu shows at the size the window opens with, and
/// one longer than the window scrolls.
#[test]
fn the_last_entry_of_the_longest_menu_can_be_picked() {
    let last = "Plot Sites (3D cluster)…";
    let default = egui::vec2(1200.0, 800.0) / crate::app::DEFAULT_UI_SCALE;
    for (size, scrolls) in [(default, false), (egui::vec2(default.x, 300.0), true)] {
        let mut h = harness();
        h.set_size(size);
        h.run();
        click(&mut h, "Tools");
        if scrolls {
            h.get_by_label(last).scroll_to_me();
            h.run();
        }
        let entry = h.get_by_label(last).rect();
        assert!(entry.bottom() < size.y, "{entry} {size}");
        assert!(entry.top() > h.get_by_label("Tools").rect().bottom());
        h.get_by_label(last).click();
        h.run();
        assert!(h.state().plot_sites.open);
        assert!(h.query_by_label("Merge…").is_none(), "the menu closes");
    }
}

#[test]
fn the_values_fold_away_from_the_graph() {
    let (dir, mut h) = with_path("stepside");
    turn_to(&mut h, Step::Background);
    let rbkg = |h: &App| {
        h.query_by_role_and_label(Role::SpinButton, "Rbkg")
            .is_some()
    };
    assert!(rbkg(&h));
    click(&mut h, "Hide the values");
    assert!(!rbkg(&h));
    click(&mut h, "5 FT");
    assert_eq!(h.state().step, Step::Transform);
    assert!(h.query_by_label("rmax").is_none());
    click(&mut h, "4 Background");
    click(&mut h, "Show the values");
    assert!(rbkg(&h));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A value typed for one group and left by picking another over the steps is
/// the first one's.
#[test]
fn a_value_typed_stays_with_its_group_when_another_is_picked_above() {
    let (dir, mut h) = with_path("stepgroup");
    h.state_mut().session.current = Some(0);
    turn_to(&mut h, Step::Background);
    type_in(&mut h, "Rbkg", "1.4");
    h.get_by_role_and_label(Role::ComboBox, "Group").click();
    h.run();
    h.get_by_role_and_label(Role::Button, "low").click();
    settle(&mut h);
    assert_eq!(h.state().session.current, Some(1));
    assert_eq!(field(&h, "Rbkg"), 1.0);
    let used = |i: usize| h.state().session.groups[i].reduced_with.clone().unwrap();
    assert_eq!([used(0).autobk.rbkg, used(1).autobk.rbkg], [1.4, 1.0]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A step or a part of the drawer goes by its label, and by the name of the tab
/// that held it before.
#[test]
fn set_tab_takes_the_steps_the_drawer_and_the_old_tabs() {
    let mut h = harness();
    for step in Step::ALL {
        let told = format!("step = {:?}", step.label());
        assert_eq!(set_tab(&mut h, step.label()), Ok(told));
        assert_eq!(h.state().step, step);
    }
    for (old, step) in [("Autobk", Step::Background), ("feffit", Step::Fit)] {
        set_tab(&mut h, old).unwrap();
        assert_eq!(h.state().step, step, "{old}");
    }
    for (name, drawer) in [
        ("Result", Drawer::Result),
        ("Report", Drawer::Report),
        ("result", Drawer::Result),
        ("Fit report", Drawer::Report),
        ("Feffit_txt", Drawer::Report),
    ] {
        let told = format!("drawer = {:?}", drawer.label());
        assert_eq!(set_tab(&mut h, name), Ok(told), "{name}");
        assert_eq!(h.state().drawer, Some(drawer), "{name}");
        assert_eq!(h.state().step, Step::Fit, "{name}");
    }
    let refused = set_tab(&mut h, "Plot").unwrap_err();
    assert!(refused.contains("\"Folders\"") && refused.contains("\"Report\""));
}
