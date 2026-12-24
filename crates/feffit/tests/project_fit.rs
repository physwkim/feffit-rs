//! A fit in a project file: what it was made of, its FEFF files and what it
//! gave come back to the last bit, and a file with anything missing, added or
//! changed is refused with the place.

#[path = "project_fit/analyses.rs"]
mod analyses;
#[path = "common/record.rs"]
mod record;
#[path = "common/tree.rs"]
mod tree;

use std::collections::BTreeSet;
use std::sync::Arc;

use feffit::feffdat::{FeffPath, Interp, KGrid};
use feffit::fit::NoErrors;
use feffit::params::Parameters;
use feffit::project::{
    Attribute, FORMAT_VERSION, Grid, Group, Member, ProjectError, Stored, Value, open, put, save,
    take,
};
use feffit::xafsft::Window;
use feffit::{
    Best, DataSet, FeffitResult, FitDataSet, FitSpace, PathParam, PathSpec, Spec, Transform,
    XafsOutput, feffit, xafsft,
};
use record::{
    a_member_gone_is_missed, a_member_of_another_kind_is_refused,
    a_value_that_stands_for_nothing_is_refused, data, member_at, places, refused, split,
    what_is_not_known_is_refused,
};
use tree::{Folder, Rng, contents};

/// What a program fits, with fields as those of XAFSView.
#[derive(Debug, Clone)]
struct Inputs {
    ft: Ranges,
    /// `None` where the data are only transformed.
    model: Option<Model>,
}

#[derive(Debug, Clone)]
struct Ranges {
    kmin: f64,
    kmax: f64,
    kweight: i32,
    dk: f64,
    kwindow: Window,
    rmin: f64,
    rmax: f64,
    dr: f64,
    rwindow: Window,
    fitspace: FitSpace,
}

#[derive(Debug, Clone)]
struct Model {
    paths: Vec<Row>,
    params: Vec<Param>,
    user_funcs: String,
    fit: bool,
}

#[derive(Debug, Clone)]
struct Row {
    label: String,
    number: usize,
    reff: f64,
    enabled: bool,
    feff: Shared,
    s02: Option<String>,
    locals: [Param; 4],
}

/// One file in several rows.
#[derive(Debug, Clone)]
struct Shared(Arc<FeffPath>);

impl Stored for Shared {
    fn store(&self) -> Result<Member, ProjectError> {
        self.0.store()
    }

    fn read(member: &Member) -> Result<Shared, ProjectError> {
        FeffPath::read(member).map(|path| Shared(path.into()))
    }
}

#[derive(Debug, Clone)]
struct Param {
    name: String,
    kind: Kind,
    value: f64,
    expr: String,
    min: f64,
    max: f64,
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Vary,
    Fixed,
    Expr,
}

feffit::record! { struct Inputs: "NXcollection" { ft, model } }
feffit::record! {
    struct Ranges: "NXparameters" {
        kmin in "1/angstrom",
        kmax in "1/angstrom",
        kweight,
        dk in "1/angstrom",
        kwindow,
        rmin in "angstrom",
        rmax in "angstrom",
        dr in "angstrom",
        rwindow,
        fitspace as "space",
    }
}
feffit::record! { struct Model: "NXcollection" { paths, params, user_funcs, fit } }
feffit::record! {
    struct Row: "NXcollection" {
        label,
        number: number,
        reff in "angstrom",
        enabled,
        feff as "file",
        s02,
        locals,
    }
}
feffit::record! {
    struct Param: "NXparameters" { name, kind, value, expr, min, max }
}
feffit::record! { enum Kind { Vary = "vary", Fixed = "fixed", Expr = "expression" } }

/// All that is kept of a fit.
#[derive(Debug, Clone)]
struct Fit {
    inputs: Inputs,
    result: Option<FeffitResult>,
    output: XafsOutput,
}

feffit::record! { struct Fit: "NXprocess" { inputs, result, output } }

fn root_of(fits: &[Fit]) -> Result<Group, ProjectError> {
    let mut root = Group::default();
    put(&mut root, "fits", &fits.to_vec())?;
    Ok(root)
}

