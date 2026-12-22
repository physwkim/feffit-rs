//! Athena's rebinning of μ(E) onto a three-region energy grid, as Demeter
//! 0.9.26 does it (Data/Process.pm `rebin`, process/larch/rebin.tmpl): the
//! spectrum is smoothed by a 3-point box, then interpolated onto the grid.
//!
//! The grid and the energies are the group's own, shifted ones, so a shift
//! is kept in the rebinned energies. Demeter interpolates its unshifted
//! energies onto the shifted grid; with no shift the two are the same. The
//! grid keeps within the data's energies: Demeter's XANES region runs on past
//! data that ends below E0 + emax and its grid turns back there.

use serde::{Deserialize, Serialize};

use super::{ProcessError, interp_extrapolated};
use crate::xasdata::athena::Stages;
use crate::xasdata::batch::ReduceParams;
use crate::xasdata::{Reference, XasGroup};

/// Demeter's `$ETOK` (Demeter::Constants); larch's differs in the 7th digit.
const ETOK: f64 = 0.262468292;

/// A grid of more points than this over its regions, the ones below the
/// data's first energy too, is refused, as a step too small for the range.
const MAX_POINTS: usize = 1_000_000;

/// Athena's rebinning grid, its defaults Demeter's.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RebinGrid {
    /// Start of the XANES region, eV from E0.
    pub emin: f64,
    /// End of the XANES region, eV from E0.
    pub emax: f64,
    /// Pre-edge step, eV.
    pub pre: f64,
    /// XANES step, eV.
    pub xanes: f64,
    /// EXAFS step, Å⁻¹.
    pub exafs: f64,
}

impl Default for RebinGrid {
    fn default() -> Self {
        Self {
            emin: -30.0,
            emax: 50.0,
            pre: 10.0,
            xanes: 0.5,
            exafs: 0.05,
        }
    }
}

impl RebinGrid {
    /// What [`energies`](Self::energies) refuses of the grid alone, before
    /// any data: a step not a positive number, a bound not finite, equal
    /// bounds.
    pub fn check(&self) -> Result<(), ProcessError> {
        for (name, step) in [
            ("pre", self.pre),
            ("xanes", self.xanes),
            ("exafs", self.exafs),
        ] {
            if !(step.is_finite() && step > 0.0) {
                return Err(ProcessError::Invalid(format!(
                    "the {name} step must be a positive number, not {step}"
                )));
            }
        }
        if !(self.emin.is_finite() && self.emax.is_finite()) {
            return Err(ProcessError::NonFinite);
        }
        if self.emin == self.emax {
            return Err(ProcessError::Invalid(
                "The XANES region is of zero length (emin = emax)".to_owned(),
            ));
        }
        Ok(())
    }

    /// The grid from `first` to `last` about `e0`: `pre` steps up to
    /// e0 + emin, `xanes` steps up to e0 + emax, `exafs` steps in k above,
    /// and `last`; no point lies outside `first` … `last`. Reversed bounds
    /// are taken the right way round and equal ones refused, as Demeter's
    /// `rebin_is_sensible` does.
    pub fn energies(&self, first: f64, last: f64, e0: f64) -> Result<Vec<f64>, ProcessError> {
        self.check()?;
        if ![first, last, e0].iter().all(|v| v.is_finite()) {
            return Err(ProcessError::NonFinite);
        }
        let (emin, emax) = if self.emax < self.emin {
            (self.emax, self.emin)
        } else {
            (self.emin, self.emax)
        };
        let mut grid = Vec::new();
        let mut laid = 0usize;
        let mut push = |e: f64| {
            laid += 1;
            if laid > MAX_POINTS {
                return Err(ProcessError::Invalid(format!(
                    "the grid would hold more than {MAX_POINTS} points"
                )));
            }
            if e >= first {
                grid.push(e);
            }
            Ok(())
        };
        let mut e = first;
        while e < emin + e0 && e < last {
            push(e)?;
            e += self.pre;
        }
        e = emin + e0;
        while e < emax + e0 && e < last {
            push(e)?;
            e += self.xanes;
        }
        e = emax + e0;
        let mut k = if emax < 0.0 {
            0.0
        } else {
            (emax * ETOK).sqrt()
        };
        while e < last {
            push(e)?;
            k += self.exafs;
            e = k * k / ETOK + e0;
        }
        push(last)?;
        Ok(grid)
    }
}

