//! The batch window in a project file.

use feffit::project::{Group, Member, PlaceInList, ProjectError, Stored};
use feffit::record;

use super::*;
use crate::project::Part;

record! {
    struct GroupRun: "NXcollection" { of as "group", label, ran as "run" }
}

/// [`BatchRuns`] with their paths as [`FitInputs::in_file`] has them.
struct RunsInFile {
    inputs: FitInputs,
    runs: Vec<GroupRun>,
}

record! {
    struct RunsInFile: "NXcollection" { inputs as "setup", runs }
}

fn each_ran(
    mut runs: Vec<GroupRun>,
    of: impl Fn(Ran) -> Result<Ran, ProjectError>,
) -> Result<Vec<GroupRun>, ProjectError> {
    for (i, run) in runs.iter_mut().enumerate() {
        if let Ok(ran) = &mut run.ran {
            let of_run = |e: ProjectError| {
                let run = e.inside("run").inside(&PlaceInList(i).member());
                run.inside("runs")
            };
            *ran = of(ran.clone()).map_err(of_run)?;
        }
    }
    Ok(runs)
}

impl Stored for BatchRuns {
    fn store(&self) -> Result<Member, ProjectError> {
        let BatchRuns { inputs, runs } = self.clone();
        let runs = each_ran(runs, |ran| inputs.in_file(ran))?;
        RunsInFile { inputs, runs }.store()
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let RunsInFile { inputs, runs } = RunsInFile::read(member)?;
        let runs = each_ran(runs, |ran| inputs.out_of_file(ran))?;
        Ok(BatchRuns { inputs, runs })
    }
}

/// Which of [`SAVE_ITEMS`] are to be saved, by their names there.
struct Items([bool; SAVE_ITEMS.len()]);

impl Stored for Items {
    fn store(&self) -> Result<Member, ProjectError> {
        let items = SAVE_ITEMS.iter().zip(self.0).filter(|(_, on)| *on);
        let names: Vec<String> = items.map(|((name, _), _)| (*name).to_owned()).collect();
        names.store()
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let known = SAVE_ITEMS.map(|(name, _)| name);
        let mut items = Items([false; SAVE_ITEMS.len()]);
        for name in Vec::<String>::read(member)? {
            match known.iter().position(|known| *known == name) {
                Some(i) => items.0[i] = true,
                None => return Err(ProjectError::not_of(&name, &known)),
            }
        }
        Ok(items)
    }
}

/// What a project keeps of [`FeffitBatch`].
pub struct Batch {
    runs: Option<BatchRuns>,
    items: Items,
    path_from: usize,
    path_to: usize,
    show_all_fits: bool,
}

record! {
    struct Batch: "NXcollection" { runs as "last_run", items, path_from: number, path_to: number, show_all_fits }
    with within_limits
}

fn within_limits(batch: &Batch, _: &mut Group) -> Result<(), ProjectError> {
    for (name, number) in [("path_from", batch.path_from), ("path_to", batch.path_to)] {
        if !PATHS.contains(&number) {
            let problem = format!("is {number}, not in {} to {}", PATHS.start(), PATHS.end());
            return Err(ProjectError::at(format!("/{name}"), problem));
        }
    }
    Ok(())
}

impl Part for FeffitBatch {
    const PLACE: &'static str = "feffit_batch";
    type Saved = Batch;

    fn saved(&self) -> Batch {
        let FeffitBatch {
            anchor: _,
            runs,
            save_sel,
            save_from,
            save_to,
            show_on_graph,
            graph_dirty: _,
        } = self;
        Batch {
            runs: runs.clone(),
            items: Items(*save_sel),
            path_from: *save_from,
            path_to: *save_to,
            show_all_fits: *show_on_graph,
        }
    }

    fn restore(&mut self, saved: Batch) {
        let Batch {
            runs,
            items: Items(save_sel),
            path_from,
            path_to,
            show_all_fits,
        } = saved;
        *self = FeffitBatch {
            anchor: Pick::default(),
            runs,
            save_sel,
            save_from: path_from,
            save_to: path_to,
            show_on_graph: show_all_fits,
            graph_dirty: true,
        };
    }
}

#[cfg(test)]
mod tests {
    use feffit::feffdat::FeffPath;
    use feffit::project::{Data, Value};
    use feffit::xasdata::Folders;

    use super::super::tests::loaded;
    use super::*;
    use crate::feffit_ui::FitMode;
    use crate::project::{put_part, refused, reopened, restored, take_part};
    use crate::session::Session;

