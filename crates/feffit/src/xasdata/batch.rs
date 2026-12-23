//! Headless batch drivers shared by the GUI's *Multiple_data* menu and the
//! *Plot Data* window.
//!
//! These functions own no UI: they take plain groups / columns / curves and the
//! same engine parameter structs a single-spectrum reduction uses, so the batch
//! UI is a thin wrapper and the logic is unit-testable without a window.
//!
//! - [`make_xmu_batch`] — build `mu(E)` for many files under one column mapping.
//! - [`reduce_all`] — [`reduce_group`] a whole set with shared settings.
//! - [`average_curves`] — the mean of several curves on a common grid.
//! - [`peak_in_range`] — the maximum of a curve within an x window.

use std::borrow::Cow;
use std::path::Path;

use rayon::prelude::*;

use crate::number::require;
use crate::xasdata::group::{DataType, Reference, XasGroup};
use crate::xasdata::process::needs_mu;
use crate::xasdata::reader::ColumnFile;
use crate::xasdata::reduce::{
    FtParams, XftrParams, autobk_group, normalize, xftf_group, xftr_group,
};
use crate::xasdata::xmu::{
    ColumnsRead, MonitorPolicy, MuSpec, ReferenceColumns, XmuError, col, mu_of, transmission_mu,
};
use crate::xasproc::{AutobkParams, PreEdgeParams, ReduceError};

/// Derive a group's base name from its source file path.
///
/// PLS-II beamline scans in a series are named `sample.000`, `sample.001`, … —
/// the scan number is the file *extension*. `Path::file_stem` alone strips it, so
/// every scan in a series collapses to the same `sample`, and each per-scan output
/// (`.xmu`, `k.chi`, `e.bkg`, …) then overwrites the previous one. When the
/// extension is purely numeric we fold it into the name as `sample_000` — matching
/// the original XAFSView output names (`sample_000.XMU`, `sample_000k.chi`) — so
/// every scan keeps a distinct name. Files with a non-numeric extension (`.xmu`,
/// `.chi`, `.XMU`, …) keep the plain file stem. Returns `None` when the path has
/// no file stem.
pub fn group_name_from_path(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    match path.extension() {
        Some(ext) => {
            let ext = ext.to_string_lossy();
            if !ext.is_empty() && ext.bytes().all(|b| b.is_ascii_digit()) {
                Some(format!("{stem}_{ext}"))
            } else {
                Some(stem)
            }
        }
        None => Some(stem),
    }
}

/// The μ(E) group of one file: [`super::build_mu`] with `spec`, named for its file
/// ([`group_name_from_path`], else "group"), with its source path and header,
/// and with the reference foil, ln(Iₜ/I_ref) read under `monitors`, when
/// `reference` names its columns. Its points run in ascending energy, one at
/// each (the first with a number for μ(E)), as Athena sorts a file it reads,
/// whatever order the file has them in; beside the group is what to tell of
/// the points left out for that, and of energies guessed not to be in eV.
pub fn build_group(
    cf: &ColumnFile,
    spec: &MuSpec,
    reference: Option<ReferenceColumns>,
    monitors: MonitorPolicy,
) -> Result<(XasGroup, Option<String>), XmuError> {
    // Read before the rows are sorted: the guess of the unit takes the order
    // of the file into account.
    let (energy, unit, guessed) = spec.energy().read_in(cf)?;
    let mut columns = vec![energy, mu_of(cf, spec, monitors)?];
    if let Some(r) = reference {
        let it = monitors.apply(col(cf, "reference it", r.it)?);
        let iref = monitors.apply(col(cf, "reference iref", r.iref)?);
        columns.push(transmission_mu(&it, &iref));
    }
    let measured = ColumnFile {
        columns,
        ..Default::default()
    };
    let mut columns = measured.sorted_by(0).into_owned().columns;
    let (kept, left_out) = one_per_energy(&columns[0], &columns[1]);
    if left_out.is_some() {
        for column in &mut columns {
            *column = kept
                .iter()
                .filter_map(|&i| column.get(i).copied())
                .collect();
        }
    }
    let mut columns = columns.into_iter();
    let (energy, mu) = (
        columns.next().unwrap_or_default(),
        columns.next().unwrap_or_default(),
    );
    let foil = columns.next();
    let label = cf
        .path
        .as_deref()
        .and_then(group_name_from_path)
        .unwrap_or_else(|| "group".to_owned());
    let mut g = XasGroup::from_mu(label, energy, mu);
    g.reference = foil.map(|mu| Reference {
        mu,
        e0: None,
        athena: None,
    });
    g.filename = cf.path.clone();
    // Keep the raw source header so the output writers can echo the
    // original beamline metadata into their provenance block.
    g.source_header = cf.header.clone();
    let foil_columns = reference.into_iter().flat_map(|r| [r.it, r.iref]);
    let used = spec.columns().into_iter().chain(foil_columns);
    g.columns_read = Some(ColumnsRead {
        spec: spec.clone(),
        unit,
        reference,
        monitors,
        skip: cf.skip,
        labels: used
            .filter_map(|c| Some((c, cf.labels.get(c)?.clone())))
            .collect(),
    });
    let told = guessed.into_iter().chain(left_out);
    Ok((g, told.reduce(|a, b| format!("{a}; {b}"))))
}

