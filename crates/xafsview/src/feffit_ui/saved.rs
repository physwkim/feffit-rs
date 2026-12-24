//! A fit in a project file: its setup, and what a run of it made.

use feffit::project::{Group, Member, Number, PlaceInList, ProjectError, Stored};
use feffit::record;

use super::*;
use crate::project::Part;

type Done<T> = Result<T, ProjectError>;

record! {
    enum ParamKind { Vary = "vary", Fixed = "fixed", Expr = "expression" }
}

record! {
    enum FitMode { OnlyFt = "only FT", NoFit = "no fit", Fit = "fit" }
}

record! {
    enum PlotSpace { K = "k", R = "r", Q = "q", KQ = "k and q" }
}

record! {
    enum PlotPart { Mag = "magnitude", Re = "real", Im = "imaginary", Pha = "phase" }
}

record! {
    struct Bounds: "NXparameters" { min, max }
}

record! {
    struct ParamRow: "NXparameters" { name, kind, value, expr as "expression", bounds }
}

record! {
    struct PathLocal: "NXparameters" { kind, value, expr as "expression", enabled, bounds }
}

/// [`PathLocals`] by name.
struct NamedLocals {
    factor: PathLocal,
    sigma2: PathLocal,
    third: PathLocal,
    fourth: PathLocal,
}

record! {
    struct NamedLocals: "NXcollection" {
        factor as "coordination_factor",
        sigma2,
        third,
        fourth,
    } with units_of_locals
}

fn units_of_locals(_: &NamedLocals, group: &mut Group) -> Done<()> {
    for (local, units) in [
        ("sigma2", "angstrom^2"),
        ("third", "angstrom^3"),
        ("fourth", "angstrom^4"),
    ] {
        for value in ["value", "bounds/min", "bounds/max"] {
            group.describe(&format!("{local}/{value}"), "units", units);
        }
    }
    Ok(())
}

impl Stored for PathLocals {
    fn store(&self) -> Done<Member> {
        let PathLocals([factor, sigma2, third, fourth]) = self.clone();
        let named = NamedLocals {
            factor,
            sigma2,
            third,
            fourth,
        };
        named.store()
    }

    fn read(member: &Member) -> Done<PathLocals> {
        let NamedLocals {
            factor,
            sigma2,
            third,
            fourth,
        } = NamedLocals::read(member)?;
        Ok(PathLocals([factor, sigma2, third, fourth]))
    }
}

record! {
    struct FtSettings: "NXparameters" {
        kmin in "1/angstrom",
        kmax in "1/angstrom",
        kweight,
        dk in "1/angstrom",
        kwindow,
        rmin in "angstrom",
        rmax in "angstrom",
        dr in "angstrom",
        rwindow,
        fitspace,
    }
}

impl Stored for FeffData {
    fn store(&self) -> Done<Member> {
        self.0.store()
    }

    fn read(member: &Member) -> Done<FeffData> {
        FeffPath::read(member).map(|path| FeffData(Arc::new(path)))
    }
}

impl Stored for PathNumber {
    fn store(&self) -> Done<Member> {
        Number(self.get()).store()
    }

    fn read(member: &Member) -> Done<PathNumber> {
        let number = i64::read(member)?;
        PathNumber::new(number)
            .map_err(|problem| ProjectError::at("", format!("is {number}, and {problem}")))
    }
}

record! {
    struct PathRow: "NXcollection" {
        label,
        number,
        enabled,
        feff as "file",
        degen,
        e0,
        ei,
        deltar,
        s02_override as "s02",
        locals as "own_parameters",
    }
}

/// The variables of two paths with one number would have one name.
fn own_numbers(paths: &[PathRow]) -> Done<()> {
    let mut seen = std::collections::HashSet::new();
    match paths.iter().position(|path| !seen.insert(path.number)) {
        None => Ok(()),
        Some(i) => {
            let problem = format!("is {}, as of a path before it", paths[i].number);
            let number = ProjectError::at("/number", problem);
            Err(number.inside(&PlaceInList(i).member()).inside("paths"))
        }
    }
}

