//! The 3D views of the wavelet map and of the Plot Data curves, on `rsplot`'s
//! [`SceneWidget`]. The data is scaled into one fixed box, so axes of very
//! different spans (hundreds of eV against a μ of about 1) are drawn at
//! comparable lengths, and the box's ticks are labelled in data units.

use eframe::egui::{self, Color32};
use eframe::egui_wgpu::RenderState;
use rsplot::core::scene3d::axes::{AxesChrome, AxisLabel, ticks};
use rsplot::{
    CameraFace, Colormap, ColormapMesh3D, GeometryItem, MeshDrawMode, Scene3dGeometry, Scene3dId,
    SceneWidget, Vec3,
};

/// The box the data is scaled into: x and z across, y up (the camera's up).
const WORLD: [f32; 3] = [1.6, 0.8, 1.0];

pub struct Axis {
    name: String,
    lo: f64,
    hi: f64,
    ticks: Vec<(f64, String)>,
}

impl Axis {
    /// An axis over the data span `[lo, hi]` with rounded ticks. A flat span is
    /// widened so its data sits mid-box.
    pub fn span(name: impl Into<String>, lo: f64, hi: f64) -> Self {
        let (lo, hi) = if hi > lo {
            (lo, hi)
        } else {
            let pad = lo.abs().max(1.0) * 0.5;
            (lo - pad, hi + pad)
        };
        let (at, labels) = ticks(lo, hi);
        Self {
            name: name.into(),
            lo,
            hi,
            ticks: at.into_iter().zip(labels).collect(),
        }
    }

    /// An axis numbering `1..=n` items, with whole-number ticks only.
    pub fn count(name: impl Into<String>, n: usize) -> Self {
        let n = n.max(1);
        let step = [1, 2, 5, 10, 20, 50, 100, 200, 500]
            .into_iter()
            .find(|s| n / s <= 6)
            .unwrap_or(1000);
        let pad = if n == 1 { 0.5 } else { 0.0 };
        Self {
            name: name.into(),
            lo: 1.0 - pad,
            hi: n as f64 + pad,
            ticks: (1..=n)
                .filter(|i| step == 1 || i % step == 0)
                .map(|i| (i as f64, i.to_string()))
                .collect(),
        }
    }

    fn world(&self, v: f64, d: usize) -> f32 {
        ((v - self.lo) / (self.hi - self.lo)) as f32 * WORLD[d]
    }
}

/// The three axes of a 3D view: x and z span the floor, y is the height.
pub struct Axes3d([Axis; 3]);

impl Axes3d {
    pub fn new(x: Axis, y: Axis, z: Axis) -> Self {
        Self([x, y, z])
    }

    pub fn world(&self, p: [f64; 3]) -> [f32; 3] {
        std::array::from_fn(|d| self.0[d].world(p[d], d))
    }

    /// The box, its dashed tick lines and the labels, as rsplot draws its own
    /// chrome but with the ticks at data values.
    fn chrome(&self, box_color: Color32, text_color: Color32) -> GeometryItem {
        let mut g = Scene3dGeometry::new();
        let (lo, hi) = bounds();
        g.add_bounding_box_with_axes((lo, hi), box_color);
        let tick_color = text_color.gamma_multiply(0.6);
        let off = WORLD.map(|w| -w / 20.0);
        let mut chrome = AxesChrome::default();
        for (d, axis) in self.0.iter().enumerate() {
            let mut mid = [0.0; 3];
            mid[d] = WORLD[d] * 0.5;
            chrome.axis_labels.push(AxisLabel {
                position: Vec3::new(mid[0], mid[1], mid[2]),
                text: axis.name.clone(),
            });
            for (t, text) in &axis.ticks {
                let mut base = [0.0; 3];
                base[d] = axis.world(*t, d);
                for e in (0..3).filter(|&e| e != d) {
                    let mut end = base;
                    end[e] = WORLD[e];
                    g.add_dashed_line(base, end, tick_color, 1.0, [5.0, 10.0], true);
                }
                let mut at = off;
                at[d] = base[d];
                chrome.tick_labels.push(AxisLabel {
                    position: Vec3::new(at[0], at[1], at[2]),
                    text: text.clone(),
                });
            }
        }
        g.add_axes_text(&chrome, text_color);
        GeometryItem::new(g)
    }
}

