//! Autobk-tab reduction controls: the edge and background-spline parameters
//! over the FT and back-FT ones, plus the graph selector.
//! [`ReductionUi`] holds the editable values and
//! renders the parameter grid; the app turns its
//! [`pre_params`](ReductionUi::pre_params) /
//! [`autobk_params`](ReductionUi::autobk_params) / [`ft_params`](ReductionUi::ft_params)
//! into engine calls via `feffit::xasdata::reduce`, and reads [`graph`](ReductionUi::graph)
//! to decide what to plot. The Title / Data File / Theory rows and the
//! Open / Start / Edit button cluster live in the app (they need session
//! and file-dialog access).

use eframe::egui;
use feffit::xasdata::{
    AutobkParams, FtParams, PreEdgeParams, ReduceParams, Window, XasGroup, XftrParams,
};

use crate::calc_ui::check_change;
use crate::group_remap::GroupRemap;

/// Which reduction stage to display on the plot.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GraphType {
    /// `XMU + BKG`: raw `mu(E)` with the AUTOBK background overlaid.
    MuBkg,
    /// `*K.CHI`: k-weighted EXAFS `kʷ·χ(k)`.
    KChi,
    /// `*R.CHI`: magnitude of the Fourier transform `|χ(R)|`.
    ChiR,
    /// `*Q.CHI`: Fourier-filtered EXAFS `Re[χ(q)]` from the R-windowed reverse
    /// FT, overlaid on the original `kʷ·χ(k)` for comparison.
    ChiQ,
    /// `XMU' + XMU''`: first and second derivative of `mu(E)`.
    MuDeriv,
    /// `BKG(E)'`: first derivative of the background `μ0(E)`.
    BkgEDeriv,
    /// `BKG(k)'`: first derivative of the k-space background (`μ0−μ`) in `k`.
    BkgKDeriv,
    /// `XMU' + BKG(E)'`: `mu'(E)` and the background derivative `μ0'(E)` overlaid.
    MuBkgEDeriv,
    /// `BKG(E)''`: second derivative of the background `μ0(E)`.
    BkgEDeriv2,
    /// `Normalize`: edge-step normalized (flattened) `mu(E)`.
    Norm,
}

impl GraphType {
    /// All graph types, in the original XAFSView "Graph type" order.
    pub const ALL: [GraphType; 10] = [
        GraphType::MuBkg,
        GraphType::KChi,
        GraphType::ChiR,
        GraphType::ChiQ,
        GraphType::MuDeriv,
        GraphType::BkgEDeriv,
        GraphType::BkgKDeriv,
        GraphType::MuBkgEDeriv,
        GraphType::BkgEDeriv2,
        GraphType::Norm,
    ];

    /// Whether this graph's x axis is energy (eV) — the spaces where a plot
    /// click can seed the Edit-μ(E) energy fields.
    pub fn x_is_energy(self) -> bool {
        !matches!(
            self,
            GraphType::KChi | GraphType::ChiR | GraphType::ChiQ | GraphType::BkgKDeriv
        )
    }

    /// Short menu label (matches the original's "Graph type" radio text).
    pub fn label(self) -> &'static str {
        match self {
            GraphType::MuBkg => "XMU + BKG",
            GraphType::KChi => "*K.CHI",
            GraphType::ChiR => "*R.CHI",
            GraphType::ChiQ => "*Q.CHI",
            GraphType::MuDeriv => "XMU' + XMU''",
            GraphType::BkgEDeriv => "BKG(E)'",
            GraphType::BkgKDeriv => "BKG(k)'",
            GraphType::MuBkgEDeriv => "XMU' + BKG(E)'",
            GraphType::BkgEDeriv2 => "BKG(E)''",
            GraphType::Norm => "Normalize",
        }
    }
}

/// A χ(k) standard (a FEFF `chi.dat`, or the one a group was reduced with)
/// constraining the background fit via autobk's `k_std`/`chi_std` — the
/// original "Theory" field.
pub struct TheoryStd {
    /// What the Theory row shows: the file's name.
    pub name: String,
    /// k grid of the standard.
    pub k: Vec<f64>,
    /// χ values of the standard.
    pub chi: Vec<f64>,
}

