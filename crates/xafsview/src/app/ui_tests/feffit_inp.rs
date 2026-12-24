//! What the Feffit tab holds of a `feffit.inp`, and what of it is said to be
//! left out.

use serde_json::json;

use super::*;
use crate::feffit_ui::FtSettings;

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

/// A `feffit.inp` with one line of each kind, as XAFSView spells them.
const PLAIN: &str = "\
nofit = false
kmin = 3.5 kmax = 11.5
dk = 0.5
rmin = 1.2 rmax = 3.2
dr = 0.2
kweight = 3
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
        ("guess enot = 1.5", &["guess enot 1.5", "GUESS enot, 1.5"]),
        (
            "path 1 feff0001.dat",
            &[
                "feff 1 feff0001.dat",
                "file 1 feff0001.dat",
                "Path, 1, feff0001.dat",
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
kweight = 3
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
    let mut fit = |text: &str| {
        let loaded = "Loaded inp: 3 variable(s), 1/1 path(s).";
        assert_eq!(tab.load(text).as_deref(), Ok(loaded), "{text}");
        tab.0.call("run_fit", &json!({})).unwrap();
        tab.0.call("get_results", &json!({})).unwrap()
    };
    let want = fit(ours);
    assert!(want.contains("enot"), "{want}");
    assert_eq!(fit(demeter), want);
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
