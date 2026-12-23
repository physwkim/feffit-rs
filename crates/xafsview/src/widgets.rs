//! Shared action-button styling: a group of action buttons is uniform width and
//! the form's main verb is a *primary* button filled with the theme's selection
//! colour — the same accent that marks the selected tab and toggles, so the UI
//! has one accent language instead of a second competing one.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut, RangeInclusive};
use std::path::{Path, PathBuf};
use std::rc::Rc;
#[cfg(test)]
use std::{collections::BTreeSet, panic::Location, sync::Mutex};

use eframe::egui::emath::{Numeric, format_with_decimals_in_range};
use eframe::egui::{self, Response, Vec2};
use feffit::xasproc::mathutils::finite_span;

use crate::group_tools::group_rows;
use crate::session::{Groups, fresh};

/// Uniform button size for a form's action row (Autobk / Feffit / Feff / Atoms).
pub const ROW_BTN: Vec2 = Vec2::new(112.0, 28.0);
/// "Browse…" button size for the Folders rows (그림 1-2-6 labelled these "push";
/// relabelled to the conventional Browse verb so the action reads clearly).
pub const BROWSE_BTN: Vec2 = Vec2::new(76.0, 22.0);

/// Uniform numeric-field width for the parameter form grids. Qt spin boxes in
/// a form are equal-width; egui's field hugs its text, so a column of them
/// renders ragged ("3.0" narrower than "14.0"). Doubles as the grids'
/// `min_col_width` so the label columns line up across side-by-side grids.
pub const NUM_FIELD_W: f32 = 64.0;

/// Make every [`NumberField`] in this scope render [`NUM_FIELD_W`] wide instead
/// of hugging its text (its minimum width is `interact_size.x`). Call at the
/// top of a form grid's closure; the tweak ends with that scope.
pub fn uniform_num_fields(ui: &mut egui::Ui) {
    ui.spacing_mut().interact_size.x = NUM_FIELD_W;
}

/// A number to drag or type. With [`NumberSlider`] the app's only number
/// fields: egui's own write the text they show back when they are left, which
/// rounds a value nobody touched.
#[must_use = "add it to a ui"]
pub struct NumberField<'a> {
    field: egui::DragValue<'a>,
    text: NumberText<'a>,
    #[cfg(test)]
    made: &'static Location<'static>,
}

/// A slider with its number beside it, which is a [`NumberField`] in all but
/// type.
#[must_use = "add it to a ui"]
pub struct NumberSlider<'a> {
    slider: egui::Slider<'a>,
    #[cfg(test)]
    made: &'static Location<'static>,
}

/// Where the fields that had the focus are made, for the sweep that has to
/// enter every one.
#[cfg(test)]
pub static ENTERED: Mutex<BTreeSet<&Location<'_>>> = Mutex::new(BTreeSet::new());

/// A number field that takes any number.
#[cfg_attr(test, track_caller)]
pub fn number<N: Numeric>(value: &mut N) -> NumberField<'_> {
    NumberField {
        field: egui::DragValue::new(value),
        text: NumberText::default(),
        #[cfg(test)]
        made: Location::caller(),
    }
}

/// A number field that holds what the user drags or types to `range`, but
/// shows a setting outside it (one read from a file or set over MCP) as it
/// is: egui would otherwise move it into the range just by drawing it.
#[cfg_attr(test, track_caller)]
pub fn bounded<N: Numeric>(value: &mut N, range: RangeInclusive<N>) -> NumberField<'_> {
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
    NumberField {
        field: field.range(range).clamp_existing_to_range(false),
        text: NumberText::default(),
        #[cfg(test)]
        made: Location::caller(),
    }
}

/// A slider over `range`.
#[cfg_attr(test, track_caller)]
pub fn slider<N: Numeric>(value: &mut N, range: RangeInclusive<N>) -> NumberSlider<'_> {
    NumberSlider {
        slider: egui::Slider::new(value, range),
        #[cfg(test)]
        made: Location::caller(),
    }
}

