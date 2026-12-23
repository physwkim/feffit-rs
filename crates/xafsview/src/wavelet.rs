//! Morlet continuous wavelet transform of EXAFS `χ(k)` — the wavelet view.
//!
//! Uses the pure-Rust [`fcwt`] crate (rustfft backend) to compute a 2-D
//! `|W(k,R)|` magnitude map, which localizes EXAFS contributions jointly in `k`
//! and `R` (single-scattering shells appear as blobs at their `R` and their
//! dominant `k` range). [`morlet_cwt`] is the pure transform (unit-tested);
//! [`WaveletWindow`] renders the heatmap or a 3D surface.
//!
//! **R calibration.** `fcwt` analyzes at frequency `f` (cycles per unit-`k`),
//! and its Morlet carrier has period `scale = fs/f` samples, so it matches a
//! signal of angular frequency `2π·f` per unit-`k`. EXAFS `χ(k)` oscillates as
//! `sin(2kR + φ)` — angular frequency `2R` — so the analyzing frequency that
//! responds to a shell at `R` is `f = R/π`, i.e. **`R = π·f`**. `fcwt` takes a
//! whole number for `fs`, which `1/kstep` need not be; the scale is all it uses,
//! so it is given one fixed `fs` and the frequencies `f·kstep·fs`.

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use egui::Color32;
use fcwt::{FastCwt, LinFreqs, MorletWavelet};
use feffit::xasdata::FtParams;
use feffit::xasproc::mathutils::{finite_span, interp_linear};
use rsplot::{Colormap, ColormapMesh3D, ColormapName};
use std::f64::consts::PI;

use crate::group_tools::show_mark;
use crate::limit::Limit;
use crate::scene3d::{Axes3d, Axis, Scene3d, grid_surface};
use crate::session::{Computed, GROUPS_CHANGED, Groups, Held, Input, Kept, Since, Stamp};
use crate::work::{Made, Work};

#[cfg(test)]
mod saved;

pub(crate) const KWEIGHT: Limit<i32> = Limit::new("kweight", 0..=3);
pub(crate) const RMIN: Limit<f64> = Limit::new("rmin", 0.1..=4.0);
pub(crate) const RMAX: Limit<f64> = Limit::new("rmax", 1.0..=10.0);
pub(crate) const NR: Limit<usize> = Limit::new("nr", 32..=512);
pub(crate) const BANDWIDTH: Limit<f64> = Limit::new("bandwidth", 0.2..=8.0);

/// A Morlet wavelet transform of `χ(k)`: a 2-D `|W(k,R)|` magnitude grid.
pub struct WaveletTransform {
    /// k axis (Å⁻¹), one entry per column.
    pub k: Vec<f64>,
    /// R axis (Å), one entry per row; row 0 is `rmax`, the last row `rmin`.
    pub r: Vec<f64>,
    /// `magnitude[row][col]` = `|W|` at `R = r[row]`, `k = k[col]`.
    pub magnitude: Vec<Vec<f64>>,
    /// Largest magnitude in the grid (for color scaling).
    pub max: f64,
    /// Step of `k` (Å⁻¹).
    pub kstep: f64,
    /// Whether χ(k) came on uneven steps and was interpolated onto even ones.
    pub interpolated: bool,
}

impl WaveletTransform {
    /// Serialize the `|W(k,R)|` grid as a labelled CSV matrix: a header row of
    /// the `k` values, then one row per `R` (in stored top-down order — row 0 is
    /// `rmax`), each prefixed with its `R` value. Loads directly as a labelled
    /// matrix in numpy/pandas/Excel:
    ///
    /// ```text
    /// R\k,k0,k1,…,k_{n-1}
    /// r0,|W|,…
    /// r1,|W|,…
    /// ```
    ///
    /// Axis values use 4 decimals; magnitudes use scientific notation so the
    /// map's full dynamic range survives the round-trip. That the map is `marked`
    /// goes into the first cell, the only one that names no column or row.
    pub fn to_csv(&self, marked: bool) -> String {
        let mut s = "R\\k".to_owned();
        if marked {
            s.push_str(&format!(" ({GROUPS_CHANGED})"));
        }
        for k in &self.k {
            s.push_str(&format!(",{k:.4}"));
        }
        s.push('\n');
        for (row, mags) in self.magnitude.iter().enumerate() {
            s.push_str(&format!("{:.4}", self.r[row]));
            for m in mags {
                s.push_str(&format!(",{m:.6e}"));
            }
            s.push('\n');
        }
        s
    }
}

