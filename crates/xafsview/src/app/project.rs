//! The whole session in a project file: what goes into one, and how one takes
//! the place of the session there is.

use eframe::egui;
use eframe::egui_wgpu::RenderState;
use feffit::project::{Attribute, Group, ProjectError, Stored};
use feffit::record;
use feffit::xasdata::Folders;
use rsplot::render::backend_wgpu::WgpuResources;

use super::XafsViewApp;
use super::parts::Parts;
use crate::analysis_ui::{LcfWindow, PcaWindow};
use crate::atoms_ui::{AtomsTab, FeffTab};
use crate::feffit_batch::FeffitBatch;
use crate::feffit_ui::{FeffitUi, GroupFits, SavedFits};
use crate::insitu_ui::InsituWindow;
use crate::mback_ui::MbackWindow;
use crate::mcp;
use crate::peak_fit_ui::PeakFitWindow;
use crate::plot_data::PlotDataWindow;
use crate::project::{Part, WITHOUT, all_taken, put_value, take_unless};
use crate::session::Session;
use crate::watcher_ui::WatcherWindow;
use crate::wavelet::WaveletWindow;

const FEFFIT_TAB: &str = "feffit";

/// The Fit step, which a file has whole or not at all.
struct FeffitTab {
    form: <FeffitUi as Part>::Saved,
    show_all: bool,
}

record! {
    struct FeffitTab: "NXcollection" { form: flat, show_all as "show_all_fits" }
}

/// The Feff step, with the input it runs.
struct FeffWhole {
    input: String,
    tab: <FeffTab as Part>::Saved,
}

