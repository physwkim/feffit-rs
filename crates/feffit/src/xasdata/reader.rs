//! Reader for whitespace/comma-delimited beamline column files.
//!
//! Handles the ASCII formats XAFS beamlines actually emit — XDI (`# Column.N:`
//! tagged), UWXAFS/EPICS step-scan dumps (`;`-commented), and plain two-column
//! `energy mu` files — with the same conventions as larch's `read_ascii`
//! (`larch/io/columnfile.py`):
//!
//! - A line is **data** when every token parses as a float; everything else is a
//!   header (or trailing footer) line. Beside data, a row of as many columns
//!   may have marks where its writer had no number to print (`*****`, `---`):
//!   those are NaN.
//! - Column **labels** come from `# Column.N: <name> …` tags when present,
//!   otherwise from the last header line before the data block that has a
//!   letter or digit, split on whitespace; failing that, `col1, col2, …`.
//! - Comment characters are `#;%*!$` (a header line is one whose first
//!   non-space character is one of these, or any non-data line before the data).
//!
//! The GUI maps the parsed columns to roles (energy / I0 / It / fluorescence)
//! and builds `mu(E)` with [`crate::xasdata::xmu`].

use std::path::{Path, PathBuf};

/// Characters that begin a header/comment line (matches larch `COMMENTCHARS`).
pub const COMMENT_CHARS: &str = "#;%*!$";

/// A parsed column file: the numeric data plus the labels and header text.
#[derive(Clone, Debug, Default)]
pub struct ColumnFile {
    /// Source path, if read from a file.
    pub path: Option<PathBuf>,
    /// All header (comment / pre-data) lines, in file order.
    pub header: Vec<String>,
    /// One label per column (original case; matching is case-insensitive).
    pub labels: Vec<String>,
    /// Column-major data: `columns[c][r]` is row `r` of column `c`.
    pub columns: Vec<Vec<f64>>,
    /// Which of the file's numbers are not in the columns, a line each.
    pub notes: Vec<String>,
}

/// What went wrong reading a column file.
#[derive(Debug)]
pub enum ReadError {
    /// The file could not be read.
    Io(std::io::Error),
    /// No numeric data rows were found.
    NoData,
    /// No numeric data rows were found after the header lines the caller
    /// skipped.
    NoDataAfter(usize),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReadError::Io(e) => write!(f, "I/O error: {e}"),
            ReadError::NoData => write!(f, "no numeric data rows found"),
            ReadError::NoDataAfter(skip) => {
                write!(f, "no numeric data rows found after skipping {skip} lines")
            }
        }
    }
}

impl std::error::Error for ReadError {}

impl From<std::io::Error> for ReadError {
    fn from(e: std::io::Error) -> Self {
        ReadError::Io(e)
    }
}

/// The unit a file has its energies in. Everywhere but in the file they are
/// in eV.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnergyUnit {
    Ev,
    Kev,
}

impl EnergyUnit {
    /// The energies `values`, given in this unit, in eV.
    pub(crate) fn to_ev(self, values: &[f64]) -> Vec<f64> {
        match self {
            EnergyUnit::Ev => values.to_vec(),
            // The decimals of the file with the point moved: 8.9806 × 1000
            // is 8980.600000000002.
            EnergyUnit::Kev => values
                .iter()
                .map(|&v| format!("{v}e3").parse().unwrap_or(v))
                .collect(),
        }
    }
}

impl std::fmt::Display for EnergyUnit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.pad(match self {
            EnergyUnit::Ev => "eV",
            EnergyUnit::Kev => "keV",
        })
    }
}

impl ColumnFile {
    /// Read and parse a column file from disk (header auto-detected).
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, ReadError> {
        Self::from_path_skip(path, None)
    }

    /// Read and parse a column file from disk, optionally forcing the first
    /// `skip` lines to be the header (see [`Self::from_text_skip`]).
    pub fn from_path_skip(path: impl AsRef<Path>, skip: Option<usize>) -> Result<Self, ReadError> {
        let path = path.as_ref();
        // Decode leniently: raw files from Korean beamlines carry CP949/EUC-KR
        // header text that a strict UTF-8 read would reject, failing the whole
        // load even though the numeric data is ASCII.
        let text = crate::textio::read_to_string_lenient(path)?;
        let mut cf = Self::from_text_skip(&text, skip)?;
        cf.path = Some(path.to_path_buf());
        Ok(cf)
    }

    /// Parse a column file from an in-memory string (header auto-detected).
    pub fn from_text(text: &str) -> Result<Self, ReadError> {
        Self::from_text_skip(text, None)
    }

