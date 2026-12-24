//! Phase-9 UI: the **Atoms** tab (crystal cell → `feff.inp`), the **Feff** tab
//! (edit `feff.inp` and run FEFF), and the **Plot Sites** 3D cluster viewer.
//!
//! All three share one `feff.inp` text buffer owned by the app: Atoms *writes*
//! it, Feff *edits and runs* it, Plot Sites *reads* it. The crystal/cluster math
//! and `feff.inp` parsing live in the headless [`feffinp`](feffit::feffinp) crate; running FEFF is
//! [`feffrun`](feffit::feffrun) (the in-process FEFF10 pipeline by default; the external FEFF8.5L
//! pipeline stays selectable — its `feff8l_*` binaries ship bundled under
//! `assets/feff8l/<platform>/`); the 3D scene is `rsplot`'s [`SceneWidget`].
//!
//! **Scope note.** The Atoms tab *does* apply space-group symmetry: enter the
//! asymmetric unit plus the space-group number, and [`AtomsTab::build`] expands
//! it to the full cell (`feffinp`'s `expand`, via the `spacegroup` feature)
//! before building the cluster.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::feffdat::FeffDatFile;
use feffit::feffinp::{Crystal, Edge, FeffInp, Lattice, Site};
use rsplot::{Colormap, ColormapName, PointMarker, Scatter3D, SceneWidget, Vec3};

use crate::group_tools::Said;
use crate::limit::Limit;
use crate::outputs::FailedRun;
use crate::plot::{GREEN, ORANGE, RED};
use crate::session::Groups;
use crate::widgets::Numbered;
use crate::work::{Made, Work};

mod saved;

/// The lattice lengths (Å) and angles (°) the cell fields take.
const LENGTH: std::ops::RangeInclusive<f64> = 0.1..=100.0;
const ANGLE: std::ops::RangeInclusive<f64> = 1.0..=179.0;
pub(crate) const A: Limit<f64> = Limit::new("a", LENGTH);
pub(crate) const B: Limit<f64> = Limit::new("b", LENGTH);
pub(crate) const C: Limit<f64> = Limit::new("c", LENGTH);
pub(crate) const ALPHA: Limit<f64> = Limit::new("alpha", ANGLE);
pub(crate) const BETA: Limit<f64> = Limit::new("beta", ANGLE);
pub(crate) const GAMMA: Limit<f64> = Limit::new("gamma", ANGLE);
/// The fractional coordinates a site's fields take.
const FRACTIONAL: std::ops::RangeInclusive<f64> = -1.0..=2.0;
pub(crate) const X: Limit<f64> = Limit::new("x", FRACTIONAL);
pub(crate) const Y: Limit<f64> = Limit::new("y", FRACTIONAL);
pub(crate) const Z: Limit<f64> = Limit::new("z", FRACTIONAL);
pub(crate) const SPACE_GROUP: Limit<u32> = Limit::new("space_group", 1..=230);
pub(crate) const CLUSTER_SIZE: Limit<f64> = Limit::new("cluster_size", 1.0..=12.0);
pub(crate) const POINT_SIZE: Limit<f32> = Limit::new("point_size", 2.0..=30.0);

/// What a FEFF run's own folder in the Atoms folder is called, before its
/// number.
const RUN_NAME: &str = "feff";

/// The four selectable edges, paired with their labels.
const EDGES: [(Edge, &str); 4] = [
    (Edge::K, "K"),
    (Edge::L1, "L1"),
    (Edge::L2, "L2"),
    (Edge::L3, "L3"),
];

// ---------------------------------------------------------------------------
// Atoms tab: crystal cell → feff.inp
// ---------------------------------------------------------------------------

/// One editable cell-site row (element + fractional coordinates).
#[derive(PartialEq)]
struct SiteRow {
    element: String,
    x: f64,
    y: f64,
    z: f64,
}

/// Signals the app should act after the Atoms tab renders.
pub enum AtomsAction {
    /// A `feff.inp` was built into the shared buffer; switch to the Feff tab.
    BuiltFeffInp,
}

/// The **Atoms** tab state: a unit cell plus the absorber/edge/cluster choices.
pub struct AtomsTab {
    title: String,
    a: f64,
    b: f64,
    c: f64,
    alpha: f64,
    beta: f64,
    gamma: f64,
    edge: Edge,
    /// International space-group number (1‥230); 1 = P1, no expansion.
    space_group: u32,
    cluster_size: f64,
    absorber: usize,
    sites: Vec<Numbered<SiteRow>>,
    /// How the build of the cell with this [`input_key`](Self::input_key) went.
    built: Said<String, Result<String, String>>,
    /// Cache behind the right-column preview: the [`input_key`](Self::input_key)
    /// snapshot `preview` was generated from. The cell is regenerated only when
    /// the key changes, not every frame.
    preview_key: String,
    /// The feff.inp text Build would write right now (or why it can't).
    preview: Result<String, String>,
}

impl Default for AtomsTab {
    fn default() -> Self {
        // Seed with fcc Cu (a = 3.61) as its asymmetric unit — one Cu atom plus
        // space group Fm-3m (No. 225) — so "Build feff.inp" exercises the
        // space-group expansion and yields the canonical 12-neighbour shell.
        Self {
            title: "copper (fcc)".to_owned(),
            a: 3.61,
            b: 3.61,
            c: 3.61,
            alpha: 90.0,
            beta: 90.0,
            gamma: 90.0,
            edge: Edge::K,
            space_group: 225,
            cluster_size: 6.0,
            absorber: 0,
            sites: vec![Numbered::new(SiteRow {
                element: "Cu".into(),
                x: 0.0,
                y: 0.0,
                z: 0.0,
            })],
            built: Said::default(),
            // Never matches a real key, so the first frame computes the preview.
            preview_key: String::new(),
            preview: Ok(String::new()),
        }
    }
}

impl Work for AtomsTab {
    fn work(&self, _: &Groups) -> Vec<Made> {
        let typed = self.input_key() != Self::default().input_key();
        let cell = typed.then_some(Made::One("the cell of the Atoms tab"));
        cell.into_iter().collect()
    }
}

