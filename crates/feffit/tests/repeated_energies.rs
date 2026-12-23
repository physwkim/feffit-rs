//! A scan that measured an energy more than once.

use feffit::xasdata::process::align::{ALIGN_RANGE, AlignFit, Alignment, Spectrum, align_spectra};
use feffit::xasdata::process::e0::{E0Method, e0_by};
use feffit::xasdata::{ReduceParams, XasGroup};

const E0: f64 = 8980.0;

/// An edge at [`E0`], every 0.5 eV from `from` to `to` about it, and measured
/// again at each energy of `again`, μ(E) being that much more each time.
fn scan(from: f64, to: f64, again: &[(f64, &[f64])]) -> (Vec<f64>, Vec<f64>) {
    let points = (0..=((to - from) * 2.0) as usize).flat_map(|i| {
        let e = from + 0.5 * i as f64;
        let mu = 0.7 + ((e + 0.1) / 2.0).atan() / std::f64::consts::PI;
        let more = again.iter().filter(move |(at, _)| *at == e);
        let more = more.flat_map(|(_, more)| more.iter());
        std::iter::once((E0 + e, mu)).chain(more.map(move |d| (E0 + e, mu + d)))
    });
    points.unzip()
}

/// The second and later readings of an energy measured `times`.
fn readings(times: usize) -> &'static [f64] {
    &[1e-4, 3e-4, 2e-4][..times - 1]
}

fn align(
    (e, mu): &(Vec<f64>, Vec<f64>),
    (de, dmu): &(Vec<f64>, Vec<f64>),
    smooth: bool,
) -> Result<Alignment, String> {
    let of = |energy, mu| Spectrum { energy, mu, e0: E0 };
    let range = ALIGN_RANGE;
    let fit = AlignFit { range, smooth };
    align_spectra(of(e, mu), of(de, dmu), &fit).map_err(|e| e.to_string())
}

/// Smoothed, a refused alignment named the energy the window about the
/// repeated one begins at, up to 7 eV off.
#[test]
fn an_alignment_names_the_energy_its_standard_measured_over_again() {
    let plain = scan(-60.0, 90.0, &[]);
    for smooth in [true, false] {
        for at in [-19.5, -7.0, -0.5, 0.0, 0.5, 30.0, 49.5] {
            for times in 2..=4 {
                let repeated = scan(-60.0, 90.0, &[(at, readings(times))]);
                let as_data = align(&plain, &repeated, smooth).unwrap();
                assert!(as_data.shift.abs() < 0.02, "{at} {times}: {as_data:?}");
                let as_standard = align(&repeated, &plain, smooth);
                if times == 2 {
                    let shift = as_standard.unwrap().shift;
                    assert!(shift.abs() < 0.02, "{at}: {shift}");
                } else {
                    let why = format!(
                        "the standard has no derivative at {} eV, measured {times} times",
                        E0 + at
                    );
                    assert_eq!(as_standard, Err(why), "smooth {smooth}");
                }
            }
        }
    }
}

/// The range begins 20 eV below E0 and the smoothing reads 15 points on.
#[test]
fn an_alignment_reads_a_standard_as_far_as_its_smoothing() {
    let plain = scan(-60.0, 90.0, &[]);
    let refused = |at: f64, smooth| {
        let repeated = scan(-60.0, 90.0, &[(at, readings(3))]);
        let why = align(&repeated, &plain, smooth).err()?;
        let named = format!("at {} eV, measured 3 times", E0 + at);
        assert!(why.contains(&named), "{at}: {why}");
        Some(())
    };
    assert_eq!(refused(-27.0, true), Some(()));
    assert_eq!(refused(-27.5, true), None);
    assert_eq!(refused(-19.5, false), Some(()));
    assert_eq!(refused(-20.0, false), None);
}

/// With no point beyond it, an energy measured twice has no derivative
/// either: at an end of the standard, or where the data begin or end.
#[test]
fn an_alignment_names_an_end_measured_twice() {
    let twice = |at| scan(-60.0, 90.0, &[(at, readings(2))]);
    let short = |from, to, at| scan(from, to, &[(at, readings(2))]);
    let plain = scan(-60.0, 90.0, &[]);
    for smooth in [true, false] {
        for (standard, data, at, end) in [
            (short(-15.0, 90.0, -15.0), &plain, -15.0, "first"),
            (twice(-15.0), &scan(-15.0, 90.0, &[]), -15.0, "first"),
            (twice(40.0), &scan(-60.0, 40.0, &[]), 40.0, "last"),
        ] {
            let why = format!(
                "the standard has no derivative at {} eV, the {end} energy used, measured twice",
                E0 + at
            );
            assert_eq!(align(&standard, data, smooth), Err(why), "smooth {smooth}");
        }
    }
    // The last point of a standard shorter than the range is read smoothed only.
    let standard = short(-60.0, 40.0, 40.0);
    let why = "the standard has no derivative at 9020 eV, the last energy used, measured twice";
    assert_eq!(align(&standard, &plain, true), Err(why.to_owned()));
    assert!(align(&standard, &plain, false).is_ok());
}

