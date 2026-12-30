//! The **Plot Data** window: a *file viewer*, its own detached OS window like
//! the original XAFSView. Browse a folder, pick processed output files by *File
//! type* (`*.xmu` / `*.chi` / `*.dat` / `*.fit` / `*.bkg` / `*.result`) and
//! *Graph item*, and overlay them on the window's own graph — with vertical
//! stacking, "same height" normalization, an averaged trace, display smoothing,
//! and a multi-peak readout. Mirrors XAFSView's *Plot Data*, which shows data
//! read from files rather than the in-memory session groups.
//!
//! Laid out like the original: the graph fills the window with a vertical
//! control column on the right (opened from the main window's top bar; the
//! steps keep their own full-width graph). It owns its own
//! [`crate::plot::Plot`] and rebuilds it via [`rebuild`](PlotDataWindow::rebuild)
//! whenever the loaded files or a control change. Save / zoom / legend come from
//! the rsplot toolbar; the data work (averaging, peak finding) is the headless
//! [`xasdata`](feffit::xasdata) code. A Feffit fit can also be sent here for a quick
//! data-vs-model look ([`set_fit_overlay`](PlotDataWindow::set_fit_overlay)), and "Add loaded groups" overlays
//! the in-memory session groups directly — no save-then-re-add round-trip.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use egui::Color32;
use feffit::digits::statistic;
use feffit::xasdata::process::derivative_gaps;
use feffit::xasdata::{average_curves, peak_in_range, resample_matrix, x_at_y};
use feffit::xasproc::mathutils::finite_span;
use rsplot::{Colormap, ColormapName};

use crate::chi_io::{NO_VALUE, one_line};
use crate::file_browser::FileBrowser;
use crate::limit::Limit;
use crate::outputs::write_named;
use crate::plot::{CurveOf, gaps_line};
use crate::plot_files::{FileType, GraphItem, LoadedTrace, load_result, load_trace};
use crate::scene3d::{Axes3d, Axis, Scene3d, grid_surface, polyline};
use crate::session::Groups;
use crate::status_log::{LogEntry, StatusLog, with_items};
use crate::widgets::{
    delete_box, extent, file_name_of, keyed_row, keyed_rows, signal_unit, when_some,
};
use crate::work::{Made, Work};

mod saved;

/// The "Items" of the Multiple peaks catching window: which feature to locate
/// in the search range. (The original's derivative-based "Peak @ x" needs the
/// raw-data round-trip it describes and is left out.)
#[derive(Clone, Copy, PartialEq, Eq)]
enum PeakMode {
    /// Position of the maximum (the original "Max").
    Max,
    /// Position of the minimum (the original "Min").
    Min,
    /// Interpolated x where the curve crosses a target y — covers the original
    /// "Half step" (y = 0.5 on normalized μ) and "x\[i\] at y".
    AtY,
}

impl PeakMode {
    const ALL: [PeakMode; 3] = [PeakMode::Max, PeakMode::Min, PeakMode::AtY];

    fn label(self) -> &'static str {
        match self {
            PeakMode::Max => "Max",
            PeakMode::Min => "Min",
            PeakMode::AtY => "x at y",
        }
    }
}

/// Feffit data vs model curve colours, shared by the Fit step's own plot
/// ([`replot_feffit`](crate::app)) and this window's "Send to Plot Data" overlay.
pub(crate) const KWEIGHT: Limit<i32> = Limit::new("kweight", 0..=3);
/// A plot's axis ends at 1e37, which no curve's offset comes near.
pub(crate) const STACK: Limit<f64> = Limit::new("stack", 0.0..=1e30);
/// Where the rail of "Stacking" ends for curves near 1.
pub(crate) const STACK_RAIL: f64 = 5.0;

pub(crate) const FIT_DATA: Color32 = crate::plot::BLUE;
pub(crate) const FIT_MODEL: Color32 = crate::plot::RED;

/// The colours of the `j`-th overlaid group's data and fit on the Feffit
/// graph: successive pairs from [`crate::plot::PALETTE`] minus the focused
/// fit's own [`FIT_DATA`] / [`FIT_MODEL`], so an overlaid pair never matches
/// the focused fit and a group's two curves never match each other (the pairs
/// repeat after the palette is used up).
pub(crate) fn overlay_fit_colors(j: usize) -> (Color32, Color32) {
    let free: Vec<Color32> = crate::plot::PALETTE
        .iter()
        .copied()
        .filter(|c| *c != FIT_DATA && *c != FIT_MODEL)
        .collect();
    let n = free.len();
    (free[(2 * j) % n], free[(2 * j + 1) % n])
}

/// A Feffit fit handed over from the Fit step's "Send to Plot Data": its data
/// and model curves in the chosen space. Drawn on top of the loaded files on the
/// Plot Data window's own graph — only while that graph's axes are the fit's own
/// ([`overlay_off_axis`]); an R-space fit never lands on a k axis.
#[derive(Clone)]
struct FitOverlay {
    label: String,
    /// The graph item the fit's series is — [`GraphItem::FitK`], `FitR` or
    /// `FitQ` — so the window's axis labels (and k-weight handling) follow the
    /// sent space when nothing else is loaded, like a loaded `.fit` file's would.
    item: GraphItem,
    x: Vec<f64>,
    data: Vec<f64>,
    model: Vec<f64>,
    /// `Some(kw)` when the series is k-space `kʷ·χ(k)` at the fit's k-weight
    /// `kw`; the draw re-weights it to G_kweight.
    /// `None` for an R/q-space series, which has no k-weight to reconcile.
    /// Derived from `item` in [`FitOverlay::new`], the only constructor.
    kweight: Option<i32>,
    /// "Show Feffit fit".
    shown: bool,
}

impl FitOverlay {
    /// A sent fit's series as `item`, at the fit's k-weight `fit_kweight`
    /// (meaningful only for a k-space item; see [`FitOverlay::kweight`]).
    fn new(
        label: String,
        item: GraphItem,
        x: Vec<f64>,
        data: Vec<f64>,
        model: Vec<f64>,
        fit_kweight: i32,
    ) -> Self {
        Self {
            label,
            item,
            x,
            data,
            model,
            kweight: item.applies_kweight().then_some(fit_kweight),
            shown: true,
        }
    }
}

/// Why a sent fit does not belong on a graph with these axis labels: its x (k, R
/// or q) or its y is another one, as kʷ·χ(k) is no μ₀−μ. A saved graph that does
/// not name its y axis takes any fit of its x axis.
fn overlay_off_axis(ov: &FitOverlay, x_label: &str, y_label: &str) -> Option<String> {
    let (fit_x, fit_y) = (ov.item.x_label(), ov.item.y_label());
    let (axis, graph, fit) = if x_label != fit_x {
        ("x", x_label, fit_x)
    } else if y_label != fit_y && y_label != GraphItem::Result.y_label() {
        ("y", y_label, fit_y.as_str())
    } else {
        return None;
    };
    Some(format!(
        "hidden: the graph's {axis} axis is {graph}, the fit's is {fit}"
    ))
}

/// A session group's curve added via "Add loaded groups", its χ(k) unweighted
/// as in a file.
#[derive(Clone)]
struct GroupTrace {
    /// The [`Stamp::id`](crate::session::Stamp::id) of the group.
    of: u64,
    /// Legend label (the group label).
    label: String,
    /// The graph item this curve was derived as (carries the axis labels).
    item: GraphItem,
    x: Vec<f64>,
    y: Vec<f64>,
    /// Why a derivative has gaps.
    gaps: Option<String>,
}

/// Derive `item`'s curve from a session group: `None` when the group lacks
/// that stage (χ before AUTOBK, norm before pre-edge) or when the item is a
/// file product (dat / fit / bkg / raw / result have no group equivalent).
/// Mirrors what [`load_trace`] reads from the corresponding file.
fn group_trace(groups: &Groups, i: usize, item: GraphItem) -> Option<GroupTrace> {
    let g = &groups[i];
    let mut gaps = None;
    let (x, y) = match item {
        GraphItem::XmuF => (g.energy.clone(), g.mu.clone()),
        GraphItem::XmuNorm => (g.energy.clone(), g.norm.clone()?),
        GraphItem::XmuD1 | GraphItem::XmuD2 => {
            gaps = derivative_gaps(&g.label, &g.energy, &g.mu);
            let slopes = item.differentiated(&g.energy, g.mu.clone());
            (g.energy.clone(), slopes)
        }
        GraphItem::ChiK => (g.k.clone()?, g.chi.clone()?),
        GraphItem::ChiR => (g.r.clone()?, g.chir_mag.clone()?),
        _ => return None,
    };
    if x.is_empty() || x.len() != y.len() {
        return None;
    }
    Some(GroupTrace {
        of: groups.stamp(i).id(),
        label: g.label.clone(),
        item,
        x,
        y,
        gaps,
    })
}

/// Each group's curve of `item` and the groups without one, or why none has.
fn group_traces(groups: &Groups, item: GraphItem) -> Result<(Vec<GroupTrace>, Vec<&str>), String> {
    if groups.is_empty() {
        return Err("No loaded groups to add.".to_owned());
    }
    if !item_derivable(item) {
        return Err(format!(
            "{:?} is a file product — Add loaded groups needs an xmu / chi graph item.",
            item.label()
        ));
    }
    let mut added = Vec::new();
    let mut without = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        match group_trace(groups, i, item) {
            Some(t) => added.push(t),
            None => without.push(&*g.label),
        }
    }
    if added.is_empty() {
        return Err(format!(
            "No loaded group has data for {:?}: {}.",
            item.label(),
            without.join(", ")
        ));
    }
    Ok((added, without))
}

/// The [`PlotDataWindow::displayed_item`] of a window with these.
fn displayed_item(loaded: &Loaded, shown: Option<&FitOverlay>, picker: GraphItem) -> GraphItem {
    let file = loaded.files().first().map(|t| t.item);
    let group = || loaded.groups().first().map(|t| t.item);
    let fit = || shown.map(|fit| fit.item);
    file.or_else(group).or_else(fit).unwrap_or(picker)
}

/// Whether "Add loaded groups" can derive `item` from a session group at all.
fn item_derivable(item: GraphItem) -> bool {
    matches!(
        item,
        GraphItem::XmuF
            | GraphItem::XmuNorm
            | GraphItem::XmuD1
            | GraphItem::XmuD2
            | GraphItem::ChiK
            | GraphItem::ChiR
    )
}

/// How the loaded curves are drawn.
#[derive(Clone, Copy, PartialEq, Debug)]
enum View {
    Flat,
    /// Each curve as a line at its own depth.
    Lines,
    /// The curves resampled onto one x grid and joined into a surface.
    Surface,
}

impl View {
    const ALL: [View; 3] = [View::Flat, View::Lines, View::Surface];

    fn label(self) -> &'static str {
        match self {
            View::Flat => "2D",
            View::Lines => "3D lines",
            View::Surface => "3D surface",
        }
    }
}

/// A curve as the present view draws it.
struct DrawnCurve {
    /// Its legend entry.
    label: String,
    x: Vec<f64>,
    y: Vec<f64>,
    color: Color32,
    /// What a legend click on it acts on; `None` for the sent fit's.
    of: Option<CurveOf>,
}

/// What the window tells of a curve asked for that the 3D views leave out.
const IN_2D_ONLY: &str = "hidden: drawn in 2D only";

/// The Plot Data window state: a detached OS window owning its own graph, the
/// loaded-file overlay, and the original's control set.
pub struct PlotDataWindow {
    /// The window's own plot (its own graph, independent of the tabs' shared
    /// plot). Rebuilt by [`rebuild`](Self::rebuild) when the overlay changes.
    plot: crate::plot::Plot,
    /// Whether the detached window is shown. Opened from the main window's top
    /// bar (or "Send to Plot Data", or MCP); the window's close button clears it.
    pub open: bool,
    /// Vertical offset added to trace `i` (`i · stack`), in data units.
    stack: f64,
    /// The size of the loaded curves, for what is set in their unit.
    signal_unit: f64,
    /// "Same height": scale each curve to a common peak amplitude before
    /// stacking (the original's waterfall "Same height").
    same_height: bool,
    /// The drawn curves "Same height" left as they are, told below its box.
    unscaled: Option<String>,
    /// Why the graph has no average although "Average of loaded" is on.
    average_hidden: Option<&'static str>,
    show_average: bool,
    /// "Change BG color": swap the canvas against the UI theme — a white canvas
    /// under the dark theme, a dark one under the light theme (the original's
    /// black/white swap, relative to the theme rather than absolute).
    swap_bg: bool,
    /// The egui theme observed on the last paint (`true` = dark). Written only
    /// by [`show_window`](Self::show_window) from the context, so the canvas
    /// follows the Settings theme toggle like every other plot.
    theme_dark: bool,
    peak_lo: f64,
    peak_hi: f64,
    /// Which feature the Multiple peaks catching window locates.
    peak_mode: PeakMode,
    /// Target y for the "x at y" mode (0.5 = normalized half-step).
    peak_target: f64,
    /// A Feffit fit sent here via "Send to Plot Data", if any.
    overlay: Option<FitOverlay>,
    /// The loaded-file, group (or average) curve highlighted by a legend click on the window's graph (drawn with a thicker line, brought to
    /// front). `None` = nothing highlighted; clicking the same entry again clears
    /// it. A click on the sent-fit curves is ignored.
    highlighted: Option<CurveOf>,

    // --- file viewer --------------------------------------------------------
    /// The selected *File type* for browsing/loading files.
    file_type: FileType,
    /// The *Graph item* under `file_type` (its file-name suffix + plot recipe).
    graph_item: GraphItem,
    /// The loaded files, the session groups overlaid via "Add loaded groups"
    /// (no file round-trip), and the peaks last caught on them.
    loaded: Loaded,
    /// Whether the "Add / remove data files" picker is open.
    picker_open: bool,
    /// Folder navigation + the two-pane staging list (shared with the Open-data
    /// loader, so both windows browse and delete through the same code).
    browser: FileBrowser<Staged>,
    /// Outcome of the last load (shown in the Files section).
    pick_status: String,
    /// The configured "Results" folder (`Folders.results_dir`), kept in sync by
    /// the app each frame via [`Self::set_dirs`]. "Save in single file" defaults
    /// its dialog here, matching the original XAFSView.
    results_dir: Option<PathBuf>,
    /// The configured "Data" folder (`Folders.data_dir`, under the Sub base),
    /// kept in sync the same way. The file picker opens here and the "Browse…"
    /// dialog defaults here, matching the original XAFSView.
    data_dir: Option<PathBuf>,

