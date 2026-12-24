//! The FEFFIT tab: load Feff path files, define global fit variables and
//! per-path parameter expressions, run the [`feffit`](fn@feffit::feffit) fit against the current
//! group's `chi(k)`, and display the statistics and a data-vs-model curve.
//!
//! Following the rest of the GUI, [`FeffitUi::controls`] only *collects* the
//! user's intent into a [`FeffitAction`] for the actions that need app-owned
//! resources (a file dialog, the current group's data); list/table edits it
//! applies to itself directly. The actual fit assembly lives in
//! [`FeffitUi::run_group`], which the app calls with the group.

use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::Arc;

use eframe::egui;
use feffit::digits::{found, given, statistic, value_and_error};
use feffit::feffdat::{FeffDatFile, FeffPath, KGrid};
use feffit::params::{ParamError, Parameters};
use feffit::xasdata::{Window, XasGroup};
use feffit::{
    DataSet, FeffitResult, FitDataSet, FitError, FitSpace, PathSpec, Spec, Transform, XafsOutput,
    feffit, feffit_eval, xafsft,
};
use rsplot::widget::form;

use crate::chi_io::one_line;
use crate::limit::{Limit, free};
use crate::plot_files::GraphItem;
use crate::same::{same_value, same_values};
use crate::session::{Groups, Stamp};
use crate::widgets::{Numbered, keyed_row, when_some};

mod path_number;
mod saved;
mod stops;

pub use path_number::PathNumber;

/// What the FEFFIT controls need the app to do this frame.
pub enum FeffitAction {
    /// Open a file dialog and add the chosen Feff path file(s).
    AddPath,
    /// Run the fit against the current group's `chi(k)`.
    Run,
    /// Redraw the data-vs-model plot (the plot space/part changed).
    Replot,
    /// Open the Plot Data overlay window for the fit's group (the original's
    /// "Send to plot data").
    SendToPlotData,
    /// Save the current fit report to a file (the original's "Save result").
    SaveResult,
    /// Load a saved result/text file into the pop-up viewer ("Load result").
    LoadResult,
    /// Import a UWXAFS `feffit.inp` to populate the fit ("Load inp").
    LoadInp,
}

/// How a global variable enters the fit.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ParamKind {
    /// A free fit variable starting at `value`.
    Vary,
    /// Held fixed at `value`.
    Fixed,
    /// A constraint expression over the other variables.
    Expr,
}

/// The range a free variable is held to; an infinite side has no bound.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Bounds {
    min: f64,
    max: f64,
}

impl Bounds {
    const NONE: Self = Self {
        min: f64::NEG_INFINITY,
        max: f64::INFINITY,
    };
}

/// One global fit variable / constraint row.
#[derive(Clone)]
struct ParamRow {
    name: String,
    kind: ParamKind,
    value: f64,
    expr: String,
    bounds: Bounds,
}

/// A project file can give NaN for the value.
impl PartialEq for ParamRow {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            name,
            kind,
            value,
            expr,
            bounds,
        } = other;
        same_value(self.value, *value)
            && (&self.name, &self.kind, &self.expr, &self.bounds) == (name, kind, expr, bounds)
    }
}

impl ParamRow {
    fn var(name: &str, value: f64) -> Self {
        Self {
            name: name.to_owned(),
            kind: ParamKind::Vary,
            value,
            expr: String::new(),
            bounds: Bounds::NONE,
        }
    }

    fn define(&self, params: &mut Parameters) -> Result<(), ParamError> {
        match self.kind {
            ParamKind::Vary => {
                let Bounds { min, max } = self.bounds;
                params.add_var_bounded(&self.name, self.value, min, max)?;
            }
            ParamKind::Fixed => params.add_fixed(&self.name, self.value),
            ParamKind::Expr => params.add_expr(&self.name, self.expr.trim()),
        }
        Ok(())
    }
}

/// The global parameters as an MCP `set_params` call changes them, the
/// table's own once the whole call is checked.
pub struct GlobalParams(Vec<ParamRow>);

impl GlobalParams {
    /// Change what is given of the parameter `name`, or add it, and tell what
    /// it is now. `kind` is "vary" or "fixed" (at its value) or "expr" (its
    /// expression), the table's three kinds.
    pub fn set(
        &mut self,
        name: &str,
        kind: &str,
        value: Option<f64>,
        expr: Option<&str>,
    ) -> Result<String, String> {
        let needs = |what: &str| format!("parameter \"{name}\": kind \"{kind}\" needs {what}");
        let at = self.0.iter().position(|row| row.name == name);
        let mut row = match at {
            Some(i) => self.0[i].clone(),
            None if value.is_none() && kind != "expr" => return Err(needs("a value")),
            None => ParamRow::var(name, 0.0),
        };
        row.kind = match kind {
            "vary" => ParamKind::Vary,
            "fixed" => ParamKind::Fixed,
            "expr" => ParamKind::Expr,
            other => return Err(format!("unknown parameter kind \"{other}\" for \"{name}\"")),
        };
        row.value = value.unwrap_or(row.value);
        if let Some(expr) = expr {
            row.expr = expr.to_owned();
        }
        let now = if row.kind == ParamKind::Expr {
            if row.expr.trim().is_empty() {
                return Err(needs("an expression"));
            }
            format!("param {name} = {kind} \"{}\"", row.expr)
        } else {
            format!("param {name} = {kind} {}", row.value)
        };
        match at {
            Some(i) => self.0[i] = row,
            None => self.0.push(row),
        }
        Ok(now)
    }
}

/// The four per-path local fit parameters (the original's per-path "Guess/Set"
/// block), in display order. Each, when enabled, registers an auto-named
/// variable `<base><pathindex>` (1-based): the coordination factor `N` (the
/// amplitude is `amp·N`), the Debye-Waller `sig` (σ²), and the `third`/`fourth`
/// cumulants. `(base, hint)`.
const PATH_LOCALS: [(&str, &str); 4] = [
    ("N", "coordination factor — amplitude is amp·N"),
    ("sig", "σ² Debye-Waller (Å²)"),
    ("third", "3rd cumulant C₃ (Å³)"),
    ("fourth", "4th cumulant C₄ (Å⁴)"),
];
const LOC_N: usize = 0;
const LOC_SIG: usize = 1;
const LOC_THIRD: usize = 2;
const LOC_FOURTH: usize = 3;

/// The Transform fields' limits; those of the k- and R-window also bound a
/// band drag on the graph.
pub(crate) const KMIN: Limit<f64> = Limit::new("fit kmin", 0.0..=8.0);
pub(crate) const KMAX: Limit<f64> = Limit::new("fit kmax", 6.0..=20.0);
pub(crate) const RMIN: Limit<f64> = Limit::new("fit rmin", 0.0..=4.0);
pub(crate) const RMAX: Limit<f64> = Limit::new("fit rmax", 1.0..=8.0);
pub(crate) const DK: Limit<f64> = Limit::new("fit dk", 0.0..=4.0);
pub(crate) const DR: Limit<f64> = Limit::new("fit dr", 0.0..=2.0);
pub(crate) const KWEIGHT: Limit<i32> = Limit::new("fit kweight", 0..=4);

/// One per-path fit parameter: a refined (`Vary` = "guess") or held
/// (`Fixed` = "set") value, an `Expr` override (an expression over other
/// variables, used by `.inp` import), and an enable flag. When disabled the path
/// parameter is the constant `value` (so a disabled `N` gives amplitude `amp·1`).
#[derive(Clone, PartialEq)]
struct PathLocal {
    kind: ParamKind,
    value: f64,
    expr: String,
    enabled: bool,
    bounds: Bounds,
}

impl PathLocal {
    fn guess(value: f64) -> Self {
        Self {
            kind: ParamKind::Vary,
            value,
            expr: String::new(),
            enabled: true,
            bounds: Bounds::NONE,
        }
    }
    fn set(value: f64) -> Self {
        Self {
            kind: ParamKind::Fixed,
            ..Self::guess(value)
        }
    }
    /// A parameter present in the block but unchecked (off): a fixed constant.
    fn off(value: f64) -> Self {
        Self {
            enabled: false,
            ..Self::guess(value)
        }
    }

    /// Whether this local defines its own variable; a disabled or `Expr` local
    /// references existing variables instead.
    fn registers(&self) -> bool {
        self.enabled && self.kind != ParamKind::Expr
    }

    /// The [`Spec`] for an additive path parameter (σ²/third/fourth): the
    /// variable `name` when enabled, the typed expression for `Expr`, else the
    /// constant value.
    fn spec(&self, name: &str) -> Spec {
        if !self.enabled {
            return Spec::Const(self.value);
        }
        match self.kind {
            ParamKind::Expr => parse_spec(&self.expr),
            _ => Spec::Expr(name.to_owned()),
        }
    }

    /// The multiplicative factor for the amplitude `amp · factor` (the `N`
    /// local): the variable `name`, the parenthesised expression, or the constant.
    fn factor(&self, name: &str) -> String {
        if !self.enabled {
            return format!("{}", self.value);
        }
        match self.kind {
            ParamKind::Expr => format!("({})", self.expr.trim()),
            _ => name.to_owned(),
        }
    }
}

/// MCP `add_path` wiring overrides: each field, when set, replaces that part of
/// the standard starter wiring with the given expression over the global
/// parameters (a plain number is a constant). `n`/`sigma2`/`third`/`fourth`
/// land in the matching per-path local as an enabled expression; `s02` replaces
/// the whole `amp·N` amplitude.
#[derive(Default)]
pub struct PathWiring {
    pub degen: Option<String>,
    pub e0: Option<String>,
    pub ei: Option<String>,
    pub deltar: Option<String>,
    pub s02: Option<String>,
    pub n: Option<String>,
    pub sigma2: Option<String>,
    pub third: Option<String>,
    pub fourth: Option<String>,
}

/// A path's FEFF data as loaded, equal to another's when the files say the same,
/// whatever they are called.
#[derive(Clone)]
struct FeffData(Arc<FeffPath>);

impl PartialEq for FeffData {
    fn eq(&self, other: &Self) -> bool {
        // As text, which has every field and finds a NaN of the header equal to
        // itself.
        let said = |FeffData(path): &Self| {
            let file = FeffDatFile {
                filename: None,
                ..path.feffdat().clone()
            };
            format!("{file:?}")
        };
        // Quick where one was read from a project file, so that a run is told
        // from the setup on the screen in every frame.
        let same_file = |a: &FeffPath, b: &FeffPath| {
            (a.file_bytes().zip(b.file_bytes())).is_some_and(|(a, b)| a == b)
        };
        Arc::ptr_eq(&self.0, &other.0) || same_file(&self.0, &other.0) || said(self) == said(other)
    }
}

/// One loaded Feff path: the shared-parameter wiring (editable expressions over
/// the global variables / the `.dat` file) plus the per-path local fit
/// parameters ([`PATH_LOCALS`]).
#[derive(Clone, PartialEq)]
struct PathRow {
    label: String,
    number: PathNumber,
    enabled: bool,
    feff: FeffData,
    /// Editable expressions for the shared path parameters: `degen` (from the
    /// file), `e0`/`deltar` wired to the global variables, and `ei`.
    degen: String,
    e0: String,
    ei: String,
    deltar: String,
    /// Per-path amplitude override (`.inp` import / advanced). `None` derives the
    /// amplitude `amp·N` from the shared `amp` global and the `N` local.
    s02_override: Option<String>,
    locals: PathLocals,
}

/// The per-path local fit parameters, in [`PATH_LOCALS`] order.
#[derive(Clone, PartialEq)]
struct PathLocals([PathLocal; 4]);

impl std::ops::Deref for PathLocals {
    type Target = [PathLocal; 4];

    fn deref(&self) -> &[PathLocal; 4] {
        &self.0
    }
}

impl std::ops::DerefMut for PathLocals {
    fn deref_mut(&mut self) -> &mut [PathLocal; 4] {
        &mut self.0
    }
}

impl PathRow {
    /// Seed a freshly loaded path with the standard first-shell wiring: `degen`
    /// from the file, `e0`/`Δr` bound to the shared globals, the amplitude
    /// `amp·N`, and a refined per-path σ² — ready to fit.
    fn new(label: String, path: FeffPath, number: PathNumber) -> Self {
        let degen = format!("{}", path.feffdat().degen);
        Self {
            label,
            number,
            enabled: true,
            feff: FeffData(Arc::new(path)),
            degen,
            e0: "del_e0".to_owned(),
            ei: "0".to_owned(),
            deltar: "alpha*reff".to_owned(),
            s02_override: None,
            locals: default_locals(),
        }
    }

    fn file(&self) -> &FeffDatFile {
        self.feff.0.feffdat()
    }

    /// What tells the path's widgets from those of another.
    fn key(&self) -> (PathNumber, String) {
        (self.number, self.label.clone())
    }

    /// Reset this path's parameters to the standard first-shell starter wiring
    /// (the original "Init" button for the selected path).
    fn reset_specs(&mut self) {
        self.degen = format!("{}", self.file().degen);
        self.e0 = "del_e0".to_owned();
        self.ei = "0".to_owned();
        self.deltar = "alpha*reff".to_owned();
        self.s02_override = None;
        self.locals = default_locals();
    }

    /// Its label, with its folder where another of `rows` has the same.
    fn told_from(&self, rows: &[&PathRow]) -> String {
        let label = one_line(&self.label);
        let file = self.file().filename.as_deref();
        match file.and_then(|f| Path::new(f).parent()) {
            Some(folder) if rows.iter().filter(|p| p.label == self.label).count() > 1 => {
                format!("{label} in {}", one_line(&folder.display().to_string()))
            }
            _ => label,
        }
    }

    /// Its number and file, as errors and the status line call a path.
    fn told(&self, rows: &[&PathRow]) -> String {
        format!("path {}, {}", self.number, self.told_from(rows))
    }

    /// The variable name of local `li`: `<base><number>`.
    fn local_name(&self, li: usize) -> String {
        format!("{}{}", PATH_LOCALS[li].0, self.number)
    }

    /// The local that defines the variable `name` in a fit.
    fn registered(&self, name: &str) -> Option<usize> {
        let li = (0..PATH_LOCALS.len()).find(|&li| self.local_name(li) == name)?;
        (self.enabled && self.locals[li].registers()).then_some(li)
    }

    /// Assemble this path's [`PathSpec`].
    fn to_pathspec(&self) -> PathSpec {
        let s02 = match &self.s02_override {
            Some(e) => parse_spec(e),
            None => Spec::Expr(format!(
                "amp*{}",
                self.locals[LOC_N].factor(&self.local_name(LOC_N))
            )),
        };
        let spec = |li: usize| self.locals[li].spec(&self.local_name(li));
        PathSpec {
            degen: parse_spec(&self.degen),
            s02,
            e0: parse_spec(&self.e0),
            ei: parse_spec(&self.ei),
            deltar: parse_spec(&self.deltar),
            sigma2: spec(LOC_SIG),
            third: spec(LOC_THIRD),
            fourth: spec(LOC_FOURTH),
        }
    }
}

/// `chi` resampled linearly from `k` onto the transform's grid `kstep·i`, up
/// to the last data k (larch `xftf_prep`).
fn on_transform_grid(trans: &Transform, k: &[f64], chi: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let kmax = k.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let n = ((1.01 + kmax / trans.kstep()) as usize).min(trans.k_grid().len());
    let grid = trans.k_grid()[..n].to_vec();
    let resampled = grid
        .iter()
        .map(|&q| feffit::feffdat::interp_linear(q, k, chi))
        .collect();
    (grid, resampled)
}

/// The sum of the χ of `dataset`'s paths at each of `k`, which need not lie on
/// the transform's grid.
fn model_chi_at(dataset: &mut DataSet, k: &[f64]) -> Result<Vec<f64>, FitError> {
    // The first point of a path's grid is taken as k = 0 and extrapolated from
    // the next two, so a `k` that starts later is given a point before it.
    let lead = usize::from(k.first().is_some_and(|&k| k >= dataset.transform().kstep()));
    let mut grid = vec![0.0; lead];
    grid.extend_from_slice(k);
    let mut chi = vec![0.0; k.len()];
    let grid = KGrid::Explicit(grid);
    for (path, p) in dataset.paths.iter_mut().enumerate() {
        p.calc_chi(&grid, dataset.interp)
            .map_err(|e| FitError::Path {
                dataset: 0,
                path,
                expr: None,
                reason: e.to_string(),
            })?;
        for (sum, c) in chi.iter_mut().zip(&p.chi[lead..]) {
            *sum += c;
        }
    }
    Ok(chi)
}

/// A spec field is a constant when it parses as a number, else an expression.
fn parse_spec(s: &str) -> Spec {
    let t = s.trim();
    match t.parse::<f64>() {
        Ok(v) => Spec::Const(v),
        Err(_) => Spec::Expr(t.to_owned()),
    }
}

/// The standard first-shell per-path locals: `N` fixed at 1 (so amplitude is
/// `amp·1`), a refined σ², and the cumulants present but off.
fn default_locals() -> PathLocals {
    PathLocals([
        PathLocal::set(1.0),
        PathLocal::guess(0.003),
        PathLocal::off(0.0),
        PathLocal::off(0.0),
    ])
}

/// Standard global-variable names offered by the "Add ▾" menu, so the common fit
/// parameters can be inserted by name (with a sensible starting value) instead of
/// remembered and typed. Each entry is `(name, default value, hint)`.
///
/// The first three are the shared variables the default path wiring references:
/// `amp`→s02 amplitude, `del_e0`→e0, `alpha`→Δr (`alpha*reff`). `temp`/`debye_temp`
/// are the inputs to the Debye-Waller `sigma2_debye`/`sigma2_eins` helpers, used
/// via a `%set` user function. (σ² and N are per-path locals on each path, not
/// globals — see [`PATH_LOCALS`].)
const STANDARD_VARS: [(&str, f64, &str); 5] = [
    ("amp", 0.9, "S₀² amplitude — shared across paths"),
    (
        "del_e0",
        0.0,
        "ΔE₀ energy-origin shift — shared across paths",
    ),
    ("alpha", 0.0, "lattice expansion — shared (Δr = alpha·reff)"),
    (
        "temp",
        300.0,
        "temperature (K) for the sigma2_debye/eins helpers",
    ),
    (
        "debye_temp",
        300.0,
        "Debye temperature θ_D (K) for sigma2_debye",
    ),
];

/// What the tab made of a `feffit.inp` beside taking it over.
#[derive(Debug, Default)]
pub struct Applied {
    /// The `guess` variables whose expression has no value: they start at 0.
    pub unresolved: Vec<String>,
    /// The settings the file does not give, each with the tab's value, which
    /// stays: what FEFFIT takes for them is not known here.
    pub kept: Vec<String>,
}

/// Parse the "user defined functions" box: each `%set NAME = EXPR` line yields a
/// `(name, expr)` pair (blank lines, `%`-comments and a trailing `!`/`#`
/// comment are ignored), the way the original XAFSView's UDF block defines
/// extra named fit constants/constraints.
fn parse_user_funcs(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        // Only `%set` definitions; other `%`-lines are comments/directives.
        let Some(rest) = set_directive_body(line.trim()).map(before_comment) else {
            continue;
        };
        let Some((name, expr)) = rest.split_once('=') else {
            continue;
        };
        let (name, expr) = (name.trim(), expr.trim());
        let valid_name = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
        if valid_name && !expr.is_empty() {
            out.push((name.to_owned(), expr.to_owned()));
        }
    }
    out
}

/// The text after a case-insensitive `%set` keyword followed by whitespace, or
/// `None` for any other line (`%setx`, comments, non-ASCII text).
fn set_directive_body(line: &str) -> Option<&str> {
    let rest = line.get(4..)?;
    (line.get(..4)?.eq_ignore_ascii_case("%set") && rest.starts_with(char::is_whitespace))
        .then_some(rest)
}

/// `s` up to its first `!` or `#`, the UWXAFS end-of-line comment markers.
fn before_comment(s: &str) -> &str {
    s.split(['!', '#']).next().unwrap_or(s)
}

/// One global/local variable from a `feffit.inp`: `guess`/`set NAME = VALUE`.
#[derive(Debug, Clone, PartialEq)]
pub struct InpVar {
    pub name: String,
    /// `true` for `guess` (a free variable), `false` for `set` (fixed).
    pub guess: bool,
    /// The right-hand side as written: a number or an expression.
    pub value: String,
}

/// One path entry from a `feffit.inp`: the `feffNNNN.dat` file (as written, with
/// Windows separators) and any per-parameter expression overrides.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InpPath {
    pub number: PathNumber,
    pub file: Option<String>,
    pub degen: Option<String>,
    pub s02: Option<String>,
    pub e0: Option<String>,
    pub ei: Option<String>,
    pub deltar: Option<String>,
    pub sigma2: Option<String>,
    pub third: Option<String>,
    pub fourth: Option<String>,
}

/// What is to be told of a setting that was read, if anything, or why it was
/// not.
type Read = Result<Option<String>, String>;

