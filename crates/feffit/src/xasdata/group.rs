//! The in-memory model shared by the GUI and the headless batch drivers.
//!
//! [`XasGroup`] holds **one spectrum end-to-end** — from the raw `mu(E)` through
//! normalization, AUTOBK background removal, and the Fourier transform — mirror‑
//! ing a larch `Group`. Derived stages are `Option`, populated as the user runs
//! each step; an absent field means "not computed yet". The struct deliberately
//! does *not* embed fit results: keeping FEFFIT output out of here lets `xasdata`
//! stay free of the heavy fitting crates, so the data model is lightweight and
//! unit-testable. The GUI keeps fit state alongside the group, in its own state.
//!
//! [`Session`] is the data half of the application state: the loaded groups, the
//! current selection, and the configured working [`Folders`]. The eframe app
//! wraps a `Session` and adds GUI-only state (the plot, active tab, dialogs).

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::digits::given;
use crate::xasdata::athena::AthenaArgs;
use crate::xasdata::batch::ReduceParams;
use crate::xasdata::process::align::AlignWith;
use crate::xasdata::process::e0::{E0BeforeShift, left_behind, shift_note};
use crate::xasdata::process::merge::MergeSpace;
use crate::xasdata::xmu::ColumnsRead;
use crate::xasproc::mathutils::{etok, finite_span};

