//! The linear-combination window in a project file.

use feffit::project::{Field, Group, Member, ProjectError};

use super::shared::saved::ENERGY;
use super::{
    ERange, LcfFit, LcfForm, LcfResult, LcfSeries, LcfSettings, LcfView, LcfWindow, SeriesRow,
};
use crate::group_tools::{Marks, Pick, Said};
use crate::project::Part;
use crate::session::Kept;

pub struct LcfSaved {
    target: Pick,
    standards: Marks,
    use_flat: bool,
    range: ERange,
    bounded: bool,
    fit: Kept<LcfResult>,
    series: Kept<LcfSeries>,
    view: LcfView,
}

feffit::record! {
    struct LcfSaved: "NXcollection" {
        target, standards, use_flat, range, bounded, fit, series, view,
    }
}

feffit::record! {
    struct ERange: "NXparameters" { emin in "eV", emax in "eV", default in "eV" }
}

feffit::record! {
    enum LcfView { Fit = "fit", Series = "series" }
}

feffit::record! {
    struct LcfForm: "NXparameters" { use_flat, range in "eV", bounded }
}

feffit::record! {
    struct LcfSettings: "NXparameters" { target, standards, form }
}

feffit::record! {
    struct LcfResult: "NXprocess" { settings, fit } with a_weight_for_each_standard
}

feffit::record! {
    struct LcfFit: "NXcollection" {
        shared,
        weights,
        stderr,
        on_bound,
        total,
        rfactor,
        redchi as "reduced_chi_square",
    }
    "curves": "NXdata" { yfit as "fit" }
    with a_weight_for_each_spectrum
}

feffit::record! {
    struct LcfSeries: "NXprocess" { form, standards, rows, e0_notes }
    with the_same_standards_for_each_group
}

feffit::record! {
    struct SeriesRow: "NXcollection" { group, fit }
}

fn a_weight_for_each_standard(result: &LcfResult, _: &mut Group) -> Result<(), ProjectError> {
    let (found, wanted) = (result.fit.weights.len(), result.settings.standards.len());
    if found != wanted {
        let problem = format!("has {found} weights for {wanted} standards");
        return Err(ProjectError::at("/fit/weights", problem));
    }
    Ok(())
}

fn a_weight_for_each_spectrum(fit: &LcfFit, group: &mut Group) -> Result<(), ProjectError> {
    let weights = fit.weights.len();
    let Some((target, standards)) = fit.shared.rows().split_first() else {
        let problem = "has no spectrum, not even the target";
        return Err(ProjectError::at("/shared/curves/spectra", problem));
    };
    if weights != standards.len() {
        let problem = format!("has {weights} weights for {} standards", standards.len());
        return Err(ProjectError::at("/weights", problem));
    }
    group.check_length("stderr", "weights")?;
    if let Some(k) = fit.on_bound.iter().find(|&&k| k >= weights) {
        let problem = format!("has {k}, of {weights} weights counted from 0");
        return Err(ProjectError::at("/on_bound", problem));
    }
    group.check_length("curves/fit", ENERGY)?;
    // For other programs, which cannot draw one row of the table of spectra.
    if let Some(Member::Group(curves)) = group.members.get_mut("curves") {
        target.put("data", None, curves)?;
    }
    group.plot("curves", ENERGY, &["data", "fit"]);
    Ok(())
}

fn the_same_standards_for_each_group(
    series: &LcfSeries,
    _: &mut Group,
) -> Result<(), ProjectError> {
    let wanted = series.standards.len();
    for (i, row) in series.rows.iter().enumerate() {
        let found = row.fit.as_ref().map_or(wanted, |fit| fit.weights.len());
        if found != wanted {
            let problem =
                format!("has {found} weights for {wanted} standards at {i}, counted from 0");
            return Err(ProjectError::at("/rows", problem));
        }
    }
    Ok(())
}

impl Part for LcfWindow {
    const PLACE: &'static str = "lcf";
    type Saved = LcfSaved;

    fn saved(&self) -> LcfSaved {
        let LcfWindow {
            open: _,
            plot: _,
            target,
            components,
            use_flat,
            range,
            bounded,
            result,
            failed: _,
            series,
            view,
            saved: _,
            dirty: _,
            drawn: _,
        } = self;
        LcfSaved {
            target: *target,
            standards: components.clone(),
            use_flat: *use_flat,
            range: *range,
            bounded: *bounded,
            fit: result.clone(),
            series: series.clone(),
            view: *view,
        }
    }

