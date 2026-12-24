//! Every number a caller chooses, at the values that break arithmetic, and
//! every array, of another length or with a point that is no number: each
//! function computes a finite result, returns its documented nothing, or
//! refuses the number or the array by its parameter's name. None panics,
//! hangs, or allocates by a parameter's value.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Debug, Display};
use std::ops::Mul;
use std::panic::catch_unwind;
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use feffit::bkg::{bkg_knots, nspline, splev};
use feffit::digits::{found, given, statistic, value_and_error};
use feffit::feffdat::{
    self, CubicSpline, FeffDatFile, FeffPath, GeomAtom, Interp, KGrid, PathParams, ff2chi, gnxas,
    path2chi, sigma2_debye, sigma2_eins,
};
#[cfg(feature = "spacegroup")]
use feffit::feffinp::expand_sites;
use feffit::feffinp::{self, Crystal, FeffInp, Lattice, Site, z_to_symbol};
use feffit::lm::{
    LmConfig, LmResult, LmfitConfig, enorm, lmdif, lmfit_leastsq, try_lmdif, uncertainty,
};
use feffit::outputs::complex_phase;
use feffit::params::Parameters;
use feffit::xafsft::{
    Window, fft_padded, ftwindow, ifft_padded, xftf, xftf_fast, xftf_prep, xftr, xftr_fast,
};
use feffit::xasdata::batch::{
    ReduceParams, average_curves, build_group, make_xmu_batch, peak_in_range, resample_matrix,
};
use feffit::xasdata::process::align::{
    AlignFit, AlignWith, Spectrum, align_groups, align_spectra, apply_alignment, calibrate_group,
    shift_group,
};
use feffit::xasdata::process::difference::{DiffForm, difference, spline_area};
use feffit::xasdata::process::e0::{E0Method, check_e0, e0_by, set_e0};
use feffit::xasdata::process::logratio::{ChiQ, log_ratio, log_ratio_groups};
use feffit::xasdata::process::merge::{MergeSpace, MergeWeight, merge_groups};
use feffit::xasdata::process::peakfit::{Lineshape, PeakSpace, Shape, peak_fit};
use feffit::xasdata::process::rebin::{RebinGrid, rebin_and_compute, rebin_group};
use feffit::xasdata::process::selfabs::{Sample, XrayTables, atoms, booth, fluo, troger};
use feffit::xasdata::process::whiteline::{white_line, white_line_of};
use feffit::xasdata::process::{How, change_data_type, compute_like, derivative_gaps};
use feffit::xasdata::xmu::{
    EnergyColumn, MonitorPolicy, MuSpec, ReferenceColumns, XmuError, build_mu, fluorescence_mu,
    sum_channels, transmission_mu,
};
use feffit::xasdata::{
    AthenaProject, ColumnFile, DataType, FtParams, RangeSide, Reference, Session, SmoothForm,
    Stages, XasGroup, XftrParams, auto_deglitch, autobk_group, deglitch_point, deglitch_range,
    find_glitches, normalize, reduce_all, reduce_group, smooth_mu, trim, xftf_group, xftr_group,
};
use feffit::xasproc::clean::{
    deglitch_point_mask, deglitch_range_mask, drop_indices_mask, glitch_indices, select, trim_mask,
};
use feffit::xasproc::lincombo::{LincomboParams, groups2matrix, lincombo_fit};
use feffit::xasproc::mathutils::{
    self, convolve_full, convolve_valid, dmude, finite_span, gradient, index_nearest, index_of,
    polyfit, remove_nans2, smooth,
};
use feffit::xasproc::pca::{pca_fit, pca_train};
use feffit::xasproc::special::{erf, erfc, t_ppf};
use feffit::xasproc::{
    AutobkParams, ConvParams, DeconvForm, DeconvParams, Edge, MbackNormParams, MbackParams,
    PreEdgeParams, autobk, autobk_delta_chi, check_standard, diffkk, energy_rows, find_e0, mback,
    mback_norm, pre_edge, preedge::norm_range, xas_convolve, xas_deconvolve,
};
use feffit::{
    DataSet, FitDataSet, FitSpace, PathSpec, Spec, Transform, feffit, feffit_check, feffit_eval,
    xafsft,
};
use num_complex::Complex64;
use rayon::prelude::*;

#[path = "numeric_entry_points/sources.rs"]
mod sources;

/// The most one call may ask of the allocator at once, and may return as text.
const MOST: usize = 1 << 28;
/// How long a call may take before it is taken to hang: far longer than any
/// takes on a machine with hundreds of other jobs.
const LIMIT: Duration = Duration::from_secs(900);

struct Capped;

unsafe impl GlobalAlloc for Capped {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() > MOST {
            eprintln!(
                "{}: asks for {} bytes",
                thread::current().name().unwrap_or("a test"),
                layout.size()
            );
            return std::ptr::null_mut();
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Capped = Capped;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Value {
    Num(f64),
    Count(usize),
    Int(i32),
    /// The length of the data, spread over them or in a row.
    Points(usize),
    /// How much energy or k as many points lie over.
    Span(f64),
    /// The length of one array, whatever that of the others.
    Length(usize),
    /// What one array holds at a point.
    Holds(usize, f64),
    /// What all of one array is multiplied by.
    Times(f64),
}

impl Value {
    /// The values swept through a parameter whose own is `self`.
    fn swept(self) -> Vec<Value> {
        match self {
            Value::Num(_) => [
                0.0,
                -1.0,
                f64::NAN,
                f64::INFINITY,
                f64::NEG_INFINITY,
                1e-300,
                1e300,
                -1e300,
                1e-12,
                1e12,
                -1e12,
            ]
            .map(Value::Num)
            .to_vec(),
            Value::Count(_) => [0, 1, 1 << 40, usize::MAX].map(Value::Count).to_vec(),
            Value::Int(_) => [0, -1, i32::MIN, i32::MAX].map(Value::Int).to_vec(),
            Value::Points(_) => [0, 1, 2, 3, 4, 5, 12, 20].map(Value::Points).to_vec(),
            Value::Span(_) => [1e6, 1e9, 1e12, 1e18].map(Value::Span).to_vec(),
            Value::Length(n) => {
                let points = [0, n / 2, n - 1];
                let bad = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY];
                let holds = points.iter().flat_map(|&i| bad.map(|v| Value::Holds(i, v)));
                let lengths = [0, n / 2, n - 1, n + 1].map(Value::Length);
                lengths.into_iter().chain(holds).collect()
            }
            Value::Holds(..) | Value::Times(_) => Vec::new(),
        }
    }

    /// The sizes swept through an array: of all of it, and of one point.
    fn sizes(self, overflows: bool) -> Vec<Value> {
        let Value::Length(n) = self else {
            return Vec::new();
        };
        let mut sizes = [1e7, 1e-7].map(Value::Times).to_vec();
        sizes.extend([0.0, 1e-30].map(|v| Value::Holds(n / 2, v)));
        if overflows {
            sizes.extend([Value::Times(OVERFLOWS), Value::Holds(n / 2, OVERFLOWS)]);
        }
        sizes
    }

    fn of_an_array(self) -> bool {
        matches!(self, Value::Length(_) | Value::Holds(..))
    }

    fn is_nan(self) -> bool {
        matches!(self, Value::Num(v) if v.is_nan())
    }
}

/// The lengths of the data swept: points spread over them, and next to one
/// another.
const SPREAD: &str = "points spread";
const IN_A_ROW: &str = "points in a row";

/// The spans of the energies or k swept, as of a scan whose first column is a
/// time: the first point left where it is, or the edge.
const FROM_THE_FIRST: &str = "span of the points from the first";
const ABOUT_THE_EDGE: &str = "span of the points about the edge";

/// The parameters of one call: each its case's own value but the one swept.
#[derive(Default)]
struct At {
    swept: Option<(String, Value)>,
    asked: RefCell<BTreeMap<String, Value>>,
    /// What the function is given and not swept through, parameters or types
    /// of them, and why.
    unswept: RefCell<BTreeMap<&'static str, &'static str>>,
}

/// Whether `param`, or the type it is a field of, is among `names`.
fn is_in<V>(names: &BTreeMap<&str, V>, param: &str) -> bool {
    let of = param.split('.').next().unwrap();
    names.contains_key(param) || names.contains_key(of)
}

impl At {
    fn ask(&self, name: &str, own: Value) -> Value {
        if !is_in(&self.unswept.borrow(), name) {
            self.asked.borrow_mut().insert(name.to_owned(), own);
        }
        match &self.swept {
            Some((swept, v)) if swept == name => *v,
            _ => own,
        }
    }

    fn num(&self, name: &str, own: f64) -> f64 {
        match self.ask(name, Value::Num(own)) {
            Value::Num(v) => v,
            _ => own,
        }
    }

    fn unswept(&self, why: &'static str, names: &[&'static str]) {
        let mut unswept = self.unswept.borrow_mut();
        unswept.extend(names.iter().map(|n| (*n, why)));
        let mut asked = self.asked.borrow_mut();
        asked.retain(|n, _| !is_in(&unswept, n));
    }

    /// A parameter left out in the case itself.
    fn unset(&self, name: &str) -> Option<f64> {
        let v = self.num(name, f64::MIN);
        (v != f64::MIN).then_some(v)
    }

    fn unset_count(&self, name: &str) -> Option<usize> {
        let v = self.count(name, usize::MAX / 2);
        (v != usize::MAX / 2).then_some(v)
    }

    fn count(&self, name: &str, own: usize) -> usize {
        match self.ask(name, Value::Count(own)) {
            Value::Count(v) => v,
            _ => own,
        }
    }

    /// `all` the points of the data, or as many of them as are swept.
    fn cut(&self, all: Vec<f64>) -> Vec<f64> {
        let own = Value::Points(all.len());
        match (self.ask(SPREAD, own), self.ask(IN_A_ROW, own)) {
            (Value::Points(n), _) if n < all.len() => (0..n)
                .map(|i| all[i * (all.len() - 1) / (n - 1).max(1)])
                .collect(),
            (_, Value::Points(n)) if n < all.len() => {
                let from = all.len() / 4;
                all[from..from + n].to_vec()
            }
            _ => all,
        }
    }

    /// The energies or k of the data, as many as `cut` and over their own span
    /// or one swept.
    fn along(&self, all: Vec<f64>, edge: f64) -> Vec<f64> {
        let (first, last) = (all[0], all[all.len() - 1]);
        let own = Value::Span(last - first);
        let asked = [(FROM_THE_FIRST, first), (ABOUT_THE_EDGE, edge)];
        let asked = asked.map(|(name, at)| (self.ask(name, own), at));
        let wide = asked.into_iter().find(|(v, _)| *v != own);
        let all = match wide {
            Some((Value::Span(span), at)) => {
                let by = span / (last - first);
                all.iter().map(|x| at + by * (x - at)).collect()
            }
            _ => all,
        };
        self.cut(all)
    }

    /// An array the function is given, one of its points or its length swept.
    fn array<T>(&self, name: &str, mut all: Vec<T>) -> Vec<T>
    where
        T: Clone + From<f64> + Mul<Output = T>,
    {
        match self.ask(name, Value::Length(all.len())) {
            Value::Length(n) => {
                let last = all.last().cloned();
                all.resize(n, last.unwrap_or(0.0.into()));
            }
            Value::Holds(i, v) => all[i] = v.into(),
            Value::Times(by) => all.iter_mut().for_each(|v| *v = v.clone() * by.into()),
            _ => {}
        }
        all
    }

    fn int(&self, name: &str, own: i32) -> i32 {
        match self.ask(name, Value::Int(own)) {
            Value::Int(v) => v,
            _ => own,
        }
    }
}

/// A function, and what it says at the parameters given: one text a call.
type Case = (&'static str, fn(&At) -> Vec<String>);

/// What a function returned, and for an error what its user reads.
struct Said<T>(T);

trait Error {
    fn text(&self) -> String;
}

impl<T: Debug, E: Display> Error for Said<Result<T, E>> {
    fn text(&self) -> String {
        match &self.0 {
            Ok(v) => format!("Ok({v:?})"),
            Err(e) => format!("Err({e})"),
        }
    }
}

trait Plain {
    fn text(&self) -> String;
}

impl<T: Debug> Plain for &Said<T> {
    fn text(&self) -> String {
        format!("{:?}", self.0)
    }
}

macro_rules! says {
    ($what:expr) => {
        vec![(&Said($what)).text()]
    };
}

/// What a function that gives a value for each of `given` points says.
macro_rules! each {
    ($given:expr, $done:expr) => {{
        let (given, done) = ($given, $done);
        match done.values() {
            Some(n) if n != given => vec![format!("{MISCOUNTS} {n} values for {given} points")],
            _ => vec![(&Said(done)).text()],
        }
    }};
}

const MISCOUNTS: &str = "gives";

trait Values {
    fn values(&self) -> Option<usize>;
}

impl<T> Values for Vec<T> {
    fn values(&self) -> Option<usize> {
        Some(self.len())
    }
}

impl<T, E> Values for Result<Vec<T>, E> {
    fn values(&self) -> Option<usize> {
        self.as_ref().ok().map(Vec::len)
    }
}

/// What a function that writes to its argument says, with what it `wrote`.
macro_rules! fills {
    ($done:expr, $wrote:expr) => {{
        let done = (&Said($done)).text();
        if kind(&done) == Kind::Computed {
            vec![format!("{done} {:?}", $wrote)]
        } else {
            vec![done]
        }
    }};
}

#[derive(Debug, PartialEq)]
enum Kind {
    Refused,
    Nothing,
    Computed,
}

fn kind(text: &str) -> Kind {
    if text.starts_with("Err(") {
        Kind::Refused
    } else if ["None", "false", "Ok(None)", "Ok(false)", "Ok(0)", "0"].contains(&text) {
        Kind::Nothing
    } else {
        Kind::Computed
    }
}

/// What is wrong with `text`, said with `param` at `value`.
fn wrong(text: &str, param: &str, value: Value) -> Option<String> {
    let start: String = text.chars().take(160).collect();
    let param = param.split(" (").next().unwrap();
    let own = param.rsplit(['.', ':']).next().unwrap();
    match kind(text) {
        Kind::Refused if matches!(value, Value::Points(_) | Value::Span(_)) => None,
        Kind::Refused if !names(text, own) => Some(format!("does not name it: {start}")),
        Kind::Refused | Kind::Nothing => None,
        Kind::Computed if value.is_nan() => Some(format!("computes with NaN: {start}")),
        Kind::Computed => not_finite(text),
    }
}

fn spoken(text: &str) -> String {
    text.to_lowercase().replace(['_', '-'], " ")
}

fn not_finite(text: &str) -> Option<String> {
    if text.starts_with(MISCOUNTS) {
        return Some(text.to_owned());
    }
    let at = |word: &str| {
        text.match_indices(word).map(|(i, _)| i).find(|&i| {
            let ends = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && c != '_');
            ends(text[..i].chars().next_back()) && ends(text[i + word.len()..].chars().next())
        })
    };
    let i = at("NaN").or_else(|| at("inf"))?;
    let from = text[..i].rfind(|c: char| c.is_alphabetic()).unwrap_or(0);
    let from = text[..from].rfind(' ').unwrap_or(0);
    let around: String = text[from..].chars().take(100).collect();
    Some(format!("not finite: {around}"))
}

