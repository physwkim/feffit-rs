//! The Plot Data window in a project file. A curve is saved as it was read or
//! sent: its file, its group and its fit may be gone, or another by now.

use feffit::project::{Group, Member, PlaceInList, ProjectError, Stored, record};

use super::{
    FitOverlay, GroupTrace, Loaded, PeakMode, PlotDataWindow, STACK, View, displayed_item,
    item_derivable,
};
use crate::file_browser::FileBrowser;
use crate::plot::CurveOf;
use crate::plot_files::{FileType, GraphItem, LoadedTrace, Monitor, RawChannel};
use crate::project::{Part, within};

pub struct PlotDataSaved {
    graph_item: GraphItem,
    loaded: Loaded,
    overlay: Option<FitOverlay>,
    highlighted: Option<Highlighted>,
    view: View,
    stack: f64,
    same_height: bool,
    show_average: bool,
    peak_mode: PeakMode,
    peak_lo: f64,
    peak_hi: f64,
    peak_target: f64,
}

record! {
    struct PlotDataSaved: "NXcollection" {
        graph_item,
        loaded as "plotted",
        overlay as "fit",
        highlighted,
        view,
        stack as "stacking",
        same_height,
        show_average as "average",
        peak_mode,
        peak_lo as "peak_from",
        peak_hi as "peak_to",
        peak_target,
    }
    with as_the_window_has_it
}

/// The curve picked in the legend.
enum Highlighted {
    Average,
    File { at: usize },
    Group { at: usize },
}

record! {
    enum Highlighted: "NXparameters" {
        "average" = Average,
        "file" = File { at: place },
        "group" = Group { at: place },
    }
}

record! {
    enum View { Flat = "lines_2d", Lines = "lines_3d", Surface = "surface_3d" }
}

record! {
    enum PeakMode { Max = "max", Min = "min", AtY = "x_at_y" }
}

record! {
    struct LoadedTrace: "NXcollection" {
        path, label, item as "graph_item", x_label, y_label, left_out,
    }
    "curve": "NXdata" { x, y, clamped }
    with a_curve_of_a_file
}

record! {
    struct GroupTrace: "NXcollection" { of as "group", label, item as "graph_item", gaps }
    "curve": "NXdata" { x, y }
    with a_curve_of_a_group
}

record! {
    struct FitOverlay: "NXcollection" { label, item as "graph_item", kweight, shown }
    "curve": "NXdata" { x, data, model }
    with the_curves_of_a_fit
}

impl Stored for GraphItem {
    fn store(&self) -> Result<Member, ProjectError> {
        word(*self).store()
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let found = String::read(member)?;
        let item = items().find(|&item| word(item) == found);
        item.ok_or_else(|| not_of(&found, items()))
    }
}

/// What a graph is of. The screen has the ends of file names for it.
fn word(item: GraphItem) -> String {
    let word = match item {
        GraphItem::XmuF => "mu",
        GraphItem::XmuNorm => "norm",
        GraphItem::XmuD1 => "dmude",
        GraphItem::XmuD2 => "d2mude",
        GraphItem::ChiK => "chi_k",
        GraphItem::ChiR => "chi_r",
        GraphItem::DatK => "data_chi_k",
        GraphItem::DatR => "data_chi_r",
        GraphItem::DatQ => "data_chi_q",
        GraphItem::FitK => "model_chi_k",
        GraphItem::FitR => "model_chi_r",
        GraphItem::FitQ => "model_chi_q",
        GraphItem::BkgE => "bkg",
        GraphItem::BkgK => "bkg_k",
        GraphItem::Result => "result",
        GraphItem::Raw(channel) => match channel {
            RawChannel::Transmission => "mu_transmission",
            RawChannel::Fluorescence => "mu_fluorescence",
            RawChannel::Reference => "mu_reference",
            RawChannel::FluorescenceSdd => "mu_fluorescence_sdd",
            RawChannel::Monitor(Monitor::I0) => "i0",
            RawChannel::Monitor(Monitor::It) => "it",
            RawChannel::Monitor(Monitor::If) => "fluorescence",
            RawChannel::Monitor(Monitor::Ir) => "iref",
            RawChannel::Monitor(Monitor::Im) => "im",
            RawChannel::SddSum => "sdd_sum",
            RawChannel::SddElement(n) => return format!("sdd_{n}"),
        },
    };
    word.to_owned()
}

