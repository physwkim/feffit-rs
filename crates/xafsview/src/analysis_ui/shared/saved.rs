use feffit::project::{Group, ProjectError};

use super::Shared;

feffit::record! {
    struct Shared: "NXcollection" { lo as "emin" in "eV", hi as "emax" in "eV", cut_by }
    "curves": "NXdata" { grid as "energy" in "eV", rows as "spectra" }
    with on_one_grid
}

// Of a [`Shared`], their places in the group of what has it.
pub(in crate::analysis_ui) const ENERGY: &str = "shared/curves/energy";
/// Whoever has it labels the rows.
pub(in crate::analysis_ui) const SPECTRA: &str = "shared/curves/spectra";

fn on_one_grid(shared: &Shared, group: &mut Group) -> Result<(), ProjectError> {
    if shared.grid.is_empty() || !shared.grid.is_sorted() {
        let problem = "is not a list of rising energies";
        return Err(ProjectError::at("/curves/energy", problem));
    }
    group.check_length("curves/spectra", "curves/energy")?;
    group.plot("curves", "curves/energy", &["spectra"]);
    Ok(())
}
