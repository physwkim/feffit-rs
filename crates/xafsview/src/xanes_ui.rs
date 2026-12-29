//! The **XANES tools** window: interactive edge/peak cursors (peak, valley,
//! half-step, half-max, x@y) and an arctangent-step baseline subtraction.
//!
//! All tools read the chosen group's normalized or flattened μ(E) (a group must
//! have been normalized first) and call the headless [`xasdata`](feffit::xasdata) primitives
//! ([`peak`], [`valley`], [`x_at_y`], [`arctan_step`], [`centroid`]). The window
//! owns its own plot.
//!
//! MBACK / NEXAFS normalization (the other XANES-tab item) is intentionally not
//! here: it needs Chantler `f2` from xraydb keyed by element + edge, which lands
//! with the rest of the xraydb-backed UI in Phase 8.

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::digits::statistic;
use feffit::xasdata::{arctan_step, centroid, peak, valley, x_at_y};
use rsplot::YAxis;

use crate::analysis_ui::array_xy;
use crate::group_tools::{Pick, Said, e0_lines, pick};
use crate::limit::{Limit, free};
use crate::plot::{BLUE, GREEN, ORANGE, PURPLE};
use crate::session::{Groups, Held};
use crate::widgets::when_some;

/// One cursor readout: a label, the energy it marks, and an optional value.
struct Readout {
    label: String,
    x: f64,
    y: Option<f64>,
}

pub(crate) const SIGMA: Limit<f64> = Limit::new("sigma", 0.05..=500.0);

/// An energy set by hand on a spectrum, whose later energy shifts it follows.
#[derive(Clone, Copy)]
struct Set {
    at: f64,
    /// The group's energy shift then.
    shift: f64,
}

/// What of a spectrum's [`Places`] was set by hand.
#[derive(Default)]
struct Given {
    lo: Option<Set>,
    hi: Option<Set>,
    center: Option<Set>,
}

/// The region [lo, hi] of the peak / valley / half-max searches and of the
/// centroid, and the arctangent's centre.
#[derive(Clone, Copy)]
struct Places {
    lo: f64,
    hi: f64,
    center: f64,
}

impl Places {
    /// The centroid of the baseline-subtracted `peaks` over the region; `None`
    /// when it holds no points.
    fn centroid(&self, e: &[f64], peaks: &[f64]) -> Option<f64> {
        let i_lo = e.iter().position(|&x| x >= self.lo)?;
        let i_hi = e.iter().rposition(|&x| x <= self.hi)?;
        if i_hi >= i_lo {
            centroid(&e[i_lo..=i_hi], &peaks[i_lo..=i_hi])
        } else {
            None
        }
    }
}

/// The XANES-tools window.
pub struct XanesWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    target: Pick,
    use_flat: bool,
    given: Said<Pick, Given>,
    /// Target level for the "x @ y" cursor.
    yval: f64,
    /// Cursor results of the target's normalized or flattened μ(E), most
    /// recent last (capped).
    readouts: Said<(Pick, bool), Held<Vec<Readout>>>,
    // Arctangent-step baseline subtraction.
    arc_on: bool,
    amp: f64,
    sigma: f64,
    slope: f64,
    intercept: f64,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

impl XanesWindow {
    /// The cursors read from the target as it is.
    fn cursors(&self, groups: &Groups) -> &[Readout] {
        self.readouts
            .get(&(self.target, self.use_flat))
            .and_then(|r| r.get(groups))
            .map_or(&[], Vec::as_slice)
    }

