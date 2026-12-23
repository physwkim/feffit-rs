//! The whole session in a project file: what goes into one, and how one takes
//! the place of the session there is.

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::project::{Group, ProjectError, Stored};
use feffit::record;
use feffit::xasdata::Folders;
use rsplot::render::backend_wgpu::WgpuResources;

use super::XafsViewApp;
use crate::analysis_ui::{LcfWindow, PcaWindow};
use crate::atoms_ui::{AtomsTab, FeffTab};
use crate::feffit_batch::FeffitBatch;
use crate::feffit_ui::{FeffitUi, TabRunFits};
use crate::insitu_ui::InsituWindow;
use crate::mback_ui::MbackWindow;
use crate::mcp;
use crate::peak_fit_ui::PeakFitWindow;
use crate::project::{Part, all_taken, put_value, take_if_there};
use crate::reduce_ui::ReductionUi;
use crate::session::Session;
use crate::watcher_ui::WatcherWindow;
use crate::wavelet::WaveletWindow;

const FEFFIT_TAB: &str = "feffit";
const FEFF_INPUT: &str = "feff_input";

/// The Feffit tab, which a file has whole or not at all.
struct FeffitTab {
    fit: <FeffitUi as Part>::Saved,
    of_groups: <TabRunFits as Part>::Saved,
    show_all: bool,
}

record! {
    struct FeffitTab: "NXcollection" { fit, of_groups as "fits_of_groups", show_all as "show_all_fits" }
}

/// A session for a project file.
pub(super) struct Saved {
    pub(super) root: Group,
    /// What could not be stored, by its name in the file, and why.
    pub(super) left_out: Vec<(&'static str, ProjectError)>,
}

impl Saved {
    fn put<T: Stored>(&mut self, name: &'static str, value: &T) {
        if let Err(e) = put_value(&mut self.root, name, value) {
            self.left_out.push((name, e));
        }
    }

    fn part<P: Part>(&mut self, part: &P) {
        self.put(P::PLACE, &part.saved());
    }
}

/// All a project file holds. What of the program it is without is `None`.
pub(super) struct Project {
    session: Session,
    reduction: Option<<ReductionUi as Part>::Saved>,
    feffit: Option<FeffitTab>,
    feffit_batch: Option<<FeffitBatch as Part>::Saved>,
    wavelet: Option<<WaveletWindow as Part>::Saved>,
    mback: Option<<MbackWindow as Part>::Saved>,
    lcf: Option<<LcfWindow as Part>::Saved>,
    pca: Option<<PcaWindow as Part>::Saved>,
    peak_fit: Option<<PeakFitWindow as Part>::Saved>,
    insitu: Option<<InsituWindow as Part>::Saved>,
    watcher: Option<<WatcherWindow as Part>::Saved>,
    atoms_tab: Option<<AtomsTab as Part>::Saved>,
    feff_tab: Option<<FeffTab as Part>::Saved>,
    feff_inp: Option<String>,
}

impl Project {
    pub(super) fn take(mut root: Group) -> Result<Project, ProjectError> {
        fn part<P: Part>(root: &mut Group) -> Result<Option<P::Saved>, ProjectError> {
            take_if_there(root, P::PLACE)
        }
        let root = &mut root;
        let project = Project {
            session: Session::take(root, Folders::default())?,
            reduction: part::<ReductionUi>(root)?,
            feffit: take_if_there(root, FEFFIT_TAB)?,
            feffit_batch: part::<FeffitBatch>(root)?,
            wavelet: part::<WaveletWindow>(root)?,
            mback: part::<MbackWindow>(root)?,
            lcf: part::<LcfWindow>(root)?,
            pca: part::<PcaWindow>(root)?,
            peak_fit: part::<PeakFitWindow>(root)?,
            insitu: part::<InsituWindow>(root)?,
            watcher: part::<WatcherWindow>(root)?,
            atoms_tab: part::<AtomsTab>(root)?,
            feff_tab: part::<FeffTab>(root)?,
            feff_inp: take_if_there(root, FEFF_INPUT)?,
        };
        all_taken(root)?;
        Ok(project)
    }
}

fn restore<P: Part>(part: &mut P, saved: Option<P::Saved>) {
    if let Some(saved) = saved {
        part.restore(saved);
    }
}

impl XafsViewApp {
    /// The session for a project file. A group that cannot be stored is an
    /// error; any other part that cannot is left out.
    pub(super) fn put_project(&self) -> Result<Saved, ProjectError> {
        let Self {
            session,
            reduction,
            feffit,
            feffit_tab_run,
            feffit_show_all_fits,
            feffit_batch,
            wavelet,
            mback,
            lcf,
            pca,
            peak_fit,
            insitu,
            watcher,
            atoms_tab,
            feff_tab,
            feff_inp,

            // What they made is in the groups; the rest is a preview.
            edit_xmu: _,
            merge: _,
            align: _,
            difference: _,
            selfabs: _,
            rebin: _,
            data_type: _,
            set_e0: _,
            group_values: _,
            xanes: _,

            // Of files, which are read again.
            import: _,
            open_data: _,
            plot_data: _,
            time_resolved: _,

            // Of nothing but the numbers typed into them.
            periodic: _,
            ion_chamber: _,
            powder: _,
            ke_convert: _,

            // How the screen looks.
            tab: _,
            plot: _,
            show_all_groups: _,
            show_bkg: _,
            stack: _,
            plot_sites: _,
            glitches: _,
            data_window_open: _,
            data_window_reveal: _,
            data_check_anchor: _,
            feffit_batch_open: _,
            about_open: _,

            // Worked out from the rest again.
            own_chi_stems: _,
            stack_unit: _,
            gaps: _,
            last_tab: _,
            drawn: _,

            // Of the program, whatever it has open.
            sub_base_draft: _,
            ui_scale: _,
            ui_scale_edited: _,
            dark_mode: _,
            mcp: _,
            mcp_port: _,
            mcp_shot_replies: _,
            mcp_shot_tx: _,
            mcp_shot_rx: _,

            // What was said and what is under way end with the session.
            status: _,
            jobs: _,
            mcp_job_reply: _,
            mcp_feff_reply: _,
            insitu_rebuild_after_reduce: _,
        } = self;
        let mut saved = Saved {
            root: Group::default(),
            left_out: Vec::new(),
        };
        session.put(&mut saved.root)?;
        saved.part(reduction);
        let tab = FeffitTab {
            fit: feffit.saved(),
            of_groups: feffit_tab_run.saved(),
            show_all: *feffit_show_all_fits,
        };
        saved.put(FEFFIT_TAB, &tab);
        saved.part(feffit_batch);
        saved.part(wavelet);
        saved.part(mback);
        saved.part(lcf);
        saved.part(pca);
        saved.part(peak_fit);
        saved.part(insitu);
        saved.part(watcher);
        saved.part(atoms_tab);
        saved.part(feff_tab);
        saved.put(FEFF_INPUT, feff_inp);
        Ok(saved)
    }

