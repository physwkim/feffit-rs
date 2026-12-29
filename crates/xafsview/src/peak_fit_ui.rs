//! The **Peak fit** window: Athena's fit of normalized XANES with steps and
//! peaks ([`peak_fit`]), one group or the checked groups in turn, each fit
//! starting from the last.

use std::path::Path;

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::digits::{statistic, value_and_error};
use feffit::xasdata::XasGroup;
use feffit::xasdata::process::peakfit::{Lineshape, PeakFit, PeakSpace, Shape, peak_fit};
use feffit::xasproc::mathutils::interp_linear;
use rsplot::YAxis;
use xraydb::XrayDb;

use crate::chi_io::one_line;
use crate::failures::{Failures, reason};
use crate::group_tools::{
    KeptE0Note, Pick, Said, e0_lines, e0_notes, has_norm, pick_each, pick_or_kept,
    show_kept_e0_notes, show_mark, without_inputs,
};
use crate::limit::free;
use crate::plot::{BLUE, BROWN, CYAN, GREEN, ORANGE, PINK, PURPLE, RED};
use crate::session::{Computed, Groups, Held, Input, Kept};
use crate::widgets::{Numbered, when_some};
use crate::work::{Made, Work};

mod saved;

const COMPONENT_COLORS: [egui::Color32; 5] = [GREEN, PURPLE, CYAN, BROWN, PINK];

/// A lineshape of the window, and whether it is left out of the fit.
#[derive(Clone)]
struct Row {
    ls: Lineshape,
    exclude: bool,
}

fn spectrum(g: &XasGroup, space: PeakSpace) -> Option<&Vec<f64>> {
    match space {
        PeakSpace::Flat => g.flat.as_ref(),
        PeakSpace::Norm => g.norm.as_ref(),
    }
}

/// Which spectrum of a group a fit takes, over which energies from E0.
#[derive(Clone, Copy, PartialEq)]
struct Region {
    space: PeakSpace,
    emin: f64,
    emax: f64,
}

impl std::fmt::Display for Region {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let space = match self.space {
            PeakSpace::Flat => "flattened",
            PeakSpace::Norm => "normalized",
        };
        write!(f, "{space} μ(E), {}…{} eV from E0", self.emin, self.emax)
    }
}

impl Region {
    fn fit(self, g: &XasGroup, ls: &[Lineshape], fit: bool) -> Result<PeakFit, String> {
        peak_fit(g, self.space, self.emin, self.emax, ls, fit).map_err(|e| reason(&g.label, &e))
    }
}

/// The last fit (or sum) of one group, shown until another group or region is
/// picked.
#[derive(Clone)]
struct Shown {
    group: Input,
    /// The groups fitted before it in turn, whose values it started from.
    before: Vec<Input>,
    /// The other groups of that run, which gave no fit.
    skipped: Vec<Input>,
    region: Region,
    fitted: bool,
    fit: PeakFit,
    e0: Option<f64>,
    /// The group's spectrum at the run, a little beyond the region.
    energy: Vec<f64>,
    mu: Vec<f64>,
}

impl Computed for Shown {
    fn used(&self) -> Vec<&Input> {
        self.before.iter().chain([&self.group]).collect()
    }

    fn skipped(&self) -> Vec<&Input> {
        self.skipped.iter().collect()
    }
}

impl Shown {
    fn new(groups: &Groups, i: usize, region: Region, fitted: bool, fit: PeakFit) -> Self {
        let g = &groups[i];
        let (energy, mu) = match (&fit.energy[..], spectrum(g, region.space)) {
            ([lo, .., hi], Some(y)) => {
                let shown = lo - 10.0..=hi + 10.0;
                let xy = g.energy.iter().zip(y);
                xy.filter(|(e, _)| shown.contains(*e)).unzip()
            }
            _ => Default::default(),
        };
        Self {
            group: groups.input(i),
            before: Vec::new(),
            skipped: Vec::new(),
            region,
            fitted,
            fit,
            e0: g.e0,
            energy,
            mu,
        }
    }

    fn note(&self) -> String {
        let n = self.fit.lineshapes.len();
        if self.fitted {
            format!(
                "Performed peak fitting on {} using {n} lineshapes and {} variables",
                self.group.label, self.fit.nvarys
            )
        } else {
            format!("Summed {n} lineshapes on {}", self.group.label)
        }
    }
}

/// One group of a fit of the checked groups.
#[derive(Clone)]
struct SeqRow {
    group: Input,
    fit: Result<PeakFit, String>,
}

/// The last fit of the checked groups in turn.
#[derive(Clone)]
struct Sequence {
    region: Region,
    rows: Vec<SeqRow>,
    /// The checked groups that are in no row, having no normalized μ(E).
    left_out: Vec<Input>,
    e0_notes: Vec<KeptE0Note>,
}