/// Editable reduction parameters plus the active graph type and the optional
/// theory standard.
pub struct ReductionUi {
    /// Let `pre_edge`/`autobk` find E0 automatically.
    pub e0_auto: bool,
    /// Manual E0 (eV), used when `e0_auto` is off.
    pub e0: f64,
    /// Let `pre_edge` fit the edge step; when off, `step` is used.
    pub step_auto: bool,
    /// Fixed edge step, used when `step_auto` is off.
    pub step: f64,
    /// AUTOBK `Rbkg` (Å).
    pub rbkg: f64,
    /// The k range, k-weight, taper and window AUTOBK fits its spline over,
    /// apart from the FT's so moving the FT window leaves χ(k) as it is.
    pub spl_kmin: f64,
    pub spl_kmax: f64,
    pub spl_kweight: i32,
    pub spl_dk: f64,
    pub spl_window: Window,
    /// k-weight for the forward FT and the kʷ·χ(k) plot.
    pub kweight: i32,
    /// FT window lower bound (Å⁻¹).
    pub kmin: f64,
    /// FT window upper bound (Å⁻¹).
    pub kmax: f64,
    /// FT window taper width (Å⁻¹).
    pub dk: f64,
    /// Forward-FT window function.
    pub window: Window,
    /// Reverse-FT R-window lower bound (Å) — the back-transform peak selection
    /// for the Fourier-filtered χ(q).
    pub rmin: f64,
    /// Reverse-FT R-window upper bound (Å).
    pub rmax: f64,
    /// Reverse-FT R-window taper width (Å).
    pub dr: f64,
    /// Reverse-FT R-window function.
    pub rwindow: Window,
    /// Low-energy spline clamp weight.
    pub clamp_lo: f64,
    /// High-energy spline clamp weight.
    pub clamp_hi: f64,
    /// Data points the clamps hold at each end of the spline.
    pub nclamp: usize,
    /// Active graph type.
    pub graph: GraphType,
    /// When set, draw a draggable FT-window band on the kʷ·χ(k) (kmin/kmax) and
    /// |χ(R)| (rmin/rmax) graphs so the range can be set on the graph. Off by
    /// default; the Feffit tab carries the same toggle.
    pub show_range: bool,
    /// Let `pre_edge` auto-determine the pre-edge / normalization ranges; when
    /// off, the `pre1`/`pre2`/`norm1`/`norm2` values below are used.
    pub pre_norm_auto: bool,
    /// Pre-edge fit lower bound (eV, relative to E0) — original "Pre1".
    pub pre1: f64,
    /// Pre-edge fit upper bound (eV, relative to E0) — original "Pre2".
    pub pre2: f64,
    /// Normalization fit lower bound (eV, relative to E0) — original "Nor1".
    pub norm1: f64,
    /// Normalization fit upper bound (eV, relative to E0) — original "Nor2".
    pub norm2: f64,
    /// Post-edge normalization polynomial order (0=constant … 3=cubic), used
    /// when `pre_norm_auto` is off. XAFSView's normalization is quadratic (2);
    /// the auto rule picks 1 for a <300 eV norm window, which underestimates the
    /// edge step by ~1.6% on the KSW Mn data — exposing this lets the user match.
    pub nnorm: usize,
    /// Optional theoretical χ(k) standard constraining the background fit.
    pub theory: Option<TheoryStd>,
    /// The name typed into the "Output file" field (original Autobk "Output
    /// file" field) and the group it was typed for: Autobk Start on that group
    /// alone writes χ(k) to `<stem>k.chi` and χ(R) to `<stem>r.chi`.
    typed_output: Option<(usize, String)>,
    /// The group and parameter record [`follow_group`](Self::follow_group)
    /// last saw.
    followed: Option<(usize, Option<ReduceParams>)>,
    /// The fields' settings when they last took a group's record, or their
    /// starting ones. Fields unlike it hold settings no group was reduced
    /// with yet.
    loaded: ReduceParams,
}

/// The ranges of the fields, which an MCP call is held to as well; those of the
/// k- and R-window also bound a band drag on the graph.
const STEP_RANGE: std::ops::RangeInclusive<f64> = 1e-6..=f64::MAX;
const RBKG_RANGE: std::ops::RangeInclusive<f64> = 0.2..=2.5;
const NNORM_RANGE: std::ops::RangeInclusive<usize> = 0..=3;
const NCLAMP_RANGE: std::ops::RangeInclusive<usize> = 0..=20;
const KWEIGHT_RANGE: std::ops::RangeInclusive<i32> = 0..=3;
const DK_RANGE: std::ops::RangeInclusive<f64> = 0.0..=3.0;
const DR_RANGE: std::ops::RangeInclusive<f64> = 0.0..=2.0;
const KMIN_RANGE: std::ops::RangeInclusive<f64> = 0.0..=6.0;
const KMAX_RANGE: std::ops::RangeInclusive<f64> = 5.0..=20.0;
/// The spline runs to the end of the data, which an Athena project often
/// puts past the FT's 20 Å⁻¹.
const SPLINE_KMAX_RANGE: std::ops::RangeInclusive<f64> = 5.0..=30.0;
const R_RANGE: std::ops::RangeInclusive<f64> = 0.0..=8.0;

impl Default for ReductionUi {
    fn default() -> Self {
        let mut ui = Self {
            e0_auto: true,
            e0: 0.0,
            step_auto: true,
            step: 1.0,
            rbkg: 1.0,
            // The values the spline shared with the FT before it had its own.
            spl_kmin: 2.0,
            spl_kmax: 14.0,
            spl_kweight: 2,
            spl_dk: 1.0,
            spl_window: Window::Hanning,
            kweight: 2,
            kmin: 2.0,
            kmax: 14.0,
            dk: 1.0,
            window: Window::Hanning,
            rmin: 1.0,
            rmax: 3.0,
            dr: 0.2,
            rwindow: Window::Hanning,
            clamp_lo: 0.0,
            clamp_hi: 1.0,
            nclamp: AutobkParams::default().nclamp,
            graph: GraphType::MuBkg,
            show_range: false,
            pre_norm_auto: true,
            // Manual-range fallbacks default to the original XAFSView pre-edge /
            // normalization windows (Pre1/Pre2/Nor1/Nor2 = -200/-50/150/400), so
            // unchecking "auto" reproduces the XAFSView edge step (~1.1% of the
            // UWXAFS value on the KSW Mn data) instead of needing a manual retype.
            pre1: -200.0,
            pre2: -50.0,
            norm1: 150.0,
            norm2: 400.0,
            nnorm: 2,
            theory: None,
            typed_output: None,
            followed: None,
            // Set below to what the fields above make.
            loaded: ReduceParams {
                pre: PreEdgeParams::default(),
                autobk: AutobkParams::default(),
                ft: FtParams::default(),
                xftr: XftrParams::default(),
            },
        };
        ui.loaded = ui.reduce_params();
        ui
    }
}

