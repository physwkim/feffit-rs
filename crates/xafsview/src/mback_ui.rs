//! The **MBACK / NEXAFS normalization** window: match μ(E) to the tabulated
//! Chantler `f''(E)` so the edge step is set by atomic data rather than a
//! polynomial fit (Weng, Waldo & Penner-Hahn).
//!
//! This is the one Phase-8 feature that joins both halves of the stack: the
//! Chantler `f2` comes from [`xraydb`] (keyed by element + energy grid) and the
//! fit itself is the headless [`mback_norm`] engine. The
//! window plots the MBACK-normalized spectrum against the group's existing
//! polynomial normalization for comparison.

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::digits::statistic;
use feffit::xasdata::process::e0::check_e0;
use feffit::xasdata::{
    Edge, MbackNorm, MbackNormParams, ReduceError, ReduceParams, XasGroup, mback_norm,
};
use rsplot::YAxis;
use xraydb::XrayDb;

use crate::failures::reason;
use crate::group_tools::{Pick, Said, e0_tails, has_mu, pick_or_kept, show_mark};
use crate::limit::Limit;
use crate::plot::{BLUE, ORANGE, RED};
use crate::session::{Computed, Groups, Held, Input, Kept};
use crate::work::{Made, Work};

#[cfg(test)]
mod saved;

/// Selectable absorption edges (those MBACK handles).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EdgeSel {
    K,
    L1,
    L2,
    L3,
}

impl EdgeSel {
    const ALL: [EdgeSel; 4] = [EdgeSel::K, EdgeSel::L1, EdgeSel::L2, EdgeSel::L3];
    fn label(self) -> &'static str {
        match self {
            EdgeSel::K => "K",
            EdgeSel::L1 => "L1",
            EdgeSel::L2 => "L2",
            EdgeSel::L3 => "L3",
        }
    }
    fn to_engine(self) -> Edge {
        match self {
            EdgeSel::K => Edge::K,
            EdgeSel::L1 => Edge::L1,
            EdgeSel::L2 => Edge::L2,
            EdgeSel::L3 => Edge::L3,
        }
    }
    /// The next-higher edge whose energy caps `norm2` (L2→L1, L3→L2), if any.
    fn capping_edge(self) -> Option<&'static str> {
        match self {
            EdgeSel::L3 => Some("L2"),
            EdgeSel::L2 => Some("L1"),
            EdgeSel::K | EdgeSel::L1 => None,
        }
    }
}

/// What a run is made of and with, each `None` where it is not set.
#[derive(Clone, PartialEq)]
struct MbackSettings {
    spectrum: Option<Input>,
    z: Option<u16>,
    edge: Option<EdgeSel>,
}

/// One MBACK result on the (deduplicated) energy grid, ready to plot.
#[derive(Clone)]
struct MbackResult {
    settings: MbackSettings,
    /// The spectrum's energies and polynomial normalization at the run.
    energy: Vec<f64>,
    poly: Option<Vec<f64>>,
    norm: Vec<f64>,
    edge_step: f64,
    edge_step_poly: f64,
}

impl Computed for MbackResult {
    fn used(&self) -> Vec<&Input> {
        self.settings.spectrum.iter().collect()
    }

    fn skipped(&self) -> Vec<&Input> {
        Vec::new()
    }
}

pub(crate) const Z: Limit<u16> = Limit::new("z", 1..=98);

/// Where a run's E0 and ranges are set.
const SET: &str = "E0 and the ranges are set on the Autobk tab";

/// The element and the edge, each `None` where neither given nor guessed.
type Setting = (Option<u16>, Option<EdgeSel>);

/// The spectrum, Z and edge of a run.
type Run = (Pick, Setting);

