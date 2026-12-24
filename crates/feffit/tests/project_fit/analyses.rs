//! What a peak fit and a principal component analysis give, and what the other
//! analyses are set to.

use std::collections::BTreeSet;

use feffit::feffinp::Edge;
use feffit::project::{
    Attribute, Group, Member, ProjectError, Stored, Value, open, put, save, take,
};
use feffit::xasdata::XasGroup;
use feffit::xasdata::process::align::AlignFit;
use feffit::xasdata::process::peakfit::{Lineshape, PeakFit, PeakSpace, Shape, peak_fit};
use feffit::xasproc::pca::{PcaFit, PcaModel, pca_fit, pca_train};

use super::record::{
    a_member_gone_is_missed, a_member_of_another_kind_is_refused,
    a_value_that_stands_for_nothing_is_refused, member_at, places, refused, split,
    what_is_not_known_is_refused,
};
use super::tree::{Folder, Rng, contents};

#[derive(Debug, Clone)]
struct Analyses {
    edge: Edge,
    align: AlignFit,
    space: PeakSpace,
    peaks: PeakFit,
    model: PcaModel,
    fit: PcaFit,
}

feffit::record! { struct Analyses: "NXprocess" { edge, align, space, peaks, model, fit } }

fn root_of(all: &Analyses) -> Result<Group, ProjectError> {
    let mut root = Group::default();
    put(&mut root, "all", all)?;
    Ok(root)
}

fn all_of(mut root: Group) -> Result<Analyses, ProjectError> {
    let all = take(&mut root, "all")?;
    assert_eq!(root, Group::default());
    Ok(all)
}

fn again(root: Group) -> Result<Group, ProjectError> {
    all_of(root).and_then(|all| root_of(&all))
}

fn step(name: &str, e0: f64) -> Lineshape {
    Lineshape {
        name: name.to_owned(),
        shape: Shape::Erf,
        values: [1.0, e0, 1.5, 0.0],
        fixed: [false, false, false, false],
    }
}

/// Edges at 7112 eV and a little above on one grid, each with a peak.
fn spectra() -> (Vec<f64>, Vec<Vec<f64>>) {
    let energy: Vec<f64> = (0..60).map(|i| 7100.0 + 0.5 * f64::from(i)).collect();
    let spectrum = |k: u32| {
        let at = 7112.0 + 0.4 * f64::from(k);
        let of = |e: &f64| {
            let peak = 0.2 * f64::from(k + 1) * (-(e - at - 3.0).powi(2)).exp();
            0.5 + (e - at).atan() / std::f64::consts::PI + peak
        };
        energy.iter().map(of).collect()
    };
    let rows = (0..4).map(spectrum).collect();
    (energy, rows)
}

fn run() -> Analyses {
    let (energy, rows) = spectra();
    let mut group = XasGroup::from_mu("a", energy, rows[0].clone());
    group.e0 = Some(7112.0);
    group.norm = Some(rows[0].clone());
    let mut peak = step("구리/peak", 7115.0);
    peak.shape = Shape::PseudoVoigt;
    peak.values = [0.2, 7115.0, 1.0, 0.5];
    peak.fixed = [false, false, false, true];
    let lineshapes = [step("edge", 7112.0), peak];
    let peaks = peak_fit(&group, PeakSpace::Norm, -10.0, 15.0, &lineshapes, true).unwrap();
    assert!(peaks.errors.iter().flatten().any(Option::is_some));
    let model = pca_train(&rows[..3]).unwrap();
    let fit = pca_fit(&rows[3], &model, 2, true).unwrap();
    Analyses {
        edge: Edge::L3,
        align: AlignFit::default(),
        space: PeakSpace::Norm,
        peaks,
        model,
        fit,
    }
}

/// Every list with something in it, and everything optional there.
fn full() -> Analyses {
    let mut all = run();
    all.peaks.on_bound = vec![(0, 2), (1, 3)];
    all.peaks.without_effect = vec![(0, 1)];
    all.peaks.errors = vec![
        [Some(0.01), Some(0.02), Some(0.03), None],
        [Some(0.01), Some(0.02), Some(0.03), Some(0.04)],
    ];
    all.peaks.gave_up = Some(400);
    all.fit.gave_up = Some(17);
    all
}