    /// Parse a column file, optionally **forcing** the header to be the first
    /// `skip` lines instead of auto-detecting it. With `None` the header is
    /// everything before the first all-numeric line (the default). With
    /// `Some(n)` the data scan begins at line `n`, so the first `n` lines are
    /// the header regardless of their content — the escape hatch for files
    /// where a header line is itself numeric (auto-detection would otherwise
    /// start the data block too early). `n` is clamped to the line count.
    pub fn from_text_skip(text: &str, skip: Option<usize>) -> Result<Self, ReadError> {
        let lines: Vec<&str> = text.lines().collect();
        let start = skip.map_or(0, |n| n.min(lines.len()));

        // The data block is the run of rows around the first line (at or after
        // the forced `start`) that is all numbers, whose width is the column
        // count; a line that is no row ends it, as a footer does.
        let (numbers, ncols) = lines[start..]
            .iter()
            .enumerate()
            .find_map(|(i, line)| Some((start + i, parse_floats(line)?.len())))
            .ok_or_else(|| skip.map_or(ReadError::NoData, ReadError::NoDataAfter))?;
        let is_row = |line: &&&str| parse_row(line, ncols).is_some();
        let above = lines[start..numbers].iter().rev().take_while(is_row);
        let first_data = numbers - above.count();
        let end = first_data + lines[first_data..].iter().take_while(is_row).count();

        // Header lines are everything before the data block.
        let header: Vec<String> = lines[..first_data].iter().map(|s| s.to_string()).collect();

        // A longer row is cut to the column count, and a shorter one left out:
        // which of its columns it lacks is not known.
        let mut columns: Vec<Vec<f64>> = vec![Vec::with_capacity(end - first_data); ncols];
        let mut short = Vec::new();
        for (i, row) in (first_data..end).filter_map(|i| Some((i, parse_row(lines[i], ncols)?))) {
            if row.len() < ncols {
                short.push(i + 1);
                continue;
            }
            for (col, v) in columns.iter_mut().zip(row) {
                col.push(v);
            }
        }

        let mut notes = Vec::new();
        // The last row of a scan still being written is short.
        short.pop_if(|line| *line == lines.len());
        if let Some(line) = short.first() {
            notes.push(format!(
                "left out {} with fewer numbers than the {ncols} columns, first line {line}",
                rows_of(short.len()),
            ));
        }
        let unread = lines[end..]
            .iter()
            .filter(|line| parse_floats(line).is_some_and(|row| row.len() >= ncols))
            .count();
        if unread > 0 {
            let what = match lines[end].trim() {
                "" => "blank".to_owned(),
                text => format!("{:?}", text.chars().take(40).collect::<String>()),
            };
            notes.push(format!(
                "the data end at line {} ({what}): {} after it not read",
                end + 1,
                rows_of(unread),
            ));
        }

        let labels = guess_labels(&header, ncols);

        Ok(Self {
            path: None,
            header,
            labels,
            columns,
            notes,
        })
    }

    /// Number of columns.
    pub fn ncols(&self) -> usize {
        self.columns.len()
    }

    /// Number of data rows.
    pub fn nrows(&self) -> usize {
        self.columns.first().map_or(0, |c| c.len())
    }

    /// The data for column `index`, if it exists.
    pub fn column(&self, index: usize) -> Option<&[f64]> {
        self.columns.get(index).map(|c| c.as_slice())
    }

