//! The Feffit tab in a project file, and the last fit of every group beside it.

use feffit::project::{Attribute, Group, Member, Number, PlaceInList, ProjectError, Stored};
use feffit::record;

use super::*;
use crate::project::Part;

type Done<T> = Result<T, ProjectError>;

record! {
    enum ParamKind { Vary = "vary", Fixed = "fixed", Expr = "expression" }
}

record! {
    enum FitMode { OnlyFt = "only_ft", NoFit = "no_fit", Fit = "fit" }
}

record! {
    enum PlotSpace { K = "k", R = "r", Q = "q", KQ = "k_and_q" }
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
        fit as "fitted",
    } with model_numbers
}

fn model_numbers(model: &ModelInputs, _: &mut Group) -> Done<()> {
    own_numbers(&model.paths)
}

record! {
    struct FitInputs: "NXcollection" { ft as "ranges", model }
}

/// [`FeffitPlot`] with r and q once, and no model where there is none.
struct Curves {
    kweight: i32,
    reduction: String,
    k: Vec<f64>,
    chi: Vec<f64>,
    fitted_chi: Option<Vec<f64>>,
    r: Vec<f64>,
    chir_mag: Vec<f64>,
    chir_re: Vec<f64>,
    chir_im: Vec<f64>,
    chir_pha: Vec<f64>,
    fitted_chir_mag: Option<Vec<f64>>,
    fitted_chir_re: Option<Vec<f64>>,
    fitted_chir_im: Option<Vec<f64>>,
    fitted_chir_pha: Option<Vec<f64>>,
    q: Vec<f64>,
    chiq_mag: Vec<f64>,
    chiq_re: Vec<f64>,
    chiq_im: Vec<f64>,
    chiq_pha: Vec<f64>,
    fitted_chiq_mag: Option<Vec<f64>>,
    fitted_chiq_re: Option<Vec<f64>>,
    fitted_chiq_im: Option<Vec<f64>>,
    fitted_chiq_pha: Option<Vec<f64>>,
}

record! {
    struct Curves: "NXcollection" { kweight, reduction }
    "chi_k": "NXdata" { k in "1/angstrom", chi as "data", fitted_chi as "model" }
    "chi_r": "NXdata" {
        r in "angstrom",
        chir_mag as "data_magnitude",
        chir_re as "data_real",
        chir_im as "data_imaginary",
        chir_pha as "data_phase" in "radian",
        fitted_chir_mag as "model_magnitude",
        fitted_chir_re as "model_real",
        fitted_chir_im as "model_imaginary",
        fitted_chir_pha as "model_phase" in "radian",
    }
    "chi_q": "NXdata" {
        q in "1/angstrom",
        chiq_mag as "data_magnitude",
        chiq_re as "data_real",
        chiq_im as "data_imaginary",
        chiq_pha as "data_phase" in "radian",
        fitted_chiq_mag as "model_magnitude",
        fitted_chiq_re as "model_real",
        fitted_chiq_im as "model_imaginary",
        fitted_chiq_pha as "model_phase" in "radian",
    }
    with drawn_together
}

