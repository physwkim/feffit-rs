//! The **In-situ map** window — the series-image viewer ported from the
//! BL10C_XAFS (PyMca-based) beamline app's IMAGE tab.
//!
//! A scan series (an in-situ run) renders as a 2-D map: one row per scan in
//! series order (first scan at the top), the x axis either energy (XANES) or
//! `R` (RDF, `|χ(R)|`). A reference scan can be subtracted from every row (the
//! original's "Sub" checkbox — its hard-coded Δμ-vs-first-scan XANES map is
//! `reference = scan 1` here), rendered on a diverging colormap since the
//! difference is signed. Clicking the map extracts a profile: the clicked
//! scan's curve, or the time trace of the clicked x across the series (the
//! original's profile-selection widget).
//!
//! Two data sources: the session's loaded groups (XANES uses the normalized
//! μ(E) interpolated onto a common energy grid; RDF uses each group's `|χ(R)|`
//! from the forward FT), or a legacy BL10C series `.dat` file
//! ([`parse_series_dat`]). "Save map" writes the *displayed* values (reference
//! subtraction applied) as a tab-separated matrix — x in the first column, one
//! named column per scan, exactly the layout of the original's `*_Sub_*.dat`
//! exports — which OriginPro imports directly (first row = column long names;
//! worksheet → matrix for a contour plot) and [`parse_series_dat`] re-opens.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use egui::Color32;
use feffit::digits::{statistic, value_and_error};
use feffit::xasdata::{ColumnFile, XasGroup};
use feffit::xasproc::mathutils::{finite_span, interp_linear};
use rsplot::{Colormap, ColormapMesh3D, YAxis};

use crate::chi_io::one_line;
use crate::group_tools::{Said, show_mark};
use crate::limit::{Limit, free};
use crate::plot::{BLUE, ORANGE, RED};
use crate::plot_data::{decimals, x_heading};
use crate::scene3d::{Axes3d, Axis, Scene3d, grid_surface};
use crate::session::{Computed, GROUPS_CHANGED, Groups, Held, Input, Kept, Since, Stamp};
use crate::wavelet::plasma;
use crate::widgets::{keyed_row, when_some};
use crate::work::{Made, Work};

mod saved;

/// The XANES grid's point count.
pub(crate) const E_STEPS: Limit<usize> = Limit::new("e_steps", 2..=20000);

/// The Gaussians "Fit peaks" estimates at most.
const FIT_PEAKS: Limit<usize> = Limit::new("peaks max", 1..=10);

/// The points of a drag that take a colour limit over the whole map.
const LIMIT_STEPS: f64 = 200.0;

/// Which physical axis a series map lives on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SeriesKind {
    /// μ(E) vs energy (eV).
    Xanes,
    /// `|χ(R)|` vs `R` (Å).
    Rdf,
}

impl SeriesKind {
    /// The x-axis label, spelled as the BL10C app's series files spell it so
    /// exported maps round-trip through [`parse_series_dat`].
    fn x_label(self) -> &'static str {
        match self {
            SeriesKind::Xanes => "Energy (eV)",
            SeriesKind::Rdf => "R (angstrom)",
        }
    }
}

/// A scan series on a common x grid: `rows[i][j]` is scan `i` (series order) at
/// `x[j]`, NaN where the scan was not measured; `labels[i]` names scan `i`.
/// Every row has `x.len()` values.
#[derive(Clone)]
pub struct SeriesMap {
    pub kind: SeriesKind,
    pub x: Vec<f64>,
    pub labels: Vec<String>,
    pub rows: Vec<Vec<f64>>,
}

impl SeriesMap {
    /// The displayed value at `(row, col)`: the stored value minus the
    /// reference scan's value at the same x, when a reference is set.
    fn display(&self, reference: Option<usize>, row: usize, col: usize) -> f64 {
        let v = self.rows[row][col];
        match reference {
            Some(r) => v - self.rows[r][col],
            None => v,
        }
    }

    fn displayed(&self, reference: Option<usize>) -> impl Iterator<Item = f64> {
        let cells = (0..self.rows.len()).flat_map(|i| (0..self.x.len()).map(move |j| (i, j)));
        cells.map(move |(i, j)| self.display(reference, i, j))
    }

    /// `(min, max)` over all displayed values, if there are any.
    fn display_range(&self, reference: Option<usize>) -> Option<(f64, f64)> {
        finite_span(self.displayed(reference))
    }

    /// The displayed value at `(row, col)` in words.
    fn value_text(&self, reference: Option<usize>, row: usize, col: usize) -> String {
        match self.display(reference, row, col) {
            v if v.is_nan() => "no value".to_owned(),
            v => format!("value = {}", statistic(v, 5)),
        }
    }

    /// The scans that have no value at an end of the x range, each with the x
    /// it has values over.
    fn cut_short(&self) -> Option<String> {
        let measured = |v: &f64| !v.is_nan();
        let short: Vec<String> = self
            .labels
            .iter()
            .zip(&self.rows)
            .filter_map(|(label, row)| {
                let first = row.iter().position(measured);
                let last = row.iter().rposition(measured);
                match (first, last) {
                    (Some(0), Some(j)) if j + 1 == row.len() => None,
                    (Some(a), Some(b)) => {
                        Some(format!("{label} ({:.4}–{:.4})", self.x[a], self.x[b]))
                    }
                    _ => Some(format!("{label} (nowhere)")),
                }
            })
            .collect();
        (!short.is_empty()).then(|| {
            format!(
                "no value where a scan was not measured: {}",
                short.join(", ")
            )
        })
    }

    /// Serialize the displayed map as the tab-separated series layout: header
    /// `x-label \t scan names…`, then one line per x with the x value and one
    /// column per scan. This is the BL10C `*_Sub_*.dat` layout, re-openable by
    /// [`parse_series_dat`] and directly importable in OriginPro (first row as
    /// column long names; worksheet → matrix → contour for the image). That the
    /// map is `marked` stands after the x-label, as [`x_heading`]'s note does.
    pub fn to_dat(&self, reference: Option<usize>, marked: bool) -> String {
        let missing = self.displayed(reference).any(f64::is_nan);
        let mut s = x_heading(self.kind.x_label(), missing);
        if marked {
            let _ = write!(s, ", {GROUPS_CHANGED}");
        }
        for l in &self.labels {
            s.push('\t');
            s.push_str(&one_line(l));
        }
        s.push('\n');
        let scan = |i| (0..self.x.len()).map(move |j| self.display(reference, i, j));
        let decimals: Vec<u8> = (0..self.rows.len()).map(|i| decimals(scan(i))).collect();
        for j in 0..self.x.len() {
            let _ = write!(s, "{:.6}", self.x[j]);
            for (i, &decimals) in decimals.iter().enumerate() {
                let v = self.display(reference, i, j);
                let _ = write!(s, "\t{}", statistic(v, decimals));
            }
            s.push('\n');
        }
        s
    }
}

/// `n` evenly spaced values over `[a, b]` (`n ≥ 2`), the last one `b` itself.
fn linspace(a: f64, b: f64, n: usize) -> Vec<f64> {
    let step = (b - a) / (n - 1) as f64;
    let mut x: Vec<f64> = (0..n).map(|i| a + step * i as f64).collect();
    x[n - 1] = b;
    x
}

/// The scan `(x, y)` on the points of `grid`, NaN at those outside its x.
fn on_grid(grid: &[f64], x: &[f64], y: &[f64]) -> Vec<f64> {
    let measured = finite_span(x.iter().copied());
    let within = |at: &f64| measured.is_some_and(|(first, last)| (first..=last).contains(at));
    grid.iter()
        .zip(interp_linear(grid, x, y))
        .map(|(at, v)| if within(at) { v } else { f64::NAN })
        .collect()
}

/// Whether [`SeriesMap::to_dat`] wrote the series in `text` as a `marked` one.
fn saved_marked(text: &str) -> bool {
    let heading = text.lines().find(|l| !l.trim().is_empty());
    let first = heading.and_then(|l| l.split('\t').next());
    first.is_some_and(|first| first.trim_end().ends_with(GROUPS_CHANGED))
}

/// Parse a BL10C series `.dat` file. Tab-separated header, whitespace-separated
/// numeric rows. Three layouts, dispatched on the header:
///
/// - first cell starts with `R` → RDF: `x` + one column per scan;
/// - first cell starts with `E` and the third repeats it → XANES `(E, μ)`
///   column pairs, one pair per scan, interpolated onto a common grid spanning
///   the first pair's energies (what the original's `_processData` did —
///   except its hard-coded Δμ-vs-first-scan, which the reference control
///   replaces here, and its repeating a scan's end value where the scan has
///   none, which is NaN here);
/// - first cell starts with `E` otherwise → XANES already on one grid
///   (`x` + one column per scan) — the layout [`SeriesMap::to_dat`] writes.
///
/// Rows may be in any order of x: they are sorted, as in every file read. A row
/// without a finite x has no place in the map and is left out.
///
/// Returns the series with the skipped-line count folded into the error when
/// a row cannot be read.
pub fn parse_series_dat(text: &str) -> Result<SeriesMap, String> {
    let mut lines = text.lines().enumerate();
    let (_, header) = lines
        .by_ref()
        .find(|(_, l)| !l.trim().is_empty())
        .ok_or("empty file")?;
    let mut header: Vec<&str> = header.split('\t').map(str::trim).collect();
    // The 10C app writes a tab after the last column name (Results/RDF.dat);
    // drop trailing empty cells so they don't count as a scan column.
    while header.last().is_some_and(|c| c.is_empty()) {
        header.pop();
    }
    if header.len() < 2 {
        return Err("header has no scan columns (expected tab-separated names)".into());
    }
    let first = header[0].to_ascii_uppercase();
    let (kind, paired) = if first.starts_with('R') {
        (SeriesKind::Rdf, false)
    } else if first.starts_with('E') {
        // (E, μ) pairs repeat the energy label at every even position.
        (
            SeriesKind::Xanes,
            header.len() >= 4 && header[2] == header[0],
        )
    } else {
        return Err(format!(
            "unrecognized series header '{}' (expected an R… or E… first column)",
            header[0]
        ));
    };

    let labels: Vec<String> = if paired {
        header
            .iter()
            .skip(1)
            .step_by(2)
            .map(|s| s.to_string())
            .collect()
    } else {
        header[1..].iter().map(|s| s.to_string()).collect()
    };
    let ncols = if paired {
        2 * labels.len()
    } else {
        1 + labels.len()
    };

    // Parse the numeric block: data[r] is one file line.
    let mut data: Vec<Vec<f64>> = Vec::new();
    for (ln, line) in lines {
        if line.trim().is_empty() {
            continue;
        }
        let row: Result<Vec<f64>, _> = line.split_whitespace().map(str::parse::<f64>).collect();
        let row = row.map_err(|e| format!("line {}: {e}", ln + 1))?;
        if row.len() != ncols {
            return Err(format!(
                "line {}: {} values, expected {ncols}",
                ln + 1,
                row.len()
            ));
        }
        data.push(row);
    }
    if data.len() < 2 {
        return Err("no data rows".into());
    }

    // x and the columns measured on it, x rising.
    let block = |columns: std::ops::Range<usize>| {
        let x = columns.start;
        let placed = || data.iter().filter(|r| r[x].is_finite());
        let columns = columns.map(|c| placed().map(|r| r[c]).collect()).collect();
        let read = ColumnFile {
            columns,
            ..Default::default()
        };
        let mut columns = read.sorted_by(0).into_owned().columns;
        (columns.remove(0), columns)
    };

    if !paired {
        let (x, rows) = block(0..ncols);
        if x.len() < 2 {
            return Err(format!("fewer than 2 rows have a value of '{}'", header[0]));
        }
        return Ok(SeriesMap {
            kind,
            x,
            labels,
            rows,
        });
    }

    // Column pairs: common grid over the first pair's energy span, every scan
    // interpolated onto it.
    let pairs: Vec<_> = (0..labels.len()).map(|i| block(2 * i..2 * i + 2)).collect();
    let e0 = &pairs[0].0;
    let (lo, hi) = finite_span(e0.iter().copied())
        .filter(|(lo, hi)| lo < hi)
        .ok_or("the first energy column has no span")?;
    let x = linspace(lo, hi, e0.len());
    let rows: Vec<Vec<f64>> = pairs.iter().map(|(e, y)| on_grid(&x, e, &y[0])).collect();
    Ok(SeriesMap {
        kind,
        x,
        labels,
        rows,
    })
}

