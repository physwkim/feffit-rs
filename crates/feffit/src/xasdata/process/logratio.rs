//! Athena's log-ratio / phase-difference analysis (Demeter `LogRatio.pm`, after
//! G. Bunker, Nucl. Instrum. Meth. 207 (1983) 437): the cumulant differences
//! of one shell between data and a standard, from their back-transformed χ(q).
//!
//! The amplitude model is Ifeffit's `lr_fit` template, a fit to the log of
//! the amplitude ratio; Demeter's larch template fits the ratio itself.

use super::ProcessError;
use crate::lm::{LmfitConfig, lmfit_leastsq, uncertainty};
use crate::number::{self, BadNumber};
use crate::outputs::complex_phase;
use crate::transform::{FitSpace, Transform};
use crate::xasdata::XasGroup;
use crate::xasdata::reduce::{FtParams, XftrParams, xftf_group, xftr_group};
use crate::xasproc::mathutils::index_of;

/// What [`log_ratio`] found.
#[derive(Clone, Debug, PartialEq)]
pub struct LogRatio {
    /// The cumulant differences, zeroth to fourth: ln of the amplitude ratio,
    /// ΔR, Δσ², ΔC₃ and ΔC₄.
    pub cumulants: [f64; 5],
    /// Their uncertainties, when the fits give them: not with as many variables
    /// as points, nor with no misfit left to tell the noise by.
    pub errors: [Option<f64>; 5],
    /// The q grid of the curves below.
    pub q: Vec<f64>,
    /// ln(|χ_data(q)| / |χ_standard(q)|).
    pub ratio: Vec<f64>,
    /// The even-cumulant fit to `ratio`.
    pub even: Vec<f64>,
    /// The phase difference of χ_data(q) and χ_standard(q).
    pub phase: Vec<f64>,
    /// The odd-cumulant fit to `phase`.
    pub odd: Vec<f64>,
}

/// One back-transformed χ(q), as its real and imaginary parts.
#[derive(Clone, Copy, Debug)]
pub struct ChiQ<'a> {
    pub re: &'a [f64],
    pub im: &'a [f64],
}

/// Fit, over `qmin..qmax`, ln(|χ_d|/|χ_s|) = c₀ − 2c₂q² + ⅔c₄q⁴ and
/// φ_d − φ_s = 2c₁q − ⁴⁄₃c₃q³ + 2π·`twopi`, with `standard` and `data` on the
/// grid `q`. A χ(q) of 0 in that range has no logarithm and is refused.
pub fn log_ratio(
    q: &[f64],
    standard: ChiQ,
    data: ChiQ,
    qmin: f64,
    qmax: f64,
    twopi: i32,
) -> Result<LogRatio, ProcessError> {
    labelled(q, ("standard", standard), ("data", data), qmin, qmax, twopi)
}

/// [`log_ratio`] of two χ(q), each with the name a refusal gives it.
fn labelled(
    q: &[f64],
    (standard_label, standard): (&str, ChiQ),
    (data_label, data): (&str, ChiQ),
    qmin: f64,
    qmax: f64,
    twopi: i32,
) -> Result<LogRatio, ProcessError> {
    number::end("qmin", qmin)?;
    number::end("qmax", qmax)?;
    let n = q.len();
    if [standard.re, standard.im, data.re, data.im]
        .iter()
        .any(|a| a.len() != n)
    {
        return Err(ProcessError::Invalid(
            "the two χ(q) are not on one q grid".to_owned(),
        ));
    }
    for (name, y) in [
        ("standard.re", standard.re),
        ("standard.im", standard.im),
        ("data.re", data.re),
        ("data.im", data.im),
    ] {
        number::curve(("q", q), (name, y))?;
    }
    let mag = |c: ChiQ| -> Vec<f64> { c.re.iter().zip(c.im).map(|(a, b)| a.hypot(*b)).collect() };
    let (ms, md) = (mag(standard), mag(data));
    let ratio: Vec<f64> = md.iter().zip(&ms).map(|(d, s)| (d / s).ln()).collect();
    let (ps, pd) = (
        complex_phase(standard.re, standard.im),
        complex_phase(data.re, data.im),
    );
    let phase: Vec<f64> = pd.iter().zip(&ps).map(|(d, s)| d - s).collect();

    let (i1, i2) = (index_of(q, qmin), index_of(q, qmax));
    if i2 < i1 + 3 {
        return Err(ProcessError::TooFewPoints {
            what: "the range qmin to qmax of χ(q)",
            need: 3,
        });
    }
    for (label, m) in [(standard_label, &ms), (data_label, &md)] {
        if let Some(from) = (i1..i2).find(|&i| m[i] == 0.0) {
            let end = (from..i2).find(|&i| m[i] != 0.0).unwrap_or(i2);
            return Err(ProcessError::NoAmplitude {
                label: label.to_owned(),
                from: q[from],
                to: q[end - 1],
            });
        }
    }
    let offset = f64::from(twopi) * 2.0 * std::f64::consts::PI;
    let even_at = |p: &[f64], q: f64| p[0] - 2.0 * p[1] * q * q + (2.0 / 3.0) * p[2] * q.powi(4);
    let odd_at = |p: &[f64], q: f64| 2.0 * p[0] * q - (4.0 / 3.0) * p[1] * q.powi(3) + offset;

    let fit = |model: &dyn Fn(&[f64], f64) -> f64, y: &[f64], start: &[f64]| {
        let r = lmfit_leastsq(
            |p| Ok((i1..i2).map(|i| y[i] - model(p, q[i])).collect()),
            start,
            &LmfitConfig::default(),
            || ProcessError::NonFinite,
        )?;
        let nfree = (i2 - i1 - start.len()) as f64;
        let chisqr = r.fnorm.powi(2);
        // ln|χ| and the phase in rad are off by the rounding of χ over its size.
        let misfit = chisqr / (i2 - i1) as f64;
        let errors: Vec<Option<f64>> = match r.covar() {
            Some(c) if nfree > 0.0 => (0..start.len())
                .map(|j| uncertainty(c[j][j] * chisqr / nfree, misfit))
                .collect(),
            _ => vec![None; start.len()],
        };
        Ok::<_, ProcessError>((r.x, errors))
    };
    let (pe, ee) = fit(&even_at, &ratio, &[1.0, 0.0, 0.0])?;
    let (po, eo) = fit(&odd_at, &phase, &[0.0, 0.0])?;
    Ok(LogRatio {
        cumulants: [pe[0], po[0], pe[1], po[1], pe[2]],
        errors: [ee[0], eo[0], ee[1], eo[1], ee[2]],
        even: q.iter().map(|&v| even_at(&pe, v)).collect(),
        odd: q.iter().map(|&v| odd_at(&po, v)).collect(),
        q: q.to_vec(),
        ratio,
        phase,
    })
}

