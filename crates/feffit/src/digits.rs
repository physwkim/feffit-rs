//! How a report writes its numbers: with fixed decimals while those show two
//! digits, else to the fourth digit; a value and its error to the same place.

/// The power of ten of the first digit of `v`.
fn magnitude(v: f64) -> i32 {
    let text = format!("{v:e}");
    let power = text.split_once('e').and_then(|(_, p)| p.parse().ok());
    power.unwrap_or(0)
}

/// `v`, which the fit was given, with `decimals`, or to its last digit, the
/// tenth at most, where those cut it off.
fn given(v: f64, decimals: usize) -> String {
    let layout = format!("{v:.decimals$}");
    let holds = |x: f64| (x - v).abs() <= v.abs() * 1e-10;
    if !v.is_finite() || layout.parse().is_ok_and(holds) {
        return layout;
    }
    let v: f64 = format!("{v:.9e}").parse().unwrap_or(v);
    if v.abs() < 1e-4 {
        format!("{v:e}")
    } else {
        v.to_string()
    }
}

/// `v`, found to `err`, with `decimals` while two digits show of the smaller
/// of the two, else to its fourth.
fn found(v: f64, err: f64, decimals: usize) -> String {
    let layout = format!("{v:.decimals$}");
    let decimals = decimals as i32;
    let told = [v, err].into_iter().filter(|x| x.is_finite() && *x != 0.0);
    let Some(first) = told.map(magnitude).min() else {
        return layout;
    };
    if !v.is_finite() || decimals > -first || layout.parse() == Ok(v) {
        return layout;
    }
    let decimals = (3 - first).min(9 - magnitude(v)).max(decimals);
    if v.abs() < 1e-4 {
        format!("{v:.*e}", (decimals + magnitude(v)) as usize)
    } else {
        format!("{v:.*}", decimals as usize)
    }
}

/// A fit's value and its error. A value without an error follows from what
/// the fit was given, and is told whole.
pub(crate) fn value_and_error(v: f64, err: f64, decimals: usize) -> (String, String) {
    let value = if err == 0.0 {
        given(v, decimals)
    } else {
        found(v, err, decimals)
    };
    (value, statistic(err, decimals))
}

/// A number of the fit that has no error.
pub(crate) fn statistic(v: f64, decimals: usize) -> String {
    found(v, v, decimals)
}