/// The sampling rate `fcwt` is told, whatever the step of k.
const FS: usize = 20;

/// χ(k) on even steps, the step, and whether it had to be interpolated for that.
///
/// Steps are even where no point is more than 0.001 Å⁻¹ off them, which is 0.02 rad
/// of the phase `2kR` at 10 Å: k rounded to three decimals stays as it is. Other
/// data go onto the steps of the Fourier transform, and as many of them at most.
fn on_even_steps(k: &[f64], chi: &[f64]) -> (Vec<f64>, Vec<f64>, f64, bool) {
    let (first, last) = (k[0], k[k.len() - 1]);
    let step = (last - first) / (k.len() - 1) as f64;
    let off = |(i, k): (usize, &f64)| (k - (first + step * i as f64)).abs();
    if step > 0.0 && k.iter().enumerate().map(off).all(|d| d <= 0.001) {
        return (k.to_vec(), chi.to_vec(), step, false);
    }
    let mut points: Vec<(f64, f64)> = k.iter().copied().zip(chi.iter().copied()).collect();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (k, chi): (Vec<f64>, Vec<f64>) = points.into_iter().unzip();
    let FtParams { kstep, nfft, .. } = FtParams::default();
    let steps = ((k[k.len() - 1] - k[0]) / kstep + 1e-9) as usize;
    let even: Vec<f64> = (0..=steps.min(nfft - 1))
        .map(|i| k[0] + kstep * i as f64)
        .collect();
    let chi = interp_linear(&even, &k, &chi);
    (even, chi, kstep, true)
}

/// Compute the Morlet continuous wavelet transform of k-weighted `χ(k)`.
///
/// `chi` is co-indexed with `k`. `p` carries the k-weighting, R range, scale
/// count, and Morlet σ (see [`WaveletParams`]).
/// Returns `None` when the inputs are too short, mis-shaped, or the requested
/// `rmax` exceeds the Nyquist limit for the step of `k` (`rmax > π/(2·kstep)`).
pub fn morlet_cwt(k: &[f64], chi: &[f64], p: &WaveletParams) -> Option<WaveletTransform> {
    let WaveletParams {
        kweight,
        rmin,
        rmax,
        nr,
        bandwidth,
    } = *p;
    if k.len() < 8 || chi.len() != k.len() || nr == 0 || rmax <= rmin || rmin <= 0.0 {
        return None;
    }
    let (k, chi, kstep, interpolated) = on_even_steps(k, chi);
    let n = k.len();
    if n < 8 {
        return None;
    }
    // R = π·f  ⇒  f = R/π. fcwt requires end_freq ≤ Nyquist (fs/2).
    let per_step = kstep * FS as f64;
    let fmin = (rmin / PI * per_step) as f32;
    let fmax = (rmax / PI * per_step) as f32;
    if fmax <= 0.0 || fmax > (FS / 2) as f32 || fmin >= fmax {
        return None;
    }

    // fcwt's FFT path requires a power-of-two length, so zero-pad the k-weighted
    // signal to `npad` (this is what larch's `cauchy_wavelet` does). The padding
    // sits past `k[n-1]`; its right-edge artifact lands in columns we truncate
    // off below, so the k-supported region is unaffected.
    let npad = n.next_power_of_two();
    let mut signal = vec![0.0f32; npad];
    for (slot, (&kk, &c)) in signal.iter_mut().zip(k.iter().zip(&chi)) {
        *slot = (c * kk.powi(kweight)) as f32;
    }

    let wavelet = MorletWavelet::new(bandwidth as f32);
    let scales = LinFreqs::new(&wavelet, FS, fmin, fmax, nr);
    let mut cwt = FastCwt::new(wavelet, scales, true);
    let result = cwt.cwt(&signal);
    let rows = result.rows();
    if rows.is_empty() {
        return None;
    }

    // R axis. LinFreqs samples freq(row) = fmin + (df/nr)·(nr-1-row), so row 0 is
    // the highest freq (largest R) and the last row is `fmin` (smallest R).
    let df = fmax - fmin;
    let r: Vec<f64> = (0..rows.len())
        .map(|row| {
            let f = fmin + (df / nr as f32) * (nr as f32 - 1.0 - row as f32);
            PI * f as f64 / per_step
        })
        .collect();

    // Drop the zero-pad columns (keep only the `n` real-k samples).
    let mut magnitude = Vec::with_capacity(rows.len());
    let mut max = 0.0_f64;
    for row in rows {
        let m: Vec<f64> = row
            .iter()
            .take(n)
            .map(|c| {
                let v = (c.re as f64).hypot(c.im as f64);
                if v > max {
                    max = v;
                }
                v
            })
            .collect();
        magnitude.push(m);
    }

    Some(WaveletTransform {
        k,
        r,
        magnitude,
        max,
        kstep,
        interpolated,
    })
}

