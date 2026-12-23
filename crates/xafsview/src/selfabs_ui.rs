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
use feffit::xasproc::mathutils::finite_span;
use feffit::xasproc::preedge::norm_range;
use rsplot::YAxis;
use xraydb::XrayDb;

use crate::edge::EDGES;
use crate::group_tools::{
    GroupChange, Outcome, Pick, Said, e0_tails_beside, has_chi, has_norm, pick_or_kept,
};
use crate::limit::Limit;
use crate::plot::{BLUE, ORANGE};
use crate::session::{Groups, Held};
use crate::widgets::when_some;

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

#[derive(Clone, PartialEq)]
struct Settings {
    target: Pick,
    algorithm: Algorithm,
    formula: String,
    absorber: String,
    edge: String,
    angle_in: f64,
    angle_out: f64,
    density: f64,
    thickness: f64,
}

/// A correction made, before it is a group.
struct Corrected {
    x: Vec<f64>,
    before: Vec<f64>,
    after: Vec<f64>,
    report: String,
    warning: Option<String>,
}

/// What of the sample was set by hand; the rest is guessed from the E0 the
/// group has.
#[derive(Clone, Default)]
struct Given {
    of: Pick,
    /// The absorber and its edge, one guess.
    edge: Option<(String, String)>,
    formula: Option<String>,
}

impl Given {
    /// Put the sample of the group picked in `settings`, as given, else as
    /// guessed from its edge. What was given for another group stays unless
    /// this one's guess speaks against it: another absorber, a formula without
    /// the absorber.
    fn describe(&mut self, db: &XrayDb, groups: &Groups, settings: &mut Settings) {
        let target = settings.target;
        let guess = target
            .get(groups)
            .and_then(|g| crate::edge::of_group(db, g).ok())
            .map(|edge| (edge.element, edge.label.to_owned()));
        if self.of != target {
            self.of = target;
            if let Some((absorber, _)) = &guess {
                self.edge = None;
                let given = self.formula.take();
                self.formula = given.filter(|f| {
                    crate::calc_ui::parse_formula(db, f).is_ok_and(|f| holds(&f, absorber))
                });
            }
        }
        let element = guess.as_ref().map(|(sym, _)| sym.clone());
        settings.formula = self.formula.clone().or(element).unwrap_or_default();
        (settings.absorber, settings.edge) = self
            .edge
            .clone()
            .or(guess)
            .unwrap_or_else(|| (String::new(), EDGES[0].to_owned()));
    }
}

/// Each element of a sample with its amount.
type Formula = Vec<(String, f64)>;

fn holds(formula: &Formula, absorber: &str) -> bool {
    formula.iter().any(|(el, n)| *n > 0.0 && el == absorber)
}

pub struct SelfAbsWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    db: XrayDb,
    settings: Settings,
    given: Given,
    last: Said<Settings, Held<Outcome<Corrected>>>,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

impl Settings {
    /// The formula and the absorber, which it holds and the tables have the
    /// edge of.
    fn sample<'a>(&self, db: &'a XrayDb) -> Result<(Formula, &'a str), String> {
        let formula = crate::calc_ui::parse_formula(db, &self.formula)?;
        let absorber = db
            .symbol(self.absorber.trim())
            .map_err(|_| format!("no element {:?}", self.absorber))?;
        if !holds(&formula, absorber) {
            return Err(format!("the formula holds no {absorber}"));
        }
        let mut edges = Elam(db).edges(absorber).into_iter();
        if !edges.any(|(edge, _)| edge.eq_ignore_ascii_case(&self.edge)) {
            return Err(format!("{absorber} has no edge '{}'", self.edge));
        }
        Ok((formula, absorber))
    }

    fn correct(
        &self,
        db: &XrayDb,
        groups: &Groups,
        fallback: &ReduceParams,
    ) -> Result<Corrected, String> {
        let g = self.target.get(groups).ok_or("pick a group")?;
        let (formula, absorber) = self.sample(db)?;
        let sample = Sample {
            formula: &formula,
            absorber,
            edge: &self.edge,
            angle_in: self.angle_in,
            angle_out: self.angle_out,
        };
        let tables = Elam(db);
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
                    let (_, last) =
                        finite_span(g.energy.iter().copied()).ok_or("the group has no energies")?;
                    norm_range(last - e0, pre.norm1, pre.norm2)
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
            report,
            warning,
        })
    }

    /// The correction as a new group computed with the source's settings:
    /// from μ(E) normalized again with the source's E0, of the source's data
    /// type, where Athena makes every Fluo correction μ(E).
    fn group(
        &self,
        c: &Corrected,
        groups: &Groups,
        fallback: &ReduceParams,
    ) -> Option<Result<XasGroup, String>> {
        let src = self.target.get(groups)?;
        let label = crate::plot::unique_label(format!("SA {}", src.label), |l| {
            groups.iter().any(|g| g.label == l)
        });
        let how = if self.algorithm == Algorithm::Fluo {
            How::CorrectedMu
        } else {
            How::CorrectedChi
        };
        let mut g = XasGroup::made(src, &[], how, label, c.x.clone(), c.after.clone());
        Some(match compute_like(&mut g, src, how, fallback) {
            Ok(_) => Ok(g),
            Err(e) => Err(format!("{}: {e}", g.label)),
        })
    }
}

