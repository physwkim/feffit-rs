//! Serializers for the column-text data files XAFSView writes (`.chi`, `.dat`,
//! `.fit`, `.bkg`): a multi-line `#` provenance header, a `# column-names` line,
//! then numeric columns in the UWXAFS feffit/AUTOBK layout — Fortran `E13.7`
//! numbers and CRLF line endings, matching the reference files byte-for-byte in
//! *format* (the values themselves differ slightly because our FT engine is not
//! the UWXAFS one). Kept in one place so the on-disk single-fit writers
//! (`app.rs`) and the batch `(filename, content)` builder (`feffit_batch.rs`)
//! emit byte-identical files instead of drifting two copies of the format.
//!
//! The serializers take the provenance `header` (a CRLF-terminated block of `#`
//! lines) pre-built by [`provenance_header`]; the caller owns it because the
//! reduction parameters and the raw source header it embeds live on the
//! [`XasGroup`], not on the transform output.

use std::fs::File;
use std::io::{BufRead as _, BufReader, Read as _};

use feffit::digits::{given, statistic};
use feffit::xasdata::XasGroup;

/// `text`, such as a group's label or a file's name, for a line of a file: its
/// line breaks and other control characters as escapes.
pub(crate) fn one_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
            line.extend(c.escape_default());
        } else {
            line.push(c);
        }
    }
    line
}

const DATA: &str = "# data  : ";
const CHI_FROM: &str = "# chi: from ";

/// The first lines of [`provenance_header`]: the group and its source, by which
/// a file is known as this group's ([`crate::outputs::Owner::Group`]).
pub(crate) fn provenance_identity(g: &XasGroup) -> String {
    let label = one_line(&g.label);
    format!("{DATA}{label}\r\n{CHI_FROM}{}\r\n", source_of(g))
}

/// Whether a file begins with the [`provenance_identity`] of some group.
pub(crate) fn is_provenance(file: &File) -> bool {
    let mut lines = BufReader::new(file.take(1 << 16)).lines();
    [DATA, CHI_FROM].iter().all(|start| {
        let line = lines.next().and_then(Result::ok);
        line.is_some_and(|line| line.starts_with(start))
    })
}

/// The source a header names for `g`: the file it was read from, or what a tool
/// made it from.
pub(crate) fn source_of(g: &XasGroup) -> String {
    match (&g.filename, &g.made_from) {
        (Some(path), _) => one_line(&path.display().to_string()),
        (None, Some(made_from)) => one_line(made_from),
        (None, None) => "(in-memory)".to_owned(),
    }
}

/// Build the provenance header block the original XAFSView writes above every
/// `.chi`/`.dat`/`.fit`/`.bkg` file: [`provenance_identity`], then
/// [`provenance_reduction`]. Returns a CRLF-terminated block (each line
/// `#`-prefixed) ready to hand to the serializers.
pub(crate) fn provenance_header(
    g: &XasGroup,
    kmin: f64,
    kmax: f64,
    kweight: i32,
    dk: f64,
) -> String {
    provenance_identity(g) + &provenance_reduction(g, kmin, kmax, kweight, dk)
}

/// `v` to the `decimals` of the original's layout, and to more where it has
/// more. Past nine there is only the rounding of an E − E₀.
fn stated(v: f64, decimals: usize) -> String {
    let mut s = format!("{v:.9}");
    let zeros = s.len() - s.trim_end_matches('0').len();
    s.truncate(s.len() - zeros.min(9 - decimals));
    s
}