/// The point to keep at each energy of the ascending `energy`, the first with
/// a number in `mu` or else the first, and what to tell of the others.
fn one_per_energy(energy: &[f64], mu: &[f64]) -> (Vec<usize>, Option<String>) {
    const NAMED: usize = 5;
    let mut kept = Vec::with_capacity(energy.len());
    let mut repeated = Vec::new();
    let mut start = 0;
    for same in energy.chunk_by(|a, b| a == b) {
        let points = start..start + same.len();
        start = points.end;
        if same.len() > 1 {
            repeated.push(same[0]);
        }
        let read = |&i: &usize| mu.get(i).is_some_and(|m| m.is_finite());
        kept.push(points.clone().find(read).unwrap_or(points.start));
    }
    let left_out = energy.len() - kept.len();
    let told = (left_out > 0).then(|| {
        let named: Vec<String> = repeated.iter().take(NAMED).map(f64::to_string).collect();
        let more = match repeated.len().saturating_sub(NAMED) {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        format!(
            "left out {left_out} point{} measured again at the same energy: {} eV{more}",
            if left_out == 1 { "" } else { "s" },
            named.join(", ")
        )
    });
    (kept, told)
}

/// Build one [`XasGroup`] per file using a single shared [`MuSpec`] and
/// [`MonitorPolicy`] (one column mapping and one monitor-reading rule applied
/// across files of the same layout — XAFSView's batch make-xmu).
///
/// Returns one result per input file in order; a file whose columns don't match
/// the spec yields `Err(XmuError)` without aborting the rest. Each built group is
/// labelled via [`group_name_from_path`] (so `sample.000`/`sample.001` scans stay
/// distinct) and remembers its source path. Beside it is what [`build_group`]
/// tells of the points left out.
pub fn make_xmu_batch(
    files: &[ColumnFile],
    spec: &MuSpec,
    reference: Option<ReferenceColumns>,
    monitors: MonitorPolicy,
) -> Vec<Result<(XasGroup, Option<String>), XmuError>> {
    // Each file is independent; `par_iter().collect()` preserves input order, so
    // the caller's `files[i]` ↔ `result[i]` pairing (used for output numbering)
    // still holds.
    files
        .par_iter()
        .map(|cf| build_group(cf, spec, reference, monitors))
        .collect()
}

/// The parameters of one [`reduce_group`] run. Those of a group have its E0
/// and edge step in `pre` alone, where the background takes them from too.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReduceParams {
    pub pre: PreEdgeParams,
    pub autobk: AutobkParams,
    pub ft: FtParams,
    pub xftr: XftrParams,
}

impl ReduceParams {
    /// These as a group's, with no E0 or edge step in `autobk`.
    pub(crate) fn with_one_e0(&self) -> Cow<'_, Self> {
        if (self.autobk.ek0, self.autobk.edge_step) == (None, None) {
            return Cow::Borrowed(self);
        }
        let mut p = self.clone();
        (p.autobk.ek0, p.autobk.edge_step) = (None, None);
        Cow::Owned(p)
    }
}

/// The full reduction of one group: normalize → AUTOBK → forward FT → the
/// R-windowed back FT, so every stage it shows comes from the same parameters,
/// which it records in [`XasGroup::reduced_with`]. The background is at the
/// normalization's E0 and edge step, and an `ek0` or `edge_step` of `bk` that
/// is another is refused; [`autobk_group`] computes one there. A XANES group
/// ([`DataType::Xanes`]) is normalized only. A group of χ(k) alone is refused
/// and left as it was. In any other no result from earlier parameters is left
/// beside the new ones, whatever fails: a group that cannot be normalized
/// keeps no derived stage and the settings it had, and one that can keeps the
/// normalization when a later stage fails, with `pre` in its
/// [`settings`](XasGroup::settings).
pub fn reduce_group(
    group: &mut XasGroup,
    pre: &PreEdgeParams,
    bk: &AutobkParams,
    ft: &FtParams,
    xr: &XftrParams,
    err_sigma: f64,
) -> Result<(), ReduceError> {
    needs_mu(group)?;
    let settings = group.reduced_with.clone();
    group.clear_derived();
    normalize(group, pre)?;
    let asked = ReduceParams {
        pre: pre.clone(),
        autobk: bk.clone(),
        ft: ft.clone(),
        xftr: xr.clone(),
    }
    .with_one_e0()
    .into_owned();
    if group.data_type != DataType::Xanes {
        let background = |mut g: XasGroup| {
            require(
                [None, pre.e0, g.e0].contains(&bk.ek0),
                "ek0",
                "unset or the normalization's E0",
            )?;
            require(
                [None, pre.step, g.edge_step].contains(&bk.edge_step),
                "edge_step",
                "unset or the normalization's edge step",
            )?;
            autobk_group(&mut g, &asked.autobk, err_sigma)?;
            xftf_group(&mut g, ft)?;
            xftr_group(&mut g, xr)?;
            Ok::<_, ReduceError>(g)
        };
        *group = match background(group.clone()) {
            Ok(g) => g,
            Err(e) => {
                group.reduced_with = settings;
                let own = group.settings(&asked).into_owned();
                group.reduced_with = Some(ReduceParams {
                    pre: asked.pre,
                    ..own
                });
                return Err(e);
            }
        };
        if let Some(record) = &mut group.athena {
            record.computed_with(&asked.autobk);
        }
    }
    group.reduced_with = Some(asked);
    Ok(())
}