impl SelfAbsWindow {
    /// The spectrum the last correction corrected.
    #[cfg(test)]
    pub(crate) fn corrected_before(&self, groups: &Groups) -> Option<&[f64]> {
        self.corrected(groups).map(|c| c.before.as_slice())
    }

    fn last(&self, groups: &Groups) -> Option<&Outcome<Corrected>> {
        self.last.get(&self.settings)?.get(groups)
    }

    fn corrected(&self, groups: &Groups) -> Option<&Corrected> {
        self.last(groups)?.result.as_ref().ok()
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
            settings: Settings {
                target: Pick::default(),
                algorithm: Algorithm::Fluo,
                formula: String::new(),
                absorber: String::new(),
                edge: "K".to_owned(),
                angle_in: 45.0,
                angle_out: 45.0,
                density: 1.0,
                thickness: 100000.0,
            },
            given: Given::default(),
            last: Said::default(),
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
        let before = self.settings.clone();
        egui::ComboBox::from_label("Algorithm")
            .selected_text(self.settings.algorithm.label())
            .show_ui(ui, |ui| {
                for a in Algorithm::ALL {
                    ui.selectable_value(&mut self.settings.algorithm, a, a.label());
                }
            });
        ui.weak(match self.settings.algorithm {
            Algorithm::Fluo => "Corrects flattened μ(E) of a thick sample.",
            Algorithm::Booth => "Corrects χ(k), for a thick or a thin sample.",
            Algorithm::Troger => "Corrects χ(k) of a thick sample.",
            Algorithm::Atoms => "Corrects χ(k) by an amplitude and a σ².",
        });
        let usable = self.settings.algorithm.usable();
        self.settings.target.combo(ui, "Group", groups, usable);
        self.given.describe(&self.db, groups, &mut self.settings);
        ui.separator();
        ui.horizontal(|ui| {
            let l = ui.label("formula");
            let formula = &mut self.settings.formula;
            if ui
                .add(egui::TextEdit::singleline(formula).desired_width(200.0))
                .labelled_by(l.id)
                .changed()
            {
                self.given.formula = Some(formula.clone());
            }
        });
        let guessed = (self.settings.absorber.clone(), self.settings.edge.clone());
        ui.horizontal(|ui| {
            let l = ui.label("absorber");
            ui.add(egui::TextEdit::singleline(&mut self.settings.absorber).desired_width(40.0))
                .labelled_by(l.id);
            egui::ComboBox::from_label("edge")
                .selected_text(&self.settings.edge)
                .width(50.0)
                .show_ui(ui, |ui| {
                    for e in EDGES {
                        ui.selectable_value(&mut self.settings.edge, e.to_owned(), e);
                    }
                });
        });
        let edge = (self.settings.absorber.clone(), self.settings.edge.clone());
        if edge != guessed {
            self.given.edge = Some(edge);
        }
        ui.horizontal(|ui| {
            ui.add(
                crate::widgets::bounded(&mut self.settings.angle_in, ANGLE_IN.range)
                    .prefix("in ")
                    .suffix("°"),
            );
            ui.add(
                crate::widgets::bounded(&mut self.settings.angle_out, ANGLE_OUT.range)
                    .prefix("out ")
                    .suffix("°"),
            );
        });
        let booth = self.settings.algorithm == Algorithm::Booth;
        when_some(ui, booth.then_some(()), |ui, ()| {
            ui.horizontal(|ui| {
                let l = ui.label("density (g/cm³)");
                ui.add(
                    crate::widgets::bounded(&mut self.settings.density, DENSITY.range).speed(0.01),
                )
                .labelled_by(l.id);
            });
            ui.horizontal(|ui| {
                let l = ui.label("thickness (µm)");
                ui.add(
                    crate::widgets::bounded(&mut self.settings.thickness, THICKNESS.range)
                        .speed(1.0),
                )
                .labelled_by(l.id);
            });
        });
        self.dirty |= self.settings != before;
        ui.separator();
        let mut out = None;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    self.settings.target.at(groups).is_some(),
                    egui::Button::new("Correct"),
                )
                .clicked()
            {
                self.correct(groups, fallback);
            }
            if ui
                .add_enabled(
                    self.corrected(groups).is_some(),
                    egui::Button::new("Make group"),
                )
                .clicked()
            {
                let made = self.make_group(groups, fallback);
                out = made.and_then(Result::ok).map(GroupChange::Add);
            }
        });
        if let Some(last) = self.last(groups) {
            last.show(ui);
        }
        out
    }

    fn correct(&mut self, groups: &Groups, fallback: &ReduceParams) {
        self.dirty = true;
        let result = self.settings.correct(&self.db, groups, fallback);
        let of = groups.stamps(self.settings.target.at(groups));
        let last = Held::new(Outcome::new(result), of);
        self.last = Said::new(self.settings.clone(), last);
    }

    fn make_group(
        &mut self,
        groups: &Groups,
        fallback: &ReduceParams,
    ) -> Option<Result<XasGroup, String>> {
        let c = self.corrected(groups)?;
        let made = self.settings.group(c, groups, fallback)?;
        let last = self.last.get_mut(&self.settings)?.get_mut(groups)?;
        last.group = Some(made.as_ref().map(|g| g.label.clone()).map_err(Clone::clone));
        Some(made)
    }

    fn rebuild_plot(&mut self, groups: &Groups) {
        self.plot.clear();
        let last = self.last.get(&self.settings).and_then(|l| l.get(groups));
        let Some(Ok(c)) = last.map(|l| &l.result) else {
            return;
        };
        let algorithm = self.settings.algorithm;
        let (xl, yl) = if algorithm == Algorithm::Fluo {
            ("Energy (eV)", "flattened μ(E)")
        } else {
            ("k (Å⁻¹)", "χ(k)·k²")
        };
        self.plot.set_graph_x_label(xl);
        self.plot.set_graph_y_label(yl, YAxis::Left);
        let weigh = |y: &[f64]| -> Vec<f64> {
            if algorithm == Algorithm::Fluo {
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
        let Some(c) = self.corrected(groups) else {
            ui.weak("Correct shows the measured and corrected spectra.");
            return;
        };
        let algorithm = self.settings.algorithm.label();
        ui.label(format!("{algorithm}: {}", c.report));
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
        (self.settings, self.given) = self.check_mcp(groups, a)?;
        self.open = true;
        self.correct(groups, fallback);
        let last = self.last(groups).ok_or("no correction")?;
        let c = last.result.as_ref().map_err(Clone::clone)?;
        let mut msg = format!(
            "{} on {} {} of {}: {}",
            self.settings.algorithm.label(),
            self.settings.absorber,
            self.settings.edge,
            self.settings.formula,
            c.report
        );
        if let Some(w) = &c.warning {
            msg.push_str(&format!("; {w}"));
        }
        let mut made = None;
        if a.make_group.unwrap_or(false) {
            let g = self.make_group(groups, fallback).ok_or("no correction")?;
            let g = g.map_err(|e| format!("{e}\n{msg}"))?;
            msg.push_str(&format!("; made {:?}", g.label));
            made = Some(g);
        }
        let of = self.settings.target.get(groups);
        msg.push_str(&e0_tails_beside(made.as_ref(), of));
        Ok((msg, made.map(GroupChange::Add).into_iter().collect()))
    }

    /// Every argument of a `self_absorption` call checked and the sample they
    /// come to, the window left as it is: the controls as the call leaves them.
    fn check_mcp(
        &self,
        groups: &Groups,
        a: &crate::mcp::SelfAbsArgs,
    ) -> Result<(Settings, Given), String> {
        let algorithm = match &a.algorithm {
            Some(name) => Algorithm::ALL
                .into_iter()
                .find(|x| x.name() == name.to_ascii_lowercase())
                .ok_or_else(|| {
                    format!("unknown algorithm {name:?}; fluo, booth, troger or atoms")
                })?,
            None => self.settings.algorithm,
        };
        let what = if algorithm == Algorithm::Fluo {
            "normalized μ(E)"
        } else {
            "χ(k)"
        };
        let kept = self.settings.target;
        let target = pick_or_kept(groups, &a.group, kept, true, algorithm.usable(), what)?;
        let edge = a.edge.as_ref().map(|e| e.to_ascii_uppercase());
        if let Some(e) = edge.as_ref().filter(|e| !EDGES.contains(&e.as_str())) {
            return Err(format!("unknown edge {e:?}; one of {EDGES:?}"));
        }
        if target.at(groups).is_none() {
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
        let mut settings = Settings {
            target,
            algorithm,
            ..self.settings.clone()
        };
        for (v, given, limit) in [
            (&mut settings.angle_in, &a.angle_in, ANGLE_IN),
            (&mut settings.angle_out, &a.angle_out, ANGLE_OUT),
            (&mut settings.density, &a.density, DENSITY),
            (&mut settings.thickness, &a.thickness, THICKNESS),
        ] {
            if let Some(x) = limit.check_opt(given)? {
                *v = x;
            }
        }
        let mut given = self.given.clone();
        if a.group.is_some() {
            // A pick guesses the absorber and edge, the same group's too.
            given.of = Pick::default();
        }
        given.describe(&self.db, groups, &mut settings);
        if let Some(f) = &a.formula {
            given.formula = Some(f.clone());
        }
        if a.absorber.is_some() || edge.is_some() {
            given.edge = Some((
                a.absorber.clone().unwrap_or(settings.absorber.clone()),
                edge.unwrap_or(settings.edge.clone()),
            ));
        }
        given.describe(&self.db, groups, &mut settings);
        settings.sample(&self.db)?;
        Ok((settings, given))
    }
}
