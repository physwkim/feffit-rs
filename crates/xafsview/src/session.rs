//! The loaded groups, their selection and the working folders, with every
//! write to a group stamped: what was computed from a group can tell by the
//! stamp whether the group is still as it was.

mod saved;

use std::collections::HashSet;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::ops::Deref;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use feffit::xasdata::{Folders, XasGroup};

use crate::chi_io::one_line;

/// One state of one group: `id` is the group's for its life in the list, `name`
/// is new after each [`Session::rename`] and `rev` after any other change to it.
/// No two states share a stamp, of one run or of two: a project file has the
/// stamps as they are, and one read back is still of the state it was given to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    id: u64,
    rev: u64,
    name: u64,
}

impl Stamp {
    /// Of the group, whatever changes it: no group had it before.
    pub fn id(self) -> u64 {
        self.id
    }

    /// Whether both are states of one group.
    pub fn same_group(self, other: Self) -> bool {
        self.id == other.id
    }

    /// Whether both are of one group with no change between them but of its
    /// name.
    pub fn same_but_name(self, other: Self) -> bool {
        (self.id, self.rev) == (other.id, other.rev)
    }
}

/// A number never given before, by this run or an earlier one. It is not 0.
pub(crate) fn fresh() -> u64 {
    static NEXT: LazyLock<AtomicU64> = LazyLock::new(|| AtomicU64::new(first()));
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Where the numbers of a run start, at random: of 2⁶² places, so that those
/// of two runs do not meet, and with as many left to count on to below 2⁶³,
/// where the whole numbers of a project end.
fn first() -> u64 {
    start(RandomState::new().build_hasher().finish())
}

fn start(random: u64) -> u64 {
    (random >> 2) + 1
}

/// A group a result was computed from, with the label it had then. Two are
/// equal when they are of one group, changed since or not.
#[derive(Clone, Debug)]
pub struct Input {
    stamp: Stamp,
    pub label: String,
}

impl PartialEq for Input {
    fn eq(&self, other: &Self) -> bool {
        self.stamp.same_group(other.stamp)
    }
}

/// Where the group of a [`Stamp`] is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// At this place, as it was.
    Same(usize),
    /// At this place, changed since.
    Changed(usize),
    Removed,
}

/// The loaded spectra, in load order, each with its [`Stamp`]. Reads as a slice
/// of groups; only [`Session`] writes it, so no group changes under its stamp.
#[derive(Clone, Default)]
pub struct Groups {
    list: Vec<XasGroup>,
    /// One per group of `list`.
    stamps: Vec<Stamp>,
    /// New after each write.
    rev: u64,
}

impl Deref for Groups {
    type Target = [XasGroup];

    fn deref(&self) -> &[XasGroup] {
        &self.list
    }
}

impl Groups {
    /// The stamp of the group at `i`, which must be in the list.
    pub fn stamp(&self, i: usize) -> Stamp {
        self.stamps[i]
    }

    pub fn find(&self, of: Stamp) -> Found {
        match self.stamps.iter().position(|s| s.same_group(of)) {
            Some(i) if self.stamps[i] == of => Found::Same(i),
            Some(i) => Found::Changed(i),
            None => Found::Removed,
        }
    }

    /// Where the group of this [`Stamp::id`] is; `None` once removed.
    pub fn with_id(&self, id: u64) -> Option<usize> {
        self.stamps.iter().position(|s| s.id == id)
    }

    /// Where the group of `of` is, changed since or not; `None` once removed.
    pub fn place(&self, of: Stamp) -> Option<usize> {
        match self.find(of) {
            Found::Same(i) | Found::Changed(i) => Some(i),
            Found::Removed => None,
        }
    }

    /// The stamps of the groups at `places`; a place outside the list has none.
    pub fn stamps(&self, places: impl IntoIterator<Item = usize>) -> Vec<Stamp> {
        places
            .into_iter()
            .filter_map(|i| self.stamps.get(i).copied())
            .collect()
    }

    /// The group at `i`, which must be in the list, as a result computed from
    /// it now names it.
    pub fn input(&self, i: usize) -> Input {
        Input {
            stamp: self.stamps[i],
            label: self.list[i].label.clone(),
        }
    }

    pub fn inputs(&self, places: &[usize]) -> Vec<Input> {
        places.iter().map(|&i| self.input(i)).collect()
    }