/// One XAS spectrum and every reduction stage computed from it.
///
/// Invariant: `energy` and `mu` always have the same length once a group is
/// built. Each derived vector (when `Some`) matches the length of the grid it
/// lives on — `pre_edge`/`post_edge`/`norm`/`flat`/`bkg` on the `energy` grid,
/// `chi` on the `k` grid, and the `chir_*` magnitudes/parts on the `r` grid.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct XasGroup {
    /// Short display name, normally the source file stem.
    pub label: String,
    /// Source file this group was read from, if any.
    pub filename: Option<PathBuf>,
    /// How it was read from the columns of that file; `None` of a group from
    /// anything but a file of columns with μ(E) or its monitors.
    #[serde(default)]
    pub columns_read: Option<ColumnsRead>,
    /// The tool that made it and the labels its sources had then, as `merge of
    /// a, b`; `None` of a group read from a file, and one read from an Athena
    /// project keeps what its record says of that in `athena`.
    #[serde(default)]
    pub made_from: Option<String>,

    // --- raw spectrum -------------------------------------------------------
    /// Photon energy, eV.
    pub energy: Vec<f64>,
    /// What was added to the source's energies to give `energy`, eV: an
    /// Athena record's energy shift. An Athena export takes it off again.
    #[serde(default)]
    pub energy_shift: f64,
    /// The uncertainty of `energy_shift` from the alignment that set it, as
    /// Athena keeps `bkg_delta_eshift`; `None` once a shift by hand or a
    /// calibration moves the group, where Athena keeps it over a calibration.
    #[serde(default)]
    pub energy_shift_error: Option<f64>,
    /// Absorption coefficient `mu(E)` (the working spectrum).
    pub mu: Vec<f64>,

    // --- source columns kept for re-deriving `mu` ---------------------------
    /// Incident-beam monitor `I0`, if `mu` was built from raw columns.
    pub i0: Option<Vec<f64>>,
    /// Transmitted-beam monitor `It` (transmission channel).
    pub it: Option<Vec<f64>>,
    /// Fluorescence monitor `If` (fluorescence channel).
    pub iflu: Option<Vec<f64>>,
    /// Reference-foil transmitted monitor `Iref`, for energy alignment.
    pub iref: Option<Vec<f64>>,
    /// An Athena record's `@signal`: the detector channel its μ(E) was made
    /// from.
    #[serde(default)]
    pub signal: Option<Vec<f64>>,
    /// An Athena record's `@stddev`: the spread of the scans merged into this
    /// spectrum, point for point with its μ(E), or with its χ(k) for a group
    /// that holds only χ(k).
    #[serde(default)]
    pub stddev: Option<Vec<f64>>,
    /// The reference foil measured with this spectrum.
    #[serde(default)]
    pub reference: Option<Reference>,
    /// What its μ(E) is, as Athena's data type says what it computes.
    #[serde(default)]
    pub data_type: DataType,
    /// Its μ(E) is normalized already (Athena's `is_nor`): its normalization
    /// is μ(E) itself, with an edge step of 1.
    #[serde(default)]
    pub normalized: bool,

    // --- normalization (pre_edge) ------------------------------------------
    /// Edge energy `E0`, eV.
    pub e0: Option<f64>,
    /// Edge step (jump) used to normalize.
    pub edge_step: Option<f64>,
    /// Pre-edge line evaluated on `energy`.
    pub pre_edge: Option<Vec<f64>>,
    /// Post-edge normalization polynomial evaluated on `energy`.
    pub post_edge: Option<Vec<f64>>,
    /// Edge-step–normalized `mu`.
    pub norm: Option<Vec<f64>>,
    /// Flattened normalized `mu` (post-edge curvature removed above `E0`).
    pub flat: Option<Vec<f64>>,
    /// First derivative `d(mu)/dE` on the `energy` grid (for derivative plots).
    pub dmude: Option<Vec<f64>>,

    // --- background removal (autobk) ---------------------------------------
    /// Smooth post-edge background `mu0(E)` on the `energy` grid.
    pub bkg: Option<Vec<f64>>,
    /// After how many evaluations the search for `bkg` gave up at its limit;
    /// `None` when it settled.
    #[serde(default)]
    pub bkg_gave_up: Option<i32>,
    /// 1σ uncertainty in `bkg` on the `energy` grid (for an uncertainty band).
    pub delta_bkg: Option<Vec<f64>>,
    /// Photoelectron wavenumber grid, Å⁻¹.
    pub k: Option<Vec<f64>>,
    /// EXAFS `chi(k)` on the `k` grid (not k-weighted).
    pub chi: Option<Vec<f64>>,
    /// 1σ uncertainty in `chi(k)` on the `k` grid (larch `delta_chi` units).
    pub delta_chi: Option<Vec<f64>>,

    // --- Fourier transform (xftf) ------------------------------------------
    /// Radial grid `R`, Å.
    pub r: Option<Vec<f64>>,
    /// `|chi(R)|`.
    pub chir_mag: Option<Vec<f64>>,
    /// `Re chi(R)`.
    pub chir_re: Option<Vec<f64>>,
    /// `Im chi(R)`.
    pub chir_im: Option<Vec<f64>>,

    // --- reverse Fourier transform (xftr) ----------------------------------
    /// Back-transform wavenumber grid `q`, Å⁻¹ (the Fourier-filtered EXAFS, from
    /// an R-windowed reverse FT of `chi(R)`).
    pub q: Option<Vec<f64>>,
    /// `|chi(q)|`.
    pub chiq_mag: Option<Vec<f64>>,
    /// `Re chi(q)`.
    pub chiq_re: Option<Vec<f64>>,
    /// `Im chi(q)`.
    pub chiq_im: Option<Vec<f64>>,

    // --- provenance (for the output-file headers) --------------------------
    /// Raw comment/header lines of the source file this group, or the one it
    /// was made from, was read from, kept verbatim so the `.chi`/`.dat`/`.fit`
    /// writers can echo the original beamline header into their provenance
    /// block; of an Athena record, its titles. Empty when the group was not
    /// built from a file with a header (e.g. `from_chi`).
    #[serde(default)]
    pub source_header: Vec<String>,
    /// Pre-edge fit range `[pre1, pre2]` (eV, relative to `e0`) used by the last
    /// normalize, recorded for the output provenance header. `None` until
    /// normalize has run.
    #[serde(default)]
    pub pre1: Option<f64>,
    #[serde(default)]
    pub pre2: Option<f64>,
    /// Normalization fit range `[norm1, norm2]` (eV, relative to `e0`) and
    /// post-edge polynomial order `nnorm` used by the last normalize — the
    /// values the auto rules resolved when the caller gave none, so a UI can
    /// show what "auto" actually did. `None` until normalize has run.
    #[serde(default)]
    pub norm1: Option<f64>,
    #[serde(default)]
    pub norm2: Option<f64>,
    #[serde(default)]
    pub nnorm: Option<usize>,
    /// `rbkg` (Å) used by the last AUTOBK, recorded for the output provenance
    /// header. `None` until AUTOBK has run.
    #[serde(default)]
    pub rbkg: Option<f64>,
    /// The parameters every derived stage it shows was computed with, set by
    /// one [`reduce_group`](crate::xasdata::reduce_group) run of them all and
    /// dropped when a stage is computed alone. With no stage shown (its
    /// spectrum edited, a run failed), or the normalization alone of a run that
    /// failed after it, it keeps the ones it last had for the others, which the
    /// group tools and an Athena export take as its own settings.
    #[serde(default)]
    pub reduced_with: Option<ReduceParams>,
    /// The Athena record this group was read from, so an Athena export keeps
    /// its key and the settings XAFSView does not set.
    #[serde(default)]
    pub athena: Option<AthenaArgs>,
    /// Athena's importance, the group's weight in a merge; `None` is
    /// Athena's default, 1.
    #[serde(default)]
    pub importance: Option<f64>,
    /// The absorber and edge an Athena record gives it or the group it was
    /// made from (`bkg_z`, `fft_edge`), as written there.
    #[serde(default)]
    pub absorber: Option<(String, String)>,
    /// The spectrum it is a merge of, whose spread `stddev` holds: Athena's
    /// `is_merge`, under which Athena plots that spread.
    #[serde(default)]
    pub merged: Option<MergeSpace>,
    /// The E0s from before an energy shift that its sources and their foils had
    /// when a tool made it of them, for [`e0_note`](Self::e0_note) to tell: its
    /// own energies are the shifted ones, which do not.
    #[serde(default)]
    pub e0_before_shift: Vec<E0BeforeShift>,
    /// What was done to its μ(E) since it was read or made, in order; ahead of
    /// that, for one that a tool made, what was done to its sources before.
    /// Nothing for a μ(E) as it was read.
    #[serde(default)]
    pub edits: Vec<String>,
    /// The number that its import puts in the names of its files, where the
    /// user has files numbered.
    #[serde(default)]
    pub file_number: Option<usize>,
}