    /// The file with its rows in ascending order of column `key`, equal
    /// values in file order; itself when they already are, or when there is
    /// no such column.
    pub fn sorted_by(&self, key: usize) -> std::borrow::Cow<'_, ColumnFile> {
        use std::borrow::Cow;
        let Some(k) = self.column(key) else {
            return Cow::Borrowed(self);
        };
        if k.windows(2).all(|w| w[0] <= w[1]) {
            return Cow::Borrowed(self);
        }
        let mut order: Vec<usize> = (0..k.len()).collect();
        order.sort_by(|&a, &b| k[a].total_cmp(&k[b]));
        let mut sorted = self.clone();
        for c in &mut sorted.columns {
            if c.len() == order.len() {
                *c = order.iter().map(|&r| c[r]).collect();
            }
        }
        Cow::Owned(sorted)
    }

    /// The unit of the energies in column `index`, from its numbers in the
    /// order the file has them. No single row decides: one that is not a
    /// number or not above 0 is left out, and what is asked of the others is
    /// asked of their median or of a tenth of them. They are in keV when their
    /// median is below 120 and a tenth of their steps below 0.005. A column
    /// that falls more often than it rises, that is said to be an angle, or of
    /// which more than a tenth is negative may be the angle of a
    /// monochromator, so its label or XDI tag must name it the energy too.
    ///
    /// A unit in the column's label or XDI tag settles what a median below 120
    /// leaves open: keV whatever the steps and the order, and eV when the
    /// median reaches 30, where both units have edges.
    pub fn guess_energy_unit(&self, index: usize) -> EnergyUnit {
        let values = self.column(index).unwrap_or_default().iter().copied();
        let values: Vec<f64> = values.filter(|e| e.is_finite()).collect();
        let energies: Vec<f64> = values.iter().copied().filter(|e| *e > 0.0).collect();
        let Some(median) = at_share(&energies, 0.5).filter(|&median| median < 120.0) else {
            return EnergyUnit::Ev;
        };
        match self.stated_unit(index) {
            Some(EnergyUnit::Kev) => return EnergyUnit::Kev,
            Some(EnergyUnit::Ev) if median >= 30.0 => return EnergyUnit::Ev,
            _ => {}
        }
        let steps = energies.windows(2).map(|w| w[1] - w[0]);
        let steps: Vec<f64> = steps.filter(|&step| step != 0.0).collect();
        let sizes: Vec<f64> = steps.iter().map(|step| step.abs()).collect();
        let fine = at_share(&sizes, 0.1).is_some_and(|step| step < 0.005);
        let falls = 2 * steps.iter().filter(|&&step| step < 0.0).count() > steps.len();
        let negative = at_share(&values, 0.1).is_some_and(|low| low < 0.0);
        let angle = self.said_of(index).any(|text| {
            let text = text.to_ascii_lowercase();
            let mut words = ["theta", "angle", "bragg", "deg"].iter();
            words.any(|word| text.contains(word))
        });
        let named = || self.said_of(index).any(names_energy);
        if fine && (!(falls || angle || negative) || named()) {
            EnergyUnit::Kev
        } else {
            EnergyUnit::Ev
        }
    }

    /// The label of column `index`, then its XDI tag.
    fn said_of(&self, index: usize) -> impl Iterator<Item = &str> {
        let mut tags = self.header.iter().filter_map(|line| xdi_column(line));
        let tag = tags
            .find(|&(n, _)| n.checked_sub(1) == Some(index))
            .map(|(_, text)| text);
        let label = self.labels.get(index).map(String::as_str);
        label.into_iter().chain(tag)
    }

    /// The unit the label of column `index` gives, or else its XDI tag.
    fn stated_unit(&self, index: usize) -> Option<EnergyUnit> {
        self.said_of(index).find_map(|text| {
            text.to_ascii_lowercase()
                .split(|c: char| !c.is_ascii_alphanumeric())
                .find_map(|word| match word {
                    "ev" => Some(EnergyUnit::Ev),
                    word if word.ends_with("kev") => Some(EnergyUnit::Kev),
                    _ => None,
                })
        })
    }

    /// Index of the first column whose label equals `name` (case-insensitive).
    pub fn label_index(&self, name: &str) -> Option<usize> {
        self.labels
            .iter()
            .position(|l| l.eq_ignore_ascii_case(name))
    }

    /// Index of the first column whose label names one of `keys`, comparing
    /// against the label's match forms — the label itself, the text inside its
    /// brackets, and the text before them (see the module notes on
    /// `Ch2 (IT)` vs `itrans`). `keys` must be lowercase.
    ///
    /// This is the same lookup [`Self::guess_roles`] runs, exposed so a caller
    /// asking for a channel the fixed [`RoleGuess`] roles don't cover — a
    /// fourth monitor, a multi-element detector's per-element column — resolves
    /// it under one matching rule rather than a second, divergent one.
    pub fn role_index(&self, keys: &[&str]) -> Option<usize> {
        named(self.names(), keys, &[])
    }

    /// The labels where they name the columns, and none where they may be the
    /// words of a title, whose "transmission" or "energy" stands above any
    /// column. XDI tags name them, and so does a line with what no title has:
    /// an abbreviation or two numbered channels. So does a unit in brackets, or
    /// the energy above the first column, above one that goes one way but for a
    /// step in twenty, or joined to another word. The I0 under a "Step energy
    /// scan (eV)" may go one way too, so a line with "scan" needs more.
    fn names(&self) -> &[String] {
        const ABBREVIATIONS: [&str; 12] = [
            "i0", "io", "i1", "i2", "itrans", "iflu", "ifluor", "iref", "iref2", "mu", "xmu",
            "mutrans",
        ];
        // As(V) is a valence, NiO(s) a solid and foil(A) a sample.
        const UNITS: [&str; 10] = [
            "ev", "kev", "sec", "ms", "mv", "ma", "ua", "na", "pa", "counts",
        ];
        let abbreviated = |label: &String| {
            // Ir is iridium, and the mu of mu-XANES is micro.
            let mut words = label.split(|c: char| !c.is_ascii_alphanumeric() && c != '-');
            words.any(|word| {
                matches!(word, "It" | "IT" | "If" | "IF")
                    || ABBREVIATIONS.contains(&word.to_ascii_lowercase().as_str())
            })
        };
        let channel = |label: &&String| {
            let label = label.to_ascii_lowercase();
            let number = label.strip_prefix("ch").or(label.strip_prefix("det"));
            number.is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()))
        };
        let with_unit = |label: &String| {
            let (name, unit) = label.split_once(['(', '[']).unwrap_or_default();
            let unit = unit.trim_end_matches([')', ']']).trim();
            name.starts_with(|c: char| c.is_ascii_alphabetic())
                && UNITS.contains(&unit.to_ascii_lowercase().as_str())
        };
        let one_way = |index: usize| {
            let pairs = self.column(index).unwrap_or_default().windows(2);
            let (up, down) = pairs.fold((0, 0), |(up, down), w| {
                (up + u32::from(w[1] > w[0]), down + u32::from(w[1] < w[0]))
            });
            20 * up.min(down) < up.max(down)
        };
        let energy = |(index, label): (usize, &String)| {
            let first = ["ev", "kev", "col1"];
            (index == 0 && first.contains(&label.to_ascii_lowercase().as_str()))
                || (names_energy(label) && (index == 0 || label.contains('_') || one_way(index)))
        };
        let labels = &self.labels;
        let scan = |label: &String| match_forms(label).iter().any(|form| form == "scan");
        if column_tags(&self.header, self.ncols()).is_some()
            || labels.iter().any(abbreviated)
            || labels.iter().filter(channel).count() > 1
            || (!labels.iter().any(scan)
                && (labels.iter().any(with_unit) || labels.iter().enumerate().any(energy)))
        {
            labels
        } else {
            &[]
        }
    }

    /// Best-guess role → column index assignments from the labels, for seeding
    /// the GUI's column chooser. Looks for energy, I0, transmission (It),
    /// fluorescence, reference, and a precomputed mu column. Absent roles are
    /// left as `None`, and so are all of them under a line that is more likely
    /// a title than the names of the columns.
    pub fn guess_roles(&self) -> RoleGuess {
        let labels = self.names();
        RoleGuess {
            energy: energy_name(labels),
            i0: named(labels, &["i0", "io"], &["i0"]),
            it: named(
                labels,
                &["it", "itrans", "i1", "trans"],
                &["trans", "itrans"],
            ),
            iflu: named(labels, &["if", "iflu", "ifluor"], &["fluo", "ifluo", "iff"]),
            iref: named(labels, &["iref", "ir", "i2", "iref2"], &["iref"]),
            mu: named(
                labels,
                &["mu", "xmu", "mutrans", "norm"],
                &["mutrans", "xmu", "mufluo"],
            ),
        }
    }
}