/// What a word of a `feffit.inp` says.
enum Word {
    /// A variable: its name and its value follow.
    Variable { guess: bool },
    /// The number of a path and its file follow.
    File,
    /// The number of a path and its value of this one of
    /// [`feffit::PATH_PNAMES`] follow.
    Param(&'static str, fn(&mut InpPath) -> &mut Option<String>),
    /// A number follows, for the tab's field with these limits.
    Number(Limit<f64>, fn(&mut FeffitInp) -> &mut Option<f64>),
    /// A value follows.
    Setting(fn(&mut FeffitInp, &str) -> Read),
    /// Yes, where no yes or no follows; what is to be told of it, if anything.
    Flag(fn(&mut FeffitInp, bool) -> Option<String>),
    /// The name of a file follows, blanks and all, which the tab does not use.
    Name,
    /// A value follows that no fit depends on.
    Idle,
    /// Text to the end of the line.
    Text,
    /// Nothing after it is read.
    End,
    /// The tab cannot hold the model of a file with it, and why.
    Refused(&'static str),
}

/// The words of a `feffit.inp`, those of one meaning together: what Demeter's
/// `Fit/Feffit.pm` takes from FEFFIT's `fitinp.f`, with `degen` and `iwindo`,
/// which XAFSView writes.
const WORDS: &[(&str, Word)] = &[
    ("guess", Word::Variable { guess: true }),
    ("set", Word::Variable { guess: false }),
    ("path file feff", Word::File),
    ("degen", Word::Param("degen", |p| &mut p.degen)),
    ("s02 so2 amp", Word::Param("s02", |p| &mut p.s02)),
    ("e0 esh ee e0s", Word::Param("e0", |p| &mut p.e0)),
    ("ei", Word::Param("ei", |p| &mut p.ei)),
    ("delr deltar", Word::Param("deltar", |p| &mut p.deltar)),
    ("sigma2 ss2", Word::Param("sigma2", |p| &mut p.sigma2)),
    ("third 3rd cubic", Word::Param("third", |p| &mut p.third)),
    (
        "fourth 4th quartic",
        Word::Param("fourth", |p| &mut p.fourth),
    ),
    ("kmin qmin", Word::Number(KMIN, |i| &mut i.kmin)),
    ("kmax qmax", Word::Number(KMAX, |i| &mut i.kmax)),
    ("dk dk1 dk2 dq dq1 dq2", Word::Number(DK, |i| &mut i.dk)),
    ("rmin", Word::Number(RMIN, |i| &mut i.rmin)),
    ("rmax", Word::Number(RMAX, |i| &mut i.rmax)),
    ("dr dr1 dr2", Word::Number(DR, |i| &mut i.dr)),
    (
        "kweight kw qweight qw",
        Word::Setting(FeffitInp::set_kweight),
    ),
    ("iwindo", Word::Setting(FeffitInp::set_iwindo)),
    ("fit_space", Word::Setting(FeffitInp::set_fit_space)),
    ("kspfit", Word::Flag(|i, on| i.fit_in(FitSpace::K, on))),
    ("rspfit", Word::Flag(|i, on| i.fit_in(FitSpace::R, on))),
    ("qspfit", Word::Flag(|i, on| i.fit_in(FitSpace::Q, on))),
    ("nofit", Word::Flag(|i, on| put(&mut i.nofit, on))),
    ("nodegen", Word::Flag(|i, on| put(&mut i.nodegen, on))),
    ("bkg", Word::Flag(|_, on| FeffitInp::refine_background(on))),
    ("data out output bkgfile", Word::Name),
    (
        "form format formin formout rspout kspout qspout",
        Word::Idle,
    ),
    ("allout prmout pcout kfull fullk nerstp mftwrt", Word::Idle),
    ("mftfit mdocxx comment asccmt all noout norun", Word::Idle),
    ("cormin rlast", Word::Idle),
    ("title id", Word::Text),
    ("end quit", Word::End),
    ("next", Word::Refused("the tab holds one data set")),
    ("include", Word::Refused("a file it includes is not read")),
    ("local", Word::Refused("the tab has no local variables")),
];

fn word_of(name: &str) -> Option<&'static Word> {
    let is = |(words, _): &&(&str, _)| words.split(' ').any(|w| w.eq_ignore_ascii_case(name));
    WORDS.iter().find(is).map(|(_, word)| word)
}

fn number<T: std::str::FromStr>(text: &str) -> Result<T, String> {
    let none = |_| format!("is not read, as \"{}\" is no number", one_line(text));
    text.parse().map_err(none)
}

/// [`number`] for a field of the tab with these limits.
fn number_in(range: &RangeInclusive<f64>, text: &str) -> Result<f64, String> {
    let value = number(text)?;
    if range.contains(&value) {
        return Ok(value);
    }
    let (value, lo, hi) = (one_line(text), range.start(), range.end());
    Err(format!("is not read, as {value} is outside {lo}..={hi}"))
}

/// The number `text` is, where it is one a variable can start from.
fn value_of(text: &str) -> Option<f64> {
    text.parse().ok().filter(|v: &f64| v.is_finite())
}

/// The setting a file gives, else the one held, told in `kept`.
fn or_kept<T: Copy, S: std::fmt::Display>(
    kept: &mut Vec<String>,
    name: &str,
    given: Option<T>,
    held: T,
    shown: impl Fn(T) -> S,
) -> T {
    given.unwrap_or_else(|| {
        kept.push(format!("{name} = {}", shown(held)));
        held
    })
}

/// Puts `value` in the one place the tab has for it; what is to be told of it,
/// if anything.
fn put<T: PartialEq + std::fmt::Display>(place: &mut Option<T>, value: T) -> Option<String> {
    let before = place.as_ref().filter(|before| **before != value);
    let told = before.map(|before| format!("= {value} takes the place of {before}"));
    *place = Some(value);
    told
}

/// The first word of `line`, whether a `=` is after it, and the text that
/// follows: blanks, `=` and `,` stand between words.
fn next_word(line: &str) -> (&str, bool, &str) {
    split_word(line, |c| c.is_whitespace() || c == '=' || c == ',')
}

/// [`next_word`] where one of the [`WORDS`] may stand: after one of them a `:`
/// is as good as a `=`. Any other keeps it, as `C:\Data` does.
fn next_key(line: &str) -> (&str, bool, &str) {
    let apart = |c: char| c.is_whitespace() || matches!(c, '=' | ',' | ':');
    let key = split_word(line, apart);
    if word_of(key.0).is_some() {
        key
    } else {
        next_word(line)
    }
}

fn split_word(line: &str, apart: impl Fn(char) -> bool) -> (&str, bool, &str) {
    let (word, rest) = line.split_at(line.find(&apart).unwrap_or(line.len()));
    let next = rest.trim_start_matches(apart);
    (
        word,
        rest[..rest.len() - next.len()].contains(['=', ':']),
        next,
    )
}

fn in_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.'
}

/// Whether `text` can be the value of a path's parameter, and is not more
/// settings: a word of an expression has an operator or a bracket before the
/// next one, the name of a setting has its value.
fn can_be_value(text: &str) -> bool {
    let (word, equals, rest) = next_word(text);
    let says_yes = || matches!(word_of(word), Some(Word::Flag(_) | Word::Idle));
    let setting =
        word.chars().all(in_name) && (rest.starts_with(in_name) || rest.is_empty() && says_yes());
    !(equals || setting)
}

/// The one of `defined` that is `name` to FEFFIT, which does not tell `Amp` from
/// `amp`.
fn defined_as<'a>(name: &str, defined: &'a [String]) -> Option<&'a String> {
    let name = name.to_lowercase();
    defined.iter().find(|d| d.to_lowercase() == name)
}

/// `expr` with its names spelled as `defined` spells them, and those it does
/// not have in lower case, as the names of the tab's own symbols are. What
/// FEFFIT calls `debye` and `eins`, larch, and so the tab, calls `sigma2_debye`
/// and `sigma2_eins`. Its blanks become one each.
fn respell(expr: &str, defined: &[String]) -> String {
    let expr = expr.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    let mut rest = expr.as_str();
    while let Some(c) = rest.chars().next() {
        let end = rest.find(|c| !in_name(c)).unwrap_or(rest.len());
        let (name, after) = rest.split_at(end.max(c.len_utf8()));
        if c.is_ascii_digit() || c == '.' {
            out.push_str(name);
        } else if let Some(d) = defined_as(name, defined) {
            out.push_str(d);
        } else {
            let name = name.to_lowercase();
            let called = after.trim_start().starts_with('(');
            if called && matches!(name.as_str(), "debye" | "eins") {
                out.push_str("sigma2_");
            }
            out.push_str(&name);
        }
        rest = after;
    }
    out
}

/// The `%set` line `line` with its definition in the spelling of [`respell`].
fn respell_function(line: &str, defined: &[String]) -> String {
    let Some(body) = set_directive_body(line).filter(|_| !parse_user_funcs(line).is_empty()) else {
        return line.to_owned();
    };
    let definition = before_comment(body).trim();
    line.replacen(definition, &respell(definition, defined), 1)
}

/// What a line of a `feffit.inp` gives a value to.
#[derive(Debug, Clone, PartialEq)]
enum Given {
    /// The variable of a `guess` or `set` line.
    Variable(String),
    /// The user function of a `%set` line.
    Function(String),
    /// This one of [`feffit::PATH_PNAMES`], of a path.
    Param(PathNumber, &'static str),
}

/// A parsed UWXAFS `feffit.inp` (the subset XAFSView writes): FT-window
/// parameters, the fit/no-fit flag, user functions, variables, and path
/// entries. `None` is what no line says.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FeffitInp {
    pub kmin: Option<f64>,
    pub kmax: Option<f64>,
    pub dk: Option<f64>,
    pub rmin: Option<f64>,
    pub rmax: Option<f64>,
    pub dr: Option<f64>,
    pub kweight: Option<i32>,
    pub iwindo: Option<i32>,
    pub nofit: Option<bool>,
    fitspace: Option<FitSpace>,
    /// `N` is 1 for every path without a `degen` line.
    nodegen: Option<bool>,
    pub user_funcs: String,
    pub vars: Vec<InpVar>,
    pub paths: Vec<InpPath>,
    /// The lines of all these, as the file has them.
    lines: Vec<(Given, String)>,
    /// Why [`FeffitUi::apply_inp`] refuses it: the first line without which the
    /// tab would hold another model.
    pub refused: Option<String>,
    /// What the tab holds otherwise than the file, a sentence for each line.
    pub told: Vec<String>,
}

fn of_line(line: &str, problem: &str) -> String {
    format!("The line \"{}\": {problem}.", one_line(line))
}

impl FeffitInp {
    fn tell(&mut self, line: &str, problem: &str) {
        self.told.push(of_line(line, problem));
    }

    /// The lines that define `name`, in the order a fit takes them.
    fn definitions(&self, name: &str) -> impl Iterator<Item = &str> {
        let of = move |given: Given| {
            let lines = self.lines.iter().filter(move |(g, _)| *g == given);
            lines.map(|(_, line)| line.as_str())
        };
        of(Given::Variable(name.to_owned())).chain(of(Given::Function(name.to_owned())))
    }

    /// The line that gives `path` its `param`: its own, else path 0's.
    fn param_line(&self, path: PathNumber, param: &'static str) -> Option<&str> {
        [path, PathNumber::default()].into_iter().find_map(|path| {
            let given = Given::Param(path, param);
            let line = self.lines.iter().rev().find(|(g, _)| *g == given);
            line.map(|(_, line)| line.as_str())
        })
    }

    fn fit_in(&mut self, space: FitSpace, on: bool) -> Option<String> {
        if on {
            self.fitspace = Some(space);
        }
        None
    }

    fn set_fit_space(&mut self, text: &str) -> Read {
        self.fitspace = Some(match text.to_ascii_lowercase().as_str() {
            "k" => FitSpace::K,
            "r" => FitSpace::R,
            "q" => FitSpace::Q,
            _ => return Err("is not read, as it is none of k, r and q".to_owned()),
        });
        Ok(None)
    }

    fn set_iwindo(&mut self, text: &str) -> Read {
        if number::<i32>(text)? != 1 {
            return Err("is not read, as the tab knows only 1, the Hanning window".to_owned());
        }
        self.iwindo = Some(1);
        Ok(None)
    }

    fn refine_background(on: bool) -> Option<String> {
        on.then(|| "is not read: the fit is without a refined background".to_owned())
    }

    fn set_kweight(&mut self, text: &str) -> Read {
        let (&lo, &hi) = (KWEIGHT.range.start(), KWEIGHT.range.end());
        let w = number_in(&(lo.into()..=hi.into()), text)?;
        let cut = (w.fract() != 0.0).then(|| format!("is read as {}, a whole number", w.trunc()));
        Ok(put(&mut self.kweight, w as i32).or(cut))
    }

    /// Reads a line of words that each have a value or say yes; what is to be
    /// told of it.
    fn read_settings(&mut self, line: &str) -> Vec<String> {
        let mut told = Vec::new();
        let mut in_name = false;
        let mut rest = line;
        while !rest.is_empty() {
            let (name, equals, after) = next_key(rest);
            let (value, _, beyond) = next_word(after);
            let word = word_of(name);
            in_name &= !equals;
            let has_value = equals || word_of(next_key(after).0).is_none();
            rest = if has_value { beyond } else { after };
            let read = match word {
                Some(Word::Number(limit, place)) => {
                    number_in(&limit.range, value).map(|n| put(place(self), n))
                }
                Some(Word::Setting(set)) => set(self, value),
                Some(Word::Flag(set)) => match value.to_ascii_lowercase().as_str() {
                    "true" | "t" | "yes" | "y" | "1" => Ok(set(self, true)),
                    "false" | "f" | "no" | "n" | "0" => Ok(set(self, false)),
                    _ if equals => Err("is not read, as it is neither yes nor no".to_owned()),
                    _ => {
                        rest = after;
                        Ok(set(self, true))
                    }
                },
                Some(Word::Name) => {
                    in_name = true;
                    continue;
                }
                Some(Word::Text | Word::End) if !in_name => break,
                Some(Word::Idle) => continue,
                _ if in_name => continue,
                _ => Err("is not read".to_owned()),
            };
            if in_name && read.is_err() && value.parse::<f64>().is_err() {
                rest = after;
                continue;
            }
            let goes_on = !rest.is_empty() && word_of(next_key(rest).0).is_none();
            if in_name && goes_on && read.is_ok() {
                let what = "is taken as a setting, not as part of a file's name";
                told.push(format!("{name} {what}"));
            }
            in_name = false;
            if let Ok(Some(problem)) | Err(problem) = read {
                told.push(format!("{name} {problem}"));
            }
        }
        told
    }
}

/// Parse a UWXAFS `feffit.inp` into a [`FeffitInp`]. A line whose first
/// non-blank character is `%` or `*` is disabled (commented out) — except the
/// `%set` user-function directive — and a trailing `%`, `!` or `#` comment is
/// stripped from active lines. The first of the [`WORDS`] on a line says what
/// the line gives. Path 0 is none: its parameters are those of every path
/// without one of its own.
pub fn parse_feffit_inp(text: &str) -> FeffitInp {
    use std::collections::BTreeMap;

    let mut inp = FeffitInp::default();
    let mut paths: BTreeMap<PathNumber, InpPath> = BTreeMap::new();
    let every = PathNumber::default();
    // Each with whether it is in no file but a feffit.inp.
    let mut refused: Vec<(bool, String)> = Vec::new();
    let mut after_end = None;

    for raw in text.lines() {
        let line = raw.trim();
        let active = before_comment(line.split('%').next().unwrap_or(line)).trim();
        // `%set NAME = EXPR` is an active user-function directive.
        let directive = set_directive_body(line).is_some();
        if line.starts_with('*') || active.is_empty() && !directive {
            continue;
        }
        if let Some(lines) = &mut after_end {
            *lines += 1;
            continue;
        }
        if directive {
            inp.user_funcs.push_str(line);
            inp.user_funcs.push('\n');
            match parse_user_funcs(line).pop() {
                Some((name, _)) => inp.lines.push((Given::Function(name), line.to_owned())),
                None => inp.tell(line, "it defines nothing"),
            }
            continue;
        }
        // Whatever follows the letters, as Demeter reads it.
        if (active.get(..5)).is_some_and(|word| word.eq_ignore_ascii_case("title")) {
            continue;
        }
        let (word, equals, rest) = next_key(active);
        let (name, _, value) = next_word(rest);
        let mut refuse = |certain, problem: &str| {
            let line = one_line(active);
            refused.push((
                certain,
                format!("{problem}, and it has the line \"{line}\""),
            ));
        };
        match (word_of(word), PathNumber::parse(name)) {
            (Some(&Word::Variable { guess }), _) if !value.is_empty() => {
                let given = Given::Variable(name.to_owned());
                inp.lines.push((given, active.to_owned()));
                inp.vars.push(InpVar {
                    name: name.to_owned(),
                    guess,
                    value: value.to_owned(),
                });
            }
            (Some(Word::Refused(problem)), _) => refuse(true, problem),
            // XAFSView writes one before the variables and paths.
            (Some(Word::End), _) if !(inp.vars.is_empty() && paths.is_empty()) => {
                after_end = Some(0);
            }
            (Some(Word::File), Some(Ok(number))) if number == every => {
                refuse(true, "path 0 stands for every path");
            }
            (Some(Word::Param(..)), Some(Ok(_))) if value.is_empty() => {
                inp.tell(active, &format!("{word} has no value"));
            }
            (Some(of @ (Word::File | Word::Param(..))), Some(Ok(number))) => {
                let path = paths.entry(number).or_default();
                let place = match of {
                    Word::Param(name, param) => {
                        let given = Given::Param(number, name);
                        inp.lines.push((given, active.to_owned()));
                        param(path)
                    }
                    _ => &mut path.file,
                };
                if !value.is_empty()
                    && let Some(problem) = put(place, value.to_owned())
                {
                    inp.tell(active, &format!("{word} {problem}"));
                }
            }
            (Some(Word::File | Word::Param(..)), Some(Err(problem))) => refuse(true, &problem),
            (Some(Word::File | Word::Param(..)), None) => {
                refuse(false, "a path is numbered by a whole number");
            }
            (None, Some(_)) if !equals && !value.is_empty() && can_be_value(value) => {
                refuse(false, &format!("a path has no \"{}\"", one_line(word)));
            }
            _ => {
                let told = inp.read_settings(active);
                if !told.is_empty() {
                    inp.tell(active, &told.join("; "));
                }
            }
        }
    }
    if let Some(lines @ 1..) = after_end {
        (inp.told).push(format!("{lines} line(s) after \"end\" not read."));
    }
    let other_file = inp.vars.is_empty() && paths.is_empty();
    let mut refused = refused.into_iter();
    inp.refused = refused
        .find(|(certain, _)| *certain || !other_file)
        .map(|r| r.1);

    let mut every = paths.remove(&every).unwrap_or_default();
    if inp.nodegen == Some(true) {
        every.degen.get_or_insert("1".to_owned());
    }
    let mut defined: Vec<String> = Vec::new();
    let functions = parse_user_funcs(&inp.user_funcs).into_iter().map(|f| f.0);
    for name in inp.vars.iter().map(|v| v.name.clone()).chain(functions) {
        if defined_as(&name, &defined).is_none() {
            defined.push(name);
        }
    }
    let spell = |name: &mut String| {
        if let Some(d) = defined_as(name, &defined) {
            name.clone_from(d);
        }
    };
    for var in &mut inp.vars {
        spell(&mut var.name);
        var.value = respell(&var.value, &defined);
    }
    for (given, _) in &mut inp.lines {
        if let Given::Variable(name) | Given::Function(name) = given {
            spell(name);
        }
    }
    let functions = inp.user_funcs.lines();
    inp.user_funcs = functions
        .map(|line| respell_function(line, &defined) + "\n")
        .collect();
    for (number, mut path) in paths {
        path.number = number;
        for (_, word) in WORDS {
            if let Word::Param(_, param) = word {
                let value = param(&mut path)
                    .take()
                    .or_else(|| param(&mut every).clone());
                *param(&mut path) = value.map(|v| respell(&v, &defined));
            }
        }
        inp.paths.push(path);
    }
    inp
}

/// Fit-transform (k/R window) settings for the FEFFIT fit. Public (with its
/// fields) so the MCP `set_params` handler can patch it through
/// [`FeffitUi::ft_mut`] exactly as the Transform box edits it.
#[derive(Clone)]
pub struct FtSettings {
    pub kmin: f64,
    pub kmax: f64,
    pub kweight: i32,
    pub dk: f64,
    pub kwindow: Window,
    pub rmin: f64,
    pub rmax: f64,
    pub dr: f64,
    pub rwindow: Window,
    pub fitspace: FitSpace,
}

/// A project file can give NaN for a range.
impl PartialEq for FtSettings {
    fn eq(&self, other: &Self) -> bool {
        let parts = |s: &Self| {
            let Self {
                kmin,
                kmax,
                kweight,
                dk,
                kwindow,
                rmin,
                rmax,
                dr,
                rwindow,
                fitspace,
            } = *s;
            (
                [kmin, kmax, dk, rmin, rmax, dr],
                (kweight, kwindow, rwindow, fitspace),
            )
        };
        let ((ranges, rest), (other_ranges, other_rest)) = (parts(self), parts(other));
        same_values(&ranges, &other_ranges) && rest == other_rest
    }
}

impl Default for FtSettings {
    fn default() -> Self {
        Self {
            kmin: 3.0,
            kmax: 14.0,
            kweight: 2,
            dk: 1.0,
            kwindow: Window::Hanning,
            rmin: 1.4,
            rmax: 3.0,
            dr: 0.0,
            rwindow: Window::Hanning,
            fitspace: FitSpace::R,
        }
    }
}

impl FtSettings {
    /// Build the [`Transform`] for the fit. `nfft`/`kstep` use larch's defaults;
    /// `rbkg = 0` so the R-window starts at `rmin` (the fit lower bound).
    fn to_transform(&self) -> Result<Transform, String> {
        Transform::new(
            self.kmin,
            self.kmax,
            vec![self.kweight],
            self.dk,
            None,
            self.kwindow,
            2048,
            0.05,
            self.rmin,
            self.rmax,
            self.dr,
            None,
            self.rwindow,
            0.0,
            self.fitspace,
        )
        .map_err(|e| e.to_string())
    }
}

