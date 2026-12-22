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
use feffit::xasdata::{
    Edge, MbackNorm, MbackNormParams, ReduceError, ReduceParams, XasGroup, mback_norm,
};
use rsplot::YAxis;
use xraydb::XrayDb;

use crate::group_tools::{Pick, Said, pick};
use crate::limit::Limit;
use crate::plot::{BLUE, ORANGE, RED};
use crate::session::{Groups, Held};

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
    /// From xraydb's IUPAC edge label; anything MBACK does not handle (M5)
    /// falls back to K.
    fn from_label(label: &str) -> Self {
        match label {
            "L1" => EdgeSel::L1,
            "L2" => EdgeSel::L2,
            "L3" => EdgeSel::L3,
            _ => EdgeSel::K,
        }
    }
}

/// Element symbol / edge label guess for an absorption-edge energy `e0`: the
/// K or L3 edge tabulated at `e0` itself, as an e0 calibrated or set to the
/// tabulated value has, else the nearest K edge within `EDGE_TOL` eV, else the
/// nearest L3 edge within it, else xraydb's nearest edge of any kind. An L1 or
/// L2 edge at `e0` itself does not count: Ce L1 lies among the energies of
/// Mn K's rise. A measured e0 (the derivative
/// maximum) sits a few eV *above* its tabulated edge, so the plain
/// nearest-of-any rule picked whichever other element's edge happened to lie
/// there: Mn K data at 6551 eV came back as Ce L1 (6549 eV) over Mn K
/// (6539 eV). K then L3 is the order in which those edges are measured.
pub(crate) fn guess_edge(db: &XrayDb, e0: f64) -> Option<(String, String)> {
    /// Chemical shift + calibration offset of a measured e0 from its tabulated
    /// edge stays well inside this; the nearest K edge of another element is
    /// hundreds of eV away, and the one close K/L3 pair (Ni K 8333 / Er L3
    /// 8358 eV) still resolves for an Er e0 above its edge.
    const EDGE_TOL: f64 = 25.0;
    for tol in [0.0, EDGE_TOL] {
        for edge in ["K", "L3"] {
            if let Some((sym, label)) = db.guess_edge(e0, Some(&[edge]))
                && let Ok(x) = db.xray_edge(&sym, &label)
                && (x.energy - e0).abs() <= tol
            {
                return Some((sym, label));
            }
        }
    }
    db.guess_edge(e0, None)
}

/// [`guess_edge`] as the window's Z / edge default.
fn guess_element_edge(db: &XrayDb, e0: f64) -> Option<(u16, EdgeSel)> {
    let (sym, label) = guess_edge(db, e0)?;
    let z = db.atomic_number(&sym).ok()?;
    Some((z, EdgeSel::from_label(&label)))
}

/// One MBACK result on the (deduplicated) energy grid, ready to plot.
struct MbackResult {
    /// The settings it was run with ([`MbackWindow::settings`]).
    settings: String,
    norm: Vec<f64>,
    edge_step: f64,
    edge_step_poly: f64,
}

pub(crate) const Z: Limit<u16> = Limit::new("z", 1..=98);

/// The spectrum, Z and edge of a run.
type Run = (Pick, u16, EdgeSel);

