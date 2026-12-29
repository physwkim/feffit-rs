//! The **Merge** window: Athena's merge of scans in μ(E), normalized μ(E) or
//! χ(k) ([`merge_groups`]), on the standard's grid, into a new group computed
//! with the standard's settings and E0.

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::xasdata::XasGroup;
use feffit::xasdata::batch::ReduceParams;
use feffit::xasdata::process::align::AlignWith;
use feffit::xasdata::process::merge::{MergeSpace, MergeWeight, merge_groups};
use feffit::xasdata::process::{How, ProcessError, compute_like};
use rsplot::YAxis;

use crate::group_tools::{
    GroupChange, Marks, Pick, Said, checked, group_checkboxes, group_rows, has_chi, has_mu,
    has_norm, pick, pick_each, show_e0_notes, without,
};
use crate::plot::{BLUE, BROWN, CYAN, GREEN, ORANGE, PINK, PURPLE, RED};
use crate::session::{Groups, Held};

const PALETTE: [egui::Color32; 6] = [ORANGE, GREEN, PURPLE, CYAN, BROWN, PINK];

fn usable(space: MergeSpace) -> fn(&XasGroup) -> bool {
    match space {
        MergeSpace::Mu => has_mu,
        MergeSpace::Norm => has_norm,
        MergeSpace::Chi => has_chi,
    }
}

fn space_name(space: MergeSpace) -> &'static str {
    match space {
        MergeSpace::Mu => "mu",
        MergeSpace::Norm => "norm",
        MergeSpace::Chi => "chi",
    }
}

/// What a scan has to have to be merged in `space`.
fn what(space: MergeSpace) -> &'static str {
    match space {
        MergeSpace::Mu => "μ(E)",
        MergeSpace::Norm => "normalized μ(E)",
        MergeSpace::Chi => "χ(k)",
    }
}

fn weight_name(weight: MergeWeight) -> &'static str {
    match weight {
        MergeWeight::Importance => "importance",
        MergeWeight::EdgeStep => "edge step",
    }
}

/// The curve of `g` a merge in `space` reads.
fn curve(g: &XasGroup, space: MergeSpace) -> Option<(&[f64], &[f64])> {
    match space {
        MergeSpace::Mu => Some((&g.energy, &g.mu)),
        MergeSpace::Norm => g.norm.as_deref().map(|n| (&g.energy[..], n)),
        MergeSpace::Chi => g.k.as_deref().zip(g.chi.as_deref()),
    }
}

/// What a merge is made by.
#[derive(Clone, PartialEq)]
struct Settings {
    space: MergeSpace,
    weight: MergeWeight,
    /// Of the groups merged.
    standard: Pick,
    merged: Marks,
}

/// A merge made, for the plot and the report.
struct Made {
    x: Vec<f64>,
    mean: Vec<f64>,
    stddev: Vec<f64>,
    used: Vec<String>,
    excluded: Vec<String>,
    points_left_out: Vec<f64>,
    scans_with_gaps: Vec<String>,
    foils_left_out: Vec<String>,
    /// Why the merge has no reference foil where a scan has one.
    no_foil: Option<String>,
    /// A line on each scan and foil taken at an E0 with something wrong with
    /// it that neither the merge nor the window's picks tell of.
    e0_notes: Vec<String>,
    /// The same that the picks tell of, for a reply alone.
    e0_notes_at_picks: Vec<String>,
    label: String,
}

pub struct MergeWindow {
    pub open: bool,
    plot: crate::plot::Plot,
    space: MergeSpace,
    weight: MergeWeight,
    picked: Marks,
    standard: Pick,
    /// The last merge or why it failed, of the groups merged.
    last: Said<Settings, Held<Result<Made, String>>>,
    dirty: bool,
    /// The list's write the plot was drawn after.
    drawn: u64,
}

impl MergeWindow {
    /// Build the window with its own plot (`PlotId` 9).
    pub fn new(render_state: &RenderState) -> Self {
        let mut plot = crate::plot::Plot::new(render_state, 9);
        plot.set_graph_title("Merge");
        plot.set_empty_hint("Check two or more groups to merge.");
        Self {
            open: false,
            plot,
            space: MergeSpace::Mu,
            weight: MergeWeight::Importance,
            picked: Marks::default(),
            standard: Pick::default(),
            last: Said::default(),
            dirty: true,
            drawn: 0,
        }
    }

    pub fn plot_mut(&mut self) -> &mut crate::plot::Plot {
        &mut self.plot
    }

