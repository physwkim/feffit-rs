//! Athena's processing tools, computed as Demeter 0.9.26 does them with larch:
//! [`merge`], energy [`align`]ment and calibration, the [`difference`]
//! spectrum, the [`logratio`] / phase-difference cumulant fit, the
//! [`selfabs`]orption corrections, the [`rebin`]ning of μ(E), the
//! [`peakfit`] of XANES, the [`whiteline`] position, the ways of setting
//! [`e0`] and the change of a group's data type ([`change_data_type`]).

pub mod align;
pub mod difference;
pub mod e0;
pub mod logratio;
pub mod merge;
pub mod peakfit;
pub mod rebin;
pub mod selfabs;
pub mod whiteline;

use std::fmt;

use crate::xasdata::athena::{Stages, for_any_group};
use crate::xasdata::batch::ReduceParams;
use crate::xasdata::{DataType, XasGroup};
use crate::xasproc::ReduceError;
use merge::MergeSpace;

/// Why a processing tool could not run on the groups it was given.
#[derive(Clone, Debug, PartialEq)]
pub enum ProcessError {
    /// `got` groups were given where the tool needs `need`.
    TooFewGroups { need: usize, got: usize },
    /// The group labelled `label` has no `what`, which the tool reads.
    Missing { label: String, what: &'static str },
    /// The groups have no common range of `what`.
    NoOverlap { what: &'static str },
    /// `what` holds fewer than `need` points.
    TooFewPoints { what: &'static str, need: usize },
    /// The fit met a NaN or infinite value.
    NonFinite,
    /// A setting is outside what the tool accepts.
    Invalid(String),
    /// A reduction step failed on the group labelled `label`.
    Reduce { label: String, error: ReduceError },
}

impl fmt::Display for ProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProcessError::TooFewGroups { need, got } => {
                write!(f, "needs at least {need} groups, {got} given")
            }
            ProcessError::Missing { label, what } => write!(f, "'{label}' has no {what}"),
            ProcessError::NoOverlap { what } => write!(f, "the groups share no range of {what}"),
            ProcessError::TooFewPoints { what, need } => {
                write!(f, "{what} holds fewer than {need} points")
            }
            ProcessError::NonFinite => f.write_str("the fit met a NaN or infinite value"),
            ProcessError::Invalid(why) => f.write_str(why),
            ProcessError::Reduce { label, error } => write!(f, "'{label}': {error}"),
        }
    }
}

impl std::error::Error for ProcessError {}

/// Compute `stages` of a group a tool made from `like`, with the settings
/// `like` is computed with (else `fallback`'s) and, for a μ(E), its E0
/// ([`XasGroup::e0_or_find`]), as Athena gives a merge, a difference or a
/// corrected spectrum the parameters, `bkg_e0`, `bkg_z` and `fft_edge` among
/// them, of the group it came from. Only a [merge](XasGroup::merged) has
/// `like`'s background standard, and only one of μ(E) a step fixed for it: the
/// other spectra are not on the scale of `like`'s μ(E). Athena fixes a merge
/// of normalized μ(E) at that step too, which divides it by the step twice.
pub fn compute_like(
    group: &mut XasGroup,
    like: &XasGroup,
    stages: Stages,
    fallback: &ReduceParams,
) -> Result<(), ReduceError> {
    let e0 = match stages {
        Stages::Transform => None,
        Stages::Background | Stages::Normalize | Stages::Raw => Some(like.e0_or_find()?),
    };
    group.absorber = like.absorber.clone();
    let settings = like.settings(fallback);
    let params = match group.merged {
        Some(MergeSpace::Mu | MergeSpace::Chi) => settings.into_owned(),
        Some(MergeSpace::Norm) => {
            let mut p = settings.into_owned();
            p.pre.step = None;
            p.autobk.edge_step = None;
            p
        }
        None => for_any_group(&settings),
    };
    stages.run(group, &with_e0(params, e0))
}