/// The smallest and largest finite value, if there is one.
pub fn finite_span(vs: impl IntoIterator<Item = f64>) -> Option<(f64, f64)> {
    vs.into_iter()
        .filter(|v| v.is_finite())
        .fold(None, |span, v| match span {
            None => Some((v, v)),
            Some((lo, hi)) => Some((f64::min(lo, v), f64::max(hi, v))),
        })
}

fn bounds() -> (Vec3, Vec3) {
    (
        Vec3::new(0.0, 0.0, 0.0),
        Vec3::new(WORLD[0], WORLD[1], WORLD[2]),
    )
}

/// A surface over a `rows × cols` grid whose node `(row, col)` is the data
/// point `at(row, col)`, coloured by its height (the y value), with a hole
/// around a node that is no number.
pub fn grid_surface(
    axes: &Axes3d,
    rows: usize,
    cols: usize,
    at: impl Fn(usize, usize) -> [f64; 3],
    colormap: Colormap,
) -> ColormapMesh3D {
    let mut positions = Vec::with_capacity(rows * cols);
    let mut values = Vec::with_capacity(rows * cols);
    for row in 0..rows {
        for col in 0..cols {
            let p = at(row, col);
            positions.push(axes.world(p));
            values.push(p[1]);
        }
    }
    let mut indices = Vec::with_capacity(rows.saturating_sub(1) * cols.saturating_sub(1) * 6);
    for row in 1..rows {
        for col in 1..cols {
            let [a, b, c, d] = [
                (row - 1) * cols + col - 1,
                (row - 1) * cols + col,
                row * cols + col - 1,
                row * cols + col,
            ]
            .map(|i| i as u32);
            for triangle in [[a, b, c], [b, d, c]] {
                let mut corners = triangle.iter().map(|&i| positions[i as usize]);
                if corners.all(|p| p.iter().all(|v| v.is_finite())) {
                    indices.extend(triangle);
                }
            }
        }
    }
    ColormapMesh3D::new()
        .with_data(
            &positions,
            &values,
            None,
            MeshDrawMode::Triangles,
            Some(&indices),
        )
        .with_colormap(colormap)
}

/// A curve through the data points `pts`, broken where a point is not finite.
pub fn polyline(
    axes: &Axes3d,
    pts: impl Iterator<Item = [f64; 3]>,
    color: Color32,
) -> GeometryItem {
    let mut g = Scene3dGeometry::new();
    let mut last: Option<[f32; 3]> = None;
    for p in pts {
        let here = p.iter().all(|v| v.is_finite()).then(|| axes.world(p));
        if let (Some(a), Some(b)) = (last, here) {
            g.add_wide_line(a, b, color, 2.0, true);
        }
        last = here;
    }
    GeometryItem::new(g)
}

/// A 3D view: an rsplot scene framed once on the fixed box, so a new content
/// keeps the user's rotation and zoom.
pub struct Scene3d {
    scene: SceneWidget,
    box_color: Color32,
    text_color: Color32,
}

impl Scene3d {
    pub fn new(render_state: &RenderState, id: Scene3dId) -> Self {
        let mut scene = SceneWidget::new(render_state, id);
        scene.set_box_visible(render_state, false);
        scene.set_bounds(render_state, bounds());
        scene.set_viewpoint(CameraFace::Side);
        Self {
            scene,
            box_color: Color32::from_gray(0xc0),
            text_color: Color32::WHITE,
        }
    }

    /// A white canvas with dark text, or the default dark one.
    pub fn set_light(&mut self, light: bool) {
        let (bg, fg, text) = if light {
            (Color32::WHITE, Color32::from_gray(0x60), Color32::BLACK)
        } else {
            (
                Color32::from_gray(51),
                Color32::from_gray(0xc0),
                Color32::WHITE,
            )
        };
        self.scene.set_background(bg);
        self.box_color = fg;
        self.text_color = text;
    }

    /// Replace what is drawn: the box for `axes`, then what `add` puts in.
    pub fn set_content(&mut self, axes: &Axes3d, add: impl FnOnce(&mut SceneWidget)) {
        self.clear();
        self.scene
            .add_item(axes.chrome(self.box_color, self.text_color));
        add(&mut self.scene);
    }