    fn settings(&self, groups: &Groups) -> Settings {
        let picked = checked(groups, &self.picked, usable(self.space));
        let standard = self
            .standard
            .at(groups)
            .filter(|s| picked.contains(s))
            .or(picked.first().copied());
        Settings {
            space: self.space,
            weight: self.weight,
            standard: Pick::of(groups, standard),
            merged: Marks::of(groups, picked),
        }
    }

    fn last(&self, groups: &Groups) -> Option<&Result<Made, String>> {
        self.last.get(&self.settings(groups))?.get(groups)
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        groups: &Groups,
        fallback: &ReduceParams,
    ) -> Vec<GroupChange> {
        let mut out = Vec::new();
        if !self.open {
            return out;
        }
        self.dirty |= groups.written_since(&mut self.drawn);
        let mut open = self.open;
        crate::window::detached_panels(ctx, "merge", "Merge", &mut open, [860.0, 560.0], |ui| {
            egui::Panel::left("merge_controls")
                .resizable(true)
                .default_size(290.0)
                .show(ui, |ui| {
                    crate::window::panel_scroll(ui).show(ui, |ui| {
                        if self.controls(ui, groups) {
                            out.extend(self.merge(groups, fallback).ok().map(|(g, _)| g));
                        }
                    });
                });
            crate::window::fill_with_footer(
                ui,
                "merge",
                self,
                |s, ui| s.report(ui, groups),
                |s, ui| {
                    if s.dirty {
                        s.rebuild_plot(groups);
                        s.dirty = false;
                    }
                    crate::plot::show(&mut s.plot, ui);
                },
            );
        });
        self.open = open;
        out
    }

