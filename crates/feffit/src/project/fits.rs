//! FEFF files and what a fit gives in a project. The setup of a fit is the
//! program's own, a [`record!`](crate::record) there.

use super::ProjectError;
use super::plot::{as_long_as, draw};
use super::record::{Field, Stored};
use super::tree::{Data, Grid, Group, Member, Value};
use crate::feffdat::{FeffPath, PathParams};
use crate::fit::{Best, FeffitResult, NoErrors, PathParam};
use crate::outputs::XafsOutput;
use crate::record;
use crate::transform::FitSpace;

type Done<T> = Result<T, ProjectError>;

record! {
    enum FitSpace { K = "k", R = "r", Q = "q", W = "w" }
}

/// A file as NeXus keeps one.
struct Note {
    name: String,
    kind: String,
    data: Vec<u8>,
}

record! {
    struct Note: "NXnote" { name as "file_name", kind as "type", data }
}

/// The path of a FEFF file, by the name and the bytes of the file. χ(k) is
/// left to [`FeffPath::calc_chi`]. A path with anything else of its own is
/// refused.
impl Stored for FeffPath {
    fn store(&self) -> Done<Member> {
        let file = self.feffdat();
        let (Some(name), Some(bytes)) = (&file.filename, self.file_bytes()) else {
            return Err(ProjectError::at("", "was read from no file"));
        };
        if !self.use_path || self.params != PathParams::defaults(file.degen) {
            let problem = "has parameters that are not those of its file";
            return Err(ProjectError::at("", problem));
        }
        Note {
            name: name.clone(),
            kind: "text/plain".to_owned(),
            data: bytes.to_vec(),
        }
        .store()
    }

    fn read(member: &Member) -> Done<FeffPath> {
        let Note { name, data, .. } = Note::read(member)?;
        FeffPath::from_bytes(name, data).map_err(|e| ProjectError::at("/data", e.to_string()))
    }
}

record! {
    struct FeffitResult: "NXcollection" {
        best,
        derived,
        path_params as "path_parameters",
        covar as "covariance",
        on_bound,
        without_effect,
        nvarys,
        nfree,
        ndata,
        n_idp,
        nfev,
        info,
        chi_square,
        chi2_reduced as "reduced_chi_square",
        rfactor,
        aic,
        bic,
    } with one_covariance_each
}

fn one_covariance_each(result: &FeffitResult, _: &mut Group) -> Done<()> {
    match (&result.covar, result.best.len()) {
        (Ok(rows), count) if rows.len() != count => Err(ProjectError::at(
            "/covariance",
            format!("has {} rows for {count} values", rows.len()),
        )),
        _ => Ok(()),
    }
}

record! {
    enum NoErrors: "NXcollection" {
        "too few points" = Points { n_idp, nvarys },
        "no misfit" = NoMisfit,
        "search gave up" = Search { nfev },
        "no effect" = Flat(variables),
    }
}

/// The table of the covariance, or the group of the reason why there is none.
impl Stored for Result<Vec<Vec<Option<f64>>>, NoErrors> {
    fn store(&self) -> Done<Member> {
        let rows = match self {
            Ok(rows) => rows,
            Err(why) => return why.store(),
        };
        if rows.iter().any(|row| row.len() != rows.len()) {
            return Err(not_square());
        }
        let values = rows.iter().flatten().map(known).collect::<Done<_>>()?;
        let table = Grid::new(rows.len(), rows.len(), values).ok_or_else(not_square)?;
        Ok(Value::Grid(table).into())
    }

    fn read(member: &Member) -> Done<Self> {
        match member {
            Member::Data(Data {
                value: Value::Grid(table),
                ..
            }) => {
                let size = table.rows();
                if table.columns() != size {
                    return Err(not_square());
                }
                let row = |i| table.values()[i * size..][..size].iter();
                Ok(Ok((0..size)
                    .map(|i| row(i).map(if_known).collect())
                    .collect()))
            }
            Member::Group(_) => NoErrors::read(member).map(Err),
            _ => Err(member.is_not("a table, or a group that says why there is none")),
        }
    }
}

fn not_square() -> ProjectError {
    ProjectError::at("", "has rows of another length than its columns")
}

