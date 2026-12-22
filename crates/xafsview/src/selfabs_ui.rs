//! The **Self-absorption** window: Athena's corrections of fluorescence data
//! ([`feffit::xasdata::process::selfabs`]): Fluo on flattened μ(E), Booth,
//! Tröger and Atoms on χ(k), on the Elam cross sections of [`xraydb`].

use std::ops::RangeInclusive;

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::xasdata::XasGroup;
use feffit::xasdata::batch::ReduceParams;
use feffit::xasdata::process::selfabs::{Sample, XrayTables, atoms, booth, fluo, troger};
use feffit::xasdata::process::{How, compute_like};
use feffit::xasproc::preedge::norm_range;
use rsplot::YAxis;
use xraydb::XrayDb;

use crate::group_remap::{Failures, GroupRemap, Picks};
use crate::group_tools::{GroupChange, group_combo, has_chi, has_norm, pick};
use crate::limit::Limit;
use crate::plot::{BLUE, ORANGE, RED};
use crate::session::{Groups, Held};

const ANGLE: RangeInclusive<f64> = 1.0..=90.0;
pub(crate) const ANGLE_IN: Limit<f64> = Limit::new("angle_in", ANGLE);
pub(crate) const ANGLE_OUT: Limit<f64> = Limit::new("angle_out", ANGLE);
pub(crate) const DENSITY: Limit<f64> = Limit::new("density", 0.001..=30.0);
pub(crate) const THICKNESS: Limit<f64> = Limit::new("thickness", 0.01..=1e6);

/// barns/atom from cm²/g: × the atomic weight / Avogadro's number in 10²⁴.
const BARN_MOLE: f64 = 0.602214076;

/// xraydb's Elam tables, as Athena reads them.
struct Elam<'a>(&'a XrayDb);

impl XrayTables for Elam<'_> {
    fn cross_section(&self, element: &str, energies: &[f64]) -> Vec<f64> {
        let amu = self.0.molar_mass(element).unwrap_or(f64::NAN);
        match self
            .0
            .mu_elam(element, energies, xraydb::CrossSectionKind::Total)
        {
            Ok(mu) => mu.iter().map(|m| m * amu / BARN_MOLE).collect(),
            Err(_) => vec![f64::NAN; energies.len()],
        }
    }
    fn atomic_weight(&self, element: &str) -> Option<f64> {
        self.0.molar_mass(element).ok()
    }
    fn edges(&self, element: &str) -> Vec<(String, f64)> {
        self.0.xray_edges(element).map_or(Vec::new(), |m| {
            m.into_iter().map(|(l, e)| (l, e.energy)).collect()
        })
    }
    fn lines(&self, element: &str) -> Vec<(String, f64, f64)> {
        self.0
            .xray_lines(element, None, None)
            .map_or(Vec::new(), |m| {
                m.into_iter()
                    .map(|(l, x)| (l, x.energy, x.intensity))
                    .collect()
            })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Algorithm {
    Fluo,
    Booth,
    Troger,
    Atoms,
}

impl Algorithm {
    const ALL: [Algorithm; 4] = [
        Algorithm::Fluo,
        Algorithm::Booth,
        Algorithm::Troger,
        Algorithm::Atoms,
    ];
    fn label(self) -> &'static str {
        match self {
            Algorithm::Fluo => "Fluo",
            Algorithm::Booth => "Booth",
            Algorithm::Troger => "Tröger",
            Algorithm::Atoms => "Atoms",
        }
    }
    fn name(self) -> &'static str {
        match self {
            Algorithm::Fluo => "fluo",
            Algorithm::Booth => "booth",
            Algorithm::Troger => "troger",
            Algorithm::Atoms => "atoms",
        }
    }
    /// Fluo corrects flattened μ(E), as Athena with its default flattening;
    /// the others χ(k).
    fn usable(self) -> fn(&XasGroup) -> bool {
        match self {
            Algorithm::Fluo => has_norm,
            _ => has_chi,
        }
    }
}

const EDGES: [&str; 5] = ["K", "L1", "L2", "L3", "M5"];

/// A correction made, before it is a group.
struct Corrected {
    x: Vec<f64>,
    before: Vec<f64>,
    after: Vec<f64>,
    algorithm: Algorithm,
    report: String,
    warning: Option<String>,
}

