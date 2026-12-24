//! Athena's energy alignment and calibration (Demeter `Data/E0.pm` `align`,
//! `align_with_reference` and `calibrate`, `process/larch/align.tmpl`).
//!
//! The fit range is Athena's by default; unlike Athena's, it can be moved,
//! for a foil whose signal carries the sample's edge inside that range, and
//! it ends where the data do. Athena's goes on along the line through their
//! last two points: a Cu scan that ends 10 eV past the edge then comes out
//! 0.6 eV off.

use std::ops::Range;

use super::e0::{check_e0, shift_note};
use super::{NoSlope, ProcessError, change_whole, interp_extrapolated};
use crate::digits::given;
use crate::lm::{LmResult, LmfitConfig, lmfit_leastsq, uncertainty};
use crate::number;
use crate::xasdata::XasGroup;
use crate::xasdata::athena::Stages;
use crate::xasdata::batch::ReduceParams;
use crate::xasproc::deconvolve::savitzky_golay;
use crate::xasproc::mathutils::{dmude, index_of};
use crate::xasproc::{ReduceError, find_e0};

/// Athena's alignment range, eV about the standard's E0.
pub const ALIGN_RANGE: (f64, f64) = (-20.0, 50.0);

/// Athena's Savitzky–Golay window and order (`smooth.sg_size`, `sg_order`).
const SMOOTHING: (usize, usize) = (31, 4);

/// The points a smoothed fit needs of a spectrum, more than
/// [`find_e0`] does.
pub(super) const LEAST_POINTS: usize = SMOOTHING.0 / 2 + 1;

/// How [`align_spectra`] fits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AlignFit {
    /// The range compared, eV about the standard's E0.
    pub range: (f64, f64),
    /// Compare the derivatives smoothed, Athena's "smoothed deriv(E)", which
    /// its Align tool and its alignment on import use by default.
    pub smooth: bool,
}

impl Default for AlignFit {
    fn default() -> Self {
        AlignFit {
            range: ALIGN_RANGE,
            smooth: true,
        }
    }
}

impl AlignFit {
    /// dμ/dE of `mu` at each of `energy`, smoothed when this fit smooths, for
    /// which fewer points than half the smoothing window are too few; NaN
    /// before the first finite μ and after the last.
    pub fn derivative(&self, mu: &[f64], energy: &[f64]) -> Result<Vec<f64>, ProcessError> {
        number::paired(energy, ("mu", mu))?;
        let span = number::measured(mu);
        let mut d = dmude(&mu[span.clone()], &energy[span.clone()]);
        if self.smooth {
            d = savitzky_golay(&d, SMOOTHING.0, SMOOTHING.1).map_err(|_| {
                ProcessError::TooFewPoints {
                    what: "the smoothed derivative",
                    need: LEAST_POINTS,
                }
            })?;
        }
        let mut whole = vec![f64::NAN; mu.len()];
        whole[span].copy_from_slice(&d);
        Ok(whole)
    }

    /// The [`derivative`](Self::derivative) of `mu` on the standard's
    /// `energy`, which a fit compares at `rows`. Where it has no value there it
    /// fails by the point that has none before the smoothing, which leaves
    /// those of half a window about it without.
    fn compared(
        &self,
        name: &'static str,
        mu: &[f64],
        energy: &[f64],
        rows: Range<usize>,
    ) -> Result<Vec<f64>, ProcessError> {
        let (reach, needs) = if self.smooth {
            let needs = "a finite number in the alignment range and in the smoothing about it";
            (SMOOTHING.0 / 2, needs)
        } else {
            (0, "a finite number in the alignment range")
        };
        let check = |d: &[f64], rows| {
            number::finite_at(("energy", energy), (name, d), rows, number::squared(needs))
        };
        let d = self.derivative(mu, energy)?;
        let Err(e) = check(&d, rows.clone()) else {
            return Ok(d);
        };
        let made_of = rows.start.saturating_sub(reach)..(rows.end + reach).min(energy.len());
        if let Some(repeat) = NoSlope::find(energy, made_of.clone()) {
            return Err(ProcessError::Invalid(format!("the standard has {repeat}")));
        }
        let smooth = false;
        check(
            &AlignFit { smooth, ..*self }.derivative(mu, energy)?,
            made_of,
        )?;
        Err(e.into())
    }
}