/// `y` smoothed by a 3-point box and interpolated onto `grid`, both without
/// their end points, as Demeter rebins an array.
fn rebin_array(energy: &[f64], y: &[f64], grid: &[f64]) -> Vec<f64> {
    let n = energy.len();
    let smooth: Vec<f64> = (1..n - 1)
        .map(|i| (y[i - 1] + y[i] + y[i + 1]) / 3.0)
        .collect();
    interp_extrapolated(&energy[1..n - 1], &smooth, &grid[1..grid.len() - 1], 0.0)
}

/// `group`'s μ(E) rebinned onto `grid` about its E0 (found when it has none)
/// as a new group, `"<label> rebinned"`, of its data type. Its I0, signal and
/// reference foil are rebinned with it; the other source columns and a
/// merge's spread no longer describe its points and are left out.
pub fn rebin_group(group: &XasGroup, grid: &RebinGrid) -> Result<XasGroup, ProcessError> {
    let (energy, mu) = (&group.energy, &group.mu);
    let n = energy.len();
    if n < 4 || mu.len() != n {
        return Err(ProcessError::TooFewPoints {
            what: "μ(E)",
            need: 4,
        });
    }
    if !energy.windows(2).all(|w| w[1] > w[0]) {
        return Err(ProcessError::Invalid(format!(
            "'{}': its energies do not rise point by point",
            group.label
        )));
    }
    let e0 = group.e0_or_find().map_err(|error| ProcessError::Reduce {
        label: group.label.clone(),
        error,
    })?;
    let eee = grid.energies(energy[0], energy[n - 1], e0)?;
    if eee.len() < 4 {
        return Err(ProcessError::TooFewPoints {
            what: "the rebinned grid",
            need: 4,
        });
    }
    let along = |y: &Vec<f64>| (y.len() == n).then(|| rebin_array(energy, y, &eee));
    let mut out = XasGroup::from_mu(
        format!("{} rebinned", group.label),
        eee[1..eee.len() - 1].to_vec(),
        rebin_array(energy, mu, &eee),
    );
    out.source_header = group.source_header.clone();
    out.importance = group.importance;
    out.absorber = group.absorber.clone();
    out.data_type = group.data_type;
    out.normalized = group.normalized;
    out.i0 = group.i0.as_ref().and_then(along);
    out.signal = group.signal.as_ref().and_then(along);
    out.reference = group.reference.as_ref().and_then(|r| {
        along(&r.mu).map(|mu| Reference {
            mu,
            e0: r.e0,
            athena: r.athena.clone(),
        })
    });
    Ok(out)
}