/// What the wavelet window needs the app to do this frame.
pub enum WaveletAction {
    /// Recompute the transform from the current group's `χ(k)`.
    Compute,
    /// Save the last `|W(k,R)|` result to a CSV file (the app runs the save
    /// dialog and writes [`WaveletWindow::result_csv`]).
    ExportCsv,
}

/// The last transform of a group's `χ(k)`; its surface is the window's scene.
struct Shown {
    group: Input,
    params: WaveletParams,
    wt: WaveletTransform,
    texture: Option<egui::TextureHandle>,
}

impl Computed for Shown {
    fn used(&self) -> Vec<&Input> {
        vec![&self.group]
    }

    fn skipped(&self) -> Vec<&Input> {
        Vec::new()
    }
}

impl Shown {
    /// The line that says what the transform is of.
    fn told(&self) -> String {
        let wt = &self.wt;
        format!(
            "{}: {}, {} R × {} k samples, k-step {:.3} Å⁻¹{}",
            self.group.label,
            self.params,
            wt.r.len(),
            wt.k.len(),
            wt.kstep,
            if wt.interpolated {
                " (χ(k) interpolated: its own steps are uneven)"
            } else {
                ""
            }
        )
    }
}

/// The floating wavelet-transform window: parameters, a Compute button, and the
/// `|W(k,R)|` heatmap or 3D surface of the last result.
pub struct WaveletWindow {
    /// Whether the window is shown.
    pub open: bool,
    kweight: i32,
    rmin: f64,
    rmax: f64,
    nr: usize,
    bandwidth: f64,
    shown: Kept<Shown>,
    /// Why the last Compute gave no transform.
    failed: Held<String>,
    /// Show `|W(k,R)|` as a 3D surface instead of the heatmap.
    view3d: bool,
    scene: Scene3d,
}

impl Work for WaveletWindow {
    fn work(&self, groups: &Groups) -> Vec<Made> {
        let shown = self.shown.get(groups);
        let shown = shown.map(|_| Made::One("the wavelet transform"));
        shown.into_iter().collect()
    }
}

impl WaveletWindow {
    pub fn new(render_state: &RenderState) -> Self {
        Self {
            open: false,
            kweight: 2,
            rmin: 0.5,
            rmax: 6.0,
            nr: 256,
            bandwidth: 1.0,
            shown: Kept::default(),
            failed: Held::default(),
            view3d: false,
            scene: Scene3d::new(render_state, 1),
        }
    }

    /// The transform parameters the app should use to compute the next result.
    pub fn params(&self) -> WaveletParams {
        WaveletParams {
            kweight: self.kweight,
            rmin: self.rmin,
            rmax: self.rmax,
            nr: self.nr,
            bandwidth: self.bandwidth,
        }
    }

