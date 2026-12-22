//! Athena's merge (Demeter `Data/Process.pm` `merge`, `mergeE`, `mergek` and
//! the `process/larch/merge*` templates): scans averaged on the first one's
//! grid, with the spread of the scans about the mean.
//!
//! The range every scan covers is taken on the scans' own, shifted energies.
//! Demeter takes it on their unshifted energies and trims the shifted grid
//! to it; with no shift the two are the same.

use super::{ProcessError, interp_extrapolated};
use crate::xasdata::XasGroup;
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
}

impl MergeSpace {
    fn read(self, g: &XasGroup) -> Option<(&[f64], &[f64])> {
        let pair = match self {
            MergeSpace::Mu => Some((&g.energy[..], &g.mu[..])),
            MergeSpace::Norm => g.norm.as_deref().map(|n| (&g.energy[..], n)),
            MergeSpace::Chi => g.k.as_deref().zip(g.chi.as_deref()),
        };
        pair.filter(|(x, y)| !x.is_empty() && x.len() == y.len())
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
/// spread, √(Σwᵢ(yᵢ − ȳ)² · n/(n − 1)) for weights summing to one.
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
    let missing = |g: &XasGroup, what| ProcessError::Missing {
        label: g.label.clone(),
        what,
    };
    let scans = groups
        .iter()
        .map(|g| space.read(g).ok_or_else(|| missing(g, space.what())))
        .collect::<Result<Vec<_>, _>>()?;

    let first = scans[0].0.len();
    let (used, excluded): (Vec<usize>, Vec<usize>) = (0..groups.len())
        .partition(|&i| first.saturating_sub(scans[i].0.len()) <= SHORT_DATA_MARGIN);
    if used.len() < 2 {
        return Err(ProcessError::TooFewGroups {
            need: 2,
            got: used.len(),
        });
    }
    let weights = used
        .iter()
        .map(|&i| match weight {
            MergeWeight::Importance => Ok(groups[i].importance()),
            MergeWeight::EdgeStep => groups[i]
                .edge_step
                .ok_or_else(|| missing(groups[i], "edge step")),
        })
        .collect::<Result<Vec<f64>, _>>()?;
    let total: f64 = weights.iter().sum();
    if !total.is_finite() || total <= 0.0 {
        return Err(ProcessError::Invalid(format!(
            "the scans' weights sum to {total}; a merge needs a finite sum above 0"
        )));
    }

    let lo = used
        .iter()
        .map(|&i| scans[i].0[0])
        .fold(f64::NEG_INFINITY, f64::max);
    let hi = used
        .iter()
        .map(|&i| scans[i].0[scans[i].0.len() - 1])
        .fold(f64::INFINITY, f64::min);
    let x0 = scans[0].0;
    let grid = &x0[index_of(x0, lo)..index_of(x0, hi).max(index_of(x0, lo))];
    if grid.len() < 2 {
        return Err(ProcessError::NoOverlap { what: space.what() });
    }

    let on_grid: Vec<Vec<f64>> = used
        .iter()
        .map(|&i| interp_extrapolated(scans[i].0, scans[i].1, grid, 0.0))
        .collect();
    let mut mean = vec![0.0; grid.len()];
    for (w, y) in weights.iter().zip(&on_grid) {
        for (m, v) in mean.iter_mut().zip(y) {
            *m += w / total * v;
        }
    }
    let mut spread = vec![0.0; grid.len()];
    for (w, y) in weights.iter().zip(&on_grid) {
        for ((s, v), m) in spread.iter_mut().zip(y).zip(&mean) {
            *s += w / total * (v - m).powi(2);
        }
    }
    let n = used.len() as f64;
    let stddev = spread.iter().map(|s| (s * n / (n - 1.0)).sqrt()).collect();

    let label = format!("data merged as {}", space.what());
    let mut group = match space {
        MergeSpace::Mu | MergeSpace::Norm => XasGroup::from_mu(label, grid.to_vec(), mean),
        MergeSpace::Chi => XasGroup::from_chi(label, grid.to_vec(), mean),
    };
    group.stddev = Some(stddev);
    group.merged = Some(space);
    // Athena's merge is a clone of its first scan.
    group.importance = groups[0].importance;
    group.absorber = groups[0].absorber.clone();
    Ok(Merge {
        group,
        used,
        excluded,
    })
}

#[cfg(test)]
mod tests {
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
        assert_eq!(
            merge_groups(&[&a, &c], MergeSpace::Mu, MergeWeight::Importance).unwrap_err(),
            ProcessError::TooFewGroups { need: 2, got: 1 }
        );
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