fn tree_of(fits: &[Fit]) -> Group {
    root_of(fits).unwrap()
}

fn fits_of(mut root: Group) -> Result<Vec<Fit>, ProjectError> {
    let fits = take(&mut root, "fits")?;
    assert_eq!(root, Group::default());
    Ok(fits)
}

fn again(root: Group) -> Result<Group, ProjectError> {
    fits_of(root).and_then(|fits| root_of(&fits))
}

#[track_caller]
fn assert_same(found: &[Fit], wanted: &[Fit], what: impl std::fmt::Display) {
    assert_eq!(format!("{found:?}"), format!("{wanted:?}"), "{what}");
    // `Debug` has one word for every NaN.
    assert_eq!(
        contents(&tree_of(found)),
        contents(&tree_of(wanted)),
        "{what}"
    );
}

fn feff(name: &str) -> FeffPath {
    let bytes = std::fs::read(data(name)).unwrap();
    FeffPath::from_bytes(format!("feff/구리/{name}"), bytes).unwrap()
}

fn best(name: &str, value: f64, stderr: Option<f64>) -> Best {
    Best {
        name: name.into(),
        value,
        stderr,
    }
}

/// A fit with every field set and no two numbers of it alike.
fn full() -> Fit {
    let last = std::cell::Cell::new(0.0);
    let x = || {
        last.set(last.get() + 0.125);
        last.get()
    };
    let points = |n: usize| (0..n).map(|_| x()).collect::<Vec<f64>>();
    let param = |name: &str, kind| Param {
        name: name.into(),
        kind,
        value: x(),
        expr: format!("{name}*2 # 두 배"),
        min: x(),
        max: x(),
    };
    let first = Shared(feff("feff0001.dat").into());
    let row = |number: usize, feff: &Shared| Row {
        label: format!("Cu-O/{number}"),
        number,
        reff: x(),
        enabled: true,
        feff: feff.clone(),
        s02: Some("0.9*amp".into()),
        locals: [
            param("n", Kind::Fixed),
            param("sigma2", Kind::Vary),
            param("third", Kind::Expr),
            param("fourth", Kind::Vary),
        ],
    };
    let path_param = |path, name: &str| PathParam {
        dataset: 1,
        path,
        name: name.into(),
        value: x(),
        stderr: Some(x()),
    };
    Fit {
        inputs: Inputs {
            ft: Ranges {
                kmin: x(),
                kmax: x(),
                kweight: 2,
                dk: x(),
                kwindow: Window::Hanning,
                rmin: x(),
                rmax: x(),
                dr: x(),
                rwindow: Window::Kaiser,
                fitspace: FitSpace::Q,
            },
            model: Some(Model {
                paths: vec![
                    row(3, &first),
                    row(4, &Shared(feff("feff0002.dat").into())),
                    row(5, &first),
                ],
                params: vec![param("amp", Kind::Vary), param("e0/1", Kind::Expr)],
                user_funcs: "f(x) = x/2\n# 끝".into(),
                fit: true,
            }),
        },
        result: Some(FeffitResult {
            best: vec![best("amp", x(), Some(x())), best("한", x(), Some(x()))],
            derived: vec![best("amp_2", x(), Some(x()))],
            path_params: vec![path_param(0, "degen"), path_param(2, "s02")],
            covar: Ok(vec![vec![Some(x()), Some(x())], vec![Some(x()), Some(x())]]),
            on_bound: vec!["amp".into(), "".into()],
            without_effect: vec!["한".into()],
            nvarys: 11,
            nfree: 12,
            ndata: 13,
            n_idp: x(),
            nfev: 14,
            info: 15,
            chi_square: x(),
            chi2_reduced: Some(x()),
            rfactor: x(),
            aic: x(),
            bic: x(),
        }),
        output: XafsOutput {
            r: points(3),
            chir_re: points(3),
            chir_im: points(3),
            chir_mag: points(3),
            chir_pha: points(3),
            q: points(4),
            chiq_re: points(4),
            chiq_im: points(4),
            chiq_mag: points(4),
            chiq_pha: points(4),
        },
    }
}