/// Smoothed as not, the point named is beside the one without a μ.
#[test]
fn an_alignment_names_the_point_without_a_mu() {
    let plain = scan(-60.0, 90.0, &[]);
    let mut missing = plain.clone();
    let row = missing.0.iter().position(|e| *e == E0 + 5.0).unwrap();
    missing.1[row] = f64::NAN;
    for smooth in [true, false] {
        for (standard, data, name) in [(&missing, &plain, "standard"), (&plain, &missing, "data")] {
            let why = align(standard, data, smooth).unwrap_err();
            let named = format!("the derivative of the {name} at energy {} must", E0 + 4.5);
            assert!(why.starts_with(&named), "smooth {smooth}: {why}");
        }
    }
}

/// The zero crossing nearest `e0` eV from the edge in a scan of `again`.
fn crossing(again: &[(f64, &[f64])], e0: f64) -> Result<f64, String> {
    let (energy, mu) = scan(-60.0, 90.0, again);
    let mut g = XasGroup::from_mu("scan", energy, mu);
    g.e0 = Some(E0 + e0);
    let found = e0_by(&g, E0Method::ZeroCrossing, &ReduceParams::default());
    found.map(|by| by.e0).map_err(|e| e.to_string())
}

/// Looked for from 8 eV below the edge, the zero crossing was put at a
/// repeated energy 6 eV below it: beside one, the second derivative is
/// infinite, and of the other sign on one side.
#[test]
fn no_zero_crossing_is_taken_from_a_repeated_energy() {
    let edge = crossing(&[], 0.0).unwrap();
    assert!((edge - E0 + 0.1).abs() < 0.05, "{edge}");
    // From the point above the E0 it starts at, 0.5 eV above, either way.
    for (from, at) in [
        (0.0, 0.0),
        (0.0, 0.5),
        (0.0, -0.5),
        (-8.0, -6.0),
        (-8.0, -7.5),
        (8.0, 6.0),
    ] {
        for times in 2..=4 {
            for sign in [1.0, -1.0] {
                let more: Vec<f64> = readings(times).iter().map(|d| sign * d).collect();
                let found = crossing(&[(at, &more)], from);
                if times == 2 {
                    let found = found.unwrap();
                    assert!((found - edge).abs() < 0.6, "{from} {at} {sign}: {found}");
                } else {
                    let why = format!(
                        "it has no derivative at {} eV, measured {times} times",
                        E0 + at
                    );
                    assert_eq!(found, Err(why), "from {from}");
                }
            }
        }
    }
}

/// An energy the zero crossing is not read from leaves it as it is, though
/// the search goes past it.
#[test]
fn a_zero_crossing_away_from_a_repeated_energy_stands() {
    let edge = crossing(&[], 0.0).unwrap();
    for (from, at) in [
        (0.0, -2.5),
        (0.0, 2.5),
        (0.0, -60.0),
        (0.0, 90.0),
        (-8.0, 8.0),
    ] {
        for times in 2..=4 {
            assert_eq!(crossing(&[(at, readings(times))], from), Ok(edge), "{at}");
        }
    }
    for times in 2..=4 {
        let same = &[0.0; 3][..times - 1];
        assert_eq!(crossing(&[(-6.0, same)], -8.0), Ok(edge));
    }
}

/// Beside the point the search starts at, it matters which side of the repeated
/// energy turns: it hides nothing, or stands in for the crossing.
#[test]
fn a_repeated_energy_the_search_meets_first_is_named_where_it_turns() {
    let edge = crossing(&[], 0.0).unwrap();
    let falling = crossing(&[(1.0, &[-1e-4, -3e-4])], 0.0).unwrap();
    assert!((falling - edge).abs() < 0.01, "{falling}");
    let rising = crossing(&[(1.0, &[1e-4, 3e-4])], 0.0);
    let why = "it has no derivative at 8981 eV, measured 3 times";
    assert_eq!(rising, Err(why.to_owned()));
}

/// At the first energy of a scan two readings are enough.
#[test]
fn a_zero_crossing_beside_a_first_energy_measured_twice_is_refused() {
    let (energy, mu) = scan(-0.5, 90.0, &[(-0.5, readings(2))]);
    let mut g = XasGroup::from_mu("scan", energy, mu);
    g.e0 = Some(E0 - 0.5);
    let found = e0_by(&g, E0Method::ZeroCrossing, &ReduceParams::default());
    assert_eq!(
        found.map_err(|e| e.to_string()),
        Err("it has no derivative at 8979.5 eV, the first energy used, measured twice".to_owned())
    );
}