/// Read a FEFF `chi.dat` (or any ≥2-column k/χ text file): the first numeric
/// column is `k`, the second is `χ`, in ascending `k` whatever the file's order
/// ([`ColumnFile::sorted_by`]). Header / comment lines (`#`-prefixed FEFF
/// headers, including the `# k chi mag phase` column header) are skipped by the
/// same data-block detection [`ColumnFile`] uses. Errors with [`ReadError::NoData`]
/// when fewer than two numeric columns are present.
pub fn read_chi_dat(path: impl AsRef<Path>) -> Result<(Vec<f64>, Vec<f64>), ReadError> {
    let cf = ColumnFile::from_path(path)?;
    let cf = cf.sorted_by(0);
    let k = cf.column(0).ok_or(ReadError::NoData)?.to_vec();
    let chi = cf.column(1).ok_or(ReadError::NoData)?.to_vec();
    Ok((k, chi))
}

/// Best-guess column roles (indices into [`ColumnFile::columns`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct RoleGuess {
    /// Photon-energy column.
    pub energy: Option<usize>,
    /// Incident-beam monitor I0.
    pub i0: Option<usize>,
    /// Transmitted-beam monitor It.
    pub it: Option<usize>,
    /// Fluorescence monitor If (single channel; multi-channel needs manual pick).
    pub iflu: Option<usize>,
    /// Reference-foil transmitted monitor Iref.
    pub iref: Option<usize>,
    /// A precomputed mu column, if the file already carries one.
    pub mu: Option<usize>,
}

/// The lowercased forms of a column label that role matching may key on: the
/// label itself, the text inside its brackets, and the text before them.
///
/// Beamlines name a channel by position and put the role in brackets —
/// `Ch2 (IT)` — while XDI names it outright — `itrans`. Reducing every label to
/// this small set of forms lets one exact-match key list serve both, instead of
/// a per-beamline branch or a substring test loose enough to match by accident.
/// `Energy(eV)` is why the *before* form is kept as well as the *inside* one:
/// there the bracketed text is the unit, not the role.
fn match_forms(label: &str) -> Vec<String> {
    let full = label.trim().to_ascii_lowercase();
    let mut forms = vec![full.clone()];
    if let Some((before, rest)) = full.split_once(['(', '['])
        && let Some((inside, _)) = rest.split_once([')', ']'])
    {
        for part in [inside.trim(), before.trim()] {
            if !part.is_empty() {
                forms.push(part.to_string());
            }
        }
    }
    forms
}

/// The first of `labels` that one of `forms` is a match form of, or else that
/// has a word one of `parts` begins, as in `ch3_itrans2` or `SumFluo`. Inside a
/// word it says nothing: `mutrans` is no It, `diff` no If and `roi0` no I0.
fn named(labels: &[String], forms: &[&str], parts: &[&str]) -> Option<usize> {
    let exact = |label: &String| {
        match_forms(label)
            .iter()
            .any(|f| forms.contains(&f.as_str()))
    };
    let in_part = |label: &String| {
        let lower = label.to_ascii_lowercase();
        let mut found = parts.iter().flat_map(|part| lower.match_indices(part));
        found.any(|(at, _)| {
            let begins_upper = label[at..].starts_with(|c: char| c.is_ascii_uppercase());
            let before = label[..at].chars().next_back();
            before.is_none_or(|c| !c.is_alphabetic() || (c.is_lowercase() && begins_upper))
        })
    };
    let exact = labels.iter().position(exact);
    exact.or_else(|| labels.iter().position(in_part))
}