    fn restore(&mut self, of: LcfSaved) {
        let LcfWindow {
            open: _,
            plot: _,
            target,
            components,
            use_flat,
            range,
            bounded,
            result,
            failed,
            series,
            view,
            saved,
            dirty,
            drawn: _,
        } = self;
        LcfSaved {
            target: *target,
            standards: *components,
            use_flat: *use_flat,
            range: *range,
            bounded: *bounded,
            fit: *result,
            series: *series,
            view: *view,
        } = of;
        *failed = Said::default();
        *saved = None;
        *dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use eframe::{egui, egui_wgpu::RenderState};
    use feffit::xasdata::{DataType, ReduceParams, XasGroup, reduce_group};

    use super::super::{LcfView, LcfWindow};
    use crate::group_tools::{Marks, Pick};
    use crate::project::stage::{FATES, Screen, Shown, Stage, damaged, is_marked, opened, screen};
    use crate::session::Session;

    impl Shown for LcfWindow {
        fn started(render_state: &RenderState) -> Self {
            let mut window = LcfWindow::new(render_state);
            window.open = true;
            window
        }

        fn shown(&mut self, ui: &mut egui::Ui, session: &Session) {
            self.show(ui.ctx(), &session.groups, &session.checked());
        }
    }

    /// An edge measured at `points` energies.
    fn edge(label: &str, shift: f64, points: usize) -> XasGroup {
        let energy: Vec<f64> = (0..points).map(|i| 8800.0 + 5.0 * i as f64).collect();
        let mu = energy
            .iter()
            .map(|&e| 1.0 / (1.0 + (-(e - 9000.0 - shift) / 4.0).exp()))
            .collect();
        XasGroup::from_mu(label, energy, mu)
    }

    /// Two mixtures, one of them with an E0 that is not among its energies, two
    /// standards, the second not measured as far, and a group not normalized.
    fn session() -> Session {
        let mut session = Session::new();
        for (label, shift, points, e0) in [
            ("mixture", 1.0, 80, None),
            ("other", 1.5, 80, Some(20_000.0)),
            ("a", 0.0, 80, None),
            ("b", 3.0, 45, None),
        ] {
            let mut group = edge(label, shift, points);
            group.data_type = DataType::Xanes;
            let mut with = ReduceParams::default();
            with.pre.e0 = e0;
            let ReduceParams {
                pre,
                autobk,
                ft,
                xftr,
            } = &with;
            reduce_group(&mut group, pre, autobk, ft, xftr, 0.0).unwrap();
            session.add_group(group);
        }
        session.add_group(edge("raw", 0.0, 80));
        session
    }

    /// The first mixture fitted, and after it a series of every group.
    fn fitted() -> Screen<LcfWindow> {
        let mut h = screen::<LcfWindow>(session());
        let Stage { window, session } = h.state_mut();
        let groups = &session.groups;
        window.target = Pick::of(groups, Some(0));
        window.components = Marks::of(groups, [2, 3]);
        window.reseed(groups, true);
        window.range.emax = Some(9200.0);
        window.run(groups);
        window.run_series(groups, &[0, 4, 1]);
        assert!(window.result.get(groups).is_some());
        h
    }

    #[test]
    fn a_window_opens_as_it_was_saved() {
        let mut new = screen::<LcfWindow>(Session::new());
        opened(&mut new);

        for (mark, happens) in FATES {
            let mut h = fitted();
            happens(&mut h.state_mut().session, 2);
            for view in [LcfView::Fit, LcfView::Series] {
                h.state_mut().window.view = view;
                h.state_mut().window.dirty = true;
                let other = opened(&mut h);
                is_marked(&other, mark, "a");
                let [there, here] = [&other, &h].map(|h| {
                    let Stage { window, session } = h.state();
                    window.series_text(&session.groups)
                });
                assert_eq!(there, here);
                for said in ["raw: target not normalized", "is outside its energies"] {
                    assert!(there.contains(said), "{said}: {there}");
                }
            }
        }
    }

    #[test]
    fn what_a_file_has_wrong_is_refused_or_shown() {
        let mut h = fitted();
        for view in [LcfView::Fit, LcfView::Series] {
            h.state_mut().window.view = view;
            let taken = damaged(&mut h, |window, session| {
                window.series_text(&session.groups);
                let args = serde_json::from_value(serde_json::json!({ "run": false }));
                let _ = window.apply_mcp(&session.groups, &[0], &args.unwrap());
                window.run(&session.groups);
            });
            let of_a_fit = ["on_bound", "shared/cut_by"];
            let of = |fit| of_a_fit.map(|list| format!("{fit}/{list}: one fewer"));
            let mut wanted = Vec::from(of("fit/fit"));
            wanted.push("series/e0_notes: one fewer".to_owned());
            wanted.extend(of("series/rows/00003/fit"));
            wanted.extend(["series/rows: one fewer", "standards: one fewer"].map(str::to_owned));
            assert_eq!(taken, wanted);
        }
    }
}
