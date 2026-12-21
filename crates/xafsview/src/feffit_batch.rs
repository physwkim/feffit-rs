//! The **Feffit batch panel**: run the Feffit tab's current fit configuration
//! against several loaded groups at once.
//!
//! Rendered in the detached "Feffit — Batch" window, opened from the Feffit
//! tab's "Batch…" button. The Feffit tab's single editor *is* the batch
//! configuration — "Run all" applies that one config to every selected group
//! (each fit independent, fanned across cores), tabulates the results, and can
//! save every group's transforms and fitted parameters. There is no per-group
//! config divergence by design: batch fitting shares one model across similar
//! spectra, so the panel manages membership + run + save, while the tab's editor
//! owns the model.

use std::collections::HashSet;
use std::fmt::Write as _;

use eframe::egui;
use feffit::xasdata::XasGroup;
use rayon::prelude::*;

use crate::feffit_ui::{FeffitPlot, FeffitUi, SavedPath};
use crate::group_remap::GroupRemap;
use crate::plot::RED;

/// The eight savable "items" of the original Save-Items dialog, each as
/// `(display/file name, FeffitResult path-parameter key)`. An empty key marks
/// the computed `reff + Δr`. Order matches the dialog (그림 1-5-3).
const SAVE_ITEMS: [(&str, &str); 8] = [
    ("e0", "e0"),
    ("delr", "deltar"),
    ("n", "degen"),
    ("sigma2", "sigma2"),
    ("third", "third"),
    ("fourth", "fourth"),
    ("ei", "ei"),
    ("reff+delr", ""),
];

/// One group's batch run: a clone of the Feffit tab's config (the shared
/// template) carrying that group's fit result/plot, plus the run status.
pub(crate) struct GroupRun {
    /// Index of the group in the session's group list.
    group_idx: usize,
    label: String,
    ui: FeffitUi,
    /// Outcome of the run (`Ok(summary)` / `Err(message)`).
    status: Result<String, String>,
}

/// Fit one run's config against its group's `chi(k)`, recording the status.
/// Free of `&self` so "Run all" can fan the slow fits across cores — each call
/// mutates only its own `run` and reads the shared `groups`.
fn run_one(run: &mut GroupRun, groups: &[XasGroup]) {
    run.status = match groups.get(run.group_idx) {
        Some(g) => match (&g.k, &g.chi) {
            (Some(k), Some(chi)) => run.ui.run(k, chi),
            _ => Err("no chi(k) — run AUTOBK on this group first".to_owned()),
        },
        None => Err("group no longer exists".to_owned()),
    };
}

/// What the panel asks the app to do this frame (disk writes and the batch
/// run, which the app owns).
/// A `feffit_batch` call checked by [`FeffitBatch::check_mcp`].
pub struct BatchCall {
    show_all_fits: Option<bool>,
    items: Option<[bool; 8]>,
    path_from: Option<usize>,
    path_to: Option<usize>,
    button: Option<Button>,
}

impl BatchCall {
    /// Whether the call presses Run all, which needs the job slot.
    pub fn runs_all(&self) -> bool {
        matches!(self.button, Some(Button::RunAll))
    }
}

enum Button {
    RunAll,
    Clear,
    SaveChi(Vec<(String, String)>),
    SaveItems,
}

pub enum BatchAction {
    /// Fit every checked group with the current template on the app's
    /// background-job slot ([`compute_runs`] on a worker, [`FeffitBatch::set_runs`]
    /// on completion).
    RunAll,
    /// Write these `(filename, content)` pairs (one per selected Save-Items
    /// item); the app picks the destination folder and reports the outcome.
    SaveItems(Vec<(String, String)>),
    /// Write these `(filename, content)` pairs — the per-group FEFFIT k/r/q
    /// `.dat`/`.fit` transforms; the app writes them and reports the outcome.
    SaveFeffitOutputs(Vec<(String, String)>),
}

