//! GUI-embedded MCP server: lets an MCP client (Claude Code, Codex, …) drive
//! the *running* XAFSView — load data, set parameters, run AUTOBK and Feffit,
//! read results, and capture screenshots — over MCP streamable HTTP on
//! localhost. Enabled with `--mcp [port]` or the Settings-menu toggle.
//!
//! Architecture: rmcp's streamable-HTTP layer is a plain `tower` service, so a
//! background thread runs a small tokio runtime serving it through hyper. Each
//! tool call becomes an [`McpRequest`] carrying a oneshot reply sender; the
//! request goes over an `mpsc` channel to the egui thread (plus a
//! `request_repaint` to wake an idle event loop), where the app handles it at
//! the top of the frame against the live state — the same methods the buttons
//! call — and answers through the oneshot. Screenshots ride the same channel
//! but resolve later, when the `ViewportCommand::Screenshot` reply event
//! arrives in a subsequent frame.

use std::sync::{Arc, mpsc};

use eframe::egui;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{
    ErrorData, ServerHandler,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    schemars, tool, tool_handler, tool_router,
};
use tokio_util::sync::CancellationToken;

use crate::group_tools::GroupRef;
use crate::limit::Given;

/// Default listen port for `--mcp` / the Settings toggle.
pub const DEFAULT_PORT: u16 = 8787;

/// Reply channel for the text-outcome tools: `Ok` is a success message
/// (status line or report), `Err` the failure message.
pub type TextReply = tokio::sync::oneshot::Sender<Result<String, String>>;

/// Reply channel for `screenshot`: encoded PNG bytes.
pub type PngReply = tokio::sync::oneshot::Sender<Result<Vec<u8>, String>>;

/// One tool call, handed to the egui thread. Every variant carries the oneshot
/// that resolves the awaiting HTTP request.
pub enum McpRequest {
    LoadData {
        paths: Vec<std::path::PathBuf>,
        reply: TextReply,
    },
    SetParams {
        args: Box<SetParamsArgs>,
        reply: TextReply,
    },
    AddPath {
        args: Box<AddPathArgs>,
        reply: TextReply,
    },
    SelectGroups {
        indices: Vec<Given<usize>>,
        reply: TextReply,
    },
    RemoveGroups {
        indices: Vec<Given<usize>>,
        reply: TextReply,
    },
    RemovePaths {
        indices: Vec<Given<usize>>,
        reply: TextReply,
    },
    SetGraph {
        args: SetGraphArgs,
        reply: TextReply,
    },
    SetZoom {
        args: SetZoomArgs,
        reply: TextReply,
    },
    SetTab {
        tab: String,
        reply: TextReply,
    },
    Deglitch {
        nsig: Option<Given<f64>>,
        apply: bool,
        reply: TextReply,
    },
    RunAutobk {
        reply: TextReply,
    },
    RunFit {
        mode: Option<String>,
        reply: TextReply,
    },
    GetResults {
        reply: TextReply,
    },
    InsituMap {
        args: Box<InsituMapArgs>,
        reply: TextReply,
    },
    OpenWindow {
        name: String,
        reply: TextReply,
    },
    CloseWindow {
        name: String,
        reply: TextReply,
    },
    SetTheme {
        dark: bool,
        reply: TextReply,
    },
    PlotData {
        args: Box<PlotDataArgs>,
        reply: TextReply,
    },
    FeffitGraph {
        args: FeffitGraphArgs,
        reply: TextReply,
    },
    Xanes {
        args: Box<XanesArgs>,
        reply: TextReply,
    },
    Mback {
        args: MbackArgs,
        reply: TextReply,
    },
    Lcf {
        args: Box<LcfArgs>,
        reply: TextReply,
    },
    Merge {
        args: MergeArgs,
        reply: TextReply,
    },
    Align {
        args: Box<AlignArgs>,
        reply: TextReply,
    },
    Difference {
        args: Box<DifferenceArgs>,
        reply: TextReply,
    },
    SelfAbs {
        args: Box<SelfAbsArgs>,
        reply: TextReply,
    },
    Rebin {
        args: Box<RebinArgs>,
        reply: TextReply,
    },
    GroupValues {
        args: Box<GroupValuesArgs>,
        reply: TextReply,
    },
    PeakFit {
        args: Box<PeakFitArgs>,
        reply: TextReply,
    },
    Watcher {
        args: Box<WatcherArgs>,
        reply: TextReply,
    },
    DataType {
        args: DataTypeArgs,
        reply: TextReply,
    },
    SetE0 {
        args: SetE0Args,
        reply: TextReply,
    },
    Pca {
        args: Box<PcaArgs>,
        reply: TextReply,
    },
    Wavelet {
        args: WaveletArgs,
        reply: TextReply,
    },
    EditMu {
        args: Box<EditMuArgs>,
        reply: TextReply,
    },
    BuildFeffInp {
        args: Box<AtomsArgs>,
        reply: TextReply,
    },
    RunFeff {
        backend: Option<String>,
        reply: TextReply,
    },
    Graph {
        args: Box<GraphArgs>,
        reply: TextReply,
    },
    Folders {
        args: Box<FoldersArgs>,
        reply: TextReply,
    },
    Data {
        args: DataArgs,
        reply: TextReply,
    },
    OpenData {
        args: Box<OpenDataArgs>,
        reply: TextReply,
    },
    Log {
        args: LogArgs,
        reply: TextReply,
    },
    PeriodicTable {
        element: Option<String>,
        reply: TextReply,
    },
    IonChamber {
        args: Box<IonChamberArgs>,
        reply: TextReply,
    },
    Powder {
        args: PowderArgs,
        reply: TextReply,
    },
    KeConvert {
        args: KeConvertArgs,
        reply: TextReply,
    },
    TimeResolved {
        args: TimeResolvedArgs,
        reply: TextReply,
    },
    PlotSites {
        args: PlotSitesArgs,
        reply: TextReply,
    },
    FeffitBatch {
        args: FeffitBatchArgs,
        reply: TextReply,
    },
    About {
        reply: TextReply,
    },
    Theory {
        args: TheoryArgs,
        reply: TextReply,
    },
    Athena {
        args: AthenaProjectArgs,
        reply: TextReply,
    },
    Nxxas {
        args: NxxasArgs,
        reply: TextReply,
    },
    Project {
        args: ProjectArgs,
        reply: TextReply,
    },
    RunMultiAutobk {
        reply: TextReply,
    },
    FeffitFile {
        args: FeffitFileArgs,
        reply: TextReply,
    },
    SetPath {
        args: Box<SetPathArgs>,
        reply: TextReply,
    },
    Screenshot {
        window: Option<String>,
        reply: PngReply,
    },
}

/// The pop-up windows `open_window` / `close_window` address, by name — the
/// same windows the Tools menu, the top bar and the Log / Data buttons open.
pub const WINDOW_NAMES: [&str; 30] = [
    "open_data",
    "data",
    "log",
    "plot_data",
    "edit_mu",
    "periodic_table",
    "ion_chamber",
    "powder",
    "xanes",
    "mback",
    "wavelet",
    "ke_convert",
    "lcf",
    "pca",
    "merge",
    "align",
    "difference",
    "self_absorption",
    "rebin",
    "data_type",
    "set_e0",
    "peak_fit",
    "watcher",
    "group_values",
    "time_resolved",
    "insitu_map",
    "plot_sites",
    "feffit_batch",
    "nxxas",
    "about",
];