/// Which space and part of `chi` to draw for data vs model.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlotSpace {
    /// `kʷ·χ(k)`.
    K,
    /// `χ(R)` (R-space).
    R,
    /// `χ(q)` (back-transformed k-space).
    Q,
    /// `kʷ·χ(k)` and `χ(q)` overlaid (both vs Å⁻¹) — the original's "K+Q".
    KQ,
}

impl PlotSpace {
    /// The item of Plot Data a fit of this space is sent as. Those of R and q
    /// are magnitudes, as in their files; K+Q goes as its k half.
    pub fn fit_item(self) -> GraphItem {
        match self {
            PlotSpace::K | PlotSpace::KQ => GraphItem::FitK,
            PlotSpace::R => GraphItem::FitR,
            PlotSpace::Q => GraphItem::FitQ,
        }
    }
}

/// For R/Q space, which component to draw.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PlotPart {
    Mag,
    Re,
    Im,
    Pha,
}

/// The original "Fit" dropdown (manual §1.2.2): what the Run button does — the
/// UWXAFS feffit `fit / no fit / only FT` modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitMode {
    /// Forward-evaluate the model at the current guess values and overlay it on
    /// the data — no least-squares optimisation, no statistics.
    NoFit,
    /// Fourier-transform the data only (no paths, no model). The default, matching
    /// the original XAFSView (its "Fit" dropdown opens on "Only FT").
    OnlyFt,
    /// Run the least-squares fit, then overlay the best-fit model.
    Fit,
}

impl FitMode {
    /// All modes in the dropdown's display order (the default, "Only FT", first).
    pub const ALL: [FitMode; 3] = [FitMode::OnlyFt, FitMode::NoFit, FitMode::Fit];

    /// Dropdown label (matches the original's "Fit" ring text).
    pub fn label(self) -> &'static str {
        match self {
            FitMode::NoFit => "No fit",
            FitMode::OnlyFt => "Only FT",
            FitMode::Fit => "Fit",
        }
    }
}

/// One of the original's "View …" result reports (the buttons under "Feffit out
/// data"), shown in a pop-up text window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportKind {
    /// Pairwise correlations between the free variables.
    Correlations,
    /// The free (varied) variables: value ± stderr.
    FitValues,
    /// The fixed global variables: name = value.
    FixValues,
    /// The full fit report (statistics, variables, path parameters).
    FeffitSumm,
    /// The path parameters, grouped by path.
    PathSumm,
    /// The fit statistics block on its own.
    ResultsSumm,
}

impl ReportKind {
    /// The pop-up window title.
    pub fn title(self) -> &'static str {
        match self {
            ReportKind::Correlations => "Correlations",
            ReportKind::FitValues => "Fit values",
            ReportKind::FixValues => "Fix values",
            ReportKind::FeffitSumm => "Feffit summary",
            ReportKind::PathSumm => "Path summary",
            ReportKind::ResultsSumm => "Results summary",
        }
    }
}

/// What the text pop-up of the action rows shows.
enum TextView {
    /// The last run's log, as it is now.
    Log,
    /// A loaded result file.
    File { name: String, text: String },
}

/// Data and model arrays from the last fit, ready to plot in any space.
#[derive(Clone)]
pub struct FeffitPlot {
    pub data_k: Vec<f64>,
    pub data_chi: Vec<f64>,
    pub model_chi: Vec<f64>,
    pub data: XafsOutput,
    pub model: XafsOutput,
    /// The k-weight of the transforms, also for the `kʷ·χ(k)` plot.
    pub kweight: i32,
    /// Whether `model`/`model_chi` are meaningful. `false` in "Only FT" mode
    /// (data transformed alone) so consumers skip the model curve and `.fit`
    /// output files.
    pub has_model: bool,
    /// The [`crate::chi_io::provenance_reduction`] of its `.dat`/`.fit` files:
    /// the group as it was fitted, whatever became of it since.
    pub reduction: String,
}

/// The contents of a fit's files ([`crate::outputs::FEFFIT`]), or why it is not
/// written.
pub type OutputFiles = Result<[Option<String>; 6], String>;

impl FeffitPlot {
    /// Whether `g`'s χ(k) is still the one fitted.
    pub fn is_of(&self, g: &XasGroup) -> bool {
        let same = |now: &Option<Vec<f64>>, fitted: &[f64]| {
            now.as_ref().is_some_and(|now| same_values(now, fitted))
        };
        same(&g.k, &self.data_k) && same(&g.chi, &self.data_chi)
    }

    /// `g`'s label for these curves, marked once its χ(k) is another.
    pub fn legend(&self, g: &XasGroup) -> String {
        if self.is_of(g) {
            g.label.clone()
        } else {
            format!("{} (stale)", g.label)
        }
    }

    /// Build the `(x, data_y, model_y, x-label, y-label)` series for a given
    /// plot space and part. For k-space the part is ignored (`kʷ·χ(k)`); for
    /// R/Q the part selects magnitude / real / imag / phase. `KQ` falls back to
    /// the k-space series — the combined view is drawn via [`kq_series`](Self::kq_series).
    pub fn series(
        &self,
        space: PlotSpace,
        part: PlotPart,
    ) -> (Vec<f64>, Vec<f64>, Vec<f64>, &'static str, &'static str) {
        match space {
            PlotSpace::K | PlotSpace::KQ => {
                let kw = self.kweight;
                let weight = |k: &[f64], chi: &[f64]| -> Vec<f64> {
                    k.iter().zip(chi).map(|(&k, &c)| c * k.powi(kw)).collect()
                };
                let (xl, yl) = space_labels(PlotSpace::K, part);
                (
                    self.data_k.clone(),
                    weight(&self.data_k, &self.data_chi),
                    weight(&self.data_k, &self.model_chi),
                    xl,
                    yl,
                )
            }
            PlotSpace::R => {
                let (dy, my) = pick_part(part, &self.data, &self.model, true);
                let (xl, yl) = space_labels(PlotSpace::R, part);
                (self.data.r.clone(), dy, my, xl, yl)
            }
            PlotSpace::Q => {
                let (dy, my) = pick_part(part, &self.data, &self.model, false);
                let (xl, yl) = space_labels(PlotSpace::Q, part);
                (self.data.q.clone(), dy, my, xl, yl)
            }
        }
    }

    /// The "K+Q" combined view: the `kʷ·χ(k)` series and the `χ(q)` series (the
    /// chosen `part`), both on the Å⁻¹ axis. Returns
    /// `((k_x, k_data, k_model), (q_x, q_data, q_model))`.
    #[allow(clippy::type_complexity)]
    pub fn kq_series(
        &self,
        part: PlotPart,
    ) -> (
        (Vec<f64>, Vec<f64>, Vec<f64>),
        (Vec<f64>, Vec<f64>, Vec<f64>),
    ) {
        let (kx, kd, km, _, _) = self.series(PlotSpace::K, part);
        let (qx, qd, qm, _, _) = self.series(PlotSpace::Q, part);
        ((kx, kd, km), (qx, qd, qm))
    }

    /// The transforms the original's Plot Data reads, as
    /// [`crate::outputs::FEFFIT`] orders them, each under the provenance header
    /// of `g`, the group fitted. The three k/r/q-space data files are always
    /// produced; the three model files only when a model was fit (`has_model`)
    /// — "Only FT" has no model, so it persists data alone. A transform without
    /// a number is an error that names it.
    pub fn output_files(&self, g: &XasGroup) -> OutputFiles {
        use crate::chi_io::{chik_string, complex5_string};
        // R-space files name their axis `r`; q-space files name it `k` (the q
        // transform lives on a k-grid) — matching the reference UWXAFS files.
        let header = &(crate::chi_io::provenance_identity(g) + &self.reduction);
        let files = |chi: &[f64], t: &XafsOutput| {
            Ok::<_, String>([
                Some(chik_string(header, &self.data_k, chi)?),
                Some(complex5_string(
                    header,
                    "r",
                    &t.r,
                    &t.chir_mag,
                    &t.chir_re,
                    &t.chir_im,
                )?),
                Some(complex5_string(
                    header,
                    "k",
                    &t.q,
                    &t.chiq_mag,
                    &t.chiq_re,
                    &t.chiq_im,
                )?),
            ])
        };
        let of = |which: &str, e: String| format!("the {which}'s {e}");
        let [k_dat, r_dat, q_dat] = files(&self.data_chi, &self.data).map_err(|e| of("data", e))?;
        let [k_fit, r_fit, q_fit] = if self.has_model {
            files(&self.model_chi, &self.model).map_err(|e| of("model", e))?
        } else {
            [None, None, None]
        };
        Ok([k_dat, r_dat, q_dat, k_fit, r_fit, q_fit])
    }
}

/// The fits of the last Feffit tab "Run", each tied to its group by the stamp
/// it was fitted under: labels can repeat, and places change.
#[derive(Default)]
pub struct TabRunFits {
    /// The group whose fit [`FeffitUi`] holds in detail.
    pub focused: Option<Stamp>,
    /// Every other fitted group: `(stamp, plot)`.
    pub others: Vec<(Stamp, FeffitPlot)>,
}

impl TabRunFits {
    /// Where the focused fit's group is now.
    pub fn focused_place(&self, groups: &Groups) -> Option<usize> {
        groups.place(self.focused?)
    }

    /// Forgets the fits of groups that were removed; whether the focused one's
    /// is among them.
    pub fn drop_removed(&mut self, groups: &Groups) -> bool {
        let removed = |of: &Stamp| groups.place(*of).is_none();
        self.others.retain(|(of, _)| !removed(of));
        self.focused.take_if(|of| removed(of)).is_some()
    }

    /// The other fits whose groups are loaded, as `(group index, group, plot)`.
    pub fn placed<'a>(
        &'a self,
        groups: &'a Groups,
    ) -> impl Iterator<Item = (usize, &'a XasGroup, &'a FeffitPlot)> {
        self.others.iter().filter_map(|(of, p)| {
            let i = groups.place(*of)?;
            Some((i, &groups[i], p))
        })
    }
}

/// Pick the data/model component arrays (and a y-label) for the chosen part,
/// from R-space (`r_space = true`) or q-space outputs.
/// The `(x, y)` axis labels for a plot space/part — what [`FeffitPlot::series`]
/// attaches to its data, but computable without a fit, so the empty Feffit
/// plot can carry the fit-space axes instead of whatever the previous tab
/// left behind. Single owner of the (space, part) → label mapping.
pub(crate) fn space_labels(space: PlotSpace, part: PlotPart) -> (&'static str, &'static str) {
    // Name the space in the label: rotated vertically, a bare "|χ|" reads as a
    // single odd glyph, and the Autobk graph already says "|χ(R)|".
    let y_part = |r_space: bool| match (part, r_space) {
        (PlotPart::Mag, true) => "|χ(R)|",
        (PlotPart::Mag, false) => "|χ(q)|",
        (PlotPart::Re, true) => "Re χ(R)",
        (PlotPart::Re, false) => "Re χ(q)",
        (PlotPart::Im, true) => "Im χ(R)",
        (PlotPart::Im, false) => "Im χ(q)",
        (PlotPart::Pha, true) => "Phase χ(R)",
        (PlotPart::Pha, false) => "Phase χ(q)",
    };
    match space {
        PlotSpace::K => ("k (Å⁻¹)", "kʷ·χ(k)"),
        PlotSpace::KQ => ("k, q (Å⁻¹)", "kʷ·χ(k), χ(q)"),
        PlotSpace::R => ("R (Å)", y_part(true)),
        PlotSpace::Q => ("q (Å⁻¹)", y_part(false)),
    }
}

fn pick_part(
    part: PlotPart,
    data: &XafsOutput,
    model: &XafsOutput,
    r_space: bool,
) -> (Vec<f64>, Vec<f64>) {
    let (dmag, dre, dim, dpha) = if r_space {
        (&data.chir_mag, &data.chir_re, &data.chir_im, &data.chir_pha)
    } else {
        (&data.chiq_mag, &data.chiq_re, &data.chiq_im, &data.chiq_pha)
    };
    let (mmag, mre, mim, mpha) = if r_space {
        (
            &model.chir_mag,
            &model.chir_re,
            &model.chir_im,
            &model.chir_pha,
        )
    } else {
        (
            &model.chiq_mag,
            &model.chiq_re,
            &model.chiq_im,
            &model.chiq_pha,
        )
    };
    match part {
        PlotPart::Mag => (dmag.clone(), mmag.clone()),
        PlotPart::Re => (dre.clone(), mre.clone()),
        PlotPart::Im => (dim.clone(), mim.clone()),
        PlotPart::Pha => (dpha.clone(), mpha.clone()),
    }
}

/// One fitted path's data for the batch "Save Items": its number and file, its
/// `reff`, and the path parameters that were fitted (each as `value` +
/// propagated stderr).
pub struct SavedPath {
    /// [`PathRow::number`].
    pub number: usize,
    /// Its label, with the folder where another path fitted has the same.
    pub file: String,
    /// Half path length from the feff file.
    pub reff: f64,
    /// `(parameter name, value, stderr)` for each fitted path parameter, names
    /// drawn from [`feffit::PATH_PNAMES`].
    params: Vec<(String, f64, Option<f64>)>,
}

impl SavedPath {
    /// `(value, stderr)` of the named path parameter, if it was fitted.
    fn param(&self, name: &str) -> Option<(f64, Option<f64>)> {
        self.params
            .iter()
            .find(|(n, _, _)| n == name)
            .map(|(_, v, e)| (*v, *e))
    }

    /// `(value, stderr)` for a Save-Items key: a [`feffit::PATH_PNAMES`] parameter name,
    /// or `""` for the computed `reff + Δr` (Δr's value offset by the constant
    /// `reff`, carrying Δr's stderr). Missing parameters report `(0, 0)`, the
    /// original's `n = 0` filler for paths a fit does not use.
    pub fn item(&self, key: &str) -> (f64, Option<f64>) {
        if key.is_empty() {
            let (dv, de) = self.param("deltar").unwrap_or((0.0, Some(0.0)));
            (self.reff + dv, de)
        } else {
            self.param(key).unwrap_or((0.0, Some(0.0)))
        }
    }
}

/// Everything a run reads but the group: [`run`](Self::run) has nothing else to
/// read, so what is missing here cannot shape a fit. Not the plot selection
/// (changing the view does not invalidate a fit). Kept with the result, whose
/// staleness is *computed* by comparing it against the current inputs
/// ([`FeffitUi::result_is_stale`]), so no edit path can forget to flag it.
#[derive(Clone, PartialEq)]
pub(crate) struct FitInputs {
    ft: FtSettings,
    /// None for "Only FT", which transforms the data alone.
    model: Option<ModelInputs>,
}

#[derive(Clone, PartialEq)]
struct ModelInputs {
    paths: Vec<PathRow>,
    params: Vec<ParamRow>,
    user_funcs: String,
    /// Fitted to the data, or left at the guess values ("No fit").
    fit: bool,
}

/// A free variable of a run: its name and, for a per-path one, the data of its
/// path. The number in the name goes to the next path once its own is removed.
struct FreeVar {
    name: String,
    path: Option<FeffData>,
}

/// What [`FitInputs::run`] made.
#[derive(Clone)]
pub(crate) struct Ran {
    /// The one-line status.
    summary: String,
    pub plot: FeffitPlot,
    /// None when nothing was fitted.
    pub result: Option<FeffitResult>,
}

/// What the last run made, and of what.
#[derive(Clone)]
struct LastRun {
    inputs: FitInputs,
    ran: Ran,
}

impl ModelInputs {
    /// The paths of the fit, each in its place there.
    fn fitted(&self) -> Vec<&PathRow> {
        self.paths.iter().filter(|p| p.enabled).collect()
    }

    /// Why the fit was refused, a path told by its number and file. The data
    /// set is the group's own, the only one there is.
    fn refusal(&self, e: FitError) -> String {
        match e {
            FitError::Path { path, reason, .. } => {
                let rows = self.fitted();
                format!("{}: {reason}", rows[path].told(&rows))
            }
            FitError::DataSet { reason, .. } => reason,
            e => e.to_string(),
        }
    }

    /// Every fit variable, each name defined once. A second definition of a
    /// name is an error naming both, never a silent replace.
    fn fit_params(&self) -> Result<Parameters, String> {
        let (params, refused) = self.define();
        refused
            .into_iter()
            .next()
            .map_or(Ok(params), |(_, why)| Err(why))
    }

    /// The fit variables, and why each definition that is none was refused,
    /// with its name.
    fn define(&self) -> (Parameters, Vec<(String, String)>) {
        let mut params = Parameters::new();
        let mut refused = Vec::new();
        let mut owner: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        for (row, by) in self.definitions() {
            let defined = match owner.get(&row.name) {
                Some(prev) => Err(format!("`{}` is defined twice: {prev} and {by}.", row.name)),
                None => row.define(&mut params).map_err(|e| e.to_string()),
            };
            match defined {
                Ok(()) => _ = owner.insert(row.name, by),
                Err(why) => refused.push((row.name, why)),
            }
        }
        (params, refused)
    }

    /// The definitions of fit variables in the order a fit takes them, each
    /// with whose it is: the global rows, the user functions, and the per-path
    /// variables of the enabled paths.
    fn definitions(&self) -> Vec<(ParamRow, String)> {
        let global = self.params.iter().cloned();
        let global = global.map(|row| (row, "a global variable".to_owned()));
        // `%set name = expr` lines: fixed (numeric RHS) or expression parameters.
        // Order-independent — the dependency resolve happens at fit time.
        let functions = parse_user_funcs(&self.user_funcs).into_iter();
        let functions = functions.map(|(name, expr)| {
            let mut row = ParamRow::var(&name, 0.0);
            match expr.parse() {
                Ok(value) => (row.kind, row.value) = (ParamKind::Fixed, value),
                Err(_) => (row.kind, row.expr) = (ParamKind::Expr, expr),
            }
            (row, "a user function".to_owned())
        });
        let locals = self.fitted().into_iter().flat_map(|path| {
            let registered = path
                .locals
                .iter()
                .enumerate()
                .filter(|(_, l)| l.registers());
            registered.map(|(li, loc)| {
                let row = ParamRow {
                    name: path.local_name(li),
                    kind: loc.kind,
                    value: loc.value,
                    expr: String::new(),
                    bounds: loc.bounds,
                };
                (row, format!("path {}'s per-path parameter", path.number))
            })
        });
        global.chain(functions).chain(locals).collect()
    }

    /// The specs of the paths of [`data_set`](Self::data_set).
    fn specs(&self) -> Vec<PathSpec> {
        (self.fitted().into_iter())
            .map(PathRow::to_pathspec)
            .collect()
    }

    /// `chi` on the grid `k` with the paths of the fit.
    fn data_set(&self, k: Vec<f64>, chi: Vec<f64>, transform: Transform) -> DataSet {
        let paths = self.fitted().into_iter();
        let paths = paths.map(|row| FeffPath::clone(&row.feff.0)).collect();
        DataSet::new(k, chi, paths, transform)
    }

    fn free_var(&self, name: &str) -> FreeVar {
        let of = self.paths.iter().find(|p| p.registered(name).is_some());
        FreeVar {
            name: name.to_owned(),
            path: of.map(|p| p.feff.clone()),
        }
    }
}

impl FitInputs {
    /// The paths fitted, by their place in it ([`feffit::PathParam::path`]).
    fn paths(&self) -> Vec<&PathRow> {
        (self.model.as_ref()).map_or_else(Vec::new, ModelInputs::fitted)
    }

    /// What a fit of these gave for each of its paths, in their order there:
    /// what the batch's "Save Items" are of. Empty where nothing was fitted.
    pub fn saved_paths(&self, ran: &Ran) -> Vec<SavedPath> {
        let Some(res) = &ran.result else {
            return Vec::new();
        };
        let rows = self.paths();
        (rows.iter().enumerate())
            .map(|(pi, row)| SavedPath {
                number: row.number.get(),
                file: row.told_from(&rows),
                reff: row.file().reff,
                params: res
                    .path_params
                    .iter()
                    .filter(|pp| pp.path == pi)
                    .map(|pp| (pp.name.clone(), pp.value, pp.stderr))
                    .collect(),
            })
            .collect()
    }

    /// The group's own χ(k) against `dataset`'s paths at their current values,
    /// and the transforms of both.
    fn model_plot(
        &self,
        model: &ModelInputs,
        dataset: &mut DataSet,
        data_k: &[f64],
        data_chi: &[f64],
        rmax_out: f64,
        reduction: String,
    ) -> Result<FeffitPlot, String> {
        let grid = dataset.model_k().to_vec();
        let mut chi_at = |k: &[f64]| model_chi_at(dataset, k).map_err(|e| model.refusal(e));
        let (model_chi, on_grid) = (chi_at(data_k)?, chi_at(&grid)?);
        let transformed =
            |chi: &[f64]| xafsft(dataset.transform(), chi, rmax_out).map_err(|e| e.to_string());
        let (data, fitted) = (transformed(dataset.data_chi())?, transformed(&on_grid)?);
        Ok(FeffitPlot {
            data_k: data_k.to_vec(),
            data_chi: data_chi.to_vec(),
            model_chi,
            data,
            model: fitted,
            kweight: self.ft.kweight,
            has_model: true,
            reduction,
        })
    }