/// One spectrum to align: its energies, μ(E) and E0.
#[derive(Clone, Copy, Debug)]
pub struct Spectrum<'a> {
    pub energy: &'a [f64],
    pub mu: &'a [f64],
    pub e0: f64,
}

impl Spectrum<'_> {
    /// From its first finite μ to its last: a foil may be measured over less
    /// than its group's energies.
    fn measured(self) -> Self {
        let span = number::measured(self.mu);
        Spectrum {
            energy: &self.energy[span.clone()],
            mu: &self.mu[span],
            ..self
        }
    }
}

/// What [`align_spectra`] found.
#[derive(Clone, Debug, PartialEq)]
pub struct Alignment {
    /// The shift, eV, that brings the data onto the standard.
    pub shift: f64,
    /// Its uncertainty, eV, when the fit gives one: none where the two match
    /// exactly.
    pub delta_shift: Option<f64>,
    /// The scale the fit put on the data's derivative.
    pub scale: f64,
    /// The range compared and which spectrum ends there, when that is short of
    /// the range asked for.
    pub cut: Option<String>,
    /// After how many evaluations the search gave up, with the best shift it
    /// had by then and no uncertainty.
    pub gave_up: Option<i32>,
}

impl Alignment {
    /// What limits the fit: its range when that was [`cut`](Self::cut), and
    /// that its search gave up.
    pub fn notes(&self) -> Vec<String> {
        let gave_up = self.gave_up.map(|nfev| {
            format!(
                "the search for the shift gave up after {nfev} evaluations: \
                 the shift is the best it had by then and has no uncertainty"
            )
        });
        self.cut.iter().cloned().chain(gave_up).collect()
    }
}

/// Which of a group's spectra an alignment compares.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AlignWith {
    /// Its μ(E).
    Mu,
    /// Its reference foil, as Athena aligns data by their references.
    Reference,
}

impl AlignWith {
    /// The spectrum of `g` this compares, point for point with its energies,
    /// or `None` when `g` has none.
    pub fn spectrum(self, g: &XasGroup) -> Option<Vec<f64>> {
        let n = g.energy.len();
        let mu = match self {
            AlignWith::Mu => &g.mu,
            AlignWith::Reference => &g.reference.as_ref()?.mu,
        };
        (n > 1 && mu.len() == n).then(|| mu.clone())
    }

    /// [`spectrum`](Self::spectrum) and its edge: the group's E0 for its
    /// μ(E), the foil's E0 setting for its foil, found when there is none.
    pub fn edge(self, g: &XasGroup) -> Result<(Vec<f64>, f64), ProcessError> {
        let mu = self.spectrum(g).ok_or_else(|| ProcessError::Missing {
            label: g.label.clone(),
            what: self.what(),
        })?;
        let e0 = match self {
            AlignWith::Mu => g.e0_or_find(),
            AlignWith::Reference => match g.reference.as_ref().and_then(|r| r.e0) {
                Some(e0) => Ok(e0),
                None => find_e0(&g.energy, &mu),
            },
        }
        .map_err(|error| ProcessError::Reduce {
            label: g.label.clone(),
            error,
        })?;
        Ok((mu, e0))
    }

    /// What is wrong with the E0 set for the spectrum of `g` this compares:
    /// the group's [`e0_note`](XasGroup::e0_note), or that the foil's E0 is
    /// from before the energy shift.
    pub fn e0_note(self, g: &XasGroup) -> Option<String> {
        match self {
            AlignWith::Mu => g.e0_note(),
            AlignWith::Reference => Some(format!("the foil's {}", shift_note(g, self)?)),
        }
    }

    /// What [`spectrum`](Self::spectrum) reads, for a group that lacks it.
    pub fn what(self) -> &'static str {
        match self {
            AlignWith::Mu => "μ(E)",
            AlignWith::Reference => "reference foil",
        }
    }

    /// What Athena aligns a group to a standard by as it imports it: their
    /// foils when both have one, else their μ(E).
    pub fn for_pair(standard: &XasGroup, data: &XasGroup) -> AlignWith {
        let foil = AlignWith::Reference;
        if foil.spectrum(standard).is_some() && foil.spectrum(data).is_some() {
            foil
        } else {
            AlignWith::Mu
        }
    }
}

