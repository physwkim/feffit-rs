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
use feffit::FeffitResult;
use feffit::digits::{statistic, value_and_error};
use feffit::xasdata::XasGroup;
use rayon::prelude::*;

use crate::chi_io::one_line;
use crate::feffit_ui::{FeffitPlot, FeffitUi, FitInputs, OutputFiles, Ran, SavedPath, no_errors};
use crate::group_tools::Pick;
use crate::limit::Limit;
use crate::outputs::{Row, made_id};
use crate::plot::RED;
use crate::session::{Groups, Stamp};
use crate::work::{Made, Work};

mod saved;

/// The path indices the save-items files can hold.
const PATHS: std::ops::RangeInclusive<usize> = 1..=99;
pub(crate) const PATH_FROM: Limit<usize> = Limit::new("path_from", PATHS);
pub(crate) const PATH_TO: Limit<usize> = Limit::new("path_to", PATHS);

/// The eight savable "items" of the original Save-Items dialog, each as
/// `(display/file name, FeffitResult path-parameter key)`. An empty key marks
/// the computed `reff + Δr`. Order matches the dialog (그림 1-5-3) and
/// [`crate::outputs::SAVE_ITEMS`].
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

/// What a Save Items file starts with, the lines that name the group of each of
/// its rows, and what such a row starts with ([`crate::outputs::Owner::Table`]).
pub(crate) const ITEMS_TITLE: &str = "# Save items — ";
pub(crate) const ITEMS_GROUP: &str = "# group: ";
pub(crate) fn items_row_label(label: &str) -> String {
    format!("  {:<18}", one_line(label))
}

/// What "Run all" made: the setup every group was fitted with, and each
/// group's fit.
#[derive(Clone)]
pub(crate) struct BatchRuns {
    inputs: FitInputs,
    runs: Vec<GroupRun>,
}

#[derive(Clone)]
struct GroupRun {
    /// The group as it was fitted.
    of: Stamp,
    label: String,
    /// What the fit made, or why it failed.
    ran: Result<Ran, String>,
}

impl GroupRun {
    fn result(&self) -> Option<&FeffitResult> {
        self.ran.as_ref().ok()?.result.as_ref()
    }

    /// Whether the χ(k) of its group, now the `i`th, is no longer the one it
    /// was run with, or the tab's setup, which `same_setup` says.
    fn is_stale(&self, i: usize, groups: &Groups, same_setup: bool) -> bool {
        let same_chi = match &self.ran {
            Ok(ran) => ran.plot.is_of(&groups[i]),
            Err(_) => groups.stamp(i).same_but_name(self.of),
        };
        !same_chi || !same_setup
    }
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
    SaveChi,
    SaveItems,
}

pub enum BatchAction {
    /// Fit every checked group with the current template on the app's
    /// background-job slot ([`compute_runs`] on a worker, [`FeffitBatch::set_runs`]
    /// on completion).
    RunAll,
    /// Write one file per selected Save-Items item
    /// ([`FeffitBatch::saved_items`]).
    SaveItems,
    /// Write every fitted group's FEFFIT k/r/q `.dat`/`.fit` transforms
    /// ([`FeffitBatch::feffit_output_files`]).
    SaveFeffitOutputs,
}