/// Athena's data types of μ(E).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DataType {
    /// μ(E): normalized, then its background removed.
    #[default]
    Mu,
    /// XANES: normalized only.
    Xanes,
}

/// A reference foil's μ(E), point for point with its group's energies, so an
/// energy shift of the group moves it too: Athena ties a record and its
/// reference record to one shift. NaN where the foil was not measured.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reference {
    pub mu: Vec<f64>,
    /// Its E0 setting, as Athena keeps one for a foil: what its record says,
    /// then the `to` of a calibration by it. A shift of its group leaves it
    /// where it is; `None` finds it from `mu`.
    #[serde(default)]
    pub e0: Option<f64>,
    /// The Athena record it was read from, written back with it.
    pub athena: Option<AthenaArgs>,
}

impl XasGroup {
    /// A bare group from an `energy`/`mu` pair, labelled `label`.
    pub fn from_mu(label: impl Into<String>, energy: Vec<f64>, mu: Vec<f64>) -> Self {
        Self {
            label: label.into(),
            energy,
            mu,
            ..Default::default()
        }
    }

    /// A group holding only `χ(k)` (e.g. a loaded FEFF `chi.dat`), labelled
    /// `label`. `energy`/`mu` stay empty; the FT and FEFFIT can still run on the
    /// `k`/`chi` arrays.
    pub fn from_chi(label: impl Into<String>, k: Vec<f64>, chi: Vec<f64>) -> Self {
        Self {
            label: label.into(),
            k: Some(k),
            chi: Some(chi),
            ..Default::default()
        }
    }

    /// The settings this group is computed with: what it was reduced with
    /// here, else what the Athena record it was read from says, else
    /// `fallback` less its E0, fixed edge step and background standard,
    /// which are another group's.
    pub fn settings<'a>(&'a self, fallback: &'a ReduceParams) -> Cow<'a, ReduceParams> {
        crate::xasdata::athena::group_settings(self, fallback)
    }

    /// Its E0: the one it was computed at, else, not computed yet, the one
    /// its settings hold.
    pub fn e0_or_setting(&self) -> Option<f64> {
        self.e0
            .or_else(|| crate::xasdata::athena::settings_e0(self))
    }

    /// Its E0 as the group tools take it: [`e0_or_setting`](Self::e0_or_setting),
    /// else the one [`find_e0`](crate::xasproc::find_e0) finds on its μ(E).
    pub fn e0_or_find(&self) -> Result<f64, crate::xasproc::ReduceError> {
        match self.e0_or_setting() {
            Some(e0) => Ok(e0),
            None => crate::xasproc::find_e0(&self.energy, &self.mu),
        }
    }

    /// The k its data reach past its [E0](Self::e0_or_setting), where a
    /// background spline without a `kmax` ends.
    pub fn k_reach(&self) -> Option<f64> {
        let k = k_reach(&self.energy, self.e0_or_setting()?);
        (k > 0.0 && k.is_finite()).then_some(k)
    }

    /// What is wrong with the E0 set for it. One outside its data: a reduction
    /// then takes the one it finds, as larch does. One from before its energy
    /// shift, or that of the group it was made of: that leaves a set E0 where
    /// it is, as Athena's does.
    pub fn e0_note(&self) -> Option<String> {
        self.e0_outside()
            .or_else(|| shift_note(self, AlignWith::Mu))
    }

    /// Whether its [`e0_note`](Self::e0_note) tells what that of `source`, a
    /// group it was made of, does. An E0 outside `source`'s data it never
    /// tells: it was made with the one found instead.
    pub fn tells_e0_of(&self, source: &XasGroup) -> bool {
        let told = left_behind(self, AlignWith::Mu);
        let of_source = left_behind(source, AlignWith::Mu);
        !of_source.is_empty() && of_source.iter().all(|e0| told.contains(e0))
    }

    pub(crate) fn e0_outside(&self) -> Option<String> {
        let (set, used) = (self.reduced_with.as_ref()?.pre.e0?, self.e0?);
        (set != used).then(|| {
            let set = given(set, format!("{set:.2}"));
            format!(
                "E0 {set} eV is outside its energies: computed at {used:.2} eV, \
                 the one found on its μ(E)"
            )
        })
    }

    /// The k its background's χ(k) standard covers, when the background goes
    /// more than a step of its k grid beyond that: AUTOBK then takes the
    /// standard at its end value, as larch and Athena do.
    pub fn standard_note(&self) -> Option<String> {
        let autobk = &self.reduced_with.as_ref()?.autobk;
        let ends = |k: &[f64]| Some((*k.first()?, *k.last()?));
        let (from, to) = ends(autobk.k_std.as_ref()?)?;
        let (start, end) = ends(self.bkg.as_ref().and(self.k.as_ref())?)?;
        let step = autobk.kstep;
        (from - start > step || end - to > step).then(|| {
            format!(
                "the χ(k) standard of the background covers k {from:.2} to {to:.2} Å⁻¹ \
                 of {start:.2} to {end:.2}: outside it, it counts as its end value"
            )
        })
    }

