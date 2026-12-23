//! Athena's peak fit of normalized XANES, as Demeter 0.9.26 does it with
//! larch (PeakFit.pm, PeakFit/Larch.pm, analysis/larch/peak_*.tmpl): a sum of
//! step and peak lineshapes, each `a0 · shape(E; a1, a2, a3)`, fitted to the
//! flattened (or normalized) μ(E) over E0 + emin < E ≤ E0 + emax, weighted by
//! the group's stddev when it has one, by lmfit's `leastsq`.
//!
//! Demeter lets every value run free. Here a width, a γ, a fraction and an
//! exponent keep to a range, as in lmfit's own models: past it a lineshape is no
//! curve, or the same for any value.
//!
//! The peak shapes are lmfit's, called by name with unit amplitude: Demeter's
//! template passes them positionally as larch 0.9 defined them, and larch now
//! takes the amplitude first.

use std::cell::RefCell;
use std::f64::consts::PI;
use std::ops::RangeInclusive;
use std::sync::OnceLock;

use num_complex::Complex64;
use serde::{Deserialize, Serialize};

use super::ProcessError;
use crate::digits::{statistic, value_and_error};
use crate::lm::{Bounds, LmfitConfig, bounded_leastsq};
use crate::number;
use crate::xasdata::XasGroup;
use crate::xasproc::special::{erf, gamma};

/// The lineshapes Athena offers with larch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shape {
    Atan,
    Erf,
    Logistic,
    Gaussian,
    Lorentzian,
    Voigt,
    PseudoVoigt,
    Pearson7,
    StudentsT,
}

impl Shape {
    pub const ALL: [Shape; 9] = [
        Shape::Atan,
        Shape::Erf,
        Shape::Logistic,
        Shape::Gaussian,
        Shape::Lorentzian,
        Shape::Voigt,
        Shape::PseudoVoigt,
        Shape::Pearson7,
        Shape::StudentsT,
    ];

