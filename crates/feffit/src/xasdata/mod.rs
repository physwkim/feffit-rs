//! XAS data session model and (later) beamline file I/O for the `xafsview` GUI.
//!
//! This crate owns the *data* side of the application — independent of any GUI
//! toolkit so it stays lightweight and unit-testable:
//!
//! - [`XasGroup`] — one spectrum end-to-end (raw `mu(E)` → normalize → AUTOBK →
//!   FT), the unit every tab reads and writes.
//! - [`Session`] — the loaded groups, current selection, and working
//!   [`Folders`]; serializable so a whole session can be saved and reloaded.
//!
//! Beamline file reading and `mu(E)` building live in `reader`/`xmu`; the
//! headless [`batch`] drivers (make-xmu, multiple-AUTOBK, average, peak) back the
//! GUI's *Multiple_data* menu and *Plot Data* window without depending on any GUI
//! toolkit, so they stay unit-testable.

mod absorber;
pub mod athena;
pub mod batch;
pub mod clean;
pub mod group;
mod label;
pub mod process;
pub mod reader;
pub mod reduce;
pub mod xdi;
pub mod xmu;

pub use absorber::Absorber;
pub use athena::{
    AthenaArgs, AthenaError, AthenaProject, AthenaRecord, AthenaStatement, Exported, Imported,
    ImportedGroup, PerlValue, Reduced, Stages,
};
pub use batch::{
    ReduceParams, average_curves, build_group, group_name_from_path, make_xmu_batch, peak_in_range,
    reduce_all, reduce_group, resample_matrix,
};
pub use clean::{
    EditError, RangeSide, SmoothForm, auto_deglitch, deglitch_point, deglitch_range, find_glitches,
    smooth_mu, trim,
};
pub use group::{DataType, Folders, Reference, Session, XasGroup};
pub use label::LabelRole;
pub use reader::{ColumnFile, EnergyUnit, ReadError, RoleGuess, is_data_row, read_chi_dat};
pub use reduce::{FtParams, XftrParams, autobk_group, normalize, xftf_group, xftr_group};
pub use xmu::{
    ColumnsRead, EnergyColumn, MONITOR_FLOOR, MonitorPolicy, MuSpec, ReferenceColumns, XmuError,
    build_mu, fluorescence_mu, transmission_mu,
};

// Re-export the engine parameter/window types so downstream crates (the GUI,
// batch tools) can drive reduction through `xasdata` alone.
pub use crate::xafsft::Window;
pub use crate::xasproc::mathutils::{interp_cubic, interp_linear};
pub use crate::xasproc::mback::{Edge, MbackNorm, MbackNormParams, mback_norm};
pub use crate::xasproc::xanes::{arctan_step, centroid, peak, valley, x_at_y};
pub use crate::xasproc::{
    AutobkParams, Lincombo, LincomboParams, PcaFit, PcaModel, PreEdgeParams, ReduceError, Region,
    groups2matrix, lincombo_fit, pca_fit, pca_train,
};