impl ReductionUi {
    /// The values an MCP `set_params` call gives, held to their fields' ranges;
    /// the fields stay as they are.
    pub fn check_mcp(&self, a: &crate::mcp::AutobkPatch) -> Result<(), String> {
        if let Some(v) = a.edge_step
            && v != self.step
            && !STEP_RANGE.contains(&v)
        {
            return Err(format!(
                "edge_step {v} must be at least {}",
                STEP_RANGE.start()
            ));
        }
        for (name, v, now, range) in [
            ("rbkg", a.rbkg, self.rbkg, RBKG_RANGE),
            ("kmin", a.kmin, self.kmin, KMIN_RANGE),
            ("kmax", a.kmax, self.kmax, KMAX_RANGE),
            ("dk", a.dk, self.dk, DK_RANGE),
            ("rmin", a.rmin, self.rmin, R_RANGE),
            ("rmax", a.rmax, self.rmax, R_RANGE),
            ("dr", a.dr, self.dr, DR_RANGE),
            ("spline_kmin", a.spline_kmin, self.spl_kmin, KMIN_RANGE),
            (
                "spline_kmax",
                a.spline_kmax,
                self.spl_kmax,
                SPLINE_KMAX_RANGE,
            ),
            ("spline_dk", a.spline_dk, self.spl_dk, DK_RANGE),
        ] {
            check_change(v, now, range, name)?;
        }
        check_change(a.kweight, self.kweight, KWEIGHT_RANGE, "kweight")?;
        check_change(
            a.spline_kweight,
            self.spl_kweight,
            KWEIGHT_RANGE,
            "spline_kweight",
        )?;
        check_change(a.nclamp, self.nclamp, NCLAMP_RANGE, "nclamp")?;
        check_change(a.nnorm, self.nnorm, NNORM_RANGE, "nnorm")
    }

    /// Apply a band drag on the k (kmin/kmax) or R (rmin/rmax) graph, held to the
    /// ranges of those fields (see [`crate::plot::dragged_window`]). Returns
    /// whether the window changed.
    pub fn set_range_window(&mut self, a: f64, b: f64) -> bool {
        let (lo, hi, lo_range, hi_range) = match self.graph {
            GraphType::KChi => (&mut self.kmin, &mut self.kmax, KMIN_RANGE, KMAX_RANGE),
            GraphType::ChiR => (&mut self.rmin, &mut self.rmax, R_RANGE, R_RANGE),
            _ => return false,
        };
        match crate::plot::dragged_window(a, b, lo_range, hi_range) {
            Some((l, h)) => {
                *lo = l;
                *hi = h;
                true
            }
            None => false,
        }
    }

    /// The χ-file stem for group `idx` run alone: the name typed for it, else
    /// `stem`, its own among the session's groups.
    pub fn output_stem(&self, idx: usize, stem: &str) -> String {
        self.typed_output
            .as_ref()
            .filter(|(i, _)| *i == idx)
            .and_then(|(_, name)| std::path::Path::new(name.trim()).file_stem())
            .map(|s| s.to_string_lossy().trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| stem.to_owned())
    }

    /// The "Output file" field for the current group, given with its own stem:
    /// the name typed for it, else that stem's. A name typed for another group
    /// is dropped.
    pub fn output_file_ui(
        &mut self,
        ui: &mut egui::Ui,
        current: Option<(usize, &str)>,
    ) -> egui::Response {
        self.typed_output
            .take_if(|(i, _)| current.is_none_or(|(c, _)| *i != c));
        let mut text = match (&self.typed_output, current) {
            (Some((_, name)), _) => name.clone(),
            (None, Some((_, stem))) => format!("{stem}.chi"),
            (None, None) => String::new(),
        };
        let r = ui.add(
            egui::TextEdit::singleline(&mut text)
                .hint_text("(auto)")
                .desired_width(ui.available_width()),
        );
        if r.changed() {
            self.typed_output = current.map(|(i, _)| (i, text));
        }
        r
    }

    /// Follow a change to the session's group list.
    pub fn remap_groups(&mut self, remap: GroupRemap) {
        self.typed_output = self
            .typed_output
            .take()
            .and_then(|(i, name)| Some((remap.index(i)?, name)));
    }

    /// Pre-edge parameters for this selection.
    pub fn pre_params(&self) -> PreEdgeParams {
        let mut p = PreEdgeParams::default();
        if !self.e0_auto {
            p.e0 = Some(self.e0);
        }
        if !self.step_auto {
            p.step = Some(self.step);
        }
        if !self.pre_norm_auto {
            p.pre1 = Some(self.pre1);
            p.pre2 = Some(self.pre2);
            p.norm1 = Some(self.norm1);
            p.norm2 = Some(self.norm2);
            p.nnorm = Some(self.nnorm);
        }
        p
    }

    /// AUTOBK parameters for this selection, including the theory standard (the
    /// `k_std`/`chi_std` background constraint) when one is loaded.
    pub fn autobk_params(&self) -> AutobkParams {
        AutobkParams {
            rbkg: self.rbkg,
            ek0: (!self.e0_auto).then_some(self.e0),
            kmin: self.spl_kmin,
            kmax: Some(self.spl_kmax),
            kweight: self.spl_kweight,
            dk: self.spl_dk,
            win: self.spl_window,
            nclamp: self.nclamp,
            clamp_lo: self.clamp_lo,
            clamp_hi: self.clamp_hi,
            k_std: self.theory.as_ref().map(|t| t.k.clone()),
            chi_std: self.theory.as_ref().map(|t| t.chi.clone()),
            ..AutobkParams::default()
        }
    }

    /// Everything a reduction runs with.
    pub fn reduce_params(&self) -> ReduceParams {
        ReduceParams {
            pre: self.pre_params(),
            autobk: self.autobk_params(),
            ft: self.ft_params(),
            xftr: self.xftr_params(),
        }
    }

