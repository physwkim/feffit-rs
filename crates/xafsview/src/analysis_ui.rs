//! XANES **linear-combination fitting** (LCF) and **principal-component
//! analysis** (PCA) windows.
//!
//! Both reduce to: pick spectra from the session, build the analysis matrix on
//! the reference spectrum's native energy grid over the part of a fit range that
//! all of them were measured at ([`shared::Shared`]), and call
//! the headless engine ([`feffit::xasdata::lincombo_fit`] / [`feffit::xasdata::pca_train`] +
//! [`feffit::xasdata::pca_fit`]). Each window owns its own plot. Spectra are taken
//! as normalized or flattened μ(E); a group must have been normalized first.

use std::fmt::Write as _;
use std::path::Path;

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use egui::Color32;
use feffit::xasdata::{PcaModel, XasGroup, lincombo_fit, pca_fit, pca_train};
use feffit::xasproc::LincomboParams;
use feffit::xasproc::energy_rows;
use rsplot::YAxis;

use crate::chi_io::one_line;
use crate::group_remap::{Failures, GroupRemap, Picks};
use crate::group_tools::{GroupRef, pick, pick_each};
use crate::limit::{Limit, free};
use crate::plot::{BLUE, CYAN, GREEN, ORANGE, PURPLE, RED};
use crate::session::{Groups, Held};
use shared::{Shared, Spectrum};

/// Tab10-order palette (brightened, shared) cycled across the fit components.
const ANY_ENERGY: &str = "the E range fields take any energy";

const PALETTE: [Color32; 6] = [BLUE, ORANGE, GREEN, RED, PURPLE, CYAN];

/// The spectrum (energy, array) for a group as normalized or flattened μ(E), on
/// the points normalization used ([`energy_rows`]), or `None` if it hasn't been
/// normalized or no point is finite.
pub(crate) fn array_xy(g: &XasGroup, use_flat: bool) -> Option<(Vec<f64>, Vec<f64>)> {
    let arr = if use_flat {
        g.flat.as_ref()
    } else {
        g.norm.as_ref()
    }?;
    let (rows, energy) = energy_rows(&g.energy, arr);
    (!rows.is_empty()).then(|| (energy, rows.iter().map(|&i| arr[i]).collect()))
}

/// A group selector backed by a per-group `Vec<bool>`, kept the length of the
/// session's group list. Returns true if the selection changed this frame.
fn group_checkboxes(ui: &mut egui::Ui, groups: &[XasGroup], sel: &mut [bool]) -> bool {
    let mut changed = false;
    for (i, g) in groups.iter().enumerate() {
        let normed = g.norm.is_some();
        let mut on = sel[i];
        let resp = ui.add_enabled(normed, egui::Checkbox::new(&mut on, &g.label));
        if !normed {
            resp.on_hover_text("normalize this group first");
        }
        if on != sel[i] {
            sel[i] = on;
            changed = true;
        }
    }
    changed
}

/// [`pick`] among what the selector combos and checkboxes offer.
fn normalized_index(groups: &[XasGroup], given: &GroupRef) -> Result<usize, String> {
    pick(groups, given, |g| g.norm.is_some(), "normalized μ(E)")
}

/// [`pick_each`] among the same.
fn normalized_indices(groups: &[XasGroup], given: &[GroupRef]) -> Result<Vec<usize>, String> {
    pick_each(groups, given, |g| g.norm.is_some(), "normalized μ(E)")
}

/// The labels of the groups `at`, for a settings line.
fn names(groups: &[XasGroup], at: &[usize]) -> String {
    if at.is_empty() {
        return "none".to_owned();
    }
    let names: Vec<&str> = at.iter().map(|&i| groups[i].label.as_str()).collect();
    names.join(", ")
}

/// The MCP form of the array toggle: "norm" → false, "flat" → true.
fn parse_array(name: &str) -> Result<bool, String> {
    match name.to_ascii_lowercase().as_str() {
        "norm" => Ok(false),
        "flat" => Ok(true),
        other => Err(format!("unknown array {other:?}; norm or flat")),
    }
}

/// The "normalized vs flattened" array toggle, shared by both windows.
fn array_toggle(ui: &mut egui::Ui, use_flat: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label("Array:");
        changed |= ui.selectable_value(use_flat, false, "norm").clicked();
        changed |= ui.selectable_value(use_flat, true, "flat").clicked();
    });
    changed
}

/// What a fit here is made on: a [`Shared`] is made only by cutting the
/// spectra to the energies they share.
mod shared {
    use std::fmt;
    use std::ops::Range;

    use feffit::xasdata::groups2matrix;
    use feffit::xasproc::mathutils::index_of;

    /// A named spectrum, its energies rising.
    pub(super) struct Spectrum<'a> {
        pub name: &'a str,
        pub e: &'a [f64],
        pub y: &'a [f64],
    }

    /// Spectra on one energy grid, over only the energies every one of them
    /// was measured at.
    pub(super) struct Shared {
        lo: f64,
        hi: f64,
        /// The spectra that make the range narrower than asked, with their spans.
        cut_by: Vec<String>,
        grid: Vec<f64>,
        rows: Vec<Vec<f64>>,
        /// Where the grid is among the first spectrum's points.
        of_first: Range<usize>,
    }

    impl Shared {
        /// `spectra` over the E range asked for, on the first one's points as
        /// larch takes them ([`groups2matrix`]), less those that another was
        /// not measured at.
        pub fn new(spectra: &[Spectrum], (emin, emax): (f64, f64)) -> Result<Self, String> {
            let curves: Vec<_> = spectra.iter().map(|s| (s.e, s.y)).collect();
            let (mut grid, mut rows) =
                groups2matrix(&curves, emin, emax).map_err(|e| e.to_string())?;
            let end = |s: &Spectrum| s.e[s.e.len() - 1];
            let (mut last_start, mut first_end) = (&spectra[0], &spectra[0]);
            for s in &spectra[1..] {
                if s.e[0] > last_start.e[0] {
                    last_start = s;
                }
                if end(s) < end(first_end) {
                    first_end = s;
                }
            }
            let (start, stop) = (last_start.e[0], end(first_end));
            let mut cut_by = Vec::new();
            for (cuts, s) in [(start > emin, last_start), (stop < emax, first_end)] {
                let span = format!(
                    "'{}' was measured from {:?} to {:?} eV",
                    s.name,
                    s.e[0],
                    end(s)
                );
                if cuts && !cut_by.contains(&span) {
                    cut_by.push(span);
                }
            }
            let (lo, hi) = (emin.max(start), emax.min(stop));
            if emin <= emax && lo > hi {
                return Err(format!(
                    "no energy from {emin:?} to {emax:?} eV was measured in every spectrum: {}",
                    cut_by.join(", ")
                ));
            }
            let from = grid.partition_point(|&e| e < start);
            let to = grid.partition_point(|&e| e <= stop).max(from);
            for column in rows.iter_mut().chain([&mut grid]) {
                column.truncate(to);
                column.drain(..from);
            }
            let at = index_of(spectra[0].e, emin);
            Ok(Self {
                lo,
                hi,
                cut_by,
                grid,
                rows,
                of_first: at + from..at + to,
            })
        }

        pub fn range(&self) -> (f64, f64) {
            (self.lo, self.hi)
        }

        pub fn grid(&self) -> &[f64] {
            &self.grid
        }

        /// The spectra on the grid, in the order given.
        pub fn rows(&self) -> &[Vec<f64>] {
            &self.rows
        }

        /// `y`, given on the first spectrum's points, on the grid.
        pub fn trim_first(&self, y: &[f64]) -> Vec<f64> {
            y[self.of_first.clone()].to_vec()
        }

        /// The range used and the spectra it stops at, when it is narrower than
        /// the one asked for.
        pub fn cut(&self) -> Option<String> {
            (!self.cut_by.is_empty()).then(|| format!("E range used {self}"))
        }

        /// `error`, met fitting these, with the range it was met over.
        pub fn failed(&self, error: impl fmt::Display) -> String {
            match self.cut() {
                Some(cut) => format!("{error}; {cut}"),
                None => error.to_string(),
            }
        }
    }

    impl fmt::Display for Shared {
        fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
            write!(f, "[{:?}, {:?}] eV", self.lo, self.hi)?;
            if self.cut_by.is_empty() {
                return Ok(());
            }
            write!(f, ": {}", self.cut_by.join(", "))
        }
    }
}

