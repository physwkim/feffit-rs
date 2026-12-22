//! Parse a `feff.inp`'s `TITLE` / `EDGE` / `POTENTIALS` / `ATOMS` cards back
//! into structured data — for round-tripping and for the 3D site viewer.
//!
//! This is a *reader* for the cards XAFSView cares about, not a full FEFF input
//! validator: its other cards (`SCF`, `EXCHANGE`, `RPATH`, …) are skipped,
//! and only the geometry-bearing cards are retained.

use crate::feffinp::crystal::Potential;
use crate::feffinp::element::z_to_symbol;
use crate::feffinp::{Edge, Error};

/// One atom parsed from an `ATOMS` card row.
#[derive(Debug, Clone, PartialEq)]
pub struct FeffAtom {
    pub xyz: [f64; 3],
    pub ipot: usize,
    pub tag: String,
    /// The listed distance column, if present.
    pub distance: Option<f64>,
}

/// The geometry-bearing contents of a `feff.inp`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FeffInp {
    pub title: Vec<String>,
    pub edge: Option<Edge>,
    pub potentials: Vec<Potential>,
    pub atoms: Vec<FeffAtom>,
}

/// Which data section the parser is currently reading rows from.
#[derive(Clone, Copy, PartialEq)]
enum Section {
    None,
    Potentials,
    Atoms,
}

/// FEFF10's cards by the letters it matches.
const CARDS: [&str; 115] = [
    "ATOM", "HOLE", "OVER", "CONT", "EXCH", "ION", "TITL", "FOLP", "RPAT", "RMAX", "DEBY", "RMUL",
    "SS", "PRIN", "POTE", "NLEG", "CRIT", "NOGE", "IORD", "PCRI", "SIG2", "XANE", "CORR", "AFOL",
    "EXAF", "POLA", "ELLI", "RGRI", "RPHA", "NSTA", "NOHO", "SIG3", "JUMP", "MBCO", "SPIN", "EDGE",
    "SCF", "FMS", "LDOS", "INTE", "CFAV", "S02", "XES", "DANE", "FPRI", "RSIG", "XNCD", "XMCD",
    "MULT", "UNFR", "TDLD", "PMBS", "PLAS", "MPSE", "SO2C", "SFCO", "SELF", "SFSE", "ELNE", "EXEL",
    "MAGI", "ABSO", "SYMM", "REAL", "RECI", "SGRO", "LATT", "KMES", "STRF", "BAND", "CORE", "MARK",
    "TARG", "EGRI", "COOR", "EXTP", "CHBR", "CHSH", "DIMS", "NRIX", "LJMA", "LDEC", "SETE", "EPS0",
    "OPCO", "NUMD", "PREP", "EGAP", "CHWI", "MDFF", "REST", "CONF", "SCRE", "CIF", "EQUI", "COMP",
    "RHOZ", "CGRI", "CORV", "SIGG", "TEMP", "DENS", "RIXS", "RLPR", "ICOR", "HUBB", "CRPA", "FULL",
    "SCXC", "HIGH", "SCFT", "WARN", "SCFR", "TOLS", "END",
];

/// The card of [`CARDS`] that a line's first word names. FEFF compares four
/// letters, so a shorter card has to be the whole word.
pub(crate) fn card(word: &str) -> Option<&'static str> {
    let end = word.char_indices().nth(4).map_or(word.len(), |(i, _)| i);
    CARDS
        .into_iter()
        .find(|c| c.eq_ignore_ascii_case(&word[..end]))
}

/// A line without its comment.
fn uncommented(line: &str) -> &str {
    let line = line.trim();
    if line.starts_with(['#', '%', ';']) {
        return "";
    }
    line.split('*').next().unwrap_or("").trim_end()
}

/// The words of a line as FEFF splits it, none for a blank line or a comment:
/// a comma parts two words like a blank, and two commas have an empty word
/// between them.
pub(crate) fn words(line: &str) -> Vec<&str> {
    let line = uncommented(line);
    let mut words = Vec::new();
    if line.is_empty() {
        return words;
    }
    for part in line.trim_end_matches(',').split(',') {
        if part.trim().is_empty() {
            words.push("");
        } else {
            words.extend(part.split_whitespace());
        }
    }
    words
}

