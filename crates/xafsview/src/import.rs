//! Column → role mapping for the Autobk "Open data" loader.
//!
//! After a [`ColumnFile`] is read, [`ImportState`] holds the user's choice of
//! energy column, measurement mode, and monitor columns (seeded from the file's
//! own [`RoleGuess`](feffit::xasdata::RoleGuess)). Its [`ui`](ImportState::ui)
//! renders the reading-format chooser (header-line count, full-file preview,
//! Mode, column roles) inside the Open-data window; the window's **Autobk Start**
//! drives the build. [`to_spec`](ImportState::to_spec) turns the choices into a
//! [`MuSpec`] for [`feffit::xasdata::build_mu`].

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use eframe::egui;
use feffit::digits::statistic;
use feffit::xasdata::{
    ColumnFile, EnergyColumn, EnergyUnit, MonitorPolicy, MuSpec, ReadError, ReferenceColumns,
};

use crate::group_tools::only;
use crate::limit::Limit;
use crate::status_log::LogEntry;
use crate::widgets::when_some;

/// The column file at `path`, with what to show wherever the file is: the rows
/// not read, and the points without a number in the columns `used` picks. The
/// app reads every column file here or as an [`ImportState`].
pub fn read_columns(
    path: &Path,
    skip: Option<usize>,
    used: impl FnOnce(&ColumnFile) -> Vec<usize>,
) -> Result<(ColumnFile, Option<String>), ReadError> {
    let file = ColumnFile::from_path_skip(path, skip)?;
    let left_out = left_out(&file, &used(&file));
    Ok((file, left_out))
}

/// [`read_columns`] of text.
pub fn read_text_columns(
    text: &str,
    used: &[usize],
) -> Result<(ColumnFile, Option<String>), ReadError> {
    let file = ColumnFile::from_text(text)?;
    let left_out = left_out(&file, used);
    Ok((file, left_out))
}

/// The log's line for what [`read_columns`] tells of the file at `path`.
pub fn file_left_out(path: &Path, left_out: impl std::fmt::Display) -> LogEntry {
    LogEntry::info(format!("{}: {left_out}", path.display()))
}

fn left_out(file: &ColumnFile, used: &[usize]) -> Option<String> {
    let mut said = file.notes.clone();
    let columns: BTreeSet<usize> = used
        .iter()
        .copied()
        .filter(|&c| {
            file.column(c)
                .is_some_and(|v| !v.iter().all(|v| v.is_finite()))
        })
        .collect();
    if !columns.is_empty() {
        let points = (0..file.nrows())
            .filter(|&r| columns.iter().any(|&c| !file.columns[c][r].is_finite()))
            .count();
        let labels: Vec<&str> = columns.iter().map(|&c| file.labels[c].as_str()).collect();
        said.push(format!(
            "{points} of {} point(s) have no finite number in column(s) {}",
            file.nrows(),
            labels.join(", ")
        ));
    }
    (!said.is_empty()).then(|| said.join("; "))
}

/// The columns a group is built from.
fn columns_used(spec: &MuSpec, reference: Option<ReferenceColumns>) -> Vec<usize> {
    let mut used = vec![spec.energy().index];
    match spec {
        MuSpec::Transmission { i0, it, .. } => used.extend([*i0, *it]),
        MuSpec::Fluorescence { i0, channels, .. } => {
            used.push(*i0);
            used.extend(channels);
        }
        MuSpec::Reference { it, iref, .. } => used.extend([*it, *iref]),
        MuSpec::Raw { mu, .. } => used.push(*mu),
    }
    used.extend(reference.into_iter().flat_map(|r| [r.it, r.iref]));
    used
}

/// The measurement geometry the user selects.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    /// `mu = ln(I0 / It)`.
    Transmission,
    /// `mu = Σ(channels) / I0`.
    Fluorescence,
    /// `mu = ln(It / Iref)`.
    Reference,
    /// A precomputed mu column, used as-is.
    Raw,
}

/// How a batch of files is read into groups: the chooser's setup, taken
/// once so the batch reads every file alike.
#[derive(Clone, Debug)]
pub struct BatchSetup {
    pub spec: MuSpec,
    pub reference: Option<ReferenceColumns>,
    pub skip: Option<usize>,
    pub monitors: MonitorPolicy,
    pub number: bool,
    /// The file the columns were chosen on.
    pub source: Option<std::path::PathBuf>,
}

impl BatchSetup {
    pub fn read(&self, path: &Path) -> Result<(ColumnFile, Option<String>), ReadError> {
        read_columns(path, self.skip, |_| {
            columns_used(&self.spec, self.reference)
        })
    }
}