/// `run` in a thread of its own, named for what it does, so that one that
/// hangs is left behind.
fn call(name: String, run: fn(&At) -> Vec<String>, at: At) -> Result<(Vec<String>, At), String> {
    let (send, receive) = mpsc::channel();
    thread::Builder::new()
        .name(name)
        .spawn(move || {
            let done = catch_unwind(std::panic::AssertUnwindSafe(|| (run(&at), at)));
            let _ = send.send(done);
        })
        .unwrap();
    match receive.recv_timeout(LIMIT) {
        Ok(Ok(done)) => Ok(done),
        Ok(Err(panic)) => Err(format!(
            "panics: {}",
            panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap_or_default()
        )),
        Err(_) => Err("hangs".to_owned()),
    }
}

const WINDOWS: [Window; 8] = [
    Window::Hanning,
    Window::Fha,
    Window::Parzen,
    Window::Welch,
    Window::Kaiser,
    Window::Bes,
    Window::Sine,
    Window::Gaussian,
];

const NFFT: usize = 256;

fn chi_of_k(at: &At) -> (Vec<f64>, Vec<f64>) {
    chi_of_k_as(at, "k", "chi")
}

/// [`oscillation`], as the arrays a function is given by these names.
fn chi_of_k_as(at: &At, k: &str, chi: &str) -> (Vec<f64>, Vec<f64>) {
    let (of_k, of_chi) = oscillation(at);
    (at.array(k, of_k), at.array(chi, of_chi))
}

fn oscillation(at: &At) -> (Vec<f64>, Vec<f64>) {
    let k: Vec<f64> = (0..200).map(|i| 0.05 * f64::from(i)).collect();
    let chi = k.iter().map(|k| (4.0 * k).sin() * (-0.1 * k).exp());
    let chi = chi.collect();
    (at.along(k, 0.0), at.cut(chi))
}

fn complex(at: &At, name: &str) -> Vec<Complex64> {
    let (_, chi) = oscillation(at);
    let chi = chi.iter().map(|&c| Complex64::new(c, -0.5 * c)).collect();
    at.array(name, chi)
}

fn ft(at: &At, window: Window) -> FtParams {
    FtParams {
        kmin: at.num("FtParams.kmin", 2.0),
        kmax: at.num("FtParams.kmax", 9.0),
        kweight: at.int("FtParams.kweight", 2),
        dk: at.num("FtParams.dk", 1.0),
        window,
        rmax_out: at.num("FtParams.rmax_out", 6.0),
        nfft: at.count("FtParams.nfft", NFFT),
        kstep: at.num("FtParams.kstep", 0.05),
    }
}

fn xr(at: &At, window: Window) -> XftrParams {
    XftrParams {
        rmin: at.num("XftrParams.rmin", 1.0),
        rmax: at.num("XftrParams.rmax", 3.0),
        dr: at.num("XftrParams.dr", 0.2),
        rweight: at.int("XftrParams.rweight", 1),
        window,
        qmax_out: at.num("XftrParams.qmax_out", 9.0),
        nfft: at.count("XftrParams.nfft", NFFT),
    }
}

fn feff_dat(file: &str) -> FeffDatFile {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    FeffDatFile::from_path(dir.join(file)).unwrap()
}

fn feff_path(file: &str, at: &At) -> FeffPath {
    at.unswept(
        "written by calc_chi, and read by no computation before that",
        &["FeffPath.chi", "FeffPath.chi_imag", "FeffPath.k"],
    );
    let path = FeffPath::new(feff_dat(file)).unwrap();
    let own = path.params;
    path.with_params(PathParams {
        degen: at.num("PathParams.degen", own.degen),
        s02: at.num("PathParams.s02", 0.9),
        e0: at.num("PathParams.e0", 1.0),
        ei: at.num("PathParams.ei", 0.1),
        deltar: at.num("PathParams.deltar", 0.01),
        sigma2: at.num("PathParams.sigma2", 0.004),
        third: at.num("PathParams.third", 1e-5),
        fourth: at.num("PathParams.fourth", 1e-6),
    })
}

fn k_grid(at: &At) -> KGrid {
    KGrid::Step {
        kstep: at.num("KGrid::Step.kstep", 0.05),
        kmax_cap: at.unset("KGrid::Step.kmax_cap"),
    }
}

fn explicit(at: &At) -> KGrid {
    KGrid::Explicit(at.array("KGrid::Explicit", oscillation(at).0))
}

/// The atoms of a path, or as many of them as are swept.
fn atoms_of(file: &str, at: &At) -> Vec<GeomAtom> {
    let mut atoms = feff_dat(file).geom;
    atoms.truncate(at.cut(vec![0.0; atoms.len()]).len());
    if let Some(last) = atoms.last_mut() {
        last.x = at.num("GeomAtom.x", last.x);
        last.mass = at.num("GeomAtom.mass", last.mass);
    }
    atoms
}

fn feffdat() -> Vec<Case> {
    vec![
        ("FeffPath::calc_chi", |at| {
            [Interp::Linear, Interp::Cubic]
                .into_iter()
                .flat_map(|interp| {
                    let mut p = feff_path("feff0001.dat", at);
                    at.unswept("of the χ(k) it writes", &[SPREAD]);
                    let done = p.calc_chi(&k_grid(at), interp);
                    fills!(done, (&p.k, &p.chi, &p.chi_imag))
                })
                .collect()
        }),
        ("path2chi", |at| {
            let mut p = feff_path("feff0001.dat", at);
            at.unswept("of the χ(k) it writes", &[SPREAD]);
            let done = path2chi(&mut p, &k_grid(at), Interp::Cubic);
            fills!(done, (&p.k, &p.chi, &p.chi_imag))
        }),
        ("ff2chi", |at| {
            let mut paths = ["feff0001.dat", "feff0002.dat"].map(|f| feff_path(f, at));
            at.unswept("of the χ(k) it writes", &[SPREAD]);
            says!(ff2chi(&mut paths, &k_grid(at), Interp::Cubic))
        }),
        ("ff2chi", |at| {
            says!(ff2chi(&mut [], &k_grid(at), Interp::Cubic))
        }),
        ("FeffPath::calc_chi", |at| {
            let mut p = feff_path("feff0001.dat", at);
            let done = p.calc_chi(&explicit(at), Interp::Cubic);
            fills!(done, (&p.k, &p.chi, &p.chi_imag))
        }),
        ("path2chi", |at| {
            let mut p = feff_path("feff0001.dat", at);
            let done = path2chi(&mut p, &explicit(at), Interp::Cubic);
            fills!(done, (&p.k, &p.chi, &p.chi_imag))
        }),
        ("ff2chi", |at| {
            let mut paths = [feff_path("feff0001.dat", at)];
            says!(ff2chi(&mut paths, &explicit(at), Interp::Cubic))
        }),
        ("sigma2_eins", |at| {
            let geom = atoms_of("feff0001.dat", at);
            at.unswept("it has no use for places", &["GeomAtom.x"]);
            says!(sigma2_eins(
                at.num("t", 300.0),
                at.num("theta", 250.0),
                &geom,
            ))
        }),
        ("sigma2_debye", |at| {
            let geom = atoms_of("feff0002.dat", at);
            says!(sigma2_debye(
                at.num("t", 300.0),
                at.num("theta", 250.0),
                at.num("rnorman", 1.4),
                &geom,
            ))
        }),
        ("gnxas", |at| {
            says!(gnxas(
                at.num("r0", 2.5),
                at.num("sigma", 0.05),
                at.num("beta", 0.3),
                at.num("reff", 2.55),
            ))
        }),
    ]
}

const SPACES: [FitSpace; 4] = [FitSpace::K, FitSpace::R, FitSpace::Q, FitSpace::W];

/// What `run` says of a transform with the parameters of `at`, or that there
/// is no such transform.
fn at_transform(
    at: &At,
    space: FitSpace,
    run: impl FnOnce(Transform) -> Vec<String>,
) -> Vec<String> {
    let transform = Transform::new(
        at.num("Transform.kmin", 2.0),
        at.num("Transform.kmax", 9.0),
        vec![at.int("Transform.kweight", 2), 1],
        at.num("Transform.dk", 1.0),
        at.unset("Transform.dk2"),
        Window::Hanning,
        at.count("Transform.nfft", NFFT),
        at.num("Transform.kstep", 0.05),
        at.num("Transform.rmin", 1.0),
        at.num("Transform.rmax", 3.0),
        at.num("Transform.dr", 0.2),
        at.unset("Transform.dr2"),
        Window::Hanning,
        at.num("Transform.rbkg", 0.8),
        space,
    );
    match transform {
        Ok(transform) => run(transform),
        Err(e) => says!(Err::<(), _>(e)),
    }
}

/// What `run` says of a data set fitted in each space.
fn at_data_sets(at: &At, run: impl Fn(&mut DataSet) -> Vec<String>) -> Vec<String> {
    let of = |space| {
        at_transform(at, space, |transform| {
            let (k, chi) = chi_of_k_as(at, "DataSet.data_k", "DataSet.data_chi");
            run(&mut DataSet::new(
                k,
                chi,
                vec![feff_path("feff0001.dat", at)],
                transform,
            ))
        })
    };
    SPACES.into_iter().flat_map(of).collect()
}

/// What `run` says of a fit of one variable to a data set in each space.
fn at_fits(
    at: &At,
    run: impl Fn(&mut Parameters, &mut [FitDataSet]) -> Vec<String>,
) -> Vec<String> {
    let spec = |name: &str, own| Spec::Const(at.num(&format!("PathSpec.{name}"), own));
    let specs = PathSpec {
        degen: spec("degen", 6.0),
        s02: Spec::Expr("amp".to_owned()),
        e0: spec("e0", 1.0),
        ei: spec("ei", 0.1),
        deltar: spec("deltar", 0.01),
        sigma2: spec("sigma2", 0.004),
        third: spec("third", 1e-5),
        fourth: spec("fourth", 1e-6),
    };
    let done = at_data_sets(at, |ds| {
        let mut params = Parameters::new();
        params.add_var("amp", at.num("Parameters.value", 0.9));
        let fds = FitDataSet {
            dataset: ds.clone(),
            specs: vec![specs.clone()],
            epsilon_k: at.unset("FitDataSet.epsilon_k"),
        };
        run(&mut params, &mut [fds])
    });
    at.unswept("set by the fit from its specs", &["PathParams"]);
    at.unswept(
        "the variable, swept through as its value",
        &["PathSpec.s02"],
    );
    done
}

fn fit(params: &mut Parameters, fds: &mut [FitDataSet]) -> Vec<String> {
    let done = feffit(params, fds).map_err(|e| e.to_string());
    vec![format!("{done:?}")]
}

/// What a parameter that `add` gives a value says once it is used.
fn with_value(at: &At, add: fn(&mut Parameters, &str, f64)) -> Vec<String> {
    let mut p = Parameters::new();
    add(&mut p, "alpha", at.num("value", 0.01));
    p.add_expr("dr", "2 * alpha");
    let done = p.update_constraints();
    fills!(done, p.symbols())
}

fn bounded(at: &At, min: f64, max: f64) -> Vec<String> {
    let mut p = Parameters::new();
    let done = p
        .add_var_bounded("sig", at.num("value", 0.003), min, max)
        .and_then(|()| p.update_constraints());
    let x = p.internal_x0();
    p.set_var_internal(&x);
    fills!(done, (p.symbols(), p.var_scale_gradients(&x), x))
}

fn chi_alone(at: &At) -> Vec<f64> {
    at.array("chi", oscillation(at).1)
}

fn data_sets() -> Vec<Case> {
    vec![
        ("Transform::fftf", |at| {
            at_transform(at, FitSpace::R, |t| {
                says!(t.fftf(&chi_alone(at), at.int("kweight", 2)))
            })
        }),
        ("Transform::cwt", |at| {
            at_transform(at, FitSpace::R, |t| {
                says!(t.cwt(&chi_alone(at), at.int("kweight", 2)))
            })
        }),
        ("xafsft", |at| {
            at_transform(at, FitSpace::R, |t| {
                says!(xafsft(&t, &chi_alone(at), at.num("rmax_out", 6.0)))
            })
        }),
        ("DataSet::prepare_fit", |at| {
            at.unswept("of the model, which it does not compute", &["PathParams"]);
            at_data_sets(at, |ds| {
                let done = ds.prepare_fit(at.unset("epsilon_k"));
                let made = (
                    ds.model_k(),
                    ds.chi_interp(),
                    ds.epsilon_k(),
                    ds.epsilon_r(),
                );
                fills!(done, (made, ds.n_idp()))
            })
        }),
        ("DataSet::prepare_fit", |at| {
            at.unswept("of the model, which it does not compute", &["PathParams"]);
            at_data_sets(at, |ds| {
                ds.enable_refine_bkg();
                let done = ds.prepare_fit(at.unset("epsilon_k"));
                fills!(done, (ds.bkg_knots(), ds.n_idp()))
            })
        }),
        ("DataSet::set_epsilon_k", |at| {
            at.unswept("of the model, which it does not compute", &["PathParams"]);
            at_data_sets(at, |ds| {
                let done = ds.set_epsilon_k(at.num("epsilon_k", 0.01));
                fills!(done, (ds.epsilon_k(), ds.epsilon_r()))
            })
        }),
        ("DataSet::estimate_noise", |at| {
            at.unswept("of the model, which it does not compute", &["PathParams"]);
            at_data_sets(at, |ds| {
                let chi = chi_alone(at);
                let done = ds.estimate_noise(&chi, at.num("rmin", 15.0), at.num("rmax", 30.0));
                fills!(done, (ds.epsilon_k(), ds.epsilon_r()))
            })
        }),
        ("DataSet::residual", |at| {
            at_data_sets(at, |ds| says!(ds.residual(false)))
        }),
        ("DataSet::residual", |at| {
            at_data_sets(at, |ds| {
                ds.enable_refine_bkg();
                says!(ds.residual(false))
            })
        }),
        ("DataSet::save_outputs", |at| {
            at_data_sets(at, |ds| {
                says!(ds.save_outputs(at.num("rmax_out", 6.0), true))
            })
        }),
        ("feffit", |at| at_fits(at, fit)),
        ("feffit", |at| {
            at_fits(at, |params, fds| {
                fds[0].dataset.enable_refine_bkg();
                fit(params, fds)
            })
        }),
        ("feffit", |at| {
            at_fits(at, |params, fds| {
                fds[0].epsilon_k = fds[0].epsilon_k.or(Some(0.01));
                fit(params, fds)
            })
        }),
        ("feffit_check", |at| {
            at_fits(at, |params, fds| says!(feffit_check(params, fds)))
        }),
        ("feffit_eval", |at| {
            at_fits(at, |params, fds| {
                let done = feffit_eval(params, fds);
                fills!(done, fds[0].dataset.paths[0].params)
            })
        }),
        ("Parameters::add_var", |at| {
            with_value(at, Parameters::add_var)
        }),
        ("Parameters::add_fixed", |at| {
            with_value(at, Parameters::add_fixed)
        }),
        ("Parameters::set_const", |at| {
            with_value(at, Parameters::set_const)
        }),
        ("Parameters::add_var_bounded", |at| {
            bounded(at, at.num("min", 0.0), at.num("max", 0.1))
        }),
        ("Parameters::add_var_bounded", |at| {
            bounded(at, at.num("min", 0.0), f64::INFINITY)
        }),
        ("Parameters::add_var_bounded", |at| {
            bounded(at, f64::NEG_INFINITY, at.num("max", 0.1))
        }),
        ("nspline", |at| {
            says!(nspline(
                at.num("rbkg", 1.0),
                at.num("kmin", 2.0),
                at.num("kmax", 15.0),
            ))
        }),
        ("bkg_knots", |at| {
            says!(bkg_knots(
                at.num("kmin", 2.0),
                at.num("kmax", 15.0),
                at.count("nspline", 8),
            ))
        }),
        ("splev", |at| {
            let t = at.array("t", vec![2.0, 2.0, 2.0, 2.0, 5.0, 9.0, 9.0, 9.0, 9.0]);
            let c = at.array("c", vec![0.1, 0.2, 0.3, 0.2, 0.1]);
            let x = at.array("x", oscillation(at).0);
            says!(splev(&t, &c, at.count("k", 3), &x))
        }),
    ]
}

