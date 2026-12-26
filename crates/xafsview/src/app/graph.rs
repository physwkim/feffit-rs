//! The graph the Autobk and Feffit tabs share. They draw different content
//! into one plot, so what draws for one of them is private here: a change made
//! while the other is shown can only redraw the one shown.

use feffit::xasdata::XasGroup;
use feffit::xasdata::process::derivative_gaps;

use super::{GLITCH_MARKER, Tab, XafsViewApp, spans_overlap, unfocused_runs};
use crate::feffit_ui::{FeffitPlot, PlotPart, PlotSpace};
use crate::reduce_ui::GraphType;
use crate::widgets::{extent, signal_unit};

/// The writes to the group list and the settings the shared plot was last drawn
/// from. A fit says itself when it is done: its curves are not compared.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct DrawnFrom {
    groups: u64,
    current: Option<usize>,
    graph: GraphType,
    kweight: i32,
    show_all_groups: bool,
    show_bkg: bool,
    stack: f64,
    fit: (PlotSpace, PlotPart),
    show_all_fits: bool,
}

/// Why the derivative `graph` draws of `g` has gaps.
fn gaps(g: &XasGroup, graph: GraphType) -> Option<String> {
    let y = match graph {
        GraphType::MuDeriv | GraphType::MuBkgEDeriv => &g.mu,
        GraphType::BkgEDeriv | GraphType::BkgEDeriv2 => g.bkg.as_ref()?,
        GraphType::MuBkg
        | GraphType::KChi
        | GraphType::ChiR
        | GraphType::ChiQ
        | GraphType::BkgKDeriv
        | GraphType::Norm => return None,
    };
    derivative_gaps(&g.label, &g.energy, y)
}

impl XafsViewApp {
    /// Draw the shared plot again when it shows another tab, or what it is
    /// drawn from changed: what writes a group or a setting need not say so.
    pub(super) fn redraw_graph(&mut self) {
        if self.tab != self.last_tab || self.drawn != Some(self.drawn_from()) {
            self.replot_active_tab();
        }
    }

    fn drawn_from(&self) -> DrawnFrom {
        let mut groups = 0;
        self.session.groups.written_since(&mut groups);
        DrawnFrom {
            groups,
            current: self.session.current,
            graph: self.reduction.graph,
            kweight: self.reduction.kweight,
            show_all_groups: self.show_all_groups,
            show_bkg: self.show_bkg,
            stack: self.stack,
            fit: self.feffit.plot_selection(),
            show_all_fits: self.feffit_show_all_fits,
        }
    }

    /// Repopulate the shared plot for the tab showing it. Tabs without the
    /// shared plot leave it alone: it is drawn when one with it is shown.
    pub(super) fn replot_active_tab(&mut self) {
        self.last_tab = self.tab;
        self.drawn = Some(self.drawn_from());
        match self.tab {
            Tab::Autobk => self.replot_graph(),
            Tab::Feffit => self.replot_feffit(),
            Tab::Folders | Tab::FeffitTxt | Tab::Atoms | Tab::Feff => {}
        }
    }

    /// Mark the glitch candidates on the shared plot when it shows the group
    /// they were found on, and take the marks off when it does not.
    pub(super) fn mark_glitches(&mut self) {
        let shown = self.tab == Tab::Autobk
            && self.reduction.graph.x_is_energy()
            && self.glitches.of() == self.session.groups.stamps(self.session.current);
        let found = self.glitches.get(&self.session.groups);
        let xs = found.filter(|_| shown).map_or(&[][..], Vec::as_slice);
        self.plot.set_x_markers(xs, GLITCH_MARKER);
    }

