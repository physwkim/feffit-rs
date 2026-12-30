//! The main window: the steps of the analysis down the left in the order they
//! are done, the values of the chosen step at the right, its graph between
//! them, and what the fit found in a drawer under all of it.

use feffit::xasdata::athena::Stages;

use super::{INFO_LABEL_W, STACK, STACK_RAIL, XafsViewApp, form};
use crate::atoms_ui::{AtomsAction, FeffAction};
use crate::e0_ui::Method;
use crate::feffit_ui::FeffitAction;
use crate::plot::GREEN;
use crate::reduce_ui::{GraphType, range_note};
use crate::widgets::{self, ROW_BTN, when_some};

const STEPS_W: f32 = 150.0;
/// Room for a variable of the fit in one row beside the scroll bar.
const SIDE_W: f32 = 404.0;
const SIDE_MIN_W: f32 = 300.0;
const SIDE_CLOSED_W: f32 = 34.0;
const DRAWER_H: f32 = 200.0;
const DRAWER_MIN_H: f32 = 100.0;
/// What the drawer leaves of the window to the graph.
const GRAPH_MIN_H: f32 = 200.0;

/// How often to look for the end of a FEFF run while nothing else is drawn.
const RUN_POLL: std::time::Duration = std::time::Duration::from_millis(500);

/// A step of the analysis.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Step {
    Folders,
    Data,
    Normalize,
    Background,
    Transform,
    Atoms,
    Feff,
    Paths,
    Fit,
}

/// What the graph in the middle of the main window draws.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Curves {
    /// The data and what Autobk made of it.
    Reduction,
    /// The data and the fit's model.
    Fit,
}

impl Curves {
    /// The step to go to for these curves.
    pub(super) const fn step(self) -> Step {
        match self {
            Self::Reduction => Step::Background,
            Self::Fit => Step::Fit,
        }
    }
}

impl Step {
    pub(super) const ALL: [Self; 9] = [
        Self::Folders,
        Self::Data,
        Self::Normalize,
        Self::Background,
        Self::Transform,
        Self::Atoms,
        Self::Feff,
        Self::Paths,
        Self::Fit,
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Folders => "Folders",
            Self::Data => "Data",
            Self::Normalize => "Normalize",
            Self::Background => "Background",
            Self::Transform => "FT",
            Self::Atoms => "Atoms",
            Self::Feff => "Feff",
            Self::Paths => "Paths",
            Self::Fit => "Fit",
        }
    }

    /// Its entry in the list.
    pub(super) fn entry(self) -> String {
        format!("{} {}", self as usize + 1, self.label())
    }

    /// The program of the original suite whose steps begin with this one.
    const fn begins(self) -> Option<&'static str> {
        match self {
            Self::Data => Some("AUTOBK"),
            Self::Atoms => Some("FEFF"),
            Self::Paths => Some("FEFFIT"),
            _ => None,
        }
    }

    pub(super) const fn curves(self) -> Option<Curves> {
        match self {
            Self::Folders | Self::Data | Self::Normalize | Self::Background | Self::Transform => {
                Some(Curves::Reduction)
            }
            Self::Atoms | Self::Feff => None,
            Self::Paths | Self::Fit => Some(Curves::Fit),
        }
    }

    /// The step meant by `name`: its label, or the tab it was on before the
    /// steps, which MCP drivers may still send.
    pub(super) fn named(name: &str) -> Option<Self> {
        let is = |label: &str| name.eq_ignore_ascii_case(label);
        (Self::ALL.into_iter())
            .find(|step| is(step.label()))
            .or_else(|| is("Autobk").then(|| Curves::Reduction.step()))
            .or_else(|| is("Feffit").then(|| Curves::Fit.step()))
    }
}

/// What the drawer under the graph shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Drawer {
    Result,
    Report,
}