/// A group of [`oscillation`], its arrays swept.
fn of_chi(label: &str, at: &At) -> XasGroup {
    let (k, chi) = chi_of_k_as(at, "XasGroup.k", "XasGroup.chi");
    XasGroup::from_chi(label, k, chi)
}

fn transforms() -> Vec<Case> {
    vec![
        ("xftf_fast", |at| {
            says!(xftf_fast(
                &complex(at, "chi"),
                at.count("nfft", NFFT),
                at.num("kstep", 0.05),
            ))
        }),
        ("xftr_fast", |at| {
            says!(xftr_fast(
                &complex(at, "chir"),
                at.count("nfft", NFFT),
                at.num("kstep", 0.05),
            ))
        }),
        ("fft_padded", |at| {
            says!(fft_padded(&complex(at, "input"), at.count("n", NFFT)))
        }),
        ("ifft_padded", |at| {
            says!(ifft_padded(&complex(at, "input"), at.count("n", NFFT)))
        }),
        ("ftwindow", |at| {
            let x = at.array("x", oscillation(at).0);
            let window = |w| {
                ftwindow(
                    &x,
                    at.unset("xmin"),
                    at.unset("xmax"),
                    at.num("dx", 1.0),
                    at.unset("dx2"),
                    w,
                )
            };
            WINDOWS.iter().flat_map(|&w| says!(window(w))).collect()
        }),
        ("xftf_prep", |at| {
            let (k, chi) = chi_of_k(at);
            says!(xftf_prep(
                &k,
                &chi,
                at.num("kmin", 2.0),
                at.num("kmax", 9.0),
                at.int("kweight", 2),
                at.num("dk", 1.0),
                at.unset("dk2"),
                Window::Hanning,
                at.count("nfft", NFFT),
                at.num("kstep", 0.05),
            ))
        }),
        ("xftf", |at| {
            let (k, chi) = chi_of_k(at);
            let chir = |w| {
                xftf(
                    &k,
                    &chi,
                    at.num("kmin", 2.0),
                    at.num("kmax", 9.0),
                    at.int("kweight", 2),
                    at.num("dk", 1.0),
                    at.unset("dk2"),
                    w,
                    at.num("rmax_out", 6.0),
                    at.count("nfft", NFFT),
                    at.unset("kstep"),
                )
            };
            WINDOWS.iter().flat_map(|&w| says!(chir(w))).collect()
        }),
        ("xftr", |at| {
            let r = at.array("r", oscillation(at).0);
            let chiq = |w| {
                xftr(
                    &r,
                    &complex(at, "chir"),
                    at.num("rmin", 1.0),
                    at.num("rmax", 3.0),
                    at.num("dr", 0.2),
                    at.unset("dr2"),
                    at.int("rw", 1),
                    w,
                    at.num("qmax_out", 9.0),
                    at.count("nfft", NFFT),
                )
            };
            WINDOWS.iter().flat_map(|&w| says!(chiq(w))).collect()
        }),
        ("xftf_group", |at| {
            let mut g = of_chi("c", at);
            fills!(xftf_group(&mut g, &ft(at, Window::Hanning)), &g)
        }),
        ("xftr_group", |at| {
            let (k, chi) = oscillation(at);
            let mut g = XasGroup::from_chi("c", k, chi);
            let _ = xftf_group(&mut g, &ft(&At::default(), Window::Hanning));
            let part = |name: &str, of: Option<Vec<f64>>| of.map(|v| at.array(name, v));
            g.r = part("XasGroup.r", g.r);
            g.chir_re = part("XasGroup.chir_re", g.chir_re);
            g.chir_im = part("XasGroup.chir_im", g.chir_im);
            fills!(xftr_group(&mut g, &xr(at, Window::Hanning)), &g)
        }),
        ("Transform::new", |at| {
            says!(Transform::new(
                at.num("kmin", 2.0),
                at.num("kmax", 9.0),
                vec![at.int("kweight", 2); at.cut(vec![0.0; 2]).len()],
                at.num("dk", 1.0),
                at.unset("dk2"),
                Window::Hanning,
                at.count("nfft", NFFT),
                at.num("kstep", 0.05),
                at.num("rmin", 1.0),
                at.num("rmax", 3.0),
                at.num("dr", 0.2),
                at.unset("dr2"),
                Window::Hanning,
                at.num("rbkg", 0.0),
                FitSpace::R,
            ))
        }),
    ]
}

fn spectrum(at: &At) -> (Vec<f64>, Vec<f64>) {
    spectrum_as(at, "energy", "mu")
}

/// [`edge`], as the arrays a function is given by these names.
fn spectrum_as(at: &At, energy: &str, mu: &str) -> (Vec<f64>, Vec<f64>) {
    let (of_energy, of_mu) = edge(at);
    (at.array(energy, of_energy), at.array(mu, of_mu))
}

/// A group of [`edge`], its arrays swept.
fn scan(label: &str, at: &At) -> XasGroup {
    let (energy, mu) = spectrum_as(at, "XasGroup.energy", "XasGroup.mu");
    XasGroup::from_mu(label, energy, mu)
}

/// A Cu K edge with fine structure, on 1 eV and then wider steps.
fn edge(at: &At) -> (Vec<f64>, Vec<f64>) {
    let mut energy: Vec<f64> = (0..180).map(|i| 8900.0 + f64::from(i)).collect();
    energy.extend((1..120).map(|i| 9079.0 + 4.0 * f64::from(i)));
    let mu = energy.iter().map(|&e| {
        let edge = 0.5 + ((e - 8979.0) / 1.5).atan() / std::f64::consts::PI;
        let k = (0.262_468 * (e - 8979.0).max(0.0)).sqrt();
        let fine = 0.3 * (4.4 * k).sin() * (-0.2 * k).exp();
        0.2 - 1e-5 * (e - 8900.0) + edge * (1.0 + fine)
    });
    let mu = mu.collect();
    (at.along(energy, 8979.0), at.cut(mu))
}

fn autobk_params(at: &At) -> AutobkParams {
    let own = AutobkParams::default();
    let (k_std, chi_std) = oscillation(&At::default());
    AutobkParams {
        rbkg: at.num("AutobkParams.rbkg", own.rbkg),
        nknots: at.unset_count("AutobkParams.nknots"),
        ek0: at.unset("AutobkParams.ek0"),
        edge_step: at.unset("AutobkParams.edge_step"),
        kmin: at.num("AutobkParams.kmin", own.kmin),
        kmax: at.unset("AutobkParams.kmax"),
        kweight: at.int("AutobkParams.kweight", own.kweight),
        dk: at.num("AutobkParams.dk", own.dk),
        nfft: at.count("AutobkParams.nfft", NFFT),
        kstep: at.num("AutobkParams.kstep", 0.1),
        nclamp: at.count("AutobkParams.nclamp", own.nclamp),
        clamp_lo: at.num("AutobkParams.clamp_lo", own.clamp_lo),
        clamp_hi: at.num("AutobkParams.clamp_hi", own.clamp_hi),
        k_std: Some(at.array("AutobkParams.k_std", k_std)),
        chi_std: Some(at.array("AutobkParams.chi_std", chi_std)),
        ..own
    }
}

fn pre_edge_params(at: &At) -> PreEdgeParams {
    PreEdgeParams {
        e0: at.unset("PreEdgeParams.e0"),
        step: at.unset("PreEdgeParams.step"),
        nnorm: at.unset_count("PreEdgeParams.nnorm"),
        nvict: at.int("PreEdgeParams.nvict", 0),
        npre: at.int("PreEdgeParams.npre", 1),
        pre1: at.unset("PreEdgeParams.pre1"),
        pre2: at.unset("PreEdgeParams.pre2"),
        norm1: at.unset("PreEdgeParams.norm1"),
        norm2: at.unset("PreEdgeParams.norm2"),
        make_flat: true,
    }
}

fn mback_params(at: &At) -> MbackParams {
    MbackParams {
        e0: at.unset("MbackParams.e0"),
        pre1: at.unset("MbackParams.pre1"),
        pre2: at.num("MbackParams.pre2", -50.0),
        norm1: at.num("MbackParams.norm1", 100.0),
        norm2: at.unset("MbackParams.norm2"),
        order: at.count("MbackParams.order", 3),
        leexiang: false,
    }
}

/// The scattering factors a table would give over the [`edge`].
fn factors(at: &At) -> (Vec<f64>, Vec<f64>) {
    let (energy, _) = edge(at);
    let f2 = energy.iter().map(|&e| if e < 8979.0 { 0.5 } else { 3.9 });
    let f1 = energy
        .iter()
        .map(|&e| (e - 8979.0).abs().max(0.5).ln() - 8.0);
    let (f1, f2) = (f1.collect(), f2.collect());
    (at.array("f1", f1), at.array("f2", f2))
}

fn edges() -> Vec<Case> {
    vec![
        ("pre_edge", |at| {
            let (energy, mu) = spectrum(at);
            says!(pre_edge(&energy, &mu, &pre_edge_params(at)))
        }),
        ("normalize", |at| {
            let mut group = scan("one", at);
            let done = normalize(&mut group, &pre_edge_params(at));
            fills!(done, group)
        }),
        ("norm_range", |at| {
            says!(norm_range(
                at.num("above", 500.0),
                at.unset("norm1"),
                at.unset("norm2"),
            ))
        }),
        ("polyfit", |at| {
            let (x, y) = spectrum_as(at, "x", "y");
            says!(polyfit(&x, &y, at.count("deg", 2)))
        }),
        ("mback", |at| {
            let (energy, mu) = spectrum(at);
            let f2 = at.array("f2", factors(&At::default()).1);
            says!(mback(&energy, &mu, &f2, None, &mback_params(at)))
        }),
        ("mback", |at| {
            let (energy, mu) = spectrum(at);
            let (f1, f2) = factors(at);
            says!(mback(&energy, &mu, &f2, Some(&f1), &mback_params(at)))
        }),
        ("mback_norm", |at| {
            let (energy, mu) = spectrum(at);
            let f2 = at.array("f2", factors(&At::default()).1);
            let p = MbackNormParams {
                e0: at.unset("MbackNormParams.e0"),
                pre1: at.unset("MbackNormParams.pre1"),
                pre2: at.unset("MbackNormParams.pre2"),
                norm1: at.unset("MbackNormParams.norm1"),
                norm2: at.unset("MbackNormParams.norm2"),
                nnorm: at.unset_count("MbackNormParams.nnorm"),
                nvict: at.int("MbackNormParams.nvict", 1),
                next_edge_energy: at.unset("MbackNormParams.next_edge_energy"),
                edge: Edge::L3,
            };
            says!(mback_norm(&energy, &mu, &f2, &p))
        }),
        ("diffkk", |at| {
            let (energy, mu) = spectrum(at);
            let (f1, f2) = factors(at);
            says!(diffkk(&energy, &mu, &f1, &f2, &mback_params(at)))
        }),
    ]
}

fn backgrounds() -> Vec<Case> {
    vec![
        ("autobk", |at| {
            let (energy, mu) = spectrum(at);
            says!(autobk(&energy, &mu, &autobk_params(at)))
        }),
        ("check_standard", |at| {
            let (k, chi) = oscillation(at);
            let (k, chi) = (at.array("k", k), at.array("chi", chi));
            says!(check_standard(&k, &chi).map(|()| Vec::<f64>::new()))
        }),
        ("autobk_delta_chi", |at| {
            let (energy, mu) = spectrum(&At::default());
            let done = autobk(&energy, &mu, &autobk_params(&At::default())).unwrap();
            says!(autobk_delta_chi(&done, at.num("err_sigma", 1.0)))
        }),
        ("autobk_group", |at| {
            let mut group = scan("one", at);
            let done = autobk_group(&mut group, &autobk_params(at), at.num("err_sigma", 1.0));
            fills!(done, group)
        }),
    ]
}

const FORMS: [DeconvForm; 2] = [DeconvForm::Lorentzian, DeconvForm::Gaussian];

/// Functions that give a value for each point of a spectrum.
fn smoothed() -> Vec<Case> {
    vec![
        ("gradient", |at| {
            let f = at.array("f", edge(at).1);
            each!(f.len(), gradient(&f))
        }),
        ("dmude", |at| {
            let (energy, mu) = spectrum(at);
            each!(energy.len(), dmude(&mu, &energy))
        }),
        ("derivative_gaps", |at| {
            let (mut energy, mu) = edge(at);
            let thrice = energy.iter_mut().skip(79).take(3);
            thrice.for_each(|e| *e = 8979.0);
            let (energy, mu) = (at.array("energy", energy), at.array("mu", mu));
            says!(derivative_gaps("cu", &energy, &mu))
        }),
        ("AlignFit::derivative", |at| {
            let (energy, mu) = spectrum(at);
            at.unswept("where the shift is fitted", &["AlignFit.range"]);
            [true, false]
                .into_iter()
                .flat_map(|smooth| {
                    let fit = AlignFit {
                        smooth,
                        ..AlignFit::default()
                    };
                    each!(energy.len(), fit.derivative(&mu, &energy))
                })
                .collect()
        }),
        ("smooth", |at| {
            let (x, y) = spectrum_as(at, "x", "y");
            [SmoothForm::Lorentzian, SmoothForm::Gaussian]
                .into_iter()
                .flat_map(|form| {
                    let done = smooth(
                        &x,
                        &y,
                        at.num("sigma", 2.0),
                        at.num("xstep", 1.0),
                        at.count("npad", 5),
                        form,
                    );
                    each!(x.len(), done)
                })
                .collect()
        }),
        ("smooth_mu", |at| {
            let mut group = scan("one", at);
            let done = smooth_mu(&mut group, at.num("sigma", 2.0), SmoothForm::Gaussian);
            fills!(done, group)
        }),
        ("xas_deconvolve", |at| {
            let (energy, norm) = spectrum_as(at, "energy", "norm");
            FORMS
                .into_iter()
                .flat_map(|form| {
                    let p = DeconvParams {
                        form,
                        esigma: at.num("DeconvParams.esigma", 1.0),
                        eshift: at.num("DeconvParams.eshift", 0.0),
                        smooth: true,
                        sgwindow: at.unset_count("DeconvParams.sgwindow"),
                        sgorder: at.count("DeconvParams.sgorder", 3),
                    };
                    each!(energy.len(), xas_deconvolve(&energy, &norm, &p))
                })
                .collect()
        }),
        ("xas_deconvolve", |at| {
            let (energy, norm) = spectrum_as(at, "energy", "norm");
            let p = DeconvParams {
                esigma: at.num("DeconvParams.esigma", 1.0),
                eshift: at.num("DeconvParams.eshift", 0.0),
                smooth: false,
                ..DeconvParams::default()
            };
            each!(energy.len(), xas_deconvolve(&energy, &norm, &p))
        }),
        ("xas_convolve", |at| {
            let (energy, norm) = spectrum_as(at, "energy", "norm");
            FORMS
                .into_iter()
                .flat_map(|form| {
                    let p = ConvParams {
                        form,
                        esigma: at.num("ConvParams.esigma", 1.0),
                        eshift: at.num("ConvParams.eshift", 0.0),
                    };
                    each!(energy.len(), xas_convolve(&energy, &norm, &p))
                })
                .collect()
        }),
        ("convolve_full", |at| {
            let (a, v) = spectrum_as(at, "a", "v");
            says!(convolve_full(&a, &v))
        }),
        ("convolve_valid", |at| {
            let (a, v) = spectrum_as(at, "a", "v");
            says!(convolve_valid(&a, &v))
        }),
    ]
}

