//! The **Difference / Log-ratio** window: Athena's difference spectrum of
//! data less a scaled standard in one form of μ(E), with the area under it
//! ([`difference`], [`spline_area`]), and its log-ratio / phase-difference
//! fit of the cumulant differences of one shell ([`log_ratio_groups`]).

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::xasdata::XasGroup;
use feffit::xasdata::batch::ReduceParams;
use feffit::xasdata::process::difference::{DiffForm, difference, spline_area};
use feffit::xasdata::process::logratio::{LogRatio, log_ratio_groups};
use feffit::xasdata::process::{How, compute_like};
use rsplot::YAxis;

use crate::group_remap::{GroupRemap, Picks};
use crate::group_tools::{GroupChange, GroupRef, group_combo, has_chi, has_mu, pick};
use crate::limit::{Limit, free};
use crate::plot::{BLUE, GREEN, ORANGE, RED};
use crate::session::{Groups, Held, Stamp};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Difference,
    LogRatio,
}

/// What the log-ratio plot shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LrView {
    Ratio,
    Phase,
}

/// Athena's area bounds about the data's E0, eV.
const AREA_RANGE: (f64, f64) = (-20.0, 30.0);
/// Athena's log-ratio fit range, Å⁻¹.
const Q_RANGE: (f64, f64) = (4.0, 12.0);

/// The current difference, on the standard's energies.
struct Diff {
    energy: Vec<f64>,
    diff: Vec<f64>,
    /// The data's E0 the area is measured about.
    e0: Option<f64>,
    area: Result<f64, String>,
}

pub struct DifferenceWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    mode: Mode,
    standard: Option<usize>,
    data: Option<usize>,
    form: DiffForm,
    multiplier: f64,
    invert: bool,
    xmin: f64,
    xmax: f64,
    diff: Held<Diff>,
    qmin: f64,
    qmax: f64,
    twopi: i32,
    view: LrView,
    lr: Held<LogRatio>,
    note: Option<String>,
    error: Held<String>,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

impl Picks for DifferenceWindow {
    fn remap_groups(&mut self, remap: GroupRemap) {
        self.standard = self.standard.and_then(|i| remap.index(i));
        self.data = self.data.and_then(|i| remap.index(i));
    }
}

