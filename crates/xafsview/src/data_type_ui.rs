//! The **Data type** window: Athena's change of data type, of the current,
//! the checked or every group with μ(E) ([`change_data_type`]), each computed
//! again as its new type.

use eframe::egui;
use feffit::xasdata::batch::ReduceParams;
use feffit::xasdata::process::align::AlignWith;
use feffit::xasdata::process::change_data_type;
use feffit::xasdata::{DataType, XasGroup};

use crate::failures::Failures;
use crate::group_tools::{GroupChange, Report, Said, Scope, e0_tails, has_mu, show_e0_notes};
use crate::session::Groups;

/// Athena's three choices of data type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Mu,
    Xanes,
    Norm,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::Mu, Kind::Xanes, Kind::Norm];

    fn label(self) -> &'static str {
        match self {
            Kind::Mu => "μ(E)",
            Kind::Xanes => "XANES",
            Kind::Norm => "norm(E)",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Mu => "mu",
            Kind::Xanes => "xanes",
            Kind::Norm => "norm",
        }
    }

    fn hover(self) -> &'static str {
        match self {
            Kind::Mu => "Normalized, then its background removed and transformed",
            Kind::Xanes => "Normalized only: no background, no χ(k)",
            Kind::Norm => {
                "Normalized already: its normalization is μ(E) itself, edge step 1; \
                 its background is removed"
            }
        }
    }

    fn flags(self) -> (DataType, bool) {
        match self {
            Kind::Mu => (DataType::Mu, false),
            Kind::Xanes => (DataType::Xanes, false),
            Kind::Norm => (DataType::Mu, true),
        }
    }
}

