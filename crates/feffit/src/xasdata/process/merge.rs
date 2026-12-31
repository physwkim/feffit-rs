//! Athena's merge (Demeter `Data/Process.pm` `merge`, `mergeE`, `mergek` and
//! the `process/larch/merge*` templates): scans averaged on the first one's
//! grid, with the spread of the scans about the mean.
//!
//! The range every scan covers is taken on the scans' own, shifted energies.
//! Demeter takes it on their unshifted energies and trims the shifted grid
//! to it; with no shift the two are the same.

use super::align::{AlignWith, LEAST_POINTS};
use super::e0::{left_behind, shift_note};
use super::{How, ProcessError, interp_extrapolated};
use crate::number;
use crate::xasdata::athena::foil_group;
use crate::xasdata::batch::ReduceParams;
use crate::xasdata::reduce::normalize;
use crate::xasdata::{Reference, XasGroup};
use crate::xasproc::mathutils::index_of;

/// The spectrum a merge averages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MergeSpace {
    /// μ(E).
    Mu,
    /// Normalized μ(E). The merge is a μ(E), as in Athena, to be normalized
    /// again.
    Norm,
    /// χ(k).
    Chi,
}

/// How the scans are weighted in the mean.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeWeight {
    /// By each scan's [importance](XasGroup::importance), Athena's default.
    Importance,
    /// By each scan's edge step.
    EdgeStep,
}

impl MergeWeight {
    fn of(self, g: &XasGroup) -> Result<f64, ProcessError> {
        let (what, w) = match self {
            MergeWeight::Importance => ("importance", g.importance()),
            MergeWeight::EdgeStep => (
                "edge step",
                g.edge_step.ok_or_else(|| missing(g, "edge step"))?,
            ),
        };
        if w.is_finite() && w >= 0.0 {
            Ok(w)
        } else {
            Err(ProcessError::Invalid(format!(
                "'{}' has an {what} of {w}; a merge weighs a scan by a number of 0 or more",
                g.label
            )))
        }
    }
}

/// Athena's `merge,short_data_margin`: a scan more points shorter than the
/// first is left out of the merge (`merge,exclude_short_data`).
pub const SHORT_DATA_MARGIN: usize = 10;

/// What [`merge_groups`] made.
#[derive(Clone, Debug)]
pub struct Merge {
    /// The merged spectrum, with the spread of the scans in `stddev`.
    pub group: XasGroup,
    /// The indices of the scans merged, the first one first.
    pub used: Vec<usize>,
    /// The indices of the scans left out for being too short.
    pub excluded: Vec<usize>,
    /// The energies or k of the points left out, of the first scan's in the
    /// range every scan covers: a scan merged has no number there.
    pub points_left_out: Vec<f64>,
    /// The indices of the scans merged without a number at some of them.
    pub scans_with_gaps: Vec<usize>,
    /// The indices of the scans merged whose foil is not in the merge's: one
    /// with too few finite values to align by, no edge to normalize it by or no
    /// weight, or each when the first scan has none or the merge has no foil.
    /// A merge of χ(k) has no foil, and names none here.
    pub foils_left_out: Vec<usize>,
    /// Why foils that could each be merged gave no foil.
    pub no_foil: Option<ProcessError>,
    /// The scans whose E0 the merge took, set outside their data or from before
    /// their energy shift, each with what is wrong: the first, whose E0 a merge
    /// of μ(E) is [computed](super::compute_like) at, and each whose
    /// normalization, edge step or χ(k) it averages. The group, once computed,
    /// [tells some of them itself](XasGroup::tells_e0_of).
    pub e0_notes: Vec<(usize, String)>,
    /// The scans whose foil the merge normalized at another E0 than the one set
    /// for it, or at one from before the energy shift, each with what is wrong.
    pub foil_notes: Vec<(usize, String)>,
}

