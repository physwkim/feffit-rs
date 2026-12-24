//! End-to-end `feffit()`: wire the global [`Parameters`], the per-path
//! parameter expressions, the [`DataSet`] residual core, and the MINPACK
//! Levenberg-Marquardt minimiser ([`lm`](crate::lm)) into a single fit, then compute the
//! fit statistics. Port of `larch.xafs.feffit.feffit()`.
//!
//! Each path parameter (`degen`, `s02`, `e0`, `ei`, `deltar`, `sigma2`,
//! `third`, `fourth`) is either a constant or an expression over the global
//! parameters augmented with path-local symbols (`reff`, `nleg`, `degen`,
//! `rmass`, `rnorman`, `gam_ch`, `rs_int`, `vint`, `vmu`, `vfermi`) and the
//! path-bound σ² helpers `sigma2_eins(t, theta)` / `sigma2_debye(t, theta)`
//! (bound to the path geometry through a [`crate::params::FuncCtx`]).
//! A global expression parameter that reads any of these, directly or through
//! another expression parameter, is a per-path definition: it has no global
//! value and is evaluated once per path, before that path's expressions.
//! No parameter may take a path-local symbol's name.

use std::collections::{HashMap, HashSet};

use crate::digits::statistic;
use crate::feffdat::{FeffDatFile, KGrid, PathParams, gnxas, sigma2_debye, sigma2_eins};
use crate::lm::{LmfitConfig, NoSpread, Spread, bounded_leastsq};
use crate::params::{Expr, ExprError, FuncCtx, ParamError, Parameters, parse};

use crate::dataset::DataSet;
use crate::number;
use crate::transform::FitSpace;

/// A path-parameter value: a fixed number or an expression string.
#[derive(Debug, Clone)]
pub enum Spec {
    /// A fixed numeric value.
    Const(f64),
    /// An expression over the global parameters and path-local symbols.
    Expr(String),
}

/// The eight path-parameter specs for one path (larch `PATH_PARS`).
#[derive(Debug, Clone)]
pub struct PathSpec {
    pub degen: Spec,
    pub s02: Spec,
    pub e0: Spec,
    pub ei: Spec,
    pub deltar: Spec,
    pub sigma2: Spec,
    pub third: Spec,
    pub fourth: Spec,
}

impl PathSpec {
    /// larch defaults: `degen` from the file, `s02 = 1`, the rest `0`.
    pub fn defaults(file_degen: f64) -> Self {
        PathSpec {
            degen: Spec::Const(file_degen),
            s02: Spec::Const(1.0),
            e0: Spec::Const(0.0),
            ei: Spec::Const(0.0),
            deltar: Spec::Const(0.0),
            sigma2: Spec::Const(0.0),
            third: Spec::Const(0.0),
            fourth: Spec::Const(0.0),
        }
    }
}

/// A dataset plus the parameter specs for each of its paths and the dataset's
/// explicit `epsilon_k` (or `None` to estimate it from high-R noise).
pub struct FitDataSet {
    pub dataset: DataSet,
    /// `specs[i]` describes `dataset.paths[i]`.
    pub specs: Vec<PathSpec>,
    pub epsilon_k: Option<f64>,
}

/// One fit variable's best-fit value and (rescaled) 1-sigma uncertainty.
#[derive(Debug, Clone)]
pub struct Best {
    pub name: String,
    pub value: f64,
    /// `None` where [`FeffitResult::covar`] gives none, for a value that ended
    /// on its bound ([`FeffitResult::on_bound`]) or follows from such values
    /// alone, for one [`FeffitResult::without_effect`] or that follows from it,
    /// or where an expression has no finite slope at the best fit or a variance
    /// lost in rounding.
    pub stderr: Option<f64>,
}

/// The eight path parameters, in larch's canonical order (`PATH_PARS`).
pub const PATH_PNAMES: [&str; 8] = [
    "degen", "s02", "e0", "ei", "deltar", "sigma2", "third", "fourth",
];

/// One path parameter's best-fit value and propagated 1-sigma uncertainty.
#[derive(Debug, Clone)]
pub struct PathParam {
    /// Index of the dataset this path belongs to.
    pub dataset: usize,
    /// Index of the path within its dataset.
    pub path: usize,
    /// Parameter name (one of [`PATH_PNAMES`]).
    pub name: String,
    pub value: f64,
    /// Propagated uncertainty (`0` for a constant spec), `None` as
    /// [`Best::stderr`].
    pub stderr: Option<f64>,
}

/// Why a fit gives none of its values an uncertainty.
#[derive(Debug, Clone, PartialEq)]
pub enum NoErrors {
    /// No more independent points than variables, which leaves no reduced χ²
    /// for the uncertainties to scale with.
    Points { n_idp: f64, nvarys: usize },
    /// The misfit is the rounding of the data, and the uncertainties scale with
    /// it.
    NoMisfit,
    /// The search gave up before it converged.
    Search { nfev: i32 },
    /// The fit does not change with these variables, or only as it does with
    /// others.
    Flat(Vec<String>),
}

impl std::fmt::Display for NoErrors {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NoErrors::Points { n_idp, nvarys } => write!(
                f,
                "{n_idp:.1} independent points for {nvarys} variables; widen the k or R range, or \
                 fix some variables"
            ),
            NoErrors::NoMisfit => write!(
                f,
                "the model matches the data exactly, which leaves no misfit to take them from"
            ),
            NoErrors::Search { nfev } => write!(
                f,
                "the search gave up after {nfev} evaluations; run it again from better values"
            ),
            NoErrors::Flat(names) if names.len() > 1 => write!(
                f,
                "the fit does not change with {}, or with one only as with the others; fix one of \
                 them",
                names.join(", ")
            ),
            NoErrors::Flat(names) => write!(
                f,
                "the fit does not change with {}, or only as it does with another variable; fix it",
                names.join(", ")
            ),
        }
    }
}