pub struct SelfAbsWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    db: XrayDb,
    target: Option<usize>,
    algorithm: Algorithm,
    formula: String,
    absorber: String,
    edge: String,
    angle_in: f64,
    angle_out: f64,
    density: f64,
    thickness: f64,
    seeded_for: Option<usize>,
    corrected: Held<Corrected>,
    note: Option<String>,
    failures: Failures,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

impl Picks for SelfAbsWindow {
    fn remap_groups(&mut self, remap: GroupRemap) {
        self.target = self.target.and_then(|i| remap.index(i));
        self.seeded_for = self.seeded_for.and_then(|i| remap.index(i));
    }
}

impl SelfAbsWindow {
    /// The spectrum the last correction corrected.
    #[cfg(test)]
    pub(crate) fn corrected_before(&self, groups: &Groups) -> Option<&[f64]> {
        self.corrected.get(groups).map(|c| c.before.as_slice())
    }

    /// Build the window with its own plot (`PlotId` 12).
    pub fn new(render_state: &RenderState) -> Self {
        let mut plot = crate::plot::Plot::new(render_state, 12);
        plot.set_graph_title("Self-absorption");
        plot.set_empty_hint("Pick a group, give the sample's formula and press Correct.");
        Self {
            open: false,
            plot,
            db: XrayDb::new(),
            target: None,
            algorithm: Algorithm::Fluo,
            formula: String::new(),
            absorber: String::new(),
            edge: "K".to_owned(),
            angle_in: 45.0,
            angle_out: 45.0,
            density: 1.0,
            thickness: 100000.0,
            seeded_for: None,
            corrected: Held::default(),
            note: None,
            failures: Failures::default(),
            dirty: true,
            drawn: 0,
        }
    }

    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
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
            "selfabs",
            "Self-absorption",
            &mut open,
            [880.0, 600.0],
            |ui| {
                egui::Panel::left("selfabs_controls")
                    .resizable(true)
                    .default_size(300.0)
                    .show(ui, |ui| {
                        crate::window::panel_scroll()
                            .show(ui, |ui| out.extend(self.controls(ui, groups, fallback)));
                    });
                crate::window::fill_with_footer(
                    ui,
                    "selfabs",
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
        egui::ComboBox::from_label("Algorithm")
            .selected_text(self.algorithm.label())
            .show_ui(ui, |ui| {
                for a in Algorithm::ALL {
                    changed |= ui
                        .selectable_value(&mut self.algorithm, a, a.label())
                        .clicked();
                }
            });
        ui.weak(match self.algorithm {
            Algorithm::Fluo => "Corrects flattened μ(E) of a thick sample.",
            Algorithm::Booth => "Corrects χ(k), for a thick or a thin sample.",
            Algorithm::Troger => "Corrects χ(k) of a thick sample.",
            Algorithm::Atoms => "Corrects χ(k) by an amplitude and a σ².",
        });
        changed |= group_combo(
            ui,
            "Group",
            groups,
            &mut self.target,
            self.algorithm.usable(),
        );
        self.reseed(groups);
        ui.separator();
        ui.horizontal(|ui| {
            let l = ui.label("formula");
            changed |= ui
                .add(egui::TextEdit::singleline(&mut self.formula).desired_width(200.0))
                .labelled_by(l.id)
                .changed();
        });
        ui.horizontal(|ui| {
            let l = ui.label("absorber");
            changed |= ui
                .add(egui::TextEdit::singleline(&mut self.absorber).desired_width(40.0))
                .labelled_by(l.id)
                .changed();
            egui::ComboBox::from_label("edge")
                .selected_text(&self.edge)
                .width(50.0)
                .show_ui(ui, |ui| {
                    for e in EDGES {
                        changed |= ui
                            .selectable_value(&mut self.edge, e.to_owned(), e)
                            .clicked();
                    }
                });
        });
        ui.horizontal(|ui| {
            changed |= ui
                .add(
                    crate::widgets::bounded(&mut self.angle_in, ANGLE_IN.range)
                        .prefix("in ")
                        .suffix("°"),
                )
                .changed();
            changed |= ui
                .add(
                    crate::widgets::bounded(&mut self.angle_out, ANGLE_OUT.range)
                        .prefix("out ")
                        .suffix("°"),
                )
                .changed();
        });
        if self.algorithm == Algorithm::Booth {
            ui.horizontal(|ui| {
                let l = ui.label("density (g/cm³)");
                changed |= ui
                    .add(crate::widgets::bounded(&mut self.density, DENSITY.range).speed(0.01))
                    .labelled_by(l.id)
                    .changed();
            });
            ui.horizontal(|ui| {
                let l = ui.label("thickness (µm)");
                changed |= ui
                    .add(crate::widgets::bounded(&mut self.thickness, THICKNESS.range).speed(1.0))
                    .labelled_by(l.id)
                    .changed();
            });
        }
        if changed {
            self.corrected.clear();
            self.failures.clear();
            self.dirty = true;
        }
        ui.separator();
        let mut out = None;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.target.is_some(), egui::Button::new("Correct"))
                .clicked()
            {
                self.correct(groups, fallback);
            }
            if ui
                .add_enabled(
                    self.corrected.get(groups).is_some(),
                    egui::Button::new("Make group"),
                )
                .clicked()
            {
                out = self.make_group(groups, fallback);
            }
        });
        if let Some(e) = self.failures.text(groups) {
            ui.colored_label(RED, e);
        }
        if let Some(n) = &self.note {
            ui.label(n);
        }
        out
    }

    /// A newly picked group: the absorber and edge are guessed from its E0,
    /// and a formula without that absorber becomes the element.
    fn reseed(&mut self, groups: &[XasGroup]) {
        if self.seeded_for == self.target {
            return;
        }
        self.seeded_for = self.target;
        self.corrected.clear();
        self.dirty = true;
        if let Some(e0) = self.target.and_then(|i| groups.get(i)).and_then(|g| g.e0)
            && let Some((sym, label)) = crate::mback_ui::guess_edge(&self.db, e0)
        {
            let holds_it = |f: Vec<(String, f64)>| f.iter().any(|(s, _)| *s == sym);
            if !self.formula().is_ok_and(holds_it) {
                self.formula = sym.clone();
            }
            self.absorber = sym;
            self.edge = label;
        }
    }

    /// The formula as (symbol, amount) pairs, each element known to xraydb.
    fn formula(&self) -> Result<Vec<(String, f64)>, String> {
        crate::calc_ui::parse_formula(&self.db, &self.formula)
    }

    fn correct(&mut self, groups: &Groups, fallback: &ReduceParams) {
        self.failures.clear();
        self.note = None;
        self.dirty = true;
        self.corrected.clear();
        match self.run(groups, fallback) {
            Ok(c) => self.corrected = Held::new(c, groups.stamps(self.target)),
            Err(e) => self.failures.add(e, groups.stamps(self.target)),
        }
    }

    fn run(&self, groups: &[XasGroup], fallback: &ReduceParams) -> Result<Corrected, String> {
        let g = self
            .target
            .and_then(|i| groups.get(i))
            .ok_or("pick a group")?;
        let formula = self.formula()?;
        let absorber = self
            .db
            .symbol(self.absorber.trim())
            .map_err(|_| format!("no element {:?}", self.absorber))?;
        let sample = Sample {
            formula: &formula,
            absorber,
            edge: &self.edge,
            angle_in: self.angle_in,
            angle_out: self.angle_out,
        };
        let tables = Elam(&self.db);
        let err = |e: feffit::xasdata::process::ProcessError| e.to_string();
        let algorithm = self.algorithm;
        let mut warning = None;
        let (x, before, after, report) = if algorithm == Algorithm::Fluo {
            let flat = g
                .flat
                .as_ref()
                .filter(|f| f.len() == g.energy.len())
                .ok_or("normalize the group first")?;
            let e0 = g.e0.ok_or("the group has no E₀")?;
            // Demeter's bkg_nor1: a group normalized already has no range
            // found here, so its settings', else larch's rule, give it.
            let nor1 = match g.norm1 {
                Some(nor1) => nor1,
                None => {
                    let pre = &g.settings(fallback).pre;
                    let above = g.energy.iter().copied().fold(f64::NEG_INFINITY, f64::max) - e0;
                    norm_range(above, pre.norm1, pre.norm2)
                        .map_err(|e| e.to_string())?
                        .0
                }
            };
            let f =
                fluo(&tables, sample, &g.energy, flat, e0, nor1, g.energy_shift).map_err(err)?;
            if f.largest > 30.0 {
                warning = Some(format!(
                    "the correction reaches {:.1}: the formula or the angles are likely wrong",
                    f.largest
                ));
            }
            (
                g.energy.clone(),
                flat.clone(),
                f.mu,
                format!("largest corrected value {:.3}", f.largest),
            )
        } else {
            let (k, chi) = g.k.as_ref().zip(g.chi.as_ref()).ok_or("run AUTOBK first")?;
            let (after, report) = match algorithm {
                Algorithm::Booth => {
                    let (c, thick) = booth(&tables, sample, k, chi, self.density, self.thickness)
                        .map_err(err)?;
                    let how = if thick { "thick" } else { "thin" };
                    (c, format!("{how}-sample formula"))
                }
                Algorithm::Troger => (
                    troger(&tables, sample, k, chi).map_err(err)?,
                    "thick-sample formula".to_owned(),
                ),
                _ => {
                    let a = atoms(&tables, sample, k, chi).map_err(err)?;
                    (
                        a.chi,
                        format!(
                            "amplitude {:.3}, σ² {:.6} Å² (self {:.6}, normalization {:.6}, I0 {:.6})",
                            a.amplitude, a.sigma2_net, a.sigma2_self, a.sigma2_norm, a.sigma2_i0
                        ),
                    )
                }
            };
            (k.clone(), chi.clone(), after, report)
        };
        if after.iter().any(|v| !v.is_finite()) {
            return Err(format!(
                "the {} correction is not finite for this sample",
                algorithm.label()
            ));
        }
        Ok(Corrected {
            x,
            before,
            after,
            algorithm,
            report,
            warning,
        })
    }

    /// The correction as a new group computed with the source's settings:
    /// from μ(E) normalized again with the source's E0, of the source's data
    /// type, where Athena makes every Fluo correction μ(E).
    fn make_group(&mut self, groups: &Groups, fallback: &ReduceParams) -> Option<GroupChange> {
        let c = self.corrected.get(groups)?;
        let src = self.target.and_then(|i| groups.get(i))?;
        let label = crate::plot::unique_label(format!("SA {}", src.label), |l| {
            groups.iter().any(|g| g.label == l)
        });
        let how = if c.algorithm == Algorithm::Fluo {
            How::CorrectedMu
        } else {
            How::CorrectedChi
        };
        let mut g = XasGroup::made(src, &[], how, label, c.x.clone(), c.after.clone());
        if let Err(e) = compute_like(&mut g, src, how, fallback) {
            self.failures
                .add(format!("{}: {e}", g.label), groups.stamps(self.target));
            return None;
        }
        self.note = Some(format!("made {:?}", g.label));
        Some(GroupChange::Add(g))
    }

    fn rebuild_plot(&mut self, groups: &Groups) {
        self.plot.clear();
        let Some(c) = self.corrected.get(groups) else {
            return;
        };
        let (xl, yl) = if c.algorithm == Algorithm::Fluo {
            ("Energy (eV)", "flattened μ(E)")
        } else {
            ("k (Å⁻¹)", "χ(k)·k²")
        };
        self.plot.set_graph_x_label(xl);
        self.plot.set_graph_y_label(yl, YAxis::Left);
        let weigh = |y: &[f64]| -> Vec<f64> {
            if c.algorithm == Algorithm::Fluo {
                y.to_vec()
            } else {
                y.iter().zip(&c.x).map(|(v, k)| v * k * k).collect()
            }
        };
        self.plot
            .add_curve_with_legend(&c.x, &weigh(&c.before), BLUE, "measured");
        self.plot
            .add_curve_with_legend(&c.x, &weigh(&c.after), ORANGE, "corrected");
    }

    fn report(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        ui.strong("Correction");
        let Some(c) = self.corrected.get(groups) else {
            ui.weak("Correct shows the measured and corrected spectra.");
            return;
        };
        ui.label(format!("{}: {}", c.algorithm.label(), c.report));
        if let Some(w) = &c.warning {
            ui.colored_label(ORANGE, w);
        }
    }

    /// MCP `self_absorption`: the controls in their on-screen order, then
    /// Correct and (with `make_group`) Make group.
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        fallback: &ReduceParams,
        a: &crate::mcp::SelfAbsArgs,
    ) -> Result<(String, Vec<GroupChange>), String> {
        let SelfAbsCall {
            algorithm,
            target,
            edge,
            angle_in,
            angle_out,
            density,
            thickness,
        } = self.check_mcp(groups, a)?;
        self.open = true;
        self.dirty = true;
        self.algorithm = algorithm;
        self.target = target;
        if a.group.is_some() {
            // A pick guesses the absorber and edge, the same group's too.
            self.seeded_for = None;
        }
        self.reseed(groups);
        if let Some(f) = &a.formula {
            self.formula = f.clone();
        }
        if let Some(v) = &a.absorber {
            self.absorber = v.clone();
        }
        if let Some(e) = edge {
            self.edge = e;
        }
        self.angle_in = angle_in;
        self.angle_out = angle_out;
        self.density = density;
        self.thickness = thickness;
        self.correct(groups, fallback);
        if let Some(e) = self.failures.text(groups) {
            return Err(e);
        }
        let Some(c) = self.corrected.get(groups) else {
            return Err("no correction".to_owned());
        };
        let mut msg = format!(
            "{} on {} {} of {}: {}",
            c.algorithm.label(),
            self.absorber,
            self.edge,
            self.formula,
            c.report
        );
        if let Some(w) = &c.warning {
            msg.push_str(&format!("; {w}"));
        }
        let out: Vec<GroupChange> = if a.make_group.unwrap_or(false) {
            let made = self.make_group(groups, fallback);
            if let Some(e) = self.failures.text(groups) {
                return Err(e);
            }
            made.into_iter().collect()
        } else {
            Vec::new()
        };
        if let Some(n) = &self.note {
            msg.push_str(&format!("; {n}"));
        }
        Ok((msg, out))
    }

    /// Every argument of a `self_absorption` call checked, the window left as
    /// it is.
    fn check_mcp(
        &self,
        groups: &[XasGroup],
        a: &crate::mcp::SelfAbsArgs,
    ) -> Result<SelfAbsCall, String> {
        let algorithm = match &a.algorithm {
            Some(name) => Algorithm::ALL
                .into_iter()
                .find(|x| x.name() == name.to_ascii_lowercase())
                .ok_or_else(|| {
                    format!("unknown algorithm {name:?}; fluo, booth, troger or atoms")
                })?,
            None => self.algorithm,
        };
        let target = match &a.group {
            Some(l) => {
                let what = if algorithm == Algorithm::Fluo {
                    "normalized μ(E)"
                } else {
                    "χ(k)"
                };
                Some(pick(groups, l, algorithm.usable(), what)?)
            }
            None => self.target,
        };
        let edge = a.edge.as_ref().map(|e| e.to_ascii_uppercase());
        if let Some(e) = edge.as_ref().filter(|e| !EDGES.contains(&e.as_str())) {
            return Err(format!("unknown edge {e:?}; one of {EDGES:?}"));
        }
        if target.is_none() {
            return Err("pick a group".to_owned());
        }
        if let Some(f) = &a.formula {
            crate::calc_ui::parse_formula(&self.db, f)?;
        }
        if let Some(v) = &a.absorber {
            self.db
                .symbol(v.trim())
                .map_err(|_| format!("no element {v:?}"))?;
        }
        Ok(SelfAbsCall {
            algorithm,
            target,
            edge,
            angle_in: ANGLE_IN.check_opt(&a.angle_in)?.unwrap_or(self.angle_in),
            angle_out: ANGLE_OUT.check_opt(&a.angle_out)?.unwrap_or(self.angle_out),
            density: DENSITY.check_opt(&a.density)?.unwrap_or(self.density),
            thickness: THICKNESS.check_opt(&a.thickness)?.unwrap_or(self.thickness),
        })
    }
}

/// A `self_absorption` call checked by [`SelfAbsWindow::check_mcp`]: the
/// controls as it leaves them; an `edge` of `None` is the group's own.
struct SelfAbsCall {
    algorithm: Algorithm,
    target: Option<usize>,
    edge: Option<String>,
    angle_in: f64,
    angle_out: f64,
    density: f64,
    thickness: f64,
}
