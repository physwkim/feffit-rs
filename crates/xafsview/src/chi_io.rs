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

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use feffit::xasdata::XasGroup;

/// The files one kind of result goes to, `<stem><suffix>` each.
pub(crate) struct Outputs<const N: usize> {
    /// The stem of a group with a blank label.
    blank: &'static str,
    suffixes: [&'static str; N],
}

/// AUTOBK's χ(k), χ(R), μ₀(E) and μ₀−μ in k.
pub(crate) const CHI: Outputs<4> = Outputs {
    blank: "chi",
    suffixes: ["k.chi", "r.chi", "e.bkg", "k.bkg"],
};
/// FEFFIT's data, then model, in k, R and q.
pub(crate) const FEFFIT: Outputs<6> = Outputs {
    blank: "feffit",
    suffixes: ["k.dat", "r.dat", "q.dat", "k.fit", "r.fit", "q.fit"],
};

impl<const N: usize> Outputs<N> {
    /// The files of `stem`, in the order of the constant.
    pub(crate) fn names(&self, stem: &str) -> [String; N] {
        self.suffixes.map(|suffix| format!("{stem}{suffix}"))
    }

    /// The file stem of each of the session's `groups`, in order, so that no
    /// two name the same files and none names, in its group's output folder
    /// `dir`, a file a group was read from: the label, or the first free `_2`,
    /// `_3`, …. Repeats are compared case-insensitively, as Windows and macOS
    /// compare file names. A writer of some of the groups still names them
    /// among all of them, or it writes over the files of a group it left out.
    pub(crate) fn session_stems(
        &self,
        groups: &[XasGroup],
        dir: impl Fn(&XasGroup) -> PathBuf,
    ) -> Vec<String> {
        let sources = Sources::of(groups, &self.suffixes);
        let mut used = HashSet::new();
        groups
            .iter()
            .map(|g| {
                let base = match g.label.trim() {
                    "" => self.blank,
                    s => s,
                };
                let mut stem = base.to_owned();
                let mut n = 2;
                while sources.named(&stem, || dir(g)) || !used.insert(stem.to_lowercase()) {
                    stem = format!("{base}_{n}");
                    n += 1;
                }
                stem
            })
            .collect()
    }
}

/// The files the session's groups were read from that end in one of a kind of
/// output's suffixes, each with that suffix, by stem in lower case.
pub(crate) struct Sources<'a>(HashMap<String, Vec<(&'a Path, &'static str)>>);

impl<'a> Sources<'a> {
    pub(crate) fn of(groups: &'a [XasGroup], suffixes: &[&'static str]) -> Self {
        let mut by_stem: HashMap<String, Vec<_>> = HashMap::new();
        for path in groups.iter().filter_map(|g| g.filename.as_deref()) {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let name = name.to_lowercase();
            for &suffix in suffixes {
                if let Some(stem) = name.strip_suffix(suffix) {
                    by_stem
                        .entry(stem.to_owned())
                        .or_default()
                        .push((path, suffix));
                }
            }
        }
        Self(by_stem)
    }

    /// Whether an output of `stem` in `dir` would land on one of them.
    pub(crate) fn named(&self, stem: &str, dir: impl FnOnce() -> PathBuf) -> bool {
        self.0.get(&stem.to_lowercase()).is_some_and(|sources| {
            let dir = dir();
            sources
                .iter()
                .any(|(path, suffix)| same_file(path, &dir.join(format!("{stem}{suffix}"))))
        })
    }
}

/// Whether two paths point to the same file. Canonicalizes both (so case-folding
/// and `..` are resolved on macOS); falls back to a path compare when `b` does
/// not exist yet (in which case it is a different, new file).
fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

