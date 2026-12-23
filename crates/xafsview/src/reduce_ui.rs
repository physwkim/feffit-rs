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

use std::borrow::Cow;

use eframe::egui::{self, emath::format_with_decimals_in_range};
use feffit::digits;
use feffit::xasdata::{
    AutobkParams, FtParams, PreEdgeParams, ReduceError, ReduceParams, Stages, Window, XasGroup,
    XftrParams, process::align::AlignWith,
};

use crate::group_tools::{E0Note, Pick};
use crate::limit::Limit;
use crate::outputs::{CHI, Stem};
use crate::same::same_values;
use crate::session::{Groups, Stamp};
use crate::widgets::{extent, layout, signal_unit};

/// Reduce `g` with `p` from the data it has: a group of χ(k) alone gets its
/// Fourier transforms, any other every stage.
pub fn reduce(g: &mut XasGroup, p: &ReduceParams) -> Result<(), ReduceError> {
    let stages = match Stages::of(g) {
        Stages::Transform => Stages::Transform,
        _ => Stages::Background,
    };
    stages.run(g, p)
}

/// Whether `a` and `b` reduce a group alike. A theory file can give NaN in the
/// standard, the only one of their numbers that can be.
pub fn same_params(a: &ReduceParams, b: &ReduceParams) -> bool {
    let parts = |p: &ReduceParams| {
        let mut p = p.clone();
        let standard = [p.autobk.k_std.take(), p.autobk.chi_std.take()];
        (p, standard)
    };
    let ((a, a_standard), (b, b_standard)) = (parts(a), parts(b));
    let mut standards = a_standard.iter().zip(&b_standard);
    a == b
        && standards.all(|(a, b)| match (a, b) {
            (Some(a), Some(b)) => same_values(a, b),
            _ => a.is_none() && b.is_none(),
        })
}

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
#[derive(Clone)]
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
#[derive(Clone)]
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
    typed_output: Option<(Pick, String)>,
    /// The group [`follow_group`](Self::follow_group) last saw, and its own
    /// settings.
    followed: Option<(Pick, Option<ReduceParams>)>,
    e0_note: E0Note,
    /// The fields' settings when they last took a group's record, or their
    /// starting ones. Fields unlike it hold settings no group was reduced
    /// with yet.
    loaded: ReduceParams,
    /// The change of the fields by hand that no group was reduced with yet.
    pub edit: Option<Edit>,
}

/// A change of the fields by hand, from its first step on.
#[derive(Clone)]
pub struct Edit {
    /// The group the fields were changed for.
    pub of: Stamp,
    /// The settings before it.
    pub from: ReduceParams,
    /// The field it is typed in.
    typed_in: Option<egui::Id>,
}

