//! Groups reduced with ranges set and on auto, for the tests of the settings
//! that give a group again: a saved project's here (`xasdata_athena`) and the
//! Autobk tab's in the app, which includes this file.

use feffit::xasdata::{
    AthenaProject, DataType, PreEdgeParams, ReduceParams, XasGroup, reduce_group,
};

const EDGE: f64 = 8977.58;

/// The Cu foil from `from` to `to` eV about its edge, every `step`.
pub fn cu_foil_within(from: f64, to: f64, step: f64) -> XasGroup {
    let project = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../feffit/tests/data/athena_larch.prj"
    );
    let r = &AthenaProject::read(project.as_ref()).unwrap().records[0];
    let points = ((to - from) / step) as usize + 1;
    let energy: Vec<f64> = (0..points).map(|i| EDGE + from + step * i as f64).collect();
    let mu = energy.iter().map(|&e| {
        let i = r.x.partition_point(|&x| x <= e).clamp(1, r.x.len() - 1);
        let along = (e - r.x[i - 1]) / (r.x[i] - r.x[i - 1]);
        r.y[i - 1] + along * (r.y[i] - r.y[i - 1])
    });
    let mu = mu.collect();
    XasGroup::from_mu("cu", energy, mu)
}

/// The foil reduced with each range inside the data, past them, the wrong way
/// round or on auto, by what was set. One set of data has its χ(k), the others
/// are normalized alone.
pub fn range_cases() -> Vec<(String, XasGroup)> {
    let data = [
        // A Pre1 on auto is found 2 eV inside the data.
        ("+40 eV", None, cu_foil_within(-62.25, 40.0, 0.25)),
        ("+11 eV", None, cu_foil_within(-60.0, 11.0, 0.25)),
        ("+700 eV", None, cu_foil_within(-150.0, 700.0, 1.0)),
        // A range found here may end below E0.
        ("+1.5 eV", Some(EDGE), cu_foil_within(-60.0, 1.5, 0.25)),
    ];
    let norm = [-20.0, 1.0, 15.0, 38.0, 150.0, 800.0];
    let pre = [-200.0, -62.0, -50.0, -10.0, 5.0];
    let ranges = |ends: &[f64]| -> Vec<[Option<f64>; 2]> {
        let ends: Vec<_> = [None]
            .into_iter()
            .chain(ends.iter().map(|&v| Some(v)))
            .collect();
        let from = |&a: &Option<f64>| ends.iter().map(move |&b| [a, b]).collect::<Vec<_>>();
        ends.iter().flat_map(from).collect()
    };
    let mut settings = Vec::new();
    for [norm1, norm2] in ranges(&norm) {
        for nnorm in [None, Some(0), Some(1), Some(2)] {
            settings.push(PreEdgeParams {
                norm1,
                norm2,
                nnorm,
                ..PreEdgeParams::default()
            });
        }
    }
    for [pre1, pre2] in ranges(&pre) {
        settings.push(PreEdgeParams {
            pre1,
            pre2,
            ..PreEdgeParams::default()
        });
    }
    let mut cases = Vec::new();
    for (end, e0, data) in &data {
        for set in &settings {
            let mut p = ReduceParams {
                pre: set.clone(),
                ..ReduceParams::default()
            };
            p.pre.e0 = *e0;
            p.autobk.nclamp = 5;
            let mut g = data.clone();
            if (*end, set.nnorm) != ("+40 eV", None) {
                g.data_type = DataType::Xanes;
            }
            if reduce_group(&mut g, &p.pre, &p.autobk, &p.ft, &p.xftr, 0.0).is_ok() {
                cases.push((format!("data to {end}, {:?}", p.pre), g));
            }
        }
    }
    assert!(cases.len() > 800, "{} cases", cases.len());
    cases
}