/// Open data's reading format: the columns chosen on the first staged file,
/// which every staged file is read with.
#[derive(Clone, Default)]
pub enum ReadingFormat {
    #[default]
    NoFile,
    Read(Box<ImportState>),
    /// The first staged file could not be read, so there are no columns to
    /// read the others with.
    Unreadable {
        path: PathBuf,
        error: String,
    },
}

impl ReadingFormat {
    pub fn as_ref(&self) -> Option<&ImportState> {
        match self {
            Self::Read(import) => Some(import),
            Self::NoFile | Self::Unreadable { .. } => None,
        }
    }

    /// Take the format from `file`, the first staged one. The same file is not
    /// read again: the columns picked on it stay, and a failure is returned
    /// once.
    pub fn follow(&mut self, file: Option<&Path>) -> Result<(), String> {
        let followed = match self {
            Self::NoFile => None,
            Self::Read(import) => import.file().path.as_deref(),
            Self::Unreadable { path, .. } => Some(path.as_path()),
        };
        if followed == file {
            return Ok(());
        }
        let Some(path) = file else {
            *self = Self::NoFile;
            return Ok(());
        };
        match ImportState::open(path) {
            Ok(import) => {
                *self = Self::Read(Box::new(import));
                Ok(())
            }
            Err(e) => {
                let error = format!("Open failed: {}: {e}", path.display());
                *self = Self::Unreadable {
                    path: path.to_path_buf(),
                    error: error.clone(),
                };
                Err(error)
            }
        }
    }

    pub fn end_edit(&mut self) {
        if let Self::Read(import) = self {
            import.end_edit();
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::NoFile => "(no file staged — no reading format)".to_owned(),
            Self::Read(import) => import.summary(),
            Self::Unreadable { error, .. } => format!("({error} — no reading format)"),
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        match self {
            Self::NoFile => {
                ui.weak("Stage a raw scan file above to set its columns.");
            }
            Self::Read(import) => import.ui(ui),
            Self::Unreadable { error, .. } => {
                ui.colored_label(ui.visuals().error_fg_color, error.as_str());
                ui.weak("Unstage it to set the columns on the next staged file.");
            }
        }
    }
}

/// A file as read with one header count, and the columns picked on it. Every
/// pick is a column the file has: reading it again makes a new one.
#[derive(Clone)]
struct Reading {
    file: ColumnFile,
    /// The forced header-line count `file` was read with. `None` = auto-detect
    /// (per file, so a batch with varying header counts is handled);
    /// `Some(n)` = treat the first `n` lines as header for this file *and*
    /// every batch file, the escape hatch for mis-detected headers.
    skip: Option<usize>,
    /// The header lines auto-detection finds, whatever `skip` is.
    detected: usize,
    energy: EnergyColumn,
    /// `None`, as for `it` and `mu`, when the file has no column for it.
    i0: Option<usize>,
    it: Option<usize>,
    /// The reference foil's column, when the file has one.
    iref: Option<usize>,
    /// The precomputed mu column (Raw mode).
    mu: Option<usize>,
    /// The columns of the fluorescence sum.
    channels: BTreeSet<usize>,
}

impl Reading {
    fn new(file: ColumnFile) -> Self {
        let roles = file.guess_roles();
        let mut new = Self {
            energy: EnergyColumn::guessed(roles.energy.unwrap_or(0)),
            i0: None,
            it: None,
            iref: roles.iref,
            mu: None,
            channels: roles.iflu.into_iter().collect(),
            skip: None,
            detected: file.header.len(),
            file,
        };
        new.guess_unpicked();
        new
    }

    /// A column for each of I0, It and mu that has none: the one the labels
    /// name, else its place in the canonical transmission layout — Energy=col1,
    /// I0=col2, It=col3 — else any. None is the energy column, and It is not
    /// I0's: a file too narrow for that leaves the role without a column.
    fn guess_unpicked(&mut self) {
        let roles = self.file.guess_roles();
        let ncols = self.file.ncols();
        let energy = self.energy.index;
        let free = |named: Option<usize>, canonical: usize, taken: Option<usize>| {
            named
                .into_iter()
                .chain([canonical])
                .chain(0..ncols)
                .find(|&c| c < ncols && c != energy && Some(c) != taken)
        };
        self.i0 = self.i0.or_else(|| free(roles.i0, 1, self.it.or(roles.it)));
        self.it = self.it.or_else(|| free(roles.it.or(roles.mu), 2, self.i0));
        self.mu = self.mu.or_else(|| free(roles.mu, 1, None));
    }

