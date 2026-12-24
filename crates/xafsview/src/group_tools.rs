//! What the Athena tool windows share: the group changes they hand back to
//! the app, which alone writes the session, and their group pickers.

mod saved;

use std::collections::HashSet;

use eframe::egui;
use feffit::xasdata::XasGroup;
use feffit::xasdata::process::align::AlignWith;
use rmcp::schemars;

use crate::limit::Given;

use crate::failures::Failures;
use crate::plot::RED;
use crate::session::{Groups, Input, Since, Stamp};
use crate::widgets::{keyed_row, keyed_rows, when_some};

/// A change a tool window asks of the session's group list.
#[derive(Debug)]
pub enum GroupChange {
    /// A group the tool made, added at the end.
    Add(XasGroup),
    /// A group the tool changed, put back at its index.
    Replace(usize, XasGroup),
}

/// A group picked, or none. The pick is of the group itself and not of its
/// place, so no change to the list moves it to another group; once the group
/// is removed nothing is picked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pick(Option<u64>);

impl Pick {
    /// The group at `place`, which must be in the list.
    pub fn of(groups: &Groups, place: Option<usize>) -> Self {
        Self(place.map(|i| groups.stamp(i).id()))
    }

    /// The place of the group now.
    pub fn at(self, groups: &Groups) -> Option<usize> {
        groups.with_id(self.0?)
    }

    pub fn get(self, groups: &Groups) -> Option<&XasGroup> {
        self.at(groups).map(|i| &groups[i])
    }

    /// [`group_combo`] over this pick, with what is wrong with the E0 of the
    /// group picked under it.
    pub fn combo(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        groups: &Groups,
        ok: impl Fn(&XasGroup) -> bool,
    ) -> bool {
        self.combo_about(ui, label, groups, ok, Some(AlignWith::Mu))
    }

    /// [`combo`](Self::combo) of a group worked about the E0 of its spectrum
    /// `about`; `None` where the window itself says when it is.
    pub fn combo_about(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        groups: &Groups,
        ok: impl Fn(&XasGroup) -> bool,
        about: Option<AlignWith>,
    ) -> bool {
        let mut at = self.at(groups);
        let changed = group_combo(ui, label, groups, &mut at, ok);
        if changed {
            *self = Self::of(groups, at);
        }
        let with = about.unwrap_or(AlignWith::Mu);
        show_e0_notes(ui, label, groups, about.and(at), with);
        changed
    }
}

/// The groups with a check mark, each marked itself as a [`Pick`] is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Marks(HashSet<u64>);

impl Marks {
    /// The groups at `places`, which must be in the list.
    pub fn of(groups: &Groups, places: impl IntoIterator<Item = usize>) -> Self {
        Self(places.into_iter().map(|i| groups.stamp(i).id()).collect())
    }

    pub fn has(&self, groups: &Groups, place: usize) -> bool {
        self.0.contains(&groups.stamp(place).id())
    }

    pub fn set(&mut self, groups: &Groups, place: usize, on: bool) {
        let id = groups.stamp(place).id();
        if on {
            self.0.insert(id);
        } else {
            self.0.remove(&id);
        }
    }

    /// The places of the groups now, in the order of the list.
    pub fn places(&self, groups: &Groups) -> Vec<usize> {
        (0..groups.len()).filter(|&i| self.has(groups, i)).collect()
    }
}

/// What a run of a tool window came to, or the user set by hand, readable only
/// while the window's settings are those it was for: a change of one needs to
/// tell no holder, as with [`Held`](crate::session::Held) and the groups.
#[derive(Clone, Debug)]
pub struct Said<S, T>(Option<Saying<S, T>>);

#[derive(Clone, Debug)]
struct Saying<S, T> {
    with: S,
    said: T,
}

impl<S, T> Default for Said<S, T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<S: PartialEq, T> Said<S, T> {
    pub fn new(with: S, said: T) -> Self {
        Self(Some(Saying { with, said }))
    }

    pub fn get(&self, now: &S) -> Option<&T> {
        let Saying { with, said } = self.0.as_ref()?;
        (with == now).then_some(said)
    }

    /// What was said, whatever the settings are now. To tell that it is there,
    /// not to show it.
    pub fn held(&self) -> Option<&T> {
        self.0.as_ref().map(|saying| &saying.said)
    }

    pub fn get_mut(&mut self, now: &S) -> Option<&mut T> {
        let Saying { with, said } = self.0.as_mut()?;
        (with == now).then_some(said)
    }