fn drawn_together(curves: &Curves, group: &mut Group) -> Done<()> {
    let transform = [
        "data_magnitude",
        "model_magnitude",
        "data_real",
        "model_real",
        "data_imaginary",
        "model_imaginary",
    ];
    let phases = ["data_phase", "model_phase"];
    // The last is what of k the χ of a section is multiplied by.
    for (section, axis, drawn, beside, kweight) in [
        ("chi_k", "chi_k/k", &["data", "model"][..], &[][..], 0),
        ("chi_r", "chi_r/r", &transform, &phases, curves.kweight),
        ("chi_q", "chi_q/q", &transform, &phases, curves.kweight),
    ] {
        for name in drawn.iter().chain(beside) {
            group.check_length(&format!("{section}/{name}"), axis)?;
        }
        group.plot(section, axis, drawn);
        if let Some(Member::Group(plot)) = group.members.get_mut(section) {
            let kweight = Attribute::Whole(kweight.into());
            plot.attributes.insert("kweight".to_owned(), kweight);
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
        for (place, of_model, of_data) in [
            ("/chi_r/r", &model.r, &data.r),
            ("/chi_q/q", &model.q, &data.q),
        ] {
            if !same_values(of_model, of_data) {
                return Err(ProjectError::at(place, "is not the same for the model"));
            }
        }
        let fitted = |values: Vec<f64>| has_model.then_some(values);
        let curves = Curves {
            kweight,
            reduction,
            k: data_k,
            chi: data_chi,
            fitted_chi: fitted(model_chi),
            r: data.r,
            chir_mag: data.chir_mag,
            chir_re: data.chir_re,
            chir_im: data.chir_im,
            chir_pha: data.chir_pha,
            fitted_chir_mag: fitted(model.chir_mag),
            fitted_chir_re: fitted(model.chir_re),
            fitted_chir_im: fitted(model.chir_im),
            fitted_chir_pha: fitted(model.chir_pha),
            q: data.q,
            chiq_mag: data.chiq_mag,
            chiq_re: data.chiq_re,
            chiq_im: data.chiq_im,
            chiq_pha: data.chiq_pha,
            fitted_chiq_mag: fitted(model.chiq_mag),
            fitted_chiq_re: fitted(model.chiq_re),
            fitted_chiq_im: fitted(model.chiq_im),
            fitted_chiq_pha: fitted(model.chiq_pha),
        };
        curves.store()
    }

    fn read(member: &Member) -> Done<FeffitPlot> {
        let curves = Curves::read(member)?;
        let data = XafsOutput {
            r: curves.r,
            chir_re: curves.chir_re,
            chir_im: curves.chir_im,
            chir_mag: curves.chir_mag,
            chir_pha: curves.chir_pha,
            q: curves.q,
            chiq_re: curves.chiq_re,
            chiq_im: curves.chiq_im,
            chiq_mag: curves.chiq_mag,
            chiq_pha: curves.chiq_pha,
        };
        // A part of a model is none, which `take` refuses.
        let model = || {
            let model = XafsOutput {
                r: data.r.clone(),
                chir_re: curves.fitted_chir_re?,
                chir_im: curves.fitted_chir_im?,
                chir_mag: curves.fitted_chir_mag?,
                chir_pha: curves.fitted_chir_pha?,
                q: data.q.clone(),
                chiq_re: curves.fitted_chiq_re?,
                chiq_im: curves.fitted_chiq_im?,
                chiq_mag: curves.fitted_chiq_mag?,
                chiq_pha: curves.fitted_chiq_pha?,
            };
            Some((curves.fitted_chi?, model))
        };
        let fitted = model();
        let has_model = fitted.is_some();
        let (model_chi, model) = fitted.unwrap_or_else(|| (Vec::new(), data.clone()));
        Ok(FeffitPlot {
            data_k: curves.k,
            data_chi: curves.chi,
            model_chi,
            data,
            model,
            kweight: curves.kweight,
            has_model,
            reduction: curves.reduction,
        })
    }
}

record! {
    struct Ran: "NXcollection" { plot as "curves", result }
}

impl FitInputs {
    /// `ran`, made of these, with the paths of its result by their places in
    /// the list of all the paths, which is the one a file has, instead of in
    /// that of the fitted ones.
    fn in_file(&self, ran: Ran) -> Done<Ran> {
        let fitted = self.fitted_at();
        self.made(ran, |path| fitted.get(path).copied())
    }

    /// The other way round.
    fn out_of_file(&self, ran: Ran) -> Done<Ran> {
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
                "/curves/chi_k/model",
                ran.plot.has_model,
                model.is_some(),
                "a model",
            ),
            ("/result", ran.result.is_some(), fitted, "a fit"),
        ] {
            if there != wanted {
                let is = if there { "set" } else { "not set" };
                let with = if wanted { "with" } else { "without" };
                let problem = format!("is {is}, and the settings are {with} {what}");
                return Err(ProjectError::at(place, problem));
            }
        }
        let params = ran.result.iter_mut().flat_map(|r| &mut r.path_params);
        for of in params {
            let has = |at, but: &str| format!("has {}, and {but}", PlaceInList(at));
            if of.dataset > 0 {
                let problem = has(of.dataset, "the settings are of one data set");
                let place = "/result/path_parameters/dataset";
                return Err(ProjectError::at(place, problem));
            }
            of.path = to(of.path).ok_or_else(|| {
                let problem = has(of.path, "that is no fitted path of the settings");
                ProjectError::at("/result/path_parameters/place_in_paths", problem)
            })?;
        }
        Ok(ran)
    }
}