/// Result of [`feffit`]: best-fit variables, rescaled covariance, and the fit
/// statistics (all rescaled to `n_idp`, matching larch).
#[derive(Debug, Clone)]
pub struct FeffitResult {
    /// Best-fit value + stderr for each free variable, in `var_names` order.
    pub best: Vec<Best>,
    /// Best-fit value + propagated stderr for each global constraint
    /// (expression) parameter, in declaration order.
    pub derived: Vec<Best>,
    /// Best-fit value + propagated stderr for every path parameter, in
    /// dataset → path → [`PATH_PNAMES`] order.
    pub path_params: Vec<PathParam>,
    /// Covariance among the free variables, rescaled to `n_idp`, or why there
    /// is none. `covar[i][j]` matches `best[i]`/`best[j]`, and is `None` with
    /// either [`on_bound`](Self::on_bound) or
    /// [`without_effect`](Self::without_effect); it is empty where every
    /// variable is fixed.
    pub covar: Result<Vec<Vec<Option<f64>>>, NoErrors>,
    /// The variables the fit left on their min or max, which have no
    /// uncertainty of their own, nor has what follows from them alone. The
    /// others' are those of a fit that leaves these free. Empty where `covar`
    /// gives a reason.
    pub on_bound: Vec<String>,
    /// The variables that change nothing in the fit beside one
    /// [`on_bound`](Self::on_bound), as the σ² of a path whose amplitude ended
    /// at 0. They have no uncertainty, nor has what follows from them; the
    /// others' are those with these fixed. [`nvarys`](Self::nvarys) counts them.
    pub without_effect: Vec<String>,
    pub nvarys: usize,
    pub nfree: usize,
    pub ndata: usize,
    pub n_idp: f64,
    pub nfev: i32,
    /// MINPACK termination code (1-4 indicate success).
    pub info: i32,
    pub chi_square: f64,
    /// `chi_square / (n_idp - nvarys)`, `None` unless that is above 0.
    pub chi2_reduced: Option<f64>,
    pub rfactor: f64,
    pub aic: f64,
    pub bic: f64,
}

/// The expression of a path that a [`FitError::Path`] is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathExpr {
    /// The path's own, for this one of [`PATH_PNAMES`].
    Param(&'static str),
    /// The per-path definition of this name, one of the fit's parameters.
    Definition(String),
}

/// Errors raised while setting up or running a [`feffit`] fit.
#[derive(Debug)]
pub enum FitError {
    /// A global constraint failed to resolve.
    Param(ParamError),
    /// Mismatched path/spec counts or other structural problem.
    Shape(String),
    /// A data set cannot be fitted. `dataset` is its place, from 0, in the fit.
    DataSet { dataset: usize, reason: String },
    /// A path cannot be computed, or an expression of its own failed to parse
    /// or evaluate. `dataset` is the place, from 0, of its data set in the fit,
    /// and `path` its own in [`DataSet::paths`]; `expr` is none where the path
    /// itself is refused.
    Path {
        dataset: usize,
        path: usize,
        expr: Option<PathExpr>,
        reason: String,
    },
    /// A parameter has the name of a path-local symbol, which every
    /// expression in the fit reads as the path's own value.
    PathSymbolName(String),
    /// The residual turned NaN or infinite, which stops lmfit's fit too: the
    /// variables of the paths with their values there.
    NonFinite { at: Vec<(String, f64)> },
    /// Varied parameters that no path expression references.
    Unused(Vec<String>),
}

impl std::fmt::Display for FitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FitError::Param(e) => write!(f, "{e}"),
            FitError::Shape(s) => write!(f, "{s}"),
            FitError::DataSet { dataset, reason } => write!(f, "dataset {dataset}: {reason}"),
            FitError::Path {
                dataset,
                path,
                reason,
                ..
            } => write!(f, "dataset {dataset}, path {path}: {reason}"),
            FitError::PathSymbolName(n) => {
                write!(f, "parameter '{n}' has the name of a path value; rename it")
            }
            FitError::NonFinite { at } => {
                let at: Vec<String> = (at.iter())
                    .map(|(name, v)| format!("{name} = {}", statistic(*v, 4)))
                    .collect();
                write!(
                    f,
                    "the model turned NaN or infinite at the values {}; start nearer, or set a min or max \
                     on a variable that ran off",
                    at.join(", ")
                )
            }
            FitError::Unused(names) => write!(
                f,
                "varied parameter(s) not used by any path: {} — fix or remove them \
                 (an unused variable makes every uncertainty undefined)",
                names.join(", ")
            ),
        }
    }
}

impl std::error::Error for FitError {}

impl FitError {
    fn of_data_set(dataset: usize, reason: impl ToString) -> Self {
        FitError::DataSet {
            dataset,
            reason: reason.to_string(),
        }
    }

    /// The refusal of the path at `(data set, path)`.
    fn of_path((dataset, path): (usize, usize), reason: impl ToString) -> Self {
        FitError::Path {
            dataset,
            path,
            expr: None,
            reason: reason.to_string(),
        }
    }

    /// The refusal of the expression `of` evaluated for the path at
    /// `(data set, path)`. A per-path definition is told by its name, and the
    /// path too where its file may be what is wrong.
    fn of_expr((dataset, path): (usize, usize), of: PathExpr, e: ExprError) -> Self {
        let reason = match (e, &of) {
            (ExprError::UnknownVar(n), _) if PATH_SYMBOLS.contains(&n.as_str()) => {
                format!("its feff file gives no number for `{n}`")
            }
            (e, PathExpr::Param(_)) => format!("path parameter expression: {e}"),
            (e @ ExprError::Argument(..), PathExpr::Definition(def)) => {
                ParamError::Expr(def.clone(), e).to_string()
            }
            (e, PathExpr::Definition(def)) => return ParamError::Expr(def.clone(), e).into(),
        };
        FitError::Path {
            dataset,
            path,
            expr: Some(of),
            reason,
        }
    }
}

impl From<ParamError> for FitError {
    fn from(e: ParamError) -> Self {
        FitError::Param(e)
    }
}

/// A path spec with its expressions pre-parsed (so the residual loop re-parses
/// nothing).
enum CompiledSpec {
    Const(f64),
    Expr(Expr),
}