    /// That the search for its background gave up before it settled.
    pub fn background_note(&self) -> Option<String> {
        self.bkg_gave_up.map(|nfev| {
            format!(
                "the search for the background gave up after {nfev} evaluations: \
                 the background and χ(k) are the best it had by then"
            )
        })
    }

    /// That the window of its background lets nothing of χ(k) through, and why:
    /// AUTOBK then has only the clamps on the ends of χ(k) to go by.
    pub fn background_window_note(&self) -> Option<String> {
        let (settings, k) = (self.reduced_with.as_ref()?, self.k.as_ref()?);
        self.bkg.as_ref()?;
        let e = settings.autobk.check_window(k).err()?;
        Some(format!(
            "the background was not fitted to χ(R) below rbkg: its {e}"
        ))
    }

    /// That the window of its Fourier transform left nothing of it, and why.
    pub fn ft_window_note(&self) -> Option<String> {
        let (settings, k) = (self.reduced_with.as_ref()?, self.k.as_ref()?);
        self.chir_mag.as_ref().filter(|mag| all_zero(mag))?;
        let e = settings.ft.check_window(k).err()?;
        Some(format!("χ(R) is 0 at every point: its {e}"))
    }

    /// That the window of its back transform left nothing of it, and why.
    pub fn back_ft_window_note(&self) -> Option<String> {
        let (settings, r) = (self.reduced_with.as_ref()?, self.r.as_ref()?);
        self.chiq_mag.as_ref().filter(|mag| all_zero(mag))?;
        let e = settings.xftr.check_window(r).err()?;
        Some(format!("χ(q) is 0 at every point: its {e}"))
    }

    /// Everything to tell of how it was reduced: its [`e0_note`](Self::e0_note),
    /// [`standard_note`](Self::standard_note),
    /// [`background_note`](Self::background_note),
    /// [`background_window_note`](Self::background_window_note),
    /// [`ft_window_note`](Self::ft_window_note) and
    /// [`back_ft_window_note`](Self::back_ft_window_note).
    pub fn notes(&self) -> Vec<String> {
        let transforms = [self.ft_window_note(), self.back_ft_window_note()];
        let mut notes = self.chi_notes();
        notes.extend(transforms.into_iter().flatten());
        notes
    }