impl AtomsTab {
    /// Render the Atoms tab. On "Build feff.inp" the generated input is written
    /// into `feff_inp` and [`AtomsAction::BuiltFeffInp`] is returned.
    pub fn ui(&mut self, ui: &mut egui::Ui, feff_inp: &mut String) -> Option<AtomsAction> {
        let mut action = None;
        ui.horizontal(|ui| {
            ui.heading("Atoms");
            ui.add_space(8.0);
            ui.weak("Crystal cell + space group → feff.inp (enter the asymmetric unit)");
        });
        ui.separator();

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                // Two balanced columns — the cell inputs left, the FEFF target
                // settings and the build action right — instead of one narrow
                // stack leaving the rest of the tab empty.
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(460.0);
                        self.cell_column(ui);
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_width(360.0);
                        action = self.feff_column(ui, feff_inp);
                    });
                });
            });
        });
        action
    }

    /// Left column: the crystal cell — title, lattice, and the asymmetric-unit
    /// sites.
    fn cell_column(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let name = rsplot::widget::form::label(ui, 36.0, "Title");
            ui.add(egui::TextEdit::singleline(&mut self.title).desired_width(ui.available_width()))
                .labelled_by(name.id);
        });

        ui.add_space(4.0);
        ui.strong("Lattice (Å, degrees)");
        egui::Grid::new("atoms_lattice")
            .striped(true)
            .show(ui, |ui| {
                crate::widgets::uniform_num_fields(ui);
                let name = ui.label("a");
                ui.add(crate::widgets::bounded(&mut self.a, A.range).speed(0.01))
                    .labelled_by(name.id);
                let name = ui.label("b");
                ui.add(crate::widgets::bounded(&mut self.b, B.range).speed(0.01))
                    .labelled_by(name.id);
                let name = ui.label("c");
                ui.add(crate::widgets::bounded(&mut self.c, C.range).speed(0.01))
                    .labelled_by(name.id);
                ui.end_row();
                let name = ui.label("α");
                ui.add(crate::widgets::bounded(&mut self.alpha, ALPHA.range).speed(0.1))
                    .labelled_by(name.id);
                let name = ui.label("β");
                ui.add(crate::widgets::bounded(&mut self.beta, BETA.range).speed(0.1))
                    .labelled_by(name.id);
                let name = ui.label("γ");
                ui.add(crate::widgets::bounded(&mut self.gamma, GAMMA.range).speed(0.1))
                    .labelled_by(name.id);
                ui.end_row();
            });

        ui.add_space(6.0);
        ui.strong("Sites (fractional coordinates)");
        let mut remove: Option<usize> = None;
        egui::Grid::new("atoms_sites").striped(true).show(ui, |ui| {
            let abs = ui.label("abs").id;
            let element = ui.label("element").id;
            let x = ui.label("x").id;
            let y = ui.label("y").id;
            let z = ui.label("z").id;
            ui.label("");
            ui.end_row();
            for (i, row) in self.sites.iter_mut().enumerate() {
                row.cell(ui, "abs", |ui, _| {
                    ui.radio_value(&mut self.absorber, i, "").labelled_by(abs)
                });
                row.cell(ui, "element", |ui, row| {
                    ui.add(egui::TextEdit::singleline(&mut row.element).desired_width(44.0))
                        .labelled_by(element)
                });
                row.cell(ui, "x", |ui, row| {
                    ui.add(crate::widgets::bounded(&mut row.x, X.range).speed(0.001))
                        .labelled_by(x)
                });
                row.cell(ui, "y", |ui, row| {
                    ui.add(crate::widgets::bounded(&mut row.y, Y.range).speed(0.001))
                        .labelled_by(y)
                });
                row.cell(ui, "z", |ui, row| {
                    ui.add(crate::widgets::bounded(&mut row.z, Z.range).speed(0.001))
                        .labelled_by(z)
                });
                let remove_box = row.cell(ui, "remove", |ui, _| crate::widgets::delete_box(ui));
                if remove_box.clicked() {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = remove {
            self.remove_site(i);
        }
        if ui.button("➕ Add site").clicked() {
            self.sites.push(Numbered::new(SiteRow {
                element: "O".into(),
                x: 0.0,
                y: 0.0,
                z: 0.0,
            }));
        }
    }

    /// Right column: the FEFF target — space group, edge, cluster size — and
    /// the build action with its status. The original labels the build
    /// "Execute"; renamed to say what it does. Reload (re-read atoms.inp from
    /// disk) has no file source for the structured builder, so it is omitted
    /// per the functional-only field rule.
    fn feff_column(&mut self, ui: &mut egui::Ui, feff_inp: &mut String) -> Option<AtomsAction> {
        let mut action = None;
        ui.horizontal(|ui| {
            let name = ui.label("Space group (No.)");
            ui.add(crate::widgets::bounded(
                &mut self.space_group,
                SPACE_GROUP.range,
            ))
            .labelled_by(name.id)
            .on_hover_text("International number 1–230; 1 = P1 (no expansion)");
        });
        ui.horizontal(|ui| {
            ui.label("Edge");
            for (e, lbl) in EDGES {
                ui.selectable_value(&mut self.edge, e, lbl);
            }
            ui.add_space(12.0);
            let name = ui.label("Cluster size (Å)");
            ui.add(crate::widgets::bounded(&mut self.cluster_size, CLUSTER_SIZE.range).speed(0.1))
                .labelled_by(name.id);
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if crate::widgets::primary(ui, "Build feff.inp", crate::widgets::ROW_BTN, true)
                .on_hover_text("Build feff.inp from the cell")
                .clicked()
            {
                action = self.build(feff_inp);
            }
        });
        let key = self.input_key();
        match self.built.get(&key) {
            Some(Ok(msg)) => {
                ui.colored_label(GREEN, msg);
            }
            Some(Err(e)) => {
                ui.colored_label(RED, e);
            }
            None => {}
        }

        // Live preview of exactly what Build would write (same generator), so
        // the cell can be tuned without round-tripping through the Feff tab.
        ui.add_space(8.0);
        ui.strong("feff.inp preview");
        if key != self.preview_key {
            self.preview = self.generate().map(|(text, _status)| text);
            self.preview_key = key;
        }
        match &self.preview {
            Ok(text) => {
                egui::ScrollArea::both()
                    .id_salt("feff_inp_preview")
                    .max_height(320.0)
                    .show(ui, |ui| {
                        // Extend past the narrow column into the horizontal
                        // scroll instead of wrapping the ATOMS rows.
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                        ui.monospace(text);
                    });
            }
            Err(e) => {
                ui.colored_label(RED, e);
            }
        }
        action
    }

    /// Snapshot of every input that shapes the generated feff.inp; the preview
    /// regenerates only when this changes.
    fn input_key(&self) -> String {
        use std::fmt::Write;
        let mut k = format!(
            "{}|{:?} {:?} {:?} {:?} {:?} {:?}|{}|{}|{:?}|{}",
            self.title,
            self.a,
            self.b,
            self.c,
            self.alpha,
            self.beta,
            self.gamma,
            self.edge.as_str(),
            self.space_group,
            self.cluster_size,
            self.absorber
        );
        for s in &self.sites {
            let _ = write!(k, "|{} {:?} {:?} {:?}", s.element, s.x, s.y, s.z);
        }
        k
    }

    /// Expand the asymmetric unit by the space group, build the cluster, and
    /// write its `feff.inp` into `feff_inp`. Uses the same [`generate`](Self::generate)
    /// the preview renders, so Build writes exactly what the preview showed.
    fn build(&mut self, feff_inp: &mut String) -> Option<AtomsAction> {
        let built = self.generate().map(|(text, status)| {
            *feff_inp = text;
            status
        });
        let action = built.is_ok().then_some(AtomsAction::BuiltFeffInp);
        self.built = Said::new(self.input_key(), built);
        action
    }

    /// MCP `build_feff_inp`: the given cell fields (the rest keep their
    /// values), then Build feff.inp. Returns the build status line.
    pub fn apply_mcp(
        &mut self,
        a: &crate::mcp::AtomsArgs,
        feff_inp: &mut String,
    ) -> Result<String, String> {
        let AtomsCall {
            cell,
            edge,
            space_group,
            cluster_size,
            sites,
            absorber,
        } = self.check_mcp(a)?;
        if let Some(t) = &a.title {
            self.title = t.clone();
        }
        [self.a, self.b, self.c, self.alpha, self.beta, self.gamma] = cell;
        if let Some(e) = edge {
            self.edge = e;
        }
        self.space_group = space_group;
        self.cluster_size = cluster_size;
        if let Some(sites) = sites {
            Numbered::replace(&mut self.sites, sites, |a, b| a == b);
        }
        if let Some(i) = absorber {
            self.absorber = i;
        }
        self.keep_absorber();
        self.build(feff_inp);
        match self.built.get(&self.input_key()) {
            Some(built) => built.clone(),
            None => Err("build did not run".to_owned()),
        }
    }

    /// The site at `i` taken out: the absorber stays on its site, or is the
    /// first one when it was the site taken out.
    fn remove_site(&mut self, i: usize) {
        self.sites.remove(i);
        self.absorber = match self.absorber.cmp(&i) {
            std::cmp::Ordering::Less => self.absorber,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => self.absorber - 1,
        };
    }

    /// The absorber kept when it is still a site, else the first site.
    fn keep_absorber(&mut self) {
        if self.absorber >= self.sites.len() {
            self.absorber = 0;
        }
    }

    /// Every argument of a `build_feff_inp` call checked, the window left as
    /// it is.
    fn check_mcp(&self, a: &crate::mcp::AtomsArgs) -> Result<AtomsCall, String> {
        let edge = a
            .edge
            .as_deref()
            .map(|e| {
                Edge::from_str_ci(e)
                    .ok_or_else(|| format!("unknown edge {e:?}; one of K, L1, L2, L3"))
            })
            .transpose()?;
        let cell = [
            A.check_opt(&a.a)?.unwrap_or(self.a),
            B.check_opt(&a.b)?.unwrap_or(self.b),
            C.check_opt(&a.c)?.unwrap_or(self.c),
            ALPHA.check_opt(&a.alpha)?.unwrap_or(self.alpha),
            BETA.check_opt(&a.beta)?.unwrap_or(self.beta),
            GAMMA.check_opt(&a.gamma)?.unwrap_or(self.gamma),
        ];
        let space_group = SPACE_GROUP
            .check_opt(&a.space_group)?
            .unwrap_or(self.space_group);
        let cluster_size = CLUSTER_SIZE
            .check_opt(&a.cluster_size)?
            .unwrap_or(self.cluster_size);
        let nsites = a.sites.as_ref().map_or(self.sites.len(), Vec::len);
        if nsites == 0 {
            return Err("Add at least one site.".to_owned());
        }
        let absorber = Limit::new("absorber", 0..=nsites - 1).check_opt(&a.absorber)?;
        let site = |s: &crate::mcp::SiteArg| {
            if feffit::feffinp::symbol_to_z(s.element.trim()).is_none() {
                return Err(format!("unknown element symbol `{}`", s.element));
            }
            let at = |e| format!("site {}: {e}", s.element);
            Ok(SiteRow {
                element: s.element.clone(),
                x: X.check(&s.x).map_err(at)?,
                y: Y.check(&s.y).map_err(at)?,
                z: Z.check(&s.z).map_err(at)?,
            })
        };
        let sites = a.sites.as_ref().map(|v| v.iter().map(site).collect());
        let sites = sites.transpose()?;
        Ok(AtomsCall {
            cell,
            edge,
            space_group,
            cluster_size,
            sites,
            absorber,
        })
    }

    /// Generate the feff.inp text plus the one-line build status from the
    /// current cell — the single generator behind both "Build feff.inp" and
    /// the live preview.
    fn generate(&self) -> Result<(String, String), String> {
        if self.sites.is_empty() {
            return Err("Add at least one site.".to_owned());
        }
        let asym = Crystal {
            lattice: Lattice {
                a: self.a,
                b: self.b,
                c: self.c,
                alpha: self.alpha,
                beta: self.beta,
                gamma: self.gamma,
            },
            sites: self
                .sites
                .iter()
                .map(|r| Site::new(r.element.trim(), r.x, r.y, r.z))
                .collect(),
        };
        // Expand the asymmetric unit to the full cell.
        let full = asym
            .expand(self.space_group)
            .map_err(|e| format!("Expand failed: {e}"))?;
        // The chosen absorber is an asymmetric-unit site; expansion reorders the
        // list, so locate its image (same element + wrapped position) in the
        // expanded cell.
        let asite = &self.sites[self.absorber.min(self.sites.len() - 1)];
        let target = [wrap01(asite.x), wrap01(asite.y), wrap01(asite.z)];
        let abs_idx = full
            .sites
            .iter()
            .position(|s| {
                s.element.eq_ignore_ascii_case(asite.element.trim())
                    && (0..3).all(|d| {
                        let mut dd = s.frac[d] - target[d];
                        dd -= dd.round();
                        dd.abs() < 1.0e-3
                    })
            })
            .unwrap_or(0);

        let mut cluster = full
            .cluster(abs_idx, self.cluster_size, self.edge)
            .map_err(|e| format!("Build failed: {e}"))?;
        cluster.title = self.title.clone();
        let status = format!(
            "SG {} expanded {} site(s) → {} in cell; built feff.inp: {} atoms, {} potentials.",
            self.space_group,
            self.sites.len(),
            full.sites.len(),
            cluster.atoms.len(),
            cluster.potentials.len()
        );
        Ok((cluster.to_feff_inp(), status))
    }
}

/// A `build_feff_inp` call checked by [`AtomsTab::check_mcp`]: a, b, c, α, β
/// and γ, then the other fields; one left `None` keeps the tab's.
struct AtomsCall {
    cell: [f64; 6],
    edge: Option<Edge>,
    space_group: u32,
    cluster_size: f64,
    sites: Option<Vec<SiteRow>>,
    absorber: Option<usize>,
}

/// Wrap a fractional coordinate into `[0, 1)`.
fn wrap01(x: f64) -> f64 {
    let v = x - x.floor();
    if v >= 1.0 { 0.0 } else { v }
}

// ---------------------------------------------------------------------------
// Feff tab: edit feff.inp + run FEFF
// ---------------------------------------------------------------------------

/// Which FEFF backend to run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BackendSel {
    /// In-process FEFF10 (no external executables). The default. (The old
    /// `Ameyanagi/feff10-rs#1` Linux/Windows breakage that kept this disabled
    /// is gone in the `feff10 0.2.3` dep — the `feff10_pipeline_*` integration
    /// test covers it.)
    Feff10,
    /// External FEFF8.5L subprocess pipeline; its `feff8l_*` binaries ship
    /// bundled (see [`bundled_feff8l_bindir`]).
    Feff8l,
}

impl BackendSel {
    /// Resolve this choice into a concrete [`Runner`]: FEFF8L from
    /// [`bundled_feff8l_bindir`] (`FEFF8L_DIR`, then the bundled binaries),
    /// else from `PATH`.
    fn runner(self) -> Runner {
        match self {
            BackendSel::Feff10 => Runner::Feff10,
            BackendSel::Feff8l => match bundled_feff8l_bindir() {
                Some(dir) => Runner::Feff8lBundled(dir),
                None => Runner::Feff8lPath,
            },
        }
    }
}

/// A resolved backend, ready to run on the worker thread.
enum Runner {
    /// In-process FEFF10 ([`feffit::feffrun::Backend::Feff10`]).
    Feff10,
    /// External FEFF8.5L from a specific bundled bin directory.
    Feff8lBundled(PathBuf),
    /// External FEFF8.5L resolved from `FEFF8L_DIR`/`PATH`.
    Feff8lPath,
}

/// Locate the bundled `feff8l_*` binaries for the current platform.
///
/// Resolution order: an explicit `FEFF8L_DIR` override, then a `feff8l/`
/// directory beside the running executable (the shipped layout), then the repo
/// `assets/feff8l/<platform>/` (dev builds and tests). Returns `None` when none
/// of them hold the executables, leaving the caller to fall back to `PATH`.
fn bundled_feff8l_bindir() -> Option<PathBuf> {
    let sub = if cfg!(target_os = "windows") {
        "win64"
    } else if cfg!(target_os = "macos") {
        "darwin64"
    } else {
        "linux64"
    };
    let probe = format!("feff8l_pot{}", std::env::consts::EXE_SUFFIX);
    let has_exes = |dir: &Path| dir.join(&probe).is_file();

    // 1. Explicit override.
    if let Some(d) = std::env::var_os(feffit::feffrun::BIN_DIR_ENV) {
        let p = PathBuf::from(d);
        if has_exes(&p) {
            return Some(p);
        }
    }
    // 2. Beside the running executable: <exe_dir>/feff8l/<platform>/.
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let p = dir.join("feff8l").join(sub);
        if has_exes(&p) {
            return Some(p);
        }
    }
    // 3. Repo assets (dev builds and tests).
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("assets/feff8l")
        .join(sub);
    if has_exes(&p) {
        return Some(p);
    }
    None
}