// ===========================================================================
// LCF
// ===========================================================================

/// One LCF result: the fit on the common grid plus the labelled weights.
struct LcfResult {
    /// The settings it was run with ([`LcfWindow::settings`]).
    settings: String,
    use_flat: bool,
    /// The target and the standards it was fitted on.
    shared: Shared,
    yfit: Vec<f64>,
    weights: Vec<(String, f64)>,
    /// Each weight's uncertainty, where the fit gives one.
    stderr: Option<Vec<f64>>,
    total: f64,
    rfactor: f64,
    redchi: f64,
}

/// Each checked group fit in turn with the same standards (Athena's LCF
/// sequence), in list order.
struct LcfSeries {
    /// The settings it was run with ([`LcfWindow::fit_settings`]).
    settings: String,
    standards: Vec<String>,
    rows: Vec<(String, Result<LcfResult, String>)>,
}

/// What the graph and the table under it show.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LcfView {
    Fit,
    Series,
}

fn weight_text(w: f64, err: Option<f64>) -> String {
    match err {
        Some(e) => format!("{w:.4} ± {e:.4}"),
        None => format!("{w:.4}"),
    }
}

/// The linear-combination-fitting window.
pub struct LcfWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    target: Option<usize>,
    components: Vec<bool>,
    use_flat: bool,
    emin: f64,
    emax: f64,
    /// The target index the fit range was last seeded for; a different pick
    /// reseeds it from the new target's span.
    seeded_for: Option<usize>,
    /// Every weight kept between 0 and 1, Athena's default.
    bounded: bool,
    /// Of the target and the standards fitted.
    result: Held<LcfResult>,
    /// Of the standards and the groups fitted with them.
    series: Held<LcfSeries>,
    view: LcfView,
    /// What the last Save series… wrote, or why it did not.
    saved: Option<Result<String, String>>,
    failures: Failures,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

impl Picks for LcfWindow {
    fn remap_groups(&mut self, remap: GroupRemap) {
        self.target = self.target.and_then(|i| remap.index(i));
        self.seeded_for = self.seeded_for.and_then(|i| remap.index(i));
        remap.flags(&mut self.components);
    }
}

