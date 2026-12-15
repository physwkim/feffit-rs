//! Detached pop-up windows shown as native OS viewports.
//!
//! An `egui::Window` lives inside the main viewport, so it can never be dragged
//! outside the main application window. To make every pop-up (periodic table,
//! LCF/PCA, XANES, MBACK, the calculators, Plot Data, wavelet, the 3D site
//! viewer, …) a real OS window that can move anywhere on screen, each is shown
//! through [`detached`], which opens an egui *immediate viewport*. Routing them
//! all through one helper keeps the viewport-id and open/close discipline in a
//! single place — a pop-up cannot accidentally stay clamped to the main window.

use eframe::egui;

/// Show `add_contents` in a native OS window (an egui immediate viewport) that
/// can be moved anywhere on screen, independent of the main window.
///
/// `open` is set to `false` when the user closes the viewport with its window
/// close button. `id_source` must be unique per pop-up — it seeds the
/// [`egui::ViewportId`]. `default_size` is the initial inner size in points.
///
/// The body runs every frame the parent paints (an immediate viewport), so it
/// may borrow application state mutably exactly like an `egui::Window` closure.
/// If the backend cannot open separate OS windows, egui falls back to an
/// embedded window inside the main viewport, so the pop-up still works.
///
/// Reopen discipline: an immediate viewport closed via its window button cannot
/// be reliably recreated under the *same* [`egui::ViewportId`] — eframe/winit
/// races the old OS window's teardown against the recreate, so the reopened
/// window immediately closes itself again ("won't reopen after closing"). So
/// every fresh open gets a new generation, and with it a new `ViewportId`; see
/// [`open_generation`]. The generation is stable while the window stays open,
/// so it does not recreate (flicker) each frame.
pub fn detached(
    ctx: &egui::Context,
    id_source: &str,
    title: &str,
    open: &mut bool,
    default_size: [f32; 2],
    mut add_contents: impl FnMut(&mut egui::Ui),
) {
    if !*open {
        return;
    }
    let state_id = egui::Id::unique(("detached_open_state", id_source));
    let generation = open_generation(ctx, state_id);
    let viewport_id = egui::ViewportId::from_hash_of((id_source, generation));
    let builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(default_size);
    ctx.show_viewport_immediate(viewport_id, builder, |ui, _class| {
        add_contents(ui);
        if ui.ctx().input(|i| i.viewport().close_requested()) {
            *open = false;
            record_os_close(ui.ctx(), state_id, generation);
        }
    });
}

/// The generation for a window shown in this pass of its parent viewport.
///
/// egui drops a child viewport at the end of every parent pass that did not
/// show it, so a window not shown in the previous pass is a fresh open and gets
/// the next generation, however its caller hid it. The state is
/// `(parent pass it was last shown in, generation)`, with no pass after the OS
/// close button, which the backend acts on even if it is shown again at once.
fn open_generation(ctx: &egui::Context, state_id: egui::Id) -> u64 {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| {
        let (last, g) = d
            .get_temp::<(Option<u64>, u64)>(state_id)
            .unwrap_or((None, 0));
        let alive = last.is_some_and(|p| pass.saturating_sub(p) <= 1);
        let g = if alive { g } else { g.wrapping_add(1) };
        d.insert_temp(state_id, (Some(pass), g));
        g
    })
}

fn record_os_close(ctx: &egui::Context, state_id: egui::Id, generation: u64) {
    ctx.data_mut(|d| d.insert_temp(state_id, (None::<u64>, generation)));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One parent pass, showing the window (returning its generation) or not.
    fn pass(ctx: &egui::Context, shown: bool) -> Option<u64> {
        let id = egui::Id::unique("w");
        let mut g = None;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            if shown {
                g = Some(open_generation(ui.ctx(), id));
            }
        });
        out.textures_delta.clear();
        g
    }

    #[test]
    fn generation_changes_only_on_a_fresh_open() {
        let ctx = egui::Context::default();
        let first = pass(&ctx, true);
        assert_eq!(pass(&ctx, true), first, "stays open: same viewport");
        pass(&ctx, false);
        let reopened = pass(&ctx, true);
        assert_ne!(reopened, first, "hidden for a pass: new viewport");
        record_os_close(&ctx, egui::Id::unique("w"), reopened.unwrap());
        assert_ne!(pass(&ctx, true), reopened, "OS close then immediate reopen");
    }
}
