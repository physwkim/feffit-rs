//! The application shell: window layout, the tab bar, the menu bar, and the
//! shared `rsplot` plot. Individual tabs fill in their panels in later phases;
//! Phase 0 wires the skeleton and makes the **Folders** tab functional.

use eframe::egui;
use feffit::xasdata::{ColumnFile, Folders, ReduceError, Session, XasGroup};
use rsplot::widget::form;

use crate::align_ui::AlignWindow;
use crate::analysis_ui::{LcfWindow, PcaWindow};
use crate::atoms_ui::{AtomsAction, AtomsTab, FeffAction, FeffTab, PlotSitesWindow};
use crate::calc_ui::{IonChamberWindow, KeConvertWindow, PeriodicTableWindow, PowderWindow};
use crate::clean_ui::{CleanAction, CleanUndo, EditXmuState};
use crate::data_type_ui::DataTypeWindow;
use crate::difference_ui::DifferenceWindow;
use crate::e0_ui::SetE0Window;
use crate::feffit_batch::{BatchAction, FeffitBatch};
use crate::feffit_ui::{FeffitAction, FeffitPlot, FeffitUi, FitMode};
use crate::group_remap::GroupRemap;
use crate::group_tools::GroupChange;
use crate::group_values_ui::GroupValuesWindow;
use crate::import::{BatchSetup, ImportState};
use crate::insitu_ui::{InsituAction, InsituWindow};
use crate::mback_ui::MbackWindow;
use crate::mcp;
use crate::merge_ui::MergeWindow;
use crate::open_data::OpenDataBrowser;
use crate::peak_fit_ui::PeakFitWindow;
use crate::plot_data::PlotDataWindow;
use crate::rebin_ui::RebinWindow;
use crate::reduce_ui::{ControlsChange, GraphType, ReductionUi, TheoryStd};
use crate::selfabs_ui::SelfAbsWindow;
use crate::timeres_ui::TimeResolvedWindow;
use crate::watcher_ui::WatcherWindow;
use crate::wavelet::{WaveletAction, WaveletWindow, morlet_cwt};
use crate::xanes_ui::XanesWindow;

/// The top-level tabs, mirroring XAFSView's tab strip. Most are placeholders in
/// Phase 0 and are filled in by their respective phases.
/// Where a group of the list a running job started from is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobSlot {
    /// At this place, as the job started with it.
    At(usize),
    /// At this place, changed since the job started.
    Changed(usize),
    Removed,
}

impl JobSlot {
    fn place(self) -> Option<usize> {
        match self {
            JobSlot::At(i) | JobSlot::Changed(i) => Some(i),
            JobSlot::Removed => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    /// Working-directory configuration — the entry point of the analysis flow.
    Folders,
    /// Pre-edge / normalize / AUTOBK background removal (P1–P2).
    Autobk,
    /// FEFFIT path fitting (P4) — kept next to Autobk because reduce→fit is the
    /// every-session path; the structure-building tabs that feed it (Atoms/Feff)
    /// run less often and sit after it.
    Feffit,
    /// FEFFIT text/parameter view (P4).
    FeffitTxt,
    /// Crystal → feff.inp (P9) — only when FEFF paths must be (re)generated.
    Atoms,
    /// Edit feff.inp / run FEFF (P9) — only when FEFF paths must be (re)generated.
    Feff,
}

impl Tab {
    /// All tabs in strip order — the EXAFS analysis flow, left to right:
    /// set up folders → reduce data → fit; the structure-building tabs
    /// (Atoms/Feff), used only when FEFF paths must be regenerated, follow the fit.
    const ALL: [Tab; 6] = [
        Tab::Folders,
        Tab::Autobk,
        Tab::Feffit,
        Tab::FeffitTxt,
        Tab::Atoms,
        Tab::Feff,
    ];

    /// The label shown on the tab button.
    fn label(self) -> &'static str {
        match self {
            Tab::Autobk => "Autobk",
            Tab::Feffit => "Feffit",
            Tab::FeffitTxt => "Fit report",
            Tab::Atoms => "Atoms",
            Tab::Feff => "Feff",
            Tab::Folders => "Folders",
        }
    }
}

/// The eframe application: the data [`Session`], the active tab, and the shared
/// plot (one `rsplot::Plot1D` reused across the plot-bearing tabs).
/// The pop-up an MCP `screenshot` targets: its detached-window id and MCP name.
struct ShotWindow {
    id: &'static str,
    name: String,
}

/// An MCP `screenshot` awaiting its [`egui::ViewportCommand::Screenshot`]: the viewport
/// asked for and, for a pop-up, the window, so one closed before the capture
/// fails the call instead of parking it.
struct PendingShot {
    viewport: egui::ViewportId,
    window: Option<ShotWindow>,
    reply: mcp::PngReply,
    /// When the capture was requested; see [`SHOT_TIMEOUT`].
    since: std::time::Instant,
}

/// A captured viewport.
type Shot = (egui::ViewportId, std::sync::Arc<egui::ColorImage>);

/// The longest an MCP `screenshot` stays parked. The capture normally lands
/// within a few frames; a painter that cannot read its surface back (an
/// unsupported surface format logs an error and sends no event) would
/// otherwise hang the call, and with it the client's session.
const SHOT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

pub struct XafsViewApp {
    session: Session,
    tab: Tab,
    plot: crate::plot::Plot,
    /// The in-progress data import (column → role mapping), if a raw file is open.
    import: Option<ImportState>,
    /// Reduction (normalize/autobk/FT) parameters and the active graph type.
    reduction: ReductionUi,
    /// Autobk-graph view mode: when `true`, overlay every loaded group's
    /// principal curve for the selected graph type (the current group in full,
    /// the others for comparison) instead of only the current group. Turned on by
    /// the `Multiple_data` batch actions so a whole batch is shown at once; a
    /// "Show all groups" checkbox by the group selector is its visible owner.
    show_all_groups: bool,
    /// Autobk μ(E)+background view: when `false`, the Autobk-computed background
    /// μ₀(E) is hidden so only the raw μ(E) data files are shown. The per-group
    /// μ(E) comparison overlays (under [`show_all_groups`]) are never touched by
    /// this toggle — they are data files too. Only meaningful for
    /// [`GraphType::MuBkg`] (the only view that draws a separate background), so
    /// its "Show background" checkbox is shown only there.
    ///
    /// [`show_all_groups`]: Self::show_all_groups
    show_bkg: bool,
    /// Waterfall offset (data units) between the group comparison curves under
    /// [`show_all_groups`], mirroring Plot Data's "Stacking": the focused group
    /// sits at the baseline and the j-th comparison overlay is lifted by
    /// `(j+1) · stack`. `0.0` leaves every curve at its true level.
    ///
    /// [`show_all_groups`]: Self::show_all_groups
    stack: f64,
    /// FEFFIT tab state: paths, variables, transform, and last fit result.
    feffit: FeffitUi,
    /// The fits of the last Feffit tab "Run", so a multi-group run can overlay
    /// all fits on the Feffit graph the way AUTOBK's "Show all groups" overlays
    /// every reduced group.
    feffit_tab_run: TabRunFits,
    /// Whether the last Feffit tab run's fits are overlaid on the graph — the
    /// Feffit-tab twin of [`show_all_groups`](Self::show_all_groups). A multi-group Run turns it on; a
    /// "Show all fits" checkbox by the Run button is its visible owner.
    feffit_show_all_fits: bool,
    /// The Feffit batch state (shown in the detached "Feffit — Batch" window,
    /// opened from the Feffit tab's "Batch…" button): runs the tab's config
    /// against several checked groups, tabulates and saves the results.
    feffit_batch: FeffitBatch,
    /// The detached "Open data" loader: the in-app raw-scan browser + two-pane
    /// staging that replaces both the OS file dialog and the old batch picker.
    /// Only the browse/staging state lives here; the app hosts the reading-format
    /// chooser ([`import`](Self::import)) and the Autobk Start build around it.
    open_data: OpenDataBrowser,
    /// Whether the detached "Data" window (the loaded-group manager: the list,
    /// "Add data files…", and "Clear all") is shown. The Autobk sidebar keeps
    /// only a compact current-group combo; the full list lives here.
    data_window_open: bool,
    /// Scroll the Data window's list to the current group's row: set whenever
    /// the window is opened, cleared once that row has been brought into view
    /// (a 66-scan list opened on scan 40 otherwise showed scans 1–12).
    data_window_reveal: bool,
    /// Last plain-clicked Run-checkbox row in the Data window: the anchor a
    /// shift-click extends from ([`widgets::select_index_list`]'s convention).
    /// Cleared when rows are removed, which would shift the indices under it.
    ///
    /// [`widgets::select_index_list`]: crate::widgets::select_index_list
    data_check_anchor: Option<usize>,
    /// Whether the detached "Feffit — Batch" window is shown. The Feffit tab
    /// keeps only a "Batch…" button (left controls); the batch panel itself —
    /// an occasional bulk op — opens on demand so the central plot keeps the
    /// full width instead of a permanent right panel.
    feffit_batch_open: bool,
    /// The Edit-μ(E) window (deglitch / trim / smooth) state.
    edit_xmu: EditXmuState,
    /// The Morlet wavelet-transform window (|W(k,R)| heatmap of χ(k)).
    wavelet: WaveletWindow,
    /// The Plot Data window: a detached OS window with its own graph and a
    /// right-hand control column, overlaying processed files loaded from disk
    /// (opened from the top bar or Feffit's "Send to Plot Data").
    plot_data: PlotDataWindow,
    /// The linear-combination-fitting window (its own plot).
    lcf: LcfWindow,
    /// The principal-component-analysis window (its own plot).
    pca: PcaWindow,
    /// The XANES-tools window: edge/peak cursors + arctangent subtraction.
    xanes: XanesWindow,
    /// The MBACK / NEXAFS normalization window (its own plot).
    mback: MbackWindow,
    /// Athena's group tools, each with its own plot: they hand the groups
    /// they make or change to [`Self::apply_group_changes`].
    merge: MergeWindow,
    align: AlignWindow,
    difference: DifferenceWindow,
    selfabs: SelfAbsWindow,
    rebin: RebinWindow,
    group_values: GroupValuesWindow,
    peak_fit: PeakFitWindow,
    watcher: WatcherWindow,
    data_type: DataTypeWindow,
    set_e0: SetE0Window,
    /// The periodic-table + atom-data window.
    periodic: PeriodicTableWindow,
    /// The ion-chamber / gas-absorption calculator.
    ion_chamber: IonChamberWindow,
    /// The powder-weight calculator.
    powder: PowderWindow,
    /// The k ↔ E conversion calculator.
    ke_convert: KeConvertWindow,
    /// The Extract-XAS-measured-time window (time-resolved series timing).
    time_resolved: TimeResolvedWindow,
    /// The In-situ map window (scan-series image, the BL10C IMAGE view).
    insitu: InsituWindow,
    /// The Atoms tab state (crystal cell → feff.inp).
    atoms_tab: AtomsTab,
    /// The Feff tab state (edit feff.inp / run FEFF).
    feff_tab: FeffTab,
    /// The 3D Plot Sites cluster viewer (its own `rsplot` scene).
    plot_sites: PlotSitesWindow,
    /// The shared `feff.inp` text, written by Atoms and edited/run by Feff.
    feff_inp: String,
    /// The Sub base path being typed, until the field loses focus; `None`
    /// shows the committed `folders.sub_base`.
    sub_base_draft: Option<String>,
    /// Pre-edit group snapshots for undoing cleanup edits.
    clean_undo: CleanUndo,
    /// The `(current group, parameters)` the last committed-edit refit ran
    /// with, so a commit that changed nothing (field entered and left) skips
    /// the recompute. `None` until the first such refit.
    last_refit_key: Option<(Option<usize>, feffit::xasdata::ReduceParams)>,
    /// The tab shown on the previous frame, to detect tab switches for replot.
    last_tab: Tab,
    /// Whether the About window (Help menu) is open.
    about_open: bool,
    /// The status strip's line plus the cumulative session message log — every
    /// user-visible outcome funnels through it (see [`crate::status_log`]).
    status: crate::status_log::StatusLog,
    /// The single background-job slot for the batch operations (Multiple
    /// AUTOBK, batch μ(E), Feffit runs) — see [`crate::jobs`].
    jobs: crate::jobs::JobRunner<Self>,
    /// Where each group of the list the running job started from is now (see
    /// [`job_group`](Self::job_group)).
    job_groups: Vec<JobSlot>,
    /// Working value for the Settings "Font size" slider (the egui zoom factor).
    /// The slider edits this freely; the live zoom is applied only when the drag
    /// ends, so the UI doesn't reflow under the cursor on every drag tick.
    ui_scale: f32,
    /// Mirror of the active visuals' dark/light choice, kept by the Settings
    /// toggle so [`Prefs::capture`] can persist it (eframe's `save` has no
    /// `Context` to read the live visuals from).
    dark_mode: bool,
    /// The embedded MCP server when enabled (`--mcp` or the Settings toggle):
    /// the listener handle plus the channel its tool requests arrive on.
    /// Dropping it (toggle off) stops the server. See [`crate::mcp`].
    mcp: Option<(mcp::McpServer, std::sync::mpsc::Receiver<mcp::McpRequest>)>,
    /// Port the Settings toggle (re)starts the MCP server on: the `--mcp` port
    /// when one was given, else [`mcp::DEFAULT_PORT`].
    mcp_port: u16,
    /// An MCP reply parked while the request's background job runs (`run_fit`,
    /// batch `load_data` — the single job slot holds at most one); answered by
    /// the job's finisher ([`finish_feffit`](Self::finish_feffit) /
    /// [`finish_build_xmu`](Self::finish_build_xmu)) or the job-failure path.
    mcp_job_reply: Option<mcp::TextReply>,
    /// A parked MCP `run_feff` reply: the Feff tab's run finishes on its own
    /// thread and is drained each frame while this is set.
    mcp_feff_reply: Option<mcp::TextReply>,
    /// MCP `screenshot` replies awaiting their capture.
    mcp_shot_replies: Vec<PendingShot>,
    /// The captures' way back from the painter's screenshot callbacks.
    mcp_shot_tx: std::sync::mpsc::Sender<Shot>,
    mcp_shot_rx: std::sync::mpsc::Receiver<Shot>,
    /// Armed by the In-situ window's "Re-reduce & build" when its reduction
    /// job starts; [`finish_reduction`](Self::finish_reduction) consumes it to
    /// rebuild the map from the freshly reduced groups (cleared if the job
    /// dies, so a later unrelated reduction doesn't rebuild unasked).
    insitu_rebuild_after_reduce: bool,
}

/// Default overall UI zoom (scales text *and* spacing together). Set >1.0 so
/// the app reads larger than egui's stock size out of the box; adjustable live
/// from the Settings menu. egui's `Context` holds the live value, so it persists
/// across frames within a session without any extra app state.
const DEFAULT_UI_SCALE: f32 = 1.2;

/// `runs` without the `focused` group's, identified by group index.
fn unfocused_runs<'a>(
    focused: Option<usize>,
    runs: impl Iterator<Item = (usize, &'a str, &'a FeffitPlot)>,
) -> impl Iterator<Item = (&'a str, &'a FeffitPlot)> {
    runs.filter(move |(idx, ..)| Some(*idx) != focused)
        .map(|(_, label, p)| (label, p))
}

/// The fits of the last Feffit tab "Run", each tied to its group by index:
/// labels can repeat.
#[derive(Default)]
struct TabRunFits {
    /// The group whose fit [`FeffitUi`] holds in detail; its base curves are
    /// drawn prominently and it is skipped in the overlay.
    focused: Option<usize>,
    /// Every fitted group: `(group index, label, plot)`.
    fits: Vec<(usize, String, FeffitPlot)>,
}

impl TabRunFits {
    /// Follow a change to the group list, dropping the fits of removed groups.
    /// Returns whether the focused group was removed, so its detailed fit must
    /// go too.
    fn remap(&mut self, remap: GroupRemap) -> bool {
        self.fits.retain_mut(|(idx, ..)| match remap.index(*idx) {
            Some(i) => {
                *idx = i;
                true
            }
            None => false,
        });
        let Some(focused) = self.focused else {
            return false;
        };
        self.focused = remap.index(focused);
        self.focused.is_none()
    }
}

/// What survives a restart, through eframe's storage (written on exit and on
/// its periodic autosave): the Settings-menu choices and the working folders.
/// The MCP toggle is deliberately left out — silently re-opening a localhost
/// server on launch would be surprising, so `--mcp` / the Settings checkbox
/// opt in per run. Window geometry persists separately via eframe itself.
#[derive(serde::Serialize, serde::Deserialize)]
struct Prefs {
    ui_scale: f32,
    dark: bool,
    sub_base: Option<std::path::PathBuf>,
    data_dir: Option<std::path::PathBuf>,
    autobk_dir: Option<std::path::PathBuf>,
    feffit_dir: Option<std::path::PathBuf>,
    atoms_dir: Option<std::path::PathBuf>,
    results_dir: Option<std::path::PathBuf>,
}

/// eframe storage key for [`Prefs`].
const PREFS_KEY: &str = "prefs";

impl Prefs {
    fn capture(app: &XafsViewApp) -> Self {
        let f = &app.session.folders;
        Self {
            ui_scale: app.ui_scale,
            dark: app.dark_mode,
            sub_base: f.sub_base.clone(),
            data_dir: f.data_dir.clone(),
            autobk_dir: f.autobk_dir.clone(),
            feffit_dir: f.feffit_dir.clone(),
            atoms_dir: f.atoms_dir.clone(),
            results_dir: f.results_dir.clone(),
        }
    }

    fn apply_folders(&self, f: &mut Folders) {
        f.sub_base = self.sub_base.clone();
        f.data_dir = self.data_dir.clone();
        f.autobk_dir = self.autobk_dir.clone();
        f.feffit_dir = self.feffit_dir.clone();
        f.atoms_dir = self.atoms_dir.clone();
        f.results_dir = self.results_dir.clone();
    }
}

/// Widen egui's stock spacing to desktop-form density (the Qt layout metrics
/// the original XAFSView forms were designed around): egui's defaults are
/// tuned for compact dev tooling — 18 px interact rows, 1 px button padding,
/// 3 px between rows — which reads cramped next to a QFormLayout. Values are
/// pre-zoom; [`DEFAULT_UI_SCALE`] scales them with the text. Applied to every
/// theme so the light/dark toggle keeps the same metrics.
fn apply_form_density(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        let s = &mut style.spacing;
        s.item_spacing = egui::vec2(8.0, 6.0);
        s.button_padding = egui::vec2(10.0, 4.0);
        s.interact_size.y = 24.0;
        s.icon_width = 16.0;
        s.icon_spacing = 6.0;
        s.window_margin = egui::Margin::same(8);
        s.menu_margin = egui::Margin::same(8);
        // Combo popups (group / spectrum / target pickers) list every loaded
        // scan; egui's default caps the popup at 200 px, about seven rows, so a
        // 66-scan series was mostly behind a scrollbar.
        s.combo_height = 480.0;
        // Qt draws a solid scroll bar whenever a view overflows; egui's
        // floating bar is invisible until hovered, so a height-capped list
        // (the plot legend, a results table, Plot Data's group list) read as
        // complete when it was cut.
        s.scroll = egui::style::ScrollStyle::solid();
    });
}

/// Refusal message when a batch trigger fires while the single job slot is
/// taken ([`crate::jobs::JobRunner::start`] returned `false`).
const JOB_BUSY: &str = "A background job is already running — wait for it to finish.";

/// Colour of the auto-deglitch candidate markers on the main plot (orange, so
/// they read as "flagged" rather than as data).
const GLITCH_MARKER: egui::Color32 = egui::Color32::from_rgb(0xff, 0x8c, 0x00);

/// One Feffit-job target's outcome, from worker to apply: the group's index and
/// label, with `Ok((run summary, the fitted config clone))` or `Err(message)`.
type FeffitJobFit = (usize, String, Result<(String, FeffitUi), String>);

/// One AUTOBK-job target's outcome: the group's index when the job started,
/// the group as the reduction left it, and the reduction's result.
type Reduced = (usize, XasGroup, Result<(), ReduceError>);

/// `value`, the one a call or its window gives for `name`, or its refusal.
fn positive(name: &str, value: f64) -> Result<f64, String> {
    if value.is_finite() && value > 0.0 {
        Ok(value)
    } else {
        Err(format!("{name} must be a positive number, got {value}"))
    }
}

/// The setup a batch built with `import` reads its files with, or why it
/// cannot start.
fn batch_start(import: &ImportState) -> Result<BatchSetup, String> {
    import
        .batch_setup()
        .map_err(|e| format!("Batch μ(E) not started: {e}"))
}

/// The Open data window as text: the browser, then the reading format.
fn open_data_text(
    loader: &crate::open_data::OpenDataBrowser,
    import: Option<&ImportState>,
) -> String {
    let import = import.map_or_else(
        || "(no file staged — no reading format)".to_owned(),
        ImportState::summary,
    );
    format!("{}\n{import}", loader.state_text())
}

/// A `data` call checked by `check_mcp_data`: check all or none, and the
/// group moved with whether it goes up.
struct DataCall {
    check_all: Option<bool>,
    moved: Option<(usize, bool)>,
}

/// A Feffit run's groups: the one the editor adopts, how many were asked
/// for and how many had no χ(k), and each fitted group's χ(k).
struct FeffitRun {
    focused: usize,
    targets_len: usize,
    no_chi: usize,
    items: Vec<(usize, String, Vec<f64>, Vec<f64>)>,
}

/// A Feffit fit on its way to Plot Data.
struct SentFit {
    label: String,
    item: crate::plot_files::GraphItem,
    x: Vec<f64>,
    data: Vec<f64>,
    model: Vec<f64>,
    kweight: i32,
}

impl XafsViewApp {
    /// Build the app. Requires the wgpu render state (see [`main`](crate::main)).
    /// `mcp_port` starts the embedded MCP server (`--mcp [port]`).
    pub fn new(cc: &eframe::CreationContext<'_>, mcp_port: Option<u16>) -> Self {
        // Install the glyph-fallback font before anything draws, so both the egui
        // UI and rsplot axis labels can render the superscript/subscript math
        // glyphs the default font lacks (Å⁻¹, kʷ, χ²ᵣ).
        crate::fonts::install_fallback(&cc.egui_ctx);
        let (mcp_shot_tx, mcp_shot_rx) = std::sync::mpsc::channel();

        // Restore the persisted Settings choices before anything draws; first
        // run (or no storage) falls back to the defaults.
        let prefs: Option<Prefs> = cc.storage.and_then(|s| eframe::get_value(s, PREFS_KEY));
        let ui_scale = prefs.as_ref().map_or(DEFAULT_UI_SCALE, |p| p.ui_scale);
        let dark_mode = prefs.as_ref().is_none_or(|p| p.dark);
        cc.egui_ctx.set_zoom_factor(ui_scale);
        if !dark_mode {
            cc.egui_ctx.set_visuals(egui::Visuals::light());
        }
        apply_form_density(&cc.egui_ctx);

        let mut session = Session::new();
        if let Some(p) = &prefs {
            p.apply_folders(&mut session.folders);
        }

        let render_state = cc
            .wgpu_render_state
            .as_ref()
            .expect("eframe must use the wgpu renderer (NativeOptions.renderer = Wgpu)");

        let mut plot = crate::plot::Plot::new(render_state, 0);
        plot.set_graph_title("XAFSView");
        plot.set_graph_x_label("Energy (eV)");
        plot.set_graph_y_label("μ(E)", rsplot::YAxis::Left);

        // A placeholder curve so the GPU plot path is exercised before any data
        // is loaded; replaced by the active group's spectrum from Phase 1 on.
        let x: Vec<f64> = (0..400).map(|i| 8900.0 + i as f64 * 0.5).collect();
        let y: Vec<f64> = x
            .iter()
            .map(|&e| {
                // A crude arctangent edge at ~8979 eV, just for display.
                0.5 + 0.5 * ((e - 8979.0) / 8.0).tanh()
            })
            .collect();
        plot.add_curve_with_legend(&x, &y, crate::plot::BLUE, "demo edge");

        let plot_data = PlotDataWindow::new(render_state);
        let lcf = LcfWindow::new(render_state);
        let pca = PcaWindow::new(render_state);
        let xanes = XanesWindow::new(render_state);
        let mback = MbackWindow::new(render_state);
        let merge = MergeWindow::new(render_state);
        let align = AlignWindow::new(render_state);
        let difference = DifferenceWindow::new(render_state);
        let selfabs = SelfAbsWindow::new(render_state);
        let rebin = RebinWindow::new(render_state);
        let group_values = GroupValuesWindow::new(render_state);
        let peak_fit = PeakFitWindow::new(render_state);
        let insitu = InsituWindow::new(render_state);
        let periodic = PeriodicTableWindow::default();
        let ion_chamber = IonChamberWindow::default();
        let powder = PowderWindow::default();
        let plot_sites = PlotSitesWindow::new(render_state);

        let mut app = Self {
            session,
            // Open on Folders — the flow entry point where the working
            // directories are set before any data is loaded.
            tab: Tab::Folders,
            plot,
            import: None,
            reduction: ReductionUi::default(),
            show_all_groups: false,
            show_bkg: true,
            stack: 0.0,
            feffit: FeffitUi::default(),
            feffit_tab_run: TabRunFits::default(),
            feffit_show_all_fits: false,
            feffit_batch: FeffitBatch::default(),
            open_data: OpenDataBrowser::default(),
            data_window_open: false,
            data_window_reveal: false,
            data_check_anchor: None,
            feffit_batch_open: false,
            edit_xmu: EditXmuState::default(),
            wavelet: WaveletWindow::new(render_state),
            plot_data,
            lcf,
            pca,
            xanes,
            mback,
            merge,
            align,
            difference,
            selfabs,
            rebin,
            group_values,
            peak_fit,
            watcher: WatcherWindow::new(),
            data_type: DataTypeWindow::default(),
            set_e0: SetE0Window::default(),
            periodic,
            ion_chamber,
            powder,
            ke_convert: KeConvertWindow::default(),
            time_resolved: TimeResolvedWindow::default(),
            insitu,
            atoms_tab: AtomsTab::default(),
            feff_tab: FeffTab::default(),
            plot_sites,
            feff_inp: String::new(),
            sub_base_draft: None,
            clean_undo: CleanUndo::default(),
            last_refit_key: None,
            last_tab: Tab::Atoms,
            about_open: false,
            status: Default::default(),
            jobs: Default::default(),
            job_groups: Vec::new(),
            ui_scale,
            dark_mode,
            mcp: None,
            mcp_port: mcp_port.unwrap_or(mcp::DEFAULT_PORT),
            mcp_job_reply: None,
            mcp_feff_reply: None,
            mcp_shot_replies: Vec::new(),
            mcp_shot_tx,
            mcp_shot_rx,
            insitu_rebuild_after_reduce: false,
        };
        if mcp_port.is_some() {
            app.start_mcp(&cc.egui_ctx);
        }
        app
    }

    /// Start the embedded MCP server on [`mcp_port`](Self::mcp_port), reporting
    /// the endpoint (or the bind failure) on the status line.
    fn start_mcp(&mut self, ctx: &egui::Context) {
        match mcp::start(self.mcp_port, ctx.clone()) {
            Ok((server, rx)) => {
                self.status.info(format!(
                    "MCP server listening on http://127.0.0.1:{}/mcp",
                    server.port
                ));
                self.mcp = Some((server, rx));
            }
            Err(e) => self.status.error(format!(
                "MCP server failed to start on port {}: {e}",
                self.mcp_port
            )),
        }
    }

    /// Resolve parked MCP screenshot requests when the capture event arrives,
    /// then handle every queued tool request. Runs at the top of each frame.
    fn poll_mcp(&mut self, ctx: &egui::Context) {
        if !self.mcp_shot_replies.is_empty() {
            let shots: Vec<Shot> = self.mcp_shot_rx.try_iter().collect();
            for (viewport, image) in shots {
                let png = mcp::encode_png(&image);
                let (done, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.mcp_shot_replies)
                    .into_iter()
                    .partition(|s| s.viewport == viewport);
                self.mcp_shot_replies = rest;
                for s in done {
                    let _ = s.reply.send(png.clone());
                }
            }
            // A pop-up closed between the request and its capture would never
            // answer; fail the call instead.
            let (closed, live): (Vec<_>, Vec<_>) = std::mem::take(&mut self.mcp_shot_replies)
                .into_iter()
                .partition(|s| {
                    s.window.as_ref().is_some_and(|w| {
                        crate::window::open_viewport_id(ctx, w.id) != Some(s.viewport)
                    })
                });
            self.mcp_shot_replies = live;
            for s in closed {
                let name = s.window.map(|w| w.name).unwrap_or_default();
                let _ = s
                    .reply
                    .send(Err(format!("{name} closed before the capture")));
            }
            let now = std::time::Instant::now();
            let (late, live): (Vec<_>, Vec<_>) = std::mem::take(&mut self.mcp_shot_replies)
                .into_iter()
                .partition(|s| now.duration_since(s.since) > SHOT_TIMEOUT);
            self.mcp_shot_replies = live;
            for s in late {
                let _ = s
                    .reply
                    .send(Err(format!("no capture arrived within {SHOT_TIMEOUT:?}")));
            }
        }
        if let Some((_, rx)) = &self.mcp {
            let requests: Vec<mcp::McpRequest> = rx.try_iter().collect();
            for req in requests {
                self.handle_mcp_request(req, ctx);
            }
        }
        // A capture takes frames the app does not otherwise schedule: the
        // viewport is captured on the frame after the command, wgpu runs the
        // readback callback on the GPU submit after that, and the image is
        // read on the frame after the callback. Only that callback asks for a
        // repaint, and it never runs while nothing submits — an idle app
        // left the shot parked until some other input drew a frame. Keep the
        // frames coming until every parked shot is answered.
        if !self.mcp_shot_replies.is_empty() {
            ctx.request_repaint();
        }
    }

