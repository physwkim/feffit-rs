//! Athena's difference spectrum (Demeter `Diff.pm`,
//! `analysis/larch/diff_diff.tmpl`) and the area under it.
//!
//! The difference lies on the standard's own, shifted energies, which the
//! area's range about the data's E0 is taken on too. Demeter's lies on those
//! less the data's shift, with that range still about the data's E0 on
//! shifted energies; with no shift the two are the same.
//!
//! It keeps to the energies both were measured at. Demeter's goes on where the
//! data ends, along the line through its last two points, and its area past
//! the ends of the difference, along the spline.

use super::{NoSlope, ProcessError, interp_extrapolated};
use crate::number;
use crate::xasdata::XasGroup;
use crate::xasproc::mathutils::dmude;

/// The form of μ(E) a difference is taken of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffForm {
    Mu,
    Norm,
    Flat,
    Deriv,
    NormDeriv,
    SecondDeriv,
    NormSecondDeriv,
}

impl DiffForm {
    pub const ALL: [DiffForm; 7] = [
        DiffForm::Mu,
        DiffForm::Norm,
        DiffForm::Flat,
        DiffForm::Deriv,
        DiffForm::NormDeriv,
        DiffForm::SecondDeriv,
        DiffForm::NormSecondDeriv,
    ];

    pub fn label(self) -> &'static str {
        match self {
            DiffForm::Mu => "μ(E)",
            DiffForm::Norm => "normalized μ(E)",
            DiffForm::Flat => "flattened μ(E)",
            DiffForm::Deriv => "derivative of μ(E)",
            DiffForm::NormDeriv => "derivative of normalized μ(E)",
            DiffForm::SecondDeriv => "second derivative of μ(E)",
            DiffForm::NormSecondDeriv => "second derivative of normalized μ(E)",
        }
    }

    /// How many times over it is a derivative.
    fn order(self) -> usize {
        match self {
            DiffForm::Mu | DiffForm::Norm | DiffForm::Flat => 0,
            DiffForm::Deriv | DiffForm::NormDeriv => 1,
            DiffForm::SecondDeriv | DiffForm::NormSecondDeriv => 2,
        }
    }

    /// The form of `g` on its energies.
    pub fn of(self, g: &XasGroup) -> Result<Vec<f64>, ProcessError> {
        let missing = |what| ProcessError::Missing {
            label: g.label.clone(),
            what,
        };
        let e = &g.energy;
        let norm = || {
            g.norm
                .clone()
                .filter(|n| n.len() == e.len())
                .ok_or_else(|| missing("normalized μ(E)"))
        };
        if g.mu.len() < 2 || g.mu.len() != e.len() {
            return Err(missing("μ(E)"));
        }
        Ok(match self {
            DiffForm::Mu => g.mu.clone(),
            DiffForm::Norm => norm()?,
            DiffForm::Flat => g
                .flat
                .clone()
                .filter(|f| f.len() == e.len())
                .ok_or_else(|| missing("flattened μ(E)"))?,
            DiffForm::Deriv => dmude(&g.mu, e),
            DiffForm::NormDeriv => dmude(&norm()?, e),
            DiffForm::SecondDeriv => dmude(&dmude(&g.mu, e), e),
            DiffForm::NormSecondDeriv => dmude(&dmude(&norm()?, e), e),
        })
    }
}

/// What [`difference`] makes.
#[derive(Clone, Debug, PartialEq)]
pub struct Difference {
    /// The standard's energies from the data's first to its last.
    pub energy: Vec<f64>,
    /// NaN at an energy the two do not both have a value for.
    pub diff: Vec<f64>,
    /// The range used and that of the data, when it does not cover the
    /// standard's.
    pub cut: Option<String>,
    /// The energies measured so often that the form has no value there, when
    /// the difference is without one for them.
    pub gaps: Option<String>,
}

/// The energies of `g` that leave its `form` without a value at `missing`.
fn gaps(g: &XasGroup, form: DiffForm, missing: impl Iterator<Item = f64>) -> Option<String> {
    let (e, reach) = (&g.energy, form.order());
    let mut found = Vec::new();
    for at in missing.filter(|_| reach > 0) {
        let from = e.partition_point(|x| *x < at);
        let to = e.partition_point(|x| *x <= at);
        for row in from.saturating_sub(reach)..(to + reach).min(e.len()) {
            found.extend(NoSlope::find(e, row..row + 1).filter(|n| !found.contains(n)));
        }
    }
    let more = match found.len() {
        0 => return None,
        1 => String::new(),
        n => format!(", nor at {} more measured so often", n - 1),
    };
    Some(format!("'{}' has {}{more}", g.label, found[0]))
}