/// [`reduce_group`] every group that has a raw spectrum, with one shared set of
/// parameters. Groups with an empty `mu` are skipped. Returns each reduced
/// group's index in `groups` with its outcome, in order.
pub fn reduce_all(
    groups: &mut [XasGroup],
    pre: &PreEdgeParams,
    bk: &AutobkParams,
    ft: &FtParams,
    xr: &XftrParams,
    err_sigma: f64,
) -> Vec<(usize, Result<(), ReduceError>)> {
    // Every group reduces independently (each call mutates only its own group and
    // builds its own FFT planner — no shared state), so fan the slow chain across
    // cores; `collect` keeps the input order.
    groups
        .par_iter_mut()
        .enumerate()
        .filter(|(_, g)| !g.mu.is_empty())
        .map(|(i, g)| (i, reduce_group(g, pre, bk, ft, xr, err_sigma)))
        .collect()
}

/// `curves` with each one's points in ascending x, as scipy's `interp1d`
/// (larch `interp`) sorts them, without those that have no finite x; `None` if
/// any is mis-shaped or left with fewer than two.
fn ascending(curves: &[(&[f64], &[f64])]) -> Option<Vec<(Vec<f64>, Vec<f64>)>> {
    curves
        .iter()
        .map(|&(x, y)| {
            let mut idx: Vec<usize> = (0..x.len()).filter(|&i| x[i].is_finite()).collect();
            if x.len() != y.len() || idx.len() < 2 {
                return None;
            }
            idx.sort_by(|&i, &j| x[i].total_cmp(&x[j]));
            Some((
                idx.iter().map(|&i| x[i]).collect(),
                idx.iter().map(|&i| y[i]).collect(),
            ))
        })
        .collect()
}

/// The point-wise mean of several `(x, y)` curves on a common grid.
///
/// The shared grid is the first curve's x samples restricted to the overlap
/// `[max of all x-mins, min of all x-maxes]`; every curve is linearly
/// interpolated onto it (XAFSView / larch `merge_groups` semantics) and averaged.
/// The curves may run in any x order, and a point without a finite x is none of
/// theirs. Returns `None` if there are no curves, any curve is mis-shaped or
/// shorter than two points, the x ranges don't overlap, or the overlap grid is
/// degenerate.
pub fn average_curves(curves: &[(&[f64], &[f64])]) -> Option<(Vec<f64>, Vec<f64>)> {
    if curves.is_empty() {
        return None;
    }
    let curves = ascending(curves)?;
    let lo = curves
        .iter()
        .map(|(x, _)| x[0])
        .fold(f64::NEG_INFINITY, f64::max);
    let hi = curves
        .iter()
        .map(|(x, _)| *x.last().unwrap())
        .fold(f64::INFINITY, f64::min);
    // Require a strictly positive overlap; `partial_cmp` also rejects NaN bounds
    // (an `hi <= lo` test would let a NaN slip through).
    if hi.partial_cmp(&lo) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    let grid: Vec<f64> = curves[0]
        .0
        .iter()
        .copied()
        .filter(|&v| v >= lo && v <= hi)
        .collect();
    if grid.len() < 2 {
        return None;
    }
    let mut sum = vec![0.0; grid.len()];
    for (x, y) in &curves {
        let yi = crate::xasproc::mathutils::interp_linear(&grid, x, y);
        for (s, v) in sum.iter_mut().zip(yi) {
            *s += v;
        }
    }
    let n = curves.len() as f64;
    for s in &mut sum {
        *s /= n;
    }
    Some((grid, sum))
}

