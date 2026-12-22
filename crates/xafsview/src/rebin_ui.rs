//! The **Rebin** window: Athena's rebinning of μ(E) onto a three-region
//! energy grid ([`rebin_and_compute`]), for a quick-scan or a fly scan read
//! on a fine, even grid: a coarse pre-edge, a fine XANES and an even step in
//! k above.

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::xasdata::XasGroup;
use feffit::xasdata::batch::ReduceParams;
use feffit::xasdata::process::align::AlignWith;
use feffit::xasdata::process::rebin::{RebinGrid, rebin_and_compute, rebin_group};
use rsplot::YAxis;

use crate::failures::{Failures, reason};
use crate::group_tools::{
    E0Note, GroupChange, Pick, Report, Said, e0_count_note, e0_tail, has_mu, pick, pick_each,
    without,
};
use crate::limit::Limit;
use crate::plot::{BLUE, ORANGE, RED};
use crate::session::{Groups, Held};
use crate::widgets::when_some;

pub(crate) const EMIN: Limit<f64> = Limit::new("emin", -500.0..=500.0);
pub(crate) const EMAX: Limit<f64> = Limit::new("emax", -500.0..=2000.0);
pub(crate) const PRE: Limit<f64> = Limit::new("pre", 0.01..=200.0);
pub(crate) const XANES: Limit<f64> = Limit::new("xanes", 0.01..=50.0);
pub(crate) const EXAFS: Limit<f64> = Limit::new("exafs", 0.001..=1.0);

#[derive(Clone, Copy, PartialEq)]
struct Settings {
    target: Pick,
    grid: RebinGrid,
}

/// A rebinning shown.
struct Shown {
    energy: Vec<f64>,
    mu: Vec<f64>,
    from: usize,
}

pub struct RebinWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    settings: Settings,
    e0_note: E0Note,
    /// The last rebinning of the target, made or refused.
    preview: Said<Settings, Held<Result<Shown, String>>>,
    made: Said<Settings, Report>,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

/// The E0 the grid is laid about: the group's, else found.
fn edge(g: &XasGroup) -> Option<f64> {
    g.e0_or_find().ok()
}

impl RebinWindow {
    /// Build the window with its own plot (`PlotId` 13).
    pub fn new(render_state: &RenderState) -> Self {
        let mut plot = crate::plot::Plot::new(render_state, 13);
        plot.set_graph_title("Rebin");
        plot.set_empty_hint("Pick a group with μ(E).");
        Self {
            open: false,
            plot,
            settings: Settings {
                target: Pick::default(),
                grid: RebinGrid::default(),
            },
            e0_note: E0Note::default(),
            preview: Said::default(),
            made: Said::default(),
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
        checked: &[usize],
        fallback: &ReduceParams,
    ) -> Vec<GroupChange> {
        let mut out = Vec::new();
        if !self.open {
            return out;
        }
        if self.settings.target.at(groups).is_none() {
            self.settings.target = Pick::of(groups, groups.iter().position(has_mu));
        }
        self.dirty |= groups.written_since(&mut self.drawn);
        let mut open = self.open;
        crate::window::detached_panels(ctx, "rebin", "Rebin", &mut open, [860.0, 560.0], |ui| {
            egui::Panel::left("rebin_controls")
                .resizable(true)
                .default_size(280.0)
                .show(ui, |ui| {
                    crate::window::panel_scroll().show(ui, |ui| {
                        out = self.controls(ui, groups, checked, fallback);
                    });
                });
            crate::window::fill_with_footer(
                ui,
                "rebin",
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
        });
        self.open = open;
        out
    }

    fn controls(
        &mut self,
        ui: &mut egui::Ui,
        groups: &Groups,
        checked: &[usize],
        fallback: &ReduceParams,
    ) -> Vec<GroupChange> {
        self.settings.target.combo(ui, "Group", groups, has_mu);
        let e0 = self.settings.target.get(groups).and_then(edge);
        when_some(ui, e0, |ui, e0| ui.label(format!("Edge energy {e0:.2} eV")));
        let at = self.settings.target.at(groups);
        self.e0_note.show(ui, groups, at, AlignWith::Mu);
        ui.separator();
        let g = &mut self.settings.grid;
        egui::Grid::new("rebin_grid")
            .num_columns(2)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                let field = |ui: &mut egui::Ui,
                             name: &str,
                             v: &mut f64,
                             limit: Limit<f64>,
                             speed: f64,
                             unit: &str| {
                    let l = ui.label(name);
                    let r = ui.add(
                        crate::widgets::bounded(v, limit.range)
                            .speed(speed)
                            .suffix(unit),
                    );
                    r.labelled_by(l.id);
                    ui.end_row();
                };
                field(ui, "Edge region from", &mut g.emin, EMIN, 1.0, " eV");
                field(ui, "Edge region to", &mut g.emax, EMAX, 1.0, " eV");
                field(ui, "Pre-edge grid", &mut g.pre, PRE, 0.1, " eV");
                field(ui, "XANES grid", &mut g.xanes, XANES, 0.01, " eV");
                field(ui, "EXAFS grid", &mut g.exafs, EXAFS, 0.001, " Å⁻¹");
            });
        ui.weak("Edge region: eV from E0. Each point is first smoothed over 3 points.");
        self.rebin_target(groups);
        ui.separator();
        let mut out = Vec::new();
        let shown = matches!(self.preview(groups), Some(Ok(_)));
        if ui
            .add_enabled(shown, egui::Button::new("Make rebinned group"))
            .on_hover_text("Add the rebinned μ(E) as a group, computed with this group's settings")
            .clicked()
        {
            let target = self.settings.target.at(groups).into_iter().collect();
            out.extend(self.make(groups, target, fallback).0);
        }
        let marked = checked
            .iter()
            .filter(|&&i| groups.get(i).is_some_and(has_mu))
            .count();
        if ui
            .add_enabled(
                marked > 0,
                egui::Button::new(format!("Rebin {marked} checked group(s)")),
            )
            .on_hover_text("Make a rebinned group of each checked group with μ(E)")
            .clicked()
        {
            out.extend(self.make(groups, checked.to_vec(), fallback).0);
        }
        if let Some(report) = self.made.get(&self.settings) {
            report.show(ui, groups);
        }
        if let Some(Err(e)) = self.preview(groups) {
            ui.colored_label(RED, e);
        }
        out
    }

