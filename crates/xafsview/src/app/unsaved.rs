//! Whether the session holds work that no file has, and what the user says to
//! that before it is gone.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::mem::discriminant;

use eframe::egui;
use feffit::project::{Attribute, Attributes, Data, Group, Member, Value};

use super::XafsViewApp;
use super::project::Saved;
use crate::jobs::runs_started;

/// What is lost where the session ends as it is.
pub(super) struct Lost {
    /// The work that is in no file, in the words of the screen.
    pub(super) work: Vec<String>,
    /// What became of the project file, where that is not there as it was known.
    pub(super) missing: Option<String>,
    /// What has yet to bring a result, which nobody would get.
    under_way: Vec<String>,
    /// The session's [`digest`], by which it is known again but for what is
    /// `left_out` of it.
    pub(super) digest: u64,
    /// What no file can hold of it, and why.
    pub(super) left_out: Vec<String>,
}

impl Lost {
    /// Whether the session is known to be as it was at `digest`.
    fn is_still(&self, digest: Option<u64>) -> bool {
        self.left_out.is_empty() && digest == Some(self.digest)
    }

    /// Whether whoever knows that `asked` is lost knows that this is.
    pub(super) fn is_no_more_than(&self, asked: &Lost) -> bool {
        self.digest == asked.digest && (self.missing.is_none() || asked.missing.is_some())
    }
}

/// What may be lost, by the word of the one whose action ends the session, and
/// for that action alone.
#[derive(Clone, Copy, Default)]
pub(super) struct LetGo {
    /// The [`digest`] of the session without its work under way.
    pub(super) work: Option<u64>,
    /// Whether that was known to be all there is of it, the project file being
    /// missing.
    all: bool,
    /// What was under way when so many runs had been started.
    runs: Option<u64>,
}

impl LetGo {
    pub(super) fn all_of(lost: &Lost) -> LetGo {
        let mut all = LetGo {
            work: Some(lost.digest),
            all: lost.missing.is_some(),
            runs: None,
        };
        all.add_runs();
        all
    }

    /// Let go of all that is under way now.
    pub(super) fn add_runs(&mut self) {
        self.runs = Some(runs_started());
    }

    pub(super) fn covers(&self, lost: &Lost) -> bool {
        let knows_all = lost.missing.is_none() || self.all;
        (lost.work.is_empty() || (lost.is_still(self.work) && knows_all))
            && (lost.under_way.is_empty() || self.runs == Some(runs_started()))
    }
}

/// Where a project file has what is only chosen to be looked at: no number of a
/// result comes from it, so choosing another is no work.
pub(super) const LOOKED_AT: [&str; 20] = [
    "project/selection/current",
    "project/selection/checked",
    "project/feffit/show_all_fits",
    "project/feffit/graph",
    "project/feffit/graph_part",
    "project/feffit/show_range",
    "project/feffit/shown",
    "project/feffit_batch/show_all_fits",
    "project/lcf/view",
    "project/peak_fit/show_components",
    "project/peak_fit/show_residual",
    "project/insitu_map/autoscale",
    "project/insitu_map/vmin",
    "project/insitu_map/vmax",
    "project/insitu_map/marker",
    "project/insitu_map/profile",
    "project/insitu_map/result/picked",
    "project/plot_data/highlighted",
    "project/plot_data/view",
    "project/plot_data/fit/shown",
];