/// Build the provenance header block the original XAFSView writes above every
/// `.chi`/`.dat`/`.fit`/`.bkg` file: the data title, χ source, reduction
/// parameters (e0 / pre-edge range / edge step, the FT k-range / k-weight / dk,
/// and rbkg), then the raw source-file header echoed verbatim, and a separator.
/// Returns a CRLF-terminated block (each line `#`-prefixed) ready to hand to the
/// serializers.
///
/// Byte-parity with the reference is intentionally partial: the numeric values
/// are ours (our FT engine differs), and the original's beamline block is a
/// buggy fixed-width reflow we do not reproduce — we pass the source header
/// through verbatim instead. Lines whose inputs are absent (e.g. e0 before
/// normalize) are omitted rather than written with placeholder values.
pub(crate) fn provenance_header(
    g: &XasGroup,
    kmin: f64,
    kmax: f64,
    kweight: i32,
    dk: f64,
) -> String {
    let mut s =
        String::with_capacity(256 + g.source_header.iter().map(|h| h.len() + 4).sum::<usize>());
    push_crlf(&mut s, &format!("# data  : {}", g.label));
    let src = g
        .filename
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "(in-memory)".to_owned());
    push_crlf(&mut s, &format!("# chi: from {src}"));
    push_crlf(&mut s, "# using simple minimization");
    if let (Some(e0), Some(step)) = (g.e0, g.edge_step) {
        let (p1, p2) = (g.pre1.unwrap_or(0.0), g.pre2.unwrap_or(0.0));
        push_crlf(
            &mut s,
            &format!("# e0 = {e0:.2}; pre-edge range =[{p1:.1} {p2:.1}]; edge step = {step:.3}"),
        );
    }
    let kw = kweight as f64;
    push_crlf(
        &mut s,
        &format!(
            "# k range=[{kmin:.2} {kmax:.2}]; k weight= {kw:.2}; sills  dk1, dk2  = {dk:.2} {dk:.2}"
        ),
    );
    if let Some(rbkg) = g.rbkg {
        push_crlf(&mut s, &format!("# bkg r =[0.00 {rbkg:.2}]"));
    }
    // The beamline block: the raw source header echoed verbatim as comments
    // (the original reflows it with fixed-width quirks we do not reproduce).
    for line in &g.source_header {
        push_crlf(&mut s, &format!("# {}", line.trim_end()));
    }
    push_crlf(&mut s, &format!("# {}", "-".repeat(70)));
    s
}