    /// Demeter's name of the function.
    pub fn name(self) -> &'static str {
        match self {
            Shape::Atan => "atan",
            Shape::Erf => "erf",
            Shape::Logistic => "logistic",
            Shape::Gaussian => "gaussian",
            Shape::Lorentzian => "lorentzian",
            Shape::Voigt => "voigt",
            Shape::PseudoVoigt => "pvoigt",
            Shape::Pearson7 => "pearson7",
            Shape::StudentsT => "students_t",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Shape::Atan => "Arctan",
            Shape::Erf => "Error function",
            Shape::Logistic => "Logistic",
            Shape::Gaussian => "Gaussian",
            Shape::Lorentzian => "Lorentzian",
            Shape::Voigt => "Voigt",
            Shape::PseudoVoigt => "Pseudo-Voigt",
            Shape::Pearson7 => "Pearson7",
            Shape::StudentsT => "Student's t",
        }
    }

    /// A step (edge) rather than a peak.
    pub fn is_step(self) -> bool {
        matches!(self, Shape::Atan | Shape::Erf | Shape::Logistic)
    }

    /// The parameters it uses: height, centre, width and, for Voigt (γ),
    /// pseudo-Voigt (fraction) and Pearson7 (exponent), a fourth.
    pub fn nparams(self) -> usize {
        match self {
            Shape::Voigt | Shape::PseudoVoigt | Shape::Pearson7 => 4,
            _ => 3,
        }
    }

    /// The name of parameter `i`, empty past the last.
    pub fn param_name(self, i: usize) -> &'static str {
        match (i, self) {
            (0, _) => "height",
            (1, s) if s.is_step() => "center",
            (1, _) => "e0",
            (2, s) if s.is_step() => "width",
            (2, _) => "sigma",
            (3, Shape::Voigt) => "gamma",
            (3, Shape::PseudoVoigt) => "fraction",
            (3, Shape::Pearson7) => "exponent",
            _ => "",
        }
    }

    /// What parameter `i` may be, both ends included, and in words. A step
    /// of width 0 is sharp; a peak needs a width.
    fn range(self, i: usize) -> (RangeInclusive<f64>, &'static str) {
        const ANY: f64 = f64::INFINITY;
        match (i, self) {
            (2, s) if s.is_step() => (0.0..=ANY, "0 or more"),
            (2, Shape::StudentsT) => (1e-15..=100.0, "from 1e-15 to 100"),
            (2, _) => (1e-15..=ANY, "above 0, at least 1e-15"),
            (3, Shape::Voigt) => (0.0..=ANY, "0 or more"),
            (3, Shape::PseudoVoigt) => (0.0..=1.0, "from 0 to 1"),
            (3, Shape::Pearson7) => (0.5f64.next_up()..=100.0, "above 0.5 and at most 100"),
            _ => (-ANY..=ANY, "a number"),
        }
    }

    fn bounds(self, i: usize) -> Bounds {
        let (min, max) = self.range(i).0.into_inner();
        Bounds { min, max }
    }

    /// `a[0] · shape(x; a[1], a[2], a[3])`, each value in its range.
    fn eval(self, x: &[f64], a: [f64; 4]) -> Vec<f64> {
        let [h, c, w, p] = a;
        x.iter().map(|&x| h * self.unit(x, c, w, p)).collect()
    }

    fn unit(self, x: f64, c: f64, w: f64, p: f64) -> f64 {
        match self {
            Shape::Atan => in_widths(x, c, w).atan() / PI + 0.5,
            Shape::Erf => erf(in_widths(x, c, w)) + 1.0,
            Shape::Logistic => 1.0 - 1.0 / (1.0 + in_widths(x, c, w).exp()),
            Shape::Gaussian => gaussian(x, c, w),
            Shape::Lorentzian => lorentzian(x, c, w),
            Shape::Voigt => {
                let z = Complex64::new(x - c, p) / (w * 2f64.sqrt());
                faddeeva_re(z) / (w * (2.0 * PI).sqrt())
            }
            Shape::PseudoVoigt => {
                let sigma_g = w / (2.0 * 2f64.ln()).sqrt();
                (1.0 - p) * gaussian(x, c, sigma_g) + p * lorentzian(x, c, w)
            }
            Shape::Pearson7 => {
                let arg = (x - c) / w;
                let scale = gamma(p) / (gamma(0.5) * gamma(p - 0.5));
                scale * (1.0 + arg * arg).powf(-p) / w
            }
            Shape::StudentsT => {
                let s1 = (w + 1.0) / 2.0;
                let denom = (w * PI).sqrt() * gamma(w / 2.0);
                (1.0 + (x - c).powi(2) / w).powf(-s1) * gamma(s1) / denom
            }
        }
    }
}

/// `x` from `c` in units of `w`, `c` itself lying at 0 also when `w` is 0.
fn in_widths(x: f64, c: f64, w: f64) -> f64 {
    if x == c { 0.0 } else { (x - c) / w }
}

fn gaussian(x: f64, c: f64, s: f64) -> f64 {
    (-(x - c).powi(2) / (2.0 * s * s)).exp() / ((2.0 * PI).sqrt() * s)
}

fn lorentzian(x: f64, c: f64, s: f64) -> f64 {
    1.0 / (1.0 + ((x - c) / s).powi(2)) / (PI * s)
}

/// Weideman's coefficients (SIAM J. Numer. Anal. 31, 1497, 1994) for
/// `N = 40`, and its `L`.
fn weideman() -> &'static (Vec<f64>, f64) {
    static C: OnceLock<(Vec<f64>, f64)> = OnceLock::new();
    C.get_or_init(|| {
        const N: usize = 40;
        let m = 2 * N;
        let l = (N as f64 / 2f64.sqrt()).sqrt();
        // f over k = -M+1 … M-1, with a 0 in front: 2M samples.
        let mut f = vec![0.0; 2 * m];
        for (j, k) in (-(m as i64) + 1..m as i64).enumerate() {
            let t = l * (k as f64 * PI / m as f64 / 2.0).tan();
            f[j + 1] = (-t * t).exp() * (l * l + t * t);
        }
        // fftshift, then the real part of the DFT, over 2M.
        let n2 = 2 * m;
        let shifted: Vec<f64> = (0..n2).map(|i| f[(i + n2 / 2) % n2]).collect();
        let a: Vec<f64> = (1..=N)
            .rev()
            .map(|k| {
                let s: f64 = shifted
                    .iter()
                    .enumerate()
                    .map(|(i, v)| v * (2.0 * PI * (k * i) as f64 / n2 as f64).cos())
                    .sum();
                s / n2 as f64
            })
            .collect();
        (a, l)
    })
}

