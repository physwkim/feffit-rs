//! What a peak fit and a principal component analysis give, in a project, and
//! what the other analyses are set to. Lists that belong together are checked
//! to do so: these come from a file as well as from a run.

use super::ProjectError;
use super::record::{Field, Record, Stored, numbered};
use super::tree::{Group, Member};
use crate::feffinp::Edge;
use crate::record;
use crate::xasdata::process::align::AlignFit;
use crate::xasdata::process::peakfit::{Lineshape, PeakFit, PeakSpace, Shape};
use crate::xasproc::pca::{PcaFit, PcaModel};

type Done<T> = Result<T, ProjectError>;

record! {
    enum Edge { K = "K", L1 = "L1", L2 = "L2", L3 = "L3" }
}

record! {
    struct AlignFit: "NXparameters" { range in "eV", smooth }
}

record! {
    enum PeakSpace { Flat = "flat", Norm = "norm" }
}

record! {
    enum Shape {
        Atan = "atan",
        Erf = "erf",
        Logistic = "logistic",
        Gaussian = "gaussian",
        Lorentzian = "lorentzian",
        Voigt = "voigt",
        PseudoVoigt = "pvoigt",
        Pearson7 = "pearson7",
        StudentsT = "students_t",
    }
}

/// A value of a lineshape as it is set.
struct Set {
    value: f64,
    fixed: bool,
}

record! {
    struct Set: "NXparameters" { value, fixed }
}

/// A value of a lineshape as a fit leaves it.
struct Fitted {
    value: f64,
    fixed: bool,
    stderr: Option<f64>,
    on_bound: bool,
    without_effect: bool,
}

record! {
    struct Fitted: "NXparameters" { value, fixed, stderr, on_bound, without_effect }
}

/// A lineshape with each of its four values under the name the program shows
/// for it, or `unused` where its shape is without it.
struct Named<T> {
    name: String,
    shape: Shape,
    values: [T; 4],
}

fn names(shape: Shape) -> [&'static str; 4] {
    [0, 1, 2, 3].map(|i| match shape.param_name(i) {
        "" => "unused",
        name => name,
    })
}

impl<T: Record> Stored for Named<T> {
    fn store(&self) -> Done<Member> {
        let mut group = Group::of_class("NXparameters");
        self.name.put("name", None, &mut group)?;
        self.shape.put("shape", None, &mut group)?;
        for (name, value) in names(self.shape).iter().zip(&self.values) {
            value.put(name, None, &mut group)?;
        }
        Ok(group.into())
    }

    fn read(member: &Member) -> Done<Named<T>> {
        let group = member.as_group()?;
        let shape = Shape::take("shape", group)?;
        let [a, b, c, d] = names(shape).map(|name| T::take(name, group));
        Ok(Named {
            name: Field::take("name", group)?,
            shape,
            values: [a?, b?, c?, d?],
        })
    }
}

impl<T: Record> Record for Named<T> {}

impl Stored for Lineshape {
    fn store(&self) -> Done<Member> {
        let value = |i| Set {
            value: self.values[i],
            fixed: self.fixed[i],
        };
        let named = Named {
            name: self.name.clone(),
            shape: self.shape,
            values: [0, 1, 2, 3].map(value),
        };
        named.store()
    }

    fn read(member: &Member) -> Done<Lineshape> {
        let Named::<Set> {
            name,
            shape,
            values,
        } = Named::read(member)?;
        Ok(Lineshape {
            name,
            shape,
            values: values.each_ref().map(|of| of.value),
            fixed: values.each_ref().map(|of| of.fixed),
        })
    }
}

impl Record for Lineshape {}

/// A [`PeakFit`] with what it tells of a value beside the value.
struct Fit {
    lineshapes: Vec<Named<Fitted>>,
    rfactor: f64,
    chi_square: f64,
    chi_reduced: f64,
    ndata: usize,
    nvarys: usize,
    gave_up: Option<i32>,
    energy: Vec<f64>,
    data: Vec<f64>,
    model: Vec<f64>,
    residual: Vec<f64>,
    components: Vec<Vec<f64>>,
}

record! {
    struct Fit: "NXcollection" {
        lineshapes,
        rfactor,
        chi_square,
        chi_reduced as "reduced_chi_square",
        ndata,
        nvarys,
        gave_up,
    }
    "curves": "NXdata" { energy in "eV", data, model, residual, components }
    with one_curve_for_each_lineshape
}

