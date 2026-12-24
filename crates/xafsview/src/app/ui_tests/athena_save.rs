//! What whoever saves an Athena project is told of the rest of the session.

use serde_json::json;

use super::*;
use crate::session::Session;

/// A program with nothing but the groups of `session`, all checked.
fn holding(session: &Session, dir: &std::path::Path) -> ToolBench {
    let mut h = harness();
    h.state_mut().session = session.clone();
    let client = crate::mcp::TestClient::new(h.ctx.clone());
    let dir = dir.to_owned();
    ToolBench { h, client, dir }
}

impl ToolBench {
    /// What a save of `n` groups says is not in the file, the same in the reply
    /// and, once, in the log.
    fn left_out(&mut self, n: usize) -> String {
        let path = self.dir.join("saved.prj");
        let save = json!({"action": "save", "path": path});
        let told = self.call("athena", &save).unwrap();
        let line = told.lines().next().unwrap();
        let status = &self.h.state().status;
        assert_eq!(status.line(), line);
        assert_eq!(status.text(None).matches(line).count(), 1);
        assert_eq!(
            told.matches("Not in the file").count(),
            line.matches("Not in the file").count()
        );

        let rest = line.strip_prefix(&format!("Saved {n} group(s) to saved.prj"));
        let rest = rest.unwrap_or_else(|| panic!("{line}"));
        let (_notes, left_out) = rest.split_once('.').unwrap();
        left_out.to_owned()
    }
}

