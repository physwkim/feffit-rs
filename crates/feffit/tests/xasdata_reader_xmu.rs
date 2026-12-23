//! Integration test for the beamline reader + μ(E) builder against a real XDI
//! file (`cu_metal_rt.xdi`, from the xraylarch examples). The file carries its
//! own precomputed `mutrans` column, so building transmission `mu` from `i0`/
//! `itrans` is checked directly against it — a self-contained parity test.

use feffit::xasdata::{
    ColumnFile, EnergyColumn, EnergyUnit, LabelRole, MonitorPolicy, MuSpec, ReferenceColumns,
    build_group, build_mu, make_xmu_batch,
};

use serde_json::json;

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
        energy: EnergyColumn::guessed(0),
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
        &MuSpec::Raw {
            energy: EnergyColumn::guessed(0),
            mu: 3,
        },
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
                energy: EnergyColumn::guessed(0),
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

/// A file of one scan over `energies`, the energy column under `label`.
fn over(label: &str, energies: &[f64]) -> ColumnFile {
    let row = |(i, e): (usize, &f64)| format!("{e} {}\n", 0.5 + 0.1 * i as f64);
    let rows: String = energies.iter().enumerate().map(row).collect();
    ColumnFile::from_text(&format!("# {label} mu\n{rows}")).unwrap()
}

/// The unit a file has its energies in is read off its numbers, the label of
/// the column deciding only where they leave it open.
#[test]
fn the_unit_of_the_energies_is_guessed_from_the_numbers() {
    use EnergyUnit::{Ev, Kev};
    let nan = f64::NAN;
    let up = [8.9, 8.91, 8.9149, 8.92];
    let down = [8.92, 8.9149, 8.91, 8.9];
    let coarse = [8.9, 8.91, 8.92, 8.93];
    let high = [69.0, 69.01, 69.0149, 69.02];
    let cases: [(&str, &[f64], EnergyUnit); 40] = [
        ("e", &up, Kev),
        ("x", &up, Kev),
        ("x", &[119.99, 119.9949, 120.0], Kev),
        ("x", &[119.99, 120.0, 120.0049], Ev),
        ("x", &[8.9, 8.9049, 8.92], Kev),
        ("x", &[8.9, 8.9051, 8.92], Ev),
        ("x", &[8.9, 8.9, 8.91, 8.91, 8.92], Ev),
        ("x", &[8.9, 8.9, 8.91, 8.9149], Kev),
        ("x", &[nan, 8.9, 8.91, nan, 8.9149], Kev),
        ("x", &[nan, nan], Ev),
        ("x", &[0.0, -8.9], Ev),
        ("x", &[-0.002, 0.002, 0.004], Ev),
        ("x", &down, Ev),
        ("angle", &down, Ev),
        ("angle", &up, Ev),
        ("Theta", &up, Ev),
        ("mono_bragg", &up, Ev),
        ("mono(deg)", &up, Ev),
        ("eBraggEnergy", &up, Kev),
        ("BraggEAO", &up, Kev),
        ("20BMB:BraggEAO.VAL", &up, Kev),
        ("Bragg_E", &down, Kev),
        ("BraggThetaAO", &up, Ev),
        ("bragg_enc", &up, Ev),
        ("angle", &coarse, Ev),
        ("angle", &[8900.0, 8902.0, 8904.0], Ev),
        ("e", &down, Kev),
        ("mono_energy", &down, Kev),
        ("x", &[8.9, 8.91, 8.9149, 8.91, 8.9], Kev),
        ("e(keV)", &coarse, Kev),
        ("Enkev", &coarse, Kev),
        ("energy_keV", &[8.93, 8.92, 8.91], Kev),
        ("e(keV)", &[119.9, 120.0, 121.0], Ev),
        ("e(keV)", &[119.8, 119.9, 121.0], Kev),
        ("e(keV)", &[0.0, 0.01], Kev),
        ("e(eV)", &up, Kev),
        ("e(eV)", &[29.98, 29.99, 29.9949], Kev),
        ("e(eV)", &high, Ev),
        ("e", &high, Kev),
        ("e", &coarse, Ev),
    ];
    for (label, energies, unit) in cases {
        let file = over(label, energies);
        assert_eq!(file.guess_energy_unit(0), unit, "{label} {energies:?}");
    }
    let tagged = |unit: &str| {
        let text = format!("# Column.1: energy {unit} || ch\n# Column.2: mu\n# ---\n");
        ColumnFile::from_text(&format!("{text}8.9 1\n8.91 2\n8.92 3\n")).unwrap()
    };
    for (unit, guess) in [("keV", Kev), ("eV", Ev), ("", Ev)] {
        assert_eq!(tagged(unit).guess_energy_unit(0), guess, "{unit}");
    }
    let tags = [
        ("degrees", Ev),
        ("", Kev),
        ("13IDA:BraggEAO.VAL", Kev),
        ("13IDA:BraggThetaAO.VAL", Ev),
    ];
    for (unit, guess) in tags {
        let text = format!("# Column.1: mono {unit}\n# Column.2: mu\n");
        let file = ColumnFile::from_text(&format!("{text}8.9 1\n8.902 2\n")).unwrap();
        assert_eq!(file.guess_energy_unit(0), guess, "mono {unit}");
    }
    // The other columns are not asked, nor one the file does not have.
    let two = over("Energy", &up);
    assert_eq!(two.guess_energy_unit(1), Ev);
    assert_eq!(two.guess_energy_unit(2), Ev);
}