/// Whatever can be unset unset.
fn bare() -> Analyses {
    let mut all = full();
    all.peaks.gave_up = None;
    all.peaks.errors = vec![[None; 4]; 2];
    all.fit.gave_up = None;
    all
}

impl Rng {
    fn curve(&mut self, n: usize) -> Vec<f64> {
        (0..n).map(|_| self.number()).collect()
    }

    fn table(&mut self, rows: usize, n: usize) -> Vec<Vec<f64>> {
        (0..rows).map(|_| self.curve(n)).collect()
    }

    fn lineshape(&mut self) -> Lineshape {
        let shape = self.of(&Shape::ALL);
        let mut lineshape = Lineshape {
            name: self.name(),
            shape,
            values: [(); 4].map(|()| self.number()),
            fixed: [(); 4].map(|()| self.below(2) == 0),
        };
        if shape.nparams() < 4 {
            lineshape.values[3] = 0.0;
            lineshape.fixed[3] = false;
        }
        lineshape
    }

    fn some_of(&mut self, lineshapes: &[Lineshape]) -> Vec<(usize, usize)> {
        let values = |(l, ls): (usize, &Lineshape)| (0..ls.shape.nparams()).map(move |i| (l, i));
        let all = lineshapes.iter().enumerate().flat_map(values);
        all.filter(|_| self.below(3) == 0).collect()
    }

    fn peaks(&mut self) -> PeakFit {
        let lineshapes = self.list(Rng::lineshape);
        let (n, shapes) = (self.below(4), lineshapes.len());
        PeakFit {
            energy: self.curve(n),
            data: self.curve(n),
            model: self.curve(n),
            residual: self.curve(n),
            components: self.table(shapes, n),
            errors: (lineshapes.iter())
                .map(|ls| {
                    let errors = [0, 1, 2, 3].map(|i| (i, self.maybe(Rng::number)));
                    errors.map(|(i, error)| error.filter(|_| i < ls.shape.nparams()))
                })
                .collect(),
            on_bound: self.some_of(&lineshapes),
            without_effect: self.some_of(&lineshapes),
            lineshapes,
            rfactor: self.number(),
            chi_square: self.number(),
            chi_reduced: self.number(),
            ndata: n,
            nvarys: self.index(),
            gave_up: self.maybe(Rng::whole),
        }
    }

    fn model(&mut self) -> PcaModel {
        let (spectra, n) = (2 + self.below(3), 2 + self.below(3));
        PcaModel {
            ydat: self.table(spectra, n),
            mean: self.curve(n),
            components: self.table(spectra, n),
            eigenvalues: self.curve(spectra),
            variances: self.curve(spectra),
            ind: self.curve(spectra),
            nsig: self.below(spectra),
        }
    }

    fn analyses(&mut self) -> Analyses {
        let n = self.below(4);
        Analyses {
            edge: self.of(&[Edge::K, Edge::L1, Edge::L2, Edge::L3]),
            align: AlignFit {
                range: (self.number(), self.number()),
                smooth: self.below(2) == 0,
            },
            space: self.of(&[PeakSpace::Flat, PeakSpace::Norm]),
            peaks: self.peaks(),
            model: self.model(),
            fit: PcaFit {
                weights: self.list(Rng::number),
                yfit: self.curve(n),
                ydat: self.curve(n),
                chi_square: self.number(),
                data_scale: self.number(),
                gave_up: self.maybe(Rng::whole),
            },
        }
    }
}

#[test]
fn an_analysis_comes_back_as_it_was() {
    let folder = Folder::new("analyses");
    let path = folder.join("a.h5");
    let same = |wanted: &Analyses, in_file: bool| {
        let mut root = root_of(wanted).unwrap();
        if in_file {
            save(&path, &root, "a test", "1.2.3", None).unwrap();
            root = open(&path).unwrap().0;
        }
        let back = all_of(root).unwrap();
        assert_eq!(format!("{back:?}"), format!("{wanted:?}"));
        // `Debug` has one word for every NaN.
        let trees = [&back, wanted].map(|all| contents(&root_of(all).unwrap()));
        assert_eq!(trees[0], trees[1]);
    };
    for all in [run(), full(), bare()] {
        same(&all, true);
    }
    for seed in 1..=200 {
        same(&Rng(seed).analyses(), seed <= 40);
    }
}

