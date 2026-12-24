//! What a peak fit and a principal component analysis give, in a project, and
//! what the other analyses are set to. Lists that belong together are checked
//! to do so: these come from a file as well as from a run.

use super::ProjectError;
use super::record::{Field, PlaceInList, Record};
use super::tree::Group;
use crate::feffinp::Edge;
use crate::record;
use crate::xasdata::process::align::AlignFit;
use crate::xasdata::process::peakfit::{Lineshape, PeakFit, PeakSpace, Shape};
use crate::xasproc::pca::{PcaFit, PcaModel};

type Done<T> = Result<T, ProjectError>;

record! {
    enum Edge { K = "k", L1 = "l1", L2 = "l2", L3 = "l3" }
}

record! {
    struct AlignFit: "NXparameters" { range: ends as "e" in "eV" [relative_to = "e0"], smooth }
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

/// A lineshape with the values its shape has, each by its name.
struct Named<T> {
    name: String,
    shape: Shape,
    values: Vec<T>,
}

/// The names and units of the values that `shape` has, in the order of
/// [`Lineshape::values`].
fn values_of(shape: Shape) -> Vec<(&'static str, Option<&'static str>)> {
    let energy = Some("eV");
    let sigma = match shape {
        // The degrees of freedom.
        Shape::StudentsT => None,
        _ => energy,
    };
    let fourth = match shape {
        Shape::Voigt => Some(("gamma", energy)),
        Shape::PseudoVoigt => Some(("fraction", None)),
        Shape::Pearson7 => Some(("exponent", None)),
        Shape::Atan
        | Shape::Erf
        | Shape::Logistic
        | Shape::Gaussian
        | Shape::Lorentzian
        | Shape::StudentsT => None,
    };
    let three = [("height", None), ("center", energy), ("sigma", sigma)];
    three.into_iter().chain(fourth).collect()
}

impl<T: Record> Record for Named<T> {
    const CLASS: &'static str = "NXparameters";

    fn put_fields(&self, group: &mut Group) -> Done<()> {
        self.name.put("name", &[], group)?;
        self.shape.put("shape", &[], group)?;
        for ((name, units), value) in values_of(self.shape).into_iter().zip(&self.values) {
            value.put(name, &[], group)?;
            for number in units.iter().flat_map(|_| ["value", "stderr"]) {
                let units = units.unwrap_or_default();
                group.describe(&format!("{name}/{number}"), "units", units);
            }
        }
        Ok(())
    }

    fn take_fields(group: &Group) -> Done<Named<T>> {
        let shape = Shape::take("shape", group)?;
        let values = values_of(shape).into_iter();
        Ok(Named {
            name: Field::take("name", group)?,
            shape,
            values: values
                .map(|(name, _)| T::take(name, group))
                .collect::<Done<_>>()?,
        })
    }
}

/// `values` in their places among four.
fn four<T: Default, V>(values: &[V], of: impl Fn(&V) -> T) -> [T; 4] {
    [0, 1, 2, 3].map(|i| values.get(i).map_or_else(T::default, &of))
}

/// A fourth value that its shape does not have is not stored, and is 0.
impl Record for Lineshape {
    const CLASS: &'static str = Named::<Set>::CLASS;

    fn put_fields(&self, group: &mut Group) -> Done<()> {
        let values = (0..self.shape.nparams()).map(|i| Set {
            value: self.values[i],
            fixed: self.fixed[i],
        });
        let named = Named {
            name: self.name.clone(),
            shape: self.shape,
            values: values.collect(),
        };
        named.put_fields(group)
    }

    fn take_fields(group: &Group) -> Done<Lineshape> {
        let Named::<Set> {
            name,
            shape,
            values,
        } = Named::take_fields(group)?;
        Ok(Lineshape {
            name,
            shape,
            values: four(&values, |of| of.value),
            fixed: four(&values, |of| of.fixed),
        })
    }
}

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
        ndata: number,
        nvarys: number,
        gave_up as "gave_up_after",
    }
    "curves": "NXdata" { energy in "eV", data, model, residual, components }
    with one_curve_for_each_lineshape
}

impl Record for PeakFit {
    const CLASS: &'static str = Fit::CLASS;

    fn put_fields(&self, group: &mut Group) -> Done<()> {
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
                let lineshape = PlaceInList(l).member();
                let problem = match lineshapes.get(l) {
                    Some(ls) if i < ls.shape.nparams() => continue,
                    Some(ls) => format!(
                        "has {} values, and {what} is said of another",
                        ls.shape.nparams()
                    ),
                    None => format!("is not there, and {what} is said of it"),
                };
                return Err(ProjectError::at(
                    format!("/lineshapes/{lineshape}"),
                    problem,
                ));
            }
        }
        let fitted = |(l, ls): (usize, Lineshape)| Named {
            name: ls.name,
            shape: ls.shape,
            values: (0..ls.shape.nparams())
                .map(|i| Fitted {
                    value: ls.values[i],
                    fixed: ls.fixed[i],
                    stderr: errors[l][i],
                    on_bound: on_bound.contains(&(l, i)),
                    without_effect: without_effect.contains(&(l, i)),
                })
                .collect(),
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
        fit.put_fields(group)
    }

    fn take_fields(group: &Group) -> Done<PeakFit> {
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
        } = Fit::take_fields(group)?;
        let those = |said: fn(&Fitted) -> bool| {
            let mut places = Vec::new();
            for (l, ls) in lineshapes.iter().enumerate() {
                let values = ls.values.iter().enumerate();
                places.extend(values.filter(|(_, of)| said(of)).map(|(i, _)| (l, i)));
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
                .map(|ls| four(&ls.values, |of| of.stderr))
                .collect(),
            on_bound: those(|value| value.on_bound),
            without_effect: those(|value| value.without_effect),
            lineshapes: (lineshapes.into_iter())
                .map(|ls| Lineshape {
                    name: ls.name,
                    shape: ls.shape,
                    values: four(&ls.values, |of| of.value),
                    fixed: four(&ls.values, |of| of.fixed),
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
    struct PcaModel: "NXcollection" { eigenvalues, variances, ind, nsig: number }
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
        gave_up as "gave_up_after",
    }
    "curves": "NXcollection" { ydat as "data", yfit as "model" }
    with as_long_as_its_data
}

fn as_long_as_its_data(_: &PcaFit, group: &mut Group) -> Done<()> {
    group.check_length("curves/model", "curves/data")
}