    /// The file read again with `skip` header lines. A pick stays while its
    /// column is there, else it is what a file just opened gets.
    fn again(&self, skip: Option<usize>) -> Result<Self, String> {
        let path = self
            .file
            .path
            .as_ref()
            .ok_or("the data was not read from a file")?;
        let file = ColumnFile::from_path_skip(path, skip).map_err(|e| e.to_string())?;
        let detected = match skip {
            Some(_) => ColumnFile::from_path(path)
                .map_err(|e| e.to_string())?
                .header
                .len(),
            None => file.header.len(),
        };
        let has = 0..file.ncols();
        let new = Self::new(file);
        let keep = |pick: Option<usize>| pick.filter(|c| has.contains(c));
        let mut again = Self {
            energy: if has.contains(&self.energy.index) {
                self.energy
            } else {
                new.energy
            },
            i0: keep(self.i0),
            it: keep(self.it),
            iref: match self.iref {
                Some(pick) if !has.contains(&pick) => new.iref,
                pick => pick,
            },
            mu: keep(self.mu),
            channels: self.channels.range(has.clone()).copied().collect(),
            skip,
            detected,
            file: new.file,
        };
        again.guess_unpicked();
        Ok(again)
    }
}

/// The loaded file plus the in-progress column-role selection.
#[derive(Clone)]
pub struct ImportState {
    read: Reading,
    /// Selected measurement mode.
    pub mode: ImportMode,
    /// "Output file numbering": when batching several files into μ(E), append a
    /// sequential number to each written `.xmu` so the outputs stay distinct.
    pub number_outputs: bool,
    /// "Clamp non-positive counts": floor every monitor channel at 1 before the
    /// ratio or log. Off by default — it edits the recorded data — but a scan
    /// with a dropped or negative ion-chamber point is otherwise all `NaN`/`inf`
    /// at that point and drops out of the plot's autoscale.
    pub clamp_monitors: bool,
    /// Why the last header-count change was refused, shown under the field.
    skip_error: Option<String>,
    /// The header count shown while its field is dragged or typed; the file
    /// is re-read with it once, when the edit ends.
    skip_edit: Option<usize>,
}

impl ImportState {
    pub fn open(path: &Path) -> Result<Self, ReadError> {
        ColumnFile::from_path(path).map(Self::new)
    }

    /// Seed a chooser from a freshly-read file, guessing roles from its labels.
    pub fn new(file: ColumnFile) -> Self {
        let roles = file.guess_roles();
        let read = Reading::new(file);
        // Default to Raw when the file already carries a mu column and no
        // transmission monitor, or has no two columns for the monitors;
        // otherwise transmission.
        let labelled_mu = roles.mu.is_some() && roles.it.is_none();
        let mode = if labelled_mu || read.i0.is_none() || read.it.is_none() {
            ImportMode::Raw
        } else {
            ImportMode::Transmission
        };
        Self {
            read,
            mode,
            number_outputs: false,
            clamp_monitors: false,
            skip_error: None,
            skip_edit: None,
        }
    }

    /// The file the columns are picked on.
    pub fn file(&self) -> &ColumnFile {
        &self.read.file
    }

    /// What [`read_columns`] tells of the file, for the columns picked now.
    pub fn left_out(&self) -> Option<String> {
        let used = self
            .to_spec()
            .map_or_else(|_| Vec::new(), |s| columns_used(&s, self.reference()));
        left_out(&self.read.file, &used)
    }

    pub fn header_skip(&self) -> Option<usize> {
        self.read.skip
    }

    /// Re-read the source file with `skip` header lines (`None` = auto-detect),
    /// keeping the picks whose columns are still there. When the file cannot
    /// be read that way nothing changes.
    pub fn set_header_skip(&mut self, skip: Option<usize>) -> Result<(), String> {
        self.read = self.read.again(skip)?;
        Ok(())
    }

    /// Read the file again with the header count typed or dragged so far.
    fn end_edit(&mut self) {
        if let Some(n) = self.skip_edit.take() {
            self.reread(Some(n));
        }
    }

    /// [`set_header_skip`](Self::set_header_skip), a refusal shown under the
    /// field.
    fn reread(&mut self, skip: Option<usize>) {
        self.skip_error = self
            .set_header_skip(skip)
            .err()
            .map(|e| format!("Header lines not changed: {e}"));
    }

    /// The monitor-reading policy the current selection asks for.
    pub fn monitor_policy(&self) -> MonitorPolicy {
        if self.clamp_monitors {
            MonitorPolicy::ClampNonPositive
        } else {
            MonitorPolicy::AsRecorded
        }
    }