impl Drawer {
    pub(super) const ALL: [Self; 2] = [Self::Result, Self::Report];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Result => "Result",
            Self::Report => "Report",
        }
    }

    /// The one meant by `name`; the report was a tab of its own before.
    pub(super) fn named(name: &str) -> Option<Self> {
        let is = |label: &str| name.eq_ignore_ascii_case(label);
        (Self::ALL.into_iter())
            .find(|drawer| is(drawer.label()))
            .or_else(|| (is("Fit report") || is("Feffit_txt")).then_some(Self::Report))
    }
}

/// How far a step is, at the right of its entry.
enum Mark {
    Nothing,
    Done,
    Count(String),
    Warn(String),
}

impl Mark {
    fn of(done: bool, notes: impl IntoIterator<Item = Option<String>>) -> Self {
        let notes: Vec<String> = notes.into_iter().flatten().collect();
        match (notes.is_empty(), done) {
            (false, _) => Self::Warn(notes.join("\n")),
            (true, true) => Self::Done,
            (true, false) => Self::Nothing,
        }
    }
}

/// A button of the reduction steps, whose work is done once the frame's edits
/// are noted.
#[derive(Clone, Copy, PartialEq)]
enum Clicked {
    LoadScans,
    Start,
    EditMu,
    MultipleAutobk,
    SetE0(Method),
}

impl XafsViewApp {
    /// Go to a step that shows `curves`, unless this one does.
    pub(super) fn show_curves(&mut self, curves: Curves) {
        if self.step.curves() != Some(curves) {
            self.step = curves.step();
        }
    }

    /// Everything of the main window between the menu bar and the status line.
    pub(super) fn steps_window(&mut self, ui: &mut egui::Ui) {
        // An edit belongs to the group the fields showed when the frame began.
        let fields_of = self.session.current_stamp();
        let before = self.reduction.reduce_params();
        // A FEFF run ends on whatever step the user is on by then.
        self.feff_tab.poll();
        if self.feff_tab.running() {
            ui.ctx().request_repaint_after(RUN_POLL);
        }
        self.group_strip(ui);
        self.status_strip(ui);
        let warnings = (self.feffit).warnings(&self.session.groups, self.session.current);
        self.step_list(ui, &warnings);
        self.drawer(ui, &warnings);
        if self.step != Step::Folders {
            self.end_folder_draft();
        }
        let clicked = self.side(ui);
        self.redraw_graph();
        let shown = self.step.curves().map_or(self.step.label(), |_| "graph");
        egui::CentralPanel::default().show(ui, |ui| {
            ui.push_id(shown, |ui| match self.step {
                Step::Atoms => self.atoms_tab.preview(ui),
                Step::Feff => self.feff_tab.editor(ui, &mut self.feff_inp),
                _ => self.graph(ui),
            });
        });
        self.feffit.pop_ups(ui.ctx());

        if let Some(of) = fields_of {
            self.reduction.edited(ui.ctx(), of, before);
        }
        // "Autobk Start" is a run, which writes the χ files where the saving mode
        // has it so; a finished change of its parameters is a live preview,
        // without a file.
        if clicked == Some(Clicked::Start) {
            self.run_reduction();
        }
        self.end_finished_edit(ui.ctx());
        match clicked {
            Some(Clicked::LoadScans) => self.open_new_file(ui.ctx()),
            Some(Clicked::EditMu) => self.open_edit_xmu(),
            Some(Clicked::MultipleAutobk) => {
                self.run_multi_autobk();
            }
            Some(Clicked::SetE0(method)) => self.set_current_e0(method),
            Some(Clicked::Start) | None => {}
        }
    }

