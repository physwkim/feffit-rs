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

use crate::group_remap::{Failures, GroupRemap, Picks, reason};
use crate::group_tools::{GroupChange, checked, group_checkboxes, group_combo, pick};
use crate::limit::free;
use crate::plot::{BLUE, BROWN, CYAN, GREEN, ORANGE, PINK, PURPLE, RED};
use crate::session::{Groups, Held, Stamp};

const PALETTE: [egui::Color32; 6] = [ORANGE, GREEN, PURPLE, CYAN, BROWN, PINK];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Align,
    Calibrate,
}

/// One data group's shift: as fitted, then as the user leaves it.
struct Row {
    group: Stamp,
    shift: f64,
    fit: Option<Alignment>,
}

impl Row {
    /// The fit, while the shift is still the one it found.
    fn fit_kept(&self) -> Option<&Alignment> {
        self.fit.as_ref().filter(|f| f.shift == self.shift)
    }
}

pub struct AlignWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    db: XrayDb,
    mode: Mode,
    standard: Option<usize>,
    with: AlignWith,
    fit: AlignFit,
    data: Vec<bool>,
    /// Each held by the standard and the group it shifts.
    rows: Vec<Held<Row>>,
    target: Option<usize>,
    /// The point on the edge that moves, eV from the edge the group has
    /// now: it goes with the group through any change.
    from_off: f64,
    to: f64,
    /// The edge `to` was last guessed as, for the label beside it.
    edge: Option<String>,
    /// The group and spectrum `from` and `to` were seeded for.
    seeded: Option<(usize, AlignWith)>,
    note: Option<String>,
    failures: Failures,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

