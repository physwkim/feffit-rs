//! Which absorber and edge a spectrum is of, one answer for every window that
//! starts from it.

use std::fmt;

use feffit::nxxas::{Known, KnownBy};
use feffit::xasdata::process::align::AlignWith;
use feffit::xasdata::process::e0::recorded_edge;
use feffit::xasdata::{Absorber, XasGroup};
use rmcp::schemars::Schema;
use xraydb::XrayDb;

/// The edges a spectrum is taken for, and Self-absorption corrects at. Athena
/// tells the first four apart.
pub const EDGES: [&str; 5] = ["K", "L1", "L2", "L3", "M5"];

/// How far, in eV, a measured E0 lies from the tabulated energy of its edge at
/// most: the chemical shift and the monochromator's offset. Demeter takes an
/// E0 this far off for a wrong one (`use_atomic`), and no two edges of an
/// element above 1.2 keV are as close.
const NEAR: f64 = 25.0;

/// How far apart, in eV, the E0s of two spectra of one edge lie at most.
pub const SAME_EDGE: f64 = 2.0 * NEAR;

/// Where the nearest edge of the first element is commonly the edge of the
/// second, a little below it: Demeter's exceptions (Data/Mu.pm `find_edge`),
/// then Y L2 to Nd L2 by the same rule.
const TAKEN_FOR: [[(&str, &str); 2]; 14] = [
    [("Nd", "L1"), ("Fe", "K")],
    [("Sm", "L1"), ("Co", "K")],
    [("Er", "L3"), ("Ni", "K")],
    [("Ce", "L1"), ("Mn", "K")],
    [("Ir", "L1"), ("Bi", "L3")],
    [("Tl", "L3"), ("Se", "K")],
    [("Pb", "L2"), ("Rb", "K")],
    [("Ba", "L1"), ("Cr", "K")],
    [("Bk", "L2"), ("Pd", "K")],
    [("Y", "L2"), ("P", "K")],
    [("Y", "L1"), ("Nb", "L3")],
    [("Zr", "L1"), ("Mo", "L3")],
    [("In", "L2"), ("Sn", "L3")],
    [("Nd", "L2"), ("Sm", "L3")],
];

/// What [`told`] does, for the texts of every window and tool that takes its
/// edge.
pub const RULE: &str = "The absorber's edge is the one an Athena project names, where \
     E0 is within 25 eV of it, or within 25 eV of no edge and the data reach it; or \
     that element's edge within 25 eV of E0. Else it is the K or L edge nearest E0, \
     or a nearer M5 edge where none of those is within 25 eV, but for Athena's \
     exceptions for edges rarely measured (7130 eV is Fe K, not Nd L1).";

/// End the doc of an MCP argument with [`RULE`].
pub fn rule(schema: &mut Schema) {
    let doc = schema.get("description").and_then(|d| d.as_str());
    let doc = format!("{} {RULE}", doc.unwrap_or_default());
    schema.insert("description".to_owned(), doc.into());
}

/// A tabulated edge.
#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    pub element: String,
    pub label: &'static str,
    pub energy: f64,
}

impl fmt::Display for Edge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.element, self.label)
    }
}

impl Edge {
    fn of(db: &XrayDb, element: &str, label: &str) -> Option<Edge> {
        let label = EDGES.into_iter().find(|l| l.eq_ignore_ascii_case(label))?;
        Some(Edge {
            element: db.symbol(element).ok()?.to_owned(),
            label,
            energy: db.xray_edge(element, label).ok()?.energy,
        })
    }

    fn off(&self, e0: f64) -> f64 {
        (self.energy - e0).abs()
    }
}

/// The one of `edges` nearest `e0`; of those as near, the first.
fn first_nearest(edges: impl Iterator<Item = Edge>, e0: f64) -> Option<Edge> {
    edges.min_by(|a, b| a.off(e0).total_cmp(&b.off(e0)))
}

/// The edge of `labels` nearest `e0`, of any element.
fn closest(db: &XrayDb, e0: f64, labels: &[&str]) -> Option<Edge> {
    let of_label = |label: &&str| {
        let (element, _) = db.guess_edge(e0, Some(&[label]))?;
        Edge::of(db, &element, label)
    };
    first_nearest(labels.iter().filter_map(of_label), e0)
}

/// The edge of a spectrum known by its E0 alone, as Athena takes it: the
/// nearest K or L edge, but for [`TAKEN_FOR`]. An E0 from the energy of an L3
/// edge on is that edge's, and an M5 edge counts where no other is [`NEAR`].
pub fn nearest(db: &XrayDb, e0: f64) -> Option<Edge> {
    let edge = closest(db, e0, &EDGES[..4])?;
    if edge.off(e0) > NEAR {
        let m5 = closest(db, e0, &EDGES[4..]).filter(|m5| m5.off(e0) < edge.off(e0));
        return m5.or(Some(edge));
    }
    if edge.label == "L3" && e0 >= edge.energy {
        return Some(edge);
    }
    let found = (&*edge.element, edge.label);
    match TAKEN_FOR.iter().find(|[near, _]| *near == found) {
        Some([_, (element, label)]) => Edge::of(db, element, label),
        None => Some(edge),
    }
}

