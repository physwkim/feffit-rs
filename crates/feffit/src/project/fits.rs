//! FEFF files and what a fit gives in a project. The setup of a fit is the
//! program's own, a [`record!`](crate::record) there.

use super::ProjectError;
use super::record::{Stored, if_known, known};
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

/// How the search of a fit ended, MINPACK's code as a word.
struct Ended(i32);

const ENDS: [&str; 9] = [
    "improper_input",
    "ftol",
    "xtol",
    "ftol_and_xtol",
    "gtol",
    "max_evaluations",
    "ftol_too_small",
    "xtol_too_small",
    "gtol_too_small",
];

impl Stored for Ended {
    fn store(&self) -> Done<Member> {
        let end = usize::try_from(self.0).ok().and_then(|code| ENDS.get(code));
        let unknown = || ProjectError::at("", format!("is {}, no code of MINPACK's", self.0));
        end.ok_or_else(unknown)?.to_string().store()
    }

    fn read(member: &Member) -> Done<Ended> {
        let end = String::read(member)?;
        match ENDS.iter().position(|word| *word == end) {
            Some(code) => Ok(Ended(code as i32)),
            None => Err(ProjectError::not_of(&end, &ENDS)),
        }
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
        nvarys: number,
        nfree: number,
        ndata: number,
        n_idp,
        nfev,
        info: Ended as "ended_by",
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
        "too_few_points" = Points { n_idp, nvarys: number },
        "no_misfit" = NoMisfit,
        "search_gave_up" = Search { nfev },
        "no_effect" = Flat(variables),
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

record! {
    struct Best: "NXcollection" in columns { name, value, stderr }
}

// The place of a path in the list, not the number a program gives it.
record! {
    struct PathParam: "NXcollection" in columns {
        name,
        value,
        stderr,
        dataset: place,
        path: place as "place_in_paths",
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
            group.check_length(&format!("{section}/{name}"), axis)?;
        }
        group.plot(section, axis, &drawn);
    }
    Ok(())
}
