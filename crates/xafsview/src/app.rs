//! The application shell: window layout, the tab bar, the menu bar, and the
//! shared `rsplot` plot. Individual tabs fill in their panels in later phases;
//! Phase 0 wires the skeleton and makes the **Folders** tab functional.

mod graph;
mod parts;
mod project;
mod project_file;
mod recovery;
mod unsaved;

use std::collections::HashMap;

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::xasdata::{Folders, ReadError, ReduceError, ReduceParams, Stages, XasGroup};
use feffit::xasproc::mathutils::finite_span;
use rsplot::widget::form;

use crate::align_ui::AlignWindow;
use crate::analysis_ui::{LcfWindow, PcaWindow};
use crate::atoms_ui::{AtomsAction, AtomsTab, FeffAction, FeffTab, PlotSitesWindow};
use crate::calc_ui::{IonChamberWindow, KeConvertWindow, PeriodicTableWindow, PowderWindow};
use crate::clean_ui::{CleanAction, EditXmuState, NSIG, SIGMA};
use crate::data_type_ui::DataTypeWindow;
use crate::difference_ui::DifferenceWindow;
use crate::e0_ui::SetE0Window;
use crate::feffit_batch::{BatchAction, FeffitBatch};
use crate::feffit_ui::{FeffitAction, FeffitPlot, FeffitUi, FitMode, OutputFiles, TabRunFits};
use crate::group_tools::{GroupChange, Pick, group_rows, note_counts, note_line, note_tail};
use crate::group_values_ui::GroupValuesWindow;
use crate::import::{BatchSetup, ImportState, ReadingFormat, file_left_out, read_columns};
use crate::insitu_ui::{InsituAction, InsituWindow};
use crate::limit::{self, Given, free};
use crate::mback_ui::MbackWindow;
use crate::mcp;
use crate::merge_ui::MergeWindow;
use crate::open_data::OpenDataBrowser;
use crate::outputs::{self, Owner, Places, Saving, ScanPlaces, Sources, Stem, Written};
use crate::peak_fit_ui::PeakFitWindow;
use crate::plot_data::{PlotDataWindow, STACK, STACK_RAIL};
use crate::rebin_ui::RebinWindow;
use crate::reduce_ui::{ControlsChange, GraphType, ReductionUi, TheoryStd};
use crate::selfabs_ui::SelfAbsWindow;
use crate::session::{Found, Held, Session, Stamp};
use crate::status_log::LogEntry;
use crate::timeres_ui::TimeResolvedWindow;
use crate::watcher_ui::WatcherWindow;
use crate::wavelet::{WaveletAction, WaveletWindow, morlet_cwt};
use crate::widgets::when_some;
use crate::xanes_ui::XanesWindow;
use crate::{feffit_ui, reduce_ui};
use project_file::ProjectFile;
use recovery::Recovery;

/// The top-level tabs, mirroring XAFSView's tab strip. Most are placeholders in
/// Phase 0 and are filled in by their respective phases.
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

/// A folder of the Folders tab.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Folder {
    SubBase,
    Data,
    Autobk,
    Feffit,
    Atoms,
    Results,
}

impl Folder {
    /// Those made in the sub base.
    const WORKING: [Self; 5] = [
        Self::Data,
        Self::Autobk,
        Self::Feffit,
        Self::Atoms,
        Self::Results,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::SubBase => "Sub base folder",
            Self::Data => "Data folder",
            Self::Autobk => "Autobk folder",
            Self::Feffit => "Feffit folder",
            Self::Atoms => "Atoms folder",
            Self::Results => "Results folder",
        }
    }

    fn of(self, folders: &mut Folders) -> &mut Option<std::path::PathBuf> {
        match self {
            Self::SubBase => &mut folders.sub_base,
            Self::Data => &mut folders.data_dir,
            Self::Autobk => &mut folders.autobk_dir,
            Self::Feffit => &mut folders.feffit_dir,
            Self::Atoms => &mut folders.atoms_dir,
            Self::Results => &mut folders.results_dir,
        }
    }

    /// The whole path meant by `path`, which was typed, sent or kept for this
    /// folder: a relative one lies in the sub base, and is refused without one,
    /// as the folder the program was started from is no choice of the user's.
    /// An empty one is none.
    fn whole(
        self,
        folders: &Folders,
        path: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, String> {
        if path.as_os_str().is_empty() {
            return Ok(None);
        }
        let base = folders.sub_base.as_ref().filter(|_| self != Self::SubBase);
        let whole = base.map_or_else(|| path.to_path_buf(), |base| base.join(path));
        if whole.is_absolute() {
            return Ok(Some(whole));
        }
        let no_base = match (self, base) {
            (Self::SubBase, _) | (_, Some(_)) => "",
            (_, None) => ", and no sub base folder is set",
        };
        Err(format!("{} is not a whole path{no_base}", path.display()))
    }
}

/// The eframe application: the data [`Session`], the active tab, and the shared
/// plot (one `rsplot::Plot1D` reused across the plot-bearing tabs).
/// The pop-up an MCP `screenshot` targets: its detached-window id and MCP name.
struct ShotWindow {
    id: &'static str,
    name: String,
}

/// What an MCP reply compares of the main window.
struct Shown {
    tab: Tab,
    graph: GraphType,
    all_groups: bool,
    all_fits: bool,
    /// The line under the Autobk graph, when that is in front.
    gaps: Option<String>,
}