/// Give a μ(E) group Athena's data type `data_type`, normalized already or
/// not, and compute again what it had for its new type, with its settings
/// (else `fallback`'s), as Athena does on changing a group's data type.
pub fn change_data_type(
    group: &mut XasGroup,
    data_type: DataType,
    normalized: bool,
    fallback: &ReduceParams,
) -> Result<(), ReduceError> {
    let had = Stages::of(group);
    let params = group.settings(fallback).into_owned();
    group.data_type = data_type;
    group.normalized = normalized;
    group.clear_derived();
    match had {
        Stages::Background | Stages::Normalize => Stages::Background.run(group, &params),
        Stages::Raw => Stages::Raw.run(group, &params),
        Stages::Transform => Ok(()),
    }
}

fn with_e0(mut params: ReduceParams, e0: Option<f64>) -> ReduceParams {
    if let Some(e0) = e0 {
        params.pre.e0 = Some(e0);
        params.autobk.ek0 = Some(e0);
    }
    params
}

/// larch's `interp(x, y, xnew, kind='linear', fill_value=fill)` for an
/// ascending `x`: linear between the points and, when `xnew` ascends too,
/// along the line through the two end points beyond them; otherwise `fill`
/// there. Two points at one energy give larch's values: the later one's at
/// it, and beyond the ends the pair's mean.
pub(crate) fn interp_extrapolated(x: &[f64], y: &[f64], xnew: &[f64], fill: f64) -> Vec<f64> {
    let n = x.len();
    let extrapolate = xnew.windows(2).all(|w| w[1] >= w[0]);
    let line = |i: usize, v: f64| {
        let w = x[i + 1] - x[i];
        if w != 0.0 {
            y[i] + (v - x[i]) * (y[i + 1] - y[i]) / w
        } else if v == x[i] {
            y[i + 1]
        } else {
            0.5 * (y[i] + y[i + 1])
        }
    };
    xnew.iter()
        .map(|&v| {
            if v < x[0] || v > x[n - 1] {
                if !extrapolate {
                    fill
                } else if v < x[0] {
                    line(0, v)
                } else {
                    line(n - 2, v)
                }
            } else {
                let i = x.partition_point(|&xi| xi <= v).clamp(1, n - 1) - 1;
                line(i, v)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xasdata::reduce::{FtParams, XftrParams};
    use crate::xasdata::{ColumnFile, MonitorPolicy, MuSpec, build_mu};
    use crate::xasproc::{AutobkParams, PreEdgeParams};

    fn params() -> ReduceParams {
        ReduceParams {
            pre: PreEdgeParams::default(),
            autobk: AutobkParams::default(),
            ft: FtParams::default(),
            xftr: XftrParams::default(),
        }
    }

    fn cu() -> XasGroup {
        let cf = ColumnFile::from_text(include_str!("../../../tests/data/cu.xmu")).unwrap();
        let spec = MuSpec::Raw { energy: 0, mu: 1 };
        let (energy, mu) = build_mu(&cf, &spec, MonitorPolicy::AsRecorded).unwrap();
        XasGroup::from_mu("cu", energy, mu)
    }

    /// A group made from one with no E0 of its own is computed at the E0
    /// found on that one's μ(E), not on its own.
    #[test]
    fn a_group_made_like_another_takes_its_e0() {
        let like = cu();
        let found = crate::xasproc::find_e0(&like.energy, &like.mu).unwrap();
        let mut made = like.clone();
        made.mu = like.mu.iter().map(|m| m * m).collect();
        made.label = "made".to_owned();
        compute_like(&mut made, &like, Stages::Normalize, &params()).unwrap();
        assert_eq!(made.e0, Some(found));
    }

    /// A step fixed for a group's μ(E) fixes only a merge of μ(E) made from
    /// it, and its background standard serves only a merge.
    #[test]
    fn a_group_made_from_another_has_its_own_step_unless_it_merges_mu() {
        let mut like = cu();
        let mut p = params();
        p.pre.step = Some(7.0);
        p.autobk.k_std = Some(vec![0.0, 20.0]);
        p.autobk.chi_std = Some(vec![0.0, 0.0]);
        Stages::Background.run(&mut like, &p).unwrap();
        let of = |merged| {
            let mut made = cu();
            made.merged = merged;
            compute_like(&mut made, &like, Stages::Background, &params()).unwrap();
            let bk = &made.reduced_with.as_ref().unwrap().autobk;
            (made.edge_step.unwrap(), bk.k_std.is_some())
        };
        let mut fitted = cu();
        Stages::Background.run(&mut fitted, &params()).unwrap();
        let own = fitted.edge_step.unwrap();
        assert!((own - 7.0).abs() > 1.0);
        assert_eq!(of(Some(MergeSpace::Mu)), (7.0, true));
        let (step, standard) = of(Some(MergeSpace::Norm));
        assert!((step - own).abs() < 1e-3 * own && standard, "{step} {own}");
        let (step, standard) = of(None);
        assert!((step - own).abs() < 1e-3 * own && !standard, "{step} {own}");
    }

    /// A XANES group is normalized only; a group normalized already is its
    /// own normalization, with a step of 1 for AUTOBK too.
    #[test]
    fn a_data_type_change_computes_the_group_again_as_its_type() {
        let mut p = params();
        let mut g = cu();
        crate::xasdata::reduce_group(&mut g, &p.pre, &p.autobk, &p.ft, &p.xftr, 0.0).unwrap();
        let step = g.edge_step.unwrap();
        assert!(step > 0.5 && g.chi.is_some());

        change_data_type(&mut g, DataType::Xanes, false, &p).unwrap();
        assert!(g.norm.is_some() && g.chi.is_none() && g.k.is_none() && g.r.is_none());
        assert_eq!(g.edge_step, Some(step));

        let raw = g.mu.clone();
        change_data_type(&mut g, DataType::Mu, true, &p).unwrap();
        assert_eq!(g.norm.as_deref(), Some(raw.as_slice()));
        assert_eq!(g.flat.as_deref(), Some(raw.as_slice()));
        assert_eq!(g.edge_step, Some(1.0));
        assert!(g.chi.is_some() && g.r.is_some());
        p.autobk.edge_step = Some(7.0);
        crate::xasdata::autobk_group(&mut g, &p.autobk, 0.0).unwrap();
        assert_eq!(g.edge_step, Some(1.0), "AUTOBK keeps the step of 1");

        let mut bare = cu();
        change_data_type(&mut bare, DataType::Xanes, true, &p).unwrap();
        assert!(bare.norm.is_none(), "a group never computed stays so");
    }

    /// The values larch's interp gives for the same points (larch 2026.3).
    #[test]
    fn interpolates_as_larch_does_and_extends_the_end_lines() {
        let x = [1.0, 2.0, 3.0, 4.0];
        let y = [1.0, 3.0, 4.0, 8.0];
        let out = interp_extrapolated(&x, &y, &[0.0, 0.5, 2.5, 4.0, 5.0, 6.0], 0.0);
        assert_eq!(out, vec![-1.0, 0.0, 3.5, 8.0, 12.0, 16.0]);
        assert_eq!(
            interp_extrapolated(&x, &y, &[6.0, 2.5], 0.0),
            vec![0.0, 3.5]
        );
        let last = interp_extrapolated(
            &[1.0, 2.0, 3.0, 4.0, 4.0],
            &[1.0, 3.0, 4.0, 8.0, 9.0],
            &[2.5, 4.0, 5.0, 6.0],
            0.0,
        );
        assert_eq!(last, vec![3.5, 9.0, 8.5, 8.5]);
        let first = interp_extrapolated(
            &[1.0, 1.0, 2.0, 3.0],
            &[1.0, 2.0, 3.0, 4.0],
            &[-1.0, 0.0, 1.0, 2.5],
            0.0,
        );
        assert_eq!(first, vec![1.5, 1.5, 2.0, 3.5]);
    }
}