/// A few rows that are no part of the scan do not change the unit it is read
/// in, whatever they hold and wherever they stand.
#[test]
fn the_unit_of_the_energies_is_not_decided_by_a_few_rows() {
    use EnergyUnit::{Ev, Kev};
    let ramp = |from: f64, step: f64| (0..100).map(move |i| from + step * f64::from(i));
    let foil: Vec<f64> = ramp(8.9, 0.002).collect();
    let down: Vec<f64> = foil.iter().rev().copied().collect();
    let coarse: Vec<f64> = ramp(8.9, 0.01).collect();
    let angle: Vec<f64> = ramp(-14.2, 0.002).map(|e| -e).collect();
    let soft: Vec<f64> = ramp(60.0, 0.25).collect();
    let foil_ev: Vec<f64> = ramp(8900.0, 2.0).collect();
    let scans = [
        ("x", foil, Kev),
        ("energy", down, Kev),
        ("Energy(keV)", coarse, Kev),
        ("x", angle, Ev),
        ("e(eV)", soft.clone(), Ev),
        ("x", soft, Ev),
        ("x", foil_ev, Ev),
    ];
    for (label, scan, unit) in &scans {
        let again = [scan[49] + 0.001];
        let bad = [f64::NAN, 0.0, -1.0, 1.0, 999.9999, 9999.0, 1e6];
        let rows = bad
            .iter()
            .map(std::slice::from_ref)
            .chain([&again[..], &[]]);
        for row in rows {
            for at in [0, 50, 100] {
                let mut read = scan.clone();
                read.splice(at..at, row.iter().chain(row).copied());
                let guess = over(label, &read).guess_energy_unit(0);
                assert_eq!(guess, *unit, "{label} {row:?} at {at} of {}..", scan[0]);
            }
        }
    }

    // Nor the rows a rising scan stands at its last energy before it starts.
    let first = &scans[0].1;
    for rows in 1..7 {
        let mut read = vec![first[99]; rows];
        read.extend(first);
        assert_eq!(over("x", &read).guess_energy_unit(0), Kev, "{rows}");
    }
    // Nor the rows an energy was not written to, however many.
    let mut padded = first.clone();
    padded.extend([-1.0; 30]);
    assert_eq!(over("energy", &padded).guess_energy_unit(0), Kev);
    assert_eq!(over("x", &padded).guess_energy_unit(0), Ev);

    // A tenth of the scan does.
    let share = |steps: usize, fine: usize| {
        let step = |i: usize| if i < fine { 0.004 } else { 0.01 };
        let mut energy = 8.9;
        let mut scan = vec![energy];
        scan.extend((0..steps).map(|i| {
            energy += step(i);
            energy
        }));
        over("x", &scan).guess_energy_unit(0)
    };
    assert_eq!([share(41, 4), share(41, 5)], [Ev, Kev]);
    let below = |negative: usize| {
        let scan = (0..41).map(|i| 0.002 * (i as f64 - negative as f64 + 0.5));
        over("x", &scan.collect::<Vec<_>>()).guess_energy_unit(0)
    };
    assert_eq!([below(5), below(4)], [Ev, Kev]);
}

