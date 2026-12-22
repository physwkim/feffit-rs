//! The "Edit μ(E)" floating window: deglitch (point/range removal), trim, and
//! smoothing for the current group, plus undo. Mirrors XAFSView's Edit-XMU
//! dialog and Smoothing menu, driving the `feffit::xasdata::clean` orchestration.
//!
//! Following the rest of the GUI, the window only *collects* the user's intent
//! into a [`CleanAction`]; the app applies it to the current group and manages
//! the undo stack, so this module borrows no session state.

use eframe::egui;
use feffit::xasdata::{RangeSide, SmoothForm, XasGroup};

use crate::group_remap::GroupRemap;
use crate::limit::Limit;

/// The spike threshold (robust σ) and the smoothing width (eV).
pub const NSIG: Limit<f64> = Limit::new("nsig", 2.0..=100.0);
pub const SIGMA: Limit<f64> = Limit::new("sigma", 0.1..=20.0);

/// What the dialog is asking the app to do to the current group this frame.
pub enum CleanAction {
    /// Mark automatic glitch candidates (threshold in robust σ) on the graph
    /// without removing anything.
    AutoFind(f64),
    /// Remove the automatic glitch candidates from the current group.
    AutoDeglitch(f64),
    /// Remove the automatic glitch candidates from every group checked for Run.
    AutoDeglitchChecked(f64),
    /// Remove the single point nearest this energy (eV).
    DeglitchPoint(f64),
    /// Remove a range relative to the reference energies (eV); the second value
    /// is consulted only for [`RangeSide::Between`].
    DeglitchRange(RangeSide, f64, f64),
    /// Trim to the inclusive `[lo, hi]` energy window (eV).
    Trim(f64, f64),
    /// Smooth `mu(E)` with the given width (eV) and line shape.
    Smooth(f64, SmoothForm),
    /// Undo the most recent edit.
    Undo,
}

/// Pre-edit snapshots for Edit-μ(E) Undo, each tagged with the index of the
/// group it was taken from (most recent last), so Undo only ever restores a
/// group from its own snapshot.
#[derive(Default)]
pub struct CleanUndo {
    entries: Vec<(usize, XasGroup)>,
}

impl CleanUndo {
    const CAP: usize = 32;

    pub fn push(&mut self, group: usize, snapshot: XasGroup) {
        self.entries.push((group, snapshot));
        if self.entries.len() > Self::CAP {
            self.entries.remove(0);
        }
    }

    /// Take the most recent snapshot of `group`.
    pub fn pop(&mut self, group: usize) -> Option<XasGroup> {
        let i = self.entries.iter().rposition(|(g, _)| *g == group)?;
        Some(self.entries.remove(i).1)
    }

    pub fn has(&self, group: usize) -> bool {
        self.entries.iter().any(|(g, _)| *g == group)
    }

    /// Drop the snapshots of `group`, changed by something other than an
    /// edit of μ(E): an undo would also undo that change.
    pub fn forget(&mut self, group: usize) {
        self.entries.retain(|(g, _)| *g != group);
    }

    /// Follow a change to the session's group list: snapshots stay with their
    /// groups, and those of removed groups are dropped.
    pub fn remap_groups(&mut self, remap: GroupRemap) {
        self.entries.retain_mut(|(g, _)| match remap.index(*g) {
            Some(i) => {
                *g = i;
                true
            }
            None => false,
        });
    }
}

/// Editable parameters and visibility for the Edit-μ(E) window.
pub struct EditXmuState {
    /// Whether the window is shown.
    pub open: bool,
    /// Automatic spike-detection threshold, in robust σ of the rolling window.
    pub(crate) auto_nsig: f64,
    deglitch_e: f64,
    pub(crate) range_side: RangeSide,
    range1: f64,
    range2: f64,
    trim_lo: f64,
    trim_hi: f64,
    pub(crate) smooth_sigma: f64,
    pub(crate) smooth_form: SmoothForm,
    /// The label of the group the energy widgets were seeded from, once seeded.
    seeded: Option<String>,
}