/// A map made of groups.
struct FromGroups {
    map: SeriesMap,
    /// The place of each row's group.
    of: Vec<usize>,
    skipped: Skipped,
}

/// The groups that have no row in a map, under the reason.
#[derive(Default)]
struct Skipped(BTreeMap<&'static str, Vec<String>>);

impl Skipped {
    fn add(&mut self, why: &'static str, group: String) {
        self.0.entry(why).or_default().push(group);
    }
}

impl std::fmt::Display for Skipped {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        for (why, groups) in &self.0 {
            write!(f, " Skipped ({why}): {}.", groups.join(", "))?;
        }
        Ok(())
    }
}

/// The spectrum `g` has in a XANES map, the normalized one, or with `use_flat`
/// the flattened one where there is one, and the first and last energy it is
/// measured at; else why it has none.
fn xanes_spectrum(g: &XasGroup, use_flat: bool) -> Result<(&[f64], (f64, f64)), &'static str> {
    let span = finite_span(g.energy.iter().copied())
        .filter(|(first, last)| first < last)
        .ok_or("no data")?;
    let flat = g.flat.as_ref().filter(|_| use_flat);
    match flat.or(g.norm.as_ref()) {
        Some(y) if y.len() == g.energy.len() => Ok((y, span)),
        Some(_) => Err("no data"),
        None => Err("not normalized"),
    }
}

/// Build the XANES map from the loaded groups: the [`xanes_spectrum`] of each
/// interpolated onto `steps` points over `[start, stop]` eV.
fn map_from_groups_xanes(
    groups: &[XasGroup],
    start: f64,
    stop: f64,
    steps: usize,
    use_flat: bool,
) -> Result<FromGroups, String> {
    let mut skipped = Skipped::default();
    let mut spectra = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        match xanes_spectrum(g, use_flat) {
            Ok((y, span)) => spectra.push((i, y, span)),
            Err(why) => skipped.add(why, g.label.clone()),
        }
    }
    if spectra.is_empty() {
        return Err(format!("no loaded group has a normalized μ(E).{skipped}"));
    }
    let span = stop - start;
    if !(span.is_finite() && span > 0.0 && steps >= 2) {
        return Err("energy grid needs stop > start and at least 2 steps".into());
    }
    let x = linspace(start, stop, steps);
    let mut labels = Vec::new();
    let mut rows = Vec::new();
    let mut of = Vec::new();
    for (i, y, (first, last)) in spectra {
        let g = &groups[i];
        let row = on_grid(&x, &g.energy, y);
        if row.iter().all(|v| v.is_nan()) {
            skipped.add(
                "no value on the grid",
                format!("{} ({first:.4}–{last:.4} eV)", g.label),
            );
            continue;
        }
        labels.push(g.label.clone());
        rows.push(row);
        of.push(i);
    }
    if rows.is_empty() {
        return Err(format!("no map from {start} to {stop} eV.{skipped}"));
    }
    Ok(FromGroups {
        map: SeriesMap {
            kind: SeriesKind::Xanes,
            x,
            labels,
            rows,
        },
        of,
        skipped,
    })
}

/// Build the RDF map from the loaded groups: each group's `|χ(R)|` on the
/// first reduced group's R grid (other grids are interpolated onto it).
fn map_from_groups_rdf(groups: &[XasGroup]) -> Result<FromGroups, String> {
    let mut x: Option<Vec<f64>> = None;
    let mut labels = Vec::new();
    let mut rows = Vec::new();
    let mut of = Vec::new();
    let mut skipped = Skipped::default();
    for (i, g) in groups.iter().enumerate() {
        let (r, mag) = match (g.r.as_ref(), g.chir_mag.as_ref()) {
            (Some(r), Some(mag)) if r.len() >= 2 && mag.len() == r.len() => (r, mag),
            _ => {
                skipped.add("no data", g.label.clone());
                continue;
            }
        };
        let grid = x.get_or_insert_with(|| r.clone());
        labels.push(g.label.clone());
        of.push(i);
        if grid == r {
            rows.push(mag.clone());
        } else {
            rows.push(on_grid(grid, r, mag));
        }
    }
    let Some(x) = x else {
        return Err("no loaded group has |χ(R)| — run AUTOBK / reduce first".into());
    };
    Ok(FromGroups {
        map: SeriesMap {
            kind: SeriesKind::Rdf,
            x,
            labels,
            rows,
        },
        of,
        skipped,
    })
}

/// A diverging blue–white–red map for signed (reference-subtracted) values,
/// `t ∈ [0, 1]` with the zero of the data at `t = 0.5`.
fn diverging(t: f64) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let lerp = |a: u8, b: u8, f: f64| (a as f64 + (b as f64 - a as f64) * f).round() as u8;
    let (c0, c1, f) = if t < 0.5 {
        ([33u8, 102, 172], [247u8, 247, 247], t * 2.0)
    } else {
        ([247u8, 247, 247], [178u8, 24, 43], (t - 0.5) * 2.0)
    };
    Color32::from_rgb(
        lerp(c0[0], c1[0], f),
        lerp(c0[1], c1[1], f),
        lerp(c0[2], c1[2], f),
    )
}

/// The map's colour at `t ∈ [0, 1]` of its range: diverging once a reference
/// is subtracted, plasma otherwise, and a grey neither has where there is no
/// value.
fn map_color(signed: bool, t: f64) -> Color32 {
    if t.is_nan() {
        Color32::from_gray(128)
    } else if signed {
        diverging(t)
    } else {
        plasma(t)
    }
}

/// The displayed map as a surface: x across, the value up and the scans in
/// depth, coloured over `[vmin, vmax]` as the 2D map is.
fn map_surface(
    map: &SeriesMap,
    reference: Option<usize>,
    (vmin, vmax): (f64, f64),
) -> Option<(Axes3d, ColormapMesh3D)> {
    let (rows, cols) = (map.rows.len(), map.x.len());
    let (x0, x1) = finite_span(map.x.iter().copied())?;
    let values = (0..rows).flat_map(|i| (0..cols).map(move |j| map.display(reference, i, j)));
    let (y0, y1) = finite_span(values)?;
    let (x_label, y_label) = profile_axis_labels(map.kind, ProfileMode::Scan, reference);
    let axes = Axes3d::new(
        Axis::span(x_label, x0, x1),
        Axis::span(y_label, y0, y1),
        Axis::count("scan #", rows),
    );
    let lut: Vec<[u8; 4]> = (0..256)
        .map(|i| map_color(reference.is_some(), i as f64 / 255.0).to_array())
        .collect();
    let colormap = Colormap::from_colors(&lut, vmin, vmax)?;
    let mesh = grid_surface(
        &axes,
        rows,
        cols,
        |i, j| [map.x[j], map.display(reference, i, j), (i + 1) as f64],
        colormap,
    );
    Some((axes, mesh))
}

/// Which profile a click on the map extracts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProfileMode {
    /// The clicked scan's full curve vs x.
    Scan,
    /// The clicked x position's value across the series (vs scan number).
    Trace,
}

/// What a peak fit was asked for: the profile (mode, map cell, reference) and
/// the most peaks.
#[derive(Clone, PartialEq)]
struct FitOf {
    mode: ProfileMode,
    scan: usize,
    point: usize,
    reference: Option<usize>,
    max_peaks: usize,
}

/// A peak fit of one extracted profile.
#[derive(Clone)]
struct ProfileFit {
    x: Vec<f64>,
    fit: crate::peakfit::PeakFit,
}

/// What a map of groups was built on.
#[derive(Clone)]
struct BuiltOn {
    /// These two are of a XANES map.
    flat: bool,
    grid: Grid,
    /// The groups with a row or a say in the grid.
    used: Vec<Input>,
    /// The others there were.
    skipped: Vec<Input>,
}

/// What a map was made from.
#[derive(Clone)]
enum Source {
    Groups(BuiltOn),
    /// A series file, which says whether the map in it was marked.
    File {
        marked: bool,
    },
}

/// A map on screen, with what was picked on it and drawn from it.
#[derive(Clone)]
struct MapView {
    map: SeriesMap,
    source: Source,
    /// Reference scan (row index) subtracted from every row, if any.
    reference: Option<usize>,
    /// The clicked map cell `(row, col)` the profile follows.
    sel: Option<(usize, usize)>,
    /// What the last "Fit peaks" found, or why nothing.
    fit: Said<FitOf, Result<ProfileFit, String>>,
    /// `None` when the map's rendering is stale: the next frame rebuilds this
    /// texture and the 3D surface together.
    texture: Option<egui::TextureHandle>,
}

impl Computed for MapView {
    fn used(&self) -> Vec<&Input> {
        self.built().map_or(&[][..], |b| &b.used).iter().collect()
    }

    fn skipped(&self) -> Vec<&Input> {
        self.built()
            .map_or(&[][..], |b| &b.skipped)
            .iter()
            .collect()
    }

    fn read_marked(&self) -> bool {
        matches!(self.source, Source::File { marked: true })
    }
}

impl MapView {
    fn new(map: SeriesMap, source: Source) -> Self {
        Self {
            map,
            source,
            reference: None,
            sel: None,
            fit: Said::default(),
            texture: None,
        }
    }

