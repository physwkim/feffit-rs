//! Athena project files (`.prj`).
//!
//! Athena (Demeter) saves a project as Perl source, normally gzip-compressed,
//! and reads it back by running it. Here it is parsed as data instead: a record
//! per spectrum (`$old_group`, `@args`, `@x`, `@y`, `@i0`, `@signal`,
//! `@stddev`, closed by `[record]`), then the `@journal`. A record's settings
//! are kept whole and in order, so the ones this crate does not read are
//! written back unchanged. Athena's other form, JSON, is read as well (not its
//! analysis settings, `_____lcf` and the like); projects are written as Perl.

mod groups;
mod perl;

pub use groups::{Exported, Imported, ImportedGroup, Reduced, Stages, Standard};
pub(crate) use groups::{foil_group, for_any_group, group_settings, settings_e0};
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::path::Path;

use crate::xasproc::AutobkParams;
use perl::{Parser, Statement};

/// A value in a project's Perl lists: a string or number (kept as written),
/// `undef`, or a nested list.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum PerlValue {
    Str(String),
    Undef,
    List(Vec<PerlValue>),
}

impl PerlValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            PerlValue::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        self.as_str()?.trim().parse().ok()
    }
}

impl From<&str> for PerlValue {
    fn from(s: &str) -> Self {
        PerlValue::Str(s.to_owned())
    }
}

impl From<String> for PerlValue {
    fn from(s: String) -> Self {
        PerlValue::Str(s)
    }
}

impl From<f64> for PerlValue {
    fn from(v: f64) -> Self {
        PerlValue::Str(v.to_string())
    }
}

/// A number for [`AthenaArgs::project`], distinct for every reading of a
/// project, in this process and the next.
pub(crate) fn reading() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::hash::RandomState::new().build_hasher().finish()
}

/// A record's key, settings and other statements (its `$xdi`), kept with
/// the group read from it.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AthenaArgs {
    pub key: String,
    pub args: Vec<(String, PerlValue)>,
    #[serde(default)]
    pub other: Vec<String>,
    /// The reading of the project it came with: its links name keys of that
    /// reading's records, which a second reading of the project shares.
    #[serde(default)]
    pub project: u64,
    /// The k and χ(k) of the record its `bkg_stan` names. The record names
    /// none once a background is computed without them, or they are of no use.
    #[serde(default)]
    pub standard: Option<(Vec<f64>, Vec<f64>)>,
    /// The journal of the project it came with, saved again with it.
    #[serde(default)]
    pub journal: Vec<String>,
    /// The other statements of that project, saved again with it.
    #[serde(default)]
    pub statements: Vec<AthenaStatement>,
}

/// A statement of a project beside its records and journal, such as
/// `%plot_features` or the state of a fit window, `@LCF`.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AthenaStatement {
    /// The statement, verbatim without its `;`.
    pub text: String,
    /// The keys of the project's records that it names. It is saved only with
    /// all of them: Athena 0.9.25 and 0.9.26 look each one up on opening the
    /// project and fail on one that is not there.
    pub names: Vec<String>,
}

/// One spectrum of a project.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AthenaRecord {
    /// Athena's key for the record (`$old_group`), unique in the project.
    pub key: String,
    /// The record's settings (`@args`), in file order.
    pub args: Vec<(String, PerlValue)>,
    /// Energy (eV), or k (Å⁻¹) for a χ(k) record.
    pub x: Vec<f64>,
    /// μ(E), or χ(k) for a χ(k) record.
    pub y: Vec<f64>,
    pub i0: Option<Vec<f64>>,
    pub signal: Option<Vec<f64>>,
    pub stddev: Option<Vec<f64>>,
    /// The record's other statements, verbatim without their `;`.
    pub other: Vec<String>,
}

impl AthenaRecord {
    pub fn arg(&self, key: &str) -> Option<&PerlValue> {
        self.args.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn arg_str(&self, key: &str) -> Option<&str> {
        self.arg(key)?.as_str()
    }

    /// A finite number; NaN or an infinity reads as absent.
    pub fn arg_f64(&self, key: &str) -> Option<f64> {
        self.arg(key)?.as_f64().filter(|v| v.is_finite())
    }

    /// An `0`/`1` flag; absent or unreadable reads as `false`.
    pub fn arg_flag(&self, key: &str) -> bool {
        self.arg_f64(key).is_some_and(|v| v != 0.0)
    }

    /// The record's E0 setting, its `bkg_e0`.
    pub(crate) fn e0(&self) -> Option<f64> {
        e0_setting(&self.args)
    }

    /// Set `key`, in place when present, else at the end.
    pub fn set_arg(&mut self, key: &str, value: impl Into<PerlValue>) {
        set_arg(&mut self.args, key, value.into());
    }
}

fn set_arg(args: &mut Vec<(String, PerlValue)>, key: &str, value: PerlValue) {
    match args.iter_mut().find(|(k, _)| k == key) {
        Some((_, v)) => *v = value,
        None => args.push((key.to_owned(), value)),
    }
}

/// The E0 `args` set, their `bkg_e0`; 0, Demeter's default, sets none, and
/// Athena finds the edge (Data/Mu.pm `initialize_e0`).
fn e0_setting(args: &[(String, PerlValue)]) -> Option<f64> {
    let (_, v) = args.iter().find(|(k, _)| k == "bkg_e0")?;
    v.as_f64().filter(|e| e.is_finite() && *e != 0.0)
}

impl AthenaArgs {
    /// The record's E0 setting, its `bkg_e0`.
    pub(crate) fn e0(&self) -> Option<f64> {
        e0_setting(&self.args)
    }

    /// The record's weight in a merge, its `importance`.
    pub(crate) fn importance(&self) -> Option<f64> {
        let (_, v) = self.args.iter().find(|(k, _)| k == "importance")?;
        v.as_f64().filter(|w| w.is_finite())
    }

    /// The record's absorber and edge, its `bkg_z` and `fft_edge`.
    pub fn absorber(&self) -> Option<(String, String)> {
        let arg = |key: &str| self.args.iter().find(|(k, _)| k == key)?.1.as_str();
        Some((arg("bkg_z")?.to_owned(), arg("fft_edge")?.to_owned()))
    }

    /// What the record says it was read from or made of, its `source`.
    pub(crate) fn source(&self) -> Option<&str> {
        self.args.iter().find(|(k, _)| k == "source")?.1.as_str()
    }

