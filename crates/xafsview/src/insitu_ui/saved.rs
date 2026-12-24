//! The saved form of the In-situ map window. A map is saved as it was drawn
//! from, with every value of it: the groups it was built of may have changed
//! since, and its file may be gone.

use feffit::project::{Group, Member, PlaceInList, ProjectError, Stored};

use super::{
    BuiltOn, E_STEPS, FIT_PEAKS, FitOf, Grid, InsituWindow, LIMIT_STEPS, MapView, ProfileFit,
    ProfileMode, SeriesKind, SeriesMap, Source,
};
use crate::group_tools::Said;
use crate::peakfit::{Peak, PeakFit};
use crate::project::{Normalized, Part, within};
use crate::session::{Held, Kept};

pub struct InsituSaved {
    channel: SeriesKind,
    xanes_flat: bool,
    grid: Grid,
    autoscale: bool,
    vmin: f64,
    vmax: f64,
    profile: ProfileMode,
    show_marker: bool,
    fit_max_peaks: usize,
    view: Kept<MapView>,
}

feffit::record! {
    struct InsituSaved: "NXcollection" {
        channel,
        xanes_flat: Normalized as "normalized_as",
        grid,
        autoscale,
        vmin,
        vmax,
        profile,
        show_marker as "marker",
        fit_max_peaks: number as "max_peaks",
        view as "result",
    }
    with as_the_fields_take
}

feffit::record! {
    enum SeriesKind { Xanes = "xanes", Rdf = "rdf" }
}

feffit::record! {
    enum ProfileMode { Scan = "scan", Trace = "trace" }
}

feffit::record! {
    struct Grid: "NXparameters" { start as "emin" in "eV", stop as "emax" in "eV", steps: number } with of_a_length
}

/// A [`MapView`] without its rendering.
struct MapSaved {
    map: SeriesMap,
    source: Source,
    reference: Option<usize>,
    picked: Option<Cell>,
    fit: Said<FitOf, Result<ProfileFit, String>>,
}

struct Cell {
    scan: usize,
    point: usize,
}

feffit::record! {
    struct MapSaved: "NXprocess" { map, source, reference: place, picked, fit } with on_the_map
}

feffit::record! {
    struct Cell: "NXparameters" { scan: place, point: place }
}

feffit::record! {
    struct SeriesMap: "NXcollection" { kind, x, labels, rows as "values" } with a_row_each
}

feffit::record! {
    enum Source: "NXcollection" { "groups" = Groups(built), "file" = File { marked } }
}

feffit::record! {
    struct BuiltOn: "NXcollection" { flat: Normalized as "normalized_as", grid, used, skipped as "left_out" }
}

feffit::record! {
    struct FitOf: "NXparameters" { mode as "profile", scan: place, point: place, reference: place, max_peaks: number }
}

feffit::record! {
    struct ProfileFit: "NXcollection" { x, fit as "curve" } with as_long_as_its_data
}

feffit::record! {
    struct PeakFit: "NXcollection" {
        peaks,
        offset,
        slope,
        model,
        chi2_reduced as "reduced_chi_square",
        gave_up: number as "gave_up_after",
    }
}

feffit::record! {
    struct Peak: "NXparameters" {
        center,
        fwhm,
        area,
        center_err as "center_stderr",
        fwhm_err as "fwhm_stderr",
        area_err as "area_stderr",
    }
}

fn as_the_fields_take(saved: &InsituSaved, _: &mut Group) -> Result<(), ProjectError> {
    within(&FIT_PEAKS, &saved.fit_max_peaks, "/max_peaks")
}

fn of_a_length(grid: &Grid, _: &mut Group) -> Result<(), ProjectError> {
    match &grid.steps {
        Some(steps) => within(&E_STEPS, steps, "/steps"),
        None => Ok(()),
    }
}

fn a_row_each(map: &SeriesMap, group: &mut Group) -> Result<(), ProjectError> {
    let (scans, points) = (map.rows.len(), map.x.len());
    if scans < 1 || points < 2 {
        let problem = format!("has {scans} scans of {points} points");
        return Err(ProjectError::at("/values", problem));
    }
    group.check_length("values", "x")?;
    if map.labels.len() != scans {
        let problem = format!("has {} names for {scans} scans", map.labels.len());
        return Err(ProjectError::at("/labels", problem));
    }
    group.describe("x", "units", units_of_x(map.kind));
    Ok(())
}

