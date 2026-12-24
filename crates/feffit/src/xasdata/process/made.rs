//! What a group a tool makes keeps of the group it was made from, decided for
//! every tool here: its fields in [`XasGroup::made`], the settings it is
//! computed with in [`compute_like`].

use super::align::AlignWith;
use super::difference::DiffForm;
use super::e0::left_behind;
use super::merge::MergeSpace;
use super::{change_whole, with_e0};
use crate::xasdata::athena::{Stages, for_any_group};
use crate::xasdata::batch::ReduceParams;
use crate::xasdata::{DataType, XasGroup};
use crate::xasproc::ReduceError;

/// The `source` Athena gives the record of a difference spectrum it makes
/// (Demeter's Diff.pm, `make_group`).
const ATHENAS_DIFFERENCE: &str = "Computed difference spectrum";

/// How a tool makes a group from its source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// Scans merged in this space; the source is the first one, of which
    /// Athena's merge is a clone.
    Merge(MergeSpace),
    /// μ(E) on another grid, which the tool puts the source's columns on too.
    Rebin,
    /// A difference spectrum of this form; the source is the data.
    Difference(DiffForm),
    /// μ(E) corrected for self-absorption.
    CorrectedMu,
    /// χ(k) corrected for self-absorption.
    CorrectedChi,
}

impl How {
    /// The tool, as [`XasGroup::made_from`] calls it.
    fn tool(self) -> &'static str {
        match self {
            How::Merge(_) => "merge",
            How::Rebin => "rebin",
            How::Difference(_) => "difference spectrum",
            How::CorrectedMu | How::CorrectedChi => "self-absorption correction",
        }
    }

    /// Whether the group holds χ(k) alone, and no μ(E).
    fn is_chi(self) -> bool {
        matches!(self, How::Merge(MergeSpace::Chi) | How::CorrectedChi)
    }
}

impl XasGroup {
    /// Whether it is the difference of two spectra, made here or by Athena, and
    /// so no absorption spectrum. One that came through an Athena project is
    /// known by its record.
    pub fn is_difference(&self) -> bool {
        let record = || self.athena.as_ref()?.source();
        let Some(made_from) = self.made_from.as_deref().or_else(record) else {
            return false;
        };
        let tool = How::Difference(DiffForm::Mu).tool();
        let ours = made_from.strip_prefix(tool);
        made_from == ATHENAS_DIFFERENCE || ours.is_some_and(|rest| rest.starts_with(" of "))
    }