/// Functions that bring a spectrum onto another grid.
fn resampled() -> Vec<Case> {
    use feffit::xasproc::mathutils::{find_energy_step, interp_cubic, remove_dups};
    use feffit::xasproc::rebin::{RebinMethod, RebinParams, rebin_xafs, sort_xafs};
    vec![
        ("rebin_xafs", |at| {
            let (energy, mu) = spectrum(at);
            let own = RebinParams::new(8979.0);
            let rebinned = |method| {
                let p = RebinParams {
                    e0: at.num("RebinParams.e0", own.e0),
                    pre1: at.unset("RebinParams.pre1"),
                    pre2: at.num("RebinParams.pre2", own.pre2),
                    pre_step: at.num("RebinParams.pre_step", own.pre_step),
                    xanes_step: at.unset("RebinParams.xanes_step"),
                    exafs1: at.num("RebinParams.exafs1", own.exafs1),
                    exafs2: at.unset("RebinParams.exafs2"),
                    exafs_kstep: at.num("RebinParams.exafs_kstep", own.exafs_kstep),
                    method,
                };
                says!(rebin_xafs(&energy, &mu, &p).map(|r| (r.energy, r.mu)))
            };
            [
                RebinMethod::Boxcar,
                RebinMethod::Centroid,
                RebinMethod::Spline,
            ]
            .into_iter()
            .flat_map(rebinned)
            .collect()
        }),
        ("sort_xafs", |at| {
            let (energy, mu) = spectrum(at);
            says!(sort_xafs(&energy, &mu, true, true))
        }),
        ("remove_dups", |at| {
            let mut arr = edge(at).0;
            arr.extend(arr.last().copied());
            let arr = at.array("arr", arr);
            let done = remove_dups(&arr, at.num("tiny", 0.0005));
            each!(arr.len(), (done != arr).then_some(done).ok_or("tiny"))
        }),
        ("find_energy_step", |at| {
            let energy = energies(at);
            let (ignored, averaged) = (at.num("frac_ignore", 0.01), at.count("nave", 10));
            let step = find_energy_step(&energy, ignored, averaged);
            says!((!step.is_nan()).then_some(step))
        }),
        ("interp_cubic", |at| {
            let (x, y) = spectrum_as(at, "x", "y");
            let xnew = at.array("xnew", vec![8950.0, 9000.5, 9100.5]);
            each!(xnew.len(), interp_cubic(&x, &y, &xnew))
        }),
    ]
}

/// The cursors and baselines of a XANES region.
fn cursors() -> Vec<Case> {
    use feffit::xasproc::xanes::{arctan_step, centroid, peak, valley, x_at_y};
    vec![
        ("peak", |at| {
            let (energy, y) = spectrum_as(at, "energy", "y");
            says!(peak(
                &energy,
                &y,
                at.num("lo", 8980.0),
                at.num("hi", 9050.0),
            ))
        }),
        ("valley", |at| {
            let (energy, y) = spectrum_as(at, "energy", "y");
            says!(valley(
                &energy,
                &y,
                at.num("lo", 8980.0),
                at.num("hi", 9050.0),
            ))
        }),
        ("x_at_y", |at| {
            let (energy, y) = spectrum_as(at, "energy", "y");
            says!(x_at_y(&energy, &y, at.num("target", 0.8)))
        }),
        ("arctan_step", |at| {
            let energy = energies(at);
            let step = arctan_step(
                &energy,
                at.num("amplitude", 1.0),
                at.num("center", 8979.0),
                at.num("sigma", 2.0),
            );
            each!(energy.len(), step)
        }),
        ("centroid", |at| {
            let (energy, weights) = spectrum_as(at, "energy", "weights");
            says!(centroid(&energy, &weights))
        }),
    ]
}

fn energies(at: &At) -> Vec<f64> {
    at.array("energy", edge(at).0)
}

const SIDES: [RangeSide; 2] = [RangeSide::Above, RangeSide::Below];

/// Functions that take points out of a spectrum.
fn cleaned() -> Vec<Case> {
    vec![
        ("deglitch_point_mask", |at| {
            let energy = energies(at);
            let e = at.num("e", 9000.0);
            each!(energy.len(), deglitch_point_mask(&energy, e))
        }),
        ("deglitch_range_mask", |at| {
            let energy = energies(at);
            let (e1, e2) = (at.num("e1", 9000.0), at.num("e2", 9020.0));
            let mask = deglitch_range_mask(&energy, RangeSide::Between, e1, e2);
            each!(energy.len(), mask)
        }),
        ("deglitch_range_mask", |at| {
            let energy = energies(at);
            let mask = |side| {
                let mask = deglitch_range_mask(&energy, side, at.num("e1", 9000.0), 0.0);
                each!(energy.len(), mask)
            };
            SIDES.into_iter().flat_map(mask).collect()
        }),
        ("trim_mask", |at| {
            let energy = energies(at);
            let mask = trim_mask(&energy, at.num("lo", 9000.0), at.num("hi", 9200.0));
            each!(energy.len(), mask)
        }),
        ("glitch_indices", |at| {
            let mu = at.array("mu", edge(at).1);
            says!(glitch_indices(
                &mu,
                at.num("nsig", 3.0),
                at.count("window", 7),
            ))
        }),
        ("deglitch_point", |at| {
            let mut group = scan("one", at);
            let done = deglitch_point(&mut group, at.num("e", 9000.0));
            fills!(done, group)
        }),
        ("deglitch_range", |at| {
            let mut group = scan("one", at);
            let (e1, e2) = (at.num("e1", 9000.0), at.num("e2", 9020.0));
            let done = deglitch_range(&mut group, RangeSide::Between, e1, e2);
            fills!(done, group)
        }),
        ("deglitch_range", |at| {
            let left = |side| {
                let mut group = scan("one", at);
                let done = deglitch_range(&mut group, side, at.num("e1", 9000.0), 0.0);
                fills!(done, group)
            };
            SIDES.into_iter().flat_map(left).collect()
        }),
        ("trim", |at| {
            let mut group = scan("one", at);
            let done = trim(&mut group, at.num("lo", 9000.0), at.num("hi", 9200.0));
            fills!(done, group)
        }),
        ("find_glitches", |at| {
            let group = scan("one", at);
            says!(find_glitches(&group, at.num("nsig", 3.0)))
        }),
        ("auto_deglitch", |at| {
            let mut group = scan("one", at);
            let done = auto_deglitch(&mut group, at.num("nsig", 0.5));
            fills!(done, group)
        }),
    ]
}

fn reduce_params(at: &At) -> ReduceParams {
    ReduceParams {
        pre: pre_edge_params(at),
        autobk: autobk_params(at),
        ft: ft(at, Window::Hanning),
        xftr: xr(at, Window::Hanning),
    }
}

/// The settings of a tool that takes them for a group with none, less its E0,
/// fixed step and standard.
fn fallback(at: &At) -> ReduceParams {
    let params = reduce_params(at);
    let of_one_group = [
        "PreEdgeParams.e0",
        "PreEdgeParams.step",
        "AutobkParams.ek0",
        "AutobkParams.edge_step",
        "AutobkParams.k_std",
        "AutobkParams.chi_std",
    ];
    at.unswept("one group's own, not given to another", &of_one_group);
    params
}

/// The settings of the steps after the normalization.
const LATER: [&str; 3] = ["AutobkParams", "FtParams", "XftrParams"];
const HANDED_ON: &str = "handed on, swept in the case of reduce_group";

/// [`fallback`] for a tool that hands it to [`reduce_group`] as it is: that one
/// of its settings is refused by name shows that the tool says so.
fn handed_on(at: &At) -> ReduceParams {
    let params = fallback(at);
    at.unswept(HANDED_ON, &LATER);
    params
}

/// What the numbers of a reduced group are.
fn numbers(g: &XasGroup) -> impl Debug + use<> {
    let all = [&g.norm, &g.flat, &g.bkg, &g.chi, &g.chir_mag, &g.chiq_re];
    (g.energy.clone(), g.e0, g.edge_step, all.map(Clone::clone))
}

/// A [`scan`], normalized as far as its points allow.
fn normalized(label: &str, at: &At) -> XasGroup {
    let mut g = scan(label, at);
    let _ = normalize(&mut g, &PreEdgeParams::default());
    g
}

fn process_tools() -> Vec<Case> {
    vec![
        ("reduce_group", |at| {
            let mut g = normalized("scan", at);
            let p = reduce_params(at);
            let err_sigma = at.num("err_sigma", 1.0);
            let done = reduce_group(&mut g, &p.pre, &p.autobk, &p.ft, &p.xftr, err_sigma);
            fills!(done, numbers(&g))
        }),
        ("reduce_all", |at| {
            let mut all = [normalized("scan", at)];
            let p = reduce_params(at);
            at.unswept(HANDED_ON, &LATER);
            let err_sigma = at.num("err_sigma", 1.0);
            let done = reduce_all(&mut all, &p.pre, &p.autobk, &p.ft, &p.xftr, err_sigma);
            let first = done.into_iter().next();
            first.map_or(vec!["None".to_owned()], |(_, done)| {
                fills!(done, numbers(&all[0]))
            })
        }),
        ("change_data_type", |at| {
            let mut g = normalized("scan", at);
            let done = change_data_type(&mut g, DataType::Mu, false, &handed_on(at));
            fills!(done, numbers(&g))
        }),
        ("change_data_type", |at| {
            let mut g = normalized("scan", at);
            let params = ReduceParams {
                pre: pre_edge_params(at),
                ..ReduceParams::default()
            };
            let of_one_group = ["PreEdgeParams.e0", "PreEdgeParams.step"];
            at.unswept("one group's own, not given to another", &of_one_group);
            let done = change_data_type(&mut g, DataType::Xanes, false, &params);
            fills!(done, numbers(&g))
        }),
        ("DiffForm::of", |at| {
            let g = normalized("scan", at);
            let of = |form: DiffForm| each!(g.energy.len(), form.of(&g).map(|c| c.y));
            DiffForm::ALL.into_iter().flat_map(of).collect()
        }),
        ("difference", |at| {
            let whole = normalized("standard", &At::default());
            let g = normalized("scan", at);
            let multiplier = at.num("multiplier", 1.0);
            DiffForm::ALL
                .into_iter()
                .flat_map(|form| {
                    [(&whole, &g), (&g, &whole)].map(|(standard, data)| {
                        let done = difference(standard, data, form, multiplier, false);
                        let given = done.as_ref().map_or(0, |d| d.energy.len());
                        each!(given, done.map(|d| d.diff))
                    })
                })
                .flatten()
                .collect()
        }),
        ("spline_area", |at| {
            let (x, y) = spectrum_as(at, "x", "y");
            let (lo, hi) = (at.num("lo", 8960.0), at.num("hi", 9000.0));
            says!(spline_area(&x, &y, lo, hi))
        }),
        ("log_ratio", |at| {
            let (q, re) = oscillation(at);
            let im: Vec<f64> = q
                .iter()
                .map(|q| (4.0 * q).cos() * (-0.1 * q).exp())
                .collect();
            let halved = |c: &[f64]| c.iter().map(|c| 0.5 * c).collect::<Vec<_>>();
            let data_re = at.array("ChiQ.re (data)", halved(&re));
            let data_im = at.array("ChiQ.im (data)", halved(&im));
            let re = at.array("ChiQ.re (standard)", re);
            let im = at.array("ChiQ.im (standard)", im);
            let q = at.array("q", q);
            says!(log_ratio(
                &q,
                ChiQ { re: &re, im: &im },
                ChiQ {
                    re: &data_re,
                    im: &data_im,
                },
                at.num("qmin", 3.0),
                at.num("qmax", 8.0),
                at.int("twopi", 0),
            ))
        }),
        ("log_ratio_groups", |at| {
            let of = |at: &At, scale: f64| {
                let mut g = of_chi("scan", at);
                g.chi = g.chi.map(|c| c.iter().map(|c| scale * c).collect());
                g
            };
            says!(log_ratio_groups(
                &of(&At::default(), 1.0),
                &of(at, 0.5),
                &ft(at, Window::Hanning),
                &xr(at, Window::Hanning),
                at.num("qmin", 3.0),
                at.num("qmax", 8.0),
                at.int("twopi", 0),
            ))
        }),
        ("peak_fit", peaks::<0>),
        ("peak_fit", peaks::<1>),
        ("peak_fit", peaks::<2>),
        ("peak_fit", peaks::<3>),
        ("peak_fit", peaks::<4>),
        ("peak_fit", peaks::<5>),
        ("peak_fit", peaks::<6>),
        ("peak_fit", peaks::<7>),
        ("peak_fit", peaks::<8>),
        ("white_line", |at| {
            let (energy, mu) = spectrum(at);
            let flat = at.array("flat", edge(at).1);
            says!(white_line(&energy, &mu, &flat, at.num("e0", 8979.0)))
        }),
        ("white_line_of", |at| {
            says!(white_line_of(&normalized("scan", at)))
        }),
        ("e0_by", |at| {
            let g = normalized("scan", at);
            [E0Method::Default, E0Method::ZeroCrossing]
                .into_iter()
                .flat_map(|method| says!(e0_by(&g, method, &ReduceParams::default())))
                .collect()
        }),
        ("e0_by", |at| {
            says!(e0_by(
                &normalized("scan", at),
                tabulated(at),
                &ReduceParams::default()
            ))
        }),
        ("e0_by", |at| {
            says!(e0_by(
                &normalized("scan", at),
                fraction(at),
                &ReduceParams::default()
            ))
        }),
        ("e0_by", |at| {
            let params = reduce_params(at);
            at.unswept("what is looked for", &["PreEdgeParams.e0"]);
            at.unswept("of the steps after the normalization", &LATER);
            says!(e0_by(&normalized("scan", at), E0Method::WhiteLine, &params))
        }),
        ("check_e0", |at| {
            says!(
                check_e0(&normalized("scan", at), at.num("e0", 8979.0)).map(|()| Vec::<f64>::new())
            )
        }),
        ("set_e0", |at| {
            let mut g = normalized("scan", at);
            let done = set_e0(&mut g, E0Method::Default, &handed_on(at));
            fills!(done, numbers(&g))
        }),
        ("set_e0", |at| {
            let mut g = normalized("scan", at);
            let done = set_e0(&mut g, tabulated(at), &ReduceParams::default());
            fills!(done, numbers(&g))
        }),
        ("set_e0", |at| {
            let mut g = normalized("scan", at);
            let done = set_e0(&mut g, fraction(at), &ReduceParams::default());
            fills!(done, numbers(&g))
        }),
        ("RebinGrid::check", |at| says!(rebin_grid(at).check())),
        ("RebinGrid::energies", |at| {
            says!(rebin_grid(at).energies(
                at.num("first", 8900.0),
                at.num("last", 9555.0),
                at.num("e0", 8979.0),
            ))
        }),
        ("rebin_group", |at| {
            says!(rebin_group(&normalized("scan", at), &rebin_grid(at)).map(|g| (g.energy, g.mu)))
        }),
        ("rebin_and_compute", |at| {
            let g = normalized("scan", at);
            let done = rebin_and_compute(&g, &rebin_grid(at), &handed_on(at));
            says!(done.map(|g| numbers(&g)))
        }),
    ]
}