/// Energies in keV come out as if the file had them in eV, to the bit, and
/// those in eV as they are.
#[test]
fn energies_in_kev_are_read_as_the_same_file_in_ev() {
    let points: Vec<u32> = (0..6000).map(|i| 89_000 + 7 * i).collect();
    let kev = |p: &u32| format!("{}.{:04} 1\n", p / 10_000, p % 10_000);
    let ev = |p: &u32| format!("{}.{} 1\n", p / 10, p % 10);
    let read = |text: String, unit| {
        let file = ColumnFile::from_text(&text).unwrap();
        let (energies, told) = EnergyColumn { index: 0, unit }.read(&file).unwrap();
        let bits: Vec<u64> = energies.iter().map(|e| e.to_bits()).collect();
        (bits, told)
    };
    let in_ev = read(points.iter().map(ev).collect(), None);
    assert_eq!(in_ev.1, None);
    let told = "energies guessed to be in keV, converted to eV".to_owned();
    let in_kev: String = points.iter().map(kev).collect();
    assert_eq!(read(in_kev.clone(), None), (in_ev.0.clone(), Some(told)));
    assert_eq!(read(in_kev, Some(EnergyUnit::Kev)), (in_ev.0, None));

    let file = ColumnFile::from_text("1 8.9\n2 *****\n3 8.9049\n4 8.9049\n").unwrap();
    let (energies, _) = EnergyColumn::guessed(1).read(&file).unwrap();
    assert!(energies[1].is_nan());
    assert_eq!(energies[0], 8900.0);
    assert_eq!(energies[2..], [8904.9, 8904.9]);
}

/// A file of `ncols` columns under `header`, the first a scan down in keV.
fn under(header: &str, ncols: usize) -> ColumnFile {
    let row = |e: &str| [e, "2", "3", "4", "5"][..ncols].join(" ") + "\n";
    let rows: String = ["8.92", "8.918", "8.9"].into_iter().map(row).collect();
    ColumnFile::from_text(&format!("{header}\n{rows}")).unwrap()
}

/// The columns are named by the last header line that names any, a unit put
/// after a space being part of the name before it where the columns are too
/// few for it.
#[test]
fn a_unit_after_a_space_and_a_line_of_dashes_leave_the_columns_their_labels() {
    let cases: [(&str, &[&str]); 14] = [
        ("# Energy (keV) It I0", &["Energy (keV)", "It", "I0"]),
        ("# Energy [keV] It I0", &["Energy [keV]", "It", "I0"]),
        ("# E (keV) It (V) I0 (V)", &["E (keV)", "It (V)", "I0 (V)"]),
        ("# Energy (keV) It", &["Energy", "(keV)", "It"]),
        ("# (keV) (V) (V)", &["(keV)", "(V)", "(V)"]),
        (
            "# Energy (keV) It I0 (V)",
            &["col1", "col2", "col3", "col4"],
        ),
        ("# Energy (keV) It I0", &["col1", "col2"]),
        ("# Energy(keV) It I0\n#-----", &["Energy(keV)", "It", "I0"]),
        ("# a b c\n# --- --- ---\n#", &["a", "b", "c"]),
        ("a b c\n=====\n_____", &["a", "b", "c"]),
        ("# a (V) b c\n# -----", &["a (V)", "b", "c"]),
        ("# a foil\n# -----\n# a b c", &["a", "b", "c"]),
        ("# a scan of a foil\n# -----", &["col1", "col2", "col3"]),
        ("# -----", &["col1", "col2", "col3"]),
    ];
    for (header, labels) in cases {
        assert_eq!(under(header, labels.len()).labels, labels, "{header}");
    }
    for header in ["# Energy (keV) It I0", "# Energy(keV) It I0\n#-----"] {
        let file = under(header, 3);
        let roles = file.guess_roles();
        let found = [roles.energy, roles.i0, roles.it];
        assert_eq!(found, [Some(0), Some(2), Some(1)], "{header}");
        assert_eq!(file.guess_energy_unit(0), EnergyUnit::Kev, "{header}");
    }
}