/// Fit the setup of `template` against each of `idxs`' groups, fanned across
/// cores. `tick` is called with the completed count after each fit (the
/// background job's progress display). The worker half of "Run all" — the app
/// applies the returned runs with [`FeffitBatch::set_runs`].
pub(crate) fn compute_runs(
    idxs: Vec<usize>,
    groups: &Groups,
    template: &FeffitUi,
    tick: &(dyn Fn(usize) + Sync),
) -> BatchRuns {
    let inputs = template.fit_inputs();
    let done = std::sync::atomic::AtomicUsize::new(0);
    let runs = (idxs.into_par_iter())
        .filter_map(|idx| {
            let g = groups.get(idx)?;
            let ran = inputs.run(g);
            tick(done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
            Some(GroupRun {
                of: groups.stamp(idx),
                label: g.label.clone(),
                ran,
            })
        })
        .collect();
    BatchRuns { inputs, runs }
}

/// The Feffit batch panel: the session's checked-for-Run groups as a toggle
/// list, "Run all", a results table, and the two batch save actions. "Run all"
/// fits the Feffit tab's editor as the template ([`compute_runs`]). Membership
/// is the session's own
/// checked set — the one the Data window, Multiple AUTOBK and the batch
/// deglitch act on — so a freshly loaded series is already in the batch.
pub struct FeffitBatch {
    /// The group whose row was last clicked plainly in the checked list, from
    /// which a shift-click extends.
    anchor: Pick,
    /// Results of the last "Run all" (one per member that existed at run time),
    /// in ascending group order; read through [`placed`](Self::placed).
    runs: Option<BatchRuns>,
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
            anchor: Pick::default(),
            runs: None,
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
    /// The runs whose groups are loaded, each with its group's place.
    fn placed<'a>(&'a self, groups: &'a Groups) -> impl Iterator<Item = (usize, &'a GroupRun)> {
        (self.runs.iter())
            .flat_map(|all| &all.runs)
            .filter_map(|run| Some((groups.place(run.of)?, run)))
    }

    /// Forgets the runs of groups that were removed.
    pub fn drop_removed(&mut self, groups: &Groups) {
        self.runs.take_if(|all| {
            all.runs.retain(|run| groups.place(run.of).is_some());
            all.runs.is_empty()
        });
    }

    /// Whether the runs were made with the setup `editor` has now.
    fn same_setup(&self, editor: &FeffitUi) -> bool {
        (self.runs.as_ref()).is_some_and(|all| all.inputs == editor.fit_inputs())
    }

    /// Render the panel over `groups`, whose checked-for-Run set is `checked`
    /// (toggled here as well as in the Data window). Returns a [`BatchAction`]
    /// for the app-owned run and disk writes. `editor` is the Feffit tab's setup,
    /// which the next run takes.
    pub fn panel(
        &mut self,
        ui: &mut egui::Ui,
        groups: &Groups,
        checked: &mut HashSet<usize>,
        editor: &FeffitUi,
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
        ui.scope(|ui| {
            if groups.is_empty() {
                ui.weak("No groups loaded.");
                return;
            }
            ui.weak("Click to toggle; shift-click to extend a range.");
            // Bounded so the list (which can run to hundreds of groups) doesn't
            // push "Run all" and the save actions off-screen.
            egui::ScrollArea::vertical()
                .id_salt("feffit_batch_groups")
                .max_height(260.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let mut anchor = self.anchor.at(groups);
                    crate::widgets::select_group_list(ui, groups, checked, &mut anchor);
                    self.anchor = Pick::of(groups, anchor);
                });
        });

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
                .add_enabled(
                    self.placed(groups).next().is_some(),
                    egui::Button::new("Clear results"),
                )
                .clicked()
            {
                self.runs = None;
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
        let any_fit = self.runs_with_plots(groups).next().is_some();
        if ui
            .add_enabled(any_fit, egui::Button::new("Save χ data+fit (all groups)"))
            .on_hover_text(
                "Write every fitted group's FEFFIT transforms as \
                 <label>{k,r,q}.dat (data) and <label>{k,r,q}.fit (model).",
            )
            .clicked()
        {
            bubble = Some(BatchAction::SaveFeffitOutputs);
        }

        ui.separator();
        egui::CollapsingHeader::new("Save items")
            .default_open(false)
            .show(ui, |ui| {
                ui.label("Items to save (per path number):");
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
                    let name = ui.label("path number from");
                    ui.add(crate::widgets::bounded(&mut self.save_from, PATHS))
                        .labelled_by(name.id);
                    let name = ui.label("to");
                    ui.add(crate::widgets::bounded(&mut self.save_to, PATHS))
                        .labelled_by(name.id);
                });
                let any_item = self.save_sel.iter().any(|s| *s);
                let any_result = self.any_result(groups);
                if ui
                    .add_enabled(
                        any_item && any_result,
                        egui::Button::new("Save items to work folder"),
                    )
                    .on_hover_text(
                        "One file per item; rows are groups, columns are path \
                         numbers (value and stderr; unused paths are 0). A path's \
                         number is the one in its variables: sig2 is path 2's.",
                    )
                    .clicked()
                {
                    bubble = Some(BatchAction::SaveItems);
                }
            });

        ui.separator();
        self.results_table(ui, groups, editor);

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
        groups: &Groups,
        checked: &HashSet<usize>,
        editor: &FeffitUi,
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
                self.runs = None;
                self.graph_dirty = true;
                None
            }
            Some(Button::SaveChi) => Some(BatchAction::SaveFeffitOutputs),
            Some(Button::SaveItems) => Some(BatchAction::SaveItems),
        };
        (action, self.state_text(groups, checked, editor))
    }

    /// Every argument of a `feffit_batch` call checked, and what its button
    /// needs, the window left as it is.
    pub fn check_mcp(
        &self,
        groups: &Groups,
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
        let path_from = PATH_FROM.check_opt(&a.path_from)?;
        let path_to = PATH_TO.check_opt(&a.path_to)?;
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
                if self.runs_with_plots(groups).next().is_none() {
                    return Err("no fitted run to save — Run all first".to_owned());
                }
                Some(Button::SaveChi)
            }
            Some("save_items") => {
                // The button's enable gate: an item and a run with a result
                // (saved_items writes a header-only file otherwise).
                if !items.unwrap_or(self.save_sel).iter().any(|s| *s) {
                    return Err("no save item selected".to_owned());
                }
                if !self.any_result(groups) {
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
            path_from,
            path_to,
            button,
        })
    }

    /// The window's state as text: the batch membership, the toggles and the
    /// Save-items settings, then the results table.
    pub fn state_text(
        &self,
        groups: &Groups,
        checked: &HashSet<usize>,
        editor: &FeffitUi,
    ) -> String {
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
        if self.placed(groups).next().is_none() {
            s.push_str(" (none — check groups and Run all)");
            return s;
        }
        let same_setup = self.same_setup(editor);
        for (i, run) in self.placed(groups) {
            let label = &groups[i].label;
            let mut status = match &run.ran {
                Ok(_) => "ok".to_owned(),
                Err(e) => format!("error: {e}"),
            };
            if run.is_stale(i, groups, same_setup) {
                status.push_str(" (stale: χ(k) or the fit setup changed since — run_all again)");
            }
            match run.result() {
                Some(r) => {
                    let _ = write!(
                        s,
                        "\n  {label}: {status}; chi2_reduced = {}, rfactor = {}, nvarys = {}",
                        statistic(r.chi2_reduced, 4),
                        statistic(r.rfactor, 5),
                        r.nvarys
                    );
                    if let Some(why) = no_errors(r) {
                        let _ = write!(s, "; {why}");
                    }
                }
                None => {
                    let _ = write!(s, "\n  {label}: {status}");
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

    fn any_result(&self, groups: &Groups) -> bool {
        self.placed(groups).any(|(_, r)| r.result().is_some())
    }

    /// Each successful run's `(group index, group, its fit plot)`, for
    /// overlaying the whole batch onto the shared Feffit graph.
    pub fn runs_with_plots<'a>(
        &'a self,
        groups: &'a Groups,
    ) -> impl Iterator<Item = (usize, &'a XasGroup, &'a FeffitPlot)> {
        self.placed(groups)
            .filter_map(|(i, r)| Some((i, &groups[i], &r.ran.as_ref().ok()?.plot)))
    }

    /// Adopt a finished "Run all" job's runs, but those of groups removed while
    /// it ran. Returns `(total, the failed, each with its reason, labels of the
    /// dropped)` for the app to report.
    pub(crate) fn set_runs(
        &mut self,
        groups: &Groups,
        BatchRuns { inputs, runs }: BatchRuns,
    ) -> (usize, Vec<String>, Vec<String>) {
        let (kept, dropped): (Vec<_>, Vec<_>) = runs
            .into_iter()
            .partition(|run| groups.place(run.of).is_some());
        let failed = (kept.iter())
            .filter_map(|r| Some(format!("{}: {}", r.label, r.ran.as_ref().err()?)))
            .collect();
        let total = kept.len();
        self.runs = (!kept.is_empty()).then_some(BatchRuns { inputs, runs: kept });
        // The run list changed, so the shared Feffit graph's batch overlay is
        // stale — the app replots when it next reads `take_graph_dirty`.
        self.graph_dirty = true;
        let dropped = dropped.into_iter().map(|run| run.label).collect();
        (total, failed, dropped)
    }

    /// The FEFFIT k/r/q `.dat`/`.fit` files of every run that has a fit result,
    /// with the index of the group it was fitted from.
    pub(crate) fn feffit_output_files(&self, groups: &Groups) -> Vec<(usize, OutputFiles)> {
        self.placed(groups)
            .filter_map(|(i, run)| {
                let plot = &run.ran.as_ref().ok()?.plot;
                Some((i, plot.output_files(&groups[i])))
            })
            .collect()
    }

    /// Build one output file per selected Save-Items item: rows are the fitted
    /// groups, columns are path numbers `from..=to`. Each cell is the item's
    /// value and propagated stderr for that path, or `0` when a group's fit has
    /// no such path (the original's `n = 0` filler). With the files, whose their
    /// rows are, and each fitted path the range leaves out.
    pub(crate) fn saved_items(
        &self,
        groups: &Groups,
    ) -> (Vec<Row>, [Option<String>; 8], Vec<String>) {
        let (from, to) = if self.save_from <= self.save_to {
            (self.save_from, self.save_to)
        } else {
            (self.save_to, self.save_from)
        };
        // Only groups whose last run produced a result contribute rows.
        let (rows, fitted): (Vec<Row>, Vec<Vec<SavedPath>>) = self
            .placed(groups)
            .filter_map(|(i, run)| {
                let sp = (self.runs.as_ref()?.inputs).saved_paths(run.ran.as_ref().ok()?);
                let label = groups[i].label.clone();
                let source = crate::chi_io::source_of(&groups[i]);
                let row = Row {
                    named: format!("{ITEMS_GROUP}{}, from {source}", one_line(&label)),
                    made: made_id(groups, i),
                    label,
                };
                (!sp.is_empty()).then_some((row, sp))
            })
            .unzip();
        // "Run all" fits every group with the same paths.
        let (inside, outside): (Vec<_>, Vec<_>) =
            (fitted.first().into_iter().flatten()).partition(|sp| (from..=to).contains(&sp.number));
        let left_out = outside.iter().map(|sp| {
            format!(
                "path {}, {}: not saved, its number is outside {from} to {to}",
                sp.number, sp.file
            )
        });

        let files = std::array::from_fn(|i| {
            if !self.save_sel[i] {
                return None;
            }
            let (name, key) = SAVE_ITEMS[i];
            let mut s = String::new();
            let _ = writeln!(s, "{ITEMS_TITLE}{name}");
            let _ = writeln!(
                s,
                "# value and propagated stderr per path number; unused paths are 0, \
                 a stderr the fit does not give is NaN"
            );
            for sp in &inside {
                let _ = writeln!(s, "# path{}: {}", sp.number, sp.file);
            }
            for Row { named, .. } in &rows {
                let _ = writeln!(s, "{named}");
            }
            let _ = write!(s, "# {:<18}", "group");
            for p in from..=to {
                let _ = write!(
                    s,
                    " {:>15} {:>15}",
                    format!("path{p}"),
                    format!("path{p}_err")
                );
            }
            let _ = writeln!(s);
            for (Row { label, .. }, paths) in rows.iter().zip(&fitted) {
                s.push_str(&items_row_label(label));
                for p in from..=to {
                    let (v, e) = paths
                        .iter()
                        .find(|sp| sp.number == p)
                        .map(|sp| sp.item(key))
                        .unwrap_or((0.0, Some(0.0)));
                    let (v, e) = value_and_error(v, e.unwrap_or(f64::NAN), 6);
                    let _ = write!(s, " {v:>15} {e:>15}");
                }
                let _ = writeln!(s);
            }
            Some(s)
        });
        (rows, files, left_out.collect())
    }

    /// The results grid: one row per run with its status and key stats.
    fn results_table(&self, ui: &mut egui::Ui, groups: &Groups, editor: &FeffitUi) {
        ui.strong("Results");
        if self.placed(groups).next().is_none() {
            ui.weak("Check groups and Run all.");
            return;
        }
        let same_setup = self.same_setup(editor);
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
                for (i, run) in self.placed(groups) {
                    ui.label(&groups[i].label);
                    ui.horizontal(|ui| {
                        match &run.ran {
                            Ok(_) => ui.monospace("ok"),
                            Err(e) => ui.colored_label(RED, "error").on_hover_text(e),
                        };
                        if run.is_stale(i, groups, same_setup) {
                            ui.colored_label(ui.visuals().warn_fg_color, "⚠ stale")
                                .on_hover_text(
                                    "χ(k) or the fit setup changed since this run — \
                                     Run all to refresh.",
                                );
                        }
                    });
                    match run.result() {
                        Some(r) => {
                            let reduced = ui.monospace(statistic(r.chi2_reduced, 4));
                            if let Some(why) = no_errors(r) {
                                reduced.on_hover_text(why);
                            }
                            ui.monospace(statistic(r.rfactor, 5));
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

impl Work for FeffitBatch {
    fn work(&self, groups: &Groups) -> Vec<Made> {
        let fits = self.runs_with_plots(groups);
        let fits = fits.filter(|(.., plot)| plot.has_model).count();
        vec![Made::OfGroups("the batch fit", fits)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// One loaded group per label, each with the same synthetic χ(k): enough
    /// for the default "Only FT" transform, which needs no Feff paths.
    pub(super) fn loaded(labels: &[&str]) -> crate::session::Session {
        let k: Vec<f64> = (0..400).map(|i| i as f64 * 0.05).collect();
        let chi: Vec<f64> = k.iter().map(|&k| 0.1 * (2.0 * k).sin()).collect();
        let mut s = crate::session::Session::new();
        for l in labels {
            s.add_group(XasGroup::from_chi(*l, k.clone(), chi.clone()));
        }
        s
    }

    #[test]
    fn removing_or_clearing_groups_keeps_runs_on_the_same_groups() {
        let mut s = loaded(&["A", "B", "C"]);
        let mut b = FeffitBatch::default();
        let runs = compute_runs(vec![0, 2], &s.groups, &FeffitUi::default(), &|_| {});
        b.set_runs(&s.groups, runs);

        let _ = s.remove_group(0);
        let runs: Vec<(usize, &str)> = b
            .runs_with_plots(&s.groups)
            .map(|(i, g, _)| (i, g.label.as_str()))
            .collect();
        assert_eq!(runs, vec![(1, "C")], "A's run is gone, C's run follows C");

        s.clear_groups();
        assert!(b.placed(&s.groups).next().is_none());
    }

    #[test]
    fn each_run_saves_for_its_group() {
        let groups = loaded(&["sample", "sample"]).groups;
        let mut b = FeffitBatch::default();
        let runs = compute_runs(vec![1], &groups, &FeffitUi::default(), &|_| {});
        b.set_runs(&groups, runs);
        let files = b.feffit_output_files(&groups);
        let of: Vec<usize> = files.iter().map(|(idx, _)| *idx).collect();
        assert_eq!(of, [1]);
    }

    #[test]
    fn run_all_fits_each_checked_group_with_the_template() {
        // Two groups, both checked; one shared template.
        let groups = loaded(&["A", "B"]).groups;
        let mut b = FeffitBatch::default();
        // The app's "Run all" flow: worker half (compute_runs over the session's
        // checked groups, with a progress tick per fit) then the apply half
        // (set_runs).
        let ticks = std::sync::atomic::AtomicUsize::new(0);
        let runs = compute_runs(vec![0, 1], &groups, &FeffitUi::default(), &|_| {
            ticks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        assert_eq!(ticks.into_inner(), 2, "one progress tick per fitted group");
        let told = b.set_runs(&groups, runs);
        assert_eq!(told, (2, Vec::new(), Vec::new()));

        let runs = &b.runs.as_ref().unwrap().runs;
        assert_eq!(runs.len(), 2, "one run per checked group");
        assert!(runs.iter().all(|r| r.ran.is_ok()), "Only FT runs clean");
        // The graph overlay reads every fitted run through `runs_with_plots`,
        // labelled by group — the two checked groups, in order.
        let overlaid: Vec<&str> = b
            .runs_with_plots(&groups)
            .map(|(_, g, _)| g.label.as_str())
            .collect();
        assert_eq!(overlaid, vec!["A", "B"]);
        // Run all flagged the graph for a rebuild; the app consumes it once.
        assert!(b.take_graph_dirty(), "a finished run marks the graph dirty");
        assert!(!b.take_graph_dirty(), "the flag is cleared after one read");
        // The data .dat transforms are now saveable across the run groups.
        let files = b.feffit_output_files(&groups);
        let files = files.iter().flat_map(|(_, f)| f.as_ref().unwrap());
        assert_eq!(files.flatten().count(), 6);
    }

    #[test]
    fn a_saved_header_names_the_k_range_its_run_used() {
        let groups = loaded(&["A"]).groups;
        let mut template = FeffitUi::default();
        template
            .apply_inp(&crate::feffit_ui::parse_feffit_inp(
                "kmin = 3 kmax = 11\nset a = 1\n",
            ))
            .expect("a feffit.inp");
        template.set_fit_mode(crate::feffit_ui::FitMode::OnlyFt);
        let mut b = FeffitBatch::default();
        b.set_runs(&groups, compute_runs(vec![0], &groups, &template, &|_| {}));
        let files = b.feffit_output_files(&groups);
        assert!(!files.is_empty());
        let files = files.iter().flat_map(|(_, f)| f.as_ref().unwrap());
        for content in files.flatten() {
            assert!(content.contains("k range=[3.00 11.00]"), "{content}");
        }
    }

    #[test]
    fn mcp_sets_items_and_refuses_saves_before_a_run() {
        let groups = loaded(&["A"]).groups;
        let checked: HashSet<usize> = [0].into_iter().collect();
        let mut b = FeffitBatch::default();
        let a = crate::mcp::FeffitBatchArgs {
            action: None,
            show_all_fits: Some(false),
            items: Some(vec!["E0".into(), "reff+delr".into()]),
            path_from: Some(2.into()),
            path_to: Some(3.into()),
        };
        let call = b.check_mcp(&groups, &checked, &a).unwrap();
        let (action, text) = b.apply_mcp(&groups, &checked, &FeffitUi::default(), call);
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
        let (action, _) = b.apply_mcp(&groups, &checked, &FeffitUi::default(), call);
        assert!(matches!(action, Some(BatchAction::RunAll)));
        // A refused call changes nothing, the settings it names too.
        let refused = crate::mcp::FeffitBatchArgs {
            show_all_fits: Some(true),
            path_from: Some(5.into()),
            ..a
        };
        assert!(
            b.check_mcp(&groups, &HashSet::new(), &refused)
                .err()
                .expect("refused with nothing checked")
                .contains("no groups checked")
        );
        let text = b.state_text(&groups, &checked, &FeffitUi::default());
        assert!(text.contains("show all fits = false"), "{text}");
        assert!(text.contains("paths 2..=3"), "{text}");
    }

    #[test]
    fn nothing_to_save_before_any_run() {
        // No runs yet → no fitted transforms to save (mirrors the disabled Save
        // buttons; the builder defends the same invariant).
        let b = FeffitBatch::default();
        assert!(b.feffit_output_files(&Groups::default()).is_empty());
    }
}