impl DifferenceWindow {
    /// Build the window with its own plot (`PlotId` 11).
    pub fn new(render_state: &RenderState) -> Self {
        let mut plot = crate::plot::Plot::new(render_state, 11);
        plot.set_graph_title("Difference");
        plot.set_empty_hint("Pick a standard and data.");
        Self {
            open: false,
            plot,
            mode: Mode::Difference,
            standard: None,
            data: None,
            // Athena's normalized form, which is flattened for a group it
            // flattens, as it does by default (Demeter Diff.pm).
            form: DiffForm::Flat,
            multiplier: 1.0,
            invert: false,
            xmin: AREA_RANGE.0,
            xmax: AREA_RANGE.1,
            diff: Held::default(),
            qmin: Q_RANGE.0,
            qmax: Q_RANGE.1,
            twopi: 0,
            view: LrView::Ratio,
            lr: Held::default(),
            note: None,
            error: Held::default(),
            dirty: true,
            drawn: 0,
        }
    }

    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
    }

    /// A pick or a setting changed: what was computed no longer holds.
    fn stale(&mut self) {
        self.diff.clear();
        self.lr.clear();
        self.note = None;
        self.error.clear();
        self.dirty = true;
    }

    /// The difference shown is of the picks, settings and groups as they
    /// are: made again whenever it no longer is.
    fn ensure_difference(&mut self, groups: &Groups) {
        if self.diff.get(groups).is_none()
            && self.error.get(groups).is_none()
            && self.pair(groups).is_some()
        {
            self.compute_difference(groups);
        }
    }

    /// The groups picked, as they are now.
    fn picked(&self, groups: &Groups) -> Vec<Stamp> {
        groups.stamps(self.standard.into_iter().chain(self.data))
    }

    fn usable(&self) -> fn(&XasGroup) -> bool {
        match self.mode {
            Mode::Difference => has_mu,
            Mode::LogRatio => has_chi,
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        groups: &Groups,
        fallback: &ReduceParams,
    ) -> Vec<GroupChange> {
        let mut out = Vec::new();
        if !self.open {
            return out;
        }
        self.dirty |= groups.written_since(&mut self.drawn);
        let mut open = self.open;
        crate::window::detached_panels(
            ctx,
            "difference",
            "Difference / Log-ratio",
            &mut open,
            [880.0, 580.0],
            |ui| {
                egui::Panel::left("difference_controls")
                    .resizable(true)
                    .default_size(300.0)
                    .show(ui, |ui| {
                        crate::window::panel_scroll()
                            .show(ui, |ui| out.extend(self.controls(ui, groups, fallback)));
                    });
                crate::window::fill_with_footer(
                    ui,
                    "difference",
                    self,
                    |s, ui| s.report(ui, groups),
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
        out
    }

    fn controls(
        &mut self,
        ui: &mut egui::Ui,
        groups: &Groups,
        fallback: &ReduceParams,
    ) -> Option<GroupChange> {
        let mut changed = false;
        ui.horizontal(|ui| {
            changed |= ui
                .selectable_value(&mut self.mode, Mode::Difference, "Difference")
                .clicked();
            changed |= ui
                .selectable_value(&mut self.mode, Mode::LogRatio, "Log-ratio")
                .clicked();
        });
        ui.separator();
        let usable = self.usable();
        changed |= group_combo(ui, "Standard", groups, &mut self.standard, usable);
        changed |= group_combo(ui, "Data", groups, &mut self.data, usable);
        let mut out = None;
        match self.mode {
            Mode::Difference => {
                ui.label(if self.invert {
                    "m × standard − data, on the standard's energies."
                } else {
                    "data − m × standard, on the standard's energies."
                });
                egui::ComboBox::from_label("Form")
                    .selected_text(self.form.label())
                    .show_ui(ui, |ui| {
                        for f in DiffForm::ALL {
                            changed |= ui.selectable_value(&mut self.form, f, f.label()).clicked();
                        }
                    });
                ui.horizontal(|ui| {
                    let l = ui.label("multiplier m");
                    changed |= ui
                        .add(crate::widgets::number(&mut self.multiplier).speed(0.01))
                        .labelled_by(l.id)
                        .changed();
                });
                changed |= ui.checkbox(&mut self.invert, "invert").changed();
                ui.label("Area from E₀ of the data (eV):");
                ui.horizontal(|ui| {
                    changed |= ui
                        .add(
                            crate::widgets::number(&mut self.xmin)
                                .speed(0.5)
                                .prefix("min "),
                        )
                        .changed();
                    changed |= ui
                        .add(
                            crate::widgets::number(&mut self.xmax)
                                .speed(0.5)
                                .prefix("max "),
                        )
                        .changed();
                });
                if changed {
                    self.stale();
                }
                self.ensure_difference(groups);
                ui.separator();
                if ui
                    .add_enabled(
                        self.diff.get(groups).is_some(),
                        egui::Button::new("Make group"),
                    )
                    .on_hover_text(
                        "Add the difference as a group with the data's settings: \
                         from μ(E), μ(E) normalized again; else XANES normalized already",
                    )
                    .clicked()
                {
                    out = self.make_group(groups, fallback).ok();
                }
            }
            Mode::LogRatio => {
                ui.label("Cumulant differences of one shell, from χ(q) back-transformed with the standard's settings.");
                ui.horizontal(|ui| {
                    changed |= ui
                        .add(
                            crate::widgets::number(&mut self.qmin)
                                .speed(0.05)
                                .prefix("q min "),
                        )
                        .changed();
                    changed |= ui
                        .add(
                            crate::widgets::number(&mut self.qmax)
                                .speed(0.05)
                                .prefix("q max "),
                        )
                        .changed();
                });
                ui.horizontal(|ui| {
                    let l = ui.label("2π jumps");
                    changed |= ui
                        .add(crate::widgets::bounded(&mut self.twopi, TWOPI.range))
                        .labelled_by(l.id)
                        .changed();
                });
                if changed {
                    self.stale();
                }
                let can = self.standard.is_some() && self.data.is_some();
                if ui.add_enabled(can, egui::Button::new("Fit")).clicked() {
                    self.fit_log_ratio(groups, fallback);
                }
                ui.horizontal(|ui| {
                    ui.label("Show:");
                    self.dirty |= ui
                        .selectable_value(&mut self.view, LrView::Ratio, "ln ratio")
                        .clicked();
                    self.dirty |= ui
                        .selectable_value(&mut self.view, LrView::Phase, "phase")
                        .clicked();
                });
            }
        }
        if let Some(e) = self.error.get(groups) {
            ui.colored_label(RED, e);
        }
        if let Some(n) = &self.note {
            ui.label(n);
        }
        out
    }

    fn pair<'g>(&self, groups: &'g [XasGroup]) -> Option<(&'g XasGroup, &'g XasGroup)> {
        let s = self.standard.and_then(|i| groups.get(i))?;
        let d = self.data.and_then(|i| groups.get(i))?;
        Some((s, d))
    }

    fn compute_difference(&mut self, groups: &Groups) {
        self.stale();
        let Some((s, d)) = self.pair(groups) else {
            return;
        };
        match difference(s, d, self.form, self.multiplier, self.invert) {
            Ok(diff) => {
                let e0 = d
                    .e0_or_find()
                    .map_err(|e| format!("no E0 to measure about: {e}"));
                let (energy, diff): (Vec<f64>, Vec<f64>) = s
                    .energy
                    .iter()
                    .zip(&diff)
                    .filter(|(_, v)| v.is_finite())
                    .map(|(e, v)| (*e, *v))
                    .unzip();
                let area = e0.clone().and_then(|e0| {
                    spline_area(&energy, &diff, e0 + self.xmin, e0 + self.xmax)
                        .map_err(|e| e.to_string())
                });
                let diff = Diff {
                    energy,
                    diff,
                    e0: e0.ok(),
                    area,
                };
                self.diff = Held::new(diff, self.picked(groups));
            }
            Err(e) => self.error = Held::new(e.to_string(), self.picked(groups)),
        }
    }

    /// The difference as a new group computed with the data's settings and
    /// E0, as Athena makes one: a difference of μ(E) is μ(E), any other form
    /// XANES normalized already. Why it was not made shows in the window.
    fn make_group(
        &mut self,
        groups: &Groups,
        fallback: &ReduceParams,
    ) -> Result<GroupChange, String> {
        let made = self.made_group(groups, fallback);
        if let Err(e) = &made {
            self.error = Held::new(e.clone(), self.picked(groups));
        }
        made
    }

    fn made_group(
        &mut self,
        groups: &Groups,
        fallback: &ReduceParams,
    ) -> Result<GroupChange, String> {
        let (s, d) = self.pair(groups).ok_or("pick a standard and data")?;
        let diff = self
            .diff
            .get(groups)
            .ok_or("no difference to make a group of")?;
        // Diff.pm names an inverted difference standard first.
        let (first, second) = if self.invert { (s, d) } else { (d, s) };
        let label =
            crate::plot::unique_label(format!("diff {} - {}", first.label, second.label), |l| {
                groups.iter().any(|g| g.label == l)
            });
        let how = How::Difference(self.form);
        let mut g = XasGroup::made(d, &[s], how, label, diff.energy.clone(), diff.diff.clone());
        compute_like(&mut g, d, how, fallback).map_err(|e| format!("{}: {e}", g.label))?;
        self.note = Some(format!("made {:?}", g.label));
        Ok(GroupChange::Add(g))
    }

    fn fit_log_ratio(&mut self, groups: &Groups, fallback: &ReduceParams) {
        self.stale();
        let Some((s, d)) = self.pair(groups) else {
            return;
        };
        let p = s.settings(fallback);
        match log_ratio_groups(s, d, &p.ft, &p.xftr, self.qmin, self.qmax, self.twopi) {
            Ok(lr) => self.lr = Held::new(lr, self.picked(groups)),
            Err(e) => self.error = Held::new(e.to_string(), self.picked(groups)),
        }
    }

    fn rebuild_plot(&mut self, groups: &Groups) {
        self.plot.clear();
        self.plot.set_x_markers(&[], RED);
        match self.mode {
            Mode::Difference => {
                self.plot.set_graph_title("Difference");
                self.plot.set_graph_x_label("Energy (eV)");
                self.plot.set_graph_y_label(self.form.label(), YAxis::Left);
                let Some((s, d)) = self.pair(groups) else {
                    return;
                };
                for (g, color) in [(s, BLUE), (d, ORANGE)] {
                    if let Ok(y) = self.form.of(g) {
                        self.plot
                            .add_curve_with_legend(&g.energy, &y, color, g.label.clone());
                    }
                }
                if let Some(diff) = self.diff.get(groups) {
                    self.plot
                        .add_emphasized_curve(&diff.energy, &diff.diff, GREEN, "difference");
                    if let Some(e0) = diff.e0 {
                        self.plot
                            .set_x_markers(&[e0 + self.xmin, e0 + self.xmax], RED);
                    }
                }
            }
            Mode::LogRatio => {
                self.plot.set_graph_title("Log-ratio");
                self.plot.set_graph_x_label("q (Å⁻¹)");
                let Some(lr) = self.lr.get(groups) else {
                    return;
                };
                let (y, fit, name) = match self.view {
                    LrView::Ratio => (&lr.ratio, &lr.even, "ln(|χd|/|χs|)"),
                    LrView::Phase => (&lr.phase, &lr.odd, "φd − φs"),
                };
                self.plot.set_graph_y_label(name, YAxis::Left);
                self.plot.add_curve_with_legend(&lr.q, y, BLUE, name);
                let (fq, fy): (Vec<f64>, Vec<f64>) =
                    lr.q.iter()
                        .zip(fit)
                        .filter(|(q, _)| (self.qmin..=self.qmax).contains(*q))
                        .unzip();
                self.plot.add_curve_with_legend(&fq, &fy, ORANGE, "fit");
                self.plot.set_x_markers(&[self.qmin, self.qmax], RED);
            }
        }
    }

    fn report(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        match self.mode {
            Mode::Difference => {
                ui.strong("Area");
                match self.diff.get(groups).map(|d| &d.area) {
                    Some(Ok(a)) => {
                        ui.monospace(format!("{a:.6}"));
                    }
                    Some(Err(e)) => {
                        ui.colored_label(RED, e);
                    }
                    None => {
                        ui.weak("The area under the difference between the red lines.");
                    }
                }
            }
            Mode::LogRatio => {
                ui.strong("Cumulant differences");
                let Some(lr) = self.lr.get(groups) else {
                    ui.weak("Fit reports Δ of the cumulants, data less standard.");
                    return;
                };
                egui::Grid::new("lr_cumulants")
                    .striped(true)
                    .show(ui, |ui| {
                        for (i, name) in CUMULANTS.iter().enumerate() {
                            ui.label(*name);
                            ui.monospace(format!("{:.6}", lr.cumulants[i]));
                            ui.monospace(
                                lr.errors[i].map_or("—".to_owned(), |e| format!("± {e:.6}")),
                            );
                            ui.end_row();
                        }
                    });
            }
        }
    }

    /// MCP `difference`: in mode "difference", the picks and the settings,
    /// then the area and (with `make_group`) the new group; in mode
    /// "log_ratio", the picks and the q range, then the fit.
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        fallback: &ReduceParams,
        a: &crate::mcp::DifferenceArgs,
    ) -> Result<(String, Vec<GroupChange>), String> {
        let (mode, standard, data, form, twopi) = self.check_mcp(groups, a)?;
        self.open = true;
        self.mode = mode;
        self.standard = standard;
        self.data = data;
        self.form = form;
        match self.mode {
            Mode::Difference => {
                if let Some(m) = free(&a.multiplier, "the field takes any factor") {
                    self.multiplier = m;
                }
                if let Some(v) = a.invert {
                    self.invert = v;
                }
                if let Some(v) = free(&a.xmin, "the area's fields take any energy") {
                    self.xmin = v;
                }
                if let Some(v) = free(&a.xmax, "the area's fields take any energy") {
                    self.xmax = v;
                }
                self.compute_difference(groups);
                if let Some(e) = self.error.get(groups) {
                    return Err(e.clone());
                }
                let area = match self.diff.get(groups).map(|d| &d.area) {
                    Some(Ok(a)) => format!("area {a:.6}"),
                    Some(Err(e)) => format!("no area: {e}"),
                    None => "no difference".to_owned(),
                };
                let out: Vec<GroupChange> = if a.make_group.unwrap_or(false) {
                    vec![self.make_group(groups, fallback)?]
                } else {
                    Vec::new()
                };
                let made = self
                    .note
                    .clone()
                    .map(|n| format!("; {n}"))
                    .unwrap_or_default();
                Ok((
                    format!("{} difference: {area}{made}", self.form.label()),
                    out,
                ))
            }
            Mode::LogRatio => {
                if let Some(v) = free(&a.qmin, "the q fields take any wavenumber") {
                    self.qmin = v;
                }
                if let Some(v) = free(&a.qmax, "the q fields take any wavenumber") {
                    self.qmax = v;
                }
                if let Some(v) = twopi {
                    self.twopi = v;
                }
                self.fit_log_ratio(groups, fallback);
                if let Some(e) = self.error.get(groups) {
                    return Err(e.clone());
                }
                let Some(lr) = self.lr.get(groups) else {
                    return Err("no fit".to_owned());
                };
                let table: Vec<String> = CUMULANTS
                    .iter()
                    .enumerate()
                    .map(|(i, n)| {
                        let e = lr.errors[i].map_or(String::new(), |e| format!(" ± {e:.6}"));
                        format!("{n} {:.6}{e}", lr.cumulants[i])
                    })
                    .collect();
                Ok((table.join(", "), Vec::new()))
            }
        }
    }

    /// Every argument of a `difference` call checked, the window left as it
    /// is: the mode, the standard and data picked, the form and the 2π jumps.
    fn check_mcp(
        &self,
        groups: &[XasGroup],
        a: &crate::mcp::DifferenceArgs,
    ) -> Result<DifferenceCall, String> {
        let mode = match a.mode.as_deref().unwrap_or("difference") {
            "difference" => Mode::Difference,
            "log_ratio" => Mode::LogRatio,
            other => return Err(format!("unknown mode {other:?}; difference or log_ratio")),
        };
        let (usable, what) = match mode {
            Mode::Difference => (has_mu as fn(&XasGroup) -> bool, "μ(E)"),
            Mode::LogRatio => (has_chi as fn(&XasGroup) -> bool, "χ(k)"),
        };
        let picked = |given: &Option<GroupRef>, now: Option<usize>| match given {
            Some(l) => pick(groups, l, usable, what).map(Some),
            None => Ok(now.filter(|&i| groups.get(i).is_some())),
        };
        let standard = picked(&a.standard, self.standard)?;
        let data = picked(&a.data, self.data)?;
        if standard.is_none() || data.is_none() {
            return Err("pick a standard and data".to_owned());
        }
        let form = match &a.form {
            Some(f) if mode == Mode::Difference => FORMS
                .iter()
                .find(|(n, _)| n == f)
                .map(|(_, f)| *f)
                .ok_or_else(|| {
                    let names: Vec<&str> = FORMS.iter().map(|(n, _)| *n).collect();
                    format!("unknown form {f:?}; one of {names:?}")
                })?,
            _ => self.form,
        };
        Ok((mode, standard, data, form, TWOPI.check_opt(&a.twopi)?))
    }
}

type DifferenceCall = (Mode, Option<usize>, Option<usize>, DiffForm, Option<i32>);

pub(crate) const TWOPI: Limit<i32> = Limit::new("twopi", -10..=10);

const CUMULANTS: [&str; 5] = ["Δc0 (ln A)", "ΔR (Å)", "Δσ² (Å²)", "ΔC3 (Å³)", "ΔC4 (Å⁴)"];

/// The forms by their MCP names.
const FORMS: [(&str, DiffForm); 7] = [
    ("mu", DiffForm::Mu),
    ("norm", DiffForm::Norm),
    ("flat", DiffForm::Flat),
    ("deriv", DiffForm::Deriv),
    ("norm_deriv", DiffForm::NormDeriv),
    ("second_deriv", DiffForm::SecondDeriv),
    ("norm_second_deriv", DiffForm::NormSecondDeriv),
];
