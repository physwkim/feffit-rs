//! The **Align / Calibrate** window: Athena's alignment of data to a standard
//! by a fit of their derivatives ([`align_groups`]), of μ(E) or of the
//! reference foils measured with them, and its calibration of a group's
//! energy to a tabulated edge ([`calibrate_group`]).

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::xasdata::XasGroup;
use feffit::xasdata::batch::ReduceParams;
use feffit::xasdata::process::align::{
    AlignFit, AlignWith, Alignment, align_groups, apply_alignment, calibrate_group,
};
use feffit::xasproc::mathutils::dmude;
use rsplot::YAxis;
use xraydb::XrayDb;

use crate::group_remap::{Failures, reason};
use crate::group_tools::{
    GroupChange, Marks, Pick, Report, Said, checked, group_checkboxes, pick, pick_each,
};
use crate::limit::free;
use crate::plot::{BLUE, BROWN, CYAN, GREEN, ORANGE, PINK, PURPLE, RED};
use crate::session::{Groups, Held};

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
    /// The point on the edge that moves, eV from the edge the group has
    /// now: it goes with the group through any change.
    from_off: f64,
    to: f64,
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
    /// See [`Calibration::from_off`].
    from_off: f64,
    to: f64,
    /// The group and spectrum `from` and `to` were seeded for.
    seeded: Option<(Pick, AlignWith)>,
    /// With the settings as the calibration left them.
    calibrated: Said<Calibration, Result<String, Held<String>>>,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

/// The edge tabulated at `energy` itself, where edges of several elements
/// lie the one [`guess_edge`](crate::mback_ui::guess_edge) prefers.
fn edge_at(db: &XrayDb, energy: f64) -> Option<String> {
    let kinds: [Option<&[&str]>; 3] = [Some(&["K"]), Some(&["L3"]), None];
    kinds.into_iter().find_map(|kind| {
        let (sym, label) = db.guess_edge(energy, kind)?;
        let there = db.xray_edge(&sym, &label).ok()?.energy == energy;
        there.then(|| format!("{sym} {label}"))
    })
}