record! {
    struct ModelInputs: "NXcollection" {
        paths,
        params as "parameters",
        user_funcs as "user_functions",
        fit,
    } with model_numbers
}

fn model_numbers(model: &ModelInputs, _: &mut Group) -> Done<()> {
    own_numbers(&model.paths)
}

record! {
    struct FitInputs: "NXcollection" { ft as "ranges", model }
}

/// [`FeffitPlot`] with nothing where there is no model.
struct Curves {
    k: Vec<f64>,
    chi: Vec<f64>,
    fitted: Option<Vec<f64>>,
    data: XafsOutput,
    model: Option<XafsOutput>,
    kweight: i32,
    reduction: String,
}

record! {
    struct Curves: "NXcollection" { data, model, kweight, reduction }
    "chi_k": "NXdata" { k in "1/angstrom", chi as "data", fitted as "model" }
    with drawn_together
}

fn drawn_together(curves: &Curves, group: &mut Group) -> Done<()> {
    for place in ["chi_k/data", "chi_k/model"] {
        group.check_length(place, "chi_k/k")?;
    }
    group.plot("chi_k", "chi_k/k", &["data", "model"]);
    let Curves { data, model, .. } = curves;
    let Some(model) = model else {
        return Ok(());
    };
    for (place, of_model, of_data) in [
        ("/model/chi_r/r", &model.r, &data.r),
        ("/model/chi_q/q", &model.q, &data.q),
    ] {
        if !same_values(of_model, of_data) {
            return Err(ProjectError::at(place, "is not that of the data"));
        }
    }
    Ok(())
}

impl Stored for FeffitPlot {
    fn store(&self) -> Done<Member> {
        let FeffitPlot {
            data_k,
            data_chi,
            model_chi,
            data,
            model,
            kweight,
            has_model,
            reduction,
        } = self.clone();
        let curves = Curves {
            k: data_k,
            chi: data_chi,
            fitted: has_model.then_some(model_chi),
            data,
            model: has_model.then_some(model),
            kweight,
            reduction,
        };
        curves.store()
    }

    fn read(member: &Member) -> Done<FeffitPlot> {
        let Curves {
            k,
            chi,
            fitted,
            data,
            model,
            kweight,
            reduction,
        } = Curves::read(member)?;
        Ok(FeffitPlot {
            data_k: k,
            data_chi: chi,
            model_chi: fitted.unwrap_or_default(),
            has_model: model.is_some(),
            model: model.unwrap_or_else(|| data.clone()),
            data,
            kweight,
            reduction,
        })
    }
}

record! {
    struct Ran: "NXcollection" { summary, plot as "curves", result }
}

impl FitInputs {
    /// `ran`, made of these, with the paths of its result by their places in
    /// the list of all the paths, which is the one a file has, instead of in
    /// that of the fitted ones.
    pub(crate) fn in_file(&self, ran: Ran) -> Done<Ran> {
        let fitted = self.fitted_at();
        self.made(ran, |path| fitted.get(path).copied())
    }

    /// The other way round.
    pub(crate) fn out_of_file(&self, ran: Ran) -> Done<Ran> {
        let fitted = self.fitted_at();
        self.made(ran, |path| fitted.iter().position(|&at| at == path))
    }

    fn fitted_at(&self) -> Vec<usize> {
        let paths = self.model.iter().flat_map(|model| &model.paths);
        let fitted = paths.enumerate().filter(|(_, path)| path.enabled);
        fitted.map(|(at, _)| at).collect()
    }