/// Every reason why a fit has no uncertainties.
fn reasons() -> [NoErrors; 4] {
    [
        NoErrors::Points {
            n_idp: 1.5,
            nvarys: 2,
        },
        NoErrors::NoMisfit,
        NoErrors::Search { nfev: 900 },
        NoErrors::Flat(vec!["amp".into(), "a/b".into()]),
    ]
}

/// Fits in which every field that can be unset is so in one of them, and what
/// holds such fields is there in another.
fn bare() -> Vec<Fit> {
    let output = XafsOutput {
        r: vec![],
        chir_re: vec![],
        chir_im: vec![],
        chir_mag: vec![],
        chir_pha: vec![],
        q: vec![],
        chiq_re: vec![],
        chiq_im: vec![],
        chiq_mag: vec![],
        chiq_pha: vec![],
    };
    let mut nothing = Fit { output, ..full() };
    nothing.inputs.model = None;
    nothing.result = None;

    let mut unknown = full();
    let model = unknown.inputs.model.as_mut().unwrap();
    model.paths.iter_mut().for_each(|row| row.s02 = None);
    let result = unknown.result.as_mut().unwrap();
    result.chi2_reduced = None;
    let errors = result.best.iter_mut().chain(&mut result.derived);
    errors.for_each(|best| best.stderr = None);
    result.path_params[1].stderr = None;
    result.covar = Ok(vec![vec![None, None], vec![None, Some(0.5)]]);

    let with = |covar| {
        let mut fit = nothing.clone();
        let result = FeffitResult {
            best: vec![],
            covar,
            ..full().result.unwrap()
        };
        fit.result = Some(result);
        fit
    };
    let mut fits = vec![nothing.clone(), unknown, with(Ok(vec![]))];
    fits.extend(reasons().map(|why| with(Err(why))));
    fits
}

impl Rng {
    fn param(&mut self) -> Param {
        Param {
            name: self.name(),
            kind: self.of(&[Kind::Vary, Kind::Fixed, Kind::Expr]),
            value: self.number(),
            expr: self.name(),
            min: self.number(),
            max: self.number(),
        }
    }

    /// An uncertainty: one that is no number is one not known.
    fn error(&mut self) -> Option<f64> {
        self.maybe(Rng::number).filter(|x| !x.is_nan())
    }

    fn best(&mut self) -> Best {
        Best {
            name: self.name(),
            value: self.number(),
            stderr: self.error(),
        }
    }

    fn result(&mut self) -> FeffitResult {
        let best = self.list(Rng::best);
        let count = best.len();
        FeffitResult {
            derived: self.list(Rng::best),
            path_params: self.list(|rng| PathParam {
                dataset: rng.index(),
                path: rng.index(),
                name: rng.name(),
                value: rng.number(),
                stderr: rng.error(),
            }),
            covar: match self.below(8) {
                0 => Err(NoErrors::NoMisfit),
                1 => Err(NoErrors::Flat(self.list(Rng::name))),
                2 => Err(NoErrors::Search { nfev: self.whole() }),
                3 => Err(NoErrors::Points {
                    n_idp: self.number(),
                    nvarys: self.index(),
                }),
                _ => Ok((0..count)
                    .map(|_| (0..count).map(|_| self.error()).collect())
                    .collect()),
            },
            on_bound: self.list(Rng::name),
            without_effect: self.list(Rng::name),
            nvarys: self.index(),
            nfree: self.index(),
            ndata: self.index(),
            n_idp: self.number(),
            nfev: self.whole(),
            info: self.whole(),
            chi_square: self.number(),
            chi2_reduced: self.maybe(Rng::number),
            rfactor: self.number(),
            aic: self.number(),
            bic: self.number(),
            best,
        }
    }

