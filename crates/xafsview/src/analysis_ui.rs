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
use feffit::digits::{statistic, value_and_error};
use feffit::xasdata::process::align::AlignWith;
use feffit::xasdata::{PcaFit, PcaModel, XasGroup, lincombo_fit, pca_fit, pca_train};
use feffit::xasproc::LincomboParams;
use feffit::xasproc::energy_rows;
use rsplot::YAxis;

use crate::chi_io::one_line;
use crate::group_tools::{
    KeptE0Note, Marks, Pick, Said, e0_lines, e0_notes, group_checkboxes, marks_or_kept,
    pick_or_kept, show_e0_notes, show_kept_e0_notes, show_mark, without_inputs,
};
use crate::limit::{Limit, free};
use crate::plot::{BLUE, CYAN, GREEN, ORANGE, PURPLE, RED};
use crate::session::{Computed, Groups, Held, Input, Kept};
use crate::widgets::when_some;
use crate::work::{Made, Work};
use shared::{Shared, Spectrum};

mod saved;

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

/// Athena's default ranges, eV from E0.
const LCF_RANGE: (f64, f64) = (-20.0, 30.0);
const PCA_RANGE: (f64, f64) = (-20.0, 80.0);

/// The E range `from_e0` of a group, where it was measured; `None` as for
/// [`array_xy`].
fn default_range(g: &XasGroup, use_flat: bool, from_e0: (f64, f64)) -> Option<(f64, f64)> {
    let e0 = g.e0?;
    let (e, _) = array_xy(g, use_flat)?;
    let measured = |v: f64| v.clamp(e[0], e[e.len() - 1]);
    Some((measured(e0 + from_e0.0), measured(e0 + from_e0.1)))
}

/// Check boxes over the groups the analyses can take, with what is wrong with
/// the E0s of those checked, but of `told`, under them. Returns whether a mark
/// changed.
fn normalized_checkboxes(
    ui: &mut egui::Ui,
    groups: &Groups,
    marks: &mut Marks,
    told: Option<usize>,
) -> bool {
    let why = "normalize this group first";
    let changed = group_checkboxes(ui, groups, marks, |g| g.norm.is_some(), why);
    let marked = marks
        .places(groups)
        .into_iter()
        .filter(|&i| Some(i) != told);
    show_e0_notes(ui, "checked", groups, marked, AlignWith::Mu);
    changed
}

/// What the selector combos and checkboxes offer.
fn normalized(g: &XasGroup) -> bool {
    g.norm.is_some()
}

/// What a group [`normalized`] has.
const NORMALIZED: &str = "normalized μ(E)";

/// The checked spectra that have the array, which a training uses, and those
/// that lack it.
fn training_set(groups: &Groups, checked: &Marks, use_flat: bool) -> (Vec<usize>, Vec<Input>) {
    let (used, left_out): (Vec<_>, Vec<_>) = checked
        .places(groups)
        .into_iter()
        .partition(|&i| array_xy(&groups[i], use_flat).is_some());
    (used, groups.inputs(&left_out))
}

/// What is said of the spectra a training left out.
fn lacking(left_out: &[Input], use_flat: bool) -> String {
    let what = if use_flat {
        "flattened μ(E)"
    } else {
        NORMALIZED
    };
    without_inputs(left_out, what)
}

/// The labels of `groups`, for a settings line.
fn names(groups: &[Input]) -> String {
    if groups.is_empty() {
        return "none".to_owned();
    }
    let names: Vec<&str> = groups.iter().map(|g| g.label.as_str()).collect();
    names.join(", ")
}

/// The array toggle's name of the array a fit takes.
fn array_name(use_flat: bool) -> &'static str {
    if use_flat { "flat" } else { "norm" }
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

    pub(super) mod saved;

    /// A named spectrum, its energies rising.
    pub(super) struct Spectrum<'a> {
        pub name: &'a str,
        pub e: &'a [f64],
        pub y: &'a [f64],
    }

    /// Spectra on one energy grid, over only the energies every one of them
    /// was measured at.
    #[derive(Clone)]
    pub(super) struct Shared {
        lo: f64,
        hi: f64,
        /// The spectra that make the range narrower than asked, with their spans.
        cut_by: Vec<String>,
        grid: Vec<f64>,
        rows: Vec<Vec<f64>>,
    }

    impl Shared {
        /// `spectra` over the E range asked for, on the first one's points as
        /// larch takes them ([`groups2matrix`]), less those that another was
        /// not measured at. Beside them where the grid is among the first one's
        /// points.
        pub fn new(
            spectra: &[Spectrum],
            (emin, emax): (f64, f64),
        ) -> Result<(Self, Range<usize>), String> {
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
            let shared = Self {
                lo,
                hi,
                cut_by,
                grid,
                rows,
            };
            Ok((shared, at + from..at + to))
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

/// The array, E range and bounds of a fit.
#[derive(Clone, Copy, PartialEq)]
struct LcfForm {
    use_flat: bool,
    range: (f64, f64),
    /// Every weight kept between 0 and 1.
    bounded: bool,
}

impl std::fmt::Display for LcfForm {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (emin, emax) = self.range;
        write!(
            f,
            "array {}, E range [{emin:?}, {emax:?}] eV, weights {}",
            array_name(self.use_flat),
            if self.bounded {
                "between 0 and 1"
            } else {
                "not bounded"
            }
        )
    }
}

/// What a fit of the target is made of and with.
#[derive(Clone, PartialEq)]
struct LcfSettings {
    /// None where none is picked.
    target: Option<Input>,
    standards: Vec<Input>,
    form: LcfForm,
}

impl std::fmt::Display for LcfSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "target {}, standards {}, {}",
            self.target.as_ref().map_or("none", |g| &g.label),
            names(&self.standards),
            self.form
        )
    }
}

