//! The parts of the program that hold work of the user's.

use super::XafsViewApp;
use crate::analysis_ui::{LcfWindow, PcaWindow};
use crate::atoms_ui::{AtomsTab, FeffTab};
use crate::feffit_batch::FeffitBatch;
use crate::feffit_ui::{FeffitPlot, FeffitUi, TabRunFits};
use crate::insitu_ui::InsituWindow;
use crate::mback_ui::MbackWindow;
use crate::peak_fit_ui::PeakFitWindow;
use crate::plot_data::PlotDataWindow;
use crate::session::{Groups, Session};
use crate::watcher_ui::WatcherWindow;
use crate::wavelet::WaveletWindow;
use crate::work::{Made, Work};

/// All a project file holds, and all that whoever saves less is told of. Both
/// take it apart by patterns without `..`.
pub(super) struct Parts<'a> {
    pub(super) session: &'a Session,
    /// The fit of one group, those of the others, and whether all are shown.
    pub(super) feffit: (&'a FeffitUi, &'a TabRunFits, bool),
    pub(super) feffit_batch: &'a FeffitBatch,
    pub(super) wavelet: &'a WaveletWindow,
    pub(super) mback: &'a MbackWindow,
    pub(super) lcf: &'a LcfWindow,
    pub(super) pca: &'a PcaWindow,
    pub(super) peak_fit: &'a PeakFitWindow,
    pub(super) insitu: &'a InsituWindow,
    pub(super) watcher: &'a WatcherWindow,
    pub(super) atoms_tab: &'a AtomsTab,
    pub(super) feff_tab: &'a FeffTab,
    pub(super) feff_inp: &'a String,
    pub(super) plot_data: &'a PlotDataWindow,
}

impl XafsViewApp {
    pub(super) fn parts(&self) -> Parts<'_> {
        let Self {
            session,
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
            plot_data,

            // What a group was reduced with is in the group.
            reduction: _,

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
            saving: _,
            mcp: _,
            mcp_port: _,
            mcp_shot_replies: _,
            mcp_shot_tx: _,
            mcp_shot_rx: _,
            gpu: _,
            left_runs: _,
            recovery: _,

            // What was said and what is under way end with the session.
            status: _,
            jobs: _,
            project_file: _,
            mcp_job_reply: _,
            mcp_feff_reply: _,
            insitu_rebuild_after_reduce: _,
        } = self;
        Parts {
            session,
            feffit: (feffit, feffit_tab_run, *feffit_show_all_fits),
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
        }
    }

    /// What there is beside `saved` of the groups, for whoever saves those alone.
    pub(super) fn work_beside(&self, saved: usize) -> Vec<String> {
        let others = self.session.groups.len() - saved;
        let others =
            (others > 0).then(|| format!("{} not checked", Made::Many(others, "other group")));
        others.into_iter().chain(self.work_of_parts()).collect()
    }

    /// All the work there is.
    pub(super) fn work(&self) -> Vec<String> {
        let groups = Made::Many(self.session.groups.len(), "group");
        let groups = (!groups.is_none()).then(|| groups.to_string());
        groups.into_iter().chain(self.work_of_parts()).collect()
    }

    /// The work that is not the groups themselves.
    fn work_of_parts(&self) -> Vec<String> {
        let Parts {
            session,
            feffit: (feffit, tab_run, _),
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
        let groups = &session.groups;
        let parts: [&dyn Work; 13] = [
            feffit,
            tab_run,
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
            plot_data,
        ];
        let mut all: Vec<Made> = Vec::new();
        for made in parts.iter().flat_map(|part| part.work(groups)) {
            match (all.last_mut(), &made) {
                (Some(Made::OfGroups(a, n)), Made::OfGroups(b, more)) if a == b => *n += more,
                _ => all.push(made),
            }
        }
        if !feff_inp.trim().is_empty() {
            all.push(Made::One("the feff.inp text"));
        }
        let all = all.iter().filter(|made| !made.is_none());
        all.map(Made::to_string).collect()
    }
}

fn fits<'a>(plots: impl IntoIterator<Item = &'a FeffitPlot>) -> Made {
    let fits = plots.into_iter().filter(|plot| plot.has_model);
    Made::OfGroups("the fit", fits.count())
}

impl Work for FeffitUi {
    fn work(&self, _: &Groups) -> Vec<Made> {
        let mut all = vec![Made::Many(self.path_count(), "FEFF path")];
        if self.has_own_parameters() {
            all.push(Made::One("the global variables"));
        }
        if self.has_own_functions() {
            all.push(Made::One("the user defined functions"));
        }
        all.push(fits(self.plot()));
        all
    }
}

impl Work for TabRunFits {
    fn work(&self, groups: &Groups) -> Vec<Made> {
        vec![fits(self.placed(groups).map(|(.., plot)| plot))]
    }
}
