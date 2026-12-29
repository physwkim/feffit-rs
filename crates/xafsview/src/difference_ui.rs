//! The **Difference / Log-ratio** window: Athena's difference spectrum of
//! data less a scaled standard in one form of μ(E), with the area under it
//! ([`difference`], [`spline_area`]), and its log-ratio / phase-difference
//! fit of the cumulant differences of one shell ([`log_ratio_groups`]).

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::digits::{statistic, value_and_error};
use feffit::xasdata::XasGroup;
use feffit::xasdata::batch::ReduceParams;
use feffit::xasdata::process::difference::{DiffForm, difference, spline_area};
use feffit::xasdata::process::logratio::{LogRatio, log_ratio_groups};
use feffit::xasdata::process::{How, compute_like};
use rsplot::YAxis;

use crate::group_tools::{
    GroupChange, Outcome, Pick, Reply, Said, Worked, has_chi, has_mu, pick_or_kept, tails,
};
use crate::limit::{Limit, free};
use crate::plot::{BLUE, GREEN, ORANGE, RED};
use crate::session::{Groups, Held};
use crate::widgets::keyed_row;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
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

#[derive(Clone, PartialEq)]
struct Settings {
    mode: Mode,
    standard: Pick,
    data: Pick,
    form: DiffForm,
    multiplier: f64,
    invert: bool,
    xmin: f64,
    xmax: f64,
    qmin: f64,
    qmax: f64,
    twopi: i32,
}

/// What the settings' mode computes.
enum Made {
    Difference(Diff),
    LogRatio(LogRatio),
}

/// The current difference, on the standard's energies.
struct Diff {
    energy: Vec<f64>,
    diff: Vec<f64>,
    /// The data's E0 the area is measured about.
    e0: Option<f64>,
    area: Result<f64, String>,
    /// The range used, when it is less than the standard's.
    cut: Option<String>,
}

pub struct DifferenceWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    settings: Settings,
    view: LrView,
    /// Of the standard and the data.
    last: Said<Settings, Held<Outcome<Made>>>,
    /// Why the curves drawn have gaps.
    gaps: Vec<String>,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