    /// What is said under `now`, over what was under other settings.
    pub fn at(&mut self, now: S) -> &mut T
    where
        T: Default,
    {
        self.0 = self.0.take().filter(|saying| saying.with == now);
        let new = || Saying {
            with: now,
            said: T::default(),
        };
        &mut self.0.get_or_insert_with(new).said
    }
}

/// What is wrong with the E0s the shown groups are worked about, each found
/// again only once its group changed: finding it normalizes the group, too slow
/// for each frame.
#[derive(Clone, Default)]
pub struct E0Note(Vec<((Stamp, AlignWith), Option<String>)>);

impl E0Note {
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        groups: &Groups,
        at: impl IntoIterator<Item = usize>,
        with: AlignWith,
    ) {
        let held = std::mem::take(&mut self.0);
        for (n, i) in at.into_iter().enumerate() {
            let now = (groups.stamp(i), with);
            // Mostly the one that was in its place.
            let mut held = held.iter().skip(n).chain(&held);
            let note = match held.find(|(of, _)| *of == now) {
                Some((_, note)) => note.clone(),
                None => e0_line(&groups[i], with),
            };
            self.0.push((now, note));
        }
        let notes: Vec<&str> = self.0.iter().filter_map(|(_, n)| n.as_deref()).collect();
        when_some(ui, (!notes.is_empty()).then_some(notes), |ui, notes| {
            ui.colored_label(ui.visuals().warn_fg_color, notes.join("\n"))
        });
    }
}

/// [`E0Note::show`] of the groups `picker` has picked, by a note egui holds.
pub fn show_e0_notes(
    ui: &mut egui::Ui,
    picker: &str,
    groups: &Groups,
    at: impl IntoIterator<Item = usize>,
    with: AlignWith,
) {
    let id = ui.scope_id().with(("e0_note", picker));
    let mut note: E0Note = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    note.show(ui, groups, at, with);
    ui.data_mut(|d| d.insert_temp(id, note));
}

/// What is wrong with the E0 set for the spectrum `with` of `g`, by its name.
pub fn e0_line(g: &XasGroup, with: AlignWith) -> Option<String> {
    let note = with.e0_note(g)?;
    Some(format!("{}: {note}", g.label))
}

/// A line on each of `groups` with something wrong with the E0 set for it, a
/// group there twice once.
pub fn e0_lines<'a>(groups: impl IntoIterator<Item = &'a XasGroup>) -> Vec<String> {
    e0_lines_on(groups.into_iter().map(|g| (g, AlignWith::Mu)))
}

fn e0_lines_on<'a>(groups: impl Iterator<Item = (&'a XasGroup, AlignWith)>) -> Vec<String> {
    let mut lines = Vec::new();
    for line in groups.filter_map(|(g, with)| e0_line(g, with)) {
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    lines
}

/// One of the [`e0_lines`] with its group, for a result to keep.
#[derive(Clone, Debug)]
pub struct KeptE0Note {
    pub of: Input,
    pub line: String,
}

/// The [`e0_lines`] of the groups at `places`, as they are at a result's run.
pub fn e0_notes(groups: &Groups, places: impl IntoIterator<Item = usize>) -> Vec<KeptE0Note> {
    let mut seen = HashSet::new();
    let places = places.into_iter().filter(|&i| seen.insert(i));
    let note = |i| {
        Some(KeptE0Note {
            of: groups.input(i),
            line: e0_line(&groups[i], AlignWith::Mu)?,
        })
    };
    places.filter_map(note).collect()
}

/// Those of a result's `notes` whose groups the window's controls do not show,
/// as they tell of the E0s of theirs.
pub fn show_kept_e0_notes(
    ui: &mut egui::Ui,
    groups: &Groups,
    notes: &[KeptE0Note],
    in_controls: impl Fn(usize) -> bool,
) {
    let hidden = |of: &Input| !groups.place_of(of).is_some_and(&in_controls);
    let lines: Vec<&str> = (notes.iter().filter(|note| hidden(&note.of)))
        .map(|note| note.line.as_str())
        .collect();
    if !lines.is_empty() {
        ui.colored_label(ui.visuals().warn_fg_color, lines.join("\n"));
    }
}

/// The mark of a result shown on the screen, which stands above it.
pub fn show_mark(ui: &mut egui::Ui, since: &Since) {
    let mark = since.short_mark().zip(since.mark());
    crate::widgets::when_some(ui, mark, |ui, (short, all)| {
        ui.colored_label(ui.visuals().warn_fg_color, format!("⚠ {short}"))
            .on_hover_text(all);
    });
}

/// [`e0_lines`] as a report's tail.
pub fn e0_tails<'a>(groups: impl IntoIterator<Item = &'a XasGroup>) -> String {
    tails(e0_lines(groups))
}

