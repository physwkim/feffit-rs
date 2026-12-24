//! File-type model and readers for the Plot Data window's **file overlay**.
//!
//! The original XAFSView Plot Data is a file viewer: the user picks a *File
//! type* (`*.xmu`, `*.chi`, `*.dat`, `*.fit`) and a *Graph item* under it (e.g.
//! `*.dat` → `k.dat` / `r.dat` / `q.dat`), then overlays the matching files from
//! a folder. This module maps each (file type, graph item) pair to the file-name
//! suffix it selects and the recipe for turning the file's columns into an
//! `(x, y)` curve, and reads one file into a [`LoadedTrace`] via
//! [`feffit::xasdata::ColumnFile`].
//!
//! Colours are assigned at draw time (in `plot_data::rebuild`), not stored here,
//! so a [`LoadedTrace`] is just the labelled data.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use feffit::xasdata::{ColumnFile, EnergyColumn, MonitorPolicy, MuSpec, build_group};
use feffit::xasproc::mathutils::dmude;
use feffit::xasproc::{PreEdgeParams, pre_edge};

use crate::import::{energy_column, file_left_out, read_columns, read_text_columns};
use crate::open_data::raw_scans;
use crate::status_log::LogEntry;
use crate::widgets::file_name_of;

/// The file-overlay types of the original's *File type* selector. (The remaining
/// analysis-mode / beamline-specific types — `Normalize`, `res. all`,
/// `*_Dearctan.dat`, `*.XRF`, `XRD`, `UV-VIS`, … — are deferred.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileType {
    /// `μ(E)` files: `energy`, `μ`.
    Xmu,
    /// AUTOBK output: `<stem>k.chi` (k, χ) and `<stem>r.chi` (R, |χ|, re, im).
    Chi,
    /// FEFFIT data: `<stem>{k,r,q}.dat`.
    Dat,
    /// FEFFIT model: `<stem>{k,r,q}.fit`.
    Fit,
    /// AUTOBK background: `<stem>e.bkg` (energy, μ₀) and `<stem>k.bkg` (k, μ₀−μ).
    Bkg,
    /// A saved Plot Data composite (`*.result`): the multi-curve file written by
    /// "Save in single file", read back as one curve per saved trace.
    Result,
    /// Un-reduced beamline scans: the monitor channels and the intensity ratios
    /// built from them, plotted against energy without building μ(E) or running
    /// AUTOBK. The scan-quality view — is I₀ flat, did a channel drop out.
    Raw,
}

impl FileType {
    /// All file types, in selector order.
    pub const ALL: [FileType; 7] = [
        FileType::Xmu,
        FileType::Chi,
        FileType::Dat,
        FileType::Fit,
        FileType::Bkg,
        FileType::Result,
        FileType::Raw,
    ];

    /// The selector label (the original's glob form).
    pub fn label(self) -> &'static str {
        match self {
            FileType::Xmu => "*.xmu",
            FileType::Chi => "*.chi",
            FileType::Dat => "*.dat",
            FileType::Fit => "*.fit",
            FileType::Bkg => "*.bkg",
            FileType::Result => "*.result",
            FileType::Raw => "raw data",
        }
    }

    /// The graph items selectable under this file type, in order.
    pub fn items(self) -> &'static [GraphItem] {
        match self {
            FileType::Xmu => &[
                GraphItem::XmuF,
                GraphItem::XmuNorm,
                GraphItem::XmuD1,
                GraphItem::XmuD2,
            ],
            FileType::Chi => &[GraphItem::ChiK, GraphItem::ChiR],
            FileType::Dat => &[GraphItem::DatK, GraphItem::DatR, GraphItem::DatQ],
            FileType::Fit => &[GraphItem::FitK, GraphItem::FitR, GraphItem::FitQ],
            FileType::Bkg => &[GraphItem::BkgE, GraphItem::BkgK],
            FileType::Result => &[GraphItem::Result],
            FileType::Raw => RAW_ITEMS,
        }
    }

    /// The first graph item of this file type (the default when the type changes).
    pub fn default_item(self) -> GraphItem {
        self.items()[0]
    }
}

/// A channel or intensity ratio read straight from a raw beamline scan, under
/// [`FileType::Raw`].
///
/// The columns are found by *label*, the monitors by
/// [`ColumnFile::guess_roles`](feffit::xasdata::ColumnFile::guess_roles), which
/// seeds the Autobk column chooser too: a scan whose channels the importer
/// resolves is a scan this plots.
///
/// The per-element entries cover a 4-element detector (the ME-4 the beamline
/// runs). A wider array's extra elements are not selectable here; its summed
/// channel is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawChannel {
    /// `ln(I₀ / Iₜ)` — transmission μ, unnormalized.
    Transmission,
    /// `I_f / I₀` — fluorescence yield from the single fluorescence channel.
    Fluorescence,
    /// `ln(Iₜ / I_ref)` — the reference foil, for energy alignment.
    Reference,
    /// `Σ(elements) / I₀` — fluorescence yield from the multi-element detector.
    FluorescenceSdd,
    /// A single monitor channel, plotted as recorded counts.
    Monitor(Monitor),
    /// The multi-element detector's summed channel, as counts.
    SddSum,
    /// One element of the multi-element detector (1-based), as counts.
    SddElement(u8),
}

/// A single monitor channel of a raw scan, plotted as recorded counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Monitor {
    /// Incident beam.
    I0,
    /// Transmitted beam.
    It,
    /// Fluorescence.
    If,
    /// Reference foil.
    Ir,
    /// A fourth monitor some beamlines record after the reference.
    Im,
}

impl Monitor {
    /// This monitor's column by the labels of `cf`.
    fn column(self, cf: &ColumnFile) -> Option<usize> {
        let roles = cf.guess_roles();
        match self {
            Monitor::I0 => roles.i0,
            Monitor::It => roles.it,
            Monitor::If => roles.iflu,
            Monitor::Ir => roles.iref,
            Monitor::Im => cf.role_index(&["im", "i3"]),
        }
    }

