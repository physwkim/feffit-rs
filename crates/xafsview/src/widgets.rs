//! Shared action-button styling: a group of action buttons is uniform width and
//! the form's main verb is a *primary* button filled with the theme's selection
//! colour — the same accent that marks the selected tab and toggles, so the UI
//! has one accent language instead of a second competing one.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Response, Vec2};

/// Uniform button size for a form's action row (Autobk / Feffit / Feff / Atoms).
pub const ROW_BTN: Vec2 = Vec2::new(112.0, 28.0);
/// "Browse…" button size for the Folders rows (그림 1-2-6 labelled these "push";
/// relabelled to the conventional Browse verb so the action reads clearly).
pub const BROWSE_BTN: Vec2 = Vec2::new(76.0, 22.0);

/// Uniform numeric-field width for the parameter form grids. Qt spin boxes in
/// a form are equal-width; egui's `DragValue` hugs its text, so a column of
/// them renders ragged ("3.0" narrower than "14.0"). Doubles as the grids'
/// `min_col_width` so the label columns line up across side-by-side grids.
pub const NUM_FIELD_W: f32 = 64.0;

/// Make every `DragValue` in this scope render [`NUM_FIELD_W`] wide instead of
/// hugging its text (a DragValue's minimum width is `interact_size.x`). Call
/// at the top of a form grid's closure; the tweak ends with that scope.
pub fn uniform_num_fields(ui: &mut egui::Ui) {
    ui.spacing_mut().interact_size.x = NUM_FIELD_W;
}

/// A number field that holds what the user drags or types to `range`, but
/// shows a setting outside it (one read from a file or set over MCP) as it
/// is: egui would otherwise move it into the range just by drawing it.
pub fn bounded<N: egui::emath::Numeric>(
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
) -> egui::DragValue<'_> {
    let (a, b) = (range.start().to_f64(), range.end().to_f64());
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    // egui clamps a drag or a typed number, but not an arrow-key step.
    let field = egui::DragValue::from_get_set(move |v| {
        if let Some(v) = v {
            *value = N::from_f64(v.clamp(lo, hi));
        }
        value.to_f64()
    });
    let field = if N::INTEGRAL {
        field.max_decimals(0).speed(0.25)
    } else {
        field
    };
    field.range(range).clamp_existing_to_range(false)
}

/// A fixed-minimum-size plain button, so a row of action buttons is uniform.
pub fn action(ui: &mut egui::Ui, text: &str, size: Vec2) -> Response {
    ui.add(egui::Button::new(text).min_size(size))
}

/// A fixed-minimum-size button, enabled only when `enabled`.
pub fn action_enabled(ui: &mut egui::Ui, text: &str, size: Vec2, enabled: bool) -> Response {
    ui.add_enabled(enabled, egui::Button::new(text).min_size(size))
}

/// The primary-action button (the form's main verb), enabled-gated. Filled with
/// the theme's selection colour so the one accent marks tabs, toggles, and the
/// main verb alike — and tracks the dark/light toggle for free.
pub fn primary(ui: &mut egui::Ui, text: &str, size: Vec2, enabled: bool) -> Response {
    let fill = ui.visuals().selection.bg_fill;
    ui.add_enabled(enabled, egui::Button::new(text).fill(fill).min_size(size))
}