    /// Handle one MCP tool request against the live state — through the same
    /// methods the GUI buttons call, so an agent and a user produce identical
    /// sessions (including the written output files).
    fn handle_mcp_request(&mut self, req: mcp::McpRequest, ctx: &egui::Context) {
        match req {
            mcp::McpRequest::LoadData { paths, reply } => self.mcp_load_data(paths, reply),
            mcp::McpRequest::SetParams { args, reply } => {
                let _ = reply.send(self.apply_mcp_params(*args));
            }
            mcp::McpRequest::AddPath { args, reply } => {
                let _ = reply.send(self.mcp_add_path(*args));
            }
            mcp::McpRequest::SelectGroups { indices, reply } => {
                let n = self.session.groups.len();
                if let Some(&bad) = indices.iter().find(|&&i| i >= n) {
                    let _ = reply.send(Err(format!(
                        "group index {bad} out of range ({n} group(s) loaded)"
                    )));
                } else {
                    self.session.selected = indices.iter().copied().collect();
                    if let Some(&first) = indices.first() {
                        self.session.current = Some(first);
                    }
                    self.plot_data.mark_dirty();
                    self.replot_active_tab();
                    let mut sorted = indices;
                    sorted.sort_unstable();
                    let _ = reply.send(Ok(format!(
                        "checked {sorted:?}; current group = {:?}",
                        self.session.current
                    )));
                }
            }
            mcp::McpRequest::RemoveGroups { indices, reply } => {
                let n = self.session.groups.len();
                if let Some(&bad) = indices.iter().find(|&&i| i >= n) {
                    let _ = reply.send(Err(format!(
                        "group index {bad} out of range ({n} group(s) loaded)"
                    )));
                } else {
                    // Descending order so each removal leaves the smaller
                    // indices still pointing at the groups the caller named.
                    let mut sorted = indices;
                    sorted.sort_unstable();
                    sorted.dedup();
                    for &i in sorted.iter().rev() {
                        self.remove_group(i);
                    }
                    self.replot_active_tab();
                    let _ = reply.send(Ok(format!(
                        "removed {} group(s); {} remain; current group = {:?}",
                        sorted.len(),
                        self.session.groups.len(),
                        self.session.current
                    )));
                }
            }
            mcp::McpRequest::RemovePaths { indices, reply } => {
                let n = self.feffit.path_count();
                if let Some(&bad) = indices.iter().find(|&&i| i >= n) {
                    let _ = reply.send(Err(format!(
                        "path index {bad} out of range ({n} path(s) loaded)"
                    )));
                } else {
                    let mut sorted = indices;
                    sorted.sort_unstable();
                    sorted.dedup();
                    let removed: Vec<String> = sorted
                        .iter()
                        .rev()
                        .filter_map(|&i| self.feffit.remove_path(i))
                        .collect();
                    let _ = reply.send(Ok(format!(
                        "removed path(s) {:?}; {} remain",
                        removed,
                        self.feffit.path_count()
                    )));
                }
            }
            mcp::McpRequest::SetGraph { args, reply } => {
                let _ = reply.send(self.apply_mcp_graph(args));
            }
            mcp::McpRequest::SetZoom { args, reply } => {
                let _ = reply.send(self.apply_mcp_zoom(args));
            }
            mcp::McpRequest::Deglitch { nsig, apply, reply } => {
                let _ = reply.send(self.apply_mcp_deglitch(nsig, apply));
            }
            mcp::McpRequest::SetTab { tab, reply } => {
                // "Feffit_txt" stays accepted: the tab's label until the Fit
                // report rename, so existing MCP drivers keep working.
                let found = Tab::ALL
                    .into_iter()
                    .find(|t| t.label().eq_ignore_ascii_case(&tab))
                    .or_else(|| {
                        tab.eq_ignore_ascii_case("Feffit_txt")
                            .then_some(Tab::FeffitTxt)
                    });
                let _ = reply.send(match found {
                    Some(t) => {
                        self.tab = t;
                        Ok(format!("tab = {:?}", t.label()))
                    }
                    None => {
                        let labels: Vec<&str> = Tab::ALL.iter().map(|t| t.label()).collect();
                        Err(format!("unknown tab {tab:?}; one of {labels:?}"))
                    }
                });
            }
            mcp::McpRequest::RunAutobk { reply } => {
                if self.jobs.busy() {
                    let _ = reply.send(Err(JOB_BUSY.to_owned()));
                } else if self.run_reduction() {
                    // Started: park the reply for finish_reduction (or the
                    // job-failure path in the frame hook).
                    self.mcp_job_reply = Some(reply);
                } else {
                    // Refused synchronously; the status line carries the reason.
                    let _ = reply.send(Err(self.status.line().to_owned()));
                }
            }
            mcp::McpRequest::RunFit { mode, reply } => {
                if self.jobs.busy() {
                    let _ = reply.send(Err(JOB_BUSY.to_owned()));
                } else {
                    let call = mode
                        .as_deref()
                        .map(Self::parse_fit_mode)
                        .transpose()
                        .and_then(|m| Ok((m, self.feffit_run()?)));
                    match call {
                        Err(e) => {
                            let _ = reply.send(Err(e));
                        }
                        Ok((m, run)) => {
                            if let Some(m) = m {
                                self.feffit.set_fit_mode(m);
                            }
                            self.start_feffit(run);
                            if self.jobs.busy() {
                                // Started: park the reply for finish_feffit (or
                                // the job-failure path in the frame hook).
                                self.mcp_job_reply = Some(reply);
                            } else {
                                // The job did not start; the status line
                                // carries why.
                                let _ = reply.send(Err(self.status.line().to_owned()));
                            }
                        }
                    }
                }
            }
            mcp::McpRequest::GetResults { reply } => {
                let _ = reply.send(Ok(self.mcp_results_text()));
            }
            mcp::McpRequest::InsituMap { args, reply } => {
                let _ = reply.send(self.insitu.apply_mcp(&self.session.groups, &args));
            }
            mcp::McpRequest::Graph { args, reply } => {
                let r = self.apply_mcp_gesture(&args);
                // The owner consumes the gesture's effect on its next frame.
                ctx.request_repaint();
                let _ = reply.send(r);
            }
            mcp::McpRequest::Folders { args, reply } => {
                let _ = reply.send(self.apply_mcp_folders(*args));
            }
            mcp::McpRequest::Data { args, reply } => {
                let _ = reply.send(self.apply_mcp_data(&args));
            }
            mcp::McpRequest::OpenData { args, reply } => self.apply_mcp_open_data(*args, reply),
            mcp::McpRequest::Log { args, reply } => {
                if args.clear == Some(true) {
                    self.status.clear();
                }
                let _ = reply.send(Ok(self.status.text(args.last)));
            }
            mcp::McpRequest::PeriodicTable { element, reply } => {
                let _ = reply.send(self.periodic.apply_mcp(element.as_deref()));
            }
            mcp::McpRequest::IonChamber { args, reply } => {
                let _ = reply.send(self.ion_chamber.apply_mcp(&args));
            }
            mcp::McpRequest::Powder { args, reply } => {
                let _ = reply.send(self.powder.apply_mcp(&args));
            }
            mcp::McpRequest::KeConvert { args, reply } => {
                let group_e0 = self.session.current_group().and_then(|g| g.e0);
                let _ = reply.send(self.ke_convert.apply_mcp(&args, group_e0));
            }
            mcp::McpRequest::TimeResolved { args, reply } => {
                let _ = reply.send(self.time_resolved.apply_mcp(&args));
            }
            mcp::McpRequest::PlotSites { args, reply } => {
                let files = self.feff_tab.last_path_files();
                let _ = reply.send(self.plot_sites.apply_mcp(&self.feff_inp, &files, &args));
            }
            mcp::McpRequest::FeffitBatch { args, reply } => {
                self.apply_mcp_feffit_batch(args, reply)
            }
            mcp::McpRequest::About { reply } => {
                let _ = reply.send(Ok(about_text()));
            }
            mcp::McpRequest::Theory { args, reply } => {
                let _ = reply.send(self.apply_mcp_theory(&args));
            }
            mcp::McpRequest::Athena { args, reply } => {
                let path = args.path.to_path_buf();
                match args.action.as_str() {
                    "open" if self.jobs.busy() => {
                        let _ = reply.send(Err(JOB_BUSY.to_owned()));
                    }
                    "open" => {
                        if self.load_athena(path) {
                            self.mcp_job_reply = Some(reply);
                        } else {
                            let _ = reply.send(Err(self.status.line().to_owned()));
                        }
                    }
                    "save" => {
                        let _ = reply.send(self.save_athena(&path));
                    }
                    other => {
                        let _ =
                            reply.send(Err(format!("unknown action {other:?}; one of open, save")));
                    }
                }
            }
            mcp::McpRequest::RunMultiAutobk { reply } => {
                if self.jobs.busy() {
                    let _ = reply.send(Err(JOB_BUSY.to_owned()));
                } else if self.run_multi_autobk() {
                    // Started: finish_multi_autobk answers with the summary.
                    self.mcp_job_reply = Some(reply);
                } else {
                    let _ = reply.send(Err(self.status.line().to_owned()));
                }
            }
            mcp::McpRequest::FeffitFile { args, reply } => {
                let _ = reply.send(self.apply_mcp_feffit_file(&args));
            }
            mcp::McpRequest::SetPath { args, reply } => {
                let _ = reply.send(self.feffit.apply_mcp_path(&args));
            }
            mcp::McpRequest::OpenWindow { name, reply } => {
                let _ = reply.send(self.mcp_window(&name, true, ctx));
            }
            mcp::McpRequest::CloseWindow { name, reply } => {
                let _ = reply.send(self.mcp_window(&name, false, ctx));
            }
            mcp::McpRequest::SetTheme { dark, reply } => {
                self.set_theme(ctx, dark);
                let _ = reply.send(Ok(format!(
                    "theme = {}",
                    if dark { "dark" } else { "light" }
                )));
            }
            mcp::McpRequest::PlotData { args, reply } => {
                let _ = reply.send(self.apply_mcp_plot_data(ctx, *args));
            }
            mcp::McpRequest::FeffitGraph { args, reply } => {
                let _ = reply.send(self.apply_mcp_feffit_graph(&args));
            }
            mcp::McpRequest::Xanes { args, reply } => {
                let _ = reply.send(self.xanes.apply_mcp(&self.session.groups, &args));
            }
            mcp::McpRequest::Mback { args, reply } => {
                let _ = reply.send(self.mback.apply_mcp(&self.session.groups, &args));
            }
            mcp::McpRequest::Lcf { args, reply } => {
                let checked = self.session.checked();
                let _ = reply.send(self.lcf.apply_mcp(&self.session.groups, &checked, &args));
            }
            mcp::McpRequest::Merge { args, reply } => {
                let fallback = self.reduction.reduce_params();
                let r = self.merge.apply_mcp(&self.session.groups, &fallback, &args);
                let _ = reply.send(self.apply_group_tool(r));
            }
            mcp::McpRequest::Align { args, reply } => {
                let fallback = self.reduction.reduce_params();
                let r = self.align.apply_mcp(&self.session.groups, &fallback, &args);
                let _ = reply.send(self.apply_group_tool(r));
            }
            mcp::McpRequest::Difference { args, reply } => {
                let fallback = self.reduction.reduce_params();
                let r = self
                    .difference
                    .apply_mcp(&self.session.groups, &fallback, &args);
                let _ = reply.send(self.apply_group_tool(r));
            }
            mcp::McpRequest::SelfAbs { args, reply } => {
                let fallback = self.reduction.reduce_params();
                let r = self
                    .selfabs
                    .apply_mcp(&self.session.groups, &fallback, &args);
                let _ = reply.send(self.apply_group_tool(r));
            }
            mcp::McpRequest::Rebin { args, reply } => {
                let fallback = self.reduction.reduce_params();
                let r = self.rebin.apply_mcp(&self.session.groups, &fallback, &args);
                let _ = reply.send(self.apply_group_tool(r));
            }
            mcp::McpRequest::GroupValues { args, reply } => {
                let checked = self.session.checked();
                let r = self
                    .group_values
                    .apply_mcp(&self.session.groups, &checked, &args);
                let _ = reply.send(r);
            }
            mcp::McpRequest::PeakFit { args, reply } => {
                let _ = reply.send(self.peak_fit.apply_mcp(&self.session.groups, &args));
            }
            mcp::McpRequest::Watcher { args, reply } => {
                let r = self
                    .watcher
                    .apply_mcp(&self.session.groups, self.import.as_ref(), &args);
                let _ = reply.send(r);
            }
            mcp::McpRequest::DataType { args, reply } => {
                let fallback = self.reduction.reduce_params();
                let checked = self.session.checked();
                let r = self.data_type.apply_mcp(
                    &self.session.groups,
                    self.session.current,
                    &checked,
                    &fallback,
                    &args,
                );
                let _ = reply.send(self.apply_group_tool(r));
            }
            mcp::McpRequest::SetE0 { args, reply } => {
                let fallback = self.reduction.reduce_params();
                let checked = self.session.checked();
                let r = self.set_e0.apply_mcp(
                    &self.session.groups,
                    self.session.current,
                    &checked,
                    &fallback,
                    &args,
                );
                let _ = reply.send(self.apply_group_tool(r));
            }
            mcp::McpRequest::Pca { args, reply } => {
                let _ = reply.send(self.pca.apply_mcp(&self.session.groups, &args));
            }
            mcp::McpRequest::Wavelet { args, reply } => {
                let r = self.wavelet.check_mcp(&args).and_then(|p| {
                    self.wavelet_chi()?;
                    self.wavelet.apply_mcp(p);
                    self.run_wavelet()
                });
                let _ = reply.send(r);
            }
            mcp::McpRequest::EditMu { args, reply } => {
                let _ = reply.send(self.apply_mcp_edit_mu(&args));
            }
            mcp::McpRequest::BuildFeffInp { args, reply } => {
                let built = self.atoms_tab.apply_mcp(&args, &mut self.feff_inp);
                if built.is_ok() {
                    // The Atoms tab hands off to the Feff tab on a build.
                    self.tab = Tab::Feff;
                }
                let _ = reply.send(built);
            }
            mcp::McpRequest::RunFeff { backend, reply } => {
                if self.mcp_feff_reply.is_some() {
                    let _ = reply.send(Err("FEFF is already running.".to_owned()));
                } else {
                    match self.feff_tab.mcp_start(
                        backend.as_deref(),
                        &self.feff_inp,
                        self.session.folders.atoms_dir.as_deref(),
                    ) {
                        Ok(()) => {
                            self.tab = Tab::Feff;
                            self.mcp_feff_reply = Some(reply);
                        }
                        Err(e) => {
                            let _ = reply.send(Err(e));
                        }
                    }
                }
            }
            mcp::McpRequest::Screenshot { window, reply } => {
                match self.mcp_shot_target(window, ctx) {
                    Ok((viewport, window)) => {
                        let (tx, repaint) = (self.mcp_shot_tx.clone(), ctx.clone());
                        ctx.send_viewport_cmd_to(
                            viewport,
                            egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(
                                move |image| {
                                    let _ = tx.send((viewport, image));
                                    repaint.request_repaint();
                                },
                            )),
                        );
                        self.mcp_shot_replies.push(PendingShot {
                            viewport,
                            window,
                            reply,
                            since: std::time::Instant::now(),
                        });
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e));
                    }
                }
            }
        }
    }

    /// MCP `load_data`: already-loaded files are skipped, like the Open-data
    /// window skips them; one file left goes through the single-file open
    /// (columns taken from its header, [`build_xmu`] builds + adds the group),
    /// several through the GUI's staged batch ([`build_xmu_with`]) on the job
    /// slot, with the reply parked for [`finish_build_xmu`]. The columns are
    /// this load's: those chosen in Open data, which the watcher reads with,
    /// stay.
    ///
    /// [`build_xmu`]: Self::build_xmu
    /// [`build_xmu_with`]: Self::build_xmu_with
    /// [`finish_build_xmu`]: Self::finish_build_xmu
    fn mcp_load_data(&mut self, paths: Vec<std::path::PathBuf>, reply: mcp::TextReply) {
        let mut seen = self.loaded_files();
        let to_build: Vec<std::path::PathBuf> = paths
            .iter()
            .filter(|p| seen.insert((*p).clone()))
            .cloned()
            .collect();
        if to_build.is_empty() {
            let _ = reply.send(Ok(format!("all {} file(s) already loaded", paths.len())));
            return;
        }
        if let [path] = to_build.as_slice() {
            match ColumnFile::from_path(path) {
                Ok(cf) => {
                    self.set_data_dir_from(path);
                    let built = self.build_xmu(&ImportState::new(cf));
                    let line = self.status.line().to_owned();
                    let _ = reply.send(if built { Ok(line) } else { Err(line) });
                }
                Err(e) => {
                    let _ = reply.send(Err(format!("Open failed: {e}")));
                }
            }
            return;
        }
        if self.jobs.busy() {
            let _ = reply.send(Err(JOB_BUSY.to_owned()));
            return;
        }
        match ColumnFile::from_path(&to_build[0]) {
            Ok(cf) => {
                self.set_data_dir_from(&to_build[0]);
                match batch_start(&ImportState::new(cf)) {
                    Ok(setup) => self.build_xmu_with(to_build, setup),
                    Err(e) => self.status.error(e),
                }
                if self.jobs.busy() {
                    self.mcp_job_reply = Some(reply);
                } else {
                    let _ = reply.send(Err(self.status.line().to_owned()));
                }
            }
            Err(e) => {
                let _ = reply.send(Err(format!("Open failed (first file): {e}")));
            }
        }
    }

    /// MCP `add_path`: load the Feff path file and add it to the Feffit model
    /// with the given wiring overrides.
    fn mcp_add_path(&mut self, args: mcp::AddPathArgs) -> Result<String, String> {
        let path = args.path.to_path_buf();
        let fp = feffit::feffdat::FeffPath::from_path(&path)
            .map_err(|e| format!("Path load failed: {e}"))?;
        let label = args.label.unwrap_or_else(|| {
            path.file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "path".to_owned())
        });
        let (reff, nleg, degen) = (fp.feffdat.reff, fp.feffdat.nleg, fp.feffdat.degen);
        let wiring = crate::feffit_ui::PathWiring {
            degen: args.degen,
            e0: args.e0,
            ei: args.ei,
            deltar: args.deltar,
            s02: args.s02,
            n: args.n,
            sigma2: args.sigma2,
            third: args.third,
            fourth: args.fourth,
        };
        self.feffit.add_path_wired(label.clone(), fp, wiring);
        self.status.info(format!("Added Feff path {label}."));
        Ok(format!(
            "added path \"{label}\": reff = {reff:.4} Å, nleg = {nleg}, degen = {degen}"
        ))
    }

    /// The viewport an MCP `screenshot` captures: the main window (no name or
    /// "main"), or the named pop-up while it is open and has been drawn — a
    /// window opened by the previous call has been; one opened this frame has
    /// not. A pop-up comes with its detached id and name.
    fn mcp_shot_target(
        &mut self,
        window: Option<String>,
        ctx: &egui::Context,
    ) -> Result<(egui::ViewportId, Option<ShotWindow>), String> {
        let name = window
            .map(|w| w.to_ascii_lowercase())
            .filter(|w| w != "main");
        let Some(name) = name else {
            return Ok((egui::ViewportId::ROOT, None));
        };
        let (flag, id) = self.mcp_window_slot(&name)?;
        if !*flag {
            return Err(format!("{name} is closed — open_window first"));
        }
        match crate::window::open_viewport_id(ctx, id) {
            Some(viewport) => Ok((viewport, Some(ShotWindow { id, name }))),
            None => Err(format!(
                "{name} has not been drawn yet — call screenshot again"
            )),
        }
    }

    /// The open flag and detached-window id behind an MCP window name
    /// (lower-case). `open_data`'s *open* path goes through
    /// [`Self::open_new_file`] instead, which seeds the loader.
    fn mcp_window_slot(&mut self, name: &str) -> Result<(&mut bool, &'static str), String> {
        Ok(match name {
            "open_data" => (&mut self.open_data.open, Self::OPEN_DATA_WINDOW),
            "data" => (&mut self.data_window_open, "data_manager"),
            "log" => (&mut self.status.open, "status_log"),
            "plot_data" => (&mut self.plot_data.open, "plot_data"),
            "edit_mu" => (&mut self.edit_xmu.open, "edit_xmu"),
            "periodic_table" => (&mut self.periodic.open, "periodic_table"),
            "ion_chamber" => (&mut self.ion_chamber.open, "ion_chamber"),
            "powder" => (&mut self.powder.open, "powder"),
            "xanes" => (&mut self.xanes.open, "xanes"),
            "mback" => (&mut self.mback.open, "mback"),
            "wavelet" => (&mut self.wavelet.open, "wavelet"),
            "ke_convert" => (&mut self.ke_convert.open, "ke_convert"),
            "lcf" => (&mut self.lcf.open, "lcf"),
            "pca" => (&mut self.pca.open, "pca"),
            "merge" => (&mut self.merge.open, "merge"),
            "align" => (&mut self.align.open, "align"),
            "difference" => (&mut self.difference.open, "difference"),
            "self_absorption" => (&mut self.selfabs.open, "selfabs"),
            "rebin" => (&mut self.rebin.open, "rebin"),
            "peak_fit" => (&mut self.peak_fit.open, "peak_fit"),
            "watcher" => (&mut self.watcher.open, "watcher"),
            "group_values" => (&mut self.group_values.open, "group_values"),
            "data_type" => (&mut self.data_type.open, "data_type"),
            "set_e0" => (&mut self.set_e0.open, "set_e0"),
            "time_resolved" => (&mut self.time_resolved.open, "time_resolved"),
            "insitu_map" => (&mut self.insitu.open, "insitu"),
            "plot_sites" => (&mut self.plot_sites.open, "plot_sites"),
            "feffit_batch" => (&mut self.feffit_batch_open, "feffit_batch"),
            "about" => (&mut self.about_open, "about"),
            _ => {
                return Err(format!(
                    "unknown window {name:?}; one of {:?}",
                    mcp::WINDOW_NAMES
                ));
            }
        })
    }

    /// MCP `open_window` / `close_window`: flip the open flag the menu item or
    /// button flips — through the entry point that seeds the window where one
    /// exists ("open_data") — and raise a window that is already open, since
    /// setting a set flag changes nothing on screen.
    fn mcp_window(
        &mut self,
        name: &str,
        open: bool,
        ctx: &egui::Context,
    ) -> Result<String, String> {
        let name = name.to_ascii_lowercase();
        if name == "open_data" {
            if open {
                // Seeds the staging pane and raises an open loader itself.
                self.open_new_file(ctx);
            } else {
                self.open_data.open = false;
            }
            return Ok(format!(
                "{name}: {}",
                if open { "opened" } else { "closed" }
            ));
        }
        let (flag, id) = self.mcp_window_slot(&name)?;
        let was_open = *flag;
        *flag = open;
        let outcome = match (open, was_open) {
            (true, true) => {
                crate::window::focus(ctx, id);
                "raised"
            }
            (true, false) => "opened",
            (false, true) => "closed",
            (false, false) => "already closed",
        };
        Ok(format!("{name}: {outcome}"))
    }

    /// Switch the whole egui UI between the dark and light visuals — the
    /// Settings toggle and MCP `set_theme`. Every plot canvas follows the
    /// theme through [`crate::plot::show`].
    fn set_theme(&mut self, ctx: &egui::Context, dark: bool) {
        ctx.set_visuals(if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        });
        self.dark_mode = dark;
    }

    /// MCP `plot_data`: "send_fit" is the Feffit tab's Send to Plot Data (it
    /// needs the fit, so it lives here); everything else is the window's own
    /// ([`PlotDataWindow::apply_mcp`]).
    fn apply_mcp_plot_data(
        &mut self,
        ctx: &egui::Context,
        mut args: mcp::PlotDataArgs,
    ) -> Result<String, String> {
        let send = args
            .action
            .as_deref()
            .is_some_and(|a| a.eq_ignore_ascii_case("send_fit"));
        if send {
            args.action = None;
        }
        let sent = send.then(|| self.feffit_fit_overlay()).transpose()?;
        let call = self
            .plot_data
            .check_mcp(&args, &self.session.groups, sent.is_some())?;
        let mut done = Vec::new();
        if let Some(fit) = sent {
            done.push(self.send_to_plot_data(fit));
        }
        done.push(self.plot_data.apply_mcp(ctx, call, &self.session.groups)?);
        Ok(done.join("; "))
    }

    /// MCP `feffit_graph`: the Feffit tab's space / component selectors, then
    /// the replot their clicks trigger.
    fn apply_mcp_feffit_graph(&mut self, args: &mcp::FeffitGraphArgs) -> Result<String, String> {
        use crate::feffit_ui::{PlotPart, PlotSpace};
        let space = match args.space.to_ascii_lowercase().as_str() {
            "k" => PlotSpace::K,
            "r" => PlotSpace::R,
            "q" => PlotSpace::Q,
            "kq" | "k+q" => PlotSpace::KQ,
            other => return Err(format!("unknown space {other:?}; one of k, r, q, kq")),
        };
        let part = match args.part.as_deref().map(str::to_ascii_lowercase) {
            None => None,
            Some(p) => Some(match p.as_str() {
                "re" => PlotPart::Re,
                "im" => PlotPart::Im,
                "mag" | "am" => PlotPart::Mag,
                "pha" | "ph" => PlotPart::Pha,
                other => {
                    return Err(format!(
                        "unknown component {other:?}; one of re, im, mag, pha"
                    ));
                }
            }),
        };
        self.feffit.set_plot_selection(space, part);
        if let Some(show) = args.show_range {
            self.feffit.show_range = show;
        }
        self.replot_feffit();
        let (space, part) = self.feffit.plot_selection();
        let (xlabel, ylabel) = crate::feffit_ui::space_labels(space, part);
        Ok(format!(
            "feffit graph: {ylabel} vs {xlabel}; show k/R range = {}",
            self.feffit.show_range
        ))
    }

    /// MCP `graph`: a pointer gesture on the named window's graph, made through
    /// the code the pointer path runs ([`crate::plot::gesture`]); the owner
    /// consumes its effect (pick, band, legend click) on its next frame exactly
    /// as after a real gesture.
    fn apply_mcp_gesture(&mut self, a: &mcp::GraphArgs) -> Result<String, String> {
        use crate::plot::Gesture;
        let need = |v: Option<f64>, name: &str| {
            v.ok_or_else(|| format!("graph {:?} needs `{name}`", a.action))
        };
        let g = match a.action.to_ascii_lowercase().as_str() {
            "view" => Gesture::View,
            "zoom_in" => Gesture::ZoomIn,
            "zoom_out" => Gesture::ZoomOut,
            "zoom_back" => Gesture::ZoomBack,
            "reset" => Gesture::Reset,
            "zoom_box" => Gesture::ZoomBox {
                x0: need(a.x, "x")?,
                y0: need(a.y, "y")?,
                x1: need(a.x2, "x2")?,
                y1: need(a.y2, "y2")?,
            },
            "pan" => {
                if a.dx.is_none() && a.dy.is_none() {
                    return Err("graph \"pan\" needs `dx` and/or `dy`".to_owned());
                }
                Gesture::Pan {
                    dx: a.dx.unwrap_or(0.0),
                    dy: a.dy.unwrap_or(0.0),
                }
            }
            "click" => Gesture::Click {
                x: need(a.x, "x")?,
                y: need(a.y, "y")?,
            },
            "drag_window" => Gesture::DragWindow {
                min: need(a.min, "min")?,
                max: need(a.max, "max")?,
            },
            "legend_click" => Gesture::LegendClick {
                label: a
                    .label
                    .clone()
                    .ok_or("graph \"legend_click\" needs `label`")?,
            },
            other => {
                return Err(format!(
                    "unknown graph action {other:?} (view, zoom_in, zoom_out, zoom_box, pan, zoom_back, reset, click, drag_window, legend_click)"
                ));
            }
        };
        let plot = match a.window.as_deref().unwrap_or("main") {
            "main" => &mut self.plot,
            "plot_data" => self.plot_data.plot_mut(),
            "xanes" => self.xanes.plot_mut(),
            "mback" => self.mback.plot_mut(),
            "lcf" => self.lcf.plot_mut(),
            "pca" => self.pca.plot_mut(),
            "merge" => self.merge.plot_mut(),
            "align" => self.align.plot_mut(),
            "difference" => self.difference.plot_mut(),
            "self_absorption" => self.selfabs.plot_mut(),
            "rebin" => self.rebin.plot_mut(),
            "peak_fit" => self.peak_fit.plot_mut(),
            "group_values" => self.group_values.plot_mut(),
            "insitu_map" => self.insitu.plot_mut(),
            other => {
                return Err(format!(
                    "no 1-D graph in window {other:?}; graphs: main, plot_data, xanes, mback, lcf, pca, merge, align, difference, self_absorption, rebin, peak_fit, group_values, insitu_map (wavelet shows an image, plot_sites a 3-D scene; edit_mu, time_resolved and the calculators are forms)"
                ));
            }
        };
        crate::plot::gesture(plot, g)
    }

    /// MCP `folders`: the Folders tab — the Sub base pick (an existing folder,
    /// as the typed-path rule requires) through [`apply_sub_base`], then the
    /// per-folder overrides ("" clears, as emptying a field does); returns the
    /// six rows.
    ///
    /// [`apply_sub_base`]: Self::apply_sub_base
    fn apply_mcp_folders(&mut self, a: mcp::FoldersArgs) -> Result<String, String> {
        if let Some(root) = &a.sub_base {
            let p = root.to_path_buf();
            if !p.is_dir() {
                return Err(format!(
                    "sub_base {} is not an existing folder",
                    p.display()
                ));
            }
            self.apply_sub_base(p)?;
        }
        let f = &mut self.session.folders;
        for (arg, slot) in [
            (a.data, &mut f.data_dir),
            (a.autobk, &mut f.autobk_dir),
            (a.feffit, &mut f.feffit_dir),
            (a.atoms, &mut f.atoms_dir),
            (a.results, &mut f.results_dir),
        ] {
            if let Some(p) = arg {
                *slot = (!p.as_os_str().is_empty()).then(|| p.to_path_buf());
            }
        }
        Ok(self.folders_text())
    }

    /// The Folders tab's six rows as text, with the tab's "folder does not
    /// exist yet" note.
    fn folders_text(&self) -> String {
        let f = &self.session.folders;
        [
            ("sub base", &f.sub_base),
            ("data", &f.data_dir),
            ("autobk", &f.autobk_dir),
            ("feffit", &f.feffit_dir),
            ("atoms", &f.atoms_dir),
            ("results", &f.results_dir),
        ]
        .iter()
        .map(|(name, dir)| match dir {
            Some(d) if d.is_dir() => format!("{name}: {}", d.display()),
            Some(d) => format!("{name}: {} (folder does not exist yet)", d.display()),
            None => format!("{name}: (not set)"),
        })
        .collect::<Vec<_>>()
        .join("\n")
    }

    /// MCP `data`: the Data window's row click (current), All / None, Move
    /// current up / down and Clear all — the session calls the window makes,
    /// with its bookkeeping (check anchor, Plot Data traces, replot); returns
    /// the group list.
    fn apply_mcp_data(&mut self, a: &mcp::DataArgs) -> Result<String, String> {
        let DataCall { check_all, moved } = self.check_mcp_data(a)?;
        let mut changed = false;
        if let Some(i) = a.current {
            self.session.current = Some(i);
            changed = true;
        }
        if let Some(all) = check_all {
            if all {
                self.session.select_all();
            } else {
                self.session.clear_selected();
            }
            changed = true;
        }
        if let Some((c, up)) = moved {
            self.move_group(c, up);
            self.data_window_reveal = true;
            changed = true;
        }
        if a.clear_all == Some(true) {
            self.clear_groups();
            changed = true;
        }
        if changed {
            self.replot_active_tab();
        }
        Ok(self.data_text())
    }

    /// Every argument of a `data` call checked, the session left as it is:
    /// check all or none, and the group moved and which way.
    fn check_mcp_data(&self, a: &mcp::DataArgs) -> Result<DataCall, String> {
        let n = self.session.groups.len();
        if let Some(i) = a.current.filter(|&i| i >= n) {
            return Err(format!(
                "group index {i} out of range ({n} group(s) loaded)"
            ));
        }
        let check_all = match a.check.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None => None,
            Some("all") => Some(true),
            Some("none") => Some(false),
            Some(other) => return Err(format!("unknown check {other:?}; all or none")),
        };
        let move_up = match a
            .move_current
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            None => None,
            Some("up") => Some(true),
            Some("down") => Some(false),
            Some(other) => return Err(format!("unknown move_current {other:?}; up or down")),
        };
        let moved = match move_up {
            None => None,
            Some(up) => {
                let Some(c) = a.current.or(self.session.current) else {
                    return Err("no current group to move".to_owned());
                };
                if (up && c == 0) || (!up && c + 1 >= n) {
                    return Err(format!(
                        "group {c} is already at the {}",
                        if up { "top" } else { "bottom" }
                    ));
                }
                Some((c, up))
            }
        };
        Ok(DataCall { check_all, moved })
    }

    /// The Data window's list as text: the check count, the current group,
    /// then one `>`-marked / `[x]`-checked row per group.
    fn data_text(&self) -> String {
        let n = self.session.groups.len();
        let mut s = format!(
            "{} of {n} checked for Run; current = {}",
            self.session.selected.len(),
            self.session
                .current
                .map_or_else(|| "none".to_owned(), |c| c.to_string())
        );
        for (i, g) in self.session.groups.iter().enumerate() {
            s.push_str(&format!(
                "\n{}{i:>3} [{}] {}",
                if self.session.current == Some(i) {
                    ">"
                } else {
                    " "
                },
                if self.session.is_selected(i) {
                    "x"
                } else {
                    " "
                },
                g.label
            ));
        }
        s
    }

    /// MCP `open_data`: the loader (opened through its own entry point, which
    /// seeds the staged pane with the loaded files), its browser half
    /// ([`OpenDataBrowser::apply_mcp`]), the reading-format chooser on the
    /// representative ([`ImportState::apply_mcp`]), then Autobk Start — the
    /// batch μ(E) job, whose summary answers the parked reply.
    fn apply_mcp_open_data(&mut self, a: mcp::OpenDataArgs, reply: mcp::TextReply) {
        let checked = self.check_open_data(&a).and_then(|(loader, import)| {
            if a.start == Some(true) {
                if !loader.has_staged() {
                    return Err(format!(
                        "nothing staged — stage raw scan files first\n{}",
                        open_data_text(&loader, import.as_ref())
                    ));
                }
                if self.jobs.busy() {
                    return Err(JOB_BUSY.to_owned());
                }
                if let Some(i) = &import {
                    batch_start(i)?;
                }
            }
            Ok((loader, import))
        });
        let (loader, import) = match checked {
            Ok(c) => c,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        self.open_data = loader;
        self.import = import;
        let state = open_data_text(&self.open_data, self.import.as_ref());
        if a.start != Some(true) {
            let _ = reply.send(Ok(state));
            return;
        }
        match self.open_data_start() {
            Ok(0) => {
                let _ = reply.send(Ok(format!(
                    "Autobk Start: every staged file is already loaded, nothing to build.\n{state}"
                )));
            }
            Ok(_) if self.jobs.busy() => self.mcp_job_reply = Some(reply),
            Ok(_) => {
                let _ = reply.send(Err(self.status.line().to_owned()));
            }
            Err(e) => {
                let _ = reply.send(Err(e));
            }
        }
    }

    /// Every argument of an `open_data` call checked, the window left as it
    /// is: the loader and the reading format the call makes, worked on
    /// copies — opened through the loader's own entry point (which seeds the
    /// staged pane with the loaded files), its browser half
    /// ([`OpenDataBrowser::apply_mcp`]), then the reading-format chooser on
    /// the representative ([`ImportState::apply_mcp`]).
    fn check_open_data(
        &self,
        a: &mcp::OpenDataArgs,
    ) -> Result<(crate::open_data::OpenDataBrowser, Option<ImportState>), String> {
        let mut loader = self.open_data.clone();
        let mut import = self.import.clone();
        if !loader.open {
            import = None;
            loader.open_on(self.session.folders.data_dir.clone(), self.loaded_paths());
        }
        let none = Vec::new();
        loader.apply_mcp(
            a.dir.as_deref().map(std::path::Path::to_path_buf),
            a.stage.as_ref().unwrap_or(&none),
            a.unstage.as_ref().unwrap_or(&none),
            a.clear == Some(true),
        )?;
        let rep = loader.representative().cloned();
        if rep != import.as_ref().and_then(|i| i.file.path.clone()) {
            import = match rep {
                Some(path) => Some(ImportState::new(
                    ColumnFile::from_path(&path).map_err(|e| format!("Open failed: {e}"))?,
                )),
                None => None,
            };
        }
        let wants_columns = a.mode.is_some()
            || a.energy.is_some()
            || a.i0.is_some()
            || a.it.is_some()
            || a.iref.is_some()
            || a.mu.is_some()
            || a.channels.is_some()
            || a.header_lines.is_some()
            || a.number_outputs.is_some()
            || a.clamp_monitors.is_some();
        match import.as_mut() {
            Some(imp) if wants_columns => imp.apply_mcp(a)?,
            None if wants_columns => {
                return Err("stage a raw scan file first to set its columns".to_owned());
            }
            _ => {}
        }
        Ok((loader, import))
    }

    /// MCP `feffit_batch`: the window's settings and button
    /// ([`FeffitBatch::apply_mcp`]), then the app-owned half of the button —
    /// Run all on the job slot (the reply is parked for its summary) or the
    /// disk writes, whose outcome prefixes the results table.
    fn apply_mcp_feffit_batch(&mut self, a: mcp::FeffitBatchArgs, reply: mcp::TextReply) {
        let call = self
            .feffit_batch
            .check_mcp(&self.session.groups, &self.session.selected, &a)
            .and_then(|call| {
                if call.runs_all() && self.jobs.busy() {
                    Err(JOB_BUSY.to_owned())
                } else {
                    Ok(call)
                }
            });
        let call = match call {
            Ok(call) => call,
            Err(e) => {
                let _ = reply.send(Err(e));
                return;
            }
        };
        self.feffit_batch_open = true;
        let (action, text) =
            self.feffit_batch
                .apply_mcp(&self.session.groups, &self.session.selected, call);
        let outcome = match action {
            None => Ok(text),
            Some(BatchAction::RunAll) => {
                if self.start_feffit_batch() {
                    self.mcp_job_reply = Some(reply);
                    return;
                } else {
                    Err(self.status.line().to_owned())
                }
            }
            Some(BatchAction::SaveItems(files)) => self
                .write_saved_items(files)
                .map(|m| format!("{m}\n{text}")),
            Some(BatchAction::SaveFeffitOutputs(files)) => self
                .write_feffit_output_files(files)
                .map(|m| format!("{m}\n{text}")),
        };
        let _ = reply.send(outcome);
    }

    /// MCP `theory`: the Autobk Data box's Theory row — the ✕ (clear), then
    /// Load… with an explicit path; returns the loaded standard.
    fn apply_mcp_theory(&mut self, a: &mcp::TheoryArgs) -> Result<String, String> {
        // A load replaces the standard, so one that fails leaves it as it was.
        if let Some(p) = &a.path {
            self.load_theory(p.to_path_buf())?;
        } else if a.clear == Some(true) {
            self.reduction.theory = None;
        }
        Ok(match &self.reduction.theory {
            Some(t) => format!("theory: {} ({} points)", t.name, t.k.len()),
            None => "theory: none".to_owned(),
        })
    }

    /// MCP `feffit_file`: the Feffit tab's Save result / Load result / Load inp
    /// with an explicit path instead of the dialog.
    fn apply_mcp_feffit_file(&mut self, a: &mcp::FeffitFileArgs) -> Result<String, String> {
        let path = a.path.to_path_buf();
        match a.action.to_ascii_lowercase().as_str() {
            "save_result" => self.save_feffit_result_to(&path),
            "load_result" => self.load_feffit_result_from(&path),
            "load_inp" => self.load_feffit_inp_from(&path),
            other => Err(format!(
                "unknown action {other:?}; one of save_result, load_result, load_inp"
            )),
        }
    }

    /// Put an action's outcome on the status line: `Ok` as info, `Err` as an
    /// error. For the actions a button and an MCP tool share, so both report
    /// the same way.
    fn report_outcome(&mut self, outcome: &Result<String, String>) {
        match outcome {
            Ok(m) => self.status.info(m.clone()),
            Err(e) => self.status.error(e.clone()),
        }
    }

    /// The glitch threshold an MCP call gives, else the Edit μ(E) window's.
    fn nsig(&self, given: Option<f64>) -> Result<f64, String> {
        positive("nsig", given.unwrap_or(self.edit_xmu.auto_nsig))
    }

    /// MCP `edit_mu`: the named Edit μ(E) button as its [`CleanAction`], through
    /// the same dispatch as the window.
    fn apply_mcp_edit_mu(&mut self, a: &mcp::EditMuArgs) -> Result<String, String> {
        use feffit::xasdata::{RangeSide, SmoothForm};
        let need = |v: Option<f64>, name: &str| {
            v.ok_or_else(|| format!("edit_mu {:?} needs `{name}`", a.action))
        };
        let action = match a.action.to_ascii_lowercase().as_str() {
            "find" => CleanAction::AutoFind(self.nsig(a.nsig)?),
            "remove_auto" => CleanAction::AutoDeglitch(self.nsig(a.nsig)?),
            "remove_point" => CleanAction::DeglitchPoint(match a.energy {
                Some(e) => e,
                // The window's "use clicked": the pinned pick, when it is on
                // the current group's μ(E) (see `graph` click).
                None => self.picked_energy().ok_or(
                    "edit_mu \"remove_point\" needs `energy`, or a pinned pick on the current group's μ(E) (graph action \"click\" on the Autobk energy graph)",
                )?,
            }),
            "remove_range" => {
                let side = match a.side.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    None => self.edit_xmu.range_side,
                    Some("above") => RangeSide::Above,
                    Some("below") => RangeSide::Below,
                    Some("between") => RangeSide::Between,
                    Some(other) => {
                        return Err(format!(
                            "unknown side {other:?}; one of above, below, between"
                        ));
                    }
                };
                let e2 = if side == RangeSide::Between {
                    need(a.e2, "e2")?
                } else {
                    a.e2.unwrap_or(0.0)
                };
                CleanAction::DeglitchRange(side, need(a.e1, "e1")?, e2)
            }
            "trim" => CleanAction::Trim(need(a.lo, "lo")?, need(a.hi, "hi")?),
            "smooth" => {
                let form = match a.form.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    None => self.edit_xmu.smooth_form,
                    Some("lorentzian") => SmoothForm::Lorentzian,
                    Some("gaussian") => SmoothForm::Gaussian,
                    Some(other) => {
                        return Err(format!("unknown form {other:?}; lorentzian or gaussian"));
                    }
                };
                let sigma = a.sigma.unwrap_or(self.edit_xmu.smooth_sigma);
                CleanAction::Smooth(positive("sigma", sigma)?, form)
            }
            "undo" => CleanAction::Undo,
            other => {
                return Err(format!(
                    "unknown action {other:?}; one of find, remove_auto, remove_point, \
                     remove_range, trim, smooth, undo"
                ));
            }
        };
        self.dispatch_clean_action(action)
    }

    /// Route an Edit μ(E) action (the window's buttons and MCP `edit_mu`): the
    /// auto actions that reach beyond the current group (preview markers, the
    /// batch over checked groups) are handled here; the single-group edits go
    /// through the undo-snapshot path. Returns the status message.
    fn dispatch_clean_action(&mut self, action: CleanAction) -> Result<String, String> {
        match action {
            CleanAction::AutoFind(nsig) => self.auto_deglitch_find(nsig),
            CleanAction::AutoDeglitchChecked(nsig) => self.auto_deglitch_checked(nsig),
            other => self.apply_clean_action(other),
        }
    }

    /// MCP `set_graph`: switch the plotted graph type by its menu label and/or
    /// toggle the all-groups overlay, then replot — the same state the Graph
    /// box's combo and checkbox mutate.
    fn apply_mcp_graph(&mut self, args: mcp::SetGraphArgs) -> Result<String, String> {
        if let Some(name) = &args.graph {
            let Some(g) = GraphType::ALL
                .into_iter()
                .find(|g| g.label().eq_ignore_ascii_case(name))
            else {
                let labels: Vec<&str> = GraphType::ALL.iter().map(|g| g.label()).collect();
                return Err(format!("unknown graph type {name:?}; one of {labels:?}"));
            };
            self.reduction.graph = g;
        }
        if let Some(all) = args.show_all_groups {
            self.show_all_groups = all;
        }
        if let Some(show) = args.show_range {
            self.reduction.show_range = show;
        }
        self.replot_active_tab();
        Ok(format!(
            "graph = {:?}; show all groups = {}; show k/R range = {}",
            self.reduction.graph.label(),
            self.show_all_groups,
            self.reduction.show_range
        ))
    }

    /// MCP `set_zoom`: explicit display limits on the main graph (each axis
    /// pair independently), or a reset to the data bounds. Reports the
    /// resulting limits either way.
    fn apply_mcp_zoom(&mut self, args: mcp::SetZoomArgs) -> Result<String, String> {
        let pair = |name: &str, min: Option<f64>, max: Option<f64>| match (min, max) {
            (None, None) => Ok(None),
            (Some(lo), Some(hi)) => {
                if !lo.is_finite() || !hi.is_finite() || lo >= hi {
                    return Err(format!("{name} limits must be finite with min < max"));
                }
                Ok(Some((lo, hi)))
            }
            _ => Err(format!("give both {name}min and {name}max, or neither")),
        };
        let x = pair("x", args.xmin, args.xmax)?;
        let y = pair("y", args.ymin, args.ymax)?;
        if args.reset == Some(true) {
            if x.is_some() || y.is_some() {
                return Err("reset takes no limits alongside it".to_owned());
            }
            self.plot.reset_zoom();
        } else if x.is_none() && y.is_none() {
            return Err("nothing to do: give x/y limits or reset:true".to_owned());
        }
        if let Some((lo, hi)) = x {
            self.plot.set_graph_x_limits(lo, hi);
        }
        if let Some((lo, hi)) = y {
            self.plot.set_graph_y_limits(lo, hi, rsplot::YAxis::Left);
        }
        let (xmin, xmax) = self.plot.x_limits();
        let (ymin, ymax) = self
            .plot
            .y_limits(rsplot::YAxis::Left)
            .unwrap_or((f64::NAN, f64::NAN));
        Ok(format!(
            "x = [{xmin:.6}, {xmax:.6}], y = [{ymin:.6}, {ymax:.6}]"
        ))
    }

    /// MCP `deglitch`: a dry run lists each Run-target group's auto-glitch
    /// candidates; `apply` removes them through [`Self::deglitch_targets`],
    /// the same owner the GUI batch button uses.
    fn apply_mcp_deglitch(&mut self, nsig: Option<f64>, apply: bool) -> Result<String, String> {
        let nsig = self.nsig(nsig)?;
        if apply {
            let (total, groups, targeted) = self.deglitch_targets(nsig);
            if targeted == 0 {
                return Err("no data to deglitch".to_owned());
            }
            return Ok(format!(
                "removed {total} point(s) across {groups}/{targeted} group(s) at {nsig}σ — \
                 run_autobk to recompute χ"
            ));
        }
        let targets = self.session.run_targets();
        if targets.is_empty() {
            return Err("no data to deglitch".to_owned());
        }
        let mut lines = Vec::new();
        let mut total = 0usize;
        for &idx in &targets {
            let Some(g) = self.session.groups.get(idx) else {
                continue;
            };
            let energies = feffit::xasdata::find_glitches(g, nsig);
            if energies.is_empty() {
                continue;
            }
            total += energies.len();
            let shown: Vec<String> = energies.iter().take(6).map(|e| format!("{e:.1}")).collect();
            let more = if energies.len() > shown.len() {
                ", …"
            } else {
                ""
            };
            lines.push(format!(
                "  [{idx}] {}: {} at {} eV{more}",
                g.label,
                energies.len(),
                shown.join(", "),
            ));
        }
        if total == 0 {
            return Ok(format!(
                "no candidates at {nsig}σ in {} group(s)",
                targets.len()
            ));
        }
        // A dry run is the MCP counterpart of the GUI "Find": when the current
        // group is targeted, preview its candidates as markers on the graph
        // (the per-group lines above already carry its report).
        if let Some(cur) = self.session.current
            && targets.contains(&cur)
        {
            let _ = self.auto_deglitch_find(nsig);
        }
        Ok(format!(
            "{total} candidate(s) at {nsig}σ in {}/{} group(s) (dry run — apply=true removes):\n{}",
            lines.len(),
            targets.len(),
            lines.join("\n"),
        ))
    }

    /// Apply an MCP `set_params` patch to the Autobk and Feffit configuration.
    /// Returns a summary naming every field set; on a bad field the error names
    /// it, and nothing is set.
    fn apply_mcp_params(&mut self, args: mcp::SetParamsArgs) -> Result<String, String> {
        if let Some(a) = &args.autobk {
            if let Some(v) = a.edge_step.filter(|v| !v.is_finite() || *v <= 0.0) {
                return Err(format!("edge_step={v} must be positive"));
            }
            if let Some(v) = a.nnorm.filter(|&v| v > 3) {
                return Err(format!("nnorm={v} out of range (0–3)"));
            }
        }
        let mut params = Vec::new();
        let mut fitspace = None;
        let mut fit_mode = None;
        if let Some(f) = &args.feffit {
            for p in f.params.iter().flatten() {
                params.push(FeffitUi::global_param(
                    &p.name,
                    &p.kind,
                    p.value.unwrap_or(0.0),
                    p.expr.as_deref().unwrap_or(""),
                )?);
            }
            if let Some(s) = &f.fitspace {
                fitspace = Some(match s.as_str() {
                    "R" | "r" => feffit::FitSpace::R,
                    "k" | "K" => feffit::FitSpace::K,
                    "q" | "Q" => feffit::FitSpace::Q,
                    other => return Err(format!("unknown fitspace \"{other}\" (R, k, or q)")),
                });
            }
            if let Some(s) = &f.fit_mode {
                fit_mode = Some(Self::parse_fit_mode(s)?);
            }
        }
        let mut set: Vec<String> = Vec::new();
        if let Some(a) = args.autobk {
            let r = &mut self.reduction;
            if let Some(v) = a.e0 {
                r.e0 = v;
                r.e0_auto = false;
                set.push(format!("e0={v}"));
            }
            if let Some(v) = a.e0_auto {
                r.e0_auto = v;
                set.push(format!("e0_auto={v}"));
            }
            if let Some(v) = a.edge_step {
                r.step = v;
                r.step_auto = false;
                set.push(format!("edge_step={v}"));
            }
            if let Some(v) = a.edge_step_auto {
                r.step_auto = v;
                set.push(format!("edge_step_auto={v}"));
            }
            if let Some(v) = a.rbkg {
                r.rbkg = v;
                set.push(format!("rbkg={v}"));
            }
            if let Some(v) = a.kweight {
                r.kweight = v;
                set.push(format!("kweight={v}"));
            }
            if let Some(v) = a.kmin {
                r.kmin = v;
                set.push(format!("kmin={v}"));
            }
            if let Some(v) = a.kmax {
                r.kmax = v;
                set.push(format!("kmax={v}"));
            }
            if let Some(v) = a.dk {
                r.dk = v;
                set.push(format!("dk={v}"));
            }
            if let Some(v) = a.rmin {
                r.rmin = v;
                set.push(format!("rmin={v}"));
            }
            if let Some(v) = a.rmax {
                r.rmax = v;
                set.push(format!("rmax={v}"));
            }
            if let Some(v) = a.dr {
                r.dr = v;
                set.push(format!("dr={v}"));
            }
            for (name, value, field) in [
                ("spline_kmin", a.spline_kmin, &mut r.spl_kmin),
                ("spline_kmax", a.spline_kmax, &mut r.spl_kmax),
                ("spline_dk", a.spline_dk, &mut r.spl_dk),
            ] {
                if let Some(v) = value {
                    *field = v;
                    set.push(format!("{name}={v}"));
                }
            }
            if let Some(v) = a.spline_kweight {
                r.spl_kweight = v;
                set.push(format!("spline_kweight={v}"));
            }
            if let Some(v) = a.nclamp {
                r.nclamp = v;
                set.push(format!("nclamp={v}"));
            }
            // Any explicit pre/norm range turns auto-ranging off, like typing
            // in the GUI fields would take effect only with Auto unchecked.
            let manual_prenorm =
                a.pre1.is_some() || a.pre2.is_some() || a.norm1.is_some() || a.norm2.is_some();
            if let Some(v) = a.pre1 {
                r.pre1 = v;
                set.push(format!("pre1={v}"));
            }
            if let Some(v) = a.pre2 {
                r.pre2 = v;
                set.push(format!("pre2={v}"));
            }
            if let Some(v) = a.norm1 {
                r.norm1 = v;
                set.push(format!("norm1={v}"));
            }
            if let Some(v) = a.norm2 {
                r.norm2 = v;
                set.push(format!("norm2={v}"));
            }
            if let Some(v) = a.nnorm {
                r.nnorm = v;
                set.push(format!("nnorm={v}"));
            }
            if manual_prenorm || a.nnorm.is_some() {
                r.pre_norm_auto = false;
            }
            if let Some(v) = a.pre_norm_auto {
                r.pre_norm_auto = v;
                set.push(format!("pre_norm_auto={v}"));
            }
        }
        if let Some(f) = args.feffit {
            for (p, checked) in f.params.iter().flatten().zip(params) {
                self.feffit.set_global_param(checked);
                set.push(format!("param {}={}", p.name, p.kind));
            }
            {
                let ft = self.feffit.ft_mut();
                if let Some(v) = f.kmin {
                    ft.kmin = v;
                    set.push(format!("fit kmin={v}"));
                }
                if let Some(v) = f.kmax {
                    ft.kmax = v;
                    set.push(format!("fit kmax={v}"));
                }
                if let Some(v) = f.kweight {
                    ft.kweight = v;
                    set.push(format!("fit kweight={v}"));
                }
                if let Some(v) = f.dk {
                    ft.dk = v;
                    set.push(format!("fit dk={v}"));
                }
                if let Some(v) = f.rmin {
                    ft.rmin = v;
                    set.push(format!("fit rmin={v}"));
                }
                if let Some(v) = f.rmax {
                    ft.rmax = v;
                    set.push(format!("fit rmax={v}"));
                }
                if let Some(v) = f.dr {
                    ft.dr = v;
                    set.push(format!("fit dr={v}"));
                }
                if let (Some(s), Some(space)) = (&f.fitspace, fitspace) {
                    ft.fitspace = space;
                    set.push(format!("fitspace={s}"));
                }
            }
            if let (Some(s), Some(mode)) = (&f.fit_mode, fit_mode) {
                self.feffit.set_fit_mode(mode);
                set.push(format!("fit_mode={s}"));
            }
        }
        if set.is_empty() {
            return Ok("nothing to set (empty patch)".to_owned());
        }
        Ok(format!("set: {}", set.join(", ")))
    }

    /// Parse an MCP fit-mode string — the one mapping shared by `set_params`
    /// and `run_fit`.
    fn parse_fit_mode(s: &str) -> Result<FitMode, String> {
        match s {
            "fit" => Ok(FitMode::Fit),
            "nofit" => Ok(FitMode::NoFit),
            "only_ft" => Ok(FitMode::OnlyFt),
            other => Err(format!(
                "unknown fit_mode \"{other}\" (fit, nofit, or only_ft)"
            )),
        }
    }

    /// The MCP `get_results` report: the loaded groups, the current group, and
    /// the last Feffit report (the same text as "View fit").
    fn mcp_results_text(&self) -> String {
        let mut out = String::from("=== Groups ===\n");
        if self.session.groups.is_empty() {
            out.push_str("  (none loaded)\n");
        }
        for (i, g) in self.session.groups.iter().enumerate() {
            let cur = if Some(i) == self.session.current {
                '*'
            } else {
                ' '
            };
            let chk = if self.session.selected.contains(&i) {
                "[x]"
            } else {
                "[ ]"
            };
            let e0 =
                g.e0.map_or_else(|| "-".to_owned(), |e| format!("{e:.2} eV"));
            let chi = if g.k.is_some() && g.chi.is_some() {
                "yes"
            } else {
                "no"
            };
            out.push_str(&format!(
                "{cur}{chk} [{i}] {}: {} points, E0 = {e0}, chi(k): {chi}\n",
                g.label,
                g.len()
            ));
        }
        match self.feffit.result() {
            Some(_) => {
                out.push('\n');
                // The report describes the group the fit ran on, which the
                // current-group marker above no longer identifies once the
                // current group has been switched.
                if let Some(g) = self.feffit_fit_label() {
                    out.push_str(&format!("Feffit result for group: {g}\n"));
                }
                out.push_str(&self.feffit.report_text());
                if self.feffit.result_is_stale() {
                    out.push_str("\n(parameters changed since this fit — run_fit again)\n");
                }
            }
            None => out.push_str("\nNo Feffit result yet.\n"),
        }
        out
    }

    /// Open a beamline column file via a native dialog and start an import.
    /// Point the Folders "Data folder" at the folder a just-opened data file
    /// came from. This is where the file dialogs default and where AUTOBK/FEFFIT
    /// outputs land when no Work folder is set, so loading a file makes the
    /// output location explicit in the Folders tab instead of silently falling
    /// back to the launch directory. A Work folder, if set, still takes priority.
    fn set_data_dir_from(&mut self, path: &std::path::Path) {
        if let Some(parent) = path.parent() {
            self.session.folders.data_dir = Some(parent.to_path_buf());
        }
    }

    /// The detached loader's `id_source` (see [`crate::window::detached`]).
    const OPEN_DATA_WINDOW: &str = "open_data";

    /// "Open New file" / "Add data files…": open the unified [`open_data_window`]
    /// loader (in-app raw-scan browser + two-pane staging + reading-format
    /// chooser). Autobk loads raw scans from the Folders Data folder; the chooser
    /// starts fresh and is seeded from the first staged file.
    ///
    /// [`open_data_window`]: Self::open_data_window
    fn open_new_file(&mut self, ctx: &egui::Context) {
        self.import = None;
        // Already open (behind the main window, say): raise it, since re-opening
        // an open loader changes nothing on screen by itself.
        if self.open_data.open {
            crate::window::focus(ctx, Self::OPEN_DATA_WINDOW);
        }
        self.open_data
            .open_on(self.session.folders.data_dir.clone(), self.loaded_paths());
    }

    /// The files the groups were read from: a load skips them.
    fn loaded_files(&self) -> std::collections::HashSet<std::path::PathBuf> {
        self.session
            .groups
            .iter()
            .filter_map(|g| g.filename.clone())
            .collect()
    }

    /// The source files of the loaded groups, which the loader's Selected pane
    /// is seeded with so it shows the current session: each once, and only
    /// those the loader lists ([`raw_scans`](crate::open_data::raw_scans)). An
    /// Athena project is the source of the groups read from it, and is no scan.
    fn loaded_paths(&self) -> Vec<std::path::PathBuf> {
        let mut seen = std::collections::HashSet::new();
        self.session
            .groups
            .iter()
            .filter_map(|g| g.filename.clone())
            .filter(|p| seen.insert(p.clone()) && crate::open_data::raw_scans(p))
            .collect()
    }

    /// The detached "Open data" loader window: the in-app browser + two-pane
    /// staging ([`open_data`](Self::open_data)), the reading-format chooser
    /// ([`import`](Self::import), previewing the first staged file), and an
    /// **Autobk Start** button that builds μ(E) for every staged file and reduces
    /// them ([`build_xmu_with`](Self::build_xmu_with)).
    fn open_data_window(&mut self, ctx: &egui::Context) {
        if !self.open_data.open {
            return;
        }
        let mut keep_open = true;
        // Deferred out of the render closure (which reads disjoint `self` fields):
        // the representative re-read and `open_data_start` borrow all of self.
        let mut do_start = false;
        // Read before the closures: the pinned action row renders first (one
        // frame stale on the stage-first-file frame) and cannot borrow
        // `open_data` while the content closure holds it mutably.
        let has_staged = self.open_data.has_staged();
        crate::window::detached_with_action(
            ctx,
            Self::OPEN_DATA_WINDOW,
            "Open data",
            &mut keep_open,
            [640.0, 720.0],
            |ui| {
                self.open_data.ui(ui);
                ui.separator();
                match self.import.as_mut() {
                    Some(import) => import.ui(ui),
                    None => {
                        ui.weak("Stage a raw scan file above to set its columns.");
                    }
                }
            },
            |ui| {
                let start = crate::widgets::primary(
                    ui,
                    "Autobk Start",
                    crate::widgets::ROW_BTN,
                    has_staged,
                )
                .on_hover_text("Build μ(E) from every staged file, then run AUTOBK");
                if start.clicked() {
                    do_start = true;
                }
            },
        );
        self.open_data.open = self.open_data.open && keep_open;
        // The browser's delete confirmation is a top-level window so the detached
        // viewport cannot clip it.
        self.open_data.confirm_delete(ctx);

        self.sync_import_to_representative();
        if do_start && let Err(e) = self.open_data_start() {
            self.status.error(e);
        }
    }

    /// Keep the reading-format chooser pointed at the representative (first
    /// staged) file: re-read only when it changes, so the user's column picks
    /// persist while the representative stays put.
    fn sync_import_to_representative(&mut self) {
        let rep = self.open_data.representative().cloned();
        let cur = self.import.as_ref().and_then(|i| i.file.path.clone());
        if rep != cur {
            match rep {
                Some(path) => match ColumnFile::from_path(&path) {
                    Ok(cf) => self.import = Some(ImportState::new(cf)),
                    Err(e) => self.status.error(format!("Open failed: {e}")),
                },
                None => self.import = None,
            }
        }
    }

    /// The loader's "Autobk Start": build + reduce every staged file with the
    /// representative's mapping, on the batch job, and close the loader. Only
    /// the newly-staged files are built — the Selected pane is seeded with the
    /// already-loaded files, and rebuilding an existing group would duplicate
    /// it (groups are keyed by source path). Guarded on a seeded import that
    /// can build, so a failed representative read or reading format never
    /// drops the staged set. Returns how many files went to the job (0 =
    /// nothing new, or no import).
    fn open_data_start(&mut self) -> Result<usize, String> {
        let Some(import) = self.import.as_ref() else {
            return Ok(0);
        };
        let setup = batch_start(import)?;
        if self.jobs.busy() {
            return Err(JOB_BUSY.to_owned());
        }
        let staged = self.open_data.take_staged();
        let loaded = self.loaded_files();
        let to_build: Vec<std::path::PathBuf> =
            staged.into_iter().filter(|p| !loaded.contains(p)).collect();
        // Track the folder the data came from (as the old single-file open
        // did), so outputs and the next open default to it.
        if let Some(first) = to_build.first() {
            self.set_data_dir_from(first);
        }
        self.open_data.open = false;
        let n = to_build.len();
        if n > 0 {
            self.build_xmu_with(to_build, setup);
        }
        Ok(n)
    }

    fn open_athena_dialog(&mut self) {
        let mut dlg = rfd::FileDialog::new().add_filter("Athena project", &["prj"]);
        if let Some(dir) = &self.session.folders.data_dir {
            dlg = dlg.set_directory(dir);
        }
        if let Some(path) = dlg.pick_file() {
            self.load_athena(path);
        }
    }

    fn save_athena_dialog(&mut self) {
        let mut dlg = rfd::FileDialog::new()
            .add_filter("Athena project", &["prj"])
            .set_file_name("xafsview.prj");
        if let Some(dir) = self
            .session
            .folders
            .results_dir
            .clone()
            .or_else(|| self.session.folders.data_dir.clone())
        {
            dlg = dlg.set_directory(dir);
        }
        if let Some(path) = dlg.save_file() {
            // The outcome is on the status line.
            let _ = self.save_athena(&path);
        }
    }

    /// Read the Athena project at `path` and reduce each record's group with
    /// the settings its record holds, on the job slot;
    /// [`finish_athena`](Self::finish_athena) adds them. Returns whether the
    /// job started; when not, the status line says why.
    fn load_athena(&mut self, path: std::path::PathBuf) -> bool {
        let imported = match feffit::xasdata::AthenaProject::read(&path) {
            Ok(project) => project.to_groups(&self.reduction.reduce_params()),
            Err(e) => {
                self.status
                    .error(format!("{}: not opened: {e}", file_name_of(&path)));
                return false;
            }
        };
        let total = imported.groups.len();
        let started = self.start_job("Athena project", total, move |job| {
            let done = std::sync::atomic::AtomicUsize::new(0);
            let mut reduced = imported.reduce(|| {
                job.progress(done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
            });
            for (g, _) in &mut reduced.groups {
                g.filename = Some(path.clone());
            }
            Box::new(move |app: &mut Self| app.finish_athena(&path, reduced))
        });
        if !started {
            self.status.error(JOB_BUSY);
        }
        started
    }

    /// Add the groups a [`load_athena`](Self::load_athena) job read, and
    /// answer a parked MCP `athena` reply.
    fn finish_athena(&mut self, path: &std::path::Path, reduced: feffit::xasdata::Reduced) {
        let feffit::xasdata::Reduced {
            groups: reduced,
            notes,
        } = reduced;
        let start = self.session.groups.len();
        let mut failed = Vec::new();
        let n = reduced.len();
        for (i, (g, r)) in reduced.into_iter().enumerate() {
            if let Err(e) = r {
                failed.push((start + i, e));
            }
            self.session.add_group(g);
        }
        for note in &notes {
            self.status
                .detail_error(format!("{}: {note}", file_name_of(path)));
        }
        if n > 0 {
            self.edit_xmu.reset_seed();
            self.show_all_groups = true;
            self.plot_data.mark_dirty();
            self.replot_active_tab();
        }
        let failed_note = failed_note(&self.session.groups, &failed);
        let notes_note = match notes.len() {
            0 => String::new(),
            k => format!("; {k} item(s) not read as written (see the log)"),
        };
        let msg = format!(
            "{}: read {n} record(s){failed_note}{notes_note}.",
            file_name_of(path)
        );
        let outcome = if failed.is_empty() { Ok(msg) } else { Err(msg) };
        self.report_outcome(&outcome);
        if let Some(reply) = self.mcp_job_reply.take() {
            let _ = reply.send(with_notes(outcome, notes));
        }
    }

    /// Write the run set ([`Session::run_targets`]: the checked groups, or
    /// the current one) to `path` as an Athena project, each group with the
    /// settings it was reduced with. The outcome goes on the status line and
    /// is returned with what the project does not carry on the lines below.
    fn save_athena(&mut self, path: &std::path::Path) -> Result<String, String> {
        let mut notes = Vec::new();
        let outcome = self.write_athena(path, &mut notes);
        self.report_outcome(&outcome);
        with_notes(outcome, notes)
    }

    fn write_athena(
        &mut self,
        path: &std::path::Path,
        notes: &mut Vec<String>,
    ) -> Result<String, String> {
        let targets = self.session.run_targets();
        if targets.is_empty() {
            return Err("No data to save.".to_owned());
        }
        let saved: Vec<&XasGroup> = targets
            .iter()
            .filter_map(|&i| self.session.groups.get(i))
            .collect();
        let foils = saved.iter().filter(|g| g.reference.is_some()).count();
        let exported = feffit::xasdata::AthenaProject::from_groups(
            saved.iter().copied(),
            &self.reduction.reduce_params(),
            &format!("XAFSView {}", env!("CARGO_PKG_VERSION")),
        );
        exported
            .project
            .write(path)
            .map_err(|e| format!("{}: not saved: {e}", file_name_of(path)))?;
        for note in &exported.notes {
            self.status
                .detail_error(format!("{}: {note}", file_name_of(path)));
        }
        let with = if foils > 0 {
            format!(" with {foils} reference foil(s)")
        } else {
            String::new()
        };
        let mut msg = format!(
            "Saved {} group(s){with} to {}",
            saved.len(),
            file_name_of(path)
        );
        if !exported.notes.is_empty() {
            msg += &format!("; {} item(s) not saved (see the log)", exported.notes.len());
        }
        *notes = exported.notes;
        Ok(msg + ".")
    }

    /// Load a FEFF `chi.dat` as the **Theory** standard — the `k_std`/`chi_std`
    /// constraint applied by AUTOBK so the background does not absorb real
    /// first-shell amplitude. Entry point is the "Theory" row in the Autobk tab's
    /// Data box.
    fn open_theory_file(&mut self) {
        let mut dlg = rfd::FileDialog::new().add_filter("FEFF chi.dat", &["dat"]);
        if let Some(dir) = &self.session.folders.data_dir {
            dlg = dlg.set_directory(dir);
        }
        if let Some(path) = dlg.pick_file() {
            // The outcome is on the status line.
            let _ = self.load_theory(path);
        }
    }

    /// Load `path` as the Theory standard, reporting the outcome on the status
    /// line and returning it (the Theory Load… dialog and MCP `theory`).
    fn load_theory(&mut self, path: std::path::PathBuf) -> Result<String, String> {
        let outcome = match feffit::xasdata::read_chi_dat(&path) {
            Ok((k, chi)) => {
                let n = k.len();
                let name = path.file_name().map_or_else(
                    || path.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                self.reduction.theory = Some(TheoryStd { name, k, chi });
                Ok(format!("Loaded theory χ(k) standard: {n} points"))
            }
            Err(e) => Err(format!("Theory open failed: {e}")),
        };
        self.report_outcome(&outcome);
        outcome
    }

    /// Build `mu(E)` from the Open-data import selection and add it as a group:
    /// the Autobk tab's "Autobk Start" auto-calc fallback (a single
    /// representative import). The Open-data loader builds staged files directly
    /// through [`build_xmu_with`](Self::build_xmu_with).
    fn calc_xmu(&mut self) {
        let Some(mut import) = self.import.take() else {
            return;
        };
        if self.build_xmu(&import) {
            import.mark_built();
        }
        self.import = Some(import);
    }

    /// Build `mu(E)` from `import`'s file and selection and add it as a group,
    /// made current. Returns whether it was built; the status line has the
    /// outcome.
    fn build_xmu(&mut self, import: &ImportState) -> bool {
        let spec = match import.to_spec() {
            Ok(spec) => spec,
            Err(e) => {
                self.status.error(format!("Calc XMU failed: {e}"));
                return false;
            }
        };
        let built = feffit::xasdata::build_group(
            &import.file,
            &spec,
            import.reference(),
            import.monitor_policy(),
        );
        match built {
            Ok(mut g) => {
                if g.filename
                    .as_deref()
                    .and_then(feffit::xasdata::group_name_from_path)
                    .is_none()
                {
                    g.label = format!("group{}", self.session.groups.len() + 1);
                }
                let n = g.energy.len();
                // Persist μ(E) as a .xmu next to the source (the original's
                // "Output file"); a single Calc XMU is never numbered.
                let xmu = match self.write_xmu_output(
                    g.filename.as_deref(),
                    &g.label,
                    &g.energy,
                    &g.mu,
                    None,
                ) {
                    Ok(name) => format!(" · wrote {name}"),
                    Err(e) => format!(" · .xmu not written: {e}"),
                };
                self.session.add_group(g);
                self.status.info(format!("Built μ(E): {n} points{xmu}"));
                self.reduction.graph = GraphType::MuBkg;
                // New spectrum: re-seed the editor.
                self.edit_xmu.reset_seed();
                self.plot_data.mark_dirty();
                self.replot_active_tab();
                true
            }
            Err(e) => {
                self.status.error(format!("Calc XMU failed: {e}"));
                false
            }
        }
    }

    /// Persist a μ(E) spectrum as a `.xmu` text file next to its source file (or
    /// in a configured folder). `index`, when set, appends a zero-padded sequence
    /// number to the stem ("Output file numbering"). Returns the written file
    /// name on success, or a reason on failure.
    fn write_xmu_output(
        &self,
        input: Option<&std::path::Path>,
        label: &str,
        energy: &[f64],
        mu: &[f64],
        index: Option<usize>,
    ) -> Result<String, String> {
        let Some(dir) = input
            .and_then(|p| p.parent())
            .filter(|d| !d.as_os_str().is_empty())
            .map(std::path::Path::to_path_buf)
            .or_else(|| self.session.folders.data_dir.clone())
            .or_else(|| self.session.folders.autobk_dir.clone())
        else {
            return Err("no output folder".to_owned());
        };
        let stem = input
            .and_then(feffit::xasdata::group_name_from_path)
            .unwrap_or_else(|| label.to_owned());
        let name = match index {
            Some(i) => format!("{stem}{i:04}.xmu"),
            None => format!("{stem}.xmu"),
        };
        let out = dir.join(&name);
        // Never overwrite the source itself (e.g. Raw mode re-reading a `.xmu`,
        // where the derived output resolves to the same file — case-insensitively
        // on macOS).
        if let Some(inp) = input
            && same_file(inp, &out)
        {
            return Err("would overwrite the source file".to_owned());
        }
        write_xmu(&out, label, energy, mu)
            .map(|()| name)
            .map_err(|e| e.to_string())
    }

    /// Run normalize → autobk → xftf on the current group, then redraw.
    /// Recompute the reduction (normalize → AUTOBK → FT) for the current group
    /// and refresh the plots. This is the live-preview path used when an Autobk
    /// parameter changes: it does NOT write χ files to disk — that stays the
    /// explicit "Autobk Start" action. Returns `(E₀, k-point count)`, or `None`
    /// when there is no μ(E) to reduce or the reduction failed. The status line
    /// reports either outcome, so a failure's message never outlives it.
    fn recompute_reduction(&mut self) -> Option<(f64, usize)> {
        let pre = self.reduction.pre_params();
        let bk = self.reduction.autobk_params();
        let ft = self.reduction.ft_params();
        let xr = self.reduction.xftr_params();
        let info = {
            let g = self.session.current_group_mut()?;
            if g.mu.is_empty() {
                return None;
            }
            // The reduction also records the pre-edge range and rbkg it used onto
            // the group (for the output provenance header).
            let xanes = g.data_type == feffit::xasdata::DataType::Xanes;
            match feffit::xasdata::reduce_group(g, &pre, &bk, &ft, &xr, 1.0) {
                Ok(()) => Ok((
                    g.e0.unwrap_or(0.0),
                    g.k.as_ref().map_or(0, |k| k.len()),
                    xanes,
                )),
                Err(e) => Err(format!("AUTOBK failed for {}: {e}", g.label)),
            }
        };
        if let Some(i) = self.session.current {
            self.group_changed(i);
        }
        self.plot_data.mark_dirty();
        self.replot_active_tab();
        match &info {
            Ok((e0, _, true)) => self.status.info(format!(
                "XANES, normalized only (no background): E₀ = {e0:.2} eV"
            )),
            Ok((e0, npts, false)) => self
                .status
                .info(format!("AUTOBK preview: E₀ = {e0:.2} eV, {npts} k-points")),
            Err(msg) => self.status.error(msg.clone()),
        }
        info.ok().map(|(e0, npts, _)| (e0, npts))
    }

    /// Run AUTOBK on every group in the run set ([`Session::run_targets`]: the
    /// checked groups, or the current group when nothing is checked) and write
    /// each group's χ files. A single target keeps the original single-Autobk
    /// behaviour (the editable "Output file" stem, detailed status); several use
    /// each group's own label so the outputs stay distinct.
    ///
    /// The reduction runs on a background job (one progress tick per group, the
    /// UI stays live — a 66-scan series froze the frame for seconds when this
    /// ran inline); [`finish_reduction`](Self::finish_reduction) applies the
    /// results, writes the files, and answers a parked MCP reply. Returns
    /// whether the job started — `false` means the refusal reason is already on
    /// the status line (nothing to reduce, no μ(E), or the job slot is busy).
    fn run_reduction(&mut self) -> bool {
        let targets = self.session.run_targets();
        if targets.is_empty() {
            self.status.error("No data to reduce.");
            return false;
        }
        let pre = self.reduction.pre_params();
        let bk = self.reduction.autobk_params();
        let ft = self.reduction.ft_params();
        let xr = self.reduction.xftr_params();
        // Snapshot the targets with a μ(E) for the worker; skip any without
        // (e.g. a directly-loaded χ(k) group), as the inline version did.
        let items: Vec<(usize, XasGroup)> = targets
            .iter()
            .filter_map(|&idx| {
                let g = self.session.groups.get(idx)?;
                (!g.mu.is_empty()).then(|| (idx, g.clone()))
            })
            .collect();
        if items.is_empty() {
            self.status
                .error("No μ(E) in the selected group(s) — Calc XMU first.");
            return false;
        }
        let current = self.session.current;
        let targets_len = targets.len();
        let total = items.len();
        let started = self.start_job("AUTOBK", total, move |job| {
            use rayon::prelude::*;
            let done = std::sync::atomic::AtomicUsize::new(0);
            let outcomes: Vec<Reduced> = items
                .into_par_iter()
                .map(|(idx, mut g)| {
                    let r = feffit::xasdata::reduce_group(&mut g, &pre, &bk, &ft, &xr, 1.0);
                    job.progress(done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
                    (idx, g, r)
                })
                .collect();
            Box::new(move |app: &mut Self| app.finish_reduction(outcomes, targets_len, current))
        });
        if !started {
            self.status.error(JOB_BUSY);
        }
        started
    }

    /// Apply a finished AUTOBK job: write each reduced group's χ outputs, put
    /// the groups back into the session (found by [`job_group`](Self::job_group)
    /// — the session may have changed while the job ran; removed groups are
    /// dropped with a log entry), refresh the plots, answer a parked MCP
    /// `run_autobk` reply, and rebuild the In-situ map when its Re-reduce &
    /// build asked for this run. A group whose reduction failed goes back
    /// cleared of its stale results, and is neither written nor counted.
    fn finish_reduction(
        &mut self,
        outcomes: Vec<Reduced>,
        targets_len: usize,
        current: Option<usize>,
    ) {
        let single = targets_len == 1;
        let stems = crate::chi_io::distinct_stems(
            outcomes.iter().map(|(_, g, _)| g.label.as_str()),
            crate::chi_io::CHI_STEM,
        );
        let mut reduced = 0usize;
        let mut failed: Vec<String> = Vec::new();
        let mut current_info: Option<(f64, usize)> = None;
        let mut dropped = 0usize;
        let mut saved = 0usize;
        let mut write_failed = 0usize;
        let mut xanes = 0usize;
        let mut xanes_e0 = None;
        let mut single_paths = None;
        for ((idx, g, outcome), label_stem) in outcomes.into_iter().zip(stems) {
            let now = match self.job_write_back(idx) {
                Ok(now) => now,
                Err(why) => {
                    dropped += 1;
                    self.status.detail_error(format!(
                        "{}: group {why} while AUTOBK ran — its result was dropped",
                        g.label
                    ));
                    continue;
                }
            };
            if let Err(e) = outcome {
                let f = format!("{}: {e}", g.label);
                self.status.detail_error(format!("AUTOBK skipped {f}"));
                failed.push(f);
                self.session.groups[now] = g;
                self.group_changed(now);
                continue;
            }
            reduced += 1;
            if g.data_type == feffit::xasdata::DataType::Xanes {
                xanes += 1;
                xanes_e0 = g.e0;
            }
            if current == Some(idx) {
                current_info = Some((g.e0.unwrap_or(0.0), g.k.as_ref().map_or(0, |k| k.len())));
            }
            // Persist χ(k)/χ(R) (+ background): original single-Autobk "Output
            // file" behaviour for one target; per-group labels for several, so
            // the batch outputs stay distinct.
            if g.k.as_deref().is_some_and(|k| !k.is_empty()) && g.r.is_some() {
                let stem = if single {
                    self.reduction.output_stem(now, &g.label)
                } else {
                    label_stem
                };
                match self.write_chi_files(&g, &stem) {
                    Ok(paths) => {
                        saved += 1;
                        if single {
                            single_paths = Some(paths);
                        }
                    }
                    Err(e) => {
                        write_failed += 1;
                        // Per-file reason into the log; the summary line below
                        // only carries the count.
                        self.status
                            .detail_error(format!("{stem}: χ write failed: {e}"));
                    }
                }
            }
            self.session.groups[now] = g;
            self.group_changed(now);
        }
        let fail = if write_failed > 0 {
            format!(", {write_failed} write error(s)")
        } else {
            String::new()
        };
        let drop_note = if dropped > 0 {
            format!(", {dropped} dropped (group changed or removed)")
        } else {
            String::new()
        };
        let skip_note = if failed.is_empty() {
            String::new()
        } else {
            format!(", {} skipped (reduction failed)", failed.len())
        };
        let msg = if single && let Some(f) = failed.first() {
            format!("AUTOBK: {f}")
        } else if single && let Some(e0) = xanes_e0 {
            format!("XANES, normalized only (no background, no χ written): E₀ = {e0:.2} eV")
        } else {
            match (single, current_info, single_paths) {
                (true, Some((e0, npts)), Some((kp, rp))) => format!(
                    "AUTOBK done: E₀ = {e0:.2} eV, {npts} k-points · saved {} + {}",
                    file_name_of(&kp),
                    file_name_of(&rp)
                ),
                (true, Some((e0, npts)), None) => {
                    format!("AUTOBK done: E₀ = {e0:.2} eV, {npts} k-points{fail}")
                }
                _ => {
                    let xanes_note = if xanes > 0 {
                        format!(", {xanes} XANES normalized only")
                    } else {
                        String::new()
                    };
                    format!(
                        "AUTOBK: reduced {reduced} group(s); saved {saved} χ pair(s){xanes_note}{fail}{drop_note}{skip_note}"
                    )
                }
            }
        };
        let ok = write_failed + dropped + failed.len() == 0;
        if ok {
            self.status.info(msg);
        } else {
            self.status.error(msg);
        }
        // Show the whole batch at once when several were reduced.
        if targets_len > 1 {
            self.show_all_groups = true;
        }
        self.plot_data.mark_dirty();
        self.replot_active_tab();
        // A parked MCP run_autobk reply belongs to this job (single job slot).
        if let Some(reply) = self.mcp_job_reply.take() {
            let line = self.status.line().to_owned();
            let _ = reply.send(if ok { Ok(line) } else { Err(line) });
        }
        // The In-situ window's Re-reduce & build: the groups now carry the
        // fresh reduction, so rebuild its map. A write failure doesn't block
        // this — the in-memory χ the map reads is valid regardless.
        if std::mem::take(&mut self.insitu_rebuild_after_reduce) {
            let _ = self.insitu.build_from_groups(&self.session.groups);
        }
    }

    /// Write the AUTOBK outputs the original's "Output file" produces: χ(k) →
    /// `<stem>k.chi` (k, χ), χ(R) → `<stem>r.chi` (R, |χ|, Re, Im), and the
    /// background pair μ0(E) → `<stem>e.bkg` and μ0−μ in k → `<stem>k.bkg`, into
    /// the Autobk folder (falling back to the data folder, then the source
    /// folder). The single-group path passes the editable "Output file" stem; the
    /// batch paths (Multiple autobk, the Open-data window's Autobk Start) pass
    /// each group's own label so the outputs stay distinct. Returns the two χ
    /// paths (for the status line).
    fn write_chi_files(
        &self,
        g: &XasGroup,
        stem: &str,
    ) -> std::io::Result<(std::path::PathBuf, std::path::PathBuf)> {
        let stem = match stem.trim() {
            "" => crate::chi_io::CHI_STEM,
            s => s,
        };
        let dir = self
            .session
            .folders
            .autobk_dir
            .clone()
            .or_else(|| self.session.folders.data_dir.clone())
            .or_else(|| {
                g.filename
                    .as_ref()
                    .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
            })
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let k_path = dir.join(format!("{stem}k.chi"));
        let r_path = dir.join(format!("{stem}r.chi"));
        // The same provenance header as the FEFFIT outputs, with the FT this
        // χ(R) came from: the group's, which the Autobk tab may no longer show.
        let fallback = self.reduction.reduce_params();
        let ft = &g.settings(&fallback).ft;
        let header = crate::chi_io::provenance_header(g, ft.kmin, ft.kmax, ft.kweight, ft.dk);
        write_chik(
            &k_path,
            &header,
            g.k.as_deref().unwrap_or(&[]),
            g.chi.as_deref().unwrap_or(&[]),
        )?;
        write_chir(
            &r_path,
            &header,
            g.r.as_deref().unwrap_or(&[]),
            g.chir_mag.as_deref().unwrap_or(&[]),
            g.chir_re.as_deref().unwrap_or(&[]),
            g.chir_im.as_deref().unwrap_or(&[]),
        )?;
        // Original XAFSView also writes the AUTOBK background: μ0(E) → <stem>e.bkg
        // and the background EXAFS in k → <stem>k.bkg. The k-space background is
        // μ0−μ on the k grid, i.e. −edge_step·χ (χ = (μ−μ0)/edge_step).
        if let Some(bkg) = g.bkg.as_deref()
            && !g.energy.is_empty()
            && bkg.len() == g.energy.len()
        {
            write_file(
                &dir.join(format!("{stem}e.bkg")),
                crate::chi_io::xy_string(&header, " energy            bkg", &g.energy, bkg),
            )?;
        }
        if let (Some(k), Some(chi), Some(step)) = (g.k.as_deref(), g.chi.as_deref(), g.edge_step) {
            let bkg_k: Vec<f64> = chi.iter().map(|&c| -step * c).collect();
            write_file(
                &dir.join(format!("{stem}k.bkg")),
                crate::chi_io::xy_string(&header, " k                 bkg", k, &bkg_k),
            )?;
        }
        Ok((k_path, r_path))
    }

    /// Write the FEFFIT transforms the original's Plot Data reads: the data in
    /// k/r/q space → `<stem>k.dat`/`<stem>r.dat`/`<stem>q.dat` and the model →
    /// `<stem>k.fit`/`<stem>r.fit`/`<stem>q.fit`, into the Feffit folder (falling
    /// back to the data folder). Returns the number of files written (6). The
    /// provenance header is built from the group at `group_idx` — the group this
    /// `plot` was fitted from — so a multi-group Feffit Run writes each group's
    /// own provenance, not the current selection's.
    fn write_feffit_outputs(
        &self,
        plot: &FeffitPlot,
        stem: &str,
        group_idx: usize,
    ) -> std::io::Result<usize> {
        let stem = match stem.trim() {
            "" => crate::chi_io::FEFFIT_STEM,
            s => s,
        };
        let dir = self.feffit_output_dir();
        let (kmin, kmax, kweight, dk) = plot.header_ft();
        let header = match self.session.groups.get(group_idx) {
            Some(g) => crate::chi_io::provenance_header(g, kmin, kmax, kweight, dk),
            None => format!("# {stem}\r\n"),
        };
        let files = plot.output_pairs(stem, &header);
        let n = files.len();
        for (name, content) in files {
            write_file(&dir.join(name), content)?;
        }
        Ok(n)
    }

    /// The folder the FEFFIT `.dat`/`.fit` transforms are written to: the Feffit
    /// folder, falling back to the data folder, then the working directory. The
    /// single owner of "where FEFFIT transforms go", shared by the single-fit
    /// writer and the batch panel's "Save χ data+fit" so both land where the
    /// original XAFSView writes them (the Feffit sub-folder).
    fn feffit_output_dir(&self) -> std::path::PathBuf {
        self.session
            .folders
            .feffit_dir
            .clone()
            .or_else(|| self.session.folders.data_dir.clone())
            .unwrap_or_else(|| std::path::PathBuf::from("."))
    }

    /// Write the batch panel's FEFFIT `.dat`/`.fit` transforms (one set per
    /// fitted group) to the Feffit folder — the same destination the single-fit
    /// `write_feffit_outputs` uses — reporting the outcome.
    fn write_feffit_output_files(
        &mut self,
        files: Vec<(String, String)>,
    ) -> Result<String, String> {
        let dir = self.feffit_output_dir();
        let mut written = 0usize;
        let mut failed = 0usize;
        for (name, content) in &files {
            match write_file(&dir.join(name), content) {
                Ok(()) => written += 1,
                Err(e) => {
                    failed += 1;
                    // Per-file reason into the log; the summary line below only
                    // carries the count.
                    self.status.detail_error(format!("{name}: {e}"));
                }
            }
        }
        let extra = if failed > 0 {
            format!(" ({failed} failed)")
        } else {
            String::new()
        };
        let msg = format!(
            "Saved {written} χ data+fit file(s) to {}{extra}.",
            dir.display()
        );
        let outcome = if failed > 0 { Err(msg) } else { Ok(msg) };
        self.report_outcome(&outcome);
        outcome
    }

    /// Run normalize → AUTOBK → FT on every loaded group with one shared set of
    /// parameters (the Autobk tab's current settings) on a background job, then
    /// refresh the plots. The reduction runs on cloned groups off-thread (per
    /// group, in parallel, with progress ticks); [`finish_multi_autobk`] applies
    /// them back on the main thread.
    ///
    /// [`finish_multi_autobk`]: Self::finish_multi_autobk
    fn run_multi_autobk(&mut self) -> bool {
        if self.session.groups.is_empty() {
            self.status.error("No groups loaded.");
            return false;
        }
        let pre = self.reduction.pre_params();
        let bk = self.reduction.autobk_params();
        let ft = self.reduction.ft_params();
        let xr = self.reduction.xftr_params();
        let groups = self.session.groups.clone();
        let total = groups.len();
        let started = self.start_job("Multiple AUTOBK", total, move |job| {
            use rayon::prelude::*;
            // Each group reduces independently, so the per-group calls keep the
            // core fan-out while giving a progress tick per finished group. A
            // group without μ(E) is left as it is.
            let done = std::sync::atomic::AtomicUsize::new(0);
            let outcomes: Vec<Reduced> = groups
                .into_par_iter()
                .enumerate()
                .filter(|(_, g)| !g.mu.is_empty())
                .map(|(idx, mut g)| {
                    let r = feffit::xasdata::reduce_group(&mut g, &pre, &bk, &ft, &xr, 1.0);
                    job.progress(done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
                    (idx, g, r)
                })
                .collect();
            Box::new(move |app: &mut Self| app.finish_multi_autobk(outcomes))
        });
        if !started {
            self.status.error(JOB_BUSY);
        }
        started
    }

    /// Apply a finished Multiple-AUTOBK job: put the reduced groups back into
    /// the session (found by [`job_group`](Self::job_group) — the session may
    /// have changed while the job ran; removed groups are dropped with a log
    /// entry), write each group's χ outputs, and refresh the plots.
    fn finish_multi_autobk(&mut self, outcomes: Vec<Reduced>) {
        let mut dropped = 0usize;
        let mut n = 0usize;
        let mut xanes = 0usize;
        let mut failed: Vec<(usize, ReduceError)> = Vec::new();
        let mut written = Vec::new();
        for (idx, g, outcome) in outcomes {
            let now = match self.job_write_back(idx) {
                Ok(now) => now,
                Err(why) => {
                    dropped += 1;
                    self.status.detail_error(format!(
                        "{}: group {why} while Multiple AUTOBK ran — its result was dropped",
                        g.label
                    ));
                    continue;
                }
            };
            match outcome {
                Ok(()) => {
                    n += 1;
                    xanes += usize::from(g.data_type == feffit::xasdata::DataType::Xanes);
                }
                Err(e) => failed.push((now, e)),
            }
            self.session.groups[now] = g;
            self.group_changed(now);
            written.push(now);
        }
        // Per-group χ outputs, the original Multiple-autobk behaviour: each group
        // the job reduced writes its own <label>k.chi / <label>r.chi (its label,
        // not the shared "Output file", so batch outputs stay distinct).
        let stems = crate::chi_io::distinct_stems(
            self.session.groups.iter().map(|g| g.label.as_str()),
            crate::chi_io::CHI_STEM,
        );
        let mut saved = 0usize;
        let mut write_failed = 0usize;
        for i in written {
            let (g, stem) = (&self.session.groups[i], &stems[i]);
            if g.k.as_deref().is_some_and(|k| !k.is_empty()) && g.r.is_some() {
                match self.write_chi_files(g, stem) {
                    Ok(_) => saved += 1,
                    Err(e) => {
                        write_failed += 1;
                        // Per-group reason into the log; the summary line below
                        // only carries the count.
                        self.status
                            .detail_error(format!("{}: χ write failed: {e}", g.label));
                    }
                }
            }
        }
        let failed_note = failed_note(&self.session.groups, &failed);
        let fail = if write_failed > 0 {
            format!(", {write_failed} write error(s)")
        } else {
            String::new()
        };
        let drop_note = if dropped > 0 {
            format!(", {dropped} dropped (group changed or removed)")
        } else {
            String::new()
        };
        let xanes_note = if xanes > 0 {
            format!(", {xanes} XANES normalized only")
        } else {
            String::new()
        };
        let msg = format!(
            "Multiple AUTOBK: reduced {n} group(s); saved {saved} χ pair(s){xanes_note}{fail}{drop_note}{failed_note}."
        );
        let failed = write_failed + dropped + failed.len() > 0;
        // Answer a parked MCP run_multi_autobk with the same summary.
        if let Some(reply) = self.mcp_job_reply.take() {
            let _ = reply.send(if failed {
                Err(msg.clone())
            } else {
                Ok(msg.clone())
            });
        }
        if failed {
            self.status.error(msg);
        } else {
            self.status.info(msg);
        }
        // Show the whole batch at once, not just the current group.
        self.show_all_groups = true;
        self.plot_data.mark_dirty();
        self.replot_active_tab();
    }

    /// Build `paths` into groups as `setup` reads them, on the job slot. The
    /// header-skip override applies to every file (`None`: each detects its
    /// own); numbering appends a sequence number to each `.xmu`.
    fn build_xmu_with(&mut self, paths: Vec<std::path::PathBuf>, setup: BatchSetup) {
        let BatchSetup {
            spec,
            reference,
            skip,
            monitors,
            number,
            ..
        } = setup;
        let pre = self.reduction.pre_params();
        let bk = self.reduction.autobk_params();
        let ft = self.reduction.ft_params();
        let xr = self.reduction.xftr_params();
        let total = paths.len();
        let started = self.start_job("Batch μ(E)", total, move |job| {
            // Read + build + auto-reduce on the worker; the built groups are
            // owned here (nothing shared), so the main-thread apply only writes
            // the .xmu files and appends them to the session. Failures carry
            // their per-file reason back for the log.
            let mut files = Vec::with_capacity(paths.len());
            let mut read_fail: Vec<String> = Vec::new();
            for path in paths {
                match feffit::xasdata::ColumnFile::from_path_skip(&path, skip) {
                    Ok(cf) => files.push(cf),
                    Err(e) => read_fail.push(format!("{}: unreadable: {e}", path.display())),
                }
            }
            let mut built: Vec<(XasGroup, Option<usize>)> = Vec::new();
            let mut build_fail: Vec<String> = Vec::new();
            for (i, result) in feffit::xasdata::make_xmu_batch(&files, &spec, reference, monitors)
                .into_iter()
                .enumerate()
            {
                match result {
                    Ok(mut group) => {
                        // Record the source path (as the single-file paths do) so
                        // each group's later χ-file write falls back to its own
                        // folder; the .xmu write reads it back in the apply.
                        group.filename = files.get(i).and_then(|f| f.path.clone());
                        built.push((group, number.then_some(i + 1)));
                    }
                    Err(e) => {
                        let name = files
                            .get(i)
                            .and_then(|f| f.path.as_deref())
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| format!("file {}", i + 1));
                        build_fail.push(format!("{name}: μ(E) build failed: {e}"));
                    }
                }
            }
            // Auto-reduce the just-built groups: normalize → AUTOBK → forward-FT
            // so background/EXAFS graphs show them immediately (not just μ(E)).
            // The reduce dominates the job's time, so it carries the progress.
            use rayon::prelude::*;
            let done = std::sync::atomic::AtomicUsize::new(0);
            let outcomes: Vec<Result<(), ReduceError>> = built
                .par_iter_mut()
                .map(|(g, _)| {
                    let r = feffit::xasdata::reduce_group(g, &pre, &bk, &ft, &xr, 1.0);
                    job.progress(done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
                    r
                })
                .collect();
            Box::new(move |app: &mut Self| {
                app.finish_build_xmu(built, outcomes, read_fail, build_fail)
            })
        });
        if !started {
            self.status.error(JOB_BUSY);
        }
    }

    /// The Data watcher's turn: check the folder when due, align the scans of
    /// the last import once it is applied, and import the complete ones when
    /// the job slot is free.
    fn run_watcher(&mut self, ctx: &egui::Context) {
        self.watcher.tick(ctx, std::time::Instant::now());
        if !self.jobs.busy() {
            let fallback = self.reduction.reduce_params();
            let changes = self.watcher.after_import(&self.session.groups, &fallback);
            self.apply_group_changes(changes);
            if let Some((paths, setup)) = self.watcher.take_queue(&self.session.groups) {
                self.build_xmu_with(paths, setup);
            }
        }
        for m in self.watcher.take_messages() {
            self.status.info(m);
        }
    }

    /// Apply a finished batch-μ(E) job: log the per-file failures, write each
    /// built group's `.xmu` (the χ(k)/χ(R) files are not written — that stays
    /// the explicit "Multiple AUTOBK" action), append the groups to the
    /// session, and refresh the plots.
    fn finish_build_xmu(
        &mut self,
        groups: Vec<(XasGroup, Option<usize>)>,
        outcomes: Vec<Result<(), ReduceError>>,
        read_fail: Vec<String>,
        build_fail: Vec<String>,
    ) {
        let (read_errors, build_errors) = (read_fail.len(), build_fail.len());
        for m in read_fail.into_iter().chain(build_fail) {
            self.status.detail_error(m);
        }
        let built = groups.len();
        let start = self.session.groups.len();
        let reduced = outcomes.iter().filter(|r| r.is_ok()).count();
        let failed: Vec<(usize, ReduceError)> = outcomes
            .into_iter()
            .enumerate()
            .filter_map(|(i, r)| r.err().map(|e| (start + i, e)))
            .collect();
        let stems = crate::chi_io::distinct_stems(
            groups.iter().map(|(g, _)| g.label.as_str()),
            crate::chi_io::CHI_STEM,
        );
        let mut written = 0usize;
        let mut write_failed = 0usize;
        let mut chi_saved = 0usize;
        let mut chi_failed = 0usize;
        for ((group, index), stem) in groups.into_iter().zip(&stems) {
            let input = group.filename.clone();
            match self.write_xmu_output(
                input.as_deref(),
                &group.label,
                &group.energy,
                &group.mu,
                index,
            ) {
                Ok(_) => written += 1,
                Err(e) => {
                    write_failed += 1;
                    self.status
                        .detail_error(format!("{}: .xmu not written: {e}", group.label));
                }
            }
            // A group the job also reduced gets its AUTOBK outputs (<label>k.chi,
            // <label>r.chi, <label>e.bkg, <label>k.bkg) like the Autobk tab's
            // Start would — the manual promises them from this button too.
            if group.k.as_deref().is_some_and(|k| !k.is_empty()) && group.r.is_some() {
                match self.write_chi_files(&group, stem) {
                    Ok(_) => chi_saved += 1,
                    Err(e) => {
                        chi_failed += 1;
                        self.status
                            .detail_error(format!("{}: χ write failed: {e}", group.label));
                    }
                }
            }
            self.session.add_group(group);
        }
        if built > 0 {
            self.reduction.graph = GraphType::MuBkg;
            self.edit_xmu.reset_seed();
            // Show every μ(E) just built at once, not just the last group.
            self.show_all_groups = true;
            self.plot_data.mark_dirty();
            self.replot_active_tab();
        }
        let chi_note = if reduced > 0 {
            format!(", saved {chi_saved} χ pair(s) ({chi_failed} not written)")
        } else {
            String::new()
        };
        let failed_note = failed_note(&self.session.groups, &failed);
        let msg = format!(
            "Batch μ(E): built {built}, wrote {written} .xmu \
             ({write_failed} not written), build errors {build_errors}, \
             unreadable {read_errors}, AUTOBK reduced {reduced}{chi_note}{failed_note}."
        );
        let failed = write_failed + chi_failed + build_errors + read_errors + failed.len() > 0;
        // Answer a parked MCP batch load_data with the same summary.
        if let Some(reply) = self.mcp_job_reply.take() {
            let _ = reply.send(if failed {
                Err(msg.clone())
            } else {
                Ok(msg.clone())
            });
        }
        if failed {
            self.status.error(msg);
        } else {
            self.status.info(msg);
        }
    }

    /// Open the Edit-μ(E) window; its energy widgets are seeded per frame
    /// against the current group right before the window is shown.
    fn open_edit_xmu(&mut self) {
        self.edit_xmu.open = true;
    }

    /// Compute the Morlet wavelet transform of the current group's `χ(k)` using
    /// the wavelet window's parameters, and hand the result back to the window.
    /// Returns the status message.
    fn run_wavelet(&mut self) -> Result<String, String> {
        let p = self.wavelet.params();
        let computed = self.wavelet_chi().map(|(k, chi)| {
            let kstep = k[1] - k[0];
            (morlet_cwt(k, chi, kstep, &p), kstep)
        });
        match computed {
            Ok((Some(wt), kstep)) => {
                let info = format!(
                    "{} R × {} k samples, k-step {:.3} Å⁻¹",
                    wt.r.len(),
                    wt.k.len(),
                    kstep
                );
                self.wavelet.set_result(Some(wt), info.clone());
                Ok(format!("Wavelet transform computed: {info}."))
            }
            Ok((None, _)) => {
                self.wavelet.set_result(
                    None,
                    "Transform failed — check R range vs k-step (Nyquist).".to_owned(),
                );
                Err("Wavelet transform failed (R range exceeds Nyquist?).".to_owned())
            }
            Err(e) => {
                self.wavelet.set_result(
                    None,
                    "No χ(k) — run AUTOBK on the current group first.".to_owned(),
                );
                Err(e)
            }
        }
    }

    /// The current group's χ(k) the wavelet transform takes, or why there is
    /// none.
    fn wavelet_chi(&self) -> Result<(&[f64], &[f64]), String> {
        match self.session.current_group().map(|g| (&g.k, &g.chi)) {
            Some((Some(k), Some(chi))) if k.len() >= 2 => Ok((k, chi)),
            _ => Err("No χ(k) for the wavelet transform — run AUTOBK first.".to_owned()),
        }
    }

    /// Save the last wavelet `|W(k,R)|` result as a CSV matrix via a save dialog,
    /// reporting the outcome. No-op (with a status hint) when nothing has been
    /// computed yet or the user cancels the dialog.
    fn export_wavelet_csv(&mut self) {
        let Some(csv) = self.wavelet.result_csv() else {
            self.status
                .error("No wavelet result to export — Compute first.");
            return;
        };
        let mut dlg = rfd::FileDialog::new()
            .add_filter("CSV", &["csv"])
            .set_file_name("wavelet.csv");
        if let Some(dir) = self
            .session
            .folders
            .results_dir
            .clone()
            .or_else(|| self.session.folders.data_dir.clone())
        {
            dlg = dlg.set_directory(dir);
        }
        let Some(path) = dlg.save_file() else {
            return;
        };
        match std::fs::write(&path, csv) {
            Ok(()) => self
                .status
                .info(format!("Wavelet CSV saved to {}.", path.display())),
            Err(e) => self.status.error(format!("Wavelet CSV save failed: {e}")),
        }
    }

    /// Remove the group at `idx`. This, [`clear_groups`](Self::clear_groups) and
    /// [`move_group`](Self::move_group) are the only ways the group list shrinks
    /// or reorders; each moves every stored group index with it.
    fn remove_group(&mut self, idx: usize) {
        if self.session.remove_group(idx).is_some() {
            self.remap_groups(GroupRemap::Removed(idx));
        }
    }

    /// Remove every group (the Data window's "Clear all").
    fn clear_groups(&mut self) {
        self.session.groups.clear();
        self.session.current = None;
        self.session.clear_selected();
        self.remap_groups(GroupRemap::Cleared);
    }

    /// Swap the group at `idx` with its neighbour (`up` = towards index 0);
    /// `false`, changing nothing, at that end of the list.
    fn move_group(&mut self, idx: usize, up: bool) -> bool {
        if !self.session.move_group(idx, up) {
            return false;
        }
        let other = if up { idx - 1 } else { idx + 1 };
        self.remap_groups(GroupRemap::Swapped(idx, other));
        true
    }

    fn remap_groups(&mut self, remap: GroupRemap) {
        self.feffit_batch.remap_groups(remap);
        self.lcf.remap_groups(remap);
        self.pca.remap_groups(remap);
        self.xanes.remap_groups(remap);
        self.mback.remap_groups(remap);
        self.merge.remap_groups(remap);
        self.align.remap_groups(remap);
        self.difference.remap_groups(remap);
        self.selfabs.remap_groups(remap);
        self.rebin.remap_groups(remap);
        self.peak_fit.remap_groups(remap);
        self.watcher.remap_groups(remap);
        self.clean_undo.remap_groups(remap);
        self.reduction.remap_groups(remap);
        if self.feffit_tab_run.remap(remap) {
            self.feffit.clear_outcome();
        }
        for slot in &mut self.job_groups {
            *slot = match *slot {
                JobSlot::At(i) => remap.index(i).map_or(JobSlot::Removed, JobSlot::At),
                JobSlot::Changed(i) => remap.index(i).map_or(JobSlot::Removed, JobSlot::Changed),
                JobSlot::Removed => JobSlot::Removed,
            };
        }
        self.last_refit_key = self.last_refit_key.take().and_then(|(g, key)| match g {
            Some(i) => remap.index(i).map(|i| (Some(i), key)),
            None => Some((None, key)),
        });
        self.data_check_anchor = None;
        self.plot_data.mark_dirty();
    }

    /// Start `work` on the job slot (see [`crate::jobs::JobRunner::start`]),
    /// recording the group list it starts from so its results find their
    /// groups by [`job_group`](Self::job_group) when it ends.
    fn start_job<F>(&mut self, label: &str, total: usize, work: F) -> bool
    where
        F: FnOnce(&crate::jobs::JobHandle<Self>) -> crate::jobs::Apply<Self> + Send + 'static,
    {
        let started = self.jobs.start(label, total, work);
        if started {
            self.job_groups = (0..self.session.groups.len()).map(JobSlot::At).collect();
        }
        started
    }

    /// Where the group at `idx` when the running job started is now; `None`
    /// once it was removed. Labels can repeat, so a result is matched by this.
    fn job_group(&self, idx: usize) -> Option<usize> {
        self.job_groups.get(idx)?.place()
    }

    /// Where a job's result for the group at `idx` when it started goes: the
    /// group's place, unless it was removed or changed since, when the result
    /// is dropped and the change stands.
    fn job_write_back(&self, idx: usize) -> Result<usize, &'static str> {
        match self.job_groups.get(idx) {
            Some(JobSlot::At(i)) => Ok(*i),
            Some(JobSlot::Changed(_)) => Err("changed"),
            Some(JobSlot::Removed) | None => Err("removed"),
        }
    }

    /// Every change to the group at `i` goes through here, so a running job
    /// does not put back the group it started from over the change, and no
    /// window keeps a result computed from the group before.
    fn group_changed(&mut self, i: usize) {
        for slot in &mut self.job_groups {
            if *slot == JobSlot::At(i) {
                *slot = JobSlot::Changed(i);
            }
        }
        if self
            .last_refit_key
            .as_ref()
            .is_some_and(|(g, _)| *g == Some(i))
        {
            self.last_refit_key = None;
        }
        self.lcf.group_changed(i);
        self.pca.group_changed(i);
        self.xanes.group_changed(i);
        self.mback.group_changed(i);
        self.merge.group_changed(i);
        self.align.group_changed(i);
        self.difference.group_changed(i);
        self.selfabs.group_changed(i);
        self.rebin.group_changed(i);
        self.peak_fit.group_changed(i);
    }

    /// A change to group `i` that is not an edit of μ(E) nor its reduction,
    /// both of which the Edit μ(E) undo takes back with the edit: its
    /// snapshots would undo this change too, so they go.
    fn group_set_aside_edits(&mut self, i: usize) {
        self.group_changed(i);
        self.clean_undo.forget(i);
    }

    /// Apply a cleanup edit (or undo) to the current group, recording an undo
    /// snapshot for edits that actually changed the spectrum. Returns the
    /// status message; an edit that did not apply (e.g. grid too short) reads
    /// as a failure.
    fn apply_clean_action(&mut self, action: CleanAction) -> Result<String, String> {
        let Some(idx) = self
            .session
            .current
            .filter(|&i| i < self.session.groups.len())
        else {
            return Err("Load a spectrum to edit.".to_owned());
        };
        if let CleanAction::Undo = action {
            let Some(prev) = self.clean_undo.pop(idx) else {
                return Err("Nothing to undo.".to_owned());
            };
            let mut msg = format!("Undid last edit on {}.", prev.label);
            self.session.groups[idx] = prev;
            self.after_mu_edit(idx, &mut msg);
            return Ok(msg);
        }

        let g = &mut self.session.groups[idx];
        if g.mu.is_empty() {
            return Err("Load a spectrum to edit.".to_owned());
        }
        let snapshot = g.clone();
        let (changed, mut msg) = match action {
            CleanAction::AutoDeglitch(nsig) => {
                let n = feffit::xasdata::auto_deglitch(g, nsig);
                if n > 0 {
                    (true, format!("Auto deglitch: removed {n} point(s)"))
                } else {
                    (false, format!("Auto deglitch: no candidates at {nsig:.0}σ"))
                }
            }
            CleanAction::DeglitchPoint(e) => {
                let n = feffit::xasdata::deglitch_point(g, e);
                (n > 0, format!("Deglitch: removed {n} point(s)"))
            }
            CleanAction::DeglitchRange(side, e1, e2) => {
                let n = feffit::xasdata::deglitch_range(g, side, e1, e2);
                (n > 0, format!("Deglitch range: removed {n} point(s)"))
            }
            CleanAction::Trim(lo, hi) => {
                let n = feffit::xasdata::trim(g, lo, hi);
                (n > 0, format!("Trim: removed {n} point(s)"))
            }
            CleanAction::Smooth(sigma, form) => match feffit::xasdata::smooth_mu(g, sigma, form) {
                Ok(()) => (true, format!("Smoothed μ(E) (σ = {sigma:.2} eV)")),
                Err(e) => (false, format!("Smoothing skipped ({e}).")),
            },
            CleanAction::Undo => unreachable!("handled above"),
            CleanAction::AutoFind(_) | CleanAction::AutoDeglitchChecked(_) => {
                unreachable!("handled by the caller")
            }
        };

        if !changed {
            return Err(msg);
        }
        self.clean_undo.push(idx, snapshot);
        self.after_mu_edit(idx, &mut msg);
        Ok(msg)
    }

    /// Put a group tool's changes into the session: a group made is added
    /// (and becomes current), a group changed goes back at its index. The
    /// Edit μ(E) undo snapshots of a group changed no longer describe it, so
    /// they go.
    fn apply_group_changes(&mut self, changes: Vec<GroupChange>) {
        if changes.is_empty() {
            return;
        }
        for c in changes {
            match c {
                GroupChange::Add(g) => {
                    self.status.info(format!("Added {}.", g.label));
                    self.session.add_group(g);
                }
                GroupChange::Replace(i, g) => {
                    if let Some(slot) = self.session.groups.get_mut(i) {
                        *slot = g;
                        self.group_set_aside_edits(i);
                    }
                }
            }
        }
        self.edit_xmu.reset_seed();
        self.plot.set_x_markers(&[], GLITCH_MARKER);
        self.plot_data.mark_dirty();
        self.replot_active_tab();
    }

    /// An MCP reply from a group tool, with its changes put into the session.
    fn apply_group_tool(
        &mut self,
        r: Result<(String, Vec<GroupChange>), String>,
    ) -> Result<String, String> {
        let (msg, changes) = r?;
        self.apply_group_changes(changes);
        Ok(msg)
    }

    /// What follows a μ(E) edit, or its undo, once group `edited` holds the
    /// new spectrum. Any edit moves the data the glitch-candidate markers
    /// pointed at. And the edit cleared the group's derived arrays
    /// ([`XasGroup::clear_derived`]: e0, χ(k), the FTs), which left the Autobk
    /// fields at "0.0 eV" and the k/R graphs blank until the next AUTOBK run;
    /// so the current group gets the same live-preview reduction a finished
    /// Autobk parameter edit gets ([`recompute_reduction`](Self::recompute_reduction): no χ file is
    /// written), with the result's E₀ and k-point count appended to `msg`.
    fn after_mu_edit(&mut self, edited: usize, msg: &mut String) {
        self.group_changed(edited);
        self.plot.set_x_markers(&[], GLITCH_MARKER);
        if self.session.current == Some(edited)
            && let Some((e0, n)) = self.recompute_reduction()
        {
            msg.push_str(&format!(" E₀ = {e0:.2} eV, {n} k-points."));
            return;
        }
        self.plot_data.mark_dirty();
        self.replot_active_tab();
    }

    /// Preview automatic glitch candidates on the current group: switch the
    /// graph to the E-space view, mark each candidate energy, and report the
    /// count. Removes nothing — "Remove" (or the batch button) does that.
    fn auto_deglitch_find(&mut self, nsig: f64) -> Result<String, String> {
        let Some(g) = self.session.current_group() else {
            return Err("Load a spectrum to edit.".to_owned());
        };
        if g.mu.is_empty() {
            return Err("Load a spectrum to edit.".to_owned());
        }
        let energies = feffit::xasdata::find_glitches(g, nsig);
        if energies.is_empty() {
            self.plot.set_x_markers(&[], GLITCH_MARKER);
            return Ok(format!("Auto deglitch: no candidates at {nsig:.0}σ."));
        }
        // The markers are energies — show them on the E-space graph, which is
        // the Autobk tab's (the Edit μ(E) window can be driven from any tab).
        self.tab = Tab::Autobk;
        self.reduction.graph = GraphType::MuBkg;
        self.replot_graph();
        self.plot.set_x_markers(&energies, GLITCH_MARKER);
        let shown: Vec<String> = energies.iter().take(6).map(|e| format!("{e:.1}")).collect();
        let more = if energies.len() > shown.len() {
            ", …"
        } else {
            ""
        };
        Ok(format!(
            "Auto deglitch: {} candidate(s) at {} eV{more} — Remove drops them.",
            energies.len(),
            shown.join(", "),
        ))
    }

    /// Auto-deglitch every Run-target group at `nsig`; the single owner of the
    /// batch edit (the Edit-μ(E) button and the MCP `deglitch` tool both come
    /// through here). Returns `(points removed, groups changed, groups
    /// targeted)`. It drops the undo snapshots of each group it changed (they
    /// no longer describe one edit) and, on any removal, stale candidate
    /// markers, and replots.
    fn deglitch_targets(&mut self, nsig: f64) -> (usize, usize, usize) {
        let targets = self.session.run_targets();
        let mut total = 0usize;
        let mut groups = 0usize;
        for &idx in &targets {
            let Some(g) = self.session.groups.get_mut(idx) else {
                continue;
            };
            if g.mu.is_empty() {
                continue;
            }
            let n = feffit::xasdata::auto_deglitch(g, nsig);
            if n > 0 {
                total += n;
                groups += 1;
                self.group_set_aside_edits(idx);
            }
        }
        if total > 0 {
            self.plot.set_x_markers(&[], GLITCH_MARKER);
            self.plot_data.mark_dirty();
            self.replot_active_tab();
        }
        (total, groups, targets.len())
    }

    /// Auto-deglitch every group checked for Run (the batch counterpart of
    /// [`CleanAction::AutoDeglitch`], for a whole scan series in one pass).
    fn auto_deglitch_checked(&mut self, nsig: f64) -> Result<String, String> {
        let (total, groups, targeted) = self.deglitch_targets(nsig);
        if targeted == 0 {
            Err("No data to deglitch.".to_owned())
        } else if total == 0 {
            Ok(format!(
                "Auto deglitch: no candidates at {nsig:.0}σ in {targeted} group(s)."
            ))
        } else {
            Ok(format!(
                "Auto deglitch: removed {total} point(s) across {groups}/{targeted} group(s) — \
                 re-run Autobk. Undo unavailable after a batch edit.",
            ))
        }
    }

    /// Repopulate the shared plot for whichever tab is showing it. The Autobk and
    /// Feffit tabs draw different content onto one `Plot`, so every path that
    /// changes shared state from outside a tab (the Data window, the Open data
    /// loader, Edit μ(E), background AUTOBK completions, MCP calls) must replot
    /// through here: calling `replot_graph` directly while the Feffit tab is
    /// active overwrote the fit graph with the Autobk μ(E) overlay until the
    /// next Run. Tabs without the shared plot leave it alone.
    fn replot_active_tab(&mut self) {
        match self.tab {
            Tab::Autobk => self.replot_graph(),
            Tab::Feffit => self.replot_feffit(),
            Tab::Folders | Tab::FeffitTxt | Tab::Atoms | Tab::Feff => {}
        }
    }

    /// Redraw the shared plot for the active group according to the selected
    /// [`GraphType`]. Curves that need a stage not yet computed are skipped.
    /// Autobk-tab content: callers outside the Autobk tab's own controls go
    /// through [`replot_active_tab`](Self::replot_active_tab).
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
        self.replot_graph_base();
        if self.show_all_groups {
            self.overlay_other_groups();
        }
        let changed = self.plot.commit_declare();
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

    /// The single "principal" curve `(x, y)` a group contributes for `graph` — the
    /// one curve used when overlaying several groups (the same quantity
    /// [`replot_graph_base`](Self::replot_graph_base) draws as that group's main curve). `None` when the
    /// stage it needs has not been computed yet.
    fn group_principal_curve(
        g: &XasGroup,
        graph: GraphType,
        kweight: i32,
    ) -> Option<(Vec<f64>, Vec<f64>)> {
        use feffit::xasproc::mathutils::dmude as deriv;
        let kw_chi = |k: &[f64], chi: &[f64]| {
            k.iter()
                .zip(chi)
                .map(|(&kk, &c)| c * kk.powi(kweight))
                .collect()
        };
        match graph {
            GraphType::MuBkg => (!g.energy.is_empty()).then(|| (g.energy.clone(), g.mu.clone())),
            GraphType::Norm => {
                let flat = g.flat.as_ref().or(g.norm.as_ref())?;
                (!g.energy.is_empty()).then(|| (g.energy.clone(), flat.clone()))
            }
            GraphType::KChi | GraphType::ChiQ => {
                let (k, chi) = (g.k.as_ref()?, g.chi.as_ref()?);
                Some((k.clone(), kw_chi(k, chi)))
            }
            GraphType::ChiR => {
                let (r, mag) = (g.r.as_ref()?, g.chir_mag.as_ref()?);
                Some((r.clone(), mag.clone()))
            }
            GraphType::MuDeriv | GraphType::MuBkgEDeriv => (!g.energy.is_empty()
                && !g.mu.is_empty())
            .then(|| (g.energy.clone(), deriv(&g.mu, &g.energy))),
            GraphType::BkgEDeriv => {
                let bkg = g.bkg.as_ref()?;
                Some((g.energy.clone(), deriv(bkg, &g.energy)))
            }
            GraphType::BkgKDeriv => {
                let (k, chi, step) = (g.k.as_ref()?, g.chi.as_ref()?, g.edge_step?);
                let bkg_k: Vec<f64> = chi.iter().map(|&c| -step * c).collect();
                Some((k.clone(), deriv(&bkg_k, k)))
            }
            GraphType::BkgEDeriv2 => {
                let bkg = g.bkg.as_ref()?;
                let d1 = deriv(bkg, &g.energy);
                Some((g.energy.clone(), deriv(&d1, &g.energy)))
            }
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
        let cur_x: Option<Vec<f64>> = if graph.x_is_energy() {
            cur.and_then(|i| self.session.groups.get(i))
                .and_then(|g| Self::group_principal_curve(g, graph, kweight))
                .map(|(x, _)| x)
        } else {
            None
        };
        let mut j = 0usize;
        for (i, g) in self.session.groups.iter().enumerate() {
            if Some(i) == cur {
                continue;
            }
            if let Some((x, y)) = Self::group_principal_curve(g, graph, kweight) {
                if cur_x.as_deref().is_some_and(|cx| !spans_overlap(cx, &x)) {
                    continue;
                }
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
                self.plot.add_curve_with_legend(&x, &y, color, &g.label);
                j += 1;
            }
        }
    }

    /// Whether a click landing on the Autobk graph's curve `label` picked a
    /// point of the current group (its principal curve, or an auxiliary one
    /// such as the background) rather than another group's Show-all overlay.
    /// Overlays are legended by their own group's label
    /// ([`overlay_other_groups`](Self::overlay_other_groups)), so any other
    /// group's label marks one; a label the current group shares with another
    /// group is taken as the current group's own curve.
    /// Edit μ(E)'s "use clicked": the last clicked data point's energy, only
    /// when it is an energy of the group being edited — the shared plot must
    /// be showing the Autobk tab's graph (the Feffit tab draws k/R/q on the
    /// same plot) in an energy space, and the clicked curve must be the current
    /// group's, not another group's Show-all overlay.
    fn picked_energy(&self) -> Option<f64> {
        (self.tab == Tab::Autobk && self.reduction.graph.x_is_energy())
            .then(|| self.plot.last_pick())
            .flatten()
            .filter(|(label, _)| {
                !self.show_all_groups
                    || Self::pick_is_current_group(
                        &self.session.groups,
                        self.session.current,
                        label,
                    )
            })
            .map(|(_, x)| x)
    }

    fn pick_is_current_group(groups: &[XasGroup], cur: Option<usize>, label: &str) -> bool {
        let is_current = cur
            .and_then(|i| groups.get(i))
            .is_some_and(|g| g.label == label);
        is_current
            || !groups
                .iter()
                .enumerate()
                .any(|(i, g)| Some(i) != cur && g.label == label)
    }

    /// Draw the Autobk tab's own base curves for the selected graph type into the
    /// (already-cleared) shared plot. Called only by [`replot_graph`](Self::replot_graph), which then
    /// appends the Plot Data overlay.
    fn replot_graph_base(&mut self) {
        use crate::plot::{BLUE, ORANGE};

        let graph = self.reduction.graph;
        let kweight = self.reduction.kweight;
        let show_bkg = self.show_bkg;
        let Some(g) = self.session.current_group() else {
            self.plot.set_graph_title("XAFSView");
            return;
        };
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
                        .add_curve_with_legend(&g.energy, &g.mu, BLUE, &g.label);
                }
                if show_bkg && let Some(bkg) = &g.bkg {
                    self.plot
                        .add_curve_with_legend(&g.energy, bkg, ORANGE, "background");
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
                    self.plot.add_curve_with_legend(k, &y, BLUE, &g.label);
                }
            }
            GraphType::ChiR => {
                self.plot.set_graph_x_label("R (Å)");
                self.plot.set_graph_y_label("|χ(R)|", rsplot::YAxis::Left);
                if let (Some(r), Some(mag)) = (&g.r, &g.chir_mag) {
                    self.plot.add_curve_with_legend(r, mag, BLUE, &g.label);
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
                    self.plot.add_curve_with_legend(k, &y, BLUE, &g.label);
                }
                if let (Some(q), Some(re)) = (&g.q, &g.chiq_re) {
                    self.plot
                        .add_curve_with_legend(q, re, ORANGE, "Re[χ(q)] (filtered)");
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
                    self.plot
                        .add_curve_with_legend(&g.energy, &d1, BLUE, &g.label);
                    self.plot
                        .add_curve_with_legend(&g.energy, &d2, ORANGE, "XMU''");
                }
            }
            GraphType::BkgEDeriv => {
                // BKG(E)': first derivative of the background μ0(E).
                self.plot.set_graph_x_label("Energy (eV)");
                self.plot
                    .set_graph_y_label("d(BKG)/dE", rsplot::YAxis::Left);
                if let Some(bkg) = &g.bkg {
                    let d1 = deriv(bkg, &g.energy);
                    self.plot
                        .add_curve_with_legend(&g.energy, &d1, BLUE, &g.label);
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
                    self.plot.add_curve_with_legend(k, &d1, BLUE, &g.label);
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
                        .add_curve_with_legend(&g.energy, &dmu, BLUE, &g.label);
                }
                if let Some(bkg) = &g.bkg {
                    let dbkg = deriv(bkg, &g.energy);
                    self.plot
                        .add_curve_with_legend(&g.energy, &dbkg, ORANGE, "BKG(E)'");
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
                    self.plot
                        .add_curve_with_legend(&g.energy, &d2, BLUE, &g.label);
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
                        .add_curve_with_legend(&g.energy, flat, BLUE, &g.label);
                }
            }
        }
    }

    /// The Feffit tab: fit controls on the left, the data-vs-model plot filling
    /// the centre. The single editor *is* the batch configuration; "Batch…" opens
    /// the batch in a detached window. Plot Data is its own detached window
    /// (opened from the top bar / "Send to Plot Data"), independent of this graph.
    fn feffit_tab(&mut self, ui: &mut egui::Ui) {
        let mut feffit_action = None;
        // Hide Log / Load result don't map to the engine and are omitted per the
        // functional-only field rule; "Send to plot data" opens the group's Plot
        // Data overlay.
        egui::Panel::left("feffit_controls")
            .resizable(true)
            .default_size(380.0)
            .show(ui, |ui| {
                // The action rows, pinned below the scrolling form so the
                // primary Run stays visible however long the form is (the
                // Autobk tab pins its Start row the same way).
                egui::Panel::bottom("feffit_actions").show(ui, |ui| {
                    ui.add_space(4.0);
                    feffit_action = self.feffit.action_row(ui);
                    ui.add_space(2.0);
                });
                egui::CentralPanel::default().show(ui, |ui| {
                    crate::window::panel_scroll().show(ui, |ui| {
                        // `controls` hosts the Graph section's "Show all fits" checkbox
                        // (shown only for >1 group); computing the group count up front
                        // lets it gate that checkbox and this Data… row alike.
                        let n_groups = self.session.groups.len();
                        // The pinned row rendered first; don't let a None from the
                        // scrolling form overwrite its click.
                        feffit_action = self
                            .feffit
                            .controls(
                                ui,
                                &mut self.feffit_show_all_fits,
                                n_groups > 1,
                                self.feffit_tab_run.focused.and_then(|i| {
                                    self.session.groups.get(i).map(|g| (i, g.label.as_str()))
                                }),
                                self.session.current.and_then(|i| {
                                    self.session.groups.get(i).map(|g| (i, g.label.as_str()))
                                }),
                            )
                            .or(feffit_action.take());
                        // Exit sits directly below the controls (그림 1-2-2-2), no gap.
                        ui.add_space(6.0);
                        // Run fits every checked group (shared with the Autobk tab); this
                        // row shows and opens that selection.
                        if n_groups > 0 {
                            ui.horizontal(|ui| {
                                if ui
                                    .button("Data…")
                                    .on_hover_text(
                                        "Choose which groups Run fits (shared with the Autobk tab)",
                                    )
                                    .clicked()
                                {
                                    self.data_window_open = true;
                                    self.data_window_reveal = true;
                                }
                                ui.weak(format!(
                                    "{}/{n_groups} checked for Run",
                                    self.session.selected.len()
                                ));
                            });
                        }
                        ui.horizontal(|ui| {
                            // The batch — an occasional bulk op — opens in its own
                            // window (data_manager-style) so the central plot keeps
                            // the full width.
                            if ui
                                .button("Batch…")
                                .on_hover_text(
                                    "Run this fit setup against several checked groups, \
                                 in a detached window",
                                )
                                .clicked()
                            {
                                self.feffit_batch_open = true;
                            }
                        });
                    });
                });
            });
        // Draggable FT-window band, the Feffit twin of the Autobk tab's band:
        // kmin/kmax on the k / q graphs, rmin/rmax on the R graph. Shown only
        // while "Show k/R range" is on (off by default). A finished edge drag
        // writes the new bounds back onto the FT window (same as editing the
        // kmin/kmax/rmin/rmax fields); the values apply on the next Run.
        if self.feffit.show_range {
            let (min, max) = self.feffit.range_window();
            crate::plot::set_window(&mut self.plot, crate::plot::AxisWindow { min, max });
        }
        self.plot
            .set_empty_hint("No fit yet — add Feff paths and press Run.");
        egui::CentralPanel::default().show(ui, |ui| {
            crate::plot::show(&mut self.plot, ui);
        });
        if self.feffit.show_range
            && let Some(w) = crate::plot::take_window_drag(&mut self.plot)
        {
            self.feffit.set_range_window(w.min, w.max);
        }

        match feffit_action {
            Some(FeffitAction::AddPath) => self.add_feff_path(),
            Some(FeffitAction::Run) => self.run_feffit(),
            Some(FeffitAction::Replot) => self.replot_feffit(),
            Some(FeffitAction::SendToPlotData) => match self.send_feffit_to_plot_data() {
                Ok(msg) => self.status.info(msg),
                Err(e) => self.status.error(e),
            },
            Some(FeffitAction::SaveResult) => self.save_feffit_result(),
            Some(FeffitAction::LoadResult) => self.load_feffit_result(),
            Some(FeffitAction::LoadInp) => self.load_feffit_inp(),
            None => {}
        }
    }

    /// The detached "Feffit — Batch" window: the batch panel moved out of the
    /// Feffit tab's right side (the tab keeps only a "Batch…" button). Runs the
    /// Feffit tab's current config against the checked groups and tabulates /
    /// saves the results. Returns a [`BatchAction`] for app-owned disk writes.
    fn feffit_batch_window(&mut self, ctx: &egui::Context) -> Option<BatchAction> {
        if !self.feffit_batch_open {
            return None;
        }
        let mut keep_open = true;
        let mut action = None;
        crate::window::detached(
            ctx,
            "feffit_batch",
            "Feffit — Batch",
            &mut keep_open,
            [360.0, 520.0],
            |ui| {
                action =
                    self.feffit_batch
                        .panel(ui, &self.session.groups, &mut self.session.selected);
            },
        );
        self.feffit_batch_open = keep_open;
        action
    }

    /// The Fit report tab (the original's Feffit_txt): a plain-text report of
    /// the last fit.
    fn feffit_txt_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Fit report");
            ui.add_space(8.0);
            ui.weak("Text report of the last FEFFIT fit");
        });
        ui.separator();
        let report = self.feffit.report_text();
        if report.is_empty() {
            ui.weak("Run a fit on the Feffit tab to see the report.");
            if ui.button("Go to Feffit").clicked() {
                self.tab = Tab::Feffit;
            }
            return;
        }
        egui::ScrollArea::both().show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut report.as_str())
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY)
                    .desired_rows(28),
            );
        });
    }

    /// The About window (Help menu): program/version information.
    fn about_window(&mut self, ctx: &egui::Context) {
        crate::window::detached(
            ctx,
            "about",
            "About XAFSView",
            &mut self.about_open,
            [440.0, 200.0],
            |ui| {
                ui.heading("XAFSView");
                ui.label(about_version());
                ui.separator();
                ui.label(ABOUT_BLURB);
            },
        );
    }

    /// Open a dialog and add the chosen Feff path file(s) to the fit.
    fn add_feff_path(&mut self) {
        let mut dlg = rfd::FileDialog::new().add_filter("FEFF path (feffNNNN.dat)", &["dat"]);
        if let Some(dir) = &self.session.folders.atoms_dir {
            dlg = dlg.set_directory(dir);
        }
        let Some(paths) = dlg.pick_files() else {
            return;
        };
        let mut added = 0usize;
        for path in paths {
            match feffit::feffdat::FeffPath::from_path(&path) {
                Ok(fp) => {
                    let label = path
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "path".to_owned());
                    self.feffit.add_path(label, fp);
                    added += 1;
                }
                Err(e) => self.status.error(format!("Path load failed: {e}")),
            }
        }
        if added > 0 {
            self.status.info(format!("Added {added} Feff path(s)."));
        }
    }

    /// Write the batch "Save Items" files to the Results folder (the original's
    /// results folder; falls back to the data folder), reporting the outcome.
    fn write_saved_items(&mut self, files: Vec<(String, String)>) -> Result<String, String> {
        let Some(dir) = self
            .session
            .folders
            .results_dir
            .clone()
            .or_else(|| self.session.folders.data_dir.clone())
        else {
            let outcome = Err("Set a Results folder (Folders tab) before saving items.".to_owned());
            self.report_outcome(&outcome);
            return outcome;
        };
        let mut written = 0usize;
        let mut failed = 0usize;
        for (name, content) in &files {
            match write_file(&dir.join(name), content) {
                Ok(()) => written += 1,
                Err(e) => {
                    failed += 1;
                    // Per-file reason into the log; the summary line below only
                    // carries the count.
                    self.status.detail_error(format!("{name}: {e}"));
                }
            }
        }
        let extra = if failed > 0 {
            format!(" ({failed} failed)")
        } else {
            String::new()
        };
        let msg = format!("Saved {written} item file(s) to {}{extra}.", dir.display());
        let outcome = if failed > 0 { Err(msg) } else { Ok(msg) };
        self.report_outcome(&outcome);
        outcome
    }

    /// Run the FEFFIT fit on the current group's `chi(k)` and redraw.
    /// Fit the Feffit tab's current config against every group in the run set
    /// ([`Session::run_targets`]: the checked groups, or the current group when
    /// nothing is checked), writing each group's `.dat`/`.fit` transforms. Every
    /// fit runs on an independent config clone on a background job (the editor
    /// stays usable meanwhile); [`finish_feffit`] then adopts the focused fit —
    /// the current group when it is in the set, else the first target — into
    /// `self.feffit` so the tab graph shows it in detail.
    ///
    /// [`finish_feffit`]: Self::finish_feffit
    fn run_feffit(&mut self) {
        match self.feffit_run() {
            Ok(run) => self.start_feffit(run),
            Err(e) => self.status.error(e),
        }
    }

    /// The groups a Feffit run fits, each with its χ(k), or why there are none.
    fn feffit_run(&self) -> Result<FeffitRun, String> {
        let targets = self.session.run_targets();
        if targets.is_empty() {
            return Err("No group to fit — load data and run AUTOBK first.".to_owned());
        }
        let focused = match self.session.current {
            Some(c) if targets.contains(&c) => c,
            _ => targets[0],
        };
        // Snapshot each target's χ(k) for the worker; the ones without stay
        // behind as a count for the summary.
        let mut items: Vec<(usize, String, Vec<f64>, Vec<f64>)> = Vec::new();
        let mut no_chi = 0usize;
        for &idx in &targets {
            match self
                .session
                .groups
                .get(idx)
                .and_then(|g| match (&g.k, &g.chi) {
                    (Some(k), Some(chi)) => Some((g.label.clone(), k.clone(), chi.clone())),
                    _ => None,
                }) {
                Some((label, k, chi)) => items.push((idx, label, k, chi)),
                None => no_chi += 1,
            }
        }
        if items.is_empty() {
            return Err(if targets.len() == 1 {
                "No χ(k) for the group — run AUTOBK first.".to_owned()
            } else {
                format!(
                    "Feffit: fit 0/{} group(s); {no_chi} without χ(k)",
                    targets.len()
                )
            });
        }
        Ok(FeffitRun {
            focused,
            targets_len: targets.len(),
            no_chi,
            items,
        })
    }

    fn start_feffit(&mut self, run: FeffitRun) {
        let FeffitRun {
            focused,
            targets_len,
            no_chi,
            items,
        } = run;
        let template = self.feffit.config_clone();
        let total = items.len();
        let started = self.start_job("Feffit", total, move |job| {
            // Each target fits an independent clone of the config (same
            // guarantee the batch panel relies on) — including the focused one,
            // whose fitted clone the apply adopts into the editor.
            let mut fits: Vec<FeffitJobFit> = Vec::with_capacity(items.len());
            for (done, (idx, label, k, chi)) in items.into_iter().enumerate() {
                let mut cfg = template.config_clone();
                let outcome = cfg.run(&k, &chi).map(|msg| (msg, cfg));
                fits.push((idx, label, outcome));
                job.progress(done + 1);
            }
            Box::new(move |app: &mut Self| app.finish_feffit(focused, targets_len, no_chi, fits))
        });
        if !started {
            self.status.error(JOB_BUSY);
        }
    }

    /// Apply a finished Feffit job: adopt the focused fit into the editor,
    /// write each fitted group's `.dat`/`.fit` transforms, rebuild the overlay
    /// list, and report the summary.
    fn finish_feffit(
        &mut self,
        focused: usize,
        targets_len: usize,
        no_chi: usize,
        fits: Vec<FeffitJobFit>,
    ) {
        // The focused fit is this run's or none, also when the focused group has
        // no χ(k) and is never run.
        self.feffit.clear_outcome();
        self.feffit_tab_run = TabRunFits::default();
        let mut fit_ok = 0usize;
        let mut saved = 0usize;
        let mut first_err: Option<String> = None;
        // For a single-target run, keep the original detailed status (fit summary
        // plus the write outcome); a multi-target run summarises counts.
        let mut focused_msg = String::new();
        // For an MCP reply: what each group's fit came to, with its report.
        let mut told: Vec<String> = Vec::new();
        let mut dropped = 0usize;
        let stems = crate::chi_io::distinct_stems(
            fits.iter().map(|(_, label, _)| label.as_str()),
            crate::chi_io::FEFFIT_STEM,
        );
        for ((idx, label, outcome), stem) in fits.into_iter().zip(stems) {
            let Some(idx_now) = self.job_group(idx) else {
                dropped += 1;
                let m = format!("{label}: group removed while Feffit ran — its fit was dropped");
                self.status.detail_error(m.clone());
                told.push(m);
                continue;
            };
            match outcome {
                Ok((mut msg, cfg)) => {
                    fit_ok += 1;
                    let report = cfg.report_text();
                    // The data .dat files always write; "Only FT" has no model,
                    // so output_pairs omits the .fit files. Keep a plot snapshot
                    // for the overlay (owned, so the write + push don't clash).
                    let plot = cfg.plot().cloned();
                    if idx == focused {
                        self.feffit_tab_run.focused = Some(idx_now);
                        // The fit ran on a clone; adopt its result (and its
                        // freshness snapshot — the stale badge stays correct
                        // even if the config was edited while the fit ran).
                        self.feffit.adopt_run(cfg);
                    }
                    if let Some(plot) = plot {
                        match self.write_feffit_outputs(&plot, &stem, idx_now) {
                            Ok(n) => {
                                saved += 1;
                                msg.push_str(&format!(" · saved {n} .dat/.fit files"));
                            }
                            Err(e) => {
                                // The fit succeeded but its files did not land —
                                // classify the run as failed.
                                let m = format!(".dat/.fit not written: {e}");
                                self.status.detail_error(format!("{label}: {m}"));
                                msg.push_str(&format!(" · {m}"));
                                first_err.get_or_insert(m);
                            }
                        }
                        self.feffit_tab_run
                            .fits
                            .push((idx_now, label.clone(), plot));
                    }
                    told.push(if report.is_empty() {
                        format!("{label}: {msg}")
                    } else {
                        format!("{label}: {msg}\n\n{}", report.trim_end())
                    });
                    if idx == focused {
                        focused_msg = msg;
                    }
                }
                Err(e) => {
                    // Per-group reason into the log; the summary line below
                    // only carries the first error.
                    let m = format!("{label}: {e}");
                    self.status.detail_error(m.clone());
                    told.push(m);
                    first_err.get_or_insert(e);
                }
            }
        }
        let failed = first_err.is_some() || (targets_len > 1 && no_chi > 0) || dropped > 0;
        let msg = if targets_len == 1 {
            if fit_ok == 1 {
                focused_msg
            } else {
                first_err.clone().unwrap_or_else(|| {
                    if dropped > 0 {
                        "Feffit: the group was removed while it ran — its fit was dropped."
                    } else {
                        "No χ(k) for the group — run AUTOBK first."
                    }
                    .to_owned()
                })
            }
        } else {
            let mut m = format!(
                "Feffit: fit {fit_ok}/{targets_len} group(s); saved {saved} .dat/.fit set(s)"
            );
            if no_chi > 0 {
                m.push_str(&format!("; {no_chi} without χ(k)"));
            }
            if dropped > 0 {
                m.push_str(&format!("; {dropped} dropped (group list changed)"));
            }
            if let Some(e) = &first_err {
                m.push_str(&format!("; first error: {e}"));
            }
            m
        };
        // Answer a parked MCP run_fit with every group by name, after the
        // summary line when there were several.
        if let Some(reply) = self.mcp_job_reply.take() {
            if targets_len > 1 {
                told.insert(0, msg.clone());
            }
            let text = told.join("\n\n");
            let _ = reply.send(if failed || fit_ok == 0 {
                Err(text)
            } else {
                Ok(text)
            });
        }
        if failed || fit_ok == 0 {
            self.status.error(msg);
        } else {
            self.status.info(msg);
        }
        // Show the whole batch at once when several were fit (AUTOBK parity).
        if targets_len > 1 {
            self.feffit_show_all_fits = true;
        }
        self.replot_feffit();
    }

    /// The batch panel's "Run all" on the background-job slot: fit each checked
    /// group with the Feffit tab's current config on the worker
    /// ([`feffit_batch::compute_runs`]), then adopt the runs on the main thread
    /// (`set_runs` marks the graph overlay dirty; the app replots it).
    ///
    /// [`feffit_batch::compute_runs`]: crate::feffit_batch::compute_runs
    fn start_feffit_batch(&mut self) -> bool {
        // The batch is the session's checked-for-Run set; "Run all" is disabled
        // while it is empty, so the current-group fallback of run_targets never
        // widens it here.
        let idxs = self.session.run_targets();
        if idxs.is_empty() {
            return false;
        }
        let groups = self.session.groups.clone();
        let template = self.feffit.config_clone();
        let total = idxs.len();
        let started = self.start_job("Feffit batch", total, move |job| {
            let runs = crate::feffit_batch::compute_runs(idxs, &groups, &template, &|done| {
                job.progress(done)
            });
            Box::new(move |app: &mut Self| {
                let job_groups = &app.job_groups;
                let (total, errors, dropped) = app
                    .feffit_batch
                    .set_runs(runs, |idx| job_groups.get(idx)?.place());
                let mut msg = format!("Feffit batch: fit {}/{total} group(s).", total - errors);
                if dropped > 0 {
                    msg.push_str(&format!(
                        " {dropped} dropped: the group was removed while it ran."
                    ));
                }
                // Answer a parked MCP feffit_batch run_all with the summary and
                // the results table.
                if let Some(reply) = app.mcp_job_reply.take() {
                    let table = app
                        .feffit_batch
                        .state_text(&app.session.groups, &app.session.selected);
                    let text = format!("{msg}\n{table}");
                    let _ = reply.send(if errors > 0 { Err(text) } else { Ok(text) });
                }
                if errors > 0 {
                    app.status.error(msg);
                } else {
                    app.status.info(msg);
                }
            })
        });
        if !started {
            self.status.error(JOB_BUSY);
        }
        started
    }

    /// Redraw the shared plot with the last fit's data vs model in the selected
    /// space/part.
    fn replot_feffit(&mut self) {
        // The Feffit tab's own graph: the focused fit's data-vs-model base curves,
        // plus every batch run overlaid after a Feffit batch (like Multiple_data
        // on Autobk). Plot Data is a separate window now and draws its loaded files
        // onto its own graph.
        self.plot.clear_curves();
        self.replot_feffit_base();
        // The Feffit-tab "Show all fits" overlay (AUTOBK "Show all groups" twin):
        // every group fitted by the last tab Run.
        if self.feffit_show_all_fits {
            self.overlay_tab_run_fits();
        }
        if self.feffit_batch.show_on_graph() {
            self.overlay_feffit_runs();
        }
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
            self.feffit_tab_run.focused,
            self.feffit_batch.runs_with_plots(),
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
            self.feffit_tab_run.focused,
            self.feffit_tab_run
                .fits
                .iter()
                .map(|(i, l, p)| (*i, l.as_str(), p)),
        );
    }

    /// Overlay a set of fits `(group index, label, plot)` onto the shared Feffit
    /// graph in the selected `space`/`part`, each in a palette colour and
    /// legended by label. The `focused` group is skipped — its base curves are
    /// already drawn. Shared
    /// by the tab-Run overlay ([`overlay_tab_run_fits`](Self::overlay_tab_run_fits)) and the batch overlay
    /// ([`overlay_feffit_runs`](Self::overlay_feffit_runs)).
    fn overlay_fit_plots<'a>(
        plot: &mut crate::plot::Plot,
        space: crate::feffit_ui::PlotSpace,
        part: crate::feffit_ui::PlotPart,
        focused: Option<usize>,
        runs: impl Iterator<Item = (usize, &'a str, &'a FeffitPlot)>,
    ) {
        let mut j = 0usize;
        for (label, p) in unfocused_runs(focused, runs) {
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
    /// (already-cleared) shared plot. Called only by [`replot_feffit`](Self::replot_feffit), which
    /// then appends the Plot Data overlay.
    fn replot_feffit_base(&mut self) {
        use crate::feffit_ui::PlotSpace;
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
        let title = self.feffit_fit_label().unwrap_or("Feffit").to_owned();
        self.plot.set_graph_title(title);
        let has_model = p.has_model;

        // K+Q: kʷ·χ(k) and χ(q) overlaid on the shared Å⁻¹ axis (four curves).
        if space == PlotSpace::KQ {
            let ((kx, kd, km), (qx, qd, qm)) = p.kq_series(part);
            let (xl, yl) = crate::feffit_ui::space_labels(space, part);
            self.plot.set_graph_x_label(xl);
            self.plot.set_graph_y_label(yl, rsplot::YAxis::Left);
            // Legend each focused curve with the group name (like the overlaid
            // fits), keeping the k/q + data/fit qualifier to tell the four apart.
            let (dk, mk, dq, mq) = match self.feffit_fit_label() {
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
        let (data_legend, model_legend) = match self.feffit_fit_label() {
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

    /// Label of the group the Feffit tab's detailed fit belongs to.
    fn feffit_fit_label(&self) -> Option<&str> {
        let idx = self.feffit_tab_run.focused?;
        self.session.groups.get(idx).map(|g| g.label.as_str())
    }

    /// Hand the last Feffit fit's data + model curves to the Plot Data panel
    /// (the Feffit form's "Send to plot data" and MCP `plot_data` "send_fit"),
    /// in the currently-selected space. Returns the status message to show.
    fn send_feffit_to_plot_data(&mut self) -> Result<String, String> {
        let fit = self.feffit_fit_overlay()?;
        Ok(self.send_to_plot_data(fit))
    }

    fn send_to_plot_data(&mut self, fit: SentFit) -> String {
        self.plot_data.set_fit_overlay(
            fit.label,
            fit.item,
            fit.x,
            fit.data,
            fit.model,
            fit.kweight,
        );
        // Pop the Plot Data window so the sent fit is visible right away.
        self.plot_data.open();
        "Sent the Feffit fit (data + model) to Plot Data.".to_owned()
    }

    /// The Feffit fit as Send to Plot Data sends it.
    fn feffit_fit_overlay(&self) -> Result<SentFit, String> {
        let label = match self.feffit_fit_label() {
            Some(g) => format!("Feffit fit — {g}"),
            None => "Feffit fit".to_owned(),
        };
        let (space, part) = self.feffit.plot_selection();
        let Some(p) = self.feffit.plot() else {
            return Err("Run Feffit first, then send it to Plot Data.".to_owned());
        };
        let has_model = p.has_model;
        // Plot Data's own graph owns the axis labels; the fit's own labels are
        // dropped — it is drawn on top of the loaded files on that window's axes.
        let (x, data_y, model_y, _xlabel, _ylabel) = p.series(space, part);
        // "Only FT" has no model — send an empty model so Plot Data draws data alone.
        let model_y = if has_model { model_y } else { Vec::new() };
        // The series goes over as the matching .fit graph item, so Plot Data
        // labels its axes for that space and, for k-space (kʷ·χ(k) at the fit's
        // k-weight), re-weights to its own G_kweight. The K+Q selection sends
        // the k series.
        use crate::feffit_ui::PlotSpace;
        let item = match space {
            PlotSpace::K | PlotSpace::KQ => crate::plot_files::GraphItem::FitK,
            PlotSpace::R => crate::plot_files::GraphItem::FitR,
            PlotSpace::Q => crate::plot_files::GraphItem::FitQ,
        };
        Ok(SentFit {
            label,
            item,
            x,
            data: data_y,
            model: model_y,
            kweight: p.kweight,
        })
    }

    /// Save the current fit report to a text file (the original's "Save result").
    fn save_feffit_result(&mut self) {
        if self.feffit.report_text().is_empty() {
            self.status
                .error("Run a fit first — there is no result to save.");
            return;
        }
        let stem = self.feffit_fit_label().unwrap_or("feffit").to_owned();
        let mut dlg = rfd::FileDialog::new()
            .add_filter("Text", &["txt", "log", "out"])
            .set_file_name(format!("{stem}.txt"));
        if let Some(dir) = self
            .session
            .folders
            .feffit_dir
            .clone()
            .or_else(|| self.session.folders.results_dir.clone())
        {
            dlg = dlg.set_directory(dir);
        }
        let Some(path) = dlg.save_file() else {
            self.status.info("Save result cancelled.");
            return;
        };
        // The outcome is on the status line.
        let _ = self.save_feffit_result_to(&path);
    }

    /// Write the fit report to `path`, reporting the outcome on the status line
    /// and returning it (the Save result dialog and MCP `feffit_file`).
    fn save_feffit_result_to(&mut self, path: &std::path::Path) -> Result<String, String> {
        let text = self.feffit.report_text();
        let outcome = if text.is_empty() {
            Err("Run a fit first — there is no result to save.".to_owned())
        } else {
            std::fs::write(path, text)
                .map(|()| format!("Saved fit result to {}", path.display()))
                .map_err(|e| format!("Could not save result: {e}"))
        };
        self.report_outcome(&outcome);
        outcome
    }

    /// Load a saved result/text file into the Feffit pop-up viewer ("Load result").
    fn load_feffit_result(&mut self) {
        let mut dlg =
            rfd::FileDialog::new().add_filter("Text", &["txt", "log", "out", "fit", "dat"]);
        if let Some(dir) = self
            .session
            .folders
            .feffit_dir
            .clone()
            .or_else(|| self.session.folders.results_dir.clone())
        {
            dlg = dlg.set_directory(dir);
        }
        let Some(path) = dlg.pick_file() else {
            self.status.info("Load result cancelled.");
            return;
        };
        // The outcome is on the status line.
        let _ = self.load_feffit_result_from(&path);
    }

    /// Show `path`'s text in the Feffit pop-up viewer, reporting the outcome on
    /// the status line and returning it (the Load result dialog and MCP
    /// `feffit_file`).
    fn load_feffit_result_from(&mut self, path: &std::path::Path) -> Result<String, String> {
        let outcome = match feffit::textio::read_to_string_lenient(path) {
            Ok(content) => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "result".to_owned());
                self.feffit.show_text(format!("Loaded: {name}"), content);
                Ok(format!("Loaded result from {}", path.display()))
            }
            Err(e) => Err(format!("Could not load result: {e}")),
        };
        self.report_outcome(&outcome);
        outcome
    }

    /// Import a UWXAFS `feffit.inp`: parse it, apply its FT windows / fit mode /
    /// user functions / variables to the Feffit tab, then load each path's
    /// `feffNNNN.dat` (resolved relative to the `.inp`, falling back to the Atoms
    /// folder by file name) with its per-parameter expression overrides.
    fn load_feffit_inp(&mut self) {
        let mut dlg = rfd::FileDialog::new().add_filter("Feffit input", &["inp"]);
        if let Some(dir) = self
            .session
            .folders
            .feffit_dir
            .clone()
            .or_else(|| self.session.folders.sub_base.clone())
        {
            dlg = dlg.set_directory(dir);
        }
        let Some(path) = dlg.pick_file() else {
            self.status.info("Load inp cancelled.");
            return;
        };
        // The outcome is on the status line.
        let _ = self.load_feffit_inp_from(&path);
    }

    /// Import the `feffit.inp` at `path` (see [`load_feffit_inp`]), reporting
    /// the outcome on the status line and returning it — `Err` when the file
    /// does not read or a path file is missing (the rest is still applied).
    ///
    /// [`load_feffit_inp`]: Self::load_feffit_inp
    fn load_feffit_inp_from(&mut self, path: &std::path::Path) -> Result<String, String> {
        let content = match feffit::textio::read_to_string_lenient(path) {
            Ok(c) => c,
            Err(e) => {
                let outcome = Err(format!("Could not read inp: {e}"));
                self.report_outcome(&outcome);
                return outcome;
            }
        };

        let inp = crate::feffit_ui::parse_feffit_inp(&content);
        let nvars = inp.vars.len();
        let npaths = inp.paths.len();
        let base = path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_default();
        let unresolved = match self.feffit.apply_inp(&inp) {
            Ok(unresolved) => unresolved,
            Err(e) => {
                let outcome = Err(format!("Did not load {}: {e}.", path.display()));
                self.report_outcome(&outcome);
                return outcome;
            }
        };

        let mut loaded = 0usize;
        let mut missing = 0usize;
        for ip in &inp.paths {
            let candidate = base.join(ip.file.replace('\\', "/"));
            let resolved = if candidate.exists() {
                Some(candidate)
            } else {
                // Fall back to the Atoms folder, matched by file name.
                candidate
                    .file_name()
                    .and_then(|name| {
                        self.session
                            .folders
                            .atoms_dir
                            .as_ref()
                            .map(|d| d.join(name))
                    })
                    .filter(|p| p.exists())
            };
            match resolved.and_then(|p| {
                feffit::feffdat::FeffPath::from_path(&p)
                    .ok()
                    .map(|fp| (p, fp))
            }) {
                Some((p, fp)) => {
                    let label = p
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| format!("path{}", ip.number));
                    self.feffit.add_inp_path(label, fp, ip);
                    loaded += 1;
                }
                None => {
                    missing += 1;
                    // Per-path reason into the log; the summary line below only
                    // carries the count.
                    self.status
                        .detail_error(format!("{}: feff path file not found", ip.file));
                }
            }
        }

        self.replot_active_tab();
        let unresolved = if unresolved.is_empty() {
            String::new()
        } else {
            format!(
                " Guess start value not evaluable, set to 0: {}.",
                unresolved.join(", ")
            )
        };
        let outcome = if missing == 0 {
            Ok(format!(
                "Loaded inp: {nvars} variable(s), {loaded}/{npaths} path(s).{unresolved}"
            ))
        } else {
            Err(format!(
                "Loaded inp: {nvars} variable(s), {loaded}/{npaths} path(s) ({missing} file(s) not found).{unresolved}"
            ))
        };
        self.report_outcome(&outcome);
        outcome
    }

    /// The compact current-group selector in the Autobk sidebar: a combo to
    /// switch the active spectrum inline (the most frequent action during
    /// reduction) plus a "Data…" button that opens the full [`data_manager_window`]
    /// (the loaded-group list + Add + Clear all). Returns `true` when the
    /// selection changed (caller replots).
    ///
    /// [`data_manager_window`]: Self::data_manager_window
    fn current_group_selector(&mut self, ui: &mut egui::Ui) -> bool {
        let n = self.session.groups.len();
        let mut changed = false;
        ui.horizontal(|ui| {
            let name = form::label(ui, INFO_LABEL_W, "Group");
            let current = self.session.current;
            let text = current
                .and_then(|i| self.session.groups.get(i))
                .map(|g| g.label.as_str())
                .unwrap_or("— no data —");
            let mut select = None;
            egui::ComboBox::from_id_salt("current_group_combo")
                .selected_text(text)
                .width(180.0)
                .show_ui(ui, |ui| {
                    for (i, g) in self.session.groups.iter().enumerate() {
                        if ui.selectable_label(current == Some(i), &g.label).clicked() {
                            select = Some(i);
                        }
                    }
                })
                .response
                .labelled_by(name.id);
            if let Some(i) = select {
                self.session.current = Some(i);
                changed = true;
            }
            if ui
                .button(format!("Data… ({n})"))
                .on_hover_text("Open the data manager: add, remove, clear, or check groups for Run")
                .clicked()
            {
                self.data_window_open = true;
                self.data_window_reveal = true;
            }
        });
        // The shared Run scope, so it is visible without opening the Data window.
        // (The graph-display toggles — Show all groups / Stacking / Show background
        // — moved to the Autobk tab's "Graph" box, mirroring the Feffit panel.)
        if n > 0 {
            ui.weak(format!(
                "{}/{n} checked for Run",
                self.session.selected.len()
            ));
        }
        changed
    }

    /// The detached "Data" window: the loaded-group manager moved out of the
    /// Autobk sidebar (which keeps only the compact [`current_group_selector`]).
    /// Hosts "Add data files…", every loaded group as a click-to-select row with
    /// a ✕ to remove it, and "Clear all". Groups are otherwise append-only, so
    /// this is the one place to add, switch, or drop them. Returns `true` when
    /// the selection changed (caller replots).
    ///
    /// [`current_group_selector`]: Self::current_group_selector
    fn data_manager_window(&mut self, ctx: &egui::Context) -> bool {
        if !self.data_window_open {
            return false;
        }
        let mut keep_open = true;
        let mut changed = false;
        let mut add_clicked = false;
        let reveal = self.data_window_reveal;
        // Own panel layout: the group list fills the window, so Add + the
        // checked-count row go in a top panel and "Clear all" in a pinned footer
        // (in one flow the list pushed "Clear all" past the viewport edge).
        crate::window::detached_panels(
            ctx,
            "data_manager",
            "Data",
            &mut keep_open,
            [320.0, 420.0],
            |ui| {
                let n = self.session.groups.len();
                let current = self.session.current;
                let sel_count = self.session.selected.len();
                // Snapshot the checked state so the row loop can read it while
                // iterating `groups` (a distinct field); mutations are deferred.
                let checked: Vec<bool> = (0..n).map(|i| self.session.is_selected(i)).collect();
                let mut select = None;
                let mut remove = None;
                let mut toggle = None;
                let mut select_all = false;
                let mut clear_sel = false;
                let mut clear_all = false;
                let mut revealed = false;
                let mut move_up = None;
                egui::Panel::top("data_manager_header").show(ui, |ui| {
                    // ADD opens the Plot Data-style staging picker (needs an open
                    // import for the column mapping); same affordance as Plot Data.
                    if ui
                        .button("Add data files…")
                        .on_hover_text("Stage several raw scan files, then build μ(E) for each")
                        .clicked()
                    {
                        add_clicked = true;
                    }
                    if n > 0 {
                        ui.separator();
                        // The shared "selected file list": which groups each tab's
                        // Run (Autobk reduce / Feffit fit) acts on. Check none →
                        // Run falls back to the current group.
                        ui.horizontal(|ui| {
                            ui.strong(format!("{sel_count} of {n} checked for Run"));
                            if ui.small_button("All").clicked() {
                                select_all = true;
                            }
                            if ui.small_button("None").clicked() {
                                clear_sel = true;
                            }
                        });
                        // Series order — the in-situ map's row order and the
                        // order batches run in (the BL10C file list's Up /
                        // Down): moves the highlighted (current) group.
                        ui.horizontal(|ui| {
                            ui.label("Move current");
                            let cur = current.filter(|&c| c < n);
                            if ui
                                .add_enabled(cur.is_some_and(|c| c > 0), egui::Button::new("▲ Up"))
                                .on_hover_text("Move the current group one row up")
                                .clicked()
                            {
                                move_up = Some(true);
                            }
                            if ui
                                .add_enabled(
                                    cur.is_some_and(|c| c + 1 < n),
                                    egui::Button::new("▼ Down"),
                                )
                                .on_hover_text("Move the current group one row down")
                                .clicked()
                            {
                                move_up = Some(false);
                            }
                        });
                    }
                });
                if n == 0 {
                    egui::CentralPanel::default().show(ui, |ui| {
                        ui.weak("No data — open a file, then Add data files.");
                    });
                    return;
                }
                crate::window::fill_with_footer(
                    ui,
                    "data_manager",
                    self,
                    |_, ui| {
                        if ui.button("Clear all").clicked() {
                            clear_all = true;
                        }
                    },
                    |s, ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("data_manager_list")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for (i, g) in s.session.groups.iter().enumerate() {
                                    ui.push_id(i, |ui| {
                                        ui.horizontal(|ui| {
                                            if crate::widgets::delete_box(ui)
                                                .on_hover_text("Remove this data")
                                                .clicked()
                                            {
                                                remove = Some(i);
                                            }
                                            let mut on = checked[i];
                                            if ui
                                                .checkbox(&mut on, "")
                                                .on_hover_text(
                                                    "Include this group in Run — shift-click \
                                                     checks/unchecks the whole range from the \
                                                     last clicked row",
                                                )
                                                .changed()
                                            {
                                                toggle = Some((i, on));
                                            }
                                            if (g.data_type, g.normalized)
                                                != (feffit::xasdata::DataType::Mu, false)
                                            {
                                                ui.weak(crate::data_type_ui::describe(g));
                                            }
                                            let row =
                                                ui.selectable_label(current == Some(i), &g.label);
                                            if reveal && current == Some(i) {
                                                row.scroll_to_me(Some(egui::Align::Center));
                                                revealed = true;
                                            }
                                            if row.clicked() {
                                                select = Some(i);
                                            }
                                        });
                                    });
                                }
                            });
                    },
                );
                if revealed {
                    self.data_window_reveal = false;
                }
                if clear_all {
                    self.clear_groups();
                    changed = true;
                }
                // Apply the row/scope actions after the read-only iteration above.
                if select_all {
                    self.session.select_all();
                    changed = true;
                }
                if clear_sel {
                    self.session.clear_selected();
                    changed = true;
                }
                if let Some((i, on)) = toggle {
                    // Shift extends the clicked checkbox's new state over the
                    // inclusive range from the anchor (select_index_list's
                    // convention, as a checkbox: shift-uncheck clears a range).
                    let shift = ui.input(|inp| inp.modifiers.shift);
                    match (shift, self.data_check_anchor) {
                        (true, Some(a)) if a < n => {
                            for j in a.min(i)..=a.max(i) {
                                self.session.set_selected(j, on);
                            }
                        }
                        _ => {
                            self.session.set_selected(i, on);
                            self.data_check_anchor = Some(i);
                        }
                    }
                    changed = true;
                }
                if let Some(i) = select {
                    self.session.current = Some(i);
                    changed = true;
                }
                if let Some(i) = remove {
                    self.remove_group(i);
                    changed = true;
                }
                if let (Some(up), Some(c)) = (move_up, self.session.current)
                    && self.move_group(c, up)
                {
                    // Keep the moved row in view.
                    self.data_window_reveal = true;
                    changed = true;
                }
            },
        );
        self.data_window_open = keep_open;
        if add_clicked {
            self.open_new_file(ctx);
        }
        changed
    }

    /// The Autobk tab: import + reduction controls on the left, plot on the right.
    fn autobk_tab(&mut self, ui: &mut egui::Ui) {
        let mut open_clicked = false;
        let mut start_clicked = false;
        let mut edit_clicked = false;
        let mut multi_autobk_clicked = false;
        let mut theory_pick = false;
        let mut theory_clear = false;
        let mut change = ControlsChange::default();

        // μ(E)-dependent actions (Autobk Start, Edit μ(E)) need a real spectrum,
        // not a directly-loaded χ(k) group.
        let has_mu = self
            .session
            .current_group()
            .is_some_and(|g| !g.mu.is_empty());
        // "Autobk Start" can run even before Calc XMU: with a file open but no
        // μ(E) yet, it builds μ(E) first (auto Calc XMU) so one click does the
        // whole reduction. Edit μ(E) keeps the stricter `has_mu` gate — it edits
        // an existing spectrum, so there is nothing to auto-build.
        let start_autocalc = !has_mu && self.import.as_ref().is_some_and(|i| !i.is_built());
        let can_start = has_mu || start_autocalc;
        let current = self.session.current;
        self.reduction
            .follow_current(current.zip(self.session.current_group().map(|g| g.label.as_str())));
        let data_file = self
            .session
            .current_group()
            .and_then(|g| g.filename.as_ref())
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned());
        let theory_name = self.reduction.theory.as_ref().map(|t| t.name.clone());

        egui::Panel::left("autobk_controls")
            .resizable(true)
            // Wide enough for the two-column parameter form at its natural
            // width: the panel no longer grows to fit it (see
            // `window::panel_scroll`).
            .default_size(460.0)
            .show(ui, |ui| {
                // The action row, pinned below the scrolling form so the
                // primary Start stays visible however long the form is.
                // Wrapped: at a narrow panel width the buttons flow onto a
                // second row instead of clipping.
                egui::Panel::bottom("autobk_actions").show(ui, |ui| {
                    ui.add_space(4.0);
                    use crate::widgets::{self, ROW_BTN};
                    ui.horizontal_wrapped(|ui| {
                        if widgets::action(ui, "Open New file", ROW_BTN)
                            .on_hover_text(
                                "Open the raw-scan loader: stage files, set columns, \
                                 then Autobk Start builds μ(E) for each and reduces.",
                            )
                            .clicked()
                        {
                            open_clicked = true;
                        }
                        let start = widgets::primary(ui, "Autobk Start", ROW_BTN, can_start);
                        let start = if start_autocalc {
                            start.on_hover_text("No μ(E) yet — builds it, then AUTOBK")
                        } else {
                            start
                        };
                        if start.clicked() {
                            start_clicked = true;
                        }
                        if widgets::action_enabled(ui, "Edit μ(E)", ROW_BTN, has_mu).clicked() {
                            edit_clicked = true;
                        }
                        // Batch reduce: normalize → AUTOBK → FT every loaded
                        // group and save each χ(k)/χ(R) (moved here from the
                        // former "Multiple_data" menu).
                        let many = self.session.groups.len() > 1;
                        if widgets::action_enabled(ui, "Multiple AUTOBK", ROW_BTN, many)
                            .on_hover_text(
                                "Reduce every loaded group and save each \
                                 χ(k)/χ(R) file",
                            )
                            .clicked()
                        {
                            multi_autobk_clicked = true;
                        }
                    });
                    ui.add_space(2.0);
                });
                egui::CentralPanel::default().show(ui, |ui| {
                    crate::window::panel_scroll().show(ui, |ui| {
                        ui.heading("Autobk");

                        // --- Data: active group, per-group info, loading mode ---
                        // Compact current-group selector; the full loaded-group
                        // manager (add / remove / clear) lives in the detached
                        // "Data" window opened from here. A switch repopulates the
                        // plot (deferred to `group_switched` below so the replot is
                        // not called from inside the box closure).
                        let mut group_switched = false;
                        rsplot::widget::form::group(ui, |ui| {
                            ui.strong("Data");
                            group_switched = self.current_group_selector(ui);

                            let mut renamed = false;
                            // info rows: Title (group label) / Data File / Theory —
                            // form rows with a fixed label column (QFormLayout
                            // look): the field grows with the panel.
                            ui.horizontal(|ui| {
                                let name = form::label(ui, INFO_LABEL_W, "Title");
                                match self.session.current_group_mut() {
                                    Some(g) => {
                                        // The label is the graph title and the
                                        // group's legend entry; redraw as it is
                                        // typed so the plot never shows the old name.
                                        if ui
                                            .add(
                                                egui::TextEdit::singleline(&mut g.label)
                                                    .desired_width(ui.available_width()),
                                            )
                                            .labelled_by(name.id)
                                            .changed()
                                        {
                                            change.replot = true;
                                            renamed = true;
                                        }
                                    }
                                    None => {
                                        ui.weak("— no data —");
                                    }
                                }
                            });
                            if renamed && let Some(i) = self.session.current {
                                self.group_set_aside_edits(i);
                            }
                            ui.horizontal(|ui| {
                                form::label(ui, INFO_LABEL_W, "Data File");
                                match &data_file {
                                    Some(name) => {
                                        ui.monospace(name.as_str());
                                    }
                                    None => {
                                        ui.weak("—");
                                    }
                                }
                            });
                            ui.horizontal(|ui| {
                                let name = form::label(ui, INFO_LABEL_W, "Output file");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.reduction.output_file)
                                        .hint_text("(auto)")
                                        .desired_width(ui.available_width()),
                                )
                                .labelled_by(name.id)
                                .on_hover_text(
                                    "AUTOBK Start writes <stem>k.chi (χ(k)) and \
                                     <stem>r.chi (χ(R)) into the Autobk folder",
                                );
                            });
                            ui.horizontal(|ui| {
                                form::label(ui, INFO_LABEL_W, "Theory");
                                if ui
                                    .button("Load…")
                                    .on_hover_text(
                                        "FEFF chi.dat χ(k) standard that constrains \
                                         the AUTOBK background (k_std/chi_std)",
                                    )
                                    .clicked()
                                {
                                    theory_pick = true;
                                }
                                match &theory_name {
                                    Some(name) => {
                                        ui.monospace(name.as_str());
                                        if crate::widgets::delete_box(ui).clicked() {
                                            theory_clear = true;
                                        }
                                    }
                                    None => {
                                        ui.weak("(none)");
                                    }
                                }
                            });
                        }); // end Data box
                        if group_switched {
                            self.replot_graph();
                        }

                        // The reading-format column chooser moved out of here into
                        // the detached "Open data" window (see `open_data_window`),
                        // so "Open New file" opens an in-app browser + chooser
                        // instead of an OS dialog + inline panel.

                        // --- Autobk parameters (already wrapped in its own group) -
                        let panel = self.reduction.controls(ui, self.session.current_group());
                        change = ControlsChange {
                            replot: change.replot || panel.replot,
                            ..panel
                        };

                        // --- Graph: graph type + comparison-overlay display options
                        // (Feffit's panel gathers its graph controls the same way).
                        rsplot::widget::form::group(ui, |ui| {
                            ui.strong("Graph");
                            let n = self.session.groups.len();
                            ui.horizontal(|ui| {
                                let name = ui.label("Graph type");
                                egui::ComboBox::from_id_salt("autobk_graph")
                                    .selected_text(self.reduction.graph.label())
                                    .show_ui(ui, |ui| {
                                        for g in GraphType::ALL {
                                            if ui
                                                .selectable_value(
                                                    &mut self.reduction.graph,
                                                    g,
                                                    g.label(),
                                                )
                                                .clicked()
                                            {
                                                change.replot = true;
                                            }
                                        }
                                    })
                                    .response
                                    .labelled_by(name.id);
                            });
                            // Overlay every loaded group's curve for this graph type.
                            if n > 1
                                && ui
                                    .checkbox(&mut self.show_all_groups, "Show all groups")
                                    .on_hover_text(
                                        "Overlay every loaded group's curve for this \
                                         graph type, not just the selected one",
                                    )
                                    .changed()
                            {
                                change.replot = true;
                            }
                            // Waterfall the overlays (Plot Data's "Stacking"); only
                            // shown once the overlays are on screen, since it offsets
                            // those curves.
                            if n > 1
                                && self.show_all_groups
                                && ui
                                    .add(
                                        egui::Slider::new(&mut self.stack, 0.0..=5.0)
                                            .text("Stacking"),
                                    )
                                    .on_hover_text(
                                        "Vertically offset each comparison overlay so \
                                         stacked curves don't overlap (the focused group \
                                         stays at the baseline)",
                                    )
                                    .changed()
                            {
                                change.replot = true;
                            }
                            // The Autobk-computed background μ₀(E) is only drawn in
                            // the μ(E)+background view, so its toggle is offered there.
                            if self.reduction.graph == GraphType::MuBkg
                                && ui
                                    .checkbox(&mut self.show_bkg, "Show background")
                                    .on_hover_text(
                                        "Hide the Autobk-computed background μ₀(E) to \
                                         see only the raw μ(E) data files",
                                    )
                                    .changed()
                            {
                                change.replot = true;
                            }
                            // Reveal the draggable FT-window band on the kʷ·χ(k)
                            // (kmin/kmax) and |χ(R)| (rmin/rmax) graphs — the only
                            // two that draw it (see `active_window` below), so the
                            // toggle is disabled elsewhere rather than silently
                            // doing nothing.
                            let band_graph =
                                matches!(self.reduction.graph, GraphType::KChi | GraphType::ChiR);
                            ui.add_enabled(
                                band_graph,
                                egui::Checkbox::new(
                                    &mut self.reduction.show_range,
                                    "Show k/R range",
                                ),
                            )
                            .on_hover_text(
                                "Drag the kmin/kmax (kʷ·χ(k) graph) or rmin/rmax \
                                 (|χ(R)| graph) FT-window band to set the range",
                            )
                            .on_disabled_hover_text(
                                "The FT-window band is drawn on the *K.CHI and *R.CHI \
                                 graphs only",
                            );
                        });

                        // --- Analysis: openers for the windows that consume this
                        // tab's products (χ(k) → wavelet; the reduced scan series →
                        // in-situ map; the raw-file series → measured time), so the
                        // next pipeline stage is reachable where its input appears.
                        // The same entries stay in the Tools menu.
                        rsplot::widget::form::group(ui, |ui| {
                            ui.strong("Analysis");
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .button("Wavelet |W(k,R)|…")
                                    .on_hover_text(
                                        "Morlet wavelet transform of the current \
                                         group's χ(k)",
                                    )
                                    .clicked()
                                {
                                    self.wavelet.open = true;
                                }
                                if ui
                                    .button("In-situ map…")
                                    .on_hover_text(
                                        "Scan-series heatmap (XANES μ(E) or RDF \
                                         |χ(R)|) over the loaded groups",
                                    )
                                    .clicked()
                                {
                                    self.insitu.open = true;
                                }
                                if ui
                                    .button("Measured time…")
                                    .on_hover_text(
                                        "Extract each scan's measured time from a \
                                         raw-file series (time-resolved XAS)",
                                    )
                                    .clicked()
                                {
                                    self.time_resolved.open = true;
                                }
                            });
                        });
                    });
                });
            });
        // Draggable FT-window band over the curve, shown only while "Show k/R
        // range" is on (off by default): the forward k-window (kmin/kmax) on the
        // kʷ·χ(k) graph, the reverse R-window (rmin/rmax) on the |χ(R)| graph.
        // With the toggle off, or on any other graph, no band — `set_window` is
        // simply not called and `show` removes any stale band. The band tracks the cursor
        // while an edge is dragged, but `take_window_drag` reports the new bounds
        // only when the drag ends (button released), so the recompute runs once
        // per drag — the same `change.refit` path a finished DragValue edit takes
        // (kmin/kmax feed both the AUTOBK background window and the FT, so a full
        // recompute is the correct cost either way).
        let active_window = if self.reduction.show_range {
            match self.reduction.graph {
                GraphType::KChi => Some((self.reduction.kmin, self.reduction.kmax)),
                GraphType::ChiR => Some((self.reduction.rmin, self.reduction.rmax)),
                _ => None,
            }
        } else {
            None
        };
        if let Some((min, max)) = active_window {
            crate::plot::set_window(&mut self.plot, crate::plot::AxisWindow { min, max });
        }
        self.plot
            .set_empty_hint("No data yet — load scans with Open New file, then Autobk Start.");
        egui::CentralPanel::default().show(ui, |ui| {
            crate::plot::show(&mut self.plot, ui);
        });
        if let Some(w) = crate::plot::take_window_drag(&mut self.plot)
            && self.reduction.set_range_window(w.min, w.max)
        {
            change.refit = true;
        }

        if open_clicked {
            self.open_new_file(ui.ctx());
        }
        // "Autobk Start" runs the full reduction *and* writes the χ files. A
        // finished Autobk parameter edit (change.refit) instead auto-runs a live
        // preview — recompute + replot only, no file write — so the graph tracks
        // the new value the moment the drag/edit ends. A bare graph-type switch is
        // the cheap replot. Start wins when it and an edit land on the same frame.
        let refit_key = (self.session.current, self.reduction.reduce_params());
        if start_clicked {
            // No μ(E) for the current group but a file is open → build it first
            // (the original requires a separate Calc XMU click), then run the
            // full reduction + χ-file write on the freshly-built spectrum.
            if start_autocalc {
                self.calc_xmu();
            }
            self.run_reduction();
            self.last_refit_key = Some(refit_key);
        } else if has_mu && change.refit {
            // Skip the recompute when the committed edit changed nothing —
            // entering a field and leaving fires the same commit events as a
            // real edit. The explicit Start above always runs.
            if self.last_refit_key.as_ref() != Some(&refit_key) {
                self.recompute_reduction();
                self.last_refit_key = Some(refit_key);
            }
        } else if change.replot {
            self.replot_graph();
        }
        if edit_clicked {
            self.open_edit_xmu();
        }
        if multi_autobk_clicked {
            self.run_multi_autobk();
        }
        if theory_pick {
            self.open_theory_file();
        }
        if theory_clear {
            self.reduction.theory = None;
        }
        if let Some(m) = change.set_e0 {
            let fallback = self.reduction.reduce_params();
            let (changes, msg) =
                self.set_e0
                    .set_current(&self.session.groups, self.session.current, m, &fallback);
            if changes.is_empty() {
                self.status.error(msg);
            } else {
                self.status.info(msg);
            }
            self.apply_group_changes(changes);
        }
    }

    /// The top menu bar (XAFSView's menus; most entries are stubs until their
    /// phase lands).
    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            let mut edit_clicked = false;
            ui.menu_button("File", |ui| {
                if ui.button("Open Athena project (.prj)…").clicked() {
                    ui.close();
                    self.open_athena_dialog();
                }
                let any = !self.session.groups.is_empty();
                if ui
                    .add_enabled(any, egui::Button::new("Save as Athena project (.prj)…"))
                    .on_disabled_hover_text("Load data first.")
                    .clicked()
                {
                    ui.close();
                    self.save_athena_dialog();
                }
            });
            ui.menu_button("Periodic table", |ui| {
                if ui.button("Periodic table + atom data…").clicked() {
                    self.periodic.open = true;
                    ui.close();
                }
            });
            // Grouped by analysis stage, following the data flow: edit μ(E) /
            // experiment / sample prep → XANES (energy) → EXAFS (k/R) →
            // multi-spectrum → structure.
            ui.menu_button("Tools", |ui| {
                if ui.button("Edit μ(E) (deglitch / trim / smooth)…").clicked() {
                    edit_clicked = true;
                    ui.close();
                }
                ui.separator();
                // Experiment & sample preparation.
                if ui.button("Ion chamber / gas absorption…").clicked() {
                    self.ion_chamber.open = true;
                    ui.close();
                }
                if ui.button("Powder weight…").clicked() {
                    self.powder.open = true;
                    ui.close();
                }
                ui.separator();
                // XANES (energy-domain) analysis.
                if ui
                    .button("XANES tools (peak / cursors / arctan)…")
                    .clicked()
                {
                    self.xanes.open = true;
                    ui.close();
                }
                if ui.button("MBACK / NEXAFS normalization…").clicked() {
                    self.mback.open = true;
                    ui.close();
                }
                ui.separator();
                // Athena's group tools.
                if ui.button("Merge…").clicked() {
                    self.merge.open = true;
                    ui.close();
                }
                if ui.button("Align / Calibrate…").clicked() {
                    self.align.open = true;
                    ui.close();
                }
                if ui.button("Difference / Log-ratio…").clicked() {
                    self.difference.open = true;
                    ui.close();
                }
                if ui.button("Self-absorption…").clicked() {
                    self.selfabs.open = true;
                    ui.close();
                }
                if ui.button("Rebin…").clicked() {
                    self.rebin.open = true;
                    ui.close();
                }
                if ui.button("Data type…").clicked() {
                    self.data_type.open = true;
                    ui.close();
                }
                if ui.button("Set E0…").clicked() {
                    self.set_e0.open = true;
                    ui.close();
                }
                if ui.button("Peak fit…").clicked() {
                    self.peak_fit.open = true;
                    ui.close();
                }
                if ui.button("Data watcher…").clicked() {
                    self.watcher.open = true;
                    ui.close();
                }
                if ui.button("Group values…").clicked() {
                    self.group_values.open = true;
                    ui.close();
                }
                ui.separator();
                // EXAFS (k / R-domain) analysis.
                if ui.button("Wavelet transform |W(k,R)|…").clicked() {
                    self.wavelet.open = true;
                    ui.close();
                }
                if ui.button("k ↔ E conversion…").clicked() {
                    self.ke_convert.open = true;
                    ui.close();
                }
                ui.separator();
                // Multi-spectrum / time-series analysis.
                if ui.button("LCF (linear combination)…").clicked() {
                    self.lcf.open = true;
                    ui.close();
                }
                if ui.button("PCA (principal components)…").clicked() {
                    self.pca.open = true;
                    ui.close();
                }
                if ui
                    .button("Extract XAS measured time (time-resolved)…")
                    .clicked()
                {
                    self.time_resolved.open = true;
                    ui.close();
                }
                if ui.button("In-situ map (scan series)…").clicked() {
                    self.insitu.open = true;
                    ui.close();
                }
                ui.separator();
                // Structure visualization.
                if ui.button("Plot Sites (3D cluster)…").clicked() {
                    self.plot_sites.open = true;
                    ui.close();
                }
            });
            ui.menu_button("Settings", |ui| {
                ui.set_min_width(200.0);
                // Overall UI scale (font size): scales text and spacing together
                // via egui's zoom factor, which the Context keeps across frames.
                let name = ui.label("Font size");
                let resp = ui
                    .add(egui::Slider::new(&mut self.ui_scale, 0.8..=2.0).step_by(0.05))
                    .labelled_by(name.id);
                // Apply only when the adjustment finishes — the drag is released
                // or a typed value is committed — so the whole UI doesn't rescale
                // (and the slider slip out from under the cursor) on every tick.
                if resp.drag_stopped() || resp.lost_focus() {
                    ui.ctx().set_zoom_factor(self.ui_scale);
                }
                if ui.button("Reset to default").clicked() {
                    self.ui_scale = DEFAULT_UI_SCALE;
                    ui.ctx().set_zoom_factor(DEFAULT_UI_SCALE);
                }
                ui.separator();
                // Background colour: toggle the whole egui UI between the dark and
                // light visuals (moved here from the former "Change BG" menu).
                if ui.button("Toggle dark / light").clicked() {
                    let dark = ui.ctx().global_style().visuals.dark_mode;
                    self.set_theme(ui.ctx(), !dark);
                }
                ui.separator();
                // The embedded MCP server (also startable with `--mcp [port]`),
                // for driving the app from an MCP client (Claude Code, Codex…).
                let mut mcp_on = self.mcp.is_some();
                if ui
                    .checkbox(
                        &mut mcp_on,
                        format!("MCP server (localhost:{})", self.mcp_port),
                    )
                    .on_hover_text(
                        "Expose load/params/autobk/fit/results/screenshot as MCP \
                         tools over streamable HTTP, for AI-agent control",
                    )
                    .changed()
                {
                    if mcp_on {
                        let ctx = ui.ctx().clone();
                        self.start_mcp(&ctx);
                    } else {
                        // Dropping the handle cancels the sessions and joins
                        // the listener thread.
                        self.mcp = None;
                        self.status.info("MCP server stopped.");
                    }
                }
            });
            ui.menu_button("Help", |ui| {
                if ui.button("About XAFSView…").clicked() {
                    self.about_open = true;
                    ui.close();
                }
            });
            if edit_clicked {
                self.tab = Tab::Autobk;
                self.open_edit_xmu();
            }
        });
    }

    /// Point the working folders at a project root and report the outcome to the
    /// status line. The folder creation + field mapping lives in the headless
    /// [`set_project_folders`] so it can be unit-tested.
    fn apply_sub_base(&mut self, root: std::path::PathBuf) -> Result<String, String> {
        let errors = set_project_folders(&mut self.session.folders, &root);
        let made = 5 - errors.len();
        let outcome = if errors.is_empty() {
            Ok(format!(
                "Sub base set to {} — {made} working folders ready.",
                root.display()
            ))
        } else {
            Err(format!(
                "Sub base {} — {made} folder(s) ready, errors: {}",
                root.display(),
                errors.join("; ")
            ))
        };
        self.report_outcome(&outcome);
        outcome
    }

    /// The Folders tab: pick a project Sub base folder to create and fill the five
    /// working folders (Data / Autobk / Feffit / Atoms / Results); each is also
    /// editable individually.
    fn folders_panel(&mut self, ui: &mut egui::Ui) {
        let mut sub_base_pick: Option<std::path::PathBuf> = None;
        egui::CentralPanel::default().show(ui, |ui| {
            // `auto_shrink` off on the horizontal axis: otherwise the scroll area
            // collapses its width to the content, which clamps the path fields'
            // `desired_width` down to a sliver (the "folder name too small" bug).
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.heading("Folders");
                    ui.label(
                        "Pick a Sub base (project) folder: it creates and points the five \
                         working folders at <sub base>/{Data, Autobk, Feffit, Atoms, Results}. \
                         Each can still be changed individually below.",
                    );
                    ui.add_space(8.0);

                    // Form rows: fixed label column, path field filling up to the
                    // trailing Browse. Cap the row width so a maximized window
                    // doesn't sprawl the fields.
                    ui.scope(|ui| {
                        ui.set_max_width(960.0);

                        // Sub base row: a Browse pick — or a committed typed path that
                        // already exists and differs from the current one — creates the
                        // five subfolders and fills the rows below. A half-typed path is
                        // not turned into a tree: only an existing directory is accepted.
                        ui.horizontal(|ui| {
                            let name = form::label(ui, FOLDER_LABEL_W, "Sub base folder");
                            let mut text = self.sub_base_draft.clone().unwrap_or_else(|| {
                                self.session
                                    .folders
                                    .sub_base
                                    .as_ref()
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_default()
                            });
                            let resp = form::fill(
                                ui,
                                |ui| {
                                    if crate::widgets::action(
                                        ui,
                                        "Browse…",
                                        crate::widgets::BROWSE_BTN,
                                    )
                                    .clicked()
                                        && let Some(picked) = rfd::FileDialog::new().pick_folder()
                                    {
                                        sub_base_pick = Some(picked);
                                    }
                                },
                                |ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut text)
                                            .hint_text("(pick a project folder)")
                                            .desired_width(ui.available_width()),
                                    )
                                    .labelled_by(name.id)
                                },
                            );
                            if resp.changed() {
                                self.sub_base_draft = Some(text);
                            }
                            if resp.lost_focus()
                                && let Some(draft) = self.sub_base_draft.take()
                                && !draft.trim().is_empty()
                            {
                                let p = std::path::PathBuf::from(draft.trim());
                                let unchanged =
                                    self.session.folders.sub_base.as_deref() == Some(p.as_path());
                                if p.is_dir() {
                                    if !unchanged {
                                        sub_base_pick = Some(p);
                                    }
                                } else {
                                    self.status.error(format!(
                                        "Sub base not changed: {} is not an existing folder.",
                                        p.display()
                                    ));
                                }
                            }
                        });

                        ui.add_space(6.0);
                        ui.weak("Working folders (auto-filled from the sub base; each editable):");
                        ui.add_space(4.0);

                        folder_row(ui, "Data folder", &mut self.session.folders.data_dir);
                        folder_row(ui, "Autobk folder", &mut self.session.folders.autobk_dir);
                        folder_row(ui, "Feffit folder", &mut self.session.folders.feffit_dir);
                        folder_row(ui, "Atoms folder", &mut self.session.folders.atoms_dir);
                        folder_row(ui, "Results folder", &mut self.session.folders.results_dir);
                    });
                });
        });
        if let Some(root) = sub_base_pick {
            // The outcome is on the status line.
            let _ = self.apply_sub_base(root);
        }
    }
}