/// Those of [`WINDOW_NAMES`] whose graph `graph` addresses, beside "main".
pub const GRAPH_WINDOWS: [&str; 13] = [
    "plot_data",
    "xanes",
    "mback",
    "lcf",
    "pca",
    "merge",
    "align",
    "difference",
    "self_absorption",
    "rebin",
    "peak_fit",
    "group_values",
    "insitu_map",
];

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct LoadDataArgs {
    /// Path to one XAS data file (beamline column file or .xmu). Columns are
    /// auto-detected from the header; μ(E) is built and added as a new group,
    /// which becomes the current group, unless the file is already loaded.
    /// Give `path` or `paths`, not both.
    pub path: Option<McpPath>,
    /// Several files loaded as one batch (the in-situ series flow): the first
    /// file's auto-detected column mapping applies to every file, each becomes
    /// a group, and files already loaded are skipped.
    pub paths: Option<Vec<McpPath>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct AddPathArgs {
    /// Path to a Feff path file (feffNNNN.dat).
    pub path: McpPath,
    /// Path label (defaults to the file name).
    pub label: Option<String>,
    /// Wiring overrides: each is an expression over the global parameters (a
    /// plain number is a constant). Unset fields keep the standard first-shell
    /// starter wiring: degen from the file, e0 = del_e0, deltar = alpha*reff,
    /// amplitude = amp·N (N fixed at 1), and a varied per-path σ².
    pub degen: Option<String>,
    pub e0: Option<String>,
    pub ei: Option<String>,
    pub deltar: Option<String>,
    /// Overrides the whole amplitude (replacing amp·N), e.g. "s02*N1".
    pub s02: Option<String>,
    /// The N local (amplitude factor in amp·N).
    pub n: Option<String>,
    pub sigma2: Option<String>,
    pub third: Option<String>,
    pub fourth: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct SelectGroupsArgs {
    /// Group indices (as shown by get_results) to check for Run — run_autobk
    /// and run_fit then target exactly these groups; the first index becomes
    /// the current group. An empty list clears the checks, so runs target only
    /// the current group.
    pub indices: Vec<Given<usize>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct RemoveGroupsArgs {
    /// Group indices (as shown by get_results) to remove. Indices above a
    /// removed group shift down by one, exactly as in the Data window.
    pub indices: Vec<Given<usize>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct RemovePathsArgs {
    /// Feffit path-list indices (0-based, in add order) to remove. Indices
    /// above a removed path shift down by one.
    pub indices: Vec<Given<usize>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct SetGraphArgs {
    /// Graph type by its menu label (case-insensitive): "XMU + BKG", "*K.CHI",
    /// "*R.CHI", "*Q.CHI", "XMU' + XMU''", "BKG(E)'", "BKG(k)'",
    /// "XMU' + BKG(E)'", "BKG(E)''", or "Normalize".
    pub graph: Option<String>,
    /// Overlay every loaded group's curve for the graph type, not just the
    /// current one (the "Show all groups" checkbox).
    pub show_all_groups: Option<bool>,
    /// Show the draggable FT-window band — kmin/kmax on *K.CHI, rmin/rmax on
    /// *R.CHI (the "Show k/R range" checkbox); `graph` action "drag_window"
    /// then moves it.
    pub show_range: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct SetZoomArgs {
    /// X axis display limits — give both or neither.
    pub xmin: Option<Given<f64>>,
    pub xmax: Option<Given<f64>>,
    /// Y axis (left) display limits — give both or neither.
    pub ymin: Option<Given<f64>>,
    pub ymax: Option<Given<f64>>,
    /// `true` resets the view to the data bounds (the toolbar's Reset Zoom);
    /// no limits may be given alongside it.
    pub reset: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct ScreenshotArgs {
    /// Which window: "main" (default), or an open pop-up by its `open_window`
    /// name (plot_data, xanes, mback, lcf, pca, merge, align, difference,
    /// self_absorption, rebin, peak_fit, group_values, insitu_map, wavelet,
    /// edit_mu, data,
    /// log, …).
    pub window: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct GraphArgs {
    /// Which window's graph: "main" (default — the shared Autobk / Feffit
    /// plot), "plot_data" (in its 2D view, see its `view`), "xanes", "mback",
    /// "lcf", "pca", "merge", "align", "difference", "self_absorption",
    /// "rebin", "peak_fit", "group_values" or "insitu_map" (the profile plot
    /// under the map). It must be on screen: the pop-up open, and for "main" any
    /// step but Atoms and Feff in front.
    pub window: Option<String>,
    /// The gesture: "view" (report only); "zoom_in" / "zoom_out" (the toolbar
    /// buttons, about the view centre); "zoom_box" (a Zoom-mode drag from
    /// (`x`, `y`) to (`x2`, `y2`)); "pan" (a drag that moves the view by `dx`,
    /// `dy`); "zoom_back"; "reset"; "click" (a left-click at (`x`, `y`): pins
    /// the nearest curve's readout, which edit_mu remove_point then uses);
    /// "drag_window" (drag the FT-window band's edges to [`min`, `max`]);
    /// "legend_click" (click the legend row `label`, e.g. Plot Data's
    /// highlight). Coordinates are data units of the graph's axes.
    pub action: String,
    pub x: Option<Given<f64>>,
    pub y: Option<Given<f64>>,
    pub x2: Option<Given<f64>>,
    pub y2: Option<Given<f64>>,
    pub dx: Option<Given<f64>>,
    pub dy: Option<Given<f64>>,
    pub min: Option<Given<f64>>,
    pub max: Option<Given<f64>>,
    pub label: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct DeglitchArgs {
    /// Spike threshold in robust σ of the 7-point rolling window: points
    /// deviating from their rolling median by more than this are glitches.
    /// Left out, the Edit μ(E) window's (10 in a new one).
    #[schemars(transform = crate::clean_ui::NSIG.schema())]
    pub nsig: Option<Given<f64>>,
    /// `true` removes the candidate points from every targeted group (re-run
    /// run_autobk afterwards); `false`/absent is a dry run that only reports
    /// each group's candidates.
    pub apply: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct SetTabArgs {
    /// Step by its label (case-insensitive): "Folders", "Data", "Normalize",
    /// "Background" (alias "Autobk"), "FT", "Atoms", "Feff", "Paths" or "Fit"
    /// (alias "Feffit"); or what the drawer under the graph is to show:
    /// "Result" or "Report".
    pub tab: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct RunFitArgs {
    /// Fit mode for this run, set on the Fit step before running: "fit"
    /// (the full least-squares fit), "nofit" (evaluate the model without
    /// varying), or "only_ft" (Fourier transforms only, no model, a new
    /// step's); left out, the step's.
    pub mode: Option<String>,
}

/// Parameters for `set_params`. Every field is optional; only the given ones
/// change, exactly as if edited in the GUI.
#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct SetParamsArgs {
    /// AUTOBK / normalization / FT parameters (the steps from Data to FT).
    pub autobk: Option<AutobkPatch>,
    /// Feffit fit configuration (the Fit step).
    pub feffit: Option<FeffitPatch>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct AutobkPatch {
    /// Manual E₀ (eV) for the groups reduced next. Setting it turns E₀
    /// auto-detection off; a file loaded later finds its own all the same.
    pub e0: Option<Given<f64>>,
    /// Re-enable automatic E₀ detection. `false` turns it off, and E₀ starts at
    /// the current group's: the one set for it, else the one found.
    pub e0_auto: Option<bool>,
    /// Fixed edge step. Setting it stops the normalization fitting the step.
    #[schemars(transform = crate::reduce_ui::EDGE_STEP.schema())]
    pub edge_step: Option<Given<f64>>,
    /// Re-enable the fitted edge step. `false` turns it off, and the step starts
    /// at the current group's: the one set for it, else the one fitted.
    pub edge_step_auto: Option<bool>,
    /// AUTOBK Rbkg (Å).
    #[schemars(transform = crate::reduce_ui::RBKG.schema())]
    pub rbkg: Option<Given<f64>>,
    /// k-weight for the forward FT and the kʷ·χ(k) plot.
    #[schemars(transform = crate::reduce_ui::KWEIGHT.schema())]
    pub kweight: Option<Given<i32>>,
    /// Forward-FT window lower bound (Å⁻¹).
    #[schemars(transform = crate::reduce_ui::KMIN.schema())]
    pub kmin: Option<Given<f64>>,
    /// Forward-FT window upper bound (Å⁻¹).
    #[schemars(transform = crate::reduce_ui::KMAX.schema())]
    pub kmax: Option<Given<f64>>,
    /// Forward-FT window taper width (Å⁻¹).
    #[schemars(transform = crate::reduce_ui::DK.schema())]
    pub dk: Option<Given<f64>>,
    /// Reverse-FT R-window lower bound (Å).
    #[schemars(transform = crate::reduce_ui::RMIN.schema())]
    pub rmin: Option<Given<f64>>,
    /// Reverse-FT R-window upper bound (Å).
    #[schemars(transform = crate::reduce_ui::RMAX.schema())]
    pub rmax: Option<Given<f64>>,
    /// Reverse-FT R-window taper width (Å).
    #[schemars(transform = crate::reduce_ui::DR.schema())]
    pub dr: Option<Given<f64>>,
    /// Lower end of the k range AUTOBK fits its spline over (Å⁻¹).
    #[schemars(transform = crate::reduce_ui::SPLINE_KMIN.schema())]
    pub spline_kmin: Option<Given<f64>>,
    /// Upper end of the spline's k range (Å⁻¹). Setting it turns
    /// spline_kmax_auto off.
    #[schemars(transform = crate::reduce_ui::SPLINE_KMAX.schema())]
    pub spline_kmax: Option<Given<f64>>,
    /// Run the spline to the end of the data. `false` turns it off, and
    /// spline_kmax starts at the current group's: the one set for it, else the
    /// k its data reach.
    pub spline_kmax_auto: Option<bool>,
    /// Taper width of the spline fit's k-window (Å⁻¹).
    #[schemars(transform = crate::reduce_ui::SPLINE_DK.schema())]
    pub spline_dk: Option<Given<f64>>,
    /// k-weight of the spline fit.
    #[schemars(transform = crate::reduce_ui::SPLINE_KWEIGHT.schema())]
    pub spline_kweight: Option<Given<i32>>,
    /// Data points each spline clamp holds (Athena uses 5).
    #[schemars(transform = crate::reduce_ui::NCLAMP.schema())]
    pub nclamp: Option<Given<usize>>,
    /// Pre-edge fit lower bound (eV, relative to E₀). Setting any of
    /// pre1/pre2/norm1/norm2/nnorm turns pre/norm auto-ranging off, as
    /// `pre_norm_auto` = false does.
    pub pre1: Option<Given<f64>>,
    /// Pre-edge fit upper bound (eV, relative to E₀).
    pub pre2: Option<Given<f64>>,
    /// Normalization fit lower bound (eV, relative to E₀).
    pub norm1: Option<Given<f64>>,
    /// Normalization fit upper bound (eV, relative to E₀).
    pub norm2: Option<Given<f64>>,
    /// Post-edge normalization polynomial order.
    #[schemars(transform = crate::reduce_ui::NNORM.schema())]
    pub nnorm: Option<Given<usize>>,
    /// Re-enable automatic pre-edge / normalization ranges. `false` turns them
    /// off, and pre1/pre2/norm1/norm2/nnorm start at the current group's: those
    /// set for it, else those found.
    pub pre_norm_auto: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct FeffitPatch {
    /// Global fit parameters to add or update by name.
    pub params: Option<Vec<ParamSpec>>,
    /// Fit-FT window lower bound (Å⁻¹).
    #[schemars(transform = crate::feffit_ui::KMIN.schema())]
    pub kmin: Option<Given<f64>>,
    /// Fit-FT window upper bound (Å⁻¹).
    #[schemars(transform = crate::feffit_ui::KMAX.schema())]
    pub kmax: Option<Given<f64>>,
    /// Fit k-weight.
    #[schemars(transform = crate::feffit_ui::KWEIGHT.schema())]
    pub kweight: Option<Given<i32>>,
    /// Fit-FT window taper width (Å⁻¹).
    #[schemars(transform = crate::feffit_ui::DK.schema())]
    pub dk: Option<Given<f64>>,
    /// Fit R-range lower bound (Å).
    #[schemars(transform = crate::feffit_ui::RMIN.schema())]
    pub rmin: Option<Given<f64>>,
    /// Fit R-range upper bound (Å).
    #[schemars(transform = crate::feffit_ui::RMAX.schema())]
    pub rmax: Option<Given<f64>>,
    /// Fit R-window taper width (Å).
    #[schemars(transform = crate::feffit_ui::DR.schema())]
    pub dr: Option<Given<f64>>,
    /// Fit space: "R", "k", or "q".
    pub fitspace: Option<String>,
    /// What "Run" does: "fit" (least squares), "nofit" (evaluate the model at
    /// the current guesses), or "only_ft" (transform the data, no model).
    pub fit_mode: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct ParamSpec {
    /// Parameter name (e.g. "amp", "del_e0", "alpha").
    pub name: String,
    /// "vary" (free, starting at `value`), "fixed" (held at `value`), or
    /// "expr" (constraint expression over the other parameters).
    pub kind: String,
    /// Starting / fixed value, for "vary" and "fixed"; left out, the
    /// parameter keeps its own, and a new one is refused.
    pub value: Option<Given<f64>>,
    /// Constraint expression, for "expr"; left out as `value` is.
    pub expr: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct InsituMapArgs {
    /// Map channel built from the loaded groups, in series (load) order:
    /// "rdf" (each group's |χ(R)| from the forward FT) or "xanes" (normalized
    /// μ(E) interpolated onto a common energy grid). Omitted while a map is
    /// shown, that map is kept (so `reference`, `scan`, `x` and `save` act on
    /// it); with none shown, before the first and once a group of the last one
    /// changed or was removed, the window's channel ("rdf" at first) is built.
    pub channel: Option<String>,
    /// Instead of the loaded groups, open a BL10C series .dat file: RDF
    /// (x + one column per scan) or XANES ((E, μ) column pairs).
    pub file: Option<McpPath>,
    /// Reference scan (1-based, series order): the map shows value − reference
    /// (the Sub map, diverging colors). Left out, the shown map keeps its
    /// reference and a map built by this call has none.
    pub reference: Option<Given<usize>>,
    /// XANES grid start (eV), with channel "xanes" only; left out, the one
    /// last typed or given, else the start of the loaded groups' common
    /// energy range. A scan is NaN where it was not measured.
    pub e_start: Option<Given<f64>>,
    /// XANES grid stop (eV), above e_start, with channel "xanes" only; left
    /// out, as e_start is.
    pub e_stop: Option<Given<f64>>,
    /// XANES grid point count, with channel "xanes" only; left out, the one
    /// last typed or given, else that of the group with the most points.
    #[schemars(transform = crate::insitu_ui::E_STEPS.schema())]
    pub e_steps: Option<Given<usize>>,
    /// XANES rows from the flattened spectrum (true) or the plain normalized
    /// one (false, the window's default — what the legacy BL10C XANES.dat
    /// holds), with channel "xanes" only.
    pub flat: Option<bool>,
    /// Write the displayed map to this path as a tab-separated matrix
    /// (x first column, one named column per scan) — OriginPro-importable and
    /// re-openable via `file`.
    pub save: Option<McpPath>,
    /// Select a map cell as a click on the map does: `scan` (1-based, series
    /// order) picks the row and `x` the nearest column; the profile plot under
    /// the map follows. Either alone keeps the other coordinate of the current
    /// selection (the first row / column when there is none).
    pub scan: Option<Given<usize>>,
    pub x: Option<Given<f64>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct WindowArgs {
    /// Window name (see [`WINDOW_NAMES`]): "open_data", "data", "log",
    /// "plot_data", "edit_mu", "periodic_table", "ion_chamber", "powder",
    /// "xanes", "mback", "wavelet", "ke_convert", "lcf", "pca", "merge",
    /// "align", "difference", "self_absorption", "rebin", "data_type",
    /// "set_e0", "peak_fit", "watcher", "group_values", "time_resolved",
    /// "insitu_map",
    /// "plot_sites",
    /// "feffit_batch", "nxxas", "about".
    pub name: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct SetThemeArgs {
    /// `true` for the dark UI theme, `false` for the light one (Settings ›
    /// Toggle dark / light). Every plot canvas follows the theme.
    pub dark: bool,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct PlotDataArgs {
    /// A button of the window: "add_groups" (Add loaded groups — overlay every
    /// session group as the graph item), "clear" (Clear All), "clear_fit"
    /// (drop the sent Feffit fit), or "send_fit" (the Fit step's Send to Plot
    /// Data: the last fit's data + model in the Feffit graph's space, as
    /// kʷ·χ(k) for k and kq, |χ(R)| for r and |χ(q)| for q).
    pub action: Option<String>,
    /// Graph item by its combo label — "f", "norm", "f'", "f''" (xmu), "k.chi",
    /// "r.chi", "k.dat", "r.dat", "q.dat", "k.fit", "r.fit", "q.fit", "e.bkg",
    /// "k.bkg", … — selecting its file type too. Applied before `action`.
    pub graph_item: Option<String>,
    /// How the curves are drawn: "2D", "3D lines" or "3D surface". `graph`,
    /// the stacking offset and a sent fit are of the 2D view.
    pub view: Option<String>,
    /// "Show Feffit fit (data + model)" for a sent fit.
    pub show_fit: Option<bool>,
    /// "Change BG color": swap the canvas against the UI theme.
    pub swap_bg: Option<bool>,
    /// G_kweight applied to k-space curves.
    #[schemars(transform = crate::plot_data::KWEIGHT.schema())]
    pub kweight: Option<Given<i32>>,
    /// Stacking offset between curves (data units), in the window's 2D view.
    #[schemars(transform = crate::plot_data::STACK.schema())]
    pub stack: Option<Given<f64>>,
    /// "Same height": scale the curves to one peak-to-peak height; one with
    /// no height stays as it is.
    pub same_height: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct FeffitGraphArgs {
    /// The fit graph's space: "k", "r", "q" or "kq" (K+Q overlay).
    pub space: Option<String>,
    /// The complex-χ component for R / q: "re", "im", "mag" (Am) or "pha" (Ph).
    pub part: Option<String>,
    /// Overlay the fit of every group of the last Run, not just the
    /// current one's (the graph's "Show all fits" checkbox).
    pub show_all_fits: Option<bool>,
    /// Show the draggable fit-range band — kmin/kmax on k / q, rmin/rmax on R
    /// (the "Show k/R range" checkbox); `graph` action "drag_window" then
    /// moves it.
    pub show_range: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct XanesArgs {
    /// The spectrum to work on, by group label (must be normalized).
    /// The region is its span and the arctangent's center its E₀, as they are
    /// now, until given; a given one moves with the group's energy shift and
    /// is dropped when another spectrum is picked.
    pub spectrum: Option<GroupRef>,
    /// Which array: "norm" or "flat".
    pub array: Option<String>,
    /// Region low bound (eV) for the peak / valley / half-max searches.
    pub rlo: Option<Given<f64>>,
    /// Region high bound (eV).
    pub rhi: Option<Given<f64>>,
    /// A cursor button: "peak", "valley", "half_step", "half_max", "x_at_y"
    /// (needs `y`), or "clear" (Clear cursors). Applied after the settings.
    pub cursor: Option<String>,
    /// The target level for the "x_at_y" cursor.
    pub y: Option<Given<f64>>,
    /// "Arctangent subtraction" on / off.
    pub arctan: Option<bool>,
    /// Arctangent amplitude.
    pub amp: Option<Given<f64>>,
    /// Arctangent center (eV).
    pub center: Option<Given<f64>>,
    /// Arctangent sigma (eV).
    #[schemars(transform = crate::xanes_ui::SIGMA.schema())]
    pub sigma: Option<Given<f64>>,
    /// Linear-baseline slope.
    pub slope: Option<Given<f64>>,
    /// Linear-baseline intercept.
    pub intercept: Option<Given<f64>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct MbackArgs {
    /// The spectrum to normalize, by group label (needs μ(E)). Picking one,
    /// the one picked too, re-guesses the element and edge; where the guess is
    /// an M5 edge, which MBACK does not take, a run needs `z` and `edge`.
    #[schemars(transform = crate::edge::rule)]
    pub spectrum: Option<GroupRef>,
    /// Element atomic number Z, after the guess.
    #[schemars(transform = crate::mback_ui::Z.schema())]
    pub z: Option<Given<u16>>,
    /// Edge: "K", "L1", "L2" or "L3", after the guess.
    pub edge: Option<String>,
    /// Press "Run MBACK" (default true).
    pub run: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct LcfArgs {
    /// The target spectrum, by group label (must be normalized). Picking one,
    /// the one picked too, sets the E range back to Athena's default.
    pub target: Option<GroupRef>,
    /// The standards to check, by group label — exactly this set (others are
    /// unchecked).
    pub standards: Option<Vec<GroupRef>>,
    /// Which array: "norm" or "flat".
    pub array: Option<String>,
    /// Fit range low bound (eV); until one is set, 20 eV below the target's
    /// E₀, or its first energy.
    pub emin: Option<Given<f64>>,
    /// Fit range high bound (eV); until one is set, 30 eV above the target's
    /// E₀, or its last energy.
    pub emax: Option<Given<f64>>,
    /// "Weights between 0 and 1" (on by default, as in Athena, except that
    /// Athena leaves the last standard's weight, 1 minus the others, free to
    /// be negative). The weights sum to 1 either way.
    pub bounded: Option<bool>,
    /// Press "Run LCF" (default true).
    pub run: Option<bool>,
    /// `true` fits each group checked in the list in turn with the standards
    /// instead (Athena's LCF sequence) and returns the series table.
    pub series: Option<bool>,
    /// With `series` (refused without it), write the series table to this
    /// file.
    pub save: Option<McpPath>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct MergeArgs {
    /// What is averaged: "mu", "norm" (normalized μ(E), merged as a μ(E)) or
    /// "chi".
    pub space: Option<String>,
    /// "importance" (Athena's default: each group's importance, which a
    /// group read from an Athena project has from it and a rebinned or
    /// merged one from its source, else 1) or "edge_step".
    pub weight: Option<String>,
    /// The groups to merge, by label — exactly this set.
    pub groups: Option<Vec<GroupRef>>,
    /// The standard, by label, among `groups`: the merge takes its grid, its
    /// settings and its E0. Left out, the window's while it is merged, else
    /// the first group merged.
    pub standard: Option<GroupRef>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct AlignArgs {
    /// "align" or "calibrate"; left out, "align".
    pub mode: Option<String>,
    /// What is aligned or calibrated: "mu" (default) or "reference", the
    /// reference foil measured with each group (open_data `iref`, or an
    /// Athena 'Ref' record); a group moves with its foil.
    pub compare: Option<String>,
    /// align: the standard, by label.
    pub standard: Option<GroupRef>,
    /// align: the groups to align, by label — exactly this set.
    pub data: Option<Vec<GroupRef>>,
    /// align: shift the groups by the fitted shifts (default true); false
    /// only reports them.
    pub apply: Option<bool>,
    /// align: the fit range, eV about the standard's E0 (Athena's −20, 50).
    pub emin: Option<Given<f64>>,
    pub emax: Option<Given<f64>>,
    /// align: compare the derivatives smoothed (default true, as Athena's
    /// "smoothed deriv(E)").
    pub smooth: Option<bool>,
    /// calibrate: the group, by label. Picking one, the one picked too, sets
    /// `from` to the E0 of what `compare` names (the group's, or its foil's)
    /// and `to` to the tabulated energy of its edge, chosen by that E0.
    #[schemars(transform = crate::edge::rule)]
    pub group: Option<GroupRef>,
    /// calibrate: the energy (eV) on that edge that moves.
    pub from: Option<Given<f64>>,
    /// calibrate: where it goes (eV); it becomes the E0 of what is
    /// calibrated. On the foil, the group moves with it and keeps its own E0
    /// setting.
    pub to: Option<Given<f64>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct DifferenceArgs {
    /// "difference" or "log_ratio"; left out, "difference".
    pub mode: Option<String>,
    /// The standard, by label.
    pub standard: Option<GroupRef>,
    /// The data, by label.
    pub data: Option<GroupRef>,
    /// difference: the form, "mu", "norm", "flat" (at first; Athena's
    /// normalized μ(E) of a group it flattens), "deriv", "norm_deriv",
    /// "second_deriv" or "norm_second_deriv".
    pub form: Option<String>,
    /// difference: the multiplier m of data − m × standard (default 1).
    pub multiplier: Option<Given<f64>>,
    /// difference: negate it.
    pub invert: Option<bool>,
    /// difference: the area's bounds, eV from the data's E0 (default −20, 30).
    pub xmin: Option<Given<f64>>,
    pub xmax: Option<Given<f64>>,
    /// difference: add the difference as a new group.
    pub make_group: Option<bool>,
    /// log_ratio: the fit range, Å⁻¹ (default 4, 12).
    pub qmin: Option<Given<f64>>,
    pub qmax: Option<Given<f64>>,
    /// log_ratio: the number of 2π jumps added to the phase difference.
    #[schemars(transform = crate::difference_ui::TWOPI.schema())]
    pub twopi: Option<Given<i32>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct GroupValuesArgs {
    /// "checked" (the default) or "all" groups.
    pub groups: Option<String>,
    /// What the graph plots against the groups' order: "e0", "edge_step",
    /// "energy_shift" (with its alignment's uncertainty as error bars) or
    /// "white_line".
    pub plot: Option<String>,
    /// Write the table to this file as tab-separated columns.
    pub save: Option<McpPath>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct RebinArgs {
    /// The group, by label (default the window's pick, else the first group
    /// with μ(E)).
    pub group: Option<GroupRef>,
    /// Several groups, by label, each made a rebinned group: needs make_group
    /// (the window previews one group).
    pub groups: Option<Vec<GroupRef>>,
    /// Start of the edge (XANES) region, eV from E0 (Athena's −30).
    #[schemars(transform = crate::rebin_ui::EMIN.schema())]
    pub emin: Option<Given<f64>>,
    /// End of the edge region, eV from E0 (Athena's 50).
    #[schemars(transform = crate::rebin_ui::EMAX.schema())]
    pub emax: Option<Given<f64>>,
    /// Pre-edge grid step, eV (Athena's 10).
    #[schemars(transform = crate::rebin_ui::PRE.schema())]
    pub pre: Option<Given<f64>>,
    /// XANES grid step, eV (Athena's 0.5).
    #[schemars(transform = crate::rebin_ui::XANES.schema())]
    pub xanes: Option<Given<f64>>,
    /// EXAFS grid step, Å⁻¹ (Athena's 0.05).
    #[schemars(transform = crate::rebin_ui::EXAFS.schema())]
    pub exafs: Option<Given<f64>>,
    /// Add the rebinned groups, computed with each source's settings.
    pub make_group: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct PeakFitArgs {
    /// The group, by label (default the window's pick, else the first
    /// normalized group).
    pub group: Option<GroupRef>,
    /// Several groups, by label, fitted in turn, each starting from the last
    /// fit (Athena's "Fit marked").
    pub groups: Option<Vec<GroupRef>>,
    /// "flat" (flattened normalized μ(E), Athena's, the default) or "norm".
    pub space: Option<String>,
    /// Start of the fit range, eV from E0 (Athena's −15).
    pub emin: Option<Given<f64>>,
    /// End of the fit range, eV from E0 (Athena's 15).
    pub emax: Option<Given<f64>>,
    /// The lineshapes, in place of the window's; else the window's.
    pub lineshapes: Option<Vec<LineshapeArg>>,
    /// false: only sum the lineshapes as they are (Athena's "Plot sum").
    pub fit: Option<bool>,
    /// Write the fit to this file: the report as comments, then energy, data,
    /// fit, residual and each lineshape. With `groups`, the last one that
    /// fitted. Not with `fit` false.
    pub save: Option<McpPath>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct WatcherArgs {
    /// "start" (a file the folder holds now is a scan once it changes), "stop"
    /// (the scans still under way are imported too), "check" (look at the
    /// folder now, as each interval does) or "status" (also what of the
    /// imports since the last start was skipped, failed or done in part, with
    /// the reasons).
    pub action: String,
    /// The folder to watch.
    pub dir: Option<McpPath>,
    /// The file pattern, as `kind` reads it.
    pub pattern: Option<String>,
    /// "basename" (files named `<pattern>.<anything>`, the default) or
    /// "wildcard" (* any run of characters, ? any one).
    pub kind: Option<String>,
    /// Seconds between checks (Athena's 120).
    #[schemars(transform = crate::watcher_ui::INTERVAL.schema())]
    pub interval: Option<Given<u64>>,
    /// Stop after this many scans are imported (0: keep watching).
    #[schemars(transform = crate::watcher_ui::STOP_AFTER.schema())]
    pub stop_after: Option<Given<usize>>,
    /// Align each imported scan to `standard` (default true), as Athena
    /// does: by the foils when both have one, else by μ(E), on smoothed
    /// derivatives.
    pub align: Option<bool>,
    /// The alignment's fit range, eV about the standard's E0 (Athena's −20,
    /// 50).
    pub emin: Option<Given<f64>>,
    pub emax: Option<Given<f64>>,
    /// The group to align to, by label; left out, the window's, else for each
    /// scan the first group with μ(E) at its own edge (E0 within 50 eV). A scan
    /// that would move by more than 50 eV is of another edge and is not aligned.
    pub standard: Option<GroupRef>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct LineshapeArg {
    /// atan, erf, logistic (steps); gaussian, lorentzian, voigt, pvoigt,
    /// pearson7, students_t (peaks).
    pub shape: String,
    pub name: Option<String>,
    /// Default 1.
    pub height: Option<Given<f64>>,
    /// Absolute energy, eV (default E0).
    pub center: Option<Given<f64>>,
    /// eV (default: a step the core-hole width, a peak 1). Student's t takes
    /// it as its degrees of freedom, as lmfit does.
    pub width: Option<Given<f64>>,
    /// The 4th parameter: Voigt's gamma, pseudo-Voigt's fraction, Pearson7's
    /// exponent (default 0.5; Pearson7 1.5).
    pub extra: Option<Given<f64>>,
    /// The parameters held fixed, of "height", "center", "width", "extra"
    /// (default: center alone, as Athena adds a lineshape).
    pub fix: Option<Vec<String>>,
    /// Leave it out of the fit.
    pub exclude: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct DataTypeArgs {
    /// The data type: "mu" (normalized, background removed), "xanes"
    /// (normalized only) or "norm" (normalized already: its normalization is
    /// μ(E) itself, edge step 1).
    pub to: String,
    /// The groups, by label; else those of `scope` (not both).
    pub groups: Option<Vec<GroupRef>>,
    /// "current", "checked" or "all"; left out, "current".
    pub scope: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct SetE0Args {
    /// "default" (larch's find_e0), "tabulated" (the energy of the absorber's
    /// edge), "fraction" (of the edge step), "zero_crossing" (of the second
    /// derivative) or "white_line" (its peak).
    #[schemars(transform = crate::edge::rule)]
    pub method: String,
    /// The fraction of the edge step for "fraction"; left out, the window's
    /// (0.5 in a new one).
    #[schemars(transform = crate::e0_ui::FRACTION.schema())]
    pub fraction: Option<Given<f64>>,
    /// The groups, by label; else those of `scope` (not both).
    pub groups: Option<Vec<GroupRef>>,
    /// "current", "checked" or "all"; left out, "current".
    pub scope: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct SelfAbsArgs {
    /// "fluo" (flattened μ(E)), "booth", "troger" or "atoms" (χ(k)).
    pub algorithm: Option<String>,
    /// The group, by label. Picking one, the one picked too, guesses the
    /// absorber and edge.
    #[schemars(transform = crate::edge::rule)]
    pub group: Option<GroupRef>,
    /// The sample's formula, e.g. "CuO" or "Fe2O3"; left out, the window's,
    /// unless a picked group's absorber is not in it: then that element.
    pub formula: Option<String>,
    /// The absorbing element's symbol.
    pub absorber: Option<String>,
    /// "K", "L1", "L2", "L3" or "M5".
    pub edge: Option<String>,
    /// Incident and outgoing angles to the surface, degrees (default 45).
    #[schemars(transform = crate::selfabs_ui::ANGLE_IN.schema())]
    pub angle_in: Option<Given<f64>>,
    #[schemars(transform = crate::selfabs_ui::ANGLE_OUT.schema())]
    pub angle_out: Option<Given<f64>>,
    /// booth: density, g/cm³ (default 1).
    #[schemars(transform = crate::selfabs_ui::DENSITY.schema())]
    pub density: Option<Given<f64>>,
    /// booth: thickness, µm (default 100000, a thick sample).
    #[schemars(transform = crate::selfabs_ui::THICKNESS.schema())]
    pub thickness: Option<Given<f64>>,
    /// Add the correction as a new group.
    pub make_group: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct PcaArgs {
    /// The training spectra to check, by group label — exactly this set.
    pub training: Option<Vec<GroupRef>>,
    /// Which array: "norm" or "flat".
    pub array: Option<String>,
    /// E range low bound (eV); until one is set, 20 eV below the E₀ of the
    /// first training spectrum, or its first energy.
    pub emin: Option<Given<f64>>,
    /// E range high bound (eV); until one is set, 80 eV above the E₀ of the
    /// first training spectrum, or its last energy.
    pub emax: Option<Given<f64>>,
    /// "train" (Train on the checked set) or "fit" (Fit unknown: needs a
    /// trained model and `unknown`). Applied after the settings.
    pub action: Option<String>,
    /// Number of components for the reconstruction: 1 to one fewer than the
    /// trained spectra (or grid points), as the window's slider offers. Not
    /// before a training, nor with action "train", which sets it.
    pub ncomps: Option<Given<usize>>,
    /// The unknown spectrum to reconstruct, by group label.
    pub unknown: Option<GroupRef>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct WaveletArgs {
    /// k-weight.
    #[schemars(transform = crate::wavelet::KWEIGHT.schema())]
    pub kweight: Option<Given<i32>>,
    /// R min (Å).
    #[schemars(transform = crate::wavelet::RMIN.schema())]
    pub rmin: Option<Given<f64>>,
    /// R max (Å).
    #[schemars(transform = crate::wavelet::RMAX.schema())]
    pub rmax: Option<Given<f64>>,
    /// R samples.
    #[schemars(transform = crate::wavelet::NR.schema())]
    pub nr: Option<Given<usize>>,
    /// Morlet σ.
    #[schemars(transform = crate::wavelet::BANDWIDTH.schema())]
    pub bandwidth: Option<Given<f64>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct EditMuArgs {
    /// The Edit μ(E) button, on the current group: "find" (mark automatic
    /// glitch candidates), "remove_auto" (remove them), "remove_point"
    /// (`energy`), "remove_range" (`side` above / below / between, `e1`, `e2`),
    /// "trim" (`lo`, `hi`), "smooth" (`sigma`, `form`), or "undo". The batch
    /// "Remove in N checked groups" is the `deglitch` tool with apply = true.
    pub action: String,
    /// Spike threshold in robust σ for find / remove_auto; left out, the
    /// window's (10 in a new one).
    #[schemars(transform = crate::clean_ui::NSIG.schema())]
    pub nsig: Option<Given<f64>>,
    /// Energy (eV) of the point to remove (remove_point).
    pub energy: Option<Given<f64>>,
    /// Range side for remove_range: "above", "below" or "between"; left out,
    /// the window's ("above" in a new one).
    pub side: Option<String>,
    /// Reference energy (eV) for remove_range.
    pub e1: Option<Given<f64>>,
    /// Second reference energy (eV) for remove_range "between".
    pub e2: Option<Given<f64>>,
    /// Trim window low bound (eV).
    pub lo: Option<Given<f64>>,
    /// Trim window high bound (eV).
    pub hi: Option<Given<f64>>,
    /// Smoothing width σ (eV); left out, the window's (1 in a new one).
    #[schemars(transform = crate::clean_ui::SIGMA.schema())]
    pub sigma: Option<Given<f64>>,
    /// Smoothing line shape: "lorentzian" or "gaussian"; left out, the
    /// window's ("lorentzian" in a new one).
    pub form: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct SiteArg {
    /// Element symbol.
    pub element: String,
    /// Fractional x.
    #[schemars(transform = crate::atoms_ui::X.schema())]
    pub x: Given<f64>,
    /// Fractional y.
    #[schemars(transform = crate::atoms_ui::Y.schema())]
    pub y: Given<f64>,
    /// Fractional z.
    #[schemars(transform = crate::atoms_ui::Z.schema())]
    pub z: Given<f64>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct AtomsArgs {
    /// TITLE for the feff.inp.
    pub title: Option<String>,
    /// Lattice a (Å).
    #[schemars(transform = crate::atoms_ui::A.schema())]
    pub a: Option<Given<f64>>,
    /// Lattice b (Å).
    #[schemars(transform = crate::atoms_ui::B.schema())]
    pub b: Option<Given<f64>>,
    /// Lattice c (Å).
    #[schemars(transform = crate::atoms_ui::C.schema())]
    pub c: Option<Given<f64>>,
    /// Lattice α (°).
    #[schemars(transform = crate::atoms_ui::ALPHA.schema())]
    pub alpha: Option<Given<f64>>,
    /// Lattice β (°).
    #[schemars(transform = crate::atoms_ui::BETA.schema())]
    pub beta: Option<Given<f64>>,
    /// Lattice γ (°).
    #[schemars(transform = crate::atoms_ui::GAMMA.schema())]
    pub gamma: Option<Given<f64>>,
    /// Absorption edge: "K", "L1", "L2" or "L3".
    pub edge: Option<String>,
    /// International space-group number (1 = P1, no expansion).
    #[schemars(transform = crate::atoms_ui::SPACE_GROUP.schema())]
    pub space_group: Option<Given<u32>>,
    /// Cluster radius (Å).
    #[schemars(transform = crate::atoms_ui::CLUSTER_SIZE.schema())]
    pub cluster_size: Option<Given<f64>>,
    /// Index of the absorber among `sites` (0-based); left out, the step's,
    /// or the first site when the `sites` given are fewer.
    pub absorber: Option<Given<usize>>,
    /// The asymmetric unit — replaces the site table when given.
    pub sites: Option<Vec<SiteArg>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct RunFeffArgs {
    /// FEFF backend: "feff8l" (external, a new session's where it is found) or
    /// "feff10" (in-process); left out, the Feff step's.
    pub backend: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct FoldersArgs {
    /// Project root (the Folders step's "Sub base folder"): an existing
    /// directory. Creates / points the five working folders at
    /// `<sub base>/{Data, Autobk, Feffit, Atoms, Results}`, as Browse… does.
    /// Applied before the per-folder overrides below.
    pub sub_base: Option<McpPath>,
    /// Data folder override; "" clears it, as emptying the field does. A
    /// relative path of this and the folders below lies in the sub base, and is
    /// refused without one.
    pub data: Option<McpPath>,
    /// Autobk folder override.
    pub autobk: Option<McpPath>,
    /// Feffit folder override.
    pub feffit: Option<McpPath>,
    /// Atoms folder override.
    pub atoms: Option<McpPath>,
    /// Results folder override.
    pub results: Option<McpPath>,
    /// How the work is kept, as in Settings: "project" (an import, a reduction
    /// and a fit write no text file), "text" (each writes its `.xmu`, `.chi`,
    /// `.bkg`, `.dat` and `.fit` files into the folders) or "both". The choice
    /// itself writes and deletes nothing.
    pub saving: Option<String>,
    /// true writes, once the folders above are set, the files of every group
    /// there is, checked or not, as the File menu's "Write text files" does: the
    /// `.xmu` of each built from a scan, the χ files of each with a χ(R) and the
    /// `.dat`/`.fit` files of the Fit step's last fits. It writes in every
    /// `saving` mode.
    pub write_text_files: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct DataArgs {
    /// Make this group (index as shown by get_results) the current one — the
    /// Data window's row click.
    pub current: Option<Given<usize>>,
    /// The window's All / None buttons: "all" checks every group for Run,
    /// "none" unchecks them all.
    pub check: Option<String>,
    /// Move the current group one row "up" or "down" (the series order).
    pub move_current: Option<String>,
    /// "Clear all": remove every group.
    pub clear_all: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct OpenDataArgs {
    /// Folder to browse (the nav bar's Browse…); the Available list follows it.
    pub dir: Option<McpPath>,
    /// Files to stage into Selected Data (`=>`): absolute paths, or file names
    /// in the browsed folder. Raw scan files only, as the listing.
    pub stage: Option<Vec<McpPath>>,
    /// Files to pull back out of Selected Data (`<=`), same forms as `stage`.
    pub unstage: Option<Vec<McpPath>>,
    /// Empty Selected Data ("Clear all").
    pub clear: Option<bool>,
    /// Reading format — Mode: "transmission", "fluorescence", "reference" or
    /// "raw" (precomputed μ). The columns are chosen on the first staged file
    /// and apply to every staged file.
    pub mode: Option<String>,
    /// Energy column: a 0-based index or the column label.
    pub energy: Option<String>,
    /// The unit that column has the energies in: "eV", "keV", or "auto" to go
    /// by each staged file's own numbers and the column's label or XDI unit.
    /// Another energy column starts with "auto".
    pub energy_unit: Option<String>,
    /// I₀ column (transmission / fluorescence).
    pub i0: Option<String>,
    /// Iₜ column (transmission / reference).
    pub it: Option<String>,
    /// I_ref column: the reference foil, built from in "reference" mode and
    /// kept with Iₜ in the other modes but "raw" for Align by reference;
    /// "none" when the file has none.
    pub iref: Option<String>,
    /// μ column (raw).
    pub mu: Option<String>,
    /// Fluorescence channels to sum — replaces the checked set.
    pub channels: Option<Vec<String>>,
    /// Header lines to skip, overriding auto-detection; -1 returns to auto.
    pub header_lines: Option<Given<i64>>,
    /// "Output file numbering" for the batch .xmu files.
    pub number_outputs: Option<bool>,
    /// "Clamp non-positive counts to 1".
    pub clamp_monitors: Option<bool>,
    /// Press "Autobk Start": build μ(E) from every staged file not already
    /// loaded, then AUTOBK them (a background job — the call returns its
    /// summary).
    pub start: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct LogArgs {
    /// Return only the newest N messages (default: the whole log).
    #[schemars(transform = crate::status_log::LAST.schema())]
    pub last: Option<Given<usize>>,
    /// Press the Log window's "Clear" first.
    pub clear: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct PeriodicTableArgs {
    /// Element to click: a symbol ("Fe") or an atomic number ("26"). Omitted
    /// reads the current selection's atom data.
    pub element: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct GasArg {
    /// Fill gas: helium, nitrogen, argon, krypton or xenon.
    pub name: String,
    /// Mixture fraction.
    #[schemars(transform = crate::calc_ui::FRAC.schema())]
    pub frac: Given<f64>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct IonChamberArgs {
    /// The fill-gas mix — replaces the checked gases (an unlisted gas is
    /// unchecked).
    pub gases: Option<Vec<GasArg>>,
    /// Photon energy (eV).
    #[schemars(transform = crate::calc_ui::ENERGY.schema())]
    pub energy: Option<Given<f64>>,
    /// Chamber length (cm).
    #[schemars(transform = crate::calc_ui::LENGTH.schema())]
    pub length_cm: Option<Given<f64>>,
    /// Amplifier output voltage (V).
    pub volts: Option<Given<f64>>,
    /// Amplifier sensitivity (A/V).
    #[schemars(transform = crate::calc_ui::SENSITIVITY.schema())]
    pub sensitivity: Option<Given<f64>>,
    /// "include Compton electrons".
    pub with_compton: Option<bool>,
    /// "count both carriers".
    pub both_carriers: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct PowderArgs {
    /// Chemical formula (e.g. "Fe2O3").
    pub formula: Option<String>,
    /// Photon energy (eV).
    #[schemars(transform = crate::calc_ui::ENERGY.schema())]
    pub energy: Option<Given<f64>>,
    /// Pellet area (cm²).
    #[schemars(transform = crate::calc_ui::AREA.schema())]
    pub area_cm2: Option<Given<f64>>,
    /// Target total absorbance μx.
    #[schemars(transform = crate::calc_ui::ABSORBANCE.schema())]
    pub absorbance: Option<Given<f64>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct KeConvertArgs {
    /// Edge energy E₀ (eV); omitted keeps the field: the E₀ of the group active
    /// when the window opened, or the one given since.
    pub e0: Option<Given<f64>>,
    /// Photon energy (eV) for the E ⇒ k row.
    pub energy: Option<Given<f64>>,
    /// Wavenumber (Å⁻¹) for the k ⇒ E row.
    #[schemars(transform = crate::calc_ui::K.schema())]
    pub k: Option<Given<f64>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct TimeResolvedArgs {
    /// The time-resolved file series ("Pick files…"): replaces the table.
    pub files: Option<Vec<McpPath>>,
    /// "Clear" the table.
    pub clear: Option<bool>,
    /// "Save as a single file" to this path.
    pub save: Option<McpPath>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct PlotSitesArgs {
    /// "Reset view".
    pub reset_view: Option<bool>,
    /// Viewpoint menu: side, front, back, top, bottom, right or left.
    pub viewpoint: Option<String>,
    /// Atom marker size.
    #[schemars(transform = crate::atoms_ui::POINT_SIZE.schema())]
    pub point_size: Option<Given<f32>>,
    /// "All shells" on / off.
    pub all_shells: Option<bool>,
    /// "Shell #": how many shells to draw (1..=shell count; All shells off).
    pub shell_count: Option<Given<usize>>,
    /// "View Path" overlay on / off (needs a FEFF run's path files).
    pub view_path: Option<bool>,
    /// "Path #": 0-based index into the last FEFF run's path files.
    pub path_idx: Option<Given<usize>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct FeffitBatchArgs {
    /// A button of the window: "run_all", "clear" (Clear results), "save_chi"
    /// (Save χ data+fit (all groups)) or "save_items" (Save items to work
    /// folder). Applied after the settings below.
    pub action: Option<String>,
    /// "Show all fits": overlay every batch fit on the Feffit graph. The
    /// Fit step's own checkbox of that name is `feffit_graph`'s.
    pub show_all_fits: Option<bool>,
    /// Save-items selection — replaces the checked set: e0, delr, n, sigma2,
    /// third, fourth, ei, reff+delr.
    pub items: Option<Vec<String>>,
    /// Save-items path number range. A path's number is the one in its
    /// variables: sig2 is path 2's.
    #[schemars(transform = crate::feffit_batch::PATH_FROM.schema())]
    pub path_from: Option<Given<usize>>,
    #[schemars(transform = crate::feffit_batch::PATH_TO.schema())]
    pub path_to: Option<Given<usize>>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct TheoryArgs {
    /// FEFF chi.dat to load as the Theory χ(k) standard (the Autobk Data box's
    /// Theory "Load…").
    pub path: Option<McpPath>,
    /// Drop the loaded standard (the ✕ next to its name).
    pub clear: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct AthenaProjectArgs {
    /// "open" (add every record of the project as a group, reduced with its
    /// own settings) or "save" (write the checked groups, else the current
    /// one, as a project).
    pub action: String,
    /// The `.prj` file.
    pub path: McpPath,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct NxxasSpectrumArg {
    /// Its group, one of those to export.
    pub group: GroupRef,
    /// true: the group's reference foil, not its μ(E).
    pub foil: Option<bool>,
    /// Symbol of the absorbing element, as "Fe".
    pub element: Option<String>,
    /// "K", "L1", "L2", "L3", "M1" … "P5".
    pub edge: Option<String>,
    /// Name of the sample.
    pub sample: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct NxxasArgs {
    /// The `.nxs` file to write. Without it nothing is written, and the answer
    /// is what the window shows.
    pub path: Option<McpPath>,
    /// What to put in place of what the window shows of these spectra; what is
    /// left out of one stays.
    pub spectra: Option<Vec<NxxasSpectrumArg>>,
    /// "measured", "calculated" or "reconstructed": all the spectra whose file
    /// does not tell.
    pub provenance: Option<String>,
    /// true: the guesses that are left are right, and the file is to say that
    /// the user told them.
    pub accept_guesses: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct ProjectArgs {
    /// "save" (write the session to the file, in place of what is there),
    /// "open" (put the file's session in place of the one there is), "add"
    /// (add the file's groups, and nothing else of it, to those there are),
    /// "list_recovery" (name the unsaved work of programs that were stopped) or
    /// "delete_recovery" (delete one of those).
    pub action: String,
    /// The `.h5` file. "save" without it writes the file the session was opened
    /// from or last saved to, unless another program has changed that since.
    pub path: Option<McpPath>,
    /// "open", in place of `path`, and "delete_recovery": which of the recovered
    /// work, by the name at the start of its line in "list_recovery".
    pub recovery: Option<String>,
    /// Only "open": true to lose the work of the session that is in no file.
    /// Without it such a session refuses to be replaced, and says what it has.
    pub drop_unsaved: Option<bool>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct FeffitFileArgs {
    /// Paths or Fit step file button: "save_result" (write the fit report to `path`),
    /// "load_result" (show a saved text file in the pop-up viewer) or
    /// "load_inp" (import a UWXAFS feffit.inp: FT windows, fit mode, variables
    /// and its paths, resolved next to the file, else in the last FEFF run's
    /// folder or another run's in the Atoms folder; the reply names the folder
    /// taken when files of the same names differ).
    pub action: String,
    /// The file.
    pub path: McpPath,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct PathLocalArg {
    /// Use this parameter in the fit (the row's checkbox).
    pub enabled: Option<bool>,
    /// "guess" (refined), "set" (held fixed) or "expr".
    pub kind: Option<String>,
    /// Starting / fixed value.
    pub value: Option<Given<f64>>,
    /// Expression over the other variables (kind "expr").
    pub expr: Option<String>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
pub struct SetPathArgs {
    /// Path-list index (0-based, in add order).
    pub index: Given<usize>,
    /// "Init" first: reset the path's parameters to the starter wiring.
    pub init: Option<bool>,
    /// Include the path in the fit (its checkbox).
    pub enabled: Option<bool>,
    /// Select the row, so its parameter block shows on the Paths step.
    pub select: Option<bool>,
    /// Per-path parameter N (coordination factor; amplitude is amp·N).
    pub n: Option<PathLocalArg>,
    /// Per-path σ² (Å²).
    pub sigma2: Option<PathLocalArg>,
    /// Per-path third cumulant.
    pub third: Option<PathLocalArg>,
    /// Per-path fourth cumulant.
    pub fourth: Option<PathLocalArg>,
    /// Shared wiring: degeneracy expression.
    pub degen: Option<String>,
    /// Shared wiring: E₀ shift expression (default "del_e0").
    pub e0: Option<String>,
    /// Shared wiring: Ei expression.
    pub ei: Option<String>,
    /// Shared wiring: Δr expression (default "alpha*reff").
    pub deltar: Option<String>,
    /// Per-path amplitude override expression; "" removes it (back to amp·N).
    pub s02: Option<String>,
}

/// The per-connection MCP handler: forwards each tool call to the egui thread
/// and awaits the oneshot. Cheap to clone (a channel sender + an egui context).
#[derive(Clone)]
pub struct XafsMcp {
    tx: mpsc::Sender<McpRequest>,
    egui_ctx: egui::Context,
}

impl XafsMcp {
    /// Send a request to the egui thread and wake its event loop — without the
    /// repaint an idle app would not poll the channel until the next input.
    fn send(&self, req: McpRequest) -> Result<(), ErrorData> {
        self.tx.send(req).map_err(|_| closing())?;
        self.egui_ctx.request_repaint();
        Ok(())
    }

    /// Round-trip a text-outcome request: app `Ok`/`Err` becomes a tool
    /// success/error result; a dropped reply (app closed) is a protocol error.
    async fn roundtrip(
        &self,
        build: impl FnOnce(TextReply) -> McpRequest,
    ) -> Result<CallToolResult, ErrorData> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.send(build(tx))?;
        match rx.await {
            Ok(Ok(msg)) => Ok(CallToolResult::success(vec![ContentBlock::text(msg)])),
            Ok(Err(e)) => Ok(CallToolResult::error(vec![ContentBlock::text(e)])),
            Err(_) => Err(closing()),
        }
    }
}

/// What a request nobody answers is told: the app answers every one but those
/// that come once it is to end.
fn closing() -> ErrorData {
    ErrorData::internal_error("the program is closing", None)
}

#[tool_router(vis = "pub(crate)")]
impl XafsMcp {
    #[tool(
        description = "Load XAS data (beamline column files or .xmu): columns are auto-detected, μ(E) is built and each file becomes a group with an E0 and edge step of its own, whatever is set for another. `path` loads one file (it becomes current); `paths` loads a batch with the first file's column mapping. Names each file skipped or failed, and what of a file was not read."
    )]
    async fn load_data(
        &self,
        Parameters(a): Parameters<LoadDataArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let paths: Vec<std::path::PathBuf> = match (a.path, a.paths) {
            (Some(p), None) => vec![p.to_path_buf()],
            (None, Some(v)) if !v.is_empty() => v.iter().map(|p| p.to_path_buf()).collect(),
            _ => {
                return Err(ErrorData::invalid_params(
                    "give exactly one of `path` (one file) or `paths` (a non-empty batch)",
                    None,
                ));
            }
        };
        self.roundtrip(|reply| McpRequest::LoadData { paths, reply })
            .await
    }

    #[tool(
        description = "Add a Feff path file (feffNNNN.dat) to the Feffit model, optionally overriding its parameter wiring with expressions over the global parameters (see set_params). Returns its index in the path list, which set_path and remove_paths take, and its number, which ends its variables' names (sig2) and which the list, the errors and the reports show."
    )]
    async fn add_path(
        &self,
        Parameters(a): Parameters<AddPathArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::AddPath {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Check groups for Run by index (see get_results): run_autobk and run_fit then target exactly these groups, and the first becomes the current group. An empty list clears the checks."
    )]
    async fn select_groups(
        &self,
        Parameters(a): Parameters<SelectGroupsArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::SelectGroups {
            indices: a.indices,
            reply,
        })
        .await
    }

    #[tool(
        description = "Remove loaded groups by index (as shown by get_results). Remaining groups' indices shift down, exactly as in the Data window."
    )]
    async fn remove_groups(
        &self,
        Parameters(a): Parameters<RemoveGroupsArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::RemoveGroups {
            indices: a.indices,
            reply,
        })
        .await
    }

    #[tool(
        description = "Remove Feff paths from the Feffit model by path-list index (0-based, in add order)."
    )]
    async fn remove_paths(
        &self,
        Parameters(a): Parameters<RemovePathsArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::RemovePaths {
            indices: a.indices,
            reply,
        })
        .await
    }

    #[tool(
        description = "Switch the reduction graph's type (XMU + BKG, *K.CHI, *R.CHI, *Q.CHI, derivatives, Normalize), toggle the all-groups overlay, and/or `show_range` (the draggable k/R FT-window band) — what screenshot shows while a step from Folders to FT is in front (set_tab)."
    )]
    async fn set_graph(
        &self,
        Parameters(a): Parameters<SetGraphArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::SetGraph { args: a, reply })
            .await
    }

    #[tool(
        description = "Zoom the main graph: set explicit x and/or y display limits, or reset:true to refit the view to the data. Reports the resulting limits. A step with the main graph, every one but Atoms and Feff, must be in front (set_tab)."
    )]
    async fn set_zoom(
        &self,
        Parameters(a): Parameters<SetZoomArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::SetZoom { args: a, reply })
            .await
    }

    #[tool(
        description = "Automatic glitch removal on the checked groups (or the current one): points deviating from a rolling median by nsig robust σ. Dry run by default (reports per-group candidates); apply=true removes them — run_autobk afterwards to recompute χ."
    )]
    async fn deglitch(
        &self,
        Parameters(a): Parameters<DeglitchArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Deglitch {
            nsig: a.nsig,
            apply: a.apply.unwrap_or(false),
            reply,
        })
        .await
    }

    #[tool(
        description = "Put a step of the main window in front (Folders, Data, Normalize, Background, FT, Atoms, Feff, Paths, Fit), or open the drawer under the graph (Result, Report) — what screenshot then shows. The names of the tabs before the steps, Autobk and Feffit, are taken for Background and Fit."
    )]
    async fn set_tab(
        &self,
        Parameters(a): Parameters<SetTabArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::SetTab { tab: a.tab, reply })
            .await
    }

    #[tool(
        description = "Set AUTOBK / normalization / FT parameters and/or the Feffit fit configuration (global parameters, fit window, fit space, fit mode). Only the given fields change."
    )]
    async fn set_params(
        &self,
        Parameters(a): Parameters<SetParamsArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::SetParams {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Run AUTOBK background removal + Fourier transforms on the current group (or every checked group) with the current parameters, writing the χ output files unless the `saving` of folders is \"project\". A group of χ(k) alone gets the Fourier transforms only."
    )]
    async fn run_autobk(&self) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::RunAutobk { reply })
            .await
    }

    #[tool(
        description = "Run a Feffit fit against the χ(k) of each checked group (or the current one, with none checked) and return each group's fit report. Requires χ(k) (run_autobk first) and, for mode \"fit\"/\"nofit\" (left out, the Fit step's), at least one loaded Feff path; mode \"only_ft\" transforms without a model."
    )]
    async fn run_fit(
        &self,
        Parameters(a): Parameters<RunFitArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::RunFit {
            mode: a.mode,
            reply,
        })
        .await
    }

    #[tool(
        description = "Report the session state: loaded groups (points, E₀, χ availability), the current group, and the last Feffit result (statistics, variables, path parameters)."
    )]
    async fn get_results(&self) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::GetResults { reply })
            .await
    }

    #[tool(
        description = "Build and show the In-situ map (scan-series image, the BL10C IMAGE view): channel \"rdf\" (|χ(R)| rows) or \"xanes\" (normalized μ(E) on a common grid) from the loaded groups, or open a BL10C series .dat via `file`. `reference` (1-based) subtracts that scan (the Sub map); `save` writes the displayed map as an OriginPro-ready tab-separated matrix. Without channel and file a call acts on the map shown. Returns the map's size and value range and each scan not measured over all of it, also with the error of a failed save; and, as the saved file does, each group of the map changed or removed since it was built."
    )]
    async fn insitu_map(
        &self,
        Parameters(a): Parameters<InsituMapArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::InsituMap {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Make a pointer gesture on a graph without the mouse — zoom in / out, box zoom, pan (drag), zoom back / reset, a click on the data (pins the nearest-point readout), an FT-window band drag, or a legend click — on the main plot or a pop-up window's plot, through the same code the mouse runs; reports the view (axis limits, pinned pick, band). `action` \"view\" only reports. A graph that is not on screen is refused: open_window or set_tab first."
    )]
    async fn graph(
        &self,
        Parameters(a): Parameters<GraphArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Graph {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Open a pop-up window by name (the Tools menu / top-bar / Log / Data windows), or raise it when it is already open. The names are listed under `name`."
    )]
    async fn open_window(
        &self,
        Parameters(a): Parameters<WindowArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::OpenWindow {
            name: a.name,
            reply,
        })
        .await
    }

    #[tool(description = "Close a pop-up window by name (same names as open_window).")]
    async fn close_window(
        &self,
        Parameters(a): Parameters<WindowArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::CloseWindow {
            name: a.name,
            reply,
        })
        .await
    }

    #[tool(
        description = "Switch the UI theme (Settings › Toggle dark / light): dark = true or false. Every plot canvas follows."
    )]
    async fn set_theme(
        &self,
        Parameters(a): Parameters<SetThemeArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::SetTheme {
            dark: a.dark,
            reply,
        })
        .await
    }

    #[tool(
        description = "Drive the Plot Data window (opens it): `action` add_groups / clear / clear_fit / send_fit, `graph_item` by combo label (k.chi, r.chi, norm, …), and the display controls view (2D, 3D lines, 3D surface), show_fit, swap_bg, kweight, stack, same_height. Only the given fields change. Returns what is displayed and in which view, why a sent fit is not drawn, what of a loaded file was not read, the energies a group's derivative has gaps at, and each curve same_height leaves as it is."
    )]
    async fn plot_data(
        &self,
        Parameters(a): Parameters<PlotDataArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::PlotData {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Select the fit graph: space k / r / q / kq and, for r / q, the component re / im / mag / pha; toggle `show_all_fits` (the fits of every group of the last Run) and/or `show_range` (the draggable fit-range band). What is left out stays as it is. The graph is on screen while the Paths or the Fit step is in front (set_tab); send_fit uses this space, not the component."
    )]
    async fn feffit_graph(
        &self,
        Parameters(a): Parameters<FeffitGraphArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::FeffitGraph { args: a, reply })
            .await
    }

    #[tool(
        description = "Drive the XANES tools window (opens it): pick the spectrum / array / region, the arctangent-subtraction settings, and press a cursor button (peak, valley, half_step, half_max, x_at_y, clear). Returns the cursor table and the arctangent centroid."
    )]
    async fn xanes(
        &self,
        Parameters(a): Parameters<XanesArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Xanes {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Drive the MBACK / NEXAFS normalization window (opens it): pick the spectrum, element Z and edge, and run MBACK. Returns the MBACK and polynomial edge steps, and the spectrum's name if it changed or was removed since the run."
    )]
    async fn mback(
        &self,
        Parameters(a): Parameters<MbackArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Mback { args: a, reply })
            .await
    }

    #[tool(
        description = "Drive the LCF window (opens it): pick the target, the standards, the array, the E range and whether weights stay between 0 and 1, and run the linear-combination fit, or with series fit each checked group in turn with the same standards (Athena's LCF sequence). Returns the weights with their uncertainties, their sum, the R-factor and reduced χ², or the series as tab-separated columns (index the group's index as shown by get_results, row its x on the graph), also with the error of a failed save; the E range used when a spectrum ends inside the one asked for; and, as the saved file does, each group changed or removed since the run."
    )]
    async fn lcf(&self, Parameters(a): Parameters<LcfArgs>) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Lcf {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Drive the Merge window (opens it): pick the groups, the space (mu, norm, chi), the weight and the standard, and merge them, as Athena does, into a new group on the standard's grid with the spread of the scans. When the standard has a reference foil, a merge of mu or norm carries the foils of the scans that have one, merged the same way, so it can be aligned by reference; a merge of chi has none. Returns the new group's label, the scans used or left out, the points left out because a scan has no number there, the scans merged without their foil, and the foils whose E0 is set outside their data, with the E0 used."
    )]
    async fn merge(
        &self,
        Parameters(a): Parameters<MergeArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Merge { args: a, reply })
            .await
    }

    #[tool(
        description = "Drive the Align / Calibrate window (opens it). mode \"align\": fit each data group's shift onto the standard by the derivatives of their μ(E) or of their reference foils (compare \"reference\"), as Athena does, and shift the groups (apply = false only reports). mode \"calibrate\": move the energy `from` on a group's edge, or on its foil's (compare \"reference\"), to `to` (picking the group sets them to that edge and its tabulated energy); `to` becomes the E0 of what is calibrated, and by the foil the group keeps its own. Returns the shifts, those of align with their uncertainty, scale and, when the data end inside the range asked for, the range used; align names each group it could not align or shift, and answers an error only when it could none."
    )]
    async fn align(
        &self,
        Parameters(a): Parameters<AlignArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Align {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Drive the Difference / Log-ratio window (opens it). mode \"difference\": data − m × standard in one form of μ(E) and the area under it (make_group adds it as a group). mode \"log_ratio\": fit the cumulant differences ΔR, Δσ², ΔC3, ΔC4 of one shell from both groups' χ(q), back-transformed with the standard's settings. Returns the area, with the range used when the data do not cover the standard's, or the cumulant differences."
    )]
    async fn difference(
        &self,
        Parameters(a): Parameters<DifferenceArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Difference {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Drive the Self-absorption window (opens it): correct a fluorescence group for self-absorption with Athena's Fluo (flattened μ(E)), Booth, Tröger or Atoms (χ(k)) algorithm, for the sample's formula, absorber, edge, angles and (Booth) density and thickness. Returns what the correction found; make_group adds the corrected spectrum as a group."
    )]
    async fn self_absorption(
        &self,
        Parameters(a): Parameters<SelfAbsArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::SelfAbs {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Drive the Rebin window (opens it): rebin a group's μ(E) onto Athena's three-region grid (pre-edge steps in eV up to E0 + emin, XANES steps up to E0 + emax, even k steps above), each point first smoothed over 3, as Athena does for quick or fly scans. Reports the point counts; make_group adds the rebinned groups (\"<label> rebinned\"), computed with each source's settings and E0 found again, and names each it could not make."
    )]
    async fn rebin(
        &self,
        Parameters(a): Parameters<RebinArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Rebin {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Drive the Group values window (opens it): Athena's tables of each group's E0, edge step, energy shift with the uncertainty of the alignment that set it, and white-line position (the first maximum of μ(E) above E0, refined on the flattened μ(E)), over the checked or all groups, with their average and standard deviation; the graph plots one of them against the groups' order. Returns the table as tab-separated columns (index the group's index as shown by get_results, row its x on the graph), also with the error of a failed save; save writes it."
    )]
    async fn group_values(
        &self,
        Parameters(a): Parameters<GroupValuesArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::GroupValues {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Drive the Peak fit window (opens it): fit a normalized group's flattened (or normalized) μ(E) over E0 + emin … E0 + emax with a sum of steps and peaks, each height · shape(E; center, width[, extra]), as Athena does with larch (lmfit's lineshapes, weighted by the group's stddev when it has one), but each width and extra kept to the range its lineshape is a curve in. Returns the report: R-factor, chi-square, reduced chi-square, and each lineshape's values with their errors (\"fixed\" where held); a peak's area is its height. groups fits each in turn from the last fit and returns a table; fit false only sums; save writes the fit to a file, and one that fails answers an error with the report."
    )]
    async fn peak_fit(
        &self,
        Parameters(a): Parameters<PeakFitArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::PeakFit {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Drive the Data watcher (opens it), Athena's watch of a folder while a series is measured: a scan file matching the pattern is imported with the columns chosen in Open data (one scan of the series must be opened there first) once a newer matching file has appeared and it has not changed since the last check; a file there at the start is a scan once it changes; stop imports the scans still under way too. Each import is reduced as Open data does, and with align each scan is aligned to the standard. A scan is imported after the reply that names it complete: status tells how many wait, and names each one since the start that was skipped or failed, read in part, not aligned, aligned over less than the range asked for, or given a background beyond its χ(k) standard, with the reason."
    )]
    async fn watcher(
        &self,
        Parameters(a): Parameters<WatcherArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Watcher {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Change the data type of groups with μ(E), as Athena does (opens the Data type window): \"mu\" is normalized and has its background removed, \"xanes\" is normalized only, \"norm\" is normalized already (its normalization is μ(E) itself, edge step 1). Each group is computed again as its new type with its own settings; one that fails to compute keeps its old type."
    )]
    async fn data_type(
        &self,
        Parameters(a): Parameters<DataTypeArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::DataType { args: a, reply })
            .await
    }

    #[tool(
        description = "Set the E0 of groups with μ(E) as Athena does (opens the Set E0 window): \"default\" is larch's find_e0, \"tabulated\" the absorber's edge energy, \"fraction\" where μ(E) less the pre-edge line reaches `fraction` of the edge step, \"zero_crossing\" the zero of d²μ/dE² nearest the group's E0, \"white_line\" the white line's peak. Each group is computed again with its new E0 and its own settings; one whose E0 cannot be set keeps its own."
    )]
    async fn set_e0(
        &self,
        Parameters(a): Parameters<SetE0Args>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::SetE0 { args: a, reply })
            .await
    }

    #[tool(
        description = "Drive the PCA window (opens it): pick the training set, the array and the E range, then action \"train\" (returns the suggested component count and the scree table) or \"fit\" (reconstruct `unknown` with `ncomps` components). Both name the E range used when a spectrum ends inside the one asked for, and each group changed or removed since the run; after a change of the training set train again before ncomps or fit."
    )]
    async fn pca(&self, Parameters(a): Parameters<PcaArgs>) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Pca {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Set the wavelet window's parameters (k-weight, R range, R samples, Morlet σ) and press Compute on the current group's χ(k); opens the window with the |W(k,R)| map."
    )]
    async fn wavelet(
        &self,
        Parameters(a): Parameters<WaveletArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Wavelet { args: a, reply })
            .await
    }

    #[tool(
        description = "Press an Edit μ(E) button on the current group: find / remove_auto (automatic glitches at `nsig` σ), remove_point (`energy`, or the graph's pinned pick when omitted), remove_range (`side`, `e1`, `e2`), trim (`lo`, `hi`), smooth (`sigma`, `form`), or undo. Each edit re-reduces the current group as a live preview (E₀ and k-point count in the reply), which writes no file in any saving mode."
    )]
    async fn edit_mu(
        &self,
        Parameters(a): Parameters<EditMuArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::EditMu {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Set the Atoms step's cell (lattice, edge, space group, cluster size, absorber, sites — only the given fields change) and press Build feff.inp; the Feff step then holds the input. Returns the build status."
    )]
    async fn build_feff_inp(
        &self,
        Parameters(a): Parameters<AtomsArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::BuildFeffInp {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "Press Run FEFF on the Feff step's feff.inp with `backend` (left out, the one the step shows) and wait for it; returns the work folder and the feffNNNN.dat files written."
    )]
    async fn run_feff(
        &self,
        Parameters(a): Parameters<RunFeffArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::RunFeff {
            backend: a.backend,
            reply,
        })
        .await
    }

    #[tool(
        description = "Capture a window as a PNG image: the XAFSView main window, or with `window` an open pop-up (an open_window name)."
    )]
    async fn screenshot(
        &self,
        Parameters(a): Parameters<ScreenshotArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.send(McpRequest::Screenshot {
            window: a.window,
            reply: tx,
        })?;
        match rx.await {
            Ok(Ok(png)) => {
                use base64::Engine as _;
                let b64 = base64::engine::general_purpose::STANDARD.encode(png);
                Ok(CallToolResult::success(vec![ContentBlock::image(
                    b64,
                    "image/png",
                )]))
            }
            Ok(Err(e)) => Ok(CallToolResult::error(vec![ContentBlock::text(e)])),
            Err(_) => Err(closing()),
        }
    }

    #[tool(
        description = "The Folders step: set the project Sub base folder (creates and points the Data / Autobk / Feffit / Atoms / Results folders) and/or override any single folder, choose whether the runs write text files (`saving`), and write those of all groups there are; returns the six paths and the saving mode."
    )]
    async fn folders(
        &self,
        Parameters(a): Parameters<FoldersArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Folders {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "The Data window: switch the current group, check All / None for Run, move the current group up / down, Clear all; returns the group list with its checks and the current marker."
    )]
    async fn data(&self, Parameters(a): Parameters<DataArgs>) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Data { args: a, reply })
            .await
    }

    #[tool(
        description = "The Open data window: browse a folder, stage / unstage raw scan files, set the reading format (mode, columns, energy unit, header lines, numbering, clamping) on the first staged file, and press Autobk Start; returns the browser and reading-format state, or with start the job's summary, each file skipped or failed, and what of a file was not read."
    )]
    async fn open_data(
        &self,
        Parameters(a): Parameters<OpenDataArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::OpenData {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "The Log window's messages (INFO / ERROR, oldest first), optionally only the newest N, optionally after Clear."
    )]
    async fn log(&self, Parameters(a): Parameters<LogArgs>) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Log { args: a, reply })
            .await
    }

    #[tool(
        description = "The Periodic table window: click an element (symbol or Z) and read its atom data — molar mass, density, absorption edges, strong emission lines."
    )]
    async fn periodic_table(
        &self,
        Parameters(a): Parameters<PeriodicTableArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::PeriodicTable {
            element: a.element,
            reply,
        })
        .await
    }

    #[tool(
        description = "The Ion chamber window: set the gas mix and parameters, press Compute fluxes, and read the incident / transmitted / photo / incoherent / coherent fluxes."
    )]
    async fn ion_chamber(
        &self,
        Parameters(a): Parameters<IonChamberArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::IonChamber {
            args: Box::new(a),
            reply,
        })
        .await
    }

    #[tool(
        description = "The Powder weight window: set formula / energy / area / target absorbance, press Compute weight, and read μ/ρ, the sample mass and the areal density."
    )]
    async fn powder(
        &self,
        Parameters(a): Parameters<PowderArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Powder { args: a, reply })
            .await
    }

    #[tool(
        description = "The k ↔ E conversion window: set E₀ / E / k and read both conversions (E − E₀ = KTOE·k²)."
    )]
    async fn ke_convert(
        &self,
        Parameters(a): Parameters<KeConvertArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::KeConvert { args: a, reply })
            .await
    }

    #[tool(
        description = "The Extract XAS measured time window: give the file series (replaces the table), Clear, and/or Save as a single file; returns the start / finish table in hours from the first scan, also with the error of a failed save."
    )]
    async fn time_resolved(
        &self,
        Parameters(a): Parameters<TimeResolvedArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::TimeResolved { args: a, reply })
            .await
    }

    #[tool(
        description = "The Plot Sites window (3-D feff.inp cluster): reset view / viewpoint, point size, shell selection, View Path overlay and path index; returns the cluster summary (atoms, potentials, shells, paths)."
    )]
    async fn plot_sites(
        &self,
        Parameters(a): Parameters<PlotSitesArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::PlotSites { args: a, reply })
            .await
    }

    #[tool(
        description = "The Feffit — Batch window: Show all fits, the Save-items selection and path range, then Run all (fits every checked group with the Fit step's config; returns when done), Clear results, Save χ data+fit or Save items; returns the results table."
    )]
    async fn feffit_batch(
        &self,
        Parameters(a): Parameters<FeffitBatchArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::FeffitBatch { args: a, reply })
            .await
    }

    #[tool(description = "The About window's text: program name, version and description.")]
    async fn about(&self) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::About { reply }).await
    }

    #[tool(
        description = "The Background step's Theory standard: load a FEFF chi.dat as the χ(k) standard that constrains the AUTOBK background, or clear it; returns the loaded standard and what of the file was not read. The calls that run AUTOBK name each group whose background goes beyond the standard's k."
    )]
    async fn theory(
        &self,
        Parameters(a): Parameters<TheoryArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Theory { args: a, reply })
            .await
    }

    #[tool(
        description = "File menu's Athena project: open a .prj (each record becomes a group computed as Athena does for its kind, with the settings its record holds, so it shows as it did in Athena) or save the checked groups (else the current one) as a .prj, each with the settings it was reduced with, else its record's; returns the summary, for a save with what else the session holds that is not in the file (groups not checked, fits, paths, results of the windows), the notes on what was not carried over as written or what Athena cannot compute as it was, and each opened group whose background goes beyond its χ(k) standard. A record that cannot be computed is opened too, and the answer is then an error that names it."
    )]
    async fn athena(
        &self,
        Parameters(a): Parameters<AthenaProjectArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Athena { args: a, reply })
            .await
    }

    #[tool(
        description = "File menu's Export as NXxas: write the spectra of the checked groups (else the current one), each μ(E) with its reference foil, to a NeXus file (.nxs) for other programs. NeXus wants the element, the edge, the name of the sample and the provenance of each: they are filled in where the file of the group tells them, else guessed from the edge energy and the label, and a guess is written as one unless accept_guesses is true. Provenance is never guessed. A group without one of them, one without μ(E) and a difference spectrum are not exported. Without path the call fills in the window and writes nothing. Returns what was written and which groups were not and why, then a line for each spectrum with what is told of it and which of that is a guess. χ(k), fits and settings are not in the file; a project file has them."
    )]
    async fn nxxas(
        &self,
        Parameters(a): Parameters<NxxasArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Nxxas { args: a, reply })
            .await
    }

    #[tool(
        description = "File menu's project file (.h5), a session to go on with later: save writes the session as it is at the call, open puts the one of a file in place of the session, of which nothing is kept but the folders. A session with work that is in no file refuses that unless drop_unsaved is true, and always where no file can hold all of it; add puts the groups of a file, and nothing else of it, beside those there are. Unsaved work is kept for a program that is stopped: list_recovery names what others left, each to be opened, by recovery in place of path, or deleted. In the file: every group with its spectra, the settings it was reduced with and its results; the paths, the variables and the fit settings with their fits, and the batch's; the Atoms and Feff steps and feff.inp; the LCF, PCA, peak fit, MBACK, Watcher and Plot Data windows; the wavelet settings and the in-situ map. Not in it: the wavelet map, the settings of the other steps and windows that no group was made with, what the graphs show, and the folders. Answers once the file is written or read, with the number of groups, what could not be stored (the answer is then an error that names it) and what the opened groups say of themselves; an open waits for the saves asked for before it, and one asked for later takes its place."
    )]
    async fn project(
        &self,
        Parameters(a): Parameters<ProjectArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::Project { args: a, reply })
            .await
    }

    #[tool(
        description = "The Background step's Multiple AUTOBK: normalize → AUTOBK → FT every loaded group with the current reduction parameters (a group of χ(k) alone gets the FT only), writing each group's χ files unless the `saving` of folders is \"project\"; returns the summary when the job finishes."
    )]
    async fn run_multi_autobk(&self) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::RunMultiAutobk { reply })
            .await
    }

    #[tool(
        description = "The Paths and Fit steps' file buttons with an explicit path: Save result (the fit report), Load result (a text file into the pop-up viewer) or Load inp (import a UWXAFS feffit.inp)."
    )]
    async fn feffit_file(
        &self,
        Parameters(a): Parameters<FeffitFileArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::FeffitFile { args: a, reply })
            .await
    }

    #[tool(
        description = "Edit one Feffit path's row: its include-in-fit checkbox, selection, Init, the per-path parameters N / σ² / third / fourth (enabled, guess / set / expr, value, expression), the shared wiring (degen, e0, ei, deltar) and the s02 override; returns the path's state."
    )]
    async fn set_path(
        &self,
        Parameters(a): Parameters<SetPathArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.roundtrip(|reply| McpRequest::SetPath {
            args: Box::new(a),
            reply,
        })
        .await
    }
}