/// The bare file name of `path`, for picker lists and legends.
pub fn file_name_of(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Render `list` as a multi-select column of file-name rows: a plain click
/// toggles a row, and a shift-click extends an inclusive range from the last
/// plain-clicked row (`anchor`). `hi` holds the highlighted paths. Ctrl/Cmd+A
/// selects the whole list while the pointer is over it (so in a two-pane picker
/// it targets the pane under the cursor, not both at once). Shared by the Plot
/// Data file picker and the Make-μ(E) batch picker (their two-pane transfer
/// lists). Resetting the lists should clear `anchor`, which stales on change.
pub fn select_list(
    ui: &mut egui::Ui,
    list: &[PathBuf],
    hi: &mut HashSet<PathBuf>,
    anchor: &mut Option<usize>,
) {
    let shift = ui.input(|i| i.modifiers.shift);
    for (idx, path) in list.iter().enumerate() {
        let selected = hi.contains(path);
        if ui.selectable_label(selected, file_name_of(path)).clicked() {
            match (shift, *anchor) {
                (true, Some(a)) => {
                    for p in &list[a.min(idx)..=a.max(idx)] {
                        hi.insert(p.clone());
                    }
                }
                _ => {
                    if !hi.remove(path) {
                        hi.insert(path.clone());
                    }
                    *anchor = Some(idx);
                }
            }
        }
    }
    // Ctrl/Cmd+A selects every item in the list the pointer is over. `command`
    // is Cmd on macOS / Ctrl elsewhere; `ctrl` also matches so a literal Ctrl+A
    // works on macOS too. Gated on hover so the shortcut hits the list under the
    // cursor rather than every `select_list` on screen.
    if ui.ui_contains_pointer()
        && ui.input(|i| (i.modifiers.command || i.modifiers.ctrl) && i.key_pressed(egui::Key::A))
    {
        for path in list {
            hi.insert(path.clone());
        }
    }
}

/// Render `labels` as a multi-select column of `selectable_label` rows keyed by
/// index: a plain click toggles a row, a shift-click extends an inclusive range
/// from the last plain-clicked row (`anchor`). `sel` holds the selected indices.
///
/// The index-keyed sibling of [`select_list`] — for a stable, append-only list
/// (e.g. the Feffit batch's session groups) where rows are identified by
/// position rather than by value, and don't move between panes. Resetting the
/// list should clear `anchor`, which stales on change.
pub fn select_index_list<'a>(
    ui: &mut egui::Ui,
    labels: impl Iterator<Item = &'a str>,
    sel: &mut HashSet<usize>,
    anchor: &mut Option<usize>,
) {
    let shift = ui.input(|i| i.modifiers.shift);
    for (idx, label) in labels.enumerate() {
        let selected = sel.contains(&idx);
        if ui.selectable_label(selected, label).clicked() {
            match (shift, *anchor) {
                (true, Some(a)) => {
                    for i in a.min(idx)..=a.max(idx) {
                        sel.insert(i);
                    }
                }
                _ => {
                    if !sel.remove(&idx) {
                        sel.insert(idx);
                    }
                    *anchor = Some(idx);
                }
            }
        }
    }
}

/// Maximum side length of a [`delete_box`] (shrinks to the interact height).
const DELETE_BOX_SIDE: f32 = 18.0;

/// A small square "remove" button: a bordered box with an ✕ painted inside.
/// Painted rather than set from a glyph because the default UI fonts lack ✕
/// (U+2715) and every box-with-✕ codepoint (☒/⊠/╳), which would render as a
/// missing-glyph tofu box. Use for any "remove this row" affordance.
pub fn delete_box(ui: &mut egui::Ui) -> Response {
    let side = ui.spacing().interact_size.y.min(DELETE_BOX_SIDE);
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let stroke = ui.style().interact(&resp).fg_stroke;
        let painter = ui.painter();
        painter.rect_stroke(
            rect,
            egui::CornerRadius::same(2),
            stroke,
            egui::StrokeKind::Inside,
        );
        let x = rect.shrink(side * 0.3);
        painter.line_segment([x.left_top(), x.right_bottom()], stroke);
        painter.line_segment([x.right_top(), x.left_bottom()], stroke);
    }
    resp
}

#[cfg(test)]
mod tests {
    /// Drawing a field leaves a value set outside its drag range as set.
    #[test]
    fn a_bounded_field_keeps_a_value_outside_its_range() {
        let mut h = egui_kittest::Harness::new_ui_state(
            |ui, v: &mut f64| {
                let name = ui.label("thickness");
                ui.add(super::bounded(v, 0.01..=1e6)).labelled_by(name.id);
            },
            0.005,
        );
        h.run();
        assert_eq!(*h.state(), 0.005);
    }

    /// The arrow keys step a field to its range's end, never past it.
    #[test]
    fn an_arrow_key_steps_no_further_than_the_range() {
        use egui_kittest::kittest::Queryable;
        let mut h = egui_kittest::Harness::new_ui_state(
            |ui, v: &mut f64| {
                let name = ui.label("a");
                ui.add(super::bounded(v, 0.1..=100.0).speed(0.5))
                    .labelled_by(name.id);
            },
            0.6,
        );
        h.get_by_label("a").click();
        h.run();
        for _ in 0..4 {
            h.key_press(egui::Key::ArrowDown);
        }
        h.run();
        assert_eq!(*h.state(), 0.1);
    }
}