impl LcfWindow {
    /// The window's plot, for gestures made without the pointer (MCP `graph`).
    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
    }

    /// Build the window with its own plot (`PlotId` 3).
    pub fn new(render_state: &RenderState) -> Self {
        let mut plot = crate::plot::Plot::new(render_state, 3);
        plot.set_graph_title("LCF");
        plot.set_empty_hint("Pick a target group and component spectra to plot the fit.");
        Self {
            open: false,
            plot,
            target: None,
            components: Vec::new(),
            use_flat: true,
            emin: 0.0,
            emax: 0.0,
            seeded_for: None,
            bounded: true,
            result: Held::default(),
            series: Held::default(),
            view: LcfView::Fit,
            saved: None,
            failures: Failures::default(),
            dirty: true,
            drawn: 0,
        }
    }

    /// Render the window over `groups`; the series fits the `checked` ones.
    pub fn show(&mut self, ctx: &egui::Context, groups: &Groups, checked: &[usize]) {
        if self.components.len() != groups.len() {
            self.components.resize(groups.len(), false);
        }
        if !self.open {
            return;
        }
        self.dirty |= groups.written_since(&mut self.drawn);
        let mut open = self.open;
        crate::window::detached_panels(
            ctx,
            "lcf",
            "LCF — linear combination",
            &mut open,
            [820.0, 560.0],
            |ui| {
                egui::Panel::left("lcf_controls")
                    .resizable(true)
                    .default_size(280.0)
                    .show(ui, |ui| {
                        crate::window::panel_scroll()
                            .show(ui, |ui| self.controls(ui, groups, checked));
                    });
                crate::window::fill_with_footer(
                    ui,
                    "lcf",
                    self,
                    |s, ui| s.results(ui, groups),
                    |s, ui| {
                        if s.dirty {
                            s.rebuild_plot(groups);
                            s.dirty = false;
                        }
                        crate::plot::show(&mut s.plot, ui);
                    },
                );
            },
        );
        self.open = open;
    }

    fn controls(&mut self, ui: &mut egui::Ui, groups: &Groups, checked: &[usize]) {
        ui.heading("LCF");
        ui.label("Fit one spectrum as a weighted sum of standards.");

        ui.separator();
        let target_label = self
            .target
            .and_then(|i| groups.get(i))
            .map(|g| g.label.clone())
            .unwrap_or_else(|| "— pick target —".to_owned());
        egui::ComboBox::from_label("Target")
            .selected_text(target_label)
            .show_ui(ui, |ui| {
                for (i, g) in groups.iter().enumerate() {
                    if g.norm.is_some() {
                        ui.selectable_value(&mut self.target, Some(i), &g.label);
                    }
                }
            });
        self.reseed(groups, false);

        if array_toggle(ui, &mut self.use_flat) {
            self.dirty = true;
        }
        ui.horizontal(|ui| {
            let name = ui.label("E range");
            ui.add(crate::widgets::number(&mut self.emin).speed(1.0))
                .labelled_by(name.id);
            ui.add(crate::widgets::number(&mut self.emax).speed(1.0))
                .on_hover_text("highest energy");
        });

        ui.separator();
        ui.strong("Standards");
        if group_checkboxes(ui, groups, &mut self.components) {
            self.dirty = true;
        }

        ui.checkbox(&mut self.bounded, "Weights between 0 and 1")
            .on_hover_text(
                "On by default, as in Athena. The last weight, 1 minus the others, is \
                 clipped to 0..1 as larch clips it, where Athena leaves it unbounded, so \
                 the weights may sum to more than 1. A weight \
                 on 0 or 1 sits on its bound: its ± there says only how near the bound \
                 the fit stopped.",
            );

        ui.separator();
        let ncomp = self.selected_components(groups).len();
        let can_run = self.target.is_some() && ncomp >= 2;
        if ui
            .add_enabled(can_run, egui::Button::new("Run LCF"))
            .clicked()
        {
            self.run(groups);
        }
        if !can_run {
            ui.weak("Pick a target and ≥2 standards.");
        }
        let nstd = self.standards(groups, None).len();
        let can_series = !checked.is_empty() && nstd >= 2 && self.emin < self.emax;
        if ui
            .add_enabled(
                can_series,
                egui::Button::new(format!("Fit {} checked group(s) in turn", checked.len())),
            )
            .on_hover_text(
                "Athena's LCF sequence: each group checked in the list, fit alone with \
                 these standards over this range; the graph plots each weight against \
                 the groups' order.",
            )
            .clicked()
        {
            self.run_series(groups, checked);
        }
        if !can_series {
            ui.weak("For a series, check groups in the list, pick ≥2 standards and set the E range (picking a target sets it).");
        }
        if self.series.get(groups).is_some() {
            ui.horizontal(|ui| {
                ui.label("Show:");
                let mut changed = ui
                    .selectable_value(&mut self.view, LcfView::Fit, "fit")
                    .clicked();
                changed |= ui
                    .selectable_value(&mut self.view, LcfView::Series, "series")
                    .clicked();
                self.dirty |= changed;
            });
            if ui
                .button("Save series…")
                .on_hover_text("Write the series table as tab-separated columns")
                .clicked()
                && let Some(path) = crate::desktop::FileDialog::new()
                    .add_filter("text", &["txt", "dat"])
                    .set_file_name("lcf_series.txt")
                    .save_file()
            {
                self.saved = Some(self.save_series(groups, &path));
            }
        }
        match &self.saved {
            Some(Ok(n)) => {
                ui.label(n);
            }
            Some(Err(e)) => {
                ui.colored_label(RED, e);
            }
            None => {}
        }
        if let Some(e) = self.failures.text(groups) {
            ui.colored_label(RED, e);
        }
    }

    /// A newly picked target: the previous target's fit no longer describes
    /// what is shown, and the fit range is reseeded from the new span (keyed
    /// to the picked index, not a one-shot flag — a Pt-seeded range kept
    /// across a switch to a Mn target has no overlap with it).
    /// `named`: picked by name over MCP, which reseeds the same group too.
    fn reseed(&mut self, groups: &[XasGroup], named: bool) {
        if !named && self.seeded_for == self.target {
            return;
        }
        (self.emin, self.emax) = self.seeded_range(groups, self.target, named);
        self.seeded_for = self.target;
        self.result.clear();
        self.failures.clear();
        self.dirty = true;
    }

    /// The E range [`reseed`](Self::reseed) leaves for `target`: the
    /// target's energies when it is a new target, or one `named`, with an
    /// array, else the range as it is.
    fn seeded_range(&self, groups: &[XasGroup], target: Option<usize>, named: bool) -> (f64, f64) {
        if (named || self.seeded_for != target)
            && let Some((e, _)) = target
                .and_then(|i| groups.get(i))
                .and_then(|g| array_xy(g, self.use_flat))
            && e.len() >= 2
        {
            return (e[0], e[e.len() - 1]);
        }
        (self.emin, self.emax)
    }

    /// The array, E range and bounds a fit uses, as the controls are now.
    fn fit_settings(&self) -> String {
        format!(
            "array {}, E range [{:?}, {:?}] eV, weights {}",
            if self.use_flat { "flat" } else { "norm" },
            self.emin,
            self.emax,
            if self.bounded {
                "between 0 and 1"
            } else {
                "not bounded"
            }
        )
    }

    /// What a fit of group `ti` with the standards `comps` uses, as the
    /// controls are now.
    fn settings(&self, groups: &[XasGroup], ti: Option<usize>, comps: &[usize]) -> String {
        format!(
            "target {}, standards {}, {}",
            ti.and_then(|i| groups.get(i))
                .map_or("none", |g| g.label.as_str()),
            names(groups, comps),
            self.fit_settings()
        )
    }

    /// MCP `lcf`: the controls in their on-screen order (target → reseed →
    /// array → E range → standards → bounds → Run LCF or the series), then
    /// the Weights table or the series table.
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        checked: &[usize],
        a: &crate::mcp::LcfArgs,
    ) -> Result<String, String> {
        let LcfCall {
            target,
            use_flat,
            standards,
            emin,
            emax,
        } = self.check_mcp(groups, checked, a)?;
        self.open = true;
        self.components.resize(groups.len(), false);
        self.target = target;
        self.reseed(groups, a.target.is_some());
        if let Some(flat) = use_flat {
            self.use_flat = flat;
            self.dirty = true;
        }
        if let Some(v) = emin {
            self.emin = v;
        }
        if let Some(v) = emax {
            self.emax = v;
        }
        if let Some(picked) = standards {
            self.components.iter_mut().for_each(|on| *on = false);
            for i in picked {
                self.components[i] = true;
            }
            self.dirty = true;
        }
        if let Some(b) = a.bounded {
            self.bounded = b;
        }
        if a.series == Some(true) {
            self.run_series(groups, checked);
            let mut text = self.series_text(groups);
            if let Some(path) = &a.save {
                let saved = self.save_series(groups, path);
                self.saved = Some(saved.clone());
                let saved = saved.map_err(|e| format!("{e}\n{text}"))?;
                text.push_str(&saved);
            }
            return Ok(text);
        }
        if a.run.unwrap_or(true) {
            self.run(groups);
            if let Some(e) = self.failures.text(groups) {
                return Err(e);
            }
        }
        let settings = self.settings(groups, self.target, &self.selected_components(groups));
        let mut out = vec![settings];
        if let Some(r) = self.result.get(groups) {
            if r.settings != out[0] {
                out.push(format!("not run; the last fit, with {}:", r.settings));
            }
            out.extend(r.shared.cut());
            for (k, (name, w)) in r.weights.iter().enumerate() {
                let err = r.stderr.as_ref().map(|e| e[k]);
                out.push(format!("  {name} {}", weight_text(*w, err)));
            }
            out.push(format!(
                "sum {:.4}, R-factor {:.6}, reduced χ² {:.6}",
                r.total, r.rfactor, r.redchi
            ));
        } else {
            out.push("no fit".to_owned());
        }
        Ok(out.join("\n"))
    }

    /// Every argument of an `lcf` call checked, and what its run needs, the
    /// window left as it is: the target, the array and the standards.
    fn check_mcp(
        &self,
        groups: &[XasGroup],
        checked: &[usize],
        a: &crate::mcp::LcfArgs,
    ) -> Result<LcfCall, String> {
        let target = match &a.target {
            Some(label) => Some(normalized_index(groups, label)?),
            None => self.target,
        };
        let use_flat = a.array.as_deref().map(parse_array).transpose()?;
        let standards = a
            .standards
            .as_ref()
            .map(|labels| normalized_indices(groups, labels))
            .transpose()?;
        let emin = free(&a.emin, ANY_ENERGY);
        let emax = free(&a.emax, ANY_ENERGY);
        // The standards checked once the call is applied, but `except`.
        let counted = |except: Option<usize>| match &standards {
            Some(picked) => picked.iter().filter(|&&i| Some(i) != except).count(),
            None => self.standards(groups, except).len(),
        };
        if a.save.is_some() && a.series != Some(true) {
            return Err("save writes the series table: give series true".to_owned());
        }
        if let Some(p) = &a.save {
            p.check_save()?;
        }
        if a.series == Some(true) {
            if checked.is_empty() || counted(None) < 2 {
                return Err("Check groups to fit and pick ≥2 standards.".to_owned());
            }
            let (lo, hi) = self.seeded_range(groups, target, a.target.is_some());
            if emin.unwrap_or(lo) >= emax.unwrap_or(hi) {
                return Err("Set the E range, emin below emax.".to_owned());
            }
        } else if a.run.unwrap_or(true) && (target.is_none() || counted(target) < 2) {
            return Err("Pick a target and ≥2 standards.".to_owned());
        }
        Ok(LcfCall {
            target,
            use_flat,
            standards,
            emin,
            emax,
        })
    }

    /// Component group indices that are checked and not the target.
    fn selected_components(&self, groups: &[XasGroup]) -> Vec<usize> {
        self.standards(groups, self.target)
    }

    /// The checked standards, but `except`.
    fn standards(&self, groups: &[XasGroup], except: Option<usize>) -> Vec<usize> {
        self.components
            .iter()
            .enumerate()
            .filter(|(i, on)| **on && Some(*i) != except && groups.get(*i).is_some())
            .map(|(i, _)| i)
            .collect()
    }

    /// Fit group `ti` with the standards `comps` over the E range.
    fn fit(&self, groups: &[XasGroup], ti: usize, comps: &[usize]) -> Result<LcfResult, String> {
        let of = |g: &XasGroup| array_xy(g, self.use_flat).map(|xy| (g.label.clone(), xy));
        let target = groups.get(ti).and_then(of).ok_or("target not normalized")?;
        let mut fitted = vec![target];
        for &ci in comps {
            let g = &groups[ci];
            fitted.push(of(g).ok_or_else(|| format!("standard '{}' not normalized", g.label))?);
        }
        let spectra: Vec<Spectrum> = fitted
            .iter()
            .map(|(name, (e, y))| Spectrum { name, e, y })
            .collect();
        let shared = Shared::new(&spectra, (self.emin, self.emax))?;
        let labels = fitted.into_iter().skip(1).map(|(name, _)| name);
        let params = LincomboParams {
            sum_to_one: true,
            bounded: self.bounded,
        };
        let rows = shared.rows();
        let lc = lincombo_fit(&rows[0], &rows[1..], &params).map_err(|e| shared.failed(e))?;
        Ok(LcfResult {
            settings: self.settings(groups, Some(ti), comps),
            use_flat: self.use_flat,
            shared,
            yfit: lc.yfit,
            weights: labels.zip(lc.weights).collect(),
            stderr: lc.stderr,
            total: lc.total,
            rfactor: lc.rfactor,
            redchi: lc.redchi,
        })
    }

    fn run(&mut self, groups: &Groups) {
        self.failures.clear();
        self.result.clear();
        self.dirty = true;
        let Some(ti) = self.target else { return };
        let comps = self.selected_components(groups);
        let of = groups.stamps(std::iter::once(ti).chain(comps.iter().copied()));
        match self.fit(groups, ti, &comps) {
            Ok(r) => {
                self.result = Held::new(r, of);
                self.view = LcfView::Fit;
            }
            Err(e) => self.failures.add(e, of),
        }
    }

    /// Fit each of the `checked` groups with every checked standard, as
    /// Athena's sequence does: a standard checked for the series is fit too.
    fn run_series(&mut self, groups: &Groups, checked: &[usize]) {
        self.failures.clear();
        self.saved = None;
        let comps = self.standards(groups, None);
        let of = groups.stamps(comps.iter().chain(checked).copied());
        let rows = checked
            .iter()
            .filter_map(|&i| {
                groups
                    .get(i)
                    .map(|g| (g.label.clone(), self.fit(groups, i, &comps)))
            })
            .collect();
        let series = LcfSeries {
            settings: self.fit_settings(),
            standards: comps.iter().map(|&i| groups[i].label.clone()).collect(),
            rows,
        };
        self.series = Held::new(series, of);
        self.view = LcfView::Series;
        self.dirty = true;
    }

    /// The series as tab-separated columns: each standard's weight and
    /// uncertainty (`nan` where there is none), the sum, the R-factor,
    /// reduced χ² and the E range used; a group that could not be fit is a
    /// comment, and so is what made a fit's range narrower than asked.
    fn series_text(&self, groups: &Groups) -> String {
        let Some(s) = self.series.get(groups) else {
            return String::new();
        };
        let mut t = format!(
            "# LCF series: each group fit alone with the same standards\n# {}\n# index\tgroup",
            s.settings
        );
        for name in &s.standards {
            let name = one_line(name);
            let _ = write!(t, "\t{name}\t{name}_error");
        }
        t.push_str("\tsum\trfactor\tredchi\temin\temax\n");
        for (i, (label, r)) in s.rows.iter().enumerate() {
            match r {
                Ok(r) => {
                    let _ = write!(t, "{i}\t{}", one_line(label));
                    for (k, (_, w)) in r.weights.iter().enumerate() {
                        let err = r.stderr.as_ref().map_or(f64::NAN, |e| e[k]);
                        let _ = write!(t, "\t{w:.6}\t{err:.6}");
                    }
                    let (lo, hi) = r.shared.range();
                    let _ = writeln!(
                        t,
                        "\t{:.6}\t{:.6e}\t{:.6e}\t{lo:?}\t{hi:?}",
                        r.total, r.rfactor, r.redchi
                    );
                    if let Some(cut) = r.shared.cut() {
                        let _ = writeln!(t, "# {i}\t{}", one_line(&format!("{label}: {cut}")));
                    }
                }
                Err(e) => {
                    let _ = writeln!(t, "# {i}\t{}", one_line(&format!("{label}: {e}")));
                }
            }
        }
        t
    }

    fn save_series(&self, groups: &Groups, path: &Path) -> Result<String, String> {
        let rows = self.series.get(groups).map_or(&[][..], |s| &s.rows);
        let n = rows.iter().filter(|(_, r)| r.is_ok()).count();
        if n == 0 {
            return Err("no group was fitted: nothing to save".to_owned());
        }
        let failed = match rows.len() - n {
            0 => String::new(),
            k => format!(", {k} group(s) could not be fit"),
        };
        crate::outputs::write_named(path, &self.series_text(groups))
            .map(|()| format!("Saved {n} fit(s) to {}{failed}", path.display()))
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    fn rebuild_plot(&mut self, groups: &Groups) {
        self.plot.clear();
        if self.view == LcfView::Series
            && let Some(s) = self.series.get(groups)
        {
            self.plot.set_graph_x_label("group, in list order");
            self.plot.set_graph_y_label("weight", YAxis::Left);
            for (k, name) in s.standards.iter().enumerate() {
                let (mut x, mut y, mut e) = (Vec::new(), Vec::new(), Vec::new());
                for (i, (_, r)) in s.rows.iter().enumerate() {
                    if let Ok(r) = r {
                        x.push(i as f64);
                        y.push(r.weights[k].1);
                        e.push(r.stderr.as_ref().map_or(0.0, |s| s[k]));
                    }
                }
                let errors = e.iter().any(|&v| v > 0.0).then_some(e.as_slice());
                let color = PALETTE[k % PALETTE.len()];
                self.plot
                    .add_points_with_errors(&x, &y, errors, color, name.clone());
            }
            return;
        }
        self.plot.set_graph_x_label("Energy (eV)");
        let flat = self
            .result
            .get(groups)
            .map_or(self.use_flat, |r| r.use_flat);
        self.plot
            .set_graph_y_label(if flat { "flat" } else { "norm" }, YAxis::Left);

        // After a fit: the data on the common grid, the fitted combination, and
        // the residual.
        if let Some(r) = self.result.get(groups) {
            let (grid, target) = (r.shared.grid(), &r.shared.rows()[0]);
            self.plot.add_curve_with_legend(grid, target, BLUE, "data");
            self.plot.add_curve_with_legend(grid, &r.yfit, RED, "fit");
            let resid: Vec<f64> = target.iter().zip(&r.yfit).map(|(d, f)| d - f).collect();
            self.plot
                .add_curve_with_legend(grid, &resid, GREEN, "residual");
            return;
        }

        // No fit yet: show the picked target and the selected standards on their
        // native grids so the data is visible while the fit is being set up (the
        // plot is never blank, even with a single loaded group).
        if let Some((e, a)) = self
            .target
            .and_then(|i| groups.get(i))
            .and_then(|g| array_xy(g, self.use_flat))
        {
            self.plot.add_curve_with_legend(&e, &a, BLUE, "target");
        }
        for (n, ci) in self.selected_components(groups).into_iter().enumerate() {
            if let Some((e, a)) = groups.get(ci).and_then(|g| array_xy(g, self.use_flat)) {
                let c = PALETTE[(n + 1) % PALETTE.len()];
                self.plot
                    .add_curve_with_legend(&e, &a, c, groups[ci].label.clone());
            }
        }
    }

    fn results(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        if self.view == LcfView::Series
            && let Some(s) = self.series.get(groups)
        {
            series_table(ui, s);
            return;
        }
        ui.strong("Weights");
        let Some(r) = self.result.get(groups) else {
            ui.weak("Run a fit to see weights.");
            return;
        };
        ui.weak(&r.settings);
        if let Some(cut) = r.shared.cut() {
            ui.colored_label(ORANGE, cut);
        }
        egui::Grid::new("lcf_weights").striped(true).show(ui, |ui| {
            for (k, (name, w)) in r.weights.iter().enumerate() {
                ui.label(name);
                ui.monospace(weight_text(*w, r.stderr.as_ref().map(|e| e[k])));
                ui.end_row();
            }
            ui.strong("sum");
            ui.monospace(format!("{:.4}", r.total));
            ui.end_row();
            ui.label("R-factor");
            ui.monospace(format!("{:.6}", r.rfactor));
            ui.end_row();
            ui.label("reduced χ²");
            ui.monospace(format!("{:.6}", r.redchi));
            ui.end_row();
        });
    }
}