#[tool_handler(
    name = "xafsview",
    instructions = "Remote control of a running XAFSView (XAFS data reduction + FEFF fitting GUI). Typical flow: load_data → set_params → run_autobk → run_fit → get_results; screenshot captures the main window or, with `window`, an open pop-up. The runs (load_data, open_data, watcher, run_autobk, run_multi_autobk, run_fit) write their text files into the folders only where the `saving` of folders is \"text\" or \"both\"; the session is kept by project. The other tools drive the pop-up windows and the steps without the mouse (a window's tool goes by the window's open_window name); graph makes the mouse gestures on a plot (zoom, box zoom, pan, click, band drag, legend click). A window's setting left out of a call keeps the window's, and a default named on one is what a new window has; an argument that says what leaving it out does does that. A call refused for one of its arguments, or for what its action needs first (a group, a fit, a free job slot), changes nothing; an action that runs and fails keeps the settings the call made and says why."
)]
impl ServerHandler for XafsMcp {}

/// The running server: the listener thread plus its shutdown token. Dropping
/// (or [`stop`](Self::stop)) cancels the sessions and joins the thread.
pub struct McpServer {
    /// The bound port (useful when the requested port was 0).
    pub port: u16,
    cancel: CancellationToken,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl McpServer {
    pub fn stop(&mut self) {
        self.cancel.cancel();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Bind `127.0.0.1:port` and serve MCP on a background thread. Returns the
/// server handle and the request receiver the egui thread must poll (see
/// `XafsViewApp::poll_mcp`). The bind happens here, synchronously, so a port
/// conflict surfaces as the `Err` instead of a dead thread.
pub fn start(
    port: u16,
    egui_ctx: egui::Context,
) -> std::io::Result<(McpServer, mpsc::Receiver<McpRequest>)> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", port))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let (tx, rx) = mpsc::channel();
    let cancel = CancellationToken::new();
    let cancel_serve = cancel.clone();
    let thread = std::thread::Builder::new()
        .name("mcp-server".into())
        .spawn(move || {
            // Two workers: one can be parked in a long poll (the SSE stream)
            // while the other keeps accepting connections.
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tokio runtime for the MCP server");
            rt.block_on(serve(listener, tx, egui_ctx, cancel_serve));
            // Dropping `rt` here aborts the in-flight connection tasks.
        })?;
    Ok((
        McpServer {
            port,
            cancel,
            thread: Some(thread),
        },
        rx,
    ))
}

/// Sessions that outlive a pause. rmcp reaps a session after five idle
/// minutes by default — a safety net for proxied servers whose connections
/// drop silently — which here cut off any client that waited longer between
/// two calls, or on one long job, with "Session service terminated" / 404
/// until it re-initialised. A desktop app talks to a handful of local
/// clients: its sessions live until the client closes them or the app exits.
fn session_manager() -> LocalSessionManager {
    let mut manager = LocalSessionManager::default();
    manager.session_config.keep_alive = None;
    manager
}

/// Accept loop: each connection gets rmcp's streamable-HTTP handler via
/// hyper/http1 (SSE streaming needs nothing more). Ends on cancellation, which
/// also terminates the MCP sessions (the config carries the same token).
async fn serve(
    listener: std::net::TcpListener,
    tx: mpsc::Sender<McpRequest>,
    egui_ctx: egui::Context,
    cancel: CancellationToken,
) {
    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
        return;
    };
    let service = StreamableHttpService::new(
        move || {
            Ok(XafsMcp {
                tx: tx.clone(),
                egui_ctx: egui_ctx.clone(),
            })
        },
        Arc::new(session_manager()),
        StreamableHttpServerConfig::default().with_cancellation_token(cancel.clone()),
    );
    loop {
        let stream = tokio::select! {
            _ = cancel.cancelled() => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => stream,
                Err(_) => continue,
            },
        };
        let service = service.clone();
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req| {
                let service = service.clone();
                async move { Ok::<_, std::convert::Infallible>(service.handle(req).await) }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                .await;
        });
    }
}

