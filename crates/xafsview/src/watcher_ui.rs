//! The **Data watcher**: Athena's watch of a folder while a series is
//! measured. A scan file matching the pattern is imported with the columns
//! chosen in Open data once it is complete: when a newer matching file has
//! appeared and it has not changed since the last check, or when the watch
//! stops (Athena imports a scan one check after the next one is created, and
//! the last one on Stop). A file there when the watch starts is a scan once
//! it changes.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use feffit::xasdata::XasGroup;
use feffit::xasdata::batch::ReduceParams;
use feffit::xasdata::process::align::{AlignFit, AlignWith, align_groups, apply_alignment};

use crate::edge::SAME_EDGE;
use crate::failures::reason;
use crate::group_tools::{GroupChange, Pick, e0_line, has_mu, pick_or_kept, tails};
use crate::import::{BatchSetup, ImportState};
use crate::limit::{Limit, free};
use crate::plot::RED;
use crate::session::Groups;
use crate::status_log::{LogEntry, LogLevel, with_items};
use crate::work::{Made, Work};

mod saved;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternKind {
    /// Athena's "File basename": `<pattern>.*`.
    Basename,
    /// `*` any run of characters, `?` any one.
    Wildcard,
}

/// `*` and `?` over the whole name.
fn glob(pattern: &[char], name: &[char]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some(('*', rest)) => (0..=name.len()).any(|i| glob(rest, &name[i..])),
        Some((&c, rest)) => name
            .split_first()
            .is_some_and(|(&n, tail)| (c == '?' || c == n) && glob(rest, tail)),
    }
}

fn matches(kind: PatternKind, pattern: &str, name: &str) -> bool {
    let pattern = match kind {
        PatternKind::Basename => format!("{pattern}.*"),
        PatternKind::Wildcard => pattern.to_owned(),
    };
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    glob(&p, &n)
}

/// What a file looked like at a check.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

type Listing = BTreeMap<PathBuf, Stamp>;

/// The Interval field, in seconds.
pub(crate) const INTERVAL: Limit<u64> = Limit::new("interval", 1..=3600);
pub(crate) const STOP_AFTER: Limit<usize> = Limit::new("stop_after", 0..=100_000);

/// The scans in `dir` matching the pattern; this app's own outputs, written
/// beside each scan imported, are none.
fn listing(dir: &Path, kind: PatternKind, pattern: &str) -> std::io::Result<Listing> {
    let mut out = Listing::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !matches(kind, pattern, &name)
            || crate::open_data::is_output_file(&name, |n| dir.join(n).is_file())
        {
            continue;
        }
        // A file deleted since the folder was read is not there.
        let meta = match entry.metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            m => m?,
        };
        if meta.is_file() {
            out.insert(
                entry.path(),
                Stamp {
                    len: meta.len(),
                    modified: meta.modified().ok(),
                },
            );
        }
    }
    Ok(out)
}

/// A scan noticed but not yet complete.
struct Pending {
    path: PathBuf,
    /// Whether it appeared during the watch; else it was there before.
    new: bool,
}

/// The folder as last seen, and the scans pending in the order they were
/// noticed.
#[derive(Default)]
struct Watch {
    seen: Listing,
    pending: Vec<Pending>,
    taken: HashSet<PathBuf>,
}

impl Watch {
    fn new(seen: Listing) -> Self {
        Self {
            seen,
            ..Self::default()
        }
    }

    /// One check: the files noticed now, and those now complete.
    fn check(&mut self, now: Listing) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let changed: HashSet<&PathBuf> = now
            .iter()
            .filter(|(p, s)| self.seen.get(*p) != Some(*s))
            .map(|(p, _)| p)
            .collect();
        self.pending.retain(|p| now.contains_key(&p.path));
        let mut noticed = Vec::new();
        // In the order written, so the newest is the one under way: by name,
        // scan_10 comes before scan_9.
        let mut fresh: Vec<&PathBuf> = now.keys().filter(|p| changed.contains(p)).collect();
        fresh.sort_by_key(|p| (now[*p].modified, *p));
        for p in fresh {
            if !self.taken.contains(p) && self.pending.iter().all(|q| q.path != *p) {
                self.pending.push(Pending {
                    path: p.clone(),
                    new: !self.seen.contains_key(p),
                });
                noticed.push(p.clone());
            }
        }
        // Only a file that appears shows that the scans before it have ended:
        // one there at the start may be written to while another is under way.
        let newest = self.pending.iter().rfind(|p| p.new);
        let newest = newest.map(|p| p.path.clone());
        let (complete, rest): (Vec<Pending>, Vec<Pending>) =
            self.pending.drain(..).partition(|p| {
                newest.as_ref().is_some_and(|n| *n != p.path) && !changed.contains(&p.path)
            });
        self.pending = rest;
        let complete: Vec<PathBuf> = complete.into_iter().map(|p| p.path).collect();
        self.taken.extend(complete.iter().cloned());
        self.seen = now;
        (noticed, complete)
    }

    /// Every scan still pending, the one under way included.
    fn stop(&mut self) -> Vec<PathBuf> {
        let out: Vec<PathBuf> = self.pending.drain(..).map(|p| p.path).collect();
        self.taken.extend(out.iter().cloned());
        out
    }
}