/// The series' weights ± their uncertainties and the E range each fit used,
/// one row per group.
fn series_table(ui: &mut egui::Ui, s: &LcfSeries) {
    egui::ScrollArea::both()
        .id_salt("lcf_series_table")
        .show(ui, |ui| {
            ui.weak(&s.settings);
            egui::Grid::new("lcf_series").striped(true).show(ui, |ui| {
                ui.strong("#");
                ui.strong("group");
                for name in &s.standards {
                    ui.strong(name);
                }
                for h in ["sum", "R-factor", "reduced χ²", "E range used"] {
                    ui.strong(h);
                }
                ui.end_row();
                for (i, (label, r)) in s.rows.iter().enumerate() {
                    ui.label(i.to_string());
                    ui.label(label);
                    match r {
                        Ok(r) => {
                            for (k, (_, w)) in r.weights.iter().enumerate() {
                                ui.monospace(weight_text(*w, r.stderr.as_ref().map(|e| e[k])));
                            }
                            ui.monospace(format!("{:.4}", r.total));
                            ui.monospace(format!("{:.6}", r.rfactor));
                            ui.monospace(format!("{:.6}", r.redchi));
                            let range = r.shared.to_string();
                            match r.shared.cut() {
                                Some(_) => ui.colored_label(ORANGE, range),
                                None => ui.label(range),
                            };
                        }
                        Err(e) => {
                            ui.colored_label(RED, e);
                        }
                    }
                    ui.end_row();
                }
            });
        });
}