/// The fields' limits; those of the k- and R-window also bound a band drag on
/// the graph.
pub(crate) const EDGE_STEP: Limit<f64> = Limit::new("edge_step", 1e-12..=f64::MAX);
pub(crate) const RBKG: Limit<f64> = Limit::new("rbkg", 0.2..=2.5);
pub(crate) const NNORM: Limit<usize> = Limit::new("nnorm", 0..=3);
pub(crate) const NCLAMP: Limit<usize> = Limit::new("nclamp", 0..=20);
pub(crate) const KWEIGHT: Limit<i32> = Limit::new("kweight", 0..=3);
pub(crate) const KMIN: Limit<f64> = Limit::new("kmin", 0.0..=6.0);
pub(crate) const KMAX: Limit<f64> = Limit::new("kmax", 5.0..=20.0);
pub(crate) const DK: Limit<f64> = Limit::new("dk", 0.0..=3.0);
pub(crate) const RMIN: Limit<f64> = Limit::new("rmin", 0.0..=8.0);
pub(crate) const RMAX: Limit<f64> = Limit::new("rmax", 0.0..=8.0);
pub(crate) const DR: Limit<f64> = Limit::new("dr", 0.0..=2.0);
pub(crate) const SPLINE_KWEIGHT: Limit<i32> = Limit::new("spline_kweight", 0..=3);
pub(crate) const SPLINE_KMIN: Limit<f64> = Limit::new("spline_kmin", 0.0..=6.0);
/// The spline runs to the end of the data, which an Athena project often
/// puts past the FT's 20 Å⁻¹.
pub(crate) const SPLINE_KMAX: Limit<f64> = Limit::new("spline_kmax", 5.0..=30.0);
pub(crate) const SPLINE_DK: Limit<f64> = Limit::new("spline_dk", 0.0..=3.0);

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
            e0_note: E0Note::default(),
            edit: None,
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
    /// Apply a band drag on the k (kmin/kmax) or R (rmin/rmax) graph, held to the
    /// ranges of those fields (see [`crate::plot::dragged_window`]). Returns
    /// whether the window changed.
    pub fn set_range_window(&mut self, a: f64, b: f64) -> bool {
        let (lo, hi, lo_range, hi_range) = match self.graph {
            GraphType::KChi => (&mut self.kmin, &mut self.kmax, KMIN.range, KMAX.range),
            GraphType::ChiR => (&mut self.rmin, &mut self.rmax, RMIN.range, RMAX.range),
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

    /// The χ-file stem typed for `group`, to run it alone, or why the name
    /// typed is none.
    pub(crate) fn typed_stem(&self, group: Pick) -> Result<Option<Stem>, String> {
        let typed = self.typed_output.as_ref();
        typed
            .filter(|(of, name)| *of == group && !name.trim().is_empty())
            .map(|(_, name)| {
                CHI.typed_stem(name)
                    .map_err(|e| format!("Output file: {e}"))
            })
            .transpose()
    }

    /// The "Output file" field for the current group, given with its own stem:
    /// the name typed for it, else that stem's. A name typed for another group
    /// is dropped.
    pub fn output_file_ui(
        &mut self,
        ui: &mut egui::Ui,
        current: Option<(Pick, String)>,
    ) -> egui::Response {
        self.typed_output
            .take_if(|(of, _)| current.as_ref().is_none_or(|(c, _)| of != c));
        let mut text = match (&self.typed_output, &current) {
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
            self.typed_output = current.map(|(of, _)| (of, text));
        }
        r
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
                Some(t) if same_values(&t.k, k) && same_values(&t.chi, chi) => Some(t),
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
        self.pre_norm_auto = ranges(&p.pre) == [None; 4];
        self.take_ranges(&p.pre);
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

    /// Show the current group's own settings, those it was reduced with or its
    /// Athena record's, whenever the current group or its settings change. A
    /// group with neither leaves the fields as they are, and so do fields
    /// holding settings no group was reduced with yet (an edit the live preview
    /// did not run, such as one over MCP), until a run records them.
    pub fn follow_group(&mut self, current: Option<(Pick, &XasGroup)>) {
        let Some((pick, g)) = current else {
            self.followed = None;
            return;
        };
        let own = self.own_settings(g).map(|p| {
            let mut p = p.into_owned();
            // One "auto" is for all of these.
            if ranges(&p.pre) != [None; 4] || p.pre.nnorm.is_some() {
                let (e0, step) = (p.pre.e0, p.pre.step);
                p.pre = PreEdgeParams {
                    e0,
                    step,
                    ..p.pre.or_found(g)
                };
            }
            p
        });
        if self.followed.as_ref().is_some_and(|(of, seen)| {
            *of == pick
                && match (seen, &own) {
                    (Some(seen), Some(own)) => same_params(seen, own),
                    (seen, own) => seen.is_none() && own.is_none(),
                }
        }) {
            return;
        }
        if let Some(p) = &own {
            let fields = self.reduce_params();
            let applied = same_params(&self.loaded, &fields);
            if applied || same_params(&fields, p) {
                self.load(p);
                // What the fields show of `p`: a setting they have no field
                // for must not read as an edit.
                self.loaded = self.reduce_params();
            }
        }
        self.followed = Some((pick, own));
    }

    /// A group was reduced with what the fields show.
    pub fn applied(&mut self) {
        self.loaded = self.reduce_params();
    }

    /// Note what the tab's widgets made of the fields this frame, which showed
    /// `before` for the group `of`.
    pub fn edited(&mut self, ctx: &egui::Context, of: Stamp, before: ReduceParams) {
        if same_params(&self.reduce_params(), &before) {
            return;
        }
        let typed_in = typed_in(ctx);
        match &mut self.edit {
            Some(edit) => edit.typed_in = typed_in,
            None => {
                self.edit = Some(Edit {
                    of,
                    from: before,
                    typed_in,
                });
            }
        }
    }

    /// Whether the edit goes on: until the drag is released, or the field it
    /// is typed in is left, whatever for: another field, tab, group or window.
    pub fn editing(&self, ctx: &egui::Context, current: Option<Stamp>) -> bool {
        self.edit.as_ref().is_some_and(|edit| {
            current.is_some_and(|c| c.same_group(edit.of))
                && (ctx.dragged_id().is_some()
                    || edit.typed_in.is_some() && edit.typed_in == typed_in(ctx))
        })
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

    /// The settings `g` has of its own: those it was reduced with, or its
    /// Athena record's.
    fn own_settings<'a>(&'a self, g: &'a XasGroup) -> Option<Cow<'a, ReduceParams>> {
        let has_own = g.reduced_with.is_some() || g.athena.is_some();
        has_own.then(|| g.settings(&self.loaded))
    }

    /// The manual values that give the reduction of `g` again: what was set
    /// for it, and what the reduction found where that is auto
    /// ([`PreEdgeParams::or_found`]).
    pub fn manual_of(&self, g: Option<&XasGroup>) -> PreEdgeParams {
        let set = g.and_then(|g| self.own_settings(g));
        let set = set.map_or_else(PreEdgeParams::default, |p| p.pre.clone());
        g.map_or_else(PreEdgeParams::default, |g| set.or_found(g))
    }

    /// Put E0 on "auto" or take it off: the manual value then starts at that
    /// of the current group ([`manual_of`](Self::manual_of)), not at whatever
    /// the field last held. A group without one keeps the field as is.
    pub fn set_e0_auto(&mut self, auto: bool, manual: &PreEdgeParams) {
        if self.e0_auto && !auto {
            self.e0 = manual.e0.unwrap_or(self.e0);
        }
        self.e0_auto = auto;
    }

    /// [`set_e0_auto`](Self::set_e0_auto) of the edge step.
    pub fn set_step_auto(&mut self, auto: bool, manual: &PreEdgeParams) {
        if self.step_auto && !auto {
            self.step = manual.step.unwrap_or(self.step);
        }
        self.step_auto = auto;
    }

    /// [`set_e0_auto`](Self::set_e0_auto) of the ranges and Nnorm.
    pub fn set_pre_norm_auto(&mut self, auto: bool, manual: &PreEdgeParams) {
        if self.pre_norm_auto && !auto {
            self.take_ranges(manual);
        }
        self.pre_norm_auto = auto;
    }

    fn take_ranges(&mut self, p: &PreEdgeParams) {
        for (field, value) in [
            (&mut self.pre1, p.pre1),
            (&mut self.pre2, p.pre2),
            (&mut self.norm1, p.norm1),
            (&mut self.norm2, p.norm2),
        ] {
            *field = value.unwrap_or(*field);
        }
        self.nnorm = p.nnorm.unwrap_or(self.nnorm);
    }

    /// Render the "Autobk parameters" grid plus the graph-type selector,
    /// mirroring the original 3-column layout. While an "auto" is on, its
    /// disabled fields show the values of the `current` group that unchecking
    /// it copies into the manual fields ([`manual_of`](Self::manual_of)).
    pub fn controls(
        &mut self,
        ui: &mut egui::Ui,
        groups: &Groups,
        current: Option<usize>,
    ) -> ControlsChange {
        let found = current.and_then(|i| groups.get(i));
        let mut change = ControlsChange::default();
        let manual = self.manual_of(found);
        let chi_only = found.is_some_and(|g| Stages::of(g) == Stages::Transform);
        rsplot::widget::form::group(ui, |ui| {
            ui.strong("Autobk parameters");
            use feffit::xasdata::DataType;
            let kind = found.map(|g| (g.data_type, g.normalized));
            let skips = match kind {
                _ if chi_only => Some("χ(k) only: FT and Back FT, no normalization or background"),
                None | Some((DataType::Mu, false)) => None,
                Some((DataType::Xanes, false)) => {
                    Some("XANES: normalized only, no background (Tools ▸ Data type)")
                }
                Some((_, true)) => Some(
                    "Normalized already: no pre-edge line, edge step 1 \
                     (Tools ▸ Data type)",
                ),
            };
            crate::widgets::when_some(ui, skips, |ui, skips| ui.weak(skips));
            self.e0_note.show(ui, groups, current, AlignWith::Mu);
            crate::widgets::when_some(ui, found.and_then(range_note), |ui, note| {
                ui.colored_label(ui.visuals().warn_fg_color, note)
            });
            ui.horizontal_top(|ui| {
                if chi_only {
                    ui.disable();
                }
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
                            let mut auto = self.e0_auto;
                            if ui.checkbox(&mut auto, "auto").changed() {
                                self.set_e0_auto(auto, &manual);
                            }
                            if self.e0_auto {
                                let mut shown = manual.e0.unwrap_or(self.e0);
                                ui.add_enabled(
                                    false,
                                    crate::widgets::number(&mut shown).speed(0.1).suffix(" eV"),
                                );
                            } else {
                                menus.push(
                                    ui.add(
                                        crate::widgets::number(&mut self.e0)
                                            .speed(0.1)
                                            .suffix(" eV"),
                                    ),
                                );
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

                        let name = ui.label("step");
                        ui.horizontal(|ui| {
                            let mut auto = self.step_auto;
                            if ui.checkbox(&mut auto, "auto").changed() {
                                self.set_step_auto(auto, &manual);
                            }
                            if self.step_auto {
                                let mut shown = manual.step.unwrap_or(self.step);
                                ui.add_enabled(
                                    false,
                                    crate::widgets::number(&mut shown)
                                        .speed(0.001)
                                        .custom_formatter(|v, decimals| {
                                            let layout = format_with_decimals_in_range(v, decimals);
                                            digits::found(v, v, layout)
                                        }),
                                )
                                .labelled_by(name.id);
                            } else {
                                let mu = found.and_then(|g| extent(g.mu.iter().copied()));
                                ui.add(
                                    crate::widgets::bounded(&mut self.step, EDGE_STEP.range)
                                        .speed(0.001 * signal_unit(mu))
                                        .custom_formatter(|v, decimals| {
                                            digits::given(v, layout(v, decimals))
                                        }),
                                )
                                .labelled_by(name.id);
                            }
                        });
                        ui.end_row();

                        let name = ui.label("Rbkg");
                        ui.add(
                            crate::widgets::bounded(&mut self.rbkg, RBKG.range)
                                .speed(0.01)
                                .suffix(" Å"),
                        )
                        .labelled_by(name.id);
                        ui.end_row();

                        ui.label("ranges");
                        let mut auto = self.pre_norm_auto;
                        if ui.checkbox(&mut auto, "auto pre/norm").changed() {
                            self.set_pre_norm_auto(auto, &manual);
                        }
                        ui.end_row();

                        for (label, value, of_group) in [
                            ("Pre1", &mut self.pre1, manual.pre1),
                            ("Pre2", &mut self.pre2, manual.pre2),
                            ("Nor1", &mut self.norm1, manual.norm1),
                            ("Nor2", &mut self.norm2, manual.norm2),
                        ] {
                            let name = ui.label(label);
                            if !self.pre_norm_auto {
                                ui.add(crate::widgets::number(value).speed(1.0).suffix(" eV"))
                                    .labelled_by(name.id);
                            } else {
                                let mut shown = of_group.unwrap_or(*value);
                                ui.add_enabled(
                                    false,
                                    crate::widgets::number(&mut shown).speed(1.0).suffix(" eV"),
                                )
                                .labelled_by(name.id);
                            }
                            ui.end_row();
                        }

                        let name = ui.label("Nnorm");
                        let hover = "post-edge normalization order (0=const … 3=cubic); \
                                     XAFSView uses 2";
                        if !self.pre_norm_auto {
                            ui.add(crate::widgets::bounded(&mut self.nnorm, NNORM.range))
                                .labelled_by(name.id)
                                .on_hover_text(hover);
                        } else {
                            let mut shown = manual.nnorm.unwrap_or(self.nnorm);
                            ui.add_enabled(false, crate::widgets::bounded(&mut shown, NNORM.range))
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
                            ("spline kmin", &mut self.spl_kmin, 0.1, SPLINE_KMIN.range),
                            ("spline kmax", &mut self.spl_kmax, 0.1, SPLINE_KMAX.range),
                            ("spline dk", &mut self.spl_dk, 0.1, SPLINE_DK.range),
                        ] {
                            let name = ui.label(label);
                            ui.add(crate::widgets::bounded(value, range).speed(speed))
                                .labelled_by(name.id);
                            ui.end_row();
                        }
                        let name = ui.label("spline kweight");
                        ui.add(crate::widgets::bounded(
                            &mut self.spl_kweight,
                            SPLINE_KWEIGHT.range,
                        ))
                        .labelled_by(name.id);
                        ui.end_row();
                        let name = ui.label("spline window");
                        window_combo(ui, "autobk_spline_window", &mut self.spl_window, name.id);
                        ui.end_row();
                        for (label, value) in [
                            ("clamp lo", &mut self.clamp_lo),
                            ("clamp hi", &mut self.clamp_hi),
                        ] {
                            let name = ui.label(label);
                            ui.add(crate::widgets::bounded(value, 0.0..=50.0).speed(0.5))
                                .labelled_by(name.id);
                            ui.end_row();
                        }
                        let name = ui.label("nclamp");
                        ui.add(crate::widgets::bounded(&mut self.nclamp, NCLAMP.range))
                            .labelled_by(name.id)
                            .on_hover_text("data points each clamp holds; Athena uses 5");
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
                            ("kmin", &mut self.kmin, 0.1, KMIN.range),
                            ("kmax", &mut self.kmax, 0.1, KMAX.range),
                            ("dk", &mut self.dk, 0.1, DK.range),
                        ] {
                            let name = ui.label(label);
                            ui.add(crate::widgets::bounded(value, range).speed(speed))
                                .labelled_by(name.id);
                            ui.end_row();
                        }
                        let name = ui.label("kweight");
                        ui.add(crate::widgets::bounded(&mut self.kweight, KWEIGHT.range))
                            .labelled_by(name.id);
                        ui.end_row();
                        let name = ui.label("Window");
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
                            ("rmin", &mut self.rmin, 0.05, RMIN.range),
                            ("rmax", &mut self.rmax, 0.05, RMAX.range),
                            ("dr", &mut self.dr, 0.05, DR.range),
                        ] {
                            let name = ui.label(label);
                            ui.add(
                                crate::widgets::bounded(value, range)
                                    .speed(speed)
                                    .suffix(" Å"),
                            )
                            .labelled_by(name.id);
                            ui.end_row();
                        }
                        let name = ui.label("R window");
                        window_combo(ui, "autobk_rwindow", &mut self.rwindow, name.id);
                        ui.end_row();
                    });
            });
        });
        change
    }
}