    /// The selector / axis label.
    fn label(self) -> &'static str {
        match self {
            Monitor::I0 => "I₀",
            Monitor::It => "Iₜ",
            Monitor::If => "I_f",
            Monitor::Ir => "I_ref",
            Monitor::Im => "I_m",
        }
    }
}

/// The label keys a multi-element detector's summed column may carry.
const SDD_SUM_KEYS: &[&str] = &["all ch", "allch", "me-4", "all channels"];

/// The raw-scan items, in selector order — the original's intensity-ratio and
/// per-channel list.
const RAW_ITEMS: &[GraphItem] = &[
    GraphItem::Raw(RawChannel::Transmission),
    GraphItem::Raw(RawChannel::Fluorescence),
    GraphItem::Raw(RawChannel::Reference),
    GraphItem::Raw(RawChannel::Monitor(Monitor::I0)),
    GraphItem::Raw(RawChannel::Monitor(Monitor::It)),
    GraphItem::Raw(RawChannel::Monitor(Monitor::If)),
    GraphItem::Raw(RawChannel::Monitor(Monitor::Ir)),
    GraphItem::Raw(RawChannel::Monitor(Monitor::Im)),
    GraphItem::Raw(RawChannel::FluorescenceSdd),
    GraphItem::Raw(RawChannel::SddSum),
    GraphItem::Raw(RawChannel::SddElement(1)),
    GraphItem::Raw(RawChannel::SddElement(2)),
    GraphItem::Raw(RawChannel::SddElement(3)),
    GraphItem::Raw(RawChannel::SddElement(4)),
];

impl RawChannel {
    /// The selector label.
    fn label(self) -> String {
        match self {
            RawChannel::Transmission => "Transmission".into(),
            RawChannel::Fluorescence => "Fluorescence".into(),
            RawChannel::Reference => "Reference".into(),
            RawChannel::FluorescenceSdd => "Fluorescence (SDD)".into(),
            RawChannel::Monitor(m) => m.label().into(),
            RawChannel::SddSum => "SDD all ch".into(),
            RawChannel::SddElement(n) => format!("SDD ch{n:02}"),
        }
    }

    /// The y-axis label.
    fn y_label(self) -> String {
        match self {
            RawChannel::Transmission => "ln(I₀/Iₜ)".into(),
            RawChannel::Fluorescence => "I_f/I₀".into(),
            RawChannel::Reference => "ln(Iₜ/I_ref)".into(),
            RawChannel::FluorescenceSdd => "ΣSDD/I₀".into(),
            _ => format!("{} (counts)", self.label()),
        }
    }

    /// The single channels this is made of: the two of a ratio, or itself.
    fn channels(self) -> Vec<RawChannel> {
        let monitor = RawChannel::Monitor;
        match self {
            RawChannel::Transmission => vec![monitor(Monitor::I0), monitor(Monitor::It)],
            RawChannel::Reference => vec![monitor(Monitor::It), monitor(Monitor::Ir)],
            RawChannel::Fluorescence => vec![monitor(Monitor::If), monitor(Monitor::I0)],
            RawChannel::FluorescenceSdd => vec![RawChannel::SddSum, monitor(Monitor::I0)],
            single => vec![single],
        }
    }

    /// This channel's column in `cf`, by label. `None` when the scan does not
    /// carry it — a transmission-only scan has no SDD columns.
    fn column(self, cf: &ColumnFile) -> Option<usize> {
        match self {
            RawChannel::Monitor(m) => m.column(cf),
            RawChannel::SddSum => cf.role_index(SDD_SUM_KEYS),
            RawChannel::SddElement(n) => {
                // `Ch #-01` is what the beamline writes; `mca1` is the XDI
                // spelling of the same per-element column.
                let keys = [format!("ch #-{n:02}"), format!("mca{n}")];
                let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
                cf.role_index(&keys)
            }
            // The ratios read two columns; `column` is for the single-column items.
            RawChannel::Transmission
            | RawChannel::Fluorescence
            | RawChannel::Reference
            | RawChannel::FluorescenceSdd => None,
        }
    }

    /// This channel's curve from `cf`, and the one its counts not above zero
    /// clamped to 1 give where that differs. `Err` names the channel the scan is
    /// missing.
    fn values(self, cf: &ColumnFile) -> Result<(Vec<f64>, Option<Vec<f64>>), String> {
        let need = |ch: &RawChannel| {
            ch.column(cf)
                .and_then(|i| cf.column(i))
                .ok_or_else(|| format!("no {} column", ch.label()))
        };
        let channels = self.channels();
        let [a, b] = channels.as_slice() else {
            // A bare channel is plotted as recorded — the point of the view is to
            // see what the detector actually wrote, so the clamp stays off it.
            return Ok((need(&self)?.to_vec(), None));
        };
        let (a, b) = (need(a)?, need(b)?);
        let ratio = |monitors: MonitorPolicy| {
            let (a, b) = (monitors.apply(a), monitors.apply(b));
            match self {
                RawChannel::Transmission | RawChannel::Reference => {
                    feffit::xasdata::transmission_mu(&a, &b)
                }
                _ => feffit::xasdata::fluorescence_mu(&a, &b),
            }
        };
        let recorded = ratio(MonitorPolicy::AsRecorded);
        let clamped = ratio(MonitorPolicy::ClampNonPositive);
        let bits = |y: &[f64]| y.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        let differs = bits(&recorded) != bits(&clamped);
        Ok((recorded, differs.then_some(clamped)))
    }
}