/// The words of a title just above the numbers stay the labels, and give no
/// column a role. The app's `a_label_line_gives_its_columns_their_roles` has the
/// lines that do, and more titles.
#[test]
fn the_words_of_a_title_give_no_column_a_role() {
    for header in [
        "# Ir transmission scan 3",
        "# Cu transmission scan 3\n#-----",
    ] {
        let file = under(header, 4);
        let words = header[2..].lines().next().unwrap();
        assert_eq!(file.labels.join(" "), words);
        let r = file.guess_roles();
        let roles = [r.energy, r.i0, r.it, r.iflu, r.iref, r.mu];
        assert_eq!(roles, [None; 6], "{header}");
        assert_eq!(file.role_index(&["it", "trans", "ir"]), None, "{header}");
    }
}

/// A label has one role or none, whatever else its words could say.
#[test]
fn a_label_has_at_most_one_role() {
    use LabelRole::*;
    let cases: [(Option<LabelRole>, &str); 9] = [
        (
            Some(Energy),
            "E,eBraggEnergy,BraggEAO,20BMB:BraggEAO.VAL,mono1_energy_acs,monoE,HerixE,sample_E,\
             1_Energy (keV),Read-Energy(eV),Mono [E],Mono(eV),Enkev,keV,flux (E)",
        ),
        (
            Some(I0),
            "ici0,ICI0,PDI0,ch1I0,mono_i0,I0_KEITHLEY1_c4,APD1A_I0,i0 counts,Ion chamber (I0),\
             I0_time,i0off,I02",
        ),
        (
            Some(It),
            "ictrans,ICtrans,PDtrans,ICIt,Itr,sum_itrans2,Ch2 (IT),Transmission (I1),I1_trans,\
             trans_ref",
        ),
        (
            Some(Iflu),
            "sumfluo,sddfluo,dtcfluo,SDDfluo,SDDFluor,SumFluo,Ifch1,Iffast1,ifluor_raw,Fluorescence I1",
        ),
        (Some(Iref), "irefer,iref2,I2,IR_EH2,Ch4 (Ir),PDI2"),
        (
            Some(Mu),
            "mu_trans,muTrans,mu(trans),xmu_trans,mutrans,mu_fluo,mufluor,normtrans,normrefer,\
             trans_norm,8_mu01,mu_ref,\u{3bc}(E)",
        ),
        (
            Some(Axis),
            "E-E0,E-E0 (eV),dE(eV),delta_E,edge_energy,energy_shift,gap(eV),undulator_gap,Step/eV,\
             bragg_enc,mono_bragg,TwoTheta,mono(deg)",
        ),
        (
            Some(Other),
            "Time(s),inttime,scaler_count_time,Point,pointInd,Pt_No,index,2_sec,Epoch_float,\
             TempSample,log(i0/it),I0/I1,trans and fluo",
        ),
        (
            None,
            "roi0,diff,pdiff,chi0,chi2,phi0,LiNi0.5Mn1.5O4,CsPbI0.5Br2.5,PbI2,PdI2,IrO2,Ir_foil,\
             NO2,e/atom,E_yield,10keV,8.3 (keV),(MeV),translation,TransX,fluoride,Lytlenorm,ref",
        ),
    ];
    for (role, labels) in cases {
        for label in labels.split(',') {
            let file = ColumnFile::from_text(&format!("i0\t{label}\n1 2\n3 4\n")).unwrap();
            assert_eq!(file.label_roles(), [Some(I0), role], "{label}");
        }
    }
}