/// A finished run's summary (the bits we display).
#[derive(Clone)]
pub struct RunSummary {
    workdir: PathBuf,
    dat_names: Vec<String>,
}

impl RunSummary {
    #[cfg(test)]
    pub fn of_no_paths(workdir: PathBuf) -> Self {
        Self {
            workdir,
            dat_names: Vec::new(),
        }
    }

    /// Full paths to the `feffNNNN.dat` files the run made.
    fn path_files(&self) -> impl Iterator<Item = PathBuf> + '_ {
        self.dat_names
            .iter()
            .filter(|n| n.starts_with("feff") && n.ends_with(".dat"))
            .map(|n| self.workdir.join(n))
    }
}

/// Signals the app should act after the Feff tab renders (the original Feff
/// form's "View Structure" button, which the tab itself can't honor — it touches
/// the app-owned Plot Sites window).
pub enum FeffAction {
    /// Open the Plot Sites 3D cluster viewer (original "View Structure").
    ViewStructure,
    /// Tell what came of a feff.inp loaded or saved.
    Report(Result<String, String>),
}

/// The **Feff** tab state: the backend choice and the in-flight/last run.
pub struct FeffTab {
    backend: BackendSel,
    running: bool,
    rx: Option<Receiver<Result<RunSummary, FailedRun>>>,
    last: Option<Result<Arc<RunSummary>, FailedRun>>,
}