struct CompiledPathSpec {
    /// The place of its data set in the fit, and its own there.
    place: (usize, usize),
    degen: CompiledSpec,
    s02: CompiledSpec,
    e0: CompiledSpec,
    ei: CompiledSpec,
    deltar: CompiledSpec,
    sigma2: CompiledSpec,
    third: CompiledSpec,
    fourth: CompiledSpec,
}

/// The varied parameters that no compiled path expression reaches, directly or
/// transitively through constraint-expression parameters or the per-path
/// `defs`. Path-local symbols (`reff`, …) collected along the way are not
/// parameters and drop out in the final filter.
fn unused_vars(
    params: &Parameters,
    compiled: &[Vec<CompiledPathSpec>],
    defs: &[PathDef],
) -> Vec<String> {
    let mut pending: Vec<String> = Vec::new();
    for cspecs in compiled {
        for c in cspecs {
            for s in [
                &c.degen, &c.s02, &c.e0, &c.ei, &c.deltar, &c.sigma2, &c.third, &c.fourth,
            ] {
                if let CompiledSpec::Expr(e) = s {
                    e.vars(&mut pending);
                }
            }
        }
    }
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    while let Some(name) = pending.pop() {
        if !used.insert(name.clone()) {
            continue;
        }
        if let Some((_, e)) = defs.iter().find(|(n, _)| *n == name) {
            e.vars(&mut pending);
        } else if let Some(src) = params.get(&name).and_then(|p| p.expr.as_deref())
            && let Ok(e) = parse(src)
        {
            e.vars(&mut pending);
        }
    }
    params
        .var_names()
        .into_iter()
        .filter(|n| !used.contains(n))
        .collect()
}

/// Data set `di` ready to be evaluated, and the specs of its paths.
fn prepared(di: usize, fds: &mut FitDataSet) -> Result<Vec<CompiledPathSpec>, FitError> {
    if fds.dataset.paths.len() != fds.specs.len() {
        return Err(FitError::Shape(format!(
            "dataset has {} paths but {} specs",
            fds.dataset.paths.len(),
            fds.specs.len()
        )));
    }
    fds.dataset
        .prepare_fit(fds.epsilon_k)
        .map_err(|e| FitError::of_data_set(di, e))?;
    let specs = fds.specs.iter().enumerate();
    specs
        .map(|(pi, spec)| CompiledPathSpec::new((di, pi), spec))
        .collect()
}

impl CompiledPathSpec {
    fn new(place: (usize, usize), spec: &PathSpec) -> Result<Self, FitError> {
        let compile = |name, spec: &Spec| {
            Ok::<_, FitError>(match spec {
                Spec::Const(v) => {
                    number::size(name, *v).map_err(|e| FitError::of_path(place, e))?;
                    CompiledSpec::Const(*v)
                }
                Spec::Expr(s) => {
                    let of = PathExpr::Param(name);
                    CompiledSpec::Expr(parse(s).map_err(|e| FitError::of_expr(place, of, e))?)
                }
            })
        };
        Ok(CompiledPathSpec {
            place,
            degen: compile("degen", &spec.degen)?,
            s02: compile("s02", &spec.s02)?,
            e0: compile("e0", &spec.e0)?,
            ei: compile("ei", &spec.ei)?,
            deltar: compile("deltar", &spec.deltar)?,
            sigma2: compile("sigma2", &spec.sigma2)?,
            third: compile("third", &spec.third)?,
            fourth: compile("fourth", &spec.fourth)?,
        })
    }

    /// Evaluate the eight specs into numeric [`PathParams`], using `base` (the
    /// global parameter values) augmented with this path's local symbols, its
    /// values of `defs`, and the path-bound σ² helpers.
    fn eval(
        &self,
        base: &HashMap<String, f64>,
        defs: &[PathDef],
        fdat: &FeffDatFile,
    ) -> Result<PathParams, FitError> {
        let mut sym = path_symbols(base, fdat);
        let ctx = PathFuncCtx { fdat };
        for (name, e) in defs {
            let v = e.eval_ctx(&sym, &ctx);
            let of = || PathExpr::Definition(name.clone());
            let v = v.map_err(|e| FitError::of_expr(self.place, of(), e))?;
            sym.insert(name.clone(), v);
        }
        let ev = |name, c: &CompiledSpec| -> Result<f64, FitError> {
            match c {
                CompiledSpec::Const(v) => Ok(*v),
                CompiledSpec::Expr(e) => {
                    let v = e.eval_ctx(&sym, &ctx);
                    v.map_err(|e| FitError::of_expr(self.place, PathExpr::Param(name), e))
                }
            }
        };
        Ok(PathParams {
            degen: ev("degen", &self.degen)?,
            s02: ev("s02", &self.s02)?,
            e0: ev("e0", &self.e0)?,
            ei: ev("ei", &self.ei)?,
            deltar: ev("deltar", &self.deltar)?,
            sigma2: ev("sigma2", &self.sigma2)?,
            third: ev("third", &self.third)?,
            fourth: ev("fourth", &self.fourth)?,
        })
    }

    /// Value and gradient (w.r.t. the `nvar`-variable basis) of each of the
    /// eight specs, in [`PATH_PNAMES`] order, for uncertainty propagation.
    /// `base`/`grads` are the global parameter values/gradients; path-local
    /// symbols are injected as constants (zero gradient), matching larch
    /// treating `reff` and the other `FEFFDAT_VALUES` as fixed.
    fn eval_dual(
        &self,
        base: &HashMap<String, f64>,
        grads: &HashMap<String, Vec<f64>>,
        defs: &[PathDef],
        nvar: usize,
        fdat: &FeffDatFile,
    ) -> Result<[(f64, Vec<f64>); 8], FitError> {
        let mut sym = path_symbols(base, fdat);
        let mut grads = grads.clone();
        let ctx = PathFuncCtx { fdat };
        for (name, e) in defs {
            let vg = e.eval_dual_ctx(&sym, &grads, &ctx);
            let of = || PathExpr::Definition(name.clone());
            let (v, g) = vg.map_err(|e| FitError::of_expr(self.place, of(), e))?;
            sym.insert(name.clone(), v);
            grads.insert(name.clone(), g);
        }
        let ev = |name, c: &CompiledSpec| -> Result<(f64, Vec<f64>), FitError> {
            match c {
                CompiledSpec::Const(v) => Ok((*v, vec![0.0; nvar])),
                CompiledSpec::Expr(e) => {
                    let vg = e.eval_dual_ctx(&sym, &grads, &ctx);
                    vg.map_err(|e| FitError::of_expr(self.place, PathExpr::Param(name), e))
                }
            }
        };
        Ok([
            ev("degen", &self.degen)?,
            ev("s02", &self.s02)?,
            ev("e0", &self.e0)?,
            ev("ei", &self.ei)?,
            ev("deltar", &self.deltar)?,
            ev("sigma2", &self.sigma2)?,
            ev("third", &self.third)?,
            ev("fourth", &self.fourth)?,
        ])
    }
}