/// `data` less `multiplier` times `standard`, both in `form`, on the
/// standard's energies the data covers (interpolated onto them); `invert`
/// negates it.
pub fn difference(
    standard: &XasGroup,
    data: &XasGroup,
    form: DiffForm,
    multiplier: f64,
    invert: bool,
) -> Result<Difference, ProcessError> {
    number::size("multiplier", multiplier)?;
    let (ys, yd) = (form.of(standard)?, form.of(data)?);
    number::whole("the standard's energy", &standard.energy)?;
    number::whole("the data's energy", &data.energy)?;
    let ends = |e: &[f64]| (e[0], e[e.len() - 1]);
    let ((s0, s1), (d0, d1)) = (ends(&standard.energy), ends(&data.energy));
    let (lo, hi) = (s0.max(d0), s1.min(d1));
    let span = format!("'{}' was measured from {d0:?} to {d1:?} eV", data.label);
    let sign = if invert { -1.0 } else { 1.0 };
    let yd = interp_extrapolated(&data.energy, &yd, &standard.energy, f64::NAN);
    let gaps: Vec<String> = [(standard, &ys), (data, &yd)]
        .into_iter()
        .filter_map(|(g, y)| {
            let at = standard.energy.iter().zip(y);
            let missing = at.filter(|(e, v)| (lo..=hi).contains(*e) && !v.is_finite());
            gaps(g, form, missing.map(|(e, _)| *e))
        })
        .collect();
    let (energy, diff): (Vec<f64>, Vec<f64>) = yd
        .into_iter()
        .zip(ys)
        .zip(&standard.energy)
        .filter(|(_, e)| (lo..=hi).contains(*e))
        .map(|((d, s), e)| (*e, sign * (d - multiplier * s)))
        .unzip();
    if energy.is_empty() {
        return Err(ProcessError::Invalid(format!(
            "no energy of '{}', {s0:?} to {s1:?} eV, was measured in both: {span}",
            standard.label
        )));
    }
    let cut = (d0 > s0 || d1 < s1).then(|| format!("E range used [{lo:?}, {hi:?}] eV: {span}"));
    Ok(Difference {
        energy,
        diff,
        cut,
        gaps: (!gaps.is_empty()).then(|| gaps.join("; ")),
    })
}

/// The area under `(x, y)` from `lo` to `hi`, as Athena integrates a
/// difference spectrum: Romberg's method, to six halvings or a change below
/// 1e-5, on the natural cubic spline through the points (Math::Spline), which
/// both must be among. That 1e-5 shrinks with a signal whose largest value
/// from `lo` to `hi` is below 1, so its area is as good in any unit of μ(E);
/// Athena's stops at the first halving of a small one.
pub fn spline_area(x: &[f64], y: &[f64], lo: f64, hi: f64) -> Result<f64, ProcessError> {
    number::size("lo", lo)?;
    number::size("hi", hi)?;
    number::curve(("x", x), ("y", y))?;
    if x.len() < 3 {
        return Err(ProcessError::TooFewPoints {
            what: "the difference spectrum",
            need: 3,
        });
    }
    // A spline has no slope between two points at one energy.
    if x.windows(2).any(|w| w[1] <= w[0]) {
        return Err(ProcessError::Invalid(
            "the difference's energies do not rise point by point".to_owned(),
        ));
    }
    let (first, last) = (x[0], x[x.len() - 1]);
    if let Some((name, end)) = [("lo", lo), ("hi", hi)]
        .into_iter()
        .find(|(_, end)| !(first..=last).contains(end))
    {
        return Err(ProcessError::Invalid(format!(
            "the area's {name}, {end:.2} eV, is not in the difference, \
             {first:.2} to {last:.2} eV"
        )));
    }
    let spline = NaturalSpline::new(x, y);
    const STEPS: usize = 6;
    const EPSILON: f64 = 1e-5;
    let (from, to) = (lo.min(hi), lo.max(hi));
    let within = x.iter().zip(y).filter(|(x, _)| (from..=to).contains(*x));
    let size = within.fold(0.0, |size: f64, (_, y)| size.max(y.abs()));
    let stop = EPSILON * size.min(1.0);
    let mut h = hi - lo;
    let mut est = [[0.0f64; STEPS + 1]; STEPS + 1];
    est[0][0] = h / 2.0 * (spline.at(lo) + spline.at(hi));
    for i in 1..=STEPS {
        h /= 2.0;
        let sum: f64 = (1..1usize << i)
            .step_by(2)
            .map(|j| spline.at(lo + j as f64 * h))
            .sum();
        est[i][0] = est[i - 1][0] / 2.0 + sum * h;
        for j in 1..=i {
            est[i][j] =
                (est[i][j - 1] - est[i - 1][j - 1]) / (4f64.powi(j as i32) - 1.0) + est[i][j - 1];
        }
        if (est[i][i] - est[i - 1][i - 1]).abs() <= stop {
            return Ok(est[i][i]);
        }
    }
    Ok(est[STEPS][STEPS])
}