    /// Those of its [`notes`](Self::notes) that are of its χ(k).
    pub(crate) fn chi_notes(&self) -> Vec<String> {
        [
            self.e0_note(),
            self.standard_note(),
            self.background_note(),
            self.background_window_note(),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Number of points in the raw spectrum.
    pub fn len(&self) -> usize {
        self.energy.len()
    }

    /// Drop every derived reduction stage, leaving the raw spectrum
    /// (`energy`/`mu` and the source columns) and the group's settings
    /// ([`reduced_with`](Self::reduced_with)). Called after any edit that
    /// changes the raw spectrum — deglitch, trim, smooth — so stale
    /// normalize/AUTOBK/FT results are never shown against the new data; the
    /// user re-runs reduction to repopulate them.
    pub fn clear_derived(&mut self) {
        self.edit_columns(None, |_| true);
    }

    /// What an edit of the raw spectrum does to each field: a column kept
    /// point for point with `mu` goes through `column`, which says whether it
    /// is kept, and every derived stage is dropped. `energy` and `mu` are the
    /// caller's to edit; one that has says what it has `done` to them.
    pub(crate) fn edit_columns(
        &mut self,
        done: Option<String>,
        mut column: impl FnMut(&mut Vec<f64>) -> bool,
    ) {
        let XasGroup {
            energy: _,
            mu: _,
            edits,
            // Whose spectrum it is, and its settings.
            label: _,
            filename: _,
            columns_read: _,
            made_from: _,
            energy_shift: _,
            energy_shift_error: _,
            data_type: _,
            normalized: _,
            source_header: _,
            reduced_with: _,
            athena: _,
            importance: _,
            absorber: _,
            merged: _,
            e0_before_shift: _,
            file_number: _,
            // The columns.
            i0,
            it,
            iflu,
            iref,
            signal,
            stddev,
            reference,
            // The derived stages.
            e0,
            edge_step,
            pre1,
            pre2,
            norm1,
            norm2,
            nnorm,
            rbkg,
            pre_edge,
            post_edge,
            norm,
            flat,
            dmude,
            bkg,
            bkg_gave_up,
            delta_bkg,
            k,
            chi,
            delta_chi,
            r,
            chir_mag,
            chir_re,
            chir_im,
            q,
            chiq_mag,
            chiq_re,
            chiq_im,
        } = self;
        edits.extend(done);
        for c in [i0, it, iflu, iref, signal, stddev] {
            c.take_if(|y| !column(y));
        }
        reference.take_if(|foil| !column(&mut foil.mu));
        *nnorm = None;
        *bkg_gave_up = None;
        for v in [e0, edge_step, pre1, pre2, norm1, norm2, rbkg] {
            *v = None;
        }
        for v in [
            pre_edge, post_edge, norm, flat, dmude, bkg, delta_bkg, k, chi, delta_chi, r, chir_mag,
            chir_re, chir_im, q, chiq_mag, chiq_re, chiq_im,
        ] {
            *v = None;
        }
    }

    /// Its weight in a merge by importance.
    pub fn importance(&self) -> f64 {
        self.importance.unwrap_or(1.0)
    }

    /// True when no spectrum has been loaded.
    pub fn is_empty(&self) -> bool {
        self.energy.is_empty()
    }
}

/// Working directories the user configures on the Folders tab.
///
/// Mirrors the original XAFSView project layout: a chosen "Sub base" project
/// root holds the five working folders (`Data`, `Autobk`, `Feffit`, `Atoms`,
/// `Results`). Selecting the sub base creates all five at once and points each
/// field below at `<sub_base>/<Name>`, so file dialogs read from and outputs are
/// written to the right place; each can still be overridden individually.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Folders {
    /// Project root; selecting it creates and fills the five folders below with
    /// `<sub_base>/{Data,Autobk,Feffit,Atoms,Results}`.
    pub sub_base: Option<PathBuf>,
    /// `Data` — raw/reduced data files are read from here.
    pub data_dir: Option<PathBuf>,
    /// `Autobk` — AUTOBK χ(k)/χ(R) outputs are written here. Sessions saved by
    /// 0.1.2 call it `work_dir`.
    #[serde(alias = "work_dir")]
    pub autobk_dir: Option<PathBuf>,
    /// `Feffit` — FEFFIT data/model (`.dat`/`.fit`) outputs are written here.
    pub feffit_dir: Option<PathBuf>,
    /// `Atoms` — `feff.inp` and the `feffNNNN.dat` path files live here.
    /// Sessions saved by 0.1.2 call it `feff_dir`.
    #[serde(alias = "feff_dir")]
    pub atoms_dir: Option<PathBuf>,
    /// `Results` — saved items and exports are written here.
    pub results_dir: Option<PathBuf>,
}

/// The data half of the application state: loaded groups, current selection, and
/// configured folders. Serializable so a whole session can be saved/loaded.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Session {
    /// All loaded spectra, in load order.
    pub groups: Vec<XasGroup>,
    /// Index of the active group in `groups`, if any.
    pub current: Option<usize>,
    /// Indices of the groups checked for a "Run" (Autobk reduce / Feffit fit).
    /// Shared by both stages — the single "selected file list" — so checking a
    /// group once scopes every tab's Run to it. Kept a subset of `0..groups.len()`
    /// by construction: [`add_group`](Self::add_group) checks each new group,
    /// [`remove_group`](Self::remove_group) drops/shifts indices in lockstep with
    /// `groups`. Empty means "no explicit selection" — [`run_targets`] then falls
    /// back to the current group.
    ///
    /// [`run_targets`]: Self::run_targets
    #[serde(default)]
    pub selected: HashSet<usize>,
    /// Configured working directories.
    pub folders: Folders,
}

/// [`XasGroup::k_reach`] of the energies `energy` past `e0`; NaN for none.
pub(crate) fn k_reach(energy: &[f64], e0: f64) -> f64 {
    finite_span(energy.iter().copied()).map_or(f64::NAN, |(_, last)| etok(last - e0))
}

fn all_zero(curve: &[f64]) -> bool {
    curve.iter().all(|v| *v == 0.0)
}

impl Session {
    /// An empty session.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a group and make it the current selection; returns its index.
    /// The new group is also checked for Run (see [`selected`](Self::selected)),
    /// so a freshly loaded set defaults to "Run all of them".
    pub fn add_group(&mut self, group: XasGroup) -> usize {
        self.groups.push(group);
        let idx = self.groups.len() - 1;
        self.current = Some(idx);
        self.selected.insert(idx);
        idx
    }

    /// Remove the group at `idx` (no-op, returning `None`, when out of range),
    /// keeping `current` valid by construction:
    /// - a selection *after* the removed slot shifts down by one,
    /// - a selection *before* it is unchanged,
    /// - removing the selected group falls to the group that slid into its slot
    ///   (or the new last group when it was last),
    /// - emptying the session clears the selection.
    pub fn remove_group(&mut self, idx: usize) -> Option<XasGroup> {
        if idx >= self.groups.len() {
            return None;
        }
        let removed = self.groups.remove(idx);
        self.current = match self.current {
            None => None,
            Some(_) if self.groups.is_empty() => None,
            Some(c) if c > idx => Some(c - 1),
            Some(c) if c < idx => Some(c),
            // c == idx: the selected group was removed; keep the slot, clamped to
            // the new last index (so a removed *last* group selects its predecessor).
            Some(c) => Some(c.min(self.groups.len() - 1)),
        };
        // Keep `selected` aligned with the shifted indices: drop the removed slot
        // and slide every checked index above it down by one, so membership tracks
        // the same groups it did before the removal.
        self.selected = self
            .selected
            .iter()
            .filter_map(|&s| match s {
                s if s < idx => Some(s),
                s if s > idx => Some(s - 1),
                _ => None, // s == idx: the removed group
            })
            .collect();
        Some(removed)
    }