/// The real part of the Faddeeva function w(z): e^(−x²) on the real axis and
/// Weideman's rational approximation above it (within 1e-15 of scipy's
/// `wofz` where Voigt profiles are evaluated). γ is never below it.
fn faddeeva_re(z: Complex64) -> f64 {
    if z.im == 0.0 {
        return (-z.re * z.re).exp();
    }
    let (a, l) = weideman();
    let i = Complex64::i();
    let d = Complex64::from(*l) - i * z;
    let big_z = (Complex64::from(*l) + i * z) / d;
    let p = a
        .iter()
        .fold(Complex64::from(0.0), |acc, &c| acc * big_z + c);
    (2.0 * p / (d * d) + (1.0 / PI.sqrt()) / d).re
}

/// One lineshape of a fit: its values, and which are held fixed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lineshape {
    pub name: String,
    pub shape: Shape,
    pub values: [f64; 4],
    pub fixed: [bool; 4],
}

impl Lineshape {
    /// The values it uses, under its name.
    fn said(&self) -> String {
        let of = |i| format!("{} = {}", self.shape.param_name(i), self.values[i]);
        let values: Vec<String> = (0..self.shape.nparams()).map(of).collect();
        format!("{} ({})", self.name, values.join(", "))
    }

    /// Each value it uses is one its shape is a curve of.
    fn check(&self) -> Result<(), ProcessError> {
        (0..self.shape.nparams()).try_for_each(|i| {
            let (name, v) = (self.shape.param_name(i), self.values[i]);
            let (range, needs) = self.shape.range(i);
            number::size(name, v)
                .and_then(|()| number::require(range.contains(&v), name, needs))
                .map_err(|e| ProcessError::Invalid(format!("{}: {e}", self.name)))
        })
    }
}

fn said(lineshapes: &[Lineshape]) -> String {
    let each: Vec<String> = lineshapes.iter().map(Lineshape::said).collect();
    each.join("; ")
}

/// What a peak fit reads of the group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeakSpace {
    /// Flattened normalized μ(E), Athena's.
    #[default]
    Flat,
    /// Normalized μ(E).
    Norm,
}

/// The outcome of a peak fit.
#[derive(Clone, Debug, PartialEq)]
pub struct PeakFit {
    pub energy: Vec<f64>,
    pub data: Vec<f64>,
    pub model: Vec<f64>,
    /// (data − model) / ε, ε each row's spread or 1: Athena's `resid`.
    pub residual: Vec<f64>,
    /// Each lineshape's curve, in order.
    pub components: Vec<Vec<f64>>,
    /// The lineshapes with their fitted values.
    pub lineshapes: Vec<Lineshape>,
    /// The standard error of each value; `None` where it is fixed,
    /// [`on_bound`](Self::on_bound) or [`without_effect`](Self::without_effect),
    /// or the fit gives none.
    pub errors: Vec<[Option<f64>; 4]>,
    /// The free values (lineshape and parameter) the fit left on an end of
    /// their range, which have no error of their own.
    pub on_bound: Vec<(usize, usize)>,
    /// The free values that change nothing beside one of those, as the center
    /// of a step whose width ended at 0. They have no error either.
    pub without_effect: Vec<(usize, usize)>,
    /// Σ residual² / Σ model², Demeter's R-factor.
    pub rfactor: f64,
    pub chi_square: f64,
    pub chi_reduced: f64,
    pub ndata: usize,
    pub nvarys: usize,
    /// After how many evaluations the search gave up, its values the best it
    /// had by then and without errors.
    pub gave_up: Option<i32>,
}