    /// A batch of three groups fitted with one path, but the second, which
    /// has no χ(k).
    fn batch() -> (Session, FeffitUi, FeffitBatch) {
        let mut s = loaded(&["a/b", "none", "χ"]);
        s.change(1, |g| g.chi = None);
        let mut editor = FeffitUi::default();
        editor.set_fit_mode(FitMode::Fit);
        let file = include_bytes!("../../../feffit/tests/data/feff0001.dat");
        let path = FeffPath::from_bytes("feff0001.dat", file.to_vec()).unwrap();
        editor.add_path("Cu-Cu".to_owned(), path);
        let mut batch = FeffitBatch {
            save_sel: [true; 8],
            save_from: 99,
            save_to: 1,
            show_on_graph: false,
            ..FeffitBatch::default()
        };
        let runs = compute_runs(vec![0, 1, 2], &s.groups, &editor, &|_| {});
        let (total, failed, _) = batch.set_runs(&s.groups, runs);
        assert_eq!((total, failed.len()), (3, 1), "{failed:?}");
        (s, editor, batch)
    }

    /// What a user can see and save of `batch`.
    fn told(batch: &FeffitBatch, s: &Session, editor: &FeffitUi) -> String {
        let (_, files, left_out) = batch.saved_items(&s.groups);
        let curves = batch.feffit_output_files(&s.groups);
        let text = batch.state_text(&s.groups, &HashSet::new(), editor);
        format!("{text}\n{files:?}\n{left_out:?}\n{curves:?}")
    }

    #[test]
    fn a_batch_comes_back_with_its_runs() {
        let (s, editor, full) = batch();
        let no_runs = FeffitBatch {
            save_sel: [false; 8],
            ..FeffitBatch::default()
        };
        for from in [no_runs, full] {
            let (_, _, mut into) = batch();
            into.graph_dirty = false;
            restored(&from, &mut into);
            assert_eq!(told(&into, &s, &editor), told(&from, &s, &editor));
            assert!(into.take_graph_dirty(), "the graph shows the old runs");
        }
    }

    #[test]
    fn a_batch_run_is_as_current_after_opening_as_it_was() {
        for (what, new_chi, new_setup, stale) in [
            ("nothing", None, false, vec![]),
            ("a spectrum", Some(0), false, vec![0]),
            ("one without a fit", Some(1), false, vec![1]),
            ("the setup", None, true, vec![0, 1, 2]),
        ] {
            let (mut s, mut editor, batch) = batch();
            if let Some(i) = new_chi {
                s.change(i, |g| g.chi = Some(vec![0.5; 400]));
            }
            if new_setup {
                editor.ft_mut().kmin = 2.5;
            }
            let mut root = Group::default();
            s.put(&mut root).unwrap();
            put_part(&mut root, &editor).unwrap();
            put_part(&mut root, &batch).unwrap();
            let mut root = reopened(&root);
            let s = Session::take(&mut root, Folders::default()).unwrap();
            let mut editor = FeffitUi::default();
            editor.restore(take_part::<FeffitUi>(&mut root).unwrap());
            let mut batch = FeffitBatch::default();
            batch.restore(take_part::<FeffitBatch>(&mut root).unwrap());

            let same = batch.same_setup(&editor);
            assert_eq!(same, !new_setup, "{what}");
            let found: Vec<usize> = (batch.placed(&s.groups))
                .filter(|(i, run)| run.is_stale(*i, &s.groups, same))
                .map(|(i, _)| i)
                .collect();
            assert_eq!(found, stale, "{what}");
        }
    }

    #[test]
    fn a_batch_that_does_not_fit_together_is_refused_with_its_place() {
        fn value<'a>(mut home: &'a mut Group, place: &str) -> &'a mut Value {
            let (sections, name) = place.rsplit_once('/').unwrap_or(("", place));
            for section in sections.split('/').filter(|s| !s.is_empty()) {
                let Some(Member::Group(group)) = home.members.get_mut(section) else {
                    panic!("{place}: no {section}");
                };
                home = group;
            }
            match home.members.get_mut(name) {
                Some(Member::Data(Data { value, .. })) => value,
                other => panic!("{place}: {other:?}"),
            }
        }
        let (.., batch) = batch();
        let path = "last_run/runs/00003/run/result/path_parameters/place_in_paths";
        let names = Value::Texts(vec!["e0".to_owned(), "E1".to_owned()]);
        for (place, to, problem) in [
            (
                path,
                Value::Wholes(vec![2; 8]),
                "has 2, and that is no fitted path of the setup",
            ),
            ("path_from", Value::Whole(0), "is 0, not in 1 to 99"),
            ("path_to", Value::Whole(100), "is 100, not in 1 to 99"),
            ("items", names, "is \"E1\", not one of"),
        ] {
            let told = refused(&batch, |group| *value(group, place) = to);
            let wanted = format!("/project/feffit_batch/{place}: {problem}");
            assert!(told.starts_with(&wanted), "{told}");
        }
    }
}
