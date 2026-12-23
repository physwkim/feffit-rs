//! The number of a path of a fit.

use std::num::IntErrorKind;

/// Fixed when the path is added: its per-path variables are `<base><number>`,
/// so removing another path never renames them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PathNumber(u32);

impl PathNumber {
    /// Our choice, far above any use: FEFF numbers its files with four digits.
    const MAX: u32 = 999_999_999;

    pub fn new(number: i64) -> Result<PathNumber, String> {
        (u32::try_from(number).ok().filter(|n| *n <= Self::MAX))
            .map(PathNumber)
            .ok_or_else(Self::range)
    }

    pub fn get(self) -> usize {
        self.0 as usize
    }

    fn range() -> String {
        format!("the number of a path goes from 0 to {}", Self::MAX)
    }

    /// The number `text` is; `None` where it is no whole number at all.
    pub fn parse(text: &str) -> Option<Result<PathNumber, String>> {
        match text.parse() {
            Ok(number) => Some(PathNumber::new(number)),
            Err(e) => match e.kind() {
                IntErrorKind::PosOverflow | IntErrorKind::NegOverflow => Some(Err(Self::range())),
                _ => None,
            },
        }
    }

    /// The highest number free after one of `used`, or after 0: past them all
    /// while there is one, and never one of them.
    pub fn unused(used: impl IntoIterator<Item = PathNumber>) -> PathNumber {
        let used: std::collections::HashSet<_> = used.into_iter().collect();
        let after = used.iter().map(|n| n.0).chain([0]).map(|n| n + 1);
        let free = after.filter(|&n| n <= Self::MAX && !used.contains(&PathNumber(n)));
        PathNumber(free.max().expect("more numbers than paths"))
    }
}

impl std::fmt::Display for PathNumber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