    /// Turn the current selection into a [`MuSpec`].
    pub fn to_spec(&self) -> Result<MuSpec, String> {
        let read = &self.read;
        Ok(match self.mode {
            ImportMode::Transmission => MuSpec::Transmission {
                energy: read.energy,
                i0: read.i0.ok_or("Transmission mode needs an I0 column")?,
                it: read.it.ok_or("Transmission mode needs an It column")?,
            },
            ImportMode::Fluorescence => MuSpec::Fluorescence {
                energy: read.energy,
                i0: read.i0.ok_or("Fluorescence mode needs an I0 column")?,
                channels: read.channels.iter().copied().collect(),
            },
            ImportMode::Reference => MuSpec::Reference {
                energy: read.energy,
                iref: read.iref.ok_or("Reference mode needs an I_ref column")?,
                it: read.it.ok_or("Reference mode needs an It column")?,
            },
            ImportMode::Raw => MuSpec::Raw {
                energy: read.energy,
                mu: read.mu.ok_or("Raw mode needs a μ column")?,
            },
        })
    }

    /// The setup a batch reads its files with, as chosen now.
    pub fn batch_setup(&self) -> Result<BatchSetup, String> {
        Ok(BatchSetup {
            spec: self.to_spec()?,
            reference: self.reference(),
            skip: self.header_skip(),
            monitors: self.monitor_policy(),
            number: self.number_outputs,
            source: self.read.file.path.clone(),
        })
    }

    /// The reference foil's columns each group keeps, for Align by reference:
    /// Iₜ and I_ref when both have a column. A Raw μ file reads no monitors, so
    /// it keeps none.
    pub fn reference(&self) -> Option<ReferenceColumns> {
        let iref = self.read.iref.filter(|_| self.mode != ImportMode::Raw)?;
        Some(ReferenceColumns {
            it: self.read.it?,
            iref,
        })
    }

    /// MCP `open_data`: the reading-format chooser's controls — Mode, the role
    /// columns (an index or a column label), the fluorescence channel set, the
    /// header-line override, numbering and clamping.
    pub fn apply_mcp(&mut self, a: &crate::mcp::OpenDataArgs) -> Result<(), String> {
        // A column is named against the header count the same call gives.
        let mut next = self.clone();
        next.set_mcp(a)?;
        *self = next;
        Ok(())
    }

    fn set_mcp(&mut self, a: &crate::mcp::OpenDataArgs) -> Result<(), String> {
        if let Some(n) = &a.header_lines {
            // The field's range, and -1 for its "auto" button.
            let max = (self.read.file.header.len() + self.read.file.nrows()) as i64;
            let n = Limit::new("header_lines", -1..=max).check(n)?;
            self.set_header_skip(usize::try_from(n).ok())
                .map_err(|e| format!("header_lines {n}: {e}"))?;
            self.skip_error = None;
        }
        if let Some(m) = &a.mode {
            self.mode = match m.to_ascii_lowercase().as_str() {
                "transmission" => ImportMode::Transmission,
                "fluorescence" => ImportMode::Fluorescence,
                "reference" => ImportMode::Reference,
                "raw" => ImportMode::Raw,
                other => {
                    return Err(format!(
                        "unknown mode {other:?}; one of transmission, fluorescence, reference, raw"
                    ));
                }
            };
        }
        for (arg, name) in [
            (&a.energy, "energy"),
            (&a.i0, "i0"),
            (&a.it, "it"),
            (&a.mu, "mu"),
        ] {
            if let Some(col) = arg {
                let idx = self.column_index(col, name)?;
                match name {
                    "energy" => pick_energy(&mut self.read.energy, idx),
                    "i0" => self.read.i0 = Some(idx),
                    "it" => self.read.it = Some(idx),
                    _ => self.read.mu = Some(idx),
                }
            }
        }
        if let Some(unit) = &a.energy_unit {
            self.read.energy.unit = match unit.to_ascii_lowercase().as_str() {
                "auto" => None,
                "ev" => Some(EnergyUnit::Ev),
                "kev" => Some(EnergyUnit::Kev),
                _ => {
                    return Err(format!(
                        "unknown energy_unit {unit:?}; one of auto, eV, keV"
                    ));
                }
            };
        }
        if let Some(col) = &a.iref {
            self.read.iref = match col.as_str() {
                "none" => None,
                c => Some(self.column_index(c, "iref")?),
            };
        }
        if let Some(chs) = &a.channels {
            self.read.channels = chs
                .iter()
                .map(|c| self.column_index(c, "channels"))
                .collect::<Result<_, _>>()?;
        }
        if let Some(v) = a.number_outputs {
            self.number_outputs = v;
        }
        if let Some(v) = a.clamp_monitors {
            self.clamp_monitors = v;
        }
        Ok(())
    }