    /// The controls; returns whether Merge was pressed.
    fn controls(&mut self, ui: &mut egui::Ui, groups: &Groups) -> bool {
        ui.heading("Merge");
        ui.label("Average scans on the standard's grid, with their spread.");
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Merge in:");
            for (s, name) in [
                (MergeSpace::Mu, "μ(E)"),
                (MergeSpace::Norm, "norm μ(E)"),
                (MergeSpace::Chi, "χ(k)"),
            ] {
                self.dirty |= ui.selectable_value(&mut self.space, s, name).clicked();
            }
        });
        ui.horizontal(|ui| {
            ui.label("Weight:");
            for w in [MergeWeight::Importance, MergeWeight::EdgeStep] {
                self.dirty |= ui
                    .selectable_value(&mut self.weight, w, weight_name(w))
                    .clicked();
            }
        });
        ui.separator();
        let why = match self.space {
            MergeSpace::Mu => "no μ(E)",
            MergeSpace::Norm => "normalize this group first",
            MergeSpace::Chi => "no χ(k): run AUTOBK first",
        };
        self.dirty |= group_checkboxes(ui, groups, &mut self.picked, usable(self.space), why);
        let order = self.settings(groups).order(groups);
        ui.separator();
        let shown = order
            .first()
            .map_or("— check groups —", |&i| groups[i].label.as_str());
        crate::group_tools::labelled_combo(ui, "Standard", shown, |ui| {
            group_rows(ui, groups, order.iter().copied(), |ui, i| {
                let this = Pick::of(groups, Some(i));
                self.dirty |= ui
                    .selectable_value(&mut self.standard, this, &groups[i].label)
                    .clicked();
            });
        });
        // Of the other scans' E0s, what the merge took is in its report.
        let about = order.iter().copied().take(told_at_picks(self.space));
        show_e0_notes(ui, "Standard", groups, about, AlignWith::Mu);
        ui.weak("The merge takes the standard's grid and settings.");
        ui.separator();
        let pressed = ui
            .add_enabled(order.len() >= 2, egui::Button::new("Merge"))
            .clicked();
        if let Some(Err(e)) = self.last(groups) {
            ui.colored_label(RED, e);
        }
        pressed
    }

    /// Merge the checked groups; returns the merge with what the reply says
    /// of it.
    fn merge(
        &mut self,
        groups: &Groups,
        fallback: &ReduceParams,
    ) -> Result<(GroupChange, String), String> {
        self.dirty = true;
        let settings = self.settings(groups);
        let of = groups.stamps(settings.order(groups));
        let (last, r) = match settings.merge(groups, fallback) {
            Ok((g, made)) => {
                let summary = made.summary(settings.space);
                (Ok(made), Ok((GroupChange::Add(g), summary)))
            }
            Err(e) => (Err(e.clone()), Err(e)),
        };
        self.last = Said::new(settings, Held::new(last, of));
        r
    }

    fn rebuild_plot(&mut self, groups: &Groups) {
        self.plot.clear();
        let (xl, yl) = match self.space {
            MergeSpace::Mu => ("Energy (eV)", "μ(E)"),
            MergeSpace::Norm => ("Energy (eV)", "normalized μ(E)"),
            MergeSpace::Chi => ("k (Å⁻¹)", "χ(k)"),
        };
        self.plot.set_graph_x_label(xl);
        self.plot.set_graph_y_label(yl, YAxis::Left);
        for (n, &i) in self.settings(groups).order(groups).iter().enumerate() {
            if let Some((x, y)) = curve(&groups[i], self.space) {
                let color = PALETTE[n % PALETTE.len()];
                self.plot
                    .add_curve_with_legend(x, y, color, groups[i].label.clone());
            }
        }
        let last = self.last.get(&self.settings(groups));
        if let Some(Ok(m)) = last.and_then(|last| last.get(groups))
            && m.stddev.len() == m.mean.len()
        {
            let band = |sign: f64| -> Vec<f64> {
                m.mean
                    .iter()
                    .zip(&m.stddev)
                    .map(|(y, s)| y + sign * s)
                    .collect()
            };
            self.plot
                .add_emphasized_curve(&m.x, &m.mean, BLUE, m.label.clone());
            self.plot.add_curve_with_legend(&m.x, &band(1.0), RED, "+σ");
            self.plot
                .add_curve_with_legend(&m.x, &band(-1.0), RED, "−σ");
        }
    }

    fn report(&mut self, ui: &mut egui::Ui, groups: &Groups) {
        ui.strong("Merge");
        let Some(Ok(m)) = self.last(groups) else {
            ui.weak("Merge adds the average as a new group.");
            return;
        };
        let weight = weight_name(self.weight);
        ui.label(format!(
            "{}: {} scans, weighted by {weight}",
            m.label,
            m.used.len()
        ));
        ui.monospace(m.used.join(", "));
        for line in m.notes(self.space) {
            ui.colored_label(ORANGE, line);
        }
    }

    /// MCP `merge`: the controls in their on-screen order, then Merge.
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        fallback: &ReduceParams,
        a: &crate::mcp::MergeArgs,
    ) -> Result<(String, Vec<GroupChange>), String> {
        let (space, weight, picked, standard) = self.check_mcp(groups, a)?;
        self.open = true;
        self.dirty = true;
        self.space = space;
        self.weight = weight;
        self.picked = picked;
        self.standard = standard;
        let left_out = left_out(groups, &self.picked, space);
        match self.merge(groups, fallback) {
            Ok((g, msg)) => Ok((msg + &left_out, vec![g])),
            Err(e) => Err(e + &left_out),
        }
    }

    /// Every argument of a `merge` call checked, the window left as it is:
    /// the space, the weight, the groups merged and the standard.
    fn check_mcp(
        &self,
        groups: &Groups,
        a: &crate::mcp::MergeArgs,
    ) -> Result<(MergeSpace, MergeWeight, Marks, Pick), String> {
        let space = match a.space.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None => self.space,
            Some("mu") => MergeSpace::Mu,
            Some("norm") => MergeSpace::Norm,
            Some("chi") => MergeSpace::Chi,
            Some(other) => return Err(format!("unknown space {other:?}; mu, norm or chi")),
        };
        let weight = match a.weight.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None => self.weight,
            Some("importance") => MergeWeight::Importance,
            Some("edge_step") => MergeWeight::EdgeStep,
            Some(other) => {
                return Err(format!("unknown weight {other:?}; importance or edge_step"));
            }
        };
        let what = what(space);
        let picked = match &a.groups {
            Some(labels) => Marks::of(groups, pick_each(groups, labels, usable(space), what)?),
            None => self.picked.clone(),
        };
        let standard = match &a.standard {
            Some(l) => {
                let i = pick(groups, l, usable(space), what)?;
                if !picked.has(groups, i) {
                    let label = &groups[i].label;
                    return Err(format!(
                        "the standard, group {i} {label:?}, is not among the groups merged"
                    ));
                }
                Pick::of(groups, Some(i))
            }
            None => self.standard,
        };
        let got = checked(groups, &picked, usable(space)).len();
        if got < 2 {
            let e = ProcessError::TooFewGroups { need: 2, got };
            return Err(format!("{e}{}", left_out(groups, &picked, space)));
        }
        Ok((space, weight, picked, standard))
    }
}

/// How many of the scans, the standard first, the window tells what is wrong
/// with the E0 of before they are merged.
fn told_at_picks(space: MergeSpace) -> usize {
    match space {
        MergeSpace::Chi => usize::MAX,
        MergeSpace::Mu | MergeSpace::Norm => 1,
    }
}