    fn built(&self) -> Option<&BuiltOn> {
        match &self.source {
            Source::Groups(built) => Some(built),
            Source::File { .. } => None,
        }
    }

    /// What the map is of.
    fn title(&self) -> String {
        let kind = match self.map.kind {
            SeriesKind::Xanes => "XANES",
            SeriesKind::Rdf => "RDF",
        };
        match (self.map.kind, self.built().map(|b| b.flat)) {
            (SeriesKind::Xanes, Some(true)) => format!("{kind} map (flat)"),
            (SeriesKind::Xanes, Some(false)) => format!("{kind} map (norm)"),
            _ => format!("{kind} map"),
        }
    }

    /// Write the displayed map to `path`. Returns the line that says so.
    fn save(&self, since: &Since, path: &Path) -> Result<String, String> {
        let dat = self.map.to_dat(self.reference, !since.is_current());
        crate::outputs::write_named(path, &dat)
            .map(|()| format!("Saved {}{}.", path.display(), since.tail()))
            .map_err(|e| format!("save {}: {e}", path.display()))
    }

    /// Select map cell `c = (scan row, x column)` — what a click or drag on
    /// the map lands on. Returns whether the selection moved.
    fn select(&mut self, c: (usize, usize)) -> bool {
        self.sel.replace(c) != Some(c)
    }

    /// The displayed profile — `(x, y, legend)` — for the current selection
    /// and reference; `None` without a clicked cell. The axis labels are not
    /// part of it: they come from [`profile_axis_labels`], which needs no
    /// selection.
    fn profile_xy(&self, mode: ProfileMode) -> Option<(Vec<f64>, Vec<f64>, String)> {
        let map = &self.map;
        let (i, j) = self.sel?;
        Some(match mode {
            ProfileMode::Scan => {
                let y = (0..map.x.len())
                    .map(|c| map.display(self.reference, i, c))
                    .collect();
                (map.x.clone(), y, map.labels[i].clone())
            }
            ProfileMode::Trace => {
                let xs = (1..=map.rows.len()).map(|n| n as f64).collect();
                let y = (0..map.rows.len())
                    .map(|r| map.display(self.reference, r, j))
                    .collect();
                (xs, y, format!("x = {:.4}", map.x[j]))
            }
        })
    }

    /// The peak fit made for exactly the profile now shown, if any.
    fn current_fit(
        &self,
        mode: ProfileMode,
        max_peaks: usize,
    ) -> Option<&Result<ProfileFit, String>> {
        self.fit.get(&self.fit_of(mode, max_peaks)?)
    }

    fn fit_of(&self, mode: ProfileMode, max_peaks: usize) -> Option<FitOf> {
        let (scan, point) = self.sel?;
        Some(FitOf {
            mode,
            scan,
            point,
            reference: self.reference,
            max_peaks,
        })
    }

    /// "Fit peaks": fit the shown profile (up to `max_peaks` Gaussians on a
    /// linear background). Nothing without a clicked cell.
    fn fit_profile(&mut self, mode: ProfileMode, max_peaks: usize) {
        let (Some(of), Some((x, y, _))) = (self.fit_of(mode, max_peaks), self.profile_xy(mode))
        else {
            return;
        };
        let measured = x.into_iter().zip(y).filter(|(_, y)| !y.is_nan());
        let (x, y): (Vec<f64>, Vec<f64>) = measured.unzip();
        let fit = crate::peakfit::fit_area_gaussians(&x, &y, max_peaks);
        self.fit = Said::new(of, fit.map(|fit| ProfileFit { x, fit }));
    }
}

/// The values of a peak fit, a line each.
fn told(fit: &crate::peakfit::PeakFit) -> String {
    let mut text = String::new();
    for (i, p) in fit.peaks.iter().enumerate() {
        let told = |v, err: Option<f64>| {
            let (v, err) = value_and_error(v, err, 4);
            format!("{v} ± {err}")
        };
        let _ = writeln!(
            text,
            "{}: x = {}\n   FWHM = {}\n   area = {}",
            i + 1,
            told(p.center, p.center_err),
            told(p.fwhm, p.fwhm_err),
            told(p.area, p.area_err)
        );
    }
    let chi2 = fit.chi2_reduced.map(|v| format!("{v:.3e}"));
    let _ = write!(
        text,
        "background = {} + {}·x\nred. χ² = {}",
        statistic(fit.offset, 4),
        statistic(fit.slope, 4),
        chi2.as_deref().unwrap_or("—")
    );
    text
}

/// What the In-situ window needs the app to do this frame.
pub enum InsituAction {
    /// Re-run AUTOBK with the current Autobk-tab parameters (the same run
    /// Autobk Start does — those parameters live on the app, not here), then
    /// rebuild the map from the re-reduced groups.
    ReduceAndBuild,
}

/// The energies a XANES map is built on. An end or a point count typed, or
/// given over MCP, stays; one that is `None` is the loaded groups' own, by
/// [`seeded_grid`].
#[derive(Clone, Copy, Default, PartialEq)]
struct Grid {
    start: Option<f64>,
    stop: Option<f64>,
    steps: Option<usize>,
}

impl Grid {
    /// `(start, stop, steps)` for a map of `groups`.
    fn of<'a>(
        &self,
        groups: impl IntoIterator<Item = &'a XasGroup>,
        use_flat: bool,
    ) -> (f64, f64, usize) {
        let (start, stop, steps) = seeded_grid(groups, use_flat).unwrap_or_default();
        (
            self.start.unwrap_or(start),
            self.stop.unwrap_or(stop),
            self.steps.unwrap_or(steps),
        )
    }
}

/// The In-situ map window.
pub struct InsituWindow {
    pub open: bool,
    view: Kept<MapView>,
    /// Channel for "Build from loaded groups".
    channel: SeriesKind,
    /// XANES rows from the flattened spectrum (`flat`, falling back to `norm`)
    /// rather than the plain normalized one. Off by default: the legacy BL10C
    /// XANES.dat export is plain `norm`, and the XANES tool's own norm/flat
    /// choice starts on norm too.
    xanes_flat: bool,
    grid: Grid,
    autoscale: bool,
    vmin: f64,
    vmax: f64,
    /// How far a drag by one point moves them, by the size of the map.
    limit_step: f64,
    profile: ProfileMode,
    /// Draw the white selection line on the map.
    show_marker: bool,
    /// Upper bound on the Gaussians "Fit peaks" estimates.
    fit_max_peaks: usize,
    plot: crate::plot::Plot,
    plot_dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
    /// Show the map as a 3D surface instead of the image.
    view3d: bool,
    scene: Scene3d,
    /// How the last map built or opened, or the last save, went, held on the
    /// groups it speaks of.
    status: Held<String>,
    /// Why the last build from the groups gave no map.
    failed: Said<Settings, Held<String>>,
}

impl Work for InsituWindow {
    /// A map of a file is still on the disk.
    fn work(&self, groups: &Groups) -> Vec<Made> {
        let view = self.view.get(groups).map(|(view, _)| view);
        let built = view.and_then(MapView::built);
        let map = built.map(|_| Made::One("the in-situ map"));
        let fit = view.and_then(|view| view.fit.held()?.as_ref().ok());
        let fit = fit.map(|_| Made::One("the peak fit of an in-situ profile"));
        map.into_iter().chain(fit).collect()
    }
}

impl InsituWindow {
    /// The profile plot under the map, for gestures made without the pointer
    /// (MCP `graph`); without a map there is none.
    pub fn plot_mut(&mut self, groups: &Groups) -> Result<&mut crate::plot::Plot, String> {
        match self.view.get(groups) {
            Some(_) => Ok(&mut self.plot),
            None => Err("insitu_map shows no map, and so no profile — `insitu_map` builds one or opens a `file`".to_owned()),
        }
    }

    /// Build the window with its own profile plot (`PlotId` 8) and 3D scene
    /// (`Scene3dId` 3).
    pub fn new(render_state: &RenderState) -> Self {
        let mut plot = crate::plot::Plot::new(render_state, 8);
        plot.set_graph_title("Profile");
        plot.set_empty_hint("Click or drag the map to extract a profile.");
        Self {
            open: false,
            view: Kept::default(),
            channel: SeriesKind::Rdf,
            xanes_flat: false,
            grid: Grid::default(),
            autoscale: true,
            vmin: 0.0,
            vmax: 1.0,
            limit_step: 1.0 / LIMIT_STEPS,
            profile: ProfileMode::Scan,
            show_marker: true,
            fit_max_peaks: 5,
            plot,
            plot_dirty: false,
            drawn: 0,
            view3d: false,
            scene: Scene3d::new(render_state, 3),
            status: Held::default(),
            failed: Said::default(),
        }
    }

    /// Put a map built or opened on screen.
    fn set_map(&mut self, b: Built) {
        if let Some(&BuiltOn { flat, grid, .. }) = b.view.built() {
            (self.channel, self.xanes_flat, self.grid) = (b.view.map.kind, flat, grid);
        }
        self.view = Kept::new(b.view);
        self.status = b.status;
        self.failed = Said::default();
        self.plot_dirty = true;
    }