    /// A column given as a 0-based index or a label (exact, then
    /// case-insensitive), for the field `name`.
    fn column_index(&self, col: &str, name: &str) -> Result<usize, String> {
        let labels = &self.read.file.labels;
        if let Ok(i) = col.trim().parse::<usize>() {
            return if i < labels.len() {
                Ok(i)
            } else {
                Err(format!(
                    "{name}: column index {i} out of range ({} columns)",
                    labels.len()
                ))
            };
        }
        let labelled = |same: &dyn Fn(&str) -> bool| {
            only(
                (0..labels.len()).filter(|&i| same(&labels[i])),
                "columns",
                col,
            )
            .map_err(|e| format!("{name}: {e}"))
        };
        match labelled(&|l| l == col)? {
            Some(i) => Ok(i),
            None => labelled(&|l| l.eq_ignore_ascii_case(col))?
                .ok_or_else(|| format!("{name}: no column {col:?}; columns are {labels:?}")),
        }
    }

    /// The chooser's state as text: file, header lines, shape, Mode, the role
    /// columns as `index:label`, the unit of the energies, and the two flags.
    pub fn summary(&self) -> String {
        let read = &self.read;
        let col = |i: usize| -> String {
            format!(
                "{i}:{}",
                read.file.labels.get(i).map(String::as_str).unwrap_or("?")
            )
        };
        let pick = |i: Option<usize>| i.map_or_else(|| "none".to_owned(), col);
        let roles = match self.mode {
            ImportMode::Transmission => format!(
                "transmission: energy {}, i0 {}, it {}",
                col(read.energy.index),
                pick(read.i0),
                pick(read.it)
            ),
            ImportMode::Fluorescence => {
                let chs: Vec<String> = read.channels.iter().map(|&i| col(i)).collect();
                format!(
                    "fluorescence: energy {}, i0 {}, channels [{}]",
                    col(read.energy.index),
                    pick(read.i0),
                    chs.join(", ")
                )
            }
            ImportMode::Reference => format!(
                "reference: energy {}, it {}, iref {}",
                col(read.energy.index),
                pick(read.it),
                pick(read.iref)
            ),
            ImportMode::Raw => format!(
                "raw: energy {}, mu {}",
                col(read.energy.index),
                pick(read.mu)
            ),
        };
        let foil = match self.reference() {
            Some(r) => format!("it {}, iref {}", col(r.it), col(r.iref)),
            None => "none".to_owned(),
        };
        let header = match read.skip {
            Some(n) => format!("{n} (forced; auto {})", read.detected),
            None => format!("{} (auto)", read.detected),
        };
        let left_out = self
            .left_out()
            .map_or_else(String::new, |s| format!("\n{s}"));
        format!(
            "file: {}\nheader lines: {header}; {} columns × {} data points{left_out}\nmode: {roles}\nreference foil kept: {foil}\nenergy unit: {}\nnumber outputs = {}; clamp monitors = {}",
            read.file
                .path
                .as_ref()
                .map_or_else(|| "(text)".to_owned(), |p| p.display().to_string()),
            read.file.ncols(),
            read.file.nrows(),
            unit_name(
                read.energy.unit,
                read.file.guess_energy_unit(read.energy.index)
            ),
            self.number_outputs,
            self.clamp_monitors
        )
    }

    /// Render the reading-format chooser (header-line count, full-file preview,
    /// Mode, column roles). The Open-data window's "Autobk Start" builds μ(E) from
    /// the current selection, so this renders controls only.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        if let Some(p) = &self.read.file.path {
            ui.label(format!("File: {}", p.display()));
        }
        // The original "Change reading format" readout, with the header-line
        // count made editable: the reader auto-detects the header (everything
        // before the first all-numeric line), but a numeric header line can fool
        // it, so let the user force the skip. Editing forces that count and
        // re-reads; "auto" returns to detection (the only mode that copes with a
        // batch whose files have differing header counts).
        let auto = self.read.detected;
        let mut new_skip = None;
        ui.horizontal(|ui| {
            ui.label("Header lines:");
            let mut n = self.skip_edit.or(self.read.skip).unwrap_or(auto);
            let max = self.read.file.header.len() + self.read.file.nrows();
            let r = ui
                .add(crate::widgets::number(&mut n).range(0..=max))
                .on_hover_text("Lines to treat as header (skip) before the data");
            if r.changed() {
                self.skip_edit = Some(n);
            }
            if !r.has_focus() && !r.dragged() {
                new_skip = self.skip_edit.take().map(Some);
            }
            match self.read.skip {
                Some(_) => {
                    ui.weak(format!("(auto: {auto})"));
                    if ui.small_button("auto").on_hover_text("Re-detect").clicked() {
                        new_skip = Some(None);
                    }
                }
                None => {
                    ui.weak("(auto)");
                }
            }
        });
        if let Some(skip) = new_skip {
            self.reread(skip);
        }
        when_some(ui, self.skip_error.as_ref(), |ui, e| {
            ui.colored_label(ui.visuals().error_fg_color, e)
        });
        let left_out = self.left_out();
        let Reading {
            file,
            energy,
            i0,
            it,
            iref,
            mu,
            channels,
            ..
        } = &mut self.read;
        let labels = &file.labels;
        ui.weak(format!(
            "{} columns × {} data points",
            file.ncols(),
            file.nrows()
        ));
        when_some(ui, left_out, |ui, left_out| {
            ui.colored_label(ui.visuals().warn_fg_color, left_out)
        });