/// The symbols of a path, in the order of [`path_symbols`]' values.
const PATH_SYMBOLS: [&str; 10] = [
    "reff", "nleg", "degen", "rmass", "rnorman", "gam_ch", "rs_int", "vint", "vmu", "vfermi",
];

/// The functions only [`PathFuncCtx`] can call.
const PATH_FUNCS: [&str; 3] = ["sigma2_eins", "sigma2_debye", "gnxas"];

/// `base` (global parameters) augmented with this path's local symbols — the
/// larch `FEFFDAT_VALUES`. These are constants for the fit (zero gradient). A
/// value the file gives no number for is left out.
fn path_symbols(base: &HashMap<String, f64>, fdat: &FeffDatFile) -> HashMap<String, f64> {
    let values = [
        fdat.reff,
        fdat.nleg as f64,
        fdat.degen,
        fdat.rmass(),
        fdat.rnorman,
        fdat.gam_ch,
        fdat.rs_int,
        fdat.vint,
        fdat.vmu,
        fdat.vfermi,
    ];
    let mut sym = base.clone();
    for (name, v) in PATH_SYMBOLS.into_iter().zip(values) {
        if v.is_finite() {
            sym.insert(name.to_string(), v);
        }
    }
    sym
}

/// Whether `e` reads a path's own symbols or functions, or a name in `local`.
fn reads_path(e: &Expr, local: &HashSet<String>) -> bool {
    match e {
        Expr::Num(_) => false,
        Expr::Var(n) => PATH_SYMBOLS.contains(&n.as_str()) || local.contains(n),
        Expr::Neg(a) => reads_path(a, local),
        Expr::Bin(_, a, b) => reads_path(a, local) || reads_path(b, local),
        Expr::Call(f, args) => {
            PATH_FUNCS.contains(&f.as_str()) || args.iter().any(|a| reads_path(a, local))
        }
    }
}

/// A per-path definition: its name and expression.
type PathDef = (String, Expr);

/// Run `f` on a copy of `params` without its per-path definitions, given those
/// definitions, then copy the values back: the caller's `params` keeps every
/// definition, and is unchanged when `f` fails.
fn with_path_defs<T>(
    params: &mut Parameters,
    f: impl FnOnce(&mut Parameters, &[PathDef]) -> Result<T, FitError>,
) -> Result<T, FitError> {
    let names = params.symbols();
    if let Some(n) = PATH_SYMBOLS.into_iter().find(|n| names.contains_key(*n)) {
        return Err(FitError::PathSymbolName(n.to_owned()));
    }
    let mut work = params.clone();
    let defs = take_path_defs(&mut work)?;
    let out = f(&mut work, &defs)?;
    params.update_from(&work);
    Ok(out)
}

/// Remove from `params` every per-path definition (see the module docs) and
/// return them in dependency order, each after the definitions it reads.
fn take_path_defs(params: &mut Parameters) -> Result<Vec<PathDef>, FitError> {
    let mut asts = Vec::new();
    for name in params.expr_names() {
        let src = params
            .get(&name)
            .and_then(|p| p.expr.clone())
            .unwrap_or_default();
        let ast = parse(&src).map_err(|e| ParamError::Expr(name.clone(), e))?;
        asts.push((name, ast));
    }
    let mut local: HashSet<String> = HashSet::new();
    loop {
        let found: Vec<String> = asts
            .iter()
            .filter(|(n, a)| !local.contains(n) && reads_path(a, &local))
            .map(|(n, _)| n.clone())
            .collect();
        if found.is_empty() {
            break;
        }
        local.extend(found);
    }
    let mut raw: HashMap<String, Expr> = asts
        .into_iter()
        .filter(|(n, _)| local.contains(n))
        .collect();
    let mut defs = Vec::with_capacity(raw.len());
    for name in params.topo_order(&raw)? {
        params.remove(&name);
        if let Some(e) = raw.remove(&name) {
            defs.push((name, e));
        }
    }
    Ok(defs)
}

/// Binds the EXAFS σ² helpers to one path's geometry so a path expression can
/// call `sigma2_eins(t, theta)` / `sigma2_debye(t, theta)`, mirroring larch's
/// `add_sigma2funcs` (which closes the asteval-injected helpers over the
/// current path's `feffpath`).
struct PathFuncCtx<'a> {
    fdat: &'a FeffDatFile,
}

impl FuncCtx for PathFuncCtx<'_> {
    fn call(&self, name: &str, args: &[f64]) -> Option<Result<f64, ExprError>> {
        let fdat = self.fdat;
        let value = match (name, args) {
            ("sigma2_eins", &[t, theta]) => sigma2_eins(t, theta, &fdat.geom),
            ("sigma2_debye", &[t, theta]) => sigma2_debye(t, theta, fdat.rnorman, &fdat.geom),
            ("gnxas", &[r0, sigma, beta]) => gnxas(r0, sigma, beta, fdat.reff),
            _ if PATH_FUNCS.contains(&name) => {
                return Some(Err(ExprError::Arity(name.to_string())));
            }
            _ => return None,
        };
        Some(value.map_err(|bad| ExprError::Argument(name.to_string(), Box::new(bad))))
    }
}

/// The refusal of the values `params` holds.
fn nonfinite(params: &Parameters, bkg_names: &[Vec<String>]) -> FitError {
    let mut names = params.var_names();
    names.retain(|n| !bkg_names.iter().any(|b| b.contains(n)));
    let at = names.into_iter().map(|n| {
        let v = params.value(&n).unwrap_or(f64::NAN);
        (n, v)
    });
    FitError::NonFinite { at: at.collect() }
}

