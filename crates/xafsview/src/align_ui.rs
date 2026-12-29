//! The **Align / Calibrate** window: Athena's alignment of data to a standard
//! by a fit of their derivatives ([`align_groups`]), of μ(E) or of the
//! reference foils measured with them, and its calibration of a group's
//! energy to a tabulated edge ([`calibrate_group`]).

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::digits::{given, statistic};
use feffit::xasdata::XasGroup;
use feffit::xasdata::batch::ReduceParams;
use feffit::xasdata::process::align::{
    AlignFit, AlignWith, Alignment, align_groups, apply_alignment, calibrate_group,
};
use feffit::xasdata::process::derivative_gaps;
use feffit::xasproc::mathutils::dmude;
use rsplot::YAxis;
use xraydb::XrayDb;

use crate::edge;
use crate::failures::{Failures, reason};
use crate::group_tools::{
    GroupChange, Marks, Pick, Reply, Report, Said, Worked, checked, group_checkboxes, group_row,
    pick_each, pick_or_kept, show_e0_notes, tails, without,
};
use crate::limit::free;
use crate::plot::{BLUE, BROWN, CYAN, GREEN, ORANGE, PINK, PURPLE, RED, gaps_line};
use crate::session::{Groups, Held};
use crate::widgets::when_some;

const PALETTE: [egui::Color32; 6] = [ORANGE, GREEN, PURPLE, CYAN, BROWN, PINK];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Align,
    Calibrate,
}

/// One data group's shift: as fitted, then as the user leaves it.
struct Row {
    shift: f64,
    fit: Option<Alignment>,
}

impl Row {
    /// The fit, while the shift is still the one it found.
    fn fit_kept(&self) -> Option<&Alignment> {
        self.fit.as_ref().filter(|f| f.shift == self.shift)
    }
}

/// What the shifts are fitted by.
#[derive(Clone, Copy, PartialEq)]
struct Fitting {
    with: AlignWith,
    standard: Pick,
    fit: AlignFit,
}

/// What a fit came to for one group, held by the standard and the group.
struct Found {
    group: Pick,
    row: Held<Result<Row, String>>,
}

enum Shifts {
    Fitted(Vec<Found>),
    /// With the groups checked then.
    Applied(Marks, Report),
}

/// What a group is calibrated by.
#[derive(Clone, Copy, PartialEq)]
struct Calibration {
    with: AlignWith,
    target: Pick,
    from: f64,
    to: f64,
}

/// What of a calibration was set by hand; the rest is read off the group.
#[derive(Default)]
struct Given {
    /// Less the group's energy shift: a point of the spectrum moves with it.
    from: Option<f64>,
    to: Option<f64>,
}

pub struct AlignWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    db: XrayDb,
    mode: Mode,
    standard: Pick,
    with: AlignWith,
    fit: AlignFit,
    data: Marks,
    shifts: Said<Fitting, Shifts>,
    target: Pick,
    given: Said<(AlignWith, Pick), Given>,
    /// With the settings as the calibration left them.
    calibrated: Said<Calibration, Result<String, Held<String>>>,
    /// Why the curves drawn have gaps.
    gaps: Vec<String>,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

impl Calibration {
    /// What was done, and `g` calibrated.
    fn run(&self, g: &XasGroup, fallback: &ReduceParams) -> Result<(String, XasGroup), String> {
        let mut g = g.clone();
        calibrate_group(&mut g, self.from, self.to, self.with, fallback)
            .map_err(|e| format!("{}: {}", g.label, reason(&g.label, &e)))?;
        let by = match self.with {
            AlignWith::Mu => "",
            AlignWith::Reference => " by its foil",
        };
        let note = format!(
            "{} calibrated{by}: {} → {} eV, shift {:+.3} eV",
            g.label,
            given(self.from, format!("{:.2}", self.from)),
            self.to,
            self.to - self.from
        );
        Ok((note, g))
    }
}