    pub fn clear(&mut self) {
        let root = self.scene.tree().root();
        self.scene.tree_mut().clear(root);
    }

    /// The view buttons, then the scene over the rest of `ui`.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("Reset view").clicked() {
                self.scene.set_viewpoint(CameraFace::Side);
            }
            rsplot::viewpoint_menu(ui, &mut self.scene);
            ui.weak("drag to rotate, Ctrl+drag to pan, wheel to zoom");
        });
        self.scene.show(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_spans_fill_the_box_whatever_their_units() {
        let axes = Axes3d::new(
            Axis::span("E", 8900.0, 9300.0),
            Axis::span("mu", 0.0, 1.5),
            Axis::count("file", 4),
        );
        assert_eq!(axes.world([8900.0, 0.0, 1.0]), [0.0; 3]);
        assert_eq!(axes.world([9300.0, 1.5, 4.0]), WORLD);
        assert_eq!(axes.world([9100.0, 0.75, 2.5]), WORLD.map(|w| w / 2.0));
    }

    #[test]
    fn a_span_skips_values_that_are_not_finite() {
        assert_eq!(
            finite_span([2.0, f64::NAN, -1.0, f64::INFINITY]),
            Some((-1.0, 2.0))
        );
        assert_eq!(finite_span([f64::NAN]), None);
    }

    #[test]
    fn a_flat_span_sits_mid_box() {
        let a = Axis::span("y", 2.0, 2.0);
        assert_eq!(a.world(2.0, 1), WORLD[1] / 2.0);
        assert!(!a.ticks.is_empty());
    }

    #[test]
    fn a_count_axis_ticks_whole_numbers_only() {
        let at = |n| -> Vec<f64> { Axis::count("f", n).ticks.iter().map(|t| t.0).collect() };
        assert_eq!(at(1), [1.0]);
        assert_eq!(at(3), [1.0, 2.0, 3.0]);
        assert_eq!(at(12), [2.0, 4.0, 6.0, 8.0, 10.0, 12.0]);
        assert_eq!(at(40), [10.0, 20.0, 30.0, 40.0]);
        let one = Axis::count("f", 1);
        assert_eq!(one.world(1.0, 2), WORLD[2] / 2.0);
    }

    #[test]
    fn a_grid_surface_has_two_triangles_per_cell() {
        let axes = Axes3d::new(
            Axis::span("x", 0.0, 2.0),
            Axis::span("y", 0.0, 1.0),
            Axis::span("z", 0.0, 1.0),
        );
        let mesh = grid_surface(
            &axes,
            2,
            3,
            |r, c| [c as f64, 0.5, r as f64],
            Colormap::new(rsplot::ColormapName::Plasma, 0.0, 1.0),
        );
        assert_eq!(mesh.len(), 6);
        assert_eq!(
            mesh.indices().unwrap(),
            [0, 1, 3, 1, 4, 3, 1, 2, 4, 2, 5, 4]
        );
        assert_eq!(mesh.value_data(), [0.5; 6]);
    }

    #[test]
    fn a_grid_surface_has_a_hole_around_a_node_that_is_no_number() {
        let axes = Axes3d::new(
            Axis::span("x", 0.0, 2.0),
            Axis::span("y", 0.0, 1.0),
            Axis::span("z", 0.0, 1.0),
        );
        let without = |gaps: &[(usize, usize)], v: f64| {
            let height = |at| if gaps.contains(&at) { v } else { 0.5 };
            let mesh = grid_surface(
                &axes,
                2,
                3,
                |r, c| [c as f64, height((r, c)), r as f64],
                Colormap::new(rsplot::ColormapName::Plasma, 0.0, 1.0),
            );
            assert_eq!(mesh.len(), 6);
            mesh.indices().unwrap().to_vec()
        };
        for v in [f64::NAN, f64::INFINITY] {
            assert_eq!(without(&[(0, 0)], v), [1, 4, 3, 1, 2, 4, 2, 5, 4]);
            assert_eq!(without(&[(0, 1)], v), [2, 5, 4]);
            assert_eq!(without(&[(0, 1), (1, 2)], v), [0u32; 0]);
        }
    }
}
