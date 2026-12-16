//! How the session's group list changed, for state that stores group indices.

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