    /// Redraw the shared plot for the active group according to the selected
    /// [`GraphType`]. Curves that need a stage not yet computed are skipped.
    fn replot_graph(&mut self) {
        // The Autobk tab's own graph: the current group's base curves, plus the
        // other loaded groups overlaid after Multiple_data (the current group is
        // already drawn in full by `replot_graph_base`). Plot Data is a separate
        // window now and draws its loaded files onto its own graph.
        //
        // Declared rebuild instead of clear-and-re-add: with tens of groups
        // loaded, recreating every curve's GPU buffers on each replot dominates
        // the cost of every interaction; the declare diff touches only the
        // curves that actually changed.
        self.plot.begin_declare();
        let shown = self.session.current_group();
        self.gaps = shown
            .and_then(|g| gaps(g, self.reduction.graph))
            .into_iter()
            .collect();
        self.replot_graph_base();
        if self.show_all_groups {
            self.overlay_other_groups();
        }
        let changed = self.plot.commit_declare();
        self.mark_glitches();
        // On the k-weighted χ graphs, y-autoscale over the FT k-window only:
        // the AUTOBK spline can hook sharply at the data end (parity with the
        // original tool), and fitting y to the hook squashes the oscillations
        // the analysis actually uses. Only on a content change, so a no-op
        // replot preserves the user's zoom like the declare diff does — and
        // only while the toolbar's Y-autoscale toggle is on, like rsplot's own
        // content-change refit (an off axis keeps the user's manual limits).
        if changed
            && self.plot.plot().y_autoscale()
            && matches!(self.reduction.graph, GraphType::KChi | GraphType::ChiQ)
            && let Some((lo, hi)) = self
                .plot
                .y_bounds_in_x_window(self.reduction.kmin, self.reduction.kmax)
        {
            let pad = if hi > lo { 0.05 * (hi - lo) } else { 1.0 };
            self.plot
                .set_graph_y_limits(lo - pad, hi + pad, rsplot::YAxis::Left);
        }
    }

    /// Overlay the *other* loaded groups' principal curve for the selected graph
    /// type onto the shared plot — the batch-comparison view behind
    /// [`show_all_groups`]. The current group is skipped (already drawn in full by
    /// [`replot_graph_base`](Self::replot_graph_base)); the others use palette colours past the current
    /// group's BLUE / ORANGE, legended by group label.
    ///
    /// [`show_all_groups`]: Self::show_all_groups
    fn overlay_other_groups(&mut self) {
        let graph = self.reduction.graph;
        let kweight = self.reduction.kweight;
        let stack = self.stack;
        let cur = self.session.current;
        let palette = &crate::plot::PALETTE;
        // On an energy axis a group at another edge (Mn at 6.5 keV next to Pt
        // at 11.5 keV) squeezes both onto slivers of a 5 keV span, so only the
        // groups whose energy range overlaps the focused group's are compared.
        // k, R and q axes are shared by every group and need no such cut.
        let focused = cur
            .and_then(|i| self.session.groups.get(i))
            .and_then(|g| Self::group_principal_curve(g, graph, kweight));
        let mut extents: Vec<f64> = focused
            .iter()
            .filter_map(|(_, y)| extent(y.iter().copied()))
            .collect();
        let cur_x = focused.map(|(x, _)| x).filter(|_| graph.x_is_energy());
        let mut j = 0usize;
        for (i, g) in self.session.groups.iter().enumerate() {
            if Some(i) == cur {
                continue;
            }
            if let Some((x, y)) = Self::group_principal_curve(g, graph, kweight) {
                if cur_x.as_deref().is_some_and(|cx| !spans_overlap(cx, &x)) {
                    continue;
                }
                extents.extend(extent(y.iter().copied()));
                self.gaps.extend(gaps(g, graph));
                // Skip BLUE / ORANGE (the current group's colours) so a comparison
                // curve never shares the focused group's colour.
                let color = palette[2 + j % (palette.len() - 2)];
                // Waterfall: lift the j-th comparison curve by (j+1)·stack above
                // the focused group (baseline, offset 0), mirroring Plot Data's
                // per-trace idx·stack. stack == 0 leaves the curve at its level.
                let off = (j + 1) as f64 * stack;
                let y: Vec<f64> = if off != 0.0 {
                    y.iter().map(|v| v + off).collect()
                } else {
                    y
                };
                let of = crate::plot::CurveOf::Group(self.session.groups.stamp(i));
                self.plot.add_curve_of(of, &x, &y, color, &g.label);
                j += 1;
            }
        }
        self.stack_unit = signal_unit(extents);
    }