    fn fit(&mut self, files: &[Shared]) -> Fit {
        let spaces = [FitSpace::K, FitSpace::R, FitSpace::Q, FitSpace::W];
        let (r, q) = (self.below(4), self.below(4));
        Fit {
            inputs: Inputs {
                ft: Ranges {
                    kmin: self.number(),
                    kmax: self.number(),
                    kweight: self.whole(),
                    dk: self.number(),
                    kwindow: self.window(),
                    rmin: self.number(),
                    rmax: self.number(),
                    dr: self.number(),
                    rwindow: self.window(),
                    fitspace: self.of(&spaces),
                },
                model: self.maybe(|rng| Model {
                    paths: rng.list(|rng| Row {
                        label: rng.name(),
                        number: rng.index(),
                        reff: rng.number(),
                        enabled: rng.below(2) == 0,
                        feff: rng.of(files),
                        s02: rng.maybe(Rng::name),
                        locals: std::array::from_fn(|_| rng.param()),
                    }),
                    params: rng.list(Rng::param),
                    user_funcs: rng.name(),
                    fit: rng.below(2) == 0,
                }),
            },
            result: self.maybe(Rng::result),
            output: XafsOutput {
                r: self.numbers(r),
                chir_re: self.numbers(r),
                chir_im: self.numbers(r),
                chir_mag: self.numbers(r),
                chir_pha: self.numbers(r),
                q: self.numbers(q),
                chiq_re: self.numbers(q),
                chiq_im: self.numbers(q),
                chiq_mag: self.numbers(q),
                chiq_pha: self.numbers(q),
            },
        }
    }
}

#[test]
fn a_fit_comes_back_as_it_was() {
    let folder = Folder::new("fits");
    let path = folder.join("a.h5");
    let through = |fits: &[Fit]| {
        save(&path, &tree_of(fits), "a test", "1.2.3", None).unwrap();
        fits_of(open(&path).unwrap().0).unwrap()
    };
    let mut all = vec![full()];
    all.extend(bare());
    for fits in [vec![], vec![full()], all] {
        assert_same(&through(&fits), &fits, fits.len());
    }
    let files = [("a\0b/구리.dat", "feff0001.dat"), ("", "feff0002.dat")];
    let files = files.map(|(name, of)| {
        let bytes = std::fs::read(data(of)).unwrap();
        Shared(FeffPath::from_bytes(name, bytes).unwrap().into())
    });
    for seed in 1..=200 {
        let mut rng = Rng(seed);
        let fits = rng.list(|rng| rng.fit(&files));
        let back = if seed <= 40 {
            through(&fits)
        } else {
            fits_of(tree_of(&fits)).unwrap()
        };
        assert_same(&back, &fits, format!("seed {seed}"));
    }
}

type Covariance = Result<Vec<Vec<Option<f64>>>, NoErrors>;

fn root_of_reason(why: NoErrors) -> Group {
    let mut root = Group::default();
    put(&mut root, "why", &Covariance::Err(why)).unwrap();
    root
}

fn reason_again(mut root: Group) -> Result<Group, ProjectError> {
    let covariance: Covariance = take(&mut root, "why")?;
    put(&mut root, "why", &covariance)?;
    Ok(root)
}

#[test]
fn a_member_that_is_gone_is_missed_unless_it_is_said_to_be_unset() {
    // The first of a list alone has the places of the one compared with.
    let bare: Vec<Group> = bare().into_iter().map(|fit| tree_of(&[fit])).collect();
    a_member_gone_is_missed(&tree_of(&[full()]), &bare, &again);
    for root in reasons().map(root_of_reason) {
        a_member_gone_is_missed(&root, &[], &reason_again);
    }
}

#[test]
fn a_member_of_another_kind_is_refused_at_its_place() {
    a_member_of_another_kind_is_refused(&tree_of(&[full()]), &again);
    for root in reasons().map(root_of_reason) {
        a_member_of_another_kind_is_refused(&root, &reason_again);
    }
}

#[test]
fn what_the_program_does_not_know_is_refused_at_its_place() {
    what_is_not_known_is_refused(&tree_of(&[full()]), &again);
    for root in reasons().map(root_of_reason) {
        what_is_not_known_is_refused(&root, &reason_again);
    }
}

