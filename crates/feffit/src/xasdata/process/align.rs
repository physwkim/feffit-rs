//! Athena's energy alignment and calibration (Demeter `Data/E0.pm` `align`,
//! `align_with_reference` and `calibrate`, `process/larch/align.tmpl`).

use super::{ProcessError, interp_extrapolated};
use crate::lm::lmfit_leastsq;
use crate::xasdata::XasGroup;
use crate::xasdata::athena::Stages;
use crate::xasdata::batch::ReduceParams;
use crate::xasdata::xmu::transmission_mu;
use crate::xasproc::lincombo::lmfit_default_cfg;
use crate::xasproc::mathutils::{dmude, index_of};
use crate::xasproc::{ReduceError, find_e0};

/// The range the alignment compares, eV about the standard's E0.
pub const ALIGN_RANGE: (f64, f64) = (-20.0, 50.0);

/// One spectrum to align: its energies, μ(E) and E0.
#[derive(Clone, Copy, Debug)]
pub struct Spectrum<'a> {
    pub energy: &'a [f64],
    pub mu: &'a [f64],
    pub e0: f64,
}

/// What [`align_spectra`] found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Alignment {
    /// The shift, eV, that brings the data onto the standard.
    pub shift: f64,
    /// Its uncertainty, eV, when the fit gives one.
    pub delta_shift: Option<f64>,
    /// The scale the fit put on the data's derivative.
    pub scale: f64,
}

/// Which of a group's spectra an alignment compares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignWith {
    /// Its μ(E).
    Mu,
    /// Its reference channel ln(It/Iref), as Athena aligns data by their
    /// references.
    Reference,
}

/// The shift that brings `data` onto `standard`: a fit of the data's dμ/dE,
/// shifted and scaled, to the standard's over [`ALIGN_RANGE`] about the
/// standard's E0, starting from the difference of the two E0s.
pub fn align_spectra(standard: Spectrum, data: Spectrum) -> Result<Alignment, ProcessError> {
    let xs = standard.energy;
    let i1 = index_of(xs, standard.e0 + ALIGN_RANGE.0);
    let i2 = index_of(xs, standard.e0 + ALIGN_RANGE.1);
    if i2 < i1 + 2 || data.energy.len() < 2 {
        return Err(ProcessError::TooFewPoints {
            what: "the alignment range",
            need: 2,
        });
    }
    let target = dmude(standard.mu, xs);
    let resid = |p: &[f64]| {
        let shifted: Vec<f64> = data.energy.iter().map(|e| e + p[0]).collect();
        let on_grid = interp_extrapolated(&shifted, data.mu, xs, 0.0);
        let d = dmude(&on_grid, xs);
        Ok((i1..i2).map(|i| target[i] - p[1] * d[i]).collect())
    };
    let fit = lmfit_leastsq(
        resid,
        &[standard.e0 - data.e0, 1.0],
        &lmfit_default_cfg(),
        || ProcessError::NonFinite,
    )?;
    let nfree = (i2 - i1 - 2) as f64;
    let delta_shift = fit
        .covar()
        .filter(|_| nfree > 0.0)
        .map(|c| (c[0][0] * fit.fnorm.powi(2) / nfree).sqrt());
    Ok(Alignment {
        shift: fit.x[0],
        delta_shift,
        scale: fit.x[1],
    })
}

