//! The atoms a crystal's cluster holds, whichever of a site's equal places its
//! position is given at, and the input that is written of them.

use feffit::feffinp::{Cluster, ClusterAtom, Crystal, Edge, FeffInp, Lattice, Potential, Site};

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

#[test]
fn an_input_reads_back_whatever_its_columns_hold() {
    let atom = |xyz: [f64; 3], ipot, tag: &str| ClusterAtom {
        element: "Cu".to_owned(),
        xyz,
        ipot,
        tag: tag.to_owned(),
        distance: xyz.iter().map(|v| v * v).sum::<f64>().sqrt(),
    };
    let potential = |ipot, z| Potential {
        ipot,
        z,
        tag: "Cu".to_owned(),
    };
    let cluster = Cluster {
        title: String::new(),
        absorber: "Cu".to_owned(),
        edge: Edge::K,
        rmax: 5.0,
        potentials: vec![potential(0, 29), potential(12345, 29), potential(1, 98765)],
        atoms: vec![
            atom([0.0; 3], 0, "Cu"),
            atom([1.805, -1.805, 0.0], 1, "Cu_bridging_the_two"),
            atom([-9999.5, -10000.5, 0.0], 1, "Cu"),
            atom([100000.5, -100000.5, 123456.5], 1, "Cu"),
            atom([0.0, 0.0, 9.0e9], 12345, "Cu"),
        ],
    };
    let text = cluster.to_feff_inp();
    let read = FeffInp::parse(&text).unwrap();
    assert_eq!(read.potentials, cluster.potentials, "{text}");
    assert_eq!(read.atoms.len(), cluster.atoms.len(), "{text}");
    for (got, put) in read.atoms.iter().zip(&cluster.atoms) {
        assert_eq!(
            (got.xyz, got.ipot, &got.tag),
            (put.xyz, put.ipot, &put.tag),
            "{text}"
        );
        let distance = got.distance.expect(&text);
        assert!((distance - put.distance).abs() < 1e-5, "{text}");
    }
}