#[test]
fn a_word_or_a_number_that_stands_for_nothing_is_refused_at_its_place() {
    let words = a_value_that_stands_for_nothing_is_refused(&tree_of(&[full()]), &again);
    let words: BTreeSet<&str> = words.iter().map(|place| split(place).1).collect();
    assert_eq!(
        words,
        BTreeSet::from(["kind", "kwindow", "rwindow", "space", "type"])
    );
    for root in reasons().map(root_of_reason) {
        let words = a_value_that_stands_for_nothing_is_refused(&root, &reason_again);
        assert_eq!(words, ["/why/kind"]);
    }
}

/// `root` with the points of the list at `place` one more or one less.
fn of_another_length(root: &Group, place: &str, longer: bool) -> Option<Group> {
    fn change<T: Default>(values: &mut Vec<T>, longer: bool) {
        if longer {
            values.push(T::default());
        } else {
            values.pop();
        }
    }
    let mut changed = root.clone();
    let Member::Data(data) = member_at(&mut changed, place) else {
        return None;
    };
    match &mut data.value {
        Value::Reals(values) => change(values, longer),
        Value::Wholes(values) => change(values, longer),
        Value::Texts(values) => change(values, longer),
        _ => return None,
    }
    Some(changed)
}

#[test]
fn a_column_is_as_long_as_the_others() {
    let root = tree_of(&[full()]);
    let lists = ["on_bound", "without_effect"];
    let mut found = Vec::new();
    for place in places(&root) {
        for longer in [false, true] {
            let Some(changed) = of_another_length(&root, &place, longer) else {
                continue;
            };
            let (section, name) = split(&place);
            if lists.contains(&name) {
                assert!(fits_of(changed).is_ok(), "{place}");
                continue;
            }
            let (at, problem) = refused(&again, changed);
            match name {
                "r" | "q" => assert_eq!(at, format!("{section}/magnitude")),
                "name" => assert_eq!(at, format!("{section}/value")),
                _ => assert_eq!(at, place),
            }
            found.push(problem);
        }
    }
    // Of the results: 3 columns, 3 and 5; of the output: 5 and 5.
    assert_eq!(found.len(), 2 * 21);
    for problem in [
        "has 1 rows, and name 2",
        "has 3 rows, and name 2",
        "has 2 points and chi_r/r 3",
        "has 5 points and chi_q/q 4",
    ] {
        assert!(found.iter().any(|said| said == problem), "{problem}");
    }

    let mut fit = full();
    fit.output.chiq_pha.pop();
    let error = root_of(&[full(), fit]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "/fits/00002/output/chi_q/phase: has 3 points and chi_q/q 4"
    );
}

#[test]
fn other_programs_find_the_transforms_to_draw() {
    let mut root = tree_of(&[full(), bare().remove(0)]);
    let mut attributes = |place: &str| match member_at(&mut root, place) {
        Member::Group(group) => group.attributes.clone(),
        other => panic!("{place}: {other:?}"),
    };
    for (section, axis) in [("chi_r", "r"), ("chi_q", "q")] {
        let found = attributes(&format!("/fits/00001/output/{section}"));
        let more = vec!["real".into(), "imaginary".into()];
        assert_eq!(found["NX_class"], Attribute::Text("NXdata".into()));
        assert_eq!(found["signal"], Attribute::Text("magnitude".into()));
        assert_eq!(found["auxiliary_signals"], Attribute::Texts(more));
        assert_eq!(found["axes"], Attribute::Text(axis.into()));
        // Without a point there is nothing to draw.
        let empty = attributes(&format!("/fits/00002/output/{section}"));
        assert_eq!(empty["NX_class"], Attribute::Text("NXcollection".into()));
        assert_eq!(empty.len(), 1);
    }
}