/// Every role is found on its own column, and none that no label names, however
/// the words of the roles are put together: behind the name of a part or a
/// channel, in any case, with a unit, in any order, among columns that are
/// something else. Left out is what is another word when written together: `ice`
/// and, but in capitals, the palladium of `PdIr`.
#[test]
fn every_role_is_found_on_its_own_column() {
    const WORDS: [&[&str]; 6] = [
        &["energy", "e", "eV", "keV"],
        &["i0", "io"],
        &["it", "itrans", "i1", "trans", "transmission"],
        &["if", "iflu", "ifluor", "fluo", "fluorescence"],
        &["iref", "irefer", "i2", "ir"],
        &["mu", "xmu", "mutrans", "mufluor", "normtrans"],
    ];
    const PARTS: [&str; 9] = ["", "", "", "ch1", "ic", "sdd", "pd", "sum", "mono"];
    const JOINERS: [&str; 5] = ["", "_", "-", " ", "."];
    const UNITS: [&str; 5] = ["", "(V)", " (V)", "[V]", " [counts]"];
    const EV: [&str; 4] = ["", "(eV)", " (keV)", "[eV]"];
    const OTHERS: [&str; 9] = [
        "time",
        "Time(s)",
        "Point",
        "index",
        "No.",
        "sec",
        "E-E0 (eV)",
        "gap(eV)",
        "roi0",
    ];
    let mut state = 20261223_u64;
    let mut pick = |n: usize| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize % n
    };
    let in_case = |word: &str, case: usize| match case {
        0 => word.to_owned(),
        1 => word.to_uppercase(),
        _ => word.get(..1).unwrap_or_default().to_uppercase() + word.get(1..).unwrap_or_default(),
    };
    let mut wrong = Vec::new();
    for _ in 0..10_000 {
        let mut columns: Vec<(Option<usize>, String)> = Vec::new();
        for (role, words) in WORDS.into_iter().enumerate() {
            if role > 0 && pick(3) == 0 {
                continue;
            }
            let word = words[pick(words.len())];
            let unit = if role == 0 {
                EV[pick(4)]
            } else {
                UNITS[pick(5)]
            };
            if word.ends_with("eV") {
                columns.push((
                    Some(role),
                    ["", "Mono ", "x"][pick(3)].to_owned() + "(" + word + ")",
                ));
                continue;
            }
            let part = PARTS[pick(PARTS.len())];
            let joiner = if part.is_empty() {
                ""
            } else {
                JOINERS[pick(5)]
            };
            let (part_case, word_case) = (pick(3), pick(3));
            let another = joiner.is_empty()
                && !part.is_empty()
                && (word == "e" || (part == "pd" && ["i2", "ir"].contains(&word)));
            if another && ((part_case, word_case) != (1, 1) || word == "e") {
                continue;
            }
            let (part, word) = (in_case(part, part_case), in_case(word, word_case));
            columns.push((Some(role), format!("{part}{joiner}{word}{unit}")));
        }
        // A line of nothing but `trans`, `ir` and such words may be a title.
        if !columns
            .iter()
            .any(|(_, label)| label.to_lowercase().starts_with("i0"))
        {
            columns.push((None, "mon [counts]".to_owned()));
        }
        for _ in 0..pick(3) {
            columns.push((None, OTHERS[pick(OTHERS.len())].to_owned()));
        }
        for at in 1..columns.len() {
            columns.swap(at, pick(at + 1));
        }
        let ncols = columns.len();
        if ncols < 2 {
            continue;
        }
        let labels: Vec<&str> = columns.iter().map(|(_, label)| label.as_str()).collect();
        let row = |row: usize| {
            let numbers = columns
                .iter()
                .enumerate()
                .map(|(at, (role, _))| match role {
                    Some(0) => 8900 + row,
                    _ => 5 + (row * (at + 3)) % 4,
                });
            numbers
                .map(|number| number.to_string())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let header = labels.join("\t");
        let text = format!(
            "# {header}\n{}\n{}\n{}\n{}\n",
            row(0),
            row(1),
            row(2),
            row(3)
        );
        let file = ColumnFile::from_text(&text).unwrap();
        assert_eq!(file.labels, labels);
        let r = file.guess_roles();
        let found = [r.energy, r.i0, r.it, r.iflu, r.iref, r.mu];
        let own: [Option<usize>; 6] =
            std::array::from_fn(|n| columns.iter().position(|(role, _)| *role == Some(n)));
        if found != own {
            wrong.push(format!("{found:?} for {own:?} under {header:?}"));
        }
    }
    let shown = &wrong[..wrong.len().min(20)];
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        shown.join("\n")
    );
}

