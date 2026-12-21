//! Athena's energy alignment and calibration (Demeter `Data/E0.pm` `align`,
//! `align_with_reference` and `calibrate`, `process/larch/align.tmpl`).

use super::{ProcessError, interp_extrapolated};
use crate::lm::lmfit_leastsq;
use crate::xasdata::XasGroup;
use crate::xasdata::athena::Stages;
use crate::xasdata::batch::ReduceParams;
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
    /// Its reference foil, as Athena aligns data by their references.
    Reference,
}

impl AlignWith {
    /// The spectrum of `g` this compares, point for point with its energies,
    /// or `None` when `g` has none.
    pub fn spectrum(self, g: &XasGroup) -> Option<Vec<f64>> {
        let n = g.energy.len();
        let mu = match self {
            AlignWith::Mu => &g.mu,
            AlignWith::Reference => &g.reference.as_ref()?.mu,
        };
        (n > 1 && mu.len() == n).then(|| mu.clone())
    }

    /// [`spectrum`](Self::spectrum) and its edge: the group's E0 for its
    /// μ(E), found when it has none; the one found for its foil.
    pub fn edge(self, g: &XasGroup) -> Result<(Vec<f64>, f64), ProcessError> {
        let mu = self.spectrum(g).ok_or_else(|| ProcessError::Missing {
            label: g.label.clone(),
            what: self.what(),
        })?;
        let e0 = match (self, g.e0) {
            (AlignWith::Mu, Some(e0)) => e0,
            _ => find_e0(&g.energy, &mu).map_err(|error| ProcessError::Reduce {
                label: g.label.clone(),
                error,
            })?,
        };
        Ok((mu, e0))
    }

    /// What [`spectrum`](Self::spectrum) reads, for a group that lacks it.
    pub fn what(self) -> &'static str {
        match self {
            AlignWith::Mu => "μ(E)",
            AlignWith::Reference => "reference foil",
        }
    }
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

/// [`align_spectra`] on the spectra `with` names of two groups, each at its
/// [`edge`](AlignWith::edge).
pub fn align_groups(
    standard: &XasGroup,
    data: &XasGroup,
    with: AlignWith,
) -> Result<Alignment, ProcessError> {
    let (smu, se0) = with.edge(standard)?;
    let (dmu, de0) = with.edge(data)?;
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

/// Calibrate `group` as Athena does: the energy `from`, on the spectrum
/// `with` names, moves to `to`. Calibrated on its μ(E), `to` becomes its E0;
/// calibrated on its foil, it keeps the E0 its settings give, as Athena
/// leaves a record's E0 when its reference record is calibrated.
pub fn calibrate_group(
    group: &mut XasGroup,
    from: f64,
    to: f64,
    with: AlignWith,
    fallback: &ReduceParams,
) -> Result<(), ReduceError> {
    let e0 = match with {
        AlignWith::Mu => Some(to),
        AlignWith::Reference => None,
    };
    shift_group(group, to - from, e0, fallback)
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

    fn step(energy: &[f64], at: f64) -> Vec<f64> {
        energy
            .iter()
            .map(|e| 0.5 + ((e - at) / 2.0).atan() / std::f64::consts::PI)
            .collect()
    }

    fn edge() -> XasGroup {
        let energy: Vec<f64> = (0..600).map(|i| 8800.0 + i as f64).collect();
        let mu = step(&energy, 8980.0);
        XasGroup::from_mu("edge", energy, mu)
    }

    /// A group with its edge at `at` and its foil's at `foil`.
    fn with_foil(at: f64, foil: f64) -> XasGroup {
        let mut g = edge();
        g.mu = step(&g.energy, at);
        g.reference = Some(crate::xasdata::Reference {
            mu: step(&g.energy, foil),
            athena: None,
        });
        g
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

        calibrate_group(&mut g, 8980.0, 8979.0, AlignWith::Mu, &fixed).unwrap();
        assert_eq!(
            (g.energy[0], g.energy_shift, g.e0),
            (8801.0, 1.0, Some(8979.0))
        );

        let mut raw = edge();
        shift_group(&mut raw, -2.0, None, &fixed).unwrap();
        assert_eq!((raw.energy[0], raw.norm.is_none()), (8798.0, true));
    }

    #[test]
    fn a_group_without_a_reference_foil_is_named() {
        let g = edge();
        assert_eq!(
            align_groups(&g, &g, AlignWith::Reference)
                .unwrap_err()
                .to_string(),
            "'edge' has no reference foil"
        );
    }

    /// By reference, the shift is the foils', whatever the samples' edges
    /// do.
    #[test]
    fn aligning_by_reference_fits_the_foils() {
        let (standard, data) = (with_foil(8980.0, 8990.0), with_foil(8985.0, 8992.0));
        let by_mu = align_groups(&standard, &data, AlignWith::Mu).unwrap();
        let by_foil = align_groups(&standard, &data, AlignWith::Reference).unwrap();
        assert!((by_mu.shift + 5.0).abs() < 1e-3, "{by_mu:?}");
        assert!((by_foil.shift + 2.0).abs() < 1e-3, "{by_foil:?}");
    }

    /// Calibrated by its foil, a group moves with the foil onto the edge
    /// energy and keeps the E0 its settings give.
    #[test]
    fn a_group_calibrated_by_its_foil_moves_with_it() {
        let mut fixed = params();
        fixed.pre.e0 = Some(8980.0);
        let mut g = with_foil(8980.0, 8990.0);
        normalize(&mut g, &fixed.pre).unwrap();
        let (_, found) = AlignWith::Reference.edge(&g).unwrap();
        calibrate_group(&mut g, found, 8979.0, AlignWith::Reference, &fixed).unwrap();
        assert!((g.energy_shift - (8979.0 - found)).abs() < 1e-12);
        assert_eq!(g.e0, Some(8980.0));
        let (_, now) = AlignWith::Reference.edge(&g).unwrap();
        assert!((now - 8979.0).abs() < 1e-9, "{now}");
    }
}