#[test]
fn a_covariance_has_a_row_and_a_column_for_each_value() {
    let place = "/fits/00001/result/covariance";
    let root = tree_of(&[full()]);
    for (rows, columns, problem) in [
        (1, 1, "has 1 rows for 2 values"),
        (3, 3, "has 3 rows for 2 values"),
        (0, 0, "has 0 rows for 2 values"),
        (2, 1, "has rows of another length than its columns"),
        (1, 4, "has rows of another length than its columns"),
        (0, 2, "has rows of another length than its columns"),
        // As many lists of nothing as the file likes.
        (
            usize::MAX >> 1,
            0,
            "has rows of another length than its columns",
        ),
    ] {
        let table = Grid::new(rows, columns, vec![0.5; rows * columns]).unwrap();
        let mut changed = root.clone();
        *member_at(&mut changed, place) = Value::Grid(table).into();
        let (at, said) = refused(&again, changed);
        assert_eq!((&*at, &*said), (place, problem), "{rows} x {columns}");
    }

    let of = |rows: Vec<Vec<Option<f64>>>| {
        let mut fit = full();
        fit.result.as_mut().unwrap().covar = Ok(rows);
        root_of(&[fit]).unwrap_err().to_string()
    };
    assert_eq!(
        of(vec![vec![None], vec![None, None]]),
        format!("{place}: has rows of another length than its columns")
    );
    assert_eq!(
        of(vec![vec![None]]),
        format!("{place}: has 1 rows for 2 values")
    );
}

#[test]
fn an_uncertainty_that_is_not_known_is_no_number_in_the_file() {
    let result = "/fits/00001/result";
    let mut root = tree_of(&bare()[1..2]);
    for (place, unknown) in [
        ("best/stderr", vec![true, true]),
        ("derived/stderr", vec![true]),
        ("path_parameters/stderr", vec![false, true]),
        ("covariance", vec![true, true, true, false]),
    ] {
        let found = match member_at(&mut root, &format!("{result}/{place}")) {
            Member::Data(data) => match &data.value {
                Value::Reals(errors) => errors.clone(),
                Value::Grid(errors) => errors.values().to_vec(),
                other => panic!("{place}: {other:?}"),
            },
            other => panic!("{place}: {other:?}"),
        };
        let found: Vec<bool> = found.iter().map(|error| error.is_nan()).collect();
        assert_eq!(found, unknown, "{place}");
    }

    // One said to be known cannot be told from it.
    let refused = |change: &dyn Fn(&mut FeffitResult)| {
        let mut fit = full();
        change(fit.result.as_mut().unwrap());
        root_of(&[fit]).unwrap_err().to_string()
    };
    let nan = Some(f64::NAN);
    let said = "has a NaN, which stands for a value that is not known";
    for (place, found) in [
        ("best/stderr", refused(&|r| r.best[1].stderr = nan)),
        ("derived/stderr", refused(&|r| r.derived[0].stderr = nan)),
        (
            "path_parameters/stderr",
            refused(&|r| r.path_params[1].stderr = nan),
        ),
        (
            "covariance",
            refused(&|r| r.covar.as_mut().unwrap()[1][0] = nan),
        ),
    ] {
        assert_eq!(found, format!("{result}/{place}: {said}"));
    }
}

#[test]
fn a_list_of_a_known_length_is_of_that_length() {
    let locals = "/fits/00001/inputs/model/paths/00002/locals";
    let root = tree_of(&[full()]);
    let changed = |change: &dyn Fn(&mut Group)| {
        let mut root = root.clone();
        match member_at(&mut root, locals) {
            Member::Group(group) => change(group),
            other => panic!("{other:?}"),
        }
        refused(&again, root)
    };
    let (at, problem) = changed(&|group| drop(group.members.remove("00004")));
    assert_eq!((at, &*problem), (format!("{locals}/00004"), "is not there"));
    let (at, problem) = changed(&|group| {
        let more = group.members["00004"].clone();
        group.members.insert("00005".into(), more);
    });
    let not_known = "is not known to this program";
    assert_eq!((at, &*problem), (format!("{locals}/00005"), not_known));
}

/// A FEFF file of a Korean title, as a program of the time wrote it.
fn korean() -> Vec<u8> {
    let (title, ..) = encoding_rs::EUC_KR.encode("구리 박막 ");
    [&title[..], &std::fs::read(data("feff0001.dat")).unwrap()].concat()
}