fn items() -> impl Iterator<Item = GraphItem> {
    (FileType::ALL.into_iter()).flat_map(|file_type| file_type.items().iter().copied())
}

fn not_of(found: &str, items: impl Iterator<Item = GraphItem>) -> ProjectError {
    let words: Vec<String> = items.map(word).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    ProjectError::not_of(found, &words)
}

fn one_of(item: GraphItem, takes: impl Fn(GraphItem) -> bool) -> Result<(), ProjectError> {
    if takes(item) {
        return Ok(());
    }
    let items = items().filter(|&item| takes(item));
    Err(not_of(&word(item), items).inside("graph_item"))
}

fn as_the_window_has_it(saved: &PlotDataSaved, group: &mut Group) -> Result<(), ProjectError> {
    let overlay = saved.overlay.as_ref().filter(|fit| fit.shown);
    let item = displayed_item(&saved.loaded, overlay, saved.graph_item);
    for x in ["peak_from", "peak_to", "plotted/peaks/x"] {
        on_the_x_axis(x, item, group);
    }
    for y in ["peak_target", "plotted/peaks/y"] {
        on_the_y_axis(y, item, group);
    }
    within(&STACK, &saved.stack, "/stacking")?;
    let (at, curves) = match saved.highlighted {
        None | Some(Highlighted::Average) => return Ok(()),
        Some(Highlighted::File { at }) => (at, saved.loaded.files().len()),
        Some(Highlighted::Group { at }) => (at, saved.loaded.groups().len()),
    };
    if at < curves {
        return Ok(());
    }
    let problem = format!("is {}, of {curves} curves", PlaceInList(at));
    Err(ProjectError::at("/highlighted/at", problem))
}

fn a_curve_of_a_file(of: &LoadedTrace, group: &mut Group) -> Result<(), ProjectError> {
    drawn(&["y", "clamped"], of.item, group)
}

fn a_curve_of_a_group(of: &GroupTrace, group: &mut Group) -> Result<(), ProjectError> {
    one_of(of.item, item_derivable)?;
    drawn(&["y"], of.item, group)
}

fn the_curves_of_a_fit(fit: &FitOverlay, group: &mut Group) -> Result<(), ProjectError> {
    one_of(fit.item, |item| FileType::Fit.items().contains(&item))?;
    let item = word(fit.item);
    let problem = match (fit.item.applies_kweight(), fit.kweight) {
        (true, None) => format!("is not set, which {item} needs"),
        (false, Some(_)) => format!("is set, which {item} does not have"),
        _ if fit.model.is_empty() => return drawn(&["data"], fit.item, group),
        _ => return drawn(&["data", "model"], fit.item, group),
    };
    Err(ProjectError::at("/kweight", problem))
}

/// Makes a plot of the `curves` of `item`, each as long as its x.
fn drawn(curves: &[&str], item: GraphItem, group: &mut Group) -> Result<(), ProjectError> {
    for name in curves {
        group.check_length(&format!("curve/{name}"), "curve/x")?;
    }
    group.plot("curve", "curve/x", curves);
    on_the_x_axis("curve/x", item, group);
    Ok(())
}

/// Says of the value at `place` that it is one on the x axis of a graph of
/// `item`, which is one of its file's own if only the file could tell.
fn on_the_x_axis(place: &str, item: GraphItem, group: &mut Group) {
    let axis = match item {
        GraphItem::XmuF
        | GraphItem::XmuNorm
        | GraphItem::XmuD1
        | GraphItem::XmuD2
        | GraphItem::BkgE
        | GraphItem::Raw(_) => "energy",
        GraphItem::ChiK | GraphItem::DatK | GraphItem::FitK | GraphItem::BkgK => "k",
        GraphItem::ChiR | GraphItem::DatR | GraphItem::FitR => "r",
        GraphItem::DatQ | GraphItem::FitQ => "q",
        GraphItem::Result => "x",
    };
    group.describe(place, "axis", axis);
    let units = match axis {
        "energy" => "eV",
        "k" | "q" => "1/angstrom",
        "r" => "angstrom",
        _ => return,
    };
    group.describe(place, "units", units);
}