/// A graph item under a [`FileType`]: which file-name suffix it selects in the
/// folder and how the file's columns become a curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphItem {
    /// `μ(E)` itself.
    XmuF,
    /// Edge-step **normalized** `μ(E)` (pre-edge subtracted, divided by the edge
    /// step) — the original XAFSView "Normalize" view, reproducing `XANES.dat`.
    XmuNorm,
    /// `dμ/dE`.
    XmuD1,
    /// `d²μ/dE²`.
    XmuD2,
    /// `<stem>k.chi`: kʷ·χ(k).
    ChiK,
    /// `<stem>r.chi`: |χ(R)|.
    ChiR,
    /// `<stem>k.dat`: kʷ·χ(k) data.
    DatK,
    /// `<stem>r.dat`: |χ(R)| data.
    DatR,
    /// `<stem>q.dat`: |χ(q)| data.
    DatQ,
    /// `<stem>k.fit`: kʷ·χ(k) model.
    FitK,
    /// `<stem>r.fit`: |χ(R)| model.
    FitR,
    /// `<stem>q.fit`: |χ(q)| model.
    FitQ,
    /// `<stem>e.bkg`: the AUTOBK background μ₀(E).
    BkgE,
    /// `<stem>k.bkg`: the AUTOBK background in k, μ₀−μ.
    BkgK,
    /// A curve from a saved `*.result` composite (axis labels come from the
    /// file, not from this item).
    Result,
    /// A channel or intensity ratio of a raw beamline scan.
    Raw(RawChannel),
}

impl GraphItem {
    /// The file type it is selectable under.
    pub fn file_type(self) -> FileType {
        match self {
            GraphItem::XmuF | GraphItem::XmuNorm | GraphItem::XmuD1 | GraphItem::XmuD2 => {
                FileType::Xmu
            }
            GraphItem::ChiK | GraphItem::ChiR => FileType::Chi,
            GraphItem::DatK | GraphItem::DatR | GraphItem::DatQ => FileType::Dat,
            GraphItem::FitK | GraphItem::FitR | GraphItem::FitQ => FileType::Fit,
            GraphItem::BkgE | GraphItem::BkgK => FileType::Bkg,
            GraphItem::Result => FileType::Result,
            GraphItem::Raw(_) => FileType::Raw,
        }
    }

    /// The combo label.
    pub fn label(self) -> String {
        if let GraphItem::Raw(ch) = self {
            return ch.label();
        }
        self.fixed_label().into()
    }

    /// The combo label of the fixed (non-raw) items.
    fn fixed_label(self) -> &'static str {
        match self {
            GraphItem::XmuF => "f",
            GraphItem::XmuNorm => "norm",
            GraphItem::XmuD1 => "f'",
            GraphItem::XmuD2 => "f''",
            GraphItem::ChiK => "k.chi",
            GraphItem::ChiR => "r.chi",
            GraphItem::DatK => "k.dat",
            GraphItem::DatR => "r.dat",
            GraphItem::DatQ => "q.dat",
            GraphItem::FitK => "k.fit",
            GraphItem::FitR => "r.fit",
            GraphItem::FitQ => "q.fit",
            GraphItem::BkgE => "e.bkg",
            GraphItem::BkgK => "k.bkg",
            GraphItem::Result => "result",
            GraphItem::Raw(_) => "raw",
        }
    }

    /// The file-name suffix this item selects (case-insensitively) in a folder,
    /// or `None` when the item is not selected by name at all.
    ///
    /// Every item we *write* carries a suffix we chose. A raw scan is named by
    /// the beamline — `sample.000`, `sample.txt` — so there is no suffix to key
    /// on and the selection is stated the other way round (see [`Self::matches`]).
    /// Returning `Option` rather than `""` keeps that from collapsing into
    /// `ends_with("")`, which is true of every file including our own outputs.
    pub fn suffix(self) -> Option<&'static str> {
        Some(match self {
            GraphItem::XmuF | GraphItem::XmuNorm | GraphItem::XmuD1 | GraphItem::XmuD2 => ".xmu",
            GraphItem::ChiK => "k.chi",
            GraphItem::ChiR => "r.chi",
            GraphItem::DatK => "k.dat",
            GraphItem::DatR => "r.dat",
            GraphItem::DatQ => "q.dat",
            GraphItem::FitK => "k.fit",
            GraphItem::FitR => "r.fit",
            GraphItem::FitQ => "q.fit",
            GraphItem::BkgE => "e.bkg",
            GraphItem::BkgK => "k.bkg",
            GraphItem::Result => ".result",
            GraphItem::Raw(_) => return None,
        })
    }

    /// Whether the file at `path` is selected by this item.
    pub fn matches(self, path: &Path) -> bool {
        match self.suffix() {
            Some(sfx) => file_name_of(path).to_ascii_lowercase().ends_with(sfx),
            // Raw scans list by the Open-data loader's rule: not one of our
            // own outputs, and content that reads as a scan table.
            None => raw_scans(path),
        }
    }

    /// The x-axis label for this item's space.
    pub fn x_label(self) -> &'static str {
        match self {
            GraphItem::XmuF | GraphItem::XmuNorm | GraphItem::XmuD1 | GraphItem::XmuD2 => {
                "Energy (eV)"
            }
            GraphItem::ChiK | GraphItem::DatK | GraphItem::FitK => "k (Å⁻¹)",
            GraphItem::ChiR | GraphItem::DatR | GraphItem::FitR => "R (Å)",
            GraphItem::DatQ | GraphItem::FitQ => "q (Å⁻¹)",
            GraphItem::BkgE => "Energy (eV)",
            GraphItem::BkgK => "k (Å⁻¹)",
            // Restored from the saved file by `load_result`; this is the fallback.
            GraphItem::Result => "x",
            GraphItem::Raw(_) => "Energy (eV)",
        }
    }

    /// The y-axis label for this item.
    pub fn y_label(self) -> String {
        if let GraphItem::Raw(ch) = self {
            return ch.y_label();
        }
        self.fixed_y_label().into()
    }

    /// The y-axis label of the fixed (non-raw) items.
    fn fixed_y_label(self) -> &'static str {
        match self {
            GraphItem::XmuF => "μ(E)",
            GraphItem::XmuNorm => "norm μ(E)",
            GraphItem::XmuD1 => "dμ/dE",
            GraphItem::XmuD2 => "d²μ/dE²",
            GraphItem::ChiK | GraphItem::DatK | GraphItem::FitK => "kʷ·χ(k)",
            GraphItem::ChiR | GraphItem::DatR | GraphItem::FitR => "|χ(R)|",
            GraphItem::DatQ | GraphItem::FitQ => "|χ(q)|",
            GraphItem::BkgE => "μ₀(E)",
            GraphItem::BkgK => "μ₀−μ",
            GraphItem::Result => "y",
            GraphItem::Raw(_) => "y",
        }
    }

    /// k-weight applies to the k-space items (their files store unweighted χ).
    pub fn applies_kweight(self) -> bool {
        matches!(self, GraphItem::ChiK | GraphItem::DatK | GraphItem::FitK)
    }

    /// The 0-based column holding this item's plotted value in a file of
    /// `ncols` columns. An R/q-space file in the UWXAFS layout
    /// `axis, real, imag, ampl, phase` ([`crate::chi_io::complex5_string`])
    /// has its magnitude in column 3; the older `axis, |chi|, re, im` layout,
    /// and every other file type, plot column 1.
    fn value_col(self, ncols: usize) -> usize {
        match self {
            GraphItem::ChiR
            | GraphItem::DatR
            | GraphItem::DatQ
            | GraphItem::FitR
            | GraphItem::FitQ
                if ncols >= 5 =>
            {
                3
            }
            _ => 1,
        }
    }

    /// Derivative order of the y column (0/1/2 — only the `*.xmu` items differ).
    fn deriv_order(self) -> u8 {
        match self {
            GraphItem::XmuD1 => 1,
            GraphItem::XmuD2 => 2,
            _ => 0,
        }
    }

    /// `mu` at `energy`, differentiated as often as this item asks.
    pub(crate) fn differentiated(self, energy: &[f64], mu: Vec<f64>) -> Vec<f64> {
        (0..self.deriv_order()).fold(mu, |y, _| dmude(&y, energy))
    }
}