impl Picks for AlignWindow {
    fn remap_groups(&mut self, remap: GroupRemap) {
        self.standard = self.standard.and_then(|i| remap.index(i));
        remap.flags(&mut self.data);
        self.target = self.target.and_then(|i| remap.index(i));
        self.seeded = self.seeded.and_then(|(i, w)| Some((remap.index(i)?, w)));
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
            standard: None,
            with: AlignWith::Mu,
            fit: AlignFit::default(),
            data: Vec::new(),
            rows: Vec::new(),
            target: None,
            from_off: 0.0,
            to: 0.0,
            edge: None,
            seeded: None,
            note: None,
            failures: Failures::default(),
            dirty: true,
            drawn: 0,
        }
    }

    /// The shifts that hold, each with its group's place.
    fn shifts<'a>(&'a self, groups: &'a Groups) -> impl Iterator<Item = (usize, &'a Row)> {
        self.rows
            .iter()
            .filter_map(|r| r.get(groups))
            .filter_map(|r| Some((groups.place(r.group)?, r)))
    }

    /// Drop the shifts of the groups no longer checked as data.
    fn keep_checked(&mut self, groups: &Groups) {
        let data = &self.data;
        self.rows.retain(|r| {
            r.get(groups)
                .and_then(|r| groups.place(r.group))
                .is_some_and(|i| data.get(i) == Some(&true))
        });
    }

    /// The edge the group to calibrate has now.
    fn edge_now(&self, groups: &[XasGroup]) -> Option<f64> {
        let g = self.target.and_then(|i| groups.get(i))?;
        self.with.edge(g).ok().map(|(_, e0)| e0)
    }

    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
    }

    fn usable(&self) -> impl Fn(&XasGroup) -> bool + use<> {
        let with = self.with;
        move |g| with.spectrum(g).is_some()
    }

    fn data_groups(&self, groups: &[XasGroup]) -> Vec<usize> {
        checked(groups, &self.data, self.usable())
            .into_iter()
            .filter(|&i| Some(i) != self.standard)
            .collect()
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
            if changed {
                self.rows.clear();
                self.dirty = true;
            }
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
                if self.fit_controls(ui) {
                    self.rows.clear();
                    self.dirty = true;
                }
                if group_combo(ui, "Standard", groups, &mut self.standard, &usable) {
                    self.rows.clear();
                    self.dirty = true;
                }
                ui.label("Align:");
                let why = match self.with {
                    AlignWith::Mu => "no μ(E)",
                    AlignWith::Reference => "no reference foil: pick I_ref when opening the file",
                };
                if group_checkboxes(ui, groups, &mut self.data, &usable, why) {
                    self.keep_checked(groups);
                    self.dirty = true;
                }
                ui.separator();
                let can = self.standard.is_some() && !self.data_groups(groups).is_empty();
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(can, egui::Button::new("Fit shifts"))
                        .clicked()
                    {
                        self.fit(groups);
                    }
                    if ui
                        .add_enabled(
                            self.shifts(groups).next().is_some(),
                            egui::Button::new("Apply shifts"),
                        )
                        .clicked()
                    {
                        out = self.apply(groups, fallback);
                    }
                });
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
                if group_combo(ui, "Group", groups, &mut self.target, &usable) {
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
                        .add(egui::DragValue::new(&mut from).speed(0.1))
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
                        .add(egui::DragValue::new(&mut self.to).speed(0.1))
                        .labelled_by(l.id)
                        .changed();
                    if let Some(e) = &self.edge {
                        ui.weak(e);
                    }
                });
                if ui
                    .add_enabled(edge.is_some(), egui::Button::new("Calibrate"))
                    .clicked()
                {
                    out.extend(self.calibrate(groups, fallback));
                }
            }
        }
        if let Some(e) = self.failures.text(groups) {
            ui.colored_label(RED, e);
        }
        if let Some(n) = &self.note {
            ui.label(n);
        }
        out
    }

    /// The fit range and smoothing; true when either changed.
    fn fit_controls(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            let l = ui.label("Fit from");
            changed |= ui
                .add(egui::DragValue::new(&mut self.fit.range.0).speed(0.5))
                .labelled_by(l.id)
                .changed();
            let l = ui.label("to");
            changed |= ui
                .add(egui::DragValue::new(&mut self.fit.range.1).speed(0.5))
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
        self.failures.clear();
        self.note = None;
        self.dirty = true;
        self.rows.clear();
        let Some((si, s)) = self.standard.and_then(|i| Some((i, groups.get(i)?))) else {
            return;
        };
        for i in self.data_groups(groups) {
            let g = &groups[i];
            match align_groups(s, g, self.with, &self.fit) {
                Ok(fit) => self.rows.push(Held::new(
                    Row {
                        group: groups.stamp(i),
                        shift: fit.shift,
                        fit: Some(fit),
                    },
                    groups.stamps([si, i]),
                )),
                Err(e) => self.failures.add(
                    format!("{}: {}", g.label, reason(&g.label, &e)),
                    groups.stamps([si, i]),
                ),
            }
        }
    }

    /// Shift each row's group by its shift: the group is computed again with
    /// its settings, its E0 where they put it. A fitted shift keeps its
    /// uncertainty; one edited by hand has none, as Athena zeroes it.
    fn apply(&mut self, groups: &Groups, fallback: &ReduceParams) -> Vec<GroupChange> {
        let mut out = Vec::new();
        let mut done = Vec::new();
        let mut failures = Failures::default();
        for (i, r) in self.shifts(groups) {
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
        self.rows.clear();
        self.failures = failures;
        self.dirty = true;
        self.note = (!done.is_empty()).then(|| format!("shifted {}", done.join(", ")));
        out
    }

    /// A newly picked group or spectrum to calibrate: `from` is the
    /// spectrum's edge, `to` the tabulated edge nearest it.
    fn reseed(&mut self, groups: &[XasGroup]) {
        let now = self.target.map(|i| (i, self.with));
        if self.seeded == now {
            return;
        }
        let edge = self.edge_now(groups);
        if now.is_some() && edge.is_none() {
            // Seeded from the group's own edge once it has one.
            return;
        }
        self.seeded = now;
        self.edge = None;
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
            self.edge = Some(format!("{sym} {label}"));
        }
    }

    fn calibrate(&mut self, groups: &Groups, fallback: &ReduceParams) -> Option<GroupChange> {
        self.failures.clear();
        self.note = None;
        self.dirty = true;
        let i = self.target?;
        let mut g = groups.get(i)?.clone();
        let from = match self.with.edge(&g) {
            Ok((_, e0)) => e0 + self.from_off,
            Err(e) => {
                self.failures.add(e.to_string(), groups.stamps([i]));
                return None;
            }
        };
        match calibrate_group(&mut g, from, self.to, self.with, fallback) {
            Ok(()) => {
                let by = match self.with {
                    AlignWith::Mu => "",
                    AlignWith::Reference => " by its foil",
                };
                self.note = Some(format!(
                    "{} calibrated{by}: {:.2} → {:.2} eV, shift {:+.3} eV",
                    g.label,
                    from,
                    self.to,
                    self.to - from
                ));
                // The point moved is at `to` now; calibrated on μ(E), so is E0.
                if let Ok((_, e0)) = self.with.edge(&g) {
                    self.from_off = self.to - e0;
                }
                Some(GroupChange::Replace(i, g))
            }
            Err(e) => {
                self.failures
                    .add(format!("{}: {e}", g.label), groups.stamps([i]));
                None
            }
        }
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
                if let Some(s) = self.standard.and_then(|i| groups.get(i))
                    && let Some((x, y)) = deriv(s, self.with, 0.0)
                {
                    self.plot
                        .add_curve_with_legend(&x, &y, BLUE, s.label.clone());
                    if let Ok((_, e0)) = self.with.edge(s) {
                        self.plot
                            .set_x_markers(&[e0 + fit.range.0, e0 + fit.range.1], RED);
                    }
                }
                for (n, i) in self.data_groups(groups).into_iter().enumerate() {
                    let shift = self
                        .shifts(groups)
                        .find(|(at, _)| *at == i)
                        .map_or(0.0, |(_, r)| r.shift);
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
                if let Some(g) = self.target.and_then(|i| groups.get(i))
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
        if self.shifts(groups).next().is_none() {
            ui.weak("Fit shifts fills this table; each shift can be edited before Apply.");
            return;
        }
        let mut edited = false;
        egui::Grid::new("align_rows").striped(true).show(ui, |ui| {
            ui.label("group");
            ui.label("shift (eV)");
            ui.label("±");
            ui.label("scale");
            ui.end_row();
            for r in self.rows.iter_mut().filter_map(|r| r.get_mut(groups)) {
                let Some(i) = groups.place(r.group) else {
                    continue;
                };
                let l = ui.label(&groups[i].label);
                let mut shift = r.shift;
                ui.add(
                    egui::DragValue::new(&mut shift)
                        .speed(0.01)
                        .fixed_decimals(4),
                )
                .labelled_by(l.id);
                // A field left unedited writes back the decimals it shows.
                if format!("{shift:.4}") != format!("{:.4}", r.shift) {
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
        self.failures.clear();
        if a.compare.is_some() {
            self.with = with;
            self.rows.clear();
        }
        if a.emin.is_some() || a.emax.is_some() || a.smooth.is_some() {
            let any = "the range fields take any energy";
            self.fit.range.0 = free(&a.emin, any).unwrap_or(self.fit.range.0);
            self.fit.range.1 = free(&a.emax, any).unwrap_or(self.fit.range.1);
            self.fit.smooth = a.smooth.unwrap_or(self.fit.smooth);
            self.rows.clear();
        }
        self.mode = mode;
        match mode {
            Mode::Align => {
                if standard != self.standard {
                    self.standard = standard;
                    self.rows.clear();
                }
                self.data = data;
                self.fit(groups);
                let table: Vec<String> = self
                    .shifts(groups)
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
                if let Some(e) = self.failures.text(groups) {
                    msg.push_str(&format!("; not aligned: {e}"));
                }
                if table.is_empty() {
                    return Err(msg);
                }
                if !a.apply.unwrap_or(true) {
                    return Ok((msg, Vec::new()));
                }
                let out = self.apply(groups, fallback);
                if let Some(e) = self.failures.text(groups) {
                    msg.push_str(&format!("; not shifted: {e}"));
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
                let out: Vec<GroupChange> = self.calibrate(groups, fallback).into_iter().collect();
                match (self.failures.text(groups), &self.note) {
                    (Some(e), _) => Err(e),
                    (None, n) => Ok((n.clone().unwrap_or_default(), out)),
                }
            }
        }
    }

    /// Every argument of an `align` call checked, the window left as it is.
    fn check_mcp(
        &self,
        groups: &[XasGroup],
        a: &crate::mcp::AlignArgs,
    ) -> Result<AlignCall, String> {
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
                    Some(l) => Some(pick(groups, l, usable, what)?),
                    None => self.standard,
                };
                let data = match &a.data {
                    Some(labels) => {
                        let mut flags = vec![false; groups.len()];
                        for l in labels {
                            flags[pick(groups, l, usable, what)?] = true;
                        }
                        flags
                    }
                    None => self.data.clone(),
                };
                let Some(s) = standard else {
                    return Err("pick a standard".to_owned());
                };
                if checked(groups, &data, usable).iter().all(|&i| i == s) {
                    return Err("pick the data to align".to_owned());
                }
                (standard, data, self.target, None)
            }
            Mode::Calibrate => {
                let target = match &a.group {
                    Some(l) => Some(pick(groups, l, usable, what)?),
                    None => self.target,
                };
                let Some(t) = target.filter(|&t| t < groups.len()) else {
                    return Err("pick a group to calibrate".to_owned());
                };
                let from_edge = match a.from {
                    Some(_) => Some(
                        with.edge(&groups[t])
                            .map_err(|_| "no edge found to calibrate")?
                            .1,
                    ),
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
    standard: Option<usize>,
    data: Vec<bool>,
    target: Option<usize>,
    from_edge: Option<f64>,
}