pub fn tails(lines: Vec<String>) -> String {
    lines.iter().map(|line| format!("; {line}")).collect()
}

/// A line on `g` with everything to tell of how it was reduced, less what it
/// told `before`.
pub fn note_line(g: &XasGroup, before: &[String]) -> Option<String> {
    let mut notes = g.notes();
    notes.retain(|note| !before.contains(note));
    (!notes.is_empty()).then(|| format!("{}: {}", g.label, notes.join("; ")))
}

/// The [`note_line`] of `g` as a report's tail.
pub fn note_tail(g: &XasGroup) -> String {
    tails(note_line(g, &[]).into_iter().collect())
}

/// What a tool replies: its report and the changes it asks for.
pub type Reply = Result<(String, Vec<GroupChange>), String>;

/// A result worked about the E0 of some groups. It is replied with what is
/// wrong with those E0s, whatever became of the groups made of it.
pub struct Worked<'g> {
    text: String,
    about: Vec<(&'g XasGroup, AlignWith)>,
}

impl<'g> Worked<'g> {
    pub fn new(text: String, about: impl IntoIterator<Item = &'g XasGroup>) -> Self {
        Self::on(text, AlignWith::Mu, about)
    }

    /// [`new`](Self::new) of the E0 of the spectrum `with` of each group.
    pub fn on(
        text: String,
        with: AlignWith,
        about: impl IntoIterator<Item = &'g XasGroup>,
    ) -> Self {
        let about = about.into_iter().map(|g| (g, with)).collect();
        Self { text, about }
    }

    /// This result, then `more`.
    pub fn then(mut self, more: Self) -> Self {
        self.text.push_str(&format!("; {}", more.text));
        self.about.extend(more.about);
        self
    }

    /// The reply where nothing was to be made of it.
    pub fn alone(self) -> (String, Vec<GroupChange>) {
        (self.told(&[]), Vec::new())
    }

    /// The reply with the group made of it, or with why there is none.
    pub fn with_group(mut self, made: Result<XasGroup, String>) -> Reply {
        match made {
            Ok(g) => {
                self.text.push_str(&format!("; made {:?}", g.label));
                self.with_changes(vec![GroupChange::Add(g)])
            }
            Err(e) => Err(format!("{e}\n{}", self.told(&[]))),
        }
    }

    /// The reply with the changes it came to: none is a failure its text gives
    /// the reason of.
    pub fn with_changes(self, changes: Vec<GroupChange>) -> Reply {
        let text = self.told(&changes);
        if changes.is_empty() {
            return Err(text);
        }
        Ok((text, changes))
    }

    /// Its text and the notes, less those a group added tells itself.
    fn told(&self, changes: &[GroupChange]) -> String {
        let told = |g: &XasGroup| {
            changes
                .iter()
                .any(|c| matches!(c, GroupChange::Add(made) if made.tells_e0_of(g)))
        };
        let about = self.about.iter().copied().filter(|(g, _)| !told(g));
        self.text.clone() + &tails(e0_lines_on(about))
    }
}

/// A report's tail counting those of `groups` that have each note of
/// [`XasGroup::notes`].
pub fn note_counts<'a>(groups: impl Iterator<Item = &'a XasGroup> + Clone) -> String {
    type Note = fn(&XasGroup) -> Option<String>;
    let notes: [(Note, &str); 6] = [
        (
            XasGroup::e0_note,
            "with an E₀ set outside the data or before a shift",
        ),
        (XasGroup::standard_note, "with a short χ(k) standard"),
        (
            XasGroup::background_note,
            "with a background whose search gave up",
        ),
        (
            XasGroup::background_window_note,
            "with a background window that lets nothing through",
        ),
        (
            XasGroup::ft_window_note,
            "with a k window that leaves χ(R) at 0",
        ),
        (
            XasGroup::back_ft_window_note,
            "with an R window that leaves χ(q) at 0",
        ),
    ];
    let count = |(note, what): (Note, &str)| {
        let with = groups.clone().filter(|g| note(g).is_some()).count();
        (with > 0).then(|| format!(", {with} {what}"))
    };
    notes.into_iter().filter_map(count).collect()
}