    /// Where the group of `of` is; `None` once removed.
    pub fn place_of(&self, of: &Input) -> Option<usize> {
        self.place(of.stamp)
    }

    /// Whether the list was written since `seen`, which is then up to date.
    pub fn written_since(&self, seen: &mut u64) -> bool {
        std::mem::replace(seen, self.rev) != self.rev
    }

    fn push(&mut self, g: XasGroup) -> usize {
        self.list.push(g);
        self.stamps.push(Stamp {
            id: fresh(),
            rev: fresh(),
            name: fresh(),
        });
        self.rev = fresh();
        self.list.len() - 1
    }

    fn change<R>(&mut self, i: usize, f: impl FnOnce(&mut XasGroup) -> R) -> Option<R> {
        let g = self.list.get_mut(i)?;
        self.stamps[i].rev = fresh();
        self.rev = fresh();
        Some(f(g))
    }

    fn rename(&mut self, i: usize, label: String) {
        self.list[i].label = label;
        self.stamps[i].name = fresh();
        self.rev = fresh();
    }

    fn since(&self, result: &impl Computed) -> Since {
        let mut since = Since {
            read_marked: result.read_marked(),
            ..Since::default()
        };
        let mut seen = HashSet::new();
        let used = result.used().into_iter().map(|of| (of, true));
        let skipped = result.skipped().into_iter().map(|of| (of, false));
        // Most often the groups are still in the order they were taken in.
        let mut next = 0;
        for (of, used) in used.chain(skipped) {
            if !seen.insert(of.stamp.id) {
                continue;
            }
            let mut places = (next..self.stamps.len()).chain(0..next);
            let Some(i) = places.find(|&i| self.stamps[i].same_group(of.stamp)) else {
                if used {
                    since.removed.push(one_line(&of.label));
                }
                continue;
            };
            next = i + 1;
            if !self.stamps[i].same_but_name(of.stamp) {
                let mut named = one_line(&of.label);
                let now = &self.list[i].label;
                if *now != of.label {
                    named.push_str(&format!(" (now {})", one_line(now)));
                }
                since.changed.push(named);
            }
        }
        since
    }
}

/// The groups as a unit test of a window makes them.
#[cfg(test)]
impl From<Vec<XasGroup>> for Groups {
    fn from(list: Vec<XasGroup>) -> Self {
        let mut groups = Groups::default();
        for g in list {
            groups.push(g);
        }
        groups
    }
}

/// A value computed from groups, readable only while each of them is in the
/// list as it was then: a change or a removal needs to tell no holder.
#[derive(Clone, Debug)]
pub struct Held<T>(Option<Holding<T>>);

#[derive(Clone, Debug)]
struct Holding<T> {
    value: T,
    of: Vec<Stamp>,
}

impl<T> Default for Held<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T> Held<T> {
    pub fn new(value: T, of: Vec<Stamp>) -> Self {
        Self(Some(Holding { value, of }))
    }

    pub fn get(&self, groups: &Groups) -> Option<&T> {
        let Holding { value, of } = self.0.as_ref()?;
        holds(groups, of).then_some(value)
    }

    pub fn get_mut(&mut self, groups: &Groups) -> Option<&mut T> {
        let Holding { value, of } = self.0.as_mut()?;
        holds(groups, of).then_some(value)
    }

    /// The groups the value was computed from; none when nothing is held.
    pub fn of(&self) -> &[Stamp] {
        self.0.as_ref().map_or(&[], |held| &held.of)
    }

    pub fn clear(&mut self) {
        self.0 = None;
    }
}

fn holds(groups: &Groups, of: &[Stamp]) -> bool {
    of.iter().all(|s| groups.stamps.contains(s))
}

/// A result the user ran, which names the groups it was asked for.
pub trait Computed {
    /// Each group it was computed from.
    fn used(&self) -> Vec<&Input>;

    /// Each group it had to leave out. Once that changes another run may take
    /// it in; without it another run gives the same.
    fn skipped(&self) -> Vec<&Input>;

    /// Whether it was read from a file it was saved to with a mark.
    fn read_marked(&self) -> bool {
        false
    }
}

