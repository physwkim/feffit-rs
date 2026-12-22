//! Athena's white-line position (Demeter `Data/Mu.pm` `find_white_line`,
//! `process/larch/find_wl.tmpl`): the first maximum of μ(E) above E0, then
//! the maximum of the flattened μ(E) on a fine grid about it.
//!
//! Demeter reports `emin + grid·(index − 1)`, an index its template took
//! 1-based from Ifeffit; under larch that is one grid step low. This gives
//! the grid point of the maximum itself.
//!
//! The maximum is looked for above E0 on the group's own, shifted energies.
//! Demeter looks for it above E0 on the unshifted energies; with no shift
//! the two are the same.

use super::ProcessError;
use crate::xasdata::XasGroup;
use crate::xasproc::mathutils::{MAX_GRID, grid_len, interp_linear};
use crate::xasproc::{ReduceError, Region};

/// Demeter's `whiteline.margin` (points) and `whiteline.grid` (eV).
const MARGIN: usize = 6;
const GRID: f64 = 0.02;

/// The white-line energy of `mu` on `energy`, refined on `flat` (its
/// flattened normalization): `None` when μ(E) does not turn down above `e0`
/// at least 6 points (Demeter's margin) inside the data. Points too far apart
/// for the grid are refused.
pub fn white_line(
    energy: &[f64],
    mu: &[f64],
    flat: &[f64],
    e0: f64,
) -> Result<Option<f64>, ReduceError> {
    let Some((en, ex)) = about_the_peak(energy, mu, e0) else {
        return Ok(None);
    };
    let n = grid_len(
        1.0 + ((ex - en) / GRID).trunc(),
        Region::WhiteLine,
        MAX_GRID,
    )?
    .max(1);
    let step = if n > 1 {
        (ex - en) / (n - 1) as f64
    } else {
        0.0
    };
    let grid: Vec<f64> = (0..n).map(|i| en + step * i as f64).collect();
    let on_grid = interp_linear(&grid, energy, flat);
    let top = on_grid.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    Ok(on_grid.iter().position(|&v| v == top).map(|at| grid[at]))
}

/// The energies [`MARGIN`] points either side of the first maximum of `mu`
/// above `e0`.
fn about_the_peak(energy: &[f64], mu: &[f64], e0: f64) -> Option<(f64, f64)> {
    let first = energy.iter().position(|&e| e > e0)?;
    let peak = (first + 1..mu.len()).find(|&j| mu[j] < mu[j - 1])? - 1;
    let below = energy.get(peak.checked_sub(MARGIN)?)?;
    Some((*below, *energy.get(peak + MARGIN)?))
}

/// [`white_line`] of a normalized group of μ(E).
pub fn white_line_of(g: &XasGroup) -> Result<f64, ProcessError> {
    let missing = |what| ProcessError::Missing {
        label: g.label.clone(),
        what,
    };
    let flat = g.flat.as_deref().ok_or_else(|| missing("normalization"))?;
    let e0 = g.e0.ok_or_else(|| missing("E0"))?;
    if g.mu.len() != g.energy.len() || flat.len() != g.energy.len() {
        return Err(missing("μ(E)"));
    }
    white_line(&g.energy, &g.mu, flat, e0)
        .map_err(|error| ProcessError::Reduce {
            label: g.label.clone(),
            error,
        })?
        .ok_or_else(|| missing("white line above E0"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A peak on a step, its maximum between grid points of the data.
    fn peaked(energy: &[f64]) -> Vec<f64> {
        energy
            .iter()
            .map(|e| {
                0.5 + ((e - 8980.0) / 2.0).atan() / std::f64::consts::PI
                    + 0.4 * (-((e - 8991.37) / 3.0).powi(2)).exp()
            })
            .collect()
    }

    /// On the linear interpolation the fine grid samples, the maximum is the
    /// highest point of the flattened μ(E) about μ(E)'s first turn.
    #[test]
    fn the_white_line_is_the_highest_point_of_the_flattened_spectrum() {
        let energy: Vec<f64> = (0..200).map(|i| 8950.0 + 0.5 * i as f64).collect();
        let mu = peaked(&energy);
        let flat: Vec<f64> = mu
            .iter()
            .zip(&energy)
            .map(|(m, e)| m - 0.03 * (e - 8980.0).max(0.0))
            .collect();
        let wl = white_line(&energy, &mu, &flat, 8980.0).unwrap().unwrap();
        let top = (0..energy.len())
            .max_by(|&a, &b| flat[a].total_cmp(&flat[b]))
            .unwrap();
        assert!((wl - energy[top]).abs() < GRID, "{wl} {}", energy[top]);
    }

    #[test]
    fn a_spectrum_rising_to_its_end_has_none() {
        let energy: Vec<f64> = (0..50).map(|i| 8950.0 + i as f64).collect();
        let mu: Vec<f64> = energy.iter().map(|e| e - 8950.0).collect();
        assert_eq!(white_line(&energy, &mu, &mu, 8960.0), Ok(None));
    }
}
