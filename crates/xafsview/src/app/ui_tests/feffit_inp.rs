//! What the Fit step holds of a `feffit.inp`, and what of it is said to be
//! left out.

use serde_json::json;

use super::*;
use crate::feffit_ui::{DK, DR, FtSettings, KMAX, KMIN, KWEIGHT, RMAX, RMIN};
use feffit::transform::FitSpace;
use feffit::xasdata::Window;

/// A program that loads the text of a `feffit.inp` beside two path files.
struct Inp(Box<ToolBench>);

impl Inp {
    fn new(test: &str) -> Self {
        let bench = Box::new(ToolBench::new(test));
        let path = std::fs::read_to_string(bench.dir.join("feff/feff0001.dat")).unwrap();
        let files = ["feff0001.dat", "feff0002.dat"].map(|name| (name, path.as_str()));
        put_files(&bench.dir, &files);
        Self(bench)
    }

    fn load(&mut self, text: &str) -> Result<String, String> {
        put_files(&self.0.dir, &[("fit.inp", text)]);
        let load = json!({"action": "load_inp", "path": self.0.dir.join("fit.inp")});
        self.0.call("feffit_file", &load)
    }

    /// What the tab holds of each path.
    fn paths(&mut self) -> Vec<String> {
        let n = self.0.h.state().feffit.path_count();
        let text = |i| self.0.call("set_path", &json!({"index": i})).unwrap();
        (0..n).map(text).collect()
    }
}

