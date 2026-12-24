//! What the Feffit tab holds of a `feffit.inp`, and what of it is said to be
//! left out.

use serde_json::json;

use super::*;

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
