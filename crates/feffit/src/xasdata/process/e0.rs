//! Athena's ways of setting a group's E0 (Demeter `Data/E0.pm` `e0`, the E0
//! menus of Athena's main window and its Group menu).

use super::align::AlignWith;
use super::{NoSlope, ProcessError, change_whole, with_e0};
use crate::number;
use crate::xasdata::XasGroup;
use crate::xasdata::athena::{Stages, foil_group, settings_e0};
use crate::xasdata::batch::ReduceParams;
use crate::xasdata::reduce::normalize;
use crate::xasproc::e0::resolve_e0;
use crate::xasproc::mathutils::{dmude, nudge_repeats};
use crate::xasproc::{ReduceError, Region, energy_rows, find_e0};

/// How E0 is set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum E0Method {
    /// larch's `find_e0`, Athena's default, on the group's own, shifted
    /// energies. Demeter's runs on the unshifted energies (`e0_ifeffit`); with
    /// no shift the two are the same.
    Default,
    /// This energy: the absorber's tabulated edge, which the caller looks up
    /// (for a group read from Athena or made of one, that of its
    /// [`recorded_edge`]).
    Tabulated(f64),
    /// Where μ(E) less its pre-edge line reaches this fraction of the edge
    /// step; Demeter takes 0.5 for a fraction not above 0 and 1 above 1.
    Fraction(f64),
    /// The zero crossing of d²μ/dE² nearest the group's E0.
    ZeroCrossing,
    /// The white line's peak ([`white_line_of`](super::whiteline::white_line_of)).
    WhiteLine,
}

/// Demeter's `$EPSILON3`: the fraction method stops once E0 moves less.
const CONVERGED: f64 = 1e-3;
/// Demeter normalizes at most this many times for the fraction method.
const FRACTION_ROUNDS: usize = 5;

/// An E0 as a method gave it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct E0By {
    pub e0: f64,
    /// How far, in eV, the last normalization of [`E0Method::Fraction`] still
    /// moved it, when it had not settled by then.
    pub moved: Option<f64>,
}

impl E0By {
    fn settled(e0: f64) -> Self {
        Self { e0, moved: None }
    }

    /// That the E0 had not settled.
    pub fn note(&self) -> Option<String> {
        self.moved.map(|moved| {
            format!(
                "the E0 at that fraction of the edge step did not settle in \
                 {FRACTION_ROUNDS} normalizations: the last moved it by {moved:.2} eV"
            )
        })
    }
}

/// The E0 `method` gives for `g`, a group of μ(E) computed with `params`.
/// The methods that start from an E0 start from the group's, else larch's.
pub fn e0_by(g: &XasGroup, method: E0Method, params: &ReduceParams) -> Result<E0By, ProcessError> {
    let fail = |what: &'static str| ProcessError::Missing {
        label: g.label.clone(),
        what,
    };
    if g.energy.len() < 3 || g.mu.len() != g.energy.len() {
        return Err(fail("μ(E)"));
    }
    let reduce = |error| ProcessError::Reduce {
        label: g.label.clone(),
        error,
    };
    let current = || g.e0_or_find().map_err(reduce);
    let normalized_at = |e0: f64| {
        let mut n = g.clone();
        normalize(&mut n, &with_e0(params.clone(), Some(e0)).pre).map_err(reduce)?;
        Ok::<_, ProcessError>(n)
    };
    let e0 = match method {
        E0Method::Default => find_e0(&g.energy, &g.mu).map_err(reduce)?,
        E0Method::Tabulated(e0) => {
            number::size("the tabulated E0", e0)?;
            e0
        }
        E0Method::Fraction(fraction) => {
            number::end("the fraction of the edge step", fraction)?;
            let fraction = if fraction <= 0.0 {
                0.5
            } else {
                fraction.min(1.0)
            };
            let (mut e0, mut moved) = (current()?, 0.0);
            for _ in 0..FRACTION_ROUNDS {
                let n = normalized_at(e0)?;
                let next = fraction_point(&n, fraction)
                    .ok_or_else(|| fail("point at that fraction of the edge step"))?;
                moved = (next - e0).abs();
                e0 = next;
                if moved <= CONVERGED {
                    break;
                }
            }
            return Ok(E0By {
                e0,
                moved: (moved >= SAME).then_some(moved),
            });
        }
        E0Method::ZeroCrossing => zero_crossing(&g.energy, &g.mu, current()?)
            .map_err(|repeat| ProcessError::Invalid(format!("it has {repeat}")))?
            .ok_or_else(|| fail("zero crossing of the second derivative"))?,
        E0Method::WhiteLine => super::whiteline::white_line_of(&normalized_at(current()?)?)?,
    };
    Ok(E0By::settled(e0))
}