impl MergeSpace {
    /// The spectrum of `g` a merge averages: one with a finite value in it.
    fn read(self, g: &XasGroup) -> Option<(&[f64], &[f64])> {
        let pair = match self {
            MergeSpace::Mu => Some((&g.energy[..], &g.mu[..])),
            MergeSpace::Norm => g.norm.as_deref().map(|n| (&g.energy[..], n)),
            MergeSpace::Chi => g.k.as_deref().zip(g.chi.as_deref()),
        };
        pair.filter(|(x, y)| x.len() == y.len() && y.iter().any(|v| v.is_finite()))
    }

    fn what(self) -> &'static str {
        match self {
            MergeSpace::Mu => "μ(E)",
            MergeSpace::Norm => "normalized μ(E)",
            MergeSpace::Chi => "χ(k)",
        }
    }
}

/// Merge `groups` in `space`: the first group's grid, trimmed to the range
/// every merged scan covers, carries the weighted mean of the scans and their
/// spread, √(Σwᵢ(yᵢ − ȳ)² · n/(n − 1)) for weights summing to one. The merge has
/// no point where a scan is NaN or infinite: a mean of the others would step
/// there. A scan of nothing else, or with no number for an energy or k, is
/// refused. The scans' foils are merged on the same points when the first has
/// one, the [`reference`](XasGroup::reference) of the merge, a NaN where a foil
/// alone has no number.
pub fn merge_groups(
    groups: &[&XasGroup],
    space: MergeSpace,
    weight: MergeWeight,
) -> Result<Merge, ProcessError> {
    if groups.len() < 2 {
        return Err(ProcessError::TooFewGroups {
            need: 2,
            got: groups.len(),
        });
    }
    let scans = groups
        .iter()
        .map(|g| space.read(g).ok_or_else(|| missing(g, space.what())))
        .collect::<Result<Vec<_>, _>>()?;

    let first = scans[0].0.len();
    let (used, excluded): (Vec<usize>, Vec<usize>) = (0..groups.len())
        .partition(|&i| first.saturating_sub(scans[i].0.len()) <= SHORT_DATA_MARGIN);
    if used.len() < 2 {
        let short: Vec<String> = excluded
            .iter()
            .map(|&i| format!("'{}'", groups[i].label))
            .collect();
        return Err(ProcessError::Invalid(format!(
            "nothing is left to merge '{}' with: {} left out as too short, more than \
             {SHORT_DATA_MARGIN} points shorter than it; a shorter scan as the standard keeps the \
             longer ones",
            groups[0].label,
            short.join(", ")
        )));
    }
    let along = if space == MergeSpace::Chi {
        "k"
    } else {
        "energy"
    };
    for &i in &used {
        number::whole(along, scans[i].0).map_err(|e| ProcessError::Reduce {
            label: groups[i].label.clone(),
            error: e.into(),
        })?;
    }
    let weights = used
        .iter()
        .map(|&i| weight.of(groups[i]))
        .collect::<Result<Vec<f64>, _>>()?;
    let shares = shares(&weights)?;

    let lo = used
        .iter()
        .map(|&i| scans[i].0[0])
        .fold(f64::NEG_INFINITY, f64::max);
    let hi = used
        .iter()
        .map(|&i| scans[i].0[scans[i].0.len() - 1])
        .fold(f64::INFINITY, f64::min);
    let x0 = scans[0].0;
    let covered = &x0[index_of(x0, lo)..index_of(x0, hi).max(index_of(x0, lo))];
    if covered.len() < 2 {
        return Err(ProcessError::NoOverlap { what: space.what() });
    }

    let merged: Vec<_> = used.iter().map(|&i| scans[i]).collect();
    let mut on_grid = on(covered, &merged);
    let measured: Vec<bool> = (0..covered.len())
        .map(|p| on_grid.iter().all(|y| y[p].is_finite()))
        .collect();
    let scans_with_gaps = (used.iter().zip(&on_grid))
        .filter(|(_, y)| y.iter().any(|v| !v.is_finite()))
        .map(|(&i, _)| i)
        .collect();
    let at = |v: &[f64], kept: bool| -> Vec<f64> {
        let points = v.iter().zip(&measured).filter(|(_, m)| **m == kept);
        points.map(|(v, _)| *v).collect()
    };
    let (grid, points_left_out) = (at(covered, true), at(covered, false));
    if grid.len() < 2 {
        return Err(ProcessError::TooFewPoints {
            what: "the part of the range where every scan has a number",
            need: 2,
        });
    }
    for y in &mut on_grid {
        *y = at(y, true);
    }
    let mean = mean(&on_grid, &shares);
    let mut spread = vec![0.0; grid.len()];
    for (w, y) in shares.iter().zip(&on_grid) {
        for ((s, v), m) in spread.iter_mut().zip(y).zip(&mean) {
            *s += w * (v - m).powi(2);
        }
    }
    let n = used.len() as f64;
    let stddev = spread.iter().map(|s| (s * n / (n - 1.0)).sqrt()).collect();

    let label = format!("data merged as {}", space.what());
    let merged: Vec<_> = used.iter().map(|&i| groups[i]).collect();
    let how = How::Merge(space);
    let (foil, no_foil) = match merge_foils(&merged, space, weight, &grid) {
        Ok(foil) => (foil, None),
        Err(why) => (None, Some(why)),
    };
    let (foil, in_foil) = foil.unzip();
    let mut group = XasGroup::made(merged[0], &merged[1..], how, label, grid, mean);
    group.stddev = Some(stddev);
    group.reference = foil;
    let in_foil = in_foil.unwrap_or_default();
    if let Some(first) = in_foil.first() {
        let left = left_behind(merged[first.scan], AlignWith::Reference);
        group.e0_before_shift.extend(left);
    }
    let has_foil = |n: &usize| space != MergeSpace::Chi && merged[*n].reference.is_some();
    let foils_left_out = (0..merged.len())
        .filter(|n| has_foil(n) && !in_foil.iter().any(|f| f.scan == *n))
        .map(|n| used[n])
        .collect();
    let first_alone = space == MergeSpace::Mu && weight == MergeWeight::Importance;
    let at_their_e0 = if first_alone { 1 } else { merged.len() };
    let e0_notes = (merged.iter().zip(&used).take(at_their_e0))
        .filter_map(|(g, &i)| Some((i, g.e0_note()?)))
        .collect();
    let foil_notes = in_foil
        .into_iter()
        .filter_map(|f| Some((used[f.scan], f.note?)))
        .collect();
    Ok(Merge {
        group,
        used,
        excluded,
        points_left_out,
        scans_with_gaps,
        foils_left_out,
        no_foil,
        e0_notes,
        foil_notes,
    })
}