    fn preview(&self, groups: &Groups) -> Option<&Result<Shown, String>> {
        self.preview.get(&self.settings)?.get(groups)
    }

    /// The preview is of the group and the grid as they are: made again
    /// whenever it no longer is.
    fn rebin_target(&mut self, groups: &Groups) {
        if self.preview(groups).is_some() {
            return;
        }
        let Some(g) = self.settings.target.get(groups) else {
            return;
        };
        self.dirty = true;
        let made = rebin_group(g, &self.settings.grid)
            .map(|r| Shown {
                energy: r.energy,
                mu: r.mu,
                from: g.energy.len(),
            })
            .map_err(|e| format!("{}: {}", g.label, reason(&g.label, &e)));
        let of = groups.stamps(self.settings.target.at(groups));
        self.preview = Said::new(self.settings, Held::new(made, of));
    }

    /// Rebinned groups of those of `which` with μ(E), each computed as Athena
    /// computes one, and what happened, the others named, with what is wrong
    /// with the E0 each was rebinned about.
    fn make(
        &mut self,
        groups: &Groups,
        which: Vec<usize>,
        fallback: &ReduceParams,
    ) -> (Vec<GroupChange>, String) {
        let (which, left_out): (Vec<_>, Vec<_>) =
            which.into_iter().partition(|&i| has_mu(&groups[i]));
        let mut out = Vec::new();
        let mut from = Vec::new();
        let mut failures = Failures::default();
        let mut taken: Vec<String> = groups.iter().map(|g| g.label.clone()).collect();
        for i in which {
            let Some(src) = groups.get(i) else { continue };
            match rebin_and_compute(src, &self.settings.grid, fallback) {
                Ok(mut g) => {
                    g.label = crate::plot::unique_label(g.label, |l| taken.iter().any(|t| t == l));
                    taken.push(g.label.clone());
                    out.push(GroupChange::Add(g));
                    from.push(src);
                }
                Err(e) => failures.add(
                    format!("{}: {}", src.label, reason(&src.label, &e)),
                    groups.stamps([i]),
                ),
            }
        }
        let done = match &out[..] {
            [GroupChange::Add(g)] => format!("made {:?}", g.label),
            _ => {
                let note = e0_count_note(from.iter().copied());
                format!("made {} rebinned group(s){note}", out.len())
            }
        };
        let report = Report {
            done: Some(done + &without(groups, &left_out, "μ(E)")),
            undone: "not rebinned",
            failures,
        };
        let mut msg = report.text(groups);
        msg.extend(from.into_iter().map(e0_tail));
        self.made = Said::new(self.settings, report);
        (out, msg)
    }