    /// Run the [`FitMode`] against `g`'s χ(k).
    ///
    /// - [`FitMode::OnlyFt`]: Fourier-transform the data alone (no paths needed).
    /// - [`FitMode::NoFit`]: forward-evaluate the model at the current guess
    ///   values and overlay it — no optimisation, no statistics.
    /// - [`FitMode::Fit`]: full least-squares fit, then overlay the best-fit model.
    pub fn run(&self, g: &XasGroup) -> Result<Ran, String> {
        let (Some(data_k), Some(data_chi)) = (&g.k, &g.chi) else {
            return Err("no chi(k) — run AUTOBK on this group first".to_owned());
        };
        if data_k.is_empty() || data_chi.len() != data_k.len() {
            return Err("Current group has no chi(k) — run AUTOBK first.".to_owned());
        }
        if !data_k.iter().all(|k| k.is_finite()) || data_k.windows(2).any(|w| w[1] < w[0]) {
            return Err("chi(k): k must be finite and ascending.".to_owned());
        }
        let rmax_out = self.ft.rmax + 2.0;
        let (ft, transform) = (&self.ft, self.ft.to_transform()?);
        let reduction = crate::chi_io::provenance_reduction(g, ft.kmin, ft.kmax, ft.kweight, ft.dk);
        // Every transform below reads χ as sampled on the transform's own grid.
        let (grid_k, grid_chi) = on_transform_grid(&transform, data_k, data_chi);

        // Only FT: transform the data on its own — no paths, no model, no fit.
        let Some(model) = &self.model else {
            let data = xafsft(&transform, &grid_chi, rmax_out).map_err(|e| e.to_string())?;
            let plot = FeffitPlot {
                data_k: data_k.to_vec(),
                data_chi: data_chi.to_vec(),
                model_chi: Vec::new(),
                // Unused when `has_model` is false; clone the data so every plot
                // array stays length-consistent without an empty-`XafsOutput`.
                model: data.clone(),
                data,
                kweight: self.ft.kweight,
                has_model: false,
                reduction,
            };
            return Ok(Ran {
                summary: "Only FT: transformed data χ(k) → χ(R)/χ(q).".to_owned(),
                plot,
                result: None,
            });
        };

        if model.fitted().is_empty() {
            return Err("No enabled Feff paths to fit.".to_owned());
        }

        let mut params = model.fit_params()?;
        let mut fds = vec![FitDataSet {
            dataset: model.data_set(grid_k, grid_chi, transform),
            specs: model.specs(),
            epsilon_k: None,
        }];

        // No fit: forward-evaluate the model at the guess values, no optimisation.
        if !model.fit {
            let evaluated = feffit_eval(&mut params, &mut fds).map_err(|e| model.refusal(e));
            let dataset = &mut fds[0].dataset;
            let plot = evaluated
                .and_then(|()| {
                    self.model_plot(model, dataset, data_k, data_chi, rmax_out, reduction)
                })
                .map_err(|why| format!("model eval failed: {why}"))?;
            return Ok(Ran {
                summary: "No fit: forward model at the current guess values.".to_owned(),
                plot,
                result: None,
            });
        }

        // Fit: full least-squares optimisation.
        let res = feffit(&mut params, &mut fds)
            .map_err(|e| format!("fit failed: {}", model.refusal(e)))?;
        let dataset = &mut fds[0].dataset;
        let plot = self.model_plot(model, dataset, data_k, data_chi, rmax_out, reduction)?;

        let mut summary = format!(
            "Fit: χ²ᵣ = {}, R = {}, n_idp = {:.1}, nvarys = {}, info = {}",
            statistic(res.chi2_reduced, 4),
            statistic(res.rfactor, 5),
            res.n_idp,
            res.nvarys,
            res.info
        );
        if let Some(why) = no_errors(&res) {
            summary.push_str(&format!("; {why}"));
        }
        Ok(Ran {
            summary,
            plot,
            result: Some(res),
        })
    }
}

/// FEFFIT tab state: the path list, the variables, the transform, the plot
/// selection, and the last fit result.
pub struct FeffitUi {
    paths: Vec<PathRow>,
    params: Vec<Numbered<ParamRow>>,
    ft: FtSettings,
    space: PlotSpace,
    part: PlotPart,
    /// Which path's parameter specs the path panel is showing (the original's
    /// "Path index" selector); clamped to the path list.
    selected_path: usize,
    /// The "user defined functions" box: extra `%set name = expr` definitions
    /// parsed into the fit's parameters before each run.
    user_funcs: String,
    /// The original's "Fit" dropdown: fit / no fit / only FT. Defaults to
    /// `OnlyFt` (transform the data without evaluating any model).
    fit_mode: FitMode,
    /// Which "View …" result report pop-up is open (transient UI state).
    report_view: Option<ReportKind>,
    /// What the ad-hoc text pop-up shows, while it is open.
    text_view: Option<TextView>,
    /// The `(variable, previous value)` pairs the last "Use fit as guess"
    /// overwrote, so "Undo" can put them back.
    param_undo: Option<Vec<(FreeVar, f64)>>,
    last_run: Option<LastRun>,
    /// When set, draw a draggable FT-window band on the graph so the current
    /// graph's range — kmin/kmax on the k / q / K+Q graphs, rmin/rmax on the R
    /// graph — can be set by dragging its edges. Off by default; the Autobk tab
    /// carries the same toggle. See [`range_window`](Self::range_window).
    pub show_range: bool,
}

impl Default for FeffitUi {
    fn default() -> Self {
        Self {
            paths: Vec::new(),
            // The shared global variables the seeded path wiring references:
            // S₀² amplitude, ΔE₀, and the lattice expansion. (σ² and N are
            // per-path locals on each path, not globals.)
            params: vec![
                Numbered::new(ParamRow::var("amp", 0.9)),
                Numbered::new(ParamRow::var("del_e0", 0.0)),
                Numbered::new(ParamRow::var("alpha", 0.0)),
            ],
            ft: FtSettings::default(),
            space: PlotSpace::R,
            part: PlotPart::Mag,
            selected_path: 0,
            user_funcs: String::new(),
            fit_mode: FitMode::OnlyFt,
            report_view: None,
            text_view: None,
            param_undo: None,
            last_run: None,
            show_range: false,
        }
    }
}

impl FeffitUi {
    /// A fresh copy of just the fit *configuration* — paths, variables, the
    /// transform, and the plot selection — with no result or computed plot. Used
    /// to seed each per-group batch fit from the Feffit tab as a template that
    /// can then be edited independently per group.
    pub fn config_clone(&self) -> FeffitUi {
        FeffitUi {
            paths: self.paths.clone(),
            params: self.param_values().into_iter().map(Numbered::new).collect(),
            ft: self.ft.clone(),
            space: self.space,
            part: self.part,
            selected_path: 0,
            user_funcs: self.user_funcs.clone(),
            fit_mode: self.fit_mode,
            report_view: None,
            text_view: None,
            param_undo: None,
            last_run: None,
            show_range: false,
        }
    }

    /// Adopt a background run's outcome into this editor: the fitted clone's
    /// result, plot, and freshness snapshot. The fit ran on a [`config_clone`]
    /// so the user could keep editing meanwhile; the snapshot came from the
    /// clone's inputs, so [`result_is_stale`] stays correct — edits made while
    /// the fit ran show the stale badge, unedited state does not.
    ///
    /// [`config_clone`]: Self::config_clone
    /// [`result_is_stale`]: Self::result_is_stale
    pub fn adopt_run(&mut self, fitted: FeffitUi) {
        self.last_run = fitted.last_run;
    }

    /// What a run started now would read.
    pub(crate) fn fit_inputs(&self) -> FitInputs {
        FitInputs {
            ft: self.ft.clone(),
            model: match self.fit_mode {
                FitMode::OnlyFt => None,
                FitMode::NoFit => Some(self.model_inputs(false)),
                FitMode::Fit => Some(self.model_inputs(true)),
            },
        }
    }

    fn param_values(&self) -> Vec<ParamRow> {
        self.params.iter().map(|row| (**row).clone()).collect()
    }

    fn model_inputs(&self, fit: bool) -> ModelInputs {
        ModelInputs {
            paths: self.paths.clone(),
            params: self.param_values(),
            user_funcs: self.user_funcs.clone(),
            fit,
        }
    }

    /// Whether what the last run left on the screen, a fit or only its curves,
    /// no longer matches the current inputs (a parameter, path, transform, or
    /// mode it read was edited since). The Results box shows a warning badge
    /// while this holds.
    pub fn result_is_stale(&self) -> bool {
        let last = self.last_run.as_ref();
        last.is_some_and(|last| last.inputs != self.fit_inputs())
    }

    /// The one-line status of the last run, while its curves are drawn.
    pub fn last_summary(&self) -> Option<&str> {
        self.last_run.as_ref().map(|last| last.ran.summary.as_str())
    }

    /// The FT-window bounds `(min, max)` to draw as a draggable band for the
    /// current graph: the forward k-window (kmin/kmax) on the k / q / K+Q graphs,
    /// the reverse R-window (rmin/rmax) on the R graph. Paired with
    /// [`set_range_window`](Self::set_range_window), this lets the
    /// kmin/kmax/rmin/rmax fields be set by dragging the band — the Feffit twin
    /// of the Autobk tab's FT-window band.
    pub fn range_window(&self) -> (f64, f64) {
        match self.space {
            PlotSpace::R => (self.ft.rmin, self.ft.rmax),
            _ => (self.ft.kmin, self.ft.kmax),
        }
    }

    /// Write a band drag back onto the current graph's FT window, held to the
    /// ranges of the kmin/kmax/rmin/rmax fields (see
    /// [`crate::plot::dragged_window`]). Returns whether the window changed.
    pub fn set_range_window(&mut self, a: f64, b: f64) -> bool {
        let (lo, hi, lo_range, hi_range) = match self.space {
            PlotSpace::R => (&mut self.ft.rmin, &mut self.ft.rmax, RMIN.range, RMAX.range),
            _ => (&mut self.ft.kmin, &mut self.ft.kmax, KMIN.range, KMAX.range),
        };
        match crate::plot::dragged_window(a, b, lo_range, hi_range) {
            Some((l, h)) => {
                *lo = l;
                *hi = h;
                true
            }
            None => false,
        }
    }

    /// The last fit result, if a fit has been run.
    pub fn result(&self) -> Option<&FeffitResult> {
        Some(self.last_fit()?.1)
    }

    fn last_fit(&self) -> Option<(&LastRun, &FeffitResult)> {
        let last = self.last_run.as_ref()?;
        Some((last, last.ran.result.as_ref()?))
    }

    pub fn global_params(&self) -> GlobalParams {
        GlobalParams(self.param_values())
    }

    /// A variable the table has already keeps its row.
    pub fn set_global_params(&mut self, GlobalParams(params): GlobalParams) {
        Numbered::replace(&mut self.params, params, |a, b| a.name == b.name);
    }

    /// MCP `set_params`: the fit-transform settings, mutable — the Transform
    /// box edits the same struct field by field.
    pub fn ft_mut(&mut self) -> &mut FtSettings {
        &mut self.ft
    }

    /// MCP `set_params`: what "Run" does (fit / no-fit / only FT).
    pub fn set_fit_mode(&mut self, mode: FitMode) {
        self.fit_mode = mode;
    }

    /// The last fit's plot arrays, if a fit has been run.
    pub fn plot(&self) -> Option<&FeffitPlot> {
        self.last_run.as_ref().map(|last| &last.ran.plot)
    }

    /// The active plot space and part.
    pub fn plot_selection(&self) -> (PlotSpace, PlotPart) {
        (self.space, self.part)
    }

    /// Select the graph space and, when given, the complex-χ component — what
    /// the Graph box's selector clicks set (MCP `feffit_graph`); the caller
    /// replots.
    pub fn set_plot_selection(&mut self, space: PlotSpace, part: Option<PlotPart>) {
        self.space = space;
        if let Some(p) = part {
            self.part = p;
        }
    }

    /// A plain-text fit report (the Feffit_txt view): statistics, free
    /// variables, derived constraints, and every path parameter with its
    /// propagated uncertainty. Empty string when no fit has been run.
    pub fn report_text(&self) -> String {
        let Some((last, res)) = self.last_fit() else {
            return String::new();
        };
        let mut s = String::new();
        s.push_str("=== Fit statistics ===\n");
        s.push_str(&format!("  n_independent  = {:.3}\n", res.n_idp));
        s.push_str(&format!("  n_varys        = {}\n", res.nvarys));
        s.push_str(&format!("  n_data         = {}\n", res.ndata));
        s.push_str(&format!(
            "  chi_square     = {}\n",
            statistic(res.chi_square, 6)
        ));
        s.push_str(&format!(
            "  reduced chi^2  = {}\n",
            statistic(res.chi2_reduced, 6)
        ));
        s.push_str(&format!(
            "  R-factor       = {}\n",
            statistic(res.rfactor, 6)
        ));
        s.push_str(&format!("  Akaike (AIC)   = {:.4}\n", res.aic));
        s.push_str(&format!("  Bayesian (BIC) = {:.4}\n", res.bic));
        s.push_str(&format!("  n_function_evals = {}\n", res.nfev));
        s.push_str(&format!("  termination info = {}\n", res.info));

        s.push_str("\n=== Variables ===\n");
        if let Some(why) = no_errors(res) {
            s.push_str(&format!("  ({why})\n"));
        }
        for b in &res.best {
            let (v, e) = value_and_error(b.value, b.stderr, 6);
            s.push_str(&format!("  {:<14} = {v:>12} +/- {e}\n", b.name));
        }
        if !res.derived.is_empty() {
            s.push_str("\n=== Derived (constraints) ===\n");
            for d in &res.derived {
                let (v, e) = value_and_error(d.value, d.stderr, 6);
                s.push_str(&format!("  {:<14} = {v:>12} +/- {e}\n", d.name));
            }
        }

        s.push_str("\n=== Path parameters ===\n");
        let paths = last.inputs.paths();
        for row in &paths {
            s.push_str(&format!(
                "  path{}: {}\n",
                row.number,
                row.told_from(&paths)
            ));
        }
        for pp in &res.path_params {
            let (v, e) = value_and_error(pp.value, pp.stderr, 6);
            s.push_str(&format!(
                "  ds{} path{} {:<8} = {v:>12} +/- {e}\n",
                pp.dataset, paths[pp.path].number, pp.name
            ));
        }
        s
    }

    /// Text body for one of the "View …" result reports. Reports that need a
    /// fit result return a short notice when none has been run; "Fix values"
    /// reads the current parameter table, so it works without a fit.
    pub fn report_for(&self, kind: ReportKind) -> String {
        // Fix values come from the parameter table, not the fit result.
        if kind == ReportKind::FixValues {
            let mut s = String::from("=== Fixed variables ===\n");
            let mut any = false;
            for row in self.params.iter().filter(|r| r.kind == ParamKind::Fixed) {
                let v = given(row.value, format!("{:.6}", row.value));
                s.push_str(&format!("  {:<14} = {v:>12}\n", row.name));
                any = true;
            }
            if !any {
                s.push_str("  (none — every variable is varied or an expression)\n");
            }
            return s;
        }

        let Some((last, res)) = self.last_fit() else {
            return "Run a fit first — this report needs fit results.".to_owned();
        };
        match kind {
            ReportKind::FixValues => unreachable!("handled above"),
            ReportKind::FitValues => {
                let mut s = String::from("=== Free variables (value ± stderr) ===\n");
                if let Some(why) = no_errors(res) {
                    s.push_str(&format!("  ({why})\n"));
                }
                for b in &res.best {
                    let (v, e) = value_and_error(b.value, b.stderr, 6);
                    s.push_str(&format!("  {:<14} = {v:>12} ± {e}\n", b.name));
                }
                s
            }
            ReportKind::Correlations => {
                let mut s = String::from("=== Correlations between free variables ===\n");
                let cov = match &res.covar {
                    Ok(cov) => cov,
                    Err(why) => {
                        s.push_str(&format!("  (none: {why})\n"));
                        return s;
                    }
                };
                let n = res.best.len();
                // corr[i][j] = cov[i][j] / sqrt(cov[i][i]·cov[j][j]); list each
                // pair once, largest magnitude first.
                let mut pairs: Vec<(usize, usize, f64)> = Vec::new();
                for i in 0..n {
                    for j in (i + 1)..n {
                        if let (Some(a), Some(b), Some(c)) = (cov[i][i], cov[j][j], cov[i][j]) {
                            pairs.push((i, j, c / (a * b).sqrt()));
                        }
                    }
                }
                if let Some(why) = no_errors(res) {
                    s.push_str(&format!("  ({why})\n"));
                }
                pairs.sort_by(|a, b| b.2.abs().total_cmp(&a.2.abs()));
                if pairs.is_empty() {
                    s.push_str("  (fewer than two free variables with an uncertainty)\n");
                }
                for (i, j, c) in pairs {
                    s.push_str(&format!(
                        "  {:<14} {:<14} = {:>+7.4}\n",
                        res.best[i].name, res.best[j].name, c
                    ));
                }
                s
            }
            ReportKind::PathSumm => {
                let mut s = String::from("=== Path parameters ===\n");
                let paths = last.inputs.paths();
                let mut told = usize::MAX;
                for pp in &res.path_params {
                    if pp.path != told {
                        let row = paths[pp.path];
                        let file = row.told_from(&paths);
                        s.push_str(&format!("\n  path {}, {file}:\n", row.number));
                        told = pp.path;
                    }
                    let (v, e) = value_and_error(pp.value, pp.stderr, 6);
                    s.push_str(&format!("    {:<8} = {v:>12} ± {e}\n", pp.name));
                }
                s
            }
            ReportKind::ResultsSumm => {
                let mut s = String::from("=== Fit statistics ===\n");
                s.push_str(&format!("  n_independent  = {:.3}\n", res.n_idp));
                s.push_str(&format!("  n_varys        = {}\n", res.nvarys));
                s.push_str(&format!(
                    "  deg_of_freedom = {:.3}  (n_independent - n_varys)\n",
                    res.n_idp - res.nvarys as f64
                ));
                s.push_str(&format!(
                    "  n_data, n_free = {}, {}  (residual points, minus n_varys)\n",
                    res.ndata, res.nfree
                ));
                s.push_str(&format!(
                    "  chi_square     = {}\n",
                    statistic(res.chi_square, 6)
                ));
                s.push_str(&format!(
                    "  reduced chi^2  = {}\n",
                    statistic(res.chi2_reduced, 6)
                ));
                s.push_str(&format!(
                    "  R-factor       = {}\n",
                    statistic(res.rfactor, 6)
                ));
                s.push_str(&format!("  Akaike (AIC)   = {:.4}\n", res.aic));
                s.push_str(&format!("  Bayesian (BIC) = {:.4}\n", res.bic));
                s
            }
            ReportKind::FeffitSumm => self.report_text(),
        }
    }

    /// Open the ad-hoc text pop-up on `text`, read from the file `name`.
    pub fn show_file(&mut self, name: String, text: String) {
        self.text_view = Some(TextView::File { name, text });
    }

    /// What "Open log" shows: the last run's fit report, or what the run did
    /// when it fitted nothing.
    fn log_text(&self) -> String {
        let report = self.report_text();
        if report.is_empty() {
            self.last_summary().unwrap_or("No fit result.").to_owned()
        } else {
            report
        }
    }

    /// Apply a parsed [`FeffitInp`]'s non-path settings — FT windows, fit mode,
    /// user functions, and variables — replacing the current configuration. The
    /// path list is cleared; the app loads each `.dat` file and re-adds it with
    /// [`add_inp_path`](Self::add_inp_path). Clears any stale result/plot.
    ///
    /// The file describes the whole fit: without a word on them it is a fit, in
    /// R space, and the ranges it does not give are [`kept`](Applied::kept).
    ///
    /// A `set` expression becomes a constraint row; a `guess` expression is
    /// evaluated once for its starting value.
    ///
    /// An input with no variables and no paths is refused, changing nothing: it
    /// is not a `feffit.inp` (FEFF's `feff.inp` shares the extension). So is one
    /// that is [`refused`](FeffitInp::refused).
    pub fn apply_inp(&mut self, inp: &FeffitInp) -> Result<Applied, String> {
        if let Some(problem) = &inp.refused {
            return Err(problem.clone());
        }
        if inp.vars.is_empty() && inp.paths.is_empty() {
            return Err("it has no variables and no paths, so it is not a feffit.inp".to_owned());
        }
        // Its one code that is read, 1, is the Hanning window.
        let window = inp.iwindo.map(|_| Window::Hanning);
        let held = &self.ft;
        let mut kept = Vec::new();
        let mut number = |name, given, held| or_kept(&mut kept, name, given, held, |v: f64| v);
        self.ft = FtSettings {
            kmin: number("kmin", inp.kmin, held.kmin),
            kmax: number("kmax", inp.kmax, held.kmax),
            dk: number("dk", inp.dk, held.dk),
            rmin: number("rmin", inp.rmin, held.rmin),
            rmax: number("rmax", inp.rmax, held.rmax),
            dr: number("dr", inp.dr, held.dr),
            kweight: or_kept(&mut kept, "kweight", inp.kweight, held.kweight, |w| w),
            kwindow: or_kept(&mut kept, "k window", window, held.kwindow, window_name),
            rwindow: or_kept(&mut kept, "R window", window, held.rwindow, window_name),
            fitspace: inp.fitspace.unwrap_or(FitSpace::R),
        };
        self.fit_mode = match inp.nofit {
            Some(true) => FitMode::NoFit,
            Some(false) | None => FitMode::Fit,
        };
        self.user_funcs = inp.user_funcs.clone();
        let mut known: std::collections::HashMap<String, f64> = inp
            .vars
            .iter()
            .filter_map(|v| Some((v.name.clone(), value_of(&v.value)?)))
            .collect();
        let mut unresolved = Vec::new();
        let params = inp
            .vars
            .iter()
            .map(|v| {
                let (kind, value, expr) = match (v.guess, value_of(&v.value)) {
                    (false, Some(x)) => (ParamKind::Fixed, x, String::new()),
                    (false, None) => (ParamKind::Expr, 0.0, v.value.clone()),
                    (true, Some(x)) => (ParamKind::Vary, x, String::new()),
                    (true, None) => {
                        let start = feffit::params::parse(&v.value)
                            .ok()
                            .and_then(|e| e.eval(&known).ok())
                            .filter(|x| x.is_finite());
                        if let Some(x) = start {
                            known.insert(v.name.clone(), x);
                        } else {
                            unresolved.push(v.name.clone());
                        }
                        (ParamKind::Vary, start.unwrap_or(0.0), String::new())
                    }
                };
                ParamRow {
                    name: v.name.clone(),
                    kind,
                    value,
                    expr,
                    bounds: Bounds::NONE,
                }
            })
            .collect();
        self.set_global_params(GlobalParams(params));
        self.paths.clear();
        self.selected_path = 0;
        self.param_undo = None;
        self.clear_outcome();
        Ok(Applied { unresolved, kept })
    }