fn missing(g: &XasGroup, what: &'static str) -> ProcessError {
    ProcessError::Missing {
        label: g.label.clone(),
        what,
    }
}

/// `weights` as shares of their sum.
fn shares(weights: &[f64]) -> Result<Vec<f64>, ProcessError> {
    let total: f64 = weights.iter().sum();
    if !total.is_finite() || total <= 0.0 {
        return Err(ProcessError::Invalid(format!(
            "the scans' weights sum to {total}; a merge needs a finite sum above 0"
        )));
    }
    Ok(weights.iter().map(|w| w / total).collect())
}

fn on(grid: &[f64], scans: &[(&[f64], &[f64])]) -> Vec<Vec<f64>> {
    scans
        .iter()
        .map(|(x, y)| interp_extrapolated(x, y, grid, 0.0))
        .collect()
}

fn mean(on_grid: &[Vec<f64>], shares: &[f64]) -> Vec<f64> {
    let mut mean = vec![0.0; on_grid.first().map_or(0, Vec::len)];
    for (w, y) in shares.iter().zip(on_grid) {
        for (m, v) in mean.iter_mut().zip(y) {
            *m += w * v;
        }
    }
    mean
}

/// A foil in a merge's: the position of its scan among those merged, and what
/// is wrong with the E0 set for it, where the merge normalized it.
struct FoilMerged {
    scan: usize,
    note: Option<String>,
}