#[test]
fn a_feff_file_is_the_same_path_from_a_project() {
    let folder = Folder::new("feff");
    let bytes = korean();
    assert!(std::str::from_utf8(&bytes).is_err());
    let file = folder.join("feff0001.dat");
    std::fs::write(&file, &bytes).unwrap();
    let mut from_file = FeffPath::from_path(&file).unwrap();
    std::fs::remove_file(&file).unwrap();

    let path = folder.join("a.h5");
    let mut root = Group::default();
    put(&mut root, "feff", &from_file).unwrap();
    save(&path, &root, "a test", "1.2.3", None).unwrap();
    let mut root = open(&path).unwrap().0;
    let mut from_project: FeffPath = take(&mut root, "feff").unwrap();
    assert_eq!(format!("{from_project:?}"), format!("{from_file:?}"));
    assert_eq!(from_project.file_bytes().map(|b| &b[..]), Some(&bytes[..]));
    for path in [&mut from_file, &mut from_project] {
        path.calc_chi(&KGrid::default_step(), Interp::Cubic)
            .unwrap();
    }
    assert!(!from_file.chi.is_empty());
    assert_eq!(from_project.chi, from_file.chi);

    // What was calculated is not of the file.
    let mut calculated = Group::default();
    put(&mut calculated, "feff", &from_file).unwrap();
    from_project = take(&mut calculated, "feff").unwrap();
    assert!(from_project.chi.is_empty());
}

#[test]
fn a_feff_path_with_more_than_its_file_is_refused() {
    let refused = |path: &FeffPath| {
        let mut root = Group::default();
        let error = put(&mut root, "feff", path).unwrap_err();
        assert_eq!(root, Group::default());
        error.to_string()
    };
    let file = feff("feff0001.dat");
    let parsed = FeffPath::new(file.feffdat().clone()).unwrap();
    assert_eq!(refused(&parsed), "/feff: was read from no file");
    let mut shifted = file.clone();
    shifted.params.e0 = 0.5;
    let mut unused = file.clone();
    unused.use_path = false;
    for path in [shifted, unused] {
        assert_eq!(
            refused(&path),
            "/feff: has parameters that are not those of its file"
        );
    }
}

#[test]
fn a_damaged_feff_file_is_refused_at_its_place() {
    let bytes = std::fs::read(data("feff0001.dat")).unwrap();
    let through = |bytes: Vec<u8>| {
        let mut root = Group::default();
        put(&mut root, "feff", &feff("feff0001.dat")).unwrap();
        *member_at(&mut root, "/feff/data") = Value::Bytes(bytes).into();
        take::<FeffPath>(&mut root, "feff")
    };
    assert!(through(bytes.clone()).is_ok());
    let mut refused = 0;
    for length in (0..bytes.len()).step_by(97) {
        let read = FeffPath::from_bytes("구리/a.dat", &bytes[..length]);
        match (through(bytes[..length].to_vec()), read) {
            (Ok(_), Ok(_)) => {}
            (Err(ProjectError::At { place, problem }), Err(_)) => {
                assert_eq!(place, "/feff/data");
                assert!(problem.contains("feff0001.dat"), "{problem}");
                refused += 1;
            }
            other => panic!("{length}: {other:?}"),
        }
    }
    assert!(refused > 10, "{refused}");
}

#[test]
fn a_feff_file_of_many_paths_is_in_the_project_once() {
    let folder = Folder::new("once");
    let path = folder.join("a.h5");
    let size_of = |files: [&[u8]; 8]| {
        let mut fit = full();
        let model = fit.inputs.model.as_mut().unwrap();
        let row = |bytes| Row {
            feff: Shared(FeffPath::from_bytes("a.dat", bytes).unwrap().into()),
            ..model.paths[0].clone()
        };
        model.paths = files.map(row).into();
        save(&path, &tree_of(&[fit.clone()]), "a test", "1.2.3", None).unwrap();
        assert_same(&fits_of(open(&path).unwrap().0).unwrap(), &[fit], "");
        std::fs::metadata(&path).unwrap().len()
    };
    let file = std::fs::read(data("feff0001.dat")).unwrap();
    let others: [Vec<u8>; 8] = std::array::from_fn(|i| [&b"0123456"[..i], &file].concat());
    let one = size_of([&file; 8]);
    let eight = size_of(others.each_ref().map(|bytes| &bytes[..]));
    // Seven files packed, less what the names of the first take.
    assert!(one + 7 * 1500 < eight, "{one} {eight}");
}