fn on_the_y_axis(place: &str, item: GraphItem, group: &mut Group) {
    group.describe(place, "axis", &word(item));
}

impl Highlighted {
    /// `None` for a curve that is gone, whose highlight nothing shows.
    fn of(curve: &CurveOf, loaded: &Loaded) -> Option<Self> {
        let label = match curve {
            CurveOf::Average => return Some(Highlighted::Average),
            CurveOf::Group(_) => return None,
            CurveOf::Trace(label) => label,
        };
        let file = loaded.files().iter().position(|t| t.label == *label);
        let group = loaded.groups().iter().position(|t| t.label == *label);
        file.map(|at| Highlighted::File { at })
            .or(group.map(|at| Highlighted::Group { at }))
    }

    fn curve(&self, loaded: &Loaded) -> CurveOf {
        match *self {
            Highlighted::Average => CurveOf::Average,
            Highlighted::File { at } => CurveOf::Trace(loaded.files()[at].label.clone()),
            Highlighted::Group { at } => CurveOf::Trace(loaded.groups()[at].label.clone()),
        }
    }
}

impl Part for PlotDataWindow {
    const PLACE: &'static str = "plot_data";
    type Saved = PlotDataSaved;

    fn saved(&self) -> PlotDataSaved {
        let PlotDataWindow {
            plot: _,
            open: _,
            stack,
            signal_unit: _,
            same_height,
            unscaled: _,
            average_hidden: _,
            show_average,
            swap_bg: _,
            theme_dark: _,
            peak_lo,
            peak_hi,
            peak_mode,
            peak_target,
            overlay,
            highlighted,
            file_type: _,
            graph_item,
            loaded,
            picker_open: _,
            browser: _,
            pick_status: _,
            results_dir: _,
            data_dir: _,
            view,
            scene: _,
            legend3d: _,
            note3d: _,
            dirty: _,
        } = self;
        PlotDataSaved {
            graph_item: *graph_item,
            loaded: loaded.clone(),
            overlay: overlay.clone(),
            highlighted: (highlighted.as_ref()).and_then(|curve| Highlighted::of(curve, loaded)),
            view: *view,
            stack: *stack,
            same_height: *same_height,
            show_average: *show_average,
            peak_mode: *peak_mode,
            peak_lo: *peak_lo,
            peak_hi: *peak_hi,
            peak_target: *peak_target,
        }
    }

