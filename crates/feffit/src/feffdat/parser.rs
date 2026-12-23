//! Parser for `feffNNNN.dat` files, a faithful port of
//! `larch.xafs.feffdat.FeffDatFile._read`.
//!
//! The file has four regions, switched by marker lines:
//!   * line 1            -> title (cols 0..64) + version (cols 64..)
//!   * `header`          -> `Abs`/`Pot` potentials, `Gam_ch=`, `Mu=`
//!   * `path`  (after a `----` rule) -> nleg/degen/reff/... then path geometry
//!   * `arrays`(after the `k ... real[p]@#` header) -> the 7-column data block
//!
//! Only the `pha/amp/rep/lam/k` arrays and `reff/degen` feed the EXAFS
//! equation; the rest is metadata reproduced for reporting parity.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use crate::feffdat::constants::ktoe;
use crate::feffdat::interp::CubicSpline;

#[derive(Debug, Clone, PartialEq)]
pub struct Potential {
    pub ipot: i64,
    /// 0 when the file gives no number.
    pub iz: i64,
    /// NaN when the file gives no number.
    pub rmt: f64,
    /// NaN when the file gives no number.
    pub rnm: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GeomAtom {
    pub label: String,
    pub iz: i64,
    pub ipot: i64,
    /// Atomic mass (amu), looked up from `iz` at parse time — larch sets this
    /// with `xraydb.atomic_mass(iz)`. `0.0` if `iz` is out of the table range.
    pub mass: f64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

/// Parsed contents of one `feffNNNN.dat` file.
///
/// Mirrors the attributes of `larch.xafs.feffdat.FeffDatFile` that the EXAFS
/// calculation and reporting depend on. χ(k) needs none of the header's values:
/// `gam_ch`, `vmu`, `vfermi`, `vint` and `rs_int` are NaN when the file gives no
/// number for them, as Fortran's `******` is none.
#[derive(Debug, Clone, Default)]
pub struct FeffDatFile {
    pub filename: Option<String>,
    pub title: String,
    pub version: String,
    pub shell: String,
    pub absorber: Option<String>,

    pub nleg: usize,
    pub degen: f64,
    pub reff: f64,
    pub rnorman: f64,
    pub edge: f64,

    pub gam_ch: f64,
    pub exch: String,
    pub vmu: f64,
    pub vfermi: f64,
    pub vint: f64,
    pub rs_int: f64,

    pub potentials: Vec<Potential>,
    pub geom: Vec<GeomAtom>,

    // raw data columns
    pub k: Vec<f64>,
    pub real_phc: Vec<f64>,
    pub mag_feff: Vec<f64>,
    pub pha_feff: Vec<f64>,
    pub red_fact: Vec<f64>,
    pub lam: Vec<f64>,
    pub rep: Vec<f64>,

    // derived columns (see `_read`: pha = real_phc + pha_feff, amp = mag_feff * red_fact)
    pub pha: Vec<f64>,
    pub amp: Vec<f64>,
}

/// The part of a file its path's splines are made from.
pub(crate) const TABLE: &str = "table of amplitudes and phases over a rising k";

const ATOMS: &str = "positions of its atoms";

/// Why a `feffNNNN.dat` file gives no path.
#[derive(Debug)]
pub enum FeffDatError {
    /// The file could not be read.
    Io { file: PathBuf, source: io::Error },
    /// The file, or a text of none, lacks a part of a path.
    Missing {
        file: Option<String>,
        part: &'static str,
    },
    /// A line of the table of amplitudes and phases, counted from 1, is no
    /// row of it.
    Row { file: Option<String>, line: usize },
}

impl fmt::Display for FeffDatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let FeffDatError::Missing { file, .. } | FeffDatError::Row { file, .. } = self
            && let Some(file) = file
        {
            write!(f, "{file}: ")?;
        }
        match self {
            FeffDatError::Io { file, source } => write!(f, "{}: {source}", file.display()),
            FeffDatError::Missing { part, .. } => {
                write!(f, "not a whole FEFF path, it has no {part}")
            }
            FeffDatError::Row { line, .. } => write!(
                f,
                "line {line}: a row of the amplitudes and phases needs seven numbers"
            ),
        }
    }
}

impl std::error::Error for FeffDatError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            FeffDatError::Io { source, .. } => Some(source),
            FeffDatError::Missing { .. } | FeffDatError::Row { .. } => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Header,
    Path,
    Arrays,
}

/// What the file at `path` is called, and its bytes.
pub(crate) fn content(path: &Path) -> Result<(String, Vec<u8>), FeffDatError> {
    let bytes = std::fs::read(path).map_err(|source| FeffDatError::Io {
        file: path.to_owned(),
        source,
    })?;
    Ok((path.to_string_lossy().into_owned(), bytes))
}