/// The first of `labels` that names its column the energy. A unit does not:
/// `E-E0 (eV)` and the gap of an undulator in eV have it as well.
fn energy_name(labels: &[String]) -> Option<usize> {
    let within = |label: &String| label.to_ascii_lowercase().contains("energy");
    named(labels, &["energy", "e", "col1"], &[]).or_else(|| labels.iter().position(within))
}

/// Whether a label or an XDI tag names its column the energy. EPICS calls the
/// energy of a monochromator `BraggEAO` or `Bragg_E`, and `bragg_enc` is an
/// encoder. `sample_E` is a sample.
fn names_energy(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    let mut bragg = text.split("bragg").skip(1);
    text.contains("energy")
        || match_forms(&text)
            .iter()
            .any(|form| ["e", "photon_e", "mono_e", "e_ev", "e_kev"].contains(&form.as_str()))
        || bragg.any(|after| {
            let after = after.trim_start_matches('_');
            after.starts_with('e') && !after.starts_with("enc")
        })
}

/// The words of a line, none for one that has none or is a comment.
fn words_of(line: &str) -> Option<Vec<&str>> {
    let line = line.trim();
    let words: Vec<&str> = line
        .split([' ', '\t', ',', '\r'])
        .filter(|t| !t.is_empty())
        .collect();
    (!words.is_empty() && !line.starts_with(|c| COMMENT_CHARS.contains(c))).then_some(words)
}

/// Split a line into floats. Returns `None` if the line is empty, begins with a
/// comment character, or any token fails to parse — i.e. it is *not* a data row.
fn parse_floats(line: &str) -> Option<Vec<f64>> {
    words_of(line)?.iter().map(|w| w.parse().ok()).collect()
}

/// A row of the block of data of `ncols` columns: numbers, or as many words as
/// columns, NaN for a mark where the writer had no number to print.
fn parse_row(line: &str, ncols: usize) -> Option<Vec<f64>> {
    if let Some(numbers) = parse_floats(line) {
        return Some(numbers);
    }
    let words = words_of(line)?;
    let mark = |w: &str| w.bytes().all(|b| b.is_ascii_punctuation());
    if words.len() != ncols || words.iter().all(|w| mark(w)) {
        return None;
    }
    words
        .iter()
        .map(|w| w.parse().ok().or_else(|| mark(w).then_some(f64::NAN)))
        .collect()
}

fn rows_of(n: usize) -> String {
    format!("{n} row{}", if n == 1 { "" } else { "s" })
}

/// Whether `line` reads as a numeric data row under the same tokenization the
/// reader uses for the data block (whitespace/comma split, every token a
/// float, comment lines excluded). Public so a host listing candidate scan
/// files can apply the reader's own notion of a data row without restating it.
pub fn is_data_row(line: &str) -> bool {
    parse_floats(line).is_some()
}

/// The value that `share` of `values` do not exceed, 0.5 being the median.
fn at_share(values: &[f64], share: f64) -> Option<f64> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let last = sorted.len().checked_sub(1)?;
    Some(sorted[(last as f64 * share) as usize])
}

/// Strip a single leading comment character (and following space) from a header
/// line, returning the remainder trimmed.
fn strip_comment(line: &str) -> &str {
    let t = line.trim_start();
    let t = t.strip_prefix(|c| COMMENT_CHARS.contains(c)).unwrap_or(t);
    t.trim()
}

/// The column an XDI header line `Column.N: <name> <unit> || <PV>` is about,
/// counted from 1, and its name and unit.
fn xdi_column(line: &str) -> Option<(usize, &str)> {
    let (num, after) = strip_comment(line)
        .strip_prefix("Column.")?
        .split_once(':')?;
    let text = after.split("||").next().unwrap_or("").trim();
    Some((num.trim().parse().ok()?, text))
}

/// The names of the `ncols` columns from their XDI tags, the first word of
/// each, when every column has one.
fn column_tags(header: &[String], ncols: usize) -> Option<Vec<String>> {
    let mut tags = vec![None; ncols];
    for (n, text) in header.iter().filter_map(|line| xdi_column(line)) {
        if (1..=ncols).contains(&n)
            && let Some(name) = text.split_whitespace().next()
        {
            tags[n - 1] = Some(name.to_string());
        }
    }
    tags.into_iter().collect()
}

/// `words` with each one that opens with a bracket put to the word before it.
fn with_brackets(words: &[String]) -> Vec<String> {
    let mut labels: Vec<String> = Vec::new();
    for word in words {
        match labels.last_mut() {
            Some(label) if word.starts_with(['(', '[']) => {
                label.push(' ');
                label.push_str(word);
            }
            _ => labels.push(word.clone()),
        }
    }
    labels
}