    /// The lines Athena shows of the record's file and writes above its
    /// outputs, its `titles`.
    pub(crate) fn titles(&self) -> Vec<String> {
        match self.args.iter().find(|(k, _)| k == "titles") {
            Some((_, PerlValue::List(lines))) => lines
                .iter()
                .filter_map(|l| l.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Hold `e0` as the record's E0 setting, as Athena sets its `bkg_e0`; one
    /// it already holds is left as written.
    pub(crate) fn hold_e0(&mut self, e0: f64) {
        if self.e0() != Some(e0) {
            set_arg(&mut self.args, "bkg_e0", e0.into());
        }
    }

    /// Fix no edge step, for a spectrum on another scale than the record's.
    pub(crate) fn free_step(&mut self) {
        if self.args.iter().any(|(k, _)| k == "bkg_fixstep") {
            set_arg(&mut self.args, "bkg_fixstep", "0".into());
        }
    }

    /// The key its `bkg_stan` gives, of the record whose χ(k) is its
    /// background standard.
    pub(crate) fn standard_key(&self) -> Option<&str> {
        let (_, v) = self.args.iter().find(|(k, _)| k == "bkg_stan")?;
        let key = v.as_str()?.trim();
        (!matches!(key, "" | "None" | "0")).then_some(key)
    }

    /// Name no background standard but the one a background was computed with.
    pub(crate) fn computed_with(&mut self, p: &AutobkParams) {
        let set = (p.k_std.as_ref(), p.chi_std.as_ref());
        let own = self.standard.as_ref();
        if own.is_some_and(|(k, chi)| set == (Some(k), Some(chi))) {
            return;
        }
        self.name_no_standard();
    }

    pub(crate) fn name_no_standard(&mut self) {
        self.standard = None;
        if self.standard_key().is_some() {
            set_arg(&mut self.args, "bkg_stan", "None".into());
        }
    }
}

/// A whole project file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AthenaProject {
    /// The comment lines before the first statement, `#` included. The first
    /// names the program that wrote the file.
    pub header: Vec<String>,
    pub records: Vec<AthenaRecord>,
    /// The project journal, a string per line.
    pub journal: Vec<String>,
    /// Project-level statements other than the journal and the closing `1`
    /// (`%plot_features`, `@indicator`, `@lcf_data`), verbatim without `;`.
    pub extra: Vec<String>,
}

#[derive(Debug)]
pub enum AthenaError {
    Io(std::io::Error),
    /// The file does not begin with an Athena project header.
    NotAthena,
    Syntax {
        line: usize,
        message: String,
    },
    Record {
        key: String,
        message: String,
    },
}

impl std::fmt::Display for AthenaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AthenaError::Io(e) => write!(f, "I/O error: {e}"),
            AthenaError::NotAthena => write!(f, "not an Athena project file"),
            AthenaError::Syntax { line, message } => write!(f, "line {line}: {message}"),
            AthenaError::Record { key, message } => write!(f, "record '{key}': {message}"),
        }
    }
}

impl std::error::Error for AthenaError {}

impl From<std::io::Error> for AthenaError {
    fn from(e: std::io::Error) -> Self {
        AthenaError::Io(e)
    }
}

/// The marker Athena and larch both look for near the top of a project.
const SIGNATURE: &str = "Athena project file -- ";

impl AthenaProject {
    pub fn read(path: &Path) -> Result<Self, AthenaError> {
        Self::from_bytes(&std::fs::read(path)?)
    }

    /// A project from a file's bytes, gzip-compressed or not. Text that is not
    /// UTF-8 is read as EUC-KR, as the other data files are.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AthenaError> {
        let plain;
        let bytes = if bytes.starts_with(&[0x1f, 0x8b]) {
            let mut out = Vec::new();
            flate2::read::MultiGzDecoder::new(bytes).read_to_end(&mut out)?;
            plain = out;
            &plain[..]
        } else {
            bytes
        };
        let text = match std::str::from_utf8(bytes) {
            Ok(s) => std::borrow::Cow::Borrowed(s),
            Err(_) => encoding_rs::EUC_KR.decode(bytes).0,
        };
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, AthenaError> {
        let mut end = text.len().min(500);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let head = &text[..end];
        if !head.contains(SIGNATURE) {
            return Err(AthenaError::NotAthena);
        }
        if head.contains("____header") {
            return Self::parse_json(text);
        }
        let mut project = AthenaProject {
            header: text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .take_while(|l| l.starts_with('#'))
                .map(str::to_owned)
                .collect(),
            ..Default::default()
        };
        let mut parser = Parser::new(text);
        let mut open: Option<AthenaRecord> = None;
        let syntax = |e: perl::SyntaxError| AthenaError::Syntax {
            line: e.line,
            message: e.message,
        };
        while let Some(statement) = parser.next_statement().map_err(syntax)? {
            match statement {
                Statement::RecordEnd => {
                    if let Some(record) = open.take() {
                        project.records.push(finish(record)?);
                    }
                }
                Statement::Assign {
                    sigil: '$',
                    name: "old_group",
                    value,
                    ..
                } => {
                    if let Some(record) = open.take() {
                        project.records.push(finish(record)?);
                    }
                    open = Some(AthenaRecord {
                        key: value.as_str().unwrap_or_default().to_owned(),
                        ..Default::default()
                    });
                }
                Statement::Assign {
                    sigil: '@',
                    name: "journal",
                    value,
                    ..
                } if open.is_none() => project.journal = strings(value),
                Statement::Assign {
                    sigil: '@',
                    name,
                    value,
                    text,
                } => match open.as_mut() {
                    Some(record) => record_array(record, name, value, text)?,
                    None => project.extra.push(text.to_owned()),
                },
                Statement::Unread {
                    sigil, name, error, ..
                } if matches!(
                    (sigil, name),
                    ('$', "old_group") | ('@', "args" | "x" | "y" | "i0" | "signal" | "stddev")
                ) =>
                {
                    return Err(syntax(error));
                }
                // As Demeter, which reads a journal it cannot run as none.
                Statement::Unread {
                    sigil: '@',
                    name: "journal",
                    ..
                } if open.is_none() => project.journal.clear(),
                Statement::Assign { text, .. }
                | Statement::Unread { text, .. }
                | Statement::Other(text) => match open.as_mut() {
                    Some(record) => record.other.push(text.to_owned()),
                    None if text == "1" => {}
                    None => project.extra.push(text.to_owned()),
                },
            }
        }
        if let Some(record) = open.take() {
            project.records.push(finish(record)?);
        }
        Ok(project)
    }

    /// The JSON form Demeter writes when its `project_format` is `json`: an
    /// object of `_____header<n>` lines, a member per record (`args`, `x`,
    /// `y`, `i0`, `signal`, `stddev`), `_____journal` and the record order
    /// `_____order`.
    fn parse_json(text: &str) -> Result<Self, AthenaError> {
        use serde_json::Value;
        let root: serde_json::Map<String, Value> = serde_json::from_str(text).map_err(|e| {
            let full = e.to_string();
            AthenaError::Syntax {
                line: e.line(),
                message: full
                    .rsplit_once(" at line ")
                    .map_or(full.as_str(), |(m, _)| m)
                    .to_owned(),
            }
        })?;
        let mut headers: Vec<(u32, String)> = root
            .iter()
            .filter_map(|(k, v)| {
                let n = k.strip_prefix("_____header")?.parse().ok()?;
                Some((n, v.as_str()?.to_owned()))
            })
            .collect();
        headers.sort();
        let order: Vec<String> = match root.get("_____order") {
            Some(Value::Array(keys)) => keys
                .iter()
                .filter_map(|k| k.as_str().map(str::to_owned))
                .collect(),
            _ => root
                .keys()
                .filter(|k| !k.starts_with("_____"))
                .cloned()
                .collect(),
        };
        let mut project = AthenaProject {
            header: headers.into_iter().map(|(_, h)| h).collect(),
            journal: match root.get("_____journal") {
                Some(Value::Array(lines)) => lines
                    .iter()
                    .map(|l| l.as_str().map_or_else(|| l.to_string(), str::to_owned))
                    .collect(),
                _ => Vec::new(),
            },
            ..Default::default()
        };
        for key in order {
            let mut record = AthenaRecord {
                key: key.clone(),
                ..Default::default()
            };
            let Some(Value::Object(members)) = root.get(&key) else {
                return Err(record_error(&record, "no such record"));
            };
            for (name, value) in members {
                if name == "args" {
                    let Value::Object(args) = value else {
                        return Err(record_error(&record, "args is not an object"));
                    };
                    record.args = args
                        .iter()
                        .map(|(k, v)| (k.clone(), json_value(v)))
                        .collect();
                } else if ["x", "y", "i0", "signal", "stddev"].contains(&name.as_str()) {
                    record_array(&mut record, name, json_value(value), name)?;
                }
            }
            project.records.push(finish(record)?);
        }
        Ok(project)
    }

