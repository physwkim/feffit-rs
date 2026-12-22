//! How the session's group list changed, for state that stores group indices.

use feffit::xasdata::process::ProcessError;

use crate::session::{Groups, Held, Stamp};

/// A change to the session's group list that shifts or invalidates stored group
/// indices. The app's `remove_group`, `clear_groups` and `move_group`, the only
/// places the list shrinks or reorders, hand it to every holder of a group
/// index.
#[derive(Clone, Copy, Debug)]
pub enum GroupRemap {
    /// The group at this index was removed; later groups moved down by one.
    Removed(usize),
    /// Every group was removed.
    Cleared,
    /// The groups at these two indices traded places.
    Swapped(usize, usize),
}

impl GroupRemap {
    /// Where the group formerly at `i` is now, or `None` if it is gone.
    pub fn index(self, i: usize) -> Option<usize> {
        match self {
            GroupRemap::Removed(r) if i < r => Some(i),
            GroupRemap::Removed(r) if i > r => Some(i - 1),
            GroupRemap::Swapped(a, b) if i == a => Some(b),
            GroupRemap::Swapped(a, b) if i == b => Some(a),
            GroupRemap::Swapped(..) => Some(i),
            _ => None,
        }
    }

    /// Apply to a per-group flag vector (element `i` belongs to group `i`).
    pub fn flags(self, flags: &mut Vec<bool>) {
        match self {
            GroupRemap::Removed(r) if r < flags.len() => {
                flags.remove(r);
            }
            GroupRemap::Removed(_) => {}
            GroupRemap::Cleared => flags.clear(),
            GroupRemap::Swapped(a, b) if a < flags.len() && b < flags.len() => flags.swap(a, b),
            GroupRemap::Swapped(..) => {}
        }
    }
}

/// What the user picked among the groups (a target, check marks, the group a
/// field was filled in for), kept by place: it stays on its group through a
/// change to the list, and goes with it. A result is not kept by place but
/// [`Held`].
pub trait Picks {
    fn remap_groups(&mut self, remap: GroupRemap);
}

impl Picks for Option<usize> {
    fn remap_groups(&mut self, remap: GroupRemap) {
        *self = self.and_then(|i| remap.index(i));
    }
}

/// Why a tool failed on the group `label`, for a line that names the group
/// itself: `e` names one only when it is another, such as a standard.
pub fn reason(label: &str, e: &ProcessError) -> String {
    match e {
        ProcessError::Missing { label: at, what } if at == label => format!("no {what}"),
        ProcessError::Reduce { label: at, error } if at == label => error.to_string(),
        _ => e.to_string(),
    }
}

/// What a window could not do, a line each, read only while the groups it was
/// met on are as they were.
#[derive(Debug, Default)]
pub struct Failures(Vec<Held<String>>);

impl Failures {
    pub fn add(&mut self, text: String, met_on: Vec<Stamp>) {
        self.0.push(Held::new(text, met_on));
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// The lines, or `None` when there are none.
    pub fn text(&self, groups: &Groups) -> Option<String> {
        self.joined(groups, "\n")
    }

    pub fn joined(&self, groups: &Groups, sep: &str) -> Option<String> {
        let lines: Vec<&str> = self
            .0
            .iter()
            .filter_map(|l| l.get(groups))
            .map(String::as_str)
            .collect();
        (!lines.is_empty()).then(|| lines.join(sep))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indices_and_flags_follow_each_change() {
        let at = |remap: GroupRemap| (0..4).map(|i| remap.index(i)).collect::<Vec<_>>();
        assert_eq!(
            at(GroupRemap::Removed(1)),
            [Some(0), None, Some(1), Some(2)]
        );
        assert_eq!(at(GroupRemap::Cleared), [None; 4]);
        assert_eq!(
            at(GroupRemap::Swapped(1, 2)),
            [Some(0), Some(2), Some(1), Some(3)]
        );
        let flags = |remap: GroupRemap| {
            let mut f = vec![true, false, false, true];
            remap.flags(&mut f);
            f
        };
        assert_eq!(flags(GroupRemap::Removed(0)), [false, false, true]);
        assert_eq!(flags(GroupRemap::Swapped(0, 1)), [false, true, false, true]);
        assert!(flags(GroupRemap::Cleared).is_empty());
    }
}