    view: View,
    scene: Scene3d,
    /// The curves drawn in 3D, numbered from 1 along the depth axis.
    legend3d: Vec<(String, Color32)>,
    /// Why the 3D view is empty, if it is.
    note3d: Option<&'static str>,

    /// Set whenever the overlay needs rebuilding (control change or new files).
    dirty: bool,
}

impl Work for PlotDataWindow {
    /// The files are where they were read from.
    fn work(&self, _: &Groups) -> Vec<Made> {
        let fit = self.overlay.as_ref();
        let fit = fit.map(|_| Made::One("the Feffit fit in Plot Data"));
        let curves = Made::OfGroups("the Plot Data curves", self.loaded.groups().len());
        fit.into_iter().chain([curves]).collect()
    }
}

impl PlotDataWindow {
    /// The window's 2D graph, for gestures made without the pointer (MCP
    /// `graph`). A 3D view is drawn in its place, so an error there.
    pub fn plot_mut(&mut self) -> Result<&mut crate::plot::Plot, String> {
        match self.view {
            View::Flat => Ok(&mut self.plot),
            View::Lines | View::Surface => Err(format!(
                "plot_data has no graph in its {} view — plot_data with view \"2D\" first",
                self.view.label()
            )),
        }
    }

    /// Build the window state with its own plot (id 7, distinct from the main
    /// plot's 0 and the other windows' ids). Closed until opened from the top bar.
    pub fn new(render_state: &RenderState) -> Self {
        let mut plot = crate::plot::Plot::new(render_state, 7);
        plot.set_empty_hint("Add data files (or the loaded groups) to overlay them.");
        Self {
            plot,
            open: false,
            stack: 0.0,
            signal_unit: 1.0,
            same_height: false,
            unscaled: None,
            average_hidden: None,
            show_average: false,
            swap_bg: false,
            // Corrected from the context on the first paint (dirty anyway).
            theme_dark: true,
            peak_lo: 0.0,
            peak_hi: 0.0,
            peak_mode: PeakMode::Max,
            peak_target: 0.5,
            overlay: None,
            highlighted: None,
            file_type: FileType::Chi,
            graph_item: FileType::Chi.default_item(),
            loaded: Loaded::default(),
            picker_open: false,
            browser: FileBrowser::new("pd"),
            pick_status: String::new(),
            results_dir: None,
            data_dir: None,
            view: View::Flat,
            scene: Scene3d::new(render_state, 2),
            legend3d: Vec::new(),
            note3d: None,
            dirty: true,
        }
    }

    /// Clear and report the dirty flag — `true` when the window's graph must be
    /// rebuilt. Consumed by [`show_window`](Self::show_window) each frame before
    /// it draws.
    fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Whether the canvas is dark: the UI theme, flipped by "Change BG color".
    /// The one rule behind both the canvas theme and the curve palette.
    fn canvas_dark(&self) -> bool {
        self.theme_dark != self.swap_bg
    }

    /// Open (show) the detached Plot Data window. Called from the main window's
    /// top-bar button and from the Feffit form's "Send to Plot Data".
    pub fn open(&mut self) {
        self.open = true;
    }

    /// Toggle the legend-click highlight for an overlay curve (a loaded file,
    /// an added group or the average) and mark the graph dirty. The sent fit's
    /// curves have no [`CurveOf`], so a click on them does not disturb it.
    fn toggle_highlight(&mut self, of: CurveOf) {
        self.highlighted = (self.highlighted.as_ref() != Some(&of)).then_some(of);
        self.dirty = true;
    }

    /// Take a Feffit fit's data + model curves (the Feffit form's "Send to plot
    /// data") as the graph item `item` (`FitK`/`FitR`/`FitQ`) at the fit's
    /// k-weight `fit_kweight`. The fit is drawn on top of the loaded files, and
    /// owns the axis labels only when no file or group is loaded; untick "Show
    /// Feffit fit" or "Clear fit" to remove it.
    pub fn set_fit_overlay(
        &mut self,
        label: String,
        item: GraphItem,
        x: Vec<f64>,
        data: Vec<f64>,
        model: Vec<f64>,
        fit_kweight: i32,
    ) {
        self.overlay = Some(FitOverlay::new(label, item, x, data, model, fit_kweight));
        self.dirty = true;
    }

    fn show_fit(&mut self, on: bool) {
        if let Some(ov) = &mut self.overlay {
            ov.shown = on;
        }
        self.dirty = true;
    }

    /// Keep the configured Results/Data folders fresh (for the save dialog and
    /// the file-picker defaults). Call once per frame, before the panel renders,
    /// in case the user reconfigures folders.
    pub fn set_dirs(
        &mut self,
        results_dir: Option<&std::path::Path>,
        data_dir: Option<&std::path::Path>,
    ) {
        self.results_dir = results_dir.map(std::path::Path::to_path_buf);
        self.data_dir = data_dir.map(std::path::Path::to_path_buf);
    }

    /// Show the detached Plot Data window: its own graph filling the window with
    /// the control column on the right (the original's layout). Renders nothing
    /// when closed. Rebuilds the graph when the overlay is dirty just before
    /// drawing it, so a control edit shows the same frame; a legend click toggles
    /// the clicked curve's highlight for the next rebuild.
    pub fn show_window(&mut self, ctx: &egui::Context, groups: &Groups) {
        if !self.open {
            return;
        }
        self.sync_theme(ctx);
        // A separate local so the closure can borrow `self` mutably; the window's
        // own close button flips it and we copy it back afterwards.
        let mut keep_open = true;
        crate::window::detached_panels(
            ctx,
            "plot_data",
            "Plot Data",
            &mut keep_open,
            [980.0, 640.0],
            |ui| {
                egui::Panel::right("pd_controls")
                    .resizable(true)
                    .default_size(300.0)
                    .show(ui, |ui| {
                        crate::window::panel_scroll(ui).show(ui, |ui| {
                            self.controls_column(ui, groups);
                        });
                    });
                // Rebuild after the controls (so this frame's edits land) and
                // before drawing, both inside the window body.
                if self.take_dirty() {
                    self.rebuild();
                    // The controls tell of what was drawn.
                    ui.ctx().request_repaint();
                }
                if self.view == View::Flat {
                    egui::CentralPanel::default()
                        .show(ui, |ui| crate::plot::show(&mut self.plot, ui));
                    return;
                }
                crate::window::fill_with_footer(
                    ui,
                    "plot_data",
                    self,
                    |s, ui| {
                        if let Some(note) = s.note3d {
                            ui.weak(note);
                        }
                        ui.horizontal_wrapped(|ui| {
                            for (i, (label, color)) in s.legend3d.iter().enumerate() {
                                let name = format!("{} {label}", i + 1);
                                let name = egui::RichText::new(name).color(*color);
                                ui.add(egui::Label::new(name).extend());
                                ui.add_space(8.0);
                            }
                        });
                    },
                    |s, ui| s.scene.show(ui),
                );
            },
        );
        self.open = self.open && keep_open;
        // A legend click on a loaded-file / group / average curve toggles its highlight;
        // the next rebuild redraws it emphasized.
        if let Some(of) = crate::plot::take_legend_click(&mut self.plot) {
            self.toggle_highlight(of);
        }
    }

    /// The control column (right panel of the window), one vertical stack in the
    /// original's order: Files, Display (G_kweight / Stacking / Same height / …),
    /// the sent-fit toggle, Multiple peak catching, and the Redraw / Save actions.
    fn controls_column(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        // One widget to the controls below, whatever it lists.
        ui.scope(|ui| self.files_controls(ui, groups));
        ui.separator();
        self.display_controls(ui);
        self.fit_overlay_controls(ui);
        ui.separator();
        self.peak_controls(ui);
        ui.separator();
        self.action_controls(ui);
    }

    /// The "Feffit fit" group: a fit sent here (data + model) is drawn together
    /// with the loaded files while shown. Renders nothing when no fit has been
    /// sent.
    fn fit_overlay_controls(&mut self, ui: &mut egui::Ui) {
        let sent = (self.overlay.as_ref()).map(|ov| (ov.label.clone(), ov.shown));
        when_some(ui, sent, |ui, (label, mut shown)| {
            ui.strong("Feffit fit");
            if ui
                .checkbox(&mut shown, "Show Feffit fit (data + model)")
                .changed()
            {
                self.show_fit(shown);
            }
            ui.weak(label);
            let hidden = self.shown_overlay().and_then(|ov| self.fit_hidden(ov));
            when_some(ui, hidden, |ui, why| ui.weak(why));
            if ui.button("Clear fit").clicked() {
                self.clear_fit();
            }
        });
    }

    /// The "Display" group: G_kweight, Stacking, Same height, averaging,
    /// smoothing, and the dark/white canvas toggle.
    fn display_controls(&mut self, ui: &mut egui::Ui) {
        ui.strong("Display");
        ui.horizontal(|ui| {
            for view in View::ALL {
                if ui
                    .selectable_value(&mut self.view, view, view.label())
                    .on_hover_text(
                        "3D draws the loaded files and groups only; Stacking, the \
                         average and a sent fit stay in 2D",
                    )
                    .changed()
                {
                    self.dirty = true;
                }
            }
        });

        // G_kweight is shown always (like the original), even with no k-space
        // file loaded.
        let mut kw = self.loaded.kweight();
        if ui
            .add(crate::widgets::slider(&mut kw, KWEIGHT.range).text("G_kweight"))
            .changed()
        {
            self.loaded.set_kweight(kw);
            self.dirty = true;
        }
        let rail = if self.same_height {
            STACK_RAIL
        } else {
            STACK_RAIL * self.signal_unit
        };
        if ui
            .add(crate::widgets::signal_slider(&mut self.stack, STACK.range, rail).text("Stacking"))
            .changed()
        {
            self.dirty = true;
        }
        if ui
            .checkbox(&mut self.same_height, "Same height")
            .on_hover_text("Scale every curve to the same peak-to-peak height before stacking")
            .changed()
        {
            self.dirty = true;
        }
        when_some(ui, self.unscaled.as_ref(), |ui, unscaled| {
            ui.colored_label(ui.visuals().warn_fg_color, unscaled);
        });
        if ui
            .checkbox(&mut self.show_average, "Average of loaded")
            .changed()
        {
            self.dirty = true;
        }
        when_some(ui, self.average_hidden, |ui, why| ui.weak(why));
        let mut smooth = self.loaded.smooth5();
        if ui
            .checkbox(&mut smooth, "Average (5 points)")
            .on_hover_text("Display-smooth each curve with a 5-point moving average")
            .changed()
        {
            self.loaded.set_smooth5(smooth);
            self.dirty = true;
        }
        if ui
            .checkbox(&mut self.swap_bg, "Change BG color")
            .on_hover_text(
                "Swap the canvas against the UI theme: white under the dark theme, \
                 dark under the light theme",
            )
            .changed()
        {
            self.dirty = true;
        }
    }

    /// The "Multiple peak catching" group: the mode, the x-range, and the caught
    /// peak list.
    fn peak_controls(&mut self, ui: &mut egui::Ui) {
        let name = ui.strong("Multiple peak catching");
        egui::ComboBox::from_id_salt("peak_mode")
            .selected_text(self.peak_mode.label())
            .show_ui(ui, |ui| {
                for m in PeakMode::ALL {
                    ui.selectable_value(&mut self.peak_mode, m, m.label());
                }
            })
            .response
            .labelled_by(name.id);
        ui.horizontal(|ui| {
            let name = ui.label("from");
            ui.add(crate::widgets::number(&mut self.peak_lo).speed(0.5))
                .labelled_by(name.id);
            let name = ui.label("to");
            ui.add(crate::widgets::number(&mut self.peak_hi).speed(0.5))
                .labelled_by(name.id);
        });
        let at_y = self.peak_mode == PeakMode::AtY;
        when_some(ui, at_y.then_some(()), |ui, ()| {
            ui.horizontal(|ui| {
                let name = ui.label("target y");
                let speed = 0.01 * self.signal_unit;
                ui.add(crate::widgets::number(&mut self.peak_target).speed(speed))
                    .labelled_by(name.id);
            });
        });
        if ui.button("Catch peaks (loaded)").clicked() {
            self.catch_peaks();
            self.dirty = true;
        }
        if self.loaded.peaks().is_empty() {
            ui.weak("no peaks caught");
        } else {
            egui::ScrollArea::vertical()
                .id_salt("peak_list")
                .max_height(90.0)
                .show(ui, |ui| {
                    for CaughtPeak { label, x, y } in self.loaded.peaks() {
                        let y = statistic(*y, 5);
                        ui.monospace(format!("{label}:  x = {x:.4}, y = {y}"));
                    }
                });
        }
    }

    /// The "Redraw" / "Save in single file" actions.
    fn action_controls(&mut self, ui: &mut egui::Ui) {
        if ui.button("Redraw").clicked() {
            self.dirty = true;
        }
        if ui
            .button("Save in single file…")
            .on_hover_text(
                "Write the curves as drawn to one file: in 2D with the stacking, the \
                 average and the sent fit, in 3D the loaded curves alone",
            )
            .clicked()
        {
            self.save_composite();
        }
    }

    /// Apply the chosen finder to every loaded curve over `[peak_lo, peak_hi]`,
    /// collecting one [`CaughtPeak`] per curve — the original "Multiple peaks
    /// catching", which tabulates a peak position across all plotted spectra. A
    /// marker is drawn at each caught x on rebuild.
    fn catch_peaks(&mut self) {
        let find = |x: &[f64], y: &[f64]| match self.peak_mode {
            PeakMode::Max => peak_in_range(x, y, self.peak_lo, self.peak_hi),
            PeakMode::Min => min_in_range(x, y, self.peak_lo, self.peak_hi),
            PeakMode::AtY => x_at_y_in_range(x, y, self.peak_target, self.peak_lo, self.peak_hi)
                .map(|px| (px, self.peak_target)),
        };
        let peaks = self
            .loaded
            .curves()
            .filter_map(|(label, x, y)| {
                let label = label.to_owned();
                find(x, &y).map(|(x, y)| CaughtPeak { label, x, y })
            })
            .collect();
        self.loaded.set_peaks(peaks);
    }