fn tabulated(at: &At) -> E0Method {
    E0Method::Tabulated(at.num("E0Method::Tabulated", 8979.0))
}

fn fraction(at: &At) -> E0Method {
    E0Method::Fraction(at.num("E0Method::Fraction", 0.5))
}

/// A curve near `shape`'s.
fn like(shape: Shape, e: f64) -> f64 {
    let x = (e - 8980.0) / 2.0;
    let edge = 0.9 * (x.atan() / std::f64::consts::PI + 0.5);
    if shape.is_step() {
        edge
    } else {
        0.3 / (1.0 + x * x) + 0.2 * (-x * x).exp()
    }
}

/// A fit and a sum of one lineshape of each kind.
fn peaks<const SHAPE: usize>(at: &At) -> Vec<String> {
    let shape = Shape::ALL[SHAPE];
    let own = [1.0, 8979.0, 1.5, 0.8];
    let line = Lineshape {
        name: "line".to_owned(),
        shape,
        values: std::array::from_fn(|i| match shape.param_name(i) {
            "" => own[i],
            name => at.num(&format!("{}.{name}", shape.name()), own[i]),
        }),
        fixed: [false; 4],
    };
    let named = "swept through by the name the shape gives each";
    at.unswept(named, &["Lineshape.values"]);
    let (energy, mu) = edge(at);
    let flat = energy.iter().map(|&e| like(shape, e)).collect();
    let mut g = XasGroup::from_mu("scan", at.array("XasGroup.energy", energy), mu);
    let _ = normalize(&mut g, &PreEdgeParams::default());
    g.flat = Some(at.array("XasGroup.flat", flat));
    let (emin, emax) = (at.num("emin", -20.0), at.num("emax", 20.0));
    [true, false]
        .into_iter()
        .flat_map(|fit| {
            let lines = std::slice::from_ref(&line);
            says!(peak_fit(&g, PeakSpace::Flat, emin, emax, lines, fit))
        })
        .collect()
}

fn rebin_grid(at: &At) -> RebinGrid {
    RebinGrid {
        emin: at.num("RebinGrid.emin", -30.0),
        emax: at.num("RebinGrid.emax", 50.0),
        pre: at.num("RebinGrid.pre", 10.0),
        xanes: at.num("RebinGrid.xanes", 0.5),
        exafs: at.num("RebinGrid.exafs", 0.05),
    }
}

/// Edges of 1/E³ cross sections, for copper and oxygen as Elam's tables place
/// them and for the gases of an I0 chamber.
struct Cubes;

impl XrayTables for Cubes {
    fn cross_section(&self, element: &str, energies: &[f64]) -> Vec<f64> {
        let (scale, _) = Cubes::of(element);
        let edges = self.edges(element);
        let above = |e: f64| edges.iter().filter(|(_, at)| e > *at).count();
        energies
            .iter()
            .map(|&e| scale * 8f64.powi(above(e) as i32) * (1e4 / e).powi(3))
            .collect()
    }

    fn atomic_weight(&self, element: &str) -> Option<f64> {
        Some(if element == "Cu" { 63.55 } else { 16.0 })
    }

    fn edges(&self, element: &str) -> Vec<(String, f64)> {
        vec![("K".to_owned(), Cubes::of(element).1)]
    }

    fn lines(&self, _: &str) -> Vec<(String, f64, f64)> {
        vec![
            ("Ka1".to_owned(), 8047.8, 0.58),
            ("Ka2".to_owned(), 8027.8, 0.29),
        ]
    }
}

impl Cubes {
    fn of(element: &str) -> (f64, f64) {
        match element {
            "Cu" => (2800.0, 8979.0),
            "Ar" => (500.0, 3205.9),
            "Kr" => (900.0, 14326.0),
            _ => (20.0, 543.1),
        }
    }
}

fn at_sample(at: &At, run: impl Fn(Sample) -> Vec<String>) -> Vec<String> {
    let formula = [
        ("Cu".to_owned(), at.num("Sample.formula (Cu)", 1.0)),
        ("O".to_owned(), at.num("Sample.formula (O)", 1.0)),
    ];
    run(Sample {
        formula: &formula,
        absorber: "Cu",
        edge: "K",
        angle_in: at.num("Sample.angle_in", 45.0),
        angle_out: at.num("Sample.angle_out", 45.0),
    })
}

/// The corrections of a fluorescence spectrum.
fn self_absorption() -> Vec<Case> {
    vec![
        ("fluo", |at| {
            let (energy, norm) = spectrum_as(at, "energy", "norm");
            let (e0, nor1) = (at.num("e0", 8979.0), at.num("nor1", 150.0));
            let eshift = at.num("eshift", 0.0);
            at_sample(at, |s| {
                says!(fluo(&Cubes, s, &energy, &norm, e0, nor1, eshift))
            })
        }),
        ("booth", |at| {
            let (k, chi) = chi_of_k(at);
            let density = at.num("density", 6.3);
            let thickness = at.num("thickness", 5.0);
            at_sample(at, |s| {
                [0.1, 1.0]
                    .into_iter()
                    .flat_map(|scale| {
                        let chi: Vec<f64> = chi.iter().map(|c| scale * c).collect();
                        says!(booth(&Cubes, s, &k, &chi, density, thickness))
                    })
                    .collect()
            })
        }),
        ("troger", |at| {
            let (k, chi) = chi_of_k(at);
            at_sample(at, |s| each!(k.len(), troger(&Cubes, s, &k, &chi)))
        }),
        ("atoms", |at| {
            let (k, chi) = chi_of_k(at);
            at_sample(at, |s| says!(atoms(&Cubes, s, &k, &chi)))
        }),
    ]
}

/// A scan with a reference foil of its own.
fn with_foil(at: &At) -> XasGroup {
    let mut g = normalized("scan", at);
    g.reference = Some(Reference {
        mu: at.array("Reference.mu", edge(at).1),
        e0: None,
        athena: None,
    });
    g
}

/// The alignment and calibration of a scan.
fn moved() -> Vec<Case> {
    vec![
        ("align_spectra", |at| {
            let (energy, mu) = edge(&At::default());
            let energy = at.array("Spectrum.energy (standard)", energy);
            let mu = at.array("Spectrum.mu (standard)", mu);
            let (data_energy, data_mu) =
                spectrum_as(at, "Spectrum.energy (data)", "Spectrum.mu (data)");
            let standard = Spectrum {
                energy: &energy,
                mu: &mu,
                e0: at.num("Spectrum.e0 (standard)", 8979.0),
            };
            let data = Spectrum {
                energy: &data_energy,
                mu: &data_mu,
                e0: at.num("Spectrum.e0 (data)", 8980.0),
            };
            let from = at.num("AlignFit.range (from)", -20.0);
            let to = at.num("AlignFit.range (to)", 50.0);
            [false, true]
                .into_iter()
                .flat_map(|smooth| {
                    let range = (from, to);
                    says!(align_spectra(standard, data, &AlignFit { range, smooth }))
                })
                .collect()
        }),
        ("align_groups", |at| {
            let range = (
                at.num("AlignFit.range (from)", -20.0),
                at.num("AlignFit.range (to)", 50.0),
            );
            let fit = AlignFit {
                range,
                ..AlignFit::default()
            };
            let (standard, data) = (with_foil(&At::default()), with_foil(at));
            [AlignWith::Mu, AlignWith::Reference]
                .into_iter()
                .flat_map(|with| says!(align_groups(&standard, &data, with, &fit)))
                .collect()
        }),
        ("shift_group", |at| {
            let mut g = normalized("scan", at);
            g.chi = Some(Vec::new());
            let (delta, e0) = (at.num("delta", 0.5), at.unset("e0"));
            let done = shift_group(&mut g, delta, e0, &handed_on(at));
            fills!(done, numbers(&g))
        }),
        ("apply_alignment", |at| {
            let mut g = normalized("scan", at);
            g.chi = Some(Vec::new());
            let (shift, error) = (at.num("shift", 0.5), at.unset("error"));
            let done = apply_alignment(&mut g, shift, error, &handed_on(at));
            fills!(done, (numbers(&g), g.energy_shift_error))
        }),
        ("calibrate_group", |at| {
            let (from, to) = (at.num("from", 8979.5), at.num("to", 8979.0));
            let params = handed_on(at);
            [AlignWith::Mu, AlignWith::Reference]
                .into_iter()
                .flat_map(|with| {
                    let mut g = with_foil(at);
                    g.chi = Some(Vec::new());
                    let done = calibrate_group(&mut g, from, to, with, &params);
                    fills!(done, (numbers(&g), g.reference.as_ref().map(|r| r.e0)))
                })
                .collect()
        }),
    ]
}

/// Three spectra, the last two on energies of their own.
fn mixture(at: &At) -> Vec<(Vec<f64>, Vec<f64>)> {
    let (energy, mu) = edge(at);
    let bent = |by: f64| -> Vec<f64> {
        let bend = |(e, m): (&f64, &f64)| m + by * ((e - 8979.0) / 40.0).sin();
        energy.iter().zip(&mu).map(bend).collect()
    };
    let moved = |by: f64| energy.iter().map(|e| e + by).collect();
    vec![
        (energy.clone(), mu.clone()),
        (moved(0.2), bent(0.1)),
        (moved(-0.2), bent(-0.2)),
    ]
}

/// [`mixture`], the first and the last of its curves swept.
fn curves_of(at: &At) -> Vec<(Vec<f64>, Vec<f64>)> {
    let mut all = mixture(at);
    let (x, y) = std::mem::take(&mut all[0]);
    all[0] = (
        at.array("curves (first x)", x),
        at.array("curves (first y)", y),
    );
    let (x, y) = std::mem::take(&mut all[2]);
    all[2] = (
        at.array("curves (last x)", x),
        at.array("curves (last y)", y),
    );
    all
}

/// The spectra of [`mixture`] as rows on one grid, two of them swept.
fn rows_of(at: &At, first: &str, last: &str) -> Vec<Vec<f64>> {
    let mut rows: Vec<Vec<f64>> = mixture(at).into_iter().map(|(_, y)| y).collect();
    for (row, name) in [(0, first), (2, last)] {
        rows[row] = at.array(name, std::mem::take(&mut rows[row]));
    }
    rows
}

/// The tools that read several spectra as one matrix.
fn mixtures() -> Vec<Case> {
    vec![
        ("groups2matrix", |at| {
            let all = curves_of(at);
            let curves: Vec<(&[f64], &[f64])> = all.iter().map(|(x, y)| (&x[..], &y[..])).collect();
            let (xmin, xmax) = (at.num("xmin", 8960.0), at.num("xmax", 9010.0));
            says!(groups2matrix(&curves, xmin, xmax))
        }),
        ("lincombo_fit", |at| {
            let rows = &rows_of(at, "ydat", "ycomps");
            [(true, false), (true, true), (false, false), (false, true)]
                .into_iter()
                .flat_map(|(sum_to_one, bounded)| {
                    let p = LincomboParams {
                        sum_to_one,
                        bounded,
                    };
                    (1..3).flat_map(move |n| says!(lincombo_fit(&rows[0], &rows[3 - n..], &p)))
                })
                .collect()
        }),
        ("pca_train", |at| {
            says!(pca_train(&rows_of(at, "ydat (first)", "ydat (last)")))
        }),
        ("pca_fit", |at| {
            let rows: Vec<Vec<f64>> = mixture(at).into_iter().map(|(_, y)| y).collect();
            let unknown = at.array("unknown", rows[0].clone());
            let ncomps = at.count("ncomps", 1);
            match pca_train(&rows) {
                Ok(model) => [false, true]
                    .into_iter()
                    .flat_map(|rescale| says!(pca_fit(&unknown, &model, ncomps, rescale)))
                    .collect(),
                Err(e) => says!(Err::<(), _>(e)),
            }
        }),
        ("average_curves", |at| {
            let all = curves_of(at);
            let curves: Vec<(&[f64], &[f64])> = all.iter().map(|(x, y)| (&x[..], &y[..])).collect();
            says!(average_curves(&curves))
        }),
        ("resample_matrix", |at| {
            let all = curves_of(at);
            let curves: Vec<(&[f64], &[f64])> = all.iter().map(|(x, y)| (&x[..], &y[..])).collect();
            let (xmin, xmax) = (at.num("xmin", 8960.0), at.num("xmax", 9010.0));
            says!(resample_matrix(&curves, xmin, xmax, at.count("npts", 50)))
        }),
        ("peak_in_range", |at| {
            let (x, y) = spectrum_as(at, "x", "y");
            let (lo, hi) = (at.num("lo", 8980.0), at.num("hi", 9000.0));
            says!(peak_in_range(&x, &y, lo, hi))
        }),
    ]
}

fn cell(at: &At) -> Lattice {
    Lattice {
        a: at.num("Lattice.a", 3.6),
        b: at.num("Lattice.b", 3.7),
        c: at.num("Lattice.c", 3.8),
        alpha: at.num("Lattice.alpha", 90.0),
        beta: at.num("Lattice.beta", 95.0),
        gamma: at.num("Lattice.gamma", 100.0),
    }
}

fn crystal(at: &At, frac: f64) -> Crystal {
    Crystal {
        lattice: cell(at),
        sites: vec![
            Site::new("Cu", 0.0, 0.0, 0.0),
            Site::new("O", 0.5, frac, 0.5),
        ],
    }
}

fn crystals() -> Vec<Case> {
    vec![
        ("Lattice::cubic", |at| {
            says!(Lattice::cubic(at.num("a", 3.6)).vectors())
        }),
        ("Lattice::vectors", |at| says!(cell(at).vectors())),
        ("Lattice::frac_to_cart", |at| {
            says!(cell(at).frac_to_cart([0.5, at.num("frac", 0.25), 0.5]))
        }),
        ("Lattice::volume", |at| says!(cell(at).volume())),
        ("Crystal::cluster", |at| {
            let (site, size) = (at.count("absorber_index", 0), at.num("cluster_size", 6.0));
            let crystal = crystal(at, at.num("Site.frac", 0.25));
            let done = crystal.cluster(site, size, feffinp::Edge::K);
            says!(done.map(|c| c.to_feff_inp()))
        }),
        ("Crystal::cluster", |at| {
            let absorber = crystal(at, at.num("Site.frac", 0.25));
            says!(absorber.cluster(1, 6.0, feffinp::Edge::K))
        }),
        ("z_to_symbol", |at| {
            says!(z_to_symbol(at.count("z", 29) as u32))
        }),
    ]
}

#[cfg(not(feature = "spacegroup"))]
fn expanded() -> Vec<Case> {
    Vec::new()
}

#[cfg(feature = "spacegroup")]
fn expanded() -> Vec<Case> {
    vec![
        ("Crystal::expand", |at| {
            let crystal = crystal(at, at.num("Site.frac", 0.25));
            at.unswept("passed on to the crystal made", &["Lattice"]);
            says!(crystal.expand(at.count("space_group", 225) as u32))
        }),
        ("expand_sites", |at| {
            let site = Site::new("Cu", 0.0, at.num("Site.frac", 0.25), 0.0);
            says!(expand_sites(at.count("space_group", 225) as u32, &[site]))
        }),
    ]
}