/// A slider for a value of a signal: its rail ends at `rail`, which goes by the
/// signal's size ([`signal_unit`]). A value past that stays, and any of `range`
/// can be typed.
#[cfg_attr(test, track_caller)]
pub fn signal_slider(value: &mut f64, range: RangeInclusive<f64>, rail: f64) -> NumberSlider<'_> {
    let (lo, hi) = range.into_inner();
    let get_set = move |v: Option<f64>| {
        if let Some(v) = v {
            *value = v.clamp(lo, hi);
        }
        *value
    };
    NumberSlider {
        slider: egui::Slider::from_get_set(lo..=rail.min(hi), get_set)
            .clamping(egui::SliderClamping::Never),
        #[cfg(test)]
        made: Location::caller(),
    }
}

/// How far `values` reach: from the least to the greatest or, where they are
/// one but for rounding, from zero. `None` without a value other than zero.
pub fn extent(values: impl IntoIterator<Item = f64>) -> Option<f64> {
    let (lo, hi) = finite_span(values)?;
    let size = lo.abs().max(hi.abs());
    let extent = if hi - lo > 1e-9 * size { hi - lo } else { size };
    // The limits of a colour scale stand this far apart for zeros.
    (extent > 2.0 * f64::MIN_POSITIVE).then_some(extent)
}

/// What to multiply a step or a rail made for a signal near 1 by, for curves
/// of these [`extent`]s: the widest of them, or 1 where that is of a normalized
/// μ or a k-weighted χ, which at k³ reaches some hundreds.
pub fn signal_unit(extents: impl IntoIterator<Item = f64>) -> f64 {
    let widest = extents.into_iter().reduce(f64::max);
    widest
        .filter(|extent| !(0.1..1000.0).contains(extent))
        .unwrap_or(1.0)
}

impl<'a> NumberField<'a> {
    /// How far a drag by one point goes, which also sets the decimals shown.
    pub fn speed(mut self, speed: f64) -> Self {
        self.field = self.field.speed(speed);
        self
    }

    /// Hold the value to `range`, one it has outside it too.
    pub fn range<N: Numeric>(mut self, range: RangeInclusive<N>) -> Self {
        self.field = self.field.range(range);
        self
    }

    pub fn prefix(mut self, prefix: &str) -> Self {
        self.field = self.field.prefix(prefix);
        self
    }

    pub fn suffix(mut self, suffix: &str) -> Self {
        self.field = self.field.suffix(suffix);
        self
    }

    pub fn fixed_decimals(mut self, n: usize) -> Self {
        self.field = self.field.fixed_decimals(n);
        self
    }

    /// Show the value, with so many decimals, as `write` puts it.
    pub fn custom_formatter(
        mut self,
        write: impl Fn(f64, RangeInclusive<usize>) -> String + 'a,
    ) -> Self {
        self.text.write = Some(Box::new(write));
        self
    }

    /// Take a text typed for what `read` makes of it, `None` and NaN being no
    /// number.
    pub fn custom_parser(mut self, read: impl Fn(&str) -> Option<f64> + 'a) -> Self {
        self.text.read = Some(Box::new(read));
        self
    }
}

impl NumberSlider<'_> {
    pub fn text(mut self, text: &str) -> Self {
        self.slider = self.slider.text(text);
        self
    }

    pub fn step_by(mut self, step: f64) -> Self {
        self.slider = self.slider.step_by(step);
        self
    }
}

impl egui::Widget for NumberField<'_> {
    fn ui(self, ui: &mut egui::Ui) -> Response {
        let id = ui.next_auto_id();
        let (write, read) = self.text.gated(ui, Some(id));
        let r = ui.add(self.field.custom_formatter(write).custom_parser(read));
        #[cfg(test)]
        if r.has_focus() {
            ENTERED.lock().unwrap().insert(self.made);
        }
        r
    }
}

impl egui::Widget for NumberSlider<'_> {
    fn ui(self, ui: &mut egui::Ui) -> Response {
        let known = ui.next_auto_id().with("number");
        let number = ui.data(|d| d.get_temp(known));
        let (write, read) = NumberText::default().gated(ui, number);
        let r = ui.add(self.slider.custom_formatter(write).custom_parser(read));
        // The number's id is the response's while the number, and not the
        // rail, has the focus.
        if r.has_focus() && egui::TextEdit::load_state(ui.ctx(), r.id).is_some() {
            ui.data_mut(|d| d.insert_temp(known, r.id));
            #[cfg(test)]
            ENTERED.lock().unwrap().insert(self.made);
        }
        r
    }
}

type Write<'a> = Box<dyn Fn(f64, RangeInclusive<usize>) -> String + 'a>;
type Read<'a> = Box<dyn Fn(&str) -> Option<f64> + 'a>;