    /// The "Files" control block: the picker button, the file-type / graph-item
    /// selectors (which drive the picker's filter), the loaded-file list, and
    /// Clear Graph / Clear All.
    fn files_controls(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        ui.strong("Files");

        if ui.button("ADD or DEL Data Files…").clicked() {
            self.picker_open = true;
            // Open on the Data folder (under the Sub base) so the picker lists the
            // data files straight away, like the original XAFSView. Only seed it
            // the first time — keep wherever the user last browsed.
            if self.browser.dir().is_none() {
                self.browser.set_dir(self.data_dir.clone());
            }
            // Seed "Selected Data" with the currently-loaded (plotted) files so
            // they can be removed here: Append reconciles the loaded set to
            // whatever remains selected, so `<=` actually un-plots a file.
            let plotted = self.loaded.paths().into_iter();
            let staged = plotted.map(|path| (path.to_owned(), Staged::Plotted));
            self.browser.set_staged(staged.collect());
            self.refresh_available();
        }
        // The in-memory session groups, overlaid directly — no χ-file save +
        // re-add round-trip. Replaces the previously added set (idempotent).
        if ui
            .add_enabled(
                !groups.is_empty() && item_derivable(self.graph_item),
                egui::Button::new("Add loaded groups"),
            )
            .on_hover_text(
                "Overlay every loaded session group as the selected graph item, \
                 without saving χ files first",
            )
            .on_disabled_hover_text(
                "Needs loaded groups and an xmu / chi graph item — dat / fit / \
                 bkg / raw / result items are file products",
            )
            .clicked()
            && let Err(e) = self.add_loaded_groups(groups)
        {
            self.pick_status = e;
        }

        // File type + graph item — surfaced here (also in the picker; both share
        // `self.file_type`/`self.graph_item`). They drive the picker's filter and
        // the item a newly-added file is read as; the item label reads
        // "xmu data type" for `*.xmu` (the original's term) else "graph item".
        ui.horizontal(|ui| {
            let name = ui.label("file type");
            egui::ComboBox::from_id_salt("pd_col_ftype")
                .selected_text(self.file_type.label())
                .show_ui(ui, |ui| {
                    for ft in FileType::ALL {
                        if ui
                            .selectable_value(&mut self.file_type, ft, ft.label())
                            .changed()
                        {
                            self.graph_item = self.file_type.default_item();
                            self.refresh_available();
                        }
                    }
                })
                .response
                .labelled_by(name.id);
        });
        let item_kind = if self.file_type == FileType::Xmu {
            "xmu data type"
        } else {
            "graph item"
        };
        ui.horizontal(|ui| {
            let name = ui.label(item_kind);
            egui::ComboBox::from_id_salt("pd_col_gitem")
                .selected_text(self.graph_item.label())
                .show_ui(ui, |ui| {
                    for &gi in self.file_type.items() {
                        if ui
                            .selectable_value(&mut self.graph_item, gi, gi.label())
                            .changed()
                        {
                            self.refresh_available();
                        }
                    }
                })
                .response
                .labelled_by(name.id);
        });
        // Only the raw-scan ratios read monitor counts; for every other item the
        // toggle would do nothing, so it is not offered.
        let raw = self.file_type == FileType::Raw;
        when_some(ui, raw.then_some(()), |ui, ()| {
            let mut clamp = self.loaded.clamp();
            if ui
                .checkbox(&mut clamp, "Clamp non-positive counts to 1")
                .on_hover_text(
                    "A monitor reading ≤ 0 makes the ratio non-finite and takes the scan out \
                     of the autoscale. Flooring those counts at 1 keeps the rest visible — it \
                     edits the recorded data, and never applies to a bare channel.",
                )
                .changed()
            {
                self.loaded.set_clamp(clamp);
                self.dirty = true;
            }
        });

        ui.scope(|ui| self.trace_lists(ui));
        if ui
            .button("Clear All")
            .on_hover_text(
                "Remove everything from the graph: the loaded files, added groups, \
                 and any sent Feffit fit",
            )
            .clicked()
        {
            self.clear_all();
        }
        if !self.pick_status.is_empty() {
            ui.weak(&self.pick_status);
        }
    }

    /// The loaded files and the added groups, each with its remove button, and
    /// Clear Graph.
    fn trace_lists(&mut self, ui: &mut egui::Ui) {
        if self.loaded.is_empty() {
            ui.weak("Nothing plotted — ADD Data Files or Add loaded groups.");
        }
        if !self.loaded.groups().is_empty() {
            keyed_row(ui, "groups", |ui| {
                ui.add_space(2.0);
                ui.label(format!("{} group(s) added:", self.loaded.groups().len()));
                let mut remove = None;
                egui::ScrollArea::vertical()
                    .id_salt("group_list")
                    .max_height(90.0)
                    .show(ui, |ui| {
                        let rows = self.loaded.groups().iter().enumerate();
                        keyed_rows(
                            ui,
                            rows,
                            |(_, t)| t.of,
                            |ui, (i, t)| {
                                ui.horizontal(|ui| {
                                    if delete_box(ui).on_hover_text("Remove").clicked() {
                                        remove = Some(i);
                                    }
                                    ui.label(&t.label).on_hover_text(t.item.label());
                                });
                                if let Some(gaps) = &t.gaps {
                                    ui.colored_label(ui.visuals().warn_fg_color, gaps);
                                }
                            },
                        );
                    });
                if let Some(i) = remove {
                    self.loaded.remove_group(i);
                    self.traces_changed();
                }
            });
        }
        if !self.loaded.files().is_empty() {
            keyed_row(ui, "files", |ui| {
                ui.add_space(2.0);
                ui.label(format!("{} loaded:", self.loaded.file_count()));
                let mut remove = None;
                egui::ScrollArea::vertical()
                    .id_salt("loaded_list")
                    .max_height(90.0)
                    .show(ui, |ui| {
                        let rows = self.loaded.files().iter().enumerate();
                        // A file can have several curves.
                        keyed_rows(
                            ui,
                            rows,
                            |&(_, t)| (&t.path, &t.label),
                            |ui, (i, t)| {
                                ui.horizontal(|ui| {
                                    if delete_box(ui).on_hover_text("Remove").clicked() {
                                        remove = Some(i);
                                    }
                                    ui.label(&t.label).on_hover_text(t.item.label());
                                });
                                if let Some(left_out) = &t.left_out {
                                    ui.colored_label(ui.visuals().warn_fg_color, left_out);
                                }
                            },
                        );
                    });
                if let Some(i) = remove {
                    self.loaded.remove_file(i);
                    self.traces_changed();
                }
                if ui
                    .button("Clear Graph")
                    .on_hover_text("Remove the loaded files and added groups")
                    .clicked()
                {
                    self.loaded.clear();
                    self.traces_changed();
                }
            });
        }
    }

    /// The original **File selection** window: a two-pane transfer list over the
    /// shared [`FileBrowser`] — Up / sub-folder / Browse navigation on the left,
    /// the folder's files of the chosen type/item in "Available Data", the staged
    /// picks in "Selected Data", `=>` / `<=` to move the highlighted rows, and
    /// Delete to remove highlighted files from disk (behind a confirmation).
    ///
    /// **OK** loads: the plotted set becomes exactly the staged set. The pane is
    /// seeded with what is already plotted when the picker opens, so `=>` adds to
    /// the plot and `<=` un-plots — the original browser's Open and Append in one
    /// action, which is why there are not two buttons here for them.
    ///
    /// Shown as its own OS viewport (via [`crate::window::detached_panels`],
    /// the OK row pinned under the height-filling panes) so it can be dragged
    /// outside the Plot Data window. `log` and the window's `pick_status` name
    /// the files that could not be loaded or deleted, each with its reason.
    pub fn file_picker(&mut self, ctx: &egui::Context, log: &mut StatusLog) {
        if !self.picker_open {
            return;
        }
        // Whatever took a file from the plot since, it is not selected any more.
        let plotted: HashSet<&Path> = self.loaded.paths().into_iter().collect();
        let still = |p: &Path, staged: &Staged| *staged != Staged::Plotted || plotted.contains(p);
        if self.browser.retain_staged(still) {
            self.refresh_available();
        }
        let mut keep_open = true;
        let mut do_ok = false;
        crate::window::detached_panels(
            ctx,
            "plot_data_picker",
            "File selection",
            &mut keep_open,
            [660.0, 460.0],
            |ui| {
                crate::window::fill_with_footer(
                    ui,
                    "plot_data_picker",
                    self,
                    |_, ui| {
                        // Always enabled: OK with an emptied Selected pane
                        // un-plots everything (the pane is seeded with the
                        // loaded set).
                        if crate::widgets::primary(ui, "OK", crate::widgets::ROW_BTN, true)
                            .on_hover_text("Plot exactly the staged files")
                            .clicked()
                        {
                            do_ok = true;
                        }
                    },
                    |s, ui| {
                        let item = s.graph_item;
                        if s.browser.nav_bar(ui, "(pick a folder)") {
                            s.browser.refresh(|p| item.matches(p));
                        }
                        ui.separator();

                        // The type / item filters sit above the panes: they
                        // decide what "Available Data" lists, so they belong to
                        // the whole row rather than to one column of it.
                        // Labelled like the Plot Data window's own Files block,
                        // which shares these two fields.
                        ui.horizontal(|ui| {
                            let name = ui.label("file type");
                            egui::ComboBox::from_id_salt("pd_ftype")
                                .selected_text(s.file_type.label())
                                .show_ui(ui, |ui| {
                                    for ft in FileType::ALL {
                                        if ui
                                            .selectable_value(&mut s.file_type, ft, ft.label())
                                            .changed()
                                        {
                                            s.graph_item = s.file_type.default_item();
                                            s.refresh_available();
                                        }
                                    }
                                })
                                .response
                                .labelled_by(name.id);
                            let name = ui.label(if s.file_type == FileType::Xmu {
                                "xmu data type"
                            } else {
                                "graph item"
                            });
                            egui::ComboBox::from_id_salt("pd_gitem")
                                .selected_text(s.graph_item.label())
                                .show_ui(ui, |ui| {
                                    for &gi in s.file_type.items() {
                                        if ui
                                            .selectable_value(&mut s.graph_item, gi, gi.label())
                                            .changed()
                                        {
                                            s.refresh_available();
                                        }
                                    }
                                })
                                .response
                                .labelled_by(name.id);
                        });

                        // The pinned OK panel already took its height, so the
                        // panes get exactly what is left.
                        let list_h = ui.available_height().max(160.0);
                        let item = s.graph_item;
                        let read = Staged::Read(item);
                        if s.browser.panes(ui, list_h, read, |p| item.matches(p)) {
                            // The staged set is what OK/Append will load;
                            // nothing to do until then, but a stale status line
                            // would mislead.
                            s.pick_status.clear();
                        }
                    },
                );
            },
        );
        if do_ok {
            self.load_staged(log);
            self.picker_open = false;
        }
        // The OS window's close button (keep_open=false) closes the picker too.
        self.picker_open = self.picker_open && keep_open;
        // The confirmation is a top-level window so the detached viewport does
        // not clip it. A deleted file goes from the plot, too.
        let item = self.graph_item;
        let done = (self.browser).confirm_delete(ctx, |p| item.matches(p), log);
        if let Some((deleted, told)) = done {
            if self.loaded.retain_files(|t| !deleted.contains(&t.path)) > 0 {
                self.traces_changed();
            }
            self.pick_status = told;
        }
    }

    /// Every change to the plotted trace set ends here. The status line
    /// described the previous set, so it is cleared (a load writes its own
    /// afterwards), and the graph is marked for rebuild. [`Loaded`] drops the
    /// caught peaks itself.
    fn traces_changed(&mut self) {
        self.pick_status.clear();
        self.dirty = true;
    }

    /// Follow the UI theme: a Settings toggle re-themes the canvas (and
    /// re-palettes the curves) on the next rebuild. The only writer of
    /// `theme_dark`; called on every paint and before MCP reads the state.
    fn sync_theme(&mut self, ctx: &egui::Context) {
        let theme_dark = ctx.global_style().visuals.dark_mode;
        if self.theme_dark != theme_dark {
            self.theme_dark = theme_dark;
            self.dirty = true;
        }
    }

    /// "Add loaded groups": overlay every session group as the current graph
    /// item, replacing the previously added set, unless there is none to add.
    fn add_loaded_groups(&mut self, groups: &Groups) -> Result<String, String> {
        let (added, without) = group_traces(groups, self.graph_item)?;
        self.loaded.set_groups(added);
        self.traces_changed();
        let n = self.loaded.groups().len();
        if without.is_empty() {
            self.pick_status = format!("Added {n} group(s).");
            return Ok(self.pick_status.clone());
        }
        self.pick_status = format!(
            "Added {n} group(s); without data for this item: {}.",
            without.join(", ")
        );
        Ok(self.pick_status.clone())
    }

    /// "Clear All": the loaded files, the added groups and any sent fit.
    fn clear_all(&mut self) {
        self.loaded.clear();
        self.overlay = None;
        self.traces_changed();
    }

    /// "Clear fit": drop the sent Feffit fit.
    fn clear_fit(&mut self) {
        self.overlay = None;
        self.dirty = true;
    }