    /// Forget the last run's result and plot.
    pub fn clear_outcome(&mut self) {
        self.last_run = None;
    }

    /// Add a path loaded for a `Load inp` import, applying the `.inp`'s
    /// per-parameter expression overrides over the default first-shell wiring
    /// (without a `degen` line, `degen` stays as read from the `.dat` file).
    /// The `.inp` carries its own
    /// per-path variables (`e1`/`delr1`/`sig1`/…, brought into the global table
    /// by [`apply_inp`](Self::apply_inp)), so the shared expressions and the
    /// σ²/cumulant locals are kept verbatim as `Expr` references to them; the
    /// `.inp`'s amplitude expression overrides the derived `amp·N`.
    pub fn add_inp_path(&mut self, label: String, path: FeffPath, inp: &InpPath) {
        let mut row = self.new_row(label, path, inp.number);
        // An absent line is FEFFIT's default, not the tab's wiring: the `.inp`
        // replaced the globals that wiring names, and `<base><n>` may already be
        // one of the `.inp`'s own variables.
        let or =
            |v: &Option<String>, default: &str| v.clone().unwrap_or_else(|| default.to_owned());
        if let Some(degen) = &inp.degen {
            row.degen = degen.clone();
        }
        row.e0 = or(&inp.e0, "0");
        row.ei = or(&inp.ei, "0");
        row.deltar = or(&inp.deltar, "0");
        row.s02_override = Some(or(&inp.s02, "1"));
        row.locals[LOC_N].enabled = false;
        for (li, ov) in [
            (LOC_SIG, &inp.sigma2),
            (LOC_THIRD, &inp.third),
            (LOC_FOURTH, &inp.fourth),
        ] {
            row.locals[li] = match ov {
                Some(v) => PathLocal {
                    kind: ParamKind::Expr,
                    expr: v.clone(),
                    ..PathLocal::guess(0.0)
                },
                None => PathLocal::off(0.0),
            };
        }
        self.paths.push(row);
    }

    /// Adopt the last fit's best-fit values as the new starting guesses of the
    /// free variables, global or per-path (the EXAFS iterate-the-fit workflow).
    /// Records the previous values so [`undo_guess`](Self::undo_guess) can
    /// revert. Returns how many variables were updated.
    pub fn adopt_fit_as_guess(&mut self) -> usize {
        let Some(LastRun { inputs, ran }) = &self.last_run else {
            return 0;
        };
        let (Some(model), Some(res)) = (&inputs.model, &ran.result) else {
            return 0;
        };
        let best = res.best.iter();
        let best: Vec<_> = best.map(|b| (model.free_var(&b.name), b.value)).collect();
        let mut previous = Vec::new();
        for (var, v) in best {
            if let Some(slot) = self.guess_value_mut(&var) {
                previous.push((var, std::mem::replace(slot, v)));
            }
        }
        let updated = previous.len();
        if updated > 0 {
            self.param_undo = Some(previous);
        }
        updated
    }

    /// Revert the values the most recent "Use fit as guess" overwrote. Returns
    /// `true` if there was one to revert.
    pub fn undo_guess(&mut self) -> bool {
        let Some(previous) = self.param_undo.take() else {
            return false;
        };
        for (var, v) in previous {
            if let Some(slot) = self.guess_value_mut(&var) {
                *slot = v;
            }
        }
        true
    }

    /// The starting value of `var` while it is still a free variable.
    fn guess_value_mut(&mut self, var: &FreeVar) -> Option<&mut f64> {
        let Some(feff) = &var.path else {
            let mut rows = self.params.iter_mut();
            let row = rows.find(|r| r.kind == ParamKind::Vary && r.name == var.name)?;
            return Some(&mut row.value);
        };
        self.paths.iter_mut().find_map(|p| {
            let loc = p.registered(&var.name).map(|li| &mut p.locals[li])?;
            (loc.kind == ParamKind::Vary && p.feff == *feff).then_some(&mut loc.value)
        })
    }

    /// The number for a path added now: none in use, so no variable of another
    /// path in the list is taken over.
    fn next_path_number(&self) -> PathNumber {
        PathNumber::unused(self.paths.iter().map(|p| p.number))
    }

    /// The row of a path to add, with one copy of its file's bytes for every
    /// path of that file.
    fn new_row(&self, label: String, mut path: FeffPath, number: PathNumber) -> PathRow {
        for row in &self.paths {
            path.share_file_bytes(&row.feff.0);
        }
        PathRow::new(label, path, number)
    }

    /// Add a path file the app picked from a dialog.
    pub fn add_path(&mut self, label: String, path: FeffPath) {
        let row = self.new_row(label, path, self.next_path_number());
        self.paths.push(row);
    }

    /// Number of Feff paths in the fit list.
    pub fn path_count(&self) -> usize {
        self.paths.len()
    }

    /// Remove the path at `idx` (0-based, in add order), returning its
    /// [`path_name`](Self::path_name) before; `None` when out of range. The
    /// selected path stays selected; when it is the one removed, the next is,
    /// or the last.
    pub fn remove_path(&mut self, idx: usize) -> Option<String> {
        if idx >= self.paths.len() {
            return None;
        }
        let name = self.path_name(idx);
        self.paths.remove(idx);
        let last = self.paths.len().saturating_sub(1);
        if idx < self.selected_path || self.selected_path > last {
            self.selected_path -= 1;
        }
        Some(name)
    }

    /// MCP `add_path`: add a path with [`PathWiring`] overrides applied over
    /// the standard starter wiring; returns its index.
    pub fn add_path_wired(&mut self, label: String, path: FeffPath, w: PathWiring) -> usize {
        let mut row = self.new_row(label, path, self.next_path_number());
        if let Some(s) = w.degen {
            row.degen = s;
        }
        if let Some(s) = w.e0 {
            row.e0 = s;
        }
        if let Some(s) = w.ei {
            row.ei = s;
        }
        if let Some(s) = w.deltar {
            row.deltar = s;
        }
        if let Some(s) = w.s02 {
            row.s02_override = Some(s);
        }
        for (slot, over) in [
            (LOC_N, w.n),
            (LOC_SIG, w.sigma2),
            (LOC_THIRD, w.third),
            (LOC_FOURTH, w.fourth),
        ] {
            if let Some(expr) = over {
                row.locals[slot] = PathLocal {
                    kind: ParamKind::Expr,
                    value: 0.0,
                    expr,
                    enabled: true,
                    bounds: Bounds::NONE,
                };
            }
        }
        self.paths.push(row);
        self.paths.len() - 1
    }

    /// MCP `set_path`: one path row's controls — Init, the include checkbox,
    /// the selection, the per-path locals, the shared wiring and the s02
    /// override — then the row's state as text. Edits the row in place like
    /// the tab's widgets do.
    pub fn apply_mcp_path(&mut self, a: &crate::mcp::SetPathArgs) -> Result<String, String> {
        let n = self.paths.len();
        let idx = a.index.index("path", n)?;
        for (slot, arg) in [
            (LOC_N, &a.n),
            (LOC_SIG, &a.sigma2),
            (LOC_THIRD, &a.third),
            (LOC_FOURTH, &a.fourth),
        ] {
            if let Some(l) = arg
                && let Some(k) = &l.kind
            {
                parse_kind(k).map_err(|e| format!("{}: {e}", PATH_LOCALS[slot].0))?;
            }
        }
        // A local is checked as the call leaves it, `init` included.
        let mut row = self.paths[idx].clone();
        if a.init == Some(true) {
            row.reset_specs();
        }
        if let Some(on) = a.enabled {
            row.enabled = on;
        }
        for (slot, arg) in [
            (LOC_N, &a.n),
            (LOC_SIG, &a.sigma2),
            (LOC_THIRD, &a.third),
            (LOC_FOURTH, &a.fourth),
        ] {
            let Some(l) = arg else { continue };
            let loc = &mut row.locals[slot];
            if let Some(on) = l.enabled {
                loc.enabled = on;
            }
            if let Some(k) = &l.kind {
                loc.kind = parse_kind(k)?;
            }
            if let Some(v) = free(&l.value, "a path's value fields take any number") {
                loc.value = v;
            }
            if let Some(e) = &l.expr {
                loc.expr = e.clone();
            }
            if loc.enabled && loc.kind == ParamKind::Expr && loc.expr.trim().is_empty() {
                return Err(format!(
                    "{}: kind \"expr\" needs an expression",
                    row.local_name(slot)
                ));
            }
        }
        for (arg, field) in [
            (&a.degen, &mut row.degen),
            (&a.e0, &mut row.e0),
            (&a.ei, &mut row.ei),
            (&a.deltar, &mut row.deltar),
        ] {
            if let Some(v) = arg {
                *field = v.clone();
            }
        }
        if let Some(s02) = &a.s02 {
            row.s02_override = (!s02.trim().is_empty()).then(|| s02.clone());
        }
        self.paths[idx] = row;
        if a.select == Some(true) {
            self.selected_path = idx;
        }
        Ok(self.path_text(idx))
    }

    /// What an MCP reply calls a path: its index in the list, which the tools
    /// take, and its number and label, which the list and the errors show.
    pub fn path_name(&self, idx: usize) -> String {
        let p = &self.paths[idx];
        format!("index {idx}: path {} \"{}\"", p.number, one_line(&p.label))
    }

    /// What the status line calls a path.
    pub fn path_told(&self, idx: usize) -> String {
        let rows: Vec<_> = self.paths.iter().collect();
        rows[idx].told(&rows)
    }

    /// One path row as text: its name, geometry, the include / selected flags,
    /// each per-path local, the shared wiring and the s02 override.
    fn path_text(&self, idx: usize) -> String {
        let p = &self.paths[idx];
        let mut s = format!(
            "{}: reff = {:.4} Å, nleg = {}, enabled = {}, selected = {}\n",
            self.path_name(idx),
            p.file().reff,
            p.file().nleg,
            p.enabled,
            idx == self.selected_path
        );
        for (li, loc) in p.locals.iter().enumerate() {
            let value = match loc.kind {
                ParamKind::Expr => format!("expr \"{}\"", loc.expr),
                k => format!("{} {}", kind_name(k), loc.value),
            };
            s.push_str(&format!(
                "  {}: {} {value}\n",
                p.local_name(li),
                if loc.enabled { "on " } else { "off" }
            ));
        }
        s.push_str(&format!(
            "  degen = {}; e0 = {}; deltar = {}; ei = {}; s02 = {}",
            p.degen,
            p.e0,
            p.deltar,
            p.ei,
            p.s02_override.as_deref().unwrap_or("amp·N (derived)")
        ));
        s
    }

    /// Whether the table is another than a new session starts with.
    pub fn has_own_parameters(&self) -> bool {
        self.param_values() != Self::default().param_values()
    }

    /// Whether the user defined functions are others than a new session's.
    pub fn has_own_functions(&self) -> bool {
        self.user_funcs != Self::default().user_funcs
    }

    /// Whether any enabled path is loaded (the fit needs at least one).
    pub fn has_enabled_path(&self) -> bool {
        self.paths.iter().any(|p| p.enabled)
    }

    /// Run the active [`FitMode`] against `g`'s χ(k), storing the result
    /// (when fitting) and the data-vs-model plot arrays. Returns a one-line status
    /// on success or an error message.
    pub fn run_group(&mut self, g: &XasGroup) -> Result<String, String> {
        // The result and plot always describe this run: a failure leaves none.
        self.clear_outcome();
        let inputs = self.fit_inputs();
        let ran = inputs.run(g)?;
        let summary = ran.summary.clone();
        self.last_run = Some(LastRun { inputs, ran });
        Ok(summary)
    }

    #[cfg(test)]
    pub fn run(&mut self, k: &[f64], chi: &[f64]) -> Result<String, String> {
        self.run_group(&XasGroup::from_chi("g", k.to_vec(), chi.to_vec()))
    }