// ===========================================================================
// PCA
// ===========================================================================

/// A trained PCA model with the spectra it was trained on.
struct PcaTrained {
    /// The settings it was trained with ([`PcaWindow::settings`]).
    settings: String,
    /// The array and the spectra it was trained on, whose grid an unknown is
    /// put on.
    use_flat: bool,
    shared: Shared,
    model: PcaModel,
}

/// A PCA reconstruction of one unknown.
struct PcaReco {
    label: String,
    /// The components it is built of.
    ncomps: usize,
    /// The model's mean and the unknown.
    shared: Shared,
    ydat: Vec<f64>,
    yfit: Vec<f64>,
}

/// The principal-component-analysis window.
pub struct PcaWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    training: Vec<bool>,
    use_flat: bool,
    /// The ends of the E range that were set; [`range`](Self::range) has the
    /// others.
    emin: Option<f64>,
    emax: Option<f64>,
    ncomps: usize,
    target: Option<usize>,
    /// Of the training spectra.
    trained: Held<PcaTrained>,
    /// Of the training spectra and the unknown.
    reco: Held<PcaReco>,
    failures: Failures,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

/// Components [`pca_fit`] can take. Every standardized spectrum has zero mean
/// over the grid and the spectra sum to the mean, so the components span at
/// most one less than the spectra and one less than the grid points.
fn fittable(model: &PcaModel) -> usize {
    model.components.len().min(model.mean.len()) - 1
}

/// The field of an end of the E range, now at `value`, that sets it to the
/// number typed or dragged.
fn end_field(ui: &mut egui::Ui, end: &mut Option<f64>, value: f64) -> egui::Response {
    let mut new = value;
    let field = crate::widgets::number(&mut new)
        .speed(1.0)
        .custom_formatter(|v, _| egui::emath::format_with_decimals_in_range(v, 0..=2));
    let r = ui.add(field);
    if r.changed() {
        *end = Some(new);
    }
    r
}

impl Picks for PcaWindow {
    fn remap_groups(&mut self, remap: GroupRemap) {
        self.target = self.target.and_then(|i| remap.index(i));
        remap.flags(&mut self.training);
    }
}