struct Running {
    dir: PathBuf,
    kind: PatternKind,
    pattern: String,
    interval: Duration,
    /// When the folder was last checked, or the watch began.
    last: Instant,
    /// Why the last check failed; the next that succeeds clears it.
    failed: Option<String>,
    watch: Watch,
}

impl Running {
    /// How long until the next check is due; none once it is.
    fn wait(&self, now: Instant) -> Duration {
        self.interval
            .saturating_sub(now.saturating_duration_since(self.last))
    }

    fn what(&self) -> String {
        match self.kind {
            PatternKind::Basename => format!("{}.*", self.pattern),
            PatternKind::Wildcard => self.pattern.clone(),
        }
    }
}

fn name_of(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

pub struct WatcherWindow {
    pub open: bool,
    dir: String,
    kind: PatternKind,
    pattern: String,
    interval: u64,
    stop_after: usize,
    align: bool,
    fit: AlignFit,
    standard: Pick,
    running: Option<Running>,
    /// How the last watch started reads its scans: the columns as chosen
    /// then, whatever Open data shows since.
    setup: Option<BatchSetup>,
    /// Complete scans waiting for the import job.
    queue: Vec<PathBuf>,
    /// Scans handed to the import job, to count and align once it is applied.
    importing: Vec<PathBuf>,
    /// Scans of this watch that became groups.
    count: usize,
    /// What the imports of this watch skipped, failed or did not read whole or
    /// align over the whole range, or about which E0, newest first; the log has
    /// each too.
    left_out: Vec<LogEntry>,
    /// What this watch told of the E0 of a group it aligns to.
    e0_told: Vec<String>,
    messages: Vec<String>,
    error: Option<String>,
}

impl Work for WatcherWindow {
    /// What a watch brought in are groups.
    fn work(&self, _: &Groups) -> Vec<Made> {
        Vec::new()
    }
}

impl WatcherWindow {
    pub fn new() -> Self {
        Self {
            open: false,
            dir: String::new(),
            kind: PatternKind::Basename,
            pattern: String::new(),
            interval: 120,
            stop_after: 0,
            align: true,
            fit: AlignFit::default(),
            standard: Pick::default(),
            running: None,
            setup: None,
            queue: Vec::new(),
            importing: Vec::new(),
            count: 0,
            left_out: Vec::new(),
            e0_told: Vec::new(),
            messages: Vec::new(),
            error: None,
        }
    }

    fn say(&mut self, m: String) {
        self.messages.push(m);
    }

    /// Log what an import skipped or could not do, and keep it for `status`.
    fn leave_out(&mut self, m: String) {
        self.left_out.insert(0, LogEntry::info(m.clone()));
        self.say(m);
    }

    /// What the import job failed at or did not read, as the job logs it.
    pub fn import_told(&mut self, items: &[LogEntry]) {
        let items = items.iter().rev().map(|e| LogEntry {
            level: e.level,
            message: e.message.clone(),
        });
        self.left_out.splice(0..0, items);
    }

    /// The group `scan` is aligned to: the one picked, else the first with μ(E)
    /// at the scan's edge, which is the scan itself if it is the first there.
    fn standard_of(&self, groups: &Groups, scan: &XasGroup) -> Result<usize, String> {
        if let Some(picked) = self.standard.at(groups) {
            return Ok(picked);
        }
        let e0 = scan.e0_or_find().map_err(|e| e.to_string())?;
        let at_its_edge = |g: &XasGroup| {
            has_mu(g) && (g.e0_or_find()).is_ok_and(|other| (other - e0).abs() <= SAME_EDGE)
        };
        (groups.iter().position(at_its_edge)).ok_or_else(|| "it has no μ(E)".to_owned())
    }

    /// What is wrong with the E0 scans are aligned to `standard` about, unless
    /// this watch told it before.
    fn e0_news(&mut self, standard: &XasGroup, with: AlignWith) -> Option<String> {
        let line = e0_line(standard, with).filter(|line| !self.e0_told.contains(line))?;
        self.e0_told.push(line.clone());
        Some(line)
    }

    /// The status-line messages since the last call.
    pub fn take_messages(&mut self) -> Vec<String> {
        std::mem::take(&mut self.messages)
    }

    /// Start watching, from what the folder holds now; the scans are read with
    /// the columns `import` has chosen now.
    fn start(&mut self, groups: &Groups, import: Option<&ImportState>) -> Result<String, String> {
        let (dir, pattern, setup) = self.ready(import, &self.dir, &self.pattern, self.interval)?;
        let seen = listing(&dir, self.kind, &pattern).map_err(|e| e.to_string())?;
        let standard = self.standard.at(groups).filter(|_| self.align);
        let interval = Duration::from_secs(self.interval);
        let run = Running {
            dir,
            kind: self.kind,
            pattern,
            interval,
            last: Instant::now(),
            failed: None,
            watch: Watch::new(seen),
        };
        let mut msg = format!(
            "Started watching for {} in {} (checking every {} seconds)",
            run.what(),
            run.dir.display(),
            self.interval
        );
        self.count = 0;
        self.left_out.clear();
        self.e0_told.clear();
        if let Some(line) = standard.and_then(|i| self.e0_news(&groups[i], AlignWith::Mu)) {
            msg += &format!("; {line}");
        }
        self.error = None;
        self.running = Some(run);
        self.setup = Some(setup);
        self.say(msg.clone());
        Ok(msg)
    }

    /// What a watch on `dir` for `pattern` every `interval` seconds needs to
    /// start, checked: the folder, the pattern, and the columns `import` has
    /// chosen to read the scans with.
    fn ready(
        &self,
        import: Option<&ImportState>,
        dir: &str,
        pattern: &str,
        interval: u64,
    ) -> Result<(PathBuf, String, BatchSetup), String> {
        if self.running.is_some() {
            return Err("already watching".to_owned());
        }
        // They are read with the last watch's columns and counted to it.
        if !self.queue.is_empty() || !self.importing.is_empty() {
            return Err("the last watch's scans are still being imported".to_owned());
        }
        let Some(import) = import else {
            return Err(
                "open one scan of the series in Open data first, to choose its columns".to_owned(),
            );
        };
        let setup = import
            .batch_setup()
            .map_err(|e| format!("the columns chosen in Open data cannot be read: {e}"))?;
        let pattern = pattern.trim().to_owned();
        if pattern.is_empty() {
            return Err("You did not provide a filename pattern to watch".to_owned());
        }
        if interval == 0 {
            return Err("The timer interval must be a positive integer".to_owned());
        }
        let dir = PathBuf::from(dir.trim());
        if !dir.is_dir() {
            return Err("Your directory does not exist".to_owned());
        }
        Ok((dir, pattern, setup))
    }

    /// Stop watching; with `import`, the scans still pending are imported.
    fn stop(&mut self, import: bool) -> Option<String> {
        let mut run = self.running.take()?;
        let last = run.watch.stop();
        let msg = if import {
            self.queue.extend(last);
            format!(
                "Stopped watching for {} in {}",
                run.what(),
                run.dir.display()
            )
        } else {
            format!(
                "Stopped watching for {} in {} after {} scans",
                run.what(),
                run.dir.display(),
                self.count
            )
        };
        self.say(msg.clone());
        Some(msg)
    }

    /// Check the folder now.
    fn check(&mut self, now: Instant) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
        let Some(run) = &mut self.running else {
            return Err("not watching".to_owned());
        };
        run.last = now;
        let found = listing(&run.dir, run.kind, &run.pattern)
            .map_err(|e| format!("{}: {e}", run.dir.display()));
        run.failed = found.as_ref().err().cloned();
        let found = found?;
        let (noticed, complete) = run.watch.check(found);
        for p in &noticed {
            self.messages.push(format!("Noticed {}", name_of(p)));
        }
        self.queue.extend(complete.iter().cloned());
        Ok((noticed, complete))
    }

    /// The app's per-frame turn: check the folder when it is due, and keep a
    /// frame coming for the next check.
    pub fn tick(&mut self, ctx: &egui::Context, now: Instant) {
        let Some(wait) = self.running.as_ref().map(|r| r.wait(now)) else {
            return;
        };
        if wait.is_zero() {
            // A failure is shown with the watch until a check succeeds.
            let _ = self.check(now);
        }
        if let Some(r) = &self.running {
            ctx.request_repaint_after(r.wait(now));
        }
    }

    /// The complete scans to import now, once each and not those already
    /// loaded, with the setup their watch started with: no more than
    /// `stop_after` still wants, the rest waiting to replace one that fails.
    /// The watch stops once `stop_after` scans are imported, and leaves out
    /// those still waiting.
    pub fn take_queue(&mut self, groups: &Groups) -> Option<(Vec<PathBuf>, BatchSetup)> {
        let setup = self.setup.clone()?;
        let wanted = match self.stop_after {
            0 => usize::MAX,
            n => n.saturating_sub(self.count),
        };
        if wanted == 0 {
            for p in std::mem::take(&mut self.queue) {
                let n = self.stop_after;
                self.leave_out(format!(
                    "{}: not imported: the watch stops after {n} scan(s)",
                    p.display()
                ));
            }
            self.stop(false);
            return None;
        }
        let loaded: HashSet<&PathBuf> = groups.iter().filter_map(|g| g.filename.as_ref()).collect();
        let mut seen = HashSet::new();
        for p in std::mem::take(&mut self.queue) {
            if loaded.contains(&p) {
                self.leave_out(format!("{}: already loaded", p.display()));
            } else if seen.insert(p.clone()) {
                self.queue.push(p);
            }
        }
        let rest = self.queue.split_off(wanted.min(self.queue.len()));
        let out = std::mem::replace(&mut self.queue, rest);
        for p in &out {
            self.messages
                .push(format!("Importing watched file {}", name_of(p)));
        }
        self.importing.extend(out.iter().cloned());
        (!out.is_empty()).then_some((out, setup))
    }

    /// Once the import job is applied: the scans that became groups counted,
    /// and each aligned to the standard, when asked.
    pub fn after_import(&mut self, groups: &Groups, fallback: &ReduceParams) -> Vec<GroupChange> {
        let mut imported = Vec::new();
        for p in std::mem::take(&mut self.importing) {
            let path = format!("{}: ", p.display());
            if let Some(i) = groups.iter().rposition(|g| g.filename.as_ref() == Some(&p)) {
                imported.push(i);
            } else if !self
                .left_out
                .iter()
                .any(|e| e.level == LogLevel::Error && e.message.starts_with(&path))
            {
                self.leave_out(format!("{path}not imported: the import job failed"));
            }
        }
        self.count += imported.len();
        let mut out = Vec::new();
        if !self.align || imported.is_empty() {
            return out;
        }
        for i in imported {
            let mut g = groups[i].clone();
            let s = match self.standard_of(groups, &g) {
                Ok(si) if si == i => {
                    self.say(format!(
                        "{}: the first group at its edge; the scans after it are aligned to it",
                        g.label
                    ));
                    continue;
                }
                Ok(si) => &groups[si],
                Err(e) => {
                    self.leave_out(format!("{}: not aligned: {e}", g.label));
                    continue;
                }
            };
            let with = AlignWith::for_pair(s, &g);
            if let Some(line) = self.e0_news(s, with) {
                self.leave_out(line);
            }
            let aligned = align_groups(s, &g, with, &self.fit)
                .map_err(|e| reason(&g.label, &e))
                .and_then(|fit| {
                    if fit.shift.abs() > SAME_EDGE {
                        return Err(format!(
                            "aligning it to {} would move it by {:+.1} eV, over the {SAME_EDGE} \
                             eV two scans of one edge may lie apart: pick a standard of its edge",
                            s.label, fit.shift
                        ));
                    }
                    apply_alignment(&mut g, fit.shift, fit.delta_shift, fallback)
                        .map(|()| fit)
                        .map_err(|e| e.to_string())
                });
            match aligned {
                Ok(fit) => {
                    let shift = fit.shift;
                    let by = match with {
                        AlignWith::Mu => "μ(E)",
                        AlignWith::Reference => "their foils",
                    };
                    let aligned = format!(
                        "Aligned {} to {} by {shift:+.3} eV, by {by}",
                        g.label, s.label
                    );
                    let notes = fit.notes();
                    if notes.is_empty() {
                        self.say(aligned);
                    } else {
                        self.leave_out(aligned + &tails(notes));
                    }
                    out.push(GroupChange::Replace(i, g));
                }
                Err(e) => self.leave_out(format!("{}: not aligned: {e}", g.label)),
            }
        }
        out
    }

    pub fn show(&mut self, ctx: &egui::Context, groups: &Groups, import: Option<&ImportState>) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        crate::window::detached(
            ctx,
            "watcher",
            "Data watcher",
            &mut open,
            [460.0, 400.0],
            |ui| {
                self.body(ui, groups, import);
            },
        );
        self.open = open;
    }

    fn body(&mut self, ui: &mut egui::Ui, groups: &Groups, import: Option<&ImportState>) {
        let idle = self.running.is_none();
        let columns = match (&self.running, &self.setup) {
            (Some(_), Some(s)) => s.source.clone(),
            _ => import.and_then(|i| i.file().path.clone()),
        };
        match columns.as_deref() {
            Some(p) => ui.label(format!("Columns as chosen for {}", name_of(p))),
            None => ui.colored_label(
                RED,
                "Open one scan of the series in Open data first, to choose its columns.",
            ),
        };
        ui.add_enabled_ui(idle, |ui| {
            ui.horizontal(|ui| {
                let l = ui.label("Folder");
                ui.add(egui::TextEdit::singleline(&mut self.dir).desired_width(260.0))
                    .labelled_by(l.id);
                if ui.button("Browse…").clicked()
                    && let Some(d) = crate::desktop::FileDialog::new().pick_folder()
                {
                    self.dir = d.display().to_string();
                }
            });
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.kind, PatternKind::Basename, "File basename");
                ui.radio_value(&mut self.kind, PatternKind::Wildcard, "Wildcard");
            });
            ui.horizontal(|ui| {
                let l = ui.label("File pattern");
                ui.add(egui::TextEdit::singleline(&mut self.pattern).desired_width(200.0))
                    .labelled_by(l.id);
            });
            ui.weak(match self.kind {
                PatternKind::Basename => "Files named <pattern>.<anything>, e.g. sample.001",
                PatternKind::Wildcard => "* any run of characters, ? any one, e.g. sample_*.dat",
            });
            ui.horizontal(|ui| {
                let l = ui.label("Interval");
                ui.add(crate::widgets::bounded(&mut self.interval, INTERVAL.range).suffix(" s"))
                    .labelled_by(l.id);
                let l = ui.label("Stop after");
                ui.add(
                    crate::widgets::bounded(&mut self.stop_after, STOP_AFTER.range)
                        .suffix(" scans"),
                )
                .labelled_by(l.id)
                .on_hover_text("0: keep watching");
            });
            ui.checkbox(&mut self.align, "Align each group");
            if self.align {
                self.standard.combo(ui, "Align to", groups, has_mu);
                if self.standard.at(groups).is_none() {
                    ui.weak("None picked: each scan to the first group at its own edge.");
                }
                ui.weak("By the foils when both have one, else by μ(E), as Athena does.");
                ui.horizontal(|ui| {
                    let l = ui.label("Fit from");
                    ui.add(crate::widgets::number(&mut self.fit.range.0).speed(0.5))
                        .labelled_by(l.id);
                    let l = ui.label("to");
                    ui.add(crate::widgets::number(&mut self.fit.range.1).speed(0.5))
                        .labelled_by(l.id);
                    ui.label("eV");
                })
                .response
                .on_hover_text(
                    "About the standard's E₀; Athena's range is −20 to +50 eV. A foil \
                     whose signal carries the sample's edge needs the range to end \
                     before that edge.",
                );
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(idle && import.is_some(), egui::Button::new("Start"))
                .clicked()
                && let Err(e) = self.start(groups, import)
            {
                self.error = Some(e);
            }
            if ui.add_enabled(!idle, egui::Button::new("Stop")).clicked() {
                self.stop(true);
            }
            if ui
                .add_enabled(!idle, egui::Button::new("Check now"))
                .clicked()
            {
                let _ = self.check(Instant::now());
            }
        });
        if let Some(r) = &self.running {
            ui.label(format!(
                "Watching for {}: {} scan(s) imported, {} under way",
                r.what(),
                self.count,
                r.watch.pending.len()
            ));
            if let Some(e) = &r.failed {
                ui.colored_label(RED, format!("The last check failed: {e}"));
            }
        }
        if let Some(e) = &self.error {
            ui.colored_label(RED, e);
        }
    }

    /// MCP `watcher`: set the watch, then start, stop, check or report.
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        import: Option<&ImportState>,
        a: &crate::mcp::WatcherArgs,
    ) -> Result<String, String> {
        let WatcherCall {
            kind,
            interval,
            stop_after,
            standard,
            action,
        } = self.check_mcp(groups, import, a)?;
        self.open = true;
        if let Some(d) = &a.dir {
            self.dir = d.display().to_string();
        }
        if let Some(p) = &a.pattern {
            self.pattern.clone_from(p);
        }
        if let Some(k) = kind {
            self.kind = k;
        }
        self.interval = interval;
        self.stop_after = stop_after;
        if let Some(v) = a.align {
            self.align = v;
        }
        let any = "the range fields take any energy";
        self.fit.range.0 = free(&a.emin, any).unwrap_or(self.fit.range.0);
        self.fit.range.1 = free(&a.emax, any).unwrap_or(self.fit.range.1);
        self.standard = standard;
        match action {
            WatchAction::Start => self.start(groups, import),
            WatchAction::Stop => self.stop(true).ok_or_else(|| "not watching".to_owned()),
            WatchAction::Check => {
                let (noticed, complete) = self.check(Instant::now())?;
                let names = |v: &[PathBuf]| {
                    if v.is_empty() {
                        "none".to_owned()
                    } else {
                        v.iter().map(|p| name_of(p)).collect::<Vec<_>>().join(", ")
                    }
                };
                Ok(format!(
                    "noticed: {}; complete: {}",
                    names(&noticed),
                    names(&complete)
                ))
            }
            WatchAction::Status => {
                let mut msg = match &self.running {
                    Some(r) => format!(
                        "watching for {} in {}: {} scan(s) imported, {} under way",
                        r.what(),
                        r.dir.display(),
                        self.count,
                        r.watch.pending.len()
                    ),
                    None => "not watching".to_owned(),
                };
                let waiting = self.queue.len() + self.importing.len();
                if waiting > 0 {
                    msg += &format!("; {waiting} complete scan(s) not yet imported");
                }
                Ok(with_items(msg, &self.left_out))
            }
        }
    }

    /// Every argument of a `watcher` call checked, and what its action needs,
    /// the window left as it is.
    fn check_mcp(
        &self,
        groups: &Groups,
        import: Option<&ImportState>,
        a: &crate::mcp::WatcherArgs,
    ) -> Result<WatcherCall, String> {
        let kind = match a.kind.as_deref() {
            None => None,
            Some("basename") => Some(PatternKind::Basename),
            Some("wildcard") => Some(PatternKind::Wildcard),
            Some(other) => {
                return Err(format!("kind {other:?}: give \"basename\" or \"wildcard\""));
            }
        };
        let interval = INTERVAL.check_opt(&a.interval)?.unwrap_or(self.interval);
        let stop_after = STOP_AFTER
            .check_opt(&a.stop_after)?
            .unwrap_or(self.stop_after);
        // A running watch keeps the folder, pattern and interval it started
        // with, as the window's fields do.
        if let Some(r) = &self.running
            && (a.dir.as_ref().is_some_and(|d| **d != r.dir)
                || a.pattern.as_ref().is_some_and(|p| p.trim() != r.pattern)
                || kind.is_some_and(|k| k != r.kind)
                || a.interval.is_some() && Duration::from_secs(interval) != r.interval)
        {
            return Err("stop the watch to change its folder, pattern or interval".to_owned());
        }
        let action = match a.action.as_str() {
            "start" => {
                let dir = a.dir.as_ref().map(|d| d.display().to_string());
                self.ready(
                    import,
                    dir.as_deref().unwrap_or(&self.dir),
                    a.pattern.as_deref().unwrap_or(&self.pattern),
                    interval,
                )?;
                WatchAction::Start
            }
            "stop" | "check" if self.running.is_none() => {
                return Err("not watching".to_owned());
            }
            "stop" => WatchAction::Stop,
            "check" => WatchAction::Check,
            "status" => WatchAction::Status,
            other => {
                return Err(format!(
                    "action {other:?}: give \"start\", \"stop\", \"check\" or \"status\""
                ));
            }
        };
        let aligns = matches!(action, WatchAction::Start | WatchAction::Check)
            && a.align.unwrap_or(self.align);
        let standard = pick_or_kept(groups, &a.standard, self.standard, aligns, has_mu, "μ(E)")?;
        Ok(WatcherCall {
            kind,
            interval,
            stop_after,
            standard,
            action,
        })
    }
}