/// A result the user ran. Unlike a [`Held`] value it stays when a group it was
/// computed from changes or goes, and every reader is told so with the value.
#[derive(Clone, Debug)]
pub struct Kept<T>(Option<T>);

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: Computed> Kept<T> {
    pub fn new(value: T) -> Self {
        Self(Some(value))
    }

    pub fn get(&self, groups: &Groups) -> Option<(&T, Since)> {
        let value = self.0.as_ref()?;
        Some((value, groups.since(value)))
    }

    pub fn get_mut(&mut self, groups: &Groups) -> Option<(&mut T, Since)> {
        let value = self.0.as_mut()?;
        let since = groups.since(value);
        Some((value, since))
    }

    pub fn clear(&mut self) {
        self.0 = None;
    }
}

/// The mark of a result in the heading of a column. A reader takes what stands
/// there for what the column is, so it names no group.
pub const GROUPS_CHANGED: &str = "groups changed or removed since the run";

/// What became of the groups of a [`Kept`] result since it was run, each by its
/// label then.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Since {
    /// They are not known: the result is from a file that has only the mark.
    read_marked: bool,
    changed: Vec<String>,
    removed: Vec<String>,
}

impl Since {
    /// The most names of a kind on the screen, where a map may have a thousand.
    const ON_SCREEN: usize = 4;

    /// Whether every group is as it was, a new name aside.
    pub fn is_current(&self) -> bool {
        *self == Self::default()
    }

    /// The mark of the result: which groups changed and which were removed.
    /// `None` while it is current.
    pub fn mark(&self) -> Option<String> {
        self.naming(usize::MAX)
    }

    /// [`mark`](Self::mark) as the tail of a line on the result.
    pub fn tail(&self) -> String {
        self.mark()
            .map_or_else(String::new, |mark| format!("; {mark}"))
    }

    /// [`mark`](Self::mark) with the first names only.
    pub fn short_mark(&self) -> Option<String> {
        self.naming(Self::ON_SCREEN)
    }

    /// `title` of a graph of the result, for the pictures saved of it.
    pub fn titled(&self, title: &str) -> String {
        if self.is_current() {
            title.to_owned()
        } else {
            format!("{title} (groups changed)")
        }
    }

    fn naming(&self, most: usize) -> Option<String> {
        let part = |what: &str, names: &[String]| {
            let shown = names.len().min(most);
            let mut part = format!("{what} since the run: {}", names[..shown].join(", "));
            if shown < names.len() {
                part.push_str(&format!(" and {} more", names.len() - shown));
            }
            (!names.is_empty()).then_some(part)
        };
        let parts = [
            self.read_marked.then(|| GROUPS_CHANGED.to_owned()),
            part("changed", &self.changed),
            part("removed", &self.removed),
        ];
        let said: Vec<String> = parts.into_iter().flatten().collect();
        (!said.is_empty()).then(|| said.join("; "))
    }
}

/// The data half of the application state: loaded groups, current selection,
/// and configured folders.
#[derive(Clone, Default)]
pub struct Session {
    pub groups: Groups,
    /// Index of the active group in `groups`, if any.
    pub current: Option<usize>,
    /// Indices of the groups checked for a "Run" (Autobk reduce / Feffit fit).
    /// Shared by both stages — the single "selected file list" — so checking a
    /// group once scopes every tab's Run to it. Empty means "no explicit
    /// selection": [`run_targets`](Self::run_targets) then falls back to the
    /// current group.
    pub selected: HashSet<usize>,
    pub folders: Folders,
    /// Groups as they were before an Edit μ(E) edit, most recent last, each
    /// under the [`Stamp::id`] of the group it was taken from.
    undo: Vec<(u64, XasGroup)>,
}

impl Session {
    /// The most Edit μ(E) edits kept for undo.
    const UNDO_CAP: usize = 32;

    pub fn new() -> Self {
        Self::default()
    }

    /// Append a group and make it the current selection; returns its index.
    /// The new group is also checked for Run, so a freshly loaded set defaults
    /// to "Run all of them".
    pub fn add_group(&mut self, group: XasGroup) -> usize {
        let idx = self.groups.push(group);
        self.current = Some(idx);
        self.selected.insert(idx);
        idx
    }

    /// Change the group at `i`; `None` when it is not in the list. An edit of
    /// μ(E) and a reduction have their own ways in ([`edit`](Self::edit),
    /// [`reduce`](Self::reduce)): any other change is not one the undo of an
    /// earlier edit may take back, so the group's snapshots go.
    pub fn change<R>(&mut self, i: usize, f: impl FnOnce(&mut XasGroup) -> R) -> Option<R> {
        let r = self.groups.change(i, f)?;
        self.drop_undo(i);
        Some(r)
    }