/// The shift that brings `data` onto `standard`: a fit of the data's dμ/dE,
/// shifted and scaled, to the standard's over `fit`'s range about the
/// standard's E0. Energies of the standard the data, at the shift found, do
/// not reach are left out.
///
/// The fit finds the shift from a few eV away only, and an E0 that is set
/// stays where it is when the energies are shifted. So it starts from the
/// energies as they are as well as from the difference of the two E0s, and
/// the start whose fit leaves less of the standard's derivative counts. The
/// difference of the E0s found on these energies counts where it leaves less
/// than half of that: in data without an edge the E0 found is any point.
pub fn align_spectra(
    standard: Spectrum,
    data: Spectrum,
    fit: &AlignFit,
) -> Result<Alignment, ProcessError> {
    number::size("the standard's e0", standard.e0)?;
    number::size("the data's e0", data.e0)?;
    number::end("range", fit.range.0)?;
    number::end("range", fit.range.1)?;
    number::paired(standard.energy, ("the standard's mu", standard.mu))?;
    number::paired(data.energy, ("the data's mu", data.mu))?;
    number::whole("the standard's energy", standard.energy)?;
    number::whole("the data's energy", data.energy)?;
    let [standard, data] = [standard, data].map(Spectrum::measured);
    for (what, s) in [("the standard's mu", standard), ("the data's mu", data)] {
        number::require(s.mu.len() > 1, what, "a finite number at 2 points or more")?;
    }
    let xs = standard.energy;
    let i1 = index_of(xs, standard.e0 + fit.range.0);
    let i2 = index_of(xs, standard.e0 + fit.range.1);
    if i2 < i1 + 2 {
        return Err(ProcessError::Invalid(
            "the alignment range holds fewer than 2 points about the standard's E0".to_owned(),
        ));
    }
    let [first, last] = [data.energy[0], data.energy[data.energy.len() - 1]];
    // The energies both were measured at.
    let reached = |shift: f64| {
        let within = |e: &f64| (first + shift..=last + shift).contains(e);
        let from = xs.iter().position(within).unwrap_or(xs.len());
        from..xs.iter().rposition(within).map_or(from, |i| i + 1)
    };
    // Those of them in the range.
    let compared = |both: &Range<usize>, shift: f64| {
        let rows = both.start.max(i1)..both.end.min(i2);
        if rows.len() < 2 {
            return Err(ProcessError::Invalid(format!(
                "the data, {first:?} to {last:?} eV, shifted by {shift:+.1} eV, reach fewer \
                 than 2 points of the alignment range about the standard's E0"
            )));
        }
        Ok(rows)
    };
    let fit_from = |start: f64| -> Result<_, ProcessError> {
        let mut shift = start;
        let mut both = reached(start);
        let mut tried = Vec::new();
        loop {
            let rows = compared(&both, shift)?;
            // Each derivative of what both cover: at an end it is made of the
            // points on one side, for the one spectrum as for the other.
            let xs = &xs[both.clone()];
            let shifted_by = |shift: f64| {
                let shifted: Vec<f64> = data.energy.iter().map(|e| e + shift).collect();
                interp_extrapolated(&shifted, data.mu, xs, 0.0)
            };
            let within = rows.start - both.start..rows.end - both.start;
            let compared = |name, mu: &[f64]| fit.compared(name, mu, xs, within.clone());
            let target = compared("the derivative of the standard", &standard.mu[both.clone()])?;
            compared("the derivative of the data", &shifted_by(shift))?;
            let resid = |p: &[f64]| {
                let d = fit.derivative(&shifted_by(p[0]), xs)?;
                let rows = within.clone();
                Ok(rows.map(|i| target[i] - p[1] * d[i]).collect())
            };
            let lm = lmfit_leastsq(resid, &[start, 1.0], &LmfitConfig::default(), || {
                ProcessError::NonFinite
            })?;
            let (best, _) = lm.best().ok_or(ProcessError::NonFinite)?;
            shift = best[0];
            let mut next = reached(shift);
            // Of ends the fit comes back to, the nearer ones.
            if tried.contains(&next) {
                next = next.start.max(both.start)..next.end.min(both.end);
            }
            if next == both {
                let size: f64 = target[within].iter().map(|v| v * v).sum();
                return Ok((lm, rows, size));
            }
            tried.push(std::mem::replace(&mut both, next));
        }
    };
    let whole = fit.derivative(standard.mu, xs)?;
    let power = |rows: Range<usize>| -> f64 {
        let measured = whole[rows].iter().filter(|d| d.is_finite());
        measured.map(|d| d * d).sum()
    };
    // The part of the standard's derivative in the range that a fit leaves:
    // all of it, and more, when it turns the data's upside down.
    let left = |(lm, rows, _): &(LmResult, Range<usize>, f64)| {
        if lm.best().is_none_or(|(best, _)| best[1] <= 0.0) {
            return f64::INFINITY;
        }
        let missed = power(i1..rows.start) + power(rows.end..i2);
        (lm.fnorm.powi(2) + missed) / power(i1..i2)
    };
    let mut best = fit_from(standard.e0 - data.e0);
    // What is wrong with the start the E0s give is told unless another start
    // explains more than half.
    let mut least = best.as_ref().map_or(0.5, left);
    let found = |s: Spectrum| find_e0(s.energy, s.mu).ok();
    let by_edges = found(standard).zip(found(data)).map(|(s, d)| s - d);
    for (start, share) in [(Some(0.0), 1.0), (by_edges, 0.5)] {
        let Some(Ok(other)) = start.map(fit_from) else {
            continue;
        };
        let leaves = left(&other);
        if leaves < share * least {
            (best, least) = (Ok(other), leaves);
        }
    }
    let (lm, rows, size) = best?;
    let nfree = (rows.len() - 2) as f64;
    let chisqr = lm.fnorm.powi(2);
    let delta_shift = lm
        .covar()
        .filter(|_| nfree > 0.0)
        .and_then(|c| uncertainty(c[0][0] * chisqr / nfree, chisqr / size));
    let (from, to) = (standard.e0 + fit.range.0, standard.e0 + fit.range.1);
    let why: Vec<&str> = [
        (rows.start > i1, "the data begin"),
        (rows.start == i1 && from < xs[0], "the standard begins"),
        (rows.end < i2, "the data end"),
        (rows.end == i2 && to > xs[xs.len() - 1], "the standard ends"),
    ]
    .into_iter()
    .filter_map(|(short, why)| short.then_some(why))
    .collect();
    let about = |row: usize| xs[row] - standard.e0;
    let cut = (!why.is_empty()).then(|| {
        format!(
            "E range used [{:.1}, {:.1}] eV about the standard's E0: {} there",
            about(rows.start),
            about(rows.end - 1),
            why.join(" and ")
        )
    });
    let (best, gave_up) = lm.best().ok_or(ProcessError::NonFinite)?;
    Ok(Alignment {
        shift: best[0],
        delta_shift,
        scale: best[1],
        cut,
        gave_up,
    })
}