impl Calibration {
    /// What was done, and the place of the group with the group calibrated.
    fn run(
        &self,
        groups: &Groups,
        fallback: &ReduceParams,
    ) -> Result<(String, usize, XasGroup), String> {
        let i = self.target.at(groups).ok_or("pick a group to calibrate")?;
        let mut g = groups[i].clone();
        let (_, e0) = self.with.edge(&g).map_err(|e| e.to_string())?;
        let from = e0 + self.from_off;
        calibrate_group(&mut g, from, self.to, self.with, fallback)
            .map_err(|e| format!("{}: {e}", g.label))?;
        let by = match self.with {
            AlignWith::Mu => "",
            AlignWith::Reference => " by its foil",
        };
        let note = format!(
            "{} calibrated{by}: {:.2} → {} eV, shift {:+.3} eV",
            g.label,
            from,
            self.to,
            self.to - from
        );
        Ok((note, i, g))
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
            from_off: 0.0,
            to: 0.0,
            seeded: None,
            calibrated: Said::default(),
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

    fn calibration(&self) -> Calibration {
        Calibration {
            with: self.with,
            target: self.target,
            from_off: self.from_off,
            to: self.to,
        }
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

    /// The edge the group to calibrate has now.
    fn edge_now(&self, groups: &Groups) -> Option<f64> {
        let g = self.target.get(groups)?;
        self.with.edge(g).ok().map(|(_, e0)| e0)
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
                        crate::window::panel_scroll()
                            .show(ui, |ui| out.extend(self.controls(ui, groups, fallback)));
                    });
                crate::window::fill_with_footer(
                    ui,
                    "align",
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
                self.dirty |= self.standard.combo(ui, "Standard", groups, &usable);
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
                if self.target.combo(ui, "Group", groups, &usable) {
                    self.dirty = true;
                }
                self.reseed(groups);
                let edge = self.edge_now(groups);
                ui.horizontal(|ui| {
                    let l = ui.label("from (eV)");
                    let Some(e) = edge else {
                        ui.weak("no edge found");
                        return;
                    };
                    let mut from = e + self.from_off;
                    if ui
                        .add(crate::widgets::number(&mut from).speed(0.1))
                        .labelled_by(l.id)
                        .changed()
                    {
                        self.from_off = from - e;
                        self.dirty = true;
                    }
                });
                ui.horizontal(|ui| {
                    let l = ui.label("to (eV)");
                    self.dirty |= ui
                        .add(crate::widgets::number(&mut self.to).speed(0.1))
                        .labelled_by(l.id)
                        .changed();
                    if let Some(e) = edge_at(&self.db, self.to) {
                        ui.weak(e);
                    }
                });
                if ui
                    .add_enabled(edge.is_some(), egui::Button::new("Calibrate"))
                    .clicked()
                {
                    out.extend(self.calibrate(groups, fallback).ok().map(|(_, g)| g));
                }
                match self.calibrated.get(&self.calibration()) {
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

    /// A newly picked group or spectrum to calibrate: `from` is the
    /// spectrum's edge, `to` the tabulated edge nearest it.
    fn reseed(&mut self, groups: &Groups) {
        let now = self.target.at(groups).map(|_| (self.target, self.with));
        if self.seeded == now {
            return;
        }
        let edge = self.edge_now(groups);
        if now.is_some() && edge.is_none() {
            // Seeded from the group's own edge once it has one.
            return;
        }
        self.seeded = now;
        self.dirty = true;
        let Some(e0) = edge else {
            return;
        };
        self.from_off = 0.0;
        self.to = e0;
        if let Some((sym, label)) = crate::mback_ui::guess_edge(&self.db, e0)
            && let Ok(x) = self.db.xray_edge(&sym, &label)
        {
            self.to = x.energy;
        }
    }

    /// Calibrate the group; returns what was done with the group.
    fn calibrate(
        &mut self,
        groups: &Groups,
        fallback: &ReduceParams,
    ) -> Result<(String, GroupChange), String> {
        self.dirty = true;
        let made = self.calibration().run(groups, fallback);
        let said = match &made {
            Ok((note, _, g)) => {
                // The point moved is at `to` now; calibrated on μ(E), so is E0.
                if let Ok((_, e0)) = self.with.edge(g) {
                    self.from_off = self.to - e0;
                }
                Ok(note.clone())
            }
            Err(e) => {
                let of = groups.stamps(self.target.at(groups));
                Err(Held::new(e.clone(), of))
            }
        };
        self.calibrated = Said::new(self.calibration(), said);
        made.map(|(note, i, g)| (note, GroupChange::Replace(i, g)))
    }

    fn rebuild_plot(&mut self, groups: &Groups) {
        self.plot.clear();
        self.plot.set_x_markers(&[], RED);
        self.plot.set_graph_x_label("Energy (eV)");
        let fit = self.fit;
        let deriv = |g: &XasGroup, with: AlignWith, shift: f64| {
            let mu = with.spectrum(g)?;
            let x: Vec<f64> = g.energy.iter().map(|e| e + shift).collect();
            Some((x, fit.derivative(&mu, &g.energy).ok()?))
        };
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
                    && let Some((x, y)) = deriv(s, self.with, 0.0)
                {
                    self.plot
                        .add_curve_with_legend(&x, &y, BLUE, s.label.clone());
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
                    if let Some((x, y)) = deriv(&groups[i], self.with, shift) {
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
                    && let Some(mu) = self.with.spectrum(g)
                {
                    let (x, y) = (g.energy.clone(), dmude(&mu, &g.energy));
                    self.plot
                        .add_curve_with_legend(&x, &y, BLUE, g.label.clone());
                    if let Ok((_, e0)) = self.with.edge(g) {
                        self.plot.set_x_markers(&[e0 + self.from_off, self.to], RED);
                    }
                }
            }
        }
    }

    fn report(&mut self, ui: &mut egui::Ui, groups: &Groups) {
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
                if ui
                    .add(
                        crate::widgets::number(&mut shift)
                            .speed(0.01)
                            .fixed_decimals(4),
                    )
                    .labelled_by(l.id)
                    .changed()
                {
                    r.shift = shift;
                    edited = true;
                }
                let fit = r.fit_kept();
                ui.monospace(
                    fit.and_then(|f| f.delta_shift)
                        .map_or("—".to_owned(), |d| format!("{d:.4}")),
                );
                ui.monospace(fit.map_or("—".to_owned(), |f| format!("{:.4}", f.scale)));
                ui.end_row();
            }
        });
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
    ) -> Result<(String, Vec<GroupChange>), String> {
        let AlignCall {
            with,
            mode,
            standard,
            data,
            target,
            from_edge,
        } = self.check_mcp(groups, a)?;
        self.open = true;
        self.dirty = true;
        self.with = with;
        let any = "the range fields take any energy";
        self.fit.range.0 = free(&a.emin, any).unwrap_or(self.fit.range.0);
        self.fit.range.1 = free(&a.emax, any).unwrap_or(self.fit.range.1);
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
                            "{}: shift {:+.4} ± {} eV, scale {}",
                            groups[i].label,
                            r.shift,
                            f.and_then(|f| f.delta_shift)
                                .map_or("—".to_owned(), |d| format!("{d:.4}")),
                            f.map_or("—".to_owned(), |f| format!("{:.4}", f.scale)),
                        )
                    })
                    .collect();
                let mut msg = table.join("; ");
                let failed = self.not_aligned(groups);
                if !failed.is_empty() {
                    msg.push_str(&format!("; not aligned: {}", failed.join("\n")));
                }
                if table.is_empty() {
                    return Err(msg);
                }
                if !a.apply.unwrap_or(true) {
                    return Ok((msg, Vec::new()));
                }
                let (out, failed) = self.apply(groups, fallback);
                if let Some(e) = failed {
                    msg.push_str(&format!("; {e}"));
                }
                if out.is_empty() {
                    return Err(msg);
                }
                Ok((msg, out))
            }
            Mode::Calibrate => {
                self.target = target;
                if a.group.is_some() {
                    // A pick seeds `from` and `to`, the same group's too.
                    self.seeded = None;
                }
                self.reseed(groups);
                if let (Some(v), Some(e0)) =
                    (free(&a.from, "the from field takes any energy"), from_edge)
                {
                    self.from_off = v - e0;
                }
                if let Some(v) = free(&a.to, "the to field takes any energy") {
                    self.to = v;
                }
                let (note, g) = self.calibrate(groups, fallback)?;
                Ok((note, vec![g]))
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
        let (standard, data, target, from_edge) = match mode {
            Mode::Align => {
                let standard = match &a.standard {
                    Some(l) => Pick::of(groups, Some(pick(groups, l, usable, what)?)),
                    None => self.standard,
                };
                let data = match &a.data {
                    Some(labels) => Marks::of(groups, pick_each(groups, labels, usable, what)?),
                    None => self.data.clone(),
                };
                let Some(s) = standard.at(groups) else {
                    return Err("pick a standard".to_owned());
                };
                if checked(groups, &data, usable).iter().all(|&i| i == s) {
                    return Err("pick the data to align".to_owned());
                }
                (standard, data, self.target, None)
            }
            Mode::Calibrate => {
                let target = match &a.group {
                    Some(l) => Pick::of(groups, Some(pick(groups, l, usable, what)?)),
                    None => self.target,
                };
                let Some(g) = target.get(groups) else {
                    return Err("pick a group to calibrate".to_owned());
                };
                let from_edge = match a.from {
                    Some(_) => Some(with.edge(g).map_err(|_| "no edge found to calibrate")?.1),
                    None => None,
                };
                (self.standard, self.data.clone(), target, from_edge)
            }
        };
        Ok(AlignCall {
            with,
            mode,
            standard,
            data,
            target,
            from_edge,
        })
    }
}

/// An `align` call checked by [`AlignWindow::check_mcp`]: the comparison,
/// the mode, the standard, data and target it picks, and in calibrate mode
/// the edge `from` is measured from.
struct AlignCall {
    with: AlignWith,
    mode: Mode,
    standard: Pick,
    data: Marks,
    target: Pick,
    from_edge: Option<f64>,
}