impl Default for EditXmuState {
    fn default() -> Self {
        Self {
            open: false,
            auto_nsig: 10.0,
            deglitch_e: 0.0,
            range_side: RangeSide::Above,
            range1: 0.0,
            range2: 0.0,
            trim_lo: 0.0,
            trim_hi: 0.0,
            smooth_sigma: 1.0,
            smooth_form: SmoothForm::Lorentzian,
            seeded: None,
        }
    }
}

impl EditXmuState {
    /// Seed the energy-valued widgets from `label`'s `[lo, hi]` span, unless
    /// already seeded for that group. Called every frame the window is shown:
    /// repeated calls for the same group keep the user's typed values, while a
    /// group switch re-seeds — stale energies from another scan would
    /// otherwise silently target the wrong points (the deglitch/trim actions
    /// snap to the *nearest* point, so they never error out of range).
    pub fn seed_span(&mut self, label: &str, lo: f64, hi: f64) {
        if self.seeded.as_deref() == Some(label) {
            return;
        }
        let mid = 0.5 * (lo + hi);
        self.deglitch_e = mid;
        self.range1 = mid;
        self.range2 = mid + (hi - mid) * 0.25;
        self.trim_lo = lo;
        self.trim_hi = hi;
        self.seeded = Some(label.to_owned());
    }

    /// Allow the next seed to re-seed even for the same group (call after
    /// loading/reloading data, whose span may have changed).
    pub fn reset_seed(&mut self) {
        self.seeded = None;
    }