    /// Apply one `insitu_map` MCP call against the loaded groups: build the map
    /// (from a series file or the groups), optionally set the reference and
    /// save the displayed map, and open the window. Returns the report line.
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        args: &crate::mcp::InsituMapArgs,
    ) -> Result<String, String> {
        let call = self.check_mcp(groups, args)?;
        let built = call
            .built
            .as_ref()
            .and_then(|b| b.status.get(groups).cloned());
        if let Some(b) = call.built {
            self.set_map(b);
        }
        let Some((view, since)) = self.view.get_mut(groups) else {
            return Err("no map".to_owned());
        };
        if let Some(r) = call.reference {
            view.reference = Some(r);
            view.texture = None;
            self.plot_dirty = true;
        }
        if let Some(c) = call.cell {
            self.plot_dirty |= view.select(c);
        }
        let map = &view.map;
        let mut report = format!(
            "{}: {} scan(s) × {} point(s), x {:.4}–{:.4}",
            view.title(),
            map.labels.len(),
            map.x.len(),
            map.x.first().copied().unwrap_or(0.0),
            map.x.last().copied().unwrap_or(0.0),
        );
        if let Some((lo, hi)) = map.display_range(view.reference) {
            let (lo, hi) = (statistic(lo, 4), statistic(hi, 4));
            let _ = write!(report, ", value {lo}–{hi}");
        }
        if let Some(short) = map.cut_short() {
            let _ = write!(report, ", {short}");
        }
        if let Some(r) = view.reference {
            let _ = write!(report, ", reference scan {} ({})", r + 1, map.labels[r]);
        }
        if let Some((i, j)) = view.sel {
            let _ = write!(
                report,
                "; selected scan {} ({}), x = {:.4}, {}",
                i + 1,
                map.labels[i],
                map.x[j],
                map.value_text(view.reference, i, j)
            );
        }
        report.push_str(&since.tail());
        let saved = (args.save.as_ref()).map(|path| (path, view.save(&since, path)));
        if let Some((path, Ok(_))) = &saved {
            let _ = write!(report, "; wrote {}", path.display());
        }
        if let Some(built) = built {
            let _ = write!(report, " [{built}]");
        }
        self.open = true;
        // Shown as the window's own Save shows its outcome.
        if let Some((_, saved)) = saved {
            let (Ok(line) | Err(line)) = saved.clone();
            self.status = Held::new(line, Vec::new());
            saved.map_err(|e| format!("{e}\n{report}"))?;
        }
        Ok(report)
    }

    /// Every argument of an `insitu_map` call checked, the window left as it
    /// is: the map it builds, and the reference and cell it picks on the map
    /// then shown.
    fn check_mcp(
        &self,
        groups: &Groups,
        args: &crate::mcp::InsituMapArgs,
    ) -> Result<InsituCall, String> {
        let channel = match args
            .channel
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            None => None,
            Some("rdf") => Some(SeriesKind::Rdf),
            Some("xanes") => Some(SeriesKind::Xanes),
            Some(other) => return Err(format!("unknown channel '{other}' (rdf or xanes)")),
        };
        if let Some(p) = &args.save {
            p.check_save()?;
        }
        let e_steps = E_STEPS.check_opt(&args.e_steps)?;
        let e_start = free(&args.e_start, "the grid's ends take any energy");
        let e_stop = free(&args.e_stop, "the grid's ends take any energy");
        let grid_given =
            e_start.is_some() || e_stop.is_some() || e_steps.is_some() || args.flat.is_some();
        if grid_given && (channel != Some(SeriesKind::Xanes) || args.file.is_some()) {
            return Err(
                "e_start, e_stop, e_steps and flat set the grid a XANES map is built on: \
                 give channel \"xanes\" and no file"
                    .to_owned(),
            );
        }
        let built = if let Some(file) = &args.file {
            let text =
                std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
            Some(Built::opened(
                parse_series_dat(&text)?,
                saved_marked(&text),
                file,
            ))
        } else if channel.is_some() || self.view.get(groups).is_none() {
            // A call that names no map (no `channel` / `file`) acts on the shown
            // one — rebuilding would drop its reference and selection.
            let channel = channel.unwrap_or(self.channel);
            let grid = Grid {
                start: e_start.or(self.grid.start),
                stop: e_stop.or(self.grid.stop),
                steps: e_steps.or(self.grid.steps),
            };
            let flat = args.flat.unwrap_or(self.xanes_flat);
            Some(build_map(groups, (channel, flat, grid))?)
        } else {
            None
        };
        let shown = match &built {
            Some(b) => Some(&b.view),
            None => self.view.get(groups).map(|(view, _)| view),
        };
        let Some(MapView { map, sel, .. }) = shown else {
            return Err("no map".to_owned());
        };
        let (n, m) = (map.labels.len(), map.x.len());
        let reference = Limit::new("reference", 1..=n)
            .check_opt(&args.reference)?
            .map(|r| r - 1);
        let cell = if args.scan.is_some() || args.x.is_some() {
            if n == 0 || m == 0 {
                return Err("the map is empty".to_owned());
            }
            let (ci, cj) = sel.unwrap_or((0, 0));
            let i = match Limit::new("scan", 1..=n).check_opt(&args.scan)? {
                Some(s) => s - 1,
                None => ci.min(n - 1),
            };
            let j = match free(&args.x, "the nearest point is picked") {
                Some(x) => map
                    .x
                    .iter()
                    .enumerate()
                    .min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()))
                    .map_or(0, |(j, _)| j),
                None => cj.min(m - 1),
            };
            Some((i, j))
        } else {
            None
        };
        Ok(InsituCall {
            built,
            reference,
            cell,
        })
    }

    /// Build the map from the loaded groups with the current channel settings.
    /// A failure keeps the map shown and says why under the settings.
    pub(crate) fn build_from_groups(&mut self, groups: &Groups) {
        let settings = self.settings();
        match build_map(groups, settings) {
            Ok(b) => self.set_map(b),
            Err(e) => self.failed = Said::new(settings, Held::new(e, all_of(groups))),
        }
    }

    fn settings(&self) -> Settings {
        (self.channel, self.xanes_flat, self.grid)
    }

    /// Render the window over `groups`. Returns
    /// [`InsituAction::ReduceAndBuild`] when the user asks for a re-reduce:
    /// the reduction parameters live on the app's Autobk tab, so the app runs
    /// the reduction and calls [`Self::build_from_groups`] back.
    pub fn show(&mut self, ctx: &egui::Context, groups: &Groups) -> Option<InsituAction> {
        if !self.open {
            return None;
        }
        let mut open = self.open;
        let mut action = None;
        crate::window::detached_panels(
            ctx,
            "insitu",
            "In-situ map (scan series)",
            &mut open,
            [920.0, 640.0],
            |ui| {
                egui::Panel::left("insitu_controls")
                    .resizable(true)
                    .default_size(300.0)
                    .show(ui, |ui| {
                        crate::window::panel_scroll()
                            .show(ui, |ui| action = self.controls(ui, groups));
                    });
                egui::CentralPanel::default().show(ui, |ui| self.map_pane(ui, groups));
            },
        );
        self.open = open;
        action
    }

    fn controls(&mut self, ui: &mut egui::Ui, groups: &Groups) -> Option<InsituAction> {
        let mut action = None;
        ui.heading("In-situ map");
        ui.label("One row per scan in series order (first scan at the top).");

        ui.separator();
        ui.strong("Build from loaded groups");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.channel, SeriesKind::Rdf, "RDF |χ(R)|");
            ui.selectable_value(&mut self.channel, SeriesKind::Xanes, "XANES μ(E)");
        });
        let xanes = self.channel == SeriesKind::Xanes;
        when_some(ui, xanes.then_some(()), |ui, ()| {
            // The same norm/flat choice as the XANES tool's "Array"; the legacy
            // BL10C XANES.dat was plain norm, so a comparison against it wants
            // "norm".
            ui.horizontal(|ui| {
                ui.label("Array:");
                ui.selectable_value(&mut self.xanes_flat, false, "norm");
                ui.selectable_value(&mut self.xanes_flat, true, "flat");
            })
            .response
            .on_hover_text(
                "norm: edge-step normalized μ(E); flat: the flattened spectrum \
                 (post-edge curvature removed), falling back to norm",
            );
            let (mut start, mut stop, mut steps) = self.grid.of(groups.iter(), self.xanes_flat);
            ui.horizontal(|ui| {
                let name = ui.label("Start [eV]");
                let field = ui.add(crate::widgets::number(&mut start).speed(1.0));
                if field.labelled_by(name.id).changed() {
                    self.grid.start = Some(start);
                }
                let name = ui.label("Stop [eV]");
                let field = ui.add(crate::widgets::number(&mut stop).speed(1.0));
                if field.labelled_by(name.id).changed() {
                    self.grid.stop = Some(stop);
                }
            });
            ui.horizontal(|ui| {
                let name = ui.label("Steps");
                let field = ui.add(crate::widgets::bounded(&mut steps, E_STEPS.range));
                if field.labelled_by(name.id).changed() {
                    self.grid.steps = Some(steps);
                }
                if ui
                    .button("From data")
                    .on_hover_text(
                        "Drop what was typed here: the grid is the loaded groups' common \
                         energy range and follows them",
                    )
                    .clicked()
                {
                    self.grid = Grid::default();
                }
            });
        });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!groups.is_empty(), egui::Button::new("Build map"))
                .clicked()
            {
                self.build_from_groups(groups);
            }
            // Parameter changes on the Autobk tab need a re-reduce before the
            // map reflects them; this closes that round-trip in one click.
            if ui
                .add_enabled(!groups.is_empty(), egui::Button::new("Re-reduce & build"))
                .on_hover_text(
                    "Re-run AUTOBK with the current Autobk-tab parameters \
                     (the same run Autobk Start does, χ files included), \
                     then rebuild the map",
                )
                .clicked()
            {
                action = Some(InsituAction::ReduceAndBuild);
            }
        });
        when_some(ui, groups.is_empty().then_some(()), |ui, ()| {
            ui.weak("Load a scan series first (Open data / batch load).")
        });
        let failed = self.failed.get(&self.settings());
        when_some(ui, failed.and_then(|e| e.get(groups)), |ui, e| {
            ui.colored_label(RED, e)
        });

        ui.separator();
        if ui
            .button("Open series file (.dat)…")
            .on_hover_text(
                "A BL10C series file: RDF (x + one column per scan) or \
                 XANES ((E, μ) column pairs)",
            )
            .clicked()
            && let Some(path) = crate::desktop::FileDialog::new()
                .add_filter("series data", &["dat", "txt"])
                .pick_file()
        {
            match std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|text| Ok((parse_series_dat(&text)?, saved_marked(&text))))
            {
                Ok((map, marked)) => self.set_map(Built::opened(map, marked, &path)),
                Err(e) => {
                    self.status = Held::new(format!("{}: {e}", path.display()), Vec::new());
                }
            }
        }

        let Some((view, since)) = self.view.get_mut(groups) else {
            if let Some(status) = self.status.get(groups) {
                ui.separator();
                ui.weak(status);
            }
            return action;
        };
        let map = &view.map;

        ui.separator();
        ui.label(format!(
            "{}: {} scan(s) × {} point(s)",
            view.title(),
            map.labels.len(),
            map.x.len()
        ));
        when_some(ui, map.cut_short(), |ui, short| {
            ui.colored_label(ORANGE, format!("Grey: {short}"))
        });

        let ref_label = match view.reference {
            Some(r) => format!("{}: {}", r + 1, map.labels[r]),
            None => "None".to_owned(),
        };
        let before = view.reference;
        // The label goes first and the combo truncates its text to the width
        // that is left: a combo that fills the row and then a label after it
        // overflows the panel, and a resizable panel grows to its content —
        // every frame, until a long scan name has pushed the map to a sliver.
        ui.horizontal(|ui| {
            let name = ui.label("Reference (subtract)");
            egui::ComboBox::from_id_salt("insitu_reference")
                .selected_text(ref_label)
                .truncate()
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut view.reference, None, "None");
                    for (i, l) in map.labels.iter().enumerate() {
                        ui.selectable_value(
                            &mut view.reference,
                            Some(i),
                            format!("{}: {l}", i + 1),
                        );
                    }
                })
                .response
                .labelled_by(name.id);
        });
        if view.reference != before {
            view.texture = None;
            self.plot_dirty = true;
        }

        ui.horizontal(|ui| {
            if ui.checkbox(&mut self.autoscale, "Autoscale").changed() {
                view.texture = None;
            }
            let lo = ui.add_enabled(
                !self.autoscale,
                crate::widgets::number(&mut self.vmin)
                    .speed(self.limit_step)
                    .prefix("min "),
            );
            let hi = ui.add_enabled(
                !self.autoscale,
                crate::widgets::number(&mut self.vmax)
                    .speed(self.limit_step)
                    .prefix("max "),
            );
            if lo.changed() || hi.changed() {
                view.texture = None;
            }
        });

        ui.horizontal(|ui| {
            ui.label("Profile");
            let before = self.profile;
            ui.selectable_value(&mut self.profile, ProfileMode::Scan, "Scan curve");
            ui.selectable_value(&mut self.profile, ProfileMode::Trace, "Time trace");
            if self.profile != before {
                self.plot_dirty = true;
            }
            ui.checkbox(&mut self.show_marker, "Marker")
                .on_hover_text("Show the profiled line on the map");
        });
        // The BL10C ScanWindow "Simple Fit" on the profile: Gaussians (area
        // form) on a linear background, peaks estimated from the curve.
        ui.horizontal(|ui| {
            if ui
                .add_enabled(view.sel.is_some(), egui::Button::new("Fit peaks"))
                .on_hover_text(
                    "Fit the profile with up to this many Gaussians on a linear \
                     background (PyMca Simple Fit: Area Gaussians + Linear)",
                )
                .clicked()
            {
                view.fit_profile(self.profile, self.fit_max_peaks);
                self.plot_dirty = true;
            }
            let field = ui.add(crate::widgets::bounded(
                &mut self.fit_max_peaks,
                FIT_PEAKS.range,
            ));
            let name = ui.label("peaks max");
            self.plot_dirty |= field.labelled_by(name.id).changed();
        });
        let fit = view.current_fit(self.profile, self.fit_max_peaks);
        when_some(ui, fit, |ui, fit| {
            let f = match fit {
                Ok(f) => f,
                Err(e) => {
                    ui.colored_label(RED, format!("Fit failed: {e}"));
                    return;
                }
            };
            ui.label(format!(
                "Fitted {} Gaussian(s) on a linear background.",
                f.fit.peaks.len()
            ));
            ui.monospace(told(&f.fit));
            if let Some(note) = f.fit.note() {
                ui.colored_label(ORANGE, note);
            }
        });

        ui.separator();
        if ui
            .button("Save map (.dat, Origin-ready)…")
            .on_hover_text(
                "Tab-separated matrix of the displayed values: x in the first \
                 column, one named column per scan — imports into OriginPro \
                 (first row = long names) and re-opens here",
            )
            .clicked()
            && let Some(path) = crate::desktop::FileDialog::new()
                .set_file_name("insitu_map.dat")
                .save_file()
        {
            let (Ok(line) | Err(line)) = view.save(&since, &path);
            self.status = Held::new(line, Vec::new());
        }
        if let Some(status) = self.status.get(groups) {
            ui.weak(status);
        }
        action
    }

    /// The central pane: the map, as a clickable image or a 3D surface, above
    /// the profile plot.
    fn map_pane(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        self.plot_dirty |= groups.written_since(&mut self.drawn);
        let Some((view, since)) = self.view.get_mut(groups) else {
            ui.weak("Build a map from the loaded groups, or open a series .dat file.");
            return;
        };
        show_mark(ui, &since);
        let map = &view.map;

        // (Re)build the heatmap texture and the 3D surface when the data,
        // reference, or scale changed. Autoscale writes the realized range
        // back into vmin/vmax so the manual fields start from it.
        if view.texture.is_none() {
            let signed = view.reference.is_some();
            let (mut lo, mut hi) = map.display_range(view.reference).unwrap_or((0.0, 1.0));
            if signed {
                // Signed Δ map: symmetric range so zero sits on white.
                hi = lo.abs().max(hi.abs()).max(f64::MIN_POSITIVE);
                lo = -hi;
            }
            self.limit_step = crate::widgets::extent([lo, hi]).unwrap_or(1.0) / LIMIT_STEPS;
            if self.autoscale {
                self.vmin = lo;
                self.vmax = hi;
            }
            let span = (self.vmax - self.vmin).max(f64::MIN_POSITIVE);
            let (cols, rows) = (map.x.len(), map.rows.len());
            // The GPU takes no wider or taller picture; the map's own points
            // are read back for the pointer and the profiles.
            let side = ui.input(|i| i.max_texture_side);
            let (w, h) = (cols.min(side), rows.min(side));
            let mut pixels = Vec::with_capacity(w * h);
            for i in (0..h).map(|i| i * rows / h) {
                for j in (0..w).map(|j| j * cols / w) {
                    let t = (map.display(view.reference, i, j) - self.vmin) / span;
                    pixels.push(map_color(signed, t));
                }
            }
            let image = egui::ColorImage::new([w, h], pixels);
            view.texture = Some(ui.ctx().load_texture(
                "insitu_map",
                image,
                egui::TextureOptions::LINEAR,
            ));
            match map_surface(map, view.reference, (self.vmin, self.vmax)) {
                Some((axes, mesh)) => self.scene.set_content(&axes, |s| {
                    s.add_item(mesh);
                }),
                None => self.scene.clear(),
            }
        }

        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.view3d, false, "2D map");
            ui.selectable_value(&mut self.view3d, true, "3D surface");
        });
        let w = ui.available_width().clamp(200.0, 1200.0);
        let img_h = (ui.available_height() * 0.5).clamp(120.0, 420.0);
        keyed_row(ui, self.view3d, |ui| {
            if self.view3d {
                ui.allocate_ui(egui::vec2(w, img_h), |ui| self.scene.show(ui));
                return;
            }
            let map = &view.map;
            let axis = format!(
                "{}: {:.3} … {:.3}   (scan 1 at the top, scan {} at the bottom)",
                map.kind.x_label(),
                map.x.first().copied().unwrap_or(0.0),
                map.x.last().copied().unwrap_or(0.0),
                map.rows.len(),
            );

            let tex = view.texture.as_ref().expect("texture was just built");
            let resp = ui.add(
                egui::Image::new(tex)
                    .fit_to_exact_size(egui::vec2(w, img_h))
                    .maintain_aspect_ratio(false)
                    .sense(egui::Sense::click_and_drag()),
            );

            // Map a pointer position to the nearest (row, col) cell. A drag can
            // leave the image, so both axes clamp (a negative cast saturates to 0).
            let rect = resp.rect;
            let (nrows, ncols) = (map.rows.len(), map.x.len());
            let cell_at = move |pos: egui::Pos2| {
                let rel = pos - rect.min;
                let col = ((rel.x / rect.width()) * ncols as f32) as usize;
                let row = ((rel.y / rect.height()) * nrows as f32) as usize;
                (row.min(nrows - 1), col.min(ncols - 1))
            };
            let cell = resp.hover_pos().map(cell_at);
            match cell {
                Some((i, j)) => ui.weak(format!(
                    "{axis}   |   scan {} ({}), x = {:.4}, {}",
                    i + 1,
                    map.labels[i],
                    map.x[j],
                    map.value_text(view.reference, i, j),
                )),
                None => ui.weak(axis),
            };
            // drag_stopped so the release position wins even when the final
            // motion and the release arrive in the same frame.
            if (resp.clicked() || resp.dragged() || resp.drag_stopped())
                && let Some(pos) = resp.interact_pointer_pos()
            {
                self.plot_dirty |= view.select(cell_at(pos));
            }

            // Mark the profiled line on the map (on a dark underlay so it reads on
            // bright cells), so the plot below is tied to a visible, draggable
            // position: the selected scan row, or the selected x column in Trace.
            if self.show_marker
                && let Some((i, j)) = view.sel
            {
                let p = ui.painter_at(rect);
                let under = egui::Stroke::new(3.0, egui::Color32::from_black_alpha(140));
                let over = egui::Stroke::new(1.0, egui::Color32::WHITE);
                match self.profile {
                    ProfileMode::Scan => {
                        let y = rect.top() + (i as f32 + 0.5) / nrows as f32 * rect.height();
                        p.hline(rect.x_range(), y, under);
                        p.hline(rect.x_range(), y, over);
                    }
                    ProfileMode::Trace => {
                        let x = rect.left() + (j as f32 + 0.5) / ncols as f32 * rect.width();
                        p.vline(x, rect.y_range(), under);
                        p.vline(x, rect.y_range(), over);
                    }
                }
            }
        });

        ui.separator();
        if self.plot_dirty {
            self.rebuild_profile(groups);
            self.plot_dirty = false;
        }
        crate::plot::show(&mut self.plot, ui);
    }

    /// Rebuild the profile plot from the current selection. The axis labels are
    /// written on every rebuild, before the curve, so they follow the current
    /// map and mode even when nothing is selected: `set_map` clears the
    /// selection, and `Plot::clear` keeps the graph labels, so a map switch used
    /// to leave the previous map's x label ("R (angstrom)") on an empty plot.
    fn rebuild_profile(&mut self, groups: &Groups) {
        self.plot.clear();
        let Some((view, since)) = self.view.get(groups) else {
            return;
        };
        self.plot.set_graph_title(since.titled("Profile"));
        let (x_label, y_label) = profile_axis_labels(view.map.kind, self.profile, view.reference);
        self.plot.set_graph_x_label(x_label);
        self.plot.set_graph_y_label(y_label, YAxis::Left);
        let Some((x, y, legend)) = view.profile_xy(self.profile) else {
            return;
        };
        self.plot.add_curve_with_legend(&x, &y, BLUE, legend);
        if let Some(Ok(f)) = view.current_fit(self.profile, self.fit_max_peaks) {
            let legend = format!("fit: {} Gaussian(s) + linear", f.fit.peaks.len());
            self.plot
                .add_curve_with_legend(&f.x, &f.fit.model, RED, legend);
        }
    }
}