impl Default for FeffTab {
    fn default() -> Self {
        Self {
            backend: BackendSel::Feff10,
            running: false,
            rx: None,
            last: None,
        }
    }
}

impl Work for FeffTab {
    fn work(&self, _: &Groups) -> Vec<Made> {
        let run = self.last_run().map(|_| Made::One("the FEFF run"));
        run.into_iter().collect()
    }
}

impl FeffTab {
    /// Render the Feff tab; edits `feff_inp` in place and can run FEFF. Returns a
    /// [`FeffAction`] for what the app must service.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        feff_inp: &mut String,
        work_dir: Option<&Path>,
    ) -> Option<FeffAction> {
        self.poll();
        let mut action = None;

        ui.horizontal(|ui| {
            ui.heading("Feff");
            ui.add_space(8.0);
            ui.weak("Edit feff.inp and run FEFF → feffNNNN.dat");
        });
        ui.separator();

        // Top: the input/output file handling + "Select Feff Version" selector
        // (그림 1-2-5: Input file / Output path rows + version ring). The action
        // buttons live in the bottom row below, as in the original form.
        ui.horizontal(|ui| {
            if ui.button("Load…").clicked()
                && let Some(path) = feff_inp_dialog(work_dir).pick_file()
            {
                action = Some(FeffAction::Report(load_feff_inp(&path, feff_inp)));
            }
            if ui.button("Save…").clicked()
                && let Some(path) = feff_inp_dialog(work_dir)
                    .set_file_name("feff.inp")
                    .save_file()
            {
                action = Some(FeffAction::Report(save_feff_inp(&path, feff_inp)));
            }
            ui.separator();
            ui.label("Select Feff Version");
            ui.selectable_value(&mut self.backend, BackendSel::Feff10, "FEFF10 (in-process)");
            ui.selectable_value(&mut self.backend, BackendSel::Feff8l, "FEFF8L (external)");
        });

        ui.separator();
        // The editor fills the tab (a long feff.inp grows it), so the run status
        // and the action row are pinned in a footer under it.
        let has_inp = !feff_inp.trim().is_empty();
        let mut do_run = false;
        crate::window::fill_with_footer(
            ui,
            "feff_tab",
            self,
            |s, ui| {
                ui.scope(|ui| s.status_line(ui));
                // Bottom action row (그림 1-2-5: Select Feff Version / View
                // Structure / Execute), uniform width, with the run button as the
                // amber primary action. The original labels it "Execute"; renamed
                // to say what it does.
                ui.separator();
                ui.horizontal(|ui| {
                    if crate::widgets::action_enabled(
                        ui,
                        "View Structure",
                        crate::widgets::ROW_BTN,
                        has_inp,
                    )
                    .clicked()
                    {
                        action = Some(FeffAction::ViewStructure);
                    }
                    let can_run = !s.running && has_inp;
                    if crate::widgets::primary(ui, "Run FEFF", crate::widgets::ROW_BTN, can_run)
                        .on_hover_text("Run FEFF → feffNNNN.dat")
                        .clicked()
                    {
                        do_run = true;
                    }
                    if s.running {
                        ui.spinner();
                        ui.label("running…");
                        ui.ctx().request_repaint();
                    }
                });
            },
            |_, ui| {
                egui::ScrollArea::vertical()
                    .id_salt("feff_inp_editor")
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(feff_inp)
                                .code_editor()
                                .hint_text("Load a feff.inp, or build one on the Atoms tab.")
                                .desired_width(f32::INFINITY)
                                .desired_rows(22),
                        )
                        .on_hover_text("feff.inp");
                    });
            },
        );
        if do_run {
            self.start_run(feff_inp, work_dir);
        }

        action
    }

    /// The last run's outcome (or "No run yet.").
    fn status_line(&self, ui: &mut egui::Ui) {
        match &self.last {
            Some(Ok(s)) => {
                ui.colored_label(
                    GREEN,
                    format!(
                        "Ran OK in {} — {} feffNNNN.dat",
                        s.workdir.display(),
                        s.dat_names.len()
                    ),
                );
                if !s.dat_names.is_empty() {
                    ui.label(s.dat_names.join(", "));
                }
            }
            Some(Err(e)) => {
                ui.colored_label(RED, format!("Run failed: {e}"));
            }
            None => {
                ui.weak("No run yet.");
            }
        }
    }

    /// The folder of the last run's files, if it succeeded and is not one from
    /// before the Atoms folder was set to `atoms`.
    pub fn last_folder(&self, atoms: Option<&Path>) -> Option<&Path> {
        let run = self.last.as_ref()?.as_ref().ok()?;
        let inside = atoms.is_none_or(|atoms| run.workdir.starts_with(atoms));
        inside.then_some(&run.workdir)
    }

    /// Where path files made by FEFF may be, the likeliest first: the last run's
    /// folder, then the runs in the Atoms folder, the one made last first.
    pub fn folders(&self, atoms: Option<&Path>) -> Vec<PathBuf> {
        let last = self.last_folder(atoms).map(Path::to_path_buf);
        let made = atoms.map(|dir| crate::outputs::run_folders(dir, RUN_NAME));
        let made = made.unwrap_or_default().into_iter().rev();
        last.into_iter().chain(made).collect()
    }

    /// The last run, if it succeeded, for the Plot Sites "View Path" overlay.
    pub fn last_run(&self) -> Option<&Arc<RunSummary>> {
        self.last.as_ref()?.as_ref().ok()
    }

    /// Whether a run is not known to have ended.
    pub fn running(&self) -> bool {
        self.running
    }

    /// A run that ends as the test says.
    #[cfg(test)]
    pub fn run_by_hand(&mut self) -> Sender<Result<RunSummary, FailedRun>> {
        self.begin()
    }

    /// MCP `run_feff`: the backend selector, then Run FEFF — refused like the
    /// disabled button while a run is in flight or the input is empty.
    pub fn mcp_start(
        &mut self,
        backend: Option<&str>,
        feff_inp: &str,
        work_dir: Option<&Path>,
    ) -> Result<(), String> {
        let backend = match backend.map(str::to_ascii_lowercase).as_deref() {
            None => self.backend,
            Some("feff10") => BackendSel::Feff10,
            Some("feff8l") => BackendSel::Feff8l,
            Some(other) => return Err(format!("unknown backend {other:?}; feff10 or feff8l")),
        };
        self.poll();
        if self.running {
            return Err("FEFF is already running.".to_owned());
        }
        if feff_inp.trim().is_empty() {
            return Err("feff.inp is empty — build_feff_inp or Load one first.".to_owned());
        }
        self.backend = backend;
        self.start_run(feff_inp, work_dir);
        Ok(())
    }

    /// The outcome of the run `mcp_start` began, once it has finished: the
    /// status line's text. `None` while it is still running.
    pub fn mcp_poll(&mut self) -> Option<Result<String, String>> {
        self.poll();
        if self.running {
            return None;
        }
        Some(match &self.last {
            Some(Ok(s)) => Ok(format!(
                "Ran OK in {} — {} feffNNNN.dat: {}",
                s.workdir.display(),
                s.dat_names.len(),
                s.dat_names.join(", ")
            )),
            Some(Err(e)) => Err(format!("Run failed: {e}")),
            None => Err("No run yet.".to_owned()),
        })
    }

    /// Drain a background run that has ended, if any.
    fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(FailedRun::died()),
        };
        self.last = Some(result.map(Arc::new));
        self.running = false;
        self.rx = None;
    }

    /// Say no more of the last run. Until now that named the folder of one that
    /// failed.
    fn forget_last(&mut self) {
        if let Some(Err(failed)) = self.last.take() {
            failed.clear();
        }
    }

    /// Spawn the FEFF run on a worker thread so the UI stays responsive.
    fn start_run(&mut self, feff_inp: &str, work_dir: Option<&Path>) {
        self.forget_last();
        let dir = work_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::temp_dir().join("xafsview_feff"));
        let runner = self.backend.runner();
        let text = feff_inp.to_owned();
        let tx = self.begin();
        std::thread::spawn(move || {
            let run = |workdir: &Path| match runner {
                Runner::Feff10 => feffit::feffrun::Backend::Feff10.run(&text, workdir),
                Runner::Feff8lBundled(dir) => {
                    feffit::feffrun::Feff8l::with_bin_dir(dir).run(&text, workdir)
                }
                Runner::Feff8lPath => feffit::feffrun::Backend::Feff8l.run(&text, workdir),
            };
            let ran = crate::outputs::run_into(&dir, RUN_NAME, |workdir| {
                run(workdir).map_err(|e| e.to_string())
            });
            let result = ran.map(|(workdir, out)| RunSummary {
                workdir,
                dat_names: out
                    .dat_files
                    .iter()
                    .filter_map(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
                    .collect(),
            });
            let _ = tx.send(result);
        });
    }

    /// Have a run under way, whose outcome goes where this returns.
    fn begin(&mut self) -> Sender<Result<RunSummary, FailedRun>> {
        crate::jobs::count_run();
        let (tx, rx) = channel();
        self.rx = Some(rx);
        self.running = true;
        tx
    }
}