    /// The group every step works on, and the runs' scope.
    fn group_strip(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("group_strip").show(ui, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                self.current_group_selector(ui);
                ui.separator();
                if ui
                    .button("Plot Data…")
                    .on_hover_text("Open the Plot Data file-overlay window")
                    .clicked()
                {
                    self.plot_data.open();
                }
            });
            ui.add_space(2.0);
        });
    }

    fn mark(&self, step: Step, fit_warnings: &[Option<String>]) -> Mark {
        let g = self.session.current_group();
        let note = |of: fn(&feffit::xasdata::XasGroup) -> Option<String>| g.and_then(of);
        match step {
            Step::Folders => {
                let mut folders = self.session.folders.clone();
                let set = (super::Folder::WORKING.iter()).all(|f| f.of(&mut folders).is_some());
                Mark::of(set, [])
            }
            Step::Data => match self.session.groups.len() {
                0 => Mark::Nothing,
                n => Mark::Count(n.to_string()),
            },
            Step::Normalize => Mark::of(g.is_some_and(|g| g.norm.is_some()), [note(range_note)]),
            Step::Background => Mark::of(
                g.is_some_and(|g| g.bkg.is_some()),
                [
                    note(|g| g.standard_note()),
                    note(|g| g.background_note()),
                    note(|g| g.background_window_note()),
                ],
            ),
            Step::Transform => Mark::of(
                g.is_some_and(|g| g.chir_mag.is_some()),
                [
                    note(|g| g.ft_window_note()),
                    note(|g| g.back_ft_window_note()),
                ],
            ),
            Step::Atoms => Mark::of(self.atoms_tab.is_built(), []),
            Step::Feff => Mark::of(self.feff_tab.last_run().is_some(), []),
            Step::Paths => match self.feffit.path_counts() {
                (_, 0) => Mark::Nothing,
                (used, all) => Mark::Count(format!("{used}/{all}")),
            },
            Step::Fit => Mark::of(self.feffit.result().is_some(), fit_warnings.to_vec()),
        }
    }

    fn step_list(&mut self, ui: &mut egui::Ui, fit_warnings: &[Option<String>]) {
        egui::Panel::left("steps")
            .resizable(false)
            .exact_size(STEPS_W)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.add_space(4.0);
                        for step in Step::ALL {
                            if let Some(program) = step.begins() {
                                ui.add_space(8.0);
                                ui.label(egui::RichText::new(program).small().weak());
                            }
                            let mark = self.mark(step, fit_warnings);
                            if step_entry(ui, step, step == self.step, mark).clicked() {
                                self.step = step;
                            }
                        }
                    });
            });
    }

    /// The values of the step, over the buttons that act on them.
    fn side(&mut self, ui: &mut egui::Ui) -> Option<Clicked> {
        if !self.side_open {
            egui::Panel::right("side_closed")
                .resizable(false)
                .exact_size(SIDE_CLOSED_W)
                .show(ui, |ui| {
                    if side_button(ui, "⏴", "Show the values").clicked() {
                        self.side_open = true;
                    }
                });
            return None;
        }
        let mut clicked = None;
        let mut fit_action = None;
        let step = self.step;
        egui::Panel::right("side")
            .resizable(true)
            .default_size(SIDE_W)
            .min_size(SIDE_MIN_W)
            .show(ui, |ui| {
                match step {
                    Step::Data | Step::Normalize | Step::Background | Step::Transform => {
                        egui::Panel::bottom("autobk_actions").show(ui, |ui| {
                            ui.add_space(4.0);
                            clicked = self.reduction_buttons(ui);
                            ui.add_space(2.0);
                        });
                    }
                    Step::Paths | Step::Fit => {
                        egui::Panel::bottom("feffit_actions").show(ui, |ui| {
                            ui.add_space(4.0);
                            fit_action = self.feffit.action_row(ui);
                            ui.add_space(2.0);
                        });
                    }
                    Step::Folders | Step::Atoms | Step::Feff => {}
                }
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.heading(step.label());
                        let end = egui::Layout::right_to_left(egui::Align::Center);
                        ui.with_layout(end, |ui| {
                            if side_button(ui, "⏵", "Hide the values").clicked() {
                                self.side_open = false;
                            }
                        });
                    });
                    ui.separator();
                    // Its own ids for each step: a field left on one must not
                    // hand the keyboard to the field in its place on the next.
                    ui.push_id(step.label(), |ui| {
                        crate::window::panel_scroll(ui).show(ui, |ui| match step {
                            Step::Folders => self.folders_form(ui),
                            Step::Data => self.data_form(ui),
                            Step::Normalize => {
                                let (groups, current) =
                                    (&self.session.groups, self.session.current);
                                let method = self.reduction.normalize_form(ui, groups, current);
                                clicked = clicked.or(method.map(Clicked::SetE0));
                            }
                            Step::Background => self.background_form(ui),
                            Step::Transform => self.transform_form(ui),
                            Step::Atoms => {
                                // Hand off to the Feff step so the new input can
                                // be run.
                                if let Some(AtomsAction::BuiltFeffInp) =
                                    self.atoms_tab.form(ui, &mut self.feff_inp)
                                {
                                    self.step = Step::Feff;
                                }
                            }
                            Step::Feff => {
                                let dir = self.session.folders.atoms_dir.as_deref();
                                match self.feff_tab.form(ui, &mut self.feff_inp, dir) {
                                    Some(FeffAction::ViewStructure) => self.plot_sites.open = true,
                                    Some(FeffAction::Report(outcome)) => {
                                        self.report_outcome(&outcome);
                                    }
                                    None => {}
                                }
                            }
                            Step::Paths => {
                                fit_action = self.feffit.paths_form(ui).or(fit_action.take());
                            }
                            Step::Fit => {
                                self.feffit.fit_form(ui);
                                ui.add_space(6.0);
                                if ui
                                    .button("Batch…")
                                    .on_hover_text(
                                        "Run this fit setup against several checked groups, \
                                         in a detached window",
                                    )
                                    .clicked()
                                {
                                    self.feffit_batch_open = true;
                                }
                            }
                        });
                    });
                });
            });
        match fit_action {
            Some(FeffitAction::AddPath) => self.add_feff_path(),
            Some(FeffitAction::Run) => self.run_feffit(),
            Some(FeffitAction::SendToPlotData) => match self.send_feffit_to_plot_data() {
                Ok(msg) => self.status.info(msg),
                Err(e) => self.status.error(e),
            },
            Some(FeffitAction::SaveResult) => self.save_feffit_result(),
            Some(FeffitAction::LoadResult) => self.load_feffit_result(),
            Some(FeffitAction::LoadInp) => self.load_feffit_inp(),
            None => {}
        }
        clicked
    }

    fn reduction_buttons(&self, ui: &mut egui::Ui) -> Option<Clicked> {
        let mut clicked = None;
        let has_group = self.session.current.is_some();
        let has_mu = (self.session.current_group()).is_some_and(|g| !g.mu.is_empty());
        let many = self.session.groups.len() > 1;
        // Wrapped: at a narrow panel width the buttons flow onto a second row
        // instead of clipping.
        ui.horizontal_wrapped(|ui| {
            if widgets::action(ui, "Open New file", ROW_BTN)
                .on_hover_text(
                    "Open the raw-scan loader: stage files, set columns, \
                     then Autobk Start builds μ(E) for each and reduces.",
                )
                .clicked()
            {
                clicked = Some(Clicked::LoadScans);
            }
            if widgets::primary(ui, "Autobk Start", ROW_BTN, has_group).clicked() {
                clicked = Some(Clicked::Start);
            }
            if widgets::action_enabled(ui, "Edit μ(E)", ROW_BTN, has_mu).clicked() {
                clicked = Some(Clicked::EditMu);
            }
            if widgets::action_enabled(ui, "Multiple AUTOBK", ROW_BTN, many)
                .on_hover_text(if self.saving.runs_write() {
                    "Reduce every loaded group and save each χ(k)/χ(R) file"
                } else {
                    "Reduce every loaded group"
                })
                .clicked()
            {
                clicked = Some(Clicked::MultipleAutobk);
            }
        });
        clicked
    }

    fn data_form(&mut self, ui: &mut egui::Ui) {
        let data_file = (self.session.current_group())
            .and_then(|g| g.filename.as_ref())
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned());
        let mut renamed = None;
        ui.horizontal(|ui| {
            let name = form::label(ui, INFO_LABEL_W, "Title");
            match self.session.current_group() {
                Some(g) => {
                    let mut label = g.label.clone();
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut label)
                                .desired_width(ui.available_width()),
                        )
                        .labelled_by(name.id)
                        .changed()
                    {
                        renamed = Some(label);
                    }
                }
                None => {
                    ui.weak("— no data —");
                }
            }
        });
        if let Some(label) = renamed
            && let Some(i) = self.session.current
        {
            self.session.rename(i, label);
        }
        ui.horizontal(|ui| {
            form::label(ui, INFO_LABEL_W, "Data File");
            match &data_file {
                Some(name) => {
                    ui.monospace(name.as_str());
                }
                None => {
                    ui.weak("—");
                }
            }
        });
        ui.horizontal(|ui| {
            let name = form::label(ui, INFO_LABEL_W, "Output file");
            let own = self.own_chi_stem();
            let writes = if self.saving.runs_write() {
                "AUTOBK Start"
            } else {
                "File > Write text files"
            };
            self.reduction
                .output_file_ui(ui, own)
                .labelled_by(name.id)
                .on_hover_text(format!(
                    "{writes} writes <stem>k.chi (χ(k)) and \
                     <stem>r.chi (χ(R)) into the Autobk folder",
                ));
        });
        self.unwritten_note(ui);
    }

    fn background_form(&mut self, ui: &mut egui::Ui) {
        let g = self.session.current_group();
        let chi_only = g.is_some_and(|g| Stages::of(g) == Stages::Transform);
        let notes = g.map_or([const { None }; 3], |g| {
            [
                g.standard_note(),
                g.background_note(),
                g.background_window_note(),
            ]
        });
        warn(ui, notes);
        let (groups, current) = (&self.session.groups, self.session.current);
        self.reduction.background_form(ui, groups, current);
        ui.add_space(6.0);
        let theory = self.reduction.theory.as_ref().map(|t| t.name.clone());
        let (mut pick, mut clear) = (false, false);
        ui.horizontal(|ui| {
            if chi_only {
                ui.disable();
            }
            ui.label("Theory");
            pick = ui
                .button("Load…")
                .on_hover_text(
                    "FEFF chi.dat χ(k) standard that constrains \
                     the AUTOBK background (k_std/chi_std)",
                )
                .clicked();
            match &theory {
                Some(name) => {
                    ui.monospace(name.as_str());
                    clear = widgets::delete_box(ui).clicked();
                }
                None => {
                    ui.weak("(none)");
                }
            }
        });
        if pick {
            self.open_theory_file();
        }
        if clear {
            self.reduction.theory = None;
        }
    }

    fn transform_form(&mut self, ui: &mut egui::Ui) {
        let g = self.session.current_group();
        let notes = g.map_or([const { None }; 2], |g| {
            [g.ft_window_note(), g.back_ft_window_note()]
        });
        warn(ui, notes);
        self.reduction.transform_form(ui);
        // Openers for the windows that read what the steps so far made. The same
        // entries stay in the Tools menu.
        ui.add_space(8.0);
        form::group(ui, |ui| {
            ui.strong("Analysis");
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button("Wavelet |W(k,R)|…")
                    .on_hover_text("Morlet wavelet transform of the current group's χ(k)")
                    .clicked()
                {
                    self.wavelet.open = true;
                }
                if ui
                    .button("In-situ map…")
                    .on_hover_text(
                        "Scan-series heatmap (XANES μ(E) or RDF |χ(R)|) over the loaded groups",
                    )
                    .clicked()
                {
                    self.insitu.open = true;
                }
                if ui
                    .button("Measured time…")
                    .on_hover_text(
                        "Extract each scan's measured time from a raw-file series \
                         (time-resolved XAS)",
                    )
                    .clicked()
                {
                    self.time_resolved.open = true;
                }
            });
        });
    }

    /// The graph with what it draws chosen above it. The band of the range in
    /// use follows the pointer while an edge is dragged, and gives the new range
    /// once, when it is let go.
    fn graph(&mut self, ui: &mut egui::Ui) {
        let fit = self.step.curves() == Some(Curves::Fit);
        // A row wider than the panel would widen the graph under it too.
        egui::ScrollArea::horizontal().show(ui, |ui| {
            if fit {
                let many = self.session.groups.len() > 1;
                (self.feffit).graph_row(ui, many.then_some(&mut self.feffit_show_all_fits));
            } else {
                self.reduction_graph_row(ui);
            }
        });
        let band = if fit {
            (self.feffit.show_range).then(|| self.feffit.range_window())
        } else {
            self.reduction.range_window()
        };
        // For what was chosen just now.
        self.redraw_graph();
        when_some(
            ui,
            (!fit).then(|| crate::plot::gaps_line(&self.gaps)).flatten(),
            |ui, gaps| ui.colored_label(ui.visuals().warn_fg_color, gaps),
        );
        if let Some((min, max)) = band {
            crate::plot::set_window(&mut self.plot, crate::plot::AxisWindow { min, max });
        }
        self.plot.set_empty_hint(if fit {
            "No fit yet — add Feff paths and press Run."
        } else {
            "No data yet — load scans on the Data step, then Autobk Start."
        });
        crate::plot::show(&mut self.plot, ui);
        if let Some(w) = crate::plot::take_window_drag(&mut self.plot) {
            if fit {
                self.feffit.set_range_window(w.min, w.max);
            } else {
                self.reduction.set_range_window(w.min, w.max);
            }
        }
    }

    fn reduction_graph_row(&mut self, ui: &mut egui::Ui) {
        // Two rows, not one that wraps: `when_some` cannot go to the next line,
        // and in the little left of this one its text would stand on end.
        ui.horizontal(|ui| {
            let name = ui.label("Graph type");
            egui::ComboBox::from_id_salt("autobk_graph")
                .selected_text(self.reduction.graph.label())
                .show_ui(ui, |ui| {
                    for g in GraphType::ALL {
                        ui.selectable_value(&mut self.reduction.graph, g, g.label());
                    }
                })
                .response
                .labelled_by(name.id);
            // The band is drawn on these two graphs only.
            let band_graph = matches!(self.reduction.graph, GraphType::KChi | GraphType::ChiR);
            ui.add_enabled(
                band_graph,
                egui::Checkbox::new(&mut self.reduction.show_range, "Show k/R range"),
            )
            .on_hover_text(
                "Drag the kmin/kmax (kʷ·χ(k) graph) or rmin/rmax \
                 (|χ(R)| graph) FT-window band to set the range",
            )
            .on_disabled_hover_text(
                "The FT-window band is drawn on the *K.CHI and *R.CHI graphs only",
            );
        });
        let bkg = self.reduction.graph == GraphType::MuBkg;
        let many = self.session.groups.len() > 1;
        when_some(ui, (bkg || many).then_some(()), |ui, ()| {
            ui.horizontal(|ui| {
                when_some(ui, bkg.then_some(()), |ui, ()| {
                    ui.checkbox(&mut self.show_bkg, "Show background")
                        .on_hover_text(
                            "Hide the Autobk-computed background μ₀(E) to \
                         see only the raw μ(E) data files",
                        );
                });
                let many = many.then_some(());
                when_some(ui, many, |ui, ()| {
                    ui.checkbox(&mut self.show_all_groups, "Show all groups")
                        .on_hover_text(
                            "Overlay every loaded group's curve for this \
                         graph type, not just the selected one",
                        );
                });
                let overlays = many.filter(|()| self.show_all_groups);
                when_some(ui, overlays, |ui, ()| {
                    ui.add(
                        widgets::signal_slider(
                            &mut self.stack,
                            STACK.range,
                            STACK_RAIL * self.stack_unit,
                        )
                        .text("Stacking"),
                    )
                    .on_hover_text(
                        "Vertically offset each comparison overlay so \
                     stacked curves don't overlap (the focused group \
                     stays at the baseline)",
                    );
                });
            })
        });
    }

    /// The drawer's tabs are always there, and with it closed the warnings on
    /// the fit in the graph too.
    fn drawer(&mut self, ui: &mut egui::Ui, warnings: &[Option<String>]) {
        let Some(open) = self.drawer else {
            egui::Panel::bottom("drawer_closed")
                .resizable(false)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        self.drawer_tabs(ui);
                        if self.step.curves() == Some(Curves::Fit)
                            && let Some(first) = warnings.iter().flatten().next()
                        {
                            let text = egui::RichText::new(first).color(ui.visuals().warn_fg_color);
                            ui.add(egui::Label::new(text).truncate());
                        }
                    });
                });
            return;
        };
        let most = (ui.available_height() - GRAPH_MIN_H).max(DRAWER_MIN_H);
        egui::Panel::bottom("drawer")
            .resizable(true)
            .default_size(DRAWER_H)
            .size_range(DRAWER_MIN_H..=most)
            .show(ui, |ui| {
                ui.horizontal(|ui| self.drawer_tabs(ui));
                ui.separator();
                ui.push_id(open.label(), |ui| {
                    egui::ScrollArea::both()
                        .auto_shrink(false)
                        .show(ui, |ui| match open {
                            Drawer::Result => {
                                self.feffit.results(ui, &self.session.groups, warnings);
                            }
                            Drawer::Report => self.feffit.report(ui),
                        });
                });
            });
    }

    fn drawer_tabs(&mut self, ui: &mut egui::Ui) {
        for drawer in Drawer::ALL {
            let open = self.drawer == Some(drawer);
            if ui.selectable_label(open, drawer.label()).clicked() {
                self.drawer = (!open).then_some(drawer);
            }
        }
    }
}

