//! Every reader of a file or a text, given one that is empty, cut short,
//! binary, or of another kind: it says what is wrong, and never panics.

use std::collections::BTreeSet;
use std::fmt::Display;
use std::io::Read;
use std::panic::catch_unwind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use feffit::feffdat::{FeffDatFile, FeffPath};
use feffit::feffinp::FeffInp;
use feffit::params::Parameters;
use feffit::params::expr::{self, Expr};
use feffit::project::{self, Attributes, FileState, Group, Value};
use feffit::xasdata::{AthenaProject, ColumnFile, Session, XasGroup, read_chi_dat};
use feffit::{DataSet, FitDataSet, FitError, PathSpec, Spec, Transform, feffit_eval};

/// How much a reader found: its points, atoms or records.
trait Found {
    fn found(&self) -> usize;
}

impl Found for FeffDatFile {
    fn found(&self) -> usize {
        self.k.len()
    }
}

impl Found for FeffPath {
    fn found(&self) -> usize {
        self.feffdat().k.len()
    }
}

impl Found for ColumnFile {
    fn found(&self) -> usize {
        self.nrows()
    }
}

impl Found for (Vec<f64>, Vec<f64>) {
    fn found(&self) -> usize {
        self.0.len().min(self.1.len())
    }
}

impl Found for Expr {
    fn found(&self) -> usize {
        1
    }
}

impl Found for FeffInp {
    fn found(&self) -> usize {
        self.atoms.len()
    }
}

impl Found for Session {
    fn found(&self) -> usize {
        self.groups.len()
    }
}

impl Found for AthenaProject {
    fn found(&self) -> usize {
        self.records.len()
    }
}

impl Found for Attributes {
    fn found(&self) -> usize {
        self.len()
    }
}

impl Found for Group {
    fn found(&self) -> usize {
        self.members.len()
    }
}

trait Outcome {
    fn outcome(self) -> Result<usize, String>;
}

impl<T: Found> Outcome for T {
    fn outcome(self) -> Result<usize, String> {
        Ok(self.found())
    }
}

impl<T: Found, E: Display> Outcome for Result<T, E> {
    fn outcome(self) -> Result<usize, String> {
        self.map(|v| v.found()).map_err(|e| e.to_string())
    }
}

/// A file's content, given as each reader takes it.
struct Given {
    path: PathBuf,
    bytes: Vec<u8>,
}