fn feff_inp_dialog(work_dir: Option<&Path>) -> crate::desktop::FileDialog {
    let dialog = crate::desktop::FileDialog::new().add_filter("feff input", &["inp"]);
    match work_dir {
        Some(dir) => dialog.set_directory(dir),
        None => dialog,
    }
}

/// Put the text of the file at `path` in `feff_inp`, which is kept if the file
/// does not read.
fn load_feff_inp(path: &Path, feff_inp: &mut String) -> Result<String, String> {
    // Lenient decode (shared with the data readers): a Korean-typed feff.inp
    // TITLE is CP949/EUC-KR, which a strict UTF-8 read would refuse.
    match feffit::textio::read_to_string_lenient(path) {
        Ok(text) => {
            *feff_inp = text;
            Ok(format!("Loaded {}.", path.display()))
        }
        Err(e) => Err(format!("Did not load {}: {e}", path.display())),
    }
}

fn save_feff_inp(path: &Path, text: &str) -> Result<String, String> {
    match crate::outputs::write_named(path, text) {
        Ok(()) => Ok(format!("Saved {}.", path.display())),
        Err(e) => Err(format!("Did not save {}: {e}", path.display())),
    }
}

// ---------------------------------------------------------------------------
// Plot Sites: 3D cluster viewer
// ---------------------------------------------------------------------------

/// Two shell radii closer than this (Å) are merged into one coordination shell.
const SHELL_TOL: f32 = 0.05;

/// A cached cluster atom: position, FEFF potential index, and distance from the
/// absorber (for shell grouping / filtering).
struct ClusterAtom {
    pos: [f32; 3],
    ipot: usize,
    r: f32,
}

/// The **Plot Sites** window: a 3D scatter of the `feff.inp` cluster coloured by
/// FEFF potential index, with shell filtering (그림 1-4-1 "Shell #") and a
/// "View Path" overlay that draws a chosen `feffNNNN.dat` scattering path as a
/// red dotted route through its atoms, with its geometry table (paths.dat).
pub struct PlotSitesWindow {
    pub open: bool,
    scene: SceneWidget,
    /// The `feff.inp` text the cached cluster was parsed from (re-parse on change).
    source: String,
    /// `(ipot, tag, count)` for the legend.
    legend: Vec<(usize, String, usize)>,
    error: Option<String>,
    /// Cluster atoms (cached on `feff.inp` change), for shell filtering + bounds.
    atoms: Vec<ClusterAtom>,
    /// Absorber (ipot 0) position in cluster coordinates.
    absorber: [f32; 3],
    /// Highest potential index (sets the colormap range).
    max_ipot: usize,
    /// Sorted unique shell radii (Å) from the absorber (≤ 10, as the original).
    shells: Vec<f32>,
    /// How many shells to draw (1..=`shells.len()`); `all_shells` overrides.
    shell_count: usize,
    /// Draw every shell regardless of `shell_count`.
    all_shells: bool,
    /// Atom marker size.
    point_size: f32,
    /// The geometry in each `feffNNNN.dat` of the last FEFF run (View Path), or
    /// why it could not be read.
    paths: Vec<Result<FeffDatFile, String>>,
    /// The run `paths` was parsed from (re-parse on change).
    paths_of: Option<Arc<RunSummary>>,
    /// Overlay the selected scattering path as a red dotted route.
    view_path: bool,
    /// Selected path index into `paths`.
    path_idx: usize,
    /// The GPU geometry needs rebuilding (a control or the source changed).
    dirty: bool,
}

impl PlotSitesWindow {
    /// Build the window with its own 3D scene (`Scene3dId` 0).
    pub fn new(render_state: &RenderState) -> Self {
        Self {
            open: false,
            scene: SceneWidget::new(render_state, 0),
            source: String::new(),
            legend: Vec::new(),
            error: None,
            atoms: Vec::new(),
            absorber: [0.0; 3],
            max_ipot: 0,
            shells: Vec::new(),
            shell_count: 1,
            all_shells: true,
            point_size: 10.0,
            paths: Vec::new(),
            paths_of: None,
            view_path: false,
            path_idx: 0,
            dirty: false,
        }
    }