/// A line for each note there is.
pub(super) fn warn(ui: &mut egui::Ui, notes: impl IntoIterator<Item = Option<String>>) {
    for note in notes {
        when_some(ui, note, |ui, note| {
            ui.colored_label(ui.visuals().warn_fg_color, note)
        });
    }
}

fn side_button(ui: &mut egui::Ui, sign: &str, does: &str) -> egui::Response {
    let button = ui.button(sign).on_hover_text(does);
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), does));
    button
}

/// The step's entry across the list, its mark at the right end.
fn step_entry(ui: &mut egui::Ui, step: Step, chosen: bool, mark: Mark) -> egui::Response {
    let name = step.entry();
    let (sign, color, notes) = match mark {
        Mark::Nothing => (None, egui::Color32::TRANSPARENT, None),
        Mark::Done => (Some("✓".to_owned()), GREEN, None),
        Mark::Count(n) => (Some(n), ui.visuals().weak_text_color(), None),
        Mark::Warn(notes) => {
            let color = ui.visuals().warn_fg_color;
            (Some("⚠".to_owned()), color, Some(notes))
        }
    };
    let text = egui::RichText::new(sign.as_deref().unwrap_or_default()).color(color);
    let across = egui::Layout::top_down_justified(egui::Align::LEFT);
    let entry = ui.with_layout(across, |ui| {
        ui.add(egui::Button::selectable(chosen, name.as_str()).right_text(text))
    });
    let entry = entry.inner;
    entry.widget_info(|| {
        let (kind, enabled) = (egui::Role::Button, ui.is_enabled());
        let mut info = egui::WidgetInfo::selected(kind, enabled, chosen, name.as_str());
        info.current_text_value = notes.clone().or_else(|| sign.clone());
        info
    });
    match notes {
        Some(notes) => entry.on_hover_text(notes),
        None => entry,
    }
}
