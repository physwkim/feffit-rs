//! The **Set E0** window: Athena's ways of setting E0 ([`set_e0`]), for the
//! current, the checked or every group with μ(E), each computed again with
//! its new E0.

use eframe::egui;
use feffit::xasdata::XasGroup;
use feffit::xasdata::batch::ReduceParams;
use feffit::xasdata::process::e0::{E0Method, recorded_edge, set_e0};
use xraydb::XrayDb;

use crate::group_remap::{Failures, GroupRemap, Sources, reason};
use crate::group_tools::{GroupChange, Scope, has_mu};
use crate::limit::Limit;
use crate::plot::RED;

pub(crate) const FRACTION: Limit<f64> = Limit::new("fraction", 0.01..=1.0);

/// Athena's E0 menu, in its order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Default,
    Tabulated,
    Fraction,
    ZeroCrossing,
    WhiteLine,
}

impl Method {
    pub const ALL: [Method; 5] = [
        Method::Default,
        Method::Tabulated,
        Method::Fraction,
        Method::ZeroCrossing,
        Method::WhiteLine,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Method::Default => "Larch's default",
            Method::Tabulated => "the tabulated value",
            Method::Fraction => "a fraction of the edge step",
            Method::ZeroCrossing => "the zero crossing of the second derivative",
            Method::WhiteLine => "the peak of the white line",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Method::Default => "default",
            Method::Tabulated => "tabulated",
            Method::Fraction => "fraction",
            Method::ZeroCrossing => "zero_crossing",
            Method::WhiteLine => "white_line",
        }
    }

    fn hover(self) -> &'static str {
        match self {
            Method::Default => "larch's find_e0: the largest derivative, smoothed",
            Method::Tabulated => {
                "The absorber's edge energy: the edge an Athena project names, \
                 else the edge nearest the group's E0"
            }
            Method::Fraction => {
                "Where μ(E) less the pre-edge line reaches this fraction of the \
                 edge step, normalized again until E0 moves less than 1 meV"
            }
            Method::ZeroCrossing => "Where d²μ/dE² changes sign nearest the group's E0",
            Method::WhiteLine => "The maximum of the flattened μ(E) above E0",
        }
    }
}

pub struct SetE0Window {
    pub open: bool,
    db: XrayDb,
    scope: Scope,
    method: Method,
    /// Athena's `bkg_e0_fraction`.
    fraction: f64,
    note: Option<String>,
    failures: Failures,
}

impl Default for SetE0Window {
    fn default() -> Self {
        Self {
            open: false,
            db: XrayDb::new(),
            scope: Scope::Current,
            method: Method::Default,
            fraction: 0.5,
            note: None,
            failures: Failures::default(),
        }
    }
}

/// The edge whose tabulated energy is `g`'s E0, as "Cu K", and that energy:
/// its Athena record's, else the edge nearest its E0 (larch's, if it has
/// none).
fn tabulated(db: &XrayDb, g: &XasGroup) -> Result<(String, f64), String> {
    let (sym, edge) = match recorded_edge(g) {
        Some(e) => e,
        None => {
            let e0 = g.e0_or_find().map_err(|e| e.to_string())?;
            crate::mback_ui::guess_edge(db, e0)
                .ok_or_else(|| format!("no tabulated edge near {e0:.2} eV"))?
        }
    };
    let x = db
        .xray_edge(&sym, &edge)
        .map_err(|_| format!("no tabulated {sym} {edge} edge"))?;
    Ok((format!("{sym} {edge}"), x.energy))
}

impl SetE0Window {
    pub fn remap_groups(&mut self, remap: GroupRemap) {
        self.failures.remap(remap);
    }

    pub fn group_changed(&mut self, i: usize) {
        self.failures.group_changed(i);
    }

    fn method_of(&self, g: &XasGroup) -> Result<E0Method, String> {
        Ok(match self.method {
            Method::Default => E0Method::Default,
            Method::Tabulated => E0Method::Tabulated(tabulated(&self.db, g)?.1),
            Method::Fraction => E0Method::Fraction(self.fraction),
            Method::ZeroCrossing => E0Method::ZeroCrossing,
            Method::WhiteLine => E0Method::WhiteLine,
        })
    }