/// Push a trial variable vector through the global constraints and per-path
/// expressions, writing each path's numeric `PathParams`.
fn apply_params(
    params: &mut Parameters,
    datasets: &mut [FitDataSet],
    compiled: &[Vec<CompiledPathSpec>],
    defs: &[PathDef],
    bkg_names: &[Vec<String>],
) -> Result<(), FitError> {
    params.update_constraints()?;
    let base = params.symbols();
    for (di, (fds, cds)) in datasets.iter_mut().zip(compiled).enumerate() {
        for (path, cspec) in fds.dataset.paths.iter_mut().zip(cds) {
            path.params = cspec.eval(&base, defs, path.feffdat())?;
        }
        // feed the current background spline coefficients (the `bkg*` variables)
        // into the dataset so its residual subtracts the refined background.
        if !bkg_names[di].is_empty() {
            let coefs: Vec<f64> = bkg_names[di].iter().map(|n| base[n]).collect();
            fds.dataset
                .set_bkg_coefs(&coefs)
                .map_err(|_| nonfinite(params, bkg_names))?;
        }
    }
    Ok(())
}

/// Forward-evaluate the model without optimising — UWXAFS feffit's "no fit" mode.
///
/// Compiles each dataset's path-parameter expressions, prepares the datasets, and
/// pushes the numeric path parameters obtained at the parameters' *current* (guess)
/// values into every path. After this call each dataset's
/// [`model_chi_sum`](DataSet::model_chi_sum) / [`save_outputs`](DataSet::save_outputs)
/// reflect those guess values, so the caller can transform and plot the model
/// overlaid on the data without running a least-squares fit. No parameter is
/// changed and no statistics are produced. Background refinement is ignored — the
/// forward model uses the parameters exactly as given.
pub fn feffit_eval(params: &mut Parameters, datasets: &mut [FitDataSet]) -> Result<(), FitError> {
    with_path_defs(params, |params, defs| eval_with(params, datasets, defs))
}

fn eval_with(
    params: &mut Parameters,
    datasets: &mut [FitDataSet],
    defs: &[PathDef],
) -> Result<(), FitError> {
    let each = datasets.iter_mut().enumerate();
    let compiled = each
        .map(|(di, fds)| prepared(di, fds))
        .collect::<Result<Vec<_>, _>>()?;
    // No background-refinement variables in the forward evaluation: pass an empty
    // name list per dataset so `apply_params` resolves only the path expressions
    // (`apply_params` calls `update_constraints` itself).
    let bkg_names: Vec<Vec<String>> = vec![Vec::new(); datasets.len()];
    apply_params(params, datasets, &compiled, defs, &bkg_names)
}

/// A fit with nothing left to refuse before its first step: its data sets
/// prepared, their paths at the start values.
struct Start {
    compiled: Vec<Vec<CompiledPathSpec>>,
    /// The variables of each data set's refined background, added to the
    /// parameters.
    bkg_names: Vec<Vec<String>>,
}

impl Start {
    fn new(
        params: &mut Parameters,
        datasets: &mut [FitDataSet],
        defs: &[PathDef],
    ) -> Result<Self, FitError> {
        // prepare datasets and pre-parse the path-parameter expressions
        let mut compiled: Vec<Vec<CompiledPathSpec>> = Vec::with_capacity(datasets.len());
        for (di, fds) in datasets.iter_mut().enumerate() {
            fds.dataset
                .check_data()
                .map_err(|e| FitError::of_data_set(di, e))?;
            compiled.push(prepared(di, fds)?);
            // Data ending below `kmin` leave nothing to fit in any space: the
            // k residual is empty (lmdif then rejects the problem) and the R/q
            // transforms of an all-zero window give NaN statistics.
            if fds.dataset.fit_k_range().is_empty() {
                let t = fds.dataset.transform();
                let data_kmax = fds
                    .dataset
                    .data_k()
                    .iter()
                    .copied()
                    .fold(f64::NEG_INFINITY, f64::max);
                let reason = format!(
                    "no data in the fit k-range {:.2}–{:.2} Å⁻¹ (the data end at k = {data_kmax:.2})",
                    t.kmin(),
                    t.kmax()
                );
                return Err(FitError::of_data_set(di, reason));
            }
            let t = fds.dataset.transform();
            let r_window = match t.fitspace() {
                FitSpace::Q => t.check_r_window(t.nfft() / 2),
                FitSpace::K | FitSpace::R | FitSpace::W => Ok(()),
            };
            let reads_r = matches!(t.fitspace(), FitSpace::R | FitSpace::W) || r_window.is_err();
            if reads_r && fds.dataset.fit_r_range().is_empty() {
                let reason = format!(
                    "no point of χ(R) in the fit R-range, rmin {:.2} to rmax {:.2} Å",
                    t.rmin(),
                    t.rmax()
                );
                return Err(FitError::of_data_set(di, reason));
            }
            (r_window.and_then(|()| fds.dataset.check_k_window()))
                .map_err(|e| FitError::of_data_set(di, e))?;
            fds.dataset
                .check_epsilon()
                .map_err(|e| FitError::of_data_set(di, e))?;
        }

        // Reject varied parameters no path references before touching the fit
        // vector (UWXAFS feffit does the same for unused `guess`es): each one adds
        // a zero Jacobian column, so the covariance turns singular and every
        // uncertainty — not just its own — comes back NaN with no diagnostic.
        let orphans = unused_vars(params, &compiled, defs);
        if !orphans.is_empty() {
            return Err(FitError::Unused(orphans));
        }

        // refine_bkg: each background-refining dataset contributes `nspline` free
        // variables (the spline coefficients), added after the user's variables so
        // the variable order matches larch (user variables, then bkg coefficients),
        // and named as none of the user's is.
        // `bkg_names[di]` is empty for datasets that do not refine a background.
        let taken = params.symbols();
        let mut bkg_names: Vec<Vec<String>> = Vec::with_capacity(datasets.len());
        for (di, fds) in datasets.iter().enumerate() {
            if fds.dataset.refine_bkg() {
                let names: Vec<String> = (0..fds.dataset.bkg_nspline())
                    .map(|i| {
                        let mut name = format!("bkg{i:02}_ds{di}");
                        while taken.contains_key(&name) {
                            name.push('_');
                        }
                        name
                    })
                    .collect();
                for name in &names {
                    params.add_var(name, 0.0);
                }
                bkg_names.push(names);
            } else {
                bkg_names.push(Vec::new());
            }
        }

        apply_params(params, datasets, &compiled, defs, &bkg_names)?;
        for (di, fds) in datasets.iter_mut().enumerate() {
            let data = &mut fds.dataset;
            let grid = KGrid::Explicit(data.model_k().to_vec());
            for (pi, path) in data.paths.iter_mut().enumerate() {
                if path.params.check().is_ok() {
                    path.calc_chi(&grid, data.interp)
                        .map_err(|e| FitError::of_path((di, pi), e))?;
                }
            }
        }
        Ok(Start {
            compiled,
            bkg_names,
        })
    }