impl FeffDatFile {
    /// Read and parse a `feffNNNN.dat` file from disk.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, FeffDatError> {
        let (name, bytes) = content(path.as_ref())?;
        Self::from_bytes(name, &bytes)
    }

    /// The file called `name` that holds `bytes`.
    pub(crate) fn from_bytes(name: String, bytes: &[u8]) -> Result<Self, FeffDatError> {
        // Lenient decode: the TITLE line can carry CP949/EUC-KR text from a
        // Korean-typed feff.inp, which a strict UTF-8 read would reject.
        let f = Self::read(&crate::textio::decode_lenient(bytes), Some(name))?;
        f.check()?;
        Ok(f)
    }

    /// Whether the file has every part a path is computed from.
    pub(crate) fn check(&self) -> Result<(), FeffDatError> {
        let columns = [&self.pha, &self.amp, &self.rep, &self.lam];
        let placed = |a: &GeomAtom| [a.x, a.y, a.z].iter().all(|v| v.is_finite());
        let part = if self.nleg == 0 || !self.degen.is_finite() || !self.reff.is_finite() {
            "line of its legs, degeneracy and half length"
        } else if self.geom.len() < 2 || !self.geom.iter().all(placed) {
            ATOMS
        } else if !columns.iter().all(|c| CubicSpline::fits(&self.k, c)) {
            TABLE
        } else {
            return Ok(());
        };
        Err(self.lacks(part))
    }

    pub(crate) fn lacks(&self, part: &'static str) -> FeffDatError {
        FeffDatError::Missing {
            file: self.filename.clone(),
            part,
        }
    }

    /// Largest wavenumber present in the tabulated grid.
    pub fn k_max(&self) -> f64 {
        self.k.last().copied().unwrap_or(0.0)
    }

    /// Reduced mass of the path (amu), the `rmass` FEFFDAT symbol. Matches
    /// larch's `FeffDatFile.rmass`: `1 / Σ 1/max(1, amass)` over path atoms.
    pub fn rmass(&self) -> f64 {
        let s: f64 = self.geom.iter().map(|a| 1.0 / a.mass.max(1.0)).sum();
        if s > 0.0 { 1.0 / s } else { 0.0 }
    }

    /// Parse the textual contents of a `feffNNNN.dat` file.
    pub fn parse(text: &str) -> Result<Self, FeffDatError> {
        let f = Self::read(text, None)?;
        f.check()?;
        Ok(f)
    }

    /// The file as it is written.
    fn read(text: &str, filename: Option<String>) -> Result<Self, FeffDatError> {
        let mut f = FeffDatFile {
            filename,
            gam_ch: f64::NAN,
            vmu: f64::NAN,
            vfermi: f64::NAN,
            vint: f64::NAN,
            rs_int: f64::NAN,
            ..FeffDatFile::default()
        };
        let mut mode = Mode::Header;
        let mut pcounter: usize = 0;
        let mut data: Vec<[f64; 7]> = Vec::new();

        for (idx, raw) in text.lines().enumerate() {
            // larch: line = line[:-1].strip(); drop a leading '#'; strip again.
            let trimmed = raw.trim();
            let line = trimmed.strip_prefix('#').map(str::trim).unwrap_or(trimmed);

            // line 1: title (cols 0..64) + version (cols 64..)
            if idx == 0 {
                let chars: Vec<char> = line.chars().collect();
                f.title = chars.iter().take(64).collect::<String>().trim().to_string();
                f.version = chars.iter().skip(64).collect::<String>().trim().to_string();
                continue;
            }

            // region transitions (checked before the per-mode dispatch)
            if line.starts_with('k') && line.ends_with("real[p]@#") {
                mode = Mode::Arrays;
                continue;
            } else if char_window(line, 2, 10).contains("----") {
                mode = Mode::Path;
                continue;
            }

            match mode {
                Mode::Header => parse_header_line(&mut f, line),
                Mode::Path => {
                    pcounter += 1;
                    parse_path_line(&mut f, line, pcounter).map_err(|part| f.lacks(part))?;
                }
                Mode::Arrays if line.is_empty() => {}
                Mode::Arrays => match parse_array_row(line) {
                    Some(row) => data.push(row),
                    None => {
                        return Err(FeffDatError::Row {
                            file: f.filename,
                            line: idx + 1,
                        });
                    }
                },
            }
        }

        // transpose the data block into columns
        let n = data.len();
        let col = |j: usize| -> Vec<f64> { data.iter().map(|r| r[j]).collect() };
        f.k = col(0);
        f.real_phc = col(1);
        f.mag_feff = col(2);
        f.pha_feff = col(3);
        f.red_fact = col(4);
        f.lam = col(5);
        f.rep = col(6);
        f.pha = (0..n).map(|i| f.real_phc[i] + f.pha_feff[i]).collect();
        f.amp = (0..n).map(|i| f.mag_feff[i] * f.red_fact[i]).collect();
        Ok(f)
    }
}

/// Python-style `s[start:stop]` over characters (saturating, never panics).
fn char_window(s: &str, start: usize, stop: usize) -> String {
    s.chars()
        .skip(start)
        .take(stop.saturating_sub(start))
        .collect()
}