/// The data type of `g` as the group list shows it.
pub fn describe(g: &XasGroup) -> &'static str {
    match (g.data_type, g.normalized) {
        (DataType::Mu, false) => "μ(E)",
        (DataType::Xanes, false) => "XANES",
        (DataType::Mu, true) => "norm(E)",
        (DataType::Xanes, true) => "XANES, normalized",
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Settings {
    scope: Scope,
    to: Kind,
}

pub struct DataTypeWindow {
    pub open: bool,
    settings: Settings,
    said: Said<Settings, Report>,
}

impl Default for DataTypeWindow {
    fn default() -> Self {
        Self {
            open: false,
            settings: Settings {
                scope: Scope::Current,
                to: Kind::Mu,
            },
            said: Said::default(),
        }
    }
}

impl DataTypeWindow {
    /// Give `targets` the data type picked, each computed again with its
    /// settings (else `fallback`'s); a group that fails to compute keeps its
    /// old type, and one of that type already is left as it is. Returns the
    /// changes and what happened, an error when every group to change failed.
    fn change(
        &mut self,
        groups: &Groups,
        targets: &[usize],
        fallback: &ReduceParams,
    ) -> Result<(Vec<GroupChange>, String), String> {
        let (data_type, normalized) = self.settings.to.flags();
        let mut out = Vec::new();
        let mut already = Vec::new();
        let mut failures = Failures::default();
        let mut e0_told = Vec::new();
        for &i in targets {
            let mut g = groups[i].clone();
            if (g.data_type, g.normalized) == (data_type, normalized) {
                already.push(g.label);
                continue;
            }
            match change_data_type(&mut g, data_type, normalized, fallback) {
                Ok(()) => {
                    // One that is new is told once the group is in the session.
                    if g.e0_note() == groups[i].e0_note() {
                        e0_told.push(&groups[i]);
                    }
                    out.push(GroupChange::Replace(i, g));
                }
                Err(e) => failures.add(format!("{}: {e}", groups[i].label), groups.stamps([i])),
            }
        }
        let to = self.settings.to.label();
        let mut msg = format!("{} group(s) changed to {to}", out.len());
        if !already.is_empty() {
            msg.push_str(&format!("; already {to}: {}", already.join(", ")));
        }
        let report = Report {
            done: Some(msg),
            undone: "not changed, as they failed to compute",
            failures,
        };
        let msg = report.text(groups) + &e0_tails(e0_told);
        let failed = report.failed(groups).is_some();
        self.said = Said::new(self.settings, report);
        if failed && out.is_empty() {
            return Err(msg);
        }
        Ok((out, msg))
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        groups: &Groups,
        current: Option<usize>,
        checked: &[usize],
        fallback: &ReduceParams,
    ) -> Vec<GroupChange> {
        if !self.open {
            return Vec::new();
        }
        let mut open = self.open;
        let picked = self
            .settings
            .scope
            .targets(groups, current, checked, has_mu);
        let mut clicked = false;
        let said = self.said.get(&self.settings);
        crate::window::detached_with_action(
            ctx,
            "data_type",
            "Data type",
            &mut open,
            [360.0, 360.0],
            |ui| {
                ui.label("Change the data type of:");
                for s in Scope::ALL {
                    ui.radio_value(&mut self.settings.scope, s, s.label());
                }
                ui.separator();
                ui.label("to:");
                for k in Kind::ALL {
                    ui.radio_value(&mut self.settings.to, k, k.label())
                        .on_hover_text(k.hover());
                }
                ui.separator();
                for &i in &picked {
                    ui.label(format!("{} — {}", groups[i].label, describe(&groups[i])));
                }
                if picked.is_empty() {
                    ui.weak("No group with μ(E) here.");
                }
                let changed = picked.iter().copied();
                show_e0_notes(ui, "picked", groups, changed, AlignWith::Mu);
            },
            |ui| {
                clicked |= ui
                    .add_enabled(!picked.is_empty(), egui::Button::new("Change"))
                    .on_hover_text(
                        "Each group is computed again as its new type, with its settings",
                    )
                    .clicked();
                if let Some(report) = said {
                    report.show(ui, groups);
                }
            },
        );
        self.open = open;
        if clicked && !picked.is_empty() {
            return self
                .change(groups, &picked, fallback)
                .map_or_else(|_| Vec::new(), |(changes, _)| changes);
        }
        Vec::new()
    }

    /// MCP `data_type`: give the groups named, else those of `scope`, the
    /// data type `to`.
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        current: Option<usize>,
        checked: &[usize],
        fallback: &ReduceParams,
        a: &crate::mcp::DataTypeArgs,
    ) -> Result<(String, Vec<GroupChange>), String> {
        let (to, scope, picked) = self.check_mcp(groups, current, checked, a)?;
        self.open = true;
        self.settings = Settings { scope, to };
        let without = match a.groups {
            Some(_) => String::new(),
            None => scope.without_mu(groups, current, checked),
        };
        match self.change(groups, &picked, fallback) {
            Ok((changes, msg)) => Ok((msg + &without, changes)),
            Err(e) => Err(e + &without),
        }
    }

    /// Every argument of a `data_type` call checked, the window left as it
    /// is: the data type, the scope and the groups.
    fn check_mcp(
        &self,
        groups: &[XasGroup],
        current: Option<usize>,
        checked: &[usize],
        a: &crate::mcp::DataTypeArgs,
    ) -> Result<(Kind, Scope, Vec<usize>), String> {
        let to = Kind::ALL
            .into_iter()
            .find(|k| k.name() == a.to)
            .ok_or_else(|| format!("unknown data type {:?}; mu, xanes or norm", a.to))?;
        if a.groups.is_some() && a.scope.is_some() {
            return Err("give groups or scope, not both".to_owned());
        }
        let (scope, picked) = match &a.groups {
            Some(labels) => (
                self.settings.scope,
                crate::group_tools::pick_each(groups, labels, has_mu, "μ(E)")?,
            ),
            None => {
                let scope = Scope::named(a.scope.as_deref())?;
                (scope, scope.targets(groups, current, checked, has_mu))
            }
        };
        if picked.is_empty() {
            return Err("no group with μ(E) to change".to_owned());
        }
        Ok((to, scope, picked))
    }
}