    /// Render the window over the shared `feff_inp` and the last FEFF run's
    /// `feffNNNN.dat` files. Re-parses the cluster / paths when either changes
    /// and rebuilds the GPU scene when a control or the source changes.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        render_state: &RenderState,
        feff_inp: &str,
        run: Option<&Arc<RunSummary>>,
    ) {
        if !self.open {
            return;
        }
        self.sync_sources(feff_inp, run);

        let mut open = self.open;
        // Own panel layout: the 3D scene fills the window, so the controls go
        // in a top panel and the ipot legend / path table in a pinned footer.
        crate::window::detached_panels(
            ctx,
            "plot_sites",
            "Plot Sites (3D cluster)",
            &mut open,
            [680.0, 620.0],
            |ui| {
                egui::Panel::top("plot_sites_controls").show(ui, |ui| self.controls(ui));
                if self.dirty {
                    self.build_scene(render_state);
                    self.dirty = false;
                }
                crate::window::fill_with_footer(
                    ui,
                    "plot_sites",
                    self,
                    |s, ui| s.footer(ui),
                    |s, ui| {
                        s.scene.show(ui);
                    },
                );
            },
        );
        self.open = open;
    }

    /// Re-parse the cluster / the path files when the shared `feff.inp` or the
    /// last FEFF run changed, marking the scene for a rebuild.
    fn sync_sources(&mut self, feff_inp: &str, run: Option<&Arc<RunSummary>>) {
        if self.source != feff_inp {
            self.parse_cluster(feff_inp);
            self.source = feff_inp.to_owned();
            self.dirty = true;
        }
        if self.paths_of.as_ref().map(Arc::as_ptr) != run.map(Arc::as_ptr) {
            self.parse_paths(run);
            self.paths_of = run.cloned();
            self.dirty = true;
        }
    }

    /// MCP `plot_sites`: the control rows — Reset view / viewpoint, point size,
    /// All shells / Shell #, View Path / Path # — range-checked like the
    /// widgets, then the window's state as text. Syncs the sources first so the
    /// reply describes the current `feff.inp` even before the window has drawn.
    pub fn apply_mcp(
        &mut self,
        feff_inp: &str,
        run: Option<&Arc<RunSummary>>,
        a: &crate::mcp::PlotSitesArgs,
    ) -> Result<String, String> {
        self.sync_sources(feff_inp, run);
        let PlotSitesCall {
            face,
            point_size,
            shell_count,
            path_idx,
        } = self.check_mcp(a)?;
        self.open = true;
        if a.reset_view == Some(true) {
            self.scene.reset_camera();
        }
        if let Some(face) = face {
            self.scene.set_viewpoint(face);
        }
        if let Some(p) = point_size {
            self.point_size = p;
            self.dirty = true;
        }
        if let Some(all) = a.all_shells {
            self.all_shells = all;
            self.dirty = true;
        }
        if let Some(n) = shell_count {
            self.shell_count = n;
            self.dirty = true;
        }
        if let Some(on) = a.view_path {
            self.view_path = on;
            self.dirty = true;
        }
        if let Some(i) = path_idx {
            self.path_idx = i;
            self.dirty = true;
        }
        Ok(self.state_text())
    }

    /// Every argument of a `plot_sites` call checked against the sources
    /// synced, the window left as it is.
    fn check_mcp(&self, a: &crate::mcp::PlotSitesArgs) -> Result<PlotSitesCall, String> {
        let face = match a.viewpoint.as_deref() {
            None => None,
            Some(v) => Some(match v.to_ascii_lowercase().as_str() {
                "side" => rsplot::CameraFace::Side,
                "front" => rsplot::CameraFace::Front,
                "back" => rsplot::CameraFace::Back,
                "top" => rsplot::CameraFace::Top,
                "bottom" => rsplot::CameraFace::Bottom,
                "right" => rsplot::CameraFace::Right,
                "left" => rsplot::CameraFace::Left,
                other => {
                    return Err(format!(
                        "unknown viewpoint {other:?}; one of side, front, back, top, bottom, right, left"
                    ));
                }
            }),
        };
        let nsh = self.shells.len();
        if a.shell_count.is_some() && nsh == 0 {
            return Err("no shells: the feff.inp has no cluster".to_owned());
        }
        let npaths = self.paths.len();
        if (a.view_path.is_some() || a.path_idx.is_some()) && npaths == 0 {
            return Err("no path files: run FEFF (run_feff) to enable View Path".to_owned());
        }
        Ok(PlotSitesCall {
            face,
            point_size: POINT_SIZE.check_opt(&a.point_size)?,
            shell_count: Limit::new("shell_count", 1..=nsh).check_opt(&a.shell_count)?,
            path_idx: Limit::new("path_idx", 0..=npaths.saturating_sub(1))
                .check_opt(&a.path_idx)?,
        })
    }

    /// The window as text: the cluster (or its parse error), the potential
    /// legend, the shells and the current selection, the marker size, and the
    /// View Path state with the selected path's geometry.
    fn state_text(&self) -> String {
        let mut s = match &self.error {
            Some(e) => format!("cluster: error: {e}\n"),
            None => format!("cluster: {} atoms\n", self.atoms.len()),
        };
        let legend: Vec<String> = self
            .legend
            .iter()
            .map(|(ipot, tag, count)| format!("ipot {ipot} = {tag} ({count})"))
            .collect();
        s.push_str(&format!("potentials: {}\n", legend.join(", ")));
        let radii: Vec<String> = self.shells.iter().map(|r| format!("{r:.3}")).collect();
        s.push_str(&format!(
            "shells (Å): [{}]; all shells = {}; shell # = {}\npoint size = {}\n",
            radii.join(", "),
            self.all_shells,
            self.shell_count.clamp(1, self.shells.len().max(1)),
            self.point_size
        ));
        if self.paths.is_empty() {
            s.push_str("paths: none (run FEFF to enable View Path)");
        } else {
            s.push_str(&format!(
                "paths: {}; view path = {}; path # = {}",
                self.paths.len(),
                self.view_path,
                self.path_idx
            ));
            for line in self.unread_paths() {
                s.push_str(&format!("\n  {line}"));
            }
            if let Some(p) = self.picked_path() {
                s.push_str(&format!(
                    "\n  reff = {:.3} Å, nleg = {}, degen = {}, {}",
                    p.reff,
                    p.nleg,
                    p.degen,
                    path_label(p)
                ));
                for g in &p.geom {
                    s.push_str(&format!(
                        "\n  {:<6} ipot {} ({:.4}, {:.4}, {:.4})",
                        g.label, g.ipot, g.x, g.y, g.z
                    ));
                }
            }
        }
        s
    }

    /// The path View Path draws, `None` when its file could not be read.
    fn picked_path(&self) -> Option<&FeffDatFile> {
        self.paths.get(self.path_idx)?.as_ref().ok()
    }

    /// A line for each path of the FEFF run that could not be read.
    fn unread_paths(&self) -> impl Iterator<Item = String> {
        let failed = self.paths.iter().enumerate();
        failed.filter_map(|(i, p)| {
            let why = p.as_ref().err()?;
            Some(format!("path # {i} could not be read: {why}"))
        })
    }

    /// The window's control rows: view reset / viewpoint, marker size, shell
    /// selection, and the View Path overlay (그림 1-4-1 / 1-4-2).
    fn controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("Reset view").clicked() {
                self.scene.reset_camera();
            }
            rsplot::viewpoint_menu(ui, &mut self.scene);
            ui.separator();
            if let Some(e) = &self.error {
                ui.colored_label(RED, e);
            } else {
                ui.weak(format!("{} atoms", self.atoms.len()));
            }
        });

        // Marker size + shell selection (그림 1-4-1: PointSize / Shell #).
        ui.horizontal(|ui| {
            let name = ui.label("Point size");
            if ui
                .add(crate::widgets::bounded(&mut self.point_size, POINT_SIZE.range).speed(0.2))
                .labelled_by(name.id)
                .changed()
            {
                self.dirty = true;
            }
            ui.separator();
            if ui.checkbox(&mut self.all_shells, "All shells").changed() {
                self.dirty = true;
            }
            if !self.all_shells && !self.shells.is_empty() {
                let name = ui.label("Shell #");
                let nsh = self.shells.len();
                if ui
                    .add(crate::widgets::number(&mut self.shell_count).range(1..=nsh))
                    .labelled_by(name.id)
                    .changed()
                {
                    self.dirty = true;
                }
                let i = self.shell_count.clamp(1, nsh) - 1;
                ui.weak(format!("≤ {:.3} Å", self.shells[i]));
            }
        });

        // View Path overlay (그림 1-4-2): pick a feffNNNN.dat path and
        // trace it as a red dotted route through its atoms.
        if self.paths.is_empty() {
            ui.weak("Run FEFF (Feff tab) to enable View Path.");
        } else {
            ui.horizontal(|ui| {
                if ui.checkbox(&mut self.view_path, "View Path").changed() {
                    self.dirty = true;
                }
                if self.view_path {
                    let name = ui.label("Path #");
                    let last = self.paths.len() - 1;
                    if ui
                        .add(crate::widgets::number(&mut self.path_idx).range(0..=last))
                        .labelled_by(name.id)
                        .changed()
                    {
                        self.dirty = true;
                    }
                    if let Some(p) = self.picked_path() {
                        ui.weak(format!(
                            "reff={:.3} Å · nleg={} · degen={} · {}",
                            p.reff,
                            p.nleg,
                            p.degen,
                            path_label(p)
                        ));
                    }
                }
            });
            for line in self.unread_paths() {
                ui.colored_label(ORANGE, line);
            }
        }
    }

    /// Under the scene: the ipot legend and, with View Path on, the selected
    /// path's geometry as the original's paths.dat table.
    fn footer(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            for (ipot, tag, count) in &self.legend {
                ui.label(format!("ipot {ipot} = {tag} ({count})"));
                ui.add_space(8.0);
            }
        });
        if self.view_path
            && let Some(p) = self.picked_path()
        {
            egui::CollapsingHeader::new("Scattering path geometry (paths.dat)")
                .default_open(false)
                .show(ui, |ui| {
                    egui::Grid::new("path_geom")
                        .num_columns(5)
                        .striped(true)
                        .show(ui, |ui| {
                            ui.strong("atom");
                            ui.strong("ipot");
                            ui.strong("x");
                            ui.strong("y");
                            ui.strong("z");
                            ui.end_row();
                            for g in &p.geom {
                                ui.label(&g.label);
                                ui.monospace(format!("{}", g.ipot));
                                ui.monospace(format!("{:.4}", g.x));
                                ui.monospace(format!("{:.4}", g.y));
                                ui.monospace(format!("{:.4}", g.z));
                                ui.end_row();
                            }
                        });
                });
        }
    }

    /// Parse `feff_inp` into the cached cluster (`atoms`, `absorber`, `shells`,
    /// `legend`). Sets `error` and clears the cluster on a parse failure.
    fn parse_cluster(&mut self, feff_inp: &str) {
        self.error = None;
        self.legend.clear();
        self.atoms.clear();
        self.shells.clear();
        self.absorber = [0.0; 3];
        self.max_ipot = 0;
        let parsed = match FeffInp::parse(feff_inp) {
            Ok(p) => p,
            Err(e) => {
                self.error = Some(e.to_string());
                return;
            }
        };
        // Absorber (ipot 0) anchors the shell radii; default to the origin.
        if let Some(a) = parsed.atoms.iter().find(|a| a.ipot == 0) {
            self.absorber = [a.xyz[0] as f32, a.xyz[1] as f32, a.xyz[2] as f32];
        }

        // Legend: each ipot's first tag and its count, in ipot order.
        let mut kinds: BTreeMap<usize, (&str, usize)> = BTreeMap::new();
        for a in &parsed.atoms {
            kinds.entry(a.ipot).or_insert((&a.tag, 0)).1 += 1;
        }
        self.max_ipot = kinds.last_key_value().map_or(0, |(&ipot, _)| ipot);
        self.legend = kinds
            .into_iter()
            .map(|(ipot, (tag, count))| (ipot, tag.to_owned(), count))
            .collect();

        // Cache atoms with their distance from the absorber, then derive the
        // sorted unique shell radii (merging near-equal radii; ≤ 10 shells, as
        // the original limits the Shell # selector).
        let mut radii: Vec<f32> = Vec::new();
        for a in &parsed.atoms {
            let pos = [a.xyz[0] as f32, a.xyz[1] as f32, a.xyz[2] as f32];
            let (dx, dy, dz) = (
                pos[0] - self.absorber[0],
                pos[1] - self.absorber[1],
                pos[2] - self.absorber[2],
            );
            let r = (dx * dx + dy * dy + dz * dz).sqrt();
            self.atoms.push(ClusterAtom {
                pos,
                ipot: a.ipot,
                r,
            });
            if a.ipot != 0 {
                radii.push(r);
            }
        }
        self.shells = coordination_shells(&radii);
        self.shell_count = self.shells.len().max(1);
    }

    /// Parse the last run's `feffNNNN.dat` files into path geometries. Keeps
    /// `path_idx` in range.
    fn parse_paths(&mut self, run: Option<&Arc<RunSummary>>) {
        let files = run.into_iter().flat_map(|run| run.path_files());
        self.paths = files
            .map(|p| FeffDatFile::from_path(p).map_err(|e| e.to_string()))
            .collect();
        if self.path_idx >= self.paths.len() {
            self.path_idx = 0;
        }
        if self.paths.is_empty() {
            self.view_path = false;
        }
    }

    /// Rebuild the GPU scene from the cached cluster (with the active shell
    /// filter) plus the View Path overlay.
    fn build_scene(&mut self, render_state: &RenderState) {
        let root = self.scene.tree().root();
        self.scene.tree_mut().clear(root);
        if self.atoms.is_empty() {
            return;
        }

        // Shell radius cutoff (absorber is always drawn).
        let limit = if self.all_shells || self.shells.is_empty() {
            f32::MAX
        } else {
            let i = self.shell_count.clamp(1, self.shells.len()) - 1;
            self.shells[i] + SHELL_TOL
        };

        let (mut ax, mut ay, mut az, mut av) = (vec![], vec![], vec![], vec![]);
        let (mut nx, mut ny, mut nz, mut nv) = (vec![], vec![], vec![], vec![]);
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for atom in &self.atoms {
            if atom.ipot != 0 && atom.r > limit {
                continue;
            }
            expand_bounds(atom.pos, &mut lo, &mut hi);
            if atom.ipot == 0 {
                ax.push(atom.pos[0]);
                ay.push(atom.pos[1]);
                az.push(atom.pos[2]);
                av.push(0.0);
            } else {
                nx.push(atom.pos[0]);
                ny.push(atom.pos[1]);
                nz.push(atom.pos[2]);
                nv.push(atom.ipot as f64);
            }
        }

        let vmax = self.max_ipot.max(1) as f64;
        let cmap = || Colormap::new(ColormapName::Viridis, 0.0, vmax);
        if !nx.is_empty() {
            self.scene.add_item(
                Scatter3D::new()
                    .with_data(&nx, &ny, &nz, &nv)
                    .with_colormap(cmap())
                    .with_marker(PointMarker::Circle)
                    .with_size(self.point_size),
            );
        }
        if !ax.is_empty() {
            // The absorber, larger and as a diamond, to mark the cluster centre —
            // in its own colour: on the ipot colormap it sat at Viridis 0, the
            // dark purple that vanishes against the black scene background.
            let absorber_color = Colormap::from_colors(
                &[[0xff, 0xff, 0xff, 0xff], [0xff, 0xff, 0xff, 0xff]],
                0.0,
                1.0,
            )
            .unwrap_or_else(cmap);
            self.scene.add_item(
                Scatter3D::new()
                    .with_data(&ax, &ay, &az, &av)
                    .with_colormap(absorber_color)
                    .with_marker(PointMarker::Diamond)
                    .with_size(self.point_size * 1.8),
            );
        }

        // View Path: trace the selected path as a red dotted route (interpolated
        // points along each leg), a closed loop absorber → scatterers → absorber.
        if self.view_path
            && let Some(p) = self.picked_path()
        {
            let c = self.absorber;
            let mut route: Vec<[f32; 3]> = Vec::with_capacity(p.geom.len() + 2);
            route.push(c);
            for g in &p.geom {
                route.push([c[0] + g.x as f32, c[1] + g.y as f32, c[2] + g.z as f32]);
            }
            route.push(c);

            let (mut rx, mut ry, mut rz) = (vec![], vec![], vec![]);
            const STEPS: usize = 16;
            for seg in route.windows(2) {
                let (a, b) = (seg[0], seg[1]);
                for s in 0..STEPS {
                    let t = s as f32 / STEPS as f32;
                    let pt = [
                        a[0] + (b[0] - a[0]) * t,
                        a[1] + (b[1] - a[1]) * t,
                        a[2] + (b[2] - a[2]) * t,
                    ];
                    expand_bounds(pt, &mut lo, &mut hi);
                    rx.push(pt[0]);
                    ry.push(pt[1]);
                    rz.push(pt[2]);
                }
            }
            if let Some(red) = Colormap::from_colors(
                &[[0xd6, 0x27, 0x28, 0xff], [0xd6, 0x27, 0x28, 0xff]],
                0.0,
                1.0,
            ) {
                let vals = vec![0.5_f64; rx.len()];
                self.scene.add_item(
                    Scatter3D::new()
                        .with_data(&rx, &ry, &rz, &vals)
                        .with_colormap(red)
                        .with_marker(PointMarker::Circle)
                        .with_size((self.point_size * 0.45).max(2.0)),
                );
            }
        }

        // Pad bounds so markers near the hull are not clipped.
        let pad = 0.5;
        let bounds = (
            Vec3::new(lo[0] - pad, lo[1] - pad, lo[2] - pad),
            Vec3::new(hi[0] + pad, hi[1] + pad, hi[2] + pad),
        );
        self.scene.set_bounds(render_state, bounds);
    }
}