/// Where `n`'s μ(E) less its pre-edge line first reaches `fraction` of its
/// edge step, interpolated linearly.
fn fraction_point(n: &XasGroup, fraction: f64) -> Option<f64> {
    let line = n.pre_edge.as_deref()?;
    let level = fraction * n.edge_step?;
    let pre: Vec<f64> = n.mu.iter().zip(line).map(|(m, l)| m - l).collect();
    let i = pre.iter().position(|&p| p >= level)?;
    if i == 0 {
        return None;
    }
    let t = (level - pre[i - 1]) / (pre[i] - pre[i - 1]);
    Some(n.energy[i - 1] + t * (n.energy[i] - n.energy[i - 1])).filter(|e| e.is_finite())
}

/// The zero crossing of d²μ/dE² nearest the first point above `e0`, the
/// nearer side found first, above before below at equal distance; linear
/// between the points about it. Beside an energy without a derivative the
/// second one is infinite, of either sign whatever the edge does: a crossing
/// told by a point there, or by none in a scan with one, fails by that energy.
fn zero_crossing(energy: &[f64], mu: &[f64], e0: f64) -> Result<Option<f64>, NoSlope> {
    let second = dmude(&dmude(mu, energy), energy);
    let value = |row: usize| {
        let made_of = row.saturating_sub(1)..(row + 2).min(energy.len());
        NoSlope::find(energy, made_of).map_or(Ok(second[row]), Err)
    };
    // Demeter's count, past an energy that is not a number.
    let at = energy.iter().position(|&e| e > e0).unwrap_or(energy.len());
    if at == energy.len() {
        return Ok(None);
    }
    let s0 = value(at)?;
    if s0 == 0.0 {
        return Ok(None);
    }
    let crossing = |above: usize, below: usize| {
        let (sa, sb) = (value(above)?, value(below)?);
        let e = energy[below] - sb / (sa - sb) * (energy[above] - energy[below]);
        Ok(Some(e).filter(|e| e.is_finite()))
    };
    for i in 1..energy.len() {
        let up = at + i;
        let down = at.checked_sub(i);
        if up >= energy.len() && down.is_none() {
            break;
        }
        if up < energy.len() && second[up] / s0 < 0.0 {
            return crossing(up, up - 1);
        }
        if let Some(d) = down
            && second[d] / s0 < 0.0
        {
            return crossing(d + 1, d);
        }
    }
    NoSlope::find(energy, 0..energy.len()).map_or(Ok(None), Err)
}

/// The [absorber](XasGroup::absorber) and edge Athena looks `g`'s tabulated
/// E0 up by.
pub fn recorded_edge(g: &XasGroup) -> Option<(String, String)> {
    let (z, edge) = g.absorber.as_ref()?;
    Some((z.clone(), edge.to_uppercase()))
}

/// How close, in eV, an E0 is to the one a method gives when it is that one,
/// typed to two decimals.
const SAME: f64 = 0.01;
/// The least energy shift, in eV, an E0 from before it is told for: a point of
/// a scan. The E0s of one sample's scans differ by as much.
const LEAST_SHIFT: f64 = 0.5;

/// An E0 set for a group before an energy shift, which leaves it where it is.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct E0BeforeShift {
    /// The label of the group it was set for.
    pub of: String,
    /// Which of that group's spectra it is the E0 of.
    pub spectrum: AlignWith,
    pub e0: f64,
    /// The energy shift since, eV.
    pub shift: f64,
    /// Where the edge of that group is found after it, eV.
    pub found: f64,
}

impl E0BeforeShift {
    fn says(&self, whose: &str) -> String {
        let E0BeforeShift {
            of: _,
            spectrum: _,
            e0,
            shift,
            found,
        } = self;
        format!(
            "E0 {e0:.2} eV{whose} is from before its energy shift of {shift:.2} eV: \
             the edge is now found at {found:.2} eV"
        )
    }
}

fn set_e0_of(g: &XasGroup, spectrum: AlignWith) -> Option<f64> {
    match spectrum {
        AlignWith::Mu => settings_e0(g),
        AlignWith::Reference => g.reference.as_ref()?.e0,
    }
}

