//! The **Rebin** window: Athena's rebinning of μ(E) onto a three-region
//! energy grid ([`rebin_and_compute`]), for a quick-scan or a fly scan read
//! on a fine, even grid: a coarse pre-edge, a fine XANES and an even step in
//! k above.

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::xasdata::XasGroup;
use feffit::xasdata::batch::ReduceParams;
use feffit::xasdata::process::rebin::{RebinGrid, rebin_and_compute, rebin_group};
use rsplot::YAxis;

use crate::group_remap::{Failures, GroupRemap, Sources, reason};
use crate::group_tools::{GroupChange, group_combo, has_mu, pick, pick_each};
use crate::limit::Limit;
use crate::plot::{BLUE, ORANGE, RED};

pub(crate) const EMIN: Limit<f64> = Limit::new("emin", -500.0..=500.0);
pub(crate) const EMAX: Limit<f64> = Limit::new("emax", -500.0..=2000.0);
pub(crate) const PRE: Limit<f64> = Limit::new("pre", 0.01..=200.0);
pub(crate) const XANES: Limit<f64> = Limit::new("xanes", 0.01..=50.0);
pub(crate) const EXAFS: Limit<f64> = Limit::new("exafs", 0.001..=1.0);

/// A rebinning shown.
struct Shown {
    energy: Vec<f64>,
    mu: Vec<f64>,
    from: usize,
}

/// The last preview, made or refused, and the group as it was made from.
struct Preview {
    source: Source,
    made: Result<Shown, String>,
}

/// What a group's rebinning depends on, to see it changed under the window.
#[derive(PartialEq)]
struct Source {
    label: String,
    n: usize,
    shift: u64,
    e0: Option<u64>,
}

impl Source {
    fn of(g: &XasGroup) -> Self {
        Self {
            label: g.label.clone(),
            n: g.energy.len(),
            shift: g.energy_shift.to_bits(),
            e0: g.e0.map(f64::to_bits),
        }
    }
}

