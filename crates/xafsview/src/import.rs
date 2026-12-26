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
    ColumnFile, EnergyColumn, EnergyUnit, LabelRole, MonitorPolicy, MuSpec, ReadError,
    ReferenceColumns,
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

/// What was picked by hand; `None` is what was not. A pick holds while the
/// file has its column.
#[derive(Clone, Default, PartialEq)]
struct Picks {
    mode: Option<ImportMode>,
    energy: Option<usize>,
    /// The unit of the energies, and the column it was picked for. It is what
    /// they are read in whenever they are that column.
    unit: Option<(usize, EnergyUnit)>,
    i0: Option<usize>,
    it: Option<usize>,
    /// `Some(None)` is the "none" of a file without a reference foil.
    iref: Option<Option<usize>>,
    mu: Option<usize>,
    channels: Option<BTreeSet<usize>>,
}

impl Picks {
    /// The unit is forgotten with a pick of another column than its own.
    fn pick_energy(&mut self, column: usize) {
        self.energy = Some(column);
        self.unit = self.unit.filter(|&(of, _)| of == column);
    }
}

/// What a file is read with: the picks, and a guess for the rest.
#[derive(Clone)]
struct Roles {
    mode: ImportMode,
    energy: EnergyColumn,
    /// The unit the numbers of the energy column show.
    unit_guess: EnergyUnit,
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

/// The column of the energies among those that are `free`: the one the labels
/// name, or else the first, but one that a label gives to a time or a point
/// number only when none is left, and one it gives to a monitor or mu last.
pub(crate) fn energy_column(file: &ColumnFile, free: impl Fn(&usize) -> bool) -> Option<usize> {
    let labels = file.label_roles();
    let unlikely = |c: &usize| match labels.get(*c).copied().flatten() {
        None | Some(LabelRole::Energy | LabelRole::Axis) => 0,
        Some(LabelRole::Other) => 1,
        Some(_) => 2,
    };
    let named = file.guess_roles().energy.filter(&free);
    named.or_else(|| (0..file.ncols()).filter(free).min_by_key(unlikely))
}

impl Roles {
    /// A role not picked goes to the column the labels name for it, and I0 and
    /// It else to their place in the canonical transmission layout (Energy=col1,
    /// I0=col2, It=col3) or to any column left, unless its label says it is
    /// something else; It only in a mode that reads it, not for the reference
    /// foil. No guess is a column picked for a role the mode reads, nor one
    /// another guess has; mu, which is read without monitors, is only kept off
    /// the energies.
    fn of(file: &ColumnFile, picks: &Picks) -> Self {
        let named = file.guess_roles();
        let ncols = file.ncols();
        // Without an It, what the labels name instead: mu or If. Raw too when
        // there are no two columns for the monitors. The picks do not matter:
        // choosing a column must not change the mode it is chosen in.
        let guess = if ncols < 3 || (named.mu.is_some() && named.it.is_none()) {
            ImportMode::Raw
        } else if named.iflu.is_some() && named.it.is_none() {
            ImportMode::Fluorescence
        } else {
            ImportMode::Transmission
        };
        let mode = picks.mode.unwrap_or(guess);

        let there = |pick: Option<usize>| pick.filter(|&c| c < ncols);
        let (i0, it, mu) = (there(picks.i0), there(picks.it), there(picks.mu));
        let iref = picks.iref.filter(|&pick| there(pick) == pick);
        let channels = picks.channels.as_ref().and_then(|picks| {
            let left: BTreeSet<usize> = picks.range(..ncols).copied().collect();
            (picks.is_empty() || !left.is_empty()).then_some(left)
        });
        let foil = [it, iref.flatten()];
        let mut taken: BTreeSet<usize> = match mode {
            ImportMode::Raw => mu.into_iter().collect(),
            ImportMode::Reference => foil.into_iter().flatten().collect(),
            ImportMode::Transmission => foil.into_iter().chain([i0]).flatten().collect(),
            ImportMode::Fluorescence => channels.iter().flatten().copied().chain(i0).collect(),
        };
        // In Fluorescence It and Iref are only the foil's: a column picked for
        // one is still the I0 or the channel its label names, and the other
        // guesses keep off it.
        let spare = |c: &usize| mode != ImportMode::Fluorescence || !foil.contains(&Some(*c));

        let free = |c: &usize| spare(c) && !taken.contains(c);
        let energy = there(picks.energy)
            .or(energy_column(file, free))
            .unwrap_or(0);
        taken.insert(energy);

        let mut by_name = |name: Option<usize>| name.filter(|&c| taken.insert(c));
        let i0 = i0.or_else(|| by_name(named.i0));
        let it = it.or_else(|| by_name(named.it.filter(spare)));
        let iref = iref.unwrap_or_else(|| by_name(named.iref.filter(spare)));
        let channels = channels.unwrap_or_else(|| by_name(named.iflu).into_iter().collect());
        let labels = file.label_roles();
        let may_be = |c: usize, role| {
            let said = labels.get(c).copied().flatten();
            said.is_none_or(|said| said == role)
        };
        let place = |canonical: usize| [canonical].into_iter().chain(0..ncols);
        let mut by_place = |canonical, role| {
            let mut columns = place(canonical).filter(|c| *c < ncols && spare(c));
            columns.find(|&c| may_be(c, role) && taken.insert(c))
        };
        let i0 = i0.or_else(|| by_place(1, LabelRole::I0));
        let it = match mode {
            ImportMode::Transmission | ImportMode::Reference => {
                it.or_else(|| by_place(2, LabelRole::It))
            }
            ImportMode::Fluorescence | ImportMode::Raw => it,
        };
        let mu = mu.or(named.mu.filter(|&c| c != energy)).or_else(|| {
            let columns = place(1).filter(|&c| c < ncols && c != energy);
            columns.min_by_key(|&c| !may_be(c, LabelRole::Mu))
        });

        let unit = picks.unit.filter(|&(index, _)| index == energy);
        Self {
            mode,
            energy: EnergyColumn {
                index: energy,
                unit: unit.map(|(_, unit)| unit),
            },
            unit_guess: file.guess_energy_unit(energy),
            i0,
            it,
            iref,
            mu,
            channels,
        }
    }
}

/// A file as read with one header count, what was picked on it, and the roles
/// its columns have by that.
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
    picks: Picks,
    roles: Roles,
}