    /// Swap the group at `idx` with its neighbour (`up` = towards index 0),
    /// carrying `current` and the Run check along with each group, so the
    /// series order — the in-situ map's row order, the order batches run in —
    /// can be rearranged after loading (the BL10C file list's Up / Down).
    /// Returns `false`, changing nothing, when `idx` is out of range or
    /// already at that end.
    pub fn move_group(&mut self, idx: usize, up: bool) -> bool {
        let n = self.groups.len();
        let dst = if up {
            idx.checked_sub(1)
        } else {
            idx.checked_add(1)
        };
        let Some(dst) = dst.filter(|&d| idx < n && d < n) else {
            return false;
        };
        self.groups.swap(idx, dst);
        self.current = self.current.map(|c| match c {
            c if c == idx => dst,
            c if c == dst => idx,
            c => c,
        });
        let (at_idx, at_dst) = (self.is_selected(idx), self.is_selected(dst));
        self.set_selected(idx, at_dst);
        self.set_selected(dst, at_idx);
        true
    }

    /// Whether the group at `idx` is checked for Run.
    pub fn is_selected(&self, idx: usize) -> bool {
        self.selected.contains(&idx)
    }

    /// Check (`on = true`) or uncheck the group at `idx` for Run. Out-of-range
    /// indices are ignored so the set stays a subset of `0..groups.len()`.
    pub fn set_selected(&mut self, idx: usize, on: bool) {
        if idx >= self.groups.len() {
            return;
        }
        if on {
            self.selected.insert(idx);
        } else {
            self.selected.remove(&idx);
        }
    }

    /// Check every loaded group for Run.
    pub fn select_all(&mut self) {
        self.selected = (0..self.groups.len()).collect();
    }

    /// Uncheck every group (Run then falls back to the current group).
    pub fn clear_selected(&mut self) {
        self.selected.clear();
    }

    /// The groups a "Run" acts on, in ascending index order: the checked set, or
    /// — when nothing is checked — the current group alone (empty only when no
    /// group is loaded/current). The single scope both Autobk Run and Feffit Run
    /// resolve their working set through.
    pub fn run_targets(&self) -> Vec<usize> {
        if self.selected.is_empty() {
            return self.current.into_iter().collect();
        }
        self.checked()
    }

    /// The checked groups, in ascending index order.
    pub fn checked(&self) -> Vec<usize> {
        let mut v: Vec<usize> = self.selected.iter().copied().collect();
        v.sort_unstable();
        v
    }

    /// The currently selected group, if any.
    pub fn current_group(&self) -> Option<&XasGroup> {
        self.current.and_then(|i| self.groups.get(i))
    }

    /// Mutable access to the currently selected group, if any.
    pub fn current_group_mut(&mut self) -> Option<&mut XasGroup> {
        match self.current {
            Some(i) => self.groups.get_mut(i),
            None => None,
        }
    }

    /// Serialize the whole session to a pretty JSON string.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Restore a session from a JSON string written by [`Session::to_json`].
    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xafsft::Window;

    #[test]
    fn every_note_is_told_until_its_stage_is_dropped() {
        let mut g = XasGroup::from_mu("a", vec![1.0, 2.0], vec![0.1, 0.2]);
        let mut settings = ReduceParams::default();
        settings.pre.e0 = Some(5.0);
        settings.autobk.k_std = Some(vec![0.0, 1.0]);
        (settings.autobk.win, settings.autobk.dk) = (Window::Kaiser, 0.0);
        (settings.ft.window, settings.ft.dk) = (Window::Kaiser, 0.0);
        (settings.xftr.window, settings.xftr.dr) = (Window::Kaiser, 0.0);
        g.reduced_with = Some(settings);
        assert!(g.notes().is_empty());
        g.e0 = Some(1.0);
        (g.k, g.bkg) = (Some(vec![0.0, 2.0]), Some(vec![0.1, 0.2]));
        g.bkg_gave_up = Some(26_003);
        (g.r, g.chir_mag) = (Some(vec![0.0, 0.1]), Some(vec![0.0; 2]));
        g.chiq_mag = Some(vec![0.0; 2]);
        let notes = g.notes();
        assert_eq!(notes.len(), 6, "{notes:?}");
        assert!(notes[0].starts_with("E0 5.00 eV is outside its energies"));
        assert!(notes[1].starts_with("the χ(k) standard of the background covers"));
        assert_eq!(
            notes[2],
            "the search for the background gave up after 26003 evaluations: \
             the background and χ(k) are the best it had by then"
        );
        assert!(notes[3].starts_with("the background was not fitted to χ(R) below rbkg"));
        assert!(notes[4].starts_with("χ(R) is 0 at every point: its dk must be"));
        assert!(notes[5].starts_with("χ(q) is 0 at every point: its rmax must be"));
        g.clear_derived();
        assert!(g.notes().is_empty());
    }

