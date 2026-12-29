//! The **Group values** window: Athena's tables of E0, edge step and energy
//! shift, with the uncertainty of the alignment that set it, over the checked
//! or all groups, with their average and standard deviation (Demeter
//! `UI/Athena/Main.pm` `parameter_table`), and its white-line positions
//! (`Athena.pm` `find_wl`), plotted against the order of the groups.

use std::fmt::Write as _;
use std::path::Path;

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::digits::statistic;
use feffit::xasdata::XasGroup;
use feffit::xasdata::process::align::AlignWith;
use feffit::xasdata::process::whiteline::white_line_of;
use rsplot::YAxis;

use crate::chi_io::one_line;
use crate::group_tools::{e0_lines, show_e0_notes};
use crate::plot::{BLUE, RED};
use crate::session::Groups;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Which {
    Checked,
    All,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quantity {
    E0,
    EdgeStep,
    Shift,
    WhiteLine,
}

impl Quantity {
    const ALL: [Quantity; 4] = [
        Quantity::E0,
        Quantity::EdgeStep,
        Quantity::Shift,
        Quantity::WhiteLine,
    ];

    fn label(self) -> &'static str {
        match self {
            Quantity::E0 => "E₀ (eV)",
            Quantity::EdgeStep => "edge step",
            Quantity::Shift => "energy shift (eV)",
            Quantity::WhiteLine => "white line (eV)",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Quantity::E0 => "e0",
            Quantity::EdgeStep => "edge_step",
            Quantity::Shift => "energy_shift",
            Quantity::WhiteLine => "white_line",
        }
    }
}

/// One group's values.
#[derive(Clone, PartialEq)]
struct Row {
    label: String,
    e0: Option<f64>,
    step: Option<f64>,
    shift: f64,
    shift_error: Option<f64>,
    white_line: Result<f64, String>,
}

impl Row {
    fn of(g: &XasGroup) -> Self {
        Self {
            label: g.label.clone(),
            e0: g.e0,
            step: g.edge_step,
            shift: g.energy_shift,
            shift_error: g.energy_shift_error,
            white_line: white_line_of(g).map_err(|e| e.to_string()),
        }
    }

    fn value(&self, q: Quantity) -> Option<f64> {
        match q {
            Quantity::E0 => self.e0,
            Quantity::EdgeStep => self.step,
            Quantity::Shift => Some(self.shift),
            Quantity::WhiteLine => self.white_line.as_ref().ok().copied(),
        }
    }
}

/// Athena's `%9.5f`, and its white line's `%9.3f`; an edge step takes after
/// the scale of its μ(E), which may be too small for these.
fn text_of(v: f64, q: Quantity) -> String {
    match q {
        Quantity::EdgeStep => statistic(v, 5),
        Quantity::WhiteLine => format!("{v:.3}"),
        _ => format!("{v:.5}"),
    }
}

/// The average and the standard deviation (n − 1, as Athena's
/// Statistics::Descriptive) of two or more values.
fn stats(values: &[f64]) -> Option<(f64, f64)> {
    let n = values.len();
    if n < 2 {
        return None;
    }
    let mean = values.iter().sum::<f64>() / n as f64;
    let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1) as f64;
    Some((mean, var.sqrt()))
}

pub struct GroupValuesWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    which: Which,
    plot_what: Quantity,
    /// The groups listed, each by its index in the session.
    rows: Vec<(usize, Row)>,
    /// What the plot shows, to draw it again only when that changes.
    plotted: Option<(Vec<Row>, Quantity)>,
    /// What the last Save… wrote, or why it did not.
    saved: Option<Result<String, String>>,
}

