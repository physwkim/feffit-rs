use super::*;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};
use rsplot::YAxis;

const CU_XMU: &str = include_str!("../../../feffit/tests/data/cu.xmu");
const SHORT: &str = "# energy mu\n8900 0.1\n8910 0.1\n8920 1.0\n8930 1.0\n8940 1.0\n";

fn harness() -> Harness<'static, XafsViewApp> {
    Harness::builder()
        .wgpu()
        .with_size(egui::vec2(1400.0, 1600.0))
        .build_eframe(|cc| XafsViewApp::new(cc, None))
}

/// A fresh folder holding `files`, since the app writes its outputs beside them.
fn folder(test: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("xafsview-ui-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    dir
}

fn click(h: &mut Harness<'static, XafsViewApp>, label: &str) {
    h.get_by_label(label).click();
    h.run();
}

/// Step frames until the background job has been applied and the last frame
/// wants no other. The first step delivers a queued click, which is what
/// starts the job.
fn settle(h: &mut Harness<'static, XafsViewApp>) {
    h.step();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while h.state().jobs.busy() {
        assert!(
            std::time::Instant::now() < deadline,
            "the background job did not finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.step();
    }
    let last = h.output();
    if last.viewport_output[&egui::ViewportId::ROOT]
        .repaint_delay
        .is_zero()
        || last.platform_output.num_completed_passes > 1
    {
        h.run();
    }
}

/// Stage `files` in the Open data loader, press its Autobk Start, and wait for
/// the build-and-reduce job.
fn load(h: &mut Harness<'static, XafsViewApp>, files: &[std::path::PathBuf]) {
    let app = h.state_mut();
    app.open_data.open_on(None, Vec::new());
    let names: Vec<crate::mcp::McpPath> = files
        .iter()
        .map(|p| p.display().to_string().into())
        .collect();
    app.open_data
        .apply_mcp(None, &names, &[], false)
        .expect("raw scans");
    app.sync_import_to_representative();
    app.open_data_start().unwrap();
    assert!(app.jobs.busy());
    settle(h);
}

#[test]
fn the_app_opens_on_folders() {
    let mut h = harness();
    h.run();
    assert!(h.state().tab == Tab::Folders);
    click(&mut h, "Autobk");
    assert!(h.state().tab == Tab::Autobk);
}

#[test]
fn autobk_start_reduces_a_scan() {
    let dir = folder("cu", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let app = h.state();
    assert!(app.session.groups[0].k.is_some(), "{}", app.status.line());
    assert_eq!(app.status.error_count(), 0, "{}", app.status.text(None));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn autobk_start_names_a_scan_too_short_to_reduce() {
    let dir = folder("short", &[("short5.dat", SHORT)]);
    let mut h = harness();
    load(&mut h, &[dir.join("short5.dat")]);
    h.get_by_label_contains(
        "AUTOBK reduced 0; 1 failed (first: short5: \
         the spectrum has 5 usable point(s); 14 needed)",
    );
    assert!(h.state().session.groups[0].k.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn multiple_autobk_reduces_what_it_can_and_names_what_it_cannot() {
    let dir = folder("multi", &[("cu.dat", CU_XMU), ("short5.dat", SHORT)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("short5.dat")]);
    h.get_by_label_contains(
        "AUTOBK reduced 1, saved 1 χ pair(s) (0 not written); 1 failed (first: short5:",
    );
    click(&mut h, "Autobk");
    h.get_by_label("Multiple AUTOBK").click();
    settle(&mut h);
    h.get_by_label_contains(
        "Multiple AUTOBK: reduced 1 group(s); saved 1 χ pair(s); 1 failed (first: short5:",
    );
    let groups = &h.state().session.groups;
    assert!(groups[0].k.is_some() && groups[1].k.is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

fn labels(h: &Harness<'static, XafsViewApp>) -> Vec<String> {
    let groups = &h.state().session.groups;
    groups.iter().map(|g| g.label.clone()).collect()
}

const ATHENA_PRJ: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../feffit/tests/data/athena_larch.prj"
);

#[test]
fn set_params_fixes_the_edge_step_and_sets_the_clamp_count() {
    let mut h = harness();
    let mut set = |args: serde_json::Value| {
        h.state_mut()
            .apply_mcp_params(serde_json::from_value(args).unwrap())
    };
    set(serde_json::json!({"autobk": {"edge_step": 1.5, "nclamp": 5}})).unwrap();
    let p = h.state().reduction.reduce_params();
    assert_eq!((p.pre.step, p.autobk.nclamp), (Some(1.5), 5));
    let mut set = |args: serde_json::Value| {
        h.state_mut()
            .apply_mcp_params(serde_json::from_value(args).unwrap())
    };
    set(serde_json::json!({"autobk": {"edge_step_auto": true}})).unwrap();
    assert!(set(serde_json::json!({"autobk": {"edge_step": 0.0}})).is_err());
    assert_eq!(h.state().reduction.reduce_params().pre.step, None);
}

#[test]
fn an_athena_project_opens_with_each_records_settings_and_saves_them_back() {
    use feffit::xasdata::{AthenaProject, Window};
    let mut h = harness();
    h.run();
    assert!(h.state_mut().load_athena(ATHENA_PRJ.into()));
    settle(&mut h);
    assert_eq!(labels(&h), ["cu_foil", "구리 호일"]);
    let app = h.state();
    assert_eq!(app.status.error_count(), 0, "{}", app.status.text(None));
    let shown = |h: &Harness<'static, XafsViewApp>| {
        let r = &h.state().reduction;
        (r.rbkg, r.spl_kmin, r.spl_kmax, r.kmin, r.kmax, r.window)
    };
    // The last group read is the current one.
    assert_eq!(shown(&h), (1.2, 0.5, 16.0, 3.0, 12.0, Window::Kaiser));
    let r = &h.state().reduction;
    assert_eq!(
        (r.clamp_lo, r.clamp_hi, r.nclamp, r.nnorm),
        (3.0, 24.0, 5, 1),
        "Athena's clamp words, clamp count and post-edge terms"
    );
    h.state_mut().session.current = Some(0);
    h.run();
    assert_eq!(shown(&h), (1.0, 0.0, 18.0, 2.0, 14.0, Window::Hanning));

    // A field set but not run (as over MCP) stays when the current group
    // changes, and does not reach the saved settings.
    h.state_mut().reduction.rbkg = 1.6;
    h.state_mut().session.current = Some(1);
    h.run();
    assert_eq!(shown(&h), (1.6, 0.0, 18.0, 2.0, 14.0, Window::Hanning));
    let out = std::env::temp_dir().join(format!("xafsview-ui-athena-{}.prj", std::process::id()));
    let saved = h.state_mut().save_athena(&out);
    assert_eq!(
        saved.as_deref(),
        Ok("Saved 2 group(s) to ".to_owned() + &file_name_of(&out) + ".").as_deref()
    );
    let back = AthenaProject::read(&out).unwrap();
    std::fs::remove_file(&out).unwrap();
    let rbkg: Vec<Option<f64>> = back.records.iter().map(|r| r.arg_f64("bkg_rbkg")).collect();
    assert_eq!(rbkg, [Some(1.0), Some(1.2)]);
}

/// An Athena project of a spectrum, its χ(k) alone, its XANES and a record of
/// no kind, each with a kmax, an rmax and an Rbkg of its own.
fn write_kinds_project(path: &std::path::Path) {
    let mut project = feffit::xasdata::AthenaProject::read(ATHENA_PRJ.as_ref()).unwrap();
    let spectrum = project.records.swap_remove(0);
    let of_kind = |(i, name): (usize, &str)| {
        let mut r = spectrum.clone();
        r.key = name.to_owned();
        r.set_arg("label", name);
        for kind in ["xmu", "chi", "xanes"] {
            let flag = if kind == name { "1" } else { "0" };
            r.set_arg(&format!("is_{kind}"), flag);
        }
        let i = i as f64;
        r.set_arg("fft_kmax", 12.0 - i);
        r.set_arg("bft_rmax", 3.0 + 0.5 * i);
        r.set_arg("bkg_rbkg", 1.0 + 0.1 * i);
        if name == "chi" {
            r.x = (0..320).map(|i| 0.05 * f64::from(i)).collect();
            r.y = r.x.iter().map(|k| (4.4 * k).sin() / (1.0 + k)).collect();
            (r.i0, r.signal, r.stddev) = (None, None, None);
        }
        r
    };
    project.records = ["xmu", "chi", "xanes", "plain"]
        .into_iter()
        .enumerate()
        .map(of_kind)
        .collect();
    project.write(path).unwrap();
}

/// The number shown in the Autobk tab's field called `name`.
fn field(h: &Harness<'static, XafsViewApp>, name: &str) -> f64 {
    let shown = h.get_by_role_and_label(egui::accesskit::Role::SpinButton, name);
    let shown = shown.value().unwrap();
    shown.split(' ').next().unwrap().parse().unwrap()
}

/// A Run with nothing changed gives a group again, whatever ranges were set for
/// it: the fields hold what was set, and what was found only where that is auto,
/// also when "auto" is taken off, in the window or by the tools.
#[test]
fn a_run_with_nothing_changed_gives_the_group_again() {
    use feffit::xasdata::PreEdgeParams;
    use serde_json::json;
    type Ui = Harness<'static, XafsViewApp>;
    type Way<'a> = (&'a str, &'a dyn Fn(&mut Ui));
    // Dense at its end, for each eV of a range there to tell.
    let mut scan = CU_XMU.trim_end().to_owned();
    let last = scan.lines().next_back().unwrap().split_whitespace();
    let last: Vec<f64> = last.map(|v| v.parse().unwrap()).collect();
    for i in 1..=40 {
        let i = f64::from(i);
        scan += &format!("\n{} {}", last[0] + 0.25 * i, last[1] + 0.01 * i.sin());
    }
    let dir = folder("ownranges", &[("a.dat", &scan), ("b.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("a.dat"), dir.join("b.dat")]);
    h.state_mut().tab = Tab::Autobk;
    h.state_mut().session.selected.clear();
    settle(&mut h);
    let g = &h.state().session.groups[0];
    let auto = g.reduced_with.clone().unwrap();
    let e0 = g.e0.unwrap();
    let (start, end) = ((g.energy[0] - e0).round(), g.energy.last().unwrap() - e0);
    let end = end.round();
    let ranges = |pre1, pre2, norm1, norm2| PreEdgeParams {
        pre1: Some(pre1),
        pre2: Some(pre2),
        norm1: Some(norm1),
        norm2: Some(norm2),
        nnorm: Some(2),
        ..auto.pre.clone()
    };
    let cases = [
        ("auto", auto.pre.clone()),
        ("inside", ranges(-150.0, -30.0, 100.0, end - 100.0)),
        ("an end past", ranges(start - 9.0, -30.0, 100.0, end + 9.0)),
        ("before", ranges(start - 90.0, start - 40.0, 100.0, end)),
        ("past", ranges(-150.0, -30.0, end + 74.0, end + 121.0)),
        ("reversed", ranges(-30.0, -150.0, 500.0, 100.0)),
        (
            "past, reversed",
            ranges(-30.0, -150.0, end + 121.0, end + 74.0),
        ),
        (
            "one end set",
            PreEdgeParams {
                norm1: Some(200.0),
                ..auto.pre.clone()
            },
        ),
        (
            "one end set, the wrong way round",
            PreEdgeParams {
                pre1: Some(10.0),
                norm1: Some(end + 74.0),
                ..auto.pre.clone()
            },
        ),
        (
            "the order set",
            PreEdgeParams {
                nnorm: Some(3),
                ..auto.pre.clone()
            },
        ),
    ];
    let set = |h: &mut Ui, autobk: serde_json::Value| {
        let args = serde_json::from_value(json!({ "autobk": autobk })).unwrap();
        h.state_mut().apply_mcp_params(args).unwrap();
        h.run();
    };
    let run = |h: &mut Ui| {
        output_files::ask(h, |reply| crate::mcp::McpRequest::RunAutobk { reply }).unwrap();
    };
    let start = |h: &mut Ui| {
        h.get_by_label("Autobk Start").click();
        settle(h);
    };
    let by_tools = |h: &mut Ui| {
        for auto in [true, false] {
            let all = json!({"e0_auto": auto, "edge_step_auto": auto, "pre_norm_auto": auto});
            set(h, all);
        }
        run(h);
    };
    let by_hand = |h: &mut Ui| {
        set(h, json!({"pre_norm_auto": true}));
        h.get_by_label("auto pre/norm").click();
        settle(h);
        start(h);
    };
    let ways: [Way; 4] = [
        ("run_autobk", &run),
        ("Autobk Start", &start),
        ("auto taken off by set_params", &by_tools),
        ("auto taken off by hand", &by_hand),
    ];
    let made = |h: &Ui| {
        let g = &h.state().session.groups[0];
        let curves = [
            &g.pre_edge,
            &g.post_edge,
            &g.norm,
            &g.flat,
            &g.bkg,
            &g.chi,
            &g.chir_mag,
        ];
        let curves = curves.map(|c| c.clone().unwrap());
        ([g.e0, g.edge_step].map(Option::unwrap), curves)
    };
    let mut wrong = Vec::new();
    let mut shown = Vec::new();
    for (case, pre) in &cases {
        for (way, rerun) in ways {
            let p = feffit::xasdata::ReduceParams {
                pre: pre.clone(),
                ..auto.clone()
            };
            let again = |g: &mut _| crate::reduce_ui::reduce(g, &p).unwrap();
            h.state_mut().session.current = Some(1);
            h.state_mut().session.reduce(0, again).unwrap();
            settle(&mut h);
            h.state_mut().session.current = Some(0);
            settle(&mut h);
            let before = made(&h);
            shown.push((
                *case,
                ["Pre1", "Pre2", "Nor1", "Nor2"].map(|name| field(&h, name)),
                ["before the data", "past the data"]
                    .map(|note| h.query_all_by_label_contains(note).count()),
            ));
            rerun(&mut h);
            let after = made(&h);
            if after != before {
                let ([_, was], [_, is]) = (before.0, after.0);
                wrong.push(format!("{case}, {way}: edge step {was} is {is}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    for (case, fields, notes) in shown {
        let (_, set) = cases.iter().find(|(c, _)| *c == case).unwrap();
        for (field, set) in fields
            .iter()
            .zip([set.pre1, set.pre2, set.norm1, set.norm2])
        {
            assert!(set.is_none_or(|set| set == *field), "{case}: {fields:?}");
        }
        let past = usize::from(case.starts_with("past"));
        assert_eq!(notes, [usize::from(case == "before"), past], "{case}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[path = "../../../feffit/tests/common/range_cases.rs"]
mod range_cases;

/// The Autobk tab with "auto" taken off holds the values a saved project does,
/// and they give the group again.
#[test]
fn the_manual_values_are_those_a_project_saves() {
    use feffit::xasdata::{AthenaProject, PreEdgeParams, ReduceParams, normalize};
    let told = |p: &PreEdgeParams, step: Option<f64>| {
        let ranges = [p.pre1, p.pre2, p.norm1, p.norm2];
        (p.e0, step, ranges, p.nnorm)
    };
    let mut wrong = Vec::new();
    for (case, g) in range_cases::range_cases() {
        let groups = Groups::from(vec![g]);
        let g = &groups[0];
        let mut tab = ReductionUi::default();
        tab.follow_group(Some((Pick::of(&groups, Some(0)), g)));
        let manual = tab.manual_of(Some(g));
        tab.set_e0_auto(false, &manual);
        tab.set_step_auto(false, &manual);
        tab.set_pre_norm_auto(false, &manual);
        let shown = tab.pre_params();

        let fallback = ReduceParams::default();
        let saved = AthenaProject::from_groups([g], &fallback, "test").project;
        let step = saved.records[0].arg_f64("bkg_step");
        let saved = saved.to_groups(&fallback).groups.remove(0).params.pre;
        let (shown_as, saved_as) = (told(&shown, shown.step), told(&saved, step));
        if shown_as != saved_as {
            wrong.push(format!("{case}: {shown_as:?}, saved {saved_as:?}"));
        }

        let mut again = g.clone();
        normalize(&mut again, &shown).unwrap();
        let made =
            |g: &feffit::xasdata::XasGroup| (g.edge_step, g.pre_edge.clone(), g.post_edge.clone());
        if made(&again) != made(g) {
            let (was, is) = (g.edge_step, again.edge_step);
            wrong.push(format!("{case}: edge step {was:?} is {is:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A group of an Athena project shows its own settings when it is picked,
/// whatever its kind and whichever group the fields showed before.
#[test]
fn a_picked_group_shows_its_own_settings_whatever_its_kind() {
    let dir = folder("kinds", &[]);
    let path = dir.join("kinds.prj");
    write_kinds_project(&path);
    let mut h = harness();
    assert!(h.state_mut().load_athena(path));
    h.state_mut().tab = Tab::Autobk;
    settle(&mut h);
    assert_eq!(labels(&h), ["xmu", "chi", "xanes", "plain"]);
    let own = [
        [12.0, 3.0, 1.0],
        [11.0, 3.5, 1.1],
        [10.0, 4.0, 1.2],
        [9.0, 4.5, 1.3],
    ];
    for i in [3, 1, 0, 2, 1, 3, 0, 1] {
        h.state_mut().session.current = Some(i);
        h.run();
        let shown = ["kmax", "rmax", "Rbkg"].map(|name| field(&h, name));
        assert_eq!(shown, own[i], "{}", labels(&h)[i]);
    }

    // The k-weight is the one it was computed with, which no record tells.
    h.state_mut().session.current = Some(0);
    h.run();
    type_in(&mut h, "kweight", "3");
    h.key_press(egui::Key::Enter);
    h.run();
    for (i, kweight) in [(1, 2.0), (0, 3.0), (2, 2.0)] {
        h.state_mut().session.current = Some(i);
        h.run();
        assert_eq!(field(&h, "kweight"), kweight, "{}", labels(&h)[i]);
    }

    // A k-weight set for a record without one is no setting of the record.
    h.state_mut().session.current = Some(2);
    h.run();
    h.state_mut().reduction.kweight = 1;
    h.run();
    h.state_mut().session.current = Some(0);
    h.run();
    assert_eq!(field(&h, "kweight"), 1.0, "a value no group has yet stays");
    std::fs::remove_dir_all(dir).unwrap();
}

/// What the Autobk tab holds for a group, a name typed into Output file and a
/// setting it could not be reduced with, stays through a change of the list
/// that leaves the group on screen, and is not there for the group that takes
/// its place.
#[test]
fn the_autobk_fields_are_of_the_group_and_not_of_its_place() {
    let texts = [0.0, 1.0, 2.0].map(shifted);
    let names = ["a.dat", "b.dat", "c.dat"];
    let files: Vec<_> = names.into_iter().zip(texts.iter().map(|t| &**t)).collect();
    let dir = folder("ofgroup", &files);
    let mut h = harness();
    h.state_mut().session.folders.autobk_dir = Some(dir.join("out"));
    h.state_mut().reduction.spl_kmin = 6.0;
    load(&mut h, &names.map(|name| dir.join(name)));
    h.state_mut().tab = Tab::Autobk;
    h.state_mut().session.current = Some(1);
    h.run();
    let shown = |h: &Harness<'static, XafsViewApp>| {
        let name = h.get_by_label("Output file").accesskit_node().value();
        let current = h.state().session.current.unwrap();
        (
            labels(h)[current].clone(),
            name.unwrap(),
            field(h, "spline kmax"),
        )
    };
    let of = |group: &str, name: &str, kmax: f64| (group.to_owned(), name.to_owned(), kmax);
    assert_eq!(shown(&h), of("b", "b.chi", 14.0));
    type_in(&mut h, "spline kmax", "5");
    h.key_press(egui::Key::Enter);
    h.run();
    let line = h.state().status.line().to_owned();
    assert!(line.starts_with("AUTOBK failed for b: "), "{line}");
    h.get_by_label("Output file").click();
    h.run();
    h.get_by_label("Output file").type_text("-mine");
    h.run();
    let typed = of("b", "b.chi-mine", 5.0);
    assert_eq!(shown(&h), typed);

    for (at, up) in [(1, true), (0, false), (1, false), (2, true)] {
        assert!(h.state_mut().move_group(at, up));
        h.run();
        assert_eq!(shown(&h), typed, "moved from {at}");
    }
    h.state_mut().remove_group(0);
    h.run();
    assert_eq!(shown(&h), typed, "the group above removed");
    h.state_mut().remove_group(0);
    h.run();
    assert_eq!(shown(&h), of("c", "c.chi", 14.0), "itself removed");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A group of χ(k) alone is reduced from its χ(k), by an edited field and by
/// every run: the FT fields act on it, and those of the normalization and the
/// background say that they do not.
#[test]
fn a_group_of_chi_alone_is_reduced_from_its_chi() {
    use feffit::xasdata::AthenaProject;
    let dir = folder("chialone", &[]);
    let path = dir.join("kinds.prj");
    write_kinds_project(&path);
    let mut h = harness();
    assert!(h.state_mut().load_athena(path));
    h.state_mut().tab = Tab::Autobk;
    h.state_mut().session.folders.autobk_dir = Some(dir.clone());
    settle(&mut h);
    let enabled = |h: &Harness<'static, XafsViewApp>, name: &str| {
        let node = h.get_by_role_and_label(egui::accesskit::Role::SpinButton, name);
        !node.accesskit_node().is_disabled()
    };
    const NOTE: &str = "χ(k) only: FT and Back FT, no normalization or background";
    for (i, is_chi) in [(0, false), (1, true)] {
        h.state_mut().session.current = Some(i);
        h.run();
        let shown = ["Rbkg", "spline kmax", "kmax", "rmax"].map(|name| enabled(&h, name));
        assert_eq!(shown, [!is_chi, !is_chi, true, true], "{}", labels(&h)[i]);
        assert_eq!(h.query_by_label(NOTE).is_some(), is_chi);
        let theory = h.get_by_label("Load…").accesskit_node().is_disabled();
        assert_eq!(theory, is_chi);
    }

    // What the fields are to make of the group's χ(k).
    let before = h.state().session.groups[1].clone();
    let transformed = |h: &Harness<'static, XafsViewApp>, kmax: f64, rmax: f64| {
        let r = &h.state().reduction;
        assert_eq!((r.kmax, r.rmax), (kmax, rmax));
        let mut g = before.clone();
        let p = r.reduce_params();
        feffit::xasdata::Stages::Transform.run(&mut g, &p).unwrap();
        assert_ne!(g.chir_mag, before.chir_mag);
        let now = &h.state().session.groups[1];
        assert_eq!((&now.k, &now.chi), (&g.k, &g.chi));
        assert_eq!(now.chir_mag, g.chir_mag);
        assert_eq!(now.chiq_re, g.chiq_re);
        assert_eq!((now.e0, now.norm.is_some()), (g.e0, false));
    };
    type_in(&mut h, "kmax", "8");
    h.key_press(egui::Key::Enter);
    h.run();
    transformed(&h, 8.0, 3.5);
    let line = "χ(k) only, Fourier transforms (no background): 320 k-points";
    assert_eq!(h.state().status.line(), line);
    type_in(&mut h, "rmax", "2.5");
    h.key_press(egui::Key::Enter);
    h.run();
    transformed(&h, 8.0, 2.5);

    let saved = dir.join("saved.prj");
    h.state_mut().save_athena(&saved).unwrap();
    let project = AthenaProject::read(&saved).unwrap();
    let of = |key: &str| project.records.iter().map(|r| r.arg_f64(key)).collect();
    let (kmax, rmax): (Vec<_>, Vec<_>) = (of("fft_kmax"), of("bft_rmax"));
    assert_eq!(kmax, [12.0, 8.0, 10.0, 9.0].map(Some));
    assert_eq!(rmax, [3.0, 2.5, 4.0, 4.5].map(Some));

    h.state_mut().session.selected.clear();
    h.get_by_label("Autobk Start").click_accesskit();
    settle(&mut h);
    let line = h.state().status.line().to_owned();
    assert!(line.starts_with("χ(k) only, "), "{line}");
    let files = line.split_once("· saved ").unwrap().1;
    for file in files.split(" + ") {
        std::fs::remove_file(dir.join(file)).unwrap();
    }

    h.get_by_label("Multiple AUTOBK").click_accesskit();
    settle(&mut h);
    transformed(&h, 8.0, 2.5);
    let line = h.state().status.line();
    let told = "Multiple AUTOBK: reduced 4 group(s); saved 3 χ pair(s), \
                1 XANES normalized only, 1 χ(k) transformed only.";
    assert_eq!(line, told);
    for file in files.split(" + ") {
        assert!(dir.join(file).exists(), "{file}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A χ(k) standard that covers a part of its background's k is told for each
/// group once by every reduction, and is on screen for the current group as long
/// as it is so.
#[test]
fn a_standard_shorter_than_its_background_is_told_by_group() {
    use crate::mcp::McpRequest;
    use output_files::ask;
    use serde_json::json;
    const COVERS: &str = "the χ(k) standard of the background covers k 0.00 to 5.00 Å⁻¹ of ";
    fn told(text: &str) -> Vec<&str> {
        let of = |line| str::split_once(line, COVERS).map(|(before, _)| before);
        text.lines()
            .filter_map(of)
            .map(|before| before.rsplit("; ").next().unwrap())
            .collect()
    }
    fn on_panel(h: &Harness<'static, XafsViewApp>) -> bool {
        h.query_all_by_label_contains(COVERS).any(|n| {
            let n = n.accesskit_node();
            n.label().or_else(|| n.value()).unwrap().starts_with(COVERS)
        })
    }
    let texts = [0.0, 1.0, 2.0, 3.0].map(shifted);
    let names = ["a.dat", "b.dat", "c.dat", "d.dat"];
    let files: Vec<_> = names.into_iter().zip(texts.iter().map(|t| &**t)).collect();
    let dir = folder("shortstd", &files);
    let std_k = || (0..=100).map(|i| 0.05 * f64::from(i));
    let std_chi = |k: f64| (4.4 * k).sin() / (1.0 + k);
    let rows: String = std_k().map(|k| format!("{k} {}\n", std_chi(k))).collect();
    std::fs::write(dir.join("std.chi"), rows).unwrap();

    let mut h = harness();
    load(&mut h, &[dir.join("a.dat"), dir.join("b.dat")]);
    h.state_mut().tab = Tab::Autobk;
    h.state_mut().session.folders.autobk_dir = Some(dir.clone());
    h.state_mut().session.current = Some(0);
    h.state_mut().session.selected.clear();
    h.run();
    let theory = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let args = serde_json::from_value(args).unwrap();
        h.state_mut().apply_mcp_theory(&args).unwrap();
    };
    let set_rbkg = |h: &mut Harness<'static, XafsViewApp>, rbkg: &str| {
        type_in(h, "Rbkg", rbkg);
        h.key_press(egui::Key::Enter);
        h.run();
        let line = h.state().status.line();
        assert!(line.starts_with("AUTOBK preview: "), "{line}");
        let shown = on_panel(h);
        assert_eq!(told(line), ["a: "][..usize::from(shown)], "by hand");
        shown
    };
    assert!(!set_rbkg(&mut h, "1.1"), "no standard");
    theory(&mut h, json!({"path": dir.join("std.chi")}));
    assert!(set_rbkg(&mut h, "1.2") && set_rbkg(&mut h, "1.3"));

    h.get_by_label("Autobk Start").click_accesskit();
    settle(&mut h);
    let line = h.state().status.line();
    assert!(line.contains("saved "), "{line}");
    assert_eq!(told(line), ["a: "], "Autobk Start");
    let (_, files) = line.split_once("saved ").unwrap();
    let chi = files.split(" + ").next().unwrap();
    let text = std::fs::read_to_string(dir.join(chi)).unwrap();
    assert_eq!(told(&text), ["# "], "{chi}: {text}");
    let reply = ask(&mut h, |reply| McpRequest::RunAutobk { reply }).unwrap();
    assert_eq!(told(&reply), ["a: "], "run_autobk");

    let reply = ask(&mut h, |reply| McpRequest::RunMultiAutobk { reply }).unwrap();
    assert_eq!(told(&reply), ["a: ", "b: "], "run_multi_autobk");
    let line = h.state().status.line();
    assert!(line.contains(", 2 with a short χ(k) standard"), "{line}");

    let args = json!({"stage": [dir.join("c.dat"), dir.join("d.dat")], "start": true});
    let args = serde_json::from_value(args).unwrap();
    let reply = ask(&mut h, |reply| McpRequest::OpenData { args, reply }).unwrap();
    assert_eq!(told(&reply), ["c: ", "d: "], "open_data");
    let line = h.state().status.line();
    assert!(line.contains(", 2 with a short χ(k) standard"), "{line}");

    let watcher = |h: &mut Harness<'static, XafsViewApp>, action: &str| {
        let args = json!({"action": action, "dir": dir, "pattern": "w", "interval": 3600});
        let args = serde_json::from_value(args).unwrap();
        ask(h, |reply| McpRequest::Watcher { args, reply }).unwrap()
    };
    watcher(&mut h, "start");
    for name in ["w.001", "w.002"] {
        std::fs::write(dir.join(name), CU_XMU).unwrap();
        watcher(&mut h, "check");
    }
    let mut status = watcher(&mut h, "status");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while !status.contains(": 1 scan(s) imported") {
        assert!(std::time::Instant::now() < deadline, "{status}");
        status = watcher(&mut h, "status");
    }
    assert_eq!(told(&status), ["w_001: "], "a scan watched: {status}");
    watcher(&mut h, "stop");
    settle(&mut h);

    theory(&mut h, json!({"clear": true}));
    h.state_mut().session.current = Some(0);
    h.run();
    assert!(on_panel(&h), "still a's");
    theory(&mut h, json!({"clear": true}));
    assert!(!set_rbkg(&mut h, "1.4"), "reduced without the standard");

    let path = dir.join("short.prj");
    write_kinds_project(&path);
    let mut project = feffit::xasdata::AthenaProject::read(&path).unwrap();
    project.records[0].set_arg("bkg_stan", "chi");
    project.records[1].x = std_k().collect();
    project.records[1].y = std_k().map(std_chi).collect();
    project.write(&path).unwrap();
    let args = serde_json::from_value(json!({"action": "open", "path": path})).unwrap();
    let reply = ask(&mut h, |reply| McpRequest::Athena { args, reply }).unwrap();
    assert_eq!(told(&reply), ["xmu: "], "athena");
    let first = reply.lines().next().unwrap();
    let count = ", 1 with a short χ(k) standard";
    assert_eq!(first, format!("short.prj: read 4 record(s){count}."));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A background whose search gave up is told with the group that has it, on the
/// Autobk tab as well, and of no other group.
#[test]
fn a_background_whose_search_gave_up_is_told_by_group() {
    use crate::mcp::McpRequest;
    use feffit::xasdata::{ReduceParams, Stages, XasGroup};
    use output_files::ask;
    const GAVE_UP: &str = "the search for the background gave up after ";
    let above = |i: i32| f64::from(if i < 9 { 10 * i - 100 } else { 4 * i - 46 });
    let mu = |e: f64| {
        let k = (0.2624683 * e.max(0.0)).sqrt();
        let wave = 3.0 * (4.4 * k + 0.5).sin() * (-0.1 * k).exp() / (1.0 + k);
        0.2 + 1.0 / (1.0 + (-e / 1.5).exp()) + wave - 0.0005 * e.max(0.0)
    };
    let mut h = harness();
    h.state_mut().tab = Tab::Autobk;
    for label in ["a", "b"] {
        let energy = (0..27).map(|i| 8979.0 + above(i)).collect();
        let mut g = XasGroup::from_mu(label, energy, (0..27).map(|i| mu(above(i))).collect());
        let mut p = ReduceParams::default();
        (p.pre.e0, p.pre.step, p.autobk.nfft) = (Some(8979.0), Some(1.0), 512);
        Stages::Background.run(&mut g, &p).unwrap();
        assert!(g.chi.is_some());
        g.reduced_with.as_mut().unwrap().autobk.clamp_hi = 1000.0;
        h.state_mut().session.add_group(g);
    }
    let results = |h: &Harness<'static, XafsViewApp>| h.state().mcp_results_text();
    assert!(!results(&h).contains(GAVE_UP));

    let args = serde_json::json!({"mode": "calibrate", "group": "a", "from": 8979, "to": 8980});
    let args = serde_json::from_value(args).unwrap();
    let reply = ask(&mut h, |reply| McpRequest::Align { args, reply }).unwrap();
    let line = format!("a: {GAVE_UP}");
    for told in [reply, results(&h)] {
        assert_eq!(told.matches(GAVE_UP).count(), 1, "{told}");
        assert!(told.contains(&line), "{told}");
    }
    let on_panel = |current: usize| {
        h.state_mut().session.current = Some(current);
        h.run();
        h.query_all_by_label_contains(GAVE_UP).count()
    };
    assert_eq!([0, 1].map(on_panel), [1, 0]);
}

/// A window that lets nothing through is told with each group reduced behind it,
/// by every reduction and beside its curves, until it is reduced behind another.
#[test]
fn a_window_that_lets_nothing_through_is_told_by_group() {
    use crate::mcp::McpRequest as Ask;
    use feffit::xasdata::Window;
    use output_files::ask;
    use serde_json::{from_value, json};
    type App = Harness<'static, XafsViewApp>;
    const NOTES: [&str; 3] = [
        "the background was not fitted to χ(R) below rbkg: its dk must be",
        "χ(R) is 0 at every point: its dk must be",
        "χ(q) is 0 at every point: its dr must be",
    ];
    const COUNTED: [&str; 3] = [
        "with a background window that lets nothing through",
        "with a k window that leaves χ(R) at 0",
        "with an R window that leaves χ(q) at 0",
    ];
    fn told(text: &str, of: &[&str]) {
        for note in NOTES {
            let lines = text.lines().filter(|l| l.contains(note));
            let of_group = |(line, group): (&str, &&str)| line.contains(*group);
            assert!(lines.clone().zip(of).all(of_group), "{of:?}: {text}");
            assert_eq!(lines.count(), of.len(), "{note}: {text}");
        }
    }
    fn counted(text: &str, n: usize) {
        for what in COUNTED {
            assert!(text.contains(&format!(", {n} {what}")), "{what}: {text}");
        }
    }
    let texts = [0.0, 1.0, 2.0].map(shifted);
    let names = ["a.dat", "b.dat", "c.dat"];
    let files: Vec<_> = names.into_iter().zip(texts.iter().map(|t| &**t)).collect();
    let dir = folder("blankwindow", &files);
    let mut h = harness();
    load(&mut h, &[dir.join("a.dat"), dir.join("b.dat")]);
    h.state_mut().tab = Tab::Autobk;
    h.state_mut().session.folders.autobk_dir = Some(dir.clone());
    h.state_mut().session.current = Some(0);
    h.state_mut().session.selected.clear();
    h.run();
    let taper = |h: &mut App, width: f64| {
        let r = &mut h.state_mut().reduction;
        [r.spl_window, r.window, r.rwindow] = [Window::Kaiser; 3];
        [r.spl_dk, r.dk, r.dr] = [width; 3];
    };
    let by_hand = |h: &mut App, rbkg: &str| {
        type_in(h, "Rbkg", rbkg);
        h.key_press(egui::Key::Enter);
        h.run();
        let line = h.state().status.line().to_owned();
        assert!(line.starts_with("AUTOBK preview: "), "{line}");
        let beside = |note| {
            h.query_all_by_label_contains(note).any(|n| {
                let n = n.accesskit_node();
                n.label().or_else(|| n.value()).unwrap().starts_with(note)
            })
        };
        (line, NOTES.map(beside))
    };
    taper(&mut h, 0.1);
    let (line, beside) = by_hand(&mut h, "1.1");
    told(&line, &[]);
    assert_eq!(beside, [false; 3]);
    taper(&mut h, 0.0);
    let (line, beside) = by_hand(&mut h, "1.2");
    told(&line, &["a: "]);
    assert_eq!(beside, [true; 3]);

    let reply = ask(&mut h, |reply| Ask::RunAutobk { reply }).unwrap();
    told(&reply, &["a: "]);
    let (_, saved) = reply.split_once("saved ").unwrap();
    let chi = saved.split(" + ").next().unwrap();
    told(&std::fs::read_to_string(dir.join(chi)).unwrap(), &["# "]);

    let reply = ask(&mut h, |reply| Ask::RunMultiAutobk { reply }).unwrap();
    told(&reply, &["a: ", "b: "]);
    counted(&reply, 2);

    let args = json!({"stage": [dir.join("c.dat")], "start": true});
    let args = from_value(args).unwrap();
    let reply = ask(&mut h, |reply| Ask::OpenData { args, reply }).unwrap();
    told(&reply, &["c: "]);
    counted(&reply, 1);

    let watcher = |h: &mut App, action: &str| {
        let args = json!({"action": action, "dir": dir, "pattern": "w", "interval": 3600});
        let args = from_value(args).unwrap();
        ask(h, |reply| Ask::Watcher { args, reply }).unwrap()
    };
    watcher(&mut h, "start");
    for name in ["w.001", "w.002"] {
        std::fs::write(dir.join(name), CU_XMU).unwrap();
        watcher(&mut h, "check");
    }
    let mut status = watcher(&mut h, "status");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while !status.contains(": 1 scan(s) imported") {
        assert!(std::time::Instant::now() < deadline, "{status}");
        status = watcher(&mut h, "status");
    }
    told(&status, &["w_001: "]);
    watcher(&mut h, "stop");
    settle(&mut h);

    // Athena computes these windows with a taper of 0.1: a save tells so, and a
    // project read has it.
    let project = |h: &mut App, action: &str| {
        let args = json!({"action": action, "path": dir.join("blank.prj")});
        let args = from_value(args).unwrap();
        ask(h, |reply| Ask::Athena { args, reply }).unwrap()
    };
    let reply = project(&mut h, "save");
    assert!(reply.contains("which Athena computes a Kaiser window with"));
    told(&project(&mut h, "open"), &[]);

    h.state_mut().session.current = Some(0);
    h.run();
    taper(&mut h, 0.1);
    let (line, beside) = by_hand(&mut h, "1.3");
    told(&line, &[]);
    assert_eq!(beside, [false; 3]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// An E0 set outside the data stays set, as in larch, and whatever finds its
/// own in its place says so, once for each group, with both.
#[test]
fn an_e0_set_outside_the_data_is_told_by_group() {
    use serde_json::json;
    const OUTSIDE: &str = ": E0 5000.00 eV is outside its energies: computed at 89";
    fn told(text: &str) -> Vec<&str> {
        let of = |line| str::split_once(line, OUTSIDE).map(|(before, _)| before);
        text.lines()
            .filter_map(of)
            .map(|before| before.rsplit("; ").next().unwrap())
            .collect()
    }
    let mut bench = ToolBench::new("e0told");
    let dir = bench.dir.clone();
    let count = |reply: &str, n: usize| {
        let first = reply.lines().next().unwrap();
        let want = format!(", {n} with an E₀ set outside the data");
        assert!(first.contains(&want), "{reply}");
    };
    bench.set_windows(false);
    let on_panel = |bench: &ToolBench| {
        let note = OUTSIDE.trim_start_matches(": ");
        bench.h.query_all_by_label_contains(note).count()
    };
    bench
        .call("select_groups", &json!({"indices": [0]}))
        .unwrap();
    bench.h.run();
    assert_eq!(on_panel(&bench), 0);

    bench
        .call("set_params", &json!({"autobk": {"e0": 5000}}))
        .unwrap();
    let reply = bench.call("run_autobk", &json!({})).unwrap();
    assert_eq!(told(&reply), ["cu_000"], "run_autobk: {reply}");
    assert_eq!(told(bench.h.state().status.line()), ["cu_000"]);
    let g = &bench.h.state().session.groups[0];
    assert_eq!(g.reduced_with.as_ref().unwrap().pre.e0, Some(5000.0));
    assert_eq!(bench.h.state().reduction.pre_params().e0, Some(5000.0));

    let reply = bench.call("run_multi_autobk", &json!({})).unwrap();
    assert_eq!(told(&reply), ["cu_000", "cu_001", "cu_002"], "{reply}");
    count(&reply, 3);
    bench.h.run();
    assert_eq!(
        on_panel(&bench),
        1,
        "the current group's, on the Autobk tab"
    );

    bench.h.state_mut().tab = Tab::Autobk;
    type_in(&mut bench.h, "Rbkg", "1.2");
    bench.h.key_press(egui::Key::Enter);
    bench.h.run();
    let line = bench.h.state().status.line().to_owned();
    assert!(line.starts_with("AUTOBK preview: "), "{line}");
    assert_eq!(told(&line), ["cu_000"], "a field changed by hand");

    let cut = json!({"action": "remove_range", "side": "between", "e1": 9100, "e2": 9105});
    let reply = bench.call("edit_mu", &cut).unwrap();
    assert_eq!(told(&reply), ["cu_000"], "edit_mu: {reply}");

    let path = dir.join("outside.prj");
    let project = |action| json!({"action": action, "path": path});
    bench.call("athena", &project("save")).unwrap();
    let mut saved = feffit::xasdata::AthenaProject::read(&path).unwrap();
    saved.records[0].set_arg("bkg_e0", 5000.0);
    saved.write(&path).unwrap();
    let reply = bench.call("athena", &project("open")).unwrap();
    assert_eq!(told(&reply), ["cu_000"], "athena: {reply}");
    count(&reply, 1);

    let raw = json!({"clear": true, "stage": [dir.join("raw.dat")], "start": true});
    let reply = bench.call("open_data", &raw).unwrap();
    assert_eq!(told(&reply), ["raw"], "open_data: {reply}");
    count(&reply, 1);

    bench
        .call("set_params", &json!({"autobk": {"e0_auto": true}}))
        .unwrap();
    let reply = bench.call("run_multi_autobk", &json!({})).unwrap();
    assert!(told(&reply).is_empty(), "{reply}");
    assert!(!reply.contains("outside the data"), "{reply}");
    bench.h.run();
    assert_eq!(on_panel(&bench), 0);

    // Moved with its foil, a group keeps the E0 set for it.
    let e0 = json!({"autobk": {"e0": 8979}});
    bench.call("set_params", &e0).unwrap();
    let reply = bench.call("run_multi_autobk", &json!({})).unwrap();
    assert!(!reply.contains("outside"), "{reply}");
    bench.h.state_mut().session.change(1, |g| {
        let (mu, e0, athena) = (g.mu.clone(), None, None);
        g.reference = Some(feffit::xasdata::Reference { mu, e0, athena });
    });
    let mut moved = |by: i32| {
        let args = json!({"mode": "calibrate", "compare": "reference", "group": "cu_001",
            "from": 8979, "to": 8979 + by});
        bench.call("align", &args).unwrap()
    };
    let reply = moved(1);
    assert_eq!(reply.lines().count(), 1, "{reply}");
    let reply = moved(1000);
    let note = "cu_001: E0 8979.00 eV is outside its energies: computed at 99";
    assert!(reply.lines().last().unwrap().starts_with(note), "{reply}");
    assert!(bench.h.state().status.text(Some(1)).contains(note));
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// An edit that would take every point of a group is refused, by its button and
/// by its tool alike, and what the group holds stays.
#[test]
fn an_edit_that_would_leave_no_point_is_refused() {
    let mut bench = ToolBench::new("nonesleft");
    let current = bench.h.state().session.current.unwrap();
    let held = |bench: &ToolBench, i: usize| {
        let g = &bench.h.state().session.groups[i];
        (g.energy.clone(), g.e0, g.chi.clone())
    };
    let before = held(&bench, current);
    let ev = |e: f64| feffit::digits::given(e, format!("{e:.2}"));
    let (first, last) = (before.0[0], *before.0.last().unwrap());
    let (from, to) = (ev(first), ev(last));
    let measured = format!("would leave no point of the spectrum, measured from {from} to {to} eV");
    let past = last + 100.0;
    let edits = [
        (
            json!({"action": "trim", "lo": 1, "hi": 2}),
            CleanAction::Trim(1.0, 2.0),
            "trimming to 1.00 to 2.00 eV",
        ),
        (
            json!({"action": "trim", "lo": past + 1.0, "hi": past}),
            CleanAction::Trim(past + 1.0, past),
            "trimming to ",
        ),
        (
            json!({"action": "remove_range", "side": "above", "e1": 1}),
            CleanAction::DeglitchRange(feffit::xasdata::RangeSide::Above, 1.0, 0.0),
            "removing the points from 1.00 eV (e1) up",
        ),
    ];
    for (args, pressed, asked) in edits {
        let by_tool = bench.call("edit_mu", &args).expect_err("no point left");
        assert!(by_tool.contains(asked), "{args}: {by_tool}");
        assert!(by_tool.contains(&measured), "{args}: {by_tool}");
        let app = bench.h.state_mut();
        let by_button = app.dispatch_clean_action(pressed).0.unwrap_err();
        assert_eq!(by_button, by_tool);
        assert!(held(&bench, current) == before, "{args}: the group changed");
        assert!(!bench.h.state().session.can_undo(current), "{args}");
    }

    let app = bench.h.state_mut();
    app.edit_xmu.open = true;
    bench.h.run();
    let spin = egui::accesskit::Role::SpinButton;
    for (bound, typed) in [(first, "1"), (last, "2")] {
        let shows = move |v: String| {
            let v = v.strip_suffix(" eV").and_then(|v| v.parse::<f64>().ok());
            v.is_some_and(|v| (v - bound).abs() < 0.01)
        };
        bench
            .h
            .get_by(move |n| n.role() == spin && n.value().is_some_and(shows))
            .focus();
        bench.h.run();
        let all = egui::Modifiers::COMMAND;
        bench.h.key_press_modifiers(all, egui::Key::A);
        bench.h.event(egui::Event::Text(typed.to_owned()));
        bench.h.run();
    }
    click(&mut bench.h, "Trim to window");
    let line = bench.h.state().status.line();
    assert!(line.contains(&measured), "{line}");
    assert!(held(&bench, current) == before, "the group changed");

    // Every point of a scan that is not a number is a glitch.
    let app = bench.h.state_mut();
    app.session.change(1, |g| g.mu.fill(f64::NAN));
    app.session.change(2, |g| g.mu[40] += 50.0);
    app.session.selected = [0, 1, 2].into();
    let dead = held(&bench, 1).0;
    let many = held(&bench, 2).0.len();
    let why = "cu_001: removing the glitches found at 10σ (nsig) would leave no point";
    let reply = bench
        .call("deglitch", &json!({"nsig": 10, "apply": true}))
        .unwrap();
    assert!(reply.contains(why), "{reply}");
    assert!(reply.contains("across 1/3 group(s)"), "{reply}");
    assert_eq!(held(&bench, 1).0, dead);
    assert_eq!(held(&bench, 2).0.len(), many - 1);

    bench.h.state_mut().session.change(2, |g| g.mu[40] += 50.0);
    click(&mut bench.h, "Remove in 3 checked groups");
    let line = bench.h.state().status.line();
    assert!(
        line.contains(&format!("; 1 failed (first: {why}")),
        "{line}"
    );
    assert!(line.contains("across 1/3 group(s)"), "{line}");
    assert_eq!(held(&bench, 1).0, dead);
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// After a tool replaced the current group, setting a field back to the
/// value of the last refit runs the reduction again: the group no longer
/// holds what that refit made.
#[test]
fn a_refit_after_a_tool_changed_the_group_is_not_skipped() {
    let dir = folder("refit", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    h.state_mut().tab = Tab::Autobk;
    h.run();
    let spin = egui::accesskit::Role::SpinButton;
    let set_kmax = |h: &mut Harness<'static, XafsViewApp>, v: &str| {
        h.get_by_role_and_label(spin, "kmax").click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.key_press(egui::Key::Backspace);
        h.get_by_role_and_label(spin, "kmax").type_text(v);
        h.key_press(egui::Key::Enter);
        h.run();
    };
    let kmax = |h: &Harness<'static, XafsViewApp>| {
        h.state().session.groups[0]
            .reduced_with
            .as_ref()
            .unwrap()
            .ft
            .kmax
    };
    let before = h.state().session.groups[0].clone();
    set_kmax(&mut h, "12");
    assert_eq!(kmax(&h), 12.0);
    h.state_mut()
        .apply_group_changes(vec![GroupChange::Replace(0, before.clone())]);
    h.run();
    assert_eq!(kmax(&h), before.reduced_with.as_ref().unwrap().ft.kmax);
    set_kmax(&mut h, "12");
    assert_eq!(kmax(&h), 12.0);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A number typed in the Autobk tab is of the group it was typed for, however
/// its field is left, and the fields show what the current group was made with.
#[test]
fn a_typed_setting_goes_to_the_group_it_was_typed_for() {
    use crate::mcp::McpRequest;
    type App = Harness<'static, XafsViewApp>;
    type Leave = fn(&mut App);
    type Made = &'static [(&'static str, f64)];
    let ways: [(&str, Leave, Made); 8] = [
        (
            "Enter",
            |h| h.key_press(egui::Key::Enter),
            &[("a", 1.7), ("b", 1.0)],
        ),
        (
            "Tab",
            |h| h.key_press(egui::Key::Tab),
            &[("a", 1.7), ("b", 1.0)],
        ),
        (
            "another tab",
            |h| h.get_by_label("Feff").click(),
            &[("a", 1.7), ("b", 1.0)],
        ),
        (
            "another window of the desktop",
            |h| {
                h.input_mut().focused = false;
                h.input_mut().events.push(egui::Event::WindowFocused(false));
            },
            &[("a", 1.7), ("b", 1.0)],
        ),
        (
            "another group picked",
            |h| {
                let (reply, _) = tokio::sync::oneshot::channel();
                let request = McpRequest::SelectGroups {
                    indices: vec![1.into()],
                    reply,
                };
                let ctx = h.ctx.clone();
                h.state_mut().handle_mcp_request(request, &ctx);
            },
            &[("a", 1.7), ("b", 1.0)],
        ),
        (
            "its group removed",
            |h| {
                let (reply, _) = tokio::sync::oneshot::channel();
                let request = McpRequest::RemoveGroups {
                    indices: vec![0.into()],
                    reply,
                };
                let ctx = h.ctx.clone();
                h.state_mut().handle_mcp_request(request, &ctx);
            },
            &[("b", 1.0)],
        ),
        (
            "Start pressed, of the group checked",
            |h| {
                h.state_mut().session.selected = [1].into();
                h.get_by_label("Autobk Start").click();
            },
            &[("a", 1.7), ("b", 1.7)],
        ),
        (
            "Start over MCP, of the group checked",
            |h| {
                h.state_mut().session.selected = [1].into();
                assert!(h.state_mut().run_reduction());
            },
            &[("a", 1.7), ("b", 1.7)],
        ),
    ];
    let dir = folder("typed", &[("a.dat", CU_XMU), ("b.dat", &shifted(-2.0))]);
    let made = |h: &App| -> Vec<(String, f64)> {
        let groups = h.state().session.groups.iter();
        let rbkg = |g: &feffit::xasdata::XasGroup| g.reduced_with.as_ref().unwrap().autobk.rbkg;
        groups.map(|g| (g.label.clone(), rbkg(g))).collect()
    };
    let left = |leave: Leave, wanted: Made| {
        let mut h = harness();
        load(&mut h, &[dir.join("a.dat"), dir.join("b.dat")]);
        h.state_mut().session.current = Some(0);
        h.state_mut().tab = Tab::Autobk;
        h.run();
        let spin = egui::accesskit::Role::SpinButton;
        h.get_by_role_and_label(spin, "Rbkg").click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.step();
        h.get_by_role_and_label(spin, "Rbkg").type_text("1.7");
        h.step();
        let typing = made(&h);
        leave(&mut h);
        settle(&mut h);
        h.input_mut().focused = true;
        h.state_mut().tab = Tab::Autobk;
        settle(&mut h);
        let now = made(&h);
        let shown = h.get_by_role_and_label(spin, "Rbkg").value().unwrap();
        let of = &now[h.state().session.current.unwrap()];
        let same = shown.trim_end_matches(" Å").parse() == Ok(of.1);
        let wanted: Vec<_> = wanted.iter().map(|&(l, r)| (l.to_owned(), r)).collect();
        let good = typing.iter().all(|(_, r)| *r == 1.0) && now == wanted && same;
        (!good).then(|| format!("{typing:?} then {now:?}, not {wanted:?}; {shown} shown"))
    };
    let found: Vec<String> = std::thread::scope(|s| {
        let left = &left;
        let runs = ways.map(|(how, leave, made)| (how, s.spawn(move || left(leave, made))));
        runs.into_iter()
            .filter_map(|(how, run)| Some(format!("{how}: {}", run.join().unwrap()?)))
            .collect()
    });
    assert!(found.is_empty(), "{}", found.join("\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// MCP requests handled in one frame do what they do in a frame each: those
/// after a group was picked work with that group's settings, and a number
/// being typed is of the group it was typed for.
#[test]
fn requests_in_one_frame_leave_what_they_leave_apart() {
    use crate::mcp::McpRequest;
    let dir = folder("oneframe", &[("a.dat", CU_XMU), ("b.dat", &shifted(-2.0))]);
    let made = |typed: bool, apart: bool| -> Vec<(f64, f64)> {
        let mut h = harness();
        load(&mut h, &[dir.join("a.dat"), dir.join("b.dat")]);
        let app = h.state_mut();
        app.session.current = Some(1);
        app.reduction.rbkg = 1.4;
        assert!(app.recompute_reduction(1));
        h.state_mut().session.current = Some(0);
        h.state_mut().tab = Tab::Autobk;
        h.run();
        if typed {
            type_in(&mut h, "Rbkg", "1.7");
        }
        let set = serde_json::json!({ "autobk": { "kmin": 3.0 } });
        let set = Box::new(serde_json::from_value(set).unwrap());
        let reply = || tokio::sync::oneshot::channel().0;
        let requests = [
            McpRequest::SelectGroups {
                indices: vec![1.into()],
                reply: reply(),
            },
            McpRequest::SetParams {
                args: set,
                reply: reply(),
            },
            McpRequest::RunAutobk { reply: reply() },
        ];
        let ctx = h.ctx.clone();
        for request in requests {
            h.state_mut().handle_mcp_request(request, &ctx);
            if apart {
                h.step();
            }
        }
        settle(&mut h);
        let with = h.state().session.groups.iter().map(|g| {
            let p = g.reduced_with.as_ref().unwrap();
            (p.autobk.rbkg, p.ft.kmin)
        });
        with.collect()
    };
    for (typed, rbkg) in [(false, 1.0), (true, 1.7)] {
        let wanted = vec![(rbkg, 2.0), (1.4, 3.0)];
        let made = (made(typed, false), made(typed, true));
        assert_eq!(made, (wanted.clone(), wanted), "typed {typed}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn moving_the_ft_window_leaves_chi_as_it_is() {
    let dir = folder("ftwin", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let before = h.state().session.groups[0].clone();
    let app = h.state_mut();
    app.reduction.kmin = 3.0;
    app.reduction.kmax = 10.0;
    assert!(app.recompute_reduction(0));
    let after = &h.state().session.groups[0];
    assert_eq!(after.chi, before.chi);
    assert_ne!(after.chir_mag, before.chir_mag);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_job_result_follows_its_group_moved_while_the_job_runs() {
    let dir = folder("moved", &[("cu.dat", CU_XMU), ("short5.dat", SHORT)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("short5.dat")]);
    let app = h.state_mut();
    assert!(app.run_multi_autobk());
    assert!(app.move_group(0, false));
    settle(&mut h);
    assert_eq!(labels(&h), ["short5", "cu"]);
    h.get_by_label_contains(
        "Multiple AUTOBK: reduced 1 group(s); saved 1 χ pair(s); 1 failed (first: short5:",
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_job_result_for_a_group_removed_while_the_job_runs_is_dropped() {
    let dir = folder("removed", &[("cu.dat", CU_XMU), ("short5.dat", SHORT)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("short5.dat")]);
    let app = h.state_mut();
    assert!(app.run_multi_autobk());
    app.remove_group(0);
    settle(&mut h);
    assert_eq!(labels(&h), ["short5"]);
    h.get_by_label_contains("1 dropped (group changed or removed); 1 failed (first: short5:");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A group a tool or an edit changed while AUTOBK ran keeps the change; the
/// job's result for it, made from the group before, is dropped.
#[test]
fn a_change_made_while_the_job_runs_stands() {
    let dir = folder("changed", &[("cu.dat", CU_XMU), ("short5.dat", SHORT)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("short5.dat")]);
    let chi = || {
        let out = std::fs::read_dir(&dir).unwrap().flatten();
        let chi = out.filter(|f| f.path().extension().is_some_and(|x| x == "chi"));
        chi.map(|f| f.file_name()).collect::<Vec<_>>()
    };
    let loaded = chi();
    let app = h.state_mut();
    assert!(app.run_multi_autobk());
    let mut renamed = app.session.groups[0].clone();
    renamed.label = "cu, by a tool".into();
    app.apply_group_changes(vec![GroupChange::Replace(0, renamed)]);
    settle(&mut h);
    assert_eq!(labels(&h), ["cu, by a tool", "short5"]);
    h.get_by_label_contains("saved 0 χ pair(s), 1 dropped (group changed or removed); 1 failed");
    assert_eq!(chi(), loaded, "no χ of a dropped result");

    // An edit of μ(E) on the current group, not through a tool.
    let app = h.state_mut();
    app.session.current = Some(0);
    let n = app.session.groups[0].energy.len();
    assert!(app.run_multi_autobk());
    let e = app.session.groups[0].energy[n - 1];
    app.apply_clean_action(CleanAction::Trim(f64::NEG_INFINITY, e - 1.0))
        .unwrap();
    settle(&mut h);
    assert_eq!(h.state().session.groups[0].energy.len(), n - 1);
    h.get_by_label_contains("1 dropped (group changed or removed)");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A scan whose Iₜ read 0 at one point 300 eV above the edge is imported and
/// normalized; only its background is refused, with the energy to look at, and
/// the scans beside it are reduced.
#[test]
fn a_dead_point_above_the_edge_costs_a_scan_its_background_alone() {
    const DEAD: &str = "9278.8";
    let cu = foil_scan(0.0, 0.0);
    let dead: Vec<String> = cu
        .lines()
        .map(|l| match l.split_whitespace().collect::<Vec<_>>()[..] {
            [e, i0, _, iref] if e == DEAD => format!("{e} {i0} 0 {iref}"),
            _ => l.to_owned(),
        })
        .collect();
    assert_eq!(dead.iter().filter(|l| l.contains(" 0 ")).count(), 1);
    let dir = folder(
        "deadabove",
        &[("cu.dat", &cu), ("dead.dat", &dead.join("\n"))],
    );
    let refused = "1 failed (first: dead: mu at energy 9278.8";
    let alone = |h: &Harness<'static, XafsViewApp>, i: usize| {
        let g = &h.state().session.groups[i];
        assert_eq!(g.label, "dead");
        let norm = g.norm.as_ref().expect("normalized");
        let missing = norm.iter().filter(|v| !v.is_finite()).count();
        assert_eq!((missing, norm.len()), (1, g.energy.len()));
        assert!(g.edge_step.is_some_and(f64::is_finite));
        assert!(g.bkg.is_none() && g.k.is_none() && g.chi.is_none() && g.r.is_none());
    };
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("dead.dat")]);
    h.get_by_label_contains("AUTOBK reduced 1, saved 1 χ pair(s) (0 not written);");
    h.get_by_label_contains(refused);
    h.get_by_label_contains("remove the point, or clamp the counts when the file is read");
    alone(&h, 1);

    click(&mut h, "Autobk");
    h.get_by_label("Multiple AUTOBK").click();
    settle(&mut h);
    h.get_by_label_contains("Multiple AUTOBK: reduced 1 group(s); saved 1 χ pair(s);");
    h.get_by_label_contains(refused);
    alone(&h, 1);

    // A slider reduces the group it is moved for.
    let app = h.state_mut();
    app.session.current = Some(1);
    app.reduction.rbkg += 0.1;
    assert!(!app.recompute_reduction(1));
    let line = app.status.line().to_owned();
    assert!(
        line.starts_with("AUTOBK failed for dead: mu at energy 9278.8"),
        "{line}"
    );
    alone(&h, 1);

    let app = h.state_mut();
    app.session.selected = [0, 1].into_iter().collect();
    let out = dir.join("both.prj");
    app.save_athena(&out).unwrap();
    assert!(app.load_athena(out));
    settle(&mut h);
    let groups = &h.state().session.groups;
    assert_eq!(groups.len(), 4);
    assert!(groups[2].k.is_some());
    alone(&h, 3);

    let chi = std::fs::read_dir(&dir).unwrap().flatten();
    let mut chi: Vec<_> = chi
        .map(|f| f.file_name().into_string().unwrap())
        .filter(|f| f.ends_with(".chi"))
        .collect();
    chi.sort();
    assert_eq!(chi, ["cuk.chi", "cur.chi"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// `CU_XMU` with its energies moved by `de`.
fn shifted(de: f64) -> String {
    CU_XMU
        .lines()
        .map(
            |l| match l.split_whitespace().next().map(str::parse::<f64>) {
                Some(Ok(e)) => {
                    let rest = l
                        .trim_start()
                        .split_once(char::is_whitespace)
                        .map_or("", |r| r.1);
                    format!("{} {rest}", e + de)
                }
                _ => l.to_owned(),
            },
        )
        .collect::<Vec<_>>()
        .join("\n")
}

/// `scan` without some of its rows: on a grid of its own it leaves a misfit
/// against the whole one, and with it an uncertainty.
fn thinned(scan: &str) -> String {
    let kept = (scan.lines().enumerate()).filter(|(i, l)| l.starts_with('#') || i % 50 != 0);
    kept.map(|(_, l)| l).collect::<Vec<_>>().join("\n")
}

/// A scan with I0, Iₜ and I_ref columns: the sample is Cu μ(E) moved by
/// `chemical` eV, the foil Cu μ(E), and the energies are read `miscal` eV
/// low, as a drifted monochromator reads them.
fn foil_scan(chemical: f64, miscal: f64) -> String {
    let (e, mu): (Vec<f64>, Vec<f64>) = CU_XMU
        .lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace().map(str::parse::<f64>);
            Some((w.next()?.ok()?, w.next()?.ok()?))
        })
        .unzip();
    let cu = |x: f64| feffit::xasdata::interp_linear(&[x], &e, &mu)[0];
    let mut text = "# energy i0 it iref\n".to_owned();
    for &x in &e[20..e.len() - 20] {
        let it = 1e5 * (-cu(x + chemical)).exp();
        let iref = it * (-cu(x)).exp();
        text.push_str(&format!("{} 100000 {it} {iref}\n", x - miscal));
    }
    text
}

/// Align by reference fits the foils, not the samples, and shifts each
/// group by its foil's shift.
#[test]
fn aligning_by_reference_moves_each_group_by_its_foil() {
    use crate::mcp::AlignArgs;
    let dir = folder(
        "foil",
        &[
            ("a.dat", &foil_scan(0.0, 0.0)),
            ("b.dat", &foil_scan(3.0, 1.5)),
        ],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("a.dat"), dir.join("b.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    assert!(app.session.groups.iter().all(|g| g.reference.is_some()));
    let args = |compare: &str, apply| AlignArgs {
        mode: None,
        compare: Some(compare.into()),
        standard: Some("a".into()),
        data: Some(vec!["b".into()]),
        apply: Some(apply),
        emin: None,
        emax: None,
        smooth: None,
        group: None,
        from: None,
        to: None,
    };
    let shift = |msg: &str| -> f64 {
        let at = msg.find("shift ").unwrap() + 6;
        msg[at..]
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    let r = app
        .align
        .apply_mcp(&app.session.groups, &fallback, &args("mu", false));
    let by_mu = shift(&app.apply_group_tool(r).unwrap());
    assert!((by_mu - 4.5).abs() < 0.1, "{by_mu}");
    let r = app
        .align
        .apply_mcp(&app.session.groups, &fallback, &args("reference", true));
    let by_foil = shift(&app.apply_group_tool(r).unwrap());
    assert!((by_foil - 1.5).abs() < 0.1, "{by_foil}");
    assert!((app.session.groups[1].energy_shift - by_foil).abs() < 1e-12);

    use feffit::xasdata::process::align::AlignWith;
    let (_, from) = AlignWith::Reference.edge(&app.session.groups[1]).unwrap();
    let r = app.align.apply_mcp(
        &app.session.groups,
        &fallback,
        &AlignArgs {
            mode: Some("calibrate".into()),
            compare: Some("reference".into()),
            standard: None,
            data: None,
            apply: None,
            emin: None,
            emax: None,
            smooth: None,
            group: Some("b".into()),
            from: None,
            to: Some(8981.0.into()),
        },
    );
    let msg = app.apply_group_tool(r).unwrap();
    assert!(msg.starts_with("b calibrated by its foil"), "{msg}");
    let b = &app.session.groups[1];
    assert!((b.energy_shift - by_foil - (8981.0 - from)).abs() < 1e-9);
    let (_, edge) = AlignWith::Reference.edge(b).unwrap();
    assert!((edge - 8981.0).abs() < 1e-6, "{edge}");
    let e0 = b.e0.unwrap();
    assert!(
        (e0 - (8981.0 - 3.0)).abs() < 0.5,
        "found on b's own edge: {e0}"
    );

    // Saved to Athena and opened again, each group keeps its foil and shift.
    app.session.selected = [0, 1].into_iter().collect();
    let out = dir.join("pair.prj");
    let msg = app.save_athena(&out).unwrap();
    assert!(
        msg.starts_with("Saved 2 group(s) with 2 reference foil(s)"),
        "{msg}"
    );
    let before = app.session.groups.clone();
    assert!(app.load_athena(out));
    settle(&mut h);
    let again = &h.state().session.groups;
    assert_eq!(again.len(), 4, "the foils are read into their groups");
    for (was, now) in before.iter().zip(&again[2..]) {
        assert_eq!(now.label, was.label);
        assert_eq!(now.energy_shift, was.energy_shift);
        let foil = |g: &XasGroup| g.reference.as_ref().map(|r| r.mu.clone());
        assert_eq!(foil(now), foil(was));
        let moved = now.energy.iter().zip(&was.energy);
        assert!(moved.into_iter().all(|(a, b)| (a - b).abs() < 1e-9));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The Align window fits over its range and on smoothed derivatives or not,
/// as MCP asks and as its checkbox sets.
#[test]
fn the_align_fit_takes_its_range_and_smoothing() {
    use crate::mcp::AlignArgs;
    use feffit::xasdata::process::align::{AlignFit, AlignWith, align_groups};
    let mut i = 0.0_f64;
    let noisy: Vec<String> = CU_XMU
        .lines()
        .map(|l| {
            let w: Vec<f64> = l.split_whitespace().map_while(|x| x.parse().ok()).collect();
            if w.len() < 2 {
                return l.to_owned();
            }
            i += 1.0;
            let mu = 0.83 * w[1] + 0.01 + 0.002 * (0.9 * i).sin();
            format!("{} {mu}", w[0] - 2.25)
        })
        .collect();
    let dir = folder(
        "alignfit",
        &[("cu.dat", CU_XMU), ("noisy.dat", &noisy.join("\n"))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("noisy.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let fit = |h: &mut Harness<'static, XafsViewApp>,
               emin: Option<f64>,
               emax: Option<f64>,
               smooth: Option<bool>| {
        let app = h.state_mut();
        let r = app.align.apply_mcp(
            &app.session.groups,
            &fallback,
            &AlignArgs {
                mode: None,
                compare: None,
                standard: Some("cu".into()),
                data: Some(vec!["noisy".into()]),
                apply: Some(false),
                emin: emin.map(Into::into),
                emax: emax.map(Into::into),
                smooth,
                group: None,
                from: None,
                to: None,
            },
        );
        app.apply_group_tool(r)
    };
    let want = |h: &Harness<'static, XafsViewApp>, fit: AlignFit| {
        let g = &h.state().session.groups;
        let a = align_groups(&g[0], &g[1], AlignWith::Mu, &fit).unwrap();
        format!("noisy: shift {:+.4}", a.shift)
    };
    let plain = AlignFit {
        smooth: false,
        ..AlignFit::default()
    };
    let smoothed = fit(&mut h, None, None, None).unwrap();
    assert!(
        smoothed.starts_with(&want(&h, AlignFit::default())),
        "{smoothed}"
    );
    let unsmoothed = fit(&mut h, None, None, Some(false)).unwrap();
    assert!(unsmoothed.starts_with(&want(&h, plain)), "{unsmoothed}");
    assert_ne!(want(&h, plain), want(&h, AlignFit::default()));
    let short = AlignFit {
        range: (-20.0, 10.0),
        ..plain
    };
    let msg = fit(&mut h, Some(-20.0), Some(10.0), None).unwrap();
    assert!(msg.starts_with(&want(&h, short)), "{msg}");
    let e = fit(&mut h, Some(10.0), Some(10.5), None).unwrap_err();
    assert!(
        e.contains("noisy: the alignment range holds fewer than 2 points"),
        "{e}"
    );
    fit(&mut h, Some(-20.0), Some(50.0), None).unwrap();
    h.run();
    click(&mut h, "Smoothed derivative");
    let msg = fit(&mut h, None, None, None).unwrap();
    assert!(msg.starts_with(&want(&h, AlignFit::default())), "{msg}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A shift typed over the fitted one has neither the fit's uncertainty nor
/// its scale beside it.
#[test]
fn a_shift_edited_by_hand_is_not_shown_with_the_fits_error() {
    use feffit::xasdata::process::align::{AlignFit, AlignWith, align_groups};
    let dir = folder(
        "alignedit",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let app = h.state_mut();
    let fallback = app.reduction.reduce_params();
    let args = serde_json::json!({"standard": "cu", "data": ["low"], "apply": false});
    app.align
        .apply_mcp(
            &app.session.groups,
            &fallback,
            &serde_json::from_value(args).unwrap(),
        )
        .unwrap();
    let g = &app.session.groups;
    let a = align_groups(&g[0], &g[1], AlignWith::Mu, &AlignFit::default()).unwrap();
    let scale = format!("{:.4}", a.scale);
    h.run();
    h.get_by_label(&scale);
    h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "low")
        .click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "low")
        .type_text("1.5");
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(h.query_by_label(&scale).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Cu μ(E) mixed with itself moved up 3 eV, `x` of the first, on Cu's points.
fn cu_mixture(x: f64) -> String {
    let (e, mu): (Vec<f64>, Vec<f64>) = CU_XMU
        .lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace().map(str::parse::<f64>);
            Some((w.next()?.ok()?, w.next()?.ok()?))
        })
        .unzip();
    let moved =
        feffit::xasdata::interp_linear(&e.iter().map(|v| v - 3.0).collect::<Vec<_>>(), &e, &mu);
    let rows: Vec<String> = (0..e.len())
        .map(|i| format!("{} {}", e[i], x * mu[i] + (1.0 - x) * moved[i]))
        .collect();
    format!("# energy mu\n{}\n", rows.join("\n"))
}

/// The LCF series fits each checked group alone with the standards, as the
/// library does for that group, its weights kept between 0 and 1 unless
/// told otherwise, and saves the table; a single fit reports each weight's
/// uncertainty.
#[test]
fn the_lcf_series_fits_each_checked_group_with_the_standards() {
    use crate::mcp::LcfArgs;
    use feffit::xasdata::{groups2matrix, lincombo_fit};
    use feffit::xasproc::LincomboParams;
    let files = [
        ("a.dat", CU_XMU.to_owned()),
        ("b.dat", shifted(3.0)),
        ("m20.dat", cu_mixture(0.2)),
        ("m70.dat", cu_mixture(0.7)),
        ("over.dat", cu_mixture(1.4)),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (*n, t.as_str())).collect();
    let dir = folder("lcf_series", &files);
    let mut h = harness();
    let paths: Vec<_> = files.iter().map(|(n, _)| dir.join(n)).collect();
    load(&mut h, &paths);
    h.state_mut().session.selected = [2, 3, 4].into_iter().collect();
    let args = |series, bounded, save: Option<crate::mcp::McpPath>| LcfArgs {
        target: None,
        standards: Some(vec!["a".into(), "b".into()]),
        array: Some("norm".into()),
        emin: Some(8960.0.into()),
        emax: Some(9060.0.into()),
        bounded,
        run: None,
        series: Some(series),
        save,
    };
    let lcf = |h: &mut Harness<'static, XafsViewApp>, a: LcfArgs| {
        let app = h.state_mut();
        let checked = app.session.checked();
        app.lcf.apply_mcp(&app.session.groups, &checked, &a)
    };
    let library = |h: &Harness<'static, XafsViewApp>, target: usize, bounded| {
        let g = &h.state().session.groups;
        let xy = |i: usize| (g[i].energy.clone(), g[i].norm.clone().unwrap());
        let (t, a, b) = (xy(target), xy(0), xy(1));
        let curves = [
            (&t.0[..], &t.1[..]),
            (&a.0[..], &a.1[..]),
            (&b.0[..], &b.1[..]),
        ];
        let (_, rows) = groups2matrix(&curves, 8960.0, 9060.0).unwrap();
        let p = LincomboParams {
            sum_to_one: true,
            bounded,
        };
        lincombo_fit(&rows[0], &rows[1..], &p).unwrap()
    };
    let weights = |text: &str, label: &str| -> Vec<f64> {
        let line = text
            .lines()
            .find(|l| l.split('\t').nth(2) == Some(label))
            .unwrap_or_else(|| panic!("{label} in {text}"));
        let cols: Vec<&str> = line.split('\t').collect();
        cols[3..7].iter().map(|v| v.parse().unwrap()).collect()
    };

    let out = dir.join("series.txt");
    let text = lcf(
        &mut h,
        args(true, None, Some(out.display().to_string().into())),
    )
    .unwrap();
    for (i, label, x) in [(2, "m20", 0.2), (3, "m70", 0.7)] {
        let got = weights(&text, label);
        let lib = library(&h, i, true);
        let err = |k: usize| lib.stderr[k].unwrap();
        let want = [lib.weights[0], err(0), lib.weights[1], err(1)];
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 1e-6, "{label}: {got:?} vs {want:?}");
        }
        assert!((got[0] - x).abs() < 0.05, "{label}: {got:?}");
    }
    let over = weights(&text, "over");
    assert!(
        over.iter().step_by(2).all(|w| (0.0..=1.0).contains(w)),
        "{over:?}"
    );
    let (saved, note) = text.rsplit_once('\n').unwrap();
    assert_eq!(note, format!("Saved 3 fit(s) to {}", out.display()));
    assert_eq!(std::fs::read_to_string(&out).unwrap(), format!("{saved}\n"));

    let open = lcf(&mut h, args(true, Some(false), None)).unwrap();
    let over = weights(&open, "over");
    assert!(over[0] > 1.2 && over[2] < -0.2, "{over:?}");
    assert!((over[0] - library(&h, 4, false).weights[0]).abs() < 1e-6);

    let mut single = args(false, Some(true), None);
    single.target = Some("m70".into());
    let report = lcf(&mut h, single).unwrap();
    let lib = library(&h, 3, true);
    let err = lib.stderr[0].unwrap();
    let want = format!("  a {:.4} ± {err:.4}", lib.weights[0]);
    assert!(report.contains(&want), "{want} in {report}");
    let mut past = args(false, Some(true), None);
    past.target = Some("over".into());
    let report = lcf(&mut h, past).unwrap();
    for held in ["  a 1.0000 (on its bound)", "  b 0.0000 (on its bound)"] {
        assert!(report.contains(held), "{held} in {report}");
    }

    h.state_mut().session.selected.clear();
    let none = lcf(&mut h, args(true, None, None)).unwrap_err();
    assert_eq!(none, "Check groups to fit and pick ≥2 standards.");
    h.state_mut().session.selected = [2, 3].into_iter().collect();
    let mut flat = args(true, None, None);
    (flat.emin, flat.emax) = (Some(9000.0.into()), Some(9000.0.into()));
    assert_eq!(
        lcf(&mut h, flat).unwrap_err(),
        "Set the E range, emin below emax."
    );
    // Restores the E range; the fit itself is refused for want of a target.
    let _ = lcf(&mut h, args(false, None, None));
    h.run();
    click(&mut h, "Fit 2 checked group(s) in turn");
    let cell = |h: &Harness<'static, XafsViewApp>, i: usize| {
        let lib = library(h, i, true);
        let w = lib.weights[0];
        match lib.stderr[0] {
            Some(e) => format!("{w:.4} ± {e:.4}"),
            None => format!("{w:.4} (on its bound)"),
        }
    };
    h.get_by_label(&cell(&h, 2));
    assert!(h.query_by_label(&cell(&h, 4)).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A standard fitted with itself among the standards has the others at 0, not at
/// what rounding leaves of them.
#[test]
fn an_lcf_of_a_standard_says_0_for_the_others() {
    let (cu, other, own) = (CU_XMU.to_owned(), shifted(3.0), cu_mixture(0.3));
    let files = [("cu.dat", &cu[..]), ("up.dat", &other), ("own.dat", &own)];
    let dir = folder("lcf_own", &files);
    let mut h = harness();
    load(&mut h, &files.map(|(n, _)| dir.join(n)));
    let checked = [0, 1, 2];
    h.state_mut().session.selected = checked.into_iter().collect();
    let app = h.state_mut();
    for bounded in [true, false] {
        let args = json!({
            "standards": ["cu", "up", "own"], "array": "norm", "emin": 8960.0, "emax": 9060.0,
            "series": true, "bounded": bounded
        });
        let args = serde_json::from_value(args).unwrap();
        let saved = app
            .lcf
            .apply_mcp(&app.session.groups, &checked, &args)
            .unwrap();
        for (i, label) in ["cu", "up", "own"].into_iter().enumerate() {
            let line = saved.lines().find(|l| l.split('\t').nth(2) == Some(label));
            let cols: Vec<&str> = line.unwrap().split('\t').collect();
            for k in 0..3 {
                let want = if k == i { "1.000000" } else { "0.000000" };
                assert_eq!(cols[3 + 2 * k], want, "{label}: {saved}");
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The weights of a group are the same whichever standard is listed last, and
/// sum to 1 in the window's answer and in the saved series.
#[test]
fn an_lcf_sums_to_1_with_the_standards_in_any_order() {
    let files = [
        ("up.dat", shifted(3.0)),
        ("cu.dat", CU_XMU.to_owned()),
        ("down.dat", shifted(-3.0)),
        ("over.dat", cu_mixture(1.4)),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (*n, t.as_str())).collect();
    let dir = folder("lcf_order", &files);
    let fitted = |order: [&str; 3]| {
        let mut h = harness();
        let paths = [order[0], order[1], order[2], "over"].map(|n| dir.join(format!("{n}.dat")));
        load(&mut h, &paths);
        let mut lcf = |args: serde_json::Value| {
            let app = h.state_mut();
            let args = serde_json::from_value(args).unwrap();
            app.lcf.apply_mcp(&app.session.groups, &[3], &args).unwrap()
        };
        let told = lcf(json!({
            "target": "over", "standards": order, "array": "norm", "emin": 8960.0, "emax": 9000.0
        }));
        assert!(told.contains("  up 0.0000 (on its bound)"), "{told}");
        assert!(told.contains("sum 1.0000, "), "{told}");
        let mut told: Vec<String> = told.lines().skip(1).map(str::to_owned).collect();
        told.sort();
        let path = dir.join("series.txt");
        lcf(json!({"series": true, "save": path}));
        let saved = std::fs::read_to_string(&path).unwrap();
        let cells = |line: usize| saved.lines().nth(line).unwrap().split('\t');
        let mut saved: Vec<(&str, &str)> = cells(2).zip(cells(3)).collect();
        saved.sort_unstable();
        assert!(saved.contains(&("sum", "1.000000")), "{saved:?}");
        (told, format!("{saved:?}"))
    };
    let first = fitted(["up", "cu", "down"]);
    assert_eq!(first, fitted(["down", "cu", "up"]));
    assert_eq!(first, fitted(["up", "down", "cu"]));
    std::fs::remove_dir_all(dir).unwrap();
}

/// `text`'s header and its points up to `hi` eV.
fn up_to(text: &str, hi: f64) -> String {
    text.lines()
        .filter(|l| {
            let e = l.split_whitespace().next().map(str::parse::<f64>);
            !matches!(e, Some(Ok(e)) if e > hi)
        })
        .map(|l| format!("{l}\n"))
        .collect()
}

/// A fit uses only the energies every spectrum in it was measured at: the
/// answer, the window and the saved series give the range used and the spectrum
/// that ends there, and a range with too little shared is refused with it.
#[test]
fn lcf_fits_only_energies_every_spectrum_was_measured_at() {
    let dir = folder(
        "lcfshared",
        &[
            ("cu.dat", CU_XMU),
            ("short.dat", &up_to(CU_XMU, 11000.0)),
            ("low.dat", &shifted(-3.0)),
            ("lower.dat", &shifted(-6.0)),
            ("fe.dat", &shifted(-1867.0)),
        ],
    );
    let mut h = harness();
    let paths = ["cu.dat", "short.dat", "low.dat", "lower.dat", "fe.dat"].map(|n| dir.join(n));
    load(&mut h, &paths);
    let span = |h: &Harness<'static, XafsViewApp>, i: usize| {
        let e = &h.state().session.groups[i].energy;
        (e[0], e[e.len() - 1])
    };
    let lcf = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let app = h.state_mut();
        let args = serde_json::from_value(args).unwrap();
        let told = app.lcf.apply_mcp(&app.session.groups, &[0, 1], &args);
        h.run();
        told
    };

    let (lo, hi) = span(&h, 0);
    let read = lcf(
        &mut h,
        json!({"target": "cu", "standards": ["short", "low"], "array": "norm", "emin": lo, "emax": hi}),
    )
    .unwrap();
    let (start, end) = span(&h, 1);
    let used = format!(
        "E range used [{start:?}, {end:?}] eV: 'short' was measured from {start:?} to {end:?} eV"
    );
    assert!(read.lines().any(|l| l == used), "{used} in {read}");
    let weight = read.lines().find_map(|l| l.strip_prefix("  short "));
    let weight = weight.unwrap().split(' ').next().unwrap();
    assert!(weight.parse::<f64>().unwrap() > 0.99, "{read}");
    h.get_by_label(&used);

    let path = dir.join("series.txt");
    let told = lcf(&mut h, json!({"series": true, "save": path})).unwrap();
    assert!(told.contains(&used), "{told}");
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(
        saved.contains(&format!("\n# 0\t0\tcu: {used}\n")),
        "{saved}"
    );
    let (header, row) = (saved.lines().nth(2), saved.lines().nth(3));
    assert!(header.unwrap().ends_with("\temin\temax"), "{saved}");
    let ends = format!("\t{start:?}\t{end:?}");
    assert!(row.unwrap().ends_with(&ends), "{ends} in {saved}");
    assert!(
        h.query_all_by_label_contains("'short' was measured")
            .count()
            > 0
    );

    let within = lcf(&mut h, json!({"emin": 8960.0, "emax": 9060.0})).unwrap();
    assert!(!within.contains("E range used"), "{within}");

    let short = format!("'short' was measured from {start:?} to {end:?} eV");
    let none = lcf(&mut h, json!({"emin": 11100.0, "emax": 11200.0})).unwrap_err();
    let want =
        format!("no energy from 11100.0 to 11200.0 eV was measured in every spectrum: {short}");
    assert_eq!(none, want);
    let few = lcf(
        &mut h,
        json!({"standards": ["short", "low", "lower"], "emin": end, "emax": 11200.0}),
    )
    .unwrap_err();
    assert!(few.contains("1 usable point(s); 2 needed"), "{few}");
    assert!(few.ends_with(&short), "{few}");
    let far = lcf(
        &mut h,
        json!({"standards": ["fe", "low"], "emin": 9600.0, "emax": 9700.0}),
    )
    .unwrap_err();
    assert!(far.contains("'fe' was measured from"), "{far}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// An LCF and a PCA whose E range was not set take Athena's, about the E0 the
/// target or the first training spectrum has now, up to where that one was
/// measured, which is no range cut short; an end set stays.
#[test]
fn an_lcf_or_pca_starts_from_athenas_range_about_e0() {
    let dir = folder(
        "athenarange",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("mix.dat", &cu_mixture(0.3)),
            ("short.dat", &up_to(CU_XMU, 9005.0)),
        ],
    );
    let mut h = harness();
    let paths = ["cu.dat", "low.dat", "mix.dat", "short.dat"].map(|n| dir.join(n));
    load(&mut h, &paths);
    let e0 = |h: &Harness<'static, XafsViewApp>, i: usize| h.state().session.groups[i].e0.unwrap();
    let range = |lo: f64, hi: f64| format!("E range [{lo:?}, {hi:?}] eV");
    let lcf = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let app = h.state_mut();
        let args = serde_json::from_value(args).unwrap();
        let told = app.lcf.apply_mcp(&app.session.groups, &[0, 2], &args);
        h.run();
        told.unwrap()
    };
    let pca = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let app = h.state_mut();
        let args = serde_json::from_value(args).unwrap();
        let told = app.pca.apply_mcp(&app.session.groups, &args);
        h.run();
        told.unwrap()
    };
    let shown = |h: &Harness<'static, XafsViewApp>| -> f64 {
        let role = egui::accesskit::Role::SpinButton;
        let low = h.get_by_role_and_label(role, "E range").value();
        low.unwrap().parse().unwrap()
    };

    let cu = e0(&h, 0);
    let lcf_about = |e0: f64| range(e0 - 20.0, e0 + 30.0);
    let pca_about = |e0: f64| range(e0 - 20.0, e0 + 80.0);
    let last = *h.state().session.groups[3].energy.last().unwrap();
    assert!(e0(&h, 3) + 30.0 > last);

    let told = lcf(&mut h, json!({"target": "cu", "standards": ["low", "mix"]}));
    assert!(told.contains(&lcf_about(cu)), "{told}");
    assert!(told.contains("R-factor"), "{told}");
    assert!((shown(&h) - (cu - 20.0)).abs() < 0.01, "{}", shown(&h));
    let told = lcf(&mut h, json!({"series": true}));
    assert!(told.contains(&lcf_about(cu)), "{told}");
    let ends = format!("\t{:?}\t{:?}", cu - 20.0, cu + 30.0);
    assert_eq!(told.lines().filter(|l| l.ends_with(&ends)).count(), 2);
    let told = lcf(&mut h, json!({"target": "short"}));
    assert!(told.contains(&range(e0(&h, 3) - 20.0, last)), "{told}");
    assert!(!told.contains("E range used"), "{told}");
    lcf(&mut h, json!({"target": "cu"}));
    h.state_mut().lcf.open = false;

    let told = pca(
        &mut h,
        json!({"training": ["cu", "low"], "action": "train"}),
    );
    assert!(told.contains(&pca_about(cu)), "{told}");
    assert!((shown(&h) - (cu - 20.0)).abs() < 0.01, "{}", shown(&h));
    let training = ["mix", "short"];
    let told = pca(&mut h, json!({"training": training, "action": "train"}));
    assert!(told.contains(&pca_about(e0(&h, 2))), "{told}");
    assert!(told.contains("'short' was measured"), "{told}");
    pca(&mut h, json!({"training": ["cu", "low"]}));

    let renormalize = |h: &mut Harness<'static, XafsViewApp>, e0: f64| {
        let params = feffit::xasproc::PreEdgeParams {
            e0: Some(e0),
            ..Default::default()
        };
        h.state_mut()
            .session
            .change(0, |g| feffit::xasdata::normalize(g, &params).unwrap());
        h.run();
    };
    renormalize(&mut h, cu + 5.0);
    assert!((shown(&h) - (cu - 15.0)).abs() < 0.01, "{}", shown(&h));
    let told = pca(&mut h, json!({}));
    assert!(told.contains(&pca_about(cu + 5.0)), "{told}");
    h.state_mut().pca.open = false;
    let told = lcf(&mut h, json!({"run": false}));
    assert!(told.contains(&lcf_about(cu + 5.0)), "{told}");
    let calibrate = json!({"mode": "calibrate", "group": "cu", "to": 8990.0});
    let app = h.state_mut();
    let r = app.align.apply_mcp(
        &app.session.groups,
        &app.reduction.reduce_params(),
        &serde_json::from_value(calibrate).unwrap(),
    );
    app.apply_group_tool(r).unwrap();
    h.run();
    assert_eq!(e0(&h, 0), 8990.0);
    assert_eq!(shown(&h), 8970.0);
    let told = lcf(&mut h, json!({"run": false}));
    assert!(told.contains(&lcf_about(8990.0)), "{told}");

    lcf(&mut h, json!({"emin": 8950.0, "run": false}));
    renormalize(&mut h, 8985.0);
    let told = lcf(&mut h, json!({"run": false}));
    assert!(told.contains(&range(8950.0, 9015.0)), "{told}");
    let told = lcf(&mut h, json!({"target": "cu", "run": false}));
    assert!(told.contains(&lcf_about(8985.0)), "{told}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// PCA trains on the energies its spectra share, and reconstructs an unknown
/// on those of them it was measured at, saying where each stops.
#[test]
fn pca_uses_only_energies_every_spectrum_was_measured_at() {
    let dir = folder(
        "pcashared",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-3.0)),
            ("short.dat", &up_to(CU_XMU, 11000.0)),
            ("unknown.dat", &up_to(&cu_mixture(0.4), 10500.0)),
            ("far.dat", &shifted(5000.0)),
        ],
    );
    let mut h = harness();
    let paths = ["cu.dat", "low.dat", "short.dat", "unknown.dat", "far.dat"].map(|n| dir.join(n));
    load(&mut h, &paths);
    let groups = &h.state().session.groups;
    let ends: Vec<(f64, f64)> = groups
        .iter()
        .map(|g| (g.energy[0], g.energy[g.energy.len() - 1]))
        .collect();
    let points = |hi: f64| groups[0].energy.iter().filter(|&&e| e <= hi).count();
    let (trained_on, fitted_on) = (points(ends[2].1), points(ends[3].1));
    assert!(fitted_on < trained_on);
    let measured = |i: usize, name: &str| {
        let (lo, hi) = ends[i];
        format!("'{name}' was measured from {lo:?} to {hi:?} eV")
    };
    let used = |i: usize, name: &str| {
        let (lo, hi) = ends[i];
        format!("E range used [{lo:?}, {hi:?}] eV: {}", measured(i, name))
    };
    let pca = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let app = h.state_mut();
        let args = serde_json::from_value(args).unwrap();
        let told = app.pca.apply_mcp(&app.session.groups, &args);
        h.run();
        told
    };

    let training = ["cu", "low", "short"];
    let read = pca(
        &mut h,
        json!({
            "training": training, "array": "norm", "emin": ends[0].0, "emax": ends[0].1,
            "action": "train",
        }),
    )
    .unwrap();
    assert!(read.contains(&used(2, "short")), "{read}");
    h.get_by_label(&used(2, "short"));

    let read = pca(&mut h, json!({"unknown": "cu", "action": "fit"})).unwrap();
    let all = format!("reconstruction of cu from 2 component(s): {trained_on} points");
    assert!(read.contains(&all), "{all} in {read}");
    let read = pca(&mut h, json!({"unknown": "unknown", "action": "fit"})).unwrap();
    let some = format!(" component(s): {fitted_on} points");
    assert!(read.contains(&some), "{some} in {read}");
    assert!(read.ends_with(&used(3, "unknown")), "{read}");
    h.get_by_label(&format!(
        "reconstruction of unknown: {}",
        used(3, "unknown")
    ));

    let far = pca(&mut h, json!({"unknown": "far", "action": "fit"})).unwrap_err();
    assert!(far.ends_with(&measured(4, "far")), "{far}");
    let training = ["cu", "low", "far"];
    let none = pca(&mut h, json!({"training": training, "action": "train"})).unwrap_err();
    assert!(none.contains("'far' was measured from"), "{none}");
    assert!(none.contains("'low' was measured from"), "{none}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// An LCF series spans weights 0..1, so its points fill every corner: the plot
/// keeps them below the legend on its first build and when the legend grows,
/// but leaves a view the user has zoomed alone.
#[test]
fn a_point_plot_keeps_its_points_below_the_legend() {
    use crate::mcp::LcfArgs;
    let files = [
        ("a.dat", CU_XMU.to_owned()),
        ("b.dat", shifted(3.0)),
        ("m20.dat", cu_mixture(0.2)),
        ("m70.dat", cu_mixture(0.7)),
    ];
    let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (*n, t.as_str())).collect();
    let dir = folder("lcf_legend", &files);
    let mut h = harness();
    let paths: Vec<_> = files.iter().map(|(n, _)| dir.join(n)).collect();
    load(&mut h, &paths);
    h.state_mut().session.selected = (0..4).collect();
    h.state_mut().lcf.open = true;
    let series = LcfArgs {
        target: None,
        standards: Some(vec!["a".into(), "b".into()]),
        array: Some("norm".into()),
        emin: Some(8960.0.into()),
        emax: Some(9060.0.into()),
        bounded: None,
        run: None,
        series: Some(true),
        save: None,
    };
    let app = h.state_mut();
    let checked = app.session.checked();
    app.lcf
        .apply_mcp(&app.session.groups, &checked, &series)
        .unwrap();
    // The series table below the plot and the legend's rows settle over a few
    // frames, each refitting the plot once.
    h.run_steps(8);

    // A marker's radius past the data top must still clear the legend's last row.
    let clearance = |h: &mut Harness<'static, XafsViewApp>| {
        let plot = h.state_mut().lcf.plot_mut();
        let area = plot.data_area().unwrap();
        let (low, high) = plot.y_limits(YAxis::Left).unwrap();
        let top = plot.data_range().y.unwrap().1;
        let data = area.top() + ((high - top) / (high - low)) as f32 * area.height();
        let legend = h
            .query_all_by_label("b")
            .map(|n| n.rect())
            .filter(|r| area.contains_rect(*r))
            .map(|r| r.bottom())
            .fold(f32::NAN, f32::max);
        data - 3.0 - legend
    };
    let grow = |h: &mut Harness<'static, XafsViewApp>| {
        h.ctx.all_styles_mut(|s| {
            s.text_styles.get_mut(&egui::TextStyle::Body).unwrap().size *= 1.6;
        });
        h.run_steps(8);
    };
    let first = clearance(&mut h);
    assert!(first >= 0.0, "first build: {first}");
    grow(&mut h);
    let taller = clearance(&mut h);
    assert!(taller >= 0.0, "taller legend: {taller}");

    let plot = h.state_mut().lcf.plot_mut();
    let (low, _) = plot.y_limits(YAxis::Left).unwrap();
    plot.set_graph_y_limits(low, 0.6, YAxis::Left);
    grow(&mut h);
    let plot = h.state_mut().lcf.plot_mut();
    assert_eq!(plot.y_limits(YAxis::Left), Some((low, 0.6)));

    // Back on an ordinary fit the plot drops the points' room, however the
    // legend changes after.
    let fit = LcfArgs {
        target: Some("m20".into()),
        run: Some(true),
        series: Some(false),
        ..series
    };
    let app = h.state_mut();
    let checked = app.session.checked();
    app.lcf
        .apply_mcp(&app.session.groups, &checked, &fit)
        .unwrap();
    grow(&mut h);
    let plot = h.state_mut().lcf.plot_mut();
    crate::plot::gesture(plot, crate::plot::Gesture::Reset).unwrap();
    let (_, high) = plot.y_limits(YAxis::Left).unwrap();
    let (y0, y1) = plot.data_range().y.unwrap();
    let house = y1 + 0.02 * (y1 - y0);
    assert!(
        (high - house).abs() <= 1e-9 * (y1 - y0),
        "{high} vs {house}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// The Group values window lists each group's E0, edge step, energy shift with
/// the uncertainty of the alignment that set it (none once the shift is
/// edited by hand) and white line, with their average and spread.
#[test]
fn the_group_values_list_each_groups_edge_shift_and_white_line() {
    use crate::mcp::{AlignArgs, GroupValuesArgs};
    use feffit::xasdata::process::whiteline::white_line_of;
    let dir = folder(
        "values",
        &[("cu.dat", CU_XMU), ("low.dat", &thinned(&shifted(-2.0)))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let align = |h: &mut Harness<'static, XafsViewApp>, apply| {
        let app = h.state_mut();
        let r = app.align.apply_mcp(
            &app.session.groups,
            &fallback,
            &AlignArgs {
                mode: None,
                compare: None,
                standard: Some("cu".into()),
                data: Some(vec!["low".into()]),
                apply: Some(apply),
                emin: None,
                emax: None,
                smooth: None,
                group: None,
                from: None,
                to: None,
            },
        );
        app.apply_group_tool(r).unwrap();
    };
    align(&mut h, true);
    let low = &h.state().session.groups[1];
    let error = low
        .energy_shift_error
        .expect("a fitted shift keeps its uncertainty");

    let values = |h: &mut Harness<'static, XafsViewApp>, groups: Option<&str>, save| {
        let app = h.state_mut();
        let checked = app.session.checked();
        let a = GroupValuesArgs {
            groups: groups.map(Into::into),
            plot: Some("energy_shift".into()),
            save,
        };
        app.group_values
            .apply_mcp(&app.session.groups, &checked, &a)
    };
    h.state_mut().session.selected.clear();
    assert_eq!(
        values(&mut h, None, None).unwrap_err(),
        "no group is checked"
    );
    let out = dir.join("values.txt");
    let text = values(&mut h, Some("all"), Some(out.display().to_string().into())).unwrap();
    let g = &h.state().session.groups;
    let row = |i: usize, g: &XasGroup, err: &str| {
        format!(
            "{i}\t{i}\t{}\t{:.5}\t{:.5}\t{:.5}\t{err}\t{:.3}",
            g.label,
            g.e0.unwrap(),
            g.edge_step.unwrap(),
            g.energy_shift,
            white_line_of(g).unwrap()
        )
    };
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[2], row(0, &g[0], "nan"));
    assert_eq!(lines[3], row(1, &g[1], &format!("{error:.5}")));
    let mean = (g[0].e0.unwrap() + g[1].e0.unwrap()) / 2.0;
    assert!(
        lines[4].starts_with(&format!("# average\t\t\t{mean:.5}\t")),
        "{}",
        lines[4]
    );
    let shift_sd = (g[1].energy_shift - g[0].energy_shift).abs() / 2f64.sqrt();
    let sd: Vec<&str> = lines[5].split('\t').collect();
    assert_eq!(sd[5], format!("{shift_sd:.5}"), "{}", lines[5]);
    assert!(text.ends_with(&format!("Saved 2 group(s) to {}", out.display())));
    let saved = std::fs::read_to_string(&out).unwrap();
    assert_eq!(saved, lines[..6].join("\n") + "\n");
    // The window shows the save, as its own Save does.
    h.run();
    h.get_by_label(&format!("Saved 2 group(s) to {}", out.display()));

    // A fitted shift edited by hand before Apply has no uncertainty.
    align(&mut h, false);
    h.run();
    let spin = egui::accesskit::Role::SpinButton;
    h.get_by_role_and_label(spin, "low").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.get_by_role_and_label(spin, "low").type_text("0.5");
    h.key_press(egui::Key::Enter);
    h.run();
    click(&mut h, "Apply shifts");
    let low = &h.state().session.groups[1];
    assert!(
        (low.energy_shift - 2.5).abs() < 0.01,
        "{}",
        low.energy_shift
    );
    assert_eq!(low.energy_shift_error, None);

    // A group unchecked after Fit shifts is not shifted by Apply.
    align(&mut h, false);
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "low")
        .click();
    h.run();
    assert!(h.query_by_role_and_label(spin, "low").is_none());

    h.state_mut().session.selected = [1].into_iter().collect();
    let text = values(&mut h, Some("checked"), None).unwrap();
    assert_eq!(text.lines().filter(|l| !l.starts_with('#')).count(), 1);
    std::fs::remove_dir_all(dir).unwrap();
}

/// An uncertainty the log ratio does not give is a dash in the reply too, not
/// a value that reads as exact.
#[test]
fn a_log_ratio_says_over_mcp_which_uncertainty_is_missing() {
    use crate::mcp::McpRequest as Ask;
    use serde_json::{from_value, json};

    let dir = folder("logratio", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let args = json!({ "mode": "log_ratio", "standard": "cu", "data": "cu", "twopi": 0 });
    let args = from_value(args).unwrap();
    let said = output_files::ask(&mut h, |reply| Ask::Difference { args, reply }).unwrap();
    assert_eq!(said.matches(" ± —").count(), 5, "{said}");
    h.run();
    assert_eq!(h.query_all_by_label("± —").count(), 5);
    std::fs::remove_dir_all(dir).unwrap();
}

/// What a group tool finds too small for the decimals of its text is told by
/// its digits, over MCP, in its window and in the file it saves.
#[test]
fn a_group_tools_small_numbers_are_told_by_their_digits() {
    use crate::mcp::McpRequest as Ask;
    use feffit::xasdata::process::logratio::log_ratio_groups;
    use feffit::xasdata::process::peakfit::{Lineshape, PeakSpace, Shape, peak_fit};
    use output_files::ask;
    use serde_json::{from_value, json};

    const FAINT: f64 = 1e-7;
    let faint = |scan: &str| -> String {
        let rows = scan.lines().skip(1).map(|l| {
            let (e, mu) = l.split_once(' ').unwrap();
            format!("{e} {}\n", mu.parse::<f64>().unwrap() * FAINT)
        });
        format!("# energy mu\n{}", rows.collect::<String>())
    };
    let (cu, mix) = (cu_mixture(1.0), cu_mixture(0.99));
    let files = [
        ("cu.dat", &*cu),
        ("mix.dat", &*mix),
        ("faintcu.dat", &*faint(&cu)),
        ("faintmix.dat", &*faint(&mix)),
    ];
    let dir = folder("small", &files);
    let mut h = harness();
    load(&mut h, &files.map(|(name, _)| dir.join(name)));

    /// The number behind `key`.
    fn told<'a>(text: &'a str, key: &str) -> &'a str {
        let (_, rest) = text
            .split_once(key)
            .unwrap_or_else(|| panic!("{key}: {text}"));
        rest.split([' ', ',', ';']).next().unwrap()
    }
    let mut wrong = Vec::new();
    let mut check = |h: &mut Harness<'static, XafsViewApp>, at: &str, text: &str, x: f64| {
        let read: f64 = text.parse().unwrap();
        if (read - x).abs() > 0.05 * x.abs() {
            wrong.push(format!("{at}: {text} for {x:e}"));
        }
        h.run();
        let shown = h
            .query_all_by(|n| n.role() == egui::accesskit::Role::Label)
            .filter_map(|n| n.accesskit_node().value())
            .any(|v| v.trim_start_matches("± ") == text);
        if !shown {
            wrong.push(format!("{at}: {text} is not in the window"));
        }
    };

    let args = json!({
        "mode": "log_ratio", "standard": "cu", "data": "mix", "qmin": 4, "qmax": 12, "twopi": 0,
    });
    let args = from_value(args).unwrap();
    let said = ask(&mut h, |reply| Ask::Difference { args, reply }).unwrap();
    let app = h.state();
    let groups = &app.session.groups;
    let fallback = app.reduction.reduce_params();
    let p = groups[0].settings(&fallback);
    let lr = log_ratio_groups(&groups[0], &groups[1], &p.ft, &p.xftr, 4.0, 12.0, 0).unwrap();
    let found = lr.cumulants.iter().zip(&lr.errors);
    let names = ["(ln A) ", "ΔR (Å) ", "(Å²) ", "(Å³) ", "(Å⁴) "];
    for (name, (&v, err)) in names.iter().zip(found) {
        let err = err.unwrap();
        let (_, rest) = said.split_once(name).unwrap();
        check(&mut h, name, told(&said, name), v);
        check(&mut h, name, told(rest, "± "), err);
    }

    let args = json!({
        "compare": "mu", "standard": "faintcu", "data": ["cu"], "apply": false,
    });
    let args = from_value(args).unwrap();
    let said = ask(&mut h, |reply| Ask::Align { args, reply }).unwrap();
    check(&mut h, "scale", told(&said, "scale "), FAINT);

    h.state_mut().session.selected = [2, 3].into_iter().collect();
    let table = dir.join("values.txt");
    let args = from_value(json!({ "groups": "checked", "save": table })).unwrap();
    let said = ask(&mut h, |reply| Ask::GroupValues { args, reply }).unwrap();
    let saved = std::fs::read_to_string(&table).unwrap();
    assert!(said.starts_with(saved.trim_end()), "{said}");
    let groups = &h.state().session.groups;
    let [a, b] = [2, 3].map(|i| groups[i].edge_step.unwrap());
    let want = [a, b, (a + b) / 2.0, (a - b).abs() / 2f64.sqrt()];
    for (line, x) in saved.lines().skip(2).zip(want) {
        let step = line.split('\t').nth(4).unwrap();
        check(&mut h, "edge step", step, x);
    }

    // A pre-edge peak of 3e-5 over an edge that is an arctangent.
    for i in [0, 1] {
        h.state_mut().session.change(i, |g| {
            let e0 = g.e0.unwrap();
            let y = g.energy.iter().enumerate().map(|(n, e)| {
                let x = e - e0;
                0.5 + x.atan() / std::f64::consts::PI
                    + 1e-5 * (-(x + 12.0).powi(2) / 4.5).exp()
                    + 1e-7 * ((n * n) as f64).sin()
            });
            g.flat = Some(y.collect());
        });
    }
    let e0 = h.state().session.groups[0].e0.unwrap();
    let args = json!({"groups": ["cu", "mix"], "emin": -30, "emax": 30, "lineshapes": [
        {"shape": "atan", "name": "edge", "height": 1, "center": e0, "width": 1, "fix": ["center"]},
        {"shape": "gaussian", "name": "faint", "height": 1e-5, "center": e0 - 12.0, "width": 1.5,
         "fix": ["center"]},
    ]});
    let args = from_value(args).unwrap();
    let said = ask(&mut h, |reply| Ask::PeakFit { args, reply }).unwrap();
    let mut shapes = [
        (Shape::Atan, "edge", 1.0, e0, 1.0),
        (Shape::Gaussian, "faint", 1e-5, e0 - 12.0, 1.5),
    ]
    .map(|(shape, name, height, center, width)| Lineshape {
        name: name.to_owned(),
        shape,
        values: [height, center, width, 0.0],
        fixed: [false, true, false, false],
    })
    .to_vec();
    let table: Vec<Vec<&str>> = said.lines().map(|l| l.split('\t').collect()).collect();
    let head = table.iter().find(|r| r[0] == "group").unwrap();
    for i in [0, 1] {
        let g = &h.state().session.groups[i];
        let fit = peak_fit(g, PeakSpace::Flat, -30.0, 30.0, &shapes, true).unwrap();
        let row = table.iter().find(|r| r[0] == g.label).unwrap();
        assert_eq!(row.len(), head.len(), "{said}");
        for (column, text) in head.iter().zip(row).skip(1) {
            let of = |of: &str| fit.lineshapes.iter().position(|s| of.starts_with(&s.name));
            let x = match (*column, of(column)) {
                ("R-factor", _) => fit.rfactor,
                ("reduced chi-square", _) => fit.chi_reduced,
                (name, Some(l)) => {
                    let p = if name.contains("height") { 0 } else { 2 };
                    match name.ends_with(" error") {
                        true => fit.errors[l][p].unwrap(),
                        false => fit.lineshapes[l].values[p],
                    }
                }
                other => panic!("{other:?}"),
            };
            check(&mut h, column, text, x);
        }
        shapes = fit.lineshapes;
    }
    assert!(head.contains(&"faint height error"), "{said}");

    h.state_mut().session.change(0, |g| {
        let flat = g.flat.as_mut().unwrap();
        let low = flat.iter().copied().fold(f64::INFINITY, f64::min);
        flat.iter_mut().for_each(|y| *y += 3e-5 - low);
    });
    let args = json!({"spectrum": "cu", "array": "flat", "rlo": 0, "rhi": 1e5, "cursor": "valley"});
    let args = from_value(args).unwrap();
    let said = ask(&mut h, |reply| Ask::Xanes { args, reply }).unwrap();
    check(&mut h, "valley", said.rsplit(' ').next().unwrap(), 3e-5);

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// What an analysis or a calculator finds too small for the decimals of its
/// text is told by its digits, over MCP, in its window and in the file it saves.
#[test]
fn an_analysiss_small_numbers_are_told_by_their_digits() {
    use feffit::xasproc::{LincomboParams, groups2matrix, lincombo_fit, pca_train};
    use serde_json::json;
    type App = Harness<'static, XafsViewApp>;

    const FAINT: f64 = 1e-7;
    let (a, b, trace) = (cu_mixture(1.0), cu_mixture(0.0), cu_mixture(2e-5));
    let trace = trace
        .lines()
        .enumerate()
        .map(|(i, l)| match l.split_once(' ') {
            Some((e, mu)) if i > 0 => {
                let noise = 1e-6 * (i as f64).sin();
                format!("{e} {}\n", mu.parse::<f64>().unwrap() + noise)
            }
            _ => format!("{l}\n"),
        });
    let trace: String = trace.collect();
    let faint = a.lines().skip(1).map(|l| {
        let (e, mu) = l.split_once(' ').unwrap();
        format!("{e} {}\n", mu.parse::<f64>().unwrap() * FAINT)
    });
    let faint = format!("# energy mu\n{}", faint.collect::<String>());
    let peak = |r: f64| FAINT * (1.0 + (-(r - 2.0).powi(2) / 0.1).exp());
    let rows = (0..=60).map(|i| f64::from(i) * 0.1);
    let rows = rows.map(|r| format!("{r}\t{0:e}\t{0:e}\n", peak(r)));
    let map = format!("R\tone\ttwo\n{}", rows.collect::<String>());
    let files = [
        ("a.dat", &*a),
        ("b.dat", &*b),
        ("trace.dat", &*trace),
        ("faint.dat", &*faint),
        ("map.txt", &*map),
    ];
    let dir = folder("smallanalysis", &files);
    let mut h = harness();
    load(
        &mut h,
        &["a", "b", "trace", "faint"].map(|n| dir.join(format!("{n}.dat"))),
    );

    fn args<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> T {
        serde_json::from_value(v).unwrap()
    }
    /// The number behind `key`.
    fn told<'a>(text: &'a str, key: &str) -> &'a str {
        let (_, rest) = text
            .split_once(key)
            .unwrap_or_else(|| panic!("{key}: {text}"));
        rest.split([' ', ',', ';', '\n', '–']).next().unwrap()
    }
    let mut wrong = Vec::new();
    let mut check = |h: Option<&mut App>, at: &str, text: &str, x: f64| {
        let read: f64 = text.parse().unwrap_or_else(|_| panic!("{at}: {text}"));
        if (read - x).abs() > 0.05 * x.abs() {
            wrong.push(format!("{at}: {text} for {x:e}"));
        }
        let Some(h) = h else { return };
        h.run();
        let shown = h
            .query_all_by(|n| n.role() == egui::accesskit::Role::Label)
            .filter_map(|n| n.accesskit_node().value())
            .any(|v| v.contains(text));
        if !shown {
            wrong.push(format!("{at}: {text} is not in the window"));
        }
    };

    let (emin, emax) = (8960.0, 9060.0);
    let matrix = |h: &App| {
        let g = &h.state().session.groups;
        let xy = [2, 0, 1].map(|i| (&*g[i].energy, g[i].flat.as_deref().unwrap()));
        groups2matrix(&xy, emin, emax).unwrap().1
    };
    let rows = matrix(&h);
    let free = LincomboParams {
        sum_to_one: true,
        bounded: true,
    };
    let lib = lincombo_fit(&rows[0], &rows[1..], &free).unwrap();
    let app = h.state_mut();
    let fit = json!({"target": "trace", "standards": ["a", "b"], "emin": emin, "emax": emax});
    let groups = &app.session.groups;
    let said = app.lcf.apply_mcp(groups, &[], &args(fit)).unwrap();
    let err = lib.stderr[0].unwrap();
    check(
        Some(&mut h),
        "weight",
        told(&said, "\n  a "),
        lib.weights[0],
    );
    check(Some(&mut h), "its error", told(&said, "± "), err);
    check(
        Some(&mut h),
        "R-factor",
        told(&said, "R-factor "),
        lib.rfactor,
    );
    check(Some(&mut h), "χ²", told(&said, "reduced χ² "), lib.redchi);
    let app = h.state_mut();
    let out = dir.join("series.txt");
    let series = args(json!({"series": true, "save": out}));
    app.lcf
        .apply_mcp(&app.session.groups, &[2], &series)
        .unwrap();
    let saved = std::fs::read_to_string(&out).unwrap();
    let row = saved.lines().find(|l| !l.starts_with('#')).unwrap();
    let mut cells = row.split('\t').skip(3);
    check(None, "saved weight", cells.next().unwrap(), lib.weights[0]);
    check(None, "its saved error", cells.next().unwrap(), err);
    h.state_mut().lcf.open = false;

    let model = pca_train(&[rows[1].clone(), rows[2].clone(), rows[0].clone()]).unwrap();
    let app = h.state_mut();
    let train = json!({"training": ["a", "b", "trace"], "emin": emin, "emax": emax,
                       "action": "train"});
    let said = app
        .pca
        .apply_mcp(&app.session.groups, &args(train))
        .unwrap();
    let variance = model.variances[1];
    check(
        Some(&mut h),
        "variance",
        told(&said, "PC2 variance "),
        variance,
    );
    h.state_mut().pca.open = false;

    let mback = |h: &mut App, of: &str| {
        let app = h.state_mut();
        let of = args(json!({"spectrum": of}));
        app.mback.apply_mcp(&app.session.groups, &of).unwrap()
    };
    let whole = mback(&mut h, "a");
    let said = mback(&mut h, "faint");
    for step in ["MBACK edge step ", "polynomial edge step "] {
        let x: f64 = told(&whole, step).parse().unwrap();
        check(Some(&mut h), step, told(&said, step), x * FAINT);
    }
    h.state_mut().mback.open = false;

    let out = dir.join("map.dat");
    let app = h.state_mut();
    let open = json!({"file": dir.join("map.txt"), "scan": 1, "x": 2.0, "save": out});
    let said = app
        .insitu
        .apply_mcp(&app.session.groups, &args(open))
        .unwrap();
    check(None, "lowest value", told(&said, "value "), FAINT);
    check(None, "selected value", told(&said, "value = "), 2.0 * FAINT);
    let saved = std::fs::read_to_string(&out).unwrap();
    let cell = saved.lines().nth(21).unwrap().split('\t').nth(1).unwrap();
    check(None, "saved value", cell, 2.0 * FAINT);
    h.run();
    click(&mut h, "Fit peaks");
    let area = {
        let label = h.get_by_label_contains("area = ");
        let node = label.accesskit_node();
        let text = node.label().or_else(|| node.value()).unwrap();
        told(&text, "area = ").to_owned()
    };
    let want = FAINT * (0.1 * std::f64::consts::PI).sqrt();
    check(Some(&mut h), "area", &area, want);
    h.state_mut().insitu.open = false;

    let app = h.state_mut();
    let said = app.periodic.apply_mcp(Some("H")).unwrap();
    let density = xraydb::XrayDb::new().density("H").unwrap();
    check(
        Some(&mut h),
        "density",
        told(&said, "density    : "),
        density,
    );
    h.state_mut().periodic.open = false;
    let weigh = |h: &mut App, area: f64| {
        let pellet = args(json!({"area_cm2": area, "absorbance": 0.01}));
        h.state_mut().powder.apply_mcp(&pellet).unwrap()
    };
    let one = weigh(&mut h, 100.0);
    let said = weigh(&mut h, 0.001);
    let mass: f64 = told(&one, "sample mass    ").parse().unwrap();
    check(
        Some(&mut h),
        "mass",
        told(&said, "sample mass    "),
        mass * 1e-5,
    );

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Calibrate moves a group's edge as it is when it runs: after its E0
/// moved, with the group picked again or left picked.
#[test]
fn calibrate_moves_the_edge_the_group_has_now() {
    use crate::mcp::AlignArgs;
    let dir = folder("recal", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let calibrate = |app: &mut XafsViewApp, group: Option<&str>| {
        let r = app.align.apply_mcp(
            &app.session.groups,
            &fallback,
            &AlignArgs {
                mode: Some("calibrate".into()),
                compare: None,
                standard: None,
                data: None,
                apply: None,
                emin: None,
                emax: None,
                smooth: None,
                group: group.map(Into::into),
                from: None,
                to: None,
            },
        );
        app.apply_group_tool(r).unwrap()
    };
    let move_e0 = |app: &mut XafsViewApp, e0: f64| {
        let mut g = app.session.groups[0].clone();
        g.e0 = Some(e0);
        app.apply_group_changes(vec![GroupChange::Replace(0, g)]);
    };
    let app = h.state_mut();
    calibrate(app, Some("cu"));
    assert_eq!(app.session.groups[0].e0, Some(8979.0));
    move_e0(app, 8981.0);
    let msg = calibrate(app, None);
    assert!(msg.contains("8981.00 → 8979 eV"), "{msg}");
    move_e0(app, 8983.0);
    let msg = calibrate(app, Some("cu"));
    assert!(msg.contains("8983.00 → 8979 eV"), "{msg}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Calibrate tells the energies as they were given, so that their difference
/// is the shift told with them; so does its refusal of one off the data.
#[test]
fn calibrate_tells_its_energies_to_the_last_digit() {
    let mut bench = ToolBench::new("calibdigits");
    let from =
        |from: f64| json!({ "mode": "calibrate", "group": "cu_000", "from": from, "to": 8979.456 });
    let said = bench.call("align", &from(8979.123)).unwrap();
    let told = "8979.123 → 8979.456 eV, shift +0.333 eV";
    assert!(said.ends_with(told), "{said}");
    let said = bench.call("align", &from(8979.0)).unwrap();
    assert!(
        said.contains("8979.00 → 8979.456 eV, shift +0.456 eV"),
        "{said}"
    );
    let said = bench.call("align", &from(8000.123)).unwrap_err();
    assert!(
        said.contains("E0 8000.123 eV is outside its energies"),
        "{said}"
    );
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// The edge named beside Calibrate's `to` is the one tabulated there, typed or
/// given over MCP; beside another energy none is.
#[test]
fn the_edge_beside_calibrates_to_is_the_one_tabulated_there() {
    let dir = folder("edgelabel", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let calibrate = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let app = h.state_mut();
        let fallback = app.reduction.reduce_params();
        let r = app.align.apply_mcp(
            &app.session.groups,
            &fallback,
            &serde_json::from_value(args).unwrap(),
        );
        app.apply_group_tool(r).unwrap();
        h.run();
    };
    let named = |h: &Harness<'static, XafsViewApp>| {
        let edges = ["Cu K", "Ni K", "Er L3"].into_iter();
        edges
            .filter(|e| h.query_by_label(e).is_some())
            .collect::<Vec<_>>()
    };
    let mode = "calibrate";
    calibrate(&mut h, serde_json::json!({"mode": mode, "group": "cu"}));
    assert_eq!(named(&h), ["Cu K"]);
    for (to, edge) in [
        ("8990", None),
        ("8979", Some("Cu K")),
        ("8333", Some("Ni K")),
    ] {
        let spin = egui::accesskit::Role::SpinButton;
        h.get_by_role_and_label(spin, "to (eV)").click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.get_by_role_and_label(spin, "to (eV)").type_text(to);
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(named(&h), Vec::from_iter(edge), "{to} typed");
    }
    for (to, edge) in [
        (8990.0, None),
        (8979.0, Some("Cu K")),
        (8358.0, Some("Er L3")),
    ] {
        calibrate(&mut h, serde_json::json!({"mode": mode, "to": to}));
        assert_eq!(named(&h), Vec::from_iter(edge), "{to} over MCP");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// What Calibrate and Self-absorption guess from a group's E0 follows that E0,
/// for the group left picked too; what was typed stays.
#[test]
fn a_guess_follows_the_e0_it_was_made_from() {
    use serde_json::json;
    let dir = folder("guess", &[("cu.dat", CU_XMU), ("er.dat", &shifted(-619.0))]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("er.dat")]);
    // The energies move along, so that they hold the edge E0 says it is.
    let set_e0 = |h: &mut Harness<'static, XafsViewApp>, e0: f64| {
        let app = h.state_mut();
        let mut g = app.session.groups[0].clone();
        let by = e0 - g.e0.unwrap();
        g.energy.iter_mut().for_each(|e| *e += by);
        g.e0 = Some(e0);
        app.apply_group_changes(vec![GroupChange::Replace(0, g)]);
        h.run();
    };
    let call = |h: &mut Harness<'static, XafsViewApp>, tool: &str, args: serde_json::Value| {
        let app = h.state_mut();
        let fallback = app.reduction.reduce_params();
        let groups = &app.session.groups;
        let r = match tool {
            "align" => {
                let args = serde_json::from_value(args).unwrap();
                app.align.apply_mcp(groups, &fallback, &args)
            }
            _ => {
                let args = serde_json::from_value(args).unwrap();
                app.selfabs.apply_mcp(groups, &fallback, &args)
            }
        };
        let said = app.apply_group_tool(r).unwrap();
        h.run();
        said
    };
    let field = |h: &Harness<'static, XafsViewApp>, label: &str| {
        let spin = egui::accesskit::Role::SpinButton;
        let node = h.get_by_role_and_label(spin, label);
        node.accesskit_node().value().unwrap()
    };
    let type_in = |h: &mut Harness<'static, XafsViewApp>, role, label: &str, text: &str| {
        h.get_by_role_and_label(role, label).click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.get_by_role_and_label(role, label).type_text(text);
        h.key_press(egui::Key::Enter);
        h.run();
    };
    let again = json!({"mode": "calibrate"});

    call(&mut h, "align", json!({"mode": "calibrate", "group": "cu"}));
    set_e0(&mut h, 8335.0);
    assert!(h.query_by_label("Ni K").is_some() && h.query_by_label("Cu K").is_none());
    let said = call(&mut h, "align", again.clone());
    assert!(said.contains("8335.00 → 8333 eV"), "{said}");

    let spin = egui::accesskit::Role::SpinButton;
    type_in(&mut h, spin, "from (eV)", "8340");
    type_in(&mut h, spin, "to (eV)", "8344");
    set_e0(&mut h, 8360.0);
    let shown = (field(&h, "from (eV)"), field(&h, "to (eV)"));
    assert_eq!(shown, ("8340.0".into(), "8344.0".into()));
    let said = call(&mut h, "align", again.clone());
    assert!(said.contains("8340.00 → 8344 eV"), "{said}");

    // Er L3 lies 25 eV over Ni K, as far as a measured Ni K may.
    let said = call(&mut h, "align", json!({"mode": "calibrate", "group": "er"}));
    assert!(said.contains("→ 8358 eV"), "{said}");
    let said = call(&mut h, "align", again);
    assert!(said.contains("8358.00 → 8358 eV"), "{said}");
    h.state_mut().align.open = false;

    let atoms = json!({"algorithm": "atoms", "make_group": false});
    set_e0(&mut h, 8979.0);
    let mut picked = atoms.clone();
    picked["group"] = "cu".into();
    let said = call(&mut h, "selfabs", picked.clone());
    assert!(said.starts_with("Atoms on Cu K of Cu"), "{said}");
    set_e0(&mut h, 8333.0);
    let said = call(&mut h, "selfabs", atoms.clone());
    assert!(said.starts_with("Atoms on Ni K of Ni"), "{said}");

    let text = egui::accesskit::Role::TextInput;
    type_in(&mut h, text, "formula", "CuNiO");
    set_e0(&mut h, 8979.0);
    let said = call(&mut h, "selfabs", atoms.clone());
    assert!(said.starts_with("Atoms on Cu K of CuNiO"), "{said}");
    type_in(&mut h, text, "absorber", "O");
    set_e0(&mut h, 8333.0);
    let said = call(&mut h, "selfabs", atoms.clone());
    assert!(said.starts_with("Atoms on O K of CuNiO"), "{said}");
    let said = call(&mut h, "selfabs", picked.clone());
    assert!(said.starts_with("Atoms on Ni K of CuNiO"), "{said}");
    set_e0(&mut h, 7112.0);
    let said = call(&mut h, "selfabs", picked);
    assert!(said.starts_with("Atoms on Fe K of Fe"), "{said}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// MBACK's element and edge follow the E0 of the spectrum picked, until one is
/// set by hand; a new pick guesses them again.
#[test]
fn mbacks_element_follows_the_e0_of_its_spectrum() {
    use serde_json::json;
    let dir = folder(
        "mbackguess",
        &[("cu.dat", CU_XMU), ("er.dat", &shifted(-619.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("er.dat")]);
    // The energies move along, so that the edge stays where E0 says it is.
    let set_e0 = |h: &mut Harness<'static, XafsViewApp>, i: usize, e0: f64| {
        let app = h.state_mut();
        let mut g = app.session.groups[i].clone();
        let by = e0 - g.e0.unwrap();
        g.energy.iter_mut().for_each(|e| *e += by);
        g.e0 = Some(e0);
        app.apply_group_changes(vec![GroupChange::Replace(i, g)]);
        h.run();
    };
    let call = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let app = h.state_mut();
        let args = serde_json::from_value(args).unwrap();
        let said = app.mback.apply_mcp(&app.session.groups, &args).unwrap();
        h.run();
        said
    };
    let element = |h: &Harness<'static, XafsViewApp>| {
        let role = egui::accesskit::Role::SpinButton;
        let z = h.get_by_role_and_label(role, "element Z").value();
        z.unwrap().parse::<u16>().unwrap()
    };

    set_e0(&mut h, 0, 8979.0);
    let said = call(&mut h, json!({"spectrum": "cu", "run": false}));
    assert!(said.contains("Z 29 (Cu) K edge"), "{said}");
    set_e0(&mut h, 0, 8333.0);
    assert_eq!(element(&h), 28);
    click(&mut h, "Run MBACK");
    h.get_by_label_contains("spectrum cu, Z 28 (Ni) K edge");
    set_e0(&mut h, 0, 8979.0);
    let said = call(&mut h, json!({}));
    assert!(said.contains("Z 29 (Cu) K edge: MBACK edge step"), "{said}");

    type_in(&mut h, "element Z", "30");
    set_e0(&mut h, 0, 8333.0);
    assert_eq!(element(&h), 30);
    let said = call(&mut h, json!({"run": false}));
    assert!(said.contains("Z 30 (Zn) K edge"), "{said}");
    h.state_mut().remove_group(1);
    h.run();
    assert_eq!(element(&h), 30);
    let said = call(&mut h, json!({"spectrum": "cu", "run": false}));
    assert!(said.contains("Z 28 (Ni) K edge"), "{said}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// MBACK guesses the element of a spectrum not computed yet, as a batch edit
/// leaves one, from the E0 its settings hold, else the one found on it.
#[test]
fn mback_guesses_the_element_of_a_spectrum_not_computed_yet() {
    use serde_json::json;
    let dir = folder(
        "mbackuncomputed",
        &[("cu.dat", CU_XMU), ("er.dat", &shifted(-619.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("er.dat")]);
    let app = h.state_mut();
    let pick = |app: &mut XafsViewApp, label: &str| {
        let args = serde_json::from_value(json!({"spectrum": label, "run": false}));
        let groups = &app.session.groups;
        app.mback.apply_mcp(groups, &args.unwrap()).unwrap()
    };
    let mut g = app.session.groups[0].clone();
    g.e0 = None;
    let settings = g.reduced_with.take();
    for (set, element) in [(Some(8333.0), "Z 28 (Ni) K"), (None, "Z 29 (Cu) K")] {
        g.reduced_with = settings.clone().filter(|_| set.is_some());
        if let Some(settings) = &mut g.reduced_with {
            settings.pre.e0 = set;
        }
        app.apply_group_changes(vec![GroupChange::Replace(0, g.clone())]);
        let said = pick(app, "er");
        assert!(said.contains("Z 68 (Er) L3"), "{said}");
        let said = pick(app, "cu");
        assert!(said.contains(element), "{said}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A spectrum of an M5 edge, which MBACK does not take, has no guess: the window
/// does not keep the element of the group before, and a run needs both given.
#[test]
fn mback_keeps_no_element_for_an_edge_it_does_not_take() {
    use serde_json::json;
    let dir = folder(
        "mbackm5",
        &[("cu.dat", CU_XMU), ("np.dat", &shifted(-5312.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("np.dat")]);
    let app = h.state_mut();
    let mut g = app.session.groups[1].clone();
    g.e0 = Some(3667.0);
    app.apply_group_changes(vec![GroupChange::Replace(1, g)]);
    let call = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let app = h.state_mut();
        let args = serde_json::from_value(args).unwrap();
        let said = app.mback.apply_mcp(&app.session.groups, &args);
        h.run();
        said
    };
    let element = |h: &Harness<'static, XafsViewApp>| {
        let role = egui::accesskit::Role::SpinButton;
        h.get_by_role_and_label(role, "element Z").value().unwrap()
    };
    let can_run = |h: &Harness<'static, XafsViewApp>| {
        !h.get_by_label("Run MBACK").accesskit_node().is_disabled()
    };
    const WHY: &str = "MBACK takes a K, L1, L2 or L3 edge, and this spectrum's is Np M5: set the \
                       element Z and the edge";

    call(&mut h, json!({"spectrum": "cu"})).unwrap();
    for given in [
        json!({"spectrum": "np"}),
        json!({"spectrum": "np", "z": 93}),
        json!({"spectrum": "np", "edge": "L3"}),
    ] {
        assert_eq!(call(&mut h, given).unwrap_err(), WHY);
        let said = call(&mut h, json!({"run": false})).unwrap();
        let before = "spectrum cu, Z 29 (Cu) K edge: MBACK edge step";
        assert!(said.starts_with(before), "{said}");
    }
    assert!(can_run(&h));

    let said = call(&mut h, json!({"spectrum": "np", "run": false})).unwrap();
    let none = "spectrum np, Z not set, edge not set: no result";
    assert_eq!(said, format!("{none}; {WHY}"));
    h.get_by_label(WHY);
    assert_eq!(element(&h), "—");
    assert!(!can_run(&h));
    type_in(&mut h, "element Z", "93");
    assert_eq!(element(&h), "93");
    h.get_by_label(WHY);
    assert!(!can_run(&h));
    click(&mut h, "L3");
    assert!(can_run(&h) && h.query_by_label(WHY).is_none());
    h.get_by_label_contains("Np L3 is tabulated at");
    click(&mut h, "Run MBACK");
    let said = call(&mut h, json!({"run": false})).unwrap();
    assert!(said.starts_with("spectrum np, Z 93 (Np) L3 edge"), "{said}");

    let said = call(&mut h, json!({"spectrum": "cu", "run": false})).unwrap();
    assert!(said.contains("Z 29 (Cu) K edge"), "{said}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// An E0 set outside the energies leaves a computed group at the E0 found. Not
/// computed yet, the group has the one set, and MBACK refuses it.
#[test]
fn mback_refuses_an_e0_set_outside_the_energies() {
    use serde_json::json;
    let dir = folder("mbackoutside", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let run = |h: &mut Harness<'static, XafsViewApp>, set: f64, computed: bool| {
        let app = h.state_mut();
        let mut g = app.session.groups[0].clone();
        g.reduced_with.as_mut().unwrap().pre.e0 = Some(set);
        g.e0 = computed.then_some(8977.58);
        app.apply_group_changes(vec![GroupChange::Replace(0, g)]);
        let args = serde_json::from_value(json!({"spectrum": "cu", "z": 29, "edge": "K"}));
        let said = app.mback.apply_mcp(&app.session.groups, &args.unwrap());
        h.run();
        said
    };
    assert!(run(&mut h, 8979.0, false).is_ok());
    for set in [8000.0, 12000.0] {
        let said = run(&mut h, set, true).unwrap();
        assert!(said.contains("MBACK edge step 2.16477"), "{said}");
        let why = run(&mut h, set, false).unwrap_err();
        let outside = format!("MBACK: E0 {set:.2} eV is outside its energies, ");
        assert!(why.contains(&outside), "{why}");
        assert!(why.contains("set on the Autobk tab"), "{why}");
        h.get_by_label_contains(&outside);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// MBACK fits over the ranges its group was normalized with, and shows the edge
/// step the group has. The numbers are larch's: `pre_edge` with these settings,
/// then `mback_norm` with `nvict=0`.
#[test]
fn mback_fits_over_its_groups_own_ranges() {
    use crate::mcp::McpRequest;
    use serde_json::json;
    let dir = folder(
        "mbackranges",
        &[("cu.dat", CU_XMU), ("ce.dat", &shifted(-3256.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("ce.dat")]);
    let reduce = |h: &mut Harness<'static, XafsViewApp>, i: usize, autobk: serde_json::Value| {
        h.state_mut().session.current = Some(i);
        h.run();
        let set = serde_json::from_value(json!({ "autobk": autobk })).unwrap();
        h.state_mut().apply_mcp_params(set).unwrap();
        output_files::ask(h, |reply| McpRequest::RunAutobk { reply }).unwrap();
    };
    let mback = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let app = h.state_mut();
        let args = serde_json::from_value(args).unwrap();
        app.mback.apply_mcp(&app.session.groups, &args)
    };
    let steps = |mback: f64, polynomial: f64| {
        format!("MBACK edge step {mback:.5}, polynomial edge step {polynomial:.5}")
    };
    let cu = || json!({"spectrum": "cu", "z": 29, "edge": "K"});
    let said = mback(&mut h, cu()).unwrap();
    assert!(said.contains(&steps(2.164768, 2.298752)), "{said}");

    let own = json!({"pre1": -150, "pre2": -40, "norm1": 150, "norm2": 500, "nnorm": 1});
    reduce(&mut h, 0, own);
    let said = mback(&mut h, cu()).unwrap();
    assert!(said.contains(&steps(2.382119, 2.394493)), "{said}");
    reduce(&mut h, 0, json!({"edge_step": 2.6}));
    let said = mback(&mut h, cu()).unwrap();
    assert!(said.contains(&steps(2.382119, 2.6)), "{said}");

    // Ce L2 stands 442 eV above L3, below this norm2.
    let own = json!({"pre1": -150, "pre2": -40, "norm1": 100, "norm2": 550, "nnorm": 1,
        "edge_step_auto": true});
    reduce(&mut h, 1, own);
    let said = mback(&mut h, json!({"spectrum": "ce", "z": 58, "edge": "L3"})).unwrap();
    assert!(said.contains(&steps(2.359351, 2.306924)), "{said}");
    reduce(&mut h, 1, json!({"norm1": 450, "norm2": 550}));
    let why = mback(&mut h, json!({"z": 58, "edge": "L3"})).unwrap_err();
    let above = "the normalization range (norm1 to norm2) starts above the L2 edge";
    let tab = "E0 and the ranges are set on the Autobk tab";
    assert!(why.contains(above) && why.ends_with(tab), "{why}");
    let why = mback(&mut h, json!({"spectrum": "cu", "z": 26, "edge": "K"})).unwrap_err();
    assert!(
        why.contains("does not step up") && why.contains(tab),
        "{why}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// MBACK says when the edge chosen is tabulated far from the spectrum's E0, where
/// it can still fit f2, to the step of another element. One whose f2 has no edge in
/// the scan is refused.
#[test]
fn mback_says_when_its_edge_is_far_from_e0() {
    use serde_json::json;
    let dir = folder("mbackfar", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let run = |h: &mut Harness<'static, XafsViewApp>, z: u16, edge: &str| {
        let app = h.state_mut();
        let args = serde_json::from_value(json!({"spectrum": "cu", "z": z, "edge": edge}));
        let said = app.mback.apply_mcp(&app.session.groups, &args.unwrap());
        h.run();
        said
    };
    for (edge, step, far) in [
        (
            "L2",
            2.36836,
            "Ho L2 is tabulated at 8918 eV, 60 eV below E0",
        ),
        (
            "L1",
            1.32723,
            "Ho L1 is tabulated at 9394 eV, 416 eV above E0",
        ),
    ] {
        let said = run(&mut h, 67, edge).unwrap();
        assert!(said.contains(&format!("MBACK edge step {step}")), "{said}");
        let far = format!("{far}: check the element, the edge and E0");
        assert!(said.ends_with(&far), "{said}");
        h.get_by_label(&far);
    }
    let said = run(&mut h, 29, "K").unwrap();
    assert!(!said.contains("tabulated"), "{said}");
    assert!(h.query_by_label_contains("is tabulated at").is_none());

    // Not computed yet and no E0 set, as an edit of μ(E) leaves a group.
    let computed = h.state().session.groups[0].clone();
    let mut g = computed.clone();
    (g.e0, g.reduced_with) = (None, None);
    let replace = |h: &mut Harness<'static, XafsViewApp>, g| {
        let app = h.state_mut();
        app.apply_group_changes(vec![GroupChange::Replace(0, g)]);
    };
    replace(&mut h, g);
    let said = run(&mut h, 67, "L1").unwrap();
    assert!(said.contains("MBACK edge step 1.32723"), "{said}");
    let far = "Ho L1 is tabulated at 9394 eV, 416 eV above E0: check the element, the edge and E0";
    assert!(said.ends_with(far), "{said}");
    h.get_by_label(far);
    replace(&mut h, computed);

    let why = run(&mut h, 32, "K").unwrap_err();
    assert!(
        why.starts_with("spectrum cu, Z 32 (Ge) K edge: MBACK: f2 matches the spectrum"),
        "{why}"
    );
    assert!(why.contains("only at a scale of -0.071"), "{why}");
    let far = "Ge K is tabulated at 11103 eV, 2125 eV above E0: check the element, the edge and E0";
    assert!(why.ends_with(far), "{why}");
    h.get_by_label(far);
    h.get_by_label_contains("only at a scale of -0.071");
    std::fs::remove_dir_all(dir).unwrap();
}

/// What a calculator computed, or why it could not, leaves the screen when a
/// number it was computed from changes.
#[test]
fn a_calculators_answer_goes_with_its_inputs() {
    let mut h = harness();
    h.state_mut().ion_chamber.open = true;
    h.run();
    click(&mut h, "Compute fluxes");
    h.get_by_label("incident");
    click(&mut h, "nitrogen");
    assert!(h.query_by_label("incident").is_none());
    click(&mut h, "Compute fluxes");
    h.get_by_label("select at least one gas");
    click(&mut h, "argon");
    assert!(h.query_by_label("select at least one gas").is_none());
    click(&mut h, "Compute fluxes");
    h.get_by_label("incident");
    type_in(&mut h, "energy (eV)", "9000");
    assert!(h.query_by_label("incident").is_none());
    h.state_mut().ion_chamber.open = false;

    h.state_mut().powder.open = true;
    h.run();
    click(&mut h, "Compute weight");
    h.get_by_label("sample mass");
    type_in(&mut h, "energy (eV)", "8000");
    assert!(h.query_by_label("sample mass").is_none());
    click(&mut h, "Compute weight");
    h.get_by_label("sample mass");
}

/// How a build of feff.inp went is said beside the cell it was of.
#[test]
fn a_feff_inp_builds_outcome_goes_with_its_cell() {
    let mut h = harness();
    h.state_mut().tab = Tab::Atoms;
    let app = h.state_mut();
    let args = serde_json::from_value(serde_json::json!({"alpha": 10.0, "beta": 10.0})).unwrap();
    let e = app
        .atoms_tab
        .apply_mcp(&args, &mut app.feff_inp)
        .unwrap_err();
    h.run();
    assert!(h.query_all_by_label(&e).next().is_some(), "{e}");
    type_in(&mut h, "α", "90");
    assert!(h.query_all_by_label(&e).next().is_none(), "{e}");
    type_in(&mut h, "β", "90");
    click(&mut h, "Build feff.inp");
    h.state_mut().tab = Tab::Atoms;
    h.run();
    h.get_by_label_contains("built feff.inp: ");
    type_in(&mut h, "a", "4");
    assert!(h.query_by_label_contains("built feff.inp: ").is_none());
}

/// Why no in-situ map was built is said beside the settings it was asked with,
/// and how a profile's peak fit went beside that profile.
#[test]
fn an_insitu_failure_goes_with_what_it_was_of() {
    use serde_json::json;
    let dir = folder(
        "insitufail",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &["cu.dat", "low.dat"].map(|n| dir.join(n)));
    let call = |h: &mut Harness<'static, XafsViewApp>, v: serde_json::Value| {
        let args = serde_json::from_value(v).unwrap();
        let app = h.state_mut();
        app.insitu.apply_mcp(&app.session.groups, &args).unwrap();
        h.run();
    };
    call(&mut h, json!({"channel": "xanes", "scan": 1, "x": 9000.0}));

    let e = "energy grid needs stop > start and at least 2 steps";
    type_in(&mut h, "Stop [eV]", "100");
    click(&mut h, "Build map");
    h.get_by_label(e);
    type_in(&mut h, "Stop [eV]", "9100");
    assert!(h.query_by_label(e).is_none());
    click(&mut h, "Build map");
    call(&mut h, json!({"scan": 1, "x": 9000.0}));

    click(&mut h, "Fit peaks");
    h.get_by_label_contains("Fitted ");
    call(&mut h, json!({"scan": 2}));
    assert!(h.query_by_label_contains("Fitted ").is_none());
    call(&mut h, json!({"scan": 1}));
    h.get_by_label_contains("Fitted ");
    click(&mut h, "Time trace");
    click(&mut h, "Fit peaks");
    h.get_by_label("Fit failed: need at least 6 points");
    click(&mut h, "Scan curve");
    assert!(h.query_by_label_contains("Fit failed").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A profile's peak fit that came to the end of its steps says so; one that
/// settled does not.
#[test]
fn a_profiles_peak_fit_says_that_it_gave_up() {
    let dir = folder("insitugaveup", &[]);
    let gives_up = [-3.67, -4.76, -5.26, -4.89, -3.78, -2.41, -1.26, -0.54];
    let settles = [0.0, 0.1, 1.2, 4.1, 4.2, 1.1, 0.2, 0.0];
    let rows = gives_up.iter().zip(&settles).enumerate();
    let rows: Vec<String> = rows.map(|(x, (a, b))| format!("{x}\t{a}\t{b}")).collect();
    let file = dir.join("map.dat");
    std::fs::write(&file, format!("R\ta\tb\n{}\n", rows.join("\n"))).unwrap();
    let mut h = harness();
    for (scan, gave_up) in [(1, true), (2, false)] {
        let call = serde_json::json!({"file": file, "scan": scan, "x": 2.0});
        let args = serde_json::from_value(call).unwrap();
        let app = h.state_mut();
        app.insitu.apply_mcp(&app.session.groups, &args).unwrap();
        h.run();
        click(&mut h, "Fit peaks");
        h.get_by_label_contains("Fitted 1 Gaussian(s)");
        let note = h.query_by_label_contains("the search for the peaks gave up after 101 steps");
        assert_eq!(note.is_some(), gave_up, "scan {scan}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Beside a peak at the end of the range, which the search runs off after.
#[test]
fn a_peak_fit_that_gave_up_is_told_by_group() {
    use crate::mcp::McpRequest;
    use feffit::xasdata::XasGroup;
    use output_files::ask;
    use serde_json::json;
    let mut h = harness();
    for (label, at) in [("off", 5.0), ("on", 0.0)] {
        let x = || (-6..6).map(f64::from);
        let bump = |x: f64| (-0.5 * ((x - at) / 0.7).powi(2)).exp() + 0.3;
        let mut g = XasGroup::from_mu(label, x().map(|x| 9000.0 + x).collect(), vec![0.0; 12]);
        (g.e0, g.norm) = (Some(9000.0), Some(x().map(bump).collect()));
        h.state_mut().session.add_group(g);
    }
    for (groups, told) in [
        (json!(["off"]), 1),
        (json!(["on"]), 0),
        (json!(["on", "off"]), 1),
    ] {
        let args = json!({"groups": groups, "space": "norm", "emin": -50, "emax": 50,
            "lineshapes": [{"shape": "pvoigt", "height": 1, "center": 9001, "width": 1,
                            "extra": 0.5, "fix": []}]});
        let args = serde_json::from_value(args).unwrap();
        let said = ask(&mut h, |reply| McpRequest::PeakFit { args, reply }).unwrap();
        h.run();
        let line = "After the fit of off: the search for the peaks gave up after ";
        assert_eq!(said.matches(line).count(), told, "{groups}: {said}");
        assert_eq!(
            h.query_all_by_label_contains(line).count(),
            told,
            "{groups}"
        );
    }
}

/// The unknown is next to nothing beside the spectra, whose misfit then moves
/// by its rounding only.
#[test]
fn a_pca_fit_that_gave_up_on_the_scale_is_told() {
    use crate::mcp::McpRequest;
    use feffit::xasdata::XasGroup;
    use output_files::ask;
    use serde_json::json;
    let mut h = harness();
    let unknown = |size: f64| [1.0, -2.0, 4.0, -8.0, -9.0].map(|v| v * size).to_vec();
    for (label, norm) in [
        ("a", vec![-0.6, -0.8, -1.4, -1.1, -0.8]),
        ("b", vec![0.1, 1.4, 1.0, 1.3, 0.5]),
        ("blank", unknown(2.1e-17)),
        ("sample", unknown(1.0)),
    ] {
        let energy = (0..5).map(|j| 9000.0 + f64::from(j)).collect();
        let mut g = XasGroup::from_mu(label, energy, vec![0.0; 5]);
        (g.e0, g.norm) = (Some(9001.0), Some(norm));
        h.state_mut().session.add_group(g);
    }
    let mut pca = |args: serde_json::Value| {
        let args = serde_json::from_value(args).unwrap();
        let said = ask(&mut h, |reply| McpRequest::Pca { args, reply }).unwrap();
        h.run();
        let gave_up = "the search for the scale of the unknown gave up after ";
        let shown = format!("reconstruction of blank: {gave_up}");
        let told = said.matches(gave_up).count();
        assert_eq!(
            h.query_all_by_label_contains(&shown).count(),
            told,
            "{said}"
        );
        told
    };
    pca(json!({"training": ["a", "b"], "array": "norm", "action": "train"}));
    assert_eq!(pca(json!({"unknown": "blank", "action": "fit"})), 1);
    assert_eq!(pca(json!({"unknown": "sample", "action": "fit"})), 0);
}

/// The reason in a refused mback call, which its window shows apart from the
/// element, the edge and how far that is from E0.
fn mbacks_reason(said: String) -> String {
    let (_, why) = said.split_once(" edge: ").unwrap();
    let (why, _) = why.rsplit_once("; ").unwrap();
    why.to_owned()
}

/// Why a run failed is said while the settings it failed with are set, and not
/// beside others.
#[test]
fn a_reason_goes_with_the_settings_a_run_failed_with() {
    use serde_json::json;
    let dir = folder(
        "reasons",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("mix.dat", &cu_mixture(0.3)),
            ("far.dat", &shifted(5000.0)),
        ],
    );
    let mut h = harness();
    let paths = ["cu.dat", "low.dat", "mix.dat", "far.dat"].map(|n| dir.join(n));
    load(&mut h, &paths);
    fn args<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> T {
        serde_json::from_value(v).unwrap()
    }
    let app = h.state_mut();
    let e = app
        .mback
        .apply_mcp(
            &app.session.groups,
            &args(json!({"spectrum": "cu", "edge": "L3"})),
        )
        .map_err(mbacks_reason)
        .unwrap_err();
    h.run();
    h.get_by_label(&e);
    click(&mut h, "K");
    assert!(h.query_by_label(&e).is_none(), "{e}");
    click(&mut h, "Run MBACK");
    h.get_by_label_contains("spectrum cu, Z 29 (Cu) K edge");
    h.state_mut().mback.open = false;

    let lcf = |h: &mut Harness<'static, XafsViewApp>, v: serde_json::Value| {
        let app = h.state_mut();
        let told = app.lcf.apply_mcp(&app.session.groups, &[], &args(v));
        h.run();
        told
    };
    let e = lcf(
        &mut h,
        json!({"target": "mix", "standards": ["cu", "low"], "emin": 9050.0, "emax": 8950.0}),
    )
    .unwrap_err();
    h.get_by_label(&e);
    type_in(&mut h, "E range", "8940");
    assert!(h.query_by_label(&e).is_none(), "{e}");
    let e = lcf(&mut h, json!({"emin": 20000.0, "emax": 21000.0})).unwrap_err();
    let none = "no energy from 20000.0 to 21000.0 eV was measured in every spectrum";
    assert!(e.starts_with(none), "{e}");
    h.get_by_label(&e);
    lcf(
        &mut h,
        json!({"emin": 8950.0, "emax": 9050.0, "run": false}),
    )
    .unwrap();
    assert!(h.query_by_label(&e).is_none(), "{e}");
    h.state_mut().lcf.open = false;

    let pca = |h: &mut Harness<'static, XafsViewApp>, v: serde_json::Value| {
        let app = h.state_mut();
        let told = app.pca.apply_mcp(&app.session.groups, &args(v));
        h.run();
        told
    };
    let training = ["cu", "low", "mix"];
    let e = pca(
        &mut h,
        json!({"training": training, "emin": 20000.0, "emax": 21000.0, "action": "train"}),
    )
    .unwrap_err();
    h.get_by_label(&e);
    pca(&mut h, json!({"emin": 8950.0, "emax": 9050.0})).unwrap();
    assert!(h.query_by_label(&e).is_none(), "{e}");
    pca(&mut h, json!({"action": "train"})).unwrap();
    let e = pca(&mut h, json!({"unknown": "far", "action": "fit"})).unwrap_err();
    h.get_by_label(&e);
    pca(&mut h, json!({"unknown": "mix"})).unwrap();
    assert!(h.query_by_label(&e).is_none(), "{e}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A group whose E0 is a tabulated energy itself has that edge in every
/// window: Er L3 at its 8358 eV is not taken for Ni K, 25 eV below.
#[test]
fn an_e0_at_a_tabulated_energy_names_that_edge() {
    use serde_json::json;
    let dir = folder("exactedge", &[("er.dat", &shifted(-621.0))]);
    let mut h = harness();
    load(&mut h, &[dir.join("er.dat")]);
    let app = h.state_mut();
    let mut g = app.session.groups[0].clone();
    g.e0 = Some(8358.0);
    app.apply_group_changes(vec![GroupChange::Replace(0, g)]);
    let groups = &app.session.groups;
    let args = serde_json::from_value(json!({"spectrum": "er", "run": false}));
    let said = app.mback.apply_mcp(groups, &args.unwrap()).unwrap();
    assert!(said.contains("Z 68 (Er) L3 edge"), "{said}");
    let args = serde_json::from_value(json!({"group": "er", "algorithm": "atoms"}));
    let fallback = app.reduction.reduce_params();
    let r = app.selfabs.apply_mcp(groups, &fallback, &args.unwrap());
    let said = app.apply_group_tool(r).unwrap();
    assert!(said.starts_with("Atoms on Er L3 of Er"), "{said}");
    h.state_mut().set_e0.open = true;
    h.run();
    click(&mut h, "the tabulated value");
    h.get_by_label_contains("→ Er L3 8358.00 eV");
    std::fs::remove_dir_all(dir).unwrap();
}

/// An Athena project of one spectrum, once for each name, element, edge and
/// E0, its energies moved along with that E0.
fn write_edges_project(path: &std::path::Path, records: &[(&str, &str, &str, f64)]) {
    let mut project = feffit::xasdata::AthenaProject::read(ATHENA_PRJ.as_ref()).unwrap();
    let spectrum = project.records.swap_remove(0);
    let of_edge = |&(name, element, edge, e0): &(&str, &str, &str, f64)| {
        let mut r = spectrum.clone();
        let by = e0 - r.arg_f64("bkg_e0").unwrap();
        r.x.iter_mut().for_each(|x| *x += by);
        r.key = name.to_owned();
        r.set_arg("label", name);
        r.set_arg("bkg_e0", e0);
        r.set_arg("bkg_z", element);
        r.set_arg("fft_edge", edge);
        r
    };
    project.records = records.iter().map(of_edge).collect();
    project.write(path).unwrap();
}

/// Set E0's tabulated value follows an Athena record as far as its E0 bears it
/// out: the edge named, another of its element where the letter is wrong, as
/// larch writes a K for every edge, else the edge at E0. An E0 at no edge at
/// all is put on the edge named.
#[test]
fn a_record_names_the_edge_as_far_as_its_e0_bears_it_out() {
    use serde_json::json;
    let records = [
        ("pt", "Pt", "k", 11562.58),
        ("la", "La", "k", 5486.0),
        ("pr", "Pr", "l3", 5981.0),
        ("cr", "Cr", "k", 5972.0),
        ("other", "Fe", "k", 8981.0),
        ("none", "H", "k", 8981.0),
        ("astray", "Cu", "k", 9012.0),
    ];
    let edges = [
        ("Pt L3", 11564.0),
        ("La L3", 5483.0),
        ("Pr L3", 5964.0),
        ("Cr K", 5989.0),
        ("Cu K", 8979.0),
        ("Cu K", 8979.0),
        ("Cu K", 8979.0),
    ];
    let dir = folder("recordedges", &[]);
    let path = dir.join("edges.prj");
    write_edges_project(&path, &records);
    let mut h = harness();
    assert!(h.state_mut().load_athena(path));
    settle(&mut h);
    let app = h.state_mut();
    app.set_e0.open = true;
    let all = serde_json::from_value(json!({"method": "tabulated", "scope": "all"})).unwrap();
    let fallback = app.reduction.reduce_params();
    let groups = &app.session.groups;
    let r = app.set_e0.apply_mcp(groups, None, &[], &fallback, &all);
    h.run();
    for ((name, _, _, e0), (edge, energy)) in records.into_iter().zip(edges) {
        h.get_by_label(&format!("{name} — E0 {e0:.2} eV → {edge} {energy:.2} eV"));
    }
    let app = h.state_mut();
    let said = app.apply_group_tool(r).unwrap();
    assert!(said.contains("pt 11564.00 eV, la 5483.00 eV"), "{said}");
    let pt = app.session.groups[0].settings(&fallback);
    assert_eq!(
        (app.session.groups[0].e0, pt.pre.e0),
        (Some(11564.0), Some(11564.0))
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// That every window that starts from an edge takes `group` for `edge`,
/// tabulated at `energy`: MBACK, Self-absorption, Calibrate and Set E0.
fn assert_taken_for(h: &mut Harness<'static, XafsViewApp>, group: &str, edge: &str, energy: f64) {
    let app = h.state_mut();
    let groups = &app.session.groups;
    let fallback = app.reduction.reduce_params();
    let args = serde_json::from_value(json!({"spectrum": group, "run": false}));
    let said = app.mback.apply_mcp(groups, &args.unwrap()).unwrap();
    let (element, label) = edge.split_once(' ').unwrap();
    assert!(
        said.contains(&format!("({element}) {label} edge")),
        "{group}: {said}"
    );
    let args = serde_json::from_value(json!({"group": group, "algorithm": "atoms"}));
    let r = app.selfabs.apply_mcp(groups, &fallback, &args.unwrap());
    let said = r.unwrap().0;
    let on = format!("Atoms on {edge} of {element}:");
    assert!(said.starts_with(&on), "{group}: {said}");
    let args = serde_json::from_value(json!({"mode": "calibrate", "group": group}));
    let r = app.align.apply_mcp(groups, &fallback, &args.unwrap());
    let said = r.unwrap().0;
    assert!(
        said.contains(&format!("→ {energy} eV, shift")),
        "{group}: {said}"
    );
    app.session.current = groups.iter().position(|g| g.label == group);
    app.set_e0.open = true;
    h.run();
    click(h, "the tabulated value");
    h.get_by_label_contains(&format!("→ {edge} {energy:.2} eV"));
    h.state_mut().set_e0.open = false;
    h.run();
}

/// No E0 outside a group's energies is set or reported: Set E0 and Calibrate
/// name the group, say why and leave it as it was.
#[test]
fn an_e0_outside_the_energies_is_not_set() {
    let above = |line: &&str| {
        let energy = line.split_whitespace().next().and_then(|e| e.parse().ok());
        energy.is_none_or(|e: f64| e > 8982.0)
    };
    let scan = shifted(12.0);
    let cut: Vec<&str> = scan.lines().filter(above).collect();
    let dir = folder(
        "e0outside",
        &[("cu.dat", &shifted(0.0)), ("cut.dat", &cut.join("\n"))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("cut.dat")]);
    let app = h.state_mut();
    let was = format!("{:?}", app.session.groups[1]);
    let fallback = app.reduction.reduce_params();
    let args = json!({"method": "tabulated", "scope": "all"});
    let args = serde_json::from_value(args).unwrap();
    let groups = &app.session.groups;
    let r = app.set_e0.apply_mcp(groups, None, &[], &fallback, &args);
    let said = app.apply_group_tool(r).unwrap();
    let outside = "E0 8979.00 eV is outside its energies, 8982.862 to";
    assert!(
        said.starts_with(
            "E0 of 1 group(s) set to the tabulated value: cu 8979.00 eV; not set: cut: "
        ),
        "{said}"
    );
    assert!(said.contains(outside), "{said}");
    assert_eq!(format!("{:?}", app.session.groups[1]), was);
    h.run();
    h.get_by_label_contains(&format!("→ Cu K 8979.00 eV ({outside}"));

    let app = h.state_mut();
    let args = json!({"mode": "calibrate", "group": "cut", "from": 8979.0, "to": 8990.0});
    let args = serde_json::from_value(args).unwrap();
    let r = app.align.apply_mcp(&app.session.groups, &fallback, &args);
    let said = app.apply_group_tool(r).unwrap_err();
    assert!(said.starts_with(&format!("cut: {outside}")), "{said}");
    assert_eq!(format!("{:?}", app.session.groups[1]), was);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Every window that starts from an edge follows an Athena record as Set E0
/// does: Fluo corrects at the edge named, a step is as wide as its core hole.
#[test]
fn every_window_takes_the_edge_the_record_names() {
    let records = [
        ("er", "Er", "l3", 8350.0),
        ("pr", "Pr", "l3", 5981.0),
        ("la", "La", "k", 5473.0),
        ("cr", "Cr", "k", 5972.0),
    ];
    let edges = [
        ("Er L3", 8358.0),
        ("Pr L3", 5964.0),
        ("La L3", 5483.0),
        ("Cr K", 5989.0),
    ];
    let dir = folder("windowedges", &[]);
    let path = dir.join("edges.prj");
    write_edges_project(&path, &records);
    let mut h = harness();
    assert!(h.state_mut().load_athena(path));
    settle(&mut h);
    for ((name, ..), (edge, energy)) in records.into_iter().zip(edges) {
        assert_taken_for(&mut h, name, edge, energy);
    }
    let app = h.state_mut();
    let groups = &app.session.groups;
    let fallback = app.reduction.reduce_params();
    let args = json!({"group": "pr", "algorithm": "fluo", "formula": "PrCrO3"});
    let args = serde_json::from_value(args).unwrap();
    let said = app.selfabs.apply_mcp(groups, &fallback, &args).unwrap().0;
    assert!(said.starts_with("Fluo on Pr L3 of PrCrO3:"), "{said}");
    let args = json!({"group": "er", "lineshapes": [{"shape": "atan"}], "fit": false});
    let args = serde_json::from_value(args).unwrap();
    let said = app.peak_fit.apply_mcp(groups, &args).unwrap();
    let core = xraydb::XrayDb::new().core_width("Er", Some("L3")).unwrap()["L3"];
    assert!(said.contains(&format!("width = {core:.3}\n")), "{said}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A foil is calibrated to the edge of its own record, not to its group's.
#[test]
fn a_foil_is_calibrated_to_the_edge_of_its_own_record() {
    let dir = folder("foiledge", &[]);
    let path = dir.join("edges.prj");
    let records = [
        ("scan", "Ni", "k", 8350.0),
        ("  Ref scan", "Er", "l3", 8350.0),
    ];
    write_edges_project(&path, &records);
    let mut project = feffit::xasdata::AthenaProject::read(&path).unwrap();
    let scan = project.records[0].key.clone();
    project.records[1].set_arg("reference", scan);
    project.write(&path).unwrap();
    let mut h = harness();
    assert!(h.state_mut().load_athena(path));
    settle(&mut h);
    let app = h.state_mut();
    let fallback = app.reduction.reduce_params();
    for (compare, to) in [("mu", 8333), ("reference", 8358)] {
        let args = json!({"mode": "calibrate", "compare": compare, "group": "scan"});
        let args = serde_json::from_value(args).unwrap();
        let groups = &app.session.groups;
        let said = app.align.apply_mcp(groups, &fallback, &args).unwrap().0;
        assert!(said.contains(&format!("→ {to} eV, shift")), "{said}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A scan known by its E0 alone is of the edge nearest it, on either side of
/// the middle between a K and an L3 edge that lie close.
#[test]
fn a_scan_known_by_its_e0_alone_is_of_the_nearest_edge() {
    let scans = [
        ("pr", 5964.58, "Pr L3", 5964.0),
        ("cr", 5980.0, "Cr K", 5989.0),
        ("la", 5487.6, "La L3", 5483.0),
        ("v", 5468.0, "V K", 5465.0),
    ];
    let texts = scans.map(|(name, e0, ..)| (format!("{name}.dat"), shifted(e0 - 8979.0)));
    let files: Vec<(&str, &str)> = texts.iter().map(|(n, t)| (&**n, &**t)).collect();
    let dir = folder("nearestedge", &files);
    let mut h = harness();
    load(&mut h, &texts.each_ref().map(|(name, _)| dir.join(name)));
    for (i, (name, e0, edge, energy)) in scans.into_iter().enumerate() {
        let app = h.state_mut();
        let mut g = app.session.groups[i].clone();
        g.e0 = Some(e0);
        app.apply_group_changes(vec![GroupChange::Replace(i, g)]);
        assert_taken_for(&mut h, name, edge, energy);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The point calibrated on a foil's edge is where it was moved: a second
/// Calibrate of the group still picked moves it no further.
#[test]
fn a_foil_calibrated_is_not_moved_again() {
    use crate::mcp::AlignArgs;
    let dir = folder("recalfoil", &[("s.dat", &foil_scan(0.0, 0.0))]);
    let mut h = harness();
    load(&mut h, &[dir.join("s.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let calibrate = |app: &mut XafsViewApp, from: Option<f64>| {
        let r = app.align.apply_mcp(
            &app.session.groups,
            &fallback,
            &AlignArgs {
                mode: Some("calibrate".into()),
                compare: Some("reference".into()),
                standard: None,
                data: None,
                apply: None,
                emin: None,
                emax: None,
                smooth: None,
                group: from.map(|_| "s".into()),
                from: from.map(Into::into),
                to: Some(8980.0.into()),
            },
        );
        app.apply_group_tool(r).unwrap()
    };
    let app = h.state_mut();
    let msg = calibrate(app, Some(8985.0));
    assert!(msg.contains("8985.00 → 8980 eV, shift -5.000 eV"), "{msg}");
    let shift = app.session.groups[0].energy_shift;
    let msg = calibrate(app, None);
    assert!(msg.contains("8980.00 → 8980 eV"), "{msg}");
    assert!((app.session.groups[0].energy_shift - shift).abs() < 1e-9);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Every window MCP names opens.
#[test]
fn every_window_mcp_names_has_a_window() {
    let mut h = harness();
    for name in crate::mcp::WINDOW_NAMES {
        assert!(h.state_mut().mcp_window_slot(name).is_ok(), "{name}");
    }
}

/// A group picked to calibrate before it has an edge takes `to` from its own
/// edge once it has one, not from the group picked before it.
#[test]
fn calibrate_seeds_a_group_from_the_edge_it_gets() {
    use crate::mcp::AlignArgs;
    let dir = folder("seedlate", &[("cu.dat", CU_XMU), ("short5.dat", SHORT)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("short5.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let calibrate = |app: &mut XafsViewApp, group: Option<&str>, to: Option<f64>| {
        let r = app.align.apply_mcp(
            &app.session.groups,
            &fallback,
            &AlignArgs {
                mode: Some("calibrate".into()),
                compare: None,
                standard: None,
                data: None,
                apply: None,
                emin: None,
                emax: None,
                smooth: None,
                group: group.map(Into::into),
                from: None,
                to: to.map(Into::into),
            },
        );
        app.apply_group_tool(r)
    };
    calibrate(app, Some("cu"), Some(9000.0)).unwrap();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Group")
        .click();
    h.run();
    h.get_all_by_label("short5").last().unwrap().click();
    h.run();
    let app = h.state_mut();
    let mut g = app.session.groups[0].clone();
    g.label = "short5".into();
    app.apply_group_changes(vec![GroupChange::Replace(1, g)]);
    let msg = calibrate(app, None, None).unwrap();
    assert!(msg.contains("→ 8979 eV"), "{msg}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A group named again over MCP is picked again: its absorber, element and
/// edge are guessed from its E0 over the ones set by hand.
#[test]
fn a_group_picked_again_over_mcp_is_seeded_again() {
    use crate::mcp::{MbackArgs, SelfAbsArgs};
    let dir = folder("repick", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let selfabs = |app: &mut XafsViewApp, absorber: Option<&str>| {
        let r = app.selfabs.apply_mcp(
            &app.session.groups,
            &fallback,
            &SelfAbsArgs {
                algorithm: Some("atoms".into()),
                group: Some("cu".into()),
                formula: Some("CuO".into()),
                absorber: absorber.map(Into::into),
                edge: None,
                angle_in: None,
                angle_out: None,
                density: None,
                thickness: None,
                make_group: None,
            },
        );
        app.apply_group_tool(r).unwrap()
    };
    assert!(selfabs(app, Some("O")).starts_with("Atoms on O K of CuO"));
    let msg = selfabs(app, None);
    assert!(msg.starts_with("Atoms on Cu K of CuO"), "{msg}");

    let mback = |app: &mut XafsViewApp, z: Option<u16>| {
        app.mback
            .apply_mcp(
                &app.session.groups,
                &MbackArgs {
                    spectrum: Some("cu".into()),
                    z: z.map(Into::into),
                    edge: None,
                    run: Some(false),
                },
            )
            .unwrap()
    };
    assert!(mback(app, Some(26)).contains("Z 26 (Fe)"));
    let msg = mback(app, None);
    assert!(msg.contains("Z 29 (Cu) K edge"), "{msg}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// An MCP call refused for one of its arguments leaves the window as it was:
/// the next call acts on the picks made before it.
#[test]
fn a_refused_mcp_call_changes_nothing() {
    use crate::mcp::{AlignArgs, DifferenceArgs};
    let dir = folder(
        "refused",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("other.dat", &shifted(1.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &[
            dir.join("cu.dat"),
            dir.join("low.dat"),
            dir.join("other.dat"),
        ],
    );
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let diff = |standard: Option<&str>, form: Option<&str>, make| DifferenceArgs {
        mode: None,
        standard: standard.map(Into::into),
        data: standard.map(|_| "low".into()),
        form: form.map(Into::into),
        multiplier: None,
        invert: None,
        xmin: None,
        xmax: None,
        make_group: Some(make),
        qmin: None,
        qmax: None,
        twopi: None,
    };
    let groups = &app.session.groups;
    app.difference
        .apply_mcp(groups, &fallback, &diff(Some("cu"), Some("norm"), false))
        .unwrap();
    let e = app
        .difference
        .apply_mcp(
            groups,
            &fallback,
            &diff(Some("other"), Some("normalised"), false),
        )
        .unwrap_err();
    assert!(e.starts_with("unknown form"), "{e}");
    let (_, made) = app
        .difference
        .apply_mcp(groups, &fallback, &diff(None, None, true))
        .unwrap();
    let [GroupChange::Add(g)] = &made[..] else {
        panic!("one group made");
    };
    assert_eq!(g.label, "diff low - cu");

    let align = |standard: Option<&str>, data: Option<&str>| AlignArgs {
        mode: None,
        compare: None,
        standard: standard.map(Into::into),
        data: data.map(|d| vec![d.into()]),
        apply: Some(false),
        emin: None,
        emax: None,
        smooth: None,
        group: None,
        from: None,
        to: None,
    };
    app.align
        .apply_mcp(groups, &fallback, &align(Some("cu"), Some("low")))
        .unwrap();
    let e = app
        .align
        .apply_mcp(groups, &fallback, &align(Some("other"), Some("other")))
        .unwrap_err();
    assert_eq!(e, "pick the data to align");
    let (msg, _) = app
        .align
        .apply_mcp(groups, &fallback, &align(None, None))
        .unwrap();
    assert!(msg.starts_with("low: shift"), "{msg}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A call refused for one of its arguments, or for what its action needs,
/// changes nothing: the window stays closed and what the call named is left
/// as it was.
#[test]
fn a_refused_call_leaves_every_window_as_it_was() {
    fn args<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> T {
        serde_json::from_value(v).unwrap()
    }
    let dir = folder(
        "refusedall",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let ctx = h.ctx.clone();
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let groups = app.session.groups.clone();
    let none: &[usize] = &[];

    let r = app.selfabs.apply_mcp(
        &groups,
        &fallback,
        &args(serde_json::json!({"group": "cu", "formula": "Xx"})),
    );
    assert!(r.is_err() && !app.selfabs.open, "selfabs {r:?}");
    let r = app.rebin.apply_mcp(
        &groups,
        &fallback,
        &args(serde_json::json!({"group": "low", "pre": 0.0})),
    );
    assert!(r.is_err() && !app.rebin.open, "rebin {r:?}");
    let r = app
        .lcf
        .apply_mcp(&groups, none, &args(serde_json::json!({"series": true})));
    assert!(r.is_err() && !app.lcf.open, "lcf {r:?}");
    let r = app.lcf.apply_mcp(
        &groups,
        none,
        &args(serde_json::json!({"target": "cu", "standards": ["low", "low"]})),
    );
    assert!(r.is_err() && !app.lcf.open, "lcf {r:?}");
    let r = app.lcf.apply_mcp(
        &groups,
        none,
        &args(serde_json::json!({"target": "cu", "run": false, "save": dir.join("l.txt")})),
    );
    assert!(r.is_err() && !app.lcf.open, "lcf {r:?}");
    let r = app
        .pca
        .apply_mcp(&groups, &args(serde_json::json!({"action": "fit"})));
    assert!(r.is_err() && !app.pca.open, "pca {r:?}");
    let r = app
        .xanes
        .apply_mcp(&groups, &args(serde_json::json!({"cursor": "peak"})));
    assert!(r.is_err() && !app.xanes.open, "xanes {r:?}");
    let r = app.mback.apply_mcp(&groups, &args(serde_json::json!({})));
    assert!(r.is_err() && !app.mback.open, "mback {r:?}");
    let r = app.group_values.apply_mcp(
        &groups,
        none,
        &args(serde_json::json!({"groups": "checked"})),
    );
    assert!(r.is_err() && !app.group_values.open, "group_values {r:?}");
    let r = app.peak_fit.apply_mcp(
        &groups,
        &args(serde_json::json!({"group": "cu", "lineshapes": [{"shape": "bogus"}]})),
    );
    assert!(r.is_err() && !app.peak_fit.open, "peak_fit {r:?}");
    let r = app.peak_fit.apply_mcp(
        &groups,
        &args(serde_json::json!({"group": "cu", "fit": false, "lineshapes": [{"shape": "atan"}], "save": dir.join("p.txt")})),
    );
    assert!(r.is_err() && !app.peak_fit.open, "peak_fit {r:?}");
    let r = app
        .time_resolved
        .apply_mcp(&args(serde_json::json!({"save": dir.join("t.txt")})));
    assert!(r.is_err() && !app.time_resolved.open, "time_resolved {r:?}");
    let r = app.periodic.apply_mcp(Some("Xx"));
    assert!(r.is_err() && !app.periodic.open, "periodic_table {r:?}");
    let r = app
        .powder
        .apply_mcp(&args(serde_json::json!({"formula": "Xx"})));
    assert!(r.is_err() && !app.powder.open, "powder {r:?}");
    let r = app
        .atoms_tab
        .apply_mcp(&args(serde_json::json!({"sites": []})), &mut app.feff_inp);
    assert!(r.is_err(), "build_feff_inp {r:?}");
    let r = app
        .atoms_tab
        .apply_mcp(&args(serde_json::json!({})), &mut app.feff_inp);
    assert!(r.is_ok(), "build_feff_inp {r:?}");
    let r = app.apply_mcp_plot_data(
        &ctx,
        args(serde_json::json!({"kweight": 3, "graph_item": "k.fit", "action": "add_groups"})),
    );
    assert!(r.is_err() && !app.plot_data.open, "plot_data {r:?}");
    let r = app.apply_mcp_plot_data(&ctx, args(serde_json::json!({})));
    assert!(
        r.as_ref().is_ok_and(|t| t.contains("kweight 2")),
        "plot_data {r:?}"
    );

    std::fs::write(dir.join("std.chi"), "0.0 0.0\n1.0 0.1\n2.0 0.2\n3.0 0.1\n").unwrap();
    app.apply_mcp_theory(&args(serde_json::json!({"path": dir.join("std.chi")})))
        .unwrap();
    let r = app.apply_mcp_theory(&args(
        serde_json::json!({"clear": true, "path": dir.join("none.chi")}),
    ));
    assert!(r.is_err() && app.reduction.theory.is_some(), "theory {r:?}");

    let (tx, mut rx) = tokio::sync::oneshot::channel();
    app.handle_mcp_request(
        crate::mcp::McpRequest::Watcher {
            args: Box::new(args(serde_json::json!({"action": "stop"}))),
            reply: tx,
        },
        &ctx,
    );
    assert!(rx.try_recv().unwrap().is_err() && !app.watcher.open);

    app.session.selected.clear();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    app.apply_mcp_feffit_batch(
        args(serde_json::json!({"action": "run_all", "show_all_fits": true})),
        tx,
    );
    assert!(rx.try_recv().unwrap().is_err() && !app.feffit_batch_open);
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    app.apply_mcp_open_data(
        args(serde_json::json!({"stage": [dir.join("cu.dat")], "mode": "xafs"})),
        tx,
    );
    assert!(rx.try_recv().unwrap().is_err());
    assert!(!app.open_data.open && !app.open_data.has_staged());

    app.session.current = Some(1);
    let r = app.apply_mcp_data(&args(
        serde_json::json!({"current": 0, "move_current": "up"}),
    ));
    assert!(r.is_err() && app.session.current == Some(1), "data {r:?}");

    // A map shown keeps its reference when a new one is refused.
    app.insitu
        .apply_mcp(&groups, &args(serde_json::json!({"reference": 1})))
        .unwrap();
    let report = app.insitu.apply_mcp(&groups, &args(serde_json::json!({})));
    let r = app.insitu.apply_mcp(
        &groups,
        &args(serde_json::json!({"channel": "rdf", "reference": 50})),
    );
    assert!(r.is_err(), "insitu {r:?}");
    assert_eq!(
        app.insitu.apply_mcp(&groups, &args(serde_json::json!({}))),
        report
    );

    app.session.selected.clear();
    app.session.current = None;
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    app.handle_mcp_request(
        crate::mcp::McpRequest::RunFit {
            mode: Some("fit".into()),
            reply: tx,
        },
        &ctx,
    );
    assert!(rx.try_recv().unwrap().is_err());
    app.tab = Tab::Feffit;
    h.run();
    assert_eq!(
        h.get_by_label("Fit").accesskit_node().value().as_deref(),
        Some("Only FT")
    );

    // A group picked before lacks what another mode, algorithm or comparison
    // reads.
    let app = h.state_mut();
    app.session.change(1, |g| {
        (g.k, g.chi) = (None, None);
        g.reference = Some(feffit::xasdata::Reference {
            mu: g.mu.clone(),
            e0: None,
            athena: None,
        });
    });
    macro_rules! refused {
        ($tool:ident, $first:tt, $then:tt) => {
            let groups = app.session.groups.clone();
            let first = args(serde_json::json!($first));
            let r = app.$tool.apply_mcp(&groups, &fallback, &first);
            assert!(r.is_ok(), "{} {r:?}", stringify!($tool));
            app.$tool.open = false;
            refused!($tool, $then);
        };
        ($tool:ident, $then:tt) => {
            let groups = app.session.groups.clone();
            let then = args(serde_json::json!($then));
            let r = app.$tool.apply_mcp(&groups, &fallback, &then);
            let left = r.is_err() && !app.$tool.open;
            assert!(left, "{} {r:?}", stringify!($tool));
        };
    }
    refused!(merge, {"groups": ["cu"]});
    refused!(merge, {"groups": ["cu", "low"]}, {"space": "chi"});
    refused!(
        difference,
        {"standard": "cu", "data": "low"},
        {"mode": "log_ratio"}
    );
    refused!(
        difference,
        {"mode": "log_ratio", "standard": "cu", "data": "cu", "qmin": 9.0, "qmax": 4.0}
    );
    refused!(
        selfabs,
        {"group": "low", "formula": "CuO"},
        {"algorithm": "troger"}
    );
    refused!(selfabs, {"group": "cu", "formula": "ZnO"});
    refused!(selfabs, {"group": "cu", "absorber": "O", "formula": "CuO", "edge": "M5"});
    refused!(
        align,
        {"standard": "cu", "data": ["low"], "apply": false},
        {"compare": "reference"}
    );
    refused!(align, {"compare": "mu", "emin": 50.0, "emax": -50.0});
    app.session.change(1, |g| {
        (g.e0, g.norm, g.pre_edge) = (None, None, None);
        g.energy.truncate(5);
        g.mu.truncate(5);
        g.reference = None;
    });
    refused!(align, {"mode": "calibrate", "compare": "mu", "group": "low"});
    refused!(align, {"mode": "calibrate", "compare": "mu", "group": "low", "from": 8979.0});
    std::fs::remove_dir_all(dir).unwrap();
}

/// load_data skips a file loaded, and takes a file named twice once.
#[test]
fn load_data_loads_a_file_once() {
    let dir = folder(
        "loadonce",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let mut call = |paths: Vec<std::path::PathBuf>| {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        app.handle_mcp_request(crate::mcp::McpRequest::LoadData { paths, reply: tx }, &ctx);
        rx.try_recv().unwrap()
    };
    let r = call(vec![dir.join("cu.dat")]).unwrap();
    assert_eq!(r, "all 1 file(s) already loaded");
    call(vec![dir.join("low.dat"), dir.join("low.dat")]).unwrap();
    assert_eq!(labels(&h), ["cu", "low"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The energies of the Edit μ(E) window are those of the group on screen, also
/// after one of the same label.
#[test]
fn the_edit_window_takes_the_energies_of_the_group_on_screen() {
    let dir = folder("editspan", &[]);
    let files = [("a", 0.0), ("b", 500.0)].map(|(sub, de)| {
        std::fs::create_dir(dir.join(sub)).unwrap();
        let path = dir.join(sub).join("cu.dat");
        std::fs::write(&path, shifted(de)).unwrap();
        path
    });
    let mut h = harness();
    load(&mut h, &files);
    assert_eq!(labels(&h), ["cu", "cu"]);
    let points = h.state().session.groups[1].len();
    h.state_mut().session.current = Some(0);
    h.state_mut().open_edit_xmu();
    h.run();
    h.state_mut().session.current = Some(1);
    h.run();
    click(&mut h, "Trim to window");
    assert_eq!(h.state().session.groups[1].len(), points);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A setting a call leaves out is the window's.
#[test]
fn a_setting_left_out_of_a_call_is_the_windows() {
    let dir = folder("leftout", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.edit_xmu.auto_nsig = 1.0e6;
    let edit = |action: &str| -> crate::mcp::EditMuArgs {
        serde_json::from_value(serde_json::json!({ "action": action })).unwrap()
    };
    let r = app.apply_mcp_edit_mu(&edit("find")).unwrap();
    assert!(r.contains("1000000σ"), "{r}");
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    app.handle_mcp_request(
        crate::mcp::McpRequest::Deglitch {
            nsig: None,
            apply: false,
            reply: tx,
        },
        &ctx,
    );
    let r = rx.try_recv().unwrap().unwrap();
    assert!(r.contains("1000000σ"), "{r}");

    assert!(app.run_multi_autobk());
    settle(&mut h);
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    h.state_mut().handle_mcp_request(
        crate::mcp::McpRequest::RunFit {
            mode: None,
            reply: tx,
        },
        &ctx,
    );
    settle(&mut h);
    h.run();
    assert!(
        rx.try_recv().unwrap().is_ok(),
        "the tab's Only FT runs with no path"
    );
    h.state_mut().tab = Tab::Feffit;
    h.run();
    assert_eq!(
        h.get_by_label("Fit").accesskit_node().value().as_deref(),
        Some("Only FT")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A spectrum's cursors go with it; Clear cursors needs no spectrum.
#[test]
fn the_xanes_cursors_go_with_their_spectrum() {
    let dir = folder("xanesgone", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let app = h.state_mut();
    let args =
        |v: serde_json::Value| -> crate::mcp::XanesArgs { serde_json::from_value(v).unwrap() };
    let groups = app.session.groups.clone();
    let r = app
        .xanes
        .apply_mcp(
            &groups,
            &args(serde_json::json!({"spectrum": "cu", "cursor": "peak"})),
        )
        .unwrap();
    assert!(r.contains("cursors: 1"), "{r}");
    app.remove_group(0);
    let r = app
        .xanes
        .apply_mcp(&app.session.groups, &args(serde_json::json!({})))
        .unwrap();
    assert!(r.contains("cursors: 0"), "{r}");
    app.xanes
        .apply_mcp(
            &app.session.groups,
            &args(serde_json::json!({"cursor": "clear"})),
        )
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// A difference's area is measured about the data's E0 found on its μ(E)
/// when the group holds none, not about its first point.
#[test]
fn a_difference_area_is_about_the_e0_found() {
    let dir = folder("diffe0", &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let args: crate::mcp::DifferenceArgs =
        serde_json::from_value(serde_json::json!({"standard": "cu", "data": "low", "form": "mu"}))
            .unwrap();
    app.session.change(1, |low| {
        low.reduced_with = None;
        low.e0 = Some(feffit::xasproc::find_e0(&low.energy, &low.mu).unwrap());
    });
    let groups = &app.session.groups;
    let (with, _) = app.difference.apply_mcp(groups, &fallback, &args).unwrap();
    app.session.change(1, |low| low.e0 = None);
    let groups = &app.session.groups;
    let (without, _) = app.difference.apply_mcp(groups, &fallback, &args).unwrap();
    assert!(with.contains("area"), "{with}");
    assert_eq!(with, without);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A μ(E) file is plotted with the points the group read from it has, and says
/// which it leaves out; a raw channel is plotted as it was recorded.
#[test]
fn a_plotted_scan_has_the_points_of_its_group() {
    use crate::plot_files::{GraphItem, Monitor, RawChannel, load_trace};
    let policy = feffit::xasdata::MonitorPolicy::AsRecorded;
    let first = CU_XMU.lines().position(|l| !l.starts_with('#')).unwrap();
    let thrice = |text: &str, line: usize| {
        let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
        let mut columns = lines[line].split_whitespace();
        let energy = columns.next().unwrap().to_owned();
        let again = columns.map(|c| format!(" {}", 1.01 * c.parse::<f64>().unwrap()));
        let again = format!("{energy}{}", again.collect::<String>());
        lines.splice(line + 1..line + 1, [again.clone(), again]);
        (lines.join("\n"), energy.parse::<f64>().unwrap())
    };
    let (dwelt, energy) = thrice(CU_XMU, first + 110);
    let raw = foil_scan(0.0, 0.0);
    let (raw_dwelt, _) = thrice(&raw, 150);
    let dir = folder(
        "plotdwelt",
        &[
            ("once.dat", CU_XMU),
            ("dwelt.dat", &dwelt),
            ("raw.dat", &raw),
            ("raw_dwelt.dat", &raw_dwelt),
        ],
    );
    let plotted = |name: &str, item| load_trace(&dir.join(name), item, 0, policy).unwrap();

    let mut h = harness();
    load(&mut h, &[dir.join("dwelt.dat")]);
    let group = &h.state().session.groups[0];
    for item in [
        GraphItem::XmuF,
        GraphItem::XmuNorm,
        GraphItem::XmuD1,
        GraphItem::XmuD2,
    ] {
        let (once, dwelt) = (plotted("once.dat", item), plotted("dwelt.dat", item));
        assert_eq!(dwelt.x.len(), group.energy.len(), "{}", item.y_label());
        assert_eq!((&dwelt.x, &dwelt.y), (&once.x, &once.y));
        assert_eq!(once.left_out, None);
        let told = format!("left out 2 points measured again at the same energy: {energy} eV");
        assert_eq!(dwelt.left_out, Some(told));
    }
    let i0 = GraphItem::Raw(RawChannel::Monitor(Monitor::I0));
    let (once, dwelt) = (plotted("raw.dat", i0), plotted("raw_dwelt.dat", i0));
    assert_eq!(dwelt.x.len(), once.x.len() + 2);
    assert_eq!(dwelt.left_out, None);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A derivative has no value at an energy measured three times: a difference of
/// two says where the curves drawn with it break, once, in the window and to
/// the client, whether or not the difference itself has a value there.
#[test]
fn a_difference_of_derivatives_names_the_repeated_energies_of_its_curves() {
    use crate::mcp::McpRequest as Ask;
    use output_files::ask;
    let dir = folder("diffgaps", &[("cu.dat", CU_XMU), ("over.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("over.dat")]);
    let measure = |h: &mut Harness<'static, XafsViewApp>, i: usize, row: usize, times: usize| {
        h.state_mut().session.change(i, |g| {
            let (e, mu) = (g.energy[row], g.mu[row]);
            for n in 1..times {
                g.energy.insert(row, e);
                g.mu.insert(row, mu + 1e-3 * n as f64);
            }
        });
    };
    let shown =
        |h: &Harness<'static, XafsViewApp>, said: &str| h.query_all_by_label_contains(said).count();
    let differ = |h: &mut Harness<'static, XafsViewApp>, standard: &str, data: &str, form: &str| {
        let args = serde_json::json!({"standard": standard, "data": data, "form": form});
        let args = serde_json::from_value(args).unwrap();
        let told = ask(h, |reply| Ask::Difference { args, reply });
        h.run();
        let text = told.as_ref().unwrap_or_else(|failed| failed);
        let times = text.matches("no derivative at").count();
        assert!(times < 2, "{text}");
        assert_eq!(shown(h, "no derivative at"), times, "{text}");
        told
    };
    let row = 110;
    let at = h.state().session.groups[1].energy[row];

    measure(&mut h, 1, row, 2);
    for form in ["deriv", "second_deriv"] {
        let told = differ(&mut h, "cu", "over", form).unwrap();
        assert!(!told.contains("no derivative"), "{told}");
    }
    let said = format!("'over' has no derivative at {at} eV, measured 3 times");
    measure(&mut h, 1, row, 2);
    h.run();
    assert_eq!(shown(&h, &said), 1, "drawn again for the changed group");
    let last = format!("; {said}");
    for (standard, data) in [("over", "cu"), ("cu", "over"), ("over", "over")] {
        for form in ["deriv", "second_deriv"] {
            let told = differ(&mut h, standard, data, form).unwrap();
            assert!(told.ends_with(&last), "{standard}, {data}, {form}: {told}");
        }
    }
    let told = differ(&mut h, "cu", "over", "mu").unwrap();
    assert!(!told.contains("no derivative"), "{told}");

    // Between two energies of the standard, then beyond its last.
    for from in [row..row + 1, row..usize::MAX] {
        h.state_mut().session.change(0, |g| {
            let rows = from.start..from.end.min(g.energy.len());
            g.energy.drain(rows.clone());
            g.mu.drain(rows);
        });
        let told = differ(&mut h, "cu", "over", "deriv").unwrap();
        assert!(told.ends_with(&last), "{told}");
    }

    measure(&mut h, 1, row + 20, 4);
    let told = differ(&mut h, "over", "cu", "deriv").unwrap();
    let more = format!("{last}, nor at 1 more measured so often");
    assert!(told.ends_with(&more), "{told}");
    measure(&mut h, 0, row - 20, 3);
    let told = differ(&mut h, "over", "cu", "deriv").unwrap();
    let both = format!("{more}; 1 more group drawn has such gaps");
    assert!(told.ends_with(&both), "{told}");

    // No energy measured in both: the two are drawn still.
    h.state_mut().session.change(0, |g| {
        g.energy.iter_mut().for_each(|e| *e -= 1e4);
    });
    let failed = differ(&mut h, "over", "cu", "deriv").unwrap_err();
    assert!(failed.starts_with("no energy of 'over'"), "{failed}");
    assert!(failed.ends_with(&both), "{failed}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Group `i` measured `times` times at `row`.
fn measure_again(h: &mut Harness<'static, XafsViewApp>, i: usize, row: usize, times: usize) {
    h.state_mut().session.change(i, |g| {
        for n in 1..times {
            for y in [Some(&mut g.energy), Some(&mut g.mu), g.bkg.as_mut()] {
                y.into_iter().for_each(|y| y.insert(row, y[row]));
            }
            g.mu[row] += 1e-3 * n as f64;
        }
    });
    h.run();
}

/// A graph of a derivative names the energies it has gaps at, of each group it
/// draws, on the tab and to the client.
#[test]
fn a_derivative_graph_names_the_repeated_energies_it_has_gaps_at() {
    let names = ["cu.dat", "over.dat", "third.dat"];
    let dir = folder("graphgaps", &names.map(|name| (name, CU_XMU)));
    let mut h = harness();
    load(&mut h, &names.map(|name| dir.join(name)));
    h.state_mut().session.current = Some(1);
    assert!(h.state_mut().run_reduction());
    settle(&mut h);
    show_tab(&mut h, Tab::Autobk);
    let draw = |h: &mut Harness<'static, XafsViewApp>, graph: &str, all: bool| {
        let args = serde_json::json!({"graph": graph, "show_all_groups": all});
        let args = serde_json::from_value(args).unwrap();
        let told = output_files::ask(h, |reply| crate::mcp::McpRequest::SetGraph { args, reply });
        h.run();
        let told = told.unwrap();
        let note = told.split_once("range = false").unwrap().1.to_owned();
        let shown = h.query_all_by_label_contains("no derivative at").count();
        assert_eq!(shown, usize::from(!note.is_empty()), "{told}");
        note.strip_prefix("\nin the Autobk graph: ").map(|note| {
            h.get_by_label(note);
            note.to_owned()
        })
    };
    let derivatives = ["XMU' + XMU''", "XMU' + BKG(E)'", "BKG(E)'", "BKG(E)''"];
    let row = 110;
    let at = h.state().session.groups[1].energy[row];

    measure_again(&mut h, 1, row, 2);
    for graph in derivatives {
        assert_eq!(draw(&mut h, graph, false), None, "{graph}");
    }
    measure_again(&mut h, 1, row, 2);
    let said = format!("'over' has no derivative at {at} eV, measured 3 times");
    for graph in derivatives {
        assert_eq!(draw(&mut h, graph, false).as_ref(), Some(&said), "{graph}");
    }
    for graph in ["XMU + BKG", "*K.CHI", "BKG(k)'"] {
        assert_eq!(draw(&mut h, graph, false), None, "{graph}");
    }

    let last = h.state().session.groups[2].energy.len() - 1;
    let end = h.state().session.groups[2].energy[last];
    measure_again(&mut h, 2, last, 2);
    let graph = derivatives[0];
    assert_eq!(draw(&mut h, graph, false).as_ref(), Some(&said));
    let both = format!("{said}; 1 more group drawn has such gaps");
    assert_eq!(draw(&mut h, graph, true), Some(both));
    h.state_mut().session.current = Some(0);
    let first = draw(&mut h, graph, true).unwrap();
    assert!(first.starts_with(&said), "{first}");
    h.state_mut().session.current = Some(2);
    let third =
        format!("'third' has no derivative at {end} eV, the last energy used, measured twice");
    assert_eq!(draw(&mut h, graph, false).as_ref(), Some(&third));

    let turn = |h: &mut Harness<'static, XafsViewApp>, tab: &str| {
        let tab = tab.to_owned();
        output_files::ask(h, |reply| crate::mcp::McpRequest::SetTab { tab, reply }).unwrap()
    };
    assert_eq!(turn(&mut h, "Feffit"), "tab = \"Feffit\"");
    let args = serde_json::from_value(json!({"graph": graph})).unwrap();
    let behind = output_files::ask(&mut h, |reply| crate::mcp::McpRequest::SetGraph {
        args,
        reply,
    });
    let behind = behind.unwrap();
    assert!(behind.contains("; not on screen: "), "{behind}");
    assert!(!behind.contains("no derivative"), "{behind}");
    let front = turn(&mut h, "Autobk");
    assert_eq!(
        front,
        format!("tab = \"Autobk\"\nin the Autobk graph: {third}")
    );
    h.run();
    h.get_by_label(&third);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Plot Data draws the derivative of a loaded group with the same gaps, says
/// so at the group and to the client, and saves no value there; elsewhere its
/// derivatives are the central differences to the bit.
#[test]
fn a_loaded_groups_derivative_has_gaps_in_plot_data_and_names_them() {
    use crate::plot_files::{GraphItem, load_trace};
    let dir = folder("plotgaps", &[("cu.dat", CU_XMU), ("over.dat", CU_XMU)]);
    let slopes = |x: &[f64], y: &[f64]| -> Vec<f64> {
        let end = x.len() - 1;
        let about = (0..=end).map(|i| (i.saturating_sub(1), (i + 1).min(end)));
        about.map(|(a, b)| (y[b] - y[a]) / (x[b] - x[a])).collect()
    };
    let policy = feffit::xasdata::MonitorPolicy::AsRecorded;
    let read = |item| load_trace(&dir.join("cu.dat"), item, 0, policy).unwrap();
    let mu = read(GraphItem::XmuF);
    let d1 = slopes(&mu.x, &mu.y);
    let d2 = slopes(&mu.x, &d1);
    for (item, want) in [(GraphItem::XmuD1, &d1), (GraphItem::XmuD2, &d2)] {
        let got = read(item).y;
        let same = got
            .iter()
            .zip(want)
            .all(|(g, w)| g.to_bits() == w.to_bits());
        assert!(same && got.len() == want.len(), "{item:?}");
    }

    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("over.dat")]);
    let draw = |h: &mut Harness<'static, XafsViewApp>, item: &str| {
        let args = json!({"graph_item": item, "action": "add_groups", "same_height": true});
        let told = plot_data(h, args);
        assert!(!told.contains("Left unscaled"), "{told}");
        let shown = h.query_all_by_label_contains("no derivative at").count();
        assert_eq!(shown, told.matches("no derivative at").count(), "{told}");
        let [table, blocks] = ["all.dat", "all.result"].map(|name| {
            crate::desktop::SAVE_TO.set(Some(dir.join(name)));
            h.get_by_label("Save in single file…").click_accesskit();
            h.run();
            std::fs::read_to_string(dir.join(name)).unwrap()
        });
        let missing: Vec<usize> = blocks
            .split("# curve ")
            .skip(1)
            .map(|block| {
                let y = block
                    .lines()
                    .skip(1)
                    .filter_map(|l| l.split_whitespace().nth(1));
                y.filter(|y| !y.parse::<f64>().unwrap().is_finite()).count()
            })
            .collect();
        for text in [&table, &blocks] {
            assert!(!text.contains("inf"), "{item}");
            let says = text.contains("NaN = no value");
            assert_eq!(says, missing.iter().sum::<usize>() > 0, "{item}");
        }
        (told, missing)
    };
    let row = 110;
    let at = h.state().session.groups[1].energy[row];

    measure_again(&mut h, 1, row, 2);
    for item in ["f", "f'", "f''"] {
        let (told, missing) = draw(&mut h, item);
        assert!(!told.contains("no derivative"), "{told}");
        assert_eq!(missing, [0, 0], "{item}");
    }
    measure_again(&mut h, 1, row, 2);
    let said = format!("'over' has no derivative at {at} eV, measured 3 times");
    for (item, gap) in [("f'", 1), ("f''", 3)] {
        let (told, missing) = draw(&mut h, item);
        assert!(told.contains(&said), "{told}");
        h.get_by_label(&said);
        assert_eq!(missing, [0, gap], "{item}");
    }
    assert_eq!(draw(&mut h, "f").1, [0, 0]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The derivatives the Align window draws have the same gaps. It says so while
/// it draws them and to the client, by the energies the groups have once they
/// are shifted, and to the client as of the graph: the shift is found all the
/// same.
#[test]
fn an_alignment_names_the_repeated_energies_its_curves_have_gaps_at() {
    use crate::mcp::McpRequest as Ask;
    let files = [("cu.dat", CU_XMU), ("over.dat", &*shifted(-2.0))];
    let dir = folder("aligngaps", &files);
    let mut h = harness();
    load(&mut h, &files.map(|(name, _)| dir.join(name)));
    let energy = |h: &Harness<'static, XafsViewApp>, i: usize, row: usize| {
        h.state().session.groups[i].energy[row]
    };
    let align = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let args = serde_json::from_value(args).unwrap();
        let told = output_files::ask(h, |reply| Ask::Align { args, reply });
        h.run();
        let shown = h.query_all_by_label_contains("' has no derivative at ");
        let text = told.as_ref().unwrap_or_else(|failed| failed);
        let named = text.matches("; in the graph '").count();
        assert_eq!(shown.count(), named, "{text}");
        assert!(named < 2, "{text}");
        told
    };
    let says = |h: &Harness<'static, XafsViewApp>, text: &str, gaps: &str| {
        h.get_by_label(gaps);
        assert!(text.contains(&format!("; in the graph {gaps}")), "{text}");
    };
    let fit = json!({"standard": "cu", "data": ["over"], "apply": false});
    let shift = json!({"standard": "cu", "data": ["over"]});
    let over = json!({"mode": "calibrate", "group": "over", "to": 8979});
    let cu = json!({"mode": "calibrate", "group": "cu"});
    let beyond = json!({"mode": "calibrate", "group": "over", "from": 1, "to": 8979});
    let gap =
        |label: &str, at: f64| format!("'{label}' has no derivative at {at} eV, measured 3 times");

    let row = 110;
    measure_again(&mut h, 1, row, 2);
    let told = align(&mut h, fit.clone()).unwrap();
    assert!(!told.contains("no derivative"), "{told}");
    measure_again(&mut h, 1, row, 2);
    let at = energy(&h, 1, row);
    let told = align(&mut h, fit.clone()).unwrap();
    assert!(told.starts_with("over: shift "), "{told}");
    says(&h, &told, &gap("over", at));
    let failed = align(&mut h, beyond).unwrap_err();
    says(&h, &failed, &gap("over", at));
    let mut before = at;
    for args in [&shift, &over] {
        let told = align(&mut h, args.clone()).unwrap();
        let now = energy(&h, 1, row);
        assert!((now - before).abs() > 0.1, "{before} {now}");
        says(&h, &told, &gap("over", now));
        before = now;
    }
    let told = align(&mut h, cu).unwrap();
    assert!(!told.contains("no derivative"), "{told}");

    // Beyond the range fitted, then in it, where the standard gives no shift.
    let end = h.state().session.groups[0].energy.len() - 5;
    measure_again(&mut h, 0, end, 3);
    let also = "; 1 more group drawn has such gaps";
    let told = align(&mut h, fit.clone()).unwrap();
    assert!(told.starts_with("over: shift "), "{told}");
    says(&h, &told, &(gap("cu", energy(&h, 0, end)) + also));
    h.state_mut().session.change(0, |g| {
        g.energy.drain(end..end + 2);
        g.mu.drain(end..end + 2);
    });
    measure_again(&mut h, 0, row, 3);
    let failed = align(&mut h, fit).unwrap_err();
    assert!(
        failed.contains("the standard has no derivative"),
        "{failed}"
    );
    says(&h, &failed, &(gap("cu", energy(&h, 0, row)) + also));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A difference is made of the energies both groups were measured at, and has
/// no area beyond them.
#[test]
fn a_difference_ends_where_its_data_ends() {
    let row = |line: &str| line.split_whitespace().next()?.parse().ok();
    let short: String = CU_XMU
        .lines()
        .filter(|line| row(line).is_none_or(|e: f64| e <= 9000.0))
        .map(|line| format!("{line}\n"))
        .collect();
    let dir = folder("diffshort", &[("cu.dat", CU_XMU), ("short.dat", &short)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("short.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let args: crate::mcp::DifferenceArgs = serde_json::from_value(serde_json::json!({
        "standard": "cu", "data": "short", "form": "mu", "multiplier": 0.5, "make_group": true
    }))
    .unwrap();
    let groups = &app.session.groups;
    let (told, made) = app.difference.apply_mcp(groups, &fallback, &args).unwrap();
    let [crate::group_tools::GroupChange::Add(made)] = &made[..] else {
        panic!("one group");
    };
    let last = groups[1].energy.last();
    assert_eq!(made.energy.last(), last, "{told}");
    assert!(told.contains("no area: the area's hi"), "{told}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A difference or a shift from less than the range asked for is told with
/// the range used, in the window and to the client; one over the whole range,
/// or a shift typed over the one found, is not.
#[test]
fn a_difference_or_a_shift_from_a_shorter_range_is_told_with_it() {
    use crate::mcp::McpRequest as Ask;
    use output_files::ask;
    const USED: &str = "E range used [";
    let files = [
        ("cu.dat", CU_XMU),
        ("short.dat", &*up_to(CU_XMU, 9000.0)),
        ("low.dat", &*shifted(-2.0)),
    ];
    let dir = folder("cuttold", &files);
    let mut h = harness();
    load(&mut h, &files.map(|(name, _)| dir.join(name)));
    let shown = |h: &Harness<'static, XafsViewApp>| h.query_all_by_label_contains(USED).count();

    let differ = |h: &mut Harness<'static, XafsViewApp>, data: &str| {
        let args = json!({"standard": "cu", "data": data, "form": "mu", "xmin": -10, "xmax": 10});
        let args = serde_json::from_value(args).unwrap();
        let told = ask(h, |reply| Ask::Difference { args, reply }).unwrap();
        h.run();
        told
    };
    let told = differ(&mut h, "short");
    let e = &h.state().session.groups[1].energy;
    let (first, last) = (e[0], e[e.len() - 1]);
    let cut = format!(
        "{USED}{first:?}, {last:?}] eV: 'short' was measured from {first:?} to {last:?} eV"
    );
    assert!(
        told.contains("difference: area ") && told.ends_with(&format!("; {cut}")),
        "{told}"
    );
    h.get_by_label(&cut);
    let told = differ(&mut h, "cu");
    assert!(!told.contains(USED) && shown(&h) == 0, "{told}");
    h.state_mut().difference.open = false;

    let args = json!({"standard": "cu", "data": ["short", "low"], "emax": 60, "apply": false});
    let args = serde_json::from_value(args).unwrap();
    let told = ask(&mut h, |reply| Ask::Align { args, reply }).unwrap();
    h.run();
    let (short, low) = told.split_once("; low: shift ").unwrap();
    let (shift, cut) = short.split_once("; ").unwrap();
    assert!(shift.starts_with("short: shift "), "{told}");
    assert!(cut.starts_with(USED), "{told}");
    assert!(
        cut.ends_with(" eV about the standard's E0: the data end there"),
        "{told}"
    );
    assert!(!low.contains(USED), "{told}");
    assert_eq!(shown(&h), 1, "{told}");
    h.get_by_label(&format!("short: {cut}"));
    let role = egui::accesskit::Role::SpinButton;
    h.get_by_role_and_label(role, "short").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get_by_role_and_label(role, "short").type_text("1.5");
    h.key_press(egui::Key::Enter);
    h.run();
    assert_eq!(shown(&h), 0, "the shift is now the user's");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The arctangent centroid of a region outside the spectrum is none, not
/// the whole spectrum's.
#[test]
fn a_region_off_the_spectrum_has_no_centroid() {
    let dir = folder("xanesregion", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let app = h.state_mut();
    let groups = app.session.groups.clone();
    let args =
        |v: serde_json::Value| -> crate::mcp::XanesArgs { serde_json::from_value(v).unwrap() };
    for (lo, hi) in [(20000.0, 20100.0), (100.0, 200.0)] {
        let r = app
            .xanes
            .apply_mcp(
                &groups,
                &args(serde_json::json!({"spectrum": "cu", "arctan": true, "rlo": lo, "rhi": hi})),
            )
            .unwrap();
        assert!(r.contains("arctangent on, no centroid"), "{r}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The peak centroid shown is of the region set, given over MCP or typed.
#[test]
fn the_peak_centroid_shown_follows_the_region() {
    let dir = folder("xanescentroid", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let set = |h: &mut Harness<'static, XafsViewApp>, v: serde_json::Value| -> String {
        let app = h.state_mut();
        let groups = app.session.groups.clone();
        let args = serde_json::from_value(v).unwrap();
        let text = app.xanes.apply_mcp(&groups, &args).unwrap();
        h.run();
        let (_, c) = text.split_once("peak centroid ").unwrap();
        format!("peak centroid: {}", c.lines().next().unwrap())
    };
    let near = serde_json::json!({"spectrum": "cu", "arctan": true, "rlo": 8970.0, "rhi": 9000.0});
    let near = set(&mut h, near);
    h.get_by_label(&near);
    let wide = set(&mut h, serde_json::json!({"spectrum": "cu", "rhi": 9040.0}));
    assert_ne!(near, wide);
    h.get_by_label(&wide);
    h.get_by(|n| n.numeric_value() == Some(9040.0)).click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.event(egui::Event::Text("9000".into()));
    h.key_press(egui::Key::Enter);
    h.run();
    h.get_by_label(&near);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The region and the arctangent's centre are those of the spectrum as it is,
/// but for what was set by hand, which moves only with the energies.
#[test]
fn the_xanes_region_and_centre_follow_their_spectrum() {
    use serde_json::json;
    let dir = folder(
        "xanesplaces",
        &[("cu.dat", CU_XMU), ("ni.dat", &shifted(-646.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("ni.dat")]);
    let xanes = |h: &mut Harness<'static, XafsViewApp>, v: serde_json::Value| -> String {
        let app = h.state_mut();
        let args = serde_json::from_value(v).unwrap();
        let said = app.xanes.apply_mcp(&app.session.groups, &args).unwrap();
        h.run();
        said
    };
    let set_e0 = |h: &mut Harness<'static, XafsViewApp>, e0: f64| {
        h.state_mut().session.change(0, |g| g.e0 = Some(e0));
        h.run();
    };
    let calibrate = |h: &mut Harness<'static, XafsViewApp>, group: &str, from: f64, to: f64| {
        let app = h.state_mut();
        let fallback = app.reduction.reduce_params();
        let args = json!({"mode": "calibrate", "group": group, "from": from, "to": to});
        let args = serde_json::from_value(args).unwrap();
        let r = app.align.apply_mcp(&app.session.groups, &fallback, &args);
        app.apply_group_tool(r).unwrap();
        h.run();
    };
    let span = |h: &Harness<'static, XafsViewApp>, i: usize| {
        let e = &h.state().session.groups[i].energy;
        format!("region [{}, {}] eV", e[0], e[e.len() - 1])
    };
    let centre = |h: &Harness<'static, XafsViewApp>| {
        let field = h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "center (eV)");
        field.accesskit_node().value().unwrap()
    };

    xanes(&mut h, json!({"spectrum": "cu", "arctan": true}));
    set_e0(&mut h, 8990.0);
    assert_eq!(centre(&h), "8990.0");
    let followed = xanes(&mut h, json!({}));
    assert_eq!(followed, xanes(&mut h, json!({"center": 8990})));

    let by_hand = json!({"rlo": 8970, "rhi": 9000, "center": 8985});
    xanes(&mut h, by_hand);
    set_e0(&mut h, 8981.0);
    assert_eq!(centre(&h), "8985.0");
    calibrate(&mut h, "cu", 8981.0, 8986.0);
    assert_eq!(centre(&h), "8990.0");
    let said = xanes(&mut h, json!({}));
    assert!(said.contains("region [8975, 9005] eV"), "{said}");

    let said = xanes(&mut h, json!({"spectrum": "ni"}));
    assert!(said.contains(&span(&h, 1)), "{said}");
    calibrate(&mut h, "ni", 8333.0, 8343.0);
    let said = xanes(&mut h, json!({}));
    assert!(said.contains(&span(&h, 1)), "{said}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// What says a setting back says it as it was given.
#[test]
fn a_setting_is_said_as_it_was_given() {
    type Said = Result<String, String>;
    fn args<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> T {
        serde_json::from_value(v).unwrap()
    }
    fn edit(app: &mut XafsViewApp, v: serde_json::Value) -> Said {
        app.apply_mcp_edit_mu(&args(v))
    }
    fn xanes(app: &mut XafsViewApp, v: serde_json::Value) -> Said {
        let groups = app.session.groups.clone();
        app.xanes.apply_mcp(&groups, &args(v))
    }
    use serde_json::json;
    type Ask = fn(&mut XafsViewApp) -> Said;
    let cases: [(&str, Ask, &[&str]); 9] = [
        (
            "find",
            |app| edit(app, json!({"action": "find", "nsig": 50.5})),
            &["no candidates at 50.5σ"],
        ),
        (
            "remove_auto",
            |app| edit(app, json!({"action": "remove_auto", "nsig": 50.5})),
            &["no candidates at 50.5σ"],
        ),
        (
            "all checked",
            |app| {
                app.dispatch_clean_action(CleanAction::AutoDeglitchChecked(50.5))
                    .0
            },
            &["no candidates at 50.5σ"],
        ),
        (
            "smooth",
            |app| edit(app, json!({"action": "smooth", "sigma": 0.125})),
            &["σ = 0.125 eV"],
        ),
        (
            "xanes cursor",
            |app| {
                let region = json!({"spectrum": "cu", "cursor": "x_at_y", "y": 0.1234,
                    "rlo": 8977.25, "rhi": 8990.35});
                xanes(app, region)
            },
            &["region [8977.25, 8990.35] eV", "x@0.1234 "],
        ),
        (
            "xanes nothing found",
            |app| {
                let none = json!({"cursor": "half_max", "rlo": 9000.25, "rhi": 9000.25});
                xanes(app, none)
            },
            &["nothing found in [9000.25, 9000.25] eV"],
        ),
        (
            "ion chamber",
            |app| {
                let gases = json!([{"name": "argon", "frac": 0.0625}]);
                let a = json!({"gases": gases, "sensitivity": 1.234e-9});
                app.ion_chamber.apply_mcp(&args(a))
            },
            &["argon 0.0625;", "sensitivity 1.234e-9 A/V"],
        ),
        (
            "ke_convert",
            |app| {
                let a = json!({"e0": 8979.0625, "energy": 9000.0625, "k": 2.03125});
                let (reply, mut rx) = tokio::sync::oneshot::channel();
                let ask = crate::mcp::McpRequest::KeConvert {
                    args: args(a),
                    reply,
                };
                app.handle_mcp_request(ask, &egui::Context::default());
                rx.try_recv().unwrap()
            },
            &[
                "E₀ = 8979.0625 eV",
                "E = 9000.0625 eV ⇒",
                "k = 2.03125 Å⁻¹ ⇒",
            ],
        ),
        (
            "calibrate",
            |app| {
                let a = json!({"mode": "calibrate", "group": "cu", "to": 8979.125});
                let with = app.reduction.reduce_params();
                let groups = &app.session.groups;
                app.align
                    .apply_mcp(groups, &with, &args(a))
                    .map(|(said, _)| said)
            },
            &["→ 8979.125 eV"],
        ),
    ];
    let dir = folder("asgiven", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let app = h.state_mut();
    let mut rounded = Vec::new();
    for (what, ask, given) in cases {
        let (Ok(said) | Err(said)) = ask(app);
        for given in given {
            if !said.contains(given) {
                rounded.push(format!("{what}, {given:?}: {said}"));
            }
        }
    }
    assert!(rounded.is_empty(), "{}", rounded.join("\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The level cursors search the whole spectrum, the half-max one the
/// region, and each says where it found nothing.
#[test]
fn a_xanes_cursor_not_found_says_where_it_looked() {
    let dir = folder("xanesnone", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let app = h.state_mut();
    let groups = app.session.groups.clone();
    let mut fails = |v: serde_json::Value| -> String {
        let args = serde_json::from_value(v).unwrap();
        app.xanes.apply_mcp(&groups, &args).unwrap_err()
    };
    let e = fails(serde_json::json!({"spectrum": "cu", "cursor": "x_at_y", "y": 5.0}));
    assert_eq!(
        e.lines().next(),
        Some("x_at_y: the spectrum does not cross 5")
    );
    let e = fails(serde_json::json!({"cursor": "half_max", "rlo": 9000.0, "rhi": 9000.0}));
    assert_eq!(
        e.lines().next(),
        Some("half_max: nothing found in [9000, 9000] eV")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// Removing a site above the absorber's leaves the absorber on its atom.
#[test]
fn the_absorber_stays_on_its_atom_when_a_site_above_goes() {
    let mut h = harness();
    h.state_mut().tab = Tab::Atoms;
    let site = |e: &str, x: f64| serde_json::json!({"element": e, "x": x, "y": 0.0, "z": 0.0});
    let sites = [site("Cu", 0.0), site("O", 0.5), site("Fe", 0.25)];
    let absorber = |h: &mut Harness<'static, XafsViewApp>, v: serde_json::Value| -> String {
        let app = h.state_mut();
        let args = serde_json::from_value(v).unwrap();
        app.atoms_tab.apply_mcp(&args, &mut app.feff_inp).unwrap();
        let row = app.feff_inp.lines().skip_while(|l| !l.contains("ipot"));
        let row = row.skip(1).find(|l| !l.trim().is_empty()).unwrap();
        row.split_whitespace().nth(1).unwrap().to_owned()
    };
    let args = serde_json::json!({"sites": sites, "absorber": 2});
    assert_eq!(absorber(&mut h, args), "26");
    h.run();
    // The remove box has no text to find it by: it follows the row's z.
    let spin = egui::accesskit::Role::SpinButton;
    let z = h
        .get_all_by_role_and_label(spin, "z")
        .next()
        .unwrap()
        .rect();
    let pos = z.right_center() + egui::vec2(17.0, 0.0);
    h.event(egui::Event::PointerMoved(pos));
    h.run();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        });
        h.run();
    }
    assert_eq!(h.get_all_by_role_and_label(spin, "z").count(), 2);
    assert_eq!(absorber(&mut h, serde_json::json!({})), "26");
}

/// A failed MBACK, LCF or PCA run leaves no result of the run before it.
#[test]
fn a_failed_run_leaves_no_older_result() {
    let dir = folder(
        "failedrun",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("mix.dat", &cu_mixture(0.3)),
            ("far.dat", &shifted(5000.0)),
        ],
    );
    let mut h = harness();
    let paths = ["cu.dat", "low.dat", "mix.dat", "far.dat"].map(|n| dir.join(n));
    load(&mut h, &paths);
    let app = h.state_mut();
    let groups = app.session.groups.clone();
    fn args<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> T {
        serde_json::from_value(v).unwrap()
    }

    let mut mback = |v| app.mback.apply_mcp(&groups, &args(v));
    let read = mback(serde_json::json!({"spectrum": "cu"})).unwrap();
    assert!(read.contains("MBACK edge step"), "{read}");
    mback(serde_json::json!({"z": 95})).unwrap_err();
    let read = mback(serde_json::json!({"run": false})).unwrap();
    assert!(read.contains("K edge: no result"), "{read}");

    let mut lcf = |v| app.lcf.apply_mcp(&groups, &[], &args(v));
    let read = lcf(serde_json::json!({"target": "mix", "standards": ["cu", "low"]})).unwrap();
    assert!(read.contains("R-factor"), "{read}");
    lcf(serde_json::json!({"emin": 9100.0, "emax": 9000.0})).unwrap_err();
    let read = lcf(serde_json::json!({"run": false})).unwrap();
    assert!(read.ends_with("no fit"), "{read}");

    let mut pca = |v| app.pca.apply_mcp(&groups, &args(v));
    let training = ["cu", "low", "mix"];
    pca(serde_json::json!({"training": training, "action": "train"})).unwrap();
    let read = pca(serde_json::json!({"unknown": "mix", "action": "fit"})).unwrap();
    assert!(read.contains("reconstruction of mix"), "{read}");
    pca(serde_json::json!({"unknown": "far", "action": "fit"})).unwrap_err();
    let read = pca(serde_json::json!({})).unwrap();
    assert!(!read.contains("reconstruction"), "{read}");
    pca(serde_json::json!({"emin": 20000.0, "emax": 20100.0, "action": "train"})).unwrap_err();
    let read = pca(serde_json::json!({})).unwrap();
    assert!(read.ends_with("not trained"), "{read}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A result of MBACK, LCF or PCA names the settings it was run with, not
/// those picked since; MBACK's goes with its spectrum.
#[test]
fn a_result_names_the_settings_it_was_run_with() {
    let dir = folder(
        "runwith",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("mix.dat", &cu_mixture(0.3)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &["cu.dat", "low.dat", "mix.dat"].map(|n| dir.join(n)),
    );
    let app = h.state_mut();
    let groups = app.session.groups.clone();
    fn args<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> T {
        serde_json::from_value(v).unwrap()
    }

    let mut mback = |v| app.mback.apply_mcp(&groups, &args(v)).unwrap();
    let run = "spectrum cu, Z 29 (Cu) K edge";
    let read = mback(serde_json::json!({"spectrum": "cu"}));
    assert!(
        read.starts_with(&format!("{run}: MBACK edge step")),
        "{read}"
    );
    let read = mback(serde_json::json!({"z": 30, "run": false}));
    assert!(
        read.starts_with("spectrum cu, Z 30 (Zn) K edge: not run"),
        "{read}"
    );
    assert!(
        read.contains(&format!("the last run, with {run}: MBACK")),
        "{read}"
    );

    let mut lcf = |v| app.lcf.apply_mcp(&groups, &[1, 2], &args(v)).unwrap();
    let read = lcf(serde_json::json!({"target": "mix", "standards": ["cu", "low"]}));
    let run = read.lines().next().unwrap().to_owned();
    assert!(
        run.starts_with("target mix, standards cu, low, array flat"),
        "{read}"
    );
    assert!(!read.contains("not run"), "{read}");
    let read = lcf(serde_json::json!({"array": "norm", "bounded": false, "run": false}));
    assert!(
        read.contains("array norm") && read.contains("weights not bounded"),
        "{read}"
    );
    assert!(
        read.contains(&format!("the last fit, with {run}:")),
        "{read}"
    );
    let read = lcf(serde_json::json!({"series": true}));
    assert!(read.contains("\n# array norm, E range ["), "{read}");

    let mut pca = |v| app.pca.apply_mcp(&groups, &args(v)).unwrap();
    let training = ["cu", "low", "mix"];
    let read = pca(serde_json::json!({"training": training, "action": "train"}));
    let run = read.lines().next().unwrap().to_owned();
    assert!(
        run.starts_with("training cu, low, mix, array flat"),
        "{read}"
    );
    pca(serde_json::json!({"unknown": "mix", "ncomps": 1, "action": "fit"}));
    let read = pca(serde_json::json!({"training": ["cu", "low"], "ncomps": 2}));
    assert!(
        read.contains(&format!("the last training, with {run}:")),
        "{read}"
    );
    assert!(
        read.contains("reconstruction of mix from 1 component(s)"),
        "{read}"
    );

    app.remove_group(0);
    let groups = app.session.groups.clone();
    let read = app
        .mback
        .apply_mcp(&groups, &args(serde_json::json!({"run": false})))
        .unwrap();
    assert!(read.ends_with("no result"), "{read}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A saved LCF series counts the fits it holds, not the groups tried; one
/// without a fit is not saved.
#[test]
fn a_saved_series_counts_the_fits_it_holds() {
    let dir = folder(
        "seriescount",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("mix.dat", &cu_mixture(0.3)),
            ("raw.dat", &shifted(1.0)),
        ],
    );
    let mut h = harness();
    let paths = ["cu.dat", "low.dat", "mix.dat", "raw.dat"].map(|n| dir.join(n));
    load(&mut h, &paths);
    let app = h.state_mut();
    app.session.change(3, |raw| raw.clear_derived());
    let groups = app.session.groups.clone();
    let path = dir.join("series.txt");
    let args = serde_json::from_value(serde_json::json!({
        "target": "mix", "standards": ["cu", "low"], "series": true, "save": path,
    }));
    let read = app.lcf.apply_mcp(&groups, &[2, 3], &args.unwrap()).unwrap();
    let end = format!(
        "Saved 1 fit(s) to {}, 1 group(s) could not be fit",
        path.display()
    );
    assert!(read.ends_with(&end), "{read}");

    let path = dir.join("none.txt");
    let outside = json!({"series": true, "save": path, "emin": 7000, "emax": 7100});
    let outside = serde_json::from_value(outside).unwrap();
    let refused = app.lcf.apply_mcp(&groups, &[3], &outside).unwrap_err();
    assert_eq!(refused, "no checked group has normalized μ(E)");
    let none = app.lcf.apply_mcp(&groups, &[2], &outside).unwrap_err();
    assert!(
        none.starts_with("no group was fitted: nothing to save\n"),
        "{none}"
    );
    assert!(none.contains("\n# 0\t2\tmix: "), "{none}");
    assert!(!path.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A call over several groups that did none of them is an error that names each;
/// one that did some says which it did not.
#[test]
fn a_call_that_did_no_group_is_an_error() {
    let dir = folder(
        "nogroup",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("std.dat", &shifted(1.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &["cu.dat", "low.dat", "std.dat"].map(|n| dir.join(n)),
    );
    let peak_fit = |h: &mut Harness<'static, XafsViewApp>| {
        let args = serde_json::from_value(json!({
            "groups": ["cu", "low"], "space": "flat",
            "lineshapes": [{"shape": "gaussian", "center": 8990.0}],
        }));
        let app = h.state_mut();
        app.peak_fit.apply_mcp(&app.session.groups, &args.unwrap())
    };
    let lcf = |h: &mut Harness<'static, XafsViewApp>| {
        let args = json!({
            "standards": ["cu", "std"], "array": "flat", "emin": 8950, "emax": 9020,
            "series": true,
        });
        let args = serde_json::from_value(args).unwrap();
        let app = h.state_mut();
        app.lcf.apply_mcp(&app.session.groups, &[0, 1], &args)
    };
    let unflatten = |h: &mut Harness<'static, XafsViewApp>, i: usize| {
        let app = h.state_mut();
        app.session.change(i, |g| g.flat = None);
        h.run();
    };
    unflatten(&mut h, 1);
    let said = peak_fit(&mut h).unwrap();
    assert!(said.starts_with("Fit 1 of 2 group(s)"), "{said}");
    assert!(said.contains("; not fitted: low: no flat"), "{said}");
    let said = lcf(&mut h).unwrap();
    assert!(said.contains("\n# 1\t1\tlow: "), "{said}");
    unflatten(&mut h, 0);
    let why = peak_fit(&mut h).unwrap_err();
    assert!(why.starts_with("Fit 0 of 2 group(s)"), "{why}");
    assert!(
        why.contains("cu: no flat") && why.contains("low: no flat"),
        "{why}"
    );
    let why = lcf(&mut h).unwrap_err();
    assert!(why.starts_with("no group was fitted\n"), "{why}");
    assert!(why.contains("\n# 0\t0\tcu: "), "{why}");

    // χ(R) is of a transform, which none of these has.
    let ctx = h.ctx.clone();
    h.state_mut().session.change(0, |g| g.chir_mag = None);
    let add = |h: &mut Harness<'static, XafsViewApp>, item: &str| {
        let args = json!({"graph_item": item, "action": "add_groups"});
        let args = serde_json::from_value(args).unwrap();
        let said = h.state_mut().apply_mcp_plot_data(&ctx, args);
        h.run();
        said
    };
    add(&mut h, "r.chi").unwrap();
    for i in [1, 2] {
        h.state_mut().session.change(i, |g| g.chir_mag = None);
    }
    let said = add(&mut h, "norm").unwrap();
    assert!(said.contains("Added 3 group(s)."), "{said}");
    const NONE: &str = "No loaded group has data for \"r.chi\": cu, low, std.";
    assert_eq!(add(&mut h, "r.chi").unwrap_err(), NONE);
    let said = plot_data(&mut h, json!({}));
    assert!(said.contains("displayed norm vs"), "{said}");
    assert!(said.contains("3 group(s)"), "{said}");
    plot_data(&mut h, json!({"graph_item": "r.chi"}));
    click(&mut h, "Add loaded groups");
    h.get_by_label(NONE);
    let said = plot_data(&mut h, json!({}));
    assert!(said.contains("3 group(s)"), "{said}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Each group's `(row, index, group)` in a table of tab-separated columns.
fn numbered(table: &str) -> Vec<(String, usize, String)> {
    let header = table.lines().find(|l| l.contains("\tgroup\t")).unwrap();
    let names: Vec<&str> = header[2..].split('\t').collect();
    let rows = table.lines().filter(|l| !l.starts_with('#'));
    rows.filter(|l| l.contains('\t'))
        .map(|l| {
            let of = |name| {
                let at = names.iter().position(|n| *n == name)?;
                l.split('\t').nth(at)
            };
            let row = of("row").unwrap_or("no such column").to_owned();
            let index = of("index").unwrap().parse().unwrap();
            (row, index, of("group").unwrap().to_owned())
        })
        .collect()
}

/// A table's `index` is what the tools that take a group's index mean by it,
/// whichever groups are listed; `row` is its place in the table and on the
/// graph.
#[test]
fn a_tables_index_is_the_groups_index_in_the_session() {
    let mut bench = with_bad_items("tableindex");
    let [checked, chi_only] = ["cu_002", "chi_only"].map(|name| {
        let all = labels(&bench.h);
        all.iter().position(|l| *l == name).unwrap()
    });
    let select = json!({"indices": [checked, chi_only]});
    bench.call("select_groups", &select).unwrap();

    let values = bench.call("group_values", &json!({})).unwrap();
    let want = [
        ("0".to_owned(), checked, "cu_002".to_owned()),
        ("1".to_owned(), chi_only, "chi_only".to_owned()),
    ];
    assert_eq!(numbered(&values), want, "{values}");
    let none = format!("\n# no white line for group {chi_only}: 'chi_only'");
    assert!(values.contains(&none), "{none} in {values}");

    let series = json!({
        "standards": ["cu_000", "cu_001"], "emin": 8950, "emax": 9100, "series": true,
    });
    let series = bench.call("lcf", &series).unwrap();
    assert_eq!(numbered(&series), want[..1], "{series}");
    let none = format!("\n# 1\t{chi_only}\tchi_only: ");
    assert!(series.contains(&none), "{none} in {series}");
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// An LCF series saved after its groups moved in the list has the index each
/// has now, on the row it was fitted.
#[test]
fn a_series_saved_later_has_the_index_its_groups_have_now() {
    let mut bench = ToolBench::new("seriesindex");
    let out = bench.dir.join("series.txt");
    bench
        .call("select_groups", &json!({"indices": [1, 2]}))
        .unwrap();
    let series = json!({
        "standards": ["cu_001", "cu_002"], "emin": 8950, "emax": 9100, "series": true,
    });
    bench.call("lcf", &series).unwrap();
    for (tool, moves, now) in [
        ("data", json!({"current": 2, "move_current": "up"}), [2, 1]),
        ("remove_groups", json!({"indices": [0]}), [1, 0]),
    ] {
        bench.call(tool, &moves).unwrap();
        bench.h.run();
        crate::desktop::SAVE_TO.set(Some(out.clone()));
        bench.h.get_by_label("Save series…").click_accesskit();
        bench.h.run();
        let want = [("0", now[0], "cu_001"), ("1", now[1], "cu_002")]
            .map(|(row, index, group)| (row.to_owned(), index, group.to_owned()));
        let saved = std::fs::read_to_string(&out).unwrap();
        assert_eq!(numbered(&saved), want, "after {tool}: {saved}");
        std::fs::remove_file(&out).unwrap();
    }
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// The χ files name the FT each group was reduced with, whichever group is
/// shown when the job ends.
#[test]
fn a_chi_files_header_names_its_groups_settings() {
    let dir = folder(
        "chiheader",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    click(&mut h, "Autobk");
    for (i, kmax) in [(0, 12.0), (1, 9.0)] {
        h.state_mut().session.current = Some(i);
        h.run();
        let v = serde_json::json!({"autobk": {"kmax": kmax}});
        let app = h.state_mut();
        app.apply_mcp_params(serde_json::from_value(v).unwrap())
            .unwrap();
        app.recompute_reduction(i);
        h.run();
    }
    let range = |name: &str| {
        let text = std::fs::read_to_string(dir.join(name)).unwrap();
        let line = text.lines().find(|l| l.contains("k range")).unwrap();
        line.to_owned()
    };
    h.state_mut().session.current = Some(0);
    h.run();
    assert!(h.state_mut().run_multi_autobk());
    h.state_mut().session.current = Some(1);
    settle(&mut h);
    for (g, name) in h.state().session.groups.iter().zip(["cuk.chi", "lowk.chi"]) {
        let kmax = g.reduced_with.as_ref().unwrap().ft.kmax;
        let line = range(name);
        assert!(
            line.contains(&format!(" {kmax:.2}]")),
            "{name} {kmax}: {line}"
        );
    }
    std::fs::remove_file(dir.join("cuk.chi")).unwrap();

    let app = h.state_mut();
    app.session.selected.clear();
    app.session.current = Some(0);
    h.run();
    assert!(h.state_mut().run_reduction());
    h.state_mut().session.current = Some(1);
    settle(&mut h);
    let line = range("cuk.chi");
    assert!(line.contains(" 12.00]"), "{line}");
    std::fs::remove_dir_all(dir).unwrap();
}

const HEADER_LINES: &str = "Lines to treat as header (skip) before the data";

/// Type `text` over the number field called `name`, and leave the cursor in it.
fn type_in(h: &mut Harness<'static, XafsViewApp>, name: &str, text: &str) {
    let mut fields = h.query_all_by(|n| n.role() == egui::accesskit::Role::SpinButton);
    let named = |n: &egui_kittest::Node| n.accesskit_node().label().as_deref() == Some(name);
    fields.find(named).unwrap().focus();
    drop(fields);
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text(text.to_owned()));
    h.run();
}

/// What a number typed decides is done with it, though the cursor is still in
/// its field: neither an MCP client nor a screen reader moves the cursor.
#[test]
fn a_number_typed_counts_for_what_starts_before_its_field_is_left() {
    use crate::mcp::McpRequest;
    type App = Harness<'static, XafsViewApp>;
    type Starts = fn(&mut App, &std::path::Path);
    fn over_mcp(h: &mut App, request: McpRequest) {
        let ctx = h.ctx.clone();
        h.state_mut().handle_mcp_request(request, &ctx);
    }
    let dir = folder("midtype", &[("a.dat", CU_XMU), ("b.dat", &shifted(-2.0))]);
    let mut found = Vec::new();

    let builds: [(&str, Starts); 2] = [
        ("over MCP", |h, _| {
            let args = serde_json::from_value(serde_json::json!({ "start": true })).unwrap();
            let (reply, _) = tokio::sync::oneshot::channel();
            over_mcp(h, McpRequest::OpenData { args, reply });
        }),
        ("by a screen reader", |h, _| {
            h.get_by_label("Autobk Start").click_accesskit();
        }),
    ];
    for (how, start) in builds {
        let mut h = harness();
        let app = h.state_mut();
        app.open_data.open_on(None, Vec::new());
        let raw = dir.join("a.dat").display().to_string().into();
        app.open_data.apply_mcp(None, &[raw], &[], false).unwrap();
        app.sync_import_to_representative();
        h.run();
        type_in(&mut h, HEADER_LINES, "50");
        start(&mut h, &dir);
        settle(&mut h);
        let points = h.state().session.groups[0].energy.len();
        if points != CU_XMU.lines().count() - 50 {
            found.push(format!("50 header lines, built {how}: {points} points"));
        }
    }

    let runs: [(&str, Starts); 4] = [
        ("Multiple AUTOBK over MCP", |h, _| {
            let (reply, _) = tokio::sync::oneshot::channel();
            over_mcp(h, McpRequest::RunMultiAutobk { reply });
        }),
        ("Multiple AUTOBK by a screen reader", |h, _| {
            h.get_by_label("Multiple AUTOBK").click_accesskit();
        }),
        ("an Athena project over MCP", |h, dir| {
            let args = serde_json::json!({ "action": "save", "path": dir.join("typed.prj") });
            let args = serde_json::from_value(args).unwrap();
            let (reply, _) = tokio::sync::oneshot::channel();
            over_mcp(h, McpRequest::Athena { args, reply });
        }),
        ("an Athena project from the menu", |h, dir| {
            h.state_mut().save_athena(&dir.join("typed.prj")).unwrap();
        }),
    ];
    for (what, start) in runs {
        let mut h = harness();
        load(&mut h, &[dir.join("a.dat"), dir.join("b.dat")]);
        h.state_mut().session.current = Some(0);
        h.state_mut().tab = Tab::Autobk;
        h.run();
        let before = std::fs::read_to_string(dir.join("ak.chi")).unwrap();
        type_in(&mut h, "Rbkg", "1.7");
        start(&mut h, &dir);
        h.step();
        h.key_press(egui::Key::Enter);
        settle(&mut h);
        let prj = dir.join("typed.prj");
        let used = if prj.exists() {
            let saved = feffit::xasdata::AthenaProject::read(&prj).unwrap();
            std::fs::remove_file(&prj).unwrap();
            saved.records[0].arg_f64("bkg_rbkg") == Some(1.7)
        } else {
            std::fs::read_to_string(dir.join("ak.chi")).unwrap() != before
        };
        if !used || h.state().status.line().contains("dropped") {
            found.push(format!("Rbkg, {what}: {}", h.state().status.line()));
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A header count that leaves the file fewer columns keeps the columns picked
/// among those left. One that is gone is picked anew: I₀ and Iₜ on the same
/// column would be a μ of zero.
#[test]
fn a_header_count_typed_drops_the_columns_it_takes_away() {
    let text = "1 2 3 4 5\n10 1 0.5\n20 2 0.9\n30 3 0.9\n";
    let dir = folder("fewer-columns", &[("wide.dat", text)]);
    let ask = |h: &mut Harness<'static, XafsViewApp>, v: serde_json::Value| -> String {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let args = serde_json::from_value(v).unwrap();
        h.state_mut().apply_mcp_open_data(args, tx);
        h.run();
        rx.try_recv().unwrap().unwrap()
    };
    let roles = [
        (
            "fluorescence",
            "energy 0:col1, i0 1:col2, channels [2:col3]",
        ),
        ("transmission", "energy 0:col1, i0 1:col2, it 2:col3"),
    ];
    for (mode, roles) in roles {
        let mut h = harness();
        let picks = serde_json::json!({
            "stage": [dir.join("wide.dat")], "mode": mode,
            "i0": "3", "it": "4", "iref": "4", "channels": ["2", "4"],
        });
        ask(&mut h, picks);
        type_in(&mut h, HEADER_LINES, "1");
        h.key_press(egui::Key::Enter);
        h.run();
        let read = ask(&mut h, serde_json::json!({}));
        let picked = format!("mode: {mode}: {roles}\nreference foil kept: none");
        assert!(read.contains(&picked), "{read}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// What the "auto" button would go back to is told beside a count forced.
#[test]
fn a_forced_header_count_is_told_with_the_detected_one() {
    let dir = folder("forced-header", &[("a.dat", SHORT)]);
    let mut h = harness();
    let ask = |h: &mut Harness<'static, XafsViewApp>, v: serde_json::Value| -> String {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let args = serde_json::from_value(v).unwrap();
        h.state_mut().apply_mcp_open_data(args, tx);
        h.run();
        rx.try_recv().unwrap().unwrap()
    };
    let detected = ask(&mut h, json!({"stage": [dir.join("a.dat")]}));
    assert!(detected.contains("header lines: 1 (auto)"), "{detected}");
    for forced in [5, 0] {
        type_in(&mut h, HEADER_LINES, &forced.to_string());
        h.key_press(egui::Key::Enter);
        h.run();
        h.get_by_label("(auto: 1)");
        let told = ask(&mut h, json!({}));
        let header = format!("header lines: {forced} (forced; auto 1)");
        assert!(told.contains(&header), "{told}");
    }
    click(&mut h, "auto");
    assert_eq!(ask(&mut h, json!({})), detected);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The number typed is what the field shows from then on, so it has to count
/// when the field goes away before Enter.
#[test]
fn a_number_typed_counts_when_its_window_or_menu_is_closed() {
    let dir = folder("goes-away", &[("short.dat", SHORT)]);
    let mut h = harness();
    let app = h.state_mut();
    app.open_data.open_on(None, Vec::new());
    let raw = dir.join("short.dat").display().to_string().into();
    app.open_data.apply_mcp(None, &[raw], &[], false).unwrap();
    app.sync_import_to_representative();
    h.run();
    type_in(&mut h, HEADER_LINES, "3");
    h.state_mut().open_data.open = false;
    h.run();
    h.state_mut().open_data.open = true;
    h.run();
    let skipped = h.state().import.as_ref().unwrap().header_skip();
    h.state_mut().open_data.open = false;
    h.run();
    click(&mut h, "Settings");
    type_in(&mut h, "Font size", "1.5");
    // With one menu open, the pointer over another opens that instead.
    h.get_by_label("Help").hover();
    h.run();
    assert_eq!((skipped, h.ctx.zoom_factor()), (Some(3), 1.5));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A menu closes on the entry picked, and stays for what is set in it: a number
/// clicked is typed next.
#[test]
fn a_menu_stays_open_while_its_fields_are_set() {
    use egui::accesskit::{NodeId, Role};
    type App = Harness<'static, XafsViewApp>;
    type Shown = Vec<(NodeId, Role, String)>;
    let shown = |h: &App| -> Shown {
        let nodes = h.query_all_by(|n| n.bounding_box().is_some() && !n.is_disabled());
        let nodes = nodes.map(|n| {
            let n = n.accesskit_node();
            (n.locate().0, n.role(), n.label().unwrap_or_default())
        });
        nodes.collect()
    };
    let find = |h: &App, id: NodeId| shown(h).iter().any(|n| n.0 == id);
    // Not with the pointer: a window opened by an entry may lie over the bar.
    let press = |h: &mut App, menu: NodeId| {
        h.get_by(|n| n.locate().0 == menu).click_accesskit();
        h.run();
    };
    let mut h = harness();
    // Any free port, for the MCP server's checkbox.
    h.state_mut().mcp_port = 0;
    h.run();
    let bar = h.get_by_label("File").rect().y_range();
    let buttons = h.get_all_by_role(Role::Button);
    let menus = buttons.filter(|n| n.rect().y_range() == bar);
    let menus: Vec<NodeId> = menus.map(|n| n.accesskit_node().locate().0).collect();
    let (mut bad, mut set) = (Vec::new(), 0);
    for &menu in &menus {
        let before = shown(&h);
        press(&mut h, menu);
        let entries = shown(&h).into_iter().filter(|n| !before.contains(n));
        let entries: Shown = entries.filter(|n| n.1 != Role::Label).collect();
        press(&mut h, menu);
        for (id, role, label) in entries {
            press(&mut h, menu);
            h.get_by(|n| n.locate().0 == id).click();
            h.run();
            let (open, stays) = (find(&h, id), role != Role::Button);
            set += usize::from(stays);
            if open != stays {
                bad.push(format!("{role:?} {label:?}: open after a click {open}"));
            }
            if open {
                press(&mut h, menu);
            }
            for w in crate::mcp::WINDOW_NAMES {
                *h.state_mut().mcp_window_slot(w).unwrap().0 = false;
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    assert!(
        menus.len() > 4 && set > 2,
        "{} menus, {set} fields",
        menus.len()
    );
}

/// A load over MCP reads with its own columns: those chosen in Open data for
/// the files staged there stay.
#[test]
fn a_load_keeps_the_columns_chosen_in_open_data() {
    let dir = folder(
        "loadcolumns",
        &[
            ("s.dat", &foil_scan(5.0, 0.0)),
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("lower.dat", &shifted(-3.0)),
        ],
    );
    let start = |loads: &[&[&str]]| {
        let mut h = harness();
        h.run();
        let ctx = h.ctx.clone();
        let open = |h: &mut Harness<'static, XafsViewApp>, v: serde_json::Value| {
            let (tx, mut rx) = tokio::sync::oneshot::channel();
            h.state_mut()
                .apply_mcp_open_data(serde_json::from_value(v).unwrap(), tx);
            settle(h);
            rx.try_recv().unwrap().unwrap()
        };
        let staged = serde_json::json!({"stage": [dir.join("s.dat")], "mode": "reference"});
        open(&mut h, staged);
        for names in loads {
            let (tx, mut rx) = tokio::sync::oneshot::channel();
            h.state_mut().handle_mcp_request(
                crate::mcp::McpRequest::LoadData {
                    paths: names.iter().map(|n| dir.join(n)).collect(),
                    reply: tx,
                },
                &ctx,
            );
            settle(&mut h);
            rx.try_recv().unwrap().unwrap();
        }
        open(&mut h, serde_json::json!({"start": true}));
        let app = h.state();
        let read_with = app.import.as_ref().and_then(|i| i.file().path.clone());
        assert_eq!(read_with, Some(dir.join("s.dat")));
        let s = app.session.groups.iter().find(|g| g.label == "s").unwrap();
        s.mu.clone()
    };
    let chosen = start(&[]);
    assert_eq!(start(&[&["cu.dat"]]), chosen);
    assert_eq!(start(&[&["cu.dat"], &["low.dat", "lower.dat"]]), chosen);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The columns of Open data's file preview are told apart by the blank between
/// them, whatever the size of the numbers in the file.
#[test]
fn the_columns_of_a_file_preview_stay_apart() {
    let rows = [
        [8900.0, 99_999.5, -9_999.5],
        [8901.0, 123_456.5, -2.5e7],
        [8902.0, 1.234e-8, -5.67e-9],
    ];
    let text = rows.map(|r| r.map(|v| v.to_string()).join(" ")).join("\n");
    let dir = folder(
        "preview",
        &[("counts.dat", &format!("# e i0 i1\n{text}\n"))],
    );
    let mut h = harness();
    let app = h.state_mut();
    app.open_data.open_on(None, Vec::new());
    let name = dir.join("counts.dat").display().to_string();
    app.open_data
        .apply_mcp(None, &[name.into()], &[], false)
        .unwrap();
    app.sync_import_to_representative();
    h.run();
    let shown: Vec<Vec<f64>> = h
        .get_all_by_role(egui::accesskit::Role::Label)
        .filter_map(|n| n.accesskit_node().value())
        .filter(|l| l.starts_with("   ") && l.contains("890"))
        .map(|l| l.split_whitespace().skip(1).flat_map(str::parse).collect())
        .collect();
    assert_eq!(shown, rows);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Picking a group keeps a formula that holds its absorber, whichever call
/// set it, and replaces one that does not.
#[test]
fn a_formula_stays_for_a_group_whose_absorber_it_holds() {
    let dir = folder("formula", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let app = h.state_mut();
    let fallback = app.reduction.reduce_params();
    let mut call = |v: serde_json::Value| {
        let a: crate::mcp::SelfAbsArgs = serde_json::from_value(v).unwrap();
        app.selfabs
            .apply_mcp(&app.session.groups, &fallback, &a)
            .map(|(msg, _)| msg)
    };
    let both = call(serde_json::json!({"algorithm": "fluo", "group": "cu", "formula": "CuO"}));
    assert!(both.as_ref().unwrap().contains(" of CuO: "), "{both:?}");
    call(serde_json::json!({"group": "cu", "formula": "Fe2O3", "absorber": "Fe"})).ok();
    let guessed = call(serde_json::json!({"group": "cu"})).unwrap();
    assert!(guessed.contains(" of Cu: "), "{guessed}");
    call(serde_json::json!({"formula": "CuO", "absorber": "O"})).ok();
    assert_eq!(call(serde_json::json!({"group": "cu"})), both);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Every call that takes a glitch threshold refuses one its field does not take.
#[test]
fn a_glitch_threshold_is_held_to_its_fields_range() {
    let dir = folder("nsig", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let app = h.state_mut();
    let mu = app.session.groups[0].mu.clone();
    for nsig in [0.0, -3.0, 1.9, 100.1] {
        let e = app
            .apply_mcp_deglitch(&Some(nsig.into()), true)
            .unwrap_err();
        for action in ["find", "remove_auto"] {
            let v = serde_json::json!({"action": action, "nsig": nsig});
            let args = serde_json::from_value(v).unwrap();
            assert_eq!(app.apply_mcp_edit_mu(&args), Err(e.clone()), "{action}");
        }
    }
    assert_eq!(app.session.groups[0].mu, mu);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The candidates a glitch search found are marked on the spectrum they were
/// found on, and on no other group's, nor on a graph of another axis.
#[test]
fn glitch_marks_stay_with_their_spectrum() {
    let dir = folder(
        "glitchmarks",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &["cu.dat", "low.dat"].map(|n| dir.join(n)));
    let app = h.state_mut();
    app.session.change(0, |g| g.mu[5] += 5.0);
    app.session.current = Some(0);
    app.apply_mcp_edit_mu(&serde_json::from_value(serde_json::json!({"action": "find"})).unwrap())
        .unwrap();
    let ctx = h.ctx.clone();
    let mut marks = |ask: &dyn Fn(&mut XafsViewApp)| {
        ask(h.state_mut());
        settle(&mut h);
        h.state().plot.get_all_markers().len()
    };
    let show = |i: usize| {
        let ctx = ctx.clone();
        move |app: &mut XafsViewApp| {
            let (reply, _rx) = tokio::sync::oneshot::channel();
            let indices = vec![i.into()];
            app.handle_mcp_request(
                crate::mcp::McpRequest::SelectGroups { indices, reply },
                &ctx,
            );
        }
    };
    let graph = |name: &'static str| {
        move |app: &mut XafsViewApp| {
            let args = serde_json::from_value(serde_json::json!({ "graph": name })).unwrap();
            app.apply_mcp_graph(args).unwrap();
        }
    };
    let found = marks(&|_| ());
    assert!(found > 0);
    assert_eq!(marks(&show(1)), 0, "another group");
    assert_eq!(marks(&show(0)), found, "its own again");
    assert_eq!(marks(&graph("*K.CHI")), 0, "a k axis");
    assert_eq!(marks(&graph("XMU + BKG")), found);
    assert_eq!(marks(&|app| app.tab = Tab::Feffit), 0, "the fit's graph");
    assert_eq!(marks(&|app| app.tab = Tab::Autobk), found);
    let edit = |app: &mut XafsViewApp| {
        app.session.change(0, |g| g.mu[5] -= 5.0);
    };
    assert_eq!(marks(&edit), 0, "the spectrum changed");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A point that is not a number is found and removed as a glitch, and a
/// smoothing that would spread it over the spectrum is refused.
#[test]
fn a_point_that_is_not_finite_is_deglitched() {
    let dir = folder("nanmu", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let app = h.state_mut();
    let n = app.session.groups[0].mu.len();
    for bad in [f64::NAN, f64::INFINITY] {
        let clean = app.session.groups[0].clone();
        app.session.change(0, |g| g.mu[5] = bad);
        let at = clean.energy[5];
        let mut edit = |action: &str| {
            let v = serde_json::json!({ "action": action });
            app.apply_mcp_edit_mu(&serde_json::from_value(v).unwrap())
        };
        let refused = edit("smooth").unwrap_err();
        assert!(
            refused.contains(&format!("mu at energy {at} must be")),
            "{refused}"
        );
        let found = edit("find").unwrap();
        assert!(found.contains(&format!("{at:.1}")), "{found}");
        edit("remove_auto").unwrap();
        let g = &app.session.groups[0];
        assert!(g.mu.iter().all(|v| v.is_finite()) && g.mu.len() < n);
        app.session.change(0, |g| *g = clean);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The model is drawn at the group's own k also when those are not the
/// transform's grid, as in a χ(k) file that starts later or is coarser.
#[test]
fn the_model_is_evaluated_at_the_groups_own_k() {
    use crate::feffit_ui::{PlotPart, PlotSpace};
    let dir = folder("modelk", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    assert!(h.state_mut().run_multi_autobk());
    settle(&mut h);
    let feff = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../feffit/tests/data/feff0001.dat"
    );
    let path = serde_json::json!({ "path": feff });
    let app = h.state_mut();
    app.mcp_add_path(serde_json::from_value(path).unwrap())
        .unwrap();
    let g = &app.session.groups[0];
    let (k, chi) = (g.k.clone().unwrap(), g.chi.clone().unwrap());
    let mut model = |mode: FitMode, k: &[f64], chi: &[f64]| {
        app.feffit.set_fit_mode(mode);
        app.feffit.run(k, chi).unwrap();
        let (x, _, y, ..) = app
            .feffit
            .plot()
            .unwrap()
            .series(PlotSpace::K, PlotPart::Mag);
        assert_eq!((x.len(), y.len()), (k.len(), k.len()));
        y
    };
    let every_other = |v: &[f64]| v.iter().step_by(2).copied().collect::<Vec<_>>();
    let near = |a: &[f64], b: &[f64], tol: f64| {
        let far = a.iter().zip(b).position(|(a, b)| (a - b).abs() > tol);
        assert_eq!((a.len(), far), (b.len(), None));
    };
    for mode in [FitMode::NoFit, FitMode::Fit] {
        let full = model(mode, &k, &chi);
        near(&model(mode, &k[20..], &chi[20..]), &full[20..], 1e-5);
    }
    let full = model(FitMode::NoFit, &k, &chi);
    let coarse = model(FitMode::NoFit, &every_other(&k), &every_other(&chi));
    near(&coarse[1..], &every_other(&full)[1..], 1e-10);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The Autobk tab's Autobk Start reduces the current group only: on one that
/// holds only χ(k) it does not build the scan last opened in Open data again.
#[test]
fn autobk_start_on_a_group_without_mu_adds_no_group() {
    let dir = folder("chionly", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let app = h.state_mut();
    let g = &app.session.groups[0];
    let (k, chi) = (g.k.clone().unwrap(), g.chi.clone().unwrap());
    app.session.add_group(XasGroup::from_chi("model", k, chi));
    app.session.folders.autobk_dir = Some(dir.clone());
    click(&mut h, "Autobk");
    h.get_by_label("Autobk Start").click();
    settle(&mut h);
    assert_eq!(labels(&h), ["cu", "model"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// The staged files are read with the first one's columns: when that one
/// cannot be read, Autobk Start refuses instead of reading the others with the
/// columns of a file no longer staged, and the failure is reported once.
#[test]
fn staged_files_are_not_read_with_an_unstaged_files_columns() {
    let dir = folder(
        "unreadable",
        &[
            ("old.dat", CU_XMU),
            ("gone.dat", CU_XMU),
            ("new.dat", &shifted(-2.0)),
        ],
    );
    let mut h = harness();
    let app = h.state_mut();
    app.open_data.open_on(None, Vec::new());
    let stage = |app: &mut XafsViewApp, add: &[&str], drop: &[&str]| {
        let paths = |names: &[&str]| -> Vec<crate::mcp::McpPath> {
            let path = |n| dir.join(n).display().to_string().into();
            names.iter().map(path).collect()
        };
        app.open_data
            .apply_mcp(None, &paths(add), &paths(drop), false)
            .unwrap();
    };
    stage(app, &["old.dat"], &[]);
    app.sync_import_to_representative();
    stage(app, &["gone.dat", "new.dat"], &["old.dat"]);
    std::fs::remove_file(dir.join("gone.dat")).unwrap();
    h.run_steps(5);
    let e = h.state_mut().open_data_start().unwrap_err();
    assert!(e.contains("gone.dat"), "{e}");
    h.get_by_label_contains("Unstage it to set the columns");
    let app = h.state_mut();
    assert_eq!(app.status.error_count(), 1, "{}", app.status.text(None));
    assert!(app.open_data.has_staged());
    stage(app, &[], &["gone.dat"]);
    app.sync_import_to_representative();
    app.open_data_start().unwrap();
    assert!(app.jobs.busy());
    settle(&mut h);
    assert_eq!(labels(&h), ["new"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A Feffit batch that loses a group to a removal while it runs reports a
/// failure, in its MCP reply and on the status line, and names the group in
/// the reply and the log.
#[test]
fn a_feffit_batch_with_a_group_removed_while_it_runs_fails() {
    let dir = folder(
        "batchgone",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let feff = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../feffit/tests/data/feff0001.dat"
    );
    let path = serde_json::json!({ "path": feff });
    h.state_mut()
        .mcp_add_path(serde_json::from_value(path).unwrap())
        .unwrap();
    let ctx = h.ctx.clone();
    let mut run_all = |remove: Option<usize>| {
        let app = h.state_mut();
        app.session.selected = [0, 1].into();
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let args = serde_json::from_value(serde_json::json!({"action": "run_all"})).unwrap();
        app.handle_mcp_request(
            crate::mcp::McpRequest::FeffitBatch { args, reply: tx },
            &ctx,
        );
        if let Some(i) = remove {
            app.remove_group(i);
        }
        settle(&mut h);
        (rx.try_recv().unwrap(), h.state().status.error_count())
    };
    let (all, errors) = run_all(None);
    assert!(all.unwrap().starts_with("Feffit batch: fit 2/2"));
    let (one, after) = run_all(Some(1));
    let one = one.unwrap_err();
    assert!(one.contains("1 dropped: the group was removed"), "{one}");
    let named = "low: group removed while the Feffit batch ran — its fit was dropped";
    assert!(one.contains(named), "{one}");
    assert!(h.state().status.text(None).contains(named));
    assert_eq!(after, errors + 2);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A run over several groups says which of them could not be fit, and why: on
/// the status line, in the log and in the MCP reply.
#[test]
fn a_feffit_run_names_the_group_it_could_not_fit() {
    let dir = folder("unfit", &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))]);
    let feff = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../feffit/tests/data/feff0001.dat"
    );
    let mut unnamed = Vec::new();
    for (batch, reason) in [
        (true, "no chi(k) — run AUTOBK on this group first"),
        (false, "chi(k): k must be finite and ascending."),
    ] {
        let mut h = harness();
        load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
        let app = h.state_mut();
        app.session.folders.feffit_dir = Some(dir.clone());
        app.mcp_add_path(serde_json::from_value(serde_json::json!({ "path": feff })).unwrap())
            .unwrap();
        app.session.change(1, |g| {
            if batch {
                g.clear_derived();
            } else {
                g.k.as_mut().unwrap().reverse();
            }
        });
        app.session.selected = [0, 1].into();
        let args = serde_json::from_value(serde_json::json!({"action": "run_all"})).unwrap();
        let (reply, mut rx) = tokio::sync::oneshot::channel();
        let request = if batch {
            crate::mcp::McpRequest::FeffitBatch { args, reply }
        } else {
            let mode = Some("fit".to_owned());
            crate::mcp::McpRequest::RunFit { mode, reply }
        };
        let ctx = h.ctx.clone();
        h.state_mut().handle_mcp_request(request, &ctx);
        settle(&mut h);
        let named = format!("low: {reason}");
        let status = &h.state().status;
        let told = rx.try_recv().unwrap().unwrap_err();
        for (place, said) in [
            ("the status line", status.line()),
            (
                "the log above it",
                status.text(None).lines().rev().nth(1).unwrap(),
            ),
            ("the reply", &told),
        ] {
            if !said.contains(&named) {
                unnamed.push(format!("batch {batch}, {place}: {said}"));
            }
        }
    }
    assert!(unnamed.is_empty(), "{}", unnamed.join("\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// An AUTOBK over MCP names each group whose result it dropped.
#[test]
fn an_autobk_reply_names_a_group_removed_while_it_runs() {
    use crate::mcp::McpRequest;
    let dir = folder(
        "autobkgone",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    for job in ["AUTOBK", "Multiple AUTOBK"] {
        let mut h = harness();
        load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
        let ctx = h.ctx.clone();
        let (reply, mut rx) = tokio::sync::oneshot::channel();
        let request = match job {
            "AUTOBK" => McpRequest::RunAutobk { reply },
            _ => McpRequest::RunMultiAutobk { reply },
        };
        let app = h.state_mut();
        app.handle_mcp_request(request, &ctx);
        app.remove_group(1);
        settle(&mut h);
        let reply = rx.try_recv().unwrap().unwrap_err();
        let named = format!("low: group removed while {job} ran — its result was dropped");
        assert!(reply.contains(&named), "{reply}");
        assert!(!reply.contains("cu: "), "{reply}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Groups of the same name keep files of their own, named alike whichever
/// button writes them; a name typed into Output file is for that group's
/// Autobk Start alone.
#[test]
fn groups_of_the_same_name_keep_files_of_their_own() {
    let dir = folder("samename", &[]);
    let source = |sub: &str| dir.join(sub).join("cu.dat");
    for (sub, text) in [("a", CU_XMU), ("b", &shifted(-2.0))] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
        std::fs::write(source(sub), text).unwrap();
    }
    let out = dir.join("out");
    let mut h = harness();
    h.state_mut().session.folders.autobk_dir = Some(out.clone());
    h.state_mut().session.folders.feffit_dir = Some(out.clone());
    // The k-space files written since the last look, and whose they are.
    let written = || {
        let mut names: Vec<(String, &str)> = std::fs::read_dir(&out)
            .unwrap()
            .map(|f| f.unwrap().path())
            .filter(|p| {
                p.to_str()
                    .is_some_and(|p| p.ends_with("k.chi") || p.ends_with("k.dat"))
            })
            .map(|p| {
                let text = std::fs::read_to_string(&p).unwrap();
                let from = |sub: &&str| text.contains(source(sub).to_str().unwrap());
                let whose = ["a", "b"].into_iter().find(from).unwrap();
                (p.file_name().unwrap().to_string_lossy().into_owned(), whose)
            })
            .collect();
        names.sort();
        std::fs::remove_dir_all(&out).unwrap();
        names
    };
    let first = |name: &str| (name.to_owned(), "a");
    let second = |name: &str| (name.to_owned(), "b");
    let both = [second("cu_2k.chi"), first("cuk.chi")];

    load(&mut h, &[source("a")]);
    load(&mut h, &[source("b")]);
    assert_eq!(written(), both, "two loads");

    click(&mut h, "Autobk");
    let field = |h: &Harness<'static, XafsViewApp>| {
        let node = h.get_by_label("Output file");
        node.accesskit_node().value().unwrap()
    };
    let start = |h: &mut Harness<'static, XafsViewApp>, checked: &[usize]| {
        h.state_mut().session.selected = checked.iter().copied().collect();
        h.run();
        h.get_by_label("Autobk Start").click();
        settle(h);
    };
    assert_eq!(field(&h), "cu_2.chi");
    start(&mut h, &[1]);
    assert_eq!(written(), [second("cu_2k.chi")], "one group");
    start(&mut h, &[0, 1]);
    assert_eq!(written(), both, "the checked groups");
    h.get_by_label("Multiple AUTOBK").click();
    settle(&mut h);
    assert_eq!(written(), both, "every group");

    let rename = |h: &mut Harness<'_, XafsViewApp>, label: &str| {
        h.state_mut()
            .session
            .change(1, |g| g.label = label.to_owned());
    };
    rename(&mut h, "low");
    start(&mut h, &[1]);
    assert_eq!(field(&h), "low.chi");
    assert_eq!(written(), [second("lowk.chi")], "a renamed group");
    rename(&mut h, "cu");

    h.get_by_label("Output file").click();
    h.run();
    h.get_by_label("Output file").type_text("-run2.chi");
    h.run();
    assert_eq!(field(&h), "cu_2.chi-run2.chi");
    start(&mut h, &[1]);
    assert_eq!(written(), [second("cu_2.chi-run2k.chi")], "a typed name");
    start(&mut h, &[0]);
    assert_eq!(written(), [first("cuk.chi")], "typed for another group");

    h.state_mut().session.selected = [1].into();
    h.state_mut().run_feffit();
    settle(&mut h);
    assert_eq!(written(), [second("cu_2k.dat")], "a fit");
    let ctx = h.ctx.clone();
    for action in ["run_all", "save_chi"] {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let args = serde_json::from_value(serde_json::json!({ "action": action })).unwrap();
        h.state_mut().handle_mcp_request(
            crate::mcp::McpRequest::FeffitBatch { args, reply: tx },
            &ctx,
        );
        settle(&mut h);
        rx.try_recv().unwrap().unwrap();
    }
    assert_eq!(written(), [second("cu_2k.dat")], "a batch fit");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A `.xmu` goes over nothing but what an earlier load of the same file wrote:
/// a raw `.xmu`, one of another scan of the same name and one a group was read
/// from each keep their name.
#[test]
fn a_built_xmu_spares_the_files_it_was_not_written_to_for_its_scan() {
    let old_release = "# old\n#  energy            xmu\n   8900.000000        0.1000000000\n";
    let dir = folder(
        "sparexmu",
        &[
            ("cu.dat", CU_XMU),
            ("cu.xmu", SHORT),
            ("old.dat", CU_XMU),
            ("old.xmu", old_release),
            ("scan.dat", CU_XMU),
            ("scan.txt", &shifted(-2.0)),
            ("scan0002.xmu", SHORT),
        ],
    );
    let start = |name: &str| {
        let item = crate::plot_files::GraphItem::XmuF;
        let policy = feffit::xasdata::MonitorPolicy::AsRecorded;
        crate::plot_files::load_trace(&dir.join(name), item, 0, policy)
            .unwrap()
            .x[0]
    };
    let e0 = start("cu.dat");
    // The file a new session names on loading `name` alone.
    let wrote = |name: &str| {
        let mut h = harness();
        let ctx = h.ctx.clone();
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let paths = vec![dir.join(name)];
        h.state_mut()
            .handle_mcp_request(crate::mcp::McpRequest::LoadData { paths, reply: tx }, &ctx);
        let r = rx.try_recv().unwrap().unwrap();
        r.split_once(" · ").unwrap().1.to_owned()
    };
    for time in ["first", "again"] {
        assert_eq!(wrote("cu.dat"), "wrote cu_2.xmu", "{time}");
        assert_eq!(start("cu_2.xmu"), e0, "{time}");
        assert_eq!(wrote("old.dat"), "wrote old.xmu", "{time}");
        assert_eq!(start("old.xmu"), e0, "{time}");
        assert_eq!(wrote("scan.dat"), "wrote scan.xmu", "{time}");
        assert_eq!(wrote("scan.txt"), "wrote scan_2.xmu", "{time}");
        assert_eq!(start("scan.xmu"), e0, "{time}");
        assert_eq!(start("scan_2.xmu"), e0 - 2.0, "{time}");
    }
    assert_eq!(wrote("scan_2.xmu"), "wrote scan_2_2.xmu");
    assert_eq!(start("scan_2_2.xmu"), e0 - 2.0);

    let both = [dir.join("scan.dat"), dir.join("scan.txt")];
    for name in ["scan.xmu", "scan_2.xmu"] {
        std::fs::remove_file(dir.join(name)).unwrap();
    }
    load(&mut harness(), &both);
    assert_eq!(start("scan.xmu"), e0, "loaded together");
    assert_eq!(start("scan_2.xmu"), e0 - 2.0, "loaded together");

    let mut h = harness();
    let ctx = h.ctx.clone();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let args = serde_json::json!({ "stage": both, "number_outputs": true, "start": true });
    let args = Box::new(serde_json::from_value(args).unwrap());
    h.state_mut()
        .handle_mcp_request(crate::mcp::McpRequest::OpenData { args, reply: tx }, &ctx);
    settle(&mut h);
    rx.try_recv().unwrap().unwrap();
    assert_eq!(start("scan0001.xmu"), e0, "numbered");
    assert_eq!(start("scan0002_2.xmu"), e0 - 2.0, "numbered");
    for name in ["cu.xmu", "scan0002.xmu"] {
        let text = std::fs::read_to_string(dir.join(name)).unwrap();
        assert_eq!(text, SHORT, "{name}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The `.xmu` of a scan with a number missing says so, and is known as that
/// scan's by the next load of it.
#[test]
fn a_built_xmu_with_a_number_missing_is_its_scans() {
    let gap = |de: f64| {
        let scan = shifted(de);
        let at = scan.lines().count() - 5;
        let lines = scan.lines().enumerate().map(|(i, line)| {
            let energy = line.split_whitespace().next().unwrap_or_default();
            if i == at {
                format!("{energy} NaN\n")
            } else {
                format!("{line}\n")
            }
        });
        lines.collect::<String>()
    };
    let dir = folder("gapxmu", &[("gap.dat", &gap(0.0)), ("gap.txt", &gap(-2.0))]);
    let first = |name: &str| {
        let file = feffit::xasdata::ColumnFile::from_path(dir.join(name)).unwrap();
        assert_eq!(file.labels, ["energy", "xmu"], "{name}");
        assert!(file.column(1).unwrap().iter().any(|v| v.is_nan()), "{name}");
        file.column(0).unwrap()[0]
    };
    for time in ["first", "again"] {
        for (scan, xmu) in [("gap.dat", "gap.xmu"), ("gap.txt", "gap_2.xmu")] {
            let paths = vec![dir.join(scan)];
            let told = output_files::ask(&mut harness(), |reply| {
                crate::mcp::McpRequest::LoadData { paths, reply }
            });
            let told = told.unwrap();
            let built = told.lines().next().unwrap();
            assert!(
                built.ends_with(&format!(" · wrote {xmu}")),
                "{time}: {told}"
            );
            let text = std::fs::read_to_string(dir.join(xmu)).unwrap();
            let head = format!("\n# source: {scan}\n# NaN = no value\n#  energy");
            assert!(text.contains(&head), "{time}: {}", &text[..200]);
        }
        assert_eq!(first("gap.xmu") - first("gap_2.xmu"), 2.0, "{time}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A `.xmu` name that cannot be read is passed over, and a folder that takes no
/// file gives its reason.
#[test]
#[cfg(unix)]
fn a_built_xmu_passes_over_a_name_it_cannot_read() {
    use std::os::unix::fs::PermissionsExt as _;
    let files = [("cu.dat", CU_XMU), ("cu.xmu", SHORT), ("low.dat", SHORT)];
    let dir = folder("unreadablexmu", &files);
    let mode = |name: &str, mode| {
        std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    std::fs::create_dir(dir.join("low.xmu")).unwrap();
    mode("cu.xmu", 0);
    let load = |name: &str| {
        let mut h = harness();
        let ctx = h.ctx.clone();
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let paths = vec![dir.join(name)];
        h.state_mut()
            .handle_mcp_request(crate::mcp::McpRequest::LoadData { paths, reply: tx }, &ctx);
        rx.try_recv().unwrap().unwrap()
    };
    assert!(load("cu.dat").ends_with(" · wrote cu_2.xmu"));
    assert!(load("low.dat").ends_with(" · wrote low_2.xmu"));
    std::fs::remove_file(dir.join("cu_2.xmu")).unwrap();
    mode(".", 0o500);
    let refused = load("cu.dat");
    mode(".", 0o700);
    assert!(
        refused.contains(" · .xmu not written: cu_2.xmu: Permission denied"),
        "{refused}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A session of `cu.dat` and of `out/<name>`, whose folder takes the outputs.
fn beside_an_output(test: &str, name: &str) -> (Harness<'static, XafsViewApp>, std::path::PathBuf) {
    let dir = folder(test, &[("cu.dat", CU_XMU)]);
    let out = dir.join("out");
    std::fs::create_dir(&out).unwrap();
    std::fs::write(out.join(name), shifted(1.0)).unwrap();
    let mut h = harness();
    let folders = &mut h.state_mut().session.folders;
    folders.autobk_dir = Some(out.clone());
    folders.feffit_dir = Some(out.clone());
    let ctx = h.ctx.clone();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let paths = vec![dir.join("cu.dat"), out.join(name)];
    h.state_mut()
        .handle_mcp_request(crate::mcp::McpRequest::LoadData { paths, reply: tx }, &ctx);
    settle(&mut h);
    rx.try_recv().unwrap().unwrap();
    h.state_mut().session.selected = [0].into();
    h.state_mut().session.current = Some(0);
    (h, dir)
}

/// The χ files of a group leave the file another group was read from.
#[test]
fn a_reduced_group_spares_a_loaded_chi_file() {
    let (mut h, dir) = beside_an_output("sparechi", "cuk.chi");
    let read = |name: &str| std::fs::read_to_string(dir.join("out").join(name)).unwrap();
    assert_eq!(read("cuk.chi"), shifted(1.0), "loading");
    click(&mut h, "Autobk");
    let field = h.get_by_label("Output file").accesskit_node().value();
    assert_eq!(field.as_deref(), Some("cu_2.chi"));
    std::fs::remove_file(dir.join("out/cu_2k.chi")).unwrap();
    h.get_by_label("Autobk Start").click();
    settle(&mut h);
    assert_eq!(read("cuk.chi"), shifted(1.0), "Autobk Start");
    let source = dir.join("cu.dat").display().to_string();
    assert!(read("cu_2k.chi").contains(&source));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The FEFFIT files of a group leave the file another group was read from,
/// from the Feffit tab and from the batch window.
#[test]
fn a_fitted_group_spares_a_loaded_dat_file() {
    let (mut h, dir) = beside_an_output("sparedat", "cuk.dat");
    let read = |name: &str| std::fs::read_to_string(dir.join("out").join(name)).unwrap();
    let source = dir.join("cu.dat").display().to_string();
    h.state_mut().run_feffit();
    settle(&mut h);
    assert_eq!(read("cuk.dat"), shifted(1.0), "a fit");
    assert!(read("cu_2k.dat").contains(&source), "a fit");
    std::fs::remove_file(dir.join("out/cu_2k.dat")).unwrap();
    let ctx = h.ctx.clone();
    for action in ["run_all", "save_chi"] {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let args = serde_json::from_value(serde_json::json!({ "action": action })).unwrap();
        h.state_mut().handle_mcp_request(
            crate::mcp::McpRequest::FeffitBatch { args, reply: tx },
            &ctx,
        );
        settle(&mut h);
        rx.try_recv().unwrap().unwrap();
    }
    assert_eq!(read("cuk.dat"), shifted(1.0), "a batch fit");
    assert!(read("cu_2k.dat").contains(&source), "a batch fit");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The χ and FEFFIT files of a group go over nothing but what was written for
/// it, by this release or 0.4.1: files of the user's and of a group of the same
/// name from elsewhere keep their names, and a second run goes over its own.
#[test]
fn a_groups_files_go_only_over_its_own() {
    let dir = folder("sparegroup", &[("cu.dat", CU_XMU), ("old.dat", CU_XMU)]);
    let out = dir.join("out");
    std::fs::create_dir(&out).unwrap();
    let header = |label: &str, from: &std::path::Path| {
        let from = from.display();
        format!("# data  : {label}\r\n# chi: from {from}\r\n# using simple minimization\r\n")
    };
    let elsewhere = header("cu", &dir.join("elsewhere/cu.dat"));
    let foreign = [
        ("cue.bkg", "a background of the user's\n"),
        ("cu_2k.chi", elsewhere.as_str()),
        ("cur.fit", ""),
        ("cu_2q.dat", elsewhere.as_str()),
    ];
    for (name, text) in foreign {
        std::fs::write(out.join(name), text).unwrap();
    }
    let ours = header("old", &dir.join("old.dat"));
    for name in ["oldk.chi", "oldr.dat"] {
        std::fs::write(out.join(name), &ours).unwrap();
    }

    for run in ["first", "second"] {
        let mut h = harness();
        let app = h.state_mut();
        app.session.folders.autobk_dir = Some(out.clone());
        app.session.folders.feffit_dir = Some(out.clone());
        load(&mut h, &[dir.join("cu.dat"), dir.join("old.dat")]);
        h.state_mut().session.selected = [0, 1].into();
        h.state_mut().run_feffit();
        settle(&mut h);
        for (name, text) in foreign {
            let now = std::fs::read_to_string(out.join(name)).unwrap();
            assert_eq!(now, text, "{run}: {name}");
        }
        let mut names: Vec<String> = std::fs::read_dir(&out)
            .unwrap()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .filter(|name| foreign.iter().all(|(n, _)| n != name))
            .collect();
        names.sort();
        let mut own: Vec<String> = ["cu_3", "old"]
            .iter()
            .flat_map(|stem| {
                [
                    "e.bkg", "k.bkg", "k.chi", "k.dat", "q.dat", "r.chi", "r.dat",
                ]
                .map(|suffix| format!("{stem}{suffix}"))
            })
            .collect();
        own.sort();
        assert_eq!(names, own, "{run}");
        for name in ["oldk.chi", "oldr.dat"] {
            let now = std::fs::read_to_string(out.join(name)).unwrap();
            assert!(now.starts_with(&ours) && now != ours, "{run}: {name}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The χ and FEFFIT files of a group whose E0 was left behind by a shift say so
/// in a header line of their own, and read as they would without it. The files
/// of a group with nothing to say have no line for it.
#[test]
fn the_files_of_a_group_tell_of_an_e0_left_behind_by_a_shift() {
    use feffit::xasdata::ColumnFile;
    use serde_json::json;
    let files = [("cu.dat", CU_XMU), ("left.dat", &*shifted(2.0))];
    let dir = folder("e0header", &files);
    let out = dir.join("out");
    std::fs::create_dir(&out).unwrap();
    let mut h = harness();
    let folders = &mut h.state_mut().session.folders;
    folders.autobk_dir = Some(out.clone());
    folders.feffit_dir = Some(out.clone());
    load(&mut h, &["cu.dat", "left.dat"].map(|f| dir.join(f)));
    let client = crate::mcp::TestClient::new(h.ctx.clone());
    let mut bench = ToolBench { h, client, dir };
    for (tool, args) in [
        ("run_multi_autobk", json!({})),
        ("set_e0", json!({"method": "default", "scope": "all"})),
        ("align", json!({"standard": "cu", "data": ["left"]})),
        ("run_multi_autobk", json!({})),
    ] {
        bench.call(tool, &args).unwrap();
    }
    bench.h.state_mut().session.selected = [0, 1].into();
    bench.h.state_mut().run_feffit();
    settle(&mut bench.h);

    let [cu, left] = [0, 1].map(|i| bench.h.state().session.groups[i].e0_note());
    assert_eq!(cu, None);
    let note = format!("# {}\r\n", left.unwrap());
    for suffix in [
        "e.bkg", "k.bkg", "k.chi", "r.chi", "k.dat", "r.dat", "q.dat",
    ] {
        let read = |stem: &str| std::fs::read_to_string(out.join(format!("{stem}{suffix}")));
        let header = |text: &str| -> Vec<String> {
            let lines = text.split_inclusive('\n');
            let lines = lines.take_while(|l| l.starts_with('#'));
            lines.map(str::to_owned).collect()
        };
        let [cu, left] = ["cu", "left"].map(|stem| read(stem).unwrap());
        let told = header(&left);
        let at = told.iter().position(|l| l.starts_with("# e0 = ")).unwrap();
        assert_eq!(told[at + 1], note, "{suffix}");
        assert_eq!(header(&cu).len(), told.len() - 1, "{suffix}: {cu:.900}");

        let columns = |text: &str| {
            let file = ColumnFile::from_text(text).unwrap();
            (file.labels, file.columns, file.notes)
        };
        let without = left.replacen(&note, "", 1);
        assert_eq!(columns(&left), columns(&without), "{suffix}");
    }
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// A Save Items table goes over one of the same groups, or of some of them, that
/// this release or 0.4.1 wrote; a table with a row of another group and a file
/// of the user's keep their names.
#[test]
fn saved_items_go_only_over_a_table_of_their_groups() {
    let dir = folder(
        "spareitems",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let out = dir.join("out");
    let mut h = harness();
    h.state_mut().session.folders.results_dir = Some(out.clone());
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let feff = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../feffit/tests/data/feff0001.dat"
    );
    let path = serde_json::json!({ "path": feff });
    h.state_mut()
        .mcp_add_path(serde_json::from_value(path).unwrap())
        .unwrap();
    let ctx = h.ctx.clone();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let mode = Some("fit".to_owned());
    h.state_mut()
        .handle_mcp_request(crate::mcp::McpRequest::RunFit { mode, reply: tx }, &ctx);
    settle(&mut h);
    rx.try_recv().unwrap().unwrap();
    let mut batch = |checked: &[usize], args: serde_json::Value| {
        h.state_mut().session.selected = checked.iter().copied().collect();
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let args = serde_json::from_value(args).unwrap();
        h.state_mut().handle_mcp_request(
            crate::mcp::McpRequest::FeffitBatch { args, reply: tx },
            &ctx,
        );
        settle(&mut h);
        rx.try_recv().unwrap().unwrap();
    };
    let mut save = |checked: &[usize]| {
        batch(checked, serde_json::json!({ "action": "run_all" }));
        let items = serde_json::json!({ "action": "save_items", "items": ["n"] });
        batch(checked, items);
        let mut names: Vec<String> = std::fs::read_dir(&out)
            .unwrap()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    // The rows of a file, less the numbers.
    let rows = |name: &str| -> Vec<String> {
        let text = std::fs::read_to_string(out.join(name)).unwrap();
        let rows = text.lines().filter(|line| line.starts_with("  "));
        rows.map(|row| row.split_whitespace().next().unwrap().to_owned())
            .collect()
    };
    let (n, n_2, n_3) = (
        "save_items_n.txt",
        "save_items_2_n.txt",
        "save_items_3_n.txt",
    );
    assert_eq!(save(&[0]), [n]);
    assert_eq!(save(&[0, 1]), [n], "a group more");
    assert_eq!(rows(n), ["cu", "low"]);
    assert_eq!(save(&[1]), [n_2, n], "a group less");
    assert_eq!(
        (rows(n), rows(n_2)),
        (vec!["cu".into(), "low".into()], vec!["low".into()])
    );

    // 0.4.1 wrote no line that names the groups.
    let text = std::fs::read_to_string(out.join(n)).unwrap();
    let old: String = text
        .lines()
        .filter(|line| !line.starts_with("# group: "))
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(out.join(n), &old).unwrap();
    assert_eq!(save(&[0, 1]), [n_2, n], "a table of 0.4.1");
    assert_eq!(std::fs::read_to_string(out.join(n)).unwrap(), text);
    std::fs::write(out.join(n), old.replace("  cu ", "  ag ")).unwrap();
    std::fs::write(out.join(n_2), "notes\n").unwrap();
    assert_eq!(save(&[0, 1]), [n_2, n_3, n], "another table, and notes");
    assert_eq!(rows(n), ["ag", "low"]);
    assert_eq!(std::fs::read_to_string(out.join(n_2)).unwrap(), "notes\n");
    std::fs::remove_dir_all(dir).unwrap();
}

/// What the app replaces on disk, by the tools the MCP server offers.
mod output_files {
    use super::*;

    /// What a tool writes, for [`every_write_spares_what_is_not_its_own`].
    enum Writes {
        Nothing(&'static str),
        /// Files XAFSView names, by `run` on an app that `ready` prepared.
        Chosen {
            ready: Ready,
            run: ChosenRun,
            /// Files that carry no mark of what they are for: one is the run's own
            /// only when it is the same to the byte.
            unmarked: bool,
        },
        /// The one file its argument names, on an app with groups and a fit.
        Named(NamedRun),
    }
    type Ready = fn(&mut Harness<'static, XafsViewApp>, &std::path::Path);
    type ChosenRun =
        fn(&mut Harness<'static, XafsViewApp>, &std::path::Path) -> Result<String, String>;
    type NamedRun = fn(&mut Harness<'static, XafsViewApp>, &str) -> Result<String, String>;

    /// Every MCP tool. A tool left out fails the sweep by its name.
    fn writes(tool: &str) -> Writes {
        use crate::mcp::McpRequest as Ask;
        use serde_json::{from_value, json};
        use std::path::Path;
        type H = Harness<'static, XafsViewApp>;

        const SHOWS: Writes = Writes::Nothing("only shows or reports");
        const SETS: Writes = Writes::Nothing("only changes the session or a window's fields");
        const ADDS: Writes = Writes::Nothing("its groups are written by run_autobk");
        fn nothing(_: &mut H, _: &Path) {}
        fn chosen(ready: Ready, run: ChosenRun) -> Writes {
            Writes::Chosen {
                ready,
                run,
                unmarked: false,
            }
        }

        match tool {
            "load_data" => chosen(nothing, |h, dir| {
                for paths in [&["cu.dat"][..], &["low.dat", "high.dat"]] {
                    let paths = paths.iter().map(|name| dir.join(name)).collect();
                    ask(h, |reply| Ask::LoadData { paths, reply })?;
                }
                Ok(String::new())
            }),
            "open_data" => chosen(nothing, |h, dir| {
                let args =
                    json!({ "stage": [dir.join("cu.dat"), dir.join("low.dat")], "start": true });
                let args = from_value(args).unwrap();
                ask(h, |reply| Ask::OpenData { args, reply })
            }),
            "watcher" => chosen(
                |h, dir| load(h, &[dir.join("cu.dat")]),
                |h, dir| {
                    let scans = dir.join("scans");
                    let _ = std::fs::remove_dir_all(&scans);
                    std::fs::create_dir(&scans).unwrap();
                    let mut call = |args| {
                        let args = from_value(args).unwrap();
                        ask(h, |reply| Ask::Watcher { args, reply })
                    };
                    call(json!({
                        "action": "start", "dir": scans, "pattern": "*", "kind": "wildcard"
                    }))?;
                    for (scan, de) in [("scan.001", 0.5), ("scan.002", 1.0)] {
                        std::fs::write(scans.join(scan), shifted(de)).unwrap();
                        call(json!({ "action": "check" }))?;
                    }
                    call(json!({ "action": "stop" }))?;
                    settle(h);
                    Ok(String::new())
                },
            ),
            "run_autobk" => chosen(fitted, |h, _| ask(h, |reply| Ask::RunAutobk { reply })),
            "run_multi_autobk" => {
                chosen(fitted, |h, _| ask(h, |reply| Ask::RunMultiAutobk { reply }))
            }
            "run_fit" => chosen(fitted, |h, _| {
                let mode = Some("fit".to_owned());
                ask(h, |reply| Ask::RunFit { mode, reply })
            }),
            "feffit_batch" => chosen(fitted, |h, _| {
                for args in [
                    json!({ "action": "run_all" }),
                    json!({ "action": "save_chi" }),
                    json!({ "action": "save_items", "items": ["e0", "delr", "n", "reff+delr"] }),
                ] {
                    let args = from_value(args).unwrap();
                    ask(h, |reply| Ask::FeffitBatch { args, reply })?;
                }
                Ok(String::new())
            }),
            "run_feff" => Writes::Chosen {
                ready: |h, _| h.state_mut().feff_inp = CU_FEFF_INP.to_owned(),
                run: |h, _| {
                    let backend = Some("feff8l".to_owned());
                    ask(h, |reply| Ask::RunFeff { backend, reply })
                },
                unmarked: true,
            },
            "insitu_map" => Writes::Named(|h, path| {
                let args = from_value(json!({ "channel": "xanes", "save": path })).unwrap();
                ask(h, |reply| Ask::InsituMap { args, reply })
            }),
            "lcf" => Writes::Named(|h, path| {
                let labels = h.state().session.groups.iter().map(|g| &g.label);
                let labels: Vec<_> = labels.collect();
                let args = json!({ "target": labels[0], "standards": labels, "series": true, "save": path });
                let args = from_value(args).unwrap();
                ask(h, |reply| Ask::Lcf { args, reply })
            }),
            "group_values" => Writes::Named(|h, path| {
                let args = from_value(json!({ "groups": "all", "save": path })).unwrap();
                ask(h, |reply| Ask::GroupValues { args, reply })
            }),
            "peak_fit" => Writes::Named(|h, path| {
                let label = &h.state().session.groups[0].label;
                let args =
                    json!({ "group": label, "save": path, "lineshapes": [{ "shape": "atan" }] });
                let args = from_value(args).unwrap();
                ask(h, |reply| Ask::PeakFit { args, reply })
            }),
            "time_resolved" => Writes::Named(|h, path| {
                let scans = h.state().session.groups.iter();
                let scans: Vec<_> = scans.filter_map(|g| g.filename.clone()).collect();
                let args = from_value(json!({ "files": scans, "save": path })).unwrap();
                ask(h, |reply| Ask::TimeResolved { args, reply })
            }),
            "athena" => Writes::Named(|h, path| {
                let args = from_value(json!({ "action": "save", "path": path })).unwrap();
                ask(h, |reply| Ask::Athena { args, reply })
            }),
            "feffit_file" => Writes::Named(|h, path| {
                let args = from_value(json!({ "action": "save_result", "path": path })).unwrap();
                ask(h, |reply| Ask::FeffitFile { args, reply })
            }),
            "get_results" | "graph" | "screenshot" | "log" | "about" | "periodic_table"
            | "ion_chamber" | "powder" | "ke_convert" | "plot_sites" | "open_window"
            | "close_window" | "set_theme" | "set_tab" | "set_graph" | "set_zoom"
            | "feffit_graph" | "plot_data" | "xanes" | "mback" | "pca" | "wavelet" => SHOWS,
            "add_path" | "set_path" | "remove_paths" | "select_groups" | "remove_groups"
            | "data" | "set_params" | "deglitch" | "edit_mu" | "data_type" | "set_e0"
            | "theory" | "build_feff_inp" => SETS,
            "merge" | "align" | "difference" | "self_absorption" | "rebin" => ADDS,
            "folders" => Writes::Nothing("only makes the folders"),
            other => panic!("{other}: what does this tool write? Add it to `writes`"),
        }
    }

    pub(super) const CU_FEFF_INP: &str = "\
 TITLE small Cu
 EDGE      K
 S02       1.0
 CONTROL   1 1 1 1 1 1
 PRINT     1 0 0 0 0 3
 RMAX      3.0000
 EXCHANGE  0

 POTENTIALS
 *    ipot   Z   tag
        0   29   Cu
        1   29   Cu

 ATOMS
    0.00000    0.00000    0.00000    0   Cu        0.00000
    1.80500    1.80500    0.00000    1   Cu        2.55266
   -1.80500    1.80500    0.00000    1   Cu        2.55266
    1.80500   -1.80500    0.00000    1   Cu        2.55266
   -1.80500   -1.80500    0.00000    1   Cu        2.55266
 END
";

    /// Make an MCP request and step frames until its reply.
    pub(super) fn ask(
        h: &mut Harness<'static, XafsViewApp>,
        request: impl FnOnce(crate::mcp::TextReply) -> crate::mcp::McpRequest,
    ) -> Result<String, String> {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let ctx = h.ctx.clone();
        h.state_mut().handle_mcp_request(request(tx), &ctx);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            h.step();
            match rx.try_recv() {
                Ok(reply) => return reply,
                Err(e) => assert!(std::time::Instant::now() < deadline, "no reply: {e}"),
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Two scans loaded and checked, one under a label that is no file name, and
    /// a fit of both by one path.
    fn fitted(h: &mut Harness<'static, XafsViewApp>, dir: &std::path::Path) {
        load(h, &[dir.join("cu.dat"), dir.join("low.dat")]);
        let odd = "../low: 1/2".to_owned();
        h.state_mut().session.change(1, |g| g.label = odd);
        h.state_mut().session.selected = [0, 1].into();
        let feff = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../feffit/tests/data/feff0001.dat"
        );
        let path = serde_json::from_value(serde_json::json!({ "path": feff })).unwrap();
        h.state_mut().mcp_add_path(path).unwrap();
        let mode = Some("fit".to_owned());
        ask(h, |reply| crate::mcp::McpRequest::RunFit { mode, reply }).unwrap();
    }

    fn press_the_autobk_buttons(
        h: &mut Harness<'static, XafsViewApp>,
        _: &std::path::Path,
    ) -> Result<String, String> {
        h.state_mut().tab = Tab::Autobk;
        h.run();
        for button in ["Autobk Start", "Multiple AUTOBK"] {
            h.get_by_label(button).click();
            settle(h);
        }
        Ok(String::new())
    }

    /// Those of the Feffit tab and its batch window.
    fn press_the_feffit_buttons(
        h: &mut Harness<'static, XafsViewApp>,
        _: &std::path::Path,
    ) -> Result<String, String> {
        h.state_mut().tab = Tab::Feffit;
        h.run();
        h.get_by_label("Run").click();
        settle(h);
        let name = "feffit_batch".to_owned();
        ask(h, |reply| crate::mcp::McpRequest::OpenWindow {
            name,
            reply,
        })?;
        h.run();
        for button in [
            "Run all",
            "Save χ data+fit (all groups)",
            "Save items",
            "Save items to work folder",
        ] {
            h.get_by_label(button).click_accesskit();
            settle(h);
        }
        Ok(String::new())
    }

    fn files_under(
        dir: &std::path::Path,
    ) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        let mut folders = vec![dir.to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else {
                    files.insert(path.clone(), std::fs::read(path).unwrap());
                }
            }
        }
        files
    }

    /// An app whose output folders are those of `project`, once `ready` has
    /// prepared it with folders elsewhere.
    fn app_on(dir: &std::path::Path, project: &str, ready: Ready) -> Harness<'static, XafsViewApp> {
        let mut h = harness();
        let folders = |h: &mut Harness<'static, XafsViewApp>, project: &str| {
            let project = dir.join(project);
            let folders = &mut h.state_mut().session.folders;
            folders.autobk_dir = Some(project.join("Autobk"));
            folders.feffit_dir = Some(project.join("Feffit"));
            folders.atoms_dir = Some(project.join("Atoms"));
            folders.results_dir = Some(project.join("Results"));
        };
        folders(&mut h, "elsewhere");
        ready(&mut h, dir);
        folders(&mut h, project);
        h
    }

    const THEIRS: &[u8] = b"not XAFSView's\n";

    fn sweep_folder(tool: &str) -> std::path::PathBuf {
        let scans = [
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("high.dat", &shifted(2.0)),
        ];
        folder(&format!("sweep-{tool}"), &scans)
    }

    /// Each tool writes over the file it was given, and touches no other.
    fn sweep_named(tools: &[(String, NamedRun)]) {
        let dir = sweep_folder("named");
        let mut h = app_on(&dir, "project", fitted);
        for (tool, run) in tools {
            let target = dir.join("named.txt");
            std::fs::write(&target, THEIRS).unwrap();
            let mut before = files_under(&dir);
            if let Err(e) = run(&mut h, target.to_str().unwrap()) {
                panic!("{tool}: {e}");
            }
            settle(&mut h);
            let mut after = files_under(&dir);
            let (old, new) = (before.remove(&target), after.remove(&target));
            assert!(
                new.is_some() && new != old,
                "{tool} left the file it was given"
            );
            assert!(after == before, "{tool} touched another file");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn sweep_chosen(tool: &str, ready: Ready, run: ChosenRun, unmarked: bool) {
        let dir = sweep_folder(tool);
        let scans = || ["cu.dat", "low.dat", "high.dat"].map(|name| std::fs::read(dir.join(name)));
        let before = scans().map(Result::unwrap);
        let go = |project: &str| {
            let mut h = app_on(&dir, project, ready);
            run(&mut h, &dir).unwrap();
            settle(&mut h);
            files_under(&dir.join(project))
        };
        let alone = go("alone");
        assert!(!alone.is_empty(), "wrote nothing");
        for path in alone.keys() {
            let folder = path.parent().and_then(std::path::Path::parent);
            let name = path.file_name().unwrap().to_str().unwrap();
            let refused = |c: char| c.is_control() || r#"\<>:"|?*"#.contains(c);
            assert!(
                folder == Some(&dir.join("alone")) && !name.contains(refused),
                "{} is not a plain name in an output folder",
                path.display()
            );
        }

        // Beside files of others under every name it would take.
        let beside = |path: &std::path::PathBuf| {
            let name = path.strip_prefix(dir.join("alone")).unwrap();
            dir.join("shared").join(name)
        };
        let theirs: Vec<_> = alone.keys().map(beside).collect();
        for path in &theirs {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, THEIRS).unwrap();
        }
        let shared = go("shared");
        for path in &theirs {
            assert!(shared[path] == THEIRS, "replaced {}", path.display());
        }
        assert_eq!(shared.len(), 2 * alone.len(), "{:?}", shared.keys());

        // Again: over its own files, and over no other's.
        for (path, text) in &shared {
            if text != THEIRS && !unmarked {
                std::fs::write(path, [text, &b"# stale\n"[..]].concat()).unwrap();
            }
        }
        let again = go("shared");
        assert!(again.keys().eq(shared.keys()), "{:?}", again.keys());
        for (path, text) in &again {
            assert!(*text == shared[path], "left {}", path.display());
        }

        // With its own files read back in as groups.
        let mut h = app_on(&dir, "alone", ready);
        for path in alone.keys() {
            let paths = vec![path.clone()];
            let _ = ask(&mut h, |reply| crate::mcp::McpRequest::LoadData {
                paths,
                reply,
            });
        }
        let groups = &h.state().session.groups;
        let all = (0..groups.len()).collect();
        let from = groups.iter().filter_map(|g| g.filename.clone());
        let read: Vec<_> = from.filter(|path| alone.contains_key(path)).collect();
        assert!(!read.is_empty(), "none of its files is a scan");
        h.state_mut().session.selected = all;
        let _ = run(&mut h, &dir);
        settle(&mut h);
        let now = files_under(&dir.join("alone"));
        for path in &read {
            let name = path.display();
            assert!(now[path] == alone[path], "replaced {name}, read in");
        }
        assert!(scans().map(Result::unwrap) == before, "replaced a scan");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Under a name of its own choosing the app replaces no file but one it wrote for
    /// the same thing; under a name the user gave, that file alone. The tools are the
    /// ones the MCP server offers.
    #[test]
    fn every_write_spares_what_is_not_its_own() {
        let mut chosen: Vec<(String, Ready, ChosenRun, bool)> = vec![
            (
                "autobk_buttons".to_owned(),
                fitted,
                press_the_autobk_buttons,
                false,
            ),
            (
                "feffit_buttons".to_owned(),
                fitted,
                press_the_feffit_buttons,
                false,
            ),
        ];
        let mut named = Vec::new();
        for tool in crate::mcp::XafsMcp::tool_router().list_all() {
            let name = tool.name.into_owned();
            match writes(&name) {
                Writes::Nothing(why) => {
                    let args = tool.input_schema.get("properties");
                    let saves = args.is_some_and(|args| args.get("save").is_some());
                    assert!(!saves, "{name} {why}, yet it takes `save`");
                }
                Writes::Chosen {
                    ready,
                    run,
                    unmarked,
                } => chosen.push((name, ready, run, unmarked)),
                Writes::Named(run) => named.push((name, run)),
            }
        }
        let failed: Vec<String> = std::thread::scope(|scope| {
            let mut runs = vec![("named".to_owned(), scope.spawn(|| sweep_named(&named)))];
            for (tool, ready, run, unmarked) in chosen {
                let thread = std::thread::Builder::new().name(tool.clone());
                let name = tool.clone();
                let sweep = move || sweep_chosen(&name, ready, run, unmarked);
                runs.push((tool, thread.spawn_scoped(scope, sweep).unwrap()));
            }
            runs.into_iter()
                .filter_map(|(tool, run)| run.join().is_err().then_some(tool))
                .collect()
        });
        assert!(failed.is_empty(), "{failed:?} failed, as told above");
    }

    /// A label or a scan's name makes one plain file name, which every system takes,
    /// in the output folder; two that make the same one keep files of their own. A
    /// typed name that is no file name is refused before the run.
    #[test]
    fn a_label_makes_one_plain_file_name() {
        let dir = folder("plainname", &[("10:30.dat", CU_XMU)]);
        let out = dir.join("project/out");
        let mut h = harness();
        load(&mut h, &[dir.join("10:30.dat")]);
        let loaded = files_under(&dir);
        assert!(loaded.contains_key(&dir.join("10_30.xmu")));
        let app = h.state_mut();
        app.session.folders.autobk_dir = Some(out.clone());
        let cu = app.session.groups[0].clone();
        app.remove_group(0);
        let names = [
            ("a/b", "a_b"),
            ("A:B", "A_B_2"),
            ("..", "chi"),
            ("../../up", ".._.._up"),
            ("/abs/x", "_abs_x"),
            (r"C:\x", "C__x"),
            ("nul.1", "_nul.1"),
            ("COM1", "_COM1"),
            ("COMMON", "COMMON"),
            ("tab\tnul\0", "tab_nul_"),
            (r#"<1*2>|"?"#, "_1_2____"),
            ("Cu foil 300 K. ", "Cu foil 300 K"),
            ("\u{b5}-XANES", "\u{b5}-XANES"),
            ("\u{3bc}-XANES", "\u{3bc}-XANES_2"),
        ];
        for (label, _) in names {
            let mut g = cu.clone();
            g.label = label.to_owned();
            app.session.add_group(g);
        }
        let mut want: Vec<_> = names
            .iter()
            .flat_map(|(_, stem)| {
                ["e.bkg", "k.bkg", "k.chi", "r.chi"].map(|s| out.join(format!("{stem}{s}")))
            })
            .chain(loaded.into_keys())
            .collect();
        want.sort();
        for run in ["first", "second"] {
            let ran = ask(&mut h, |reply| crate::mcp::McpRequest::RunMultiAutobk {
                reply,
            });
            ran.expect(run);
            let files: Vec<_> = files_under(&dir).into_keys().collect();
            assert_eq!(files, want, "{run}");
        }

        let before = files_under(&dir);
        h.state_mut().session.current = Some(1);
        h.state_mut().session.selected = [1].into();
        click(&mut h, "Autobk");
        let field = h.get_by_label("Output file");
        assert_eq!(field.accesskit_node().value().unwrap(), "A_B_2.chi");
        for (typed, whole) in [("/x", "A_B_2.chi/x"), ("\\y.chi", r"A_B_2.chi/x\y.chi")] {
            h.get_by_label("Output file").click();
            h.run();
            h.get_by_label("Output file").type_text(typed);
            h.run();
            let ran = ask(&mut h, |reply| crate::mcp::McpRequest::RunAutobk { reply });
            let plain = whole.replace(['/', '\\'], "_");
            let told =
                format!("Output file: \"{whole}\" is not a file name; \"{plain}\" would be one");
            assert_eq!(ran, Err(told));
        }
        assert!(files_under(&dir) == before, "a refused name");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A FEFF run counts only its own path files, another input's run goes to a
    /// folder beside the first's, and a run that fails leaves the Atoms folder as it
    /// was and says where its own files are.
    #[test]
    fn a_feff_run_spares_the_atoms_folders_files() {
        let dir = folder("feffrun", &[("feff0009.dat", "a path of the user's\n")]);
        let mut h = harness();
        h.state_mut().session.folders.atoms_dir = Some(dir.clone());
        h.state_mut().tab = Tab::Feff;
        let mut run = |inp: String| {
            h.state_mut().feff_inp = inp;
            let backend = Some("feff8l".to_owned());
            ask(&mut h, |reply| crate::mcp::McpRequest::RunFeff {
                backend,
                reply,
            })
        };
        let ran_in = |folder: &std::path::Path| {
            Ok(format!(
                "Ran OK in {} — 1 feffNNNN.dat: feff0001.dat",
                folder.display()
            ))
        };
        let at = |scale: &str| CU_FEFF_INP.replace("S02       1.0", &format!("S02       {scale}"));
        assert_eq!(run(at("1.0")), ran_in(&dir));
        let first = files_under(&dir);
        assert_eq!(run(at("0.9")), ran_in(&dir.join("feff_2")));
        assert_eq!(run(at("0.8")), ran_in(&dir.join("feff_3")));
        assert_eq!(run(at("0.9")), ran_in(&dir.join("feff_2")), "again");
        let now = files_under(&dir);
        for (path, text) in &first {
            assert!(now[path] == *text, "replaced {}", path.display());
        }

        let e = run("TITLE no atoms\nEND\n".to_owned()).unwrap_err();
        assert!(files_under(&dir) == now, "a failed run");
        let none = view_path(&mut h).unwrap_err();
        assert!(none.starts_with("no path files"), "{none}");
        let kept = e
            .split_once("(its files are in ")
            .and_then(|(_, kept)| kept.strip_suffix(')'));
        let kept = std::path::Path::new(kept.expect(&e));
        assert!(kept.join("feff.inp").is_file(), "{e}");
        std::fs::remove_dir_all(kept).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn view_path(h: &mut Harness<'static, XafsViewApp>) -> Result<String, String> {
        let args = serde_json::from_value(serde_json::json!({"view_path": true})).unwrap();
        ask(h, |reply| crate::mcp::McpRequest::PlotSites { args, reply })
    }

    /// Plot Sites shows the paths of the run made last, also where that run's files
    /// took the place of files of the same names that were removed.
    #[test]
    fn view_path_shows_the_run_made_last() {
        let dir = folder("viewpath", &[]);
        let mut h = harness();
        h.state_mut().session.folders.atoms_dir = Some(dir.clone());
        let near = CU_FEFF_INP.to_owned();
        let far = near.replace("1.80500", "1.90500");
        for (inp, reff) in [(near, "reff = 2.553 Å"), (far, "reff = 2.694 Å")] {
            for file in files_under(&dir).into_keys() {
                std::fs::remove_file(file).unwrap();
            }
            h.state_mut().feff_inp = inp;
            let backend = Some("feff8l".to_owned());
            let ran = ask(&mut h, |reply| crate::mcp::McpRequest::RunFeff {
                backend,
                reply,
            });
            let ran_in_place = format!("Ran OK in {} — 1 ", dir.display());
            assert!(ran.as_ref().unwrap().starts_with(&ran_in_place), "{ran:?}");
            let sites = view_path(&mut h).unwrap();
            assert!(sites.contains(reff), "{reff}: {sites}");
            let name = "plot_sites".to_owned();
            ask(&mut h, |reply| crate::mcp::McpRequest::CloseWindow {
                name,
                reply,
            })
            .unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A path file of the FEFF run that does not read is named, on screen too,
    /// and the paths after it keep their numbers.
    #[test]
    fn a_path_that_does_not_read_keeps_its_number() {
        let dir = folder("pathgap", &[]);
        let mut h = harness();
        let app = h.state_mut();
        app.session.folders.atoms_dir = Some(dir.clone());
        app.feff_inp = CU_FEFF_INP
            .replace("-1.80500    1.80500", "-1.90500    1.90500")
            .replace("1.80500   -1.80500", "2.00000   -2.00000");
        let run = |h: &mut Harness<'static, XafsViewApp>| {
            for file in files_under(&dir).into_keys() {
                std::fs::remove_file(file).unwrap();
            }
            let backend = Some("feff8l".to_owned());
            ask(h, |reply| crate::mcp::McpRequest::RunFeff {
                backend,
                reply,
            })
            .unwrap();
        };
        let view = |h: &mut Harness<'static, XafsViewApp>, path: usize| {
            let args = json!({"view_path": true, "path_idx": path});
            let args = serde_json::from_value(args).unwrap();
            ask(h, |reply| crate::mcp::McpRequest::PlotSites { args, reply }).unwrap()
        };
        run(&mut h);
        let whole = view(&mut h, 2);
        let (_, third) = whole.split_once("path # = 2\n").unwrap();
        assert!(third.contains("reff = 2.828 Å"), "{whole}");

        let name = "plot_sites".to_owned();
        ask(&mut h, |reply| crate::mcp::McpRequest::CloseWindow {
            name,
            reply,
        })
        .unwrap();
        run(&mut h);
        let second = dir.join("feff0002.dat");
        std::fs::write(&second, "cut short\n").unwrap();
        let line = format!("path # 1 could not be read: {}: ", second.display());
        let said = view(&mut h, 2);
        let (before, after) = said.split_once("path # = 2\n").unwrap();
        assert!(before.contains("paths: 3; "), "{said}");
        let (unread, path) = after.split_once('\n').unwrap();
        assert!(unread.contains(&line), "{said}");
        assert_eq!(path, third);
        h.run();
        h.get_by_label_contains(&line);
        let said = view(&mut h, 1);
        assert!(!said.contains("reff = "), "{said}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What became of a file is told: nothing drops the error of its read or write.
    #[test]
    fn no_file_error_is_dropped() {
        let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut dropped = Vec::new();
        for path in files_under(src.as_ref()).into_keys() {
            if path.ends_with("app/ui_tests.rs") {
                continue;
            }
            for (i, line) in outputs::code_of(&path).lines().enumerate() {
                let of_a_file = ["write_named(", "read_to_string"];
                let of_a_file = of_a_file.iter().any(|call| line.contains(call));
                if of_a_file && (line.contains("let _ = ") || line.contains(".ok()")) {
                    dropped.push(format!("{}:{}: {line}", path.display(), i + 1));
                }
            }
        }
        assert!(dropped.is_empty(), "{dropped:#?}");
    }

    /// Naming a group's files reads the ones in its way, not those of every group
    /// in the session.
    #[cfg(target_os = "linux")]
    #[test]
    fn naming_one_groups_files_reads_no_others() {
        let dir = folder("manygroups", &[("cu.dat", CU_XMU)]);
        let mut h = harness();
        load(&mut h, &[dir.join("cu.dat")]);
        let app = h.state_mut();
        app.session.folders.autobk_dir = Some(dir.join("out"));
        let cu = app.session.groups[0].clone();
        app.remove_group(0);
        for i in 0..60 {
            let mut g = cu.clone();
            g.label = if i < 30 {
                format!("cu_{i}")
            } else {
                "same".to_owned()
            };
            g.filename = Some(dir.join(format!("{i}.dat")));
            app.session.add_group(g);
        }
        // Of this thread, the only one that names files.
        let reads = || -> u64 {
            let io = std::fs::read_to_string("/proc/thread-self/io").unwrap();
            let reads = io.lines().find_map(|line| line.strip_prefix("syscr: "));
            reads.unwrap().parse().unwrap()
        };
        let mut reads_to_save = || {
            let before = reads();
            let ran = ask(&mut h, |reply| crate::mcp::McpRequest::RunMultiAutobk {
                reply,
            });
            ran.unwrap();
            reads() - before
        };
        reads_to_save();
        let files = 60 * 4;
        let again = reads_to_save();
        assert!(again < 8 * files, "{again} reads to save {files} files");

        click(&mut h, "Autobk");
        for (current, name) in [(3, "cu_3"), (17, "cu_17"), (45, "same_16"), (59, "same_30")] {
            h.state_mut().session.current = Some(current);
            let before = reads();
            h.run();
            let shown = reads() - before;
            let field = h.get_by_label("Output file").accesskit_node().value();
            assert_eq!(field, Some(format!("{name}.chi")));
            assert!(shown < 40, "{shown} reads to show {name}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Ask a tool for a new group and return its label.
    fn make(h: &mut Harness<'static, XafsViewApp>, tool: &str, args: serde_json::Value) -> String {
        use crate::mcp::McpRequest as Ask;
        use serde_json::from_value;
        let before = h.state().session.groups.len();
        let made = match tool {
            "merge" => {
                let args = from_value(args).unwrap();
                ask(h, |reply| Ask::Merge { args, reply })
            }
            "rebin" => {
                let args = from_value(args).unwrap();
                ask(h, |reply| Ask::Rebin { args, reply })
            }
            "difference" => {
                let args = from_value(args).unwrap();
                ask(h, |reply| Ask::Difference { args, reply })
            }
            "self_absorption" => {
                let args = from_value(args).unwrap();
                ask(h, |reply| Ask::SelfAbs { args, reply })
            }
            other => panic!("{other} makes no group"),
        };
        made.expect(tool);
        settle(h);
        let groups = &h.state().session.groups;
        assert_eq!(groups.len(), before + 1, "{tool}");
        groups[before].label.clone()
    }

    /// The files of a group a tool made name the tool and the groups it was made
    /// of, as they were called then.
    #[test]
    fn a_made_groups_files_say_what_it_was_made_of() {
        use serde_json::json;
        let dir = sweep_folder("madeof");
        let mut h = app_on(&dir, "project", |h, dir| {
            load(h, &[dir.join("cu.dat"), dir.join("low.dat")]);
            let foil = "low\tfoil".to_owned();
            h.state_mut().session.change(1, |g| g.label = foil);
        });
        let made = [
            ("merge", json!({ "groups": ["cu", "low\tfoil"] })),
            ("rebin", json!({ "group": "cu", "make_group": true })),
            (
                "self_absorption",
                json!({ "algorithm": "fluo", "group": "cu", "formula": "CuO", "make_group": true }),
            ),
            (
                "difference",
                json!({ "standard": "cu", "data": "low\tfoil", "make_group": true }),
            ),
        ]
        .map(|(tool, args)| make(&mut h, tool, args));
        let app = h.state_mut();
        app.session.change(0, |g| g.label = "renamed".to_owned());
        app.session.selected = (2..6).collect();
        ask(&mut h, |reply| crate::mcp::McpRequest::RunMultiAutobk {
            reply,
        })
        .unwrap();
        let mut told: Vec<_> = made[..3]
            .iter()
            .map(|label| {
                let file = dir.join(format!("project/Autobk/{label}k.chi"));
                let text = std::fs::read_to_string(file).unwrap();
                text.lines().nth(1).unwrap().to_owned()
            })
            .collect();
        // It has no χ(k) to write.
        let difference = crate::chi_io::source_of(&h.state().session.groups[5]);
        told.push(format!("# chi: from {difference}"));
        assert_eq!(
            told,
            [
                r"# chi: from merge of cu, low\tfoil",
                "# chi: from rebin of cu",
                "# chi: from self-absorption correction of cu",
                r"# chi: from difference spectrum of low\tfoil, cu",
            ]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Within a session the files of a group without a source file are its own,
    /// whatever was done to it since; those of another, though made alike, in this
    /// session or an earlier one, and a file put in their place are not.
    #[test]
    fn a_made_groups_files_are_replaced_for_that_group_alone() {
        use serde_json::{from_value, json};
        type H = Harness<'static, XafsViewApp>;
        let dir = sweep_folder("madegroup");
        let session = || {
            let mut h = app_on(&dir, "project", |h, dir| {
                load(h, &[dir.join("cu.dat"), dir.join("low.dat")]);
            });
            h.state_mut().tab = Tab::Autobk;
            h
        };
        let merge = |h: &mut H| make(h, "merge", json!({ "groups": ["cu", "low"] }));
        let out = dir.join("project/Autobk");
        let shown = |h: &mut H, i: usize| {
            let session = &mut h.state_mut().session;
            session.current = Some(i);
            session.selected = [i].into();
            h.run();
            let field = h.get_by_label("Output file").accesskit_node().value();
            field.unwrap().strip_suffix(".chi").unwrap().to_owned()
        };
        // The stem its files go to, which the Output file field shows then.
        let save = |h: &mut H, i: usize| {
            shown(h, i);
            let mut old = files_under(&dir);
            ask(h, |reply| crate::mcp::McpRequest::RunAutobk { reply }).unwrap();
            let mut now = files_under(&dir);
            let stem = shown(h, i);
            for suffix in ["k.chi", "r.chi", "e.bkg", "k.bkg"] {
                let path = out.join(format!("{stem}{suffix}"));
                old.remove(&path);
                assert!(now.remove(&path).is_some(), "{}", path.display());
            }
            assert!(now == old, "{stem}: another file changed");
            stem
        };
        let mut h = session();
        let name = merge(&mut h);
        let numbered = |n: u32| format!("{name}_{n}");
        assert_eq!(save(&mut h, 2), name);
        assert_eq!(save(&mut h, 2), name, "again");

        let edit = |h: &mut H, args| {
            let args = from_value(args).unwrap();
            ask(h, |reply| crate::mcp::McpRequest::EditMu { args, reply }).unwrap();
        };
        edit(&mut h, json!({ "action": "trim", "lo": 8900, "hi": 9700 }));
        assert_eq!(save(&mut h, 2), name, "edited");
        edit(&mut h, json!({ "action": "undo" }));
        assert_eq!(save(&mut h, 2), name, "undone");
        let args = json!({ "standard": "cu", "data": [&name] });
        let args = from_value(args).unwrap();
        ask(&mut h, |reply| crate::mcp::McpRequest::Align {
            args,
            reply,
        })
        .unwrap();
        assert_eq!(save(&mut h, 2), name, "aligned");

        let call = |h: &mut H, i, label: &str| {
            h.state_mut()
                .session
                .change(i, |g| g.label = label.to_owned());
        };
        call(&mut h, 2, "other");
        assert_eq!(save(&mut h, 2), "other");
        assert_eq!(merge(&mut h), name);
        assert_eq!(save(&mut h, 3), numbered(2), "made alike");
        call(&mut h, 2, &name);
        assert_eq!(save(&mut h, 2), name, "called that again");
        assert_eq!(save(&mut h, 3), numbered(2));

        h.state_mut().remove_group(2);
        assert_eq!(save(&mut h, 2), numbered(2), "the first is removed");
        let app = h.state_mut();
        let second = app.session.groups[2].clone();
        app.remove_group(2);
        app.session.add_group(second);
        assert_eq!(shown(&mut h, 2), numbered(3), "made again");
        assert_eq!(save(&mut h, 2), numbered(3), "made again");

        let own = out.join(format!("{}k.chi", numbered(3)));
        std::fs::copy(out.join(format!("{}k.chi", numbered(2))), &own).unwrap();
        assert_eq!(save(&mut h, 2), numbered(3), "a file like its own");
        std::fs::write(&own, THEIRS).unwrap();
        assert_eq!(save(&mut h, 2), numbered(4), "another file in its place");
        std::fs::remove_file(&own).unwrap();
        assert_eq!(save(&mut h, 2), numbered(3), "and gone again");

        let typed = |h: &mut H, i: usize, text: &str| {
            assert_ne!(shown(h, i), text);
            h.get_by_label("Output file").focus();
            h.run();
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.get_by_label("Output file").type_text(text);
            h.run();
            let field = h.get_by_label("Output file").accesskit_node().value();
            assert_eq!(field.as_deref(), Some(text));
            ask(h, |reply| crate::mcp::McpRequest::RunAutobk { reply }).unwrap();
            // The name goes once another group is on screen.
            shown(h, 0);
        };
        typed(&mut h, 2, &name);
        assert_eq!(save(&mut h, 2), name, "written over by hand");
        call(&mut h, 2, "other");
        assert_eq!(merge(&mut h), name);
        call(&mut h, 2, &name);
        typed(&mut h, 3, &name);
        assert_eq!(save(&mut h, 2), numbered(3), "and for the other");
        assert_eq!(save(&mut h, 3), name);

        let mut h = session();
        assert_eq!(merge(&mut h), name);
        assert_eq!(save(&mut h, 2), numbered(5), "another session");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// So does a Save Items table with a row of such a group.
    #[test]
    fn a_table_is_replaced_for_the_made_groups_it_has() {
        use crate::mcp::McpRequest as Ask;
        use serde_json::{from_value, json};
        type H = Harness<'static, XafsViewApp>;
        let dir = sweep_folder("madetable");
        let mut h = app_on(&dir, "project", fitted);
        // The last group, made of the first two.
        let merge = |h: &mut H| {
            let labels = h.state().session.groups.iter().take(2);
            let labels: Vec<_> = labels.map(|g| g.label.clone()).collect();
            make(h, "merge", json!({ "groups": labels }));
            let made = h.state().session.groups.len() - 1;
            h.state_mut().session.selected = [made].into();
            ask(h, |reply| Ask::RunAutobk { reply }).unwrap();
        };
        // The one table that a save of the groups checked wrote.
        let save = |h: &mut H, checked: &[usize]| {
            let tables = || {
                let mut tables = files_under(&dir);
                tables.retain(|path, _| path.to_str().unwrap().ends_with("_n.txt"));
                tables
            };
            for (path, mut text) in tables() {
                text.extend(b"# an earlier save\n");
                std::fs::write(path, text).unwrap();
            }
            let before = tables();
            h.state_mut().session.selected = checked.iter().copied().collect();
            for args in [
                json!({ "action": "run_all" }),
                json!({ "action": "save_items", "items": ["n"] }),
            ] {
                let args = from_value(args).unwrap();
                ask(h, |reply| Ask::FeffitBatch { args, reply }).unwrap();
            }
            let mut written = tables();
            written.retain(|path, text| before.get(path) != Some(text));
            let names = written.keys().map(|path| path.file_name().unwrap());
            names.collect::<Vec<_>>().join(" ".as_ref())
        };
        merge(&mut h);
        assert_eq!(save(&mut h, &[0]), "save_items_n.txt");
        assert_eq!(save(&mut h, &[0, 2]), "save_items_n.txt", "a merge more");
        assert_eq!(save(&mut h, &[0, 2]), "save_items_n.txt", "again");
        assert_eq!(save(&mut h, &[0]), "save_items_2_n.txt", "a merge less");
        h.state_mut().remove_group(2);
        merge(&mut h);
        assert_eq!(save(&mut h, &[0, 2]), "save_items_2_n.txt", "made again");
        assert_eq!(save(&mut h, &[0, 2]), "save_items_2_n.txt", "again");
        assert_eq!(save(&mut h, &[2]), "save_items_3_n.txt", "alone");

        let mut h = app_on(&dir, "project", fitted);
        merge(&mut h);
        assert_eq!(
            save(&mut h, &[0, 2]),
            "save_items_4_n.txt",
            "another session"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A row of a saved table has the columns its header names, whatever the
    /// size of the numbers in it.
    #[test]
    fn a_saved_tables_columns_stay_apart() {
        use crate::mcp::McpRequest as Ask;
        use serde_json::{from_value, json};
        let dir = sweep_folder("columns");
        let mut h = app_on(&dir, "project", |h, dir| {
            load(h, &[dir.join("cu.dat")]);
            let label = "cu_foil_300K_scan_1".to_owned();
            h.state_mut().session.change(0, |g| g.label = label);
            h.state_mut().session.selected = [0].into();
            let feff = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../feffit/tests/data/feff0001.dat"
            );
            let path = json!({ "path": feff, "degen": "2.5e10" });
            h.state_mut()
                .mcp_add_path(from_value(path).unwrap())
                .unwrap();
            let mode = Some("fit".to_owned());
            ask(h, |reply| Ask::RunFit { mode, reply }).unwrap();
        });
        for args in [
            json!({ "action": "run_all" }),
            json!({ "action": "save_items", "items": ["n"] }),
        ] {
            let args = from_value(args).unwrap();
            ask(&mut h, |reply| Ask::FeffitBatch { args, reply }).unwrap();
        }

        let taken = |year: &str| format!("Date and Time : {year}-03-11 10:00:00 ~ 11:00:00\t\n");
        let scans = [("a.000", "2026"), ("b.000", "20260311")].map(|(name, year)| {
            let path = dir.join(name);
            std::fs::write(&path, taken(year)).unwrap();
            path
        });
        let args = json!({ "files": scans, "save": dir.join("times.txt") });
        let args = from_value(args).unwrap();
        ask(&mut h, |reply| Ask::TimeResolved { args, reply }).unwrap();

        for (table, value) in [("save_items_n.txt", 2.5e10), ("times.txt", 1.0)] {
            let files = files_under(&dir);
            let (_, text) = files
                .iter()
                .find(|(path, _)| path.ends_with(table))
                .unwrap();
            let text = String::from_utf8(text.clone()).unwrap();
            let lines = text
                .lines()
                .map(|l| l.split_whitespace().collect::<Vec<_>>());
            let (comments, rows): (Vec<_>, Vec<_>) = lines.partition(|l| l[0] == "#");
            let columns = comments.last().unwrap().len() - 1;
            assert!(!rows.is_empty(), "{text}");
            for row in &rows {
                assert_eq!(row.len(), columns, "{text}");
            }
            let numbers = rows.iter().flatten().filter_map(|v| v.parse::<f64>().ok());
            assert!(numbers.into_iter().any(|v| v == value), "{text}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Line breaks and tabs of a label, a group's source or a scan's name break no
    /// line and no column of what is written for it, and a second run knows its files.
    #[test]
    fn a_label_stays_in_its_line_of_every_file() {
        let rough = "a\nb\tc\r1\u{2028}2";
        let plain = rough.escape_default().to_string().replace('\\', "-");
        let written = |label: &str| {
            let dir = sweep_folder(&format!("oneline{}", label.len()));
            let results = dir.join("project/named");
            std::fs::create_dir_all(&results).unwrap();
            // Windows has no such names.
            let name = if cfg!(unix) { label } else { "cu" };
            let scan = dir.join(format!("project/{name}.dat"));
            std::fs::write(&scan, CU_XMU).unwrap();
            let ready = |project: &str, ready: Ready| {
                let mut h = app_on(&dir, project, ready);
                h.state_mut().session.change(0, |g| {
                    g.label = label.to_owned();
                    g.filename = Some(scan.clone());
                    g.source_header = vec![format!("key\t{}", label.replace('\t', r"\t"))];
                });
                h
            };
            let mut fitted = ready("project", fitted);
            for tool in crate::mcp::XafsMcp::tool_router().list_all() {
                match writes(&tool.name) {
                    Writes::Nothing(_) => {}
                    Writes::Named(run) => {
                        let path = results.join(&*tool.name);
                        run(&mut fitted, path.to_str().unwrap()).unwrap();
                    }
                    Writes::Chosen {
                        ready: prepare,
                        run,
                        ..
                    } => {
                        let project = format!("project/{}", tool.name);
                        let mut h = ready(&project, prepare);
                        if h.state().session.groups.is_empty() {
                            continue;
                        }
                        for _ in ["first", "again"] {
                            run(&mut h, &dir).unwrap();
                            settle(&mut h);
                        }
                    }
                }
            }
            for _ in ["first", "again"] {
                load(&mut harness(), std::slice::from_ref(&scan));
            }
            // An Athena project quotes its strings as Perl does.
            std::fs::remove_file(results.join("athena")).unwrap();
            let files = files_under(&dir.join("project"));
            std::fs::remove_dir_all(&dir).unwrap();
            let text = |bytes: Vec<u8>| {
                let text = String::from_utf8(bytes).unwrap();
                let text = text.replace(dir.to_str().unwrap(), "");
                text.replace('\\', "-")
            };
            let files = files.into_iter().map(|(path, file)| (path, text(file)));
            files.collect::<Vec<_>>()
        };
        let (of_plain, of_rough) = std::thread::scope(|scope| {
            let of_plain = scope.spawn(|| written(&plain));
            let of_rough = written(rough);
            (of_plain.join().unwrap(), of_rough)
        });
        let names = |files: &[(std::path::PathBuf, String)]| -> Vec<_> {
            files.iter().map(|(path, _)| path.clone()).collect()
        };
        let (names, plain_names) = (names(&of_rough), names(&of_plain));
        assert_eq!(
            names.len(),
            plain_names.len(),
            "{names:#?} {plain_names:#?}"
        );
        for ((path, rough), (_, plain)) in of_rough.iter().zip(&of_plain) {
            for (rough, plain) in rough.lines().zip(plain.lines()) {
                assert_eq!(rough, plain, "{}", path.display());
            }
            assert!(rough == plain, "{}", path.display());
        }
        let tell = of_plain.iter().filter(|(_, text)| text.contains(&plain));
        assert!(tell.count() > 20, "few files tell the label");
    }

    /// A path file that is there but is none, or cannot be read, is not one that is
    /// missing, and opening it is an error that leaves the others loaded.
    #[test]
    fn a_file_that_holds_no_path_is_told_from_a_missing_one() {
        let dir = folder(
            "nopath",
            &[("feff0007.dat", "a note\n"), ("feff0008.dat", "")],
        );
        let path_file = include_str!("../../../feffit/tests/data/feff0001.dat");
        std::fs::write(dir.join("feff0001.dat"), path_file).unwrap();
        let table = path_file
            .lines()
            .position(|line| line.contains("real[p]@#"));
        let head: Vec<&str> = path_file.lines().take(table.unwrap() + 2).collect();
        std::fs::write(dir.join("feff0006.dat"), head.join("\n")).unwrap();
        std::fs::create_dir(dir.join("feff0009.dat")).unwrap();
        let mut h = harness();
        h.state_mut().session.folders.atoms_dir = Some(dir.join("Atoms"));
        let mut import = |numbers: &[u32]| {
            let inp: String = (numbers.iter())
                .map(|n| format!("path {n} feff{n:04}.dat\n"))
                .collect();
            std::fs::write(dir.join("fit.inp"), inp).unwrap();
            let args = serde_json::json!({ "action": "load_inp", "path": dir.join("fit.inp") });
            let args = serde_json::from_value(args).unwrap();
            ask(&mut h, |reply| crate::mcp::McpRequest::FeffitFile {
                args,
                reply,
            })
        };
        let folder = std::fs::read(dir.join("feff0009.dat")).unwrap_err();
        let lacks = |n: u32| {
            let part = match n {
                6 => "table of amplitudes and phases over a rising k",
                _ => "line of its legs, degeneracy and half length",
            };
            format!("not a whole FEFF path, it has no {part}")
        };
        let file = |n: u32| dir.join(format!("feff{n:04}.dat")).display().to_string();
        let why = |n: u32| match n {
            3 => "feff path file not found".to_owned(),
            9 => format!("feff path file not read: {}: {folder}", file(9)),
            _ => format!("feff path file not read: {}: {}", file(n), lacks(n)),
        };
        for others in [&[3][..], &[6], &[7], &[8], &[9], &[3, 7, 8, 9]] {
            let (n, all) = (others.len(), [&[1], others].concat());
            let mut said = format!(
                "Loaded inp: 0 variable(s), 1/{} path(s) ({n} file(s) not loaded).",
                all.len()
            );
            for &n in others {
                said.push_str(&format!("\npath {n}, feff{n:04}.dat: {}", why(n)));
            }
            assert_eq!(import(&all), Err(said));
        }

        let path = serde_json::json!({ "path": dir.join("feff0007.dat") });
        let path = serde_json::from_value(path).unwrap();
        let told = format!("Path load failed: {}: {}", file(7), lacks(7));
        assert_eq!(h.state_mut().mcp_add_path(path), Err(told));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A name typed into Output file loses the ending of the files it is for, and
    /// nothing else: scans numbered after a dot go to files of their own.
    #[test]
    fn a_typed_name_keeps_all_but_the_files_own_ending() {
        let dir = sweep_folder("typed");
        let mut h = app_on(&dir, "project", |h, dir| {
            load(h, &[dir.join("cu.dat")]);
        });
        let out = dir.join("project/Autobk");
        click(&mut h, "Autobk");
        for (typed, stem) in [
            ("scan.001", Some("scan.001")),
            ("scan.002", Some("scan.002")),
            ("scan.003.chi", Some("scan.003")),
            ("Cu 1.5 GPa", Some("Cu 1.5 GPa")),
            ("a.CHI", Some("a")),
            ("b.bkg", Some("b")),
            ("c.chi.chi", Some("c.chi")),
            ("Zink.chi", Some("Zink")),
            ("d", Some("d")),
            (".chi", None),
        ] {
            let _ = std::fs::remove_dir_all(&out);
            std::fs::create_dir_all(&out).unwrap();
            h.get_by_label("Output file").click();
            h.run();
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.get_by_label("Output file").type_text(typed);
            h.run();
            let ran = ask(&mut h, |reply| crate::mcp::McpRequest::RunAutobk { reply });
            let files = files_under(&out).into_keys();
            let files: Vec<_> = files
                .map(|p| p.strip_prefix(&out).unwrap().to_owned())
                .collect();
            match stem {
                Some(stem) => {
                    let of = ["e.bkg", "k.bkg", "k.chi", "r.chi"].map(|s| format!("{stem}{s}"));
                    assert_eq!(files, of.map(std::path::PathBuf::from), "{typed}");
                    ran.expect(typed);
                }
                None => {
                    let told = format!("Output file: \"{typed}\" is not a file name");
                    assert_eq!((ran, files.len()), (Err(told), 0));
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A number of a fit that is too small for the decimals of its text is told by
    /// its digits, a given one by all of them. The others keep the decimals.
    #[test]
    fn a_fits_small_numbers_are_told_in_each_of_its_texts() {
        use crate::feffit_ui::ReportKind;
        use crate::mcp::McpRequest as Ask;
        use serde_json::{from_value, json};

        fn check(at: &str, (v, err): (f64, f64), (to_v, to_err): (&str, &str), decimals: usize) {
            let close = |text: &str, x: f64, by: f64| {
                let read: f64 = text.parse().unwrap();
                assert!((read - x).abs() <= by, "{at}: {text} for {x} ± {err}");
            };
            let digits = 0.05 * v.abs().min(err);
            close(
                to_v,
                v,
                if err == 0.0 {
                    0.0
                } else {
                    digits.max(1e-9 * v.abs())
                },
            );
            close(to_err, err, 0.05 * err);
            let fits = |x: f64| x == 0.0 || x.abs() >= 10_f64.powi(1 - decimals as i32);
            if fits(v) && fits(err) {
                let layout = (format!("{v:.decimals$}"), format!("{err:.decimals$}"));
                assert_eq!((to_v, to_err), (&*layout.0, &*layout.1), "{at}");
            }
        }
        /// The number behind each `key` of `text`.
        fn check_statistics(text: &str, keys: &[(&str, f64, usize)]) {
            for &(key, x, decimals) in keys {
                let (_, rest) = text
                    .split_once(key)
                    .unwrap_or_else(|| panic!("{key}: {text}"));
                let told = rest.split_whitespace().next().unwrap().trim_matches(',');
                check(key, (x, x), (told, told), decimals);
            }
        }

        let dir = sweep_folder("smallnumbers");
        let mut h = app_on(&dir, "project", |h, dir| load(h, &[dir.join("cu.dat")]));
        let feff = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../feffit/tests/data/feff0001.dat"
        );
        let app = h.state_mut();
        let path = from_value(json!({ "path": feff })).unwrap();
        app.mcp_add_path(path).unwrap();
        let params = json!({ "feffit": { "params": [
            { "name": "held", "kind": "fixed", "value": 1.2345e-6 },
            { "name": "tiny", "kind": "expr", "expr": "alpha*1e-4" },
        ] } });
        app.apply_mcp_params(from_value(params).unwrap()).unwrap();
        let args = json!({
            "index": 0,
            "third": { "enabled": true, "kind": "set", "value": 1.2e-6 },
            "fourth": { "enabled": true, "kind": "expr", "expr": "tiny" },
        });
        let args = from_value(args).unwrap();
        ask(&mut h, |reply| Ask::SetPath { args, reply }).unwrap();
        h.state_mut().tab = Tab::Feffit;
        let name = "feffit_batch".to_owned();
        ask(&mut h, |reply| Ask::OpenWindow { name, reply }).unwrap();

        // The second fit is to the first one's model but for a millionth, which
        // leaves next to no misfit and errors.
        for fit in ["data", "model"] {
            let mode = Some("fit".to_owned());
            let said = ask(&mut h, |reply| Ask::RunFit { mode, reply }).unwrap();
            let batch = |args: serde_json::Value| {
                let args = from_value(args).unwrap();
                |reply| Ask::FeffitBatch { args, reply }
            };
            let batch_said = ask(&mut h, batch(json!({ "action": "run_all" }))).unwrap();
            let items = json!({ "action": "save_items", "items": ["sigma2", "third", "fourth"] });
            ask(&mut h, batch(items)).unwrap();
            let log = dir.join("log.txt");
            let args = json!({ "action": "save_result", "path": log });
            let args = from_value(args).unwrap();
            ask(&mut h, |reply| Ask::FeffitFile { args, reply }).unwrap();
            let results = ask(&mut h, |reply| Ask::GetResults { reply }).unwrap();
            h.run();

            let shown: Vec<String> = h
                .query_all_by(|n| n.role() == egui::accesskit::Role::Label)
                .map(|n| n.accesskit_node().value().unwrap_or_default())
                .collect();
            let feffit = &h.state().feffit;
            let r = feffit.result().unwrap();
            let (chi2, reduced, rfactor) = (r.chi_square, r.chi2_reduced.unwrap(), r.rfactor);
            if fit == "model" {
                assert!(reduced < 1e-5 && rfactor < 1e-6, "{reduced} {rfactor}");
            }

            let variables = r.best.iter().chain(&r.derived);
            let variables = variables.map(|b| (b.name.clone(), (b.value, b.stderr.unwrap())));
            let of_path = r.path_params.iter();
            let of_path = of_path.map(|p| (p.name.clone(), (p.value, p.stderr.unwrap())));
            let known: std::collections::HashMap<_, _> = variables.clone().chain(of_path).collect();
            assert!(known["tiny"].0.abs() < 1e-6 && known["fourth"].1 < 1e-6);
            for (text, lines) in [
                (results.clone(), 4 + 1 + 8),
                (std::fs::read_to_string(&log).unwrap(), 4 + 1 + 8),
                (feffit.report_for(ReportKind::FitValues), 4),
                (feffit.report_for(ReportKind::PathSumm), 8),
            ] {
                let text = text.replace("+/-", "±");
                let told = text.lines().filter_map(|l| {
                    let (name, rest) = l.split_once(" = ")?;
                    let (v, err) = rest.split_once(" ± ")?;
                    Some((name.split_whitespace().last()?, (v.trim(), err)))
                });
                let told: Vec<_> = told.collect();
                assert_eq!(told.len(), lines, "{text}");
                for (name, told) in told {
                    check(name, known[name], told, 6);
                }
            }
            let fixed = feffit.report_for(ReportKind::FixValues);
            assert!(
                fixed.contains("  held           =    1.2345e-6\n"),
                "{fixed}"
            );

            for item in ["sigma2", "third", "fourth"] {
                let table = dir.join(format!("project/Results/save_items_{item}.txt"));
                let table = std::fs::read_to_string(table).unwrap();
                let row = table.lines().find(|l| !l.starts_with('#')).unwrap();
                let row: Vec<&str> = row.split_whitespace().collect();
                check(item, known[item], (row[1], row[2]), 6);
            }

            let grid = shown.iter().filter_map(|l| l.split_once(" ± "));
            let grid: Vec<_> = grid.collect();
            assert_eq!(grid.len(), variables.clone().count());
            for ((name, known), told) in variables.zip(grid) {
                check(&name, known, told, 5);
            }

            check_statistics(&said, &[("χ²ᵣ = ", reduced, 4), ("R = ", rfactor, 5)]);
            let summary = feffit.report_for(ReportKind::ResultsSumm);
            for text in [&results, &summary] {
                let keys = [
                    ("chi_square     = ", chi2, 6),
                    ("reduced chi^2  = ", reduced, 6),
                    ("R-factor       = ", rfactor, 6),
                ];
                check_statistics(text, &keys);
            }
            let keys = [("chi2_reduced = ", reduced, 4), ("rfactor = ", rfactor, 5)];
            check_statistics(&batch_said, &keys);
            let shown = shown.join("\n");
            let keys = [
                ("\nred. χ²\n", reduced, 5),
                ("\nχ²\n", chi2, 5),
                ("\nR-factor\n", rfactor, 5),
            ];
            check_statistics(&shown, &keys);
            let (_, row) = shown.split_once("\nnvarys\ncu\nok\n").unwrap();
            check_statistics(&format!("\n{row}"), &[("\n", reduced, 4)]);
            let (_, row) = row.split_once('\n').unwrap();
            check_statistics(&format!("\n{row}"), &[("\n", rfactor, 5)]);

            let model = feffit.plot().unwrap().model_chi.iter().enumerate();
            let model = model.map(|(i, v)| v * (1.0 + 1e-6 * (0.04 * i as f64).sin()));
            let model = model.collect();
            h.state_mut().session.change(0, |g| g.chi = Some(model));
        }

        let role = egui::accesskit::Role::SpinButton;
        for (field, value) in [("held value", "1.2345e-6"), ("third1", "1.2e-6")] {
            let field = h.get_by_role_and_label(role, field);
            assert_eq!(field.accesskit_node().value().as_deref(), Some(value));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// More variables than independent points leave no uncertainties: each text
    /// has a dash for them and says why, the file of one item its NaN.
    #[test]
    fn a_fit_without_uncertainties_says_why() {
        use crate::feffit_ui::ReportKind;
        use crate::mcp::McpRequest as Ask;
        use serde_json::{from_value, json};

        let dir = sweep_folder("nouncertainty");
        let mut h = app_on(&dir, "project", |h, dir| load(h, &[dir.join("cu.dat")]));
        let feff = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../feffit/tests/data/feff0001.dat"
        );
        let app = h.state_mut();
        let path = from_value(json!({ "path": feff })).unwrap();
        app.mcp_add_path(path).unwrap();
        let short = json!({ "feffit": { "kmin": 4.5, "kmax": 6.0, "rmin": 1.4, "rmax": 3.0 } });
        app.apply_mcp_params(from_value(short).unwrap()).unwrap();
        app.tab = Tab::Feffit;
        let name = "feffit_batch".to_owned();
        ask(&mut h, |reply| Ask::OpenWindow { name, reply }).unwrap();

        let mode = Some("fit".to_owned());
        let said = ask(&mut h, |reply| Ask::RunFit { mode, reply }).unwrap();
        let batch = |args: serde_json::Value| {
            let args = from_value(args).unwrap();
            |reply| Ask::FeffitBatch { args, reply }
        };
        let batch_said = ask(&mut h, batch(json!({ "action": "run_all" }))).unwrap();
        let items = json!({ "action": "save_items", "items": ["sigma2"] });
        ask(&mut h, batch(items)).unwrap();
        let results = ask(&mut h, |reply| Ask::GetResults { reply }).unwrap();
        h.run();
        let shown: Vec<String> = h
            .query_all_by(|n| n.role() == egui::accesskit::Role::Label)
            .map(|n| n.accesskit_node().value().unwrap_or_default())
            .collect();
        let shown = shown.join("\n");
        let feffit = &h.state().feffit;
        let of = |kind| feffit.report_for(kind);
        for (what, text) in [
            ("run_fit", &said),
            ("feffit_batch", &batch_said),
            ("get_results", &results),
            ("the window", &shown),
            ("Fit values", &of(ReportKind::FitValues)),
            ("Correlations", &of(ReportKind::Correlations)),
        ] {
            let why = "independent points for 4 variables";
            assert!(text.contains(why), "{what} does not say why: {text}");
        }
        for (what, text) in [
            ("run_fit", &said),
            ("feffit_batch", &batch_said),
            ("get_results", &results),
            ("the window", &shown),
            ("Fit values", &of(ReportKind::FitValues)),
            ("Path summary", &of(ReportKind::PathSumm)),
            ("Results summary", &of(ReportKind::ResultsSumm)),
        ] {
            assert!(text.contains('—'), "{what}: {text}");
            assert!(!text.contains("NaN"), "{what}: {text}");
        }
        let table = dir.join("project/Results/save_items_sigma2.txt");
        let table = std::fs::read_to_string(table).unwrap();
        let row = table.lines().find(|l| !l.starts_with('#')).unwrap();
        assert_eq!(row.split_whitespace().nth(2), Some("NaN"), "{table}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The fourth cumulant of a path whose amplitude ended at 0 changes nothing:
    /// each text with a dash for it says so.
    #[test]
    fn a_fit_says_which_variables_changed_nothing() {
        use crate::feffit_ui::ReportKind;
        use crate::mcp::McpRequest as Ask;
        use serde_json::{from_value, json};

        let dir = sweep_folder("withouteffect");
        let mut h = app_on(&dir, "project", |h, dir| load(h, &[dir.join("cu.dat")]));
        let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../feffit/tests/data");
        for file in ["feff0001.dat", "feff0002.dat"] {
            let path = from_value(json!({ "path": format!("{data}/{file}") })).unwrap();
            h.state_mut().mcp_add_path(path).unwrap();
        }
        let vary = json!({ "feffit": { "params": [
            { "name": "amp2", "kind": "vary", "value": 0.5 },
        ] } });
        h.state_mut()
            .apply_mcp_params(from_value(vary).unwrap())
            .unwrap();
        h.state_mut().tab = Tab::Feffit;
        let name = "feffit_batch".to_owned();
        ask(&mut h, |reply| Ask::OpenWindow { name, reply }).unwrap();
        let set_second = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
            let args = from_value(args).unwrap();
            ask(h, |reply| Ask::SetPath { args, reply }).unwrap();
        };
        let run = |h: &mut Harness<'static, XafsViewApp>, mode: &str| {
            let mode = Some(mode.to_owned());
            ask(h, |reply| Ask::RunFit { mode, reply }).unwrap()
        };

        let sigma2 = json!({ "enabled": true, "kind": "expr", "expr": "sig1" });
        set_second(
            &mut h,
            json!({ "index": 1, "s02": "-0.1", "sigma2": sigma2 }),
        );
        run(&mut h, "nofit");
        let model = h.state().feffit.plot().unwrap().model_chi.iter();
        let model = model
            .enumerate()
            .map(|(i, v)| v + 1e-3 * (1.7 * i as f64).sin());
        let model = model.collect();
        h.state_mut().session.change(0, |g| g.chi = Some(model));
        let fourth = json!({ "enabled": true, "kind": "guess", "value": 0.0 });
        set_second(
            &mut h,
            json!({ "index": 1, "s02": "amp2", "fourth": fourth }),
        );
        h.run();
        type_in(&mut h, "amp2 min; clear it for no bound", "0");

        let why = "no uncertainty for fourth2: no effect with amp2 on the min or max";
        let said = run(&mut h, "fit");
        let args = from_value(json!({ "action": "run_all" })).unwrap();
        let batch_said = ask(&mut h, |reply| Ask::FeffitBatch { args, reply }).unwrap();
        let log = dir.join("log.txt");
        let args = from_value(json!({ "action": "save_result", "path": log })).unwrap();
        ask(&mut h, |reply| Ask::FeffitFile { args, reply }).unwrap();
        let results = ask(&mut h, |reply| Ask::GetResults { reply }).unwrap();
        h.run();
        let shown: Vec<String> = h
            .query_all_by(|n| n.role() == egui::accesskit::Role::Label)
            .map(|n| n.accesskit_node().value().unwrap_or_default())
            .collect();
        let feffit = &h.state().feffit;
        for (what, text) in [
            ("run_fit", said),
            ("feffit_batch", batch_said),
            ("get_results", results),
            ("the saved result", std::fs::read_to_string(&log).unwrap()),
            ("the window", shown.join("\n")),
            ("Fit values", feffit.report_for(ReportKind::FitValues)),
            ("Correlations", feffit.report_for(ReportKind::Correlations)),
        ] {
            assert!(text.contains(why), "{what} does not say why: {text}");
        }

        let hold = json!({ "feffit": { "params": [
            { "name": "del_e0", "kind": "fixed" },
            { "name": "alpha", "kind": "fixed" },
        ] } });
        h.state_mut()
            .apply_mcp_params(from_value(hold).unwrap())
            .unwrap();
        let sigma2 = json!({ "enabled": true, "kind": "set" });
        set_second(&mut h, json!({ "index": 0, "sigma2": sigma2 }));
        run(&mut h, "fit");
        let pairs = h.state().feffit.report_for(ReportKind::Correlations);
        let none = "(fewer than two free variables with an uncertainty)";
        assert!(pairs.contains(why) && pairs.contains(none), "{pairs}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The header of an AUTOBK or a Feffit file tells the settings it was made with
    /// to their last digit, and in the original's decimals where those hold them.
    #[test]
    fn a_files_header_tells_its_settings_to_the_last_digit() {
        let dir = sweep_folder("exactheader");
        use serde_json::json;
        let mut h = app_on(&dir, "project", |h, dir| load(h, &[dir.join("cu.dat")]));
        let mut told = |autobk: serde_json::Value, feffit: serde_json::Value| {
            let _ = std::fs::remove_dir_all(dir.join("project"));
            let set = serde_json::from_value(json!({"autobk": autobk, "feffit": feffit}));
            h.state_mut().apply_mcp_params(set.unwrap()).unwrap();
            ask(&mut h, |reply| crate::mcp::McpRequest::RunAutobk { reply }).unwrap();
            let mode = Some("only_ft".to_owned());
            ask(&mut h, |reply| crate::mcp::McpRequest::RunFit {
                mode,
                reply,
            })
            .unwrap();
            ["Autobk/cuk.chi", "Feffit/cuk.dat"].map(|file| {
                let text = std::fs::read_to_string(dir.join("project").join(file)).unwrap();
                let lines = text.lines().map(str::to_owned);
                let is = |l: &String| {
                    ["# e0", "# k range", "# bkg r"]
                        .iter()
                        .any(|s| l.starts_with(s))
                };
                lines.filter(is).collect::<Vec<_>>()
            })
        };
        let long = told(
            json!({"e0": 8979.123, "edge_step": 2.6543, "pre1": -151.25, "pre2": -33.3333,
                   "rbkg": 1.234, "kmin": 2.345, "kmax": 12.0625, "dk": 0.755}),
            json!({"kmin": 3.0625, "kmax": 11.3333, "dk": 1.125}),
        );
        let e0 = "# e0 = 8979.123; pre-edge range =[-151.25 -33.3333]; edge step = 2.6543";
        let rbkg = "# bkg r =[0.00 1.234]";
        let range = "# k range=[2.345 12.0625]; k weight= 2.00; sills  dk1, dk2  = 0.755 0.755";
        assert_eq!(long[0], [e0, range, rbkg]);
        let range = "# k range=[3.0625 11.3333]; k weight= 2.00; sills  dk1, dk2  = 1.125 1.125";
        assert_eq!(long[1], [e0, range, rbkg]);

        let short = told(
            json!({"e0": 8979.1, "edge_step": 2.71, "pre1": -150, "pre2": -33.5,
                   "rbkg": 1.2, "kmin": 2, "kmax": 12.25, "dk": 0.5}),
            json!({"kmin": 3, "kmax": 11.5, "dk": 1}),
        );
        let e0 = "# e0 = 8979.10; pre-edge range =[-150.0 -33.5]; edge step = 2.710";
        let rbkg = "# bkg r =[0.00 1.20]";
        let range = "# k range=[2.00 12.25]; k weight= 2.00; sills  dk1, dk2  = 0.50 0.50";
        assert_eq!(short[0], [e0, range, rbkg]);
        let range = "# k range=[3.00 11.50]; k weight= 2.00; sills  dk1, dk2  = 1.00 1.00";
        assert_eq!(short[1], [e0, range, rbkg]);

        // A fitted step is a result: the original's three decimals.
        let fitted = told(json!({"edge_step_auto": true}), json!({}));
        let (_, step) = fitted[0][0].split_once("edge step = ").unwrap();
        assert_eq!(step.split_once('.').unwrap().1.len(), 3, "{step}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The edge step of a weak signal is told by its digits, in the header of its
    /// files and in the Autobk field, whether it was fitted or set.
    #[test]
    fn a_small_edge_step_is_told_by_its_digits() {
        use serde_json::json;
        let weak = |factor: f64| {
            let line = |l: &str| match l.split_whitespace().collect::<Vec<_>>()[..] {
                [e, m] if !l.starts_with('#') => {
                    format!("{e} {:e}\n", m.parse::<f64>().unwrap() * factor)
                }
                _ => format!("{l}\n"),
            };
            CU_XMU.lines().map(line).collect::<String>()
        };
        let scans = [("tenth.dat", weak(2e-4)), ("current.dat", weak(1e-8))];
        let scans = scans.each_ref().map(|(name, text)| (*name, text.as_str()));
        let dir = folder("smallstep", &scans);
        for (stem, set) in [("tenth", 5.4321e-4), ("current", 1.2345678e-6)] {
            let mut h = app_on(&dir, stem, |_, _| ());
            load(&mut h, &[dir.join(stem).with_extension("dat")]);
            for step in [None, Some(set)] {
                let autobk = match step {
                    Some(step) => json!({ "edge_step": step }),
                    None => json!({ "edge_step_auto": true }),
                };
                let args = serde_json::from_value(json!({ "autobk": autobk }));
                h.state_mut().apply_mcp_params(args.unwrap()).unwrap();
                ask(&mut h, |reply| crate::mcp::McpRequest::RunAutobk { reply }).unwrap();
                h.state_mut().tab = Tab::Autobk;
                h.run();
                let used = h.state().session.groups[0].edge_step.unwrap();
                let file = dir.join(stem).join("Autobk").join(format!("{stem}k.chi"));
                let text = std::fs::read_to_string(file).unwrap();
                let (_, header) = text.split_once("edge step = ").unwrap();
                let header = header.lines().next().unwrap().to_owned();
                let role = egui::accesskit::Role::SpinButton;
                let field = h.get_by_role_and_label(role, "step").value().unwrap();
                for (place, told) in [("header", header), ("field", field)] {
                    let case = format!("{stem}, {step:?}, {place}: {told} for {used:e}");
                    let off = (told.parse::<f64>().unwrap() / used - 1.0).abs();
                    assert!(off < if step.is_some() { 1e-9 } else { 1e-3 }, "{case}");
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// "Only FT" makes no .fit files. Those of a fit before it stay, and so do their
    /// .dat files: a run of one group, of several and of the batch window puts data
    /// that differ under the next number, and a full fit takes the first name again.
    #[test]
    fn an_only_ft_run_leaves_an_earlier_fit_whole() {
        let dir = sweep_folder("onlyft");
        let mut h = app_on(&dir, "project", fitted);
        let out = dir.join("project/Feffit");
        let kmax = |h: &mut Harness<'static, XafsViewApp>, kmax: f64| {
            h.state_mut().feffit.ft_mut().kmax = kmax;
        };
        let run = |h: &mut Harness<'static, XafsViewApp>, mode: &str, checked: &[usize]| {
            h.state_mut().session.selected = checked.iter().copied().collect();
            let mode = Some(mode.to_owned());
            ask(h, |reply| crate::mcp::McpRequest::RunFit { mode, reply }).unwrap()
        };
        let batch = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
            let args = serde_json::from_value(args).unwrap();
            ask(h, |reply| crate::mcp::McpRequest::FeffitBatch {
                args,
                reply,
            })
            .unwrap()
        };
        // Each stem's files with a mark of the settings their headers tell.
        let sets = || {
            let mut sets = std::collections::BTreeMap::<String, Vec<String>>::new();
            for (path, text) in files_under(&out) {
                let name = path.file_name().unwrap().to_str().unwrap();
                let (stem, part) = name.rsplit_once('.').unwrap();
                let text = String::from_utf8(text).unwrap();
                let range = text
                    .lines()
                    .find_map(|line| line.strip_prefix("# k range=["));
                let kmax = range.map_or("theirs", |of| {
                    of.split_once(']').unwrap().0.split_once(' ').unwrap().1
                });
                let (stem, space) = stem.split_at(stem.len() - 1);
                let files = sets.entry(stem.to_owned()).or_default();
                files.push(format!("{space}.{part} {kmax}"));
            }
            sets
        };
        let of = |parts: &[&str], kmax: &str| -> Vec<String> {
            let file = |space| {
                parts
                    .iter()
                    .map(move |part| format!("{space}.{part} {kmax}"))
            };
            ["k", "q", "r"].into_iter().flat_map(file).collect()
        };
        let (fit, data) = (["dat", "fit"], ["dat"]);
        let low = ".._low_ 1_2";
        let mut on_disk = std::collections::BTreeMap::new();

        kmax(&mut h, 10.0);
        run(&mut h, "fit", &[0, 1]);
        on_disk.insert("cu".to_owned(), of(&fit, "10.00"));
        on_disk.insert(low.to_owned(), of(&fit, "10.00"));
        assert_eq!(sets(), on_disk);

        let said = run(&mut h, "only_ft", &[0]);
        assert!(!said.contains("earlier fit"), "{said}");
        assert_eq!(sets(), on_disk, "the data of that fit");

        for shown in ["11.00", "11.50"] {
            kmax(&mut h, shown.parse().unwrap());
            let said = run(&mut h, "only_ft", &[0]);
            on_disk.insert("cu_2".to_owned(), of(&data, shown));
            assert_eq!(sets(), on_disk, "other data");
            let told = " · saved 3 .dat/.fit files as cu_2: cu holds an earlier fit";
            assert!(said.contains(told), "{said}");
        }

        kmax(&mut h, 9.0);
        let said = run(&mut h, "only_ft", &[0, 1]);
        on_disk.insert("cu_2".to_owned(), of(&data, "9.00"));
        on_disk.insert(format!("{low}_2"), of(&data, "9.00"));
        assert_eq!(sets(), on_disk, "both groups");
        let told = "saved 2 .dat/.fit set(s) (2 under the next number, beside an earlier fit)";
        assert!(said.contains(told), "{said}");

        let said = run(&mut h, "fit", &[0]);
        on_disk.insert("cu".to_owned(), of(&fit, "9.00"));
        assert_eq!(sets(), on_disk, "a full fit");
        assert!(!said.contains("earlier fit"), "{said}");

        h.state_mut().session.selected = [0, 1].into();
        for item in ["e0", "n"] {
            batch(&mut h, serde_json::json!({ "action": "run_all" }));
            let args = serde_json::json!({ "action": "save_items", "items": [item] });
            batch(&mut h, args);
        }
        let items = files_under(&dir.join("project/Results"));
        let items: Vec<_> = items.keys().map(|path| path.file_name().unwrap()).collect();
        assert_eq!(items, ["save_items_e0.txt", "save_items_n.txt"]);

        // The batch window, where another program has the next name.
        std::fs::write(out.join("cu_2r.fit"), THEIRS).unwrap();
        on_disk
            .get_mut("cu_2")
            .unwrap()
            .push("r.fit theirs".to_owned());
        kmax(&mut h, 8.0);
        h.state_mut()
            .feffit
            .set_fit_mode(crate::feffit_ui::FitMode::OnlyFt);
        batch(&mut h, serde_json::json!({ "action": "run_all" }));
        let said = batch(&mut h, serde_json::json!({ "action": "save_chi" }));
        on_disk.insert("cu_3".to_owned(), of(&data, "8.00"));
        on_disk.insert(format!("{low}_2"), of(&data, "8.00"));
        assert_eq!(sets(), on_disk, "the batch window");
        let told = " (2 under the next number, beside an earlier fit).";
        assert!(said.contains(told), "{said}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The folder of a failed FEFF run stays for as long as the tab names it, and
    /// longer if there is anything in it that the run did not leave.
    #[test]
    fn a_failed_feff_runs_folder_goes_with_its_message() {
        let dir = folder("feffailed", &[]);
        let mut h = harness();
        h.state_mut().session.folders.atoms_dir = Some(dir.clone());
        h.state_mut().tab = Tab::Feff;
        let mut run = |inp: &str| {
            h.state_mut().feff_inp = inp.to_owned();
            let backend = Some("feff8l".to_owned());
            ask(&mut h, |reply| crate::mcp::McpRequest::RunFeff {
                backend,
                reply,
            })
        };
        let fail = "TITLE no atoms\nEND\n";
        let told = |ran: Result<String, String>| {
            let e = ran.unwrap_err();
            let (_, folder) = e.split_once("(its files are in ").expect(&e);
            let folder = std::path::PathBuf::from(folder.strip_suffix(')').unwrap());
            assert!(folder.join("feff.inp").is_file(), "{e}");
            folder
        };
        let first = told(run(fail));
        let second = told(run(fail));
        assert!(second == first || !first.exists(), "after a second failure");
        run(CU_FEFF_INP).unwrap();
        assert!(!second.exists(), "after a run that went well");

        let edited = told(run(fail));
        std::fs::write(edited.join("feff.inp"), "TITLE by hand\n").unwrap();
        let added = told(run(fail));
        std::fs::write(added.join("notes"), THEIRS).unwrap();
        run(CU_FEFF_INP).unwrap();
        for worked_in in [edited, added] {
            assert!(worked_in.exists(), "{}", worked_in.display());
            std::fs::remove_dir_all(worked_in).unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A feffit.inp apart from its path files takes them from the last FEFF run,
    /// whichever folder that went to, and says so when another run's differ.
    #[test]
    fn a_feffit_inp_takes_the_last_runs_path_files() {
        let one = "path 1 feff0001.dat\n";
        let dir = folder("inppaths", &[("fit.inp", one)]);
        let atoms = dir.join("Atoms");
        let own = atoms.join("feff_2");
        let app = || {
            let mut h = harness();
            h.state_mut().session.folders.atoms_dir = Some(atoms.clone());
            h
        };
        let run = |h: &mut Harness<'static, XafsViewApp>, x: &str| {
            h.state_mut().feff_inp = CU_FEFF_INP.replace("1.80500", x);
            let backend = Some("feff8l".to_owned());
            ask(h, |reply| crate::mcp::McpRequest::RunFeff {
                backend,
                reply,
            })
            .unwrap();
        };
        let import = |h: &mut Harness<'static, XafsViewApp>| {
            let args = serde_json::json!({ "action": "load_inp", "path": dir.join("fit.inp") });
            let args = serde_json::from_value(args).unwrap();
            let said = ask(h, |reply| crate::mcp::McpRequest::FeffitFile {
                args,
                reply,
            })
            .unwrap();
            let paths = h.state().feffit.path_count();
            let reff = |index: usize| {
                let args = serde_json::json!({ "index": index });
                let args = serde_json::from_value(args).unwrap();
                let text = h.state_mut().feffit.apply_mcp_path(&args).unwrap();
                let reff = text.split("reff = ").nth(1).unwrap();
                reff.split(' ').next().unwrap().to_owned()
            };
            (said, (0..paths).map(reff).collect::<Vec<_>>().join(" "))
        };
        let told = |reffs: &str, from: &std::path::Path, others: &[&std::path::Path]| {
            let n = reffs.split(' ').count();
            let others: Vec<_> = others.iter().map(|p| p.display().to_string()).collect();
            let said = format!(
                "Loaded inp: 0 variable(s), {n}/{n} path(s). Path files taken from {}; \
                 those of the same names in {} differ.",
                from.display(),
                others.join(", ")
            );
            (said, reffs.to_owned())
        };

        let mut h = app();
        run(&mut h, "1.80500");
        let said = "Loaded inp: 0 variable(s), 1/1 path(s).";
        assert_eq!(import(&mut h), (said.to_owned(), "2.5527".to_owned()));
        run(&mut h, "1.90000");
        assert_eq!(import(&mut h), told("2.6870", &own, &[&atoms]));
        run(&mut h, "1.80500");
        assert_eq!(import(&mut h), told("2.5527", &atoms, &[&own]), "again");

        let mut h = app();
        assert_eq!(import(&mut h), told("2.6870", &own, &[&atoms]), "restarted");
        std::fs::copy(atoms.join("feff0001.dat"), atoms.join("feff0002.dat")).unwrap();
        std::fs::write(dir.join("fit.inp"), format!("{one}path 2 feff0002.dat\n")).unwrap();
        let of_both = told("2.5527 2.5527", &atoms, &[&own]);
        assert_eq!(import(&mut h), of_both, "the run that made both");
        std::fs::copy(own.join("feff0001.dat"), dir.join("feff0001.dat")).unwrap();
        std::fs::write(dir.join("fit.inp"), one).unwrap();
        assert_eq!(import(&mut h), told("2.6870", &dir, &[&atoms]), "beside it");

        // A disk without case keeps a folder's spelling when a run goes there.
        std::fs::remove_file(dir.join("feff0001.dat")).unwrap();
        let theirs = atoms.join("FEFF_2");
        std::fs::rename(&own, &theirs).unwrap();
        let mut h = app();
        assert_eq!(import(&mut h), told("2.6870", &theirs, &[&atoms]), "FEFF_2");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The columns of a group, each `ones` in a group without it.
    fn columns(g: &mut XasGroup) -> Vec<(&'static str, &mut Vec<f64>)> {
        let ones = vec![1.0; g.energy.len()];
        macro_rules! columns {
            ($($name:ident),*) => {
                vec![$((stringify!($name), g.$name.get_or_insert_with(|| ones.clone()))),*]
            };
        }
        let mut all = columns![
            i0, it, iflu, iref, signal, stddev, pre_edge, post_edge, norm, flat, dmude, bkg,
            delta_bkg, k, chi, delta_chi, r, chir_mag, chir_re, chir_im, q, chiq_mag, chiq_re,
            chiq_im
        ];
        all.extend([("energy", &mut g.energy), ("mu", &mut g.mu)]);
        all
    }

    /// The functions that write a file, by the source file and the function's name.
    fn writers() -> std::collections::BTreeSet<String> {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut writers = std::collections::BTreeSet::new();
        for path in files_under(&src).into_keys() {
            if ["outputs.rs", "ui_tests.rs"]
                .iter()
                .any(|f| path.ends_with(f))
            {
                continue;
            }
            let mut within = String::new();
            for line in outputs::code_of(&path).lines() {
                let mut words = line.split_whitespace().skip_while(|w| *w != "fn");
                if let Some(name) = words.nth(1).and_then(|w| w.split(['(', '<']).next()) {
                    within = name.to_owned();
                }
                let writes = ["write_named(", "write_typed(", ".write("];
                if writes.iter().any(|w| line.contains(w)) && !line.trim().starts_with("//") {
                    let file = path.file_name().unwrap().to_string_lossy();
                    writers.insert(format!("{file} {within}"));
                }
            }
        }
        writers
    }

    /// A number a group does not have is no number in a file: with one point of any
    /// of its columns missing, each file made says so, or is not made. A table
    /// also says what its mark for a missing number means.
    #[test]
    fn no_file_holds_a_zero_for_a_missing_number() {
        /// Which files of the test each writer makes, or why it makes none.
        const WRITERS: [(&str, &str); 17] = [
            ("analysis_ui.rs save_series", "lcf.txt"),
            ("app.rs save_chi_outputs", "k.chi r.chi e.bkg k.bkg"),
            ("app.rs save_feffit_result_to", "fit.txt"),
            ("app.rs write_athena", "saved.prj"),
            (
                "app.rs write_feffit_output_files",
                "k.dat r.dat q.dat k.fit r.fit q.fit",
            ),
            (
                "app.rs write_feffit_outputs",
                "as write_feffit_output_files",
            ),
            ("app.rs write_saved_items", "save_items_e0.txt"),
            ("app.rs write_xmu_output", "cu_000.xmu"),
            (
                "app.rs export_wavelet_csv",
                "wavelet.csv, by its text: a dialog names it",
            ),
            ("atoms_ui.rs save_feff_inp", "a crystal's, of no group"),
            ("group_values_ui.rs save_to", "values.txt"),
            ("insitu_ui.rs apply_mcp", "map.dat"),
            ("insitu_ui.rs controls", "as apply_mcp"),
            ("peak_fit_ui.rs save_to", "peaks.txt"),
            ("plot_data.rs write_composite", "plotdata.result"),
            ("plot_data.rs write_composite_table", "plotdata.dat"),
            ("timeres_ui.rs save_to", "measured_time.txt"),
        ];
        /// The columns a file holds as they are.
        const HELD: [(&str, &[&str]); 8] = [
            ("cu_000.xmu", &["energy", "mu"]),
            ("k.chi", &["k", "chi"]),
            ("r.chi", &["r", "chir_mag", "chir_re", "chir_im"]),
            ("e.bkg", &["energy", "bkg"]),
            ("saved.prj", &["energy", "mu", "i0", "signal", "stddev"]),
            ("map.dat", &["norm"]),
            ("plotdata.result", &["energy", "norm"]),
            ("plotdata.dat", &["energy", "norm"]),
        ];
        let named: std::collections::BTreeSet<String> =
            WRITERS.iter().map(|(w, _)| (*w).to_owned()).collect();
        let found = writers();
        let differ: Vec<&String> = found.symmetric_difference(&named).collect();
        assert!(
            differ.is_empty(),
            "a writer without a case, or gone: {differ:#?}"
        );

        let mut bench = ToolBench::new("missingnumber");
        let whole = bench.h.state().session.groups[0].clone();
        let struct_of = include_str!("../../../feffit/src/xasdata/group.rs");
        let struct_of = struct_of.split("pub struct XasGroup {").nth(1).unwrap();
        let fields = struct_of.split("\n}").next().unwrap().lines();
        let mut fields: Vec<&str> = fields
            .filter(|l| l.ends_with("Vec<f64>,") || l.ends_with("Vec<f64>>,"))
            .map(|l| {
                l.trim()
                    .trim_start_matches("pub ")
                    .split(':')
                    .next()
                    .unwrap()
            })
            .collect();
        let mut names: Vec<&str> = columns(&mut whole.clone()).iter().map(|c| c.0).collect();
        fields.sort_unstable();
        names.sort_unstable();
        assert_eq!(names, fields, "a column without a case");

        // Each file of a group, by what its name ends in.
        let timeless = bench.dir.join("raw.dat");
        let mut written = |missing: Option<&str>| {
            let out = bench.dir.join(missing.unwrap_or("whole"));
            std::fs::create_dir(&out).unwrap();
            let app = bench.h.state_mut();
            let folders = &mut app.session.folders;
            for dir in [
                &mut folders.autobk_dir,
                &mut folders.feffit_dir,
                &mut folders.results_dir,
            ] {
                *dir = Some(out.clone());
            }
            let mut g = whole.clone();
            g.filename = Some(out.join("cu.000"));
            for (name, values) in columns(&mut g) {
                if missing == Some(name) {
                    let middle = values.len() / 2;
                    values[middle] = f64::NAN;
                }
            }
            app.session.change(0, |of| *of = g);
            app.save_chi_outputs([0], None);
            let sources = Sources::of(&app.session.groups);
            app.write_xmu_output(&sources, 0, None).unwrap();
            bench
                .call("select_groups", &json!({"indices": [0]}))
                .unwrap();
            // The batch below makes the same files from the same fit, but quicker.
            if missing.is_none_or(|column| ["k", "chi"].contains(&column)) {
                let _ = bench.call("run_fit", &json!({"mode": "fit"}));
            }
            for (tool, args) in [
                (
                    "feffit_file",
                    json!({"action": "save_result", "path": out.join("fit.txt")}),
                ),
                ("feffit_batch", json!({"action": "clear"})),
                ("feffit_batch", json!({"action": "run_all"})),
                ("feffit_batch", json!({"action": "save_chi"})),
                (
                    "feffit_batch",
                    json!({"action": "save_items", "items": ["e0"]}),
                ),
                (
                    "athena",
                    json!({"action": "save", "path": out.join("saved.prj")}),
                ),
                (
                    "lcf",
                    json!({
                        "target": "cu_000", "standards": ["cu_001", "cu_002"], "array": "norm",
                        "series": true, "save": out.join("lcf.txt"),
                    }),
                ),
                (
                    "peak_fit",
                    json!({
                        "groups": ["cu_000"], "save": out.join("peaks.txt"),
                        "lineshapes": [{"shape": "atan"}],
                    }),
                ),
                (
                    "group_values",
                    json!({"groups": "all", "save": out.join("values.txt")}),
                ),
                (
                    "insitu_map",
                    json!({"channel": "xanes", "save": out.join("map.dat")}),
                ),
                (
                    "time_resolved",
                    json!({"files": [timeless], "save": out.join("measured_time.txt")}),
                ),
                ("wavelet", json!({})),
                (
                    "plot_data",
                    json!({"graph_item": "norm", "action": "add_groups"}),
                ),
            ] {
                // A refusal makes no file.
                let _ = bench.call(tool, &args);
            }
            for name in ["plotdata.result", "plotdata.dat"] {
                bench.h.run();
                crate::desktop::SAVE_TO.set(Some(out.join(name)));
                let save = bench.h.get_by_label("Save in single file…");
                save.click_accesskit();
                bench.h.run();
            }
            let app = bench.h.state_mut();
            if let Some(csv) = app.wavelet.result_csv(&app.session.groups) {
                std::fs::write(out.join("wavelet.csv"), csv).unwrap();
            }
            files_under(&out)
                .into_iter()
                .map(|(path, bytes)| {
                    let text = if path.ends_with("saved.prj") {
                        let project = feffit::xasdata::AthenaProject::read(&path).unwrap();
                        format!("{:?}", project.records)
                    } else {
                        String::from_utf8(bytes).unwrap()
                    };
                    let name = path.file_name().unwrap().to_string_lossy().into_owned();
                    (name, text)
                })
                .collect::<std::collections::BTreeMap<String, String>>()
        };
        let numbers = |text: &str| -> Vec<f64> {
            text.split(|c: char| c.is_whitespace() || ",;=()[]{}\"'".contains(c))
                .filter_map(|word| word.parse().ok())
                .collect()
        };
        let zeros = |text: &str| numbers(text).iter().filter(|v| **v == 0.0).count();

        let whole = written(None);
        for (writer, files) in WRITERS {
            let mut files = files
                .split(' ')
                .filter(|f| f.contains('.'))
                .map(|f| f.trim_matches(','));
            let missing = files.find(|f| !whole.keys().any(|name| name.ends_with(f)));
            assert!(
                missing.is_none(),
                "{writer}: {missing:?} of {:?}",
                whole.keys()
            );
        }
        /// A mark for a missing number that neither a comment of the file nor its
        /// first heading explains.
        fn unexplained(text: &str) -> Option<&str> {
            let (comments, rows): (Vec<_>, Vec<_>) = text.lines().partition(|l| l.starts_with('#'));
            let heading = rows.first().and_then(|l| l.split('\t').next());
            let told = comments.into_iter().filter(|l| !l.contains('\t'));
            let told = told.chain(heading.filter(|h| h.contains(" = ")));
            let told: Vec<&str> = told.flat_map(str::split_whitespace).collect();
            let mut words = rows.into_iter().flat_map(str::split_whitespace);
            words.find(|w| ["nan", "NaN", "n/a", "—"].contains(w) && !told.contains(w))
        }
        let mut wrong = Vec::new();
        for (name, text) in &whole {
            if let Some(mark) = unexplained(text) {
                wrong.push(format!("{name} does not say what {mark} means"));
            }
        }
        for column in names {
            let files = written(Some(column));
            for (name, text) in &files {
                if let Some(mark) = unexplained(text) {
                    wrong.push(format!("{column}: {name} does not say what {mark} means"));
                }
                let (had, has) = (zeros(&whole[name]), zeros(text));
                if has > had {
                    wrong.push(format!("{column}: {name} holds {} zero(s) more", has - had));
                }
            }
            for (file, held) in HELD {
                let made = files.iter().filter(|(name, _)| name.ends_with(file));
                for (name, text) in made {
                    if held.contains(&column) && !numbers(text).iter().any(|v| v.is_nan()) {
                        wrong.push(format!(
                            "{column}: {name} does not say that a number is missing"
                        ));
                    }
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
        std::fs::remove_dir_all(&bench.dir).unwrap();
    }
}

/// `foil_scan(0.0, 0.0)` with line `n` made `line` of what it was.
fn scan_with(n: usize, line: impl Fn(&str) -> String) -> String {
    let scan = foil_scan(0.0, 0.0);
    let lines = scan.lines().enumerate();
    lines
        .map(|(i, l)| if i + 1 == n { line(l) } else { l.to_owned() } + "\n")
        .collect()
}

/// A scan cut by a blank line, one with a row cut short, and one with a mark
/// where the detector gave no number; and what is told of each.
fn scans_left_out() -> [(&'static str, String, String); 3] {
    let rows = foil_scan(0.0, 0.0).lines().count() - 1;
    let marked = |l: &str| {
        let words: Vec<&str> = l.split(' ').collect();
        format!("{} {} ***** {}", words[0], words[1], words[3])
    };
    [
        (
            "cu.001",
            scan_with(500, |l| format!("\n{l}")),
            format!(
                "the data end at line 500 (blank): {} rows after it not read",
                rows - 498
            ),
        ),
        (
            "cu.002",
            scan_with(300, |l| l.split(' ').next().unwrap().to_owned()),
            "left out 1 row with fewer numbers than the 4 columns, first line 300".to_owned(),
        ),
        (
            "cu.003",
            scan_with(300, marked),
            format!("1 of {rows} point(s) have no finite number in column(s) it"),
        ),
    ]
}

/// The lines of `text` that tell what of the file at `path` was not read.
fn told_of<'a>(text: &'a str, path: &std::path::Path) -> Vec<&'a str> {
    let head = format!("{}: ", path.display());
    let lines = text.lines().filter_map(|l| l.split_once(&head));
    let words = lines.map(|(_, words)| words);
    let left_out = ["not read", "left out", "finite number", "guessed"];
    words
        .filter(|words| left_out.iter().any(|w| words.contains(w)))
        .collect()
}

/// What Open data does not read of the scan its columns are chosen on is told
/// for the header count and the columns that are set.
#[test]
fn open_data_tells_of_a_scan_read_in_part() {
    let scans = scans_left_out();
    let mut files = scans.each_ref().map(|(name, text, _)| (*name, &**text));
    files.sort();
    let dir = folder("cutopen", &files);
    let whole = dir.join("whole.dat");
    std::fs::write(&whole, foil_scan(0.0, 0.0)).unwrap();
    let mut h = harness();
    let ask = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| -> String {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let args = serde_json::from_value(args).unwrap();
        h.state_mut().apply_mcp_open_data(args, tx);
        h.state_mut().open_data.open = true;
        h.run();
        rx.try_recv().unwrap().unwrap()
    };
    let told = |h: &mut Harness<'static, XafsViewApp>, reply: &str, words: &str, is: bool| {
        assert_eq!(reply.contains(words), is, "{words} in {reply}");
        let shown = h.query_all_by_label(words).count();
        assert_eq!(shown, usize::from(is), "{words} beside {reply}");
    };
    for (name, _, words) in &scans {
        let reply = ask(
            &mut h,
            json!({"clear": true, "stage": [dir.join(name)], "mode": "transmission"}),
        );
        told(&mut h, &reply, words, true);
        let reply = ask(&mut h, json!({"clear": true, "stage": [whole]}));
        told(&mut h, &reply, words, false);
    }

    let (name, _, words) = &scans[0];
    ask(&mut h, json!({"clear": true, "stage": [dir.join(name)]}));
    let reply = ask(&mut h, json!({"header_lines": 499}));
    told(&mut h, &reply, words, false);
    let reply = ask(&mut h, json!({"header_lines": -1}));
    told(&mut h, &reply, words, true);

    let (name, _, words) = &scans[2];
    ask(&mut h, json!({"clear": true, "stage": [dir.join(name)]}));
    for (columns, is) in [
        (json!({"mode": "raw", "mu": "iref"}), false),
        (json!({"mode": "raw", "mu": "it"}), true),
        (
            json!({"mode": "fluorescence", "channels": ["iref"], "iref": "none"}),
            false,
        ),
        (json!({"mode": "transmission", "iref": "none"}), true),
    ] {
        let reply = ask(&mut h, columns);
        told(&mut h, &reply, words, is);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Each scan read in part is told once wherever scans are loaded, whether or
/// not a group came of it; one that dwelt on an energy has one point there.
#[test]
fn a_scan_read_in_part_is_told_where_it_is_loaded() {
    use crate::mcp::McpRequest;
    let [cut, short, marked] = scans_left_out();
    let dwelt = scan_with(300, |l| [l; 3].join("\n"));
    let energy = foil_scan(0.0, 0.0).lines().nth(299).unwrap().to_owned();
    let energy: f64 = energy.split(' ').next().unwrap().parse().unwrap();
    let told = format!("left out 2 points measured again at the same energy: {energy} eV");
    let scans = [cut, short, marked, ("cu.004", dwelt, told)];
    let dwelt_once = |h: &Harness<'static, XafsViewApp>, by: &str| {
        let groups = &h.state().session.groups;
        let g = groups.iter().find(|g| g.label == "cu_004").unwrap();
        assert_eq!(g.energy, groups[0].energy, "{by}");
        assert_eq!(g.mu, groups[0].mu, "{by}");
    };
    let files = scans.each_ref().map(|(name, text, _)| (*name, &**text));
    let whole = foil_scan(0.0, 0.0);
    let check = |text: &str, dir: &std::path::Path, by: &str| {
        for (name, _, words) in &scans {
            assert_eq!(told_of(text, &dir.join(name)), [words], "{by}: {text}");
        }
        let whole = told_of(text, &dir.join("whole.dat"));
        assert!(whole.is_empty(), "{by}: {whole:?}");
    };
    let load_data = |h: &mut Harness<'static, XafsViewApp>, paths: Vec<std::path::PathBuf>| {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let ctx = h.ctx.clone();
        h.state_mut()
            .handle_mcp_request(McpRequest::LoadData { paths, reply: tx }, &ctx);
        settle(h);
        let (Ok(told) | Err(told)) = rx.try_recv().unwrap();
        told
    };
    let paths = |dir: &std::path::Path| -> Vec<std::path::PathBuf> {
        let names = ["whole.dat"]
            .into_iter()
            .chain(scans.each_ref().map(|s| s.0));
        names.map(|name| dir.join(name)).collect()
    };

    for by in ["load_data one by one", "load_data at once", "Autobk Start"] {
        let dir = folder("cutload", &files);
        std::fs::write(dir.join("whole.dat"), &whole).unwrap();
        let mut h = harness();
        match by {
            "Autobk Start" => load(&mut h, &paths(&dir)),
            "load_data at once" => {
                let reply = load_data(&mut h, paths(&dir));
                check(&reply, &dir, by);
            }
            _ => {
                let replies = paths(&dir).into_iter().map(|p| load_data(&mut h, vec![p]));
                let replies: Vec<String> = replies.collect();
                check(&replies.join("\n"), &dir, by);
            }
        }
        check(&h.state().status.text(None), &dir, by);
        assert_eq!(labels(&h)[..3], ["whole", "cu_001", "cu_002"], "{by}");
        dwelt_once(&h, by);
        std::fs::remove_dir_all(dir).unwrap();
    }

    let dir = folder("cutwatch", &[("whole.dat", &whole)]);
    let mut h = harness();
    load(&mut h, &[dir.join("whole.dat")]);
    let mut watch = |action: &str| {
        let args = json!({"action": action, "dir": dir, "pattern": "cu", "interval": 3600});
        let args = serde_json::from_value(args).unwrap();
        let app = h.state_mut();
        let told = app
            .watcher
            .apply_mcp(&app.session.groups, app.import.as_ref(), &args);
        settle(&mut h);
        told.unwrap()
    };
    watch("start");
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    watch("check");
    watch("stop");
    let status = watch("status");
    check(&status, &dir, "watcher");
    check(&h.state().status.text(None), &dir, "watcher");
    dwelt_once(&h, "watcher");
    std::fs::remove_dir_all(dir).unwrap();
}

/// `scan` with its energies written in keV.
fn in_kev(scan: &str) -> String {
    let line = |l: &str| match l.split_once(' ') {
        Some((e, rest)) if !l.starts_with('#') => {
            let e: f64 = format!("{e}e-3").parse().unwrap();
            format!("{e} {rest}\n")
        }
        _ => format!("{l}\n"),
    };
    scan.lines().map(line).collect()
}

/// `check` what two scans are loaded as, and told of, by each way they come
/// in: `load_data`, Autobk Start and the watcher.
fn loaded_each_way(
    test: &str,
    files: [(&str, &str); 2],
    check: impl Fn(&Harness<'static, XafsViewApp>, &str, &str),
) {
    let load_data = |h: &mut Harness<'static, XafsViewApp>, paths: Vec<std::path::PathBuf>| {
        output_files::ask(h, |reply| crate::mcp::McpRequest::LoadData { paths, reply }).unwrap()
    };
    for by in ["load_data one by one", "load_data at once", "Autobk Start"] {
        let dir = folder(test, &files);
        let paths = files.map(|(name, _)| dir.join(name));
        let mut h = harness();
        let reply = match by {
            "Autobk Start" => {
                load(&mut h, &paths);
                h.state().status.text(None)
            }
            "load_data at once" => load_data(&mut h, paths.to_vec()),
            _ => paths.map(|p| load_data(&mut h, vec![p])).join("\n"),
        };
        check(&h, &reply, by);
        std::fs::remove_dir_all(dir).unwrap();
    }

    let [first, (second, scan)] = files;
    let dir = folder(test, &[first]);
    let mut h = harness();
    load(&mut h, &[dir.join(first.0)]);
    let mut watch = |action: &str| {
        let pattern = second.split('.').next().unwrap();
        let args = json!({"action": action, "dir": dir, "pattern": pattern, "interval": 3600});
        let args = serde_json::from_value(args).unwrap();
        let app = h.state_mut();
        let told = app
            .watcher
            .apply_mcp(&app.session.groups, app.import.as_ref(), &args);
        settle(&mut h);
        told.unwrap()
    };
    watch("start");
    std::fs::write(dir.join(second), scan).unwrap();
    watch("check");
    watch("stop");
    let status = watch("status");
    check(&h, &status, "watcher");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A scan with its energies in keV makes the group the same scan in eV does,
/// and is told of, wherever it is loaded, whatever is loaded beside it and
/// whatever a few of its rows hold.
#[test]
fn a_scan_in_kev_is_the_one_in_ev_where_it_is_loaded() {
    let scan = foil_scan(0.0, 0.0);
    let (header, rows) = scan.split_once('\n').unwrap();
    let bad_rows = [
        ("", ""),
        ("0 0 0 0\n", "0 0 0 0\n0 0 0 0\n"),
        ("", "9999000 100000 50000 25000\n"),
    ];
    for (before, after) in bad_rows {
        let ev = format!("{header}\n{before}{rows}{after}");
        let kev = in_kev(&ev);
        let told = "kev.dat: energies guessed to be in keV, converted to eV";
        let files = [("ev.dat", &*ev), ("kev.dat", &kev)];
        loaded_each_way("kevload", files, |h, reply, by| {
            let reduced = by == "Autobk Start";
            let by = format!("{by}, {before:?} {after:?}");
            let groups = &h.state().session.groups;
            assert_eq!(labels(h), ["ev", "kev"], "{by}");
            let [ev, kev] = [0, 1].map(|i| {
                let g = &groups[i];
                let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
                assert!(g.chi.is_some() || !reduced, "{by}: {}", g.label);
                (g.e0, bits(&g.energy), bits(&g.mu), g.chi.clone())
            });
            assert!(ev == kev, "{by}");
            for text in [&*h.state().status.text(None), reply] {
                assert_eq!(text.matches("guessed").count(), 1, "{by}: {text}");
                assert!(text.contains(told), "{by}: {text}");
            }
        });
    }
}

/// A file with one column beside its energies, whatever that is called, is
/// read as a μ(E) wherever it is loaded.
#[test]
fn a_two_column_scan_is_read_as_mu_where_it_is_loaded() {
    let rows: Vec<&str> = CU_XMU.lines().filter(|l| !l.starts_with('#')).collect();
    let (e, mu): (Vec<f64>, Vec<f64>) = rows
        .iter()
        .map(|l| {
            let mut w = l.split_whitespace().map(|w| w.parse::<f64>().unwrap());
            (w.next().unwrap(), w.next().unwrap())
        })
        .unzip();
    for header in ["", "# energy i0\n", "# energy it\n", "# energy counts\n"] {
        let scan = format!("{header}{}\n", rows.join("\n"));
        loaded_each_way(
            "twocol",
            [("a.dat", &scan), ("b.dat", &scan)],
            |h, _, by| {
                assert_eq!(labels(h), ["a", "b"], "{header:?} {by}");
                for g in h.state().session.groups.iter() {
                    assert_eq!((&g.energy, &g.mu), (&e, &mu), "{header:?} {by}");
                }
            },
        );
    }
}

/// No guess gives I₀ and Iₜ one column, or either the energies'; a role the
/// file has no column for stands as "none", and a scan is not built without it.
#[test]
fn a_role_with_no_column_left_is_none() {
    use egui::accesskit::Role::ComboBox;
    let mut h = harness();
    let cases = [
        ("", "0.5", "raw: energy 0:col1, mu 1:col2"),
        ("# energy xmu", "0.5", "raw: energy 0:energy, mu 1:xmu"),
        (
            "# counts energy",
            "900#",
            "raw: energy 1:energy, mu 0:counts",
        ),
        (
            "",
            "0.5 0.4",
            "transmission: energy 0:col1, i0 1:col2, it 2:col3",
        ),
        (
            "# energy it monitor",
            "0.5 0.4",
            "transmission: energy 0:energy, i0 2:monitor, it 1:it",
        ),
        (
            "# energy detector i0",
            "0.5 0.4",
            "transmission: energy 0:energy, i0 2:i0, it 1:detector",
        ),
        (
            "# monitor detector energy",
            "0.5 900#",
            "transmission: energy 2:energy, i0 1:detector, it 0:monitor",
        ),
        ("", "", "raw: energy 0:col1, mu none"),
    ];
    for (i, (header, row, mode)) in cases.into_iter().enumerate() {
        let row = |i: u32| format!("{i} {row}\n").replace('#', &i.to_string());
        let rows: String = (1..9).map(row).collect();
        let name = format!("{i}.dat");
        let dir = folder("roleguess", &[(&name, &format!("{header}\n{rows}"))]);
        let staged = json!({"clear": true, "stage": [dir.join(name)]});
        let reply = open_data(&mut h, staged).unwrap();
        assert!(reply.contains(&format!("\nmode: {mode}\n")), "{reply}");
        std::fs::remove_dir_all(dir).unwrap();
    }
    let mu = h.get_by_role_and_label(ComboBox, "μ column").value();
    assert_eq!(mu.as_deref(), Some("none"));

    let one = "8900\n9000\n9100\n9200\n9300\n";
    let two = "8900 1\n9000 1\n9100 2\n9200 2\n9300 2\n";
    let dir = folder("rolenone", &[("one.dat", one), ("two.dat", two)]);
    let paths = vec![dir.join("one.dat")];
    let told = output_files::ask(&mut h, |reply| crate::mcp::McpRequest::LoadData {
        paths,
        reply,
    });
    assert!(told.unwrap_err().contains("Raw mode needs a μ column"));
    let staged = json!({"clear": true, "stage": [dir.join("two.dat")], "mode": "transmission"});
    let reply = open_data(&mut h, staged).unwrap();
    let mode = "\nmode: transmission: energy 0:col1, i0 1:col2, it none\n";
    assert!(reply.contains(mode), "{reply}");
    let refused = open_data(&mut h, json!({"start": true})).unwrap_err();
    assert!(
        refused.contains("Transmission mode needs an It column"),
        "{refused}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A header count that takes a picked column away has it guessed again beside
/// the picks that stay.
#[test]
fn a_column_taken_away_is_not_guessed_onto_the_other_pick() {
    let text = format!("{}{}", "8900 3 2 1\n".repeat(4), "9000 3 2\n".repeat(8));
    let dir = folder("rolepicks", &[("a.dat", &text)]);
    let mut h = harness();
    let staged = json!({"stage": [dir.join("a.dat")], "i0": "2", "it": "3"});
    let reply = open_data(&mut h, staged).unwrap();
    assert!(reply.contains("i0 2:col3, it 3:col4"), "{reply}");
    let reply = open_data(&mut h, json!({"header_lines": 4})).unwrap();
    assert!(reply.contains("i0 2:col3, it 1:col2"), "{reply}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Only what was picked by hand holds a column: a guess makes way for it, for
/// the energies and for the guess before it, whichever call or list the pick
/// came by, and two picks may share a column.
#[test]
fn a_guess_makes_way_for_a_pick() {
    let row = |i: i32| format!("{}", 8900 + i);
    let table = |header: &str, row: &dyn Fn(i32) -> String| {
        let rows: String = (0..9).map(|i| row(i) + "\n").collect();
        format!("{header}{rows}")
    };
    let middle = table("", &|i| format!("5 {} 3", row(i)));
    let mu_first = table("", &|i| format!("0.5 {}", row(i)));
    let plain = table("", &|i| format!("{} 5 3", row(i)));
    let foil = table("# energy i0 it iref if\n", &|i| {
        format!("{} 5 3 2 1", row(i))
    });
    let foil_only = table("# energy i0 iref\n", &|i| format!("{} 5 2", row(i)));
    let fluo = table("# Energy I0 If\n", &|i| format!("{} 5 1", row(i)));
    let cases: [(&str, serde_json::Value, &str); 21] = [
        (
            &middle,
            json!({"energy": "1"}),
            "transmission: energy 1:col2, i0 0:col1, it 2:col3",
        ),
        (
            &middle,
            json!({"i0": "0"}),
            "transmission: energy 1:col2, i0 0:col1, it 2:col3",
        ),
        (
            &mu_first,
            json!({"energy": "1"}),
            "raw: energy 1:col2, mu 0:col1",
        ),
        (
            &mu_first,
            json!({"mu": "0"}),
            "raw: energy 1:col2, mu 0:col1",
        ),
        (
            &plain,
            json!({"channels": ["2"], "mu": "1"}),
            "transmission: energy 0:col1, i0 1:col2, it 2:col3",
        ),
        (
            &plain,
            json!({"it": "1"}),
            "transmission: energy 0:col1, i0 2:col3, it 1:col2",
        ),
        (
            &plain,
            json!({"i0": "2"}),
            "transmission: energy 0:col1, i0 2:col3, it 1:col2",
        ),
        (
            &plain,
            json!({"iref": "2"}),
            "transmission: energy 0:col1, i0 1:col2, it none",
        ),
        (
            &plain,
            json!({"i0": "1", "it": "1"}),
            "transmission: energy 0:col1, i0 1:col2, it 1:col2",
        ),
        (
            &plain,
            json!({"energy": "1", "i0": "1"}),
            "transmission: energy 1:col2, i0 1:col2, it 2:col3",
        ),
        (
            &plain,
            json!({"mode": "fluorescence", "channels": ["1"]}),
            "fluorescence: energy 0:col1, i0 2:col3, channels [1:col2]",
        ),
        (
            &foil,
            json!({"mode": "reference"}),
            "reference: energy 0:energy, it 2:it, iref 3:iref",
        ),
        (
            &foil,
            json!({"mode": "reference", "it": "iref"}),
            "reference: energy 0:energy, it 3:iref, iref none",
        ),
        (
            &foil,
            json!({"mode": "reference", "energy": "iref"}),
            "reference: energy 3:iref, it 2:it, iref none",
        ),
        (
            &foil,
            json!({"mode": "reference", "it": "iref", "iref": "iref"}),
            "reference: energy 0:energy, it 3:iref, iref 3:iref",
        ),
        (
            &foil,
            json!({"mode": "fluorescence"}),
            "fluorescence: energy 0:energy, i0 1:i0, channels [4:if]",
        ),
        (
            &foil,
            json!({"mode": "fluorescence", "i0": "if"}),
            "fluorescence: energy 0:energy, i0 4:if, channels []",
        ),
        (
            &foil,
            json!({"mode": "fluorescence", "i0": "if", "channels": ["if"]}),
            "fluorescence: energy 0:energy, i0 4:if, channels [4:if]",
        ),
        (
            &foil_only,
            json!({}),
            "transmission: energy 0:energy, i0 1:i0, it none",
        ),
        (
            &fluo,
            json!({}),
            "fluorescence: energy 0:Energy, i0 1:I0, channels [2:If]",
        ),
        (
            &fluo,
            json!({"mode": "transmission"}),
            "transmission: energy 0:Energy, i0 1:I0, it none",
        ),
    ];
    let mut h = harness();
    for (i, (text, picks, mode)) in cases.into_iter().enumerate() {
        let name = format!("{i}.dat");
        let dir = folder("makeway", &[(&name, text)]);
        let staged = json!({"clear": true, "stage": [dir.join(name)]});
        open_data(&mut h, staged).unwrap();
        let reply = open_data(&mut h, picks.clone()).unwrap();
        let line = format!("\nmode: {mode}\n");
        assert!(reply.contains(&line), "{i} {picks}: {reply}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// The columns picked in the window hold through another header count, and the
/// rest, the mode too, is what the labels then read say.
#[test]
fn a_header_count_changes_the_guesses_and_not_the_picks() {
    use egui::accesskit::Role::ComboBox;
    let scan = |head: &str| {
        let rows: String = (0..9).map(|i| format!("5 {} 3 2 1\n", 8900 + i)).collect();
        format!("{head}{rows}")
    };
    let counted = scan("573\n# i0 energy it iref if\n");
    let labelled = scan("1 2 3 4 5\n# i0 energy it iref if\n");
    let files = [("counted.dat", &*counted), ("labelled.dat", &labelled)];
    let dir = folder("headerpicks", &files);
    let mut h = harness();
    let mode = |reply: &str| {
        let line = reply.lines().find_map(|l| l.strip_prefix("mode: "));
        line.unwrap().to_owned()
    };
    let wanted = "transmission: energy 1:energy, i0 0:i0, it 2:it";
    let staged = json!({"stage": [dir.join("counted.dat")]});
    let opened = mode(&open_data(&mut h, staged).unwrap());
    assert_eq!(opened, "raw: energy 0:col1, mu none");
    let read = open_data(&mut h, json!({"header_lines": 1})).unwrap();
    assert_eq!(mode(&read), wanted);

    let staged = json!({"clear": true, "stage": [dir.join("labelled.dat")]});
    open_data(&mut h, staged).unwrap();
    let mut pick = |list: &str, entry: &str| {
        h.get_by_role_and_label(ComboBox, list).scroll_to_me();
        h.run();
        h.get_by_role_and_label(ComboBox, list).click();
        h.run();
        h.get_all_by_label(entry).last().unwrap().click();
        h.run();
        mode(&open_data(&mut h, json!({})).unwrap())
    };
    let picked = pick("Iₜ", "col4");
    assert_eq!(picked, "transmission: energy 0:col1, i0 1:col2, it 3:col4");
    let picked = pick("Energy", "col2");
    assert_eq!(picked, "transmission: energy 1:col2, i0 0:col1, it 3:col4");
    let read = open_data(&mut h, json!({"header_lines": 1})).unwrap();
    let kept = "transmission: energy 1:energy, i0 0:i0, it 3:iref";
    assert_eq!(mode(&read), kept);
    assert!(read.contains("\nreference foil kept: none\n"), "{read}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The reply to an `open_data` call.
fn open_data(
    h: &mut Harness<'static, XafsViewApp>,
    args: serde_json::Value,
) -> Result<String, String> {
    let args = serde_json::from_value(args).unwrap();
    output_files::ask(h, |reply| crate::mcp::McpRequest::OpenData { args, reply })
}

/// The unit chosen for the energies stays with the column it was chosen for:
/// another column, and another file, starts with what its own numbers show.
#[test]
fn an_energy_unit_is_chosen_for_one_column_of_one_file() {
    use egui::accesskit::Role::ComboBox;
    // A scan with its energies in both units.
    let both = |unit: &str| -> String {
        let rows = foil_scan(0.0, 0.0);
        let rows = rows.lines().skip(1).map(|l| {
            let (e, rest) = l.split_once(' ').unwrap();
            let e: f64 = e.parse().unwrap();
            format!("{} {e} {rest}\n", e / 1000.0)
        });
        format!(
            "# title\n# energy_{unit} set i0 it iref\n{}",
            rows.collect::<String>()
        )
    };
    let files = [("a.dat", &*both("kev")), ("b.dat", &both("kev"))];
    let dir = folder("energyunit", &files);
    let mut h = harness();
    let ask = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let args = serde_json::from_value(args).unwrap();
        h.state_mut().apply_mcp_open_data(args, tx);
        h.run();
        rx.try_recv().unwrap()
    };
    let check = |h: &mut Harness<'static, XafsViewApp>, unit: &str, by: &str| {
        let reply = ask(h, json!({})).unwrap();
        let line = format!("\nenergy unit: {unit}\n");
        assert!(reply.contains(&line), "{by}: {reply}");
        let shown = h.get_by_role_and_label(ComboBox, "Energy unit").value();
        assert_eq!(shown.as_deref(), Some(unit), "{by}");
    };
    let pick = |h: &mut Harness<'static, XafsViewApp>, list: &str, entry: &str| {
        h.get_by_role_and_label(ComboBox, list).scroll_to_me();
        h.run();
        h.get_by_role_and_label(ComboBox, list).click();
        h.run();
        h.get_all_by_label(entry).last().unwrap().click();
        h.run();
    };
    ask(
        &mut h,
        json!({"stage": [dir.join("a.dat"), dir.join("b.dat")]}),
    )
    .unwrap();
    check(&mut h, "auto (keV)", "staged");
    for unit in ["eV", "keV", "auto (keV)", "eV"] {
        pick(&mut h, "Energy unit", unit);
        check(&mut h, unit, "picked");
    }
    pick(&mut h, "Energy", "energy_kev");
    check(&mut h, "eV", "the same column picked");
    ask(&mut h, json!({"header_lines": 3, "energy": "0"})).unwrap();
    check(&mut h, "eV", "another header count");
    ask(&mut h, json!({"header_lines": -1})).unwrap();
    pick(&mut h, "Energy", "set");
    check(&mut h, "auto (eV)", "another column picked");

    for (given, unit) in [
        (json!({"energy_unit": "KEV"}), "keV"),
        (json!({"energy": "set"}), "keV"),
        (json!({"energy": "energy_kev"}), "auto (keV)"),
        (json!({"energy": "set", "energy_unit": "keV"}), "keV"),
        (json!({"energy_unit": "auto"}), "auto (eV)"),
        (json!({"energy_unit": "ev"}), "eV"),
    ] {
        ask(&mut h, given.clone()).unwrap();
        check(&mut h, unit, &given.to_string());
    }
    let wrong = json!({"energy": "energy_kev", "energy_unit": "MeV", "mode": "raw"});
    let refused = ask(&mut h, wrong).unwrap_err();
    assert_eq!(refused, "unknown energy_unit \"MeV\"; one of auto, eV, keV");
    check(&mut h, "eV", "refused");
    let kept = ask(&mut h, json!({})).unwrap();
    assert!(kept.contains("mode: transmission: energy 1:set"), "{kept}");

    ask(&mut h, json!({"unstage": [dir.join("a.dat")]})).unwrap();
    check(&mut h, "auto (keV)", "another file");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A unit chosen by hand holds for every file read with that format, whatever
/// their numbers show, and is no guess to tell of.
#[test]
fn an_energy_unit_chosen_holds_for_every_file() {
    let ev = foil_scan(0.0, 0.0);
    // Steps too coarse, and an order the numbers alone do not explain.
    let head = "# col1 i0 it iref";
    let kev = in_kev(&ev);
    let rows: Vec<&str> = kev.lines().skip(1).collect();
    let falling = |head: &str| {
        let rows: Vec<&str> = rows.iter().rev().copied().collect();
        format!("{head}\n{}\n", rows.join("\n"))
    };
    let falling = falling(head);
    let rising = format!("{head}\n{}\n", rows.join("\n"));
    let files = [("a.dat", &*falling), ("b.dat", &rising)];
    let energies = |h: &Harness<'static, XafsViewApp>, name: &str| {
        let groups = &h.state().session.groups;
        groups.iter().find(|g| g.label == name).unwrap().energy[0]
    };
    let first = 1000.0 * rows[0].split(' ').next().unwrap().parse::<f64>().unwrap();
    for (unit, [a, b, c], guesses) in [
        ("auto", [first / 1000.0, first, first], 2),
        ("eV", [first / 1000.0; 3], 0),
        ("keV", [first; 3], 0),
    ] {
        let dir = folder("unitforall", &files);
        let mut h = harness();
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let args = json!({
            "stage": [dir.join("a.dat"), dir.join("b.dat")], "energy_unit": unit,
            "mode": "transmission", "i0": "1", "it": "2", "start": true,
        });
        let args = serde_json::from_value(args).unwrap();
        h.state_mut().apply_mcp_open_data(args, tx);
        settle(&mut h);
        let mut watch = |action: &str| {
            let args = json!({
                "action": action, "dir": dir, "pattern": "c", "interval": 3600, "align": false,
            });
            let args = serde_json::from_value(args).unwrap();
            let app = h.state_mut();
            let told = app
                .watcher
                .apply_mcp(&app.session.groups, app.import.as_ref(), &args);
            settle(&mut h);
            told.unwrap()
        };
        watch("start");
        std::fs::write(dir.join("c.dat"), &rising).unwrap();
        watch("check");
        watch("stop");
        for (name, own) in [("a", a), ("b", b), ("c", c)] {
            let read = energies(&h, name);
            assert!(
                (read - own).abs() < 1e-9 * own,
                "{unit} {name}: {read} {own}"
            );
        }
        let log = h.state().status.text(None);
        assert_eq!(log.matches("guessed").count(), guesses, "{unit}: {log}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// What of a plotted file is not on the graph is told in the file list, the
/// log and the tool's reply, for as long as it is so.
#[test]
fn a_plotted_file_read_in_part_is_told() {
    const CUT: &str = "# k chi\n1 0.1\n2 0.2\n\n3 0.1\n4 0.1\n";
    let result = "# x-axis: k\n\n# curve 1: a\n0 1\n1 2\n\n# curve 2: b\n0 1\n1\n\n\
                  # curve 3: c\n0 1\n1 NaN\n2 3\n";
    let [.., (_, scan, it)] = scans_left_out();
    let files = [
        ("cutk.chi", CUT),
        ("saved.result", result),
        ("i0.000", &scan),
        ("mu.000", &scan),
        ("few.xmu", "# e mu\n8900 0.1\n\n8910 0.1\n"),
    ];
    let dir = folder("cutplot", &files);
    let mut h = harness();
    h.state_mut().session.folders.data_dir = Some(dir.clone());
    let ask = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let ctx = h.ctx.clone();
        let args = serde_json::from_value(args).unwrap();
        let told = h.state_mut().apply_mcp_plot_data(&ctx, args).unwrap();
        h.run();
        told
    };
    let cut = "the data end at line 4 (blank): 2 rows after it not read";
    let b = "left out 1 row with fewer numbers than the 2 columns, first line 9";
    let c = "1 of 3 point(s) have no finite number in column(s) col2";
    for (item, file, told) in [
        ("I₀", "i0.000", vec![]),
        ("Transmission", "mu.000", vec![("", &*it)]),
        ("k.chi", "cutk.chi", vec![("", cut)]),
        (
            "result",
            "saved.result",
            vec![("curve \"b\": ", b), ("curve \"c\": ", c)],
        ),
    ] {
        ask(&mut h, json!({"graph_item": item}));
        click(&mut h, "ADD or DEL Data Files…");
        for name in [file, "=>", "OK"] {
            click(&mut h, name);
        }
        let reply = ask(&mut h, json!({}));
        let log = h.state().status.text(None);
        let path = dir.join(file);
        let (told, shown): (Vec<_>, Vec<_>) =
            told.iter().map(|(of, w)| (format!("{of}{w}"), w)).unzip();
        assert_eq!(told_of(&log, &path), told);
        assert_eq!(told_of(&reply.replace("; ", "\n"), &path), told, "{reply}");
        for words in shown {
            h.get_by_label(words);
        }
    }

    ask(&mut h, json!({"graph_item": "norm"}));
    click(&mut h, "ADD or DEL Data Files…");
    for name in ["few.xmu", "=>", "OK"] {
        click(&mut h, name);
    }
    let log = h.state().status.text(None);
    let refused = told_of(&log, &dir.join("few.xmu"));
    let few = "; the data end at line 3 (blank): 1 row after it not read";
    assert!(refused[0].ends_with(few) && refused.len() == 1, "{log}");

    // A changed k weight reads the file again.
    std::fs::write(dir.join("cutk.chi"), CUT.replace("\n\n", "\n")).unwrap();
    let reply = ask(&mut h, json!({"kweight": 1}));
    assert!(told_of(&reply, &dir.join("cutk.chi")).is_empty(), "{reply}");
    assert!(h.query_by_label(cut).is_none());
    h.get_by_label(&it);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A plotted file with its energies in keV draws the curve the same file in eV
/// does, from the first energy up or from the last down, and is told of. Going
/// down with no name for its energies it shows no unit and is drawn as written.
#[test]
fn a_file_in_kev_is_plotted_as_the_same_file_in_ev() {
    use crate::plot_files::{GraphItem, Monitor, RawChannel, load_trace};
    let policy = feffit::xasdata::MonitorPolicy::AsRecorded;
    let note = "energies guessed to be in keV, converted to eV";
    let scan = foil_scan(0.0, 0.0);
    let rows = scan.lines().skip(1).map(|l| {
        let of: Vec<f64> = l.split(' ').map(|n| n.parse().unwrap()).collect();
        format!("{} {}\n", of[0], (of[1] / of[2]).ln())
    });
    let mu = format!("# energy mu\n{}", rows.collect::<String>());
    let falling = |scan: &str| {
        let (head, rows) = scan.split_once('\n').unwrap();
        let rows: Vec<&str> = rows.lines().rev().collect();
        format!("{head}\n{}\n", rows.join("\n"))
    };
    let raw = |ch| GraphItem::Raw(ch);
    let of_scan = [
        raw(RawChannel::Monitor(Monitor::I0)),
        raw(RawChannel::Transmission),
    ];
    let of_mu = [
        GraphItem::XmuF,
        GraphItem::XmuNorm,
        GraphItem::XmuD1,
        GraphItem::XmuD2,
    ];
    for (ev, items) in [(&scan, &of_scan[..]), (&mu, &of_mu)] {
        for ev in [ev.clone(), falling(ev)] {
            let kev = in_kev(&ev);
            let bare = |scan: &str| scan.replacen("energy", "col1", 1);
            let files = [
                ("ev", &*ev),
                ("kev", &kev),
                ("barekev", &bare(&kev)),
                ("bareev", &bare(&ev)),
            ];
            let dir = folder("kevcurves", &files);
            let falls = ev != scan && ev != mu;
            for &item in items {
                let read = |name: &str| load_trace(&dir.join(name), item, 0, policy);
                let of = |name: &str| {
                    let t = read(name).unwrap();
                    ((t.x, t.y), t.left_out)
                };
                let (of_ev, told) = of("ev");
                let by = format!("{}, falling: {falls}", item.label());
                assert_eq!(told, None, "{by}");
                assert_eq!(of("kev"), (of_ev.clone(), Some(note.to_owned())), "{by}");
                assert_eq!(of("bareev"), (of_ev.clone(), None), "{by}");
                if !falls {
                    let of_bare = of("barekev");
                    assert_eq!(of_bare, (of_ev, Some(note.to_owned())), "{by}");
                } else if item != GraphItem::XmuNorm {
                    let of_bare = of("barekev");
                    assert_eq!(of_bare.1, None, "{by}");
                    assert!(of_bare.0.0.iter().all(|e| *e < 100.0), "{by}");
                }
            }
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    let dir = folder("kevplot", &[("kev.000", &*in_kev(&scan))]);
    let mut h = harness();
    h.state_mut().session.folders.data_dir = Some(dir.clone());
    let ask = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let ctx = h.ctx.clone();
        let args = serde_json::from_value(args).unwrap();
        let told = h.state_mut().apply_mcp_plot_data(&ctx, args).unwrap();
        h.run();
        told
    };
    ask(&mut h, json!({"graph_item": "Transmission"}));
    click(&mut h, "ADD or DEL Data Files…");
    for name in ["kev.000", "=>", "OK"] {
        click(&mut h, name);
    }
    h.get_by_label(note);
    let path = dir.join("kev.000");
    assert_eq!(told_of(&h.state().status.text(None), &path), [note]);
    let reply = ask(&mut h, json!({}));
    assert_eq!(told_of(&reply.replace("; ", "\n"), &path), [note]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A theory standard read in part is told in the reply and in the log.
#[test]
fn a_theory_read_in_part_is_told() {
    let text = "# k chi\n0 0.1\n1 0.2\n# end\n2 0.1\n";
    let dir = folder(
        "cuttheory",
        &[("chi.dat", text), ("one.dat", "# k\n0\n1\n")],
    );
    let mut h = harness();
    let mut theory = |name: &str| {
        let args = serde_json::from_value(json!({"path": dir.join(name)})).unwrap();
        h.state_mut().apply_mcp_theory(&args)
    };
    let words = "the data end at line 4 (\"# end\"): 1 row after it not read";
    let reply = theory("chi.dat").unwrap();
    assert_eq!(told_of(&reply, &dir.join("chi.dat")), [words], "{reply}");
    assert!(reply.contains("chi.dat (2 points)"), "{reply}");
    let refused = theory("one.dat").unwrap_err();
    assert_eq!(refused, "Theory open failed: no numeric data rows found");
    let log = h.state().status.text(None);
    assert_eq!(told_of(&log, &dir.join("chi.dat")), [words], "{log}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A theory file gives the background of one whose k rises, whatever order its
/// rows have, picked in the window or named to `theory`; of a k it has twice
/// both points stay, in the file's order.
#[test]
fn a_theory_file_is_sorted_by_k() {
    use crate::app::ui_tests::output_files::ask;
    let mut rows: Vec<(f64, f64)> = (0..=400)
        .map(|i| 0.05 * f64::from(i))
        .map(|k| (k, (4.4 * k).sin() / (1.0 + k)))
        .collect();
    rows.insert(61, (rows[60].0, 0.5));
    let rising = rows.clone();
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    let falling = rows;
    let mut mixed = rising.clone();
    mixed.swap(100, 140);

    let dir = folder("theoryorder", &[("a.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("a.dat")]);
    h.state_mut().tab = Tab::Autobk;
    h.state_mut().session.current = Some(0);
    h.run();
    let mut chi = |theory: Option<(&str, bool)>| {
        if let Some((name, by_hand)) = theory {
            let path = dir.join(name);
            if by_hand {
                crate::desktop::PICKED.set(Some(path));
                click(&mut h, "Load…");
            } else {
                let args = serde_json::from_value(json!({ "path": path })).unwrap();
                h.state_mut().apply_mcp_theory(&args).unwrap();
            }
            let read = h.state().reduction.theory.as_ref().unwrap();
            let read: Vec<_> = read.k.iter().copied().zip(read.chi.clone()).collect();
            assert_eq!(read, rising, "{theory:?}");
        }
        let run = ask(&mut h, |reply| crate::mcp::McpRequest::RunAutobk { reply });
        assert!(run.is_ok(), "{theory:?}: {run:?}");
        h.state().session.groups[0].chi.clone().unwrap()
    };
    let without = chi(None);
    for (name, rows) in [
        ("rising.chi", &rising),
        ("falling.chi", &falling),
        ("mixed.chi", &mixed),
    ] {
        let text: String = rows.iter().map(|(k, chi)| format!("{k} {chi}\n")).collect();
        std::fs::write(dir.join(name), text).unwrap();
    }
    let expected = chi(Some(("rising.chi", true)));
    assert_ne!(expected, without);
    for name in ["falling.chi", "mixed.chi"] {
        for by_hand in [true, false] {
            assert_eq!(chi(Some((name, by_hand))), expected, "{name} {by_hand}");
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A column file is read where what was not read of it is put in words.
#[test]
fn column_files_are_read_in_one_place() {
    let readers = ["ColumnFile::from_", "read_chi_dat("];
    let elsewhere = crate::outputs::found_outside("import.rs", &readers);
    assert!(elsewhere.is_empty(), "{elsewhere:#?}");
}

/// A curve with no height cannot be brought to the others' height, and is named.
#[test]
fn same_height_names_the_curves_it_leaves_as_they_are() {
    use crate::plot_files::GraphItem;
    let text = "# curve 1: edge\n0 1\n1 2\n\n# curve 2: flat\n0 3\n1 3\n";
    let dir = folder("flatcurve", &[("two.result", text)]);
    let mut h = harness();
    h.state_mut().session.folders.data_dir = Some(dir.clone());
    plot_data(&mut h, json!({"graph_item": "result"}));
    click(&mut h, "ADD or DEL Data Files…");
    for name in ["two.result", "=>", "OK"] {
        click(&mut h, name);
    }
    let check = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value, left: &str| {
        let ctx = h.ctx.clone();
        let call = serde_json::from_value(args.clone()).unwrap();
        let reply = h.state_mut().apply_mcp_plot_data(&ctx, call).unwrap();
        h.run();
        let all = h.query_all_by_label_contains("no height to scale by");
        let shown: Vec<String> = all
            .map(|n| n.accesskit_node().value().unwrap_or_default())
            .collect();
        let told = format!("Left unscaled, with no height to scale by: {left}");
        let told: Vec<String> = (!left.is_empty()).then_some(told).into_iter().collect();
        assert_eq!(shown, told, "{args}");
        let said: Vec<&str> = reply
            .split("; ")
            .filter(|s| s.contains("height to scale by"))
            .collect();
        assert_eq!(said, told, "{args}: {reply}");
    };
    check(&mut h, json!({}), "");
    check(&mut h, json!({"same_height": true}), "flat");
    click(&mut h, "3D lines");
    check(&mut h, json!({}), "flat");
    check(&mut h, json!({"same_height": false}), "");
    click(&mut h, "Same height");
    check(&mut h, json!({}), "flat");
    click(&mut h, "2D");

    check(&mut h, json!({"action": "clear"}), "");
    let (x, flat, rising) = (vec![0.0, 1.0], vec![2.0, 2.0], vec![1.0, 3.0]);
    for (data, left) in [(&flat, "fit data, fit model"), (&rising, "")] {
        h.state_mut().plot_data.set_fit_overlay(
            "fit".to_owned(),
            GraphItem::FitR,
            x.clone(),
            data.clone(),
            rising.clone(),
            2,
        );
        check(&mut h, json!({}), left);
        click(&mut h, "3D lines");
        check(&mut h, json!({}), "");
        click(&mut h, "2D");
        check(&mut h, json!({"show_fit": false}), "");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A scan that ends inside the alignment range, 50 eV past the edge, is told
/// with its shift, in the log and to `status`; one that ends past it is not.
#[test]
fn a_scan_watched_and_aligned_over_less_than_the_range_is_told() {
    let dir = folder("watchrange", &[("cu.000", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.000")]);
    let e0 = h.state().session.groups[0].e0.unwrap();
    let up_to = |past: f64| -> String {
        let energy = |l: &str| l.split_whitespace().next()?.parse::<f64>().ok();
        let kept = CU_XMU.lines();
        let kept = kept.filter(|l| energy(l).is_none_or(|e| e <= e0 + past));
        kept.collect::<Vec<_>>().join("\n")
    };
    let call = |h: &mut Harness<'static, XafsViewApp>, action: &str| {
        let app = h.state_mut();
        let args = json!({"action": action, "dir": dir, "pattern": "cu", "interval": 3600});
        let args = serde_json::from_value(args).unwrap();
        let reply = app
            .watcher
            .apply_mcp(&app.session.groups, app.import.as_ref(), &args)
            .unwrap();
        settle(h);
        reply
    };
    for (scan, past, cut) in [("cu.001", 60.0, false), ("cu.002", 30.0, true)] {
        call(&mut h, "start");
        std::fs::write(dir.join(scan), up_to(past)).unwrap();
        call(&mut h, "check");
        call(&mut h, "stop");
        let aligned = format!("Aligned {} to cu_000 by ", scan.replace('.', "_"));
        let of = |text: &str| -> Vec<String> {
            let lines = text.lines().filter(|l| l.contains(&aligned));
            lines.map(str::to_owned).collect()
        };
        let log = of(&h.state().status.text(None));
        let status = of(&call(&mut h, "status"));
        assert_eq!((log.len(), status.len()), (1, usize::from(cut)), "{log:?}");
        for line in log.iter().chain(&status) {
            let told = line.contains(" eV, by μ(E); E range used [-20.")
                && line.ends_with(" eV about the standard's E0: the data end there");
            assert_eq!(told, cut, "{line}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A search for a shift that gave up is told of beside the shift, in the
/// alignment window and its reply and by the watcher.
#[test]
fn a_shift_whose_search_gave_up_is_told() {
    use crate::mcp::McpRequest;
    use output_files::ask;
    let scan = |at: f64, width: f64, tilt: f64| -> String {
        let row = |x: f64| {
            let mu = 1.0 / (1.0 + (-(x - at) / width).exp()) + tilt * x;
            format!("{} {mu:.3}\n", 9000.0 + x)
        };
        let rows: String = (-20..40).map(|x| row(f64::from(x))).collect();
        format!("# energy mu\n{rows}")
    };
    let standard = scan(-1.4, 0.8, 0.0);
    let (wide, near) = (scan(-10.9, 6.6, 0.03), scan(-3.4, 0.8, 0.0));
    let files = [
        ("s.000", &*standard),
        ("wide.dat", &wide),
        ("near.dat", &near),
    ];
    let dir = folder("gaveup", &files);
    let mut h = harness();
    load(&mut h, &files.map(|(name, _)| dir.join(name)));
    let gave_up = "the search for the shift gave up after ";
    let args = json!({"standard": "s_000", "data": ["wide", "near"], "apply": false});
    let args = serde_json::from_value(args).unwrap();
    let said = ask(&mut h, |reply| McpRequest::Align { args, reply }).unwrap();
    h.run();
    let of_wide = said.split("near: ").next().unwrap();
    assert!(of_wide.contains(gave_up), "{said}");
    assert_eq!(said.matches(gave_up).count(), 1, "{said}");
    let shown = |of: &str| h.query_all_by_label_contains(of).count();
    assert_eq!(shown(gave_up), 1);
    assert_eq!(shown(&format!("wide: {gave_up}")), 1);

    let call = |h: &mut Harness<'static, XafsViewApp>, action: &str| {
        let app = h.state_mut();
        let args = json!({"action": action, "dir": dir, "pattern": "s", "interval": 3600});
        let args = serde_json::from_value(args).unwrap();
        let reply = app
            .watcher
            .apply_mcp(&app.session.groups, app.import.as_ref(), &args)
            .unwrap();
        settle(h);
        reply
    };
    for (scan, mu, told) in [("s.001", &wide, 1), ("s.002", &near, 0)] {
        call(&mut h, "start");
        std::fs::write(dir.join(scan), mu).unwrap();
        call(&mut h, "check");
        call(&mut h, "stop");
        let aligned = format!("Aligned {} to s_000 by ", scan.replace('.', "_"));
        let log = h.state().status.text(None);
        let line = log.lines().find(|l| l.contains(&aligned)).unwrap();
        assert_eq!(line.matches(gave_up).count(), told, "{line}");
        assert_eq!(call(&mut h, "status").matches(gave_up).count(), told);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Whether a sent fit is drawn, and why not, is told alike in the window and in
/// the reply; the average the 3D views leave out is told of under its box.
#[test]
fn a_curve_the_view_leaves_out_is_called_hidden() {
    use crate::plot_files::GraphItem;
    let dir = folder("hiddenfit", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let told = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let ctx = h.ctx.clone();
        let args = serde_json::from_value(args).unwrap();
        let reply = h.state_mut().apply_mcp_plot_data(&ctx, args).unwrap();
        h.run();
        let fit = reply.split("fit sent (").nth(1).unwrap();
        let all = h.query_all_by_label_contains("hidden: ");
        let window: Vec<String> = all
            .map(|n| n.accesskit_node().value().unwrap_or_default())
            .collect();
        (fit.split_once("), kweight").unwrap().0.to_owned(), window)
    };
    let send = |h: &mut Harness<'static, XafsViewApp>, x: &[f64]| {
        let (x, y) = (x.to_vec(), x.to_vec());
        let plot_data = &mut h.state_mut().plot_data;
        plot_data.set_fit_overlay("sent".to_owned(), GraphItem::FitR, x, y.clone(), y, 2);
    };
    let in_2d_only = "hidden: drawn in 2D only";
    let because = |why: &str| (why.to_owned(), vec![why.to_owned()]);
    let drawn = ("shown".to_owned(), Vec::new());

    send(&mut h, &[0.0, 1.0]);
    assert_eq!(told(&mut h, json!({})), drawn);
    for view in ["3D lines", "3D surface"] {
        click(&mut h, view);
        assert_eq!(told(&mut h, json!({})), because(in_2d_only), "{view}");
        let off = told(&mut h, json!({"show_fit": false}));
        assert_eq!(off, ("hidden".to_owned(), Vec::new()), "{view}");
        click(&mut h, "Average of loaded");
        let average = told(&mut h, json!({}));
        assert_eq!(average.1, [in_2d_only], "{view}");
        click(&mut h, "Average of loaded");
        click(&mut h, "2D");
        assert_eq!(told(&mut h, json!({"show_fit": true})), drawn, "{view}");
    }

    send(&mut h, &[]);
    let empty = told(&mut h, json!({}));
    assert_eq!(empty, because("hidden: it has no points"));
    send(&mut h, &[0.0, 1.0]);
    let on_k = told(
        &mut h,
        json!({"graph_item": "k.chi", "action": "add_groups"}),
    );
    let axes = "hidden: the graph's x axis is k (Å⁻¹), the fit's is R (Å)";
    assert_eq!(on_k, because(axes));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Under "Average of loaded" stands why the graph has no average, while the box
/// is on: in 2D the average is of two or more curves that share an x range.
#[test]
fn an_average_that_is_not_drawn_says_why() {
    let files = [
        ("a.dat", CU_XMU),
        ("b.dat", &shifted(-2.0)),
        ("far.dat", &shifted(50_000.0)),
    ];
    let dir = folder("noaverage", &files);
    let mut h = harness();
    plot_data(&mut h, json!({}));
    click(&mut h, "Average of loaded");
    let told = |h: &Harness<'static, XafsViewApp>| -> Vec<String> {
        let all = h.query_all_by_label_contains("hidden: ");
        all.map(|n| n.accesskit_node().value().unwrap_or_default())
            .collect()
    };
    let alone = ["hidden: it needs two or more curves that share an x range"];
    assert_eq!(told(&h), alone);
    for (file, why) in [("a.dat", &alone[..]), ("b.dat", &[]), ("far.dat", &alone)] {
        load(&mut h, &[dir.join(file)]);
        let args = json!({"graph_item": "norm", "action": "add_groups"});
        plot_data(&mut h, args);
        assert_eq!(told(&h), why, "{file}");
        let average = json!({"window": "plot_data", "action": "legend_click", "label": "average"});
        assert_eq!(graph(&mut h, average).is_ok(), why.is_empty(), "{file}");
    }
    click(&mut h, "Average of loaded");
    assert_eq!(told(&h), [""; 0]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A k.bkg file holds μ₀−μ, which has no k-weight: a sent kʷ·χ(k) is not drawn
/// on its graph, nor on that graph saved, whatever G_kweight is.
#[test]
fn a_k_fit_stays_off_a_graph_of_the_background() {
    use crate::plot_files::GraphItem;
    let dir = folder("kbkgfit", &[("cuk.bkg", "0 0\n1 1\n2 1\n")]);
    let mut h = harness();
    h.state_mut().session.folders.data_dir = Some(dir.clone());
    let x = vec![0.0, 1.0, 2.0];
    let apart = "hidden: the graph's y axis is μ₀−μ, the fit's is kʷ·χ(k)";
    for (item, file) in [("k.bkg", "cuk.bkg"), ("result", "saved.result")] {
        plot_data(&mut h, json!({"graph_item": item, "action": "clear"}));
        click(&mut h, "ADD or DEL Data Files…");
        for name in [file, "=>", "OK"] {
            click(&mut h, name);
        }
        let sent = &mut h.state_mut().plot_data;
        sent.set_fit_overlay(
            "sent".to_owned(),
            GraphItem::FitK,
            x.clone(),
            x.clone(),
            x.clone(),
            2,
        );
        for kweight in [2, 3] {
            let reply = plot_data(&mut h, json!({"kweight": kweight}));
            assert!(reply.contains(&format!("fit sent ({apart})")), "{reply}");
        }
        h.get_by_label(apart);
        crate::desktop::SAVE_TO.set(Some(dir.join("saved.result")));
        h.get_by_label("Save in single file…").click_accesskit();
        h.run();
        let saved = std::fs::read_to_string(dir.join("saved.result")).unwrap();
        assert_eq!(saved.matches("# curve ").count(), 1, "{saved}");
    }
    let clear = plot_data(&mut h, json!({"graph_item": "k.chi", "action": "clear"}));
    assert!(clear.contains("fit none"), "{clear}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A fit goes to Plot Data as the quantity its own files are drawn as, whatever
/// component the Feffit graph shows, and lies on their curves.
#[test]
fn a_sent_fit_lies_on_the_files_of_its_space() {
    use crate::mcp::McpRequest;
    let dir = folder("sentpart", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    assert!(h.state_mut().run_multi_autobk());
    settle(&mut h);
    let feff = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../feffit/tests/data/feff0001.dat"
    );
    let app = h.state_mut();
    app.session.folders.data_dir = Some(dir.clone());
    app.session.folders.feffit_dir = Some(dir.clone());
    app.mcp_add_path(serde_json::from_value(json!({"path": feff})).unwrap())
        .unwrap();
    let run = |h: &mut Harness<'static, XafsViewApp>, mode: &str| {
        let mode = Some(mode.to_owned());
        output_files::ask(h, |reply| McpRequest::RunFit { mode, reply }).unwrap();
    };
    run(&mut h, "nofit");

    let spaces = [
        ("k", "k", "kʷ·χ(k)"),
        ("r", "r", "|χ(R)|"),
        ("q", "q", "|χ(q)|"),
        ("kq", "k", "kʷ·χ(k)"),
    ];
    let mut replies = Vec::new();
    for (space, of, quantity) in spaces {
        for (kind, sent) in [("dat", "fit data"), ("fit", "fit model")] {
            let file = format!("cu{of}.{kind}");
            let item = format!("{of}.{kind}");
            plot_data(&mut h, json!({"graph_item": item, "action": "clear"}));
            click(&mut h, "ADD or DEL Data Files…");
            for name in [&file, "=>", "OK"] {
                click(&mut h, name);
            }
            for part in ["mag", "re", "im", "pha"] {
                let args = serde_json::from_value(json!({"space": space, "part": part})).unwrap();
                output_files::ask(&mut h, |reply| McpRequest::FeffitGraph { args, reply }).unwrap();
                for (kweight, same_height) in [(2, false), (3, false), (3, kind == "dat")] {
                    let case = format!("{file}, {space} {part}, {kweight} {same_height}");
                    let args = json!({
                        "action": "send_fit",
                        "kweight": kweight,
                        "same_height": same_height,
                    });
                    let reply = plot_data(&mut h, args);
                    assert!(reply.contains("cu (shown)"), "{case}: {reply}");
                    crate::desktop::SAVE_TO.set(Some(dir.join("all.result")));
                    h.get_by_label("Save in single file…").click_accesskit();
                    h.run();
                    let (curves, _) = crate::plot_files::load_result(&dir.join("all.result"));
                    let curve = |label: &str| curves.iter().find(|c| c.label == label).unwrap();
                    let (read, sent) = (curve(&file), curve(sent));
                    assert_eq!(sent.y_label, quantity, "{case}");
                    assert_eq!(sent.x.len(), read.x.len(), "{case}");
                    let near = |(a, b): (&f64, &f64)| (a - b).abs() < 1e-4 * (1.0 + b.abs());
                    assert!(sent.y.iter().zip(&read.y).all(near), "{case}");
                    replies.push((reply, format!("(data + model) to Plot Data as {quantity}.")));
                }
            }
        }
    }
    for (reply, told) in replies {
        assert!(reply.contains(&told), "{told}: {reply}");
    }

    run(&mut h, "only_ft");
    let reply = plot_data(&mut h, json!({"action": "send_fit"}));
    assert!(reply.contains("(data) to Plot Data as kʷ·χ(k)."), "{reply}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// "Save in single file…" writes the curves the view draws, as it draws them.
#[test]
fn the_single_file_holds_what_is_drawn() {
    let dir = folder(
        "singlefile",
        &[("a.dat", CU_XMU), ("b.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("a.dat"), dir.join("b.dat")]);
    let args = json!({"graph_item": "k.chi", "action": "add_groups", "kweight": 2, "stack": 0.5});
    plot_data(&mut h, args);
    let x: Vec<f64> = (0..200).map(|i| 0.1 * f64::from(i)).collect();
    let wave = |s: f64| -> Vec<f64> { x.iter().map(|x| s * (4.0 * x).sin()).collect() };
    let item = crate::plot_files::GraphItem::FitK;
    let sent = &mut h.state_mut().plot_data;
    sent.set_fit_overlay("sent".to_owned(), item, x.clone(), wave(1.0), wave(0.5), 2);
    h.run();

    let save = |h: &mut Harness<'static, XafsViewApp>| -> Vec<(String, Vec<f64>)> {
        let [table, blocks] = ["all.dat", "all.result"].map(|name| {
            crate::desktop::SAVE_TO.set(Some(dir.join(name)));
            h.get_by_label("Save in single file…").click_accesskit();
            h.run();
            std::fs::read_to_string(dir.join(name)).unwrap()
        });
        let curves: Vec<(String, Vec<f64>)> = blocks
            .split("# curve ")
            .skip(1)
            .map(|block| {
                let (head, rows) = block.split_once('\n').unwrap();
                let y = rows.lines().filter_map(|l| l.split_whitespace().nth(1));
                let label = head.split_once(": ").unwrap().1.to_owned();
                (label, y.map(|y| y.parse().unwrap()).collect())
            })
            .collect();
        let head = table.lines().next().unwrap().trim_end().split('\t');
        let columns: Vec<&str> = head.filter(|c| *c != "k (Å⁻¹)").collect();
        let labels: Vec<&str> = curves.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(columns, labels);
        curves
    };
    let near = |got: &[f64], want: &[f64]| got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-8);

    click(&mut h, "3D lines");
    let loaded = save(&mut h);
    let [(a, chi_a), (b, chi_b)] = &loaded[..] else {
        panic!("{loaded:?}");
    };
    assert_eq!((a.as_str(), b.as_str()), ("a", "b"));
    click(&mut h, "Average of loaded");
    assert_eq!(save(&mut h), loaded);
    click(&mut h, "3D surface");
    assert_eq!(save(&mut h), loaded);

    click(&mut h, "2D");
    let raised: Vec<f64> = chi_b.iter().map(|y| y + 0.5).collect();
    let mean: Vec<f64> = chi_a
        .iter()
        .zip(chi_b)
        .map(|(a, b)| (a + b) / 2.0)
        .collect();
    let want = [
        ("fit data", &wave(1.0)),
        ("fit model", &wave(0.5)),
        ("a", chi_a),
        ("b", &raised),
        ("average", &mean),
    ];
    let drawn = save(&mut h);
    let labels: Vec<&str> = drawn.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(labels, want.map(|(label, _)| label));
    for ((label, got), (_, want)) in drawn.iter().zip(want) {
        assert!(near(got, want), "{label}");
    }

    click(&mut h, "Average of loaded");
    plot_data(&mut h, json!({"show_fit": false}));
    assert_eq!(save(&mut h), drawn[2..4]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A saved graph has the axes its file names: a sent fit on these is drawn on
/// it, a k-space one at the weight the graph was saved at.
#[test]
fn a_saved_graph_takes_the_fit_of_its_axis() {
    use crate::plot_files::GraphItem;
    let rows = "# curve 1: a\n0 1\n1 2\n";
    let named = |header: &str| format!("{header}{rows}");
    let (r, x_only) = ("# x-axis: R (Å)\n# y-axis: |χ(R)|\n", "# x-axis: R (Å)\n");
    let k = "# x-axis: k (Å⁻¹)\n# y-axis: kʷ·χ(k)\n";
    let files = [
        ("r.result", &*named(r)),
        ("x_only.result", &*named(x_only)),
        ("no_x.result", &*named("# x-axis:\n# y-axis: |χ(R)|\n")),
        ("bare.result", rows),
        ("k.result", &*named(k)),
    ];
    let dir = folder("savedaxis", &files);
    let mut h = harness();
    h.state_mut().session.folders.data_dir = Some(dir.clone());
    let ask = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let ctx = h.ctx.clone();
        let args = serde_json::from_value(args).unwrap();
        let reply = h.state_mut().apply_mcp_plot_data(&ctx, args).unwrap();
        h.run();
        reply
    };
    let open = |h: &mut Harness<'static, XafsViewApp>, file: &str| {
        ask(h, json!({"graph_item": "result", "action": "clear"}));
        click(h, "ADD or DEL Data Files…");
        for name in [file, "=>", "OK"] {
            click(h, name);
        }
    };
    let send = |h: &mut Harness<'static, XafsViewApp>, item| {
        let (x, y) = (vec![0.0, 1.0, 2.0], vec![0.0, 1.0, 4.0]);
        let plot_data = &mut h.state_mut().plot_data;
        plot_data.set_fit_overlay("sent".to_owned(), item, x, y.clone(), y, 2);
    };

    let hidden = |x: &str| format!("hidden: the graph's x axis is {x}, the fit's is R (Å)");
    for (file, x, fit) in [
        ("r.result", "R (Å)", "shown".to_owned()),
        ("x_only.result", "R (Å)", "shown".to_owned()),
        ("no_x.result", "x", hidden("x")),
        ("bare.result", "x", hidden("x")),
        ("k.result", "k (Å⁻¹)", hidden("k (Å⁻¹)")),
    ] {
        open(&mut h, file);
        send(&mut h, GraphItem::FitR);
        let reply = ask(&mut h, json!({}));
        let told = format!("displayed result vs {x}: 1 file(s), 0 group(s), fit sent ({fit}), ");
        assert!(reply.contains(&told), "{file}: {reply}");
    }

    let save = |h: &mut Harness<'static, XafsViewApp>| {
        crate::desktop::SAVE_TO.set(Some(dir.join("k.result")));
        h.get_by_label("Save in single file…").click_accesskit();
        h.run();
        let text = std::fs::read_to_string(dir.join("k.result")).unwrap();
        let blocks = text.split("# curve ").skip(1);
        let rows = blocks.map(|b| b.trim_end().split_once('\n').unwrap().1.to_owned());
        rows.collect::<Vec<String>>()
    };
    ask(
        &mut h,
        json!({"graph_item": "k.chi", "action": "clear", "kweight": 3}),
    );
    send(&mut h, GraphItem::FitK);
    h.run();
    let saved = save(&mut h);
    assert!(saved.len() == 2 && saved[0].contains("8.0"), "{saved:?}");
    open(&mut h, "k.result");
    send(&mut h, GraphItem::FitK);
    h.run();
    let beside = save(&mut h);
    assert_eq!(beside, [&saved[..], &saved[..]].concat());
    std::fs::remove_dir_all(dir).unwrap();
}

/// `graph` neither moves nor reports a graph a 3D view is drawn in place of. The
/// profile under the in-situ map is on the screen in both its views.
#[test]
fn a_graph_off_the_screen_takes_no_gesture() {
    let dir = folder(
        "hiddengraph",
        &[("a.dat", CU_XMU), ("b.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("a.dat"), dir.join("b.dat")]);
    plot_data(
        &mut h,
        json!({"graph_item": "norm", "action": "add_groups"}),
    );
    let on = |window: &str, action: &str| json!({"window": window, "action": action, "label": "a"});
    let before = graph(&mut h, on("plot_data", "view")).unwrap();
    for view in ["3D lines", "3D surface"] {
        click(&mut h, view);
        for action in ["view", "zoom_in", "reset", "legend_click"] {
            let refused = graph(&mut h, on("plot_data", action)).unwrap_err();
            assert!(
                refused.contains(view) && refused.contains("view \"2D\" first"),
                "{view}: {refused}"
            );
        }
    }
    click(&mut h, "2D");
    assert_eq!(graph(&mut h, on("plot_data", "view")).unwrap(), before);

    h.state_mut().plot_data.open = false;
    let app = h.state_mut();
    let args = serde_json::from_value(json!({"channel": "xanes"})).unwrap();
    app.insitu.apply_mcp(&app.session.groups, &args).unwrap();
    app.insitu.open = true;
    h.run();
    let flat = graph(&mut h, on("insitu_map", "view")).unwrap();
    click(&mut h, "3D surface");
    assert_eq!(graph(&mut h, on("insitu_map", "view")).unwrap(), flat);
    let nearer = graph(&mut h, on("insitu_map", "zoom_in")).unwrap();
    assert_ne!(nearer, flat);
    std::fs::remove_dir_all(dir).unwrap();
}

/// `graph` acts on what is on the screen: not on the graph of a window that is
/// closed, was closed again or shows nothing yet, nor on that of a tab that is
/// not in front. What it says of such a graph names the way to it.
#[test]
fn a_graph_takes_a_gesture_only_while_it_is_shown() {
    use crate::mcp::{McpRequest, SetZoomArgs, WINDOW_NAMES};
    let dir = folder("shutgraph", &[("a.dat", CU_XMU), ("b.dat", &shifted(-2.0))]);
    let mut h = harness();
    load(&mut h, &[dir.join("a.dat"), dir.join("b.dat")]);
    let turn = |h: &mut Harness<'static, XafsViewApp>, name: &str, open: bool| {
        let name = name.to_owned();
        output_files::ask(h, |reply| match open {
            true => McpRequest::OpenWindow { name, reply },
            false => McpRequest::CloseWindow { name, reply },
        })
        .unwrap();
        h.run();
    };
    let on = |window: &str, action: &str| json!({"window": window, "action": action});

    turn(&mut h, "insitu_map", true);
    let empty = graph(&mut h, on("insitu_map", "view")).unwrap_err();
    assert!(empty.contains("`insitu_map` builds one"), "{empty}");
    let app = h.state_mut();
    let args = serde_json::from_value(json!({"channel": "xanes"})).unwrap();
    app.insitu.apply_mcp(&app.session.groups, &args).unwrap();
    turn(&mut h, "insitu_map", false);

    let mut with_graph = Vec::new();
    for name in WINDOW_NAMES {
        let never = graph(&mut h, on(name, "view")).unwrap_err();
        turn(&mut h, name, true);
        let view = graph(&mut h, on(name, "view"));
        turn(&mut h, name, false);
        let Ok(view) = view else {
            assert!(never.contains("no 1-D graph"), "{name}: {never}");
            continue;
        };
        with_graph.push(name);
        for action in ["view", "zoom_in", "reset"] {
            let shut = graph(&mut h, on(name, action));
            let shut = shut.expect_err(&format!("{name}: {action} on a closed window"));
            assert_eq!(shut, format!("{name} is closed — open_window first"));
            assert_eq!(shut, never);
        }
        turn(&mut h, name, true);
        assert_eq!(graph(&mut h, on(name, "view")).unwrap(), view, "{name}");
        turn(&mut h, name, false);
    }
    assert_eq!(with_graph.len(), 13, "{with_graph:?}");

    let zoom = |h: &mut Harness<'static, XafsViewApp>| {
        let args: SetZoomArgs = serde_json::from_value(json!({"xmin": 1, "xmax": 2})).unwrap();
        let shown = output_files::ask(h, |reply| McpRequest::SetZoom { args, reply });
        h.run();
        shown
    };
    for tab in Tab::ALL {
        h.state_mut().tab = tab;
        h.run();
        let shown = [graph(&mut h, on("main", "zoom_in")), zoom(&mut h)];
        for shown in shown {
            match tab {
                Tab::Autobk | Tab::Feffit => assert!(shown.is_ok(), "{shown:?}"),
                _ => {
                    let refused = shown.expect_err(tab.label());
                    assert!(refused.contains("set_tab first"), "{refused}");
                }
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// [`CU_XMU`] as a current near 1e-8.
fn weak_signal() -> String {
    cu_of_size(1e-8)
}

fn cu_of_size(size: f64) -> String {
    let line = |l: &str| match l.split_whitespace().collect::<Vec<_>>()[..] {
        [e, m] if !l.starts_with('#') => {
            format!("{e} {:e}\n", m.parse::<f64>().unwrap() * size)
        }
        _ => format!("{l}\n"),
    };
    CU_XMU.lines().map(line).collect()
}

/// "Add feff path…" with a damaged file among those picked says so on the status
/// line, and names the file.
#[test]
fn a_feff_path_that_is_not_added_is_told_on_the_status_line() {
    let good = include_str!("../../../feffit/tests/data/feff0001.dat");
    let files = [
        ("feff0001.dat", good),
        ("feff0002.dat", "no path\n"),
        ("feff0003.dat", good),
    ];
    let dir = folder("addpaths", &files);
    let mut h = harness();
    h.state_mut().tab = Tab::Feffit;
    h.run();
    for (names, line) in [
        (
            &["feff0001.dat", "feff0003.dat"][..],
            "Added 2 Feff path(s).",
        ),
        (
            &["feff0001.dat", "feff0002.dat", "feff0003.dat"],
            "Added 2 Feff path(s); 1 failed (first: feff0002.dat: ",
        ),
        (
            &["feff0002.dat"],
            "Added 0 Feff path(s); 1 failed (first: feff0002.dat: ",
        ),
    ] {
        let picked = names.iter().map(|name| dir.join(name)).collect();
        crate::desktop::PICKED_ALL.set(Some(picked));
        let before = h.state().status.error_count();
        h.get_by_label("Add feff path…").click();
        h.run();
        let status = &h.state().status;
        assert!(status.line().starts_with(line), "{}", status.line());
        assert_eq!(
            status.error_count() > before,
            names.contains(&"feff0002.dat")
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The `.xmu` of a current near 1e-8 holds its digits.
#[test]
fn the_xmu_of_a_weak_signal_holds_its_digits() {
    let dir = folder("weakxmu", &[("current.dat", &weak_signal())]);
    let mut h = harness();
    let paths = vec![dir.join("current.dat")];
    output_files::ask(&mut h, |reply| crate::mcp::McpRequest::LoadData {
        paths,
        reply,
    })
    .unwrap();
    let g = &h.state().session.groups[0];
    let xmu = feffit::xasdata::ColumnFile::from_path(dir.join("current.xmu")).unwrap();
    let (energy, mu) = (xmu.column(0).unwrap(), xmu.column(1).unwrap());
    assert_eq!((energy.len(), mu.len()), (g.energy.len(), g.mu.len()));
    for ((e, m), (e_was, m_was)) in energy.iter().zip(mu).zip(g.energy.iter().zip(&g.mu)) {
        assert!((e - e_was).abs() < 1e-6, "{e} for {e_was}");
        assert!((m / m_was - 1.0).abs() < 1e-9, "{m:e} for {m_was:e} at {e}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The limits of a view and the point pinned in it are told by their digits, of
/// currents near 1e-8 too, and those of a zoom of 0.01 eV are told apart.
#[test]
fn the_view_of_a_weak_signal_is_told_by_its_digits() {
    use rsplot::YAxis::Left;
    use serde_json::json;
    let dir = folder("weakview", &[("current.dat", &weak_signal())]);
    let mut h = harness();
    load(&mut h, &[dir.join("current.dat")]);
    h.state_mut().tab = Tab::Autobk;
    h.state_mut().replot_active_tab();
    h.run();
    let numbers = |text: &str| -> Vec<f64> {
        let number = |t: &str| t.parse().ok();
        text.split(['[', ']', '(', ')', ',', ' '])
            .filter_map(number)
            .collect()
    };
    let near = |told: &[f64], drawn: &[f64], text: &str| {
        for (t, d) in told.iter().zip(drawn) {
            assert!((t / d - 1.0).abs() < 1e-3, "{d:e} in {text}");
        }
    };
    let zoom = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let args = serde_json::from_value(args).unwrap();
        let ask = |reply| crate::mcp::McpRequest::SetZoom { args, reply };
        let told = output_files::ask(h, ask).unwrap();
        h.run();
        told
    };
    let g = &h.state().session.groups[0];
    let at = g.energy.iter().position(|e| *e > 9000.0).unwrap();
    let (e, m) = (g.energy[at], g.mu[at]);

    let whole = zoom(&mut h, json!({"reset": true}));
    let (low, high) = h.state().plot.y_limits(Left).unwrap();
    near(&numbers(&whole)[2..], &[low, high], &whole);
    assert_eq!(numbers(&whole).len(), 4, "{whole}");
    let view = graph(&mut h, json!({"action": "view"})).unwrap();
    assert!(view.starts_with(&whole), "{view}");

    let pinned = graph(&mut h, json!({"action": "click", "x": e, "y": m})).unwrap();
    let (_, pick) = pinned.split_once(" at ").unwrap();
    near(&numbers(pick)[..2], &[e, m], &pinned);

    let edge = zoom(&mut h, json!({"xmin": 8979.0, "xmax": 8979.01}));
    assert_eq!(numbers(&edge)[..2], [8979.0, 8979.01], "{edge}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The number at `label`, as a reader of the screen is told it.
fn number(h: &Harness<'static, XafsViewApp>, role: egui::accesskit::Role, label: &str) -> f64 {
    let node = h.get_by_role_and_label(role, label);
    node.accesskit_node().numeric_value().unwrap()
}

/// Presses at `at` and lets go `by` points to the right.
fn press(h: &mut Harness<'static, XafsViewApp>, at: egui::Pos2, by: f32) {
    h.hover_at(at);
    h.drag_at(at);
    for part in [0.0, 0.25, 0.5, 0.75, 1.0] {
        h.hover_at(at + egui::vec2(by * part, 0.0));
        h.run_steps(1);
    }
    h.drop_at(at + egui::vec2(by, 0.0));
    h.run();
}

/// Clicks into a field, types there if told to, and leaves it: it holds what
/// was typed, or what it held.
fn enter_and_leave(h: &mut Harness<'static, XafsViewApp>, label: &str, typed: Option<f64>) {
    let spin = egui::accesskit::Role::SpinButton;
    let before = number(h, spin, label);
    let at = h.get_by_role_and_label(spin, label).rect().center();
    h.hover_at(at);
    h.drag_at(at);
    h.drop_at(at);
    h.run();
    assert!(h.get_by_role_and_label(spin, label).is_focused(), "{label}");
    if let Some(v) = typed {
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.event(egui::Event::Text(format!("{v:e}")));
        h.run();
    }
    h.key_press(egui::Key::Tab);
    h.run();
    assert_eq!(number(h, spin, label), typed.unwrap_or(before), "{label}");
}

/// What a drag of a field `by` points adds, which stays when the field is left.
fn dragged(h: &mut Harness<'static, XafsViewApp>, label: &str, by: f32) -> f64 {
    let spin = egui::accesskit::Role::SpinButton;
    let before = number(h, spin, label);
    let at = h.get_by_role_and_label(spin, label).rect().center();
    press(h, at, by);
    let added = number(h, spin, label) - before;
    enter_and_leave(h, label, None);
    added
}

/// A field for a value of a signal, and a slider over it, go by the size of the
/// signal: a current near 1e-8 and a count of 1e6 are reached as a μ(E) of 2
/// is, and what was set is the same after the field was left.
#[test]
fn a_value_of_a_signal_is_dragged_by_its_size() {
    use egui::accesskit::Role;
    use serde_json::json;
    type App = Harness<'static, XafsViewApp>;
    for (name, size, span) in [
        ("cu", 1.0, 1.0),
        ("weak", 1e-8, 2.46296e-8),
        ("counts", 1e6, 2.46296e6),
    ] {
        let text = &cu_of_size(size);
        let dir = folder(name, &[("a.dat", text), ("b.dat", text)]);
        let mut h = harness();
        let h = &mut h;
        load(h, &[dir.join("a.dat"), dir.join("b.dat")]);
        let app = h.state_mut();
        app.tab = Tab::Autobk;
        app.reduction.graph = GraphType::MuBkg;
        app.show_all_groups = true;
        let mut found = Vec::new();
        let mut near = |what: &str, got: f64, want: f64| {
            if !(0.7..=1.3).contains(&(got / want)) {
                found.push(format!("{name}, {what}: {got:e} for {want:e}"));
            }
        };

        let args = serde_json::from_value(json!({"autobk": {"edge_step": 2.125 * size}}));
        if let Err(e) = h.state_mut().apply_mcp_params(args.unwrap()) {
            near(&e, f64::NAN, 2.0 * size);
        }
        h.state_mut().reduction.step_auto = false;
        h.run();
        near("step dragged", dragged(h, "step", 40.0), 0.04 * span);
        enter_and_leave(h, "step", Some(2.0625 * size));
        output_files::ask(h, |reply| crate::mcp::McpRequest::RunAutobk { reply }).unwrap();
        let used = h.state().session.groups[0].edge_step.unwrap();
        near("step used", used, 2.0625 * size);

        let middle = |h: &App| {
            let rail = h.get_by_role_and_label(Role::Slider, "Stacking").rect();
            rail.center()
        };
        let at = middle(h);
        press(h, at, 0.0);
        near("overlays stacked", h.state().stack, 2.5 * span);
        assert_eq!(number(h, Role::Slider, "Stacking"), h.state().stack);
        enter_and_leave(h, "Stacking", Some(20.5 * size));

        h.state_mut().show_all_groups = false;
        let args = json!({"graph_item": "f", "action": "add_groups", "stack": 2.05e7});
        plot_data(h, args);
        h.run();
        // Past the rail's end, it stays until it is moved.
        assert_eq!(number(h, Role::Slider, "Stacking"), 2.05e7);
        let at = middle(h);
        press(h, at, 0.0);
        let stacked = number(h, Role::Slider, "Stacking");
        near("curves stacked", stacked, 2.5 * span);
        enter_and_leave(h, "Stacking", None);
        enter_and_leave(h, "Stacking", Some(1.0625 * size));
        enter_and_leave(h, "Stacking", Some(20.5 * size));
        click(h, "Same height");
        press(h, at, 0.0);
        near(
            "same height stacked",
            number(h, Role::Slider, "Stacking"),
            2.5,
        );

        h.get_by_role_and_label(Role::ComboBox, "Multiple peak catching")
            .click();
        h.run();
        click(h, "x at y");
        let target = h.get_by_role_and_label(Role::SpinButton, "target y");
        target.scroll_to_me();
        h.run();
        enter_and_leave(h, "target y", Some(1.96875 * size));
        near("target dragged", dragged(h, "target y", 40.0), 0.4 * span);
        assert!(found.is_empty(), "{}", found.join("\n"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// The ion chamber's sensitivity is one of a scale of decades, and a drag goes by
/// a hundredth of it at each of them.
#[test]
fn a_sensitivity_is_dragged_at_any_decade() {
    let mut h = harness();
    let h = &mut h;
    h.state_mut().ion_chamber.open = true;
    h.run();
    let label = "sensitivity (A/V)";
    let mut found = Vec::new();
    for (from, up, down) in [
        (1e-6, 0.4, -0.3),
        (1.234e-9, 0.4, -0.3),
        (1e-3, 0.4, -0.3),
        (1e-12, 0.4, 0.0),
        (1.0, 0.0, -0.3),
    ] {
        for (by, want) in [(40.0, up), (-40.0, down)] {
            enter_and_leave(h, label, Some(from));
            enter_and_leave(h, label, None);
            let got = dragged(h, label, by) / from;
            if (got - want).abs() > 0.08 {
                found.push(format!("{from:e} by {by}: {got:.3} for {want}"));
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// A client of the tools goes between the views of Plot Data as the buttons do,
/// and is told of the one it is in, whoever chose it.
#[test]
fn plot_data_over_mcp_goes_between_its_views() {
    let dir = folder("mcpviews", &[("a.dat", CU_XMU), ("b.dat", &shifted(-2.0))]);
    let mut h = harness();
    load(&mut h, &[dir.join("a.dat"), dir.join("b.dat")]);
    let added = plot_data(
        &mut h,
        json!({"graph_item": "norm", "action": "add_groups"}),
    );
    assert!(added.ends_with(", view 2D"), "{added}");
    let on = json!({"window": "plot_data", "action": "view"});
    let before = graph(&mut h, on.clone()).unwrap();
    let pressed = |h: &Harness<'static, XafsViewApp>| -> Vec<&str> {
        let on = |view: &&str| {
            h.get_by_label(view).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
        };
        ["2D", "3D lines", "3D surface"]
            .into_iter()
            .filter(on)
            .collect()
    };
    for view in ["3D lines", "3D surface"] {
        let turned = plot_data(&mut h, json!({"view": view}));
        assert!(turned.ends_with(&format!(", view {view}")), "{turned}");
        assert_eq!(pressed(&h), [view]);
        let refused = graph(&mut h, on.clone()).unwrap_err();
        assert!(refused.contains("view \"2D\" first"), "{refused}");
    }
    let back = plot_data(&mut h, json!({"view": "2d"}));
    assert!(back.ends_with(", view 2D"), "{back}");
    assert_eq!(pressed(&h), ["2D"]);
    assert_eq!(graph(&mut h, on).unwrap(), before);

    click(&mut h, "3D lines");
    let kept = plot_data(&mut h, json!({"kweight": 1}));
    assert!(kept.ends_with(", view 3D lines"), "{kept}");
    let args = serde_json::from_value(json!({"view": "3D", "kweight": 3})).unwrap();
    let app = h.state();
    let refused = app.plot_data.check_mcp(&args, &app.session.groups, false);
    let refused = refused.err().unwrap();
    assert!(
        refused.contains("one of 2D, 3D lines, 3D surface"),
        "{refused}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A fit over MCP names each group it ran on, the checked ones rather than
/// the current one, and reports those it fitted also when another has no χ(k).
#[test]
fn a_fit_over_mcp_names_its_groups() {
    let dir = folder(
        "fitnames",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    assert!(h.state_mut().run_multi_autobk());
    settle(&mut h);
    let feff = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../feffit/tests/data/feff0001.dat"
    );
    let path = serde_json::json!({ "path": feff });
    h.state_mut()
        .mcp_add_path(serde_json::from_value(path).unwrap())
        .unwrap();
    let ctx = h.ctx.clone();
    let mut fit = |mode: &str, checked: &[usize], current: usize, no_chi: &[usize]| {
        let app = h.state_mut();
        app.session.selected = checked.iter().copied().collect();
        app.session.current = Some(current);
        for &i in no_chi {
            app.session.change(i, |g| g.clear_derived());
        }
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        app.handle_mcp_request(
            crate::mcp::McpRequest::RunFit {
                mode: Some(mode.to_owned()),
                reply: tx,
            },
            &ctx,
        );
        settle(&mut h);
        rx.try_recv().unwrap()
    };
    let one = fit("only_ft", &[0], 1, &[]).unwrap();
    assert!(one.starts_with("cu: Only FT"), "{one}");
    let both = fit("fit", &[0, 1], 1, &[]).unwrap();
    let blocks: Vec<&str> = both.split("=== Fit statistics ===").collect();
    assert_eq!(blocks.len(), 3, "{both}");
    assert!(blocks[0].starts_with("Feffit: fit 2/2 group(s)"), "{both}");
    assert!(blocks[0].contains("\n\ncu: "), "{both}");
    assert!(blocks[1].contains("\n\nlow: "), "{both}");
    let half = fit("fit", &[0, 1], 1, &[1]).unwrap_err();
    let told = "1 without χ(k)\n\nlow: no χ(k) — run AUTOBK on this group first\n\ncu: ";
    assert!(half.contains(told), "{half}");
    assert!(half.contains("=== Fit statistics ==="), "{half}");
    let none = fit("fit", &[0, 1], 1, &[0, 1]).unwrap_err();
    assert!(none.contains("2 without χ(k): cu, low"), "{none}");
    assert!(h.state().status.text(None).contains("low: no χ(k)"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A fit whose group was reduced again since is marked, in the tab, in the
/// batch and over MCP, and what is saved from it describes the reduction it
/// was made on.
#[test]
fn a_fit_describes_the_reduction_it_was_made_on() {
    use crate::mcp::McpRequest;
    let dir = folder("fitstale", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let ctx = h.ctx.clone();
    let feff = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../feffit/tests/data/feff0001.dat"
    );
    let app = h.state_mut();
    app.session.folders.feffit_dir = Some(dir.clone());
    app.mcp_add_path(serde_json::from_value(serde_json::json!({ "path": feff })).unwrap())
        .unwrap();
    app.feffit_batch_open = true;
    app.tab = Tab::Feffit;
    let call = |h: &mut Harness<'static, XafsViewApp>, to: &str| {
        let (reply, mut rx) = tokio::sync::oneshot::channel();
        let batch = |action: Option<&str>| {
            serde_json::from_value(serde_json::json!({ "action": action })).unwrap()
        };
        let request = match to {
            "autobk" => McpRequest::RunAutobk { reply },
            "fit" => McpRequest::RunFit {
                mode: Some("fit".into()),
                reply,
            },
            "results" => McpRequest::GetResults { reply },
            "batch" => McpRequest::FeffitBatch {
                args: batch(None),
                reply,
            },
            action => McpRequest::FeffitBatch {
                args: batch(Some(action)),
                reply,
            },
        };
        h.state_mut().handle_mcp_request(request, &ctx);
        settle(h);
        rx.try_recv().unwrap().unwrap()
    };
    let rbkg = |h: &mut Harness<'static, XafsViewApp>, rbkg: f64| {
        let args =
            serde_json::from_value(serde_json::json!({ "autobk": { "rbkg": rbkg } })).unwrap();
        h.state_mut().apply_mcp_params(args).unwrap();
    };
    rbkg(&mut h, 1.0);
    call(&mut h, "autobk");
    call(&mut h, "fit");
    call(&mut h, "run_all");
    h.state_mut()
        .session
        .change(0, |g| g.label = "foil".to_owned());
    h.run();
    assert!(!call(&mut h, "results").contains("changed since"));
    let rows = call(&mut h, "batch");
    assert!(rows.contains("\n  foil: ok; "), "{rows}");

    rbkg(&mut h, 1.4);
    call(&mut h, "autobk");
    h.run();
    let r = call(&mut h, "results");
    assert!(r.contains("the group's χ(k) changed since this run"), "{r}");
    h.get_by_label("⚠ χ(k) of foil changed since this run — Run to refresh.");
    let rows = call(&mut h, "batch");
    assert!(rows.contains("\n  foil: ok (stale: "), "{rows}");
    assert!(
        h.state()
            .plot
            .graph_title()
            .unwrap_or("")
            .ends_with("(stale)"),
    );
    // Under the group's present name, and again to the same file.
    for _ in 0..2 {
        call(&mut h, "save_chi");
    }
    let saved = std::fs::read_to_string(dir.join("foilk.dat")).unwrap();
    assert!(saved.starts_with("# data  : foil\r\n"), "{saved:.600}");
    assert!(saved.contains("# bkg r =[0.00 1.00]"), "{saved:.600}");
    assert!(!dir.join("foil_2k.dat").exists());

    call(&mut h, "fit");
    call(&mut h, "run_all");
    assert!(!call(&mut h, "results").contains("changed since"));
    assert!(!call(&mut h, "batch").contains("stale"));
    // Every row was fitted with the tab's setup, which is edited now.
    h.state_mut()
        .apply_mcp_params(
            serde_json::from_value(serde_json::json!({ "feffit": { "kmax": 11.0 } })).unwrap(),
        )
        .unwrap();
    assert!(call(&mut h, "batch").contains("\n  foil: ok (stale: "));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The Athena tool's reply lists what was not carried over, also when a
/// record could not be reduced, and for a save as for an open.
#[test]
fn the_athena_reply_lists_what_was_not_carried_over() {
    let dir = folder("athenanotes", &[]);
    let mut project = feffit::xasdata::AthenaProject::read(ATHENA_PRJ.as_ref()).unwrap();
    let r = &mut project.records[1];
    r.x.truncate(3);
    r.y.truncate(3);
    r.i0 = Some(vec![1.0; 2]);
    let path = dir.join("short.prj");
    project.write(&path).unwrap();
    let mut h = harness();
    let ctx = h.ctx.clone();
    let ask = |h: &mut Harness<'static, XafsViewApp>, action: &str, path: &std::path::Path| {
        let v = serde_json::json!({"action": action, "path": path});
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        h.state_mut().handle_mcp_request(
            crate::mcp::McpRequest::Athena {
                args: serde_json::from_value(v).unwrap(),
                reply: tx,
            },
            &ctx,
        );
        settle(h);
        rx.try_recv().unwrap()
    };
    let e = ask(&mut h, "open", &path).unwrap_err();
    assert!(e.contains("1 failed"), "{e}");
    assert!(
        e.contains("\nshort.prj: '구리 호일': its i0 has 2 points"),
        "{e}"
    );
    let first = e.lines().next().unwrap();
    let notes = e.lines().skip(1).filter(|l| l.starts_with("short.prj: "));
    let notes = notes.count();
    let tail = format!("; {notes} note(s) on the import (see the log).");
    assert!(first.ends_with(&tail), "{e}");

    let app = h.state_mut();
    app.session.selected = [0].into_iter().collect();
    app.session.change(0, |g| {
        g.reduced_with.as_mut().unwrap().autobk.clamp_lo = 2.5;
    });
    let m = ask(&mut h, "save", &dir.join("saved.prj")).unwrap();
    let notes = m.lines().filter(|l| l.starts_with("saved.prj: ")).count();
    let first =
        format!("Saved 1 group(s) to saved.prj; {notes} note(s) on the save (see the log).");
    assert_eq!(m.lines().next(), Some(first.as_str()), "{m}");
    assert!(m.contains("\nsaved.prj: 'cu_foil': bkg_clamp1 2.5"), "{m}");
    let line = h.state().status.line();
    assert_eq!(Some(line), m.lines().next());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A scan with a point that has no μ is saved whole: the reply and the log
/// both tell that Athena computes it wrong, and neither counts it as lost.
#[test]
fn a_save_tells_which_group_athena_computes_wrong() {
    let scan = foil_scan(0.0, 0.0);
    let dead: Vec<String> = scan
        .lines()
        .map(|l| match l.split_whitespace().collect::<Vec<_>>()[..] {
            [e @ "9278.8", i0, _, iref] => format!("{e} {i0} 0 {iref}"),
            _ => l.to_owned(),
        })
        .collect();
    let dir = folder("deadsave", &[("dead.dat", &dead.join("\n"))]);
    let mut h = harness();
    load(&mut h, &[dir.join("dead.dat")]);
    let n = h.state().session.groups[0].energy.len();
    let ctx = h.ctx.clone();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let args = serde_json::json!({"action": "save", "path": dir.join("saved.prj")});
    h.state_mut().handle_mcp_request(
        crate::mcp::McpRequest::Athena {
            args: serde_json::from_value(args).unwrap(),
            reply: tx,
        },
        &ctx,
    );
    settle(&mut h);
    let told = rx.try_recv().unwrap().unwrap();
    let note = format!("saved.prj: 'dead': no value at 1 of its {n} points, saved as they are");
    let notes = told
        .lines()
        .filter(|l| l.starts_with("saved.prj: "))
        .count();
    let first = format!(
        "Saved 1 group(s) with 1 reference foil(s) to saved.prj; \
         {notes} note(s) on the save (see the log)."
    );
    assert_eq!(told.lines().next(), Some(first.as_str()), "{told}");
    assert_eq!(h.state().status.line(), first);
    assert!(told.lines().any(|l| l.starts_with(&note)), "{told}");
    let log = h.state().status.text(None);
    assert!(log.contains(&note), "{log}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The XANES cursors are readings of one array: the other array drops them.
#[test]
fn xanes_cursors_go_with_a_change_of_array() {
    let dir = folder("xanesarray", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let app = h.state_mut();
    let groups = app.session.groups.clone();
    let mut call = |v: serde_json::Value| {
        let args: crate::mcp::XanesArgs = serde_json::from_value(v).unwrap();
        app.xanes.apply_mcp(&groups, &args).unwrap()
    };
    let peak = serde_json::json!({
        "spectrum": "cu", "array": "norm", "rlo": 9050.0, "rhi": 9200.0, "cursor": "peak"
    });
    assert!(call(peak).contains("cursors: 1"));
    assert!(call(serde_json::json!({"array": "norm"})).contains("cursors: 1"));
    let r = call(serde_json::json!({"array": "flat"}));
    assert!(r.contains("(flat)") && r.contains("cursors: 0"), "{r}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The powder window's areal density is never beside an area its mass was not
/// computed for, and does not depend on the area.
#[test]
fn a_powder_areal_density_keeps_to_the_mass_computed() {
    let mut h = harness();
    h.state_mut().powder.open = true;
    h.run();
    click(&mut h, "Compute weight");
    h.run();
    let density = |h: &Harness<'static, XafsViewApp>| {
        let label = h.get_by_label_contains(" mg/cm²");
        let node = label.accesskit_node();
        node.label().or_else(|| node.value()).unwrap()
    };
    let computed = density(&h);
    let area = "area (cm²)";
    let spin = egui::accesskit::Role::SpinButton;
    h.get_by_role_and_label(spin, area).click();
    h.run();
    h.get_by_role_and_label(spin, area).type_text("5");
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    let field = h.get_by_role_and_label(spin, area);
    assert_ne!(field.accesskit_node().numeric_value(), Some(1.327));
    assert!(h.query_by_label_contains(" mg/cm²").is_none());
    click(&mut h, "Compute weight");
    assert_eq!(density(&h), computed);
}

/// An in-situ map call reports what it did, not what an earlier one did.
#[test]
fn an_insitu_reply_is_of_its_own_call() {
    let dir = folder(
        "insitureply",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let app = h.state_mut();
    let groups = app.session.groups.clone();
    let mut call = |v: serde_json::Value| {
        let args: crate::mcp::InsituMapArgs = serde_json::from_value(v).unwrap();
        app.insitu.apply_mcp(&groups, &args)
    };
    let r = call(serde_json::json!({"channel": "xanes"})).unwrap();
    assert!(r.ends_with(" [Built from 2 group(s).]"), "{r}");
    let nowhere = dir.join("no/such/m.dat");
    call(serde_json::json!({"save": nowhere})).unwrap_err();
    let file = dir.join("m.dat");
    let r = call(serde_json::json!({"save": file})).unwrap();
    assert!(r.ends_with(&format!("; wrote {}", file.display())), "{r}");
    let r = call(serde_json::json!({"reference": 1})).unwrap();
    assert!(!r.contains('['), "{r}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// An in-situ map is of the groups as they are: once one changed or was
/// removed it is off the screen, and a call asking for the map builds it again
/// on the same channel. A map from a file stays.
#[test]
fn an_insitu_map_goes_with_the_groups_it_was_built_from() {
    let dir = folder(
        "insitugone",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("up.dat", &shifted(2.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &["cu.dat", "low.dat", "up.dat"].map(|name| dir.join(name)),
    );
    let call = |h: &mut Harness<'static, XafsViewApp>, v: serde_json::Value| {
        let args = serde_json::from_value(v).unwrap();
        let app = h.state_mut();
        let r = app.insitu.apply_mcp(&app.session.groups, &args);
        h.run();
        r.unwrap()
    };
    let hint = "Build a map from the loaded groups, or open a series .dat file.";
    let file = dir.join("map.dat");
    let r = call(
        &mut h,
        serde_json::json!({"channel": "xanes", "scan": 2, "save": file}),
    );
    assert!(r.contains("3 scan(s)"), "{r}");
    assert!(h.query_by_label(hint).is_none());
    let text = std::fs::read_to_string(&file).unwrap();

    h.state_mut().session.change(0, |g| {
        g.label = "copper".into();
    });
    h.run();
    h.get_by_label(hint);
    let r = call(&mut h, serde_json::json!({"save": file}));
    assert!(r.starts_with("XANES map") && r.contains("3 scan(s)"), "{r}");
    assert!(!r.contains("selected scan"), "{r}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        text.replacen("\tcu\t", "\tcopper\t", 1)
    );

    h.state_mut().remove_group(1);
    h.run();
    h.get_by_label(hint);
    let r = call(&mut h, serde_json::json!({}));
    assert!(r.contains("2 scan(s)"), "{r}");

    call(&mut h, serde_json::json!({"file": file}));
    h.state_mut().remove_group(0);
    h.run();
    assert!(h.query_by_label(hint).is_none());
    let r = call(&mut h, serde_json::json!({}));
    assert!(r.contains("3 scan(s)"), "{r}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A tool window's MCP call takes the values its fields take: one outside a
/// field's range is refused with the range, the ends of the range are not.
#[test]
fn a_value_outside_its_fields_range_is_refused_over_mcp() {
    use serde_json::json;
    let dir = folder("ranges", &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let app = h.state_mut();
    let fallback = app.reduction.reduce_params();
    let groups = app.session.groups.clone();
    let mut call = |tool: &str, name: &str, v: serde_json::Value| {
        let mut a = json!({"group": "cu", "formula": "Cu", "standard": "cu", "data": "low"});
        a[name] = v;
        let (r, open) = match tool {
            "self_absorption" => (
                app.selfabs
                    .apply_mcp(&groups, &fallback, &serde_json::from_value(a).unwrap()),
                &mut app.selfabs.open,
            ),
            "rebin" => (
                app.rebin
                    .apply_mcp(&groups, &fallback, &serde_json::from_value(a).unwrap()),
                &mut app.rebin.open,
            ),
            _ => (
                app.difference
                    .apply_mcp(&groups, &fallback, &serde_json::from_value(a).unwrap()),
                &mut app.difference.open,
            ),
        };
        (r.err().unwrap_or_default(), std::mem::take(open))
    };
    for (tool, name, below, lo, hi, above) in [
        ("self_absorption", "angle_in", 0.0, 1.0, 90.0, 120.0),
        ("self_absorption", "angle_out", -45.0, 1.0, 90.0, 90.5),
        ("self_absorption", "density", 0.0, 0.001, 30.0, 31.0),
        ("self_absorption", "thickness", -1.0, 0.01, 1e6, 2e6),
        ("rebin", "emin", -501.0, -500.0, 500.0, 501.0),
        ("rebin", "emax", -501.0, -500.0, 2000.0, 2001.0),
        ("rebin", "pre", 0.0, 0.01, 200.0, 201.0),
        ("rebin", "xanes", 0.0, 0.01, 50.0, 51.0),
        ("rebin", "exafs", 0.0, 0.001, 1.0, 1.5),
    ] {
        for v in [below, above] {
            let want = format!("{name} {v} outside {lo}..={hi}");
            assert_eq!(call(tool, name, json!(v)), (want, false), "{tool}");
        }
        for v in [lo, hi] {
            let (e, open) = call(tool, name, json!(v));
            assert!(open && !e.contains("outside"), "{tool} {name} {v}: {e}");
        }
    }
    for v in [-11, 11] {
        let want = format!("twopi {v} outside -10..=10");
        assert_eq!(call("difference", "twopi", json!(v)), (want, false));
    }
    for v in [-10, 10] {
        assert_eq!(call("difference", "twopi", json!(v)), (String::new(), true));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A shift's field entered and left leaves the fit's scale beside it; the
/// least change the field shows does not.
#[test]
fn a_shift_field_entered_and_left_keeps_the_fit() {
    use feffit::xasdata::process::align::{AlignFit, AlignWith, align_groups};
    let dir = folder(
        "alignenter",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.01234))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let app = h.state_mut();
    let fallback = app.reduction.reduce_params();
    let args = serde_json::json!({"standard": "cu", "data": ["low"], "apply": false});
    app.align
        .apply_mcp(
            &app.session.groups,
            &fallback,
            &serde_json::from_value(args).unwrap(),
        )
        .unwrap();
    let g = &app.session.groups;
    let a = align_groups(&g[0], &g[1], AlignWith::Mu, &AlignFit::default()).unwrap();
    assert_ne!(format!("{:.4}", a.shift).parse(), Ok(a.shift));
    let scale = format!("{:.4}", a.scale);
    let field = |h: &mut Harness<'static, XafsViewApp>, typed: Option<&str>| {
        let role = egui::accesskit::Role::SpinButton;
        h.run();
        h.get_by_role_and_label(role, "low").click();
        h.run();
        if let Some(text) = typed {
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.get_by_role_and_label(role, "low").type_text(text);
        }
        h.key_press(egui::Key::Enter);
        h.run();
    };
    field(&mut h, None);
    h.get_by_label(&scale);
    field(&mut h, Some(&format!("{:.4}", a.shift + 1e-4)));
    assert!(h.query_by_label(&scale).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// An LCF or PCA read after the E range moved, however little, says which
/// range its result is of.
#[test]
fn a_result_is_not_reported_for_an_e_range_moved_since() {
    fn args<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> T {
        serde_json::from_value(v).unwrap()
    }
    let dir = folder(
        "rangemoved",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("mix.dat", &cu_mixture(0.3)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &["cu.dat", "low.dat", "mix.dat"].map(|n| dir.join(n)),
    );
    let app = h.state_mut();
    let groups = app.session.groups.clone();

    let mut lcf = |v| app.lcf.apply_mcp(&groups, &[], &args(v)).unwrap();
    let read = lcf(
        serde_json::json!({"target": "mix", "standards": ["cu", "low"], "emin": 8960.0, "emax": 9050.0}),
    );
    assert!(read.contains("E range [8960.0, 9050.0] eV"), "{read}");
    let same = lcf(serde_json::json!({"emin": 8960.0, "run": false}));
    assert_eq!(same, read);
    let moved = lcf(serde_json::json!({"emin": 8960.04, "run": false}));
    assert!(moved.contains("E range [8960.04, 9050.0] eV"), "{moved}");
    let run = read.lines().next().unwrap();
    assert!(
        moved.contains(&format!("not run; the last fit, with {run}:")),
        "{moved}"
    );

    let mut pca = |v| app.pca.apply_mcp(&groups, &args(v)).unwrap();
    let training = ["cu", "low", "mix"];
    let read = pca(
        serde_json::json!({"training": training, "emin": 8960.0, "emax": 9050.0, "action": "train"}),
    );
    let run = read.lines().next().unwrap();
    assert!(run.ends_with("E range [8960.0, 9050.0] eV"), "{read}");
    let moved = pca(serde_json::json!({"emax": 9050.04}));
    assert!(
        moved.contains(&format!("not trained; the last training, with {run}:")),
        "{moved}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// What a window could not do with its groups is shown until one of them is
/// changed or removed, whatever becomes of the others.
#[test]
fn a_failure_is_shown_until_one_of_its_groups_changes() {
    type Run = fn(&mut XafsViewApp) -> Result<(), String>;
    type Open = fn(&mut XafsViewApp) -> &mut bool;
    fn args<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> T {
        serde_json::from_value(v).unwrap()
    }
    let runs: [(Run, Open); 7] = [
        (
            |app| {
                let a = serde_json::json!({
                    "standard": "cu", "data": ["low"], "emin": 6000.0, "emax": 6100.0,
                });
                let fallback = app.reduction.reduce_params();
                app.align
                    .apply_mcp(&app.session.groups, &fallback, &args(a))
                    .map(|_| ())
                    .map_err(|e| e.replace("; not aligned: ", ""))
            },
            |app| &mut app.align.open,
        ),
        (
            |app| {
                let a = serde_json::json!({
                    "group": "cu", "formula": "CuO", "absorber": "O", "edge": "L3",
                });
                let fallback = app.reduction.reduce_params();
                app.selfabs
                    .apply_mcp(&app.session.groups, &fallback, &args(a))
                    .map(|_| ())
            },
            |app| &mut app.selfabs.open,
        ),
        (
            |app| {
                let a = serde_json::json!({"space": "mu", "groups": ["cu", "far"]});
                let fallback = app.reduction.reduce_params();
                app.merge
                    .apply_mcp(&app.session.groups, &fallback, &args(a))
                    .map(|_| ())
            },
            |app| &mut app.merge.open,
        ),
        (
            |app| {
                let a = serde_json::json!({
                    "group": "cu", "emin": 6000.0, "emax": 6100.0,
                    "lineshapes": [{"shape": "gaussian", "center": 8990.0}],
                });
                app.peak_fit
                    .apply_mcp(&app.session.groups, &args(a))
                    .map(|_| ())
            },
            |app| &mut app.peak_fit.open,
        ),
        (
            |app| {
                let a = serde_json::json!({"spectrum": "cu", "z": 98});
                app.mback
                    .apply_mcp(&app.session.groups, &args(a))
                    .map(|_| ())
                    .map_err(mbacks_reason)
            },
            |app| &mut app.mback.open,
        ),
        (
            |app| {
                let a = serde_json::json!({
                    "target": "cu", "standards": ["low", "far"], "emin": 9010.0, "emax": 9000.0,
                });
                app.lcf
                    .apply_mcp(&app.session.groups, &[], &args(a))
                    .map(|_| ())
            },
            |app| &mut app.lcf.open,
        ),
        (
            |app| {
                let a = serde_json::json!({
                    "training": ["cu", "low"], "emin": 9010.0, "emax": 9000.0, "action": "train",
                });
                app.pca.apply_mcp(&app.session.groups, &args(a)).map(|_| ())
            },
            |app| &mut app.pca.open,
        ),
    ];
    let dir = folder(
        "failures",
        &[
            ("other.dat", CU_XMU),
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("far.dat", &shifted(6000.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &["other.dat", "cu.dat", "low.dat", "far.dat"].map(|n| dir.join(n)),
    );
    let at = |app: &XafsViewApp, label: &str| {
        let g = &app.session.groups;
        g.iter().position(|g| g.label == label).unwrap()
    };
    let change = |h: &mut Harness<'static, XafsViewApp>, label: &str| {
        let app = h.state_mut();
        let i = at(app, label);
        let g = app.session.groups[i].clone();
        app.apply_group_changes(vec![GroupChange::Replace(i, g)]);
        h.run();
    };
    let remove = |h: &mut Harness<'static, XafsViewApp>, label: &str| {
        let app = h.state_mut();
        let i = at(app, label);
        let g = app.session.groups[i].clone();
        app.remove_group(i);
        h.run();
        g
    };
    for (run, open) in runs {
        let fails = |h: &mut Harness<'static, XafsViewApp>| {
            let e = run(h.state_mut()).unwrap_err();
            h.run();
            h.get_by_label(&e);
            e
        };
        let e = fails(&mut h);
        change(&mut h, "other");
        h.get_by_label(&e);
        let other = remove(&mut h, "other");
        h.get_by_label(&e);
        change(&mut h, "cu");
        assert!(h.query_by_label(&e).is_none(), "changed: {e}");

        let e = fails(&mut h);
        let cu = remove(&mut h, "cu");
        assert!(h.query_by_label(&e).is_none(), "removed: {e}");
        let app = h.state_mut();
        app.apply_group_changes(vec![GroupChange::Add(other), GroupChange::Add(cu)]);
        *open(app) = false;
        h.run();
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A group left out of a rebin or a fit of several is named until it changes,
/// or, in a fit, a group before it does: each fit starts from the last.
#[test]
fn a_group_left_out_of_several_is_named_until_it_changes() {
    let dir = folder(
        "left_out",
        &[
            ("cu.dat", CU_XMU),
            ("short5.dat", SHORT),
            ("far.dat", &shifted(6000.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &["cu.dat", "short5.dat", "far.dat"].map(|n| dir.join(n)),
    );
    let named = |h: &Harness<'static, XafsViewApp>, e: &str| h.query_by_label_contains(e).is_some();
    let change = |h: &mut Harness<'static, XafsViewApp>, i: usize| {
        let app = h.state_mut();
        let g = app.session.groups[i].clone();
        app.apply_group_changes(vec![GroupChange::Replace(i, g)]);
        h.run();
    };

    let app = h.state_mut();
    let fallback = app.reduction.reduce_params();
    let args = serde_json::json!({"groups": ["cu", "short5"], "make_group": true});
    let args = serde_json::from_value(args).unwrap();
    app.rebin
        .apply_mcp(&app.session.groups, &fallback, &args)
        .unwrap();
    h.run();
    let left_out = "not rebinned: short5: ";
    change(&mut h, 0);
    assert!(named(&h, left_out));
    change(&mut h, 1);
    assert!(!named(&h, left_out));
    h.state_mut().rebin.open = false;

    let left_out = "far: no flattened";
    h.state_mut().session.change(2, |g| g.flat = None);
    let fit = |h: &mut Harness<'static, XafsViewApp>, groups: [&str; 2]| {
        let app = h.state_mut();
        let args = serde_json::json!({
            "groups": groups, "emin": -20.0, "emax": 20.0,
            "lineshapes": [{"shape": "gaussian", "center": 8990.0}],
        });
        app.peak_fit
            .apply_mcp(&app.session.groups, &serde_json::from_value(args).unwrap())
            .unwrap();
        h.run();
        assert!(named(h, left_out));
    };
    fit(&mut h, ["far", "cu"]);
    change(&mut h, 0);
    assert!(named(&h, left_out));
    change(&mut h, 2);
    assert!(!named(&h, left_out));
    fit(&mut h, ["cu", "far"]);
    change(&mut h, 0);
    assert!(!named(&h, left_out));
    std::fs::remove_dir_all(dir).unwrap();
}

/// An end of the PCA range that was typed, or set over MCP, stays when the
/// training set changes; the other goes on following the first spectrum of it.
#[test]
fn an_end_of_the_pca_range_set_stays_with_another_training_set() {
    let dir = folder(
        "pcarange",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("lower.dat", &shifted(-4.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &["cu.dat", "low.dat", "lower.dat"].map(|n| dir.join(n)),
    );
    let spans: Vec<(f64, f64)> = h
        .state()
        .session
        .groups
        .iter()
        .map(|g| (g.e0.unwrap() - 20.0, g.e0.unwrap() + 80.0))
        .collect();
    let pca = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let app = h.state_mut();
        let args = serde_json::from_value(args).unwrap();
        let told = app.pca.apply_mcp(&app.session.groups, &args).unwrap();
        h.run();
        told
    };
    let range = |lo: f64, hi: f64| format!("E range [{lo:?}, {hi:?}] eV");
    let shown = |h: &Harness<'static, XafsViewApp>| {
        let low = h
            .get_by_role_and_label(egui::accesskit::Role::SpinButton, "E range")
            .value();
        low.unwrap().parse::<f64>().unwrap()
    };

    let told = pca(&mut h, json!({"training": ["cu", "lower"]}));
    assert!(told.contains(&range(spans[0].0, spans[0].1)), "{told}");
    let told = pca(&mut h, json!({"training": ["low", "lower"]}));
    assert!(told.contains(&range(spans[1].0, spans[1].1)), "{told}");

    // Left as it was found, the field sets nothing.
    let enter = |h: &mut Harness<'static, XafsViewApp>, typed: Option<&str>| {
        let role = egui::accesskit::Role::SpinButton;
        h.get_by_role_and_label(role, "E range").click_accesskit();
        h.run();
        if let Some(text) = typed {
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.get_by_role_and_label(role, "E range").type_text(text);
        }
        h.key_press(egui::Key::Enter);
        h.run();
    };
    enter(&mut h, None);
    let told = pca(&mut h, json!({"training": ["lower", "low"]}));
    assert!(told.contains(&range(spans[1].0, spans[1].1)), "{told}");
    let told = pca(&mut h, json!({"training": ["cu", "lower"]}));
    assert!(told.contains(&range(spans[0].0, spans[0].1)), "{told}");
    pca(&mut h, json!({"training": ["low", "lower"]}));

    enter(&mut h, Some("8950"));
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "cu")
        .click_accesskit();
    h.run();
    assert_eq!(shown(&h), 8950.0);
    let told = pca(&mut h, json!({}));
    assert!(told.contains(&range(8950.0, spans[0].1)), "{told}");

    let told = pca(&mut h, json!({"emax": 9100}));
    assert!(told.contains(&range(8950.0, 9100.0)), "{told}");
    let told = pca(
        &mut h,
        json!({"training": ["lower", "low"], "action": "train"}),
    );
    assert!(told.contains(&range(8950.0, 9100.0)), "{told}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A training names the spectra checked for it that it leaves out, as they no
/// longer have the array.
#[test]
fn a_training_names_the_spectra_it_leaves_out() {
    let dir = folder(
        "pcaleft",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("high.dat", &shifted(1.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &["cu.dat", "low.dat", "high.dat"].map(|n| dir.join(n)),
    );
    let train = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let app = h.state_mut();
        let args = serde_json::from_value(args).unwrap();
        let told = app.pca.apply_mcp(&app.session.groups, &args);
        h.run();
        told
    };
    let all = json!({"training": ["cu", "low", "high"], "array": "flat", "action": "train"});
    let told = train(&mut h, all).unwrap();
    assert!(
        told.starts_with("training cu, low, high, array flat"),
        "{told}"
    );
    assert!(!told.contains("without"), "{told}");

    let good = h.state().session.groups[2].clone();
    h.state_mut().session.change(2, |g| g.flat = None);
    let again = |array: &str| json!({"array": array, "action": "train"});
    let told = train(&mut h, again("flat")).unwrap();
    let of_two = told.lines().next().unwrap().to_owned();
    assert!(of_two.starts_with("training cu, low, array flat"), "{told}");
    assert!(
        of_two.ends_with(" eV; without flattened μ(E): high"),
        "{told}"
    );
    h.get_by_label(&of_two);
    let told = train(&mut h, again("norm")).unwrap();
    assert!(
        told.starts_with("training cu, low, high, array norm"),
        "{told}"
    );

    h.state_mut().session.change(2, |g| g.norm = None);
    let told = train(&mut h, again("norm")).unwrap();
    let first = told.lines().next().unwrap();
    assert!(
        first.ends_with(" eV; without normalized μ(E): high"),
        "{told}"
    );

    h.state_mut().session.change(1, |g| g.norm = None);
    let refused = train(&mut h, again("norm")).unwrap_err();
    let left_out = "; without normalized μ(E): low, high";
    assert_eq!(refused, format!("Select ≥2 training spectra{left_out}."));
    let why = format!("1 component(s) given; 2 needed{left_out}");
    assert!(h.query_by_label_contains(&why).is_none());
    click(&mut h, "Train");
    h.get_by_label_contains(&why);

    h.state_mut()
        .session
        .change(1, |g| g.norm = good.norm.clone());
    h.state_mut().session.change(2, |g| *g = good.clone());
    let told = train(&mut h, again("norm")).unwrap();
    assert!(
        told.starts_with("training cu, low, high, array norm"),
        "{told}"
    );
    assert!(!told.contains("without"), "{told}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Why a training failed goes too when the group at fault, checked but not
/// normalized, is normalized.
#[test]
fn a_training_refused_for_an_unnormalized_group_goes_as_it_is_normalized() {
    let dir = folder("pcaraw", &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))]);
    let mut h = harness();
    load(&mut h, &["cu.dat", "low.dat"].map(|n| dir.join(n)));
    let app = h.state_mut();
    let good = app.session.groups[1].clone();
    let args = serde_json::json!({"training": ["cu", "low"], "action": "train"});
    app.pca
        .apply_mcp(&app.session.groups, &serde_json::from_value(args).unwrap())
        .unwrap();
    let raw = XasGroup::from_mu("low", good.energy.clone(), good.mu.clone());
    app.apply_group_changes(vec![GroupChange::Replace(1, raw)]);
    h.run();
    click(&mut h, "Train");
    let refused = "1 component(s) given; 2 needed";
    h.get_by_label_contains(refused);
    h.state_mut()
        .apply_group_changes(vec![GroupChange::Replace(1, good)]);
    h.run();
    assert!(h.query_by_label_contains(refused).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A group that could not be shifted is still named once the others have moved.
#[test]
fn a_shift_not_applied_is_told_after_the_others_moved() {
    let dir = folder(
        "alignpartly",
        &[
            ("cu.dat", CU_XMU),
            ("bad.dat", &shifted(-1.0)),
            ("low.dat", &shifted(-2.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &["cu.dat", "bad.dat", "low.dat"].map(|n| dir.join(n)),
    );
    let app = h.state_mut();
    let mut bad = app.session.groups[1].clone();
    bad.reduced_with.as_mut().unwrap().autobk.kmin = 90.0;
    app.apply_group_changes(vec![GroupChange::Replace(1, bad)]);
    let fallback = app.reduction.reduce_params();
    let args = serde_json::json!({"standard": "cu", "data": ["bad", "low"], "apply": false});
    app.align
        .apply_mcp(
            &app.session.groups,
            &fallback,
            &serde_json::from_value(args).unwrap(),
        )
        .unwrap();
    h.run();
    click(&mut h, "Apply shifts");
    let moved: Vec<f64> = h
        .state()
        .session
        .groups
        .iter()
        .map(|g| g.energy_shift)
        .collect();
    assert_eq!(moved, [0.0, 0.0, 2.0]);
    h.get_by_label_contains("shifted low +2.000 eV");
    h.get_by_label_contains("bad: ");
    std::fs::remove_dir_all(dir).unwrap();
}

/// What Align did, and what it could not, is told beside the settings it is of:
/// not with another range, nor under Calibrate.
#[test]
fn what_align_did_is_told_with_its_settings() {
    let dir = folder(
        "alignsaid",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &["cu.dat", "low.dat"].map(|n| dir.join(n)));
    h.state_mut().align.open = true;
    let align = |h: &mut Harness<'static, XafsViewApp>, to: f64| {
        let app = h.state_mut();
        let fallback = app.reduction.reduce_params();
        let args = serde_json::json!({"standard": "cu", "data": ["low"], "emin": 0.0, "emax": to});
        let r = app.align.apply_mcp(
            &app.session.groups,
            &fallback,
            &serde_json::from_value(args).unwrap(),
        );
        let r = app.apply_group_tool(r);
        h.run();
        r
    };
    let set_to = |h: &mut Harness<'static, XafsViewApp>, v: &str| {
        let spin = egui::accesskit::Role::SpinButton;
        h.get_by_role_and_label(spin, "to").click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.get_by_role_and_label(spin, "to").type_text(v);
        h.key_press(egui::Key::Enter);
        h.run();
    };
    let told =
        |h: &Harness<'static, XafsViewApp>, line| h.query_all_by_label_contains(line).count() > 0;

    for (to, line) in [(50.0, "shifted low "), (0.1, "low: ")] {
        let said = align(&mut h, to);
        assert!(told(&h, line), "{line}: {said:?}");
        set_to(&mut h, "60");
        assert!(!told(&h, line), "{line}another range");
        set_to(&mut h, &to.to_string());
        assert!(told(&h, line), "{line}its range again");
        click(&mut h, "Calibrate");
        assert!(!told(&h, line), "{line}under Calibrate");
        click(&mut h, "Align");
        assert!(told(&h, line), "{line}back in Align");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// `tool` on cu and a group it cannot compute, bad: the window names bad once
/// cu has changed, and until bad is changed or removed.
fn names_the_group_left_as_it_was(
    name: &str,
    line: &str,
    tool: fn(&mut XafsViewApp) -> Result<String, String>,
) {
    let dir = folder(name, &[("cu.dat", CU_XMU), ("bad.dat", &shifted(-1.0))]);
    let mut h = harness();
    load(&mut h, &["cu.dat", "bad.dat"].map(|n| dir.join(n)));
    let mut bad = h.state().session.groups[1].clone();
    bad.reduced_with.as_mut().unwrap().autobk.kmin = 90.0;
    let change = |h: &mut Harness<'static, XafsViewApp>, i: usize, g: XasGroup| {
        h.state_mut()
            .apply_group_changes(vec![GroupChange::Replace(i, g)]);
        h.run();
    };
    change(&mut h, 1, bad.clone());
    let named = |h: &Harness<'static, XafsViewApp>| h.query_by_label_contains(line).is_some();

    let msg = tool(h.state_mut()).unwrap();
    assert!(msg.contains(line), "{msg}");
    h.run();
    assert!(named(&h), "cu's change is the tool's own");
    change(&mut h, 1, bad);
    assert!(!named(&h), "changed");

    let _ = tool(h.state_mut());
    h.run();
    assert!(named(&h));
    h.state_mut().remove_group(1);
    h.run();
    assert!(!named(&h), "removed");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn set_e0_names_a_group_left_as_it_was_until_it_changes() {
    names_the_group_left_as_it_was("e0left", "not set: bad: ", |app| {
        let args = serde_json::json!({"method": "default", "scope": "all"});
        let r = app.set_e0.apply_mcp(
            &app.session.groups,
            None,
            &[],
            &app.reduction.reduce_params(),
            &serde_json::from_value(args).unwrap(),
        );
        app.apply_group_tool(r)
    });
}

#[test]
fn data_type_names_a_group_left_as_it_was_until_it_changes() {
    let line = "not changed, as they failed to compute: bad: ";
    names_the_group_left_as_it_was("typeleft", line, |app| {
        let args = serde_json::json!({"to": "norm", "scope": "all"});
        let r = app.data_type.apply_mcp(
            &app.session.groups,
            None,
            &[],
            &app.reduction.reduce_params(),
            &serde_json::from_value(args).unwrap(),
        );
        app.apply_group_tool(r)
    });
}

/// The wavelet map goes once its group is changed or removed, and stays when
/// another one is.
#[test]
fn a_wavelet_map_goes_with_its_group() {
    let dir = folder(
        "waveletgone",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &["cu.dat", "low.dat"].map(|n| dir.join(n)));
    let compute = |h: &mut Harness<'static, XafsViewApp>| {
        h.state_mut().session.current = Some(1);
        h.state_mut().wavelet.open = true;
        h.run();
        click(h, "Compute");
        assert!(h.query_by_label("2D map").is_some());
    };
    let touch = |h: &mut Harness<'static, XafsViewApp>, i: usize| {
        let g = h.state().session.groups[i].clone();
        h.state_mut()
            .apply_group_changes(vec![GroupChange::Replace(i, g)]);
        h.run();
    };
    compute(&mut h);
    touch(&mut h, 0);
    assert!(h.query_by_label("2D map").is_some(), "cu changed");
    touch(&mut h, 1);
    assert!(h.query_by_label("2D map").is_none(), "low changed");
    let app = h.state();
    assert_eq!(app.wavelet.result_csv(&app.session.groups), None);

    compute(&mut h);
    h.state_mut().remove_group(0);
    h.run();
    assert!(h.query_by_label("2D map").is_some(), "cu removed");
    h.state_mut().remove_group(0);
    h.run();
    assert!(h.query_by_label("2D map").is_none(), "low removed");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_smoothing_width_is_held_to_its_fields_range() {
    let dir = folder("sigmarange", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let app = h.state_mut();
    let mu = app.session.groups[0].mu.clone();
    let smooth = |app: &mut XafsViewApp, sigma: f64| {
        let v = serde_json::json!({"action": "smooth", "sigma": sigma});
        app.apply_mcp_edit_mu(&serde_json::from_value(v).unwrap())
    };
    for sigma in [-1.5, 0.0, 0.05, 20.5] {
        let e = smooth(app, sigma).unwrap_err();
        assert_eq!(e, format!("sigma {sigma} outside 0.1..=20"));
    }
    assert_eq!(app.session.groups[0].mu, mu);
    for sigma in [0.1, 20.0] {
        smooth(app, sigma).unwrap();
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// `set_params` refuses a value its field does not take, and sets nothing of
/// the call; the ends of the range are taken.
#[test]
fn set_params_holds_a_value_to_its_fields_range() {
    use serde_json::json;
    let mut h = harness();
    let app = h.state_mut();
    let set = |app: &mut XafsViewApp, tab: &str, name: &str, v: &serde_json::Value| {
        let mut args = json!({"autobk": {"e0": 9000.0}, "feffit": {}});
        args[tab][name] = v.clone();
        app.apply_mcp_params(serde_json::from_value(args).unwrap())
    };
    let before = app.reduction.reduce_params();
    let fields = [
        (
            "autobk",
            "edge_step",
            vec![json!(-1.0), json!(0.0)],
            vec![json!(1e-12)],
        ),
        (
            "autobk",
            "rbkg",
            vec![json!(0.1), json!(2.6)],
            vec![json!(0.2), json!(2.5)],
        ),
        (
            "autobk",
            "kweight",
            vec![json!(-1), json!(4)],
            vec![json!(0), json!(3)],
        ),
        (
            "autobk",
            "kmin",
            vec![json!(-0.1), json!(6.1)],
            vec![json!(0.0), json!(6.0)],
        ),
        (
            "autobk",
            "kmax",
            vec![json!(4.9), json!(20.1)],
            vec![json!(5.0), json!(20.0)],
        ),
        (
            "autobk",
            "dk",
            vec![json!(-0.1), json!(3.1)],
            vec![json!(0.0), json!(3.0)],
        ),
        (
            "autobk",
            "rmin",
            vec![json!(-0.1), json!(8.1)],
            vec![json!(0.0), json!(8.0)],
        ),
        (
            "autobk",
            "rmax",
            vec![json!(-0.1), json!(8.1)],
            vec![json!(0.0), json!(8.0)],
        ),
        (
            "autobk",
            "dr",
            vec![json!(-0.1), json!(2.1)],
            vec![json!(0.0), json!(2.0)],
        ),
        (
            "autobk",
            "spline_kmin",
            vec![json!(-0.1), json!(6.1)],
            vec![json!(0.0), json!(6.0)],
        ),
        (
            "autobk",
            "spline_kmax",
            vec![json!(4.9), json!(30.1)],
            vec![json!(5.0), json!(30.0)],
        ),
        (
            "autobk",
            "spline_dk",
            vec![json!(-0.1), json!(3.1)],
            vec![json!(0.0), json!(3.0)],
        ),
        (
            "autobk",
            "spline_kweight",
            vec![json!(-1), json!(4)],
            vec![json!(0), json!(3)],
        ),
        (
            "autobk",
            "nclamp",
            vec![json!(21)],
            vec![json!(0), json!(20)],
        ),
        ("autobk", "nnorm", vec![json!(4)], vec![json!(0), json!(3)]),
        (
            "feffit",
            "kmin",
            vec![json!(-0.1), json!(8.1)],
            vec![json!(0.0), json!(8.0)],
        ),
        (
            "feffit",
            "kmax",
            vec![json!(5.9), json!(20.1)],
            vec![json!(6.0), json!(20.0)],
        ),
        (
            "feffit",
            "kweight",
            vec![json!(-1), json!(5)],
            vec![json!(0), json!(4)],
        ),
        (
            "feffit",
            "dk",
            vec![json!(-0.1), json!(4.1)],
            vec![json!(0.0), json!(4.0)],
        ),
        (
            "feffit",
            "rmin",
            vec![json!(-0.1), json!(4.1)],
            vec![json!(0.0), json!(4.0)],
        ),
        (
            "feffit",
            "rmax",
            vec![json!(0.9), json!(8.1)],
            vec![json!(1.0), json!(8.0)],
        ),
        (
            "feffit",
            "dr",
            vec![json!(-0.1), json!(2.1)],
            vec![json!(0.0), json!(2.0)],
        ),
    ];
    for (tab, name, refused, _) in &fields {
        for v in refused {
            let e = set(app, tab, name, v).expect_err(name);
            assert!(e.contains(name), "{tab} {name} {v}: {e}");
            assert_eq!(app.reduction.reduce_params(), before, "{tab} {name} {v}");
        }
    }
    for (tab, name, _, taken) in &fields {
        for v in taken {
            set(app, tab, name, v).unwrap();
        }
    }
}

/// A value outside its field's range that a project or a feffit.inp put there
/// is no change, so a call that repeats it is taken; another one is not.
#[test]
fn set_params_takes_an_out_of_range_value_the_field_holds() {
    let dir = folder(
        "repeatparam",
        &[
            ("cu.dat", CU_XMU),
            (
                "fit.inp",
                "kmax = 22.0
set s02 = 0.9
",
            ),
        ],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    h.state_mut().session.change(0, |g| {
        g.reduced_with.as_mut().unwrap().autobk.kmax = Some(35.0);
    });
    h.run();
    let app = h.state_mut();
    app.load_feffit_inp_from(&dir.join("fit.inp")).unwrap();
    let mut set = |v: serde_json::Value| app.apply_mcp_params(serde_json::from_value(v).unwrap());
    let same = serde_json::json!({"autobk": {"spline_kmax": 35.0}, "feffit": {"kmax": 22.0}});
    assert_eq!(set(same).unwrap(), "set: spline_kmax=35, fit kmax=22");
    for (v, e) in [
        (
            serde_json::json!({"autobk": {"spline_kmax": 34.0}}),
            "spline_kmax 34 outside 5..=30",
        ),
        (
            serde_json::json!({"feffit": {"kmax": 21.0}}),
            "fit kmax 21 outside 6..=20",
        ),
    ] {
        assert_eq!(set(v).unwrap_err(), e);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A tool's line about a group it could not do names the group once.
#[test]
fn a_tools_error_names_its_group_once() {
    let dir = folder("nameonce", &[("cu.dat", CU_XMU), ("short5.dat", SHORT)]);
    let mut h = harness();
    load(&mut h, &["cu.dat", "short5.dat"].map(|n| dir.join(n)));
    let app = h.state_mut();
    let mut g = app.session.groups[0].clone();
    g.label = "noflat".to_owned();
    g.flat = None;
    app.apply_group_changes(vec![GroupChange::Add(g)]);
    let fallback = app.reduction.reduce_params();
    let groups = app.session.groups.clone();
    let once = |r: Result<String, String>, line: &str| {
        let (Ok(msg) | Err(msg)) = r;
        assert!(msg.contains(line), "{line}: {msg}");
        assert!(!msg.contains("'short5'"), "{msg}");
        assert!(!msg.contains("'noflat'"), "{msg}");
    };
    let args = serde_json::json!({"method": "default", "groups": ["short5"]});
    let args = serde_json::from_value(args).unwrap();
    let r = app.set_e0.apply_mcp(&groups, None, &[], &fallback, &args);
    once(r.map(|r| r.0), "not set: short5: ");

    for (args, line) in [
        (serde_json::json!({"group": "short5"}), "short5: "),
        (
            serde_json::json!({"groups": ["cu", "short5"], "make_group": true}),
            "not rebinned: short5: ",
        ),
    ] {
        let args = serde_json::from_value(args).unwrap();
        let r = app.rebin.apply_mcp(&groups, &fallback, &args);
        once(r.map(|r| r.0), line);
    }

    let args = serde_json::json!({"standard": "cu", "data": ["short5"]});
    let args = serde_json::from_value(args).unwrap();
    let r = app.align.apply_mcp(&groups, &fallback, &args);
    once(r.map(|r| r.0), "not aligned: short5: ");

    let peak = serde_json::json!([{"shape": "gaussian", "center": 8990.0}]);
    for (args, line) in [
        (
            serde_json::json!({"group": "noflat", "lineshapes": peak}),
            "noflat: no flattened μ(E)",
        ),
        (
            serde_json::json!({"groups": ["cu", "noflat"], "lineshapes": peak}),
            "not fitted: noflat: no flattened μ(E)",
        ),
    ] {
        let args = serde_json::from_value(args).unwrap();
        once(app.peak_fit.apply_mcp(&groups, &args), line);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// An LCF target picked over MCP seeds the E range from its E0, and a
/// target named again seeds it again, before the series checks the range.
#[test]
fn an_lcf_target_picked_seeds_the_e_range() {
    let dir = folder(
        "lcfseed",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("other.dat", &shifted(1.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &[
            dir.join("cu.dat"),
            dir.join("low.dat"),
            dir.join("other.dat"),
        ],
    );
    let app = h.state_mut();
    let groups = app.session.groups.clone();
    let args = |v: serde_json::Value| -> crate::mcp::LcfArgs { serde_json::from_value(v).unwrap() };
    let e0 = groups[0].e0.unwrap();
    let range = format!("E range [{:?}, {:?}] eV", e0 - 20.0, e0 + 30.0);
    let r = app
        .lcf
        .apply_mcp(
            &groups,
            &[],
            &args(serde_json::json!({"target": "cu", "standards": ["low", "other"], "run": false})),
        )
        .unwrap();
    assert!(r.contains(&range), "{r}");
    app.lcf
        .apply_mcp(
            &groups,
            &[],
            &args(serde_json::json!({"emin": 9000.0, "emax": 8900.0, "run": false})),
        )
        .unwrap();
    app.lcf
        .apply_mcp(
            &groups,
            &[0],
            &args(serde_json::json!({"target": "cu", "series": true})),
        )
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// An in-situ XANES map takes the grid the call gives, in a window with no
/// grid yet too, and a stop below the start is refused, not reseeded.
#[test]
fn an_insitu_map_takes_the_grid_given() {
    let dir = folder(
        "insitugrid",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let app = h.state_mut();
    let groups = app.session.groups.clone();
    let args =
        |v: serde_json::Value| -> crate::mcp::InsituMapArgs { serde_json::from_value(v).unwrap() };
    let e = app
        .insitu
        .apply_mcp(
            &groups,
            &args(serde_json::json!({"channel": "xanes", "e_start": 9020.0, "e_stop": 8960.0})),
        )
        .unwrap_err();
    assert!(e.starts_with("energy grid needs stop > start"), "{e}");
    let report = app
        .insitu
        .apply_mcp(
            &groups,
            &args(serde_json::json!({"channel": "xanes", "e_start": 8960.0, "e_stop": 9020.0})),
        )
        .unwrap();
    assert!(report.contains("x 8960.0000–9020.0000"), "{report}");
    // A grid is only ever one a XANES map is built on.
    for v in [
        serde_json::json!({"e_start": 8970.0}),
        serde_json::json!({"channel": "rdf", "e_steps": 50}),
    ] {
        let e = app.insitu.apply_mcp(&groups, &args(v.clone())).unwrap_err();
        assert!(e.contains("give channel \"xanes\""), "{v}: {e}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The grid of an in-situ XANES map is the loaded groups' own, not that of
/// groups that are gone, but for what the user typed.
#[test]
fn an_insitu_grid_follows_the_groups_except_where_it_was_typed() {
    let files = [
        ("cu.dat", CU_XMU.to_owned()),
        ("cu2.dat", shifted(-2.0)),
        ("fe.dat", shifted(-1867.0)),
        ("fe2.dat", shifted(-1869.0)),
    ];
    let texts: Vec<(&str, &str)> = files.iter().map(|(n, t)| (*n, &**t)).collect();
    let dir = folder("insitufollow", &texts);
    let mut h = harness();
    let only = |h: &mut Harness<'static, XafsViewApp>, names: [&str; 2]| {
        while !h.state().session.groups.is_empty() {
            h.state_mut().remove_group(0);
        }
        load(h, &names.map(|n| dir.join(n)));
    };
    let xanes = |h: &mut Harness<'static, XafsViewApp>| {
        let args = serde_json::from_value(json!({"channel": "xanes"})).unwrap();
        let app = h.state_mut();
        let r = app.insitu.apply_mcp(&app.session.groups, &args).unwrap();
        h.run();
        r
    };
    // The energies every loaded scan has.
    let common = |h: &Harness<'static, XafsViewApp>| {
        let groups = &h.state().session.groups;
        let ends = groups
            .iter()
            .map(|g| (g.energy[0], *g.energy.last().unwrap()));
        ends.reduce(|a, b| (a.0.max(b.0), a.1.min(b.1))).unwrap()
    };

    only(&mut h, ["cu.dat", "cu2.dat"]);
    let (lo, hi) = common(&h);
    let r = xanes(&mut h);
    assert!(r.contains(&format!("x {lo:.4}–{hi:.4}")), "{r}");
    only(&mut h, ["fe.dat", "fe2.dat"]);
    let (lo, hi) = common(&h);
    let r = xanes(&mut h);
    assert!(r.contains(&format!("x {lo:.4}–{hi:.4}")), "{r}");
    assert!(!r.contains("no value"), "{r}");

    h.state_mut().insitu.open = true;
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Start [eV]")
        .click();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Start [eV]")
        .type_text("9200");
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    only(&mut h, ["cu.dat", "cu2.dat"]);
    let (first, hi) = common(&h);
    click(&mut h, "Build map");
    let r = xanes(&mut h);
    assert!(r.contains(&format!("x 9200.0000–{hi:.4}")), "{r}");
    click(&mut h, "From data");
    let r = xanes(&mut h);
    assert!(r.contains(&format!("x {first:.4}–{hi:.4}")), "{r}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A group without a normalized spectrum has no row in an in-situ map of
/// normalized ones, nor a say in its grid, and is named.
#[test]
fn an_insitu_map_leaves_out_and_names_a_group_that_is_not_normalized() {
    let flat = "# energy mu\n8900 0.1\n8910 0.1\n8920 0.1\n8930 0.1\n8940 0.1\n";
    let dir = folder("insituraw", &[("cu.dat", CU_XMU), ("raw.dat", flat)]);
    let mut h = harness();
    load(&mut h, &["cu.dat", "raw.dat"].map(|n| dir.join(n)));
    let build = |h: &mut Harness<'static, XafsViewApp>, array: bool| {
        let args = serde_json::from_value(json!({"channel": "xanes", "flat": array})).unwrap();
        let app = h.state_mut();
        let r = app.insitu.apply_mcp(&app.session.groups, &args);
        h.run();
        r
    };
    let cu = &h.state().session.groups[0].energy;
    let x = format!("x {:.4}–{:.4}", cu[0], cu[cu.len() - 1]);
    for array in [false, true] {
        let r = build(&mut h, array).unwrap();
        assert!(r.contains("1 scan(s)") && r.contains(&x), "{r}");
        assert!(r.contains("Skipped (not normalized): raw."), "{r}");
        h.get_by_label("Built from 1 group(s). Skipped (not normalized): raw.");
    }
    h.state_mut()
        .session
        .change(1, |g| g.norm = Some(g.mu.clone()));
    h.run();
    h.get_by_label("Build a map from the loaded groups, or open a series .dat file.");
    h.state_mut().session.change(1, |g| g.norm = None);
    h.state_mut().remove_group(0);
    let e = build(&mut h, false).unwrap_err();
    let why = "no loaded group has a normalized μ(E). Skipped (not normalized): raw.";
    assert_eq!(e, why);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Text that is no finite number leaves an end of the in-situ grid, and of the
/// colours, as it was.
#[test]
fn an_insitu_map_has_only_energies_whatever_is_typed_for_its_ends() {
    let dir = folder("insitunan", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let call = |h: &mut Harness<'static, XafsViewApp>, v: serde_json::Value| {
        let args = serde_json::from_value(v).unwrap();
        let app = h.state_mut();
        app.insitu.apply_mcp(&app.session.groups, &args).unwrap()
    };
    let first = call(&mut h, json!({"channel": "xanes"}));
    h.run();
    click(&mut h, "Autoscale");
    for (end, typed) in [
        ("Start [eV]", "nan"),
        ("Start [eV]", "-inf"),
        ("Stop [eV]", "1e999"),
        ("Stop [eV]", "inf"),
        ("min ", "nan"),
        ("max ", "inf"),
    ] {
        let field = h
            .query_all_by(|n| n.role() == egui::accesskit::Role::SpinButton)
            .find(|n| {
                let n = n.accesskit_node();
                n.label().as_deref() == Some(end) || n.value().is_some_and(|v| v.starts_with(end))
            })
            .unwrap();
        let id = field.accesskit_node().id();
        field.click();
        h.run();
        let number = |h: &Harness<'static, XafsViewApp>| {
            let field = h.get_by(|n| n.id() == id);
            field.accesskit_node().numeric_value().unwrap()
        };
        let before = number(&h);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.event(egui::Event::Text(typed.to_owned()));
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        assert_eq!(number(&h), before, "{end} {typed}");
        click(&mut h, "Build map");
        let shown = call(&mut h, json!({}));
        assert!(first.starts_with(&shown), "{end} {typed}: {shown}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A scan has no value in an in-situ map at an energy it was not measured at,
/// and is named; so is one measured nowhere on the grid, which has no row.
#[test]
fn an_insitu_map_has_no_value_where_a_scan_was_not_measured() {
    let dir = folder(
        "insitublank",
        &[
            ("cu.dat", CU_XMU),
            ("short.dat", &up_to(CU_XMU, 9500.0)),
            ("ti.dat", &shifted(-4000.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &["cu.dat", "short.dat", "ti.dat"].map(|n| dir.join(n)),
    );
    let call = |h: &mut Harness<'static, XafsViewApp>, v: serde_json::Value| {
        let args = serde_json::from_value(v).unwrap();
        let app = h.state_mut();
        let r = app.insitu.apply_mcp(&app.session.groups, &args);
        h.run();
        r
    };
    let file = dir.join("map.dat");
    let r = call(
        &mut h,
        json!({
            "channel": "xanes", "e_start": 8800, "e_stop": 10000, "e_steps": 121,
            "scan": 2, "x": 9900, "save": file,
        }),
    )
    .unwrap();
    let short = "no value where a scan was not measured: short (8800.0000–9490.0000)";
    assert!(r.contains("2 scan(s)") && r.contains(short), "{r}");
    assert!(
        r.contains("selected scan 2 (short), x = 9900.0000, no value"),
        "{r}"
    );
    assert!(
        r.contains("Skipped (no value on the grid): ti (4786"),
        "{r}"
    );
    h.get_by_label(&format!("Grey: {short}"));
    let text = std::fs::read_to_string(&file).unwrap();
    for line in text.lines().skip(1) {
        let v: Vec<f64> = line.split('\t').map(|v| v.parse().unwrap()).collect();
        assert_eq!(
            (v[1].is_nan(), v[2].is_nan()),
            (false, v[0] > 9490.0),
            "{line}"
        );
    }
    let r = call(&mut h, json!({"file": file})).unwrap();
    assert!(r.contains(short), "{r}");
    // Two scans side by side in one file, the second ending sooner.
    let pairs = dir.join("pairs.dat");
    std::fs::write(
        &pairs,
        "Energy (eV)\ta\tEnergy (eV)\tb\n1\t1\t1\t5\n2\t1\t1.5\t6\n3\t1\t2\t7\n",
    )
    .unwrap();
    let r = call(&mut h, json!({"file": pairs})).unwrap();
    assert!(r.contains("not measured: b (1.0000–2.0000)"), "{r}");

    let e = call(
        &mut h,
        json!({"channel": "xanes", "e_start": 100.00005, "e_stop": 200}),
    )
    .unwrap_err();
    assert!(e.starts_with("no map from 100.00005 to 200 eV."), "{e}");
    for name in ["cu (8786", "short (8786", "ti (4786"] {
        assert!(e.contains(name), "{e}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A wavelet map names its group and the settings it was computed with, which
/// neither another group's selection nor the controls change after it.
#[test]
fn a_wavelet_map_says_what_it_is_of() {
    let dir = folder(
        "waveletof",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &["cu.dat", "low.dat"].map(|n| dir.join(n)));
    let app = h.state_mut();
    app.session.current = Some(1);
    app.wavelet.open = true;
    h.run();
    click(&mut h, "Compute");
    let shown = |h: &Harness<'static, XafsViewApp>| {
        let of = "low: k-weight 2, σ 1, R 0.5…6 Å, 256 R × ";
        h.query_all_by_label_contains(of)
            .any(|n| n.value().is_some_and(|l| l.starts_with(of)))
    };
    assert!(shown(&h));
    let app = h.state_mut();
    app.session.current = Some(0);
    let args = serde_json::from_value(serde_json::json!({ "kweight": 3 })).unwrap();
    let p = app.wavelet.check_mcp(&args).unwrap();
    app.wavelet.apply_mcp(p);
    h.run();
    assert!(shown(&h));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A wavelet call refused for want of χ(k) leaves the window, its parameters
/// and the transform shown as they were.
#[test]
fn a_wavelet_call_without_chi_changes_nothing() {
    let dir = folder("waveletchi", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let call = |app: &mut XafsViewApp, v: serde_json::Value| {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        app.handle_mcp_request(
            crate::mcp::McpRequest::Wavelet {
                args: serde_json::from_value(v).unwrap(),
                reply: tx,
            },
            &ctx,
        );
        rx.try_recv().unwrap()
    };
    call(app, serde_json::json!({})).unwrap();
    app.wavelet.open = false;
    app.session.current = None;
    let e = call(app, serde_json::json!({"rmax": 7.5})).unwrap_err();
    assert!(e.starts_with("No χ(k)"), "{e}");
    assert!(!app.wavelet.open);
    assert_ne!(app.wavelet.params().rmax, 7.5);
    assert!(app.wavelet.result_csv(&app.session.groups).is_some());
    std::fs::remove_dir_all(dir).unwrap();
}

/// The loader opened after an Athena project does not stage the project as a
/// scan: the groups read from it are not rebuilt from columns.
#[test]
fn the_loader_does_not_stage_an_athena_project() {
    let mut h = harness();
    h.run();
    assert!(h.state_mut().load_athena(ATHENA_PRJ.into()));
    settle(&mut h);
    let app = h.state_mut();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    app.apply_mcp_open_data(serde_json::from_value(serde_json::json!({})).unwrap(), tx);
    let r = rx.try_recv().unwrap();
    assert!(r.is_ok() && !app.open_data.has_staged(), "{r:?}");
    assert_eq!(app.loaded_paths(), Vec::<std::path::PathBuf>::new());
}

/// Autobk Start while a job runs keeps the staged files and the loader.
#[test]
fn autobk_start_keeps_the_staged_files_while_a_job_runs() {
    let dir = folder(
        "startbusy",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let app = h.state_mut();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let stage = serde_json::json!({"stage": [dir.join("low.dat")]});
    app.apply_mcp_open_data(serde_json::from_value(stage).unwrap(), tx);
    rx.try_recv().unwrap().unwrap();
    assert!(app.run_multi_autobk());
    assert_eq!(app.open_data_start(), Err(JOB_BUSY.to_owned()));
    assert!(app.open_data.open && app.open_data.has_staged());
    settle(&mut h);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A scan is loaded while its own group is: one rebinned from it, as any a
/// tool makes, does not stand for the file.
#[test]
fn a_scan_whose_rebinned_group_is_kept_loads_again() {
    let dir = folder("rebinload", &[("cu.dat", CU_XMU)]);
    let scan = dir.join("cu.dat");
    let mut h = harness();
    load(&mut h, std::slice::from_ref(&scan));
    h.state_mut().rebin.open = true;
    h.run();
    click(&mut h, "Make rebinned group");
    assert_eq!(h.state().loaded_paths(), std::slice::from_ref(&scan));
    h.state_mut().remove_group(0);
    h.run();
    assert_eq!(labels(&h), ["cu rebinned"]);
    let ctx = h.ctx.clone();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    h.state_mut().handle_mcp_request(
        crate::mcp::McpRequest::LoadData {
            paths: vec![scan],
            reply: tx,
        },
        &ctx,
    );
    settle(&mut h);
    let msg = rx.try_recv().unwrap().unwrap();
    assert!(!msg.contains("already loaded"), "{msg}");
    assert_eq!(labels(&h), ["cu rebinned", "cu"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Autobk Start with a reading format that cannot build keeps the staged
/// files and the loader, from MCP and from the button alike.
#[test]
fn autobk_start_keeps_the_staged_files_when_the_format_cannot_build() {
    fn args<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> T {
        serde_json::from_value(v).unwrap()
    }
    let dir = folder("startkeep", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    let app = h.state_mut();
    let call = |app: &mut XafsViewApp, v: serde_json::Value| {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        app.apply_mcp_open_data(args(v), tx);
        rx.try_recv().unwrap()
    };
    call(
        app,
        serde_json::json!({"stage": [dir.join("cu.dat")], "mode": "reference", "iref": "none"}),
    )
    .unwrap();
    let e = call(app, serde_json::json!({"start": true})).unwrap_err();
    assert!(e.contains("Reference mode needs an I_ref column"), "{e}");
    assert!(app.open_data.open && app.open_data.has_staged());
    let e = app.open_data_start().unwrap_err();
    assert!(e.contains("Reference mode needs an I_ref column"), "{e}");
    assert!(app.open_data.open && app.open_data.has_staged());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A tool's result goes when a group it was computed from changes, by a tool
/// or by AUTOBK, and stays when another group changes.
#[test]
fn a_tools_result_goes_with_a_change_of_its_groups() {
    use crate::mcp::DifferenceArgs;
    let dir = folder(
        "stale",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("other.dat", &shifted(1.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &[
            dir.join("cu.dat"),
            dir.join("low.dat"),
            dir.join("other.dat"),
        ],
    );
    let fallback = h.state().reduction.reduce_params();
    let difference = |h: &mut Harness<'static, XafsViewApp>| {
        let app = h.state_mut();
        app.difference
            .apply_mcp(
                &app.session.groups,
                &fallback,
                &DifferenceArgs {
                    mode: None,
                    standard: Some("cu".into()),
                    data: Some("low".into()),
                    form: Some("norm".into()),
                    multiplier: None,
                    invert: None,
                    xmin: None,
                    xmax: None,
                    make_group: None,
                    qmin: None,
                    qmax: None,
                    twopi: None,
                },
            )
            .unwrap();
        h.run();
    };
    let none = "The area under the difference between the red lines.";
    let replace = |h: &mut Harness<'static, XafsViewApp>, i: usize, scale: f64| {
        let app = h.state_mut();
        let mut g = app.session.groups[i].clone();
        for v in g.norm.iter_mut().flatten() {
            *v *= scale;
        }
        app.apply_group_changes(vec![GroupChange::Replace(i, g)]);
        h.run();
    };
    // The area, the one label written with six decimals.
    let area = |h: &Harness<'static, XafsViewApp>| {
        let labels = h.get_all_by_role(egui::accesskit::Role::Label);
        let mut area = labels
            .filter_map(|n| n.accesskit_node().value())
            .filter(|l| {
                l.split_once('.')
                    .is_some_and(|(_, d)| d.len() == 6 && l.parse::<f64>().is_ok())
            });
        area.next().expect("an area shown")
    };

    difference(&mut h);
    let before = area(&h);
    replace(&mut h, 2, 1.0);
    assert_eq!(area(&h), before);
    // A change of its data: the difference of the data now is shown.
    replace(&mut h, 1, 3.0);
    assert!(h.query_by_label(none).is_none());
    assert_ne!(area(&h), before);

    difference(&mut h);
    let before = area(&h);
    assert!(h.state_mut().run_multi_autobk());
    settle(&mut h);
    assert_ne!(area(&h), before, "of the data AUTOBK normalized again");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Whatever is computed from groups is shown, plotted and saved only while
/// they are as they were: every tool computes on known groups, which then
/// change in every way a user can change them.
mod held_results {
    use super::*;
    use crate::mcp::McpRequest;
    use egui::accesskit::{Action, ActionData, ActionRequest, Role, Toggled};
    use std::collections::BTreeSet;

    type App = Harness<'static, XafsViewApp>;

    macro_rules! ask {
        ($h:expr, $request:ident { $($field:ident: $value:expr),* }) => {{
            let h: &mut App = $h;
            let (reply, mut rx) = tokio::sync::oneshot::channel();
            let ctx = h.ctx.clone();
            h.state_mut()
                .handle_mcp_request(McpRequest::$request { $($field: $value,)* reply }, &ctx);
            let answer: Result<String, String> = rx.try_recv().unwrap_or_else(|_| {
                settle(h);
                rx.try_recv().unwrap()
            });
            answer
        }};
        ($h:expr, $request:ident, $args:tt) => {
            ask!($h, $request { args: serde_json::from_value(serde_json::json!($args)).unwrap() })
        };
    }

    struct Case {
        name: &'static str,
        /// The tools whose results it reads; the first names its window.
        tools: &'static [&'static str],
        /// The groups it is computed from, the first of them the current one.
        of: &'static [&'static str],
        run: fn(&mut App) -> Result<String, String>,
        /// Whether what it holds is a failure.
        fails: bool,
        save: Save,
        /// How a result kept after its groups changed says so.
        badge: Option<&'static str>,
        /// Lines that are no result and stay: a record of what was done to
        /// groups or files, a hint.
        records: &'static [&'static str],
        /// The buttons that compute it again for the settings on screen.
        press: &'static [&'static str],
        /// How a result kept after its settings changed names them.
        says: &'static [&'static str],
        /// How the lines begin that show the groups as they are: computing
        /// changes the groups.
        state: &'static [&'static str],
        /// In how many apps its settings are swept, side by side; none where
        /// another case sweeps them.
        parts: usize,
    }

    enum Save {
        None,
        /// The text of what the window saves.
        Text(fn(&mut App, &std::path::Path) -> Option<String>),
        /// It saves the held result that it shows.
        Shown,
    }

    const CASE: Case = Case {
        name: "",
        tools: &[],
        of: &["a"],
        run: |_| Ok(String::new()),
        fails: false,
        save: Save::None,
        badge: None,
        records: &[],
        press: &[],
        says: &[],
        state: &[],
        parts: 1,
    };

    const EVERY: &[&str] = &["a", "b", "c", "other", "far"];

    const CASES: &[Case] = &[
        Case {
            name: "main graph",
            press: &["Autobk Start"],
            parts: 6,
            tools: &["run_autobk", "run_multi_autobk", "set_graph"],
            run: |h| {
                let dir = h.state().session.folders.feffit_dir.clone().unwrap();
                ask!(h, Theory, {"path": dir.join("theory.chi")})?;
                ask!(h, RunAutobk {})
            },
            ..CASE
        },
        Case {
            name: "main graph of all groups",
            press: &["Autobk Start"],
            // Its settings are those of the main graph.
            parts: 0,
            tools: &["set_graph"],
            of: &["a", "b", "c", "other"],
            run: |h| ask!(h, SetGraph, {"show_all_groups": true}),
            ..CASE
        },
        Case {
            name: "data",
            // Its rows pick groups.
            parts: 0,
            tools: &["data"],
            of: EVERY,
            ..CASE
        },
        Case {
            name: "lcf fit",
            save: Save::Shown,
            press: &["Run LCF"],
            says: &["E range ["],
            parts: 2,
            tools: &["lcf"],
            of: &["b", "a", "c"],
            run: |h| {
                ask!(h, Lcf, {"target": "b", "standards": ["a", "c"], "emin": 8960.0,
                    "emax": 9060.0, "run": true})
            },
            ..CASE
        },
        Case {
            name: "lcf series",
            press: &["Fit 4 checked group(s) in turn"],
            says: &["E range [", "curve \"a\""],
            parts: 2,
            tools: &["lcf"],
            of: &["b", "a", "c", "far"],
            run: |h| {
                ask!(h, Lcf, {"standards": ["a", "c"], "emin": 8960.0, "emax": 9060.0,
                    "series": true})
            },
            save: Save::Shown,
            ..CASE
        },
        Case {
            name: "pca",
            press: &["Train", "Fit unknown"],
            says: &["E range [", "curve \"b\""],
            parts: 2,
            tools: &["pca"],
            of: &["a", "b", "c"],
            run: |h| {
                ask!(h, Pca, {"training": ["a", "c"], "unknown": "b", "emin": 8960.0,
                    "emax": 9060.0, "action": "train"})?;
                ask!(h, Pca, {"action": "fit"})
            },
            ..CASE
        },
        Case {
            name: "xanes",
            parts: 2,
            press: &["Clear cursors", "Peak"],
            // A list of readings, each marked at its energy.
            says: &["xanes mark "],
            tools: &["xanes"],
            run: |h| {
                let _ = ask!(h, Xanes, {"cursor": "clear"});
                ask!(h, Xanes, {"spectrum": "a", "array": "norm", "arctan": true,
                    "rlo": 8960.0, "rhi": 9000.0, "cursor": "peak"})
            },
            ..CASE
        },
        Case {
            name: "mback",
            press: &["Run MBACK"],
            says: &["spectrum a, Z 29"],
            tools: &["mback"],
            run: |h| ask!(h, Mback, {"spectrum": "a", "z": 29, "edge": "K"}),
            ..CASE
        },
        Case {
            name: "merge",
            press: &["Merge"],
            tools: &["merge"],
            of: &["a", "b"],
            run: |h| {
                let r = ask!(h, Merge, {"groups": ["a", "b"]});
                drop_made(h);
                r
            },
            ..CASE
        },
        Case {
            name: "merge that fails",
            press: &["Merge"],
            tools: &["merge"],
            of: &["a", "far"],
            run: |h| {
                let r = ask!(h, Merge, {"groups": ["a", "far"]});
                drop_made(h);
                r
            },
            records: &["Merge adds "],
            fails: true,
            ..CASE
        },
        Case {
            name: "merge without an edge step",
            press: &["Merge"],
            tools: &["merge"],
            of: &["a", "b"],
            run: |h| {
                if let Some(i) = labels(h).iter().position(|l| l == "b") {
                    h.state_mut().session.change(i, |g| g.edge_step = None);
                }
                let r = ask!(h, Merge, {"groups": ["a", "b"], "weight": "edge_step"});
                drop_made(h);
                r
            },
            records: &["Merge adds "],
            fails: true,
            ..CASE
        },
        Case {
            name: "align",
            press: &["Fit shifts"],
            tools: &["align"],
            of: &["a", "b", "far"],
            run: |h| {
                ask!(h, Align, {"mode": "align", "standard": "a", "data": ["b", "far"],
                    "apply": false})
            },
            ..CASE
        },
        Case {
            name: "align that fails",
            press: &["Fit shifts"],
            tools: &["align"],
            of: &["a", "b"],
            run: |h| {
                ask!(h, Align, {"mode": "align", "standard": "a", "data": ["b"],
                    "emin": 10.0, "emax": 10.5})
            },
            state: &["align curve \"b\" "],
            records: &["Fit shifts fills "],
            fails: true,
            ..CASE
        },
        Case {
            name: "calibrate",
            press: &["Calibrate"],
            state: &["main ", "align curve ", "align mark "],
            tools: &["align"],
            run: |h| ask!(h, Align, {"mode": "calibrate", "group": "a"}),
            records: &["Move a point "],
            ..CASE
        },
        Case {
            name: "difference",
            tools: &["difference"],
            of: &["a", "b"],
            run: |h| ask!(h, Difference, {"mode": "difference", "standard": "a", "data": "b"}),
            ..CASE
        },
        Case {
            name: "log-ratio",
            press: &["Fit"],
            tools: &["difference"],
            of: &["a", "b"],
            run: |h| ask!(h, Difference, {"mode": "log_ratio", "standard": "a", "data": "b"}),
            ..CASE
        },
        Case {
            name: "self_absorption",
            parts: 2,
            press: &["Correct"],
            tools: &["self_absorption"],
            run: |h| ask!(h, SelfAbs, {"group": "a", "formula": "CuO", "absorber": "Cu", "edge": "K"}),
            ..CASE
        },
        Case {
            name: "self_absorption that fails",
            parts: 2,
            press: &["Correct"],
            tools: &["self_absorption"],
            run: |h| {
                ask!(h, SelfAbs, {"group": "a", "formula": "Li2O", "absorber": "Li",
                    "edge": "K"})
            },
            records: &["Correct shows "],
            fails: true,
            ..CASE
        },
        Case {
            name: "ke_convert",
            tools: &["ke_convert"],
            run: |h| ask!(h, KeConvert, {"energy": 9100.0, "k": 5.0}),
            ..CASE
        },
        Case {
            name: "rebin",
            tools: &["rebin"],
            run: |h| ask!(h, Rebin, {"group": "a"}),
            ..CASE
        },
        Case {
            name: "rebin that fails",
            press: &["Rebin 2 checked group(s)"],
            tools: &["rebin"],
            of: &["a", "far"],
            run: |h| {
                // The grid gives far a point less than it takes, up to the
                // next `emin`.
                let pre = labels(h).iter().position(|l| l == "far").map_or(1.0, |i| {
                    let g = &h.state().session.groups[i];
                    g.e0.unwrap() - 30.0 - g.energy[0] + 0.5
                });
                let r = ask!(h, Rebin, {"groups": ["a", "far"], "pre": pre, "xanes": 50.0,
                    "make_group": true});
                drop_made(h);
                r
            },
            ..CASE
        },
        Case {
            name: "group_values",
            tools: &["group_values"],
            of: EVERY,
            run: |h| ask!(h, GroupValues, {"groups": "all"}),
            save: Save::Text(|h, path| {
                ask!(h, GroupValues, {"save": path}).ok()?;
                std::fs::read_to_string(path).ok()
            }),
            records: &["Saved "],
            ..CASE
        },
        Case {
            name: "peak_fit",
            press: &["Fit"],
            says: &["edge (atan)"],
            parts: 2,
            tools: &["peak_fit"],
            run: |h| {
                ask!(h, PeakFit, {"group": "a", "space": "flat", "emin": -20.0, "emax": 20.0,
                    "lineshapes": [{"shape": "atan", "name": "edge"}], "fit": true})
            },
            save: Save::Shown,
            ..CASE
        },
        Case {
            name: "peak_fit that warns",
            // Its settings are those of the fit above.
            parts: 0,
            tools: &["peak_fit"],
            run: |h| {
                ask!(h, PeakFit, {"group": "a", "space": "flat", "emin": -20.0, "emax": 30.0,
                    "lineshapes": [{"shape": "atan", "name": "edge"},
                        {"shape": "erf", "name": "odd", "center": 8996.0, "width": 0.0,
                            "fix": []}],
                    "fit": true})
            },
            save: Save::Shown,
            ..CASE
        },
        Case {
            name: "peak_fit in turn",
            press: &["Fit 2 checked group(s)"],
            says: &["group(s) in turn, ", "edge (atan)"],
            parts: 2,
            tools: &["peak_fit"],
            of: &["a", "b"],
            run: |h| {
                ask!(h, PeakFit, {"groups": ["a", "b"], "space": "flat", "emin": -20.0,
                    "emax": 20.0, "lineshapes": [{"shape": "atan", "name": "edge"}]})
            },
            save: Save::Shown,
            ..CASE
        },
        Case {
            name: "wavelet",
            press: &["Compute"],
            says: &["a: k-weight 2"],
            tools: &["wavelet"],
            run: |h| ask!(h, Wavelet, {"nr": 32}),
            save: Save::Text(|h, _| {
                let app = h.state();
                app.wavelet.result_csv(&app.session.groups)
            }),
            ..CASE
        },
        Case {
            name: "insitu_map",
            press: &["Build map"],
            says: &["XANES map (", "Energy (eV): "],
            parts: 2,
            tools: &["insitu_map"],
            of: EVERY,
            run: |h| ask!(h, InsituMap, {"channel": "xanes", "scan": 2}),
            save: Save::Text(|h, path| {
                ask!(h, InsituMap, {"save": path}).ok()?;
                std::fs::read_to_string(path).ok()
            }),
            records: &["Saved "],
            ..CASE
        },
        Case {
            name: "glitch marks",
            press: &["Find"],
            tools: &["edit_mu", "deglitch"],
            run: |h| ask!(h, EditMu, {"action": "find", "nsig": 3.0}),
            ..CASE
        },
        Case {
            name: "set_e0",
            press: &["Set"],
            state: &["far — E0 "],
            tools: &["set_e0"],
            of: &["far"],
            run: |h| ask!(h, SetE0, {"method": "white_line", "groups": ["far"]}),
            fails: true,
            ..CASE
        },
        Case {
            name: "data_type",
            press: &["Change"],
            tools: &["data_type"],
            of: &["far"],
            run: |h| ask!(h, DataType, {"to": "mu", "groups": ["far"]}),
            fails: true,
            ..CASE
        },
        Case {
            name: "run_fit",
            press: &["Run"],
            parts: 8,
            tools: &["run_fit", "get_results", "feffit_graph", "feffit_file"],
            run: |h| {
                fit_model(h);
                ask!(
                    h,
                    RunFit {
                        mode: Some("fit".into())
                    }
                )
            },
            save: Save::Shown,
            badge: Some("changed since"),
            ..CASE
        },
        Case {
            name: "run_fit nofit",
            press: &["Run"],
            parts: 4,
            tools: &["run_fit"],
            run: |h| {
                fit_model(h);
                ask!(
                    h,
                    RunFit {
                        mode: Some("nofit".into())
                    }
                )
            },
            save: Save::Shown,
            badge: Some("changed since"),
            ..CASE
        },
        Case {
            name: "feffit_batch",
            press: &["Run all"],
            parts: 2,
            tools: &["feffit_batch"],
            of: &["a", "b", "far"],
            run: |h| {
                fit_model(h);
                ask!(h, FeffitBatch, {"action": "run_all", "show_all_fits": true})
            },
            save: Save::Shown,
            badge: Some("stale"),
            fails: true,
            ..CASE
        },
    ];

    /// The tools that hold nothing computed from the loaded groups, and why.
    const HOLD_NOTHING: &[(&str, &str)] = &[
        ("load_data", "it adds groups"),
        (
            "add_path",
            "a path of the fit's model comes from a Feff file",
        ),
        (
            "remove_paths",
            "a path of the fit's model comes from a Feff file",
        ),
        (
            "set_path",
            "a path of the fit's model comes from a Feff file",
        ),
        ("select_groups", "it picks groups"),
        ("remove_groups", "it takes groups away"),
        ("set_zoom", "it moves the view of a graph"),
        ("graph", "it moves the view of a graph"),
        ("set_tab", "it turns to another view"),
        (
            "set_params",
            "it changes settings; run_autobk and run_fit compute",
        ),
        ("open_window", "it shows a window"),
        ("close_window", "it hides a window"),
        ("set_theme", "it colours the windows"),
        ("screenshot", "it takes the picture as it is asked"),
        ("log", "its lines are what happened, when it did"),
        (
            "watcher",
            "its lines are what became of each scan as it came in",
        ),
        (
            "plot_data",
            "its curves are copies taken when they were added",
        ),
        ("athena", "it writes the groups as it is asked"),
        ("open_data", "it reads files to make groups of"),
        ("time_resolved", "it reads the times in files"),
        ("theory", "its standard comes from a file"),
        ("folders", "it holds the folders of the project"),
        ("build_feff_inp", "it computes from a crystal's cell"),
        ("run_feff", "it computes from a feff.inp"),
        ("plot_sites", "it shows the atoms of a feff.inp"),
        ("ion_chamber", "it computes from the numbers typed"),
        ("powder", "it computes from the numbers typed"),
        ("periodic_table", "it shows the elements' tables"),
        ("about", "it names the program"),
    ];

    /// What of the app holds what a tool computes or is given.
    macro_rules! fields {
        ($($tool:literal: $($held:ident),+;)+ _: $($other:ident),+ $(,)?) => {
            /// Every field of the app: a new one has to be put under the tool
            /// that shows it, or below when it holds nothing shown to a user
            /// that comes from the groups.
            #[expect(dead_code)]
            fn every_field(app: &XafsViewApp) {
                let XafsViewApp { $($($held: _,)+)+ $($other: _),+ } = app;
            }
            const FIELDS: &[&str] = &[$($tool),+];
        };
    }

    fields! {
        "data": session, data_window_open, data_window_reveal, data_check_anchor;
        "set_graph": plot, show_all_groups, show_bkg, stack, stack_unit, gaps, last_tab, drawn;
        "set_params": reduction, own_chi_stems;
        "set_tab": tab;
        "run_fit": feffit, feffit_tab_run, feffit_show_all_fits;
        "feffit_batch": feffit_batch, feffit_batch_open;
        "open_data": open_data, import;
        "edit_mu": edit_xmu, glitches;
        "wavelet": wavelet;
        "plot_data": plot_data;
        "lcf": lcf;
        "pca": pca;
        "xanes": xanes;
        "mback": mback;
        "merge": merge;
        "align": align;
        "difference": difference;
        "self_absorption": selfabs;
        "rebin": rebin;
        "group_values": group_values;
        "peak_fit": peak_fit;
        "watcher": watcher;
        "data_type": data_type;
        "set_e0": set_e0;
        "periodic_table": periodic;
        "ion_chamber": ion_chamber;
        "powder": powder;
        "ke_convert": ke_convert;
        "time_resolved": time_resolved;
        "insitu_map": insitu, insitu_rebuild_after_reduce;
        "build_feff_inp": atoms_tab;
        "run_feff": feff_tab, feff_inp;
        "plot_sites": plot_sites;
        "folders": sub_base_draft;
        "about": about_open;
        "log": status;
        _: jobs, ui_scale, ui_scale_edited, dark_mode, mcp, mcp_port, mcp_job_reply, mcp_feff_reply,
            mcp_shot_replies, mcp_shot_tx, mcp_shot_rx,
    }

    /// The Feffit tab with the first Cu path in its fit.
    fn fit_model(h: &mut App) {
        let app = h.state_mut();
        app.tab = Tab::Feffit;
        if app.feffit.path_count() == 0 {
            let feff = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../feffit/tests/data/feff0001.dat"
            );
            app.mcp_add_path(serde_json::from_value(serde_json::json!({"path": feff})).unwrap())
                .unwrap();
        }
    }

    /// Take away the groups a tool made: here only what it shows counts.
    fn drop_made(h: &mut App) {
        let made = (0..labels(h).len())
            .filter(|&i| !EVERY.contains(&labels(h)[i].as_str()))
            .map(Into::into)
            .collect();
        ask!(h, RemoveGroups { indices: made }).unwrap();
    }

    fn at(h: &App, label: &str) -> usize {
        labels(h).iter().position(|l| l == label).unwrap()
    }

    /// Edit the group `who` as its own window does, the one then current.
    fn on(
        h: &mut App,
        who: &str,
        edit: impl FnOnce(&mut App) -> Result<String, String>,
    ) -> Result<String, String> {
        let i = at(h, who);
        let s = &mut h.state_mut().session;
        let was = (s.current.replace(i), std::mem::take(&mut s.selected));
        let done = edit(h);
        let app = h.state_mut();
        (app.session.current, app.session.selected) = was;
        app.replot_active_tab();
        done
    }

    fn reduce(h: &mut App, who: &str) -> Result<String, String> {
        on(h, who, |h| ask!(h, RunAutobk {}))
    }

    type Edit = fn(&mut App, &str) -> Result<String, String>;

    fn smooth(h: &mut App, who: &str) -> Result<String, String> {
        on(
            h,
            who,
            |h| ask!(h, EditMu, {"action": "smooth", "sigma": 1.0, "form": "gaussian"}),
        )
    }

    /// The ways a group changes, each with the tool that makes the change.
    const EDITS: &[(&str, &str, Edit)] = &[
        ("deglitched", "deglitch", |h, who| {
            on(h, who, |h| {
                ask!(
                    h,
                    Deglitch {
                        nsig: Some(3.0.into()),
                        apply: true
                    }
                )
            })
        }),
        ("smoothed", "", smooth),
        ("smoothed and undone", "", |h, who| {
            on(h, who, |h| ask!(h, EditMu, {"action": "undo"}))
        }),
        ("aligned", "align", |h, who| {
            let standard = if who == "other" { "c" } else { "other" };
            on(
                h,
                who,
                |h| ask!(h, Align, {"standard": standard, "data": [who], "apply": true}),
            )
        }),
        ("given another E0", "set_e0", |h, who| {
            on(
                h,
                who,
                |h| ask!(h, SetE0, {"method": "fraction", "fraction": 0.3, "groups": [who]}),
            )
        }),
        ("made XANES", "data_type", |h, who| {
            on(
                h,
                who,
                |h| ask!(h, DataType, {"to": "xanes", "groups": [who]}),
            )
        }),
        ("made μ(E)", "data_type", |h, who| {
            on(h, who, |h| ask!(h, DataType, {"to": "mu", "groups": [who]}))
        }),
        ("reduced again", "", |h, who| {
            on(h, who, |h| {
                ask!(
                    h,
                    SetParams {
                        args: Box::new(
                            serde_json::from_value(serde_json::json!({"autobk": {"rbkg": 1.4}}))
                                .unwrap()
                        )
                    }
                )?;
                ask!(h, RunAutobk {})
            })
        }),
    ];

    /// How the lines begin by which the windows of those tools say what they
    /// did, which stay when the groups change.
    const DONE: &[&str] = &[
        "E0 of ",
        "shifted ",
        "0 group(s) changed to ",
        "a calibrated: ",
        "made \"a rebinned\"",
        "made \"far rebinned\"",
        "made 2 rebinned ",
    ];

    /// All a user can read: the labels, the buttons that can be pressed, the
    /// picks, the curves of the graphs, and what the window saves.
    fn screen(h: &mut App, case: &Case, dir: &std::path::Path) -> BTreeSet<String> {
        let nodes = h.query_all_by(|_| true);
        let mut shown: Vec<String> = nodes
            .filter_map(|n| {
                let n = n.accesskit_node();
                match n.role() {
                    Role::Label => n.value(),
                    Role::Button if !n.is_disabled() => {
                        Some(format!("[{}] {:?}", n.label()?, n.toggled()))
                    }
                    Role::ComboBox => Some(format!("{}: {}", n.label()?, n.value()?)),
                    _ => None,
                }
            })
            .collect();
        let status = h.state().status.line().to_owned();
        shown.swap_remove(shown.iter().position(|t| *t == status).unwrap());
        // The log counts what went wrong before.
        let records = case.records.iter().chain(&["[Log"]);
        shown.retain(|t| !records.clone().any(|r| t.starts_with(r)));
        for window in ["main", case.tools[0]] {
            let Ok(plot) = h.state_mut().graph_of(window) else {
                continue;
            };
            shown.push(format!("{window} titled {:?}", plot.graph_title()));
            for m in plot.get_all_markers() {
                shown.push(format!("{window} mark {:?}", plot.marker_position(m)));
            }
            for c in plot.get_all_curves() {
                use std::hash::{Hash as _, Hasher as _};
                let data = plot.curve_data(c).unwrap();
                let mut hash = std::hash::DefaultHasher::new();
                for v in data.x.iter().chain(&data.y) {
                    v.to_bits().hash(&mut hash);
                }
                let name = plot.item_legend(c).unwrap_or("");
                shown.push(format!("{window} curve {name:?} {:016x}", hash.finish()));
            }
        }
        let saves = shown.iter().any(|t| {
            (t.starts_with("[Save") || t.starts_with("[Export")) && !t.starts_with("[Save curve/")
        });
        match case.save {
            Save::Text(save) if saves => {
                let text = save(h, &dir.join("saved.txt")).unwrap();
                shown.push(format!("saved {text}"));
            }
            Save::Text(_) | Save::Shown => {}
            Save::None => assert!(!saves, "{} saves what is not read here", case.name),
        }
        shown.into_iter().collect()
    }

    /// The spectrum up to 9400 eV, with a spike for a deglitch to take out.
    fn spiked(text: &str) -> String {
        let mut rows: Vec<[f64; 2]> = text
            .lines()
            .filter_map(|l| {
                let mut v = l.split_whitespace().map(str::parse);
                Some([v.next()?.ok()?, v.next()?.ok()?])
            })
            .filter(|[e, _]| *e < 9400.0)
            .collect();
        let at = rows.len() * 3 / 4;
        rows[at][1] += 0.4;
        let rows: Vec<String> = rows.iter().map(|[e, mu]| format!("{e} {mu}")).collect();
        format!("# energy mu\n{}\n", rows.join("\n"))
    }

    /// A spectrum of another edge that ends just above it: it can be
    /// normalized, but has no χ(k) and no energy in common with the others.
    fn far() -> String {
        shifted(-1900.0)
            .lines()
            .filter(|l| {
                let e = l.split_whitespace().next().map(str::parse::<f64>);
                matches!(e, Some(Ok(e)) if e < 7082.0)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The app with every spectrum loaded in `dir`, and the case's window open
    /// on its groups.
    fn opened(case: &Case, test: &str) -> (App, std::path::PathBuf) {
        let texts = [
            ("other.dat", spiked(&cu_mixture(0.9))),
            ("a.dat", spiked(CU_XMU)),
            ("b.dat", spiked(&cu_mixture(0.5))),
            ("c.dat", spiked(&cu_mixture(0.1))),
            ("far.dat", far()),
        ];
        let files: Vec<(&str, &str)> = texts.iter().map(|(n, t)| (*n, t.as_str())).collect();
        let dir = folder(&format!("{test} {}", case.name), &files);
        for (name, r) in [("theory.chi", 2.2), ("picked.chi", 3.5)] {
            let rows = (0..400).map(|i| 0.05 * f64::from(i));
            let rows = rows.map(|k| format!("{k} {}\n", (2.0 * k * r).sin() * (-k / 5.0).exp()));
            std::fs::write(dir.join(name), rows.collect::<String>()).unwrap();
        }
        let mut h = harness();
        let paths: Vec<_> = files.iter().map(|(n, _)| dir.join(n)).collect();
        load(&mut h, &paths);
        ask!(&mut h, DataType, {"to": "xanes", "groups": ["far"]}).unwrap();
        reduce(&mut h, "far").unwrap();
        h.state_mut().session.folders.feffit_dir = Some(dir.clone());
        h.state_mut().tab = Tab::Autobk;
        if let Ok((open, _)) = h.state_mut().mcp_window_slot(case.tools[0]) {
            *open = true;
        }
        pick(&mut h, case);
        (h, dir)
    }

    fn pick(h: &mut App, case: &Case) {
        let of: Vec<usize> = case
            .of
            .iter()
            .filter(|l| labels(h).iter().any(|k| k == *l))
            .map(|l| at(h, l))
            .collect();
        pick_at(h, &of);
    }

    fn pick_at(h: &mut App, of: &[usize]) {
        let s = &mut h.state_mut().session;
        s.current = of.first().copied();
        s.selected = of.iter().copied().collect();
        h.state_mut().replot_active_tab();
    }

    fn sweep(case: &Case) -> Vec<String> {
        let mut found = Vec::new();
        let (mut h, dir) = opened(case, "held");
        let h = &mut h;
        let see = |h: &mut App| {
            settle(h);
            let mut shown = screen(h, case, &dir);
            shown.retain(|t| !DONE.iter().any(|d| t.starts_with(d)));
            shown
        };
        let blank = see(h);
        let r = (case.run)(h);
        assert_eq!(r.is_err(), case.fails, "{}: {r:?}", case.name);
        let mut s0 = see(h);

        let compute = |h: &mut App, who: Option<&str>| {
            let mut done = (case.run)(h);
            if let Some(who) = who
                && done.is_err() != case.fails
            {
                let _ = reduce(h, who);
                done = (case.run)(h);
            }
            done.is_err() == case.fails
        };
        let mut held = true;
        let mut own = |h: &mut App, s0: &mut BTreeSet<String>, who: &str, what: &str| {
            let here = labels(h).iter().any(|l| l == who);
            let s1 = see(h);
            let done = compute(h, here.then_some(who));
            let s2 = see(h);
            // A tool refuses a group removed and leaves its window as it was.
            let names_it = |t: &str| {
                !here
                    && t.split(|c: char| !c.is_alphanumeric())
                        .any(|word| word == who)
            };
            // A hint of what to do is no result.
            let state = |t: &str| here && case.state.iter().any(|s| t.starts_with(s));
            let stale: Vec<&String> = s0
                .intersection(&s1)
                .filter(|t| held && (!s2.contains(*t) || names_it(t)) && !blank.contains(*t))
                .filter(|t| !state(t))
                .collect();
            let says =
                |s: &BTreeSet<String>| case.badge.is_some_and(|b| s.iter().any(|t| t.contains(b)));
            if !stale.is_empty() && (!says(&s1) || says(&s2)) {
                found.push(format!("{}: {what}: stale {stale:.200?}", case.name));
            }
            let changed = s0.difference(&s2).next().is_some();
            *s0 = s2;
            held = done;
            (done, changed)
        };
        for (what, tool, edit) in EDITS {
            let who = case.of[0];
            // Nothing is left to undo where computing changes the group.
            let undone = *what == "smoothed and undone" && !case.state.is_empty();
            if case.tools.contains(tool) || who == "far" || undone {
                continue;
            }
            if let Err(e) = edit(h, who) {
                panic!("{}: {who} not {what}: {e}", case.name);
            }
            let (done, _) = own(h, &mut s0, who, what);
            // XANES has no χ(k) to compute with.
            assert!(done || *what == "made XANES", "{}: {who} {what}", case.name);
        }
        for who in case.of {
            let i = at(h, who);
            let saved = h.state().session.groups[i].clone();
            let donor = if *who == "c" { "b" } else { "c" };
            let mut new = h.state().session.groups[at(h, donor)].clone();
            new.label = saved.label.clone();
            h.state_mut().session.change(i, |g| *g = new);
            let (_, changed) = own(h, &mut s0, who, &format!("{who} given new data"));
            assert!(changed, "{} shows nothing of {who}", case.name);
            ask!(
                h,
                RemoveGroups {
                    indices: vec![i.into()]
                }
            )
            .unwrap();
            own(h, &mut s0, who, &format!("{who} removed"));
            h.state_mut().session.add_group(saved);
            pick(h, case);
            assert!(compute(h, None), "{}: {who} back", case.name);
            s0 = see(h);
        }

        if case.of.len() < EVERY.len() {
            // The standard keeps its file's name only while its group is current.
            let see = |h: &mut App| {
                let mut s = see(h);
                s.retain(|t| t != "theory.chi" && t != "(the group's standard)");
                s
            };
            let mut elsewhere = |h: &mut App, what: &str| {
                let s1 = see(h);
                let _ = (case.run)(h);
                let s2 = see(h);
                if s1 != s2 {
                    let (gone, new): (Vec<_>, Vec<_>) =
                        (s1.difference(&s2).collect(), s2.difference(&s1).collect());
                    found.push(format!(
                        "{}: {what}: {gone:.200?} != {new:.200?}",
                        case.name
                    ));
                }
            };
            smooth(h, "other").unwrap();
            elsewhere(h, "other smoothed");
            let i = at(h, "other");
            h.state_mut().move_group(i, false);
            elsewhere(h, "other moved");
            let i = at(h, "other");
            ask!(
                h,
                RemoveGroups {
                    indices: vec![i.into()]
                }
            )
            .unwrap();
            elsewhere(h, "other removed");
        }
        std::fs::remove_dir_all(dir).unwrap();
        found
    }

    #[test]
    fn every_tool_is_swept_or_holds_nothing() {
        let tools: BTreeSet<String> = crate::mcp::XafsMcp::tool_router()
            .list_all()
            .into_iter()
            .map(|t| t.name.into_owned())
            .chain(crate::mcp::WINDOW_NAMES.iter().map(|&n| n.to_owned()))
            .collect();
        let swept: BTreeSet<&str> = CASES.iter().flat_map(|c| c.tools).copied().collect();
        let free: BTreeSet<&str> = HOLD_NOTHING.iter().map(|(n, _)| *n).collect();
        for t in &tools {
            assert!(
                swept.contains(&**t) != free.contains(&**t),
                "{t} needs a case that computes with it, or a reason why it holds nothing"
            );
        }
        for t in swept.iter().chain(&free).chain(FIELDS) {
            assert!(tools.contains(*t), "no tool {t}");
        }
    }

    /// What takes a group for something other than its E0, with the reason.
    const E0_NOT_USED: &[(&str, &str)] = &[
        ("set_e0", "it sets E0 again"),
        (
            "align data",
            "their E0 only starts the search for the shift",
        ),
        ("set_graph", "it draws what run_autobk made and told"),
        ("deglitch", "it takes points away by energy"),
        ("insitu_map", "its range is in energy"),
        ("run_fit", "it fits the χ(k) run_autobk made and told"),
        ("feffit_graph", "it draws what run_fit fitted"),
        ("feffit_file", "it writes what run_fit fitted"),
        ("feffit_batch", "it fits the χ(k) run_autobk made and told"),
        ("wavelet", "it transforms the χ(k) run_autobk made and told"),
        ("data", "it lists the groups"),
    ];

    /// The E0 of a group stays when its energies move, so what then works about
    /// it, or makes a group of it, says so by the group's name, once in its
    /// answer and once in its window. Nothing is said of a group whose E0 was
    /// set again.
    #[test]
    fn what_works_about_an_e0_left_behind_by_a_shift_says_so() {
        use serde_json::json;
        let left_behind = [
            (
                "align",
                json!({"standard": "cu", "data": ["left", "again"]}),
            ),
            ("set_e0", json!({"method": "default", "groups": ["again"]})),
        ];
        let note = " is from before its energy shift of ";
        what_works_about_the_e0_of_left_says_so("leftbehind", note, &left_behind, false);
    }

    /// The same of an E0 set outside the data, in place of which one is found:
    /// a group made has that one, so its note cannot stand for its source's.
    #[test]
    fn what_works_about_an_e0_outside_the_data_says_so() {
        use serde_json::json;
        let outside = [
            ("select_groups", json!({"indices": [2]})),
            ("set_params", json!({"autobk": {"e0": 5000}})),
            ("run_autobk", json!({})),
        ];
        let note = " is outside its energies: ";
        what_works_about_the_e0_of_left_says_so("outside", note, &outside, true);
    }

    /// Runs each tool on the group `left`, whose E0 is one to say `note` of
    /// once `setup` is done, and on `again`, whose E0 is not. One set `outside`
    /// the data is that of each group a run reduces with it, and no E0 to align
    /// foils at.
    fn what_works_about_the_e0_of_left_says_so(
        name: &str,
        note: &str,
        setup: &[(&str, serde_json::Value)],
        outside: bool,
    ) {
        use serde_json::{Value, json};
        let told = |texts: &[&str]| -> Vec<String> {
            let parts = texts
                .iter()
                .flat_map(|text| text.lines())
                .flat_map(|line| line.split("; "));
            let of = |part: &str| {
                let (before, _) = part.split_once(note)?;
                let taken = [", taken from ", ", of "];
                let taken = taken.iter().find_map(|t| before.split_once(t));
                let who = match taken {
                    Some((_, who)) => who.trim_end_matches(','),
                    None => {
                        let who = before.rsplit_once(": ")?.0;
                        who.rsplit_once(": ").map_or(who, |(_, who)| who)
                    }
                };
                Some(who.trim_start_matches("# ").to_owned())
            };
            parts.filter_map(of).collect()
        };

        let shapes = json!([{"shape": "atan"}]);
        let dir = folder(
            name,
            &[
                ("cu.dat", CU_XMU),
                ("b.dat", &cu_mixture(0.4)),
                ("left.dat", &shifted(2.0)),
                ("again.dat", &shifted(2.0)),
            ],
        );
        // What takes the group X, and by which argument. By no argument: the
        // current group X, or X and `cu` checked.
        let cases: Vec<(&str, &str, Value)> = vec![
            ("run_autobk", "", json!({})),
            ("run_multi_autobk", "", json!({})),
            (
                "edit_mu",
                "",
                json!({"action": "trim", "lo": 8800, "hi": 9800}),
            ),
            ("get_results", "", json!({})),
            ("group_values", "", json!({"groups": "checked"})),
            ("data_type", "", json!({"to": "xanes", "scope": "current"})),
            ("data_type", "", json!({"to": "xanes", "scope": "checked"})),
            (
                "lcf",
                "",
                json!({"target": "cu", "standards": ["cu", "b"], "series": true}),
            ),
            ("xanes", "spectrum", json!({"spectrum": "X"})),
            ("mback", "spectrum", json!({"spectrum": "X"})),
            (
                "lcf",
                "target",
                json!({"target": "X", "standards": ["cu", "b"]}),
            ),
            (
                "lcf",
                "standards",
                json!({"target": "cu", "standards": ["X", "b"]}),
            ),
            (
                "pca",
                "training",
                json!({"action": "train", "training": ["X", "cu", "b"]}),
            ),
            ("pca", "unknown", json!({"action": "fit", "unknown": "X"})),
            (
                "merge",
                "standard",
                json!({"space": "mu", "groups": ["cu", "X"], "standard": "X"}),
            ),
            (
                "merge",
                "standard",
                json!({"space": "norm", "groups": ["cu", "b", "X"], "standard": "X"}),
            ),
            (
                "merge",
                "groups",
                json!({"space": "norm", "groups": ["cu", "X"], "standard": "cu"}),
            ),
            (
                "merge",
                "groups",
                json!({"space": "chi", "groups": ["cu", "b", "X"], "standard": "cu"}),
            ),
            (
                "align",
                "standard",
                json!({"standard": "X", "data": ["cu"]}),
            ),
            (
                "align",
                "standard",
                json!({"standard": "X", "data": ["cu", "b"], "apply": false}),
            ),
            (
                "align",
                "standard",
                json!({"standard": "X", "data": ["cu"], "compare": "reference"}),
            ),
            (
                "align",
                "group",
                json!({"mode": "calibrate", "group": "X", "compare": "mu"}),
            ),
            (
                "difference",
                "standard",
                json!({"standard": "X", "data": "cu"}),
            ),
            (
                "difference",
                "standard",
                json!({"standard": "X", "data": "cu", "form": "flat", "make_group": true}),
            ),
            ("difference", "data", json!({"standard": "cu", "data": "X"})),
            (
                "difference",
                "data",
                json!({"standard": "cu", "data": "X", "form": "flat", "make_group": true}),
            ),
            (
                "difference",
                "data",
                json!({"mode": "log_ratio", "standard": "cu", "data": "X"}),
            ),
            (
                "self_absorption",
                "group",
                json!({"group": "X", "formula": "CuO"}),
            ),
            (
                "self_absorption",
                "group",
                json!({"group": "X", "formula": "CuO", "make_group": true}),
            ),
            (
                "self_absorption",
                "group",
                json!({"group": "X", "formula": "CuO", "algorithm": "booth", "make_group": true}),
            ),
            ("ke_convert", "", json!({"energy": 9100, "k": 5})),
            ("rebin", "group", json!({"group": "X"})),
            (
                "rebin",
                "groups",
                json!({"groups": ["X"], "make_group": true}),
            ),
            (
                "rebin",
                "groups",
                json!({"groups": ["X", "cu"], "make_group": true}),
            ),
            (
                "peak_fit",
                "group",
                json!({"group": "X", "lineshapes": shapes}),
            ),
            (
                "peak_fit",
                "groups",
                json!({"groups": ["X"], "lineshapes": shapes}),
            ),
            (
                "peak_fit",
                "groups",
                json!({"groups": ["cu", "X"], "lineshapes": shapes}),
            ),
            (
                "data_type",
                "groups",
                json!({"to": "xanes", "groups": ["X"]}),
            ),
            (
                "data_type",
                "groups",
                json!({"to": "norm", "groups": ["X", "cu"]}),
            ),
            (
                "watcher",
                "standard",
                json!({"action": "start", "dir": dir, "pattern": "none", "standard": "X"}),
            ),
        ];

        // What makes a group beside its result, where no group can be made of
        // it: the refusal gives that result.
        let unmade: Vec<(&str, &str, Value)> = vec![
            (
                "align",
                "standard",
                json!({"standard": "X", "data": ["cu", "b"]}),
            ),
            (
                "difference",
                "standard",
                json!({"standard": "X", "data": "cu", "form": "mu", "make_group": true}),
            ),
            (
                "difference",
                "data",
                json!({"standard": "cu", "data": "X", "form": "mu", "make_group": true}),
            ),
            (
                "self_absorption",
                "group",
                json!({"group": "X", "formula": "CuO", "algorithm": "fluo", "make_group": true}),
            ),
            (
                "self_absorption",
                "group",
                json!({"group": "X", "formula": "CuO", "algorithm": "booth", "make_group": true}),
            ),
            (
                "rebin",
                "groups",
                json!({"groups": ["X"], "make_group": true}),
            ),
            (
                "rebin",
                "groups",
                json!({"groups": ["cu", "X"], "make_group": true}),
            ),
        ];

        let names = |tool: &str, arg: &str| format!("{tool} {arg}").trim_end().to_owned();
        let swept: BTreeSet<String> = cases.iter().map(|(t, a, _)| names(t, a)).collect();
        let free: BTreeSet<String> = E0_NOT_USED.iter().map(|(t, _)| (*t).to_owned()).collect();
        for tool in crate::mcp::XafsMcp::tool_router().list_all() {
            let args = tool
                .input_schema
                .get("properties")
                .and_then(Value::as_object);
            let takes: Vec<String> = args
                .into_iter()
                .flatten()
                .filter(|(_, schema)| schema.to_string().contains("GroupRef"))
                .map(|(arg, _)| names(&tool.name, arg))
                .collect();
            let makes = args.is_some_and(|args| args.contains_key("make_group"));
            assert!(
                !makes || unmade.iter().any(|(t, _, _)| *t == tool.name),
                "{} needs a case where no group is made",
                tool.name
            );
            let computes = !HOLD_NOTHING.iter().any(|(t, _)| *t == tool.name);
            let of_none = (takes.is_empty() && computes).then(|| tool.name.to_string());
            for t in takes.into_iter().chain(of_none) {
                let whole = free.contains(&*tool.name);
                assert!(
                    swept.contains(&t) != (whole || free.contains(&t)),
                    "{t} needs a case, or a reason why no E0 matters to it"
                );
            }
        }

        let mut h = harness();
        load(
            &mut h,
            &["cu.dat", "b.dat", "left.dat", "again.dat"].map(|f| dir.join(f)),
        );
        let client = crate::mcp::TestClient::new(h.ctx.clone());
        let mut bench = ToolBench { h, client, dir };
        let computed = [
            ("run_multi_autobk", json!({})),
            ("set_e0", json!({"method": "default", "scope": "all"})),
        ];
        let away = [("set_tab", json!({"tab": "Atoms"}))];
        for (tool, args) in computed.iter().chain(setup).chain(&away) {
            bench.call(tool, args).unwrap();
        }
        let start = bench.h.state().session.clone();

        let mut wrong = Vec::new();
        for (x, other) in [("left", 3), ("again", 2)] {
            let app = bench.h.state_mut();
            app.session = start.clone();
            let gone = json!({"indices": [other]});
            bench.call("remove_groups", &gone).unwrap();
            let start = bench.h.state().session.clone();
            let runs = cases.iter().map(|case| (case, false));
            let runs = runs.chain(unmade.iter().map(|case| (case, true)));
            for ((tool, arg, args), fails) in runs {
                let args = args.to_string().replace("\"X\"", &format!("\"{x}\""));
                let args: Value = serde_json::from_str(&args).unwrap();
                bench.set_windows(false);
                let session = &mut bench.h.state_mut().session;
                *session = start.clone();
                // The Data type window lists what is current or checked.
                let at = if arg.is_empty() || *tool == "data_type" {
                    2
                } else {
                    1
                };
                session.current = Some(at);
                session.selected = [0, at].into();
                if args["compare"] == "reference" {
                    for i in 0..3 {
                        session.change(i, |g| {
                            let e0 = g.reduced_with.as_ref().unwrap().pre.e0;
                            let (mu, athena) = (g.mu.clone(), None);
                            g.reference = Some(feffit::xasdata::Reference { mu, e0, athena });
                        });
                    }
                }
                if fails {
                    for i in 0..3 {
                        session.change(i, |g| {
                            let with = g.reduced_with.as_mut().unwrap();
                            (with.autobk.kmin, with.ft.kstep) = (90.0, 0.0);
                        });
                    }
                }
                if *tool == "pca" {
                    let train = json!({"action": "train", "training": ["cu", "b"]});
                    bench.call(tool, &train).unwrap();
                }
                let reply = bench.call(tool, &args);
                if outside && x == "left" && args["compare"] == "reference" {
                    let refused = reply.unwrap_err();
                    let why = "fewer than 2 points about the standard's E0";
                    assert!(refused.contains(why), "{tool} {args}: {refused}");
                    continue;
                }
                let args = format!("{args}{}", if fails { ", which fails" } else { "" });
                let reply = match reply {
                    Err(e) if fails => e,
                    Ok(reply) if !fails => reply,
                    other => panic!("{tool} {args}: {other:?}"),
                };
                settle(&mut bench.h);

                let want = match *tool {
                    _ if x != "left" => vec![],
                    "run_autobk" if outside => vec!["cu", x],
                    "run_multi_autobk" if outside => vec!["cu", "b", x],
                    _ => vec![x],
                };
                let answer = told(&[&reply]);
                if answer != want {
                    wrong.push(format!("{tool} {args}: answer {answer:?}: {reply}"));
                }
                let app = bench.h.state_mut();
                let open = app.mcp_window_slot(tool).is_ok_and(|(open, _)| *open);
                let line = app.status.line().to_owned();
                let labels: Vec<String> = bench
                    .h
                    .query_all_by(|n| n.role() == Role::Label)
                    .filter_map(|n| n.accesskit_node().value())
                    .filter(|text| *text != line)
                    .collect();
                let shown = told(&labels.iter().map(String::as_str).collect::<Vec<_>>());
                // The calibration sets E0 where it puts the edge.
                let want = if args.contains("calibrate") {
                    Vec::new()
                } else {
                    want
                };
                if open && shown != want {
                    wrong.push(format!("{tool} {args}: window {shown:?}"));
                }
                if *tool == "watcher" {
                    bench.call(tool, &json!({"action": "stop"})).unwrap();
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        std::fs::remove_dir_all(&bench.dir).unwrap();
    }

    /// The Set E0 window lists the E0 of its groups, and says which is from
    /// before a shift until it is set again.
    #[test]
    fn the_set_e0_window_tells_of_an_e0_left_behind_by_a_shift() {
        use serde_json::json;
        let files = [("cu.dat", CU_XMU), ("left.dat", &*shifted(2.0))];
        let dir = folder("sete0left", &files);
        let mut h = harness();
        load(&mut h, &["cu.dat", "left.dat"].map(|f| dir.join(f)));
        let client = crate::mcp::TestClient::new(h.ctx.clone());
        let mut bench = ToolBench { h, client, dir };
        for (tool, args) in [
            ("run_multi_autobk", json!({})),
            ("set_e0", json!({"method": "default", "scope": "all"})),
            ("align", json!({"standard": "cu", "data": ["left"]})),
        ] {
            bench.call(tool, &args).unwrap();
        }
        bench.set_windows(false);
        bench.h.state_mut().set_e0.open = true;
        settle(&mut bench.h);
        bench.h.get_by_label_contains("left — E0 ");
        let note = " is from before its energy shift of ";
        let told = |bench: &ToolBench| -> Vec<String> {
            let labels = bench.h.query_all_by_label_contains(note);
            labels.filter_map(|n| n.accesskit_node().value()).collect()
        };
        let before = told(&bench);
        assert!(
            matches!(&before[..], [line] if line.starts_with("left: E0 ")),
            "{before:?}"
        );
        click(&mut bench.h, "Set");
        settle(&mut bench.h);
        assert_eq!(told(&bench), [""; 0]);
        std::fs::remove_dir_all(&bench.dir).unwrap();
    }

    /// The k ↔ E window converts with the E0 its group has now, and with the
    /// note on it, until another E0 is typed or given. The two stay together
    /// where the group has no E0 any more, or is not there.
    #[test]
    fn an_e0_left_behind_is_told_in_the_k_e_window_while_it_is_the_groups() {
        use serde_json::json;
        let files = [("cu.dat", CU_XMU), ("left.dat", &*shifted(2.0))];
        let dir = folder("keleft", &files);
        let mut h = harness();
        load(&mut h, &["cu.dat", "left.dat"].map(|f| dir.join(f)));
        let client = crate::mcp::TestClient::new(h.ctx.clone());
        let mut bench = ToolBench { h, client, dir };
        for (tool, args) in [
            ("run_multi_autobk", json!({})),
            ("set_e0", json!({"method": "default", "scope": "all"})),
        ] {
            bench.call(tool, &args).unwrap();
        }
        bench.set_windows(false);
        bench.h.state_mut().session.current = Some(1);
        bench.h.state_mut().ke_convert.open = true;
        settle(&mut bench.h);
        let align = json!({"standard": "cu", "data": ["left"]});
        bench.call("align", &align).unwrap();
        bench.h.state_mut().align.open = false;
        // The E0 stays that of the group active before.
        bench.h.state_mut().session.current = Some(0);

        let told = |bench: &mut ToolBench| -> (f64, [bool; 2]) {
            settle(&mut bench.h);
            let note = "left: E0 ";
            let field = number(&bench.h, Role::SpinButton, "Edge E₀ (eV)");
            let shown = (bench.h)
                .query_all_by(|n| n.role() == Role::Label)
                .filter_map(|n| n.accesskit_node().value())
                .any(|text| text.starts_with(note));
            let answer = bench.call("ke_convert", &json!({})).unwrap();
            (field, [shown, answer.contains(note)])
        };
        let of_left = |bench: &ToolBench| bench.h.state().session.groups[1].e0.unwrap();

        let was = of_left(&bench);
        assert_eq!(told(&mut bench), (was, [true; 2]));
        type_in(&mut bench.h, "Edge E₀ (eV)", "8980");
        assert_eq!(told(&mut bench), (8980.0, [false; 2]));

        bench.h.state_mut().session.current = Some(1);
        settle(&mut bench.h);
        click(&mut bench.h, "use group E₀");
        assert_eq!(told(&mut bench), (was, [true; 2]));
        bench.call("ke_convert", &json!({"e0": 8981})).unwrap();
        assert_eq!(told(&mut bench), (8981.0, [false; 2]));

        // A deglitched group has no E0 until it is computed again.
        let edit = json!({"nsig": 2, "apply": true});
        let gone = json!({"indices": [1]});
        let lose = |bench: &mut ToolBench, tool: &str, args: &serde_json::Value| {
            let session = &mut bench.h.state_mut().session;
            session.current = Some(0);
            session.selected = [1].into();
            bench.call(tool, args).unwrap();
            let left = bench.h.state().session.groups.get(1);
            assert_eq!(left.and_then(|g| g.e0), None, "{tool}");
        };
        let start = bench.h.state().session.clone();
        let follow = |bench: &mut ToolBench| {
            bench.h.state_mut().session = start.clone();
            settle(&mut bench.h);
            click(&mut bench.h, "use group E₀");
        };
        for (tool, args) in [("deglitch", &edit), ("remove_groups", &gone)] {
            follow(&mut bench);
            lose(&mut bench, tool, args);
            assert_eq!(told(&mut bench), (was, [true; 2]), "{tool}");
            type_in(&mut bench.h, "Edge E₀ (eV)", "8980");
            assert_eq!(told(&mut bench), (8980.0, [false; 2]), "{tool}");
        }

        follow(&mut bench);
        lose(&mut bench, "deglitch", &edit);
        bench.h.state_mut().session.current = Some(1);
        settle(&mut bench.h);
        bench.call("run_autobk", &json!({})).unwrap();
        assert_eq!(of_left(&bench), was);
        assert_eq!(told(&mut bench), (was, [true; 2]), "computed again");
        let again = json!({"method": "default", "groups": ["left"]});
        bench.call("set_e0", &again).unwrap();
        let now = of_left(&bench);
        assert_ne!(now, was);
        assert_eq!(told(&mut bench), (now, [false; 2]));
        lose(&mut bench, "deglitch", &edit);
        assert_eq!(told(&mut bench), (now, [false; 2]), "and lost again");
        std::fs::remove_dir_all(&bench.dir).unwrap();
    }

    /// A setting on the screen: its kind and label, and which of those alike.
    type Setting = (String, usize);

    /// The controls of the tab, or of the window which are not there without
    /// it, each with what it is set to.
    struct Settings {
        /// What is on the screen when the window is not.
        elsewhere: BTreeSet<egui::accesskit::NodeId>,
        /// The tabs and the buttons over a graph, which set how it is seen.
        chrome: BTreeSet<String>,
    }

    impl Settings {
        /// Those of the case's window, or without a window of the tab. The app
        /// shows a graph, whose own settings are no such buttons.
        fn of(h: &mut App, case: &Case) -> Settings {
            let mut it = Settings {
                elsewhere: BTreeSet::new(),
                chrome: BTreeSet::new(),
            };
            it.chrome = it.buttons(h);
            (case.run)(h).ok();
            if let Ok((open, _)) = h.state_mut().mcp_window_slot(case.tools[0]) {
                *open = false;
                pick(h, case);
                settle(h);
                // A window has buttons of its own under the same names.
                it.chrome.clear();
                it.chrome = it.buttons(h);
                it.elsewhere = ids(h);
                *h.state_mut().mcp_window_slot(case.tools[0]).unwrap().0 = true;
                settle(h);
            }
            it
        }

        fn buttons(&self, h: &App) -> BTreeSet<String> {
            let shown = self.now(h).into_iter().map(|((kind, _), _)| kind);
            shown.filter(|k| k.starts_with("Button ")).collect()
        }

        fn all<'h>(&self, h: &'h App) -> Vec<(Setting, String, egui_kittest::Node<'h>)> {
            let mut found: Vec<(Setting, String, egui_kittest::Node<'h>)> = Vec::new();
            for node in h.query_all_by(|_| true) {
                let n = node.accesskit_node();
                let to = match n.role() {
                    Role::CheckBox | Role::RadioButton | Role::Button => {
                        n.toggled().map(|t| format!("{t:?}"))
                    }
                    Role::SpinButton | Role::Slider => n.numeric_value().map(|v| v.to_string()),
                    Role::ComboBox | Role::TextInput | Role::MultilineTextInput => n.value(),
                    _ => None,
                };
                let Some(to) = to.filter(|_| !n.is_disabled()) else {
                    continue;
                };
                let kind = format!("{:?} {}", n.role(), n.label().unwrap_or_default());
                if self.elsewhere.contains(&n.locate().0) || self.chrome.contains(&kind) {
                    continue;
                }
                let nth = found.iter().filter(|((k, _), ..)| *k == kind).count();
                found.push(((kind, nth), to, node));
            }
            found
        }

        fn now(&self, h: &App) -> Vec<(Setting, String)> {
            self.all(h).into_iter().map(|(s, to, _)| (s, to)).collect()
        }

        fn node<'h>(&self, h: &'h App, of: &Setting) -> Option<egui_kittest::Node<'h>> {
            self.all(h)
                .into_iter()
                .find_map(|(s, _, n)| (s == *of).then_some(n))
        }

        /// The buttons that set nothing on the screen, by their labels, but the
        /// ones that compute.
        fn plain<'h>(&self, h: &'h App, case: &Case) -> Vec<(Setting, egui_kittest::Node<'h>)> {
            let mut found: Vec<(Setting, egui_kittest::Node<'h>)> = Vec::new();
            for node in h.query_all_by(|n| n.role() == Role::Button) {
                let n = node.accesskit_node();
                let label = n.label().unwrap_or_default();
                if n.toggled().is_some()
                    || n.is_disabled()
                    || self.elsewhere.contains(&n.locate().0)
                    || case.press.contains(&&*label)
                {
                    continue;
                }
                let nth = found.iter().filter(|((l, _), _)| *l == label).count();
                found.push(((label, nth), node));
            }
            found
        }

        /// Set it as a user does: click it, pick an entry (another one for
        /// `None`) or type.
        fn set(&self, h: &mut App, of: &Setting, to: Option<&str>) {
            let node = self.node(h, of).unwrap();
            let n = node.accesskit_node();
            match n.role() {
                Role::CheckBox | Role::RadioButton | Role::Button => node.click_accesskit(),
                Role::ComboBox => {
                    let before = ids(h);
                    node.click_accesskit();
                    h.run();
                    let entry = h.query_all_by(|_| true).find(|e| {
                        let e = e.accesskit_node();
                        !before.contains(&e.locate().0)
                            && match to {
                                Some(to) => e.label().as_deref() == Some(to),
                                None => e.toggled() == Some(Toggled::False),
                            }
                    });
                    if let Some(entry) = entry {
                        entry.click_accesskit();
                    }
                    let escape = key(egui::Modifiers::NONE, egui::Key::Escape);
                    h.input_mut().events.extend(escape);
                }
                role => {
                    let now = n.numeric_value().or(n.value().and_then(|v| v.parse().ok()));
                    let to = to.map(str::to_owned).unwrap_or_else(|| match now {
                        Some(v) => another(
                            v,
                            n.min_numeric_value().unwrap_or(f64::NEG_INFINITY),
                            n.max_numeric_value().unwrap_or(f64::INFINITY),
                        ),
                        None => format!("{}2", n.value().unwrap_or_default()),
                    });
                    if role == Role::Slider {
                        node.set_value_accesskit(to.parse().unwrap());
                    } else {
                        let (target_node, target_tree) = n.locate();
                        let typed = &mut h.input_mut().events;
                        typed.push(egui::Event::AccessKitActionRequest(ActionRequest {
                            action: Action::Focus,
                            target_tree,
                            target_node,
                            data: None,
                        }));
                        typed.extend(key(egui::Modifiers::COMMAND, egui::Key::A));
                        typed.extend(key(egui::Modifiers::NONE, egui::Key::Backspace));
                        // An empty bound is none.
                        if !to.ends_with("inf") {
                            typed.push(egui::Event::Text(to));
                        }
                        // The app takes a value when its field loses the
                        // focus, for which it had it in the frame before.
                        h.step();
                        let enter = key(egui::Modifiers::NONE, egui::Key::Enter);
                        h.input_mut().events.extend(enter);
                    }
                }
            }
            settle(h);
        }

        /// Undo the change that made `after` of `before`.
        fn set_back(
            &self,
            h: &mut App,
            before: Vec<(Setting, String)>,
            after: &[(Setting, String)],
        ) {
            for (s, to) in before {
                let differs =
                    |all: &[(Setting, String)]| all.iter().any(|(k, v)| *k == s && *v != to);
                // A choice is taken back by making the one before.
                if differs(after)
                    && (to != "False" || s.0.starts_with("CheckBox"))
                    && differs(&self.now(h))
                {
                    self.set(h, &s, Some(&to));
                }
            }
        }
    }

    /// A key pressed and let go. Put into the input of the next frame, it takes
    /// no frame of its own.
    fn key(modifiers: egui::Modifiers, key: egui::Key) -> [egui::Event; 2] {
        [true, false].map(|pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        })
    }

    fn without_hash(line: &str) -> &str {
        match line.split_once(" curve ") {
            Some(_) => line.rsplit_once(' ').unwrap().0,
            None => line,
        }
    }

    fn ids(h: &App) -> BTreeSet<egui::accesskit::NodeId> {
        h.query_all_by(|_| true)
            .map(|n| n.accesskit_node().locate().0)
            .collect()
    }

    fn another(v: f64, min: f64, max: f64) -> String {
        let by = match v.abs() {
            f64::INFINITY => return (10.0 * v.signum()).to_string(),
            a if a > 0.0 && a < 1.0 => a / 2.0,
            _ => 1.0,
        };
        if v + by <= max {
            v + by
        } else {
            (v - by).max(min)
        }
        .to_string()
    }

    /// Press what computes the result; `false` where the settings leave
    /// nothing to compute.
    fn press(h: &mut App, case: &Case, settings: &Settings, of: &[usize]) -> bool {
        for label in case.press {
            let button = h.query_all_by(|_| true).find(|n| {
                let n = n.accesskit_node();
                n.role() == Role::Button
                    && !n.is_disabled()
                    // The choice of a mode.
                    && n.toggled().is_none()
                    && !settings.elsewhere.contains(&n.locate().0)
                    && n.label().as_deref() == Some(label)
            });
            let Some(button) = button else { return false };
            button.click_accesskit();
            settle(h);
        }
        let made = EVERY.len()..labels(h).len();
        for i in made.clone().rev() {
            h.state_mut().remove_group(i);
        }
        let s = &h.state().session;
        let picked = s.current == of.first().copied() && s.selected == of.iter().copied().collect();
        if !made.is_empty() || !picked {
            pick_at(h, of);
            settle(h);
        }
        true
    }

    type Said = std::sync::Mutex<BTreeSet<(&'static str, &'static str)>>;

    /// Close the menus, and the windows but the case's.
    fn alone(h: &mut App, case: &Case) {
        for w in crate::mcp::WINDOW_NAMES {
            if w != case.tools[0] {
                *h.state_mut().mcp_window_slot(w).unwrap().0 = false;
            }
        }
        let escape = key(egui::Modifiers::NONE, egui::Key::Escape);
        h.input_mut().events.extend(escape);
        settle(h);
    }

    /// The app with the case's result computed for the settings on the screen.
    fn computed(case: &Case, part: usize) -> (Box<App>, std::path::PathBuf, Settings, Vec<usize>) {
        let (h, dir) = opened(case, &format!("set {part}"));
        let mut h = Box::new(h);
        alone(&mut h, case);
        let settings = Settings::of(&mut h, case);
        let r = (case.run)(&mut h);
        assert_eq!(r.is_err(), case.fails, "{}: {r:?}", case.name);
        settle(&mut h);
        let of: Vec<usize> = case.of.iter().map(|l| at(&h, l)).collect();
        assert!(press(&mut h, case, &settings, &of), "{}", case.name);
        (h, dir, settings, of)
    }

    /// Change each setting on the screen, and those that a change brings out,
    /// and press each button: what stays on the screen, but goes once it is
    /// computed again, or once its groups change where the settings leave
    /// nothing to compute, has to say what it was computed with.
    fn sweep_settings(case: &'static Case, part: usize, said: &Said) -> Vec<String> {
        let (mut h, dir, settings, of) = computed(case, part);
        let h = &mut h;
        let once = screen(h, case, &dir);
        assert!(press(h, case, &settings, &of), "{}", case.name);
        let again = screen(h, case, &dir);
        let restless = once
            .difference(&again)
            .map(|t| without_hash(t).to_owned())
            .collect();
        let all = settings.now(h);
        let mine = all
            .iter()
            .enumerate()
            .filter(|(i, _)| i % case.parts == part);
        let mine: Vec<Setting> = mine.map(|(_, (s, _))| s.clone()).collect();
        let mut sweep = SettingsSweep {
            case,
            settings,
            dir,
            restless,
            of,
            seen: all.into_iter().map(|(s, _)| s).collect(),
            said: BTreeSet::new(),
            found: Vec::new(),
        };
        sweep.buttons(h, part);
        sweep.each(h, mine);
        std::fs::remove_dir_all(sweep.dir).unwrap();
        let needed = sweep.said.into_iter().map(|says| (case.name, says));
        said.lock().unwrap().extend(needed);
        sweep.found
    }

    struct SettingsSweep {
        case: &'static Case,
        settings: Settings,
        dir: std::path::PathBuf,
        /// What another run with nothing changed shows otherwise: a fit goes on
        /// from where the last one ended.
        restless: BTreeSet<String>,
        of: Vec<usize>,
        seen: BTreeSet<Setting>,
        /// The texts of `Case::says` and `Case::state` that were needed.
        said: BTreeSet<&'static str>,
        found: Vec<String>,
    }

    impl SettingsSweep {
        fn each(&mut self, h: &mut App, which: Vec<Setting>) {
            let mut s0 = screen(h, self.case, &self.dir);
            for s in which {
                let before = self.settings.now(h);
                let (_, now) = before.iter().find(|(k, _)| *k == s).unwrap();
                // The choice made: the others of its kind are changed.
                if now == "True" && !s.0.starts_with("CheckBox") {
                    continue;
                }
                self.settings.set(h, &s, None);
                let s1 = screen(h, self.case, &self.dir);
                let after = self.settings.now(h);
                let pressed = press(h, self.case, &self.settings, &self.of);
                if !pressed {
                    for &i in &self.of {
                        h.state_mut().session.change(i, |_| ());
                    }
                    settle(h);
                }
                let s2 = screen(h, self.case, &self.dir);
                self.check(&s, &s0, &s1, &s2);
                if pressed {
                    let new: Vec<Setting> = after
                        .iter()
                        .map(|(s, _)| s)
                        .filter(|s| !self.seen.contains(*s))
                        .cloned()
                        .collect();
                    if !new.is_empty() {
                        self.seen.extend(new.iter().cloned());
                        self.each(h, new);
                    }
                }
                self.settings.set_back(h, before, &after);
                assert!(
                    press(h, self.case, &self.settings, &self.of),
                    "{}: {s:?} set back",
                    self.case.name
                );
                s0 = screen(h, self.case, &self.dir);
            }
        }

        /// Press the buttons of this part, each with the result of the case on
        /// the screen, and pick a file where one asks for it.
        fn buttons(&mut self, h: &mut Box<App>, part: usize) {
            let mut s0 = screen(h, self.case, &self.dir);
            let all = self.settings.plain(h, self.case);
            let all: Vec<Setting> = all.into_iter().map(|(s, _)| s).collect();
            for s in all.into_iter().skip(part).step_by(self.case.parts) {
                let plain = self.settings.plain(h, self.case);
                let button = plain.into_iter().find(|(k, _)| *k == s);
                button.unwrap().1.click_accesskit();
                crate::desktop::PICKED.set(Some(self.dir.join("picked.chi")));
                settle(h);
                crate::desktop::PICKED.take();
                alone(h, self.case);
                let s1 = screen(h, self.case, &self.dir);
                if press(h, self.case, &self.settings, &self.of) {
                    let s2 = screen(h, self.case, &self.dir);
                    self.check(&s, &s0, &s1, &s2);
                }
                (self.case.run)(h).ok();
                settle(h);
                press(h, self.case, &self.settings, &self.of);
                let back = screen(h, self.case, &self.dir);
                let differs = |t: &&String| !self.restless.contains(without_hash(t));
                if s0.symmetric_difference(&back).any(|t| differs(&t)) {
                    std::fs::remove_dir_all(&self.dir).unwrap();
                    (*h, self.dir, self.settings, self.of) = computed(self.case, part);
                    s0 = screen(h, self.case, &self.dir);
                }
            }
        }

        fn check(
            &mut self,
            s: &Setting,
            s0: &BTreeSet<String>,
            s1: &BTreeSet<String>,
            s2: &BTreeSet<String>,
        ) {
            let mut stale: Vec<&String> = s0
                .intersection(s1)
                .filter(|t| !s2.contains(*t) && !self.restless.contains(without_hash(t)))
                .collect();
            for state in self.case.state {
                let all = stale.len();
                stale.retain(|t| !t.starts_with(state));
                if stale.len() < all {
                    self.said.insert(state);
                }
            }
            let badge = |s: &BTreeSet<String>| {
                self.case
                    .badge
                    .is_some_and(|b| s.iter().any(|t| t.contains(b)))
            };
            let says = self.case.says.iter().copied();
            let says: Vec<&str> = says
                .filter(|says| stale.iter().any(|t| t.contains(says)))
                .collect();
            if !stale.is_empty() && says.is_empty() && (!badge(s1) || badge(s2)) {
                self.found
                    .push(format!("{}: {s:?}: stale {stale:.200?}", self.case.name));
            }
            self.said.extend(says);
        }
    }

    /// What a sweep's thread found, or why it broke off.
    fn found_by(run: std::thread::ScopedJoinHandle<Vec<String>>) -> Vec<String> {
        run.join().unwrap_or_else(|e| {
            let why = e.downcast_ref::<String>().cloned();
            vec![why.unwrap_or("panicked".to_owned())]
        })
    }

    #[test]
    fn a_result_kept_after_a_change_of_its_settings_names_them() {
        let said = Said::default();
        let found: Vec<String> = std::thread::scope(|s| {
            let runs: Vec<_> = CASES
                .iter()
                .flat_map(|case| (0..case.parts).map(move |part| (case, part)))
                .map(|(case, part)| {
                    let said = &said;
                    s.spawn(move || sweep_settings(case, part, said))
                })
                .collect();
            runs.into_iter().flat_map(found_by).collect()
        });
        assert!(found.is_empty(), "{}", found.join("\n"));
        let said = said.into_inner().unwrap();
        for case in CASES {
            for says in case.says.iter().chain(case.state) {
                assert!(
                    said.contains(&(case.name, *says)),
                    "{} keeps nothing that says {says:?}",
                    case.name
                );
            }
        }
    }

    /// The windows where no group is marked or picked.
    const NO_MARKS: &[&str] = &[
        "open_data",
        "log",
        "plot_data",
        "edit_mu",
        "periodic_table",
        "ion_chamber",
        "powder",
        "wavelet",
        "ke_convert",
        "data_type",
        "set_e0",
        "group_values",
        "time_resolved",
        "insitu_map",
        "plot_sites",
        "about",
    ];

    /// The groups marked in a window, under the control that marks them: its
    /// check boxes, or a combo.
    type Marks = std::collections::BTreeMap<String, BTreeSet<String>>;

    /// The windows with groups to mark, each also with the buttons that bring
    /// out more of them.
    struct Marking {
        settings: Settings,
        marked: Vec<(&'static str, Option<Setting>, Marks)>,
    }

    impl Marking {
        /// Check `boxes` in each of `windows` and pick `one` in each combo
        /// that offers it.
        fn of(h: &mut App, windows: &[&'static str], boxes: &[&str], one: &str) -> Marking {
            only(h, None);
            let mut settings = Settings {
                elsewhere: ids(h),
                chrome: BTreeSet::new(),
            };
            // The buttons over a graph.
            let tab = std::mem::replace(&mut h.state_mut().tab, Tab::Autobk);
            h.run();
            settings.chrome = settings.buttons(h);
            h.state_mut().tab = tab;
            let mut it = Marking {
                settings,
                marked: Vec::new(),
            };
            for &window in windows {
                only(h, Some(window));
                let marks = it.mark(h, boxes, one, &Marks::new());
                if marks.is_empty() {
                    continue;
                }
                let mut seen = marks.clone();
                it.marked.push((window, None, marks));
                let before = it.settings.now(h);
                for (button, on) in &before {
                    let Some(label) = button.0.strip_prefix("Button ") else {
                        continue;
                    };
                    if on != "False" || labels(h).iter().any(|l| l == label) {
                        continue;
                    }
                    it.settings.set(h, button, None);
                    let marks = it.mark(h, boxes, one, &seen);
                    seen.extend(marks.clone());
                    it.marked.push((window, Some(button.clone()), marks));
                    let after = it.settings.now(h);
                    it.settings.set_back(h, before.clone(), &after);
                }
            }
            it.marked.retain(|(.., marks)| !marks.is_empty());
            it
        }

        /// Mark the groups in what the window shows, but for the controls
        /// `seen`.
        fn mark(&self, h: &mut App, boxes: &[&str], one: &str, seen: &Marks) -> Marks {
            for (control, to) in self.settings.now(h) {
                let (role, label) = control.0.split_once(' ').unwrap();
                if role == "ComboBox" && !seen.contains_key(&control.0) {
                    self.settings.set(h, &control, Some(one));
                } else if labels(h).iter().any(|l| l == label)
                    && !seen.contains_key(role)
                    && boxes.contains(&label) != (to == "True")
                {
                    self.settings.set(h, &control, None);
                }
            }
            let mut marks = self.shown(h);
            marks.retain(|control, _| !seen.contains_key(control));
            marks
        }

        fn shown(&self, h: &App) -> Marks {
            let groups = labels(h);
            let mut marks = Marks::new();
            for (control, to) in self.settings.now(h) {
                let (role, label) = control.0.split_once(' ').unwrap();
                if role == "ComboBox" && groups.contains(&to) {
                    marks.entry(control.0).or_default().insert(to);
                } else if groups.iter().any(|l| l == label) {
                    let on = marks.entry(role.to_owned()).or_default();
                    if to == "True" {
                        on.insert(label.to_owned());
                    }
                }
            }
            marks
        }

        /// Where a window marks other groups than it was told to, of those
        /// still loaded.
        fn check(&self, h: &mut App, when: &str) -> Vec<String> {
            let mut found = Vec::new();
            for (window, button, marks) in &self.marked {
                only(h, Some(window));
                let before = self.settings.now(h);
                if let Some(button) = button {
                    self.settings.set(h, button, None);
                }
                let now = self.shown(h);
                let after = self.settings.now(h);
                self.settings.set_back(h, before, &after);
                let loaded = labels(h);
                for (control, of) in marks {
                    let left: BTreeSet<_> =
                        of.iter().filter(|l| loaded.contains(l)).cloned().collect();
                    // A combo shows a first group when the one picked is gone.
                    if control.starts_with("ComboBox ") && left.is_empty() {
                        continue;
                    }
                    let mut now = now.get(control).cloned().unwrap_or_default();
                    // A group is loaded checked for Run, which these show.
                    if *window == "feffit_batch" {
                        now.retain(|l| l.starts_with('g'));
                    }
                    if now != left {
                        found.push(format!(
                            "{window}: {control}: {when}: {now:?}, not {left:?}"
                        ));
                    }
                }
            }
            found
        }

        /// The controls of the window with a name no other has there.
        fn named(&self, h: &App) -> std::collections::BTreeMap<String, egui::accesskit::NodeId> {
            let mut named = std::collections::BTreeMap::new();
            let mut shared = BTreeSet::new();
            for node in h.query_all_by(|n| !n.is_disabled() && n.role() != Role::Label) {
                let n = node.accesskit_node();
                let id = n.locate().0;
                let label = n.label().filter(|_| !self.settings.elsewhere.contains(&id));
                let Some(name) = label.map(|l| format!("{:?} {l}", n.role())) else {
                    continue;
                };
                if named.insert(name.clone(), id).is_some() {
                    shared.insert(name);
                }
            }
            named.retain(|name, _| !shared.contains(name));
            named
        }

        /// Where a control is another one to the keyboard once the first group
        /// is removed, or a key then pressed on the last one, `of`, does not
        /// mark that one. `load` puts a group back.
        fn keys(&self, h: &mut App, of: &str, load: impl Fn(&mut App, &str)) -> Vec<String> {
            let mut found = Vec::new();
            for (window, button, marks) in &self.marked {
                only(h, Some(window));
                let before = self.settings.now(h);
                if let Some(button) = button {
                    self.settings.set(h, button, None);
                }
                for control in marks.keys() {
                    for i in at(h, of)..labels(h).len() - 1 {
                        h.state_mut().move_group(i, false);
                    }
                    h.run();
                    let all = labels(h);
                    let boxes: Vec<&str> = all.iter().map(|l| &**l).collect();
                    let mut to = self.mark(h, &boxes, &all[1], &Marks::new());
                    let mut to = to.remove(control).unwrap();
                    if control.starts_with("ComboBox ") {
                        let shown = ids(h);
                        let combo = self.settings.node(h, &(control.clone(), 0)).unwrap();
                        combo.click_accesskit();
                        h.run();
                        let entry = h
                            .query_all_by_label(of)
                            .find(|e| !shown.contains(&e.accesskit_node().locate().0));
                        entry.unwrap().focus();
                        to = BTreeSet::from([of.to_owned()]);
                    } else {
                        let row = (format!("{control} {of}"), 0);
                        self.settings.node(h, &row).unwrap().focus();
                        to.remove(of);
                        to.remove(&all[0]);
                    }
                    h.run();
                    let was = self.named(h);
                    h.state_mut().remove_group(0);
                    h.run();
                    for (name, id) in self.named(h) {
                        if was.get(&name).is_some_and(|was| *was != id) {
                            found.push(format!("{window}: {control}: {name} loses the keyboard"));
                        }
                    }
                    h.key_press(egui::Key::Space);
                    settle(h);
                    let now = self.shown(h).remove(control).unwrap_or_default();
                    if now != to {
                        found.push(format!(
                            "{window}: {control}: a key on {of}: {now:?}, not {to:?}"
                        ));
                    }
                    h.key_press(egui::Key::Escape);
                    h.run();
                    load(h, &all[0]);
                }
                let after = self.settings.now(h);
                self.settings.set_back(h, before, &after);
            }
            found
        }
    }

    /// Show `window` and no other.
    fn only(h: &mut App, window: Option<&str>) {
        for w in crate::mcp::WINDOW_NAMES {
            *h.state_mut().mcp_window_slot(w).unwrap().0 = Some(w) == window;
        }
        h.run();
    }

    /// The list of groups changed in turn, with `windows` open or closed.
    fn sweep_marks(windows: &[&'static str], open: bool) -> Vec<String> {
        let names = |of: char, n: usize| -> Vec<String> {
            (0..n).map(|i| format!("{of}{i}.dat")).collect()
        };
        let files: Vec<String> = [names('g', 8), names('n', 2)].concat();
        let files: Vec<(&str, &str)> = files.iter().map(|f| (&**f, CU_XMU)).collect();
        let dir = folder(&format!("marks {} {open}", windows[0]), &files);
        let mut h = harness();
        let h = &mut h;
        let load = |h: &mut App, files: Vec<String>| {
            let files: Vec<_> = files.iter().map(|f| dir.join(f)).collect();
            load(h, &files);
        };
        load(h, names('g', 8));
        let marking = Marking::of(h, windows, &["g1", "g3", "g5", "g7"], "g5");
        let marks: BTreeSet<&str> = marking.marked.iter().map(|(w, ..)| *w).collect();
        for w in windows {
            assert!(
                marks.contains(w) != NO_MARKS.contains(w),
                "{w}: what groups does it mark?"
            );
        }
        let mut found = marking.check(h, "marked");
        let ready = |h: &mut App| {
            for w in &marks {
                *h.state_mut().mcp_window_slot(w).unwrap().0 = open;
            }
            h.run();
        };
        let up = |h: &mut App, of: &str| {
            let i = at(h, of);
            assert!(h.state_mut().move_group(i, true));
            h.step();
        };
        let remove = |h: &mut App, of: &str| {
            let i = at(h, of);
            h.state_mut().remove_group(i);
            h.step();
        };
        ready(h);
        load(h, vec!["n0.dat".to_owned()]);
        up(h, "n0");
        found.extend(marking.check(h, "one loaded and moved up"));
        ready(h);
        remove(h, "g0");
        up(h, "g5");
        remove(h, "g1");
        load(h, vec!["n1.dat".to_owned()]);
        remove(h, "n0");
        up(h, "n1");
        found.extend(marking.check(h, "three removed, one loaded, two moved up"));
        ready(h);
        h.state_mut().clear_groups();
        h.run();
        load(h, names('g', 4));
        for (window, _, marks) in &marking.marked {
            only(h, Some(window));
            let shown = marking.shown(h);
            let boxes = marks.keys().filter(|c| !c.starts_with("ComboBox "));
            for control in boxes.filter(|_| *window != "feffit_batch") {
                if !shown[control].is_empty() {
                    found.push(format!("{window}: cleared: {:?}", shown[control]));
                }
            }
        }
        if open {
            let back = |h: &mut App, of: &str| load(h, vec![format!("{of}.dat")]);
            found.extend(marking.keys(h, "g2", back));
        }
        std::fs::remove_dir_all(dir).unwrap();
        found
            .into_iter()
            .map(|f| format!("{} {f}", if open { "open" } else { "closed" }))
            .collect()
    }

    /// A mark belongs to the group it was set for, wherever that is in the
    /// list and whether its window is open.
    #[test]
    fn a_marked_group_stays_marked_through_changes_of_the_list() {
        let mut windows = crate::mcp::WINDOW_NAMES.to_vec();
        // Its rows show the current group.
        windows.retain(|w| *w != "data");
        let (some, others) = windows.split_at(windows.len() / 2);
        let found: Vec<String> = std::thread::scope(|s| {
            let runs = [(some, true), (some, false), (others, true), (others, false)]
                .map(|(windows, open)| s.spawn(move || sweep_marks(windows, open)));
            runs.into_iter().flat_map(found_by).collect()
        });
        assert!(found.is_empty(), "{}", found.join("\n"));
    }

    /// The enabled controls by window, kind and name: those of a transfer list
    /// also by the pane they are in, those named "Remove" by the text next to
    /// them, and those of one name by what is beside them on their line and the
    /// text field they share a row or a box with.
    fn controls(h: &App) -> std::collections::BTreeMap<String, egui::accesskit::NodeId> {
        let window = |n: &egui_kittest::Node| {
            let mut up = n.accesskit_node().parent();
            while let Some(of) = up {
                if of.role() == Role::Window {
                    return of.label().unwrap_or_default();
                }
                up = of.parent();
            }
            String::new()
        };
        let (texts, controls): (Vec<_>, Vec<_>) = h
            .query_all_by(|n| n.bounding_box().is_some() && !n.is_disabled())
            .partition(|n| n.accesskit_node().role() == Role::Label);
        let arrows: std::collections::BTreeMap<String, f32> = h
            .query_all_by_label("=>")
            .map(|n| (window(&n), n.rect().left()))
            .collect();
        struct Control {
            name: String,
            called: String,
            window: String,
            at: egui::Rect,
            field: bool,
            /// What it is in, from the inside out.
            within: Vec<egui::accesskit::NodeId>,
            id: egui::accesskit::NodeId,
        }
        let mut all: Vec<Control> = Vec::new();
        for n in controls {
            let node = n.accesskit_node();
            let field = node.role() == Role::TextInput;
            let typed = field.then(|| node.value()).flatten();
            let Some(label) = node.label().or_else(|| typed.clone()) else {
                continue;
            };
            // One control, called by the type of the files.
            let label = label.replace("xmu data type", "graph item");
            let (of, r) = (window(&n), n.rect());
            let beside = if label == "Remove" {
                let next_to = |t: egui::Rect| {
                    (0.0..20.0).contains(&(t.left() - r.right()))
                        && t.y_range().contains(r.center().y)
                };
                let next = texts
                    .iter()
                    .filter(|t| next_to(t.rect()) && window(t) == of);
                let next = next.min_by(|a, b| a.rect().left().total_cmp(&b.rect().left()));
                next.and_then(|n| n.accesskit_node().value())
                    .unwrap_or_default()
            } else {
                let after = arrows.get(&of).map(|arrow| r.left() > *arrow);
                after
                    .map_or("", |after| if after { "selected" } else { "available" })
                    .to_owned()
            };
            all.push(Control {
                name: format!("{of}: {:?} {label} {beside}", node.role()),
                called: typed.unwrap_or(label),
                window: of,
                at: r,
                field,
                within: std::iter::successors(node.parent(), |up| up.parent())
                    .map(|up| up.locate().0)
                    .collect(),
                id: node.locate().0,
            });
        }
        let mut met = std::collections::BTreeMap::new();
        for c in &all {
            *met.entry(&c.name).or_insert(0) += 1;
        }
        let in_its_row = |c: &Control| {
            let y = c.at.center().y;
            let others = || all.iter().filter(|o| o.window == c.window);
            let on_line = || {
                let beside = |o: &&Control| !o.called.starts_with("Resize ");
                others()
                    .filter(|o| o.at.y_range().contains(y))
                    .filter(beside)
            };
            let left = on_line().filter(|o| o.at.right() <= c.at.left());
            let left = left.max_by(|a, b| a.at.right().total_cmp(&b.at.right()));
            let right = on_line().filter(|o| o.at.left() >= c.at.right());
            let right = right.min_by(|a, b| a.at.left().total_cmp(&b.at.left()));
            let fields_in = |up| all.iter().filter(move |o| o.field && o.within.contains(up));
            let up = c.within.iter().find(|up| fields_in(up).next().is_some());
            let mut fields: Vec<_> = up.into_iter().flat_map(fields_in).collect();
            if fields.len() > 1 {
                fields.retain(|o| o.at.y_range().contains(y));
            }
            let field = match fields[..] {
                [field] => Some(field),
                _ => None,
            };
            let near = [left, right, field].map(|o| o.map_or("", |o| &o.called));
            format!("{}| {}", c.name, near.join(" | "))
        };
        let mut named = std::collections::BTreeMap::new();
        let mut shared = BTreeSet::new();
        for c in &all {
            let name = if met[&c.name] == 1 {
                c.name.clone()
            } else {
                in_its_row(c)
            };
            if named.insert(name.clone(), c.id).is_some() {
                shared.insert(name);
            }
        }
        named.retain(|name, _| !shared.contains(name));
        named
    }

    /// A folder with files of three groups, of which "s" has no χ(k), more
    /// scans, and outputs; the groups loaded, and the outputs `p_k.chi`,
    /// `q_k.chi` and `r_k.chi` in Plot Data.
    fn files_listed(test: &str) -> (App, std::path::PathBuf) {
        let chi = "# k chi\n1.0 0.1\n2.0 0.2\n3.0 0.1\n";
        let scans = ["a.dat", "b.dat", "c.dat", "d.dat", "e.dat", "f.dat"].map(|f| (f, CU_XMU));
        let outputs = [
            "p_k.chi", "q_k.chi", "r_k.chi", "v_k.chi", "v_r.chi", "w_r.chi",
        ];
        let outputs = outputs.map(|f| (f, chi));
        let dir = folder(test, &[&scans[..], &outputs, &[("s.dat", SHORT)]].concat());
        let mut h = harness();
        load(&mut h, &["s.dat", "a.dat", "b.dat"].map(|f| dir.join(f)));
        h.state_mut().session.folders.data_dir = Some(dir.clone());
        ask!(&mut h, PlotData, {"graph_item": "k.chi"}).unwrap();
        h.run();
        click(&mut h, "ADD or DEL Data Files…");
        for name in ["p_k.chi", "q_k.chi", "r_k.chi", "=>", "OK"] {
            click(&mut h, name);
        }
        (h, dir)
    }

    type Change<'a> = &'a dyn Fn(&mut App) -> Result<String, String>;

    /// A request that changes what a window or a tab lists leaves the keyboard
    /// on the control it is on.
    #[test]
    fn a_control_keeps_the_keyboard_through_a_change_of_a_list() {
        let (mut h, dir) = files_listed("listedfiles");
        let h = &mut h;
        for sub in ["one", "two", "two/three", "two/four"] {
            std::fs::create_dir(dir.join(sub)).unwrap();
        }
        for name in ["g.dat", "h.dat"] {
            std::fs::write(dir.join("two").join(name), CU_XMU).unwrap();
        }
        click(h, "ADD or DEL Data Files…");
        let staged = ["b.dat", "d.dat", "e.dat"];
        ask!(h, OpenData, {"dir": dir, "clear": true, "stage": staged}).unwrap();
        for file in ["p0", "p1", "p2", "p3"] {
            std::fs::write(dir.join(file), FEFF).unwrap();
        }
        let inp = "guess del_e0 = 1\nguess amp = 0.8\nguess c4 = 0\n%set c5 = 2*amp\n";
        std::fs::write(dir.join("fit.inp"), inp).unwrap();
        for file in ["p0", "p1", "p2"] {
            add_path(h, &dir.join(file));
        }
        ask!(h, SetPath, {"index": 1, "select": true}).unwrap();
        ask!(h, BuildFeffInp, {"sites": sites(0)}).unwrap();
        for w in crate::mcp::WINDOW_NAMES {
            *h.state_mut().mcp_window_slot(w).unwrap().0 = true;
        }
        sum_peaks(h, 0).unwrap();
        h.run();

        let changes: [(&str, &str, Change); 12] = [
            (
                "Open data",
                "a file staged",
                &|h| ask!(h, OpenData, {"stage": ["a.dat"]}),
            ),
            (
                "Open data",
                "a file unstaged",
                &|h| ask!(h, OpenData, {"unstage": ["b.dat"]}),
            ),
            (
                "Open data",
                "another folder",
                &|h| ask!(h, OpenData, {"dir": dir.join("two")}),
            ),
            (
                "Open data",
                "none staged",
                &|h| ask!(h, OpenData, {"clear": true}),
            ),
            (
                "Plot Data",
                "groups added",
                &|h| ask!(h, PlotData, {"graph_item": "f", "action": "add_groups"}),
            ),
            (
                "Plot Data",
                "other groups added",
                &|h| ask!(h, PlotData, {"graph_item": "k.chi", "action": "add_groups"}),
            ),
            (
                "File selection",
                "another graph item",
                &|h| ask!(h, PlotData, {"graph_item": "r.chi"}),
            ),
            (
                "File selection",
                "scans to plot",
                &|h| ask!(h, PlotData, {"graph_item": "Transmission"}),
            ),
            ("Plot Data", "a file gone", &|h| {
                std::fs::remove_file(dir.join("p_k.chi")).unwrap();
                ask!(h, PlotData, {"kweight": 3})
            }),
            ("Plot Data", "two files gone", &|h| {
                std::fs::remove_file(dir.join("q_k.chi")).unwrap();
                std::fs::remove_file(dir.join("r_k.chi")).unwrap();
                ask!(h, PlotData, {"kweight": 1})
            }),
            (
                "Plot Data",
                "nothing plotted",
                &|h| ask!(h, PlotData, {"action": "clear"}),
            ),
            ("Peak fit", "a lineshape gone", &|h| sum_peaks(h, 1)),
        ];
        let in_tabs: [(Tab, &str, Change); 5] = [
            (
                Tab::Feffit,
                "a path added",
                &|h| ask!(h, AddPath, {"path": dir.join("p3")}),
            ),
            (Tab::Feffit, "a path removed", &|h| {
                let indices = vec![0.into()];
                ask!(h, RemovePaths { indices: indices })
            }),
            (
                Tab::Feffit,
                "other variables loaded",
                &|h| ask!(h, FeffitFile, {"action": "load_inp", "path": dir.join("fit.inp")}),
            ),
            (Tab::Feffit, "a variable added", &|h| {
                let c3 = json!({"name": "c3", "kind": "vary", "value": 0});
                ask!(h, SetParams, {"feffit": {"params": [c3]}})
            }),
            (Tab::Atoms, "a site gone", &|h| Ok(take_first_site(h))),
        ];
        let changes = changes.map(|(window, when, change)| (None, window, when, change));
        let in_tabs = in_tabs.map(|(tab, when, change)| (Some(tab), ":", when, change));
        let mut found = Vec::new();
        for (tab, window, when, change) in changes.into_iter().chain(in_tabs) {
            if let Some(tab) = tab {
                h.state_mut().tab = tab;
                h.run();
            }
            let before = controls(h);
            change(h).unwrap();
            h.run();
            let after = controls(h);
            let listed = |of: &std::collections::BTreeMap<String, _>| -> Vec<String> {
                let mut names: Vec<String> = of.keys().cloned().collect();
                names.retain(|name| name.starts_with(window));
                names
            };
            assert_ne!(listed(&before), listed(&after), "{window}: {when}");
            found.extend(keyboard_moved(&before, &after).map(|moved| format!("{when}: {moved}")));
        }
        std::fs::remove_dir_all(dir).unwrap();
        assert!(found.is_empty(), "{}", found.join("\n"));
    }

    /// Where a control of `before` has lost the keyboard, or passed it on.
    fn keyboard_moved(
        before: &std::collections::BTreeMap<String, egui::accesskit::NodeId>,
        after: &std::collections::BTreeMap<String, egui::accesskit::NodeId>,
    ) -> impl Iterator<Item = String> {
        before.iter().flat_map(|(name, id)| {
            let lost = after.get(name).is_some_and(|now| now != id);
            let lost = lost.then(|| format!("{name} loses the keyboard"));
            let to = after.iter().find(|(now, at)| *at == id && *now != name);
            let to = to.map(|(now, _)| format!("the keyboard goes from {name} to {now}"));
            lost.into_iter().chain(to)
        })
    }

    /// A line that a request adds or takes away leaves the keyboard on the
    /// control below it.
    #[test]
    fn a_control_keeps_the_keyboard_through_a_line_that_comes_or_goes() {
        let (mut h, dir) = files_listed("lines");
        let h = &mut h;
        click(h, "Average of loaded");
        let flat = "# k chi\n1.0 0.1\n2.0 0.1\n3.0 0.1\n";
        std::fs::write(dir.join("p_k.chi"), flat).unwrap();
        let send = |h: &mut App| {
            let x = vec![1.0, 2.0, 3.0];
            let item = crate::plot_files::GraphItem::FitK;
            let sent = &mut h.state_mut().plot_data;
            sent.set_fit_overlay("sent".to_owned(), item, x.clone(), x.clone(), x, 0);
            ask!(h, PlotData, {})
        };
        let (left, only_2d) = ("Left unscaled", "hidden: drawn in 2D only");
        let changes: [(&str, &str, Change); 8] = [
            (
                left,
                "Same height",
                &|h| ask!(h, PlotData, {"kweight": 0, "same_height": true}),
            ),
            (
                left,
                "each to its own",
                &|h| ask!(h, PlotData, {"same_height": false}),
            ),
            (
                only_2d,
                "an average in 3D",
                &|h| ask!(h, PlotData, {"view": "3D lines"}),
            ),
            (
                only_2d,
                "an average in 2D",
                &|h| ask!(h, PlotData, {"view": "2D"}),
            ),
            ("Feffit fit", "a fit sent", &send),
            (
                only_2d,
                "a fit in 3D",
                &|h| ask!(h, PlotData, {"view": "3D surface"}),
            ),
            (
                only_2d,
                "a fit in 2D",
                &|h| ask!(h, PlotData, {"view": "2D"}),
            ),
            (
                "Feffit fit",
                "no fit",
                &|h| ask!(h, PlotData, {"action": "clear_fit"}),
            ),
        ];
        let mut found = Vec::new();
        for (line, when, change) in changes {
            let lines = |h: &App| h.query_all_by_label_contains(line).count();
            let (before, had) = (controls(h), lines(h));
            change(h).unwrap();
            h.run();
            assert_ne!(had, lines(h), "{when}: {line}");
            found.extend(keyboard_moved(&before, &controls(h)).map(|m| format!("{when}: {m}")));
        }
        std::fs::remove_dir_all(dir).unwrap();
        assert!(found.is_empty(), "{}", found.join("\n"));
    }

    /// Plot Data with one curve more than a legend shows without a header.
    fn show_sixteen_curves(h: &mut App, dir: &std::path::Path) {
        only(h, Some("plot_data"));
        let more: Vec<String> = (0..13).map(|i| format!("n{i:02}_k.chi")).collect();
        for file in &more {
            std::fs::copy(dir.join("p_k.chi"), dir.join(file)).unwrap();
        }
        click(h, "ADD or DEL Data Files…");
        for some in more.chunks(7) {
            for name in some.iter().map(String::as_str).chain(["=>"]) {
                click(h, name);
            }
        }
        click(h, "OK");
    }

    fn primary(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        }
    }

    /// The middle of a text of Plot Data's legend; the list of files, right of
    /// it, has the names too.
    fn in_legend(h: &App, text: &str) -> egui::Pos2 {
        let at = h.query_all_by_label(text).map(|n| n.rect().center());
        at.min_by(|a, b| a.x.total_cmp(&b.x)).unwrap()
    }

    fn click_in_legend(h: &mut App, text: &str) {
        let pos = in_legend(h, text);
        for event in [
            egui::Event::PointerMoved(pos),
            primary(pos, true),
            primary(pos, false),
        ] {
            h.event(event);
            h.step();
        }
        h.run_steps(4);
    }

    #[test]
    fn a_click_on_the_words_of_a_legends_header_folds_it() {
        let (mut h, dir) = files_listed("legendfold");
        let h = &mut h;
        show_sixteen_curves(h, &dir);
        let open = |h: &App| h.query_all_by_label("n00_k.chi").count() == 2;
        assert!(!open(h));
        click_in_legend(h, "16 curves");
        assert!(open(h));
        click_in_legend(h, "16 curves");
        assert!(!open(h));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_legend_moves_when_dragged_by_its_words() {
        let (mut h, dir) = files_listed("legenddrag");
        let h = &mut h;
        only(h, Some("plot_data"));
        let by = egui::vec2(-60.0, 40.0);
        for text in ["q_k.chi", "16 curves"] {
            if text == "16 curves" {
                show_sixteen_curves(h, &dir);
            }
            let from = in_legend(h, text);
            h.event(egui::Event::PointerMoved(from));
            h.step();
            h.event(primary(from, true));
            h.step();
            for part in [0.5, 1.0] {
                h.event(egui::Event::PointerMoved(from + by * part));
                h.step();
            }
            h.event(primary(from + by, false));
            h.run_steps(4);
            let moved = in_legend(h, text) - from;
            assert!((moved - by).length() < 1.0, "{text}: {moved:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_pointer_over_a_legends_words_is_a_hand() {
        let (mut h, dir) = files_listed("legendhand");
        let h = &mut h;
        only(h, Some("plot_data"));
        for text in ["q_k.chi", "16 curves"] {
            if text == "16 curves" {
                show_sixteen_curves(h, &dir);
            }
            let pos = in_legend(h, text);
            h.event(egui::Event::PointerMoved(pos));
            h.run_steps(2);
            let over = h.output().platform_output.cursor_icon;
            h.event(primary(pos, true));
            h.step();
            let pressed = h.output().platform_output.cursor_icon;
            assert_eq!(over, egui::CursorIcon::PointingHand, "{text}");
            assert_ne!(pressed, egui::CursorIcon::Text, "{text}, pressed");
            h.event(primary(pos, false));
            h.run_steps(4);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A click on a row of a legend is for the curve it was pressed on, whatever
    /// a request takes away before the button is let go.
    #[test]
    fn a_legend_click_is_for_the_curve_it_was_pressed_on() {
        let (mut h, dir) = files_listed("legendrow");
        let h = &mut h;
        show_sixteen_curves(h, &dir);
        let shown = |h: &mut App| {
            h.run_steps(4);
            h.render().unwrap().into_raw()
        };
        let highlighted = |h: &mut App, label: &str| {
            let args = json!({"action": "legend_click", "window": "plot_data", "label": label});
            graph(h, args).unwrap();
            shown(h)
        };
        click_in_legend(h, "16 curves");
        for (pressed_on, goes, kweight, what) in [
            ("q_k.chi", "n12_k.chi", 1, "the header"),
            ("q_k.chi", "p_k.chi", 2, "the row above"),
            ("q_k.chi", "r_k.chi", 1, "the row below"),
        ] {
            let pos = in_legend(h, pressed_on);
            h.event(egui::Event::PointerMoved(pos));
            h.step();
            h.event(primary(pos, true));
            h.step();
            std::fs::remove_file(dir.join(goes)).unwrap();
            ask!(h, PlotData, {"kweight": kweight}).unwrap();
            h.step();
            assert_eq!(h.query_all_by_label(goes).count(), 0, "{goes}");
            h.event(primary(pos, false));
            let clicked = shown(h);
            highlighted(h, "n00_k.chi");
            assert!(clicked == highlighted(h, pressed_on), "{what} goes");
            highlighted(h, pressed_on);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Controls that say something else after a change and are the same.
    const RENAMED: [[&str; 2]; 4] = [
        ["Button Hide", "Button Show"],
        ["ComboBox graph item", "ComboBox xmu data type"],
        ["SpinButton center", "SpinButton e0"],
        ["SpinButton width", "SpinButton sigma"],
    ];

    /// What can take the keyboard, by its kind and its label. A graph says
    /// nothing of itself.
    fn takes_keys(h: &App) -> std::collections::BTreeMap<egui::accesskit::NodeId, String> {
        let nodes = h.query_all_by(|n| n.role() != Role::Unknown);
        let nodes = nodes.filter_map(|node| {
            let n = node.accesskit_node();
            let name = format!("{:?} {}", n.role(), n.label().unwrap_or_default());
            let can = n.data().supports_action(Action::Focus);
            can.then(|| (n.locate().0, name))
        });
        nodes.collect()
    }

    /// The name without the numbers in it and what it says in brackets.
    fn unnumbered(name: &str) -> String {
        let name = name.split(" (").next().unwrap();
        name.chars().filter(|c| !c.is_ascii_digit()).collect()
    }

    /// Uses each setting and each button of the windows and the tabs, and tells
    /// where that took the keyboard from another control, or gave it to one.
    struct KeyboardSweep {
        bench: Box<ToolBench>,
        /// The window or the tab in use.
        of: &'static str,
        settings: Settings,
        seen: BTreeSet<Setting>,
        used: usize,
        renamed: BTreeSet<[&'static str; 2]>,
        /// Where each control was when it was last on the screen.
        last: std::collections::BTreeMap<String, BTreeSet<egui::accesskit::NodeId>>,
        found: BTreeSet<String>,
    }

    impl KeyboardSweep {
        fn new(test: &str) -> Self {
            Self {
                bench: Box::new(ToolBench::new(test)),
                of: "",
                settings: Settings {
                    elsewhere: BTreeSet::new(),
                    chrome: BTreeSet::new(),
                },
                seen: BTreeSet::new(),
                used: 0,
                renamed: BTreeSet::new(),
                last: Default::default(),
                found: BTreeSet::new(),
            }
        }

        /// `used` is the control the step uses, which may itself go elsewhere.
        /// `None` where other controls may come under the same names: a call may
        /// show another path or another peak, and a button move the files to
        /// another list.
        fn does(
            &mut self,
            what: &str,
            used: Option<&str>,
            change: impl FnOnce(&mut ToolBench, &Settings),
        ) {
            let before = takes_keys(&self.bench.h);
            change(&mut self.bench, &self.settings);
            settle(&mut self.bench.h);
            let after = takes_keys(&self.bench.h);
            let mut found = Vec::new();
            for (id, was) in &before {
                let Some(now) = after.get(id) else { continue };
                let pair = RENAMED.into_iter().find(|[a, b]| {
                    let of = |x: &str, y: &str| was == x && now == y;
                    of(a, b) || of(b, a)
                });
                if let Some(pair) = pair {
                    self.renamed.insert(pair);
                } else if unnumbered(was) != unnumbered(now) {
                    found.push(format!("the keyboard goes from {was} to {now}"));
                }
            }
            let places = |all: &std::collections::BTreeMap<_, String>| {
                let mut places = std::collections::BTreeMap::<String, BTreeSet<_>>::new();
                for (id, name) in all {
                    places.entry(name.clone()).or_default().insert(*id);
                }
                places
            };
            self.last.extend(places(&before));
            let now = places(&after);
            if used.is_none() {
                self.last.clear();
            }
            for (name, is) in now.iter().filter(|(name, _)| Some(&***name) != used) {
                let was = self.last.get(name);
                if was.is_some_and(|was| !was.is_subset(is) && !is.is_subset(was)) {
                    found.push(format!("{name} loses the keyboard"));
                }
            }
            let found = found
                .into_iter()
                .map(|m| format!("{}: {what}: {m}", self.of));
            self.found.extend(found);
            self.used += 1;
            assert!(self.used < 700, "{} does not end", self.of);
        }

        /// The entries of the combo box that are not picked; for another
        /// control the one other value [`Settings::set`] finds.
        fn choices(&mut self, of: &Setting) -> Vec<Option<String>> {
            if !of.0.starts_with("ComboBox") {
                return vec![None];
            }
            let h = &mut self.bench.h;
            let before = ids(h);
            self.settings.node(h, of).unwrap().click_accesskit();
            h.run();
            let entries = h.query_all_by(|_| true).filter_map(|e| {
                let e = e.accesskit_node();
                let new = !before.contains(&e.locate().0);
                (new && e.toggled() == Some(Toggled::False)).then(|| e.label())
            });
            let entries = entries.collect();
            escape(h);
            entries
        }

        /// Sets each to its every other value and back, and with it the
        /// settings that show only then.
        fn each(&mut self, which: Vec<Setting>) {
            for s in which {
                let before = self.settings.now(&self.bench.h);
                let Some((_, now)) = before.iter().find(|(k, _)| *k == s) else {
                    continue;
                };
                // The choice made: the others of its kind are changed.
                if now == "True" && !s.0.starts_with("CheckBox") {
                    continue;
                }
                for to in self.choices(&s) {
                    if self.settings.node(&self.bench.h, &s).is_none() {
                        continue;
                    }
                    self.does(&format!("{s:?} set {to:?}"), Some(&s.0), |b, settings| {
                        settings.set(&mut b.h, &s, to.as_deref());
                    });
                    let after = self.settings.now(&self.bench.h);
                    let shown = after.iter().map(|(s, _)| s);
                    let new: Vec<Setting> =
                        shown.filter(|s| !self.seen.contains(s)).cloned().collect();
                    self.seen.extend(new.iter().cloned());
                    self.each(new);
                    self.does(&format!("{s:?} set back"), Some(&s.0), |b, settings| {
                        settings.set_back(&mut b.h, before.clone(), &after);
                    });
                }
            }
        }

        fn run(&mut self, of: &'static str) {
            let tab = Tab::ALL.into_iter().find(|t| t.label() == of);
            if tab.is_some() && self.used > 0 {
                // What another tab's settings made of the paths and the fits.
                std::fs::remove_dir_all(&self.bench.dir).unwrap();
                self.bench = ToolBench::new(&format!("keyboard {of}")).into();
            }
            self.of = of;
            self.used = 0;
            self.last.clear();
            let h = &mut self.bench.h;
            only(h, None);
            let session = h.state().session.clone();
            let window = tab.is_none().then_some(of);
            let shown = tab.unwrap_or(Tab::Autobk);
            let [a, b] = [Tab::Folders, Tab::Autobk].map(|t| {
                h.state_mut().tab = t;
                h.run();
                ids(h)
            });
            self.settings.elsewhere.clear();
            self.settings.chrome.clear();
            self.settings.chrome = self.settings.buttons(h);
            self.settings.elsewhere = b;
            if tab.is_some() {
                self.settings.elsewhere.retain(|id| a.contains(id));
            }
            h.state_mut().tab = shown;
            only(h, window);

            for (line, change) in lines(of) {
                let says = |h: &App| h.query_all_by_label_contains(line).count();
                let before = says(&self.bench.h);
                self.last.clear();
                self.does(line, Some(""), |b, settings| {
                    change(b, settings);
                    b.h.state_mut().tab = shown;
                    only(&mut b.h, window);
                });
                assert_ne!(says(&self.bench.h), before, "{of}: {line}");
            }
            self.does("groups as loaded", None, |b, _| {
                b.h.state_mut().session = session.clone();
            });

            let calls = self.bench.examples().into_iter().filter(|(tool, _)| {
                // Seconds each, for what only one tab shows.
                let slow = ["run_feff", "screenshot", "set_tab"].contains(tool) && of != "Feff";
                Some(*tool) == window
                    || (tab.is_some() && !slow && !crate::mcp::WINDOW_NAMES.contains(tool))
            });
            for (tool, args) in calls {
                self.does(&format!("{tool} {args:.120}"), None, |b, _| {
                    b.call(tool, &args).ok();
                    b.h.state_mut().tab = shown;
                    only(&mut b.h, window);
                });
            }

            let before = self.settings.now(&self.bench.h);
            let all: Vec<Setting> = before.iter().map(|(s, _)| s.clone()).collect();
            self.seen = all.iter().cloned().collect();
            self.each(all);
            let before = self.settings.now(&self.bench.h);
            for (s, to) in &before {
                let on = to == "True" && s.0.starts_with("CheckBox");
                if on && self.settings.node(&self.bench.h, s).is_some() {
                    self.does(&format!("{s:?} off"), Some(&s.0), |b, settings| {
                        settings.set(&mut b.h, s, None);
                    });
                }
            }
            let after = self.settings.now(&self.bench.h);
            self.does("all on again", Some(""), |b, settings| {
                settings.set_back(&mut b.h, before, &after);
            });

            let mut pressed = BTreeSet::new();
            while let Some(button) = self.next_button(&mut pressed) {
                let name = format!("Button {}", button.0);
                let moves = ["=>", "Clear all"].contains(&&*button.0);
                let used = (!moves).then_some(&*name);
                // It may take a row away, and another then bring a new one.
                self.last.clear();
                self.does(&format!("{button:?} pressed"), used, |b, settings| {
                    let buttons = settings.plain(&b.h, &CASE).into_iter();
                    let (_, node) = { buttons }.find(|(k, _)| *k == button).unwrap();
                    node.click_accesskit();
                });
                escape(&mut self.bench.h);
                only(&mut self.bench.h, window);
            }
            self.does("no groups", Some(""), |b, _| b.h.state_mut().clear_groups());
            self.does("groups back", Some(""), |b, _| {
                b.h.state_mut().session = session;
            });
        }

        /// A button not pressed yet. One stands for those that differ in a
        /// number, and one for the elements of the periodic table.
        fn next_button(&self, pressed: &mut BTreeSet<Setting>) -> Option<Setting> {
            let buttons = self.settings.plain(&self.bench.h, &CASE).into_iter();
            let mut buttons = buttons.map(|(button, _)| button).filter(|(label, _)| {
                // They lead out of the bench's folder, or start FEFF.
                !["»", "Up", "Run FEFF"].contains(&&**label) && !label.starts_with("📁")
            });
            buttons.find(|(label, nth)| {
                let element = label.len() < 3 && label.chars().all(char::is_alphabetic);
                let kind = if element {
                    "Fe".to_owned()
                } else {
                    unnumbered(label)
                };
                pressed.insert((kind, if element { 0 } else { *nth }))
            })
        }
    }

    /// A line, and a step that shows it or takes it away.
    type LineStep = (&'static str, fn(&mut ToolBench, &Settings));

    /// Lines of the window or the tab `of` that no example and no other value of
    /// a setting brings.
    fn lines(of: &str) -> Vec<LineStep> {
        fn call(b: &mut ToolBench, tool: &str, args: serde_json::Value) {
            b.call(tool, &args).unwrap();
        }
        fn data_type(b: &mut ToolBench, to: &str) {
            call(b, "data_type", json!({"to": to, "scope": "current"}));
        }
        fn map_from(b: &mut ToolBench, start: f64) {
            call(
                b,
                "insitu_map",
                json!({"channel": "xanes", "e_start": start}),
            );
        }
        match of {
            "data" => vec![
                ("XANES", |b, _| data_type(b, "xanes")),
                ("XANES", |b, _| data_type(b, "mu")),
            ],
            "Autobk" => vec![
                ("no background", |b, _| data_type(b, "xanes")),
                ("no background", |b, _| data_type(b, "mu")),
            ],
            "Feff" => vec![("Ran OK", |b, _| {
                b.h.state_mut().feff_inp = "no atoms".to_owned();
                b.call("run_feff", &json!({})).unwrap_err();
            })],
            "Feffit" => vec![("χ(k) of", |b, _| {
                call(b, "set_params", json!({"autobk": {"rbkg": 1.3}}));
                call(b, "run_multi_autobk", json!({}));
            })],
            "open_data" => vec![
                ("📁", |b, _| {
                    let [dir, raw] = ["project", "raw.dat"].map(|f| b.dir.join(f));
                    let args = json!({"dir": dir, "clear": true, "stage": [raw]});
                    call(b, "open_data", args);
                }),
                ("no finite number", |b, _| {
                    let gap = b.dir.join("gap.dat");
                    let text = "# energy i0 it iref\n1 1 1 1\n2 1 1 nan\n3 1 1 1\n";
                    std::fs::write(&gap, text).unwrap();
                    call(b, "open_data", json!({"clear": true, "stage": [gap]}));
                }),
                ("Header lines not changed", |b, settings| {
                    let lines = "SpinButton Lines to treat as header (skip) before the data";
                    settings.set(&mut b.h, &(lines.to_owned(), 0), Some("4"));
                }),
                ("📁", |b, _| call(b, "open_data", json!({"dir": b.dir}))),
            ],
            "insitu_map" => vec![
                ("Grey:", |b, _| map_from(b, 8000.0)),
                ("Grey:", |b, _| map_from(b, 9000.0)),
                ("Gaussian(s)", |b, _| {
                    call(b, "insitu_map", json!({"scan": 1, "x": 9050}));
                    click(&mut b.h, "Fit peaks");
                }),
                ("energy grid needs", |b, settings| {
                    let stop = "SpinButton Stop [eV]".to_owned();
                    settings.set(&mut b.h, &(stop, 0), Some("1"));
                    click(&mut b.h, "Build map");
                }),
            ],
            "peak_fit" => vec![
                ("far from E0", |b, _| {
                    let step = json!([{"shape": "atan"}]);
                    let far = json!({"lineshapes": step, "emin": -300, "fit": false});
                    call(b, "peak_fit", far);
                }),
                ("cu_000: ", |b, settings| {
                    for (field, to) in [("from", "5000"), ("to", "5001")] {
                        let field = format!("SpinButton Fit range {field}");
                        settings.set(&mut b.h, &(field, 0), Some(to));
                    }
                    click(&mut b.h, "Fit");
                }),
            ],
            _ => vec![],
        }
    }

    fn escape(h: &mut App) {
        let escape = key(egui::Modifiers::NONE, egui::Key::Escape);
        h.input_mut().events.extend(escape);
        settle(h);
    }

    /// Whatever is shown or hidden in a window or a tab, the keyboard stays
    /// where it is.
    #[test]
    fn a_control_keeps_the_keyboard_through_every_setting_and_button() {
        let tabs = Tab::ALL.iter().map(|t| t.label());
        let all: Vec<&'static str> = crate::mcp::WINDOW_NAMES.into_iter().chain(tabs).collect();
        let threads = 4;
        let sweeps: Vec<_> = std::thread::scope(|s| {
            let runs = (0..threads).map(|i| {
                let mine = all.iter().skip(i).step_by(threads);
                s.spawn(move || {
                    let mut sweep = KeyboardSweep::new(&format!("keyboard {i}"));
                    for of in mine {
                        sweep.run(of);
                    }
                    std::fs::remove_dir_all(&sweep.bench.dir).unwrap();
                    (sweep.found, sweep.renamed)
                })
            });
            let runs: Vec<_> = runs.collect();
            runs.into_iter().map(|run| run.join().unwrap()).collect()
        });
        let found: Vec<&String> = sweeps.iter().flat_map(|(found, _)| found).collect();
        assert!(found.is_empty(), "{found:#?}");
        let renamed: BTreeSet<_> = sweeps
            .iter()
            .flat_map(|(_, renamed)| renamed)
            .copied()
            .collect();
        assert_eq!(renamed, BTreeSet::from(RENAMED));
    }

    /// The sites Cu, O and Fe without the first `n`.
    fn sites(n: usize) -> Vec<serde_json::Value> {
        let all = [("Cu", 0.0), ("O", 0.5), ("Fe", 0.25)];
        let site = |(e, x): &(&str, f64)| json!({"element": e, "x": x, "y": 0, "z": 0});
        all[n..].iter().map(site).collect()
    }

    /// The sites O and Fe asked for, in too small a cell to build: a build
    /// opens the Feff tab.
    fn take_first_site(h: &mut App) -> String {
        ask!(h, BuildFeffInp, {"sites": sites(1), "a": 0.1, "b": 0.1, "c": 0.1}).unwrap_err()
    }

    /// The lineshapes edge, first and second without the first `n`, summed.
    fn sum_peaks(h: &mut App, n: usize) -> Result<String, String> {
        let all = [
            ("edge", "atan"),
            ("first", "gaussian"),
            ("second", "gaussian"),
        ];
        let shape = |(name, shape): &(&str, &str)| json!({"name": name, "shape": shape});
        let shapes: Vec<_> = all[n..].iter().map(shape).collect();
        ask!(h, PeakFit, {"fit": false, "lineshapes": shapes})
    }

    /// The keyboard on `row` while a request makes a `change`, then `typed`,
    /// or Space.
    fn type_on(h: &mut App, row: &str, change: Change, typed: Option<&str>) {
        let rows = controls(h);
        let id = rows.get(row).unwrap_or_else(|| panic!("{row}: {rows:#?}"));
        let row = h.query_all_by(|n| n.locate().0 == *id).next().unwrap();
        row.focus();
        h.run();
        change(h).unwrap();
        h.run();
        match typed {
            Some(typed) => h.event(egui::Event::Text(typed.to_owned())),
            None => h.key_press(egui::Key::Space),
        }
        h.run();
    }

    /// A key pressed on the row of a file or a curve acts on that one, also
    /// when a request took the one above it out of the list since.
    #[test]
    fn a_key_on_the_row_of_a_file_acts_on_that_file() {
        let (mut h, dir) = files_listed("rowoffile");
        let h = &mut h;
        let curves = |h: &App| -> Vec<String> {
            let rows = controls(h).into_keys();
            let of = rows
                .filter_map(|row| Some(row.strip_prefix("Plot Data: Button Remove ")?.to_owned()));
            of.collect()
        };
        ask!(h, PlotData, {"graph_item": "f", "action": "add_groups"}).unwrap();
        h.run();
        assert_eq!(curves(h), ["a", "b", "p_k.chi", "q_k.chi", "r_k.chi", "s"]);
        type_on(
            h,
            "Plot Data: Button Remove a",
            &|h| ask!(h, PlotData, {"graph_item": "k.chi", "action": "add_groups"}),
            None,
        );
        assert_eq!(
            curves(h),
            ["b", "p_k.chi", "q_k.chi", "r_k.chi"],
            "the ✕ of a"
        );
        let gone: Change = &|h| {
            std::fs::remove_file(dir.join("p_k.chi")).unwrap();
            ask!(h, PlotData, {"kweight": 3})
        };
        type_on(h, "Plot Data: Button Remove q_k.chi", gone, None);
        assert_eq!(curves(h), ["b", "r_k.chi"], "the ✕ of q");

        only(h, None);
        let staged = ["b.dat", "d.dat", "e.dat"];
        ask!(h, OpenData, {"dir": dir, "clear": true, "stage": staged}).unwrap();
        h.run();
        type_on(
            h,
            "Open data: Button d.dat selected",
            &|h| ask!(h, OpenData, {"unstage": ["b.dat"]}),
            None,
        );
        click(h, "<=");
        let left = ask!(h, OpenData, {}).unwrap();
        let staged = left.lines().find_map(|line| line.strip_prefix("staged: "));
        assert_eq!(staged, dir.join("e.dat").to_str(), "the row of d");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A key pressed on the row of a path acts on that path, also when a request
    /// removed the one above it since, and one pressed on the settings of the
    /// selected path never acts on another that a request selected since.
    #[test]
    fn a_key_on_the_row_of_a_path_acts_on_that_path() {
        let dir = folder("rowofpath", &["p0", "p1", "p2"].map(|f| (f, FEFF)));
        let mut h = harness();
        let h = &mut h;
        h.state_mut().tab = Tab::Feffit;
        for file in ["p0", "p1", "p2"] {
            add_path(h, &dir.join(file));
        }
        h.run();
        let paths = |h: &mut App, n: usize| -> Vec<String> {
            let path = |i: usize| ask!(h, SetPath, {"index": i}).unwrap();
            (0..n).map(path).collect()
        };
        let row = ": CheckBox include this path in the fit |  | p1  (path 2, reff=2.548) | ";
        let first_removed: Change = &|h| {
            let indices = vec![0.into()];
            ask!(h, RemovePaths { indices: indices })
        };
        type_on(h, row, first_removed, None);
        let [p1, p2] = &paths(h, 2)[..] else {
            unreachable!()
        };
        assert!(
            p1.contains("\"p1\"") && p1.contains("enabled = false"),
            "{p1}"
        );
        assert!(
            p2.contains("\"p2\"") && p2.contains("enabled = true"),
            "{p2}"
        );

        let selected = |i: usize| move |h: &mut App| ask!(h, SetPath, {"index": i, "select": true});
        for (row, typed) in [
            (": TextInput e0 ", Some("+9")),
            (": Button Remove |  | Init | ", None),
            (": Button Init ", None),
        ] {
            selected(0)(h).unwrap();
            ask!(h, SetPath, {"index": 1, "ei": "7"}).unwrap();
            h.run();
            type_on(h, row, &selected(1), typed);
            assert_eq!(h.state().feffit.path_count(), 2, "{row}");
            let told = &paths(h, 2)[1];
            let kept = told.contains("e0 = del_e0;") && told.contains("ei = 7;");
            assert!(kept, "{row}: {told}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A key pressed on the row of a variable, or a value typed in it, is that
    /// variable's, also when a feffit.inp with others was loaded since.
    #[test]
    fn a_key_on_the_row_of_a_variable_acts_on_that_variable() {
        let inp = "guess del_e0 = 1\nguess alpha = 0\nguess c4 = 0\n";
        let dir = folder("rowofvariable", &[("fit.inp", inp)]);
        let loaded: Change =
            &|h| ask!(h, FeffitFile, {"action": "load_inp", "path": dir.join("fit.inp")});
        let removes = |of: &str| {
            let max = format!("{of} max; clear it for no bound");
            format!(": Button Remove | {max} |  | {of}")
        };
        for (row, typed, left) in [
            (
                removes("amp"),
                None,
                "del_e0 = 1.00, alpha = 0.00, c4 = 0.00",
            ),
            (removes("del_e0"), None, "alpha = 0.00, c4 = 0.00"),
            (removes("alpha"), None, "del_e0 = 1.00, c4 = 0.00"),
            (
                ": SpinButton amp value ".to_owned(),
                Some("7"),
                "del_e0 = 1.00, alpha = 0.00, c4 = 0.00",
            ),
            (
                ": SpinButton del_e0 value ".to_owned(),
                Some("7"),
                "del_e0 = 7.00, alpha = 0.00, c4 = 0.00",
            ),
        ] {
            let mut h = harness();
            h.state_mut().tab = Tab::Feffit;
            h.run();
            type_on(&mut h, &row, loaded, typed);
            h.key_press(egui::Key::Tab);
            h.run();
            let values = h.query_all_by(|n| n.label().is_some_and(|l| l.ends_with(" value")));
            let mut told = Vec::new();
            for n in values {
                let n = n.accesskit_node();
                let of = n.label().unwrap();
                told.push(format!(
                    "{} = {}",
                    of.trim_end_matches(" value"),
                    n.value().unwrap()
                ));
            }
            assert_eq!(told.join(", "), left, "{row}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A key pressed on the row of a site, or a value typed in it, is that
    /// site's, also when a request took the one above it out since.
    #[test]
    fn a_key_on_the_row_of_a_site_acts_on_that_site() {
        let gone: Change = &|h| Ok(take_first_site(h));
        for (row, typed, left) in [
            (": Button Remove | z |  | O", None, "Fe 0.250"),
            (": Button Remove | z |  | Cu", None, "O 0.500, Fe 0.250"),
            (": SpinButton x | O | y | O", Some("1"), "O 1.000, Fe 0.250"),
            (
                ": SpinButton x | Cu | y | Cu",
                Some("1"),
                "O 0.500, Fe 0.250",
            ),
        ] {
            let mut h = harness();
            ask!(&mut h, BuildFeffInp, {"sites": sites(0)}).unwrap();
            h.state_mut().tab = Tab::Atoms;
            h.run();
            type_on(&mut h, row, gone, typed);
            h.key_press(egui::Key::Tab);
            h.run();
            let value = |n: egui_kittest::Node| n.accesskit_node().value().unwrap();
            let elements = h.query_all_by_role_and_label(Role::TextInput, "element");
            let xs = h.query_all_by_role_and_label(Role::SpinButton, "x");
            let told = elements.zip(xs);
            let told = told.map(|(e, x)| format!("{} {}", value(e), value(x)));
            assert_eq!(told.collect::<Vec<_>>().join(", "), left, "{row}");
        }
    }

    /// A key pressed on the row of a lineshape, or a value typed in it, is that
    /// lineshape's, also when a request took the one above it out since.
    #[test]
    fn a_key_on_the_row_of_a_lineshape_acts_on_that_lineshape() {
        let dir = folder("rowoflineshape", &[("a.dat", CU_XMU)]);
        let remove = |of: &str, by: &str| format!("Peak fit: Button Remove | {by} |  | {of}");
        let height = |of: &str| format!("Peak fit: SpinButton height |  | fix | {of}");
        let both = "first 1.00, second 1.00";
        for (row, typed, left) in [
            (remove("first", "Function"), None, "second 1.00"),
            (remove("edge", "Function"), None, both),
            (height("first"), Some("7"), "first 7.00, second 1.00"),
            (height("edge"), Some("7"), both),
        ] {
            let mut h = harness();
            load(&mut h, &[dir.join("a.dat")]);
            sum_peaks(&mut h, 0).unwrap();
            h.run();
            type_on(&mut h, &row, &|h| sum_peaks(h, 1), typed);
            h.key_press(egui::Key::Tab);
            h.run();
            let value = |n: egui_kittest::Node| n.accesskit_node().value().unwrap();
            let names = h.query_all_by_role_and_label(Role::TextInput, "Name");
            let heights = h.query_all_by_role_and_label(Role::SpinButton, "height");
            let told = names.zip(heights);
            let told = told.map(|(n, v)| format!("{} {}", value(n), value(v)));
            assert_eq!(told.collect::<Vec<_>>().join(", "), left, "{row}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Two curves of one saved graph can have one name: each has its own row.
    #[test]
    fn curves_of_one_name_have_rows_of_their_own() {
        let text = "# curve 1: a\n0 1\n1 2\n\n# curve 2: a\n0 1\n1 NaN\n2 3\n";
        let dir = folder("onename", &[("two.result", text)]);
        let second = "1 of 3 point(s) have no finite number in column(s) col2";
        for by_key in [false, true] {
            let mut h = harness();
            h.state_mut().session.folders.data_dir = Some(dir.clone());
            plot_data(&mut h, json!({"graph_item": "result"}));
            click(&mut h, "ADD or DEL Data Files…");
            for name in ["two.result", "=>", "OK"] {
                click(&mut h, name);
            }
            h.get_by_label_contains(second);
            let rows = h.query_all_by_label("Remove");
            let mut rows: Vec<_> = rows.map(|n| (n.rect().top(), n)).collect();
            rows.sort_by(|a, b| a.0.total_cmp(&b.0));
            assert_eq!(rows.len(), 2);
            if by_key {
                rows[0].1.focus();
                h.run();
                h.key_press(egui::Key::Space);
            } else {
                rows[0].1.click();
            }
            h.run();
            h.get_by_label("Remove");
            h.get_by_label_contains(second);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A row of a list answers alone, also when another has the same key.
    #[test]
    fn rows_of_one_key_answer_each_for_itself() {
        let list = |ui: &mut egui::Ui, pressed: &mut Vec<usize>| {
            let rows = ["a", "b", "a", "a"].into_iter().enumerate();
            crate::widgets::keyed_rows(
                ui,
                rows,
                |&(_, key)| key,
                |ui, (i, key)| {
                    if ui.button(key).clicked() {
                        pressed.push(i);
                    }
                },
            );
        };
        for by_key in [false, true] {
            let mut h = Harness::new_ui_state(list, Vec::new());
            for i in 0..4 {
                let row = h.query_all_by_role(Role::Button).nth(i).unwrap();
                if by_key {
                    row.focus();
                    h.run();
                    h.key_press(egui::Key::Space);
                } else {
                    row.click();
                }
                h.run();
            }
            assert_eq!(*h.state(), [0, 1, 2, 3], "by key: {by_key}");
        }
    }

    /// The number fields of the tab or window a case shows, each entered and
    /// left once: that is no change.
    struct Untouched<'a> {
        case: &'a Case,
        settings: Settings,
        dir: std::path::PathBuf,
        of: Vec<usize>,
        left: BTreeSet<(egui::accesskit::NodeId, Setting)>,
        seen: BTreeSet<Setting>,
        found: Vec<String>,
    }

    impl Untouched<'_> {
        fn numbers(&self, h: &App) -> Vec<(Setting, String)> {
            let mut all = self.settings.now(h);
            all.retain(|((kind, _), _)| kind.starts_with("SpinButton"));
            all
        }

        fn id(&self, h: &App, s: &Setting) -> (egui::accesskit::NodeId, Setting) {
            let node = self.settings.node(h, s).unwrap();
            (node.accesskit_node().locate().0, s.clone())
        }

        fn ask(&self, h: &mut App, s: &Setting, action: Action, value: Option<f64>) {
            let node = self.settings.node(h, s).unwrap();
            let (target_node, target_tree) = node.accesskit_node().locate();
            let request = ActionRequest {
                action,
                target_tree,
                target_node,
                data: value.map(ActionData::NumericValue),
            };
            let typed = &mut h.input_mut().events;
            typed.push(egui::Event::AccessKitActionRequest(request));
        }

        /// Give the fields not yet left more digits than they write, compute
        /// with them, and pass through the fields.
        fn leave(&mut self, h: &mut App) {
            let mut new = self.numbers(h);
            new.retain(|(s, _)| !self.left.contains(&self.id(h, s)));
            if new.is_empty() {
                return;
            }
            let mut given = Vec::new();
            for (s, v) in new {
                let v: f64 = v.parse().unwrap();
                let node = self.settings.node(h, &s).unwrap();
                let max = node.accesskit_node().max_numeric_value();
                let by = 0.0123456789 * v.abs().clamp(0.1, 1.0);
                let over = max.is_some_and(|max| v + by > max);
                let v = v + if over { -by } else { by };
                self.ask(h, &s, Action::SetValue, Some(v));
                given.push((s, v.to_string()));
            }
            settle(h);
            press(h, self.case, &self.settings, &self.of);
            // What a save says of itself is there from then on.
            screen(h, self.case, &self.dir);
            settle(h);
            let name = self.case.name;
            let before = (self.numbers(h), screen(h, self.case, &self.dir));
            for now in &before.0 {
                let (s, v) = now;
                if !self.left.insert(self.id(h, s)) {
                    continue;
                }
                let node = self.settings.node(h, s).unwrap();
                let text = node.accesskit_node().value().unwrap();
                assert!(
                    !given.contains(now) || !text.contains(v.as_str()),
                    "{name}: {s:?} shows all of {v}"
                );
                self.ask(h, s, Action::Focus, None);
                h.step();
                let typed_in = self.settings.node(h, s).unwrap().is_focused();
                assert!(typed_in, "{name}: {s:?} not entered");
            }
            let enter = key(egui::Modifiers::NONE, egui::Key::Enter);
            h.input_mut().events.extend(enter);
            settle(h);
            let after = (self.numbers(h), screen(h, self.case, &self.dir));
            for (was, is) in before.0.iter().zip(&after.0) {
                if was != is {
                    self.found.push(format!("{name}: {was:?} left as {is:?}"));
                }
            }
            for gone in before.1.difference(&after.1) {
                self.found.push(format!("{name}: {gone:.200} gone"));
            }
        }

        /// What the setting is changed to in turn: a list's entries by name.
        fn others(&self, h: &mut App, s: &Setting) -> Vec<Option<String>> {
            if !s.0.starts_with("ComboBox") {
                return vec![None];
            }
            let before = ids(h);
            self.settings.node(h, s).unwrap().click_accesskit();
            h.run();
            let entries = h.query_all_by(|_| true).filter_map(|n| {
                let n = n.accesskit_node();
                let other = n.toggled() == Some(Toggled::False);
                (other && !before.contains(&n.locate().0)).then(|| n.label())
            });
            let entries = entries.collect();
            let escape = key(egui::Modifiers::NONE, egui::Key::Escape);
            h.input_mut().events.extend(escape);
            settle(h);
            entries
        }

        fn unseen(&mut self, h: &App) -> Vec<(Setting, String)> {
            let mut all = self.settings.now(h);
            all.retain(|(s, _)| self.seen.insert(s.clone()));
            all
        }

        /// Change these settings, for the fields that come out.
        fn each(&mut self, h: &mut App, which: Vec<(Setting, String)>) {
            for (s, now) in which {
                let kind = s.0.split(' ').next().unwrap();
                // The choice made: the others of its kind are changed.
                let made = now == "True" && kind != "CheckBox";
                if made || !["Button", "CheckBox", "ComboBox", "RadioButton"].contains(&kind) {
                    continue;
                }
                let before = self.settings.now(h);
                for to in self.others(h, &s) {
                    self.settings.set(h, &s, to.as_deref());
                    self.leave(h);
                    let new = self.unseen(h);
                    self.each(h, new);
                }
                let after = self.settings.now(h);
                self.settings.set_back(h, before, &after);
            }
        }
    }

    fn sweep_untouched(case: &Case, tab: Tab) -> Vec<String> {
        let (mut h, dir) = opened(case, "left");
        let h = &mut h;
        h.state_mut().tab = tab;
        settle(h);
        let settings = Settings::of(h, case);
        h.query_all_by(|n| n.role() == Role::DisclosureTriangle)
            .filter(|n| !settings.elsewhere.contains(&n.accesskit_node().locate().0))
            .for_each(|header| header.click_accesskit());
        settle(h);
        let mut sweep = Untouched {
            case,
            settings,
            dir,
            of: case.of.iter().map(|l| at(h, l)).collect(),
            left: BTreeSet::new(),
            seen: BTreeSet::new(),
            found: Vec::new(),
        };
        sweep.leave(h);
        if case.parts > 0 {
            let all = sweep.unseen(h);
            sweep.each(h, all);
        }
        std::fs::remove_dir_all(sweep.dir).unwrap();
        sweep.found
    }

    /// The one number field of a menu, on an app zoomed in by the keyboard.
    fn font_size_untouched() -> Vec<String> {
        let mut h = harness();
        h.run();
        h.ctx.set_zoom_factor(1.5);
        click(&mut h, "Settings");
        let of = "Font size";
        h.query_all_by(|n| n.role() == Role::SpinButton)
            .find(|n| n.accesskit_node().label().as_deref() == Some(of))
            .unwrap()
            .focus();
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        let zoom = h.ctx.zoom_factor();
        let kept = zoom == 1.5;
        Vec::from_iter((!kept).then(|| format!("{of}: a zoom of 1.5 left as {zoom}")))
    }

    /// Every tab and window, with its results where it has some.
    #[test]
    fn a_number_field_left_as_it_was_changes_nothing() {
        let bare = |name: &'static str, tools: &'static [&'static str]| Case {
            name,
            tools,
            run: match name {
                "open_data" => |h| {
                    let dir = h.state().session.folders.feffit_dir.clone();
                    ask!(h, OpenData, {"dir": dir, "stage": ["a.dat"]})
                },
                "plot_sites" => |h| {
                    let app = h.state_mut();
                    app.session.folders.atoms_dir = app.session.folders.feffit_dir.clone();
                    app.feff_inp = output_files::CU_FEFF_INP.to_owned();
                    let backend = Some("feff8l".to_owned());
                    output_files::ask(h, |reply| McpRequest::RunFeff { backend, reply })
                },
                _ => |_| Ok(String::new()),
            },
            save: Save::Shown,
            ..CASE
        };
        let windows = crate::mcp::WINDOW_NAMES.iter();
        let windows = windows.filter(|w| !CASES.iter().any(|c| c.tools[0] == **w));
        // A hundred buttons and no field.
        let windows = windows.filter(|w| **w != "periodic_table");
        // That tab is under every case.
        let tabs = Tab::ALL.into_iter().filter(|tab| *tab != Tab::Autobk);
        let tabs = tabs.map(|tab| (bare(tab.label(), &["set_tab"]), tab));
        let views: Vec<(Case, Tab)> = windows
            .map(|w| (bare(w, std::slice::from_ref(w)), Tab::Autobk))
            .chain(tabs)
            .collect();
        let views = views.iter().map(|(case, tab)| (case, *tab));
        let found: Vec<String> = std::thread::scope(|s| {
            let cases = CASES.iter().map(|case| (case, Tab::Autobk));
            let mut runs: Vec<_> = cases
                .chain(views)
                .map(|(case, tab)| s.spawn(move || sweep_untouched(case, tab)))
                .collect();
            runs.push(s.spawn(font_size_untouched));
            runs.into_iter().flat_map(found_by).collect()
        });
        assert!(found.is_empty(), "{}", found.join("\n"));
        let made =
            ["number(", "bounded(", "slider(", "signal_slider("].map(|f| format!("widgets::{f}"));
        let mut made = outputs::found_outside("widgets.rs", &made.each_ref().map(|f| &**f));
        for at in crate::widgets::ENTERED.lock().unwrap().iter() {
            let at = format!("{}:{}: ", at.file(), at.line());
            made.retain(|field| !field.contains(&at));
        }
        // The value found, in a field that takes none.
        made.retain(|field| !field.contains("(&mut shown"));
        assert!(made.is_empty(), "never entered: {made:#?}");
    }

    #[test]
    fn a_result_goes_with_a_change_of_its_groups() {
        let found: Vec<String> = std::thread::scope(|s| {
            let runs: Vec<_> = CASES
                .iter()
                .map(|case| s.spawn(move || sweep(case)))
                .collect();
            runs.into_iter().flat_map(found_by).collect()
        });
        assert!(found.is_empty(), "{}", found.join("\n"));
    }

    const FEFF: &str = include_str!("../../../feffit/tests/data/feff0001.dat");

    fn add_path(h: &mut App, path: &std::path::Path) {
        let path = serde_json::json!({ "path": path });
        let added = h
            .state_mut()
            .mcp_add_path(serde_json::from_value(path).unwrap());
        added.unwrap();
    }

    /// A fit goes stale with the FEFF data it read, not with the name of their
    /// file, which every FEFF run gives its first path.
    #[test]
    fn a_fit_is_of_the_path_data_it_read() {
        let changed = |from: &str, to: &str| {
            assert!(FEFF.contains(from), "{from}");
            FEFF.replacen(from, to, 1)
        };
        let runs = [
            ("copy", FEFF.to_owned(), false),
            ("reff", changed("   2.5478 ", "   2.8000 "), true),
            ("Vint", changed("Vint=-1.796E+01", "Vint=-1.700E+01"), true),
            ("a row", changed("1.7856E-01", "1.8856E-01"), true),
        ];
        let dir = folder("pathdata", &[("cu.dat", CU_XMU), ("feff0001.dat", FEFF)]);
        let mut h = harness();
        load(&mut h, &[dir.join("cu.dat")]);
        let app = h.state_mut();
        app.session.folders.feffit_dir = Some(dir.clone());
        app.tab = Tab::Feffit;
        app.feffit_batch_open = true;
        add_path(&mut h, &dir.join("feff0001.dat"));
        let mode = Some("fit".to_owned());
        ask!(&mut h, RunFit { mode: mode }).unwrap();
        ask!(&mut h, FeffitBatch, {"action": "run_all"}).unwrap();
        for (name, text, stale) in runs {
            let run = dir.join(name);
            std::fs::create_dir(&run).unwrap();
            std::fs::write(run.join("feff0001.dat"), text).unwrap();
            let first = vec![0.into()];
            ask!(&mut h, RemovePaths { indices: first }).unwrap();
            add_path(&mut h, &run.join("feff0001.dat"));
            h.run();
            let badge = h.query_by_label_contains("Parameters changed since this");
            assert_eq!(badge.is_some(), stale, "{name}: tab");
            let told = ask!(&mut h, GetResults {}).unwrap();
            let changed = told.contains("parameters changed since this");
            assert_eq!(changed, stale, "{name}: {told}");
            let rows = ask!(&mut h, FeffitBatch, {}).unwrap();
            assert_eq!(rows.contains("cu: ok (stale: "), stale, "{name}: {rows}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The curves of a run go stale with what it read, also without a fit; an
    /// "Only FT" run read no model.
    #[test]
    fn the_curves_of_a_run_are_of_the_settings_it_read() {
        type Edit = fn(&mut App) -> Result<String, String>;
        fn set(h: &mut App, to: serde_json::Value) -> Result<String, String> {
            let args = serde_json::from_value(serde_json::json!({ "feffit": to })).unwrap();
            let args = Box::new(args);
            ask!(h, SetParams { args: args })
        }
        fn amp(h: &mut App, to: f64) -> Result<String, String> {
            let amp = serde_json::json!({"name": "amp", "kind": "vary", "value": to});
            set(h, serde_json::json!({ "params": [amp] }))
        }
        fn no_path(h: &mut App) -> Result<String, String> {
            let indices = vec![0.into()];
            ask!(h, RemovePaths { indices: indices })
        }
        // Whether it changes a transform and a model.
        let edits: [(&str, bool, bool, Edit); 5] = [
            (
                "path setting",
                false,
                true,
                |h| ask!(h, SetPath, {"index": 0, "degen": "3"}),
            ),
            ("variable", false, true, |h| amp(h, 0.7)),
            ("path removed", false, true, no_path),
            ("window", true, true, |h| {
                set(h, serde_json::json!({"kmin": 4.5}))
            }),
            (
                "graph",
                false,
                false,
                |h| ask!(h, FeffitGraph, {"space": "k"}),
            ),
        ];
        let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../feffit/tests/data");
        let path = std::path::Path::new(data).join("feff0001.dat");
        let dir = folder("runstale", &[("cu.dat", CU_XMU)]);
        let mut h = harness();
        load(&mut h, &[dir.join("cu.dat")]);
        h.state_mut().session.folders.feffit_dir = Some(dir.clone());
        h.state_mut().tab = Tab::Feffit;
        let see = |h: &mut App| {
            h.run();
            let badge = h.query_by_label_contains("Parameters changed since this");
            let badge = badge.is_some();
            let told = ask!(h, GetResults {}).unwrap();
            assert_eq!(badge, told.contains("parameters changed since"), "{told}");
            (badge, told)
        };
        let none = see(&mut h).1;
        assert!(none.ends_with("\nNo Feffit result yet.\n"), "{none}");
        let modes = [
            ("only_ft", "Only FT: "),
            ("nofit", "No fit: "),
            ("fit", "=== Fit"),
        ];
        for (mode, says) in modes {
            for (what, of_a_transform, of_a_model, edit) in edits {
                let case = format!("{mode}, {what}");
                let _ = no_path(&mut h);
                add_path(&mut h, &path);
                amp(&mut h, 0.9).unwrap();
                set(&mut h, serde_json::json!({"kmin": 3.0})).unwrap();
                let run = Some(mode.to_owned());
                ask!(&mut h, RunFit { mode: run }).unwrap();
                let (stale, told) = see(&mut h);
                assert!(!stale, "{case}: {told}");
                let starts = format!("Feffit result for group: cu\n{says}");
                assert!(told.contains(&starts), "{case}: {told}");
                edit(&mut h).unwrap();
                let (stale, told) = see(&mut h);
                let changes = if mode == "only_ft" {
                    of_a_transform
                } else {
                    of_a_model
                };
                assert_eq!(stale, changes, "{case}: {told}");
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The open log is the last run's, whatever ran; a loaded file stays what
    /// it was.
    #[test]
    fn the_open_log_follows_the_runs() {
        fn run(h: &mut App, mode: &str) {
            let mode = Some(mode.to_owned());
            ask!(h, RunFit { mode: mode }).unwrap();
            h.run();
        }
        fn texts(h: &App, holding: &str) -> Vec<String> {
            h.query_all_by_label_contains(holding)
                .map(|n| n.accesskit_node().value().unwrap_or_default())
                .collect()
        }
        let dir = folder("openlog", &[("cu.dat", CU_XMU), ("old.txt", "an old fit")]);
        let mut h = harness();
        load(&mut h, &[dir.join("cu.dat")]);
        h.state_mut().session.folders.feffit_dir = Some(dir.clone());
        fit_model(&mut h);
        run(&mut h, "fit");
        click(&mut h, "Open log");
        let first = h.state().feffit.report_text();
        assert_eq!(texts(&h, "=== Fit"), [first.as_str()]);

        let kmin = serde_json::json!({ "feffit": { "kmin": 4.5 } });
        let args = Box::new(serde_json::from_value(kmin).unwrap());
        ask!(&mut h, SetParams { args: args }).unwrap();
        run(&mut h, "fit");
        let second = h.state().feffit.report_text();
        assert_ne!(first, second);
        assert_eq!(texts(&h, "=== Fit"), [second.as_str()]);

        run(&mut h, "only_ft");
        assert!(texts(&h, "=== Fit").is_empty());
        let log = h.get_by_role_and_label(egui::accesskit::Role::Window, "Feffit log");
        log.get_by_label_contains("Only FT: ");

        let old = dir.join("old.txt");
        let old = serde_json::json!({"action": "load_result", "path": old});
        let args = serde_json::from_value(old).unwrap();
        ask!(&mut h, FeffitFile { args: args }).unwrap();
        run(&mut h, "fit");
        assert_eq!(texts(&h, "an old fit"), ["an old fit"]);
        assert!(texts(&h, "=== Fit").is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The path list and the MCP replies give the number an error calls a path
    /// by, which is not its place in the list once another was removed.
    #[test]
    fn the_path_list_shows_the_number_of_each_path() {
        let files = ["p1", "p2", "p3", "p4"];
        let dir = folder("pathnumbers", &files.map(|f| (f, FEFF)));
        let mut h = harness();
        h.state_mut().tab = Tab::Feffit;
        for f in &files[..3] {
            add_path(&mut h, &dir.join(f));
        }
        ask!(
            &mut h,
            RemovePaths {
                indices: vec![0.into()]
            }
        )
        .unwrap();
        h.run();
        for (index, number) in [(0, 2), (1, 3)] {
            let row = format!("p{number}  (path {number}, reff=2.548)");
            assert!(h.query_by_label(&row).is_some(), "{row}");
            let told = ask!(&mut h, SetPath, {"index": index}).unwrap();
            let name = format!("index {index}: path {number} \"p{number}\": ");
            assert!(told.starts_with(&name), "{told}");
        }
        let fourth = serde_json::json!({ "path": dir.join("p4") });
        let fourth = serde_json::from_value(fourth).unwrap();
        let told = h.state_mut().mcp_add_path(fourth).unwrap();
        assert!(told.contains("index 2: path 4 \"p4\": "), "{told}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Two paths of one file name are told apart by their numbers when one is
    /// added, selected, removed, or not found.
    #[test]
    fn what_is_said_of_a_path_gives_its_number() {
        let inp = "path 4 gone.dat\npath 7 gone.dat\n";
        let dir = folder("pathstold", &[("fit.inp", inp)]);
        for run in ["a", "b"] {
            std::fs::create_dir(dir.join(run)).unwrap();
            std::fs::write(dir.join(run).join("p"), FEFF).unwrap();
        }
        let mut h = harness();
        h.state_mut().tab = Tab::Feffit;
        for run in ["a/p", "b/p", "a/p"] {
            add_path(&mut h, &dir.join(run));
        }
        let removed = ask!(
            &mut h,
            RemovePaths {
                indices: vec![0.into()]
            }
        )
        .unwrap();
        assert_eq!(removed, "removed path(s) [index 0: path 1 \"p\"]; 2 remain");
        add_path(&mut h, &dir.join("b/p"));
        h.run();
        let folder = dir.join("b").display().to_string();
        let line = h.state().status.line().to_owned();
        assert_eq!(line, format!("Added Feff path 4, p in {folder}."));
        let selected = h.get_by_label_contains("nleg=");
        let selected = selected.accesskit_node().value().unwrap();
        assert_eq!(selected, "p  (path 2, reff=2.548, nleg=2)");

        let removed = ask!(
            &mut h,
            RemovePaths {
                indices: vec![0.into(), 2.into()]
            }
        )
        .unwrap();
        let names = "index 2: path 4 \"p\", index 0: path 2 \"p\"";
        assert_eq!(removed, format!("removed path(s) [{names}]; 1 remain"));

        let load = dir.join("fit.inp");
        let told = ask!(&mut h, FeffitFile, {"action": "load_inp", "path": load}).unwrap_err();
        for number in [4, 7] {
            let line = format!("path {number}, gone.dat: feff path file not found");
            assert!(told.lines().any(|l| l == line), "{told}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The selected path stays selected while another is removed; when it is
    /// removed itself, the next one is selected, or the last.
    #[test]
    fn the_selected_path_stays_selected_when_another_is_removed() {
        let files = ["p0", "p1", "p2", "p3"];
        let dir = folder("selectedpath", &files.map(|f| (f, FEFF)));
        let mut h = harness();
        h.state_mut().tab = Tab::Feffit;
        let cases: [(usize, &[usize], &str); 8] = [
            (2, &[0], "p2"),
            (3, &[0, 1], "p3"),
            (1, &[2], "p1"),
            (0, &[1, 3], "p0"),
            (1, &[1], "p2"),
            (3, &[3], "p2"),
            (2, &[1, 2], "p3"),
            (3, &[2, 3], "p1"),
        ];
        for (selected, removed, left) in cases {
            for f in files {
                add_path(&mut h, &dir.join(f));
            }
            h.run();
            let row = format!("{}  (path {}, reff=2.548)", files[selected], selected + 1);
            h.get_by_label(&row).click();
            h.run();
            let indices = removed.iter().map(|&i| i.into()).collect();
            ask!(&mut h, RemovePaths { indices: indices }).unwrap();
            h.run();
            let shown = h.get_by_label_contains("nleg=");
            let shown = shown.accesskit_node().value().unwrap();
            let case = format!("{removed:?} removed with {selected} selected: {shown}");
            assert!(shown.starts_with(left), "{case}");
            let all = (0..files.len() - removed.len()).map(|i| i.into()).collect();
            ask!(&mut h, RemovePaths { indices: all }).unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A path added under the number of a removed one keeps its own starting
    /// values from "Use fit as guess" and its "Undo".
    #[test]
    fn a_fitted_value_goes_back_to_the_path_it_was_fitted_for() {
        fn sig2(h: &mut App) -> String {
            let row = ask!(h, SetPath, {"index": 1}).unwrap();
            let line = row.lines().find(|l| l.contains("sig2:"));
            line.unwrap_or_else(|| panic!("{row}")).to_owned()
        }
        let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../feffit/tests/data");
        let data = std::path::Path::new(data);
        let second_is = |h: &mut App, file: &str| {
            ask!(
                h,
                RemovePaths {
                    indices: vec![1.into()]
                }
            )
            .unwrap();
            add_path(h, &data.join(file));
            h.run();
        };
        let mut h = harness();
        let dir = folder("pathnumber", &[("cu.dat", CU_XMU)]);
        load(&mut h, &[dir.join("cu.dat")]);
        h.state_mut().tab = Tab::Feffit;
        add_path(&mut h, &data.join("feff0001.dat"));
        add_path(&mut h, &data.join("feff0002.dat"));
        let start = sig2(&mut h);
        let mode = Some("fit".to_owned());
        ask!(&mut h, RunFit { mode: mode }).unwrap();
        h.run();
        click(&mut h, "Use fit as guess");
        let fitted = sig2(&mut h);
        assert_ne!(fitted, start);

        second_is(&mut h, "feff0003.dat");
        ask!(&mut h, SetPath, {"index": 1, "sigma2": {"value": 0.0071}}).unwrap();
        h.run();
        let own = sig2(&mut h);
        let after = ["Undo", "Use fit as guess"].map(|button| {
            click(&mut h, button);
            sig2(&mut h)
        });
        assert_eq!(after, [own.clone(), own]);

        second_is(&mut h, "feff0002.dat");
        click(&mut h, "Use fit as guess");
        assert_eq!(sig2(&mut h), fitted, "the fitted path, added again");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// Set E0, the data-type tool, Align and Rebin answer an error over MCP when
/// no group they were to change or make could be computed.
#[test]
fn a_tool_that_changes_no_group_says_so_over_mcp() {
    use crate::mcp::{AlignArgs, DataTypeArgs, RebinArgs, SetE0Args};
    let dir = folder(
        "allfail",
        &[
            ("short5.dat", SHORT),
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &[
            dir.join("short5.dat"),
            dir.join("cu.dat"),
            dir.join("low.dat"),
        ],
    );
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let groups = Some(vec!["short5".into()]);
    let r = app.set_e0.apply_mcp(
        &app.session.groups,
        app.session.current,
        &[],
        &fallback,
        &SetE0Args {
            method: "default".into(),
            fraction: None,
            groups,
            scope: None,
        },
    );
    let e = app.apply_group_tool(r).unwrap_err();
    assert!(e.starts_with("E0 of 0 group(s) set"), "{e}");
    let to = |app: &mut XafsViewApp, to: &str| {
        let r = app.data_type.apply_mcp(
            &app.session.groups,
            app.session.current,
            &[],
            &fallback,
            &DataTypeArgs {
                to: to.into(),
                groups: Some(vec!["cu".into()]),
                scope: None,
            },
        );
        app.apply_group_tool(r)
    };
    to(app, "xanes").unwrap();
    // A background from past the data's k cannot be removed.
    let mut cu = app.session.groups[1].clone();
    cu.reduced_with.as_mut().unwrap().autobk.kmin = 30.0;
    app.apply_group_changes(vec![GroupChange::Replace(1, cu)]);
    let e = to(app, "mu").unwrap_err();
    assert!(e.starts_with("0 group(s) changed to μ(E)"), "{e}");
    let told = to(app, "xanes").unwrap();
    assert_eq!(told, "0 group(s) changed to XANES; already XANES: cu");

    let mut low = app.session.groups[2].clone();
    low.reduced_with.as_mut().unwrap().autobk.kmin = 30.0;
    app.apply_group_changes(vec![GroupChange::Replace(2, low)]);
    let r = app.align.apply_mcp(
        &app.session.groups,
        &fallback,
        &AlignArgs {
            mode: None,
            compare: None,
            standard: Some("cu".into()),
            data: Some(vec!["low".into()]),
            apply: None,
            emin: None,
            emax: None,
            smooth: None,
            group: None,
            from: None,
            to: None,
        },
    );
    let e = app.apply_group_tool(r).unwrap_err();
    assert!(e.contains("; not shifted: low: "), "{e}");
    let r = app.rebin.apply_mcp(
        &app.session.groups,
        &fallback,
        &RebinArgs {
            group: Some("low".into()),
            groups: None,
            emin: None,
            emax: None,
            pre: None,
            xanes: None,
            exafs: None,
            make_group: Some(true),
        },
    );
    let e = app.apply_group_tool(r).unwrap_err();
    assert!(
        e.contains("; made 0 rebinned group(s); not rebinned: low: "),
        "{e}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// An edit of μ(E) can be undone after a tool adds a group or changes
/// another, not after a tool changed the group edited.
#[test]
fn an_edit_is_undone_unless_a_tool_changed_its_group() {
    let dir = folder("undo", &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let app = h.state_mut();
    let edit = |app: &mut XafsViewApp| {
        app.session.current = Some(0);
        let e = app.session.groups[0].energy.clone();
        app.apply_clean_action(CleanAction::Trim(f64::NEG_INFINITY, e[e.len() - 2]))
            .unwrap();
    };
    let undo = |app: &mut XafsViewApp| {
        app.session.current = Some(0);
        app.apply_clean_action(CleanAction::Undo)
    };
    edit(app);
    let added = app.session.groups[1].clone();
    app.apply_group_changes(vec![GroupChange::Add(added)]);
    let other = app.session.groups[1].clone();
    app.apply_group_changes(vec![GroupChange::Replace(1, other)]);
    undo(app).unwrap();

    edit(app);
    let same = app.session.groups[0].clone();
    app.apply_group_changes(vec![GroupChange::Replace(0, same)]);
    assert_eq!(undo(app).unwrap_err(), "Nothing to undo.");

    edit(h.state_mut());
    h.state_mut().tab = Tab::Autobk;
    h.run();
    h.get_by_label("Title").click();
    h.run();
    h.get_by_label("Title").type_text(" foil");
    h.run();
    assert_eq!(h.state().session.groups[0].label, "cu foil");
    assert_eq!(h.state().plot.graph_title(), Some("cu foil"));
    assert_eq!(undo(h.state_mut()).unwrap_err(), "Nothing to undo.");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The LCF and PCA windows draw the spectra they will fit until a fit is
/// made, and draw them again when one changes.
#[test]
fn the_spectra_set_up_for_a_fit_are_drawn_as_they_are_now() {
    use crate::mcp::{LcfArgs, PcaArgs};
    let dir = folder(
        "lcfdraw",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let app = h.state_mut();
    let lcf = LcfArgs {
        target: Some("cu".into()),
        standards: Some(vec!["low".into()]),
        array: Some("norm".into()),
        emin: None,
        emax: None,
        bounded: None,
        run: Some(false),
        series: None,
        save: None,
    };
    let checked = app.session.checked();
    app.lcf
        .apply_mcp(&app.session.groups, &checked, &lcf)
        .unwrap();
    let pca = PcaArgs {
        training: Some(vec!["cu".into(), "low".into()]),
        array: Some("norm".into()),
        emin: None,
        emax: None,
        action: None,
        ncomps: None,
        unknown: None,
    };
    app.pca.apply_mcp(&app.session.groups, &pca).unwrap();
    h.run();
    let top = |h: &mut Harness<'static, XafsViewApp>| {
        let app = h.state_mut();
        let all = (f64::NEG_INFINITY, f64::INFINITY);
        let lcf = app.lcf.plot_mut().y_bounds_in_x_window(all.0, all.1);
        let pca = app.pca.plot_mut().y_bounds_in_x_window(all.0, all.1);
        (lcf.unwrap().1, pca.unwrap().1)
    };
    let before = top(&mut h);
    let app = h.state_mut();
    let mut taller = app.session.groups[0].clone();
    for v in taller.norm.iter_mut().flatten() {
        *v *= 3.0;
    }
    app.apply_group_changes(vec![GroupChange::Replace(0, taller)]);
    h.run();
    let after = top(&mut h);
    assert!(after.0 > 2.0 * before.0, "LCF {before:?} → {after:?}");
    assert!(after.1 > 2.0 * before.1, "PCA {before:?} → {after:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// PCA takes over MCP the components its slider offers: one fewer than the
/// spectra trained on.
#[test]
fn pca_takes_the_components_its_slider_offers() {
    use crate::mcp::PcaArgs;
    let dir = folder(
        "pcan",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("other.dat", &shifted(1.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &[
            dir.join("cu.dat"),
            dir.join("low.dat"),
            dir.join("other.dat"),
        ],
    );
    let app = h.state_mut();
    let pca = |action: Option<&str>, ncomps| PcaArgs {
        training: Some(vec!["cu".into(), "low".into(), "other".into()]),
        array: Some("norm".into()),
        emin: None,
        emax: None,
        action: action.map(Into::into),
        ncomps,
        unknown: None,
    };
    let e = app
        .pca
        .apply_mcp(&app.session.groups, &pca(None, Some(1.into())))
        .unwrap_err();
    assert!(e.starts_with("Train first"), "{e}");
    app.pca
        .apply_mcp(&app.session.groups, &pca(Some("train"), None))
        .unwrap();
    let e = app
        .pca
        .apply_mcp(&app.session.groups, &pca(Some("train"), Some(1.into())))
        .unwrap_err();
    assert!(e.starts_with("a training sets ncomps"), "{e}");
    assert_eq!(
        app.pca
            .apply_mcp(&app.session.groups, &pca(None, Some(3.into())))
            .unwrap_err(),
        "ncomps 3 outside 1..=2"
    );
    app.pca
        .apply_mcp(&app.session.groups, &pca(None, Some(2.into())))
        .unwrap();
    // An unknown is cut to the range the model was trained on.
    let fit = PcaArgs {
        emin: Some(20000.0.into()),
        emax: Some(20100.0.into()),
        unknown: Some("low".into()),
        ..pca(Some("fit"), None)
    };
    app.pca.apply_mcp(&app.session.groups, &fit).unwrap();
    // A training that fails is the call's failure, not the next one's.
    let off = PcaArgs {
        emin: Some(20000.0.into()),
        emax: Some(20100.0.into()),
        ..pca(Some("train"), None)
    };
    app.pca.apply_mcp(&app.session.groups, &off).unwrap_err();
    app.pca
        .apply_mcp(&app.session.groups, &pca(None, None))
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// The XANES cursors are readings of a spectrum: a change of its group
/// drops them.
#[test]
fn xanes_cursors_go_with_a_change_of_their_group() {
    use crate::mcp::XanesArgs;
    let dir = folder("xanescursor", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let xanes = |h: &mut Harness<'static, XafsViewApp>, cursor: Option<&str>| {
        let app = h.state_mut();
        let a = XanesArgs {
            spectrum: Some("cu".into()),
            array: None,
            rlo: None,
            rhi: None,
            cursor: cursor.map(Into::into),
            y: None,
            arctan: None,
            amp: None,
            center: None,
            sigma: None,
            slope: None,
            intercept: None,
        };
        app.xanes.apply_mcp(&app.session.groups, &a).unwrap()
    };
    let read = xanes(&mut h, Some("peak"));
    assert!(read.contains("cursors: 1"), "{read}");
    let app = h.state_mut();
    let same = app.session.groups[0].clone();
    app.apply_group_changes(vec![GroupChange::Replace(0, same)]);
    let read = xanes(&mut h, None);
    assert!(read.contains("cursors: 0"), "{read}");
    // A cursor found past the twelve kept is found, the oldest dropped.
    for _ in 0..13 {
        xanes(&mut h, Some("peak"));
    }
    let read = xanes(&mut h, None);
    assert!(read.contains("cursors: 12"), "{read}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A shift the Align window applies is kept to 0.001 eV, as Athena writes it,
/// its uncertainty as the fit gives it: rounded alike, one below 0.0005 eV
/// was ± 0, a shift known exactly.
#[test]
fn an_applied_shift_is_kept_as_athena_writes_it() {
    use crate::mcp::McpRequest as Ask;
    use feffit::xasdata::AthenaProject;
    use feffit::xasdata::process::align::{AlignFit, AlignWith, align_groups};
    use output_files::ask;
    use serde_json::{from_value, json};

    let rows = shifted(-1.2342);
    let rows = rows.lines().filter(|l| !l.starts_with('#')).enumerate();
    let low: String = rows
        .map(|(n, l)| {
            let (e, rest) = l.split_once(' ').unwrap();
            let mu: f64 = rest.split_whitespace().next().unwrap().parse().unwrap();
            format!("{e} {}\n", mu + 3e-5 * ((n * n) as f64).sin())
        })
        .collect();
    let dir = folder("align3", &[("cu.dat", CU_XMU), ("low.dat", &low)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let g = &h.state().session.groups;
    let fit = align_groups(&g[0], &g[1], AlignWith::Mu, &AlignFit::default()).unwrap();
    let error = fit.delta_shift.unwrap();
    assert!(error > 0.0 && error < 5e-5, "{error}");

    let told = |h: &mut Harness<'static, XafsViewApp>, text: &str| {
        let read: f64 = text.parse().unwrap();
        assert!((read - error).abs() < 0.01 * error, "{text} for {error:e}");
        h.run();
        h.get_by_label(text);
    };
    for apply in [false, true] {
        let args = json!({ "compare": "mu", "standard": "cu", "data": ["low"], "apply": apply });
        let args = from_value(args).unwrap();
        let said = ask(&mut h, |reply| Ask::Align { args, reply }).unwrap();
        if !apply {
            let (_, rest) = said.split_once("± ").unwrap();
            told(&mut h, rest.split(' ').next().unwrap());
        }
    }
    let low = &h.state().session.groups[1];
    assert_eq!(low.energy_shift, 1.234);
    assert_eq!(low.energy_shift_error, Some(error));
    let args = from_value(json!({ "groups": "all" })).unwrap();
    let table = ask(&mut h, |reply| Ask::GroupValues { args, reply }).unwrap();
    let row = table.lines().find(|l| l.contains("\tlow\t")).unwrap();
    told(&mut h, row.split('\t').nth(6).unwrap());

    let saved = dir.join("saved.prj");
    h.state_mut().save_athena(&saved).unwrap();
    let project = AthenaProject::read(&saved).unwrap();
    let kept = |key: &str| project.records[1].arg_f64(key);
    assert_eq!(kept("bkg_eshift"), Some(1.234));
    assert_eq!(kept("bkg_delta_eshift"), Some(error));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Aligned again, a group whose E0 is set stays where the first alignment put
/// it.
#[test]
fn a_group_aligned_twice_over_mcp_is_moved_once() {
    use crate::mcp::McpRequest as Ask;
    use output_files::ask;
    use serde_json::{from_value, json};

    let dir = folder(
        "align4",
        &[("cu.dat", CU_XMU), ("high.dat", &shifted(15.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("high.dat")]);
    let args = from_value(json!({ "method": "default", "groups": ["high"] })).unwrap();
    ask(&mut h, |reply| Ask::SetE0 { args, reply }).unwrap();
    for time in ["first", "second"] {
        let args = json!({ "compare": "mu", "standard": "cu", "data": ["high"] });
        let args = from_value(args).unwrap();
        let said = ask(&mut h, |reply| Ask::Align { args, reply }).unwrap();
        let shift = h.state().session.groups[1].energy_shift;
        assert!((shift + 15.0).abs() < 0.005, "{time}: {shift}, {said}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The energies of a scan move and the E0 set for it does not. Whatever moves
/// them says so, and so does each window that then works about that E0.
#[test]
fn an_e0_from_before_a_shift_is_told_where_it_is_used() {
    use crate::mcp::McpRequest as Ask;
    use output_files::ask;
    use serde_json::{Value, from_value, json};
    type App = Harness<'static, XafsViewApp>;

    const BEFORE: &str = " eV is from before its energy shift of ";
    fn told(text: &str) -> Vec<&str> {
        text.lines()
            .flat_map(|line| line.split("; "))
            .filter(|part| part.contains(BEFORE) && part.contains("eV: the edge is now found at"))
            .map(|part| {
                part.trim_start_matches("INFO: ")
                    .split(": ")
                    .next()
                    .unwrap()
            })
            .collect()
    }
    fn align(h: &mut App, args: Value) -> String {
        h.state_mut().status.clear();
        let args = from_value(args).unwrap();
        ask(h, |reply| Ask::Align { args, reply }).unwrap()
    }
    fn align_to(h: &mut App, standard: &str) -> String {
        align(
            h,
            json!({ "compare": "mu", "standard": standard, "data": ["high"] }),
        )
    }
    fn calibrate(h: &mut App, from: Value) -> String {
        let args = json!({ "mode": "calibrate", "group": "high", "from": from, "to": 8979 });
        align(h, args)
    }
    fn rebin(h: &mut App, make: bool) -> String {
        let args = from_value(json!({ "groups": ["cu", "high"], "make_group": make })).unwrap();
        ask(h, |reply| Ask::Rebin { args, reply }).unwrap()
    }
    fn set_e0(h: &mut App) {
        let args = from_value(json!({ "method": "default", "groups": ["high"] })).unwrap();
        ask(h, |reply| Ask::SetE0 { args, reply }).unwrap();
        h.state_mut().set_e0.open = false;
        h.run();
    }
    let shown = |h: &App| h.query_all_by_label_contains(BEFORE).count();

    let dir = folder(
        "beforeshift",
        &[
            ("cu.dat", CU_XMU),
            ("high.dat", &shifted(15.0)),
            ("low.dat", &shifted(-3.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &["cu.dat", "high.dat", "low.dat"].map(|f| dir.join(f)),
    );
    h.state_mut().tab = Tab::Autobk;
    h.state_mut().session.current = Some(1);
    set_e0(&mut h);
    let high = h.state().session.groups[1].e0.unwrap();
    assert_eq!(shown(&h), 0);

    let reply = align_to(&mut h, "cu");
    assert_eq!(told(&reply), ["high"], "{reply}");
    assert_eq!(told(&h.state().status.text(None)), ["high"]);
    let reply = align_to(&mut h, "cu");
    assert_eq!(told(&reply), [""; 0], "not moved again: {reply}");
    let reply = align_to(&mut h, "low");
    assert_eq!(told(&reply), ["high"], "moved further: {reply}");
    h.state_mut().align.open = false;
    h.run();
    assert_eq!(shown(&h), 1, "the Autobk tab");

    let reply = ask(&mut h, |reply| Ask::RunMultiAutobk { reply }).unwrap();
    assert_eq!(told(&reply), ["high"], "{reply}");
    let line = h.state().status.line();
    assert!(line.contains(", 1 with an E₀ set "), "{line}");

    let reply = rebin(&mut h, true);
    assert_eq!(told(&reply), ["high"], "{reply}");
    let args = from_value(json!({ "group": "high" })).unwrap();
    let reply = ask(&mut h, |reply| Ask::Rebin { args, reply }).unwrap();
    assert_eq!(told(&reply), ["high"], "{reply}");
    h.state_mut().tab = Tab::Atoms;
    h.run();
    assert_eq!(shown(&h), 1, "the Rebin window");
    h.state_mut().rebin.open = false;

    let state = h.state().session.groups[1].clone();
    let reply = calibrate(&mut h, json!(high - 18.0));
    assert_eq!(told(&reply), [""; 0], "from another point: {reply}");
    h.state_mut()
        .apply_group_changes(vec![GroupChange::Replace(1, state.clone())]);
    h.run();
    assert_eq!(shown(&h), 1, "Calibrate, from the E0");
    let reply = calibrate(&mut h, Value::Null);
    assert_eq!(told(&reply), ["high"], "{reply}");
    h.run();
    assert_eq!(shown(&h), 0, "the edge is where the calibration put it");

    h.state_mut()
        .apply_group_changes(vec![GroupChange::Replace(1, state)]);
    h.run();
    assert_eq!(shown(&h), 1);
    set_e0(&mut h);
    assert_eq!(shown(&h), 0, "E0 set again");

    std::fs::remove_dir_all(dir).unwrap();
}

/// As an alignment asked for: the E0 the Autobk tab sets for a watched scan is
/// from before the watcher aligns it, and the standard's may be from before a
/// shift of its own.
#[test]
fn a_watched_scans_e0_from_before_its_alignment_is_told() {
    use crate::mcp::McpRequest as Ask;
    use output_files::ask;
    use serde_json::{from_value, json};
    type App = Harness<'static, XafsViewApp>;

    let high = shifted(15.0);
    let dir = folder("watchshift", &[("cu.dat", CU_XMU), ("high.dat", &high)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("high.dat")]);
    let e0 = h.state().session.groups[1].e0.unwrap();
    let args = from_value(json!({ "autobk": { "e0": e0 } })).unwrap();
    ask(&mut h, |reply| Ask::SetParams { args, reply }).unwrap();

    let watcher = |h: &mut App, action: &str| {
        let args = json!({ "action": action, "dir": dir, "pattern": "w", "interval": 3600,
                           "align": true, "standard": "cu" });
        let args = from_value(args).unwrap();
        ask(h, |reply| Ask::Watcher { args, reply }).unwrap()
    };
    // The last of the scans a watch has seen is under way still.
    let import = |h: &mut App, scan: &str, n: usize| {
        std::fs::write(dir.join(scan), &high).unwrap();
        watcher(h, "check");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            let status = watcher(h, "status");
            if status.contains(&format!(": {n} scan(s) imported")) {
                return status;
            }
            assert!(std::time::Instant::now() < deadline, "{status}");
        }
    };
    watcher(&mut h, "start");
    import(&mut h, "w.001", 0);
    let status = import(&mut h, "w.002", 1);
    let note = format!("w_001: E0 {e0:.2} eV is from before its energy shift of -15.00 eV");
    assert_eq!(status.matches(&note).count(), 1, "{status}");
    assert!(h.state().status.text(None).contains(&note));

    // The standard moves while the watch runs: the next scan is aligned about
    // the E0 it leaves behind.
    let of_cu = |status: &str| {
        let of_cu =
            |l: &&str| l.contains("cu: E0") && l.contains("is from before its energy shift");
        status.lines().filter(of_cu).count()
    };
    assert_eq!(of_cu(&status), 0, "{status}");
    let args = from_value(json!({ "method": "default", "groups": ["cu"] })).unwrap();
    ask(&mut h, |reply| Ask::SetE0 { args, reply }).unwrap();
    let args = from_value(json!({ "standard": "high", "data": ["cu"] })).unwrap();
    ask(&mut h, |reply| Ask::Align { args, reply }).unwrap();
    for (scan, n) in [("w.003", 2), ("w.004", 3)] {
        let status = import(&mut h, scan, n);
        assert_eq!(of_cu(&status), 1, "{scan}: {status}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A merge that fails shows its error, not the report of the merge before.
#[test]
fn a_failed_merge_leaves_no_old_report() {
    use crate::mcp::MergeArgs;
    let dir = folder(
        "mergefail",
        &[
            ("cu.dat", CU_XMU),
            ("low.dat", &shifted(-2.0)),
            ("far.dat", &shifted(6000.0)),
        ],
    );
    let mut h = harness();
    load(
        &mut h,
        &["cu.dat", "low.dat", "far.dat"].map(|n| dir.join(n)),
    );
    let fallback = h.state().reduction.reduce_params();
    let merge = |h: &mut Harness<'static, XafsViewApp>, groups: &[&str]| {
        let app = h.state_mut();
        let r = app.merge.apply_mcp(
            &app.session.groups,
            &fallback,
            &MergeArgs {
                space: Some("mu".into()),
                weight: None,
                groups: Some(groups.iter().map(|&g| g.into()).collect()),
                standard: None,
            },
        );
        let r = app.apply_group_tool(r);
        h.run();
        r
    };
    merge(&mut h, &["cu", "low"]).unwrap();
    let report = "data merged as μ(E): 2 scans, weighted by importance";
    h.get_by_label(report);
    let e = merge(&mut h, &["cu", "far"]).unwrap_err();
    assert!(h.query_by_label(report).is_none());
    h.get_by_label(&e);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A Calibrate that fails leaves no note of the one before.
#[test]
fn a_failed_calibrate_leaves_no_old_note() {
    use crate::mcp::AlignArgs;
    let dir = folder("oldnote", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let calibrate = |app: &mut XafsViewApp| {
        let r = app.align.apply_mcp(
            &app.session.groups,
            &fallback,
            &AlignArgs {
                mode: Some("calibrate".into()),
                compare: None,
                standard: None,
                data: None,
                apply: None,
                emin: None,
                emax: None,
                smooth: None,
                group: Some("cu".into()),
                from: None,
                to: None,
            },
        );
        app.apply_group_tool(r)
    };
    let app = h.state_mut();
    calibrate(app).unwrap();
    // A background from past the data's k cannot be removed.
    let mut cu = app.session.groups[0].clone();
    cu.reduced_with.as_mut().unwrap().autobk.kmin = 30.0;
    app.apply_group_changes(vec![GroupChange::Replace(0, cu)]);
    let e = calibrate(app).unwrap_err();
    h.run();
    h.get_by_label(&e);
    assert!(h.query_by_label_contains("cu calibrated").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A difference that cannot be reduced as a group says why over MCP, and
/// adds nothing.
#[test]
fn a_difference_group_that_cannot_be_made_says_why() {
    use crate::mcp::DifferenceArgs;
    let dir = folder("diffshort", &[("cu.dat", CU_XMU), ("short5.dat", SHORT)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("short5.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let r = app.difference.apply_mcp(
        &app.session.groups,
        &fallback,
        &DifferenceArgs {
            mode: None,
            standard: Some("short5".into()),
            data: Some("cu".into()),
            form: Some("mu".into()),
            multiplier: None,
            invert: None,
            xmin: None,
            xmax: None,
            make_group: Some(true),
            qmin: None,
            qmax: None,
            twopi: None,
        },
    );
    let e = app.apply_group_tool(r).unwrap_err();
    let why = e.lines().next().unwrap();
    assert!(why.starts_with("diff cu - short5: "), "{e}");
    assert_eq!(app.session.groups.len(), 2);
    h.run();
    assert!(
        h.query_by_label_contains(why).is_some(),
        "the window shows {why:?}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// Each Athena group tool, driven as over MCP, adds or changes the groups it
/// says it does.
#[test]
fn the_group_tools_add_and_change_groups() {
    use crate::mcp::{AlignArgs, DifferenceArgs, MergeArgs, SelfAbsArgs};
    let dir = folder("tools", &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();

    let r = app.align.apply_mcp(
        &app.session.groups,
        &fallback,
        &AlignArgs {
            mode: None,
            compare: None,
            standard: Some("cu".into()),
            data: Some(vec!["low".into()]),
            apply: None,
            emin: None,
            emax: None,
            smooth: None,
            group: None,
            from: None,
            to: None,
        },
    );
    let msg = app.apply_group_tool(r).unwrap();
    assert!(msg.starts_with("low: shift +2.0000"), "{msg}");
    let (cu, low) = (&app.session.groups[0], &app.session.groups[1]);
    assert!((low.energy[0] - cu.energy[0]).abs() < 1e-3, "{msg}");
    assert!((low.energy_shift - 2.0).abs() < 1e-3);
    assert!(low.chi.is_some(), "the shifted group is reduced again");

    let r = app.merge.apply_mcp(
        &app.session.groups,
        &fallback,
        &MergeArgs {
            space: Some("chi".into()),
            weight: None,
            groups: Some(vec!["cu".into(), "low".into()]),
            standard: None,
        },
    );
    let msg = app.apply_group_tool(r).unwrap();
    assert!(
        msg.starts_with("made \"data merged as χ(k)\" from 2 scans"),
        "{msg}"
    );
    let merged = app.session.current_group().unwrap();
    assert_eq!(merged.label, "data merged as χ(k)");
    assert!(merged.stddev.is_some() && merged.chir_mag.is_some());

    let r = app.difference.apply_mcp(
        &app.session.groups,
        &fallback,
        &DifferenceArgs {
            mode: None,
            standard: Some("cu".into()),
            data: Some("low".into()),
            form: None,
            multiplier: None,
            invert: None,
            xmin: None,
            xmax: None,
            make_group: Some(true),
            qmin: None,
            qmax: None,
            twopi: None,
        },
    );
    let msg = app.apply_group_tool(r).unwrap();
    // Athena's normalized form, flattened as Athena flattens a group.
    assert!(msg.starts_with("flattened μ(E) difference: area"), "{msg}");
    let diff = app.session.current_group().unwrap();
    assert_eq!(diff.label, "diff low - cu");

    assert_eq!(
        (diff.data_type, diff.normalized),
        (feffit::xasdata::DataType::Xanes, true)
    );
    assert_eq!(diff.norm.as_ref(), Some(&diff.mu));
    assert_eq!(diff.e0, app.session.groups[1].e0);

    let r = app.selfabs.apply_mcp(
        &app.session.groups,
        &fallback,
        &SelfAbsArgs {
            algorithm: Some("atoms".into()),
            group: Some("cu".into()),
            formula: Some("CuO".into()),
            absorber: None,
            edge: None,
            angle_in: None,
            angle_out: None,
            density: None,
            thickness: None,
            make_group: Some(true),
        },
    );
    let msg = app.apply_group_tool(r).unwrap();
    assert!(
        msg.starts_with("Atoms on Cu K of CuO: amplitude 5.896"),
        "{msg}"
    );
    assert_eq!(app.session.current_group().unwrap().label, "SA cu");
    assert_eq!(labels(&h).len(), 5);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Tools ▸ Data type computes the group again as its new type, and AUTOBK
/// then keeps to it: a XANES group is normalized only and writes no χ; a group
/// normalized already is its own normalization, with a step of 1.
#[test]
fn the_data_type_window_changes_what_the_group_is_computed_as() {
    use feffit::xasdata::DataType;
    let dir = folder("datatype", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let chi = dir.join("cuk.chi");
    std::fs::remove_file(&chi).unwrap();
    h.state_mut().data_type.open = true;
    h.run();
    click(&mut h, "XANES");
    click(&mut h, "Change");
    let g = &h.state().session.groups[0];
    assert_eq!((g.data_type, g.normalized), (DataType::Xanes, false));
    assert!(g.norm.is_some() && g.chi.is_none() && g.k.is_none());
    h.get_by_label("1 group(s) changed to XANES");

    assert!(h.state_mut().run_reduction());
    settle(&mut h);
    h.get_by_label_contains("XANES, normalized only (no background, no χ written)");
    assert!(h.state().session.groups[0].chi.is_none() && !chi.exists());

    click(&mut h, "norm(E)");
    click(&mut h, "Change");
    let g = &h.state().session.groups[0];
    assert_eq!((g.data_type, g.normalized), (DataType::Mu, true));
    assert_eq!(g.norm.as_ref(), Some(&g.mu));
    assert_eq!(g.edge_step, Some(1.0));
    assert!(g.chi.is_some());
    let shown = |h: &Harness<'static, XafsViewApp>| h.get_all_by_label("norm(E)").count();
    assert_eq!(shown(&h), 1, "the radio");
    h.state_mut().data_window_open = true;
    h.run();
    assert_eq!(shown(&h), 2, "and the group's row in the Data window");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A key pressed on a group's row acts on that group, also when a group above
/// it was removed or moved since the keyboard came to the row.
#[test]
fn a_groups_row_keeps_the_keyboard_through_a_change_of_the_list() {
    use egui::accesskit::Role;
    let names = ["a.dat", "b.dat", "c.dat", "d.dat"];
    let dir = folder("rowfocus", &names.map(|name| (name, CU_XMU)));
    let loaded = || {
        let mut h = harness();
        load(&mut h, &names.map(|name| dir.join(name)));
        h
    };
    let change_the_list = |h: &mut Harness<'static, XafsViewApp>| {
        h.state_mut().remove_group(0);
        h.run();
        assert!(h.state_mut().move_group(1, true));
        h.run();
        assert_eq!(labels(h), ["c", "b", "d"]);
    };

    let mut h = loaded();
    h.state_mut().data_window_open = true;
    h.run();
    h.get_all_by_label("Remove").nth(2).unwrap().focus();
    h.run();
    change_the_list(&mut h);
    h.key_press(egui::Key::Space);
    h.run();
    assert_eq!(labels(&h), ["b", "d"], "the ✕ of c");

    let mut h = loaded();
    h.state_mut().tab = Tab::Autobk;
    h.run();
    h.get_by_role_and_label(Role::ComboBox, "Group").click();
    h.run();
    h.get_by_role_and_label(Role::Button, "c").focus();
    h.run();
    change_the_list(&mut h);
    h.key_press(egui::Key::Space);
    h.run();
    let app = h.state();
    let current = app.session.current.map(|i| &app.session.groups[i].label);
    assert_eq!(
        current.map(String::as_str),
        Some("c"),
        "c in the Group list"
    );

    let mut h = loaded();
    let args = serde_json::json!({"standard": "d", "data": ["a", "b", "c"], "apply": false});
    let args = serde_json::from_value(args).unwrap();
    let app = h.state_mut();
    let fallback = app.reduction.reduce_params();
    app.align.open = true;
    app.align
        .apply_mcp(&app.session.groups, &fallback, &args)
        .unwrap();
    h.run();
    h.get_by_role_and_label(Role::SpinButton, "c").focus();
    h.run();
    change_the_list(&mut h);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("1.5".to_owned()));
    h.key_press(egui::Key::Enter);
    h.run();
    let shifts = ["b", "c"].map(|name| field(&h, name));
    assert_eq!(shifts, [0.0, 1.5], "the shift of c in Align");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A group named twice in a call is acted on once.
#[test]
fn a_group_named_twice_is_acted_on_once() {
    use crate::mcp::{DataTypeArgs, RebinArgs};
    let dir = folder("twice", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let twice = || Some(vec!["cu".into(), "cu".into()]);
    let r = app.rebin.apply_mcp(
        &app.session.groups,
        &fallback,
        &RebinArgs {
            group: None,
            groups: twice(),
            emin: None,
            emax: None,
            pre: None,
            xanes: None,
            exafs: None,
            make_group: Some(true),
        },
    );
    app.apply_group_tool(r).unwrap();
    assert_eq!(app.session.groups.len(), 2);
    let r = app.data_type.apply_mcp(
        &app.session.groups,
        app.session.current,
        &[],
        &fallback,
        &DataTypeArgs {
            to: "xanes".into(),
            groups: twice(),
            scope: None,
        },
    );
    assert_eq!(
        app.apply_group_tool(r).unwrap(),
        "1 group(s) changed to XANES"
    );
    // A scope beside the groups is refused, not left unread.
    let r = app.data_type.apply_mcp(
        &app.session.groups,
        app.session.current,
        &[],
        &fallback,
        &DataTypeArgs {
            to: "mu".into(),
            groups: twice(),
            scope: Some("bogus".into()),
        },
    );
    assert_eq!(r.unwrap_err(), "give groups or scope, not both");
    std::fs::remove_dir_all(dir).unwrap();
}

/// An inverted difference is named standard first, as Diff.pm names it.
#[test]
fn an_inverted_difference_is_named_standard_first() {
    use crate::mcp::DifferenceArgs;
    let dir = folder(
        "diffinv",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let r = app.difference.apply_mcp(
        &app.session.groups,
        &fallback,
        &DifferenceArgs {
            mode: None,
            standard: Some("cu".into()),
            data: Some("low".into()),
            form: None,
            multiplier: None,
            invert: Some(true),
            xmin: None,
            xmax: None,
            make_group: Some(true),
            qmin: None,
            qmax: None,
            twopi: None,
        },
    );
    app.apply_group_tool(r).unwrap();
    assert_eq!(app.session.current_group().unwrap().label, "diff cu - low");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Fluo corrects the flattened μ(E), as Athena's sa_fluo corrects its
/// nsuff with flattening on.
#[test]
fn fluo_corrects_the_flattened_spectrum() {
    use crate::mcp::SelfAbsArgs;
    let dir = folder("fluoflat", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let r = app.selfabs.apply_mcp(
        &app.session.groups,
        &fallback,
        &SelfAbsArgs {
            algorithm: Some("fluo".into()),
            group: Some("cu".into()),
            formula: Some("CuO".into()),
            absorber: None,
            edge: None,
            angle_in: None,
            angle_out: None,
            density: None,
            thickness: None,
            make_group: None,
        },
    );
    app.apply_group_tool(r).unwrap();
    let cu = &app.session.groups[0];
    assert_ne!(cu.flat, cu.norm);
    assert_eq!(
        app.selfabs.corrected_before(&app.session.groups),
        cu.flat.as_deref()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A merge of groups normalized already is normalized already, as Demeter's
/// merge is a clone of its standard.
#[test]
fn a_merge_of_normalized_groups_is_normalized() {
    use crate::mcp::{DataTypeArgs, MergeArgs};
    let dir = folder(
        "normmerge",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let r = app.data_type.apply_mcp(
        &app.session.groups,
        app.session.current,
        &[],
        &fallback,
        &DataTypeArgs {
            to: "norm".into(),
            groups: None,
            scope: Some("all".into()),
        },
    );
    app.apply_group_tool(r).unwrap();
    let r = app.merge.apply_mcp(
        &app.session.groups,
        &fallback,
        &MergeArgs {
            space: Some("mu".into()),
            weight: None,
            groups: Some(vec!["cu".into(), "low".into()]),
            standard: None,
        },
    );
    app.apply_group_tool(r).unwrap();
    let merged = app.session.current_group().unwrap();
    assert!(merged.normalized);
    assert_eq!(merged.edge_step, Some(1.0));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A peak of width 0 is refused; a step of width 0 is a sharp step, warned of
/// only when a fit is to vary it, which may leave it there without errors. So
/// also in a fit of groups in turn.
#[test]
fn a_peak_fit_warns_of_a_width_of_0() {
    let mut bench = ToolBench::new("widthzero");
    let mut wrong = Vec::new();
    for shape in feffit::xasdata::process::peakfit::Shape::ALL {
        for (width, fixed) in [(0.0, true), (0.0, false), (1.5, false)] {
            let fix = if fixed {
                vec!["center", "width"]
            } else {
                vec!["center"]
            };
            let odd = json!({
                "shape": shape.name(), "name": "odd", "width": width, "fix": fix,
            });
            let refused = width == 0.0 && !shape.is_step();
            let want = width == 0.0 && !fixed && shape.is_step();
            for (of, warning) in [
                (
                    json!({"group": "cu_000", "fit": false}),
                    "warning: The width of odd is 0",
                ),
                (
                    json!({"groups": ["cu_000", "cu_001"], "emin": -5, "emax": 10}),
                    "warning: Starting values: The width of odd is 0",
                ),
            ] {
                let mut args = of;
                args["lineshapes"] = json!([{"shape": "atan", "name": "edge"}, odd]);
                let told = match bench.call("peak_fit", &args) {
                    Ok(told) | Err(told) => told,
                };
                let says = [warning, "odd: sigma must be "].map(|s| told.contains(s));
                if says != [want, refused] {
                    wrong.push(format!("{args}\n{told}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
    // The window shows what the tool answers.
    let peak = json!({"group": "cu_000", "fit": false, "lineshapes": [
        {"shape": "gaussian", "name": "odd", "width": 0},
    ]});
    let said = bench.call("peak_fit", &peak).unwrap_err();
    bench.h.run();
    bench.h.get_by_label(&said);
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// A warning of the values a fit started from says so, in the window and the
/// answer of the tool: beside the outcome it read as one of the fit.
#[test]
fn a_peak_fit_tells_its_starting_values_from_its_outcome() {
    let mut bench = ToolBench::new("startodd");
    for of in [
        json!({"group": "cu_000"}),
        json!({"groups": ["cu_000", "cu_001"]}),
    ] {
        let mut args = of;
        args["emin"] = json!(-20);
        args["emax"] = json!(30);
        args["lineshapes"] = json!([
            {"shape": "atan", "name": "edge"},
            {"shape": "erf", "name": "odd", "center": 8996, "width": 0, "fix": []},
        ]);
        let told = bench.call("peak_fit", &args).unwrap();
        let said: Vec<&str> = told
            .lines()
            .filter_map(|l| l.strip_prefix("warning: "))
            .collect();
        let start = "Starting values: The width of odd is 0, a sharp step";
        assert!(said.first().is_some_and(|w| w.starts_with(start)), "{told}");
        for w in &said[1..] {
            assert!(w.starts_with("After the fit of cu_00"), "{told}");
        }
        bench.h.run();
        for w in said {
            bench.h.get_by_label(w);
        }
    }
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// A fit warns of the values it ended at, group by group as its table tells
/// them, though every starting value was sound.
#[test]
fn a_peak_fit_warns_of_the_values_it_ended_at() {
    let mut bench = ToolBench::new("fittedodd");
    let mut wrong = Vec::new();
    let mut warned = 0;
    for shape in feffit::xasdata::process::peakfit::Shape::ALL {
        let args = json!({
            "groups": ["cu_000", "cu_001"], "emin": -20, "emax": 30, "lineshapes": [
                {"shape": "atan", "name": "edge"},
                {"shape": shape.name(), "name": "odd", "center": 9150, "width": 30, "fix": []},
            ],
        });
        let told = bench.call("peak_fit", &args).unwrap();
        for g in bench.h.state().session.groups.iter().take(2) {
            let (e0, label) = (g.e0.unwrap(), &g.label);
            let row = |start: &str| {
                let line = told.lines().find(|l| l.starts_with(&format!("{start}\t")));
                line.unwrap()
                    .split('\t')
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            };
            let column = |i: usize| {
                let name = format!("odd {}", shape.param_name(i));
                row("group").iter().position(|h| *h == name).unwrap()
            };
            // The row of a group not fitted has the reason alone.
            let far = match &row(label)[..] {
                [_, _] => false,
                cells => {
                    let center: f64 = cells[column(1)].parse().unwrap();
                    !(e0 - 30.0..=e0 + 200.0).contains(&center)
                }
            };
            let what = format!("warning: After the fit of {label}: The centroid of odd appears");
            let told_it = told.contains(&what);
            warned += usize::from(told_it);
            if told_it != far {
                wrong.push(format!("{label}:\n{told}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
    assert!(warned > 0);

    // The window shows it, and only of a value the fit was free to change.
    for (fix, n) in [(json!([]), 1), (json!(["center", "width"]), 0)] {
        let args = json!({"group": "cu_000", "emin": -20, "emax": 30, "lineshapes": [
            {"shape": "atan", "name": "edge"},
            {"shape": "atan", "name": "odd", "center": 9250, "width": 30, "fix": fix},
        ]});
        bench.call("peak_fit", &args).unwrap();
        bench.h.run();
        let shown = "After the fit of cu_000: The centroid of odd appears";
        let count = bench.h.query_all_by_label_contains(shown).count();
        assert_eq!(count, n, "{args}");
    }
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// A step sharper than the points is the same curve anywhere between two of
/// them: its center has no error, and the fit says why, of one group and of
/// several in turn.
#[test]
fn a_peak_fit_names_a_value_without_effect() {
    let mut bench = ToolBench::new("noeffect");
    let mut center = 0.0;
    for i in 0..2 {
        bench.h.state_mut().session.change(i, |g| {
            let at = g.energy.partition_point(|e| *e < 8985.0);
            center = (g.energy[at - 1] + g.energy[at]) / 2.0;
            // Past the step on both sides, where a width would fall short of it.
            let step = |e: &f64| {
                let past = 0.01 * (-(e - center).abs() / 3.0).exp();
                if *e > center { 1.0 + past } else { -past }
            };
            g.flat = Some(g.energy.iter().map(step).collect());
        });
    }
    for of in [
        json!({"group": "cu_000"}),
        json!({"groups": ["cu_000", "cu_001"]}),
    ] {
        let mut args = of;
        args["space"] = json!("flat");
        args["emin"] = json!(-15);
        args["emax"] = json!(25);
        args["lineshapes"] = json!([
            {"shape": "atan", "name": "edge", "center": center, "width": 0, "fix": []},
        ]);
        let told = bench.call("peak_fit", &args).unwrap();
        let said = "After the fit of cu_000: The center of edge changes nothing in the fit \
                    beside a value at the end of its range: it has no error.";
        assert!(told.contains(&format!("\nwarning: {said}")), "{told}");
        bench.h.run();
        bench.h.get_by_label(said);
    }
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// The starts from which a search for a Voigt went to widths below 0, where
/// it overflowed or stayed: each is fitted now, and what a value ends at that
/// the data ask past is told by name.
#[test]
fn a_peak_fit_of_a_white_line_ends_at_a_width_above_0() {
    let mut bench = ToolBench::new("voigtwidth");
    let mut ran_to_an_end = 0;
    for group in ["cu_000", "cu_002"] {
        for (emin, emax) in [(-15, 15), (-14, 16)] {
            for height in [1, 2] {
                let sum = json!({"group": group, "space": "norm", "emin": emin, "emax": emax,
                "fit": false, "lineshapes": [{
                    "shape": "voigt", "name": "white line", "center": 8980, "fix": ["center"],
                    "height": height, "width": 2, "extra": 0.5,
                }]});
                bench.call("peak_fit", &sum).unwrap();
                let told = bench.call("peak_fit", &json!({"fit": true})).unwrap();
                let value = |name: &str| -> f64 {
                    let (_, after) = told.split_once(&format!("{name} = ")).unwrap();
                    after
                        .split(['(', ' ', '\n'])
                        .next()
                        .unwrap()
                        .parse()
                        .unwrap()
                };
                let (sigma, gamma) = (value("sigma"), value("gamma"));
                assert!(sigma > 0.0 && gamma >= 0.0, "{sum}\n{told}");
                assert!(!told.contains("NaN") && !told.contains("inf"), "{told}");
                let warning = "After the fit of ";
                let ran = told.contains(warning) && told.contains(" ran to the end of its range, ");
                let ended = sigma.min(gamma) < 1e-4 || told.contains("(on its bound)");
                assert_eq!(ran, ended, "{sum}\n{told}");
                ran_to_an_end += usize::from(ran);
            }
        }
    }
    assert!(ran_to_an_end > 0);
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// The area under a difference of currents near 1e-8, and a width a peak fit
/// took to the end of its range, are told by their digits.
#[test]
fn an_area_and_the_end_of_a_range_are_told_by_their_digits() {
    use feffit::xasdata::process::difference::{DiffForm, difference, spline_area};
    let mut bench = ToolBench::new("smallvalues");
    let current = bench.dir.join("current.dat");
    std::fs::write(&current, weak_signal()).unwrap();
    bench
        .call("load_data", &json!({"paths": [current]}))
        .unwrap();
    let half = json!({
        "standard": "current", "data": "current", "form": "mu", "multiplier": 0.5,
        "xmin": -20, "xmax": 30,
    });
    let told = bench.call("difference", &half).unwrap();
    let area = told.rsplit_once(' ').unwrap().1;
    let g = bench.h.state().session.current_group().unwrap();
    let e0 = g.e0_or_find().unwrap();
    let half = difference(g, g, DiffForm::Mu, 0.5, false).unwrap();
    let under = spline_area(&half.energy, &half.diff, e0 - 20.0, e0 + 30.0).unwrap();
    assert!(
        (area.parse::<f64>().unwrap() / under - 1.0).abs() < 1e-3,
        "{under:e} in {told}"
    );
    bench.h.run();
    bench.h.get_by_label(area);

    let voigt = json!({"group": "cu_000", "space": "norm", "emin": -15, "emax": 15, "fit": false,
    "lineshapes": [{
        "shape": "voigt", "center": 8980, "fix": ["center"], "height": 1, "width": 2, "extra": 0.5,
    }]});
    bench.call("peak_fit", &voigt).unwrap();
    let told = bench.call("peak_fit", &json!({"fit": true})).unwrap();
    let word = |after: &str, end: &[char]| {
        let (_, rest) = told.split_once(after).unwrap();
        rest.split(end).next().unwrap().parse::<f64>().unwrap()
    };
    let gamma = word("gamma = ", &['(']);
    assert!((0.0..1e-4).contains(&gamma), "{told}");
    assert_eq!(word("end of its range, ", &[':']), gamma, "{told}");
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// The merge tool's word on the foils: a merge of μ(E) or norm(E) is aligned
/// by reference when its standard is, and a merge of χ(k) is not.
#[test]
fn a_merge_is_aligned_by_reference_when_its_standard_is() {
    let mut bench = ToolBench::new("foilmerge");
    bench.h.state_mut().session.change(0, |foil| {
        foil.reference = Some(feffit::xasdata::Reference {
            mu: foil.mu.clone(),
            e0: None,
            athena: None,
        });
    });
    for (standard, space, aligned) in [
        ("cu_000", "mu", true),
        ("cu_000", "norm", true),
        ("cu_000", "chi", false),
        ("cu_001", "mu", false),
    ] {
        let merge = json!({
            "space": space, "groups": ["cu_000", "cu_001"], "standard": standard,
        });
        bench.call("merge", &merge).unwrap();
        let made = bench.h.state().session.current_group().unwrap();
        let align = json!({
            "compare": "reference", "standard": "cu_000", "data": [made.label], "apply": false,
        });
        let told = bench.call("align", &align);
        assert_eq!(told.is_ok(), aligned, "{merge}: {told:?}");
    }
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// A merge of the scans checked before names those it took, as it promises.
#[test]
fn a_merge_names_the_scans_it_used() {
    let mut bench = ToolBench::new("mergenames");
    let checked = json!({ "space": "mu", "groups": ["cu_000", "cu_001"] });
    bench.call("merge", &checked).unwrap();
    let said = bench.call("merge", &json!({})).unwrap();
    assert!(said.contains("2 scans (cu_000, cu_001)"), "{said}");
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// A call that keeps the groups checked before names those its own spectrum
/// leaves out, whether enough are left or not.
#[test]
fn a_call_names_the_checked_groups_it_leaves_out() {
    let mut bench = ToolBench::new("leftout");
    let xanes = json!({ "to": "xanes", "groups": ["cu_002"] });
    bench.call("data_type", &xanes).unwrap();
    let all = json!({ "space": "mu", "groups": ["cu_000", "cu_001", "cu_002"] });
    let said = bench.call("merge", &all).unwrap();
    assert!(
        said.contains("3 scans") && !said.contains("without"),
        "{said}"
    );
    let said = bench.call("merge", &json!({ "space": "chi" })).unwrap();
    assert!(said.contains("2 scans (cu_000, cu_001)"), "{said}");
    assert!(said.ends_with("; without χ(k): cu_002"), "{said}");
    let few = json!({ "space": "mu", "groups": ["cu_000", "cu_002"] });
    bench.call("merge", &few).unwrap();
    let said = bench.call("merge", &json!({ "space": "chi" })).unwrap_err();
    assert!(said.ends_with("; without χ(k): cu_002"), "{said}");

    for i in [0, 1] {
        bench.h.state_mut().session.change(i, |g| {
            g.reference = Some(feffit::xasdata::Reference {
                mu: g.mu.clone(),
                e0: None,
                athena: None,
            });
        });
    }
    let align = |data: serde_json::Value| json!({ "compare": "mu", "standard": "cu_000", "data": data, "apply": false });
    let by_foil = json!({ "compare": "reference", "apply": false });
    let both = align(json!(["cu_000", "cu_001", "cu_002"]));
    let said = bench.call("align", &both).unwrap();
    assert!(!said.contains("without"), "{said}");
    let said = bench.call("align", &by_foil).unwrap();
    assert!(said.starts_with("cu_001: shift "), "{said}");
    assert!(said.ends_with("; without reference foil: cu_002"), "{said}");
    bench.call("align", &align(json!(["cu_002"]))).unwrap();
    let said = bench.call("align", &by_foil).unwrap_err();
    let none = "pick the data to align; without reference foil: cu_002";
    assert_eq!(said, none);
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// A merge of scans of which one has a dead point is made, without that point,
/// and says so in the tool's answer and in the window.
#[test]
fn a_merge_names_the_points_it_leaves_out() {
    let mut bench = ToolBench::new("deadpoint");
    let dead = |bench: &ToolBench, name: &str, from: f64, to: f64| {
        let kill = |l: &str| match l.split_whitespace().next().map(str::parse::<f64>) {
            Some(Ok(e)) if (from..to).contains(&e) => format!("{e} inf\n"),
            _ => format!("{l}\n"),
        };
        let scan = std::fs::read_to_string(bench.dir.join("cu.001")).unwrap();
        let path = bench.dir.join(name);
        std::fs::write(&path, scan.lines().map(kill).collect::<String>()).unwrap();
        path
    };
    let files = [
        dead(&bench, "one.000", 9100.0, 9101.9),
        dead(&bench, "many.000", 9100.0, 9140.0),
    ];
    let said = bench.call("load_data", &json!({"paths": files}));
    assert!(said.unwrap_err().contains("must be a finite number"));
    let one = "1 point left out, at 9101.8 eV, with no number in: one_000";
    let many = "17 points left out, between 9101.8 eV and 9138.8 eV, with no number in: many_000";
    for (groups, line) in [
        (["cu_000", "one_000"], one),
        (["one_000", "cu_000"], one),
        (["cu_000", "many_000"], many),
    ] {
        for space in ["mu", "norm"] {
            let merge = json!({"space": space, "groups": groups, "standard": groups[0]});
            let said = bench.call("merge", &merge).unwrap();
            assert!(said.contains(line), "{said}");
            bench.h.run();
            bench.h.get_by_label(line);
            let made = bench.h.state().session.groups.last().unwrap();
            assert!(made.chi.is_some(), "{said}");
        }
    }
    let merge = json!({"space": "mu", "groups": ["cu_000", "cu_001"], "standard": "cu_000"});
    let said = bench.call("merge", &merge).unwrap();
    assert!(!said.contains("left out"), "{said}");
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// A foil whose detector read nothing cannot be normalized: the merge says
/// whose it is without, in the tool's answer and in the window.
#[test]
fn a_merge_names_the_foils_it_leaves_out() {
    let mut bench = ToolBench::new("deadfoil");
    let foil = |bench: &mut ToolBench, i: usize, dead: bool| {
        bench.h.state_mut().session.change(i, |g| {
            let dead_mu = vec![f64::INFINITY; g.mu.len()];
            let mu = if dead { dead_mu } else { g.mu.clone() };
            g.reference = Some(feffit::xasdata::Reference {
                mu,
                e0: None,
                athena: None,
            });
        });
    };
    for (dead, left_out) in [
        ([false, false], None),
        ([false, true], Some("without the foil of: cu_001")),
        ([true, true], Some("without the foil of: cu_000, cu_001")),
    ] {
        foil(&mut bench, 0, dead[0]);
        foil(&mut bench, 1, dead[1]);
        let merge = json!({
            "space": "norm", "groups": ["cu_000", "cu_001"], "standard": "cu_000",
        });
        let said = bench.call("merge", &merge).unwrap();
        bench.h.run();
        let shown = bench.h.query_by_label_contains("without the foil of");
        assert_eq!(shown.is_some(), left_out.is_some(), "{dead:?}");
        match left_out {
            Some(line) => {
                assert!(said.contains(line), "{said}");
                bench.h.get_by_label(line);
            }
            None => assert!(!said.contains("foil"), "{said}"),
        }
    }
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// Foils measured over different energies make none together: the merge says it
/// has no foil and why, in the tool's answer and in the window.
#[test]
fn a_merge_says_why_it_has_no_foil() {
    let mut bench = ToolBench::new("nofoil");
    let half = bench.h.state().session.groups[0].mu.len() / 2;
    for apart in [false, true] {
        for i in 0..2 {
            bench.h.state_mut().session.change(i, |g| {
                let mut mu = g.mu.clone();
                match i {
                    _ if !apart => {}
                    0 => mu[half..].fill(f64::NAN),
                    _ => mu[..half].fill(f64::NAN),
                }
                let (e0, athena) = (Some(8979.0), None);
                g.reference = Some(feffit::xasdata::Reference { mu, e0, athena });
            });
        }
        let merge = json!({"space": "mu", "groups": ["cu_000", "cu_001"], "standard": "cu_000"});
        let said = bench.call("merge", &merge).unwrap();
        bench.h.run();
        let made = bench.h.state().session.groups.iter().last().unwrap();
        assert_eq!(made.reference.is_none(), apart);
        let line = "no reference foil: the part of the range where every reference foil has a \
                    number holds fewer than 16 points";
        assert_eq!(said.contains(line), apart, "{said}");
        let shown = bench.h.query_by_label(line);
        assert_eq!(shown.is_some(), apart);
    }
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// A foil whose E0 is set outside its data is normalized at the one found on it:
/// the merge says whose and where, in the tool's answer and in the window.
#[test]
fn a_merge_tells_the_e0_a_foil_was_not_normalized_at() {
    let mut bench = ToolBench::new("foile0");
    let mut found = 0.0;
    for (i, e0) in [None, Some(100.0)].into_iter().enumerate() {
        bench.h.state_mut().session.change(i, |g| {
            found = feffit::xasproc::find_e0(&g.energy, &g.mu).unwrap();
            g.reference = Some(feffit::xasdata::Reference {
                mu: g.mu.clone(),
                e0,
                athena: None,
            });
        });
    }
    for (space, weight, told) in [
        ("norm", "importance", true),
        ("mu", "edge_step", true),
        ("mu", "importance", false),
    ] {
        let merge = json!({
            "space": space, "weight": weight,
            "groups": ["cu_000", "cu_001"], "standard": "cu_000",
        });
        let said = bench.call("merge", &merge).unwrap();
        bench.h.run();
        assert_eq!(said.contains("the foil of"), told, "{said}");
        let shown = bench.h.query_by_label_contains("the foil of");
        assert_eq!(shown.is_some(), told, "{space} by {weight}");
        if let Some(line) = shown {
            let line = line.accesskit_node().value().unwrap();
            assert!(line.starts_with("the foil of cu_001: E0 100"), "{line}");
            let used = format!("computed at {found:.2} eV");
            assert!(line.contains(&used), "{line}");
            assert!(said.contains(&line), "{said}");
        }
    }
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// The cluster window takes no longer over a potential that is numbered high.
#[test]
fn a_cluster_is_shown_whatever_its_potentials_are_numbered() {
    use std::time::{Duration, Instant};
    let window = std::thread::spawn(|| {
        let mut h = harness();
        let app = h.state_mut();
        app.feff_inp = format!(
            " POTENTIALS\n 0 29 Cu\n {max} 8 O\n 7 29 Cu\n\n ATOMS\n\
             0 0 0 0 Cu 0\n 1.9 0 0 {max} O 1.9\n -1.9 0 0 {max} O 1.9\n 0 2.5 0 7 Cu 2.5\n",
            max = usize::MAX
        );
        app.plot_sites.open = true;
        h.run();
        let shown = |label: &str| h.query_by_label_contains(label).is_some();
        let max = format!("{}", usize::MAX);
        (shown("4 atoms"), shown(&max))
    });
    let start = Instant::now();
    while !window.is_finished() {
        assert!(start.elapsed() < Duration::from_secs(60), "not shown yet");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(window.join().unwrap(), (true, true));
}

/// A merge or a self-absorption correction of XANES groups is XANES too.
#[test]
fn groups_made_from_xanes_groups_are_xanes() {
    use crate::mcp::{DataTypeArgs, MergeArgs, SelfAbsArgs};
    use feffit::xasdata::DataType;
    let dir = folder(
        "xanesmade",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let r = app.data_type.apply_mcp(
        &app.session.groups,
        app.session.current,
        &[],
        &fallback,
        &DataTypeArgs {
            to: "xanes".into(),
            groups: None,
            scope: Some("all".into()),
        },
    );
    assert_eq!(
        app.apply_group_tool(r).unwrap(),
        "2 group(s) changed to XANES"
    );
    let r = app.merge.apply_mcp(
        &app.session.groups,
        &fallback,
        &MergeArgs {
            space: Some("mu".into()),
            weight: None,
            groups: Some(vec!["cu".into(), "low".into()]),
            standard: None,
        },
    );
    app.apply_group_tool(r).unwrap();
    let merged = app.session.current_group().unwrap();
    assert_eq!(merged.data_type, DataType::Xanes);
    assert!(merged.norm.is_some() && merged.chi.is_none());
    let r = app.selfabs.apply_mcp(
        &app.session.groups,
        &fallback,
        &SelfAbsArgs {
            algorithm: Some("fluo".into()),
            group: Some("cu".into()),
            formula: Some("CuO".into()),
            absorber: None,
            edge: None,
            angle_in: None,
            angle_out: None,
            density: None,
            thickness: None,
            make_group: Some(true),
        },
    );
    app.apply_group_tool(r).unwrap();
    let sa = app.session.current_group().unwrap();
    assert_eq!(sa.label, "SA cu");
    assert_eq!(sa.data_type, DataType::Xanes);
    assert!(sa.norm.is_some() && sa.chi.is_none());

    // A group normalized already has no normalization range found here;
    // Fluo takes larch's.
    let r = app.data_type.apply_mcp(
        &app.session.groups,
        app.session.current,
        &[],
        &fallback,
        &DataTypeArgs {
            to: "norm".into(),
            groups: Some(vec!["low".into()]),
            scope: None,
        },
    );
    app.apply_group_tool(r).unwrap();
    let low = &app.session.groups[1];
    assert!(low.normalized && low.norm1.is_none());
    let r = app.selfabs.apply_mcp(
        &app.session.groups,
        &fallback,
        &SelfAbsArgs {
            algorithm: Some("fluo".into()),
            group: Some("low".into()),
            formula: Some("CuO".into()),
            absorber: None,
            edge: None,
            angle_in: None,
            angle_out: None,
            density: None,
            thickness: None,
            make_group: None,
        },
    );
    let msg = app.apply_group_tool(r).unwrap();
    assert!(
        msg.starts_with("Fluo on Cu K of CuO: largest corrected value"),
        "{msg}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// Tools ▸ Set E0 sets E0 as Athena does and computes the group again with
/// it, and the Autobk fields show it.
#[test]
fn the_set_e0_window_sets_e0_as_athena_does() {
    use feffit::xasdata::process::e0::{E0Method, e0_by};
    let dir = folder("sete0", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let before = h.state().session.groups[0].clone();
    let fallback = h.state().reduction.reduce_params();
    let want = e0_by(
        &before,
        E0Method::Fraction(0.5),
        &before.settings(&fallback),
    )
    .unwrap()
    .e0;
    h.state_mut().set_e0.open = true;
    h.run();
    click(&mut h, "a fraction of the edge step");
    click(&mut h, "Set");
    let g = &h.state().session.groups[0];
    assert_eq!(g.e0, Some(want));
    assert_eq!(g.reduced_with.as_ref().unwrap().pre.e0, Some(want));
    assert!(g.chi.is_some() && g.chi != before.chi);
    h.get_by_label(&format!(
        "E0 of 1 group(s) set to a fraction of the edge step: cu {want:.2} eV"
    ));
    h.run();
    let r = &h.state().reduction;
    assert_eq!((r.e0_auto, r.e0), (false, want));

    click(&mut h, "the tabulated value");
    h.get_by_label_contains("→ Cu K 8979.00 eV");
    click(&mut h, "Set");
    assert_eq!(h.state().session.groups[0].e0, Some(8979.0));
    std::fs::remove_dir_all(dir).unwrap();
}

/// An E0 at a fraction of the edge step that the last normalization still moved
/// is told of with its group, in the window and in the reply.
#[test]
fn an_e0_that_did_not_settle_is_told() {
    use crate::mcp::McpRequest;
    use feffit::xasdata::{ReduceParams, Stages, XasGroup};
    use output_files::ask;
    let mut h = harness();
    for (label, wave) in [("even", 0.0), ("wavy", 1.0)] {
        let x = (-13..27).map(|j| 5.0 * f64::from(j));
        let mu = |x: f64| 1.0 / (1.0 + (1.15 - x).exp()) + wave * (x / 50.0).sin();
        let mu = x.clone().map(|x| (mu(x) * 1e3).round() / 1e3).collect();
        let mut g = XasGroup::from_mu(label, x.map(|x| 9000.0 + x).collect(), mu);
        Stages::Normalize
            .run(&mut g, &ReduceParams::default())
            .unwrap();
        h.state_mut().session.add_group(g);
    }
    let args = serde_json::json!({"method": "fraction", "scope": "all"});
    let args = serde_json::from_value(args).unwrap();
    let said = ask(&mut h, |reply| McpRequest::SetE0 { args, reply }).unwrap();
    h.run();
    let note = "; wavy: the E0 at that fraction of the edge step did not settle in \
                5 normalizations: the last moved it by 0.12 eV";
    assert_eq!(said.matches("did not settle").count(), 1, "{said}");
    assert!(said.contains(note), "{said}");
    h.get_by_label_contains(note);
}

/// A right-click on the Autobk tab's Eo sets the current group's E0, as
/// Athena's E0 menu does.
#[test]
fn the_e0_menu_sets_the_current_groups_e0() {
    let dir = folder("e0menu", &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    h.state_mut().tab = Tab::Autobk;
    h.run();
    let current = h.state().session.current.unwrap();
    let other = h.state().session.groups[1 - current].clone();
    h.get_by_label("Eo").click_secondary();
    h.run();
    click(&mut h, "Set E0 to the tabulated value");
    let app = h.state();
    assert_eq!(app.session.groups[current].e0, Some(8979.0));
    assert_eq!(app.session.groups[1 - current].e0, other.e0);
    assert!(
        app.status
            .line()
            .contains("E0 of 1 group(s) set to the tabulated value")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// MCP `set_e0` sets the E0 of the groups of a scope, or of those named, and
/// names what it cannot do.
#[test]
fn mcp_sets_e0_of_groups() {
    use crate::mcp::SetE0Args;
    let dir = folder("mcpe0", &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let args = |method: &str, groups: Option<Vec<&str>>, scope: Option<&str>| SetE0Args {
        method: method.into(),
        fraction: None,
        groups: groups.map(|g| g.into_iter().map(Into::into).collect()),
        scope: scope.map(Into::into),
    };
    let r = app.set_e0.apply_mcp(
        &app.session.groups,
        app.session.current,
        &[],
        &fallback,
        &args("zero_crossing", None, Some("all")),
    );
    let msg = app.apply_group_tool(r).unwrap();
    assert!(
        msg.starts_with("E0 of 2 group(s) set to the zero crossing of the second derivative: cu "),
        "{msg}"
    );
    let low = app
        .session
        .groups
        .iter()
        .position(|g| g.label == "low")
        .unwrap();
    let cu = 1 - low;
    let (e_cu, e_low) = (
        app.session.groups[cu].e0.unwrap(),
        app.session.groups[low].e0.unwrap(),
    );
    assert!(((e_cu - e_low) - 2.0).abs() < 1e-6, "{e_cu} {e_low}");

    let r = app.set_e0.apply_mcp(
        &app.session.groups,
        app.session.current,
        &[],
        &fallback,
        &args("white_line", Some(vec!["low"]), None),
    );
    app.apply_group_tool(r).unwrap();
    assert_eq!(app.session.groups[cu].e0, Some(e_cu));
    assert!(app.session.groups[low].e0.unwrap() > e_low);

    let bad = app.set_e0.apply_mcp(
        &app.session.groups,
        app.session.current,
        &[],
        &fallback,
        &args("peak", None, None),
    );
    assert!(bad.unwrap_err().starts_with("unknown method \"peak\""));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A scan whose energies are a clock's nanoseconds has no white line, which
/// Set E0 and Group values say of that group alone.
#[test]
fn a_scan_against_the_clock_is_refused_its_white_line_alone() {
    use crate::mcp::{DataTypeArgs, GroupValuesArgs, SetE0Args};
    let row = |i: usize, energy: f64| {
        let e = 8779.0 + 2.0 * i as f64;
        let mu = 0.5 + 1.0 / (1.0 + (-(e - 8979.0)).exp());
        let line = 0.6 * (-((e - 8985.0) / 3.0).powi(2)).exp();
        format!("{energy} {}\n", mu + line)
    };
    let energies = |of: fn(usize) -> f64| -> String {
        let rows = (0..400).map(|i| row(i, of(i)));
        std::iter::once("# energy mu\n".to_owned())
            .chain(rows)
            .collect()
    };
    let clock = energies(|i| 1.76e18 + 1e9 * i as f64);
    let good = energies(|i| 8779.0 + 2.0 * i as f64);
    let dir = folder("clock", &[("clock.dat", &clock), ("good.dat", &good)]);
    let mut h = harness();
    load(&mut h, &[dir.join("clock.dat"), dir.join("good.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let xanes = DataTypeArgs {
        to: "xanes".into(),
        groups: Some(vec!["clock".into()]),
        scope: None,
    };
    let r = app
        .data_type
        .apply_mcp(&app.session.groups, None, &[], &fallback, &xanes);
    app.apply_group_tool(r).unwrap();
    app.session.current = Some(0);
    app.recompute_reduction(0);
    let why = "more than 2097152 points in the 0.02 eV grid about the white line: \
               the energies lie too far apart or the step is too small";

    let checked = app.session.checked();
    let a = GroupValuesArgs {
        groups: Some("all".into()),
        plot: None,
        save: None,
    };
    let text = app
        .group_values
        .apply_mcp(&app.session.groups, &checked, &a)
        .unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[2].ends_with("\tnan"), "{}", lines[2]);
    assert!(lines[3].ends_with("\t8985.000"), "{}", lines[3]);
    assert_eq!(
        lines[6..],
        [format!("# no white line for group 0: 'clock': {why}")]
    );

    let r = app.set_e0.apply_mcp(
        &app.session.groups,
        app.session.current,
        &[],
        &fallback,
        &SetE0Args {
            method: "white_line".into(),
            fraction: None,
            groups: None,
            scope: Some("all".into()),
        },
    );
    let said = app.apply_group_tool(r).unwrap();
    assert!(
        said.starts_with(
            "E0 of 1 group(s) set to the peak of the white line: good 8985.00 eV; not set: clock: "
        ),
        "{said}"
    );
    assert!(said.contains(why), "{said}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A preview refused is made again once its group changes.
#[test]
fn a_rebin_refused_is_tried_again_on_a_change() {
    let dir = folder("rebinagain", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    h.state_mut().rebin.open = true;
    h.run();
    h.get_by_label_contains("points (3-point box)");
    let app = h.state_mut();
    let good = app.session.groups[0].clone();
    let mut bad = good.clone();
    bad.energy[1] = bad.energy[0];
    app.apply_group_changes(vec![GroupChange::Replace(0, bad)]);
    h.run();
    assert!(h.query_by_label_contains("points (3-point box)").is_none());
    h.get_by_label_contains("cu: ");
    h.state_mut()
        .apply_group_changes(vec![GroupChange::Replace(0, good)]);
    h.run();
    h.get_by_label_contains("points (3-point box)");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Rebin makes a group on Athena's grid, computed with its source's settings;
/// several groups are rebinned each.
#[test]
fn rebin_makes_groups_on_athenas_grid() {
    use crate::mcp::RebinArgs;
    let dir = folder("rebin", &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    let n = h.state().session.groups[0].energy.len();
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let none = RebinArgs {
        group: None,
        groups: None,
        emin: None,
        emax: None,
        pre: None,
        xanes: None,
        exafs: None,
        make_group: None,
    };
    let r = app.rebin.apply_mcp(&app.session.groups, &fallback, &none);
    let msg = app.apply_group_tool(r).unwrap();
    assert!(
        msg.starts_with(&format!("cu: from {n} points to ")),
        "{msg}"
    );
    let several = RebinArgs {
        groups: Some(vec!["cu".into(), "low".into()]),
        ..none
    };
    let e = app
        .rebin
        .apply_mcp(&app.session.groups, &fallback, &several);
    assert_eq!(
        e.unwrap_err(),
        "groups are each made a rebinned group: give make_group"
    );
    h.state_mut().rebin.open = true;
    h.run();
    click(&mut h, "Make rebinned group");
    let app = h.state();
    let made = app.session.current_group().unwrap();
    assert_eq!(made.label, "cu rebinned");
    assert!(made.energy.len() < n && made.chi.is_some());
    let cu_e0 = app.session.groups[0].e0.unwrap();
    assert!((made.e0.unwrap() - cu_e0).abs() < 1.0, "{:?}", made.e0);

    let app = h.state_mut();
    let args = |group: Option<&str>, groups: Option<Vec<&str>>| RebinArgs {
        group: group.map(Into::into),
        groups: groups.map(|g| g.into_iter().map(Into::into).collect()),
        emin: None,
        emax: None,
        pre: None,
        xanes: Some(1.0.into()),
        exafs: None,
        make_group: Some(true),
    };
    let r = app.rebin.apply_mcp(
        &app.session.groups,
        &fallback,
        &args(None, Some(vec!["cu", "low"])),
    );
    let msg = app.apply_group_tool(r).unwrap();
    assert!(msg.contains("made 2 rebinned group(s)"), "{msg}");
    assert_eq!(
        labels(&h)[3..],
        ["cu rebinned [2]".to_owned(), "low rebinned".to_owned()]
    );
    let len = |i: usize| h.state().session.groups[i].energy.len();
    assert!(len(3) < len(2), "a coarser XANES grid");
    let app = h.state_mut();
    let r = app.rebin.apply_mcp(
        &app.session.groups,
        &fallback,
        &args(Some("cu"), Some(vec!["low"])),
    );
    assert_eq!(r.unwrap_err(), "give group or groups, not both");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Over MCP as by "Rebin N checked", each group that can be rebinned is
/// made and the rest are named, the first among them too.
#[test]
fn a_rebin_of_several_groups_makes_those_it_can() {
    use crate::mcp::RebinArgs;
    let dir = folder("rebin_some", &[("cu.dat", CU_XMU), ("short5.dat", SHORT)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("short5.dat")]);
    let fallback = h.state().reduction.reduce_params();
    let app = h.state_mut();
    let r = app.rebin.apply_mcp(
        &app.session.groups,
        &fallback,
        &RebinArgs {
            group: None,
            groups: Some(vec!["short5".into(), "cu".into()]),
            emin: None,
            emax: None,
            pre: None,
            xanes: None,
            exafs: None,
            make_group: Some(true),
        },
    );
    let msg = app.apply_group_tool(r).unwrap();
    assert!(msg.contains("not rebinned: short5: "), "{msg}");
    assert_eq!(labels(&h)[2..], ["cu rebinned".to_owned()]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A lineshape switched to Pearson7 starts its exponent where a new one
/// does, not at the last shape's 4th parameter.
#[test]
fn a_switched_lineshape_starts_its_fourth_parameter() {
    let dir = folder("peak_switch", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    h.state_mut().peak_fit.open = true;
    h.run();
    click(&mut h, "Add peak");
    click(&mut h, "Function");
    click(&mut h, "Pearson7");
    click(&mut h, "Plot sum");
    h.get_by_label_contains("exponent = 1.500");
    std::fs::remove_dir_all(dir).unwrap();
}

/// What the peak fit said of its spectrum and range goes once they are
/// changed; a sequence stays and says which they were.
#[test]
fn a_peak_fit_speaks_of_its_own_region() {
    let dir = folder("peak_region", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let fit = |h: &mut Harness<'static, XafsViewApp>, mut args: serde_json::Value| {
        args["lineshapes"] = serde_json::json!([{ "shape": "atan" }]);
        let app = h.state_mut();
        let args = serde_json::from_value(args).unwrap();
        let r = app.peak_fit.apply_mcp(&app.session.groups, &args);
        h.run();
        r
    };
    let far = "The lower bound of the fit is very far from E0";
    fit(
        &mut h,
        serde_json::json!({ "space": "flat", "emin": -250.0 }),
    )
    .unwrap();
    h.get_by_label(far);
    click(&mut h, "normalized");
    h.run();
    assert!(h.query_by_label(far).is_none());

    let empty = serde_json::json!({ "space": "flat", "emin": 6000.0, "emax": 6100.0 });
    let e = fit(&mut h, empty).unwrap_err();
    h.get_by_label(&e);
    click(&mut h, "normalized");
    h.run();
    assert!(h.query_by_label(&e).is_none(), "{e}");

    let all = serde_json::json!({
        "groups": ["cu"], "space": "flat", "emin": -20.0, "emax": 20.0,
    });
    fit(&mut h, all).unwrap();
    click(&mut h, "normalized");
    h.run();
    h.get_by_label("Fit 1 of 1 group(s) in turn, flattened μ(E), -20…20 eV from E0");
    std::fs::remove_dir_all(dir).unwrap();
}

/// What a peak fit warned of, and why it failed, is said only of the
/// lineshapes it was run with; what it fitted stays, its values in its report.
#[test]
fn what_a_peak_fit_said_goes_with_a_change_of_its_lineshapes() {
    type App = Harness<'static, XafsViewApp>;
    type Edit = fn(&mut App);
    // A mouse reaches only what is scrolled into view.
    fn press(h: &mut App, label: &str) {
        h.query_all_by_label(label)
            .next()
            .unwrap()
            .click_accesskit();
        h.run();
    }
    let edits: [(&str, Edit); 6] = [
        ("a value", |h| {
            let height = (egui::accesskit::Role::SpinButton, "height");
            h.get_by_role_and_label(height.0, height.1)
                .click_accesskit();
            h.run();
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.get_by_role_and_label(height.0, height.1)
                .type_text("1.25");
            h.key_press(egui::Key::Enter);
        }),
        ("fix", |h| press(h, "fix")),
        ("exclude", |h| press(h, "exclude")),
        ("the function", |h| {
            let list = egui::accesskit::Role::ComboBox;
            h.get_by_role_and_label(list, "Function").click_accesskit();
            h.run();
            press(h, "Error function");
        }),
        ("a lineshape more", |h| press(h, "Add step")),
        ("a lineshape less", |h| press(h, "Remove")),
    ];
    let files = [("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))];
    let dir = folder("peaksaid", &files);
    let mut h = harness();
    load(&mut h, &files.map(|(name, _)| dir.join(name)));
    let empty = "cu: the fit range emin to emax holds fewer than 2 points";
    let far = "The lower bound of the fit is very far from E0";
    let mut stale = Vec::new();
    for (run, said, kept) in [
        (
            json!({"group": "cu", "emin": 6000, "emax": 6100}),
            empty,
            None,
        ),
        (
            json!({"groups": ["cu", "low"], "emin": 6000, "emax": 6100}),
            empty,
            Some("Fit 0 of 2 group(s) in turn"),
        ),
        (
            json!({"group": "cu", "emin": -250}),
            far,
            Some("Performed peak fitting on cu"),
        ),
        (
            json!({"groups": ["cu", "low"], "emin": -250}),
            far,
            Some("Fit 2 of 2 group(s) in turn"),
        ),
        (
            json!({"group": "cu", "emin": -250, "fit": false}),
            far,
            Some("Summed 1 lineshapes on cu"),
        ),
    ] {
        let edits = if kept.is_none() {
            &edits[..]
        } else {
            &edits[..1]
        };
        for (what, edit) in edits {
            let mut args = run.clone();
            args["lineshapes"] = json!([{"shape": "atan", "name": "edge"}]);
            let app = h.state_mut();
            let given = serde_json::from_value(args.clone()).unwrap();
            let _ = app.peak_fit.apply_mcp(&app.session.groups, &given);
            h.run();
            let there = |h: &App, text: &str| h.query_all_by_label_contains(text).count() > 0;
            assert!(there(&h, said), "{args}");
            edit(&mut h);
            h.run();
            if there(&h, said) {
                stale.push(format!("{what}: {args}"));
            }
            if let Some(kept) = kept {
                assert!(there(&h, kept), "{what}: {args}");
            }
        }
    }
    assert!(stale.is_empty(), "{}", stale.join("\n"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn peak_fit_fits_steps_and_peaks_as_athena_does() {
    use crate::mcp::{LineshapeArg, PeakFitArgs};
    let dir = folder(
        "peak_fit",
        &[("cu.dat", CU_XMU), ("low.dat", &shifted(-2.0))],
    );
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat"), dir.join("low.dat")]);
    h.state_mut().peak_fit.open = true;
    h.run();
    click(&mut h, "Add step");
    click(&mut h, "Add peak");
    click(&mut h, "Fit");
    h.get_by_label("Performed peak fitting on cu using 2 lineshapes and 4 variables");
    h.get_by_label_contains("R-factor =");
    click(&mut h, "Plot sum");
    h.get_by_label("Summed 2 lineshapes on cu");
    // A sum of the flattened spectrum is not shown as one of the normalized.
    click(&mut h, "normalized");
    h.run();
    assert!(h.query_by_label_contains("R-factor =").is_none());
    click(&mut h, "flattened");
    // Nor a fit over a range other than the one the fields give.
    click(&mut h, "Fit");
    h.get_by_label_contains("R-factor =");
    let spin = egui::accesskit::Role::SpinButton;
    h.get_by_role_and_label(spin, "Fit range to").click();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.key_press(egui::Key::Backspace);
    h.get_by_role_and_label(spin, "Fit range to")
        .type_text("40");
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(h.query_by_label_contains("R-factor =").is_none());

    let args = || PeakFitArgs {
        group: None,
        groups: None,
        space: None,
        emin: None,
        emax: None,
        lineshapes: None,
        fit: None,
        save: None,
    };
    let shape = |shape: &str| LineshapeArg {
        shape: shape.into(),
        name: None,
        height: None,
        center: None,
        width: None,
        extra: None,
        fix: None,
        exclude: None,
    };
    let app = h.state_mut();
    let e0 = app.session.groups[0].e0.unwrap();
    let core = xraydb::XrayDb::new().core_width("Cu", Some("K")).unwrap()["K"];
    let sum = app
        .peak_fit
        .apply_mcp(
            &app.session.groups,
            &PeakFitArgs {
                lineshapes: Some(vec![shape("atan")]),
                fit: Some(false),
                ..args()
            },
        )
        .unwrap();
    assert!(
        sum.contains(&format!("center = {e0:.2}(fixed) width = {core:.3}\n")),
        "a step starts at E0, fixed, as wide as the core hole: {sum}"
    );

    let saved = dir.join("cu.peak");
    let fit = app
        .peak_fit
        .apply_mcp(
            &app.session.groups,
            &PeakFitArgs {
                group: Some("cu".into()),
                emin: Some((-250.0).into()),
                lineshapes: Some(vec![
                    LineshapeArg {
                        name: Some("edge".into()),
                        fix: Some(vec![]),
                        ..shape("erf")
                    },
                    LineshapeArg {
                        center: Some((e0 + 5.0).into()),
                        fix: Some(vec!["center".into(), "extra".into()]),
                        ..shape("pvoigt")
                    },
                    LineshapeArg {
                        exclude: Some(true),
                        ..shape("lorentzian")
                    },
                ]),
                save: Some(saved.display().to_string().into()),
                ..args()
            },
        )
        .unwrap();
    assert!(
        fit.starts_with("Performed peak fitting on cu using 2 lineshapes and 5 variables"),
        "{fit}"
    );
    assert!(fit.contains("warning: The lower bound of the fit is very far from E0"));
    assert!(fit.contains("fraction = 0.500(fixed)"), "{fit}");
    let text = std::fs::read_to_string(&saved).unwrap();
    assert!(
        text.starts_with("# peak fit of cu\n# R-factor = "),
        "{text}"
    );
    assert!(text.contains("\n# energy data fit residual edge pseudo-voigt_"));
    // The rows keep the fitted values: their sum is the fit.
    let again = app
        .peak_fit
        .apply_mcp(
            &app.session.groups,
            &PeakFitArgs {
                fit: Some(false),
                ..args()
            },
        )
        .unwrap();
    let rfactor = |s: &str| {
        s.lines()
            .find(|l| l.starts_with("R-factor"))
            .unwrap()
            .to_owned()
    };
    assert_eq!(rfactor(&again), rfactor(&fit));
    let norm = app
        .peak_fit
        .apply_mcp(
            &app.session.groups,
            &PeakFitArgs {
                space: Some("norm".into()),
                fit: Some(false),
                ..args()
            },
        )
        .unwrap();
    assert_ne!(rfactor(&norm), rfactor(&again), "fit to norm(E), not flat");

    let seq = app
        .peak_fit
        .apply_mcp(
            &app.session.groups,
            &PeakFitArgs {
                groups: Some(vec!["cu".into(), "low".into()]),
                space: Some("flat".into()),
                ..args()
            },
        )
        .unwrap();
    let lines: Vec<&str> = seq.lines().collect();
    let head = "Fit 2 of 2 group(s) in turn, flattened μ(E), -250…40 eV from E0";
    assert_eq!(lines[0], head, "{seq}");
    assert!(lines[1].starts_with("group\tR-factor\treduced chi-square\tedge height"));
    assert!(
        lines[2].starts_with("cu\t") && lines[3].starts_with("low\t"),
        "{seq}"
    );

    // A fit of one group leaves no sequence's table beside it.
    h.run();
    h.get_by_label("Checked groups");
    click(&mut h, "Plot sum");
    assert!(h.query_by_label("Checked groups").is_none());

    // Reset, on the last group fitted: each height the data at its centre,
    // a peak 0.5 eV wide, the 4th parameter free at 0.5.
    h.run();
    click(&mut h, "Reset");
    let app = h.state_mut();
    let low = &app.session.groups[1];
    let at = feffit::xasproc::mathutils::interp_linear(
        &[e0 + 5.0],
        &low.energy,
        low.flat.as_ref().unwrap(),
    )[0];
    let reset = app
        .peak_fit
        .apply_mcp(
            &app.session.groups,
            &PeakFitArgs {
                fit: Some(false),
                ..args()
            },
        )
        .unwrap();
    let want = format!(
        "height = {at:.3} e0 = {:.2}(fixed) sigma = 0.500 fraction = 0.500\n",
        e0 + 5.0
    );
    assert!(reset.contains(&want), "{want}: {reset}");

    let app = h.state_mut();
    let odd = app
        .peak_fit
        .apply_mcp(
            &app.session.groups,
            &PeakFitArgs {
                lineshapes: Some(vec![
                    LineshapeArg {
                        center: Some((e0 + 250.0).into()),
                        ..shape("gaussian")
                    },
                    LineshapeArg {
                        center: Some((e0 - 40.0).into()),
                        ..shape("pearson7")
                    },
                ]),
                fit: Some(false),
                ..args()
            },
        )
        .unwrap();
    for w in [
        "well above the XANES data range",
        "well below the XANES data range",
        "exponent = 1.500",
    ] {
        assert!(odd.contains(w), "{w}: {odd}");
    }

    for (bad, want) in [
        (
            PeakFitArgs {
                lineshapes: Some(vec![shape("box")]),
                ..args()
            },
            "no lineshape \"box\"; lineshapes: atan, erf, logistic,",
        ),
        (
            PeakFitArgs {
                lineshapes: Some(vec![LineshapeArg {
                    name: Some("odd".into()),
                    width: Some((-1.0).into()),
                    ..shape("gaussian")
                }]),
                ..args()
            },
            "low: odd: sigma must be above 0",
        ),
        (
            PeakFitArgs {
                group: Some("cu".into()),
                groups: Some(vec!["low".into()]),
                ..args()
            },
            "give group or groups, not both",
        ),
        (
            PeakFitArgs {
                groups: Some(vec!["low".into()]),
                fit: Some(false),
                ..args()
            },
            "groups are fitted in turn: leave fit out",
        ),
    ] {
        let e = app
            .peak_fit
            .apply_mcp(&app.session.groups, &bad)
            .unwrap_err();
        assert!(e.starts_with(want), "{e}");
    }

    // A sequence saves its last fit, and says which that is.
    let file = dir.join("last.peak");
    let r = app
        .peak_fit
        .apply_mcp(
            &app.session.groups,
            &PeakFitArgs {
                groups: Some(vec!["cu".into(), "low".into()]),
                emin: Some((-20.0).into()),
                emax: Some(20.0.into()),
                lineshapes: Some(vec![shape("erf")]),
                save: Some(file.display().to_string().into()),
                ..args()
            },
        )
        .unwrap();
    let saved = format!("Saved the peak fit of low to {}", file.display());
    assert!(r.ends_with(&saved), "{r}");

    // A sequence none of whose fits succeeds leaves no fit to save, not the
    // one before it.
    let none = app.peak_fit.apply_mcp(
        &app.session.groups,
        &PeakFitArgs {
            groups: Some(vec!["cu".into(), "low".into()]),
            emin: Some(0.0.into()),
            emax: Some(0.0.into()),
            save: Some(dir.join("none.peak").display().to_string().into()),
            ..args()
        },
    );
    let none = none.unwrap_err();
    let why = none.strip_prefix("no fit to save\n").unwrap();
    assert!(why.contains("cu: ") && why.contains("low: "), "{none}");
    // The window shows the save that failed, as its own Save does.
    h.run();
    h.get_by_label("no fit to save");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A scan is imported once the next has begun, aligned to the first; Stop
/// imports the one under way, and a watch can stop after N scans.
#[test]
fn the_watcher_imports_each_scan_once_the_next_begins() {
    use crate::mcp::WatcherArgs;
    let dir = folder("watcher", &[("cu.000", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.000")]);
    let args = |action: &str| WatcherArgs {
        action: action.into(),
        dir: None,
        pattern: None,
        kind: None,
        interval: None,
        stop_after: None,
        align: None,
        emin: None,
        emax: None,
        standard: None,
    };
    let call = |h: &mut Harness<'static, XafsViewApp>, a: WatcherArgs| {
        let app = h.state_mut();
        app.watcher
            .apply_mcp(&app.session.groups, app.import.as_ref(), &a)
    };
    let start = WatcherArgs {
        dir: Some(dir.display().to_string().into()),
        pattern: Some("cu".into()),
        interval: Some(3600.into()),
        ..args("start")
    };
    {
        let app = h.state_mut();
        let e = app
            .watcher
            .apply_mcp(&app.session.groups, None, &args("start"));
        assert!(
            e.unwrap_err()
                .starts_with("open one scan of the series in Open data first")
        );
    }
    let msg = call(&mut h, start).unwrap();
    assert_eq!(
        msg,
        format!(
            "Started watching for cu.* in {} (checking every 3600 seconds)",
            dir.display()
        )
    );
    std::fs::write(dir.join("cu.001"), shifted(-1.5)).unwrap();
    assert_eq!(
        call(&mut h, args("check")).unwrap(),
        "noticed: cu.001; complete: none"
    );
    std::fs::write(dir.join("cu.002"), shifted(0.7)).unwrap();
    std::fs::write(dir.join("other.003"), shifted(0.0)).unwrap();
    assert_eq!(
        call(&mut h, args("check")).unwrap(),
        "noticed: cu.002; complete: cu.001"
    );
    settle(&mut h);
    let shift = |h: &Harness<'static, XafsViewApp>, label: &str| {
        h.state()
            .session
            .groups
            .iter()
            .find(|g| g.label == label)
            .map(|g| g.energy_shift)
    };
    let s1 = shift(&h, "cu_001").expect("cu.001 imported");
    assert!((s1 - 1.5).abs() < 0.05, "aligned to cu_000: {s1}");
    assert_eq!(shift(&h, "cu_002"), None, "cu.002 is under way");

    assert_eq!(
        call(&mut h, args("stop")).unwrap(),
        format!("Stopped watching for cu.* in {}", dir.display())
    );
    settle(&mut h);
    let s2 = shift(&h, "cu_002").expect("stop imports the scan under way");
    assert!((s2 + 0.7).abs() < 0.05, "{s2}");
    assert_eq!(labels(&h).len(), 3, "{:?}", labels(&h));

    let again = WatcherArgs {
        stop_after: Some(1.into()),
        align: Some(false),
        ..args("start")
    };
    call(&mut h, again).unwrap();
    std::fs::write(dir.join("cu.004"), shifted(2.0)).unwrap();
    call(&mut h, args("check")).unwrap();
    std::fs::write(dir.join("cu.005"), shifted(3.0)).unwrap();
    call(&mut h, args("check")).unwrap();
    settle(&mut h);
    assert_eq!(shift(&h, "cu_004"), Some(0.0), "imported, not aligned");
    let status = call(&mut h, args("status")).unwrap();
    assert!(status.starts_with("not watching"), "{status}");
    assert_eq!(
        shift(&h, "cu_005"),
        None,
        "the watch stopped after one scan"
    );

    // A loaded scan still growing at the start is not loaded a second time.
    let every = WatcherArgs {
        stop_after: Some(0.into()),
        align: Some(true),
        ..args("start")
    };
    call(&mut h, every).unwrap();
    let mut cu = std::fs::read_to_string(dir.join("cu.000")).unwrap();
    cu.push_str("\n# appended\n");
    std::fs::write(dir.join("cu.000"), cu).unwrap();
    assert_eq!(
        call(&mut h, args("check")).unwrap(),
        "noticed: cu.000; complete: none"
    );
    std::fs::write(dir.join("cu.006"), shifted(1.0)).unwrap();
    call(&mut h, args("check")).unwrap();
    call(&mut h, args("check")).unwrap();
    settle(&mut h);
    let n =
        |h: &Harness<'static, XafsViewApp>, l: &str| labels(h).iter().filter(|x| *x == l).count();
    assert_eq!(n(&h, "cu_000"), 1);

    // The imports run after the reply; status tells what became of them.
    std::fs::write(dir.join("cu.007"), SHORT).unwrap();
    call(&mut h, args("check")).unwrap();
    call(&mut h, args("stop")).unwrap();
    let status = call(&mut h, args("status")).unwrap();
    assert!(
        status.starts_with("not watching; 2 complete scan(s) not yet imported\n"),
        "{status}"
    );
    settle(&mut h);
    let status = call(&mut h, args("status")).unwrap();
    for left_out in [
        "cu.000: already loaded",
        "cu_007: the spectrum has 5 usable point(s); 14 needed",
        "cu_007: not aligned: ",
    ] {
        assert!(status.contains(left_out), "no {left_out:?}: {status}");
    }
    assert!(status.starts_with("not watching\n"), "{status}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A folder `s.*` is watched in, one of its scans open in Open data.
struct WatchBench {
    h: Harness<'static, XafsViewApp>,
    dir: std::path::PathBuf,
}

impl WatchBench {
    /// The folder with the `scans` begun, and the watch started.
    fn new(test: &str, scans: &[&str]) -> Self {
        let dir = folder(test, &[("cu.000", CU_XMU)]);
        let mut h = harness();
        load(&mut h, &[dir.join("cu.000")]);
        let mut bench = Self { h, dir };
        for scan in scans {
            bench.write(scan, 0, "# begun\n");
        }
        bench.call("start");
        bench
    }

    fn call(&mut self, action: &str) -> String {
        let args = json!({
            "action": action, "dir": self.dir, "pattern": "s", "interval": 3600, "align": false,
        });
        let args = serde_json::from_value(args).unwrap();
        let app = self.h.state_mut();
        let (groups, import) = (&app.session.groups, app.import.as_ref());
        app.watcher.apply_mcp(groups, import, &args).unwrap()
    }

    /// The scan as last written `second`s into the test.
    fn write(&self, scan: &str, second: u64, text: &str) {
        let path = self.dir.join(scan);
        std::fs::write(&path, text).unwrap();
        let start = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let file = std::fs::File::options().append(true).open(path).unwrap();
        file.set_modified(start + std::time::Duration::from_secs(second))
            .unwrap();
    }

    /// The scans imported, once the import is done.
    fn imported(&mut self) -> Vec<String> {
        settle(&mut self.h);
        labels(&self.h).split_off(1)
    }
}

/// Of two files growing when the watch starts, neither is known to have
/// ended until a scan begins: both are then imported once they are quiet.
#[test]
fn two_scans_growing_as_the_watch_starts_are_both_imported() {
    let mut w = WatchBench::new("watchtwo", &["s.001", "s.002"]);
    w.write("s.002", 1, CU_XMU);
    w.write("s.001", 2, CU_XMU);
    assert_eq!(w.call("check"), "noticed: s.002, s.001; complete: none");
    assert_eq!(w.call("check"), "noticed: none; complete: none");
    w.write("s.003", 3, "# begun\n");
    let next = "noticed: s.003; complete: s.002, s.001";
    assert_eq!(w.call("check"), next);
    assert_eq!(w.imported(), ["s_002", "s_001"]);
    std::fs::remove_dir_all(w.dir).unwrap();
}

/// Stop imports every scan still waited for, those there at the start too.
#[test]
fn stop_imports_every_scan_that_was_growing() {
    let mut w = WatchBench::new("watchstop", &["s.001", "s.002", "s.003"]);
    w.write("s.001", 1, CU_XMU);
    w.write("s.002", 2, CU_XMU);
    assert_eq!(w.call("check"), "noticed: s.001, s.002; complete: none");
    w.call("stop");
    assert_eq!(w.imported(), ["s_001", "s_002"]);
    std::fs::remove_dir_all(w.dir).unwrap();
}

/// An older file written to while a scan is under way is a scan too, and does
/// not make a pause of the one under way its end.
#[test]
fn an_older_scan_written_to_does_not_end_the_one_under_way() {
    let mut w = WatchBench::new("watcholder", &["s.001"]);
    w.write("s.002", 1, "# begun\n");
    assert_eq!(w.call("check"), "noticed: s.002; complete: none");
    w.write("s.001", 2, CU_XMU);
    assert_eq!(w.call("check"), "noticed: s.001; complete: none");
    assert_eq!(w.call("check"), "noticed: none; complete: s.001");
    assert_eq!(w.call("check"), "noticed: none; complete: none");
    w.write("s.002", 3, CU_XMU);
    w.write("s.003", 4, "# begun\n");
    assert_eq!(w.call("check"), "noticed: s.003; complete: none");
    assert_eq!(w.call("check"), "noticed: none; complete: s.002");
    assert_eq!(w.imported(), ["s_001", "s_002"]);
    std::fs::remove_dir_all(w.dir).unwrap();
}

/// A file written to at every check holds up no other scan, and is read on
/// Stop.
#[test]
fn a_file_that_keeps_changing_holds_up_no_scan() {
    let mut w = WatchBench::new("watchlog", &["s.001", "s.log"]);
    let mut log = String::new();
    let mut check = |w: &mut WatchBench, second| {
        log.push_str("a point measured\n");
        w.write("s.log", second, &log);
        w.call("check")
    };
    w.write("s.001", 1, CU_XMU);
    assert_eq!(check(&mut w, 2), "noticed: s.001, s.log; complete: none");
    w.write("s.002", 3, CU_XMU);
    assert_eq!(check(&mut w, 4), "noticed: s.002; complete: s.001");
    w.write("s.003", 5, CU_XMU);
    assert_eq!(check(&mut w, 6), "noticed: s.003; complete: s.002");
    assert_eq!(check(&mut w, 7), "noticed: none; complete: none");
    w.call("stop");
    assert_eq!(w.imported(), ["s_001", "s_002", "s_003"]);
    let (status, log) = (w.call("status"), w.dir.join("s.log"));
    let unread = format!("{}: ", log.display());
    assert!(status.contains(&unread), "{status}");
    std::fs::remove_dir_all(w.dir).unwrap();
}

/// As Athena aligns on import, the watcher aligns scans with foils by their
/// foils, not by the samples' edges, and over the range it is given.
/// With no group to align to when the watch starts, the first scan imported
/// is the one the others align to, the window closed or open.
#[test]
fn the_first_scan_watched_is_the_default_standard() {
    use crate::mcp::WatcherArgs;
    let dir = folder("watchfirst", &[("s.000", &foil_scan(0.0, 0.0))]);
    let mut h = harness();
    load(&mut h, &[dir.join("s.000")]);
    h.state_mut().clear_groups();
    let call = |h: &mut Harness<'static, XafsViewApp>, action: &str| {
        let app = h.state_mut();
        let a = WatcherArgs {
            action: action.into(),
            dir: Some(dir.display().to_string().into()),
            pattern: Some("s".into()),
            kind: None,
            interval: Some(3600.into()),
            stop_after: None,
            align: None,
            emin: None,
            emax: None,
            standard: None,
        };
        app.watcher
            .apply_mcp(&app.session.groups, app.import.as_ref(), &a)
            .unwrap();
        // A call opens the window; the watch runs with it closed.
        app.watcher.open = false;
        settle(h);
    };
    call(&mut h, "start");
    for (n, de) in [("s.001", 0.0), ("s.002", 1.0)] {
        std::fs::write(dir.join(n), foil_scan(de, de)).unwrap();
        call(&mut h, "check");
    }
    call(&mut h, "stop");
    assert!(!h.state().watcher.open);
    assert_eq!(labels(&h), ["s_001", "s_002"]);
    let log = h.state().status.text(None);
    assert!(log.contains("Aligned s_002 to s_001 by"), "{log}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_watcher_aligns_by_the_foils_when_both_have_one() {
    use crate::mcp::WatcherArgs;
    let dir = folder("watchfoil", &[("s.000", &foil_scan(0.0, 0.0))]);
    let mut h = harness();
    load(&mut h, &[dir.join("s.000")]);
    let call = |h: &mut Harness<'static, XafsViewApp>, action: &str, range: Option<(f64, f64)>| {
        let app = h.state_mut();
        let a = WatcherArgs {
            action: action.into(),
            dir: Some(dir.display().to_string().into()),
            pattern: Some("s".into()),
            kind: None,
            interval: Some(3600.into()),
            stop_after: None,
            align: None,
            emin: range.map(|r| r.0.into()),
            emax: range.map(|r| r.1.into()),
            standard: None,
        };
        app.watcher
            .apply_mcp(&app.session.groups, app.import.as_ref(), &a)
    };
    let shift = |h: &Harness<'static, XafsViewApp>, label: &str| {
        let g = h.state().session.groups.iter().find(|g| g.label == label);
        g.map(|g| g.energy_shift)
    };
    call(&mut h, "start", None).unwrap();
    std::fs::write(dir.join("s.001"), thinned(&foil_scan(3.0, 1.5))).unwrap();
    call(&mut h, "check", None).unwrap();
    std::fs::write(dir.join("s.002"), foil_scan(0.0, 0.0)).unwrap();
    call(&mut h, "check", None).unwrap();
    settle(&mut h);
    let s1 = shift(&h, "s_001").expect("s.001 imported");
    assert!(
        (s1 - 1.5).abs() < 0.05,
        "by the foils, not the samples' 4.5: {s1}"
    );
    let s_001 = h.state().session.groups.iter().find(|g| g.label == "s_001");
    assert!(s_001.unwrap().energy_shift_error.is_some());
    let log = h.state().status.text(None);
    assert!(log.contains("Aligned s_001 to s_000 by +1."), "{log}");
    assert!(log.contains(", by their foils"), "{log}");
    call(&mut h, "stop", None).unwrap();
    settle(&mut h);

    call(&mut h, "start", Some((10.0, 5.0))).unwrap();
    std::fs::write(dir.join("s.003"), foil_scan(0.0, 0.5)).unwrap();
    call(&mut h, "check", None).unwrap();
    std::fs::write(dir.join("s.004"), foil_scan(0.0, 0.0)).unwrap();
    call(&mut h, "check", None).unwrap();
    settle(&mut h);
    assert_eq!(shift(&h, "s_003"), Some(0.0));
    let log = h.state().status.text(None);
    assert!(
        log.contains("s_003: not aligned: the alignment range holds fewer than 2 points"),
        "{log}"
    );
    call(&mut h, "stop", None).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// A scan the watcher could not align is named once in the line saying so.
#[test]
fn a_scan_watched_and_not_aligned_is_named_once() {
    let dir = folder("watchname", &[("cu.000", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.000")]);
    let call = |h: &mut Harness<'static, XafsViewApp>, action: &str| {
        let app = h.state_mut();
        let args = serde_json::json!({
            "action": action, "dir": dir, "pattern": "cu", "interval": 3600
        });
        app.watcher
            .apply_mcp(
                &app.session.groups,
                app.import.as_ref(),
                &serde_json::from_value(args).unwrap(),
            )
            .unwrap();
        settle(h);
    };
    call(&mut h, "start");
    std::fs::write(dir.join("cu.001"), SHORT).unwrap();
    call(&mut h, "check");
    call(&mut h, "stop");
    let log = h.state().status.text(None);
    assert!(log.contains("cu_001: not aligned: "), "{log}");
    assert!(!log.contains("'cu_001'"), "{log}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_path_typed_for_the_sub_base_is_taken_when_its_tab_is_left() {
    type Leave = fn(&mut Harness<'static, XafsViewApp>);
    let leave: [Leave; 2] = [|h| h.key_press(egui::Key::Enter), |h| click(h, "Autobk")];
    let mut found = Vec::new();
    for (i, leave) in leave.into_iter().enumerate() {
        let dir = folder(&format!("subbase{i}"), &[]);
        let mut h = harness();
        h.run();
        h.get_by_label("Sub base folder").click();
        h.run();
        h.event(egui::Event::Text(dir.display().to_string()));
        h.run();
        let early = dir.join("Autobk").exists();
        leave(&mut h);
        h.run();
        let folders = &h.state().session.folders;
        let taken = folders.autobk_dir == Some(dir.join("Autobk"));
        found.push((early, taken, dir.join("Autobk").exists()));
        std::fs::remove_dir_all(dir).unwrap();
    }
    assert_eq!(found, [(false, true, true); 2]);
}

/// The harness checks after every run that each input has an accessible name.
#[test]
fn every_tab_and_window_names_its_inputs() {
    let dir = folder("names", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    for tab in Tab::ALL {
        h.state_mut().tab = tab;
        h.run();
    }
    h.state_mut().tab = Tab::Folders;
    // Before the windows below cover them: the Settings menu, and what only a
    // built In-situ map shows, with the XANES grid.
    click(&mut h, "Settings");
    h.key_press(egui::Key::Escape);
    h.run();
    h.state_mut().insitu.open = true;
    h.run();
    click(&mut h, "XANES μ(E)");
    click(&mut h, "Build map");
    let windows: [fn(&mut XafsViewApp); 28] = [
        |a| a.set_e0.open = true,
        |a| a.group_values.open = true,
        |a| a.watcher.open = true,
        |a| a.peak_fit.open = true,
        |a| a.rebin.open = true,
        |a| a.data_type.open = true,
        |a| a.merge.open = true,
        |a| a.align.open = true,
        |a| a.difference.open = true,
        |a| a.selfabs.open = true,
        |a| a.wavelet.open = true,
        |a| a.plot_data.open(),
        |a| a.lcf.open = true,
        |a| a.pca.open = true,
        |a| a.xanes.open = true,
        |a| a.mback.open = true,
        |a| a.periodic.open = true,
        |a| a.ion_chamber.open = true,
        |a| a.powder.open = true,
        |a| a.ke_convert.open = true,
        |a| a.time_resolved.open = true,
        |a| a.plot_sites.open = true,
        |a| a.open_data.open = true,
        |a| a.insitu.open = true,
        |a| a.status.open = true,
        |a| a.open_edit_xmu(),
        |a| a.data_window_open = true,
        |a| a.feffit_batch_open = true,
    ];
    for open in windows {
        open(h.state_mut());
        h.run();
    }
    // The second modes of the Align and Difference windows, and a peak fit's
    // lineshape rows.
    click(&mut h, "Calibrate");
    click(&mut h, "Log-ratio");
    click(&mut h, "Add step");
    click(&mut h, "Add peak");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A parameter keeps the value and the expression a call leaves out, the reply
/// says what it is now, and a new one without what its kind needs is refused
/// with the whole call.
#[test]
fn a_parameter_call_keeps_what_it_leaves_out() {
    let mut h = harness();
    h.state_mut().tab = Tab::Feffit;
    let mut set = |params: serde_json::Value| {
        let args = json!({ "feffit": { "params": params } });
        let reply = h
            .state_mut()
            .apply_mcp_params(serde_json::from_value(args).unwrap());
        h.run();
        let amp = h.query_by_label("amp value");
        let amp = amp.and_then(|n| n.accesskit_node().numeric_value());
        let alpha = h.query_by_label("alpha expression");
        (reply, amp, alpha.and_then(|n| n.accesskit_node().value()))
    };
    let half = Some("amp*0.5".to_owned());
    let start = set(json!([
        {"name": "amp", "kind": "vary", "value": 0.85},
        {"name": "alpha", "kind": "expr", "expr": "amp*0.5"},
    ]));
    assert_eq!((start.1, &start.2), (Some(0.85), &half));
    let said = |text: &str| Ok(format!("set: {text}"));
    assert_eq!(
        set(json!([{"name": "amp", "kind": "fixed"}])),
        (said("param amp = fixed 0.85"), Some(0.85), half.clone())
    );
    assert_eq!(
        set(json!([{"name": "alpha", "kind": "fixed", "value": 0.1}])),
        (said("param alpha = fixed 0.1"), Some(0.85), None)
    );
    assert_eq!(
        set(json!([{"name": "alpha", "kind": "expr"}])),
        (
            said("param alpha = expr \"amp*0.5\""),
            Some(0.85),
            half.clone()
        )
    );
    for (kind, needs) in [
        ("vary", "a value"),
        ("fixed", "a value"),
        ("expr", "an expression"),
    ] {
        assert_eq!(
            set(json!([
                {"name": "amp", "kind": "vary", "value": 2},
                {"name": "beta", "kind": kind},
            ])),
            (
                Err(format!("parameter \"beta\": kind \"{kind}\" needs {needs}")),
                Some(0.85),
                half.clone()
            )
        );
    }
    let twice = json!([
        {"name": "beta", "kind": "vary", "value": 2},
        {"name": "beta", "kind": "fixed"},
    ]);
    let wanted = said("param beta = vary 2, param beta = fixed 2");
    assert_eq!(set(twice).0, wanted);
}

/// A bound field takes a typed number, and a cleared field is no bound (∞).
#[test]
fn a_bound_field_takes_a_number_and_clearing_it_removes_the_bound() {
    const AMP_MAX: &str = "amp max; clear it for no bound";
    let mut h = harness();
    h.state_mut().tab = Tab::Feffit;
    h.run();
    let mut enter = |text: &str| {
        h.get_by_label(AMP_MAX).click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        match text {
            "" => h.key_press(egui::Key::Backspace),
            _ => h.event(egui::Event::Text(text.to_owned())),
        }
        h.key_press(egui::Key::Enter);
        h.run();
        h.get_by_label(AMP_MAX).accesskit_node().numeric_value()
    };
    assert_eq!(enter("inf"), Some(f64::INFINITY));
    assert_eq!(enter("1.2"), Some(1.2));
    assert_eq!(enter("nan"), Some(1.2));
    assert_eq!(enter(""), Some(f64::INFINITY));
}

#[test]
fn the_wavelet_result_switches_to_a_3d_surface() {
    let dir = folder("wavelet3d", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    h.state_mut().wavelet.open = true;
    h.run();
    click(&mut h, "Compute");
    assert!(h.query_by_label("Reset view").is_none());
    click(&mut h, "3D surface");
    h.get_by_label("Reset view");
    click(&mut h, "2D map");
    assert!(h.query_by_label("Reset view").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Stop after counts the scans imported: one that fails is replaced by the
/// next, none is imported beyond the count, and the next watch can start.
#[test]
fn the_watch_stops_after_the_scans_it_imported() {
    use crate::mcp::{McpRequest, WatcherArgs};
    let dir = folder("watchcount", &[("cu.000", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.000")]);
    let ctx = h.ctx.clone();
    let call = |h: &mut Harness<'static, XafsViewApp>, action: &str| {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let args = Box::new(WatcherArgs {
            action: action.into(),
            dir: Some(dir.display().to_string().into()),
            pattern: Some("cu".into()),
            kind: None,
            interval: Some(3600.into()),
            stop_after: Some(2.into()),
            align: Some(false),
            emin: None,
            emax: None,
            standard: None,
        });
        h.state_mut()
            .handle_mcp_request(McpRequest::Watcher { args, reply: tx }, &ctx);
        settle(h);
        rx.try_recv().unwrap().unwrap()
    };
    call(&mut h, "start");
    for (name, text) in [
        ("cu.001", "no data\n"),
        ("cu.002", CU_XMU),
        ("cu.003", "8900\n8910\n"),
        ("cu.004", CU_XMU),
        ("cu.005", CU_XMU),
        ("cu.006", CU_XMU),
    ] {
        std::fs::write(dir.join(name), text).unwrap();
    }
    call(&mut h, "check");
    assert_eq!(
        call(&mut h, "check"),
        "noticed: none; complete: cu.001, cu.002, cu.003, cu.004, cu.005"
    );
    assert_eq!(labels(&h), ["cu_000", "cu_002", "cu_004"]);
    let status = call(&mut h, "status");
    let left_out = [
        "cu.003: μ(E) build failed: column index 1 is out of range",
        "cu.001: unreadable: no numeric data rows found",
        "cu.005: not imported: the watch stops after 2 scan(s)",
    ];
    let mut lines = status.lines();
    assert_eq!(lines.next(), Some("not watching"));
    for (line, left_out) in lines.by_ref().zip(left_out) {
        assert!(line.contains(left_out), "{status}");
    }
    assert_eq!((status.lines().count(), lines.next()), (4, None));
    let log = h.state().status.text(None);
    assert!(log.contains("after 2 scans"), "{log}");
    call(&mut h, "start");
    let status = call(&mut h, "status");
    assert!(
        status.ends_with(": 0 scan(s) imported, 0 under way"),
        "{status}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A setting that re-reads a plotted file removes and names one that is gone;
/// a curve the setting does not affect stays.
#[test]
fn a_plotted_file_that_is_gone_is_removed_and_named() {
    use crate::mcp::{McpRequest, PlotDataArgs};
    use egui::accesskit::Role;
    const CHI: &str = "# k chi\n1.0 0.1\n2.0 0.2\n3.0 0.1\n";
    const SCAN: &str = "scan\nEnergy\tI0\tIt\n8900\t100\t50\n8901\t0\t50\n8902\t100\t50\n";
    let files = [
        ("ak.chi", CHI),
        ("bk.chi", CHI),
        ("ck.chi", CHI),
        ("scan.000", SCAN),
    ];
    let dir = folder("plotgone", &files);
    let mut h = harness();
    let ctx = h.ctx.clone();
    let call = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let args = Box::new(serde_json::from_value::<PlotDataArgs>(args).unwrap());
        h.state_mut()
            .handle_mcp_request(McpRequest::PlotData { args, reply: tx }, &ctx);
        h.run();
        rx.try_recv().unwrap().unwrap()
    };
    let gone = |name: &str| std::fs::remove_file(dir.join(name)).unwrap();
    h.state_mut().session.folders.data_dir = Some(dir.clone());
    call(&mut h, serde_json::json!({"graph_item": "k.chi"}));
    click(&mut h, "ADD or DEL Data Files…");
    for name in ["ak.chi", "bk.chi", "ck.chi", "=>"] {
        click(&mut h, name);
    }
    call(&mut h, serde_json::json!({"graph_item": "Transmission"}));
    for name in ["scan.000", "=>", "OK"] {
        click(&mut h, name);
    }
    h.get_all_by_label("Showing 4 file(s).").next().unwrap();

    gone("ak.chi");
    gone("scan.000");
    let reply = call(&mut h, serde_json::json!({"kweight": 3}));
    assert!(
        reply.contains("1 file(s) could not be read again and were removed: ak.chi: "),
        "{reply}"
    );
    assert!(reply.contains(": 3 file(s), "), "{reply}");
    h.get_by_label_contains("were removed: ak.chi: ");

    gone("bk.chi");
    h.get_by_role_and_label(Role::Slider, "G_kweight").focus();
    h.run();
    h.key_press(egui::Key::ArrowLeft);
    h.run();
    h.get_by_label_contains("were removed: bk.chi: ");
    h.get_by_label("2 file(s) loaded:");

    gone("ck.chi");
    click(&mut h, "Clamp non-positive counts to 1");
    h.get_by_label_contains("were removed: scan.000: ");
    h.get_by_label("1 file(s) loaded:");
    std::fs::remove_dir_all(dir).unwrap();
}

fn graph(h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value) -> Result<String, String> {
    let args = serde_json::from_value(args).unwrap();
    let shown = output_files::ask(h, |reply| crate::mcp::McpRequest::Graph { args, reply });
    h.run();
    shown
}

/// Two files of one name: the curve of the group not in focus is drawn as
/// "cu [2]", a name no group has.
#[test]
fn a_clicked_curve_is_of_the_group_it_was_drawn_of() {
    let dir = folder("clickedcurve", &[]);
    for (sub, text) in [("a", CU_XMU), ("b", &shifted(-2.0))] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
        std::fs::write(dir.join(sub).join("cu.dat"), text).unwrap();
    }
    let mut h = harness();
    load(&mut h, &[dir.join("a/cu.dat"), dir.join("b/cu.dat")]);
    h.state_mut().tab = Tab::Autobk;
    let energies = |h: &Harness<'static, XafsViewApp>| -> Vec<Vec<f64>> {
        let groups = h.state().session.groups.iter();
        groups.map(|g| g.energy.clone()).collect()
    };
    // (Show all groups, current, clicked, on its background)
    for (all, current, clicked, bkg) in [
        (true, 1, 1, true),
        (false, 0, 0, false),
        (false, 1, 1, false),
        (true, 0, 0, false),
        (true, 0, 1, false),
        (true, 1, 0, false),
        (true, 1, 1, false),
    ] {
        let app = h.state_mut();
        app.session.current = Some(current);
        app.show_all_groups = all;
        app.replot_active_tab();
        h.run();
        let mut want = energies(&h);
        let g = &h.state().session.groups[clicked];
        let (i, m) = if bkg {
            let apart = |i: &usize| (g.mu[*i] - g.bkg.as_ref().unwrap()[*i]).abs();
            let i = (0..g.mu.len()).max_by(|a, b| apart(a).total_cmp(&apart(b)));
            (i.unwrap(), g.bkg.as_ref().unwrap()[i.unwrap()])
        } else {
            (g.mu.len() / 3, g.mu[g.mu.len() / 3])
        };
        let e = g.energy[i];
        let near = serde_json::json!({
            "action": "zoom_box", "x": e - 1.5, "x2": e + 1.5, "y": m - 0.02, "y2": m + 0.02
        });
        graph(&mut h, near).unwrap();
        let at = serde_json::json!({"action": "click", "x": e, "y": m});
        let pick = graph(&mut h, at).unwrap();
        let args = serde_json::json!({"action": "remove_point"});
        let args = serde_json::from_value(args).unwrap();
        let removed = output_files::ask(&mut h, |reply| crate::mcp::McpRequest::EditMu {
            args,
            reply,
        });
        let case = format!("group {current}, clicked {clicked}, {pick}: {removed:?}");
        assert_eq!(pick.contains("pick: background at"), bkg, "{case}");
        assert_eq!(removed.is_ok(), clicked == current, "{case}");
        if clicked == current {
            want[current].remove(i);
        }
        assert!(energies(&h) == want, "{case}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Groups that carry the names Plot Data gives its own curves.
#[test]
fn a_clicked_legend_row_highlights_its_own_curve() {
    let files = [("average.dat", CU_XMU), ("fit data.dat", &shifted(-2.0))];
    let dir = folder("clickedrow", &files);
    let mut h = harness();
    load(&mut h, &files.map(|(name, _)| dir.join(name)));
    plot_data(
        &mut h,
        serde_json::json!({"graph_item": "k.chi", "action": "add_groups", "stack": 0.5}),
    );
    let x: Vec<f64> = (0..200).map(|i| 0.1 * f64::from(i)).collect();
    let wave = |s: f64| x.iter().map(|x| s * (4.0 * x).sin()).collect();
    h.state_mut().plot_data.set_fit_overlay(
        "sent".to_owned(),
        crate::plot_files::GraphItem::FitK,
        x.clone(),
        wave(1.0),
        wave(0.5),
        2,
    );
    h.get_by_label("Average of loaded").click();
    h.run();
    let row = |h: &mut Harness<'static, XafsViewApp>, label: &str| {
        let args =
            serde_json::json!({"action": "legend_click", "window": "plot_data", "label": label});
        graph(h, args).unwrap();
        h.render().unwrap().into_raw()
    };
    let none = h.render().unwrap().into_raw();
    let mut seen = vec![none];
    for own in ["average", "fit data [2]", "average [2]"] {
        let shown = row(&mut h, own);
        assert!(!seen.contains(&shown), "{own}");
        seen.push(shown);
        assert!(row(&mut h, own) == seen[0], "{own}");
    }
    for sent in ["fit data", "fit model"] {
        assert!(row(&mut h, sent) == seen[0], "{sent}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

fn plot_data(h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value) -> String {
    let ctx = h.ctx.clone();
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let args = Box::new(serde_json::from_value(args).unwrap());
    h.state_mut()
        .handle_mcp_request(crate::mcp::McpRequest::PlotData { args, reply: tx }, &ctx);
    h.run();
    rx.try_recv().unwrap().unwrap()
}

/// Cu loaded, its χ(k) in Plot Data, and the peak range set to 0 to 10.
fn chi_in_plot_data(test: &str) -> (Harness<'static, XafsViewApp>, std::path::PathBuf) {
    let dir = folder(test, &[("cu.000", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.000")]);
    plot_data(
        &mut h,
        serde_json::json!({"graph_item": "k.chi", "action": "add_groups"}),
    );
    peaks_up_to(&mut h, "10");
    (h, dir)
}

/// Types `end` as the end of the range peaks are caught in.
fn peaks_up_to(h: &mut Harness<'static, XafsViewApp>, end: &str) {
    let role = egui::accesskit::Role::SpinButton;
    h.get_by_role_and_label(role, "to").click_accesskit();
    h.run();
    h.get_by_role_and_label(role, "to").type_text(end);
    h.key_press(egui::Key::Enter);
    h.run();
}

const CAUGHT: &str = "cu_000:  x = ";

/// The button is below the fold of the window's control column.
fn catch_peaks(h: &mut Harness<'static, XafsViewApp>) {
    h.get_by_label("Catch peaks (loaded)").click_accesskit();
    h.run();
    h.get_by_label_contains(CAUGHT);
}

/// A curve of a saved result that does not read is named, and the others show.
#[test]
fn a_curve_of_a_result_that_does_not_read_is_named() {
    let text = "# x-axis: k\n\n# curve 1: a\n0 1\n1 2\n\n# curve 2: b\n0,1;3\n1,0;4\n\n\
                # curve 3: c\n0\n1\n\n# curve 4: d\n0 5\n1 6\n";
    let dir = folder("resultgap", &[("saved.result", text)]);
    let mut h = harness();
    h.state_mut().session.folders.data_dir = Some(dir.clone());
    plot_data(&mut h, json!({"graph_item": "result"}));
    click(&mut h, "ADD or DEL Data Files…");
    for name in ["saved.result", "=>", "OK"] {
        click(&mut h, name);
    }
    let line = "Showing 1 file(s) (2 curves); 1 with curves that could not be read.\n";
    let told = h.get_by_label_contains(line);
    let told = told.accesskit_node().value().unwrap();
    let path = dir.join("saved.result");
    for why in [
        "\"b\": no numeric data rows found",
        "\"c\": it has one column, not two",
    ] {
        let line = format!("{}: curve {why}", path.display());
        assert!(told.contains(&line), "{line} in {told}");
    }
    for shown in ["a", "d"] {
        assert!(h.query_all_by_label(shown).next().is_some(), "{shown}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A saved result is one file, however many curves it has.
#[test]
fn a_result_of_several_curves_counts_as_one_file() {
    let curve = |i: usize, rows: &str| format!("# curve {i}: c{i}\n{rows}\n");
    let two = curve(1, "0 1\n1 2\n") + &curve(2, "0 2\n1 3\n");
    let part = curve(3, "0 1\n1 2\n") + &curve(4, "0\n1\n") + &curve(5, "0\n1\n");
    let none = curve(6, "0\n1\n") + &curve(7, "0\n1\n");
    let files = [
        ("a.result", &*two),
        ("b.result", &part),
        ("c.result", &none),
    ];
    let dir = folder("resultcount", &files);
    let mut h = harness();
    h.state_mut().session.folders.data_dir = Some(dir.clone());
    for (file, showing, loaded) in [
        (
            "a.result",
            "Showing 1 file(s) (2 curves).",
            "1 file(s) (2 curves)",
        ),
        (
            "b.result",
            "Showing 2 file(s) (3 curves); 1 with curves that could not be read.",
            "2 file(s) (3 curves)",
        ),
        (
            "c.result",
            "Showing 2 file(s) (3 curves); 1 could not be read.",
            "2 file(s) (3 curves)",
        ),
    ] {
        plot_data(&mut h, json!({"graph_item": "result"}));
        click(&mut h, "ADD or DEL Data Files…");
        for name in [file, "=>", "OK"] {
            click(&mut h, name);
        }
        assert_eq!(h.state().status.line(), showing);
        h.get_by_label(&format!("{loaded} loaded:"));
        let ctx = h.ctx.clone();
        let args = serde_json::from_value(json!({})).unwrap();
        let reply = h.state_mut().apply_mcp_plot_data(&ctx, args).unwrap();
        assert!(
            reply.contains(&format!(": {loaded}, 0 group(s)")),
            "{reply}"
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A point the detector gave nothing for is no peak, and those before it count.
#[test]
fn peaks_are_caught_around_a_missing_point() {
    // ln(I0/It) is 0.69, 1.61, none, 0.51 and 0.36 at 8900 to 8904 eV.
    let scan = "scan\nEnergy\tI0\tIt\n8900\t100\t50\n8901\t100\t20\n8902\t-1\t50\n\
                8903\t100\t60\n8904\t100\t70\n";
    let last = "scan\nEnergy\tI0\tIt\n8900\t100\t70\n8901\t100\t20\n8902\t100\t50\n\
                8903\t100\t60\n8904\t-1\t70\n";
    let dir = folder("peaksgap", &[("scan.000", scan), ("last.000", last)]);
    let mut h = harness();
    h.state_mut().session.folders.data_dir = Some(dir.clone());
    plot_data(&mut h, json!({"graph_item": "Transmission"}));
    click(&mut h, "ADD or DEL Data Files…");
    for name in ["scan.000", "last.000", "=>", "OK"] {
        click(&mut h, name);
    }
    peaks_up_to(&mut h, "9000");
    let catch = |h: &mut Harness<'static, XafsViewApp>, peaks: [&str; 2]| {
        h.get_by_label("Catch peaks (loaded)").click_accesskit();
        h.run();
        for peak in peaks {
            h.get_by_label(peak);
        }
    };
    catch(
        &mut h,
        [
            "scan.000:  x = 8901.0000, y = 1.60944",
            "last.000:  x = 8901.0000, y = 1.60944",
        ],
    );
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Multiple peak catching")
        .click_accesskit();
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Min")
        .click_accesskit();
    h.run();
    catch(
        &mut h,
        [
            "scan.000:  x = 8904.0000, y = 0.35667",
            "last.000:  x = 8900.0000, y = 0.35667",
        ],
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn caught_peaks_go_when_the_kweight_changes_their_curve() {
    let (mut h, dir) = chi_in_plot_data("peakskw");
    catch_peaks(&mut h);
    plot_data(
        &mut h,
        serde_json::json!({"graph_item": "f", "stack": 1.0, "same_height": true}),
    );
    h.get_by_label_contains(CAUGHT);
    plot_data(&mut h, serde_json::json!({"kweight": 3}));
    h.get_by_label("no peaks caught");

    catch_peaks(&mut h);
    h.get_by_role_and_label(egui::accesskit::Role::Slider, "G_kweight")
        .focus();
    h.run();
    h.key_press(egui::Key::ArrowLeft);
    h.run();
    h.get_by_label("no peaks caught");

    // |χ(R)| does not follow G_kweight.
    plot_data(
        &mut h,
        serde_json::json!({"graph_item": "r.chi", "action": "add_groups"}),
    );
    catch_peaks(&mut h);
    plot_data(&mut h, serde_json::json!({"kweight": 0}));
    h.get_by_label_contains(CAUGHT);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn caught_peaks_go_when_smoothing_changes_their_curve() {
    let (mut h, dir) = chi_in_plot_data("peakssmooth");
    catch_peaks(&mut h);
    click(&mut h, "Average (5 points)");
    h.get_by_label("no peaks caught");
    std::fs::remove_dir_all(dir).unwrap();
}

use serde_json::json;

/// The leaves of a tool's arguments, each by its path in the call's JSON
/// ("gases[].frac") with its schema.
fn tool_args(
    tool: &str,
    root: &serde_json::Value,
    schema: &serde_json::Value,
    path: String,
    out: &mut Vec<(String, serde_json::Value)>,
) {
    if let Some(r) = schema["$ref"].as_str() {
        let def = &root["$defs"][r.trim_start_matches("#/$defs/")];
        return tool_args(tool, root, def, path, out);
    }
    if let Some(any) = schema["anyOf"].as_array() {
        for s in any.iter().filter(|s| s["type"] != "null") {
            tool_args(tool, root, s, path.clone(), out);
        }
        return;
    }
    let types = schema["type"]
        .as_array()
        .map_or(std::slice::from_ref(&schema["type"]), Vec::as_slice);
    match types
        .iter()
        .find_map(|t| t.as_str().filter(|t| *t != "null"))
    {
        Some("object") => {
            for (name, s) in schema["properties"].as_object().into_iter().flatten() {
                let dot = if path.is_empty() { "" } else { "." };
                tool_args(tool, root, s, format!("{path}{dot}{name}"), out);
            }
        }
        Some("array") => tool_args(tool, root, &schema["items"], format!("{path}[]"), out),
        Some("boolean" | "number" | "integer" | "string") => out.push((path, schema.clone())),
        _ => panic!("{tool} {path}: a schema the sweep cannot read: {schema}"),
    }
}

/// The call `args` with `v` for the argument at `path` (the first of a list),
/// `None` when they do not give that one.
fn call_with(
    args: &serde_json::Value,
    path: &str,
    v: &serde_json::Value,
) -> Option<serde_json::Value> {
    let mut args = args.clone();
    let at = format!("/{}", path.replace("[]", "/0").replace('.', "/"));
    *args.pointer_mut(&at)? = v.clone();
    Some(args)
}

/// The arguments that may be any number or any text: tool, arguments and the
/// reason.
const FREE: &[(&str, &[&str], &str)] = {
    const ENERGY: &str = "its field takes any energy";
    const EXPRESSION: &str = "a run says what is wrong with an expression";
    const POINTER: &str = "a pointer reaches any point of the axes";
    const VALUE: &str = "a parameter's value field takes any number";
    &[
        ("add_path", &["label"], "the user's name for the path"),
        (
            "add_path",
            &[
                "degen", "e0", "ei", "deltar", "s02", "n", "sigma2", "third", "fourth",
            ],
            EXPRESSION,
        ),
        ("align", &["emin", "emax", "from", "to"], ENERGY),
        ("build_feff_inp", &["title"], "the user's title"),
        ("difference", &["multiplier"], "its field takes any factor"),
        ("difference", &["xmin", "xmax"], ENERGY),
        (
            "difference",
            &["qmin", "qmax"],
            "its field takes any wavenumber",
        ),
        ("edit_mu", &["energy", "e1", "e2", "lo", "hi"], ENERGY),
        (
            "folders",
            &["data", "autobk", "feffit", "atoms", "results"],
            "a folder yet to be made",
        ),
        (
            "graph",
            &["x", "y", "x2", "y2", "dx", "dy", "min", "max"],
            POINTER,
        ),
        ("insitu_map", &["e_start", "e_stop"], ENERGY),
        ("insitu_map", &["x"], "the nearest point is picked"),
        ("ion_chamber", &["volts"], "its field takes any voltage"),
        ("ke_convert", &["e0", "energy"], ENERGY),
        ("lcf", &["emin", "emax"], ENERGY),
        ("pca", &["emin", "emax"], ENERGY),
        ("peak_fit", &["emin", "emax"], ENERGY),
        (
            "peak_fit",
            &[
                "lineshapes[].height",
                "lineshapes[].center",
                "lineshapes[].width",
                "lineshapes[].extra",
            ],
            VALUE,
        ),
        (
            "peak_fit",
            &["lineshapes[].name"],
            "the user's name for the lineshape",
        ),
        (
            "set_params",
            &[
                "autobk.e0",
                "autobk.pre1",
                "autobk.pre2",
                "autobk.norm1",
                "autobk.norm2",
            ],
            ENERGY,
        ),
        (
            "set_params",
            &["feffit.params[].name"],
            "the user's name for the variable",
        ),
        ("set_params", &["feffit.params[].value"], VALUE),
        ("set_params", &["feffit.params[].expr"], EXPRESSION),
        (
            "set_path",
            &["n.value", "sigma2.value", "third.value", "fourth.value"],
            VALUE,
        ),
        (
            "set_path",
            &[
                "degen",
                "e0",
                "ei",
                "deltar",
                "s02",
                "n.expr",
                "sigma2.expr",
                "third.expr",
                "fourth.expr",
            ],
            EXPRESSION,
        ),
        (
            "set_zoom",
            &["xmin", "xmax", "ymin", "ymax"],
            "the view goes to any part of the axis",
        ),
        ("watcher", &["emin", "emax"], ENERGY),
        (
            "watcher",
            &["pattern"],
            "the start of file names yet to come",
        ),
        ("xanes", &["rlo", "rhi"], ENERGY),
        ("xanes", &["y"], "its field takes any height"),
        ("xanes", &["amp", "center", "slope", "intercept"], VALUE),
    ]
};

/// The integers held to what a [`ToolBench`] has loaded, and what a refusal
/// calls them.
const NOW: &[(&str, &str, i64, i64, &str)] = &[
    ("build_feff_inp", "absorber", 0, 1, "absorber"),
    ("data", "current", 0, 2, "group index"),
    ("insitu_map", "reference", 1, 3, "reference"),
    ("insitu_map", "scan", 1, 3, "scan"),
    ("open_data", "header_lines", -1, 572, "header_lines"),
    ("pca", "ncomps", 1, 2, "ncomps"),
    ("plot_sites", "path_idx", 0, 0, "path_idx"),
    ("plot_sites", "shell_count", 1, 1, "shell_count"),
    ("remove_groups", "indices[]", 0, 2, "group index"),
    ("remove_paths", "indices[]", 0, 0, "path index"),
    ("select_groups", "indices[]", 0, 2, "group index"),
    ("set_path", "index", 0, 0, "path index"),
];

/// One number of a tool's arguments: its range, `None` when any number is
/// right, and how a refusal names it.
struct NumberArg {
    tool: String,
    path: String,
    whole: bool,
    range: Option<(f64, f64)>,
    named: String,
}

/// Every number of every tool, held by its schema's range, by [`NOW`] or by
/// [`FREE`].
fn number_args() -> Vec<NumberArg> {
    let mut out = Vec::new();
    let mut unheld = Vec::new();
    let all = all_tool_args();
    // What takes a label too is a group's index.
    let names_group = |tool: &str, path: &str| {
        all.iter()
            .any(|(t, p, s)| (t.as_str(), p.as_str()) == (tool, path) && is_a(s, "string"))
    };
    for (tool, path, schema) in all.clone() {
        if is_a(&schema, "string") || is_a(&schema, "boolean") {
            continue;
        }
        let whole = is_a(&schema, "integer");
        let now = NOW.iter().find(|n| (n.0, n.1) == (&tool, &path));
        let (range, named) = match (schema["minimum"].as_f64(), schema["maximum"].as_f64()) {
            (_, None) if whole && names_group(&tool, &path) => (Some((0.0, 2.0)), "group index"),
            // The unsigned integers' own minimum, 0, is no field's range.
            (_, None) if whole && now.is_some() => {
                let &(_, _, lo, hi, named) = now.unwrap();
                (Some((lo as f64, hi as f64)), named)
            }
            (Some(lo), hi) if hi.is_some() || !whole => (
                Some((lo, hi.unwrap_or(f64::INFINITY))),
                path.rsplit('.').next().unwrap(),
            ),
            (None, None) if !whole && is_free(&tool, &path) => (None, ""),
            _ => {
                unheld.push(format!("{tool} {path}"));
                continue;
            }
        };
        out.push(NumberArg {
            named: named.to_owned(),
            tool,
            path,
            whole,
            range,
        });
    }
    assert!(
        unheld.is_empty(),
        "no range and no reason for none: {unheld:?}"
    );
    out
}

fn is_a(schema: &serde_json::Value, ty: &str) -> bool {
    schema["type"] == ty || schema["type"][0] == ty
}

fn is_free(tool: &str, path: &str) -> bool {
    FREE.iter()
        .any(|(t, args, _)| *t == tool && args.contains(&path))
}

/// Every argument of every tool the router has: tool, path and schema.
fn all_tool_args() -> Vec<(String, String, serde_json::Value)> {
    let mut out = Vec::new();
    for tool in crate::mcp::TestClient::tools() {
        let schema = serde_json::Value::Object((*tool.input_schema).clone());
        let mut args = Vec::new();
        tool_args(&tool.name, &schema, &schema, String::new(), &mut args);
        out.extend(args.into_iter().map(|(p, s)| (tool.name.to_string(), p, s)));
    }
    let free = FREE
        .iter()
        .flat_map(|(t, args, _)| args.iter().map(move |a| (*t, *a)));
    for (tool, path) in free.chain(NOW.iter().map(|n| (n.0, n.1))) {
        assert!(
            out.iter()
                .any(|(t, p, _)| (t.as_str(), p.as_str()) == (tool, path)),
            "no such argument: {tool} {path}"
        );
    }
    out
}

/// An app with something in every tool's reach, and a client calling them.
struct ToolBench {
    h: Harness<'static, XafsViewApp>,
    client: crate::mcp::TestClient,
    dir: std::path::PathBuf,
}

impl ToolBench {
    fn new(test: &str) -> Self {
        // Short spectra keep the edits and the reductions quick.
        let near_edge = |text: &str| -> String {
            let near = |l: &&str| {
                let e = l
                    .split_whitespace()
                    .next()
                    .and_then(|w| w.parse::<f64>().ok());
                e.is_none_or(|e| e < 9700.0)
            };
            text.lines()
                .filter(near)
                .map(|l| format!("{l}\n"))
                .collect()
        };
        let dir = folder(
            test,
            &[
                ("cu.000", &near_edge(CU_XMU)),
                ("cu.001", &near_edge(&cu_mixture(0.4))),
                ("cu.002", &near_edge(&cu_mixture(0.8))),
                ("raw.dat", &foil_scan(0.0, 0.0)),
                ("map.dat", "R\ta\tb\n0\t1\t2\n1\t3\t4\n"),
                ("theory.chi", "# k chi\n0 0\n1 0.1\n2 -0.1\n3 0.1\n"),
                ("report.txt", "a report\n"),
            ],
        );
        let h = harness();
        let client = crate::mcp::TestClient::new(h.ctx.clone());
        std::fs::create_dir(dir.join("project")).unwrap();
        let mut bench = Self { h, client, dir };
        let dir = bench.dir.clone();
        let files = ["cu.000", "cu.001", "cu.002"].map(|f| dir.join(f));
        let groups = ["cu_000", "cu_001", "cu_002"];
        let copper = json!({
            "a": 3.61, "b": 3.61, "c": 3.61, "alpha": 90, "beta": 90, "gamma": 90, "edge": "K",
            "space_group": 225, "cluster_size": 3, "absorber": 0,
            "sites": [{"element": "Cu", "x": 0, "y": 0, "z": 0}],
        });
        for (tool, args) in [
            ("folders", json!({"atoms": dir.join("feff")})),
            ("load_data", json!({"paths": files})),
            ("run_multi_autobk", json!({})),
            ("build_feff_inp", copper),
            ("run_feff", json!({})),
            ("add_path", json!({"path": dir.join("feff/feff0001.dat")})),
            ("run_fit", json!({"mode": "fit"})),
            ("pca", json!({"action": "train", "training": groups})),
            ("insitu_map", json!({"channel": "xanes"})),
            ("open_data", json!({"dir": dir, "stage": ["raw.dat"]})),
            ("set_tab", json!({"tab": "Autobk"})),
        ] {
            bench.call(tool, &args).unwrap();
        }
        bench
    }

    /// Calls each tool takes, that between them give its every argument.
    fn examples(&self) -> Vec<(&'static str, serde_json::Value)> {
        let at = |name: &str| self.dir.join(name);
        vec![
            (
                "add_path",
                json!({
                    "path": at("feff/feff0001.dat"), "label": "Cu 1", "degen": "12", "e0": "del_e0",
                    "ei": "0", "deltar": "alpha*reff", "s02": "amp", "n": "1", "sigma2": "0.003",
                    "third": "0", "fourth": "0",
                }),
            ),
            (
                "align",
                json!({
                    "mode": "align", "compare": "mu", "standard": "cu_000", "data": ["cu_001"],
                    "emin": -20, "emax": 50, "apply": false,
                }),
            ),
            (
                "align",
                json!({"mode": "align", "standard": "cu_001", "data": ["cu_002"], "apply": false}),
            ),
            (
                "align",
                json!({"mode": "calibrate", "group": "cu_001", "from": 8979, "to": 8979}),
            ),
            ("athena", json!({"action": "open", "path": ATHENA_PRJ})),
            (
                "build_feff_inp",
                json!({
                    "title": "copper", "a": 3.61, "b": 3.61, "c": 3.61, "alpha": 90, "beta": 90,
                    "gamma": 90, "edge": "K", "space_group": 1, "cluster_size": 3, "absorber": 0,
                    "sites": [
                        {"element": "Cu", "x": 0, "y": 0, "z": 0},
                        {"element": "O", "x": 0.5, "y": 0.5, "z": 0.5},
                    ],
                }),
            ),
            ("close_window", json!({"name": "about"})),
            (
                "data",
                json!({"current": 1, "check": "all", "move_current": "down"}),
            ),
            ("data", json!({"current": 1})),
            ("data_type", json!({"to": "xanes", "groups": ["cu_001"]})),
            ("data_type", json!({"to": "mu", "scope": "current"})),
            ("deglitch", json!({"nsig": 10})),
            (
                "difference",
                json!({
                    "mode": "difference", "standard": "cu_000", "data": "cu_001", "form": "mu",
                    "multiplier": 1, "xmin": -20, "xmax": 30,
                }),
            ),
            (
                "difference",
                json!({
                    "mode": "log_ratio", "standard": "cu_000", "data": "cu_001", "qmin": 4,
                    "qmax": 12, "twopi": 0,
                }),
            ),
            ("edit_mu", json!({"action": "find", "nsig": 10})),
            ("edit_mu", json!({"action": "remove_point", "energy": 9000})),
            (
                "edit_mu",
                json!({"action": "remove_range", "side": "between", "e1": 9100, "e2": 9105}),
            ),
            ("edit_mu", json!({"action": "trim", "lo": 8800, "hi": 9900})),
            (
                "edit_mu",
                json!({"action": "smooth", "sigma": 1, "form": "gaussian"}),
            ),
            (
                "feffit_batch",
                json!({"action": "clear", "items": ["e0"], "path_from": 1, "path_to": 1}),
            ),
            ("feffit_batch", json!({"path_from": 1, "path_to": 99})),
            (
                "feffit_file",
                json!({"action": "load_result", "path": at("report.txt")}),
            ),
            ("feffit_graph", json!({"space": "r", "part": "mag"})),
            ("feffit_graph", json!({"show_all_fits": true})),
            (
                "folders",
                json!({
                    "sub_base": at("project"), "data": at("d"), "autobk": at("b"),
                    "feffit": at("f"), "atoms": at("feff"), "results": at("r"),
                }),
            ),
            (
                "graph",
                json!({"action": "click", "window": "main", "x": 9000, "y": 1}),
            ),
            (
                "graph",
                json!({"action": "zoom_box", "x": 1, "y": 0, "x2": 5, "y2": 1}),
            ),
            ("graph", json!({"action": "pan", "dx": 1, "dy": 1})),
            (
                "graph",
                json!({"action": "drag_window", "min": 3, "max": 12}),
            ),
            (
                "graph",
                json!({"action": "legend_click", "window": "main", "label": "cu_000"}),
            ),
            (
                "group_values",
                json!({"groups": "all", "plot": "e0", "save": at("values.txt")}),
            ),
            (
                "insitu_map",
                json!({
                    "channel": "xanes", "e_start": 8900, "e_stop": 9100, "e_steps": 50,
                    "reference": 1, "scan": 1, "x": 9000, "save": at("saved.dat"),
                }),
            ),
            ("insitu_map", json!({"file": at("map.dat")})),
            (
                "ion_chamber",
                json!({
                    "gases": [{"name": "argon", "frac": 1}, {"name": "helium", "frac": 1}], "energy": 9000, "length_cm": 10,
                    "volts": 1, "sensitivity": 1e-8,
                }),
            ),
            ("ke_convert", json!({"e0": 8979, "energy": 9100, "k": 5})),
            (
                "lcf",
                json!({
                    "target": "cu_001", "standards": ["cu_000", "cu_002"], "array": "norm",
                    "emin": 8950, "emax": 9050,
                }),
            ),
            (
                "lcf",
                json!({
                    "target": "cu_001", "standards": ["cu_000", "cu_001"], "series": true,
                    "save": at("lcf.txt"),
                }),
            ),
            ("load_data", json!({"path": at("cu.000")})),
            ("load_data", json!({"paths": [at("cu.000")]})),
            ("log", json!({"last": 5})),
            (
                "mback",
                json!({"spectrum": "cu_000", "z": 29, "edge": "K", "run": false}),
            ),
            (
                "merge",
                json!({
                    "space": "mu", "weight": "importance",
                    "groups": ["cu_000", "cu_001", "cu_002"], "standard": "cu_001",
                }),
            ),
            (
                "open_data",
                json!({
                    "dir": self.dir, "clear": true, "stage": ["raw.dat"], "mode": "transmission", "energy": "0",
                    "energy_unit": "eV", "i0": "1", "it": "2", "iref": "3", "header_lines": 1,
                }),
            ),
            (
                "open_data",
                json!({
                    "dir": self.dir, "clear": true, "stage": ["raw.dat"], "mode": "fluorescence", "energy": "0",
                    "i0": "1", "it": "2", "iref": "3", "channels": ["2"],
                }),
            ),
            (
                "open_data",
                json!({"dir": self.dir, "clear": true, "stage": ["raw.dat"], "mode": "raw", "mu": "2"}),
            ),
            (
                "open_data",
                json!({"dir": self.dir, "clear": true, "stage": ["raw.dat"], "unstage": ["raw.dat"]}),
            ),
            ("open_window", json!({"name": "about"})),
            (
                "pca",
                json!({
                    "action": "train", "training": ["cu_000", "cu_001", "cu_002"],
                    "array": "norm", "emin": 8950, "emax": 9100,
                }),
            ),
            (
                "pca",
                json!({"action": "fit", "ncomps": 1, "unknown": "cu_001"}),
            ),
            (
                "peak_fit",
                json!({
                    "group": "cu_000", "space": "norm", "emin": -15, "emax": 15, "fit": false,
                    "lineshapes": [{
                        "shape": "voigt", "name": "white line", "height": 1, "center": 8980,
                        "width": 2, "extra": 0.5, "fix": ["center"],
                    }],
                }),
            ),
            (
                "peak_fit",
                json!({
                    "groups": ["cu_000"], "save": at("peaks.txt"),
                    "lineshapes": [{"shape": "atan"}],
                }),
            ),
            ("periodic_table", json!({"element": "Fe"})),
            (
                "plot_data",
                json!({
                    "graph_item": "k.chi", "action": "add_groups", "view": "2D", "kweight": 2,
                    "stack": 0,
                }),
            ),
            (
                "plot_sites",
                json!({
                    "viewpoint": "front", "point_size": 8, "all_shells": false, "shell_count": 1,
                    "path_idx": 0,
                }),
            ),
            (
                "powder",
                json!({"formula": "Fe2O3", "energy": 9000, "area_cm2": 1, "absorbance": 2}),
            ),
            (
                "rebin",
                json!({
                    "group": "cu_000", "emin": -30, "emax": 50, "pre": 10, "xanes": 0.5,
                    "exafs": 0.05,
                }),
            ),
            ("rebin", json!({"groups": ["cu_000"], "make_group": true})),
            ("remove_groups", json!({"indices": [0]})),
            ("remove_paths", json!({"indices": [0]})),
            ("run_feff", json!({"backend": "feff10"})),
            ("run_fit", json!({"mode": "nofit"})),
            ("screenshot", json!({"window": "main"})),
            ("select_groups", json!({"indices": [0]})),
            (
                "self_absorption",
                json!({
                    "algorithm": "booth", "group": "cu_000", "formula": "CuFeO2", "absorber": "Cu",
                    "edge": "K", "angle_in": 45, "angle_out": 45, "density": 6,
                    "thickness": 1000,
                }),
            ),
            (
                "set_e0",
                json!({"method": "fraction", "fraction": 0.5, "groups": ["cu_001"]}),
            ),
            ("set_e0", json!({"method": "default", "scope": "current"})),
            ("set_graph", json!({"graph": "*K.CHI"})),
            (
                "set_params",
                json!({"autobk": {
                    "e0": 8979, "edge_step": 1, "rbkg": 1, "kweight": 2, "kmin": 3, "kmax": 12,
                    "dk": 1, "rmin": 1, "rmax": 3, "dr": 0.1, "spline_kmin": 0,
                    "spline_kmax": 14, "spline_dk": 0, "spline_kweight": 2, "nclamp": 5,
                    "pre1": -150, "pre2": -30, "norm1": 100, "norm2": 800, "nnorm": 3,
                }}),
            ),
            (
                "set_params",
                json!({"feffit": {
                    "params": [{"name": "amp", "kind": "vary", "value": 1}], "kmin": 3,
                    "kmax": 12, "kweight": 2, "dk": 1, "rmin": 1, "rmax": 3, "dr": 0.1,
                    "fitspace": "R", "fit_mode": "fit",
                }}),
            ),
            (
                "set_params",
                json!({"feffit": {
                    "params": [{"name": "alpha", "kind": "expr", "expr": "0"}],
                }}),
            ),
            (
                "set_path",
                json!({
                    "index": 0,
                    "n": {"kind": "set", "value": 1},
                    "sigma2": {"kind": "guess", "value": 0.003},
                    "third": {"kind": "set", "value": 0},
                    "fourth": {"kind": "set", "value": 0},
                    "degen": "12", "e0": "del_e0", "ei": "0", "deltar": "alpha*reff",
                    "s02": "amp",
                }),
            ),
            (
                "set_path",
                json!({
                    "index": 0, "n": {"kind": "expr", "expr": "1"},
                    "sigma2": {"kind": "expr", "expr": "0.003"},
                    "third": {"kind": "expr", "expr": "0"},
                    "fourth": {"kind": "expr", "expr": "0"},
                }),
            ),
            ("set_tab", json!({"tab": "Feffit"})),
            (
                "set_zoom",
                json!({"xmin": 0, "xmax": 10, "ymin": 0, "ymax": 1}),
            ),
            ("theory", json!({"path": at("theory.chi")})),
            (
                "time_resolved",
                json!({"files": [at("cu.000")], "save": at("times.txt")}),
            ),
            (
                "watcher",
                json!({"action": "start", "dir": self.dir, "pattern": "cu"}),
            ),
            (
                "watcher",
                json!({
                    "action": "status", "pattern": "cu", "kind": "basename",
                    "interval": 3600, "stop_after": 0, "emin": -20, "emax": 50,
                    "standard": "cu_000",
                }),
            ),
            (
                "wavelet",
                json!({"kweight": 2, "rmin": 1, "rmax": 4, "nr": 32, "bandwidth": 1}),
            ),
            ("wavelet", json!({"rmin": 0.5, "rmax": 6})),
            (
                "xanes",
                json!({
                    "spectrum": "cu_000", "array": "norm", "rlo": 8950, "rhi": 9050,
                    "cursor": "x_at_y", "y": 0.5, "arctan": true, "amp": 1, "center": 8980,
                    "sigma": 1, "slope": 0, "intercept": 0,
                }),
            ),
        ]
    }

    /// The first of [`examples_with`](Self::examples_with).
    fn example_with(&self, tool: &str, path: &str, v: &serde_json::Value) -> serde_json::Value {
        self.examples_with(tool, path, v).swap_remove(0)
    }

    /// The [`examples`](Self::examples) that give `path` of `tool`, with `v`
    /// for it: at least one.
    fn examples_with(
        &self,
        tool: &str,
        path: &str,
        v: &serde_json::Value,
    ) -> Vec<serde_json::Value> {
        let examples = self.examples();
        let of_tool = examples.iter().filter(|(t, _)| *t == tool);
        let calls: Vec<_> = of_tool
            .filter_map(|(_, args)| call_with(args, path, v))
            .collect();
        assert!(!calls.is_empty(), "no example call gives {tool} {path}");
        calls
    }

    /// Calls the tool, frames running until it answers. Its answer tells each
    /// error it logs, the reason on a line of the item's, or says how many more
    /// there are.
    fn call(&mut self, tool: &str, args: &serde_json::Value) -> Result<String, String> {
        let ctx = self.h.ctx.clone();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        self.h.state_mut().status.clear();
        let answer = self.client.call(tool, args, |req| match req {
            Some(req) => self.h.state_mut().handle_mcp_request(req, &ctx),
            None => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "{tool} {args}: no answer"
                );
                self.h.step();
            }
        });
        let (Ok(told) | Err(told)) = &answer;
        let log = self.h.state().status.text(None);
        let errors = log.lines().filter_map(|l| l.strip_prefix("ERROR: "));
        let tells = |error: &str| {
            told.contains(error)
                || error.split_once(": ").is_some_and(|(item, why)| {
                    told.lines().any(|l| l.starts_with(item) && l.contains(why))
                })
        };
        let untold: Vec<&str> = errors.filter(|e| !tells(e)).collect();
        assert!(
            untold.is_empty() || told.contains(&format!("… and {} more, each in", untold.len())),
            "{tool} {args}\nlogs {untold:?}\nand does not tell it: {told}"
        );
        answer
    }

    /// Calls the tool, draws what it made of it, and puts the groups, the
    /// settings and the path list back.
    fn call_and_undo(&mut self, tool: &str, args: &serde_json::Value) -> Result<String, String> {
        let app = self.h.state();
        let (session, reduction) = (app.session.clone(), app.reduction.clone());
        if tool == "pca" {
            let train = json!({
                "action": "train", "training": ["cu_000", "cu_001", "cu_002"], "emin": 8950,
                "emax": 9100,
            });
            self.call("pca", &train).unwrap();
        }
        let answer = self.call(tool, args);
        self.h.step();
        let app = self.h.state_mut();
        (app.session, app.reduction) = (session, reduction);
        if app.feffit.path_count() == 0 {
            self.call(
                "add_path",
                &json!({"path": self.dir.join("feff/feff0001.dat")}),
            )
            .unwrap();
        }
        self.set_windows(false);
        answer
    }

    /// The windows that are open, and the settings, groups and results as the
    /// tools tell them.
    fn settings(&mut self) -> Vec<String> {
        let app = self.h.state_mut();
        let mut out: Vec<String> = crate::mcp::WINDOW_NAMES
            .iter()
            .filter(|w| *app.mcp_window_slot(w).unwrap().0)
            .map(|w| format!("{w} open"))
            .collect();
        out.push(serde_json::to_string(&Prefs::capture(app)).unwrap());
        out.push(app.tab.label().to_owned());
        out.push(app.data_text());
        out.extend(app.mcp_results_text().lines().map(str::to_owned));
        out
    }

    /// [`settings`](Self::settings), the groups' data, and all that every tab
    /// and window shows but the log, the windows closed again.
    fn everything(&mut self) -> Vec<String> {
        let mut out = self.settings();
        let app = self.h.state_mut();
        out.extend(
            app.session
                .groups
                .iter()
                .map(|g| serde_json::to_string(g).unwrap()),
        );
        // A refusal has its place on the status line and in the log.
        app.status = Default::default();
        let tab = app.tab;
        for t in Tab::ALL {
            self.h.state_mut().tab = t;
            self.h.step();
            self.shown(&mut out);
        }
        self.h.state_mut().tab = tab;
        self.set_windows(true);
        self.h.step();
        self.shown(&mut out);
        self.set_windows(false);
        out
    }

    /// [`settings`](Self::settings), and all that the tool's window shows.
    fn window_of(&mut self, tool: &str) -> Vec<String> {
        let mut out = self.settings();
        self.h.state_mut().status = Default::default();
        self.set_windows(false);
        if let Ok((open, _)) = self.h.state_mut().mcp_window_slot(tool) {
            *open = true;
        }
        self.h.step();
        self.shown(&mut out);
        self.set_windows(false);
        out
    }

    /// All that is drawn, a line a widget.
    fn shown(&self, out: &mut Vec<String>) {
        fn walk(node: egui_kittest::Node<'_>, out: &mut Vec<String>) {
            let n = node.accesskit_node();
            out.push(format!(
                "{:?} {:?} {:?} {:?} {:?} {:?}",
                n.role(),
                n.label(),
                n.value(),
                n.numeric_value(),
                n.toggled(),
                n.is_selected()
            ));
            node.children().for_each(|c| walk(c, out));
        }
        walk(self.h.root(), out);
    }

    /// What is wrong with the answer to the call `then` made after `first`
    /// and after the groups `first` gives as `arg` went through `lose`.
    fn kept_group(
        &mut self,
        tool: &str,
        first: &serde_json::Value,
        arg: &str,
        then: &serde_json::Value,
        lose: fn(&mut XasGroup),
    ) -> Option<String> {
        let app = self.h.state();
        let start = (app.session.clone(), app.reduction.clone());
        let named = &first[arg];
        let prepare = |bench: &mut Self, lose: Option<fn(&mut XasGroup)>| {
            let app = bench.h.state_mut();
            (app.session, app.reduction) = start.clone();
            if tool == "pca" {
                let train = json!({"action": "train", "training": ["cu_000", "cu_002"]});
                bench.call(tool, &train).unwrap();
            }
            if tool == "watcher" {
                let _ = bench.call(tool, &json!({"action": "stop"}));
            }
            bench.call(tool, first).unwrap();
            bench.set_windows(false);
            let session = &mut bench.h.state_mut().session;
            for i in 0..session.groups.len() {
                let label = json!(session.groups[i].label);
                let is_named = *named == label;
                let is_named = is_named || named.as_array().is_some_and(|n| n.contains(&label));
                if let Some(lose) = lose.filter(|_| is_named) {
                    session.change(i, lose);
                }
            }
        };
        prepare(self, Some(lose));
        let wrong = match self.call(tool, then) {
            Err(_) => {
                let mut change = |frames: usize| {
                    prepare(self, Some(lose));
                    let before = (0..frames).map(|_| self.window_of(tool)).last().unwrap();
                    let refused = self.call(tool, then).unwrap_err();
                    let now = self.window_of(tool);
                    (now != before).then(|| format!("{refused}\n  {}", changed(&before, &now)))
                };
                // The window finds its place over a few frames.
                change(1).and_then(|_| change(4))
            }
            Ok(said) => {
                prepare(self, None);
                let whole = self.call(tool, then);
                let refused = (whole.as_ref() != Ok(&said)).then(|| {
                    let mut given = then.clone();
                    given[arg] = named.clone();
                    prepare(self, Some(lose));
                    self.call(tool, &given).err()
                });
                let refused = refused.flatten();
                refused.map(|why| format!("{said}\n  given: {why}\n  whole: {whole:?}"))
            }
        };
        let app = self.h.state_mut();
        (app.session, app.reduction) = start;
        wrong
    }

    fn set_windows(&mut self, open: bool) {
        let app = self.h.state_mut();
        for w in crate::mcp::WINDOW_NAMES {
            *app.mcp_window_slot(w).unwrap().0 = open;
        }
    }
}

/// The first lines that only one of the two has.
fn changed(before: &[String], now: &[String]) -> String {
    let only = |a: &[String], b: &[String], sign: &str| -> Vec<String> {
        let new = a.iter().filter(|l| !b.contains(l));
        new.map(|l| format!("{sign} {l:.300}")).take(4).collect()
    };
    [only(before, now, "-"), only(now, before, "+")]
        .concat()
        .join("\n  ")
}

/// The calls that must be refused, tool by tool, each with what its refusal
/// must say; none may change anything. What the windows show is looked at once
/// for a few tools, drawing them all being slow.
fn assert_refused(bench: &mut ToolBench, calls: Vec<(String, serde_json::Value, String)>) {
    let mut wrong = Vec::new();
    // The windows find their places over a few frames.
    bench.everything();
    bench.everything();
    let mut everything = bench.everything();
    let mut settings = bench.settings();
    let mut tools = Vec::new();
    let mut calls = calls.into_iter().peekable();
    while let Some((tool, args, says)) = calls.next() {
        match bench.call(&tool, &args) {
            Ok(took) => wrong.push(format!("{tool} {args} is taken: {took:.200}")),
            Err(e) if !e.to_lowercase().contains(&says) => {
                wrong.push(format!(
                    "{tool} {args}: the refusal does not name {says:?}: {e}"
                ));
            }
            Err(_) => {}
        }
        let now = bench.settings();
        if now != settings {
            wrong.push(format!(
                "{tool} {args} changed\n  {}",
                changed(&settings, &now)
            ));
            settings = now;
        }
        if calls.peek().is_none_or(|(next, ..)| *next != tool) {
            tools.push(tool);
        }
        if tools.len() == 8 || calls.peek().is_none() {
            let now = bench.everything();
            if now != everything {
                wrong.push(format!(
                    "one of {tools:?} changed\n  {}",
                    changed(&everything, &now)
                ));
                bench.everything();
                everything = bench.everything();
            }
            settings = bench.settings();
            tools.clear();
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A reply names the gaps of the Autobk graph once, as the window does, when
/// they are not those it showed at the call or the call picked the graph; else
/// it names none. The calls are those of every tool, and more of the ones that
/// change the current group, the groups or the graph.
#[test]
fn sweep_names_the_gaps_a_call_leaves_the_autobk_graph_with() {
    use std::collections::BTreeSet;
    let mut bench = ToolBench::new("sweepgaps");
    measure_again(&mut bench.h, 0, 30, 3);
    measure_again(&mut bench.h, 1, 40, 3);
    bench.call("run_multi_autobk", &json!({})).unwrap();
    let [project, scan] = ["dwelt.prj", "raw.dat"].map(|name| bench.dir.join(name));
    let save = json!({"action": "save", "path": project});
    bench.call("athena", &save).unwrap();

    let mut calls = bench.examples();
    calls.retain(|(tool, _)| *tool != "screenshot");
    let start = json!({"dir": bench.dir, "clear": true, "stage": ["raw.dat"], "start": true});
    let two = ["cu_000", "cu_001"];
    let difference = json!({"standard": two[0], "data": two[1], "make_group": true});
    calls.extend([
        ("about", json!({})),
        ("get_results", json!({})),
        ("set_theme", json!({"dark": true})),
        ("run_autobk", json!({})),
        ("run_multi_autobk", json!({})),
        ("load_data", json!({"path": scan})),
        ("open_data", start),
        ("athena", json!({"action": "open", "path": project})),
        ("data", json!({"current": 0})),
        ("data", json!({"current": 2})),
        ("data", json!({"check": "none"})),
        ("data", json!({"clear_all": true})),
        ("select_groups", json!({"indices": [1, 2]})),
        ("select_groups", json!({"indices": [2]})),
        ("select_groups", json!({"indices": [9]})),
        ("remove_groups", json!({"indices": [2]})),
        ("remove_groups", json!({"indices": [0, 1]})),
        ("deglitch", json!({"nsig": 3, "apply": true})),
        (
            "align",
            json!({"mode": "calibrate", "group": two[0], "from": 8979, "to": 8985}),
        ),
        ("merge", json!({"groups": two, "make_group": true})),
        ("difference", difference),
        ("set_graph", json!({"graph": "XMU' + XMU''"})),
        (
            "set_graph",
            json!({"graph": "BKG(E)''", "show_all_groups": true}),
        ),
        ("set_graph", json!({"graph": "none"})),
        ("set_tab", json!({"tab": "Autobk"})),
        ("set_tab", json!({"tab": "none"})),
    ]);
    for tool in crate::mcp::TestClient::tools() {
        let called = calls.iter().any(|(t, _)| *t == tool.name);
        assert!(called || tool.name == "screenshot", "{}", tool.name);
    }

    let gaps = |bench: &mut ToolBench| -> Option<String> {
        bench.set_windows(false);
        bench.h.step();
        let mut lines = (bench.h).query_all_by_label_contains(" has no derivative at ");
        let line = lines.next()?.accesskit_node().value();
        assert!(lines.next().is_none());
        line
    };
    let app = bench.h.state();
    let kept = (app.session.clone(), app.reduction.clone());
    let mut wrong = Vec::new();
    let mut names = BTreeSet::new();
    for (graph, current, reduced) in [
        (GraphType::MuDeriv, 0, true),
        (GraphType::BkgEDeriv, 1, false),
    ] {
        let reset = |bench: &mut ToolBench| {
            let app = bench.h.state_mut();
            (app.session, app.reduction) = kept.clone();
            app.session.current = Some(current);
            if !reduced {
                app.session.change(current, XasGroup::clear_derived);
            }
            (app.tab, app.reduction.graph) = (Tab::Autobk, graph);
            (app.show_all_groups, app.feffit_show_all_fits) = (false, false);
        };
        reset(&mut bench);
        let before = gaps(&mut bench);
        assert_eq!(before.is_some(), reduced);
        for (tool, args) in &calls {
            reset(&mut bench);
            let answer = bench.call(tool, args);
            let now = gaps(&mut bench);
            let picks = ["set_graph", "set_tab"].contains(tool) && answer.is_ok();
            let news = now.as_deref().filter(|_| picks || now != before);
            let (Ok(told) | Err(told)) = answer;
            let lines = told.lines();
            let named = lines.filter_map(|l| l.strip_prefix("in the Autobk graph: "));
            if !named.eq(news) {
                let graph = graph.label();
                wrong.push(format!("{tool} {args} on {graph}: {news:?}\n{told}"));
            }
            names.extend(news.map(|_| *tool));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    for tool in [
        "align",
        "athena",
        "data",
        "edit_mu",
        "merge",
        "remove_groups",
        "run_autobk",
        "run_multi_autobk",
        "select_groups",
        "set_e0",
        "set_graph",
        "set_tab",
    ] {
        assert!(names.contains(tool), "{tool} brought no gaps");
    }
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// Every number of every tool: one outside its field's range is refused by
/// the argument's name, and the call changes nothing.
#[test]
fn sweep_refuses_numbers_outside_their_fields_range() {
    let mut bench = ToolBench::new("sweeprefuse");
    let mut calls = Vec::new();
    for arg in number_args() {
        let Some((lo, hi)) = arg.range else {
            continue;
        };
        let step = |v: f64| (v.abs() * 1e-6).max(1e-9);
        let values = if arg.whole {
            vec![
                json!(lo as i64 - 1),
                json!((hi as u64).saturating_add(1)),
                json!(i64::MIN),
                json!(u64::MAX),
                json!(lo + 0.5),
                json!(-1e300),
                json!(1e300),
            ]
        } else {
            vec![
                json!(lo - step(lo)),
                json!(hi + step(hi)),
                json!(-1e300),
                json!(1e300),
            ]
        };
        for v in values {
            let f = v.as_f64().unwrap_or(f64::INFINITY);
            if (lo..=hi).contains(&f) && (!arg.whole || f.fract() == 0.0) {
                continue;
            }
            let args = bench.example_with(&arg.tool, &arg.path, &v);
            calls.push((arg.tool.clone(), args, arg.named.clone()));
        }
    }
    assert_refused(&mut bench, calls);
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// Every number of every tool that has a range: both ends of it are taken.
#[test]
fn sweep_takes_both_ends_of_a_fields_range() {
    let mut bench = ToolBench::new("sweeptake");
    let mut wrong = Vec::new();
    for arg in number_args() {
        let NumberArg { tool, path, .. } = &arg;
        let values = match arg.range {
            Some((lo, hi)) if arg.whole => [json!(lo as i64), json!(hi as u64)],
            Some((lo, hi)) => [json!(lo), json!(hi.min(1e300))],
            None => continue,
        };
        for v in values {
            let mut refusals = Vec::new();
            for args in bench.examples_with(tool, path, &v) {
                match bench.call_and_undo(tool, &args) {
                    Ok(_) => {
                        refusals.clear();
                        break;
                    }
                    Err(e) => refusals.push(e),
                }
            }
            if !refusals.is_empty() {
                wrong.push(format!("{tool} {path} {v} is refused: {refusals:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// Every number of every tool that any number is right for: one of any size
/// is answered, and the app draws what it makes of it.
#[test]
fn sweep_draws_numbers_of_any_size() {
    let mut bench = ToolBench::new("sweepsize");
    for NumberArg { tool, path, .. } in number_args().iter().filter(|a| a.range.is_none()) {
        for v in [json!(-1e300), json!(1e300)] {
            for args in bench.examples_with(tool, path, &v) {
                let _ = bench.call_and_undo(tool, &args);
            }
        }
    }
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// Every string of every tool: one that names nothing its field holds is
/// refused, quoted, and the call changes nothing, but for those [`FREE`] lets
/// be any text.
#[test]
fn sweep_refuses_strings_that_name_nothing() {
    let mut bench = ToolBench::new("sweepstring");
    let nothing = json!(bench.dir.join("no such").join("thing"));
    let calls = all_tool_args()
        .into_iter()
        .filter(|(tool, path, schema)| is_a(schema, "string") && !is_free(tool, path))
        .map(|(tool, path, _)| {
            let args = bench.example_with(&tool, &path, &nothing);
            let says = match (tool.as_str(), path.as_str()) {
                ("watcher", "dir") => "directory does not exist",
                _ => "no such",
            };
            (tool, args, says.to_owned())
        })
        .collect();
    assert_refused(&mut bench, calls);
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// Every argument of every tool that names a group, as its example does: a
/// label two of the loaded groups have is refused with their indices, and the
/// call changes nothing.
#[test]
fn sweep_refuses_a_label_two_groups_share() {
    let mut bench = ToolBench::new("sweeptwins");
    let twins = ["a", "b"].map(|d| bench.dir.join(d).join("twin.dat"));
    for (path, x) in twins.iter().zip([0.2, 0.6]) {
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        std::fs::write(path, cu_mixture(x)).unwrap();
    }
    bench.call("load_data", &json!({"paths": twins})).unwrap();
    bench.call("run_multi_autobk", &json!({})).unwrap();
    let labels: Vec<String> = (bench.h.state().session.groups.iter())
        .map(|g| g.label.clone())
        .collect();
    assert_eq!(labels[3..], ["twin", "twin"]);

    let mut calls = Vec::new();
    for (tool, path, schema) in all_tool_args() {
        // A graph numbers the labels its curves repeat.
        if !is_a(&schema, "string") || (tool.as_str(), path.as_str()) == ("graph", "label") {
            continue;
        }
        let at = format!("/{}", path.replace("[]", "/0").replace('.', "/"));
        for (_, args) in bench.examples().iter().filter(|(t, _)| *t == tool) {
            let named = args.pointer(&at).and_then(|v| v.as_str());
            if named.is_some_and(|v| labels.iter().any(|l| l == v)) {
                let args = call_with(args, &path, &json!("twin")).unwrap();
                calls.push((tool.clone(), args, "groups [3, 4] are labelled".to_owned()));
            }
        }
    }
    assert_refused(&mut bench, calls);
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// Each argument of each tool that names groups, left out of a call after one
/// that gave it and after its groups lost their norm, χ and E0, or their μ(E)
/// too: a refusal leaves the tool's window as it was, and a call refused with
/// the groups given is refused with them kept, unless it reads nothing of
/// what they lost and so answers as before.
#[test]
fn sweep_checks_a_group_kept_from_a_call_before() {
    type Lose = fn(&mut XasGroup);
    let lost: [(&str, Lose); 2] = [
        ("all but μ(E)", XasGroup::clear_derived),
        ("all", |g| {
            g.clear_derived();
            (g.energy, g.mu, g.reference) = (Vec::new(), Vec::new(), None);
        }),
    ];
    // (tool, the call that gives the groups, their argument, the calls after)
    type Kept = (String, serde_json::Value, String, Vec<serde_json::Value>);
    let kept = |bench: &ToolBench| -> Vec<Kept> {
        let mut out = Vec::new();
        for tool in crate::mcp::XafsMcp::tool_router().list_all() {
            let properties = tool.input_schema.get("properties");
            let properties = properties.and_then(serde_json::Value::as_object);
            let of_groups = (properties.into_iter().flatten())
                .filter(|(_, schema)| schema.to_string().contains("GroupRef"));
            let examples = bench.examples();
            let examples = examples.iter().filter(|(t, _)| *t == tool.name);
            for (arg, _) in of_groups {
                let mut after: Vec<serde_json::Value> = Vec::new();
                for (_, example) in examples.clone() {
                    let mut then = example.clone();
                    let args = then.as_object_mut().unwrap();
                    args.remove(arg);
                    let mut on = args.clone();
                    // A switch left out does what it does by itself.
                    on.retain(|_, v| *v != json!(false));
                    for then in [then, on.into()] {
                        if !after.contains(&then) {
                            after.push(then);
                        }
                    }
                }
                let before = out.len();
                for (_, first) in examples.clone().filter(|(_, e)| e.get(arg).is_some()) {
                    let tool = tool.name.to_string();
                    out.push((tool, first.clone(), arg.clone(), after.clone()));
                }
                assert!(out.len() > before, "{}: no example gives {arg}", tool.name);
            }
        }
        out
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let wrong: Vec<String> = std::thread::scope(|s| {
        let runs: Vec<_> = (0..3)
            .map(|n| {
                let (next, kept) = (&next, &kept);
                s.spawn(move || {
                    let mut bench = ToolBench::new(&format!("sweepkept{n}"));
                    let mut wrong = Vec::new();
                    let kept = kept(&bench);
                    while let Some((tool, first, arg, after)) =
                        kept.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                    {
                        for (what, lose) in lost {
                            for then in after {
                                let why = bench.kept_group(tool, first, arg, then, lose);
                                wrong.extend(why.map(|why| {
                                    format!("{tool} {first}, {arg} lost {what}, then {then}: {why}")
                                }));
                            }
                        }
                    }
                    std::fs::remove_dir_all(&bench.dir).unwrap();
                    wrong
                })
            })
            .collect();
        runs.into_iter().flat_map(|r| r.join().unwrap()).collect()
    });
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// A watch that aligns is neither started nor made to look for scans while the
/// standard picked before has no μ(E).
#[test]
fn a_watch_checks_the_standard_kept_from_a_call_before() {
    let mut bench = ToolBench::new("watchkept");
    let watch = |action: &str, align: bool| {
        json!({
            "action": action, "dir": bench.dir, "pattern": "cu", "interval": 3600,
            "align": align,
        })
    };
    let [start, start_alone, check, check_alone] = [
        ("start", true),
        ("start", false),
        ("check", true),
        ("check", false),
    ]
    .map(|(action, align)| watch(action, align));
    let pick = json!({"action": "status", "standard": "cu_000"});
    bench.call("watcher", &pick).unwrap();
    bench.h.state_mut().session.change(0, |g| {
        g.clear_derived();
        (g.energy, g.mu) = (Vec::new(), Vec::new());
    });
    let why = "group 0 \"cu_000\" has no μ(E)";
    assert_eq!(bench.call("watcher", &start).unwrap_err(), why);
    assert_eq!(
        bench.call("watcher", &json!({"action": "status"})).unwrap(),
        "not watching"
    );
    bench.call("watcher", &start_alone).unwrap();
    assert_eq!(bench.call("watcher", &check).unwrap_err(), why);
    bench.call("watcher", &check_alone).unwrap();
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// Of two groups with one label, the index names the one meant; a label all
/// numbers stays a label.
#[test]
fn an_index_names_one_of_the_groups_that_share_a_label() {
    let files = [("1.dat", CU_XMU), ("a/1.dat", CU_XMU), ("b/0.dat", CU_XMU)];
    let dir = folder("indexnames", &[]);
    for (name, text) in files {
        std::fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
        std::fs::write(dir.join(name), text).unwrap();
    }
    let mut h = harness();
    load(&mut h, &files.map(|(name, _)| dir.join(name)));
    let mut to_xanes = |group: serde_json::Value| {
        let args = serde_json::from_value(json!({"to": "xanes", "groups": [group]})).unwrap();
        let told = output_files::ask(&mut h, |reply| crate::mcp::McpRequest::DataType {
            args,
            reply,
        });
        let groups = &mut h.state_mut().session.groups;
        let xanes = |g: &XasGroup| g.data_type == feffit::xasdata::DataType::Xanes;
        let changed: Vec<usize> = (0..groups.len()).filter(|&i| xanes(&groups[i])).collect();
        (told.map(|_| ()), changed)
    };
    let shared = "groups [0, 1] are labelled \"1\": give the index of the one meant";
    assert_eq!(to_xanes(json!("1")), (Err(shared.to_owned()), vec![]));
    assert_eq!(to_xanes(json!("0")), (Ok(()), vec![2]));
    assert_eq!(to_xanes(json!(1)), (Ok(()), vec![1, 2]));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A column label a file repeats is refused as a group's is; one that only
/// differs in case from another is its own.
#[test]
fn an_index_names_one_of_the_columns_that_share_a_label() {
    let text = "# energy i0 I0 if if\n8900 1 2 3 4\n8901 1 2 3 4\n8902 1 2 3 5\n";
    let dir = folder("columntwins", &[("scan.dat", text)]);
    let mut h = harness();
    let mut open = |i0: &str, channel: &str| {
        let args = json!({
            "dir": dir, "clear": true, "stage": ["scan.dat"], "mode": "fluorescence",
            "energy": "energy", "i0": i0, "channels": [channel],
        });
        let args = Box::new(serde_json::from_value(args).unwrap());
        output_files::ask(&mut h, |reply| crate::mcp::McpRequest::OpenData {
            args,
            reply,
        })
    };
    let shared = "channels: columns [3, 4] are labelled \"if\": give the index of the one meant";
    for given in ["if", "IF"] {
        let e = open("I0", given).unwrap_err();
        assert!(
            e.contains(&shared.replace("\"if\"", &format!("{given:?}"))),
            "{e}"
        );
    }
    let told = open("I0", "4").unwrap();
    assert!(
        told.contains("i0 2:I0") && told.contains("4:if") && !told.contains("3:if"),
        "{told}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// What [`sweep_a_call_changes_only_the_field_it_gives`] leaves out, the tool
/// or the arguments named: none is a field of a tab or a window, or giving it
/// does more than set it.
const NO_FIELD: &[(&str, &[&str], &str)] = {
    const ACTS: &str = "works on the groups, the paths or files";
    const SHOWS: &str = "shows another thing, or shows it otherwise";
    const TELLS: &str = "tells what there is";
    const OF_THE_CALL: &str = "takes its values for the call alone";
    const DOES: &str = "a button, a file or what a button is to work on";
    const PICKS: &str = "by its text sets more: what is picked has values of its own";
    const ONE: &str = "one value alone is in its range here";
    &[
        ("add_path", &[], ACTS),
        ("athena", &[], ACTS),
        ("close_window", &[], SHOWS),
        ("data", &[], ACTS),
        ("deglitch", &[], OF_THE_CALL),
        ("edit_mu", &[], OF_THE_CALL),
        ("feffit_file", &[], ACTS),
        ("get_results", &[], TELLS),
        ("graph", &[], SHOWS),
        ("load_data", &[], ACTS),
        ("log", &[], TELLS),
        ("open_window", &[], SHOWS),
        ("remove_groups", &[], ACTS),
        ("remove_paths", &[], ACTS),
        ("run_autobk", &[], ACTS),
        ("run_feff", &[], "its other backend is a program to install"),
        ("run_multi_autobk", &[], ACTS),
        ("screenshot", &[], TELLS),
        ("select_groups", &[], ACTS),
        ("set_tab", &[], SHOWS),
        ("set_theme", &[], SHOWS),
        ("set_zoom", &[], SHOWS),
        ("theory", &[], ACTS),
        ("time_resolved", &[], ACTS),
        ("align", &["apply"], DOES),
        (
            "align",
            &["compare"],
            "no group here has the foil it asks for",
        ),
        (
            "align",
            &["mode", "group", "from", "to"],
            "calibrating moves the group, and `from` with it",
        ),
        ("data_type", &["groups"], DOES),
        ("difference", &["make_group"], DOES),
        ("feffit_batch", &["action"], DOES),
        ("folders", &["sub_base"], "the other folders are made in it"),
        ("group_values", &["save"], DOES),
        ("insitu_map", &["file", "save"], DOES),
        (
            "insitu_map",
            &["channel", "reference"],
            "by its text a map built has no reference",
        ),
        (
            "insitu_map",
            &["scan", "x"],
            "picks a cell of the map, as a click does",
        ),
        ("lcf", &["run", "save", "series"], DOES),
        ("lcf", &["target"], PICKS),
        ("mback", &["run"], DOES),
        ("mback", &["spectrum"], PICKS),
        ("open_data", &["clear", "stage", "start", "unstage"], DOES),
        ("open_data", &["dir"], "the folder shown, which is no input"),
        ("open_data", &["energy"], PICKS),
        (
            "open_data",
            &["header_lines"],
            "the columns are named by the last of these lines",
        ),
        (
            "open_data",
            &["number_outputs"],
            "its window has no input for it",
        ),
        ("pca", &["action"], DOES),
        ("peak_fit", &["fit", "groups", "save"], DOES),
        ("plot_data", &["action"], DOES),
        ("plot_sites", &["path_idx", "shell_count"], ONE),
        (
            "plot_sites",
            &["reset_view", "viewpoint"],
            "turns the view, as a drag does",
        ),
        ("rebin", &["groups", "make_group"], DOES),
        ("self_absorption", &["group"], PICKS),
        ("self_absorption", &["make_group"], DOES),
        ("set_e0", &["groups"], DOES),
        (
            "set_params",
            &["feffit.params[].name"],
            "tells which parameter the others are of",
        ),
        ("set_path", &["index"], "tells which path the others are of"),
        ("set_path", &["init", "select"], DOES),
        ("set_path", &["s02"], "shown as text, which is no input"),
        ("watcher", &["action"], DOES),
        ("watcher", &["dir"], "the folder shown, which is no input"),
        ("xanes", &["cursor", "y"], DOES),
        ("xanes", &["spectrum"], PICKS),
    ]
};

/// What every call of a tool gives in
/// [`sweep_a_call_changes_only_the_field_it_gives`]: left out, these say
/// something else than "as it was", as their texts tell, or run what is slow.
const GIVEN_ALWAYS: &[(&str, &str)] = &[
    ("align", r#"{"mode": "align", "apply": false}"#),
    ("data_type", r#"{"scope": "current", "groups": null}"#),
    ("difference", r#"{"mode": "difference"}"#),
    ("insitu_map", r#"{"channel": "xanes", "reference": null}"#),
    ("lcf", r#"{"run": false}"#),
    ("mback", r#"{"run": false}"#),
    ("peak_fit", r#"{"fit": false}"#),
    ("set_e0", r#"{"scope": "current", "groups": null}"#),
    ("watcher", r#"{"action": "status"}"#),
];

/// The calls, of the tool named second, a tool's fields are there after.
const THERE_AFTER: &[(&str, &str, &str)] = &[
    (
        "pca",
        "pca",
        r#"{"action": "train", "training": ["cu_000", "cu_001", "cu_002"]}"#,
    ),
    ("plot_data", "plot_data", r#"{"action": "send_fit"}"#),
    (
        "plot_sites",
        "build_feff_inp",
        r#"{"space_group": 225, "cluster_size": 3}"#,
    ),
];

/// The number fields of a tool that show what it found, not what was entered.
const FOUND: &[(&str, &[&str], &str)] = &[
    (
        "align",
        &["cu_001", "cu_002"],
        "the shifts the alignment found",
    ),
    (
        "insitu_map",
        &["min", "max"],
        "the colors' range, set to the map's",
    ),
];

/// The switches that start number fields at the current group's values when they
/// go off, as they do by hand, and these fields.
const STARTS: &[(&str, &[&str])] = &[
    ("autobk.e0_auto", &["Autobk eV"]),
    ("autobk.edge_step_auto", &["Autobk step"]),
    (
        "autobk.pre_norm_auto",
        &[
            "Autobk Pre1",
            "Autobk Pre2",
            "Autobk Nor1",
            "Autobk Nor2",
            "Autobk Nnorm",
        ],
    ),
];

/// Another value than `v` for a text or a list, `None` when none is known.
fn another_text(tool: &str, path: &str, v: &serde_json::Value) -> Option<serde_json::Value> {
    if is_free(tool, path) {
        return Some(json!(format!("{}*2", v.as_str()?)));
    }
    // What a list or a text takes, by its tool where the text alone does not tell.
    let list = |text: &str| -> serde_json::Value { serde_json::from_str(text).unwrap() };
    Some(match (tool, path, v.as_str()) {
        ("align", "data", _) => list(r#"["cu_001", "cu_002"]"#),
        ("build_feff_inp", "sites", _) => list(
            r#"[{"element": "Cu", "x": 0, "y": 0, "z": 0}, {"element": "O", "x": 0.5, "y": 0.5, "z": 0.25}]"#,
        ),
        ("feffit_batch", "items", _) => list(r#"["n"]"#),
        ("ion_chamber", "gases", _) => {
            list(r#"[{"name": "argon", "frac": 1}, {"name": "helium", "frac": 0.5}]"#)
        }
        ("lcf", "standards", _) => list(r#"["cu_000", "cu_001", "cu_002"]"#),
        ("merge", "groups", _) => list(r#"["cu_000", "cu_001"]"#),
        ("open_data", "channels", _) => list(r#"["1"]"#),
        ("pca", "training", _) => list(r#"["cu_000", "cu_001"]"#),
        ("peak_fit", "lineshapes", _) => {
            let mut v = v.clone();
            v[0]["height"] = json!(2);
            v
        }
        ("folders", ..) => json!(format!("{}2", v.as_str()?)),
        ("merge", "standard", _) => json!("cu_000"),
        ("merge", "space", _) => json!("norm"),
        ("difference", "form", _) => json!("norm"),
        ("data_type", "to", Some("mu")) => json!("xanes"),
        ("data_type", "to", _) => json!("mu"),
        ("data_type" | "set_e0", "scope", _) => json!("all"),
        ("set_e0", "method", Some("default")) => json!("fraction"),
        ("set_e0", "method", _) => json!("default"),
        ("open_data", "iref", _) => json!("none"),
        ("open_data", "energy" | "i0" | "it" | "mu", _) => json!("3"),
        ("open_data", "energy_unit", _) => json!("keV"),
        ("open_data", "mode", Some("transmission")) => json!("raw"),
        ("open_data", "mode", _) => json!("transmission"),
        (_, _, Some("cu_000" | "cu_001")) => json!("cu_002"),
        (_, _, Some("norm")) => json!("flat"),
        (_, _, Some("K")) => json!("L3"),
        (_, _, Some("Cu")) => json!("Fe"),
        (_, _, Some("Fe")) => json!("Cu"),
        (_, _, Some("R")) => json!("k"),
        (_, _, Some("r")) => json!("k"),
        (_, _, Some("mag")) => json!("re"),
        (_, _, Some("fit")) => json!("nofit"),
        (_, _, Some("nofit")) => json!("fit"),
        (_, _, Some("vary" | "expr")) => json!("fixed"),
        (_, _, Some("set")) => json!("guess"),
        (_, _, Some("guess")) => json!("set"),
        (_, _, Some("importance")) => json!("edge_step"),
        (_, _, Some("difference")) => json!("log_ratio"),
        (_, _, Some("log_ratio")) => json!("difference"),
        (_, _, Some("booth")) => json!("troger"),
        (_, _, Some("CuFeO2")) => json!("CuFeS2"),
        (_, _, Some("Fe2O3")) => json!("CuO"),
        (_, _, Some("k.chi")) => json!("r.chi"),
        ("plot_data", "view", _) => json!("3D lines"),
        (_, _, Some("basename")) => json!("wildcard"),
        (_, _, Some("e0")) => json!("edge_step"),
        (_, _, Some("all")) => json!("checked"),
        (_, _, Some("*K.CHI")) => json!("*R.CHI"),
        _ => return None,
    })
}

/// Another value than `v` in a number's range, `None` when there is none.
fn another_number(v: f64, whole: bool, range: Option<(f64, f64)>) -> Option<serde_json::Value> {
    let (lo, hi) = range.unwrap_or((f64::NEG_INFINITY, f64::INFINITY));
    let to = [v + 1.0, v * 1.25, v - 1.0, v * 0.8]
        .into_iter()
        .find(|to| (lo..=hi).contains(to) && *to != v && (!whole || to.fract() == 0.0))?;
    Some(if whole { json!(to as i64) } else { json!(to) })
}

/// The place in a call of the argument at `path`, the first of a list's.
fn pointer(path: &str) -> String {
    format!("/{}", path.replace("[]", "/0").replace('.', "/"))
}

/// The arguments a call has to give with the one at `path`: those the schema
/// requires on the way to it.
fn required_with(root: &serde_json::Value, path: &str) -> Vec<String> {
    let read = |s: &serde_json::Value| -> serde_json::Value {
        let any = s["anyOf"].as_array().into_iter().flatten();
        let s = any.into_iter().find(|s| s["type"] != "null").unwrap_or(s);
        match s["$ref"].as_str() {
            Some(r) => root["$defs"][r.trim_start_matches("#/$defs/")].clone(),
            None => s.clone(),
        }
    };
    let (mut at, mut way, mut out) = (root.clone(), String::new(), Vec::new());
    for key in path.split('.') {
        let required = at["required"].as_array().into_iter().flatten();
        out.extend(required.map(|r| format!("{way}{}", r.as_str().unwrap())));
        way += &format!("{key}.");
        at = read(&at["properties"][key.trim_end_matches("[]")]);
        if key.ends_with("[]") {
            at = read(&at["items"]);
        }
    }
    out
}

/// Gives the call `args` the value `v` at `path`.
fn give(args: &mut serde_json::Value, path: &str, v: &serde_json::Value) {
    let mut at = args;
    for key in path.split('.') {
        at = &mut at[key.trim_end_matches("[]")];
        if key.ends_with("[]") {
            if at.is_null() {
                *at = json!([{}]);
            }
            at = &mut at[0];
        }
    }
    *at = v.clone();
}

/// A field for [`sweep_a_call_changes_only_the_field_it_gives`].
struct Field {
    path: String,
    /// Its value in the example call, and the other one it is given.
    is: serde_json::Value,
    to: serde_json::Value,
    /// Others may be off the screen, or greyed, while it holds `to`.
    hides: bool,
}

/// What a user can enter in a tab and its window: each input by its role,
/// label and place among its like, with what it holds.
type Inputs = std::collections::BTreeMap<(&'static str, String, usize), String>;

/// Takes in what is on the screen `now` and tells what of it was otherwise when
/// last seen, a line for each thing a user would have to do: a slider goes with
/// its number, and picking one of several unpicks another.
fn entered(seen: &mut Inputs, now: Inputs) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let (mut off, mut on) = (Vec::new(), Vec::new());
    let mut slid = Vec::new();
    for (key, v) in now {
        let Some(old) = seen.insert(key.clone(), v.clone()) else {
            continue;
        };
        let line = format!("{:?} {old:.60} -> {v:.60}", key.1);
        match key.0 {
            _ if old == v => {}
            "slider" => slid.push(line),
            "pick" if v == "True" => on.push(line),
            "pick" => off.push(line),
            _ => out.push(line),
        }
    }
    slid.retain(|l| !out.contains(l));
    out.append(&mut slid);
    if off.len() == 1 && on.len() == 1 {
        out.push(format!("{}, {}", off.remove(0), on.remove(0)));
    }
    out.extend(off.into_iter().chain(on));
    out
}

impl ToolBench {
    /// The inputs of the tab and the window the tool sets.
    fn inputs(&mut self, tool: &str) -> Inputs {
        use egui::accesskit::Role;
        let tabs: &[Tab] = match tool {
            "set_params" => &[Tab::Autobk, Tab::Feffit],
            "feffit_batch" | "feffit_graph" | "run_fit" | "set_path" => &[Tab::Feffit],
            "build_feff_inp" => &[Tab::Atoms],
            "folders" => &[Tab::Folders],
            "set_graph" => &[Tab::Autobk],
            // They change or add groups, whose settings the Autobk tab shows.
            _ => &[Tab::FeffitTxt],
        };
        let found = FOUND.iter().find(|(t, ..)| *t == tool);
        let found = found.map_or(&[][..], |(_, labels, _)| *labels);
        let mut out = Inputs::new();
        for tab in tabs {
            let app = self.h.state_mut();
            app.tab = *tab;
            if let Ok((open, _)) = app.mcp_window_slot(tool) {
                *open = true;
            }
            self.h.step();
            for node in self.h.query_all_by(|n| !n.is_disabled()) {
                let n = node.accesskit_node();
                let label = n.label().unwrap_or_default();
                let (role, holds) = match n.role() {
                    Role::Button | Role::CheckBox | Role::RadioButton => {
                        ("pick", n.toggled().map(|t| format!("{t:?}")))
                    }
                    Role::SpinButton if found.contains(&label.as_str()) => continue,
                    Role::SpinButton => ("number", n.numeric_value().map(|v| v.to_string())),
                    Role::Slider => ("slider", n.numeric_value().map(|v| v.to_string())),
                    Role::ComboBox | Role::TextInput | Role::MultilineTextInput => {
                        ("text", n.value())
                    }
                    _ => continue,
                };
                let Some(holds) = holds else { continue };
                let of = |nth| (role, format!("{} {label}", tab.label()), nth);
                let nth = (0..).find(|nth| !out.contains_key(&of(*nth))).unwrap();
                out.insert(of(nth), holds);
            }
        }
        out
    }

    /// Makes the call `example`, then calls the tool with each field alone, and
    /// tells the calls that did more or less than change the field given.
    fn sweep_fields(
        &mut self,
        tool: &str,
        mut example: serde_json::Value,
        fields: &[Field],
    ) -> Vec<String> {
        let tools = crate::mcp::TestClient::tools();
        let root = tools.iter().find(|t| t.name == tool).unwrap();
        let root = serde_json::Value::Object((*root.input_schema).clone());
        let mut wrong = Vec::new();
        let app = self.h.state();
        let (session, reduction) = (app.session.clone(), app.reduction.clone());
        self.set_windows(false);
        for (_, of, call) in THERE_AFTER.iter().filter(|(t, ..)| *t == tool) {
            self.call(of, &serde_json::from_str(call).unwrap()).unwrap();
        }
        let always = GIVEN_ALWAYS.iter().find(|(t, _)| *t == tool);
        let always: serde_json::Map<String, serde_json::Value> = always
            .map_or(Default::default(), |(_, args)| {
                serde_json::from_str(args).unwrap()
            });
        for (path, v) in &always {
            give(&mut example, path, v);
        }
        for f in fields {
            give(&mut example, &f.path, &f.is);
        }
        if let Err(e) = self.call(tool, &example) {
            wrong.push(format!("{tool} {example} is refused: {e:.300}"));
        }
        self.h.step();
        let mut seen = self.inputs(tool);
        if tool == "feffit_batch" {
            self.h.get_by_label("Save items").click_accesskit();
            settle(&mut self.h);
            seen = self.inputs(tool);
        }
        // Each with the ones after it as the example has them, then with these
        // changed. One that hides others is put back at once.
        let (hiding, plain): (Vec<_>, Vec<_>) = fields.iter().partition(|f| f.hides);
        let back = hiding.iter().flat_map(|f| [(*f, &f.to), (*f, &f.is)]);
        let there = plain.iter().map(|f| (*f, &f.to)).chain(back.clone());
        let here = plain.iter().map(|f| (*f, &f.is)).chain(back);
        for (f, v) in there.chain(here) {
            let mut call = json!({});
            for path in required_with(&root, &f.path).iter().chain(always.keys()) {
                give(&mut call, path, example.pointer(&pointer(path)).unwrap());
            }
            give(&mut call, &f.path, v);
            give(&mut example, &f.path, v);
            if let Err(e) = self.call(tool, &call) {
                wrong.push(format!("{tool} {call} is refused: {e:.300}"));
                continue;
            }
            let now = self.inputs(tool);
            let mut changed = entered(&mut seen, now);
            let starts = STARTS.iter().find(|(path, _)| *path == f.path);
            if let Some((_, labels)) = starts.filter(|_| *v == json!(false)) {
                changed.retain(|line| !labels.iter().any(|l| line.starts_with(&format!("{l:?} "))));
            }
            if changed.len() != 1 {
                let what = changed.join("\n    ");
                wrong.push(format!(
                    "{tool} {call} changed {}\n    {what}",
                    changed.len()
                ));
            }
        }
        let app = self.h.state_mut();
        (app.session, app.reduction) = (session, reduction);
        self.set_windows(false);
        wrong
    }
}

/// Every field a tool sets: a call that gives it alone changes it alone. Each
/// is changed with the others as an example call left them and with the others
/// changed too, so that one put back to what a new window has is seen.
#[test]
fn sweep_a_call_changes_only_the_field_it_gives() {
    let ranges = number_args();
    let mut args: Vec<(String, String, serde_json::Value)> = Vec::new();
    for (tool, path, schema) in all_tool_args() {
        // A list is one field, but for the parameters: each has its own.
        let (path, schema) = match path.split_once("[]") {
            Some((list, _)) if list != "feffit.params" => (list.to_owned(), json!({})),
            _ => (path, schema),
        };
        if !args.iter().any(|(t, p, _)| (t, p) == (&tool, &path)) {
            args.push((tool, path, schema));
        }
    }
    let names = NO_FIELD
        .iter()
        .flat_map(|(t, paths, _)| paths.iter().map(move |p| (*t, *p)));
    for (tool, path) in names {
        let known = args
            .iter()
            .any(|(t, p, _)| (t.as_str(), p.as_str()) == (tool, path));
        assert!(known, "no such argument: {tool} {path}");
    }
    args.retain(|(tool, path, _)| {
        let named = |(t, paths, _): &&(&str, &[&str], &str)| {
            t == tool && (paths.is_empty() || paths.contains(&path.as_str()))
        };
        !NO_FIELD.iter().any(|row| named(&row))
    });
    // The example calls that give a field not given before, and their fields.
    let of_examples = |bench: &ToolBench| {
        let mut given: Vec<(&str, &str)> = Vec::new();
        let mut unknown = Vec::new();
        let mut out = Vec::new();
        for (tool, example) in bench.examples() {
            let first = !given.iter().any(|(t, _)| *t == tool);
            let mut fields = Vec::new();
            let mut new = false;
            for (_, path, schema) in args.iter().filter(|(t, ..)| t == tool) {
                let switch = is_a(schema, "boolean");
                let is = match example.pointer(&pointer(path)) {
                    Some(v) => v.clone(),
                    // Its fields are there while it is on.
                    None if path.ends_with("enabled") || path == "align" => json!(true),
                    None if switch && first => json!(false),
                    None => continue,
                };
                let to = match is.as_bool() {
                    Some(on) => Some(json!(!on)),
                    None if is.is_number() => {
                        let of = |r: &&NumberArg| (r.tool.as_str(), &r.path) == (tool, path);
                        let r = ranges.iter().find(of).unwrap();
                        another_number(is.as_f64().unwrap(), r.whole, r.range)
                    }
                    None => another_text(tool, path, &is).filter(|to| *to != is),
                };
                new |= !given.contains(&(tool, path.as_str()));
                given.push((tool, path));
                let Some(to) = to else {
                    unknown.push(format!("{tool} {path}: no other value than {is} is known"));
                    continue;
                };
                let name = path.rsplit('.').next().unwrap();
                let hides =
                    switch || ["algorithm", "kind", "method", "mode", "space"].contains(&name);
                fields.push(Field {
                    path: path.clone(),
                    is,
                    to,
                    hides,
                });
            }
            if new {
                out.push((tool, example, fields));
            }
        }
        let not_given = args
            .iter()
            .filter(|(t, p, _)| !given.contains(&(t.as_str(), p.as_str())));
        unknown.extend(not_given.map(|(t, p, _)| format!("{t} {p}: no example gives it")));
        (out, unknown)
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let wrong: Vec<String> = std::thread::scope(|s| {
        let runs: Vec<_> = (0..4)
            .map(|n| {
                let (next, of_examples) = (&next, &of_examples);
                s.spawn(move || {
                    let mut bench = ToolBench::new(&format!("sweepfields{n}"));
                    let (examples, unknown) = of_examples(&bench);
                    let mut wrong = if n == 0 { unknown } else { Vec::new() };
                    let mut examples = examples.into_iter().enumerate();
                    loop {
                        let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some((_, (tool, example, fields))) = examples.find(|(i, _)| *i == at)
                        else {
                            break;
                        };
                        wrong.extend(bench.sweep_fields(tool, example, &fields));
                    }
                    std::fs::remove_dir_all(&bench.dir).unwrap();
                    wrong
                })
            })
            .collect();
        runs.into_iter().flat_map(|r| r.join().unwrap()).collect()
    });
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// What a tool's reply has to tell of the items it leaves out, for
/// [`sweep_every_reply_names_what_it_leaves_out`].
enum LeavesOut {
    Nothing(&'static str),
    /// Calls with bad items among the good, each with the names and the
    /// reasons its reply holds.
    Items(Vec<(serde_json::Value, Vec<&'static str>)>),
}

/// Every MCP tool, on the bench of [`with_bad_items`]. A tool left out fails
/// the sweep by its name.
fn leaves_out(tool: &str, dir: &std::path::Path) -> LeavesOut {
    use LeavesOut::{Items, Nothing};
    const ONE: LeavesOut = Nothing("works on one thing, or refuses");
    const WHOLE: LeavesOut = Nothing("refuses the whole call over one wrong item, naming it");
    const SHOWS: LeavesOut = Nothing("sets or shows what its arguments name");
    const TOO_SHORT: &str = "short5: the spectrum has 5 usable point(s); 14 needed";
    let at = |name: &str| dir.join(name);
    let all = |names: &[&str]| -> Vec<_> { names.iter().map(|n| at(n)).collect() };
    match tool {
        "load_data" => Items(vec![
            (
                json!({"paths": all(&["scan.dat", "words.dat", "one.dat", "cu.000", "scan.dat"])}),
                vec![
                    "words.dat: unreadable: no numeric data rows found",
                    "one.dat: μ(E) build failed: column index 1 is out of range",
                    "cu.000: already loaded",
                    "scan.dat: given twice",
                    "scan: χ write failed: scank.chi: ",
                ],
            ),
            (
                json!({"paths": all(&["cu.000", "words.dat"])}),
                vec![
                    "words.dat: no numeric data rows found",
                    "cu.000: already loaded",
                ],
            ),
        ]),
        "open_data" => Items(vec![
            (
                json!({
                    "dir": dir, "clear": true, "stage": ["scan.dat", "one.dat", "cu.000"],
                    "start": true,
                }),
                vec![
                    "one.dat: μ(E) build failed: column index 1 is out of range",
                    "scan: χ write failed: scank.chi: ",
                    "cu.000: already loaded",
                ],
            ),
            (
                json!({"dir": dir, "clear": true, "stage": ["cu.000"], "start": true}),
                vec!["cu.000: already loaded"],
            ),
        ]),
        "run_autobk" | "run_multi_autobk" => Items(vec![(
            json!({}),
            vec![
                TOO_SHORT,
                "chi_only: χ write failed: chi_onlyk.chi: ",
                "cu_001: χ write failed: cu_001k.chi: ",
            ],
        )]),
        "run_fit" => Items(vec![(
            json!({"mode": "fit"}),
            vec![
                "short5: no χ(k) — run AUTOBK on this group first",
                "cu_001: Fit: ",
                ".dat/.fit not written: cu_001k.dat: ",
            ],
        )]),
        "feffit_batch" => Items(vec![
            (
                json!({"action": "run_all"}),
                vec!["short5: error: no chi(k) — run AUTOBK on this group first"],
            ),
            // Six files of each of the four groups with a fit.
            (
                json!({"action": "save_chi"}),
                vec![
                    "cu_000k.dat: ",
                    "cu_002q.fit: ",
                    "… and 4 more, each in the log (the log tool)",
                ],
            ),
            (
                json!({"action": "save_items", "items": ["e0"]}),
                vec!["save_items_e0.txt: "],
            ),
        ]),
        "athena" => Items(vec![
            (
                json!({"action": "open", "path": at("short.prj")}),
                vec![
                    "구리 호일: the spectrum has 3 usable point(s); 14 needed",
                    "'구리 호일': its i0 has 2 points",
                ],
            ),
            (
                json!({"action": "save", "path": at("saved.prj")}),
                vec!["'cu_000': bkg_clamp1 2.5"],
            ),
        ]),
        "feffit_file" => Items(vec![(
            json!({"action": "load_inp", "path": at("fit.inp")}),
            vec![
                "path 2, feff0002.dat: feff path file not read: ",
                "path 3, feff0003.dat: feff path file not found",
            ],
        )]),
        "deglitch" => Items(vec![
            (json!({"nsig": 5}), vec!["chi_only: no μ(E)"]),
            (json!({"nsig": 5, "apply": true}), vec!["chi_only: no μ(E)"]),
        ]),
        "plot_data" => Items(vec![(
            json!({"graph_item": "norm", "action": "add_groups"}),
            vec!["without data for this item: short5, chi_only"],
        )]),
        "set_e0" => Items(vec![(
            json!({"method": "default", "scope": "all"}),
            vec![TOO_SHORT, "without μ(E): chi_only"],
        )]),
        "data_type" => Items(vec![
            (
                json!({"to": "xanes", "scope": "all"}),
                vec!["without μ(E): chi_only"],
            ),
            (
                json!({"to": "xanes", "groups": ["cu_000", "cu_001"]}),
                vec!["already XANES: cu_000, cu_001"],
            ),
        ]),
        "align" => Items(vec![(
            json!({"standard": "cu_000", "data": ["cu_001", "short5"]}),
            vec![TOO_SHORT],
        )]),
        "merge" => Items(vec![(
            json!({"groups": ["cu_000", "cu_001", "short5"], "space": "mu"}),
            vec!["left out as too short: short5"],
        )]),
        "rebin" => Items(vec![(
            json!({"groups": ["cu_000", "short5"], "make_group": true}),
            vec![TOO_SHORT],
        )]),
        "peak_fit" => Items(vec![(
            json!({"groups": ["cu_000", "gap"], "lineshapes": [{"shape": "atan"}]}),
            vec!["gap: "],
        )]),
        "insitu_map" => Items(vec![(
            json!({"channel": "rdf"}),
            vec!["Skipped (no data): short5, chi_only"],
        )]),
        "lcf" => Items(vec![(
            json!({
                "target": "cu_000", "standards": ["cu_001", "cu_002"], "array": "norm",
                "series": true,
            }),
            vec![
                "short5: target not normalized",
                "chi_only: target not normalized",
            ],
        )]),
        "group_values" => Nothing("has a line for every group, nan for what one has not"),
        "time_resolved" => Nothing("has a line for every file, n/a for one without the time"),
        "watcher" => Nothing("names every file; each is read after the reply, for status to tell"),
        "select_groups" | "remove_groups" | "remove_paths" | "set_params" | "folders" | "pca" => {
            WHOLE
        }
        "add_path" | "set_path" | "build_feff_inp" | "run_feff" | "theory" | "edit_mu"
        | "difference" | "self_absorption" | "mback" | "wavelet" | "xanes" | "powder"
        | "ion_chamber" | "ke_convert" => ONE,
        "get_results" | "graph" | "screenshot" | "log" | "about" | "periodic_table"
        | "plot_sites" | "open_window" | "close_window" | "set_theme" | "set_tab" | "set_graph"
        | "set_zoom" | "feffit_graph" | "data" => SHOWS,
        other => panic!("{other}: what does its reply leave out? Add it to `leaves_out`"),
    }
}

/// A bench with groups that some tool cannot use, files it cannot read, and
/// output folders it cannot write to.
fn with_bad_items(test: &str) -> ToolBench {
    let mut bench = ToolBench::new(test);
    let at = |name: &str| bench.dir.join(name);
    std::fs::copy(at("raw.dat"), at("scan.dat")).unwrap();
    std::fs::write(at("words.dat"), "only words\n").unwrap();
    std::fs::write(at("one.dat"), "# energy\n8900\n8910\n8920\n").unwrap();
    std::fs::write(at("short5.dat"), SHORT).unwrap();
    std::fs::create_dir(at("feff0002.dat")).unwrap();
    std::fs::write(
        at("fit.inp"),
        "guess amp = 0.9\n\
         path 1 feff/feff0001.dat\ns02 1 amp\n\
         path 2 feff0002.dat\npath 3 feff0003.dat\n",
    )
    .unwrap();
    let mut project = feffit::xasdata::AthenaProject::read(ATHENA_PRJ.as_ref()).unwrap();
    let r = &mut project.records[1];
    r.x.truncate(3);
    r.y.truncate(3);
    r.i0 = Some(vec![1.0; 2]);
    project.write(&at("short.prj")).unwrap();
    let (short, blocked) = (at("short5.dat"), at("raw.dat/blocked"));
    bench.call("load_data", &json!({"path": short})).unwrap();

    let session = &mut bench.h.state_mut().session;
    session.change(0, |cu| {
        cu.reduced_with.as_mut().unwrap().autobk.clamp_lo = 2.5;
    });
    let cu = &session.groups[0];
    let chi_only = XasGroup::from_chi("chi_only", cu.k.clone().unwrap(), cu.chi.clone().unwrap());
    let e0 = cu.e0.unwrap();
    let off_edge = |v: &[f64]| -> Vec<f64> {
        let far = cu.energy.iter().map(|e| (e - e0).abs() > 100.0);
        v.iter()
            .zip(far)
            .filter_map(|(v, far)| far.then_some(*v))
            .collect()
    };
    let gap = XasGroup {
        label: "gap".into(),
        energy: off_edge(&cu.energy),
        mu: off_edge(&cu.mu),
        norm: cu.norm.as_deref().map(off_edge),
        flat: cu.flat.as_deref().map(off_edge),
        e0: Some(e0),
        ..Default::default()
    };
    session.add_group(chi_only);
    let gap = session.add_group(gap);
    session.selected = (0..gap).collect();
    let folders = &mut session.folders;
    for folder in [
        &mut folders.autobk_dir,
        &mut folders.feffit_dir,
        &mut folders.results_dir,
    ] {
        *folder = Some(blocked.clone());
    }
    bench
}

/// The reply of every tool that goes on without some of its groups or files
/// names each of them with the reason, and up to 20 of many;
/// [`ToolBench::call`] holds every other call to what it logs.
#[test]
fn sweep_every_reply_names_what_it_leaves_out() {
    let mut bench = with_bad_items("sweepleft");
    let mut wrong = Vec::new();
    for tool in crate::mcp::TestClient::tools() {
        let calls = match leaves_out(&tool.name, &bench.dir) {
            LeavesOut::Items(calls) => calls,
            LeavesOut::Nothing(why) => {
                assert!(!why.is_empty(), "{}", tool.name);
                continue;
            }
        };
        let session = bench.h.state().session.clone();
        for (args, told) in calls {
            let (Ok(reply) | Err(reply)) = bench.call(&tool.name, &args);
            for item in told.iter().filter(|item| !reply.contains(**item)) {
                wrong.push(format!(
                    "{} {args}\ndoes not tell {item:?}: {reply}",
                    tool.name
                ));
            }
        }
        bench.h.state_mut().session = session;
        bench.set_windows(false);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// What a tool has when a later step of the same call fails, for
/// [`sweep_a_step_that_fails_loses_no_result`].
enum Later {
    No(&'static str),
    /// Calls whose last step fails, each with one that tells the result alone.
    Fails(Vec<(serde_json::Value, serde_json::Value)>),
}

/// Every MCP tool, on the bench of [`with_bad_items`]. A tool left out fails
/// the sweep by its name.
fn later_step(tool: &str, dir: &std::path::Path) -> Later {
    use Later::{Fails, No};
    const ONE: Later = No("does one thing, or shows what is there");
    const BESIDE: Later = No("tells what failed beside what it made");
    // No file system takes a name this long.
    let no_file = dir.join("x".repeat(300));
    let saves = |result: serde_json::Value| {
        let mut call = result.clone();
        call["save"] = json!(no_file);
        (call, result)
    };
    let makes = |result: serde_json::Value| {
        let mut call = result.clone();
        call["make_group"] = json!(true);
        (call, result)
    };
    match tool {
        "feffit_batch" => Fails(vec![
            (json!({"action": "run_all"}), json!({})),
            (json!({"action": "save_chi"}), json!({})),
            (json!({"action": "save_items", "items": ["e0"]}), json!({})),
        ]),
        "peak_fit" => {
            // Lineshapes given are numbered on from those of the call before.
            let (mut one, alone) = saves(json!({"group": "cu_000"}));
            one["lineshapes"] = json!([{"shape": "erf"}]);
            Fails(vec![
                (one, alone),
                saves(json!({"groups": ["cu_000", "cu_001"]})),
            ])
        }
        "lcf" => Fails(vec![saves(json!({
            "standards": ["cu_000", "cu_002"], "emin": 8950, "emax": 9100, "series": true,
        }))]),
        "insitu_map" => Fails(vec![saves(json!({"channel": "xanes"}))]),
        "group_values" => Fails(vec![saves(json!({"groups": "all"}))]),
        "time_resolved" => Fails(vec![(
            json!({"files": [dir.join("cu.000")], "save": no_file}),
            json!({}),
        )]),
        "difference" => Fails(vec![makes(json!({
            "standard": "short5", "data": "cu_000", "form": "mu",
        }))]),
        "self_absorption" => Fails(vec![makes(json!({
            "algorithm": "fluo", "group": "gap", "formula": "CuO",
        }))]),
        "xanes" => Fails(vec![(
            json!({"spectrum": "cu_000", "arctan": true, "cursor": "x_at_y", "y": 5}),
            json!({}),
        )]),
        "folders" => Fails(vec![(json!({"sub_base": dir.join("project")}), json!({}))]),
        "load_data" | "open_data" | "run_autobk" | "run_multi_autobk" | "run_fit" | "athena"
        | "feffit_file" | "deglitch" | "plot_data" | "set_e0" | "data_type" | "align" | "merge"
        | "rebin" | "watcher" | "edit_mu" => BESIDE,
        "powder" | "ion_chamber" | "ke_convert" => No("tells its inputs beside the reason"),
        "select_groups" | "remove_groups" | "remove_paths" | "set_params" | "pca" | "add_path"
        | "set_path" | "build_feff_inp" | "run_feff" | "theory" | "mback" | "wavelet"
        | "get_results" | "graph" | "screenshot" | "log" | "about" | "periodic_table"
        | "plot_sites" | "open_window" | "close_window" | "set_theme" | "set_tab" | "set_graph"
        | "set_zoom" | "feffit_graph" | "data" => ONE,
        other => panic!("{other}: can a step fail after its result? Add it to `later_step`"),
    }
}

/// A call whose last step fails, such as a file not written or a group not
/// made, tells the reason and below it all it had by then.
#[test]
fn sweep_a_step_that_fails_loses_no_result() {
    let mut bench = with_bad_items("sweepkept");
    // Where the Data folder would be made.
    std::fs::write(bench.dir.join("project/Data"), "").unwrap();
    let mut wrong = Vec::new();
    for tool in crate::mcp::TestClient::tools() {
        let calls = match later_step(&tool.name, &bench.dir) {
            Later::Fails(calls) => calls,
            Later::No(why) => {
                assert!(!why.is_empty(), "{}", tool.name);
                continue;
            }
        };
        for (args, alone) in calls {
            let told = bench.call(&tool.name, &args);
            let result = bench.call(&tool.name, &alone).unwrap();
            if !told.as_ref().is_err_and(|e| e.ends_with(&result)) {
                wrong.push(format!(
                    "{} {args}\ntells {told:?}\nand not {result:?}",
                    tool.name
                ));
            }
        }
        bench.set_windows(false);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// A working folder that cannot be made keeps none of the folders given
/// beside the sub base from being set.
#[test]
fn a_folder_not_made_leaves_the_others_given_set() {
    let dir = folder("partbase", &[("Data", "")]);
    let mut h = harness();
    let app = h.state_mut();
    let results = dir.join("results");
    let args = serde_json::from_value(json!({"sub_base": dir, "results": results})).unwrap();
    let told = app.apply_mcp_folders(args).unwrap_err();
    assert!(told.starts_with("Sub base "), "{told}");
    let folders = &app.session.folders;
    assert_eq!(folders.results_dir.as_ref(), Some(&results));
    assert_eq!(folders.autobk_dir, Some(dir.join("Autobk")));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A group that failed is told by name however many others were only skipped.
#[test]
fn a_reply_tells_the_failures_before_what_it_skipped() {
    let mut bench = with_bad_items("failsfirst");
    let mut paths = vec![bench.dir.join("cu.000"); 30];
    paths.push(bench.dir.join("words.dat"));
    let (Ok(reply) | Err(reply)) = bench.call("load_data", &json!({"paths": paths}));
    let failed = "words.dat: no numeric data rows found";
    assert!(reply.contains(failed), "{reply}");
    assert!(reply.contains("more, each in the log"), "{reply}");
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// A plotted file that could not be read and one that could not be deleted are
/// named, with the reason, in the Plot Data window and in the log.
#[test]
fn a_window_names_the_files_it_could_not_load_or_delete() {
    const CHI: &str = "# k chi\n1.0 0.1\n2.0 0.2\n3.0 0.1\n";
    let files = ["ak.chi", "bk.chi", "ck.chi", "dk.chi"].map(|name| (name, CHI));
    let dir = folder("windownames", &files);
    let mut h = harness();
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.session.folders.data_dir = Some(dir.clone());
    let args = serde_json::from_value(json!({"graph_item": "k.chi"})).unwrap();
    app.apply_mcp_plot_data(&ctx, args).unwrap();
    h.run();
    let gone = |name: &str| std::fs::remove_file(dir.join(name)).unwrap();
    let told = |h: &Harness<'static, XafsViewApp>, line: &str, file: &str| {
        h.get_by_label_contains(&format!("{line}\n"));
        let status = &h.state().status;
        assert_eq!(status.line(), line);
        let log = status.text(None);
        let named = log.lines().find(|l| l.contains(file));
        assert!(named.is_some_and(|l| l.starts_with("ERROR: ")), "{log}");
    };

    click(&mut h, "ADD or DEL Data Files…");
    for name in ["ak.chi", "bk.chi", "=>"] {
        click(&mut h, name);
    }
    gone("bk.chi");
    click(&mut h, "OK");
    told(
        &h,
        "Showing 1 file(s); 1 could not be read.",
        "bk.chi: I/O error: ",
    );

    click(&mut h, "ADD or DEL Data Files…");
    for name in ["ck.chi", "dk.chi", "Delete"] {
        click(&mut h, name);
    }
    gone("dk.chi");
    h.get_all_by_label("Delete").last().unwrap().click();
    h.run();
    assert!(!dir.join("ck.chi").exists());
    told(&h, "Deleted 1 file(s); 1 could not be deleted.", "dk.chi: ");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Deglitching the checked groups names those without μ(E) in the log.
#[test]
fn a_window_names_the_groups_it_leaves_out() {
    let mut bench = with_bad_items("deglitchleft");
    let h = &mut bench.h;
    h.state_mut().open_edit_xmu();
    h.run();
    let checked = h.state().session.selected.len();
    click(h, &format!("Remove in {checked} checked groups"));
    let status = &h.state().status;
    assert!(
        status.line().starts_with("Auto deglitch: "),
        "{}",
        status.line()
    );
    let log = status.text(None);
    assert!(log.contains("chi_only: no μ(E) — left as it is\n"), "{log}");
    std::fs::remove_dir_all(&bench.dir).unwrap();
}

/// Rebin and Peak fit name the checked groups they leave out, which the count
/// on their buttons does not tell of.
#[test]
fn a_run_over_the_checked_groups_names_those_it_leaves_out() {
    let dir = folder("checkedleft", &[("cu.dat", CU_XMU), ("raw.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &["cu.dat", "raw.dat"].map(|n| dir.join(n)));
    let session = &mut h.state_mut().session;
    let cu = session.groups[0].clone();
    session.change(1, |g| g.norm = None);
    session.add_group(XasGroup::from_chi(
        "chi_only",
        cu.k.unwrap(),
        cu.chi.unwrap(),
    ));
    let fit = |h: &mut Harness<'static, XafsViewApp>, on: &[usize]| {
        h.state_mut().session.selected = on.iter().copied().collect();
        h.run();
        click(h, "Fit 1 checked group(s)");
        h.run();
        let told = h.get_by_label_contains("Fit 1 of 1 group(s) in turn, ");
        told.accesskit_node().value().unwrap()
    };
    let app = h.state_mut();
    let steps = json!({"group": "cu", "lineshapes": [{"shape": "atan"}], "fit": false});
    let steps = serde_json::from_value(steps).unwrap();
    app.peak_fit.apply_mcp(&app.session.groups, &steps).unwrap();
    let told = fit(&mut h, &[0, 1, 2]);
    assert!(
        told.ends_with("; without normalized μ(E): raw, chi_only"),
        "{told}"
    );
    let told = fit(&mut h, &[0]);
    assert!(!told.contains("without"), "{told}");
    h.state_mut().peak_fit.open = false;

    h.state_mut().rebin.open = true;
    let rebin = |h: &mut Harness<'static, XafsViewApp>, on: &[usize]| {
        h.state_mut().session.selected = on.iter().copied().collect();
        h.run();
        click(h, "Rebin 2 checked group(s)");
        h.run();
        let told = h.get_by_label_contains("made 2 rebinned group(s)");
        told.accesskit_node().value().unwrap()
    };
    let told = rebin(&mut h, &[0, 1, 2]);
    assert_eq!(told, "made 2 rebinned group(s); without μ(E): chi_only");
    assert_eq!(rebin(&mut h, &[0, 1]), "made 2 rebinned group(s)");
    std::fs::remove_dir_all(dir).unwrap();
}

/// What a test presses finds no desktop: with its session bus, its display and
/// its programs traps, a process pressing Browse and a plot's Save, Copy and
/// Print, and their shortcuts, springs none of them.
#[cfg(target_os = "linux")]
#[test]
fn a_test_reaches_no_desktop() {
    use std::net::TcpListener;
    use std::os::unix::{fs::PermissionsExt as _, net::UnixListener};
    const TRAPPED: &str = "XAFSVIEW_TEST_TRAPPED";
    if std::env::var_os(TRAPPED).is_some() {
        return press_all_that_wants_the_desktop();
    }
    let dir = folder("desktop", &[]);
    let called = dir.join("called");
    for program in ["zenity", "lpstat", "lp"] {
        let script = format!(
            "#!/bin/sh\necho {program} >> '{}'\nexit 1\n",
            called.display()
        );
        let path = dir.join(program);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (tx, reached) = std::sync::mpsc::channel();
    let bus = dir.join("bus");
    let listener = UnixListener::bind(&bus).unwrap();
    let bus = format!("unix:path={}", bus.display());
    let on_bus = tx.clone();
    std::thread::spawn(move || {
        listener
            .incoming()
            .for_each(|_| on_bus.send("bus").unwrap())
    });
    // A display given as a socket's path would be taken for the one numbered 0.
    let (number, listener) = (100..1000)
        .find_map(|n| Some((n, TcpListener::bind(("127.0.0.1", 6000 + n)).ok()?)))
        .unwrap();
    let display = format!("127.0.0.1:{number}");
    std::thread::spawn(move || {
        listener
            .incoming()
            .for_each(|_| tx.send("display").unwrap())
    });
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["app::ui_tests::a_test_reaches_no_desktop", "--exact"])
        .env(TRAPPED, "1")
        .env("DBUS_SESSION_BUS_ADDRESS", bus)
        .env("DISPLAY", display)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("PATH", &dir)
        .output()
        .unwrap();
    let mut sprung: Vec<String> = reached.try_iter().map(str::to_owned).collect();
    let called = std::fs::read_to_string(called).unwrap_or_default();
    sprung.extend(called.lines().map(str::to_owned));
    assert!(sprung.is_empty(), "{sprung:?}");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
fn press_all_that_wants_the_desktop() {
    let mut h = harness();
    h.run();
    h.get_all_by_label("Browse…").next().unwrap().click();
    h.run();
    click(&mut h, "Autobk");
    let mut under = egui::Pos2::ZERO;
    for name in ["Save curve/", "Copy a snapshot", "Open print"] {
        let button = h.get_all_by_label_contains(name).next().unwrap();
        button.click();
        under = button.rect().center_bottom() + egui::vec2(0.0, 200.0);
        h.run();
        h.key_press(egui::Key::Escape);
        h.run();
    }
    h.event(egui::Event::PointerMoved(under));
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton {
            pos: under,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        });
    }
    h.run();
    for key in [egui::Key::S, egui::Key::C, egui::Key::P] {
        h.key_press_modifiers(egui::Modifiers::COMMAND, key);
        h.run();
    }
}

/// What the graph of the Autobk and Feffit tabs shows: its title, its x axis,
/// and each curve's name and points.
fn main_graph(h: &Harness<'static, XafsViewApp>) -> Vec<String> {
    let plot = &h.state().plot;
    let mut shown = vec![format!(
        "{:?} {:?}",
        plot.graph_title(),
        plot.graph_x_label()
    )];
    for c in plot.get_all_curves() {
        let data = plot.curve_data(c).unwrap();
        shown.push(format!(
            "{:?} {:?} {:?}",
            plot.item_legend(c),
            data.x,
            data.y
        ));
    }
    shown
}

fn show_tab(h: &mut Harness<'static, XafsViewApp>, tab: Tab) -> Vec<String> {
    h.state_mut().tab = tab;
    h.run();
    main_graph(h)
}

#[test]
fn a_tab_keeps_its_graph_while_the_other_one_changes() {
    let dir = folder("tabgraphs", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let feff = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../feffit/tests/data/feff0001.dat"
    );
    h.state_mut()
        .mcp_add_path(serde_json::from_value(serde_json::json!({ "path": feff })).unwrap())
        .unwrap();
    let feffit_graph = |h: &mut Harness<'static, XafsViewApp>, space: &str| {
        let args = serde_json::from_value(serde_json::json!({ "space": space })).unwrap();
        let told = output_files::ask(h, |reply| crate::mcp::McpRequest::FeffitGraph {
            args,
            reply,
        });
        h.run();
        told.unwrap()
    };
    let set_graph = |h: &mut Harness<'static, XafsViewApp>, graph: &str| {
        let args = serde_json::from_value(serde_json::json!({ "graph": graph })).unwrap();
        let told = output_files::ask(h, |reply| crate::mcp::McpRequest::SetGraph { args, reply });
        h.run();
        told.unwrap()
    };
    let job = |h: &mut Harness<'static, XafsViewApp>, start: fn(&mut XafsViewApp)| {
        start(h.state_mut());
        assert!(h.state().jobs.busy());
        settle(h);
        h.run();
    };

    let autobk = show_tab(&mut h, Tab::Autobk);
    job(&mut h, |app| app.run_feffit());
    assert!(h.state().feffit.plot().is_some());
    assert_eq!(main_graph(&h), autobk, "a fit finished");
    job(&mut h, |app| assert!(app.start_feffit_batch()));
    assert_eq!(main_graph(&h), autobk, "a batch of fits finished");
    let told = feffit_graph(&mut h, "k");
    assert_eq!(main_graph(&h), autobk, "{told}");
    assert!(
        told.contains("not on screen: the Autobk tab is in front"),
        "{told}"
    );

    let fit = show_tab(&mut h, Tab::Feffit);
    assert!(fit[0].contains("k (Å⁻¹)"), "{}", fit[0]);
    job(&mut h, |app| assert!(app.run_reduction()));
    assert_eq!(main_graph(&h), fit, "AUTOBK finished");
    let told = set_graph(&mut h, "*R.CHI");
    assert_eq!(main_graph(&h), fit, "{told}");
    assert!(
        told.contains("not on screen: the Feffit tab is in front"),
        "{told}"
    );
    let told = feffit_graph(&mut h, "q");
    assert!(!told.contains("not on screen"), "{told}");
    assert!(
        main_graph(&h)[0].contains("q (Å⁻¹)"),
        "{}",
        main_graph(&h)[0]
    );

    let autobk = show_tab(&mut h, Tab::Autobk);
    assert!(autobk[0].contains("R (Å)"), "{}", autobk[0]);
    let told = set_graph(&mut h, "*K.CHI");
    assert!(!told.contains("not on screen"), "{told}");
    assert_ne!(main_graph(&h), autobk);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_search_that_finds_nothing_leaves_no_glitch_marked() {
    let dir = folder("nomarks", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let app = h.state_mut();
    app.session.change(0, |g| g.mu[5] += 0.03);
    app.session.selected = [0].into();
    app.tab = Tab::Autobk;
    h.run();
    let deglitch = |h: &mut Harness<'static, XafsViewApp>, nsig: f64, apply: bool| {
        let nsig = Some(serde_json::from_value(serde_json::json!(nsig)).unwrap());
        output_files::ask(h, |reply| crate::mcp::McpRequest::Deglitch {
            nsig,
            apply,
            reply,
        })
        .unwrap()
    };
    type Search = fn(&mut XafsViewApp) -> String;
    let searches: [(&str, Search); 2] = [
        ("Remove", |app| {
            app.apply_clean_action(CleanAction::AutoDeglitch(100.0))
                .unwrap_err()
        }),
        ("Find", |app| app.auto_deglitch_find(100.0).unwrap()),
    ];
    let marks = |h: &mut Harness<'static, XafsViewApp>| {
        h.run();
        h.state().plot.get_all_markers().len()
    };
    let mark = |h: &mut Harness<'static, XafsViewApp>| {
        deglitch(h, 3.0, false);
        assert_eq!(marks(h), 1);
    };
    for apply in [false, true] {
        mark(&mut h);
        let told = deglitch(&mut h, 100.0, apply);
        assert_eq!(marks(&mut h), 0, "{told}");
    }
    for (what, search) in searches {
        mark(&mut h);
        let told = search(h.state_mut());
        assert!(told.contains("no candidates"), "{told}");
        assert_eq!(marks(&mut h), 0, "{what}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_graph_follows_a_setting_changed_without_a_replot() {
    let dir = folder("owedgraph", &[("a.dat", CU_XMU), ("b.dat", &shifted(-2.0))]);
    let mut h = harness();
    load(&mut h, &["a.dat", "b.dat"].map(|n| dir.join(n)));
    h.state_mut().tab = Tab::Autobk;
    h.state_mut().reduction.graph = GraphType::KChi;
    let reduce = |h: &mut Harness<'static, XafsViewApp>, i: usize, kweight: i32| {
        let app = h.state_mut();
        app.session.current = Some(i);
        app.session.selected = [i].into();
        h.run();
        let v = serde_json::json!({ "autobk": { "kweight": kweight } });
        let args = serde_json::from_value(v).unwrap();
        output_files::ask(h, |reply| crate::mcp::McpRequest::SetParams { args, reply }).unwrap();
        h.run();
        let set = as_replotted(h);
        assert!(h.state_mut().run_reduction());
        settle(h);
        h.state_mut().show_all_groups = false;
        set
    };
    let first = reduce(&mut h, 0, 3);
    assert_eq!(first.0, first.1, "set_params");
    let second = reduce(&mut h, 1, 2);
    assert_eq!(second.0, second.1, "set_params");
    let again = reduce(&mut h, 1, 1);
    assert_eq!(again.0, again.1, "set_params after a run");
    for i in [0, 1] {
        output_files::ask(&mut h, |reply| crate::mcp::McpRequest::SelectGroups {
            indices: vec![i.into()],
            reply,
        })
        .unwrap();
        h.run();
        let (shown, right) = as_replotted(&mut h);
        assert_eq!(shown, right, "group {i} selected");
    }
    h.state_mut().show_all_groups = true;
    h.run();
    assert_eq!(main_graph(&h).len(), 3, "both groups");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The graph as it stands, and as it is once drawn again.
fn as_replotted(h: &mut Harness<'static, XafsViewApp>) -> (Vec<String>, Vec<String>) {
    let shown = main_graph(h);
    h.state_mut().replot_active_tab();
    (shown, main_graph(h))
}

#[test]
fn every_path_of_a_batch_is_saved_under_its_own_number() {
    use serde_json::json;
    let dir = folder("pathnumbers", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    h.state_mut().session.folders.results_dir = Some(dir.join("out"));
    load(&mut h, &[dir.join("cu.dat")]);
    h.state_mut().session.selected = [0].into();
    let feff = |n: usize| {
        let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../feffit/tests/data");
        std::fs::read_to_string(format!("{data}/feff000{n}.dat")).unwrap()
    };
    // Two of one name, and one without a number in it.
    for (file, from) in [
        ("a/feff0003.dat", 1),
        ("b/feff0003.dat", 2),
        ("a/first.dat", 3),
    ] {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, feff(from)).unwrap();
        let args = serde_json::from_value(json!({ "path": path })).unwrap();
        h.state_mut().mcp_add_path(args).unwrap();
    }
    h.state_mut().feffit.set_fit_mode(FitMode::Fit);
    let mut batch = |args: serde_json::Value| {
        let args = serde_json::from_value(args).unwrap();
        output_files::ask(&mut h, |reply| crate::mcp::McpRequest::FeffitBatch {
            args,
            reply,
        })
        .unwrap()
    };
    let save = json!({
        "action": "save_items", "items": ["reff+delr"], "path_from": 1, "path_to": 4,
    });
    batch(json!({ "action": "run_all" }));
    batch(save.clone());
    let table = dir.join("out/save_items_reff_delr.txt");
    let text = std::fs::read_to_string(&table).unwrap();
    let row = text.lines().find(|l| l.starts_with("  ")).unwrap();
    let values: Vec<f64> = row
        .split_whitespace()
        .skip(1)
        .step_by(2)
        .map(|v| v.parse().unwrap())
        .collect();
    assert_eq!(values.len(), 4);
    assert!(values[..3].iter().all(|&v| v > 1.0), "{text}");
    assert_eq!(values[3], 0.0, "{text}");
    let told: Vec<&str> = text.lines().filter(|l| l.starts_with("# path")).collect();
    let folder = |sub: &str| dir.join(sub).display().to_string();
    assert_eq!(
        told,
        [
            format!("# path1: feff0003.dat in {}", folder("a")),
            format!("# path2: feff0003.dat in {}", folder("b")),
            "# path3: first.dat".to_owned(),
        ]
    );

    // A table written before the paths were named, and one of XAFSView 0.4.1.
    let lines = || text.lines().filter(|l| !l.starts_with("# path"));
    let earlier: String = lines().map(|l| format!("{l}\n")).collect();
    let of_0_4_1: String = lines()
        .filter(|l| !l.starts_with("# group: "))
        .map(|l| format!("{l}\n"))
        .collect();
    for older in [earlier, of_0_4_1] {
        std::fs::write(&table, &older).unwrap();
        batch(save.clone());
        assert_eq!(std::fs::read_to_string(&table).unwrap(), text);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_fit_report_names_the_paths_it_fitted() {
    use crate::feffit_ui::ReportKind;
    let dir = folder("reportpaths", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    for n in 1..=3 {
        let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../feffit/tests/data");
        let path = format!("{data}/feff000{n}.dat");
        let args = serde_json::from_value(serde_json::json!({ "path": path })).unwrap();
        h.state_mut().mcp_add_path(args).unwrap();
    }
    let args = serde_json::json!({ "index": 0, "enabled": false });
    let args = serde_json::from_value(args).unwrap();
    output_files::ask(&mut h, |reply| crate::mcp::McpRequest::SetPath {
        args,
        reply,
    })
    .unwrap();
    h.state_mut().feffit.set_fit_mode(FitMode::Fit);
    h.state_mut().run_feffit();
    settle(&mut h);
    let feffit = &h.state().feffit;
    let named = |text: &str, start: &str| {
        let lines = text.lines().map(str::trim);
        let named = lines.filter(|l| l.starts_with(start) && l.ends_with(':'));
        named.map(str::to_owned).collect::<Vec<_>>()
    };
    let summary = feffit.report_for(ReportKind::PathSumm);
    assert_eq!(
        named(&summary, "path "),
        ["path 2, feff0002.dat:", "path 3, feff0003.dat:"]
    );
    let report = feffit.report_text();
    let of = |n: usize| report.matches(&format!("  ds0 path{n} ")).count();
    assert!(of(2) > 0 && of(2) == of(3), "{report}");
    assert_eq!(of(0) + of(1), 0, "{report}");
    assert!(
        report.contains("  path2: feff0002.dat\n  path3: feff0003.dat\n"),
        "{report}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_zoomed_fit_stays_so_while_groups_are_reduced() {
    let dir = folder("fitzoom", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    h.state_mut().run_feffit();
    settle(&mut h);
    let whole = {
        show_tab(&mut h, Tab::Feffit);
        h.state().plot.x_limits()
    };
    h.state_mut().plot.set_graph_x_limits(1.0, 3.0);
    h.run();
    let fit = main_graph(&h);
    assert!(h.state_mut().run_reduction());
    settle(&mut h);
    h.run();
    assert_eq!(main_graph(&h), fit);
    assert_eq!(h.state().plot.x_limits(), (1.0, 3.0));
    // Another space is another graph, seen whole.
    let args = serde_json::from_value(serde_json::json!({ "space": "k" })).unwrap();
    h.state_mut().apply_mcp_feffit_graph(&args).unwrap();
    h.run();
    assert!(h.state().plot.x_limits().1 > whole.1);
    std::fs::remove_dir_all(dir).unwrap();
}

/// `text` with NaN for the value of row `row` in column `column`.
fn with_a_gap(text: &str, column: usize, row: usize) -> String {
    let mut data = 0;
    let line = |l: &str| {
        let mut words: Vec<&str> = l.split_whitespace().collect();
        if !l.starts_with('#') && !words.is_empty() {
            data += 1;
            if data == row {
                words[column] = "NaN";
            }
        }
        words.join(" ") + "\n"
    };
    text.lines().map(line).collect()
}

/// A scan with a missing reading, or a project's χ(k) with one, overlaid.
#[test]
fn a_zoomed_graph_with_a_missing_value_stays_so_when_nothing_changed() {
    let gap = with_a_gap(&shifted(0.5), 1, 20);
    let dir = folder("gapzoom", &[("a.dat", CU_XMU), ("b.dat", &gap)]);
    let prj = dir.join("kinds.prj");
    write_kinds_project(&prj);
    let mut project = feffit::xasdata::AthenaProject::read(&prj).unwrap();
    project.records[1].y[50] = f64::NAN;
    project.write(&prj).unwrap();
    let mut h = harness();
    load(&mut h, &[dir.join("a.dat"), dir.join("b.dat")]);
    assert!(h.state_mut().load_athena(prj));
    settle(&mut h);
    let gaps = |v: Option<&Vec<f64>>| v.is_some_and(|v| v.iter().any(|v| v.is_nan()));
    let groups = &h.state().session.groups;
    assert!(gaps(groups[1].norm.as_ref()) && gaps(groups[3].chi.as_ref()));

    let app = h.state_mut();
    app.tab = Tab::Autobk;
    app.show_all_groups = true;
    app.session.current = Some(0);
    app.session.selected.clear();
    for graph in GraphType::ALL {
        h.state_mut().reduction.graph = graph;
        h.run();
        h.get_by_label("Autobk Start").click_accesskit();
        settle(&mut h);
        let limits = |h: &Harness<'static, XafsViewApp>| {
            let plot = &h.state().plot;
            (plot.x_limits(), plot.y_limits(YAxis::Left).unwrap())
        };
        let ((x0, x1), (y0, y1)) = limits(&h);
        let part = |lo: f64, hi: f64| (lo + 0.4 * (hi - lo), lo + 0.6 * (hi - lo));
        let (x, y) = (part(x0, x1), part(y0, y1));
        let plot = &mut h.state_mut().plot;
        plot.set_graph_x_limits(x.0, x.1);
        plot.set_graph_y_limits(y.0, y.1, YAxis::Left);
        h.run();
        let zoomed = limits(&h);
        assert_ne!(zoomed, ((x0, x1), (y0, y1)));
        h.get_by_label("Autobk Start").click_accesskit();
        settle(&mut h);
        h.run();
        assert_eq!(limits(&h), zoomed, "{}", graph.label());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The library takes a standard of one point, and one with a k twice.
#[test]
fn a_theory_no_background_can_be_computed_with_leaves_the_one_before() {
    use crate::mcp::McpRequest;
    let good: String = (0..=400)
        .map(|i| 0.05 * f64::from(i))
        .map(|k| format!("{k} {}\n", (4.4 * k).sin() / (1.0 + k)))
        .collect();
    let refused = [
        ("chi.chi", "chi_std at k_std 2.45 must be a finite number"),
        ("k.chi", "k_std[400] must be a finite number"),
        ("size.chi", "chi_std at k_std 5, 1e200, must be between"),
    ];
    let files = [
        ("a.dat", CU_XMU),
        ("good.chi", &good),
        (refused[0].0, &with_a_gap(&good, 1, 50)),
        (refused[1].0, &with_a_gap(&good, 0, 50)),
        (refused[2].0, "0 0\n5 1e200\n20 0\n"),
        ("one.chi", "0 0.1\n"),
        ("twice.chi", "0 0\n5 0.1\n5 0.2\n20 0\n"),
    ];
    let dir = folder("badtheory", &files);
    for by_hand in [true, false] {
        let mut h = harness();
        load(&mut h, &[dir.join("a.dat")]);
        h.state_mut().tab = Tab::Autobk;
        h.run();
        let pick = |h: &mut Harness<'static, XafsViewApp>, name: &str| {
            let path = dir.join(name);
            if by_hand {
                crate::desktop::PICKED.set(Some(path));
                click(h, "Load…");
            } else {
                let args = serde_json::from_value(serde_json::json!({ "path": path })).unwrap();
                let told = h.state_mut().apply_mcp_theory(&args);
                assert_eq!(told.is_err(), refused.iter().any(|(bad, _)| *bad == name));
                h.run();
            }
        };
        let theory = |h: &Harness<'static, XafsViewApp>| {
            let t = h.state().reduction.theory.as_ref().unwrap();
            (t.name.clone(), t.k.clone(), t.chi.clone())
        };
        let run = |h: &mut Harness<'static, XafsViewApp>| {
            output_files::ask(h, |reply| McpRequest::RunAutobk { reply }).unwrap();
            let g = &h.state().session.groups[0];
            (g.bkg.clone().unwrap(), g.chi.clone().unwrap())
        };
        pick(&mut h, "good.chi");
        let (before, made) = (theory(&h), run(&mut h));
        for (name, why) in refused {
            pick(&mut h, name);
            let line = h.state().status.line();
            assert!(
                line.starts_with(&format!("Theory open failed: {why}")),
                "{line}"
            );
            assert_eq!(theory(&h), before, "{name}");
            let g = &h.state().session.groups[0];
            assert_eq!(g.bkg.as_ref(), Some(&made.0), "{name}");
            assert_eq!(g.chi.as_ref(), Some(&made.1), "{name}");
        }
        assert_eq!(run(&mut h), made);
        for name in ["one.chi", "twice.chi"] {
            pick(&mut h, name);
            assert_eq!(theory(&h).0, name);
            assert_ne!(run(&mut h), made, "{name}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_scan_with_a_missing_energy_keeps_what_is_typed_in_edit_mu() {
    let dir = folder("gapenergy", &[("a.dat", &with_a_gap(CU_XMU, 0, 20))]);
    let mut h = harness();
    load(&mut h, &[dir.join("a.dat")]);
    assert!(h.state().session.groups[0].energy.last().unwrap().is_nan());
    h.state_mut().open_edit_xmu();
    h.run();
    h.get_by_value("8786.2 eV").focus();
    h.run();
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("8800".to_owned()));
    for _ in 0..3 {
        h.step();
    }
    h.key_press(egui::Key::Enter);
    h.run();
    h.get_by_value("8800.0 eV");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A row without an energy is sorted last and one at −∞ first: the window opens
/// with the energies the scan has, and each edit can be made with them. A scan
/// with no energy at all has nothing to edit by.
#[test]
fn edit_mu_opens_with_the_energies_the_scan_has() {
    let gap = |energy: &str| with_a_gap(CU_XMU, 0, 20).replace("NaN", energy);
    let files = [
        ("whole.dat", CU_XMU.to_owned()),
        ("missing.dat", gap("NaN")),
        ("below.dat", gap("-inf")),
        ("above.dat", gap("inf")),
    ];
    let texts: Vec<_> = files.iter().map(|(f, t)| (*f, t.as_str())).collect();
    let dir = folder("editgap", &texts);
    let mut h = harness();
    load(&mut h, &files.each_ref().map(|(f, _)| dir.join(f)));
    h.state_mut().open_edit_xmu();
    let press = |h: &mut Harness<'static, XafsViewApp>, i: usize, button: &str| {
        let app = h.state_mut();
        app.session.current = Some(i);
        h.run();
        click(h, button);
        let app = h.state_mut();
        let left = app.session.groups[i].energy.clone();
        let said = app.status.line().to_string();
        app.dispatch_clean_action(CleanAction::Undo).0.expect(&said);
        left
    };
    let whole = h.state().session.groups[0].energy.clone();
    let mid = 0.5 * (whole[0] + whole[whole.len() - 1]);
    for (i, (name, _)) in files.iter().enumerate().skip(1) {
        let had = h.state().session.groups[i].energy.clone();
        let measured: Vec<f64> = had.iter().copied().filter(|e| e.is_finite()).collect();
        assert!(measured.len() + 1 == had.len() && had.len() == whole.len());
        assert_eq!(press(&mut h, i, "Trim to window"), measured, "{name}");
        let left = press(&mut h, i, "Remove range");
        let left: Vec<f64> = left.into_iter().filter(|e| e.is_finite()).collect();
        let below: Vec<f64> = measured.iter().copied().filter(|e| *e < mid).collect();
        assert_eq!(left, below, "{name}");
        let left = press(&mut h, i, "Remove point");
        let gone: Vec<f64> = measured.into_iter().filter(|e| !left.contains(e)).collect();
        assert!(
            matches!(gone[..], [e] if (e - mid).abs() < 5.0),
            "{name}: {gone:?}"
        );
    }

    let nan = f64::NAN;
    for (energy, trimmed, without_the_point) in [
        ([8979.0, nan, nan], 1, 2),
        ([-f64::INFINITY, 8979.0, nan], 1, 2),
        ([nan; 3], 3, 3),
    ] {
        let few = |h: &mut Harness<'static, XafsViewApp>, button: &str| {
            let session = &mut h.state_mut().session;
            session.add_group(XasGroup::from_mu("few", energy.to_vec(), vec![1.0; 3]));
            session.current = Some(session.groups.len() - 1);
            h.run();
            click(h, button);
            h.state().session.current_group().unwrap().len()
        };
        assert_eq!(few(&mut h, "Trim to window"), trimmed, "{energy:?}");
        let left = few(&mut h, "Remove point");
        assert_eq!(left, without_the_point, "{energy:?}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A XANES map of scans that each miss an energy is built over the energies they
/// share, by its button and by its tool, without an end typed.
#[test]
fn an_insitu_map_of_scans_missing_an_energy_needs_no_end_typed() {
    for (n, energy) in ["NaN", "-inf", "inf"].into_iter().enumerate() {
        let text = with_a_gap(CU_XMU, 0, 20).replace("NaN", energy);
        let dir = folder(
            &format!("insitugap{n}"),
            &[("a.dat", &text), ("b.dat", &text)],
        );
        let mut h = harness();
        load(&mut h, &[dir.join("a.dat"), dir.join("b.dat")]);
        let app = h.state_mut();
        let args = serde_json::from_value(serde_json::json!({"channel": "xanes"})).unwrap();
        let report = app.insitu.apply_mcp(&app.session.groups, &args);
        let report = report.expect(energy);
        assert!(report.contains("x 8786.2"), "{energy}: {report}");
        app.insitu.open = true;
        h.run();
        click(&mut h, "Build map");
        h.get_by_label("Built from 2 group(s).");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// A χ(k) finer than the transform's grid can be missing a point the transform
/// does not use.
#[test]
fn a_run_with_a_missing_value_is_stale_only_once_its_data_changed() {
    use feffit::xasdata::XasGroup;
    let k: Vec<f64> = (0..=1600).map(|i| 0.01 * f64::from(i)).collect();
    let mut chi: Vec<f64> = k.iter().map(|k| (4.4 * k).sin() / (1.0 + k)).collect();
    chi[202] = f64::NAN;
    let mut h = harness();
    let groups = &mut h.state_mut().session;
    groups.add_group(XasGroup::from_chi("fine", k, chi));
    groups.current = Some(0);
    h.state_mut().feffit.set_fit_mode(FitMode::OnlyFt);
    h.state_mut().run_feffit();
    settle(&mut h);
    let stale = |h: &Harness<'static, XafsViewApp>| {
        let app = h.state();
        !app.feffit.plot().unwrap().is_of(&app.session.groups[0])
    };
    assert!(!stale(&h));
    for (at, now) in [(203, f64::NAN), (202, 0.5)] {
        let was = h.state().session.groups[0].clone();
        let changed = |g: &mut XasGroup| g.chi.as_mut().unwrap()[at] = now;
        h.state_mut().session.change(0, changed);
        assert!(stale(&h), "{at}");
        h.state_mut().session.change(0, |g| *g = was);
        assert!(!stale(&h), "{at} put back");
    }
}

/// A refused run of all groups with NaN in the `feffit.inp` read is the newest
/// there is, until the setup is changed.
#[test]
fn a_run_of_a_feffit_inp_with_a_missing_number_is_not_stale() {
    use crate::mcp::McpRequest;
    use serde_json::{from_value, json};
    let feff = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../feffit/tests/data/feff0001.dat"
    );
    for (n, head) in [
        "kmin = nan kmax = 12\nguess amp = 1\n",
        "kmin = 3 kmax = 12\nguess amp = nan\n",
    ]
    .into_iter()
    .enumerate()
    {
        let inp = format!("{head}path 1 {feff}\ns02 1 amp\n");
        let files = [("a.dat", CU_XMU), ("fit.inp", &inp)];
        let dir = folder(&format!("gapinp{n}"), &files);
        let mut h = harness();
        load(&mut h, &[dir.join("a.dat")]);
        let args = from_value(json!({ "action": "load_inp", "path": dir.join("fit.inp") }));
        let args = args.unwrap();
        output_files::ask(&mut h, |reply| McpRequest::FeffitFile { args, reply }).unwrap();
        h.state_mut().feffit.set_fit_mode(FitMode::Fit);
        let batch = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
            let args = from_value(args).unwrap();
            let told = output_files::ask(h, |reply| McpRequest::FeffitBatch { args, reply });
            told.unwrap_or_else(|e| e)
        };
        let ran = batch(&mut h, json!({ "action": "run_all" }));
        assert!(ran.contains("a: error: "), "{ran}");
        assert!(!ran.contains("stale"), "{ran}");
        h.state_mut().feffit.ft_mut().kmax = 11.0;
        let told = batch(&mut h, json!({}));
        assert!(told.contains("stale"), "{told}");
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_fit_refused_for_a_path_names_it_as_the_tab_does() {
    use crate::mcp::McpRequest;
    use serde_json::{from_value, json};
    let dir = folder("refusedpath", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    for n in 1..=2 {
        let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../feffit/tests/data");
        let path = format!("{data}/feff000{n}.dat");
        let args = from_value(json!({ "path": path })).unwrap();
        h.state_mut().mcp_add_path(args).unwrap();
    }
    let mut set = |args: serde_json::Value| {
        let args = from_value(args).unwrap();
        output_files::ask(&mut h, |reply| McpRequest::SetPath { args, reply }).unwrap()
    };
    set(json!({ "index": 0, "enabled": false }));
    let told = set(json!({ "index": 1, "degen": "1e20" }));

    let why = "path 2, feff0002.dat: degen must be";
    for (mode, failed) in [
        (FitMode::Fit, "fit failed: "),
        (FitMode::NoFit, "model eval failed: "),
    ] {
        h.state_mut().feffit.set_fit_mode(mode);
        h.state_mut().run_feffit();
        settle(&mut h);
        let line = h.state().status.line();
        assert!(line.contains(&format!("{failed}{why}")), "{line}");
    }
    let fit = output_files::ask(&mut h, |reply| McpRequest::RunFit { mode: None, reply });
    let fit = fit.unwrap_err();
    assert!(fit.contains(why), "{fit}");
    let args = from_value(json!({ "action": "run_all" })).unwrap();
    let batch = output_files::ask(&mut h, |reply| McpRequest::FeffitBatch { args, reply });
    let batch = batch.unwrap_or_else(|e| e);
    assert!(batch.contains(why), "{batch}");
    let args = from_value(json!({})).unwrap();
    let state = output_files::ask(&mut h, |reply| McpRequest::FeffitBatch { args, reply });
    let state = state.unwrap();
    assert!(state.contains(why), "{state}");

    assert!(
        told.starts_with("index 1: path 2 \"feff0002.dat\""),
        "{told}"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_call_that_switches_the_tab_or_graph_says_so() {
    use crate::mcp::McpRequest;
    use serde_json::{from_value, json};
    let files = [("cu.dat", CU_XMU), ("a.dat", CU_XMU), ("b.dat", CU_XMU)];
    let dir = folder("switched", &files);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    h.state_mut().session.folders.atoms_dir = Some(dir.join("feff"));
    h.state_mut().session.change(0, |g| g.mu[5] += 0.03);
    let on = |h: &mut Harness<'static, XafsViewApp>, tab: Tab| {
        h.state_mut().tab = tab;
        h.state_mut().reduction.graph = GraphType::ChiR;
        h.run();
    };
    let last = |told: &str| told.lines().last().unwrap().to_owned();
    let both = "switched: tab = \"Autobk\"; graph = \"XMU + BKG\"";

    let deglitch = |h: &mut Harness<'static, XafsViewApp>| {
        let nsig = Some(from_value(json!(3.0)).unwrap());
        output_files::ask(h, |reply| McpRequest::Deglitch {
            nsig,
            apply: false,
            reply,
        })
        .unwrap()
    };
    on(&mut h, Tab::Feffit);
    let told = deglitch(&mut h);
    assert!(told.starts_with("1 candidate(s)"), "{told}");
    assert_eq!(last(&told), both, "{told}");
    assert!(!deglitch(&mut h).contains("switched"));

    on(&mut h, Tab::Feffit);
    let args = from_value(json!({ "action": "find", "nsig": 3.0 })).unwrap();
    let told = output_files::ask(&mut h, |reply| McpRequest::EditMu { args, reply }).unwrap();
    assert_eq!(last(&told), both, "{told}");

    let loaded = |h: &mut Harness<'static, XafsViewApp>, files: &[&str]| {
        let paths = files.iter().map(|f| dir.join(f)).collect();
        output_files::ask(h, |reply| McpRequest::LoadData { paths, reply }).unwrap()
    };
    on(&mut h, Tab::Autobk);
    std::fs::write(dir.join("one.dat"), CU_XMU).unwrap();
    let told = loaded(&mut h, &["one.dat"]);
    assert_eq!(last(&told), "switched: graph = \"XMU + BKG\"", "{told}");
    on(&mut h, Tab::Feffit);
    let told = loaded(&mut h, &["a.dat", "b.dat"]);
    assert_eq!(
        last(&told),
        "switched: graph = \"XMU + BKG\"; not on screen: the Feffit tab is in front, \
         set_tab \"Autobk\" shows this graph",
        "{told}"
    );

    let feff = "switched: tab = \"Feff\"";
    on(&mut h, Tab::Atoms);
    let args = from_value(json!({})).unwrap();
    let told = output_files::ask(&mut h, |reply| McpRequest::BuildFeffInp { args, reply });
    let told = told.unwrap();
    assert_eq!(last(&told), feff, "{told}");
    on(&mut h, Tab::Feffit);
    h.state_mut().feff_inp = "TITLE no atoms\n".to_owned();
    let told = output_files::ask(&mut h, |reply| McpRequest::RunFeff {
        backend: None,
        reply,
    });
    let told = told.unwrap_err();
    assert_eq!(last(&told), feff, "{told}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn saving_items_names_the_fitted_paths_outside_the_range() {
    use serde_json::json;
    let dir = folder("outsiderange", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    h.state_mut().session.folders.results_dir = Some(dir.join("out"));
    load(&mut h, &[dir.join("cu.dat")]);
    h.state_mut().session.selected = [0].into();
    for n in 1..=3 {
        let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../feffit/tests/data");
        let args = json!({ "path": format!("{data}/feff000{n}.dat") });
        let args = serde_json::from_value(args).unwrap();
        h.state_mut().mcp_add_path(args).unwrap();
    }
    h.state_mut().feffit.set_fit_mode(FitMode::Fit);
    let batch = |h: &mut Harness<'static, XafsViewApp>, args: serde_json::Value| {
        let args = serde_json::from_value(args).unwrap();
        output_files::ask(h, |reply| crate::mcp::McpRequest::FeffitBatch {
            args,
            reply,
        })
        .unwrap()
    };
    let save = |from: usize, to: usize| {
        json!({
            "action": "save_items", "items": ["n"], "path_from": from, "path_to": to,
        })
    };
    let outside = |n: usize, range: &str| {
        format!("path {n}, feff000{n}.dat: not saved, its number is outside {range}")
    };
    batch(&mut h, json!({ "action": "run_all" }));

    let told = batch(&mut h, save(2, 1));
    assert!(
        told.contains(&format!(
            "; 1 fitted path(s) left out (first: {}).",
            outside(3, "1 to 2")
        )),
        "{told}"
    );
    let told = batch(&mut h, save(2, 2));
    for n in [1, 3] {
        assert!(told.contains(&outside(n, "2 to 2")), "{told}");
    }
    let told = batch(&mut h, save(1, 3));
    assert!(!told.contains("left out"), "{told}");

    batch(&mut h, json!({ "path_from": 1, "path_to": 1 }));
    h.state_mut().feffit_batch_open = true;
    h.run();
    for button in ["Save items", "Save items to work folder"] {
        h.get_by_label(button).click_accesskit();
        settle(&mut h);
    }
    let status = &h.state().status;
    let first = format!(
        "; 2 fitted path(s) left out (first: {}).",
        outside(2, "1 to 1")
    );
    assert!(status.line().ends_with(&first), "{}", status.line());
    assert!(status.text(None).contains(&outside(3, "1 to 1")));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_fit_refused_for_its_data_counts_no_data_sets() {
    use crate::mcp::McpRequest;
    use serde_json::{from_value, json};
    let dir = folder("refuseddata", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../feffit/tests/data");
    let args = from_value(json!({ "path": format!("{data}/feff0001.dat") })).unwrap();
    h.state_mut().mcp_add_path(args).unwrap();
    h.state_mut().feffit.set_fit_mode(FitMode::Fit);
    let ranges = json!({ "feffit": { "kmin": 5.0, "rmin": 1.0, "rmax": 1.005 } });
    let args = from_value(ranges).unwrap();
    output_files::ask(&mut h, |reply| McpRequest::SetParams { args, reply }).unwrap();
    for (k_end, why) in [
        (12.0, "no point of χ(R) in the fit R-range, rmin 1.00"),
        (4.0, "no data in the fit k-range 5.00"),
    ] {
        h.state_mut().session.change(0, |g| {
            let k = g.k.as_mut().unwrap();
            k.retain(|k| *k <= k_end);
            g.chi.as_mut().unwrap().truncate(k.len());
        });
        h.state_mut().run_feffit();
        settle(&mut h);
        let line = h.state().status.line().to_owned();
        assert!(line.contains(&format!("fit failed: {why}")), "{line}");
        let fit = output_files::ask(&mut h, |reply| McpRequest::RunFit { mode: None, reply });
        let fit = fit.unwrap_err();
        assert!(fit.contains(&format!("fit failed: {why}")), "{fit}");
        for args in [json!({ "action": "run_all" }), json!({})] {
            let args = from_value(args).unwrap();
            let batch = output_files::ask(&mut h, |reply| McpRequest::FeffitBatch { args, reply });
            let batch = batch.unwrap_or_else(|e| e);
            assert!(batch.contains(why) && !batch.contains("dataset"), "{batch}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_error_of_one_path_names_it_and_one_of_a_variable_the_variable() {
    use crate::mcp::McpRequest;
    use serde_json::{Value, from_value, json};
    let dir = folder("whosefault", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    for n in 1..=2 {
        let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../feffit/tests/data");
        let args = from_value(json!({ "path": format!("{data}/feff000{n}.dat") })).unwrap();
        h.state_mut().mcp_add_path(args).unwrap();
    }
    let path = |h: &mut Harness<'static, XafsViewApp>, args: Value| {
        let args = from_value(args).unwrap();
        output_files::ask(h, |reply| McpRequest::SetPath { args, reply }).unwrap();
    };
    path(&mut h, json!({ "index": 0, "enabled": false }));

    let told = |h: &mut Harness<'static, XafsViewApp>, mode, why: &str| {
        h.state_mut().feffit.set_fit_mode(mode);
        let failed = match mode {
            FitMode::Fit => "fit failed: ",
            _ => "model eval failed: ",
        };
        h.state_mut().run_feffit();
        settle(h);
        let line = h.state().status.line().to_owned();
        assert!(line.contains(&format!("{failed}{why}")), "{line}");
        let fit = output_files::ask(h, |reply| McpRequest::RunFit { mode: None, reply });
        let fit = fit.unwrap_err();
        assert!(fit.contains(&format!("{failed}{why}")), "{fit}");
        for args in [json!({ "action": "run_all" }), json!({})] {
            let args = from_value(args).unwrap();
            let batch = output_files::ask(h, |reply| McpRequest::FeffitBatch { args, reply });
            let batch = batch.unwrap_or_else(|e| e);
            assert!(batch.contains(why), "{batch}");
        }
    };
    let both = [FitMode::Fit, FitMode::NoFit];
    for (deltar, why) in [
        ("alpha*nosuch", "unknown variable 'nosuch'"),
        ("alpha*(", "parse error"),
    ] {
        path(&mut h, json!({ "index": 1, "deltar": deltar }));
        let why = format!("path 2, feff0002.dat: path parameter expression: {why}");
        for mode in both {
            told(&mut h, mode, &why);
        }
    }
    path(
        &mut h,
        json!({ "index": 1, "deltar": "alpha", "degen": "1e10*1e10" }),
    );
    told(
        &mut h,
        FitMode::NoFit,
        "path 2, feff0002.dat: degen must be",
    );

    path(
        &mut h,
        json!({ "index": 1, "degen": "12", "deltar": "alpha*wrong" }),
    );
    let unknown = "parameter 'wrong': unknown variable 'nosuch'";
    for (expr, why) in [
        ("2*nosuch", unknown.to_owned()),
        ("reff*nosuch", unknown.to_owned()),
        (
            "sigma2_debye(1e20, 300)",
            "path 2, feff0002.dat: parameter 'wrong': 'sigma2_debye': t".to_owned(),
        ),
    ] {
        let wrong = json!({ "name": "wrong", "kind": "expr", "expr": expr });
        let args = from_value(json!({ "feffit": { "params": [wrong] } })).unwrap();
        output_files::ask(&mut h, |reply| McpRequest::SetParams { args, reply }).unwrap();
        for mode in both {
            told(&mut h, mode, &why);
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_call_that_turns_on_show_all_says_so() {
    use crate::mcp::McpRequest;
    use serde_json::{from_value, json};
    type Ui = Harness<'static, XafsViewApp>;
    let files = [("cu.dat", CU_XMU), ("a.dat", CU_XMU), ("b.dat", CU_XMU)];
    let dir = folder("showall", &files);
    let mut h = harness();
    let off = |h: &mut Ui, tab: Tab| {
        let app = h.state_mut();
        app.tab = tab;
        app.reduction.graph = GraphType::MuBkg;
        app.show_all_groups = false;
        app.feffit_show_all_fits = false;
        h.run();
    };
    let last = |told: &str| told.lines().last().unwrap().to_owned();
    let all = "switched: show all groups = true";

    let loaded = |h: &mut Ui, files: &[&str]| {
        let paths = files.iter().map(|f| dir.join(f)).collect();
        output_files::ask(h, |reply| McpRequest::LoadData { paths, reply }).unwrap()
    };
    off(&mut h, Tab::Autobk);
    let told = loaded(&mut h, &["a.dat", "b.dat"]);
    assert_eq!(last(&told), all, "{told}");
    let told = loaded(&mut h, &["cu.dat"]);
    assert!(!told.contains("switched"), "{told}");

    h.state_mut().session.selected = [0, 1].into();
    let autobk = |reply| McpRequest::RunAutobk { reply };
    let multiple = |reply| McpRequest::RunMultiAutobk { reply };
    for run in [autobk as fn(_) -> _, multiple] {
        off(&mut h, Tab::Autobk);
        let told = output_files::ask(&mut h, run).unwrap();
        assert_eq!(last(&told), all, "{told}");
        let told = output_files::ask(&mut h, run).unwrap();
        assert!(!told.contains("switched"), "{told}");
    }

    let prj = |h: &mut Ui, action: &str| {
        let args = json!({ "action": action, "path": dir.join("both.prj") });
        let args = from_value(args).unwrap();
        output_files::ask(h, |reply| McpRequest::Athena { args, reply }).unwrap()
    };
    prj(&mut h, "save");
    off(&mut h, Tab::Feffit);
    h.state_mut().reduction.graph = GraphType::ChiR;
    let told = prj(&mut h, "open");
    assert_eq!(
        last(&told),
        format!(
            "{all}; not on screen: the Feffit tab is in front, set_tab \"Autobk\" shows this graph"
        ),
        "{told}"
    );

    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../feffit/tests/data");
    let args = from_value(json!({ "path": format!("{data}/feff0001.dat") })).unwrap();
    h.state_mut().mcp_add_path(args).unwrap();
    h.state_mut().feffit.set_fit_mode(FitMode::Fit);
    h.state_mut().session.selected = [0, 1].into();
    let fit = |h: &mut Ui| {
        output_files::ask(h, |reply| McpRequest::RunFit { mode: None, reply }).unwrap()
    };
    off(&mut h, Tab::Feffit);
    let told = fit(&mut h);
    assert_eq!(last(&told), "switched: show all fits = true", "{told}");
    let told = fit(&mut h);
    assert!(!told.contains("switched"), "{told}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn show_all_fits_of_the_feffit_tab_is_set_over_mcp() {
    use crate::mcp::McpRequest;
    use serde_json::{from_value, json};
    type Ui = Harness<'static, XafsViewApp>;
    let dir = folder("showallfits", &[("a.dat", CU_XMU), ("b.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("a.dat"), dir.join("b.dat")]);
    h.state_mut().session.selected = [0, 1].into();
    output_files::ask(&mut h, |reply| McpRequest::RunMultiAutobk { reply }).unwrap();
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../feffit/tests/data");
    let args = from_value(json!({ "path": format!("{data}/feff0001.dat") })).unwrap();
    h.state_mut().mcp_add_path(args).unwrap();
    h.state_mut().tab = Tab::Feffit;
    let mode = Some("fit".to_owned());
    output_files::ask(&mut h, |reply| McpRequest::RunFit { mode, reply }).unwrap();

    let graph = |h: &mut Ui, args: serde_json::Value| {
        let args = from_value(args).unwrap();
        let told = output_files::ask(h, |reply| McpRequest::FeffitGraph { args, reply }).unwrap();
        h.run();
        (told, main_graph(h).len() - 1)
    };
    let (told, both) = graph(&mut h, json!({ "space": "q" }));
    let (off, one) = graph(&mut h, json!({ "space": "q", "show_all_fits": false }));
    assert_eq!(both, 2 * one, "curves; {told}; {off}");
    assert!(off.contains("show all fits = false"), "{off}");
    let batch = &h.state().feffit_batch;
    assert!(batch.show_on_graph(), "the batch window's own switch");

    let (on, curves) = graph(&mut h, json!({ "show_all_fits": true }));
    assert_eq!((on, curves), (told, both), "the graph of q stays");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Open data and Plot Data's file picker over a folder where every list holds
/// more files than it shows.
fn file_windows(test: &str) -> (std::path::PathBuf, Harness<'static, XafsViewApp>) {
    use serde_json::{from_value, json};
    let scan = "Read-Energy(eV)\tCh1 (I0)\tCh2 (It)\n8900 1000 900\n8901 1000 800\n";
    let dir = folder(test, &[]);
    let write = |scans: std::ops::Range<i32>| {
        for i in scans {
            std::fs::write(dir.join(format!("Pt_{i:02}.000")), scan).unwrap();
        }
    };
    write(0..40);

    let mut h = harness();
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.session.folders.data_dir = Some(dir.clone());
    let raw = from_value(json!({"graph_item": "Transmission"})).unwrap();
    app.apply_mcp_plot_data(&ctx, raw).unwrap();
    h.run();
    click(&mut h, "ADD or DEL Data Files…");
    click(&mut h, "Pt_00.000");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    click(&mut h, "=>");
    write(40..80);
    click(&mut h, "Pt_00.000");
    click(&mut h, "<=");

    let staged = (0..40).map(|i| dir.join(format!("Pt_{i:02}.000")));
    let staged = staged.collect();
    let open_data = &mut h.state_mut().open_data;
    open_data.open_on(Some(dir.clone()), staged);
    h.run();
    (dir, h)
}

/// The panes of the file windows take the width there is: a window no one
/// drags stays as wide as it was opened.
#[test]
fn a_window_with_file_panes_keeps_its_width() {
    let (dir, mut h) = file_windows("panewidth");
    for font_size in [DEFAULT_UI_SCALE, 2.0] {
        h.ctx.set_zoom_factor(font_size);
        h.run();
        let widths = |h: &Harness<'static, XafsViewApp>| {
            ["Open data", "File selection"].map(|title| {
                h.get_by_role_and_label(egui::accesskit::Role::Window, title)
                    .rect()
                    .width()
            })
        };
        let opened = widths(&h);
        for _ in 0..20 {
            h.step();
        }
        assert_eq!(widths(&h), opened, "font size {font_size}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// In a window of the desktop, which does not grow with what is in it, nothing
/// passes the right margin and each header stands over its list, also when the
/// font size is raised with the window open.
#[test]
fn a_window_with_file_panes_shows_them_whole() {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;
    type Shown = Vec<(String, egui::Rect)>;

    let (dir, mut h) = file_windows("panewhole");
    let windows: Rc<RefCell<HashMap<String, (f32, Shown)>>> = Rc::default();
    let seen = windows.clone();
    egui::Context::set_immediate_viewport_renderer(move |ctx, viewport| {
        let (ids, builder) = (viewport.ids, viewport.builder);
        // Its size in pixels stays, so its size in points does not.
        let size = builder.inner_size.unwrap() * DEFAULT_UI_SCALE / ctx.zoom_factor();
        let mut input = egui::RawInput {
            viewport_id: ids.this,
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        let info = egui::ViewportInfo {
            parent: Some(ids.parent),
            ..Default::default()
        };
        input.viewports.insert(ids.this, info);
        let mut content = viewport.viewport_ui_cb;
        let mut out = ctx.run_ui(input, |ui| content(ui));
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let shown = nodes.iter().filter_map(|(_, node)| {
            let b = node.bounds()?;
            let min = egui::pos2(b.x0 as f32, b.y0 as f32);
            let max = egui::pos2(b.x1 as f32, b.y1 as f32);
            let name = match node.label().or(node.value()) {
                Some(text) => text.to_owned(),
                None => format!("{:?}", node.role()),
            };
            Some((name, egui::Rect::from_min_max(min, max)))
        });
        let shown = (size.x, shown.collect());
        seen.borrow_mut().insert(builder.title.unwrap(), shown);
    });
    h.ctx.set_embed_viewports(false);
    let margin = f32::from(h.ctx.global_style().spacing.window_margin.right);
    for font_size in [DEFAULT_UI_SCALE, 2.0] {
        h.ctx.set_zoom_factor(font_size);
        for _ in 0..20 {
            h.step();
        }
        for title in ["Open data", "File selection"] {
            let case = format!("{title} at font size {font_size}");
            let (width, shown) = &windows.borrow()[title];
            let past = |rect: &egui::Rect| rect.right() > width - margin + 0.5;
            let cut: Vec<_> = shown.iter().filter(|(_, rect)| past(rect)).collect();
            assert!(cut.is_empty(), "{case}, {width} wide: {cut:?}");
            let left = |name: &str| {
                let of_name = shown.iter().find(|(n, _)| n == name);
                of_name.unwrap_or_else(|| panic!("{case}: {name}")).1.left()
            };
            for (header, file) in [
                ("Available Data", "Pt_40.000"),
                ("Selected Data", "Pt_01.000"),
            ] {
                let (header, file) = (left(header), left(file));
                assert!((header - file).abs() < 1.0, "{case}: {header}, {file}");
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
