//! Spectrum-editing orchestration: apply a deglitch/trim keep-mask or a
//! smoothing pass to a whole [`XasGroup`], filtering every co-indexed array and
//! clearing the now-stale derived reduction stages.
//!
//! The mask math lives in [`crate::xasproc::clean`] (parity with larch's interactive
//! deglitch); this layer maps it onto the group's parallel columns — `energy`,
//! `mu` and every column kept beside them — so a single edit
//! keeps every raw array the same length and resets derived results
//! ([`XasGroup::clear_derived`]).

use std::fmt;

use crate::digits::given;
use crate::number::{self, BadNumber};
use crate::xasproc::ReduceError;
use crate::xasproc::clean::{
    deglitch_point_mask, deglitch_range_mask, drop_indices_mask, glitch_indices, removed_count,
    select, trim_mask,
};
use crate::xasproc::mathutils::{finite_span, smooth};

use crate::xasdata::group::XasGroup;

pub use crate::xasproc::clean::RangeSide;
pub use crate::xasproc::mathutils::SmoothForm;

/// Why an edit that takes points away refused a group, which it then left as
/// it was.
#[derive(Debug, Clone, PartialEq)]
pub enum EditError {
    /// A parameter is a number the edit cannot compute with, or μ is not as
    /// long as the energies.
    BadNumber(BadNumber),
    /// The edit `asked` for would take every point of a spectrum measured from
    /// `from` to `to`.
    NoneLeft { asked: String, from: f64, to: f64 },
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditError::BadNumber(e) => write!(f, "{e}"),
            EditError::NoneLeft { asked, from, to } => write!(
                f,
                "{asked} would leave no point of the spectrum, measured from {} to {} eV",
                energy(*from),
                energy(*to)
            ),
        }
    }
}

impl std::error::Error for EditError {}

impl From<BadNumber> for EditError {
    fn from(e: BadNumber) -> Self {
        EditError::BadNumber(e)
    }
}

fn energy(e: f64) -> String {
    given(e, format!("{e:.2}"))
}

