//! The last fit of every group, whichever window ran it.

use std::collections::HashMap;
use std::sync::Arc;

use feffit::FeffitResult;
use feffit::digits::{statistic, value_and_error};
use feffit::xasdata::XasGroup;

use super::{FeffitPlot, FitInputs, Ran, SavedPath, no_errors};
use crate::session::{Groups, Stamp};

/// The last fit of a group.
#[derive(Clone)]
pub(crate) struct GroupFit {
    /// The group as it was fitted.
    pub of: Stamp,
    pub label: String,
    /// What it was fitted with. The fits of one run share it.
    pub(super) settings: Arc<FitInputs>,
    /// What the fit made, or why it failed.
    pub(super) ran: Result<Ran, String>,
}

impl GroupFit {
    pub fn run(of: Stamp, g: &XasGroup, settings: &Arc<FitInputs>) -> Self {
        Self {
            of,
            label: g.label.clone(),
            settings: settings.clone(),
            ran: settings.run(g),
        }
    }

    pub fn plot(&self) -> Option<&FeffitPlot> {
        Some(&self.ran.as_ref().ok()?.plot)
    }

    /// None where nothing was fitted.
    pub fn result(&self) -> Option<&FeffitResult> {
        self.ran.as_ref().ok()?.result.as_ref()
    }

    pub fn failure(&self) -> Option<&String> {
        self.ran.as_ref().err()
    }

    /// The one line that says what came out.
    pub fn told(&self) -> String {
        match &self.ran {
            Ok(ran) => self.settings.told(ran),
            Err(why) => format!("Not fitted: {why}"),
        }
    }

    /// Whether the χ(k) of its group, now the `i`th, is still the one fitted.
    pub fn is_of(&self, groups: &Groups, i: usize) -> bool {
        match self.plot() {
            Some(plot) => plot.is_of(&groups[i]),
            None => groups.stamp(i).same_but_name(self.of),
        }
    }

    /// What the fit gave for each of its paths, in their order there: what the
    /// batch's "Save Items" are of. Empty where nothing was fitted.
    pub fn saved_paths(&self) -> Vec<SavedPath> {
        let Some(res) = self.result() else {
            return Vec::new();
        };
        let rows = self.settings.paths();
        (rows.iter().enumerate())
            .map(|(pi, row)| SavedPath {
                number: row.number.get(),
                file: row.told_from(&rows),
                reff: row.file().reff,
                params: res
                    .path_params
                    .iter()
                    .filter(|pp| pp.path == pi)
                    .map(|pp| (pp.name.clone(), pp.value, pp.stderr))
                    .collect(),
            })
            .collect()
    }

    /// A plain-text fit report (the Feffit_txt view): statistics, free
    /// variables, derived constraints, and every path parameter with its
    /// propagated uncertainty. Empty where nothing was fitted.
    pub fn report_text(&self) -> String {
        let Some(res) = self.result() else {
            return String::new();
        };
        let mut s = String::new();
        s.push_str("=== Fit statistics ===\n");
        s.push_str(&format!("  n_independent  = {:.3}\n", res.n_idp));
        s.push_str(&format!("  n_varys        = {}\n", res.nvarys));
        s.push_str(&format!("  n_data         = {}\n", res.ndata));
        s.push_str(&format!(
            "  chi_square     = {}\n",
            statistic(res.chi_square, 6)
        ));
        s.push_str(&format!(
            "  reduced chi^2  = {}\n",
            statistic(res.chi2_reduced, 6)
        ));
        s.push_str(&format!(
            "  R-factor       = {}\n",
            statistic(res.rfactor, 6)
        ));
        s.push_str(&format!("  Akaike (AIC)   = {:.4}\n", res.aic));
        s.push_str(&format!("  Bayesian (BIC) = {:.4}\n", res.bic));
        s.push_str(&format!("  n_function_evals = {}\n", res.nfev));
        s.push_str(&format!("  termination info = {}\n", res.info));

        s.push_str("\n=== Variables ===\n");
        if let Some(why) = no_errors(res) {
            s.push_str(&format!("  ({why})\n"));
        }
        for b in &res.best {
            let (v, e) = value_and_error(b.value, b.stderr, 6);
            s.push_str(&format!("  {:<14} = {v:>12} +/- {e}\n", b.name));
        }
        if !res.derived.is_empty() {
            s.push_str("\n=== Derived (constraints) ===\n");
            for d in &res.derived {
                let (v, e) = value_and_error(d.value, d.stderr, 6);
                s.push_str(&format!("  {:<14} = {v:>12} +/- {e}\n", d.name));
            }
        }

        s.push_str("\n=== Path parameters ===\n");
        let paths = self.settings.paths();
        for row in &paths {
            s.push_str(&format!(
                "  path{}: {}\n",
                row.number,
                row.told_from(&paths)
            ));
        }
        for pp in &res.path_params {
            let (v, e) = value_and_error(pp.value, pp.stderr, 6);
            s.push_str(&format!(
                "  ds{} path{} {:<8} = {v:>12} +/- {e}\n",
                pp.dataset, paths[pp.path].number, pp.name
            ));
        }
        s
    }
}

/// The last fit of each group that has one, the only place it is kept.
#[derive(Default)]
pub(crate) struct GroupFits(pub(super) HashMap<u64, GroupFit>);

impl GroupFits {
    /// Keeps each of `fits` in the place of its group's last one. Returns the
    /// groups, and the labels of those removed since, whose fits are dropped.
    pub fn keep(&mut self, groups: &Groups, fits: Vec<GroupFit>) -> (LastRun, Vec<String>) {
        let (mut kept, mut dropped) = (Vec::new(), Vec::new());
        for fit in fits {
            if groups.place(fit.of).is_some() {
                kept.push(fit.of);
                self.0.insert(fit.of.id(), fit);
            } else {
                dropped.push(fit.label);
            }
        }
        (LastRun(kept), dropped)
    }

    /// The fit of the group of `of`, changed since or not.
    pub fn of(&self, of: Stamp) -> Option<&GroupFit> {
        self.0.get(&of.id())
    }

    /// Every fit with the place of its group, in the order of the list.
    pub fn placed<'a>(&'a self, groups: &'a Groups) -> impl Iterator<Item = (usize, &'a GroupFit)> {
        (0..groups.len()).filter_map(|i| Some((i, self.of(groups.stamp(i))?)))
    }

    /// Forgets the fits of groups that were removed.
    pub fn drop_removed(&mut self, groups: &Groups) {
        self.0.retain(|_, fit| groups.place(fit.of).is_some());
    }
}

/// The groups a window fitted last. Their fits are read from the store: a group
/// fitted again since has its newer one.
#[derive(Clone, Default)]
pub(crate) struct LastRun(pub(super) Vec<Stamp>);

impl LastRun {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn has(&self, of: Stamp) -> bool {
        self.0.iter().any(|ran| ran.same_group(of))
    }

    /// The fit of each, with the place of its group, in the order fitted.
    pub fn placed<'a>(
        &'a self,
        groups: &'a Groups,
        fits: &'a GroupFits,
    ) -> impl Iterator<Item = (usize, &'a GroupFit)> {
        (self.0.iter()).filter_map(|of| Some((groups.place(*of)?, fits.of(*of)?)))
    }

    /// Forgets the groups of which `fits` has none any more.
    pub fn keep_those_in(&mut self, fits: &GroupFits) {
        self.0.retain(|of| fits.of(*of).is_some());
    }
}
