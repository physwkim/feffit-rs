//! The **Peak fit** window: Athena's fit of normalized XANES with steps and
//! peaks ([`peak_fit`]), one group or the checked groups in turn, each fit
//! starting from the last.

use std::path::Path;

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::xasdata::XasGroup;
use feffit::xasdata::process::peakfit::{Lineshape, PeakFit, PeakSpace, Shape, peak_fit};
use feffit::xasproc::mathutils::interp_linear;
use rsplot::YAxis;
use xraydb::XrayDb;

use crate::chi_io::one_line;
use crate::group_remap::{Failures, GroupRemap, Sources, reason};
use crate::group_tools::{group_combo, has_norm, pick, pick_each};
use crate::limit::free;
use crate::plot::{BLUE, BROWN, CYAN, GREEN, ORANGE, PINK, PURPLE, RED};

const COMPONENT_COLORS: [egui::Color32; 5] = [GREEN, PURPLE, CYAN, BROWN, PINK];

/// A lineshape of the window, and whether it is left out of the fit.
#[derive(Clone)]
struct Row {
    ls: Lineshape,
    exclude: bool,
}

/// The group a fit is of, by place, and what the fit depends on in it, to
/// see it changed under the window.
#[derive(PartialEq)]
struct Source {
    index: usize,
    label: String,
    n: usize,
    e0: Option<u64>,
}

impl Source {
    fn of(index: usize, g: &XasGroup) -> Self {
        Self {
            index,
            label: g.label.clone(),
            n: g.energy.len(),
            e0: g.e0.map(f64::to_bits),
        }
    }
}

/// The last fit (or sum) shown, and of which spectrum and range of its group.
struct Shown {
    source: Source,
    space: PeakSpace,
    range: (f64, f64),
    fit: PeakFit,
    fitted: bool,
}

/// One group of a fit of the checked groups.
struct SeqRow {
    /// The group's place; `None` once it was removed.
    group: Option<usize>,
    label: String,
    fit: Result<PeakFit, String>,
}

pub struct PeakFitWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    db: XrayDb,
    target: Option<usize>,
    space: PeakSpace,
    emin: f64,
    emax: f64,
    rows: Vec<Row>,
    added: usize,
    step: Shape,
    peak: Shape,
    components: bool,
    residual: bool,
    shown: Option<Shown>,
    sequence: Vec<SeqRow>,
    note: Option<String>,
    warnings: Vec<String>,
    failures: Failures,
    /// What the last Save… wrote, or why it did not.
    saved: Option<Result<String, String>>,
    dirty: bool,
}