impl Given {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

struct Reader {
    /// The source file and the function.
    name: &'static str,
    read: fn(&Given) -> Result<usize, String>,
    /// The kinds of file it reads.
    kinds: &'static [Kind],
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    FeffDat,
    Columns,
    FeffInp,
    Project,
    PlainProject,
    JsonProject,
    Expression,
    Session,
    Saved,
    Notes,
}

const FEFF_DAT: &[Kind] = &[Kind::FeffDat];
/// A path's table is one of columns, too, and so is a session's list of
/// numbers, one to a line.
const COLUMNS: &[Kind] = &[Kind::Columns, Kind::FeffDat, Kind::Session];
const PROJECTS: &[Kind] = &[Kind::PlainProject, Kind::JsonProject];
const ANY_PROJECT: &[Kind] = &[Kind::Project, Kind::PlainProject, Kind::JsonProject];

fn readers() -> Vec<Reader> {
    let reader = |name, kinds, read| Reader { name, read, kinds };
    vec![
        reader("group.rs from_json", &[Kind::Session], |g| {
            Session::from_json(&g.text()).outcome()
        }),
        reader("parser.rs from_path", FEFF_DAT, |g| {
            FeffDatFile::from_path(&g.path).outcome()
        }),
        reader("parser.rs parse", FEFF_DAT, |g| {
            FeffDatFile::parse(&g.text()).outcome()
        }),
        reader("path.rs from_path", FEFF_DAT, |g| {
            FeffPath::from_path(&g.path).outcome()
        }),
        reader("path.rs from_bytes", FEFF_DAT, |g| {
            FeffPath::from_bytes("feff0001.dat", &g.bytes[..]).outcome()
        }),
        reader("reader.rs from_path", COLUMNS, |g| {
            ColumnFile::from_path(&g.path).outcome()
        }),
        reader("reader.rs from_path_skip", COLUMNS, |g| {
            ColumnFile::from_path_skip(&g.path, Some(1)).outcome()
        }),
        reader("reader.rs from_text", COLUMNS, |g| {
            ColumnFile::from_text(&g.text()).outcome()
        }),
        reader("reader.rs from_text_skip", COLUMNS, |g| {
            ColumnFile::from_text_skip(&g.text(), Some(1)).outcome()
        }),
        reader("reader.rs read_chi_dat", COLUMNS, |g| {
            read_chi_dat(&g.path).outcome()
        }),
        reader("expr.rs parse", &[Kind::Expression], |g| {
            expr::parse(&g.text()).outcome()
        }),
        reader("parse.rs parse", &[Kind::FeffInp], |g| {
            FeffInp::parse(&g.text()).outcome()
        }),
        reader("mod.rs read", ANY_PROJECT, |g| {
            AthenaProject::read(&g.path).outcome()
        }),
        reader("mod.rs from_bytes", ANY_PROJECT, |g| {
            AthenaProject::from_bytes(&g.bytes).outcome()
        }),
        reader("mod.rs parse", PROJECTS, |g| {
            AthenaProject::parse(&g.text()).outcome()
        }),
        reader("mod.rs open", &[Kind::Saved], |g| {
            project::open(&g.path).map(|(root, _)| root).outcome()
        }),
        reader("mod.rs head", &[Kind::Saved], |g| {
            project::head(&g.path, &["creator"]).outcome()
        }),
        reader("file.rs is_at", &[Kind::Saved], |g| {
            match saved().1.is_at(&g.path) {
                Ok(true) => Ok(1),
                Ok(false) => Err("it holds something else".to_owned()),
                Err(e) => Err(e.to_string()),
            }
        }),
    ]
}

/// The functions that take a path or a text and read no file's content by
/// themselves.
const NO_READERS: &[(&str, &str)] = &[
    ("batch.rs group_name_from_path", "the name alone"),
    ("mod.rs run", "writes the input FEFF reads"),
    ("mod.rs run_in", "FEFF reads the input"),
    ("mod.rs save", "writes"),
    ("mod.rs write", "writes"),
    ("newfile.rs beside", "writes"),
    ("newfile.rs followed", "the links alone"),
    ("newfile.rs is_at", "which file it is, not what it holds"),
    ("nxxas.rs save", "writes"),
    ("plot.rs check_length", "the names of two lists"),
    ("plot.rs describe", "an attribute"),
    ("textio.rs read_to_string_lenient", "takes any text"),
];

fn data(name: &str) -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    std::fs::read(dir.join(name)).unwrap()
}

const JSON: &str = r##"{"_____header1": "# Athena project file -- Demeter version 0.9.26",
"_____order": ["abcde"],
"abcde": {"args": {"label": "a", "datatype": "xmu"},
"x": ["1", "2", "3"], "y": ["0.1", "0.2", "0.4"]}}
"##;

const NOTES: &str = "Notes of the run\n\n  2 scans of the foil, 3 of the film.\n\
    Beam lost at 14:30.\n---- night shift ----\nk of it is in the log.\n";

/// A saved project, and the state its file is in.
fn saved() -> &'static (Vec<u8>, FileState) {
    static SAVED: OnceLock<(Vec<u8>, FileState)> = OnceLock::new();
    SAVED.get_or_init(save)
}

fn save() -> (Vec<u8>, FileState) {
    let name = format!("feffit_file_readers_{}.h5", std::process::id());
    let path = std::env::temp_dir().join(name);
    let mut root = Group::default();
    root.members
        .insert("energy".to_owned(), Value::Reals(vec![1.0, 2.0]).into());
    let (state, _) = project::save(&path, &root, "feffit", "0", None).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    (bytes, state)
}

