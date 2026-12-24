//! Whether the session holds work that no file has, and what the user says to
//! that before it is gone.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::mem::discriminant;

use eframe::egui;
use feffit::project::{Attribute, Attributes, Data, Group, Member, Value};

use super::XafsViewApp;
use super::project::Saved;

/// Work of a session that is in no file.
pub(super) struct Unsaved {
    /// All there is of it, in the words of the screen.
    pub(super) work: Vec<String>,
    /// The session's [`digest`], by which it is known again.
    pub(super) digest: u64,
}

/// What tells the content of one project file from that of another.
pub(super) fn digest(root: &Group) -> u64 {
    fn attributes(all: &Attributes, hasher: &mut DefaultHasher) {
        all.len().hash(hasher);
        for (name, attribute) in all {
            name.hash(hasher);
            discriminant(attribute).hash(hasher);
            match attribute {
                Attribute::Whole(n) => n.hash(hasher),
                Attribute::Text(text) => text.hash(hasher),
                Attribute::Texts(texts) => texts.hash(hasher),
            }
        }
    }
    fn reals(numbers: &[f64], hasher: &mut DefaultHasher) {
        numbers.len().hash(hasher);
        for x in numbers {
            x.to_bits().hash(hasher);
        }
    }
    fn group(of: &Group, hasher: &mut DefaultHasher) {
        attributes(&of.attributes, hasher);
        of.members.len().hash(hasher);
        for (name, member) in &of.members {
            name.hash(hasher);
            discriminant(member).hash(hasher);
            match member {
                Member::Group(member) => group(member, hasher),
                Member::Link(link) => link.to_string().hash(hasher),
                Member::Data(data) => {
                    let Data {
                        value,
                        attributes: of_data,
                    } = data;
                    attributes(of_data, hasher);
                    discriminant(value).hash(hasher);
                    match value {
                        Value::Flag(flag) => flag.hash(hasher),
                        Value::Whole(n) => n.hash(hasher),
                        Value::Real(x) => x.to_bits().hash(hasher),
                        Value::Text(text) => text.hash(hasher),
                        Value::Wholes(numbers) => numbers.hash(hasher),
                        Value::Reals(numbers) => reals(numbers, hasher),
                        Value::Grid(grid) => {
                            (grid.rows(), grid.columns()).hash(hasher);
                            reals(grid.values(), hasher);
                        }
                        Value::Texts(texts) => texts.hash(hasher),
                        Value::Bytes(bytes) => bytes.hash(hasher),
                    }
                }
            }
        }
    }
    let mut hasher = DefaultHasher::new();
    group(root, &mut hasher);
    hasher.finish()
}

pub(super) enum Answer {
    Save,
    DoNotSave,
    Cancel,
}

impl Unsaved {
    /// Ask what is to become of it before `what_comes`; `file` is the one the
    /// session has.
    pub(super) fn ask(
        &self,
        ctx: &egui::Context,
        what_comes: &str,
        file: Option<&str>,
    ) -> Option<Answer> {
        let mut answer = None;
        let asked = egui::Modal::new(egui::Id::unique("unsaved_work")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading("Save the session first?");
            ui.label(what_comes);
            ui.label(match file {
                Some(file) => format!("The session is not as it was saved to {file}. It holds:"),
                None => "The session is in no project file. It holds:".to_owned(),
            });
            egui::ScrollArea::vertical()
                .max_height(200.0)
                .show(ui, |ui| {
                    for work in &self.work {
                        ui.weak(work);
                    }
                });
            ui.separator();
            ui.horizontal(|ui| {
                for (name, means) in [
                    ("Save", Answer::Save),
                    ("Don't save", Answer::DoNotSave),
                    ("Cancel", Answer::Cancel),
                ] {
                    if ui.button(name).clicked() {
                        answer = Some(means);
                    }
                }
            });
        });
        if asked.should_close() {
            answer = Some(Answer::Cancel);
        }
        answer
    }
}

impl XafsViewApp {
    /// The [`digest`] of the session as it is, and whether a file can hold all
    /// of it.
    pub(super) fn state(&mut self) -> (u64, bool) {
        self.end_edits();
        match self.put_project() {
            Ok(Saved { root, left_out }) => (digest(&root), left_out.is_empty()),
            Err(e) => {
                let mut hasher = DefaultHasher::new();
                e.to_string().hash(&mut hasher);
                (hasher.finish(), false)
            }
        }
    }

    /// The work there is, unless the file of the session has it or it is as it
    /// was when its user `let_go` of it.
    pub(super) fn unsaved(&mut self, let_go: Option<u64>) -> Option<Unsaved> {
        let work = self.work();
        if work.is_empty() {
            return None;
        }
        let (digest, whole) = self.state();
        let kept = whole && self.project_file.kept() == Some(digest);
        (!kept && let_go != Some(digest)).then_some(Unsaved { work, digest })
    }
}
