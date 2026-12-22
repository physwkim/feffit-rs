//! Parse a `feff.inp`'s `TITLE` / `EDGE` / `POTENTIALS` / `ATOMS` cards back
//! into structured data — for round-tripping and for the 3D site viewer.
//!
//! This is a *reader* for the cards XAFSView cares about, not a full FEFF input
//! validator: unrecognised cards (`SCF`, `EXCHANGE`, `RPATH`, …) are skipped,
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

/// True if a line that begins with `t` is a card, not a row of the card above.
fn is_card(t: &str) -> bool {
    t.starts_with(|c: char| c.is_ascii_alphabetic()) && t.parse::<f64>().is_err()
}

/// The words of a line as FEFF splits it: a comma parts two words like a blank,
/// and two commas have an empty word between them.
fn words(line: &str) -> Vec<&str> {
    let mut words = Vec::new();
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
    /// `;` first) and inline trailing `*…` comments are stripped; unrecognised
    /// cards end the current data section. A row of `POTENTIALS` or `ATOMS`
    /// that FEFF cannot read is an error that names its line, and so is a text
    /// without an atom.
    pub fn parse(text: &str) -> Result<FeffInp, Error> {
        let mut out = FeffInp::default();
        let mut section = Section::None;

        for (i, raw) in text.lines().enumerate() {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with(['*', '#', '%', ';']) {
                continue;
            }
            // Strip an inline trailing comment (`… * site_info`).
            let line = trimmed.split('*').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let tokens = words(line);
            let first = tokens[0];

            if !is_card(first) {
                let at_line = |e| Error::Parse(format!("line {}: {e}", i + 1));
                match section {
                    Section::Potentials => out
                        .potentials
                        .push(parse_potential(&tokens).map_err(at_line)?),
                    Section::Atoms => out.atoms.push(parse_atom(&tokens).map_err(at_line)?),
                    Section::None => {}
                }
                continue;
            }

            // Otherwise the line is a card keyword.
            match first.to_ascii_uppercase().as_str() {
                "TITLE" => {
                    section = Section::None;
                    let rest = line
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
                "POTENTIALS" => section = Section::Potentials,
                "ATOMS" => section = Section::Atoms,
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

fn finite(t: &str) -> Option<f64> {
    t.parse().ok().filter(|v: &f64| v.is_finite())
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
    fn unknown_card_ends_section() {
        // An `RPATH` card between ATOMS rows must end the ATOMS section so the
        // `7.0` argument is not mistaken for an atom.
        let text = " ATOMS\n 0 0 0 0 Fe\n RPATH 7.0\n 1 0 0 1 O\n END\n";
        let f = FeffInp::parse(text).expect("parse");
        assert_eq!(f.atoms.len(), 1, "second row is after a card, not in ATOMS");
    }
}