/// [`align_spectra`] on the spectra `with` names of two groups, each at its
/// [`edge`](AlignWith::edge).
pub fn align_groups(
    standard: &XasGroup,
    data: &XasGroup,
    with: AlignWith,
    fit: &AlignFit,
) -> Result<Alignment, ProcessError> {
    let (smu, se0) = with.edge(standard)?;
    let (dmu, de0) = with.edge(data)?;
    align_spectra(
        Spectrum {
            energy: &standard.energy,
            mu: &smu,
            e0: se0,
        },
        Spectrum {
            energy: &data.energy,
            mu: &dmu,
            e0: de0,
        },
        fit,
    )
}

/// Move `group` `delta` eV along its energy axis, as Athena's energy shift
/// does, and compute again the stages it had, with its own settings (else
/// `fallback`'s). Its E0 stays where those settings put it; `e0` gives it a
/// new one, as a calibration does. Settings that find E0 find it again on the
/// moved energies, where Athena keeps the number it found when it read the
/// data; a group read from a project holds that number as its setting. On
/// failure, as of a group without μ(E), `group` is left as it was.
pub fn shift_group(
    group: &mut XasGroup,
    delta: f64,
    e0: Option<f64>,
    fallback: &ReduceParams,
) -> Result<(), ReduceError> {
    number::size("delta", delta)?;
    e0.map_or(Ok(()), |e0| number::size("e0", e0))?;
    change_whole(group, |group| move_by(group, delta, e0, fallback))
}