/// The edge `g`'s spectrum is of.
pub fn of_group(db: &XrayDb, g: &XasGroup) -> Result<Edge, String> {
    let e0 = g.e0_or_find().map_err(|e| e.to_string())?;
    told(db, record(g, AlignWith::Mu), e0, &g.energy)
        .ok_or_else(|| format!("no tabulated edge near {e0:.2} eV"))
}

/// The edge of the spectrum `with` reads off `g`: a foil has a record of its
/// own, and may be of another element than its group.
pub fn of_spectrum(db: &XrayDb, g: &XasGroup, with: AlignWith) -> Result<Edge, String> {
    if with == AlignWith::Mu {
        return of_group(db, g);
    }
    let (_, e0) = with.edge(g).map_err(|e| e.to_string())?;
    told(db, record(g, with), e0, &g.energy)
        .ok_or_else(|| format!("no tabulated edge near {e0:.2} eV"))
}

/// The absorber and edge in the Athena record of the spectrum `with` reads.
fn record(g: &XasGroup, with: AlignWith) -> Option<(String, String)> {
    match with {
        AlignWith::Mu => recorded_edge(g),
        AlignWith::Reference => g.reference.as_ref()?.athena.as_ref()?.absorber(),
    }
}

/// [`of_spectrum`], a guess unless the Athena record names that very edge.
pub fn known(db: &XrayDb, g: &XasGroup, with: AlignWith) -> Option<Known<Absorber>> {
    let edge = of_spectrum(db, g, with).ok()?;
    let named = record(g, with).and_then(|(element, label)| Edge::of(db, &element, &label));
    Some(Known {
        value: Absorber::named(&edge.element, edge.label)?,
        by: if named.as_ref() == Some(&edge) {
            KnownBy::File
        } else {
            KnownBy::Guess
        },
    })
}

/// The edge of a spectrum over `energy` with its edge at `e0`, whose Athena
/// record names the element and edge of `record`. Of the edges [`NEAR`] E0 it
/// is the one named, else one of that element (larch writes K for every edge),
/// else the nearest. Where E0 is near none, E0 is what is wrong: it is the edge
/// named if the energies reach it.
fn told(db: &XrayDb, record: Option<(String, String)>, e0: f64, energy: &[f64]) -> Option<Edge> {
    let nearest = nearest(db, e0)?;
    let Some((element, label)) = record else {
        return Some(nearest);
    };
    let near = |edge: &Edge| edge.off(e0) <= NEAR;
    let named = Edge::of(db, &element, &label);
    let elements = EDGES.iter().filter_map(|l| Edge::of(db, &element, l));
    let reached = |edge: &Edge| {
        energy.iter().any(|&e| e <= edge.energy) && energy.iter().any(|&e| e >= edge.energy)
    };
    named
        .clone()
        .filter(near)
        .or_else(|| first_nearest(elements, e0).filter(near))
        .or_else(|| named.filter(|named| !near(&nearest) && reached(named)))
        .or(Some(nearest))
}

/// The edge tabulated at `energy` itself.
pub fn tabulated_at(db: &XrayDb, energy: f64) -> Option<Edge> {
    closest(db, energy, &EDGES).filter(|edge| edge.energy == energy)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The nearest edge, on either side of the midpoint of a close pair, and
    /// the edges Athena takes for another a little below.
    #[test]
    fn an_e0_alone_is_of_the_nearest_edge_but_for_athenas_exceptions() {
        let db = XrayDb::new();
        for (e0, edge) in [
            (8981.0, "Cu K"),
            (11566.0, "Pt L3"),
            (5964.58, "Pr L3"),
            (5976.0, "Pr L3"),
            (5977.0, "Cr K"),
            (5989.0, "Cr K"),
            (5483.0, "La L3"),
            (5467.0, "V K"),
            (8340.0, "Ni K"),
            (8350.0, "Ni K"),
            (8358.0, "Er L3"),
            (8362.0, "Er L3"),
            (6548.0, "Mn K"),
            (6551.0, "Mn K"),
            (7130.0, "Fe K"),
            (7740.0, "Co K"),
            (12660.0, "Se K"),
            (13420.0, "Bi L3"),
            (2152.0, "P K"),
            (2373.0, "Nb L3"),
            (2528.0, "Mo L3"),
            (3937.0, "Sn L3"),
            (6722.0, "Sm L3"),
            (13275.0, "Pt L2"),
            (3667.0, "Np M5"),
        ] {
            assert_eq!(nearest(&db, e0).unwrap().to_string(), edge, "{e0}");
        }
    }

    #[test]
    fn an_edge_is_tabulated_at_its_own_energy_alone() {
        let db = XrayDb::new();
        let at = |energy| tabulated_at(&db, energy).map(|e| e.to_string());
        assert_eq!(at(8979.0).as_deref(), Some("Cu K"));
        assert_eq!(at(5989.0).as_deref(), Some("Cr K"));
        assert_eq!(at(8980.0), None);
    }
}
