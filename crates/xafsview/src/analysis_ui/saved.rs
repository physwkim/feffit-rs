//! The windows of the linear combinations and of the component analysis in a
//! project file.

use feffit::project::{Field, Group, Member, PlaceInList, ProjectError};

use super::shared::saved::{ENERGY, SPECTRA};
use super::{
    ERange, LcfFit, LcfForm, LcfResult, LcfSeries, LcfSettings, LcfView, LcfWindow, PcaReco,
    PcaSettings, PcaTrained, PcaWindow, SeriesRow, fittable,
};
use crate::group_tools::{Marks, Pick, Said};
use crate::project::Part;
use crate::session::{Input, Kept};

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
    struct ERange: "NXparameters" { emin in "eV", emax in "eV", default: ends as "default_e" in "eV" }
}

feffit::record! {
    enum LcfView { Fit = "fit", Series = "series" }
}

feffit::record! {
    struct LcfForm: "NXparameters" { use_flat, range: ends as "e" in "eV", bounded }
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
        on_bound: place,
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

fn a_weight_for_each_standard(result: &LcfResult, group: &mut Group) -> Result<(), ProjectError> {
    let LcfSettings {
        target, standards, ..
    } = &result.settings;
    let (found, wanted) = (result.fit.weights.len(), standards.len());
    if found != wanted {
        let problem = format!("has {found} weights for {wanted} standards");
        return Err(ProjectError::at("/fit/weights", problem));
    }
    let Some(target) = target else {
        return Err(ProjectError::at(
            "/settings/target",
            "is of a fit, and unset",
        ));
    };
    let labels = labels([target].into_iter().chain(standards));
    group.label_rows(&format!("fit/{SPECTRA}"), &labels)
}

fn labels<'a>(of: impl IntoIterator<Item = &'a Input>) -> Vec<&'a str> {
    of.into_iter().map(|of| of.label.as_str()).collect()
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
    if let Some(&k) = fit.on_bound.iter().find(|&&k| k >= weights) {
        let problem = format!("has {}, of {weights} weights", PlaceInList(k));
        return Err(ProjectError::at("/on_bound", problem));
    }
    group.check_length("curves/fit", ENERGY)?;
    // For other programs, which cannot draw one row of the table of spectra.
    if let Some(Member::Group(curves)) = group.members.get_mut("curves") {
        target.put("data", &[], curves)?;
    }
    group.plot("curves", ENERGY, &["data", "fit"]);
    Ok(())
}