/// What a project keeps of [`GroupFits`]: the fits in the order of the groups.
pub(crate) struct SavedFits(Vec<GroupFit>);

/// [`SavedFits`] with each different settings once, in the order the fits have
/// them first.
struct FitsInFile {
    settings: Vec<FitInputs>,
    groups: Vec<FitInFile>,
}

struct FitInFile {
    of: Stamp,
    label: String,
    settings: usize,
    run: Result<Ran, String>,
}

record! {
    struct FitsInFile: "NXcollection" { settings, groups }
}

record! {
    struct FitInFile: "NXprocess" { of: flat, label, settings: place as "settings_number", run }
}

fn of_group(i: usize) -> impl Fn(ProjectError) -> ProjectError {
    move |e| e.inside(&PlaceInList(i).member()).inside("groups")
}

impl Stored for SavedFits {
    fn store(&self) -> Done<Member> {
        let mut settings: Vec<&Arc<FitInputs>> = Vec::new();
        let mut groups = Vec::new();
        for (i, fit) in self.0.iter().enumerate() {
            let own = &fit.settings;
            let known = (settings.iter()).position(|of| Arc::ptr_eq(of, own) || *of == own);
            let run = match &fit.ran {
                Ok(ran) => Ok(own
                    .in_file(ran.clone())
                    .map_err(|e| of_group(i)(e.inside("run")))?),
                Err(why) => Err(why.clone()),
            };
            groups.push(FitInFile {
                of: fit.of,
                label: fit.label.clone(),
                settings: known.unwrap_or(settings.len()),
                run,
            });
            if known.is_none() {
                settings.push(own);
            }
        }
        let settings = settings.into_iter().map(|of| FitInputs::clone(of));
        FitsInFile {
            settings: settings.collect(),
            groups,
        }
        .store()
    }

    fn read(member: &Member) -> Done<SavedFits> {
        let FitsInFile { settings, groups } = FitsInFile::read(member)?;
        let settings: Vec<Arc<FitInputs>> = settings.into_iter().map(Arc::new).collect();
        let mut fits: Vec<GroupFit> = Vec::new();
        for (i, fit) in groups.into_iter().enumerate() {
            let FitInFile {
                of,
                label,
                settings: number,
                run,
            } = fit;
            if fits.iter().any(|before| before.of.same_group(of)) {
                let problem = "is of a group that has a fit before it";
                return Err(of_group(i)(ProjectError::at("/id", problem)));
            }
            let own = settings.get(number).ok_or_else(|| {
                let problem = format!("is {}, of {}", PlaceInList(number), settings.len());
                of_group(i)(ProjectError::at("/settings_number", problem))
            })?;
            let ran = match run {
                Ok(ran) => Ok(own
                    .out_of_file(ran)
                    .map_err(|e| of_group(i)(e.inside("run")))?),
                Err(why) => Err(why),
            };
            fits.push(GroupFit {
                of,
                label,
                settings: own.clone(),
                ran,
            });
        }
        Ok(SavedFits(fits))
    }
}

impl GroupFits {
    /// Its name in the group of the parts.
    pub(crate) const PLACE: &'static str = "feffit_fits";

    pub(crate) fn saved(&self, groups: &Groups) -> SavedFits {
        SavedFits(self.placed(groups).map(|(_, fit)| fit.clone()).collect())
    }

    pub(crate) fn restore(&mut self, SavedFits(fits): SavedFits) {
        self.0 = fits.into_iter().map(|fit| (fit.of.id(), fit)).collect();
    }
}

impl Stored for LastRun {
    fn store(&self) -> Done<Member> {
        self.0.store()
    }

    fn read(member: &Member) -> Done<LastRun> {
        Vec::read(member).map(LastRun)
    }
}