    #[test]
    fn clear_derived_keeps_the_raw_spectrum_and_its_settings() {
        let mut g = XasGroup::from_mu("a", vec![1.0, 2.0], vec![0.1, 0.2]);
        let mut settings = ReduceParams {
            pre: Default::default(),
            autobk: Default::default(),
            ft: Default::default(),
            xftr: Default::default(),
        };
        settings.pre.e0 = Some(1.5);
        g.reduced_with = Some(settings.clone());
        g.source_header = vec!["# beamline".to_owned()];
        g.k = Some(vec![0.0]);
        g.q = Some(vec![0.0]);
        g.chiq_re = Some(vec![0.0]);
        let foil = Reference {
            mu: vec![0.3, 0.4],
            e0: None,
            athena: None,
        };
        g.reference = Some(foil.clone());
        (g.energy_shift, g.energy_shift_error) = (1.5, Some(0.01));
        g.importance = Some(2.0);
        g.merged = Some(MergeSpace::Norm);
        let absorber = Some(("La".to_owned(), "l3".to_owned()));
        g.absorber = absorber.clone();
        g.clear_derived();
        assert!(g.k.is_none() && g.q.is_none() && g.chiq_re.is_none());
        assert_eq!((g.label.as_str(), g.mu.len()), ("a", 2));
        assert_eq!(g.source_header, ["# beamline"]);
        assert_eq!(g.reference, Some(foil));
        assert_eq!((g.energy_shift, g.energy_shift_error), (1.5, Some(0.01)));
        assert_eq!(g.reduced_with, Some(settings));
        assert_eq!(
            (g.importance, g.merged),
            (Some(2.0), Some(MergeSpace::Norm))
        );
        assert_eq!(g.absorber, absorber);
    }

    #[test]
    fn add_group_sets_current() {
        let mut s = Session::new();
        assert!(s.current_group().is_none());
        let i = s.add_group(XasGroup::from_mu("a", vec![1.0, 2.0], vec![0.1, 0.2]));
        assert_eq!(i, 0);
        assert_eq!(s.current, Some(0));
        assert_eq!(s.current_group().unwrap().label, "a");
        let j = s.add_group(XasGroup::from_mu("b", vec![3.0], vec![0.3]));
        assert_eq!(j, 1);
        assert_eq!(s.current_group().unwrap().label, "b");
    }

    #[test]
    fn remove_group_keeps_current_valid_at_every_boundary() {
        let mk = |n: &str| XasGroup::from_mu(n, vec![1.0], vec![0.1]);
        let setup = || {
            let mut s = Session::new();
            s.add_group(mk("a")); // 0
            s.add_group(mk("b")); // 1
            s.add_group(mk("c")); // 2
            s
        };

        // Out of range: no-op, returns None.
        let mut s = setup();
        assert!(s.remove_group(9).is_none());
        assert_eq!(s.groups.len(), 3);

        // Remove BEFORE current (current=2): selection shifts down to 1.
        let mut s = setup();
        s.current = Some(2);
        assert_eq!(s.remove_group(0).unwrap().label, "a");
        assert_eq!(s.current, Some(1));
        assert_eq!(s.current_group().unwrap().label, "c");

        // Remove AFTER current (current=0): selection unchanged.
        let mut s = setup();
        s.current = Some(0);
        s.remove_group(2);
        assert_eq!(s.current, Some(0));
        assert_eq!(s.current_group().unwrap().label, "a");

        // Remove the SELECTED middle group: slot falls to the group that slid in.
        let mut s = setup();
        s.current = Some(1);
        s.remove_group(1);
        assert_eq!(s.current, Some(1));
        assert_eq!(s.current_group().unwrap().label, "c");

        // Remove the SELECTED LAST group: slot clamps to the new last.
        let mut s = setup();
        s.current = Some(2);
        s.remove_group(2);
        assert_eq!(s.current, Some(1));
        assert_eq!(s.current_group().unwrap().label, "b");

        // Remove the only remaining group: selection clears.
        let mut s = Session::new();
        s.add_group(mk("solo"));
        s.remove_group(0);
        assert!(s.groups.is_empty());
        assert_eq!(s.current, None);
    }

    #[test]
    fn move_group_carries_current_and_checks_and_stops_at_the_ends() {
        let mk = |n: &str| XasGroup::from_mu(n, vec![1.0], vec![0.1]);
        let mut s = Session::new();
        s.add_group(mk("a")); // 0
        s.add_group(mk("b")); // 1
        s.add_group(mk("c")); // 2
        s.selected = HashSet::from([1]);
        s.current = Some(1);

        // Up: b goes first, taking its check and the current mark along.
        assert!(s.move_group(1, true));
        let labels =
            |s: &Session| -> Vec<String> { s.groups.iter().map(|g| g.label.clone()).collect() };
        assert_eq!(labels(&s), ["b", "a", "c"]);
        assert_eq!(s.current, Some(0));
        assert_eq!(s.run_targets(), vec![0]);

        // At the top already: nothing moves.
        assert!(!s.move_group(0, true));
        assert_eq!(labels(&s), ["b", "a", "c"]);

        // Down twice from the top: b ends last; the current group that was NOT
        // moved keeps pointing at the same group.
        s.current = Some(2); // c
        assert!(s.move_group(0, false));
        assert!(s.move_group(1, false));
        assert_eq!(labels(&s), ["a", "c", "b"]);
        assert_eq!(s.current_group().unwrap().label, "c");
        assert_eq!(s.run_targets(), vec![2]);

        // At the bottom already, and out of range: nothing moves.
        assert!(!s.move_group(2, false));
        assert!(!s.move_group(7, true));
        assert_eq!(labels(&s), ["a", "c", "b"]);
    }