impl eframe::App for XafsViewApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, PREFS_KEY, &Prefs::capture(self));
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        // Apply a finished background job's results first, so this frame draws
        // the post-job state (the Apply closure runs on this thread — the only
        // place shared state is mutated).
        match self.jobs.poll() {
            Some(crate::jobs::Polled::Apply(apply)) => apply(self),
            Some(crate::jobs::Polled::Failed(label)) => {
                let msg = format!("{label}: the background job died unexpectedly — results lost.");
                // The single job slot means a parked MCP reply belongs to this
                // job — answer it so the client is not left hanging. Same for
                // the In-situ rebuild armed on a reduction job: disarm it.
                if let Some(reply) = self.mcp_job_reply.take() {
                    let _ = reply.send(Err(msg.clone()));
                }
                self.insitu_rebuild_after_reduce = false;
                self.status.error(msg);
            }
            None => {}
        }
        // While a job runs, keep repainting so its progress ticks show without
        // waiting for user input.
        if self.jobs.busy() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }

        // Handle MCP tool requests after the job poll, so a just-finished job
        // is applied before a new request checks the job slot.
        self.poll_mcp(ui.ctx());
        self.run_watcher(ui.ctx());
        self.reduction
            .follow_group(self.session.current.zip(self.session.current_group()));
        // A parked run_feff reply: the Feff tab drains its own worker only
        // while it is shown, so drain it here until the run reports.
        if self.mcp_feff_reply.is_some() {
            if let Some(result) = self.feff_tab.mcp_poll() {
                if let Some(reply) = self.mcp_feff_reply.take() {
                    let _ = reply.send(result);
                }
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(100));
            }
        }

        egui::Panel::top("menubar").show(ui, |ui| {
            self.menu_bar(ui);
        });

        // Horizontal tab strip directly under the menu bar, in analysis-flow
        // order (Folders … Feff) rather than a vertical side list.
        egui::Panel::top("tabs").show(ui, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                for tab in Tab::ALL {
                    ui.selectable_value(&mut self.tab, tab, tab.label());
                }
                // Plot Data is a detached viewer, not a tab: set it off past a
                // separator after the last tab, with the window-opening ellipsis,
                // so it reads as a window opener rather than another tab.
                ui.separator();
                if ui
                    .button("Plot Data…")
                    .on_hover_text("Open the Plot Data file-overlay window")
                    .clicked()
                {
                    self.plot_data.open();
                }
            });
            ui.add_space(2.0);
        });

        // On a tab switch, repopulate the shared plot for the newly active tab
        // so it shows that tab's curves rather than the previous tab's.
        if self.tab != self.last_tab {
            self.replot_active_tab();
            self.last_tab = self.tab;
        }

        // The common error/status strip, shown on every tab. At the bottom of
        // the window — where users scan for status by convention.
        egui::Panel::bottom("status").show(ui, |ui| {
            // Right-to-left so the Log button and group count claim their width
            // first; the status line then truncates into whatever remains and
            // cannot run under them on a narrow window.
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // The strip shows only the latest line; the Log window keeps
                    // the whole session's messages (its error count stays on the
                    // button so overwritten failures remain discoverable).
                    let errors = self.status.error_count();
                    let label = if errors > 0 {
                        format!("Log ({errors} ⚠)")
                    } else {
                        "Log".to_owned()
                    };
                    if ui
                        .button(label)
                        .on_hover_text("open the session message log")
                        .clicked()
                    {
                        self.status.open = true;
                    }
                    ui.weak(format!("{} group(s) loaded", self.session.groups.len()));
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        // A running background job shows its spinner + progress
                        // ahead of the status line.
                        if let Some((label, done, total)) = self.jobs.status() {
                            ui.spinner();
                            ui.label(format!("{label}: {done}/{total}"));
                            ui.separator();
                        }
                        ui.add(egui::Label::new(self.status.line()).truncate());
                    });
                });
            });
        });

        // Keep the Plot Data window's folder defaults (file-picker start dir,
        // save-dialog default) fresh before it renders below.
        self.plot_data.set_dirs(
            self.session.folders.results_dir.as_deref(),
            self.session.folders.data_dir.as_deref(),
        );

        egui::CentralPanel::default().show(ui, |ui| match self.tab {
            Tab::Folders => self.folders_panel(ui),
            Tab::Autobk => self.autobk_tab(ui),
            Tab::Feffit => self.feffit_tab(ui),
            Tab::FeffitTxt => self.feffit_txt_tab(ui),
            Tab::Atoms => match self.atoms_tab.ui(ui, &mut self.feff_inp) {
                // Hand off to the Feff tab so the user can run the new input.
                Some(AtomsAction::BuiltFeffInp) => self.tab = Tab::Feff,
                None => {}
            },
            Tab::Feff => {
                match self.feff_tab.ui(
                    ui,
                    &mut self.feff_inp,
                    self.session.folders.atoms_dir.as_deref(),
                ) {
                    Some(FeffAction::ViewStructure) => self.plot_sites.open = true,
                    None => {}
                }
            }
        });

        // The About window (Help menu).
        self.about_window(ui.ctx());

        // The Edit-μ(E) window floats above the panels and is driven from the
        // Autobk tab button / Tools menu. Seed its energy widgets for the
        // group they will edit — a group switch while the window is open
        // re-seeds, so another scan's stale energies never target this one.
        if self.edit_xmu.open
            && let Some(g) = self.session.current_group()
            && !g.energy.is_empty()
        {
            self.edit_xmu
                .seed_span(&g.label, g.energy[0], *g.energy.last().unwrap());
        }
        let has_group = self
            .session
            .current_group()
            .is_some_and(|g| !g.mu.is_empty());
        let npts = self.session.current_group().map_or(0, |g| g.len());
        let can_undo = self.session.current.is_some_and(|c| self.clean_undo.has(c));
        let n_checked = self.session.selected.len();
        let picked = self.picked_energy();
        if let Some(action) =
            self.edit_xmu
                .show(ui.ctx(), has_group, npts, can_undo, n_checked, picked)
        {
            match self.dispatch_clean_action(action) {
                Ok(msg) => self.status.info(msg),
                Err(e) => self.status.error(e),
            }
        }

        // The wavelet-transform window floats above the panels; Compute reads the
        // current group's χ(k). Enabled only when the active group has χ(k).
        let has_chi = self
            .session
            .current_group()
            .is_some_and(|g| g.k.is_some() && g.chi.is_some());
        match self.wavelet.show(ui.ctx(), has_chi) {
            Some(WaveletAction::Compute) => match self.run_wavelet() {
                Ok(msg) => self.status.info(msg),
                Err(e) => self.status.error(e),
            },
            Some(WaveletAction::ExportCsv) => self.export_wavelet_csv(),
            None => {}
        }

        // The detached Plot Data window (its own graph + control column, like the
        // original XAFSView) and its file-selection sub-window — both render here,
        // independent of the active tab, and only when opened.
        self.plot_data.show_window(ui.ctx(), &self.session.groups);
        self.plot_data.file_picker(ui.ctx(), &mut self.status);

        // The detached Log window: the session's cumulative status/error
        // messages behind the strip's "Log" button.
        self.status.show_window(ui.ctx());

        // The detached "Data" window: the loaded-group manager (list + Add +
        // Clear all) moved out of the Autobk sidebar. A select/remove/clear
        // here repopulates the plot.
        let ctx = ui.ctx().clone();
        if self.data_manager_window(&ctx) {
            self.replot_active_tab();
        }

        // The detached "Open data" loader: the in-app raw-scan browser + two-pane
        // staging + reading-format chooser that "Open New file" / "Add data files…"
        // open; its Autobk Start builds μ(E) for every staged file and reduces.
        self.open_data_window(&ctx);

        // The detached "Feffit — Batch" window: the batch panel moved out of the
        // Feffit tab's right side. Its disk-write actions are app-owned.
        // The outcomes are on the status line.
        match self.feffit_batch_window(&ctx) {
            Some(BatchAction::RunAll) => {
                self.start_feffit_batch();
            }
            Some(BatchAction::SaveItems(files)) => {
                let _ = self.write_saved_items(files);
            }
            Some(BatchAction::SaveFeffitOutputs(files)) => {
                let _ = self.write_feffit_output_files(files);
            }
            None => {}
        }
        // A batch run / clear / overlay-toggle rebuilds the Feffit graph overlay,
        // but only while the Feffit tab is the one showing the shared plot (the
        // batch window renders regardless of the active tab).
        if self.tab == Tab::Feffit && self.feffit_batch.take_graph_dirty() {
            self.replot_feffit();
        }

        // The LCF and PCA windows each overlay several groups onto one common
        // energy grid and call the headless engines; both own their own plot.
        let checked = self.session.checked();
        self.lcf.show(ui.ctx(), &self.session.groups, &checked);
        self.pca.show(ui.ctx(), &self.session.groups);

        // The XANES-tools window reads one chosen spectrum and owns its own plot.
        self.xanes.show(ui.ctx(), &self.session.groups);

        // MBACK normalization (xraydb f2 + the headless mback_norm engine) reads
        // one spectrum and owns its own plot.
        self.mback.show(ui.ctx(), &self.session.groups);

        // Athena's group tools: what they make or change comes back here.
        let fallback = self.reduction.reduce_params();
        let mut changes = self.merge.show(ui.ctx(), &self.session.groups, &fallback);
        changes.extend(self.align.show(ui.ctx(), &self.session.groups, &fallback));
        changes.extend(
            self.difference
                .show(ui.ctx(), &self.session.groups, &fallback),
        );
        changes.extend(self.selfabs.show(ui.ctx(), &self.session.groups, &fallback));
        changes.extend(
            self.rebin
                .show(ui.ctx(), &self.session.groups, &checked, &fallback),
        );
        changes.extend(self.data_type.show(
            ui.ctx(),
            &self.session.groups,
            self.session.current,
            &checked,
            &fallback,
        ));
        changes.extend(self.set_e0.show(
            ui.ctx(),
            &self.session.groups,
            self.session.current,
            &checked,
            &fallback,
        ));
        self.peak_fit.show(ui.ctx(), &self.session.groups, &checked);
        self.group_values
            .show(ui.ctx(), &self.session.groups, &checked);
        self.watcher
            .show(ui.ctx(), &self.session.groups, self.import.as_ref());
        self.apply_group_changes(changes);

        // The Phase-8 atomic-data calculators are self-contained (no session,
        // no plot) — each is backed by the bundled xraydb database.
        self.periodic.show(ui.ctx());
        self.ion_chamber.show(ui.ctx());
        self.powder.show(ui.ctx());
        // k ↔ E conversion: seeded from the active group's edge energy E₀.
        let group_e0 = self.session.current_group().and_then(|g| g.e0);
        self.ke_convert.show(ui.ctx(), group_e0);
        // Extract XAS measured time: self-contained (picks its own file series).
        self.time_resolved.show(ui.ctx());
        // In-situ map: the scan-series image over the loaded groups (or a
        // legacy BL10C series file it opens itself). Re-reduce & build starts
        // the Autobk-tab reduction job here (the window has no parameters of
        // its own); the armed flag makes finish_reduction rebuild the map. A
        // synchronous refusal keeps the window's map and status untouched.
        if let Some(InsituAction::ReduceAndBuild) = self.insitu.show(ui.ctx(), &self.session.groups)
            && self.run_reduction()
        {
            self.insitu_rebuild_after_reduce = true;
        }

        // The Plot Sites 3D viewer parses the shared feff.inp into a point cloud.
        // It needs the wgpu render state each frame (unlike the 2D Plot1D, which
        // caches it), so it is fed from the eframe Frame here.
        if let Some(rs) = frame.wgpu_render_state() {
            let path_files = self.feff_tab.last_path_files();
            self.plot_sites
                .show(ui.ctx(), rs, &self.feff_inp, &path_files);
        }
    }
}