/// The measured channels of a scan: energy, I0, It, I_ref and a detector.
const SCAN: [&str; 5] = ["energy", "i0", "it", "iref", "i1"];

fn columns_of(at: &At) -> ColumnFile {
    let columns = channels(at).into_iter().zip(SCAN);
    let columns = columns.map(|(c, name)| at.array(&format!("ColumnFile.columns ({name})"), c));
    ColumnFile {
        labels: SCAN.map(str::to_owned).to_vec(),
        columns: columns.collect(),
        ..ColumnFile::default()
    }
}

fn channels(at: &At) -> [Vec<f64>; 5] {
    let (energy, mu) = edge(at);
    let channel = |f: fn(f64) -> f64| mu.iter().map(|&m| f(m)).collect::<Vec<f64>>();
    [
        energy,
        channel(|_| 1e5),
        channel(|m| 1e5 * (-m).exp()),
        channel(|m| 5e4 * (-1.2 * m).exp()),
        channel(|m| 1e3 * m),
    ]
}

fn mu_specs(at: &At) -> [MuSpec; 4] {
    [
        MuSpec::Transmission {
            energy: EnergyColumn::guessed(at.count("MuSpec::Transmission.energy", 0)),
            i0: at.count("MuSpec::Transmission.i0", 1),
            it: at.count("MuSpec::Transmission.it", 2),
        },
        MuSpec::Fluorescence {
            energy: EnergyColumn::guessed(at.count("MuSpec::Fluorescence.energy", 0)),
            i0: at.count("MuSpec::Fluorescence.i0", 1),
            channels: vec![4, at.count("MuSpec::Fluorescence.channels", 4)],
        },
        MuSpec::Reference {
            energy: EnergyColumn::guessed(at.count("MuSpec::Reference.energy", 0)),
            it: at.count("MuSpec::Reference.it", 2),
            iref: at.count("MuSpec::Reference.iref", 3),
        },
        MuSpec::Raw {
            energy: EnergyColumn::guessed(at.count("MuSpec::Raw.energy", 0)),
            mu: at.count("MuSpec::Raw.mu", 4),
        },
    ]
}

fn foil_columns(at: &At) -> ReferenceColumns {
    ReferenceColumns {
        it: at.count("ReferenceColumns.it", 2),
        iref: at.count("ReferenceColumns.iref", 3),
    }
}

fn with_its_foil(done: Result<(XasGroup, Option<String>), XmuError>) -> Vec<String> {
    says!(done.map(|(g, _)| (g.energy, g.mu, g.reference.map(|r| r.mu))))
}

fn columns() -> Vec<Case> {
    const POLICIES: [MonitorPolicy; 2] =
        [MonitorPolicy::AsRecorded, MonitorPolicy::ClampNonPositive];
    vec![
        ("ColumnFile::column", |at| {
            says!(columns_of(at).column(at.count("index", 2)))
        }),
        ("ColumnFile::guess_energy_unit", |at| {
            says!(columns_of(at).guess_energy_unit(at.count("index", 0)))
        }),
        ("EnergyColumn::read", |at| {
            let column = EnergyColumn::guessed(at.count("EnergyColumn.index", 0));
            says!(column.read(&columns_of(at)))
        }),
        ("ColumnFile::sorted_by", |at| {
            says!(&columns_of(at).sorted_by(at.count("key", 2)).columns)
        }),
        ("ColumnFile::from_text_skip", |at| {
            let text = "1 1 1\ntitle\n1 2 3\n4 5 6\n";
            let read = ColumnFile::from_text_skip(text, Some(at.count("skip", 1)));
            says!(read.map(|f| f.columns))
        }),
        ("ColumnFile::from_path_skip", |at| {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
            let read = ColumnFile::from_path_skip(dir.join("cu.xmu"), at.unset_count("skip"));
            says!(read.map(|f| f.columns))
        }),
        ("MonitorPolicy::apply", |at| {
            let [_, i0, ..] = channels(at);
            let channel = at.array("channel", i0);
            let of =
                |policy: MonitorPolicy| each!(channel.len(), policy.apply(&channel).into_owned());
            POLICIES.into_iter().flat_map(of).collect()
        }),
        ("build_mu", |at| {
            let of = |spec| POLICIES.map(|p| build_mu(&columns_of(at), &spec, p));
            let all = mu_specs(at).into_iter().flat_map(of);
            all.flat_map(|done| says!(done)).collect()
        }),
        ("build_group", |at| {
            let foil = Some(foil_columns(at));
            let of = |spec| with_its_foil(build_group(&columns_of(at), &spec, foil, POLICIES[0]));
            mu_specs(at).into_iter().flat_map(of).collect()
        }),
        ("make_xmu_batch", |at| {
            let (files, foil) = ([columns_of(at)], Some(foil_columns(at)));
            let of = |spec| make_xmu_batch(&files, &spec, foil, POLICIES[1]);
            let all = mu_specs(at).into_iter().flat_map(of);
            all.flat_map(with_its_foil).collect()
        }),
        ("transmission_mu", |at| {
            let [_, i0, it, ..] = channels(at);
            let (num, den) = (at.array("num", i0), at.array("den", it));
            each!(num.len(), transmission_mu(&num, &den))
        }),
        ("fluorescence_mu", |at| {
            let [_, i0, _, _, i1] = channels(at);
            let (signal, i0) = (at.array("signal", i1), at.array("i0", i0));
            each!(signal.len(), fluorescence_mu(&signal, &i0))
        }),
        ("sum_channels", |at| {
            let [_, first, second, ..] = channels(at);
            let first = at.array("channels (first)", first);
            let second = at.array("channels (second)", second);
            each!(first.len(), sum_channels(&[&first, &second]))
        }),
    ]
}

fn at_session(at: &At, run: impl Fn(&mut Session, usize) -> bool) -> Vec<String> {
    let mut s = Session::default();
    for label in ["a", "b", "c"] {
        s.add_group(XasGroup::from_mu(label, vec![1.0], vec![1.0]));
    }
    s.set_selected(1, true);
    let done = run(&mut s, at.count("idx", 1));
    let labels: Vec<_> = s.groups.iter().map(|g| g.label.clone()).collect();
    fills!(done, (labels, s.current, s.selected.clone()))
}

fn sessions() -> Vec<Case> {
    vec![
        ("Session::remove_group", |at| {
            at_session(at, |s, idx| s.remove_group(idx).is_some())
        }),
        ("Session::move_group", |at| {
            [
                at_session(at, |s, idx| s.move_group(idx, true)),
                at_session(at, |s, idx| s.move_group(idx, false)),
            ]
            .concat()
        }),
        ("Session::is_selected", |at| {
            at_session(at, |s, idx| s.is_selected(idx))
        }),
        ("Session::set_selected", |at| {
            at_session(at, |s, idx| {
                s.set_selected(idx, true);
                s.is_selected(idx)
            })
        }),
        ("Shape::param_name", |at| {
            says!(Shape::Voigt.param_name(at.count("i", 3)))
        }),
        ("FeffInp::potential", |at| {
            let inp = FeffInp::parse("POTENTIALS\n0 29\n1 8\nATOMS\n0 0 0 0\n2 0 0 1\n").unwrap();
            says!(inp.potential(at.count("ipot", 1)).map(|p| p.ipot))
        }),
    ]
}

/// What the peak of height and centre `p` lacks of the one to be found.
fn off_a_peak(p: &[f64]) -> Vec<f64> {
    let at = (0..40).map(|i| 0.1 * f64::from(i));
    at.map(|x| p[0] * (-(x - p[1]).powi(2)).exp() - 2.0 * (-(x - 1.5).powi(2)).exp())
        .collect()
}

/// What a least-squares fit says, a fit it does not start being nothing.
/// The start of a fit of a line's coefficients, or as many as are swept.
fn a_line(at: &At) -> Vec<f64> {
    at.cut(vec![0.5, 0.1])
}

/// Two points' distance from the line of coefficients `p`.
fn off_a_line(p: &[f64]) -> Vec<f64> {
    let at = |x: f64| p.iter().rev().fold(0.0, |y, c| y * x + c);
    vec![at(1.0) - 1.0, at(2.0) - 3.0]
}

fn solved(fit: LmResult) -> Vec<String> {
    says!(fit.best().map(|best| (best, fit.fnorm, fit.covar())))
}

fn lm_config(at: &At) -> LmConfig {
    LmConfig {
        ftol: at.num("LmConfig.ftol", 1e-8),
        xtol: at.num("LmConfig.xtol", 1e-8),
        gtol: at.num("LmConfig.gtol", 0.0),
        maxfev: at.int("LmConfig.maxfev", 200),
        epsfcn: at.num("LmConfig.epsfcn", 1e-10),
        factor: at.num("LmConfig.factor", 100.0),
    }
}

fn solvers() -> Vec<Case> {
    vec![
        ("lmdif", |at| {
            let x0 = [at.num("x0 (height)", 1.0), at.num("x0 (centre)", 1.2)];
            solved(lmdif(off_a_peak, &x0, &lm_config(at)))
        }),
        ("try_lmdif", |at| {
            let x0 = [at.num("x0 (height)", 1.0), at.num("x0 (centre)", 1.2)];
            let fit = try_lmdif(|p| Ok::<_, ()>(off_a_peak(p)), &x0, &lm_config(at));
            solved(fit.unwrap())
        }),
        ("lmfit_leastsq", |at| {
            let x0 = [at.num("x0 (height)", 1.0), at.num("x0 (centre)", 1.2)];
            let cfg = LmfitConfig {
                ftol: at.num("LmfitConfig.ftol", 1e-8),
                xtol: at.num("LmfitConfig.xtol", 1e-8),
                gtol: at.num("LmfitConfig.gtol", 0.0),
                epsfcn: at.num("LmfitConfig.epsfcn", 1e-10),
            };
            match lmfit_leastsq(|p| Ok(off_a_peak(p)), &x0, &cfg, || ()) {
                Ok(fit) => solved(fit),
                Err(()) => vec!["None".to_owned()],
            }
        }),
        ("lmdif", |at| {
            solved(lmdif(off_a_line, &a_line(at), &lm_config(at)))
        }),
        ("try_lmdif", |at| {
            let fit = try_lmdif(|p| Ok::<_, ()>(off_a_line(p)), &a_line(at), &lm_config(at));
            solved(fit.unwrap())
        }),
        ("lmfit_leastsq", |at| {
            let cfg = LmfitConfig::default();
            match lmfit_leastsq(|p| Ok(off_a_line(p)), &a_line(at), &cfg, || ()) {
                Ok(fit) => solved(fit),
                Err(()) => vec!["None".to_owned()],
            }
        }),
        ("enorm", |at| {
            says!(enorm(&at.array("x", oscillation(at).1)))
        }),
        ("uncertainty", |at| {
            says!(uncertainty(at.num("variance", 4.0), at.num("misfit", 1e-3)))
        }),
        ("Parameters::set_var_values", |at| {
            bounded_at(at, |p, v| p.set_var_values(v))
        }),
        ("Parameters::set_var_internal", |at| {
            bounded_at(at, |p, v| p.set_var_internal(v))
        }),
        ("Transform::fftr", |at| {
            at_transform(at, FitSpace::R, |t| says!(t.fftr(&complex(at, "chir"))))
        }),
        ("DataSet::model_chi_sum", |at| {
            at_data_sets(at, |ds| match ds.prepare_fit(None) {
                Ok(()) => says!(ds.model_chi_sum()),
                refused => says!(refused),
            })
        }),
        ("DataSet::set_bkg_coefs", |at| {
            at_data_sets(at, |ds| {
                ds.enable_refine_bkg();
                let done = ds.prepare_fit(None);
                let mut coefs = vec![0.0; ds.bkg_nspline()];
                if let Some(c) = coefs.first_mut() {
                    *c = at.num("coefs", 0.01);
                }
                match done {
                    Ok(()) => says!(ds.set_bkg_coefs(&coefs).and_then(|()| ds.residual(false))),
                    refused => says!(refused),
                }
            })
        }),
    ]
}

fn bounded_at(at: &At, set: fn(&mut Parameters, &[f64])) -> Vec<String> {
    let mut p = Parameters::new();
    p.add_var_bounded("sig (value)", 0.003, 0.0, 0.1).unwrap();
    p.add_var("amp", 1.0);
    at.unswept("each of them by its own name", &["internal", "vals"]);
    let own = vec![at.num("sig", 0.004), at.num("amp", 0.9)];
    set(&mut p, &at.cut(own));
    let done = p.update_constraints();
    fills!(done, p.symbols())
}

/// Functions of data alone, or of a place in them.
fn lookups() -> Vec<Case> {
    vec![
        ("find_e0", |at| {
            let (energy, mu) = spectrum(at);
            says!(find_e0(&energy, &mu))
        }),
        ("XasGroup::e0_or_find", |at| {
            says!(scan("scan", at).e0_or_find())
        }),
        ("XasGroup::k_reach", |at| {
            let mut g = scan("scan", at);
            g.e0 = Some(at.num("XasGroup.e0", 8979.0));
            says!(g.k_reach())
        }),
        ("AlignWith::edge", |at| {
            let foil = with_foil(at);
            let of = |with: AlignWith| says!(with.edge(&foil));
            [AlignWith::Mu, AlignWith::Reference]
                .into_iter()
                .flat_map(of)
                .collect()
        }),
        ("energy_rows", |at| {
            let (energy, y) = spectrum_as(at, "energy", "y");
            each!(energy.len(), energy_rows(&energy, &y).1)
        }),
        ("remove_nans2", |at| {
            let (a, b) = spectrum_as(at, "a", "b");
            each!(a.len(), remove_nans2(&a, &b).0)
        }),
        ("complex_phase", |at| {
            let (re, im) = chi_of_k_as(at, "re", "im");
            each!(re.len(), complex_phase(&re, &im))
        }),
        ("drop_indices_mask", |at| {
            let energy = energies(at);
            let mask = drop_indices_mask(&energy, &[at.count("drop", 3)]);
            each!(energy.len(), mask)
        }),
        ("select", |at| {
            let points = edge(at).0;
            let mask = vec![true; points.len()];
            each!(mask.len(), select(&mask, &at.array("arr", points)))
        }),
        ("index_of", |at| {
            says!(index_of(
                &at.array("array", edge(at).0),
                at.num("value", 9000.0)
            ))
        }),
        ("finite_span", |at| {
            says!(finite_span(at.array("vs", edge(at).0)))
        }),
        ("index_nearest", |at| {
            says!(index_nearest(
                &at.array("array", edge(at).0),
                at.num("value", 9000.0)
            ))
        }),
    ]
}

fn merged(a: &XasGroup, b: &XasGroup, by: MergeWeight) -> Vec<String> {
    let done = merge_groups(&[a, b], MergeSpace::Mu, by);
    says!(done.map(|m| (numbers(&m.group), m.group.mu, m.group.stddev)))
}

/// A project of one record that says nothing of how it was reduced.
fn silent_project(at: &At) -> AthenaProject {
    let g = normalized("a", at);
    let mut project = AthenaProject::from_groups([&g], &ReduceParams::default(), "test").project;
    for r in &mut project.records {
        r.args
            .retain(|(k, _)| ["label", "is_xmu"].contains(&k.as_str()));
    }
    project
}

