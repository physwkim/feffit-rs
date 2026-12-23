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
mod made;
pub mod merge;
pub mod peakfit;
pub mod rebin;
pub mod selfabs;
pub mod whiteline;

use std::fmt;
use std::ops::Range;

use crate::linear::{Outside, interp};
use crate::number::{self, BadNumber};
use crate::xasdata::athena::Stages;
use crate::xasdata::batch::ReduceParams;
use crate::xasdata::{DataType, XasGroup};
use crate::xasproc::ReduceError;
pub use made::{How, compute_like};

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
    /// The χ(q) of the group labelled `label` is 0 from q `from` to `to`, where
    /// a log ratio needs its logarithm.
    NoAmplitude { label: String, from: f64, to: f64 },
    /// A setting is outside what the tool accepts.
    Invalid(String),
    /// A parameter is a number the tool cannot compute with.
    BadNumber(BadNumber),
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
            ProcessError::NoAmplitude { label, from, to } => {
                write!(f, "the χ(q) of '{label}' is 0 ")?;
                if from == to {
                    write!(f, "at q = {from:.3}")?;
                } else {
                    write!(f, "from q = {from:.3} to {to:.3}")?;
                }
                f.write_str(" Å⁻¹, which has no logarithm; fit a range where it has an amplitude")
            }
            ProcessError::Invalid(why) => f.write_str(why),
            ProcessError::BadNumber(e) => write!(f, "{e}"),
            ProcessError::Reduce { label, error } => write!(f, "'{label}': {error}"),
        }
    }
}

impl std::error::Error for ProcessError {}

impl From<BadNumber> for ProcessError {
    fn from(e: BadNumber) -> Self {
        ProcessError::BadNumber(e)
    }
}

/// An energy measured so often that no derivative by the energies as given has
/// a value there: three times or more, or twice where no point lies beyond.
#[derive(Clone, Copy, Debug, PartialEq)]
struct NoSlope {
    energy: f64,
    times: usize,
    end: &'static str,
}

impl NoSlope {
    /// The first at one of `rows`.
    fn find(energy: &[f64], mut rows: Range<usize>) -> Option<Self> {
        let last = energy.len().checked_sub(1)?;
        rows.find_map(|i| {
            let at = energy[i];
            let same = |e: &&f64| **e == at;
            let before = energy[..i].iter().rev().take_while(same).count();
            let times = before + energy[i..].iter().take_while(same).count();
            let flat = energy[(i + 1).min(last)] == energy[i.saturating_sub(1)];
            (flat && times > 1).then_some(NoSlope {
                energy: at,
                times,
                end: match i {
                    _ if times > 2 => "",
                    0 => "the first energy used, ",
                    _ => "the last energy used, ",
                },
            })
        })
    }

    /// Those at `rows`, each once, as what the group labelled `label` has.
    fn told(label: &str, energy: &[f64], rows: impl IntoIterator<Item = usize>) -> Option<String> {
        let mut found = Vec::new();
        for row in rows {
            found.extend(NoSlope::find(energy, row..row + 1).filter(|n| !found.contains(n)));
        }
        let more = match found.len() {
            0 => return None,
            1 => String::new(),
            n => format!(", nor at {} more measured so often", n - 1),
        };
        Some(format!("'{label}' has {}{more}", found[0]))
    }
}

/// The energies measured so often that the derivative of `mu`, of the group
/// labelled `label`, has no value there: what to say beside a graph of it,
/// which has a gap at each.
pub fn derivative_gaps(label: &str, energy: &[f64], mu: &[f64]) -> Option<String> {
    let energy = energy.get(number::measured(mu))?;
    NoSlope::told(label, energy, 0..energy.len())
}

impl fmt::Display for NoSlope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let NoSlope { energy, times, end } = self;
        write!(f, "no derivative at {energy} eV, {end}measured ")?;
        match times {
            2 => f.write_str("twice"),
            _ => write!(f, "{times} times"),
        }
    }
}

/// Run `change` on `group`, which is left as it was when that fails.
fn change_whole<T, E>(
    group: &mut XasGroup,
    change: impl FnOnce(&mut XasGroup) -> Result<T, E>,
) -> Result<T, E> {
    let mut changed = group.clone();
    let done = change(&mut changed)?;
    *group = changed;
    Ok(done)
}

/// Fails for a group of χ(k) alone: that χ(k) is its data, which
/// [`XasGroup::clear_derived`] drops.
pub(crate) fn needs_mu(group: &XasGroup) -> Result<(), ReduceError> {
    if group.mu.is_empty() {
        return Err(ReduceError::NoMu);
    }
    Ok(())
}

/// Give a μ(E) group Athena's data type `data_type`, normalized already or
/// not, and compute again what it had for its new type, with its settings
/// (else `fallback`'s), as Athena does on changing a group's data type. On
/// failure, as of a group without μ(E), `group` is left as it was.
pub fn change_data_type(
    group: &mut XasGroup,
    data_type: DataType,
    normalized: bool,
    fallback: &ReduceParams,
) -> Result<(), ReduceError> {
    needs_mu(group)?;
    let had = Stages::of(group);
    let params = group.settings(fallback).into_owned();
    change_whole(group, |group| {
        group.data_type = data_type;
        group.normalized = normalized;
        group.clear_derived();
        match had {
            Stages::Background | Stages::Normalize => Stages::Background.run(group, &params),
            Stages::Raw => Stages::Raw.run(group, &params),
            Stages::Transform => Ok(()),
        }
    })
}

fn with_e0(mut params: ReduceParams, e0: Option<f64>) -> ReduceParams {
    if let Some(e0) = e0 {
        params.pre.e0 = Some(e0);
    }
    params
}

/// larch's `interp(x, y, xnew, kind='linear', fill_value=fill)` for an
/// ascending `x`: beyond the ends along the line through the two end points
/// when `xnew` ascends too, and otherwise `fill`. Beyond two end points at one
/// energy it is their mean, as larch's fit of a line gives.
pub(crate) fn interp_extrapolated(x: &[f64], y: &[f64], xnew: &[f64], fill: f64) -> Vec<f64> {
    let outside = if xnew.windows(2).all(|w| w[1] >= w[0]) {
        Outside::Line
    } else {
        Outside::Fill(fill)
    };
    xnew.iter().map(|&v| interp(v, x, y, outside)).collect()
}

#[cfg(test)]
mod tests {
    use super::merge::MergeSpace;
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
        let mu = like.mu.iter().map(|m| m * m).collect();
        let how = How::CorrectedMu;
        let mut made = XasGroup::made(&like, &[], how, "made", like.energy.clone(), mu);
        compute_like(&mut made, &like, how, &params()).unwrap();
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
        let of = |how| {
            let mut made = cu();
            compute_like(&mut made, &like, how, &params()).unwrap();
            let bk = &made.reduced_with.as_ref().unwrap().autobk;
            (made.edge_step.unwrap(), bk.k_std.is_some())
        };
        let mut fitted = cu();
        Stages::Background.run(&mut fitted, &params()).unwrap();
        let own = fitted.edge_step.unwrap();
        assert!((own - 7.0).abs() > 1.0);
        assert_eq!(of(How::Merge(MergeSpace::Mu)), (7.0, true));
        let (step, standard) = of(How::Merge(MergeSpace::Norm));
        assert!((step - own).abs() < 1e-3 * own && standard, "{step} {own}");
        let (step, standard) = of(How::CorrectedMu);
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