    /// `ran` with its paths put `to` other places, if it is of these: it has a
    /// model if they do and a result if they were fitted, and what it gave for
    /// a path is of a path of theirs.
    fn made(&self, mut ran: Ran, to: impl Fn(usize) -> Option<usize>) -> Done<Ran> {
        let model = self.model.as_ref();
        let fitted = model.is_some_and(|model| model.fit);
        for (place, there, wanted, what) in [
            (
                "/curves/model",
                ran.plot.has_model,
                model.is_some(),
                "a model",
            ),
            ("/result", ran.result.is_some(), fitted, "a fit"),
        ] {
            if there != wanted {
                let is = if there { "set" } else { "not set" };
                let with = if wanted { "with" } else { "without" };
                let problem = format!("is {is}, and the setup is {with} {what}");
                return Err(ProjectError::at(place, problem));
            }
        }
        let params = ran.result.iter_mut().flat_map(|r| &mut r.path_params);
        for of in params {
            let has = |at, but: &str| format!("has {}, and {but}", PlaceInList(at));
            if of.dataset > 0 {
                let problem = has(of.dataset, "the setup is of one data set");
                let place = "/result/path_parameters/dataset";
                return Err(ProjectError::at(place, problem));
            }
            of.path = to(of.path).ok_or_else(|| {
                let problem = has(of.path, "that is no fitted path of the setup");
                ProjectError::at("/result/path_parameters/place_in_paths", problem)
            })?;
        }
        Ok(ran)
    }
}

/// A [`LastRun`] with its paths as [`FitInputs::in_file`] has them.
struct RunInFile {
    inputs: FitInputs,
    ran: Ran,
}

record! {
    struct RunInFile: "NXcollection" { inputs as "setup", ran as "run" }
}

impl Stored for LastRun {
    fn store(&self) -> Done<Member> {
        let LastRun { inputs, ran } = self.clone();
        let ran = inputs.in_file(ran).map_err(|e| e.inside("run"))?;
        RunInFile { inputs, ran }.store()
    }

    fn read(member: &Member) -> Done<LastRun> {
        let RunInFile { inputs, ran } = RunInFile::read(member)?;
        let ran = inputs.out_of_file(ran).map_err(|e| e.inside("run"))?;
        Ok(LastRun { inputs, ran })
    }
}

/// What a project keeps of [`FeffitUi`].
pub struct Tab {
    ft: FtSettings,
    paths: Vec<PathRow>,
    params: Vec<ParamRow>,
    user_funcs: String,
    fit_mode: FitMode,
    space: PlotSpace,
    part: PlotPart,
    show_range: bool,
    last_run: Option<LastRun>,
}

record! {
    struct Tab: "NXcollection" {
        ft as "ranges",
        paths,
        params as "parameters",
        user_funcs as "user_functions",
        fit_mode as "mode",
        space as "graph",
        part as "graph_part",
        show_range,
        last_run,
    } with tab_numbers
}

fn tab_numbers(tab: &Tab, _: &mut Group) -> Done<()> {
    own_numbers(&tab.paths)
}

impl Part for FeffitUi {
    const PLACE: &'static str = "feffit";
    type Saved = Tab;

    fn saved(&self) -> Tab {
        let FeffitUi {
            paths,
            params: _,
            ft,
            space,
            part,
            selected_path: _,
            user_funcs,
            fit_mode,
            report_view: _,
            text_view: _,
            param_undo: _,
            last_run,
            show_range,
        } = self;
        Tab {
            ft: ft.clone(),
            paths: paths.clone(),
            params: self.param_values(),
            user_funcs: user_funcs.clone(),
            fit_mode: *fit_mode,
            space: *space,
            part: *part,
            show_range: *show_range,
            last_run: last_run.clone(),
        }
    }

    fn restore(&mut self, saved: Tab) {
        let Tab {
            ft,
            paths,
            params,
            user_funcs,
            fit_mode,
            space,
            part,
            show_range,
            last_run,
        } = saved;
        *self = FeffitUi {
            paths,
            params: params.into_iter().map(Numbered::new).collect(),
            ft,
            space,
            part,
            selected_path: 0,
            user_funcs,
            fit_mode,
            report_view: None,
            text_view: None,
            param_undo: None,
            last_run,
            show_range,
        };
    }
}

