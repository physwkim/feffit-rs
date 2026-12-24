//! What other programs find of the groups in a file for them.

use std::fs;
use std::path::{Path, PathBuf};

use feffit::nxxas::{
    About, Draft, Known, KnownBy, NotExported, NotSaved, Program, Provenance, entry, save,
};
use feffit::project::{self, Attribute, Group, Link, Member, Value};
use feffit::xasdata::xmu::{EnergyColumn, MonitorPolicy, MuSpec, ReferenceColumns};
use feffit::xasdata::{
    Absorber, ColumnFile, Reference, SmoothForm, XasGroup, build_group, smooth_mu,
};
use rust_hdf5::H5File;

const PROGRAM: Program = Program {
    name: "test",
    version: "1",
};

fn known<T>(value: T, by: KnownBy) -> Known<T> {
    Known { value, by }
}

fn absorber(element: &str, edge: &str, by: KnownBy) -> Known<Absorber> {
    known(Absorber::named(element, edge).unwrap(), by)
}

fn about(element: &str, edge: &str, sample: &str) -> About {
    About {
        absorber: absorber(element, edge, KnownBy::File),
        sample: known(sample.into(), KnownBy::File),
        provenance: known(Provenance::Measured, KnownBy::File),
    }
}

fn whole(draft: Draft) -> About {
    About {
        absorber: draft.absorber.unwrap(),
        sample: draft.sample.unwrap(),
        provenance: draft.provenance.unwrap(),
    }
}

fn text<'a>(of: &'a Group, place: &str) -> Option<&'a str> {
    match of.member(place)? {
        Member::Data(data) => match &data.value {
            Value::Text(text) => Some(text),
            other => panic!("{place}: {other:?}"),
        },
        other => panic!("{place}: {other:?}"),
    }
}

fn reals<'a>(of: &'a Group, place: &str) -> &'a [f64] {
    match of.member(place) {
        Some(Member::Data(data)) => match &data.value {
            Value::Reals(values) => values,
            other => panic!("{place}: {other:?}"),
        },
        other => panic!("{place}: {other:?}"),
    }
}

