//! A number leaves its layout where that would lose its digits.

use feffit::digits::{found, given, statistic, value_and_error};

#[test]
fn a_value_and_its_error_are_told_to_the_same_place() {
    for (v, err, told) in [
        // Given: to its last digit, the tenth at most.
        (12.0, 0.0, "12.000000 ± 0.000000"),
        (1e-6, 0.0, "0.000001 ± 0.000000"),
        (-1.2e-6, 0.0, "-1.2e-6 ± 0.000000"),
        (0.00123456789, 0.0, "0.00123456789 ± 0.000000"),
        (0.1 + 0.2, 0.0, "0.300000 ± 0.000000"),
        (2.0 / 3.0, 0.0, "0.6666666667 ± 0.000000"),
        (12345.678901234, 0.0, "12345.678901 ± 0.000000"),
        // Found: two digits of it and of its error show, or four do.
        (1.04e-5, 1.04e-5, "0.000010 ± 0.000010"),
        (9.4e-6, 0.5, "9.400e-6 ± 0.500000"),
        (0.934521876, 9.4e-6, "0.934521876 ± 9.400e-6"),
        (3.4219e-5, 1.234e-7, "3.42190e-5 ± 1.234e-7"),
        (12345.678901234, 1e-9, "12345.678901 ± 1.000e-9"),
        (0.0, 1e-9, "0.000000 ± 1.000e-9"),
        (3.4219e-7, f64::NAN, "3.422e-7 ± NaN"),
        (f64::NAN, f64::NAN, "NaN ± NaN"),
        (1e-310, 1e-9, "1.000e-310 ± 1.000e-9"),
    ] {
        let (v, err) = value_and_error(v, err, 6);
        assert_eq!(format!("{v} ± {err}"), told);
    }
}

/// The layout of a field is its toolkit's, of any number of decimals.
#[test]
fn a_number_keeps_the_layout_that_shows_it() {
    for (v, layout, as_given, as_found) in [
        (3.0, "3", "3", "3"),
        (2.5, "2.50", "2.50", "2.50"),
        (0.0, "0.0", "0.0", "0.0"),
        (0.0014, "0.001", "0.0014", "0.001400"),
        (-3.2e-7, "-0.0", "-3.2e-7", "-3.200e-7"),
        (0.123456, "0.123", "0.123456", "0.123"),
        (f64::INFINITY, "inf", "inf", "inf"),
        (f64::NAN, "NaN", "NaN", "NaN"),
    ] {
        assert_eq!(given(v, layout.to_owned()), as_given);
        assert_eq!(found(v, v, layout.to_owned()), as_found);
    }
}

#[test]
fn no_number_of_decimals_is_too_many() {
    for v in [0.0, 1.5, f64::MIN_POSITIVE, f64::MAX, f64::NAN] {
        for decimals in [0, u8::MAX] {
            let told: f64 = statistic(v, decimals).parse().unwrap();
            assert!(
                told == v || v.is_nan() || (told / v - 1.0).abs() < 0.5,
                "{v:e}: {told:e}"
            );
        }
    }
}