/// A `plot_sites` call's viewpoint and numbers, checked by
/// [`PlotSitesWindow::check_mcp`].
struct PlotSitesCall {
    face: Option<rsplot::CameraFace>,
    point_size: Option<f32>,
    shell_count: Option<usize>,
    path_idx: Option<usize>,
}

/// Grow `lo`/`hi` to include point `p`.
fn expand_bounds(p: [f32; 3], lo: &mut [f32; 3], hi: &mut [f32; 3]) {
    for d in 0..3 {
        lo[d] = lo[d].min(p[d]);
        hi[d] = hi[d].max(p[d]);
    }
}

/// Sorted unique coordination-shell radii from per-atom distances: radii closer
/// than [`SHELL_TOL`] merge into one shell, and the list is capped at 10 (the
/// original limits the Shell # selector to ten shells).
fn coordination_shells(radii: &[f32]) -> Vec<f32> {
    let mut sorted = radii.to_vec();
    sorted.sort_by(f32::total_cmp);
    let mut shells: Vec<f32> = Vec::new();
    for r in sorted {
        if shells.last().is_none_or(|&last| r - last > SHELL_TOL) {
            shells.push(r);
        }
    }
    shells.truncate(10);
    shells
}

/// The path's leg-atom labels joined as a route, e.g. `"Cu – O – Cu"`.
fn path_label(p: &FeffDatFile) -> String {
    p.geom
        .iter()
        .map(|g| g.label.as_str())
        .collect::<Vec<_>>()
        .join(" – ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use feffit::feffdat::GeomAtom;

    /// Sites given without an absorber keep the tab's when it is still a
    /// site, else take the first, as removing a site in the tab does.
    #[test]
    fn new_sites_keep_an_absorber_that_is_still_a_site() {
        let site = |e: &str, x: f64| serde_json::json!({"element": e, "x": x, "y": 0.0, "z": 0.0});
        let args =
            |v: serde_json::Value| -> crate::mcp::AtomsArgs { serde_json::from_value(v).unwrap() };
        let mut tab = AtomsTab::default();
        let mut inp = String::new();
        let three = serde_json::json!([site("Cu", 0.0), site("O", 0.5), site("Fe", 0.25)]);
        tab.apply_mcp(
            &args(serde_json::json!({"sites": three, "absorber": 2})),
            &mut inp,
        )
        .unwrap();
        tab.apply_mcp(
            &args(serde_json::json!({"sites": [site("Cu", 0.0), site("O", 0.5)]})),
            &mut inp,
        )
        .unwrap();
        assert_eq!(tab.absorber, 0);
        tab.apply_mcp(&args(serde_json::json!({"absorber": 1})), &mut inp)
            .unwrap();
        tab.apply_mcp(
            &args(serde_json::json!({"sites": [site("Cu", 0.0), site("Fe", 0.5)]})),
            &mut inp,
        )
        .unwrap();
        assert_eq!(tab.absorber, 1);
    }

    /// A lattice the cell fields could not hold is refused, the cell kept;
    /// one they hold but too small for the cluster fails to build.
    #[test]
    fn a_lattice_off_the_fields_is_refused() {
        let args =
            |v: serde_json::Value| -> crate::mcp::AtomsArgs { serde_json::from_value(v).unwrap() };
        let mut tab = AtomsTab::default();
        let mut inp = String::new();
        let a = tab.a;
        for v in [
            serde_json::json!({"a": 0.01}),
            serde_json::json!({"c": 0.0}),
            serde_json::json!({"gamma": 0.0}),
            serde_json::json!({"beta": 180.0}),
        ] {
            let e = tab.apply_mcp(&args(v.clone()), &mut inp).unwrap_err();
            assert!(e.contains("outside"), "{v}: {e}");
        }
        assert_eq!(tab.a, a);
        let e = tab
            .apply_mcp(
                &args(serde_json::json!({"a": 0.1, "b": 0.1, "c": 0.1})),
                &mut inp,
            )
            .unwrap_err();
        assert!(e.contains("cell is too small"), "{e}");
        tab.apply_mcp(
            &args(serde_json::json!({"a": 3.5, "b": 3.5, "c": 3.5, "gamma": 120.0})),
            &mut inp,
        )
        .unwrap();
        assert_eq!((tab.a, tab.gamma), (3.5, 120.0));
    }

    /// A run refused before it starts keeps the backend the tab had.
    #[test]
    fn a_refused_run_keeps_the_backend() {
        let mut tab = FeffTab::default();
        let e = tab.mcp_start(Some("feff8l"), "  ", None).unwrap_err();
        assert!(e.starts_with("feff.inp is empty"), "{e}");
        assert!(tab.backend == BackendSel::Feff10);
    }

    #[test]
    fn a_feff_inp_that_is_not_read_or_saved_is_told() {
        let dir = std::env::temp_dir().join(format!("xafsview_feffinp_{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("feff.inp");
        assert_eq!(
            save_feff_inp(&path, "TITLE Cu\n"),
            Ok(format!("Saved {}.", path.display()))
        );
        let mut text = String::new();
        load_feff_inp(&path, &mut text).unwrap();
        let absent = dir.join("absent/feff.inp");
        let e = save_feff_inp(&absent, "TITLE Ag\n").unwrap_err();
        let not = |what: &str| format!("Did not {what} {}: ", absent.display());
        assert!(e.starts_with(&not("save")), "{e}");
        let e = load_feff_inp(&absent, &mut text).unwrap_err();
        assert!(e.starts_with(&not("load")), "{e}");
        assert_eq!(text, "TITLE Cu\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn coordination_shells_merge_near_equal_and_cap() {
        // Three near-equal radii (within SHELL_TOL) collapse to one shell each;
        // distinct radii stay separate; the merged radius is the first seen.
        let shells = coordination_shells(&[2.55, 2.56, 2.54, 3.61, 3.62, 4.42]);
        assert_eq!(shells.len(), 3);
        assert!((shells[0] - 2.54).abs() < 1e-6, "{shells:?}");
        assert!((shells[1] - 3.61).abs() < 1e-6, "{shells:?}");
        assert!((shells[2] - 4.42).abs() < 1e-6, "{shells:?}");

        // More than ten distinct shells are capped at ten.
        let many: Vec<f32> = (0..20).map(|i| i as f32).collect();
        assert_eq!(coordination_shells(&many).len(), 10);

        // No atoms → no shells.
        assert!(coordination_shells(&[]).is_empty());
    }

    #[test]
    fn path_label_joins_leg_atoms() {
        let mut f = FeffDatFile::default();
        let leg = |label: &str| GeomAtom {
            label: label.to_owned(),
            iz: 0,
            ipot: 0,
            mass: 0.0,
            x: 0.0,
            y: 0.0,
            z: 0.0,
        };
        f.geom = vec![leg("Cu"), leg("O"), leg("Cu")];
        assert_eq!(path_label(&f), "Cu – O – Cu");
    }

    #[test]
    fn bundled_feff8l_bindir_resolves_vendored_assets() {
        // A dev checkout (via CARGO_MANIFEST_DIR), or CI with FEFF8L_DIR set,
        // must resolve to a directory that actually holds feff8l_pot.
        let dir = bundled_feff8l_bindir().expect("feff8l bin dir should resolve");
        let probe = format!("feff8l_pot{}", std::env::consts::EXE_SUFFIX);
        assert!(dir.join(&probe).is_file(), "resolved {dir:?} lacks {probe}");
    }
}