/// How a field's number is written and read; egui's way where not set.
#[derive(Default)]
struct NumberText<'a> {
    write: Option<Write<'a>>,
    read: Option<Read<'a>>,
}

impl<'a> NumberText<'a> {
    /// The two for egui, which writes the number and then, on a frame of a
    /// field being typed in, reads the text if a key changed it. On the frames
    /// after the field was left it reads the text again to write it back: that
    /// one reads as no number, so nothing is set. `number` is the field's id,
    /// `None` until it was typed in.
    fn gated(self, ui: &egui::Ui, number: Option<egui::Id>) -> (Write<'a>, Read<'a>) {
        let Self { write, read } = self;
        let ctx = ui.ctx().clone();
        let typed_in = Rc::new(Cell::new(false));
        let is_typed_in = typed_in.clone();
        let write = move |v, decimals| {
            typed_in.set(number.is_none_or(|id| ctx.memory(|m| m.has_focus(id))));
            match &write {
                Some(write) => write(v, decimals),
                None => layout(v, decimals),
            }
        };
        let read = move |text: &str| {
            if !is_typed_in.get() {
                return None;
            }
            match &read {
                Some(read) => read(text).filter(|v| !v.is_nan()),
                None => read_number(text),
            }
        };
        (Box::new(write), Box::new(read))
    }
}

/// egui's own text of a number, but by its digits, as 2.5e-8, where the step
/// is that of a weak signal and the text would be mostly zeros.
pub fn layout(v: f64, decimals: RangeInclusive<usize>) -> String {
    let fine = *decimals.start() > 6;
    let text = format_with_decimals_in_range(v, decimals);
    match text.parse::<f64>() {
        Ok(v) if fine && v != 0.0 && v.abs() < 1e-4 => format!("{v:e}"),
        Ok(v) if fine => v.to_string(),
        _ => text,
    }
}

/// egui's own reading of a number: spaces group digits, and a typographic
/// minus is one. "inf" and "nan" are none here.
fn read_number(text: &str) -> Option<f64> {
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let number: f64 = text.replace('\u{2212}', "-").parse().ok()?;
    number.is_finite().then_some(number)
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

/// The widgets of `row` known by what it shows, `key`, so a change of the list
/// leaves the keyboard on them; `Ui::push_id` would mix in the row's place.
pub fn keyed_row<R>(
    ui: &mut egui::Ui,
    key: impl egui::AsIdSalt,
    row: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let id = ui.unique_id().with(key);
    ui.scope_builder(egui::UiBuilder::new().scope_id(id), row)
        .inner
}

/// A list with a `row` for each of `items`, each a [`keyed_row`]; rows of one
/// key are told apart by their order. The whole list counts as one widget, so
/// its length does not take the keyboard from the controls after it.
pub fn keyed_rows<T, K: egui::AsIdSalt>(
    ui: &mut egui::Ui,
    items: impl IntoIterator<Item = T>,
    key: impl Fn(&T) -> K,
    mut row: impl FnMut(&mut egui::Ui, T),
) {
    let mut met = HashMap::new();
    ui.scope(|ui| {
        for item in items {
            let key = key(&item);
            let nth: &mut usize = met.entry(egui::IdSalt::new(&key)).or_default();
            keyed_row(ui, (key, *nth), |ui| row(ui, item));
            *nth += 1;
        }
    });
}

/// What there is to show of `shown`, or nothing. It counts as one widget there
/// or not, so its coming and going leaves the keyboard on the controls after it.
pub fn when_some<T, R>(
    ui: &mut egui::Ui,
    shown: Option<T>,
    show: impl FnOnce(&mut egui::Ui, T) -> R,
) -> Option<R> {
    let Some(shown) = shown else {
        ui.skip_ahead_auto_ids(1);
        return None;
    };
    Some(ui.scope(|ui| show(ui, shown)).inner)
}

/// A row of a table the user edits, known by a number given when it is added,
/// as any of its fields can be typed over. The number is never copied: a clone
/// of the table is of its values.
pub struct Numbered<T> {
    number: u64,
    row: T,
}

impl<T> Numbered<T> {
    pub fn new(row: T) -> Self {
        Self {
            number: fresh(),
            row,
        }
    }

    /// The rows of `table`, each a [`keyed_row`] with its place.
    pub fn rows(
        table: &mut [Self],
        ui: &mut egui::Ui,
        mut row: impl FnMut(&mut egui::Ui, usize, &mut T),
    ) {
        let rows = table.iter_mut().enumerate();
        keyed_rows(
            ui,
            rows,
            |(_, r)| r.number,
            |ui, (i, r)| row(ui, i, &mut r.row),
        );
    }

    /// The cell of the row under `column` in a grid, which has no `Ui` a row.
    pub fn cell<R>(
        &mut self,
        ui: &mut egui::Ui,
        column: &str,
        cell: impl FnOnce(&mut egui::Ui, &mut T) -> R,
    ) -> R {
        keyed_row(ui, (self.number, column), |ui| cell(ui, &mut self.row))
    }

    /// `rows` in place of those of `table`: one that is the `same` as one of
    /// the table keeps its number, those the same as each other in order.
    pub fn replace(table: &mut Vec<Self>, rows: Vec<T>, same: impl Fn(&T, &T) -> bool) {
        let mut old = std::mem::take(table);
        table.extend(rows.into_iter().map(
            |row| match old.iter().position(|was| same(was, &row)) {
                Some(i) => Self {
                    row,
                    ..old.remove(i)
                },
                None => Self::new(row),
            },
        ));
    }
}

impl<T> Deref for Numbered<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.row
    }
}