    /// Show `p` in the fields, so that [`reduce_params`](Self::reduce_params)
    /// gives it back.
    pub fn load(&mut self, p: &ReduceParams) {
        self.theory = match (&p.autobk.k_std, &p.autobk.chi_std) {
            (Some(k), Some(chi)) => match self.theory.take() {
                Some(t) if t.k == *k && t.chi == *chi => Some(t),
                _ => Some(TheoryStd {
                    name: "(the group's standard)".to_owned(),
                    k: k.clone(),
                    chi: chi.clone(),
                }),
            },
            _ => None,
        };
        self.e0_auto = p.pre.e0.is_none();
        if let Some(e0) = p.pre.e0 {
            self.e0 = e0;
        }
        self.step_auto = p.pre.step.is_none();
        if let Some(step) = p.pre.step {
            self.step = step;
        }
        let ranges = [p.pre.pre1, p.pre.pre2, p.pre.norm1, p.pre.norm2];
        self.pre_norm_auto = ranges.iter().all(Option::is_none);
        for (field, value) in [
            (&mut self.pre1, p.pre.pre1),
            (&mut self.pre2, p.pre.pre2),
            (&mut self.norm1, p.pre.norm1),
            (&mut self.norm2, p.pre.norm2),
        ] {
            if let Some(v) = value {
                *field = v;
            }
        }
        if let Some(n) = p.pre.nnorm {
            self.nnorm = n;
        }
        self.rbkg = p.autobk.rbkg;
        self.spl_kmin = p.autobk.kmin;
        if let Some(kmax) = p.autobk.kmax {
            self.spl_kmax = kmax;
        }
        self.spl_kweight = p.autobk.kweight;
        self.spl_dk = p.autobk.dk;
        self.spl_window = p.autobk.win;
        self.nclamp = p.autobk.nclamp;
        self.clamp_lo = p.autobk.clamp_lo;
        self.clamp_hi = p.autobk.clamp_hi;
        self.kmin = p.ft.kmin;
        self.kmax = p.ft.kmax;
        self.kweight = p.ft.kweight;
        self.dk = p.ft.dk;
        self.window = p.ft.window;
        self.rmin = p.xftr.rmin;
        self.rmax = p.xftr.rmax;
        self.dr = p.xftr.dr;
        self.rwindow = p.xftr.window;
    }

    /// Show the settings the current group's graphs were made with, whenever
    /// the current group or its record changes. A group without a record
    /// leaves the fields as they are, and so do fields holding settings no
    /// group was reduced with yet (an edit the live preview did not run, such
    /// as one over MCP), until a run records them.
    pub fn follow_group(&mut self, current: Option<(usize, &XasGroup)>) {
        let Some((idx, g)) = current else {
            self.followed = None;
            return;
        };
        if self
            .followed
            .as_ref()
            .is_some_and(|(i, rec)| *i == idx && rec.as_ref() == g.reduced_with.as_ref())
        {
            return;
        }
        if let Some(p) = &g.reduced_with {
            let fields = self.reduce_params();
            let unapplied = self.loaded != fields;
            if !unapplied || fields == *p {
                self.load(p);
                // What the fields show of `p`: a setting they have no field
                // for must not read as an edit.
                self.loaded = self.reduce_params();
            }
        }
        self.followed = Some((idx, g.reduced_with.clone()));
    }

    /// Forward-FT parameters for the χ(R) plot.
    pub fn ft_params(&self) -> FtParams {
        FtParams {
            kmin: self.kmin,
            kmax: self.kmax,
            kweight: self.kweight,
            dk: self.dk,
            window: self.window,
            ..FtParams::default()
        }
    }

    /// Reverse-FT parameters for the Fourier-filtered χ(q) plot. `qmax_out`
    /// follows larch's `kmax + 2`.
    pub fn xftr_params(&self) -> XftrParams {
        XftrParams {
            rmin: self.rmin,
            rmax: self.rmax,
            dr: self.dr,
            window: self.rwindow,
            qmax_out: self.kmax + 2.0,
            ..XftrParams::default()
        }
    }

    /// Leaving "auto": start the manual E0 at the value the reduction found for
    /// the current group (`detected_e0`), not at whatever the field last held
    /// (0.0 on a fresh session), so the next Run does not silently fit with
    /// E0 = 0. A group without a detected E0 keeps the field as is.
    fn seed_manual_e0(&mut self, detected_e0: Option<f64>) {
        if !self.e0_auto
            && let Some(e0) = detected_e0
        {
            self.e0 = e0;
        }
    }

    /// Leaving "auto" for the edge step: start the fixed step at the one the
    /// reduction fitted for the current group, as [`seed_manual_e0`] does.
    ///
    /// [`seed_manual_e0`]: Self::seed_manual_e0
    fn seed_manual_step(&mut self, fitted: Option<f64>) {
        if !self.step_auto
            && let Some(step) = fitted
        {
            self.step = step;
        }
    }

    /// Leaving "auto pre/norm": start the manual ranges (and Nnorm) at the
    /// values the reduction resolved for the current group, not at whatever the
    /// fields last held, so the first manual Run reproduces the auto result and
    /// the user edits from there. Values the group has not recorded stay as is.
    fn seed_manual_ranges(&mut self, found: Option<&feffit::xasdata::XasGroup>) {
        if self.pre_norm_auto {
            return;
        }
        let Some(g) = found else {
            return;
        };
        for (field, value) in [
            (&mut self.pre1, g.pre1),
            (&mut self.pre2, g.pre2),
            (&mut self.norm1, g.norm1),
            (&mut self.norm2, g.norm2),
        ] {
            if let Some(v) = value {
                *field = v;
            }
        }
        if let Some(n) = g.nnorm {
            self.nnorm = n;
        }
    }