    /// The project as Perl source, in the layout Athena writes.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for line in &self.header {
            out.push_str(line);
            out.push('\n');
        }
        for r in &self.records {
            out.push('\n');
            let _ = writeln!(out, "$old_group = {};", quote(&r.key));
            let args: Vec<String> = r
                .args
                .iter()
                .map(|(k, v)| format!("{}, {}", quote(k), perl_value(v)))
                .collect();
            let _ = writeln!(out, "@args = ({});", args.join(", "));
            for (name, values) in [
                ("x", Some(&r.x)),
                ("y", Some(&r.y)),
                ("i0", r.i0.as_ref()),
                ("signal", r.signal.as_ref()),
                ("stddev", r.stddev.as_ref()),
            ] {
                if let Some(values) = values {
                    let items: Vec<String> = values.iter().map(|v| format!("'{v}'")).collect();
                    let _ = writeln!(out, "@{name} = ({});", items.join(","));
                }
            }
            for statement in &r.other {
                let _ = writeln!(out, "{statement};");
            }
            out.push_str("[record] # \n");
        }
        let journal: Vec<String> = self.journal.iter().map(|l| quote(l)).collect();
        let _ = writeln!(out, "\n@journal = ({});", journal.join(", "));
        for statement in &self.extra {
            let _ = writeln!(out, "{statement};");
        }
        out.push_str("\n1;\n\n\n# Local Variables:\n# truncate-lines: t\n# End:\n");
        out
    }

    /// Write the project gzip-compressed, as Athena saves it.
    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(self.to_text().as_bytes())?;
        std::fs::write(path, gz.finish()?)
    }
}

fn record_error(record: &AthenaRecord, message: impl Into<String>) -> AthenaError {
    AthenaError::Record {
        key: record.key.clone(),
        message: message.into(),
    }
}

fn record_array(
    record: &mut AthenaRecord,
    name: &str,
    value: PerlValue,
    text: &str,
) -> Result<(), AthenaError> {
    let numbers = |value: PerlValue| -> Result<Vec<f64>, AthenaError> {
        let PerlValue::List(items) = value else {
            return Err(record_error(record, format!("@{name} is not a list")));
        };
        items
            .iter()
            .enumerate()
            .map(|(i, v)| {
                v.as_f64().ok_or_else(|| {
                    record_error(record, format!("@{name} item {i} is not a number"))
                })
            })
            .collect()
    };
    // Demeter's way of writing no such array, `()` or JSON's `[null]`.
    let aux = |value: PerlValue| match &value {
        PerlValue::List(items) if items.iter().all(|v| *v == PerlValue::Undef) => Ok(None),
        _ => numbers(value).map(Some),
    };
    match name {
        "args" => {
            let PerlValue::List(items) = value else {
                return Err(record_error(record, "@args is not a list"));
            };
            if items.len() % 2 != 0 {
                return Err(record_error(record, "@args has a key without a value"));
            }
            let mut items = items.into_iter();
            while let (Some(k), Some(v)) = (items.next(), items.next()) {
                let PerlValue::Str(k) = k else {
                    return Err(record_error(record, "@args has a key that is not a string"));
                };
                record.args.push((k, v));
            }
        }
        "x" => record.x = numbers(value)?,
        "y" => record.y = numbers(value)?,
        "i0" => record.i0 = aux(value)?,
        "signal" => record.signal = aux(value)?,
        "stddev" => record.stddev = aux(value)?,
        _ => record.other.push(text.to_owned()),
    }
    Ok(())
}

/// A closed record, once its spectrum is whole. Its other arrays are kept
/// whatever their length: Athena leaves them as they were when it cuts the
/// spectrum. One without `@x`, as old projects' `Default Parameters`, is
/// kept as read; it holds no group.
fn finish(record: AthenaRecord) -> Result<AthenaRecord, AthenaError> {
    let (n, len) = (record.x.len(), record.y.len());
    if n > 0 && len != n {
        return Err(record_error(
            &record,
            format!("@y has {len} points, @x has {n}"),
        ));
    }
    Ok(record)
}

/// A JSON value as Perl holds it: numbers and strings alike as strings, a
/// hash as its key, value list.
fn json_value(v: &serde_json::Value) -> PerlValue {
    use serde_json::Value;
    match v {
        Value::Null => PerlValue::Undef,
        Value::Bool(b) => PerlValue::Str(if *b { "1" } else { "0" }.to_owned()),
        Value::Number(n) => PerlValue::Str(n.to_string()),
        Value::String(s) => PerlValue::Str(s.clone()),
        Value::Array(items) => PerlValue::List(items.iter().map(json_value).collect()),
        Value::Object(map) => PerlValue::List(
            map.iter()
                .flat_map(|(k, v)| [PerlValue::Str(k.clone()), json_value(v)])
                .collect(),
        ),
    }
}

/// The strings of a list (a lone string reads as one).
fn strings(value: PerlValue) -> Vec<String> {
    match value {
        PerlValue::Str(s) => vec![s],
        PerlValue::Undef => Vec::new(),
        PerlValue::List(items) => items
            .into_iter()
            .map(|v| match v {
                PerlValue::Str(s) => s,
                _ => String::new(),
            })
            .collect(),
    }
}