/// A path an MCP argument names, in the platform's own spelling from the
/// moment it is read. Clients hand over paths as they hold them — on Windows
/// typically with forward slashes (`C:/data/x.dat`) — and that spelling would
/// otherwise travel into the session verbatim: the Folders step showed such a
/// Data folder with slashes. The trimmed string's parsed components are joined
/// again with the native separator (`.` components dropped); on Unix this is
/// the identity. An empty string is the empty path.
#[derive(Clone, Debug, PartialEq, Eq, schemars::JsonSchema)]
#[schemars(transparent)]
pub struct McpPath(std::path::PathBuf);

impl McpPath {
    /// An error where no file can be saved.
    pub fn check_save(&self) -> Result<(), String> {
        crate::outputs::check_named(self).map_err(|e| format!("save {e}"))
    }
}

impl From<&str> for McpPath {
    fn from(s: &str) -> Self {
        Self(std::path::Path::new(s.trim()).components().collect())
    }
}

impl From<String> for McpPath {
    fn from(s: String) -> Self {
        Self::from(s.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for McpPath {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d).map(Self::from)
    }
}

impl AsRef<std::path::Path> for McpPath {
    fn as_ref(&self) -> &std::path::Path {
        &self.0
    }
}

impl std::ops::Deref for McpPath {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

/// Encode an egui screenshot as PNG. The capture is opaque (alpha 255), so the
/// premultiplied-sRGBA pixel bytes are valid straight RGBA.
pub fn encode_png(img: &egui::ColorImage) -> Result<Vec<u8>, String> {
    let [w, h] = img.resolution();
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(|e| e.to_string())?;
    writer
        .write_image_data(img.as_raw())
        .map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok(out)
}

/// A client in the test's own process: it lists the tools and calls them by
/// name with JSON arguments, through the router one over HTTP reaches.
#[cfg(test)]
pub struct TestClient {
    service: rmcp::service::RunningService<rmcp::RoleServer, XafsMcp>,
    requests: mpsc::Receiver<McpRequest>,
    runtime: tokio::runtime::Runtime,
}

#[cfg(test)]
impl TestClient {
    pub fn new(egui_ctx: egui::Context) -> Self {
        let (tx, requests) = mpsc::channel();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_time()
            .build()
            .unwrap();
        let _in = runtime.enter();
        let (transport, _) = tokio::io::duplex(64);
        let service = rmcp::service::serve_directly(XafsMcp { tx, egui_ctx }, transport, None);
        drop(_in);
        Self {
            service,
            requests,
            runtime,
        }
    }