pub struct RebinWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    target: Option<usize>,
    grid: RebinGrid,
    preview: Option<Preview>,
    note: Option<String>,
    failures: Failures,
    dirty: bool,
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
            target: None,
            grid: RebinGrid::default(),
            preview: None,
            note: None,
            failures: Failures::default(),
            dirty: true,
        }
    }

    pub fn remap_groups(&mut self, remap: GroupRemap) {
        self.target = self.target.and_then(|i| remap.index(i));
        self.preview = None;
        self.failures.remap(remap);
        self.dirty = true;
    }

    /// The group at `i` changed: a preview of it no longer holds.
    pub fn group_changed(&mut self, i: usize) {
        if self.target == Some(i) {
            self.preview = None;
            self.dirty = true;
        }
        self.failures.group_changed(i);
    }

    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        groups: &[XasGroup],
        checked: &[usize],
        fallback: &ReduceParams,
    ) -> Vec<GroupChange> {
        let mut out = Vec::new();
        if !self.open {
            return out;
        }
        if self.target.is_none() {
            self.target = groups.iter().position(has_mu);
        }
        let current = self.target.and_then(|i| groups.get(i)).map(Source::of);
        if self.preview.as_ref().map(|p| &p.source) != current.as_ref() {
            self.rebin_target(groups);
        }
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
                |s, ui| s.report(ui),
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
        groups: &[XasGroup],
        checked: &[usize],
        fallback: &ReduceParams,
    ) -> Vec<GroupChange> {
        let mut changed = group_combo(ui, "Group", groups, &mut self.target, has_mu);
        if let Some(e0) = self.target.and_then(|i| groups.get(i)).and_then(edge) {
            ui.label(format!("Edge energy {e0:.2} eV"));
        }
        ui.separator();
        let g = &mut self.grid;
        egui::Grid::new("rebin_grid")
            .num_columns(2)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                let mut field = |ui: &mut egui::Ui,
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
                    changed |= r.labelled_by(l.id).changed();
                    ui.end_row();
                };
                field(ui, "Edge region from", &mut g.emin, EMIN, 1.0, " eV");
                field(ui, "Edge region to", &mut g.emax, EMAX, 1.0, " eV");
                field(ui, "Pre-edge grid", &mut g.pre, PRE, 0.1, " eV");
                field(ui, "XANES grid", &mut g.xanes, XANES, 0.01, " eV");
                field(ui, "EXAFS grid", &mut g.exafs, EXAFS, 0.001, " Å⁻¹");
            });
        ui.weak("Edge region: eV from E0. Each point is first smoothed over 3 points.");
        if changed {
            self.rebin_target(groups);
        }
        ui.separator();
        let mut out = Vec::new();
        let shown = matches!(self.preview, Some(Preview { made: Ok(_), .. }));
        if ui
            .add_enabled(shown, egui::Button::new("Make rebinned group"))
            .on_hover_text("Add the rebinned μ(E) as a group, computed with this group's settings")
            .clicked()
        {
            out.extend(self.make(groups, self.target.into_iter().collect(), fallback));
        }
        let marked: Vec<usize> = checked
            .iter()
            .copied()
            .filter(|&i| groups.get(i).is_some_and(has_mu))
            .collect();
        if ui
            .add_enabled(
                !marked.is_empty(),
                egui::Button::new(format!("Rebin {} checked group(s)", marked.len())),
            )
            .on_hover_text("Make a rebinned group of each checked group with μ(E)")
            .clicked()
        {
            out.extend(self.make(groups, marked, fallback));
        }
        if let Some(n) = &self.note {
            ui.label(n);
        }
        if let Some(e) = self.failures.joined("; ") {
            ui.colored_label(RED, format!("not rebinned: {e}"));
        }
        if let Some(Preview { made: Err(e), .. }) = &self.preview {
            ui.colored_label(RED, e);
        }
        out
    }

    fn rebin_target(&mut self, groups: &[XasGroup]) {
        self.dirty = true;
        self.preview = self.target.and_then(|i| groups.get(i)).map(|g| Preview {
            source: Source::of(g),
            made: rebin_group(g, &self.grid)
                .map(|r| Shown {
                    energy: r.energy,
                    mu: r.mu,
                    from: g.energy.len(),
                })
                .map_err(|e| format!("{}: {}", g.label, reason(&g.label, &e))),
        });
    }

    /// Rebinned groups of `which`, each computed as Athena computes one.
    fn make(
        &mut self,
        groups: &[XasGroup],
        which: Vec<usize>,
        fallback: &ReduceParams,
    ) -> Vec<GroupChange> {
        let mut out = Vec::new();
        self.failures.clear();
        let mut taken: Vec<String> = groups.iter().map(|g| g.label.clone()).collect();
        for i in which {
            let Some(src) = groups.get(i) else { continue };
            match rebin_and_compute(src, &self.grid, fallback) {
                Ok(mut g) => {
                    g.label = crate::plot::unique_label(g.label, |l| taken.iter().any(|t| t == l));
                    taken.push(g.label.clone());
                    out.push(GroupChange::Add(g));
                }
                Err(e) => self.failures.add(
                    format!("{}: {}", src.label, reason(&src.label, &e)),
                    Sources::new([i]),
                ),
            }
        }
        self.note = Some(match &out[..] {
            [GroupChange::Add(g)] => format!("made {:?}", g.label),
            _ => format!("made {} rebinned group(s)", out.len()),
        });
        out
    }

    fn rebuild_plot(&mut self, groups: &[XasGroup]) {
        self.plot.clear();
        let (Some(Preview { made: Ok(s), .. }), Some(g)) =
            (&self.preview, self.target.and_then(|i| groups.get(i)))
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
                .set_x_markers(&[e0 + self.grid.emin, e0 + self.grid.emax], RED);
        }
    }

    fn report(&mut self, ui: &mut egui::Ui) {
        ui.strong("Rebinned");
        match &self.preview {
            Some(Preview { made: Ok(s), .. }) => ui.label(format!(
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
        groups: &[XasGroup],
        fallback: &ReduceParams,
        a: &crate::mcp::RebinArgs,
    ) -> Result<(String, Vec<GroupChange>), String> {
        let (which, grid) = self.check_mcp(groups, a)?;
        let first = which[0];
        self.open = true;
        self.grid = grid;
        self.target = Some(first);
        self.note = None;
        self.failures.clear();
        self.rebin_target(groups);
        let shown = match &self.preview {
            Some(Preview { made: Ok(s), .. }) => Ok(format!(
                "{}: from {} points to {} points",
                groups[first].label,
                s.from,
                s.energy.len()
            )),
            Some(Preview { made: Err(e), .. }) => Err(e.clone()),
            None => Err("nothing rebinned".to_owned()),
        };
        if !a.make_group.unwrap_or(false) {
            return shown.map(|msg| (msg, Vec::new()));
        }
        // As "Rebin N checked": each group that can be is made, the rest named.
        let out = self.make(groups, which, fallback);
        let mut note = self.note.clone().unwrap_or_default();
        if let Some(e) = self.failures.joined("; ") {
            note.push_str(&format!("; not rebinned: {e}"));
        }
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
        groups: &[XasGroup],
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
                .target
                .or_else(|| groups.iter().position(has_mu))
                .into_iter()
                .collect(),
        };
        if which.is_empty() {
            return Err("pick a group with μ(E)".to_owned());
        }
        let mut grid = self.grid;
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