/// Create `<root>/{Data,Autobk,Feffit,Atoms,Results}` (idempotent — existing
/// folders are reused) and point the matching [`Folders`] fields at them, in the
/// fixed order Data→`data_dir`, Autobk→`autobk_dir`, Feffit→`feffit_dir`,
/// Atoms→`atoms_dir`, Results→`results_dir`. A subfolder whose creation fails
/// keeps the field's previous value; `sub_base` is set to `root` regardless.
/// Returns one `"<Name>: <error>"` string per failed creation. Mirrors the
/// original XAFSView "Sub base folder" auto-fill.
fn set_project_folders(folders: &mut Folders, root: &std::path::Path) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    let mut make = |name: &str, slot: &mut Option<std::path::PathBuf>| {
        let dir = root.join(name);
        match std::fs::create_dir_all(&dir) {
            Ok(()) => *slot = Some(dir),
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    };
    make("Data", &mut folders.data_dir);
    make("Autobk", &mut folders.autobk_dir);
    make("Feffit", &mut folders.feffit_dir);
    make("Atoms", &mut folders.atoms_dir);
    make("Results", &mut folders.results_dir);
    folders.sub_base = Some(root.to_path_buf());
    errors
}

/// Label-column width of the Folders form rows ("Sub base folder" is the
/// widest label).
const FOLDER_LABEL_W: f32 = 110.0;