/// The MBACK / NEXAFS normalization window.
pub struct MbackWindow {
    pub open: bool,
    db: XrayDb,
    plot: crate::plot::Plot,
    target: Pick,
    z: Option<u16>,
    edge: Option<EdgeSel>,
    /// Whether Z or the edge was set by hand for the target; else both are
    /// guessed from the E0 it has.
    given: bool,
    result: Kept<MbackResult>,
    /// Why the last run gave none.
    failed: Said<Run, Held<String>>,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

impl Work for MbackWindow {
    fn work(&self, groups: &Groups) -> Vec<Made> {
        let result = self.result.get(groups);
        let result = result.map(|_| Made::One("the MBACK normalization"));
        result.into_iter().collect()
    }
}

impl MbackWindow {
    /// The window's plot, for gestures made without the pointer (MCP `graph`).
    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
    }

    /// Build the window with its own plot (`PlotId` 6).
    pub fn new(render_state: &RenderState) -> Self {
        let mut plot = crate::plot::Plot::new(render_state, 6);
        plot.set_graph_title("MBACK");
        plot.set_empty_hint("Pick a group to normalize and plot.");
        Self {
            open: false,
            db: XrayDb::new(),
            plot,
            target: Pick::default(),
            z: Some(26),
            edge: Some(EdgeSel::K),
            given: false,
            result: Kept::default(),
            failed: Said::default(),
            dirty: true,
            drawn: 0,
        }
    }