/// The E0 set for a spectrum of `g` when it is from before `g`'s energy shift:
/// when a method gives it on the energies before that shift and none does now.
/// How far it lies from the edge does not tell: a white line may lie as far
/// above it as a shift.
fn before_shift(g: &XasGroup, spectrum: AlignWith) -> Option<E0BeforeShift> {
    let set = set_e0_of(g, spectrum)?;
    let shift = g.energy_shift;
    if shift.abs() < LEAST_SHIFT {
        return None;
    }
    let foil;
    let g = match spectrum {
        AlignWith::Mu => g,
        AlignWith::Reference => {
            foil = foil_group(g, g.reference.as_ref()?, g.label.clone());
            &foil
        }
    };
    let fallback = ReduceParams::default();
    let params = g.settings(&fallback);
    let found = e0_by(g, E0Method::Default, &params).ok()?.e0;
    let mut at_edge = g.clone();
    at_edge.e0 = Some(found);
    let mut before = false;
    for method in [
        E0Method::Default,
        E0Method::Fraction(0.5),
        E0Method::ZeroCrossing,
        E0Method::WhiteLine,
    ] {
        let Ok(E0By { e0, .. }) = e0_by(&at_edge, method, &params) else {
            continue;
        };
        if (set - e0).abs() < SAME {
            return None;
        }
        before |= (set + shift - e0).abs() < SAME;
    }
    before.then(|| E0BeforeShift {
        of: g.label.clone(),
        spectrum,
        e0: set,
        shift,
        found,
    })
}

/// Those of [`XasGroup::e0_before_shift`] that are still the E0 set for this
/// spectrum of `g`, at its energies as they are now. The χ(k) of a group
/// without μ(E) stays the one it was made with.
fn taken(g: &XasGroup, spectrum: AlignWith) -> Vec<E0BeforeShift> {
    let set = set_e0_of(g, spectrum);
    let now = |t: &E0BeforeShift| E0BeforeShift {
        shift: t.shift + g.energy_shift,
        found: t.found + g.energy_shift,
        ..t.clone()
    };
    g.e0_before_shift
        .iter()
        .filter(|t| t.spectrum == spectrum && (g.mu.is_empty() || set == Some(t.e0)))
        .map(now)
        .filter(|t| t.shift.abs() >= LEAST_SHIFT)
        .collect()
}

/// The E0s from before an energy shift that this spectrum of `g` has, for a
/// group made of it to say: its own, else those it was made with.
pub(crate) fn left_behind(g: &XasGroup, spectrum: AlignWith) -> Vec<E0BeforeShift> {
    if spectrum == AlignWith::Mu && g.e0_outside().is_some() {
        return Vec::new();
    }
    before_shift(g, spectrum).map_or_else(|| taken(g, spectrum), |own| vec![own])
}

/// What is wrong with the E0 set for a spectrum of `g` when it is from before
/// an energy shift, and what to do about it: the Set E0 methods do not set a
/// foil's.
pub(crate) fn shift_note(g: &XasGroup, spectrum: AlignWith) -> Option<String> {
    let then = match spectrum {
        AlignWith::Mu => "set E0 again",
        AlignWith::Reference => "calibrate by the foil from there",
    };
    if let Some(own) = before_shift(g, spectrum) {
        return Some(format!("{}, {then}", own.says("")));
    }
    let (of, then) = if g.mu.is_empty() {
        ("of", "set it again there and make this χ(k) again")
    } else {
        ("taken from", then)
    };
    let taken: Vec<String> = taken(g, spectrum)
        .iter()
        .map(|t| t.says(&format!(", {of} {},", t.of)))
        .collect();
    (!taken.is_empty()).then(|| format!("{}, {then}", taken.join("; ")))
}

/// Fails where a computation of `g` would not take `e0`, which lies outside its
/// data, but put larch's own E0 in its place.
pub fn check_e0(g: &XasGroup, e0: f64) -> Result<(), ProcessError> {
    number::size("e0", e0)?;
    if g.mu.len() != g.energy.len() {
        return Err(ProcessError::Missing {
            label: g.label.clone(),
            what: "μ(E)",
        });
    }
    let (energy, mu) = if g.normalized {
        (g.energy.clone(), g.mu.clone())
    } else {
        let (rows, energy) = energy_rows(&g.energy, &g.mu);
        // The fit nudges them once more before it takes an E0.
        let mu = rows.iter().map(|&i| g.mu[i]).collect();
        (nudge_repeats(&energy), mu)
    };
    let n = energy.len();
    let error = if n < 3 {
        ReduceError::TooFewPoints {
            region: Region::Spectrum,
            need: 3,
            got: n,
        }
    } else if resolve_e0(&energy, &mu, Some(e0)) == Ok(e0) {
        return Ok(());
    } else {
        ReduceError::E0Outside {
            e0,
            from: energy[1],
            to: energy[n - 2],
        }
    };
    Err(ProcessError::Reduce {
        label: g.label.clone(),
        error,
    })
}