    /// MCP `wavelet`: the parameters [`check_mcp`](Self::check_mcp) gives,
    /// then the window opens for the result the app computes.
    pub fn apply_mcp(&mut self, p: WaveletParams) {
        let WaveletParams {
            kweight,
            rmin,
            rmax,
            nr,
            bandwidth,
        } = p;
        (self.kweight, self.rmin, self.rmax, self.nr, self.bandwidth) =
            (kweight, rmin, rmax, nr, bandwidth);
        self.open = true;
    }

    /// The parameters a `wavelet` call leaves, range-checked like the widgets,
    /// the window left as it is.
    pub fn check_mcp(&self, a: &crate::mcp::WaveletArgs) -> Result<WaveletParams, String> {
        Ok(WaveletParams {
            kweight: KWEIGHT.check_opt(&a.kweight)?.unwrap_or(self.kweight),
            rmin: RMIN.check_opt(&a.rmin)?.unwrap_or(self.rmin),
            rmax: RMAX.check_opt(&a.rmax)?.unwrap_or(self.rmax),
            nr: NR.check_opt(&a.nr)?.unwrap_or(self.nr),
            bandwidth: BANDWIDTH.check_opt(&a.bandwidth)?.unwrap_or(self.bandwidth),
        })
    }

    /// The last result serialized as CSV (see [`WaveletTransform::to_csv`]), or
    /// `None` when nothing has been computed yet. The app calls this to fill the
    /// Export-CSV save dialog.
    pub fn result_csv(&self, groups: &Groups) -> Option<(String, Since)> {
        let (shown, since) = self.shown.get(groups)?;
        Some((shown.wt.to_csv(!since.is_current()), since))
    }

    /// Show a freshly computed transform of the group at `i`. Returns the line
    /// that says what it is of.
    pub fn set_result(
        &mut self,
        groups: &Groups,
        i: usize,
        params: WaveletParams,
        wt: WaveletTransform,
    ) -> String {
        match surface_axes(&wt) {
            Some(axes) => self.scene.set_content(&axes, |s| {
                s.add_item(surface(&axes, &wt));
            }),
            None => self.scene.clear(),
        }
        let shown = Shown {
            group: groups.input(i),
            params,
            wt,
            texture: None,
        };
        let told = shown.told();
        self.shown = Kept::new(shown);
        self.failed.clear();
        told
    }

    /// Say why the groups `of` gave no transform, in the place of the last one.
    pub fn set_failure(&mut self, of: Vec<Stamp>, why: String) {
        self.scene.clear();
        self.shown.clear();
        self.failed = Held::new(why, of);
    }