impl AlignWindow {
    /// Build the window with its own plot (`PlotId` 10).
    pub fn new(render_state: &RenderState) -> Self {
        let mut plot = crate::plot::Plot::new(render_state, 10);
        plot.set_graph_title("Align");
        plot.set_empty_hint("Pick a standard and the data to align.");
        Self {
            open: false,
            plot,
            db: XrayDb::new(),
            mode: Mode::Align,
            standard: Pick::default(),
            with: AlignWith::Mu,
            fit: AlignFit::default(),
            data: Marks::default(),
            shifts: Said::default(),
            target: Pick::default(),
            given: Said::default(),
            calibrated: Said::default(),
            gaps: Vec::new(),
            dirty: true,
            drawn: 0,
        }
    }

    fn fitting(&self) -> Fitting {
        Fitting {
            with: self.with,
            standard: self.standard,
            fit: self.fit,
        }
    }

    /// How `g`, the group picked, is calibrated: from its edge to the
    /// tabulated energy of that edge, where no other is given.
    fn calibration(&self, g: &XasGroup) -> Result<Calibration, String> {
        let (_, e0) = self.with.edge(g).map_err(|e| e.to_string())?;
        let given = self.given.get(&(self.with, self.target));
        Ok(Calibration {
            with: self.with,
            target: self.target,
            from: given
                .and_then(|v| v.from)
                .map_or(e0, |from| from + g.energy_shift),
            to: given
                .and_then(|v| v.to)
                .or_else(|| Some(edge::of_spectrum(&self.db, g, self.with).ok()?.energy))
                .unwrap_or(e0),
        })
    }

    /// What the fit came to for the groups checked as data, each with its
    /// place.
    fn found(&self, groups: &Groups) -> Vec<(usize, &Result<Row, String>)> {
        let Some(Shifts::Fitted(found)) = self.shifts.get(&self.fitting()) else {
            return Vec::new();
        };
        let data = self.data_groups(groups);
        found
            .iter()
            .filter_map(|f| Some((f.group.at(groups)?, f.row.get(groups)?)))
            .filter(|(i, _)| data.contains(i))
            .collect()
    }

    fn rows(&self, groups: &Groups) -> Vec<(usize, &Row)> {
        self.found(groups)
            .into_iter()
            .filter_map(|(i, r)| Some((i, r.as_ref().ok()?)))
            .collect()
    }

