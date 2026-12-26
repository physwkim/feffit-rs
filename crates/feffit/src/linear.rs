//! The value of a curve between two of its points, by `numpy.interp`'s rule.
//! `scipy.interpolate.interp1d(kind='linear')`, and so larch's `interp1d` and
//! `interp`, hand their linear case to it.

/// What a curve is worth beyond its ends.
#[derive(Clone, Copy)]
pub(crate) enum Outside {
    /// The end point's value.
    Held,
    Fill(f64),
    /// On the line through the two end points; their mean if they are at one x.
    Line,
}

/// `y` at `xq`, of a curve whose `x` ascends: at a point that point's own
/// value, whatever its neighbours', and of several at one x the last one's;
/// NaN at a NaN `xq`, also of a single point, where numpy gives its value.
/// Where numpy raises, of arrays of unequal length the points both have are
/// used, and of none the value is NaN.
#[inline]
pub(crate) fn interp(xq: f64, x: &[f64], y: &[f64], outside: Outside) -> f64 {
    let n = x.len().min(y.len());
    let (x, y) = (&x[..n], &y[..n]);
    let above = x.partition_point(|&v| v <= xq);
    if above == 0 && (n == 0 || xq.is_nan()) {
        return f64::NAN;
    }
    if above == 0 || above == n && xq != x[n - 1] {
        let (end, i) = if above == 0 {
            (0, 0)
        } else {
            (n - 1, n.saturating_sub(2))
        };
        let j = (i + 1).min(n - 1);
        return match outside {
            Outside::Held => y[end],
            Outside::Fill(v) => v,
            Outside::Line if x[i] == x[j] => 0.5 * (y[i] + y[j]),
            Outside::Line => line([x[i], x[j]], [y[i], y[j]], xq),
        };
    }
    let i = above - 1;
    if x[i] == xq {
        return y[i];
    }
    line([x[i], x[i + 1]], [y[i], y[i + 1]], xq)
}

/// larch's `interp(x, y, xnew, kind='linear', fill_value=fill)` for an
/// ascending `x`: beyond the ends along the line through the two end points
/// when `xnew` ascends too, and otherwise `fill`. Beyond two end points at one
/// energy it is their mean, as larch's fit of a line gives.
pub(crate) fn interp_extrapolated(x: &[f64], y: &[f64], xnew: &[f64], fill: f64) -> Vec<f64> {
    let outside = if xnew.windows(2).all(|w| w[1] >= w[0]) {
        Outside::Line
    } else {
        Outside::Fill(fill)
    };
    xnew.iter().map(|&v| interp(v, x, y, outside)).collect()
}

/// numpy's order of operations, which decides the last bit; from the second
/// point where the first gives NaN, as it does for an infinite value.
#[inline]
fn line([x0, x1]: [f64; 2], [y0, y1]: [f64; 2], xq: f64) -> f64 {
    let slope = (y1 - y0) / (x1 - x0);
    let v = slope * (xq - x0) + y0;
    if !v.is_nan() {
        return v;
    }
    let v = slope * (xq - x1) + y1;
    if v.is_nan() && y0 == y1 { y0 } else { v }
}

#[cfg(test)]
mod tests {
    use super::{Outside, interp, interp_extrapolated};

    #[test]
    fn beyond_the_ends_the_caller_says_what_a_curve_is_worth() {
        let (x, y) = ([1.0, 2.0, 4.0], [5.0, 7.0, 3.0]);
        let at = |outside| [0.0, 1.0, 3.0, 4.0, 5.0].map(|q| interp(q, &x, &y, outside));
        assert_eq!(at(Outside::Held), [5.0, 5.0, 5.0, 3.0, 3.0]);
        assert_eq!(at(Outside::Fill(9.0)), [9.0, 5.0, 5.0, 3.0, 9.0]);
        assert_eq!(at(Outside::Line), [3.0, 5.0, 5.0, 3.0, 1.0]);
    }

    #[test]
    fn a_curve_of_one_point_or_none_has_a_value_everywhere_or_nowhere() {
        for outside in [Outside::Held, Outside::Fill(4.0), Outside::Line] {
            let beyond = if let Outside::Fill(v) = outside {
                v
            } else {
                2.0
            };
            assert_eq!(interp(0.0, &[1.0], &[2.0], outside), beyond);
            assert_eq!(interp(1.0, &[1.0], &[2.0], outside), 2.0);
            assert_eq!(interp(3.0, &[1.0], &[2.0], outside), beyond);
            assert!(interp(1.0, &[], &[], outside).is_nan());
            assert!(interp(f64::NAN, &[1.0], &[2.0], outside).is_nan());
        }
    }

    /// The values larch's interp gives for the same points (larch 2026.3).
    #[test]
    fn interpolates_as_larch_does_and_extends_the_end_lines() {
        let x = [1.0, 2.0, 3.0, 4.0];
        let y = [1.0, 3.0, 4.0, 8.0];
        let out = interp_extrapolated(&x, &y, &[0.0, 0.5, 2.5, 4.0, 5.0, 6.0], 0.0);
        assert_eq!(out, vec![-1.0, 0.0, 3.5, 8.0, 12.0, 16.0]);
        assert_eq!(
            interp_extrapolated(&x, &y, &[6.0, 2.5], 0.0),
            vec![0.0, 3.5]
        );
        let last = interp_extrapolated(
            &[1.0, 2.0, 3.0, 4.0, 4.0],
            &[1.0, 3.0, 4.0, 8.0, 9.0],
            &[2.5, 4.0, 5.0, 6.0],
            0.0,
        );
        assert_eq!(last, vec![3.5, 9.0, 8.5, 8.5]);
        let first = interp_extrapolated(
            &[1.0, 1.0, 2.0, 3.0],
            &[1.0, 2.0, 3.0, 4.0],
            &[-1.0, 0.0, 1.0, 2.5],
            0.0,
        );
        assert_eq!(first, vec![1.5, 1.5, 2.0, 3.5]);
    }
}