/// A Perl single-quoted string; one holding a control character, `undef` or
/// `=>` double-quoted, with escapes, as Demeter and larch read a statement
/// from one line. `$` and `@` are written `\xHH` so nothing interpolates,
/// and so are the `u` of `undef` and the `>` of `=>`: larch drops a line
/// holding `undef` and reads `=>` as `:`. Not `\x{..}`: larch puts that
/// character itself into the line it evaluates, where a NUL fails it.
fn quote(s: &str) -> String {
    if !s.chars().any(char::is_control) && !s.contains("undef") && !s.contains("=>") {
        return format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"));
    }
    let mut out = String::from('"');
    for (i, c) in s.char_indices() {
        let larch_reads = match c {
            'u' => s[i..].starts_with("undef"),
            '>' => s[..i].ends_with('='),
            _ => false,
        };
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() || matches!(c, '$' | '@') || larch_reads => {
                let _ = write!(out, "\\x{:02x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `undef` is written as `''`: larch drops every line that holds `undef`.
fn perl_value(v: &PerlValue) -> String {
    match v {
        PerlValue::Str(s) => quote(s),
        PerlValue::Undef => "''".to_owned(),
        PerlValue::List(items) => {
            let items: Vec<String> = items.iter().map(perl_value).collect();
            format!("[{}]", items.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xafsft::Window;
    use crate::xasdata::batch::ReduceParams;
    use crate::xasdata::group::XasGroup;
    use crate::xasdata::reduce::{FtParams, XftrParams};
    use crate::xasproc::{AutobkParams, PreEdgeParams};

    /// What Demeter writes beyond larch: double-quoted strings with `\x{…}`,
    /// nested lists, `=>`, `undef`, a statement over two lines, unquoted
    /// numbers, a record statement and project statements this reader keeps
    /// as text.
    const DEMETER: &str = r#"# Athena project file -- Demeter version 0.9.26
# This file created at 2026-01-01T00:00:00

$old_group = 'abcde';
@args = ('label','Fe \'foil\' \\ x','titles',['line one', "caf\x{e9} \$5"],'bkg_e0' => 7112.5,
  'maybe',undef,'bkg_clamp2','Strong');
@x = ('7000','7001.5', 7003);
@y = (0.1,0.2,-3e-1);
@i0 = ('1','1','1');
$xdi = "a;b"; # a comment
[record] # 

@journal = ('first', 'second');
%plot_features = ('e_mu' => 1);
@indicator = ();
1;
"#;

    fn base() -> ReduceParams {
        ReduceParams {
            pre: PreEdgeParams::default(),
            autobk: AutobkParams::default(),
            ft: FtParams::default(),
            xftr: XftrParams::default(),
        }
    }

    /// A record without data, as old projects' `Default Parameters`, is
    /// skipped as Athena skips it, with a note; the rest are read.
    #[test]
    fn a_record_without_data_is_skipped() {
        let text = DEMETER.replacen(
            "$old_group = 'abcde';",
            "$old_group = 'Default Parameters';\n@args = ('bkg_e0', 0);\n[record]\n\n$old_group = 'abcde';",
            1,
        );
        let p = AthenaProject::parse(&text).unwrap();
        assert_eq!(p.records.len(), 2);
        let read = p.to_groups(&base());
        assert_eq!(read.groups.len(), 1);
        assert_eq!(read.groups[0].group.athena.as_ref().unwrap().key, "abcde");
        assert_eq!(
            read.notes,
            ["'Default Parameters': it holds no data, so it is not read"]
        );
    }

    /// Data::Dumper's escapes for control characters read as those.
    #[test]
    fn control_character_escapes_are_read() {
        let text = DEMETER.replacen(
            "'maybe',undef,",
            r#"'maybe',undef,'ctl',"a\1b\012c\0d\b\1779","#,
            1,
        );
        let p = AthenaProject::parse(&text).unwrap();
        assert_eq!(
            p.records[0].arg_str("ctl"),
            Some("a\u{1}b\nc\0d\u{8}\u{7f}9")
        );
    }

    /// A record's `$xdi` is saved again with the group read from it.
    #[test]
    fn a_setting_over_lines_is_saved_on_one() {
        let text = "first\nsecond\tcost $5 @ 'a' \"b\" \\ \u{7}";
        let project = AthenaProject {
            header: vec!["# Athena project file -- Demeter version 0.9.21".to_owned()],
            records: vec![AthenaRecord {
                key: "aaaaa".to_owned(),
                args: vec![("annotation".to_owned(), text.into())],
                x: vec![1.0],
                y: vec![2.0],
                ..Default::default()
            }],
            ..Default::default()
        };
        let saved = project.to_text();
        let line = saved.lines().find(|l| l.starts_with("@args")).unwrap();
        assert!(line.ends_with(");"), "{line}");
        let back = AthenaProject::parse(&saved).unwrap();
        assert_eq!(back.records[0].arg_str("annotation"), Some(text));
    }

    /// A string holding `undef` or `=>` is saved so larch keeps its line and
    /// reads it as written, and read back exactly.
    #[test]
    fn a_string_larch_would_misread_is_saved_escaped() {
        let (label, note) = ("undeformed foil", "Fe=>Fe2O3 'x' $a\0\x01");
        let project = AthenaProject {
            header: vec!["# Athena project file -- Demeter version 0.9.21".to_owned()],
            records: vec![AthenaRecord {
                key: "aaaaa".to_owned(),
                args: vec![
                    ("label".to_owned(), label.into()),
                    ("annotation".to_owned(), note.into()),
                ],
                x: vec![1.0],
                y: vec![2.0],
                ..Default::default()
            }],
            ..Default::default()
        };
        let saved = project.to_text();
        let line = saved.lines().find(|l| l.starts_with("@args")).unwrap();
        assert!(!line.contains("undef") && !line.contains("=>"), "{line}");
        assert!(!line.contains("\\x{") && line.contains("\\x00"), "{line}");
        let back = AthenaProject::parse(&saved).unwrap();
        assert_eq!(back.records[0].arg_str("label"), Some(label));
        assert_eq!(back.records[0].arg_str("annotation"), Some(note));
    }

    #[test]
    fn a_records_other_statements_are_saved_again() {
        let read = AthenaProject::parse(DEMETER).unwrap().to_groups(&base());
        let g = &read.groups[0].group;
        let out = AthenaProject::from_groups([g], &base(), "test");
        assert_eq!(out.project.records[0].other, [r#"$xdi = "a;b""#]);
    }

    #[test]
    fn reads_what_demeter_writes() {
        let p = AthenaProject::parse(DEMETER).unwrap();
        assert_eq!(p.header.len(), 2);
        assert_eq!(p.records.len(), 1);
        let r = &p.records[0];
        assert_eq!(r.key, "abcde");
        assert_eq!(r.arg_str("label"), Some("Fe 'foil' \\ x"));
        assert_eq!(
            r.arg("titles"),
            Some(&PerlValue::List(vec!["line one".into(), "café $5".into()]))
        );
        assert_eq!(r.arg_f64("bkg_e0"), Some(7112.5));
        assert_eq!(r.arg("maybe"), Some(&PerlValue::Undef));
        assert_eq!(r.arg_str("bkg_clamp2"), Some("Strong"));
        assert_eq!(r.x, [7000.0, 7001.5, 7003.0]);
        assert_eq!(r.y, [0.1, 0.2, -0.3]);
        assert_eq!(r.i0.as_deref(), Some(&[1.0, 1.0, 1.0][..]));
        assert_eq!(r.other, [r#"$xdi = "a;b""#]);
        assert_eq!(p.journal, ["first", "second"]);
        assert_eq!(
            p.extra,
            ["%plot_features = ('e_mu' => 1)", "@indicator = ()"]
        );

        let crlf = AthenaProject::parse(&DEMETER.replace('\n', "\r\n")).unwrap();
        assert_eq!(crlf, p);
    }

    /// [`DEMETER`] as Demeter writes it with `project_format = json`, plus a
    /// second record listed first in `_____order`.
    const DEMETER_JSON: &str = r##"{"_____emacs_mode": "-*- mode: json; truncate-lines: t -*-",
"_____header1": "# Athena project file -- Demeter version 0.9.26",
"_____header2": "# This file created at 2026-01-01T00:00:00",
"_____header3": "# Using Demeter 0.9.26 with perl 5.032001 and using Larch X on linux",

"zzzzz": {
           "args": {"label":"second"},
           "x": [1, 2],
           "y": [3, 4]
},
"abcde": {
           "args": {"label":"Fe 'foil' \\ x","titles":["line one","café $5"],"bkg_e0":7112.5,"maybe":null,"bkg_clamp2":"Strong"},
           "x": ["7000","7001.5",7003],
           "y": [0.1,0.2,-3e-1],
           "i0": ["1","1","1"]
},

"_____lcf": {"unused": 1},
"_____journal": ["first","second"],
"_____order": ["zzzzz","abcde"]
}
"##;

    #[test]
    fn reads_the_json_form_as_the_perl_form() {
        let json = AthenaProject::parse(DEMETER_JSON).unwrap();
        assert_eq!(json.header.len(), 3);
        let keys: Vec<&str> = json.records.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, ["zzzzz", "abcde"]);
        let perl = AthenaProject::parse(DEMETER).unwrap();
        let (j, p) = (&json.records[1], &perl.records[0]);
        let sorted = |args: &[(String, PerlValue)]| {
            let mut a = args.to_vec();
            a.sort_by(|x, y| x.0.cmp(&y.0));
            a
        };
        assert_eq!(sorted(&j.args), sorted(&p.args));
        assert_eq!((&j.x, &j.y, &j.i0), (&p.x, &p.y, &p.i0));
        assert_eq!(json.journal, perl.journal);
        let mut back = AthenaProject::parse(&json.to_text()).unwrap();
        back.records[1].set_arg("maybe", PerlValue::Undef);
        assert_eq!(back.records, json.records);
    }

    #[test]
    fn writes_what_it_reads() {
        let p = AthenaProject::parse(DEMETER).unwrap();
        let mut back = AthenaProject::parse(&p.to_text()).unwrap();
        // `undef` is written as '', larch dropping any line that holds it.
        assert!(p.to_text().lines().all(|l| !l.contains("undef")));
        back.records[0].set_arg("maybe", PerlValue::Undef);
        assert_eq!(back, p);
    }

    #[test]
    fn reads_gzip_plain_and_euc_kr() {
        let p = AthenaProject::parse(DEMETER).unwrap();
        let path = std::env::temp_dir().join(format!("feffit_prj_{}.prj", std::process::id()));
        p.write(&path).unwrap();
        let gz = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(&gz[..2], &[0x1f, 0x8b]);
        assert_eq!(
            AthenaProject::from_bytes(&gz).unwrap(),
            AthenaProject::parse(&p.to_text()).unwrap()
        );
        assert_eq!(AthenaProject::from_bytes(DEMETER.as_bytes()).unwrap(), p);
        assert!(matches!(
            AthenaProject::from_bytes(&gz[..gz.len() / 2]),
            Err(AthenaError::Io(_))
        ));

        let korean = DEMETER.replace("Fe \\'foil\\' \\\\ x", "철 호일");
        let (bytes, _, _) = encoding_rs::EUC_KR.encode(&korean);
        assert!(std::str::from_utf8(&bytes).is_err());
        let p = AthenaProject::from_bytes(&bytes).unwrap();
        assert_eq!(p.records[0].arg_str("label"), Some("철 호일"));
    }

    /// What real projects hold besides: an XDI object, a journal that is not
    /// a list, an empty array, and arrays Athena left longer than a spectrum
    /// it cut.
    #[test]
    fn reads_a_record_past_what_it_does_not_need() {
        let text = "# Athena project file -- Demeter version 0.9.26
$old_group = 'a';
@args = ('label', 'cut');
@x = ('1','2');
@y = ('3','4');
@i0 = ('5','6','7');
@signal = ();
$xdi = bless( {'comments' => 'a;b', 'npts' => 0}, 'Xray::XDI' );
[record] #
@journal = system(\"hephaestus\");
1;
";
        let p = AthenaProject::parse(text).unwrap();
        let r = &p.records[0];
        assert_eq!((r.x.len(), r.i0.as_ref().map(Vec::len)), (2, Some(3)));
        assert_eq!(r.signal, None);
        assert_eq!(
            r.other,
            ["$xdi = bless( {'comments' => 'a;b', 'npts' => 0}, 'Xray::XDI' )"]
        );
        assert!(p.journal.is_empty() && p.extra.is_empty());
        let json = AthenaProject::parse(
            r##"{"_____header1": "# Athena project file -- Demeter version 0.9.26",
"a": {"args": {}, "x": [1, 2], "y": [3, 4], "stddev": [null]}}"##,
        )
        .unwrap();
        assert_eq!(json.records[0].stddev, None);

        let imported = p.to_groups(&base());
        let g = &imported.groups[0].group;
        assert_eq!(g.i0, None);
        assert_eq!(
            imported.notes,
            ["'cut': its i0 has 3 points for 2 energies, so it is not read"]
        );
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        let err = |text: &str| AthenaProject::parse(text).unwrap_err().to_string();
        assert_eq!(err("# a column file\n1 2\n"), "not an Athena project file");
        assert_eq!(
            err(
                "{\"_____header1\": \"# Athena project file -- Demeter version 0.9.26\",\n\"a\": }"
            ),
            "line 2: expected value"
        );
        let head = "# Athena project file -- Demeter version 0.9.26\n";
        assert_eq!(
            err(&format!(
                "{head}$old_group = 'a';\n@x = ('1')\n@y = ('2');\n"
            )),
            "line 3: expected `;` after `@x`"
        );
        assert_eq!(
            err(&format!(
                "{head}$old_group = 'a';\n@x = ('1','2');\n@y = ('2');\n[record]\n"
            )),
            "record 'a': @y has 1 points, @x has 2"
        );
        assert_eq!(
            err(&format!(
                "{head}$old_group = 'a';\n@x = ('1','b');\n@y = ('2','3');\n"
            )),
            "record 'a': @x item 1 is not a number"
        );
        assert_eq!(
            err(&format!(
                "{head}$old_group = 'a';\n@args = ('label');\n@x = ('1');\n"
            )),
            "record 'a': @args has a key without a value"
        );
        assert_eq!(
            err(&format!(
                "{head}$old_group = 'a';\n@args = ('label', 'x);\n"
            )),
            "line 3: unterminated string"
        );
        assert_eq!(
            err(&format!("{head}$old_group = 'a';\n@x = load('x');\n")),
            "line 3: expected `(` after `@x =`"
        );
    }

    fn record(args: &[(&str, &str)]) -> AthenaRecord {
        AthenaRecord {
            key: "abcde".to_owned(),
            args: args
                .iter()
                .map(|&(k, v)| (k.to_owned(), v.into()))
                .collect(),
            x: vec![7000.0, 7010.0, 7020.0],
            y: vec![0.1, 0.5, 1.0],
            ..Default::default()
        }
    }

    #[test]
    fn imports_by_record_kind_and_says_what_it_skips() {
        let project = AthenaProject {
            records: vec![
                record(&[
                    ("label", "mu"),
                    ("bkg_eshift", "2.5"),
                    ("bkg_clamp1", "Medium"),
                    ("bkg_clamp2", "strong"),
                    ("bkg_nnorm", "3"),
                    ("bkg_nclamp", "3"),
                    ("bkg_funnorm", "1"),
                ]),
                record(&[("label", "chi"), ("is_chi", "1")]),
                record(&[("label", "rsp"), ("is_rsp", "1")]),
                record(&[
                    ("label", "odd"),
                    ("fft_kwindow", "triangle"),
                    ("bkg_clamp1", "jello"),
                    ("bkg_nnorm", "7"),
                    ("bkg_kwindow", "kaiser-bessel"),
                    ("bkg_dk", "0.05"),
                ]),
            ],
            ..Default::default()
        };
        let base = base();
        let imported = project.to_groups(&base);
        let labels: Vec<&str> = imported
            .groups
            .iter()
            .map(|g| g.group.label.as_str())
            .collect();
        assert_eq!(labels, ["mu", "chi", "odd"]);
        let mu = &imported.groups[0];
        assert_eq!(mu.group.energy, [7002.5, 7012.5, 7022.5]);
        assert_eq!(mu.group.energy_shift, 2.5);
        let bk = &mu.params.autobk;
        assert_eq!((bk.clamp_lo, bk.clamp_hi, bk.nclamp), (12.0, 24.0, 5));
        assert_eq!(mu.params.pre.nnorm, Some(2), "three terms: a quadratic");
        let chi = &imported.groups[1].group;
        assert!(chi.energy.is_empty());
        assert_eq!(chi.k.as_deref(), Some(&[7000.0, 7010.0, 7020.0][..]));
        let odd = &imported.groups[2].params;
        assert_eq!(odd.ft.window, base.ft.window);
        assert_eq!((odd.autobk.clamp_lo, odd.autobk.clamp_hi), (0.0, 24.0));
        assert_eq!((odd.autobk.win, odd.autobk.dk), (Window::Kaiser, 0.1));
        assert_eq!(odd.pre.nnorm, Some(2));
        assert_eq!(
            imported.notes,
            [
                "'mu': its functional normalization is not done; the usual one is".to_owned(),
                "'rsp': χ(R) records are not read".to_owned(),
                "'odd': bkg_nnorm '7' is not one of 1, 2, 3; 3 used".to_owned(),
                "'odd': bkg_clamp1 'jello' is not a clamp strength, 0 used".to_owned(),
                format!(
                    "'odd': window 'triangle' is not known, {:?} used",
                    base.ft.window
                ),
            ]
        );
    }

    /// A group's foil is written as the reference record tied to it, on its
    /// energies and shift, and is read back into the group.
    #[test]
    fn a_foil_is_saved_as_a_tied_reference_record_and_read_back() {
        let energy: Vec<f64> = (0..400).map(|i| 8800.0 + 2.0 * f64::from(i)).collect();
        let step = |at: f64| -> Vec<f64> {
            energy
                .iter()
                .map(|&e| 0.5 + ((e - at) / 3.0).atan() / std::f64::consts::PI)
                .collect()
        };
        let mut g = XasGroup::from_mu("cu", energy.clone(), step(8985.0));
        g.energy_shift = 1.5;
        g.energy_shift_error = Some(0.012);
        let foil = step(8979.0);
        g.reference = Some(crate::xasdata::Reference {
            mu: foil.clone(),
            e0: None,
            athena: None,
        });
        let plain = XasGroup::from_mu("plain", energy.clone(), step(8980.0));
        let out = AthenaProject::from_groups([&g, &plain], &base(), "test");
        let r = &out.project.records;
        assert_eq!(r.len(), 3);
        assert_eq!(r[1].arg_str("label"), Some("  Ref cu"));
        assert_eq!((&r[1].x, &r[1].y), (&r[0].x, &foil));
        assert_eq!(r[1].arg_f64("bkg_eshift"), Some(1.5));
        assert_eq!(r[1].arg_f64("bkg_delta_eshift"), Some(0.012));
        assert_eq!(r[2].arg_f64("bkg_delta_eshift"), Some(0.0));
        assert!(
            r[1].arg_f64("bkg_e0")
                .is_some_and(|e0| (e0 - 8979.0).abs() < 3.0)
        );
        for (a, b) in [(0, 1), (1, 0)] {
            for link in ["reference", "referencegroup"] {
                assert_eq!(r[a].arg_str(link), Some(r[b].key.as_str()));
            }
        }
        assert_eq!(r[2].arg_str("reference"), Some(""));

        let back = AthenaProject::parse(&out.project.to_text())
            .unwrap()
            .to_groups(&base());
        assert_eq!(back.notes, Vec::<String>::new());
        let labels: Vec<&str> = back.groups.iter().map(|i| i.group.label.as_str()).collect();
        assert_eq!(labels, ["cu", "plain"]);
        let errors: Vec<Option<f64>> = back
            .groups
            .iter()
            .map(|i| i.group.energy_shift_error)
            .collect();
        assert_eq!(errors, [Some(0.012), None]);
        let read = back.groups[0].group.reference.as_ref().unwrap();
        assert_eq!(read.mu, foil);
        assert_eq!(read.e0, r[1].arg_f64("bkg_e0"));
        assert_eq!(
            read.athena.as_ref().map(|a| a.key.as_str()),
            Some(r[1].key.as_str())
        );
        let again = AthenaProject::from_groups(back.groups.iter().map(|i| &i.group), &base(), "t");
        assert_eq!(again.project.records[1].key, r[1].key);

        // A foil's arrays other than μ(E) are not kept, and said so.
        let mut with_i0 = out.project.clone();
        with_i0.records[1].i0 = Some(vec![1.0; energy.len()]);
        let read = with_i0.to_groups(&base());
        assert_eq!(
            read.notes,
            ["'cu': its reference 'Ref cu' is kept as its μ(E), without its I0"]
        );

        // A foil's E0 setting is saved as its record's E0.
        let mut set = back.groups[0].group.clone();
        set.reference.as_mut().unwrap().e0 = Some(8977.25);
        let out = AthenaProject::from_groups([&set], &base(), "t");
        assert_eq!(out.project.records[1].arg_f64("bkg_e0"), Some(8977.25));
    }

    /// The E0 a project gives a foil is the edge it is aligned and calibrated
    /// by, as Athena takes a reference record's E0.
    #[test]
    fn a_projects_foil_e0_is_its_edge() {
        use crate::xasdata::process::align::AlignWith;
        let energy: Vec<f64> = (0..400).map(|i| 8800.0 + 2.0 * f64::from(i)).collect();
        let step = |at: f64| -> Vec<f64> {
            energy
                .iter()
                .map(|&e| 0.5 + ((e - at) / 3.0).atan() / std::f64::consts::PI)
                .collect()
        };
        let mut g = XasGroup::from_mu("cu", energy.clone(), step(8985.0));
        g.reference = Some(crate::xasdata::Reference {
            mu: step(8979.0),
            e0: None,
            athena: None,
        });
        let mut out = AthenaProject::from_groups([&g], &base(), "test").project;
        out.records[1].set_arg("bkg_e0", 8983.5);
        let back = AthenaProject::parse(&out.to_text())
            .unwrap()
            .to_groups(&base());
        let (_, edge) = AlignWith::Reference.edge(&back.groups[0].group).unwrap();
        assert_eq!(edge, 8983.5);
    }

    /// A group normalized already, which fits no ranges, is saved with the
    /// normalization settings it was computed with, and read back with them.
    #[test]
    fn a_normalized_group_is_saved_with_its_settings() {
        let energy: Vec<f64> = (0..400).map(|i| 8800.0 + 2.0 * f64::from(i)).collect();
        let mu = energy
            .iter()
            .map(|&e| 0.5 + ((e - 8985.0) / 3.0).atan() / std::f64::consts::PI)
            .collect();
        let mut g = XasGroup::from_mu("n", energy, mu);
        g.normalized = true;
        let mut p = base();
        p.pre.pre1 = Some(-200.0);
        p.pre.norm2 = Some(500.0);
        p.pre.nnorm = Some(1);
        Stages::Normalize.run(&mut g, &p).unwrap();
        assert_eq!(g.nnorm, None);
        let out = AthenaProject::from_groups([&g], &base(), "t").project;
        let r = &out.records[0];
        assert_eq!(r.arg_f64("bkg_pre1"), Some(-200.0));
        assert_eq!(r.arg_f64("bkg_nor2"), Some(500.0));
        assert_eq!(r.arg_f64("bkg_nnorm"), Some(2.0));
        let back = out.to_groups(&base());
        assert_eq!(back.groups[0].params.pre.nnorm, Some(1));
    }

    /// A group reduced with no clamps is saved with the count Athena uses,
    /// which Demeter can read, and a note.
    #[test]
    fn the_clamp_count_saved_is_athenas() {
        let energy: Vec<f64> = (0..400).map(|i| 8800.0 + 2.0 * f64::from(i)).collect();
        let mu: Vec<f64> = energy
            .iter()
            .map(|&e| 0.5 + ((e - 8980.0) / 3.0).atan() / std::f64::consts::PI)
            .collect();
        let g = XasGroup::from_mu("g", energy, mu);
        let mut p = base();
        p.autobk.nclamp = 0;
        let out = AthenaProject::from_groups([&g], &p, "test");
        assert_eq!(out.project.records[0].arg_str("bkg_nclamp"), Some("5"));
        assert!(
            out.notes.iter().any(|n| n.contains("clamp count")),
            "{:?}",
            out.notes
        );
    }

    /// A group's data type and its being normalized already are saved as
    /// Athena's flags and read back.
    #[test]
    fn the_data_type_is_saved_and_read_back() {
        let energy: Vec<f64> = (0..400).map(|i| 8800.0 + 2.0 * f64::from(i)).collect();
        let mu: Vec<f64> = energy
            .iter()
            .map(|&e| 0.5 + ((e - 8980.0) / 3.0).atan() / std::f64::consts::PI)
            .collect();
        let mut xanes = XasGroup::from_mu("xanes", energy.clone(), mu.clone());
        xanes.data_type = crate::xasdata::DataType::Xanes;
        let mut nor = XasGroup::from_mu("nor", energy.clone(), mu.clone());
        nor.normalized = true;
        let plain = XasGroup::from_mu("plain", energy, mu);
        let out = AthenaProject::from_groups([&xanes, &nor, &plain], &base(), "test");
        let flags: Vec<(Option<&str>, Option<&str>)> = out
            .project
            .records
            .iter()
            .map(|r| (r.arg_str("is_xanes"), r.arg_str("is_nor")))
            .collect();
        assert_eq!(
            flags,
            [
                (Some("1"), Some("0")),
                (Some("0"), Some("1")),
                (Some("0"), Some("0"))
            ]
        );
        assert_eq!(out.project.records[1].arg_f64("bkg_step"), Some(1.0));
        let back = AthenaProject::parse(&out.project.to_text())
            .unwrap()
            .to_groups(&base());
        let read: Vec<(crate::xasdata::DataType, bool)> = back
            .groups
            .iter()
            .map(|i| (i.group.data_type, i.group.normalized))
            .collect();
        use crate::xasdata::DataType::{Mu, Xanes};
        assert_eq!(read, [(Xanes, false), (Mu, true), (Mu, false)]);
    }

    /// A record's E0 of 0, Demeter's default, sets none: its edge is found,
    /// for the data and its foil alike.
    #[test]
    fn an_e0_of_0_has_the_edge_found() {
        let record = |key: &str, label: &str, tied: &str| AthenaRecord {
            key: key.to_owned(),
            args: vec![
                ("label".to_owned(), label.into()),
                ("is_xmu".to_owned(), "1".into()),
                ("reference".to_owned(), tied.into()),
                ("bkg_e0".to_owned(), "0".into()),
            ],
            x: (0..5).map(|i| 100.0 + f64::from(i)).collect(),
            y: (0..5).map(f64::from).collect(),
            ..Default::default()
        };
        let project = AthenaProject {
            records: vec![
                record("aaaaa", "Y", "bbbbb"),
                record("bbbbb", "  Ref Y", "aaaaa"),
            ],
            ..Default::default()
        };
        let imported = project.to_groups(&base());
        let [read] = &imported.groups[..] else {
            panic!("{:?}", imported.notes)
        };
        assert_eq!(read.params.pre.e0, None);
        assert_eq!(read.group.e0_or_setting(), None);
        assert_eq!(read.group.reference.as_ref().unwrap().e0, None);
    }

    /// Two readings of one project share its keys: each group saved stays
    /// tied to the partner read with it, not to the other reading's.
    #[test]
    fn a_project_read_twice_keeps_each_readings_ties() {
        let record = |key: &str, label: &str, tied: &str| AthenaRecord {
            key: key.to_owned(),
            args: vec![
                ("label".to_owned(), label.into()),
                ("is_xmu".to_owned(), "1".into()),
                ("reference".to_owned(), tied.into()),
            ],
            x: (0..5).map(|i| 100.0 + f64::from(i)).collect(),
            y: (0..5).map(f64::from).collect(),
            ..Default::default()
        };
        let project = AthenaProject {
            records: vec![record("ccccc", "Y", "ddddd"), record("ddddd", "Z", "ccccc")],
            ..Default::default()
        };
        let (one, two) = (project.to_groups(&base()), project.to_groups(&base()));
        let groups = one.groups.iter().chain(&two.groups).map(|i| &i.group);
        let out = AthenaProject::from_groups(groups, &base(), "test");
        let r = &out.project.records;
        let tied = |i: usize| r[i].arg_str("reference");
        for (a, b) in [(0, 1), (1, 0), (2, 3), (3, 2)] {
            assert_eq!(tied(a), Some(r[b].key.as_str()), "{a} → {b}");
        }
        assert_ne!(r[2].key, r[0].key);
    }

    /// A foil built here, with no settings of its own, is saved with the E0
    /// and step found from it, not those the caller's settings fix for
    /// another group.
    #[test]
    fn a_foil_built_here_has_its_own_edge() {
        let energy: Vec<f64> = (0..400).map(|i| 8800.0 + 2.0 * f64::from(i)).collect();
        let step = |at: f64| -> Vec<f64> {
            energy
                .iter()
                .map(|&e| 0.5 + ((e - at) / 3.0).atan() / std::f64::consts::PI)
                .collect()
        };
        let mut g = XasGroup::from_mu("cu", energy.clone(), step(8985.0));
        g.reference = Some(crate::xasdata::Reference {
            mu: step(8979.0),
            e0: None,
            athena: None,
        });
        let mut panel = base();
        panel.pre.e0 = Some(8985.0);
        panel.pre.step = Some(0.8);
        panel.autobk.k_std = Some(vec![0.0, 1.0]);
        panel.autobk.chi_std = Some(vec![0.0, 0.0]);
        let out = AthenaProject::from_groups([&g], &panel, "test");
        let foil = &out.project.records[1];
        assert_eq!(foil.arg_str("label"), Some("  Ref cu"));
        let e0 = foil.arg_f64("bkg_e0").unwrap();
        assert!((e0 - 8979.0).abs() < 3.0, "{e0}");
        assert_eq!(foil.arg_str("bkg_fixstep"), Some("0"));
        assert!(
            !out.notes.iter().any(|n| n.contains("background standard")),
            "{:?}",
            out.notes
        );
    }

    /// A foil is saved as Athena has it: of the type its own record gives it,
    /// else of its data's, normalized when its record says so, and of its
    /// record's importance.
    #[test]
    fn a_foil_keeps_its_type_and_normalization() {
        use crate::xasdata::{DataType, Reference};
        let energy: Vec<f64> = (0..400).map(|i| 8800.0 + 2.0 * f64::from(i)).collect();
        let step: Vec<f64> = energy
            .iter()
            .map(|&e| 0.5 + ((e - 8979.0) / 3.0).atan() / std::f64::consts::PI)
            .collect();
        let mut built = XasGroup::from_mu("built", energy.clone(), step.clone());
        built.data_type = DataType::Xanes;
        built.reference = Some(Reference {
            mu: step.clone(),
            e0: None,
            athena: None,
        });
        let mut read = XasGroup::from_mu("read", energy.clone(), step.clone());
        read.reference = Some(Reference {
            mu: step.clone(),
            e0: None,
            athena: Some(AthenaArgs {
                key: "rrrrr".to_owned(),
                args: vec![
                    ("is_xanes".to_owned(), "1".into()),
                    ("is_nor".to_owned(), "1".into()),
                    ("importance".to_owned(), "2".into()),
                ],
                ..Default::default()
            }),
        });
        read.importance = Some(3.0);
        let out = AthenaProject::from_groups([&built, &read], &base(), "test");
        let r = &out.project.records;
        let flags = |i: usize| (r[i].arg_str("is_xanes"), r[i].arg_str("is_nor"));
        assert_eq!(r[1].arg_str("label"), Some("  Ref built"));
        assert_eq!(flags(1), (Some("1"), Some("0")));
        assert_eq!(r[3].arg_str("label"), Some("  Ref read"));
        assert_eq!(flags(3), (Some("1"), Some("1")));
        assert_eq!(r[3].arg_f64("bkg_step"), Some(1.0));
        let importance = |i: usize| r[i].arg_f64("importance");
        assert_eq!(
            [importance(0), importance(1), importance(2), importance(3)],
            [Some(1.0), Some(1.0), Some(3.0), Some(2.0)],
            "a foil's is its record's"
        );
        let back = AthenaProject::parse(&out.project.to_text()).unwrap();
        let again = back.to_groups(&base());
        let read_back = again
            .groups
            .iter()
            .find(|g| g.group.label == "read")
            .unwrap();
        assert_eq!(read_back.group.importance, Some(3.0));
    }

    /// A reference record folds into its partner only when the names tell
    /// which is the foil; on other energies it is interpolated.
    #[test]
    fn a_reference_record_folds_into_its_partner_by_its_name() {
        let record = |key: &str, label: &str, tied: &str, x0: f64| AthenaRecord {
            key: key.to_owned(),
            args: vec![
                ("label".to_owned(), label.into()),
                ("is_xmu".to_owned(), "1".into()),
                ("reference".to_owned(), tied.into()),
            ],
            x: (0..5).map(|i| x0 + f64::from(i)).collect(),
            y: (0..5).map(f64::from).collect(),
            ..Default::default()
        };
        let project = AthenaProject {
            records: vec![
                record("aaaaa", "X", "bbbbb", 100.0),
                record("bbbbb", "  Ref X", "aaaaa", 100.5),
                record("ccccc", "Y", "ddddd", 100.0),
                record("ddddd", "Z", "ccccc", 100.0),
            ],
            ..Default::default()
        };
        let read = project.to_groups(&base());
        let labels: Vec<&str> = read.groups.iter().map(|i| i.group.label.as_str()).collect();
        assert_eq!(labels, ["X", "Y", "Z"]);
        let foil = read.groups[0].group.reference.as_ref().unwrap();
        assert!(foil.mu[0].is_nan());
        assert_eq!(foil.mu[1..], [0.5, 1.5, 2.5, 3.5]);
        assert!(read.groups[1..].iter().all(|i| i.group.reference.is_none()));
        assert_eq!(
            read.notes,
            [
                "'Y' and 'Z' are tied as each other's reference, but their names do not \
                 tell which is the foil (Athena names it 'Ref …'), so both are kept as groups",
                "'X': its reference 'Ref X' was measured on other energies; \
                 it is interpolated onto these, with no value outside 100.5 to 104.5 eV",
            ]
        );
    }

    #[test]
    fn exports_new_groups_with_their_kind_shift_and_keys() {
        let energy: Vec<f64> = (0..400).map(|i| 8800.0 + 2.0 * f64::from(i)).collect();
        let mu: Vec<f64> = energy
            .iter()
            .map(|&e| 0.2 + ((e - 8980.0) / 3.0).atan() / std::f64::consts::PI + 0.5)
            .collect();
        let mut shifted = XasGroup::from_mu("shifted", energy.clone(), mu.clone());
        shifted.energy_shift = 1.5;
        shifted.it = Some(vec![1.0; 400]);
        let chi = XasGroup::from_chi("chi", vec![0.0, 0.05, 0.1], vec![0.0, 0.01, 0.02]);
        let mut twin = XasGroup::from_mu("twin", energy.clone(), mu.clone());
        twin.athena = Some(AthenaArgs {
            key: "zzzzz".to_owned(),
            args: vec![("reference".to_owned(), "zzzzz".into())],
            ..Default::default()
        });
        let twin2 = twin.clone();
        let mut fallback = base();
        fallback.ft.window = Window::Fha;
        let out = AthenaProject::from_groups([&shifted, &chi, &twin, &twin2], &fallback, "test");

        let r = &out.project.records;
        assert_eq!(r[0].x[0], 8800.0 - 1.5);
        assert_eq!(r[0].arg_f64("bkg_eshift"), Some(1.5));
        assert!(
            r[0].arg_f64("bkg_e0")
                .is_some_and(|e0| (e0 - 8980.0).abs() < 5.0)
        );
        assert_eq!(r[0].arg_str("is_xmu"), Some("1"));
        assert_eq!(r[0].arg_str("fft_kwindow"), Some("hanning"));
        assert_eq!(r[1].arg_str("is_chi"), Some("1"));
        assert_eq!(r[1].x, [0.0, 0.05, 0.1]);
        assert_eq!(r[2].key, "zzzzz");
        assert_ne!(r[3].key, "zzzzz");
        let keys: std::collections::HashSet<&str> = r.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys.len(), 4);
        assert!(
            r.iter()
                .all(|r| r.key.len() == 5 && r.arg_str("old_group") == Some(&r.key))
        );
        assert_eq!(r[3].arg_str("reference"), Some("zzzzz"));
        assert!(
            out.notes
                .contains(&"It not saved: the project holds only μ(E), χ(k)".to_owned())
        );
        assert!(out.notes.contains(
            &"'chi': the flat-top Hanning window is saved as Athena's hanning".to_owned()
        ));

        let back = AthenaProject::parse(&out.project.to_text()).unwrap();
        let again = back.to_groups(&base());
        assert_eq!(again.groups[0].group.energy, energy);
    }

    #[test]
    fn exports_links_only_to_saved_records_and_athenas_numbers() {
        let energy: Vec<f64> = (0..400).map(|i| 8800.0 + 2.0 * f64::from(i)).collect();
        let mu: Vec<f64> = energy
            .iter()
            .map(|&e| 0.2 + ((e - 8980.0) / 3.0).atan() / std::f64::consts::PI + 0.5)
            .collect();
        let linked = |label: &str, key: &str, partner: &str| {
            let mut g = XasGroup::from_mu(label, energy.clone(), mu.clone());
            g.athena = Some(AthenaArgs {
                key: key.to_owned(),
                args: vec![
                    ("reference".to_owned(), partner.into()),
                    ("referencegroup".to_owned(), partner.into()),
                    ("bkg_stan".to_owned(), "ccccc".into()),
                ],
                ..Default::default()
            });
            g
        };
        let mut data = linked("data", "aaaaa", "bbbbb");
        data.signal = Some(vec![2.0; 400]);
        data.stddev = Some(vec![0.01; 400]);
        let mut p = base();
        p.pre.nnorm = Some(3);
        p.autobk.clamp_hi = 2.5;
        p.autobk.nclamp = 5;
        data.reduced_with = Some(p);
        let mut reference = linked("ref", "bbbbb", "aaaaa");
        reference.reduced_with = Some(base());

        let pair = AthenaProject::from_groups([&data, &reference], &base(), "test");
        let r = &pair.project.records;
        for (rec, partner) in [(&r[0], "bbbbb"), (&r[1], "aaaaa")] {
            assert_eq!(rec.arg_str("reference"), Some(partner));
            assert_eq!(rec.arg_str("referencegroup"), Some(partner));
            assert_eq!(rec.arg_str("bkg_stan"), Some("None"));
        }
        assert_eq!(r[0].arg_str("bkg_nnorm"), Some("3"));
        assert_eq!(r[0].signal.as_deref(), Some(&[2.0; 400][..]));
        assert_eq!(r[0].stddev.as_deref(), Some(&[0.01; 400][..]));
        assert_eq!(
            pair.notes,
            [
                "'data': its post-edge order 3 is saved as 2, Athena's highest",
                "'data': bkg_clamp2 2.5 is not a whole number; Athena reads it as 2",
                "1 group(s) were reduced with a clamp count other than 5, which Athena always uses",
            ]
        );

        let alone = AthenaProject::from_groups([&data], &base(), "test");
        let r = &alone.project.records[0];
        assert_eq!(r.arg_str("reference"), Some(""));
        assert_eq!(r.arg_str("referencegroup"), Some(""));
        let back = AthenaProject::parse(&pair.project.to_text()).unwrap();
        let again = back.to_groups(&base());
        assert_eq!(again.groups[0].group.signal, data.signal);
        assert_eq!(again.groups[0].params.pre.nnorm, Some(2));
    }

    /// A merge of χ(k) keeps its spread through a save, as a merge of μ(E)
    /// does.
    #[test]
    fn the_spread_of_a_chi_merge_is_saved_and_read_back() {
        use crate::xasdata::process::merge::{MergeSpace, MergeWeight, merge_groups};
        let k: Vec<f64> = (0..200).map(|i| 0.05 * i as f64).collect();
        let scan = |a: f64| {
            let chi = k.iter().map(|v| a * v.sin()).collect();
            XasGroup::from_chi("scan", k.clone(), chi)
        };
        let (a, b) = (scan(1.0), scan(1.1));
        let g = merge_groups(&[&a, &b], MergeSpace::Chi, MergeWeight::Importance)
            .unwrap()
            .group;
        let saved = AthenaProject::from_groups([&g, &a], &base(), "test");
        // Athena plots the spread only of a record that says it is a merge.
        let flags: Vec<_> = saved
            .project
            .records
            .iter()
            .map(|r| r.arg_str("is_merge"))
            .collect();
        assert_eq!(flags, [Some("k"), Some("0")]);
        let back = AthenaProject::parse(&saved.project.to_text()).unwrap();
        let again = back.to_groups(&base());
        assert_eq!(again.groups[0].stages, Stages::Transform);
        assert_eq!(again.groups[0].group.stddev, g.stddev);
        assert_eq!(again.groups[0].group.merged, Some(MergeSpace::Chi));
        assert!(again.notes.is_empty(), "{:?}", again.notes);
    }
}