impl<T> DerefMut for Numbered<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.row
    }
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
    let rows = list.iter().enumerate();
    keyed_rows(
        ui,
        rows,
        |&(_, path)| path,
        |ui, (idx, path)| {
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
        },
    );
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

/// Render `groups` as a multi-select column of `selectable_label` rows: a plain
/// click toggles a row, a shift-click extends an inclusive range from the last
/// plain-clicked row (`anchor`). `sel` holds the places of the selected.
pub fn select_group_list(
    ui: &mut egui::Ui,
    groups: &Groups,
    sel: &mut HashSet<usize>,
    anchor: &mut Option<usize>,
) {
    let shift = ui.input(|i| i.modifiers.shift);
    group_rows(ui, groups, 0..groups.len(), |ui, idx| {
        let selected = sel.contains(&idx);
        if ui.selectable_label(selected, &groups[idx].label).clicked() {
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
    });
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
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Remove"));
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
    use eframe::egui::{Key, Modifiers, accesskit::Role};
    use egui_kittest::{Harness, kittest::Queryable};

    use super::*;

    type Draw = fn(&mut egui::Ui, &mut f64) -> Response;

    const NUMBER: Draw = |ui, v| ui.add(number(v).speed(0.1).suffix(" eV"));
    const BOUNDED: Draw = |ui, v| ui.add(bounded(v, 0.0..=20.0).speed(0.1));
    const FIXED: Draw = |ui, v| ui.add(number(v).fixed_decimals(1));
    const WRITTEN: Draw = |ui, v| ui.add(number(v).custom_formatter(|v, _| format!("{v:.0e}")));
    const SLIDER: Draw = |ui, v| ui.add(slider(v, 0.0..=20.0).text("b"));
    const WEAK: Draw = |ui, v| ui.add(signal_slider(v, 0.0..=20.0, 2e-7).text("b"));
    const FIELDS: [Draw; 6] = [NUMBER, BOUNDED, FIXED, WRITTEN, SLIDER, WEAK];

    /// `draw`'s field at `value`, with a button to focus instead.
    fn field(draw: Draw, value: f64) -> Harness<'static, f64> {
        let mut h = Harness::new_ui_state(
            move |ui, value| {
                let name = ui.label("a");
                draw(ui, value).labelled_by(name.id);
                let _ = ui.button("elsewhere");
            },
            value,
        );
        h.run();
        h
    }

    fn number_of(h: &Harness<'static, f64>) -> egui::Rect {
        h.get_by_role(Role::SpinButton).rect()
    }

    fn enter(h: &mut Harness<'static, f64>) {
        h.get_by_role(Role::SpinButton).click();
        h.run();
        assert!(h.get_by_role(Role::SpinButton).is_focused());
    }

    /// Select the text of the field being typed in, and type `text` over it.
    fn overtype(h: &Harness<'static, f64>, text: &str) {
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.key_press(Key::Backspace);
        h.event(egui::Event::Text(text.to_owned()));
    }

    type Leave = fn(&Harness<'static, f64>);
    const LEAVE: [(&str, Leave); 4] = [
        ("a click elsewhere", |h| h.get_by_label("elsewhere").click()),
        ("Enter", |h| h.key_press(Key::Enter)),
        ("Tab", |h| h.key_press(Key::Tab)),
        ("Escape", |h| h.key_press(Key::Escape)),
    ];

    /// The numbers on screen, as the user reads them.
    fn texts(h: &Harness<'static, f64>) -> Vec<String> {
        let shapes = h.output().shapes.iter();
        let text = shapes.filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        });
        text.collect()
    }

    /// The value has more digits than any of the fields shows, and is outside
    /// what a bounded one takes.
    #[test]
    fn a_field_entered_and_left_keeps_its_value() {
        for (n, draw) in FIELDS.into_iter().enumerate() {
            for value in [8.784204, 8784.204567] {
                // A slider pulls a value into its range by drawing it.
                let mut h = field(draw, value);
                let value = *h.state();
                for (how, leave) in LEAVE {
                    // Twice: a slider learns its number's id the first time.
                    for _ in 0..2 {
                        enter(&mut h);
                        leave(&h);
                        h.run();
                        assert!(!h.get_by_role(Role::SpinButton).is_focused(), "{how}");
                        assert_eq!(*h.state(), value, "field {n} left by {how}");
                    }
                }
            }
        }
    }

    /// Typed over, whether or not the field is left in the frame of the text,
    /// and down to the text it showed at first.
    #[test]
    fn a_number_typed_is_taken() {
        for (n, draw) in FIELDS.into_iter().enumerate() {
            for (how, leave) in LEAVE {
                let mut h = field(draw, 8.784204);
                enter(&mut h);
                overtype(&h, " 1 2.25");
                h.run();
                leave(&h);
                h.run();
                assert_eq!(*h.state(), 12.25, "field {n} left by {how}");
            }
            let mut h = field(draw, 8.784204);
            enter(&mut h);
            overtype(&h, "\u{2212}0");
            overtype(&h, "12.25");
            h.key_press(Key::Enter);
            h.run();
            assert_eq!(*h.state(), 12.25, "field {n}");
        }
        let mut h = field(NUMBER, 8.784204);
        let shown = "8.784";
        assert!(texts(&h).iter().any(|t| t.starts_with(shown)));
        enter(&mut h);
        overtype(&h, shown);
        h.run();
        LEAVE[0].1(&h);
        h.run();
        assert_eq!(*h.state(), 8.784);
        let mut h = field(NUMBER, 8.7841);
        enter(&mut h);
        h.key_press(Key::End);
        h.event(egui::Event::Text("1".to_owned()));
        h.run();
        h.key_press(Key::Backspace);
        h.run();
        LEAVE[0].1(&h);
        h.run();
        assert_eq!(*h.state(), 8.784);
    }

    #[test]
    fn a_text_that_is_no_number_is_not_taken() {
        for (n, draw) in FIELDS.into_iter().enumerate() {
            let mut h = field(draw, 8.784204);
            enter(&mut h);
            overtype(&h, "x");
            h.run();
            h.key_press(Key::Enter);
            h.run();
            assert_eq!(*h.state(), 8.784204, "field {n}");
        }
    }

    /// The fields' own reading and writing changes nothing egui shows or does.
    #[test]
    fn a_field_shows_and_drags_as_egui_does() {
        const PAIRS: [(Draw, Draw); 3] = [
            (NUMBER, |ui, v| {
                ui.add(egui::DragValue::new(v).speed(0.1).suffix(" eV"))
            }),
            (FIXED, |ui, v| {
                ui.add(egui::DragValue::new(v).fixed_decimals(1))
            }),
            (SLIDER, |ui, v| {
                ui.add(egui::Slider::new(v, 0.0..=20.0).text("b"))
            }),
        ];
        for (n, (ours, egui)) in PAIRS.into_iter().enumerate() {
            for value in [0.0, -3.5, 8.784204, 12345.678901] {
                for modifiers in [Modifiers::NONE, Modifiers::SHIFT] {
                    let frames = [ours, egui].map(|draw| {
                        let mut h = field(draw, value);
                        let mut frames = vec![(texts(&h), *h.state())];
                        let at = number_of(&h).center();
                        h.event(egui::Event::ModifiersChanged(modifiers));
                        h.drag_at(at);
                        for x in [0.0, 0.0, 7.0, 13.0, 31.0, -9.0] {
                            h.hover_at(at + Vec2::new(x, 0.0));
                            h.run_steps(1);
                            frames.push((texts(&h), *h.state()));
                        }
                        h.drop_at(at);
                        h.run_steps(3);
                        frames.push((texts(&h), *h.state()));
                        frames
                    });
                    assert_eq!(frames[0], frames[1], "field {n} at {value}");
                    let moved: HashSet<_> = frames[0].iter().map(|(_, v)| v.to_bits()).collect();
                    assert!(moved.len() > 1, "field {n} at {value}: {moved:?}");
                }
            }
        }
    }

    /// A whole number is neither shown nor typed with decimals.
    #[test]
    fn a_field_for_whole_numbers_keeps_them_whole() {
        const FIELDS: [fn(&mut egui::Ui, &mut i32) -> Response; 3] = [
            |ui, n| ui.add(number(n)),
            |ui, n| ui.add(bounded(n, 0..=9)),
            |ui, n| ui.add(slider(n, 0..=9).text("b")),
        ];
        for draw in FIELDS {
            let ui = move |ui: &mut egui::Ui, n: &mut i32| {
                let name = ui.label("a");
                draw(ui, n).labelled_by(name.id);
            };
            let mut h = Harness::new_ui_state(ui, 3);
            h.run();
            for (typed, want) in [(None, 3), (Some("7"), 7), (Some("5.4"), 5)] {
                h.get_by_role(Role::SpinButton).click();
                h.run();
                if let Some(text) = typed {
                    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
                    h.event(egui::Event::Text(text.to_owned()));
                }
                h.key_press(Key::Enter);
                h.run();
                assert_eq!(*h.state(), want);
            }
        }
    }

    /// The arrow keys step a field to its range's end, never past it.
    #[test]
    fn an_arrow_key_steps_no_further_than_the_range() {
        let mut h = field(|ui, v| ui.add(bounded(v, 0.1..=100.0).speed(0.5)), 0.6);
        enter(&mut h);
        for _ in 0..4 {
            h.key_press(Key::ArrowDown);
        }
        h.run();
        assert_eq!(*h.state(), 0.1);
    }

    #[test]
    fn a_step_goes_by_the_widest_of_the_curves() {
        const NAN: f64 = f64::NAN;
        for (curves, unit) in [
            (&[&[0.0, 1.0][..]][..], 1.0),
            (&[&[-499.0, 500.0]], 1.0),
            (&[&[-500.0, 500.0]], 1e3),
            (&[&[0.0, 1.0], &[2e4, 6e6]], 5.98e6),
            (&[&[0.0, 0.1]], 1.0),
            (&[&[0.0, 0.09]], 0.09),
            (&[&[NAN, 1e-8, 3e-8]], 2e-8),
            (&[&[0.0, 1e-8], &[0.0, 3e-8], &[0.0]], 3e-8),
            (&[&[0.0, 1e-8], &[0.0, 2.0]], 1.0),
            // All one value, but for rounding.
            (&[&[-3e-8, -3e-8]], 3e-8),
            (&[&[1.0, 1.0 + 1e-15]], 1.0),
            (&[&[0.0, 0.0]], 1.0),
            (&[&[-f64::MIN_POSITIVE, f64::MIN_POSITIVE]], 1.0),
            (&[&[NAN]], 1.0),
            (&[], 1.0),
        ] {
            let extents = curves.iter().filter_map(|y| extent(y.iter().copied()));
            let got = signal_unit(extents);
            assert!((got / unit - 1.0).abs() < 1e-12, "{curves:?}: {got:e}");
        }
    }

    #[test]
    fn a_fine_step_shows_a_number_by_its_digits() {
        for (v, decimals, text) in [
            (2.5, 2..=4, "2.50"),
            (0.0, 2..=4, "0.00"),
            (2.5e-6, 6..=8, "0.0000025"),
            (2.5e-8, 10..=12, "2.5e-8"),
            (-2.034e-8, 12..=14, "-2.034e-8"),
            (0.5, 10..=12, "0.5"),
            (0.0, 10..=12, "0"),
            (f64::NAN, 10..=12, "NaN"),
        ] {
            assert_eq!(layout(v, decimals), text);
        }
    }
}