/// Athena's start of a lineshape's 4th parameter; Pearson7's is lmfit's,
/// since at 0.5 lmfit's Pearson7 is zero everywhere.
fn fourth(shape: Shape) -> f64 {
    if shape == Shape::Pearson7 { 1.5 } else { 0.5 }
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
            target: None,
            space: PeakSpace::Flat,
            emin: -15.0,
            emax: 15.0,
            rows: Vec::new(),
            added: 0,
            step: Shape::Atan,
            peak: Shape::Gaussian,
            components: false,
            residual: false,
            shown: None,
            sequence: Vec::new(),
            note: None,
            warnings: Vec::new(),
            failures: Failures::default(),
            saved: None,
            dirty: true,
        }
    }

    pub fn remap_groups(&mut self, remap: GroupRemap) {
        self.target = self.target.and_then(|i| remap.index(i));
        self.shown = None;
        for r in &mut self.sequence {
            r.group = r.group.and_then(|i| remap.index(i));
        }
        self.failures.remap(remap);
        self.dirty = true;
    }

    /// The group at `i` changed: a fit of it, or a sequence through it (each
    /// fit starts from the one before), no longer holds.
    pub fn group_changed(&mut self, i: usize) {
        if self.shown.as_ref().is_some_and(|s| s.source.index == i) {
            self.shown = None;
            self.dirty = true;
        }
        if self.sequence.iter().any(|r| r.group == Some(i)) {
            self.sequence.clear();
        }
        self.failures.group_changed(i);
    }

    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
    }

    /// The core-hole width at the group's edge, Athena's start for a step's
    /// width; else Athena's peak width.
    fn step_width(&self, e0: Option<f64>) -> f64 {
        e0.and_then(|e0| crate::mback_ui::guess_edge(&self.db, e0))
            .and_then(|(sym, edge)| self.db.core_width(&sym, Some(&edge)).ok())
            .and_then(|m| m.into_values().next())
            .filter(|w| *w > 0.0)
            .unwrap_or(1.0)
    }

    /// A lineshape as Athena adds one: height 1, centre fixed (here at E0),
    /// a step as wide as the core hole, a peak 1 eV.
    fn new_row(&mut self, shape: Shape, e0: Option<f64>) -> Row {
        self.added += 1;
        self.row(shape, e0, self.added)
    }

    /// A row of `shape` at `e0`, the `n`th added, which its name counts.
    fn row(&self, shape: Shape, e0: Option<f64>, n: usize) -> Row {
        let width = if shape.is_step() {
            self.step_width(e0)
        } else {
            1.0
        };
        Row {
            ls: Lineshape {
                name: format!("{} {}", shape.label().to_lowercase(), n),
                shape,
                values: [1.0, e0.unwrap_or(0.0), width, fourth(shape)],
                fixed: [false, true, false, false],
            },
            exclude: false,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, groups: &[XasGroup], checked: &[usize]) {
        if !self.open {
            return;
        }
        if self.target.is_none() {
            self.target = groups.iter().position(has_norm);
        }
        let current = self
            .target
            .and_then(|i| Some(Source::of(i, groups.get(i)?)));
        let range = (self.emin, self.emax);
        if self.shown.as_ref().is_some_and(|s| {
            current.as_ref() != Some(&s.source) || s.space != self.space || s.range != range
        }) {
            self.shown = None;
            self.dirty = true;
        }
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
                        crate::window::panel_scroll().show(ui, |ui| {
                            self.controls(ui, groups, checked);
                        });
                    });
                crate::window::fill_with_footer(
                    ui,
                    "peak_fit",
                    self,
                    |s, ui| s.report(ui),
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

    fn controls(&mut self, ui: &mut egui::Ui, groups: &[XasGroup], checked: &[usize]) {
        if group_combo(ui, "Group", groups, &mut self.target, has_norm) {
            self.shown = None;
            self.dirty = true;
        }
        let e0 = self.target.and_then(|i| groups.get(i)).and_then(|g| g.e0);
        if let Some(e0) = e0 {
            ui.label(format!("Edge energy {e0:.2} eV"));
        }
        ui.horizontal(|ui| {
            ui.label("Fit to");
            ui.radio_value(&mut self.space, PeakSpace::Flat, "flattened");
            ui.radio_value(&mut self.space, PeakSpace::Norm, "normalized");
        });
        egui::Grid::new("peak_fit_range")
            .num_columns(2)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                for (name, v) in [
                    ("Fit range from", &mut self.emin),
                    ("Fit range to", &mut self.emax),
                ] {
                    let l = ui.label(name);
                    ui.add(egui::DragValue::new(v).speed(0.5).suffix(" eV"))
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
        let ready = self.target.is_some() && self.rows.iter().any(|r| !r.exclude);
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
        let marked: Vec<usize> = checked
            .iter()
            .copied()
            .filter(|&i| groups.get(i).is_some_and(has_norm))
            .collect();
        let can_seq = !marked.is_empty() && self.rows.iter().any(|r| !r.exclude);
        if ui
            .add_enabled(
                can_seq,
                egui::Button::new(format!("Fit {} checked group(s)", marked.len())),
            )
            .on_hover_text("Fit each checked group in turn, each starting from the last fit")
            .clicked()
        {
            self.fit_sequence(groups, &marked);
        }
        let fitted = self.shown.as_ref().is_some_and(|s| s.fitted);
        if ui
            .add_enabled(fitted, egui::Button::new("Save fit…"))
            .on_hover_text("Write the report and the data, fit, residual and each lineshape")
            .clicked()
        {
            self.save_dialog();
        }
        if let Some(n) = &self.note {
            ui.label(n);
        }
        for w in &self.warnings {
            ui.colored_label(ORANGE, w);
        }
        if let Some(e) = self.failures.text() {
            ui.colored_label(RED, e);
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
            let row = self.new_row(shape, e0);
            self.rows.push(row);
        }
        let mut remove = None;
        for (n, row) in self.rows.iter_mut().enumerate() {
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
                    egui::ComboBox::from_id_salt(("peak_fit_shape", n))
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
                    }
                    if ui.small_button("Remove").clicked() {
                        remove = Some(n);
                    }
                });
                egui::Grid::new(("peak_fit_row", n))
                    .num_columns(3)
                    .spacing([6.0, 2.0])
                    .show(ui, |ui| {
                        for i in 0..row.ls.shape.nparams() {
                            let l = ui.label(row.ls.shape.param_name(i));
                            ui.add(egui::DragValue::new(&mut row.ls.values[i]).speed(0.01))
                                .labelled_by(l.id);
                            ui.checkbox(&mut row.ls.fixed[i], "fix");
                            ui.end_row();
                        }
                    });
            });
        }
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

    /// Athena's checks before a fit, shown with its outcome; of `fitted`
    /// lineshapes only the values the fit was free to change.
    fn sanity(&self, e0: f64, lineshapes: &[Lineshape], fitted: bool) -> Vec<String> {
        let mut w = Vec::new();
        if !fitted && self.emin.abs() > 200.0 {
            w.push("The lower bound of the fit is very far from E0".to_owned());
        }
        if !fitted && self.emax.abs() > 200.0 {
            w.push("The upper bound of the fit is very far from E0".to_owned());
        }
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
            if asked(2) && ls.values[2] < 0.0 {
                w.push(format!("The width of {n} is negative."));
            } else if asked(2) && ls.values[2] == 0.0 && !ls.shape.is_step() {
                w.push(format!(
                    "The width of {n} is 0: a peak needs a width above 0."
                ));
            } else if ls.values[2] == 0.0 && !ls.fixed[2] {
                w.push(format!(
                    "The width of {n} is 0, a sharp step a fit may not widen: fix it, or start \
                     from a width above 0."
                ));
            }
            if asked(3) && ls.shape.nparams() == 4 && ls.values[3] < 0.0 {
                w.push(format!("The 4th parameter of {n} is negative."));
            }
        }
        w
    }

    /// The same checks of the values a fit of `g` ended at, which Athena makes
    /// when Fit is pressed again.
    fn check_fitted(&mut self, g: &XasGroup, out: &PeakFit) {
        let Some(e0) = g.e0 else { return };
        for w in self.sanity(e0, &out.lineshapes, true) {
            self.warnings
                .push(format!("After the fit of {}: {w}", g.label));
        }
    }

    /// Fit the picked group, or with `fit` false only sum the lineshapes.
    fn run(&mut self, groups: &[XasGroup], fit: bool) {
        self.dirty = true;
        self.failures.clear();
        self.note = None;
        self.saved = None;
        self.warnings.clear();
        self.sequence.clear();
        let Some((i, g)) = self.target.and_then(|i| Some((i, groups.get(i)?))) else {
            self.failures
                .add("pick a normalized group".to_owned(), Sources::default());
            return;
        };
        let (at, lineshapes) = self.included();
        self.warnings =
            g.e0.map_or_else(Vec::new, |e0| self.sanity(e0, &lineshapes, false));
        match peak_fit(g, self.space, self.emin, self.emax, &lineshapes, fit) {
            Ok(out) => {
                self.note = Some(if fit {
                    format!(
                        "Performed peak fitting on {} using {} lineshapes and {} variables",
                        g.label,
                        lineshapes.len(),
                        out.nvarys
                    )
                } else {
                    format!("Summed {} lineshapes on {}", lineshapes.len(), g.label)
                });
                if fit {
                    self.check_fitted(g, &out);
                    self.take_values(&at, &out);
                }
                self.shown = Some(Shown {
                    source: Source::of(i, g),
                    space: self.space,
                    range: (self.emin, self.emax),
                    fit: out,
                    fitted: fit,
                });
            }
            Err(e) => {
                self.shown = None;
                self.failures.add(
                    format!("{}: {}", g.label, reason(&g.label, &e)),
                    Sources::new([i]),
                );
            }
        }
    }

    /// A fit's values back into the rows it came from, as Athena shows them.
    fn take_values(&mut self, at: &[usize], out: &PeakFit) {
        for (&i, ls) in at.iter().zip(&out.lineshapes) {
            self.rows[i].ls.values = ls.values;
        }
    }

    /// Athena's "Fit marked": the groups in turn, each fit starting from the
    /// last good one; the rows and the plot keep the last.
    fn fit_sequence(&mut self, groups: &[XasGroup], which: &[usize]) {
        self.dirty = true;
        self.failures.clear();
        self.saved = None;
        self.sequence.clear();
        self.shown = None;
        let (at, mut start) = self.included();
        let first = which.first().and_then(|&i| groups.get(i)?.e0);
        self.warnings = first.map_or_else(Vec::new, |e0| self.sanity(e0, &start, false));
        let mut last = None;
        for (n, &i) in which.iter().enumerate() {
            let Some(g) = groups.get(i) else { continue };
            let fit = peak_fit(g, self.space, self.emin, self.emax, &start, true)
                .map_err(|e| reason(&g.label, &e));
            match &fit {
                Ok(out) => {
                    self.check_fitted(g, out);
                    start.clone_from(&out.lineshapes);
                    last = Some((i, out.clone()));
                }
                // Met on the groups before it too, whose fits it started from.
                Err(e) => self.failures.add(
                    format!("{}: {e}", g.label),
                    Sources::new(which[..=n].iter().copied()),
                ),
            }
            self.sequence.push(SeqRow {
                group: Some(i),
                label: g.label.clone(),
                fit,
            });
        }
        let good = self.sequence.iter().filter(|r| r.fit.is_ok()).count();
        self.note = Some(format!(
            "Fit {good} of {} group(s) in turn",
            self.sequence.len()
        ));
        if let Some((i, out)) = last {
            self.take_values(&at, &out);
            self.target = Some(i);
            self.shown = Some(Shown {
                source: Source::of(i, &groups[i]),
                space: self.space,
                range: (self.emin, self.emax),
                fit: out,
                fitted: true,
            });
        }
    }

    /// Athena's Reset: each height the data at its centre, a step as wide as
    /// the core hole, a peak 0.5 eV, the 4th parameter at its start, and the
    /// centre alone fixed.
    fn reset(&mut self, groups: &[XasGroup]) {
        self.shown = None;
        self.dirty = true;
        let g = self.target.and_then(|i| groups.get(i));
        let y = g.and_then(|g| match self.space {
            PeakSpace::Flat => g.flat.as_ref(),
            PeakSpace::Norm => g.norm.as_ref(),
        });
        let step = self.step_width(g.and_then(|g| g.e0));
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

    fn save_dialog(&mut self) {
        let Some(s) = &self.shown else { return };
        let name = s
            .source
            .label
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("_");
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("peak fit", &["peak"])
            .set_file_name(crate::outputs::plain_name(&format!("{name}.peak")))
            .save_file()
        {
            self.saved = Some(self.save_to(&path));
        }
    }

    /// The report as comments, then the columns.
    fn save_to(&self, path: &Path) -> Result<String, String> {
        let Some(s) = self.shown.as_ref().filter(|s| s.fitted) else {
            return Err("fit first".to_owned());
        };
        let mut text = format!("# peak fit of {}\n", one_line(&s.source.label));
        for line in s.fit.report().lines() {
            text.push_str(&format!("# {line}\n"));
        }
        text.push_str(&s.fit.columns());
        crate::outputs::write_named(path, &text)
            .map(|()| {
                format!(
                    "Saved the peak fit of {} to {}",
                    s.source.label,
                    path.display()
                )
            })
            .map_err(|e| format!("cannot write {}: {e}", path.display()))
    }

    fn rebuild_plot(&mut self, groups: &[XasGroup]) {
        self.plot.clear();
        let Some(s) = &self.shown else { return };
        let Some(g) = groups.get(s.source.index) else {
            return;
        };
        let y = match self.space {
            PeakSpace::Flat => g.flat.as_ref(),
            PeakSpace::Norm => g.norm.as_ref(),
        };
        let f = &s.fit;
        self.plot.set_graph_x_label("Energy (eV)");
        self.plot.set_graph_y_label(
            match self.space {
                PeakSpace::Flat => "flattened μ(E)",
                PeakSpace::Norm => "normalized μ(E)",
            },
            YAxis::Left,
        );
        let (lo, hi) = match (f.energy.first(), f.energy.last()) {
            (Some(&lo), Some(&hi)) => (lo - 10.0, hi + 10.0),
            _ => return,
        };
        if let Some(y) = y {
            let (e, v): (Vec<f64>, Vec<f64>) = g
                .energy
                .iter()
                .zip(y)
                .filter(|(e, _)| (lo..=hi).contains(*e))
                .map(|(e, v)| (*e, *v))
                .unzip();
            self.plot.add_curve_with_legend(&e, &v, BLUE, &g.label);
        }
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
        if let Some(e0) = g.e0 {
            self.plot
                .set_x_markers(&[e0 + self.emin, e0 + self.emax], RED);
        }
    }

    fn report(&mut self, ui: &mut egui::Ui) {
        ui.strong("Peak fit");
        match &self.shown {
            Some(s) => {
                ui.monospace(s.fit.report());
            }
            None => {
                ui.weak("Add a step or a peak, then Fit.");
            }
        }
        if self.sequence.is_empty() {
            return;
        }
        ui.separator();
        ui.strong("Checked groups");
        let (head, rows) = self.sequence_cells();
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
    }

    /// The fits of the checked groups: R-factor, reduced χ² and each varied
    /// value, a group a row.
    fn sequence_cells(&self) -> (Vec<String>, Vec<Vec<String>>) {
        let mut head: Vec<String> = ["group", "R-factor", "reduced chi-square"]
            .map(String::from)
            .into();
        let first = self.sequence.iter().find_map(|r| r.fit.as_ref().ok());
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
                head.push(format!("{} {}", ls.name, ls.shape.param_name(i)));
            }
        }
        let rows = self
            .sequence
            .iter()
            .map(|r| {
                let mut row = vec![r.label.clone()];
                match &r.fit {
                    Ok(f) => {
                        row.push(format!("{:.6}", f.rfactor));
                        row.push(format!("{:.6}", f.chi_reduced));
                        row.extend(
                            varied
                                .iter()
                                .map(|&(l, i)| format!("{:.4}", f.lineshapes[l].values[i])),
                        );
                    }
                    Err(e) => row.push(e.clone()),
                }
                row
            })
            .collect();
        (head, rows)
    }

    /// [`sequence_cells`](Self::sequence_cells) tab-separated, a group a line.
    fn sequence_table(&self) -> String {
        let (head, rows) = self.sequence_cells();
        std::iter::once(head)
            .chain(rows)
            .map(|r| r.join("\t"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// MCP `peak_fit`: the range, space and lineshapes, then the fit (or sum)
    /// of the group, or of `groups` in turn.
    pub fn apply_mcp(
        &mut self,
        groups: &[XasGroup],
        a: &crate::mcp::PeakFitArgs,
    ) -> Result<String, String> {
        let PeakCall {
            space,
            which,
            rows,
            fit,
        } = self.check_mcp(groups, a)?;
        let first = which[0];
        self.open = true;
        self.space = space;
        if let Some(v) = free(&a.emin, "the range fields take any energy") {
            self.emin = v;
        }
        if let Some(v) = free(&a.emax, "the range fields take any energy") {
            self.emax = v;
        }
        self.target = Some(first);
        if let Some((rows, added)) = rows {
            self.rows = rows;
            self.added = added;
        }
        let mut msg = if a.groups.is_some() {
            self.fit_sequence(groups, &which);
            let mut note = self.note.clone().unwrap_or_default();
            if let Some(e) = self.failures.joined("; ") {
                note.push_str(&format!("; not fitted: {e}"));
            }
            format!("{note}\n{}", self.sequence_table())
        } else {
            self.run(groups, fit);
            if let Some(e) = self.failures.text() {
                return Err(e);
            }
            let report = self
                .shown
                .as_ref()
                .map(|s| s.fit.report())
                .unwrap_or_default();
            format!("{}\n{report}", self.note.clone().unwrap_or_default())
        };
        for w in &self.warnings {
            msg.push_str(&format!("\nwarning: {w}"));
        }
        if let Some(p) = &a.save {
            let saved = self.save_to(p);
            self.saved = Some(saved.clone());
            msg.push('\n');
            msg.push_str(&saved?);
        }
        Ok(msg)
    }

    /// Every argument of a `peak_fit` call checked, the window left as it
    /// is.
    fn check_mcp(
        &self,
        groups: &[XasGroup],
        a: &crate::mcp::PeakFitArgs,
    ) -> Result<PeakCall, String> {
        let space = match a.space.as_deref() {
            None => self.space,
            Some("flat") => PeakSpace::Flat,
            Some("norm") => PeakSpace::Norm,
            Some(other) => return Err(format!("space {other:?}: give \"flat\" or \"norm\"")),
        };
        let which: Vec<usize> = match (&a.group, &a.groups) {
            (Some(_), Some(_)) => return Err("give group or groups, not both".to_owned()),
            (Some(l), None) => vec![pick(groups, l, has_norm, "normalized μ(E)")?],
            (None, Some(ls)) => pick_each(groups, ls, has_norm, "normalized μ(E)")?,
            (None, None) => self
                .target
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
                let e0 = groups[which[0]].e0;
                let mut added = self.added;
                let rows = list
                    .iter()
                    .map(|l| {
                        added += 1;
                        self.mcp_row(l, e0, added)
                    })
                    .collect::<Result<Vec<Row>, String>>()?;
                Some((rows, added))
            }
            None => None,
        };
        if rows
            .as_ref()
            .map_or(&self.rows, |(r, _)| r)
            .iter()
            .all(|r| r.exclude)
        {
            return Err("add a lineshape to fit".to_owned());
        }
        Ok(PeakCall {
            space,
            which,
            rows,
            fit,
        })
    }

    fn mcp_row(
        &self,
        l: &crate::mcp::LineshapeArg,
        e0: Option<f64>,
        n: usize,
    ) -> Result<Row, String> {
        let shape = parse_shape(&l.shape)?;
        let mut row = self.row(shape, e0, n);
        if let Some(n) = &l.name {
            row.ls.name.clone_from(n);
        }
        for (i, v) in [&l.height, &l.center, &l.width, &l.extra]
            .into_iter()
            .enumerate()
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
                row.ls.fixed[i] = true;
            }
        }
        row.exclude = l.exclude.unwrap_or(false);
        Ok(row)
    }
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