    /// MCP `plot_data`: the window's controls by name, in the order the
    /// arguments are listed (graph item before the action, so "add_groups"
    /// adds the item just chosen), then the window's text state. Opens the
    /// window like the top-bar button. "send_fit" is the app's (it needs the
    /// Feffit fit) and never arrives here.
    pub fn apply_mcp(
        &mut self,
        ctx: &egui::Context,
        call: PlotDataCall,
        groups: &Groups,
    ) -> Result<String, String> {
        self.sync_theme(ctx);
        let mut done = Vec::new();
        if let Some((ft, gi)) = call.item {
            self.file_type = ft;
            self.graph_item = gi;
            self.refresh_available();
            done.push(format!("graph item {} ({})", gi.label(), ft.label()));
        }
        if let Some(view) = call.view {
            self.view = view;
            self.dirty = true;
        }
        if let Some(kw) = call.kweight {
            done.push(format!("kweight {kw}"));
            if self.loaded.kweight() != kw {
                self.loaded.set_kweight(kw);
                self.dirty = true;
            }
        }
        if let Some(stack) = call.stack {
            self.stack = stack;
            self.dirty = true;
            done.push(format!("stack {stack}"));
        }
        if let Some(v) = call.same_height {
            self.same_height = v;
            self.dirty = true;
            done.push(format!("same_height {v}"));
        }
        if let Some(v) = call.swap_bg {
            self.swap_bg = v;
            self.dirty = true;
            done.push(format!("swap_bg {v}"));
        }
        if let Some(v) = call.show_fit {
            self.show_fit(v);
            done.push(format!("show_fit {v}"));
        }
        match call.action {
            None => {}
            Some(PlotDataAction::AddGroups) => done.push(self.add_loaded_groups(groups)?),
            Some(PlotDataAction::Clear) => {
                self.clear_all();
                done.push("cleared".to_owned());
            }
            Some(PlotDataAction::ClearFit) => {
                self.clear_fit();
                done.push("fit cleared".to_owned());
            }
        }
        self.open = true;
        let fit = match &self.overlay {
            None => "none".to_owned(),
            Some(ov) if !ov.shown => format!("{} (hidden)", ov.label),
            Some(ov) => {
                let hidden = self.fit_hidden(ov);
                format!("{} ({})", ov.label, hidden.as_deref().unwrap_or("shown"))
            }
        };
        done.push(format!(
            "displayed {} vs {}: {}, {} group(s), fit {fit}, kweight {}, canvas {}, view {}",
            self.displayed_item().label(),
            self.axis_labels().0,
            self.loaded.file_count(),
            self.loaded.groups().len(),
            self.loaded.kweight(),
            if self.canvas_dark() { "dark" } else { "light" },
            self.view.label(),
        ));
        let left_out = self.loaded.files().iter().filter_map(LoadedTrace::told);
        done.extend(left_out.map(|e| e.message));
        let gaps = self.loaded.groups().iter().filter_map(|t| t.gaps.clone());
        done.extend(gaps_line(&gaps.collect::<Vec<_>>()));
        done.extend(self.left_unscaled());
        Ok(done.join("; "))
    }

    /// Every argument of a `plot_data` call checked, and what its action
    /// needs, the window left as it is. `fit_sent`: the call sends a Feffit
    /// fit first.
    pub fn check_mcp(
        &self,
        a: &crate::mcp::PlotDataArgs,
        groups: &Groups,
        fit_sent: bool,
    ) -> Result<PlotDataCall, String> {
        let item = match &a.graph_item {
            Some(label) => {
                let found = FileType::ALL.into_iter().find_map(|ft| {
                    ft.items()
                        .iter()
                        .find(|gi| gi.label().eq_ignore_ascii_case(label))
                        .map(|&gi| (ft, gi))
                });
                let Some(found) = found else {
                    let all: Vec<String> = FileType::ALL
                        .into_iter()
                        .flat_map(|ft| ft.items().iter().map(|gi| gi.label()))
                        .collect();
                    return Err(format!(
                        "unknown graph item {label:?}; one of {}",
                        all.join(", ")
                    ));
                };
                Some(found)
            }
            None => None,
        };
        let view = match &a.view {
            Some(name) => {
                let named = |v: &View| v.label().eq_ignore_ascii_case(name);
                let found = View::ALL.into_iter().find(named);
                Some(found.ok_or_else(|| {
                    format!(
                        "unknown view {name:?}; one of {}",
                        View::ALL.map(View::label).join(", ")
                    )
                })?)
            }
            None => None,
        };
        let kweight = KWEIGHT.check_opt(&a.kweight)?;
        let stack = STACK.check_opt(&a.stack)?;
        if a.show_fit.is_some() && self.overlay.is_none() && !fit_sent {
            return Err("No Feffit fit has been sent to Plot Data.".to_owned());
        }
        let action = match a.action.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None => None,
            Some("add_groups") => {
                group_traces(groups, item.map_or(self.graph_item, |(_, gi)| gi))?;
                Some(PlotDataAction::AddGroups)
            }
            Some("clear") => Some(PlotDataAction::Clear),
            Some("clear_fit") => Some(PlotDataAction::ClearFit),
            Some(other) => {
                return Err(format!(
                    "unknown action {other:?}; one of add_groups, clear, clear_fit, send_fit"
                ));
            }
        };
        Ok(PlotDataCall {
            item,
            view,
            kweight,
            stack,
            same_height: a.same_height,
            swap_bg: a.swap_bg,
            show_fit: a.show_fit,
            action,
        })
    }

    /// Re-list the picker's folder under the current graph item, excluding the
    /// staged files (which hold the loaded set while the picker is open).
    fn refresh_available(&mut self) {
        let item = self.graph_item;
        self.browser.refresh(|p| item.matches(p));
    }

    /// Reconcile the loaded set to the staged selection: keep the traces never
    /// taken off in the picker (no re-read, so their original graph item is
    /// kept), load the newly-staged files as the graph item each was staged as,
    /// and drop the others. Display order follows the staged list.
    /// `log` and `pick_status` name the files that failed to load, and `log`
    /// what was not read of the others, which the file list shows.
    fn load_staged(&mut self, log: &mut StatusLog) {
        let mut items = Vec::new();
        let mut failures: Vec<(PathBuf, String)> = Vec::new();
        let mut files = Vec::new();
        for (path, staged) in self.browser.take_staged() {
            let Staged::Read(item) = staged else {
                files.push((path, None));
                continue;
            };
            let (traces, failed) = if item == GraphItem::Result {
                load_result(&path)
            } else {
                match load_trace(&path, item) {
                    Ok(trace) => (vec![trace], Vec::new()),
                    Err(e) => (Vec::new(), vec![e]),
                }
            };
            items.extend(traces.iter().filter_map(LoadedTrace::told));
            failures.extend(failed.into_iter().map(|e| (path.clone(), e)));
            if !traces.is_empty() {
                files.push((path, Some(traces)));
            }
        }
        if self.loaded.replace_files(files) {
            self.traces_changed();
        } else if failures.is_empty() {
            return;
        }
        let count = self.loaded.file_count();
        let shown = |path: &&PathBuf| self.loaded.files().iter().any(|t| t.path == **path);
        let wrong: HashSet<&PathBuf> = failures.iter().map(|(path, _)| path).collect();
        let (in_part, unread): (Vec<_>, Vec<_>) = wrong.into_iter().partition(shown);
        let wrong: Vec<String> = [
            (unread.len(), "could not be read"),
            (in_part.len(), "with curves that could not be read"),
        ]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        let outcome = if wrong.is_empty() {
            Ok(format!("Showing {count}."))
        } else {
            Err(format!("Showing {count}; {}.", wrong.join(", ")))
        };
        let failed: Vec<LogEntry> = failures
            .iter()
            .map(|(path, e)| LogEntry::error(format!("{}: {e}", path.display())))
            .collect();
        let (Ok(said) | Err(said)) = &outcome;
        self.pick_status = with_items(said.clone(), &failed);
        items.extend(failed);
        let _ = log.report(outcome, items);
        self.refresh_available();
    }

    /// The current x/y axis labels — the first loaded file's, else those of the
    /// [`displayed_item`](Self::displayed_item).
    fn axis_labels(&self) -> (String, String) {
        if let Some(t) = self.loaded.files().first() {
            return t.axis_labels();
        }
        let item = self.displayed_item();
        (item.x_label().to_owned(), item.y_label().to_owned())
    }

    /// The graph item the displayed curves were derived as — the precedence
    /// behind [`axis_labels`](Self::axis_labels) too: the loaded files, then
    /// the added groups, then a shown sent fit, then the picker's selector when
    /// nothing at all is displayed.
    fn displayed_item(&self) -> GraphItem {
        displayed_item(&self.loaded, self.shown_overlay(), self.graph_item)
    }

    /// The sent fit, when there is one and "Show Feffit fit" is on.
    fn shown_overlay(&self) -> Option<&FitOverlay> {
        self.overlay.as_ref().filter(|ov| ov.shown)
    }

    /// Why a sent fit is not drawn although "Show Feffit fit" is on; `None` when
    /// it is drawn.
    fn fit_hidden(&self, ov: &FitOverlay) -> Option<String> {
        if self.view != View::Flat {
            return Some(IN_2D_ONLY.to_owned());
        }
        let (x_label, y_label) = self.axis_labels();
        overlay_off_axis(ov, &x_label, &y_label).or_else(|| {
            ov.x.is_empty()
                .then(|| "hidden: it has no points".to_owned())
        })
    }

    /// The sent fit's x, data and model as drawn, under "Same height" or not;
    /// `None` when it is not drawn.
    fn drawn_fit(&self, same_height: bool) -> Option<(&[f64], Vec<f64>, Vec<f64>)> {
        let ov = self
            .shown_overlay()
            .filter(|ov| self.fit_hidden(ov).is_none())?;
        let (data, model) = overlay_curves(ov, self.loaded.kweight(), same_height);
        Some((&ov.x, data, model))
    }

    /// The drawn curves that "Same height" leaves as they are, when it is on.
    fn left_unscaled(&self) -> Option<String> {
        if !self.same_height {
            return None;
        }
        let mut left: Vec<String> = self
            .loaded
            .curves()
            .filter(|(_, _, y)| same_height_span(y).is_none())
            .map(|(label, ..)| label.to_owned())
            .collect();
        if let Some((_, data, model)) = self.drawn_fit(false)
            && same_height_span(&data).is_none()
        {
            left.push(self.loaded.beside("fit data"));
            left.extend((!model.is_empty()).then(|| self.loaded.beside("fit model")));
        }
        (!left.is_empty()).then(|| {
            format!(
                "Left unscaled, with no height to scale by: {}",
                left.join(", ")
            )
        })
    }

    /// Every curve the present view draws, in the order of its legend, which is
    /// also what "Save in single file" writes: the loaded curves, in 2D stacked
    /// and with the sent fit under them and their average over them.
    fn drawn_curves(&self) -> Vec<DrawnCurve> {
        // Bright curves on a dark canvas; the muted tab10 on a white one, where
        // the bright palette would wash out. `fg` is the average's colour.
        let (palette, fg) = if self.canvas_dark() {
            (crate::plot::PALETTE, Color32::from_gray(0xe0))
        } else {
            (
                crate::plot::PALETTE_LIGHT,
                Color32::from_rgb(0x20, 0x20, 0x20),
            )
        };
        // A sent Feffit fit uses BLUE (data) and RED (model); start the file
        // palette past PALETTE[0]=BLUE (and [1]=ORANGE) so a loaded file does
        // not share the sent-fit data colour.
        const FIT_PALETTE_SPAN: usize = 2;
        let flat = self.view == View::Flat;
        let loaded: Vec<(&str, &[f64], Vec<f64>)> = self
            .loaded
            .curves()
            .map(|(label, x, y)| {
                let y = if self.same_height {
                    same_height_scale(&y)
                } else {
                    y
                };
                (label, x, y)
            })
            .collect();

        let mut drawn: Vec<DrawnCurve> = Vec::new();
        let mut add = |of, label: String, x: &[f64], y, color| {
            let x = x.to_vec();
            drawn.push(DrawnCurve {
                label,
                x,
                y,
                color,
                of,
            });
        };
        if let Some((x, data, model)) = self.drawn_fit(self.same_height) {
            add(None, self.loaded.beside("fit data"), x, data, FIT_DATA);
            // "Only FT" overlays carry no model curve.
            if !model.is_empty() {
                add(None, self.loaded.beside("fit model"), x, model, FIT_MODEL);
            }
        }
        // The average is of the curves before their stacking offsets.
        let average = (flat && self.show_average && loaded.len() > 1)
            .then(|| {
                let curves: Vec<(&[f64], &[f64])> =
                    loaded.iter().map(|(_, x, y)| (*x, y.as_slice())).collect();
                average_curves(&curves)
            })
            .flatten();
        let stack = if flat { self.stack } else { 0.0 };
        for (i, (label, x, y)) in loaded.into_iter().enumerate() {
            let of = CurveOf::Trace(label.to_owned());
            let color = palette[(i + FIT_PALETTE_SPAN) % palette.len()];
            let y = stack_offset_y(y, i, stack);
            add(Some(of), label.to_owned(), x, y, color);
        }
        if let Some((x, y)) = average {
            add(
                Some(CurveOf::Average),
                self.loaded.beside("average"),
                &x,
                y,
                fg,
            );
        }
        drawn
    }

    /// "Save in single file": write the [`drawn_curves`](Self::drawn_curves) to
    /// one file the user picks.
    fn save_composite(&mut self) {
        let traces: Vec<(String, Vec<f64>, Vec<f64>)> = self
            .drawn_curves()
            .into_iter()
            .map(|c| (c.label, c.x, c.y))
            .collect();
        if traces.is_empty() {
            self.pick_status = "Nothing to save — load a file first.".to_owned();
            return;
        }
        let mut dlg = crate::desktop::FileDialog::new()
            // The original's wide-table layout (`XANES.dat` / `k3-EXAFS.dat` /
            // `RDF.dat`) is the default; `.result` keeps the round-trippable
            // labelled-block format that `load_result` reads back.
            .add_filter("Results table (wide)", &["dat"])
            .add_filter("Plot Data result", &["result"])
            .set_file_name("plotdata.dat");
        // Default to the Results folder, like the original XAFSView.
        if let Some(dir) = &self.results_dir {
            dlg = dlg.set_directory(dir);
        }
        let Some(path) = dlg.save_file() else {
            return;
        };
        let (xlabel, ylabel) = self.axis_labels();
        // `.result` → the labelled-block format; any other extension → the
        // original wide table.
        let as_blocks = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("result"));
        let result = if as_blocks {
            write_composite(&path, &traces, &xlabel, &ylabel)
        } else {
            write_composite_table(&path, &traces, &xlabel)
        };
        self.pick_status = match result {
            Ok(()) => format!(
                "Saved {} curve(s) ({}) to {}.",
                traces.len(),
                if as_blocks { "blocks" } else { "table" },
                file_name_of(&path)
            ),
            Err(e) => format!("Save failed: {e}"),
        };
    }

    fn rebuild(&mut self) {
        self.unscaled = self.left_unscaled();
        let extents = self.loaded.curves().filter_map(|(_, _, y)| extent(y));
        self.signal_unit = signal_unit(extents);
        let curves = self.drawn_curves();
        let averaged = curves.iter().any(|c| c.of == Some(CurveOf::Average));
        self.average_hidden = (self.show_average && !averaged).then_some(match self.view {
            View::Flat => "hidden: it needs two or more curves that share an x range",
            View::Lines | View::Surface => IN_2D_ONLY,
        });
        match self.view {
            View::Flat => self.rebuild_2d(curves),
            View::Lines | View::Surface => self.rebuild_3d(curves),
        }
    }

    /// The loaded curves in 3D, numbered along the depth axis: one line each,
    /// or one surface over the x range they share.
    fn rebuild_3d(&mut self, traces: Vec<DrawnCurve>) {
        let (xlabel, ylabel) = self.axis_labels();
        self.scene.set_light(!self.canvas_dark());
        self.legend3d = traces.iter().map(|c| (c.label.clone(), c.color)).collect();
        self.note3d = None;
        let n = traces.len();
        if n == 0 {
            self.scene.clear();
            self.note3d = Some("3D draws the loaded files and groups; none are loaded.");
            return;
        }
        let depth = || Axis::count("curve", n);
        if self.view == View::Lines {
            let xs = finite_span(traces.iter().flat_map(|c| c.x.iter().copied()));
            let ys = finite_span(traces.iter().flat_map(|c| c.y.iter().copied()));
            let (Some((x0, x1)), Some((y0, y1))) = (xs, ys) else {
                self.scene.clear();
                return;
            };
            let axes = Axes3d::new(
                Axis::span(xlabel, x0, x1),
                Axis::span(ylabel, y0, y1),
                depth(),
            );
            self.scene.set_content(&axes, |s| {
                for (i, c) in traces.iter().enumerate() {
                    let at = c.x.iter().zip(&c.y);
                    let at = at.map(|(&x, &y)| [x, y, (i + 1) as f64]);
                    s.add_item(polyline(&axes, at, c.color));
                }
            });
            return;
        }
        let curves: Vec<(&[f64], &[f64])> = traces
            .iter()
            .map(|c| (c.x.as_slice(), c.y.as_slice()))
            .collect();
        let npts = traces.iter().map(|c| c.x.len()).max().unwrap_or(0);
        let resampled =
            resample_matrix(&curves, f64::NEG_INFINITY, f64::INFINITY, npts).filter(|_| n >= 2);
        let Some(((grid, rows), (y0, y1))) = resampled.and_then(|(grid, rows)| {
            let ys = finite_span(rows.iter().flatten().copied())?;
            Some(((grid, rows), ys))
        }) else {
            self.scene.clear();
            self.note3d = Some("A surface needs two or more curves that share an x range.");
            return;
        };
        let axes = Axes3d::new(
            Axis::span(xlabel, grid[0], grid[grid.len() - 1]),
            Axis::span(ylabel, y0, y1),
            depth(),
        );
        let surface = grid_surface(
            &axes,
            n,
            grid.len(),
            |row, col| [grid[col], rows[row][col], (row + 1) as f64],
            Colormap::new(ColormapName::Viridis, y0, y1),
        );
        self.scene.set_content(&axes, |s| {
            s.add_item(surface);
        });
    }

    /// Rebuild the window's own graph from the current overlay: set the axis
    /// labels and canvas theme, then draw the [`drawn_curves`](Self::drawn_curves)
    /// and the peak markers. A legend-highlighted curve is drawn emphasized. The
    /// canvas follows the UI theme, flipped by the "Change BG color" toggle.
    fn rebuild_2d(&mut self, curves: Vec<DrawnCurve>) {
        let (xlabel, ylabel) = self.axis_labels();
        let light = !self.canvas_dark();
        // A highlight names a curve drawn now, or nothing: removing a file or
        // hiding the average takes its highlight with it.
        self.highlighted = self
            .highlighted
            .take()
            .filter(|h| curves.iter().any(|c| c.of.as_ref() == Some(h)));
        // While one curve is highlighted, every other curve is drawn translucent
        // so the picked one reads clearly on a crowded plot — a mere thicker line
        // (add_emphasized_curve) was too weak to spot. `dim` fades the rest.
        let dimming = self.highlighted.is_some();
        let peaks_x: Vec<f64> = self.loaded.peaks().iter().map(|peak| peak.x).collect();

        // Draw onto the window's own plot — a declared rebuild, so curves that
        // did not change (e.g. a highlight toggle touching two of sixty traces)
        // keep their GPU buffers instead of being recreated.
        self.plot.begin_declare();
        self.plot.set_light(light);
        self.plot.set_graph_x_label(xlabel.as_str());
        self.plot
            .set_graph_y_label(ylabel.as_str(), rsplot::YAxis::Left);
        for c in curves {
            let color = if dimming { dim(c.color) } else { c.color };
            match c.of {
                Some(of) if self.highlighted.as_ref() == Some(&of) => {
                    self.plot
                        .add_emphasized_curve_of(of, &c.x, &c.y, c.color, c.label);
                }
                Some(of) => self.plot.add_curve_of(of, &c.x, &c.y, color, c.label),
                None => self.plot.add_curve_with_legend(&c.x, &c.y, color, c.label),
            }
        }
        self.plot.commit_declare();

        self.plot
            .set_x_markers(&peaks_x, Color32::from_rgb(0x80, 0x80, 0x80));
    }
}

