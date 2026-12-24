//! The peak-fit window in a project file.

use feffit::project::{Field, Group, Member, PlaceInList, ProjectError, Stored, record};
use feffit::xasdata::process::peakfit::Shape;

use super::{Fitted, PeakFitWindow, Region, Remarks, Row, SeqRow, Sequence, Setup, Shown};
use crate::failures::Failures;
use crate::group_tools::{Pick, Said};
use crate::project::Part;
use crate::session::Kept;
use crate::widgets::Numbered;

pub struct PeakFitSaved {
    target: Pick,
    region: Region,
    lineshapes: Vec<Row>,
    added: usize,
    step: Shape,
    peak: Shape,
    components: bool,
    residual: bool,
    fit: Kept<Shown>,
    in_turn: Kept<Sequence>,
    remarks: Said<Setup, Remarks>,
}

record! {
    struct PeakFitSaved: "NXcollection" {
        target,
        region,
        lineshapes,
        added: number,
        step as "step_shape",
        peak as "peak_shape",
        components as "show_components",
        residual as "show_residual",
        fit,
        in_turn,
        remarks,
    }
    with a_step_and_a_peak_to_add
}

record! {
    struct Region: "NXparameters" {
        space as "normalized_as",
        emin in "eV" [relative_to = "e0"],
        emax in "eV" [relative_to = "e0"],
    }
}

record! {
    struct Row: "NXparameters" { ls as "lineshape", exclude }
}

record! {
    struct Shown: "NXprocess" {
        group as "target", before, skipped as "left_out", region, fitted, fit, e0 in "eV",
    }
    "spectrum": "NXdata" { energy in "eV", mu }
    with a_spectrum_at_its_energies
}

record! {
    struct SeqRow: "NXcollection" { group: flat, fit }
}

record! {
    struct Sequence: "NXprocess" { region, rows as "fits", left_out, e0_notes }
    with the_same_lineshapes_for_each_group
}

record! {
    struct Setup: "NXparameters" { fitted, region, lineshapes }
}

record! {
    enum Fitted: "NXparameters" { "target" = Target(target), "checked_groups" = Checked }
}

impl Stored for Remarks {
    fn store(&self) -> Result<Member, ProjectError> {
        let Remarks {
            warnings,
            failures: _,
        } = self;
        let mut group = Group::of_class("NXcollection");
        warnings.put("warnings", &[], &mut group)?;
        Ok(group.into())
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        Ok(Remarks {
            warnings: Field::take("warnings", member.as_group()?)?,
            failures: Failures::default(),
        })
    }
}

fn a_step_and_a_peak_to_add(saved: &PeakFitSaved, _: &mut Group) -> Result<(), ProjectError> {
    for (name, shape, step) in [("step", saved.step, true), ("peak", saved.peak, false)] {
        if shape.is_step() != step {
            let problem = format!("is {}, which is no {name}", shape.label());
            return Err(ProjectError::at(format!("/{name}_shape"), problem));
        }
    }
    Ok(())
}

fn a_spectrum_at_its_energies(_: &Shown, group: &mut Group) -> Result<(), ProjectError> {
    group.check_length("spectrum/mu", "spectrum/energy")?;
    group.plot("spectrum", "spectrum/energy", &["mu"]);
    Ok(())
}

fn the_same_lineshapes_for_each_group(
    sequence: &Sequence,
    _: &mut Group,
) -> Result<(), ProjectError> {
    let fits = || {
        let rows = sequence.rows.iter().enumerate();
        rows.filter_map(|(i, row)| Some((i, row.fit.as_ref().ok()?)))
    };
    let Some((first, with)) = fits().next() else {
        return Ok(());
    };
    for (i, fit) in fits() {
        let mut pairs = fit.lineshapes.iter().zip(&with.lineshapes);
        let same = fit.lineshapes.len() == with.lineshapes.len()
            && pairs.all(|(a, b)| (&a.name, a.shape, a.fixed) == (&b.name, b.shape, b.fixed));
        if !same {
            let problem = format!("has other lineshapes than {}", PlaceInList(first).member());
            return Err(ProjectError::at(
                format!("/fits/{}", PlaceInList(i).member()),
                problem,
            ));
        }
    }
    Ok(())
}

impl Part for PeakFitWindow {
    const PLACE: &'static str = "peak_fit";
    type Saved = PeakFitSaved;

    fn saved(&self) -> PeakFitSaved {
        let PeakFitWindow {
            open: _,
            plot: _,
            db: _,
            target,
            region,
            rows,
            added,
            step,
            peak,
            components,
            residual,
            shown,
            sequence,
            remarks,
            saved: _,
            dirty: _,
            drawn: _,
        } = self;
        PeakFitSaved {
            target: *target,
            region: *region,
            lineshapes: rows.iter().map(|row| Row::clone(row)).collect(),
            added: *added,
            step: *step,
            peak: *peak,
            components: *components,
            residual: *residual,
            fit: shown.clone(),
            in_turn: sequence.clone(),
            remarks: remarks.clone(),
        }
    }