/// Set `g`'s E0 by `method` and compute it again with that E0 and its
/// settings (else `fallback`'s), as Athena normalizes a group again once its
/// E0 is set; one only normalized, as a spectrum no background can be fitted
/// to is, is normalized alone. Returns what the method gave; on failure, as of one
/// [outside the data](check_e0), `g` is left as it was.
pub fn set_e0(
    g: &mut XasGroup,
    method: E0Method,
    fallback: &ReduceParams,
) -> Result<E0By, ProcessError> {
    let params = g.settings(fallback).into_owned();
    let by = e0_by(g, method, &params)?;
    check_e0(g, by.e0)?;
    let params = with_e0(params, Some(by.e0));
    let stages = match Stages::of(g) {
        Stages::Normalize => Stages::Normalize,
        _ => Stages::Background,
    };
    change_whole(g, |g| stages.run(g, &params)).map_err(|error| ProcessError::Reduce {
        label: g.label.clone(),
        error,
    })?;
    Ok(by)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xasdata::reduce::{FtParams, XftrParams};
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
            .map(|e| 0.2 + 0.5 + ((e - at) / 2.0).atan() / std::f64::consts::PI)
            .collect()
    }

    /// The search starts past an energy that is not a number, as Demeter
    /// counts past it.
    #[test]
    fn the_crossing_is_found_past_an_energy_not_a_number() {
        let mut energy: Vec<f64> = (0..60).map(|i| 8950.0 + f64::from(i)).collect();
        let mu = step(&energy, 8980.0);
        energy[5] = f64::NAN;
        let e = zero_crossing(&energy, &mu, 8980.0).unwrap().unwrap();
        assert!((e - 8980.0).abs() < 1.0, "{e}");
    }

    /// An arctan step turns at its centre, between two points of the grid.
    #[test]
    fn the_second_derivative_crosses_zero_where_the_step_turns() {
        let energy: Vec<f64> = (0..400).map(|i| 8900.0 + 0.5 * i as f64).collect();
        let mu = step(&energy, 8980.25);
        for start in [8975.0, 8980.0, 8986.0] {
            let e0 = zero_crossing(&energy, &mu, start).unwrap().unwrap();
            assert!((e0 - 8980.25).abs() < 1e-9, "from {start}: {e0}");
        }
        assert_eq!(zero_crossing(&energy, &vec![1.0; 400], 8980.0), Ok(None));
    }

    /// Set, E0 holds and every stage is computed with it; a fraction out of
    /// 0..1 is taken as Demeter takes it.
    #[test]
    fn a_set_e0_is_the_groups_and_computed_with() {
        let energy: Vec<f64> = (0..900).map(|i| 8800.0 + 1.0 * i as f64).collect();
        let mu = step(&energy, 8980.0);
        let mut g = XasGroup::from_mu("step", energy, mu);
        let p = params();
        let by = set_e0(&mut g, E0Method::Tabulated(8979.0), &p).unwrap();
        assert_eq!(by, E0By::settled(8979.0));
        assert_eq!(g.e0, Some(8979.0));
        assert_eq!(g.reduced_with.as_ref().unwrap().pre.e0, Some(8979.0));
        assert!(g.chi.is_some());

        let by = |m| e0_by(&g, m, &p);
        let half = by(E0Method::Fraction(0.5)).unwrap();
        assert!((half.e0 - 8980.0).abs() < 0.5, "{half:?}");
        assert_eq!(by(E0Method::Fraction(-1.0)), Ok(half));
        assert_eq!(by(E0Method::Fraction(2.0)), by(E0Method::Fraction(1.0)));

        let mut short = XasGroup::from_mu("short", vec![1.0, 2.0], vec![0.0, 1.0]);
        assert!(set_e0(&mut short, E0Method::Default, &p).is_err());
        assert_eq!(short.e0, None);
    }
}
