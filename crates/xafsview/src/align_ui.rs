//! The **Align / Calibrate** window: Athena's alignment of data to a standard
//! by a fit of their μ(E) derivatives ([`align_groups`]), and its calibration
//! of a group's energy to a tabulated edge ([`calibrate_group`]).

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::xasdata::XasGroup;
use feffit::xasdata::batch::ReduceParams;
use feffit::xasdata::process::align::{
    ALIGN_RANGE, AlignWith, Alignment, align_groups, calibrate_group, shift_group,
};
use feffit::xasproc::find_e0;
use feffit::xasproc::mathutils::dmude;
use rsplot::YAxis;
use xraydb::XrayDb;

use crate::group_remap::GroupRemap;
use crate::group_tools::{GroupChange, checked, group_checkboxes, group_combo, has_mu, pick};
use crate::plot::{BLUE, BROWN, CYAN, GREEN, ORANGE, PINK, PURPLE, RED};

const PALETTE: [egui::Color32; 6] = [ORANGE, GREEN, PURPLE, CYAN, BROWN, PINK];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Align,
    Calibrate,
}

/// One data group's shift: as fitted, then as the user leaves it.
struct Row {
    group: usize,
    shift: f64,
    fit: Option<Alignment>,
}

pub struct AlignWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    db: XrayDb,
    mode: Mode,
    standard: Option<usize>,
    data: Vec<bool>,
    rows: Vec<Row>,
    target: Option<usize>,
    from: f64,
    to: f64,
    /// The edge `to` was last guessed as, for the label beside it.
    edge: Option<String>,
    seeded_for: Option<usize>,
    note: Option<String>,
    error: Option<String>,
    dirty: bool,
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
            data: Vec::new(),
            rows: Vec::new(),
            target: None,
            from: 0.0,
            to: 0.0,
            edge: None,
            seeded_for: None,
            note: None,
            error: None,
            dirty: true,
        }
    }

    pub fn remap_groups(&mut self, remap: GroupRemap) {
        self.standard = self.standard.and_then(|i| remap.index(i));
        remap.flags(&mut self.data);
        self.rows = std::mem::take(&mut self.rows)
            .into_iter()
            .filter_map(|r| remap.index(r.group).map(|group| Row { group, ..r }))
            .collect();
        self.target = self.target.and_then(|i| remap.index(i));
        self.seeded_for = self.seeded_for.and_then(|i| remap.index(i));
        self.dirty = true;
    }

    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
    }

    fn data_groups(&self, groups: &[XasGroup]) -> Vec<usize> {
        checked(groups, &self.data, has_mu)
            .into_iter()
            .filter(|&i| Some(i) != self.standard)
            .collect()
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        groups: &[XasGroup],
        fallback: &ReduceParams,
    ) -> Vec<GroupChange> {
        let mut out = Vec::new();
        if !self.open {
            return out;
        }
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
        groups: &[XasGroup],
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
        ui.separator();
        let mut out = Vec::new();
        match self.mode {
            Mode::Align => {
                ui.label(format!(
                    "Fit each group's dμ/dE, shifted and scaled, to the standard's over {:+.0} to {:+.0} eV about its E₀.",
                    ALIGN_RANGE.0, ALIGN_RANGE.1
                ));
                if group_combo(ui, "Standard", groups, &mut self.standard, has_mu) {
                    self.rows.clear();
                    self.dirty = true;
                }
                ui.label("Align:");
                self.dirty |= group_checkboxes(ui, groups, &mut self.data, has_mu, "no μ(E)");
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
                        .add_enabled(!self.rows.is_empty(), egui::Button::new("Apply shifts"))
                        .clicked()
                    {
                        out = self.apply(groups, fallback);
                    }
                });
            }
            Mode::Calibrate => {
                ui.label("Move a point on the edge to the tabulated edge energy; it becomes E₀.");
                if group_combo(ui, "Group", groups, &mut self.target, has_mu) {
                    self.dirty = true;
                }
                self.reseed(groups);
                ui.horizontal(|ui| {
                    let l = ui.label("from (eV)");
                    self.dirty |= ui
                        .add(egui::DragValue::new(&mut self.from).speed(0.1))
                        .labelled_by(l.id)
                        .changed();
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
                    .add_enabled(self.target.is_some(), egui::Button::new("Calibrate"))
                    .clicked()
                {
                    out.extend(self.calibrate(groups, fallback));
                }
            }
        }
        if let Some(e) = &self.error {
            ui.colored_label(RED, e);
        }
        if let Some(n) = &self.note {
            ui.label(n);
        }
        out
    }

    fn fit(&mut self, groups: &[XasGroup]) {
        self.error = None;
        self.note = None;
        self.dirty = true;
        self.rows.clear();
        let Some(s) = self.standard.and_then(|i| groups.get(i)) else {
            return;
        };
        let mut failed = Vec::new();
        for i in self.data_groups(groups) {
            match align_groups(s, &groups[i], AlignWith::Mu) {
                Ok(fit) => self.rows.push(Row {
                    group: i,
                    shift: fit.shift,
                    fit: Some(fit),
                }),
                Err(e) => failed.push(format!("{}: {e}", groups[i].label)),
            }
        }
        if !failed.is_empty() {
            self.error = Some(failed.join("\n"));
        }
    }

    /// Shift each row's group by its shift: the group is computed again with
    /// its settings, its E0 where they put it.
    fn apply(&mut self, groups: &[XasGroup], fallback: &ReduceParams) -> Vec<GroupChange> {
        self.error = None;
        self.dirty = true;
        let mut out = Vec::new();
        let mut done = Vec::new();
        let mut failed = Vec::new();
        for r in self.rows.drain(..) {
            let Some(g) = groups.get(r.group) else {
                continue;
            };
            let mut g = g.clone();
            match shift_group(&mut g, r.shift, None, fallback) {
                Ok(()) => {
                    done.push(format!("{} {:+.3} eV", g.label, r.shift));
                    out.push(GroupChange::Replace(r.group, g));
                }
                Err(e) => failed.push(format!("{}: {e}", g.label)),
            }
        }
        self.note = (!done.is_empty()).then(|| format!("shifted {}", done.join(", ")));
        if !failed.is_empty() {
            self.error = Some(failed.join("\n"));
        }
        out
    }

    /// A newly picked group to calibrate: `from` is its E0, `to` the
    /// tabulated edge nearest it.
    fn reseed(&mut self, groups: &[XasGroup]) {
        if self.seeded_for == self.target {
            return;
        }
        self.seeded_for = self.target;
        self.edge = None;
        self.dirty = true;
        let Some(g) = self.target.and_then(|i| groups.get(i)) else {
            return;
        };
        let Some(e0) = g.e0.or_else(|| find_e0(&g.energy, &g.mu).ok()) else {
            return;
        };
        self.from = e0;
        self.to = e0;
        if let Some((sym, label)) = crate::mback_ui::guess_edge(&self.db, e0)
            && let Ok(x) = self.db.xray_edge(&sym, &label)
        {
            self.to = x.energy;
            self.edge = Some(format!("{sym} {label}"));
        }
    }

    fn calibrate(&mut self, groups: &[XasGroup], fallback: &ReduceParams) -> Option<GroupChange> {
        self.error = None;
        self.dirty = true;
        let i = self.target?;
        let mut g = groups.get(i)?.clone();
        match calibrate_group(&mut g, self.from, self.to, AlignWith::Mu, fallback) {
            Ok(()) => {
                self.note = Some(format!(
                    "{} calibrated: {:.2} → {:.2} eV, shift {:+.3} eV",
                    g.label,
                    self.from,
                    self.to,
                    self.to - self.from
                ));
                self.from = self.to;
                Some(GroupChange::Replace(i, g))
            }
            Err(e) => {
                self.error = Some(format!("{}: {e}", g.label));
                None
            }
        }
    }

    fn rebuild_plot(&mut self, groups: &[XasGroup]) {
        self.plot.clear();
        self.plot.set_x_markers(&[], RED);
        self.plot.set_graph_x_label("Energy (eV)");
        self.plot.set_graph_y_label("dμ/dE", YAxis::Left);
        let deriv = |g: &XasGroup, shift: f64| -> Option<(Vec<f64>, Vec<f64>)> {
            has_mu(g).then(|| {
                let x = g.energy.iter().map(|e| e + shift).collect();
                (x, dmude(&g.mu, &g.energy))
            })
        };
        match self.mode {
            Mode::Align => {
                self.plot.set_graph_title("Align");
                if let Some(s) = self.standard.and_then(|i| groups.get(i))
                    && let Some((x, y)) = deriv(s, 0.0)
                {
                    self.plot
                        .add_curve_with_legend(&x, &y, BLUE, s.label.clone());
                }
                for (n, i) in self.data_groups(groups).into_iter().enumerate() {
                    let shift = self
                        .rows
                        .iter()
                        .find(|r| r.group == i)
                        .map_or(0.0, |r| r.shift);
                    if let Some((x, y)) = deriv(&groups[i], shift) {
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
                if let Some(g) = self.target.and_then(|i| groups.get(i))
                    && let Some((x, y)) = deriv(g, 0.0)
                {
                    self.plot
                        .add_curve_with_legend(&x, &y, BLUE, g.label.clone());
                    self.plot.set_x_markers(&[self.from, self.to], RED);
                }
            }
        }
    }

    fn report(&mut self, ui: &mut egui::Ui, groups: &[XasGroup]) {
        if self.mode == Mode::Calibrate {
            ui.weak("The red lines mark the point moved and where it goes.");
            return;
        }
        ui.strong("Shifts");
        if self.rows.is_empty() {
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
            for r in &mut self.rows {
                ui.label(groups.get(r.group).map_or("?", |g| g.label.as_str()));
                edited |= ui
                    .add(
                        egui::DragValue::new(&mut r.shift)
                            .speed(0.01)
                            .max_decimals(4),
                    )
                    .changed();
                let fit = r.fit.as_ref();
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
        groups: &[XasGroup],
        fallback: &ReduceParams,
        a: &crate::mcp::AlignArgs,
    ) -> Result<(String, Vec<GroupChange>), String> {
        self.open = true;
        self.dirty = true;
        self.error = None;
        match a.mode.as_deref().unwrap_or("align") {
            "align" => {
                self.mode = Mode::Align;
                if let Some(l) = &a.standard {
                    self.standard = Some(pick(groups, l, has_mu, "μ(E)")?);
                }
                if let Some(labels) = &a.data {
                    let mut flags = vec![false; groups.len()];
                    for l in labels {
                        flags[pick(groups, l, has_mu, "μ(E)")?] = true;
                    }
                    self.data = flags;
                }
                if self.standard.is_none() {
                    return Err("pick a standard".to_owned());
                }
                if self.data_groups(groups).is_empty() {
                    return Err("pick the data to align".to_owned());
                }
                self.fit(groups);
                let table: Vec<String> = self
                    .rows
                    .iter()
                    .map(|r| {
                        let f = r.fit.as_ref();
                        format!(
                            "{}: shift {:+.4} ± {} eV, scale {}",
                            groups[r.group].label,
                            r.shift,
                            f.and_then(|f| f.delta_shift)
                                .map_or("—".to_owned(), |d| format!("{d:.4}")),
                            f.map_or("—".to_owned(), |f| format!("{:.4}", f.scale)),
                        )
                    })
                    .collect();
                let mut msg = table.join("; ");
                if let Some(e) = &self.error {
                    msg.push_str(&format!("; not aligned: {e}"));
                }
                if self.rows.is_empty() {
                    return Err(msg);
                }
                if !a.apply.unwrap_or(true) {
                    return Ok((msg, Vec::new()));
                }
                let out = self.apply(groups, fallback);
                if let Some(e) = &self.error {
                    msg.push_str(&format!("; not shifted: {e}"));
                }
                Ok((msg, out))
            }
            "calibrate" => {
                self.mode = Mode::Calibrate;
                if let Some(l) = &a.group {
                    self.target = Some(pick(groups, l, has_mu, "μ(E)")?);
                }
                self.reseed(groups);
                if let Some(v) = a.from {
                    self.from = v;
                }
                if let Some(v) = a.to {
                    self.to = v;
                }
                if self.target.is_none() {
                    return Err("pick a group to calibrate".to_owned());
                }
                let out: Vec<GroupChange> = self.calibrate(groups, fallback).into_iter().collect();
                match (&self.error, &self.note) {
                    (Some(e), _) => Err(e.clone()),
                    (None, n) => Ok((n.clone().unwrap_or_default(), out)),
                }
            }
            other => Err(format!("unknown mode {other:?}; align or calibrate")),
        }
    }
}