    /// Draw the Autobk tab's own base curves for the selected graph type into the
    /// (already-cleared) shared plot. Called only by [`replot_graph`](Self::replot_graph), which then
    /// appends the Plot Data overlay.
    fn replot_graph_base(&mut self) {
        use crate::plot::{BLUE, CurveOf, ORANGE};

        let graph = self.reduction.graph;
        let kweight = self.reduction.kweight;
        let show_bkg = self.show_bkg;
        let (Some(g), Some(stamp)) = (self.session.current_group(), self.session.current_stamp())
        else {
            self.plot.set_graph_title("XAFSView");
            return;
        };
        let of = || CurveOf::Group(stamp);
        // Title the graph with the scan it shows: with tens of groups loaded,
        // the axis labels say *what* is plotted but not *which* scan.
        self.plot.set_graph_title(g.label.as_str());

        // Derivative w.r.t. x the way the engine computes dμ/dE
        // (`np.gradient(y)/np.gradient(x)`), shared by the derivative graph types.
        use feffit::xasproc::mathutils::dmude as deriv;

        match graph {
            GraphType::MuBkg => {
                self.plot.set_graph_x_label("Energy (eV)");
                self.plot.set_graph_y_label("μ(E)", rsplot::YAxis::Left);
                if !g.energy.is_empty() {
                    // Legend the μ(E) trace with the data's own name (the y-axis
                    // already says it is μ(E)), so the AUTOBK view identifies which
                    // scan is shown rather than repeating "μ(E)".
                    self.plot
                        .add_curve_of(of(), &g.energy, &g.mu, BLUE, &g.label);
                }
                if show_bkg && let Some(bkg) = &g.bkg {
                    self.plot
                        .add_curve_of(of(), &g.energy, bkg, ORANGE, "background");
                }
            }
            GraphType::KChi => {
                self.plot.set_graph_x_label("k (Å⁻¹)");
                self.plot.set_graph_y_label("kʷ·χ(k)", rsplot::YAxis::Left);
                if let (Some(k), Some(chi)) = (&g.k, &g.chi) {
                    let y: Vec<f64> = k
                        .iter()
                        .zip(chi)
                        .map(|(&kk, &c)| c * kk.powi(kweight))
                        .collect();
                    self.plot.add_curve_of(of(), k, &y, BLUE, &g.label);
                }
            }
            GraphType::ChiR => {
                self.plot.set_graph_x_label("R (Å)");
                self.plot.set_graph_y_label("|χ(R)|", rsplot::YAxis::Left);
                if let (Some(r), Some(mag)) = (&g.r, &g.chir_mag) {
                    self.plot.add_curve_of(of(), r, mag, BLUE, &g.label);
                }
            }
            GraphType::ChiQ => {
                // Fourier-filtered EXAFS: the R-windowed back-transform Re[χ(q)]
                // (carrying the forward FT's k-weight) overlaid on the original
                // kʷ·χ(k), so the R-window's effect reads directly against the
                // unfiltered signal on the shared k≈q axis.
                self.plot.set_graph_x_label("q (Å⁻¹)");
                self.plot.set_graph_y_label("kʷ·χ(q)", rsplot::YAxis::Left);
                if let (Some(k), Some(chi)) = (&g.k, &g.chi) {
                    let y: Vec<f64> = k
                        .iter()
                        .zip(chi)
                        .map(|(&kk, &c)| c * kk.powi(kweight))
                        .collect();
                    self.plot.add_curve_of(of(), k, &y, BLUE, &g.label);
                }
                if let (Some(q), Some(re)) = (&g.q, &g.chiq_re) {
                    self.plot
                        .add_curve_of(of(), q, re, ORANGE, "Re[χ(q)] (filtered)");
                }
            }
            GraphType::MuDeriv => {
                // XMU' + XMU'': first and second derivative of the raw μ(E).
                // Works on just-loaded data — no AUTOBK needed.
                self.plot.set_graph_x_label("Energy (eV)");
                self.plot
                    .set_graph_y_label("dμ/dE  ·  d²μ/dE²", rsplot::YAxis::Left);
                if !g.energy.is_empty() && !g.mu.is_empty() {
                    let d1 = deriv(&g.mu, &g.energy);
                    let d2 = deriv(&d1, &g.energy);
                    self.plot.add_curve_of(of(), &g.energy, &d1, BLUE, &g.label);
                    self.plot
                        .add_curve_of(of(), &g.energy, &d2, ORANGE, "XMU''");
                }
            }
            GraphType::BkgEDeriv => {
                // BKG(E)': first derivative of the background μ0(E).
                self.plot.set_graph_x_label("Energy (eV)");
                self.plot
                    .set_graph_y_label("d(BKG)/dE", rsplot::YAxis::Left);
                if let Some(bkg) = &g.bkg {
                    let d1 = deriv(bkg, &g.energy);
                    self.plot.add_curve_of(of(), &g.energy, &d1, BLUE, &g.label);
                }
            }
            GraphType::BkgKDeriv => {
                // BKG(k)': derivative in k of the k-space background. The k-space
                // background is μ0−μ = −edge_step·χ on the k grid (the `k.bkg`
                // file's quantity).
                self.plot.set_graph_x_label("k (Å⁻¹)");
                self.plot
                    .set_graph_y_label("d(BKG)/dk", rsplot::YAxis::Left);
                if let (Some(k), Some(chi), Some(step)) = (&g.k, &g.chi, g.edge_step) {
                    let bkg_k: Vec<f64> = chi.iter().map(|&c| -step * c).collect();
                    let d1 = deriv(&bkg_k, k);
                    self.plot.add_curve_of(of(), k, &d1, BLUE, &g.label);
                }
            }
            GraphType::MuBkgEDeriv => {
                // XMU' + BKG(E)': raw-μ derivative and background derivative
                // overlaid (compare where the spline tracks the edge).
                self.plot.set_graph_x_label("Energy (eV)");
                self.plot
                    .set_graph_y_label("dμ/dE  ·  d(BKG)/dE", rsplot::YAxis::Left);
                if !g.energy.is_empty() && !g.mu.is_empty() {
                    let dmu = deriv(&g.mu, &g.energy);
                    self.plot
                        .add_curve_of(of(), &g.energy, &dmu, BLUE, &g.label);
                }
                if let Some(bkg) = &g.bkg {
                    let dbkg = deriv(bkg, &g.energy);
                    self.plot
                        .add_curve_of(of(), &g.energy, &dbkg, ORANGE, "BKG(E)'");
                }
            }
            GraphType::BkgEDeriv2 => {
                // BKG(E)'': second derivative of the background μ0(E).
                self.plot.set_graph_x_label("Energy (eV)");
                self.plot
                    .set_graph_y_label("d²(BKG)/dE²", rsplot::YAxis::Left);
                if let Some(bkg) = &g.bkg {
                    let d1 = deriv(bkg, &g.energy);
                    let d2 = deriv(&d1, &g.energy);
                    self.plot.add_curve_of(of(), &g.energy, &d2, BLUE, &g.label);
                }
            }
            GraphType::Norm => {
                self.plot.set_graph_x_label("Energy (eV)");
                self.plot
                    .set_graph_y_label("normalized μ(E)", rsplot::YAxis::Left);
                // Athena/XAFSView convention: the "normalized" view shows the
                // *flattened* μ (post-edge curvature removed, lifted to ~1),
                // not the plain edge-step normalization (which keeps the
                // post-edge slope). Fall back to `norm` only if flattening is
                // somehow unavailable — `reduce` always sets them together.
                if let Some(flat) = g.flat.as_ref().or(g.norm.as_ref()) {
                    self.plot
                        .add_curve_of(of(), &g.energy, flat, BLUE, &g.label);
                }
            }
        }
    }