/// The labels on a header line, split the first way that gives `ncols` of them.
/// Whitespace is not the first: a beamline label line is tab-separated and its
/// labels contain spaces of their own (`Ch1 (I0)`), so splitting on whitespace
/// shreds them into the wrong count. More than the one comment character, that
/// is a second one or the `L` or `C` that SPEC and others put right after it, is
/// dropped only when the line does not fit with it, as it may name a column.
/// SPEC's labels are two spaces apart and may hold single ones
/// (`#L Two Theta  Epoch`); in any other line two spaces say nothing.
fn split_labels(line: &str, ncols: usize) -> Option<Vec<String>> {
    fn owned<'a>(labels: impl Iterator<Item = &'a str>) -> Vec<String> {
        labels.map(|label| label.trim().to_string()).collect()
    }
    let ways = |text: &str| {
        let by = |delim| text.contains(delim).then(|| owned(text.split(delim)));
        let words = owned(text.split_whitespace());
        let joined = with_brackets(&words);
        [by('\t'), by(','), Some(words), Some(joined)]
    };
    let line = line.trim();
    let bare = line.trim_start_matches(|c: char| COMMENT_CHARS.contains(c) || c.is_whitespace());
    let apart = line[..line.len() - bare.len()].ends_with(char::is_whitespace);
    let marked = bare
        .strip_prefix(['L', 'C'])
        .filter(|rest| !apart && rest.starts_with(char::is_whitespace));
    let spaced = marked.map(|text| owned(text.trim().split("  ").filter(|l| !l.is_empty())));
    ways(strip_comment(line))
        .into_iter()
        .chain(ways(marked.unwrap_or(bare).trim()))
        .chain([spaced])
        .flatten()
        .find(|labels| labels.len() == ncols)
}