impl Settings {
    fn pair<'g>(&self, groups: &'g Groups) -> Option<(&'g XasGroup, &'g XasGroup)> {
        Some((self.standard.get(groups)?, self.data.get(groups)?))
    }

    fn difference(&self, s: &XasGroup, d: &XasGroup) -> Result<Diff, String> {
        let made =
            difference(s, d, self.form, self.multiplier, self.invert).map_err(|e| e.to_string())?;
        let e0 = d
            .e0_or_find()
            .map_err(|e| format!("no E0 to measure about: {e}"));
        let (energy, diff): (Vec<f64>, Vec<f64>) = made
            .energy
            .iter()
            .zip(&made.diff)
            .filter(|(_, v)| v.is_finite())
            .map(|(e, v)| (*e, *v))
            .unzip();
        let area = e0.clone().and_then(|e0| {
            spline_area(&energy, &diff, e0 + self.xmin, e0 + self.xmax).map_err(|e| e.to_string())
        });
        Ok(Diff {
            energy,
            diff,
            e0: e0.ok(),
            area,
            cut: made.cut,
        })
    }

    fn log_ratio(
        &self,
        s: &XasGroup,
        d: &XasGroup,
        fallback: &ReduceParams,
    ) -> Result<LogRatio, String> {
        let p = s.settings(fallback);
        log_ratio_groups(s, d, &p.ft, &p.xftr, self.qmin, self.qmax, self.twopi)
            .map_err(|e| e.to_string())
    }

    fn group(
        &self,
        diff: &Diff,
        groups: &Groups,
        fallback: &ReduceParams,
    ) -> Result<XasGroup, String> {
        let (s, d) = self.pair(groups).ok_or("pick a standard and data")?;
        // Diff.pm names an inverted difference standard first.
        let (first, second) = if self.invert { (s, d) } else { (d, s) };
        let label =
            crate::plot::unique_label(format!("diff {} - {}", first.label, second.label), |l| {
                groups.iter().any(|g| g.label == l)
            });
        let how = How::Difference(self.form);
        let mut g = XasGroup::made(d, &[s], how, label, diff.energy.clone(), diff.diff.clone());
        compute_like(&mut g, d, how, fallback).map_err(|e| format!("{}: {e}", g.label))?;
        Ok(g)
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
            settings: Settings {
                mode: Mode::Difference,
                standard: Pick::default(),
                data: Pick::default(),
                // Athena's normalized form, which is flattened for a group it
                // flattens, as it does by default (Demeter Diff.pm).
                form: DiffForm::Flat,
                multiplier: 1.0,
                invert: false,
                xmin: AREA_RANGE.0,
                xmax: AREA_RANGE.1,
                qmin: Q_RANGE.0,
                qmax: Q_RANGE.1,
                twopi: 0,
            },
            view: LrView::Ratio,
            last: Said::default(),
            gaps: Vec::new(),
            dirty: true,
            drawn: 0,
        }
    }

    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
    }

    fn last(&self, groups: &Groups) -> Option<&Outcome<Made>> {
        self.last.get(&self.settings)?.get(groups)
    }

    fn difference(&self, groups: &Groups) -> Option<&Diff> {
        match &self.last(groups)?.result {
            Ok(Made::Difference(diff)) => Some(diff),
            _ => None,
        }
    }

    fn log_ratio(&self, groups: &Groups) -> Option<&LogRatio> {
        match &self.last(groups)?.result {
            Ok(Made::LogRatio(lr)) => Some(lr),
            _ => None,
        }
    }

    /// Compute what the settings' mode does of the picks.
    fn compute(&mut self, groups: &Groups, fallback: &ReduceParams) {
        let Some((s, d)) = self.settings.pair(groups) else {
            return;
        };
        self.dirty = true;
        let result = match self.settings.mode {
            Mode::Difference => self.settings.difference(s, d).map(Made::Difference),
            Mode::LogRatio => self.settings.log_ratio(s, d, fallback).map(Made::LogRatio),
        };
        let Settings { standard, data, .. } = self.settings;
        let of = groups.stamps([standard, data].iter().filter_map(|p| p.at(groups)));
        let last = Held::new(Outcome::new(result), of);
        self.last = Said::new(self.settings.clone(), last);
    }

    fn usable(&self) -> fn(&XasGroup) -> bool {
        match self.settings.mode {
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
                        crate::window::panel_scroll(ui)
                            .show(ui, |ui| out.extend(self.controls(ui, groups, fallback)));
                    });
                self.redraw(groups);
                crate::window::fill_with_footer(
                    ui,
                    "difference",
                    self,
                    |s, ui| s.report(ui, groups),
                    |s, ui| {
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
                .selectable_value(&mut self.settings.mode, Mode::Difference, "Difference")
                .clicked();
            changed |= ui
                .selectable_value(&mut self.settings.mode, Mode::LogRatio, "Log-ratio")
                .clicked();
        });
        ui.separator();
        let usable = self.usable();
        changed |= self.settings.standard.combo(ui, "Standard", groups, usable);
        changed |= self.settings.data.combo(ui, "Data", groups, usable);
        let mut out = None;
        keyed_row(ui, self.settings.mode, |ui| match self.settings.mode {
            Mode::Difference => {
                ui.label(if self.settings.invert {
                    "m × standard − data, on the standard's energies."
                } else {
                    "data − m × standard, on the standard's energies."
                });
                egui::ComboBox::from_label("Form")
                    .selected_text(self.settings.form.label())
                    .show_ui(ui, |ui| {
                        for f in DiffForm::ALL {
                            changed |= ui
                                .selectable_value(&mut self.settings.form, f, f.label())
                                .clicked();
                        }
                    });
                ui.horizontal(|ui| {
                    let l = ui.label("multiplier m");
                    changed |= ui
                        .add(crate::widgets::number(&mut self.settings.multiplier).speed(0.01))
                        .labelled_by(l.id)
                        .changed();
                });
                changed |= ui.checkbox(&mut self.settings.invert, "invert").changed();
                ui.label("Area from E₀ of the data (eV):");
                ui.horizontal(|ui| {
                    changed |= ui
                        .add(
                            crate::widgets::number(&mut self.settings.xmin)
                                .speed(0.5)
                                .prefix("min "),
                        )
                        .changed();
                    changed |= ui
                        .add(
                            crate::widgets::number(&mut self.settings.xmax)
                                .speed(0.5)
                                .prefix("max "),
                        )
                        .changed();
                });
                if self.last(groups).is_none() {
                    self.compute(groups, fallback);
                }
                ui.separator();
                if ui
                    .add_enabled(
                        self.difference(groups).is_some(),
                        egui::Button::new("Make group"),
                    )
                    .on_hover_text(
                        "Add the difference as a group with the data's settings: \
                         from μ(E), μ(E) normalized again; else XANES normalized already",
                    )
                    .clicked()
                {
                    let made = self.make_group(groups, fallback);
                    out = made.ok().map(GroupChange::Add);
                }
            }
            Mode::LogRatio => {
                ui.label("Cumulant differences of one shell, from χ(q) back-transformed with the standard's settings.");
                ui.horizontal(|ui| {
                    changed |= ui
                        .add(
                            crate::widgets::number(&mut self.settings.qmin)
                                .speed(0.05)
                                .prefix("q min "),
                        )
                        .changed();
                    changed |= ui
                        .add(
                            crate::widgets::number(&mut self.settings.qmax)
                                .speed(0.05)
                                .prefix("q max "),
                        )
                        .changed();
                });
                ui.horizontal(|ui| {
                    let l = ui.label("2π jumps");
                    changed |= ui
                        .add(crate::widgets::bounded(
                            &mut self.settings.twopi,
                            TWOPI.range,
                        ))
                        .labelled_by(l.id)
                        .changed();
                });
                let can = self.settings.pair(groups).is_some();
                if ui.add_enabled(can, egui::Button::new("Fit")).clicked() {
                    self.compute(groups, fallback);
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
        });
        self.dirty |= changed;
        if let Some(last) = self.last(groups) {
            last.show(ui);
        }
        out
    }

    /// The difference as a new group computed with the data's settings and
    /// E0, as Athena makes one: a difference of μ(E) is μ(E), any other form
    /// XANES normalized already. Why it was not made shows in the window.
    fn make_group(&mut self, groups: &Groups, fallback: &ReduceParams) -> Result<XasGroup, String> {
        let diff = self
            .difference(groups)
            .ok_or("no difference to make a group of")?;
        let made = self.settings.group(diff, groups, fallback);
        let last = self.last.get_mut(&self.settings);
        if let Some(last) = last.and_then(|last| last.get_mut(groups)) {
            last.group = Some(made.as_ref().map(|g| g.label.clone()).map_err(Clone::clone));
        }
        made
    }

    fn redraw(&mut self, groups: &Groups) {
        if self.dirty {
            self.rebuild_plot(groups);
            self.dirty = false;
        }
    }

    fn rebuild_plot(&mut self, groups: &Groups) {
        self.gaps.clear();
        self.plot.clear();
        self.plot.set_x_markers(&[], RED);
        let last = self.last.get(&self.settings).and_then(|l| l.get(groups));
        let made = last.and_then(|l| l.result.as_ref().ok());
        match self.settings.mode {
            Mode::Difference => {
                self.plot.set_graph_title("Difference");
                self.plot.set_graph_x_label("Energy (eV)");
                self.plot
                    .set_graph_y_label(self.settings.form.label(), YAxis::Left);
                let Some((s, d)) = self.settings.pair(groups) else {
                    return;
                };
                for (g, color) in [(s, BLUE), (d, ORANGE)] {
                    if let Ok(curve) = self.settings.form.of(g) {
                        self.plot.add_curve_with_legend(
                            &g.energy,
                            &curve.y,
                            color,
                            g.label.clone(),
                        );
                        let gaps = curve.gaps.filter(|said| !self.gaps.contains(said));
                        self.gaps.extend(gaps);
                    }
                }
                if let Some(Made::Difference(diff)) = made {
                    self.plot
                        .add_emphasized_curve(&diff.energy, &diff.diff, GREEN, "difference");
                    if let Some(e0) = diff.e0 {
                        self.plot.set_x_markers(
                            &[e0 + self.settings.xmin, e0 + self.settings.xmax],
                            RED,
                        );
                    }
                }
            }
            Mode::LogRatio => {
                self.plot.set_graph_title("Log-ratio");
                self.plot.set_graph_x_label("q (Å⁻¹)");
                let Some(Made::LogRatio(lr)) = made else {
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
                        .filter(|(q, _)| (self.settings.qmin..=self.settings.qmax).contains(*q))
                        .unzip();
                self.plot.add_curve_with_legend(&fq, &fy, ORANGE, "fit");
                self.plot
                    .set_x_markers(&[self.settings.qmin, self.settings.qmax], RED);
            }
        }
    }

    fn report(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        match self.settings.mode {
            Mode::Difference => {
                ui.strong("Area");
                let made = self.difference(groups);
                match made.map(|d| &d.area) {
                    Some(Ok(a)) => {
                        ui.monospace(statistic(*a, 6));
                    }
                    Some(Err(e)) => {
                        ui.colored_label(RED, e);
                    }
                    None => {
                        ui.weak("The area under the difference between the red lines.");
                    }
                }
                let cut = made.and_then(|d| d.cut.as_ref());
                for said in cut.into_iter().chain(&crate::plot::gaps_line(&self.gaps)) {
                    ui.colored_label(ORANGE, said);
                }
            }
            Mode::LogRatio => {
                ui.strong("Cumulant differences");
                let Some(lr) = self.log_ratio(groups) else {
                    ui.weak("Fit reports Δ of the cumulants, data less standard.");
                    return;
                };
                egui::Grid::new("lr_cumulants")
                    .striped(true)
                    .show(ui, |ui| {
                        for (i, name) in CUMULANTS.iter().enumerate() {
                            ui.label(*name);
                            let (v, e) = cumulant(lr, i);
                            ui.monospace(v);
                            ui.monospace(format!("± {e}"));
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
    ) -> Reply {
        self.settings = self.check_mcp(groups, a)?;
        self.open = true;
        let Settings {
            standard,
            data,
            form,
            ..
        } = self.settings;
        self.compute(groups, fallback);
        self.redraw(groups);
        let gaps = tails(Vec::from_iter(crate::plot::gaps_line(&self.gaps)));
        let pair = [standard, data].into_iter().filter_map(|p| p.get(groups));
        let last = self.last(groups).ok_or("pick a standard and data")?;
        match last.result.as_ref().map_err(|e| format!("{e}{gaps}"))? {
            Made::Difference(diff) => {
                let area = match &diff.area {
                    Ok(a) => format!("area {}", statistic(*a, 6)),
                    Err(e) => format!("no area: {e}"),
                };
                let cut = tails(Vec::from_iter(diff.cut.clone()));
                let msg = format!("{} difference: {area}{cut}{gaps}", form.label());
                let worked = Worked::new(msg, pair);
                if a.make_group.unwrap_or(false) {
                    worked.with_group(self.make_group(groups, fallback))
                } else {
                    Ok(worked.alone())
                }
            }
            Made::LogRatio(lr) => {
                let table: Vec<String> = CUMULANTS
                    .iter()
                    .enumerate()
                    .map(|(i, n)| {
                        let (v, e) = cumulant(lr, i);
                        format!("{n} {v} ± {e}")
                    })
                    .collect();
                Ok(Worked::new(table.join(", "), pair).alone())
            }
        }
    }

    /// Every argument of a `difference` call checked, the window left as it
    /// is: the settings as the call leaves them.
    fn check_mcp(
        &self,
        groups: &Groups,
        a: &crate::mcp::DifferenceArgs,
    ) -> Result<Settings, String> {
        let mode = match a.mode.as_deref().unwrap_or("difference") {
            "difference" => Mode::Difference,
            "log_ratio" => Mode::LogRatio,
            other => return Err(format!("unknown mode {other:?}; difference or log_ratio")),
        };
        let (usable, what) = match mode {
            Mode::Difference => (has_mu as fn(&XasGroup) -> bool, "μ(E)"),
            Mode::LogRatio => (has_chi as fn(&XasGroup) -> bool, "χ(k)"),
        };
        let kept = &self.settings;
        let standard = pick_or_kept(groups, &a.standard, kept.standard, true, usable, what)?;
        let data = pick_or_kept(groups, &a.data, kept.data, true, usable, what)?;
        if standard.at(groups).is_none() || data.at(groups).is_none() {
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
            _ => self.settings.form,
        };
        let twopi = TWOPI.check_opt(&a.twopi)?;
        let mut s = Settings {
            mode,
            standard,
            data,
            form,
            ..self.settings.clone()
        };
        match mode {
            Mode::Difference => {
                if let Some(m) = free(&a.multiplier, "the field takes any factor") {
                    s.multiplier = m;
                }
                if let Some(v) = a.invert {
                    s.invert = v;
                }
                if let Some(v) = free(&a.xmin, "the area's fields take any energy") {
                    s.xmin = v;
                }
                if let Some(v) = free(&a.xmax, "the area's fields take any energy") {
                    s.xmax = v;
                }
            }
            Mode::LogRatio => {
                if let Some(v) = free(&a.qmin, "the q fields take any wavenumber") {
                    s.qmin = v;
                }
                if let Some(v) = free(&a.qmax, "the q fields take any wavenumber") {
                    s.qmax = v;
                }
                if let Some(v) = twopi {
                    s.twopi = v;
                }
                if s.qmin >= s.qmax {
                    return Err("give qmin below qmax".to_owned());
                }
            }
        }
        Ok(s)
    }
}

pub(crate) const TWOPI: Limit<i32> = Limit::new("twopi", -10..=10);

const CUMULANTS: [&str; 5] = ["Δc0 (ln A)", "ΔR (Å)", "Δσ² (Å²)", "ΔC3 (Å³)", "ΔC4 (Å⁴)"];

/// The text of a cumulant difference and of its error.
fn cumulant(lr: &LogRatio, i: usize) -> (String, String) {
    value_and_error(lr.cumulants[i], lr.errors[i], 6)
}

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