impl Computed for Sequence {
    fn used(&self) -> Vec<&Input> {
        self.rows.iter().map(|row| &row.group).collect()
    }

    fn skipped(&self) -> Vec<&Input> {
        self.left_out.iter().collect()
    }
}

impl Sequence {
    fn note(&self) -> String {
        format!(
            "Fit {} of {} group(s) in turn, {}{}",
            self.rows.iter().filter(|r| r.fit.is_ok()).count(),
            self.rows.len(),
            self.region,
            without_inputs(&self.left_out, "normalized μ(E)")
        )
    }
}

/// What a run is of.
#[derive(Clone, PartialEq)]
struct Setup {
    fitted: Fitted,
    region: Region,
    lineshapes: Vec<Lineshape>,
}

/// The groups of a run.
#[derive(Clone, PartialEq)]
enum Fitted {
    Target(Pick),
    /// The checked groups in turn.
    Checked,
}

/// What a run warned of, and why it failed.
#[derive(Clone)]
struct Remarks {
    warnings: Held<Vec<String>>,
    /// Each of the group it is of and those fitted before it.
    failures: Failures,
}

pub struct PeakFitWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    db: XrayDb,
    target: Pick,
    region: Region,
    rows: Vec<Numbered<Row>>,
    added: usize,
    step: Shape,
    peak: Shape,
    components: bool,
    residual: bool,
    shown: Kept<Shown>,
    sequence: Kept<Sequence>,
    /// With the setup as the run left it, its lineshapes at their fitted
    /// values.
    remarks: Said<Setup, Remarks>,
    /// What the last Save… wrote, or why it did not.
    saved: Option<Result<String, String>>,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

/// Athena's start of a lineshape's 4th parameter; Pearson7's is lmfit's,
/// since at 0.5 lmfit's Pearson7 is zero everywhere. It is 0 where a shape has
/// none, as a project reads it.
fn fourth(shape: Shape) -> f64 {
    match shape {
        Shape::Pearson7 => 1.5,
        shape if shape.nparams() > 3 => 0.5,
        _ => 0.0,
    }
}

fn parse_shape(s: &str) -> Result<Shape, String> {
    Shape::ALL
        .into_iter()
        .find(|x| x.name() == s || x.label().eq_ignore_ascii_case(s))
        .ok_or_else(|| {
            let names: Vec<&str> = Shape::ALL.iter().map(|x| x.name()).collect();
            format!("no lineshape {s:?}; lineshapes: {}", names.join(", "))
        })
}

impl Work for PeakFitWindow {
    fn work(&self, groups: &Groups) -> Vec<Made> {
        let fitted = match self.sequence.get(groups) {
            Some((s, _)) => s.rows.iter().filter(|row| row.fit.is_ok()).count(),
            None => usize::from(self.shown.get(groups).is_some_and(|(s, _)| s.fitted)),
        };
        vec![
            Made::Many(self.rows.len(), "peak-fit lineshape"),
            Made::OfGroups("the peak fit", fitted),
        ]
    }
}

impl PeakFitWindow {
    /// Build the window with its own plot (`PlotId` 14).
    pub fn new(render_state: &RenderState) -> Self {
        let mut plot = crate::plot::Plot::new(render_state, 14);
        plot.set_graph_title("Peak fit");
        plot.set_empty_hint("Pick a normalized group and add a lineshape.");
        Self {
            open: false,
            plot,
            db: XrayDb::new(),
            target: Pick::default(),
            region: Region {
                space: PeakSpace::Flat,
                emin: -15.0,
                emax: 15.0,
            },
            rows: Vec::new(),
            added: 0,
            step: Shape::Atan,
            peak: Shape::Gaussian,
            components: false,
            residual: false,
            shown: Kept::default(),
            sequence: Kept::default(),
            remarks: Said::default(),
            saved: None,
            dirty: true,
            drawn: 0,
        }
    }

    fn setup(&self, fitted: Fitted) -> Setup {
        Setup {
            fitted,
            region: self.region,
            lineshapes: self.included().1,
        }
    }

    fn remarks(&self) -> Option<&Remarks> {
        [Fitted::Target(self.target), Fitted::Checked]
            .into_iter()
            .find_map(|fitted| self.remarks.get(&self.setup(fitted)))
    }

    fn warnings(&self, groups: &Groups) -> &[String] {
        self.remarks()
            .and_then(|r| r.warnings.get(groups))
            .map_or(&[], Vec::as_slice)
    }