/// What a project keeps of [`FeffitUi`] beside the [`GroupFits`].
#[derive(Clone)]
pub struct Tab {
    ft: FtSettings,
    paths: Vec<PathRow>,
    params: Vec<ParamRow>,
    user_funcs: String,
    fit_mode: FitMode,
    space: PlotSpace,
    part: PlotPart,
    show_range: bool,
    shown: Option<Stamp>,
    last_run: LastRun,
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
        shown,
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
            fits: _,
            last_run,
            shown: _,
            followed: _,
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
            shown: self.shown(),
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
            shown,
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
            fits: GroupFits::default(),
            last_run,
            shown,
            followed: None,
            show_range,
        };
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::LazyLock;

    use feffit::fit::NoErrors;
    use feffit::project::{Attribute, Data, Grid, Value};
    use feffit::xasdata::Folders;

    use super::super::tests::{FEFF0001, FEFF0002, cu_kchi};
    use super::*;
    use crate::project::{all_taken, put_part, put_value, refused, reopened};
    use crate::project::{take_part, take_value};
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

    /// A session of `count` groups, each with its own χ(k).
    fn session(count: usize) -> Session {
        let mut s = Session::new();
        for i in 0..count {
            let mut g = copper();
            g.label = format!("Cu {i}");
            let chi = g.chi.as_mut().unwrap();
            chi.iter_mut().for_each(|chi| *chi *= 1.0 + i as f64 / 7.0);
            s.add_group(g);
        }
        s
    }

    /// Fits the groups at `which`, as "Run" does.
    fn fit(ui: &mut FeffitUi, s: &Session, which: &[usize]) {
        let settings = Arc::new(ui.fit_inputs());
        let run = |&i: &usize| GroupFit::run(s.groups.stamp(i), &s.groups[i], &settings);
        let fits = which.iter().map(run).collect();
        (ui.last_run, _) = ui.fits.keep(&s.groups, fits);
        ui.show(s.groups.stamp(which[0]));
    }

    /// A tab with the fit of the only group of its session.
    fn fitted() -> (Session, FeffitUi) {
        let (s, mut ui) = (session(1), fitting());
        fit(&mut ui, &s, &[0]);
        (s, ui)
    }

    /// The project of the tab and its groups.
    fn project(s: &Session, ui: &FeffitUi) -> Group {
        let mut root = Group::default();
        put_part(&mut root, ui).unwrap();
        put_value(&mut root, GroupFits::PLACE, &ui.fits.saved(&s.groups)).unwrap();
        s.put(&mut root).unwrap();
        root
    }

    /// The tab and its groups after they were saved and opened, in the place of
    /// `into`, after which they must save the same.
    fn opened_into(mut into: FeffitUi, s: &Session, ui: &FeffitUi) -> (Session, FeffitUi) {
        let root = project(s, ui);
        let mut file = reopened(&root);
        let s = Session::take(&mut file, Folders::default()).unwrap();
        into.restore(take_part::<FeffitUi>(&mut file).unwrap());
        let fits = take_value(&mut file, GroupFits::PLACE).unwrap();
        into.fits.restore(fits);
        all_taken(&file).unwrap();
        // As text, where a NaN is the same as another.
        assert!(format!("{:?}", project(&s, &into)) == format!("{root:?}"));
        (s, into)
    }

    fn opened(s: &Session, ui: &FeffitUi) -> (Session, FeffitUi) {
        opened_into(FeffitUi::default(), s, ui)
    }

    /// Why the fits are refused once `damage` is done to their group.
    fn refused_fits(s: &Session, ui: &FeffitUi, damage: impl FnOnce(&mut Group)) -> String {
        let mut root = Group::default();
        put_value(&mut root, GroupFits::PLACE, &ui.fits.saved(&s.groups)).unwrap();
        let Member::Group(fits) = member(&mut root, "project/feffit_fits") else {
            panic!("the fits are no group");
        };
        damage(fits);
        match take_value::<SavedFits>(&mut reopened(&root), GroupFits::PLACE) {
            Ok(_) => panic!("not refused"),
            Err(e) => e.to_string(),
        }
    }

    /// The tab with a fit, and its setup then changed in every way.
    fn everything_set() -> (Session, FeffitUi) {
        let (s, mut ui) = fitted();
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
        (s, ui)
    }

    /// What a user can see of the fit on the screen.
    fn told(ui: &FeffitUi) -> String {
        let Some(fit) = ui.shown_fit() else {
            return "none".to_owned();
        };
        let mut told = format!("{}\n{}\n{}", fit.label, fit.told(), ui.report_text());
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
        let Some(plot) = fit.plot() else {
            return told;
        };
        for part in [PlotPart::Mag, PlotPart::Re, PlotPart::Im, PlotPart::Pha] {
            told += &format!("{:?}", plot.series(PlotSpace::R, part));
            told += &format!("{:?}", plot.kq_series(part));
        }
        for path in fit.saved_paths() {
            told += &format!("{} {} {:?}", path.number, path.file, path.params);
        }
        told + &format!("{:?}", plot.output_files(&copper()))
    }

    /// What a user can see of the fit of every group.
    fn told_of_each(ui: &mut FeffitUi, s: &Session) -> Vec<String> {
        let each = (0..s.groups.len()).map(|i| {
            ui.show(s.groups.stamp(i));
            told(ui)
        });
        each.collect()
    }

    #[test]
    fn a_fit_tab_comes_back_as_it_was_set() {
        let none = FeffitUi {
            params: Vec::new(),
            ..FeffitUi::default()
        };
        for (s, tab) in [
            everything_set(),
            (session(1), FeffitUi::default()),
            (session(1), none),
        ] {
            let (_, mut into) = everything_set();
            into.selected_path = 1;
            into.report_view = Some(ReportKind::Correlations);
            into.text_view = Some(TextView::Log);
            into.param_undo = Some(Vec::new());
            let (_, mut into) = opened_into(into, &s, &tab);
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
            let (s, mut ui) = (session(1), fitting());
            ui.fit_mode = mode;
            fit(&mut ui, &s, &[0]);
            let (s, mut again) = opened(&s, &ui);
            assert_eq!(told(&again), told(&ui), "{mode:?}");
            fit(&mut again, &s, &[0]);
            assert_eq!(told(&again), told(&ui), "{mode:?}, run again");
        }
    }

    #[test]
    fn the_line_of_a_fit_is_the_same_after_opening() {
        let (s, ui) = fitted();
        let of = s.groups.stamp(0);
        let line = |ui: &FeffitUi| ui.shown_fit().unwrap().told();
        let mut lines = vec![line(&ui)];
        let gave_up = NoErrors::Search { nfev: 2000 };
        let flat = NoErrors::Flat(vec!["amp".to_owned()]);
        for (covar, on_bound, without_effect) in [
            (None, vec!["amp"], vec![]),
            (None, vec!["amp"], vec!["del_e0"]),
            (Some(gave_up), vec![], vec![]),
            (Some(flat), vec![], vec![]),
            (Some(NoErrors::NoMisfit), vec![], vec![]),
        ] {
            let (_, mut ui) = opened(&s, &ui);
            let fit = ui.fits.0.get_mut(&of.id()).unwrap();
            let result = fit.ran.as_mut().unwrap().result.as_mut().unwrap();
            if let Some(why) = covar {
                result.covar = Err(why);
            }
            result.on_bound = on_bound.into_iter().map(str::to_owned).collect();
            result.without_effect = without_effect.into_iter().map(str::to_owned).collect();
            let (_, again) = opened(&s, &ui);
            assert_eq!(line(&again), line(&ui));
            lines.push(line(&ui));
        }
        let different: std::collections::HashSet<&String> = lines.iter().collect();
        assert_eq!(different.len(), lines.len(), "{lines:?}");
    }

    #[test]
    fn a_fit_is_as_current_after_opening_as_it_was() {
        for (what, new_setup, new_chi) in [
            ("nothing", false, false),
            ("setup", true, false),
            ("spectrum", false, true),
        ] {
            let (mut s, mut ui) = (session(2), fitting());
            fit(&mut ui, &s, &[0, 1]);
            if new_setup {
                ui.ft.kmin += 0.5;
            }
            if new_chi {
                for i in 0..2 {
                    s.change(i, |g| g.chi.as_mut().unwrap()[0] += 1e-9);
                }
            }
            let (s, ui) = opened(&s, &ui);
            assert_eq!(ui.result_is_stale(), new_setup, "{what}");
            assert!(ui.shown().unwrap().same_group(s.groups.stamp(0)), "{what}");
            let run: Vec<bool> = (ui.last_run.placed(&s.groups, &ui.fits))
                .map(|(i, fit)| fit.is_of(&s.groups, i))
                .collect();
            assert_eq!(run, [!new_chi; 2], "{what}");
        }
    }

    /// The numbers of the settings of the fits in the project, and how many
    /// settings there are.
    fn settings_of(s: &Session, ui: &FeffitUi) -> (Vec<i64>, usize) {
        let mut root = project(s, ui);
        let mut count = |place: &str| match member(&mut root, place) {
            Member::Group(group) => group.members.len(),
            other => panic!("{place}: {other:?}"),
        };
        let fits = count("project/feffit_fits/groups");
        let settings = count("project/feffit_fits/settings");
        let numbers = (1..=fits).map(|i| {
            let place = format!("project/feffit_fits/groups/{i:05}/settings_number");
            match value(&mut root, &place) {
                Value::Whole(number) => *number,
                other => panic!("{place}: {other:?}"),
            }
        });
        (numbers.collect(), settings)
    }

    #[test]
    fn the_last_fit_of_every_group_is_kept_with_its_own_settings() {
        let (mut s, mut ui) = (session(4), fitting());
        for (i, kmin) in [(2, 3.0), (0, 3.5), (1, 3.0)] {
            ui.ft.kmin = kmin;
            fit(&mut ui, &s, &[i]);
        }
        assert_eq!(settings_of(&s, &ui), (vec![1, 2, 2], 2));
        let was = told_of_each(&mut ui, &s);
        assert_eq!(was[3], "none");
        (s, ui) = opened(&s, &ui);
        assert_eq!(told_of_each(&mut ui, &s), was);

        ui.fit_mode = FitMode::NoFit;
        fit(&mut ui, &s, &[1]);
        assert_eq!(settings_of(&s, &ui), (vec![1, 2, 3], 3));
        let again = told_of_each(&mut ui, &s);
        assert!(again[1] != was[1]);
        assert_eq!([&again[0], &again[2]], [&was[0], &was[2]]);

        s.remove_group(1);
        ui.drop_removed(&s.groups);
        assert_eq!(settings_of(&s, &ui), (vec![1, 2], 2));
        (s, ui) = opened(&s, &ui);
        let [first, third] = [&was[0], &was[2]].map(String::clone);
        assert_eq!(told_of_each(&mut ui, &s), [first, third, "none".to_owned()]);
    }

    #[test]
    fn why_a_group_was_not_fitted_is_there_after_opening() {
        let (mut s, mut ui) = (session(2), fitting());
        fit(&mut ui, &s, &[0, 1]);
        s.change(0, |g| g.chi = None);
        fit(&mut ui, &s, &[0]);
        let (s, mut ui) = opened(&s, &ui);
        let told = told_of_each(&mut ui, &s);
        let why = "Not fitted: no chi(k) — run AUTOBK on this group first";
        assert!(told[0].contains(why), "{}", told[0]);
        assert!(told[1].contains("Fit: χ²ᵣ"), "{}", told[1]);
    }

    #[test]
    fn a_run_of_many_groups_has_its_settings_once() {
        let (s, mut ui) = (session(500), fitting());
        ui.fit_mode = FitMode::NoFit;
        fit(&mut ui, &s, &Vec::from_iter(0..500));
        assert_eq!(settings_of(&s, &ui), (vec![1; 500], 1));
    }

    /// The member of `group` at `place`.
    #[test]
    fn other_programs_find_data_and_model_to_draw_together() {
        let (s, mut ui) = fitted();
        let drawn = |root: &Group, section: &str| {
            let place = format!("project/feffit_fits/groups/00001/run/curves/{section}");
            match root.member(&place) {
                Some(Member::Group(group)) => ["signal", "auxiliary_signals", "axes", "kweight"]
                    .map(|name| group.attributes.get(name).cloned()),
                other => panic!("{place}: {other:?}"),
            }
        };
        let one = |name: &str| Some(Attribute::Text(name.into()));
        let more =
            |names: &[&str]| Some(Attribute::Texts(names.iter().map(|&n| n.into()).collect()));
        let kweight = |of: i32| Some(Attribute::Whole(of.into()));
        let of_transform = kweight(ui.ft.kweight);
        assert_ne!(of_transform, kweight(0));
        let both = [
            "model_magnitude",
            "data_real",
            "model_real",
            "data_imaginary",
            "model_imaginary",
        ];
        let root = project(&s, &ui);
        assert_eq!(
            drawn(&root, "chi_k"),
            [one("data"), more(&["model"]), one("k"), kweight(0)]
        );
        for (section, axis) in [("chi_r", "r"), ("chi_q", "q")] {
            let to_draw = [
                one("data_magnitude"),
                more(&both),
                one(axis),
                of_transform.clone(),
            ];
            assert_eq!(drawn(&root, section), to_draw);
        }
        // A transform alone has no model.
        ui.fit_mode = FitMode::OnlyFt;
        fit(&mut ui, &s, &[0]);
        let data = more(&["data_real", "data_imaginary"]);
        let to_draw = [one("data_magnitude"), data, one("r"), of_transform];
        assert_eq!(drawn(&project(&s, &ui), "chi_r"), to_draw);
    }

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
    fn a_fit_that_is_not_of_its_settings_is_refused_with_its_place() {
        let (s, ui) = fitted();
        let first = |to: i64| {
            move |value: &mut Value| {
                let Value::Wholes(of) = value else {
                    panic!("{value:?}");
                };
                of[0] = to;
            }
        };
        let paths = "groups/00001/run/result/path_parameters";
        for (place, to, problem) in [
            (
                "place_in_paths",
                3,
                "has 3, and that is no fitted path of the settings",
            ),
            (
                "place_in_paths",
                0,
                "is 0, and a place in a list is counted from 1",
            ),
            ("dataset", 2, "has 2, and the settings are of one data set"),
        ] {
            let place = format!("{paths}/{place}");
            let told = refused_fits(&s, &ui, |fits| first(to)(value(fits, &place)));
            assert!(
                told.starts_with(&format!("/project/feffit_fits/{place}: {problem}")),
                "{told}"
            );
        }
        for (of_fits, place) in [(false, "paths"), (true, "settings/00001/model/paths")] {
            let number = format!("{place}/00002/number");
            for (is, problem) in [
                (1, "as of a path before it"),
                (-1, "and the number of a path goes from 0 to 999999999"),
                (
                    1_000_000_000,
                    "and the number of a path goes from 0 to 999999999",
                ),
            ] {
                let damage = |part: &mut Group| *value(part, &number) = Value::Whole(is);
                let (part, told) = if of_fits {
                    ("feffit_fits", refused_fits(&s, &ui, damage))
                } else {
                    ("feffit", refused(&ui, damage))
                };
                assert_eq!(
                    told,
                    format!("/project/{part}/{number}: is {is}, {problem}")
                );
            }
        }
        for (place, problem) in [
            (
                "groups/00001/run/curves/chi_k/model",
                "is not set, and the settings are with a model",
            ),
            (
                "groups/00001/run/curves/chi_q/model_phase",
                "is not set, and the settings are with a model",
            ),
            (
                "groups/00001/run/result",
                "is not set, and the settings are with a fit",
            ),
        ] {
            let told = refused_fits(&s, &ui, |fits| unset(fits, place));
            assert!(told.contains(problem), "{told}");
        }
    }

    #[test]
    fn fits_and_settings_that_do_not_belong_together_are_refused() {
        let (s, mut ui) = (session(2), fitting());
        fit(&mut ui, &s, &[0]);
        ui.ft.kmin = 3.5;
        fit(&mut ui, &s, &[1]);
        for (number, problem) in [
            (0, "is 0, and a place in a list is counted from 1"),
            (3, "is 3, of 2"),
        ] {
            let place = "groups/00002/settings_number";
            let told = refused_fits(&s, &ui, |fits| *value(fits, place) = Value::Whole(number));
            assert_eq!(told, format!("/project/feffit_fits/{place}: {problem}"));
        }
        // Settings no fit has.
        let told = refused_fits(&s, &ui, |fits| {
            *value(fits, "groups/00002/settings_number") = Value::Whole(1);
        });
        assert!(told.starts_with("/project/feffit_fits/"), "{told}");
        let told = refused_fits(&s, &ui, |fits| {
            let first = value(fits, "groups/00001/id").clone();
            *value(fits, "groups/00002/id") = first;
        });
        let wanted = "/project/feffit_fits/groups/00002/id: is of a group that has a fit before it";
        assert_eq!(told, wanted);
    }

    #[test]
    fn a_fitted_value_is_stored_with_the_place_of_its_path_in_the_settings() {
        let (s, mut ui) = (session(1), fitting());
        ui.paths[0].enabled = false;
        // As after a path between the two was removed.
        ui.paths[1].number = PathNumber::new(3).unwrap();
        fit(&mut ui, &s, &[0]);
        let of_paths = |ui: &FeffitUi| {
            let saved = ui.shown_fit().unwrap().saved_paths();
            let told = saved
                .iter()
                .map(|p| (p.number, p.file.clone(), p.params.clone()));
            told.collect::<Vec<_>>()
        };
        let before = of_paths(&ui);
        assert!(!before[0].2.is_empty(), "{before:?}");

        let mut root = project(&s, &ui);
        let place = "groups/00001/run/result/path_parameters/place_in_paths";
        let Value::Wholes(paths) = value(&mut root, &format!("project/feffit_fits/{place}")) else {
            panic!("no places");
        };
        assert!(paths.iter().all(|&at| at == 2), "{paths:?}");
        let path = "project/feffit_fits/settings/00001/model/paths/00002";
        for (field, is) in [
            ("label", Value::Text("feff0002.dat".to_owned())),
            ("number", Value::Whole(3)),
        ] {
            assert_eq!(*value(&mut root, &format!("{path}/{field}")), is);
        }

        assert_eq!(of_paths(&opened(&s, &ui).1), before);

        let told = refused_fits(&s, &ui, |fits| {
            let Value::Wholes(paths) = value(fits, place) else {
                panic!("no places");
            };
            paths[0] = 1;
        });
        let wanted = "has 1, and that is no fitted path of the settings";
        assert_eq!(told, format!("/project/feffit_fits/{place}: {wanted}"));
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
    fn shown_if_read(what: &str, s: &Session, mut root: Group) -> bool {
        let (Ok(saved), Ok(fits)) = (
            take_part::<FeffitUi>(&mut root),
            take_value::<SavedFits>(&mut root, GroupFits::PLACE),
        ) else {
            return false;
        };
        let of = s.groups.stamp(0);
        let shown = std::panic::catch_unwind(move || {
            let mut ui = FeffitUi::default();
            ui.restore(saved);
            ui.fits.restore(fits);
            told(&ui);
            ui.show(of);
            told(&ui);
            ui.adopt_fit_as_guess();
            ui.undo_guess();
        });
        assert!(shown.is_ok(), "{what}");
        true
    }

    #[test]
    fn no_value_of_a_file_makes_a_fit_that_cannot_be_shown() {
        let (s, ui) = fitted();
        let mut root = Group::default();
        put_part(&mut root, &ui).unwrap();
        put_value(&mut root, GroupFits::PLACE, &ui.fits.saved(&s.groups)).unwrap();
        let (mut read, mut tried) = (0, 0);
        for place in places(&root) {
            if let Some((home, name)) = place.rsplit_once('/') {
                let mut without = root.clone();
                if let Member::Group(home) = member(&mut without, home) {
                    home.members.remove(name);
                }
                shown_if_read(&place, &s, without);
            }
            let Member::Data(Data { value: was, .. }) = member(&mut root, &place).clone() else {
                continue;
            };
            for (i, odd) in odd(&was).into_iter().enumerate() {
                let mut other = root.clone();
                *value(&mut other, &place) = odd;
                read += usize::from(shown_if_read(&format!("{place}, change {i}"), &s, other));
                tried += 1;
            }
        }
        assert!(0 < read && read < tried, "{read} of {tried} read");
    }
}
