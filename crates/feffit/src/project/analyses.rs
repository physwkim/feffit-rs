//! What a peak fit and a principal component analysis give, in a project, and
//! what the other analyses are set to. Lists that belong together are checked
//! to do so: these come from a file as well as from a run.

use super::ProjectError;
use super::record::{Stored, if_known, known};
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

record! {
    struct Lineshape: "NXparameters" { name, shape, values, fixed }
}

fn four<T>(values: Vec<T>) -> Done<[T; 4]> {
    let problem = |values: Vec<T>| format!("has {} values, not four", values.len());
    (values.try_into()).map_err(|values| ProjectError::at("", problem(values)))
}

impl Stored for [f64; 4] {
    fn store(&self) -> Done<Member> {
        self.to_vec().store()
    }

    fn read(member: &Member) -> Done<[f64; 4]> {
        four(Vec::read(member)?)
    }
}

/// As four times 0 or 1.
impl Stored for [bool; 4] {
    fn store(&self) -> Done<Member> {
        self.map(i64::from).to_vec().store()
    }

    fn read(member: &Member) -> Done<[bool; 4]> {
        let flags = Vec::<i64>::read(member)?;
        let flags = flags.iter().map(|flag| match flag {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(ProjectError::at("", format!("has {flag}, not 0 or 1"))),
        });
        four(flags.collect::<Done<Vec<bool>>>()?)
    }
}

/// The errors of the values of each lineshape, as the rows of a table.
impl Stored for Vec<[Option<f64>; 4]> {
    fn store(&self) -> Done<Member> {
        let row = |errors: &[Option<f64>; 4]| errors.iter().map(known).collect();
        self.iter()
            .map(row)
            .collect::<Done<Vec<Vec<f64>>>>()?
            .store()
    }

    fn read(member: &Member) -> Done<Vec<[Option<f64>; 4]>> {
        let rows = Vec::<Vec<f64>>::read(member)?;
        rows.into_iter()
            .map(|row| four(row.iter().map(if_known).collect()))
            .collect()
    }
}

record! {
    struct PeakFit: "NXcollection" {
        lineshapes,
        errors as "stderr",
        on_bound,
        without_effect,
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

fn a_row_each(place: &str, found: usize, wanted: usize, what: &str) -> Done<()> {
    if found == wanted {
        return Ok(());
    }
    let problem = format!("has {found} rows for {wanted} {what}");
    Err(ProjectError::at(place, problem))
}

fn one_curve_for_each_lineshape(fit: &PeakFit, group: &mut Group) -> Done<()> {
    let energy = "curves/energy";
    for name in ["data", "model", "residual", "components"] {
        group.check_length(&format!("curves/{name}"), energy)?;
    }
    if fit.ndata != fit.energy.len() {
        let problem = format!("is {}, and {energy} has {}", fit.ndata, fit.energy.len());
        return Err(ProjectError::at("/ndata", problem));
    }
    let shapes = fit.lineshapes.len();
    a_row_each(
        "/curves/components",
        fit.components.len(),
        shapes,
        "lineshapes",
    )?;
    a_row_each("/stderr", fit.errors.len(), shapes, "lineshapes")?;
    for (place, values) in [
        ("/on_bound", &fit.on_bound),
        ("/without_effect", &fit.without_effect),
    ] {
        let is_there = |&(l, i): &(usize, usize)| {
            (fit.lineshapes.get(l)).is_some_and(|ls| i < ls.shape.nparams())
        };
        if let Some((l, i)) = values.iter().find(|value| !is_there(value)) {
            let problem =
                format!("has value {i} of lineshape {l}, counted from 0, which is not there");
            return Err(ProjectError::at(place, problem));
        }
    }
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