/// The About window's description.
const ABOUT_BLURB: &str = "A Rust reimplementation of the XAFSView GUI on the feffit-rs engines \
                           (pre-edge / normalize, AUTOBK, FEFFIT, LCF / PCA, FEFF8L / FEFF10), \
                           with larch-parity math.";

/// The About window's version line.
fn about_version() -> String {
    format!("feffit-rs port · version {}", env!("CARGO_PKG_VERSION"))
}

/// The About window as text (MCP `about`).
fn about_text() -> String {
    format!("XAFSView\n{}\n{ABOUT_BLURB}", about_version())
}

/// Label-column width of the Autobk Data box rows (Group / Title / Data File /
/// Output file / Theory share one aligned column).
const INFO_LABEL_W: f32 = 80.0;

/// One labelled folder row — fixed label column, a path field filling up to
/// the trailing Browse button that opens a native folder picker.
fn folder_row(ui: &mut egui::Ui, label: &str, dir: &mut Option<std::path::PathBuf>) {
    ui.horizontal(|ui| {
        let name = form::label(ui, FOLDER_LABEL_W, label);
        // Editable path text (mirrors the original's typeable folder field), kept in
        // sync with the PathBuf; an empty string clears it.
        let mut text = dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let resp = form::fill(
            ui,
            |ui| {
                if crate::widgets::action(ui, "Browse…", crate::widgets::BROWSE_BTN).clicked()
                    && let Some(picked) = rfd::FileDialog::new().pick_folder()
                {
                    *dir = Some(picked);
                }
            },
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut text)
                        .hint_text("(not set)")
                        .desired_width(ui.available_width()),
                )
                .labelled_by(name.id)
            },
        );
        if resp.changed() {
            *dir = if text.trim().is_empty() {
                None
            } else {
                Some(std::path::PathBuf::from(text.clone()))
            };
        }
        // A deep path can still outrun the field; show the whole path on hover
        // so it stays readable.
        if !text.is_empty() {
            resp.on_hover_text(text);
        }
    });
    // A typed path is kept as typed (the writers create a missing output folder
    // on first save), but a path that does not exist yet is said so here, under
    // its field, instead of a silently accepted typo.
    if dir.as_ref().is_some_and(|d| !d.is_dir()) {
        ui.horizontal(|ui| {
            ui.add_space(FOLDER_LABEL_W + ui.spacing().item_spacing.x);
            ui.colored_label(ui.visuals().warn_fg_color, "⚠ folder does not exist yet");
        });
    }
}