impl FeffInp {
    /// The potential declaration for `ipot`, if present.
    pub fn potential(&self, ipot: usize) -> Option<&Potential> {
        self.potentials.iter().find(|p| p.ipot == ipot)
    }

    /// Parse `feff.inp` text up to its `END`. Comment lines (`*`, `#`, `%` or
    /// `;` first) and inline trailing `*…` comments are stripped. A card, by
    /// the first four letters FEFF10 knows it by, ends the list above it. Any
    /// other line of `POTENTIALS` or `ATOMS` is a row: one that FEFF cannot
    /// read is an error that names its line. So is a text without an atom.
    pub fn parse(text: &str) -> Result<FeffInp, Error> {
        let mut out = FeffInp::default();
        let mut section = Section::None;

        for (i, raw) in text.lines().enumerate() {
            let tokens = words(raw);
            let Some(first) = tokens.first() else {
                continue;
            };
            let Some(card) = card(first) else {
                let at_line = |e| Error::Parse(format!("line {}: {e}", i + 1));
                match section {
                    Section::Potentials => out
                        .potentials
                        .push(parse_potential(&tokens).map_err(at_line)?),
                    Section::Atoms => out.atoms.push(parse_atom(&tokens).map_err(at_line)?),
                    Section::None => {}
                }
                continue;
            };

            match card {
                "TITL" => {
                    section = Section::None;
                    let rest = uncommented(raw)
                        .split_once(char::is_whitespace)
                        .map(|x| x.1)
                        .unwrap_or("")
                        .trim();
                    if !rest.is_empty() {
                        out.title.push(rest.to_owned());
                    }
                }
                "EDGE" => {
                    section = Section::None;
                    if let Some(t) = tokens.get(1) {
                        out.edge = Edge::from_str_ci(t);
                    }
                }
                "HOLE" => {
                    section = Section::None;
                    // HOLE index: 1=K, 2=L1, 3=L2, 4=L3.
                    if let Some(n) = tokens.get(1).and_then(|t| t.parse::<u32>().ok()) {
                        out.edge = match n {
                            1 => Some(Edge::K),
                            2 => Some(Edge::L1),
                            3 => Some(Edge::L2),
                            4 => Some(Edge::L3),
                            _ => out.edge,
                        };
                    }
                }
                "POTE" => section = Section::Potentials,
                "ATOM" => section = Section::Atoms,
                "END" => break,
                _ => section = Section::None,
            }
        }
        if out.atoms.is_empty() {
            return Err(Error::Parse("no ATOMS card with an atom".to_owned()));
        }
        Ok(out)
    }
}

/// Parse a `POTENTIALS` row: `ipot  Z  [tag]`.
fn parse_potential(tokens: &[&str]) -> Result<Potential, String> {
    let [ipot, z, rest @ ..] = tokens else {
        return Err("a potential needs ipot and Z".to_owned());
    };
    let ipot = parse_ipot(ipot)?;
    let z = z.parse().map_err(|_| format!("bad atomic number `{z}`"))?;
    let tag = rest
        .first()
        .copied()
        .or_else(|| z_to_symbol(z))
        .unwrap_or_default()
        .to_owned();
    Ok(Potential { ipot, z, tag })
}

fn parse_ipot(t: &str) -> Result<usize, String> {
    t.parse().map_err(|_| format!("bad ipot `{t}`"))
}

/// A finite number, with Fortran's `d` for its exponent too.
fn finite(t: &str) -> Option<f64> {
    let v = t.parse().or_else(|_| t.replace(['d', 'D'], "e").parse());
    v.ok().filter(|v: &f64| v.is_finite())
}