/// Render a click-selectable file list with toggle + shift-range multi-select.
///
/// A plain click toggles one row and becomes the new anchor. A shift-click (when
/// an anchor exists) adds every row in the inclusive range between the anchor
/// and the clicked row — the standard "click one, shift-click another, select
/// everything between" behaviour — without moving the anchor, so successive
/// shift-clicks all extend from the same origin.
/// Write the displayed curves to one file as labelled two-column (`x  y`)
/// blocks separated by a blank line, so each block parses independently even
/// when the curves are on different x grids.
fn write_composite(
    path: &std::path::Path,
    traces: &[(String, Vec<f64>, Vec<f64>)],
    xlabel: &str,
    ylabel: &str,
) -> std::io::Result<()> {
    use std::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(s, "# XAFSView Plot Data — {} curve(s)", traces.len());
    // Machine-parseable axis lines so `load_result` can restore the labels (they
    // are shared by every curve in the composite).
    let _ = writeln!(s, "# x-axis: {xlabel}");
    let _ = writeln!(s, "# y-axis: {ylabel}");
    if any_missing(traces) {
        let _ = writeln!(s, "# {NO_VALUE}");
    }
    for (i, (label, x, y)) in traces.iter().enumerate() {
        // A blank line separates curves (but not the first from the header), so
        // each curve parses back as its own block.
        if i > 0 {
            s.push('\n');
        }
        let _ = writeln!(s, "# curve {}: {}", i + 1, one_line(label));
        // The column reader takes the last line for the headings.
        let _ = writeln!(s, "# {xlabel}\t{ylabel}");
        for (xx, yy) in x.iter().zip(y) {
            let _ = writeln!(s, "{xx:14.6}  {yy:18.10e}");
        }
    }
    write_named(path, &s)
}

/// True when every curve shares a bit-identical x grid (same length and same
/// values). This — not the data type — is what the original uses to pick the
/// wide-table layout: the FT outputs (`k3-EXAFS`, `RDF`) live on one fixed
/// uniform grid and collapse to a shared x column, whereas per-scan XANES
/// energies differ by calibration and stay as separate `(x, y)` pairs.
fn shared_x_grid(traces: &[(String, Vec<f64>, Vec<f64>)]) -> bool {
    let mut grids = traces.iter().map(|(_, x, _)| x);
    match grids.next() {
        Some(first) => grids.all(|x| x == first),
        None => false,
    }
}

/// The heading of a table's x column, which says what NaN means where a value
/// is `missing`. The wide layouts have no other place for it: Origin and
/// [`parse_series_dat`](crate::insitu_ui::parse_series_dat) take one line of
/// headings, and the others are the curves' names.
pub(crate) fn x_heading(label: &str, missing: bool) -> String {
    if missing {
        format!("{label}, {NO_VALUE}")
    } else {
        label.to_owned()
    }
}

fn any_missing(traces: &[(String, Vec<f64>, Vec<f64>)]) -> bool {
    let mut values = traces.iter().flat_map(|(_, x, y)| x.iter().chain(y));
    values.any(|v| v.is_nan())
}

/// The decimals of a curve's `values` in a table: the original's six, or as many
/// as give the largest of them six digits.
pub(crate) fn decimals(values: impl Iterator<Item = f64>) -> u8 {
    let size = values.map(f64::abs).filter(|v| v.is_finite());
    match size.fold(0.0, f64::max) {
        0.0 => 6,
        size => (5.0 - size.log10().floor()).max(6.0) as u8,
    }
}

/// Write the displayed curves as the original XAFSView "Save in single file"
/// **wide table**: TAB-separated columns, a header label row, and `{:.6}` fixed
/// values (a weak signal has more [`decimals`]), with CRLF line endings — the
/// LabVIEW byte layout of `XANES.dat` / `k3-EXAFS.dat` / `RDF.dat`.
///
/// When every curve shares a bit-identical x grid the table is one shared x
/// column followed by one y column per curve ([`shared_x_grid`] → `k3-EXAFS` /
/// `RDF`); otherwise each curve contributes its own `(x, y)` column pair
/// (`XANES`, whose per-scan energy grids differ). The header row carries a
/// trailing tab and the data rows do not, matching the original exactly; ragged
/// columns (unequal lengths in the pairs layout) are padded with empty cells so
/// the table stays rectangular.
///
/// The x-axis header uses our axis-label convention (e.g. `R (Å)`), not the
/// LabVIEW strings (`R (angstrom)`); the per-curve labels are the file names,
/// the same role the scan names play in the original.
fn write_composite_table(
    path: &std::path::Path,
    traces: &[(String, Vec<f64>, Vec<f64>)],
    xlabel: &str,
) -> std::io::Result<()> {
    let mut s = String::new();
    let xlabel = x_heading(xlabel, any_missing(traces));
    let y_cells: Vec<Vec<String>> = traces
        .iter()
        .map(|(_, _, y)| {
            let decimals = usize::from(decimals(y.iter().copied()));
            y.iter().map(|v| format!("{v:.decimals$}")).collect()
        })
        .collect();

    let mut push_row = |cells: &[String], trailing_tab: bool| {
        s.push_str(&cells.join("\t"));
        if trailing_tab {
            s.push('\t');
        }
        s.push_str("\r\n");
    };

    if shared_x_grid(traces) {
        // Header: x-label then one curve label each, with the trailing tab.
        let mut hdr = vec![xlabel];
        hdr.extend(traces.iter().map(|(label, ..)| one_line(label)));
        push_row(&hdr, true);

        // Rows: the shared x value then each curve's y at that index.
        let x = &traces[0].1;
        for (row, &xx) in x.iter().enumerate() {
            let mut cells = vec![format!("{xx:.6}")];
            cells.extend(y_cells.iter().map(|y| y[row].clone()));
            push_row(&cells, false);
        }
    } else {
        // Header: an (x-label, curve-label) pair per curve, with the trailing tab.
        let mut hdr = Vec::with_capacity(traces.len() * 2);
        for (label, ..) in traces {
            hdr.push(xlabel.clone());
            hdr.push(one_line(label));
        }
        push_row(&hdr, true);

        // Rows: each curve's (x, y) side by side; shorter curves pad with blanks.
        let nrows = traces.iter().map(|(_, x, _)| x.len()).max().unwrap_or(0);
        for row in 0..nrows {
            let mut cells = Vec::with_capacity(traces.len() * 2);
            for ((_, x, _), y) in traces.iter().zip(&y_cells) {
                if row < x.len() {
                    cells.push(format!("{:.6}", x[row]));
                    cells.push(y[row].clone());
                } else {
                    cells.push(String::new());
                    cells.push(String::new());
                }
            }
            push_row(&cells, false);
        }
    }
    write_named(path, &s)
}

/// A 5-point centered moving average (the original's "Average (5 points)"), with
/// the window shrinking at the ends. Display-only smoothing.
fn smooth5(y: &[f64]) -> Vec<f64> {
    let n = y.len();
    (0..n)
        .map(|i| {
            let lo = i.saturating_sub(2);
            let hi = (i + 2).min(n - 1);
            let win = &y[lo..=hi];
            win.iter().sum::<f64>() / win.len() as f64
        })
        .collect()
}

/// The `(min, span)` of `y` that [`same_height_scale`] maps onto `[0, 1]`;
/// `None` for a flat curve (zero span) or an empty slice, which stay unscaled.
fn same_height_span(y: &[f64]) -> Option<(f64, f64)> {
    let mn = y.iter().copied().fold(f64::INFINITY, f64::min);
    let mx = y.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = mx - mn;
    (span.is_finite() && span != 0.0).then_some((mn, span))
}

/// Normalize `y` to unit peak-to-peak height, mapping its range onto `[0, 1]`
/// (min → 0, max → 1) — the original's waterfall "Same height", so every stacked
/// curve reaches the same height regardless of its native amplitude. A flat
/// curve (zero span) and an empty slice are returned unchanged. Our
/// interpretation: no local UWXAFS reference exists for the exact scaling.
fn same_height_scale(y: &[f64]) -> Vec<f64> {
    match same_height_span(y) {
        Some((mn, span)) => y.iter().map(|v| (v - mn) / span).collect(),
        None => y.to_vec(),
    }
}

/// A sent Feffit fit's data and model as drawn next to the files. A k-space fit
/// (`ov.kweight == Some(fit_kw)`) is re-weighted from `k^fit_kw` to the graph's
/// `k^g_kweight`; under "Same height" both curves are
/// then scaled by the *data* curve's span, so the model keeps its misfit
/// against the data rather than being normalized to unit height on its own.
fn overlay_curves(ov: &FitOverlay, g_kweight: i32, same_height: bool) -> (Vec<f64>, Vec<f64>) {
    let mut data = ov.data.clone();
    let mut model = ov.model.clone();
    if let Some(fit_kw) = ov.kweight {
        let dkw = g_kweight.saturating_sub(fit_kw);
        if dkw != 0 {
            // χ(0) is 0, so dividing out a k power at k = 0 stays 0, not NaN.
            let reweight = |y: &[f64]| -> Vec<f64> {
                ov.x.iter()
                    .zip(y)
                    .map(|(&k, &v)| {
                        if k == 0.0 && dkw < 0 {
                            0.0
                        } else {
                            v * k.powi(dkw)
                        }
                    })
                    .collect()
            };
            data = reweight(&data);
            model = reweight(&model);
        }
    }
    if same_height && let Some((mn, span)) = same_height_span(&data) {
        let scale = |y: &[f64]| -> Vec<f64> { y.iter().map(|v| (v - mn) / span).collect() };
        data = scale(&data);
        model = scale(&model);
    }
    (data, model)
}