    /// Render the window. Returns a [`CleanAction`] when an action button is
    /// pressed. `npts` is the current group's point count, `can_undo` enables
    /// the undo button, `n_checked` (groups checked for Run) enables the
    /// batch auto-deglitch, and `picked` — the energy of the data point last
    /// clicked on the graph, when the graph is in an energy space — enables
    /// "use clicked".
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        has_group: bool,
        npts: usize,
        can_undo: bool,
        n_checked: usize,
        picked: Option<f64>,
    ) -> Option<CleanAction> {
        let mut action = None;
        let mut open = self.open;
        crate::window::detached(
            ctx,
            "edit_xmu",
            "Edit μ(E)",
            &mut open,
            [320.0, 520.0],
            |ui| {
                if !has_group {
                    ui.weak("Load a spectrum to edit.");
                    return;
                }
                ui.label(format!("{npts} points"));
                ui.separator();

                // --- Deglitch: automatic spike detection ----------------------
                ui.heading("Deglitch");
                ui.horizontal(|ui| {
                    ui.label("auto");
                    ui.add(
                        crate::widgets::bounded(&mut self.auto_nsig, NSIG.range)
                            .speed(0.5)
                            .suffix(" σ"),
                    )
                    .on_hover_text(
                        "Spike threshold: points deviating from their rolling \
                         median by more than this many robust σ are glitches",
                    );
                    if ui
                        .button("Find")
                        .on_hover_text("Mark the candidates on the graph without removing them")
                        .clicked()
                    {
                        action = Some(CleanAction::AutoFind(self.auto_nsig));
                    }
                    if ui
                        .button("Remove")
                        .on_hover_text("Remove the candidates from this group")
                        .clicked()
                    {
                        action = Some(CleanAction::AutoDeglitch(self.auto_nsig));
                    }
                });
                if ui
                    .add_enabled(
                        n_checked > 1,
                        egui::Button::new(format!("Remove in {n_checked} checked groups")),
                    )
                    .on_hover_text(
                        "Auto-deglitch every group checked for Run — a whole scan \
                         series in one pass (undo unavailable for a batch edit)",
                    )
                    .clicked()
                {
                    action = Some(CleanAction::AutoDeglitchChecked(self.auto_nsig));
                }

                ui.separator();
                // --- Deglitch (manual point / range removal) ------------------
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut self.deglitch_e)
                            .speed(0.5)
                            .suffix(" eV"),
                    );
                    if ui
                        .add_enabled(picked.is_some(), egui::Button::new("use clicked"))
                        .on_hover_text(
                            "Fill in the energy of the data point last clicked on the graph",
                        )
                        .clicked()
                        && let Some(e) = picked
                    {
                        self.deglitch_e = e;
                    }
                    if ui.button("Remove point").clicked() {
                        action = Some(CleanAction::DeglitchPoint(self.deglitch_e));
                    }
                });
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("deglitch_side")
                        .selected_text(side_name(self.range_side))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.range_side, RangeSide::Above, "above");
                            ui.selectable_value(&mut self.range_side, RangeSide::Below, "below");
                            ui.selectable_value(
                                &mut self.range_side,
                                RangeSide::Between,
                                "between",
                            );
                        })
                        .response
                        .on_hover_text("remove the points above, below or between");
                    ui.add(
                        egui::DragValue::new(&mut self.range1)
                            .speed(0.5)
                            .suffix(" eV"),
                    );
                    ui.add_enabled(
                        self.range_side == RangeSide::Between,
                        egui::DragValue::new(&mut self.range2)
                            .speed(0.5)
                            .suffix(" eV"),
                    );
                });
                if ui.button("Remove range").clicked() {
                    action = Some(CleanAction::DeglitchRange(
                        self.range_side,
                        self.range1,
                        self.range2,
                    ));
                }

                ui.separator();
                // --- Trim ----------------------------------------------------
                ui.heading("Trim");
                ui.horizontal(|ui| {
                    ui.label("keep");
                    ui.add(
                        egui::DragValue::new(&mut self.trim_lo)
                            .speed(0.5)
                            .suffix(" eV"),
                    );
                    ui.label("…");
                    ui.add(
                        egui::DragValue::new(&mut self.trim_hi)
                            .speed(0.5)
                            .suffix(" eV"),
                    );
                });
                if ui.button("Trim to window").clicked() {
                    action = Some(CleanAction::Trim(self.trim_lo, self.trim_hi));
                }

                ui.separator();
                // --- Smoothing -----------------------------------------------
                ui.heading("Smoothing");
                ui.add(egui::Slider::new(&mut self.smooth_sigma, SIGMA.range).text("width σ (eV)"));
                ui.horizontal(|ui| {
                    ui.radio_value(&mut self.smooth_form, SmoothForm::Lorentzian, "Lorentzian");
                    ui.radio_value(&mut self.smooth_form, SmoothForm::Gaussian, "Gaussian");
                });
                if ui.button("Smooth μ(E)").clicked() {
                    action = Some(CleanAction::Smooth(self.smooth_sigma, self.smooth_form));
                }

                ui.separator();
                if ui
                    .add_enabled(can_undo, egui::Button::new("Undo last edit"))
                    .clicked()
                {
                    action = Some(CleanAction::Undo);
                }
            },
        );
        self.open = open;
        action
    }
}

/// Display name for a deglitch range side.
fn side_name(s: RangeSide) -> &'static str {
    match s {
        RangeSide::Above => "above",
        RangeSide::Below => "below",
        RangeSide::Between => "between",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(label: &str) -> XasGroup {
        XasGroup::from_mu(label, vec![1.0, 2.0], vec![0.1, 0.2])
    }

    #[test]
    fn undo_restores_only_the_group_a_snapshot_was_taken_from() {
        let mut undo = CleanUndo::default();
        undo.push(0, group("A"));
        assert!(!undo.has(1) && undo.pop(1).is_none(), "B has no history");
        assert_eq!(undo.pop(0).map(|g| g.label), Some("A".to_owned()));
    }

    #[test]
    fn snapshots_follow_their_group_when_another_is_removed() {
        let mut undo = CleanUndo::default();
        undo.push(0, group("A"));
        undo.push(2, group("C"));
        undo.remap_groups(GroupRemap::Removed(0));
        assert!(!undo.has(0) && !undo.has(2));
        assert_eq!(undo.pop(1).map(|g| g.label), Some("C".to_owned()));
        undo.push(0, group("B"));
        undo.remap_groups(GroupRemap::Cleared);
        assert!(!undo.has(0));
    }
}