/// Format `v` in Fortran `E13.7` form — `0.dddddddE±ee`, a normalized mantissa
/// in `[0.1, 1.0)` with 7 digits and a 2-digit signed exponent, exactly 13 chars
/// wide. Negative values drop the leading zero (`-.dddddddE±ee`) so the field
/// stays 13 wide, which is what Fortran's `E13.7` edit descriptor does and what
/// the reference UWXAFS files contain. Non-finite / zero render as the canonical
/// `0.0000000E+00` (our column data is always finite, so this only fixes the
/// shape rather than emitting `inf`/`NaN`).
fn fortran_e13_7(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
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

/// Two-column k-space body — `k`, `χ(k)` — in the UWXAFS `.chi`/`.dat`/`.fit`
/// layout: a `2x,E13.7,3x,E13.7` row (column widths 15 then 16) under the fixed
/// `#     k              chi(k)` header, CRLF throughout.
pub(crate) fn chik_string(header: &str, k: &[f64], chi: &[f64]) -> String {
    let mut s = String::with_capacity(header.len() + k.len() * 34 + 96);
    s.push_str(header);
    push_crlf(&mut s, "#     k              chi(k)          ");
    for (&kk, &cc) in k.iter().zip(chi) {
        push_crlf(
            &mut s,
            &format!("{:>15}{:>16}", fortran_e13_7(kk), fortran_e13_7(cc)),
        );
    }
    s
}

/// Two-column `x`, `y` body with a caller-supplied column header. Used for the
/// AUTOBK background files the original XAFSView writes: `e.bkg` (energy, μ₀) and
/// `k.bkg` (k, μ₀−μ). Same Fortran `E13.7` / CRLF numeric layout as the
/// `.chi`/`.dat`/`.fit` k-space files (`2x,E13.7,3x,E13.7`).
pub(crate) fn xy_string(header: &str, columns: &str, x: &[f64], y: &[f64]) -> String {
    let mut s = String::with_capacity(header.len() + x.len() * 34 + 96);
    s.push_str(header);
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
/// ([`feffit::outputs::complex_phase`]).
pub(crate) fn complex5_string(
    header: &str,
    sym: &str,
    x: &[f64],
    mag: &[f64],
    re: &[f64],
    im: &[f64],
) -> String {
    let mut s = String::with_capacity(header.len() + x.len() * 80 + 128);
    s.push_str(header);
    push_crlf(
        &mut s,
        &format!(
            "#     {sym}          real[chi({sym})]   imag[chi({sym})]   ampl[chi({sym})]   phase[chi({sym})] "
        ),
    );
    let phase = feffit::outputs::complex_phase(re, im);
    for (i, &xx) in x.iter().enumerate() {
        let m = mag.get(i).copied().unwrap_or(0.0);
        let re_i = re.get(i).copied().unwrap_or(0.0);
        let im_i = im.get(i).copied().unwrap_or(0.0);
        let ph = phase.get(i).copied().unwrap_or(0.0);
        push_crlf(
            &mut s,
            &format!(
                "{:>15}{:>15}{:>15}{:>15}{:>15}",
                fortran_e13_7(xx),
                fortran_e13_7(re_i),
                fortran_e13_7(im_i),
                fortran_e13_7(m),
                fortran_e13_7(ph),
            ),
        );
    }
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn session_stems_never_repeat_a_file_name() {
        let groups = ["a", "a", "A", "a_2", "", " ", "chi"]
            .map(|label| XasGroup::from_chi(label, Vec::new(), Vec::new()));
        let stems = CHI.session_stems(&groups, |_| PathBuf::new());
        assert_eq!(stems, ["a", "a_2", "A_3", "a_2_2", "chi", "chi_2", "chi_3"]);
    }

    #[test]
    fn session_stems_never_name_a_file_a_group_was_read_from() {
        let read = |label: &str, path: &str| {
            let mut g = XasGroup::from_chi(label, Vec::new(), Vec::new());
            g.filename = Some(path.into());
            g
        };
        let groups = [
            read("a", "in/a.dat"),
            read("ak", "out/ak.chi"),
            read("b", "in/bk.chi"),
            read("c", "out/c_2e.bkg"),
            read("c", "out/ck.dat"),
        ];
        let out = |_: &XasGroup| PathBuf::from("out");
        assert_eq!(
            CHI.session_stems(&groups, out),
            ["a_2", "ak", "b", "c", "c_3"]
        );
        assert_eq!(
            FEFFIT.session_stems(&groups, out),
            ["a", "ak", "b", "c_2", "c_3"]
        );
    }

    #[test]
    fn same_file_tells_a_source_from_a_new_file() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let a = dir.join(format!("xafsview_same_a_{pid}.xmu"));
        let b = dir.join(format!("xafsview_same_b_{pid}.xmu"));
        std::fs::write(&a, "x").expect("write a");
        std::fs::write(&b, "y").expect("write b");

        assert!(same_file(&a, &a), "a path is the same file as itself");
        assert!(!same_file(&a, &b), "distinct existing files differ");
        // A not-yet-existing output beside an existing source is a new file.
        let c = dir.join(format!("xafsview_same_c_{pid}.xmu"));
        assert!(!same_file(&a, &c), "non-existent output is distinct");

        let _ = std::fs::remove_file(&a);
        let _ = std::fs::remove_file(&b);
    }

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
        let s = chik_string("# t\r\n", &[0.05, 2.0], &[4.961208, 0.2]);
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
        let s = complex5_string("# t\r\n", "k", &[1.0], &[0.5], &[0.3], &[0.4]);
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

    #[test]
    fn the_saved_phase_does_not_jump_at_pi() {
        let angle: Vec<f64> = (0..20).map(|i| 0.5 * i as f64).collect();
        let re: Vec<f64> = angle.iter().map(|a| a.cos()).collect();
        let im: Vec<f64> = angle.iter().map(|a| a.sin()).collect();
        let mag = vec![1.0; angle.len()];
        let s = complex5_string("# t\r\n", "r", &angle, &mag, &re, &im);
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