/// The lines of [`provenance_header`] a new reduction changes: its parameters
/// (e0 / pre-edge range / edge step, the group's notes on how it went, the FT
/// k-range / k-weight / dk, and rbkg), then the raw source-file header echoed
/// verbatim, and a separator.
///
/// Byte-parity with the reference is intentionally partial: the numeric values
/// are ours (our FT engine differs), and the original's beamline block is a
/// buggy fixed-width reflow we do not reproduce — we pass the source header
/// through verbatim instead. Lines whose inputs are absent (e.g. e0 before
/// normalize) are omitted rather than written with placeholder values.
pub(crate) fn provenance_reduction(
    g: &XasGroup,
    kmin: f64,
    kmax: f64,
    kweight: i32,
    dk: f64,
) -> String {
    let mut s =
        String::with_capacity(256 + g.source_header.iter().map(|h| h.len() + 4).sum::<usize>());
    push_crlf(&mut s, "# using simple minimization");
    if let (Some(e0), Some(step)) = (g.e0, g.edge_step) {
        let range = g.pre1.zip(g.pre2).map_or_else(String::new, |(p1, p2)| {
            let [p1, p2] = [p1, p2].map(|p| stated(p, 1));
            format!("pre-edge range =[{p1} {p2}]; ")
        });
        let e0 = stated(e0, 2);
        // A fitted step is a result, a fixed one a setting.
        let step = match &g.reduced_with {
            Some(p) if p.pre.step.is_some() => given(step, format!("{step:.3}")),
            _ => statistic(step, 3),
        };
        push_crlf(&mut s, &format!("# e0 = {e0}; {range}edge step = {step}"));
    }
    for note in g.notes() {
        push_crlf(&mut s, &format!("# {}", one_line(&note)));
    }
    let kw = kweight as f64;
    let [kmin, kmax, dk] = [kmin, kmax, dk].map(|v| stated(v, 2));
    push_crlf(
        &mut s,
        &format!("# k range=[{kmin} {kmax}]; k weight= {kw:.2}; sills  dk1, dk2  = {dk} {dk}"),
    );
    if let Some(rbkg) = g.rbkg {
        push_crlf(&mut s, &format!("# bkg r =[0.00 {}]", stated(rbkg, 2)));
    }
    // The beamline block: the raw source header echoed verbatim as comments
    // (the original reflows it with fixed-width quirks we do not reproduce).
    for line in &g.source_header {
        let fields: Vec<String> = line.trim_end().split('\t').map(one_line).collect();
        push_crlf(&mut s, &format!("# {}", fields.join("\t")));
    }
    push_crlf(&mut s, &format!("# {}", "-".repeat(70)));
    s
}

/// Format `v` in Fortran `E13.7` form — `0.dddddddE±ee`, a normalized mantissa
/// in `[0.1, 1.0)` with 7 digits and a 2-digit signed exponent, exactly 13 chars
/// wide. Negative values drop the leading zero (`-.dddddddE±ee`) so the field
/// stays 13 wide, which is what Fortran's `E13.7` edit descriptor does and what
/// the reference UWXAFS files contain. A value that is not a number is spelled
/// `NaN`, `inf` or `-inf`, as our column reader and larch read it back.
fn fortran_e13_7(v: f64) -> String {
    if !v.is_finite() {
        return format!("{v:>13}");
    }
    if v == 0.0 {
        return "0.0000000E+00".to_string();
    }
    let neg = v < 0.0;
    let a = v.abs();
    let mut exp = a.log10().floor() as i32 + 1;
    let mut digits = (a / 10f64.powi(exp) * 1.0e7).round() as i64;
    // Rounding can carry the mantissa up to 1.0 (10_000_000 = eight digits);
    // renormalize back to a leading 0.1 and bump the exponent.
    if digits >= 10_000_000 {
        digits = 1_000_000;
        exp += 1;
    }
    let lead = if neg { '-' } else { '0' };
    let esign = if exp < 0 { '-' } else { '+' };
    format!("{lead}.{digits:07}E{esign}{:02}", exp.abs())
}

/// Append `line` followed by a CRLF — the UWXAFS files use DOS line endings on
/// every line (header and data alike).
fn push_crlf(s: &mut String, line: &str) {
    s.push_str(line);
    s.push_str("\r\n");
}

/// That each of a result's `values` along `x` is there and a number, or which
/// is the first that is not. A result without one is not used or written.
pub(crate) fn numbers(
    name: &str,
    values: &[f64],
    (x_name, x): (&str, &[f64]),
) -> Result<(), String> {
    if values.len() != x.len() {
        return Err(format!(
            "{name} has {} value(s) for {} of {x_name}",
            values.len(),
            x.len()
        ));
    }
    for (i, (x, v)) in x.iter().zip(values).enumerate() {
        if !x.is_finite() {
            return Err(format!("{x_name} is {x} at point {}", i + 1));
        }
        if !v.is_finite() {
            return Err(format!("{name} is {v} at {x_name} = {x}"));
        }
    }
    Ok(())
}

/// Two-column k-space body — `k`, `χ(k)` — in the UWXAFS `.chi`/`.dat`/`.fit`
/// layout: a `2x,E13.7,3x,E13.7` row (column widths 15 then 16) under the fixed
/// `#     k              chi(k)` header, CRLF throughout. χ(k) must be
/// [`numbers`].
pub(crate) fn chik_string(header: &str, k: &[f64], chi: &[f64]) -> Result<String, String> {
    numbers("chi(k)", chi, ("k", k))?;
    let mut s = String::with_capacity(header.len() + k.len() * 34 + 96);
    s.push_str(header);
    push_crlf(&mut s, "#     k              chi(k)          ");
    for (&kk, &cc) in k.iter().zip(chi) {
        push_crlf(
            &mut s,
            &format!("{:>15}{:>16}", fortran_e13_7(kk), fortran_e13_7(cc)),
        );
    }
    Ok(s)
}