fn ranges(p: &PreEdgeParams) -> [Option<f64>; 4] {
    [p.pre1, p.pre2, p.norm1, p.norm2]
}

/// What the reduction of `g` made of a range set wholly outside its data.
fn range_note(g: &XasGroup) -> Option<String> {
    let set = &g.reduced_with.as_ref()?.pre;
    // A group normalized already has no ranges.
    let e0 = g.norm1.and(g.e0)?;
    let measured = g.energy.iter().zip(&g.mu);
    let (first, last) = measured
        .filter(|(e, m)| e.is_finite() && m.is_finite())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), (e, _)| {
            (lo.min(e - e0), hi.max(e - e0))
        });
    let told = |v: f64| digits::given(v, format!("{v:.1}"));
    let note = |names, (a, b): (f64, f64), end, at, used| {
        format!(
            "{names}, {} to {} eV, lie {end} {} eV: the {used} points are fitted",
            told(a),
            told(b),
            told(at),
        )
    };
    let before = (set.pre1.zip(set.pre2))
        .filter(|(a, b)| a.max(*b) < first)
        .map(|r| note("Pre1 and Pre2", r, "before the data, from", first, "first"));
    let past = (set.norm1.zip(set.norm2))
        .filter(|(a, b)| a.min(*b) > last)
        .map(|r| note("Nor1 and Nor2", r, "past the data, to", last, "last"));
    let notes: Vec<String> = before.into_iter().chain(past).collect();
    (!notes.is_empty()).then(|| notes.join("; "))
}