type Calls = Vec<(&'static str, serde_json::Value)>;

/// Of what the calls leave in a session, that which is not in the file.
fn cases(path: &std::path::Path) -> Vec<(&'static str, Calls, &'static str)> {
    let add = ("add_path", json!({"path": path}));
    let fit = ("run_fit", json!({"mode": "fit"}));
    let standards = json!(["cu_000", "cu_002"]);
    let steps = json!([{"shape": "atan"}, {"shape": "gaussian"}]);
    let peak = json!({"group": "cu_000", "lineshapes": steps});
    let peaks = json!({"groups": ["cu_000", "cu_001"], "lineshapes": steps});
    let train = json!({
        "action": "train", "training": ["cu_000", "cu_001", "cu_002"], "emin": 8950, "emax": 9100,
    });
    let copper = json!({
        "a": 3.6, "b": 3.6, "c": 3.6, "alpha": 90, "beta": 90, "gamma": 90,
        "sites": [{"element": "Cu", "x": 0, "y": 0, "z": 0}],
    });

    vec![
        ("nothing", vec![], ""),
        (
            "settings",
            vec![
                ("set_params", json!({"feffit": {"kmin": 3.5}})),
                ("set_params", json!({"autobk": {"rbkg": 1.3}})),
                ("watcher", json!({"action": "status", "pattern": "cu_*"})),
                ("mback", json!({"spectrum": "cu_001", "run": false})),
                ("open_window", json!({"name": "lcf"})),
                ("open_window", json!({"name": "pca"})),
                ("open_window", json!({"name": "peak_fit"})),
                ("open_window", json!({"name": "wavelet"})),
                ("open_window", json!({"name": "insitu_map"})),
                ("plot_data", json!({"graph_item": "k.chi", "kweight": 2})),
                ("set_tab", json!({"tab": "Atoms"})),
            ],
            "",
        ),
        ("a path", vec![add.clone()], "1 FEFF path"),
        ("paths", vec![add.clone(), add.clone()], "2 FEFF paths"),
        (
            "a fit",
            vec![
                ("select_groups", json!({"indices": [0]})),
                add.clone(),
                fit.clone(),
            ],
            "2 other groups not checked, 1 FEFF path, the fit of 1 group",
        ),
        (
            "fits",
            vec![
                add.clone(),
                fit.clone(),
                ("remove_paths", json!({"indices": [0]})),
            ],
            "the fit of 3 groups",
        ),
        (
            "a transform",
            vec![("run_fit", json!({"mode": "only_ft"}))],
            "",
        ),
        (
            "a batch",
            vec![
                add.clone(),
                ("set_params", json!({"feffit": {"fit_mode": "fit"}})),
                ("feffit_batch", json!({"action": "run_all", "path_to": 1})),
                ("remove_paths", json!({"indices": [0]})),
            ],
            "the batch fit of 3 groups",
        ),
        (
            "wavelet",
            vec![("wavelet", json!({}))],
            "the wavelet transform",
        ),
        (
            "mback",
            vec![("mback", json!({"spectrum": "cu_001"}))],
            "the MBACK normalization",
        ),
        (
            "lcf",
            vec![(
                "lcf",
                json!({"target": "cu_001", "standards": standards, "emin": 8950, "emax": 9050}),
            )],
            "the LCF fit",
        ),
        (
            "lcf series",
            vec![(
                "lcf",
                json!({"standards": standards, "series": true, "emin": 8950, "emax": 9050}),
            )],
            "the LCF series of 3 groups",
        ),
        ("pca", vec![("pca", train.clone())], "the PCA of 3 groups"),
        (
            "pca fit",
            vec![
                ("pca", train),
                ("pca", json!({"action": "fit", "unknown": "cu_001"})),
            ],
            "the PCA of 3 groups, the PCA reconstruction",
        ),
        (
            "peak fit",
            vec![("peak_fit", peak)],
            "2 peak-fit lineshapes, the peak fit of 1 group",
        ),
        (
            "peak fits",
            vec![("peak_fit", peaks)],
            "2 peak-fit lineshapes, the peak fit of 2 groups",
        ),
        (
            "map",
            vec![("insitu_map", json!({"channel": "xanes"}))],
            "the in-situ map",
        ),
        (
            "cell",
            vec![("build_feff_inp", copper)],
            "the cell of the Atoms tab, the feff.inp text",
        ),
        (
            "curves",
            vec![(
                "plot_data",
                json!({"graph_item": "k.chi", "action": "add_groups"}),
            )],
            "the Plot Data curves of 3 groups",
        ),
        (
            "sent fit",
            vec![
                add.clone(),
                fit.clone(),
                ("remove_paths", json!({"indices": [0]})),
                ("plot_data", json!({"action": "send_fit"})),
            ],
            "the fit of 3 groups, the Feffit fit in Plot Data",
        ),
        (
            "one checked",
            vec![("select_groups", json!({"indices": [1]}))],
            "2 other groups not checked",
        ),
        (
            "none checked",
            vec![("select_groups", json!({"indices": []}))],
            "2 other groups not checked",
        ),
        (
            "all but one",
            vec![("select_groups", json!({"indices": [0, 1]}))],
            "1 other group not checked",
        ),
    ]
}

/// Three reduced groups, in the folder of a FEFF run.
fn reduced(test: &str) -> (Session, std::path::PathBuf) {
    let bench = ToolBench::new(test);
    (bench.h.state().session.clone(), bench.dir)
}

fn told_after(calls: Calls, session: &Session, dir: &std::path::Path) -> String {
    let mut bench = holding(session, dir);
    for (tool, args) in calls {
        let answer = bench.call(tool, &args);
        answer.unwrap_or_else(|e| panic!("{tool} {args}: {e}"));
    }
    bench.h.step();
    let targets = bench.h.state().session.run_targets();
    bench.left_out(targets.len())
}

#[test]
fn an_athena_save_tells_what_is_not_in_the_file() {
    let (session, dir) = reduced("athenarest");
    let mut wrong = Vec::new();
    for (case, calls, expected) in cases(&dir.join("feff/feff0001.dat")) {
        let told = told_after(calls, &session, &dir);
        let expected = match expected {
            "" => String::new(),
            work => format!(" Not in the file: {work}."),
        };
        if told != expected {
            wrong.push(format!("{case}: {told:?}"));
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// One of four groups, a merged χ(k), has no μ(E) to fit.
#[test]
fn an_athena_save_tells_of_the_groups_an_lcf_series_fitted() {
    let (session, dir) = reduced("athenaseries");
    let mut bench = holding(&session, &dir);
    let merge = json!({"space": "chi", "groups": ["cu_000", "cu_001", "cu_002"]});
    bench.call("merge", &merge).unwrap();
    bench.call("data", &json!({"check": "all"})).unwrap();
    let mut series = |emin, emax| {
        let standards = ["cu_000", "cu_002"];
        let args = json!({"standards": standards, "series": true, "emin": emin, "emax": emax});
        let answer = bench.call("lcf", &args);
        (answer.is_ok(), bench.left_out(4))
    };
    let some = " Not in the file: the LCF series of 3 groups.".to_owned();
    assert_eq!(series(8950, 9050), (true, some));
    // No point of any group is there.
    assert_eq!(series(7000, 7050), (false, String::new()));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_athena_save_tells_of_an_in_situ_map_and_its_peak_fit() {
    let (session, dir) = reduced("athenamap");
    let mut bench = holding(&session, &dir);
    let mut told = |args: serde_json::Value, press: &[&str]| {
        bench.call("insitu_map", &args).unwrap();
        bench.h.run();
        for name in press {
            click(&mut bench.h, name);
        }
        bench.left_out(3)
    };
    let left_out = |work: &str| format!(" Not in the file: {work}.");
    let both = left_out("the in-situ map, the peak fit of an in-situ profile");
    let file = dir.join("map.dat");
    let build = json!({"channel": "xanes", "scan": 1, "x": 9000, "save": file});
    let again = json!({"channel": "xanes"});
    let open = json!({"file": file, "scan": 1, "x": 9000});

    assert_eq!(told(build, &[]), left_out("the in-situ map"));
    assert_eq!(told(json!({}), &["Fit peaks"]), both);
    // Another profile hides the fit, which is there again with the first.
    assert_eq!(told(json!({"scan": 2}), &[]), both);
    assert_eq!(told(again, &[]), left_out("the in-situ map"));

    assert_eq!(told(open, &[]), "");
    let fit = left_out("the peak fit of an in-situ profile");
    assert_eq!(told(json!({}), &["Fit peaks"]), fit);
    // Three scans are too few points for a fit.
    assert_eq!(told(json!({}), &["Time trace", "Fit peaks"]), "");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_athena_save_tells_of_a_feff_run_and_its_input_apart() {
    let (session, dir) = reduced("athenafeff");
    let inp = std::fs::read_to_string(dir.join("feff/feff.inp")).unwrap();
    let mut bench = holding(&session, &dir);
    bench.h.state_mut().feff_inp = inp;
    assert_eq!(bench.left_out(3), " Not in the file: the feff.inp text.");
    let folder = json!({"atoms": dir.join("again")});
    bench.call("folders", &folder).unwrap();
    bench.call("run_feff", &json!({})).unwrap();
    bench.h.state_mut().feff_inp = "\n".to_owned();
    assert_eq!(bench.left_out(3), " Not in the file: the FEFF run.");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_athena_save_without_a_group_tells_only_that() {
    let mut h = harness();
    h.state_mut().feff_inp = "TITLE".to_owned();
    let answer = h.state_mut().save_athena("saved.prj".as_ref());
    assert_eq!(answer, Err("No data to save.".to_owned()));
}