/// Pick column labels from the header: XDI `Column.N:` tags first, then the last
/// header line with a letter or digit split on whitespace, then `col1..colN`.
fn guess_labels(header: &[String], ncols: usize) -> Vec<String> {
    // 1. XDI-style `Column.N: <name> …` tags.
    if let Some(tags) = column_tags(header, ncols) {
        return tags;
    }

    // 2. Last header line that is not empty or a rule (`-----`).
    let mut lines = header.iter().rev();
    let last = lines.find(|line| line.contains(char::is_alphanumeric));
    if let Some(labels) = last.and_then(|line| split_labels(line, ncols)) {
        return labels;
    }

    // 3. Fallback.
    (1..=ncols).map(|i| format!("col{i}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_floats_classifies_lines() {
        assert_eq!(parse_floats("1.0 2.0 3.0"), Some(vec![1.0, 2.0, 3.0]));
        assert_eq!(parse_floats("  .5e1,\t-2 "), Some(vec![5.0, -2.0]));
        assert_eq!(parse_floats(".8786204E+04"), Some(vec![8786.204]));
        assert!(parse_floats("# energy mu").is_none());
        assert!(parse_floats("; a comment").is_none());
        assert!(parse_floats("").is_none());
        assert!(parse_floats("energy mu").is_none());
    }

    #[test]
    fn parses_semicolon_commented_file_with_last_line_labels() {
        let text = "; scan 1\n; I0 sensitivity = 5\n;  energy   i0   it\n\
                    100.0 10.0 5.0\n200.0 20.0 8.0\n";
        let cf = ColumnFile::from_text(text).unwrap();
        assert_eq!(cf.ncols(), 3);
        assert_eq!(cf.nrows(), 2);
        assert_eq!(cf.labels, vec!["energy", "i0", "it"]);
        assert_eq!(cf.column(0), Some([100.0, 200.0].as_slice()));
        assert_eq!(cf.label_index("I0"), Some(1));
    }

    #[test]
    fn forced_header_skip_overrides_a_numeric_header_line() {
        // A header line that is itself all-numeric (e.g. a scan-parameter dump)
        // fools auto-detection into starting the data block there.
        let text = "# scan params\n100 200\nenergy mu\n1.0 0.1\n2.0 0.2\n3.0 0.3\n";

        // Auto: "100 200" parses as floats, so it is taken as the first data row
        // and the block ends at the non-numeric "energy mu" footer.
        let auto = ColumnFile::from_text(text).unwrap();
        assert_eq!(auto.nrows(), 1);
        assert_eq!(auto.column(0).unwrap()[0], 100.0);

        // Forcing 3 header lines skips past "100 200" and the "energy mu" label
        // line; the data block is the three real rows, labelled from the header.
        let forced = ColumnFile::from_text_skip(text, Some(3)).unwrap();
        assert_eq!(forced.nrows(), 3);
        assert_eq!(forced.column(0).unwrap(), &[1.0, 2.0, 3.0]);
        assert_eq!(forced.labels, vec!["energy", "mu"]);

        // A skip past the end clamps and finds no data rather than panicking.
        assert!(matches!(
            ColumnFile::from_text_skip(text, Some(999)),
            Err(ReadError::NoDataAfter(999))
        ));
    }

    /// The rows of numbers in no column are told, but for the last one of a
    /// scan still being written.
    #[test]
    fn the_rows_left_out_are_told() {
        let read = |middle: &str, last: &str| {
            let text = format!("# e i0 it\n1 2 3\n2 3 4\n{middle}\n4 5 6\n5 6 7\n{last}");
            let file = ColumnFile::from_text(&text).unwrap();
            (file.nrows(), file.notes)
        };
        let told = |note: &str| vec![note.to_owned()];
        assert_eq!(read("3 4 5", ""), (5, vec![]));
        assert_eq!(read("3 4 5", "6 7"), (5, vec![]));
        assert_eq!(read("3 4 5", "\n# end\n3 rows\n"), (5, vec![]));
        assert_eq!(
            read("3 4", "6 7"),
            (
                4,
                told("left out 1 row with fewer numbers than the 3 columns, first line 4")
            )
        );
        assert_eq!(
            read("", ""),
            (
                2,
                told("the data end at line 4 (blank): 2 rows after it not read")
            )
        );
        assert_eq!(
            read("#S 2  ascan", ""),
            (
                2,
                told("the data end at line 4 (\"#S 2  ascan\"): 2 rows after it not read")
            )
        );
    }

    #[test]
    fn xdi_column_tags_win_over_last_header_line() {
        let text = "# XDI/1.0\n# Column.1: energy eV\n# Column.2: i0\n# Column.3: itrans\n\
                    # something else entirely\n10.0 1.0 0.5\n20.0 2.0 0.9\n";
        let cf = ColumnFile::from_text(text).unwrap();
        assert_eq!(cf.labels, vec!["energy", "i0", "itrans"]);
    }

    #[test]
    fn multichannel_xdi_drops_pv_suffix() {
        let text = "# Column.1: Energy eV  ||  BL:En.VAL\n# Column.2: I0 counts || BL:S2\n\
                    # Column.3: mca1 counts || BL:M1\n# Column.4: mca2 counts || BL:M2\n\
                    1.0 100.0 3.0 4.0\n2.0 200.0 6.0 8.0\n";
        let cf = ColumnFile::from_text(text).unwrap();
        assert_eq!(cf.labels, vec!["Energy", "I0", "mca1", "mca2"]);
        let roles = cf.guess_roles();
        assert_eq!(roles.energy, Some(0));
        assert_eq!(roles.i0, Some(1));
    }

    #[test]
    fn tab_delimited_labels_keep_their_internal_spaces() {
        // A PLS-II beamline scan: the label line is tab-separated and every
        // channel label carries a space, so a whitespace split yields 9 tokens
        // for 6 columns and the line would be discarded.
        let text = "PLS-II 7D XAFS\nScan start: 2024-01-01\n\
                    Energy(eV)\tCh1 (I0)\tCh2 (IT)\tCh3 (IF)\tCh4 (IR)\tCh5 (IM)\n\
                    8900.0\t100000\t50000\t1200\t48000\t900\n\
                    8901.0\t100100\t50100\t1210\t48100\t910\n";
        let cf = ColumnFile::from_text(text).unwrap();
        assert_eq!(cf.ncols(), 6);
        assert_eq!(
            cf.labels,
            vec![
                "Energy(eV)",
                "Ch1 (I0)",
                "Ch2 (IT)",
                "Ch3 (IF)",
                "Ch4 (IR)",
                "Ch5 (IM)"
            ]
        );
    }

    #[test]
    fn roles_come_from_parenthesised_channel_names() {
        let text = "Energy(eV)\tCh1 (I0)\tCh2 (IT)\tCh3 (IF)\tCh4 (IR)\tCh5 (IM)\n\
                    8900.0\t100000\t50000\t1200\t48000\t900\n\
                    8901.0\t100100\t50100\t1210\t48100\t910\n";
        let roles = ColumnFile::from_text(text).unwrap().guess_roles();
        assert_eq!(roles.energy, Some(0));
        assert_eq!(roles.i0, Some(1));
        assert_eq!(roles.it, Some(2));
        assert_eq!(roles.iflu, Some(3));
        assert_eq!(roles.iref, Some(4));
    }

    #[test]
    fn lowercase_channel_names_and_a_read_energy_label_resolve() {
        // The other spelling the same beamline emits: `Read-Energy(eV)` (no
        // exact `energy` form — the contains-fallback catches it) and mixed-case
        // channel names.
        let text = "Read-Energy(eV)\tCh1 (I0)\tCh2 (It)\tCh3 (If)\tCh4 (Ir)\n\
                    8900.0\t100000\t50000\t1200\t48000\n\
                    8901.0\t100100\t50100\t1210\t48100\n";
        let roles = ColumnFile::from_text(text).unwrap().guess_roles();
        assert_eq!(roles.energy, Some(0));
        assert_eq!(roles.i0, Some(1));
        assert_eq!(roles.it, Some(2));
        assert_eq!(roles.iflu, Some(3));
        assert_eq!(roles.iref, Some(4));
    }

    #[test]
    fn match_forms_keeps_unit_suffixed_labels_and_drops_nothing_else() {
        // `Energy(eV)` must resolve through the *before* form: its parenthesised
        // text is a unit. `Ch2 (IT)` resolves through the *inside* form.
        assert_eq!(match_forms("Energy(eV)"), ["energy(ev)", "ev", "energy"]);
        assert_eq!(match_forms("Ch2 (IT)"), ["ch2 (it)", "it", "ch2"]);
        assert_eq!(match_forms("itrans"), ["itrans"]);
    }

    #[test]
    fn comma_delimited_labels_keep_their_internal_spaces() {
        let text = "# energy (eV), i0 counts, it counts\n1.0,2.0,3.0\n4.0,5.0,6.0\n";
        let cf = ColumnFile::from_text(text).unwrap();
        assert_eq!(cf.labels, vec!["energy (eV)", "i0 counts", "it counts"]);
    }

    #[test]
    fn single_column_header_line_is_not_swallowed_whole() {
        // One column and a tab-free header line: the tab branch must not claim
        // it (split yields 1 token == ncols), or "scan 1" becomes the label.
        let text = "; scan 1\n1.0\n2.0\n";
        let cf = ColumnFile::from_text(text).unwrap();
        assert_eq!(cf.ncols(), 1);
        assert_eq!(cf.labels, vec!["col1"]);
    }

    #[test]
    fn fallback_labels_when_unguessable() {
        let text = "1 2 3\n4 5 6\n";
        let cf = ColumnFile::from_text(text).unwrap();
        assert_eq!(cf.labels, vec!["col1", "col2", "col3"]);
    }

    #[test]
    fn footer_after_data_is_ignored() {
        let text = "# e mu\n1.0 0.1\n2.0 0.2\n# end of scan\nnot data\n";
        let cf = ColumnFile::from_text(text).unwrap();
        assert_eq!(cf.nrows(), 2);
        assert_eq!(cf.ncols(), 2);
    }

    #[test]
    fn read_chi_dat_skips_feff_header_and_takes_k_chi() {
        // FEFF chi.dat shape: '#'-commented header (incl. the dashed rule and
        // the `# k chi mag phase` column header) then 4 numeric columns.
        let text = "# Some FEFF header\n# Mu=-0.6 kf=2.1\n\
                    #  -----------\n#       k          chi          mag           phase\n\
                        0.0500    2.705808E-01  2.719035E-01  1.472117E+00\n\
                        0.1000   -2.710386E-01  2.721822E-01  1.479092E+00\n";
        let cf = ColumnFile::from_text(text).unwrap();
        assert_eq!(cf.ncols(), 4);
        assert_eq!(cf.column(0), Some([0.05, 0.10].as_slice()));
        assert_eq!(cf.column(1), Some([0.2705808, -0.2710386].as_slice()));

        // read_chi_dat round-trips the same content from disk, taking cols 0/1.
        let path = std::env::temp_dir().join("xasdata_read_chi_dat_test.dat");
        std::fs::write(&path, text).unwrap();
        let (k, chi) = read_chi_dat(&path).unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!(k, vec![0.05, 0.10]);
        assert_eq!(chi, vec![0.2705808, -0.2710386]);
    }

    #[test]
    fn read_chi_dat_gives_a_rising_k_and_keeps_a_repeated_one() {
        let path = std::env::temp_dir().join("xasdata_read_chi_dat_order_test.dat");
        for (order, rows) in [
            ("falling", "3 0.3\n2 0.25\n2 0.2\n1 0.1\n"),
            ("mixed", "2 0.25\n1 0.1\n3 0.3\n2 0.2\n"),
            ("rising", "1 0.1\n2 0.25\n2 0.2\n3 0.3\n"),
        ] {
            std::fs::write(&path, format!("# k chi\n{rows}")).unwrap();
            let (k, chi) = read_chi_dat(&path).unwrap();
            assert_eq!(k, [1.0, 2.0, 2.0, 3.0], "{order}");
            assert_eq!(chi, [0.1, 0.25, 0.2, 0.3], "{order}");
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn from_path_loads_cp949_korean_header() {
        // A Korean-beamline raw file: CP949/EUC-KR header (sample/description
        // text) followed by ASCII numeric data. A strict UTF-8 read errors on the
        // header bytes; `from_path` must decode leniently so the file still loads
        // with its data intact and the Korean header preserved.
        let (enc_header, _, _) =
            encoding_rs::EUC_KR.encode("; Description : 한글 시료명 (NCM 양극재)\n");
        let mut bytes = enc_header.into_owned();
        bytes.extend_from_slice(b"; energy i0 it\n7000.0 100.0 50.0\n7001.0 200.0 90.0\n");
        assert!(
            std::str::from_utf8(&bytes).is_err(),
            "fixture must be non-UTF-8 to exercise the CP949 fallback"
        );

        let path = std::env::temp_dir().join(format!("xasdata_cp949_{}.000", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let cf = ColumnFile::from_path(&path).expect("CP949 raw file must load");
        std::fs::remove_file(&path).ok();

        assert_eq!(cf.ncols(), 3);
        assert_eq!(cf.nrows(), 2);
        assert_eq!(cf.column(0), Some([7000.0, 7001.0].as_slice()));
        assert!(
            cf.header.iter().any(|h| h.contains("한글 시료명")),
            "Korean header should decode from CP949, got {:?}",
            cf.header
        );
    }
}