fn units_of_x(kind: SeriesKind) -> &'static str {
    match kind {
        SeriesKind::Xanes => "eV",
        SeriesKind::Rdf => "angstrom",
    }
}

fn on_the_map(saved: &MapSaved, group: &mut Group) -> Result<(), ProjectError> {
    let (scans, points) = (saved.map.rows.len(), saved.map.x.len());
    let picked = saved.picked.as_ref();
    for (place, found, count, what) in [
        ("/reference", saved.reference, scans, "scans"),
        ("/picked/scan", picked.map(|cell| cell.scan), scans, "scans"),
        (
            "/picked/point",
            picked.map(|cell| cell.point),
            points,
            "points",
        ),
    ] {
        if let Some(i) = found.filter(|&i| i >= count) {
            let problem = format!("is {}, of {count} {what}", PlaceInList(i));
            return Err(ProjectError::at(place, problem));
        }
    }
    group.plot("map", "map/x", &["values"]);
    let along_x = |of: &FitOf| of.mode == ProfileMode::Scan;
    if saved.fit.settings().is_some_and(along_x) {
        units_of_the_fit(saved, group);
    }
    Ok(())
}

/// Along a trace, x is the number of the scan, and has none. The unit of |χ(R)|
/// hangs on the k-weight of each group, so an area has one only where the
/// values are normalized.
fn units_of_the_fit(saved: &MapSaved, group: &mut Group) {
    let (kind, x) = (saved.map.kind, units_of_x(saved.map.kind));
    group.describe("fit/result/x", "units", x);
    let curve = "fit/result/curve";
    if kind == SeriesKind::Xanes {
        group.describe(&format!("{curve}/slope"), "units", "1/eV");
    }
    let peaks = saved
        .fit
        .held()
        .and_then(|fit| Some(&fit.as_ref().ok()?.fit.peaks));
    for i in 0..peaks.map_or(0, Vec::len) {
        let peak = format!("{curve}/peaks/{}", PlaceInList(i).member());
        for value in ["center", "fwhm", "area"] {
            if value != "area" || kind == SeriesKind::Xanes {
                group.describe(&format!("{peak}/{value}"), "units", x);
                group.describe(&format!("{peak}/{value}_stderr"), "units", x);
            }
        }
    }
}

fn as_long_as_its_data(_: &ProfileFit, group: &mut Group) -> Result<(), ProjectError> {
    group.check_length("curve/model", "x")?;
    group.plot("curve", "x", &["model"]);
    Ok(())
}

impl Stored for MapView {
    fn store(&self) -> Result<Member, ProjectError> {
        let MapView {
            map,
            source,
            reference,
            sel,
            fit,
            texture: _,
        } = self;
        let saved = MapSaved {
            map: map.clone(),
            source: source.clone(),
            reference: *reference,
            picked: sel.map(|(scan, point)| Cell { scan, point }),
            fit: fit.clone(),
        };
        saved.store()
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let MapSaved {
            map,
            source,
            reference,
            picked,
            fit,
        } = MapSaved::read(member)?;
        Ok(MapView {
            map,
            source,
            reference,
            sel: picked.map(|Cell { scan, point }| (scan, point)),
            fit,
            texture: None,
        })
    }
}

impl Part for InsituWindow {
    const PLACE: &'static str = "insitu_map";
    type Saved = InsituSaved;

    fn saved(&self) -> InsituSaved {
        let InsituWindow {
            open: _,
            view,
            channel,
            xanes_flat,
            grid,
            autoscale,
            vmin,
            vmax,
            limit_step: _,
            profile,
            show_marker,
            fit_max_peaks,
            plot: _,
            plot_dirty: _,
            drawn: _,
            view3d: _,
            scene: _,
            status: _,
            failed: _,
        } = self;
        InsituSaved {
            channel: *channel,
            xanes_flat: *xanes_flat,
            grid: *grid,
            autoscale: *autoscale,
            vmin: *vmin,
            vmax: *vmax,
            profile: *profile,
            show_marker: *show_marker,
            fit_max_peaks: *fit_max_peaks,
            view: view.clone(),
        }
    }

    fn restore(&mut self, saved: InsituSaved) {
        let InsituWindow {
            open: _,
            view,
            channel,
            xanes_flat,
            grid,
            autoscale,
            vmin,
            vmax,
            limit_step,
            profile,
            show_marker,
            fit_max_peaks,
            plot: _,
            plot_dirty,
            drawn: _,
            view3d,
            scene: _,
            status,
            failed,
        } = self;
        InsituSaved {
            channel: *channel,
            xanes_flat: *xanes_flat,
            grid: *grid,
            autoscale: *autoscale,
            vmin: *vmin,
            vmax: *vmax,
            profile: *profile,
            show_marker: *show_marker,
            fit_max_peaks: *fit_max_peaks,
            view: *view,
        } = saved;
        *limit_step = 1.0 / LIMIT_STEPS;
        *plot_dirty = true;
        *view3d = false;
        *status = Held::default();
        *failed = Said::default();
    }
}

