use super::*;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable};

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

/// Step frames until the background job has been applied. The first step
/// delivers a queued click, which is what starts the job.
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
    h.run();
}

/// Stage `files` in the Open data loader, press its Autobk Start, and wait for
/// the build-and-reduce job.
fn load(h: &mut Harness<'static, XafsViewApp>, files: &[std::path::PathBuf]) {
    let app = h.state_mut();
    app.open_data.open_on(None, Vec::new());
    let names: Vec<String> = files.iter().map(|p| p.display().to_string()).collect();
    app.open_data
        .apply_mcp(None, &names, &[], false)
        .expect("raw scans");
    app.sync_import_to_representative();
    assert_eq!(app.open_data_start(), files.len());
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

#[test]
fn moving_the_ft_window_leaves_chi_as_it_is() {
    let dir = folder("ftwin", &[("cu.dat", CU_XMU)]);
    let mut h = harness();
    load(&mut h, &[dir.join("cu.dat")]);
    let before = h.state().session.groups[0].clone();
    let app = h.state_mut();
    app.reduction.kmin = 3.0;
    app.reduction.kmax = 10.0;
    assert!(app.recompute_reduction().is_some());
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
    h.get_by_label_contains("1 dropped (group list changed); 1 failed (first: short5:");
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
            standard: Some("cu".into()),
            data: Some(vec!["low".into()]),
            apply: None,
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
            form: Some("norm".into()),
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
    assert!(msg.contains("area"), "{msg}");
    assert_eq!(app.session.current_group().unwrap().label, "diff low - cu");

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
    let windows: [fn(&mut XafsViewApp); 22] = [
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
    // The second modes of the Align and Difference windows.
    click(&mut h, "Calibrate");
    click(&mut h, "Log-ratio");
    std::fs::remove_dir_all(dir).unwrap();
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
        h.key_press(egui::Key::Backspace);
        h.get_by_label(AMP_MAX).type_text(text);
        h.key_press(egui::Key::Enter);
        h.run();
        h.get_by_label(AMP_MAX).accesskit_node().numeric_value()
    };
    assert_eq!(enter("1.2"), Some(1.2));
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