/// Fit `lineshapes` to `group` over E0 + `emin` < E ≤ E0 + `emax`, or with
/// `fit` false only sum them (Athena's "Plot sum").
pub fn peak_fit(
    group: &XasGroup,
    space: PeakSpace,
    emin: f64,
    emax: f64,
    lineshapes: &[Lineshape],
    fit: bool,
) -> Result<PeakFit, ProcessError> {
    let missing = |what| ProcessError::Missing {
        label: group.label.clone(),
        what,
    };
    if lineshapes.is_empty() {
        return Err(ProcessError::Invalid("add a lineshape to fit".into()));
    }
    number::end("emin", emin)?;
    number::end("emax", emax)?;
    lineshapes.iter().try_for_each(Lineshape::check)?;
    let with_start = |why: &str| {
        let start = said(lineshapes);
        ProcessError::Invalid(format!(
            "{why}, from emin = {emin} to emax = {emax} with {start}"
        ))
    };
    let too_large = |ls: &[Lineshape]| {
        let at = said(ls);
        with_start(&format!("the misfit of {at} is too large to compute"))
    };
    let e0 = group.e0.ok_or_else(|| missing("E0"))?;
    let (y, what) = match space {
        PeakSpace::Flat => (&group.flat, "flattened μ(E)"),
        PeakSpace::Norm => (&group.norm, "normalized μ(E)"),
    };
    let y = y
        .as_ref()
        .filter(|y| y.len() == group.energy.len())
        .ok_or_else(|| missing(what))?;
    // Demeter's iofx: the first energy above `e`, counting past one not a
    // number, which the fit then leaves out.
    let at = |e: f64| {
        let n = group.energy.len();
        group.energy.iter().position(|&x| e < x).unwrap_or(n)
    };
    let (i1, i2) = (at(e0 + emin), at(e0 + emax));
    let sigma = |j: usize| match &group.stddev {
        Some(s) if s.len() == group.energy.len() => s[j],
        _ => 1.0,
    };
    // larch's minimize omits non-finite residuals; a row whose data are
    // not numbers (one pre_edge drops), or with no spread to weigh it by (a
    // merge of scans that agree there), is left out of the fit.
    let rows: Vec<usize> = (i1..i2)
        .filter(|&j| {
            let s = sigma(j);
            group.energy[j].is_finite() && y[j].is_finite() && s.is_finite() && s != 0.0
        })
        .collect();
    if rows.len() < 2 {
        return Err(ProcessError::TooFewPoints {
            what: "the fit range emin to emax",
            need: 2,
        });
    }
    let energy: Vec<f64> = rows.iter().map(|&j| group.energy[j]).collect();
    let data: Vec<f64> = rows.iter().map(|&j| y[j]).collect();
    let epsilon: Vec<f64> = rows.iter().map(|&j| sigma(j)).collect();
    let free: Vec<(usize, usize)> = lineshapes
        .iter()
        .enumerate()
        .flat_map(|(l, ls)| (0..ls.shape.nparams()).map(move |i| (l, i)))
        .filter(|&(l, i)| !lineshapes[l].fixed[i])
        .collect();
    let bounds: Vec<Bounds> = free
        .iter()
        .map(|&(l, i)| lineshapes[l].shape.bounds(i))
        .collect();
    let with = |x: &[f64]| {
        let mut ls = lineshapes.to_vec();
        for ((&(l, i), b), &u) in free.iter().zip(&bounds).zip(x) {
            ls[l].values[i] = b.to_external(u);
        }
        ls
    };
    let model_of = |ls: &[Lineshape]| {
        let parts: Vec<Vec<f64>> = ls.iter().map(|l| l.shape.eval(&energy, l.values)).collect();
        let sum: Vec<f64> = (0..energy.len())
            .map(|j| parts.iter().map(|p| p[j]).sum())
            .collect();
        (parts, sum)
    };
    let resid = |model: &[f64]| -> Vec<f64> {
        data.iter()
            .zip(model)
            .zip(&epsilon)
            .map(|((d, m), e)| (d - m) / e)
            .collect()
    };
    if !resid(&vec![0.0; energy.len()])
        .iter()
        .map(|v| v * v)
        .sum::<f64>()
        .is_finite()
    {
        let over = group.stddev.as_ref().map_or("", |_| " over its stddev");
        return Err(ProcessError::Invalid(format!(
            "the {what}{over} is too large to fit"
        )));
    }
    let ndata = energy.len();
    let (fitted, gave_up, found) = if fit && !free.is_empty() {
        if ndata < free.len() {
            return Err(ProcessError::TooFewPoints {
                what: "the fit range emin to emax",
                need: free.len(),
            });
        }
        let start: Vec<f64> = free
            .iter()
            .zip(&bounds)
            .map(|(&(l, i), b)| b.to_internal(lineshapes[l].values[i]))
            .collect();
        let tried = RefCell::new(Vec::new());
        let out = bounded_leastsq(
            |x| {
                let ls = with(x);
                let r = resid(&model_of(&ls).1);
                tried.replace(ls);
                Ok(r)
            },
            &start,
            &bounds,
            &LmfitConfig::default(),
            || too_large(&tried.borrow()),
        )?;
        let best = out.search.best();
        let (best, gave_up) = best.ok_or_else(|| too_large(&tried.borrow()))?;
        (with(best), gave_up, Some(out))
    } else {
        (lineshapes.to_vec(), None, None)
    };
    let (components, model) = model_of(&fitted);
    let size: f64 = model.iter().map(|m| m * m).sum();
    let residual = resid(&model);
    let chi_square: f64 = residual.iter().map(|v| v * v).sum();
    let finite = |ls: &Lineshape| ls.values.iter().all(|v| v.is_finite());
    if !(size + chi_square).is_finite() || !fitted.iter().all(finite) {
        return Err(too_large(&fitted));
    }
    let nvarys = if fit { free.len() } else { 0 };
    // lmfit divides by max(1, nfree)
    let chi_reduced = chi_square / ndata.saturating_sub(nvarys).max(1) as f64;
    let rfactor = chi_square / size;
    if !rfactor.is_finite() {
        return Err(with_start("the lineshapes add up to 0"));
    }
    let spread = found.and_then(|f| f.spread(chi_reduced, rfactor).ok());
    let spread = spread.unwrap_or_default();
    let of_free = |of: Vec<usize>| of.into_iter().map(|k| free[k]).collect();
    let mut errors = vec![[None; 4]; lineshapes.len()];
    for (&(l, i), e) in free.iter().zip(spread.each()) {
        errors[l][i] = e;
    }
    Ok(PeakFit {
        energy,
        data,
        model,
        residual,
        components,
        lineshapes: fitted,
        errors,
        on_bound: of_free(spread.held()),
        without_effect: of_free(spread.lost()),
        rfactor,
        chi_square,
        chi_reduced,
        ndata,
        nvarys,
        gave_up,
    })
}