/// The profile plot's `(x label, y label)` for a map of `kind` shown in `mode`
/// with `reference` subtracted or not. A function of that state alone — not of
/// the selection — so the labels are right on an empty plot too.
fn profile_axis_labels(
    kind: SeriesKind,
    mode: ProfileMode,
    reference: Option<usize>,
) -> (&'static str, &'static str) {
    let x = match mode {
        ProfileMode::Scan => kind.x_label(),
        ProfileMode::Trace => "scan #",
    };
    let y = if reference.is_some() {
        "Δ value"
    } else {
        "value"
    };
    (x, y)
}

/// The XANES grid seeded from those of `groups` with a [`xanes_spectrum`]: the
/// intersection of their energy ranges, sampled at the largest group's point
/// count; `None` where there is none.
fn seeded_grid<'a>(
    groups: impl IntoIterator<Item = &'a XasGroup>,
    use_flat: bool,
) -> Option<(f64, f64, usize)> {
    let mapped: Vec<(usize, (f64, f64))> = groups
        .into_iter()
        .filter_map(|g| Some((g.energy.len(), xanes_spectrum(g, use_flat).ok()?.1)))
        .collect();
    let steps = mapped.iter().map(|&(n, _)| n).max()?;
    let spans = || mapped.iter().map(|&(_, span)| span);
    let mut start = spans().map(|(lo, _)| lo).fold(f64::NEG_INFINITY, f64::max);
    let mut stop = spans().map(|(_, hi)| hi).fold(f64::INFINITY, f64::min);
    if stop <= start {
        // Disjoint ranges: fall back to the union so the fields stay usable.
        (start, stop) = finite_span(spans().flat_map(|(lo, hi)| [lo, hi]))?;
    }
    Some((start, stop, steps.clamp(50, 2000)))
}