    /// Render the window. Returns [`WaveletAction::Compute`] when the user asks
    /// for a (re)compute. `has_chi` enables the Compute button.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        groups: &Groups,
        has_chi: bool,
    ) -> Option<WaveletAction> {
        // (Re)build the heatmap texture from the current result if needed.
        if let Some((s, _)) = self.shown.get_mut(groups)
            && s.texture.is_none()
        {
            let image = to_color_image(&s.wt);
            s.texture = Some(ctx.load_texture("wavelet", image, egui::TextureOptions::LINEAR));
        }
        let shown = self.shown.get(groups);
        let failed = self.failed.get(groups);

        let mut action = None;
        let mut open = self.open;
        crate::window::detached(
            ctx,
            "wavelet",
            "Wavelet |W(k,R)|",
            &mut open,
            [560.0, 560.0],
            |ui| {
                ui.horizontal(|ui| {
                    let name = ui.label("k-weight");
                    ui.add(crate::widgets::bounded(&mut self.kweight, KWEIGHT.range))
                        .labelled_by(name.id);
                    let name = ui.label("σ");
                    ui.add(
                        crate::widgets::bounded(&mut self.bandwidth, BANDWIDTH.range).speed(0.1),
                    )
                    .labelled_by(name.id);
                });
                ui.add(crate::widgets::slider(&mut self.rmin, RMIN.range).text("R min (Å)"));
                ui.add(crate::widgets::slider(&mut self.rmax, RMAX.range).text("R max (Å)"));
                ui.add(crate::widgets::slider(&mut self.nr, NR.range).text("R samples"));

                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(has_chi, egui::Button::new("Compute"))
                        .clicked()
                    {
                        action = Some(WaveletAction::Compute);
                    }
                    if ui
                        .add_enabled(shown.is_some(), egui::Button::new("Export CSV…"))
                        .on_hover_text("Save |W(k,R)| as a CSV matrix (k columns, R rows)")
                        .clicked()
                    {
                        action = Some(WaveletAction::ExportCsv);
                    }
                });
                if let Some((shown, since)) = &shown {
                    show_mark(ui, since);
                    ui.weak(shown.told());
                } else if let Some(failed) = failed {
                    ui.weak(failed);
                }
                ui.separator();

                if shown.is_some() {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.view3d, false, "2D map");
                        ui.selectable_value(&mut self.view3d, true, "3D surface");
                    });
                }
                match shown.as_ref().map(|(s, _)| (&s.wt, &s.texture)) {
                    Some(_) if self.view3d => self.scene.show(ui),
                    Some((wt, Some(tex))) => {
                        ui.weak(format!(
                            "k: {:.1}…{:.1} Å⁻¹   (R increases upward: {:.1}…{:.1} Å)",
                            wt.k.first().copied().unwrap_or(0.0),
                            wt.k.last().copied().unwrap_or(0.0),
                            wt.r.last().copied().unwrap_or(0.0),
                            wt.r.first().copied().unwrap_or(0.0),
                        ));
                        let w = ui.available_width().clamp(200.0, 700.0);
                        ui.add(
                            egui::Image::new(tex)
                                .fit_to_exact_size(egui::vec2(w, 320.0))
                                .maintain_aspect_ratio(false),
                        );
                    }
                    _ => {
                        ui.weak("Run AUTOBK to get χ(k), then Compute.");
                    }
                }
            },
        );
        self.open = open;
        action
    }
}

/// The transform parameters chosen in the window (the app pairs these with the
/// current group's `k`/`χ`).
#[derive(Clone, Copy)]
pub struct WaveletParams {
    pub kweight: i32,
    pub rmin: f64,
    pub rmax: f64,
    pub nr: usize,
    pub bandwidth: f64,
}

impl std::fmt::Display for WaveletParams {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "k-weight {}, σ {}, R {}…{} Å",
            self.kweight, self.bandwidth, self.rmin, self.rmax
        )
    }
}

/// k across, `|W|` up and R in depth, over the transform's ranges.
fn surface_axes(wt: &WaveletTransform) -> Option<Axes3d> {
    let (k0, k1) = finite_span(wt.k.iter().copied())?;
    let (r0, r1) = finite_span(wt.r.iter().copied())?;
    Some(Axes3d::new(
        Axis::span("k (Å⁻¹)", k0, k1),
        Axis::span("|W|", 0.0, wt.max),
        Axis::span("R (Å)", r0, r1),
    ))
}

/// `|W(k,R)|` as a surface coloured like the heatmap.
fn surface(axes: &Axes3d, wt: &WaveletTransform) -> ColormapMesh3D {
    grid_surface(
        axes,
        wt.r.len(),
        wt.k.len(),
        |row, col| [wt.k[col], wt.magnitude[row][col], wt.r[row]],
        Colormap::new(ColormapName::Plasma, 0.0, wt.max),
    )
}

/// Render a [`WaveletTransform`] to an RGBA image: column = k, row = R (row 0 =
/// `rmax` at the top), color = a plasma map of `|W|/max`.
fn to_color_image(wt: &WaveletTransform) -> egui::ColorImage {
    let h = wt.magnitude.len();
    let w = wt.magnitude.first().map_or(0, |r| r.len());
    let inv_max = if wt.max > 0.0 { 1.0 / wt.max } else { 0.0 };
    let mut pixels = Vec::with_capacity(w * h);
    for row in &wt.magnitude {
        for &v in row {
            pixels.push(plasma(v * inv_max));
        }
    }
    egui::ColorImage::new([w, h], pixels)
}