fn good() -> Vec<(Kind, Vec<u8>)> {
    let project = data("athena_larch.prj");
    let mut plain = Vec::new();
    flate2::read::MultiGzDecoder::new(&project[..])
        .read_to_end(&mut plain)
        .unwrap();
    let mut session = Session::default();
    session.add_group(XasGroup::from_mu("foil", vec![1.0, 2.0], vec![0.1, 0.2]));
    vec![
        (Kind::Expression, b"2*amp + sin(0.5)**2".to_vec()),
        (Kind::Session, session.to_json().unwrap().into_bytes()),
        (Kind::FeffDat, data("feff0001.dat")),
        (Kind::Columns, data("cu.xmu")),
        (Kind::FeffInp, data("feff.inp")),
        (Kind::Project, project),
        (Kind::PlainProject, plain),
        (Kind::JsonProject, JSON.as_bytes().to_vec()),
        (Kind::Saved, saved().0.clone()),
        (Kind::Notes, NOTES.as_bytes().to_vec()),
    ]
}

/// Bytes of no file: spread over all values, and one that starts as gzip.
fn nested(head: &str, open: &str) -> Vec<u8> {
    let depth = 100_000;
    [head, &open.repeat(depth)].concat().into_bytes()
}

fn binary() -> Vec<(&'static str, Vec<u8>)> {
    let mut state = 0x9e37_79b9_u32;
    let noise: Vec<u8> = (0..20_000)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state >> 11) as u8
        })
        .collect();
    let gzip = [&[0x1f, 0x8b, 8, 0], &noise[..]].concat();
    vec![
        ("noise", noise),
        ("a gzip head and noise", gzip),
        ("zeros", vec![0; 4096]),
        ("brackets in brackets", nested("", "(")),
        ("a sign on a sign", nested("", "-")),
        ("a power of a power", nested("2", "**2")),
        ("a sum without end", nested("1", "+1")),
        ("a call of a call", nested("", "sin(")),
        (
            "lists in lists",
            nested("# Athena project file -- \n@args = (", "["),
        ),
        (
            "JSON lists in lists",
            nested(
                "{\"_____header1\": \"# Athena project file -- \", \"a\": ",
                "[",
            ),
        ),
    ]
}

/// What is wrong with what `reader` says of `bytes`; `good` when it may be
/// read.
fn wrong(reader: &Reader, dir: &Path, bytes: Vec<u8>, may_read: bool) -> Option<String> {
    let path = dir.join("given.dat");
    std::fs::write(&path, &bytes).unwrap();
    let given = Given { path, bytes };
    let read = reader.read;
    match catch_unwind(|| read(&given)) {
        Err(_) => Some("panics".to_owned()),
        Ok(Ok(0)) => Some("reads it as one with nothing in it".to_owned()),
        Ok(Ok(n)) if !may_read => Some(format!("reads {n} of it")),
        Ok(Err(e)) if e.trim().is_empty() => Some("says nothing".to_owned()),
        Ok(_) => None,
    }
}