    /// Redraw the shared plot with the last fit's data vs model in the selected
    /// space/part.
    fn replot_feffit(&mut self) {
        // The Feffit tab's own graph: the focused fit's data-vs-model base curves,
        // plus every batch run overlaid after a Feffit batch (like Multiple_data
        // on Autobk). Plot Data is a separate window now and draws its loaded files
        // onto its own graph.
        self.plot.begin_declare();
        self.replot_feffit_base();
        // The Feffit-tab "Show all fits" overlay (AUTOBK "Show all groups" twin):
        // every group fitted by the last tab Run.
        if self.feffit_show_all_fits {
            self.overlay_tab_run_fits();
        }
        if self.feffit_batch.show_on_graph() {
            self.overlay_feffit_runs();
        }
        self.plot.commit_declare();
        self.mark_glitches();
    }

    /// Overlay every Feffit-batch run's data + model curves for the selected
    /// space/part onto the shared graph — the batch-comparison view. The tab's own
    /// focused fit is already drawn by [`replot_feffit_base`](Self::replot_feffit_base), so the run matching
    /// its group is skipped; the others use palette colours past the focused fit's,
    /// each legended by group label (`"<label> data"` / `"<label> fit"`).
    fn overlay_feffit_runs(&mut self) {
        let (space, part) = self.feffit.plot_selection();
        Self::overlay_fit_plots(
            &mut self.plot,
            space,
            part,
            self.feffit_tab_run.focused_place(&self.session.groups),
            self.feffit_batch.runs_with_plots(&self.session.groups),
        );
    }

    /// Overlay every fit from the last Feffit tab "Run" — the AUTOBK "Show all
    /// groups" twin for the Feffit tab. The focused group is drawn prominently by
    /// [`replot_feffit_base`](Self::replot_feffit_base) and skipped here.
    fn overlay_tab_run_fits(&mut self) {
        let (space, part) = self.feffit.plot_selection();
        Self::overlay_fit_plots(
            &mut self.plot,
            space,
            part,
            self.feffit_tab_run.focused_place(&self.session.groups),
            self.feffit_tab_run.placed(&self.session.groups),
        );
    }