/// The text field being typed in, while its window is the one in use.
fn typed_in(ctx: &egui::Context) -> Option<egui::Id> {
    (ctx.input(|i| i.focused) && ctx.text_edit_focused())
        .then(|| ctx.memory(|m| m.focused()))
        .flatten()
}

/// What [`ReductionUi::controls`] detected on a frame, apart from a change of
/// the parameters ([`ReductionUi::edited`]).
#[derive(Default, Clone, Copy)]
pub struct ControlsChange {
    /// Only the graph type changed → re-render the current data, no refit.
    pub replot: bool,
    /// The E0 menu asked for the current group's E0 to be set this way.
    pub set_e0: Option<crate::e0_ui::Method>,
}

/// Display name for a window type.
/// A window-function chooser named by the label `name`.
fn window_combo(ui: &mut egui::Ui, salt: &str, win: &mut Window, name: egui::Id) {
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
    use crate::session::Groups;

    #[test]
    fn a_band_drag_keeps_the_window_inside_its_fields_ranges() {
        let mut r = ReductionUi {
            graph: GraphType::KChi,
            ..ReductionUi::default()
        };
        let kmin = r.kmin;
        assert!(r.set_range_window(kmin, 3.5));
        assert_eq!((r.kmin, r.kmax), (kmin, *KMAX.range.start()));
        assert!(!r.set_range_window(5.5, 5.5), "a window without width");
        assert_eq!((r.kmin, r.kmax), (kmin, *KMAX.range.start()));
        r.graph = GraphType::ChiR;
        assert!(r.set_range_window(9.0, 1.0));
        assert_eq!((r.rmin, r.rmax), (1.0, *RMAX.range.end()));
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
                r.controls(ui, &Groups::default(), None);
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
        let list = Groups::from(vec![XasGroup::default(); 3]);
        let at = |i| Pick::of(&list, Some(i));
        // The fields' starting record is the defaults', not this edit's.
        let mut ui = ReductionUi {
            rbkg: 1.2,
            ..ReductionUi::default()
        };
        ui.follow_group(Some((at(0), &a)));
        assert_eq!(ui.rbkg, 1.2, "an edit made before any group stays");
        ui.rbkg = ReductionUi::default().rbkg;
        ui.follow_group(Some((at(0), &a)));
        ui.follow_group(Some((at(1), &b)));
        ui.follow_group(Some((at(0), &a)));
        assert_eq!(ui.rbkg, 1.1);
        ui.follow_group(Some((at(1), &b)));
        assert_eq!(ui.rbkg, 1.4);
        ui.follow_group(Some((at(2), &none)));
        assert_eq!(ui.rbkg, 1.4, "a group without a record leaves the fields");
        ui.follow_group(Some((at(0), &a)));
        assert_eq!(ui.rbkg, 1.1);

        ui.rbkg = 2.0;
        ui.follow_group(Some((at(1), &b)));
        assert_eq!(ui.rbkg, 2.0, "an edit no group was reduced with stays");
        b.reduced_with = record(2.0);
        ui.follow_group(Some((at(1), &b)));
        ui.follow_group(Some((at(0), &a)));
        assert_eq!(
            ui.rbkg, 1.1,
            "once a run records the edit, the fields follow"
        );

        a.reduced_with = record(1.7);
        ui.follow_group(Some((at(0), &a)));
        assert_eq!(ui.rbkg, 1.7, "a new record of the same group shows");
    }

    #[test]
    fn output_file_names_only_the_group_it_belongs_to() {
        let groups = Groups::from(vec![XasGroup::default(); 2]);
        let [other, own] = [0, 1].map(|i| Pick::of(&groups, Some(i)));
        let mut r = ReductionUi {
            typed_output: Some((own, "mine.chi".to_owned())),
            ..Default::default()
        };
        let mine = Ok(Some(CHI.typed_stem("mine").unwrap()));
        assert_eq!(r.typed_stem(own), mine);
        assert_eq!(r.typed_stem(other), Ok(None), "another keeps its own");
        r.typed_output = Some((own, "  ".to_owned()));
        assert_eq!(r.typed_stem(own), Ok(None), "a blank name is none");
    }

    /// Taking "auto" off starts the manual values at those set for the group,
    /// or found where that was auto; putting it on, or a group without a
    /// reduction, leaves them alone.
    #[test]
    fn manual_values_start_at_those_of_the_group() {
        let mut g = XasGroup::from_mu("g", vec![], vec![]);
        let mut r = ReductionUi::default();
        let ranges = |r: &ReductionUi| (r.pre1, r.pre2, r.norm1, r.norm2, r.nnorm);
        let off_and_on = |r: &mut ReductionUi, g: Option<&XasGroup>| {
            let manual = r.manual_of(g);
            r.set_e0_auto(false, &manual);
            r.set_step_auto(false, &manual);
            r.set_pre_norm_auto(false, &manual);
            let made = (r.e0, r.step, ranges(r));
            r.set_e0_auto(true, &manual);
            r.set_step_auto(true, &manual);
            r.set_pre_norm_auto(true, &manual);
            assert_eq!(r.pre_params(), PreEdgeParams::default());
            assert_eq!((r.e0, r.step, ranges(r)), made);
            made
        };
        let before = (r.e0, r.step, ranges(&r));
        assert_eq!(off_and_on(&mut r, Some(&g)), before);
        assert_eq!(off_and_on(&mut r, None), before);
        (g.e0, g.edge_step) = (Some(6551.2), Some(0.7));
        (g.pre1, g.pre2, g.norm1, g.norm2, g.nnorm) = (
            Some(-150.0),
            Some(-40.0),
            Some(14.87),
            Some(88.881),
            Some(1),
        );
        let found = (6551.2, 0.7, (-150.0, -40.0, 14.87, 88.881, 1));
        assert_eq!(off_and_on(&mut r, Some(&g)), found);
        let mut set = ReductionUi::default().reduce_params();
        (set.pre.norm1, set.pre.norm2) = (Some(88.881), Some(136.341));
        g.reduced_with = Some(set);
        let set = (6551.2, 0.7, (-150.0, -40.0, 88.881, 136.341, 1));
        assert_eq!(off_and_on(&mut r, Some(&g)), set);
        assert_eq!(off_and_on(&mut r, None), set);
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