#[cfg(test)]
mod tests {
    use eframe::{egui, egui_wgpu::RenderState};
    use feffit::project::{Attribute, Grid as Table, Value, put};
    use feffit::xasdata::XasGroup;

    use super::super::Built;
    use super::*;
    use crate::project::refused;
    use crate::project::stage::{Screen, Shown, Stage, damaged, opened, said, screen};
    use crate::session::Session;

    impl Shown for InsituWindow {
        fn started(render_state: &RenderState) -> Self {
            let mut window = InsituWindow::new(render_state);
            window.open = true;
            window
        }

        fn shown(&mut self, ui: &mut egui::Ui, session: &Session) {
            self.show(ui.ctx(), &session.groups);
        }
    }

    /// Three scans, the second not measured as far, and a group no map takes.
    fn session() -> Session {
        let mut session = Session::new();
        for (label, shift, points) in [("a", 0.0, 80), ("b", 3.0, 60), ("c", 6.0, 80)] {
            let energy: Vec<f64> = (0..points).map(|i| 8940.0 + i as f64).collect();
            let edge = |&e: &f64| 1.0 / (1.0 + (-(e - 8979.0 - shift) / 4.0).exp());
            let mu: Vec<f64> = energy.iter().map(edge).collect();
            let mut group = XasGroup::from_mu(label, energy, mu.clone());
            group.flat = Some(mu.iter().map(|v| 0.9 * v).collect());
            group.norm = Some(mu);
            let r: Vec<f64> = (0..60).map(|i| 0.1 * i as f64).collect();
            let shell = |r: &f64| (-((r - 2.0) / 0.3).powi(2)).exp() + 0.02 * shift * r;
            group.chir_mag = Some(r.iter().map(shell).collect());
            group.r = Some(r);
            session.add_group(group);
        }
        session.add_group(XasGroup::from_mu("raw", vec![1.0, 2.0], vec![0.1, 0.2]));
        session
    }

    /// Everything set, and a peak fitted to the profile.
    fn mapped(channel: SeriesKind, profile: ProfileMode) -> Screen<InsituWindow> {
        let mut h = screen::<InsituWindow>(session());
        let Stage { window, session } = h.state_mut();
        window.channel = channel;
        window.xanes_flat = true;
        window.grid = Grid {
            start: Some(8950.0),
            stop: None,
            steps: Some(50),
        };
        window.build_from_groups(&session.groups);
        (window.autoscale, window.vmin, window.vmax) = (false, -0.25, 0.75);
        (window.profile, window.show_marker) = (profile, false);
        window.fit_max_peaks = 2;
        let (view, _) = window.view.get_mut(&session.groups).unwrap();
        view.reference = Some(1);
        view.select((2, 20));
        view.fit_profile(profile, 2);
        h
    }

    #[test]
    fn a_fit_says_its_units_along_a_scan() {
        let of = |channel| {
            let mut root = Group::default();
            let mut h = mapped(channel, ProfileMode::Scan);
            let Stage { window, session } = h.state_mut();
            let (view, _) = window.view.get_mut(&session.groups).unwrap();
            view.reference = None;
            view.fit_profile(ProfileMode::Scan, 1);
            put(&mut root, "map", &h.state().window.saved()).unwrap();
            ["peaks/00001/center", "peaks/00001/area", "slope"].map(|value| {
                let value = format!("/map/result/fit/result/curve/{value}");
                match root.member(&value) {
                    Some(Member::Data(data)) => data.attributes.get("units").cloned(),
                    _ => panic!("no {value}"),
                }
            })
        };
        let unit = |text: &str| Some(Attribute::Text(text.to_owned()));
        let energy = [unit("eV"), unit("eV"), unit("1/eV")];
        assert_eq!(of(SeriesKind::Xanes), energy);
        assert_eq!(of(SeriesKind::Rdf), [unit("angstrom"), None, None]);
    }