/// [`align_spectra`] on two groups' μ(E), each at its E0 (found when it has
/// none), or on their reference channels, each at the E0 found for it.
pub fn align_groups(
    standard: &XasGroup,
    data: &XasGroup,
    with: AlignWith,
) -> Result<Alignment, ProcessError> {
    let read = |g: &XasGroup| -> Result<(Vec<f64>, f64), ProcessError> {
        let found = |mu: &[f64]| {
            find_e0(&g.energy, mu).map_err(|error| ProcessError::Reduce {
                label: g.label.clone(),
                error,
            })
        };
        match with {
            AlignWith::Mu if g.mu.is_empty() => Err(ProcessError::Missing {
                label: g.label.clone(),
                what: "μ(E)",
            }),
            AlignWith::Mu => {
                let e0 = match g.e0 {
                    Some(e0) => e0,
                    None => found(&g.mu)?,
                };
                Ok((g.mu.clone(), e0))
            }
            AlignWith::Reference => {
                let (Some(it), Some(iref)) = (&g.it, &g.iref) else {
                    return Err(ProcessError::Missing {
                        label: g.label.clone(),
                        what: "reference channel (It and Iref)",
                    });
                };
                let mu = transmission_mu(it, iref);
                let e0 = found(&mu)?;
                Ok((mu, e0))
            }
        }
    };
    let (smu, se0) = read(standard)?;
    let (dmu, de0) = read(data)?;
    align_spectra(
        Spectrum {
            energy: &standard.energy,
            mu: &smu,
            e0: se0,
        },
        Spectrum {
            energy: &data.energy,
            mu: &dmu,
            e0: de0,
        },
    )
}

/// Move `group` `delta` eV along its energy axis, as Athena's energy shift
/// does, and compute again the stages it had, with its own settings (else
/// `fallback`'s). Its E0 stays where those settings put it; `e0` gives it a
/// new one, as a calibration does.
pub fn shift_group(
    group: &mut XasGroup,
    delta: f64,
    e0: Option<f64>,
    fallback: &ReduceParams,
) -> Result<(), ReduceError> {
    let params = super::with_e0(group.settings(fallback).into_owned(), e0);
    let stages = Stages::of(group);
    for e in &mut group.energy {
        *e += delta;
    }
    group.energy_shift += delta;
    group.clear_derived();
    stages.run(group, &params)
}

/// Calibrate `group` as Athena does: the energy `from` (its E0, or a point
/// picked on its edge) moves to `to`, which becomes its E0.
pub fn calibrate_group(
    group: &mut XasGroup,
    from: f64,
    to: f64,
    fallback: &ReduceParams,
) -> Result<(), ReduceError> {
    shift_group(group, to - from, Some(to), fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xasdata::reduce::{FtParams, XftrParams, normalize};
    use crate::xasproc::{AutobkParams, PreEdgeParams};

    fn params() -> ReduceParams {
        ReduceParams {
            pre: PreEdgeParams::default(),
            autobk: AutobkParams::default(),
            ft: FtParams::default(),
            xftr: XftrParams::default(),
        }
    }

    fn edge() -> XasGroup {
        let energy: Vec<f64> = (0..600).map(|i| 8800.0 + i as f64).collect();
        let mu = energy
            .iter()
            .map(|e| 0.5 + ((e - 8980.0) / 2.0).atan() / std::f64::consts::PI)
            .collect();
        XasGroup::from_mu("edge", energy, mu)
    }

    /// The stages a group had are computed again on the moved energies; its
    /// E0 moves only when found or set anew.
    #[test]
    fn a_shift_moves_the_spectrum_and_keeps_the_stages_it_had() {
        let mut fixed = params();
        fixed.pre.e0 = Some(8980.0);
        let mut g = edge();
        normalize(&mut g, &fixed.pre).unwrap();
        shift_group(&mut g, 2.0, None, &fixed).unwrap();
        assert_eq!(
            (g.energy[0], g.energy_shift, g.e0),
            (8802.0, 2.0, Some(8980.0))
        );
        assert!(g.norm.is_some() && g.k.is_none());

        calibrate_group(&mut g, 8980.0, 8979.0, &fixed).unwrap();
        assert_eq!(
            (g.energy[0], g.energy_shift, g.e0),
            (8801.0, 1.0, Some(8979.0))
        );

        let mut raw = edge();
        shift_group(&mut raw, -2.0, None, &fixed).unwrap();
        assert_eq!((raw.energy[0], raw.norm.is_none()), (8798.0, true));
    }

    #[test]
    fn a_group_without_a_reference_channel_is_named() {
        let g = edge();
        assert_eq!(
            align_groups(&g, &g, AlignWith::Reference)
                .unwrap_err()
                .to_string(),
            "'edge' has no reference channel (It and Iref)"
        );
    }
}