/// One file loaded for overlay: its `(x, y)` curve and the item it came from.
#[derive(Clone)]
pub struct LoadedTrace {
    /// Source file.
    pub path: PathBuf,
    /// Legend label (the file name).
    pub label: String,
    /// The graph item this was read as.
    pub item: GraphItem,
    /// The axis labels the header of a `*.result` file names.
    pub x_label: Option<String>,
    pub y_label: Option<String>,
    /// x grid (energy / k / R / q).
    pub x: Vec<f64>,
    /// y curve, with the derivative already applied; χ(k) as in the file,
    /// unweighted, and a ratio of counts as they were recorded.
    pub y: Vec<f64>,
    /// The `y` of a ratio with its counts not above zero clamped to 1, when it
    /// is another.
    pub clamped: Option<Vec<f64>>,
    /// What of the file did not reach the curve, and a unit guessed for its
    /// energies.
    pub left_out: Option<String>,
}

impl LoadedTrace {
    /// Those of the file, or else `item`'s.
    pub fn axis_labels(&self) -> (String, String) {
        let (x, y) = (self.x_label.clone(), self.y_label.clone());
        (
            x.unwrap_or_else(|| self.item.x_label().to_owned()),
            y.unwrap_or_else(|| self.item.y_label()),
        )
    }

    /// The curve under "Clamp non-positive counts to 1", `on` or off.
    pub fn y_clamped(&self, on: bool) -> &[f64] {
        self.clamped.as_ref().filter(|_| on).unwrap_or(&self.y)
    }

    /// The log's line for `left_out`.
    pub fn told(&self) -> Option<LogEntry> {
        let left_out = self.left_out.as_ref()?;
        Some(match self.item {
            GraphItem::Result => {
                file_left_out(&self.path, format!("curve {:?}: {left_out}", self.label))
            }
            _ => file_left_out(&self.path, left_out),
        })
    }
}

/// Read `path` as `item`. The x grid is column 0, sorted, and the
/// value is [`GraphItem::value_col`] (column 1 for most files, column 3 — `ampl` — for
/// five-column R/q-space files); `*.xmu` `f'`/`f''` differentiate the value
/// against the energy grid. A `*.xmu` item has one point at an energy, as the
/// file's group has. A [`GraphItem::Raw`] item instead resolves its
/// columns by label — see [`RawChannel`] — and keeps its rows in file order: a
/// scan taken up and back down is two passes.
pub fn load_trace(path: &Path, item: GraphItem) -> Result<LoadedTrace, String> {
    let name = file_name(path);
    let used = |cf: &ColumnFile| match item {
        GraphItem::Raw(ch) => {
            let channels = ch.channels();
            let channels = channels.iter().filter_map(|ch| ch.column(cf));
            std::iter::once(energy_col(cf)).chain(channels).collect()
        }
        _ => vec![0, item.value_col(cf.ncols())],
    };
    let (cf, left_out) = read_columns(path, None, used).map_err(|e| format!("{name}: {e}"))?;
    let cf = match item {
        GraphItem::Raw(_) => Cow::Borrowed(&cf),
        // The unit of the energies is guessed from their order in the file.
        _ if FileType::Xmu.items().contains(&item) => Cow::Borrowed(&cf),
        _ => cf.sorted_by(0),
    };
    match curve(&cf, item) {
        Ok((x, y, clamped, told)) => Ok(LoadedTrace {
            path: path.to_path_buf(),
            label: name,
            item,
            x_label: None,
            y_label: None,
            x,
            y,
            clamped,
            left_out: left_out
                .into_iter()
                .chain(told)
                .reduce(|a, b| format!("{a}; {b}")),
        }),
        Err(e) => Err(match left_out {
            Some(left_out) => format!("{name}: {e}; {left_out}"),
            None => format!("{name}: {e}"),
        }),
    }
}