/// Parse an `ATOMS` row: `x  y  z  ipot  [tag]  [distance]`.
fn parse_atom(tokens: &[&str]) -> Result<FeffAtom, String> {
    let [x, y, z, ipot, rest @ ..] = tokens else {
        return Err("an atom needs x, y, z and ipot".to_owned());
    };
    let place = |t: &str| finite(t).ok_or_else(|| format!("bad coordinate `{t}`"));
    Ok(FeffAtom {
        xyz: [place(x)?, place(y)?, place(z)?],
        ipot: parse_ipot(ipot)?,
        tag: rest.first().copied().unwrap_or_default().to_owned(),
        distance: rest.get(1).and_then(|s| finite(s)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
 * a comment line
 TITLE copper test
 HOLE 1
 EDGE  K
 S02   1.0
 CONTROL 1 1 1 1 1 1
 RMAX  5.0

 POTENTIALS
 *  ipot  Z  tag
     0   29  Cu
     1   29  Cu

 ATOMS
 *   x        y        z     ipot tag    distance
    0.00000  0.00000  0.00000  0  Cu1    0.00000
    1.80500  1.80500  0.00000  1  Cu     2.55266  * Cu.1
   -1.80500 -1.80500  0.00000  1  Cu     2.55266
 END
 * trailing comment
";

    #[test]
    fn parses_sample() {
        let f = FeffInp::parse(SAMPLE).expect("parse");
        assert_eq!(f.title, vec!["copper test".to_owned()]);
        // EDGE K overrides HOLE 1 (both map to K here anyway).
        assert_eq!(f.edge, Some(Edge::K));
        assert_eq!(f.potentials.len(), 2);
        assert_eq!(f.potential(0).unwrap().z, 29);
        assert_eq!(f.atoms.len(), 3);
        assert_eq!(f.atoms[0].ipot, 0);
        assert_eq!(f.atoms[0].tag, "Cu1");
        assert_eq!(f.atoms[1].distance, Some(2.55266));
        assert!((f.atoms[1].xyz[0] - 1.805).abs() < 1e-9);
    }

    #[test]
    fn hole_maps_to_edge_when_no_edge_card() {
        let text = " HOLE 3\n ATOMS\n 0 0 0 0 Fe\n END\n";
        let f = FeffInp::parse(text).expect("parse");
        assert_eq!(f.edge, Some(Edge::L2));
        assert_eq!(f.atoms.len(), 1);
        assert_eq!(f.atoms[0].distance, None);
    }

    #[test]
    fn only_a_card_of_feff_ends_a_list() {
        let read = |line: &str| {
            let text = format!(" ATOMS\n 0 0 0 0 Fe\n {line}\n 1 0 0 1 O\n END\n");
            FeffInp::parse(&text)
        };
        for line in ["RPATH 7.0", "rpat 7.0", "SCF 4", "s02,1"] {
            assert_eq!(read(line).expect(line).atoms.len(), 1, "{line}");
        }
        for line in ["RPTH 7.0", "SCFX 4", "RPA 7.0", "Fe 1 0 0 1"] {
            let e = read(line).expect_err(line).to_string();
            assert!(e.contains("line 3: "), "{line}: {e}");
        }
    }

    #[cfg(feature = "feff10")]
    #[test]
    fn the_cards_are_those_of_feff10() {
        let letters: Vec<char> = ('A'..='Z').chain('0'..='9').collect();
        let known = |word: &String| {
            let e = feff10::FeffInput::parse(word).err();
            !e.is_some_and(|e| e.to_string().contains("unrecognized keyword"))
        };
        let known_from = |first: char| {
            let mut words = vec![first.to_string()];
            let mut found: Vec<String> = words.iter().filter(|w| known(w)).cloned().collect();
            for _ in 1..4 {
                words = words
                    .iter()
                    .flat_map(|w| letters.iter().map(move |c| format!("{w}{c}")))
                    .collect();
                found.extend(words.iter().filter(|w| known(w)).cloned());
            }
            found
        };
        let mut found: Vec<String> = std::thread::scope(|s| {
            let runs = letters.iter().map(|&c| s.spawn(move || known_from(c)));
            let runs: Vec<_> = runs.collect();
            runs.into_iter().flat_map(|r| r.join().unwrap()).collect()
        });
        let mut cards = CARDS.map(str::to_owned).to_vec();
        found.sort();
        cards.sort();
        assert_eq!(cards, found);
    }
}