/// A compact plasma-style colormap for `t ∈ [0, 1]` (shared with the In-situ
/// map's unsigned channel).
pub(crate) fn plasma(t: f64) -> Color32 {
    const STOPS: [(f64, [u8; 3]); 5] = [
        (0.00, [13, 8, 135]),
        (0.25, [126, 3, 168]),
        (0.50, [204, 71, 120]),
        (0.75, [248, 149, 64]),
        (1.00, [240, 249, 33]),
    ];
    let t = t.clamp(0.0, 1.0);
    for pair in STOPS.windows(2) {
        let (t0, c0) = pair[0];
        let (t1, c1) = pair[1];
        if t <= t1 {
            let f = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
            let lerp = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * f).round() as u8;
            return Color32::from_rgb(lerp(c0[0], c1[0]), lerp(c0[1], c1[1]), lerp(c0[2], c1[2]));
        }
    }
    let last = STOPS[STOPS.len() - 1].1;
    Color32::from_rgb(last[0], last[1], last[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R of the ridge of a pure `sin(2·R0·k)` at R0 = 2.5 Å.
    fn ridge(k: &[f64]) -> (f64, WaveletTransform) {
        let chi: Vec<f64> = k.iter().map(|&kk| (2.0 * 2.5 * kk).sin()).collect();
        let p = WaveletParams {
            kweight: 0,
            rmin: 1.0,
            rmax: 4.0,
            nr: 300,
            bandwidth: 2.0,
        };
        let wt = morlet_cwt(k, &chi, &p).expect("cwt");
        assert_eq!((wt.r.len(), wt.magnitude.len()), (300, 300));
        assert_eq!(wt.magnitude[0].len(), wt.k.len());

        // Row with the largest total magnitude over the well-supported middle.
        let middle = wt.k.len() / 4..3 * wt.k.len() / 4;
        let total = |row: &usize| wt.magnitude[*row][middle.clone()].iter().sum::<f64>();
        let row = (0..300).max_by(|a, b| total(a).total_cmp(&total(b)));
        (wt.r[row.unwrap()], wt)
    }

    /// The `R = π·f` calibration end-to-end through fcwt, for steps with and
    /// without a whole inverse.
    #[test]
    fn ridge_lands_at_expected_r_whatever_the_step() {
        for step in [0.025, 0.03, 0.04, 0.05, 0.06, 0.07, 0.08, 0.1] {
            let n = (18.0 / step) as usize;
            let k: Vec<f64> = (0..n).map(|i| 1.0 + i as f64 * step).collect();
            let (r, wt) = ridge(&k);
            assert!((r - 2.5).abs() < 0.02, "{r:.3} at a step of {step}");
            assert!((wt.kstep - step).abs() < 1e-12);
            assert_eq!((wt.k, wt.interpolated), (k, false));
        }
    }

    #[test]
    fn uneven_steps_are_interpolated_onto_those_of_the_fourier_transform() {
        // Even steps of energy, as of χ(k) taken straight from the measured points.
        let of_energy = |e: f64| (0.262_468 * e).sqrt();
        let uneven: Vec<f64> = (4..1200).map(|i| of_energy(i as f64)).collect();
        let backwards: Vec<f64> = uneven.iter().rev().copied().collect();
        for k in [uneven, backwards] {
            let (r, wt) = ridge(&k);
            assert!((r - 2.5).abs() < 0.02, "{r:.3}");
            assert!(wt.interpolated);
            assert_eq!((wt.kstep, wt.k[0]), (0.05, of_energy(4.0)));
            let last = of_energy(1199.0) - wt.k[wt.k.len() - 1];
            assert!((0.0..0.05).contains(&last), "{last}");
        }
    }

    #[test]
    fn steps_are_even_to_three_decimals() {
        let step = 0.0333;
        let k = |off: f64| -> Vec<f64> {
            let mut k: Vec<f64> = (0..400).map(|i| step * i as f64).collect();
            k[200] += off;
            k
        };
        assert!(!ridge(&k(0.0009)).1.interpolated);
        assert!(ridge(&k(0.0011)).1.interpolated);
        let rounded: Vec<f64> = k(0.0).iter().map(|k| (k * 1e3).round() / 1e3).collect();
        assert!(!ridge(&rounded).1.interpolated);
    }

    #[test]
    fn the_surface_stands_each_sample_at_its_k_and_r() {
        let wt = WaveletTransform {
            k: vec![2.0, 3.0, 4.0],
            r: vec![3.0, 1.0],
            magnitude: vec![vec![0.0, 2.0, 1.0], vec![4.0, 0.5, 0.0]],
            max: 4.0,
            kstep: 0.05,
            interpolated: false,
        };
        let axes = surface_axes(&wt).unwrap();
        let mesh = surface(&axes, &wt);
        assert_eq!(mesh.value_data(), [0.0, 2.0, 1.0, 4.0, 0.5, 0.0]);
        let p = mesh.position_data();
        assert_eq!(p[1], axes.world([3.0, 2.0, 3.0]));
        assert_eq!(p[3], axes.world([2.0, 4.0, 1.0]));
        assert_eq!(p[3], [0.0, axes.world([0.0, 4.0, 0.0])[1], 0.0]);
    }

    #[test]
    fn rejects_bad_shapes_and_nyquist() {
        let chi = vec![0.0; 40];
        let base = WaveletParams {
            kweight: 0,
            rmin: 1.0,
            rmax: 4.0,
            nr: 64,
            bandwidth: 1.0,
        };
        for step in [0.05, 0.07, 0.3] {
            let k: Vec<f64> = (0..40).map(|i| i as f64 * step).collect();
            let to = |rmax| morlet_cwt(&k, &chi, &WaveletParams { rmax, ..base });
            // mismatched lengths
            assert!(morlet_cwt(&k, &chi[..30], &base).is_none());
            // rmin >= rmax
            assert!(to(1.0).is_none());
            // A wave needs two samples: 2·rmax·step may not exceed π.
            let nyquist = PI / (2.0 * step);
            assert!(to(0.999 * nyquist).is_some(), "at a step of {step}");
            assert!(to(1.001 * nyquist).is_none(), "at a step of {step}");
        }
        // too short, as given and on even steps
        let short: Vec<f64> = (0..7).map(|i| i as f64 * 0.05).collect();
        assert!(morlet_cwt(&short, &chi[..7], &base).is_none());
        let narrow: Vec<f64> = (0..40).map(|i| 1e-4 * (i * i) as f64).collect();
        assert!(morlet_cwt(&narrow, &chi, &base).is_none());
    }

    #[test]
    fn to_csv_labels_k_header_and_r_rows() {
        let wt = WaveletTransform {
            k: vec![0.0, 0.05],
            r: vec![3.0, 1.0],
            magnitude: vec![vec![1.0, 2.0], vec![3.0, 4.0]],
            max: 4.0,
            kstep: 0.05,
            interpolated: false,
        };
        let csv = wt.to_csv(false);
        let lines: Vec<&str> = csv.lines().collect();
        // Header + one row per R.
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "R\\k,0.0000,0.0500");
        // Each data row: its R value, then one |W| per k column.
        assert!(lines[1].starts_with("3.0000,"));
        assert!(lines[2].starts_with("1.0000,"));
        assert_eq!(lines[1].split(',').count(), 3);
        assert_eq!(lines[2].split(',').count(), 3);

        let marked = wt.to_csv(true);
        let (heading, rows) = marked.split_once('\n').unwrap();
        assert_eq!(
            heading,
            "R\\k (groups changed or removed since the run),0.0000,0.0500"
        );
        assert_eq!(rows, csv.split_once('\n').unwrap().1);
    }

    #[test]
    fn plasma_is_monotone_endpoints() {
        assert_eq!(plasma(0.0), Color32::from_rgb(13, 8, 135));
        assert_eq!(plasma(1.0), Color32::from_rgb(240, 249, 33));
        // clamps out-of-range
        assert_eq!(plasma(-1.0), Color32::from_rgb(13, 8, 135));
        assert_eq!(plasma(2.0), Color32::from_rgb(240, 249, 33));
    }
}