/// What tells the work in one project file from that in another: all of its
/// content but what is [`LOOKED_AT`].
pub(super) fn digest(root: &Group) -> u64 {
    fn attributes(all: &Attributes, hasher: &mut DefaultHasher) {
        for (name, attribute) in all {
            // It names the members that are not there, which those there tell.
            if name == "unset" {
                continue;
            }
            true.hash(hasher);
            name.hash(hasher);
            discriminant(attribute).hash(hasher);
            match attribute {
                Attribute::Whole(n) => n.hash(hasher),
                Attribute::Text(text) => text.hash(hasher),
                Attribute::Texts(texts) => texts.hash(hasher),
            }
        }
        false.hash(hasher);
    }
    fn reals(numbers: &[f64], hasher: &mut DefaultHasher) {
        numbers.len().hash(hasher);
        for x in numbers {
            x.to_bits().hash(hasher);
        }
    }
    fn group(of: &Group, at: &str, hasher: &mut DefaultHasher) {
        attributes(&of.attributes, hasher);
        for (name, member) in &of.members {
            let place = format!("{at}{name}");
            if LOOKED_AT.contains(&place.as_str()) {
                continue;
            }
            true.hash(hasher);
            name.hash(hasher);
            discriminant(member).hash(hasher);
            match member {
                Member::Group(member) => group(member, &format!("{place}/"), hasher),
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
        false.hash(hasher);
    }
    let mut hasher = DefaultHasher::new();
    group(root, "", &mut hasher);
    hasher.finish()
}

/// What the user is asked before the session ends.
pub(super) struct Question {
    pub(super) lost: Lost,
    /// The file that a client saved all of it to while the user was asked.
    pub(super) saved_in: Option<String>,
}

pub(super) enum Answer {
    Save,
    /// Lose what is lost.
    GoOn,
    Cancel,
}

impl From<Lost> for Question {
    fn from(lost: Lost) -> Question {
        Question {
            lost,
            saved_in: None,
        }
    }
}

impl Question {
    /// Ask it before what the button `go_on` does, which `what_comes` says;
    /// `file` is the one the session has, and `under_way` what is so now.
    pub(super) fn ask(
        &self,
        ctx: &egui::Context,
        (go_on, what_comes): (&str, &str),
        file: Option<&str>,
        under_way: &[String],
    ) -> Option<Answer> {
        let work = &self.lost.work;
        let mut answer = None;
        let asked = egui::Modal::new(egui::Id::unique("unsaved_work")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            if work.is_empty() {
                ui.heading(format!("{go_on} now?"));
            } else {
                ui.heading("Save the session first?");
            }
            ui.label(what_comes);
            if let Some(file) = &self.saved_in {
                ui.label(format!("Saved in {file} meanwhile."));
            }
            if !work.is_empty() {
                ui.label(match (&self.lost.missing, file) {
                    (Some(why), _) => format!("{why}. The session holds:"),
                    (None, Some(file)) => {
                        format!("The session is not as it was saved to {file}. It holds:")
                    }
                    (None, None) => "The session is in no project file. It holds:".to_owned(),
                });
                egui::ScrollArea::vertical()
                    .max_height(200.0)
                    .show(ui, |ui| {
                        for work in work {
                            ui.weak(work);
                        }
                    });
            }
            if !under_way.is_empty() {
                let whose = match under_way.len() {
                    1 => "its result",
                    _ => "their results",
                };
                let runs = under_way.join(", ");
                ui.label(format!("Still running, {whose} will be lost: {runs}."));
            }
            ui.separator();
            ui.horizontal(|ui| {
                if !work.is_empty() && ui.button("Save").clicked() {
                    answer = Some(Answer::Save);
                }
                let go_on = if work.is_empty() { go_on } else { "Don't save" };
                if ui.button(go_on).clicked() {
                    answer = Some(Answer::GoOn);
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(Answer::Cancel);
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
    /// The [`digest`] of the session as it is, and what no file can hold of it.
    pub(super) fn state(&mut self) -> (u64, Vec<String>) {
        self.end_edits();
        match self.put_project() {
            Ok(Saved { root, left_out }) => {
                let left_out = left_out.iter();
                let left_out = left_out.map(|(name, e)| format!("{}: {e}", name.replace('_', " ")));
                (digest(&root), left_out.collect())
            }
            Err(e) => {
                let e = e.to_string();
                let mut hasher = DefaultHasher::new();
                e.hash(&mut hasher);
                (hasher.finish(), vec![e])
            }
        }
    }

    /// Whether work that is in no file is kept and asked about. It is not where
    /// the user keeps no project files and the session has come from none.
    pub(super) fn keeps_work(&self) -> bool {
        self.saving.keeps_project()
            || self.project_file.target().is_some()
            || self.recovery.taken_up()
    }

    /// What is lost where the session ends, and the program with it if it
    /// `closes`: nothing, unless the user [`keeps_work`](Self::keeps_work). A
    /// save under way changes the project file, so that is looked at only once
    /// there is none, when this is asked again.
    pub(super) fn lost(&mut self, closes: bool) -> Lost {
        let (digest, left_out) = self.state();
        let asks = self.keeps_work();
        let mut lost = Lost {
            work: Vec::new(),
            missing: None,
            under_way: Vec::new(),
            digest,
            left_out,
        };
        if asks && self.project_file.saving().is_none() {
            let known = self.project_file.known();
            lost.missing = known.and_then(|known| known.look().err());
        }
        if asks && (lost.missing.is_some() || !lost.is_still(self.project_file.clean())) {
            lost.work = self.work();
        }
        if asks && closes {
            lost.under_way = self.under_way();
        }
        lost
    }

    /// What ends with the program and has yet to bring its result.
    pub(super) fn under_way(&self) -> Vec<String> {
        let job = self.jobs.status().map(|(label, ..)| label.to_owned());
        let feff = self.feff_tab.running().then(|| "FEFF".to_owned());
        let left = self.left_runs.iter();
        let left = left.map(|_| "FEFF of an earlier session".to_owned());
        job.into_iter().chain(feff).chain(left).collect()
    }
}