/// Spectra as projects hold them, and the steps that compute them.
fn projects() -> Vec<Case> {
    vec![
        ("merge_groups", |at| {
            let mut a = normalized("a", at);
            a.importance = Some(at.num("importance", 2.0));
            merged(&a, &normalized("b", at), MergeWeight::Importance)
        }),
        ("merge_groups", |at| {
            let mut a = normalized("a", at);
            a.edge_step = Some(at.num("edge_step", 1.0));
            merged(&a, &normalized("b", at), MergeWeight::EdgeStep)
        }),
        ("Stages::run", |at| {
            let mut g = normalized("a", at);
            let done = Stages::Background.run(&mut g, &reduce_params(at));
            fills!(done, numbers(&g))
        }),
        ("Stages::run", |at| {
            let mut g = of_chi("a", at);
            let p = ReduceParams {
                ft: ft(at, Window::Hanning),
                xftr: xr(at, Window::Hanning),
                ..ReduceParams::default()
            };
            let done = Stages::Transform.run(&mut g, &p);
            fills!(done, numbers(&g))
        }),
        ("compute_like", |at| {
            let like = normalized("a", at);
            let mut g = like.clone();
            let done = compute_like(&mut g, &like, How::Merge(MergeSpace::Mu), &handed_on(at));
            fills!(done, numbers(&g))
        }),
        ("AthenaProject::from_groups", |at| {
            let mut g = normalized("a", at);
            g.importance = Some(at.num("importance", 1.0));
            let made = AthenaProject::from_groups([&g], &fallback(at), "test");
            let placeless = [
                "AutobkParams.kstep",
                "FtParams.kstep",
                "FtParams.rmax_out",
                "XftrParams.qmax_out",
            ];
            at.unswept("without a place in the format", &placeless);
            let ranges = [
                "PreEdgeParams.pre1",
                "PreEdgeParams.pre2",
                "PreEdgeParams.norm1",
                "PreEdgeParams.norm2",
            ];
            at.unswept("read off the group, which holds the ranges used", &ranges);
            let lost = made.notes.into_iter().find(|n| n.contains("no number"));
            fills!(lost.map_or(Ok(()), Err), made.project.to_text())
        }),
        ("AthenaProject::to_groups", |at| {
            let done = silent_project(at).to_groups(&fallback(at)).reduce(|| ());
            let demeters = [
                "AutobkParams.clamp_lo",
                "AutobkParams.clamp_hi",
                "XftrParams.qmax_out",
            ];
            at.unswept("Demeter's own where the record has none", &demeters);
            done.groups
                .into_iter()
                .map(|(g, done)| fills!(done, numbers(&g)).concat())
                .collect()
        }),
    ]
}

/// Functions of mathematics: at a number outside their domain they give a NaN
/// and past the largest number an infinite one, as they are documented to.
fn mathematics() -> Vec<Case> {
    vec![
        ("Expr::eval", |at| {
            let e = feffit::params::parse("2 * a + 1").unwrap();
            says!(e.eval(&[("a".to_owned(), at.num("sym", 0.5))].into()))
        }),
        ("Expr::eval_dual", |at| {
            let e = feffit::params::parse("2 * a + 1").unwrap();
            let sym = [("a".to_owned(), at.num("sym", 0.5))].into();
            let slope = at.num("grads", 1.0);
            let grads = [("a".to_owned(), at.cut(vec![slope, 0.0]))].into();
            says!(e.eval_dual(&sym, &grads))
        }),
        ("ktoe", |at| {
            let k = at.num("k", 2.0);
            says!((feffdat::ktoe(k), mathutils::ktoe(k)))
        }),
        ("etok", |at| {
            let energy = at.num("energy", 2.0);
            says!((feffdat::etok(energy), mathutils::etok(energy)))
        }),
        ("gamma", |at| says!(feffdat::gamma(at.num("x", 2.5)))),
        ("i0", |at| {
            says!(feffit::xafsft::bessel::i0(at.num("x", 2.5)))
        }),
        ("erf", |at| says!(erf(at.num("x", 0.5)))),
        ("erfc", |at| says!(erfc(at.num("a", 0.5)))),
        ("given", |at| {
            says!(given(at.num("v", 0.0014), "0.001".to_owned()))
        }),
        ("found", |at| {
            let (v, err) = (at.num("v", 0.0014), at.num("err", 2e-5));
            says!(found(v, err, "0.001".to_owned()))
        }),
        ("value_and_error", |at| {
            let (v, err) = (at.num("v", 0.0014), at.num("err", 2e-5));
            says!(value_and_error(v, err, 3))
        }),
        ("statistic", |at| says!(statistic(at.num("v", 0.0014), 3))),
        ("t_ppf", |at| {
            let df = at.num("df", 500.0);
            [0.8413, 0.4, 0.01]
                .map(|p| says!(t_ppf(at.num("p", p), df)))
                .concat()
        }),
        ("atomic_mass", |at| {
            says!(feffdat::atomic_mass(at.int("iz", 29).into()))
        }),
        ("interp_linear", |at| {
            let (xp, fp) = chi_of_k_as(at, "xp", "fp");
            says!(feffdat::interp_linear(at.num("xq", 2.02), &xp, &fp))
        }),
        ("interp_linear", |at| {
            let (x, y) = chi_of_k_as(at, "x", "y");
            let xnew = at.array("xnew", vec![at.num("xq", 2.02)]);
            says!(mathutils::interp_linear(&xnew, &x, &y))
        }),
        ("CubicSpline::eval", |at| {
            let (x, y) = oscillation(at);
            says!(CubicSpline::new(&x, &y).map(|s| s.eval(at.num("t", 2.02))))
        }),
        ("CubicSpline::new", |at| {
            let (x, y) = chi_of_k_as(at, "x", "y");
            says!(CubicSpline::new(&x, &y).map(|s| s.eval(2.02)))
        }),
        ("Parameters::var_scale_gradients", |at| {
            let mut p = Parameters::new();
            p.add_var_bounded("sig", 0.003, 0.0, 0.1).unwrap();
            p.add_var("amp", 1.0);
            says!(p.var_scale_gradients(&at.cut(vec![at.num("internal", 0.1), 1.0])))
        }),
    ]
}

fn cases() -> Vec<Case> {
    [
        transforms(),
        feffdat(),
        data_sets(),
        backgrounds(),
        edges(),
        smoothed(),
        cleaned(),
        resampled(),
        cursors(),
        process_tools(),
        self_absorption(),
        moved(),
        mixtures(),
        crystals(),
        expanded(),
        columns(),
        sessions(),
        solvers(),
        lookups(),
        projects(),
    ]
    .concat()
}

/// Types the crate fills from a file or from numbers it has checked: their own
/// functions are no way in for a number.
const FILLED: [&str; 16] = [
    "Alignment",
    "AthenaRecord",
    "Autobk",
    "Cluster",
    "DiffKK",
    "E0By",
    "Expr",
    "FeffDatFile",
    "FeffInp",
    "LmResult",
    "Mback",
    "MuSpec",
    "PcaFit",
    "PcaModel",
    "PeakFit",
    "Session",
];

/// Types that hold data, of as many points as the caller likes.
const DATA: [&str; 5] = ["ChiQ", "ColumnFile", "GeomAtom", "Spectrum", "XasGroup"];

/// Functions given a number, or data, that have no case, and why.
const WITHOUT_A_CASE: [(&str, &[&str]); 4] = [
    (
        "keeps the number for the function that uses it",
        &[
            "EnergyColumn::guessed",
            "FeffPath::with_params",
            "PathParams::defaults",
            "PathSpec::defaults",
            "RebinParams::new",
            "Site::new",
        ],
    ),
    (
        "gives or sets what a data set or a path holds, computed in the cases of others",
        &[
            "DataSet::bkg_knots",
            "DataSet::bkg_nspline",
            "DataSet::chi_interp",
            "DataSet::data_chi",
            "DataSet::data_k",
            "DataSet::enable_refine_bkg",
            "DataSet::epsilon_k",
            "DataSet::epsilon_r",
            "DataSet::fit_k_range",
            "DataSet::fit_r_range",
            "DataSet::model_k",
            "DataSet::n_idp",
            "DataSet::new",
            "DataSet::refine_bkg",
            "DataSet::transform",
            "FeffPath::feffdat",
            "FeffPath::file_bytes",
            "FeffPath::share_file_bytes",
        ],
    ),
    (
        "gives or sets what a group or a table holds, and computes nothing",
        &[
            "AlignWith::e0_note",
            "AlignWith::for_pair",
            "AlignWith::spectrum",
            "AthenaArgs::absorber",
            "ColumnFile::guess_roles",
            "ColumnFile::label_index",
            "ColumnFile::label_roles",
            "ColumnFile::ncols",
            "ColumnFile::nrows",
            "ColumnFile::role_index",
            "Draft::of",
            "Draft::of_foil",
            "Grid::new",
            "Group::add",
            "Group::check_length",
            "Group::describe",
            "Group::label_rows",
            "Group::member",
            "Group::plot",
            "Group::rows",
            "Group::section",
            "Group::take_field",
            "Member::as_group",
            "PreEdgeParams::or_found",
            "ProjectError::inside",
            "Session::add_group",
            "Stages::of",
            "XasGroup::back_ft_window_note",
            "XasGroup::background_note",
            "XasGroup::background_window_note",
            "XasGroup::clear_derived",
            "XasGroup::e0_note",
            "XasGroup::e0_or_setting",
            "XasGroup::from_chi",
            "XasGroup::from_mu",
            "XasGroup::ft_window_note",
            "XasGroup::importance",
            "XasGroup::is_difference",
            "XasGroup::is_empty",
            "XasGroup::len",
            "XasGroup::made",
            "XasGroup::notes",
            "XasGroup::settings",
            "XasGroup::standard_note",
            "XasGroup::tells_e0_of",
            "check",
            "entry",
            "place_of_group",
            "put",
            "put_groups",
            "recorded_edge",
            "save",
            "take",
            "take_groups",
        ],
    ),
    (
        "runs in the case of the function next to it",
        &["Expr::eval_ctx", "Expr::eval_dual_ctx", "Imported::reduce"],
    ),
];

