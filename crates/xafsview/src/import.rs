//! Column → role mapping for the Autobk tab's "Open file → Calc XMU" flow.
//!
//! After a [`ColumnFile`] is read, [`ImportState`] holds the user's choice of
//! energy column, measurement mode, and monitor columns (seeded from the file's
//! own [`RoleGuess`](feffit::xasdata::RoleGuess)). Its [`ui`](ImportState::ui) renders
//! the chooser and returns [`ImportAction::CalcXmu`] when the user is ready to
//! build `mu(E)`; [`to_spec`](ImportState::to_spec) turns the choices into a
//! [`MuSpec`] for [`feffit::xasdata::build_mu`].

use eframe::egui;
use feffit::xasdata::{ColumnFile, MuSpec};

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

/// What the chooser is asking the app to do.
pub enum ImportAction {
    /// Build `mu(E)` from the current selection.
    CalcXmu,
}

/// The loaded file plus the in-progress column-role selection.
pub struct ImportState {
    /// The parsed column file.
    pub file: ColumnFile,
    /// Selected measurement mode.
    pub mode: ImportMode,
    /// Energy column index.
    pub energy: usize,
    /// I0 column index.
    pub i0: usize,
    /// It column index.
    pub it: usize,
    /// Iref column index.
    pub iref: usize,
    /// Precomputed-mu column index (Raw mode).
    pub mu_col: usize,
    /// Per-column flag: include this column in the fluorescence sum.
    pub channels: Vec<bool>,
    /// "Output file numbering": when batching several files into μ(E), append a
    /// sequential number to each written `.xmu` so the outputs stay distinct.
    pub number_outputs: bool,
    /// Forced header-line count, overriding the reader's auto-detection.
    /// `None` = auto-detect (per file, so a batch with varying header counts is
    /// handled); `Some(n)` = treat the first `n` lines as header for this file
    /// *and* every batch file, the escape hatch for mis-detected headers.
    /// Changed only by [`set_header_skip`](Self::set_header_skip), so it is
    /// always the count `file` was read with.
    header_skip: Option<usize>,
    /// Why the last header-count change was refused, shown under the field.
    skip_error: Option<String>,
    /// The header count shown while its field is dragged or typed; the file
    /// is re-read with it once, when the edit ends.
    skip_edit: Option<usize>,
    /// The mapping and header count Calc XMU last built a group from.
    built: Option<(MuSpec, Option<usize>)>,
}

impl ImportState {
    /// Seed a chooser from a freshly-read file, guessing roles from its labels.
    pub fn new(file: ColumnFile) -> Self {
        let roles = file.guess_roles();
        let ncols = file.ncols().max(1);
        let mut channels = vec![false; ncols];
        if let Some(f) = roles.iflu {
            channels[f] = true;
        }
        // Default to Raw when the file already carries a mu column and no
        // transmission monitor; otherwise transmission.
        let mode = if roles.mu.is_some() && roles.it.is_none() {
            ImportMode::Raw
        } else {
            ImportMode::Transmission
        };
        // When the labels don't name a role, seed the canonical transmission
        // layout — Energy=col1, I0=col2, It=col3 — clamped to the file's width,
        // instead of collapsing every role onto column 1.
        let last = ncols - 1;
        Self {
            mode,
            energy: roles.energy.unwrap_or(0),
            i0: roles.i0.unwrap_or(1).min(last),
            it: roles.it.or(roles.mu).unwrap_or(2).min(last),
            iref: roles.iref.unwrap_or(0),
            mu_col: roles.mu.unwrap_or(0),
            channels,
            number_outputs: false,
            header_skip: None,
            skip_error: None,
            skip_edit: None,
            built: None,
            file,
        }
    }

    /// Record that Calc XMU built a group from the current mapping.
    pub fn mark_built(&mut self) {
        self.built = Some((self.to_spec(), self.header_skip));
    }

    /// Whether Calc XMU already built a group from the current mapping.
    pub fn is_built(&self) -> bool {
        self.built == Some((self.to_spec(), self.header_skip))
    }

    pub fn header_skip(&self) -> Option<usize> {
        self.header_skip
    }