    /// Render the "Autobk parameters" grid plus the graph-type selector,
    /// mirroring the original 3-column layout. `found` is the current group as
    /// the reduction left it: its E0, pre/norm ranges and Nnorm are shown in the
    /// disabled fields while the matching "auto" is on, and copied into the
    /// manual fields when that "auto" is unchecked.
    /// The returned [`ControlsChange`] reports whether a reduction parameter's
    /// edit just finished (`refit`, re-run Autobk) and/or only the graph type
    /// changed (`replot`, a cheap re-render).
    pub fn controls(
        &mut self,
        ui: &mut egui::Ui,
        found: Option<&feffit::xasdata::XasGroup>,
    ) -> ControlsChange {
        let mut change = ControlsChange::default();
        let detected_e0 = found.and_then(|g| g.e0);
        rsplot::widget::form::group(ui, |ui| {
            ui.strong("Autobk parameters");
            if let Some(g) = found {
                use feffit::xasdata::DataType;
                match (g.data_type, g.normalized) {
                    (DataType::Mu, false) => {}
                    (DataType::Xanes, false) => {
                        ui.weak("XANES: normalized only, no background (Tools ▸ Data type)");
                    }
                    (_, true) => {
                        ui.weak(
                            "Normalized already: no pre-edge line, edge step 1 \
                             (Tools ▸ Data type)",
                        );
                    }
                }
            }
            ui.horizontal_top(|ui| {
                // column 1: edge energy + pre-edge / normalization ranges
                egui::Grid::new("autobk_col1")
                    .num_columns(2)
                    .min_col_width(crate::widgets::NUM_FIELD_W)
                    .spacing([6.0, 4.0])
                    .show(ui, |ui| {
                        crate::widgets::uniform_num_fields(ui);
                        let name = ui
                            .add(egui::Label::new("Eo").sense(egui::Sense::click()))
                            .on_hover_text("Right-click: set E0 as Athena does");
                        let mut menus = vec![name];
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut self.e0_auto, "auto").changed() {
                                self.seed_manual_e0(detected_e0);
                                change.refit = true;
                            }
                            if self.e0_auto {
                                // Read-only: the value the reduction found.
                                let mut shown = detected_e0.unwrap_or(self.e0);
                                ui.add_enabled(
                                    false,
                                    egui::DragValue::new(&mut shown).speed(0.1).suffix(" eV"),
                                );
                            } else {
                                let r = ui.add(
                                    egui::DragValue::new(&mut self.e0).speed(0.1).suffix(" eV"),
                                );
                                change.refit |= r.drag_stopped() || r.lost_focus();
                                menus.push(r);
                            }
                        });
                        for r in menus {
                            r.context_menu(|ui| {
                                for m in crate::e0_ui::Method::ALL {
                                    if ui.button(format!("Set E0 to {}", m.label())).clicked() {
                                        change.set_e0 = Some(m);
                                        ui.close();
                                    }
                                }
                            });
                        }
                        ui.end_row();

                        let fitted_step = found.and_then(|g| g.edge_step);
                        let name = ui.label("step");
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut self.step_auto, "auto").changed() {
                                self.seed_manual_step(fitted_step);
                                change.refit = true;
                            }
                            if self.step_auto {
                                let mut shown = fitted_step.unwrap_or(self.step);
                                ui.add_enabled(
                                    false,
                                    egui::DragValue::new(&mut shown).speed(0.001),
                                )
                                .labelled_by(name.id);
                            } else {
                                let r = ui
                                    .add(
                                        crate::widgets::bounded(&mut self.step, STEP_RANGE)
                                            .speed(0.001),
                                    )
                                    .labelled_by(name.id);
                                change.refit |= r.drag_stopped() || r.lost_focus();
                            }
                        });
                        ui.end_row();

                        let name = ui.label("Rbkg");
                        let r = ui
                            .add(
                                crate::widgets::bounded(&mut self.rbkg, RBKG_RANGE)
                                    .speed(0.01)
                                    .suffix(" Å"),
                            )
                            .labelled_by(name.id);
                        change.refit |= r.drag_stopped() || r.lost_focus();
                        ui.end_row();

                        ui.label("ranges");
                        if ui
                            .checkbox(&mut self.pre_norm_auto, "auto pre/norm")
                            .changed()
                        {
                            self.seed_manual_ranges(found);
                            change.refit = true;
                        }
                        ui.end_row();

                        // While "auto" is on the disabled fields show the ranges
                        // the reduction resolved for this group (not the manual
                        // values, which would be stale); without a reduction yet
                        // they fall back to the manual values.
                        let manual = !self.pre_norm_auto;
                        for (label, value, resolved) in [
                            ("Pre1", &mut self.pre1, found.and_then(|g| g.pre1)),
                            ("Pre2", &mut self.pre2, found.and_then(|g| g.pre2)),
                            ("Nor1", &mut self.norm1, found.and_then(|g| g.norm1)),
                            ("Nor2", &mut self.norm2, found.and_then(|g| g.norm2)),
                        ] {
                            let name = ui.label(label);
                            if manual {
                                let r = ui
                                    .add(egui::DragValue::new(value).speed(1.0).suffix(" eV"))
                                    .labelled_by(name.id);
                                change.refit |= r.drag_stopped() || r.lost_focus();
                            } else {
                                let mut shown = resolved.unwrap_or(*value);
                                ui.add_enabled(
                                    false,
                                    egui::DragValue::new(&mut shown).speed(1.0).suffix(" eV"),
                                )
                                .labelled_by(name.id);
                            }
                            ui.end_row();
                        }

                        let name = ui.label("Nnorm");
                        let hover = "post-edge normalization order (0=const … 3=cubic); \
                                     XAFSView uses 2";
                        if manual {
                            let r = ui
                                .add(crate::widgets::bounded(&mut self.nnorm, NNORM_RANGE))
                                .labelled_by(name.id)
                                .on_hover_text(hover);
                            change.refit |= r.drag_stopped() || r.lost_focus();
                        } else {
                            let mut shown = found.and_then(|g| g.nnorm).unwrap_or(self.nnorm);
                            ui.add_enabled(false, crate::widgets::bounded(&mut shown, NNORM_RANGE))
                                .labelled_by(name.id)
                                .on_hover_text(hover);
                        }
                        ui.end_row();
                    });

                // A `ui.separator()` here is a vertical divider, and inside
                // `horizontal_top` (whose initial height is the full available
                // height, unlike `ui.horizontal`'s one-row height) it grabs the
                // whole panel height — inflating this group so the Autobk action
                // buttons below it are pushed past the scroll fold. Plain spacing
                // keeps the columns at their natural (content) height.
                ui.add_space(16.0);
                // column 2: the background spline's k range, weight, window
                // and clamps
                egui::Grid::new("autobk_col2")
                    .num_columns(2)
                    .min_col_width(crate::widgets::NUM_FIELD_W)
                    .spacing([6.0, 4.0])
                    .show(ui, |ui| {
                        crate::widgets::uniform_num_fields(ui);
                        ui.label("");
                        ui.strong("Spline");
                        ui.end_row();
                        for (label, value, speed, range) in [
                            ("spline kmin", &mut self.spl_kmin, 0.1, KMIN_RANGE),
                            ("spline kmax", &mut self.spl_kmax, 0.1, SPLINE_KMAX_RANGE),
                            ("spline dk", &mut self.spl_dk, 0.1, DK_RANGE),
                        ] {
                            let name = ui.label(label);
                            let r = ui
                                .add(crate::widgets::bounded(value, range).speed(speed))
                                .labelled_by(name.id);
                            change.refit |= r.drag_stopped() || r.lost_focus();
                            ui.end_row();
                        }
                        let name = ui.label("spline kweight");
                        let r = ui
                            .add(crate::widgets::bounded(
                                &mut self.spl_kweight,
                                KWEIGHT_RANGE,
                            ))
                            .labelled_by(name.id);
                        change.refit |= r.drag_stopped() || r.lost_focus();
                        ui.end_row();
                        let name = ui.label("spline window");
                        change.refit |=
                            window_combo(ui, "autobk_spline_window", &mut self.spl_window, name.id);
                        ui.end_row();
                        for (label, value) in [
                            ("clamp lo", &mut self.clamp_lo),
                            ("clamp hi", &mut self.clamp_hi),
                        ] {
                            let name = ui.label(label);
                            let r = ui
                                .add(crate::widgets::bounded(value, 0.0..=50.0).speed(0.5))
                                .labelled_by(name.id);
                            change.refit |= r.drag_stopped() || r.lost_focus();
                            ui.end_row();
                        }
                        let name = ui.label("nclamp");
                        let r = ui
                            .add(crate::widgets::bounded(&mut self.nclamp, NCLAMP_RANGE))
                            .labelled_by(name.id)
                            .on_hover_text("data points each clamp holds; Athena uses 5");
                        change.refit |= r.drag_stopped() || r.lost_focus();
                        ui.end_row();
                    });
            });
            // The FT columns go on a second row: four side by side are wider
            // than the panel.
            ui.add_space(8.0);
            ui.horizontal_top(|ui| {
                // column 3: the forward FT's k-window
                egui::Grid::new("autobk_col3")
                    .num_columns(2)
                    .min_col_width(crate::widgets::NUM_FIELD_W)
                    .spacing([6.0, 4.0])
                    .show(ui, |ui| {
                        crate::widgets::uniform_num_fields(ui);
                        ui.label("");
                        ui.strong("FT");
                        ui.end_row();
                        for (label, value, speed, range) in [
                            ("kmin", &mut self.kmin, 0.1, KMIN_RANGE),
                            ("kmax", &mut self.kmax, 0.1, KMAX_RANGE),
                            ("dk", &mut self.dk, 0.1, DK_RANGE),
                        ] {
                            let name = ui.label(label);
                            let r = ui
                                .add(crate::widgets::bounded(value, range).speed(speed))
                                .labelled_by(name.id);
                            change.refit |= r.drag_stopped() || r.lost_focus();
                            ui.end_row();
                        }
                        let name = ui.label("kweight");
                        let r = ui
                            .add(crate::widgets::bounded(&mut self.kweight, KWEIGHT_RANGE))
                            .labelled_by(name.id);
                        change.refit |= r.drag_stopped() || r.lost_focus();
                        ui.end_row();
                        let name = ui.label("Window");
                        change.refit |=
                            window_combo(ui, "autobk_window", &mut self.window, name.id);
                        ui.end_row();
                    });

                ui.add_space(16.0);
                // column 4: the reverse-FT R-window (the back-transform peak
                // selection for the *Q.CHI graph; also the band draggable on
                // *R.CHI). The graph-type / k-R-range display controls are in
                // the Autobk tab's "Graph" box.
                egui::Grid::new("autobk_col4")
                    .num_columns(2)
                    .min_col_width(crate::widgets::NUM_FIELD_W)
                    .spacing([6.0, 4.0])
                    .show(ui, |ui| {
                        crate::widgets::uniform_num_fields(ui);
                        ui.label("");
                        ui.strong("Back FT");
                        ui.end_row();
                        for (label, value, speed, range) in [
                            ("rmin", &mut self.rmin, 0.05, R_RANGE),
                            ("rmax", &mut self.rmax, 0.05, R_RANGE),
                            ("dr", &mut self.dr, 0.05, DR_RANGE),
                        ] {
                            let name = ui.label(label);
                            let r = ui
                                .add(
                                    crate::widgets::bounded(value, range)
                                        .speed(speed)
                                        .suffix(" Å"),
                                )
                                .labelled_by(name.id);
                            change.refit |= r.drag_stopped() || r.lost_focus();
                            ui.end_row();
                        }
                        let name = ui.label("R window");
                        change.refit |=
                            window_combo(ui, "autobk_rwindow", &mut self.rwindow, name.id);
                        ui.end_row();
                    });
            });
        });
        change
    }
}