#[test]
fn every_number_a_function_is_given_is_swept() {
    let mut swept: BTreeMap<&str, (BTreeSet<String>, BTreeMap<&str, &str>)> = BTreeMap::new();
    let run = |&(function, run): &Case| (function, call(function.to_owned(), run, At::default()));
    let all = [cases(), mathematics()].concat();
    let all: Vec<_> = all.par_iter().map(run).collect();
    for (function, done) in all {
        let (asked, unswept) = swept.entry(function).or_default();
        let (_, at) = done.unwrap();
        let names = at.asked.into_inner().into_keys();
        asked.extend(names.map(|n| n.split(" (").next().unwrap().to_owned()));
        unswept.extend(at.unswept.into_inner());
    }
    let given = sources::numbers(&FILLED, &DATA);
    let mut wrong = Vec::new();
    let known: Vec<&str> = WITHOUT_A_CASE
        .iter()
        .flat_map(|(_, f)| *f)
        .copied()
        .collect();
    for (function, names) in &given {
        let known = known.contains(&&function[..]);
        match swept.get(&function[..]) {
            None if !known => wrong.push(format!("{function} has no case, for {names:?}")),
            Some(_) if known => wrong.push(format!("{function} has a case")),
            Some((asked, unswept)) => {
                let one_of = |of: &str| asked.iter().any(|a| a.starts_with(of));
                let asked = |n: &str| asked.contains(n) || n.ends_with('.') && one_of(n);
                let left = |n: &&String| !asked(n) && !is_in(unswept, n);
                let left: Vec<_> = names.iter().filter(left).collect();
                if !left.is_empty() {
                    wrong.push(format!("{function} is not swept through {left:?}"));
                }
            }
            None => {}
        }
    }
    let gone = swept
        .keys()
        .chain(&known)
        .filter(|f| !given.contains_key(**f));
    wrong.extend(gone.map(|f| format!("{f} is given no number, or is gone")));
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// Public fields of types that keep state in private ones, and why none of it
/// is wrong when one is given another value.
const REPLACED_FREELY: [(&str, &[&str]); 3] = [
    (
        "read anew by each computation",
        &[
            "DataSet.interp",
            "DataSet.paths",
            "FeffPath.params",
            "FeffPath.use_path",
        ],
    ),
    (
        "written by calc_chi, and read by no computation before that",
        &["FeffPath.chi", "FeffPath.chi_imag", "FeffPath.k"],
    ),
    (
        "what a search found, which no function is given back",
        &[
            "LmResult.fjac",
            "LmResult.fnorm",
            "LmResult.fvec",
            "LmResult.info",
            "LmResult.ipvt",
            "LmResult.nfev",
        ],
    ),
];

/// A type that computes what it keeps in private fields shows what it computed
/// it from through functions alone, so no caller can part the two.
#[test]
fn no_field_state_was_computed_from_can_be_replaced() {
    let free: BTreeSet<String> = REPLACED_FREELY
        .iter()
        .flat_map(|(_, fields)| *fields)
        .map(|f| (*f).to_owned())
        .collect();
    let found = sources::public_beside_private();
    let wrong: Vec<_> = found.symmetric_difference(&free).collect();
    assert!(
        wrong.is_empty(),
        "public beside private state with no reason, or gone: {wrong:?}"
    );
}

/// Functions that leave a group with no results when they fail, and why.
const EMPTIES: [(&str, &[&str]); 1] = [(
    "asked for the results of new settings, which the old results are not",
    &["Stages::run", "reduce_all", "reduce_group"],
)];

/// Each function that changes a group, called with a number it cannot compute
/// with, and what it says then.
type Failing = (&'static str, fn(&mut XasGroup) -> Option<String>);

fn failing() -> Vec<Failing> {
    fn said<T, E: Display>(done: Result<T, E>) -> Option<String> {
        done.err().map(|e| e.to_string())
    }
    fn no_fft() -> ReduceParams {
        let mut p = ReduceParams::default();
        p.autobk.nfft = 0;
        p
    }
    fn pre() -> PreEdgeParams {
        PreEdgeParams {
            e0: Some(f64::NAN),
            ..PreEdgeParams::default()
        }
    }
    const NAN: f64 = f64::NAN;
    vec![
        ("normalize", |g| said(normalize(g, &pre()))),
        ("autobk_group", |g| {
            said(autobk_group(g, &no_fft().autobk, 1.0))
        }),
        ("xftf_group", |g| {
            let ft = FtParams {
                kstep: 0.0,
                ..FtParams::default()
            };
            said(xftf_group(g, &ft))
        }),
        ("xftr_group", |g| {
            let xr = XftrParams {
                rmin: NAN,
                ..XftrParams::default()
            };
            said(xftr_group(g, &xr))
        }),
        ("deglitch_point", |g| said(deglitch_point(g, NAN))),
        ("deglitch_range", |g| {
            said(deglitch_range(g, RangeSide::Between, 9100.0, NAN))
        }),
        ("auto_deglitch", |g| said(auto_deglitch(g, NAN))),
        ("trim", |g| said(trim(g, NAN, 9500.0))),
        ("smooth_mu", |g| {
            said(smooth_mu(g, NAN, SmoothForm::Gaussian))
        }),
        ("shift_group", |g| {
            said(shift_group(g, 1.5, Some(8980.0), &no_fft()))
        }),
        ("apply_alignment", |g| {
            said(apply_alignment(g, 1.5, Some(0.1), &no_fft()))
        }),
        ("calibrate_group", |g| {
            said(calibrate_group(g, 8979.0, 8980.5, AlignWith::Mu, &no_fft()))
        }),
        ("calibrate_group", |g| {
            let by_foil = AlignWith::Reference;
            said(calibrate_group(g, 8979.0, 8980.5, by_foil, &no_fft()))
        }),
        ("set_e0", |g| said(set_e0(g, E0Method::Default, &no_fft()))),
        ("change_data_type", |g| {
            said(change_data_type(g, DataType::Mu, true, &no_fft()))
        }),
        ("compute_like", |g| {
            let like = g.clone();
            let how = How::Merge(MergeSpace::Mu);
            said(compute_like(g, &like, how, &no_fft()))
        }),
    ]
}

/// A change that fails is no change: the group keeps its data, its settings
/// and the results of them. The functions are read from the sources.
#[test]
fn a_group_whose_change_fails_is_left_as_it_was() {
    let own = At::default();
    let mut group = with_foil(&own);
    autobk_group(&mut group, &AutobkParams::default(), 1.0).unwrap();
    assert!(xftf_group(&mut group, &FtParams::default()).unwrap());
    let was = format!("{group:?}");
    let mut wrong = Vec::new();
    for (function, change) in failing() {
        let mut g = group.clone();
        if change(&mut g).is_none() {
            wrong.push(format!("{function} does not fail"));
        }
        if format!("{g:?}") != was {
            wrong.push(format!("{function} leaves the group changed"));
        }
    }
    let mut known: BTreeSet<String> = failing().iter().map(|(f, _)| (*f).to_owned()).collect();
    known.extend(
        EMPTIES
            .iter()
            .flat_map(|(_, f)| *f)
            .map(|f| (*f).to_owned()),
    );
    let found = sources::changing("XasGroup");
    let unknown = found.symmetric_difference(&known);
    wrong.extend(unknown.map(|f| format!("{f} has no failing case, or is gone")));
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// Every energy is as far from one that large: none is the nearest.
#[test]
fn no_point_is_nearest_to_an_energy_without_bounds() {
    let (energy, _) = spectrum(&At::default());
    for e in [f64::INFINITY, 1e300] {
        let point = says!(deglitch_point_mask(&energy, e));
        let above = says!(deglitch_range_mask(&energy, RangeSide::Above, e, 0.0));
        for text in [point, above].concat() {
            assert_eq!(kind(&text), Kind::Refused, "{e}: {text}");
        }
    }
}

/// A function called with one parameter at a value swept through it, and what
/// it said with that parameter's own.
struct Call<'a> {
    function: &'a str,
    param: &'a str,
    value: Value,
    own: &'a str,
}

/// What each of `cases`, at its own numbers and with each in turn at the values
/// swept through it, says that `wrong` finds wrong; of the arrays the function
/// is given, or of all the others.
fn sweep(
    cases: &[Case],
    arrays: bool,
    values: impl Fn(&str, &str, Value) -> Vec<Value> + Sync,
    wrong: impl Fn(&Call, &str) -> Option<String> + Sync,
) -> Vec<String> {
    cases
        .par_iter()
        .flat_map(|&(function, run)| {
            let own = call(function.to_owned(), run, At::default());
            let (said, at) = match own {
                Ok(done) => done,
                Err(why) => return vec![format!("{function} {why}")],
            };
            let mut found: Vec<String> = said
                .iter()
                .filter_map(|text| match kind(text) {
                    Kind::Computed => not_finite(text),
                    _ => Some(format!("does not run: {text}")),
                })
                .map(|why| format!("{function} as it is {why}"))
                .collect();
            let mut asked = at.asked.into_inner();
            asked.retain(|_, own| own.of_an_array() == arrays);
            let alone = asked.len() == 1;
            let calls: Vec<(String, Value)> = asked
                .into_iter()
                .flat_map(|(param, own)| {
                    values(function, &param, own)
                        .into_iter()
                        .map(move |v| (param.clone(), v))
                })
                .filter(|(_, v)| !(alone && matches!(v, Value::Length(_))))
                .collect();
            found.par_extend(calls.into_par_iter().filter_map(|(param, value)| {
                let name = format!("{function} with {param} = {value:?}");
                let at = At {
                    swept: Some((param.clone(), value)),
                    ..At::default()
                };
                match call(name.clone(), run, at) {
                    Err(why) => Some(format!("{name} {why}")),
                    Ok((now, _)) => now
                        .iter()
                        .enumerate()
                        .find_map(|(i, text)| {
                            let call = Call {
                                function,
                                param: &param,
                                value,
                                own: said.get(i).map_or("", String::as_str),
                            };
                            wrong(&call, text)
                        })
                        .map(|why| format!("{name}: {why}")),
                }
            }));
            found
        })
        .collect()
}

#[test]
fn every_number_is_computed_with_or_refused_by_name() {
    std::panic::set_hook(Box::new(|_| ()));
    let mut found = sweep(
        &cases(),
        false,
        |_, _, own| own.swept(),
        |c, text| wrong(text, c.param, c.value),
    );
    found.extend(sweep(
        &mathematics(),
        false,
        |_, _, own| own.swept(),
        |_, _| None,
    ));
    let _ = std::panic::take_hook();
    assert!(found.is_empty(), "\n{}", found.join("\n"));
}

/// What a user calls an array or a number a caller knows by another name.
const IN_WORDS: [(&str, &str); 8] = [
    ("e0", "from"),
    ("e0", "tabulated"),
    ("x", "curves"),
    ("y", "curves"),
    ("energies", "energy"),
    ("μ(e)", "mu"),
    ("χ(k)", "chi"),
    ("k", "explicit"),
];

/// Whether `text` speaks of the array or number `own`.
fn names(text: &str, own: &str) -> bool {
    let (text, own) = (spoken(text), spoken(own));
    text.contains(&own)
        || IN_WORDS.iter().any(|(word, of)| {
            let mut said = text.split([' ', '[', ',', ':']);
            *of == own && said.any(|w| w.trim_start_matches("err(") == *word)
        })
}

/// Functions whose answer a point of an array that is no number leaves gaps
/// in, why they compute all the same, and the most numbers it may spoil.
const GAPS: [(&str, usize, &[&str]); 8] = [
    (
        "has a gap at the point, or next to it",
        6,
        &[
            "AlignWith::edge",
            "ColumnFile::column",
            "DiffForm::of",
            "EnergyColumn::read",
            "MonitorPolicy::apply",
            "arctan_step",
            "auto_deglitch",
            "average_curves",
            "build_mu",
            "deglitch_point",
            "deglitch_range",
            "difference",
            "dmude",
            "fluorescence_mu",
            "gradient",
            "merge_groups",
            "rebin_group",
            "rebin_xafs",
            "remove_dups",
            "select",
            "sum_channels",
            "transmission_mu",
            "trim",
        ],
    ),
    (
        "keeps the point in the group, and a gap there in what it computes",
        8,
        &[
            "AthenaProject::from_groups",
            "Stages::run",
            "apply_alignment",
            "autobk",
            "autobk_group",
            "calibrate_group",
            "change_data_type",
            "compute_like",
            "normalize",
            "reduce_all",
            "reduce_group",
            "set_e0",
            "shift_group",
        ],
    ),
    (
        "is, for each point, a sum over many",
        299,
        &[
            "AlignFit::derivative",
            "convolve_full",
            "convolve_valid",
            "enorm",
        ],
    ),
    (
        "takes the last point at or below a bound, and −∞ is below any",
        1,
        &["index_of", "peak", "valley"],
    ),
    (
        "sorts by energy, so that the rows after one without move up",
        100,
        &["ColumnFile::sorted_by", "build_group", "make_xmu_batch"],
    ),
    (
        "sorts by energy too, so that a point at −∞ moves those before it, \
         and what it computes of them, one place on",
        120,
        &["AthenaProject::to_groups"],
    ),
    (
        "counts the turns from the start, and −∞ is one",
        200,
        &["complex_phase"],
    ),
    (
        "gives the f1 it was given back, and does not compute with it",
        1,
        &["mback"],
    ),
];

/// Functions given arrays of different lengths that compute, and why.
const UNPAIRED: [(&str, &[&str]); 5] = [
    (
        "takes the points both have, or has a gap at the others",
        &[
            "AlignFit::derivative",
            "XasGroup::e0_or_find",
            "centroid",
            "complex_phase",
            "derivative_gaps",
            "dmude",
            "energy_rows",
            "find_e0",
            "fluorescence_mu",
            "normalize",
            "peak",
            "peak_in_range",
            "pre_edge",
            "remove_nans2",
            "sort_xafs",
            "sum_channels",
            "transmission_mu",
            "valley",
            "white_line",
            "x_at_y",
        ],
    ),
    (
        "fills or cuts to the length of the transform",
        &["xftr", "xftr_group"],
    ),
    (
        "the arrays need not have one length",
        &["convolve_full", "convolve_valid", "interp_cubic", "splev"],
    ),
    (
        "takes the columns as they are: the reader gives all the same rows",
        &[
            "ColumnFile::column",
            "ColumnFile::guess_energy_unit",
            "ColumnFile::sorted_by",
            "EnergyColumn::read",
            "build_group",
            "build_mu",
            "make_xmu_batch",
        ],
    ),
    (
        "does not compute with the two together",
        &[
            "AlignWith::edge",
            "AthenaProject::from_groups",
            "DataSet::estimate_noise",
            "DataSet::set_epsilon_k",
            "Stages::run",
            "XasGroup::k_reach",
            "align_groups",
            "apply_alignment",
            "calibrate_group",
            "change_data_type",
            "mback",
            "shift_group",
        ],
    ),
];

/// Functions that refuse a point without naming its array, and why.
const UNNAMED: [(&str, &[&str]); 3] = [
    ("speaks of χ(R), which is one array to it", &["xftr_group"]),
    (
        "passes over the point, and says what is then missing",
        &["e0_by", "peak_fit", "remove_dups", "white_line_of"],
    ),
    (
        "speaks of the range the energies have",
        &[
            "AthenaProject::from_groups",
            "rebin_and_compute",
            "rebin_group",
        ],
    ),
];

fn listed(list: &[(&str, &[&str])], function: &str) -> bool {
    list.iter()
        .any(|(_, functions)| functions.contains(&function))
}

/// How many numbers of `text` are not finite, or not what `own` has in their
/// place where it has as many.
fn spoilt(text: &str, own: &str) -> usize {
    let numbers = |text: &str| -> Vec<f64> {
        let apart = |c: char| !(c.is_alphanumeric() || "+-._".contains(c));
        text.split(apart).filter_map(|w| w.parse().ok()).collect()
    };
    let (now, own) = (numbers(text), numbers(own));
    if now.len() != own.len() {
        return now.iter().filter(|v| !v.is_finite()).count();
    }
    let near = |v: f64, own: f64| (v - own).abs() <= 0.02 * own.abs().max(1.0);
    now.iter()
        .zip(&own)
        .filter(|(v, own)| !near(**v, **own))
        .count()
}

/// What is wrong with `text`, said with a point or the length of an array
/// swept.
fn wrong_of_an_array(c: &Call, text: &str) -> Option<String> {
    let start: String = text.chars().take(160).collect();
    let name = c.param.split(" (").next().unwrap();
    let own = name.rsplit(['.', ':']).next().unwrap();
    match (kind(text), c.value) {
        (Kind::Nothing, _) | (Kind::Refused, Value::Length(_)) => None,
        (Kind::Refused, _) if names(text, own) || listed(&UNNAMED, c.function) => None,
        (Kind::Refused, _) => Some(format!("does not name it: {start}")),
        (Kind::Computed, Value::Length(_)) if !listed(&UNPAIRED, c.function) => {
            Some(format!("computes: {start}"))
        }
        (Kind::Computed, Value::Length(_)) => None,
        (Kind::Computed, _) => {
            let gaps = GAPS.iter().find(|(_, _, f)| f.contains(&c.function));
            let (n, most) = (spoilt(text, c.own), gaps.map_or(0, |(_, most, _)| *most));
            (n > most).then(|| format!("computes with {n} numbers spoilt: {start}"))
        }
    }
}

#[test]
fn every_point_of_an_array_is_computed_with_or_refused_by_name() {
    std::panic::set_hook(Box::new(|_| ()));
    let mut found = sweep(&cases(), true, |_, _, own| own.swept(), wrong_of_an_array);
    found.extend(sweep(
        &mathematics(),
        true,
        |_, _, own| own.swept(),
        |_, _| None,
    ));
    let swept: BTreeSet<&str> = cases().iter().map(|(function, _)| *function).collect();
    let excused = GAPS.iter().map(|(_, _, functions)| *functions);
    let excused = excused.chain(UNPAIRED.iter().chain(&UNNAMED).map(|(_, f)| *f));
    found.extend(
        excused
            .flatten()
            .filter(|f| !swept.contains(**f))
            .map(|f| format!("{f} has no case")),
    );
    let _ = std::panic::take_hook();
    assert!(found.is_empty(), "\n{}", found.join("\n"));
}

/// A number whose square is past the largest there is.
const OVERFLOWS: f64 = 1e200;

/// The functions that sum the squares of a spectrum they are given.
const SQUARES: [&str; 8] = [
    "DataSet::estimate_noise",
    "align_groups",
    "align_spectra",
    "autobk",
    "feffit",
    "lincombo_fit",
    "pca_fit",
    "pca_train",
];

/// Arrays that are where the points lie, not what was measured there.
const AXES: [&str; 15] = [
    "array",
    "curves (first x)",
    "curves (last x)",
    "data_k",
    "energy",
    "energy (data)",
    "energy (standard)",
    "Explicit",
    "k",
    "k_std",
    "q",
    "r",
    "t",
    "x",
    "xnew",
];

/// Functions that have a gap where the counts are 0.
const COUNTS: [&str; 4] = [
    "build_group",
    "build_mu",
    "fluorescence_mu",
    "transmission_mu",
];

/// What is wrong with `text`, said of a spectrum in another unit, or with one
/// point of it very small or very large.
fn wrong_in_size(c: &Call, text: &str) -> Option<String> {
    let start: String = text.chars().take(160).collect();
    let too_large = matches!(
        c.value,
        Value::Times(OVERFLOWS) | Value::Holds(_, OVERFLOWS)
    );
    let named = |text: &str| {
        let value = text.contains("e19") || text.contains("e200");
        value && text.contains("must be between -1e140 and 1e140: look for a wrong unit")
    };
    // The search for E0 takes the rise out of the dead point for the edge.
    let edge_at_the_point = matches!(c.value, Value::Holds(149, _))
        && text.contains("does not step up at E0 = 9050.0 eV");
    match kind(text) {
        Kind::Refused if too_large && named(text) => None,
        Kind::Refused if edge_at_the_point => None,
        Kind::Refused => Some(format!("does not take it: {start}")),
        Kind::Computed if too_large && text != c.own => Some(format!("computes: {start}")),
        Kind::Computed if !COUNTS.contains(&c.function) => not_finite(text),
        Kind::Computed | Kind::Nothing => None,
    }
}

#[test]
fn a_spectrum_is_taken_in_any_unit_whose_squares_are_finite() {
    std::panic::set_hook(Box::new(|_| ()));
    let sizes = |function: &str, param: &str, own: Value| {
        if AXES.contains(&param.rsplit(['.', ':']).next().unwrap()) {
            return Vec::new();
        }
        own.sizes(SQUARES.contains(&function))
    };
    let mut found = sweep(&cases(), true, sizes, wrong_in_size);
    let swept: BTreeSet<&str> = cases().iter().map(|(function, _)| *function).collect();
    let listed = SQUARES
        .iter()
        .chain(&COUNTS)
        .filter(|f| !swept.contains(**f));
    found.extend(listed.map(|f| format!("{f} has no case")));
    let _ = std::panic::take_hook();
    assert!(found.is_empty(), "\n{}", found.join("\n"));
}