    /// Name the group at `i`, which must be in the list. The undo of an earlier
    /// edit would take the name back too, so it goes.
    pub fn rename(&mut self, i: usize, label: String) {
        self.groups.rename(i, label);
        self.drop_undo(i);
    }

    fn drop_undo(&mut self, i: usize) {
        let id = self.groups.stamps[i].id;
        self.undo.retain(|(of, _)| *of != id);
    }

    /// Reduce the group at `i`, which the undo of an earlier edit takes back
    /// with the edit.
    pub fn reduce<R>(&mut self, i: usize, f: impl FnOnce(&mut XasGroup) -> R) -> Option<R> {
        self.groups.change(i, f)
    }

    /// Put `edited` in the place of the group at `i`, which must be in the
    /// list, to be taken back by [`undo_edit`](Self::undo_edit).
    pub fn edit(&mut self, i: usize, edited: XasGroup) {
        let id = self.groups.stamps[i].id;
        if let Some(before) = self.groups.change(i, |g| std::mem::replace(g, edited)) {
            self.undo.push((id, before));
            if self.undo.len() > Self::UNDO_CAP {
                self.undo.remove(0);
            }
        }
    }

    /// The place of the last edit of the group at `i` in the undo list.
    fn last_edit(&self, i: usize) -> Option<usize> {
        let id = self.groups.stamps.get(i)?.id;
        self.undo.iter().rposition(|(of, _)| *of == id)
    }

    pub fn can_undo(&self, i: usize) -> bool {
        self.last_edit(i).is_some()
    }

    /// Put the group at `i` back as it was before its last edit; `false` when
    /// there is none to take back.
    pub fn undo_edit(&mut self, i: usize) -> bool {
        let Some(n) = self.last_edit(i) else {
            return false;
        };
        let (_, before) = self.undo.remove(n);
        self.groups.change(i, |g| *g = before).is_some()
    }

    /// Remove the group at `idx` (no-op, returning `false`, when out of range),
    /// keeping `current` valid by construction:
    /// - a selection *after* the removed slot shifts down by one,
    /// - a selection *before* it is unchanged,
    /// - removing the selected group falls to the group that slid into its slot
    ///   (or the new last group when it was last),
    /// - emptying the session clears the selection.
    pub fn remove_group(&mut self, idx: usize) -> bool {
        if idx >= self.groups.len() {
            return false;
        }
        self.groups.list.remove(idx);
        let gone = self.groups.stamps.remove(idx);
        self.groups.rev = fresh();
        self.undo.retain(|(of, _)| *of != gone.id);
        self.current = match self.current {
            None => None,
            Some(_) if self.groups.is_empty() => None,
            Some(c) if c > idx => Some(c - 1),
            Some(c) => Some(c.min(self.groups.len() - 1)),
        };
        self.selected = self
            .selected
            .iter()
            .filter(|&&s| s != idx)
            .map(|&s| if s > idx { s - 1 } else { s })
            .collect();
        true
    }

    /// Remove every group.
    pub fn clear_groups(&mut self) {
        self.groups = Groups {
            rev: fresh(),
            ..Groups::default()
        };
        self.current = None;
        self.selected.clear();
        self.undo.clear();
    }