    /// The window's plot, for gestures made without the pointer (MCP `graph`).
    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
    }

    /// Build the window with its own plot (`PlotId` 5).
    pub fn new(render_state: &RenderState) -> Self {
        let mut plot = crate::plot::Plot::new(render_state, 5);
        plot.set_graph_title("XANES");
        plot.set_empty_hint("Pick a group to plot its XANES region.");
        Self {
            open: false,
            plot,
            target: Pick::default(),
            use_flat: false,
            given: Said::default(),
            yval: 0.5,
            readouts: Said::default(),
            arc_on: false,
            amp: 1.0,
            sigma: 2.0,
            slope: 0.0,
            intercept: 0.0,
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
            "xanes",
            "XANES tools",
            &mut open,
            [860.0, 580.0],
            |ui| {
                egui::Panel::left("xanes_controls")
                    .resizable(true)
                    .default_size(300.0)
                    .show(ui, |ui| {
                        crate::window::panel_scroll(ui).show(ui, |ui| self.controls(ui, groups));
                    });
                crate::window::fill_with_footer(
                    ui,
                    "xanes",
                    self,
                    |s, ui| s.readout_table(ui, groups),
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

    /// The selected group's (energy, array) as normalized or flattened μ(E).
    fn target_xy(&self, groups: &Groups) -> Option<(Vec<f64>, Vec<f64>)> {
        self.target
            .get(groups)
            .and_then(|g| array_xy(g, self.use_flat))
    }

    /// The target's energy shift now.
    fn shift(&self, groups: &Groups) -> f64 {
        self.target.get(groups).map_or(0.0, |g| g.energy_shift)
    }

    /// Where none is set by hand, the region is the spectrum's span and the
    /// arctangent's centre its E₀.
    fn places(&self, groups: &Groups) -> Places {
        let (lo, hi) = self
            .target_xy(groups)
            .and_then(|(e, _)| Some((*e.first()?, *e.last()?)))
            .unwrap_or_default();
        let e0 = self.target.get(groups).and_then(|g| g.e0);
        let shift = self.shift(groups);
        let given = self.given.get(&self.target);
        let place = |set: fn(&Given) -> Option<Set>, else_at: f64| {
            given
                .and_then(set)
                .map_or(else_at, |s| s.at + (shift - s.shift))
        };
        Places {
            lo: place(|g| g.lo, lo),
            hi: place(|g| g.hi, hi),
            center: place(|g| g.center, e0.unwrap_or((lo + hi) * 0.5)),
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        ui.heading("XANES");
        ui.label("Edge / peak cursors and arctangent subtraction.");

        ui.separator();
        self.dirty |= self
            .target
            .combo(ui, "Spectrum", groups, |g| g.norm.is_some());
        let was_flat = self.use_flat;
        ui.horizontal(|ui| {
            ui.label("Array:");
            ui.selectable_value(&mut self.use_flat, false, "norm");
            ui.selectable_value(&mut self.use_flat, true, "flat");
        });
        self.dirty |= self.use_flat != was_flat;
        let mut at = self.places(groups);
        let shift = self.shift(groups);

        ui.separator();
        ui.strong("Region (eV)");
        ui.horizontal(|ui| {
            let given = self.given.at(self.target);
            for (v, set, prefix) in [
                (&mut at.lo, &mut given.lo, "lo "),
                (&mut at.hi, &mut given.hi, "hi "),
            ] {
                if ui
                    .add(crate::widgets::number(v).speed(1.0).prefix(prefix))
                    .changed()
                {
                    *set = Some(Set { at: *v, shift });
                    self.dirty = true;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui.button("Peak").clicked() {
                self.cursor_peak(groups, true);
            }
            if ui.button("Valley").clicked() {
                self.cursor_peak(groups, false);
            }
            if ui.button("Half-step").clicked() {
                self.cursor_half_step(groups);
            }
            if ui.button("Half-max").clicked() {
                self.cursor_half_max(groups);
            }
        });

        ui.separator();
        let name = ui.strong("x @ y");
        ui.horizontal(|ui| {
            ui.add(crate::widgets::number(&mut self.yval).speed(0.01))
                .labelled_by(name.id);
            if ui.button("Find x at y").clicked() {
                self.cursor_x_at_y(groups);
            }
        });

        ui.separator();
        if ui
            .checkbox(&mut self.arc_on, "Arctangent subtraction")
            .changed()
        {
            self.dirty = true;
        }
        when_some(ui, self.arc_on.then_some(()), |ui, ()| {
            let mut ch = false;
            egui::Grid::new("xanes_arc").num_columns(2).show(ui, |ui| {
                let name = ui.label("amplitude");
                ch |= ui
                    .add(crate::widgets::number(&mut self.amp).speed(0.01))
                    .labelled_by(name.id)
                    .changed();
                ui.end_row();
                let name = ui.label("center (eV)");
                if ui
                    .add(crate::widgets::number(&mut at.center).speed(0.5))
                    .labelled_by(name.id)
                    .changed()
                {
                    self.given.at(self.target).center = Some(Set {
                        at: at.center,
                        shift,
                    });
                    ch = true;
                }
                ui.end_row();
                let name = ui.label("sigma (eV)");
                ch |= ui
                    .add(crate::widgets::bounded(&mut self.sigma, SIGMA.range).speed(0.1))
                    .labelled_by(name.id)
                    .changed();
                ui.end_row();
                let name = ui.label("slope");
                ch |= ui
                    .add(crate::widgets::number(&mut self.slope).speed(1e-5))
                    .labelled_by(name.id)
                    .changed();
                ui.end_row();
                let name = ui.label("intercept");
                ch |= ui
                    .add(crate::widgets::number(&mut self.intercept).speed(0.01))
                    .labelled_by(name.id)
                    .changed();
                ui.end_row();
            });
            if ch {
                self.dirty = true;
            }
            if let Some(c) = self.arc_centroid(groups) {
                ui.monospace(format!("peak centroid: {c:.3} eV"));
            }
        });

        ui.separator();
        if ui.button("Clear cursors").clicked() {
            self.readouts = Said::default();
            self.dirty = true;
        }
        if self.target.get(groups).is_none() {
            ui.weak("Pick a normalized spectrum.");
        }
    }

    /// MCP `xanes`: the controls in their on-screen order (spectrum → array →
    /// region → arctangent → a cursor button), then the cursor table and the
    /// arctangent centroid as text.
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        a: &crate::mcp::XanesArgs,
    ) -> Result<String, String> {
        let XanesCall {
            target,
            use_flat,
            sigma,
            cursor,
        } = self.check_mcp(groups, a)?;
        self.open = true;
        self.dirty = true;
        self.target = Pick::of(groups, target);
        if let Some(flat) = use_flat {
            self.use_flat = flat;
        }
        let shift = self.shift(groups);
        let given = self.given.at(self.target);
        for (v, set) in [
            (&a.rlo, &mut given.lo),
            (&a.rhi, &mut given.hi),
            (&a.center, &mut given.center),
        ] {
            if let Some(at) = free(v, "the fields of the region and centre take any energy") {
                *set = Some(Set { at, shift });
            }
        }
        if let Some(on) = a.arctan {
            self.arc_on = on;
        }
        for (v, slot) in [
            (&a.amp, &mut self.amp),
            (&a.slope, &mut self.slope),
            (&a.intercept, &mut self.intercept),
        ] {
            if let Some(v) = free(v, "the baseline's other fields take any number") {
                *slot = v;
            }
        }
        if let Some(s) = sigma {
            self.sigma = s;
        }
        let at = self.places(groups);
        let mut missed = None;
        if let Some((name, cursor)) = cursor {
            let none = match cursor {
                XanesCursor::HalfStep => "the spectrum does not cross 0.5".to_owned(),
                XanesCursor::XAtY(y) => format!("the spectrum does not cross {y}"),
                _ => format!("nothing found in [{}, {}] eV", at.lo, at.hi),
            };
            let found = match cursor {
                XanesCursor::Peak => self.cursor_peak(groups, true),
                XanesCursor::Valley => self.cursor_peak(groups, false),
                XanesCursor::HalfStep => self.cursor_half_step(groups),
                XanesCursor::HalfMax => self.cursor_half_max(groups),
                XanesCursor::XAtY(y) => {
                    self.yval = y;
                    self.cursor_x_at_y(groups)
                }
                XanesCursor::Clear => {
                    self.readouts = Said::default();
                    true
                }
            };
            missed = (!found).then(|| format!("{name}: {none}"));
        }
        let mut out = vec![format!(
            "spectrum {} ({}), region [{}, {}] eV",
            self.target.get(groups).map_or("none", |g| g.label.as_str()),
            if self.use_flat { "flat" } else { "norm" },
            at.lo,
            at.hi
        )];
        out.extend(e0_lines(self.target.get(groups)));
        if self.arc_on && self.target_xy(groups).is_some() {
            out.push(match self.arc_centroid(groups) {
                Some(c) => format!("arctangent on, peak centroid {c:.3} eV"),
                None => "arctangent on, no centroid".to_owned(),
            });
        }
        let cursors = self.cursors(groups);
        out.push(format!("cursors: {}", cursors.len()));
        for r in cursors {
            out.push(match r.y {
                Some(v) => format!("  {} {:.3} eV {}", r.label, r.x, statistic(v, 4)),
                None => format!("  {} {:.3} eV", r.label, r.x),
            });
        }
        let text = out.join("\n");
        match missed {
            Some(why) => Err(format!("{why}\n{text}")),
            None => Ok(text),
        }
    }

    /// Every argument of an `xanes` call checked, and what its cursor needs,
    /// the window left as it is.
    fn check_mcp(&self, groups: &Groups, a: &crate::mcp::XanesArgs) -> Result<XanesCall, String> {
        let target = match &a.spectrum {
            Some(g) => Some(pick(groups, g, |g| g.norm.is_some(), "normalized μ(E)")?),
            None => self.target.at(groups),
        };
        let use_flat = match a.array.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None => None,
            Some("norm") => Some(false),
            Some("flat") => Some(true),
            Some(other) => return Err(format!("unknown array {other:?}; norm or flat")),
        };
        let sigma = SIGMA.check_opt(&a.sigma)?;
        let cursor = match a.cursor.as_deref().map(str::to_ascii_lowercase) {
            None => None,
            Some(name) => {
                let c = match name.as_str() {
                    "peak" => XanesCursor::Peak,
                    "valley" => XanesCursor::Valley,
                    "half_step" => XanesCursor::HalfStep,
                    "half_max" => XanesCursor::HalfMax,
                    "x_at_y" => XanesCursor::XAtY(
                        free(&a.y, "the y field takes any height").ok_or("x_at_y needs `y`")?,
                    ),
                    "clear" => XanesCursor::Clear,
                    other => {
                        return Err(format!(
                            "unknown cursor {other:?}; one of peak, valley, half_step, half_max, x_at_y, clear"
                        ));
                    }
                };
                Some((name, c))
            }
        };
        if cursor
            .as_ref()
            .is_some_and(|(_, c)| !matches!(c, XanesCursor::Clear))
            && target
                .and_then(|i| groups.get(i))
                .and_then(|g| array_xy(g, use_flat.unwrap_or(self.use_flat)))
                .is_none()
        {
            return Err("Pick a normalized spectrum.".to_owned());
        }
        Ok(XanesCall {
            target,
            use_flat,
            sigma,
            cursor,
        })
    }

    fn push_readout(&mut self, groups: &Groups, label: String, x: f64, y: Option<f64>) {
        const CAP: usize = 12;
        let r = Readout { label, x, y };
        let held = self.readouts.at((self.target, self.use_flat));
        match held.get_mut(groups) {
            Some(rs) => {
                rs.push(r);
                if rs.len() > CAP {
                    rs.remove(0);
                }
            }
            None => *held = Held::new(vec![r], groups.stamps(self.target.at(groups))),
        }
        self.dirty = true;
    }

    /// The cursor functions place a cursor and say whether one was found.
    fn cursor_peak(&mut self, groups: &Groups, want_max: bool) -> bool {
        let Some((e, y)) = self.target_xy(groups) else {
            return false;
        };
        let at = self.places(groups);
        let found = if want_max {
            peak(&e, &y, at.lo, at.hi)
        } else {
            valley(&e, &y, at.lo, at.hi)
        };
        let Some((px, py)) = found else {
            return false;
        };
        let label = if want_max { "peak" } else { "valley" };
        self.push_readout(groups, label.to_owned(), px, Some(py));
        true
    }

    fn cursor_half_step(&mut self, groups: &Groups) -> bool {
        let Some((e, y)) = self.target_xy(groups) else {
            return false;
        };
        // half the edge step: on normalized/flattened μ the step is 1.0.
        let Some(px) = x_at_y(&e, &y, 0.5) else {
            return false;
        };
        self.push_readout(groups, "half-step".to_owned(), px, Some(0.5));
        true
    }

    fn cursor_half_max(&mut self, groups: &Groups) -> bool {
        let Some((e, y)) = self.target_xy(groups) else {
            return false;
        };
        let at = self.places(groups);
        let Some((px, py)) = peak(&e, &y, at.lo, at.hi) else {
            return false;
        };
        // Rising-edge crossing of half the peak height: scan from the region low
        // bound up to the peak index.
        let i_peak = e.iter().position(|&x| x >= px).unwrap_or(0);
        let i_lo = e.iter().position(|&x| x >= at.lo).unwrap_or(0);
        let Some(hx) = (i_peak > i_lo)
            .then(|| x_at_y(&e[i_lo..=i_peak], &y[i_lo..=i_peak], py * 0.5))
            .flatten()
        else {
            return false;
        };
        self.push_readout(groups, "half-max".to_owned(), hx, Some(py * 0.5));
        true
    }

    fn cursor_x_at_y(&mut self, groups: &Groups) -> bool {
        let Some((e, y)) = self.target_xy(groups) else {
            return false;
        };
        let Some(px) = x_at_y(&e, &y, self.yval) else {
            return false;
        };
        self.push_readout(groups, format!("x@{}", self.yval), px, Some(self.yval));
        true
    }

    /// Baseline (arctangent step + line) and the peaks `y - baseline` over the
    /// full spectrum.
    fn arc_overlay(&self, center: f64, e: &[f64], y: &[f64]) -> Option<(Vec<f64>, Vec<f64>)> {
        let step = arctan_step(e, self.amp, center, self.sigma).ok()?;
        let baseline: Vec<f64> = e
            .iter()
            .zip(&step)
            .map(|(&x, &s)| s + self.slope * x + self.intercept)
            .collect();
        let peaks: Vec<f64> = y.iter().zip(&baseline).map(|(&v, &b)| v - b).collect();
        Some((baseline, peaks))
    }

    /// The peaks' centroid over the region, as the controls are now.
    fn arc_centroid(&self, groups: &Groups) -> Option<f64> {
        let (e, y) = self.target_xy(groups)?;
        let at = self.places(groups);
        let (_, peaks) = self.arc_overlay(at.center, &e, &y)?;
        at.centroid(&e, &peaks)
    }

    fn rebuild_plot(&mut self, groups: &Groups) {
        self.plot.clear();
        let Some((e, y)) = self.target_xy(groups) else {
            return;
        };
        self.plot.set_graph_x_label("Energy (eV)");
        self.plot
            .set_graph_y_label(if self.use_flat { "flat" } else { "norm" }, YAxis::Left);
        self.plot.add_curve_with_legend(&e, &y, BLUE, "μ(E)");

        let at = self.places(groups);
        if self.arc_on
            && let Some((baseline, peaks)) = self.arc_overlay(at.center, &e, &y)
        {
            self.plot
                .add_curve_with_legend(&e, &baseline, ORANGE, "baseline");
            self.plot.add_curve_with_legend(&e, &peaks, GREEN, "peaks");
            if let Some(c) = at.centroid(&e, &peaks) {
                self.plot.add_x_marker(c, PURPLE);
            }
        }

        let cursors: Vec<f64> = self.cursors(groups).iter().map(|r| r.x).collect();
        for x in cursors {
            self.plot.add_x_marker(x, PURPLE);
        }
    }

    fn readout_table(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        ui.strong("Cursors");
        let cursors = self.cursors(groups);
        if cursors.is_empty() {
            ui.weak("Use the region tools or x@y to mark edge/peak positions.");
            return;
        }
        egui::Grid::new("xanes_readouts")
            .striped(true)
            .show(ui, |ui| {
                ui.strong("what");
                ui.strong("energy (eV)");
                ui.strong("value");
                ui.end_row();
                for r in cursors {
                    ui.label(&r.label);
                    ui.monospace(format!("{:.3}", r.x));
                    match r.y {
                        Some(v) => ui.monospace(statistic(v, 4)),
                        None => ui.weak("—"),
                    };
                    ui.end_row();
                }
            });
    }
}

/// An `xanes` call checked by [`XanesWindow::check_mcp`]: the spectrum, the
/// array, and the cursor with its name.
struct XanesCall {
    target: Option<usize>,
    use_flat: Option<bool>,
    sigma: Option<f64>,
    cursor: Option<(String, XanesCursor)>,
}

enum XanesCursor {
    Peak,
    Valley,
    HalfStep,
    HalfMax,
    XAtY(f64),
    Clear,
}
