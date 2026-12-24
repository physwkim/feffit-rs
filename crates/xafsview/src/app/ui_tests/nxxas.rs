//! The spectra in a file for other programs.

use std::path::Path;

use serde_json::json;

use super::*;

const TAGS: &str = "# XDI/1.0\n# Column.1: energy eV\n# Element.symbol: Cu\n# Element.edge: K\n\
    # Element.reference: Cu\n# Element.ref_edge: K\n# Sample.name: a copper wire\n# ///\n";

type App = Harness<'static, XafsViewApp>;

fn opened(dir: &Path, files: &[&str]) -> App {
    let mut h = harness();
    h.state_mut().saving = Saving::Text;
    let files: Vec<_> = files.iter().map(|file| dir.join(file)).collect();
    load(&mut h, &files);
    click(&mut h, "File");
    click(&mut h, "Export as NXxas (.nxs)…");
    assert!(h.state().nxxas.open);
    h
}

/// A session of `files` in `dir`, for calls.
fn bench(dir: &Path, files: &[&str]) -> ToolBench {
    let mut h = harness();
    h.state_mut().saving = Saving::Text;
    let files: Vec<_> = files.iter().map(|file| dir.join(file)).collect();
    load(&mut h, &files);
    let client = crate::mcp::TestClient::new(h.ctx.clone());
    let dir = dir.to_owned();
    ToolBench { h, client, dir }
}

/// The status line of an export to `path`.
fn exported(h: &mut App, path: &Path) -> String {
    crate::desktop::SAVE_TO.set(Some(path.to_owned()));
    click(h, "Export…");
    h.state().status.line().to_owned()
}

fn has(path: &Path, text: &str) -> bool {
    let bytes = std::fs::read(path).unwrap();
    String::from_utf8_lossy(&bytes).contains(text)
}