/// Math::Spline: the natural cubic spline of Math::Derivative's `Derivative2`.
struct NaturalSpline<'a> {
    x: &'a [f64],
    y: &'a [f64],
    y2: Vec<f64>,
}

impl<'a> NaturalSpline<'a> {
    fn new(x: &'a [f64], y: &'a [f64]) -> Self {
        let m = x.len() - 1;
        let mut y2 = vec![0.0; m + 1];
        let mut u = vec![0.0; m + 1];
        for i in 1..m {
            let sig = (x[i] - x[i - 1]) / (x[i + 1] - x[i - 1]);
            let p = sig * y2[i - 1] + 2.0;
            y2[i] = (sig - 1.0) / p;
            u[i] = (6.0
                * ((y[i + 1] - y[i]) / (x[i + 1] - x[i]) - (y[i] - y[i - 1]) / (x[i] - x[i - 1]))
                / (x[i + 1] - x[i - 1])
                - sig * u[i - 1])
                / p;
        }
        for i in (0..m).rev() {
            y2[i] = y2[i] * y2[i + 1] + u[i];
        }
        Self { x, y, y2 }
    }

    fn at(&self, v: f64) -> f64 {
        let (x, y, y2) = (self.x, self.y, &self.y2);
        let (mut lo, mut hi) = (0, x.len() - 1);
        while hi - lo > 1 {
            let k = (hi + lo) / 2;
            if x[k] > v {
                hi = k;
            } else {
                lo = k;
            }
        }
        let h = x[lo + 1] - x[lo];
        let a = (x[lo + 1] - v) / h;
        let b = (v - x[lo]) / h;
        a * y[lo]
            + b * y[lo + 1]
            + ((a * a * a - a) * y2[lo] + (b * b * b - b) * y2[lo + 1]) * (h * h) / 6.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A natural spline through points of a line is that line, so the area is
    /// exact.
    #[test]
    fn the_area_under_a_line_is_exact() {
        let x: Vec<f64> = (0..11).map(f64::from).collect();
        let y: Vec<f64> = x.iter().map(|v| 2.0 * v + 1.0).collect();
        let area = spline_area(&x, &y, 1.0, 9.0).unwrap();
        assert!((area - 88.0).abs() < 1e-12, "{area}");
    }

    /// Over a repeated energy there is no spline to integrate, rather than
    /// a NaN area.
    #[test]
    fn a_repeated_energy_has_no_area() {
        let x = [0.0, 1.0, 1.0, 2.0, 3.0];
        let e = spline_area(&x, &[0.0, 1.0, 1.0, 2.0, 3.0], 0.5, 2.5).unwrap_err();
        assert_eq!(
            e.to_string(),
            "the difference's energies do not rise point by point"
        );
    }

    #[test]
    fn a_form_a_group_lacks_is_named() {
        let g = XasGroup::from_mu("g", vec![1.0, 2.0, 3.0], vec![1.0, 2.0, 3.0]);
        let err = difference(&g, &g, DiffForm::NormDeriv, 1.0, false).unwrap_err();
        assert_eq!(err.to_string(), "'g' has no normalized μ(E)");
        assert_eq!(
            difference(&g, &g, DiffForm::Deriv, 1.0, false)
                .unwrap()
                .diff,
            vec![0.0; 3]
        );
    }
}