fn said<'a>(of: &'a Group, place: &str, name: &str) -> Option<&'a str> {
    let attributes = match of.member(place)? {
        Member::Data(data) => &data.attributes,
        Member::Group(group) => &group.attributes,
        Member::Link(_) => panic!("{place} is a link"),
    };
    attributes.get(name).map(|attribute| match attribute {
        Attribute::Text(text) => text.as_str(),
        other => panic!("{place} {name}: {other:?}"),
    })
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let name = format!("feffit_nxxas_{name}_{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir(&folder).unwrap();
        Folder(folder)
    }

    fn files(&self) -> Vec<String> {
        let files = fs::read_dir(&self.0).unwrap();
        let mut files: Vec<String> = files
            .map(|file| file.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        files
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn scan(text: &str, spec: MuSpec, foil: Option<ReferenceColumns>) -> XasGroup {
    let mut scan = ColumnFile::from_text(text).unwrap();
    scan.path = Some(Path::new("/data/run7/Cu_001.dat").into());
    let (group, _) = build_group(&scan, &spec, foil, MonitorPolicy::AsRecorded).unwrap();
    group
}

const SCAN: &str = "# XDI/1.0 GSE/1.0\n# Column.1: energy keV\n# Element.symbol: Cu\n# Element.edge: K\n\
    # Sample.name: Cu foil, 6 um\n# Facility.name: APS\n# Facility.energy: 7.00 GeV\n\
    # Mono.name: Si 111\n# Mono.d_spacing: 3.13553\n# Scan.start_time: 2001-06-26 22:27:31\n\
    # ///\n# energy i0 it iref\n8.96 100 50 20\n8.97 110 50 20\n8.98 120 30 10\n8.99 130 30 9\n";

fn transmission() -> MuSpec {
    MuSpec::Transmission {
        energy: EnergyColumn::guessed(0),
        i0: 1,
        it: 2,
    }
}

#[test]
fn a_transmission_scan_and_its_foil_are_two_spectra_on_one_energy() {
    let mut group = scan(
        SCAN,
        transmission(),
        Some(ReferenceColumns { it: 2, iref: 3 }),
    );
    group.label = "Cu 001".into();
    group.energy_shift = 0.5;
    smooth_mu(&mut group, 5.0, SmoothForm::Gaussian).unwrap();
    let zn = absorber("Zn", "K", KnownBy::Guess);
    let cu = whole(Draft::of(&group, Some(zn)));
    let foil = whole(Draft::of_foil(&group, Some(zn)).unwrap());
    let made = &entry(&group, &cu, Some(&foil), PROGRAM).unwrap();

    assert_eq!(text(made, "definition"), Some("NXxas_trans"));
    assert_eq!(text(made, "title"), Some("Cu 001"));
    assert_eq!(text(made, "element/symbol"), Some("Cu"));
    assert_eq!(text(made, "edge/name"), Some("K"));
    assert_eq!(text(made, "sample/name"), Some("Cu foil, 6 um"));
    assert_eq!(text(made, "start_time"), Some("2001-06-26T22:27:31"));
    assert_eq!(text(made, "end_time"), None);
    assert_eq!(reals(made, "energy"), group.energy);
    assert_eq!(said(made, "energy", "units"), Some("eV"));
    assert_eq!(reals(made, "intensity"), group.mu);
    assert_eq!(said(made, "intensity", "provenance"), Some("measured"));
    assert_eq!(said(made, "intensity", "type"), Some("absorbance"));
    assert_eq!(text(made, "instrument/source/name"), Some("APS"));
    let crystal = made.member("instrument/monochromator/crystal/reflection");
    assert_eq!(crystal, Some(&Value::Wholes(vec![1, 1, 1]).into()));
    let shift = made.member("processing/parameters/energy_shift");
    assert!(matches!(shift, Some(Member::Data(data)) if data.value == Value::Real(0.5)));
    assert_eq!(
        text(made, "processing/note/data").unwrap(),
        "The element and the edge are as the file tells.\n\
         The name of the sample is as the file tells.\n\
         The provenance is as the file tells.\n\
         Read from Cu_001.dat.\n\
         The energies are column 1 (energy), converted from keV to eV.\n\
         The intensity is ln(I0/It), I0 column 2 (i0), It column 3 (it).\n\
         The energies include a shift of 0.50 eV.\n\
         smoothed with a Gaussian of sigma 5.00 eV"
    );

    assert_eq!(text(made, "reference/definition"), Some("NXxas"));
    assert_eq!(text(made, "reference/element/symbol"), Some("Zn"));
    assert_eq!(text(made, "reference/sample/name"), Some("Zn foil"));
    let foil = &group.reference.as_ref().unwrap().mu;
    assert_eq!(reals(made, "reference/intensity"), foil);
    assert_eq!(
        text(made, "reference/processing/note/data").unwrap(),
        "The element and the edge are a guess.\n\
         The name of the sample is a guess.\n\
         The provenance is as the file tells.\n\
         Read from Cu_001.dat.\n\
         The energies are column 1 (energy), converted from keV to eV.\n\
         The intensity is ln(It/Iref), It column 3 (it), Iref column 4 (iref).\n\
         The energies are those of the spectrum it was measured with."
    );
    for (place, target) in [
        ("data/energy", "energy"),
        ("data/intensity", "intensity"),
        ("reference/energy", "energy"),
        ("reference/data/energy", "energy"),
        ("reference/data/intensity", "reference/intensity"),
    ] {
        let link = Member::Link(Link::new(place, target));
        assert_eq!(made.member(place), Some(&link), "{place}");
    }
}

/// The fields and attributes NXxas requires (nexusformat/definitions#1640),
/// read by a program that knows only HDF5.
#[test]
fn a_file_has_all_that_the_definition_requires() {
    let mut group = scan(
        SCAN,
        transmission(),
        Some(ReferenceColumns { it: 2, iref: 3 }),
    );
    group.label = "Cu 001".into();
    let zn = absorber("Zn", "K", KnownBy::Guess);
    let foil = whole(Draft::of_foil(&group, Some(zn)).unwrap());
    let made = entry(&group, &about("Cu", "K", "a"), Some(&foil), PROGRAM).unwrap();
    let folder = Folder::new("required");
    let path = folder.0.join("a.nxs");
    save(&path, [("Cu 001".to_owned(), made)], PROGRAM).unwrap();
    assert_eq!(folder.files(), ["a.nxs"]);

    let file = H5File::open(&path).unwrap();
    let text = |place: &str| file.dataset(place).unwrap().read_strings().unwrap();
    let reals = |place: &str| file.dataset(place).unwrap().read_raw::<f64>().unwrap();
    let of_data = |place: &str, name: &str| {
        let attribute = file.dataset(place).unwrap().attr(name).unwrap();
        attribute.read_string().unwrap()
    };
    let of_group = |place: &str, name: &str| {
        let group = file.root_group().group(place).unwrap();
        group.attr_string(name).unwrap()
    };
    for (name, value) in [
        ("NX_class", "NXroot"),
        ("default", "Cu_001"),
        ("creator", "test"),
        ("creator_version", "1"),
    ] {
        assert_eq!(file.attr_string(name).unwrap(), value, "{name}");
    }
    assert!(file.attr_string("format").is_err(), "it is no project");
    let foil = &group.reference.as_ref().unwrap().mu;
    for (place, class, definition, element, sample, mu) in [
        ("Cu_001", "NXentry", "NXxas_trans", "Cu", "a", &group.mu),
        (
            "Cu_001/reference",
            "NXsubentry",
            "NXxas",
            "Zn",
            "Zn foil",
            foil,
        ),
    ] {
        let at = |name: &str| format!("{place}/{name}");
        assert_eq!(of_group(place, "NX_class"), class);
        assert_eq!(text(&at("definition")), [definition]);
        assert_eq!(text(&at("element/symbol")), [element]);
        assert_eq!(text(&at("edge/name")), ["K"]);
        assert_eq!(text(&at("sample/name")), [sample]);
        assert_eq!(reals(&at("energy")), group.energy);
        assert_eq!(of_data(&at("energy"), "units"), "eV");
        assert_eq!(&reals(&at("intensity")), mu);
        assert_eq!(of_data(&at("intensity"), "provenance"), "measured");
        assert_eq!(of_group(place, "default"), "data");
        for (name, value) in [
            ("NX_class", "NXdata"),
            ("signal", "intensity"),
            ("axes", "energy"),
        ] {
            assert_eq!(of_group(&at("data"), name), value, "{name}");
        }
        assert_eq!(reals(&at("data/energy")), group.energy);
        assert_eq!(&reals(&at("data/intensity")), mu);
        for (name, class) in [
            ("element", "NXelement"),
            ("edge", "NXabsorption_edge"),
            ("sample", "NXsample"),
            ("processing", "NXprocess"),
            ("processing/note", "NXnote"),
        ] {
            assert_eq!(of_group(&at(name), "NX_class"), class, "{name}");
        }
    }
}

fn an_entry() -> [(String, Group); 1] {
    let group = XasGroup::from_mu("a", vec![8979.0, 8980.0], vec![0.1, 1.0]);
    let made = entry(&group, &about("Cu", "K", "a"), None, PROGRAM).unwrap();
    [("a".to_owned(), made)]
}

#[test]
fn a_file_takes_the_place_of_one_of_its_own_alone() {
    let folder = Folder::new("place");
    let path = folder.0.join("a.nxs");
    let other = Program {
        name: "another",
        ..PROGRAM
    };
    let refused = |why: &str| {
        let before = fs::read(&path).unwrap();
        match save(&path, an_entry(), PROGRAM) {
            Err(NotSaved::Foreign(said)) => assert_eq!(said, why),
            other => panic!("{why}: {other:?}"),
        }
        assert!(fs::read(&path).unwrap() == before, "{why}: it is another");
    };
    fs::write(&path, "energy mu\n").unwrap();
    let Err(e) = save(&path, an_entry(), PROGRAM) else {
        panic!("a text was replaced");
    };
    assert!(matches!(e, NotSaved::Foreign(_)), "{e:?}");
    assert_eq!(fs::read(&path).unwrap(), b"energy mu\n");

    fs::remove_file(&path).unwrap();
    project::save(&path, &Group::default(), PROGRAM.name, "1", None).unwrap();
    refused("it is a project");

    fs::remove_file(&path).unwrap();
    save(&path, an_entry(), other).unwrap();
    refused("it does not say that test wrote it");

    fs::write(&path, "").unwrap();
    for _ in 0..2 {
        assert_eq!(save(&path, an_entry(), PROGRAM).unwrap(), None);
        let file = H5File::open(&path).unwrap();
        assert_eq!(file.attr_string("creator").unwrap(), "test");
    }
    let project = project::save(&path, &Group::default(), PROGRAM.name, "1", None);
    assert!(project.is_err(), "a project took the place of the export");
    assert_eq!(folder.files(), ["a.nxs"]);
}

#[test]
fn a_long_history_is_cut_and_stays_a_text_for_all_programs() {
    let mut group = XasGroup::from_mu("a", vec![8979.0, 8980.0], vec![0.1, 1.0]);
    group.edits = (0..2000)
        .map(|i| format!("{i}: {}", "x".repeat(50)))
        .collect();
    let made = entry(&group, &about("Cu", "K", "a"), None, PROGRAM).unwrap();
    let folder = Folder::new("long");
    let path = folder.0.join("a.nxs");
    save(&path, [("a".to_owned(), made)], PROGRAM).unwrap();
    let file = H5File::open(&path).unwrap();
    let note = file.dataset("a/processing/note/data").unwrap();
    let note = note.read_strings().unwrap().remove(0);
    let lines: Vec<&str> = note.lines().collect();
    let shown = lines.len() - 1;
    let left = 2003 - shown;
    assert!(shown > 1000, "{shown}");
    let last = format!("The last {left} of 2003 lines are too long and left out.");
    assert_eq!(lines[shown], last);
}

#[test]
fn what_is_known_before_the_user_is_asked() {
    let ni = absorber("Ni", "K", KnownBy::Guess);
    let foil_columns = Some(ReferenceColumns { it: 2, iref: 3 });
    let mut group = scan(SCAN, transmission(), foil_columns);
    group.label = "scan 1".into();
    let told = Draft::of(&group, Some(ni));
    assert_eq!(told.absorber, Some(absorber("Cu", "K", KnownBy::File)));
    let name = known("Cu foil, 6 um".to_owned(), KnownBy::File);
    assert_eq!(told.sample, Some(name));
    let measured = Some(known(Provenance::Measured, KnownBy::File));
    assert_eq!(told.provenance, measured);
    let foil = Draft::of_foil(&group, Some(ni)).unwrap();
    assert_eq!(foil.absorber, Some(ni));
    let name = known("Ni foil".to_owned(), KnownBy::Guess);
    assert_eq!(foil.sample, Some(name));
    assert_eq!(foil.provenance, measured);

    // Its tags are of the sample, and the group is the foil behind it.
    let of_foil = MuSpec::Reference {
        energy: EnergyColumn::guessed(0),
        it: 2,
        iref: 3,
    };
    let mut group = scan(SCAN, of_foil, None);
    group.label = "scan 1 ref".into();
    let draft = Draft::of(&group, Some(ni));
    assert_eq!(draft.absorber, Some(ni));
    let label = Some(known("scan 1 ref".to_owned(), KnownBy::Guess));
    assert_eq!(draft.sample, label);
    assert_eq!(draft.provenance, measured);
    assert_eq!(Draft::of_foil(&group, Some(ni)), None);

    let group = XasGroup::from_mu("a", vec![8979.0, 8980.0], vec![0.1, 1.0]);
    let draft = Draft::of(&group, None);
    let label = Some(known("a".to_owned(), KnownBy::Guess));
    assert_eq!((draft.absorber, draft.sample), (None, label));
    assert_eq!(draft.provenance, None);
}

#[test]
fn a_scan_is_only_said_to_be_what_is_known() {
    let fluorescence = MuSpec::Fluorescence {
        energy: EnergyColumn::guessed(0),
        i0: 1,
        channels: vec![2, 3],
    };
    let group = scan(SCAN, fluorescence, None);
    let made = entry(&group, &about("Cu", "K", "a"), None, PROGRAM).unwrap();
    assert_eq!(text(&made, "definition"), Some("NXxas"));
    assert_eq!(said(&made, "intensity", "type"), None);
    let note = text(&made, "processing/note/data").unwrap();
    let formula = "The intensity is If/I0, I0 column 2 (i0), If column 3 (it) + column 4 (iref).";
    assert!(note.ends_with(formula), "{note}");
    assert_eq!(made.member("reference"), None);

    let column = MuSpec::Raw {
        energy: EnergyColumn::guessed(0),
        mu: 2,
    };
    let group = scan(SCAN, column, None);
    assert_eq!(Draft::of(&group, None).provenance, None);
    let calculated = About {
        provenance: known(Provenance::Calculated, KnownBy::User),
        ..about("Cu", "K", "a")
    };
    let made = entry(&group, &calculated, None, PROGRAM).unwrap();
    assert_eq!(text(&made, "definition"), Some("NXxas"));
    assert_eq!(said(&made, "intensity", "provenance"), Some("calculated"));
    for place in ["instrument", "start_time"] {
        assert_eq!(made.member(place), None, "{place} of a calculated spectrum");
    }
}

/// A merge has the header of its first scan.
#[test]
fn a_merge_has_no_beamline_and_no_time() {
    let group = XasGroup {
        made_from: Some("merge of a, b".into()),
        edits: vec!["a: smoothed".into(), "trimmed".into()],
        ..scan(SCAN, transmission(), None)
    };
    let group = XasGroup {
        filename: None,
        columns_read: None,
        i0: Some(vec![1.0, 2.0, 3.0, 4.0]),
        ..group
    };
    let told = About {
        provenance: known(Provenance::Measured, KnownBy::User),
        ..about("Cu", "K", "a")
    };
    let made = entry(&group, &told, None, PROGRAM).unwrap();
    assert_eq!(made.member("start_time"), None);
    assert_eq!(made.member("instrument/source"), None);
    assert_eq!(reals(&made, "instrument/i0/data"), [1.0, 2.0, 3.0, 4.0]);
    assert_eq!(
        text(&made, "processing/note/data").unwrap(),
        "The element and the edge are as the file of its first source tells.\n\
         The name of the sample is as the file of its first source tells.\n\
         The provenance is as the user told.\n\
         Made here: merge of a, b.\n\
         What was done to its sources, each named, then to itself:\n\
         a: smoothed\n\
         trimmed"
    );
}

#[test]
fn a_group_without_what_an_entry_needs_is_refused() {
    let chi = XasGroup::from_chi("chi", vec![0.0, 0.05], vec![0.0, 0.1]);
    let refused = entry(&chi, &about("Cu", "K", "a"), None, PROGRAM);
    assert_eq!(refused, Err(NotExported::NoMu));
    let mut group = XasGroup::from_mu("mu", vec![8979.0, 8980.0], vec![0.1, 1.0]);
    let refused = entry(&group, &about("Cu", "K", " "), None, PROGRAM);
    assert_eq!(refused, Err(NotExported::NoSample));
    group.made_from = Some("difference spectrum of a, b".into());
    let refused = entry(&group, &about("Cu", "K", "a"), None, PROGRAM);
    assert_eq!(refused, Err(NotExported::Difference));
    group.made_from = None;
    let nameless = about("Cu", "K", "");
    let named = about("Cu", "K", "a");
    assert!(
        entry(&group, &named, Some(&nameless), PROGRAM).is_ok(),
        "it has no foil"
    );
    group.reference = Some(Reference {
        mu: vec![0.1, 1.0],
        e0: None,
        athena: None,
    });
    let refused = entry(&group, &named, Some(&nameless), PROGRAM);
    assert_eq!(refused, Err(NotExported::NoSample));
}

#[test]
fn entries_have_names_of_plain_letters_each_its_own() {
    let labels = [
        "Cu foil (1)",
        "Cu/foil 1",
        "구리",
        "니켈",
        "a.dat",
        "Cu_foil_1",
    ];
    let folder = Folder::new("names");
    let path = folder.0.join("a.nxs");
    let entries = labels.map(|label| (label.to_owned(), Group::default()));
    save(&path, entries, PROGRAM).unwrap();
    let file = H5File::open(&path).unwrap();
    let mut names = file.root_group().group_names().unwrap();
    names.sort();
    let expected = [
        "Cu_foil_1",
        "Cu_foil_1_2",
        "Cu_foil_1_3",
        "a.dat",
        "entry",
        "entry_2",
    ];
    assert_eq!(names, expected);
    assert_eq!(file.attr_string("default").unwrap(), "Cu_foil_1");
}