    /// Re-read the source file with `skip` header lines (`None` = auto-detect),
    /// keeping the user's column-role picks (clamped to the new column count).
    /// When the file cannot be read that way nothing changes.
    pub fn set_header_skip(&mut self, skip: Option<usize>) -> Result<(), String> {
        let path = self
            .file
            .path
            .clone()
            .ok_or("the data was not read from a file")?;
        let cf = ColumnFile::from_path_skip(&path, skip).map_err(|e| e.to_string())?;
        let last = cf.ncols().saturating_sub(1);
        self.header_skip = skip;
        self.file = cf;
        self.energy = self.energy.min(last);
        self.i0 = self.i0.min(last);
        self.it = self.it.min(last);
        self.iref = self.iref.min(last);
        self.mu_col = self.mu_col.min(last);
        self.channels.resize(self.file.ncols().max(1), false);
        Ok(())
    }

    /// Turn the current selection into a [`MuSpec`].
    pub fn to_spec(&self) -> MuSpec {
        match self.mode {
            ImportMode::Transmission => MuSpec::Transmission {
                energy: self.energy,
                i0: self.i0,
                it: self.it,
            },
            ImportMode::Fluorescence => MuSpec::Fluorescence {
                energy: self.energy,
                i0: self.i0,
                channels: self
                    .channels
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &on)| on.then_some(i))
                    .collect(),
            },
            ImportMode::Reference => MuSpec::Reference {
                energy: self.energy,
                it: self.it,
                iref: self.iref,
            },
            ImportMode::Raw => MuSpec::Raw {
                energy: self.energy,
                mu: self.mu_col,
            },
        }
    }

    /// Render the chooser; returns an action when the user clicks "Calc XMU".
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<ImportAction> {
        let labels = self.file.labels.clone();

        if let Some(p) = self.file.path.as_ref() {
            ui.label(format!("File: {}", p.display()));
        }
        // The original "Change reading format" readout, with the header-line
        // count made editable: the reader auto-detects the header (everything
        // before the first all-numeric line), but a numeric header line can fool
        // it, so let the user force the skip. Editing forces that count and
        // re-reads; "auto" returns to detection (the only mode that copes with a
        // batch whose files have differing header counts).
        let auto = self.file.header.len();
        let mut new_skip = None;
        ui.horizontal(|ui| {
            ui.label("Header lines:");
            let mut n = self.skip_edit.or(self.header_skip).unwrap_or(auto);
            let max = self.file.header.len() + self.file.nrows();
            let r = ui
                .add(egui::DragValue::new(&mut n).range(0..=max))
                .on_hover_text("Lines to treat as header (skip) before the data");
            if r.changed() {
                self.skip_edit = Some(n);
            }
            if r.drag_stopped() || r.lost_focus() {
                new_skip = self.skip_edit.take().map(Some);
            }
            match self.header_skip {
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
            self.skip_error = self
                .set_header_skip(skip)
                .err()
                .map(|e| format!("Header lines not changed: {e}"));
        }
        if let Some(e) = &self.skip_error {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        ui.weak(format!(
            "{} columns × {} data points",
            self.file.ncols(),
            self.file.nrows()
        ));

        // File preview (the original "File preview" pane): the header metadata
        // block plus the first few data rows, each line-numbered as XAFSView
        // does, so the right columns can be picked by inspecting the header.
        egui::CollapsingHeader::new("File preview")
            .default_open(true)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .max_height(150.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (i, line) in self.file.header.iter().enumerate() {
                            ui.monospace(format!("{:>3}  {}", i + 1, line));
                        }
                        let base = self.file.header.len();
                        let ncols = self.file.ncols();
                        for r in 0..self.file.nrows().min(6) {
                            let mut row = String::new();
                            for c in 0..ncols {
                                if let Some(col) = self.file.column(c) {
                                    row.push_str(&format!("{:>12.5}", col[r]));
                                }
                            }
                            ui.monospace(format!("{:>3} {row}", base + r + 1));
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

        column_combo(ui, "imp_energy", "Energy", &mut self.energy, &labels);
        match self.mode {
            ImportMode::Transmission => {
                column_combo(ui, "imp_i0", "I₀", &mut self.i0, &labels);
                column_combo(ui, "imp_it", "Iₜ", &mut self.it, &labels);
            }
            ImportMode::Fluorescence => {
                column_combo(ui, "imp_i0", "I₀", &mut self.i0, &labels);
                ui.label("Fluorescence channels (summed):");
                egui::ScrollArea::vertical()
                    .max_height(140.0)
                    .show(ui, |ui| {
                        for (i, lbl) in labels.iter().enumerate() {
                            ui.checkbox(&mut self.channels[i], lbl.as_str());
                        }
                    });
            }
            ImportMode::Reference => {
                column_combo(ui, "imp_it", "Iₜ", &mut self.it, &labels);
                column_combo(ui, "imp_iref", "I_ref", &mut self.iref, &labels);
            }
            ImportMode::Raw => {
                column_combo(ui, "imp_mu", "μ column", &mut self.mu_col, &labels);
            }
        }

        ui.separator();
        ui.checkbox(
            &mut self.number_outputs,
            "Output file numbering (batch outputs)",
        )
        .on_hover_text(
            "When making μ(E) from several files at once, append 0001, 0002, … to each \
             written .xmu so the outputs stay distinct.",
        );
        ui.weak("Calc XMU writes a .xmu next to each source file.");

        ui.separator();
        ui.button("Calc XMU")
            .clicked()
            .then_some(ImportAction::CalcXmu)
    }
}

/// A labelled combo box that selects a column index by its label.
fn column_combo(
    ui: &mut egui::Ui,
    id_salt: &str,
    label: &str,
    current: &mut usize,
    labels: &[String],
) {
    ui.horizontal(|ui| {
        let name = ui.label(label);
        let selected = labels.get(*current).cloned().unwrap_or_default();
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for (i, l) in labels.iter().enumerate() {
                    ui.selectable_value(current, i, l.as_str());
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
        match st.to_spec() {
            MuSpec::Transmission { energy, i0, it } => {
                assert_eq!((energy, i0, it), (0, 1, 2));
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
        match st.to_spec() {
            MuSpec::Transmission { energy, i0, it } => {
                assert_eq!((energy, i0, it), (0, 1, 2));
            }
            _ => panic!("expected Transmission spec"),
        }
    }

    #[test]
    fn mu_only_file_seeds_raw_spec() {
        let cf = ColumnFile::from_text("# energy xmu\n10 0.1\n20 0.2\n").unwrap();
        let st = ImportState::new(cf);
        assert!(matches!(st.mode, ImportMode::Raw));
        match st.to_spec() {
            MuSpec::Raw { energy, mu } => assert_eq!((energy, mu), (0, 1)),
            _ => panic!("expected Raw spec"),
        }
    }

    #[test]
    fn fluorescence_spec_collects_checked_channels() {
        let cf = ColumnFile::from_text("# e i0 c1 c2 c3\n1 100 1 2 3\n2 200 4 5 6\n").unwrap();
        let mut st = ImportState::new(cf);
        st.mode = ImportMode::Fluorescence;
        st.i0 = 1;
        st.channels = vec![false, false, true, false, true]; // c1 and c3
        match st.to_spec() {
            MuSpec::Fluorescence {
                energy,
                i0,
                channels,
            } => {
                assert_eq!((energy, i0), (0, 1));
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
        assert_eq!((st.header_skip(), st.file.nrows()), (Some(2), 1));
        assert!(st.set_header_skip(Some(3)).is_err(), "no data rows left");
        std::fs::remove_file(&p).ok();
        assert_eq!((st.header_skip(), st.file.nrows()), (Some(2), 1));
    }

    #[test]
    fn a_built_mapping_stays_built_until_the_mapping_changes() {
        let p = temp_file("built.dat", "# a b c\n10 1 0.5\n20 2 0.9\n");
        let mut st = ImportState::new(ColumnFile::from_path(&p).unwrap());
        assert!(!st.is_built());
        st.mark_built();
        assert!(st.is_built());
        st.it = 1;
        assert!(!st.is_built(), "another column is another spectrum");
        st.it = 2;
        st.set_header_skip(Some(1)).expect("header count 1");
        std::fs::remove_file(&p).ok();
        assert!(!st.is_built(), "another header count is another spectrum");
    }
}