/// Fit `template` against each of `idxs`' groups, one independent config clone
/// per group, fanned across cores. `tick` is called with the completed count
/// after each fit (the background job's progress display). The worker half of
/// "Run all" — the app applies the returned runs with [`FeffitBatch::set_runs`].
pub(crate) fn compute_runs(
    idxs: Vec<usize>,
    groups: &[XasGroup],
    template: &FeffitUi,
    tick: &(dyn Fn(usize) + Sync),
) -> Vec<GroupRun> {
    let mut runs: Vec<GroupRun> = idxs
        .into_iter()
        .filter_map(|idx| {
            groups.get(idx).map(|g| GroupRun {
                group_idx: idx,
                label: g.label.clone(),
                ui: template.config_clone(),
                status: Ok(String::new()),
            })
        })
        .collect();
    let done = std::sync::atomic::AtomicUsize::new(0);
    runs.par_iter_mut().for_each(|run| {
        run_one(run, groups);
        tick(done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
    });
    runs
}

/// The Feffit batch panel: the session's checked-for-Run groups as a toggle
/// list, "Run all", a results table, and the two batch save actions. "Run all"
/// fits the Feffit tab's editor as the template ([`compute_runs`]). Membership
/// is the session's own
/// checked set — the one the Data window, Multiple AUTOBK and the batch
/// deglitch act on — so a freshly loaded series is already in the batch.
pub struct FeffitBatch {
    /// Anchor row for shift-range selection in the checked list (the last
    /// plain-clicked row); `None` until a row is clicked. Stales if the group
    /// list changes.
    anchor: Option<usize>,
    /// Results of the last "Run all" (one per member that existed at run time),
    /// in ascending group order.
    runs: Vec<GroupRun>,
    /// "Save Items": which of the eight items to write (in [`SAVE_ITEMS`] order).
    save_sel: [bool; 8],
    /// Inclusive path-index range written for each item.
    save_from: usize,
    save_to: usize,
    /// Whether the batch fits are overlaid on the shared Feffit graph (each
    /// fitted group's data + model). The app reads it in `replot_feffit`.
    show_on_graph: bool,
    /// Set when the graph overlay must be rebuilt — a run finished, results were
    /// cleared, or the overlay was toggled. The app consumes it via
    /// [`take_graph_dirty`](Self::take_graph_dirty) and replots the Feffit graph.
    graph_dirty: bool,
}

impl Default for FeffitBatch {
    fn default() -> Self {
        Self {
            anchor: None,
            runs: Vec::new(),
            // Default to the most-used items (N and the bond distance reff+Δr).
            save_sel: [false, false, true, false, false, false, false, true],
            save_from: 1,
            save_to: 1,
            show_on_graph: true,
            graph_dirty: false,
        }
    }
}

impl FeffitBatch {
    /// Render the panel over `groups`, whose checked-for-Run set is `checked`
    /// (toggled here as well as in the Data window). Returns a [`BatchAction`]
    /// for the app-owned run and disk writes.
    pub fn panel(
        &mut self,
        ui: &mut egui::Ui,
        groups: &[XasGroup],
        checked: &mut HashSet<usize>,
    ) -> Option<BatchAction> {
        let mut bubble = None;

        ui.heading("Batch");
        ui.label("Run the current fit setup against every checked group.");

        ui.separator();
        ui.horizontal(|ui| {
            ui.strong("Groups in batch");
            ui.weak(format!(
                "({} of {} checked for Run)",
                checked.len(),
                groups.len()
            ));
        });
        if groups.is_empty() {
            ui.weak("No groups loaded.");
        } else {
            ui.weak("Click to toggle; shift-click to extend a range.");
            // Bounded so the list (which can run to hundreds of groups) doesn't
            // push "Run all" and the save actions off-screen.
            egui::ScrollArea::vertical()
                .id_salt("feffit_batch_groups")
                .max_height(260.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    crate::widgets::select_index_list(
                        ui,
                        groups.iter().map(|g| g.label.as_str()),
                        checked,
                        &mut self.anchor,
                    );
                });
        }

        ui.separator();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!checked.is_empty(), egui::Button::new("Run all"))
                .on_hover_text("Fit each checked group with the Feffit tab's current config")
                .clicked()
            {
                // The app owns the run: it fits on its background-job slot
                // (compute_runs) and hands the results back via set_runs,
                // which marks the graph dirty for the overlay replot.
                bubble = Some(BatchAction::RunAll);
            }
            if ui
                .add_enabled(!self.runs.is_empty(), egui::Button::new("Clear results"))
                .clicked()
            {
                self.runs.clear();
                self.graph_dirty = true;
            }
        });
        // Overlay every fitted group's data + model on the Feffit tab's graph.
        // Same label as the Feffit tab's own overlay toggle — one name for the
        // one concept.
        if ui
            .checkbox(&mut self.show_on_graph, "Show all fits")
            .on_hover_text("Overlay every fitted group's data + model on the Feffit tab's graph")
            .changed()
        {
            self.graph_dirty = true;
        }

        ui.separator();
        let any_fit = self.runs.iter().any(|r| r.ui.plot().is_some());
        if ui
            .add_enabled(any_fit, egui::Button::new("Save χ data+fit (all groups)"))
            .on_hover_text(
                "Write every fitted group's FEFFIT transforms as \
                 <label>{k,r,q}.dat (data) and <label>{k,r,q}.fit (model).",
            )
            .clicked()
        {
            let files = self.feffit_output_files(groups);
            if !files.is_empty() {
                bubble = Some(BatchAction::SaveFeffitOutputs(files));
            }
        }

        ui.separator();
        egui::CollapsingHeader::new("Save items")
            .default_open(false)
            .show(ui, |ui| {
                ui.label("Items to save (per path index):");
                egui::Grid::new("save_items_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        for (i, (name, _)) in SAVE_ITEMS.iter().enumerate() {
                            ui.checkbox(&mut self.save_sel[i], *name);
                            if i % 2 == 1 {
                                ui.end_row();
                            }
                        }
                    });
                ui.horizontal(|ui| {
                    let name = ui.label("path index from");
                    ui.add(crate::widgets::bounded(&mut self.save_from, 1..=99))
                        .labelled_by(name.id);
                    let name = ui.label("to");
                    ui.add(crate::widgets::bounded(&mut self.save_to, 1..=99))
                        .labelled_by(name.id);
                });
                let any_item = self.save_sel.iter().any(|s| *s);
                let any_result = self.runs.iter().any(|r| r.ui.result().is_some());
                if ui
                    .add_enabled(
                        any_item && any_result,
                        egui::Button::new("Save items to work folder"),
                    )
                    .on_hover_text(
                        "One file per item; rows are groups, columns are path \
                         indices (value and stderr; unused paths are 0).",
                    )
                    .clicked()
                {
                    let files = self.build_saved_items();
                    if !files.is_empty() {
                        bubble = Some(BatchAction::SaveItems(files));
                    }
                }
            });

        ui.separator();
        self.results_table(ui);

        bubble
    }

    /// MCP `feffit_batch`, its arguments and its button's needs checked (see
    /// [`check_mcp`](Self::check_mcp)): the settings (Show all fits, the
    /// Save-items selection and path range), then the named button. Returns
    /// the app-owned action the button bubbles (run / disk writes) and the
    /// results table as text. `checked` is the session's checked-for-Run set
    /// the batch fits.
    pub fn apply_mcp(
        &mut self,
        groups: &[XasGroup],
        checked: &HashSet<usize>,
        call: BatchCall,
    ) -> (Option<BatchAction>, String) {
        if let Some(on) = call.show_all_fits
            && on != self.show_on_graph
        {
            self.show_on_graph = on;
            self.graph_dirty = true;
        }
        if let Some(sel) = call.items {
            self.save_sel = sel;
        }
        if let Some(p) = call.path_from {
            self.save_from = p;
        }
        if let Some(p) = call.path_to {
            self.save_to = p;
        }
        let action = match call.button {
            None => None,
            Some(Button::RunAll) => Some(BatchAction::RunAll),
            Some(Button::Clear) => {
                self.runs.clear();
                self.graph_dirty = true;
                None
            }
            Some(Button::SaveChi(files)) => Some(BatchAction::SaveFeffitOutputs(files)),
            Some(Button::SaveItems) => Some(BatchAction::SaveItems(self.build_saved_items())),
        };
        (action, self.state_text(groups, checked))
    }

    /// Every argument of a `feffit_batch` call checked, and what its button
    /// needs, the window left as it is.
    pub fn check_mcp(
        &self,
        groups: &[XasGroup],
        checked: &HashSet<usize>,
        a: &crate::mcp::FeffitBatchArgs,
    ) -> Result<BatchCall, String> {
        let items = match &a.items {
            Some(items) => {
                let mut sel = [false; 8];
                for item in items {
                    let i = SAVE_ITEMS
                        .iter()
                        .position(|(name, _)| name.eq_ignore_ascii_case(item))
                        .ok_or_else(|| {
                            format!(
                                "unknown save item {item:?}; one of {}",
                                SAVE_ITEMS
                                    .iter()
                                    .map(|(n, _)| *n)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        })?;
                    sel[i] = true;
                }
                Some(sel)
            }
            None => None,
        };
        for (v, name) in [(a.path_from, "path_from"), (a.path_to, "path_to")] {
            if let Some(p) = v.filter(|p| !(1..=99).contains(p)) {
                return Err(format!("{name} {p} outside 1..=99"));
            }
        }
        let button = match a.action.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None => None,
            Some("run_all") => {
                if checked.is_empty() {
                    return Err("no groups checked for Run (select_groups first)".to_owned());
                }
                Some(Button::RunAll)
            }
            Some("clear") => Some(Button::Clear),
            Some("save_chi") => {
                let files = self.feffit_output_files(groups);
                if files.is_empty() {
                    return Err("no fitted run to save — Run all first".to_owned());
                }
                Some(Button::SaveChi(files))
            }
            Some("save_items") => {
                // The button's enable gate: an item and a run with a result
                // (build_saved_items writes a header-only file otherwise).
                if !items.unwrap_or(self.save_sel).iter().any(|s| *s) {
                    return Err("no save item selected".to_owned());
                }
                if !self.runs.iter().any(|r| r.ui.result().is_some()) {
                    return Err("no run with a fit result — Run all first".to_owned());
                }
                Some(Button::SaveItems)
            }
            Some(other) => {
                return Err(format!(
                    "unknown action {other:?}; one of run_all, clear, save_chi, save_items"
                ));
            }
        };
        Ok(BatchCall {
            show_all_fits: a.show_all_fits,
            items,
            path_from: a.path_from,
            path_to: a.path_to,
            button,
        })
    }

    /// The window's state as text: the batch membership, the toggles and the
    /// Save-items settings, then the results table.
    pub fn state_text(&self, groups: &[XasGroup], checked: &HashSet<usize>) -> String {
        let items: Vec<&str> = SAVE_ITEMS
            .iter()
            .zip(self.save_sel)
            .filter(|(_, on)| *on)
            .map(|((name, _), _)| *name)
            .collect();
        let mut s = format!(
            "{} of {} group(s) checked for Run; show all fits = {}; save items = [{}] paths {}..={}\nresults:",
            checked.len(),
            groups.len(),
            self.show_on_graph,
            items.join(", "),
            self.save_from,
            self.save_to
        );
        if self.runs.is_empty() {
            s.push_str(" (none — check groups and Run all)");
            return s;
        }
        for run in &self.runs {
            let status = match &run.status {
                Ok(_) => "ok".to_owned(),
                Err(e) => format!("error: {e}"),
            };
            match run.ui.result() {
                Some(r) => {
                    let _ = write!(
                        s,
                        "\n  {}: {status}; chi2_reduced = {:.4}, rfactor = {:.5}, nvarys = {}",
                        run.label, r.chi2_reduced, r.rfactor, r.nvarys
                    );
                }
                None => {
                    let _ = write!(s, "\n  {}: {status}", run.label);
                }
            }
        }
        s
    }

    /// Whether the batch fits should be overlaid on the shared Feffit graph.
    pub fn show_on_graph(&self) -> bool {
        self.show_on_graph
    }

    /// Clear and report the "graph overlay needs rebuilding" flag (a run finished,
    /// results were cleared, or the overlay was toggled). The app replots the
    /// Feffit graph when it returns `true`.
    pub fn take_graph_dirty(&mut self) -> bool {
        std::mem::take(&mut self.graph_dirty)
    }

    /// Follow a change to the session's group list: runs stay on the groups
    /// they named, and those of removed groups are dropped.
    pub fn remap_groups(&mut self, remap: GroupRemap) {
        self.anchor = self.anchor.and_then(|i| remap.index(i));
        let before = self.runs.len();
        self.runs
            .retain_mut(|run| match remap.index(run.group_idx) {
                Some(i) => {
                    run.group_idx = i;
                    true
                }
                None => false,
            });
        self.graph_dirty |= self.runs.len() != before;
    }

    /// Each successful run's `(group index, group label, its fit plot)`, for
    /// overlaying the whole batch onto the shared Feffit graph.
    pub fn runs_with_plots(&self) -> impl Iterator<Item = (usize, &str, &FeffitPlot)> + '_ {
        self.runs
            .iter()
            .filter_map(|r| r.ui.plot().map(|p| (r.group_idx, r.label.as_str(), p)))
    }

    /// Adopt a finished "Run all" job's runs, each moved to its group's index
    /// now: `now` maps an index from the job's start, `None` for a group
    /// removed while the job ran, whose run is dropped. Returns `(total,
    /// errors, dropped)` for the app's summary line.
    pub(crate) fn set_runs(
        &mut self,
        runs: Vec<GroupRun>,
        now: impl Fn(usize) -> Option<usize>,
    ) -> (usize, usize, usize) {
        let started = runs.len();
        let runs: Vec<GroupRun> = runs
            .into_iter()
            .filter_map(|mut r| {
                r.group_idx = now(r.group_idx)?;
                Some(r)
            })
            .collect();
        let errors = runs.iter().filter(|r| r.status.is_err()).count();
        let total = runs.len();
        self.runs = runs;
        // The run list changed, so the shared Feffit graph's batch overlay is
        // stale — the app replots when it next reads `take_graph_dirty`.
        self.graph_dirty = true;
        (total, errors, started - total)
    }

    /// Collect the FEFFIT k/r/q `.dat`/`.fit` files for every run that has a
    /// fit result, as `(filename, content)` pairs named from the group label.
    /// Each file carries the provenance header built from its source group (for
    /// the reduction params + raw source header) and the FT params of its run —
    /// the same header the single-fit writer produces.
    fn feffit_output_files(&self, groups: &[XasGroup]) -> Vec<(String, String)> {
        let stems = crate::chi_io::distinct_stems(
            self.runs.iter().map(|run| run.label.as_str()),
            crate::chi_io::FEFFIT_STEM,
        );
        self.runs
            .iter()
            .zip(&stems)
            .filter_map(|(run, stem)| {
                let plot = run.ui.plot()?;
                let (kmin, kmax, kweight, dk) = plot.header_ft();
                let header = match groups.get(run.group_idx) {
                    Some(g) => crate::chi_io::provenance_header(g, kmin, kmax, kweight, dk),
                    None => format!("# {}\r\n", run.label),
                };
                Some(plot.output_pairs(stem, &header))
            })
            .flatten()
            .collect()
    }

    /// Build one output file per selected Save-Items item: rows are the fitted
    /// groups, columns are path indices `from..=to`. Each cell is the item's
    /// value and propagated stderr for that path, or `0` when a group's fit has
    /// no such path (the original's `n = 0` filler).
    fn build_saved_items(&self) -> Vec<(String, String)> {
        let (from, to) = if self.save_from <= self.save_to {
            (self.save_from, self.save_to)
        } else {
            (self.save_to, self.save_from)
        };
        // Only groups whose last run produced a result contribute rows.
        let groups: Vec<(&str, Vec<SavedPath>)> = self
            .runs
            .iter()
            .filter_map(|run| {
                let sp = run.ui.saved_paths();
                (!sp.is_empty()).then_some((run.label.as_str(), sp))
            })
            .collect();

        let mut files = Vec::new();
        for (sel, (name, key)) in self.save_sel.iter().zip(SAVE_ITEMS) {
            if !*sel {
                continue;
            }
            let mut s = String::new();
            let _ = writeln!(s, "# Save items — {name}");
            let _ = writeln!(
                s,
                "# value and propagated stderr per path index; unused paths are 0"
            );
            let _ = write!(s, "# {:<18}", "group");
            for p in from..=to {
                let _ = write!(
                    s,
                    "{:>16}{:>16}",
                    format!("path{p}"),
                    format!("path{p}_err")
                );
            }
            let _ = writeln!(s);
            for (label, paths) in &groups {
                let _ = write!(s, "  {label:<18}");
                for p in from..=to {
                    let (v, e) = paths
                        .iter()
                        .find(|sp| sp.number == p)
                        .map(|sp| sp.item(key))
                        .unwrap_or((0.0, 0.0));
                    let _ = write!(s, "{v:>16.6}{e:>16.6}");
                }
                let _ = writeln!(s);
            }
            files.push((format!("save_items_{}.txt", sanitize(name)), s));
        }
        files
    }

    /// The results grid: one row per run with its status and key stats.
    fn results_table(&mut self, ui: &mut egui::Ui) {
        ui.strong("Results");
        if self.runs.is_empty() {
            ui.weak("Check groups and Run all.");
            return;
        }
        egui::Grid::new("feffit_batch_results")
            .striped(true)
            .num_columns(5)
            .show(ui, |ui| {
                ui.strong("group");
                ui.strong("status");
                ui.strong("χ²ᵣ");
                ui.strong("R-factor");
                ui.strong("nvarys");
                ui.end_row();
                for run in &self.runs {
                    ui.label(&run.label);
                    match &run.status {
                        Ok(_) => {
                            ui.monospace("ok");
                        }
                        Err(e) => {
                            ui.colored_label(RED, "error").on_hover_text(e);
                        }
                    }
                    match run.ui.result() {
                        Some(r) => {
                            ui.monospace(format!("{:.4}", r.chi2_reduced));
                            ui.monospace(format!("{:.5}", r.rfactor));
                            ui.monospace(format!("{}", r.nvarys));
                        }
                        None => {
                            ui.weak("—");
                            ui.weak("—");
                            ui.weak("—");
                        }
                    }
                    ui.end_row();
                }
            });
    }
}