/// What a project keeps of [`TabRunFits`].
pub struct GroupFits {
    focused: Option<Stamp>,
    others: Vec<GroupFit>,
}

struct GroupFit {
    of: Stamp,
    plot: FeffitPlot,
}

record! {
    struct GroupFits: "NXcollection" { focused, others }
}

record! {
    struct GroupFit: "NXcollection" { of as "group", plot as "curves" }
}

impl Part for TabRunFits {
    const PLACE: &'static str = "feffit_groups";
    type Saved = GroupFits;

    fn saved(&self) -> GroupFits {
        let TabRunFits { focused, others } = self;
        let others = others.iter().map(|(of, plot)| GroupFit {
            of: *of,
            plot: plot.clone(),
        });
        GroupFits {
            focused: *focused,
            others: others.collect(),
        }
    }

    fn restore(&mut self, saved: GroupFits) {
        let GroupFits { focused, others } = saved;
        let others = others.into_iter().map(|GroupFit { of, plot }| (of, plot));
        *self = TabRunFits {
            focused,
            others: others.collect(),
        };
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::LazyLock;

    use feffit::project::{Attribute, Data, Grid, Value};
    use feffit::xasdata::Folders;

    use super::super::tests::{FEFF0001, FEFF0002, cu_kchi};
    use super::*;
    use crate::project::{put_part, refused, reopened, restored, take_part};
    use crate::session::Session;

    const FILES: [(&str, &str); 2] = [("feff0001.dat", FEFF0001), ("feff0002.dat", FEFF0002)];

    /// The tab set to fit both files, which are gone from the disk again.
    fn fitting() -> FeffitUi {
        let name = format!(
            "xafsview-fit-{}-{}",
            std::process::id(),
            crate::session::fresh()
        );
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let mut ui = FeffitUi {
            fit_mode: FitMode::Fit,
            ..FeffitUi::default()
        };
        for (name, text) in FILES {
            let file: PathBuf = dir.join(name);
            std::fs::write(&file, text).unwrap();
            ui.add_path(name.to_owned(), FeffPath::from_path(&file).unwrap());
        }
        std::fs::remove_dir_all(&dir).unwrap();
        ui
    }

    fn copper() -> XasGroup {
        static COPPER: LazyLock<XasGroup> = LazyLock::new(|| {
            let (k, chi) = cu_kchi();
            XasGroup::from_chi("Cu", k, chi)
        });
        COPPER.clone()
    }

    fn fitted() -> FeffitUi {
        let mut ui = fitting();
        ui.run_group(&copper()).unwrap();
        ui
    }

    /// The tab as [`fitted`] and its setup then changed in every way.
    fn everything_set() -> FeffitUi {
        let mut ui = fitted();
        let bounds = Bounds {
            min: f64::NEG_INFINITY,
            max: 1e-300,
        };
        ui.ft = FtSettings {
            kmin: 2.25,
            kmax: 15.5,
            kweight: 3,
            dk: 0.5,
            kwindow: Window::Kaiser,
            rmin: 1.25,
            rmax: 5.5,
            dr: 0.25,
            rwindow: Window::Welch,
            fitspace: FitSpace::Q,
        };
        ui.params = ["", "a/b", "σ² of Cu", "x\0y", "amp", "amp", " spaced "]
            .into_iter()
            .zip([f64::NAN, -0.0, f64::INFINITY, 0.1, 1.0 / 3.0, 5e-324, 1.0])
            .map(|(name, value)| ParamRow {
                name: name.to_owned(),
                kind: ParamKind::Expr,
                value,
                expr: format!("{name} * (reff - 2.5)\n"),
                bounds,
            })
            .map(Numbered::new)
            .collect();
        ui.user_funcs = "%set a/b = exp(1)\r\n\n%set é = a/b".to_owned();
        let path = &mut ui.paths[1];
        path.label = "/of a folder/χ.dat".to_owned();
        path.number = PathNumber::new(99).unwrap();
        path.enabled = false;
        path.degen = "2 * n_1".to_owned();
        path.e0 = String::new();
        path.ei = "ei/2".to_owned();
        path.deltar = "a * b".to_owned();
        path.s02_override = Some(String::new());
        for (i, local) in path.locals.iter_mut().enumerate() {
            *local = PathLocal {
                kind: [ParamKind::Expr, ParamKind::Fixed][i % 2],
                value: 5e-324,
                expr: "sqrt(sig1)".to_owned(),
                enabled: i < 2,
                bounds,
            };
        }
        ui.space = PlotSpace::KQ;
        ui.part = PlotPart::Pha;
        ui.show_range = true;
        ui
    }

    /// What a user can see of the last run.
    fn told(ui: &FeffitUi) -> String {
        let mut told = format!("{:?}\n{}", ui.last_summary(), ui.report_text());
        for kind in [
            ReportKind::Correlations,
            ReportKind::FitValues,
            ReportKind::FixValues,
            ReportKind::FeffitSumm,
            ReportKind::PathSumm,
            ReportKind::ResultsSumm,
        ] {
            told += &ui.report_for(kind);
        }
        let Some(LastRun { inputs, ran }) = &ui.last_run else {
            return told;
        };
        for part in [PlotPart::Mag, PlotPart::Re, PlotPart::Im, PlotPart::Pha] {
            told += &format!("{:?}", ran.plot.series(PlotSpace::R, part));
            told += &format!("{:?}", ran.plot.kq_series(part));
        }
        for path in inputs.saved_paths(ran) {
            told += &format!("{} {} {:?}", path.number, path.file, path.params);
        }
        told + &format!("{:?}", ran.plot.output_files(&copper()))
    }

    #[test]
    fn a_fit_tab_comes_back_as_it_was_set() {
        for tab in [
            everything_set(),
            FeffitUi::default(),
            FeffitUi {
                params: Vec::new(),
                ..FeffitUi::default()
            },
        ] {
            let mut into = everything_set();
            into.selected_path = 1;
            into.report_view = Some(ReportKind::Correlations);
            into.text_view = Some(TextView::Log);
            into.param_undo = Some(Vec::new());
            restored(&tab, &mut into);
            assert_eq!(told(&into), told(&tab));
            assert!(into.fit_inputs() == tab.fit_inputs());
            assert!(into.plot_selection() == tab.plot_selection());
            assert_eq!(into.selected_path, 0);
            assert!(into.report_view.is_none() && into.text_view.is_none());
            assert!(!into.undo_guess());
        }
    }

    #[test]
    fn a_fit_run_again_after_opening_gives_the_same_numbers() {
        for mode in FitMode::ALL {
            let mut ui = fitting();
            ui.fit_mode = mode;
            let g = copper();
            ui.run_group(&g).unwrap();
            let mut again = FeffitUi::default();
            restored(&ui, &mut again);
            assert_eq!(told(&again), told(&ui), "{mode:?}");
            again.run_group(&g).unwrap();
            assert_eq!(told(&again), told(&ui), "{mode:?}, run again");
        }
    }

    #[test]
    fn a_fit_is_as_current_after_opening_as_it_was() {
        for (what, new_setup, new_chi) in [
            ("nothing", false, false),
            ("setup", true, false),
            ("spectrum", false, true),
        ] {
            let mut s = Session::new();
            s.add_group(copper());
            s.add_group(copper());
            let mut ui = fitted();
            let fits = TabRunFits {
                focused: Some(s.groups.stamp(0)),
                others: vec![(s.groups.stamp(1), ui.plot().unwrap().clone())],
            };
            if new_setup {
                ui.ft.kmin += 0.5;
            }
            if new_chi {
                for i in 0..2 {
                    s.change(i, |g| g.chi.as_mut().unwrap()[0] += 1e-9);
                }
            }

            let mut root = Group::default();
            s.put(&mut root).unwrap();
            put_part(&mut root, &ui).unwrap();
            put_part(&mut root, &fits).unwrap();
            let mut root = reopened(&root);
            let s = Session::take(&mut root, Folders::default()).unwrap();
            ui.restore(take_part::<FeffitUi>(&mut root).unwrap());
            let mut fits = TabRunFits::default();
            fits.restore(take_part::<TabRunFits>(&mut root).unwrap());

            assert_eq!(ui.result_is_stale(), new_setup, "{what}");
            assert_eq!(fits.focused_place(&s.groups), Some(0), "{what}");
            let (_, g, plot) = fits.placed(&s.groups).next().unwrap();
            assert_eq!(plot.is_of(g), !new_chi, "{what}");
            let focused = &s.groups[0];
            assert_eq!(ui.plot().unwrap().is_of(focused), !new_chi, "{what}");
        }
    }

    #[test]
    fn the_fits_of_a_run_come_back_with_their_groups() {
        let mut s = Session::new();
        for _ in 0..3 {
            s.add_group(copper());
        }
        let ui = fitted();
        let of = |i| (s.groups.stamp(i), ui.plot().unwrap().clone());
        let mut into = TabRunFits {
            focused: Some(s.groups.stamp(0)),
            others: vec![of(1)],
        };
        restored(&TabRunFits::default(), &mut into);
        assert!(into.focused.is_none() && into.others.is_empty());
        let fits = TabRunFits {
            focused: Some(s.groups.stamp(1)),
            others: vec![of(2), of(0)],
        };
        restored(&fits, &mut into);
        s.remove_group(0);
        assert_eq!(into.focused_place(&s.groups), Some(0));
        let placed: Vec<usize> = into.placed(&s.groups).map(|(i, ..)| i).collect();
        assert_eq!(placed, [1]);
    }

    /// The member of `group` at `place`.
    fn member<'a>(group: &'a mut Group, place: &str) -> &'a mut Member {
        let (first, rest) = place.split_once('/').unwrap_or((place, ""));
        match (group.members.get_mut(first), rest) {
            (Some(member), "") => member,
            (Some(Member::Group(inside)), rest) => self::member(inside, rest),
            (other, _) => panic!("{place}: {other:?}"),
        }
    }

    fn value<'a>(group: &'a mut Group, place: &str) -> &'a mut Value {
        match member(group, place) {
            Member::Data(Data { value, .. }) => value,
            other => panic!("{place}: {other:?}"),
        }
    }

    /// Makes the field at `place` one that is not set.
    fn unset(group: &mut Group, place: &str) {
        let (home, name) = place.rsplit_once('/').unwrap();
        let Member::Group(home) = member(group, home) else {
            panic!("{home} is no group");
        };
        home.members.remove(name).unwrap();
        let unset = home.attributes.entry("unset".to_owned());
        let Attribute::Texts(names) = unset.or_insert(Attribute::Texts(Vec::new())) else {
            panic!("the names of fields are no list");
        };
        names.push(name.to_owned());
    }

    #[test]
    fn a_fit_that_is_not_of_its_setup_is_refused_with_its_place() {
        let ui = fitted();
        let first = |to: i64| {
            move |value: &mut Value| {
                let Value::Wholes(of) = value else {
                    panic!("{value:?}");
                };
                of[0] = to;
            }
        };
        let paths = "last_run/run/result/path_parameters";
        for (place, to, problem) in [
            (
                "place_in_paths",
                3,
                "has 3, and that is no fitted path of the setup",
            ),
            (
                "place_in_paths",
                0,
                "is 0, and a place in a list is counted from 1",
            ),
            ("dataset", 2, "has 2, and the setup is of one data set"),
        ] {
            let place = format!("{paths}/{place}");
            let told = refused(&ui, |tab| first(to)(value(tab, &place)));
            assert!(
                told.starts_with(&format!("/project/feffit/{place}: {problem}")),
                "{told}"
            );
        }
        for place in ["paths", "last_run/setup/model/paths"] {
            let number = format!("{place}/00002/number");
            for (is, problem) in [
                (1, "as of a path before it"),
                (-1, "and the number of a path goes from 0 to 999999999"),
                (
                    1_000_000_000,
                    "and the number of a path goes from 0 to 999999999",
                ),
            ] {
                let told = refused(&ui, |tab| *value(tab, &number) = Value::Whole(is));
                assert_eq!(
                    told,
                    format!("/project/feffit/{number}: is {is}, {problem}")
                );
            }
        }
        for (place, problem) in [
            (
                "last_run/run/curves/model",
                "is not set, and the setup is with a model",
            ),
            (
                "last_run/run/result",
                "is not set, and the setup is with a fit",
            ),
        ] {
            let told = refused(&ui, |tab| unset(tab, place));
            assert!(told.contains(problem), "{told}");
        }
    }

    #[test]
    fn a_fitted_value_is_stored_with_the_place_of_its_path_in_the_setup() {
        let mut ui = fitting();
        ui.paths[0].enabled = false;
        // As after a path between the two was removed.
        ui.paths[1].number = PathNumber::new(3).unwrap();
        ui.run_group(&copper()).unwrap();
        let of_paths = |ui: &FeffitUi| {
            let last = ui.last_run.as_ref().unwrap();
            let saved = last.inputs.saved_paths(&last.ran);
            let told = saved
                .iter()
                .map(|p| (p.number, p.file.clone(), p.params.clone()));
            told.collect::<Vec<_>>()
        };
        let before = of_paths(&ui);
        assert!(!before[0].2.is_empty(), "{before:?}");

        let mut root = Group::default();
        put_part(&mut root, &ui).unwrap();
        let place = "project/feffit/last_run/run/result/path_parameters/place_in_paths";
        let Value::Wholes(paths) = value(&mut root, place) else {
            panic!("no places");
        };
        assert!(paths.iter().all(|&at| at == 2), "{paths:?}");
        let path = "project/feffit/last_run/setup/model/paths/00002";
        for (field, is) in [
            ("label", Value::Text("feff0002.dat".to_owned())),
            ("number", Value::Whole(3)),
        ] {
            assert_eq!(*value(&mut root, &format!("{path}/{field}")), is);
        }

        let mut opened = FeffitUi::default();
        restored(&ui, &mut opened);
        assert_eq!(of_paths(&opened), before);

        let place = place.trim_start_matches("project/feffit/");
        let told = refused(&ui, |tab| {
            let Value::Wholes(paths) = value(tab, place) else {
                panic!("no places");
            };
            paths[0] = 1;
        });
        let wanted = "has 1, and that is no fitted path of the setup";
        assert_eq!(told, format!("/project/feffit/{place}: {wanted}"));
    }

    #[test]
    fn a_paths_own_parameters_are_stored_by_name() {
        let mut ui = fitting();
        for (i, local) in ui.paths[0].locals.iter_mut().enumerate() {
            local.value = i as f64;
        }
        let mut root = Group::default();
        put_part(&mut root, &ui).unwrap();
        let place = "project/feffit/paths/00001/own_parameters";
        for (value, name, units) in [
            (0.0, "coordination_factor", None),
            (1.0, "sigma2", Some("angstrom^2")),
            (2.0, "third", Some("angstrom^3")),
            (3.0, "fourth", Some("angstrom^4")),
        ] {
            for (field, is) in [("value", Some(value)), ("bounds/max", None)] {
                let place = format!("{place}/{name}/{field}");
                let Member::Data(data) = member(&mut root, &place) else {
                    panic!("{place}");
                };
                assert!(is.is_none_or(|is| data.value == Value::Real(is)), "{place}");
                let said = data.attributes.get("units").cloned();
                assert_eq!(said, units.map(|units| Attribute::Text(units.into())));
            }
        }
    }

    /// The places of the members of `group`, at any depth.
    fn places(group: &Group) -> Vec<String> {
        let mut all = Vec::new();
        for (name, member) in &group.members {
            all.push(name.clone());
            if let Member::Group(inside) = member {
                all.extend(places(inside).iter().map(|place| format!("{name}/{place}")));
            }
        }
        all
    }

    /// Values of the kind of `value` that are not to be expected in its place.
    fn odd(value: &Value) -> Vec<Value> {
        let whole = [-1, i32::MAX.into()];
        let real = [f64::NAN, 1e300];
        fn short<T: Clone>(list: &[T]) -> [Vec<T>; 2] {
            [Vec::new(), list[..list.len().saturating_sub(1)].to_vec()]
        }
        fn first<T: Clone>(list: &[T], odd: &[T]) -> Vec<Vec<T>> {
            let with = |odd: &T| {
                let mut list = list.to_vec();
                list.iter_mut()
                    .take(1)
                    .for_each(|first| *first = odd.clone());
                list
            };
            short(list)
                .into_iter()
                .chain(odd.iter().map(with))
                .collect()
        }
        match value {
            Value::Flag(flag) => vec![Value::Flag(!flag)],
            Value::Whole(_) => whole.map(Value::Whole).to_vec(),
            Value::Real(_) => real.map(Value::Real).to_vec(),
            Value::Text(_) => vec![Value::Text(String::new()), Value::Text("a/\0".to_owned())],
            Value::Wholes(list) => first(list, &whole).into_iter().map(Value::Wholes).collect(),
            Value::Reals(list) => first(list, &real).into_iter().map(Value::Reals).collect(),
            Value::Grid(table) => {
                let (rows, columns) = (table.rows().saturating_sub(1), table.columns());
                let values = table.values()[..rows * columns].to_vec();
                vec![Value::Grid(Grid::new(rows, columns, values).unwrap())]
            }
            Value::Texts(list) => short(list).map(Value::Texts).to_vec(),
            Value::Bytes(bytes) => short(bytes).map(Value::Bytes).to_vec(),
        }
    }

    /// Whether the file is read, in which case all that the tab shows of it
    /// must be there.
    fn shown_if_read(what: &str, mut root: Group) -> bool {
        let Ok(saved) = take_part::<FeffitUi>(&mut root) else {
            return false;
        };
        let shown = std::panic::catch_unwind(move || {
            let mut ui = FeffitUi::default();
            ui.restore(saved);
            told(&ui);
            ui.adopt_fit_as_guess();
            ui.undo_guess();
        });
        assert!(shown.is_ok(), "{what}");
        true
    }

    #[test]
    fn no_value_of_a_file_makes_a_fit_that_cannot_be_shown() {
        let mut root = Group::default();
        put_part(&mut root, &fitted()).unwrap();
        let (mut read, mut tried) = (0, 0);
        for place in places(&root) {
            if let Some((home, name)) = place.rsplit_once('/') {
                let mut without = root.clone();
                if let Member::Group(home) = member(&mut without, home) {
                    home.members.remove(name);
                }
                shown_if_read(&place, without);
            }
            let Member::Data(Data { value: was, .. }) = member(&mut root, &place).clone() else {
                continue;
            };
            for (i, odd) in odd(&was).into_iter().enumerate() {
                let mut other = root.clone();
                *value(&mut other, &place) = odd;
                read += usize::from(shown_if_read(&format!("{place}, change {i}"), other));
                tried += 1;
            }
        }
        assert!(0 < read && read < tried, "{read} of {tried} read");
    }
}
