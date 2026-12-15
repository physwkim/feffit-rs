//! How the session's group list changed, for state that stores group indices.

/// A change to the session's group list that shifts or invalidates stored group
/// indices. The app's `remove_group`/`clear_groups`, the only places the list
/// shrinks, hand it to every holder of a group index.
#[derive(Clone, Copy, Debug)]
pub enum GroupRemap {
    /// The group at this index was removed; later groups moved down by one.
    Removed(usize),
    /// Every group was removed.
    Cleared,
}

impl GroupRemap {
    /// Where the group formerly at `i` is now, or `None` if it is gone.
    pub fn index(self, i: usize) -> Option<usize> {
        match self {
            GroupRemap::Removed(r) if i < r => Some(i),
            GroupRemap::Removed(r) if i > r => Some(i - 1),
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
        }
    }
}