/// True when `line` begins with `word` followed by a word boundary
/// (whitespace or end-of-line), matching the leading `^word\b` regexes.
fn starts_word(line: &str, word: &str) -> bool {
    match line.strip_prefix(word) {
        Some(rest) => rest
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_'),
        None => false,
    }
}

fn number(word: Option<&&str>) -> f64 {
    word.and_then(|w| w.parse().ok()).unwrap_or(f64::NAN)
}

fn parse_header_line(f: &mut FeffDatFile, line: &str) {
    let is_abs = starts_word(line, "Abs");
    let is_pot = pot_with_index(line).is_some();

    if (is_abs || is_pot) && has_z_eq(line) {
        // larch: words = line.replace('=', ' ').split(); pop 'Abs'/'Pot'.
        let cleaned = line.replace('=', " ");
        let mut words: Vec<&str> = cleaned.split_whitespace().collect();
        words.remove(0); // 'Abs' or 'Pot'
        let mut ipot = 0i64;
        if is_pot {
            ipot = words.remove(0).parse().unwrap_or(0);
        }
        let iz = words.get(1).and_then(|w| w.parse().ok()).unwrap_or(0);
        let rmt = number(words.get(3));
        let rnm = number(words.get(5));
        if is_abs && let Some(s) = words.get(6) {
            f.shell = (*s).to_string();
        }
        f.potentials.push(Potential { ipot, iz, rmt, rnm });
    } else if starts_word(line, "Gam_ch") && line.contains('=') {
        // 'Gam_ch=<val> <exch...>'  (larch: split(None, 2) -> 3 tokens max)
        let cleaned = line.replace('=', " ");
        let toks: Vec<&str> = cleaned.split_whitespace().collect();
        if toks.len() >= 2 {
            f.gam_ch = number(toks.get(1));
            f.exch = toks[2..].join(" ");
        }
    } else if starts_word(line, "Mu") && line.contains('=') {
        // 'Mu=<vmu> kf=<kf> Vint=<vint> Rs_int=<rs>'
        let cleaned = line.replace('=', " ").replace("eV", " ");
        let w: Vec<&str> = cleaned.split_whitespace().collect();
        if w.len() >= 8 {
            f.vmu = number(w.get(1));
            f.vfermi = ktoe(number(w.get(3)));
            f.vint = number(w.get(5));
            f.rs_int = number(w.get(7));
        }
    }
}

/// `^Pot\s+\d+` -> the parsed pot index.
fn pot_with_index(line: &str) -> Option<i64> {
    let rest = line.strip_prefix("Pot")?;
    if rest == line {
        return None;
    }
    let rest = rest.trim_start();
    if rest.len() == line.len() - 3 {
        return None; // no whitespace separated the digit -> not '^Pot\s+\d+'
    }
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// Matches `\bZ\s*=` anywhere in the line (e.g. `Z=29` or `Z =29`).
fn has_z_eq(line: &str) -> bool {
    let bytes = line.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'Z' {
            // word boundary before Z
            let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            if !prev_ok {
                continue;
            }
            let mut j = i + 1;
            while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                return true;
            }
        }
    }
    false
}

fn parse_path_line(f: &mut FeffDatFile, line: &str, pcounter: usize) -> Result<(), &'static str> {
    if pcounter == 1 {
        // 'nleg deg reff rnrmav edge ...'
        let w: Vec<f64> = line
            .split_whitespace()
            .take(5)
            .filter_map(|s| s.parse().ok())
            .collect();
        if w.len() >= 5 {
            f.nleg = w[0] as usize;
            f.degen = w[1];
            f.reff = w[2];
            f.rnorman = w[3];
            f.edge = w[4];
        }
    } else if pcounter > 2 && !line.is_empty() {
        let atom = parse_atom(line).ok_or(ATOMS)?;
        if f.geom.is_empty() {
            f.absorber = Some(atom.label.clone());
        }
        f.geom.push(atom);
    }
    Ok(())
}

/// `x y z ipot iz [label] ...`
fn parse_atom(line: &str) -> Option<GeomAtom> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let place = |at: usize| words.get(at)?.parse().ok();
    let ipot = words.get(3)?.parse().ok()?;
    let iz = words.get(4)?.parse().ok()?;
    // larch falls back to xraydb.atomic_symbol(iz); the example files always
    // carry an explicit label, so the table lookup is deferred to a later
    // milestone (only needed for label-less rows).
    let label = words
        .get(5)
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("Z{iz}"));
    Some(GeomAtom {
        label,
        iz,
        ipot,
        mass: crate::feffdat::mass::atomic_mass(iz).unwrap_or(0.0),
        x: place(0)?,
        y: place(1)?,
        z: place(2)?,
    })
}

fn parse_array_row(line: &str) -> Option<[f64; 7]> {
    let row: Option<Vec<f64>> = (line.split_whitespace())
        .map(|word| word.parse().ok().filter(|v: &f64| v.is_finite()))
        .collect();
    row?.try_into().ok()
}