/// Fade a curve colour (translucent) so a legend-highlighted selection stands
/// out: while one curve is emphasized, every *other* curve is drawn dimmed, so
/// the picked one reads clearly even on a crowded plot. The highlighted curve
/// keeps its full colour (and thicker line via [`add_emphasized_curve`](crate::plot::Plot::add_emphasized_curve)), and
/// its legend swatch stays full colour while the dimmed rows fade too.
fn dim(c: Color32) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 70)
}

/// Raise trace `idx`'s y-values by its stacking offset (`idx · stack`); trace 0
/// is left unshifted.
fn stack_offset_y(y: Vec<f64>, idx: usize, stack: f64) -> Vec<f64> {
    let off = idx as f64 * stack;
    if off != 0.0 {
        y.iter().map(|v| v + off).collect()
    } else {
        y
    }
}

/// The minimum `(x, y)` of `y` over `x ∈ [lo, hi]`: the [`peak_in_range`] of the
/// curve upside down.
fn min_in_range(x: &[f64], y: &[f64], lo: f64, hi: f64) -> Option<(f64, f64)> {
    let turned: Vec<f64> = y.iter().map(|v| -v).collect();
    peak_in_range(x, &turned, lo, hi).map(|(x, y)| (x, -y))
}

/// Interpolated x where `y` first crosses `target`, restricted to the samples
/// with `x ∈ [lo, hi]`. Range-limits the arrays, then defers to [`x_at_y`].
fn x_at_y_in_range(x: &[f64], y: &[f64], target: f64, lo: f64, hi: f64) -> Option<f64> {
    let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
    let (xs, ys): (Vec<f64>, Vec<f64>) = x
        .iter()
        .zip(y)
        .filter(|&(&xi, _)| xi >= lo && xi <= hi)
        .map(|(&xi, &yi)| (xi, yi))
        .unzip();
    x_at_y(&xs, &ys, target)
}

/// What a file in the picker's "Selected Data" stands for.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Staged {
    /// The curves plotted of it, as they are.
    Plotted,
    /// A reading of it as this graph item, also where it was plotted before it
    /// was taken off and picked again.
    Read(GraphItem),
}

/// The plotted files and session groups, the settings that shape their curves,
/// and the peaks last caught on them. Every change to the curves drops the
/// peaks, which describe the curves as they were when caught, and keeps every
/// label distinct, since a label names one curve (its legend entry, highlight
/// and peak row).
mod loaded {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};

    use feffit::project::{Group, PlaceInList, ProjectError, record};

    use super::{GroupTrace, KWEIGHT, smooth5};
    use crate::plot::unique_label;
    use crate::plot_files::{GraphItem, LoadedTrace};
    use crate::project::within;

    #[derive(Clone)]
    pub(super) struct Loaded {
        files: Vec<LoadedTrace>,
        groups: Vec<GroupTrace>,
        /// G_kweight, which [`curves`](Self::curves) weights χ(k) with.
        kweight: i32,
        /// "Clamp non-positive counts to 1", for the intensity ratios of the
        /// raw scans. Off at first: it edits the recorded data.
        clamp: bool,
        /// "Average (5 points)": display-smooth each curve (5-point moving average).
        smooth5: bool,
        peaks: Vec<CaughtPeak>,
    }

    #[derive(Clone)]
    pub(super) struct CaughtPeak {
        /// Of the curve it was caught on.
        pub(super) label: String,
        pub(super) x: f64,
        pub(super) y: f64,
    }

    record! {
        struct Loaded: "NXcollection" {
            files, groups, kweight, clamp as "clamp_counts", smooth5 as "smooth", peaks,
        }
        with each_curve_by_its_name
    }

    record! {
        struct CaughtPeak: "NXparameters" in columns { label as "curve", x, y }
    }

    /// As every change below keeps it.
    fn each_curve_by_its_name(loaded: &Loaded, _: &mut Group) -> Result<(), ProjectError> {
        within(&KWEIGHT, &loaded.kweight, "/kweight")?;
        let wrong = |list, i, field, problem: String| {
            let place = format!("/{list}/{}/{field}", PlaceInList(i).member());
            Err(ProjectError::at(place, problem))
        };
        let mut labels = HashSet::new();
        let files = loaded.files.iter().map(|t| &t.label).enumerate();
        let files = files.map(|(i, label)| ("files", i, label));
        let groups = loaded.groups.iter().map(|t| &t.label).enumerate();
        let groups = groups.map(|(i, label)| ("groups", i, label));
        for (list, i, label) in files.chain(groups) {
            if !labels.insert(label) {
                let problem = format!("is {label:?}, the name of another curve");
                return wrong(list, i, "label", problem);
            }
        }
        let mut of = HashSet::new();
        if let Some(i) = loaded.groups.iter().position(|t| !of.insert(t.of)) {
            return wrong("groups", i, "id", "is that of another curve".to_owned());
        }
        let of_none = |peak: &&CaughtPeak| !labels.contains(&peak.label);
        match loaded.peaks.iter().find(of_none) {
            Some(peak) => {
                let problem = format!("has {:?}, the name of no curve", peak.label);
                Err(ProjectError::at("/peaks/curve", problem))
            }
            None => Ok(()),
        }
    }

    impl Default for Loaded {
        fn default() -> Self {
            Self {
                files: Vec::new(),
                groups: Vec::new(),
                kweight: 2,
                clamp: false,
                smooth5: false,
                peaks: Vec::new(),
            }
        }
    }

    impl Loaded {
        /// Every curve as `(label, x, y)`, the files then the groups: what is
        /// drawn, before Same height and stacking, and what peaks are caught on.
        pub(super) fn curves(&self) -> impl Iterator<Item = (&str, &[f64], Vec<f64>)> {
            let files =
                (self.files.iter()).map(|t| (&t.label, t.item, &t.x, t.y_clamped(self.clamp)));
            let groups = (self.groups.iter()).map(|t| (&t.label, t.item, &t.x, &*t.y));
            files.chain(groups).map(|(label, item, x, y)| {
                let y = if item.applies_kweight() {
                    let weighted = |(&k, &c): (&f64, &f64)| c * k.powi(self.kweight);
                    x.iter().zip(y).map(weighted).collect()
                } else {
                    y.to_vec()
                };
                let y = if self.smooth5 { smooth5(&y) } else { y };
                (label.as_str(), x.as_slice(), y)
            })
        }

        pub(super) fn kweight(&self) -> i32 {
            self.kweight
        }

        pub(super) fn set_kweight(&mut self, kweight: i32) {
            self.kweight = kweight;
            let files = self.files.iter().map(|t| t.item);
            let mut items = files.chain(self.groups.iter().map(|t| t.item));
            if items.any(GraphItem::applies_kweight) {
                self.peaks.clear();
            }
        }

        pub(super) fn clamp(&self) -> bool {
            self.clamp
        }

        pub(super) fn set_clamp(&mut self, on: bool) {
            self.clamp = on;
            if self.files.iter().any(|t| t.clamped.is_some()) {
                self.peaks.clear();
            }
        }

        pub(super) fn smooth5(&self) -> bool {
            self.smooth5
        }

        pub(super) fn set_smooth5(&mut self, on: bool) {
            self.smooth5 = on;
            self.peaks.clear();
        }

        pub(super) fn files(&self) -> &[LoadedTrace] {
            &self.files
        }

        /// The files the curves are of, in display order: a `*.result` is one
        /// behind several curves.
        pub(super) fn paths(&self) -> Vec<&Path> {
            let mut seen = HashSet::new();
            let paths = self.files.iter().map(|t| &*t.path);
            paths.filter(|path| seen.insert(*path)).collect()
        }

        /// How many files are plotted, and in how many curves when a file has
        /// more than one.
        pub(super) fn file_count(&self) -> String {
            let (files, curves) = (self.paths().len(), self.files.len());
            if files == curves {
                format!("{files} file(s)")
            } else {
                format!("{files} file(s) ({curves} curves)")
            }
        }

        pub(super) fn groups(&self) -> &[GroupTrace] {
            &self.groups
        }

        pub(super) fn is_empty(&self) -> bool {
            self.files.is_empty() && self.groups.is_empty()
        }

        fn taken(&self, label: &str) -> bool {
            self.files.iter().any(|t| t.label == label)
                || self.groups.iter().any(|t| t.label == label)
        }

        /// The name of a curve drawn with these, whose own names stay: numbered
        /// where one of them has it.
        pub(super) fn beside(&self, name: &str) -> String {
            unique_label(name.to_owned(), |l| self.taken(l))
        }

        pub(super) fn remove_file(&mut self, i: usize) {
            self.peaks.clear();
            self.files.remove(i);
        }

        pub(super) fn remove_group(&mut self, i: usize) {
            self.peaks.clear();
            self.groups.remove(i);
        }

        pub(super) fn clear(&mut self) {
            self.peaks.clear();
            self.files.clear();
            self.groups.clear();
        }

        /// Plot `files` alone, in their order, each with the curves given or as
        /// it is plotted. Returns whether that is another plot.
        pub(super) fn replace_files(
            &mut self,
            files: Vec<(PathBuf, Option<Vec<LoadedTrace>>)>,
        ) -> bool {
            let as_plotted = files.iter().all(|(_, read)| read.is_none());
            if as_plotted && files.iter().map(|(path, _)| &**path).eq(self.paths()) {
                return false;
            }
            let mut plotted = std::mem::take(&mut self.files);
            let mut traces = Vec::new();
            for (path, read) in files {
                let (of_it, rest) = plotted.into_iter().partition(|t| t.path == path);
                plotted = rest;
                traces.extend(read.unwrap_or(of_it));
            }
            self.set_files(traces);
            true
        }

        /// Replace the files; a label already used by a group or an earlier
        /// file is numbered (see [`unique_label`]).
        pub(super) fn set_files(&mut self, traces: Vec<LoadedTrace>) {
            self.peaks.clear();
            self.files.clear();
            for mut t in traces {
                t.label = unique_label(t.label, |l| self.taken(l));
                self.files.push(t);
            }
        }

        /// Replace the groups, numbering labels as [`set_files`](Self::set_files)
        /// does.
        pub(super) fn set_groups(&mut self, groups: Vec<GroupTrace>) {
            self.peaks.clear();
            self.groups.clear();
            for mut t in groups {
                t.label = unique_label(t.label, |l| self.taken(l));
                self.groups.push(t);
            }
        }

        /// Keep the files `keep` accepts; returns how many were dropped.
        pub(super) fn retain_files(&mut self, keep: impl FnMut(&LoadedTrace) -> bool) -> usize {
            let before = self.files.len();
            self.files.retain(keep);
            let removed = before - self.files.len();
            if removed > 0 {
                self.peaks.clear();
            }
            removed
        }

        /// One per curve from the last catch.
        pub(super) fn peaks(&self) -> &[CaughtPeak] {
            &self.peaks
        }

        pub(super) fn set_peaks(&mut self, peaks: Vec<CaughtPeak>) {
            self.peaks = peaks;
        }
    }
}
use loaded::{CaughtPeak, Loaded};

/// A `plot_data` call checked by [`PlotDataWindow::check_mcp`].
pub struct PlotDataCall {
    item: Option<(FileType, GraphItem)>,
    view: Option<View>,
    kweight: Option<i32>,
    stack: Option<f64>,
    same_height: Option<bool>,
    swap_bg: Option<bool>,
    show_fit: Option<bool>,
    action: Option<PlotDataAction>,
}

enum PlotDataAction {
    AddGroups,
    Clear,
    ClearFit,
}

#[cfg(test)]
mod tests {
    #[test]
    fn overlay_fit_colors_avoid_the_focused_fit_and_each_other() {
        use super::{FIT_DATA, FIT_MODEL, overlay_fit_colors};
        for j in 0..8 {
            let (data, fit) = overlay_fit_colors(j);
            assert_ne!(data, fit, "group {j}");
            for c in [data, fit] {
                assert_ne!(c, FIT_DATA, "group {j}");
                assert_ne!(c, FIT_MODEL, "group {j}");
            }
        }
        // The reported case: two overlaid groups share no colour.
        let (a, b) = (overlay_fit_colors(0), overlay_fit_colors(1));
        assert!(![b.0, b.1].contains(&a.0) && ![b.0, b.1].contains(&a.1));
    }

    use super::*;

    fn trace(path: &str, label: &str) -> LoadedTrace {
        LoadedTrace {
            path: PathBuf::from(path),
            label: label.to_owned(),
            item: GraphItem::Result,
            x_label: None,
            y_label: None,
            x: vec![0.0],
            y: vec![0.0],
            clamped: None,
            left_out: None,
        }
    }

    #[test]
    fn changing_the_curves_drops_their_peaks() {
        let mut loaded = Loaded::default();
        loaded.set_files(vec![trace("a.chi", "a")]);
        loaded.set_peaks(vec![CaughtPeak {
            label: "a".to_owned(),
            x: 1.0,
            y: 2.0,
        }]);
        assert_eq!(loaded.retain_files(|_| true), 0);
        assert_eq!(loaded.peaks().len(), 1, "nothing changed");
        loaded.set_groups(Vec::new());
        assert!(loaded.peaks().is_empty());
    }