impl PcaWindow {
    /// The window's plot, for gestures made without the pointer (MCP `graph`).
    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
    }

    /// Build the window with its own plot (`PlotId` 4).
    pub fn new(render_state: &RenderState) -> Self {
        let mut plot = crate::plot::Plot::new(render_state, 4);
        plot.set_graph_title("PCA");
        plot.set_empty_hint("Pick training spectra to plot the components.");
        Self {
            open: false,
            plot,
            training: Vec::new(),
            use_flat: true,
            emin: None,
            emax: None,
            ncomps: 2,
            target: None,
            trained: Held::default(),
            reco: Held::default(),
            failures: Failures::default(),
            dirty: true,
            drawn: 0,
        }
    }

    /// Render the window over `groups`.
    pub fn show(&mut self, ctx: &egui::Context, groups: &Groups) {
        if self.training.len() != groups.len() {
            self.training.resize(groups.len(), false);
        }
        if !self.open {
            return;
        }
        self.dirty |= groups.written_since(&mut self.drawn);
        let mut open = self.open;
        crate::window::detached_panels(
            ctx,
            "pca",
            "PCA — principal components",
            &mut open,
            [820.0, 560.0],
            |ui| {
                egui::Panel::left("pca_controls")
                    .resizable(true)
                    .default_size(280.0)
                    .show(ui, |ui| {
                        crate::window::panel_scroll().show(ui, |ui| self.controls(ui, groups));
                    });
                crate::window::fill_with_footer(
                    ui,
                    "pca",
                    self,
                    |s, ui| s.results(ui, groups),
                    |s, ui| {
                        if s.dirty {
                            s.rebuild_plot(groups);
                            s.dirty = false;
                        }
                        crate::plot::show(&mut s.plot, ui);
                    },
                );
            },
        );
        self.open = open;
    }

    fn controls(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        ui.heading("PCA");
        ui.label("Decompose a training set; reconstruct an unknown.");

        if array_toggle(ui, &mut self.use_flat) {
            self.dirty = true;
        }
        ui.horizontal(|ui| {
            let name = ui.label("E range");
            let (emin, emax) = self.range(groups);
            end_field(ui, &mut self.emin, emin).labelled_by(name.id);
            end_field(ui, &mut self.emax, emax).on_hover_text("highest energy");
        });

        ui.separator();
        ui.strong("Training set");
        if group_checkboxes(ui, groups, &mut self.training) {
            self.dirty = true;
        }

        ui.separator();
        let ntrain = self.training.iter().filter(|b| **b).count();
        if ui
            .add_enabled(ntrain >= 2, egui::Button::new("Train"))
            .clicked()
        {
            self.train(groups);
        }
        if ntrain < 2 {
            ui.weak("Select ≥2 training spectra.");
        }

        if let Some(t) = self.trained.get(groups) {
            ui.add(
                crate::widgets::slider(&mut self.ncomps, 1..=fittable(&t.model)).text("components"),
            );
            let target_label = self
                .target
                .and_then(|i| groups.get(i))
                .map(|g| g.label.clone())
                .unwrap_or_else(|| "— pick unknown —".to_owned());
            egui::ComboBox::from_label("Unknown")
                .selected_text(target_label)
                .show_ui(ui, |ui| {
                    for (i, g) in groups.iter().enumerate() {
                        if g.norm.is_some() {
                            ui.selectable_value(&mut self.target, Some(i), &g.label);
                        }
                    }
                });
            if ui
                .add_enabled(self.target.is_some(), egui::Button::new("Fit unknown"))
                .clicked()
            {
                self.fit_unknown(groups);
            }
        }
        if let Some(e) = self.failures.text(groups) {
            ui.colored_label(RED, e);
        }
    }

    /// The E range. An end that was not set is that of the first training
    /// spectrum, whose edge the others share, or before one is checked that of
    /// the first group.
    fn range(&self, groups: &[XasGroup]) -> (f64, f64) {
        let checked = self.training.iter().enumerate().filter(|(_, on)| **on);
        let (lo, hi) = checked
            .map(|(i, _)| i)
            .chain(0..groups.len())
            .find_map(|i| array_xy(groups.get(i)?, self.use_flat))
            .map_or((0.0, 0.0), |(e, _)| (e[0], e[e.len() - 1]));
        (self.emin.unwrap_or(lo), self.emax.unwrap_or(hi))
    }

    /// Every argument of a `pca` call checked, and what its action needs,
    /// the window left as it is: the training set, the array, the unknown
    /// and the action.
    fn check_mcp(&self, groups: &Groups, a: &crate::mcp::PcaArgs) -> Result<PcaCall, String> {
        let training = a
            .training
            .as_ref()
            .map(|labels| normalized_indices(groups, labels))
            .transpose()?;
        let use_flat = a.array.as_deref().map(parse_array).transpose()?;
        let target = match &a.unknown {
            Some(label) => Some(normalized_index(groups, label)?),
            None => self.target,
        };
        let action = match a.action.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None => None,
            Some("train") => Some(PcaAction::Train),
            Some("fit") => Some(PcaAction::Fit),
            Some(other) => return Err(format!("unknown action {other:?}; train or fit")),
        };
        // The slider offers the components of the model trained, which a
        // training sets afresh.
        let ncomps = if let Some(n) = &a.ncomps {
            let Some(t) = self.trained.get(groups) else {
                return Err("Train first: ncomps picks among the trained components.".to_owned());
            };
            if matches!(action, Some(PcaAction::Train)) {
                return Err("a training sets ncomps: give it in a later call".to_owned());
            }
            let maxc = fittable(&t.model).max(1);
            Some(Limit::new("ncomps", 1..=maxc).check(n)?)
        } else {
            None
        };
        let ntrain = match &training {
            Some(picked) => {
                let mut on = vec![false; groups.len()];
                picked.iter().for_each(|&i| on[i] = true);
                on.iter().filter(|b| **b).count()
            }
            None => self
                .training
                .iter()
                .take(groups.len())
                .filter(|b| **b)
                .count(),
        };
        match action {
            Some(PcaAction::Train) if ntrain < 2 => {
                return Err("Select ≥2 training spectra.".to_owned());
            }
            Some(PcaAction::Fit) if self.trained.get(groups).is_none() => {
                return Err("Train first.".to_owned());
            }
            Some(PcaAction::Fit) if target.is_none() => {
                return Err("Pick an unknown.".to_owned());
            }
            _ => {}
        }
        Ok(PcaCall {
            training,
            use_flat,
            target,
            action,
            ncomps,
        })
    }

    /// MCP `pca`: the controls in their on-screen order (training set → array
    /// → E range → Train, or components / unknown → Fit unknown), then the
    /// scree table or the reconstruction.
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        a: &crate::mcp::PcaArgs,
    ) -> Result<String, String> {
        let PcaCall {
            training,
            use_flat,
            target,
            action,
            ncomps,
        } = self.check_mcp(groups, a)?;
        self.open = true;
        self.training.resize(groups.len(), false);
        if let Some(picked) = training {
            self.training.iter_mut().for_each(|on| *on = false);
            for i in picked {
                self.training[i] = true;
            }
            self.dirty = true;
        }
        if let Some(flat) = use_flat {
            self.use_flat = flat;
            self.dirty = true;
        }
        self.emin = free(&a.emin, ANY_ENERGY).or(self.emin);
        self.emax = free(&a.emax, ANY_ENERGY).or(self.emax);
        self.target = target;
        if let Some(n) = ncomps {
            self.ncomps = n;
        }
        if let Some(action) = action {
            match action {
                PcaAction::Train => self.train(groups),
                PcaAction::Fit => self.fit_unknown(groups),
            }
            if let Some(e) = self.failures.text(groups) {
                return Err(e);
            }
        }
        let mut out = vec![self.settings(groups)];
        match self.trained.get(groups) {
            None => out.push("not trained".to_owned()),
            Some(t) => {
                if t.settings != out[0] {
                    out.push(format!(
                        "not trained; the last training, with {}:",
                        t.settings
                    ));
                }
                out.extend(t.shared.cut());
                out.push(format!(
                    "suggested significant components: {}; components {}",
                    t.model.nsig, self.ncomps
                ));
                for (i, v) in t.model.variances.iter().take(8).enumerate() {
                    out.push(format!(
                        "  PC{} variance {v:.5} IND {:.4e}",
                        i + 1,
                        t.model.ind.get(i).copied().unwrap_or(0.0)
                    ));
                }
            }
        }
        if let Some(r) = self.reco.get(groups) {
            let n = r.ydat.len();
            let rms = (r
                .ydat
                .iter()
                .zip(&r.yfit)
                .map(|(d, f)| (d - f) * (d - f))
                .sum::<f64>()
                / n.max(1) as f64)
                .sqrt();
            out.push(format!(
                "reconstruction of {} from {} component(s): {n} points, rms residual {rms:.5}",
                r.label, r.ncomps
            ));
            out.extend(r.shared.cut());
        }
        Ok(out.join("\n"))
    }

    /// The checked spectra that have the array: what a training uses.
    fn training_set(&self, groups: &[XasGroup]) -> Vec<usize> {
        self.training
            .iter()
            .enumerate()
            .filter(|&(i, on)| {
                *on && groups
                    .get(i)
                    .and_then(|g| array_xy(g, self.use_flat))
                    .is_some()
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// What a training uses, as the controls are now.
    fn settings(&self, groups: &[XasGroup]) -> String {
        let (emin, emax) = self.range(groups);
        format!(
            "training {}, array {}, E range [{emin:?}, {emax:?}] eV",
            names(groups, &self.training_set(groups)),
            if self.use_flat { "flat" } else { "norm" },
        )
    }

    fn train(&mut self, groups: &Groups) {
        self.failures.clear();
        self.trained.clear();
        self.reco.clear();
        self.dirty = true;
        let used = self.training_set(groups);
        // A group checked but without the array is why a training fails too.
        let checked = groups.stamps((0..self.training.len()).filter(|&i| self.training[i]));
        let curves: Vec<_> = used
            .iter()
            .filter_map(|&i| Some((&*groups[i].label, array_xy(&groups[i], self.use_flat)?)))
            .collect();
        let spectra: Vec<Spectrum> = curves
            .iter()
            .map(|(name, (e, y))| Spectrum { name, e, y })
            .collect();
        let trained = Shared::new(&spectra, self.range(groups))
            .and_then(|s| Ok((pca_train(s.rows()).map_err(|e| s.failed(e))?, s)));
        let (model, shared) = match trained {
            Ok(m) => m,
            Err(e) => {
                self.failures.add(e, checked);
                return;
            }
        };
        self.ncomps = model.nsig.max(1).min(fittable(&model));
        let trained = PcaTrained {
            settings: self.settings(groups),
            use_flat: self.use_flat,
            shared,
            model,
        };
        self.trained = Held::new(trained, groups.stamps(used));
    }

    fn fit_unknown(&mut self, groups: &Groups) {
        self.failures.clear();
        self.reco.clear();
        self.dirty = true;
        let Some(t) = self.trained.get(groups) else {
            return;
        };
        let Some(ti) = self.target else { return };
        let of = [self.trained.of(), &groups.stamps([ti])].concat();
        let Some((e, a)) = groups.get(ti).and_then(|g| array_xy(g, t.use_flat)) else {
            self.failures.add("unknown not normalized".to_owned(), of);
            return;
        };
        let grid = t.shared.grid();
        let spectra = [
            Spectrum {
                name: "the training set",
                e: grid,
                y: &t.model.mean,
            },
            Spectrum {
                name: &groups[ti].label,
                e: &e,
                y: &a,
            },
        ];
        // larch cuts the unknown to the training's range before its cubic, so
        // that its points at the ends are extrapolated from inside the range.
        let fitted = Shared::new(&spectra, (grid[0], grid[grid.len() - 1])).and_then(|s| {
            let model = PcaModel {
                mean: s.trim_first(&t.model.mean),
                components: t.model.components.iter().map(|c| s.trim_first(c)).collect(),
                ..t.model.clone()
            };
            let fit = pca_fit(&s.rows()[1], &model, self.ncomps, true);
            Ok((fit.map_err(|e| s.failed(e))?, s))
        });
        let (fit, shared) = match fitted {
            Ok(f) => f,
            Err(e) => {
                self.failures.add(e, of);
                return;
            }
        };
        let reco = PcaReco {
            label: groups[ti].label.clone(),
            ncomps: self.ncomps,
            shared,
            ydat: fit.ydat,
            yfit: fit.yfit,
        };
        self.reco = Held::new(reco, of);
    }

    fn rebuild_plot(&mut self, groups: &Groups) {
        self.plot.clear();
        self.plot.set_graph_x_label("Energy (eV)");
        let Some(t) = self.trained.get(groups) else {
            // Not trained yet: show the selected training spectra on their native
            // grids so the input set is visible (there is no decomposition to draw
            // until Train is pressed).
            self.plot
                .set_graph_y_label(if self.use_flat { "flat" } else { "norm" }, YAxis::Left);
            let train_idx: Vec<usize> = self
                .training
                .iter()
                .enumerate()
                .filter(|(_, on)| **on)
                .map(|(i, _)| i)
                .collect();
            for (n, i) in train_idx.into_iter().enumerate() {
                if let Some((e, a)) = groups.get(i).and_then(|g| array_xy(g, self.use_flat)) {
                    let c = PALETTE[n % PALETTE.len()];
                    self.plot
                        .add_curve_with_legend(&e, &a, c, groups[i].label.clone());
                }
            }
            return;
        };
        if let Some(r) = self.reco.get(groups) {
            // Unknown vs reconstruction.
            self.plot.set_graph_y_label("PCA fit", YAxis::Left);
            self.plot
                .add_curve_with_legend(r.shared.grid(), &r.ydat, BLUE, r.label.as_str());
            self.plot.add_curve_with_legend(
                r.shared.grid(),
                &r.yfit,
                RED,
                format!("reconstruction, {} component(s)", r.ncomps),
            );
        } else {
            // The mean and leading components.
            self.plot.set_graph_y_label("component", YAxis::Left);
            let grid = t.shared.grid();
            self.plot
                .add_curve_with_legend(grid, &t.model.mean, Color32::GRAY, "mean");
            let show = t.model.nsig.max(1).min(t.model.components.len());
            for (i, comp) in t.model.components.iter().take(show).enumerate() {
                let c = PALETTE[i % PALETTE.len()];
                self.plot
                    .add_curve_with_legend(grid, comp, c, format!("PC{}", i + 1));
            }
        }
    }

    fn results(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        ui.strong("Variances / IND");
        let Some(t) = self.trained.get(groups) else {
            ui.weak("Train to see the scree statistics.");
            return;
        };
        ui.weak(&t.settings);
        if let Some(cut) = t.shared.cut() {
            ui.colored_label(ORANGE, cut);
        }
        if let Some((label, cut)) = self
            .reco
            .get(groups)
            .and_then(|r| Some((&r.label, r.shared.cut()?)))
        {
            ui.colored_label(ORANGE, format!("reconstruction of {label}: {cut}"));
        }
        ui.monospace(format!(
            "suggested significant components: {}",
            t.model.nsig
        ));
        egui::Grid::new("pca_scree").striped(true).show(ui, |ui| {
            ui.strong("PC");
            ui.strong("variance");
            ui.strong("IND");
            ui.end_row();
            let n = t.model.variances.len().min(8);
            for i in 0..n {
                ui.monospace(format!("{}", i + 1));
                ui.monospace(format!("{:.5}", t.model.variances[i]));
                ui.monospace(format!(
                    "{:.4e}",
                    t.model.ind.get(i).copied().unwrap_or(0.0)
                ));
                ui.end_row();
            }
        });
    }
}

/// An `lcf` call checked by [`LcfWindow::check_mcp`]; a field left `None`
/// keeps the window's.
struct LcfCall {
    target: Option<usize>,
    use_flat: Option<bool>,
    standards: Option<Vec<usize>>,
    emin: Option<f64>,
    emax: Option<f64>,
}

/// A `pca` call checked by [`PcaWindow::check_mcp`]: the training set, the
/// array, the unknown and the action; a field left `None` keeps the window's.
struct PcaCall {
    training: Option<Vec<usize>>,
    use_flat: Option<bool>,
    target: Option<usize>,
    action: Option<PcaAction>,
    ncomps: Option<usize>,
}

enum PcaAction {
    Train,
    Fit,
}

#[cfg(test)]
mod tests {
    use super::{LcfWindow, PcaWindow, array_xy};
    use crate::session::Groups;
    use feffit::xasdata::{XasGroup, normalize};
    use feffit::xasproc::{PreEdgeParams, pre_edge};

    struct Shown(LcfWindow, Groups);

    impl eframe::App for Shown {
        fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
            self.0.show(ui.ctx(), &self.1, &[]);
        }
    }

    struct ShownPca(PcaWindow, Groups);

    impl eframe::App for ShownPca {
        fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
            self.0.show(ui.ctx(), &self.1);
        }
    }

    fn edge(label: &str, shift: f64, width: f64) -> XasGroup {
        let energy: Vec<f64> = (0..300).map(|i| 8900.0 + i as f64).collect();
        let mu = energy
            .iter()
            .map(|&e| 1.0 / (1.0 + (-(e - 9000.0 - shift) / width).exp()))
            .collect();
        let mut g = XasGroup::from_mu(label, energy, mu);
        normalize(&mut g, &PreEdgeParams::default()).expect("normalize");
        g
    }

    /// Three training spectra leave two components `pca_fit` can use, and six
    /// over a four-point range leave three; the slider holds the count there
    /// and the fit runs.
    #[test]
    fn the_pca_slider_stops_at_the_components_a_fit_can_use() {
        let groups: Vec<XasGroup> = (0..7)
            .map(|i| edge(&format!("g{i}"), i as f64 - 3.0, 2.0 + 0.4 * i as f64))
            .collect();
        let groups = Groups::from(groups);
        let mut h = egui_kittest::Harness::builder().wgpu().build_eframe(|cc| {
            ShownPca(
                PcaWindow::new(cc.wgpu_render_state.as_ref().unwrap()),
                groups,
            )
        });
        h.state_mut().0.open = true;
        h.run();
        for (ntrain, emin, emax, fittable) in
            [(3, None, None, 2), (6, Some(9000.0), Some(9003.0), 3)]
        {
            let ShownPca(w, groups) = h.state_mut();
            w.training = (0..7).map(|i| i < ntrain).collect();
            (w.emin, w.emax) = (emin, emax);
            w.train(groups);
            assert_eq!(w.failures.text(groups), None);
            w.ncomps = ntrain;
            w.target = Some(6);
            h.run();
            let ShownPca(w, groups) = h.state_mut();
            assert_eq!(w.ncomps, fittable, "{ntrain} spectra");
            w.fit_unknown(groups);
            assert_eq!(w.failures.text(groups), None, "{ntrain} spectra");
            assert!(w.reco.get(groups).is_some());
        }
    }

    /// With two standards one weight varies, so a one-point range fits, as in
    /// larch, and an empty one is refused.
    #[test]
    fn lcf_fits_and_draws_a_one_point_range() {
        let group = |label: &str, shift: f64| {
            let energy: Vec<f64> = (0..300).map(|i| 8900.0 + i as f64).collect();
            let mu = energy
                .iter()
                .map(|&e| 1.0 / (1.0 + (-(e - 9000.0 - shift) / 3.0).exp()))
                .collect();
            let mut g = XasGroup::from_mu(label, energy, mu);
            normalize(&mut g, &PreEdgeParams::default()).expect("normalize");
            g
        };
        let groups = Groups::from(vec![group("u", 1.0), group("a", 0.0), group("b", 2.0)]);
        let mut h = egui_kittest::Harness::builder().wgpu().build_eframe(|cc| {
            Shown(
                LcfWindow::new(cc.wgpu_render_state.as_ref().unwrap()),
                groups,
            )
        });
        for (emin, emax, want) in [
            (9000.0, 9000.0, Ok(1)),
            (
                9010.0,
                9000.0,
                Err("the fit range has 0 usable point(s); 1 needed"),
            ),
        ] {
            let Shown(w, groups) = h.state_mut();
            (w.open, w.seeded_for, w.target) = (true, Some(0), Some(0));
            w.components = vec![false, true, true];
            (w.emin, w.emax) = (emin, emax);
            w.result.clear();
            w.run(groups);
            let got = match (w.result.get(groups), w.failures.text(groups)) {
                (Some(r), None) => Ok(r.shared.grid().len()),
                (_, e) => Err(e.unwrap_or_default()),
            };
            assert_eq!(got, want.map_err(str::to_owned), "{emin} to {emax}");
            h.run();
            h.render().expect("the window draws");
        }
    }

    #[test]
    fn array_xy_gives_the_points_normalize_used() {
        let energy: Vec<f64> = (0..300).rev().map(|i| 8900.0 + i as f64).collect();
        let mut mu: Vec<f64> = energy
            .iter()
            .map(|&e| {
                if e < 9000.0 {
                    0.1
                } else {
                    1.0 + 1e-4 * (e - 9000.0)
                }
            })
            .collect();
        mu[40] = f64::NAN;
        let mut g = XasGroup::from_mu("down", energy.clone(), mu.clone());
        normalize(&mut g, &PreEdgeParams::default()).expect("normalize");
        let want = pre_edge(&energy, &mu, &PreEdgeParams::default()).expect("pre_edge");
        let (e, norm) = array_xy(&g, false).expect("normalized");
        assert_eq!(e, want.energy);
        assert_eq!(norm, want.norm);
    }
}