/// Whether the x ranges of two curves overlap (touching counts). An empty or
/// all-NaN curve overlaps nothing.
fn spans_overlap(a: &[f64], b: &[f64]) -> bool {
    fn span(x: &[f64]) -> Option<(f64, f64)> {
        let lo = x.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = x.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        (lo <= hi).then_some((lo, hi))
    }
    match (span(a), span(b)) {
        (Some((alo, ahi)), Some((blo, bhi))) => alo <= bhi && blo <= ahi,
        _ => false,
    }
}

/// Whether two paths point to the same file. Canonicalizes both (so case-folding
/// and `..` are resolved on macOS); falls back to a path compare when `b` does
/// not exist yet (in which case it is a different, new file).
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

/// Write a μ(E) spectrum as a two-column `.xmu` text file (energy, μ) with a
/// short header — the format the column reader reads back.
fn write_xmu(
    path: &std::path::Path,
    label: &str,
    energy: &[f64],
    mu: &[f64],
) -> std::io::Result<()> {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(energy.len() * 32 + 64);
    let _ = writeln!(s, "# {label}");
    let _ = writeln!(s, "#  energy            xmu");
    for (&e, &m) in energy.iter().zip(mu) {
        let _ = writeln!(s, "{e:14.6}  {m:18.10}");
    }
    write_file(path, s)
}