/// What [`ReductionUi::controls`] detected on a frame: a finished parameter edit
/// (re-run Autobk) and/or a graph-type switch (cheap replot, no refit).
#[derive(Default, Clone, Copy)]
pub struct ControlsChange {
    /// A reduction parameter's edit finished this frame — the drag was released
    /// or a typed value committed — so Autobk should re-run with the new value.
    pub refit: bool,
    /// Only the graph type changed → re-render the current data, no refit.
    pub replot: bool,
    /// The E0 menu asked for the current group's E0 to be set this way.
    pub set_e0: Option<crate::e0_ui::Method>,
}

/// Display name for a window type.
/// A window-function chooser named by the label `name`; whether the choice
/// changed.
fn window_combo(ui: &mut egui::Ui, salt: &str, win: &mut Window, name: egui::Id) -> bool {
    let before = *win;
    egui::ComboBox::from_id_salt(salt)
        .selected_text(window_name(*win))
        .show_ui(ui, |ui| {
            for w in [
                Window::Hanning,
                Window::Fha,
                Window::Kaiser,
                Window::Bes,
                Window::Parzen,
                Window::Welch,
                Window::Sine,
                Window::Gaussian,
            ] {
                ui.selectable_value(win, w, window_name(w));
            }
        })
        .response
        .labelled_by(name);
    *win != before
}