    /// Why each group not aligned was not.
    fn not_aligned(&self, groups: &Groups) -> Vec<&str> {
        self.found(groups)
            .into_iter()
            .filter_map(|(_, r)| Some(r.as_ref().err()?.as_str()))
            .collect()
    }

    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
    }

    fn usable(&self) -> impl Fn(&XasGroup) -> bool + use<> {
        let with = self.with;
        move |g| with.spectrum(g).is_some()
    }

    fn data_groups(&self, groups: &Groups) -> Vec<usize> {
        let standard = self.standard.at(groups);
        let mut data = checked(groups, &self.data, self.usable());
        data.retain(|&i| Some(i) != standard);
        data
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
            "align",
            "Align / Calibrate",
            &mut open,
            [880.0, 580.0],
            |ui| {
                egui::Panel::left("align_controls")
                    .resizable(true)
                    .default_size(300.0)
                    .show(ui, |ui| {
                        crate::window::panel_scroll(ui)
                            .show(ui, |ui| out.extend(self.controls(ui, groups, fallback)));
                    });
                crate::window::fill_with_footer(
                    ui,
                    "align",
                    self,
                    |s, ui| {
                        s.redraw(groups);
                        s.report(ui, groups);
                    },
                    |s, ui| {
                        s.redraw(groups);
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
    ) -> Vec<GroupChange> {
        ui.horizontal(|ui| {
            self.dirty |= ui
                .selectable_value(&mut self.mode, Mode::Align, "Align")
                .clicked();
            self.dirty |= ui
                .selectable_value(&mut self.mode, Mode::Calibrate, "Calibrate")
                .clicked();
        });
        ui.horizontal(|ui| {
            ui.label("Compare:");
            let mut changed = ui
                .selectable_value(&mut self.with, AlignWith::Mu, "μ(E)")
                .clicked();
            changed |= ui
                .selectable_value(&mut self.with, AlignWith::Reference, "reference")
                .on_hover_text(
                    "The reference foil measured with each scan: ln(Iₜ/I_ref), or an \
                     Athena 'Ref' record. Each group moves with its foil.",
                )
                .clicked();
            self.dirty |= changed;
        });
        ui.separator();
        let usable = self.usable();
        let mut out = Vec::new();
        match self.mode {
            Mode::Align => {
                ui.label(
                    "Fit each group's dμ/dE, shifted and scaled, to the standard's \
                     over the range about the standard's E₀.",
                );
                self.dirty |= self.fit_controls(ui);
                let about = Some(self.with);
                self.dirty |= self
                    .standard
                    .combo_about(ui, "Standard", groups, &usable, about);
                ui.label("Align:");
                let why = match self.with {
                    AlignWith::Mu => "no μ(E)",
                    AlignWith::Reference => "no reference foil: pick I_ref when opening the file",
                };
                self.dirty |= group_checkboxes(ui, groups, &mut self.data, &usable, why);
                ui.separator();
                let can =
                    self.standard.at(groups).is_some() && !self.data_groups(groups).is_empty();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(can, egui::Button::new("Fit shifts"))
                        .clicked()
                    {
                        self.fit(groups);
                    }
                    if ui
                        .add_enabled(
                            !self.rows(groups).is_empty(),
                            egui::Button::new("Apply shifts"),
                        )
                        .clicked()
                    {
                        out = self.apply(groups, fallback).0;
                    }
                });
                for e in self.not_aligned(groups) {
                    ui.colored_label(RED, e);
                }
                if let Some(Shifts::Applied(data, report)) = self.shifts.get(&self.fitting())
                    && *data == self.data
                {
                    report.show(ui, groups);
                }
            }
            Mode::Calibrate => {
                ui.label(match self.with {
                    AlignWith::Mu => {
                        "Move a point on the edge to the tabulated edge energy; it becomes E₀."
                    }
                    AlignWith::Reference => {
                        "Move a point on the foil's edge to the foil's tabulated edge energy; \
                         it becomes the foil's E₀, and the group moves with it and keeps its \
                         E₀ setting."
                    }
                });
                self.dirty |= self.target.combo_about(ui, "Group", groups, &usable, None);
                let target = self.target.get(groups);
                let edge = target.and_then(|g| Some((g, self.calibration(g).ok()?)));
                let given = self.given.at((self.with, self.target));
                ui.horizontal(|ui| {
                    let l = ui.label("from (eV)");
                    let Some((g, Calibration { mut from, .. })) = edge else {
                        ui.weak("no edge found");
                        return;
                    };
                    if ui
                        .add(crate::widgets::number(&mut from).speed(0.1))
                        .labelled_by(l.id)
                        .changed()
                    {
                        given.from = Some(from - g.energy_shift);
                        self.dirty = true;
                    }
                });
                let at = self.target.at(groups).filter(|_| given.from.is_none());
                show_e0_notes(ui, "from", groups, at, self.with);
                when_some(ui, edge, |ui, (g, Calibration { mut to, .. })| {
                    ui.horizontal(|ui| {
                        let l = ui.label("to (eV)");
                        if ui
                            .add(crate::widgets::number(&mut to).speed(0.1))
                            .labelled_by(l.id)
                            .changed()
                        {
                            given.to = Some(to);
                            self.dirty = true;
                        }
                        let own = edge::of_spectrum(&self.db, g, self.with).ok();
                        let own = own.filter(|edge| edge.energy == to);
                        if let Some(edge) = own.or_else(|| edge::tabulated_at(&self.db, to)) {
                            ui.weak(edge.to_string());
                        }
                    });
                });
                if ui
                    .add_enabled(edge.is_some(), egui::Button::new("Calibrate"))
                    .clicked()
                {
                    out.extend(self.calibrate(groups, fallback).ok().map(|(_, g)| g));
                }
                let now = target.and_then(|g| self.calibration(g).ok());
                match now.and_then(|now| self.calibrated.get(&now)) {
                    Some(Ok(note)) => {
                        ui.label(note);
                    }
                    Some(Err(e)) => {
                        if let Some(e) = e.get(groups) {
                            ui.colored_label(RED, e);
                        }
                    }
                    None => {}
                }
            }
        }
        out
    }

    /// The fit range and smoothing; true when either changed.
    fn fit_controls(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            let l = ui.label("Fit from");
            changed |= ui
                .add(crate::widgets::number(&mut self.fit.range.0).speed(0.5))
                .labelled_by(l.id)
                .changed();
            let l = ui.label("to");
            changed |= ui
                .add(crate::widgets::number(&mut self.fit.range.1).speed(0.5))
                .labelled_by(l.id)
                .changed();
            ui.label("eV");
        })
        .response
        .on_hover_text(
            "Athena's range is −20 to +50 eV. A foil whose signal carries the \
             sample's edge needs the range to end before that edge.",
        );
        changed |= ui
            .checkbox(&mut self.fit.smooth, "Smoothed derivative")
            .on_hover_text(
                "Savitzky–Golay, 31 points, order 4, on both derivatives: Athena's \
                 'smoothed deriv(E)', its default.",
            )
            .changed();
        changed
    }

    fn fit(&mut self, groups: &Groups) {
        self.dirty = true;
        let Some(si) = self.standard.at(groups) else {
            return;
        };
        let s = &groups[si];
        let found = self.data_groups(groups).into_iter().map(|i| {
            let g = &groups[i];
            let row = align_groups(s, g, self.with, &self.fit)
                .map(|fit| Row {
                    shift: fit.shift,
                    fit: Some(fit),
                })
                .map_err(|e| format!("{}: {}", g.label, reason(&g.label, &e)));
            Found {
                group: Pick::of(groups, Some(i)),
                row: Held::new(row, groups.stamps([si, i])),
            }
        });
        let found = Shifts::Fitted(found.collect());
        self.shifts = Said::new(self.fitting(), found);
    }

    /// Shift each row's group by its shift: the group is computed again with
    /// its settings, its E0 where they put it. A fitted shift keeps its
    /// uncertainty; one edited by hand has none, as Athena zeroes it. Also
    /// returns what was not shifted, for the reply.
    fn apply(
        &mut self,
        groups: &Groups,
        fallback: &ReduceParams,
    ) -> (Vec<GroupChange>, Option<String>) {
        let mut out = Vec::new();
        let mut done = Vec::new();
        let mut failures = Failures::default();
        for (i, r) in self.rows(groups) {
            let mut g = groups[i].clone();
            let error = r.fit_kept().and_then(|f| f.delta_shift);
            match apply_alignment(&mut g, r.shift, error, fallback) {
                Ok(()) => {
                    done.push(format!("{} {:+.3} eV", g.label, r.shift));
                    out.push(GroupChange::Replace(i, g));
                }
                Err(e) => failures.add(format!("{}: {e}", g.label), groups.stamps([i])),
            }
        }
        self.dirty = true;
        let report = Report {
            done: (!done.is_empty()).then(|| format!("shifted {}", done.join(", "))),
            undone: "not shifted",
            failures,
        };
        let failed = report.failed(groups);
        let applied = Shifts::Applied(self.data.clone(), report);
        self.shifts = Said::new(self.fitting(), applied);
        (out, failed)
    }

    /// Calibrate the group picked; returns what was done with the group.
    fn calibrate(
        &mut self,
        groups: &Groups,
        fallback: &ReduceParams,
    ) -> Result<(String, GroupChange), String> {
        self.dirty = true;
        let i = self.target.at(groups).ok_or("pick a group to calibrate")?;
        let settings = self.calibration(&groups[i])?;
        match settings.run(&groups[i], fallback) {
            Ok((note, g)) => {
                // The point moved is the edge now.
                self.given.at((self.with, self.target)).from = None;
                let from = settings.to;
                let done = Calibration { from, ..settings };
                self.calibrated = Said::new(done, Ok(note.clone()));
                Ok((note, GroupChange::Replace(i, g)))
            }
            Err(e) => {
                let held = Held::new(e.clone(), groups.stamps([i]));
                self.calibrated = Said::new(settings, Err(held));
                Err(e)
            }
        }
    }

    /// The curve drawn of `g`, and where it has gaps.
    fn curve(&self, g: &XasGroup) -> Option<(Vec<f64>, Option<String>)> {
        let mu = self.with.spectrum(g)?;
        let y = match self.mode {
            Mode::Align => self.fit.derivative(&mu, &g.energy).ok()?,
            Mode::Calibrate => dmude(&mu, &g.energy),
        };
        Some((y, derivative_gaps(&g.label, &g.energy, &mu)))
    }

    /// What a reply adds on the gaps the graph has once `changes` are made. It
    /// says that they are the graph's: no shift is found from a curve with one.
    fn gaps_after(&self, groups: &Groups, changes: &[GroupChange]) -> String {
        let (first, data) = match self.mode {
            Mode::Align => (self.standard, self.data_groups(groups)),
            Mode::Calibrate => (self.target, Vec::new()),
        };
        let gaps = first.at(groups).into_iter().chain(data).filter_map(|i| {
            let changed = changes.iter().find_map(|c| match c {
                GroupChange::Replace(at, g) if *at == i => Some(g),
                _ => None,
            });
            self.curve(changed.unwrap_or(&groups[i]))?.1
        });
        let line = gaps_line(&gaps.collect::<Vec<_>>());
        tails(Vec::from_iter(
            line.map(|gaps| format!("in the graph {gaps}")),
        ))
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
        self.plot.set_graph_x_label("Energy (eV)");
        let fit = self.fit;
        match self.mode {
            Mode::Align => {
                self.plot.set_graph_title("Align");
                self.plot.set_graph_y_label(
                    if fit.smooth {
                        "smoothed dμ/dE"
                    } else {
                        "dμ/dE"
                    },
                    YAxis::Left,
                );
                if let Some(s) = self.standard.get(groups)
                    && let Some((y, gaps)) = self.curve(s)
                {
                    self.gaps.extend(gaps);
                    self.plot
                        .add_curve_with_legend(&s.energy, &y, BLUE, s.label.clone());
                    if let Ok((_, e0)) = self.with.edge(s) {
                        self.plot
                            .set_x_markers(&[e0 + fit.range.0, e0 + fit.range.1], RED);
                    }
                }
                let shifts: Vec<(usize, f64)> = self
                    .rows(groups)
                    .iter()
                    .map(|(i, r)| (*i, r.shift))
                    .collect();
                for (n, i) in self.data_groups(groups).into_iter().enumerate() {
                    let shift = shifts.iter().find(|(at, _)| *at == i);
                    let shift = shift.map_or(0.0, |(_, shift)| *shift);
                    if let Some((y, gaps)) = self.curve(&groups[i]) {
                        self.gaps.extend(gaps);
                        let x: Vec<f64> = groups[i].energy.iter().map(|e| e + shift).collect();
                        let label = if shift == 0.0 {
                            groups[i].label.clone()
                        } else {
                            format!("{} {shift:+.3} eV", groups[i].label)
                        };
                        self.plot
                            .add_curve_with_legend(&x, &y, PALETTE[n % PALETTE.len()], label);
                    }
                }
            }
            Mode::Calibrate => {
                self.plot.set_graph_title("Calibrate");
                self.plot.set_graph_y_label("dμ/dE", YAxis::Left);
                if let Some(g) = self.target.get(groups)
                    && let Some((y, gaps)) = self.curve(g)
                {
                    self.gaps.extend(gaps);
                    self.plot
                        .add_curve_with_legend(&g.energy, &y, BLUE, g.label.clone());
                    if let Ok(c) = self.calibration(g) {
                        self.plot.set_x_markers(&[c.from, c.to], RED);
                    }
                }
            }
        }
    }

    fn report(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        if let Some(gaps) = gaps_line(&self.gaps) {
            ui.colored_label(ORANGE, gaps);
        }
        if self.mode == Mode::Calibrate {
            ui.weak("The red lines mark the point moved and where it goes.");
            return;
        }
        ui.strong("Shifts");
        ui.weak("The red lines mark the fit range.");
        if self.rows(groups).is_empty() {
            ui.weak("Fit shifts fills this table; each shift can be edited before Apply.");
            return;
        }
        let data = self.data_groups(groups);
        let fitting = self.fitting();
        let Some(Shifts::Fitted(found)) = self.shifts.get_mut(&fitting) else {
            return;
        };
        let mut edited = false;
        let mut notes = Vec::new();
        egui::Grid::new("align_rows").striped(true).show(ui, |ui| {
            ui.label("group");
            ui.label("shift (eV)");
            ui.label("±");
            ui.label("scale");
            ui.end_row();
            for f in found {
                let Some(i) = f.group.at(groups).filter(|i| data.contains(i)) else {
                    continue;
                };
                let Some(Ok(r)) = f.row.get_mut(groups) else {
                    continue;
                };
                let l = ui.label(&groups[i].label);
                let mut shift = r.shift;
                let field = crate::widgets::number(&mut shift)
                    .speed(0.01)
                    .fixed_decimals(4);
                if group_row(ui, groups, i, |ui| ui.add(field))
                    .labelled_by(l.id)
                    .changed()
                {
                    r.shift = shift;
                    edited = true;
                }
                let fit = r.fit_kept();
                ui.monospace(statistic(fit.and_then(|f| f.delta_shift), 4));
                ui.monospace(fit.map_or("—".to_owned(), |f| statistic(f.scale, 4)));
                for note in fit.map_or_else(Vec::new, Alignment::notes) {
                    notes.push(format!("{}: {note}", groups[i].label));
                }
                ui.end_row();
            }
        });
        for note in notes {
            ui.colored_label(ORANGE, note);
        }
        self.dirty |= edited;
    }

    /// MCP `align`: in mode "align", the standard, the comparison and the
    /// data, a fit, then (unless `apply` is false) the shifts applied; in mode
    /// "calibrate", the group, from and to, then the calibration.
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        fallback: &ReduceParams,
        a: &crate::mcp::AlignArgs,
    ) -> Reply {
        let AlignCall {
            with,
            range,
            mode,
            standard,
            data,
            target,
        } = self.check_mcp(groups, a)?;
        self.open = true;
        self.dirty = true;
        self.with = with;
        self.fit.range = range;
        self.fit.smooth = a.smooth.unwrap_or(self.fit.smooth);
        self.mode = mode;
        match mode {
            Mode::Align => {
                self.standard = standard;
                self.data = data;
                self.fit(groups);
                let table: Vec<String> = self
                    .rows(groups)
                    .into_iter()
                    .map(|(i, r)| {
                        let f = r.fit.as_ref();
                        format!(
                            "{}: shift {:+.4} ± {} eV, scale {}{}",
                            groups[i].label,
                            r.shift,
                            statistic(f.and_then(|f| f.delta_shift), 4),
                            f.map_or("—".to_owned(), |f| statistic(f.scale, 4)),
                            tails(f.map_or_else(Vec::new, Alignment::notes)),
                        )
                    })
                    .collect();
                let mut msg = table.join("; ");
                let failed = self.not_aligned(groups);
                if !failed.is_empty() {
                    msg.push_str(&format!("; not aligned: {}", failed.join("\n")));
                }
                msg += &left_out(groups, with, &self.data, self.standard);
                let found = !table.is_empty();
                let apply = a.apply.unwrap_or(true);
                let (out, failed) = if found && apply {
                    self.apply(groups, fallback)
                } else {
                    (Vec::new(), None)
                };
                if let Some(e) = failed {
                    msg.push_str(&format!("; {e}"));
                }
                msg += &self.gaps_after(groups, &out);
                let worked = Worked::on(msg, with, standard.get(groups));
                if found && !apply {
                    return Ok(worked.alone());
                }
                worked.with_changes(out)
            }
            Mode::Calibrate => {
                self.target = target;
                if a.group.is_some() {
                    // A pick is of its edge, the same group's too.
                    self.given = Said::default();
                }
                let shift = target.get(groups).map_or(0.0, |g| g.energy_shift);
                let given = self.given.at((with, target));
                if let Some(v) = free(&a.from, "the from field takes any energy") {
                    given.from = Some(v - shift);
                }
                if let Some(v) = free(&a.to, "the to field takes any energy") {
                    given.to = Some(v);
                }
                let from_e0 = target.get(groups).filter(|_| given.from.is_none());
                let (note, g) = self
                    .calibrate(groups, fallback)
                    .map_err(|e| e + &self.gaps_after(groups, &[]))?;
                let changes = vec![g];
                let note = note + &self.gaps_after(groups, &changes);
                Worked::on(note, with, from_e0).with_changes(changes)
            }
        }
    }

    /// Every argument of an `align` call checked, the window left as it is.
    fn check_mcp(&self, groups: &Groups, a: &crate::mcp::AlignArgs) -> Result<AlignCall, String> {
        let with = match a.compare.as_deref() {
            None => self.with,
            Some("mu") => AlignWith::Mu,
            Some("reference") => AlignWith::Reference,
            Some(other) => return Err(format!("unknown compare {other:?}; mu or reference")),
        };
        let usable = move |g: &XasGroup| with.spectrum(g).is_some();
        let what = with.what();
        let mode = match a.mode.as_deref().unwrap_or("align") {
            "align" => Mode::Align,
            "calibrate" => Mode::Calibrate,
            other => return Err(format!("unknown mode {other:?}; align or calibrate")),
        };
        let any = "the range fields take any energy";
        let range = (
            free(&a.emin, any).unwrap_or(self.fit.range.0),
            free(&a.emax, any).unwrap_or(self.fit.range.1),
        );
        let (standard, data, target) = match mode {
            Mode::Align => {
                let standard =
                    pick_or_kept(groups, &a.standard, self.standard, true, usable, what)?;
                let data = match &a.data {
                    Some(labels) => Marks::of(groups, pick_each(groups, labels, usable, what)?),
                    None => self.data.clone(),
                };
                let Some(s) = standard.at(groups) else {
                    return Err("pick a standard".to_owned());
                };
                if checked(groups, &data, usable).iter().all(|&i| i == s) {
                    let left_out = left_out(groups, with, &data, standard);
                    return Err(format!("pick the data to align{left_out}"));
                }
                if range.0 >= range.1 {
                    return Err("give emin below emax".to_owned());
                }
                (standard, data, self.target)
            }
            Mode::Calibrate => {
                let target = pick_or_kept(groups, &a.group, self.target, true, usable, what)?;
                let Some(g) = target.get(groups) else {
                    return Err("pick a group to calibrate".to_owned());
                };
                with.edge(g).map_err(|_| "no edge found to calibrate")?;
                (self.standard, self.data.clone(), target)
            }
        };
        Ok(AlignCall {
            with,
            range,
            mode,
            standard,
            data,
            target,
        })
    }
}

/// What a reply adds on the marked data without the spectrum compared.
fn left_out(groups: &Groups, with: AlignWith, data: &Marks, standard: Pick) -> String {
    let mut left_out = checked(groups, data, |g| with.spectrum(g).is_none());
    left_out.retain(|&i| Some(i) != standard.at(groups));
    without(groups, &left_out, with.what())
}

/// An `align` call checked by [`AlignWindow::check_mcp`]: the comparison,
/// the fit range, the mode, and the standard, data and target it picks.
struct AlignCall {
    with: AlignWith,
    range: (f64, f64),
    mode: Mode,
    standard: Pick,
    data: Marks,
    target: Pick,
}