/// A raw scan's energy column, as Open data guesses it.
fn energy_col(cf: &ColumnFile) -> usize {
    energy_column(cf, |_| true).unwrap_or(0)
}

/// The x and y of a curve, its y clamped, and what to tell of its energies: a
/// unit guessed, points measured again at one.
type Curve = (Vec<f64>, Vec<f64>, Option<Vec<f64>>, Option<String>);

/// What [`load_trace`] draws of `cf`.
fn curve(cf: &ColumnFile, item: GraphItem) -> Result<Curve, String> {
    if let GraphItem::Raw(ch) = item {
        let energy = EnergyColumn::guessed(energy_col(cf));
        let (energy, told) = energy.read(cf).map_err(|e| e.to_string())?;
        let (y, clamped) = ch.values(cf)?;
        return Ok((energy, y, clamped, told));
    }
    let mut x = cf.column(0).ok_or("no data columns")?.to_vec();
    let vcol = item.value_col(cf.ncols());
    let mut v = cf
        .column(vcol)
        .ok_or_else(|| format!("needs at least {} columns", vcol + 1))?
        .to_vec();
    let mut told = None;
    if FileType::Xmu.items().contains(&item) {
        let columns = MuSpec::Raw {
            energy: EnergyColumn::guessed(0),
            mu: vcol,
        };
        let group = build_group(cf, &columns, None, MonitorPolicy::AsRecorded)
            .map_err(|e| e.to_string())?;
        (x, v, told) = (group.0.energy, group.0.mu, group.1);
    }
    // Normalized μ(E) is not a column transform — it runs the pre-edge / edge-step
    // normalization (larch auto parameters) to reproduce the original's XANES.dat.
    if item == GraphItem::XmuNorm {
        let pe = pre_edge(&x, &v, &PreEdgeParams::default()).map_err(|e| e.to_string())?;
        return Ok((pe.energy, pe.norm, None, told));
    }
    let y = item.differentiated(&x, v);
    Ok((x, y, None, told))
}

/// The runs of lines between blank lines (blank after trimming, so a CRLF file
/// or a line of spaces separates too), each with `\n` line ends and the number
/// of lines above it.
fn blank_line_blocks(text: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let mut above = 0;
    let mut blocks = Vec::new();
    for run in lines.chunk_by(|a, b| a.is_empty() == b.is_empty()) {
        if !run[0].is_empty() {
            blocks.push((above, run.join("\n") + "\n"));
        }
        above += run.len();
    }
    blocks
}