impl Reading {
    fn new(file: ColumnFile) -> Self {
        let picks = Picks::default();
        Self {
            skip: None,
            detected: file.header.len(),
            roles: Roles::of(&file, &picks),
            picks,
            file,
        }
    }

    fn pick(&mut self, picks: Picks) {
        self.roles = Roles::of(&self.file, &picks);
        self.picks = picks;
    }

    /// The file read again with `skip` header lines, with the same picks.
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
        Ok(Self {
            skip,
            detected,
            roles: Roles::of(&file, &self.picks),
            picks: self.picks.clone(),
            file,
        })
    }
}

/// The loaded file plus the in-progress column-role selection.
#[derive(Clone)]
pub struct ImportState {
    read: Reading,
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
        Self {
            read: Reading::new(file),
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
    /// keeping the picks. When the file cannot be read that way nothing
    /// changes.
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
        let roles = &self.read.roles;
        Ok(match roles.mode {
            ImportMode::Transmission => MuSpec::Transmission {
                energy: roles.energy,
                i0: roles.i0.ok_or("Transmission mode needs an I0 column")?,
                it: roles.it.ok_or("Transmission mode needs an It column")?,
            },
            ImportMode::Fluorescence => MuSpec::Fluorescence {
                energy: roles.energy,
                i0: roles.i0.ok_or("Fluorescence mode needs an I0 column")?,
                channels: roles.channels.iter().copied().collect(),
            },
            ImportMode::Reference => MuSpec::Reference {
                energy: roles.energy,
                iref: roles.iref.ok_or("Reference mode needs an I_ref column")?,
                it: roles.it.ok_or("Reference mode needs an It column")?,
            },
            ImportMode::Raw => MuSpec::Raw {
                energy: roles.energy,
                mu: roles.mu.ok_or("Raw mode needs a μ column")?,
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
        let roles = &self.read.roles;
        let iref = roles.iref.filter(|_| roles.mode != ImportMode::Raw)?;
        Some(ReferenceColumns {
            it: roles.it?,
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
        let mut picks = self.read.picks.clone();
        if let Some(m) = &a.mode {
            picks.mode = Some(match m.to_ascii_lowercase().as_str() {
                "transmission" => ImportMode::Transmission,
                "fluorescence" => ImportMode::Fluorescence,
                "reference" => ImportMode::Reference,
                "raw" => ImportMode::Raw,
                other => {
                    return Err(format!(
                        "unknown mode {other:?}; one of transmission, fluorescence, reference, raw"
                    ));
                }
            });
        }
        if let Some(col) = &a.energy {
            picks.pick_energy(self.column_index(col, "energy")?);
        }
        for (arg, name, pick) in [
            (&a.i0, "i0", &mut picks.i0),
            (&a.it, "it", &mut picks.it),
            (&a.mu, "mu", &mut picks.mu),
        ] {
            if let Some(col) = arg {
                *pick = Some(self.column_index(col, name)?);
            }
        }
        if let Some(col) = &a.iref {
            picks.iref = Some(match col.as_str() {
                "none" => None,
                c => Some(self.column_index(c, "iref")?),
            });
        }
        if let Some(chs) = &a.channels {
            let channels = chs.iter().map(|c| self.column_index(c, "channels"));
            picks.channels = Some(channels.collect::<Result<_, _>>()?);
        }
        self.read.pick(picks);
        if let Some(unit) = &a.energy_unit {
            let unit = match unit.to_ascii_lowercase().as_str() {
                "auto" => None,
                "ev" => Some(EnergyUnit::Ev),
                "kev" => Some(EnergyUnit::Kev),
                _ => {
                    return Err(format!(
                        "unknown energy_unit {unit:?}; one of auto, eV, keV"
                    ));
                }
            };
            let index = self.read.roles.energy.index;
            self.read.pick(Picks {
                unit: unit.map(|unit| (index, unit)),
                ..self.read.picks.clone()
            });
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
        let Reading { file, roles, .. } = &self.read;
        let col = |i: usize| -> String {
            format!(
                "{i}:{}",
                file.labels.get(i).map(String::as_str).unwrap_or("?")
            )
        };
        let pick = |i: Option<usize>| i.map_or_else(|| "none".to_owned(), col);
        let mode = match roles.mode {
            ImportMode::Transmission => format!(
                "transmission: energy {}, i0 {}, it {}",
                col(roles.energy.index),
                pick(roles.i0),
                pick(roles.it)
            ),
            ImportMode::Fluorescence => {
                let chs: Vec<String> = roles.channels.iter().map(|&i| col(i)).collect();
                format!(
                    "fluorescence: energy {}, i0 {}, channels [{}]",
                    col(roles.energy.index),
                    pick(roles.i0),
                    chs.join(", ")
                )
            }
            ImportMode::Reference => format!(
                "reference: energy {}, it {}, iref {}",
                col(roles.energy.index),
                pick(roles.it),
                pick(roles.iref)
            ),
            ImportMode::Raw => format!(
                "raw: energy {}, mu {}",
                col(roles.energy.index),
                pick(roles.mu)
            ),
        };
        let foil = match self.reference() {
            Some(r) => format!("it {}, iref {}", col(r.it), col(r.iref)),
            None => match (roles.iref, roles.mode) {
                (Some(iref), mode) if mode != ImportMode::Raw => {
                    format!("none, iref {} needs an it column", col(iref))
                }
                _ => "none".to_owned(),
            },
        };
        let header = match self.read.skip {
            Some(n) => format!("{n} (forced; auto {})", self.read.detected),
            None => format!("{} (auto)", self.read.detected),
        };
        let left_out = self
            .left_out()
            .map_or_else(String::new, |s| format!("\n{s}"));
        format!(
            "file: {}\nheader lines: {header}; {} columns × {} data points{left_out}\nmode: {mode}\nreference foil kept: {foil}\nenergy unit: {}\nnumber outputs = {}; clamp monitors = {}",
            file.path
                .as_ref()
                .map_or_else(|| "(text)".to_owned(), |p| p.display().to_string()),
            file.ncols(),
            file.nrows(),
            unit_name(roles.energy.unit, roles.unit_guess),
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
            file, picks, roles, ..
        } = &self.read;
        let mut picks = picks.clone();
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
            for (mode, name) in [
                (ImportMode::Transmission, "Transmission"),
                (ImportMode::Fluorescence, "Fluorescence"),
                (ImportMode::Reference, "Reference"),
                (ImportMode::Raw, "Raw μ"),
            ] {
                if ui.radio(roles.mode == mode, name).clicked() {
                    picks.mode = Some(mode);
                }
            }
        });
        ui.add_space(4.0);

        ui.horizontal_wrapped(|ui| {
            let mut energy = None;
            let current = Some(roles.energy.index);
            column_combo(ui, "imp_energy", "Energy", current, &mut energy, labels);
            if let Some(column) = energy {
                picks.pick_energy(column);
            }
            let name = ui.label("Energy unit");
            egui::ComboBox::from_id_salt("imp_energy_unit")
                .selected_text(unit_name(roles.energy.unit, roles.unit_guess))
                .show_ui(ui, |ui| {
                    for unit in [None, Some(EnergyUnit::Ev), Some(EnergyUnit::Kev)] {
                        let name = unit_name(unit, roles.unit_guess);
                        if ui
                            .selectable_label(roles.energy.unit == unit, name)
                            .clicked()
                        {
                            picks.unit = unit.map(|unit| (roles.energy.index, unit));
                        }
                    }
                })
                .response
                .labelled_by(name.id)
                .on_hover_text(
                    "The unit the files have their energies in; auto goes by each file's \
                     numbers and the column's label or XDI unit",
                );
        });
        ui.scope(|ui| match roles.mode {
            ImportMode::Transmission => {
                column_combo(ui, "imp_i0", "I₀", roles.i0, &mut picks.i0, labels);
                column_combo(ui, "imp_it", "Iₜ", roles.it, &mut picks.it, labels);
                ui.weak("Reference foil, kept for Align (Iₜ above):");
                iref_combo(ui, roles.iref, &mut picks.iref, labels);
            }
            ImportMode::Fluorescence => {
                column_combo(ui, "imp_i0", "I₀", roles.i0, &mut picks.i0, labels);
                ui.label("Fluorescence channels (summed):");
                egui::ScrollArea::vertical()
                    .max_height(140.0)
                    .show(ui, |ui| {
                        for (i, lbl) in labels.iter().enumerate() {
                            let mut on = roles.channels.contains(&i);
                            if ui.checkbox(&mut on, lbl.as_str()).changed() {
                                let mut channels = roles.channels.clone();
                                if on {
                                    channels.insert(i);
                                } else {
                                    channels.remove(&i);
                                }
                                picks.channels = Some(channels);
                            }
                        }
                    });
                ui.weak("Reference foil, kept for Align:");
                column_combo(ui, "imp_it", "Iₜ", roles.it, &mut picks.it, labels);
                iref_combo(ui, roles.iref, &mut picks.iref, labels);
            }
            ImportMode::Reference => {
                column_combo(ui, "imp_it", "Iₜ", roles.it, &mut picks.it, labels);
                iref_combo(ui, roles.iref, &mut picks.iref, labels);
            }
            ImportMode::Raw => {
                column_combo(ui, "imp_mu", "μ column", roles.mu, &mut picks.mu, labels);
            }
        });

        if picks != self.read.picks {
            self.read.pick(picks);
        }

        // Raw μ reads a precomputed column and never divides by a monitor, so the
        // policy has nothing to act on there — don't offer a control that does
        // nothing.
        if self.read.roles.mode != ImportMode::Raw {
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

/// The unit chosen, or what `guess` gives for the file shown.
fn unit_name(unit: Option<EnergyUnit>, guess: EnergyUnit) -> String {
    match unit {
        Some(unit) => unit.to_string(),
        None => format!("auto ({guess})"),
    }
}

/// A labelled combo box that picks a column by its label; "none" stands while
/// the file has no column for it.
fn column_combo(
    ui: &mut egui::Ui,
    id_salt: &str,
    label: &str,
    current: Option<usize>,
    pick: &mut Option<usize>,
    labels: &[String],
) {
    let entries = (0..labels.len()).map(Some);
    if let Some(column) = clicked_column(ui, id_salt, label, current, entries, labels) {
        *pick = column;
    }
}

/// [`column_combo`] of the reference foil, which has a "none" to pick for a
/// file without one.
fn iref_combo(
    ui: &mut egui::Ui,
    current: Option<usize>,
    pick: &mut Option<Option<usize>>,
    labels: &[String],
) {
    let entries = [None].into_iter().chain((0..labels.len()).map(Some));
    if let Some(column) = clicked_column(ui, "imp_iref", "I_ref", current, entries, labels) {
        *pick = Some(column);
    }
}

fn clicked_column(
    ui: &mut egui::Ui,
    id_salt: &str,
    label: &str,
    current: Option<usize>,
    entries: impl Iterator<Item = Option<usize>>,
    labels: &[String],
) -> Option<Option<usize>> {
    let name = |column: Option<usize>| match column.and_then(|i| labels.get(i)) {
        Some(label) => label.as_str(),
        None => "none",
    };
    let mut clicked = None;
    ui.horizontal(|ui| {
        let label = ui.label(label);
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(name(current))
            .show_ui(ui, |ui| {
                for entry in entries {
                    if ui.selectable_label(current == entry, name(entry)).clicked() {
                        clicked = Some(entry);
                    }
                }
            })
            .response
            .labelled_by(label.id);
    });
    clicked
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
        assert!(matches!(st.read.roles.mode, ImportMode::Transmission));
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
        assert!(matches!(st.read.roles.mode, ImportMode::Transmission));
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
        assert!(matches!(st.read.roles.mode, ImportMode::Raw));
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
        let mode = |mode: &str| serde_json::from_value(serde_json::json!({ "mode": mode }));
        st.apply_mcp(&mode("fluorescence").unwrap()).unwrap();
        assert_eq!(st.reference(), foil);
        st.apply_mcp(&mode("raw").unwrap()).unwrap();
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

        // An It in a fluorescence file is one named or picked, not a time.
        let rows = "1 9 100 25 50\n2 9 100 20 40\n";
        let time = ColumnFile::from_text(&format!("# e time i0 if iref\n{rows}")).unwrap();
        let mut st = ImportState::new(time);
        assert_eq!(st.reference(), None);
        let picked = serde_json::from_value(serde_json::json!({"it": "time"}));
        st.apply_mcp(&picked.unwrap()).unwrap();
        assert_eq!(st.reference(), Some(ReferenceColumns { it: 1, iref: 4 }));
    }

    #[test]
    fn fluorescence_spec_collects_checked_channels() {
        let cf = ColumnFile::from_text("# e i0 c1 c2 c3\n1 100 1 2 3\n2 200 4 5 6\n").unwrap();
        let mut st = ImportState::new(cf);
        st.read.pick(Picks {
            mode: Some(ImportMode::Fluorescence),
            i0: Some(1),
            channels: Some([2, 4].into()), // c1 and c3
            ..Picks::default()
        });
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