/// Every loaded group, for what is told of all of them: a map is built of those
/// it can take.
fn all_of(groups: &Groups) -> Vec<Stamp> {
    groups.stamps(0..groups.len())
}

/// What a map of groups is built on: the channel and, for XANES, whether of the
/// flattened spectra and the grid.
type Settings = (SeriesKind, bool, Grid);

fn build_map(groups: &Groups, settings: Settings) -> Result<Built, String> {
    let (channel, flat, grid) = settings;
    let FromGroups { map, of, skipped } = match channel {
        SeriesKind::Xanes => {
            let (start, stop, steps) = grid.of(groups.iter(), flat);
            map_from_groups_xanes(groups, start, stop, steps, flat)
        }
        SeriesKind::Rdf => map_from_groups_rdf(groups),
    }?;
    let status = format!("Built from {} group(s).{skipped}", map.rows.len());
    let of_rows = of.iter().map(|&i| &groups[i]);
    let others_seed =
        channel == SeriesKind::Xanes && grid.of(of_rows, flat) != grid.of(groups.iter(), flat);
    let (used, left_out): (Vec<_>, Vec<_>) = (0..groups.len()).partition(|i| {
        of.binary_search(i).is_ok() || others_seed && xanes_spectrum(&groups[*i], flat).is_ok()
    });
    let built = BuiltOn {
        flat,
        grid,
        used: groups.inputs(&used),
        skipped: groups.inputs(&left_out),
    };
    Ok(Built {
        view: MapView::new(map, Source::Groups(built)),
        status: Held::new(status, all_of(groups)),
    })
}

/// An `insitu_map` call checked by [`InsituWindow::check_mcp`].
struct InsituCall {
    built: Option<Built>,
    reference: Option<usize>,
    cell: Option<(usize, usize)>,
}

/// A map to put on screen and the line saying what was done.
struct Built {
    view: MapView,
    status: Held<String>,
}