    /// Render the window over `groups`.
    pub fn show(&mut self, ctx: &egui::Context, groups: &Groups) {
        if !self.open {
            return;
        }
        self.dirty |= groups.written_since(&mut self.drawn);
        let mut open = self.open;
        crate::window::detached_panels(
            ctx,
            "mback",
            "MBACK / NEXAFS normalization",
            &mut open,
            [820.0, 540.0],
            |ui| {
                egui::Panel::left("mback_controls")
                    .resizable(true)
                    .default_size(280.0)
                    .show(ui, |ui| {
                        crate::window::panel_scroll().show(ui, |ui| self.controls(ui, groups));
                    });
                crate::window::fill_with_footer(
                    ui,
                    "mback",
                    self,
                    |s, ui| s.stats(ui, groups),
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

    fn controls(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        ui.heading("MBACK");
        ui.label("Match μ(E) to tabulated f″(E) for an atomic-data edge step.");

        ui.separator();
        let has_mu = |g: &XasGroup| !g.mu.is_empty();
        if self.target.combo(ui, "Spectrum", groups, has_mu) {
            self.picked();
        }
        self.guess(groups);

        ui.separator();
        let before = (self.z, self.edge);
        ui.horizontal(|ui| {
            let name = ui.label("element Z");
            // 0 is no element's.
            let mut z = self.z.unwrap_or(0);
            let shown = |z: f64, _| match z {
                0.0 => "—".to_owned(),
                z => format!("{z:.0}"),
            };
            ui.add(crate::widgets::bounded(&mut z, Z.range).custom_formatter(shown))
                .labelled_by(name.id);
            self.z = (z != 0).then_some(z);
            ui.monospace(self.z.map_or("", |z| self.symbol(z)));
        });
        ui.horizontal(|ui| {
            ui.label("edge");
            for e in EdgeSel::ALL {
                ui.selectable_value(&mut self.edge, Some(e), e.label());
            }
        });
        self.given |= (self.z, self.edge) != before;
        crate::widgets::when_some(ui, self.note(groups), |ui, note| {
            ui.colored_label(ORANGE, note)
        });

        ui.separator();
        let picked = self.target.get(groups).is_some_and(has_mu);
        let can_run = picked && self.z.is_some() && self.edge.is_some();
        if ui
            .add_enabled(can_run, egui::Button::new("Run MBACK"))
            .clicked()
        {
            self.run(groups);
        }
        if !picked {
            ui.weak("Pick a spectrum with μ(E).");
        }
        if let Some(e) = self.failure(groups) {
            ui.colored_label(RED, e);
        }
    }

    /// A pick of the spectrum: what was run or set by hand before it is not of
    /// this pick.
    fn picked(&mut self) {
        self.given = false;
        self.result.clear();
        self.failed = Said::default();
        self.dirty = true;
    }

    fn symbol(&self, z: u16) -> &str {
        self.db.symbol(&z.to_string()).unwrap_or("?")
    }

    /// Z and the edge of `g`'s E0.
    fn guessed(&self, g: &XasGroup) -> Result<(u16, EdgeSel), String> {
        let guess = crate::edge::of_group(&self.db, g)?;
        let z = self.db.atomic_number(&guess.element);
        let edge = EdgeSel::ALL.into_iter().find(|e| e.label() == guess.label);
        z.ok().zip(edge).ok_or_else(|| {
            format!("MBACK takes a K, L1, L2 or L3 edge, and this spectrum's is {guess}")
        })
    }

    /// What the controls hold for `g`: what was set by hand for it, else its
    /// guess. Without one that is nothing, not what a group before it had.
    fn held(&self, g: Option<&XasGroup>, given: bool) -> Setting {
        match g {
            Some(g) if !given => self.guessed(g).ok().unzip(),
            _ => (self.z, self.edge),
        }
    }

    fn guess(&mut self, groups: &Groups) {
        (self.z, self.edge) = self.held(self.target.get(groups), self.given);
    }

    /// That `setting` lacks the element or the edge for a run on `g`, and why.
    fn lacks(&self, g: &XasGroup, setting: Setting) -> Option<String> {
        const ASK: &str = "set the element Z and the edge";
        if let (Some(_), Some(_)) = setting {
            return None;
        }
        Some(match self.guessed(g) {
            Ok(_) => ASK.to_owned(),
            Err(e) => format!("{e}: {ASK}"),
        })
    }

    /// What to check or set of the controls as they are.
    fn note(&self, groups: &Groups) -> Option<String> {
        let lacks = self.lacks(self.target.get(groups)?, (self.z, self.edge));
        lacks.or_else(|| self.far_edge(groups))
    }

    /// That the edge set is tabulated far from the target's E0. The fit does not
    /// tell: another element's f2 often matches the spectrum too.
    fn far_edge(&self, groups: &Groups) -> Option<String> {
        /// The right edge stood within 22 eV of E0 on 379 measured spectra.
        const FAR: f64 = 50.0;
        let e0 = self.target.get(groups)?.e0_or_find().ok()?;
        let (z, edge) = self.z.zip(self.edge)?;
        let tabulated = self.db.xray_edge(&z.to_string(), edge.label()).ok()?.energy;
        let off = tabulated - e0;
        (off.abs() > FAR).then(|| {
            format!(
                "{} {} is tabulated at {tabulated:.0} eV, {:.0} eV {} E0: check the element, \
                 the edge and E0",
                self.symbol(z),
                edge.label(),
                off.abs(),
                if off > 0.0 { "above" } else { "below" },
            )
        })
    }

    /// What a run uses, as the controls are now.
    fn settings(&self, groups: &Groups) -> MbackSettings {
        MbackSettings {
            spectrum: self.target.at(groups).map(|i| groups.input(i)),
            z: self.z,
            edge: self.edge,
        }
    }

    /// The settings line.
    fn told(&self, s: &MbackSettings) -> String {
        let z = s.z.map(|z| format!("Z {z} ({})", self.symbol(z)));
        let edge = s.edge.map(|e| format!("{} edge", e.label()));
        let of = match (z, edge) {
            (Some(z), Some(edge)) => format!("{z} {edge}"),
            (z, edge) => format!(
                "{}, {}",
                z.as_deref().unwrap_or("Z not set"),
                edge.as_deref().unwrap_or("edge not set")
            ),
        };
        let spectrum = s.spectrum.as_ref().map_or("none", |g| &g.label);
        format!("spectrum {spectrum}, {of}")
    }

    /// MCP `mback`: the controls in their on-screen order (spectrum pick →
    /// guess → Z / edge → Run MBACK), then the Edge step table.
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        a: &crate::mcp::MbackArgs,
    ) -> Result<String, String> {
        let (target, z, edge) = self.check_mcp(groups, a)?;
        self.open = true;
        self.target = target;
        if a.spectrum.is_some() {
            // A pick re-guesses the element and edge, the same group's too.
            self.picked();
        }
        self.guess(groups);
        self.given |= z.is_some() || edge.is_some();
        self.z = z.or(self.z);
        self.edge = edge.or(self.edge);
        let now = self.settings(groups);
        let settings = self.told(&now);
        let mut note = self
            .note(groups)
            .map(|note| format!("; {note}"))
            .unwrap_or_default();
        note.push_str(&e0_tails(self.target.get(groups)));
        if a.run.unwrap_or(true) {
            self.run(groups);
            if let Some(e) = self.failure(groups) {
                return Err(format!("{settings}: {e}{note}"));
            }
        }
        let steps = match self.result.get(groups) {
            Some((r, since)) => {
                let steps = format!(
                    "MBACK edge step {}, polynomial edge step {}{}",
                    statistic(r.edge_step, 5),
                    statistic(r.edge_step_poly, 5),
                    since.tail()
                );
                if r.settings == now {
                    steps
                } else {
                    let ran = self.told(&r.settings);
                    format!("not run; the last run, with {ran}: {steps}")
                }
            }
            None => "no result".to_owned(),
        };
        Ok(format!("{settings}: {steps}{note}"))
    }

    /// Every argument of an `mback` call checked, and what its run needs,
    /// the window left as it is: the spectrum, Z and the edge.
    fn check_mcp(&self, groups: &Groups, a: &crate::mcp::MbackArgs) -> Result<MbackCall, String> {
        let runs = a.run.unwrap_or(true);
        let target = pick_or_kept(groups, &a.spectrum, self.target, runs, has_mu, "μ(E)")?;
        let z = Z.check_opt(&a.z)?;
        let edge = match a.edge.as_deref().map(str::to_ascii_uppercase).as_deref() {
            None => None,
            Some("K") => Some(EdgeSel::K),
            Some("L1") => Some(EdgeSel::L1),
            Some("L2") => Some(EdgeSel::L2),
            Some("L3") => Some(EdgeSel::L3),
            Some(other) => return Err(format!("unknown edge {other:?}; one of K, L1, L2, L3")),
        };
        if runs {
            let g = target.get(groups);
            let g = g.ok_or("Pick a spectrum with μ(E).")?;
            let held = self.held(Some(g), self.given && a.spectrum.is_none());
            if let Some(e) = self.lacks(g, (z.or(held.0), edge.or(held.1))) {
                return Err(e);
            }
        }
        Ok((target, z, edge))
    }

    /// The settings a run is made with now.
    fn now(&self) -> Run {
        (self.target, (self.z, self.edge))
    }

    /// Why the last run failed, while its settings are still set.
    fn failure(&self, groups: &Groups) -> Option<&String> {
        self.failed.get(&self.now())?.get(groups)
    }

    fn run(&mut self, groups: &Groups) {
        self.failed = Said::default();
        self.result.clear();
        self.dirty = true;
        let (Some(at), Some((z, edge))) = (self.target.at(groups), self.z.zip(self.edge)) else {
            return;
        };
        let g = &groups[at];
        if g.mu.is_empty() {
            return;
        }
        let of = groups.stamps([at]);
        let e0 = g.e0_or_setting();
        // A group not computed yet can have one its data does not reach.
        if let Some(Err(e)) = e0.map(|e0| check_e0(g, e0)) {
            let e = format!("MBACK: {}; {SET}", reason(&g.label, &e));
            self.failed = Said::new(self.now(), Held::new(e, of));
            return;
        }
        let zs = z.to_string();
        // Chantler f″ on the spectrum's energy grid (xraydb).
        let f2 = match self.db.f2_chantler(&zs, &g.energy) {
            Ok(v) => v,
            Err(e) => {
                let e = format!("f2_chantler: {e}");
                self.failed = Said::new(self.now(), Held::new(e, of));
                return;
            }
        };
        // For L2/L3, cap norm2 below the next-higher edge.
        let next_edge_energy = edge.capping_edge().and_then(|lbl| {
            self.db
                .xray_edge(&zs, lbl)
                .ok()
                .map(|e: xraydb::XrayEdge| e.energy)
        });
        // As larch: the ranges the group was normalized with, else its defaults.
        let defaults = ReduceParams::default();
        let own = &g.settings(&defaults).pre;
        let params = MbackNormParams {
            e0,
            pre1: own.pre1,
            pre2: own.pre2,
            norm1: own.norm1,
            norm2: own.norm2,
            nnorm: own.nnorm,
            nvict: own.nvict,
            next_edge_energy,
            edge: edge.to_engine(),
        };
        let mb: MbackNorm = match mback_norm(&g.energy, &g.mu, &f2, &params) {
            Ok(mb) => mb,
            Err(e) => {
                let e = Self::refusal(edge, &e);
                self.failed = Said::new(self.now(), Held::new(e, of));
                return;
            }
        };
        let result = MbackResult {
            settings: self.settings(groups),
            energy: g.energy.clone(),
            poly: g.norm.clone(),
            norm: mb.norm,
            edge_step: mb.edge_step,
            edge_step_poly: g.edge_step.unwrap_or(mb.edge_step_poly),
        };
        self.result = Kept::new(result);
    }

    /// Why the fit was refused and, where that can lie in the spectrum's E0 and
    /// ranges, where those are set.
    fn refusal(edge: EdgeSel, e: &ReduceError) -> String {
        match (e, edge.capping_edge()) {
            (ReduceError::BadNumber(b), Some(next)) if b.name == "next_edge_energy" => format!(
                "MBACK: the normalization range (norm1 to norm2) starts above the {next} edge, \
                 where it has to end; {SET}"
            ),
            (
                ReduceError::NoEdge { .. }
                | ReduceError::NoMatch { .. }
                | ReduceError::TooFewPoints { .. },
                _,
            ) => format!("MBACK: {e}; {SET}"),
            _ => format!("MBACK: {e}"),
        }
    }

    fn rebuild_plot(&mut self, groups: &Groups) {
        self.plot.clear();
        self.plot.set_graph_title("MBACK");
        let Some((r, since)) = self.result.get(groups) else {
            return;
        };
        self.plot.set_graph_title(since.titled("MBACK"));
        self.plot.set_graph_x_label("Energy (eV)");
        self.plot.set_graph_y_label("normalized μ(E)", YAxis::Left);
        // mback_norm dedups the energy grid; plot only when lengths line up.
        if r.norm.len() == r.energy.len() {
            self.plot
                .add_curve_with_legend(&r.energy, &r.norm, BLUE, "MBACK norm");
        }
        if let Some(poly) = &r.poly
            && poly.len() == r.energy.len()
        {
            self.plot
                .add_curve_with_legend(&r.energy, poly, ORANGE, "polynomial norm");
        }
    }

    fn stats(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        ui.strong("Edge step");
        let Some((r, since)) = self.result.get(groups) else {
            ui.weak("Run MBACK to compare the atomic-data and polynomial steps.");
            return;
        };
        show_mark(ui, &since);
        ui.weak(self.told(&r.settings));
        egui::Grid::new("mback_stats").striped(true).show(ui, |ui| {
            ui.label("MBACK edge step");
            ui.monospace(statistic(r.edge_step, 5));
            ui.end_row();
            ui.label("polynomial edge step");
            ui.monospace(statistic(r.edge_step_poly, 5));
            ui.end_row();
        });
    }
}

/// A checked `mback` call's spectrum, Z and edge.
type MbackCall = (Pick, Option<u16>, Option<EdgeSel>);
