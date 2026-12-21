//! The **Data type** window: Athena's change of data type, of the current,
//! the checked or every group with μ(E) ([`change_data_type`]), each computed
//! again as its new type.

use eframe::egui;
use feffit::xasdata::batch::ReduceParams;
use feffit::xasdata::process::change_data_type;
use feffit::xasdata::{DataType, XasGroup};

use crate::group_tools::{GroupChange, Scope, has_mu};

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

pub struct DataTypeWindow {
    pub open: bool,
    scope: Scope,
    to: Kind,
    note: Option<String>,
}

impl Default for DataTypeWindow {
    fn default() -> Self {
        Self {
            open: false,
            scope: Scope::Current,
            to: Kind::Mu,
            note: None,
        }
    }
}

/// Give `targets` the data type `to`, each computed again with its settings
/// (else `fallback`'s); a group that fails to compute keeps its old type.
/// Returns the changes and what happened, an error when every group to
/// change failed.
fn change(
    groups: &[XasGroup],
    targets: &[usize],
    to: Kind,
    fallback: &ReduceParams,
) -> Result<(Vec<GroupChange>, String), String> {
    let (data_type, normalized) = to.flags();
    let mut out = Vec::new();
    let mut kept = Vec::new();
    for &i in targets {
        let mut g = groups[i].clone();
        if (g.data_type, g.normalized) == (data_type, normalized) {
            continue;
        }
        match change_data_type(&mut g, data_type, normalized, fallback) {
            Ok(()) => out.push(GroupChange::Replace(i, g)),
            Err(e) => kept.push(format!("{}: {e}", groups[i].label)),
        }
    }
    let mut msg = format!("{} group(s) changed to {}", out.len(), to.label());
    if !kept.is_empty() {
        msg.push_str(&format!(
            "; not changed, as they failed to compute: {}",
            kept.join("; ")
        ));
        if out.is_empty() {
            return Err(msg);
        }
    }
    Ok((out, msg))
}

impl DataTypeWindow {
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
        crate::window::detached_with_action(
            ctx,
            "data_type",
            "Data type",
            &mut open,
            [360.0, 360.0],
            |ui| {
                ui.label("Change the data type of:");
                for s in Scope::ALL {
                    ui.radio_value(&mut self.scope, s, s.label());
                }
                ui.separator();
                ui.label("to:");
                for k in Kind::ALL {
                    ui.radio_value(&mut self.to, k, k.label())
                        .on_hover_text(k.hover());
                }
                ui.separator();
                for &i in &picked {
                    ui.label(format!("{} — {}", groups[i].label, describe(&groups[i])));
                }
                if picked.is_empty() {
                    ui.weak("No group with μ(E) here.");
                }
            },
            |ui| {
                clicked |= ui
                    .add_enabled(!picked.is_empty(), egui::Button::new("Change"))
                    .on_hover_text(
                        "Each group is computed again as its new type, with its settings",
                    )
                    .clicked();
                if let Some(n) = &note {
                    ui.label(n);
                }
            },
        );
        self.open = open;
        if clicked && !picked.is_empty() {
            let (changes, msg) =
                change(groups, &picked, self.to, fallback).unwrap_or_else(|m| (Vec::new(), m));
            self.note = Some(msg);
            return changes;
        }
        Vec::new()
    }

    /// MCP `data_type`: give the groups named, else those of `scope`, the
    /// data type `to`.
    pub fn apply_mcp(
        &mut self,
        groups: &[XasGroup],
        current: Option<usize>,
        checked: &[usize],
        fallback: &ReduceParams,
        a: &crate::mcp::DataTypeArgs,
    ) -> Result<(String, Vec<GroupChange>), String> {
        let (to, scope, picked) = self.check_mcp(groups, current, checked, a)?;
        self.open = true;
        self.to = to;
        self.scope = scope;
        let r = change(groups, &picked, self.to, fallback);
        self.note = Some(match &r {
            Ok((_, m)) | Err(m) => m.clone(),
        });
        let (changes, msg) = r?;
        Ok((msg, changes))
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
                self.scope,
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