    /// Swap the group at `idx` with its neighbour (`up` = towards index 0),
    /// carrying `current` and the Run check along with each group, so the
    /// series order — the in-situ map's row order, the order batches run in —
    /// can be rearranged after loading (the BL10C file list's Up / Down).
    /// `false`, changing nothing, when `idx` is out of range or already at that
    /// end.
    pub fn move_group(&mut self, idx: usize, up: bool) -> bool {
        let n = self.groups.len();
        let dst = if up {
            idx.checked_sub(1)
        } else {
            Some(idx + 1)
        };
        let Some(dst) = dst.filter(|&d| idx < n && d < n) else {
            return false;
        };
        self.groups.list.swap(idx, dst);
        self.groups.stamps.swap(idx, dst);
        self.groups.rev = fresh();
        let moved = |i: usize| match i {
            i if i == idx => dst,
            i if i == dst => idx,
            i => i,
        };
        self.current = self.current.map(moved);
        self.selected = self.selected.iter().map(|&s| moved(s)).collect();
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

    /// The stamp of the currently selected group, if any.
    pub fn current_stamp(&self) -> Option<Stamp> {
        self.current
            .filter(|&i| i < self.groups.len())
            .map(|i| self.groups.stamp(i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(labels: &[&str]) -> Session {
        let mut s = Session::new();
        for l in labels {
            s.add_group(XasGroup::from_mu(*l, vec![1.0, 2.0], vec![0.1, 0.2]));
        }
        s
    }

    fn labels(s: &Session) -> Vec<&str> {
        s.groups.iter().map(|g| g.label.as_str()).collect()
    }

    struct Of {
        used: Vec<Input>,
        skipped: Vec<Input>,
    }

    impl Computed for Of {
        fn used(&self) -> Vec<&Input> {
            self.used.iter().collect()
        }

        fn skipped(&self) -> Vec<&Input> {
            self.skipped.iter().collect()
        }
    }

    /// A result of every group of `s`.
    fn result_of(s: &Session) -> Kept<Of> {
        Kept::new(Of {
            used: (0..s.groups.len()).map(|i| s.groups.input(i)).collect(),
            skipped: Vec::new(),
        })
    }

    #[test]
    fn a_group_a_result_skipped_marks_it_by_a_change_and_not_by_its_removal() {
        let mut s = session(&["A", "B", "C", "D"]);
        let kept = Kept::new(Of {
            used: s.groups.inputs(&[3, 0]),
            skipped: s.groups.inputs(&[1, 2, 0]),
        });
        let mark = |s: &Session| kept.get(&s.groups).unwrap().1.mark();
        assert_eq!(mark(&s), None);
        s.change(1, |_| ());
        assert_eq!(mark(&s).unwrap(), "changed since the run: B");
        let _ = s.remove_group(1);
        let _ = s.remove_group(1);
        assert_eq!((labels(&s), mark(&s)), (vec!["A", "D"], None));
        let _ = s.remove_group(0);
        assert_eq!(mark(&s).unwrap(), "removed since the run: A");
    }

    #[test]
    fn a_result_kept_is_read_with_what_became_of_its_groups() {
        let mut s = session(&["A", "B", "C"]);
        let kept = result_of(&s);
        let since = |s: &Session| kept.get(&s.groups).unwrap().1;

        let _ = s.move_group(2, true);
        s.rename(0, "A2".to_owned());
        s.add_group(XasGroup::from_mu("D", vec![1.0], vec![0.1]));
        assert_eq!(labels(&s), ["A2", "C", "B", "D"]);
        assert!(since(&s).is_current());
        assert_eq!((since(&s).mark(), since(&s).tail()), (None, String::new()));
        assert_eq!(since(&s).titled("LCF"), "LCF");

        s.change(1, |_| ());
        assert_eq!(since(&s).tail(), "; changed since the run: C");
        s.change(0, |_| ());
        let _ = s.remove_group(2);
        s.add_group(XasGroup::from_mu("B", vec![1.0], vec![0.1]));
        assert!(!since(&s).is_current());
        assert_eq!(
            since(&s).mark().unwrap(),
            "changed since the run: A (now A2), C; removed since the run: B"
        );
        assert_eq!(since(&s).titled("LCF"), "LCF (groups changed)");
    }

    #[test]
    fn a_mark_on_the_screen_counts_the_groups_after_the_fourth() {
        let mut s = session(&["A", "B", "C", "D", "E"]);
        let kept = result_of(&s);
        let since = |s: &Session| kept.get(&s.groups).unwrap().1;
        for i in 0..4 {
            s.change(i, |_| ());
        }
        let four = "changed since the run: A, B, C, D";
        assert_eq!(since(&s).short_mark().unwrap(), four);
        s.change(4, |_| ());
        assert_eq!(
            since(&s).short_mark().unwrap(),
            format!("{four} and 1 more")
        );
        assert_eq!(since(&s).mark().unwrap(), format!("{four}, E"));
    }

    #[test]
    fn a_stamp_follows_its_group_and_tells_a_change_from_a_removal() {
        let mut s = session(&["A", "B", "C"]);
        let (a, c) = (s.groups.stamp(0), s.groups.stamp(2));

        let _ = s.remove_group(1);
        assert_eq!(s.groups.find(c), Found::Same(1));
        let _ = s.move_group(1, true);
        assert_eq!(s.groups.find(c), Found::Same(0));
        assert_eq!(s.groups.find(a), Found::Same(1));

        s.change(0, |g| g.mu[0] = 0.5);
        assert_eq!(s.groups.find(c), Found::Changed(0));
        assert_eq!(s.groups.find(a), Found::Same(1));

        let _ = s.remove_group(0);
        assert_eq!(s.groups.find(c), Found::Removed);
        s.clear_groups();
        assert_eq!(s.groups.find(a), Found::Removed);
    }

    #[test]
    fn a_group_loaded_again_is_another_group() {
        let mut s = session(&["A"]);
        let a = s.groups.stamp(0);
        let _ = s.remove_group(0);
        s.add_group(XasGroup::from_mu("A", vec![1.0, 2.0], vec![0.1, 0.2]));
        assert_eq!(s.groups.find(a), Found::Removed);
    }

    #[test]
    fn a_held_value_goes_with_any_of_its_groups_and_no_other() {
        let mut s = session(&["A", "B", "C", "D"]);
        let mut held = Held::new(7, s.groups.stamps([0, 2]));
        let none_of = Held::new(8, s.groups.stamps([9]));
        s.change(1, |g| g.mu[0] = 0.5);
        let _ = s.remove_group(1);
        let _ = s.move_group(0, false);
        assert_eq!(held.get(&s.groups), Some(&7), "C, A, D");
        s.rename(1, "renamed".to_owned());
        assert_eq!(held.get(&s.groups), None);
        assert_eq!(held.get_mut(&s.groups), None);

        let mut held = Held::new(7, s.groups.stamps([0]));
        let _ = s.remove_group(0);
        assert_eq!(held.get(&s.groups), None);
        held.clear();
        assert!(held.of().is_empty());
        assert_eq!(none_of.get(&s.groups), Some(&8));
    }

    #[test]
    fn a_reader_sees_each_write_once() {
        let mut s = session(&["A", "B"]);
        let mut seen = 0;
        let mut written = |s: &Session| s.groups.written_since(&mut seen);
        assert_eq!((written(&s), written(&s)), (true, false));
        s.change(0, |g| g.mu[0] = 0.5);
        assert_eq!((written(&s), written(&s)), (true, false));
        let _ = s.move_group(0, false);
        assert_eq!((written(&s), written(&s)), (true, false));
        let _ = s.remove_group(0);
        assert_eq!((written(&s), written(&s)), (true, false));
        s.clear_groups();
        assert_eq!((written(&s), written(&s)), (true, false));
    }

    #[test]
    fn current_and_checks_stay_on_their_groups() {
        let mut s = session(&["A", "B", "C"]);
        s.set_selected(1, false);
        let _ = s.move_group(2, true);
        assert_eq!(labels(&s), ["A", "C", "B"]);
        assert_eq!((s.current, s.checked()), (Some(1), vec![0, 1]));
        let _ = s.remove_group(0);
        assert_eq!((s.current, s.checked()), (Some(0), vec![0]));
        assert!(!s.move_group(0, true), "already at the top");
        let _ = s.remove_group(0);
        assert_eq!((s.current, s.checked()), (Some(0), vec![]));
        let _ = s.remove_group(0);
        assert_eq!(s.current, None);
    }

    fn edit(s: &mut Session, i: usize, mu: f64) {
        let mut g = s.groups[i].clone();
        g.mu[0] = mu;
        s.edit(i, g);
    }

    #[test]
    fn undo_restores_only_the_group_a_snapshot_was_taken_from() {
        let mut s = session(&["A", "B", "C"]);
        edit(&mut s, 0, 5.0);
        edit(&mut s, 2, 6.0);
        assert!(!s.undo_edit(1), "B has no history");
        let _ = s.remove_group(0);
        assert!(!s.can_undo(0) && s.can_undo(1), "C's edit followed C");
        assert!(s.undo_edit(1));
        assert_eq!(s.groups[1].mu[0], 0.1);
        assert!(!s.can_undo(1));
    }

    #[test]
    fn an_undo_takes_back_a_reduction_and_no_other_change() {
        let mut s = session(&["A"]);
        edit(&mut s, 0, 5.0);
        s.reduce(0, |g| g.e0 = Some(1.5));
        assert!(s.undo_edit(0));
        assert_eq!((s.groups[0].mu[0], s.groups[0].e0), (0.1, None));

        edit(&mut s, 0, 5.0);
        s.rename(0, "renamed".to_owned());
        assert!(!s.undo_edit(0), "the undo would take the name back too");
        assert_eq!(labels(&s), ["renamed"]);
    }
}