impl Built {
    /// The series of the file at `path`, which is of no group.
    fn opened(map: SeriesMap, marked: bool, path: &Path) -> Self {
        let line = format!("Opened {}: {} scan(s).", path.display(), map.labels.len());
        Self {
            view: MapView::new(map, Source::File { marked }),
            status: Held::new(line, Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a peak fit does not define has a dash.
    #[test]
    fn a_peak_fit_tells_what_it_does_not_define_with_a_dash() {
        use crate::peakfit::{Peak, PeakFit};
        let fit = |err, chi2_reduced| PeakFit {
            peaks: vec![Peak {
                center: 3.5,
                fwhm: 1.25,
                area: 2.0,
                center_err: err,
                fwhm_err: err,
                area_err: err,
            }],
            offset: 1.0,
            slope: 0.5,
            model: Vec::new(),
            chi2_reduced,
            gave_up: None,
        };
        assert_eq!(
            told(&fit(Some(0.01), Some(0.002))),
            "1: x = 3.5000 ± 0.0100\n   FWHM = 1.2500 ± 0.0100\n   area = 2.0000 ± 0.0100\n\
             background = 1.0000 + 0.5000·x\nred. χ² = 2.000e-3"
        );
        assert_eq!(
            told(&fit(None, None)),
            "1: x = 3.5000 ± —\n   FWHM = 1.2500 ± —\n   area = 2.0000 ± —\n\
             background = 1.0000 + 0.5000·x\nred. χ² = —"
        );
    }

    /// Boundaries of the label rule: the x label follows the map kind in Scan
    /// mode and is the scan index in Trace mode; the y label follows the
    /// reference. None of it takes a selection, which is what lets a map switch
    /// (selection cleared) relabel the empty plot.
    #[test]
    fn profile_axis_labels_follow_kind_mode_and_reference() {
        assert_eq!(
            profile_axis_labels(SeriesKind::Rdf, ProfileMode::Scan, None),
            ("R (angstrom)", "value")
        );
        assert_eq!(
            profile_axis_labels(SeriesKind::Xanes, ProfileMode::Scan, None),
            ("Energy (eV)", "value")
        );
        assert_eq!(
            profile_axis_labels(SeriesKind::Xanes, ProfileMode::Trace, None),
            ("scan #", "value")
        );
        assert_eq!(
            profile_axis_labels(SeriesKind::Rdf, ProfileMode::Scan, Some(0)),
            ("R (angstrom)", "Δ value")
        );
    }

    #[test]
    fn parses_rdf_series_layout() {
        let text = "R (angstrom)\ta_000\ta_001\n\
                    0\t0.1\t0.2\n\
                    0.5\t0.3\t0.4\n\
                    1.0\t0.5\t0.6\n";
        let m = parse_series_dat(text).expect("rdf");
        assert!(matches!(m.kind, SeriesKind::Rdf));
        assert_eq!(m.labels, vec!["a_000", "a_001"]);
        assert_eq!(m.x, vec![0.0, 0.5, 1.0]);
        assert_eq!(m.rows[0], vec![0.1, 0.3, 0.5]);
        assert_eq!(m.rows[1], vec![0.2, 0.4, 0.6]);
    }

    #[test]
    fn parses_header_with_trailing_tab_and_crlf() {
        // The 10C app's Results/RDF.dat ends the header with "\t\r\n".
        let text = "R (angstrom)\ta_000\ta_001\t\r\n\
                    0\t0.1\t0.2\r\n\
                    0.5\t0.3\t0.4\r\n";
        let m = parse_series_dat(text).expect("trailing tab header");
        assert_eq!(m.labels, vec!["a_000", "a_001"]);
        assert_eq!(m.rows[1], vec![0.2, 0.4]);
    }

    #[test]
    fn parses_xanes_pair_layout_onto_common_grid() {
        // Two scans on slightly different energy grids (the beamline reality):
        // the common grid spans the FIRST pair's energies.
        let text = "Energy (eV)\ts0\tEnergy (eV)\ts1\n\
                    6339.0\t1.0\t6339.5\t2.0\n\
                    6341.0\t2.0\t6341.5\t3.0\n\
                    6343.0\t3.0\t6343.5\t4.0\n";
        let m = parse_series_dat(text).expect("xanes pairs");
        assert!(matches!(m.kind, SeriesKind::Xanes));
        assert_eq!(m.labels, vec!["s0", "s1"]);
        assert_eq!(m.x, vec![6339.0, 6341.0, 6343.0]);
        // Scan 0 lands exactly on its own grid.
        assert_eq!(m.rows[0], vec![1.0, 2.0, 3.0]);
        // Scan 1 is linear in E, so interpolation reproduces the line, and
        // begins above the grid's first point.
        assert!(m.rows[1][0].is_nan());
        assert_eq!(m.rows[1][1..], [2.75, 3.75]);
    }

    #[test]
    fn a_series_scanned_down_opens_as_the_one_scanned_up() {
        let same = |up: &str, others: &[&str]| {
            let up = parse_series_dat(up).expect("up");
            assert!(up.x.is_sorted());
            for other in others {
                let m = parse_series_dat(other).expect("any order");
                assert_eq!((&m.x, &m.labels), (&up.x, &up.labels));
                assert_eq!(m.to_dat(None, false), up.to_dat(None, false));
                assert_eq!(m.cut_short(), up.cut_short());
            }
        };
        let pairs = |rows: &str| format!("Energy (eV)\ts0\tEnergy (eV)\ts1\n{rows}");
        same(
            &pairs("6339 1 6339.5 2\n6341 2 6341.5 3\n6343 4 6343.5 5\n"),
            &[
                &pairs("6343 4 6343.5 5\n6341 2 6341.5 3\n6339 1 6339.5 2\n"),
                &pairs("6343 4 6339.5 2\n6341 2 6341.5 3\n6339 1 6343.5 5\n"),
                &pairs("6341 2 6343.5 5\n6339 1 6339.5 2\n6343 4 6341.5 3\n"),
            ],
        );
        for x in ["Energy (eV)", "R (angstrom)"] {
            let shared = |rows: &str| format!("{x}\ts0\ts1\n{rows}");
            same(
                &shared("1 1 2\n2 3 4\n4 5 6\n"),
                &[
                    &shared("4 5 6\n2 3 4\n1 1 2\n"),
                    &shared("2 3 4\n4 5 6\n1 1 2\n"),
                ],
            );
        }
    }

    #[test]
    fn export_round_trips_through_the_parser() {
        let m = SeriesMap {
            kind: SeriesKind::Xanes,
            x: vec![6339.0, 6341.0, 6343.0],
            labels: vec!["s0".into(), "s1".into()],
            rows: vec![vec![1.0, 2.0, 3.0], vec![2.0, 2.75, 3.75]],
        };
        // The single-x XANES export must NOT re-parse as the pair layout.
        for marked in [false, true] {
            let back = parse_series_dat(&m.to_dat(None, marked)).expect("round trip");
            assert!(matches!(back.kind, SeriesKind::Xanes));
            assert_eq!(back.labels, m.labels);
            assert_eq!(back.x, m.x);
            for (a, b) in back.rows.iter().flatten().zip(m.rows.iter().flatten()) {
                assert!((a - b).abs() < 1e-6);
            }
        }
    }

    /// A map of a current near 1e-8 is saved to as many digits as one near 1.
    #[test]
    fn a_weak_map_keeps_its_digits_in_an_export() {
        let rows = vec![vec![1.234567e-8, 1.234589e-8], vec![0.0, -9.87654e-9]];
        let m = SeriesMap {
            kind: SeriesKind::Xanes,
            x: vec![6339.0, 6341.0],
            labels: vec!["s0".into(), "s1".into()],
            rows,
        };
        for reference in [None, Some(0)] {
            let back = parse_series_dat(&m.to_dat(reference, false)).expect("round trip");
            for (i, row) in back.rows.iter().enumerate() {
                for (j, v) in row.iter().enumerate() {
                    let of = m.display(reference, i, j);
                    assert!((v - of).abs() < 1e-13, "{v:e} for {of:e}");
                }
            }
        }
    }

    /// An export with a value missing says what NaN means, in the heading of its
    /// x, and opens as one without; saved again, it is the same file.
    #[test]
    fn an_export_says_what_nan_means() {
        for (kind, heading) in [
            (SeriesKind::Xanes, "Energy (eV)"),
            (SeriesKind::Rdf, "R (angstrom)"),
        ] {
            let mut m = SeriesMap {
                kind,
                x: vec![1.0, 2.0, 3.0],
                labels: vec!["s0".into(), "s1".into()],
                rows: vec![vec![1.0, 2.0, 3.0], vec![2.0, 2.75, 3.75]],
            };
            let whole = m.to_dat(None, false);
            assert!(
                whole.starts_with(&format!("{heading}\ts0\ts1\n")),
                "{whole}"
            );
            m.rows[0][2] = f64::NAN;
            let text = m.to_dat(None, false);
            let first = format!("{heading}, NaN = no value\ts0\ts1\n");
            assert!(text.starts_with(&first), "{text}");
            let back = parse_series_dat(&text).expect("round trip");
            assert!(back.kind == kind && back.x == m.x && back.labels == m.labels);
            assert!(back.rows[0][2].is_nan() && back.rows[1] == m.rows[1]);
            assert_eq!(back.to_dat(None, false), text);
        }
    }

    #[test]
    fn export_applies_the_reference_subtraction() {
        let m = SeriesMap {
            kind: SeriesKind::Rdf,
            x: vec![0.0, 1.0],
            labels: vec!["a".into(), "b".into()],
            rows: vec![vec![1.0, 2.0], vec![1.5, 2.25]],
        };
        let back = parse_series_dat(&m.to_dat(Some(0), false)).expect("round trip");
        // Row a minus itself is zero; row b carries the difference — the
        // original's *_Sub_*.dat export.
        assert_eq!(back.rows[0], vec![0.0, 0.0]);
        for (v, want) in back.rows[1].iter().zip([0.5, 0.25]) {
            assert!((v - want).abs() < 1e-6);
        }
    }

    #[test]
    fn parser_rejects_ragged_and_unknown_layouts() {
        assert!(parse_series_dat("").is_err());
        assert!(parse_series_dat("Q\ta\n1 2\n3 4\n").is_err());
        // 3 header names but a 2-value data row: the error names the line.
        let e = parse_series_dat("R\ta\tb\n0 1\n").err().unwrap();
        assert!(e.contains("line 2"), "{e}");
    }

    #[test]
    fn groups_xanes_map_interpolates_onto_the_grid() {
        let mut g0 = XasGroup::from_mu("g0", vec![0.0, 1.0, 2.0], vec![9.0, 9.0, 9.0]);
        g0.norm = Some(vec![0.0, 1.0, 2.0]);
        let mut g1 = XasGroup::from_mu("g1", vec![0.0, 2.0], vec![4.0, 0.0]);
        g1.norm = Some(vec![1.0, 3.0]);
        let empty = XasGroup::from_mu("none", vec![], vec![]);
        let built = map_from_groups_xanes(&[g0, g1, empty], 0.0, 2.0, 3, true);
        let m = built.expect("xanes map").map;
        assert_eq!(m.labels, vec!["g0", "g1"]);
        assert_eq!(m.rows[0], vec![0.0, 1.0, 2.0]);
        assert_eq!(m.rows[1], vec![1.0, 2.0, 3.0]);
    }

    #[test]
    fn groups_xanes_map_array_choice_picks_flat_or_norm() {
        let mut g = XasGroup::from_mu("g", vec![0.0, 2.0], vec![4.0, 0.0]);
        g.norm = Some(vec![1.0, 3.0]);
        g.flat = Some(vec![5.0, 7.0]);
        let groups = [g];
        // "flat": the flattened spectrum when the group has one …
        let row = |flat| {
            let built = map_from_groups_xanes(&groups, 0.0, 2.0, 2, flat);
            built.expect("a map").map.rows.remove(0)
        };
        assert_eq!(row(true), vec![5.0, 7.0]);
        // … "norm": the plain normalized one even though flat exists.
        assert_eq!(row(false), vec![1.0, 3.0]);
    }

    /// The energies of a map are those the scans have: a row without one, which
    /// is sorted last, and one at −∞, sorted first, bound neither a scan nor the
    /// grid seeded from it.
    #[test]
    fn a_missing_energy_does_not_bound_a_xanes_map() {
        let (nan, inf) = (f64::NAN, f64::INFINITY);
        let scan = |label: &str, energy: &[f64]| {
            let mut g = XasGroup::from_mu(label, energy.to_vec(), vec![1.0; energy.len()]);
            g.norm = Some((1..=energy.len()).map(|i| i as f64).collect());
            g
        };
        let whole = [scan("a", &[1.0, 2.0, 3.0]), scan("b", &[1.5, 2.5, 3.5])];
        let grid = (1.5, 3.0, 50);
        assert_eq!(seeded_grid(&whole, false), Some(grid));
        let apart = [scan("a", &[1.0, 2.0, nan]), scan("b", &[3.0, 4.0, nan])];
        assert_eq!(seeded_grid(&apart, false), Some((1.0, 4.0, 50)));

        for (a, b) in [
            ([1.0, 2.0, 3.0, nan], [1.5, 2.5, 3.5, nan]),
            ([1.0, 2.0, 3.0, inf], [1.5, 2.5, 3.5, inf]),
            ([-inf, 1.0, 2.0, 3.0], [-inf, 1.5, 2.5, 3.5]),
            ([-nan, 1.0, 2.0, 3.0], [1.5, 2.5, 3.5, nan]),
        ] {
            let groups = [scan("a", &a), scan("b", &b)];
            assert_eq!(seeded_grid(&groups, false), Some(grid), "{a:?} {b:?}");
            let built = map_from_groups_xanes(&groups, 1.0, 3.5, 6, false).expect("a map");
            assert_eq!(built.skipped.to_string(), "", "{a:?} {b:?}");
            let [of_a, of_b] = &built.map.rows[..] else {
                panic!("{a:?} {b:?}: not two rows");
            };
            assert!(of_a[..5].iter().all(|v| v.is_finite()) && of_a[5].is_nan());
            assert!(of_b[1..].iter().all(|v| v.is_finite()) && of_b[0].is_nan());
        }

        let some = scan("some", &[1.0, 2.0]);
        for none in [[2.0, nan], [-inf, 2.0], [nan, nan], [-inf, inf]] {
            assert_eq!(seeded_grid(&[scan("none", &none)], false), None, "{none:?}");
            let groups = [scan("none", &none), some.clone()];
            assert_eq!(seeded_grid(&groups, false), Some((1.0, 2.0, 50)));
            let built = map_from_groups_xanes(&groups, 1.0, 2.0, 3, false).expect("a map");
            assert_eq!(built.map.labels, ["some"], "{none:?}");
            assert_eq!(built.skipped.to_string(), " Skipped (no data): none.");
        }
    }

    /// A row of a series file without an x is not in the map, and a file or a
    /// first scan with none to span is refused.
    #[test]
    fn a_series_row_without_an_x_is_left_out() {
        for x in ["Energy (eV)", "R (angstrom)"] {
            let shared = |rows: &str| parse_series_dat(&format!("{x}\ts0\ts1\n{rows}"));
            for gap in ["nan 8 9", "inf 8 9", "-inf 8 9"] {
                let m = shared(&format!("1 1 2\n{gap}\n2 3 4\n")).expect(gap);
                assert_eq!(m.x, [1.0, 2.0], "{gap}");
                assert_eq!(m.rows, [[1.0, 3.0], [2.0, 4.0]], "{gap}");
            }
            for rows in ["1 1 2\nnan 3 4\n", "-inf 1 2\nnan 3 4\n"] {
                let e = shared(rows).err().expect(rows);
                assert_eq!(e, format!("fewer than 2 rows have a value of '{x}'"));
            }
        }
        let pairs = |rows: &str| parse_series_dat(&format!("Energy\ts0\tEnergy\ts1\n{rows}"));
        for gap in ["nan 8 nan 9", "inf 8 inf 9", "-inf 8 -inf 9"] {
            let m = pairs(&format!("1 1 1 2\n{gap}\n2 3 2 4\n")).expect(gap);
            assert_eq!(m.x, [1.0, 2.0], "{gap}");
            assert_eq!(m.rows, [[1.0, 3.0], [2.0, 4.0]], "{gap}");
        }
        let m = pairs("1 1 nan 2\n2 3 nan 4\n").expect("the second has no energies");
        assert!(m.rows[0] == [1.0, 3.0] && m.rows[1].iter().all(|v| v.is_nan()));
        for rows in ["1 1 1 2\nnan 3 2 4\n", "nan 1 1 2\n-inf 3 2 4\n"] {
            let e = pairs(rows).err().expect(rows);
            assert_eq!(e, "the first energy column has no span");
        }
    }

    #[test]
    fn groups_rdf_map_skips_unreduced_groups() {
        let mut g0 = XasGroup::from_mu("g0", vec![0.0, 1.0], vec![0.0, 0.0]);
        g0.r = Some(vec![0.0, 0.5, 1.0]);
        g0.chir_mag = Some(vec![0.1, 0.2, 0.3]);
        let raw = XasGroup::from_mu("raw", vec![0.0, 1.0], vec![0.0, 0.0]);
        let built = map_from_groups_rdf(&[raw, g0]);
        let m = built.expect("rdf map").map;
        assert_eq!(m.labels, vec!["g0"]);
        assert_eq!(m.x, vec![0.0, 0.5, 1.0]);
        assert_eq!(m.rows[0], vec![0.1, 0.2, 0.3]);
    }

    #[test]
    fn display_range_and_reference_subtraction() {
        let m = SeriesMap {
            kind: SeriesKind::Rdf,
            x: vec![0.0, 1.0],
            labels: vec!["a".into(), "b".into()],
            rows: vec![vec![1.0, 2.0], vec![0.5, 3.0]],
        };
        assert_eq!(m.display_range(None), Some((0.5, 3.0)));
        // vs reference a: a → 0, b → (-0.5, 1.0).
        assert_eq!(m.display_range(Some(0)), Some((-0.5, 1.0)));
        assert_eq!(m.display(Some(0), 1, 1), 1.0);
    }

    #[test]
    fn the_surface_stands_each_value_at_its_x_and_scan_in_the_maps_colours() {
        let m = SeriesMap {
            kind: SeriesKind::Rdf,
            x: vec![1.0, 2.0, 3.0],
            labels: vec!["a".into(), "b".into()],
            rows: vec![vec![0.0, 2.0, 1.0], vec![4.0, 0.5, 0.0]],
        };
        let (axes, plain) = map_surface(&m, None, (0.0, 4.0)).unwrap();
        assert_eq!(plain.value_data(), [0.0, 2.0, 1.0, 4.0, 0.5, 0.0]);
        assert_eq!(plain.position_data()[1], axes.world([2.0, 2.0, 1.0]));
        assert_eq!(plain.position_data()[3], axes.world([1.0, 4.0, 2.0]));
        let (_, signed) = map_surface(&m, Some(0), (-4.0, 4.0)).unwrap();
        assert_eq!(signed.value_data(), [0.0, 0.0, 0.0, 4.0, -1.5, -1.0]);

        for (mesh, reference, (lo, hi)) in
            [(&plain, false, (0.0, 4.0)), (&signed, true, (-4.0, 4.0))]
        {
            for i in [0, 64, 128, 191, 255] {
                let t = i as f64 / 255.0;
                assert_eq!(
                    mesh.colormap().shader_color_at(lo + t * (hi - lo)),
                    map_color(reference, t).to_array(),
                    "t = {t}, reference {reference}"
                );
            }
        }
    }

    #[test]
    fn a_grid_beyond_the_fields_range_is_refused_over_mcp() {
        struct Shown(InsituWindow);
        impl eframe::App for Shown {
            fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
                self.0.show(ui.ctx(), &Groups::default());
            }
        }
        let mut h = egui_kittest::Harness::builder()
            .wgpu()
            .build_eframe(|cc| Shown(InsituWindow::new(cc.wgpu_render_state.as_ref().unwrap())));
        let args: crate::mcp::InsituMapArgs = serde_json::from_value(serde_json::json!({
            "channel": "xanes", "e_steps": 1_000_000_000_000u64
        }))
        .unwrap();
        let groups = vec![XasGroup::from_mu("g", vec![0.0, 2.0], vec![4.0, 0.0])].into();
        let err = h.state_mut().0.apply_mcp(&groups, &args).unwrap_err();
        assert!(err.starts_with("e_steps "), "{err}");
    }

    /// A map saved over MCP is written where the path says, spelled as
    /// every MCP path is.
    #[test]
    fn a_map_saved_over_mcp_goes_to_the_named_file() {
        struct Shown(InsituWindow);
        impl eframe::App for Shown {
            fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
                self.0.show(ui.ctx(), &Groups::default());
            }
        }
        let mut h = egui_kittest::Harness::builder()
            .wgpu()
            .build_eframe(|cc| Shown(InsituWindow::new(cc.wgpu_render_state.as_ref().unwrap())));
        let dir = std::env::temp_dir().join(format!("xv_insitu_save_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let rdf = dir.join("rdf.dat");
        std::fs::write(
            &rdf,
            "R (angstrom)\ta_000\ta_001\n0\t0.1\t0.2\n0.5\t0.3\t0.4\n",
        )
        .unwrap();
        let args: crate::mcp::InsituMapArgs = serde_json::from_value(serde_json::json!({
            "file": rdf, "save": format!(" {}/./out.dat ", dir.display())
        }))
        .unwrap();
        let report = h
            .state_mut()
            .0
            .apply_mcp(&Groups::default(), &args)
            .unwrap();
        let out = dir.join("out.dat");
        assert!(
            report.contains(&format!("; wrote {}", out.display())),
            "{report}"
        );
        assert!(out.is_file());

        // A folder is refused before the window is touched; a save that fails
        // later shows in it, as its Save button's does.
        h.state_mut().0.open = false;
        let mut save = |path: std::path::PathBuf| {
            let args = serde_json::from_value(serde_json::json!({"save": path})).unwrap();
            let none = Groups::default();
            let err = h.state_mut().0.apply_mcp(&none, &args).unwrap_err();
            let window = &h.state().0;
            let shown = window.status.get(&none).map(String::as_str);
            (window.open, shown == err.lines().next(), err)
        };
        let err = format!("save {}: this is a folder", dir.display());
        assert_eq!(save(dir.clone()), (false, false, err));
        let (open, shown, err) = save(dir.join("x".repeat(300)));
        assert!(open && shown, "{err}");

        // A rebuild that fails refuses the call: the shown map is not saved.
        std::fs::remove_file(&out).unwrap();
        let args: crate::mcp::InsituMapArgs = serde_json::from_value(serde_json::json!({
            "channel": "xanes", "e_start": 8900.0, "e_stop": 9000.0, "e_steps": 50,
            "save": out
        }))
        .unwrap();
        let err = h
            .state_mut()
            .0
            .apply_mcp(&Groups::default(), &args)
            .unwrap_err();
        assert_eq!(err, "no loaded group has a normalized μ(E).");
        assert!(!out.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_map_switches_to_a_3d_surface_that_follows_the_reference() {
        use egui_kittest::{Harness, kittest::Queryable};
        struct Shown(InsituWindow);
        impl eframe::App for Shown {
            fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
                self.0.show(ui.ctx(), &Groups::default());
            }
        }
        // Plasma's purples, and the pale-to-strong blue of the diverging
        // map's negative half; the window's own selected buttons are blue too.
        let count = |rgba: &[u8], hue: fn(i32, i32, i32) -> bool| {
            rgba.chunks(4)
                .filter(|p| hue(p[0].into(), p[1].into(), p[2].into()))
                .count()
        };
        let purple = |rgba: &[u8]| count(rgba, |r, g, b| r > g + 40 && b > g + 40);
        let blue = |rgba: &[u8]| count(rgba, |r, g, b| g > r + 15 && b > g + 15);
        let mut h = Harness::builder()
            .wgpu()
            .with_size(egui::vec2(1100.0, 760.0))
            .build_eframe(|cc| Shown(InsituWindow::new(cc.wgpu_render_state.as_ref().unwrap())));
        let x = linspace(0.0, 6.0, 120);
        // Every scan sits lower than the one before, so against scan 1 the
        // whole map is negative.
        let rows = (0..20)
            .map(|i| {
                x.iter()
                    .map(|&r| 1.0 - 0.04 * i as f64 + 0.5 * (-(r - 3.0).powi(2)).exp())
                    .collect()
            })
            .collect();
        let labels = (1..=20).map(|i| format!("s{i}")).collect();
        let w = &mut h.state_mut().0;
        w.set_map(Built::opened(
            SeriesMap {
                kind: SeriesKind::Rdf,
                x,
                labels,
                rows,
            },
            false,
            std::path::Path::new("series.dat"),
        ));
        w.open = true;
        h.run();
        assert!(h.query_by_label("Reset view").is_none());

        h.get_by_label("3D surface").click();
        h.run();
        h.run();
        h.get_by_label("Reset view");
        let plain = h.render().unwrap().into_raw();

        let args = serde_json::from_value(serde_json::json!({ "reference": 1 })).unwrap();
        h.state_mut()
            .0
            .apply_mcp(&Groups::default(), &args)
            .unwrap();
        h.run();
        h.run();
        let signed = h.render().unwrap().into_raw();
        assert!(purple(&plain) > 4_000, "a plasma surface");
        assert!(purple(&signed) < 500, "no plasma once the reference is set");
        assert!(blue(&signed) > blue(&plain) + 8_000, "a diverging surface");

        h.get_by_label("2D map").click();
        h.run();
        assert!(h.query_by_label("Reset view").is_none());
    }

    /// The colour limits move with a drag by as much of the map whatever its
    /// size, and one typed or dragged is the same after the field was left.
    #[test]
    fn a_colour_limit_is_dragged_by_the_size_of_the_map() {
        use egui_kittest::{Harness, kittest::Queryable};
        struct Shown(InsituWindow);
        impl eframe::App for Shown {
            fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
                self.0.show(ui.ctx(), &Groups::default());
            }
        }
        let mut h = Harness::builder()
            .wgpu()
            .with_size(egui::vec2(1100.0, 760.0))
            .build_eframe(|cc| Shown(InsituWindow::new(cc.wgpu_render_state.as_ref().unwrap())));
        let role = egui::accesskit::Role::SpinButton;
        let spread = |lo: f64, hi: f64| vec![vec![lo, hi], vec![hi, lo]];
        for (what, rows, reference, step) in [
            ("a map of 1", spread(0.0, 1.0), None, 0.005),
            ("a map of 40000", spread(0.0, 4e4), None, 200.0),
            ("a map of 1e-8", spread(0.0, 1e-8), None, 5e-11),
            ("1e-8 on 1e-6", spread(1e-6, 1.01e-6), None, 5e-11),
            ("a map of one weak value", spread(2e-8, 2e-8), None, 1e-10),
            ("a map of ones", spread(1.0, 1.0 + 1e-15), None, 0.005),
            ("a map of zeros", spread(0.0, 0.0), None, 0.005),
            ("a weak difference", spread(0.0, 1e-8), Some(0), 1e-10),
            ("no difference", vec![vec![1e-8, 2e-8]; 2], Some(0), 0.005),
        ] {
            let w = &mut h.state_mut().0;
            w.set_map(Built::opened(
                SeriesMap {
                    kind: SeriesKind::Rdf,
                    x: vec![0.0, 1.0],
                    labels: vec!["a".into(), "b".into()],
                    rows,
                },
                false,
                std::path::Path::new("series.dat"),
            ));
            w.view.get_mut(&Groups::default()).unwrap().0.reference = reference;
            w.autoscale = true;
            w.open = true;
            h.run();
            // The limits a user left narrow do not make the step so.
            let w = &mut h.state_mut().0;
            w.autoscale = false;
            w.vmin = w.vmax;
            h.run();
            let limits = |h: &Harness<Shown>| (h.state().0.vmin, h.state().0.vmax);
            let field = |h: &Harness<Shown>| {
                let mut fields = h.get_all_by_role(role);
                let max = fields.find(|n| n.value().unwrap().starts_with("max "));
                max.unwrap().rect().center()
            };
            let left_alone = |h: &mut Harness<Shown>| {
                let before = limits(h);
                let at = field(h);
                for (pos, focus) in [(at, true), (egui::pos2(700.0, 600.0), false)] {
                    h.hover_at(pos);
                    h.drag_at(pos);
                    h.drop_at(pos);
                    h.run();
                    let focused = h.get_all_by_role(role).any(|n| n.is_focused());
                    assert_eq!(focused, focus, "{what}");
                }
                assert_eq!(limits(h), before, "{what}: after the field was left");
            };

            let (before, at) = (limits(&h).1, field(&h));
            h.hover_at(at);
            h.drag_at(at);
            for x in [0.0, 10.0, 20.0, 30.0, 40.0] {
                h.hover_at(at + egui::vec2(x, 0.0));
                h.run_steps(1);
            }
            h.drop_at(at + egui::vec2(40.0, 0.0));
            h.run();
            let steps = (limits(&h).1 - before) / step;
            assert!((30.0..=45.0).contains(&steps), "{what}: {steps} steps");
            left_alone(&mut h);

            let typed = 123.456789 * step;
            h.hover_at(field(&h));
            h.drag_at(field(&h));
            h.drop_at(field(&h));
            h.run();
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.event(egui::Event::Text(format!("{typed:e}")));
            h.run();
            h.key_press(egui::Key::Enter);
            h.run();
            assert_eq!(limits(&h).1, typed, "{what}");
            left_alone(&mut h);
        }
    }
}