/// What a table's mark for a missing number means.
pub(crate) const NO_VALUE: &str = "NaN = no value";

/// The header line that says it, in a table that has one: above the column
/// names, which readers take from the last line.
fn no_value(x: &[f64], y: &[f64]) -> Option<String> {
    let missing = x.iter().chain(y).any(|v| v.is_nan());
    missing.then(|| format!("# {NO_VALUE}"))
}

/// The header lines a `.xmu` tells the scan it was built from by
/// ([`crate::outputs::Owner::Scan`]). The column names come last, where the
/// column reader looks for them.
pub(crate) const XMU_SOURCE: &str = "# source: ";
pub(crate) const XMU_COLUMNS: &str = "#  energy            xmu";

/// A μ(E) as a two-column `.xmu` text file, in the format the column reader
/// reads back, with the scan it was built from and the `edits` done to it since:
/// without any it is as read.
pub(crate) fn xmu_string(
    label: &str,
    source: Option<&str>,
    edits: &[String],
    energy: &[f64],
    mu: &[f64],
) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(energy.len() * 32 + 96);
    let _ = writeln!(s, "# {}", one_line(label));
    if let Some(source) = source {
        let _ = writeln!(s, "{XMU_SOURCE}{}", one_line(source));
    }
    for edit in edits {
        let _ = writeln!(s, "# {}", one_line(edit));
    }
    if let Some(note) = no_value(energy, mu) {
        let _ = writeln!(s, "{note}");
    }
    let _ = writeln!(s, "{XMU_COLUMNS}");
    for (&e, &m) in energy.iter().zip(mu) {
        let _ = writeln!(s, "{e:14.6}  {m:18.10e}");
    }
    s
}

/// Two-column `x`, `y` body with a caller-supplied column header. Used for the
/// AUTOBK background files the original XAFSView writes: `e.bkg` (energy, μ₀) and
/// `k.bkg` (k, μ₀−μ). Same Fortran `E13.7` / CRLF numeric layout as the
/// `.chi`/`.dat`/`.fit` k-space files (`2x,E13.7,3x,E13.7`). A point without a
/// number, as μ₀ has where μ(E) has none, is written so.
pub(crate) fn xy_string(header: &str, columns: &str, x: &[f64], y: &[f64]) -> String {
    let mut s = String::with_capacity(header.len() + x.len() * 34 + 96);
    s.push_str(header);
    if let Some(note) = no_value(x, y) {
        push_crlf(&mut s, &note);
    }
    push_crlf(&mut s, &format!("# {columns}"));
    for (&xx, &yy) in x.iter().zip(y) {
        push_crlf(
            &mut s,
            &format!("{:>15}{:>16}", fortran_e13_7(xx), fortran_e13_7(yy)),
        );
    }
    s
}