impl PeakFit {
    /// That the search for the peaks gave up.
    pub fn note(&self) -> Option<String> {
        self.gave_up.map(|nfev| {
            format!(
                "the search for the peaks gave up after {nfev} evaluations: \
                 the values are the best it had by then and have no errors"
            )
        })
    }

    /// The values [`on_bound`](Self::on_bound), and the free ones next to an
    /// end of their range, where the misfit may still fall and an error says
    /// little.
    pub fn at_ends(&self) -> Vec<(usize, usize)> {
        let on_end = |ls: &Lineshape, i: usize| {
            let (v, b) = (ls.values[i], ls.shape.bounds(i));
            let near = |end: f64| end.is_finite() && (v - end).abs() <= 1e-4 * end.abs().max(1.0);
            self.nvarys > 0 && !ls.fixed[i] && (near(b.min) || near(b.max))
        };
        let of = |(l, ls): (usize, &Lineshape)| {
            let on = |&i: &usize| on_end(ls, i) || self.on_bound.contains(&(l, i));
            let on = (0..ls.shape.nparams()).filter(on);
            on.map(|i| (l, i)).collect::<Vec<_>>()
        };
        self.lineshapes.iter().enumerate().flat_map(of).collect()
    }

    /// Athena's report: the statistics, then each lineshape's values and
    /// errors, and a peak's area.
    pub fn report(&self) -> String {
        let gave_up = self.gave_up.map_or_else(String::new, |nfev| {
            format!("; the search gave up after {nfev} evaluations")
        });
        let mut s = format!(
            "R-factor = {}\nchi-square = {}\nreduced chi-square = {}\n\
             {} data points, {} varied{gave_up}\n",
            statistic(self.rfactor, 7),
            statistic(self.chi_square, 5),
            statistic(self.chi_reduced, 7),
            self.ndata,
            self.nvarys
        );
        for (l, (ls, err)) in self.lineshapes.iter().zip(&self.errors).enumerate() {
            s.push_str(&format!("{} ({})\n ", ls.name, ls.shape.name()));
            let written = |i: usize| {
                let v = ls.values[i];
                let decimals = if i == 1 { 2 } else { 3 };
                match err[i] {
                    Some(e) => {
                        let (v, e) = value_and_error(v, e, 3);
                        (v, format!("({e})"))
                    }
                    None if ls.fixed[i] => {
                        (value_and_error(v, 0.0, decimals).0, "(fixed)".to_owned())
                    }
                    None if self.on_bound.contains(&(l, i)) => {
                        (statistic(v, decimals), "(on its bound)".to_owned())
                    }
                    None if self.without_effect.contains(&(l, i)) => {
                        (statistic(v, decimals), "(no effect)".to_owned())
                    }
                    None => (statistic(v, decimals), String::new()),
                }
            };
            for i in 0..ls.shape.nparams() {
                let (v, e) = written(i);
                s.push_str(&format!(" {} = {v}{e}", ls.shape.param_name(i)));
            }
            if !ls.shape.is_step() {
                s.push_str(&format!("\n  area = {}", written(0).0));
            }
            s.push('\n');
        }
        s
    }