fn move_by(
    group: &mut XasGroup,
    delta: f64,
    e0: Option<f64>,
    fallback: &ReduceParams,
) -> Result<(), ReduceError> {
    super::needs_mu(group)?;
    let params = super::with_e0(group.settings(fallback).into_owned(), e0);
    let stages = Stages::of(group);
    for e in &mut group.energy {
        *e += delta;
    }
    group.energy_shift += delta;
    // An alignment's, which gives its own once the group is moved.
    group.energy_shift_error = None;
    let done = (delta != 0.0).then(|| {
        let by = given(delta, format!("{delta:.3}"));
        format!("energies moved by {by} eV")
    });
    group.edit_columns(done, |_| true);
    stages.run(group, &params)
}

/// A value in eV as Athena keeps an energy shift, written `%.3f`.
fn athena_ev(v: f64) -> f64 {
    format!("{v:.3}").parse().unwrap_or(v)
}

/// Move `group` so its energy shift ends at `total` held as Athena holds it.
fn shift_to(
    group: &mut XasGroup,
    total: f64,
    e0: Option<f64>,
    fallback: &ReduceParams,
) -> Result<(), ReduceError> {
    let total = athena_ev(total);
    move_by(group, total - group.energy_shift, e0, fallback)?;
    group.energy_shift = total;
    Ok(())
}

/// Shift `group` by an alignment's `shift`, as Athena applies one: the energy
/// shift it ends with is kept to 0.001 eV. `error`, its uncertainty, is kept
/// as it is, where Athena writes one below 0.0005 eV as 0. On failure `group`
/// is left as it was.
pub fn apply_alignment(
    group: &mut XasGroup,
    shift: f64,
    error: Option<f64>,
    fallback: &ReduceParams,
) -> Result<(), ReduceError> {
    number::size("shift", shift)?;
    error.map_or(Ok(()), |error| number::size("error", error))?;
    change_whole(group, |group| {
        shift_to(group, group.energy_shift + shift, None, fallback)?;
        group.energy_shift_error = error;
        Ok(())
    })
}