        // File preview (the original "File preview" pane): the full file — the
        // header metadata block followed by *every* data row, each line-numbered
        // as XAFSView does, so the right columns can be picked by inspecting the
        // header. Rendered with `show_rows` so only the visible lines are laid out
        // (a several-hundred-row scan stays cheap).
        let header_n = file.header.len();
        let ncols = file.ncols();
        let total = header_n + file.nrows();
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace);
        egui::CollapsingHeader::new("File preview")
            .default_open(true)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(240.0)
                    .auto_shrink([false, true])
                    .show_rows(ui, row_h, total, |ui, range| {
                        for i in range {
                            if i < header_n {
                                ui.monospace(format!("{:>4}  {}", i + 1, file.header[i]));
                            } else {
                                let r = i - header_n;
                                let mut row = String::new();
                                for c in 0..ncols {
                                    if let Some(col) = file.column(c) {
                                        row.push_str(&format!(" {:>11}", statistic(col[r], 5)));
                                    }
                                }
                                ui.monospace(format!("{:>4} {row}", i + 1));
                            }
                        }
                    });
            });
        ui.separator();

        ui.horizontal_wrapped(|ui| {
            ui.label("Mode:");
            ui.radio_value(&mut self.mode, ImportMode::Transmission, "Transmission");
            ui.radio_value(&mut self.mode, ImportMode::Fluorescence, "Fluorescence");
            ui.radio_value(&mut self.mode, ImportMode::Reference, "Reference");
            ui.radio_value(&mut self.mode, ImportMode::Raw, "Raw μ");
        });
        ui.add_space(4.0);

        ui.horizontal_wrapped(|ui| {
            let mut index = Some(energy.index);
            column_combo(ui, "imp_energy", "Energy", &mut index, labels);
            if let Some(index) = index {
                pick_energy(energy, index);
            }
            let guess = file.guess_energy_unit(energy.index);
            let name = ui.label("Energy unit");
            egui::ComboBox::from_id_salt("imp_energy_unit")
                .selected_text(unit_name(energy.unit, guess))
                .show_ui(ui, |ui| {
                    for unit in [None, Some(EnergyUnit::Ev), Some(EnergyUnit::Kev)] {
                        ui.selectable_value(&mut energy.unit, unit, unit_name(unit, guess));
                    }
                })
                .response
                .labelled_by(name.id)
                .on_hover_text(
                    "The unit the files have their energies in; auto goes by each file's \
                     numbers and the column's label or XDI unit",
                );
        });
        ui.scope(|ui| match self.mode {
            ImportMode::Transmission => {
                column_combo(ui, "imp_i0", "I₀", i0, labels);
                column_combo(ui, "imp_it", "Iₜ", it, labels);
                ui.weak("Reference foil, kept for Align (Iₜ above):");
                optional_column_combo(ui, "imp_iref", "I_ref", iref, labels);
            }
            ImportMode::Fluorescence => {
                column_combo(ui, "imp_i0", "I₀", i0, labels);
                ui.label("Fluorescence channels (summed):");
                egui::ScrollArea::vertical()
                    .max_height(140.0)
                    .show(ui, |ui| {
                        for (i, lbl) in labels.iter().enumerate() {
                            let mut on = channels.contains(&i);
                            if ui.checkbox(&mut on, lbl.as_str()).changed() {
                                if on {
                                    channels.insert(i);
                                } else {
                                    channels.remove(&i);
                                }
                            }
                        }
                    });
                ui.weak("Reference foil, kept for Align:");
                column_combo(ui, "imp_it", "Iₜ", it, labels);
                optional_column_combo(ui, "imp_iref", "I_ref", iref, labels);
            }
            ImportMode::Reference => {
                column_combo(ui, "imp_it", "Iₜ", it, labels);
                optional_column_combo(ui, "imp_iref", "I_ref", iref, labels);
            }
            ImportMode::Raw => {
                column_combo(ui, "imp_mu", "μ column", mu, labels);
            }
        });

        // Raw μ reads a precomputed column and never divides by a monitor, so the
        // policy has nothing to act on there — don't offer a control that does
        // nothing.
        if self.mode != ImportMode::Raw {
            ui.add_space(4.0);
            ui.checkbox(&mut self.clamp_monitors, "Clamp non-positive counts to 1")
                .on_hover_text(
                    "A monitor reading ≤ 0 (dropped point, over-subtracted baseline) makes the \
                 ratio non-finite and drops the scan out of the plot's autoscale. Flooring \
                 those counts at 1 keeps the rest of the scan visible — but it edits the \
                 recorded data, so leave it off unless the plot needs it.",
                );
        }
    }
}