#[test]
fn a_shape_is_stored_by_its_name() {
    for shape in Shape::ALL {
        let mut all = full();
        all.peaks.lineshapes[0].shape = shape;
        all.peaks.on_bound.clear();
        let mut root = root_of(&all).unwrap();
        let stored = member_at(&mut root, "/all/peaks/lineshapes/00001/shape");
        assert_eq!(*stored, Value::Text(shape.name().to_owned()).into());
    }
}

#[test]
fn a_value_of_a_lineshape_is_stored_by_its_name() {
    use Shape::*;
    let energy = Some("eV");
    for (shape, sigma, fourth) in [
        (Atan, energy, None),
        (Erf, energy, None),
        (Logistic, energy, None),
        (Gaussian, energy, None),
        (Lorentzian, energy, None),
        (StudentsT, None, None),
        (Voigt, energy, Some(("gamma", energy))),
        (PseudoVoigt, energy, Some(("fraction", None))),
        (Pearson7, energy, Some(("exponent", None))),
    ] {
        let there = fourth.is_some();
        let mut all = full();
        let peaks = &mut all.peaks;
        peaks.lineshapes[1].shape = shape;
        peaks.lineshapes[1].values = [0.1, 0.2, 0.3, if there { 0.4 } else { 0.0 }];
        peaks.lineshapes[1].fixed = [false, false, false, there];
        peaks.errors[1] = [None, Some(0.02), None, None];
        peaks.on_bound = vec![(1, 2)];
        peaks.without_effect = vec![(1, 0)];

        let mut root = root_of(&all).unwrap();
        let Member::Group(lineshape) = member_at(&mut root, "/all/peaks/lineshapes/00002") else {
            panic!("{shape:?}");
        };
        let names = ["center", "height", "name", "shape", "sigma"].into_iter();
        let names: BTreeSet<&str> = names.chain(fourth.map(|(name, _)| name)).collect();
        assert!(lineshape.members.keys().eq(names), "{lineshape:?}");
        let of = |name: &str| {
            let of = lineshape.section(name).unwrap();
            let is = |what: &str| of.members[what] == Value::Flag(true).into();
            let units = |number: &str| match &of.members[number] {
                Member::Data(data) => data.attributes.get("units").cloned(),
                other => panic!("{other:?}"),
            };
            let stderr = of.members.get("stderr");
            if stderr.is_some() {
                assert_eq!(units("stderr"), units("value"), "{shape:?} {name}");
            }
            (
                f64::read(&of.members["value"]).unwrap(),
                units("value"),
                stderr.map(|stderr| f64::read(stderr).unwrap()),
                ["fixed", "on_bound", "without_effect"].map(is),
            )
        };
        let text = |units: Option<&str>| units.map(|units| Attribute::Text(units.to_owned()));
        assert_eq!(of("height"), (0.1, None, None, [false, false, true]));
        assert_eq!(of("center"), (0.2, text(energy), Some(0.02), [false; 3]));
        assert_eq!(of("sigma"), (0.3, text(sigma), None, [false, true, false]));
        if let Some((name, units)) = fourth {
            assert_eq!(of(name), (0.4, text(units), None, [true, false, false]));
        }

        let back = all_of(root).unwrap().peaks;
        assert_eq!(format!("{back:?}"), format!("{:?}", all.peaks));
    }
}

#[test]
fn a_fourth_value_that_a_shape_does_not_have_is_not_stored() {
    let mut all = full();
    let peaks = &mut all.peaks;
    (peaks.lineshapes[0].values[3], peaks.lineshapes[0].fixed[3]) = (0.5, true);
    peaks.errors[0][3] = Some(0.1);
    let back = all_of(root_of(&all).unwrap()).unwrap().peaks;
    assert_eq!(back.lineshapes[0].values[3], 0.0);
    assert!(!back.lineshapes[0].fixed[3]);
    assert_eq!(back.errors[0][3], None);
}

#[test]
fn a_damaged_analysis_is_refused_at_its_place() {
    let root = root_of(&full()).unwrap();
    a_member_gone_is_missed(&root, &[root_of(&bare()).unwrap()], &again);
    a_member_of_another_kind_is_refused(&root, &again);
    what_is_not_known_is_refused(&root, &again);
    let words = a_value_that_stands_for_nothing_is_refused(&root, &again);
    let words: BTreeSet<&str> = words.iter().map(|place| split(place).1).collect();
    assert_eq!(words, BTreeSet::from(["edge", "shape", "space"]));
}