    /// Render the control column. Returns a [`FeffitAction`] for app-owned work.
    ///
    /// `show_all_fits` is the app-level "overlay every fitted group" flag (the
    /// AUTOBK "Show all groups" twin); its checkbox lives in the Graph section
    /// and is shown only when `show_all_enabled` (more than one loaded group).
    pub fn controls(
        &mut self,
        ui: &mut egui::Ui,
        show_all_fits: &mut bool,
        show_all_enabled: bool,
        fitted_group: Option<(usize, &XasGroup)>,
        current_group: Option<(usize, &XasGroup)>,
    ) -> Option<FeffitAction> {
        let mut action = None;

        ui.heading("Feffit");

        // --- Head param. (k/R Fourier-transform window) -------------------
        // Original XAFSView "Head param." block: kmin/rmin, kmax/rmax, dk/dr,
        // kweight/fit-space, k-window/R-window — two transform columns per row.
        rsplot::widget::form::group(ui, |ui| {
            ui.strong("Transform");
            egui::Grid::new("feffit_head")
                .num_columns(4)
                .min_col_width(crate::widgets::NUM_FIELD_W)
                .spacing([6.0, 4.0])
                .show(ui, |ui| {
                    crate::widgets::uniform_num_fields(ui);
                    let name = ui.label("kmin");
                    ui.add(crate::widgets::bounded(&mut self.ft.kmin, KMIN.range).speed(0.1))
                        .labelled_by(name.id);
                    let name = ui.label("rmin");
                    ui.add(crate::widgets::bounded(&mut self.ft.rmin, RMIN.range).speed(0.05))
                        .labelled_by(name.id);
                    ui.end_row();
                    let name = ui.label("kmax");
                    ui.add(crate::widgets::bounded(&mut self.ft.kmax, KMAX.range).speed(0.1))
                        .labelled_by(name.id);
                    let name = ui.label("rmax");
                    ui.add(crate::widgets::bounded(&mut self.ft.rmax, RMAX.range).speed(0.05))
                        .labelled_by(name.id);
                    ui.end_row();
                    let name = ui.label("dk");
                    ui.add(crate::widgets::bounded(&mut self.ft.dk, DK.range).speed(0.1))
                        .labelled_by(name.id);
                    let name = ui.label("dr");
                    ui.add(crate::widgets::bounded(&mut self.ft.dr, DR.range).speed(0.05))
                        .labelled_by(name.id);
                    ui.end_row();
                    let name = ui.label("kweight");
                    ui.add(crate::widgets::bounded(&mut self.ft.kweight, KWEIGHT.range))
                        .labelled_by(name.id);
                    ui.label("fit space");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.ft.fitspace, FitSpace::K, "k");
                        ui.selectable_value(&mut self.ft.fitspace, FitSpace::R, "R");
                        ui.selectable_value(&mut self.ft.fitspace, FitSpace::Q, "q");
                    });
                    ui.end_row();
                    let name = ui.label("k window");
                    window_combo(ui, "feffit_kwin", &mut self.ft.kwindow).labelled_by(name.id);
                    let name = ui.label("R window");
                    window_combo(ui, "feffit_rwin", &mut self.ft.rwindow).labelled_by(name.id);
                    ui.end_row();
                    // Fit mode (the original's "Fit" dropdown: fit / no fit /
                    // only FT) — a grid row, so it shares the label column.
                    let name = ui.label("Fit").on_hover_text(
                        "Run: No fit = forward model preview; Only FT = transform data; \
                         Fit = least-squares fit",
                    );
                    egui::ComboBox::from_id_salt("feffit_fit_mode")
                        .selected_text(self.fit_mode.label())
                        .show_ui(ui, |ui| {
                            for m in FitMode::ALL {
                                ui.selectable_value(&mut self.fit_mode, m, m.label());
                            }
                        })
                        .response
                        .labelled_by(name.id);
                    ui.end_row();
                });
        });

        // --- Paths (path list + the selected path's specs) -----------------
        // The original navigates paths with a "Path index" spinner showing one
        // block at a time; a list replaces it so every loaded path — its enable
        // state, label, and reff — is visible at once, and a click selects the
        // path whose parameter block shows below. `selected_path` still drives
        // the selection.
        rsplot::widget::form::group(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Paths");
                if ui.button("Add feff path…").clicked() {
                    action = Some(FeffitAction::AddPath);
                }
            });
            if self.paths.is_empty() {
                ui.weak("Add a feffNNNN.dat path file to fit.");
            } else {
                let n = self.paths.len();
                if self.selected_path >= n {
                    self.selected_path = n - 1;
                }
                let mut remove_path = None;
                egui::ScrollArea::vertical()
                    .id_salt("feffit_path_list")
                    .max_height(132.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let rows = self.paths.iter_mut().enumerate();
                        let key = |(_, p): &(usize, &mut PathRow)| p.key();
                        crate::widgets::keyed_rows(ui, rows, key, |ui, (i, p)| {
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut p.enabled, "")
                                    .on_hover_text("include this path in the fit");
                                let selected = i == self.selected_path;
                                let text = format!(
                                    "{}  (path {}, reff={:.3})",
                                    p.label,
                                    p.number,
                                    p.file().reff
                                );
                                if ui.selectable_label(selected, text).clicked() {
                                    self.selected_path = i;
                                }
                            });
                        });
                    });
                ui.horizontal(|ui| {
                    let idx = self.selected_path;
                    let p = &mut self.paths[idx];
                    crate::widgets::keyed_row(ui, p.key(), |ui| {
                        if crate::widgets::delete_box(ui)
                            .on_hover_text("remove the selected path")
                            .clicked()
                        {
                            remove_path = Some(idx);
                        }
                        if ui
                            .button("Init")
                            .on_hover_text("reset the selected path's parameters to their defaults")
                            .clicked()
                        {
                            p.reset_specs();
                        }
                    });
                    if ui
                        .button("Init all")
                        .on_hover_text("reset every path's parameters to their defaults")
                        .clicked()
                    {
                        for p in self.paths.iter_mut() {
                            p.reset_specs();
                        }
                    }
                });
                let p = &mut self.paths[self.selected_path];
                crate::widgets::keyed_row(ui, p.key(), |ui| {
                    ui.weak(format!(
                        "{}  (path {}, reff={:.3}, nleg={})",
                        p.label,
                        p.number,
                        p.file().reff,
                        p.file().nleg
                    ));
                    // Per-path fit parameters (the original's per-path Guess/Set
                    // block): N, σ², 3rd/4th cumulant, each the variable
                    // `<base><path number>` when enabled.
                    ui.add_space(2.0);
                    ui.strong("Per-path parameters");
                    for (li, (_, hint)) in PATH_LOCALS.iter().copied().enumerate() {
                        let name = p.local_name(li);
                        let loc = &mut p.locals[li];
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut loc.enabled, "")
                                .on_hover_text("use this parameter in the fit");
                            ui.add_enabled_ui(loc.enabled, |ui| {
                                // name column: fixed width so the kind combos align
                                let label = form::cell(ui, 56.0, |ui| {
                                    ui.add(
                                        egui::Label::new(egui::RichText::new(&name).monospace())
                                            .selectable(false),
                                    )
                                    .on_hover_text(hint)
                                });
                                egui::ComboBox::from_id_salt(("ploc", li))
                                    .selected_text(kind_name(loc.kind))
                                    .width(56.0)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut loc.kind,
                                            ParamKind::Vary,
                                            "guess",
                                        );
                                        ui.selectable_value(&mut loc.kind, ParamKind::Fixed, "set");
                                        ui.selectable_value(&mut loc.kind, ParamKind::Expr, "expr");
                                    })
                                    .response
                                    .labelled_by(label.id);
                                keyed_row(ui, loc.kind == ParamKind::Expr, |ui| match loc.kind {
                                    ParamKind::Expr => {
                                        // expressions can be long — fill the row
                                        ui.add(
                                            egui::TextEdit::singleline(&mut loc.expr)
                                                .desired_width(ui.available_width()),
                                        )
                                        .labelled_by(label.id);
                                    }
                                    _ => {
                                        ui.add(value_field(&mut loc.value, loc.kind, 0.001))
                                            .labelled_by(label.id);
                                    }
                                });
                                if loc.kind == ParamKind::Vary {
                                    bounds_ui(ui, &mut loc.bounds, &name, 0.001);
                                }
                            });
                        });
                    }
                    // Shared wiring: editable expressions over the global
                    // variables / the .dat file. The amplitude (amp·N) is derived
                    // from the N local unless a `.inp` import overrode it.
                    ui.add_space(2.0);
                    ui.strong("Wiring (shared)");
                    for (name, field) in [
                        ("degen", &mut p.degen),
                        ("e0", &mut p.e0),
                        ("deltar", &mut p.deltar),
                        ("ei", &mut p.ei),
                    ] {
                        ui.horizontal(|ui| {
                            let name = form::label(ui, 48.0, name);
                            ui.add(
                                egui::TextEdit::singleline(field)
                                    .desired_width(ui.available_width()),
                            )
                            .labelled_by(name.id);
                        });
                    }
                    if let Some(s02) = &p.s02_override {
                        ui.weak(format!("s02 = {s02}  (from .inp)"));
                    }
                });
                if let Some(i) = remove_path {
                    self.remove_path(i);
                }
            }
        });

        // --- Global variables ---------------------------------------------
        rsplot::widget::form::group(ui, |ui| {
            let mut adopt = false;
            let mut undo = false;
            ui.horizontal(|ui| {
                ui.strong("Global variables");
                // The "Add ▾" menu inserts a standard, pre-named variable (so the
                // common parameters need not be remembered and typed), or a blank
                // row to name yourself. A name already in the table is disabled.
                ui.menu_button("Add ⏷", |ui| {
                    for (name, val, hint) in STANDARD_VARS {
                        let exists = self.params.iter().any(|p| p.name == name);
                        if ui
                            .add_enabled(!exists, egui::Button::new(name))
                            .on_hover_text(hint)
                            .clicked()
                        {
                            self.params.push(Numbered::new(ParamRow::var(name, val)));
                            ui.close();
                        }
                    }
                    ui.separator();
                    if ui
                        .button("Custom…")
                        .on_hover_text("add a blank row to name yourself")
                        .clicked()
                    {
                        self.params.push(Numbered::new(ParamRow::var("new", 0.0)));
                        ui.close();
                    }
                });
                // "Use fit as guess" copies the best-fit values back onto the
                // vary variables as new starting guesses; "Undo" reverts it.
                if ui
                    .add_enabled(
                        self.result().is_some(),
                        egui::Button::new("Use fit as guess"),
                    )
                    .on_hover_text("adopt the best-fit values as the new starting guesses")
                    .clicked()
                {
                    adopt = true;
                }
                if ui
                    .add_enabled(self.param_undo.is_some(), egui::Button::new("Undo"))
                    .on_hover_text("revert the last guess update")
                    .clicked()
                {
                    undo = true;
                }
            });
            if adopt {
                self.adopt_fit_as_guess();
            }
            if undo {
                self.undo_guess();
            }
            let mut remove_param = None;
            Numbered::rows(&mut self.params, ui, |ui, i, row| {
                // value/expr fills up to the trailing delete box, so every
                // row's delete box sits at the right edge in one aligned column.
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut row.name)
                            .desired_width(72.0)
                            .hint_text("name"),
                    );
                    egui::ComboBox::from_id_salt("pkind")
                        .selected_text(kind_name(row.kind))
                        .width(64.0)
                        .show_ui(ui, |ui| {
                            // The original XAFSView's terminology: "guess" = a
                            // refined free variable (larch `vary`), "set" = held
                            // fixed (larch `fixed`).
                            ui.selectable_value(&mut row.kind, ParamKind::Vary, "guess")
                                .on_hover_text("refined free variable");
                            ui.selectable_value(&mut row.kind, ParamKind::Fixed, "set")
                                .on_hover_text("held fixed at its value");
                            ui.selectable_value(&mut row.kind, ParamKind::Expr, "expr")
                                .on_hover_text("a constraint expression");
                        })
                        .response
                        .on_hover_text(format!("how {} enters the fit", row.name));
                    form::fill(
                        ui,
                        |ui| {
                            if crate::widgets::delete_box(ui).clicked() {
                                remove_param = Some(i);
                            }
                        },
                        |ui| {
                            keyed_row(ui, row.kind == ParamKind::Expr, |ui| match row.kind {
                                ParamKind::Vary | ParamKind::Fixed => {
                                    ui.add(value_field(&mut row.value, row.kind, 0.01))
                                        .on_hover_text(format!("{} value", row.name));
                                }
                                ParamKind::Expr => {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut row.expr)
                                            .desired_width(ui.available_width()),
                                    )
                                    .on_hover_text(format!("{} expression", row.name));
                                }
                            });
                            if row.kind == ParamKind::Vary {
                                bounds_ui(ui, &mut row.bounds, &row.name, 0.01);
                            }
                        },
                    );
                });
            });
            if let Some(i) = remove_param {
                self.params.remove(i);
            }
            // User defined functions (kept in the same "Variables" box): `%set
            // name = expr` lines define extra named constants/constraints the path
            // and variable expressions can reference.
            ui.add_space(6.0);
            ui.strong("User defined functions");
            ui.weak("one %set per line, e.g.  %set drcorr = alpha*reff");
            ui.add(
                egui::TextEdit::multiline(&mut self.user_funcs)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .font(egui::TextStyle::Monospace)
                    .hint_text("%set name = expr"),
            );
        });

        // --- Graph (item / component / all-fits overlay) ------------------
        rsplot::widget::form::group(ui, |ui| {
            ui.strong("Graph");
            // Shared label column of the two selector rows ("Graph item" is
            // the widest label).
            const GRAPH_LABEL_W: f32 = 70.0;
            ui.horizontal(|ui| {
                rsplot::widget::form::label(ui, GRAPH_LABEL_W, "Graph item");
                for (s, lbl) in [
                    (PlotSpace::Q, "Q"),
                    (PlotSpace::R, "R"),
                    (PlotSpace::K, "K"),
                    (PlotSpace::KQ, "K+Q"),
                ] {
                    if ui.selectable_value(&mut self.space, s, lbl).clicked() {
                        action.get_or_insert(FeffitAction::Replot);
                    }
                }
            });
            // The part selector drives R/Q (and the q half of K+Q); pure k
            // ignores it. The original labels this "Graph type", which collides
            // with the Autobk tab's curve-kind selector of the same name;
            // "Component" says what Re/Im/Am/Ph are — components of complex χ.
            let complex = (self.space != PlotSpace::K).then_some(());
            when_some(ui, complex, |ui, ()| {
                ui.horizontal(|ui| {
                    rsplot::widget::form::label(ui, GRAPH_LABEL_W, "Component");
                    for (p, lbl) in [
                        (PlotPart::Re, "Re"),
                        (PlotPart::Im, "Im"),
                        (PlotPart::Mag, "Am"),
                        (PlotPart::Pha, "Ph"),
                    ] {
                        if ui.selectable_value(&mut self.part, p, lbl).clicked() {
                            action.get_or_insert(FeffitAction::Replot);
                        }
                    }
                });
            });
            // A draggable FT-window band so the range can be set on the graph:
            // kmin/kmax on the k / q graphs, rmin/rmax on the R graph. Off by
            // default (the Autobk tab carries the same toggle).
            ui.checkbox(&mut self.show_range, "Show k/R range")
                .on_hover_text(
                    "Drag the kmin/kmax (k / q graph) or rmin/rmax (R graph) \
                     FT-window band on the graph to set the range",
                );
            // The Feffit twin of AUTOBK's "Show all groups": overlay every checked
            // group's fit on the graph after a multi-group Run.
            if show_all_enabled
                && ui
                    .checkbox(show_all_fits, "Show all fits")
                    .on_hover_text(
                        "Overlay every checked group's fit on the graph \
                     (the Feffit twin of AUTOBK's \"Show all groups\")",
                    )
                    .changed()
            {
                action.get_or_insert(FeffitAction::Replot);
            }
        });

        // --- Results (fit statistics + report pop-ups) --------------------
        rsplot::widget::form::group(ui, |ui| {
            // The results name the group they were fitted on: the box outlives
            // a switch of the current group (the form's inputs are per-session,
            // so no input changes and the parameter badge below stays quiet).
            ui.horizontal(|ui| {
                ui.strong("Results");
                if let (Some(_), Some((_, g))) = (&self.last_run, fitted_group) {
                    ui.weak(format!("— {}", g.label));
                }
            });
            let current = current_group.map(|(i, _)| i);
            let other =
                fitted_group.filter(|(i, _)| self.last_run.is_some() && Some(*i) != current);
            when_some(ui, other, |ui, (_, g)| {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!(
                        "⚠ Run on {}; the current group is {} — Run to refresh.",
                        g.label,
                        current_group.map_or("none", |(_, g)| g.label.as_str())
                    ),
                );
            });
            let changed = fitted_group.filter(|(_, g)| self.plot().is_some_and(|p| !p.is_of(g)));
            when_some(ui, changed, |ui, (_, g)| {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!(
                        "⚠ χ(k) of {} changed since this run — Run to refresh.",
                        g.label
                    ),
                );
            });
            // Freshness: the graph and the numbers below are the *last* run's; warn
            // when the inputs were edited since, so they are not read as the
            // current parameters' outcome.
            when_some(ui, self.result_is_stale().then_some(()), |ui, ()| {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "⚠ Parameters changed since this run — Run to refresh.",
                );
            });
            when_some(ui, self.result(), |ui, res| {
                ui.strong("Feffit out data");
                egui::Grid::new("feffit_stats")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("ind. points");
                        ui.monospace(format!("{:.1}", res.n_idp));
                        ui.end_row();
                        ui.label("variable #");
                        ui.monospace(format!("{}", res.nvarys));
                        ui.end_row();
                        // Stern's ν = n_idp − nvarys, the divisor of red. χ²; the
                        // result's `nfree` is lmfit's residual-point count minus
                        // nvarys (kept for larch parity) and is not this row.
                        ui.label("deg of free")
                            .on_hover_text("ind. points − variable #: the divisor of red. χ²");
                        ui.monospace(format!("{:.1}", res.n_idp - res.nvarys as f64));
                        ui.end_row();
                        stat_row(ui, "red. χ²", res.chi2_reduced);
                        stat_row(ui, "χ²", res.chi_square);
                        stat_row(ui, "R-factor", res.rfactor);
                        stat_row(ui, "AIC", res.aic);
                        stat_row(ui, "BIC", res.bic);
                    });
                when_some(ui, no_errors(res), |ui, why| {
                    ui.colored_label(ui.visuals().warn_fg_color, format!("⚠ {why}"));
                });
                ui.add_space(4.0);
                ui.strong("Best-fit variables");
                egui::Grid::new("feffit_best")
                    .num_columns(2)
                    .show(ui, |ui| {
                        for b in &res.best {
                            ui.monospace(&b.name);
                            let (v, e) = value_and_error(b.value, b.stderr, 5);
                            ui.monospace(format!("{v} ± {e}"));
                            ui.end_row();
                        }
                        for d in &res.derived {
                            ui.weak(&d.name);
                            let (v, e) = value_and_error(d.value, d.stderr, 5);
                            ui.weak(format!("{v} ± {e}"));
                            ui.end_row();
                        }
                    });
            });

            // --- View … result reports (the original's "Feffit out data" buttons) -
            ui.add_space(4.0);
            ui.label("View");
            ui.horizontal_wrapped(|ui| {
                // Most reports need a fit result; "Fix values" reads the parameter
                // table, so it is always available.
                let have = self.result().is_some();
                for (kind, enabled) in [
                    (ReportKind::Correlations, have),
                    (ReportKind::FitValues, have),
                    (ReportKind::FixValues, true),
                    (ReportKind::FeffitSumm, have),
                    (ReportKind::PathSumm, have),
                    (ReportKind::ResultsSumm, have),
                ] {
                    if ui
                        .add_enabled(enabled, egui::Button::new(kind.title()))
                        .clicked()
                    {
                        self.report_view = Some(kind);
                    }
                }
            });
        });

        // The selected report's pop-up text window (one shared, re-titled window).
        if let Some(kind) = self.report_view {
            let text = self.report_for(kind);
            if !text_window(ui, "feffit_report", kind.title(), &text) {
                self.report_view = None;
            }
        }

        action
    }

    /// The action rows (Run / Send, then the file row), rendered by the app in
    /// a panel pinned below the scrolling controls — like the Autobk tab's
    /// Start row — so the primary Run stays visible however long the form is.
    pub fn action_row(&mut self, ui: &mut egui::Ui) -> Option<FeffitAction> {
        use crate::widgets::{self, ROW_BTN};
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            // "Only FT" transforms the data alone, so it needs no paths; the other
            // modes need at least one enabled path.
            let can_run = self.fit_mode == FitMode::OnlyFt || self.has_enabled_path();
            if widgets::primary(ui, "Run", ROW_BTN, can_run).clicked() {
                action = Some(FeffitAction::Run);
            }
            if widgets::action_enabled(ui, "Send to Plot Data", ROW_BTN, self.plot().is_some())
                .on_hover_text(format!(
                    "open Plot Data with this fit as {}, the quantity its files are drawn as",
                    self.space.fit_item().y_label()
                ))
                .clicked()
            {
                action = Some(FeffitAction::SendToPlotData);
            }
        });
        ui.horizontal_wrapped(|ui| {
            if widgets::action(ui, "Open log", ROW_BTN)
                .on_hover_text("show the last fit's full report")
                .clicked()
            {
                // Our equivalent of feffit.log is the full fit report.
                self.text_view = Some(TextView::Log);
            }
            if widgets::action(ui, "Load inp", ROW_BTN)
                .on_hover_text("import a UWXAFS feffit.inp (windows, variables, paths)")
                .clicked()
            {
                action = Some(FeffitAction::LoadInp);
            }
            if widgets::action(ui, "Load result", ROW_BTN).clicked() {
                action = Some(FeffitAction::LoadResult);
            }
            if widgets::action_enabled(ui, "Save result", ROW_BTN, self.result().is_some())
                .clicked()
            {
                action = Some(FeffitAction::SaveResult);
            }
        });

        // The ad-hoc text pop-up (loaded result file / log).
        let still_open = match &self.text_view {
            Some(TextView::Log) => text_window(ui, "feffit_text", "Feffit log", &self.log_text()),
            Some(TextView::File { name, text }) => {
                text_window(ui, "feffit_text", &format!("Loaded: {name}"), text)
            }
            None => false,
        };
        if !still_open {
            self.text_view = None;
        }

        action
    }
}

/// Render a titled, scrollable, monospace text pop-up. Returns whether the
/// window is still open (the user may have closed it via the title-bar ✕).
fn text_window(ui: &mut egui::Ui, id: &str, title: &str, body: &str) -> bool {
    let mut open = true;
    egui::Window::new(title)
        .id(egui::Id::unique(id))
        .open(&mut open)
        .resizable(true)
        .default_size([440.0, 340.0])
        .show(ui.ctx(), |ui| {
            egui::ScrollArea::both().show(ui, |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(body).monospace())
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
            });
        });
    open
}

/// What the user reads where a fit gives all or some of its variables no
/// uncertainty.
pub fn no_errors(res: &FeffitResult) -> Option<String> {
    if let Err(why) = &res.covar {
        return Some(format!("no uncertainties: {why}"));
    }
    if res.on_bound.is_empty() {
        return None;
    }
    let on = res.on_bound.join(", ");
    let mut why = format!(
        "no uncertainty for {on}: ended on the min or max; widen or clear it, or fix the variable"
    );
    if !res.without_effect.is_empty() {
        let lost = res.without_effect.join(", ");
        why.push_str(&format!(
            "; no uncertainty for {lost}: no effect with {on} on the min or max"
        ));
    }
    Some(why)
}

/// A statistics grid row.
fn stat_row(ui: &mut egui::Ui, label: &str, value: impl Into<Option<f64>>) {
    ui.label(label);
    ui.monospace(statistic(value, 5));
    ui.end_row();
}

/// The field of the number a parameter is held at or starts from.
fn value_field(value: &mut f64, kind: ParamKind, speed: f64) -> crate::widgets::NumberField<'_> {
    crate::widgets::number(value)
        .speed(speed)
        .custom_formatter(move |v, decimals| {
            let layout = egui::emath::format_with_decimals_in_range(v, decimals);
            match kind {
                ParamKind::Fixed => given(v, layout),
                _ => found(v, v, layout),
            }
        })
}

/// The min and max fields of the free variable `name`. A cleared field, shown
/// as ∞, is no bound on that side.
fn bounds_ui(ui: &mut egui::Ui, bounds: &mut Bounds, name: &str, speed: f64) {
    for (value, side, none) in [
        (&mut bounds.min, "min", f64::NEG_INFINITY),
        (&mut bounds.max, "max", f64::INFINITY),
    ] {
        ui.add(
            crate::widgets::number(value)
                .speed(speed)
                .custom_formatter(|v, decimals| match v {
                    f64::INFINITY => "∞".to_owned(),
                    f64::NEG_INFINITY => "-∞".to_owned(),
                    _ => given(v, egui::emath::format_with_decimals_in_range(v, decimals)),
                })
                .custom_parser(move |text| match text.trim() {
                    "" => Some(none),
                    t => t.replace('∞', "inf").parse().ok(),
                }),
        )
        .on_hover_text(format!("{name} {side}; clear it for no bound"));
    }
}

/// Combo box for choosing an FT window. Bare (no inline label) so it can sit in
/// a labelled grid cell of the "Head param." block.
fn window_combo(ui: &mut egui::Ui, salt: &str, win: &mut Window) -> egui::Response {
    egui::ComboBox::from_id_salt(salt)
        .selected_text(window_name(*win))
        .show_ui(ui, |ui| {
            for w in [
                Window::Hanning,
                Window::Fha,
                Window::Kaiser,
                Window::Bes,
                Window::Parzen,
                Window::Welch,
                Window::Sine,
                Window::Gaussian,
            ] {
                ui.selectable_value(win, w, window_name(w));
            }
        })
        .response
}

/// The variable-kind labels, in the original XAFSView's terminology: a refined
/// free variable is "guess" (larch `vary`), a held value is "set" (larch
/// `fixed`), and a constraint is "expr".
fn kind_name(k: ParamKind) -> &'static str {
    match k {
        ParamKind::Vary => "guess",
        ParamKind::Fixed => "set",
        ParamKind::Expr => "expr",
    }
}

/// A kind selector label — the tab's "guess" / "set" / "expr", or larch's
/// "vary" / "fixed" as MCP `set_params` spells them.
fn parse_kind(k: &str) -> Result<ParamKind, String> {
    match k.to_ascii_lowercase().as_str() {
        "guess" | "vary" => Ok(ParamKind::Vary),
        "set" | "fixed" => Ok(ParamKind::Fixed),
        "expr" => Ok(ParamKind::Expr),
        other => Err(format!("unknown kind {other:?}; one of guess, set, expr")),
    }
}