/// What the kept file holds.
fn kept() -> Vec<Fit> {
    let mut fits = vec![full()];
    fits.extend(bare());
    fits
}

const KEPT: &str = "project_v0_fit.h5";

/// As the kept file of spectra is; see there.
#[test]
fn the_kept_project_opens() {
    let root = open(data(KEPT)).unwrap().0;
    assert_eq!(contents(&root), contents(&tree_of(&kept())));
    assert_same(&fits_of(root).unwrap(), &kept(), "");
}

#[test]
#[ignore = "writes the file the test above reads"]
fn write_the_kept_project() {
    let name = format!("project_v{FORMAT_VERSION}_fit.h5");
    save(data(&name), &tree_of(&kept()), "feffit", "0", None).unwrap();
}

#[test]
fn a_wrong_byte_is_an_error_or_a_value() {
    let folder = Folder::new("fit_byte");
    let path = folder.join("a.h5");
    let whole = std::fs::read(data(KEPT)).unwrap();
    for at in (0..whole.len()).step_by(whole.len() / 60) {
        let mut bytes = whole.clone();
        bytes[at] ^= 1 << (at % 8);
        std::fs::write(&path, &bytes).unwrap();
        if let Ok(fits) = open(&path).and_then(|(root, _)| fits_of(root)) {
            tree_of(&fits);
        }
    }
}

/// A fit of `path` to twice its own χ(k) with a ripple on it.
fn fitted(path: &FeffPath) -> Fit {
    let mut first = path.clone();
    let grid = KGrid::default_step();
    first.calc_chi(&grid, Interp::Cubic).unwrap();
    let ripple = |(i, x): (usize, &f64)| 2.0 * x + 1e-4 * (i as f64 * 0.7).sin();
    let chi: Vec<f64> = first.chi.iter().enumerate().map(ripple).collect();
    let transform = Transform::defaults();
    let output = xafsft(&transform, &chi, 6.0).unwrap();
    let mut specs = PathSpec::defaults(path.feffdat().degen);
    specs.s02 = Spec::Expr("amp".into());
    specs.sigma2 = Spec::Expr("sig2".into());
    let mut data = [FitDataSet {
        dataset: DataSet::new(first.k, chi, vec![path.clone()], transform),
        specs: vec![specs],
        epsilon_k: Some(1e-3),
    }];
    let mut params = Parameters::new();
    params.add_var("amp", 1.0);
    params.add_var("sig2", 0.001);
    params.add_expr("amp_2", "amp*2");
    let result = feffit(&mut params, &mut data).unwrap();
    Fit {
        result: Some(result),
        output,
        ..full()
    }
}

#[test]
fn a_fit_made_again_from_a_project_gives_what_the_project_holds() {
    let folder = Folder::new("fitted");
    let path = folder.join("a.h5");
    let mut fit = fitted(&feff("feff0001.dat"));
    let result = fit.result.as_ref().unwrap();
    assert!(result.covar.is_ok() && result.best[0].stderr.is_some());
    let model = fit.inputs.model.as_mut().unwrap();
    model.paths.truncate(1);

    save(&path, &tree_of(&[fit.clone()]), "a test", "1.2.3", None).unwrap();
    let back = fits_of(open(&path).unwrap().0).unwrap();
    assert_same(&back, &[fit], "");
    let model = back[0].inputs.model.as_ref().unwrap();
    let again = fitted(&model.paths[0].feff.0);
    assert_eq!(
        format!("{:?}", again.result),
        format!("{:?}", back[0].result)
    );
}