/// NaN stands in the file for an uncertainty that is not known.
fn known(error: &Option<f64>) -> Done<f64> {
    match error {
        Some(error) if error.is_nan() => {
            let problem = "has a NaN, which stands for a value that is not known";
            Err(ProjectError::at("", problem))
        }
        error => Ok(error.unwrap_or(f64::NAN)),
    }
}

fn if_known(error: &f64) -> Option<f64> {
    (!error.is_nan()).then_some(*error)
}

/// The column `name` of `group`, of `count` rows.
fn column<T>(name: &str, count: usize, group: &Group) -> Done<Vec<T>>
where
    Vec<T>: Stored,
{
    let column = Vec::<T>::take(name, group)?;
    if column.len() == count {
        return Ok(column);
    }
    let problem = format!("has {} rows, and name {count}", column.len());
    Err(ProjectError::at("", problem).inside(name))
}

/// The columns of a list of values.
impl Stored for Vec<Best> {
    fn store(&self) -> Done<Member> {
        let mut group = Group::of_class("NXcollection");
        let names: Vec<String> = self.iter().map(|best| best.name.clone()).collect();
        names.put("name", None, &mut group)?;
        let values: Vec<f64> = self.iter().map(|best| best.value).collect();
        values.put("value", None, &mut group)?;
        let errors: Done<Vec<f64>> = self.iter().map(|best| known(&best.stderr)).collect();
        let errors = errors.map_err(|e| e.inside("stderr"))?;
        errors.put("stderr", None, &mut group)?;
        Ok(group.into())
    }

    fn read(member: &Member) -> Done<Vec<Best>> {
        let group = member.as_group()?;
        let names = Vec::<String>::take("name", group)?;
        let values: Vec<f64> = column("value", names.len(), group)?;
        let errors: Vec<f64> = column("stderr", names.len(), group)?;
        let rows = names.into_iter().zip(values).zip(errors);
        Ok(rows
            .map(|((name, value), stderr)| Best {
                name,
                value,
                stderr: if_known(&stderr),
            })
            .collect())
    }
}

/// As the values are, with a column for the data set of each and one for the
/// path.
impl Stored for Vec<PathParam> {
    fn store(&self) -> Done<Member> {
        let values = self.iter().map(|param| Best {
            name: param.name.clone(),
            value: param.value,
            stderr: param.stderr,
        });
        let mut member = values.collect::<Vec<Best>>().store()?;
        if let Member::Group(group) = &mut member {
            let datasets: Vec<usize> = self.iter().map(|param| param.dataset).collect();
            datasets.put("dataset", None, group)?;
            let paths: Vec<usize> = self.iter().map(|param| param.path).collect();
            paths.put("path", None, group)?;
        }
        Ok(member)
    }

    fn read(member: &Member) -> Done<Vec<PathParam>> {
        let values = Vec::<Best>::read(member)?;
        let group = member.as_group()?;
        let datasets: Vec<usize> = column("dataset", values.len(), group)?;
        let paths: Vec<usize> = column("path", values.len(), group)?;
        let rows = values.into_iter().zip(datasets).zip(paths);
        Ok(rows
            .map(|((best, dataset), path)| PathParam {
                dataset,
                path,
                name: best.name,
                value: best.value,
                stderr: best.stderr,
            })
            .collect())
    }
}

record! {
    struct XafsOutput: "NXcollection" {}
    "chi_r": "NXdata" {
        r in "angstrom",
        chir_mag as "magnitude",
        chir_re as "real",
        chir_im as "imaginary",
        chir_pha as "phase" in "radian",
    }
    "chi_q": "NXdata" {
        q in "1/angstrom",
        chiq_mag as "magnitude",
        chiq_re as "real",
        chiq_im as "imaginary",
        chiq_pha as "phase" in "radian",
    }
    with transforms
}

fn transforms(_: &XafsOutput, group: &mut Group) -> Done<()> {
    let drawn = ["magnitude", "real", "imaginary"];
    for (section, axis) in [("chi_r", "chi_r/r"), ("chi_q", "chi_q/q")] {
        for name in drawn.into_iter().chain(["phase"]) {
            as_long_as(group, &format!("{section}/{name}"), axis)?;
        }
        draw(group, section, axis, &drawn);
    }
    Ok(())
}