#[test]
fn a_reader_says_what_is_wrong_with_any_file_it_cannot_read() {
    let dir = std::env::temp_dir().join(format!("feffit_file_readers_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut wrongs = Vec::new();
    for reader in readers() {
        let mut check = |what: &str, bytes: &[u8], may_read: bool| {
            if let Some(w) = wrong(&reader, &dir, bytes.to_vec(), may_read) {
                wrongs.push(format!("{}, {what}: {w}", reader.name));
                return false;
            }
            true
        };
        check("an empty file", &[], false);
        check("empty lines", b"\n\r\n  \n", false);
        for (what, bytes) in binary() {
            check(what, &bytes, false);
        }
        for (kind, bytes) in good() {
            let reads = reader.kinds.contains(&kind);
            check(&format!("{kind:?}"), &bytes, reads);
            for cut in (1..32).filter(|_| reads) {
                let end = bytes.len() * cut / 32;
                let what = format!("{end} of the {} bytes of {kind:?}", bytes.len());
                if !check(&what, &bytes[..end], reads) {
                    break;
                }
            }
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(wrongs.is_empty(), "\n{}", wrongs.join("\n"));
}

/// Puts `with` for the word in column `column` of the first line with `row`.
fn replaced(text: &str, row: &str, column: usize, with: &str) -> String {
    let line = text.lines().find(|l| l.contains(row)).unwrap();
    let mut words: Vec<&str> = line.split_whitespace().collect();
    words[column] = with;
    text.replacen(line, &words.join("  "), 1)
}

#[test]
fn an_atom_or_a_path_whose_place_is_no_number_is_refused() {
    let inp = String::from_utf8(data("feff.inp")).unwrap();
    let dat = String::from_utf8(data("feff0001.dat")).unwrap();
    let mut read = Vec::new();
    for bad in ["nan", "+NaN", "inf", "-inf", "infinity", "1e999", "-1.8o5"] {
        for column in 0..3 {
            let text = replaced(&inp, "Cu.1", column, bad);
            match FeffInp::parse(&text) {
                Err(e) if e.to_string().contains(bad) => {}
                Err(e) => read.push(format!("feff.inp, column {column}, {bad}: {e}")),
                Ok(f) => read.push(format!(
                    "feff.inp, column {column}, {bad}: {} atoms",
                    f.atoms.len()
                )),
            }
            let text = replaced(&dat, "-1.8016", column + 1, bad);
            match FeffDatFile::parse(&text) {
                Err(e) if e.to_string().contains("positions of its atoms") => {}
                Err(e) => read.push(format!("feff0001.dat, column {column}, {bad}: {e}")),
                Ok(f) => read.push(format!(
                    "feff0001.dat, column {column}, {bad}: {:?}",
                    f.geom.iter().map(|a| [a.x, a.y, a.z]).collect::<Vec<_>>()
                )),
            }
        }
        for (column, name) in [(2, "degeneracy"), (3, "half length")] {
            if let Ok(f) = FeffDatFile::parse(&replaced(&dat, "2  12.000", column, bad)) {
                read.push(format!(
                    "feff0001.dat, {name} {bad}: {} and {}",
                    f.degen, f.reff
                ));
            }
        }
        let text = replaced(&inp, "Cu.1", 5, bad);
        let distance = FeffInp::parse(&text).unwrap().atoms[1].distance;
        if distance.is_some() {
            read.push(format!("feff.inp, distance {bad}: {distance:?}"));
        }
    }
    assert!(read.is_empty(), "\n{}", read.join("\n"));
}

/// χ(k) is interpolated over the rows of the table, so one left out bends it.
#[test]
fn a_row_of_the_amplitudes_and_phases_without_its_numbers_is_refused() {
    let dat = String::from_utf8(data("feff0001.dat")).unwrap();
    let head = dat.lines().position(|l| l.ends_with("real[p]@#")).unwrap();
    let end = dat.lines().filter(|l| !l.trim().is_empty()).count();
    let mut read = Vec::new();
    for row in [head + 1, (head + end) / 2, end - 1] {
        let lines: Vec<&str> = dat.lines().collect();
        let words: Vec<&str> = lines[row].split_whitespace().collect();
        assert_eq!(words.len(), 7);
        let with = |column: usize, word: &str| {
            let mut words = words.clone();
            words[column] = word;
            words.join("  ")
        };
        for bad in [
            with(0, "**.***"),
            with(2, "**********"),
            with(5, "1.2-3.4"),
            with(6, "nan"),
            words[..6].join("  "),
            with(6, "1.0 2.0"),
            "**********".to_owned(),
        ] {
            let mut lines = lines.clone();
            lines[row] = &bad;
            let at = format!("line {}: ", row + 1);
            match FeffDatFile::parse(&lines.join("\n")) {
                Err(e) if e.to_string().starts_with(&at) => {}
                Err(e) => read.push(format!("{bad}: {e}")),
                Ok(f) => read.push(format!("{bad}: {} rows", f.k.len())),
            }
        }
    }
    assert!(read.is_empty(), "\n{}", read.join("\n"));
    let whole = FeffDatFile::parse(&dat).unwrap();
    assert_eq!(whole.k.len(), end - 1 - head);
    let last = dat.lines().nth(end - 1).unwrap();
    let spaced = FeffDatFile::parse(&dat.replacen(last, &format!("\n{last}"), 1)).unwrap();
    assert_eq!(spaced.k, whole.k);
}

/// The model of the path in `text` whose e0 is the expression `e0`.
fn modelled(text: &str, e0: &str) -> Result<(f64, Vec<f64>), FitError> {
    let path = FeffPath::new(FeffDatFile::parse(text).unwrap()).unwrap();
    let spec = PathSpec {
        e0: Spec::Expr(e0.to_owned()),
        ..PathSpec::defaults(path.feffdat().degen)
    };
    let k: Vec<f64> = (0..300).map(|i| 0.05 * f64::from(i)).collect();
    let chi = vec![0.0; k.len()];
    let mut fds = vec![FitDataSet {
        dataset: DataSet::new(k, chi, vec![path], Transform::defaults()),
        specs: vec![spec],
        epsilon_k: Some(1.0),
    }];
    feffit_eval(&mut Parameters::new(), &mut fds)?;
    let chi = fds[0].dataset.model_chi_sum().unwrap();
    Ok((fds[0].dataset.paths[0].params.e0, chi))
}

/// χ(k) needs no value of the header, so a file without one is a path still.
/// Demeter writes `Mu=-5.000+00` in the file of a filtered path, and Fortran
/// `******` for a number too wide for its column.
#[test]
fn a_header_value_a_feff_file_lacks_is_missed_where_it_is_read() {
    const NAMES: [&str; 5] = ["gam_ch", "vmu", "vfermi", "vint", "rs_int"];
    let dat = String::from_utf8(data("feff0001.dat")).unwrap();
    let whole = NAMES.map(|name| modelled(&dat, name).unwrap());
    let chi = modelled(&dat, "0").unwrap().1;
    let line = |of: &str| dat.lines().find(|l| l.contains(of)).unwrap();
    let (gam, mu) = (line("Gam_ch="), line("Mu="));
    let cut = |line: &str| {
        let others: Vec<&str> = dat.lines().filter(|l| *l != line).collect();
        assert_eq!(others.len() + 1, dat.lines().count(), "{line}");
        others.join("\n")
    };
    let written = |old: &str, new: &str| {
        assert!(dat.contains(old), "{old}");
        dat.replacen(old, new, 1)
    };
    let kf = mu.split_whitespace().nth(1).unwrap();
    let rs = mu.split("Rs_int=").nth(1).unwrap();
    let rs = format!("Rs_int={rs}");
    let mu_word = mu.split_whitespace().next().unwrap();
    let rmt = "Rmt= 1.289 Rnm= 1.424";
    let cases: [(String, &[&str]); 9] = [
        (dat.clone(), &[]),
        (written(mu_word, "Mu=-5.000+00"), &["vmu"]),
        (written(kf, "kf=*********"), &["vfermi"]),
        (written(&rs, "Rs_int=******"), &["rs_int"]),
        (written(&rs, "Rs_int=   NaN"), &["rs_int"]),
        (cut(mu), &["vmu", "vfermi", "vint", "rs_int"]),
        (cut(gam), &["gam_ch"]),
        (written(rmt, "Rmt=****** Rnm=******"), &[]),
        (written(rmt, &format!("{rmt} Ion= 2.00")), &[]),
    ];
    for (text, lacks) in cases {
        assert_eq!(modelled(&text, "0").unwrap().1, chi, "{lacks:?}");
        for (name, whole) in NAMES.iter().zip(&whole) {
            match modelled(&text, name) {
                Ok(found) => {
                    assert!(!lacks.contains(name), "{name} of {lacks:?}: {}", found.0);
                    assert_eq!(found, *whole, "{name}");
                }
                Err(e) => {
                    let said = e.to_string();
                    assert!(lacks.contains(name), "{name}: {said}");
                    assert!(said.contains(&format!("no number for `{name}`")), "{said}");
                }
            }
        }
    }
}

#[test]
fn an_atom_of_a_path_without_a_whole_row_is_refused() {
    let dat = String::from_utf8(data("feff0001.dat")).unwrap();
    let row = dat.lines().find(|l| l.contains("-1.8016")).unwrap();
    let words: Vec<&str> = row.split_whitespace().collect();
    let written = |row_: String| FeffDatFile::parse(&dat.replacen(row, &row_, 1));
    let mut rows: Vec<String> = [3, 4]
        .map(|column| {
            let mut words = words.clone();
            words[column] = "**";
            words.join("  ")
        })
        .into();
    rows.push(words[..4].join("  "));
    for bad in rows {
        let said = written(bad.clone()).map(|f| f.rmass()).unwrap_err();
        assert!(
            said.to_string().contains("positions of its atoms"),
            "{bad}: {said}"
        );
    }
    assert_eq!(
        written(format!("{row}\n")).unwrap().rmass(),
        FeffDatFile::parse(&dat).unwrap().rmass()
    );
}

/// FEFF10 stops at such a row; FEFF8L takes the fields it lacks from the row
/// before, so that it computes an atom nobody wrote.
#[test]
fn a_row_of_a_feff_inp_that_feff_cannot_read_is_named_by_its_line() {
    let inp = |potential: &str, atom: &str| {
        format!("POTENTIALS\n0 29 Cu\n{potential}\n\nATOMS\n0 0 0 0\n{atom}\n2 0 0 1 Cu\nEND\n")
    };
    assert_eq!(
        FeffInp::parse(&inp("1 29 Cu", "1.8 1.8 0 1"))
            .unwrap()
            .atoms
            .len(),
        3
    );
    let mut wrongs = Vec::new();
    let short = ["1.8", "1.8 1.8", "1.8 1.8 0", "1.8 1.8 0 * 1 Cu", "-----"];
    let unread = [
        "1.8 1.8 0 1.0",
        "1.8,,0,1,Cu",
        "! 1.8 1.8 0 1",
        "(1.8 1.8 0 1",
        "Cu 1.8 1.8 0 1",
        "1.8 1.8d 0 1",
        "RPTH 7.0",
        "SCFX 4",
    ];
    for atom in short.into_iter().chain(unread) {
        match FeffInp::parse(&inp("1 29 Cu", atom)) {
            Err(e) if e.to_string().contains("line 7:") => {}
            other => wrongs.push(format!("ATOMS, {atom}: {other:?}")),
        }
    }
    for potential in ["1", "1 Cu", "1.0 29 Cu", "-1 29", "Cu", "Cu 1 29"] {
        match FeffInp::parse(&inp(potential, "1.8 1.8 0 1")) {
            Err(e) if e.to_string().contains("line 3:") => {}
            other => wrongs.push(format!("POTENTIALS, {potential}: {other:?}")),
        }
    }
    assert!(wrongs.is_empty(), "\n{}", wrongs.join("\n"));
}

#[test]
fn a_feff_inp_is_read_where_feff_reads_it() {
    let read = |rows: &str| {
        let inp = FeffInp::parse(&format!("ATOMS\n0 0 0 0 Cu\n{rows}\n")).unwrap();
        let atoms = inp.atoms.iter().map(|a| (a.xyz, a.ipot, a.tag.clone()));
        atoms.collect::<Vec<_>>()
    };
    let want = read("1.8 -1.8 0 1 O");
    assert_eq!(want.len(), 2);
    for rows in [
        "# a note\n1.8 -1.8 0 1 O",
        "% 1 2\n; 3\n* 4\n \t \n1.8 -1.8 0 1 O",
        "1.8,-1.8,0,1,O",
        "1.8 , -1.8, 0 1\tO",
        "1.8 -1.8 0 1 O\nEND\nATOMS\n2 0",
        "1.8D+00 -0.18d1 0.d0 1 O",
        "1.8 -1.8 0 1 O\nRPATH 7.0\n2 0 0 1 O",
        "SCF 4\natom\n1.8 -1.8 0 1 O",
    ] {
        assert_eq!(read(rows), want, "{rows}");
    }
}

/// FEFF knows a card by its first four letters.
#[test]
fn the_cards_of_a_feff_inp_are_read_by_the_letters_feff_matches() {
    let read = |[title, hole, potentials, atoms]: [&str; 4]| {
        FeffInp::parse(&format!(
            "{title} copper\n{hole} 4\n{potentials}\n0 29 Cu\n{atoms}\n0 0 0 0 Cu 0.d0\nEND\n"
        ))
        .unwrap()
    };
    let want = read(["TITLE", "HOLE", "POTENTIALS", "ATOMS"]);
    assert_eq!(want.title, ["copper"]);
    assert_eq!(want.edge, Some(feffit::feffinp::Edge::L3));
    assert_eq!((want.potentials.len(), want.atoms.len()), (1, 1));
    assert_eq!(want.atoms[0].distance, Some(0.0));
    for cards in [
        ["TITL", "HOLES", "POTENTIAL", "ATOM"],
        ["Titles", "hole", "pote", "Atomic"],
    ] {
        assert_eq!(read(cards), want, "{cards:?}");
    }
}

/// A path has its file's bytes as they are on disk, whatever its title is
/// written in, is the same path made of them, and holds one copy with another
/// path of the same ones.
#[test]
fn a_feff_path_keeps_the_bytes_of_its_file() {
    let name = format!("feffit_feff_bytes_{}", std::process::id());
    let dir = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let first = data("feff0001.dat");
    let (title, ..) = encoding_rs::EUC_KR.encode("구리 박막 ");
    let korean = [&title[..], &first[..]].concat();
    assert!(std::str::from_utf8(&korean).is_err());
    let files = [
        ("a.dat", &korean),
        ("copy of a.dat", &korean),
        ("b.dat", &first),
    ];
    let [a, mut copy, mut b] = files.map(|(name, bytes)| {
        let file = dir.join(name);
        std::fs::write(&file, bytes).unwrap();
        let path = FeffPath::from_path(&file).unwrap();
        assert_eq!(
            path.file_bytes().map(|b| &b[..]),
            Some(&bytes[..]),
            "{name}"
        );
        let again = FeffPath::from_bytes(file.to_string_lossy(), &bytes[..]).unwrap();
        assert_eq!(format!("{again:?}"), format!("{path:?}"));
        path
    });
    std::fs::remove_dir_all(&dir).unwrap();

    let one =
        |x: &FeffPath, y: &FeffPath| Arc::ptr_eq(x.file_bytes().unwrap(), y.file_bytes().unwrap());
    assert!(one(&a, &a.clone()));
    copy.share_file_bytes(&a);
    b.share_file_bytes(&a);
    assert_eq!([one(&a, &copy), one(&a, &b)], [true, false]);
    assert_eq!(b.file_bytes().map(|b| &b[..]), Some(&first[..]));

    let text = String::from_utf8(first).unwrap();
    let of_a_text = FeffPath::new(FeffDatFile::parse(&text).unwrap()).unwrap();
    assert!(of_a_text.file_bytes().is_none());
}

/// A public function that takes a path, a text or bytes has a case above, or
/// a reason here for none.
#[test]
fn every_reader_is_swept() {
    let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    let mut found = BTreeSet::new();
    while let Some(dir) = dirs.pop() {
        for path in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            let file = path.file_name().unwrap().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&path).unwrap();
            for item in text
                .split(" pub fn ")
                .skip(1)
                .chain(text.split("\npub fn ").skip(1))
            {
                let signature = item.split('{').next().unwrap();
                let name = signature.split(['(', '<']).next().unwrap();
                let content = [
                    "path: impl AsRef<Path>",
                    ": &Path",
                    "text: &str",
                    "s: &str) -> Result",
                    "bytes: &[u8]",
                    "bytes: impl Into<Arc<[u8]>>",
                ];
                if content.iter().any(|what| signature.contains(what)) {
                    found.insert(format!("{file} {name}"));
                }
            }
        }
    }
    let swept: BTreeSet<String> = readers()
        .iter()
        .map(|r| r.name.to_owned())
        .chain(NO_READERS.iter().map(|(name, _)| (*name).to_owned()))
        .collect();
    assert_eq!(found, swept, "the functions, and those with a case");
}