/// A filename-safe form of an item name (`reff+delr` → `reff_delr`).
fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_makes_item_names_filename_safe() {
        assert_eq!(sanitize("reff+delr"), "reff_delr");
        assert_eq!(sanitize("sigma2"), "sigma2");
        assert_eq!(sanitize("e0"), "e0");
    }

    #[test]
    fn save_items_covers_all_eight_dialog_items() {
        // The savable set matches the original dialog's eight items, and only
        // reff+Δr is the computed (empty-key) one.
        assert_eq!(SAVE_ITEMS.len(), 8);
        let computed: Vec<&str> = SAVE_ITEMS
            .iter()
            .filter(|(_, key)| key.is_empty())
            .map(|(name, _)| *name)
            .collect();
        assert_eq!(computed, vec!["reff+delr"]);
    }

    #[test]
    fn removing_or_clearing_groups_keeps_runs_on_the_same_groups() {
        use crate::group_remap::GroupRemap;
        use feffit::xasdata::XasGroup;
        let k: Vec<f64> = (0..400).map(|i| i as f64 * 0.05).collect();
        let chi: Vec<f64> = k.iter().map(|&k| 0.1 * (2.0 * k).sin()).collect();
        let mut groups: Vec<XasGroup> = ["A", "B", "C"]
            .iter()
            .map(|l| XasGroup::from_chi(*l, k.clone(), chi.clone()))
            .collect();
        let mut b = FeffitBatch::default();
        b.set_runs(
            compute_runs(vec![0, 2], &groups, &FeffitUi::default(), &|_| {}),
            Some,
        );

        groups.remove(0);
        b.remap_groups(GroupRemap::Removed(0));
        let runs: Vec<(usize, &str)> = b
            .runs
            .iter()
            .map(|r| (r.group_idx, r.label.as_str()))
            .collect();
        assert_eq!(runs, vec![(1, "C")], "A's run is gone, C's run follows C");

        b.remap_groups(GroupRemap::Cleared);
        assert!(b.runs.is_empty() && b.anchor.is_none());
    }

    #[test]
    fn groups_with_the_same_label_save_to_different_files() {
        use feffit::xasdata::XasGroup;
        let k: Vec<f64> = (0..400).map(|i| i as f64 * 0.05).collect();
        let chi: Vec<f64> = k.iter().map(|&k| 0.1 * (2.0 * k).sin()).collect();
        let groups = vec![
            XasGroup::from_chi("sample", k.clone(), chi.clone()),
            XasGroup::from_chi("sample", k.clone(), chi.clone()),
        ];
        let mut b = FeffitBatch::default();
        b.set_runs(
            compute_runs(vec![0, 1], &groups, &FeffitUi::default(), &|_| {}),
            Some,
        );
        let names: Vec<String> = b
            .feffit_output_files(&groups)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        let unique: HashSet<&String> = names.iter().collect();
        assert_eq!(unique.len(), names.len(), "{names:?}");
        assert!(names.contains(&"sample_2k.dat".to_owned()), "{names:?}");
    }

    #[test]
    fn run_all_fits_each_checked_group_with_the_template() {
        use feffit::xasdata::XasGroup;
        // A synthetic χ(k) — enough for the default "Only FT" transform, which
        // needs no Feff paths. Two groups, both checked; one shared template.
        let k: Vec<f64> = (0..400).map(|i| i as f64 * 0.05).collect();
        let chi: Vec<f64> = k.iter().map(|&k| 0.1 * (2.0 * k).sin()).collect();
        let groups = vec![
            XasGroup::from_chi("A", k.clone(), chi.clone()),
            XasGroup::from_chi("B", k.clone(), chi.clone()),
        ];
        let mut b = FeffitBatch::default();
        // The app's "Run all" flow: worker half (compute_runs over the session's
        // checked groups, with a progress tick per fit) then the apply half
        // (set_runs).
        let ticks = std::sync::atomic::AtomicUsize::new(0);
        let runs = compute_runs(vec![0, 1], &groups, &FeffitUi::default(), &|_| {
            ticks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        assert_eq!(ticks.into_inner(), 2, "one progress tick per fitted group");
        let (total, errors, dropped) = b.set_runs(runs, Some);
        assert_eq!((total, errors, dropped), (2, 0, 0));

        assert_eq!(b.runs.len(), 2, "one run per checked group");
        assert!(
            b.runs.iter().all(|r| r.status.is_ok()),
            "Only FT runs clean"
        );
        assert!(
            b.runs.iter().all(|r| r.ui.plot().is_some()),
            "each run produced a transform"
        );
        // The graph overlay reads every fitted run through `runs_with_plots`,
        // labelled by group — the two checked groups, in order.
        let overlaid: Vec<&str> = b.runs_with_plots().map(|(_, label, _)| label).collect();
        assert_eq!(overlaid, vec!["A", "B"]);
        // Run all flagged the graph for a rebuild; the app consumes it once.
        assert!(b.take_graph_dirty(), "a finished run marks the graph dirty");
        assert!(!b.take_graph_dirty(), "the flag is cleared after one read");
        // The data .dat transforms are now saveable across the run groups.
        assert!(!b.feffit_output_files(&groups).is_empty());
    }

    #[test]
    fn a_saved_header_names_the_k_range_its_run_used() {
        use feffit::xasdata::XasGroup;
        let k: Vec<f64> = (0..400).map(|i| i as f64 * 0.05).collect();
        let chi: Vec<f64> = k.iter().map(|&k| 0.1 * (2.0 * k).sin()).collect();
        let groups = vec![XasGroup::from_chi("A", k, chi)];
        let mut template = FeffitUi::default();
        template
            .apply_inp(&crate::feffit_ui::parse_feffit_inp(
                "kmin = 3 kmax = 11\nset a = 1\n",
            ))
            .expect("a feffit.inp");
        let mut b = FeffitBatch::default();
        b.set_runs(compute_runs(vec![0], &groups, &template, &|_| {}), Some);
        let files = b.feffit_output_files(&groups);
        assert!(!files.is_empty());
        for (name, content) in &files {
            assert!(content.contains("k range=[3.00 11.00]"), "{name}");
        }
    }

    #[test]
    fn mcp_sets_items_and_refuses_saves_before_a_run() {
        let groups = vec![XasGroup::from_chi("A", vec![0.0, 0.05], vec![0.0, 0.0])];
        let checked: HashSet<usize> = [0].into_iter().collect();
        let mut b = FeffitBatch::default();
        let a = crate::mcp::FeffitBatchArgs {
            action: None,
            show_all_fits: Some(false),
            items: Some(vec!["E0".into(), "reff+delr".into()]),
            path_from: Some(2),
            path_to: Some(3),
        };
        let call = b.check_mcp(&groups, &checked, &a).unwrap();
        let (action, text) = b.apply_mcp(&groups, &checked, call);
        assert!(action.is_none());
        assert!(text.contains("show all fits = false"), "{text}");
        assert!(
            text.contains("save items = [e0, reff+delr] paths 2..=3"),
            "{text}"
        );
        assert!(
            b.take_graph_dirty(),
            "the overlay toggle marks the graph dirty"
        );
        for action in ["save_chi", "save_items"] {
            let a = crate::mcp::FeffitBatchArgs {
                action: Some(action.into()),
                show_all_fits: None,
                items: None,
                path_from: None,
                path_to: None,
            };
            let err = b
                .check_mcp(&groups, &checked, &a)
                .err()
                .expect("refused before a run");
            assert!(err.contains("Run all first"), "{action}: {err}");
        }
        let a = crate::mcp::FeffitBatchArgs {
            action: Some("run_all".into()),
            show_all_fits: None,
            items: None,
            path_from: None,
            path_to: None,
        };
        let call = b.check_mcp(&groups, &checked, &a).unwrap();
        let (action, _) = b.apply_mcp(&groups, &checked, call);
        assert!(matches!(action, Some(BatchAction::RunAll)));
        // A refused call changes nothing, the settings it names too.
        let refused = crate::mcp::FeffitBatchArgs {
            show_all_fits: Some(true),
            path_from: Some(5),
            ..a
        };
        assert!(
            b.check_mcp(&groups, &HashSet::new(), &refused)
                .err()
                .expect("refused with nothing checked")
                .contains("no groups checked")
        );
        let text = b.state_text(&groups, &checked);
        assert!(text.contains("show all fits = false"), "{text}");
        assert!(text.contains("paths 2..=3"), "{text}");
    }

    #[test]
    fn nothing_to_save_before_any_run() {
        // No runs yet → no fitted transforms to save (mirrors the disabled Save
        // buttons; the builder defends the same invariant).
        let b = FeffitBatch::default();
        assert!(b.feffit_output_files(&[]).is_empty());
    }
}