    /// The residual at the values `params` holds, `None` where it is not finite.
    fn residual(
        &self,
        params: &mut Parameters,
        datasets: &mut [FitDataSet],
        defs: &[PathDef],
    ) -> Result<Vec<f64>, Option<FitError>> {
        apply_params(params, datasets, &self.compiled, defs, &self.bkg_names).map_err(
            |e| match e {
                FitError::Param(ParamError::Number { .. }) => None,
                e => Some(e),
            },
        )?;
        let mut out = Vec::new();
        for fds in datasets.iter_mut() {
            out.extend(fds.dataset.residual(false).map_err(|_| None)?);
        }
        Ok(out)
    }
}

/// MINPACK refuses fewer points than variables (`info = 0`) and leaves `x` at
/// the start point; scipy's leastsq raises for it, so do not dress that up as a
/// result.
fn enough_points(ndata: usize, nvarys: usize) -> Result<(), FitError> {
    if ndata < nvarys {
        return Err(FitError::Shape(format!(
            "the fit has {ndata} residual points for {nvarys} variables; widen the k-range or fix some variables"
        )));
    }
    Ok(())
}

/// Refuses, without the search, what [`feffit`] refuses before its first step,
/// and a model that is not finite at the start values (from which a fit may
/// still find its way where one of them is on its bound). The data sets are
/// left with the model at those values, as [`feffit_eval`] leaves them.
pub fn feffit_check(params: &Parameters, datasets: &mut [FitDataSet]) -> Result<(), FitError> {
    with_path_defs(&mut params.clone(), |params, defs| {
        let start = Start::new(params, datasets, defs)?;
        let residual = start.residual(params, datasets, defs);
        let residual =
            residual.map_err(|e| e.unwrap_or_else(|| nonfinite(params, &start.bkg_names)))?;
        enough_points(residual.len(), params.n_vary())
    })
}

/// Fit a sum of Feff paths to one or more datasets (port of larch `feffit()`).
///
/// `params` holds the free variables and any global constraint parameters. On
/// return, `params` and each path hold their best-fit values. The coefficients
/// of a refined background are in [`FeffitResult::best`] only. A per-path
/// definition (see the module docs) keeps its expression in `params` and is not
/// in [`FeffitResult::derived`]. The lmfit/larch
/// tolerances are used (`ftol = xtol = gtol = 1e-6`, `epsfcn = 1e-10`), and as
/// in lmfit the fit stops with [`FitError::NonFinite`] once the residual turns
/// NaN or infinite.
pub fn feffit(
    params: &mut Parameters,
    datasets: &mut [FitDataSet],
) -> Result<FeffitResult, FitError> {
    with_path_defs(params, |params, defs| fit_with(params, datasets, defs))
}