/// Refuses the window of either transform that lets nothing of `t` through.
fn check_windows(t: &XasGroup, ft: &FtParams, xftr: &XftrParams) -> Result<(), BadNumber> {
    let windows = Transform::new(
        ft.kmin,
        ft.kmax,
        vec![ft.kweight],
        ft.dk,
        None,
        ft.window,
        ft.nfft,
        ft.kstep,
        xftr.rmin,
        xftr.rmax,
        xftr.dr,
        None,
        xftr.window,
        xftr.rmin,
        FitSpace::Q,
    )?;
    let last_k = t.k.iter().flatten().fold(0.0, |a: f64, k| a.max(*k));
    let last = (last_k / ft.kstep).round().min(ft.nfft as f64 - 1.0);
    windows.check_k_window(last as usize + 1)?;
    windows.check_r_window(t.r.as_ref().map_or(0, Vec::len))
}

/// [`log_ratio`] of two groups' χ(k), each transformed with `ft` and `xftr`
/// first, as Athena gives the data the standard's transform settings.
pub fn log_ratio_groups(
    standard: &XasGroup,
    data: &XasGroup,
    ft: &FtParams,
    xftr: &XftrParams,
    qmin: f64,
    qmax: f64,
    twopi: i32,
) -> Result<LogRatio, ProcessError> {
    let transformed = |g: &XasGroup| {
        let (Some(k), Some(chi)) = (&g.k, &g.chi) else {
            return Err(ProcessError::Missing {
                label: g.label.clone(),
                what: "χ(k)",
            });
        };
        let mut t = XasGroup::from_chi("", k.clone(), chi.clone());
        xftf_group(&mut t, ft)
            .and_then(|_| xftr_group(&mut t, xftr))
            .map_err(|e| ProcessError::Reduce {
                label: g.label.clone(),
                error: e.into(),
            })?;
        let windows = check_windows(&t, ft, xftr);
        match (t.q, t.chiq_re, t.chiq_im) {
            (Some(q), Some(re), Some(im)) if q.len() > 2 => {
                if re.iter().chain(&im).all(|c| *c == 0.0) {
                    windows?;
                }
                Ok((q, re, im))
            }
            (Some(_), ..) => Err(ProcessError::TooFewPoints {
                what: "χ(q) up to qmax_out, at a q step set by kstep,",
                need: 3,
            }),
            _ => Err(ProcessError::TooFewPoints {
                what: "χ(R) up to rmax_out, at an R step set by kstep,",
                need: 2,
            }),
        }
    };
    let (q, sre, sim) = transformed(standard)?;
    let (_, dre, dim) = transformed(data)?;
    labelled(
        &q,
        (&standard.label, ChiQ { re: &sre, im: &sim }),
        (&data.label, ChiQ { re: &dre, im: &dim }),
        qmin,
        qmax,
        twopi,
    )
}