impl GroupValuesWindow {
    /// Build the window with its own plot (`PlotId` 15).
    pub fn new(render_state: &RenderState) -> Self {
        let mut plot = crate::plot::Plot::new(render_state, 15);
        plot.set_graph_title("Group values");
        plot.set_empty_hint("Check groups in the list, or show all groups.");
        Self {
            open: false,
            plot,
            which: Which::Checked,
            plot_what: Quantity::E0,
            rows: Vec::new(),
            plotted: None,
            saved: None,
        }
    }

    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
    }

    fn refresh(&mut self, groups: &Groups, checked: &[usize]) {
        let listed = match self.which {
            Which::All => (0..groups.len()).collect(),
            Which::Checked => checked.to_vec(),
        };
        self.rows = listed
            .into_iter()
            .filter_map(|i| Some((i, Row::of(groups.get(i)?))))
            .collect();
    }

    pub fn show(&mut self, ctx: &egui::Context, groups: &Groups, checked: &[usize]) {
        if !self.open {
            return;
        }
        self.refresh(groups, checked);
        let mut open = self.open;
        crate::window::detached_panels(
            ctx,
            "group_values",
            "Group values",
            &mut open,
            [900.0, 600.0],
            |ui| {
                egui::Panel::left("group_values_controls")
                    .resizable(true)
                    .default_size(240.0)
                    .show(ui, |ui| {
                        crate::window::panel_scroll(ui)
                            .show(ui, |ui| self.controls(ui, groups, checked));
                    });
                crate::window::fill_with_footer(
                    ui,
                    "group_values",
                    self,
                    |s, ui| s.table(ui),
                    |s, ui| {
                        let rows = s.rows.iter().map(|(_, r)| r.clone());
                        let now = (rows.collect(), s.plot_what);
                        if s.plotted.as_ref() != Some(&now) {
                            s.rebuild_plot();
                            s.plotted = Some(now);
                        }
                        crate::plot::show(&mut s.plot, ui);
                    },
                );
            },
        );
        self.open = open;
    }

    fn controls(&mut self, ui: &mut egui::Ui, groups: &Groups, checked: &[usize]) {
        ui.label("Groups:");
        let mut changed = ui
            .radio_value(&mut self.which, Which::Checked, "checked")
            .changed();
        changed |= ui.radio_value(&mut self.which, Which::All, "all").changed();
        if changed {
            self.refresh(groups, checked);
        }
        let listed = self.rows.iter().map(|&(i, _)| i);
        show_e0_notes(ui, "listed", groups, listed, AlignWith::Mu);
        ui.separator();
        ui.label("Plot against the groups' order:");
        for q in Quantity::ALL {
            ui.radio_value(&mut self.plot_what, q, q.label());
        }
        ui.separator();
        if ui
            .add_enabled(!self.rows.is_empty(), egui::Button::new("Save…"))
            .on_hover_text("Write the table as tab-separated columns")
            .clicked()
            && let Some(path) = crate::desktop::FileDialog::new()
                .add_filter("text", &["txt", "dat"])
                .set_file_name("group_values.txt")
                .save_file()
        {
            self.saved = Some(self.save_to(groups, &path));
        }
        ui.weak(
            "The shift's ± is the uncertainty of the alignment that set it; a shift \
             set by hand has none. The white line is the first maximum of μ(E) above \
             E₀, refined on the flattened μ(E), as Athena finds it.",
        );
        match &self.saved {
            Some(Ok(n)) => {
                ui.label(n);
            }
            Some(Err(e)) => {
                ui.colored_label(RED, e);
            }
            None => {}
        }
    }

    fn rebuild_plot(&mut self) {
        self.plot.clear();
        let q = self.plot_what;
        let points: Vec<(f64, f64, f64)> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, (_, r))| {
                let err = if q == Quantity::Shift {
                    r.shift_error.unwrap_or(0.0)
                } else {
                    0.0
                };
                Some((i as f64, r.value(q)?, err))
            })
            .collect();
        if points.is_empty() {
            return;
        }
        self.plot.set_graph_x_label("group, in list order");
        self.plot.set_graph_y_label(q.label(), YAxis::Left);
        let x: Vec<f64> = points.iter().map(|p| p.0).collect();
        let y: Vec<f64> = points.iter().map(|p| p.1).collect();
        let errors: Vec<f64> = points.iter().map(|p| p.2).collect();
        let errors = errors.iter().any(|&e| e > 0.0).then_some(errors.as_slice());
        self.plot
            .add_points_with_errors(&x, &y, errors, BLUE, q.label());
    }

    fn table(&mut self, ui: &mut egui::Ui) {
        if self.rows.is_empty() {
            ui.weak(match self.which {
                Which::Checked => "No group is checked.",
                Which::All => "No group is loaded.",
            });
            return;
        }
        let fmt = |v: Option<f64>, q: Quantity| v.map_or("—".to_owned(), |v| text_of(v, q));
        egui::ScrollArea::both()
            .id_salt("group_values_table")
            .show(ui, |ui| {
                egui::Grid::new("group_values_rows")
                    .striped(true)
                    .show(ui, |ui| {
                        for h in [
                            "#",
                            "group",
                            "E₀ (eV)",
                            "edge step",
                            "shift (eV)",
                            "±",
                            "white line (eV)",
                        ] {
                            ui.strong(h);
                        }
                        ui.end_row();
                        for (i, (_, r)) in self.rows.iter().enumerate() {
                            ui.label(i.to_string());
                            ui.label(&r.label);
                            ui.monospace(fmt(r.e0, Quantity::E0));
                            ui.monospace(fmt(r.step, Quantity::EdgeStep));
                            ui.monospace(fmt(Some(r.shift), Quantity::Shift));
                            ui.monospace(statistic(r.shift_error, 5));
                            match &r.white_line {
                                Ok(v) => ui.monospace(fmt(Some(*v), Quantity::WhiteLine)),
                                Err(e) => ui.weak("—").on_hover_text(e),
                            };
                            ui.end_row();
                        }
                        let columns = [Quantity::E0, Quantity::EdgeStep, Quantity::Shift];
                        for (name, pick) in [("average", 0), ("std dev", 1)] {
                            ui.label("");
                            ui.strong(name);
                            for q in columns {
                                ui.monospace(fmt(self.stat(q).map(|s| [s.0, s.1][pick]), q));
                            }
                            ui.label("");
                            let wl = self.stat(Quantity::WhiteLine).map(|s| [s.0, s.1][pick]);
                            ui.monospace(fmt(wl, Quantity::WhiteLine));
                            ui.end_row();
                        }
                    });
            });
    }

    fn stat(&self, q: Quantity) -> Option<(f64, f64)> {
        let values: Vec<f64> = self.rows.iter().filter_map(|(_, r)| r.value(q)).collect();
        stats(&values)
    }

    /// The table as tab-separated columns, its averages, its standard
    /// deviations, why a group has no white line and what is wrong with its E0
    /// as comments; a missing value is `nan`. `row` is the graph's x, `index`
    /// the group's in the session.
    fn text(&self, groups: &Groups) -> String {
        let num = |v: Option<f64>, q: Quantity| v.map_or("nan".to_owned(), |v| text_of(v, q));
        let mut t = String::from(
            "# group values: E0, edge step, energy shift (± from the alignment that set it), \
             white line; nan where a group has none\n\
             # row\tindex\tgroup\te0\tedge_step\tenergy_shift\tenergy_shift_error\twhite_line\n",
        );
        for (row, (i, r)) in self.rows.iter().enumerate() {
            let _ = writeln!(
                t,
                "{row}\t{i}\t{}\t{}\t{}\t{}\t{}\t{}",
                one_line(&r.label),
                num(r.e0, Quantity::E0),
                num(r.step, Quantity::EdgeStep),
                num(Some(r.shift), Quantity::Shift),
                r.shift_error.map_or("nan".to_owned(), |v| statistic(v, 5)),
                num(r.value(Quantity::WhiteLine), Quantity::WhiteLine),
            );
        }
        for (name, pick) in [("average", 0), ("std_dev", 1)] {
            let s = |q| num(self.stat(q).map(|s| [s.0, s.1][pick]), q);
            let _ = writeln!(
                t,
                "# {name}\t\t\t{}\t{}\t{}\t\t{}",
                s(Quantity::E0),
                s(Quantity::EdgeStep),
                s(Quantity::Shift),
                s(Quantity::WhiteLine),
            );
        }
        for (i, r) in &self.rows {
            if let Err(why) = &r.white_line {
                let _ = writeln!(t, "# no white line for group {i}: {}", one_line(why));
            }
        }
        for line in e0_lines(self.rows.iter().filter_map(|&(i, _)| groups.get(i))) {
            let _ = writeln!(t, "# {}", one_line(&line));
        }
        t
    }

    fn save_to(&self, groups: &Groups, path: &Path) -> Result<String, String> {
        crate::outputs::write_named(path, &self.text(groups))
            .map(|()| format!("Saved {} group(s) to {}", self.rows.len(), path.display()))
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// MCP `group_values`: the groups and the quantity plotted, then the table
    /// (and with `save` the table written).
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        checked: &[usize],
        a: &crate::mcp::GroupValuesArgs,
    ) -> Result<String, String> {
        let (which, plot_what) = self.check_mcp(groups, checked, a)?;
        self.open = true;
        self.which = which;
        self.plot_what = plot_what;
        self.refresh(groups, checked);
        let mut text = self.text(groups);
        if let Some(path) = &a.save {
            let saved = self.save_to(groups, path);
            self.saved = Some(saved.clone());
            text.push_str(&saved.map_err(|e| format!("{e}\n{text}"))?);
        }
        Ok(text)
    }

    /// Every argument of a `group_values` call checked, the window left as
    /// it is: which groups and the quantity plotted.
    fn check_mcp(
        &self,
        groups: &[XasGroup],
        checked: &[usize],
        a: &crate::mcp::GroupValuesArgs,
    ) -> Result<(Which, Quantity), String> {
        let which = match a.groups.as_deref() {
            None => self.which,
            Some("checked") => Which::Checked,
            Some("all") => Which::All,
            Some(other) => return Err(format!("groups {other:?}: give \"checked\" or \"all\"")),
        };
        let plot_what = match &a.plot {
            Some(p) => Quantity::ALL
                .into_iter()
                .find(|q| q.name() == p)
                .ok_or_else(|| {
                    format!("plot {p:?}: give e0, edge_step, energy_shift or white_line")
                })?,
            None => self.plot_what,
        };
        if let Some(p) = &a.save {
            p.check_save()?;
        }
        // The rows refresh lists.
        let none = match which {
            Which::Checked => !checked.iter().any(|&i| i < groups.len()),
            Which::All => groups.is_empty(),
        };
        if none {
            return Err(match which {
                Which::Checked => "no group is checked".to_owned(),
                Which::All => "no group is loaded".to_owned(),
            });
        }
        Ok((which, plot_what))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spread_is_athenas_sample_standard_deviation() {
        let (mean, sd) = stats(&[1.0, 2.0, 4.0]).unwrap();
        assert!((mean - 7.0 / 3.0).abs() < 1e-12);
        assert!((sd - (7.0f64 / 3.0).sqrt()).abs() < 1e-12, "{sd}");
        assert_eq!(stats(&[1.0]), None);
    }
}
