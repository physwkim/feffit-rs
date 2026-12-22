//! The atoms a crystal's cluster holds, whichever of a site's equal places its
//! position is given at.

use feffit::feffinp::{Crystal, Edge, Lattice, Site};

fn distances(site: f64, absorber: f64) -> Vec<f64> {
    let crystal = Crystal {
        lattice: Lattice::cubic(4.2),
        sites: vec![
            Site::new("Mg", absorber, 0.0, 0.0),
            Site::new("O", site, 0.0, 0.0),
        ],
    };
    let cluster = crystal.cluster(0, 6.0, Edge::K).unwrap();
    cluster.atoms.iter().map(|a| a.distance).collect()
}

#[test]
fn a_site_whole_cells_away_is_the_same_site() {
    let here = distances(0.5, 0.0);
    assert!(here.len() > 10);
    for (site, absorber) in [
        (1.5, 0.0),
        (-0.5, 0.0),
        (7.5, 0.0),
        (-120.5, 0.0),
        (0.5, 9.0),
        (0.5, -9.0),
    ] {
        let there = distances(site, absorber);
        assert_eq!(there.len(), here.len(), "{site} {absorber}");
        for (a, b) in there.iter().zip(&here) {
            assert!((a - b).abs() < 1e-9, "{site} {absorber}: {a} {b}");
        }
    }
}