    fn rebuild_plot(&mut self, groups: &Groups) {
        self.plot.clear();
        let Settings { target, grid } = self.settings;
        let preview = self.preview.get(&self.settings);
        let (Some(Ok(s)), Some(g)) = (preview.and_then(|p| p.get(groups)), target.get(groups))
        else {
            return;
        };
        self.plot.set_graph_x_label("Energy (eV)");
        self.plot.set_graph_y_label("μ(E)", YAxis::Left);
        self.plot
            .add_curve_with_legend(&g.energy, &g.mu, BLUE, &g.label);
        self.plot
            .add_curve_with_legend(&s.energy, &s.mu, ORANGE, "rebinned");
        if let Some(e0) = edge(g) {
            self.plot
                .set_x_markers(&[e0 + grid.emin, e0 + grid.emax], RED);
        }
    }

    fn report(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        ui.strong("Rebinned");
        match self.preview(groups) {
            Some(Ok(s)) => ui.label(format!(
                "from {} points to {} points (3-point box)",
                s.from,
                s.energy.len()
            )),
            _ => ui.weak("Pick a group with μ(E)."),
        };
    }

    /// MCP `rebin`: the grid, then the group (or `groups`) rebinned, and with
    /// `make_group` the rebinned groups made.
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        fallback: &ReduceParams,
        a: &crate::mcp::RebinArgs,
    ) -> Result<(String, Vec<GroupChange>), String> {
        let (which, grid) = self.check_mcp(groups, a)?;
        let first = which[0];
        self.open = true;
        self.settings = Settings {
            target: Pick::of(groups, Some(first)),
            grid,
        };
        self.rebin_target(groups);
        let shown = match self.preview(groups) {
            Some(Ok(s)) => Ok(format!(
                "{}: from {} points to {} points",
                groups[first].label,
                s.from,
                s.energy.len()
            )),
            Some(Err(e)) => Err(e.clone()),
            None => Err("nothing rebinned".to_owned()),
        };
        if !a.make_group.unwrap_or(false) {
            return shown.map(|msg| (msg + &e0_tail(&groups[first]), Vec::new()));
        }
        // As "Rebin N checked": each group that can be is made, the rest named.
        let (out, note) = self.make(groups, which, fallback);
        let msg = match shown {
            Ok(msg) => format!("{msg}; {note}"),
            Err(_) => note,
        };
        if out.is_empty() {
            return Err(msg);
        }
        Ok((msg, out))
    }

    /// Every argument of a `rebin` call checked, the window left as it is:
    /// the groups to rebin, the first shown, and the grid.
    fn check_mcp(
        &self,
        groups: &Groups,
        a: &crate::mcp::RebinArgs,
    ) -> Result<(Vec<usize>, RebinGrid), String> {
        let which: Vec<usize> = match (&a.group, &a.groups) {
            (Some(_), Some(_)) => return Err("give group or groups, not both".to_owned()),
            (Some(l), None) => vec![pick(groups, l, has_mu, "μ(E)")?],
            (None, Some(_)) if !a.make_group.unwrap_or(false) => {
                return Err("groups are each made a rebinned group: give make_group".to_owned());
            }
            (None, Some(ls)) => pick_each(groups, ls, has_mu, "μ(E)")?,
            (None, None) => self
                .settings
                .target
                .at(groups)
                .or_else(|| groups.iter().position(has_mu))
                .into_iter()
                .collect(),
        };
        if which.is_empty() {
            return Err("pick a group with μ(E)".to_owned());
        }
        let mut grid = self.settings.grid;
        for (v, given, limit) in [
            (&mut grid.emin, &a.emin, EMIN),
            (&mut grid.emax, &a.emax, EMAX),
            (&mut grid.pre, &a.pre, PRE),
            (&mut grid.xanes, &a.xanes, XANES),
            (&mut grid.exafs, &a.exafs, EXAFS),
        ] {
            if let Some(x) = limit.check_opt(given)? {
                *v = x;
            }
        }
        grid.check().map_err(|e| e.to_string())?;
        Ok((which, grid))
    }
}