    fn restore(&mut self, saved: PlotDataSaved) {
        let picked = saved.highlighted.as_ref();
        let picked = picked.map(|picked| picked.curve(&saved.loaded));
        let PlotDataWindow {
            plot: _,
            open: _,
            stack,
            signal_unit: _,
            same_height,
            unscaled: _,
            average_hidden: _,
            show_average,
            swap_bg,
            theme_dark: _,
            peak_lo,
            peak_hi,
            peak_mode,
            peak_target,
            overlay,
            highlighted,
            file_type,
            graph_item,
            loaded,
            picker_open,
            browser,
            pick_status,
            results_dir: _,
            data_dir: _,
            view,
            scene: _,
            legend3d: _,
            note3d: _,
            dirty,
        } = self;
        PlotDataSaved {
            graph_item: *graph_item,
            loaded: *loaded,
            overlay: *overlay,
            highlighted: _,
            view: *view,
            stack: *stack,
            same_height: *same_height,
            show_average: *show_average,
            peak_mode: *peak_mode,
            peak_lo: *peak_lo,
            peak_hi: *peak_hi,
            peak_target: *peak_target,
        } = saved;
        *highlighted = picked;
        *file_type = graph_item.file_type();
        *swap_bg = false;
        *picker_open = false;
        *browser = FileBrowser::new("pd");
        pick_status.clear();
        *dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::PathBuf;

    use eframe::egui;
    use eframe::egui_wgpu::RenderState;
    use feffit::project::{Attribute, Value, put, take};
    use feffit::xasdata::XasGroup;
    use serde_json::json;

    use super::*;
    use crate::plot_files::RawChannel;
    use crate::project::refused;
    use crate::project::stage::{FATES, Screen, Shown, Stage, damaged, opened, said, screen};
    use crate::session::Session;

    const RATIO: GraphItem = GraphItem::Raw(RawChannel::Transmission);

    impl Shown for PlotDataWindow {
        fn started(render_state: &RenderState) -> Self {
            let mut window = PlotDataWindow::new(render_state);
            window.open();
            window
        }

        fn shown(&mut self, ui: &mut egui::Ui, session: &Session) {
            self.show_window(ui.ctx(), &session.groups);
        }
    }

    fn grid(from: f64, step: f64) -> Vec<f64> {
        (0..60).map(|i| from + step * f64::from(i)).collect()
    }

    fn wave(x: &[f64], phase: f64) -> Vec<f64> {
        x.iter().map(|x| (x + phase).sin()).collect()
    }

    /// Two reduced groups, the second measured twice at an energy, and one with
    /// no χ(k).
    fn session() -> Session {
        let mut session = Session::new();
        for (label, phase) in [("foil", 0.0), ("twice", 1.0), ("raw", 2.0)] {
            let mut energy = grid(8950.0, 2.0);
            if label == "twice" {
                energy[31] = energy[30];
            }
            let mu = wave(&energy, phase);
            let mut group = XasGroup::from_mu(label, energy, mu);
            if label != "raw" {
                let k = grid(0.0, 0.2);
                group.chi = Some(wave(&k, phase));
                group.k = Some(k);
            }
            session.add_group(group);
        }
        session
    }

    fn file(name: &str, item: GraphItem, x: Vec<f64>, y: Vec<f64>) -> LoadedTrace {
        LoadedTrace {
            path: PathBuf::from("/data").join(name),
            label: name.to_owned(),
            item,
            x_label: None,
            y_label: None,
            x,
            y,
            clamped: None,
            left_out: None,
        }
    }

    fn call(h: &mut Screen<PlotDataWindow>, args: serde_json::Value) -> String {
        let ctx = h.ctx.clone();
        let Stage { window, session } = h.state_mut();
        let args = serde_json::from_value(args).unwrap();
        let call = window.check_mcp(&args, &session.groups, false).unwrap();
        window.apply_mcp(&ctx, call, &session.groups).unwrap()
    }

    fn send_fit(window: &mut PlotDataWindow, item: GraphItem, kweight: i32, model: bool) {
        let x = grid(0.0, 0.2);
        let (data, fit) = (wave(&x, 0.2), wave(&x, 0.3));
        let fit = if model { fit } else { Vec::new() };
        window.set_fit_overlay("cu fit".to_owned(), item, x, data, fit, kweight);
    }

    /// Two files of one name, two groups and a fit in k, with everything set and
    /// the peaks caught.
    fn in_k() -> Screen<PlotDataWindow> {
        let mut h = screen::<PlotDataWindow>(session());
        call(
            &mut h,
            json!({"graph_item": "k.chi", "action": "add_groups"}),
        );
        call(
            &mut h,
            json!({"stack": 1.5, "same_height": true, "kweight": 3}),
        );
        let window = &mut h.state_mut().window;
        let k = || grid(0.0, 0.2);
        window.loaded.set_files(vec![
            file("cuk.dat", GraphItem::DatK, k(), wave(&k(), 0.5)),
            file("cuk.dat", GraphItem::DatK, k(), wave(&k(), 0.7)),
        ]);
        window.loaded.set_smooth5(true);
        window.show_average = true;
        send_fit(window, GraphItem::FitK, 2, true);
        (window.peak_lo, window.peak_hi) = (2.0, 9.0);
        window.catch_peaks();
        assert_eq!(window.loaded.peaks().len(), 4);
        window.pick_status.clear();
        h
    }

    /// Ratios of counts, one with counts not above zero, and a file with a part
    /// left out.
    fn of_scans() -> Screen<PlotDataWindow> {
        let mut h = screen::<PlotDataWindow>(session());
        call(&mut h, json!({"graph_item": "Transmission"}));
        let window = &mut h.state_mut().window;
        let energy = || grid(8950.0, 2.0);
        let mut ratio = file("cu.000", RATIO, energy(), wave(&energy(), 0.0));
        ratio.clamped = Some(ratio.y.clone());
        ratio.y[7] = f64::INFINITY;
        ratio.y[8] = f64::NAN;
        let mut short = file("cu.001", RATIO, energy(), wave(&energy(), 1.0));
        short.left_out = Some("line 62 is not whole".to_owned());
        window.loaded.set_files(vec![short, ratio]);
        window.loaded.set_clamp(true);
        window.peak_mode = PeakMode::AtY;
        window.peak_target = 0.25;
        (window.peak_lo, window.peak_hi) = (9060.0, 8960.0);
        window.catch_peaks();
        assert_eq!(window.loaded.peaks().len(), 2);
        h
    }

    /// The curves of a saved graph, whose file names the axes.
    fn of_a_graph() -> Screen<PlotDataWindow> {
        let mut h = screen::<PlotDataWindow>(session());
        call(&mut h, json!({"graph_item": "result"}));
        let window = &mut h.state_mut().window;
        let curves = ["one", "two"].map(|label| LoadedTrace {
            path: PathBuf::from("/data/all.result"),
            x_label: Some(GraphItem::FitR.x_label().to_owned()),
            y_label: Some(GraphItem::FitR.y_label()),
            ..file(label, GraphItem::Result, grid(0.0, 0.1), grid(1.0, -0.1))
        });
        window.loaded.set_files(curves.into());
        send_fit(window, GraphItem::FitR, 2, false);
        h
    }

    /// Curves of one point, of none, and of no number at all.
    fn of_nothing() -> Screen<PlotDataWindow> {
        let mut h = screen::<PlotDataWindow>(session());
        call(&mut h, json!({"graph_item": "f'", "action": "add_groups"}));
        let window = &mut h.state_mut().window;
        let xmu = GraphItem::XmuF;
        window.loaded.set_files(vec![
            file("one.xmu", xmu, vec![8979.0], vec![0.5]),
            file("none.xmu", xmu, Vec::new(), Vec::new()),
            file("nan.xmu", xmu, vec![8979.0, f64::NAN], vec![f64::NAN; 2]),
        ]);
        window.set_fit_overlay(
            "no fit".to_owned(),
            GraphItem::FitQ,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            0,
        );
        window.pick_status.clear();
        h
    }

    #[test]
    fn a_window_opens_as_it_was_saved() {
        opened(&mut screen::<PlotDataWindow>(Session::new()));
        for plotted in [in_k, of_scans, of_a_graph, of_nothing] {
            for view in View::ALL {
                let mut h = plotted();
                h.state_mut().window.view = view;
                h.state_mut().window.dirty = true;
                let mut other = opened(&mut h);
                let told = |h| call(h, json!({}));
                assert_eq!(told(&mut other), told(&mut h));
            }
        }
    }

    /// The curve of a group is a copy of what the group was.
    #[test]
    fn a_curve_stays_whatever_becomes_of_its_group() {
        for (_, happens) in FATES {
            let mut h = in_k();
            let curves = |h: &Screen<PlotDataWindow>| -> Vec<(String, Vec<f64>)> {
                let groups = h.state().window.loaded.groups().iter();
                groups.map(|t| (t.label.clone(), t.y.clone())).collect()
            };
            let before = curves(&h);
            happens(&mut h.state_mut().session, 1);
            assert_eq!(curves(&opened(&mut h)), before);
        }
    }

    #[test]
    fn the_curve_picked_in_the_legend_stays_picked() {
        let named = |label: &str| CurveOf::Trace(label.to_owned());
        let group = in_k().state().window.loaded.groups()[1].label.clone();
        for picked in [CurveOf::Average, named("cuk.dat [2]"), named(&group)] {
            let mut h = in_k();
            h.state_mut().window.toggle_highlight(picked.clone());
            let other = opened(&mut h);
            assert_eq!(other.state().window.highlighted, Some(picked));
        }

        // A 3D view does not drop the highlight with its curve.
        let mut h = in_k();
        h.state_mut().window.toggle_highlight(named("cuk.dat [2]"));
        call(&mut h, json!({"view": "3D lines"}));
        h.run();
        h.state_mut().window.loaded.remove_file(1);
        h.state_mut().window.traces_changed();
        opened(&mut h);
    }

    #[test]
    fn nothing_a_user_can_set_is_refused() {
        let mut h = in_k();
        // As a feffit.inp may have it.
        for kweight in [-1, 7, i32::MIN, i32::MAX] {
            send_fit(&mut h.state_mut().window, GraphItem::FitK, kweight, true);
            opened(&mut h);
        }
        call(&mut h, json!({"show_fit": false, "kweight": 0}));
        h.state_mut().window.peak_mode = PeakMode::Min;
        let said = said(&opened(&mut h));
        assert!(said.iter().any(|t| t.contains("Show Feffit fit")));

        // Peaks caught before the range was moved.
        let window = &mut h.state_mut().window;
        window.catch_peaks();
        (window.peak_hi, window.dirty) = (1.0, true);
        opened(&mut h);

        // Opened over a window with everything in it.
        let mut root = Group::default();
        put(&mut root, "w", &h.state().window.saved()).unwrap();
        let mut full = of_scans();
        full.state_mut().window.picker_open = true;
        let saved = take::<PlotDataSaved>(&mut root, "w").unwrap();
        full.state_mut().window.restore(saved);
        full.run();
        let [there, here] = [&full, &h].map(crate::project::stage::said);
        assert_eq!(there, here);
    }

    #[test]
    fn a_damaged_window_is_refused_at_its_place_or_shown() {
        let mut in_k = in_k();
        let picked = CurveOf::Trace("cuk.dat [2]".to_owned());
        in_k.state_mut().window.toggle_highlight(picked);
        let of_a_graph = (of_a_graph(), vec!["plotted/files: one fewer"]);
        for (mut h, shorter) in [(in_k, vec![]), (of_scans(), vec![]), of_a_graph] {
            let taken = damaged(&mut h, |window, _| {
                for view in View::ALL {
                    window.view = view;
                    window.rebuild();
                    window.catch_peaks();
                }
            });
            assert_eq!(taken, shorter);
        }
    }

    #[test]
    fn what_the_window_cannot_have_is_refused_at_its_place() {
        let mut h = in_k();
        let window = &mut h.state_mut().window;
        window.toggle_highlight(CurveOf::Trace("cuk.dat [2]".to_owned()));
        let group = window.loaded.groups()[0].of.to_string();
        let text = |text: &str| Value::Text(text.to_owned());
        let two = || Value::Reals(vec![0.5; 2]);
        let of_a_group = r#"not one of "mu", "norm", "dmude", "d2mude", "chi_k", "chi_r""#;
        let of_a_fit = r#"not one of "model_chi_k", "model_chi_r", "model_chi_q""#;
        let all: Vec<String> = items().map(|item| format!("{:?}", word(item))).collect();
        let lengths = "has 2 points and curve/x 60";
        for (place, value, problem) in [
            (
                "stacking",
                Value::Real(-1.0),
                "is -1, outside 0 to 1000000000000000000000000000000",
            ),
            (
                "view",
                text("4D"),
                r#"is "4D", not one of "lines_2d", "lines_3d", "surface_3d""#,
            ),
            (
                "graph_item",
                text("CHI_K"),
                &format!(r#"is "CHI_K", not one of {}"#, all.join(", ")),
            ),
            ("highlighted/at", Value::Whole(3), "is 3, of 2 curves"),
            ("plotted/kweight", Value::Whole(4), "is 4, outside 0 to 3"),
            (
                "plotted/files/00002/label",
                text("cuk.dat"),
                r#"is "cuk.dat", the name of another curve"#,
            ),
            (
                "plotted/groups/00002/label",
                text("cuk.dat"),
                r#"is "cuk.dat", the name of another curve"#,
            ),
            (
                "plotted/groups/00002/group",
                text(&group),
                "is that of another curve",
            ),
            (
                "plotted/groups/00002/graph_item",
                text("data_chi_k"),
                &format!(r#"is "data_chi_k", {of_a_group}"#),
            ),
            (
                "plotted/peaks/curve",
                Value::Texts(vec!["gone".to_owned(); 4]),
                r#"has "gone", the name of no curve"#,
            ),
            ("plotted/files/00001/curve/y", two(), lengths),
            ("plotted/groups/00001/curve/y", two(), lengths),
            ("fit/curve/data", two(), lengths),
            ("fit/curve/model", two(), lengths),
            (
                "fit/graph_item",
                text("chi_k"),
                &format!(r#"is "chi_k", {of_a_fit}"#),
            ),
        ] {
            let why = refused(&h.state().window, |part| {
                *data(part, place) = value;
            });
            assert_eq!(why, format!("/project/plot_data/{place}: {problem}"));
        }

        let why = refused(&h.state().window, |part| {
            *data(part, "fit/graph_item") = text("model_chi_r");
        });
        let place = "/project/plot_data/fit/kweight";
        assert_eq!(
            why,
            format!("{place}: is set, which model_chi_r does not have")
        );
        send_fit(&mut h.state_mut().window, GraphItem::FitR, 2, true);
        let why = refused(&h.state().window, |part| {
            *data(part, "fit/graph_item") = text("model_chi_k");
        });
        assert_eq!(why, format!("{place}: is not set, which model_chi_k needs"));
    }

    fn data<'a>(part: &'a mut Group, place: &str) -> &'a mut Value {
        let (home, name) = place.rsplit_once('/').unwrap_or(("", place));
        let homes = home.split('/').filter(|home| !home.is_empty());
        let group = homes.fold(part, |group, home| match group.members.get_mut(home) {
            Some(Member::Group(inner)) => inner,
            _ => panic!("no group {home}"),
        });
        match group.members.get_mut(name) {
            Some(Member::Data(data)) => &mut data.value,
            _ => panic!("no {place}"),
        }
    }

    #[test]
    fn a_graph_item_has_a_word_of_its_own() {
        let words: HashSet<String> = items().map(word).collect();
        assert_eq!(items().count(), words.len());
        for item in items() {
            let stored = item.store().unwrap();
            assert_eq!(GraphItem::read(&stored).unwrap(), item);
            let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
            assert!(word(item).chars().all(plain), "{}", word(item));
            assert!(item.file_type().items().contains(&item), "{}", word(item));
        }
    }

    #[test]
    fn a_value_on_the_graph_says_of_which_axis_it_is() {
        let of_a_file_s_own: &[_] = &[("peak_from", "x", None), ("peak_target", "result", None)];
        let in_k: &[_] = &[
            ("peak_from", "k", Some("1/angstrom")),
            ("peak_to", "k", Some("1/angstrom")),
            ("peak_target", "data_chi_k", None),
            ("plotted/peaks/x", "k", Some("1/angstrom")),
            ("plotted/peaks/y", "data_chi_k", None),
            ("plotted/files/00001/curve/x", "k", Some("1/angstrom")),
        ];
        let of_scans: &[_] = &[
            ("peak_from", "energy", Some("eV")),
            ("peak_target", "mu_transmission", None),
            ("plotted/peaks/x", "energy", Some("eV")),
        ];
        for (mut h, wanted) in [
            (self::in_k(), in_k),
            (self::of_scans(), of_scans),
            (of_a_graph(), of_a_file_s_own),
        ] {
            let window = &mut h.state_mut().window;
            // The picker is on another graph than the curves are of.
            window.graph_item = GraphItem::ChiR;
            let part = window.saved().store().unwrap();
            let part = part.as_group().unwrap();
            for &(place, axis, units) in wanted {
                let Some(Member::Data(value)) = part.member(place) else {
                    panic!("no {place}");
                };
                let said = ["axis", "units"].map(|name| match value.attributes.get(name) {
                    Some(Attribute::Text(text)) => Some(text.as_str()),
                    _ => None,
                });
                assert_eq!(said, [Some(axis), units], "{place}");
            }
        }
    }
}