/// What some programs put before the labels to mark their line is no label,
/// unless the columns are as many as the words with it.
#[test]
fn a_mark_before_the_labels_is_no_label() {
    let cases: [(&str, &[&str]); 14] = [
        ("#L Energy It I0", &["Energy", "It", "I0"]),
        ("#L\tEnergy It\tI0", &["Energy It", "I0"]),
        ("#C 1_Energy (keV) 2_It", &["1_Energy (keV)", "2_It"]),
        ("  C   ENERGY  TIME", &["ENERGY", "TIME"]),
        ("# # Energy It I0", &["Energy", "It", "I0"]),
        ("## Energy It I0", &["Energy", "It", "I0"]),
        ("#C It I0", &["C", "It", "I0"]),
        ("#L K H", &["L", "K", "H"]),
        ("#L Two Theta  Epoch   I0", &["Two Theta", "Epoch", "I0"]),
        ("#L Two Theta  Epoch", &["Two", "Theta", "Epoch"]),
        ("# Two Theta  Epoch", &["col1", "col2"]),
        ("# Labels:    energy counts", &["col1", "col2"]),
        ("# C K-edge XANES", &["col1", "col2"]),
        ("#Log It I0", &["col1", "col2"]),
    ];
    for (header, labels) in cases {
        assert_eq!(under(header, labels.len()).labels, labels, "{header}");
    }
    for header in ["#L Energy  It  I0", "#C Energy (keV) It I0"] {
        let file = under(header, 3);
        let roles = file.guess_roles();
        let found = [roles.energy, roles.i0, roles.it];
        assert_eq!(found, [Some(0), Some(2), Some(1)], "{header}");
        assert_eq!(file.guess_energy_unit(0), EnergyUnit::Kev, "{header}");
    }
}

/// Each file of a batch is read in the unit its own numbers show, in the
/// order the file has them, unless one is chosen for all.
#[test]
fn a_batch_reads_each_file_in_its_own_unit() {
    let files = || {
        [
            over("energy", &[8900.0, 8904.9, 8910.0]),
            over("energy", &[8.9, 8.9049, 8.91]),
            over("energy", &[8.91, 8.9049, 8.9]),
            over("x", &[8.91, 8.9049, 8.9]),
        ]
    };
    let batch = |unit| {
        let energy = EnergyColumn { index: 0, unit };
        let spec = MuSpec::Raw { energy, mu: 1 };
        let read = make_xmu_batch(&files(), &spec, None, MonitorPolicy::AsRecorded);
        let read = read.into_iter().map(Result::unwrap);
        read.map(|(g, told)| (g.energy, told)).collect::<Vec<_>>()
    };
    let told = || Some("energies guessed to be in keV, converted to eV".to_owned());
    let ev = vec![8900.0, 8904.9, 8910.0];
    let as_is = vec![8.9, 8.9049, 8.91];
    let own = [
        (ev.clone(), None),
        (ev.clone(), told()),
        (ev.clone(), told()),
        (as_is.clone(), None),
    ];
    assert_eq!(batch(None), own);
    let chosen = |unit| {
        batch(Some(unit))
            .into_iter()
            .unzip::<_, _, Vec<_>, Vec<_>>()
    };
    let quiet = || vec![None; 4];
    let first = vec![8_900_000.0, 8_904_900.0, 8_910_000.0];
    let in_kev = vec![first, ev.clone(), ev.clone(), ev.clone()];
    assert_eq!(chosen(EnergyUnit::Kev), (in_kev, quiet()));
    let in_ev = vec![ev, as_is.clone(), as_is.clone(), as_is];
    assert_eq!(chosen(EnergyUnit::Ev), (in_ev, quiet()));
}