    fn failed(&self, groups: &Groups, sep: &str) -> Option<String> {
        self.remarks()?.failures.joined(groups, sep)
    }

    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
    }

    /// The core-hole width at the group's edge, Athena's start for a step's
    /// width; else Athena's peak width.
    fn step_width(&self, g: Option<&XasGroup>) -> f64 {
        g.and_then(|g| crate::edge::of_group(&self.db, g).ok())
            .and_then(|edge| self.db.core_width(&edge.element, Some(edge.label)).ok())
            .and_then(|m| m.into_values().next())
            .filter(|w| *w > 0.0)
            .unwrap_or(1.0)
    }

    /// A lineshape as Athena adds one: height 1, centre fixed (here at E0),
    /// a step as wide as the core hole, a peak 1 eV.
    fn new_row(&mut self, shape: Shape, g: Option<&XasGroup>) -> Row {
        self.added += 1;
        self.row(shape, g, self.added)
    }

    /// A row of `shape` at `g`'s E0, the `n`th added, which its name counts.
    fn row(&self, shape: Shape, g: Option<&XasGroup>, n: usize) -> Row {
        let width = if shape.is_step() {
            self.step_width(g)
        } else {
            1.0
        };
        Row {
            ls: Lineshape {
                name: format!("{} {}", shape.label().to_lowercase(), n),
                shape,
                values: [
                    1.0,
                    g.and_then(|g| g.e0).unwrap_or(0.0),
                    width,
                    fourth(shape),
                ],
                fixed: [false, true, false, false],
            },
            exclude: false,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, groups: &Groups, checked: &[usize]) {
        if !self.open {
            return;
        }
        if self.target.at(groups).is_none() {
            self.target = Pick::of(groups, groups.iter().position(has_norm));
        }
        if (self.shown.get(groups)).is_some_and(|(s, _)| s.region != self.region) {
            self.shown.clear();
            self.dirty = true;
        }
        self.dirty |= groups.written_since(&mut self.drawn);
        let mut open = self.open;
        crate::window::detached_panels(
            ctx,
            "peak_fit",
            "Peak fit",
            &mut open,
            [1000.0, 640.0],
            |ui| {
                egui::Panel::left("peak_fit_controls")
                    .resizable(true)
                    .default_size(380.0)
                    .show(ui, |ui| {
                        crate::window::panel_scroll(ui).show(ui, |ui| {
                            self.controls(ui, groups, checked);
                        });
                    });
                crate::window::fill_with_footer(
                    ui,
                    "peak_fit",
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
    }

    fn controls(&mut self, ui: &mut egui::Ui, groups: &Groups, checked: &[usize]) {
        if self.target.combo(ui, "Group", groups, has_norm) {
            self.shown.clear();
            self.dirty = true;
        }
        let e0 = self.target.get(groups).and_then(|g| g.e0);
        when_some(ui, e0, |ui, e0| ui.label(format!("Edge energy {e0:.2} eV")));
        ui.horizontal(|ui| {
            ui.label("Fit to");
            ui.radio_value(&mut self.region.space, PeakSpace::Flat, "flattened");
            ui.radio_value(&mut self.region.space, PeakSpace::Norm, "normalized");
        });
        egui::Grid::new("peak_fit_range")
            .num_columns(2)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                for (name, v) in [
                    ("Fit range from", &mut self.region.emin),
                    ("Fit range to", &mut self.region.emax),
                ] {
                    let l = ui.label(name);
                    ui.add(crate::widgets::number(v).speed(0.5).suffix(" eV"))
                        .labelled_by(l.id);
                    ui.end_row();
                }
            });
        ui.weak("Fit range: eV from E0.");
        ui.separator();
        if ui
            .checkbox(&mut self.components, "Plot components")
            .changed()
            | ui.checkbox(&mut self.residual, "Plot residual").changed()
        {
            self.dirty = true;
        }
        let ready = self.target.at(groups).is_some() && self.rows.iter().any(|r| !r.exclude);
        ui.horizontal(|ui| {
            if ui.add_enabled(ready, egui::Button::new("Fit")).clicked() {
                self.run(groups, true);
            }
            if ui
                .add_enabled(ready, egui::Button::new("Plot sum"))
                .on_hover_text("Plot the lineshapes as they are, without fitting")
                .clicked()
            {
                self.run(groups, false);
            }
            if ui
                .add_enabled(!self.rows.is_empty(), egui::Button::new("Reset"))
                .on_hover_text("Each height from the data at its centre; widths and fixes as Athena starts them")
                .clicked()
            {
                self.reset(groups);
            }
        });
        let marked = checked
            .iter()
            .filter(|&&i| groups.get(i).is_some_and(has_norm))
            .count();
        let can_seq = marked > 0 && self.rows.iter().any(|r| !r.exclude);
        if ui
            .add_enabled(
                can_seq,
                egui::Button::new(format!("Fit {marked} checked group(s)")),
            )
            .on_hover_text("Fit each checked group in turn, each starting from the last fit")
            .clicked()
        {
            self.fit_sequence(groups, checked);
        }
        let fitted = self.shown.get(groups).is_some_and(|(s, _)| s.fitted);
        if ui
            .add_enabled(fitted, egui::Button::new("Save fit…"))
            .on_hover_text("Write the report and the data, fit, residual and each lineshape")
            .clicked()
        {
            self.save_dialog(groups);
        }
        let in_turn = self.sequence.get(groups).map(|(s, _)| s.note());
        let note = in_turn.or_else(|| Some(self.shown.get(groups)?.0.note()));
        when_some(ui, note, |ui, note| ui.label(note));
        let warnings = Some(self.warnings(groups)).filter(|w| !w.is_empty());
        when_some(ui, warnings, |ui, warnings| {
            for w in warnings {
                ui.colored_label(ORANGE, w);
            }
        });
        when_some(ui, self.failed(groups, "\n"), |ui, e| {
            ui.colored_label(RED, e)
        });
        when_some(ui, self.saved.as_ref(), |ui, saved| match saved {
            Ok(n) => ui.label(n),
            Err(e) => ui.colored_label(RED, e),
        });
        ui.separator();
        let (steps, peaks): (Vec<Shape>, Vec<Shape>) =
            Shape::ALL.into_iter().partition(|s| s.is_step());
        let mut add = None;
        for (kind, what, list, sel) in [
            ("Step", "Add step", steps, &mut self.step),
            ("Peak", "Add peak", peaks, &mut self.peak),
        ] {
            ui.horizontal(|ui| {
                let l = ui.label(kind);
                egui::ComboBox::from_id_salt(what)
                    .selected_text(sel.label())
                    .show_ui(ui, |ui| {
                        for s in list {
                            ui.selectable_value(sel, s, s.label());
                        }
                    })
                    .response
                    .labelled_by(l.id);
                if ui.button(what).clicked() {
                    add = Some(*sel);
                }
            });
        }
        if let Some(shape) = add {
            let row = self.new_row(shape, self.target.get(groups));
            self.rows.push(Numbered::new(row));
        }
        let mut remove = None;
        Numbered::rows(&mut self.rows, ui, |ui, n, row| {
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    let l = ui.label("Name");
                    ui.add(egui::TextEdit::singleline(&mut row.ls.name).desired_width(140.0))
                        .labelled_by(l.id);
                    ui.checkbox(&mut row.exclude, "exclude");
                });
                ui.horizontal(|ui| {
                    let l = ui.label("Function");
                    let was = row.ls.shape;
                    egui::ComboBox::from_id_salt("peak_fit_shape")
                        .selected_text(row.ls.shape.label())
                        .show_ui(ui, |ui| {
                            for s in Shape::ALL {
                                ui.selectable_value(&mut row.ls.shape, s, s.label());
                            }
                        })
                        .response
                        .labelled_by(l.id);
                    // The 4th parameter means another thing in each shape.
                    if row.ls.shape != was {
                        row.ls.values[3] = fourth(row.ls.shape);
                        row.ls.fixed[3] &= row.ls.shape.nparams() > 3;
                    }
                    if ui.small_button("Remove").clicked() {
                        remove = Some(n);
                    }
                });
                egui::Grid::new("peak_fit_row")
                    .num_columns(3)
                    .spacing([6.0, 2.0])
                    .show(ui, |ui| {
                        for i in 0..row.ls.shape.nparams() {
                            let l = ui.label(row.ls.shape.param_name(i));
                            ui.add(crate::widgets::number(&mut row.ls.values[i]).speed(0.01))
                                .labelled_by(l.id);
                            ui.checkbox(&mut row.ls.fixed[i], "fix");
                            ui.end_row();
                        }
                    });
            });
        });
        if let Some(n) = remove {
            self.rows.remove(n);
        }
    }

    /// The lineshapes that take part, and their places among the rows.
    fn included(&self) -> (Vec<usize>, Vec<Lineshape>) {
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, r)| !r.exclude)
            .map(|(i, r)| (i, r.ls.clone()))
            .unzip()
    }

    /// Athena's checks before a fit, or with `fit` false before a sum, shown
    /// with its outcome.
    fn sanity(&self, e0: f64, lineshapes: &[Lineshape], fit: bool) -> Vec<String> {
        let mut w = Vec::new();
        if self.region.emin.abs() > 200.0 {
            w.push("The lower bound of the fit is very far from E0".to_owned());
        }
        if self.region.emax.abs() > 200.0 {
            w.push("The upper bound of the fit is very far from E0".to_owned());
        }
        let odd = Self::odd_values(e0, lineshapes, false).into_iter();
        // A sum is of these values; a fit goes on from them.
        w.extend(odd.map(|w| {
            if fit {
                format!("Starting values: {w}")
            } else {
                w
            }
        }));
        w
    }

    /// What is odd in the values of `lineshapes`; of `fitted` ones only those
    /// the fit was free to change.
    fn odd_values(e0: f64, lineshapes: &[Lineshape], fitted: bool) -> Vec<String> {
        let mut w = Vec::new();
        for ls in lineshapes {
            let n = &ls.name;
            let asked = |i: usize| !(fitted && ls.fixed[i]);
            if asked(1) && ls.values[1] < e0 - 30.0 {
                w.push(format!(
                    "The centroid of {n} appears to be well below the XANES data range."
                ));
            }
            if asked(1) && ls.values[1] > e0 + 200.0 {
                w.push(format!(
                    "The centroid of {n} appears to be well above the XANES data range."
                ));
            }
            if !fitted && ls.shape.is_step() && ls.values[2] == 0.0 && !ls.fixed[2] {
                w.push(format!(
                    "The width of {n} is 0, a sharp step a fit may not widen: fix it, or start \
                     from a width above 0."
                ));
            }
        }
        w
    }

    /// The same checks of the values a fit of `g` ended at, which Athena makes
    /// when Fit is pressed again, those it left on an end of their range, those
    /// that change nothing beside them, and whether its search gave up.
    fn check_fitted(g: &XasGroup, out: &PeakFit) -> Vec<String> {
        let mut wrong =
            g.e0.map_or_else(Vec::new, |e0| Self::odd_values(e0, &out.lineshapes, true));
        wrong.extend(out.at_ends().into_iter().map(|(l, i)| {
            let ls = &out.lineshapes[l];
            let error = if out.on_bound.contains(&(l, i)) {
                "it has no error"
            } else {
                "its error says little"
            };
            format!(
                "The {} of {} ran to the end of its range, {}: {error}.",
                ls.shape.param_name(i),
                ls.name,
                statistic(ls.values[i], 3)
            )
        }));
        wrong.extend(out.without_effect.iter().map(|&(l, i)| {
            let ls = &out.lineshapes[l];
            format!(
                "The {} of {} changes nothing in the fit beside a value at the end of its \
                 range: it has no error.",
                ls.shape.param_name(i),
                ls.name
            )
        }));
        wrong.extend(out.note());
        let after = |w| format!("After the fit of {}: {w}", g.label);
        wrong.into_iter().map(after).collect()
    }

    /// Fit the picked group, or with `fit` false only sum the lineshapes.
    fn run(&mut self, groups: &Groups, fit: bool) {
        self.dirty = true;
        self.saved = None;
        self.sequence.clear();
        self.shown.clear();
        self.remarks = Said::default();
        let Some(i) = self.target.at(groups) else {
            return;
        };
        let g = &groups[i];
        let (at, lineshapes) = self.included();
        let mut warnings =
            g.e0.map_or_else(Vec::new, |e0| self.sanity(e0, &lineshapes, fit));
        let mut failures = Failures::default();
        match self.region.fit(g, &lineshapes, fit) {
            Ok(out) => {
                if fit {
                    warnings.extend(Self::check_fitted(g, &out));
                    self.take_values(&at, &out);
                }
                self.shown = Kept::new(Shown::new(groups, i, self.region, fit, out));
            }
            Err(e) => failures.add(format!("{}: {e}", g.label), groups.stamps([i])),
        }
        let remarks = Remarks {
            warnings: Held::new(warnings, groups.stamps([i])),
            failures,
        };
        self.remarks = Said::new(self.setup(Fitted::Target(self.target)), remarks);
    }

    /// A fit's values back into the rows it came from, as Athena shows them.
    fn take_values(&mut self, at: &[usize], out: &PeakFit) {
        for (&i, ls) in at.iter().zip(&out.lineshapes) {
            self.rows[i].ls.values = ls.values;
        }
    }

    /// Athena's "Fit marked": the normalized groups in turn, each fit starting
    /// from the last good one; the rows and the plot keep the last.
    fn fit_sequence(&mut self, groups: &Groups, which: &[usize]) {
        self.dirty = true;
        self.saved = None;
        self.shown.clear();
        let (which, left_out): (Vec<usize>, Vec<usize>) =
            which.iter().partition(|&&i| has_norm(&groups[i]));
        let mut failures = Failures::default();
        let (at, mut start) = self.included();
        let first = which.first().and_then(|&i| groups.get(i)?.e0);
        let mut warnings = first.map_or_else(Vec::new, |e0| self.sanity(e0, &start, true));
        let mut last = None;
        let mut rows = Vec::new();
        // Each fit started from those of the groups before it.
        let from = |n: usize| groups.stamps(which[..=n].iter().copied());
        for (n, &i) in which.iter().enumerate() {
            let Some(g) = groups.get(i) else { continue };
            let fit = self.region.fit(g, &start, true);
            match &fit {
                Ok(out) => {
                    warnings.extend(Self::check_fitted(g, out));
                    start.clone_from(&out.lineshapes);
                    last = Some((n, out.clone()));
                }
                Err(e) => failures.add(format!("{}: {e} ({})", g.label, self.region), from(n)),
            }
            rows.push(SeqRow {
                group: groups.input(i),
                fit,
            });
        }
        if let Some((n, out)) = last {
            self.take_values(&at, &out);
            self.target = Pick::of(groups, Some(which[n]));
            let (before, failed): (Vec<_>, Vec<_>) = rows.iter().partition(|row| row.fit.is_ok());
            let before = before[..before.len() - 1].iter();
            let failed = failed.into_iter().map(|row| row.group.clone());
            self.shown = Kept::new(Shown {
                before: before.map(|row| row.group.clone()).collect(),
                skipped: failed.chain(groups.inputs(&left_out)).collect(),
                ..Shown::new(groups, which[n], self.region, true, out)
            });
        }
        let sequence = Sequence {
            region: self.region,
            rows,
            left_out: groups.inputs(&left_out),
            e0_notes: e0_notes(groups, which.iter().copied()),
        };
        self.sequence = Kept::new(sequence);
        let remarks = Remarks {
            warnings: Held::new(warnings, groups.stamps(which.iter().copied())),
            failures,
        };
        self.remarks = Said::new(self.setup(Fitted::Checked), remarks);
    }

    /// Athena's Reset: each height the data at its centre, a step as wide as
    /// the core hole, a peak 0.5 eV, the 4th parameter at its start, and the
    /// centre alone fixed.
    fn reset(&mut self, groups: &Groups) {
        self.shown.clear();
        self.dirty = true;
        let g = self.target.get(groups);
        let y = g.and_then(|g| spectrum(g, self.region.space));
        let step = self.step_width(g);
        for row in &mut self.rows {
            let ls = &mut row.ls;
            if let (Some(g), Some(y)) = (g, y) {
                ls.values[0] = interp_linear(&[ls.values[1]], &g.energy, y)[0];
            }
            ls.values[2] = if ls.shape.is_step() { step } else { 0.5 };
            ls.values[3] = fourth(ls.shape);
            ls.fixed = [false, true, false, false];
        }
    }

    fn save_dialog(&mut self, groups: &Groups) {
        let Some((s, _)) = self.shown.get(groups) else {
            return;
        };
        let name = s
            .group
            .label
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("_");
        if let Some(path) = crate::desktop::FileDialog::new()
            .add_filter("peak fit", &["peak"])
            .set_file_name(crate::outputs::plain_name(&format!("{name}.peak")))
            .save_file()
        {
            self.saved = Some(self.save_to(groups, &path));
        }
    }

    /// The report as comments, then the columns.
    fn save_to(&self, groups: &Groups, path: &Path) -> Result<String, String> {
        let Some((s, since)) = self.shown.get(groups).filter(|(s, _)| s.fitted) else {
            return Err("no fit to save".to_owned());
        };
        let label = &s.group.label;
        let mut text = format!("# peak fit of {}\n", one_line(label));
        if let Some(mark) = since.mark() {
            text.push_str(&format!("# {mark}\n"));
        }
        for line in s.fit.report().lines() {
            text.push_str(&format!("# {line}\n"));
        }
        text.push_str(&s.fit.columns());
        let written = crate::outputs::write_named(path, &text);
        let (path, tail) = (path.display(), since.tail());
        written
            .map(|()| format!("Saved the peak fit of {label} to {path}{tail}"))
            .map_err(|e| format!("cannot write {path}: {e}"))
    }

    fn rebuild_plot(&mut self, groups: &Groups) {
        self.plot.clear();
        self.plot.set_graph_title("Peak fit");
        let Some((s, since)) = self.shown.get(groups) else {
            return;
        };
        self.plot.set_graph_title(since.titled("Peak fit"));
        let f = &s.fit;
        self.plot.set_graph_x_label("Energy (eV)");
        self.plot.set_graph_y_label(
            match s.region.space {
                PeakSpace::Flat => "flattened μ(E)",
                PeakSpace::Norm => "normalized μ(E)",
            },
            YAxis::Left,
        );
        self.plot
            .add_curve_with_legend(&s.energy, &s.mu, BLUE, &s.group.label);
        let what = if s.fitted { "fit" } else { "sum" };
        self.plot
            .add_curve_with_legend(&f.energy, &f.model, ORANGE, what);
        if self.components {
            for (n, (c, ls)) in f.components.iter().zip(&f.lineshapes).enumerate() {
                let color = COMPONENT_COLORS[n % COMPONENT_COLORS.len()];
                self.plot
                    .add_curve_with_legend(&f.energy, c, color, &ls.name);
            }
        }
        if self.residual {
            self.plot
                .add_curve_with_legend(&f.energy, &f.residual, RED, "residual");
        }
        if let Some(e0) = s.e0 {
            self.plot
                .set_x_markers(&[e0 + s.region.emin, e0 + s.region.emax], RED);
        }
    }

    fn report(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        ui.strong("Peak fit");
        match self.shown.get(groups) {
            Some((s, since)) => {
                show_mark(ui, &since);
                ui.monospace(s.fit.report());
            }
            None => {
                ui.weak("Add a step or a peak, then Fit.");
            }
        }
        let Some((sequence, since)) = self.sequence.get(groups) else {
            return;
        };
        ui.separator();
        ui.strong("Checked groups");
        show_mark(ui, &since);
        let (head, rows) = sequence_cells(&sequence.rows);
        egui::ScrollArea::horizontal()
            .id_salt("peak_fit_sequence")
            .show(ui, |ui| {
                egui::Grid::new("peak_fit_sequence_grid")
                    .striped(true)
                    .show(ui, |ui| {
                        for h in &head {
                            ui.strong(h);
                        }
                        ui.end_row();
                        for row in &rows {
                            for c in row {
                                ui.monospace(c);
                            }
                            ui.end_row();
                        }
                    });
            });
        let target = |i| Some(i) == self.target.at(groups);
        show_kept_e0_notes(ui, groups, &sequence.e0_notes, target);
    }

    /// MCP `peak_fit`: the range, space and lineshapes, then the fit (or sum)
    /// of the group, or of `groups` in turn.
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        a: &crate::mcp::PeakFitArgs,
    ) -> Result<String, String> {
        let PeakCall {
            space,
            which,
            rows,
            fit,
        } = self.check_mcp(groups, a)?;
        self.open = true;
        self.region.space = space;
        if let Some(v) = free(&a.emin, "the range fields take any energy") {
            self.region.emin = v;
        }
        if let Some(v) = free(&a.emax, "the range fields take any energy") {
            self.region.emax = v;
        }
        self.target = Pick::of(groups, Some(which[0]));
        if let Some((rows, added)) = rows {
            Numbered::replace(&mut self.rows, rows, |a, b| a.ls.name == b.ls.name);
            self.added = added;
        }
        let mut msg = String::new();
        let mut none_fitted = false;
        if a.groups.is_some() {
            self.fit_sequence(groups, &which);
            if let Some((s, _)) = self.sequence.get(groups) {
                msg = s.note();
                if let Some(e) = self.failed(groups, "; ") {
                    msg.push_str(&format!("; not fitted: {e}"));
                }
                none_fitted = s.rows.iter().all(|r| r.fit.is_err());
                if !none_fitted {
                    msg.push_str(&format!("\n{}", sequence_table(&s.rows)));
                }
            }
        } else {
            self.run(groups, fit);
            if let Some(e) = self.failed(groups, "; ") {
                return Err(e);
            }
            if let Some((s, _)) = self.shown.get(groups) {
                msg = format!("{}\n{}", s.note(), s.fit.report());
            }
        }
        for w in self.warnings(groups) {
            msg.push_str(&format!("\nwarning: {w}"));
        }
        for line in e0_lines(which.iter().map(|&i| &groups[i])) {
            msg.push_str(&format!("\n{line}"));
        }
        if let Some(p) = &a.save {
            let saved = self.save_to(groups, p);
            self.saved = Some(saved.clone());
            let saved = saved.map_err(|e| format!("{e}\n{msg}"))?;
            msg.push_str(&format!("\n{saved}"));
        }
        if none_fitted { Err(msg) } else { Ok(msg) }
    }

    /// Every argument of a `peak_fit` call checked, the window left as it
    /// is.
    fn check_mcp(&self, groups: &Groups, a: &crate::mcp::PeakFitArgs) -> Result<PeakCall, String> {
        let space = match a.space.as_deref() {
            None => self.region.space,
            Some("flat") => PeakSpace::Flat,
            Some("norm") => PeakSpace::Norm,
            Some(other) => return Err(format!("space {other:?}: give \"flat\" or \"norm\"")),
        };
        let which: Vec<usize> = match (&a.group, &a.groups) {
            (Some(_), Some(_)) => return Err("give group or groups, not both".to_owned()),
            (None, Some(ls)) => pick_each(groups, ls, has_norm, "normalized μ(E)")?,
            (l, None) => pick_or_kept(groups, l, self.target, true, has_norm, "normalized μ(E)")?
                .at(groups)
                .or_else(|| groups.iter().position(has_norm))
                .into_iter()
                .collect(),
        };
        if which.is_empty() {
            return Err("pick a group with normalized μ(E)".to_owned());
        }
        let fit = a.fit.unwrap_or(true);
        if a.groups.is_some() && !fit {
            return Err("groups are fitted in turn: leave fit out".to_owned());
        }
        if a.save.is_some() && !fit {
            return Err("save writes a fit: leave fit out".to_owned());
        }
        if let Some(p) = &a.save {
            p.check_save()?;
        }
        let rows = match &a.lineshapes {
            Some(list) => {
                let first = &groups[which[0]];
                let mut added = self.added;
                let rows = list
                    .iter()
                    .map(|l| {
                        added += 1;
                        self.mcp_row(l, first, added)
                    })
                    .collect::<Result<Vec<Row>, String>>()?;
                Some((rows, added))
            }
            None => None,
        };
        let none = match &rows {
            Some((rows, _)) => rows.iter().all(|r| r.exclude),
            None => self.rows.iter().all(|r| r.exclude),
        };
        if none {
            return Err("add a lineshape to fit".to_owned());
        }
        Ok(PeakCall {
            space,
            which,
            rows,
            fit,
        })
    }

    fn mcp_row(&self, l: &crate::mcp::LineshapeArg, g: &XasGroup, n: usize) -> Result<Row, String> {
        let shape = parse_shape(&l.shape)?;
        let mut row = self.row(shape, Some(g), n);
        if let Some(n) = &l.name {
            row.ls.name.clone_from(n);
        }
        for (i, v) in [&l.height, &l.center, &l.width, &l.extra]
            .into_iter()
            .enumerate()
            .take(shape.nparams())
        {
            if let Some(v) = free(v, "a lineshape's fields take any number") {
                row.ls.values[i] = v;
            }
        }
        if let Some(fix) = &l.fix {
            row.ls.fixed = [false; 4];
            for f in fix {
                let i = ["height", "center", "width", "extra"]
                    .iter()
                    .position(|n| n == f)
                    .ok_or_else(|| format!("fix {f:?}: give height, center, width or extra"))?;
                row.ls.fixed[i] = i < shape.nparams();
            }
        }
        row.exclude = l.exclude.unwrap_or(false);
        Ok(row)
    }
}