    /// Put `project` in the place of the session: the app is as one just
    /// started that opened it, but for its folders, its settings, its MCP server
    /// and the windows and tab in front. Whatever was under way has nowhere to
    /// go then.
    pub(super) fn open_project(
        &mut self,
        project: Project,
        render_state: &RenderState,
        ctx: &egui::Context,
    ) {
        // The new plots have the numbers of the old ones, which the curves on the
        // graphics card are kept by.
        (render_state.renderer.write().callback_resources).remove::<WgpuResources>();
        let mut old = Self::started(render_state);
        std::mem::swap(self, &mut old);
        for name in mcp::WINDOW_NAMES {
            if let (Ok((open, _)), Ok((was, _))) =
                (self.mcp_window_slot(name), old.mcp_window_slot(name))
            {
                *open = *was;
            }
        }
        self.data_window_reveal = self.data_window_open;
        self.tab = old.tab;
        self.sub_base_draft = old.sub_base_draft;
        self.ui_scale = old.ui_scale;
        self.ui_scale_edited = old.ui_scale_edited;
        self.dark_mode = old.dark_mode;
        self.mcp = old.mcp;
        self.mcp_port = old.mcp_port;
        self.mcp_shot_replies = old.mcp_shot_replies;
        self.mcp_shot_tx = old.mcp_shot_tx;
        self.mcp_shot_rx = old.mcp_shot_rx;

        let Project {
            session,
            reduction,
            feffit,
            feffit_batch,
            wavelet,
            mback,
            lcf,
            pca,
            peak_fit,
            insitu,
            watcher,
            atoms_tab,
            feff_tab,
            feff_inp,
        } = project;
        self.session = session;
        self.session.folders = old.session.folders;
        restore(&mut self.reduction, reduction);
        if let Some(FeffitTab {
            fit,
            of_groups,
            show_all,
        }) = feffit
        {
            self.feffit.restore(fit);
            self.feffit_tab_run.restore(of_groups);
            self.feffit_show_all_fits = show_all;
        }
        restore(&mut self.feffit_batch, feffit_batch);
        restore(&mut self.wavelet, wavelet);
        restore(&mut self.mback, mback);
        restore(&mut self.lcf, lcf);
        restore(&mut self.pca, pca);
        restore(&mut self.peak_fit, peak_fit);
        restore(&mut self.insitu, insitu);
        restore(&mut self.watcher, watcher);
        restore(&mut self.atoms_tab, atoms_tab);
        // The old one removes the folder of its last run, had that failed.
        self.feff_tab = old.feff_tab;
        (self.feff_tab).restore(feff_tab.unwrap_or_else(|| FeffTab::default().saved()));
        self.feff_inp = feff_inp.unwrap_or_default();
        self.drop_fit_of_no_group();

        if self.open_data.open {
            let staged = self.loaded_paths();
            (self.open_data).open_on(self.session.folders.data_dir.clone(), staged);
        }
        // The undo of the text fields.
        ctx.data_mut(|d| d.remove_by_type::<egui::text_edit::TextEditState>());
        for call in [old.mcp_job_reply, old.mcp_feff_reply]
            .into_iter()
            .flatten()
        {
            let gone = "a project was opened before this was done; its result is dropped";
            self.answer(call, Err(gone.to_owned()));
        }
    }

    /// Add the groups of `project`, and nothing else of it, to those there are.
    /// They are others than the ones it was saved with, which may be among them.
    pub(super) fn add_groups_of(&mut self, project: &Project) {
        let groups = &project.session.groups;
        for group in groups.iter() {
            self.session.add_group(group.clone());
        }
        if !groups.is_empty() {
            self.show_all_groups = true;
        }
    }
}
