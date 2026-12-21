//! Athena's ways of setting a group's E0 (Demeter `Data/E0.pm` `e0`, the E0
//! menus of Athena's main window and its Group menu).

use super::{ProcessError, with_e0};
use crate::xasdata::XasGroup;
use crate::xasdata::athena::Stages;
use crate::xasdata::batch::ReduceParams;
use crate::xasdata::reduce::normalize;
use crate::xasproc::find_e0;
use crate::xasproc::mathutils::dmude;

/// How E0 is set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum E0Method {
    /// larch's `find_e0`, Athena's default, on the group's own, shifted
    /// energies. Demeter's runs on the unshifted energies (`e0_ifeffit`); with
    /// no shift the two are the same.
    Default,
    /// This energy: the absorber's tabulated edge, which the caller looks up
    /// (for a group read from Athena, that of its [`recorded_edge`]).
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

/// The E0 `method` gives for `g`, a group of μ(E) computed with `params`.
/// The methods that start from an E0 start from the group's, else larch's.
pub fn e0_by(g: &XasGroup, method: E0Method, params: &ReduceParams) -> Result<f64, ProcessError> {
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
    let current = || match g.e0_or_setting() {
        Some(e0) => Ok(e0),
        None => find_e0(&g.energy, &g.mu).map_err(reduce),
    };
    let normalized_at = |e0: f64| {
        let mut n = g.clone();
        normalize(&mut n, &with_e0(params.clone(), Some(e0)).pre).map_err(reduce)?;
        Ok::<_, ProcessError>(n)
    };
    match method {
        E0Method::Default => find_e0(&g.energy, &g.mu).map_err(reduce),
        E0Method::Tabulated(e0) => Ok(e0),
        E0Method::Fraction(fraction) => {
            let fraction = if fraction <= 0.0 {
                0.5
            } else {
                fraction.min(1.0)
            };
            let mut e0 = current()?;
            for _ in 0..FRACTION_ROUNDS {
                let n = normalized_at(e0)?;
                let next = fraction_point(&n, fraction)
                    .ok_or_else(|| fail("point at that fraction of the edge step"))?;
                let done = (next - e0).abs() <= CONVERGED;
                e0 = next;
                if done {
                    break;
                }
            }
            Ok(e0)
        }
        E0Method::ZeroCrossing => zero_crossing(&g.energy, &g.mu, current()?)
            .ok_or_else(|| fail("zero crossing of the second derivative")),
        E0Method::WhiteLine => super::whiteline::white_line_of(&normalized_at(current()?)?),
    }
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
/// between the points about it.
fn zero_crossing(energy: &[f64], mu: &[f64], e0: f64) -> Option<f64> {
    let second = dmude(&dmude(mu, energy), energy);
    // Demeter's count, past an energy that is not a number.
    let at = energy.iter().position(|&e| e > e0).unwrap_or(energy.len());
    let s0 = *second.get(at)?;
    if s0 == 0.0 {
        return None;
    }
    let crossing = |above: usize, below: usize| {
        let (sa, sb) = (second[above], second[below]);
        Some(energy[below] - sb / (sa - sb) * (energy[above] - energy[below]))
            .filter(|e| e.is_finite())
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
    None
}

/// The absorber and edge `g`'s Athena record names (`bkg_z`, `fft_edge`), as
/// Athena looks up its tabulated E0.
pub fn recorded_edge(g: &XasGroup) -> Option<(String, String)> {
    let args = &g.athena.as_ref()?.args;
    let arg = |key: &str| args.iter().find(|(k, _)| k == key)?.1.as_str();
    Some((arg("bkg_z")?.to_owned(), arg("fft_edge")?.to_uppercase()))
}

/// Set `g`'s E0 by `method` and compute it again with that E0 and its
/// settings (else `fallback`'s), as Athena normalizes a group again once its
/// E0 is set. Returns the E0 the group has then, larch's own where the one
/// set lies outside the data; on failure `g` is left as it was.
pub fn set_e0(
    g: &mut XasGroup,
    method: E0Method,
    fallback: &ReduceParams,
) -> Result<f64, ProcessError> {
    let params = g.settings(fallback).into_owned();
    let e0 = e0_by(g, method, &params)?;
    let mut out = g.clone();
    Stages::Background
        .run(&mut out, &with_e0(params, Some(e0)))
        .map_err(|error| ProcessError::Reduce {
            label: g.label.clone(),
            error,
        })?;
    let e0 = out.e0.unwrap_or(e0);
    *g = out;
    Ok(e0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xasdata::athena::{AthenaArgs, PerlValue};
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
        let e = zero_crossing(&energy, &mu, 8980.0).unwrap();
        assert!((e - 8980.0).abs() < 1.0, "{e}");
    }

    /// An arctan step turns at its centre, between two points of the grid.
    #[test]
    fn the_second_derivative_crosses_zero_where_the_step_turns() {
        let energy: Vec<f64> = (0..400).map(|i| 8900.0 + 0.5 * i as f64).collect();
        let mu = step(&energy, 8980.25);
        for start in [8975.0, 8980.0, 8986.0] {
            let e0 = zero_crossing(&energy, &mu, start).unwrap();
            assert!((e0 - 8980.25).abs() < 1e-9, "from {start}: {e0}");
        }
        assert_eq!(zero_crossing(&energy, &vec![1.0; 400], 8980.0), None);
    }

    /// Set, E0 holds and every stage is computed with it; a fraction out of
    /// 0..1 is taken as Demeter takes it.
    #[test]
    fn a_set_e0_is_the_groups_and_computed_with() {
        let energy: Vec<f64> = (0..900).map(|i| 8800.0 + 1.0 * i as f64).collect();
        let mu = step(&energy, 8980.0);
        let mut g = XasGroup::from_mu("step", energy, mu);
        let p = params();
        let e0 = set_e0(&mut g, E0Method::Tabulated(8979.0), &p).unwrap();
        assert_eq!(e0, 8979.0);
        assert_eq!(g.e0, Some(8979.0));
        let with = g.reduced_with.as_ref().unwrap();
        assert_eq!((with.pre.e0, with.autobk.ek0), (Some(8979.0), Some(8979.0)));
        assert!(g.chi.is_some());

        let by = |m| e0_by(&g, m, &p);
        let half = by(E0Method::Fraction(0.5)).unwrap();
        assert!((half - 8980.0).abs() < 0.5, "{half}");
        assert_eq!(by(E0Method::Fraction(-1.0)), Ok(half));
        assert_eq!(by(E0Method::Fraction(2.0)), by(E0Method::Fraction(1.0)));

        let mut short = XasGroup::from_mu("short", vec![1.0, 2.0], vec![0.0, 1.0]);
        assert!(set_e0(&mut short, E0Method::Default, &p).is_err());
        assert_eq!(short.e0, None);
    }

    #[test]
    fn the_recorded_edge_is_the_records_absorber_and_edge() {
        let mut g = XasGroup::default();
        assert_eq!(recorded_edge(&g), None);
        let s = |v: &str| PerlValue::Str(v.to_owned());
        g.athena = Some(AthenaArgs {
            key: "a".to_owned(),
            args: vec![
                ("bkg_z".to_owned(), s("Mn")),
                ("fft_edge".to_owned(), s("l3")),
            ],
            ..Default::default()
        });
        assert_eq!(recorded_edge(&g), Some(("Mn".to_owned(), "L3".to_owned())));
    }
}