/// The fit of the target.
#[derive(Clone)]
struct LcfResult {
    settings: LcfSettings,
    fit: LcfFit,
}

impl Computed for LcfResult {
    fn used(&self) -> Vec<&Input> {
        let LcfSettings {
            target, standards, ..
        } = &self.settings;
        target.iter().chain(standards).collect()
    }

    fn skipped(&self) -> Vec<&Input> {
        Vec::new()
    }
}

/// The numbers of one fit, on the common grid.
#[derive(Clone)]
struct LcfFit {
    /// The target and the standards it was fitted on.
    shared: Shared,
    yfit: Vec<f64>,
    /// Of each standard, in the order of the settings.
    weights: Vec<f64>,
    /// Each weight's uncertainty, where the fit gives one.
    stderr: Vec<Option<f64>>,
    on_bound: Vec<usize>,
    total: f64,
    rfactor: f64,
    redchi: f64,
}

/// Each checked group fit in turn with the same standards (Athena's LCF
/// sequence), in list order.
#[derive(Clone)]
struct LcfSeries {
    form: LcfForm,
    standards: Vec<Input>,
    rows: Vec<SeriesRow>,
    /// Of the standards and the groups.
    e0_notes: Vec<KeptE0Note>,
}

impl LcfSeries {
    /// How many of the groups have a fit.
    fn fitted(&self) -> usize {
        self.rows.iter().filter(|row| row.fit.is_ok()).count()
    }
}

impl Computed for LcfSeries {
    fn used(&self) -> Vec<&Input> {
        let fitted = self.rows.iter().map(|row| &row.group);
        self.standards.iter().chain(fitted).collect()
    }

    fn skipped(&self) -> Vec<&Input> {
        Vec::new()
    }
}

#[derive(Clone)]
struct SeriesRow {
    group: Input,
    fit: Result<LcfFit, String>,
}

/// An E range: the ends that were set, the others those of `default`.
#[derive(Clone, Copy, Default)]
struct ERange {
    emin: Option<f64>,
    emax: Option<f64>,
    default: (f64, f64),
}

impl ERange {
    fn ends(self) -> (f64, f64) {
        let (lo, hi) = self.default;
        (self.emin.unwrap_or(lo), self.emax.unwrap_or(hi))
    }
}

/// What the graph and the table under it show.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LcfView {
    Fit,
    Series,
}

impl LcfFit {
    fn weight_text(&self, k: usize) -> String {
        let w = self.weights[k];
        match self.stderr[k] {
            Some(e) => {
                let (w, e) = value_and_error(w, e, 4);
                format!("{w} ± {e}")
            }
            None if self.on_bound.contains(&k) => format!("{w:.4} (on its bound)"),
            None => bare_weight(w, 4),
        }
    }
}

/// A weight with no uncertainty. The weights sum to 1, so what is left below the
/// decimals of one is rounding.
fn bare_weight(w: f64, decimals: i32) -> String {
    let unit = 10f64.powi(decimals);
    let w = (w * unit).round() / unit + 0.0;
    format!("{w:.*}", decimals as usize)
}

/// The controls a fit of the target that failed was run with.
#[derive(PartialEq)]
struct LcfRun {
    target: Pick,
    standards: Marks,
    form: LcfForm,
}

/// The linear-combination-fitting window.
pub struct LcfWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    target: Pick,
    components: Marks,
    use_flat: bool,
    range: ERange,
    /// Every weight kept between 0 and 1, Athena's default.
    bounded: bool,
    result: Kept<LcfResult>,
    /// Why the last fit of the target gave none.
    failed: Said<LcfRun, Held<String>>,
    series: Kept<LcfSeries>,
    view: LcfView,
    /// What the last Save series… wrote, or why it did not.
    saved: Option<Result<String, String>>,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