/// An MCP call not answered yet, and what the main window showed when it came.
struct McpCall {
    reply: mcp::TextReply,
    shown: Shown,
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
    /// Open data's reading format (column → role mapping).
    import: ReadingFormat,
    /// Reduction (normalize/autobk/FT) parameters and the active graph type.
    reduction: ReductionUi,
    /// The groups' own stems for the "Output file" field, by index, with what they
    /// were looked up for ([`Self::own_chi_stem`]).
    own_chi_stems: (u64, HashMap<usize, String>),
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
    /// The size of the curves the offset is between.
    stack_unit: f64,
    /// Why the curves of the Autobk tab's graph have gaps, one per group.
    gaps: Vec<String>,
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
    /// shift-click extends from ([`widgets::select_group_list`]'s convention).
    /// It follows its group.
    ///
    /// [`widgets::select_group_list`]: crate::widgets::select_group_list
    data_check_anchor: Pick,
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
    /// Those of the sessions a project took the place of while FEFF ran.
    left_runs: Vec<FeffTab>,
    /// The 3D Plot Sites cluster viewer (its own `rsplot` scene).
    plot_sites: PlotSitesWindow,
    /// The shared `feff.inp` text, written by Atoms and edited/run by Feff.
    feff_inp: String,
    /// The path being typed in the Folders tab, until its field loses focus.
    folder_draft: Option<(Folder, String)>,
    /// What the shared plot was last drawn for (see
    /// [`redraw_graph`](Self::redraw_graph)).
    last_tab: Tab,
    drawn: Option<graph::DrawnFrom>,
    /// The energies the last glitch search found on one group, marked while the
    /// shared plot shows that group on an energy axis.
    glitches: Held<Vec<f64>>,
    /// Whether the About window (Help menu) is open.
    about_open: bool,
    /// The status strip's line plus the cumulative session message log — every
    /// user-visible outcome funnels through it (see [`crate::status_log`]).
    status: crate::status_log::StatusLog,
    /// The single background-job slot for the batch operations (Multiple
    /// AUTOBK, batch μ(E), Feffit runs) — see [`crate::jobs`].
    jobs: crate::jobs::JobRunner<Self>,
    project_file: ProjectFile,
    recovery: Recovery,
    /// The graphics card, for the windows of a session that takes the place of
    /// this one.
    gpu: RenderState,
    /// Working value for the Settings "Font size" slider (the egui zoom factor).
    /// The slider edits this freely; the live zoom is applied only when the drag
    /// ends, so the UI doesn't reflow under the cursor on every drag tick.
    ui_scale: f32,
    /// Whether the slider was moved or typed in since the zoom was set.
    ui_scale_edited: bool,
    /// Mirror of the active visuals' dark/light choice, kept by the Settings
    /// toggle so [`Prefs::capture`] can persist it (eframe's `save` has no
    /// `Context` to read the live visuals from).
    dark_mode: bool,
    saving: Saving,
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
    mcp_job_reply: Option<McpCall>,
    /// A parked MCP `run_feff` reply: the Feff tab's run finishes on its own
    /// thread and is drained each frame while this is set.
    mcp_feff_reply: Option<McpCall>,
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
    runs: impl Iterator<Item = (usize, &'a XasGroup, &'a FeffitPlot)>,
) -> impl Iterator<Item = (&'a XasGroup, &'a FeffitPlot)> {
    runs.filter(move |(idx, ..)| Some(*idx) != focused)
        .map(|(_, g, p)| (g, p))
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
    /// Absent from the preferences of 0.4.1 and before.
    #[serde(default)]
    saving: Saving,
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
            saving: app.saving,
            sub_base: f.sub_base.clone(),
            data_dir: f.data_dir.clone(),
            autobk_dir: f.autobk_dir.clone(),
            feffit_dir: f.feffit_dir.clone(),
            atoms_dir: f.atoms_dir.clone(),
            results_dir: f.results_dir.clone(),
        }
    }

    /// The folders, and a line for each that is not the one kept: 0.4.1 and
    /// before kept relative paths too.
    fn folders(&self) -> (Folders, Vec<String>) {
        let mut folders = Folders::default();
        let mut told = Vec::new();
        for (folder, kept) in [
            (Folder::SubBase, &self.sub_base),
            (Folder::Data, &self.data_dir),
            (Folder::Autobk, &self.autobk_dir),
            (Folder::Feffit, &self.feffit_dir),
            (Folder::Atoms, &self.atoms_dir),
            (Folder::Results, &self.results_dir),
        ] {
            let Some(kept) = kept else { continue };
            let label = folder.label();
            match folder.whole(&folders, kept) {
                Ok(whole) => {
                    if let Some(whole) = whole.as_ref().filter(|whole| *whole != kept) {
                        told.push(format!(
                            "{label}: {} is {} now, in the sub base folder.",
                            kept.display(),
                            whole.display()
                        ));
                    }
                    *folder.of(&mut folders) = whole;
                }
                Err(e) => told.push(format!("{label} not set: {e}.")),
            }
        }
        (folders, told)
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

/// How a call's last step went, above the result the call has either way.
fn above(step: Result<String, String>, result: &str) -> Result<String, String> {
    match step {
        Ok(m) => Ok(format!("{m}\n{result}")),
        Err(e) => Err(format!("{e}\n{result}")),
    }
}

/// Colour of the auto-deglitch candidate markers on the main plot (orange, so
/// they read as "flagged" rather than as data).
const GLITCH_MARKER: egui::Color32 = egui::Color32::from_rgb(0xff, 0x8c, 0x00);

/// One Feffit-job target's outcome, from worker to apply: the group's index and
/// label, with `Ok((run summary, the fitted config clone))` or `Err(message)`.
type FeffitJobFit = (Stamp, String, Result<(String, FeffitUi), String>);

/// One AUTOBK-job target's outcome: the group's stamp when the job started,
/// the group as the reduction left it, and the reduction's result.
type Reduced = (Stamp, XasGroup, Result<(), ReduceError>);

/// The setup a batch built with `import` reads its files with, or why it
/// cannot start.
fn batch_start(import: &ImportState) -> Result<BatchSetup, String> {
    import
        .batch_setup()
        .map_err(|e| format!("Batch μ(E) not started: {e}"))
}

/// The setup Open data's staged files are read with, `None` with no file
/// staged, or why the batch cannot start.
fn staged_setup(format: &ReadingFormat) -> Result<Option<BatchSetup>, String> {
    match format {
        ReadingFormat::NoFile => Ok(None),
        ReadingFormat::Read(import) => batch_start(import).map(Some),
        ReadingFormat::Unreadable { error, .. } => Err(error.clone()),
    }
}

/// The Open data window as text: the browser, then the reading format.
fn open_data_text(loader: &crate::open_data::OpenDataBrowser, format: &ReadingFormat) -> String {
    format!("{}\n{}", loader.state_text(), format.summary())
}

/// A `data` call checked by `check_mcp_data`: the group made current, check
/// all or none, and the group moved with whether it goes up.
struct DataCall {
    current: Option<usize>,
    check_all: Option<bool>,
    moved: Option<(usize, bool)>,
}

/// A Feffit run's groups: the one the editor adopts, how many were asked
/// for, the labels of those with no χ(k), and each fitted group.
struct FeffitRun {
    focused: Stamp,
    targets_len: usize,
    no_chi: Vec<String>,
    items: Vec<(Stamp, XasGroup)>,
}

/// What an auto-deglitch of several groups did.
struct Deglitched {
    removed: usize,
    groups: usize,
    targeted: usize,
    /// Each group refused, and why.
    failed: Vec<String>,
    /// An entry for each of those, and for each group without μ(E).
    items: Vec<LogEntry>,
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
        let render_state = cc
            .wgpu_render_state
            .as_ref()
            .expect("eframe must use the wgpu renderer (NativeOptions.renderer = Wgpu)");
        let mut app = Self::started(render_state);
        app.recovery = Recovery::start(&cc.egui_ctx);

        // Restore the persisted Settings choices before anything draws; first
        // run (or no storage) falls back to the defaults.
        let prefs: Option<Prefs> = cc.storage.and_then(|s| eframe::get_value(s, PREFS_KEY));
        if let Some(p) = &prefs {
            app.ui_scale = p.ui_scale;
            app.dark_mode = p.dark;
            app.saving = p.saving;
            let (folders, told) = p.folders();
            app.session.folders = folders;
            for line in told {
                app.status.detail_error(line);
            }
        }
        cc.egui_ctx.set_zoom_factor(app.ui_scale);
        if !app.dark_mode {
            cc.egui_ctx.set_visuals(egui::Visuals::light());
        }
        apply_form_density(&cc.egui_ctx);

        if let Some(port) = mcp_port {
            app.mcp_port = port;
            app.start_mcp(&cc.egui_ctx);
        }
        *app
    }

    /// The app with no preferences read, no session and no server. In a box, as
    /// it is large for a stack.
    fn started(render_state: &RenderState) -> Box<Self> {
        let (mcp_shot_tx, mcp_shot_rx) = std::sync::mpsc::channel();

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

        Box::new(Self {
            session: Session::new(),
            // Open on Folders — the flow entry point where the working
            // directories are set before any data is loaded.
            tab: Tab::Folders,
            plot,
            import: ReadingFormat::default(),
            reduction: ReductionUi::default(),
            own_chi_stems: Default::default(),
            show_all_groups: false,
            show_bkg: true,
            stack: 0.0,
            stack_unit: 1.0,
            gaps: Vec::new(),
            feffit: FeffitUi::default(),
            feffit_tab_run: TabRunFits::default(),
            feffit_show_all_fits: false,
            feffit_batch: FeffitBatch::default(),
            open_data: OpenDataBrowser::default(),
            data_window_open: false,
            data_window_reveal: false,
            data_check_anchor: Pick::default(),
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
            left_runs: Vec::new(),
            plot_sites,
            feff_inp: String::new(),
            folder_draft: None,
            last_tab: Tab::Atoms,
            drawn: None,
            glitches: Held::default(),
            about_open: false,
            status: Default::default(),
            jobs: Default::default(),
            project_file: ProjectFile::default(),
            recovery: Recovery::new(None),
            gpu: render_state.clone(),
            ui_scale: DEFAULT_UI_SCALE,
            ui_scale_edited: false,
            dark_mode: true,
            saving: Saving::default(),
            mcp: None,
            mcp_port: mcp::DEFAULT_PORT,
            mcp_job_reply: None,
            mcp_feff_reply: None,
            mcp_shot_replies: Vec::new(),
            mcp_shot_tx,
            mcp_shot_rx,
            insitu_rebuild_after_reduce: false,
        })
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

    /// Bring what has ended into the session: the results of the job and the runs
    /// of FEFF. Once per frame, also of a window that is hidden.
    fn apply_ended(&mut self, ctx: &egui::Context) {
        if self.project_file.closing() {
            return;
        }
        match self.jobs.poll() {
            Some(crate::jobs::Polled::Apply(apply)) => {
                self.recovery.touch();
                apply(self);
            }
            Some(crate::jobs::Polled::Failed(_)) if self.project_file.reading() => {
                let died = "the reading stopped unexpectedly".to_owned();
                self.end_opening(Err(died), ctx);
            }
            Some(crate::jobs::Polled::Failed(label)) => {
                let msg = format!("{label}: the background job died unexpectedly — results lost.");
                // The single job slot means a parked MCP reply belongs to this
                // job — answer it so the client is not left hanging. Same for
                // the In-situ rebuild armed on a reduction job: disarm it.
                if let Some(call) = self.mcp_job_reply.take() {
                    self.answer(call, Err(msg.clone()));
                }
                self.insitu_rebuild_after_reduce = false;
                self.status.error(msg);
            }
            None => {}
        }
        // The Feff tab itself looks for the end of a run only while it is shown.
        if (self.feff_tab.running() || self.mcp_feff_reply.is_some())
            && let Some(result) = self.feff_tab.mcp_poll()
            && let Some(call) = self.mcp_feff_reply.take()
        {
            self.answer(call, result);
        }
        self.poll_left_runs(ctx);
        // The progress is seen, and the end noticed, without any input.
        if self.jobs.busy() || self.feff_tab.running() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    /// Handle one MCP tool request against the live state — through the same
    /// methods the GUI buttons call, so an agent and a user produce identical
    /// sessions (including the written output files).
    fn handle_mcp_request(&mut self, req: mcp::McpRequest, ctx: &egui::Context) {
        if self.project_file.closing() {
            // Dropped, it is answered so.
            return;
        }
        self.recovery.touch();
        self.end_edits();
        self.follow_current();
        let mut shown = self.shown();
        let (reply, told) = match req {
            mcp::McpRequest::LoadData { paths, reply } => {
                return self.mcp_load_data(paths, reply);
            }
            mcp::McpRequest::SetParams { args, reply } => (reply, self.apply_mcp_params(*args)),
            mcp::McpRequest::AddPath { args, reply } => (reply, self.mcp_add_path(*args)),
            mcp::McpRequest::SelectGroups { indices, reply } => {
                let indices = limit::indices(&indices, "group", self.session.groups.len());
                let told = indices.map(|indices| {
                    self.session.selected = indices.iter().copied().collect();
                    if let Some(&first) = indices.first() {
                        self.session.current = Some(first);
                    }
                    self.replot_active_tab();
                    let mut sorted = indices;
                    sorted.sort_unstable();
                    format!(
                        "checked {sorted:?}; current group = {:?}",
                        self.session.current
                    )
                });
                (reply, told)
            }
            mcp::McpRequest::RemoveGroups { indices, reply } => {
                let indices = limit::indices(&indices, "group", self.session.groups.len());
                let told = indices.map(|indices| {
                    // Descending order so each removal leaves the smaller
                    // indices still pointing at the groups the caller named.
                    let mut sorted = indices;
                    sorted.sort_unstable();
                    sorted.dedup();
                    for &i in sorted.iter().rev() {
                        self.remove_group(i);
                    }
                    format!(
                        "removed {} group(s); {} remain; current group = {:?}",
                        sorted.len(),
                        self.session.groups.len(),
                        self.session.current
                    )
                });
                (reply, told)
            }
            mcp::McpRequest::RemovePaths { indices, reply } => {
                let indices = limit::indices(&indices, "path", self.feffit.path_count());
                let told = indices.map(|indices| {
                    let mut sorted = indices;
                    sorted.sort_unstable();
                    sorted.dedup();
                    let removed: Vec<String> = sorted
                        .iter()
                        .rev()
                        .filter_map(|&i| self.feffit.remove_path(i))
                        .collect();
                    format!(
                        "removed path(s) [{}]; {} remain",
                        removed.join(", "),
                        self.feffit.path_count()
                    )
                });
                (reply, told)
            }
            mcp::McpRequest::SetGraph { args, reply } => {
                let told = self.apply_mcp_graph(args);
                (reply, told.inspect(|_| shown = self.picked()))
            }
            mcp::McpRequest::SetZoom { args, reply } => (reply, self.apply_mcp_zoom(args, ctx)),
            mcp::McpRequest::Deglitch { nsig, apply, reply } => {
                (reply, self.apply_mcp_deglitch(&nsig, apply))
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
                let told = match found {
                    Some(t) => {
                        self.tab = t;
                        shown = self.picked();
                        Ok(format!("tab = {:?}", t.label()))
                    }
                    None => {
                        let labels: Vec<&str> = Tab::ALL.iter().map(|t| t.label()).collect();
                        Err(format!("unknown tab {tab:?}; one of {labels:?}"))
                    }
                };
                (reply, told)
            }
            mcp::McpRequest::RunAutobk { reply } => {
                if self.jobs.busy() {
                    (reply, Err(JOB_BUSY.to_owned()))
                } else if self.run_reduction() {
                    // Started: park the reply for finish_reduction (or the
                    // job-failure path in the frame hook).
                    self.mcp_job_reply = Some(McpCall { reply, shown });
                    return;
                } else {
                    // Refused synchronously; the status line carries the reason.
                    (reply, Err(self.status.line().to_owned()))
                }
            }
            mcp::McpRequest::RunFit { mode, reply } => {
                if self.jobs.busy() {
                    (reply, Err(JOB_BUSY.to_owned()))
                } else {
                    let call = mode
                        .as_deref()
                        .map(Self::parse_fit_mode)
                        .transpose()
                        .and_then(|m| Ok((m, self.feffit_run()?)));
                    match call {
                        Err(e) => (reply, Err(e)),
                        Ok((m, run)) => {
                            if let Some(m) = m {
                                self.feffit.set_fit_mode(m);
                            }
                            self.start_feffit(run);
                            if self.jobs.busy() {
                                // Started: park the reply for finish_feffit (or
                                // the job-failure path in the frame hook).
                                self.mcp_job_reply = Some(McpCall { reply, shown });
                                return;
                            }
                            // The job did not start; the status line
                            // carries why.
                            (reply, Err(self.status.line().to_owned()))
                        }
                    }
                }
            }
            mcp::McpRequest::GetResults { reply } => (reply, Ok(self.mcp_results_text())),
            mcp::McpRequest::InsituMap { args, reply } => {
                (reply, self.insitu.apply_mcp(&self.session.groups, &args))
            }
            mcp::McpRequest::Graph { args, reply } => {
                let r = self.apply_mcp_gesture(&args, ctx);
                // The owner consumes the gesture's effect on its next frame.
                ctx.request_repaint();
                (reply, r)
            }
            mcp::McpRequest::Folders { args, reply } => (reply, self.apply_mcp_folders(*args)),
            mcp::McpRequest::Data { args, reply } => (reply, self.apply_mcp_data(&args)),
            mcp::McpRequest::OpenData { args, reply } => {
                return self.apply_mcp_open_data(*args, reply);
            }
            mcp::McpRequest::Log { args, reply } => {
                let last = crate::status_log::LAST.check_opt(&args.last);
                let told = last.map(|last| {
                    if args.clear == Some(true) {
                        self.status.clear();
                    }
                    self.status.text(last)
                });
                (reply, told)
            }
            mcp::McpRequest::PeriodicTable { element, reply } => {
                (reply, self.periodic.apply_mcp(element.as_deref()))
            }
            mcp::McpRequest::IonChamber { args, reply } => {
                (reply, self.ion_chamber.apply_mcp(&args))
            }
            mcp::McpRequest::Powder { args, reply } => (reply, self.powder.apply_mcp(&args)),
            mcp::McpRequest::KeConvert { args, reply } => {
                (reply, self.ke_convert.apply_mcp(&args, &self.session))
            }
            mcp::McpRequest::TimeResolved { args, reply } => {
                (reply, self.time_resolved.apply_mcp(&args))
            }
            mcp::McpRequest::PlotSites { args, reply } => {
                let run = self.feff_tab.last_run();
                (reply, self.plot_sites.apply_mcp(&self.feff_inp, run, &args))
            }
            mcp::McpRequest::FeffitBatch { args, reply } => {
                return self.apply_mcp_feffit_batch(args, reply);
            }
            mcp::McpRequest::About { reply } => (reply, Ok(about_text())),
            mcp::McpRequest::Theory { args, reply } => (reply, self.apply_mcp_theory(&args)),
            mcp::McpRequest::Athena { args, reply } => {
                let path = args.path.to_path_buf();
                match args.action.as_str() {
                    "open" if self.jobs.busy() => (reply, Err(JOB_BUSY.to_owned())),
                    "open" => {
                        if self.load_athena(path) {
                            self.mcp_job_reply = Some(McpCall { reply, shown });
                            return;
                        }
                        (reply, Err(self.status.line().to_owned()))
                    }
                    "save" => (reply, self.save_athena(&path)),
                    other => {
                        let e = format!("unknown action {other:?}; one of open, save");
                        (reply, Err(e))
                    }
                }
            }
            mcp::McpRequest::Project { args, reply } => {
                return self.mcp_project(args, McpCall { reply, shown }, ctx);
            }
            mcp::McpRequest::RunMultiAutobk { reply } => {
                if self.jobs.busy() {
                    (reply, Err(JOB_BUSY.to_owned()))
                } else if self.run_multi_autobk() {
                    // Started: finish_multi_autobk answers with the summary.
                    self.mcp_job_reply = Some(McpCall { reply, shown });
                    return;
                } else {
                    (reply, Err(self.status.line().to_owned()))
                }
            }
            mcp::McpRequest::FeffitFile { args, reply } => {
                (reply, self.apply_mcp_feffit_file(&args))
            }
            mcp::McpRequest::SetPath { args, reply } => (reply, self.feffit.apply_mcp_path(&args)),
            mcp::McpRequest::OpenWindow { name, reply } => {
                (reply, self.mcp_window(&name, true, ctx))
            }
            mcp::McpRequest::CloseWindow { name, reply } => {
                (reply, self.mcp_window(&name, false, ctx))
            }
            mcp::McpRequest::SetTheme { dark, reply } => {
                self.set_theme(ctx, dark);
                (
                    reply,
                    Ok(format!("theme = {}", if dark { "dark" } else { "light" })),
                )
            }
            mcp::McpRequest::PlotData { args, reply } => {
                (reply, self.apply_mcp_plot_data(ctx, *args))
            }
            mcp::McpRequest::FeffitGraph { args, reply } => {
                let told = self.apply_mcp_feffit_graph(&args);
                // Told already.
                shown.all_fits = self.feffit_show_all_fits;
                (reply, told)
            }
            mcp::McpRequest::Xanes { args, reply } => {
                (reply, self.xanes.apply_mcp(&self.session.groups, &args))
            }
            mcp::McpRequest::Mback { args, reply } => {
                (reply, self.mback.apply_mcp(&self.session.groups, &args))
            }
            mcp::McpRequest::Lcf { args, reply } => {
                let checked = self.session.checked();
                (
                    reply,
                    self.lcf.apply_mcp(&self.session.groups, &checked, &args),
                )
            }
            mcp::McpRequest::Merge { args, reply } => {
                let fallback = self.reduction.reduce_params();
                let r = self.merge.apply_mcp(&self.session.groups, &fallback, &args);
                (reply, self.apply_group_tool(r))
            }
            mcp::McpRequest::Align { args, reply } => {
                let fallback = self.reduction.reduce_params();
                let r = self.align.apply_mcp(&self.session.groups, &fallback, &args);
                (reply, self.apply_group_tool(r))
            }
            mcp::McpRequest::Difference { args, reply } => {
                let fallback = self.reduction.reduce_params();
                let r = self
                    .difference
                    .apply_mcp(&self.session.groups, &fallback, &args);
                (reply, self.apply_group_tool(r))
            }
            mcp::McpRequest::SelfAbs { args, reply } => {
                let fallback = self.reduction.reduce_params();
                let r = self
                    .selfabs
                    .apply_mcp(&self.session.groups, &fallback, &args);
                (reply, self.apply_group_tool(r))
            }
            mcp::McpRequest::Rebin { args, reply } => {
                let fallback = self.reduction.reduce_params();
                let r = self.rebin.apply_mcp(&self.session.groups, &fallback, &args);
                (reply, self.apply_group_tool(r))
            }
            mcp::McpRequest::GroupValues { args, reply } => {
                let checked = self.session.checked();
                let r = self
                    .group_values
                    .apply_mcp(&self.session.groups, &checked, &args);
                (reply, r)
            }
            mcp::McpRequest::PeakFit { args, reply } => {
                (reply, self.peak_fit.apply_mcp(&self.session.groups, &args))
            }
            mcp::McpRequest::Watcher { args, reply } => {
                let r = self
                    .watcher
                    .apply_mcp(&self.session.groups, self.import.as_ref(), &args);
                (reply, r)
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
                (reply, self.apply_group_tool(r))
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
                (reply, self.apply_group_tool(r))
            }
            mcp::McpRequest::Pca { args, reply } => {
                (reply, self.pca.apply_mcp(&self.session.groups, &args))
            }
            mcp::McpRequest::Wavelet { args, reply } => {
                let r = self.wavelet.check_mcp(&args).and_then(|p| {
                    self.wavelet_chi()?;
                    self.wavelet.apply_mcp(p);
                    self.run_wavelet()
                });
                (reply, r)
            }
            mcp::McpRequest::EditMu { args, reply } => (reply, self.apply_mcp_edit_mu(&args)),
            mcp::McpRequest::BuildFeffInp { args, reply } => {
                let built = self.atoms_tab.apply_mcp(&args, &mut self.feff_inp);
                if built.is_ok() {
                    // The Atoms tab hands off to the Feff tab on a build.
                    self.tab = Tab::Feff;
                }
                (reply, built)
            }
            mcp::McpRequest::RunFeff { backend, reply } => {
                if self.mcp_feff_reply.is_some() {
                    (reply, Err("FEFF is already running.".to_owned()))
                } else {
                    match self.feff_tab.mcp_start(
                        backend.as_deref(),
                        &self.feff_inp,
                        self.session.folders.atoms_dir.as_deref(),
                    ) {
                        Ok(()) => {
                            self.tab = Tab::Feff;
                            self.mcp_feff_reply = Some(McpCall { reply, shown });
                            return;
                        }
                        Err(e) => (reply, Err(e)),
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
                return;
            }
        };
        self.answer(McpCall { reply, shown }, told);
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
        let call = self.mcp_call(reply);
        let loaded = self.loaded_files();
        let total = paths.len();
        let mut seen = std::collections::HashSet::new();
        let mut to_build = Vec::new();
        let mut skipped = Vec::new();
        for path in paths {
            if loaded.contains(&path) {
                skipped.push(already_loaded(&path));
            } else if seen.insert(path.clone()) {
                to_build.push(path);
            } else {
                skipped.push(LogEntry::info(format!("{}: given twice", path.display())));
            }
        }
        if to_build.is_empty() {
            self.answer(call, Ok(format!("all {total} file(s) already loaded")));
            return;
        }
        if let [path] = to_build.as_slice() {
            let outcome = match ImportState::open(path) {
                Ok(import) => {
                    self.set_data_dir_from(path);
                    let left_out = import.left_out();
                    skipped.extend(left_out.map(|s| file_left_out(path, s)));
                    let built = self.build_xmu(&import, &mut skipped);
                    let line = self.status.line().to_owned();
                    if built { Ok(line) } else { Err(line) }
                }
                Err(e) => Err(format!("Open failed: {}: {e}", path.display())),
            };
            let told = self.status.tell(outcome, skipped);
            self.answer(call, told);
            return;
        }
        if self.jobs.busy() {
            self.answer(call, Err(JOB_BUSY.to_owned()));
            return;
        }
        match ImportState::open(&to_build[0]) {
            Ok(import) => {
                self.set_data_dir_from(&to_build[0]);
                match batch_start(&import) {
                    Ok(setup) => self.build_xmu_with(to_build, setup, skipped, false),
                    Err(e) => self.status.error(e),
                }
                if self.jobs.busy() {
                    self.mcp_job_reply = Some(call);
                } else {
                    self.answer(call, Err(self.status.line().to_owned()));
                }
            }
            Err(e) => {
                let e = format!("Open failed (first file): {}: {e}", to_build[0].display());
                self.answer(call, Err(e));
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
        let file = fp.feffdat();
        let (reff, nleg, degen) = (file.reff, file.nleg, file.degen);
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
        let index = self.feffit.add_path_wired(label, fp, wiring);
        let told = self.feffit.path_told(index);
        self.status.info(format!("Added Feff {told}."));
        let added = self.feffit.path_name(index);
        Ok(format!(
            "added {added}: reff = {reff:.4} Å, nleg = {nleg}, degen = {degen}"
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
        let (viewport, id) = self.mcp_window_shown(&name, "screenshot", ctx)?;
        Ok((viewport, Some(ShotWindow { id, name })))
    }

    /// The viewport and detached-window id of a pop-up that is on screen: open,
    /// and drawn since it was opened. `tool` is the call that needs it.
    fn mcp_window_shown(
        &mut self,
        name: &str,
        tool: &str,
        ctx: &egui::Context,
    ) -> Result<(egui::ViewportId, &'static str), String> {
        let (flag, id) = self.mcp_window_slot(name)?;
        if !*flag {
            return Err(format!("{name} is closed — open_window first"));
        }
        let viewport = crate::window::open_viewport_id(ctx, id)
            .ok_or_else(|| format!("{name} has not been drawn yet — call {tool} again"))?;
        Ok((viewport, id))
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

    /// MCP `feffit_graph`: the Feffit tab's space / component selectors and
    /// graph checkboxes, then the replot their clicks trigger.
    fn apply_mcp_feffit_graph(&mut self, args: &mcp::FeffitGraphArgs) -> Result<String, String> {
        use crate::feffit_ui::{PlotPart, PlotSpace};
        let space = match args.space.as_deref().map(str::to_ascii_lowercase) {
            None => self.feffit.plot_selection().0,
            Some(s) => match s.as_str() {
                "k" => PlotSpace::K,
                "r" => PlotSpace::R,
                "q" => PlotSpace::Q,
                "kq" | "k+q" => PlotSpace::KQ,
                other => return Err(format!("unknown space {other:?}; one of k, r, q, kq")),
            },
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
        if let Some(all) = args.show_all_fits {
            self.feffit_show_all_fits = all;
        }
        if let Some(show) = args.show_range {
            self.feffit.show_range = show;
        }
        self.replot_active_tab();
        let (space, part) = self.feffit.plot_selection();
        let (xlabel, ylabel) = crate::feffit_ui::space_labels(space, part);
        Ok(format!(
            "feffit graph: {ylabel} vs {xlabel}; show all fits = {}; show k/R range = {}{}",
            self.feffit_show_all_fits,
            self.feffit.show_range,
            self.behind_note(Tab::Feffit)
        ))
    }

    /// MCP `graph`: a pointer gesture on the named window's graph, made through
    /// the code the pointer path runs ([`crate::plot::gesture`]); the owner
    /// consumes its effect (pick, band, legend click) on its next frame exactly
    /// as after a real gesture.
    fn apply_mcp_gesture(
        &mut self,
        a: &mcp::GraphArgs,
        ctx: &egui::Context,
    ) -> Result<String, String> {
        use crate::plot::Gesture;
        const ANY: &str = "a pointer reaches any point of the axes";
        let need = |v: &Option<Given<f64>>, name: &str| {
            free(v, ANY).ok_or_else(|| format!("graph {:?} needs `{name}`", a.action))
        };
        let g = match a.action.to_ascii_lowercase().as_str() {
            "view" => Gesture::View,
            "zoom_in" => Gesture::ZoomIn,
            "zoom_out" => Gesture::ZoomOut,
            "zoom_back" => Gesture::ZoomBack,
            "reset" => Gesture::Reset,
            "zoom_box" => Gesture::ZoomBox {
                x0: need(&a.x, "x")?,
                y0: need(&a.y, "y")?,
                x1: need(&a.x2, "x2")?,
                y1: need(&a.y2, "y2")?,
            },
            "pan" => {
                if a.dx.is_none() && a.dy.is_none() {
                    return Err("graph \"pan\" needs `dx` and/or `dy`".to_owned());
                }
                Gesture::Pan {
                    dx: free(&a.dx, ANY).unwrap_or(0.0),
                    dy: free(&a.dy, ANY).unwrap_or(0.0),
                }
            }
            "click" => Gesture::Click {
                x: need(&a.x, "x")?,
                y: need(&a.y, "y")?,
            },
            "drag_window" => Gesture::DragWindow {
                min: need(&a.min, "min")?,
                max: need(&a.max, "max")?,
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
        let window = a.window.as_deref().unwrap_or("main");
        crate::plot::gesture(self.graph_shown(window, "graph", ctx)?, g)
    }

    /// The graph an MCP call moves or reads the view of, which must be on
    /// screen; otherwise what puts it there. `tool` is the call that needs it.
    fn graph_shown(
        &mut self,
        window: &str,
        tool: &str,
        ctx: &egui::Context,
    ) -> Result<&mut crate::plot::Plot, String> {
        if window == "main" {
            if !matches!(self.tab, Tab::Autobk | Tab::Feffit) {
                return Err(format!(
                    "the {} tab has no graph; the main graph is in the Autobk and Feffit tabs — set_tab first",
                    self.tab.label()
                ));
            }
        } else if mcp::GRAPH_WINDOWS.contains(&window) {
            self.mcp_window_shown(window, tool, ctx)?;
        }
        self.graph_of(window)
    }

    /// The 1-D graph of the window an MCP call names, or the main one.
    fn graph_of(&mut self, window: &str) -> Result<&mut crate::plot::Plot, String> {
        Ok(match window {
            "main" => {
                self.redraw_graph();
                &mut self.plot
            }
            "plot_data" => self.plot_data.plot_mut()?,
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
            "insitu_map" => self.insitu.plot_mut(&self.session.groups)?,
            other => {
                return Err(format!(
                    "no 1-D graph in window {other:?}; graphs: main, {} (wavelet shows a map or a 3-D surface, plot_sites a 3-D scene; edit_mu, time_resolved and the calculators are forms)",
                    mcp::GRAPH_WINDOWS.join(", ")
                ));
            }
        })
    }

    /// MCP `folders`: the Folders tab — the Sub base pick (an existing folder,
    /// as the typed-path rule requires) through [`apply_sub_base`], then the
    /// per-folder overrides ("" clears, as emptying a field does) and the
    /// Settings' saving mode; returns the six rows and the mode.
    ///
    /// [`apply_sub_base`]: Self::apply_sub_base
    fn apply_mcp_folders(&mut self, a: mcp::FoldersArgs) -> Result<String, String> {
        let saving = a.saving.as_deref().map(Saving::named).transpose()?;
        let mut folders = self.session.folders.clone();
        let mut root = None;
        if let Some(p) = &a.sub_base {
            let named = |e| format!("sub_base {e}");
            root = Folder::SubBase.whole(&folders, p).map_err(named)?;
            if !p.is_dir() {
                return Err(named(format!("{} is not an existing folder", p.display())));
            }
            folders.sub_base = root.clone();
        }
        let mut given = Vec::new();
        for (name, folder, path) in [
            ("data", Folder::Data, a.data),
            ("autobk", Folder::Autobk, a.autobk),
            ("feffit", Folder::Feffit, a.feffit),
            ("atoms", Folder::Atoms, a.atoms),
            ("results", Folder::Results, a.results),
        ] {
            if let Some(path) = path {
                let whole = folder.whole(&folders, &path);
                given.push((folder, whole.map_err(|e| format!("{name} {e}"))?));
            }
        }
        let not_made = root.and_then(|root| self.apply_sub_base(root).err());
        for (folder, dir) in given {
            *folder.of(&mut self.session.folders) = dir;
        }
        self.saving = saving.unwrap_or(self.saving);
        let write = a.write_text_files == Some(true) && not_made.is_none();
        let written = write.then(|| self.write_text_files());
        let rows = self.folders_text();
        match (not_made, written) {
            (Some(e), _) | (None, Some(Err(e))) => Err(format!("{e}\n{rows}")),
            (None, Some(Ok(done))) => Ok(format!("{done}\n{rows}")),
            (None, None) => Ok(rows),
        }
    }

    /// The Folders tab's six rows as text, with the tab's "folder does not
    /// exist yet" note, and the saving mode.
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
        .chain([format!(
            "saving: {} (a run writes {})",
            self.saving.name(),
            if self.saving.runs_write() {
                "its text files"
            } else {
                "no text file"
            }
        )])
        .collect::<Vec<_>>()
        .join("\n")
    }

    /// MCP `data`: the Data window's row click (current), All / None, Move
    /// current up / down and Clear all — the session calls the window makes,
    /// with its bookkeeping (check anchor, Plot Data traces, replot); returns
    /// the group list.
    fn apply_mcp_data(&mut self, a: &mcp::DataArgs) -> Result<String, String> {
        let DataCall {
            current,
            check_all,
            moved,
        } = self.check_mcp_data(a)?;
        let mut changed = false;
        if let Some(i) = current {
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
    /// the group made current, check all or none, and the group moved and
    /// which way.
    fn check_mcp_data(&self, a: &mcp::DataArgs) -> Result<DataCall, String> {
        let n = self.session.groups.len();
        let current = a
            .current
            .as_ref()
            .map(|i| i.index("group", n))
            .transpose()?;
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
                let Some(c) = current.or(self.session.current) else {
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
        Ok(DataCall {
            current,
            check_all,
            moved,
        })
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
        let call = self.mcp_call(reply);
        let checked = self.check_open_data(&a).and_then(|(loader, import)| {
            if a.start == Some(true) {
                if !loader.has_staged() {
                    return Err(format!(
                        "nothing staged — stage raw scan files first\n{}",
                        open_data_text(&loader, &import)
                    ));
                }
                if self.jobs.busy() {
                    return Err(JOB_BUSY.to_owned());
                }
                staged_setup(&import)?;
            }
            Ok((loader, import))
        });
        let (loader, import) = match checked {
            Ok(c) => c,
            Err(e) => {
                self.answer(call, Err(e));
                return;
            }
        };
        self.open_data = loader;
        self.import = import;
        let state = open_data_text(&self.open_data, &self.import);
        if a.start != Some(true) {
            self.answer(call, Ok(state));
            return;
        }
        match self.open_data_start() {
            Ok(Some(told)) => self.answer(call, Ok(format!("{told}\n{state}"))),
            Ok(None) if self.jobs.busy() => self.mcp_job_reply = Some(call),
            Ok(None) => self.answer(call, Err(self.status.line().to_owned())),
            Err(e) => self.answer(call, Err(e)),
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
    ) -> Result<(crate::open_data::OpenDataBrowser, ReadingFormat), String> {
        let mut loader = self.open_data.clone();
        let mut import = self.import.clone();
        if !loader.open {
            import = ReadingFormat::NoFile;
            loader.open_on(self.session.folders.data_dir.clone(), self.loaded_paths());
        }
        let none = Vec::new();
        loader.apply_mcp(
            a.dir.as_deref().map(std::path::Path::to_path_buf),
            a.stage.as_ref().unwrap_or(&none),
            a.unstage.as_ref().unwrap_or(&none),
            a.clear == Some(true),
        )?;
        import.follow(loader.representative())?;
        let wants_columns = a.mode.is_some()
            || a.energy.is_some()
            || a.energy_unit.is_some()
            || a.i0.is_some()
            || a.it.is_some()
            || a.iref.is_some()
            || a.mu.is_some()
            || a.channels.is_some()
            || a.header_lines.is_some()
            || a.number_outputs.is_some()
            || a.clamp_monitors.is_some();
        if wants_columns {
            match &mut import {
                ReadingFormat::Read(imp) => imp.apply_mcp(a)?,
                ReadingFormat::NoFile => {
                    return Err("stage a raw scan file first to set its columns".to_owned());
                }
                ReadingFormat::Unreadable { error, .. } => return Err(error.clone()),
            }
        }
        Ok((loader, import))
    }

    /// MCP `feffit_batch`: the window's settings and button
    /// ([`FeffitBatch::apply_mcp`]), then the app-owned half of the button —
    /// Run all on the job slot (the reply is parked for its summary) or the
    /// disk writes, whose outcome prefixes the results table.
    fn apply_mcp_feffit_batch(&mut self, a: mcp::FeffitBatchArgs, reply: mcp::TextReply) {
        let asked = self.mcp_call(reply);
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
                self.answer(asked, Err(e));
                return;
            }
        };
        self.feffit_batch_open = true;
        let (action, text) = self.feffit_batch.apply_mcp(
            &self.session.groups,
            &self.session.selected,
            &self.feffit,
            call,
        );
        let outcome = match action {
            None => Ok(text),
            Some(BatchAction::RunAll) => {
                if self.start_feffit_batch() {
                    self.mcp_job_reply = Some(asked);
                    return;
                } else {
                    Err(self.status.line().to_owned())
                }
            }
            Some(BatchAction::SaveItems) => above(self.write_saved_items(), &text),
            Some(BatchAction::SaveFeffitOutputs) => above(self.write_feffit_output_files(), &text),
        };
        self.answer(asked, outcome);
    }

    /// MCP `theory`: the Autobk Data box's Theory row — the ✕ (clear), then
    /// Load… with an explicit path; returns the loaded standard.
    fn apply_mcp_theory(&mut self, a: &mcp::TheoryArgs) -> Result<String, String> {
        let mut told = String::new();
        // A load replaces the standard, so one that fails leaves it as it was.
        if let Some(p) = &a.path {
            told = self.load_theory(p.to_path_buf())? + "\n";
        } else if a.clear == Some(true) {
            self.reduction.theory = None;
        }
        Ok(match &self.reduction.theory {
            Some(t) => format!("{told}theory: {} ({} points)", t.name, t.k.len()),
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
    fn nsig(&self, given: &Option<Given<f64>>) -> Result<f64, String> {
        let nsig = NSIG.check_opt(given)?;
        Ok(nsig.unwrap_or(self.edit_xmu.auto_nsig))
    }

    /// MCP `edit_mu`: the named Edit μ(E) button as its [`CleanAction`], through
    /// the same dispatch as the window.
    fn apply_mcp_edit_mu(&mut self, a: &mcp::EditMuArgs) -> Result<String, String> {
        use feffit::xasdata::{RangeSide, SmoothForm};
        const ANY: &str = "the energy fields take any number";
        let need = |v: &Option<Given<f64>>, name: &str| {
            free(v, ANY).ok_or_else(|| format!("edit_mu {:?} needs `{name}`", a.action))
        };
        let nsig = self.nsig(&a.nsig)?;
        let sigma = SIGMA.check_opt(&a.sigma)?;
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
        let form = match a.form.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None => self.edit_xmu.smooth_form,
            Some("lorentzian") => SmoothForm::Lorentzian,
            Some("gaussian") => SmoothForm::Gaussian,
            Some(other) => {
                return Err(format!("unknown form {other:?}; lorentzian or gaussian"));
            }
        };
        let action = match a.action.to_ascii_lowercase().as_str() {
            "find" => CleanAction::AutoFind(nsig),
            "remove_auto" => CleanAction::AutoDeglitch(nsig),
            "remove_point" => CleanAction::DeglitchPoint(match free(&a.energy, ANY) {
                Some(e) => e,
                // The window's "use clicked": the pinned pick, when it is on
                // the current group's μ(E) (see `graph` click).
                None => self.picked_energy().ok_or(
                    "edit_mu \"remove_point\" needs `energy`, or a pinned pick on the current group's μ(E) (graph action \"click\" on the Autobk energy graph)",
                )?,
            }),
            "remove_range" => {
                let e2 = if side == RangeSide::Between {
                    need(&a.e2, "e2")?
                } else {
                    0.0
                };
                CleanAction::DeglitchRange(side, need(&a.e1, "e1")?, e2)
            }
            "trim" => CleanAction::Trim(need(&a.lo, "lo")?, need(&a.hi, "hi")?),
            "smooth" => CleanAction::Smooth(sigma.unwrap_or(self.edit_xmu.smooth_sigma), form),
            "undo" => CleanAction::Undo,
            other => {
                return Err(format!(
                    "unknown action {other:?}; one of find, remove_auto, remove_point, \
                     remove_range, trim, smooth, undo"
                ));
            }
        };
        let (outcome, skipped) = self.dispatch_clean_action(action);
        self.status.tell(outcome, skipped)
    }

    /// Route an Edit μ(E) action (the window's buttons and MCP `edit_mu`): the
    /// auto actions that reach beyond the current group (preview markers, the
    /// batch over checked groups) are handled here; the single-group edits go
    /// through the undo-snapshot path. Returns the status message, and what
    /// the batch skipped.
    fn dispatch_clean_action(
        &mut self,
        action: CleanAction,
    ) -> (Result<String, String>, Vec<LogEntry>) {
        match action {
            CleanAction::AutoFind(nsig) => (self.auto_deglitch_find(nsig), Vec::new()),
            CleanAction::AutoDeglitchChecked(nsig) => self.auto_deglitch_checked(nsig),
            other => (self.apply_clean_action(other), Vec::new()),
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
            "graph = {:?}; show all groups = {}; show k/R range = {}{}",
            self.reduction.graph.label(),
            self.show_all_groups,
            self.reduction.show_range,
            self.behind_note(Tab::Autobk)
        ))
    }

    /// What the main window shows now, its graph drawn again if it has to be.
    fn shown(&mut self) -> Shown {
        self.redraw_graph();
        let gaps = (self.tab == Tab::Autobk).then_some(&self.gaps[..]);
        Shown {
            tab: self.tab,
            graph: self.reduction.graph,
            all_groups: self.show_all_groups,
            all_fits: self.feffit_show_all_fits,
            gaps: gaps.and_then(crate::plot::gaps_line),
        }
    }

    /// What to compare with after a call that picked the graph in front: its
    /// reply tells the pick itself, and has yet to tell the gaps.
    fn picked(&mut self) -> Shown {
        Shown {
            gaps: None,
            ..self.shown()
        }
    }

    fn mcp_call(&mut self, reply: mcp::TextReply) -> McpCall {
        let shown = self.shown();
        McpCall { reply, shown }
    }

    /// Answer `call`, telling which tab and Autobk graph the main window has
    /// switched to since it came, whether its graphs overlay every group, and
    /// the gaps of the Autobk graph in front that were not shown then.
    fn answer(&mut self, call: McpCall, told: Result<String, String>) {
        let (was, now) = (call.shown, self.shown());
        let mut to = Vec::new();
        if now.tab != was.tab {
            to.push(format!("tab = {:?}", now.tab.label()));
        }
        let mut autobk = Vec::new();
        if now.graph != was.graph {
            autobk.push(format!("graph = {:?}", now.graph.label()));
        }
        if now.all_groups != was.all_groups {
            autobk.push(format!("show all groups = {}", now.all_groups));
        }
        let mut feffit = Vec::new();
        if now.all_fits != was.all_fits {
            feffit.push(format!("show all fits = {}", now.all_fits));
        }
        for (tab, on_graph) in [(Tab::Autobk, autobk), (Tab::Feffit, feffit)] {
            if !on_graph.is_empty() {
                to.push(on_graph.join("; ") + &self.behind_note(tab));
            }
        }
        let mut notes = String::new();
        if !to.is_empty() {
            notes += &format!("\nswitched: {}", to.join("; "));
        }
        if now.gaps != was.gaps
            && let Some(gaps) = now.gaps
        {
            notes += &format!("\nin the Autobk graph: {gaps}");
        }
        let told = told.map(|t| t + &notes).map_err(|e| e + &notes);
        let _ = call.reply.send(told);
    }

    /// What an MCP reply on the graph of `tab` ends with while another tab is
    /// in front.
    fn behind_note(&self, tab: Tab) -> String {
        if self.tab == tab {
            return String::new();
        }
        format!(
            "; not on screen: the {} tab is in front, set_tab {:?} shows this graph",
            self.tab.label(),
            tab.label()
        )
    }

    /// MCP `set_zoom`: explicit display limits on the main graph (each axis
    /// pair independently), or a reset to the data bounds. Reports the
    /// resulting limits either way.
    fn apply_mcp_zoom(
        &mut self,
        args: mcp::SetZoomArgs,
        ctx: &egui::Context,
    ) -> Result<String, String> {
        const ANY: &str = "the view goes to any part of the axis";
        let pair = |name: &str, min: &Option<Given<f64>>, max: &Option<Given<f64>>| match (
            free(min, ANY),
            free(max, ANY),
        ) {
            (None, None) => Ok(None),
            (Some(lo), Some(hi)) => {
                if !lo.is_finite() || !hi.is_finite() || lo >= hi {
                    return Err(format!("{name} limits must be finite with min < max"));
                }
                Ok(Some((lo, hi)))
            }
            _ => Err(format!("give both {name}min and {name}max, or neither")),
        };
        let x = pair("x", &args.xmin, &args.xmax)?;
        let y = pair("y", &args.ymin, &args.ymax)?;
        let plot = self.graph_shown("main", "set_zoom", ctx)?;
        if args.reset == Some(true) {
            if x.is_some() || y.is_some() {
                return Err("reset takes no limits alongside it".to_owned());
            }
            plot.reset_zoom();
        } else if x.is_none() && y.is_none() {
            return Err("nothing to do: give x/y limits or reset:true".to_owned());
        }
        if let Some((lo, hi)) = x {
            plot.set_graph_x_limits(lo, hi);
        }
        if let Some((lo, hi)) = y {
            plot.set_graph_y_limits(lo, hi, rsplot::YAxis::Left);
        }
        Ok(crate::plot::limits_text(plot))
    }

    /// MCP `deglitch`: a dry run lists each Run-target group's auto-glitch
    /// candidates; `apply` removes them through [`Self::deglitch_targets`],
    /// the same owner the GUI batch button uses.
    fn apply_mcp_deglitch(
        &mut self,
        nsig: &Option<Given<f64>>,
        apply: bool,
    ) -> Result<String, String> {
        let nsig = self.nsig(nsig)?;
        if apply {
            let done = self.deglitch_targets(nsig);
            if done.targeted == 0 {
                return Err("no data to deglitch".to_owned());
            }
            let msg = format!(
                "removed {} point(s) across {}/{} group(s) at {nsig}σ — \
                 run_autobk to recompute χ",
                done.removed, done.groups, done.targeted
            );
            return self.status.tell(Ok(msg), done.items);
        }
        let targets = self.session.run_targets();
        if targets.is_empty() {
            return Err("no data to deglitch".to_owned());
        }
        let mut lines = Vec::new();
        let mut total = 0usize;
        let (with_mu, mut skipped) = self.with_mu(targets.iter().copied());
        for idx in with_mu {
            let g = &self.session.groups[idx];
            let energies = match feffit::xasdata::find_glitches(g, nsig) {
                Ok(energies) => energies,
                Err(e) => {
                    skipped.push(LogEntry::error(format!("{}: {e}", g.label)));
                    continue;
                }
            };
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
        // A dry run is the MCP counterpart of the GUI "Find": when the current
        // group is targeted, preview its candidates as markers on the graph
        // (the per-group lines above already carry its report).
        if let Some(cur) = self.session.current
            && targets.contains(&cur)
        {
            let _ = self.auto_deglitch_find(nsig);
        }
        if total == 0 {
            let msg = format!("no candidates at {nsig}σ in {} group(s)", targets.len());
            return self.status.tell(Ok(msg), skipped);
        }
        let msg = format!(
            "{total} candidate(s) at {nsig}σ in {}/{} group(s) (dry run — apply=true removes):\n{}",
            lines.len(),
            targets.len(),
            lines.join("\n"),
        );
        self.status.tell(Ok(msg), skipped)
    }

    /// Apply an MCP `set_params` patch to the Autobk and Feffit configuration.
    /// Returns a summary naming every field set; on a bad field the error names
    /// it, and nothing is set.
    fn apply_mcp_params(&mut self, args: mcp::SetParamsArgs) -> Result<String, String> {
        let mut set: Vec<String> = Vec::new();
        // The fields as the call leaves them, put in place once all of it is
        // checked.
        let mut reduction = self.reduction.clone();
        if let Some(a) = &args.autobk {
            let manual = reduction.manual_of(self.session.current_group());
            let r = &mut reduction;
            if let Some(v) = free(&a.e0, "the E₀ field takes any energy") {
                r.e0 = v;
                r.e0_auto = false;
                set.push(format!("e0={v}"));
            }
            if let Some(v) = a.e0_auto {
                r.set_e0_auto(v, &manual);
                set.push(format!("e0_auto={v}"));
            }
            if let Some(v) = reduce_ui::EDGE_STEP.check_change(&a.edge_step, r.step)? {
                r.step = v;
                r.step_auto = false;
                set.push(format!("edge_step={v}"));
            }
            if let Some(v) = a.edge_step_auto {
                r.set_step_auto(v, &manual);
                set.push(format!("edge_step_auto={v}"));
            }
            if let Some(v) = reduce_ui::RBKG.check_change(&a.rbkg, r.rbkg)? {
                r.rbkg = v;
                set.push(format!("rbkg={v}"));
            }
            if let Some(v) = reduce_ui::KWEIGHT.check_change(&a.kweight, r.kweight)? {
                r.kweight = v;
                set.push(format!("kweight={v}"));
            }
            if let Some(v) = reduce_ui::KMIN.check_change(&a.kmin, r.kmin)? {
                r.kmin = v;
                set.push(format!("kmin={v}"));
            }
            if let Some(v) = reduce_ui::KMAX.check_change(&a.kmax, r.kmax)? {
                r.kmax = v;
                set.push(format!("kmax={v}"));
            }
            if let Some(v) = reduce_ui::DK.check_change(&a.dk, r.dk)? {
                r.dk = v;
                set.push(format!("dk={v}"));
            }
            if let Some(v) = reduce_ui::RMIN.check_change(&a.rmin, r.rmin)? {
                r.rmin = v;
                set.push(format!("rmin={v}"));
            }
            if let Some(v) = reduce_ui::RMAX.check_change(&a.rmax, r.rmax)? {
                r.rmax = v;
                set.push(format!("rmax={v}"));
            }
            if let Some(v) = reduce_ui::DR.check_change(&a.dr, r.dr)? {
                r.dr = v;
                set.push(format!("dr={v}"));
            }
            for (limit, value, field) in [
                (reduce_ui::SPLINE_KMIN, &a.spline_kmin, &mut r.spl_kmin),
                (reduce_ui::SPLINE_KMAX, &a.spline_kmax, &mut r.spl_kmax),
                (reduce_ui::SPLINE_DK, &a.spline_dk, &mut r.spl_dk),
            ] {
                if let Some(v) = limit.check_change(value, *field)? {
                    *field = v;
                    set.push(format!("{}={v}", limit.name));
                }
            }
            if a.spline_kmax.is_some() {
                r.spl_kmax_auto = false;
            }
            if let Some(v) = a.spline_kmax_auto {
                r.set_spl_kmax_auto(v, &manual);
                set.push(format!("spline_kmax_auto={v}"));
            }
            if let Some(v) =
                reduce_ui::SPLINE_KWEIGHT.check_change(&a.spline_kweight, r.spl_kweight)?
            {
                r.spl_kweight = v;
                set.push(format!("spline_kweight={v}"));
            }
            if let Some(v) = reduce_ui::NCLAMP.check_change(&a.nclamp, r.nclamp)? {
                r.nclamp = v;
                set.push(format!("nclamp={v}"));
            }
            // Any explicit pre/norm range turns auto-ranging off, like typing
            // in the GUI fields would take effect only with Auto unchecked.
            let ranges = [&a.pre1, &a.pre2, &a.norm1, &a.norm2];
            if ranges.iter().any(|v| v.is_some()) || a.nnorm.is_some() {
                r.set_pre_norm_auto(false, &manual);
            }
            if let Some(v) = free(&a.pre1, "the range fields take any energy") {
                r.pre1 = v;
                set.push(format!("pre1={v}"));
            }
            if let Some(v) = free(&a.pre2, "the range fields take any energy") {
                r.pre2 = v;
                set.push(format!("pre2={v}"));
            }
            if let Some(v) = free(&a.norm1, "the range fields take any energy") {
                r.norm1 = v;
                set.push(format!("norm1={v}"));
            }
            if let Some(v) = free(&a.norm2, "the range fields take any energy") {
                r.norm2 = v;
                set.push(format!("norm2={v}"));
            }
            if let Some(v) = reduce_ui::NNORM.check_change(&a.nnorm, r.nnorm)? {
                r.nnorm = v;
                set.push(format!("nnorm={v}"));
            }
            if let Some(v) = a.pre_norm_auto {
                r.set_pre_norm_auto(v, &manual);
                set.push(format!("pre_norm_auto={v}"));
            }
        }
        let mut params = self.feffit.global_params();
        let mut ft = self.feffit.ft_mut().clone();
        let mut fit_mode = None;
        if let Some(f) = &args.feffit {
            for p in f.params.iter().flatten() {
                set.push(params.set(
                    &p.name,
                    &p.kind,
                    free(&p.value, "a parameter's value field takes any number"),
                    p.expr.as_deref(),
                )?);
            }
            if let Some(v) = feffit_ui::KMIN.check_change(&f.kmin, ft.kmin)? {
                ft.kmin = v;
                set.push(format!("fit kmin={v}"));
            }
            if let Some(v) = feffit_ui::KMAX.check_change(&f.kmax, ft.kmax)? {
                ft.kmax = v;
                set.push(format!("fit kmax={v}"));
            }
            if let Some(v) = feffit_ui::KWEIGHT.check_change(&f.kweight, ft.kweight)? {
                ft.kweight = v;
                set.push(format!("fit kweight={v}"));
            }
            if let Some(v) = feffit_ui::DK.check_change(&f.dk, ft.dk)? {
                ft.dk = v;
                set.push(format!("fit dk={v}"));
            }
            if let Some(v) = feffit_ui::RMIN.check_change(&f.rmin, ft.rmin)? {
                ft.rmin = v;
                set.push(format!("fit rmin={v}"));
            }
            if let Some(v) = feffit_ui::RMAX.check_change(&f.rmax, ft.rmax)? {
                ft.rmax = v;
                set.push(format!("fit rmax={v}"));
            }
            if let Some(v) = feffit_ui::DR.check_change(&f.dr, ft.dr)? {
                ft.dr = v;
                set.push(format!("fit dr={v}"));
            }
            if let Some(s) = &f.fitspace {
                ft.fitspace = match s.as_str() {
                    "R" | "r" => feffit::FitSpace::R,
                    "k" | "K" => feffit::FitSpace::K,
                    "q" | "Q" => feffit::FitSpace::Q,
                    other => return Err(format!("unknown fitspace \"{other}\" (R, k, or q)")),
                };
                set.push(format!("fitspace={s}"));
            }
            if let Some(s) = &f.fit_mode {
                fit_mode = Some(Self::parse_fit_mode(s)?);
                set.push(format!("fit_mode={s}"));
            }
        }
        self.reduction = reduction;
        *self.feffit.ft_mut() = ft;
        self.feffit.set_global_params(params);
        if let Some(mode) = fit_mode {
            self.feffit.set_fit_mode(mode);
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
                "{cur}{chk} [{i}] {}: {} points, E0 = {e0}, chi(k): {chi}{}\n",
                g.label,
                g.len(),
                note_tail(g)
            ));
        }
        match self.feffit.last_summary() {
            Some(summary) => {
                out.push('\n');
                // The report describes the group the fit ran on, which the
                // current-group marker above no longer identifies once the
                // current group has been switched.
                if let Some(g) = self.feffit_fit_label() {
                    out.push_str(&format!("Feffit result for group: {g}\n"));
                }
                match self.feffit.result() {
                    Some(_) => out.push_str(&self.feffit.report_text()),
                    None => out.push_str(&format!("{summary}\n")),
                }
                if self.feffit.result_is_stale() {
                    out.push_str("\n(parameters changed since this run — run_fit again)\n");
                }
                if let (Some(p), Some(i)) = (
                    self.feffit.plot(),
                    self.feffit_tab_run.focused_place(&self.session.groups),
                ) && !p.is_of(&self.session.groups[i])
                {
                    out.push_str("\n(the group's χ(k) changed since this run — run_fit again)\n");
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
    /// output location explicit in the Folders tab. A Work folder, if set, still
    /// takes priority.
    fn set_data_dir_from(&mut self, path: &std::path::Path) {
        // An MCP client may name a file by where the program was started.
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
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
        self.import = ReadingFormat::NoFile;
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
                self.import.ui(ui);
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
        self.open_data.confirm_delete(ctx, &mut self.status);

        self.sync_import_to_representative();
        if do_start && let Err(e) = self.open_data_start() {
            self.status.error(e);
        }
    }

    /// Keep the reading-format chooser pointed at the representative (first
    /// staged) file.
    fn sync_import_to_representative(&mut self) {
        if let Err(e) = self.import.follow(self.open_data.representative()) {
            self.status.error(e);
        }
    }

    /// The loader's "Autobk Start": build + reduce every staged file with the
    /// representative's mapping, on the batch job, and close the loader. Only
    /// the newly-staged files are built — the Selected pane is seeded with the
    /// already-loaded files, and rebuilding an existing group would duplicate
    /// it (groups are keyed by source path) — and the report names the others.
    /// A representative that cannot be read or a reading format that cannot
    /// build keeps the staged set. Returns the report when nothing is new.
    fn open_data_start(&mut self) -> Result<Option<String>, String> {
        self.end_edits();
        let Some(setup) = staged_setup(&self.import)? else {
            return Ok(None);
        };
        if self.jobs.busy() {
            return Err(JOB_BUSY.to_owned());
        }
        let staged = self.open_data.take_staged();
        let loaded = self.loaded_files();
        let (skipped, to_build): (Vec<_>, Vec<_>) =
            staged.into_iter().partition(|p| loaded.contains(p));
        let skipped = skipped.iter().map(|p| already_loaded(p)).collect();
        // Track the folder the data came from (as the old single-file open
        // did), so outputs and the next open default to it.
        if let Some(first) = to_build.first() {
            self.set_data_dir_from(first);
        }
        self.open_data.open = false;
        if to_build.is_empty() {
            let msg = "Autobk Start: every staged file is already loaded, nothing to build.";
            return self.status.report(Ok(msg.to_owned()), skipped).map(Some);
        }
        self.build_xmu_with(to_build, setup, skipped, false);
        Ok(None)
    }

    fn open_athena_dialog(&mut self) {
        let mut dlg = crate::desktop::FileDialog::new().add_filter("Athena project", &["prj"]);
        if let Some(dir) = &self.session.folders.data_dir {
            dlg = dlg.set_directory(dir);
        }
        if let Some(path) = dlg.pick_file() {
            self.load_athena(path);
        }
    }

    fn save_athena_dialog(&mut self) {
        let mut dlg = crate::desktop::FileDialog::new()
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
            Ok(project) => project.to_groups(&self.settings()),
            Err(e) => {
                self.status
                    .error(format!("{}: not opened: {e}", file_name_of(&path)));
                return false;
            }
        };
        let total = imported.groups.len();
        let started = self.jobs.start("Athena project", total, move |job| {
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
        let mut failed = Vec::new();
        let n = reduced.len();
        let start = self.session.groups.len();
        for (g, r) in reduced {
            let i = self.session.add_group(g);
            if let Err(e) = r {
                failed.push(format!("{}: {e}", self.session.groups[i].label));
            }
        }
        if n > 0 {
            self.show_all_groups = true;
        }
        let failed_note = failed_note(&failed);
        let notes_note = notes_note(notes.len(), "import");
        let counts = note_counts((start..start + n).map(|i| &self.session.groups[i]));
        let msg = format!(
            "{}: read {n} record(s){counts}{failed_note}{notes_note}.",
            file_name_of(path)
        );
        let outcome = if failed.is_empty() { Ok(msg) } else { Err(msg) };
        let notes = notes
            .iter()
            .map(|note| format!("{}: {note}", file_name_of(path)));
        let items = failed.into_iter().chain(notes).map(LogEntry::error);
        self.end_reductions(outcome, items.collect(), start..start + n, false);
    }

    /// End the job that reduced the groups at `reduced`: report `outcome` with
    /// `items` and the [`note_line`] of each group, and answer the MCP request
    /// that started the job. An import that is `watched` answers no request: the
    /// Watcher keeps the items.
    fn end_reductions(
        &mut self,
        outcome: Result<String, String>,
        mut items: Vec<LogEntry>,
        reduced: impl IntoIterator<Item = usize>,
        watched: bool,
    ) {
        let lines = (reduced.into_iter())
            .filter_map(|i| note_line(&self.session.groups[i], &[]))
            .map(LogEntry::info);
        items.extend(lines);
        if watched {
            self.watcher.import_told(&items);
        }
        let told = self.status.report(outcome, items);
        if let Some(call) = self.mcp_job_reply.take() {
            self.answer(call, told);
        }
    }

    /// Write the run set ([`Session::run_targets`]: the checked groups, or
    /// the current one) to `path` as an Athena project, each group with the
    /// settings it was reduced with. The outcome goes on the status line and
    /// is returned with the notes on the save on the lines below.
    fn save_athena(&mut self, path: &std::path::Path) -> Result<String, String> {
        let mut notes = Vec::new();
        let fallback = self.settings();
        let outcome = self.write_athena(path, &fallback, &mut notes);
        self.status.report(outcome, notes)
    }

    fn write_athena(
        &self,
        path: &std::path::Path,
        fallback: &ReduceParams,
        notes: &mut Vec<LogEntry>,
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
            fallback,
            &format!("XAFSView {}", env!("CARGO_PKG_VERSION")),
        );
        outputs::write_named(path, &exported.project.to_bytes())
            .map_err(|e| format!("{}: not saved: {e}", file_name_of(path)))?;
        let with = if foils > 0 {
            format!(" with {foils} reference foil(s)")
        } else {
            String::new()
        };
        let beside = match self.work_beside(saved.len()).join(", ") {
            none if none.is_empty() => none,
            work => format!(" Not in the file: {work}."),
        };
        let msg = format!(
            "Saved {} group(s){with} to {}{}.{beside}",
            saved.len(),
            file_name_of(path),
            notes_note(exported.notes.len(), "save")
        );
        notes.extend(
            exported
                .notes
                .iter()
                .map(|note| LogEntry::error(format!("{}: {note}", file_name_of(path)))),
        );
        Ok(msg)
    }

    /// Load a FEFF `chi.dat` as the **Theory** standard — the `k_std`/`chi_std`
    /// constraint applied by AUTOBK so the background does not absorb real
    /// first-shell amplitude. Entry point is the "Theory" row in the Autobk tab's
    /// Data box.
    fn open_theory_file(&mut self) {
        let mut dlg = crate::desktop::FileDialog::new().add_filter("FEFF chi.dat", &["dat"]);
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
        let mut items = Vec::new();
        let read = read_columns(&path, None, |_| vec![0, 1]);
        let outcome = match read.and_then(|(file, left_out)| {
            let file = file.sorted_by(0);
            let column = |i| file.column(i).ok_or(ReadError::NoData);
            Ok((column(0)?.to_vec(), column(1)?.to_vec(), left_out))
        }) {
            Ok((k, chi, left_out)) => {
                items.extend(left_out.map(|s| file_left_out(&path, s)));
                match feffit::xasproc::check_standard(&k, &chi) {
                    Ok(()) => {
                        let n = k.len();
                        let name = path.file_name().map_or_else(
                            || path.display().to_string(),
                            |n| n.to_string_lossy().into_owned(),
                        );
                        self.reduction.theory = Some(TheoryStd { name, k, chi });
                        Ok(format!("Loaded theory χ(k) standard: {n} points"))
                    }
                    Err(e) => Err(format!("Theory open failed: {e}")),
                }
            }
            Err(e) => Err(format!("Theory open failed: {e}")),
        };
        self.status.report(outcome, items)
    }

    /// Build `mu(E)` from `import`'s file and selection and add it as a group,
    /// made current. Returns whether it was built; the status line has the
    /// outcome, and `told` what was left out of it.
    fn build_xmu(&mut self, import: &ImportState, told: &mut Vec<LogEntry>) -> bool {
        let of = import
            .file()
            .path
            .as_deref()
            .map_or_else(String::new, |p| format!("{}: ", p.display()));
        let spec = match import.to_spec() {
            Ok(spec) => spec,
            Err(e) => {
                self.status.error(format!("Calc XMU failed: {of}{e}"));
                return false;
            }
        };
        let built = feffit::xasdata::build_group(
            import.file(),
            &spec,
            import.reference(),
            import.monitor_policy(),
        );
        match built {
            Ok((mut g, left_out)) => {
                told.extend(left_out.map(|s| LogEntry::info(format!("{of}{s}"))));
                if g.filename
                    .as_deref()
                    .and_then(feffit::xasdata::group_name_from_path)
                    .is_none()
                {
                    g.label = format!("group{}", self.session.groups.len() + 1);
                }
                let n = g.energy.len();
                let idx = self.session.add_group(g);
                // Persist μ(E) as a .xmu next to the source (the original's
                // "Output file").
                let xmu = self.run_writes(self.saving, |app| {
                    let mut places = ScanPlaces::of(&app.session.groups);
                    app.write_xmu_output(&mut places, idx)
                });
                let xmu = match xmu {
                    None => String::new(),
                    Some(Ok(path)) => {
                        format!(" · wrote {}{}", file_name_of(&path), to_folders([&path]))
                    }
                    Some(Err(e)) => format!(" · .xmu not written: {e}"),
                };
                self.status.info(format!("Built μ(E): {n} points{xmu}"));
                self.reduction.graph = GraphType::MuBkg;
                true
            }
            Err(e) => {
                self.status.error(format!("Calc XMU failed: {of}{e}"));
                false
            }
        }
    }

    /// Write what a run that has ended leaves in the folders by itself, if the
    /// `saving` mode it began with has it so. What a run says of files follows
    /// from what this returns.
    fn run_writes<T>(&mut self, saving: Saving, write: impl FnOnce(&mut Self) -> T) -> Option<T> {
        saving.runs_write().then(|| write(self))
    }

    /// Persist the μ(E) of the session's group `idx` as a `.xmu` text file next
    /// to its source file (else in the Data or the Autobk folder), under the
    /// source's name and its [`file_number`](XasGroup::file_number). Returns the
    /// written file, or a reason on failure.
    fn write_xmu_output(
        &self,
        places: &mut ScanPlaces,
        idx: usize,
    ) -> Result<std::path::PathBuf, String> {
        let g = &self.session.groups[idx];
        let input = g.filename.as_deref();
        let folders = &self.session.folders;
        let beside = source_dir(g);
        let dir = beside
            .or(folders.data_dir.as_deref())
            .or(folders.autobk_dir.as_deref())
            .map(std::path::Path::to_path_buf);
        // The scans of several folders come together elsewhere, under one name.
        let source = input.map(|path| match path.file_name() {
            Some(name) if beside.is_some() => name.to_string_lossy().into_owned(),
            _ => path.display().to_string(),
        });
        let mut stem = input
            .and_then(feffit::xasdata::group_name_from_path)
            .unwrap_or_else(|| g.label.clone());
        if let Some(i) = g.file_number {
            stem.push_str(&format!("{i:04}"));
        }
        let from = source.as_deref();
        let content = crate::chi_io::xmu_string(&g.label, from, &g.edits, &g.energy, &g.mu);
        let place = places.place(&stem, dir, source);
        let mut written = place.write([Some(content)]).whole()?;
        Ok(written.paths.remove(0))
    }

    /// Recompute the reduction (normalize → AUTOBK → FT) of the group at `at`
    /// with the fields' settings. This is the live-preview path used when an Autobk
    /// parameter changes: it does NOT write χ files to disk — that stays the
    /// explicit "Autobk Start" action. Returns whether the reduction succeeded.
    /// The status line reports either outcome, so a failure's message never
    /// outlives it.
    fn recompute_reduction(&mut self, at: usize) -> bool {
        let p = self.reduction.reduce_params();
        let Some(outcome) = self.session.reduce(at, |g| reduce_ui::reduce(g, &p)) else {
            return false;
        };
        self.reduction.applied();
        let g = &self.session.groups[at];
        let of = if self.session.current == Some(at) {
            String::new()
        } else {
            format!("{}: ", g.label)
        };
        match (&outcome, Stages::of(g)) {
            (Ok(()), Stages::Normalize) => self.status.info(format!(
                "{of}XANES, normalized only (no background): E₀ = {:.2} eV{}",
                g.e0.unwrap_or(0.0),
                note_tail(g)
            )),
            (Ok(()), _) => {
                let done = reduced_line("AUTOBK preview", g);
                self.status.info(format!("{of}{done}{}", note_tail(g)));
            }
            (Err(e), Stages::Transform) => self
                .status
                .error(format!("Fourier transforms failed for {}: {e}", g.label)),
            (Err(e), _) => self
                .status
                .error(format!("AUTOBK failed for {}: {e}", g.label)),
        }
        outcome.is_ok()
    }

    /// Reduce the group whose settings were edited by hand with the new ones.
    /// Those of a group that is gone go with it.
    fn end_edit(&mut self) {
        let Some(edit) = self.reduction.edit.take() else {
            return;
        };
        match self.session.groups.place(edit.of) {
            Some(at) if self.reduction.reduce_params() != edit.from => {
                self.recompute_reduction(at);
            }
            Some(_) => {}
            None => self.reduction.load(&edit.from),
        }
    }

    fn follow_current(&mut self) {
        let Session {
            groups, current, ..
        } = &self.session;
        let pick = Pick::of(groups, *current);
        self.reduction
            .follow_group(pick.get(groups).map(|g| (pick, g)));
    }

    /// End the edits whose field still has the cursor, as leaving it does. An
    /// MCP request, a screen reader's click and the watcher do not move it.
    fn end_edits(&mut self) {
        self.end_edit();
        self.import.end_edit();
    }

    /// The reduction's settings, for a job or a saved file: every edit ends
    /// first.
    fn settings(&mut self) -> ReduceParams {
        self.end_edits();
        self.reduction.reduce_params()
    }

    fn end_finished_edit(&mut self, ctx: &egui::Context) {
        if !self.reduction.editing(ctx, self.session.current_stamp()) {
            self.end_edit();
        }
    }

    /// Run AUTOBK on every group in the run set ([`Session::run_targets`]: the
    /// checked groups, or the current group when nothing is checked) and write
    /// each group's χ files. A single target keeps the original single-Autobk
    /// behaviour (the editable "Output file" stem, detailed status); several use
    /// each group's own stem.
    ///
    /// The reduction runs on a background job (one progress tick per group, the
    /// UI stays live — a 66-scan series froze the frame for seconds when this
    /// ran inline); [`finish_reduction`](Self::finish_reduction) applies the
    /// results, writes the files, and answers a parked MCP reply. Returns
    /// whether the job started — `false` means the refusal reason is already on
    /// the status line (nothing to reduce, or the job slot is busy).
    fn run_reduction(&mut self) -> bool {
        // The run may be of other groups than the one edited.
        let p = self.settings();
        let targets = self.session.run_targets();
        if targets.is_empty() {
            self.status.error("No data to reduce.");
            return false;
        }
        // Snapshot the targets for the worker.
        let items: Vec<(Stamp, XasGroup)> = targets
            .iter()
            .map(|&idx| {
                let groups = &self.session.groups;
                (groups.stamp(idx), groups[idx].clone())
            })
            .collect();
        let typed = match targets[..] {
            [only] => {
                let group = Pick::of(&self.session.groups, Some(only));
                self.reduction.typed_stem(group)
            }
            _ => Ok(None),
        };
        let saving = self.saving;
        if saving.runs_write()
            && let Err(e) = typed
        {
            self.status.error(e);
            return false;
        }
        let current = self.session.current_stamp();
        let targets_len = targets.len();
        let total = items.len();
        let started = self.jobs.start("AUTOBK", total, move |job| {
            use rayon::prelude::*;
            let done = std::sync::atomic::AtomicUsize::new(0);
            let outcomes: Vec<Reduced> = items
                .into_par_iter()
                .map(|(of, mut g)| {
                    let r = reduce_ui::reduce(&mut g, &p);
                    job.progress(done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
                    (of, g, r)
                })
                .collect();
            Box::new(move |app: &mut Self| {
                app.finish_reduction(outcomes, targets_len, typed, current, saving)
            })
        });
        if !started {
            self.status.error(JOB_BUSY);
        }
        started
    }

    /// Those of `idxs` whose group has a μ(E) to work on, and a log entry for
    /// each of the others, such as one read from a χ(k) file.
    fn with_mu(&self, idxs: impl IntoIterator<Item = usize>) -> (Vec<usize>, Vec<LogEntry>) {
        let mut with = Vec::new();
        let mut without = Vec::new();
        for idx in idxs {
            match self.session.groups.get(idx) {
                Some(g) if g.mu.is_empty() => without.push(LogEntry::info(format!(
                    "{}: no μ(E) — left as it is",
                    g.label
                ))),
                Some(_) => with.push(idx),
                None => {}
            }
        }
        (with, without)
    }

    /// Apply a finished AUTOBK job: write each reduced group's χ outputs, put
    /// the groups back into the session (found by their stamps — the session
    /// may have changed while the job ran; groups removed or changed are
    /// dropped with a log entry), refresh the plots, answer a parked MCP
    /// `run_autobk` reply, and rebuild the In-situ map when its Re-reduce &
    /// build asked for this run. A group whose reduction failed goes back
    /// cleared of its stale results, and is neither written nor counted.
    fn finish_reduction(
        &mut self,
        outcomes: Vec<Reduced>,
        targets_len: usize,
        typed: Result<Option<Stem>, String>,
        current: Option<Stamp>,
        saving: Saving,
    ) {
        let single = targets_len == 1;
        let mut reduced: Vec<usize> = Vec::new();
        let mut failed: Vec<String> = Vec::new();
        let mut current_info: Option<String> = None;
        let mut dropped: Vec<String> = Vec::new();
        let mut xanes_e0 = None;
        for (of, g, outcome) in outcomes {
            let now = match self.write_back(of) {
                Ok(now) => now,
                Err(why) => {
                    dropped.push(format!(
                        "{}: group {why} while AUTOBK ran — its result was dropped",
                        g.label
                    ));
                    continue;
                }
            };
            if let Err(e) = outcome {
                failed.push(format!("{}: {e}", g.label));
                self.session.reduce(now, |slot| *slot = g);
                continue;
            }
            reduced.push(now);
            if Stages::of(&g) == Stages::Normalize {
                xanes_e0 = g.e0;
            }
            if current == Some(of) {
                current_info = Some(reduced_line("AUTOBK done", &g));
            }
            self.session.reduce(now, |slot| *slot = g);
        }
        let files = self.run_writes(saving, |app| {
            app.save_chi_outputs(reduced.iter().copied(), typed, None)
        });
        let saved_note = saved_note(&files);
        let (saved, write_failed) = files.unwrap_or_default();
        let fail = no_chi_files_note(&write_failed);
        let drop_note = if dropped.is_empty() {
            String::new()
        } else {
            format!(", {} dropped (group changed or removed)", dropped.len())
        };
        let skip_note = if failed.is_empty() {
            String::new()
        } else {
            format!(", {} skipped (reduction failed)", failed.len())
        };
        let first = reduced.first().map(|&i| &self.session.groups[i]);
        let notes = first.map_or_else(String::new, note_tail);
        let msg = if single && let Some(f) = failed.first() {
            format!("AUTOBK: {f}")
        } else if single && let Some(e0) = xanes_e0 {
            format!("XANES, normalized only (no background, no χ): E₀ = {e0:.2} eV{notes}")
        } else {
            match (single, current_info, saved.first().map(Vec::as_slice)) {
                (true, Some(done), Some([kp, rp, ..])) => {
                    let to = to_folders([kp, rp]);
                    let (kp, rp) = (file_name_of(kp), file_name_of(rp));
                    format!("{done} · saved {kp} + {rp}{to}{notes}")
                }
                (true, Some(done), _) => format!("{done}{fail}{notes}"),
                _ => format!(
                    "AUTOBK: reduced {} group(s){saved_note}{}{fail}{drop_note}{skip_note}",
                    reduced.len(),
                    part_note(reduced.iter().map(|&i| &self.session.groups[i])),
                ),
            }
        };
        let wrong = [dropped, failed, reasons(write_failed)].concat();
        let outcome = if wrong.is_empty() { Ok(msg) } else { Err(msg) };
        let items = wrong.into_iter().map(LogEntry::error).collect();
        // Show the whole batch at once when several were reduced.
        if targets_len > 1 {
            self.show_all_groups = true;
        }
        self.end_reductions(outcome, items, reduced, false);
        // The In-situ window's Re-reduce & build: the groups now carry the
        // fresh reduction, so rebuild its map. A write failure doesn't block
        // this — the in-memory χ the map reads is valid regardless.
        if std::mem::take(&mut self.insitu_rebuild_after_reduce) {
            self.insitu.build_from_groups(&self.session.groups);
        }
    }

    /// Write the χ files of each group at `idxs` that has them, at its place
    /// among all the session's groups and `beside` the files of that name, or
    /// those of the only one under the name `typed` into "Output file" for it.
    /// Returns the paths each group's went to, χ(k) and χ(R) first, and each group
    /// whose were not written, with the reason.
    fn save_chi_outputs(
        &mut self,
        idxs: impl IntoIterator<Item = usize>,
        typed: Result<Option<Stem>, String>,
        beside: Option<&Stem>,
    ) -> (Vec<Vec<std::path::PathBuf>>, NotWritten) {
        let idxs: Vec<usize> = idxs.into_iter().collect();
        let wanted: &[usize] = if typed == Ok(None) { &idxs } else { &[] };
        let mut places = self.chi_places(wanted, beside);
        let sources = Sources::of(&self.session.groups);
        let mut saved = Vec::new();
        let mut failed = Vec::new();
        for i in idxs {
            let g = &self.session.groups[i];
            if g.k.as_deref().is_none_or(<[f64]>::is_empty) || g.r.is_none() {
                continue;
            }
            let of = typed
                .clone()
                .and_then(|typed| Ok((typed, self.chi_files(g)?)));
            let (typed, files) = match of {
                Ok(of) => of,
                Err(e) => {
                    failed.push((i, format!("{}: χ not written: {e}", g.label)));
                    continue;
                }
            };
            let written = match &typed {
                Some(stem) => {
                    let dir = chi_output_dir(&self.session.folders, g);
                    let owner = Owner::of_group(&self.session.groups, i);
                    outputs::CHI.write_typed(dir.as_deref(), stem, &owner, files, &sources)
                }
                None => places.write(i, files),
            };
            match written.whole() {
                Ok(written) => saved.push(written.paths),
                Err(e) => failed.push((i, format!("{}: χ write failed: {e}", g.label))),
            }
        }
        self.own_chi_stems.1.clear();
        (saved, failed)
    }

    /// Where the χ files of the groups at `idxs` go, `beside` those of that name.
    fn chi_places(&self, idxs: &[usize], beside: Option<&Stem>) -> Places<4> {
        let folders = &self.session.folders;
        let dir = |g: &XasGroup| chi_output_dir(folders, g);
        outputs::CHI.places_beside(beside, &self.session.groups, idxs, dir)
    }

    /// The current group and the stem its χ files would take. The disk is asked
    /// again only when a name or folder this rests on has changed, or χ files
    /// were written: the "Output file" field shows it on every frame.
    fn own_chi_stem(&mut self) -> Option<(Pick, String)> {
        use std::hash::{Hash as _, Hasher as _};
        let current = self.session.current?;
        let mut hasher = std::hash::DefaultHasher::new();
        let folders = &self.session.folders;
        (&folders.autobk_dir, &folders.data_dir).hash(&mut hasher);
        let groups = &self.session.groups;
        for (i, g) in groups.iter().enumerate() {
            (groups.stamp(i).id(), &g.label, &g.filename).hash(&mut hasher);
        }
        let key = hasher.finish();
        if self.own_chi_stems.0 != key {
            self.own_chi_stems = (key, HashMap::new());
        }
        if !self.own_chi_stems.1.contains_key(&current) {
            let places = self.chi_places(&[current], None);
            self.own_chi_stems.1.extend(places.stems());
        }
        let stem = self.own_chi_stems.1.get(&current)?.clone();
        Some((Pick::of(&self.session.groups, Some(current)), stem))
    }

    /// The contents of the AUTOBK outputs the original's "Output file" produces,
    /// as [`outputs::CHI`] orders them: χ(k) (k, χ), χ(R) (R, |χ|, Re, Im), and
    /// the background pair μ0(E) and μ0−μ in k. A χ without a number is an error
    /// that names it.
    fn chi_files(&self, g: &XasGroup) -> Result<[Option<String>; 4], String> {
        use crate::chi_io::{chik_string, complex5_string, xy_string};
        // The same provenance header as the FEFFIT outputs, with the FT this
        // χ(R) came from: the group's, which the Autobk tab may no longer show.
        let fallback = self.reduction.reduce_params();
        let ft = &g.settings(&fallback).ft;
        let header = crate::chi_io::provenance_header(g, ft.kmin, ft.kmax, ft.kweight, ft.dk);
        let k = g.k.as_deref().unwrap_or(&[]);
        let chi = g.chi.as_deref().unwrap_or(&[]);
        let chi_r = complex5_string(
            &header,
            "r",
            g.r.as_deref().unwrap_or(&[]),
            g.chir_mag.as_deref().unwrap_or(&[]),
            g.chir_re.as_deref().unwrap_or(&[]),
            g.chir_im.as_deref().unwrap_or(&[]),
        )?;
        let bkg_e = g
            .bkg
            .as_deref()
            .filter(|bkg| !g.energy.is_empty() && bkg.len() == g.energy.len())
            .map(|bkg| xy_string(&header, " energy            bkg", &g.energy, bkg));
        // The k-space background is μ0−μ on the k grid, i.e. −edge_step·χ
        // (χ = (μ−μ0)/edge_step).
        let bkg_k = g.edge_step.filter(|_| g.chi.is_some()).map(|step| {
            let bkg_k: Vec<f64> = chi.iter().map(|&c| -step * c).collect();
            xy_string(&header, " k                 bkg", k, &bkg_k)
        });
        Ok([
            Some(chik_string(&header, k, chi)?),
            Some(chi_r),
            bkg_e,
            bkg_k,
        ])
    }

    /// Write the FEFFIT transforms the original's Plot Data reads, the data and
    /// (once fitted) the model in k/r/q space, to its place among `places`. The
    /// files name the group at `group_idx`, the one this `plot` was fitted from,
    /// so a multi-group Feffit Run writes each group's own provenance, not the
    /// current selection's.
    fn write_feffit_outputs(
        &self,
        plot: &FeffitPlot,
        places: &mut Places<6>,
        group_idx: usize,
    ) -> Result<Written, String> {
        let files = plot.output_files(&self.session.groups[group_idx])?;
        places.write(group_idx, files).whole()
    }

    /// Where the FEFFIT files of the groups at `idxs` go, whichever button writes
    /// them.
    fn feffit_places(&self, idxs: &[usize]) -> Places<6> {
        let folders = &self.session.folders;
        let dir = |g: &XasGroup| output_dir(&folders.feffit_dir, folders, g);
        outputs::FEFFIT.session_places(&self.session.groups, idxs, dir)
    }

    /// Write the batch panel's FEFFIT `.dat`/`.fit` transforms (one set per
    /// fitted group) to the Feffit folder — the same destination the single-fit
    /// `write_feffit_outputs` uses — reporting the outcome.
    fn write_feffit_output_files(&mut self) -> Result<String, String> {
        let fits = self.feffit_batch.feffit_output_files(&self.session.groups);
        let (mut written, failed) = self.write_fits(fits);
        let what = format!("{} χ data+fit", written.paths.len());
        let groups = format!("{} group(s)", failed.len());
        written.failed = reasons(failed);
        self.report_written(written, &what, &groups, Vec::new())
    }

    /// Write the files of each fit, given with the index of its group.
    fn write_fits(&self, files: Vec<(usize, OutputFiles)>) -> (Written, NotWritten) {
        let fitted: Vec<usize> = files.iter().map(|(idx, _)| *idx).collect();
        let mut places = self.feffit_places(&fitted);
        let (mut written, mut failed) = (Written::default(), Vec::new());
        for (idx, files) in files {
            match files.and_then(|files| places.write(idx, files).whole()) {
                Ok(files) => written.add(files),
                Err(e) => {
                    let label = &self.session.groups[idx].label;
                    failed.push((idx, format!("{label}: .dat/.fit not written: {e}")));
                }
            }
        }
        (written, failed)
    }

    /// The File menu's "Write text files": the files a run writes, of every group
    /// there is, whatever is checked: the `.xmu` of each built from a scan, the χ
    /// files of each with a χ(R), and those of the Feffit tab's last fits.
    fn write_text_files(&mut self) -> Result<String, String> {
        let all = 0..self.session.groups.len();
        let (mut xmu, mut failed) = (Vec::new(), Vec::new());
        let mut places = ScanPlaces::of(&self.session.groups);
        for i in all.clone() {
            let g = &self.session.groups[i];
            if g.columns_read.is_none() || g.mu.is_empty() {
                continue;
            }
            match self.write_xmu_output(&mut places, i) {
                Ok(path) => xmu.push(path),
                Err(e) => failed.push((i, format!("{}: .xmu not written: {e}", g.label))),
            }
        }
        let xmu = (xmu, failed);
        let mut chi = (Vec::new(), Vec::new());
        // First, as it goes over the files of its name; the others go beside them.
        let current = Pick::of(&self.session.groups, self.session.current);
        let typed = self.reduction.typed_stem(current);
        let named = self.session.current.filter(|_| typed != Ok(None));
        let others: Vec<usize> = all.filter(|&i| Some(i) != named).collect();
        let stem = typed.clone().ok().flatten();
        for (idxs, typed, beside) in [
            (Vec::from_iter(named), typed, None),
            (others, Ok(None), stem.as_ref()),
        ] {
            let (paths, failed) = self.save_chi_outputs(idxs, typed, beside);
            chi.0.extend(paths.into_iter().flatten());
            chi.1.extend(failed);
        }
        let groups = &self.session.groups;
        let focused = self.feffit_tab_run.focused_place(groups);
        let focused = focused.zip(self.feffit.plot());
        let others = self.feffit_tab_run.placed(groups);
        let fits = (focused.into_iter())
            .chain(others.map(|(i, _, plot)| (i, plot)))
            .map(|(i, plot)| (i, plot.output_files(&groups[i])))
            .collect();
        let (mut written, failed) = self.write_fits(fits);
        let fits = (std::mem::take(&mut written.paths), failed);

        let (mut failed, mut what) = (Vec::new(), Vec::new());
        for (kind, (paths, not)) in [(".xmu", xmu), ("χ", chi), (".dat/.fit", fits)] {
            if !paths.is_empty() || !not.is_empty() {
                what.push(format!("{} {kind}", paths.len()));
            }
            written.paths.extend(paths);
            failed.extend(not);
        }
        if what.is_empty() {
            let e = "No text file to write: no group was built from a scan or has a χ(R), \
                     and the Feffit tab has no fit.";
            self.status.error(e);
            return Err(e.to_owned());
        }
        let groups: std::collections::HashSet<usize> = failed.iter().map(|(i, _)| *i).collect();
        written.failed = reasons(failed);
        let groups = format!("{} group(s)", groups.len());
        self.report_written(written, &what.join(", "), &groups, Vec::new())
    }

    /// Report the files `what` that a save put where, why each of the others is
    /// not there, which are those of `failed`, and the fitted paths they do not
    /// have.
    fn report_written(
        &mut self,
        written: Written,
        what: &str,
        failed: &str,
        left_out: Vec<String>,
    ) -> Result<String, String> {
        let extra = if written.failed.is_empty() {
            String::new()
        } else {
            format!(" ({failed} failed)")
        };
        let without = left_out.first().map_or_else(String::new, |first| {
            format!(
                "; {} fitted path(s) left out (first: {first})",
                left_out.len()
            )
        });
        let to = to_folders(&written.paths);
        let msg = format!(
            "Saved {what} file(s){to}{extra}{}{without}.",
            beside_fits_note(written.beside.len())
        );
        let outcome = if written.failed.is_empty() {
            Ok(msg)
        } else {
            Err(msg)
        };
        let failed = written.failed.into_iter().map(LogEntry::error);
        let left_out = left_out.into_iter().map(LogEntry::info);
        self.status
            .report(outcome, failed.chain(left_out).collect())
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
        let p = self.settings();
        let total = self.session.groups.len();
        let groups: Vec<(Stamp, XasGroup)> = (0..total)
            .map(|idx| {
                let groups = &self.session.groups;
                (groups.stamp(idx), groups[idx].clone())
            })
            .collect();
        let saving = self.saving;
        let started = self.jobs.start("Multiple AUTOBK", total, move |job| {
            use rayon::prelude::*;
            // Each group reduces independently, so the per-group calls keep the
            // core fan-out while giving a progress tick per finished group.
            let done = std::sync::atomic::AtomicUsize::new(0);
            let outcomes: Vec<Reduced> = groups
                .into_par_iter()
                .map(|(of, mut g)| {
                    let r = reduce_ui::reduce(&mut g, &p);
                    job.progress(done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
                    (of, g, r)
                })
                .collect();
            Box::new(move |app: &mut Self| app.finish_multi_autobk(outcomes, saving))
        });
        if !started {
            self.status.error(JOB_BUSY);
        }
        started
    }

    /// Apply a finished Multiple-AUTOBK job: put the reduced groups back into
    /// the session (found by their stamps — the session may have changed while
    /// the job ran; groups removed or changed are dropped with a log entry),
    /// write each group's χ outputs, and refresh the plots.
    fn finish_multi_autobk(&mut self, outcomes: Vec<Reduced>, saving: Saving) {
        let mut dropped: Vec<String> = Vec::new();
        let mut failed: Vec<String> = Vec::new();
        let mut reduced: Vec<usize> = Vec::new();
        for (of, g, outcome) in outcomes {
            let now = match self.write_back(of) {
                Ok(now) => now,
                Err(why) => {
                    dropped.push(format!(
                        "{}: group {why} while Multiple AUTOBK ran — its result was dropped",
                        g.label
                    ));
                    continue;
                }
            };
            match outcome {
                Ok(()) => reduced.push(now),
                Err(e) => failed.push(format!("{}: {e}", g.label)),
            }
            self.session.reduce(now, |slot| *slot = g);
        }
        let files = self.run_writes(saving, |app| {
            app.save_chi_outputs(reduced.iter().copied(), Ok(None), None)
        });
        let saved_note = saved_note(&files);
        let (_, write_failed) = files.unwrap_or_default();
        let n = reduced.len();
        let part_note = part_note(reduced.iter().map(|&i| &self.session.groups[i]));
        let failed_note = failed_note(&failed);
        let fail = no_chi_files_note(&write_failed);
        let drop_note = if dropped.is_empty() {
            String::new()
        } else {
            format!(", {} dropped (group changed or removed)", dropped.len())
        };
        let msg = format!(
            "Multiple AUTOBK: reduced {n} group(s){saved_note}{part_note}{fail}{drop_note}{failed_note}."
        );
        let wrong = [dropped, failed, reasons(write_failed)].concat();
        let outcome = if wrong.is_empty() { Ok(msg) } else { Err(msg) };
        let items = wrong.into_iter().map(LogEntry::error).collect();
        // Show the whole batch at once, not just the current group.
        self.show_all_groups = true;
        self.end_reductions(outcome, items, reduced, false);
    }

    /// Build `paths` into groups as `setup` reads them, on the job slot. The
    /// header-skip override applies to every file (`None`: each detects its
    /// own); numbering appends a sequence number to each `.xmu`. `skipped` are
    /// the files the caller left out, to report with the outcome; `watched`
    /// tells the Data watcher what failed or was not read whole.
    fn build_xmu_with(
        &mut self,
        paths: Vec<std::path::PathBuf>,
        setup: BatchSetup,
        skipped: Vec<LogEntry>,
        watched: bool,
    ) {
        let ReduceParams {
            pre,
            autobk: bk,
            ft,
            xftr: xr,
        } = self.settings();
        let total = paths.len();
        let saving = self.saving;
        let started = self.jobs.start("Batch μ(E)", total, move |job| {
            // Read + build + auto-reduce on the worker; the built groups are
            // owned here (nothing shared), so the main-thread apply only writes
            // the .xmu files and appends them to the session. Failures carry
            // their per-file reason back for the log.
            let mut files = Vec::with_capacity(paths.len());
            let mut read_fail: Vec<String> = Vec::new();
            let mut told = skipped;
            for path in paths {
                match setup.read(&path) {
                    Ok((cf, left_out)) => {
                        told.extend(left_out.map(|s| file_left_out(&path, s)));
                        files.push(cf);
                    }
                    Err(e) => read_fail.push(format!("{}: unreadable: {e}", path.display())),
                }
            }
            let mut built: Vec<XasGroup> = Vec::new();
            let mut build_fail: Vec<String> = Vec::new();
            let results = feffit::xasdata::make_xmu_batch(
                &files,
                &setup.spec,
                setup.reference,
                setup.monitors,
            );
            for (i, result) in results.into_iter().enumerate() {
                match result {
                    Ok((mut group, left_out)) => {
                        // Record the source path (as the single-file paths do) so
                        // each group's later χ-file write falls back to its own
                        // folder; the .xmu write reads it back in the apply.
                        group.filename = files.get(i).and_then(|f| f.path.clone());
                        if let (Some(path), Some(s)) = (&group.filename, left_out) {
                            told.push(file_left_out(path, s));
                        }
                        group.file_number = setup.number.then_some(i + 1);
                        built.push(group);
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
                .map(|g| {
                    let r = feffit::xasdata::reduce_group(g, &pre, &bk, &ft, &xr, 1.0);
                    job.progress(done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1);
                    r
                })
                .collect();
            Box::new(move |app: &mut Self| {
                let built = built.into_iter().zip(outcomes).collect();
                app.finish_build_xmu(built, told, read_fail, build_fail, watched, saving)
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
            let notes = self.put_group_changes(changes);
            self.watcher.import_told(&notes);
            let _ = self.status.tell(Ok(String::new()), notes);
            if let Some((paths, setup)) = self.watcher.take_queue(&self.session.groups) {
                self.build_xmu_with(paths, setup, Vec::new(), true);
            }
        }
        for m in self.watcher.take_messages() {
            self.status.info(m);
        }
    }

    /// Apply a finished batch-μ(E) job: report the per-file failures, write each
    /// built group's `.xmu`, append the groups to the session, write the χ
    /// files of those the job also reduced, as the Autobk tab's Start would —
    /// the manual promises them from this button too — and refresh the plots.
    fn finish_build_xmu(
        &mut self,
        groups: Vec<(XasGroup, Result<(), ReduceError>)>,
        told: Vec<LogEntry>,
        read_fail: Vec<String>,
        build_fail: Vec<String>,
        watched: bool,
        saving: Saving,
    ) {
        let (read_errors, build_errors) = (read_fail.len(), build_fail.len());
        let built = groups.len();
        let start = self.session.groups.len();
        let mut reduced: Vec<usize> = Vec::new();
        let mut failed: Vec<String> = Vec::new();
        // All added first: no `.xmu` lands on a file another of them was read from.
        let mut added: Vec<usize> = Vec::new();
        for (g, outcome) in groups {
            let idx = self.session.add_group(g);
            added.push(idx);
            let label = &self.session.groups[idx].label;
            match outcome {
                Ok(()) => reduced.push(idx),
                Err(e) => failed.push(format!("{label}: {e}")),
            }
        }
        let files = self.run_writes(saving, |app| {
            let (mut xmu_saved, mut xmu_failed) = (Vec::new(), Vec::new());
            let mut places = ScanPlaces::of(&app.session.groups);
            for idx in added {
                match app.write_xmu_output(&mut places, idx) {
                    Ok(path) => xmu_saved.push(path),
                    Err(e) => {
                        let label = &app.session.groups[idx].label;
                        xmu_failed.push(format!("{label}: .xmu not written: {e}"));
                    }
                }
            }
            let chi = app.save_chi_outputs(start..start + built, Ok(None), None);
            ((xmu_saved, xmu_failed), chi)
        });
        if built > 0 {
            self.reduction.graph = GraphType::MuBkg;
            // Show every μ(E) just built at once, not just the last group.
            self.show_all_groups = true;
        }
        let (mut xmu_note, mut chi_note) = (String::new(), String::new());
        if let Some(((xmu_saved, xmu_failed), (chi_saved, chi_failed))) = &files {
            let (saved, not) = (xmu_saved.len(), xmu_failed.len());
            let to = to_folders(xmu_saved);
            xmu_note = format!(" wrote {saved} .xmu{to} ({not} not written),");
            if !reduced.is_empty() {
                let (saved, not) = (saved_chi(chi_saved), chi_failed.len());
                chi_note = format!(", saved {saved} ({not} group(s) not written)");
            }
        }
        let ((_, xmu_failed), (_, chi_failed)) = files.unwrap_or_default();
        let chi_failed = reasons(chi_failed);
        let part_note = part_note(reduced.iter().map(|&i| &self.session.groups[i]));
        let failed_note = failed_note(&failed);
        let msg = format!(
            "Batch μ(E): built {built},{xmu_note} build errors {build_errors}, \
             unreadable {read_errors}, AUTOBK reduced {}{chi_note}{part_note}{failed_note}.",
            reduced.len()
        );
        let wrong = [read_fail, build_fail, failed, xmu_failed, chi_failed].concat();
        let outcome = if wrong.is_empty() { Ok(msg) } else { Err(msg) };
        let mut items = told;
        items.extend(wrong.into_iter().map(LogEntry::error));
        self.end_reductions(outcome, items, reduced, watched);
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
        let groups = &self.session.groups;
        let of = groups.stamps(self.session.current);
        let (i, k, chi) = match self.wavelet_chi() {
            Ok(of) => of,
            Err(e) => {
                let label = self.session.current_group().map_or("", |g| &g.label);
                self.wavelet.set_failure(of, format!("{label}: {e}"));
                return Err(e);
            }
        };
        let Some(wt) = morlet_cwt(k, chi, &p) else {
            let label = &groups[i].label;
            let why =
                format!("{label}: {p}: transform failed — check R range vs k-step (Nyquist).");
            self.wavelet.set_failure(of, why);
            return Err("Wavelet transform failed (R range exceeds Nyquist?).".to_owned());
        };
        let told = self.wavelet.set_result(groups, i, p, wt);
        Ok(format!("Wavelet transform computed: {told}."))
    }

    /// The place of the current group and its χ(k) the wavelet transform takes,
    /// or why there is none.
    fn wavelet_chi(&self) -> Result<(usize, &[f64], &[f64]), String> {
        let current = self.session.current.zip(self.session.current_group());
        match current.map(|(i, g)| (i, &g.k, &g.chi)) {
            Some((i, Some(k), Some(chi))) if k.len() >= 2 => {
                crate::chi_io::numbers("χ(k)", chi, ("k", k))?;
                Ok((i, k, chi))
            }
            _ => Err("No χ(k) for the wavelet transform — run AUTOBK first.".to_owned()),
        }
    }

    /// Save the last wavelet `|W(k,R)|` result as a CSV matrix via a save dialog,
    /// reporting the outcome. No-op (with a status hint) when nothing has been
    /// computed yet or the user cancels the dialog.
    fn export_wavelet_csv(&mut self) {
        let Some((csv, since)) = self.wavelet.result_csv(&self.session.groups) else {
            self.status
                .error("No wavelet result to export — Compute first.");
            return;
        };
        let mut dlg = crate::desktop::FileDialog::new()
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
        match outputs::write_named(&path, &csv) {
            Ok(()) => self.status.info(format!(
                "Wavelet CSV saved to {}{}.",
                path.display(),
                since.tail()
            )),
            Err(e) => self.status.error(format!("Wavelet CSV save failed: {e}")),
        }
    }

    /// Remove the group at `idx`.
    fn remove_group(&mut self, idx: usize) {
        self.session.remove_group(idx);
        self.drop_fit_of_no_group();
    }

    /// Remove every group (the Data window's "Clear all").
    fn clear_groups(&mut self) {
        self.session.clear_groups();
        self.drop_fit_of_no_group();
    }

    /// Swap the group at `idx` with its neighbour (`up` = towards index 0);
    /// `false`, changing nothing, at that end of the list.
    fn move_group(&mut self, idx: usize, up: bool) -> bool {
        self.session.move_group(idx, up)
    }

    /// A removed group does not come back, so its fits go with it: held unseen
    /// they would go into a project file.
    fn drop_fit_of_no_group(&mut self) {
        let groups = &self.session.groups;
        if self.feffit_tab_run.drop_removed(groups) {
            self.feffit.clear_outcome();
        }
        self.feffit_batch.drop_removed(groups);
    }

    /// Where a job's result for the group it started from as `of` goes: the
    /// group's place, unless it was removed or changed since, when the result
    /// is dropped and the change stands.
    fn write_back(&self, of: Stamp) -> Result<usize, &'static str> {
        match self.session.groups.find(of) {
            Found::Same(i) => Ok(i),
            Found::Changed(_) => Err("changed"),
            Found::Removed => Err("removed"),
        }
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
            if !self.session.undo_edit(idx) {
                return Err("Nothing to undo.".to_owned());
            }
            let mut msg = format!("Undid last edit on {}.", self.session.groups[idx].label);
            self.after_mu_edit(idx, &mut msg);
            return Ok(msg);
        }

        let mut edited = self.session.groups[idx].clone();
        let g = &mut edited;
        if g.mu.is_empty() {
            return Err("Load a spectrum to edit.".to_owned());
        }
        let (changed, mut msg) = match action {
            CleanAction::AutoDeglitch(nsig) => {
                let n = feffit::xasdata::auto_deglitch(g, nsig).map_err(|e| e.to_string())?;
                if n > 0 {
                    (true, format!("Auto deglitch: removed {n} point(s)"))
                } else {
                    self.hold_glitches(Vec::new());
                    (false, format!("Auto deglitch: no candidates at {nsig}σ"))
                }
            }
            CleanAction::DeglitchPoint(e) => {
                let n = feffit::xasdata::deglitch_point(g, e).map_err(|e| e.to_string())?;
                (n > 0, format!("Deglitch: removed {n} point(s)"))
            }
            CleanAction::DeglitchRange(side, e1, e2) => {
                let n =
                    feffit::xasdata::deglitch_range(g, side, e1, e2).map_err(|e| e.to_string())?;
                (n > 0, format!("Deglitch range: removed {n} point(s)"))
            }
            CleanAction::Trim(lo, hi) => {
                let n = feffit::xasdata::trim(g, lo, hi).map_err(|e| e.to_string())?;
                (n > 0, format!("Trim: removed {n} point(s)"))
            }
            CleanAction::Smooth(sigma, form) => match feffit::xasdata::smooth_mu(g, sigma, form) {
                Ok(()) => (true, format!("Smoothed μ(E) (σ = {sigma} eV)")),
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
        self.session.edit(idx, edited);
        self.after_mu_edit(idx, &mut msg);
        Ok(msg)
    }

    /// Put a group tool's changes into the session: a group made is added
    /// (and becomes current), a group changed goes back at its index. Returns
    /// the [`note_line`] of each group, less what it told before.
    fn put_group_changes(&mut self, changes: Vec<GroupChange>) -> Vec<LogEntry> {
        let mut notes = Vec::new();
        let line = |g: &XasGroup, before: &[String]| Some(LogEntry::info(note_line(g, before)?));
        for c in changes {
            match c {
                GroupChange::Add(g) => {
                    notes.extend(line(&g, &[]));
                    self.status.info(format!("Added {}.", g.label));
                    self.session.add_group(g);
                }
                GroupChange::Replace(i, g) => {
                    notes.extend(line(&g, &self.session.groups[i].notes()));
                    self.session.change(i, |slot| *slot = g);
                }
            }
        }
        notes
    }

    fn apply_group_changes(&mut self, changes: Vec<GroupChange>) {
        let notes = self.put_group_changes(changes);
        let _ = self.status.tell(Ok(String::new()), notes);
    }

    /// An MCP reply from a group tool, with its changes put into the session.
    fn apply_group_tool(
        &mut self,
        r: Result<(String, Vec<GroupChange>), String>,
    ) -> Result<String, String> {
        let (msg, changes) = r?;
        let notes = self.put_group_changes(changes);
        self.status.tell(Ok(msg), notes)
    }

    /// What follows a μ(E) edit, or its undo, once group `edited` holds the
    /// new spectrum. The edit cleared the group's derived arrays
    /// ([`XasGroup::clear_derived`]: e0, χ(k), the FTs), which left the Autobk
    /// fields at "0.0 eV" and the k/R graphs blank until the next AUTOBK run;
    /// so the current group gets the same live-preview reduction a finished
    /// Autobk parameter edit gets ([`recompute_reduction`](Self::recompute_reduction): no χ file is
    /// written), with the result's E₀ and k-point count, or why it failed,
    /// appended to `msg`.
    fn after_mu_edit(&mut self, edited: usize, msg: &mut String) {
        if self.session.current == Some(edited) && !self.session.groups[edited].mu.is_empty() {
            if self.recompute_reduction(edited) {
                let g = &self.session.groups[edited];
                let e0 = g.e0.unwrap_or(0.0);
                let n = g.k.as_ref().map_or(0, |k| k.len());
                msg.push_str(&format!(" E₀ = {e0:.2} eV, {n} k-points{}.", note_tail(g)));
            } else {
                msg.push_str(&format!("; {}", self.status.line()));
            }
        }
    }

    /// Take what the last search of the current group found, and mark that alone.
    fn hold_glitches(&mut self, energies: Vec<f64>) {
        let of = self.session.groups.stamps(self.session.current);
        self.glitches = Held::new(energies, of);
        self.mark_glitches();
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
        let energies = feffit::xasdata::find_glitches(g, nsig).map_err(|e| e.to_string())?;
        self.hold_glitches(energies.clone());
        if energies.is_empty() {
            return Ok(format!("Auto deglitch: no candidates at {nsig}σ."));
        }
        // The markers are energies — show them on the E-space graph, which is
        // the Autobk tab's (the Edit μ(E) window can be driven from any tab).
        self.tab = Tab::Autobk;
        self.reduction.graph = GraphType::MuBkg;
        self.replot_active_tab();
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
    /// through here). It drops the undo snapshots of each group it changed:
    /// they no longer describe one edit. A group refused is left as it is.
    fn deglitch_targets(&mut self, nsig: f64) -> Deglitched {
        let targets = self.session.run_targets();
        let (with_mu, items) = self.with_mu(targets.iter().copied());
        let mut done = Deglitched {
            removed: 0,
            groups: 0,
            targeted: targets.len(),
            failed: Vec::new(),
            items,
        };
        for idx in with_mu {
            let mut g = self.session.groups[idx].clone();
            match feffit::xasdata::auto_deglitch(&mut g, nsig) {
                Ok(0) if self.session.current == Some(idx) => self.hold_glitches(Vec::new()),
                Ok(0) => {}
                Ok(n) => {
                    done.removed += n;
                    done.groups += 1;
                    self.session.change(idx, |slot| *slot = g);
                }
                Err(e) => done.failed.push(format!("{}: {e}", g.label)),
            }
        }
        done.items.extend(done.failed.iter().map(LogEntry::error));
        done
    }

    /// Auto-deglitch every group checked for Run (the batch counterpart of
    /// [`CleanAction::AutoDeglitch`], for a whole scan series in one pass).
    fn auto_deglitch_checked(&mut self, nsig: f64) -> (Result<String, String>, Vec<LogEntry>) {
        let done = self.deglitch_targets(nsig);
        let failed = failed_note(&done.failed);
        let outcome = if done.targeted == 0 {
            Err("No data to deglitch.".to_owned())
        } else if done.removed == 0 {
            Ok(format!(
                "Auto deglitch: no candidates at {nsig}σ in {} group(s){failed}.",
                done.targeted - done.failed.len()
            ))
        } else {
            Ok(format!(
                "Auto deglitch: removed {} point(s) across {}/{} group(s){failed} — \
                 re-run Autobk. Undo unavailable after a batch edit.",
                done.removed, done.groups, done.targeted
            ))
        };
        (outcome, done.items)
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

    /// Edit μ(E)'s "use clicked": the last clicked data point's energy, only
    /// when it is an energy of the group being edited — the shared plot must
    /// be showing the Autobk tab's graph (the Feffit tab draws k/R/q on the
    /// same plot) in an energy space, and the clicked curve must be the current
    /// group's, not another group's Show-all overlay.
    fn picked_energy(&self) -> Option<f64> {
        if self.tab != Tab::Autobk || !self.reduction.graph.x_is_energy() {
            return None;
        }
        let cur = self.session.current_stamp()?;
        match self.plot.last_pick()? {
            (crate::plot::CurveOf::Group(of), x) if of.same_group(cur) => Some(x),
            _ => None,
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
                                self.feffit_tab_run
                                    .focused_place(&self.session.groups)
                                    .map(|i| (i, &self.session.groups[i])),
                                self.session
                                    .current
                                    .and_then(|i| Some((i, self.session.groups.get(i)?))),
                            )
                            .or(feffit_action.take());
                        // Exit sits directly below the controls (그림 1-2-2-2), no gap.
                        ui.add_space(6.0);
                        // Run fits every checked group (shared with the Autobk tab); this
                        // row shows and opens that selection.
                        when_some(ui, (n_groups > 0).then_some(()), |ui, ()| {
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
                        });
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
            Some(FeffitAction::Replot) => self.replot_active_tab(),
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
                action = self.feffit_batch.panel(
                    ui,
                    &self.session.groups,
                    &mut self.session.selected,
                    &self.feffit,
                );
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
        let mut dlg =
            crate::desktop::FileDialog::new().add_filter("FEFF path (feffNNNN.dat)", &["dat"]);
        let atoms = self.session.folders.atoms_dir.as_deref();
        if let Some(dir) = self.feff_tab.last_folder(atoms).or(atoms) {
            dlg = dlg.set_directory(dir);
        }
        let Some(paths) = dlg.pick_files() else {
            return;
        };
        let mut added = 0usize;
        let mut failed = Vec::new();
        for path in paths {
            let name = file_name_of(&path);
            match feffit::feffdat::FeffPath::from_path(&path) {
                Ok(fp) => {
                    self.feffit.add_path(name, fp);
                    added += 1;
                }
                Err(e) => failed.push(format!("{name}: {e}")),
            }
        }
        let msg = format!("Added {added} Feff path(s){}.", failed_note(&failed));
        let outcome = if failed.is_empty() { Ok(msg) } else { Err(msg) };
        let items = failed.into_iter().map(LogEntry::error).collect();
        let _ = self.status.report(outcome, items);
    }

    /// Write the batch "Save Items" files to the Results folder (the original's
    /// results folder; falls back to the data folder), reporting the outcome.
    fn write_saved_items(&mut self) -> Result<String, String> {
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
        let groups = &self.session.groups;
        let (rows, files, left_out) = self.feffit_batch.saved_items(groups);
        let written = outputs::SAVE_ITEMS
            .place(&Sources::of(groups), "", Some(dir), Owner::Table(rows))
            .write(files);
        let what = format!("{} item", written.paths.len());
        let failed = format!("{} file(s)", written.failed.len());
        self.report_written(written, &what, &failed, left_out)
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
        // Snapshot each target for the worker; the ones without χ(k) stay behind
        // for the summary.
        let mut items: Vec<(Stamp, XasGroup)> = Vec::new();
        let mut no_chi: Vec<String> = Vec::new();
        for &idx in &targets {
            let g = &self.session.groups[idx];
            if g.k.is_some() && g.chi.is_some() {
                items.push((self.session.groups.stamp(idx), g.clone()));
            } else {
                no_chi.push(g.label.clone());
            }
        }
        if items.is_empty() {
            return Err(if targets.len() == 1 {
                "No χ(k) for the group — run AUTOBK first.".to_owned()
            } else {
                format!(
                    "Feffit: fit 0/{} group(s); {} without χ(k): {}",
                    targets.len(),
                    no_chi.len(),
                    no_chi.join(", ")
                )
            });
        }
        Ok(FeffitRun {
            focused: self.session.groups.stamp(focused),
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
        let saving = self.saving;
        let started = self.jobs.start("Feffit", total, move |job| {
            // Each target fits an independent clone of the config (same
            // guarantee the batch panel relies on) — including the focused one,
            // whose fitted clone the apply adopts into the editor.
            let mut fits: Vec<FeffitJobFit> = Vec::with_capacity(items.len());
            for (done, (of, g)) in items.into_iter().enumerate() {
                let mut cfg = template.config_clone();
                let outcome = cfg.run_group(&g).map(|msg| (msg, cfg));
                fits.push((of, g.label, outcome));
                job.progress(done + 1);
            }
            Box::new(move |app: &mut Self| {
                app.finish_feffit(focused, targets_len, no_chi, fits, saving)
            })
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
        focused: Stamp,
        targets_len: usize,
        no_chi: Vec<String>,
        fits: Vec<FeffitJobFit>,
        saving: Saving,
    ) {
        // The focused fit is this run's or none, also when the focused group has
        // no χ(k) and is never run.
        self.feffit.clear_outcome();
        self.feffit_tab_run = TabRunFits::default();
        let mut fit_ok = 0usize;
        let (mut saved, mut paths) = (0usize, Vec::new());
        // The first group that failed, and why.
        let mut first_err: Option<(String, String)> = None;
        // For a single-target run, keep the original detailed status (fit summary
        // plus the write outcome); a multi-target run summarises counts.
        let mut focused_msg = String::new();
        // For an MCP reply: what each group's fit came to, with its report.
        let mut told: Vec<String> = Vec::new();
        for label in &no_chi {
            let m = format!("{label}: no χ(k) — run AUTOBK on this group first");
            self.status.detail_error(m.clone());
            told.push(m);
        }
        let mut dropped = 0usize;
        let fitted: Vec<usize> = (fits.iter())
            .filter_map(|(of, ..)| self.session.groups.place(*of))
            .collect();
        let mut places = self.run_writes(saving, |app| app.feffit_places(&fitted));
        let mut beside = 0usize;
        for (of, label, outcome) in fits {
            let Some(idx_now) = self.session.groups.place(of) else {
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
                    // "Only FT" has no model, so output_files omits the .fit
                    // files. Keep a plot snapshot for the overlay (owned, so the
                    // write + push don't clash).
                    let plot = cfg.plot().cloned();
                    if of == focused {
                        self.feffit_tab_run.focused = Some(of);
                        // The fit ran on a clone; adopt its result (and its
                        // freshness snapshot — the stale badge stays correct
                        // even if the config was edited while the fit ran).
                        self.feffit.adopt_run(cfg);
                    }
                    if let Some(plot) = plot {
                        let files = (places.as_mut())
                            .map(|places| self.write_feffit_outputs(&plot, places, idx_now));
                        match files {
                            None => {}
                            Some(Ok(written)) => {
                                saved += 1;
                                beside += written.beside.len();
                                let (n, to) = (written.paths.len(), to_folders(&written.paths));
                                msg.push_str(&format!(" · saved {n} .dat/.fit files{to}"));
                                paths.extend(written.paths);
                                for (stem, fit) in written.beside {
                                    msg.push_str(&format!(
                                        " as {stem}: {fit} holds an earlier fit"
                                    ));
                                }
                            }
                            Some(Err(e)) => {
                                // The fit succeeded but its files did not land —
                                // classify the run as failed.
                                let m = format!(".dat/.fit not written: {e}");
                                self.status.detail_error(format!("{label}: {m}"));
                                msg.push_str(&format!(" · {m}"));
                                first_err.get_or_insert((label.clone(), m));
                            }
                        }
                        if of != focused {
                            self.feffit_tab_run.others.push((of, plot));
                        }
                    }
                    told.push(if report.is_empty() {
                        format!("{label}: {msg}")
                    } else {
                        format!("{label}: {msg}\n\n{}", report.trim_end())
                    });
                    if of == focused {
                        focused_msg = msg;
                    }
                }
                Err(e) => {
                    // Per-group reason into the log; the summary line below
                    // only carries the first error.
                    let m = format!("{label}: {e}");
                    self.status.detail_error(m.clone());
                    told.push(m);
                    first_err.get_or_insert((label, e));
                }
            }
        }
        let failed = first_err.is_some() || !no_chi.is_empty() || dropped > 0;
        let msg = if targets_len == 1 {
            if fit_ok == 1 {
                focused_msg
            } else {
                first_err.map(|(_, e)| e).unwrap_or_else(|| {
                    if dropped > 0 {
                        "Feffit: the group was removed while it ran — its fit was dropped."
                    } else {
                        "No χ(k) for the group — run AUTOBK first."
                    }
                    .to_owned()
                })
            }
        } else {
            let mut m = format!("Feffit: fit {fit_ok}/{targets_len} group(s)");
            if places.is_some() {
                let (n, to, beside) = (paths.len(), to_folders(&paths), beside_fits_note(beside));
                m.push_str(&format!(
                    "; saved {n} .dat/.fit file(s) of {saved} group(s){to}{beside}"
                ));
            }
            if !no_chi.is_empty() {
                m.push_str(&format!("; {} without χ(k)", no_chi.len()));
            }
            if dropped > 0 {
                m.push_str(&format!("; {dropped} dropped (group list changed)"));
            }
            if let Some((label, e)) = &first_err {
                m.push_str(&format!("; first error: {label}: {e}"));
            }
            m
        };
        // Show the whole batch at once when several were fit (AUTOBK parity).
        if targets_len > 1 {
            self.feffit_show_all_fits = true;
        }
        // Answer a parked MCP run_fit with every group by name, after the
        // summary line when there were several.
        if let Some(call) = self.mcp_job_reply.take() {
            if targets_len > 1 {
                told.insert(0, msg.clone());
            }
            let text = told.join("\n\n");
            let told = if failed || fit_ok == 0 {
                Err(text)
            } else {
                Ok(text)
            };
            self.answer(call, told);
        }
        if failed || fit_ok == 0 {
            self.status.error(msg);
        } else {
            self.status.info(msg);
        }
        self.replot_active_tab();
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
        let started = self.jobs.start("Feffit batch", total, move |job| {
            let runs = crate::feffit_batch::compute_runs(idxs, &groups, &template, &|done| {
                job.progress(done)
            });
            Box::new(move |app: &mut Self| {
                let (total, failed, dropped) = app.feffit_batch.set_runs(&app.session.groups, runs);
                let ok = failed.is_empty() && dropped.is_empty();
                let mut msg = format!(
                    "Feffit batch: fit {}/{total} group(s){}.",
                    total - failed.len(),
                    failed_note(&failed)
                );
                if !dropped.is_empty() {
                    msg.push_str(&format!(
                        " {} dropped: the group was removed while it ran.",
                        dropped.len()
                    ));
                }
                let dropped = dropped.into_iter().map(|label| {
                    format!(
                        "{label}: group removed while the Feffit batch ran — its fit was dropped"
                    )
                });
                let items = failed.into_iter().chain(dropped).map(LogEntry::error);
                let outcome = if ok { Ok(msg) } else { Err(msg) };
                let told = app.status.report(outcome, items.collect());
                // Answer a parked MCP feffit_batch run_all with the summary, the
                // failed and dropped groups and the results table.
                if let Some(call) = app.mcp_job_reply.take() {
                    let table = app.feffit_batch.state_text(
                        &app.session.groups,
                        &app.session.selected,
                        &app.feffit,
                    );
                    app.answer(call, above(told, &table));
                }
            })
        });
        if !started {
            self.status.error(JOB_BUSY);
        }
        started
    }

    /// Label of the group the Feffit tab's detailed fit belongs to.
    fn feffit_fit_label(&self) -> Option<&str> {
        let idx = self.feffit_tab_run.focused_place(&self.session.groups)?;
        Some(self.session.groups[idx].label.as_str())
    }

    /// Hand the last Feffit fit's data + model curves to the Plot Data panel
    /// (the Feffit form's "Send to plot data" and MCP `plot_data` "send_fit"),
    /// in the currently-selected space. Returns the status message to show.
    fn send_feffit_to_plot_data(&mut self) -> Result<String, String> {
        let fit = self.feffit_fit_overlay()?;
        Ok(self.send_to_plot_data(fit))
    }

    fn send_to_plot_data(&mut self, fit: SentFit) -> String {
        let curves = if fit.model.is_empty() {
            "data"
        } else {
            "data + model"
        };
        let told = format!(
            "Sent the Feffit fit ({curves}) to Plot Data as {}.",
            fit.item.y_label()
        );
        self.plot_data.set_fit_overlay(
            fit.label,
            fit.item,
            fit.x,
            fit.data,
            fit.model,
            fit.kweight,
        );
        // Plot Data draws a sent fit in 2D only, on a graph of its own axes.
        self.plot_data.open();
        told
    }

    /// The Feffit fit as Send to Plot Data sends it.
    fn feffit_fit_overlay(&self) -> Result<SentFit, String> {
        let label = match self.feffit_fit_label() {
            Some(g) => format!("Feffit fit — {g}"),
            None => "Feffit fit".to_owned(),
        };
        let (space, _) = self.feffit.plot_selection();
        let Some(p) = self.feffit.plot() else {
            return Err("Run Feffit first, then send it to Plot Data.".to_owned());
        };
        let has_model = p.has_model;
        let magnitude = crate::feffit_ui::PlotPart::Mag;
        let (x, data_y, model_y, ..) = p.series(space, magnitude);
        // "Only FT" has no model — send an empty model so Plot Data draws data alone.
        let model_y = if has_model { model_y } else { Vec::new() };
        Ok(SentFit {
            label,
            item: space.fit_item(),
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
        let mut dlg = crate::desktop::FileDialog::new()
            .add_filter("Text", &["txt", "log", "out"])
            .set_file_name(outputs::plain_name(&format!("{stem}.txt")));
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
            outputs::write_named(path, &text)
                .map(|()| format!("Saved fit result to {}", path.display()))
                .map_err(|e| format!("Could not save result: {e}"))
        };
        self.report_outcome(&outcome);
        outcome
    }

    /// Load a saved result/text file into the Feffit pop-up viewer ("Load result").
    fn load_feffit_result(&mut self) {
        let mut dlg = crate::desktop::FileDialog::new()
            .add_filter("Text", &["txt", "log", "out", "fit", "dat"]);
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
                self.feffit.show_file(name, content);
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
        let mut dlg = crate::desktop::FileDialog::new().add_filter("Feffit input", &["inp"]);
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
    /// the outcome on the status line and returning it — `Err` when the file or
    /// a path file is missing or does not read (the rest is still applied).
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
        let applied = match self.feffit.apply_inp(&inp) {
            Ok(applied) => applied,
            Err(e) => {
                let outcome = Err(format!("Did not load {}: {e}.", path.display()));
                self.report_outcome(&outcome);
                return outcome;
            }
        };

        let mut loaded = 0usize;
        let mut missing = Vec::new();
        let (files, differing) = self.find_path_files(&base, &inp.paths);
        for (ip, resolved) in inp.paths.iter().zip(files) {
            let number = ip.number;
            let read = match (&ip.file, resolved) {
                (Some(file), Some(p)) => match feffit::feffdat::FeffPath::from_path(&p) {
                    Ok(fp) => Ok((p, fp)),
                    Err(e) => Err(format!(
                        "path {number}, {file}: feff path file not read: {e}"
                    )),
                },
                (Some(file), None) => {
                    Err(format!("path {number}, {file}: feff path file not found"))
                }
                (None, _) => Err(format!(
                    "path {number} has lines, but none that names its feff path file"
                )),
            };
            match read {
                Ok((p, fp)) => {
                    let label = p
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| format!("path{number}"));
                    self.feffit.add_inp_path(label, fp, ip);
                    loaded += 1;
                }
                Err(e) => missing.push(LogEntry::error(e)),
            }
        }

        self.replot_active_tab();
        let unresolved = if applied.unresolved.is_empty() {
            String::new()
        } else {
            format!(
                " Guess start value not evaluable, set to 0: {}.",
                applied.unresolved.join(", ")
            )
        };
        let stops = self.feffit.stops_of(&inp);
        let mut log = inp.told;
        let mut told = String::new();
        if !log.is_empty() {
            told.push_str(" Not every line is read as it stands (see the log).");
        }
        if !stops.is_empty() {
            told.push_str(" A fit would stop (see the log).");
        }
        log.extend(stops);
        if !applied.kept.is_empty() {
            told.push_str(" Settings with no value read stay as they were (see the log).");
            log.push(format!(
                "No value is read for these settings, which stay as they were: {}.",
                applied.kept.join(", ")
            ));
        }
        let outcome = if missing.is_empty() {
            Ok(format!(
                "Loaded inp: {nvars} variable(s), {loaded}/{npaths} path(s).{told}{differing}{unresolved}"
            ))
        } else {
            Err(format!(
                "Loaded inp: {nvars} variable(s), {loaded}/{npaths} path(s) ({} file(s) not loaded).{told}{differing}{unresolved}",
                missing.len()
            ))
        };
        let log = log.into_iter().map(LogEntry::info);
        self.status
            .report(outcome, missing.into_iter().chain(log).collect())
    }

    /// The files of a `feffit.inp`'s `paths`: where it names them from its own
    /// folder `base`, else the ones of those names a FEFF run made. With them, a
    /// sentence for each folder one was taken from while another folder holds
    /// a different file of its name.
    fn find_path_files(
        &self,
        base: &std::path::Path,
        paths: &[crate::feffit_ui::InpPath],
    ) -> (Vec<Option<std::path::PathBuf>>, String) {
        use std::collections::{BTreeMap, BTreeSet};
        let named = |ip: &crate::feffit_ui::InpPath| {
            let file = ip.file.as_ref()?;
            Some(base.join(file.replace('\\', "/")))
        };
        let named: Vec<_> = paths.iter().map(named).collect();
        let in_folder = |dir: &std::path::Path, named: &std::path::Path| {
            let path = dir.join(named.file_name()?);
            path.exists().then_some(path)
        };
        let mut folders = self
            .feff_tab
            .folders(self.session.folders.atoms_dir.as_deref());
        // The paths of one fit come from one run, so the run that has them all
        // goes before one that has the first few.
        folders.sort_by_key(|dir| {
            let named = named.iter().flatten();
            std::cmp::Reverse(named.filter_map(|p| in_folder(dir, p)).count())
        });
        let mut passed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let find = |named: &Option<std::path::PathBuf>| {
            let named = named.as_ref()?;
            let made = folders.iter().filter_map(|dir| in_folder(dir, named));
            let beside = named.exists().then(|| named.clone());
            let mut found = beside.into_iter().chain(made);
            let taken = found.next()?;
            let content = std::fs::read(&taken).ok();
            let folder = |p: &std::path::Path| p.parent().unwrap_or(p).display().to_string();
            for other in found.filter(|p| std::fs::read(p).ok() != content) {
                passed
                    .entry(folder(&taken))
                    .or_default()
                    .insert(folder(&other));
            }
            Some(taken)
        };
        let files = named.iter().map(find).collect();
        let told = passed.iter().map(|(taken, others)| {
            let others: Vec<&str> = others.iter().map(String::as_str).collect();
            let others = others.join(", ");
            format!(" Path files taken from {taken}; those of the same names in {others} differ.")
        });
        (files, told.collect())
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
                    let groups = &self.session.groups;
                    group_rows(ui, groups, 0..groups.len(), |ui, i| {
                        let label = &groups[i].label;
                        if ui.selectable_label(current == Some(i), label).clicked() {
                            select = Some(i);
                        }
                    });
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
        when_some(ui, (n > 0).then_some(n), |ui, n| {
            ui.weak(format!(
                "{}/{n} checked for Run",
                self.session.selected.len()
            ));
        });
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
                                let groups = &s.session.groups;
                                group_rows(ui, groups, 0..groups.len(), |ui, i| {
                                    let g = &groups[i];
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
                                        let plain = (feffit::xasdata::DataType::Mu, false);
                                        let other = (g.data_type, g.normalized) != plain;
                                        when_some(ui, other.then_some(g), |ui, g| {
                                            ui.weak(crate::data_type_ui::describe(g));
                                        });
                                        let row = ui.selectable_label(current == Some(i), &g.label);
                                        if reveal && current == Some(i) {
                                            row.scroll_to_me(Some(egui::Align::Center));
                                            revealed = true;
                                        }
                                        if row.clicked() {
                                            select = Some(i);
                                        }
                                    });
                                });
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
                    // inclusive range from the anchor (select_group_list's
                    // convention, as a checkbox: shift-uncheck clears a range).
                    let shift = ui.input(|inp| inp.modifiers.shift);
                    match (shift, self.data_check_anchor.at(&self.session.groups)) {
                        (true, Some(a)) => {
                            for j in a.min(i)..=a.max(i) {
                                self.session.set_selected(j, on);
                            }
                        }
                        _ => {
                            self.session.set_selected(i, on);
                            self.data_check_anchor = Pick::of(&self.session.groups, Some(i));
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

        let has_mu = self
            .session
            .current_group()
            .is_some_and(|g| !g.mu.is_empty());
        let chi_only = self
            .session
            .current_group()
            .is_some_and(|g| Stages::of(g) == Stages::Transform);
        let data_file = self
            .session
            .current_group()
            .and_then(|g| g.filename.as_ref())
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned());
        let theory_name = self.reduction.theory.as_ref().map(|t| t.name.clone());
        let fields_of = self.session.current_stamp();
        let before = self.reduction.reduce_params();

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
                        if widgets::primary(ui, "Autobk Start", ROW_BTN, fields_of.is_some())
                            .clicked()
                        {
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
                            .on_hover_text(if self.saving.runs_write() {
                                "Reduce every loaded group and save each \
                                 χ(k)/χ(R) file"
                            } else {
                                "Reduce every loaded group"
                            })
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

                            let mut renamed = None;
                            // info rows: Title (group label) / Data File / Theory —
                            // form rows with a fixed label column (QFormLayout
                            // look): the field grows with the panel.
                            ui.horizontal(|ui| {
                                let name = form::label(ui, INFO_LABEL_W, "Title");
                                match self.session.current_group() {
                                    Some(g) => {
                                        let mut label = g.label.clone();
                                        if ui
                                            .add(
                                                egui::TextEdit::singleline(&mut label)
                                                    .desired_width(ui.available_width()),
                                            )
                                            .labelled_by(name.id)
                                            .changed()
                                        {
                                            renamed = Some(label);
                                        }
                                    }
                                    None => {
                                        ui.weak("— no data —");
                                    }
                                }
                            });
                            if let Some(label) = renamed
                                && let Some(i) = self.session.current
                            {
                                self.session.rename(i, label);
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
                                let own = self.own_chi_stem();
                                let writes = if self.saving.runs_write() {
                                    "AUTOBK Start"
                                } else {
                                    "File > Write text files"
                                };
                                self.reduction
                                    .output_file_ui(ui, own)
                                    .labelled_by(name.id)
                                    .on_hover_text(format!(
                                        "{writes} writes <stem>k.chi (χ(k)) and \
                                         <stem>r.chi (χ(R)) into the Autobk folder",
                                    ));
                            });
                            self.unwritten_note(ui);
                            ui.horizontal(|ui| {
                                if chi_only {
                                    ui.disable();
                                }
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
                            if let Some(g) = self.session.current_group() {
                                let of_curves = [
                                    g.standard_note(),
                                    g.background_note(),
                                    g.background_window_note(),
                                    g.ft_window_note(),
                                    g.back_ft_window_note(),
                                ];
                                for note in of_curves.into_iter().flatten() {
                                    ui.colored_label(ui.visuals().warn_fg_color, note);
                                }
                            }
                        }); // end Data box
                        if group_switched {
                            self.replot_active_tab();
                        }

                        // The reading-format column chooser moved out of here into
                        // the detached "Open data" window (see `open_data_window`),
                        // so "Open New file" opens an in-app browser + chooser
                        // instead of an OS dialog + inline panel.

                        // --- Autobk parameters (already wrapped in its own group) -
                        let (groups, current) = (&self.session.groups, self.session.current);
                        let panel = self.reduction.controls(ui, groups, current);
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
                            when_some(ui, crate::plot::gaps_line(&self.gaps), |ui, gaps| {
                                ui.colored_label(ui.visuals().warn_fg_color, gaps)
                            });
                            // Overlay every loaded group's curve for this graph type.
                            let many = (n > 1).then_some(());
                            when_some(ui, many, |ui, ()| {
                                change.replot |= ui
                                    .checkbox(&mut self.show_all_groups, "Show all groups")
                                    .on_hover_text(
                                        "Overlay every loaded group's curve for this \
                                         graph type, not just the selected one",
                                    )
                                    .changed();
                            });
                            // Waterfall the overlays (Plot Data's "Stacking"); only
                            // shown once the overlays are on screen, since it offsets
                            // those curves.
                            let overlays = many.filter(|()| self.show_all_groups);
                            when_some(ui, overlays, |ui, ()| {
                                change.replot |= ui
                                    .add(
                                        crate::widgets::signal_slider(
                                            &mut self.stack,
                                            STACK.range,
                                            STACK_RAIL * self.stack_unit,
                                        )
                                        .text("Stacking"),
                                    )
                                    .on_hover_text(
                                        "Vertically offset each comparison overlay so \
                                         stacked curves don't overlap (the focused group \
                                         stays at the baseline)",
                                    )
                                    .changed();
                            });
                            // The Autobk-computed background μ₀(E) is only drawn in
                            // the μ(E)+background view, so its toggle is offered there.
                            let bkg = self.reduction.graph == GraphType::MuBkg;
                            when_some(ui, bkg.then_some(()), |ui, ()| {
                                change.replot |= ui
                                    .checkbox(&mut self.show_bkg, "Show background")
                                    .on_hover_text(
                                        "Hide the Autobk-computed background μ₀(E) to \
                                         see only the raw μ(E) data files",
                                    )
                                    .changed();
                            });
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
        // per drag.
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
        if let Some(w) = crate::plot::take_window_drag(&mut self.plot) {
            self.reduction.set_range_window(w.min, w.max);
        }
        if theory_pick {
            self.open_theory_file();
        }
        if theory_clear {
            self.reduction.theory = None;
        }
        if let Some(of) = fields_of {
            self.reduction.edited(ui.ctx(), of, before);
        }

        if open_clicked {
            self.open_new_file(ui.ctx());
        }
        // "Autobk Start" is a run, which writes the χ files where the saving mode
        // has it so; a finished change of its parameters is a live preview,
        // without a file.
        if start_clicked {
            self.run_reduction();
        }
        self.end_finished_edit(ui.ctx());
        if change.replot {
            self.replot_active_tab();
        }
        if edit_clicked {
            self.open_edit_xmu();
        }
        if multi_autobk_clicked {
            self.run_multi_autobk();
        }
        if let Some(m) = change.set_e0 {
            let fallback = self.settings();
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
        // An entry closes its menu itself: a click in a field or on a checkbox
        // must not.
        let menus = egui::containers::menu::MenuConfig::new()
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        egui::MenuBar::new().config(menus).ui(ui, |ui| {
            let mut edit_clicked = false;
            ui.menu_button("File", |ui| {
                if ui.button("Open project (.h5)…").clicked() {
                    ui.close();
                    self.open_project_dialog(ui.ctx());
                }
                let mut save = ui.button("Save project");
                if let Some(path) = self.project_file.target() {
                    save = save.on_hover_text(path.display().to_string());
                }
                if save.clicked() {
                    ui.close();
                    self.save_project();
                }
                if ui.button("Save project as…").clicked() {
                    ui.close();
                    self.save_project_dialog();
                }
                if ui
                    .button("Add groups from project…")
                    .on_hover_text(
                        "Add the groups of a project file to those there are, and nothing \
                         else of it.",
                    )
                    .clicked()
                {
                    ui.close();
                    self.add_groups_dialog();
                }
                ui.separator();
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
                ui.separator();
                if ui
                    .add_enabled(any, egui::Button::new("Write text files"))
                    .on_hover_text(
                        "Write the .xmu, χ and .dat/.fit files of all groups there are, \
                         whether checked or not, into the folders of the Folders tab.",
                    )
                    .on_disabled_hover_text("Load data first.")
                    .clicked()
                {
                    ui.close();
                    // The status line has told it.
                    let _ = self.write_text_files();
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
            let mut scaling = false;
            ui.menu_button("Settings", |ui| {
                ui.set_min_width(200.0);
                // Overall UI scale (font size): scales text and spacing together
                // via egui's zoom factor, which the Context keeps across frames.
                let name = ui.label("Font size");
                let resp = ui
                    .add(crate::widgets::slider(&mut self.ui_scale, 0.8..=2.0).step_by(0.05))
                    .labelled_by(name.id);
                self.ui_scale_edited |= resp.changed();
                scaling = resp.has_focus() || resp.dragged();
                if ui.button("Reset to default").clicked() {
                    self.ui_scale = DEFAULT_UI_SCALE;
                    ui.ctx().set_zoom_factor(DEFAULT_UI_SCALE);
                    ui.close();
                }
                ui.separator();
                // Background colour: toggle the whole egui UI between the dark and
                // light visuals (moved here from the former "Change BG" menu).
                if ui.button("Toggle dark / light").clicked() {
                    let dark = ui.ctx().global_style().visuals.dark_mode;
                    self.set_theme(ui.ctx(), !dark);
                    ui.close();
                }
                ui.separator();
                ui.label("Keep the work as");
                for saving in Saving::ALL {
                    ui.radio_value(&mut self.saving, saving, saving.label())
                        .on_hover_text(saving.hint());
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
            // Apply only when the adjustment finishes — the drag is released
            // or a typed value is committed — so the whole UI doesn't rescale
            // (and the slider slip out from under the cursor) on every tick.
            if self.ui_scale_edited && !scaling {
                self.ui_scale_edited = false;
                ui.ctx().set_zoom_factor(self.ui_scale);
            }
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

    /// Take the path typed for a folder, once its field is left.
    fn end_folder_draft(&mut self) {
        let Some((folder, typed)) = self.folder_draft.take() else {
            return;
        };
        let whole = folder.whole(&self.session.folders, typed.trim().as_ref());
        let taken = whole.and_then(|dir| match (folder, dir) {
            (Folder::SubBase, None) => Ok(()),
            (Folder::SubBase, Some(root)) if !root.is_dir() => {
                Err(format!("{} is not an existing folder", root.display()))
            }
            (Folder::SubBase, Some(root)) => {
                if self.session.folders.sub_base.as_ref() != Some(&root) {
                    // The outcome is on the status line.
                    let _ = self.apply_sub_base(root);
                }
                Ok(())
            }
            (_, dir) => {
                *folder.of(&mut self.session.folders) = dir;
                Ok(())
            }
        });
        if let Err(e) = taken {
            let label = folder.label();
            self.status.error(format!("{label} not changed: {e}."));
        }
    }

    /// Say, where files of the runs are expected, that there are none.
    fn unwritten_note(&self, ui: &mut egui::Ui) {
        if !self.saving.runs_write() {
            ui.weak("A run writes no text file (Settings: HDF5 project).");
        }
    }

    /// The Folders tab: pick a project Sub base folder to create and fill the five
    /// working folders (Data / Autobk / Feffit / Atoms / Results); each is also
    /// editable individually.
    fn folders_panel(&mut self, ui: &mut egui::Ui) {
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
                    self.unwritten_note(ui);
                    ui.add_space(8.0);

                    // Form rows: fixed label column, path field filling up to the
                    // trailing Browse. Cap the row width so a maximized window
                    // doesn't sprawl the fields.
                    ui.scope(|ui| {
                        ui.set_max_width(960.0);

                        self.folder_row(ui, Folder::SubBase);

                        ui.add_space(6.0);
                        ui.weak("Working folders (auto-filled from the sub base; each editable):");
                        ui.add_space(4.0);

                        for folder in Folder::WORKING {
                            self.folder_row(ui, folder);
                        }
                    });
                });
        });
    }

    /// One labelled folder row — fixed label column, a path field filling up to
    /// the trailing Browse button that opens a native folder picker. A pick, or
    /// a typed path once its field is left, is taken; one for the sub base makes
    /// the folders in it and fills the other rows, so it has to be there already.
    fn folder_row(&mut self, ui: &mut egui::Ui, folder: Folder) {
        let set = folder.of(&mut self.session.folders).clone();
        let drafted = |draft: &Option<(Folder, String)>| match draft {
            Some((of, typed)) if *of == folder => Some(typed.clone()),
            _ => None,
        };
        let draft = drafted(&self.folder_draft);
        // A path that does not exist yet is said so under its field, instead of
        // a silently accepted typo: the writers make it on the first save.
        let missing = folder != Folder::SubBase
            && draft.is_none()
            && set.as_ref().is_some_and(|dir| !dir.is_dir());
        ui.horizontal(|ui| {
            let name = form::label(ui, FOLDER_LABEL_W, folder.label());
            let mut text = draft
                .or_else(|| set.map(|dir| dir.display().to_string()))
                .unwrap_or_default();
            let mut picked = None;
            let resp = form::fill(
                ui,
                |ui| {
                    if crate::widgets::action(ui, "Browse…", crate::widgets::BROWSE_BTN).clicked()
                    {
                        picked = crate::desktop::FileDialog::new().pick_folder();
                    }
                },
                |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut text)
                            .hint_text(match folder {
                                Folder::SubBase => "(pick a project folder)",
                                _ => "(not set)",
                            })
                            .desired_width(ui.available_width()),
                    )
                    .labelled_by(name.id)
                },
            );
            if resp.changed() {
                if drafted(&self.folder_draft).is_none() {
                    self.end_folder_draft();
                }
                self.folder_draft = Some((folder, text.clone()));
            }
            if !resp.has_focus() && drafted(&self.folder_draft).is_some() {
                self.end_folder_draft();
            }
            // The outcome is on the status line.
            match picked {
                Some(root) if folder == Folder::SubBase => {
                    let _ = self.apply_sub_base(root);
                }
                Some(_) => *folder.of(&mut self.session.folders) = picked,
                None => {}
            }
            // A deep path can still outrun the field; show the whole path on hover
            // so it stays readable.
            if !text.is_empty() {
                resp.on_hover_text(text);
            }
        });
        when_some(ui, missing.then_some(()), |ui, ()| {
            ui.horizontal(|ui| {
                ui.add_space(FOLDER_LABEL_W + ui.spacing().item_spacing.x);
                ui.colored_label(ui.visuals().warn_fg_color, "⚠ folder does not exist yet");
            });
        });
    }
}

impl eframe::App for XafsViewApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, PREFS_KEY, &Prefs::capture(self));
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.apply_ended(ctx);
        self.poll_saves(ctx);
        self.keep_recovery(ctx);
        for note in outputs::take_notes() {
            self.status.detail(note);
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            self.end_folder_draft();
            self.before_closing(ctx);
        }
    }

    fn on_exit(&mut self) {
        self.finish_saves();
        self.leave_behind();
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        // After `logic` has applied the job that ended, so that a new request
        // finds its slot free.
        self.poll_mcp(ui.ctx());
        // Nothing changes a session that is left.
        if self.project_file.closing() {
            return;
        }
        self.run_watcher(ui.ctx());
        // What ends an edit without its tab being drawn: another tab, group or
        // window. Before the fields follow the group that is current now.
        self.end_finished_edit(ui.ctx());
        self.follow_current();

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

        self.redraw_graph();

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
                        // What is under way shows its spinner + progress ahead
                        // of the status line.
                        let saving = (self.project_file.saving())
                            .map(|path| format!("Saving {}…", file_name_of(path)));
                        let job = self.jobs.status().map(|(label, done, total)| match total {
                            0 => format!("{label}…"),
                            total => format!("{label}: {done}/{total}"),
                        });
                        for under_way in saving.into_iter().chain(job) {
                            ui.spinner();
                            ui.label(under_way);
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

        if self.tab != Tab::Folders {
            self.end_folder_draft();
        }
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
                    Some(FeffAction::Report(outcome)) => self.report_outcome(&outcome),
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
            && let Some(c) = self.session.current
            && let Some(g) = self.session.groups.get(c)
            && !g.energy.is_empty()
        {
            let (lo, hi) = finite_span(g.energy.iter().copied()).unwrap_or((f64::NAN, f64::NAN));
            let of = self.session.groups.stamp(c);
            self.edit_xmu.seed_span(of, lo, hi);
        }
        let has_group = self
            .session
            .current_group()
            .is_some_and(|g| !g.mu.is_empty());
        let npts = self.session.current_group().map_or(0, |g| g.len());
        let can_undo = self
            .session
            .current
            .is_some_and(|c| self.session.can_undo(c));
        let n_checked = self.session.selected.len();
        let picked = self.picked_energy();
        if let Some(action) =
            self.edit_xmu
                .show(ui.ctx(), has_group, npts, can_undo, n_checked, picked)
        {
            let (outcome, skipped) = self.dispatch_clean_action(action);
            let _ = self.status.report(outcome, skipped);
        }

        // The wavelet-transform window floats above the panels; Compute reads the
        // current group's χ(k). Enabled only when the active group has χ(k).
        let has_chi = self
            .session
            .current_group()
            .is_some_and(|g| g.k.is_some() && g.chi.is_some());
        match self.wavelet.show(ui.ctx(), &self.session.groups, has_chi) {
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
            Some(BatchAction::SaveItems) => {
                let _ = self.write_saved_items();
            }
            Some(BatchAction::SaveFeffitOutputs) => {
                let _ = self.write_feffit_output_files();
            }
            None => {}
        }
        // A batch run / clear / overlay-toggle rebuilds the Feffit graph overlay.
        if self.feffit_batch.take_graph_dirty() {
            self.replot_active_tab();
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
        self.ke_convert.show(ui.ctx(), &self.session);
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
            let run = self.feff_tab.last_run();
            self.plot_sites.show(ui.ctx(), rs, &self.feff_inp, run);
        }

        self.recovered_window(ui.ctx());
        self.note_input(ui.ctx());
        self.unsaved_question(ui.ctx());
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

/// Whether the x ranges of two curves overlap (touching counts). A curve with
/// no finite x overlaps nothing.
fn spans_overlap(a: &[f64], b: &[f64]) -> bool {
    let span = |x: &[f64]| finite_span(x.iter().copied());
    match (span(a), span(b)) {
        (Some((alo, ahi)), Some((blo, bhi))) => alo <= bhi && blo <= ahi,
        _ => false,
    }
}

/// The folder `g` was read from, while it is there. A project may name one of
/// another computer, which is no path here or no whole one.
fn source_dir(g: &XasGroup) -> Option<&std::path::Path> {
    let dir = g.filename.as_deref()?.parent()?;
    (dir.is_absolute() && dir.is_dir()).then_some(dir)
}

/// The folder a group's AUTOBK files are written to.
fn chi_output_dir(folders: &Folders, g: &XasGroup) -> Option<std::path::PathBuf> {
    output_dir(&folders.autobk_dir, folders, g)
}

/// The folder the files made of the group `g` go to, of a kind whose folder is
/// `own`: that one, else the Data folder, else the one `g` was read from.
fn output_dir(
    own: &Option<std::path::PathBuf>,
    folders: &Folders,
    g: &XasGroup,
) -> Option<std::path::PathBuf> {
    own.as_deref()
        .or(folders.data_dir.as_deref())
        .or_else(|| source_dir(g))
        .map(std::path::Path::to_path_buf)
}

/// What reducing `g`, which `how` names, came to.
fn reduced_line(how: &str, g: &XasGroup) -> String {
    let npts = g.k.as_ref().map_or(0, |k| k.len());
    if Stages::of(g) == Stages::Transform {
        format!("χ(k) only, Fourier transforms (no background): {npts} k-points")
    } else {
        let e0 = g.e0.unwrap_or(0.0);
        format!("{how}: E₀ = {e0:.2} eV, {npts} k-points")
    }
}

/// The status-line tail counting those of the reduced `groups` that went
/// through a part of the stages only, then their notes.
fn part_note<'a>(groups: impl Iterator<Item = &'a XasGroup> + Clone) -> String {
    let counts = note_counts(groups.clone());
    let (mut xanes, mut chi_only) = (0, 0);
    for g in groups {
        match Stages::of(g) {
            Stages::Normalize => xanes += 1,
            Stages::Transform => chi_only += 1,
            Stages::Background | Stages::Raw => {}
        }
    }
    let note = |n: usize, what: &str| match n {
        0 => String::new(),
        n => format!(", {n} {what}"),
    };
    note(xanes, "XANES normalized only") + &note(chi_only, "χ(k) transformed only") + &counts
}

/// Where the files at `paths` are, for the message that tells of them, or
/// nothing when there are none.
fn to_folders<'a>(paths: impl IntoIterator<Item = &'a std::path::PathBuf>) -> String {
    let mut dirs = paths.into_iter().filter_map(|path| path.parent());
    let Some(first) = dirs.next() else {
        return String::new();
    };
    let others = if dirs.all(|dir| dir == first) {
        ""
    } else {
        " and other folders"
    };
    format!(" to {}{others}", first.display())
}

/// The status-line part counting the groups whose χ files a run of several
/// wrote, or nothing when it writes none.
fn saved_note<E>(files: &Option<(Vec<Vec<std::path::PathBuf>>, E)>) -> String {
    (files.as_ref()).map_or_else(String::new, |(saved, _)| {
        format!("; saved {}", saved_chi(saved))
    })
}

/// The χ files a run saved, of how many groups, and where.
fn saved_chi(saved: &[Vec<std::path::PathBuf>]) -> String {
    let files = saved.iter().flatten();
    let (n, to) = (files.clone().count(), to_folders(files));
    format!("{n} χ file(s) of {} group(s){to}", saved.len())
}

/// Each group whose files of a kind were not written, by its index, and why.
type NotWritten = Vec<(usize, String)>;

fn reasons(failed: NotWritten) -> Vec<String> {
    failed.into_iter().map(|(_, why)| why).collect()
}

/// The status-line part counting the groups whose χ files a run did not write.
fn no_chi_files_note(failed: &NotWritten) -> String {
    match failed.len() {
        0 => String::new(),
        n => format!(", χ files of {n} group(s) not written"),
    }
}

/// The status-line tail naming a batch's failed reductions: their count and the
/// first one's group and reason, or nothing when none failed.
fn failed_note(failed: &[String]) -> String {
    failed.first().map_or_else(String::new, |first| {
        format!("; {} failed (first: {first})", failed.len())
    })
}

/// The status-line tail counting the notes on the `what` of a project: one may
/// tell of a loss, a substitute or a group taken whole.
fn notes_note(notes: usize, what: &str) -> String {
    match notes {
        0 => String::new(),
        n => format!("; {n} note(s) on the {what} (see the log)"),
    }
}

/// The status-line tail for the sets of .dat files that took the next number
/// because those of their group's first name are an earlier fit's.
fn beside_fits_note(sets: usize) -> String {
    match sets {
        0 => String::new(),
        n => format!(" ({n} group(s) under the next number, beside an earlier fit)"),
    }
}

/// Says that a load left out the file at `path`.
fn already_loaded(path: &std::path::Path) -> LogEntry {
    LogEntry::info(format!("{}: already loaded", path.display()))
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
    use feffit::xasdata::ColumnFile;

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
            kweight: 2,
            has_model: true,
            reduction: String::new(),
        }
    }

    #[test]
    fn a_tab_run_fit_stays_with_its_group_and_goes_with_it() {
        let mut session = Session::new();
        for l in ["g0", "g1", "g2"] {
            session.add_group(XasGroup::from_chi(l, vec![0.0], vec![0.0]));
        }
        let stamp = |i| session.groups.stamp(i);
        let t = TabRunFits {
            focused: Some(stamp(1)),
            others: vec![(stamp(0), empty_fit_plot()), (stamp(2), empty_fit_plot())],
        };
        let places = |s: &Session| {
            t.placed(&s.groups)
                .map(|(i, g, _)| (i, g.label.clone()))
                .collect::<Vec<_>>()
        };

        let _ = session.remove_group(0);
        assert_eq!(t.focused_place(&session.groups), Some(0));
        assert_eq!(places(&session), vec![(1, "g2".into())]);

        let _ = session.remove_group(0);
        assert_eq!(t.focused_place(&session.groups), None);
        assert_eq!(places(&session), vec![(0, "g2".into())]);
    }

    #[test]
    fn a_fit_sharing_the_focused_label_is_still_overlaid() {
        let plot = empty_fit_plot();
        let g = XasGroup::from_chi("sample", vec![0.0], vec![0.0]);
        let runs = [(0, &g, &plot), (1, &g, &plot)];
        let shown: Vec<&str> = unfocused_runs(Some(0), runs.into_iter())
            .map(|(g, _)| g.label.as_str())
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
        // One with a missing or an infinite energy reaches where it has one.
        let (nan, inf) = (f64::NAN, f64::INFINITY);
        for gap in [nan, -nan, inf, -inf] {
            assert!(!spans_overlap(&[1.0, 2.0, gap], &[3.0, 4.0, gap]), "{gap}");
            assert!(spans_overlap(&[1.0, 2.0, gap], &[2.0, gap]), "{gap}");
            assert!(!spans_overlap(&[gap, gap], &[1.0, 2.0]), "{gap}");
        }
    }

    #[test]
    fn write_xmu_roundtrips_through_the_column_reader() {
        // A written .xmu must read back as a 2-column energy/μ file (the format
        // the import path itself consumes).
        let path =
            std::env::temp_dir().join(format!("xafsview_write_xmu_{}.xmu", std::process::id()));
        let energy = [7000.0, 7001.5, 7003.0];
        let mu = [0.10, 0.25, 0.42];
        let content = crate::chi_io::xmu_string("roundtrip", Some("scan 1.dat"), &[], &energy, &mu);
        std::fs::write(&path, content).expect("write .xmu");

        let cf = ColumnFile::from_path(&path).expect("read .xmu back");
        assert_eq!(cf.labels, ["energy", "xmu"]);
        assert_eq!(cf.nrows(), 3);
        assert_eq!(cf.ncols(), 2);
        let e = cf.column(0).expect("energy column");
        let m = cf.column(1).expect("μ column");
        assert!((e[0] - 7000.0).abs() < 1e-3, "energy {e:?}");
        assert!((m[2] - 0.42).abs() < 1e-6, "mu {m:?}");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn chik_file_is_two_columns_and_chir_file_is_five() {
        let pid = std::process::id();
        let kp = std::env::temp_dir().join(format!("xafsview_chik_{pid}k.chi"));
        let rp = std::env::temp_dir().join(format!("xafsview_chir_{pid}r.chi"));

        let k = [2.0, 2.05, 2.10];
        let chi = [0.012, -0.008, 0.003];
        let content = crate::chi_io::chik_string("# demo\r\n", &k, &chi).unwrap();
        std::fs::write(&kp, content).expect("write k.chi");

        let r = [0.0, 0.05, 0.10, 0.15];
        let mag = [1.0e-2, 2.0e-2, 1.5e-2, 5.0e-3];
        let re = [1.0e-2, 0.0, -1.5e-2, 5.0e-3];
        let im = [0.0, 2.0e-2, 0.0, 0.0];
        let content =
            crate::chi_io::complex5_string("# demo\r\n", "r", &r, &mag, &re, &im).unwrap();
        std::fs::write(&rp, content).expect("write r.chi");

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