    /// The fit as columns: energy, data, fit, residual and each lineshape,
    /// headed by its name, else its shape and place. Tabs part them, which no
    /// name has: a comma in one is no end of a heading.
    pub fn columns(&self) -> String {
        let mut s = String::from("# energy\tdata\tfit\tresidual");
        for (i, ls) in self.lineshapes.iter().enumerate() {
            let word = ls.name.split_whitespace().collect::<Vec<_>>().join("_");
            s.push('\t');
            if word.is_empty() {
                s.push_str(&format!("{}{}", ls.shape.name(), i + 1));
            } else {
                s.push_str(&word);
            }
        }
        s.push('\n');
        for j in 0..self.energy.len() {
            s.push_str(&format!(
                "{:.4}\t{:.8e}\t{:.8e}\t{:.8e}",
                self.energy[j], self.data[j], self.model[j], self.residual[j]
            ));
            for c in &self.components {
                s.push_str(&format!("\t{:.8e}", c[j]));
            }
            s.push('\n');
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box is no Voigt: its γ goes to 0, the end of its range.
    #[test]
    fn a_fit_names_the_values_it_left_on_an_end_of_their_range() {
        let energy: Vec<f64> = (0..101).map(|i| 8960.0 + 0.5 * f64::from(i)).collect();
        let mut g = XasGroup::from_mu("made", energy.clone(), vec![0.0; energy.len()]);
        g.e0 = Some(8980.0);
        let height = |e: f64| f64::from(u8::from((e - 8980.0).abs() < 3.0));
        g.flat = Some(energy.iter().map(|&e| height(e)).collect());
        let ends = |shape, gamma, fixed, fit| {
            let ls = Lineshape {
                name: "box".into(),
                shape,
                values: [1.0, 8980.0, 2.0, gamma],
                fixed: [false, false, false, fixed],
            };
            let out = peak_fit(&g, PeakSpace::Flat, -20.0, 20.0, &[ls], fit);
            out.unwrap().at_ends()
        };
        assert_eq!(ends(Shape::Voigt, 0.5, false, true), [(0, 3)]);
        assert_eq!(ends(Shape::Voigt, 0.0, true, true), []);
        assert_eq!(ends(Shape::Voigt, 0.0, false, false), []);
        assert_eq!(ends(Shape::Gaussian, 0.0, false, true), []);
    }

    /// The real part of scipy 1.18.1's `wofz` at these points.
    #[test]
    fn the_faddeeva_function_is_scipys() {
        for (z, want) in [
            (Complex64::new(0.0, 0.0), 1.0),
            (Complex64::new(1.0, 0.5), 0.354_900_332_867_577_83),
            (Complex64::new(-3.0, 0.1), 0.007_942_680_998_770_001),
            (Complex64::new(20.0, 2.0), 0.002_803_313_124_932_209),
        ] {
            assert!(
                (faddeeva_re(z) - want).abs() < 1e-14 * want.abs().max(1.0),
                "{z}"
            );
        }
    }

    #[test]
    fn a_fixed_lineshape_is_only_summed() {
        let mut g = XasGroup::from_mu("g", (0..50).map(f64::from).collect(), vec![0.0; 50]);
        g.e0 = Some(25.0);
        g.flat = Some(vec![0.0; 50]);
        let ls = Lineshape {
            name: "step".into(),
            shape: Shape::Atan,
            values: [1.0, 25.0, 2.0, 0.0],
            fixed: [true; 4],
        };
        let out = peak_fit(&g, PeakSpace::Flat, -10.0, 10.0, &[ls], true).unwrap();
        assert_eq!(out.energy.first(), Some(&16.0));
        assert_eq!(out.energy.last(), Some(&35.0));
        assert_eq!(out.nvarys, 0);
        assert!((out.model[9] - 0.5).abs() < 1e-12);
        let unfixed = Lineshape {
            fixed: [false; 4],
            ..out.lineshapes[0].clone()
        };
        let sum = peak_fit(&g, PeakSpace::Flat, -10.0, 10.0, &[unfixed], false).unwrap();
        assert_eq!(sum.chi_reduced, sum.chi_square / sum.ndata as f64);
        assert_eq!(out.errors, vec![[None; 4]]);
        // Against a zero spectrum the residual is the model itself.
        assert!((out.rfactor - 1.0).abs() < 1e-12, "{}", out.rfactor);
    }

    /// A row whose data are not numbers is left out of the fit, as larch
    /// omits it.
    #[test]
    fn a_row_without_data_is_left_out() {
        let mut g = XasGroup::from_mu("g", (0..50).map(f64::from).collect(), vec![0.0; 50]);
        g.e0 = Some(25.0);
        let mut flat: Vec<f64> = g
            .energy
            .iter()
            .map(|&e| 0.5 + ((e - 25.0) / 2.0).atan() / std::f64::consts::PI)
            .collect();
        flat[20] = f64::NAN;
        g.flat = Some(flat);
        let ls = Lineshape {
            name: "step".into(),
            shape: Shape::Atan,
            values: [0.8, 24.0, 3.0, 0.0],
            fixed: [false, false, false, true],
        };
        let out = peak_fit(&g, PeakSpace::Flat, -10.0, 10.0, &[ls], true).unwrap();
        assert_eq!(out.ndata, 19);
        assert!(!out.energy.contains(&20.0));
        assert!(
            out.chi_square.is_finite() && out.chi_square < 1e-12,
            "{}",
            out.chi_square
        );
    }

    /// A spectrum shorter than the energies is refused, not read past.
    #[test]
    fn a_spectrum_off_the_energies_is_refused() {
        let mut g = XasGroup::from_mu("g", (0..50).map(f64::from).collect(), vec![0.0; 50]);
        g.e0 = Some(25.0);
        g.flat = Some(vec![0.5; 40]);
        let ls = Lineshape {
            name: "step".into(),
            shape: Shape::Atan,
            values: [0.8, 24.0, 3.0, 0.0],
            fixed: [false, false, false, true],
        };
        let r = peak_fit(&g, PeakSpace::Flat, -10.0, 20.0, &[ls], true);
        assert!(matches!(r, Err(ProcessError::Missing { .. })), "{r:?}");
    }

    /// The range runs on past an energy that is not a number, which is left
    /// out, as Demeter's iofx counts past it.
    #[test]
    fn a_row_without_an_energy_is_left_out() {
        let mut energy: Vec<f64> = (0..50).map(f64::from).collect();
        let flat: Vec<f64> = energy
            .iter()
            .map(|&e| 0.5 + ((e - 25.0) / 2.0).atan() / std::f64::consts::PI)
            .collect();
        energy[20] = f64::NAN;
        let mut g = XasGroup::from_mu("g", energy, vec![0.0; 50]);
        g.e0 = Some(25.0);
        g.flat = Some(flat);
        let ls = Lineshape {
            name: "step".into(),
            shape: Shape::Atan,
            values: [0.8, 24.0, 3.0, 0.0],
            fixed: [false, false, false, true],
        };
        let out = peak_fit(&g, PeakSpace::Flat, -10.0, 10.0, &[ls], true).unwrap();
        assert_eq!(out.ndata, 19);
    }

    /// A row with no spread to weigh it by is left out, as larch omits its
    /// residual, rather than the fit failing on it.
    #[test]
    fn a_row_without_spread_is_left_out() {
        let mut g = XasGroup::from_mu("g", (0..50).map(f64::from).collect(), vec![0.0; 50]);
        g.e0 = Some(25.0);
        let flat: Vec<f64> = g
            .energy
            .iter()
            .map(|&e| 0.5 + ((e - 25.0) / 2.0).atan() / std::f64::consts::PI)
            .collect();
        g.flat = Some(flat);
        let mut spread = vec![0.01; 50];
        spread[20] = 0.0;
        g.stddev = Some(spread);
        let ls = Lineshape {
            name: "step".into(),
            shape: Shape::Atan,
            values: [0.8, 24.0, 3.0, 0.0],
            fixed: [false, false, false, true],
        };
        let out = peak_fit(&g, PeakSpace::Flat, -10.0, 10.0, &[ls], true).unwrap();
        assert_eq!(out.ndata, 19);
        assert!(!out.energy.contains(&20.0));
        assert!(out.chi_square.is_finite(), "{}", out.chi_square);
    }

    /// A fit with as many points as free values is made, as lmfit makes one,
    /// its χ² reduced by one.
    #[test]
    fn a_fit_with_a_point_for_each_value_is_made() {
        let energy: Vec<f64> = (0..50).map(f64::from).collect();
        let mut g = XasGroup::from_mu("g", energy.clone(), vec![0.0; 50]);
        g.e0 = Some(25.0);
        let step = |e: f64| 0.8 * (((e - 25.0) / 2.0).atan() / std::f64::consts::PI + 0.5);
        g.flat = Some(energy.iter().map(|&e| step(e)).collect());
        let ls = Lineshape {
            name: "step".into(),
            shape: Shape::Atan,
            values: [0.7, 24.5, 2.5, 0.0],
            fixed: [false, false, false, true],
        };
        let out = peak_fit(&g, PeakSpace::Flat, -2.0, 1.0, &[ls], true).unwrap();
        assert_eq!((out.ndata, out.nvarys), (3, 3));
        assert_eq!(out.chi_reduced, out.chi_square);
    }

    /// The residual, saved and shown, is weighed by each row's spread, as
    /// Athena's `resid` is.
    #[test]
    fn the_residual_is_weighed_by_the_spread() {
        let mut g = XasGroup::from_mu("g", (0..50).map(f64::from).collect(), vec![0.0; 50]);
        g.e0 = Some(25.0);
        g.flat = Some(vec![0.0; 50]);
        g.stddev = Some(vec![0.5; 50]);
        let ls = Lineshape {
            name: "step".into(),
            shape: Shape::Atan,
            values: [1.0, 25.0, 2.0, 0.0],
            fixed: [true; 4],
        };
        let out = peak_fit(&g, PeakSpace::Flat, -10.0, 10.0, &[ls], true).unwrap();
        assert_eq!(out.residual[9], -2.0 * out.model[9]);
        let row = out.columns().lines().nth(10).unwrap().to_owned();
        let saved: f64 = row.split_whitespace().nth(3).unwrap().parse().unwrap();
        assert!((saved - out.residual[9]).abs() < 1e-8, "{row}");
    }

    /// A lineshape without a name still heads its column.
    #[test]
    fn every_column_has_a_heading() {
        let mut g = XasGroup::from_mu("g", (0..50).map(f64::from).collect(), vec![0.0; 50]);
        g.e0 = Some(25.0);
        g.flat = Some(vec![0.0; 50]);
        let ls = |name: &str| Lineshape {
            name: name.into(),
            shape: Shape::Atan,
            values: [1.0, 25.0, 2.0, 0.0],
            fixed: [true; 4],
        };
        let out = peak_fit(
            &g,
            PeakSpace::Flat,
            -10.0,
            10.0,
            &[ls(" "), ls("a b")],
            false,
        )
        .unwrap();
        let text = out.columns();
        let mut lines = text.lines();
        assert_eq!(
            lines.next(),
            Some("# energy\tdata\tfit\tresidual\tatan1\ta_b")
        );
        assert_eq!(lines.next().unwrap().split('\t').count(), 6);
    }
}