    #[test]
    fn add_group_checks_new_group_for_run() {
        let mut s = Session::new();
        s.add_group(XasGroup::from_mu("a", vec![1.0], vec![0.1])); // 0
        s.add_group(XasGroup::from_mu("b", vec![1.0], vec![0.1])); // 1
        // Every freshly loaded group is checked by default.
        assert!(s.is_selected(0));
        assert!(s.is_selected(1));
        assert_eq!(s.run_targets(), vec![0, 1]);
    }

    #[test]
    fn remove_group_shifts_selected_at_every_boundary() {
        let mk = |n: &str| XasGroup::from_mu(n, vec![1.0], vec![0.1]);
        let setup = || {
            let mut s = Session::new();
            s.add_group(mk("a")); // 0
            s.add_group(mk("b")); // 1
            s.add_group(mk("c")); // 2
            s.add_group(mk("d")); // 3
            s
        };

        // Check {1, 3}; remove index 0 (below both): they slide down to {0, 2}.
        let mut s = setup();
        s.selected = HashSet::from([1, 3]);
        s.remove_group(0);
        assert_eq!(s.run_targets(), vec![0, 2]); // b, d — still b and d

        // Check {0, 2}; remove index 2 (a checked member): drops out, above unchanged.
        let mut s = setup();
        s.selected = HashSet::from([0, 2]);
        s.remove_group(2);
        assert_eq!(s.run_targets(), vec![0]); // only a remains checked

        // Check {2, 3}; remove index 1 (between): both slide down to {1, 2}.
        let mut s = setup();
        s.selected = HashSet::from([2, 3]);
        s.remove_group(1);
        assert_eq!(s.run_targets(), vec![1, 2]); // c, d — still c and d
    }

    #[test]
    fn run_targets_falls_back_to_current_when_none_checked() {
        let mut s = Session::new();
        // No groups: empty.
        assert!(s.run_targets().is_empty());

        s.add_group(XasGroup::from_mu("a", vec![1.0], vec![0.1])); // 0
        s.add_group(XasGroup::from_mu("b", vec![1.0], vec![0.1])); // 1
        s.current = Some(1);

        // With a selection, that is the run set (current is irrelevant).
        assert_eq!(s.run_targets(), vec![0, 1]);

        // Uncheck everything: falls back to the current group alone.
        s.clear_selected();
        assert_eq!(s.run_targets(), vec![1]);

        // select_all re-checks the whole list.
        s.select_all();
        assert_eq!(s.run_targets(), vec![0, 1]);
    }

    #[test]
    fn group_len_and_empty() {
        let g = XasGroup::from_mu("x", vec![1.0, 2.0, 3.0], vec![0.1, 0.2, 0.3]);
        assert_eq!(g.len(), 3);
        assert!(!g.is_empty());
        assert!(XasGroup::default().is_empty());
    }

    #[test]
    fn session_json_roundtrip() {
        let mut s = Session::new();
        let mut g = XasGroup::from_mu("cu", vec![8900.0, 8901.0], vec![0.5, 1.5]);
        g.e0 = Some(8979.0);
        g.edge_step = Some(1.0);
        s.add_group(g);
        s.folders.data_dir = Some(PathBuf::from("/tmp/data"));

        let json = s.to_json().expect("serialize");
        let back = Session::from_json(&json).expect("deserialize");
        assert_eq!(back.groups.len(), 1);
        assert_eq!(back.current, Some(0));
        assert_eq!(back.groups[0].label, "cu");
        assert_eq!(back.groups[0].e0, Some(8979.0));
        assert_eq!(back.folders.data_dir, Some(PathBuf::from("/tmp/data")));
    }

    #[test]
    fn a_session_saved_by_0_1_2_keeps_its_folders() {
        let json = r#"{"groups":[],"current":null,"folders":{
            "data_dir":"/proj/data","work_dir":"/proj/out","feff_dir":"/proj/feff"}}"#;
        let s = Session::from_json(json).expect("a 0.1.2 session loads");
        assert_eq!(s.folders.data_dir, Some(PathBuf::from("/proj/data")));
        assert_eq!(s.folders.autobk_dir, Some(PathBuf::from("/proj/out")));
        assert_eq!(s.folders.atoms_dir, Some(PathBuf::from("/proj/feff")));
    }
}
