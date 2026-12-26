//! `interp_linear` against numpy's own values, bit for bit
//! (`scripts/ref_interp.py`).

use feffit::{feffdat, xasproc::mathutils};

#[test]
fn a_curve_is_read_between_its_points_as_numpy_reads_it() {
    let text = include_str!("data/ref_interp.txt");
    let rows: Vec<Vec<f64>> = text
        .lines()
        .map(|l| l.split(' ').map(|v| v.parse().unwrap()).collect())
        .collect();
    assert_eq!(rows.len(), 200);
    let same = |a: f64, b: f64| a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan();
    let mut wrong = Vec::new();
    for case in rows.chunks(4) {
        let [x, y, queries, values] = case else {
            panic!("a case is four lines");
        };
        assert_eq!(queries.len(), values.len());
        let many = mathutils::interp_linear(queries, x, y);
        for ((&q, &numpy), &many) in queries.iter().zip(values).zip(&many) {
            for (name, got) in [
                ("feffdat", feffdat::interp_linear(q, x, y)),
                ("mathutils", many),
            ] {
                if !same(got, numpy) {
                    wrong.push(format!("{name} at {q} of {x:?}: {got}, numpy {numpy}"));
                }
            }
        }
    }
    let shown = wrong[..wrong.len().min(5)].join("\n");
    assert!(wrong.is_empty(), "{} values differ:\n{shown}", wrong.len());
}