    pub fn tools() -> Vec<rmcp::model::Tool> {
        XafsMcp::tool_router().list_all()
    }

    /// The tool's answer, `Err` for a refusal. `app` is handed the request the
    /// call makes, then `None` as often as the answer is still to come.
    pub fn call(
        &self,
        tool: &str,
        args: &serde_json::Value,
        mut app: impl FnMut(Option<McpRequest>),
    ) -> Result<String, String> {
        let _in = self.runtime.enter();
        let params = rmcp::model::CallToolRequestParams::new(tool.to_owned())
            .with_arguments(args.as_object().unwrap().clone());
        let context = rmcp::service::RequestContext::new(
            rmcp::model::RequestId::Number(0),
            self.service.peer().clone(),
        );
        let mut call = std::pin::pin!(self.service.service().call_tool(params, context));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(r) = call.as_mut().poll(&mut cx) {
                let Ok(rmcp::model::CallToolResponse::Complete(r)) = r else {
                    return Err(format!("{:?}", r.map(drop)));
                };
                let text = r.content.iter().filter_map(|c| c.as_text());
                let text = text.map(|t| t.text.as_str()).collect::<String>();
                return if r.is_error == Some(true) {
                    Err(text)
                } else {
                    Ok(text)
                };
            }
            app(self.requests.try_recv().ok());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{McpPath, schemars};
    use std::path::PathBuf;

    #[test]
    fn a_path_is_respelled_as_it_is_read() {
        let read = |s: &str| -> PathBuf {
            serde_json::from_value::<McpPath>(serde_json::json!(s))
                .unwrap()
                .to_path_buf()
        };
        // Compare spellings, not `Path` equality (which is component-wise and
        // would call `C:/x` and `C:\x` equal).
        let (win, unix) = (read("C:/data/./x.dat"), read(" /d/./x.dat "));
        if cfg!(windows) {
            // The forward slashes an MCP client sends come out native.
            assert_eq!(win.as_os_str(), r"C:\data\x.dat");
            assert_eq!(unix.as_os_str(), r"\d\x.dat");
        } else {
            // Nothing to respell; the `.` component and the spaces still go.
            assert_eq!(unix.as_os_str(), "/d/x.dat");
            assert_eq!(read("rel/x.dat"), PathBuf::from("rel/x.dat"));
        }
        assert!(read(" ").as_os_str().is_empty());
        // To a client it is a string.
        let schema = serde_json::to_value(schemars::schema_for!(McpPath)).unwrap();
        assert_eq!(schema["type"], "string");
    }

    /// Every argument that has an edge chosen states the one rule, after its
    /// own doc.
    #[test]
    fn an_argument_that_chooses_an_edge_ends_with_the_rule() {
        let of = |schema: schemars::Schema, name: &str| {
            let doc = &serde_json::to_value(schema).unwrap()["properties"][name]["description"];
            doc.as_str().unwrap().to_owned()
        };
        for doc in [
            of(schemars::schema_for!(super::MbackArgs), "spectrum"),
            of(schemars::schema_for!(super::AlignArgs), "group"),
            of(schemars::schema_for!(super::SetE0Args), "method"),
            of(schemars::schema_for!(super::SelfAbsArgs), "group"),
        ] {
            let own = doc.strip_suffix(crate::edge::RULE).expect(&doc);
            assert!(own.ends_with(". ") && own.len() > 40, "{doc}");
        }
    }

    /// `name` lists every window open_window opens.
    #[test]
    fn the_window_name_lists_every_window() {
        let schema = serde_json::to_value(schemars::schema_for!(super::WindowArgs)).unwrap();
        let doc = schema["properties"]["name"]["description"]
            .as_str()
            .unwrap();
        for name in super::WINDOW_NAMES {
            assert!(doc.contains(&format!("\"{name}\"")), "{name}");
        }
    }
}