    /// Overlay a set of fits `(group index, group, plot)` onto the shared Feffit
    /// graph in the selected `space`/`part`, each in a palette colour and
    /// legended by label. The `focused` group is skipped — its base curves are
    /// already drawn. Shared
    /// by the tab-Run overlay ([`overlay_tab_run_fits`](Self::overlay_tab_run_fits)) and the batch overlay
    /// ([`overlay_feffit_runs`](Self::overlay_feffit_runs)).
    fn overlay_fit_plots<'a>(
        plot: &mut crate::plot::Plot,
        space: PlotSpace,
        part: PlotPart,
        focused: Option<usize>,
        runs: impl Iterator<Item = (usize, &'a XasGroup, &'a FeffitPlot)>,
    ) {
        let mut j = 0usize;
        for (g, p) in unfocused_runs(focused, runs) {
            let label = p.legend(g);
            let (x, data_y, model_y, _xl, _yl) = p.series(space, part);
            if x.is_empty() {
                continue;
            }
            let (data_color, fit_color) = crate::plot_data::overlay_fit_colors(j);
            plot.add_curve_with_legend(&x, &data_y, data_color, format!("{label} data"));
            if p.has_model {
                plot.add_curve_with_legend(&x, &model_y, fit_color, format!("{label} fit"));
            }
            j += 1;
        }
    }

    /// Draw the Feffit tab's own data-vs-model base curves into the
    /// shared plot. Called only by [`replot_feffit`](Self::replot_feffit), which
    /// then appends the Plot Data overlay.
    fn replot_feffit_base(&mut self) {
        use crate::plot::{GREEN, ORANGE};
        use crate::plot_data::{FIT_DATA, FIT_MODEL};

        let (space, part) = self.feffit.plot_selection();
        let Some(p) = self.feffit.plot() else {
            self.plot.set_graph_title("XAFSView");
            // No fit yet: still label the axes for the selected fit space, so
            // the empty plot doesn't carry the previous tab's μ(E)/Energy axes.
            let (xl, yl) = crate::feffit_ui::space_labels(space, part);
            self.plot.set_graph_x_label(xl);
            self.plot.set_graph_y_label(yl, rsplot::YAxis::Left);
            return;
        };
        // Same orientation rule as the Autobk graph: name the focused fit.
        let label = self
            .feffit_tab_run
            .focused_place(&self.session.groups)
            .map(|i| p.legend(&self.session.groups[i]));
        self.plot
            .set_graph_title(label.as_deref().unwrap_or("Feffit"));
        let has_model = p.has_model;

        // K+Q: kʷ·χ(k) and χ(q) overlaid on the shared Å⁻¹ axis (four curves).
        if space == PlotSpace::KQ {
            let ((kx, kd, km), (qx, qd, qm)) = p.kq_series(part);
            let (xl, yl) = crate::feffit_ui::space_labels(space, part);
            self.plot.set_graph_x_label(xl);
            self.plot.set_graph_y_label(yl, rsplot::YAxis::Left);
            // Legend each focused curve with the group name (like the overlaid
            // fits), keeping the k/q + data/fit qualifier to tell the four apart.
            let (dk, mk, dq, mq) = match &label {
                Some(n) => (
                    format!("{n} data k"),
                    format!("{n} fit k"),
                    format!("{n} data q"),
                    format!("{n} fit q"),
                ),
                None => (
                    "data k".to_owned(),
                    "model k".to_owned(),
                    "data q".to_owned(),
                    "model q".to_owned(),
                ),
            };
            if !kx.is_empty() {
                self.plot.add_curve_with_legend(&kx, &kd, FIT_DATA, dk);
                if has_model {
                    self.plot.add_curve_with_legend(&kx, &km, FIT_MODEL, mk);
                }
            }
            if !qx.is_empty() {
                self.plot.add_curve_with_legend(&qx, &qd, GREEN, dq);
                if has_model {
                    self.plot.add_curve_with_legend(&qx, &qm, ORANGE, mq);
                }
            }
            return;
        }

        let (x, data_y, model_y, xlabel, ylabel) = p.series(space, part);
        self.plot.set_graph_x_label(xlabel);
        self.plot.set_graph_y_label(ylabel, rsplot::YAxis::Left);
        // Legend the focused fit with its group name (like the overlaid fits), so
        // every trace is identified by file name — not a bare "data"/"model".
        let (data_legend, model_legend) = match &label {
            Some(n) => (format!("{n} data"), format!("{n} fit")),
            None => ("data".to_owned(), "model".to_owned()),
        };
        if !x.is_empty() {
            self.plot
                .add_curve_with_legend(&x, &data_y, FIT_DATA, data_legend);
            // "Only FT" mode has no model — draw the data alone.
            if has_model {
                self.plot
                    .add_curve_with_legend(&x, &model_y, FIT_MODEL, model_legend);
            }
        }
    }
}