/// The foils of the scans merged, merged the same way on their grid, as
/// Athena merges the references of the groups it merges (`UI/Athena.pm`
/// `merge`): when the first scan has one, the foils of those that do, weighed
/// by their own importance or edge step. One with too few finite values there to
/// align by, or no edge to normalize or weigh it by, is left out, and a merge of
/// χ(k) has none: Athena's is the foils' χ(k), which has no μ(E) to align by.
/// With it, the foils it holds; fails where they have too few finite values in
/// common.
fn merge_foils(
    scans: &[&XasGroup],
    space: MergeSpace,
    weight: MergeWeight,
    grid: &[f64],
) -> Result<Option<(Reference, Vec<FoilMerged>)>, ProcessError> {
    if space == MergeSpace::Chi || scans[0].reference.is_none() {
        return Ok(None);
    }
    let too_few = |mu: &[f64]| mu.iter().filter(|v| v.is_finite()).count() < LEAST_POINTS;
    let defaults = ReduceParams::default();
    let foils: Vec<_> = scans
        .iter()
        .enumerate()
        .filter_map(|(n, g)| {
            let foil = g.reference.as_ref()?;
            let mut own = foil_group(g, foil, g.label.clone());
            if space == MergeSpace::Norm || weight == MergeWeight::EdgeStep {
                let mut at = own.settings(&g.settings(&defaults)).into_owned();
                at.pre.e0 = foil.e0;
                normalize(&mut own, &at.pre).ok()?;
                // One normalized already is the same at any E0.
                own.reduced_with = (!own.normalized).then_some(at);
            }
            let w = weight.of(&own).ok()?;
            let on_grid = on(grid, &[space.read(&own)?]).remove(0);
            (!too_few(&on_grid)).then_some(((n, foil, own), (w, on_grid)))
        })
        .collect();
    let (foils, (weights, on_grid)): (Vec<_>, (Vec<f64>, Vec<_>)) = foils.into_iter().unzip();
    let (Some((_, first, _)), Ok(shares)) = (foils.first(), shares(&weights)) else {
        return Ok(None);
    };
    let mut foil = Reference::clone(first);
    foil.mu = mean(&on_grid, &shares);
    if too_few(&foil.mu) {
        return Err(ProcessError::TooFewPoints {
            what: "the part of the range where every reference foil has a number",
            need: LEAST_POINTS,
        });
    }
    if let (MergeSpace::Norm, Some(record)) = (space, &mut foil.athena) {
        record.free_step();
    }
    let held = foils.iter().map(|(n, _, own)| FoilMerged {
        scan: *n,
        note: own.e0_outside().or_else(|| {
            own.reduced_with.as_ref()?;
            shift_note(scans[*n], AlignWith::Reference)
        }),
    });
    Ok(Some((foil, held.collect())))
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use super::*;

    fn scan(label: &str, x: &[f64], y: &[f64]) -> XasGroup {
        XasGroup::from_mu(label, x.to_vec(), y.to_vec())
    }

    #[test]
    fn a_scan_too_short_is_left_out_and_one_scan_is_no_merge() {
        let x: Vec<f64> = (0..40).map(f64::from).collect();
        let y = vec![1.0; 40];
        let a = scan("a", &x, &y);
        let b = scan("b", &x[..30], &y[..30]);
        let c = scan("c", &x[..29], &y[..29]);
        let m = merge_groups(&[&a, &b, &c], MergeSpace::Mu, MergeWeight::Importance).unwrap();
        assert_eq!((m.used, m.excluded), (vec![0, 1], vec![2]));
        assert_eq!(m.group.energy, x[..29].to_vec());
        assert_eq!(m.group.stddev, Some(vec![0.0; 29]));
        let d = scan("d", &x[..20], &y[..20]);
        let refused = merge_groups(&[&a, &c, &d], MergeSpace::Mu, MergeWeight::Importance);
        assert_eq!(
            refused.unwrap_err().to_string(),
            "nothing is left to merge 'a' with: 'c', 'd' left out as too short, more than 10 \
             points shorter than it; a shorter scan as the standard keeps the longer ones"
        );
    }

    #[test]
    fn it_tells_the_points_left_out_and_whose_they_are() {
        let x: Vec<f64> = (0..40).map(f64::from).collect();
        let dead = |label: &str, points: &[usize]| {
            let mut y = vec![1.0; 40];
            points.iter().for_each(|&i| y[i] = f64::NAN);
            scan(label, &x, &y)
        };
        let (a, b, c) = (dead("a", &[]), dead("b", &[7, 8]), dead("c", &[8, 30]));
        let merge = |of: &[&XasGroup]| merge_groups(of, MergeSpace::Mu, MergeWeight::Importance);
        let m = merge(&[&a, &b, &c]).unwrap();
        assert_eq!(m.points_left_out, [7.0, 8.0, 30.0]);
        assert_eq!(m.scans_with_gaps, [1, 2]);
        assert_eq!(
            (m.group.energy.len(), m.group.stddev.unwrap().len()),
            (36, 36)
        );

        let all_but_two: Vec<usize> = (0..38).collect();
        let refused = merge(&[&a, &dead("d", &all_but_two)]).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "the part of the range where every scan has a number holds fewer than 2 points"
        );
    }

    #[test]
    fn it_tells_why_foils_gave_none() {
        let x: Vec<f64> = (0..40).map(f64::from).collect();
        let foil = |points: Range<usize>| {
            let mut g = scan("a", &x, &[1.0; 40]);
            let mu = (0..40).map(|i| if points.contains(&i) { 1.0 } else { f64::NAN });
            g.reference = Some(Reference {
                mu: mu.collect(),
                e0: None,
                athena: None,
            });
            g
        };
        let why = |a: &XasGroup, b: &XasGroup| {
            let m = merge_groups(&[a, b], MergeSpace::Mu, MergeWeight::Importance).unwrap();
            m.no_foil.map(|why| why.to_string())
        };
        let few = "the part of the range where every reference foil has a number holds fewer than \
                   16 points";
        assert_eq!(why(&foil(0..20), &foil(20..40)).as_deref(), Some(few));
        assert_eq!(why(&foil(0..27), &foil(12..40)).as_deref(), Some(few));
        assert_eq!(why(&foil(0..28), &foil(12..40)), None);
        assert_eq!(why(&foil(0..40), &foil(0..3)), None, "the other one's");
        assert_eq!(why(&foil(0..3), &foil(0..3)), None, "each is left out");
    }

    /// Each scan weighs its Athena importance, 1 when it has none; weights
    /// summing to 0 make no merge.
    #[test]
    fn a_scan_weighs_its_importance() {
        let x = [1.0, 2.0, 3.0];
        let weighed = |label: &str, y: f64, importance: f64| {
            let mut g = scan(label, &x, &[y; 3]);
            g.importance = Some(importance);
            g
        };
        let (a, b) = (scan("a", &x, &[0.0; 3]), weighed("b", 1.0, 3.0));
        let m = merge_groups(&[&a, &b], MergeSpace::Mu, MergeWeight::Importance).unwrap();
        assert!(
            !m.group.mu.is_empty() && m.group.mu.iter().all(|&v| v == 0.75),
            "{:?}",
            m.group.mu
        );
        assert_eq!(m.group.importance, None);
        let m = merge_groups(&[&b, &a], MergeSpace::Mu, MergeWeight::Importance).unwrap();
        assert_eq!(m.group.importance, Some(3.0), "the first scan's");
        let (c, d) = (weighed("c", 0.0, 0.0), weighed("d", 1.0, 0.0));
        assert!(matches!(
            merge_groups(&[&c, &d], MergeSpace::Mu, MergeWeight::Importance),
            Err(ProcessError::Invalid(_))
        ));
    }

    #[test]
    fn it_names_what_a_scan_lacks() {
        let x = [1.0, 2.0, 3.0];
        let a = scan("a", &x, &x);
        let b = scan("b", &x, &x);
        let err = |space, weight| {
            merge_groups(&[&a, &b], space, weight)
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            err(MergeSpace::Norm, MergeWeight::Importance),
            "'a' has no normalized μ(E)"
        );
        assert_eq!(
            err(MergeSpace::Chi, MergeWeight::Importance),
            "'a' has no χ(k)"
        );
        assert_eq!(
            err(MergeSpace::Mu, MergeWeight::EdgeStep),
            "'a' has no edge step"
        );
    }
}