/// Serialize χ(k) as a two-column UWXAFS-style `.chi` file: `k` (Å⁻¹) and the
/// unweighted `χ(k)` (k-weighting is applied at plot/FT time, not stored).
fn write_chik(path: &std::path::Path, header: &str, k: &[f64], chi: &[f64]) -> std::io::Result<()> {
    write_file(path, crate::chi_io::chik_string(header, k, chi))
}

/// Serialize a complex transform as a five-column UWXAFS file: the axis grid,
/// `real`, `imag`, `ampl`, `phase`, all on the same grid. `sym` names the space
/// (`"r"` for R-space, `"k"` for the q transform's k-grid) so r- and q-space
/// files are labelled correctly.
fn write_complex5(
    path: &std::path::Path,
    header: &str,
    sym: &str,
    x: &[f64],
    mag: &[f64],
    re: &[f64],
    im: &[f64],
) -> std::io::Result<()> {
    write_file(
        path,
        crate::chi_io::complex5_string(header, sym, x, mag, re, im),
    )
}

/// Serialize χ(R) as a five-column `.chi` file: `r` (Å), `real`, `imag`, `ampl`,
/// `phase`, all on the same `R` grid.
fn write_chir(
    path: &std::path::Path,
    header: &str,
    r: &[f64],
    mag: &[f64],
    re: &[f64],
    im: &[f64],
) -> std::io::Result<()> {
    write_complex5(path, header, "r", r, mag, re, im)
}