/// The lines of path 0 are those of every path that has none of its own,
/// whether they stand before or after its lines.
#[test]
fn the_values_of_path_0_are_those_of_every_path_without_its_own() {
    let mut tab = Inp::new("inpzero");
    let vars = "guess amp = 0.9\nguess enot = 1.5\nguess ss = 0.003\nset n = 6\n";
    let vars = INP_SETTINGS.to_owned() + vars;
    let of_all = "s02 0 amp\ne0 0 enot\nsigma2 0 ss\ndelr 0 0.01 * reff\ndegen 0 n\n";
    let paths = "path 1 feff0001.dat\npath 2 feff0002.dat\ns02 2 amp * 0.5\n";
    let each = "path 1 feff0001.dat\ns02 1 amp\ne0 1 enot\nsigma2 1 ss\ndelr 1 0.01 * reff\n\
                degen 1 n\npath 2 feff0002.dat\ns02 2 amp * 0.5\ne0 2 enot\nsigma2 2 ss\n\
                delr 2 0.01 * reff\ndegen 2 n\n";
    let loaded = "Loaded inp: 4 variable(s), 2/2 path(s).";
    assert_eq!(tab.load(&format!("{vars}{each}")).unwrap(), loaded);
    let want = tab.paths();
    for text in [
        format!("{vars}{of_all}{paths}"),
        format!("{vars}{paths}{of_all}"),
    ] {
        assert_eq!(tab.load(&text).unwrap(), loaded, "{text}");
        assert_eq!(tab.paths(), want, "{text}");
    }
    // Path 0 is no path, so it has no file.
    let why = tab.load(&format!("{vars}path 0 feff0001.dat\n{paths}"));
    let why = why.unwrap_err();
    let line = "the line \"path 0 feff0001.dat\"";
    assert!(
        why.contains("path 0 stands for every path") && why.contains(line),
        "{why}"
    );
    assert_eq!(tab.paths(), want);
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// What the outcome says where the log names lines of the file.
const TOLD: &str = " Not every line is read as it stands (see the log).";

/// What a load says of the settings no value is read for.
const STAY: &str = " Settings with no value read stay as they were (see the log).";

/// What the log says of them, before their names.
const KEPT: &str = "No value is read for these settings, which stay as they were: ";

/// A `feffit.inp` with one line of each kind, as XAFSView spells them.
const PLAIN: &str = "\
nofit = false
kmin = 3.5 kmax = 11.5
dk = 0.5
rmin = 1.2 rmax = 3.2
dr = 0.2
kweight = 3
iwindo = 1
fit_space = q
guess amp = 0.9
guess enot = 1.5
set ss = 0.003 * amp
path 1 feff0001.dat
degen 1 1
s02 1 amp
e0 1 enot
ei 1 0.1
delr 1 0.01 * reff
sigma2 1 ss + 1E-4
third 1 0.0001
fourth 1 0.00001
";

/// A line means the same however Demeter lets it be written.
#[test]
fn a_line_of_a_feffit_inp_reads_the_same_in_every_spelling() {
    let mut tab = Inp::new("inpspellings");
    let mut held = |text: &str| {
        // A setting that is not read is not that of the file before it.
        *tab.0.h.state_mut().feffit.ft_mut() = FtSettings::default();
        let said = tab.load(text);
        let ft = tab.0.h.state_mut().feffit.ft_mut().clone();
        (said, tab.paths(), ft)
    };
    let want = held(PLAIN);
    let loaded = "Loaded inp: 3 variable(s), 1/1 path(s).";
    assert_eq!(want.0.as_deref(), Ok(loaded));
    let spellings: &[(&str, &[&str])] = &[
        (
            "kmin = 3.5 kmax = 11.5",
            &[
                "kmin 3.5 kmax 11.5",
                "kmin=3.5,kmax=11.5",
                "KMIN\t3.5, Kmax = 11.5",
                "kmin: 3.5 kmax : 11.5",
                "data = C:\\My Files\\Dr Kim\\a b.chi kmin = 3.5 kmax 11.5",
                "* kmin = 1\nkmin = 3.5 rspout = yes kmax = 11.5",
            ],
        ),
        (
            "dk = 0.5",
            &["dk1 = 0.5", "dk2 0.5", "dk1 = 0.5 dk2 = 0.5", "dq 0.5"],
        ),
        ("dr = 0.2", &["dr1 = 0.2", "dr1 0.2 dr2 0.2"]),
        ("kweight = 3", &["kw = 3", "Kw 3", "kweight = 3.0"]),
        (
            "fit_space = q",
            &["Fit_Space Q", "qspfit", "qspfit = yes", "qspfit 1"],
        ),
        (
            "nofit = false",
            &["norun = false\nnofit = no", "cormin = 0.25\nnofit no"],
        ),
        (
            "guess enot = 1.5",
            &["guess enot 1.5", "GUESS enot, 1.5", "guess: enot = 1.5"],
        ),
        (
            "path 1 feff0001.dat",
            &[
                "feff 1 feff0001.dat",
                "file 1 feff0001.dat",
                "Path, 1, feff0001.dat",
                "path: 1 feff0001.dat",
            ],
        ),
        ("degen 1 1", &["nodegen", "nodegen = t"]),
        (
            "s02 1 amp",
            &["so2 1 amp", "amp 1 amp", "S02 1 AMP", "s02=1=Amp"],
        ),
        ("e0 1 enot", &["esh 1 enot", "ee 1 enot", "e0s 1 enot"]),
        (
            "delr 1 0.01 * reff",
            &["deltar 1 0.01 * reff", "delR 1  0.01  *  REFF"],
        ),
        ("sigma2 1 ss + 1E-4", &["ss2 1 SS + 1E-4"]),
        ("third 1 0.0001", &["3rd 1 0.0001", "cubic 1 0.0001"]),
        ("fourth 1 0.00001", &["4th 1 0.00001", "quartic 1 0.00001"]),
    ];
    for (line, others) in spellings {
        assert!(PLAIN.contains(&format!("{line}\n")), "{line}");
        for other in *others {
            let got = held(&PLAIN.replace(&format!("{line}\n"), &format!("{other}\n")));
            assert!(got == want, "{other}: {:?} {:?}", got.0, got.1);
        }
    }
    // Each after one that says the other.
    for (line, fits) in [
        ("nofit", false),
        ("nofit no", true),
        ("NoFit = yes", false),
        ("nofit = false", true),
        ("nofit, 1", false),
    ] {
        tab.load(&PLAIN.replace("nofit = false", line)).unwrap();
        let ran = tab.0.call("run_fit", &json!({})).unwrap();
        assert_eq!(!ran.contains(": No fit: "), fits, "{line}: {ran}");
    }
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// The words Demeter's `Fit/Feffit.pm` reads, copied from it: `all_re`,
/// `flag_re`, `kop_re`, `rop_re`, `ignore_re`, `opparam_re`, `pathparam_re`,
/// `%SYNONYMS` and those `parse_line` looks for.
const OF_DEMETER: [&str; 9] = [
    "format formin formout rspout kspout qspout allout bkgfile out output bkg data kmin kmax \
     rmin rmax dk dk1 dk2 dr dr1 dr2 rlast kw kweight nodegen noout nofit norun kspfit rspfit \
     qspfit fit_space",
    "nodegen noout nofit norun kspfit rspfit qspfit",
    "kmin kmax dk dk1 dk2 kw kweight qmin qmax dq dq1 dq2 qw qweight",
    "rmin rmax dr dr1 dr2 rlast",
    "form format formin formout rspout kspout qspout allout prmout pcout kfull fullk nerstp \
     bkgfile out output mftwrt mftfit mdocxx comment asccmt",
    "bkg data kmin kmax rmin rmax dk dk1 dk2 dr dr1 dr2 kw kweight nodegen fit_space",
    "path feff id e0 esh ee e0s s02 so2 amp sigma2 ss2 delr deltar ei third 3rd cubic fourth 4th \
     quartic",
    "path file feff id e0 esh ee e0s s02 so2 amp sigma2 ss2 delr deltar ei third 3rd cubic \
     fourth 4th quartic",
    "next title guess local set end quit include",
];

/// A word Demeter reads is known, whatever is made of it.
#[test]
fn a_feffit_inp_may_have_every_word_of_demeters() {
    let mut tab = Inp::new("inpwords");
    for word in OF_DEMETER.iter().flat_map(|list| list.split_whitespace()) {
        for line in [format!("{word} 1 dr 0.3"), format!("{word} = 1 dr = 0.3")] {
            let (Ok(said) | Err(said)) = tab.load(&format!("{PLAIN}{line}\n"));
            for unknown in [
                format!("a path has no \"{word}\""),
                format!("{word} is not read."),
                format!("{word} is not read;"),
            ] {
                assert!(!said.contains(&unknown), "{line}: {said}");
            }
        }
    }
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// Of a line of settings without a `=`, the first is no path's parameter for
/// having a whole number.
#[test]
fn a_setting_before_others_is_no_parameter_of_a_path() {
    let mut tab = Inp::new("inpblanks");
    let bare = PLAIN.replace("kmin = 3.5 kmax = 11.5\ndk = 0.5\n", "");
    let bare = bare.replace("kweight = 3\n", "");
    for (line, told, held) in [
        ("qmin 2 qmax 12", "", (2.0, 12.0, 1.0, 2)),
        ("qweight 3 dq 2", "", (3.0, 14.0, 2.0, 3)),
        ("qw 3 QMAX, 12", "", (3.0, 12.0, 1.0, 3)),
        ("mkw 2 kw 1", "mkw is not read", (3.0, 14.0, 1.0, 1)),
        ("mkw 2 kw = 1", "mkw is not read", (3.0, 14.0, 1.0, 1)),
        (
            "nerrs 3 iter 5",
            "nerrs is not read; iter is not read",
            (3.0, 14.0, 1.0, 2),
        ),
        ("nerrs 3 noout", "nerrs is not read", (3.0, 14.0, 1.0, 2)),
    ] {
        *tab.0.h.state_mut().feffit.ft_mut() = FtSettings::default();
        let said = tab.load(&format!("{bare}{line}\n")).expect(line);
        let ft = tab.0.h.state_mut().feffit.ft_mut();
        assert_eq!((ft.kmin, ft.kmax, ft.dk, ft.kweight), held, "{line}");
        let named = said.lines().find(|l| l.starts_with("The line "));
        let want = format!("The line \"{line}\": {told}.");
        assert_eq!(named, (!told.is_empty()).then_some(&*want), "{said}");
    }
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// The templates of Demeter write the lines so.
#[test]
fn a_feffit_inp_of_demeter_gives_the_fit_that_xafsviews_gives() {
    let demeter = "\
#  Demeter
 title = Copper foil, kmin = 1
 all    = yes
 format = ascii
 rspout = yes    qspout = yes    kspout = yes
 data   = cu.chi
 bkg    = false
 kmin   = 3.5      kmax = 11.5
 dk     = 0.5  dr   = 0.2  kw   = 3
 rmin   = 1.2      rmax = 3.2
 cormin = 0.25
 guess   Amp  = 0.9
 guess   enot = 1.5
 # skip old = 1
 set     ss = 0.003 * AMP

   path   1    feff0001.dat
   id     1    first shell, reff = 2.55
   s02    1    amp
   e0     1    ENOT
   delr   1    0.01 * REFF
   sigma2 1    SS + 1E-4
 end
 path 9 nothing.dat
";
    let ours = "\
nofit = false
kmin = 3.5 kmax = 11.5 dk = 0.5 rmin = 1.2 rmax = 3.2 dr = 0.2
kweight = 3 iwindo = 1
end
guess Amp = 0.9
guess enot = 1.5
set ss = 0.003 * Amp
path 1 feff0001.dat
s02 1 Amp
e0 1 enot
delR 1 0.01 * reff
sigma2 1 ss + 1E-4
";
    let mut tab = Inp::new("inpdemeter");
    let mut fit = |text: &str, told: &str| {
        let loaded = format!("Loaded inp: 3 variable(s), 1/1 path(s).{told}");
        assert_eq!(tab.load(text), Ok(loaded), "{text}");
        tab.0.call("run_fit", &json!({})).unwrap();
        tab.0.call("get_results", &json!({})).unwrap()
    };
    let want = fit(ours, "");
    assert!(want.contains("enot"), "{want}");
    let windows = "k window = Hanning, R window = Hanning";
    let after_end = "1 line(s) after \"end\" not read.";
    let told = format!("{TOLD}{STAY}\n{after_end}\n{KEPT}{windows}.");
    assert_eq!(fit(demeter, &told), want);
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// FEFFIT and Artemis write `debye(temp, theta)` and `eins(temp, theta)` for
/// the functions that have another name in larch and in the tab.
#[test]
fn the_sigma2_functions_of_a_feffit_inp_are_those_of_the_tab() {
    let mut tab = Inp::new("inpdebye");
    let mut held = |sets: &str, sigma2: &str| {
        let text = PLAIN
            .replace("0.003 * amp", sets)
            .replace("ss + 1E-4", sigma2);
        tab.load(&text).unwrap();
        let params = tab.0.call("set_params", &json!({})).unwrap();
        let ran = tab.0.call("run_fit", &json!({}));
        (params, tab.paths(), ran)
    };
    for name in ["debye", "eins"] {
        let ours = format!("sigma2_{name}(300, 315)");
        let want = held(&ours, &format!("ss + {ours}"));
        assert!(want.2.is_ok(), "{want:?}");
        let upper = name.to_uppercase();
        for call in [format!("{name}(300, 315)"), format!("{upper}(300,  315)")] {
            assert_eq!(held(&call, &format!("ss + {call}")), want, "{call}");
        }
        // A name of the file is what the file says it is.
        for of_file in ["set", "%set"] {
            let sets = format!("0.003\n{of_file} {name} = 0.004");
            for (sigma2, runs) in [("* (1)", true), ("(300, 315)", false)] {
                let sigma2 = format!("{name}{sigma2}");
                let (_, paths, ran) = held(&sets, &sigma2);
                assert_eq!(ran.is_ok(), runs, "{sets}, {sigma2}: {ran:?}");
                assert!(paths[0].contains(&sigma2), "{paths:?}");
                assert!(!paths[0].contains("sigma2_"), "{paths:?}");
            }
        }
    }
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// The tab holds one sill for both ends of a window and a whole k-weight.
#[test]
fn a_setting_the_tab_holds_in_part_is_told() {
    let mut tab = Inp::new("inphalves");
    let said = tab.load(&format!("{PLAIN}dk1 = 1 dk2 = 2\nkw 2.6\nkmax = 1O\n"));
    assert_eq!(
        said.unwrap(),
        "Loaded inp: 3 variable(s), 1/1 path(s). Not every line is read as it stands (see the log).\n\
         The line \"dk1 = 1 dk2 = 2\": dk1 = 1 takes the place of 0.5; dk2 = 2 takes the place of 1.\n\
         The line \"kw 2.6\": kw = 2 takes the place of 3.\n\
         The line \"kmax = 1O\": kmax is not read, as \"1O\" is no number."
    );
    let ft = tab.0.h.state_mut().feffit.ft_mut();
    assert_eq!((ft.dk, ft.kweight, ft.kmax), (2.0, 2, 11.5));
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// A field of the tab takes no number outside its range, whoever gives it.
#[test]
fn a_number_a_field_cannot_hold_is_not_read_and_told() {
    let mut tab = Inp::new("inplimits");
    let whole = KWEIGHT.range;
    let whole = f64::from(*whole.start())..=f64::from(*whole.end());
    let fields = [
        ("kmin", KMIN.range),
        ("kmax", KMAX.range),
        ("dk", DK.range),
        ("rmin", RMIN.range),
        ("rmax", RMAX.range),
        ("dr", DR.range),
        ("kweight", whole),
    ];
    let mut held = |number: &dyn Fn(f64, f64) -> String| {
        let line = |(name, range): &(&str, _)| {
            let range: &std::ops::RangeInclusive<f64> = range;
            format!("{name} = {}", number(*range.start(), *range.end()))
        };
        let lines: Vec<String> = fields.iter().map(line).collect();
        let said = tab.load(&format!("{PLAIN}{}\n", lines.join("\n")));
        let told = said.unwrap().lines().skip(1).map(str::to_owned).collect();
        let ft = tab.0.h.state_mut().feffit.ft_mut();
        let FtSettings { kmin, kmax, dk, .. } = *ft;
        let held = [kmin, kmax, dk, ft.rmin, ft.rmax, ft.dr, ft.kweight.into()];
        (lines, told, held)
    };
    let plain = [3.5, 11.5, 0.5, 1.2, 3.2, 0.2, 3.0];
    let ends = [
        fields.each_ref().map(|(_, range)| *range.start()),
        fields.each_ref().map(|(_, range)| *range.end()),
    ];
    assert_eq!(held(&|lo, _| lo.to_string()).2, ends[0]);
    assert_eq!(held(&|_, hi| hi.to_string()).2, ends[1]);
    for number in [
        &(|lo: f64, _| (lo - 0.1).to_string()) as &dyn Fn(f64, f64) -> String,
        &|_, hi| (hi + 0.1).to_string(),
        &|_, _| "nan".to_owned(),
        &|_, _| "-inf".to_owned(),
        &|_, _| "1e999".to_owned(),
    ] {
        let (lines, told, values): (_, Vec<String>, _) = held(number);
        assert_eq!(values, plain, "{lines:?}");
        let want = lines.iter().zip(&fields).map(|(line, (name, range))| {
            let (_, given) = line.split_once(" = ").unwrap();
            let (lo, hi) = (range.start(), range.end());
            format!("The line \"{line}\": {name} is not read, as {given} is outside {lo}..={hi}.")
        });
        assert_eq!(told, want.collect::<Vec<_>>());
    }
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// A variable starts from a number, and `nan` and `inf` are names like others.
#[test]
fn a_variable_that_is_no_number_is_told() {
    let mut tab = Inp::new("inpnotfinite");
    for value in ["nan", "inf", "1e999", "log(0)", "nowhere"] {
        let said = tab.load(&PLAIN.replace("amp = 0.9", &format!("amp = {value}")));
        assert_eq!(
            said.unwrap(),
            "Loaded inp: 3 variable(s), 1/1 path(s). \
             Guess start value not evaluable, set to 0: amp.",
            "{value}"
        );
        let set = PLAIN.replace("0.003 * amp", value);
        tab.load(&set).unwrap();
        let ran = tab.0.call("run_fit", &json!({}));
        assert!(ran.is_err(), "{value}: {ran:?}");
    }
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// A line without which the fit would be one of another model.
#[test]
fn a_feffit_inp_of_a_model_the_tab_cannot_hold_is_refused_with_its_line() {
    let mut tab = Inp::new("inprefused");
    tab.load(PLAIN).unwrap();
    let held = |tab: &mut Inp| {
        let feffit = &mut tab.0.h.state_mut().feffit;
        let settings = feffit.ft_mut().clone();
        (settings, tab.0.call("set_params", &json!({})), tab.paths())
    };
    let want = held(&mut tab);
    let of_all = "a path is numbered by a whole number";
    for (line, why) in [
        ("next data set", "XAFSView holds one data set"),
        ("NEXT", "XAFSView holds one data set"),
        ("include more.inp", "a file it includes is not read"),
        ("include: more.inp", "a file it includes is not read"),
        ("local x = 0.1", "XAFSView has no local variables"),
        ("path 2.5 feff0002.dat", of_all),
        ("path feff0002.dat", of_all),
        ("e0 one enot", of_all),
        ("dphase 1 0.1", "a path has no \"dphase\""),
        ("dphase 0 0.1", "a path has no \"dphase\""),
        ("dphase 1 amp", "a path has no \"dphase\""),
        ("dphase 1 1.0d-3", "a path has no \"dphase\""),
        ("dphase 1 0.1 * enot", "a path has no \"dphase\""),
        ("dphase 1 debye(300, 315)", "a path has no \"dphase\""),
    ] {
        // Of two such lines the first is the one that is named.
        let text = format!("kmin = 1\n{PLAIN}{line} ! more\nnext\n");
        let said = tab.load(&text).unwrap_err();
        let inp = tab.0.dir.join("fit.inp");
        let want_said = format!(
            "Did not load {}: {why}, and it has the line \"{line}\".",
            inp.display()
        );
        assert_eq!(said, want_said);
        assert_eq!(tab.0.h.state().status.line(), want_said);
        assert!(held(&mut tab) == want, "{line}");
    }
    // One of these is no sign of a feffit.inp.
    for s02 in ["S02 1.0", "S02 1"] {
        let why = tab.load(&format!("EXCHANGE 0 1.0 0.5\n{s02}\n"));
        let why = why.unwrap_err();
        assert!(why.contains("so it is not a feffit.inp"), "{why}");
    }
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// What the tab leaves out of a file, the fit being that of the file's model.
#[test]
fn a_line_of_a_feffit_inp_that_is_not_read_is_told() {
    let mut tab = Inp::new("inptold");
    tab.load(PLAIN).unwrap();
    let want = tab.paths();
    for (lines, told) in [
        (
            "epsdat = 0.001",
            "The line \"epsdat = 0.001\": epsdat is not read.",
        ),
        (
            "kmin = 3.5 mkw = 2 kmax = 11.5",
            "The line \"kmin = 3.5 mkw = 2 kmax = 11.5\": mkw is not read.",
        ),
        ("kw = 3, 2", "The line \"kw = 3, 2\": 2 is not read."),
        (
            "bkg = yes",
            "The line \"bkg = yes\": bkg is not read: the fit is without a refined background.",
        ),
        (
            "iwindo = 2",
            "The line \"iwindo = 2\": iwindo is not read, as XAFSView knows only 1, the Hanning \
             window.",
        ),
        ("guess more", "The line \"guess more\": guess is not read."),
        ("third 1", "The line \"third 1\": third has no value."),
        (
            "s02 1 1",
            "The line \"s02 1 1\": s02 = 1 takes the place of amp.",
        ),
        ("%set more", "The line \"%set more\": it defines nothing."),
        (
            "end\n# no line\n\nguess more = 1\npath 2 feff0002.dat\n%set b = 2",
            "3 line(s) after \"end\" not read.",
        ),
    ] {
        let said = tab.load(&format!("{PLAIN}{lines}\n"));
        let loaded = "Loaded inp: 3 variable(s), 1/1 path(s).";
        assert_eq!(said, Ok(format!("{loaded}{TOLD}\n{told}")), "{lines}");
        if !lines.starts_with("s02") {
            assert_eq!(tab.paths(), want, "{lines}");
        }
    }
    for silent in [
        "title = any foo 1 text",
        "id 1 first shell",
        "title: Cu foil, kmin = 9",
        "Title; kmin = 9",
        "title-page kmin = 9",
        "titles kmin = 9",
        "id: 1 first shell, kmin = 9",
        "noout id: first shell, kmin = 9",
        "data: C:\\My Files\\2 local foils.chi",
        "bkg = false",
        "allout = yes, format = ascii out = a b.fit",
        "noout",
        "cormin 0.1 rlast = 6",
        "data = C:\\My Files\\2 local foils.chi",
    ] {
        let said = tab.load(&format!("{PLAIN}{silent}\n")).unwrap();
        assert_eq!(said, "Loaded inp: 3 variable(s), 1/1 path(s).", "{silent}");
        assert_eq!(tab.0.h.state_mut().feffit.ft_mut().kmin, 3.5, "{silent}");
    }
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// The name of a file may have blanks, and FEFFIT reads a setting after any.
#[test]
fn a_setting_found_in_a_files_name_is_told() {
    let mut tab = Inp::new("inpinname");
    let fit = PLAIN.replace("nofit = false\n", "");
    let what = "is taken as a setting, not as part of a file's name";
    for (line, set, name, runs) in [
        (
            "data = Cu nofit 2.chi",
            "nofit",
            "2.chi",
            (false, FitSpace::Q),
        ),
        (
            "out = Cu nofit x.fit",
            "nofit",
            "x.fit",
            (false, FitSpace::Q),
        ),
        (
            "data = Cu, NoFit, no.chi",
            "NoFit",
            "no.chi",
            (false, FitSpace::Q),
        ),
        (
            "data = Cu kspfit 2.chi",
            "kspfit",
            "2.chi",
            (true, FitSpace::K),
        ),
        (
            "data = Cu fit_space k b.chi",
            "fit_space",
            "b.chi",
            (true, FitSpace::K),
        ),
        (
            "data = Cu kmin 3.5 b.chi",
            "kmin",
            "b.chi",
            (true, FitSpace::Q),
        ),
    ] {
        let said = tab.load(&format!("{fit}{line}\n")).unwrap();
        let told = format!("The line \"{line}\": {set} {what}; {name} is not read.");
        assert_eq!(said.lines().nth(1), Some(&*told), "{said}");
        let ran = tab.0.call("run_fit", &json!({})).unwrap();
        let space = tab.0.h.state_mut().feffit.ft_mut().fitspace;
        assert!(
            (!ran.contains(": No fit: "), space) == runs,
            "{line}: {ran}"
        );
    }
    // One that takes the place of another is told in a name like elsewhere.
    for line in ["nofit", "data = cu.chi nofit", "data = Cu nofit"] {
        let said = tab.load(&format!("{PLAIN}{line}\n")).unwrap();
        let told = format!("The line \"{line}\": nofit = true takes the place of false.");
        assert_eq!(said.lines().nth(1), Some(&*told), "{said}");
    }
    // Without a value it can be read with, a word is one of the name.
    for line in [
        "data = cu.chi nofit",
        "data = cu.chi nofit no kmin 3.5",
        "data = Cu kmin 2.chi",
        "data = Cu fit_space q.chi",
    ] {
        let said = tab.load(&format!("{fit}{line}\n")).unwrap();
        assert_eq!(said, "Loaded inp: 3 variable(s), 1/1 path(s).", "{line}");
    }
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

#[test]
fn a_path_without_a_line_that_names_its_file_is_named() {
    let mut tab = Inp::new("inpnofile");
    let said = tab.load(&format!("{PLAIN}e0 2 enot\npath 3 gone.dat\npath 4\n"));
    assert_eq!(
        said.unwrap_err(),
        "Loaded inp: 3 variable(s), 1/4 path(s) (3 file(s) not loaded).\n\
         path 2 has lines, but none that names its feff path file\n\
         path 3, gone.dat: feff path file not found\n\
         path 4 has lines, but none that names its feff path file"
    );
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// A file describes the whole fit: of the one loaded before it nothing is left
/// but the settings that are named as kept.
#[test]
fn a_feffit_inp_gives_the_same_tab_whatever_was_loaded_before() {
    let mut tab = Inp::new("inpafter");
    let paths = "path 1 feff0001.dat\npath 2 feff0002.dat\n";
    let files = [
        PLAIN.to_owned(),
        format!("guess amp = 0.9\ns02 0 amp\n{paths}"),
        format!("nofit = true\nnodegen\niwindo = 1\n%set twice = 2 * amp\nset amp = 1\n{paths}"),
        format!("kspfit\nkmin 2 kmax 9 dk 2\nrmin 0.5 rmax 5 dr 1\nkw 1\nset x = 1\n{paths}"),
        "qspfit\nkmin = 4.5\nset amp = 0.7\n".to_owned(),
    ];
    let new_tab = |tab: &mut Inp| {
        let feffit = &mut tab.0.h.state_mut().feffit;
        *feffit = FeffitUi::default();
        feffit.ft_mut().kwindow = Window::Kaiser;
    };
    for file in &files {
        for before in &files {
            new_tab(&mut tab);
            tab.load(before).unwrap();
            let held = tab.0.h.state_mut().feffit.ft_mut().clone();
            let said = tab.load(file).unwrap();
            let after_it = tab.0.h.state().feffit.fit_inputs();
            new_tab(&mut tab);
            tab.load(file).unwrap();
            let ft = tab.0.h.state_mut().feffit.ft_mut();
            let kept = said.split_once(KEPT).map_or("", |(_, kept)| kept);
            for name in kept
                .split_terminator([',', '.'])
                .filter_map(|k| k.split_once(" = "))
            {
                match name.0.trim() {
                    "kmin" => ft.kmin = held.kmin,
                    "kmax" => ft.kmax = held.kmax,
                    "dk" => ft.dk = held.dk,
                    "rmin" => ft.rmin = held.rmin,
                    "rmax" => ft.rmax = held.rmax,
                    "dr" => ft.dr = held.dr,
                    "kweight" => ft.kweight = held.kweight,
                    "k window" => ft.kwindow = held.kwindow,
                    "R window" => ft.rwindow = held.rwindow,
                    other => panic!("{other} is kept"),
                }
            }
            let alone = tab.0.h.state().feffit.fit_inputs();
            assert!(after_it == alone, "after\n{before}\nthe file\n{file}{said}");
        }
    }
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// A setting is kept, and named with its value, where no value is read for it:
/// there is none, or the tab cannot hold it.
#[test]
fn a_setting_a_feffit_inp_does_not_give_is_named_with_the_value_that_stays() {
    let mut tab = Inp::new("inpkept");
    let loaded = "Loaded inp: 1 variable(s), 0/0 path(s).";
    let said = tab.load("set a = 1\n").unwrap();
    let all = "kmin = 3, kmax = 14, dk = 1, rmin = 1.4, rmax = 3, dr = 0, kweight = 2, \
               k window = Hanning, R window = Hanning";
    assert_eq!(said, format!("{loaded}{STAY}\n{KEPT}{all}."));
    let bare = tab.0.h.state().feffit.fit_inputs();
    tab.load("nofit = false\nfit_space = r\nset a = 1\n")
        .unwrap();
    assert!(tab.0.h.state().feffit.fit_inputs() == bare, "a fit in R");
    let given = "kmin 4 dk 2 rmin 1 rmax 4 dr 0.5 kw 3 iwindo 1\n";
    let said = tab.load(&format!("{given}kmax = 22\nset a = 1\n")).unwrap();
    let line = "The line \"kmax = 22\": kmax is not read, as 22 is outside 6..=20.";
    assert_eq!(
        said,
        format!("{loaded}{TOLD}{STAY}\n{line}\n{KEPT}kmax = 14.")
    );
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// What a load says where the log tells of a fit that would stop.
const STOPS: &str = " A fit would stop (see the log).";

/// The sentences of a load's log on what stops a fit.
fn stops_in(said: &str) -> Vec<&str> {
    let mut stops: Vec<_> = said
        .lines()
        .filter(|l| l.contains(": a fit stops at it: ") || l.starts_with("A fit stops: "))
        .collect();
    stops.sort_unstable();
    stops
}

/// What stops the fit is told as the file is loaded, each with its line, and
/// nothing is told of a file whose fit runs. The file loads whole either way.
#[test]
fn what_of_a_feffit_inp_stops_a_fit_is_told_as_it_is_loaded() {
    const UNUSED: &str =
        "fix or remove them (an unused variable makes every uncertainty undefined)";
    let of = |line: &str, why: &str| format!("The line \"{line}\": a fit stops at it: {why}.");
    let unknown = |line: &str, name: &str, of_none: &str| {
        of(line, &format!("parameter '{name}': unknown {of_none}"))
    };
    let in_path = |line: &str, path: &str, of_none: &str| {
        let why = format!("{path}: path parameter expression: unknown {of_none}");
        of(line, &why)
    };
    let unused = |line: &str, name: &str| {
        let why = format!("varied parameter(s) not used by any path: {name} — {UNUSED}");
        of(line, &why)
    };
    let twice = |line: &str, name: &str, prev: &str, by: &str| {
        of(line, &format!("`{name}` is defined twice: {prev} and {by}"))
    };
    let (global, function) = ("a global variable", "a user function");
    let first = "path 1, feff0001.dat";
    let second = "path 2, feff0002.dat";

    let cases: Vec<(&str, Vec<String>)> = vec![
        // What a fit takes.
        ("%set ss9 = debye(300, 315)", vec![]),
        ("%set b9 = 2 * AMP", vec![]),
        ("%set spare = 1", vec![]),
        ("set b9 = log(0)", vec![]),
        // A definition.
        (
            "%set b9 = 0.5 % half",
            vec![unknown("%set b9 = 0.5 % half", "b9", "variable 'half'")],
        ),
        (
            "%set b9 = 0.5 % half ! note",
            vec![unknown(
                "%set b9 = 0.5 % half ! note",
                "b9",
                "variable 'half'",
            )],
        ),
        (
            "set b9 = nowhere",
            vec![unknown("set b9 = nowhere", "b9", "variable 'nowhere'")],
        ),
        (
            "set b9 = etok(3)\n%set b8 = coth(2)\nset b7 = 2 3",
            vec![
                unknown("set b9 = etok(3)", "b9", "function 'etok'"),
                unknown("%set b8 = coth(2)", "b8", "function 'coth'"),
                of(
                    "set b7 = 2 3",
                    "parameter 'b7': parse error: trailing tokens after expression: [Num(3.0)]",
                ),
            ],
        ),
        // An expression of a path.
        (
            "sigma2 1 ss + gone",
            vec![in_path("sigma2 1 ss + gone", first, "variable 'gone'")],
        ),
        (
            "path 2 feff0002.dat\ndelr 2 foo(1)",
            vec![in_path("delr 2 foo(1)", second, "function 'foo'")],
        ),
        // A line of path 0 is one line, however many paths it is of.
        (
            "path 2 feff0002.dat\npath 3 feff0001.dat\ne0 0 gone\ndelr 0 gone + 1",
            vec![
                in_path("e0 0 gone", second, "variable 'gone'"),
                in_path("delr 0 gone + 1", second, "variable 'gone'"),
            ],
        ),
        // A name that is not free.
        (
            "guess amp = 1\n%set amp = 2\nset amp = 4",
            vec![
                twice("guess amp = 1", "amp", global, global),
                twice("set amp = 4", "amp", global, global),
                twice("%set amp = 2", "amp", global, function),
            ],
        ),
        // FEFFIT tells no name from another by its case.
        (
            "set AMP = 0.5\ns02 1 Amp",
            vec![twice("set AMP = 0.5", "amp", global, global)],
        ),
        (
            "%set B9 = 1\n%set b9 = 2\n%set eNot = 3",
            vec![
                twice("%set b9 = 2", "B9", function, function),
                twice("%set eNot = 3", "enot", global, function),
            ],
        ),
        (
            "set c = a\nset a = b\n%set b = a * enot",
            vec![of("set a = b", "constraint cycle among: c, a, b")],
        ),
        // A guess no path reads, but not one that a wrong line reads.
        ("guess spare = 1", vec![unused("guess spare = 1", "spare")]),
        (
            "guess t = 300\nguess u = 1\nset x = gone * t\nsigma2 1 x + u + nowhere",
            vec![
                unknown("set x = gone * t", "x", "variable 'gone'"),
                in_path("sigma2 1 x + u + nowhere", first, "variable 'nowhere'"),
            ],
        ),
        // The ranges, beside what else there is.
        (
            "kmin = 8 kmax = 6\nset b9 = nowhere",
            vec![
                "A fit stops: kmax must be 0 or more, and a kstep or more above kmin.".to_owned(),
                unknown("set b9 = nowhere", "b9", "variable 'nowhere'"),
            ],
        ),
        // A value.
        (
            "sigma2 1 1e200",
            vec![format!(
                "A fit stops: {first}: sigma2 must be a number between -1e12 and 1e12."
            )],
        ),
        (
            "sigma2 1 1/0",
            vec![
                "A fit stops: the model turned NaN or infinite at the values amp = 0.9000, \
                 enot = 1.5000; start nearer, or set a min or max on a variable that ran off."
                    .to_owned(),
            ],
        ),
    ];
    let mut tab = Inp::new("inpstops");
    for (lines, mut told) in cases {
        let said = tab.load(&format!("{PLAIN}{lines}\n")).unwrap();
        told.sort_unstable();
        assert_eq!(stops_in(&said), told, "{lines}\n{said}");
        let status = said.lines().next().unwrap();
        assert_eq!(
            status.contains(STOPS),
            !told.is_empty(),
            "{lines}: {status}"
        );
        let ran = tab.0.call("run_fit", &json!({}));
        assert_eq!(ran.is_ok(), told.is_empty(), "{lines}: {ran:?}");
    }
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// The guess of a path whose file is not there is not told as one no path
/// reads: the missing file is what is told.
#[test]
fn a_guess_of_a_path_that_is_not_loaded_is_not_told_as_unused() {
    let mut tab = Inp::new("inpstopsnofile");
    let lines = "guess far = 0.01\npath 2 gone.dat\ndelr 2 far\nset b9 = nowhere\n";
    let why = tab.load(&format!("{PLAIN}{lines}")).unwrap_err();
    assert!(why.contains("path 2, gone.dat"), "{why}");
    let told = "The line \"set b9 = nowhere\": a fit stops at it: \
                parameter 'b9': unknown variable 'nowhere'.";
    assert_eq!(stops_in(&why), [told], "{why}");
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}

/// A file that asks for the model alone loads as it is, and what would stop
/// its fit is a note.
#[test]
fn a_feffit_inp_without_a_fit_is_told_what_would_stop_one() {
    let mut tab = Inp::new("inpstopsnofit");
    let text = PLAIN.replace("nofit = false", "nofit = true") + "guess spare = 1\n";
    let said = tab.load(&text).unwrap();
    assert_eq!(
        said,
        format!(
            "Loaded inp: 4 variable(s), 1/1 path(s).{STOPS}\n\
             The line \"guess spare = 1\": a fit stops at it: varied parameter(s) not used by any \
             path: spare — fix or remove them (an unused variable makes every uncertainty undefined)."
        )
    );
    tab.0.call("run_fit", &json!({})).unwrap();
    std::fs::remove_dir_all(&tab.0.dir).unwrap();
}