fn window_name(w: Window) -> &'static str {
    match w {
        Window::Hanning => "Hanning",
        Window::Fha => "Flat-Hanning",
        Window::Parzen => "Parzen",
        Window::Welch => "Welch",
        Window::Kaiser => "Kaiser",
        Window::Bes => "Kaiser (bes)",
        Window::Sine => "Sine",
        Window::Gaussian => "Gaussian",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_path_item_maps_keys_and_computes_reff_plus_delr() {
        let sp = SavedPath {
            number: 1,
            file: "feff0001.dat".to_owned(),
            reff: 2.50,
            params: vec![
                ("degen".to_owned(), 12.0, Some(1.5)),
                ("deltar".to_owned(), 0.03, Some(0.004)),
                ("sigma2".to_owned(), 0.009, None),
            ],
        };
        // A plain key returns that parameter's (value, stderr).
        assert_eq!(sp.item("degen"), (12.0, Some(1.5)));
        assert_eq!(sp.item("sigma2"), (0.009, None));
        // reff+Δr ("" key): reff offset by Δr's value, carrying Δr's stderr.
        let (v, e) = sp.item("");
        assert!((v - 2.53).abs() < 1e-12, "reff+delr value {v}");
        assert_eq!(e, Some(0.004));
        // A parameter not fitted reports the (0, 0) filler.
        assert_eq!(sp.item("e0"), (0.0, Some(0.0)));
    }

    use feffit::feffdat::FeffDatFile;
    use feffit::xasdata::{
        AutobkParams, ColumnFile, EnergyColumn, MonitorPolicy, MuSpec, PreEdgeParams, XasGroup,
        autobk_group, build_mu, normalize,
    };

    // Workspace fixtures: a real Cu mu(E) and the two first-shell Cu Feff paths.
    const CU_XMU: &str = include_str!("../../feffit/tests/data/cu.xmu");
    pub(super) const FEFF0001: &str = include_str!("../../feffit/tests/data/feff0001.dat");
    pub(super) const FEFF0002: &str = include_str!("../../feffit/tests/data/feff0002.dat");

    /// Reduce cu.xmu to (k, chi) the same way the Autobk tab does.
    pub(super) fn cu_kchi() -> (Vec<f64>, Vec<f64>) {
        let cf = ColumnFile::from_text(CU_XMU).expect("parse cu.xmu");
        let (energy, mu) = build_mu(
            &cf,
            &MuSpec::Raw {
                energy: EnergyColumn::guessed(0),
                mu: 1,
            },
            MonitorPolicy::AsRecorded,
        )
        .unwrap();
        let mut g = XasGroup::from_mu("cu", energy, mu);
        normalize(&mut g, &PreEdgeParams::default()).expect("normalize");
        autobk_group(&mut g, &AutobkParams::default(), 0.0).expect("autobk");
        (g.k.clone().unwrap(), g.chi.clone().unwrap())
    }

    fn feffit_ui_with_paths() -> FeffitUi {
        // The default mode is `NoFit` (forward preview); the fit tests want the
        // least-squares path, so opt this fixture into `Fit`.
        let mut ui = FeffitUi {
            fit_mode: FitMode::Fit,
            ..FeffitUi::default()
        };
        ui.add_path(
            "feff0001.dat".into(),
            FeffPath::new(FeffDatFile::parse(FEFF0001).unwrap()).unwrap(),
        );
        ui.add_path(
            "feff0002.dat".into(),
            FeffPath::new(FeffDatFile::parse(FEFF0002).unwrap()).unwrap(),
        );
        ui
    }

    #[test]
    fn parse_spec_classifies_const_vs_expr() {
        assert!(matches!(parse_spec("  1.5 "), Spec::Const(v) if (v - 1.5).abs() < 1e-12));
        assert!(matches!(parse_spec("0"), Spec::Const(v) if v == 0.0));
        assert!(matches!(parse_spec("amp"), Spec::Expr(s) if s == "amp"));
        assert!(matches!(parse_spec("alpha*reff"), Spec::Expr(s) if s == "alpha*reff"));
    }

    #[test]
    fn parse_user_funcs_extracts_set_definitions() {
        let text = "\
            %set hbar_c = 1973\n\
            %set drcorr = alpha*reff\n\
            % bkg = true\n\
            \n\
            %setx = 5\n\
            not a directive\n\
            %SET Caps_OK = 2.5\n";
        let fns = parse_user_funcs(text);
        assert_eq!(
            fns,
            vec![
                ("hbar_c".to_owned(), "1973".to_owned()),
                ("drcorr".to_owned(), "alpha*reff".to_owned()),
                ("Caps_OK".to_owned(), "2.5".to_owned()),
            ],
            "only well-formed %set lines are taken; comments and %setx are skipped"
        );
    }

    #[test]
    fn expression_valued_set_and_guess_are_imported() {
        let inp = parse_feffit_inp(
            "set a = 0.5\nset drcorr = 0.01 * reff\nguess b = 2 * a\nguess c = nowhere\n",
        );
        let mut ui = FeffitUi::default();
        let unresolved = ui.apply_inp(&inp).expect("a feffit.inp").unresolved;
        let row = |n: &str| ui.params.iter().find(|p| p.name == n).expect(n);
        assert!(matches!(row("a").kind, ParamKind::Fixed) && row("a").value == 0.5);
        assert!(matches!(row("drcorr").kind, ParamKind::Expr));
        assert_eq!(row("drcorr").expr, "0.01 * reff");
        assert!(matches!(row("b").kind, ParamKind::Vary) && row("b").value == 1.0);
        assert!(matches!(row("c").kind, ParamKind::Vary));
        assert_eq!(unresolved, vec!["c".to_owned()]);
    }

    #[test]
    fn a_feff_inp_is_refused_and_the_setup_kept() {
        let mut ui = feffit_ui_with_paths();
        let (params, paths) = (ui.params.len(), ui.paths.len());
        let feff = parse_feffit_inp(include_str!("../../feffit/tests/data/feff.inp"));
        assert!(ui.apply_inp(&feff).is_err());
        assert_eq!((ui.params.len(), ui.paths.len()), (params, paths));
    }

    #[test]
    fn an_imported_set_reading_reff_takes_each_paths_reff() {
        let (k, chi) = cu_kchi();
        let mut imported = FeffitUi::default();
        imported
            .apply_inp(&parse_feffit_inp("set drcorr = 0.01 * reff\n"))
            .expect("a feffit.inp");
        let mut ui = feffit_ui_with_paths();
        // drcorr replaces alpha*reff on every path, so alpha is no longer varied.
        ui.params.retain(|p| p.name != "alpha");
        ui.params.extend(imported.params);
        for row in &mut ui.paths {
            row.deltar = "drcorr".to_owned();
        }
        ui.run(&k, &chi).expect("the fit runs");
        let res = ui.result().expect("fit result");
        let deltar: Vec<f64> = res
            .path_params
            .iter()
            .filter(|p| p.name == "deltar")
            .map(|p| p.value)
            .collect();
        let want: Vec<f64> = ui
            .paths
            .iter()
            .map(|r| 0.01 * r.feff.0.feffdat().reff)
            .collect();
        assert_eq!(deltar, want);
    }

    #[test]
    fn bang_and_hash_comments_are_not_part_of_a_value() {
        let inp = parse_feffit_inp(
            "! header\n# header\nset s02 = 0.9  ! amplitude\nguess e0 = 1.5 # shift\n\
             path 1 feff0001.dat ! first shell\nsigma2 1 sig2 # mean-square\n\
             %set x = 2 ! note\n",
        );
        let vars: Vec<(&str, &str)> = inp
            .vars
            .iter()
            .map(|v| (v.name.as_str(), v.value.as_str()))
            .collect();
        assert_eq!(vars, [("s02", "0.9"), ("e0", "1.5")]);
        assert_eq!(inp.paths[0].file.as_deref(), Some("feff0001.dat"));
        assert_eq!(inp.paths[0].sigma2.as_deref(), Some("sig2"));
        assert_eq!(
            parse_user_funcs(&inp.user_funcs),
            [("x".to_owned(), "2".to_owned())]
        );
    }

    #[test]
    fn path_variables_keep_their_number_when_an_earlier_path_is_removed() {
        let mut ui = feffit_ui_with_paths();
        ui.paths.remove(0);
        assert!(matches!(ui.paths[0].to_pathspec().sigma2, Spec::Expr(ref s) if s == "sig2"));
        ui.add_path(
            "again".into(),
            FeffPath::new(FeffDatFile::parse(FEFF0001).unwrap()).unwrap(),
        );
        assert!(matches!(ui.paths[1].to_pathspec().sigma2, Spec::Expr(ref s) if s == "sig3"));
    }

    #[test]
    fn the_bytes_of_a_feff_file_are_held_once_however_its_paths_are_added() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../feffit/tests/data");
        let read = |file: &str| FeffPath::from_path(data.join(file)).unwrap();
        let inp = parse_feffit_inp("path 1 feff0001.dat\npath 2 feff0002.dat\n");
        let mut ui = FeffitUi::default();
        ui.apply_inp(&inp).expect("a feffit.inp");
        for ip in &inp.paths {
            let file = ip.file.clone().unwrap();
            ui.add_inp_path(file.clone(), read(&file), ip);
        }
        ui.add_path("dialog".into(), read("feff0001.dat"));
        ui.add_path_wired("mcp".into(), read("feff0002.dat"), PathWiring::default());
        let run = ui.model_inputs(true);
        let bytes: Vec<_> = (ui.paths.iter().chain(&run.paths))
            .map(|p| p.feff.0.file_bytes().unwrap())
            .collect();
        for (i, b) in bytes.iter().enumerate() {
            assert_eq!(b[..], *[FEFF0001, FEFF0002][i % 2].as_bytes(), "{i}");
            assert!(Arc::ptr_eq(b, bytes[i % 2]), "{i}");
        }
        assert_eq!(bytes.len(), 8);
    }

    #[test]
    fn a_variable_name_defined_twice_is_rejected() {
        let mut ui = feffit_ui_with_paths();
        ui.params.push(Numbered::new(ParamRow::var("sig1", 0.0047)));
        let err = ui
            .model_inputs(true)
            .fit_params()
            .expect_err("duplicate sig1 must be refused");
        assert!(err.contains("sig1"), "{err}");
    }

    #[test]
    fn an_imported_degen_line_replaces_the_files_degeneracy() {
        let inp =
            parse_feffit_inp("set n1 = 4\npath 1 feff0001.dat\ndegen 1 n1\npath 2 feff0002.dat\n");
        let mut ui = FeffitUi::default();
        ui.apply_inp(&inp).expect("a feffit.inp");
        for (ip, file) in inp.paths.iter().zip([FEFF0001, FEFF0002]) {
            ui.add_inp_path(
                ip.file.clone().unwrap(),
                FeffPath::new(FeffDatFile::parse(file).unwrap()).unwrap(),
                ip,
            );
        }
        assert!(matches!(ui.paths[0].to_pathspec().degen, Spec::Expr(ref s) if s == "n1"));
        let file_degen = FeffDatFile::parse(FEFF0002).unwrap().degen;
        assert!(matches!(ui.paths[1].to_pathspec().degen, Spec::Const(d) if d == file_degen));
    }

    #[test]
    fn imported_path_without_sigma2_keeps_the_inp_variable() {
        let inp = parse_feffit_inp("guess sig1 = 0.0047\npath 1 feff0001.dat\n");
        let mut ui = FeffitUi::default();
        ui.apply_inp(&inp).expect("a feffit.inp");
        ui.add_inp_path(
            "feff0001.dat".into(),
            FeffPath::new(FeffDatFile::parse(FEFF0001).unwrap()).unwrap(),
            &inp.paths[0],
        );
        let params = ui.model_inputs(true).fit_params().expect("no clash");
        assert_eq!(params.value("sig1"), Some(0.0047));
    }

    #[test]
    fn only_ft_resamples_data_that_is_off_the_transform_grid() {
        let chi_at = |k: f64| (2.0 * 2.5 * k).sin() * (-0.01 * k * k).exp();
        let only_ft = |k0: f64| {
            let k: Vec<f64> = (0..300).map(|i| k0 + 0.05 * i as f64).collect();
            let chi: Vec<f64> = k.iter().map(|&k| chi_at(k)).collect();
            let mut ui = FeffitUi::default();
            ui.run(&k, &chi).expect("only FT");
            ui.plot().unwrap().data.chir_re.clone()
        };
        let (on, off) = (only_ft(0.0), only_ft(0.05));
        let peak = on.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let worst = on
            .iter()
            .zip(&off)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max);
        assert!(worst < 1e-3 * peak, "χ(R) moved by {worst} (peak {peak})");
    }

    #[test]
    fn a_failed_run_leaves_no_earlier_fit_behind() {
        let (k, chi) = cu_kchi();
        let mut ui = feffit_ui_with_paths();
        ui.run(&k, &chi).expect("fit");
        for p in &mut ui.paths {
            p.enabled = false;
        }
        assert!(ui.run(&k, &chi).is_err());
        assert!(ui.plot().is_none() && ui.result().is_none());
    }

    #[test]
    fn non_ascii_lines_parse_without_panicking() {
        let text = "% 시료 주석\n한글 줄\n%set x = 1\n";
        assert_eq!(
            parse_user_funcs(text),
            vec![("x".to_owned(), "1".to_owned())]
        );
        assert_eq!(parse_feffit_inp(text).user_funcs, "%set x = 1\n");
    }

    #[test]
    fn seeded_path_wires_default_variables() {
        let row = PathRow::new(
            "p".into(),
            FeffPath::new(FeffDatFile::parse(FEFF0001).unwrap()).unwrap(),
            PathNumber::new(1).unwrap(),
        );
        let spec = row.to_pathspec();
        // Amplitude is the shared `amp` times the per-path N (fixed at 1); e0/Δr
        // wire to the shared globals; σ² is the per-path `sig1` variable.
        assert!(matches!(spec.s02, Spec::Expr(ref s) if s == "amp*N1"));
        assert!(matches!(spec.e0, Spec::Expr(ref s) if s == "del_e0"));
        assert!(matches!(spec.deltar, Spec::Expr(ref s) if s == "alpha*reff"));
        assert!(matches!(spec.sigma2, Spec::Expr(ref s) if s == "sig1"));
        // degen comes from the file as a constant; cumulants are off (constant 0).
        assert!(matches!(spec.degen, Spec::Const(_)));
        assert!(matches!(spec.third, Spec::Const(v) if v == 0.0));
        assert!(matches!(spec.fourth, Spec::Const(v) if v == 0.0));
    }

    #[test]
    fn per_path_sigma_uses_the_path_number() {
        // Path 2's σ² is a distinct variable `sig2`, so two paths refine
        // independent Debye-Waller factors.
        let row = PathRow::new(
            "p".into(),
            FeffPath::new(FeffDatFile::parse(FEFF0001).unwrap()).unwrap(),
            PathNumber::new(2).unwrap(),
        );
        let spec1 = row.to_pathspec();
        assert!(matches!(spec1.sigma2, Spec::Expr(ref s) if s == "sig2"));
        assert!(matches!(spec1.s02, Spec::Expr(ref s) if s == "amp*N2"));
    }

    #[test]
    fn disabled_local_becomes_a_constant_and_registers_no_variable() {
        let mut row = PathRow::new(
            "p".into(),
            FeffPath::new(FeffDatFile::parse(FEFF0001).unwrap()).unwrap(),
            PathNumber::new(1).unwrap(),
        );
        // Turn σ² off: it should fall back to its constant value, not `sig1`.
        row.locals[LOC_SIG].enabled = false;
        row.locals[LOC_SIG].value = 0.005;
        let spec = row.to_pathspec();
        assert!(matches!(spec.sigma2, Spec::Const(v) if (v - 0.005).abs() < 1e-12));
        assert!(
            !row.locals[LOC_SIG].registers(),
            "a disabled local registers no variable"
        );
        // An expression local references existing variables, so also registers none.
        row.locals[LOC_SIG] = PathLocal {
            kind: ParamKind::Expr,
            expr: "sigm_mcm".into(),
            ..PathLocal::guess(0.0)
        };
        assert!(matches!(row.to_pathspec().sigma2, Spec::Expr(ref s) if s == "sigm_mcm"));
        assert!(!row.locals[LOC_SIG].registers());
    }

    #[test]
    fn config_clone_copies_config_and_fits_independently() {
        let (k, chi) = cu_kchi();
        let mut template = feffit_ui_with_paths();
        template.run(&k, &chi).expect("template fit");
        assert!(template.result().is_some());

        // The clone carries the configuration (enabled paths) but no result.
        let mut copy = template.config_clone();
        assert!(copy.result().is_none(), "clone must not copy the result");
        assert!(copy.has_enabled_path(), "clone must copy the paths");

        // It fits on its own, and — same config, same data — matches the template
        // (this is exactly the per-group batch's independent-fit guarantee).
        copy.run(&k, &chi).expect("clone fit");
        let a = template.result().unwrap();
        let b = copy.result().unwrap();
        assert_eq!(a.nvarys, b.nvarys);
        assert!(
            (a.rfactor - b.rfactor).abs() < 1e-9,
            "independent fit of the same config diverged: {} vs {}",
            a.rfactor,
            b.rfactor
        );
    }

    #[test]
    fn stale_badge_tracks_input_edits_since_the_fit() {
        let (k, chi) = cu_kchi();
        let mut ui = feffit_ui_with_paths();
        assert!(!ui.result_is_stale(), "no result yet — nothing to be stale");
        ui.run(&k, &chi).expect("fit");
        assert!(ui.result().is_some());
        assert!(!ui.result_is_stale(), "a fresh fit is not stale");

        // A variable edit marks the shown result stale; reverting clears it.
        let old = ui.params[0].value;
        ui.params[0].value = old + 0.1;
        assert!(
            ui.result_is_stale(),
            "param edit must mark the result stale"
        );
        ui.params[0].value = old;
        assert!(
            !ui.result_is_stale(),
            "reverting the edit restores freshness"
        );

        // A transform edit counts, and a re-run clears the badge.
        ui.ft.kmin += 0.5;
        assert!(ui.result_is_stale(), "transform edit must mark it stale");
        ui.run(&k, &chi).expect("refit");
        assert!(!ui.result_is_stale(), "re-running clears the badge");

        // Plot-view selection changes do NOT invalidate the fit.
        ui.space = PlotSpace::Q;
        ui.part = PlotPart::Re;
        assert!(!ui.result_is_stale(), "view changes are not fit inputs");

        // Path edits count: disabling the path invalidates the shown result.
        ui.paths[0].enabled = false;
        assert!(ui.result_is_stale(), "path edit must mark the result stale");
    }

    #[test]
    fn adopt_run_carries_result_and_freshness_from_the_fitted_clone() {
        let (k, chi) = cu_kchi();
        let mut editor = feffit_ui_with_paths();
        // The background-job flow: the fit runs on a config clone, the editor
        // adopts the outcome. Unedited editor → the adopted result is fresh.
        let mut worker = editor.config_clone();
        worker.run(&k, &chi).expect("fit");
        editor.adopt_run(worker);
        assert!(editor.result().is_some(), "adopt carries the result");
        assert!(!editor.result_is_stale(), "same config → fresh");

        // An edit made *while* the job ran: the adopted result shows stale.
        let mut worker = editor.config_clone();
        worker.run(&k, &chi).expect("fit");
        editor.params[0].value += 0.1;
        editor.adopt_run(worker);
        assert!(editor.result_is_stale(), "edited during the fit → stale");
    }

    #[test]
    fn run_errors_without_paths() {
        // A path-requiring mode (the default "Only FT" transforms data alone).
        let mut ui = FeffitUi {
            fit_mode: FitMode::Fit,
            ..FeffitUi::default()
        };
        let (k, chi) = cu_kchi();
        assert!(ui.run(&k, &chi).is_err(), "no paths must error");
    }

    #[test]
    fn run_errors_without_chi() {
        let mut ui = feffit_ui_with_paths();
        assert!(ui.run(&[], &[]).is_err(), "empty chi must error");
    }

    #[test]
    fn run_fits_cu_first_shell() {
        let (k, chi) = cu_kchi();
        let mut ui = feffit_ui_with_paths();
        let msg = ui.run(&k, &chi).expect("fit should run");
        assert!(msg.contains("χ²ᵣ"), "status summarizes the fit: {msg}");

        let res = ui.result().expect("result stored");
        assert!(
            (1..=4).contains(&res.info),
            "MINPACK should report success (info 1-4), got {}",
            res.info
        );
        // Shared amp/del_e0/alpha plus a per-path σ² for each of the two paths
        // (sig1, sig2); the per-path N1/N2 are fixed, so 5 vary.
        assert_eq!(
            res.nvarys, 5,
            "amp, del_e0, alpha + per-path sig1, sig2 all vary"
        );
        assert!(
            res.rfactor.is_finite() && res.rfactor < 0.5,
            "R={}",
            res.rfactor
        );
        assert!(res.chi2_reduced.is_some_and(f64::is_finite));

        // The shared globals and both per-path σ² must appear in the best-fit table.
        for name in ["amp", "del_e0", "alpha", "sig1", "sig2"] {
            assert!(
                res.best.iter().any(|b| b.name == name),
                "missing best-fit var {name}"
            );
        }
        // amp (S0²) should land in a physical range for Cu.
        let amp = res.best.iter().find(|b| b.name == "amp").unwrap().value;
        assert!(
            (0.3..1.5).contains(&amp),
            "amp out of physical range: {amp}"
        );

        // Plot arrays populated and co-indexed in R-space.
        let plot = ui.plot().expect("plot stored");
        assert!(!plot.data.r.is_empty());
        assert_eq!(plot.data.r.len(), plot.data.chir_mag.len());
        assert_eq!(plot.model.r.len(), plot.model.chir_mag.len());
        assert_eq!(plot.data_k.len(), plot.model_chi.len());
        assert!(plot.has_model, "Fit mode carries a model");
    }

    #[test]
    fn bounds_hold_global_and_per_path_variables() {
        let (k, chi) = cu_kchi();
        let mut ui = feffit_ui_with_paths();
        let best = |ui: &FeffitUi, name: &str| {
            let res = ui.result().expect("a fit ran");
            res.best.iter().find(|b| b.name == name).unwrap().value
        };
        ui.run(&k, &chi).expect("free fit");
        let (amp_max, sig1_min) = (best(&ui, "amp") - 0.1, best(&ui, "sig1") + 0.002);
        ui.params
            .iter_mut()
            .find(|r| r.name == "amp")
            .unwrap()
            .bounds
            .max = amp_max;
        let path1 = ui.paths.iter_mut().find(|p| p.number.get() == 1).unwrap();
        assert_eq!(path1.local_name(LOC_SIG), "sig1");
        path1.locals[LOC_SIG].bounds.min = sig1_min;
        let said = ui.run(&k, &chi).expect("bounded fit");
        for text in [said, ui.report_for(ReportKind::FitValues)] {
            let why = "no uncertainty for amp, sig1: ended on the min or max;";
            assert!(text.contains(why), "{text}");
        }
        let pairs = ui.report_for(ReportKind::Correlations);
        let of_pairs = pairs.lines().filter(|l| l.contains(" = "));
        let of_pairs: Vec<&str> = of_pairs.collect();
        assert_eq!(of_pairs.len(), 3, "{pairs}");
        let held = |l: &&str| l.contains("amp") || l.contains("sig1");
        assert!(!of_pairs.iter().any(held), "{pairs}");
        let (amp, sig1) = (best(&ui, "amp"), best(&ui, "sig1"));
        assert!(
            amp <= amp_max && amp > amp_max - 0.01,
            "amp {amp}, max {amp_max}"
        );
        assert!(
            sig1 >= sig1_min && sig1 < sig1_min + 1e-4,
            "sig1 {sig1}, min {sig1_min}"
        );

        let row = ui.params.iter_mut().find(|r| r.name == "amp").unwrap();
        row.bounds = Bounds { min: 0.5, max: 0.5 };
        let err = ui
            .model_inputs(true)
            .fit_params()
            .expect_err("min == max leaves nothing to fit");
        assert!(err.contains("'amp'"), "{err}");
    }

    #[test]
    fn default_mode_is_only_ft() {
        // The original XAFSView's "Fit" dropdown opens on "Only FT".
        assert_eq!(FeffitUi::default().fit_mode, FitMode::OnlyFt);
    }

    #[test]
    fn no_fit_forward_model_without_optimising() {
        let (k, chi) = cu_kchi();
        let mut ui = feffit_ui_with_paths();
        ui.fit_mode = FitMode::NoFit;
        let msg = ui.run(&k, &chi).expect("no-fit eval should run");
        assert!(msg.starts_with("No fit"), "status names the mode: {msg}");
        // No optimisation → no statistics, but a model is built and plotted.
        assert!(ui.result().is_none(), "no fit must not produce a result");
        let plot = ui.plot().expect("forward model plotted");
        assert!(plot.has_model, "no fit carries a forward model");
        assert_eq!(plot.data_k.len(), plot.model_chi.len());
        assert!(!plot.model.r.is_empty());
    }

    #[test]
    fn only_ft_transforms_data_without_paths() {
        let (k, chi) = cu_kchi();
        // No paths added — "Only FT" must still run (it transforms the data alone).
        let mut ui = FeffitUi {
            fit_mode: FitMode::OnlyFt,
            ..FeffitUi::default()
        };
        let msg = ui.run(&k, &chi).expect("only-FT should run without paths");
        assert!(msg.starts_with("Only FT"), "status names the mode: {msg}");
        assert!(ui.result().is_none(), "only FT produces no fit result");
        let plot = ui.plot().expect("data transform plotted");
        assert!(!plot.has_model, "only FT has no model");
        assert!(plot.model_chi.is_empty(), "only FT has no model chi");
        assert!(!plot.data.r.is_empty(), "data was transformed to R-space");
        assert_eq!(plot.data.r.len(), plot.data.chir_mag.len());
    }

    #[test]
    fn a_k_column_that_is_not_finite_and_ascending_is_refused() {
        let (k, chi) = cu_kchi();
        let mut ui = FeffitUi {
            fit_mode: FitMode::OnlyFt,
            ..FeffitUi::default()
        };
        let mut nan = k.clone();
        nan[5] = f64::NAN;
        let mut descending = k.clone();
        descending.reverse();
        for bad in [nan, descending] {
            let err = ui.run(&bad, &chi).expect_err("bad k must be refused");
            assert!(err.contains("finite and ascending"), "{err}");
        }
        let mut repeated = k.clone();
        repeated[6] = repeated[5];
        ui.run(&repeated, &chi)
            .expect("a repeated k is still ascending");
    }

    #[test]
    fn output_files_always_has_the_data_and_the_fit_only_with_a_model() {
        let (k, chi) = cu_kchi();

        // No model ("Only FT"): the three data files write, no .fit.
        let mut ft = FeffitUi {
            fit_mode: FitMode::OnlyFt,
            ..FeffitUi::default()
        };
        ft.run(&k, &chi).expect("only-FT runs");
        let g = XasGroup::from_chi("g", k.clone(), chi.clone());
        let files = ft.plot().unwrap().output_files(&g).unwrap();
        assert_eq!(
            files.map(|f| f.is_some()),
            [true, true, true, false, false, false],
            "FT-only persists the three data files only"
        );

        // A model present (No-fit forward eval): the three .fit files are added.
        let mut fit = feffit_ui_with_paths();
        fit.fit_mode = FitMode::NoFit;
        fit.run(&k, &chi).expect("no-fit eval runs");
        let files = fit.plot().unwrap().output_files(&g).unwrap();
        assert!(
            files.iter().all(Option::is_some),
            "a fitted model adds the three .fit files"
        );
    }

    #[test]
    fn kq_series_pairs_k_and_q_curves() {
        let (k, chi) = cu_kchi();
        let mut ui = feffit_ui_with_paths();
        ui.run(&k, &chi).expect("fit");
        let plot = ui.plot().expect("plot stored");
        let ((kx, kd, km), (qx, qd, qm)) = plot.kq_series(PlotPart::Mag);
        assert!(!kx.is_empty() && !qx.is_empty(), "both halves present");
        assert_eq!(kx.len(), kd.len());
        assert_eq!(kx.len(), km.len());
        assert_eq!(qx.len(), qd.len());
        assert_eq!(qx.len(), qm.len());
    }

    #[test]
    fn report_for_needs_a_fit_except_fix_values() {
        let ui = FeffitUi::default();
        // Fix values read the parameter table — available without a fit.
        assert!(
            ui.report_for(ReportKind::FixValues)
                .contains("Fixed variables"),
            "fix values render without a fit"
        );
        for kind in [
            ReportKind::FitValues,
            ReportKind::Correlations,
            ReportKind::PathSumm,
            ReportKind::ResultsSumm,
            ReportKind::FeffitSumm,
        ] {
            assert!(
                ui.report_for(kind).contains("Run a fit first"),
                "{} should require a fit",
                kind.title()
            );
        }
    }

    #[test]
    fn report_for_after_fit_has_sections() {
        let (k, chi) = cu_kchi();
        let mut ui = feffit_ui_with_paths();
        ui.run(&k, &chi).expect("fit");
        assert!(
            ui.report_for(ReportKind::FitValues).contains("amp"),
            "fit values list the varied parameters"
        );
        assert!(
            ui.report_for(ReportKind::ResultsSumm)
                .contains("reduced chi^2"),
            "results summary carries the statistics"
        );
        assert!(
            ui.report_for(ReportKind::PathSumm).contains("path "),
            "path summary groups by path"
        );
        assert!(
            ui.report_for(ReportKind::Correlations)
                .contains("Correlations"),
            "correlations report has a header"
        );
    }

    const INP_SAMPLE: &str = r#"%%  feffit.inp
 title  = C:\XAFSView\Feffit\Dummy67.chi    % output
 data   = C:\XAFSView\Autobk\Dummy67k.chi   % input
 Nofit = false
   rmin    = 1.00  rmax    = 3.50  dr   = 0.20
   kmin    = 3.00  kmax    = 12.00  dk   = 0.50
   iwindo  = 1
   kweight = 3
 end