    /// The group a tool makes of `source`, `with` the other scans of a merge or
    /// a difference's standard: `label` and the spectrum `(x, y)` it computed,
    /// a χ(k) for a merge or a correction of χ(k), else a μ(E), with what
    /// `source` says of it. [`compute_like`] then computes it.
    pub fn made(
        source: &XasGroup,
        with: &[&XasGroup],
        how: How,
        label: impl Into<String>,
        x: Vec<f64>,
        y: Vec<f64>,
    ) -> XasGroup {
        let XasGroup {
            // The tool's own; its energies are the source's shifted ones.
            label: _,
            energy: _,
            energy_shift: _,
            energy_shift_error: _,
            mu: _,
            k: _,
            chi: _,
            // It is read from no file and no Athena record, and made anew.
            filename: _,
            columns_read: _,
            file_number: _,
            athena: _,
            made_from: _,
            // `compute_like` gives it its settings and what they make of it.
            reduced_with: _,
            e0: _,
            edge_step: _,
            pre1: _,
            pre2: _,
            norm1: _,
            norm2: _,
            nnorm: _,
            rbkg: _,
            pre_edge: _,
            post_edge: _,
            norm: _,
            flat: _,
            dmude: _,
            bkg: _,
            bkg_gave_up: _,
            delta_bkg: _,
            delta_chi: _,
            r: _,
            chir_mag: _,
            chir_re: _,
            chir_im: _,
            q: _,
            chiq_mag: _,
            chiq_re: _,
            chiq_im: _,
            // The columns μ(E) was made of here and a merge's spread do not
            // describe its points, nor is it that merge.
            it: _,
            iflu: _,
            iref: _,
            stddev: _,
            merged: _,
            // Read of each source below.
            edits: _,
            e0_before_shift: _,
            // Kept by all, or as `how` says.
            absorber,
            source_header,
            i0,
            signal,
            reference,
            importance,
            data_type,
            normalized,
        } = source;
        let mut group = if how.is_chi() {
            XasGroup::from_chi(label, x, y)
        } else {
            XasGroup::from_mu(label, x, y)
        };
        let sources = [&[source], with].concat();
        group.e0_before_shift = match how {
            // It finds its own, and keeps the foil.
            How::Rebin => left_behind(source, AlignWith::Reference),
            How::Merge(MergeSpace::Chi) => (sources.iter())
                .flat_map(|g| left_behind(g, AlignWith::Mu))
                .collect(),
            _ => left_behind(source, AlignWith::Mu),
        };
        group.edits = (sources.iter())
            .flat_map(|g| g.edits.iter().map(|done| format!("{}: {done}", g.label)))
            .collect();
        let sources: Vec<&str> = sources.iter().map(|g| g.label.as_str()).collect();
        group.made_from = Some(format!("{} of {}", how.tool(), sources.join(", ")));
        group.absorber = absorber.clone();
        group.source_header = source_header.clone();
        match how {
            How::Merge(space) => {
                group.merged = Some(space);
                group.importance = *importance;
                if space != MergeSpace::Chi {
                    group.data_type = *data_type;
                    group.normalized = *normalized;
                }
            }
            How::Rebin => {
                group.i0 = i0.clone();
                group.signal = signal.clone();
                group.reference = reference.clone();
                group.importance = *importance;
                group.data_type = *data_type;
                group.normalized = *normalized;
            }
            How::Difference(DiffForm::Mu) | How::CorrectedChi => {}
            How::Difference(_) => {
                group.data_type = DataType::Xanes;
                group.normalized = true;
            }
            // Athena makes it μ(E), whatever the source is.
            How::CorrectedMu => group.data_type = *data_type,
        }
        group
    }
}

/// Compute a group [`made`](XasGroup::made) of `like` as `how`: with the
/// settings `like` is computed with (else `fallback`'s) and, for a μ(E) that
/// is not rebinned, at its E0 ([`XasGroup::e0_or_find`]), as Athena gives it
/// the parameters of the group it came from. A step fixed for `like` and its
/// background standard go with it only where it is on the scale of `like`'s
/// μ(E). On failure `group` is left as it was.
pub fn compute_like(
    group: &mut XasGroup,
    like: &XasGroup,
    how: How,
    fallback: &ReduceParams,
) -> Result<(), ReduceError> {
    let settings = like.settings(fallback);
    let at_its_e0 = |p| Ok::<_, ReduceError>(with_e0(p, Some(like.e0_or_find()?)));
    let params = match how {
        How::Merge(MergeSpace::Mu) => at_its_e0(settings.into_owned())?,
        // Athena fixes this one at that step too, which divides it by the
        // step twice.
        How::Merge(MergeSpace::Norm) => {
            let mut p = settings.into_owned();
            p.pre.step = None;
            at_its_e0(p)?
        }
        How::Merge(MergeSpace::Chi) => settings.into_owned(),
        How::Rebin => {
            let mut p = settings.into_owned();
            p.pre.e0 = None;
            p
        }
        How::Difference(_) | How::CorrectedMu => at_its_e0(for_any_group(&settings))?,
        How::CorrectedChi => for_any_group(&settings),
    };
    let stages = if how.is_chi() {
        Stages::Transform
    } else {
        Stages::Background
    };
    change_whole(group, |group| stages.run(group, &params))
}