/// [`rebin_group`] computed as Athena computes a rebinned group: as its data
/// type, with `group`'s settings (else `fallback`'s) but its E0 found again.
pub fn rebin_and_compute(
    group: &XasGroup,
    grid: &RebinGrid,
    fallback: &ReduceParams,
) -> Result<XasGroup, ProcessError> {
    let mut out = rebin_group(group, grid)?;
    let mut p = group.settings(fallback).into_owned();
    p.pre.e0 = None;
    p.autobk.ek0 = None;
    Stages::Background
        .run(&mut out, &p)
        .map_err(|error| ProcessError::Reduce {
            label: out.label.clone(),
            error,
        })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reversed XANES bounds give the grid of the right way round, which
    /// always rises; equal ones are refused.
    #[test]
    fn reversed_bounds_are_taken_the_right_way_round() {
        let grid = |emin, emax| {
            RebinGrid {
                emin,
                emax,
                ..RebinGrid::default()
            }
            .energies(8800.0, 9500.0, 8980.0)
        };
        for (lo, hi) in [(50.0, 100.0), (-50.0, -30.0)] {
            let g = grid(hi, lo).unwrap();
            assert_eq!(g, grid(lo, hi).unwrap());
            assert!(g.windows(2).all(|w| w[0] < w[1]), "{lo} {hi}");
        }
        assert!(grid(20.0, 20.0).is_err());
        let equal = RebinGrid {
            emin: 20.0,
            emax: 20.0,
            ..RebinGrid::default()
        };
        assert!(equal.check().is_err());
        assert_eq!(RebinGrid::default().check(), Ok(()));
    }

    /// A step that cannot move the grid on is refused below the data's
    /// first energy as above it, not laid forever.
    #[test]
    fn a_step_too_small_is_refused_below_the_data() {
        let xanes = RebinGrid {
            xanes: 1e-13,
            ..RebinGrid::default()
        };
        assert!(xanes.energies(8960.0, 9500.0, 8980.0).is_err());
        let exafs = RebinGrid {
            exafs: 1e-17,
            ..RebinGrid::default()
        };
        assert!(exafs.energies(9100.0, 9500.0, 8980.0).is_err());
    }

    /// As Athena makes one: E0 found again, not the source's fixed E0, and
    /// of the source's data type and importance.
    #[test]
    fn a_rebinned_group_finds_its_e0_and_keeps_its_data_type() {
        use crate::xasdata::reduce::{FtParams, XftrParams};
        use crate::xasdata::{ColumnFile, DataType, MonitorPolicy, MuSpec, build_mu, reduce_group};
        use crate::xasproc::{AutobkParams, PreEdgeParams};
        let cf = ColumnFile::from_text(include_str!("../../../tests/data/cu.xmu")).unwrap();
        let spec = MuSpec::Raw { energy: 0, mu: 1 };
        let (energy, mu) = build_mu(&cf, &spec, MonitorPolicy::AsRecorded).unwrap();
        let mut g = XasGroup::from_mu("cu", energy, mu);
        let pre = PreEdgeParams {
            e0: Some(9000.0),
            ..PreEdgeParams::default()
        };
        let (bk, ft, xr) = (
            AutobkParams::default(),
            FtParams::default(),
            XftrParams::default(),
        );
        reduce_group(&mut g, &pre, &bk, &ft, &xr, 0.0).unwrap();
        assert!((g.e0.unwrap() - 9000.0).abs() < 0.5, "{:?}", g.e0);
        g.data_type = DataType::Xanes;
        g.importance = Some(2.0);
        let fallback = g.reduced_with.clone().unwrap();
        let r = rebin_and_compute(&g, &RebinGrid::default(), &fallback).unwrap();
        let e0 = r.e0.unwrap();
        assert!((e0 - 8979.0).abs() < 2.0, "{e0}");
        assert_eq!(r.data_type, DataType::Xanes);
        assert_eq!(r.importance, Some(2.0));
        assert!(r.norm.is_some() && r.chi.is_none());
    }

    /// The grid steps as Demeter's loops do, region by region.
    #[test]
    fn the_grid_steps_by_region() {
        let g = RebinGrid::default();
        let e = g.energies(8800.0, 9000.0, 8980.0).unwrap();
        assert_eq!(&e[..3], &[8800.0, 8810.0, 8820.0]);
        let xanes = e.iter().position(|&x| x == 8950.0).unwrap();
        assert_eq!(xanes, 15);
        assert!((e[xanes + 1] - 8950.5).abs() < 1e-9);
        // Data ending inside the XANES region: the grid stops with it.
        assert_eq!(&e[e.len() - 2..], &[8999.5, 9000.0]);
        // Data ending inside the pre-edge region: the grid stops with it.
        let e = g.energies(8800.0, 8905.0, 8980.0).unwrap();
        assert_eq!(&e[e.len() - 3..], &[8890.0, 8900.0, 8905.0]);
        // Data starting inside it: the grid starts there, on the XANES steps.
        let e = g.energies(8960.2, 9000.0, 8980.0).unwrap();
        assert_eq!(&e[..2], &[8960.5, 8961.0]);
        let k = |x: f64| ((x - 8980.0) * ETOK).sqrt();
        let e = g.energies(8800.0, 9500.0, 8980.0).unwrap();
        let at = e.iter().position(|&x| x == 9030.0).unwrap();
        assert!((k(e[at + 1]) - k(9030.0) - 0.05).abs() < 1e-9);
        assert!((k(e[at + 2]) - k(e[at + 1]) - 0.05).abs() < 1e-9);
    }

    #[test]
    fn a_step_that_is_not_positive_is_refused() {
        let g = RebinGrid {
            xanes: 0.0,
            ..RebinGrid::default()
        };
        assert_eq!(
            g.energies(8800.0, 9000.0, 8980.0),
            Err(ProcessError::Invalid(
                "the xanes step must be a positive number, not 0".into()
            ))
        );
        let g = RebinGrid {
            exafs: 1e-9,
            ..RebinGrid::default()
        };
        assert!(matches!(
            g.energies(8800.0, 15000.0, 8980.0),
            Err(ProcessError::Invalid(_))
        ));
    }

    /// A line stays the line it was: the box and the interpolation keep it.
    #[test]
    fn the_columns_and_the_foil_are_rebinned_with_the_spectrum() {
        let energy: Vec<f64> = (0..600).map(|i| 8800.0 + 1.3 * f64::from(i)).collect();
        let line = |a: f64| energy.iter().map(|e| a * e).collect::<Vec<_>>();
        let mut g = XasGroup::from_mu("cu", energy.clone(), line(1e-3));
        g.e0 = Some(8980.0);
        g.i0 = Some(line(2.0));
        g.it = Some(line(3.0));
        g.stddev = Some(line(4.0));
        g.reference = Some(Reference {
            mu: line(5.0),
            e0: None,
            athena: None,
        });
        g.energy_shift = 1.5;
        let r = rebin_group(&g, &RebinGrid::default()).unwrap();
        assert_eq!(r.label, "cu rebinned");
        assert_eq!(r.energy_shift, 0.0);
        let close = |got: &[f64], a: f64| {
            got.len() == r.energy.len()
                && got
                    .iter()
                    .zip(&r.energy)
                    .all(|(y, e)| (y - a * e).abs() < 1e-9 * a * e)
        };
        assert!(close(&r.mu, 1e-3));
        assert!(close(r.i0.as_ref().unwrap(), 2.0));
        assert!(close(&r.reference.as_ref().unwrap().mu, 5.0));
        assert!(r.it.is_none() && r.stddev.is_none());
        assert_eq!(r.energy.first(), Some(&8810.0));
    }

    /// A scan read from a project and rebinned is saved with its importance.
    #[test]
    fn a_rebinned_scan_is_saved_with_its_importance() {
        use crate::xasdata::athena::AthenaProject;
        let energy: Vec<f64> = (0..600).map(|i| 8800.0 + 1.3 * f64::from(i)).collect();
        let mu = energy.iter().map(|e| ((e - 8980.0) / 3.0).atan()).collect();
        let g = XasGroup::from_mu("cu", energy, mu);
        let fallback = ReduceParams {
            pre: Default::default(),
            autobk: Default::default(),
            ft: Default::default(),
            xftr: Default::default(),
        };
        let mut project = AthenaProject::from_groups([&g], &fallback, "test").project;
        project.records[0].set_arg("importance", "3");
        let read = AthenaProject::parse(&project.to_text()).unwrap();
        let read = read.to_groups(&fallback).groups.remove(0).group;
        let r = rebin_group(&read, &RebinGrid::default()).unwrap();
        let saved = AthenaProject::from_groups([&r], &fallback, "test").project;
        assert_eq!(saved.records[0].arg_f64("importance"), Some(3.0));
    }
}
