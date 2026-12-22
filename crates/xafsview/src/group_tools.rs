//! What the Athena tool windows share: the group changes they hand back to
//! the app, which alone writes the session, and their group pickers.

use eframe::egui;
use feffit::xasdata::XasGroup;

/// A change a tool window asks of the session's group list.
#[derive(Debug)]
pub enum GroupChange {
    /// A group the tool made, added at the end.
    Add(XasGroup),
    /// A group the tool changed, put back at its index.
    Replace(usize, XasGroup),
}

/// A combo over the groups `ok` accepts. Returns whether the pick changed.
pub fn group_combo(
    ui: &mut egui::Ui,
    label: &str,
    groups: &[XasGroup],
    sel: &mut Option<usize>,
    ok: impl Fn(&XasGroup) -> bool,
) -> bool {
    let before = *sel;
    let shown = sel
        .and_then(|i| groups.get(i))
        .map_or("— pick —", |g| g.label.as_str());
    labelled_combo(ui, label, shown, |ui| {
        for (i, g) in groups.iter().enumerate() {
            if ok(g) {
                ui.selectable_value(sel, Some(i), &g.label);
            }
        }
    });
    *sel != before
}

/// A combo with its label above it: a combo grows to its text, so a group
/// label beside it is squeezed into a narrow wrapped column.
pub fn labelled_combo(
    ui: &mut egui::Ui,
    label: &str,
    shown: &str,
    menu: impl FnOnce(&mut egui::Ui),
) {
    let l = ui.label(label);
    egui::ComboBox::from_id_salt(label)
        .selected_text(shown)
        .show_ui(ui, menu)
        .response
        .labelled_by(l.id);
}

/// The index of the group labelled `label` that `ok` accepts, as the pickers
/// offer it (MCP picks by label); `what` names what it must have.
pub fn pick(
    groups: &[XasGroup],
    label: &str,
    ok: impl Fn(&XasGroup) -> bool,
    what: &str,
) -> Result<usize, String> {
    groups
        .iter()
        .position(|g| g.label == label && ok(g))
        .ok_or_else(|| format!("no group {label:?} with {what}"))
}

/// [`pick`] each of `labels`, a group named twice once, in the order first
/// named.
pub fn pick_each(
    groups: &[XasGroup],
    labels: &[String],
    ok: impl Fn(&XasGroup) -> bool,
    what: &str,
) -> Result<Vec<usize>, String> {
    let mut out = Vec::new();
    for l in labels {
        let i = pick(groups, l, &ok, what)?;
        if !out.contains(&i) {
            out.push(i);
        }
    }
    Ok(out)
}

/// The groups a tool acts on, as Athena's menus offer them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Current,
    Checked,
    All,
}

impl Scope {
    pub const ALL: [Scope; 3] = [Scope::Current, Scope::Checked, Scope::All];

    pub fn label(self) -> &'static str {
        match self {
            Scope::Current => "current group",
            Scope::Checked => "checked groups",
            Scope::All => "all groups",
        }
    }

    /// The scope MCP names, the current group when it names none.
    pub fn named(name: Option<&str>) -> Result<Scope, String> {
        match name.unwrap_or("current") {
            "current" => Ok(Scope::Current),
            "checked" => Ok(Scope::Checked),
            "all" => Ok(Scope::All),
            other => Err(format!("unknown scope {other:?}; current, checked or all")),
        }
    }

    /// The groups of this scope that `ok` accepts.
    pub fn targets(
        self,
        groups: &[XasGroup],
        current: Option<usize>,
        checked: &[usize],
        ok: impl Fn(&XasGroup) -> bool,
    ) -> Vec<usize> {
        let picked: Vec<usize> = match self {
            Scope::Current => current.into_iter().collect(),
            Scope::Checked => checked.to_vec(),
            Scope::All => (0..groups.len()).collect(),
        };
        picked
            .into_iter()
            .filter(|&i| groups.get(i).is_some_and(&ok))
            .collect()
    }

    /// What a reply about the μ(E) of this scope's groups adds on those that
    /// have none.
    pub fn without_mu(
        self,
        groups: &[XasGroup],
        current: Option<usize>,
        checked: &[usize],
    ) -> String {
        let without = self.targets(groups, current, checked, |g| !has_mu(g));
        if without.is_empty() {
            return String::new();
        }
        let labels: Vec<&str> = without.iter().map(|&i| &*groups[i].label).collect();
        format!("; without μ(E): {}", labels.join(", "))
    }
}

pub fn has_mu(g: &XasGroup) -> bool {
    g.mu.len() > 1 && g.mu.len() == g.energy.len()
}

pub fn has_norm(g: &XasGroup) -> bool {
    has_mu(g) && g.norm.as_ref().is_some_and(|n| n.len() == g.energy.len())
}

pub fn has_chi(g: &XasGroup) -> bool {
    g.k.as_ref()
        .zip(g.chi.as_ref())
        .is_some_and(|(k, c)| k.len() > 1 && k.len() == c.len())
}

/// The selected entries of a per-group flag vector kept the length of
/// `groups`, among those `ok` accepts.
pub fn checked(groups: &[XasGroup], flags: &[bool], ok: impl Fn(&XasGroup) -> bool) -> Vec<usize> {
    (0..groups.len())
        .filter(|&i| flags.get(i).copied().unwrap_or(false) && ok(&groups[i]))
        .collect()
}

/// Checkboxes over the groups, enabled for those `ok` accepts, with `why` on
/// the others. Returns whether a box changed.
pub fn group_checkboxes(
    ui: &mut egui::Ui,
    groups: &[XasGroup],
    flags: &mut Vec<bool>,
    ok: impl Fn(&XasGroup) -> bool,
    why: &str,
) -> bool {
    flags.resize(groups.len(), false);
    let mut changed = false;
    for (i, g) in groups.iter().enumerate() {
        let usable = ok(g);
        let resp = ui.add_enabled(usable, egui::Checkbox::new(&mut flags[i], &g.label));
        changed |= resp.changed();
        if !usable {
            resp.on_disabled_hover_text(why);
        }
    }
    changed
}