impl Work for LcfWindow {
    fn work(&self, groups: &Groups) -> Vec<Made> {
        let fit = self.result.get(groups);
        let fit = fit.map(|_| Made::One("the LCF fit"));
        let series = self.series.get(groups);
        let series = series.map(|(s, _)| Made::OfGroups("the LCF series", s.fitted()));
        fit.into_iter().chain(series).collect()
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
            target: Pick::default(),
            components: Marks::default(),
            use_flat: true,
            range: ERange::default(),
            bounded: true,
            result: Kept::default(),
            failed: Said::default(),
            series: Kept::default(),
            view: LcfView::Fit,
            saved: None,
            dirty: true,
            drawn: 0,
        }
    }

    /// Render the window over `groups`; the series fits the `checked` ones.
    pub fn show(&mut self, ctx: &egui::Context, groups: &Groups, checked: &[usize]) {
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
                        crate::window::panel_scroll(ui)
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
        let picked = self
            .target
            .combo(ui, "Target", groups, |g| g.norm.is_some());
        self.reseed(groups, picked);

        if array_toggle(ui, &mut self.use_flat) {
            self.dirty = true;
        }
        ui.horizontal(|ui| {
            let name = ui.label("E range");
            let (emin, emax) = self.range.ends();
            end_field(ui, &mut self.range.emin, emin).labelled_by(name.id);
            end_field(ui, &mut self.range.emax, emax).on_hover_text("highest energy");
        });

        ui.separator();
        ui.strong("Standards");
        let target = self.target.at(groups);
        if normalized_checkboxes(ui, groups, &mut self.components, target) {
            self.dirty = true;
        }

        ui.checkbox(&mut self.bounded, "Weights between 0 and 1")
            .on_hover_text(
                "On by default, as in Athena, except that Athena leaves the last \
                 standard's weight, 1 minus the others, free to be negative. The weights \
                 sum to 1 either way. A weight \
                 on 0 or 1 is on its bound and has no ± of its own; the ± of the others \
                 is that of weights free to pass it.",
            );

        ui.separator();
        let ncomp = self.selected_components(groups).len();
        let can_run = self.target.at(groups).is_some() && ncomp >= 2;
        if ui
            .add_enabled(can_run, egui::Button::new("Run LCF"))
            .clicked()
        {
            self.run(groups);
        }
        when_some(ui, (!can_run).then_some(()), |ui, ()| {
            ui.weak("Pick a target and ≥2 standards.")
        });
        let nstd = self.standards(groups, None).len();
        let (emin, emax) = self.range.ends();
        let can_series = !checked.is_empty() && nstd >= 2 && emin < emax;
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
        when_some(ui, (!can_series).then_some(()), |ui, ()| {
            ui.weak("For a series, check groups in the list, pick ≥2 standards and set the E range (picking a target sets it).")
        });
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
        if let Some(e) = self.failure(groups) {
            ui.colored_label(RED, e);
        }
    }

    /// The fit range of the target as it is now. When it was just `picked`,
    /// what was fitted before does not describe what is shown.
    fn reseed(&mut self, groups: &Groups, picked: bool) {
        self.range = self.seeded_range(groups, self.target, picked);
        if picked {
            self.result.clear();
            self.failed = Said::default();
            self.dirty = true;
        }
    }

    /// The E range [`reseed`](Self::reseed) leaves for `target`: its default,
    /// without the ends set when it was just `picked`. A target with no array
    /// leaves the range as it is.
    fn seeded_range(&self, groups: &Groups, target: Pick, picked: bool) -> ERange {
        let default = target
            .get(groups)
            .and_then(|g| default_range(g, self.use_flat, LCF_RANGE));
        match default {
            None => self.range,
            Some(default) if picked => ERange {
                default,
                ..ERange::default()
            },
            Some(default) => ERange {
                default,
                ..self.range
            },
        }
    }

    /// The form of a fit as the controls are now.
    fn form(&self) -> LcfForm {
        LcfForm {
            use_flat: self.use_flat,
            range: self.range.ends(),
            bounded: self.bounded,
        }
    }

    /// What a fit of the target with the standards `comps` uses, as the
    /// controls are now.
    fn settings(&self, groups: &Groups, comps: &[usize]) -> LcfSettings {
        LcfSettings {
            target: self.target.at(groups).map(|i| groups.input(i)),
            standards: groups.inputs(comps),
            form: self.form(),
        }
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
        self.target = target;
        self.reseed(groups, a.target.is_some());
        if let Some(flat) = use_flat {
            self.use_flat = flat;
            self.dirty = true;
        }
        self.range.emin = emin.or(self.range.emin);
        self.range.emax = emax.or(self.range.emax);
        self.dirty |= standards != self.components;
        self.components = standards;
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
            let series = self.series.get(groups);
            if series.is_none_or(|(s, _)| s.fitted() == 0) {
                return Err(format!("no group was fitted\n{text}"));
            }
            return Ok(text);
        }
        if a.run.unwrap_or(true) {
            self.run(groups);
            if let Some(e) = self.failure(groups) {
                return Err(e.clone());
            }
        }
        let comps = self.selected_components(groups);
        let now = self.settings(groups, &comps);
        let mut out = vec![now.to_string()];
        if let Some((LcfResult { settings, fit }, since)) = self.result.get(groups) {
            if *settings != now {
                out.push(format!("not run; the last fit, with {settings}:"));
            }
            out.extend(since.mark());
            out.extend(fit.shared.cut());
            for (k, standard) in settings.standards.iter().enumerate() {
                out.push(format!("  {} {}", standard.label, fit.weight_text(k)));
            }
            out.push(format!(
                "sum {}, R-factor {}, reduced χ² {}",
                statistic(fit.total, 4),
                statistic(fit.rfactor, 6),
                statistic(fit.redchi, 6)
            ));
        } else {
            out.push("no fit".to_owned());
        }
        let used = self.target.at(groups).into_iter().chain(comps);
        out.extend(e0_lines(used.map(|i| &groups[i])));
        Ok(out.join("\n"))
    }

    /// Every argument of an `lcf` call checked, and what its run needs, the
    /// window left as it is: the target, the array and the standards.
    fn check_mcp(
        &self,
        groups: &Groups,
        checked: &[usize],
        a: &crate::mcp::LcfArgs,
    ) -> Result<LcfCall, String> {
        let series = a.series == Some(true);
        let runs = !series && a.run.unwrap_or(true);
        let target = pick_or_kept(groups, &a.target, self.target, runs, normalized, NORMALIZED)?;
        let use_flat = a.array.as_deref().map(parse_array).transpose()?;
        let kept = &self.components;
        let reads = runs || series;
        let standards = marks_or_kept(groups, &a.standards, kept, reads, normalized, NORMALIZED)?;
        let emin = free(&a.emin, ANY_ENERGY);
        let emax = free(&a.emax, ANY_ENERGY);
        if a.save.is_some() && !series {
            return Err("save writes the series table: give series true".to_owned());
        }
        if let Some(p) = &a.save {
            p.check_save()?;
        }
        if series {
            if checked.is_empty() || standards.places(groups).len() < 2 {
                return Err("Check groups to fit and pick ≥2 standards.".to_owned());
            }
            if !checked.iter().any(|&i| normalized(&groups[i])) {
                return Err(format!("no checked group has {NORMALIZED}"));
            }
            let (lo, hi) = self.seeded_range(groups, target, a.target.is_some()).ends();
            if emin.unwrap_or(lo) >= emax.unwrap_or(hi) {
                return Err("Set the E range, emin below emax.".to_owned());
            }
        } else if runs {
            let at = target.at(groups);
            let standards = standards.places(groups).into_iter();
            if at.is_none() || standards.filter(|&i| Some(i) != at).count() < 2 {
                return Err("Pick a target and ≥2 standards.".to_owned());
            }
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
    fn selected_components(&self, groups: &Groups) -> Vec<usize> {
        self.standards(groups, self.target.at(groups))
    }

    /// The checked standards, but `except`.
    fn standards(&self, groups: &Groups, except: Option<usize>) -> Vec<usize> {
        let mut standards = self.components.places(groups);
        standards.retain(|&i| Some(i) != except);
        standards
    }

    /// Fit group `ti` with the standards `comps` over the E range.
    fn fit(&self, groups: &[XasGroup], ti: usize, comps: &[usize]) -> Result<LcfFit, String> {
        let of = |g| array_xy(g, self.use_flat).map(|xy| (&*g.label, xy));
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
        let (shared, _) = Shared::new(&spectra, self.range.ends())?;
        let params = LincomboParams {
            sum_to_one: true,
            bounded: self.bounded,
        };
        let rows = shared.rows();
        let lc = lincombo_fit(&rows[0], &rows[1..], &params).map_err(|e| shared.failed(e))?;
        Ok(LcfFit {
            shared,
            yfit: lc.yfit,
            weights: lc.weights,
            stderr: lc.stderr,
            on_bound: lc.on_bound,
            total: lc.total,
            rfactor: lc.rfactor,
            redchi: lc.redchi,
        })
    }

    /// The controls a fit of the target is run with now.
    fn now(&self) -> LcfRun {
        LcfRun {
            target: self.target,
            standards: self.components.clone(),
            form: self.form(),
        }
    }

    /// Why the last fit of the target failed, while its settings are still set.
    fn failure(&self, groups: &Groups) -> Option<&String> {
        self.failed.get(&self.now())?.get(groups)
    }

    fn run(&mut self, groups: &Groups) {
        self.failed = Said::default();
        self.result.clear();
        self.dirty = true;
        let Some(ti) = self.target.at(groups) else {
            return;
        };
        let comps = self.selected_components(groups);
        let of = groups.stamps(std::iter::once(ti).chain(comps.iter().copied()));
        match self.fit(groups, ti, &comps) {
            Ok(fit) => {
                let settings = self.settings(groups, &comps);
                self.result = Kept::new(LcfResult { settings, fit });
                self.view = LcfView::Fit;
            }
            Err(e) => self.failed = Said::new(self.now(), Held::new(e, of)),
        }
    }

    /// Fit each of the `checked` groups with every checked standard, as
    /// Athena's sequence does: a standard checked for the series is fit too.
    fn run_series(&mut self, groups: &Groups, checked: &[usize]) {
        self.failed = Said::default();
        self.saved = None;
        let comps = self.standards(groups, None);
        let of = comps.iter().chain(checked).copied();
        let rows = checked.iter().map(|&i| SeriesRow {
            group: groups.input(i),
            fit: self.fit(groups, i, &comps),
        });
        let series = LcfSeries {
            form: self.form(),
            standards: groups.inputs(&comps),
            rows: rows.collect(),
            e0_notes: e0_notes(groups, of),
        };
        self.series = Kept::new(series);
        self.view = LcfView::Series;
        self.dirty = true;
    }

    /// The series as tab-separated columns: each standard's weight and
    /// uncertainty (`NaN` where there is none), the sum, the R-factor,
    /// reduced χ² and the E range used; a group that could not be fit is a
    /// comment, and so is what made a fit's range narrower than asked. `row`
    /// is the graph's x, `index` the group's in the session now.
    fn series_text(&self, groups: &Groups) -> String {
        let Some((s, since)) = self.series.get(groups) else {
            return String::new();
        };
        let mut t = format!(
            "# LCF series: each group fit alone with the same standards; an error is NaN \
             where the weight is on 0 or 1, or the fit gives none\n# {}\n",
            s.form
        );
        if let Some(mark) = since.mark() {
            let _ = writeln!(t, "# {mark}");
        }
        t.push_str("# row\tindex\tgroup");
        for standard in &s.standards {
            let name = one_line(&standard.label);
            let _ = write!(t, "\t{name}\t{name}_error");
        }
        t.push_str("\tsum\trfactor\tredchi\temin\temax\n");
        for (row, SeriesRow { group, fit }) in s.rows.iter().enumerate() {
            let index = groups.place_of(group).map(|i| i.to_string());
            let index = index.unwrap_or_default();
            let label = &group.label;
            match fit {
                Ok(r) => {
                    let _ = write!(t, "{row}\t{index}\t{}", one_line(label));
                    for (k, w) in r.weights.iter().enumerate() {
                        let (w, err) = match r.stderr[k] {
                            Some(e) => value_and_error(*w, e, 6),
                            None => (bare_weight(*w, 6), "NaN".to_owned()),
                        };
                        let _ = write!(t, "\t{w}\t{err}");
                    }
                    let (lo, hi) = r.shared.range();
                    let _ = writeln!(
                        t,
                        "\t{}\t{:.6e}\t{:.6e}\t{lo:?}\t{hi:?}",
                        statistic(r.total, 6),
                        r.rfactor,
                        r.redchi
                    );
                    if let Some(cut) = r.shared.cut() {
                        let cut = one_line(&format!("{label}: {cut}"));
                        let _ = writeln!(t, "# {row}\t{index}\t{cut}");
                    }
                }
                Err(e) => {
                    let why = one_line(&format!("{label}: {e}"));
                    let _ = writeln!(t, "# {row}\t{index}\t{why}");
                }
            }
        }
        for note in &s.e0_notes {
            let _ = writeln!(t, "# {}", one_line(&note.line));
        }
        t
    }

    fn save_series(&self, groups: &Groups, path: &Path) -> Result<String, String> {
        let series = self
            .series
            .get(groups)
            .map(|(s, since)| (s.fitted(), s, since));
        let Some((n, s, since)) = series.filter(|(n, ..)| *n > 0) else {
            return Err("no group was fitted: nothing to save".to_owned());
        };
        let failed = match s.rows.len() - n {
            0 => String::new(),
            k => format!(", {k} group(s) could not be fit"),
        };
        let mark = since.tail();
        crate::outputs::write_named(path, &self.series_text(groups))
            .map(|()| format!("Saved {n} fit(s) to {}{failed}{mark}", path.display()))
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    fn rebuild_plot(&mut self, groups: &Groups) {
        self.plot.clear();
        self.plot.set_graph_title("LCF");
        if self.view == LcfView::Series
            && let Some((s, since)) = self.series.get(groups)
        {
            self.plot.set_graph_title(since.titled("LCF"));
            self.plot.set_graph_x_label("group, in list order");
            self.plot.set_graph_y_label("weight", YAxis::Left);
            for (k, standard) in s.standards.iter().enumerate() {
                let (mut x, mut y, mut e) = (Vec::new(), Vec::new(), Vec::new());
                for (i, row) in s.rows.iter().enumerate() {
                    if let Ok(r) = &row.fit {
                        x.push(i as f64);
                        y.push(r.weights[k]);
                        e.push(r.stderr[k].unwrap_or(0.0));
                    }
                }
                let errors = e.iter().any(|&v| v > 0.0).then_some(e.as_slice());
                let color = PALETTE[k % PALETTE.len()];
                self.plot
                    .add_points_with_errors(&x, &y, errors, color, standard.label.clone());
            }
            return;
        }
        self.plot.set_graph_x_label("Energy (eV)");

        // After a fit: the data on the common grid, the fitted combination, and
        // the residual.
        if let Some((LcfResult { settings, fit }, since)) = self.result.get(groups) {
            self.plot.set_graph_title(since.titled("LCF"));
            let array = array_name(settings.form.use_flat);
            self.plot.set_graph_y_label(array, YAxis::Left);
            let (grid, target) = (fit.shared.grid(), &fit.shared.rows()[0]);
            self.plot.add_curve_with_legend(grid, target, BLUE, "data");
            self.plot.add_curve_with_legend(grid, &fit.yfit, RED, "fit");
            let resid: Vec<f64> = target.iter().zip(&fit.yfit).map(|(d, f)| d - f).collect();
            self.plot
                .add_curve_with_legend(grid, &resid, GREEN, "residual");
            return;
        }

        // No fit yet: show the picked target and the selected standards on their
        // native grids so the data is visible while the fit is being set up (the
        // plot is never blank, even with a single loaded group).
        self.plot
            .set_graph_y_label(array_name(self.use_flat), YAxis::Left);
        let target = self.target.get(groups);
        if let Some((e, a)) = target.and_then(|g| array_xy(g, self.use_flat)) {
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
            && let Some((s, since)) = self.series.get(groups)
        {
            show_mark(ui, &since);
            series_table(ui, s);
            let shown = self.selected_components(groups);
            let shown = |i| shown.contains(&i) || Some(i) == self.target.at(groups);
            show_kept_e0_notes(ui, groups, &s.e0_notes, shown);
            return;
        }
        ui.strong("Weights");
        let Some((LcfResult { settings, fit }, since)) = self.result.get(groups) else {
            ui.weak("Run a fit to see weights.");
            return;
        };
        show_mark(ui, &since);
        ui.weak(settings.to_string());
        if let Some(cut) = fit.shared.cut() {
            ui.colored_label(ORANGE, cut);
        }
        egui::Grid::new("lcf_weights").striped(true).show(ui, |ui| {
            for (k, standard) in settings.standards.iter().enumerate() {
                ui.label(&standard.label);
                ui.monospace(fit.weight_text(k));
                ui.end_row();
            }
            ui.strong("sum");
            ui.monospace(statistic(fit.total, 4));
            ui.end_row();
            ui.label("R-factor");
            ui.monospace(statistic(fit.rfactor, 6));
            ui.end_row();
            ui.label("reduced χ²");
            ui.monospace(statistic(fit.redchi, 6));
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
            ui.weak(s.form.to_string());
            egui::Grid::new("lcf_series").striped(true).show(ui, |ui| {
                ui.strong("#");
                ui.strong("group");
                for standard in &s.standards {
                    ui.strong(&standard.label);
                }
                for h in ["sum", "R-factor", "reduced χ²", "E range used"] {
                    ui.strong(h);
                }
                ui.end_row();
                for (i, SeriesRow { group, fit }) in s.rows.iter().enumerate() {
                    ui.label(i.to_string());
                    ui.label(&group.label);
                    match fit {
                        Ok(r) => {
                            for k in 0..r.weights.len() {
                                ui.monospace(r.weight_text(k));
                            }
                            ui.monospace(statistic(r.total, 4));
                            ui.monospace(statistic(r.rfactor, 6));
                            ui.monospace(statistic(r.redchi, 6));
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

/// What a training is made of and with.
#[derive(Clone)]
struct PcaSettings {
    training: Vec<Input>,
    /// The checked spectra that lack the array.
    left_out: Vec<Input>,
    use_flat: bool,
    range: (f64, f64),
}

impl PcaSettings {
    /// Whether a training with `other` gives the same model.
    fn trains_as(&self, other: &Self) -> bool {
        let of = |s: &Self| (s.use_flat, s.range);
        self.training == other.training && of(self) == of(other)
    }
}

impl std::fmt::Display for PcaSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (emin, emax) = self.range;
        write!(
            f,
            "training {}, array {}, E range [{emin:?}, {emax:?}] eV{}",
            names(&self.training),
            array_name(self.use_flat),
            lacking(&self.left_out, self.use_flat)
        )
    }
}

/// A trained PCA model with the spectra it was trained on.
#[derive(Clone)]
struct PcaTrained {
    settings: PcaSettings,
    /// Whose grid an unknown is put on.
    shared: Shared,
    model: PcaModel,
}

impl Computed for PcaTrained {
    fn used(&self) -> Vec<&Input> {
        self.settings.training.iter().collect()
    }

    fn skipped(&self) -> Vec<&Input> {
        self.settings.left_out.iter().collect()
    }
}

/// A PCA reconstruction of one unknown.
#[derive(Clone)]
struct PcaReco {
    /// Those of the model.
    trained_on: Vec<Input>,
    /// Those the model left out.
    left_out: Vec<Input>,
    unknown: Input,
    /// The components it is built of.
    ncomps: usize,
    /// The model's mean and the unknown.
    shared: Shared,
    fit: PcaFit,
}

impl Computed for PcaReco {
    fn used(&self) -> Vec<&Input> {
        self.trained_on.iter().chain([&self.unknown]).collect()
    }

    fn skipped(&self) -> Vec<&Input> {
        self.left_out.iter().collect()
    }
}

impl PcaReco {
    /// The range used, where it was cut short, and that the search gave up.
    fn notes(&self) -> impl Iterator<Item = String> {
        self.shared.cut().into_iter().chain(self.fit.note())
    }
}

/// The controls a training or the fit of an unknown that failed was run with.
#[derive(PartialEq)]
struct PcaRun {
    training: Marks,
    use_flat: bool,
    range: (f64, f64),
    ncomps: usize,
    unknown: Pick,
}

/// The principal-component-analysis window.
pub struct PcaWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    training: Marks,
    use_flat: bool,
    /// The ends of the E range that were set; [`range`](Self::range) has the
    /// others.
    emin: Option<f64>,
    emax: Option<f64>,
    ncomps: usize,
    target: Pick,
    trained: Kept<PcaTrained>,
    reco: Kept<PcaReco>,
    /// Why the last training or fit gave none.
    failed: Said<PcaRun, Held<String>>,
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

impl Work for PcaWindow {
    fn work(&self, groups: &Groups) -> Vec<Made> {
        let trained = self.trained.get(groups);
        let trained = trained.map(|(t, _)| Made::OfGroups("the PCA", t.settings.training.len()));
        let reco = self.reco.get(groups);
        let reco = reco.map(|_| Made::One("the PCA reconstruction"));
        trained.into_iter().chain(reco).collect()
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
            training: Marks::default(),
            use_flat: true,
            emin: None,
            emax: None,
            ncomps: 2,
            target: Pick::default(),
            trained: Kept::default(),
            reco: Kept::default(),
            failed: Said::default(),
            dirty: true,
            drawn: 0,
        }
    }

    /// Render the window over `groups`.
    pub fn show(&mut self, ctx: &egui::Context, groups: &Groups) {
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
                        crate::window::panel_scroll(ui).show(ui, |ui| self.controls(ui, groups));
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
        if normalized_checkboxes(ui, groups, &mut self.training, None) {
            self.dirty = true;
        }

        ui.separator();
        let ntrain = self.training.places(groups).len();
        if ui
            .add_enabled(ntrain >= 2, egui::Button::new("Train"))
            .clicked()
        {
            self.train(groups);
        }
        when_some(ui, (ntrain < 2).then_some(()), |ui, ()| {
            ui.weak("Select ≥2 training spectra.")
        });

        let most = self.model(groups).map(|t| fittable(&t.model));
        if let Ok(most) = most {
            ui.add(crate::widgets::slider(&mut self.ncomps, 1..=most).text("components"));
            self.target
                .combo_about(ui, "Unknown", groups, |g| g.norm.is_some(), None);
            let unknown = self.target.at(groups);
            let untold = unknown.filter(|&i| !self.training.has(groups, i));
            show_e0_notes(ui, "unknown", groups, untold, AlignWith::Mu);
            let picked = unknown.is_some();
            if ui
                .add_enabled(picked, egui::Button::new("Fit unknown"))
                .clicked()
            {
                self.fit_unknown(groups);
            }
        } else if self.trained.get(groups).is_some() {
            ui.weak("The training set changed: train again to fit an unknown.");
        }
        if let Some(e) = self.failure(groups) {
            ui.colored_label(RED, e);
        }
    }

    /// The model to fit an unknown with: one of the training set as it is now.
    fn model(&self, groups: &Groups) -> Result<&PcaTrained, String> {
        let (trained, since) = self.trained.get(groups).ok_or("Train first")?;
        match since.mark() {
            None => Ok(trained),
            Some(mark) => Err(format!("Train again ({mark})")),
        }
    }

    /// The E range. An end that was not set is the default of the first
    /// training spectrum, as in Athena, or before one is checked that of the
    /// first group.
    fn range(&self, groups: &Groups) -> (f64, f64) {
        let (lo, hi) = self
            .training
            .places(groups)
            .into_iter()
            .chain(0..groups.len())
            .find_map(|i| default_range(groups.get(i)?, self.use_flat, PCA_RANGE))
            .unwrap_or_default();
        (self.emin.unwrap_or(lo), self.emax.unwrap_or(hi))
    }

    /// Every argument of a `pca` call checked, and what its action needs,
    /// the window left as it is: the training set, the array, the unknown
    /// and the action.
    fn check_mcp(&self, groups: &Groups, a: &crate::mcp::PcaArgs) -> Result<PcaCall, String> {
        // A training leaves out those that lost the array, and says so.
        let kept = &self.training;
        let training = marks_or_kept(groups, &a.training, kept, false, normalized, NORMALIZED)?;
        let use_flat = a.array.as_deref().map(parse_array).transpose()?;
        let action = match a.action.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None => None,
            Some("train") => Some(PcaAction::Train),
            Some("fit") => Some(PcaAction::Fit),
            Some(other) => return Err(format!("unknown action {other:?}; train or fit")),
        };
        let fits = matches!(action, Some(PcaAction::Fit));
        let target = pick_or_kept(
            groups,
            &a.unknown,
            self.target,
            fits,
            normalized,
            NORMALIZED,
        )?;
        // The slider offers the components of the model trained, which a
        // training sets afresh.
        let ncomps = if let Some(n) = &a.ncomps {
            let picks = |e| format!("{e}: ncomps picks among the trained components.");
            let t = self.model(groups).map_err(picks)?;
            if matches!(action, Some(PcaAction::Train)) {
                return Err("a training sets ncomps: give it in a later call".to_owned());
            }
            let maxc = fittable(&t.model).max(1);
            Some(Limit::new("ncomps", 1..=maxc).check(n)?)
        } else {
            None
        };
        let flat = use_flat.unwrap_or(self.use_flat);
        let (used, left_out) = training_set(groups, &training, flat);
        match action {
            Some(PcaAction::Train) if used.len() < 2 => {
                let left_out = lacking(&left_out, flat);
                return Err(format!("Select ≥2 training spectra{left_out}."));
            }
            Some(PcaAction::Fit) => {
                self.model(groups).map_err(|e| e + ".")?;
                target.at(groups).ok_or("Pick an unknown.")?;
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
        self.dirty |= training != self.training;
        self.training = training;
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
            if let Some(e) = self.failure(groups) {
                return Err(e.clone());
            }
        }
        let now = self.settings(groups);
        let mut out = vec![now.to_string()];
        match self.trained.get(groups) {
            None => out.push("not trained".to_owned()),
            Some((t, since)) => {
                if !t.settings.trains_as(&now) {
                    out.push(format!(
                        "not trained; the last training, with {}:",
                        t.settings
                    ));
                }
                out.extend(since.mark());
                out.extend(t.shared.cut());
                out.push(format!(
                    "suggested significant components: {}; components {}",
                    t.model.nsig, self.ncomps
                ));
                for (i, v) in t.model.variances.iter().take(8).enumerate() {
                    out.push(format!(
                        "  PC{} variance {} IND {:.4e}",
                        i + 1,
                        statistic(*v, 5),
                        t.model.ind.get(i).copied().unwrap_or(0.0)
                    ));
                }
            }
        }
        if let Some((r, since)) = self.reco.get(groups) {
            let n = r.fit.ydat.len();
            let rms = (r
                .fit
                .ydat
                .iter()
                .zip(&r.fit.yfit)
                .map(|(d, f)| (d - f) * (d - f))
                .sum::<f64>()
                / n.max(1) as f64)
                .sqrt();
            out.push(format!(
                "reconstruction of {} from {} component(s): {n} points, rms residual {}",
                r.unknown.label,
                r.ncomps,
                statistic(rms, 5)
            ));
            out.extend(since.mark());
            out.extend(r.notes());
        }
        let used = self.training.places(groups).into_iter();
        let used = used.chain(self.target.at(groups));
        out.extend(e0_lines(used.map(|i| &groups[i])));
        Ok(out.join("\n"))
    }

    /// What a training uses, as the controls are now.
    fn settings(&self, groups: &Groups) -> PcaSettings {
        let (used, left_out) = training_set(groups, &self.training, self.use_flat);
        PcaSettings {
            training: groups.inputs(&used),
            left_out,
            use_flat: self.use_flat,
            range: self.range(groups),
        }
    }

    /// The controls a training or a fit is run with now.
    fn now(&self, groups: &Groups) -> PcaRun {
        PcaRun {
            training: self.training.clone(),
            use_flat: self.use_flat,
            range: self.range(groups),
            ncomps: self.ncomps,
            unknown: self.target,
        }
    }

    /// Why the last training or fit failed, while its settings are still set.
    fn failure(&self, groups: &Groups) -> Option<&String> {
        self.failed.get(&self.now(groups))?.get(groups)
    }

    fn train(&mut self, groups: &Groups) {
        self.failed = Said::default();
        self.trained.clear();
        self.reco.clear();
        self.dirty = true;
        let (used, left_out) = training_set(groups, &self.training, self.use_flat);
        // A group checked but without the array is why a training fails too.
        let checked = groups.stamps(self.training.places(groups));
        let curves: Vec<_> = used
            .iter()
            .filter_map(|&i| Some((&*groups[i].label, array_xy(&groups[i], self.use_flat)?)))
            .collect();
        let spectra: Vec<Spectrum> = curves
            .iter()
            .map(|(name, (e, y))| Spectrum { name, e, y })
            .collect();
        let trained = Shared::new(&spectra, self.range(groups))
            .and_then(|(s, _)| Ok((pca_train(s.rows()).map_err(|e| s.failed(e))?, s)));
        let (model, shared) = match trained {
            Ok(m) => m,
            Err(e) => {
                let why = Held::new(e + &lacking(&left_out, self.use_flat), checked);
                self.failed = Said::new(self.now(groups), why);
                return;
            }
        };
        self.ncomps = model.nsig.max(1).min(fittable(&model));
        let trained = PcaTrained {
            settings: self.settings(groups),
            shared,
            model,
        };
        self.trained = Kept::new(trained);
    }

    fn fit_unknown(&mut self, groups: &Groups) {
        self.failed = Said::default();
        self.reco.clear();
        self.dirty = true;
        let Ok(t) = self.model(groups) else {
            return;
        };
        let Some(ti) = self.target.at(groups) else {
            return;
        };
        let training = &t.settings.training;
        let training_at = training.iter().filter_map(|g| groups.place_of(g));
        let of = groups.stamps(training_at.chain([ti]));
        let Some((e, a)) = array_xy(&groups[ti], t.settings.use_flat) else {
            let e = "unknown not normalized".to_owned();
            self.failed = Said::new(self.now(groups), Held::new(e, of));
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
        let measured = (grid[0], grid[grid.len() - 1]);
        let fitted = Shared::new(&spectra, measured).and_then(|(s, of_grid)| {
            let trim = |y: &Vec<f64>| y[of_grid.clone()].to_vec();
            let model = PcaModel {
                mean: trim(&t.model.mean),
                components: t.model.components.iter().map(trim).collect(),
                ..t.model.clone()
            };
            let fit = pca_fit(&s.rows()[1], &model, self.ncomps, true);
            Ok((fit.map_err(|e| s.failed(e))?, s))
        });
        let (fit, shared) = match fitted {
            Ok(f) => f,
            Err(e) => {
                self.failed = Said::new(self.now(groups), Held::new(e, of));
                return;
            }
        };
        let reco = PcaReco {
            trained_on: t.settings.training.clone(),
            left_out: t.settings.left_out.clone(),
            unknown: groups.input(ti),
            ncomps: self.ncomps,
            shared,
            fit,
        };
        self.reco = Kept::new(reco);
    }

    fn rebuild_plot(&mut self, groups: &Groups) {
        self.plot.clear();
        self.plot.set_graph_x_label("Energy (eV)");
        let Some((t, since)) = self.trained.get(groups) else {
            self.plot.set_graph_title("PCA");
            // Not trained yet: show the selected training spectra on their native
            // grids so the input set is visible (there is no decomposition to draw
            // until Train is pressed).
            self.plot
                .set_graph_y_label(array_name(self.use_flat), YAxis::Left);
            for (n, i) in self.training.places(groups).into_iter().enumerate() {
                if let Some((e, a)) = groups.get(i).and_then(|g| array_xy(g, self.use_flat)) {
                    let c = PALETTE[n % PALETTE.len()];
                    self.plot
                        .add_curve_with_legend(&e, &a, c, groups[i].label.clone());
                }
            }
            return;
        };
        if let Some((r, since)) = self.reco.get(groups) {
            // Unknown vs reconstruction.
            self.plot.set_graph_title(since.titled("PCA"));
            self.plot.set_graph_y_label("PCA fit", YAxis::Left);
            self.plot.add_curve_with_legend(
                r.shared.grid(),
                &r.fit.ydat,
                BLUE,
                r.unknown.label.as_str(),
            );
            self.plot.add_curve_with_legend(
                r.shared.grid(),
                &r.fit.yfit,
                RED,
                format!("reconstruction, {} component(s)", r.ncomps),
            );
        } else {
            // The mean and leading components.
            self.plot.set_graph_title(since.titled("PCA"));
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
        let Some((t, since)) = self.trained.get(groups) else {
            ui.weak("Train to see the scree statistics.");
            return;
        };
        show_mark(ui, &since);
        ui.weak(t.settings.to_string());
        if let Some(cut) = t.shared.cut() {
            ui.colored_label(ORANGE, cut);
        }
        if let Some((r, since)) = self.reco.get(groups) {
            if since.mark().is_some() {
                ui.weak(format!("reconstruction of {}:", r.unknown.label));
                show_mark(ui, &since);
            }
            for note in r.notes() {
                ui.colored_label(
                    ORANGE,
                    format!("reconstruction of {}: {note}", r.unknown.label),
                );
            }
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
                ui.monospace(statistic(t.model.variances[i], 5));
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
    target: Pick,
    use_flat: Option<bool>,
    standards: Marks,
    emin: Option<f64>,
    emax: Option<f64>,
}

/// A `pca` call checked by [`PcaWindow::check_mcp`]: the training set, the
/// array, the unknown and the action; a field left `None` keeps the window's.
struct PcaCall {
    training: Marks,
    use_flat: Option<bool>,
    target: Pick,
    action: Option<PcaAction>,
    ncomps: Option<usize>,
}

enum PcaAction {
    Train,
    Fit,
}

#[cfg(test)]
mod tests {
    use super::{LcfWindow, Marks, PcaWindow, Pick, array_xy};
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
            w.training = Marks::of(groups, 0..ntrain);
            (w.emin, w.emax) = (emin, emax);
            w.train(groups);
            assert_eq!(w.failure(groups), None);
            w.ncomps = ntrain;
            w.target = Pick::of(groups, Some(6));
            h.run();
            let ShownPca(w, groups) = h.state_mut();
            assert_eq!(w.ncomps, fittable, "{ntrain} spectra");
            w.fit_unknown(groups);
            assert_eq!(w.failure(groups), None, "{ntrain} spectra");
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
            (w.open, w.target) = (true, Pick::of(groups, Some(0)));
            w.components = Marks::of(groups, [1, 2]);
            (w.range.emin, w.range.emax) = (Some(emin), Some(emax));
            w.result.clear();
            w.run(groups);
            let got = match (w.result.get(groups), w.failure(groups)) {
                (Some((r, _)), None) => Ok(r.fit.shared.grid().len()),
                (_, e) => Err(e.map_or("", String::as_str)),
            };
            assert_eq!(got, want, "{emin} to {emax}");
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
