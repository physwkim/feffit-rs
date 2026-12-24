//! The data watcher in a project file: what a watch is set to, never that one
//! runs, as a project must not import anything by being opened.

use feffit::project::{Group, ProjectError, record};
use feffit::xasdata::process::align::AlignFit;

use super::{INTERVAL, PatternKind, STOP_AFTER, WatcherWindow};
use crate::group_tools::Pick;
use crate::import::BatchSetup;
use crate::project::{Part, within};

pub struct WatcherSaved {
    dir: String,
    kind: PatternKind,
    pattern: String,
    /// A number in the file, which has a `u64` as text.
    interval: usize,
    stop_after: Option<usize>,
    align: bool,
    fit: AlignFit,
    standard: Pick,
    setup: Option<BatchSetup>,
}

record! {
    struct WatcherSaved: "NXcollection" {
        dir as "folder",
        kind as "pattern_kind",
        pattern,
        interval: number in "s",
        stop_after: number,
        align,
        fit as "alignment",
        standard,
        setup as "columns",
    } with as_the_fields_take_them
}

fn as_the_fields_take_them(watch: &WatcherSaved, _: &mut Group) -> Result<(), ProjectError> {
    within(&INTERVAL, &(watch.interval as u64), "/interval")?;
    (watch.stop_after).map_or(Ok(()), |scans| within(&STOP_AFTER, &scans, "/stop_after"))
}

record! {
    enum PatternKind { Basename = "basename", Wildcard = "wildcard" }
}

record! {
    struct BatchSetup: "NXparameters" {
        spec as "read_as",
        reference,
        skip: number,
        monitors,
        number,
        source,
    }
}

impl Part for WatcherWindow {
    const PLACE: &'static str = "watcher";
    type Saved = WatcherSaved;

    fn saved(&self) -> WatcherSaved {
        let WatcherWindow {
            open: _,
            dir,
            kind,
            pattern,
            interval,
            stop_after,
            align,
            fit,
            standard,
            running: _,
            setup,
            queue: _,
            importing: _,
            count: _,
            left_out: _,
            e0_told: _,
            messages: _,
            error: _,
        } = self;
        WatcherSaved {
            dir: dir.clone(),
            kind: *kind,
            pattern: pattern.clone(),
            interval: *interval as usize,
            stop_after: (*stop_after > 0).then_some(*stop_after),
            align: *align,
            fit: *fit,
            standard: *standard,
            setup: setup.clone(),
        }
    }

    fn restore(&mut self, saved: WatcherSaved) {
        let WatcherSaved {
            dir,
            kind,
            pattern,
            interval,
            stop_after,
            align,
            fit,
            standard,
            setup,
        } = saved;
        *self = WatcherWindow {
            open: self.open,
            dir,
            kind,
            pattern,
            interval: interval as u64,
            stop_after: stop_after.unwrap_or(0),
            align,
            fit,
            standard,
            running: None,
            setup,
            queue: Vec::new(),
            importing: Vec::new(),
            count: 0,
            left_out: Vec::new(),
            e0_told: Vec::new(),
            messages: Vec::new(),
            error: None,
        };
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Instant;

    use eframe::egui;
    use eframe::egui_wgpu::RenderState;
    use feffit::project::{Member, Stored};
    use feffit::xasdata::{ColumnFile, XasGroup};

    use super::*;
    use crate::import::ImportState;
    use crate::project::refused;
    use crate::project::stage::{Screen, Shown, Stage, damaged, opened, said, screen};
    use crate::session::Session;

    impl Shown for WatcherWindow {
        fn started(_: &RenderState) -> Self {
            let mut window = WatcherWindow::new();
            window.open = true;
            window
        }

        fn shown(&mut self, ui: &mut egui::Ui, session: &Session) {
            self.tick(ui.ctx(), Instant::now());
            self.show(ui.ctx(), &session.groups, None);
        }
    }

    fn started() -> Screen<WatcherWindow> {
        let mut session = Session::new();
        for label in ["first", "second"] {
            session.add_group(XasGroup::from_mu(label, vec![1.0, 2.0], vec![0.1, 0.2]));
        }
        screen(session)
    }

    /// A folder with a scan in it, watched, and a scan written there since.
    fn watching() -> (Screen<WatcherWindow>, PathBuf) {
        let id = crate::session::fresh();
        let dir = std::env::temp_dir().join(format!("xafsview_watched_{id}"));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("scan.001"), "1 2\n").unwrap();
        let mut h = started();
        let Stage { window, session } = h.state_mut();
        let args = serde_json::json!({
            "dir": dir, "pattern": "scan", "interval": 3600, "stop_after": 7,
            "emin": -15.0, "emax": 45.0, "standard": "second", "action": "start",
        });
        let columns = ColumnFile::from_text("# e mu i0\n1 0.1 3\n2 0.2 3\n").unwrap();
        let import = ImportState::new(columns);
        let args = serde_json::from_value(args).unwrap();
        window
            .apply_mcp(&session.groups, Some(&import), &args)
            .unwrap();
        std::fs::write(dir.join("scan.002"), "1 2\n").unwrap();
        std::fs::write(dir.join("scan.003"), "1 2\n").unwrap();
        window.check(Instant::now()).unwrap();
        window.check(Instant::now()).unwrap();
        (h, dir)
    }

    #[test]
    fn a_watch_is_set_as_it_was_but_does_not_run() {
        opened(&mut started());

        let call = |h: &mut Screen<WatcherWindow>, action: &str| {
            let Stage { window, session } = h.state_mut();
            let args = serde_json::from_value(serde_json::json!({ "action": action }));
            window.apply_mcp(&session.groups, None, &args.unwrap())
        };
        let (mut watched, dir) = watching();
        let told = call(&mut watched, "status").unwrap();
        assert!(
            told.contains("1 complete scan(s) not yet imported"),
            "{told}"
        );

        // Opened in another program, and in the one that watches.
        let saved = [(); 2].map(|()| watched.state().window.saved());
        for (mut h, saved) in [started(), watched].into_iter().zip(saved) {
            h.state_mut().window.restore(saved);
            let mut other = opened(&mut h);
            for h in [&mut h, &mut other] {
                assert_eq!(call(h, "status").unwrap(), "not watching");
                assert_eq!(call(h, "check").unwrap_err(), "not watching");
                let Stage { window, session } = h.state_mut();
                assert!(window.take_queue(&session.groups).is_none());
                assert!(window.take_messages().is_empty());
                assert!(said(h).iter().any(|text| text.contains("3600")));
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_watch_no_field_takes_is_refused_at_its_place() {
        let (mut h, dir) = watching();
        h.state_mut().window.stop(false);
        std::fs::remove_dir_all(dir).unwrap();
        let taken = damaged(&mut h, |window, session| {
            window.after_import(&session.groups, &Default::default());
        });
        assert!(taken.is_empty(), "{taken:?}");

        let set = |name: &str, value: Result<Member, ProjectError>| {
            refused(&h.state().window, |part| {
                part.members.insert(name.to_owned(), value.unwrap());
            })
        };
        for (name, value, problem) in [
            ("interval", 0.store(), "is 0, outside 1 to 3600"),
            (
                "stop_after",
                100_001.store(),
                "is 100001, outside 0 to 100000",
            ),
        ] {
            assert_eq!(
                set(name, value),
                format!("/project/watcher/{name}: {problem}")
            );
        }
    }
}