/// The MBACK / NEXAFS normalization window.
pub struct MbackWindow {
    pub open: bool,
    db: XrayDb,
    plot: crate::plot::Plot,
    target: Pick,
    z: u16,
    edge: EdgeSel,
    /// Whether Z or the edge was set by hand for the target; else both are
    /// guessed from the E0 it has.
    given: bool,
    /// Of the target.
    result: Held<MbackResult>,
    /// Why the last run gave none.
    failed: Said<Run, Held<String>>,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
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
            z: 26,
            edge: EdgeSel::K,
            given: false,
            result: Held::default(),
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
            ui.add(crate::widgets::bounded(&mut self.z, Z.range))
                .labelled_by(name.id);
            let sym = self.db.symbol(&self.z.to_string()).unwrap_or("?");
            ui.monospace(sym);
        });
        ui.horizontal(|ui| {
            ui.label("edge");
            for e in EdgeSel::ALL {
                ui.selectable_value(&mut self.edge, e, e.label());
            }
        });
        self.given |= (self.z, self.edge) != before;
        crate::widgets::when_some(ui, self.far_edge(groups), |ui, far| {
            ui.colored_label(ORANGE, far)
        });

        ui.separator();
        let can_run = self.target.get(groups).is_some_and(has_mu);
        if ui
            .add_enabled(can_run, egui::Button::new("Run MBACK"))
            .clicked()
        {
            self.run(groups);
        }
        if !can_run {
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

    /// Z and the edge of the target's E0, unless set by hand. A target without
    /// a guess leaves them as they are.
    fn guess(&mut self, groups: &Groups) {
        if !self.given
            && let Some(e0) = self.target.get(groups).and_then(|g| g.e0)
            && let Some(guess) = guess_element_edge(&self.db, e0)
        {
            (self.z, self.edge) = guess;
        }
    }

    /// That the edge set is tabulated far from the target's E0. The fit does not
    /// tell: another element's f2 often matches the spectrum too.
    fn far_edge(&self, groups: &Groups) -> Option<String> {
        /// The right edge stood within 22 eV of E0 on 379 measured spectra.
        const FAR: f64 = 50.0;
        let e0 = self.target.get(groups)?.e0_or_setting()?;
        let z = self.z.to_string();
        let tabulated = self.db.xray_edge(&z, self.edge.label()).ok()?.energy;
        let off = tabulated - e0;
        (off.abs() > FAR).then(|| {
            format!(
                "{} {} is tabulated at {tabulated:.0} eV, {:.0} eV {} E0: check the element, \
                 the edge and E0",
                self.db.symbol(&z).unwrap_or("?"),
                self.edge.label(),
                off.abs(),
                if off > 0.0 { "above" } else { "below" },
            )
        })
    }

    /// What a run uses, as the controls are now.
    fn settings(&self, groups: &Groups) -> String {
        format!(
            "spectrum {}, Z {} ({}) {} edge",
            self.target.get(groups).map_or("none", |g| g.label.as_str()),
            self.z,
            self.db.symbol(&self.z.to_string()).unwrap_or("?"),
            self.edge.label()
        )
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
        if let Some(z) = z {
            self.z = z;
        }
        if let Some(e) = edge {
            self.edge = e;
        }
        if a.run.unwrap_or(true) {
            self.run(groups);
            if let Some(e) = self.failure(groups) {
                return Err(e.clone());
            }
        }
        let settings = self.settings(groups);
        let steps = match self.result.get(groups) {
            Some(r) => {
                let steps = format!(
                    "MBACK edge step {}, polynomial edge step {}",
                    statistic(r.edge_step, 5),
                    statistic(r.edge_step_poly, 5)
                );
                if r.settings == settings {
                    steps
                } else {
                    format!("not run; the last run, with {}: {steps}", r.settings)
                }
            }
            None => "no result".to_owned(),
        };
        let far = self.far_edge(groups);
        let far = far.map(|far| format!("; {far}")).unwrap_or_default();
        Ok(format!("{settings}: {steps}{far}"))
    }

    /// Every argument of an `mback` call checked, and what its run needs,
    /// the window left as it is: the spectrum, Z and the edge.
    fn check_mcp(&self, groups: &Groups, a: &crate::mcp::MbackArgs) -> Result<MbackCall, String> {
        let target = match &a.spectrum {
            Some(g) => {
                let place = pick(groups, g, |g| !g.mu.is_empty(), "μ(E)")?;
                Pick::of(groups, Some(place))
            }
            None => self.target,
        };
        let z = Z.check_opt(&a.z)?;
        let edge = match a.edge.as_deref().map(str::to_ascii_uppercase).as_deref() {
            None => None,
            Some("K") => Some(EdgeSel::K),
            Some("L1") => Some(EdgeSel::L1),
            Some("L2") => Some(EdgeSel::L2),
            Some("L3") => Some(EdgeSel::L3),
            Some(other) => return Err(format!("unknown edge {other:?}; one of K, L1, L2, L3")),
        };
        if a.run.unwrap_or(true) && target.at(groups).is_none() {
            return Err("Pick a spectrum with μ(E).".to_owned());
        }
        Ok((target, z, edge))
    }

    /// The settings a run is made with now.
    fn now(&self) -> Run {
        (self.target, self.z, self.edge)
    }

    /// Why the last run failed, while its settings are still set.
    fn failure(&self, groups: &Groups) -> Option<&String> {
        self.failed.get(&self.now())?.get(groups)
    }

    fn run(&mut self, groups: &Groups) {
        self.failed = Said::default();
        self.result.clear();
        self.dirty = true;
        let Some(at) = self.target.at(groups) else {
            return;
        };
        let g = &groups[at];
        if g.mu.is_empty() {
            return;
        }
        let of = groups.stamps([at]);
        let zs = self.z.to_string();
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
        let next_edge_energy = self.edge.capping_edge().and_then(|lbl| {
            self.db
                .xray_edge(&zs, lbl)
                .ok()
                .map(|e: xraydb::XrayEdge| e.energy)
        });
        // As larch: the ranges the group was normalized with, else its defaults.
        let defaults = ReduceParams::default();
        let own = &g.settings(&defaults).pre;
        let params = MbackNormParams {
            e0: g.e0_or_setting(),
            pre1: own.pre1,
            pre2: own.pre2,
            norm1: own.norm1,
            norm2: own.norm2,
            nnorm: own.nnorm,
            nvict: own.nvict,
            next_edge_energy,
            edge: self.edge.to_engine(),
        };
        let mb: MbackNorm = match mback_norm(&g.energy, &g.mu, &f2, &params) {
            Ok(mb) => mb,
            Err(e) => {
                let e = self.refusal(&e);
                self.failed = Said::new(self.now(), Held::new(e, of));
                return;
            }
        };
        let result = MbackResult {
            settings: self.settings(groups),
            norm: mb.norm,
            edge_step: mb.edge_step,
            edge_step_poly: g.edge_step.unwrap_or(mb.edge_step_poly),
        };
        self.result = Held::new(result, of);
    }

    /// Why the fit was refused and, where that can lie in the spectrum's E0 and
    /// ranges, where those are set.
    fn refusal(&self, e: &ReduceError) -> String {
        const SET: &str = "E0 and the ranges are set on the Autobk tab";
        match (e, self.edge.capping_edge()) {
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
        let Some(g) = self.target.get(groups) else {
            return;
        };
        let Some(r) = self.result.get(groups) else {
            return;
        };
        self.plot.set_graph_x_label("Energy (eV)");
        self.plot.set_graph_y_label("normalized μ(E)", YAxis::Left);
        // mback_norm dedups the energy grid; plot only when lengths line up.
        if r.norm.len() == g.energy.len() {
            self.plot
                .add_curve_with_legend(&g.energy, &r.norm, BLUE, "MBACK norm");
        }
        if let Some(poly) = &g.norm
            && poly.len() == g.energy.len()
        {
            self.plot
                .add_curve_with_legend(&g.energy, poly, ORANGE, "polynomial norm");
        }
    }

    fn stats(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        ui.strong("Edge step");
        let Some(r) = self.result.get(groups) else {
            ui.weak("Run MBACK to compare the atomic-data and polynomial steps.");
            return;
        };
        ui.weak(&r.settings);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// K wins within tolerance even when another element's L edge is nearer
    /// (Mn K 6539 vs Ce L1 6549 for an e0 of 6551); an L3 e0 with no K edge in
    /// range resolves to L3, including the close Ni K / Er L3 pair.
    #[test]
    fn edge_guess_prefers_k_then_l3() {
        let db = XrayDb::new();
        assert_eq!(guess_element_edge(&db, 6551.0), Some((25, EdgeSel::K)));
        assert_eq!(guess_element_edge(&db, 11566.0), Some((78, EdgeSel::L3)));
        assert_eq!(guess_element_edge(&db, 8362.0), Some((68, EdgeSel::L3)));
        assert_eq!(guess_element_edge(&db, 8340.0), Some((28, EdgeSel::K)));
        assert_eq!(guess_element_edge(&db, 8358.0), Some((68, EdgeSel::L3)));
        assert_eq!(guess_element_edge(&db, 6548.0), Some((25, EdgeSel::K)));
    }
}