    fn of_a_file(marked: bool) -> Screen<InsituWindow> {
        let mut h = screen::<InsituWindow>(session());
        let map = SeriesMap {
            kind: SeriesKind::Rdf,
            x: vec![0.0, 1.0, 2.0],
            labels: vec!["one".to_owned(), "two".to_owned()],
            rows: vec![vec![0.0, 0.5, 1.0], vec![1.0, f64::NAN, 0.0]],
        };
        let window = &mut h.state_mut().window;
        window.set_map(Built::opened(map, marked, "series.dat".as_ref()));
        window.status = Held::default();
        h
    }

    #[test]
    fn a_window_opens_as_it_was_saved() {
        opened(&mut screen::<InsituWindow>(Session::new()));
        for marked in [false, true] {
            opened(&mut of_a_file(marked));
        }

        type Happens = fn(&mut Session);
        let happens: [(Option<&str>, Happens); 4] = [
            (None, |_| {}),
            (None, |session| session.rename(2, "renamed".to_owned())),
            (Some("changed since the run: c"), |session| {
                session.change(2, |group| group.mu[0] = 0.5);
            }),
            (Some("removed since the run: c"), |session| {
                session.remove_group(2);
            }),
        ];
        for (channel, profile) in [
            (SeriesKind::Xanes, ProfileMode::Scan),
            (SeriesKind::Rdf, ProfileMode::Trace),
        ] {
            for (mark, happens) in happens {
                let mut h = mapped(channel, profile);
                happens(&mut h.state_mut().session);
                h.state_mut().window.status = Held::default();
                let said = said(&opened(&mut h));
                let marks: Vec<_> = said
                    .iter()
                    .filter(|t| t.contains("since the run"))
                    .collect();
                assert_eq!(marks.is_empty(), mark.is_none(), "{marks:?}");
                let mark = mark.unwrap_or_default();
                assert!(marks.iter().all(|t| t.contains(mark)), "{mark}: {marks:?}");
            }
        }
    }

    #[test]
    fn a_damaged_map_is_refused_at_its_place_or_shown() {
        let of_groups = mapped(SeriesKind::Xanes, ProfileMode::Scan);
        let of_a_file = of_a_file(true);
        let shorter = ["result/fit/result/curve/peaks: one fewer"];
        for (mut h, shorter) in [(of_groups, &shorter[..]), (of_a_file, &[])] {
            let taken = damaged(&mut h, |window, session| {
                let Some((view, since)) = window.view.get_mut(&session.groups) else {
                    return;
                };
                view.map.to_dat(view.reference, !since.is_current());
                for profile in [ProfileMode::Scan, ProfileMode::Trace] {
                    view.fit_profile(profile, window.fit_max_peaks);
                }
            });
            assert_eq!(taken, shorter);
        }
    }

    #[test]
    fn what_the_window_cannot_show_is_refused_at_its_place() {
        let h = mapped(SeriesKind::Xanes, ProfileMode::Scan);
        let no_scans = Table::new(0, 50, Vec::new()).unwrap();
        for (place, value, problem) in [
            ("max_peaks", Value::Whole(0), "is 0, outside 1 to 10"),
            ("grid/steps", Value::Whole(1), "is 1, outside 2 to 20000"),
            (
                "result/map/values",
                Value::Grid(no_scans),
                "has 0 scans of 50 points",
            ),
            (
                "result/map/labels",
                Value::Texts(vec!["a".to_owned()]),
                "has 1 names for 3 scans",
            ),
            ("result/reference", Value::Whole(4), "is 4, of 3 scans"),
            ("result/picked/scan", Value::Whole(4), "is 4, of 3 scans"),
            (
                "result/picked/point",
                Value::Whole(51),
                "is 51, of 50 points",
            ),
            (
                "result/fit/settings/scan",
                Value::Whole(0),
                "is 0, and a place in a list is counted from 1",
            ),
            (
                "result/fit/result/curve/model",
                Value::Reals(vec![0.5; 2]),
                "has 2 points and x 50",
            ),
        ] {
            let why = refused(&h.state().window, |part| {
                let (home, name) = place.rsplit_once('/').unwrap_or(("", place));
                let homes = home.split('/').filter(|home| !home.is_empty());
                let group = homes.fold(part, |group, home| match group.members.get_mut(home) {
                    Some(Member::Group(inner)) => inner,
                    _ => panic!("no group {home}"),
                });
                let Some(Member::Data(data)) = group.members.get_mut(name) else {
                    panic!("no {place}");
                };
                data.value = value;
            });
            assert_eq!(why, format!("/project/insitu_map/{place}: {problem}"));
        }
    }
}