/// Write `content` to `path`, creating the parent directory tree first. The
/// single write primitive for our output files (`.xmu` / `.chi` / `.bkg` /
/// `.dat` / `.fit` / Save-Items), so "the destination folder exists" holds by
/// construction at every writer — a configured-but-missing Feffit / Autobk /
/// Results folder is created on demand instead of the write failing. The rfd
/// save-dialog writers stay on `std::fs::write`: the user picked an existing
/// directory there.
fn write_file(path: &std::path::Path, content: impl AsRef<[u8]>) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, content)
}

/// The status-line tail naming a batch's failed reductions: their count and the
/// first one's group and reason, or nothing when none failed.
fn failed_note(groups: &[XasGroup], failed: &[(usize, ReduceError)]) -> String {
    let Some((i, e)) = failed.first() else {
        return String::new();
    };
    let label = groups.get(*i).map_or("?", |g| g.label.as_str());
    format!("; {} failed (first: {label}: {e})", failed.len())
}

/// `outcome`'s message with `notes` on the lines below it.
fn with_notes(outcome: Result<String, String>, notes: Vec<String>) -> Result<String, String> {
    let add = |m: String| {
        let mut lines = vec![m];
        lines.extend(notes);
        lines.join("\n")
    };
    match outcome {
        Ok(m) => Ok(add(m)),
        Err(e) => Err(add(e)),
    }
}

/// The file-name portion of a path as an owned string (for status messages).
fn file_name_of(path: &std::path::Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod ui_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_fit_plot() -> FeffitPlot {
        let out = feffit::outputs::XafsOutput {
            r: Vec::new(),
            chir_re: Vec::new(),
            chir_im: Vec::new(),
            chir_mag: Vec::new(),
            chir_pha: Vec::new(),
            q: Vec::new(),
            chiq_re: Vec::new(),
            chiq_im: Vec::new(),
            chiq_mag: Vec::new(),
            chiq_pha: Vec::new(),
        };
        FeffitPlot {
            data_k: Vec::new(),
            data_chi: Vec::new(),
            model_chi: Vec::new(),
            data: out.clone(),
            model: out,
            kmin: 2.0,
            kmax: 12.0,
            kweight: 2,
            dk: 1.0,
            has_model: true,
        }
    }

    #[test]
    fn removing_a_group_drops_its_tab_run_fit() {
        let fits = || TabRunFits {
            focused: Some(1),
            fits: (0..3)
                .map(|i| (i, format!("g{i}"), empty_fit_plot()))
                .collect(),
        };
        let indices = |t: &TabRunFits| {
            t.fits
                .iter()
                .map(|(i, l, _)| (*i, l.clone()))
                .collect::<Vec<_>>()
        };

        let mut t = fits();
        assert!(!t.remap(GroupRemap::Removed(0)), "the focused group stays");
        assert_eq!(t.focused, Some(0));
        assert_eq!(indices(&t), vec![(0, "g1".into()), (1, "g2".into())]);

        let mut t = fits();
        assert!(t.remap(GroupRemap::Removed(1)), "the focused group is gone");
        assert_eq!(t.focused, None);
        assert_eq!(indices(&t), vec![(0, "g0".into()), (1, "g2".into())]);

        let mut t = fits();
        assert!(t.remap(GroupRemap::Cleared));
        assert!(t.focused.is_none() && t.fits.is_empty());
    }

    #[test]
    fn a_fit_sharing_the_focused_label_is_still_overlaid() {
        let plot = empty_fit_plot();
        let runs = [(0, "sample", &plot), (1, "sample", &plot)];
        let shown: Vec<&str> = unfocused_runs(Some(0), runs.into_iter())
            .map(|(label, _)| label)
            .collect();
        assert_eq!(shown, vec!["sample"]);
    }

    #[test]
    fn group_principal_curve_matches_the_selected_graph_type() {
        // μ(E) view → the raw (energy, μ) of the group.
        let gm = XasGroup::from_mu("m", vec![7000.0, 7001.0, 7002.0], vec![0.1, 0.2, 0.3]);
        let (x, y) =
            XafsViewApp::group_principal_curve(&gm, GraphType::MuBkg, 2).expect("μ(E) principal");
        assert_eq!(x, vec![7000.0, 7001.0, 7002.0]);
        assert_eq!(y, vec![0.1, 0.2, 0.3]);

        // kʷ·χ(k) view → χ weighted by kʷ (here w = 2), so y = χ·k².
        let gk = XasGroup::from_chi("k", vec![1.0, 2.0, 3.0], vec![0.5, 0.5, 0.5]);
        let (xk, yk) =
            XafsViewApp::group_principal_curve(&gk, GraphType::KChi, 2).expect("kʷ·χ principal");
        assert_eq!(xk, vec![1.0, 2.0, 3.0]);
        assert_eq!(yk, vec![0.5, 2.0, 4.5]);

        // A μ(E)-only group has no χ(R) stage → nothing to overlay in the R view.
        assert!(XafsViewApp::group_principal_curve(&gm, GraphType::ChiR, 2).is_none());
    }

    #[test]
    fn spans_overlap_requires_a_shared_x_range() {
        // Mn (6.3–7.1 keV) and Pt (11.4–12.5 keV) never overlap; a shared edge
        // does; touching ranges count; an empty curve overlaps nothing.
        assert!(!spans_overlap(&[6339.0, 7100.0], &[11464.0, 12563.0]));
        assert!(spans_overlap(&[6339.0, 7100.0], &[6400.0, 6900.0]));
        assert!(spans_overlap(&[7100.0, 6339.0], &[7100.0, 7500.0]));
        assert!(!spans_overlap(&[], &[1.0, 2.0]));
    }

    #[test]
    fn pick_is_current_group_rejects_other_groups_overlay_labels() {
        let groups = vec![
            XasGroup::from_mu("a", vec![1.0], vec![0.1]),
            XasGroup::from_mu("b", vec![1.0], vec![0.1]),
        ];
        // The current group's own curve and its auxiliary curves pass …
        assert!(XafsViewApp::pick_is_current_group(&groups, Some(1), "b"));
        assert!(XafsViewApp::pick_is_current_group(
            &groups,
            Some(1),
            "background"
        ));
        // … another group's overlay (legended by that group's label) does not.
        assert!(!XafsViewApp::pick_is_current_group(&groups, Some(1), "a"));
        // A label the current group shares with another group is the current
        // group's own curve, not an overlay.
        let dup = vec![
            XasGroup::from_mu("a", vec![1.0], vec![0.1]),
            XasGroup::from_mu("a", vec![1.0], vec![0.1]),
        ];
        assert!(XafsViewApp::pick_is_current_group(&dup, Some(0), "a"));
    }

    #[test]
    fn write_xmu_roundtrips_through_the_column_reader() {
        // A written .xmu must read back as a 2-column energy/μ file (the format
        // the import path itself consumes).
        let path =
            std::env::temp_dir().join(format!("xafsview_write_xmu_{}.xmu", std::process::id()));
        let energy = [7000.0, 7001.5, 7003.0];
        let mu = [0.10, 0.25, 0.42];
        write_xmu(&path, "roundtrip", &energy, &mu).expect("write .xmu");

        let cf = ColumnFile::from_path(&path).expect("read .xmu back");
        assert_eq!(cf.nrows(), 3);
        assert_eq!(cf.ncols(), 2);
        let e = cf.column(0).expect("energy column");
        let m = cf.column(1).expect("μ column");
        assert!((e[0] - 7000.0).abs() < 1e-3, "energy {e:?}");
        assert!((m[2] - 0.42).abs() < 1e-6, "mu {m:?}");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn write_file_creates_missing_parent_dirs() {
        // The output writers route through `write_file`; a configured-but-missing
        // destination folder (e.g. a Feffit folder set in the Folders tab that
        // doesn't exist yet) must be created on demand rather than failing the
        // write — the bug behind "Only FT produced no .dat files".
        let root = std::env::temp_dir().join(format!("xafsview_write_file_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let nested = root.join("Feffit").join("missing").join("out.dat");
        assert!(
            !nested.parent().unwrap().exists(),
            "parent absent before write"
        );

        write_file(&nested, "k r q\n").expect("create parents and write");
        assert_eq!(std::fs::read_to_string(&nested).unwrap(), "k r q\n");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn write_chik_is_two_columns_and_write_chir_is_five() {
        let pid = std::process::id();
        let kp = std::env::temp_dir().join(format!("xafsview_chik_{pid}k.chi"));
        let rp = std::env::temp_dir().join(format!("xafsview_chir_{pid}r.chi"));

        let k = [2.0, 2.05, 2.10];
        let chi = [0.012, -0.008, 0.003];
        write_chik(&kp, "# demo\r\n", &k, &chi).expect("write k.chi");

        let r = [0.0, 0.05, 0.10, 0.15];
        let mag = [1.0e-2, 2.0e-2, 1.5e-2, 5.0e-3];
        let re = [1.0e-2, 0.0, -1.5e-2, 5.0e-3];
        let im = [0.0, 2.0e-2, 0.0, 0.0];
        write_chir(&rp, "# demo\r\n", &r, &mag, &re, &im).expect("write r.chi");

        let ck = ColumnFile::from_path(&kp).expect("read k.chi");
        assert_eq!(ck.ncols(), 2, "χ(k) file is k + chi");
        assert_eq!(ck.nrows(), 3);
        assert!((ck.column(0).unwrap()[0] - 2.0).abs() < 1e-3, "k grid");
        assert!((ck.column(1).unwrap()[1] + 0.008).abs() < 1e-6, "χ value");

        let cr = ColumnFile::from_path(&rp).expect("read r.chi");
        assert_eq!(cr.ncols(), 5, "χ(R) file is r + real + imag + ampl + phase");
        assert_eq!(cr.nrows(), 4);
        assert!((cr.column(0).unwrap()[2] - 0.10).abs() < 1e-3, "R grid");
        // The amplitude column is index 3 (real=1, imag=2, ampl=3, phase=4).
        assert!(
            (cr.column(3).unwrap()[1] - 2.0e-2).abs() < 1e-6,
            "|χ(R)| is column 3 in the 5-column layout"
        );

        let _ = std::fs::remove_file(&kp);
        let _ = std::fs::remove_file(&rp);
    }

    #[test]
    fn same_file_guards_against_overwriting_the_source() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let a = dir.join(format!("xafsview_same_a_{pid}.xmu"));
        let b = dir.join(format!("xafsview_same_b_{pid}.xmu"));
        std::fs::write(&a, "x").expect("write a");
        std::fs::write(&b, "y").expect("write b");

        assert!(same_file(&a, &a), "a path is the same file as itself");
        assert!(!same_file(&a, &b), "distinct existing files differ");
        // A not-yet-existing output beside an existing source is a new file.
        let c = dir.join(format!("xafsview_same_c_{pid}.xmu"));
        assert!(!same_file(&a, &c), "non-existent output is distinct");

        let _ = std::fs::remove_file(&a);
        let _ = std::fs::remove_file(&b);
    }

    #[test]
    fn set_project_folders_creates_and_maps_the_five_subfolders() {
        // A fresh project root: set_project_folders must create all five named
        // subfolders and map each to the right field (Data→data_dir, …).
        let root = std::env::temp_dir().join(format!("xafsview_subbase_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("make project root");

        let mut folders = Folders::default();
        let errors = set_project_folders(&mut folders, &root);
        assert!(errors.is_empty(), "no creation errors: {errors:?}");

        assert_eq!(folders.sub_base.as_deref(), Some(root.as_path()));
        assert_eq!(folders.data_dir, Some(root.join("Data")));
        assert_eq!(folders.autobk_dir, Some(root.join("Autobk")));
        assert_eq!(folders.feffit_dir, Some(root.join("Feffit")));
        assert_eq!(folders.atoms_dir, Some(root.join("Atoms")));
        assert_eq!(folders.results_dir, Some(root.join("Results")));
        for name in ["Data", "Autobk", "Feffit", "Atoms", "Results"] {
            assert!(root.join(name).is_dir(), "{name} subfolder created");
        }

        // Idempotent: a second call on the same root reuses the folders (no
        // error) and leaves the mapping unchanged.
        let again = set_project_folders(&mut folders, &root);
        assert!(again.is_empty(), "second call has no errors: {again:?}");
        assert_eq!(folders.data_dir, Some(root.join("Data")));

        let _ = std::fs::remove_dir_all(&root);
    }
}
