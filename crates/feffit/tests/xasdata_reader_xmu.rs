//! Integration test for the beamline reader + μ(E) builder against a real XDI
//! file (`cu_metal_rt.xdi`, from the xraylarch examples). The file carries its
//! own precomputed `mutrans` column, so building transmission `mu` from `i0`/
//! `itrans` is checked directly against it — a self-contained parity test.

use feffit::xasdata::{ColumnFile, MonitorPolicy, MuSpec, build_mu};

const XDI: &str = include_str!("data/cu_metal_rt.xdi");

#[test]
fn parses_xdi_columns_and_labels() {
    let cf = ColumnFile::from_text(XDI).expect("parse XDI");
    assert_eq!(cf.ncols(), 4);
    assert_eq!(cf.labels, vec!["energy", "i0", "itrans", "mutrans"]);
    assert!(
        cf.nrows() > 400,
        "expected the full scan, got {}",
        cf.nrows()
    );

    // First data row, verbatim from the file.
    assert_eq!(cf.column(0).unwrap()[0], 8779.0);
    assert_eq!(cf.column(1).unwrap()[0], 149013.7);

    let roles = cf.guess_roles();
    assert_eq!(roles.energy, Some(0));
    assert_eq!(roles.i0, Some(1));
    assert_eq!(roles.it, Some(2));
    assert_eq!(
        roles.mu,
        Some(3),
        "mutrans should be detected as a mu column"
    );
}

#[test]
fn transmission_mu_reproduces_file_mutrans_column() {
    let cf = ColumnFile::from_text(XDI).expect("parse XDI");
    let spec = MuSpec::Transmission {
        energy: 0,
        i0: 1,
        it: 2,
    };
    let (energy, mu) = build_mu(&cf, &spec, MonitorPolicy::AsRecorded).expect("build mu");

    let mutrans = cf.column(3).unwrap();
    assert_eq!(energy.len(), mu.len());
    assert_eq!(mu.len(), mutrans.len());

    // ln(i0/it) must equal the file's own mutrans to round-off across all rows.
    let max_err = mu
        .iter()
        .zip(mutrans)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f64, f64::max);
    assert!(
        max_err < 1e-6,
        "transmission mu disagrees with file mutrans, max |Δ| = {max_err:e}"
    );
}

#[test]
fn raw_mode_returns_mutrans_unchanged() {
    let cf = ColumnFile::from_text(XDI).expect("parse XDI");
    let (_e, mu) = build_mu(
        &cf,
        &MuSpec::Raw { energy: 0, mu: 3 },
        MonitorPolicy::AsRecorded,
    )
    .expect("raw mu");
    assert_eq!(mu, cf.column(3).unwrap().to_vec());
}

/// A scan of 20 points whose row 8 (and row 0, when `also_first`) is `bad`.
fn scan(bad: &str, also_first: bool) -> String {
    let row = |i: usize| match i {
        8 => bad.to_owned(),
        0 if also_first => bad.to_owned(),
        _ => format!("{} 1000 {}", 8900 + i, 500 - i),
    };
    let rows: Vec<String> = (0..20).map(row).collect();
    format!("# energy i0 itrans\n{}\n# end of scan\n", rows.join("\n"))
}

/// A counter wider than its column is printed as `*****`: the rest of its row
/// and of the scan is data, and μ has no value there alone.
#[test]
fn a_number_that_was_not_printed_leaves_the_rest_of_the_scan() {
    for bad in ["8908 1000 ******", "8908,1000,---", "8908\t1000\t?"] {
        for also_first in [false, true] {
            let file = ColumnFile::from_text(&scan(bad, also_first)).unwrap();
            assert_eq!(file.labels, ["energy", "i0", "itrans"], "{bad}");
            assert_eq!(file.nrows(), 20, "{bad}");
            assert_eq!(file.column(1).unwrap(), [1000.0; 20], "{bad}");
            let lost: Vec<usize> = (0..20).filter(|&i| file.columns[2][i].is_nan()).collect();
            let want: &[usize] = if also_first { &[0, 8] } else { &[8] };
            assert_eq!(lost, want, "{bad}");
            let spec = MuSpec::Transmission {
                energy: 0,
                i0: 1,
                it: 2,
            };
            let (_, mu) = build_mu(&file, &spec, MonitorPolicy::ClampNonPositive).unwrap();
            let lost: Vec<usize> = (0..20).filter(|&i| !mu[i].is_finite()).collect();
            assert_eq!(lost, want, "{bad}");
        }
    }
    // A footer is no row, whatever it is made of.
    for footer in [
        "--- --- ---",
        "20 points measured",
        "8908 ******",
        "* 8908 1000",
    ] {
        let text = format!("# e i0 it\n1 2 3\n2 3 4\n{footer}\n");
        assert_eq!(ColumnFile::from_text(&text).unwrap().nrows(), 2, "{footer}");
    }
}