%set  hbar_c = 1973
   set           s02 =       0.901940
%   guess             temp =       0.000000
      guess      e1      =      1.58952200
      guess      delr1      =      -0.00658600
      set      N1      =      1.00000000
      guess      sig1      =      0.00470500
        path    1       ..\Feff8\feff0001.dat
        Id      1       -, r=0.0000, amp=0.0, deg=0, nleg=0
        e0      1       e1
        delR    1       delr1
        s02     1       s02 * N1
        sigma2  1       sig1
        path    2       ..\Feff8\feff0002.dat
        e0      2       e1
        delR    2       delr2
        s02     2       s02 * N1
        sigma2  2       sig2
"#;

    #[test]
    fn parse_feffit_inp_extracts_windows_vars_and_active_paths() {
        let inp = parse_feffit_inp(INP_SAMPLE);

        // Window parameters (multiple `key = value` per line).
        assert_eq!(inp.kmin, Some(3.0));
        assert_eq!(inp.kmax, Some(12.0));
        assert_eq!(inp.dk, Some(0.5));
        assert_eq!(inp.rmin, Some(1.0));
        assert_eq!(inp.rmax, Some(3.5));
        assert_eq!(inp.dr, Some(0.2));
        assert_eq!(inp.kweight, Some(3));
        assert_eq!(inp.iwindo, Some(1));
        assert_eq!(inp.nofit, Some(false));

        // `%set` is a user function, not a comment.
        assert!(inp.user_funcs.contains("hbar_c"));

        // set → fixed, guess → free; the `%`-commented `temp` is skipped.
        assert!(
            inp.vars
                .iter()
                .any(|v| v.name == "s02" && !v.guess && v.value == "0.901940"),
            "set s02 is a fixed variable"
        );
        assert!(
            inp.vars.iter().any(|v| v.name == "e1" && v.guess),
            "guess e1 is a free variable"
        );
        assert!(
            inp.vars.iter().any(|v| v.name == "N1" && !v.guess),
            "set N1 is a fixed variable"
        );
        assert!(
            !inp.vars.iter().any(|v| v.name == "temp"),
            "the %-commented guess is disabled"
        );

        // Two path entries, sorted by number, with their expression overrides.
        assert_eq!(inp.paths.len(), 2);
        assert_eq!(inp.paths[0].number.get(), 1);
        assert!(inp.paths[0].file.as_ref().unwrap().contains("feff0001.dat"));
        assert_eq!(inp.paths[0].e0.as_deref(), Some("e1"));
        assert_eq!(inp.paths[0].deltar.as_deref(), Some("delr1"));
        assert_eq!(inp.paths[0].s02.as_deref(), Some("s02 * N1"));
        assert_eq!(inp.paths[0].sigma2.as_deref(), Some("sig1"));
        assert_eq!(inp.paths[1].number.get(), 2);
        assert!(inp.paths[1].file.as_ref().unwrap().contains("feff0002.dat"));
        assert_eq!(inp.paths[1].deltar.as_deref(), Some("delr2"));
    }

    #[test]
    fn apply_inp_replaces_windows_mode_and_variables() {
        let inp = parse_feffit_inp(INP_SAMPLE);
        let mut ui = FeffitUi::default();
        ui.apply_inp(&inp).expect("a feffit.inp");

        assert_eq!(ui.fit_mode, FitMode::Fit, "Nofit=false → Fit mode");
        assert_eq!(ui.ft.kmin, 3.0);
        assert_eq!(ui.ft.rmax, 3.5);
        assert_eq!(ui.ft.kweight, 3);
        // Variables become parameter rows (set→Fixed, guess→Vary); paths are
        // cleared for the app to reload from the `.dat` files.
        assert!(
            ui.params
                .iter()
                .any(|p| p.name == "e1" && p.kind == ParamKind::Vary)
        );
        assert!(
            ui.params
                .iter()
                .any(|p| p.name == "s02" && p.kind == ParamKind::Fixed)
        );
        assert!(ui.paths.is_empty(), "paths cleared for app-side reload");
    }

    #[test]
    fn drawing_the_tab_leaves_a_window_outside_the_fields_ranges() {
        let mut fit = FeffitUi::default();
        fit.ft.kmax = 22.0;
        let mut h = egui_kittest::Harness::new_ui_state(
            |ui, f: &mut FeffitUi| {
                f.controls(ui, &mut false, false, None, None);
            },
            fit,
        );
        h.run();
        assert_eq!(h.state().ft.kmax, 22.0);
    }

    #[test]
    fn add_inp_path_keeps_the_inp_expressions() {
        // The `.inp` carries its own per-path variables (e1/delr1/sig1, amplitude
        // `s02 * N1`); add_inp_path must preserve those expressions verbatim
        // rather than substitute the default amp·N / per-path locals.
        let inp = parse_feffit_inp(INP_SAMPLE);
        let mut ui = FeffitUi::default();
        ui.apply_inp(&inp).expect("a feffit.inp");
        ui.add_inp_path(
            "feff0001.dat".into(),
            FeffPath::new(FeffDatFile::parse(FEFF0001).unwrap()).unwrap(),
            &inp.paths[0],
        );
        let spec = ui.paths[0].to_pathspec();
        assert!(matches!(spec.e0, Spec::Expr(ref s) if s == "e1"));
        assert!(matches!(spec.deltar, Spec::Expr(ref s) if s == "delr1"));
        assert!(matches!(spec.s02, Spec::Expr(ref s) if s == "s02 * N1"));
        assert!(matches!(spec.sigma2, Spec::Expr(ref s) if s == "sig1"));
        // The amplitude override disables the unused N local (no stray variable).
        assert!(
            !ui.paths[0].locals[LOC_N].registers(),
            "the .inp drives amplitude, so N registers nothing"
        );
    }

    #[test]
    fn an_imported_path_without_e0_delr_s02_lines_takes_feffit_defaults() {
        let inp = parse_feffit_inp(
            "Nofit = false\nguess sig1 = 0.004\nset N1 = 12\n\
             path 1 feff0001.dat\nsigma2 1 sig1\n",
        );
        let mut ui = FeffitUi::default();
        ui.apply_inp(&inp).expect("a feffit.inp");
        ui.add_inp_path(
            "feff0001.dat".into(),
            FeffPath::new(FeffDatFile::parse(FEFF0001).unwrap()).unwrap(),
            &inp.paths[0],
        );
        let spec = ui.paths[0].to_pathspec();
        for (name, got, want) in [
            ("e0", &spec.e0, 0.0),
            ("ei", &spec.ei, 0.0),
            ("deltar", &spec.deltar, 0.0),
            ("s02", &spec.s02, 1.0),
        ] {
            assert!(matches!(got, Spec::Const(v) if *v == want), "{name}");
        }
        let (k, chi) = cu_kchi();
        ui.run(&k, &chi)
            .expect("the .inp alone defines every name the fit reads");
    }

    #[test]
    fn adopt_fit_as_guess_updates_vary_values_and_undo_reverts() {
        let vary_values = |ui: &FeffitUi| -> Vec<(String, f64)> {
            ui.params
                .iter()
                .filter(|r| r.kind == ParamKind::Vary)
                .map(|r| (r.name.clone(), r.value))
                .collect()
        };

        let (k, chi) = cu_kchi();
        let mut ui = feffit_ui_with_paths();
        let before = vary_values(&ui);
        ui.run(&k, &chi).expect("fit");

        let updated = ui.adopt_fit_as_guess();
        assert!(
            updated > 0,
            "at least one vary variable adopted a best-fit value"
        );
        assert_ne!(
            before,
            vary_values(&ui),
            "guesses changed after adopting the fit"
        );

        assert!(ui.undo_guess(), "undo restores the snapshot");
        assert_eq!(
            before,
            vary_values(&ui),
            "undo brings back the starting guesses"
        );
        assert!(!ui.undo_guess(), "no snapshot left after undo");
    }

    #[test]
    fn adopt_fit_as_guess_covers_per_path_variables() {
        let (k, chi) = cu_kchi();
        let mut ui = feffit_ui_with_paths();
        let start = ui.paths[0].locals[LOC_SIG].value;
        ui.run(&k, &chi).expect("fit");
        let best = ui
            .result()
            .unwrap()
            .best
            .iter()
            .find(|b| b.name == "sig1")
            .unwrap()
            .value;
        assert!(ui.adopt_fit_as_guess() > 0);
        assert_eq!(ui.paths[0].locals[LOC_SIG].value, best);
        ui.params
            .push(Numbered::new(ParamRow::var("added_after", 1.0)));
        assert!(ui.undo_guess());
        assert_eq!(ui.paths[0].locals[LOC_SIG].value, start);
        assert!(
            ui.params.iter().any(|r| r.name == "added_after"),
            "undo keeps later rows"
        );
    }

    #[test]
    fn load_inp_leaves_nothing_to_undo() {
        let (k, chi) = cu_kchi();
        let mut ui = feffit_ui_with_paths();
        ui.run(&k, &chi).expect("fit");
        let adopted: Vec<String> = ui
            .result()
            .expect("fit result")
            .best
            .iter()
            .map(|b| b.name.clone())
            .collect();
        assert!(ui.adopt_fit_as_guess() > 0);
        let inp: String = adopted
            .iter()
            .map(|n| format!("guess {n} = 0.75\n"))
            .collect();
        ui.apply_inp(&parse_feffit_inp(&inp)).expect("a feffit.inp");
        assert!(
            !ui.undo_guess(),
            "the imported values have no guess to undo"
        );
        assert!(ui.params.iter().all(|r| r.value == 0.75));
    }

    #[test]
    fn set_path_edits_the_row_in_place_and_validates() {
        let mut ui = feffit_ui_with_paths();
        let local = |kind: &str, value: Option<f64>, expr: Option<&str>| crate::mcp::PathLocalArg {
            enabled: Some(true),
            kind: Some(kind.into()),
            value: value.map(Into::into),
            expr: expr.map(String::from),
        };
        let mut a = crate::mcp::SetPathArgs {
            index: 1.into(),
            init: None,
            enabled: Some(false),
            select: Some(true),
            n: Some(local("set", Some(2.0), None)),
            sigma2: Some(local("expr", None, Some("sig1*1.5"))),
            third: None,
            fourth: None,
            degen: None,
            e0: Some("del_e0+1".into()),
            ei: None,
            deltar: None,
            s02: Some("0.8".into()),
        };
        let text = ui.apply_mcp_path(&a).unwrap();
        assert!(
            text.starts_with("index 1: path 2 \"feff0002.dat\""),
            "{text}"
        );
        assert!(text.contains("enabled = false, selected = true"), "{text}");
        assert!(text.contains("N2: on  set 2"), "{text}");
        assert!(text.contains("sig2: on  expr \"sig1*1.5\""), "{text}");
        assert!(
            text.contains("e0 = del_e0+1") && text.contains("s02 = 0.8"),
            "{text}"
        );
        assert_eq!(ui.selected_path, 1);
        assert!(!ui.paths[1].enabled);
        assert!(ui.paths[1].locals[LOC_N].kind == ParamKind::Fixed);

        // "" drops the s02 override; Init restores the starter wiring.
        a.s02 = Some(String::new());
        a.init = Some(true);
        a.n = None;
        a.sigma2 = None;
        a.e0 = None;
        let text = ui.apply_mcp_path(&a).unwrap();
        assert!(
            text.contains("e0 = del_e0;") && text.contains("amp·N (derived)"),
            "{text}"
        );

        // A bad kind is refused before anything is written.
        a.init = None;
        a.third = Some(local("free", Some(0.0), None));
        let before = ui.paths[1].clone();
        assert!(ui.apply_mcp_path(&a).unwrap_err().contains("unknown kind"));
        let after = &ui.paths[1];
        assert!(
            after.locals == before.locals
                && after.enabled == before.enabled
                && after.e0 == before.e0
                && after.s02_override == before.s02_override,
            "nothing applied on a refused call"
        );
        a.third = Some(local("expr", None, None));
        assert!(
            ui.apply_mcp_path(&a)
                .unwrap_err()
                .contains("needs an expression")
        );
        a.index = 7.into();
        assert!(ui.apply_mcp_path(&a).unwrap_err().contains("out of range"));
    }

    #[test]
    fn undo_after_a_path_removal_reverts_the_remaining_paths() {
        // A path's variables are named by its number, so removing another path
        // leaves them revertible.
        let (k, chi) = cu_kchi();
        let mut ui = feffit_ui_with_paths();
        let start = ui.paths[1].locals[LOC_SIG].value;
        ui.run(&k, &chi).expect("fit");
        assert!(ui.adopt_fit_as_guess() > 0);
        assert_ne!(ui.paths[1].locals[LOC_SIG].value, start);
        ui.remove_path(0);
        assert!(ui.undo_guess());
        assert_eq!(ui.paths[0].locals[LOC_SIG].value, start);
    }

    #[test]
    fn adopt_fit_as_guess_without_a_result_is_a_noop() {
        let mut ui = FeffitUi::default();
        assert_eq!(ui.adopt_fit_as_guess(), 0);
        assert!(!ui.undo_guess(), "no snapshot recorded without a fit");
    }

    #[test]
    fn range_window_maps_space_to_the_k_or_r_bounds() {
        let mut ui = FeffitUi::default();
        // The default graph is R-space → the reverse R-window (rmin/rmax); a
        // band drag writes straight back onto those bounds.
        assert_eq!(ui.range_window(), (ui.ft.rmin, ui.ft.rmax));
        ui.set_range_window(1.1, 3.3);
        assert_eq!((ui.ft.rmin, ui.ft.rmax), (1.1, 3.3));
        // k / q / K+Q graphs → the forward k-window (kmin/kmax).
        for space in [PlotSpace::K, PlotSpace::Q, PlotSpace::KQ] {
            ui.space = space;
            assert_eq!(ui.range_window(), (ui.ft.kmin, ui.ft.kmax));
            ui.set_range_window(2.5, 12.5);
            assert_eq!((ui.ft.kmin, ui.ft.kmax), (2.5, 12.5));
        }
        // Writing the k-window must leave the earlier R-window untouched.
        assert_eq!((ui.ft.rmin, ui.ft.rmax), (1.1, 3.3));
        // A drag past a field's range stops at it, as typing does.
        assert!(ui.set_range_window(1.0, 30.0));
        assert_eq!((ui.ft.kmin, ui.ft.kmax), (1.0, *KMAX.range.end()));
        assert!(!ui.set_range_window(7.0, 7.0), "a window without width");
    }

    #[test]
    fn standard_vars_cover_the_shared_wiring() {
        // The "Add ▾" menu offers the shared global variables the default path
        // wiring references; σ² is per-path now, not a global.
        let offered: Vec<&str> = STANDARD_VARS.iter().map(|(n, _, _)| *n).collect();
        let row = PathRow::new(
            "p".into(),
            FeffPath::new(FeffDatFile::parse(FEFF0001).unwrap()).unwrap(),
            PathNumber::new(1).unwrap(),
        );
        let spec = row.to_pathspec();
        let wiring = format!("{:?} {:?} {:?}", spec.s02, spec.e0, spec.deltar);
        for needed in ["amp", "del_e0", "alpha"] {
            assert!(offered.contains(&needed), "Add menu offers {needed}");
            assert!(
                wiring.contains(needed),
                "default path wiring references {needed}"
            );
        }
        assert!(
            !offered.contains(&"sig2"),
            "σ² is a per-path local, not a global"
        );
        // The default variable seed is exactly the three shared params (in order).
        let ui = FeffitUi::default();
        let seeded: Vec<&str> = ui.params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(seeded, ["amp", "del_e0", "alpha"]);
    }

    #[test]
    fn saved_paths_number_and_carry_fitted_items() {
        let (k, chi) = cu_kchi();
        let mut ui = feffit_ui_with_paths();
        ui.run(&k, &chi).expect("fit should run");

        let last = ui.last_run.as_ref().unwrap();
        let saved = last.inputs.saved_paths(&last.ran);
        assert_eq!(saved.len(), 2, "both enabled paths are saved");
        assert_eq!(saved[0].number, 1);
        assert_eq!(saved[1].number, 2);
        for sp in &saved {
            assert!(
                sp.reff > 0.0,
                "reff carried from the feff file: {}",
                sp.reff
            );
            // The standard wiring fits degen, Δr, and σ² on each path.
            let (degen, _) = sp.item("degen");
            assert!(degen > 0.0, "degen present: {degen}");
            let (delr, _) = sp.item("deltar");
            // reff+Δr is the bond distance: reff offset by the fitted Δr.
            let (bond, _) = sp.item("");
            assert!(
                (bond - (sp.reff + delr)).abs() < 1e-9,
                "reff+delr = reff + Δr: {bond} vs {}",
                sp.reff + delr
            );
        }
    }
}