/// Five-column R/q-space body — `axis`, `real`, `imag`, `ampl`, `phase` — in the
/// UWXAFS `.chi`/`.dat`/`.fit` layout (`5E15.7`, CRLF). `sym` names the space:
/// `"r"` for R-space (`r` column, `chi(r)` titles) and `"k"` for q-space (the q
/// transform lives on a k-grid, so its axis column is named `k` with `chi(k)`
/// titles) — in both the column name and the bracketed symbol are the same
/// letter, matching the reference. `ampl` is the supplied magnitude (≡ |re+i·im|)
/// and `phase` is the continuous phase the graphs show
/// ([`feffit::outputs::complex_phase`]). Each column must be [`numbers`].
pub(crate) fn complex5_string(
    header: &str,
    sym: &str,
    x: &[f64],
    mag: &[f64],
    re: &[f64],
    im: &[f64],
) -> Result<String, String> {
    for (part, values) in [("real", re), ("imag", im), ("ampl", mag)] {
        numbers(&format!("{part}[chi({sym})]"), values, (sym, x))?;
    }
    let mut s = String::with_capacity(header.len() + x.len() * 80 + 128);
    s.push_str(header);
    push_crlf(
        &mut s,
        &format!(
            "#     {sym}          real[chi({sym})]   imag[chi({sym})]   ampl[chi({sym})]   phase[chi({sym})] "
        ),
    );
    let phase = feffit::outputs::complex_phase(re, im);
    for i in 0..x.len() {
        let row = [x[i], re[i], im[i], mag[i], phase[i]];
        push_crlf(
            &mut s,
            &row.map(|v| format!("{:>15}", fortran_e13_7(v))).concat(),
        );
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first_data_row(s: &str) -> &str {
        s.lines().find(|l| !l.starts_with('#')).expect("a data row")
    }

    #[test]
    fn provenance_header_echoes_source_and_includes_reduction_params() {
        let mut g = XasGroup::from_mu("sample", vec![6500.0], vec![0.1]);
        g.e0 = Some(6539.0);
        g.edge_step = Some(1.553);
        g.pre1 = Some(-200.0);
        g.pre2 = Some(-50.0);
        g.rbkg = Some(1.2);
        g.source_header =
            vec!["Data were taken at HFXAFS in PLS-II\tNumber of Points : 459".to_owned()];
        let h = provenance_header(&g, 0.0, 12.2, 3, 0.0);

        // Every line is a CRLF-terminated comment.
        assert!(h.ends_with("\r\n"));
        assert!(h.lines().all(|l| l.starts_with('#')), "header={h}");
        assert!(h.contains("# data  : sample"));
        assert!(h.contains("# using simple minimization"));
        assert!(h.contains("# e0 = 6539.00; pre-edge range =[-200.0 -50.0]; edge step = 1.553"));
        assert!(h.contains("# k range=[0.00 12.20]; k weight= 3.00; sills  dk1, dk2  = 0.00 0.00"));
        assert!(h.contains("# bkg r =[0.00 1.20]"));
        // The raw source header is echoed verbatim (tabs and all), prefixed `# `.
        assert!(h.contains("# Data were taken at HFXAFS in PLS-II\tNumber of Points : 459"));
        // The separator closes the block.
        assert!(h.contains(&format!("# {}", "-".repeat(70))));
    }

    #[test]
    fn provenance_header_omits_e0_line_before_normalize() {
        // A group with no e0/edge_step (not yet normalized) omits the e0 line
        // rather than writing placeholder values.
        let g = XasGroup::from_chi("c", vec![1.0], vec![0.1]);
        let h = provenance_header(&g, 3.0, 14.0, 2, 1.0);
        assert!(!h.contains("# e0 ="), "no e0 line before normalize: {h}");
        assert!(!h.contains("# bkg r ="), "no rbkg line before autobk: {h}");
        assert!(h.contains("# k range=[3.00 14.00]"));

        // An E0 and edge step read from a project have no pre-edge range.
        let mut g = g;
        (g.e0, g.edge_step) = (Some(8979.0), Some(1.5));
        let h = provenance_header(&g, 3.0, 14.0, 2, 1.0);
        assert!(h.contains("# e0 = 8979.00; edge step = 1.500\r\n"), "{h}");
    }

    #[test]
    fn fortran_e13_7_matches_the_reference_field() {
        // Values lifted from the reference UWXAFS files; each renders to exactly
        // 13 characters with the leading zero dropped on negatives.
        assert_eq!(fortran_e13_7(0.05), "0.5000000E-01");
        assert_eq!(fortran_e13_7(4.961208), "0.4961208E+01");
        assert_eq!(fortran_e13_7(-0.02182338), "-.2182338E-01");
        assert_eq!(fortran_e13_7(6339.0), "0.6339000E+04");
        assert_eq!(fortran_e13_7(0.0), "0.0000000E+00");
        for v in [0.05, -7.549715, 1234.5, -0.000123, 1.0] {
            assert_eq!(fortran_e13_7(v).len(), 13, "E13.7 is 13 wide for {v}");
        }
    }

    #[test]
    fn chik_string_has_two_columns_crlf_and_31_char_rows() {
        let s = chik_string("# t\r\n", &[0.05, 2.0], &[4.961208, 0.2]).unwrap();
        assert_eq!(first_data_row(&s).split_whitespace().count(), 2);
        // Every line is CRLF-terminated.
        assert!(s.lines().count() >= 3 && s.ends_with("\r\n"));
        // The k-space data row is `2x,E13.7,3x,E13.7` = 31 chars before the CR.
        let row = s.split("\r\n").find(|l| l.starts_with("  ")).unwrap();
        assert_eq!(row.len(), 31, "row=[{row}]");
        assert_eq!(row, "  0.5000000E-01   0.4961208E+01");
    }

    #[test]
    fn xy_string_has_two_columns_and_the_given_header() {
        let s = xy_string(
            "# t\r\n",
            " energy            bkg",
            &[1.0, 2.0],
            &[0.1, 0.2],
        );
        assert!(s.contains("energy"), "column header expected: {s}");
        assert_eq!(first_data_row(&s).split_whitespace().count(), 2);
        assert!(s.ends_with("\r\n"));
    }

    #[test]
    fn complex5_string_has_five_columns_names_the_axis_and_derives_phase() {
        // q-space: axis column named `k`, titles `chi(k)`; phase = atan2(im, re).
        let s = complex5_string("# t\r\n", "k", &[1.0], &[0.5], &[0.3], &[0.4]).unwrap();
        assert!(s.contains("ampl[chi(k)]"), "q-axis header expected: {s}");
        let row = first_data_row(&s);
        assert_eq!(row.split_whitespace().count(), 5);
        // 5E15.7 ⇒ 75 chars before the CR.
        let row = s.split("\r\n").find(|l| l.starts_with("  ")).unwrap();
        assert_eq!(row.len(), 75, "row=[{row}]");
        // Columns are axis, real, imag, ampl, phase: phase = atan2(0.4, 0.3).
        let cols: Vec<&str> = row.split_whitespace().collect();
        assert_eq!(cols[1], "0.3000000E+00", "real");
        assert_eq!(cols[2], "0.4000000E+00", "imag");
        assert_eq!(cols[3], "0.5000000E+00", "ampl");
        let phase: f64 = cols[4].parse().expect("phase parses");
        assert!((phase - 0.4_f64.atan2(0.3)).abs() < 1e-6, "phase={phase}");
    }

    /// A column file says of a missing number that it is missing, and a result
    /// that has one is no file.
    #[test]
    fn a_missing_number_is_never_written_as_a_number() {
        let x = [1.0, 2.0, 3.0];
        for (missing, spelled) in [
            (f64::NAN, "NaN"),
            (f64::INFINITY, "inf"),
            (f64::NEG_INFINITY, "-inf"),
        ] {
            let y = [0.5, missing, 0.5];
            let xmu = xmu_string("g", None, &[], &x, &y);
            let bkg = xy_string("# t\r\n", "energy bkg", &x, &y);
            for text in [xmu, bkg] {
                let row = text.lines().nth_back(1).unwrap();
                let cell = row.split_whitespace().nth(1).unwrap();
                assert_eq!(cell, spelled, "{text}");
                let read = feffit::xasdata::ColumnFile::from_text(&text).unwrap();
                assert_eq!(read.labels[0], "energy", "{text}");
                let note = text.lines().filter(|l| *l == "# NaN = no value");
                assert_eq!(note.count(), usize::from(missing.is_nan()), "{text}");
                let read = read.column(1).unwrap()[1];
                assert!(read == missing || (read.is_nan() && missing.is_nan()));
            }

            let ok = [0.5; 3];
            let refused = |file: Result<String, String>, says: &str| {
                assert_eq!(file.unwrap_err(), says);
            };
            refused(
                chik_string("", &x, &y),
                &format!("chi(k) is {spelled} at k = 2"),
            );
            refused(
                chik_string("", &y, &ok),
                &format!("k is {spelled} at point 2"),
            );
            for (part, [mag, re, im]) in [
                ("ampl", [&y, &ok, &ok]),
                ("real", [&ok, &y, &ok]),
                ("imag", [&ok, &ok, &y]),
            ] {
                refused(
                    complex5_string("", "r", &x, mag, re, im),
                    &format!("{part}[chi(r)] is {spelled} at r = 2"),
                );
            }
        }
        let ok = [0.5; 3];
        assert_eq!(
            complex5_string("", "r", &x, &ok, &ok, &ok[..2]).unwrap_err(),
            "imag[chi(r)] has 2 value(s) for 3 of r"
        );
    }

    #[test]
    fn the_saved_phase_does_not_jump_at_pi() {
        let angle: Vec<f64> = (0..20).map(|i| 0.5 * i as f64).collect();
        let re: Vec<f64> = angle.iter().map(|a| a.cos()).collect();
        let im: Vec<f64> = angle.iter().map(|a| a.sin()).collect();
        let mag = vec![1.0; angle.len()];
        let s = complex5_string("# t\r\n", "r", &angle, &mag, &re, &im).unwrap();
        let saved: Vec<f64> = s
            .split("\r\n")
            .filter(|l| l.starts_with("  "))
            .map(|l| l.split_whitespace().nth(4).unwrap().parse().unwrap())
            .collect();
        assert_eq!(saved.len(), angle.len());
        for (got, want) in saved.iter().zip(&angle) {
            assert!((got - want).abs() < 1e-6, "{got} vs {want}");
        }
    }
}