/// What a run over several groups did, and on which of them it failed.
#[derive(Debug)]
pub struct Report {
    pub done: Option<String>,
    /// What the failures are said to be, such as "not set".
    pub undone: &'static str,
    pub failures: Failures,
}

impl Report {
    pub fn failed(&self, groups: &Groups) -> Option<String> {
        let failed = self.failures.joined(groups, "; ")?;
        Some(format!("{}: {failed}", self.undone))
    }

    pub fn show(&self, ui: &mut egui::Ui, groups: &Groups) {
        if let Some(done) = &self.done {
            ui.label(done);
        }
        if let Some(failed) = self.failed(groups) {
            ui.colored_label(RED, failed);
        }
    }

    pub fn text(&self, groups: &Groups) -> String {
        let lines: Vec<String> = [self.done.clone(), self.failed(groups)]
            .into_iter()
            .flatten()
            .collect();
        lines.join("; ")
    }
}

/// What a window that makes a group of its result shows: the result or why
/// there is none, then what became of the group, its name or why it was not
/// made.
pub struct Outcome<T> {
    pub result: Result<T, String>,
    pub group: Option<Result<String, String>>,
}

impl<T> Outcome<T> {
    pub fn new(result: Result<T, String>) -> Self {
        Self {
            result,
            group: None,
        }
    }

    pub fn show(&self, ui: &mut egui::Ui) {
        match (&self.result, &self.group) {
            (Err(e), _) | (_, Some(Err(e))) => {
                ui.colored_label(RED, e);
            }
            (_, Some(Ok(label))) => {
                ui.label(format!("made {label:?}"));
            }
            _ => {}
        }
    }
}