fn fit_with(
    params: &mut Parameters,
    datasets: &mut [FitDataSet],
    defs: &[PathDef],
) -> Result<FeffitResult, FitError> {
    let start = Start::new(params, datasets, defs)?;
    let Start {
        compiled,
        bkg_names,
    } = &start;

    let var_names = params.var_names();
    let nvarys = var_names.len();

    // The minimiser optimises in internal (unbounded) coordinates; for an
    // unbounded variable this equals its value, for a bounded one it is the
    // Minuit-style transform (lmfit `setup_bounds`). The residual closure maps
    // back to external values before evaluating, so lmdif stays a plain
    // unconstrained least-squares (matching lmfit/larch with bounds).
    let x0 = params.internal_x0();
    let bounds = params.var_bounds();

    let cfg = LmfitConfig {
        ftol: 1.0e-6,
        xtol: 1.0e-6,
        gtol: 1.0e-6,
        epsfcn: 1.0e-10,
    };

    // run the fit; the closure mutably borrows params + datasets only for the
    // duration of the fit, which returns owned data.
    let fitted = {
        let params = &mut *params;
        let datasets = &mut *datasets;
        let fcn = |vars: &[f64]| {
            params.set_var_internal(vars);
            start.residual(params, datasets, defs)
        };
        bounded_leastsq(fcn, &x0, &bounds, &cfg, || None)
            .map_err(|e| e.unwrap_or_else(|| nonfinite(params, bkg_names)))?
    };
    let result = &fitted.search;

    // pin params + paths at the best-fit point (which is internal; map back)
    let at = match result.best() {
        Some((found, _)) => found,
        // no variable, or fewer points than variables
        None if result.info == 0 => &x0,
        None => return Err(nonfinite(params, bkg_names)),
    };
    params.set_var_internal(at);
    apply_params(params, datasets, compiled, defs, bkg_names)?;

    // ---- statistics (larch feffit(): rescaled to n_idp) ----
    let ndata = result.fvec.len();
    enough_points(ndata, nvarys)?;
    let nfree = ndata.saturating_sub(nvarys);
    let chisqr = result.fnorm * result.fnorm; // sum(residual^2)
    let n_idp: f64 = datasets.iter().map(|d| d.dataset.n_idp()).sum();

    let chi_square = chisqr * n_idp / ndata as f64;
    let freedom = Some(n_idp - nvarys as f64).filter(|v| *v > 0.0);
    let chi2_reduced = freedom.map(|v| chi_square / v);

    // r-factor: sum(model residual^2) / sum(data-only residual^2)
    let mut dat_ss = 0.0;
    for fds in datasets.iter_mut() {
        let data = fds.dataset.residual(true);
        for v in data.map_err(|_| nonfinite(params, bkg_names))? {
            dat_ss += v * v;
        }
    }
    if dat_ss == 0.0 {
        return Err(FitError::Shape(
            "the data χ(k) are 0 all through the fit range, which leaves no R factor".to_owned(),
        ));
    }
    let rfactor = chisqr / dat_ss;

    // A fit without any misfit has lmfit's least χ² here, not a likelihood of infinity.
    let neg2_loglikel = n_idp * (chi_square / n_idp).max(1e-250).ln();
    let aic = neg2_loglikel + 2.0 * nvarys as f64;
    let bic = neg2_loglikel + n_idp.ln() * nvarys as f64;

    // uncertainties: rescale the unscaled covariance by err_scale =
    // redchi * nfree / (n_idp - nvarys) = chisqr / (n_idp - nvarys), since
    // larch runs lmfit with scale_covar=False then rescales to n_idp.
    //
    let named = |of: Vec<usize>| of.into_iter().map(|i| var_names[i].clone()).collect();
    let spread = match freedom {
        _ if nvarys == 0 => Ok(Spread::default()),
        None => Err(NoErrors::Points { n_idp, nvarys }),
        Some(freedom) => (fitted.spread(chisqr / freedom, rfactor)).map_err(|why| match why {
            NoSpread::NoMisfit => NoErrors::NoMisfit,
            NoSpread::Search => NoErrors::Search { nfev: result.nfev },
            NoSpread::Flat(of) => NoErrors::Flat(named(of)),
        }),
    };
    let own = (spread.as_ref()).map_or_else(|_| vec![None; nvarys], Spread::each);
    let best: Vec<Best> = var_names
        .iter()
        .zip(own)
        .map(|(name, stderr)| Best {
            name: name.clone(),
            // external best-fit value (params hold it after set_var_internal)
            value: params.value(name).unwrap(),
            stderr,
        })
        .collect();

    // ---- propagate uncertainties onto constraint + path parameters ----
    // First-order propagation `stderr(f) = sqrt(gᵀ C g)` against the rescaled
    // covariance, exactly larch's `correlated_values` + `eval_stderr`.
    let propagate = |g: &[f64]| -> Option<f64> {
        if g.iter().all(|v| *v == 0.0) {
            return Some(0.0);
        }
        spread.as_ref().ok()?.of(g)
    };

    let value_grads = params.value_grads()?;
    let grads: HashMap<String, Vec<f64>> = value_grads
        .iter()
        .map(|(k, (_, g))| (k.clone(), g.clone()))
        .collect();

    let derived: Vec<Best> = params
        .expr_names()
        .into_iter()
        .map(|name| {
            let (value, g) = &value_grads[&name];
            Best {
                name,
                value: *value,
                stderr: propagate(g),
            }
        })
        .collect();

    let base = params.symbols();
    let mut path_params = Vec::new();
    for (di, (fds, cds)) in datasets.iter().zip(compiled).enumerate() {
        for (pi, (path, cspec)) in fds.dataset.paths.iter().zip(cds).enumerate() {
            let vgs = cspec.eval_dual(&base, &grads, defs, nvarys, path.feffdat())?;
            for (k, (value, g)) in vgs.iter().enumerate() {
                path_params.push(PathParam {
                    dataset: di,
                    path: pi,
                    name: PATH_PNAMES[k].to_string(),
                    value: *value,
                    stderr: propagate(g),
                });
            }
        }
    }

    Ok(FeffitResult {
        best,
        derived,
        path_params,
        on_bound: named(spread.as_ref().map_or_else(|_| Vec::new(), Spread::held)),
        without_effect: named(spread.as_ref().map_or_else(|_| Vec::new(), Spread::lost)),
        covar: spread.map(|s| {
            let row = |i| (0..nvarys).map(|j| s.between(i, j)).collect();
            (0..nvarys).map(row).collect()
        }),
        nvarys,
        nfree,
        ndata,
        n_idp,
        nfev: result.nfev,
        info: result.info,
        chi_square,
        chi2_reduced,
        rfactor,
        aic,
        bic,
    })
}

#[cfg(test)]
mod path_def_tests {
    use super::*;
    use crate::feffdat::FeffPath;
    use crate::transform::Transform;
    use std::path::PathBuf;

    fn path(file: &str) -> FeffPath {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
        FeffPath::from_path(dir.join(file)).unwrap()
    }

    /// Forward-evaluate two Cu paths whose `deltar`/`sigma2` are the given
    /// expressions, returning each path's numeric parameters.
    fn eval(
        params: &mut Parameters,
        deltar: &str,
        sigma2: &str,
    ) -> Result<Vec<PathParams>, FitError> {
        let paths = vec![path("feff0001.dat"), path("feff0002.dat")];
        let specs = paths
            .iter()
            .map(|p| PathSpec {
                deltar: Spec::Expr(deltar.into()),
                sigma2: Spec::Expr(sigma2.into()),
                ..PathSpec::defaults(p.feffdat().degen)
            })
            .collect();
        let k: Vec<f64> = (0..300).map(|i| 0.05 * i as f64).collect();
        let chi = vec![0.0; k.len()];
        let mut fds = vec![FitDataSet {
            dataset: DataSet::new(k, chi, paths, Transform::defaults()),
            specs,
            epsilon_k: Some(1.0),
        }];
        feffit_eval(params, &mut fds)?;
        Ok(fds[0].dataset.paths.iter().map(|p| p.params).collect())
    }