/// A `watcher` call checked by [`WatcherWindow::check_mcp`].
struct WatcherCall {
    kind: Option<PatternKind>,
    interval: u64,
    stop_after: usize,
    standard: Pick,
    action: WatchAction,
}

enum WatchAction {
    Start,
    Stop,
    Check,
    Status,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(len: u64) -> Stamp {
        Stamp {
            len,
            modified: None,
        }
    }

    fn at(files: &[(&str, u64)]) -> Listing {
        files
            .iter()
            .map(|&(n, l)| (PathBuf::from(n), stamp(l)))
            .collect()
    }

    fn names(v: &[PathBuf]) -> Vec<String> {
        v.iter().map(|p| p.display().to_string()).collect()
    }

    fn two_columns() -> ImportState {
        ImportState::new(feffit::xasdata::ColumnFile::from_text("# e mu\n1 0.1\n2 0.2\n").unwrap())
    }

    /// The scans are read with the columns chosen when the watch started,
    /// whatever Open data holds since; a choice that cannot be read does not
    /// start one.
    #[test]
    fn scans_are_read_with_the_columns_of_the_start() {
        let dir = std::env::temp_dir().join(format!("xv_watch_cols_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = WatcherWindow::new();
        w.dir = dir.display().to_string();
        w.pattern = "scan".to_owned();
        let mut bad = two_columns();
        let args = serde_json::json!({"mode": "reference"});
        bad.apply_mcp(&serde_json::from_value(args).unwrap())
            .unwrap();
        assert!(w.start(&Groups::default(), Some(&bad)).is_err());
        assert!(w.running.is_none());

        let chosen = two_columns();
        let spec = chosen.to_spec().unwrap();
        w.start(&Groups::default(), Some(&chosen)).unwrap();
        let scan = dir.join("scan.001");
        w.queue.extend([scan.clone(), scan.clone()]);
        let (paths, setup) = w.take_queue(&Groups::default()).unwrap();
        assert_eq!(paths, [scan]);
        assert_eq!(setup.spec, spec);
        assert!(w.take_queue(&Groups::default()).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A pattern typed with a space around it watches as typed without it:
    /// the files there at the start are not taken as new scans.
    #[test]
    fn a_padded_pattern_sees_the_files_already_there() {
        let dir = std::env::temp_dir().join(format!("xv_watch_pad_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("scan.001"), "1 2\n").unwrap();
        let mut w = WatcherWindow::new();
        w.dir = dir.display().to_string();
        w.pattern = "scan ".to_owned();
        w.start(&Groups::default(), Some(&two_columns())).unwrap();
        let (noticed, complete) = w.check(Instant::now()).unwrap();
        assert!(noticed.is_empty() && complete.is_empty(), "{noticed:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Scans noticed at one check are ordered as they were written, so the
    /// one under way is the newest whatever the names sort as.
    #[test]
    fn scans_noticed_together_are_ordered_as_written() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let file = |n: &str, len, s| {
            (
                PathBuf::from(n),
                Stamp {
                    len,
                    modified: Some(t + Duration::from_secs(s)),
                },
            )
        };
        let mut w = Watch::new(Listing::new());
        let (noticed, _) = w.check([file("s_9", 90, 0), file("s_10", 5, 1)].into());
        assert_eq!(names(&noticed), ["s_9", "s_10"]);
        let (_, done) = w.check([file("s_9", 90, 0), file("s_10", 9, 2)].into());
        assert_eq!(names(&done), ["s_9"]);
    }

    /// What the app writes beside a scan it imported is not a new scan.
    #[test]
    fn the_apps_outputs_are_not_scans() {
        let dir = std::env::temp_dir().join(format!("xv_watch_out_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["s_001.dat", "s_001.xmu", "s_001k.chi", "s_001r.chi"] {
            std::fs::write(dir.join(n), "1 2\n").unwrap();
        }
        let found = listing(&dir, PatternKind::Wildcard, "s_*").unwrap();
        assert_eq!(found.keys().collect::<Vec<_>>(), [&dir.join("s_001.dat")]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A check that fails is shown until one succeeds.
    #[test]
    fn a_failed_check_is_cleared_by_the_next_that_succeeds() {
        let dir = std::env::temp_dir().join(format!("xv_watch_fail_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = WatcherWindow::new();
        w.dir = dir.display().to_string();
        w.pattern = "scan".to_owned();
        w.start(&Groups::default(), Some(&two_columns())).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(w.check(Instant::now()).is_err());
        assert!(w.running.as_ref().unwrap().failed.is_some());
        std::fs::create_dir_all(&dir).unwrap();
        w.check(Instant::now()).unwrap();
        assert!(w.running.as_ref().unwrap().failed.is_none());
        assert!(w.error.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An interval beyond the field's range is refused over MCP: the frame
    /// asked for after it would lie past what the clock holds.
    #[test]
    fn an_interval_beyond_the_fields_range_is_refused() {
        let mut w = WatcherWindow::new();
        let a = crate::mcp::WatcherArgs {
            action: "status".into(),
            dir: None,
            pattern: None,
            kind: None,
            interval: Some(u64::MAX.into()),
            stop_after: None,
            align: None,
            emin: None,
            emax: None,
            standard: None,
        };
        let e = w.apply_mcp(&Groups::default(), None, &a).unwrap_err();
        assert_eq!(e, format!("interval {} outside 1..=3600", u64::MAX));
        assert_eq!(w.interval, 120);
    }

    /// A call refused for one argument sets none of the others.
    #[test]
    fn a_refused_call_sets_no_field() {
        let mut w = WatcherWindow::new();
        let (dir, pattern) = (w.dir.clone(), w.pattern.clone());
        for (action, interval) in [("start", Some(0.into())), ("begin", None)] {
            let a = crate::mcp::WatcherArgs {
                action: action.into(),
                dir: Some("/new".into()),
                pattern: Some("scan_*".into()),
                kind: None,
                interval,
                stop_after: None,
                align: None,
                emin: None,
                emax: None,
                standard: None,
            };
            w.apply_mcp(&Groups::default(), None, &a).unwrap_err();
            assert_eq!((&w.dir, &w.pattern), (&dir, &pattern), "{action}");
        }
    }

    /// A folder given over MCP is spelled natively, as every MCP path is.
    #[test]
    fn a_folder_over_mcp_is_spelled_natively() {
        let mut w = WatcherWindow::new();
        let a = crate::mcp::WatcherArgs {
            action: "status".into(),
            dir: Some("/data/./run1".into()),
            pattern: None,
            kind: None,
            interval: None,
            stop_after: None,
            align: None,
            emin: None,
            emax: None,
            standard: None,
        };
        w.apply_mcp(&Groups::default(), None, &a).unwrap();
        assert_eq!(
            w.dir,
            crate::mcp::McpPath::from("/data/run1")
                .display()
                .to_string()
        );
        assert!(!w.dir.contains("/./"));
    }

    /// A watch does not start while the last one's scans wait for the import.
    #[test]
    fn a_watch_waits_for_the_last_ones_scans() {
        let dir = std::env::temp_dir().join(format!("xv_watch_wait_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = WatcherWindow::new();
        w.dir = dir.display().to_string();
        w.pattern = "scan".to_owned();
        w.queue.push(dir.join("scan.001"));
        let e = w
            .start(&Groups::default(), Some(&two_columns()))
            .unwrap_err();
        assert_eq!(e, "the last watch's scans are still being imported");
        w.queue.clear();
        w.start(&Groups::default(), Some(&two_columns())).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A running watch's folder, pattern and interval are not changed over
    /// MCP; the same values are taken.
    #[test]
    fn a_running_watch_keeps_its_folder_pattern_and_interval() {
        let dir = std::env::temp_dir().join(format!("xv_watch_keep_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = WatcherWindow::new();
        w.dir = dir.display().to_string();
        w.pattern = "scan".to_owned();
        w.start(&Groups::default(), Some(&two_columns())).unwrap();
        let args = |interval: u64| crate::mcp::WatcherArgs {
            action: "status".into(),
            dir: Some(dir.display().to_string().into()),
            pattern: Some("scan".into()),
            kind: Some("basename".into()),
            interval: Some(interval.into()),
            stop_after: None,
            align: None,
            emin: None,
            emax: None,
            standard: None,
        };
        w.apply_mcp(&Groups::default(), None, &args(120)).unwrap();
        let e = w
            .apply_mcp(&Groups::default(), None, &args(10))
            .unwrap_err();
        assert_eq!(
            e,
            "stop the watch to change its folder, pattern or interval"
        );
        assert_eq!(w.interval, 120);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An interval of any length is waited out, never added to the clock.
    #[test]
    fn a_huge_interval_does_not_overflow_the_clock() {
        let dir = std::env::temp_dir().join(format!("xv_watch_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = WatcherWindow::new();
        w.dir = dir.display().to_string();
        w.pattern = "scan".to_owned();
        w.interval = u64::MAX;
        w.start(&Groups::default(), Some(&two_columns())).unwrap();
        let ctx = egui::Context::default();
        w.tick(&ctx, Instant::now());
        assert!(w.error.is_none());
        let run = w.running.as_ref().unwrap();
        assert!(run.wait(Instant::now()) > Duration::from_secs(3600));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_patterns_match_as_athenas() {
        assert!(matches(PatternKind::Basename, "cu", "cu.001"));
        assert!(matches(PatternKind::Basename, "cu", "cu."));
        assert!(!matches(PatternKind::Basename, "cu", "cu_2.001"));
        assert!(!matches(PatternKind::Basename, "cu", "xcu.001"));
        assert!(matches(PatternKind::Wildcard, "cu_*.d?t", "cu_12.dat"));
        assert!(!matches(PatternKind::Wildcard, "cu_*.d?t", "cu_12.dat.bak"));
        assert!(matches(PatternKind::Wildcard, "*", ""));
    }

    /// A scan is complete once a newer one has appeared and it has stopped
    /// changing; the one under way is taken on stop.
    #[test]
    fn a_scan_is_taken_once_the_next_has_begun() {
        let mut w = Watch::new(at(&[("s.000", 900)]));
        assert_eq!(w.check(at(&[("s.000", 900)])), (vec![], vec![]));
        let (noticed, done) = w.check(at(&[("s.000", 900), ("s.001", 10)]));
        assert_eq!((names(&noticed), done), (vec!["s.001".to_owned()], vec![]));
        let (_, done) = w.check(at(&[("s.000", 900), ("s.001", 50)]));
        assert!(done.is_empty(), "the newest is under way");
        let (noticed, done) = w.check(at(&[("s.000", 900), ("s.001", 90), ("s.002", 5)]));
        assert_eq!(names(&noticed), ["s.002"]);
        assert!(done.is_empty(), "s.001 changed since the last check");
        let (_, done) = w.check(at(&[("s.000", 900), ("s.001", 90), ("s.002", 9)]));
        assert_eq!(names(&done), ["s.001"]);
        let (_, done) = w.check(at(&[("s.000", 900), ("s.001", 90), ("s.002", 9)]));
        assert!(done.is_empty(), "taken once");
        assert_eq!(names(&w.stop()), ["s.002"]);
    }

    /// A file there at the start that grows is a scan, complete as any other.
    #[test]
    fn the_scan_under_way_at_the_start_is_watched() {
        let mut w = Watch::new(at(&[("s.000", 900), ("s.001", 10)]));
        let (noticed, _) = w.check(at(&[("s.000", 900), ("s.001", 40)]));
        assert_eq!(names(&noticed), ["s.001"]);
        w.check(at(&[("s.000", 900), ("s.001", 90), ("s.002", 1)]));
        let (_, done) = w.check(at(&[("s.000", 900), ("s.001", 90), ("s.002", 2)]));
        assert_eq!(names(&done), ["s.001"]);
    }

    /// A scan taken is not noticed again, even when nothing else is pending.
    #[test]
    fn a_scan_taken_is_not_taken_again() {
        let mut w = Watch::new(Listing::new());
        w.check(at(&[("s.001", 9), ("s.002", 1)]));
        let (_, done) = w.check(at(&[("s.001", 9), ("s.002", 1)]));
        assert_eq!(names(&done), ["s.001"]);
        w.check(at(&[("s.001", 9)]));
        let (noticed, _) = w.check(at(&[("s.001", 12)]));
        assert!(noticed.is_empty());
    }

    #[test]
    fn a_scan_deleted_before_it_is_complete_is_dropped() {
        let mut w = Watch::new(Listing::new());
        w.check(at(&[("s.001", 9), ("s.002", 1)]));
        let (_, done) = w.check(at(&[("s.002", 1)]));
        assert!(done.is_empty());
        assert!(w.stop().iter().all(|p| p.as_os_str() != "s.001"));
    }

    #[test]
    fn several_new_scans_at_once_are_each_taken() {
        let mut w = Watch::new(Listing::new());
        w.check(at(&[("s.001", 9), ("s.002", 9), ("s.003", 1)]));
        let (_, done) = w.check(at(&[("s.001", 9), ("s.002", 9), ("s.003", 2)]));
        assert_eq!(names(&done), ["s.001", "s.002"]);
    }
}