record! {
    struct FeffWhole: "NXcollection" { input, tab: flat }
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

/// All a project file holds. A part that could not be stored is `None`.
pub(super) struct Project {
    session: Session,
    feffit: Option<FeffitTab>,
    feffit_fits: Option<SavedFits>,
    feffit_batch: Option<<FeffitBatch as Part>::Saved>,
    wavelet: Option<<WaveletWindow as Part>::Saved>,
    mback: Option<<MbackWindow as Part>::Saved>,
    lcf: Option<<LcfWindow as Part>::Saved>,
    pca: Option<<PcaWindow as Part>::Saved>,
    peak_fit: Option<<PeakFitWindow as Part>::Saved>,
    insitu: Option<<InsituWindow as Part>::Saved>,
    watcher: Option<<WatcherWindow as Part>::Saved>,
    plot_data: Option<<PlotDataWindow as Part>::Saved>,
    atoms_tab: Option<<AtomsTab as Part>::Saved>,
    feff: Option<FeffWhole>,
    /// The names of the parts that could not.
    without: Vec<String>,
}

impl Project {
    pub(super) fn take(mut root: Group) -> Result<Project, ProjectError> {
        fn part<P: Part>(
            left: &mut Vec<String>,
            root: &mut Group,
        ) -> Result<Option<P::Saved>, ProjectError> {
            take_unless(left, root, P::PLACE)
        }
        let without = match root.attributes.remove(WITHOUT) {
            None => Vec::new(),
            Some(Attribute::Texts(names)) => names,
            Some(_) => {
                let problem = "is not a list of texts";
                return Err(ProjectError::at(format!("/@{WITHOUT}"), problem));
            }
        };
        let (left, root) = (&mut without.clone(), &mut root);
        let project = Project {
            session: Session::take(root, Folders::default())?,
            feffit: take_unless(left, root, FEFFIT_TAB)?,
            feffit_fits: take_unless(left, root, GroupFits::PLACE)?,
            feffit_batch: part::<FeffitBatch>(left, root)?,
            wavelet: part::<WaveletWindow>(left, root)?,
            mback: part::<MbackWindow>(left, root)?,
            lcf: part::<LcfWindow>(left, root)?,
            pca: part::<PcaWindow>(left, root)?,
            peak_fit: part::<PeakFitWindow>(left, root)?,
            insitu: part::<InsituWindow>(left, root)?,
            watcher: part::<WatcherWindow>(left, root)?,
            plot_data: part::<PlotDataWindow>(left, root)?,
            atoms_tab: part::<AtomsTab>(left, root)?,
            feff: take_unless(left, root, FeffTab::PLACE)?,
            without,
        };
        if let Some(name) = left.first() {
            let problem = format!("names {name:?}, which is no part of a project");
            return Err(ProjectError::at(format!("/@{WITHOUT}"), problem));
        }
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
        let Parts {
            session,
            feffit: (feffit, show_all),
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
            plot_data,
        } = self.parts();
        let mut saved = Saved {
            root: Group::default(),
            left_out: Vec::new(),
        };
        let tab = FeffitTab {
            form: feffit.saved(),
            show_all,
        };
        saved.put(FEFFIT_TAB, &tab);
        saved.put(GroupFits::PLACE, &feffit.fits.saved(&session.groups));
        saved.part(feffit_batch);
        saved.part(wavelet);
        saved.part(mback);
        saved.part(lcf);
        saved.part(pca);
        saved.part(peak_fit);
        saved.part(insitu);
        saved.part(watcher);
        saved.part(plot_data);
        saved.part(atoms_tab);
        let feff = FeffWhole {
            input: feff_inp.clone(),
            tab: feff_tab.saved(),
        };
        saved.put(FeffTab::PLACE, &feff);
        session.put(&mut saved.root)?;
        if !saved.left_out.is_empty() {
            let names = saved.left_out.iter().map(|(name, _)| name.to_string());
            let names = Attribute::Texts(names.collect());
            saved.root.attributes.insert(WITHOUT.to_owned(), names);
        }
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
        self.step = old.step;
        self.side_open = old.side_open;
        self.drawer = old.drawer;
        self.folder_draft = old.folder_draft;
        self.ui_scale = old.ui_scale;
        self.ui_scale_edited = old.ui_scale_edited;
        self.dark_mode = old.dark_mode;
        self.saving = old.saving;
        self.mcp = old.mcp;
        self.mcp_port = old.mcp_port;
        self.mcp_shot_replies = old.mcp_shot_replies;
        self.mcp_shot_tx = old.mcp_shot_tx;
        self.mcp_shot_rx = old.mcp_shot_rx;
        self.recovery = old.recovery;

        let Project {
            session,
            feffit,
            feffit_fits,
            feffit_batch,
            wavelet,
            mback,
            lcf,
            pca,
            peak_fit,
            insitu,
            watcher,
            plot_data,
            atoms_tab,
            feff,
            without,
        } = project;
        for name in without {
            let name = name.replace('_', " ");
            let told = format!("The project was saved without {name}, which could not be stored.");
            self.status.detail(told);
        }
        self.session = session;
        self.session.folders = old.session.folders;
        if let Some(FeffitTab { form, show_all }) = feffit {
            self.feffit.restore(form);
            self.feffit_show_all_fits = show_all;
        }
        if let Some(fits) = feffit_fits {
            self.feffit.fits.restore(fits);
        }
        restore(&mut self.feffit_batch, feffit_batch);
        restore(&mut self.wavelet, wavelet);
        restore(&mut self.mback, mback);
        restore(&mut self.lcf, lcf);
        restore(&mut self.pca, pca);
        restore(&mut self.peak_fit, peak_fit);
        restore(&mut self.insitu, insitu);
        restore(&mut self.watcher, watcher);
        restore(&mut self.plot_data, plot_data);
        restore(&mut self.atoms_tab, atoms_tab);
        self.left_runs = old.left_runs;
        if old.feff_tab.running() {
            self.left_runs.push(std::mem::take(&mut old.feff_tab));
        }
        // The old one removes the folder of its last run, had that failed.
        self.feff_tab = old.feff_tab;
        let feff = feff.unwrap_or_else(|| FeffWhole {
            input: String::new(),
            tab: FeffTab::default().saved(),
        });
        self.feff_tab.restore(feff.tab);
        self.feff_inp = feff.input;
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

    /// Tell how the runs of FEFF ended that were under way when a project was
    /// opened: nothing else names the folder of one that failed.
    pub(super) fn poll_left_runs(&mut self, ctx: &egui::Context) {
        let status = &mut self.status;
        self.left_runs.retain_mut(|run| {
            let when = "FEFF, under way when a project was opened";
            match run.mcp_poll() {
                None => return true,
                Some(Ok(ran)) => status.info(format!("{when}: {ran}")),
                Some(Err(e)) => status.error(format!("{when}: {e}")),
            }
            false
        });
        if !self.left_runs.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    /// Add the groups of `project`, and nothing else of it, to those there are.
    /// They are others than the ones it was saved with, which may be among them.
    pub(super) fn add_groups_of(&mut self, project: &Project) -> std::ops::Range<usize> {
        let start = self.session.groups.len();
        let groups = &project.session.groups;
        for group in groups.iter() {
            self.session.add_group(group.clone());
        }
        if !groups.is_empty() {
            self.show_all_groups = true;
        }
        start..self.session.groups.len()
    }
}