    #[test]
    fn a_definition_reading_path_symbols_is_evaluated_per_path() {
        let mut params = Parameters::new();
        params.add_var("alpha", 0.02);
        params.add_expr("drcorr", "alpha*reff");
        params.add_expr("twice", "2*drcorr");
        params.add_expr("ss", "sigma2_eins(300, 250)");
        params.add_expr("plain", "alpha*3");
        let got = eval(&mut params, "twice", "ss + plain").expect("per-path definitions evaluate");
        for (pp, file) in got.iter().zip(["feff0001.dat", "feff0002.dat"]) {
            let fdat = path(file).feffdat().clone();
            assert!((pp.deltar - 2.0 * 0.02 * fdat.reff).abs() < 1e-12, "{file}");
            let ss = sigma2_eins(300.0, 250.0, &fdat.geom).unwrap();
            assert!((pp.sigma2 - (ss + 0.06)).abs() < 1e-12, "{file}");
        }
        assert_ne!(got[0].deltar, got[1].deltar, "the two paths differ in reff");
        for name in ["drcorr", "twice", "ss"] {
            assert!(
                params.get(name).is_some_and(|p| p.expr.is_some()),
                "{name} kept"
            );
        }
        assert!((params.value("plain").unwrap() - 0.06).abs() < 1e-12);
        let again = eval(&mut params, "twice", "ss + plain").expect("the same params run again");
        assert_eq!(again, got);
    }

    #[test]
    fn a_cycle_among_per_path_definitions_is_an_error() {
        let mut params = Parameters::new();
        params.add_expr("a", "reff*b");
        params.add_expr("b", "a");
        let err = eval(&mut params, "0", "0").expect_err("cycle must be refused");
        assert!(
            matches!(err, FitError::Param(ParamError::Cycle(_))),
            "{err}"
        );
        assert!(params.get("a").is_some() && params.get("b").is_some());
    }

    #[test]
    fn a_definition_named_many_times_is_evaluated_once_per_path() {
        let mut params = Parameters::new();
        params.add_expr("d0", "reff");
        for i in 1..=40 {
            params.add_expr(&format!("d{i}"), &format!("d{0} + d{0}", i - 1));
        }
        let got = eval(&mut params, "d40 * 1e-13", "0").expect("the chain evaluates");
        for (pp, file) in got.iter().zip(["feff0001.dat", "feff0002.dat"]) {
            let want = 2f64.powi(40) * path(file).feffdat().reff * 1e-13;
            assert!((pp.deltar - want).abs() < 1e-12 * want, "{file}");
        }
    }

    #[test]
    fn a_parameter_named_after_a_path_symbol_is_refused() {
        let mut params = Parameters::new();
        params.add_fixed("degen", 6.0);
        params.add_expr("x", "0.001*degen");
        let err = eval(&mut params, "x", "0").expect_err("a global degen must be refused");
        assert!(
            matches!(&err, FitError::PathSymbolName(n) if n == "degen"),
            "{err}"
        );

        let mut params = Parameters::new();
        params.set_const("reff", 2.0);
        let err = eval(&mut params, "0", "0").expect_err("a constant reff must be refused");
        assert!(
            matches!(&err, FitError::PathSymbolName(n) if n == "reff"),
            "{err}"
        );
    }
}

#[cfg(test)]
mod unused_vars_tests {
    use super::*;

    /// Variables reached only transitively (through an expr parameter) count
    /// as used; varied parameters nothing references are reported in
    /// insertion order; path-local symbols are ignored.
    #[test]
    fn transitive_use_and_orphans() {
        let mut params = Parameters::new();
        params.add_var("amp", 0.9);
        params.add_var("del_e0", 0.0); // orphan
        params.add_var("alpha", 0.0); // orphan
        params.add_var("e1", 0.0);
        params.add_var("scale", 1.0); // used via n1
        params.add_expr("n1", "2*scale");
        let spec = PathSpec {
            s02: Spec::Expr("amp*n1".into()),
            e0: Spec::Expr("e1".into()),
            deltar: Spec::Expr("0.01*reff".into()),
            ..PathSpec::defaults(12.0)
        };
        let compiled = vec![vec![CompiledPathSpec::new((0, 0), &spec).unwrap()]];
        assert_eq!(unused_vars(&params, &compiled, &[]), ["del_e0", "alpha"]);
        let defs = [
            ("drcorr".to_owned(), parse("alpha*reff").unwrap()),
            ("n1".to_owned(), parse("2*scale*drcorr").unwrap()),
        ];
        assert_eq!(unused_vars(&params, &compiled, &defs), ["del_e0"]);
    }

    /// No orphans when every varied parameter is referenced.
    #[test]
    fn all_used_is_empty() {
        let mut params = Parameters::new();
        params.add_var("e1", 0.0);
        let spec = PathSpec {
            e0: Spec::Expr("e1".into()),
            ..PathSpec::defaults(12.0)
        };
        let compiled = vec![vec![CompiledPathSpec::new((0, 0), &spec).unwrap()]];
        assert!(unused_vars(&params, &compiled, &[]).is_empty());
    }
}

#[cfg(test)]
mod gnxas_wiring_tests {
    use super::*;
    use std::path::PathBuf;

    fn test_fdat() -> FeffDatFile {
        FeffDatFile::from_path(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/feff0001.dat"),
        )
        .unwrap()
    }

    /// The `gnxas` path helper is routed through `PathFuncCtx` with the path's
    /// own `reff` bound as the fourth argument (the three expression arguments
    /// are `r0`, `sigma`, `beta`).
    #[test]
    fn gnxas_routed_with_path_reff() {
        let fdat = test_fdat();
        let ctx = PathFuncCtx { fdat: &fdat };
        let got = ctx.call("gnxas", &[2.5, 0.05, 0.30]).unwrap().unwrap();
        let want = gnxas(2.5, 0.05, 0.30, fdat.reff).unwrap();
        assert_eq!(got, want);
    }

    /// `gnxas` takes exactly three expression arguments; any other count is an
    /// arity error, not a silently wrong result.
    #[test]
    fn gnxas_wrong_arity_is_error() {
        let fdat = test_fdat();
        let ctx = PathFuncCtx { fdat: &fdat };
        assert!(matches!(
            ctx.call("gnxas", &[2.5, 0.05]),
            Some(Err(ExprError::Arity(_)))
        ));
        assert!(matches!(
            ctx.call("gnxas", &[2.5, 0.05, 0.30, 2.55]),
            Some(Err(ExprError::Arity(_)))
        ));
    }
}