/// Read a `*.result` composite — the multi-curve file written by Plot Data's
/// "Save in single file" — into one [`LoadedTrace`] per saved curve. The file's
/// `# x-axis:` / `# y-axis:` header lines restore the axis labels (shared by
/// every curve), and each curve's `# curve N: <label>` comment restores its
/// legend label. Curves are separated by a blank line and carry two numeric
/// columns; a `# k-weight` etc. is *not* re-applied — the saved values are final.
/// Returns the curves and what could not be read, with the reason.
pub fn load_result(path: &Path) -> (Vec<LoadedTrace>, Vec<String>) {
    let name = file_name(path);
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => return (Vec::new(), vec![format!("{name}: {e}")]),
    };

    // Axis labels are written once, in the file header.
    let header_value = |key: &str| {
        text.lines()
            .find_map(|l| l.trim_start().strip_prefix(key).map(str::trim))
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let item = GraphItem::Result;
    let x_label = header_value("# x-axis:");
    let y_label = header_value("# y-axis:");

    let mut out: Vec<LoadedTrace> = Vec::new();
    let mut unread = Vec::new();
    // The first block also carries the file header comments (ignored by the
    // column reader).
    for (above, block) in blank_line_blocks(&text) {
        let curve = block
            .lines()
            .find_map(|l| l.trim_start().strip_prefix("# curve"));
        if curve.is_none() && block.lines().all(|l| l.trim_start().starts_with('#')) {
            continue;
        }
        let label = curve
            .and_then(|rest| rest.split_once(':').map(|(_, lab)| lab.trim().to_owned()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{name} [{}]", out.len() + unread.len() + 1));

        // With a blank line below it, its last row is not one still being written.
        let read = |above: &str| read_text_columns(&format!("{above}{block}\n"), &[0, 1]);
        let read = match read("") {
            // Said with the lines numbered as in the file.
            Ok((_, Some(_))) => read(&"\n".repeat(above)),
            read => read,
        };
        let columns = read.map_err(|e| e.to_string()).and_then(|(cf, left_out)| {
            match (cf.column(0), cf.column(1)) {
                (Some(x), Some(y)) => Ok((x.to_vec(), y.to_vec(), left_out)),
                _ => Err("it has one column, not two".to_owned()),
            }
        });
        match columns {
            Ok((x, y, left_out)) => out.push(LoadedTrace {
                path: path.to_path_buf(),
                label,
                item,
                x_label: x_label.clone(),
                y_label: y_label.clone(),
                x,
                y,
                clamped: None,
                left_out,
            }),
            Err(e) => unread.push(format!("curve {label:?}: {e}")),
        }
    }

    if out.is_empty() && unread.is_empty() {
        unread.push(format!("{name}: no curves found"));
    }
    (out, unread)
}

/// The bare file name of `path` (for legends and error messages).
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chi_io::{chik_string, complex5_string};

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("xafsview_pf_{}_{name}", std::process::id()))
    }

    #[test]
    fn a_crlf_result_with_a_spaced_blank_line_keeps_its_curves_apart() {
        let p = tmp("crlf.result");
        let text = "# x-axis: k\r\n# y-axis: chi\r\n# curve 1: a\r\n0 1\r\n1 2\r\n  \r\n\
                    # curve 2: b\r\n0 3\r\n1 4\r\n";
        std::fs::write(&p, text).expect("write result");
        let (loaded, unread) = load_result(&p);
        assert!(unread.is_empty(), "{unread:?}");
        std::fs::remove_file(&p).ok();
        let curves: Vec<(&str, &[f64])> = loaded
            .iter()
            .map(|t| (t.label.as_str(), t.y.as_slice()))
            .collect();
        assert_eq!(curves, [("a", &[1.0, 2.0][..]), ("b", &[3.0, 4.0][..])]);
    }

    #[test]
    fn item_suffixes_are_mutually_exclusive_within_a_type() {
        // q.dat must not be picked up by the k.dat or r.dat filters.
        assert!(GraphItem::DatQ.matches(Path::new("FeS2q.dat")));
        assert!(!GraphItem::DatK.matches(Path::new("FeS2q.dat")));
        assert!(!GraphItem::DatR.matches(Path::new("FeS2q.dat")));
        // case-insensitive on the extension
        assert!(GraphItem::XmuF.matches(Path::new("SAMPLE.XMU")));
    }

    /// A PLS-II transmission scan with an SDD array: tab-separated labels whose
    /// channel names carry spaces, and a dropped I₀ point on the last row.
    fn pls2_scan() -> String {
        "PLS-II 7D XAFS\n\
         Read-Energy(eV)\tCh1 (I0)\tCh2 (It)\tCh3 (If)\tCh4 (Ir)\tCh5 (Im)\t\
         All Ch (ME-4)\tCh #-01\tCh #-02\tCh #-03\tCh #-04\n\
         8900.0\t100000\t50000\t1200\t48000\t900\t4800\t1000\t1200\t1300\t1300\n\
         8901.0\t100100\t50100\t1210\t48100\t910\t4840\t1010\t1210\t1310\t1310\n\
         8902.0\t0\t50200\t1220\t48200\t920\t4880\t1020\t1220\t1320\t1320\n"
            .to_string()
    }

    #[test]
    fn raw_items_select_scans_and_exclude_our_own_outputs() {
        let raw = GraphItem::Raw(RawChannel::Transmission);
        // The raw rule sniffs content, so the positives are real files.
        let d = std::env::temp_dir().join(format!("xafsview_pf_raw_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("mkdir");
        for name in ["PGT_Mn_S2_NCM50_W_Insitu.000", "scan.001", "data.txt"] {
            let p = d.join(name);
            std::fs::write(&p, "header\n6539.0 100000 50000\n").expect("w");
            assert!(raw.matches(&p), "{name}");
        }
        // A non-table file in the same folder is not offered as a scan.
        let png = d.join("shot.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR").expect("w");
        assert!(!raw.matches(&png));
        // Not our outputs — otherwise a raw overlay would list every .xmu the
        // app has written into the same folder (excluded by name alone, so no
        // file is needed).
        assert!(!raw.matches(Path::new("sample.xmu")));
        assert!(!raw.matches(Path::new("samplek.chi")));
        assert!(!raw.matches(Path::new("samplee.bkg")));
        assert!(!raw.matches(Path::new("fit.FIT")));
        // And the suffix-keyed items still do not claim a raw scan.
        assert!(!GraphItem::XmuF.matches(Path::new("scan.001")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn raw_ratios_resolve_pls2_channels_by_label() {
        let p = tmp("scan.000");
        std::fs::write(&p, pls2_scan()).expect("write scan");

        let trans = load_trace(&p, GraphItem::Raw(RawChannel::Transmission)).expect("transmission");
        assert_eq!(trans.x, [8900.0, 8901.0, 8902.0], "energy by label");
        assert!((trans.y[0] - (100000.0f64 / 50000.0).ln()).abs() < 1e-12);

        let refr = load_trace(&p, GraphItem::Raw(RawChannel::Reference)).expect("reference");
        assert!((refr.y[0] - (50000.0f64 / 48000.0).ln()).abs() < 1e-12);

        let flu = load_trace(&p, GraphItem::Raw(RawChannel::Fluorescence)).expect("fluorescence");
        assert!((flu.y[0] - 1200.0 / 100000.0).abs() < 1e-12);

        let sdd =
            load_trace(&p, GraphItem::Raw(RawChannel::FluorescenceSdd)).expect("sdd fluorescence");
        assert!((sdd.y[0] - 4800.0 / 100000.0).abs() < 1e-12);

        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn raw_bare_channels_are_the_recorded_counts() {
        let p = tmp("scan.001");
        std::fs::write(&p, pls2_scan()).expect("write scan");

        for (ch, want) in [
            (RawChannel::Monitor(Monitor::I0), 100000.0),
            (RawChannel::Monitor(Monitor::It), 50000.0),
            (RawChannel::Monitor(Monitor::If), 1200.0),
            (RawChannel::Monitor(Monitor::Ir), 48000.0),
            (RawChannel::Monitor(Monitor::Im), 900.0),
            (RawChannel::SddSum, 4800.0),
            (RawChannel::SddElement(1), 1000.0),
            (RawChannel::SddElement(4), 1300.0),
        ] {
            let t = load_trace(&p, GraphItem::Raw(ch))
                .unwrap_or_else(|e| panic!("{}: {e}", ch.label()));
            assert_eq!(t.y[0], want, "{}", ch.label());
        }
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn raw_clamp_applies_to_ratios_but_never_to_a_bare_channel() {
        let p = tmp("scan.002");
        std::fs::write(&p, pls2_scan()).expect("write scan");

        // Row 2 has I₀ = 0: as recorded, ln(0/50200) is -inf.
        let ratio = load_trace(&p, GraphItem::Raw(RawChannel::Transmission)).expect("transmission");
        let (recorded, clamped) = (ratio.y_clamped(false), ratio.y_clamped(true));
        assert!(recorded[2].is_infinite());
        assert!((clamped[2] - (1.0f64 / 50200.0).ln()).abs() < 1e-12);
        assert_eq!(clamped[..2], recorded[..2]);

        // Iₜ and I_ref have no such row: there is one curve.
        let reference = load_trace(&p, GraphItem::Raw(RawChannel::Reference)).expect("reference");
        assert_eq!(reference.clamped, None);

        // The point of a bare-channel view is to see what the detector wrote, so
        // the dropped point stays a zero.
        let bare = GraphItem::Raw(RawChannel::Monitor(Monitor::I0));
        let bare = load_trace(&p, bare).expect("i0");
        assert_eq!(bare.y_clamped(true)[2], 0.0, "recorded zero is not floored");

        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn a_missing_channel_names_itself_rather_than_plotting_nothing() {
        // A plain transmission scan has no SDD columns.
        let p = tmp("plain.000");
        std::fs::write(&p, "# energy i0 it\n8900 100 50\n8901 101 51\n").expect("write");
        let err = load_trace(&p, GraphItem::Raw(RawChannel::SddSum))
            .err()
            .expect("no SDD column");
        assert!(err.contains("SDD all ch"), "err={err}");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn load_r_dat_reads_magnitude_column() {
        let p = tmp("r.dat");
        let r = [0.0, 0.1, 0.2];
        // re/im chosen so |χ(R)| = ampl column (index 3) is exactly `mag`.
        let re = [1.0, 0.0, -3.0];
        let im = [0.0, 2.0, 0.0];
        let mag = [1.0, 2.0, 3.0];
        std::fs::write(
            &p,
            complex5_string("# t\r\n", "r", &r, &mag, &re, &im).unwrap(),
        )
        .expect("write r.dat");

        let t = load_trace(&p, GraphItem::DatR).expect("load r.dat");
        assert_eq!(t.x, r);
        assert_eq!(
            t.y, mag,
            "y is the ampl column (index 3), untouched by k-weight"
        );
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn load_r_chi_in_the_older_four_column_layout_reads_magnitude() {
        let p = tmp("oldr.chi");
        // `axis, |chi|, re, im`, as xafsview 0.1.2 wrote R/q files.
        std::fs::write(
            &p,
            "# t\n# r |chi(r)| re im\n0.0 1.0 1.0 0.0\n0.1 2.0 0.0 -2.0\n",
        )
        .expect("write");
        let t = load_trace(&p, GraphItem::ChiR).expect("load");
        assert_eq!(t.y, [1.0, 2.0]);
        let _ = std::fs::remove_file(&p);
    }

    /// A file carrying the real multi-line `#` provenance header — including a
    /// verbatim source-header line with embedded tabs — must still parse: every
    /// `#` line (reduction params + echoed beamline block + separator) is skipped
    /// as a comment and the numeric columns read back unchanged. This locks the
    /// integration between [`crate::chi_io::provenance_header`] and the reader.
    #[test]
    fn provenance_header_block_is_skipped_and_columns_round_trip() {
        use crate::chi_io::provenance_header;
        use feffit::xasdata::XasGroup;

        let p = tmp("prov_r.dat");
        let r = [0.0, 0.1, 0.2];
        let re = [1.0, 0.0, -3.0];
        let im = [0.0, 2.0, 0.0];
        let mag = [1.0, 2.0, 3.0];

        let mut g = XasGroup::from_chi("sample", vec![1.0], vec![0.1]);
        g.e0 = Some(6539.0);
        g.edge_step = Some(1.553);
        g.pre1 = Some(-200.0);
        g.pre2 = Some(-50.0);
        g.rbkg = Some(1.2);
        // A verbatim source line with tabs — the riskiest header content for the
        // numeric reader (it must NOT mistake the tab-split tokens for data).
        g.source_header = vec![
            "Data were taken at HFXAFS in PLS-II\tNumber of Points : 459\tEo : 6539.0".to_owned(),
        ];
        let header = provenance_header(&g, 0.0, 12.2, 3, 0.0);
        // Sanity: the header really is multi-line and carries the tab line.
        assert!(header.lines().count() > 5, "multi-line header: {header}");
        assert!(header.contains('\t'), "verbatim tab line present");

        std::fs::write(
            &p,
            complex5_string(&header, "r", &r, &mag, &re, &im).unwrap(),
        )
        .expect("write prov_r.dat");

        let t = load_trace(&p, GraphItem::DatR).expect("load prov_r.dat");
        assert_eq!(t.x, r, "axis column read past the provenance block");
        assert_eq!(t.y, mag, "ampl column read past the provenance block");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn load_k_chi_leaves_chi_unweighted() {
        let p = tmp("k.chi");
        let k = [1.0, 2.0, 4.0];
        let chi = [1.0, 1.0, 1.0];
        std::fs::write(&p, chik_string("# t\r\n", &k, &chi).unwrap()).expect("write k.chi");

        let t = load_trace(&p, GraphItem::ChiK).expect("load k.chi");
        assert_eq!((t.x, t.y), (k.to_vec(), chi.to_vec()));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn bkg_items_select_their_files_and_load_the_value_untouched() {
        // e.bkg / k.bkg suffixes are exclusive of each other and of the χ items.
        assert!(GraphItem::BkgK.matches(Path::new("FeS2k.bkg")));
        assert!(GraphItem::BkgE.matches(Path::new("FeS2e.bkg")));
        assert!(!GraphItem::BkgK.matches(Path::new("FeS2e.bkg")));
        assert!(!GraphItem::ChiK.matches(Path::new("FeS2k.bkg")));

        // The background is stored ready-to-plot: no k-weighting, no derivative.
        let p = tmp("k.bkg");
        let k = [1.0, 2.0, 4.0];
        let bkg = [0.5, 0.4, 0.3];
        std::fs::write(&p, chik_string("# t\r\n", &k, &bkg).unwrap()).expect("write k.bkg");
        let t = load_trace(&p, GraphItem::BkgK).expect("load k.bkg");
        assert_eq!(t.x, k);
        assert_eq!(t.y, bkg, "k.bkg plots μ₀−μ as written");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn xmu_norm_runs_pre_edge_and_flattens_the_step_to_unity() {
        // A logistic edge at 6539 eV: flat ≈0.1 below, flat ≈1.1 above ⇒ an edge
        // step of ≈1.0. `norm` is (μ − pre-edge line)/step, so it must sit near 0
        // well below the edge and near 1 well above it — the XANES.dat curve.
        let p = tmp("step.xmu");
        let e: Vec<f64> = (0..201).map(|i| 6400.0 + i as f64 * 2.0).collect();
        let mu: Vec<f64> = e
            .iter()
            .map(|&x| 0.1 + 1.0 / (1.0 + (-(x - 6539.0) / 3.0).exp()))
            .collect();
        std::fs::write(&p, chik_string("# t\r\n", &e, &mu).unwrap()).expect("write xmu");

        let t = load_trace(&p, GraphItem::XmuNorm).expect("load xmu norm");
        assert_eq!(t.item, GraphItem::XmuNorm);
        assert_eq!(t.x.len(), e.len());
        assert!(t.y[0] < 0.2, "pre-edge norm ≈0, got {}", t.y[0]);
        let last = *t.y.last().unwrap();
        assert!((last - 1.0).abs() < 0.2, "post-edge norm ≈1, got {last}");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn xmu_first_derivative_of_a_line_is_its_slope() {
        let p = tmp("line.xmu");
        // y = 3x ⇒ dy/dx ≡ 3 everywhere (incl. the one-sided ends).
        let e = [0.0, 1.0, 2.0, 3.0];
        let mu = [0.0, 3.0, 6.0, 9.0];
        std::fs::write(&p, chik_string("# t\r\n", &e, &mu).unwrap()).expect("write xmu");

        let t = load_trace(&p, GraphItem::XmuD1).expect("load xmu f'");
        for d in &t.y {
            assert!((d - 3.0).abs() < 1e-9, "slope 3, got {d}");
        }
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn a_curve_is_the_same_in_any_row_order() {
        let p = tmp("order.dat");
        let read = |rows: &[(f64, f64)], item| {
            let (x, y): (Vec<f64>, Vec<f64>) = rows.iter().copied().unzip();
            std::fs::write(&p, chik_string("# t\r\n", &x, &y).unwrap()).expect("write");
            let t = load_trace(&p, item).expect("load");
            (t.x, t.y)
        };
        let edge: Vec<(f64, f64)> = (0..200)
            .map(|i| 8900.0 + f64::from(i))
            .map(|e| (e, 1.0 + ((e - 8979.0) / 2.0).tanh()))
            .collect();
        let chi: Vec<(f64, f64)> = (0..200)
            .map(|i| 0.05 * f64::from(i))
            .map(|k| (k, (5.0 * k).sin()))
            .collect();
        for (rising, item) in [
            (&edge, GraphItem::XmuF),
            (&edge, GraphItem::XmuNorm),
            (&edge, GraphItem::XmuD1),
            (&edge, GraphItem::XmuD2),
            (&edge, GraphItem::BkgE),
            (&chi, GraphItem::ChiK),
            (&chi, GraphItem::DatK),
        ] {
            let falling: Vec<_> = rising.iter().rev().copied().collect();
            let mut mixed = rising.clone();
            mixed.swap(79, 90);
            let want = read(rising, item);
            assert!(want.0.is_sorted(), "{item:?}");
            assert_eq!(read(&falling, item), want, "{item:?}, falling");
            assert_eq!(read(&mixed, item), want, "{item:?}, mixed");
        }
        let twice = [(3.0, 5.0), (1.0, 7.0), (3.0, 4.0)];
        let (x, y) = read(&twice, GraphItem::BkgE);
        assert_eq!((x, y), (vec![1.0, 3.0, 3.0], vec![7.0, 5.0, 4.0]));
        let (x, y) = read(&twice, GraphItem::XmuF);
        assert_eq!((x, y), (vec![1.0, 3.0], vec![7.0, 5.0]));
        std::fs::remove_file(&p).ok();
    }

    /// Up and back down: sorted, its two passes would be drawn as one zigzag.
    #[test]
    fn a_raw_scan_is_drawn_in_the_order_it_was_taken() {
        let p = tmp("updown.000");
        let text = "Time(s)\tRead-Energy(eV)\tCh1 (I0)\tCh2 (It)\n\
                    0\t8900.0\t100\t50\n1\t8901.0\t110\t51\n2\t8902.0\t120\t52\n\
                    3\t8901.0\t130\t53\n4\t8900.0\t140\t54\n";
        std::fs::write(&p, text).expect("write scan");
        let item = GraphItem::Raw(RawChannel::Monitor(Monitor::I0));
        let t = load_trace(&p, item).expect("I0");
        assert_eq!(t.x, [8900.0, 8901.0, 8902.0, 8901.0, 8900.0]);
        assert_eq!(t.y, [100.0, 110.0, 120.0, 130.0, 140.0]);
        std::fs::remove_file(&p).ok();
    }

    /// The energies and the monitors are the columns Open data guesses.
    #[test]
    fn a_raw_scan_is_read_by_the_columns_open_data_guesses() {
        let p = tmp("byunit.000");
        let cases = [
            ("# I0 It eV", "5 3 E"),
            ("# time x I0 It", "1 E 5 3"),
            ("# energy ch1_i0 ch3_itrans2 SumFluo", "E 5 3 2"),
            ("# energy mu_trans sddfluo itrans i0", "E 9 2 3 5"),
        ];
        for (labels, row) in cases {
            let rows = (0..4).map(|i| row.replace('E', &(8900 + i).to_string()) + "\n");
            let text = format!("{labels}\n{}", rows.collect::<String>());
            std::fs::write(&p, text).expect("write scan");
            let item = GraphItem::Raw(RawChannel::Monitor(Monitor::It));
            let t = load_trace(&p, item).expect(labels);
            assert_eq!((t.x[1], t.y[1]), (8901.0, 3.0), "{labels}");
        }
        std::fs::remove_file(&p).ok();
    }
}