/// Resample several `(x, y)` curves onto one uniform grid of `npts` points over
/// the requested `[xmin, xmax]`, clamped to the curves' common overlap.
///
/// Each curve is linearly interpolated onto the shared grid (endpoints held
/// outside its range; see [`interp_linear`](crate::xasproc::mathutils::interp_linear)),
/// giving a matrix whose rows are directly comparable — the common-grid step LCF
/// and PCA need before fitting. The curves may run in any x order, and a point
/// without a finite x is none of theirs. Returns `(grid, rows)` with `rows[i]`
/// curve `i` on `grid`, or `None` if there are no curves, `npts` is not 2 to
/// 1048576, a bound is NaN, the overlap is empty, or any curve is mis-shaped /
/// shorter than two.
pub fn resample_matrix(
    curves: &[(&[f64], &[f64])],
    xmin: f64,
    xmax: f64,
    npts: usize,
) -> Option<(Vec<f64>, Vec<Vec<f64>>)> {
    if curves.is_empty() || !(2..=1 << 20).contains(&npts) || xmin.is_nan() || xmax.is_nan() {
        return None;
    }
    let curves = ascending(curves)?;
    // Largest lower bound and smallest upper bound, also bounded by the request.
    let lo = curves.iter().map(|(x, _)| x[0]).fold(xmin, f64::max);
    let hi = curves
        .iter()
        .map(|(x, _)| *x.last().unwrap())
        .fold(xmax, f64::min);
    if hi.partial_cmp(&lo) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    let step = (hi - lo) / (npts - 1) as f64;
    let grid: Vec<f64> = (0..npts).map(|i| lo + step * i as f64).collect();
    let rows = curves
        .iter()
        .map(|(x, y)| crate::xasproc::mathutils::interp_linear(&grid, x, y))
        .collect();
    Some((grid, rows))
}

