//! Which absorber and edge a spectrum is of, one answer for every window that
//! starts from it.

use std::fmt;

use xraydb::XrayDb;

/// The edges a spectrum is taken for, and Self-absorption corrects at. Athena
/// tells the first four apart.
pub const EDGES: [&str; 5] = ["K", "L1", "L2", "L3", "M5"];

/// How far, in eV, a measured E0 lies from the tabulated energy of its edge at
/// most: the chemical shift and the monochromator's offset. Demeter takes an
/// E0 this far off for a wrong one (`use_atomic`), and no two edges of an
/// element above 1.2 keV are as close.
const NEAR: f64 = 25.0;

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
        let label = EDGES.into_iter().find(|l| *l == label)?;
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

/// The edge of `labels` nearest `e0`; of edges as near, the first label's.
fn closest(db: &XrayDb, e0: f64, labels: &[&str]) -> Option<Edge> {
    labels
        .iter()
        .filter_map(|label| {
            let (element, _) = db.guess_edge(e0, Some(&[label]))?;
            Edge::of(db, &element, label)
        })
        .min_by(|a, b| a.off(e0).total_cmp(&b.off(e0)))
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
