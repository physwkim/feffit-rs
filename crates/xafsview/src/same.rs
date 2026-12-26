//! Whether numbers are still what they were. A missing value is NaN, which `==`
//! takes for a change however often it is compared with itself.

/// `a == b`, or both are missing.
pub fn same_value(a: f64, b: f64) -> bool {
    a == b || (a.is_nan() && b.is_nan())
}

/// [`same_value`] over two whole lists.
pub fn same_values(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(&a, &b)| same_value(a, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_value_is_the_same_only_as_a_missing_one() {
        const NAN: f64 = f64::NAN;
        assert!(same_values(&[1.0, NAN, 0.0], &[1.0, -NAN, -0.0]));
        assert!(same_values(&[], &[]));
        for (a, b) in [
            (&[1.0, NAN][..], &[1.0, 2.0][..]),
            (&[1.0, 2.0], &[1.0, NAN]),
            (&[NAN, 2.0], &[NAN, 3.0]),
            (&[1.0, NAN], &[1.0]),
            (&[NAN], &[f64::INFINITY]),
        ] {
            assert!(!same_values(a, b), "{a:?} {b:?}");
        }
    }
}