impl Stored for PeakFit {
    fn store(&self) -> Done<Member> {
        let PeakFit {
            energy,
            data,
            model,
            residual,
            components,
            lineshapes,
            errors,
            on_bound,
            without_effect,
            rfactor,
            chi_square,
            chi_reduced,
            ndata,
            nvarys,
            gave_up,
        } = self.clone();
        if errors.len() != lineshapes.len() {
            let problem = format!("has errors for {}, of {}", errors.len(), lineshapes.len());
            return Err(ProjectError::at("/lineshapes", problem));
        }
        for (what, places) in [("on_bound", &on_bound), ("without_effect", &without_effect)] {
            for &(l, i) in places {
                let name = numbered("").nth(l).unwrap_or_default();
                let (place, problem) = match lineshapes.get(l) {
                    Some(ls) if i < ls.shape.nparams() => continue,
                    Some(_) => ("/unused", "is not of its shape"),
                    None => ("", "is not there"),
                };
                let place = format!("/lineshapes/{name}{place}");
                let problem = format!("{problem}, and {what} is said of it");
                return Err(ProjectError::at(place, problem));
            }
        }
        let fitted = |(l, ls): (usize, Lineshape)| Named {
            name: ls.name,
            shape: ls.shape,
            values: [0, 1, 2, 3].map(|i| Fitted {
                value: ls.values[i],
                fixed: ls.fixed[i],
                stderr: errors[l][i],
                on_bound: on_bound.contains(&(l, i)),
                without_effect: without_effect.contains(&(l, i)),
            }),
        };
        let fit = Fit {
            lineshapes: lineshapes.into_iter().enumerate().map(fitted).collect(),
            rfactor,
            chi_square,
            chi_reduced,
            ndata,
            nvarys,
            gave_up,
            energy,
            data,
            model,
            residual,
            components,
        };
        fit.store()
    }

    fn read(member: &Member) -> Done<PeakFit> {
        let Fit {
            lineshapes,
            rfactor,
            chi_square,
            chi_reduced,
            ndata,
            nvarys,
            gave_up,
            energy,
            data,
            model,
            residual,
            components,
        } = Fit::read(member)?;
        let those = |said: fn(&Fitted) -> bool| {
            let mut places = Vec::new();
            for (l, ls) in lineshapes.iter().enumerate() {
                places.extend((0..4).filter(|&i| said(&ls.values[i])).map(|i| (l, i)));
            }
            places
        };
        Ok(PeakFit {
            energy,
            data,
            model,
            residual,
            components,
            errors: (lineshapes.iter())
                .map(|ls| ls.values.each_ref().map(|value| value.stderr))
                .collect(),
            on_bound: those(|value| value.on_bound),
            without_effect: those(|value| value.without_effect),
            lineshapes: (lineshapes.into_iter())
                .map(|ls| Lineshape {
                    name: ls.name,
                    shape: ls.shape,
                    values: ls.values.each_ref().map(|value| value.value),
                    fixed: ls.values.each_ref().map(|value| value.fixed),
                })
                .collect(),
            rfactor,
            chi_square,
            chi_reduced,
            ndata,
            nvarys,
            gave_up,
        })
    }
}

impl Record for PeakFit {}

fn a_row_each(place: &str, found: usize, wanted: usize, what: &str) -> Done<()> {
    if found == wanted {
        return Ok(());
    }
    let problem = format!("has {found} rows for {wanted} {what}");
    Err(ProjectError::at(place, problem))
}

fn one_curve_for_each_lineshape(fit: &Fit, group: &mut Group) -> Done<()> {
    let energy = "curves/energy";
    for name in ["data", "model", "residual", "components"] {
        group.check_length(&format!("curves/{name}"), energy)?;
    }
    if fit.ndata != fit.energy.len() {
        let problem = format!("is {}, and {energy} has {}", fit.ndata, fit.energy.len());
        return Err(ProjectError::at("/ndata", problem));
    }
    let shapes = fit.lineshapes.len();
    let curves = fit.components.len();
    a_row_each("/curves/components", curves, shapes, "lineshapes")?;
    group.plot("curves", energy, &["data", "model"]);
    Ok(())
}

// Its curves have no axis of their own: whoever has one with the energies
// draws them against it.
record! {
    struct PcaModel: "NXcollection" { eigenvalues, variances, ind, nsig }
    "curves": "NXcollection" { ydat as "training", mean, components }
    with one_component_for_each_spectrum
}

fn one_component_for_each_spectrum(model: &PcaModel, group: &mut Group) -> Done<()> {
    let spectra = model.ydat.len();
    for (place, found, what) in [
        ("/curves/training", spectra, "spectra"),
        ("/curves/mean", model.mean.len(), "points"),
    ] {
        if found < 2 {
            let problem = format!("has {found} {what}, and a model is of 2 or more");
            return Err(ProjectError::at(place, problem));
        }
    }
    group.check_length("curves/training", "curves/mean")?;
    group.check_length("curves/components", "curves/mean")?;
    for (place, found) in [
        ("/curves/components", model.components.len()),
        ("/eigenvalues", model.eigenvalues.len()),
        ("/variances", model.variances.len()),
        ("/ind", model.ind.len()),
    ] {
        a_row_each(place, found, spectra, "spectra")?;
    }
    if model.nsig >= spectra {
        let problem = format!("is {}, of {spectra} components", model.nsig);
        return Err(ProjectError::at("/nsig", problem));
    }
    Ok(())
}

record! {
    struct PcaFit: "NXcollection" {
        weights,
        chi_square,
        data_scale,
        gave_up,
    }
    "curves": "NXcollection" { ydat as "data", yfit as "fit" }
    with as_long_as_its_data
}

fn as_long_as_its_data(_: &PcaFit, group: &mut Group) -> Done<()> {
    group.check_length("curves/fit", "curves/data")
}