/// What a reply adds on the marked groups a merge in `space` cannot read.
fn left_out(groups: &Groups, picked: &Marks, space: MergeSpace) -> String {
    let usable = usable(space);
    let left_out = checked(groups, picked, |g| !usable(g));
    without(groups, &left_out, what(space))
}

impl Settings {
    /// The groups merged, the standard first.
    fn order(&self, groups: &Groups) -> Vec<usize> {
        let standard = self.standard.at(groups);
        let merged = self.merged.places(groups);
        standard
            .into_iter()
            .chain(merged.into_iter().filter(|&i| Some(i) != standard))
            .collect()
    }

    /// The merge, computed as the standard is computed: from χ(k) its
    /// transforms, else as μ(E) of the standard's data type, normalized
    /// already when it is, with the standard's E0, as Demeter's merge starts
    /// from a clone of the standard.
    fn merge(&self, groups: &Groups, fallback: &ReduceParams) -> Result<(XasGroup, Made), String> {
        let refs: Vec<&XasGroup> = self.order(groups).iter().map(|&i| &groups[i]).collect();
        let m = merge_groups(&refs, self.space, self.weight).map_err(|e| e.to_string())?;
        let mut g = m.group;
        g.label = crate::plot::unique_label(g.label, |l| groups.iter().any(|h| h.label == l));
        compute_like(&mut g, refs[0], How::Merge(self.space), fallback)
            .map_err(|e| format!("{}: {e}", g.label))?;
        let (x, mean) = curve(&g, self.space)
            .map_or((Vec::new(), Vec::new()), |(x, y)| (x.to_vec(), y.to_vec()));
        let names = |idx: &[usize]| idx.iter().map(|&i| refs[i].label.clone()).collect();
        let line = |(i, note): &(usize, String)| format!("{}: {note}", refs[*i].label);
        let of_scans = m.e0_notes.iter().filter(|(i, _)| !g.tells_e0_of(refs[*i]));
        let (at_picks, others): (Vec<_>, Vec<_>) =
            of_scans.partition(|(i, _)| *i < told_at_picks(self.space));
        let of_foils = (m.foil_notes.iter()).map(|note| format!("the foil of {}", line(note)));
        let e0_notes = others.into_iter().map(line).chain(of_foils).collect();
        let made = Made {
            x,
            mean,
            stddev: g.stddev.clone().unwrap_or_default(),
            used: names(&m.used),
            excluded: names(&m.excluded),
            points_left_out: m.points_left_out,
            scans_with_gaps: names(&m.scans_with_gaps),
            foils_left_out: names(&m.foils_left_out),
            no_foil: m.no_foil.map(|e| e.to_string()),
            e0_notes,
            e0_notes_at_picks: at_picks.into_iter().map(line).collect(),
            label: g.label.clone(),
        };
        Ok((g, made))
    }
}

impl Made {
    fn summary(&self, space: MergeSpace) -> String {
        let mut msg = format!(
            "made {:?} from {} scans ({}) in {} on the grid of {:?}",
            self.label,
            self.used.len(),
            self.used.join(", "),
            space_name(space),
            self.used.first().map_or("", String::as_str),
        );
        for line in (self.notes(space)).chain(self.e0_notes_at_picks.iter().cloned()) {
            msg.push_str("; ");
            msg.push_str(&line);
        }
        msg
    }

    /// What of the scans picked is not in the merge, and what is wrong with the
    /// E0s it took them at, a line each.
    fn notes(&self, space: MergeSpace) -> impl Iterator<Item = String> {
        let at = |x: f64| match space {
            MergeSpace::Chi => format!("{x:.2} Å⁻¹"),
            MergeSpace::Mu | MergeSpace::Norm => format!("{x:.1} eV"),
        };
        let points = match self.points_left_out[..] {
            [] => String::new(),
            [x] => format!("1 point left out, at {}, with no number in", at(x)),
            [from, .., to] => format!(
                "{} points left out, between {} and {}, with no number in",
                self.points_left_out.len(),
                at(from),
                at(to)
            ),
        };
        [
            ("left out as too short".to_owned(), &self.excluded),
            (points, &self.scans_with_gaps),
            ("without the foil of".to_owned(), &self.foils_left_out),
        ]
        .into_iter()
        .filter(|(_, names)| !names.is_empty())
        .map(|(what, names)| format!("{what}: {}", names.join(", ")))
        .chain(
            self.no_foil
                .iter()
                .map(|why| format!("no reference foil: {why}")),
        )
        .chain(self.e0_notes.iter().cloned())
    }
}