    fn restore(&mut self, of: PeakFitSaved) {
        let PeakFitWindow {
            open: _,
            plot: _,
            db: _,
            target,
            region,
            rows,
            added,
            step,
            peak,
            components,
            residual,
            shown,
            sequence,
            remarks,
            saved,
            dirty,
            drawn: _,
        } = self;
        let lineshapes;
        PeakFitSaved {
            target: *target,
            region: *region,
            lineshapes,
            added: *added,
            step: *step,
            peak: *peak,
            components: *components,
            residual: *residual,
            fit: *shown,
            in_turn: *sequence,
            remarks: *remarks,
        } = of;
        *rows = lineshapes.into_iter().map(Numbered::new).collect();
        *saved = None;
        *dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use eframe::{egui, egui_wgpu::RenderState};
    use feffit::xasdata::process::peakfit::PeakSpace;
    use feffit::xasdata::{DataType, ReduceParams, XasGroup, reduce_group};

    use super::*;
    use crate::project::refused;
    use crate::project::stage::{
        FATES, Screen, Shown as OnStage, Stage, damaged, is_marked, opened, said, screen,
    };
    use crate::session::{Groups, Session};

    impl OnStage for PeakFitWindow {
        fn started(render_state: &RenderState) -> Self {
            let mut window = PeakFitWindow::new(render_state);
            window.open = true;
            window
        }

        fn shown(&mut self, ui: &mut egui::Ui, session: &Session) {
            self.show(ui.ctx(), &session.groups, &session.checked());
        }
    }

    /// Two edges with a peak on each, the second with an E0 that is not among
    /// its energies, one with too few energies for a fit, and a group not
    /// normalized.
    fn session() -> Session {
        let mut session = Session::new();
        let spectrum = |label: &str, shift: f64, step: usize| {
            let energy = (0..200).step_by(step).map(|i| 8900.0 + i as f64);
            let mu = |e: f64| {
                let x = e - 9000.0 - shift;
                0.5 + (x / 2.0).atan() / std::f64::consts::PI + 0.3 * (-x * x / 8.0).exp()
            };
            XasGroup::from_mu(label, energy.clone().collect(), energy.map(mu).collect())
        };
        for (label, shift, step, e0) in [
            ("a", 0.0, 1, None),
            ("b", 0.5, 1, Some(20_000.0)),
            ("few", 1.0, 5, Some(8905.0)),
        ] {
            let mut group = spectrum(label, shift, step);
            group.data_type = DataType::Xanes;
            let mut with = ReduceParams::default();
            with.pre.e0 = e0;
            let ReduceParams {
                pre,
                autobk,
                ft,
                xftr,
            } = &with;
            reduce_group(&mut group, pre, autobk, ft, xftr, 0.0).unwrap();
            session.add_group(group);
        }
        session.add_group(spectrum("raw", 0.0, 1));
        session
    }

    const FAR: &str = "The lower bound of the fit is very far from E0";

    /// With a step, a peak, and one left out, before any run, which will warn
    /// of the region.
    fn set() -> Screen<PeakFitWindow> {
        let mut h = screen::<PeakFitWindow>(session());
        let Stage { window, session } = h.state_mut();
        let groups = &session.groups;
        window.target = Pick::of(groups, Some(0));
        (window.region.space, window.region.emin) = (PeakSpace::Norm, -250.0);
        for shape in [Shape::Atan, Shape::Gaussian, Shape::Voigt] {
            let row = window.new_row(shape, groups.first());
            window.rows.push(Numbered::new(row));
        }
        window.rows[1].ls.name = "white line".to_owned();
        window.rows[2].exclude = true;
        (window.step, window.peak) = (Shape::Erf, Shape::Lorentzian);
        (window.components, window.residual) = (true, true);
        h
    }

    #[test]
    fn a_window_opens_as_it_was_saved() {
        let mut new = screen::<PeakFitWindow>(Session::new());
        opened(&mut new);
        opened(&mut set());

        type Run = fn(&mut PeakFitWindow, &Groups);
        let runs: [Run; 3] = [
            |window, groups| window.run(groups, false),
            |window, groups| window.run(groups, true),
            |window, groups| window.fit_sequence(groups, &[0, 1, 2, 3]),
        ];
        for run in runs {
            let mut warned = false;
            for (mark, happens) in FATES {
                let mut h = set();
                let Stage { window, session } = h.state_mut();
                run(window, &session.groups);
                assert!(window.shown.get(&session.groups).is_some());
                let of = window.target.at(&session.groups).unwrap();
                let label = session.groups[of].label.clone();
                happens(session, of);
                let other = opened(&mut h);
                is_marked(&other, mark, &label);
                warned |= said(&other).iter().any(|text| text.contains(FAR));
            }
            assert!(warned);
        }
    }

    #[test]
    fn what_a_file_has_wrong_is_refused_or_shown() {
        let mut h = set();
        let Stage { window, session } = h.state_mut();
        window.fit_sequence(&session.groups, &[0, 2, 1, 3]);
        let taken = damaged(&mut h, |window, session| {
            window.run(&session.groups, false);
            window.fit_sequence(&session.groups, &[0, 3]);
        });
        let wanted = [
            "in_turn/fits",
            "lineshapes",
            "remarks/result/warnings/value",
            "remarks/settings/lineshapes",
        ];
        assert_eq!(taken, wanted.map(|list| format!("{list}: one fewer")));

        for (name, shape, problem) in [
            (
                "step_shape",
                Shape::Gaussian,
                "is Gaussian, which is no step",
            ),
            ("peak_shape", Shape::Atan, "is Arctan, which is no peak"),
        ] {
            let e = refused(&h.state().window, |part| {
                part.members.insert(name.to_owned(), shape.store().unwrap());
            });
            assert_eq!(e, format!("/project/peak_fit/{name}: {problem}"));
        }
    }
}