fn the_same_standards_for_each_group(
    series: &LcfSeries,
    group: &mut Group,
) -> Result<(), ProjectError> {
    let wanted = series.standards.len();
    for (i, row) in series.rows.iter().enumerate() {
        let place = format!("rows/{}", PlaceInList(i).member());
        let found = row.fit.as_ref().map_or(wanted, |fit| fit.weights.len());
        if found != wanted {
            let problem = format!("has {found} weights for {wanted} standards");
            return Err(ProjectError::at(format!("/{place}"), problem));
        }
        let labels = labels([&row.group].into_iter().chain(&series.standards));
        group.label_rows(&format!("{place}/fit/{SPECTRA}"), &labels)?;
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

pub struct PcaSaved {
    training: Marks,
    use_flat: bool,
    emin: Option<f64>,
    emax: Option<f64>,
    ncomps: usize,
    unknown: Pick,
    trained: Kept<PcaTrained>,
    reconstruction: Kept<PcaReco>,
}

feffit::record! {
    struct PcaSaved: "NXcollection" {
        training,
        use_flat,
        emin in "eV",
        emax in "eV",
        ncomps: number as "components",
        unknown,
        trained,
        reconstruction,
    }
    with components_of_the_model
}

feffit::record! {
    struct PcaSettings: "NXparameters" { training, left_out, use_flat, range: ends as "e" in "eV" }
}

feffit::record! {
    struct PcaTrained: "NXprocess" { settings, shared, model } with a_model_of_its_spectra
}

feffit::record! {
    struct PcaReco: "NXprocess" {
        trained_on,
        left_out,
        unknown,
        ncomps: number as "components",
        shared,
        fit,
    }
    with a_fit_of_the_unknown
}

fn components_of_the_model(saved: &PcaSaved, _: &mut Group) -> Result<(), ProjectError> {
    let most = saved.trained.of_the_file().map(|t| fittable(&t.model));
    if (1..=most.unwrap_or(usize::MAX)).contains(&saved.ncomps) {
        return Ok(());
    }
    let most = most.map_or("any number".to_owned(), |most| most.to_string());
    let problem = format!("is {}, and a fit takes 1 to {most}", saved.ncomps);
    Err(ProjectError::at("/components", problem))
}

fn a_model_of_its_spectra(trained: &PcaTrained, group: &mut Group) -> Result<(), ProjectError> {
    let PcaTrained {
        settings,
        shared,
        model,
    } = trained;
    let bits = |rows: &[Vec<f64>]| -> Vec<Vec<u64>> {
        let bits = |row: &Vec<f64>| row.iter().map(|v| v.to_bits()).collect();
        rows.iter().map(bits).collect()
    };
    if bits(&model.ydat) != bits(shared.rows()) {
        let problem = "is not what the model was trained on";
        return Err(ProjectError::at("/shared/curves/spectra", problem));
    }
    let (found, wanted) = (settings.training.len(), model.ydat.len());
    if found != wanted {
        let problem = format!("has {found} groups for {wanted} spectra");
        return Err(ProjectError::at("/settings/training", problem));
    }
    group.label_rows(SPECTRA, &labels(&settings.training))?;
    group.plot("model/curves", ENERGY, &["components"]);
    Ok(())
}

fn a_fit_of_the_unknown(reco: &PcaReco, group: &mut Group) -> Result<(), ProjectError> {
    let (found, wanted) = (reco.fit.weights.len(), reco.ncomps);
    if found != wanted {
        let problem = format!("has {found} weights for {wanted} components");
        return Err(ProjectError::at("/fit/weights", problem));
    }
    group.label_rows(SPECTRA, &["mean", &reco.unknown.label])?;
    group.check_length("fit/curves/data", ENERGY)?;
    group.plot("fit/curves", ENERGY, &["data", "fit"]);
    Ok(())
}

impl Part for PcaWindow {
    const PLACE: &'static str = "pca";
    type Saved = PcaSaved;

    fn saved(&self) -> PcaSaved {
        let PcaWindow {
            open: _,
            plot: _,
            training,
            use_flat,
            emin,
            emax,
            ncomps,
            target,
            trained,
            reco,
            failed: _,
            dirty: _,
            drawn: _,
        } = self;
        PcaSaved {
            training: training.clone(),
            use_flat: *use_flat,
            emin: *emin,
            emax: *emax,
            ncomps: *ncomps,
            unknown: *target,
            trained: trained.clone(),
            reconstruction: reco.clone(),
        }
    }

    fn restore(&mut self, of: PcaSaved) {
        let PcaWindow {
            open: _,
            plot: _,
            training,
            use_flat,
            emin,
            emax,
            ncomps,
            target,
            trained,
            reco,
            failed,
            dirty,
            drawn: _,
        } = self;
        PcaSaved {
            training: *training,
            use_flat: *use_flat,
            emin: *emin,
            emax: *emax,
            ncomps: *ncomps,
            unknown: *target,
            trained: *trained,
            reconstruction: *reco,
        } = of;
        *failed = Said::default();
        *dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use eframe::{egui, egui_wgpu::RenderState};
    use feffit::project::{Group, Member, Value};
    use feffit::xasdata::{DataType, ReduceParams, XasGroup, reduce_group};

    use super::super::{LcfView, LcfWindow, PcaWindow};
    use crate::group_tools::{Marks, Pick};
    use crate::project::put_part;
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
    fn a_table_of_spectra_says_what_its_rows_are() {
        let mut root = Group::default();
        put_part(&mut root, &fitted().state().window).unwrap();
        put_part(&mut root, &reconstructed().state().window).unwrap();
        for (result, labels) in [
            ("lcf/fit/fit", vec!["mixture", "a", "b"]),
            ("lcf/series/rows/00003/fit", vec!["other", "a", "b"]),
            ("pca/trained", vec!["mixture", "a", "b"]),
            ("pca/reconstruction", vec!["mean", "other"]),
        ] {
            let place = format!("project/{result}/shared/curves/labels");
            let labels = labels.into_iter().map(str::to_owned).collect();
            let labels = Member::from(Value::Texts(labels));
            assert_eq!(root.member(&place), Some(&labels), "{result}");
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
    impl Shown for PcaWindow {
        fn started(render_state: &RenderState) -> Self {
            let mut window = PcaWindow::new(render_state);
            window.open = true;
            window
        }

        fn shown(&mut self, ui: &mut egui::Ui, session: &Session) {
            self.show(ui.ctx(), &session.groups);
        }
    }

    /// Trained on every group but the one that is then fitted.
    fn reconstructed() -> Screen<PcaWindow> {
        let mut h = screen::<PcaWindow>(session());
        let Stage { window, session } = h.state_mut();
        let groups = &session.groups;
        window.training = Marks::of(groups, [0, 2, 3, 4]);
        window.emin = Some(8900.0);
        window.train(groups);
        window.target = Pick::of(groups, Some(1));
        window.ncomps = 1;
        window.fit_unknown(groups);
        assert!(window.reco.get(groups).is_some());
        h
    }

    #[test]
    fn a_component_analysis_opens_as_it_was_saved() {
        let mut new = screen::<PcaWindow>(Session::new());
        opened(&mut new);

        let mut trained = reconstructed();
        trained.state_mut().window.reco.clear();
        trained.state_mut().window.dirty = true;
        opened(&mut trained);

        for (of, label) in [(1, "other"), (2, "a")] {
            for (mark, happens) in FATES {
                let mut h = reconstructed();
                happens(&mut h.state_mut().session, of);
                is_marked(&opened(&mut h), mark, label);
            }
        }
    }

    #[test]
    fn what_a_file_has_wrong_of_a_component_analysis_is_refused_or_shown() {
        let mut h = reconstructed();
        let taken = damaged(&mut h, |window, session| {
            let args = serde_json::from_value(serde_json::json!({}));
            let _ = window.apply_mcp(&session.groups, &args.unwrap());
            window.fit_unknown(&session.groups);
            window.train(&session.groups);
        });
        let wanted = [
            "reconstruction/left_out",
            "reconstruction/trained_on",
            "trained/settings/left_out",
            "trained/shared/cut_by",
            "training",
        ];
        assert_eq!(taken, wanted.map(|list| format!("{list}: one fewer")));
    }
}