/// Calibrate `group` as Athena does: the energy `from`, on the spectrum
/// `with` names, moves to `to`, which becomes that spectrum's E0, as Athena
/// sets the E0 of the record it calibrates, its energy shift kept to 0.001
/// eV. Calibrated on its foil, the group keeps the E0 its settings give. On
/// failure, as of an energy [outside that spectrum](check_e0), `group` is
/// left as it was.
pub fn calibrate_group(
    group: &mut XasGroup,
    from: f64,
    to: f64,
    with: AlignWith,
    fallback: &ReduceParams,
) -> Result<(), ProcessError> {
    number::size("from", from)?;
    number::size("to", to)?;
    let e0 = match with {
        AlignWith::Mu => Some(to),
        AlignWith::Reference => None,
    };
    let within = |group: &XasGroup, e0| match with {
        AlignWith::Mu => check_e0(group, e0),
        AlignWith::Reference => {
            let mu = with.spectrum(group).ok_or_else(|| ProcessError::Missing {
                label: group.label.clone(),
                what: with.what(),
            })?;
            let foil = XasGroup::from_mu(&group.label, group.energy.clone(), mu);
            check_e0(&foil, e0)
        }
    };
    within(group, from)?;
    change_whole(group, |group| {
        shift_to(group, group.energy_shift + to - from, e0, fallback).map_err(|error| {
            ProcessError::Reduce {
                label: group.label.clone(),
                error,
            }
        })?;
        // The shift is kept to 0.001 eV, so `to` can miss the data `from` was in.
        within(group, to)?;
        if let (AlignWith::Reference, Some(foil)) = (with, group.reference.as_mut()) {
            foil.e0 = Some(to);
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xasdata::reduce::{FtParams, XftrParams, normalize};
    use crate::xasproc::{AutobkParams, PreEdgeParams};

    fn params() -> ReduceParams {
        ReduceParams {
            pre: PreEdgeParams::default(),
            autobk: AutobkParams::default(),
            ft: FtParams::default(),
            xftr: XftrParams::default(),
        }
    }

    fn step(energy: &[f64], at: f64) -> Vec<f64> {
        energy
            .iter()
            .map(|e| 0.5 + ((e - at) / 2.0).atan() / std::f64::consts::PI)
            .collect()
    }

    fn edge() -> XasGroup {
        let energy: Vec<f64> = (0..600).map(|i| 8800.0 + i as f64).collect();
        let mu = step(&energy, 8980.0);
        XasGroup::from_mu("edge", energy, mu)
    }

    /// A XANES group shifted keeps its settings, a set E0 among them, for
    /// the next tool.
    #[test]
    fn a_shifted_xanes_group_keeps_its_settings() {
        let mut g = edge();
        g.data_type = crate::xasdata::DataType::Xanes;
        let mut p = params();
        p.pre.e0 = Some(8979.0);
        Stages::Background.run(&mut g, &p).unwrap();
        shift_group(&mut g, 1.0, None, &params()).unwrap();
        assert_eq!(
            g.reduced_with.as_ref().map(|r| r.pre.e0),
            Some(Some(8979.0))
        );
        shift_group(&mut g, 1.0, None, &params()).unwrap();
        assert_eq!(g.e0, Some(8979.0));
    }

    /// A group with its edge at `at` and its foil's at `foil`.
    fn with_foil(at: f64, foil: f64) -> XasGroup {
        let mut g = edge();
        g.mu = step(&g.energy, at);
        g.reference = Some(crate::xasdata::Reference {
            mu: step(&g.energy, foil),
            e0: None,
            athena: None,
        });
        g
    }

    /// The range compared is told where it is short of the one asked for, and
    /// which spectrum ends there.
    #[test]
    fn an_alignment_tells_the_range_it_used() {
        let scan = |(from, to): (i32, i32), past: f64| {
            let mut energy: Vec<f64> = (from..=to).map(f64::from).collect();
            energy[0] -= past;
            *energy.last_mut().unwrap() += past;
            let mu = step(&energy, 9000.0);
            (energy, mu)
        };
        let cut = |standard: (i32, i32), data: (i32, i32)| {
            // A shift found next to 0 keeps the data's ends where they are.
            let (s, d) = (scan(standard, 0.0), scan(data, 0.1));
            let of = |(energy, mu): &(Vec<f64>, Vec<f64>)| {
                align_spectra(
                    Spectrum {
                        energy: &s.0,
                        mu: &s.1,
                        e0: 9000.0,
                    },
                    Spectrum {
                        energy,
                        mu,
                        e0: 9000.0,
                    },
                    &AlignFit::default(),
                )
            };
            let found = of(&d).unwrap();
            assert!(found.shift.abs() < 0.05, "{found:?}");
            found.cut
        };
        for (standard, data, want) in [
            ((8900, 9100), (8900, 9100), None),
            ((8900, 9100), (8970, 9060), None),
            (
                (8900, 9100),
                (8900, 9030),
                Some("[-20.0, 30.0] eV about the standard's E0: the data end there"),
            ),
            (
                (8900, 9100),
                (8990, 9030),
                Some(
                    "[-10.0, 30.0] eV about the standard's E0: \
                     the data begin and the data end there",
                ),
            ),
            (
                (8900, 9040),
                (8990, 9100),
                Some(
                    "[-10.0, 39.0] eV about the standard's E0: \
                     the data begin and the standard ends there",
                ),
            ),
        ] {
            let want = want.map(|w| format!("E range used {w}"));
            assert_eq!(cut(standard, data), want);
        }
    }

    /// The stages a group had are computed again on the moved energies; its
    /// E0 moves only when found or set anew.
    #[test]
    fn a_shift_moves_the_spectrum_and_keeps_the_stages_it_had() {
        let mut fixed = params();
        fixed.pre.e0 = Some(8980.0);
        let mut g = edge();
        normalize(&mut g, &fixed.pre).unwrap();
        g.reduced_with = Some(fixed.clone());
        shift_group(&mut g, 2.0, None, &params()).unwrap();
        assert_eq!(
            (g.energy[0], g.energy_shift, g.e0),
            (8802.0, 2.0, Some(8980.0))
        );
        assert!(g.norm.is_some() && g.k.is_none());

        calibrate_group(&mut g, 8980.0, 8979.0, AlignWith::Mu, &fixed).unwrap();
        assert_eq!(
            (g.energy[0], g.energy_shift, g.e0),
            (8801.0, 1.0, Some(8979.0))
        );

        let mut raw = edge();
        shift_group(&mut raw, -2.0, None, &fixed).unwrap();
        assert_eq!((raw.energy[0], raw.norm.is_none()), (8798.0, true));
    }

    #[test]
    fn a_group_without_a_reference_foil_is_named() {
        let g = edge();
        assert_eq!(
            align_groups(&g, &g, AlignWith::Reference, &AlignFit::default())
                .unwrap_err()
                .to_string(),
            "'edge' has no reference foil"
        );
    }

    /// By reference, the shift is the foils', whatever the samples' edges
    /// do.
    #[test]
    fn aligning_by_reference_fits_the_foils() {
        let (standard, data) = (with_foil(8980.0, 8990.0), with_foil(8985.0, 8992.0));
        let fit = AlignFit::default();
        let by_mu = align_groups(&standard, &data, AlignWith::Mu, &fit).unwrap();
        let by_foil = align_groups(&standard, &data, AlignWith::Reference, &fit).unwrap();
        assert!((by_mu.shift + 5.0).abs() < 1e-3, "{by_mu:?}");
        assert!((by_foil.shift + 2.0).abs() < 1e-3, "{by_foil:?}");
    }

    /// A feature past the range's end, and past the smoothing window's reach
    /// beyond it, does not pull the shift: the step 2 eV apart is all a short
    /// range sees; Athena's range also meets the bumps, 20 eV apart.
    #[test]
    fn the_range_leaves_out_what_lies_past_it() {
        let bumped = |at: f64, bump: f64| {
            let mut g = edge();
            g.mu = step(&g.energy, at)
                .iter()
                .zip(&g.energy)
                .map(|(m, e)| m + 0.3 * (-((e - bump) / 3.0).powi(2)).exp())
                .collect();
            g.e0 = Some(at);
            g
        };
        let (standard, data) = (bumped(8980.0, 9025.0), bumped(8982.0, 9045.0));
        let short = AlignFit {
            range: (-20.0, 15.0),
            ..AlignFit::default()
        };
        let near = align_groups(&standard, &data, AlignWith::Mu, &short).unwrap();
        let athena = align_groups(&standard, &data, AlignWith::Mu, &AlignFit::default()).unwrap();
        assert!((near.shift + 2.0).abs() < 1e-3, "{near:?}");
        assert!((athena.shift + 2.0).abs() > 0.05, "{athena:?}");
    }

    /// As Athena aligns on import: by the foils only when both have one.
    #[test]
    fn a_pair_is_aligned_by_its_foils_when_both_have_one() {
        let (foil, bare) = (with_foil(8980.0, 8990.0), edge());
        assert_eq!(AlignWith::for_pair(&foil, &foil), AlignWith::Reference);
        assert_eq!(AlignWith::for_pair(&foil, &bare), AlignWith::Mu);
        assert_eq!(AlignWith::for_pair(&bare, &foil), AlignWith::Mu);
    }

    /// Calibrated by its foil, a group moves with the foil onto the edge
    /// energy and keeps the E0 its settings give.
    #[test]
    fn a_group_calibrated_by_its_foil_moves_with_it() {
        let mut fixed = params();
        fixed.pre.e0 = Some(8980.0);
        let mut g = with_foil(8980.0, 8990.0);
        normalize(&mut g, &fixed.pre).unwrap();
        g.reduced_with = Some(fixed.clone());
        let (_, found) = AlignWith::Reference.edge(&g).unwrap();
        calibrate_group(&mut g, found, 8979.0, AlignWith::Reference, &params()).unwrap();
        assert!((g.energy_shift - (8979.0 - found)).abs() < 1e-12);
        assert_eq!(g.e0, Some(8980.0));
        let (_, now) = AlignWith::Reference.edge(&g).unwrap();
        assert!((now - 8979.0).abs() < 1e-9, "{now}");
        assert_eq!(g.reference.as_ref().unwrap().e0, Some(8979.0));
    }

    /// A group never computed holds the E0 a calibration gives it, for the
    /// next tool, and stays uncomputed; a change of its data type keeps it.
    #[test]
    fn a_group_never_computed_keeps_its_calibrated_e0() {
        let mut g = edge();
        calibrate_group(&mut g, 8980.0, 8979.0, AlignWith::Mu, &params()).unwrap();
        assert!(g.norm.is_none());
        assert_eq!(g.settings(&params()).pre.e0, Some(8979.0));
        let xanes = crate::xasdata::DataType::Xanes;
        crate::xasdata::process::change_data_type(&mut g, xanes, false, &params()).unwrap();
        assert!(g.norm.is_none());
        assert_eq!(g.e0_or_setting(), Some(8979.0));
    }

    /// A calibrated group whose spectrum is then edited keeps, for the next
    /// tool, the E0 the calibration gave it.
    #[test]
    fn an_edit_keeps_the_e0_a_calibration_gave() {
        let mut g = edge();
        normalize(&mut g, &params().pre).unwrap();
        g.reduced_with = Some(params());
        let found = g.e0.unwrap();
        calibrate_group(&mut g, found, 8979.0, AlignWith::Mu, &params()).unwrap();
        assert_eq!(crate::xasdata::deglitch_point(&mut g, 8900.0).unwrap(), 1);
        assert!(g.norm.is_none());
        assert_eq!(g.settings(&params()).pre.e0, Some(8979.0));
        assert_eq!(g.e0_or_find().unwrap(), 8979.0);
    }

    /// The tools' E0 is the one the group has or holds, else the one found.
    #[test]
    fn the_tools_e0_is_held_else_found() {
        let mut g = edge();
        let found = crate::xasproc::find_e0(&g.energy, &g.mu).unwrap();
        assert_eq!(g.e0_or_find().unwrap(), found);
        calibrate_group(&mut g, found, 8979.0, AlignWith::Mu, &params()).unwrap();
        assert_eq!(g.e0_or_find().unwrap(), 8979.0);
    }

    /// An alignment or a calibration leaves the shift to 0.001 eV, as Athena
    /// writes it, and the shift's uncertainty as it was found.
    #[test]
    fn a_shift_is_kept_as_athena_writes_it() {
        let mut g = edge();
        g.energy_shift = 0.5;
        let before = g.energy[0];
        apply_alignment(&mut g, 1.23456, Some(0.0123456), &params()).unwrap();
        assert_eq!(
            (g.energy_shift, g.energy_shift_error),
            (1.735, Some(0.0123456))
        );
        assert!((g.energy[0] - before - 1.235).abs() < 1e-9);
        calibrate_group(&mut g, 8980.0, 8979.1234, AlignWith::Mu, &params()).unwrap();
        assert_eq!(g.energy_shift, 0.858);
    }

    /// A foil's E0 setting is its edge, as Athena reads a reference record's
    /// E0; a shift of its group leaves it where it is.
    #[test]
    fn a_foil_with_an_e0_has_its_edge_there() {
        let mut g = with_foil(8980.0, 8990.0);
        g.reference.as_mut().unwrap().e0 = Some(8992.5);
        assert_eq!(AlignWith::Reference.edge(&g).unwrap().1, 8992.5);
        shift_group(&mut g, 2.0, None, &params()).unwrap();
        assert_eq!(AlignWith::Reference.edge(&g).unwrap().1, 8992.5);
    }
}
