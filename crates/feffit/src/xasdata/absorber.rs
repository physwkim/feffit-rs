//! What a spectrum is of: an element and one of its edges.

use std::fmt;

use crate::feffinp::{symbol_to_z, z_to_symbol};

/// An element of the periodic table and one of its edges, each as it is
/// written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Absorber {
    element: &'static str,
    edge: &'static str,
}

impl Absorber {
    /// The edges NeXus has names for, in IUPAC's notation (NXabsorption_edge).
    pub const EDGES: [&str; 28] = [
        "K", "L1", "L2", "L3", "M1", "M2", "M3", "M4", "M5", "N1", "N2", "N3", "N4", "N5", "N6",
        "N7", "O1", "O2", "O3", "O4", "O5", "O6", "O7", "P1", "P2", "P3", "P4", "P5",
    ];

    /// The one of these names, in any case. `None` where one of them is no
    /// element's or no single edge's, as `L` is not.
    pub fn named(element: &str, edge: &str) -> Option<Absorber> {
        let edge = edge.trim();
        Some(Absorber {
            element: symbol_to_z(element).and_then(z_to_symbol)?,
            edge: Self::EDGES
                .into_iter()
                .find(|e| e.eq_ignore_ascii_case(edge))?,
        })
    }

    pub fn element(self) -> &'static str {
        self.element
    }

    pub fn edge(self) -> &'static str {
        self.edge
    }
}

impl fmt::Display for Absorber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.element, self.edge)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_absorber_is_an_element_and_a_single_edge() {
        let named = |element, edge| Absorber::named(element, edge).map(|a| a.to_string());
        assert_eq!(named("cu", " k").as_deref(), Some("Cu K"));
        assert_eq!(named("PT", "l3").as_deref(), Some("Pt L3"));
        for (element, edge) in [
            ("Foo", "K"),
            ("Cu", "Bar"),
            ("Pt", "L"),
            ("", "K"),
            ("Cu", ""),
        ] {
            assert_eq!(named(element, edge), None, "{element:?} {edge:?}");
        }
    }
}
