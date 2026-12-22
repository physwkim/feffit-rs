//! How a report or a field writes a number: as its layout has it, a text with
//! so many decimals, while that shows two digits, else to the fourth digit; a
//! value and its error to the same place. One that is not finite says so.

/// The power of ten of the first digit of `v`.
fn magnitude(v: f64) -> i32 {
    let text = format!("{v:e}");
    let power = text.split_once('e').and_then(|(_, p)| p.parse().ok());
    power.unwrap_or(0)
}

/// `v`, which the user or a file gave, as `layout` has it, or to its last
/// digit, the tenth at most, where the layout cuts it off.
pub fn given(v: f64, layout: String) -> String {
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

/// `v`, which a fit found to `err`, as `layout` has it while two digits show
/// of the smaller of the two, else to its fourth.
pub fn found(v: f64, err: f64, layout: String) -> String {
    let decimals = layout.split_once('.').map_or(0, |(_, d)| d.len()) as i32;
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

/// A fit's value and its error, laid out with `decimals`. A value without an
/// error follows from what the fit was given; one whose error the fit does not
/// give, `None`, has a dash for it.
pub fn value_and_error(v: f64, err: impl Into<Option<f64>>, decimals: u8) -> (String, String) {
    let (layout, err) = (fixed(v, decimals), err.into());
    let value = if err == Some(0.0) {
        given(v, layout)
    } else {
        found(v, err.unwrap_or(v), layout)
    };
    (value, statistic(err, decimals))
}

/// A number that has no error, laid out with `decimals`, or a dash for one the
/// fit does not give.
pub fn statistic(v: impl Into<Option<f64>>, decimals: u8) -> String {
    let told = |v| found(v, v, fixed(v, decimals));
    v.into().map_or("—".to_owned(), told)
}

fn fixed(v: f64, decimals: u8) -> String {
    format!("{v:.*}", usize::from(decimals))
}