/// Filter every co-indexed array of `group` by `mask` (keeping the `true`
/// entries), then clear the derived reduction stages. Returns the number of
/// points removed; a no-op (`mask` keeps everything) leaves `group` untouched,
/// and so does a mask that keeps nothing, which is refused as what was `asked`.
/// The group tells the rest as what was `done`, of the points it took.
fn apply_keep_mask(
    group: &mut XasGroup,
    mask: &[bool],
    asked: impl FnOnce() -> String,
    done: impl FnOnce(&[f64]) -> String,
) -> Result<usize, EditError> {
    let removed = removed_count(mask);
    if removed == 0 {
        return Ok(0);
    }
    if removed == mask.len() {
        let (from, to) = finite_span(group.energy.iter().copied()).unwrap_or((f64::NAN, f64::NAN));
        return Err(EditError::NoneLeft {
            asked: asked(),
            from,
            to,
        });
    }
    let gone: Vec<bool> = mask.iter().map(|keep| !keep).collect();
    let done = done(&select(&gone, &group.energy));
    group.energy = select(mask, &group.energy);
    group.mu = select(mask, &group.mu);
    group.edit_columns(Some(done), |y| {
        *y = select(mask, y);
        true
    });
    Ok(removed)
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn check(group: &XasGroup) -> Result<(), BadNumber> {
    number::paired(&group.energy, ("mu", &group.mu))
}

/// Remove the single point whose energy is nearest `e` (larch deglitch "Remove
/// point"). Returns the number of points removed (0 or 1).
pub fn deglitch_point(group: &mut XasGroup, e: f64) -> Result<usize, EditError> {
    check(group)?;
    let mask = deglitch_point_mask(&group.energy, e)?;
    apply_keep_mask(
        group,
        &mask,
        || format!("removing the point nearest {} eV (e)", energy(e)),
        |gone| format!("removed the point at {} eV", energy(gone[0])),
    )
}

/// Remove a range of points relative to `e1` (and `e2` for
/// [`RangeSide::Between`]), matching larch deglitch "Remove range". Returns the
/// number of points removed.
pub fn deglitch_range(
    group: &mut XasGroup,
    side: RangeSide,
    e1: f64,
    e2: f64,
) -> Result<usize, EditError> {
    check(group)?;
    let mask = deglitch_range_mask(&group.energy, side, e1, e2)?;
    let (e1, e2) = (energy(e1), energy(e2));
    apply_keep_mask(
        group,
        &mask,
        || match side {
            RangeSide::Above => format!("removing the points from {e1} eV (e1) up"),
            RangeSide::Below => format!("removing the points below {e1} eV (e1)"),
            RangeSide::Between => {
                format!("removing the points between {e1} and {e2} eV (e1 and e2)")
            }
        },
        |gone| {
            let points = count(gone.len(), "point");
            match side {
                RangeSide::Above => format!("removed {points} from {e1} eV up"),
                RangeSide::Below => format!("removed {points} below {e1} eV"),
                RangeSide::Between => format!("removed {points} between {e1} and {e2} eV"),
            }
        },
    )
}

/// The rolling-median window [`find_glitches`] / [`auto_deglitch`] detect with:
/// wide enough that a 1–3 point monochromator glitch cannot drag its own
/// baseline, narrow enough to track the edge.
const GLITCH_WINDOW: usize = 7;

/// Energies of automatic glitch candidates in `group` — points deviating from
/// their rolling median by more than `nsig` robust σ (see
/// [`crate::xasproc::clean::glitch_indices`]). A dry run for [`auto_deglitch`]:
/// callers preview these (plot markers, a count) before removing anything.
pub fn find_glitches(group: &XasGroup, nsig: f64) -> Result<Vec<f64>, BadNumber> {
    check(group)?;
    Ok(glitch_indices(&group.mu, nsig, GLITCH_WINDOW)?
        .into_iter()
        .map(|i| group.energy[i])
        .collect())
}

/// Remove every automatic glitch candidate (the points [`find_glitches`]
/// reports at the same `nsig`) from `group`. Returns the number of points
/// removed; 0 leaves the group untouched.
pub fn auto_deglitch(group: &mut XasGroup, nsig: f64) -> Result<usize, EditError> {
    check(group)?;
    let drop = glitch_indices(&group.mu, nsig, GLITCH_WINDOW)?;
    let mask = drop_indices_mask(&group.energy, &drop);
    apply_keep_mask(
        group,
        &mask,
        || format!("removing the glitches found at {nsig}σ (nsig)"),
        |gone| {
            let points = count(gone.len(), "glitch point");
            format!("removed {points} found at {nsig} sigma")
        },
    )
}

/// Trim the spectrum to the inclusive energy window `[lo, hi]` (XAFSView "Edit
/// XMU" trim), its bounds in either order. Returns the number of points
/// removed.
pub fn trim(group: &mut XasGroup, lo: f64, hi: f64) -> Result<usize, EditError> {
    check(group)?;
    let mask = trim_mask(&group.energy, lo, hi)?;
    let data = finite_span(group.energy.iter().copied());
    apply_keep_mask(
        group,
        &mask,
        || format!("trimming to {} to {} eV (lo to hi)", energy(lo), energy(hi)),
        |_| {
            // An open end is where the data end.
            let (from, to) = data.unwrap_or((lo, hi));
            let or = |end: f64, open| energy(if end.is_finite() { end } else { open });
            let (lo, hi) = (or(lo.min(hi), from), or(lo.max(hi), to));
            format!("trimmed to {lo} to {hi} eV")
        },
    )
}

/// Smooth `mu(E)` in place with larch's convolution smoother
/// ([`crate::xasproc::mathutils::smooth`]), then clear the derived stages so reduction
/// re-runs on the smoothed spectrum. `xstep` defaults to the minimum successive
/// energy step and `npad` to 5, matching `larch.math.smooth`. Fails, leaving
/// `group` untouched, when the grid has fewer than two points or is not
/// strictly increasing, on a `sigma` that [`smooth`] refuses, and on a NaN or
/// infinite value, which the convolution would spread over every point.
pub fn smooth_mu(group: &mut XasGroup, sigma: f64, form: SmoothForm) -> Result<(), ReduceError> {
    number::curve(("energy", &group.energy), ("mu", &group.mu))?;
    let min_step = group
        .energy
        .windows(2)
        .map(|w| w[1] - w[0])
        .reduce(f64::min)
        .unwrap_or(f64::NAN);
    if min_step.is_nan() || min_step < 1.0e-12 {
        return Err(ReduceError::NotIncreasing);
    }
    group.mu = smooth(&group.energy, &group.mu, sigma, min_step, 5, form)?;
    let form = match form {
        SmoothForm::Lorentzian => "Lorentzian",
        SmoothForm::Gaussian => "Gaussian",
    };
    let done = format!("smoothed with a {form} of sigma {} eV", energy(sigma));
    group.edit_columns(Some(done), |_| true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group() -> XasGroup {
        let energy: Vec<f64> = (0..10).map(|i| i as f64).collect();
        let mu: Vec<f64> = (0..10).map(|i| i as f64 * 0.1).collect();
        let mut g = XasGroup::from_mu("g", energy, mu);
        // co-indexed source columns and a stale derived field to verify wiping.
        g.i0 = Some((0..10).map(|i| 100.0 + i as f64).collect());
        g.it = Some((0..10).map(|i| 50.0 + i as f64).collect());
        g.reference = Some(crate::xasdata::Reference {
            mu: (0..10).map(|i| i as f64 * 0.2).collect(),
            e0: None,
            athena: None,
        });
        g.e0 = Some(5.0);
        g.norm = Some(vec![0.0; 10]);
        g
    }

    #[test]
    fn deglitch_point_filters_all_columns_and_clears_derived() {
        let mut g = group();
        let removed = deglitch_point(&mut g, 4.2).unwrap();
        assert_eq!(removed, 1);
        assert_eq!(g.energy.len(), 9);
        assert_eq!(g.mu.len(), 9);
        assert_eq!(g.i0.as_ref().unwrap().len(), 9);
        assert_eq!(g.it.as_ref().unwrap().len(), 9);
        assert!(!g.energy.contains(&4.0), "dropped energy must be gone");
        let foil = &g.reference.as_ref().expect("the foil is kept").mu;
        assert_eq!(foil.len(), 9);
        assert!(
            !foil.contains(&0.8),
            "the foil's point at 4 eV must be gone"
        );
        assert!(
            !g.i0.as_ref().unwrap().contains(&104.0),
            "the co-indexed i0 sample at index 4 must be dropped too"
        );
        assert_eq!(g.e0, None, "derived e0 must be cleared");
        assert_eq!(g.norm, None, "derived norm must be cleared");
    }

    #[test]
    fn trim_keeps_only_the_window() {
        let mut g = group();
        let removed = trim(&mut g, 3.0, 6.0).unwrap();
        assert_eq!(removed, 6); // indices 0,1,2,7,8,9 dropped
        assert_eq!(g.energy, vec![3.0, 4.0, 5.0, 6.0]);
        assert_eq!(g.i0.as_ref().unwrap(), &vec![103.0, 104.0, 105.0, 106.0]);
    }

    #[test]
    fn a_refusal_speaks_of_the_energies_there_are() {
        let refused = |ends: [f64; 2], middle: [f64; 2]| {
            let energy = [ends[0], middle[0], middle[1], ends[1]];
            let mut g = XasGroup::from_mu("g", energy.to_vec(), vec![0.5; 4]);
            trim(&mut g, 100.0, 200.0).unwrap_err().to_string()
        };
        let (nan, inf) = (f64::NAN, f64::INFINITY);
        for ends in [[-inf, inf], [-inf, nan], [-nan, nan]] {
            let why = refused(ends, [3.0, 4.0]);
            assert!(why.ends_with("measured from 3.00 to 4.00 eV"), "{why}");
            let why = refused(ends, [3.0, nan]);
            assert!(why.ends_with("measured from 3.00 to 3.00 eV"), "{why}");
        }
        let why = refused([nan; 2], [nan; 2]);
        assert!(why.ends_with("measured from NaN to NaN eV"), "{why}");
    }

    #[test]
    fn noop_mask_leaves_group_and_derived_untouched() {
        let mut g = group();
        let removed = trim(&mut g, -5.0, 100.0).unwrap(); // window covers everything
        assert_eq!(removed, 0);
        assert_eq!(g.energy.len(), 10);
        assert_eq!(g.e0, Some(5.0), "no-op must not wipe derived results");
        assert_eq!(g.norm, Some(vec![0.0; 10]));
    }

    #[test]
    fn smooth_preserves_length_and_clears_derived() {
        let mut g = group();
        smooth_mu(&mut g, 0.5, SmoothForm::Gaussian).unwrap();
        assert_eq!(g.mu.len(), 10, "smooth interpolates back onto energy");
        assert_eq!(g.e0, None);
        assert_eq!(g.norm, None);
    }

    #[test]
    fn smooth_bails_on_too_short_grid() {
        let mut g = XasGroup::from_mu("s", vec![1.0], vec![0.5]);
        assert_eq!(
            smooth_mu(&mut g, 1.0, SmoothForm::Lorentzian),
            Err(ReduceError::NotIncreasing)
        );
    }

    #[test]
    fn smooth_refuses_a_point_that_is_not_finite() {
        for bad in [f64::NAN, f64::INFINITY] {
            let mut g = group();
            g.mu[4] = bad;
            let before = g.mu.clone();
            let refused = smooth_mu(&mut g, 0.5, SmoothForm::Gaussian).unwrap_err();
            assert_eq!(
                refused.to_string(),
                "mu at energy 4 must be a finite number"
            );
            assert_eq!(g.mu[..4], before[..4]);
            assert_eq!(g.e0, Some(5.0), "a refused edit wipes nothing");
        }
    }

    // A smooth spectrum with pseudo-noise and a spike at index 20.
    fn spiked_group() -> XasGroup {
        let energy: Vec<f64> = (0..60).map(|i| 7000.0 + i as f64).collect();
        let mut mu: Vec<f64> = (0..60)
            .map(|i| (0.05 * i as f64).sin() * 0.5 + (1.7 * i as f64).sin() * 0.01)
            .collect();
        mu[20] += 5.0;
        let mut g = XasGroup::from_mu("g", energy, mu);
        g.i0 = Some((0..60).map(|i| 100.0 + i as f64).collect());
        g.e0 = Some(7010.0);
        g
    }

    #[test]
    fn find_glitches_reports_energies_without_mutating() {
        let g = spiked_group();
        assert_eq!(find_glitches(&g, 10.0).unwrap(), vec![7020.0]);
        assert_eq!(g.energy.len(), 60, "find must not mutate");
        assert_eq!(g.e0, Some(7010.0));
    }

    #[test]
    fn auto_deglitch_removes_candidates_and_clears_derived() {
        let mut g = spiked_group();
        assert_eq!(auto_deglitch(&mut g, 10.0).unwrap(), 1);
        assert_eq!(g.energy.len(), 59);
        assert!(!g.energy.contains(&7020.0));
        assert_eq!(g.i0.as_ref().unwrap().len(), 59);
        assert_eq!(g.e0, None, "derived e0 must be cleared");
        // The spike is gone: a second pass finds nothing.
        assert_eq!(auto_deglitch(&mut g, 10.0).unwrap(), 0);
    }

    #[test]
    fn auto_deglitch_clean_spectrum_is_noop() {
        let mut g = spiked_group();
        g.mu[20] -= 5.0; // un-spike
        assert_eq!(auto_deglitch(&mut g, 10.0).unwrap(), 0);
        assert_eq!(g.e0, Some(7010.0), "no-op must not wipe derived results");
    }
}