    #[test]
    fn a_label_already_plotted_is_numbered_and_kept_on_reload() {
        let mut loaded = Loaded::default();
        loaded.set_groups(vec![GroupTrace {
            of: 1,
            label: "a_k.chi".to_owned(),
            item: GraphItem::ChiK,
            x: vec![0.0],
            y: vec![0.0],
            gaps: None,
        }]);
        loaded.set_files(vec![
            trace("a_k.chi", "a_k.chi"),
            trace("r.result", "a_k.chi"),
        ]);
        let labels: Vec<&str> = loaded.files().iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["a_k.chi [2]", "a_k.chi [3]"]);
    }

    #[test]
    fn files_kept_as_they_are_plotted_keep_their_curves_and_peaks() {
        let mut loaded = Loaded::default();
        loaded.set_files(vec![
            trace("r.result", "a"),
            trace("r.result", "b"),
            trace("x.chi", "x"),
        ]);
        loaded.set_peaks(vec![CaughtPeak {
            label: "b".to_owned(),
            x: 1.0,
            y: 2.0,
        }]);
        let labels = |loaded: &Loaded| -> Vec<String> {
            loaded.files().iter().map(|t| t.label.clone()).collect()
        };
        let kept = |path: &str| (PathBuf::from(path), None);
        assert!(!loaded.replace_files(vec![kept("r.result"), kept("x.chi")]));
        assert_eq!(labels(&loaded), ["a", "b", "x"]);
        assert_eq!(loaded.peaks().len(), 1);

        assert!(loaded.replace_files(vec![kept("x.chi"), kept("r.result")]));
        assert_eq!(labels(&loaded), ["x", "a", "b"]);
        assert!(loaded.peaks().is_empty());
    }

    /// "Add loaded groups" derives exactly the stages a group carries: χ items
    /// come from `from_chi` unweighted (the build applies G_kweight), and the
    /// items whose stage is missing (|χ(R)| before FT, norm before pre-edge)
    /// or that are file products (DatK) yield nothing.
    #[test]
    fn group_trace_derives_present_stages_only() {
        use feffit::xasdata::XasGroup;
        let g = XasGroup::from_chi("s1", vec![1.0, 2.0, 3.0], vec![0.1, 0.2, 0.3]);
        let of = Groups::from(vec![g]);
        let t = group_trace(&of, 0, GraphItem::ChiK).expect("χ(k) present");
        assert_eq!(t.label, "s1");
        assert_eq!(t.y, vec![0.1, 0.2, 0.3], "stored unweighted");
        assert!(group_trace(&of, 0, GraphItem::ChiR).is_none(), "no FT yet");
        assert!(
            group_trace(&of, 0, GraphItem::XmuNorm).is_none(),
            "no pre-edge"
        );
        assert!(group_trace(&of, 0, GraphItem::XmuF).is_none(), "no μ(E)");
        assert!(
            group_trace(&of, 0, GraphItem::DatK).is_none(),
            "file product"
        );
    }

    #[test]
    fn min_in_range_finds_min_and_respects_range() {
        let x = [0.0, 1.0, 2.0, 3.0, 4.0];
        let y = [5.0, -2.0, 3.0, -9.0, 1.0];
        // -9 at x=3 is the global min but lies outside [0, 2]; in-range min is -2.
        assert_eq!(min_in_range(&x, &y, 0.0, 2.0), Some((1.0, -2.0)));
        // Full range sees the global minimum.
        assert_eq!(min_in_range(&x, &y, 0.0, 4.0), Some((3.0, -9.0)));
        // Empty range yields nothing.
        assert_eq!(min_in_range(&x, &y, 10.0, 20.0), None);
        assert_eq!(min_in_range(&x, &y, f64::NAN, 20.0), None);
    }

    #[test]
    fn smooth5_is_a_shrinking_window_moving_average() {
        // The interior point averages its 5-sample window; the ends shrink it.
        let s = smooth5(&[0.0, 0.0, 10.0, 0.0, 0.0]);
        assert!((s[2] - 2.0).abs() < 1e-12, "centre = 10/5: {s:?}");
        assert!((s[0] - 10.0 / 3.0).abs() < 1e-12, "left edge = 10/3: {s:?}");
        // A constant signal is unchanged, and an empty input stays empty.
        let c = smooth5(&[5.0, 5.0, 5.0, 5.0]);
        assert!(c.iter().all(|v| (v - 5.0).abs() < 1e-12), "constant: {c:?}");
        assert!(smooth5(&[]).is_empty());
    }

    #[test]
    fn x_at_y_in_range_restricts_then_interpolates() {
        // A line y = x: crossing y = 2.5 is at x = 2.5 by linear interpolation.
        let x = [0.0, 1.0, 2.0, 3.0, 4.0];
        let y = [0.0, 1.0, 2.0, 3.0, 4.0];
        let got = x_at_y_in_range(&x, &y, 2.5, 0.0, 4.0).expect("crossing");
        assert!((got - 2.5).abs() < 1e-9, "got {got}");
        // The same target outside the restricted window is not found.
        assert_eq!(x_at_y_in_range(&x, &y, 2.5, 3.0, 4.0), None);
    }

    #[test]
    fn result_round_trips_write_composite_into_one_trace_per_curve() {
        use crate::plot_files::{GraphItem, load_result};

        let p = std::env::temp_dir().join(format!("xafsview_rt_{}.result", std::process::id()));
        let traces = vec![
            ("first".to_owned(), vec![0.0, 1.0, 2.0], vec![1.0, 2.0, 3.0]),
            ("second".to_owned(), vec![0.0, 0.5], vec![9.0, 8.0]),
        ];
        write_composite(&p, &traces, "k (Å⁻¹)", "kʷ·χ(k)").expect("write composite");

        let (loaded, unread) = load_result(&p);
        assert!(unread.is_empty(), "{unread:?}");
        assert_eq!(loaded.len(), 2, "one trace per saved curve");
        // Labels and data round-trip per curve.
        assert_eq!(loaded[0].label, "first");
        assert_eq!(loaded[0].x, vec![0.0, 1.0, 2.0]);
        assert_eq!(loaded[0].y, vec![1.0, 2.0, 3.0]);
        assert_eq!(loaded[1].label, "second");
        assert_eq!(loaded[1].y, vec![9.0, 8.0]);
        // Both curves are tagged Result and carry the saved axis labels.
        for t in &loaded {
            assert_eq!(t.item, GraphItem::Result);
            assert_eq!(
                t.axis_labels(),
                ("k (Å⁻¹)".to_owned(), "kʷ·χ(k)".to_owned())
            );
        }
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn stack_offset_raises_each_trace() {
        let y = vec![1.0, 2.0, 3.0];
        // Trace 0 is never shifted, regardless of the stack value.
        assert_eq!(stack_offset_y(y.clone(), 0, 2.5), y);
        // Trace i is raised by i·stack.
        assert_eq!(stack_offset_y(y.clone(), 1, 2.5), vec![3.5, 4.5, 5.5]);
        assert_eq!(stack_offset_y(y.clone(), 2, 2.5), vec![6.0, 7.0, 8.0]);
        // A zero offset leaves the values untouched (no stacking, no change).
        assert_eq!(stack_offset_y(y.clone(), 3, 0.0), y);
    }

    fn overlay(
        item: GraphItem,
        x: Vec<f64>,
        data: Vec<f64>,
        model: Vec<f64>,
        fit_kweight: i32,
    ) -> FitOverlay {
        FitOverlay::new("fit".into(), item, x, data, model, fit_kweight)
    }

    /// A sent fit is drawn only on a graph sharing its axes: each space against
    /// its own and against a neighbour (k and q both in Å⁻¹ are still different
    /// axes), and against another quantity on its own.
    #[test]
    fn overlay_is_drawn_only_on_its_own_axes() {
        let fit = |item| overlay(item, vec![1.0], vec![1.0], vec![1.0], 2);
        let shares = |ov, displayed: GraphItem| {
            overlay_off_axis(&fit(ov), displayed.x_label(), &displayed.y_label()).is_none()
        };
        assert!(shares(GraphItem::FitK, GraphItem::ChiK));
        assert!(shares(GraphItem::FitK, GraphItem::DatK));
        assert!(shares(GraphItem::FitR, GraphItem::ChiR));
        assert!(shares(GraphItem::FitQ, GraphItem::DatQ));
        assert!(!shares(GraphItem::FitR, GraphItem::ChiK));
        assert!(!shares(GraphItem::FitK, GraphItem::ChiR));
        assert!(!shares(GraphItem::FitK, GraphItem::DatQ));
        assert!(!shares(GraphItem::FitR, GraphItem::XmuNorm));
        assert!(!shares(GraphItem::FitK, GraphItem::BkgK));
    }

    #[test]
    fn fit_overlay_keeps_a_kweight_only_for_a_k_space_item() {
        // The k-weight to reconcile exists only for kʷ·χ(k); an R- or q-space
        // series carries none, whatever the fit's k-weight was.
        let k = overlay(GraphItem::FitK, vec![1.0], vec![1.0], vec![], 2);
        assert_eq!((k.item, k.kweight), (GraphItem::FitK, Some(2)));
        let r = overlay(GraphItem::FitR, vec![1.0], vec![1.0], vec![], 2);
        assert_eq!((r.item, r.kweight), (GraphItem::FitR, None));
        let q = overlay(GraphItem::FitQ, vec![1.0], vec![1.0], vec![], 3);
        assert_eq!((q.item, q.kweight), (GraphItem::FitQ, None));
    }

    #[test]
    fn overlay_curves_reweights_a_k_space_fit_to_the_graph_kweight() {
        // A k²-weighted fit on a G_kweight = 3 k-space graph gains one power of k
        // (k = 0 stays 0); R-space (`kweight: None`) is untouched.
        let ov = overlay(
            GraphItem::FitK,
            vec![0.0, 1.0, 2.0],
            vec![0.0, 1.0, 4.0],
            vec![0.0, 2.0, 8.0],
            2,
        );
        let (d, m) = overlay_curves(&ov, 3, false);
        assert_eq!(d, vec![0.0, 1.0, 8.0]);
        assert_eq!(m, vec![0.0, 2.0, 16.0]);
        // Lower G_kweight divides a power out, with k = 0 held at 0.
        let (d, _) = overlay_curves(&ov, 1, false);
        assert_eq!(d, vec![0.0, 1.0, 2.0]);
        let r = overlay(
            GraphItem::FitR,
            vec![0.0, 1.0, 2.0],
            vec![0.0, 1.0, 4.0],
            vec![],
            2,
        );
        assert_eq!(overlay_curves(&r, 3, false), (vec![0.0, 1.0, 4.0], vec![]));
    }

    #[test]
    fn overlay_curves_same_height_scales_model_by_the_data_span() {
        // Data spans [0, 4] → [0, 1]; the model is scaled by that same span, so a
        // model twice the data stays twice as tall instead of also topping at 1.
        let ov = overlay(
            GraphItem::FitR,
            vec![1.0, 2.0, 3.0],
            vec![0.0, 2.0, 4.0],
            vec![0.0, 4.0, 8.0],
            2,
        );
        let (d, m) = overlay_curves(&ov, 2, true);
        assert_eq!(d, vec![0.0, 0.5, 1.0]);
        assert_eq!(m, vec![0.0, 1.0, 2.0]);
    }

    #[test]
    fn same_height_scales_each_curve_to_unit_peak_to_peak() {
        // A curve spanning [1, 3] maps to [0, 1]: min→0, max→1, midpoints scaled.
        let s = same_height_scale(&[1.0, 2.0, 3.0, 2.0, 1.0]);
        assert_eq!(s, vec![0.0, 0.5, 1.0, 0.5, 0.0]);
        // A flat curve has zero span and is returned unchanged (no divide by zero).
        assert_eq!(same_height_scale(&[4.0, 4.0, 4.0]), vec![4.0, 4.0, 4.0]);
        // Empty stays empty.
        assert!(same_height_scale(&[]).is_empty());
    }

    #[test]
    fn write_composite_blocks_parse_back_independently() {
        use feffit::xasdata::ColumnFile;
        let p = std::env::temp_dir().join(format!("xafsview_composite_{}.dat", std::process::id()));
        let traces = vec![
            (
                "a\n\n1".to_owned(),
                vec![0.0, 1.0, 2.0],
                vec![1.0, 2.0, 3.0],
            ),
            ("b".to_owned(), vec![0.0, 0.5], vec![9.0, 8.0]),
        ];
        write_composite(&p, &traces, "x", "y").expect("write composite");

        let text = std::fs::read_to_string(&p).expect("read back");
        assert!(text.contains("2 curve(s)"), "header: {text}");
        assert!(text.contains("# curve 1: a\\n\\n1\n"), "header: {text}");
        // The blank line separates the two curves into independently parseable
        // two-column blocks (different lengths and grids).
        let blocks: Vec<&str> = text.split("\n\n").collect();
        assert_eq!(blocks.len(), 2, "one blank line between two blocks");
        let b0 = ColumnFile::from_text(blocks[0]).expect("first block");
        assert_eq!(b0.ncols(), 2);
        assert_eq!(b0.column(0).unwrap(), &[0.0, 1.0, 2.0]);
        assert_eq!(b0.column(1).unwrap(), &[1.0, 2.0, 3.0]);
        let b1 = ColumnFile::from_text(blocks[1]).expect("second block");
        assert_eq!(b1.column(0).unwrap(), &[0.0, 0.5]);
        assert_eq!(b1.column(1).unwrap(), &[9.0, 8.0]);
        let _ = std::fs::remove_file(&p);
    }

    /// Every format says what NaN means where a curve has a value missing, and
    /// opens as it does without.
    #[test]
    fn a_saved_table_says_what_nan_means() {
        use crate::insitu_ui::parse_series_dat;
        use crate::plot_files::load_result;
        use feffit::xasdata::ColumnFile;
        let p = std::env::temp_dir().join(format!("xafsview_nan_{}.dat", std::process::id()));
        let curve = |label: &str, shift: f64, last: f64| {
            let x = vec![1.0 + shift, 2.0 + shift, 3.0 + shift];
            (label.to_owned(), x, vec![4.0, 5.0, last])
        };
        let note = ", NaN = no value";
        for (shift, last) in [(0.0, 6.0), (0.0, f64::NAN), (0.5, 6.0), (0.5, f64::NAN)] {
            let traces = [curve("a", 0.0, last), curve("b", shift, 6.0)];
            let said = if last.is_nan() { note } else { "" };
            write_composite_table(&p, &traces, "Energy (eV)").unwrap();
            let text = std::fs::read_to_string(&p).unwrap();
            let x = format!("Energy (eV){said}");
            let heading = if shift == 0.0 {
                format!("{x}\ta\tb\t\r\n")
            } else {
                format!("{x}\ta\t{x}\tb\t\r\n")
            };
            assert!(text.starts_with(&heading), "{text}");
            let map = parse_series_dat(&text).unwrap();
            assert_eq!(map.labels, ["a", "b"]);
            assert_eq!(map.rows[0][2].is_nan(), last.is_nan());
            let read = ColumnFile::from_path(&p).unwrap();
            assert_eq!(read.guess_roles().energy, Some(0), "{:?}", read.labels);

            write_composite(&p, &traces, "x", "y").unwrap();
            let text = std::fs::read_to_string(&p).unwrap();
            assert_eq!(text.contains("\n# NaN = no value\n"), last.is_nan());
            let (curves, unread) = load_result(&p);
            assert!(unread.is_empty(), "{unread:?}");
            let read: Vec<_> = curves
                .iter()
                .map(|c| (&*c.label, c.axis_labels(), c.y.len()))
                .collect();
            let axes = || ("x".to_owned(), "y".to_owned());
            assert_eq!(read, [("a", axes(), 3), ("b", axes(), 3)]);
        }
        std::fs::remove_file(&p).unwrap();
    }

    /// Neither format puts a number where a curve has none.
    #[test]
    fn a_saved_curve_says_which_point_is_missing() {
        use feffit::xasdata::ColumnFile;
        let p = std::env::temp_dir().join(format!("xafsview_missing_{}.dat", std::process::id()));
        let traces = [("a".to_owned(), vec![1.0, 2.0], vec![3.0, f64::NAN])];
        let table = |p: &std::path::Path| write_composite_table(p, &traces, "x");
        let blocks = |p: &std::path::Path| write_composite(p, &traces, "x", "y");
        for write in [
            &table as &dyn Fn(&std::path::Path) -> std::io::Result<()>,
            &blocks,
        ] {
            write(&p).unwrap();
            let y = ColumnFile::from_path(&p)
                .unwrap()
                .column(1)
                .unwrap()
                .to_vec();
            assert!(y[0] == 3.0 && y[1].is_nan(), "{y:?}");
        }
        std::fs::remove_file(&p).unwrap();
    }

    /// A current near 1e-8 is saved to as many digits as a curve near 1, whose
    /// table stays as the original writes it.
    #[test]
    fn a_weak_curve_keeps_its_digits_in_a_saved_file() {
        let p = std::env::temp_dir().join(format!("xafsview_weak_{}.dat", std::process::id()));
        let near_1 = vec![0.987654, 1.234567, 1.234589];
        let weak: Vec<f64> = near_1.iter().map(|v| v * 1e-8).collect();
        let x = vec![8979.0, 8980.0, 8981.0];
        for other in [x.clone(), vec![8979.5, 8980.5, 8981.5]] {
            let traces = [
                ("near 1".to_owned(), x.clone(), near_1.clone()),
                ("weak".to_owned(), other, weak.clone()),
            ];
            let near = |read: &[f64], of: &str| {
                for (r, w) in read.iter().zip(&weak) {
                    assert!((r / w - 1.0).abs() < 1e-5, "{r:e} for {w:e} in {of}");
                }
            };
            write_composite_table(&p, &traces, "Energy (eV)").unwrap();
            let text = std::fs::read_to_string(&p).unwrap();
            let map = crate::insitu_ui::parse_series_dat(&text).unwrap();
            assert!(text.contains("\r\n8980.000000\t1.234567\t"), "{text}");
            if shared_x_grid(&traces) {
                near(&map.rows[1], &text);
            } else {
                let read = |l: &str| l.split('\t').nth(3).and_then(|c| c.parse().ok());
                near(&text.lines().filter_map(read).collect::<Vec<_>>(), &text);
            }
            write_composite(&p, &traces, "Energy (eV)", "μ").unwrap();
            let (read, _) = load_result(&p);
            near(&read[1].y, &std::fs::read_to_string(&p).unwrap());
        }
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn a_peak_of_a_weak_curve_is_told_by_its_digits() {
        use egui_kittest::{Harness, kittest::Queryable};
        let mut h = Harness::builder()
            .wgpu()
            .with_size(egui::vec2(1100.0, 1400.0))
            .build_eframe(|cc| Shown(PlotDataWindow::new(cc.wgpu_render_state.as_ref().unwrap())));
        let w = &mut h.state_mut().0;
        w.open();
        let mut weak = edge("weak", 0.0);
        weak.y = weak
            .x
            .iter()
            .map(|e| 1.5e-8 - (e - 8990.0).abs() * 1e-10)
            .collect();
        w.loaded.set_files(vec![weak]);
        (w.peak_lo, w.peak_hi) = (8960.0, 9000.0);
        w.catch_peaks();
        h.run();
        h.get_by_label("weak:  x = 8990.0000, y = 1.500e-8");
    }

    #[test]
    fn shared_x_grid_is_bit_equality_across_curves() {
        // Same grid ⇒ shared (k3-EXAFS / RDF); a single differing sample ⇒ pairs
        // (XANES per-scan calibration). Empty set ⇒ not shared.
        let same = vec![
            ("a".to_owned(), vec![0.0, 1.0], vec![1.0, 2.0]),
            ("b".to_owned(), vec![0.0, 1.0], vec![3.0, 4.0]),
        ];
        assert!(shared_x_grid(&same));
        let diff = vec![
            ("a".to_owned(), vec![0.0, 1.0], vec![1.0, 2.0]),
            ("b".to_owned(), vec![0.0, 1.1], vec![3.0, 4.0]),
        ];
        assert!(!shared_x_grid(&diff));
        assert!(!shared_x_grid(&[]));
    }

    #[test]
    fn composite_table_shared_x_writes_one_x_column_and_crlf() {
        let p =
            std::env::temp_dir().join(format!("xafsview_tbl_shared_{}.dat", std::process::id()));
        let traces = vec![
            ("s\t0".to_owned(), vec![0.05, 0.10], vec![1.0, 2.0]),
            ("s1".to_owned(), vec![0.05, 0.10], vec![3.0, 4.0]),
        ];
        write_composite_table(&p, &traces, "k (Å⁻¹)").expect("write table");

        let text = std::fs::read_to_string(&p).expect("read back");
        let lines: Vec<&str> = text.split("\r\n").collect();
        // CRLF endings with a trailing empty element after the last "\r\n".
        assert_eq!(*lines.last().unwrap(), "", "file ends with CRLF");
        // Header: x-label then one label per curve, with a trailing tab.
        assert_eq!(lines[0], "k (Å⁻¹)\ts\\t0\ts1\t");
        // Rows: shared x column + one y per curve, {:.6}, no trailing tab.
        assert_eq!(lines[1], "0.050000\t1.000000\t3.000000");
        assert_eq!(lines[2], "0.100000\t2.000000\t4.000000");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn composite_table_pairs_when_grids_differ() {
        let p = std::env::temp_dir().join(format!("xafsview_tbl_pairs_{}.dat", std::process::id()));
        // Different x grids (and different lengths) ⇒ (x, y) pair per curve, with
        // the shorter curve padded with blank cells so the table stays rectangular.
        let traces = vec![
            (
                "e\r\n0".to_owned(),
                vec![6339.0, 6340.0, 6341.0],
                vec![-0.0015, 0.0, 1.0],
            ),
            ("e1".to_owned(), vec![6339.1, 6340.1], vec![0.5, 0.6]),
        ];
        write_composite_table(&p, &traces, "Energy (eV)").expect("write table");

        let text = std::fs::read_to_string(&p).expect("read back");
        let lines: Vec<&str> = text.split("\r\n").collect();
        // Header: an (x-label, curve-label) pair per curve, trailing tab.
        assert_eq!(lines[0], "Energy (eV)\te\\r\\n0\tEnergy (eV)\te1\t");
        assert_eq!(lines[1], "6339.000000\t-0.001500\t6339.100000\t0.500000");
        assert_eq!(lines[2], "6340.000000\t0.000000\t6340.100000\t0.600000");
        // Third row: second curve exhausted ⇒ its two cells are blank.
        assert_eq!(lines[3], "6341.000000\t1.000000\t\t");
        let _ = std::fs::remove_file(&p);
    }

    struct Shown(PlotDataWindow);

    impl eframe::App for Shown {
        fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
            self.0.show_window(ui.ctx(), &Groups::default());
        }
    }

    fn pixels_near(rgba: &[u8], c: Color32) -> usize {
        rgba.chunks(4)
            .filter(|p| {
                p.iter()
                    .zip([c.r(), c.g(), c.b()])
                    .all(|(&a, b)| a.abs_diff(b) <= 8)
            })
            .count()
    }

    fn colourful(rgba: &[u8]) -> usize {
        rgba.chunks(4)
            .filter(|p| p[..3].iter().max().unwrap() - p[..3].iter().min().unwrap() > 60)
            .count()
    }

    fn edge(label: &str, shift: f64) -> LoadedTrace {
        let x: Vec<f64> = (0..400).map(|i| 8950.0 + 0.5 * i as f64 + shift).collect();
        let y = x
            .iter()
            .map(|&e| 1.0 / (1.0 + (-(e - 8980.0) / 3.0).exp()))
            .collect();
        LoadedTrace {
            path: PathBuf::from(label),
            label: label.to_owned(),
            item: GraphItem::XmuNorm,
            x_label: None,
            y_label: None,
            x,
            y,
            clamped: None,
            left_out: None,
        }
    }

    #[test]
    fn the_3d_views_draw_the_loaded_files() {
        use egui_kittest::{Harness, kittest::Queryable};
        let mut h = Harness::builder()
            .wgpu()
            .with_size(egui::vec2(1100.0, 760.0))
            .build_eframe(|cc| Shown(PlotDataWindow::new(cc.wgpu_render_state.as_ref().unwrap())));
        let w = &mut h.state_mut().0;
        w.open();
        w.loaded.set_files(vec![edge("a", 0.0), edge("b", 10.0)]);
        w.dirty = true;
        h.run();
        let show = |h: &mut Harness<Shown>, view: &str| {
            h.get_by_label(view).click();
            h.run();
            h.run();
            h.render().unwrap().into_raw()
        };

        let lines = show(&mut h, "3D lines");
        for c in [crate::plot::PALETTE[2], crate::plot::PALETTE[3]] {
            assert!(pixels_near(&lines, c) > 200, "a line in {c:?}");
        }
        let surface = show(&mut h, "3D surface");
        assert!(colourful(&surface) > 20_000);
        assert_eq!(h.state().0.note3d, None);

        let w = &mut h.state_mut().0;
        w.loaded.set_files(vec![edge("a", 0.0)]);
        w.dirty = true;
        h.run();
        assert!(colourful(&h.render().unwrap().into_raw()) < 5_000);
        assert!(h.state().0.note3d.is_some());

        // a file whose x runs downward still shares the range
        let mut down = edge("down", 10.0);
        down.x.reverse();
        down.y.reverse();
        let w = &mut h.state_mut().0;
        w.loaded.set_files(vec![edge("a", 0.0), down]);
        w.dirty = true;
        h.run();
        assert!(colourful(&h.render().unwrap().into_raw()) > 20_000);
        assert_eq!(h.state().0.note3d, None);
    }

    #[test]
    fn a_long_series_leaves_the_3d_view_its_room() {
        use egui_kittest::kittest::Queryable;
        let mut h = egui_kittest::Harness::builder()
            .wgpu()
            .with_size(egui::vec2(1100.0, 760.0))
            .build_eframe(|cc| Shown(PlotDataWindow::new(cc.wgpu_render_state.as_ref().unwrap())));
        let w = &mut h.state_mut().0;
        w.open();
        w.view = View::Lines;
        let name = |i| format!("NCM50_cathode_insitu_{i:03}");
        w.loaded
            .set_files((0..66).map(|i| edge(&name(i), 0.0)).collect());
        w.dirty = true;
        h.run();
        h.run();
        let above = h.get_by_label("Reset view").rect().bottom();
        let names = h.get_by_label(&format!("1 {}", name(0))).rect().top();
        assert!(names - above > 300.0, "{above} to {names}");

        // Each name stands on one line, its number with it.
        let height = |i| {
            let numbered = format!("{} {}", i + 1, name(i));
            h.get_by_label(&numbered).rect().height()
        };
        let tallest = (0..66).map(height).fold(0.0, f32::max);
        assert!(tallest < 24.0, "{tallest}");
    }

    /// Curves that each miss an x have a surface, and an average, over the rest.
    #[test]
    fn curves_missing_an_x_have_a_surface_and_an_average() {
        let mut h = egui_kittest::Harness::builder()
            .wgpu()
            .with_size(egui::vec2(1100.0, 760.0))
            .build_eframe(|cc| Shown(PlotDataWindow::new(cc.wgpu_render_state.as_ref().unwrap())));
        h.state_mut().0.open();
        let mut show = |view: View, gap: Option<(usize, f64)>| {
            let w = &mut h.state_mut().0;
            let files = ["a", "b"].map(|label| {
                let mut t = edge(label, 0.0);
                if let Some((at, x)) = gap {
                    t.x.insert(at, x);
                    t.y.insert(at, 0.5);
                }
                t
            });
            w.loaded.set_files(files.into());
            w.show_average = true;
            w.view = view;
            w.dirty = true;
            h.run();
            h.run();
            let drawn = h.state().0.drawn_curves();
            let mean = drawn.into_iter().find(|c| c.of == Some(CurveOf::Average));
            let mean = mean.map(|c| (c.x, c.y));
            (mean, colourful(&h.render().unwrap().into_raw()))
        };
        let whole = show(View::Flat, None).0.expect("an average");
        for gap in [
            (400, f64::NAN),
            (400, f64::INFINITY),
            (0, f64::NEG_INFINITY),
        ] {
            let (mean, _) = show(View::Flat, Some(gap));
            assert!(mean.as_ref() == Some(&whole), "{gap:?}: {mean:?}");
            let (_, colour) = show(View::Surface, Some(gap));
            assert!(colour > 20_000, "{gap:?}: {colour}");
        }
    }

    /// An added group's curve is highlighted by its legend entry, as a file's.
    #[test]
    fn a_groups_curve_is_highlighted_as_a_files() {
        let mut h = egui_kittest::Harness::builder()
            .wgpu()
            .build_eframe(|cc| Shown(PlotDataWindow::new(cc.wgpu_render_state.as_ref().unwrap())));
        let w = &mut h.state_mut().0;
        w.open();
        w.loaded.set_files(vec![edge("a", 0.0)]);
        let e = edge("g", 5.0);
        w.loaded.set_groups(vec![GroupTrace {
            of: 1,
            label: "g".to_owned(),
            item: GraphItem::XmuNorm,
            x: e.x,
            y: e.y,
            gaps: None,
        }]);
        w.toggle_highlight(CurveOf::Trace("g".to_owned()));
        h.run();
        assert_eq!(
            h.state().0.highlighted,
            Some(CurveOf::Trace("g".to_owned()))
        );
    }
}