/// The maximum `(x, y)` of a curve within the inclusive window `[lo, hi]`.
///
/// `lo`/`hi` may be given in either order. On ties the first (lowest-index)
/// maximum wins, and a point whose `y` is not finite is a missing one. Returns
/// `None` when no sample falls inside the window, as none does inside one with
/// a NaN end.
pub fn peak_in_range(x: &[f64], y: &[f64], lo: f64, hi: f64) -> Option<(f64, f64)> {
    let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
    x.iter()
        .copied()
        .zip(y.iter().copied())
        .filter(|(x, y)| (lo..=hi).contains(x) && y.is_finite())
        .reduce(|best, p| if p.1 > best.1 { p } else { best })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xasdata::Stages;
    use crate::xasdata::reader::ColumnFile;
    use crate::xasdata::xmu::{EnergyColumn, MuSpec, build_mu};

    /// The PLS-II `sample.NNN` scan-index naming must survive into the group name
    /// (so a batch of `.000`/`.001`/… scans does not collapse to one output file),
    /// while ordinary extensions are stripped as usual.
    #[test]
    fn group_name_folds_numeric_scan_index_keeps_distinct() {
        let n = |p: &str| group_name_from_path(Path::new(p));
        // Numeric extension is the scan index → folded in as `_NNN`, stays distinct.
        assert_eq!(n("/d/PGT_Mn.000").as_deref(), Some("PGT_Mn_000"));
        assert_eq!(n("/d/PGT_Mn.001").as_deref(), Some("PGT_Mn_001"));
        assert_eq!(n("/d/PGT_Mn.065").as_deref(), Some("PGT_Mn_065"));
        assert_ne!(n("/d/PGT_Mn.000"), n("/d/PGT_Mn.001"));
        // Ordinary extensions are stripped (already-distinct names keep their stem).
        assert_eq!(n("/d/PGT_Mn_000.XMU").as_deref(), Some("PGT_Mn_000"));
        assert_eq!(n("/d/sample.xmu").as_deref(), Some("sample"));
        assert_eq!(n("/d/sample.chi").as_deref(), Some("sample"));
        // No extension → plain stem; no file name → None.
        assert_eq!(n("/d/sample").as_deref(), Some("sample"));
        assert_eq!(n("/"), None);
    }

    /// Two `mu(E)` columns under one Raw spec → two labelled groups; a file
    /// missing the column errors without taking down the batch.
    #[test]
    fn make_xmu_batch_applies_one_spec() {
        let a = ColumnFile::from_text("# e mu\n1 0.5\n2 1.5\n").unwrap();
        let b = ColumnFile::from_text("# e mu\n1 0.7\n2 1.1\n").unwrap();
        let one_col = ColumnFile::from_text("# e\n1\n2\n").unwrap();
        let spec = MuSpec::Raw {
            energy: EnergyColumn::guessed(0),
            mu: 1,
        };
        let out = make_xmu_batch(&[a, b, one_col], &spec, None, MonitorPolicy::AsRecorded);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].as_ref().unwrap().0.mu, vec![0.5, 1.5]);
        assert_eq!(out[1].as_ref().unwrap().0.mu, vec![0.7, 1.1]);
        let (column, index) = ("mu", 1);
        assert_eq!(
            out[2].as_ref().unwrap_err(),
            &XmuError::BadColumn { column, index }
        );
    }

    /// A file scanned down in energy makes a group whose points rise, its
    /// μ(E) and foil with them.
    #[test]
    fn a_group_runs_in_ascending_energy() {
        let cf = ColumnFile::from_text("# e mu iref\n3 0.3 1\n1 0.1 4\n2 0.2 2\n").unwrap();
        let spec = MuSpec::Raw {
            energy: EnergyColumn::guessed(0),
            mu: 1,
        };
        let reference = Some(ReferenceColumns { it: 1, iref: 2 });
        let (g, left_out) = build_group(&cf, &spec, reference, MonitorPolicy::AsRecorded).unwrap();
        assert_eq!(left_out, None);
        assert_eq!(g.energy, [1.0, 2.0, 3.0]);
        assert_eq!(g.mu, [0.1, 0.2, 0.3]);
        let foil: Vec<f64> = [(0.1f64, 4.0f64), (0.2, 2.0), (0.3, 1.0)]
            .iter()
            .map(|(it, iref)| (it / iref).ln())
            .collect();
        assert_eq!(g.reference.unwrap().mu, foil);
    }

    /// A group has one point at an energy, whole: the file's first with a
    /// number for μ(E), wherever in the scan and however often it was
    /// measured, and energies that only lie close stay.
    #[test]
    fn a_group_has_one_point_at_an_energy() {
        let build = |rows: &str| {
            let cf = ColumnFile::from_text(&format!("# e mu iref\n{rows}")).unwrap();
            let spec = MuSpec::Raw {
                energy: EnergyColumn::guessed(0),
                mu: 1,
            };
            let reference = Some(ReferenceColumns { it: 1, iref: 2 });
            let (g, told) = build_group(&cf, &spec, reference, MonitorPolicy::AsRecorded).unwrap();
            let foil = g.reference.unwrap().mu;
            let iref: Vec<f64> = (g.mu.iter().zip(&foil))
                .map(|(it, foil)| (it / foil.exp()).round())
                .collect();
            assert_eq!(iref.len(), g.energy.len());
            (g.energy, g.mu, iref, told)
        };
        let told = |s: &str| Some(format!("left out {s}"));
        assert_eq!(
            build("1 0.1 1\n2 0.2 2\n2 0.9 9\n3 0.3 3\n"),
            (
                vec![1.0, 2.0, 3.0],
                vec![0.1, 0.2, 0.3],
                vec![1.0, 2.0, 3.0],
                told("1 point measured again at the same energy: 2 eV")
            )
        );
        assert_eq!(
            build("3.5 0.3 3\n3.5 0.9 9\n2 0.2 2\n1 0.1 1\n1 0.8 8\n1 0.7 7\n"),
            (
                vec![1.0, 2.0, 3.5],
                vec![0.1, 0.2, 0.3],
                vec![1.0, 2.0, 3.0],
                told("3 points measured again at the same energy: 1, 3.5 eV")
            )
        );
        assert_eq!(
            build("1 *** 1\n1 0.2 2\n1 0.3 3\n2 0.4 4\n").1,
            [0.2, 0.4],
            "the first with a number"
        );
        assert_eq!(build("201 0.1 1\n201.0000001 0.2 2\n202 0.3 3\n").3, None);
        let twice = |n: usize| {
            let rows = (1..=n).map(|e| format!("{e} 0.1 1\n{e} 0.2 2\n"));
            build(&rows.collect::<String>()).3
        };
        let five = "points measured again at the same energy: 1, 2, 3, 4, 5 eV";
        assert_eq!(twice(5), told(&format!("5 {five}")));
        assert_eq!(twice(6), told(&format!("6 {five} and 1 more")));
    }

    /// A file that measures no energy twice gives its own numbers, to the bit.
    #[test]
    fn a_file_without_a_repeated_energy_is_kept_as_it_is() {
        let cf = ColumnFile::from_text(include_str!("../../tests/data/cu.xmu")).unwrap();
        let spec = MuSpec::Raw {
            energy: EnergyColumn::guessed(0),
            mu: 1,
        };
        let reference = Some(ReferenceColumns { it: 1, iref: 0 });
        let (g, left_out) = build_group(&cf, &spec, reference, MonitorPolicy::AsRecorded).unwrap();
        assert_eq!(left_out, None);
        let bits = |y: &[f64]| y.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
        let [energy, mu] = [0, 1].map(|c| cf.column(c).unwrap());
        assert!(energy.len() > 100);
        assert_eq!(bits(&g.energy), bits(energy));
        assert_eq!(bits(&g.mu), bits(mu));
        let foil = transmission_mu(mu, energy);
        assert_eq!(bits(&g.reference.unwrap().mu), bits(&foil));
    }

    /// The reference foil is read under the monitor rule μ(E) is built
    /// with; a file without its columns is no group.
    #[test]
    fn a_group_keeps_its_reference_foil() {
        let cf = ColumnFile::from_text("# e i0 it iref\n1 10 5 -1\n2 10 4 2\n").unwrap();
        let spec = MuSpec::Transmission {
            energy: EnergyColumn::guessed(0),
            i0: 1,
            it: 2,
        };
        let reference = Some(ReferenceColumns { it: 2, iref: 3 });
        let (g, _) = build_group(&cf, &spec, reference, MonitorPolicy::ClampNonPositive).unwrap();
        let foil = g.reference.unwrap();
        assert_eq!(
            foil.mu,
            vec![(5.0 / crate::xasdata::MONITOR_FLOOR).ln(), 2f64.ln()]
        );
        assert_eq!(foil.athena, None);
        let (g, _) = build_group(&cf, &spec, None, MonitorPolicy::AsRecorded).unwrap();
        assert_eq!(g.reference, None);
        let wide = Some(ReferenceColumns { it: 2, iref: 7 });
        let e = build_group(&cf, &spec, wide, MonitorPolicy::AsRecorded).unwrap_err();
        let (column, index) = ("reference iref", 7);
        assert_eq!(e, XmuError::BadColumn { column, index });
    }

    #[test]
    fn reduce_all_populates_k_chi_r() {
        let cf = ColumnFile::from_text(include_str!("../../tests/data/cu.xmu")).unwrap();
        let (energy, mu) = build_mu(
            &cf,
            &MuSpec::Raw {
                energy: EnergyColumn::guessed(0),
                mu: 1,
            },
            MonitorPolicy::AsRecorded,
        )
        .unwrap();
        let mut groups = vec![
            XasGroup::from_mu("a", energy.clone(), mu.clone()),
            XasGroup::from_mu("b", energy, mu),
            XasGroup::default(), // empty: must be skipped
        ];
        let outcomes = reduce_all(
            &mut groups,
            &PreEdgeParams::default(),
            &AutobkParams::default(),
            &FtParams::default(),
            &XftrParams::default(),
            0.0,
        );
        assert_eq!(outcomes, vec![(0, Ok(())), (1, Ok(()))]);
        for g in &groups[..2] {
            assert!(g.norm.as_ref().is_some_and(|v| !v.is_empty()));
            assert!(g.k.as_ref().is_some_and(|v| !v.is_empty()));
            assert!(g.chi.as_ref().is_some_and(|v| !v.is_empty()));
            assert!(g.r.as_ref().is_some_and(|v| !v.is_empty()));
            assert!(g.chiq_re.as_ref().is_some_and(|v| !v.is_empty()));
        }
        assert!(groups[2].k.is_none());
    }

    fn cu_group() -> XasGroup {
        let cf = ColumnFile::from_text(include_str!("../../tests/data/cu.xmu")).unwrap();
        let spec = MuSpec::Raw {
            energy: EnergyColumn::guessed(0),
            mu: 1,
        };
        let (energy, mu) = build_mu(&cf, &spec, MonitorPolicy::AsRecorded).unwrap();
        XasGroup::from_mu("cu", energy, mu)
    }

    /// `reduced_with` names the parameters of the stages shown, so it goes
    /// when any stage is recomputed alone; with none left, it stays.
    #[test]
    fn reduced_with_holds_while_no_stage_shown_has_other_settings() {
        let (pre, bk) = (PreEdgeParams::default(), AutobkParams::default());
        let (ft, xr) = (FtParams::default(), XftrParams::default());
        let ran = |g: &mut XasGroup| {
            reduce_group(g, &pre, &bk, &ft, &xr, 0.0).unwrap();
            assert_eq!(
                g.reduced_with,
                Some(ReduceParams {
                    pre: pre.clone(),
                    autobk: bk.clone(),
                    ft: ft.clone(),
                    xftr: xr.clone(),
                })
            );
        };
        let mut g = cu_group();
        assert_eq!(g.reduced_with, None);
        type Step = fn(&mut XasGroup);
        let steps: [(&str, Step); 4] = [
            ("normalize", |g| {
                normalize(g, &PreEdgeParams::default()).unwrap()
            }),
            ("autobk", |g| {
                autobk_group(g, &AutobkParams::default(), 0.0).unwrap()
            }),
            ("xftf", |g| {
                assert!(xftf_group(g, &FtParams::default()).unwrap())
            }),
            ("xftr", |g| {
                assert!(xftr_group(g, &XftrParams::default()).unwrap())
            }),
        ];
        for (name, step) in steps {
            ran(&mut g);
            step(&mut g);
            assert_eq!(g.reduced_with, None, "after {name}");
        }
        ran(&mut g);
        let had = g.reduced_with.clone();
        g.clear_derived();
        assert_eq!(g.reduced_with, had);
        // A failed run leaves the stages before the one that failed, and in the
        // settings the group had, those of the normalization alone.
        ran(&mut g);
        let other = PreEdgeParams {
            e0: Some(8981.0),
            ..PreEdgeParams::default()
        };
        let bad = AutobkParams {
            kmin: 30.0,
            ..AutobkParams::default()
        };
        assert!(reduce_group(&mut g, &other, &bad, &ft, &xr, 0.0).is_err());
        assert!(g.norm.is_some() && g.bkg.is_none() && g.chi.is_none() && g.r.is_none());
        assert_eq!(g.e0, Some(8981.0));
        let mut kept = had.clone().unwrap();
        kept.pre = other.clone();
        assert_eq!(g.reduced_with, Some(kept));
        // A group without settings takes the others of this run.
        g.reduced_with = None;
        assert!(reduce_group(&mut g, &other, &bad, &ft, &xr, 0.0).is_err());
        let own = g.settings(&ReduceParams::default()).into_owned();
        assert_eq!((&own.pre, &own.autobk), (&other, &bad));
        // One that cannot be normalized leaves no stage, and its settings.
        ran(&mut g);
        let bad = PreEdgeParams {
            e0: Some(f64::NAN),
            ..PreEdgeParams::default()
        };
        assert!(reduce_group(&mut g, &bad, &bk, &ft, &xr, 0.0).is_err());
        assert!(g.norm.is_none() && g.chi.is_none());
        assert_eq!(g.reduced_with, had);
    }

    /// A flat scan keeps its μ(E) and its settings, and costs the others of its
    /// batch nothing.
    #[test]
    fn a_flat_scan_is_refused_alone() {
        let mut p = ReduceParams::default();
        p.pre.step = Some(1.0);
        p.autobk.rbkg = 1.3;
        let run = |groups: &mut [XasGroup], p: &ReduceParams| {
            reduce_all(groups, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0)
        };
        let cu = cu_group();
        let flat = XasGroup::from_mu("flat", cu.energy.clone(), vec![0.5; cu.mu.len()]);
        let mut groups = [flat, cu];
        assert_eq!(run(&mut groups, &p), [(0, Ok(())), (1, Ok(()))]);
        let had = groups[0].reduced_with.clone();
        assert!(had.is_some());

        p.pre.step = None;
        let left = |g: &XasGroup| {
            assert_eq!(Stages::of(g), Stages::Raw);
            assert!(g.norm.is_none() && g.edge_step.is_none() && g.chi.is_none());
            assert_eq!(g.mu, vec![0.5; g.energy.len()]);
            assert_eq!(g.reduced_with, had);
        };
        let done = run(&mut groups, &p);
        assert!(matches!(done[0].1, Err(ReduceError::NoEdge { .. })));
        assert_eq!(done[1], (1, Ok(())));
        left(&groups[0]);
        assert!(groups[1].chi.is_some());

        let done = Stages::Normalize.run(&mut groups[0], &p);
        assert!(matches!(done, Err(ReduceError::NoEdge { .. })));
        left(&groups[0]);
    }

    #[test]
    fn average_of_identical_curves_is_the_curve() {
        let x = [0.0, 1.0, 2.0, 3.0];
        let y = [1.0, 2.0, 3.0, 4.0];
        let (gx, gy) = average_curves(&[(&x, &y), (&x, &y)]).unwrap();
        assert_eq!(gx, x.to_vec());
        for (a, b) in gy.iter().zip(y.iter()) {
            assert!((a - b).abs() < 1e-12);
        }
    }

    #[test]
    fn average_interpolates_onto_overlap() {
        // Curve B is offset in x and on a coarser grid; the mean is taken on the
        // overlap [1, 3] using curve A's samples there.
        let xa = [0.0, 1.0, 2.0, 3.0];
        let ya = [0.0, 10.0, 20.0, 30.0];
        let xb = [1.0, 3.0];
        let yb = [12.0, 32.0]; // = 10*x + 2 at x=1,3 → interp gives 22 at x=2
        let (gx, gy) = average_curves(&[(&xa, &ya), (&xb, &yb)]).unwrap();
        assert_eq!(gx, vec![1.0, 2.0, 3.0]);
        // mean at x=1: (10+12)/2=11; x=2: (20+22)/2=21; x=3: (30+32)/2=31
        let want = [11.0, 21.0, 31.0];
        for (a, b) in gy.iter().zip(want.iter()) {
            assert!((a - b).abs() < 1e-12, "got {gy:?}");
        }
    }

    #[test]
    fn average_rejects_disjoint_and_malformed() {
        assert!(average_curves(&[]).is_none());
        let x = [0.0, 1.0];
        let short = [0.0];
        assert!(average_curves(&[(&x[..], &short[..])]).is_none()); // mis-shaped
        let xa = [0.0, 1.0];
        let xb = [5.0, 6.0];
        let y = [1.0, 2.0];
        assert!(average_curves(&[(&xa, &y), (&xb, &y)]).is_none()); // disjoint
    }

    #[test]
    fn resample_matrix_clamps_to_overlap_and_interpolates() {
        let xa = [0.0, 1.0, 2.0, 3.0, 4.0];
        let ya = [0.0, 10.0, 20.0, 30.0, 40.0]; // y = 10x
        let xb = [1.0, 2.0, 3.0];
        let yb = [100.0, 200.0, 300.0]; // y = 100x
        // Request [0,4] but the overlap clamps the grid to [1,3].
        let (grid, rows) = resample_matrix(&[(&xa, &ya), (&xb, &yb)], 0.0, 4.0, 3).unwrap();
        assert_eq!(grid, vec![1.0, 2.0, 3.0]);
        assert_eq!(rows.len(), 2);
        assert!((rows[0][1] - 20.0).abs() < 1e-12);
        assert!((rows[1][1] - 200.0).abs() < 1e-12);
    }

    #[test]
    fn curves_in_any_x_order_resample_and_average_alike() {
        let xa = [0.0, 1.0, 2.0, 3.0, 4.0];
        let ya = [0.0, 10.0, 20.0, 30.0, 40.0];
        let xb = [1.0, 2.0, 3.0, 4.0, 5.0];
        let yb = [100.0, 200.0, 300.0, 400.0, 500.0];
        let rev = |v: &[f64]| v.iter().rev().copied().collect::<Vec<f64>>();
        let (xd, yd) = (rev(&xb), rev(&yb));
        let (xs, ys) = (
            [3.0, 1.0, 5.0, 2.0, 4.0],
            [300.0, 100.0, 500.0, 200.0, 400.0],
        );
        let want = resample_matrix(&[(&xa, &ya), (&xb, &yb)], 0.0, 9.0, 4).unwrap();
        let mean = average_curves(&[(&xa, &ya), (&xb, &yb)]).unwrap();
        for (x, y) in [(&xd[..], &yd[..]), (&xs[..], &ys[..])] {
            assert_eq!(
                resample_matrix(&[(&xa, &ya), (x, y)], 0.0, 9.0, 4),
                Some(want.clone())
            );
            assert_eq!(average_curves(&[(&xa, &ya), (x, y)]), Some(mean.clone()));
            assert_eq!(average_curves(&[(x, y), (&xa, &ya)]), Some(mean.clone()));
        }
    }

    #[test]
    fn a_point_without_an_x_is_not_on_its_curve() {
        let (x, y) = ([0.0, 1.0, 2.0, 4.0], [0.0, 10.0, 20.0, 40.0]);
        let mean = average_curves(&[(&x, &y), (&x, &y)]);
        let rows = resample_matrix(&[(&x, &y), (&x, &y)], -9.0, 9.0, 5);
        assert!(mean.is_some() && rows.is_some());
        for none in [f64::NAN, -f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for at in [0, 2, 4] {
                let (mut xs, mut ys) = (x.to_vec(), y.to_vec());
                xs.insert(at, none);
                ys.insert(at, 7.0);
                let curves: [(&[f64], &[f64]); 2] = [(&xs, &ys), (&xs, &ys)];
                assert_eq!(average_curves(&curves), mean, "{none} at {at}");
                assert_eq!(
                    resample_matrix(&curves, -9.0, 9.0, 5),
                    rows,
                    "{none} at {at}"
                );
            }
            for few in [[1.0, none, none], [none; 3]] {
                assert!(average_curves(&[(&few, &y[..3])]).is_none());
                assert!(resample_matrix(&[(&few, &y[..3])], -9.0, 9.0, 5).is_none());
            }
        }
    }

    #[test]
    fn resample_matrix_rejects_bad() {
        let x = [0.0, 1.0];
        let y = [0.0, 1.0];
        assert!(resample_matrix(&[(&x, &y)], 0.0, 1.0, 1).is_none()); // npts < 2
        let xb = [5.0, 6.0];
        assert!(resample_matrix(&[(&x, &y), (&xb, &y)], 0.0, 6.0, 4).is_none()); // disjoint
    }

    #[test]
    fn peak_in_range_finds_max_first_on_ties() {
        let x = [0.0, 1.0, 2.0, 3.0, 4.0];
        let y = [0.0, 5.0, 9.0, 9.0, 1.0];
        assert_eq!(peak_in_range(&x, &y, 0.0, 4.0), Some((2.0, 9.0)));
        // window excludes the global max → local max inside
        assert_eq!(peak_in_range(&x, &y, 3.5, 4.5), Some((4.0, 1.0)));
        // reversed bounds behave the same
        assert_eq!(peak_in_range(&x, &y, 4.0, 0.0), Some((2.0, 9.0)));
        // empty window
        assert_eq!(peak_in_range(&x, &y, 10.0, 11.0), None);
    }

    #[test]
    fn peak_in_range_passes_over_missing_points() {
        let x = [0.0, 1.0, 2.0, 3.0, 4.0];
        for missing in [f64::NAN, f64::INFINITY] {
            for at in [0, 2, 4] {
                let mut y = [0.5, 9.0, 4.0, 3.0, 0.5];
                y[at] = missing;
                let caught = peak_in_range(&x, &y, 0.0, 4.0);
                assert_eq!(caught, Some((1.0, 9.0)), "{missing} at {at}");
            }
            assert_eq!(peak_in_range(&x, &[missing; 5], 0.0, 4.0), None);
        }
    }
}