fn window_name(w: Window) -> &'static str {
    match w {
        Window::Hanning => "Hanning",
        Window::Fha => "Flat-Hanning",
        Window::Parzen => "Parzen",
        Window::Welch => "Welch",
        Window::Kaiser => "Kaiser",
        Window::Bes => "Kaiser (bes)",
        Window::Sine => "Sine",
        Window::Gaussian => "Gaussian",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_band_drag_keeps_the_window_inside_its_fields_ranges() {
        let mut r = ReductionUi {
            graph: GraphType::KChi,
            ..ReductionUi::default()
        };
        let kmin = r.kmin;
        assert!(r.set_range_window(kmin, 3.5));
        assert_eq!((r.kmin, r.kmax), (kmin, *KMAX_RANGE.start()));
        assert!(!r.set_range_window(5.5, 5.5), "a window without width");
        assert_eq!((r.kmin, r.kmax), (kmin, *KMAX_RANGE.start()));
        r.graph = GraphType::ChiR;
        assert!(r.set_range_window(9.0, 1.0));
        assert_eq!((r.rmin, r.rmax), (1.0, *R_RANGE.end()));
    }

    /// Fields unlike the defaults everywhere, the spline apart from the FT.
    fn edited() -> ReductionUi {
        ReductionUi {
            e0_auto: false,
            e0: 8979.0,
            step_auto: false,
            step: 2.3,
            rbkg: 1.3,
            spl_kmin: 0.5,
            spl_kmax: 22.0,
            spl_kweight: 1,
            spl_dk: 0.0,
            spl_window: Window::Kaiser,
            kweight: 3,
            kmin: 3.0,
            kmax: 11.0,
            dk: 2.0,
            window: Window::Welch,
            rmin: 1.2,
            rmax: 2.8,
            dr: 0.1,
            rwindow: Window::Sine,
            clamp_lo: 2.0,
            clamp_hi: 24.0,
            nclamp: 5,
            theory: Some(TheoryStd {
                name: "feff.chi".to_owned(),
                k: vec![0.0, 0.05, 0.1],
                chi: vec![0.0, 0.01, 0.03],
            }),
            pre_norm_auto: false,
            pre1: -120.0,
            pre2: -40.0,
            norm1: 100.0,
            norm2: 700.0,
            nnorm: 1,
            ..ReductionUi::default()
        }
    }

    #[test]
    fn loading_parameters_shows_them_as_they_were() {
        for ui in [ReductionUi::default(), edited()] {
            let p = ui.reduce_params();
            let mut other = if p == edited().reduce_params() {
                ReductionUi::default()
            } else {
                edited()
            };
            other.load(&p);
            assert_eq!(other.reduce_params(), p);
        }
    }

    #[test]
    fn the_theory_field_shows_the_standard_a_group_was_reduced_with() {
        let file = edited();
        let with = file.reduce_params();
        let mut other = edited();
        other.load(&with);
        assert_eq!(
            other.theory.as_ref().map(|t| t.name.as_str()),
            Some("feff.chi"),
            "the same standard keeps its file's name"
        );
        other.load(&ReductionUi::default().reduce_params());
        assert!(other.theory.is_none(), "a group reduced without one");
        other.load(&with);
        assert_eq!(
            other.theory.as_ref().map(|t| (t.name.as_str(), t.k.len())),
            Some(("(the group's standard)", 3))
        );
        assert_eq!(other.reduce_params(), with);
    }

    #[test]
    fn drawing_the_fields_leaves_a_loaded_setting_outside_their_ranges() {
        let mut p = edited().reduce_params();
        p.autobk.rbkg = 0.1;
        p.autobk.clamp_hi = 96.0;
        p.autobk.nclamp = 30;
        p.autobk.kmax = Some(35.0);
        p.ft.kmax = 25.0;
        p.xftr.qmax_out = p.ft.kmax + 2.0;
        let mut fields = ReductionUi::default();
        fields.load(&p);
        let mut h = egui_kittest::Harness::new_ui_state(
            |ui, r: &mut ReductionUi| {
                r.controls(ui, None);
            },
            fields,
        );
        h.run();
        assert_eq!(h.state().reduce_params(), p);
    }

    #[test]
    fn the_ft_window_and_the_spline_are_set_apart() {
        let mut ui = ReductionUi::default();
        let spline = ui.autobk_params();
        ui.kmin = 4.0;
        ui.kmax = 9.0;
        ui.kweight = 1;
        ui.dk = 2.5;
        ui.window = Window::Welch;
        assert_eq!(ui.autobk_params(), spline);
        assert_eq!((ui.ft_params().kmin, ui.ft_params().kmax), (4.0, 9.0));
        ui.rwindow = Window::Sine;
        assert_eq!(ui.xftr_params().window, Window::Sine);
        assert_eq!(ui.ft_params().window, Window::Welch);
    }

    #[test]
    fn the_fields_follow_the_current_groups_record() {
        let record = |rbkg| {
            let ui = ReductionUi {
                rbkg,
                ..ReductionUi::default()
            };
            Some(ui.reduce_params())
        };
        let group = |rbkg| XasGroup {
            reduced_with: record(rbkg),
            ..XasGroup::default()
        };
        let (mut a, mut b, none) = (group(1.1), group(1.4), XasGroup::default());
        // The fields' starting record is the defaults', not this edit's.
        let mut ui = ReductionUi {
            rbkg: 1.2,
            ..ReductionUi::default()
        };
        ui.follow_group(Some((0, &a)));
        assert_eq!(ui.rbkg, 1.2, "an edit made before any group stays");
        ui.rbkg = ReductionUi::default().rbkg;
        ui.follow_group(Some((0, &a)));
        ui.follow_group(Some((1, &b)));
        ui.follow_group(Some((0, &a)));
        assert_eq!(ui.rbkg, 1.1);
        ui.follow_group(Some((1, &b)));
        assert_eq!(ui.rbkg, 1.4);
        ui.follow_group(Some((2, &none)));
        assert_eq!(ui.rbkg, 1.4, "a group without a record leaves the fields");
        ui.follow_group(Some((0, &a)));
        assert_eq!(ui.rbkg, 1.1);

        ui.rbkg = 2.0;
        ui.follow_group(Some((1, &b)));
        assert_eq!(ui.rbkg, 2.0, "an edit no group was reduced with stays");
        b.reduced_with = record(2.0);
        ui.follow_group(Some((1, &b)));
        ui.follow_group(Some((0, &a)));
        assert_eq!(
            ui.rbkg, 1.1,
            "once a run records the edit, the fields follow"
        );

        a.reduced_with = record(1.7);
        ui.follow_group(Some((0, &a)));
        assert_eq!(ui.rbkg, 1.7, "a new record of the same group shows");
    }

    #[test]
    fn output_file_names_only_the_group_it_belongs_to() {
        let mut r = ReductionUi {
            typed_output: Some((1, "mine.chi".to_owned())),
            ..Default::default()
        };
        assert_eq!(r.output_stem(1, "B"), "mine");
        assert_eq!(r.output_stem(0, "A"), "A", "another target keeps its own");
        r.remap_groups(GroupRemap::Removed(0));
        assert_eq!(r.output_stem(0, "B"), "mine", "the name follows its group");
        r.remap_groups(GroupRemap::Removed(0));
        assert_eq!(r.output_stem(0, "C"), "C", "the name's group is gone");
        r.typed_output = Some((0, "  ".to_owned()));
        assert_eq!(r.output_stem(0, "C"), "C", "a blank name is none");
    }

    /// Unchecking "auto pre/norm" seeds the manual ranges and Nnorm from what the
    /// reduction resolved for the group; checking it back, or a group without a
    /// reduction, leaves the fields alone.
    #[test]
    fn manual_ranges_seed_from_the_resolved_values() {
        let mut g = feffit::xasdata::XasGroup::from_mu("g", vec![], vec![]);
        let mut r = ReductionUi::default();
        let before = (r.pre1, r.pre2, r.norm1, r.norm2, r.nnorm);
        // No reduction recorded on the group: nothing to seed from.
        r.pre_norm_auto = false;
        r.seed_manual_ranges(Some(&g));
        assert_eq!((r.pre1, r.pre2, r.norm1, r.norm2, r.nnorm), before);
        (g.pre1, g.pre2, g.norm1, g.norm2, g.nnorm) =
            (Some(-150.0), Some(-40.0), Some(120.0), Some(600.0), Some(1));
        r.seed_manual_ranges(Some(&g));
        assert_eq!(
            (r.pre1, r.pre2, r.norm1, r.norm2, r.nnorm),
            (-150.0, -40.0, 120.0, 600.0, 1)
        );
        // Going back to "auto" keeps the manual values for the next time.
        r.pre_norm_auto = true;
        g.pre1 = Some(-99.0);
        r.seed_manual_ranges(Some(&g));
        assert_eq!(r.pre1, -150.0);
        r.pre_norm_auto = false;
        r.seed_manual_ranges(None);
        assert_eq!(r.pre1, -150.0);
    }

    /// Unchecking "auto" seeds the manual E0 from the detected value; checking
    /// it back, or a group without a detected E0, leaves the field alone.
    #[test]
    fn manual_e0_seeds_from_the_detected_value() {
        let mut r = ReductionUi::default();
        assert!(r.e0_auto);
        r.e0_auto = false;
        r.seed_manual_e0(Some(6551.2));
        assert_eq!(r.e0, 6551.2);
        r.seed_manual_e0(None);
        assert_eq!(r.e0, 6551.2);
        r.e0_auto = true;
        r.seed_manual_e0(Some(11564.3));
        assert_eq!(r.e0, 6551.2);
        assert_eq!(r.autobk_params().ek0, None);
        r.e0_auto = false;
        assert_eq!(r.autobk_params().ek0, Some(6551.2));
    }

    /// The Graph-type selector must mirror the original XAFSView list: the nine
    /// entries, in order, with the original radio labels — every label distinct
    /// and non-empty (drives the combo box via `GraphType::ALL`).
    #[test]
    fn graph_types_cover_the_original_nine_plus_back_transform() {
        // The original XAFSView Autobk has nine graph types; `*Q.CHI` is an
        // addition beyond parity — the Fourier-filtered χ(q) view the original
        // lacks here, needed so the reverse-FT R-window has a visible result.
        let labels: Vec<&str> = GraphType::ALL.iter().map(|g| g.label()).collect();
        assert_eq!(
            labels,
            [
                "XMU + BKG",
                "*K.CHI",
                "*R.CHI",
                "*Q.CHI",
                "XMU' + XMU''",
                "BKG(E)'",
                "BKG(k)'",
                "XMU' + BKG(E)'",
                "BKG(E)''",
                "Normalize",
            ]
        );
        assert!(labels.iter().all(|l| !l.is_empty()));
        let mut uniq = labels.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(uniq.len(), labels.len(), "labels must be distinct");
    }
}