/// A combo over the groups `ok` accepts. Returns whether the pick changed.
pub fn group_combo(
    ui: &mut egui::Ui,
    label: &str,
    groups: &Groups,
    sel: &mut Option<usize>,
    ok: impl Fn(&XasGroup) -> bool,
) -> bool {
    let before = *sel;
    let shown = sel
        .and_then(|i| groups.get(i))
        .map_or("— pick —", |g| g.label.as_str());
    labelled_combo(ui, label, shown, |ui| {
        let offered = (0..groups.len()).filter(|&i| ok(&groups[i]));
        group_rows(ui, groups, offered, |ui, i| {
            ui.selectable_value(sel, Some(i), &groups[i].label);
        });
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

/// A group: its label or, as get_results and data list it, its index (a
/// number). A label several groups share is refused with their indices.
// Sealed: only `pick` reads it.
#[derive(Clone, Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct GroupRef(LabelOrIndex);

#[derive(Clone, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(untagged, expecting = "a group is given by its label or its index")]
#[schemars(inline)]
enum LabelOrIndex {
    Label(String),
    Index(Given<usize>),
}

#[cfg(test)]
impl From<&str> for GroupRef {
    fn from(label: &str) -> Self {
        Self(LabelOrIndex::Label(label.to_owned()))
    }
}

/// The index of the group `given` names among those `ok` accepts, as the
/// pickers offer them; `what` names what it must have.
pub fn pick(
    groups: &[XasGroup],
    given: &GroupRef,
    ok: impl Fn(&XasGroup) -> bool,
    what: &str,
) -> Result<usize, String> {
    match &given.0 {
        LabelOrIndex::Label(label) => {
            let labelled = (0..groups.len()).filter(|&i| groups[i].label == *label);
            only(labelled.filter(|&i| ok(&groups[i])), "groups", label)?
                .ok_or_else(|| format!("no group {label:?} with {what}"))
        }
        LabelOrIndex::Index(i) => having(groups, i.index("group", groups.len())?, ok, what),
    }
}

fn having(
    groups: &[XasGroup],
    i: usize,
    ok: impl Fn(&XasGroup) -> bool,
    what: &str,
) -> Result<usize, String> {
    if ok(&groups[i]) {
        Ok(i)
    } else {
        Err(format!("group {i} {:?} has no {what}", groups[i].label))
    }
}

/// The group `given` names, as [`pick`] finds it, else the one `kept` from
/// before. That one may have lost `what` since, or have been picked for
/// something else, which a call that `reads` it refuses.
pub fn pick_or_kept(
    groups: &Groups,
    given: &Option<GroupRef>,
    kept: Pick,
    reads: bool,
    ok: impl Fn(&XasGroup) -> bool,
    what: &str,
) -> Result<Pick, String> {
    let i = match given {
        Some(given) => Some(pick(groups, given, ok, what)?),
        None => {
            let kept = kept.at(groups);
            kept.map(|i| having(groups, i, |g| !reads || ok(g), what))
                .transpose()?
        }
    };
    Ok(Pick::of(groups, i))
}

/// [`pick_or_kept`] of the groups with a check mark.
pub fn marks_or_kept(
    groups: &Groups,
    given: &Option<Vec<GroupRef>>,
    kept: &Marks,
    reads: bool,
    ok: impl Fn(&XasGroup) -> bool,
    what: &str,
) -> Result<Marks, String> {
    if let Some(given) = given {
        return Ok(Marks::of(groups, pick_each(groups, given, ok, what)?));
    }
    for i in kept.places(groups) {
        having(groups, i, |g| !reads || ok(g), what)?;
    }
    Ok(kept.clone())
}

/// The one index in `labelled`, the `things` with this label.
pub fn only(
    labelled: impl Iterator<Item = usize>,
    things: &str,
    label: &str,
) -> Result<Option<usize>, String> {
    let labelled: Vec<usize> = labelled.collect();
    match labelled[..] {
        [] => Ok(None),
        [i] => Ok(Some(i)),
        _ => Err(format!(
            "{things} {labelled:?} are labelled {label:?}: give the index of the one meant"
        )),
    }
}

/// [`pick`] each of `given`, a group named twice once, in the order first
/// named.
pub fn pick_each(
    groups: &[XasGroup],
    given: &[GroupRef],
    ok: impl Fn(&XasGroup) -> bool,
    what: &str,
) -> Result<Vec<usize>, String> {
    let mut out = Vec::new();
    for g in given {
        let i = pick(groups, g, &ok, what)?;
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
        let left_out = self.targets(groups, current, checked, |g| !has_mu(g));
        without(groups, &left_out, "μ(E)")
    }
}

/// What a reply adds on the groups at `left_out`, which lack `what`.
pub fn without(groups: &[XasGroup], left_out: &[usize], what: &str) -> String {
    let labels: Vec<&str> = left_out.iter().map(|&i| &*groups[i].label).collect();
    without_labels(&labels, what)
}

/// [`without`] of the groups a result left out.
pub fn without_inputs(left_out: &[Input], what: &str) -> String {
    let labels: Vec<&str> = left_out.iter().map(|g| &*g.label).collect();
    without_labels(&labels, what)
}

fn without_labels(labels: &[&str], what: &str) -> String {
    if labels.is_empty() {
        return String::new();
    }
    format!("; without {what}: {}", labels.join(", "))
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

/// The marked groups among those `ok` accepts.
pub fn checked(groups: &Groups, marks: &Marks, ok: impl Fn(&XasGroup) -> bool) -> Vec<usize> {
    let mut places = marks.places(groups);
    places.retain(|&i| ok(&groups[i]));
    places
}

/// A [`keyed_row`] of the group at `i`.
pub fn group_row<R>(
    ui: &mut egui::Ui,
    groups: &Groups,
    i: usize,
    row: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    keyed_row(ui, groups.stamp(i).id(), row)
}

/// [`keyed_rows`] of the groups at `places`.
pub fn group_rows(
    ui: &mut egui::Ui,
    groups: &Groups,
    places: impl IntoIterator<Item = usize>,
    row: impl FnMut(&mut egui::Ui, usize),
) {
    keyed_rows(ui, places, |&i| groups.stamp(i).id(), row);
}

/// Checkboxes over the groups, enabled for those `ok` accepts, with `why` on
/// the others. Returns whether a box changed.
pub fn group_checkboxes(
    ui: &mut egui::Ui,
    groups: &Groups,
    marks: &mut Marks,
    ok: impl Fn(&XasGroup) -> bool,
    why: &str,
) -> bool {
    let mut changed = false;
    group_rows(ui, groups, 0..groups.len(), |ui, i| {
        let usable = ok(&groups[i]);
        let mut on = marks.has(groups, i);
        let resp = ui.add_enabled(usable, egui::Checkbox::new(&mut on, &groups[i].label));
        if resp.changed() {
            marks.set(groups, i, on);
            changed = true;
        }
        if !usable {
            resp.on_disabled_hover_text(why);
        }
    });
    changed
}