    /// Set the E0 of `targets` by the chosen method, each computed again with
    /// its settings (else `fallback`'s); a group whose E0 cannot be set keeps
    /// its own. Returns the changes and what happened.
    pub fn set(
        &mut self,
        groups: &[XasGroup],
        targets: &[usize],
        fallback: &ReduceParams,
    ) -> (Vec<GroupChange>, String) {
        let mut out = Vec::new();
        let mut done = Vec::new();
        self.failures.clear();
        for &i in targets {
            let mut g = groups[i].clone();
            let set = self
                .method_of(&g)
                .and_then(|m| set_e0(&mut g, m, fallback).map_err(|e| reason(&g.label, &e)));
            match set {
                Ok(e0) => {
                    done.push(format!("{} {e0:.2} eV", g.label));
                    out.push(GroupChange::Replace(i, g));
                }
                Err(e) => self
                    .failures
                    .add(format!("{}: {e}", groups[i].label), Sources::new([i])),
            }
        }
        let mut msg = format!(
            "E0 of {} group(s) set to {}",
            done.len(),
            self.method.label()
        );
        if !done.is_empty() {
            msg.push_str(&format!(": {}", done.join(", ")));
        }
        self.note = Some(msg.clone());
        if let Some(e) = self.failures.joined("; ") {
            msg.push_str(&format!("; not set: {e}"));
        }
        (out, msg)
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        groups: &[XasGroup],
        current: Option<usize>,
        checked: &[usize],
        fallback: &ReduceParams,
    ) -> Vec<GroupChange> {
        if !self.open {
            return Vec::new();
        }
        let mut open = self.open;
        let picked = self.scope.targets(groups, current, checked, has_mu);
        let mut clicked = false;
        let note = self.note.clone();
        let not_set = self.failures.joined("; ");
        crate::window::detached_with_action(
            ctx,
            "set_e0",
            "Set E0",
            &mut open,
            [440.0, 560.0],
            |ui| {
                ui.label("Set E0 of:");
                for s in Scope::ALL {
                    ui.radio_value(&mut self.scope, s, s.label());
                }
                ui.separator();
                ui.label("to:");
                for m in Method::ALL {
                    ui.radio_value(&mut self.method, m, m.label())
                        .on_hover_text(m.hover());
                }
                ui.horizontal(|ui| {
                    let l = ui.label("fraction");
                    ui.add_enabled(
                        self.method == Method::Fraction,
                        crate::widgets::bounded(&mut self.fraction, FRACTION.range).speed(0.01),
                    )
                    .labelled_by(l.id);
                });
                ui.separator();
                for &i in &picked {
                    let g = &groups[i];
                    let now = g.e0.map_or("—".to_owned(), |e0| format!("{e0:.2} eV"));
                    let mut row = format!("{} — E0 {now}", g.label);
                    if self.method == Method::Tabulated {
                        match tabulated(&self.db, g) {
                            Ok((edge, e)) => row.push_str(&format!(" → {edge} {e:.2} eV")),
                            Err(e) => row.push_str(&format!(" ({e})")),
                        }
                    }
                    ui.label(row);
                }
                if picked.is_empty() {
                    ui.weak("No group with μ(E) here.");
                }
            },
            |ui| {
                clicked |= ui
                    .add_enabled(!picked.is_empty(), egui::Button::new("Set"))
                    .on_hover_text("Each group is computed again with its new E0")
                    .clicked();
                if let Some(n) = &note {
                    ui.label(n);
                }
                if let Some(e) = &not_set {
                    ui.colored_label(RED, format!("not set: {e}"));
                }
            },
        );
        self.open = open;
        if clicked && !picked.is_empty() {
            return self.set(groups, &picked, fallback).0;
        }
        Vec::new()
    }

    /// The Autobk tab's E0 menu: set the current group's E0 by `method`.
    pub fn set_current(
        &mut self,
        groups: &[XasGroup],
        current: Option<usize>,
        method: Method,
        fallback: &ReduceParams,
    ) -> (Vec<GroupChange>, String) {
        self.method = method;
        let picked = Scope::Current.targets(groups, current, &[], has_mu);
        self.set(groups, &picked, fallback)
    }

    /// MCP `set_e0`: set the E0 of the groups named, else those of `scope`,
    /// by `method`.
    pub fn apply_mcp(
        &mut self,
        groups: &[XasGroup],
        current: Option<usize>,
        checked: &[usize],
        fallback: &ReduceParams,
        a: &crate::mcp::SetE0Args,
    ) -> Result<(String, Vec<GroupChange>), String> {
        let (method, fraction, scope, picked) = self.check_mcp(groups, current, checked, a)?;
        self.open = true;
        self.method = method;
        self.scope = scope;
        self.fraction = fraction;
        let (changes, mut msg) = self.set(groups, &picked, fallback);
        if a.groups.is_none() {
            msg += &scope.without_mu(groups, current, checked);
        }
        if changes.is_empty() {
            return Err(msg);
        }
        Ok((msg, changes))
    }

    /// Every argument of a `set_e0` call checked, the window left as it is:
    /// the method, its fraction, the scope and the groups.
    fn check_mcp(
        &self,
        groups: &[XasGroup],
        current: Option<usize>,
        checked: &[usize],
        a: &crate::mcp::SetE0Args,
    ) -> Result<(Method, f64, Scope, Vec<usize>), String> {
        let method = Method::ALL
            .into_iter()
            .find(|m| m.name() == a.method)
            .ok_or_else(|| {
                format!(
                    "unknown method {:?}; default, tabulated, fraction, zero_crossing or white_line",
                    a.method
                )
            })?;
        let fraction = FRACTION.check_opt(&a.fraction)?.unwrap_or(self.fraction);
        if a.groups.is_some() && a.scope.is_some() {
            return Err("give groups or scope, not both".to_owned());
        }
        let (scope, picked) = match &a.groups {
            Some(labels) => (
                self.scope,
                crate::group_tools::pick_each(groups, labels, has_mu, "μ(E)")?,
            ),
            None => {
                let scope = Scope::named(a.scope.as_deref())?;
                (scope, scope.targets(groups, current, checked, has_mu))
            }
        };
        if picked.is_empty() {
            return Err("no group with μ(E) to set the E0 of".to_owned());
        }
        Ok((method, fraction, scope, picked))
    }
}