#[test]
fn what_a_file_tells_is_exported_without_a_question() {
    let text = TAGS.to_owned() + &foil_scan(0.0, 0.0);
    let dir = folder("nxxastold", &[("a.dat", &text)]);
    let path = dir.join("told.nxs");
    let mut h = opened(&dir, &["a.dat"]);
    let asked = h.query_by_label_contains("Where the file does not tell");
    assert!(asked.is_none());
    let remarks = h.query_all_by_label_contains("guess: ");
    let remarks: Vec<_> = remarks.filter_map(|n| n.accesskit_node().value()).collect();
    assert_eq!(remarks, ["guess: sample"], "the name of the foil");
    h.get_by_label("a, foil");

    let line = exported(&mut h, &path);
    let whole = "Exported 1 group(s) with 1 reference foil(s) to told.nxs.";
    assert_eq!(line, whole);
    assert!(!h.state().nxxas.open);
    assert!(has(&path, "a copper wire"));
    for what in [
        "The element and the edge are as the file tells.",
        "The name of the sample is as the file tells.",
        "The name of the sample is a guess.",
    ] {
        assert!(has(&path, what), "{what}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_guess_is_exported_as_one_until_the_user_accepts_it() {
    let dir = folder("nxxasguess", &[("a.dat", &foil_scan(0.0, 0.0))]);
    let path = dir.join("guess.nxs");
    let guesses = [
        "The element and the edge are a guess.",
        "The name of the sample is a guess.",
    ];
    let mut h = opened(&dir, &["a.dat"]);
    let marked = |h: &App| {
        let marks = h.query_all_by_label("guess: element, edge, sample");
        marks.count()
    };
    assert_eq!(marked(&h), 2);
    let whole = "Exported 1 group(s) with 1 reference foil(s) to guess.nxs.";
    assert_eq!(exported(&mut h, &path), whole);
    assert!(guesses.iter().all(|guess| has(&path, guess)));

    let app = h.state_mut();
    app.session.change(0, |g| g.label = "wire".to_owned());
    let lines = app.nxxas.told_lines(&app.session.groups, &[0]);
    assert!(lines.starts_with("wire: Cu K, sample wire, "), "{lines}");

    click(&mut h, "File");
    click(&mut h, "Export as NXxas (.nxs)…");
    click(&mut h, "Accept the guesses");
    assert_eq!(marked(&h), 0);
    assert_eq!(exported(&mut h, &path), whole);
    assert!(!guesses.iter().any(|guess| has(&path, guess)));
    assert!(has(&path, "The element and the edge are as the user told."));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_export_names_each_group_it_leaves_out_and_why() {
    let dir = folder("nxxasleft", &[("cu.000", CU_XMU), ("cu.001", CU_XMU)]);
    let mut bench = bench(&dir, &["cu.000", "cu.001"]);
    for (tool, args) in [
        (
            "difference",
            json!({"standard": "cu_000", "data": "cu_001", "make_group": true}),
        ),
        (
            "merge",
            json!({"space": "chi", "groups": ["cu_000", "cu_001"]}),
        ),
        ("data", json!({"check": "all"})),
    ] {
        bench.call(tool, &args).unwrap();
    }
    let labels = bench.h.state().session.groups.iter();
    let labels: Vec<String> = labels.map(|g| g.label.clone()).collect();
    let (difference, chi) = (&labels[2], &labels[3]);
    let why = format!("{difference} (it is a difference spectrum); {chi} (it has no μ(E))");

    // No .xmu file tells whether it was measured.
    let path = dir.join("left.nxs");
    let h = &mut bench.h;
    h.state_mut().merge.open = false;
    h.state_mut().difference.open = false;
    h.run();
    click(h, "File");
    click(h, "Export as NXxas (.nxs)…");
    let missing = h.query_all_by_label_contains("not exported: its provenance");
    assert_eq!(missing.count(), 2);
    click(h, "measured");
    let line = exported(h, &path);
    let whole = format!("Exported 2 group(s) to left.nxs. Not exported: {why}.");
    assert_eq!(line, whole);
    assert!(has(&path, "The provenance is as the user told."));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_call_exports_what_the_window_shows() {
    let dir = folder(
        "nxxascall",
        &[
            ("a.dat", &foil_scan(0.0, 0.0)),
            ("cu.dat", CU_XMU),
            ("other.dat", CU_XMU),
        ],
    );
    let path = dir.join("call.nxs");
    let mut bench = bench(&dir, &["a.dat"]);
    load(&mut bench.h, &["cu.dat", "other.dat"].map(|f| dir.join(f)));
    let checked = json!({"indices": [0, 1]});
    bench.call("select_groups", &checked).unwrap();

    let shown = "a: Cu K, sample a, measured; guess: element, edge, sample\n\
        a, foil: Cu K, sample Cu foil, measured; guess: element, edge, sample\n\
        cu: Cu K, sample cu, ?; not exported: its provenance is not told; \
        guess: element, edge, sample";
    assert_eq!(bench.call("nxxas", &json!({})).unwrap(), shown);
    // The first spectrum is one a call may give, and is not kept either.
    let second = |spectrum: serde_json::Value| {
        let spectra = [json!({"group": "a", "element": "Ni"}), spectrum];
        json!({"path": path, "provenance": "calculated", "spectra": spectra})
    };
    for (args, why) in [
        (json!({"provenance": "guessed"}), "unknown provenance"),
        (
            second(json!({"group": "cu", "element": "Xx"})),
            "\"Xx\" is no element",
        ),
        (
            second(json!({"group": "cu", "edge": "L"})),
            "\"L\" is no edge",
        ),
        (
            second(json!({"group": "cu", "sample": " "})),
            "its sample has no name",
        ),
        (
            second(json!({"group": "cu", "foil": true})),
            "no reference foil",
        ),
        (second(json!({"group": "other"})), "not one of the groups"),
    ] {
        let told = bench.call("nxxas", &args).unwrap_err();
        assert!(told.contains(why), "{args}: {told}");
        assert!(!path.exists(), "{args}");
        assert_eq!(bench.call("nxxas", &json!({})).unwrap(), shown, "{args}");
    }

    let args = json!({
        "path": path, "provenance": "calculated", "accept_guesses": true,
        "spectra": [
            {"group": "a", "foil": true, "element": "ni"},
            {"group": "cu", "sample": "a copper film", "edge": "l3"},
        ],
    });
    let told = bench.call("nxxas", &args).unwrap();
    let want = "Exported 2 group(s) with 1 reference foil(s) to call.nxs.\n\
        a: Cu K, sample a, measured\n\
        a, foil: Ni K, sample Ni foil, measured\n\
        cu: Cu L3, sample a copper film, calculated";
    assert_eq!(told, want);
    assert_eq!(bench.h.state().status.line(), want.lines().next().unwrap());
    assert!(has(&path, "a copper film") && !has(&path, "a guess."));
    std::fs::remove_dir_all(dir).unwrap();
}