/// The fits of the checked groups: R-factor, reduced χ² and each varied
/// value with its error, a group a row.
fn sequence_cells(sequence: &[SeqRow]) -> (Vec<String>, Vec<Vec<String>>) {
    let mut head: Vec<String> = ["group", "R-factor", "reduced chi-square"]
        .map(String::from)
        .into();
    let first = sequence.iter().find_map(|r| r.fit.as_ref().ok());
    let varied: Vec<(usize, usize)> = first.map_or_else(Vec::new, |f| {
        f.lineshapes
            .iter()
            .enumerate()
            .flat_map(|(l, ls)| {
                (0..ls.shape.nparams())
                    .filter(|&i| !ls.fixed[i])
                    .map(move |i| (l, i))
            })
            .collect()
    });
    if let Some(f) = first {
        for &(l, i) in &varied {
            let ls = &f.lineshapes[l];
            let value = format!("{} {}", ls.name, ls.shape.param_name(i));
            let error = format!("{value} error");
            head.extend([value, error]);
        }
    }
    let rows = sequence
        .iter()
        .map(|r| {
            let mut row = vec![r.group.label.clone()];
            match &r.fit {
                Ok(f) => {
                    row.push(statistic(f.rfactor, 6));
                    row.push(statistic(f.chi_reduced, 6));
                    row.extend(varied.iter().flat_map(|&(l, i)| {
                        let v = f.lineshapes[l].values[i];
                        let (v, e) = match f.errors[l][i] {
                            Some(e) => value_and_error(v, e, 4),
                            None => (statistic(v, 4), "—".to_owned()),
                        };
                        [v, e]
                    }));
                }
                Err(e) => row.push(e.clone()),
            }
            row
        })
        .collect();
    (head, rows)
}

/// [`sequence_cells`] tab-separated, a group a line.
fn sequence_table(sequence: &[SeqRow]) -> String {
    let (head, rows) = sequence_cells(sequence);
    std::iter::once(head)
        .chain(rows)
        .map(|r| r.join("\t"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A `peak_fit` call checked by [`PeakFitWindow::check_mcp`]: the space, the
/// groups (the first shown), the lineshapes given with the count of rows
/// added, and whether to fit.
struct PeakCall {
    space: PeakSpace,
    which: Vec<usize>,
    rows: Option<(Vec<Row>, usize)>,
    fit: bool,
}