/// A group has with it how its file was read: the columns by index and label,
/// the choices made, and the unit its energies were found to be in.
#[test]
fn a_group_knows_how_its_columns_were_read() {
    let scan = |unit: f64, skip| {
        let row = |i: u32| format!("{} 9 1 2 5 4\n", f64::from(8900 + i) * unit);
        let rows: String = (0..20).map(row).collect();
        let text = format!("# energy i0 det1 det2 it iref\n{rows}");
        ColumnFile::from_text_skip(&text, skip).unwrap()
    };
    let files = [scan(1.0, Some(1)), scan(1e-3, None)];
    let read = |spec: MuSpec, foil, monitors| {
        make_xmu_batch(&files, &spec, foil, monitors)
            .into_iter()
            .map(|read| json!(read.unwrap().0)["columns_read"].clone())
            .collect::<Vec<_>>()
    };

    let spec = MuSpec::Fluorescence {
        energy: EnergyColumn::guessed(0),
        i0: 1,
        channels: vec![2, 3],
    };
    let foil = Some(ReferenceColumns { it: 4, iref: 5 });
    let guessed = |unit: &str, skip: Option<usize>| {
        json!({
            "spec": {"Fluorescence": {
                "energy": {"index": 0, "unit": null}, "i0": 1, "channels": [2, 3],
            }},
            "unit": unit,
            "reference": {"it": 4, "iref": 5},
            "monitors": "ClampNonPositive",
            "skip": skip,
            "labels": {
                "0": "energy", "1": "i0", "2": "det1", "3": "det2", "4": "it", "5": "iref",
            },
        })
    };
    assert_eq!(
        read(spec, foil, MonitorPolicy::ClampNonPositive),
        [guessed("Ev", Some(1)), guessed("Kev", None)]
    );

    let energy = EnergyColumn {
        index: 0,
        unit: Some(EnergyUnit::Kev),
    };
    let chosen = |skip: Option<usize>| {
        json!({
            "spec": {"Raw": {"energy": {"index": 0, "unit": "Kev"}, "mu": 2}},
            "unit": "Kev",
            "reference": null,
            "monitors": "AsRecorded",
            "skip": skip,
            "labels": {"0": "energy", "2": "det1"},
        })
    };
    assert_eq!(
        read(
            MuSpec::Raw { energy, mu: 2 },
            None,
            MonitorPolicy::AsRecorded
        ),
        [chosen(Some(1)), chosen(None)]
    );
}

/// Points measured again are told in eV too, beside the unit that was guessed.
#[test]
fn a_repeated_energy_in_kev_is_told_in_ev() {
    let file = over("energy", &[8.9, 8.9806, 8.9806, 8.9807]);
    let energy = EnergyColumn::guessed(0);
    let spec = MuSpec::Raw { energy, mu: 1 };
    let (group, told) = build_group(&file, &spec, None, MonitorPolicy::AsRecorded).unwrap();
    assert_eq!(group.energy, [8900.0, 8980.6, 8980.7]);
    assert_eq!(group.mu, [0.5, 0.6, 0.8]);
    let words = "energies guessed to be in keV, converted to eV; \
                 left out 1 point measured again at the same energy: 8980.6 eV";
    assert_eq!(told.as_deref(), Some(words));
}