/// The energies are in column `index`: another column than before is read in
/// the unit its own numbers show, whatever was chosen for that one.
fn pick_energy(energy: &mut EnergyColumn, index: usize) {
    if index != energy.index {
        *energy = EnergyColumn::guessed(index);
    }
}

/// The unit chosen, or what `guess` gives for the file shown.
fn unit_name(unit: Option<EnergyUnit>, guess: EnergyUnit) -> String {
    match unit {
        Some(unit) => unit.to_string(),
        None => format!("auto ({guess})"),
    }
}

/// [`column_combo`] with a "none" entry, for a column a file may lack.
fn optional_column_combo(
    ui: &mut egui::Ui,
    id_salt: &str,
    label: &str,
    current: &mut Option<usize>,
    labels: &[String],
) {
    ui.horizontal(|ui| {
        let name = ui.label(label);
        let selected = current
            .and_then(|i| labels.get(i).cloned())
            .unwrap_or_else(|| "none".to_owned());
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(selected)
            .show_ui(ui, |ui| {
                ui.selectable_value(current, None, "none");
                for (i, l) in labels.iter().enumerate() {
                    ui.selectable_value(current, Some(i), l.as_str());
                }
            })
            .response
            .labelled_by(name.id);
    });
}

/// A labelled combo box that selects a column index by its label; "none"
/// stands while the file has no column for it.
fn column_combo(
    ui: &mut egui::Ui,
    id_salt: &str,
    label: &str,
    current: &mut Option<usize>,
    labels: &[String],
) {
    ui.horizontal(|ui| {
        let name = ui.label(label);
        let selected = current
            .and_then(|i| labels.get(i).cloned())
            .unwrap_or_else(|| "none".to_owned());
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for (i, l) in labels.iter().enumerate() {
                    ui.selectable_value(current, Some(i), l.as_str());
                }
            })
            .response
            .labelled_by(name.id);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transmission_file_seeds_transmission_spec() {
        // energy, i0, itrans, mutrans — both a transmission monitor and a mu
        // column exist, so transmission wins and the mu column is ignored.
        let cf = ColumnFile::from_text(
            "# Column.1: energy eV\n# Column.2: i0\n# Column.3: itrans\n# Column.4: mutrans\n\
             10 1 0.5 -0.69\n20 2 0.9 -0.80\n",
        )
        .unwrap();
        let st = ImportState::new(cf);
        assert!(matches!(st.mode, ImportMode::Transmission));
        match st.to_spec().unwrap() {
            MuSpec::Transmission { energy, i0, it } => {
                assert_eq!((energy.index, i0, it), (0, 1, 2));
            }
            _ => panic!("expected Transmission spec"),
        }
    }

    #[test]
    fn unlabeled_file_seeds_positional_energy_i0_it() {
        // No column name matches a role keyword, so the seed falls back to the
        // canonical transmission layout: Energy=col1, I0=col2, It=col3.
        let cf = ColumnFile::from_text("# a b c\n10 1 0.5\n20 2 0.9\n").unwrap();
        let st = ImportState::new(cf);
        assert!(matches!(st.mode, ImportMode::Transmission));
        match st.to_spec().unwrap() {
            MuSpec::Transmission { energy, i0, it } => {
                assert_eq!((energy.index, i0, it), (0, 1, 2));
            }
            _ => panic!("expected Transmission spec"),
        }
    }

    #[test]
    fn mu_only_file_seeds_raw_spec() {
        let cf = ColumnFile::from_text("# energy xmu\n10 0.1\n20 0.2\n").unwrap();
        let st = ImportState::new(cf);
        assert!(matches!(st.mode, ImportMode::Raw));
        match st.to_spec().unwrap() {
            MuSpec::Raw { energy, mu } => assert_eq!((energy.index, mu), (0, 1)),
            _ => panic!("expected Raw spec"),
        }
    }

    #[test]
    fn mcp_sets_mode_and_columns_by_index_or_label() {
        let cf = ColumnFile::from_text("# e i0 c1 c2 c3\n1 100 1 2 3\n2 200 4 5 6\n").unwrap();
        let mut st = ImportState::new(cf);
        let args = |mode: &str, energy: &str, chs: Vec<&str>| crate::mcp::OpenDataArgs {
            dir: None,
            stage: None,
            unstage: None,
            clear: None,
            mode: Some(mode.into()),
            energy: Some(energy.into()),
            energy_unit: None,
            i0: Some("I0".into()),
            it: None,
            iref: None,
            mu: None,
            channels: Some(chs.into_iter().map(String::from).collect()),
            header_lines: None,
            number_outputs: Some(true),
            clamp_monitors: None,
            start: None,
        };
        st.apply_mcp(&args("fluorescence", "0", vec!["c1", "4"]))
            .unwrap();
        match st.to_spec().unwrap() {
            MuSpec::Fluorescence {
                energy,
                i0,
                channels,
            } => assert_eq!((energy.index, i0, channels), (0, 1, vec![2, 4])),
            _ => panic!("expected Fluorescence spec"),
        }
        assert!(st.number_outputs);
        let text = st.summary();
        assert!(
            text.contains("mode: fluorescence: energy 0:e, i0 1:i0, channels [2:c1, 4:c3]"),
            "{text}"
        );
        assert!(
            st.apply_mcp(&args("raw", "9", vec![]))
                .unwrap_err()
                .contains("out of range")
        );
        assert!(
            st.apply_mcp(&args("raw", "nope", vec![]))
                .unwrap_err()
                .contains("no column")
        );
        assert!(
            st.apply_mcp(&args("xafs", "0", vec![]))
                .unwrap_err()
                .contains("unknown mode")
        );
    }

    /// The reference foil is kept in every mode that reads monitors, can be
    /// set to none, and Reference mode cannot be built without it.
    #[test]
    fn the_reference_foil_columns_follow_the_iref_choice() {
        let cf = ColumnFile::from_text("# e i0 it iref\n1 100 50 25\n2 100 40 20\n").unwrap();
        let mut st = ImportState::new(cf);
        let foil = Some(ReferenceColumns { it: 2, iref: 3 });
        assert_eq!(st.reference(), foil);
        st.mode = ImportMode::Fluorescence;
        assert_eq!(st.reference(), foil);
        st.mode = ImportMode::Raw;
        assert_eq!(st.reference(), None);
        let iref = |c: &str| crate::mcp::OpenDataArgs {
            dir: None,
            stage: None,
            unstage: None,
            clear: None,
            mode: Some("reference".into()),
            energy: None,
            energy_unit: None,
            i0: None,
            it: None,
            iref: Some(c.into()),
            mu: None,
            channels: None,
            header_lines: None,
            number_outputs: None,
            clamp_monitors: None,
            start: None,
        };
        st.apply_mcp(&iref("none")).unwrap();
        assert_eq!(st.reference(), None);
        assert!(st.summary().contains("reference foil kept: none"));
        assert!(st.to_spec().unwrap_err().contains("I_ref"));
        st.apply_mcp(&iref("iref")).unwrap();
        assert_eq!(st.reference(), foil);
        assert!(st.to_spec().is_ok());
        let none = ColumnFile::from_text("# e i0 it\n1 100 50\n2 100 40\n").unwrap();
        assert_eq!(ImportState::new(none).reference(), None);
    }

    #[test]
    fn fluorescence_spec_collects_checked_channels() {
        let cf = ColumnFile::from_text("# e i0 c1 c2 c3\n1 100 1 2 3\n2 200 4 5 6\n").unwrap();
        let mut st = ImportState::new(cf);
        st.mode = ImportMode::Fluorescence;
        st.read.i0 = Some(1);
        st.read.channels = [2, 4].into(); // c1 and c3
        match st.to_spec().unwrap() {
            MuSpec::Fluorescence {
                energy,
                i0,
                channels,
            } => {
                assert_eq!((energy.index, i0), (0, 1));
                assert_eq!(channels, vec![2, 4]);
            }
            _ => panic!("expected Fluorescence spec"),
        }
    }

    fn temp_file(name: &str, text: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("xafsview_import_{}_{name}", std::process::id()));
        std::fs::write(&p, text).expect("write temp file");
        p
    }

    #[test]
    fn a_header_count_the_file_cannot_be_read_with_is_refused() {
        let p = temp_file("skip.dat", "# a b c\n10 1 0.5\n20 2 0.9\n");
        let mut st = ImportState::new(ColumnFile::from_path(&p).unwrap());
        st.set_header_skip(Some(2)).expect("one data row left");
        assert_eq!((st.header_skip(), st.read.file.nrows()), (Some(2), 1));
        assert!(st.set_header_skip(Some(3)).is_err(), "no data rows left");
        std::fs::remove_file(&p).ok();
        assert_eq!((st.header_skip(), st.read.file.nrows()), (Some(2), 1));
    }
}
