//! Why a tool failed on a group, held with the groups it failed on.

use feffit::xasdata::process::ProcessError;

use crate::session::{Groups, Held, Stamp};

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