/// `root` with a value, a row or a column less in the list or table at
/// `place`.
fn cut(root: &Group, place: &str) -> Vec<Group> {
    let Member::Data(data) = member_at(&mut root.clone(), place).clone() else {
        return Vec::new();
    };
    let cut = match data.value {
        Value::Reals(values) => vec![values[1..].to_vec().store()],
        Value::Wholes(values) => vec![values[1..].to_vec().store()],
        Value::Grid(table) => {
            let rows = Vec::<Vec<f64>>::read(&Value::Grid(table).into()).unwrap();
            let narrower: Vec<_> = rows.iter().map(|row| row[1..].to_vec()).collect();
            vec![rows[1..].to_vec().store(), narrower.store()]
        }
        _ => Vec::new(),
    };
    let with = |member: Result<Member, ProjectError>| {
        let mut changed = root.clone();
        let Member::Data(cut) = member.unwrap() else {
            panic!("{place}");
        };
        let Member::Data(data) = member_at(&mut changed, place) else {
            panic!("{place}");
        };
        data.value = cut.value;
        changed
    };
    cut.into_iter().map(with).collect()
}

#[test]
fn lists_that_belong_together_are_of_one_length() {
    let root = root_of(&full()).unwrap();
    let mut said = BTreeSet::new();
    let mut taken = BTreeSet::new();
    for place in places(&root) {
        for changed in cut(&root, &place) {
            match again(changed.clone()) {
                Ok(_) => drop(taken.insert(place.clone())),
                Err(_) => {
                    let (at, problem) = refused(&again, changed);
                    assert!(split(&at).0.starts_with("/all/"), "{place}: {at}");
                    said.insert(format!("{at}: {problem}"));
                }
            }
        }
    }
    assert_eq!(taken.into_iter().collect::<Vec<_>>(), ["/all/fit/weights"]);
    for of in [
        "/all/peaks/curves/data: has 49 points and curves/energy 50",
        "/all/peaks/curves/components: has 1 rows for 2 lineshapes",
        "/all/model/curves/training: has 59 points and curves/mean 60",
        "/all/model/ind: has 2 rows for 3 spectra",
        "/all/fit/curves/model: has 59 points and curves/data 60",
    ] {
        assert!(said.contains(of), "{of}: {said:#?}");
    }
}

#[test]
fn what_an_analysis_counts_is_there() {
    type Change = fn(&mut Analyses);
    let changes: [(Change, &str); 9] = [
        (
            |all| all.peaks.on_bound = vec![(2, 0)],
            "/all/peaks/lineshapes/00003: is not there, and on_bound is said of it",
        ),
        (
            |all| all.peaks.on_bound = vec![(0, 3)],
            "/all/peaks/lineshapes/00001: has 3 values, and on_bound is said of another",
        ),
        (
            |all| all.peaks.without_effect = vec![(1, 3), (0, 3)],
            "/all/peaks/lineshapes/00001: has 3 values, and without_effect is said of another",
        ),
        (
            |all| all.peaks.ndata = 3,
            "/all/peaks/ndata: is 3, and curves/energy has 50",
        ),
        (
            |all| all.peaks.errors.truncate(1),
            "/all/peaks/lineshapes: has errors for 1, of 2",
        ),
        (
            |all| all.model.nsig = 3,
            "/all/model/nsig: is 3, of 3 components",
        ),
        (
            |all| all.model.ydat.truncate(1),
            "/all/model/curves/training: has 1 spectra, and a model is of 2 or more",
        ),
        (
            |all| all.model.mean.truncate(1),
            "/all/model/curves/mean: has 1 points, and a model is of 2 or more",
        ),
        (
            |all| all.model.components[2].push(0.0),
            "/all/model/curves/components: has 61 numbers in row 3 and 60 in the first",
        ),
    ];
    for (change, wanted) in changes {
        let mut all = full();
        change(&mut all);
        assert_eq!(root_of(&all).unwrap_err().to_string(), wanted);
    }
}
