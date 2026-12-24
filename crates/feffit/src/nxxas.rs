//! Spectra for other programs, as NeXus describes them: the application
//! definitions NXxas and NXxas_trans, in the form of
//! <https://github.com/nexusformat/definitions/pull/1640>.
//!
//! A [`Draft`] has what is known of a group's spectrum, an [`About`] all that
//! its [`entry`] needs, and [`save`] writes the entries to one file.

use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::digits::given;
use crate::newfile;
use crate::project::{self, Attribute, Attributes, Data, Group, Link, Member, ProjectError, Value};
use crate::xasdata::reader::EnergyUnit;
use crate::xasdata::xdi::XdiFields;
use crate::xasdata::xmu::{ColumnsRead, MonitorPolicy, MuSpec, ReferenceColumns};
use crate::xasdata::{Absorber, AthenaArgs, Reference, XasGroup};

/// Where the values of a spectrum are from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provenance {
    /// A beamline or a laboratory instrument.
    Measured,
    /// A program that computes spectra.
    Calculated,
    /// Reference components, as by linear combination fitting, PCA or MCR-ALS.
    Reconstructed,
}

impl Provenance {
    pub const ALL: [Provenance; 3] = [
        Provenance::Measured,
        Provenance::Calculated,
        Provenance::Reconstructed,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Provenance::Measured => "measured",
            Provenance::Calculated => "calculated",
            Provenance::Reconstructed => "reconstructed",
        }
    }
}

/// How something is known of a spectrum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownBy {
    /// The file it was read from tells it, or that of the first source of a
    /// group that a tool made.
    File,
    /// The user told it.
    User,
    /// It is a guess that the user was shown.
    Guess,
}

/// A value and how it is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Known<T> {
    pub value: T,
    pub by: KnownBy,
}

impl<T> Known<T> {
    fn file(value: T) -> Known<T> {
        let by = KnownBy::File;
        Known { value, by }
    }

    fn guess(value: T) -> Known<T> {
        let by = KnownBy::Guess;
        Known { value, by }
    }
}

/// What an entry has to tell of a spectrum that its group does not hold.
#[derive(Debug, Clone, PartialEq)]
pub struct About {
    pub absorber: Known<Absorber>,
    pub sample: Known<String>,
    pub provenance: Known<Provenance>,
}

/// As much of an [`About`] as is known before the user is asked.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Draft {
    pub absorber: Option<Known<Absorber>>,
    pub sample: Option<Known<String>>,
    pub provenance: Option<Known<Provenance>>,
}

impl Draft {
    /// That of the μ(E) of `group`: what the XDI tags of its file tell, else
    /// `edge`, the absorber that its Athena record names or its E0 is near to,
    /// and the label for a sample. A μ(E) made here of detector counts is
    /// measured; no other says where it is from.
    pub fn of(group: &XasGroup, edge: Option<Known<Absorber>>) -> Draft {
        let fields = XdiFields::of(&group.source_header);
        let spec = group.columns_read.as_ref().map(|read| &read.spec);
        let is_foil = matches!(spec, Some(MuSpec::Reference { .. }));
        let (absorber, sample) = match &fields {
            Some(fields) if is_foil => (fields.reference(), None),
            Some(fields) => (fields.absorber(), fields.sample()),
            None => (None, None),
        };
        let label = || Known::guess(group.label.clone());
        let is_counted = spec.is_some_and(|spec| !matches!(spec, MuSpec::Raw { .. }));
        Draft {
            absorber: absorber.map(Known::file).or(edge),
            sample: Some(sample.map_or_else(label, |name| Known::file(name.to_owned()))),
            provenance: is_counted.then_some(Known::file(Provenance::Measured)),
        }
    }

    /// That of the reference foil of `group`, with `edge` as for
    /// [`of`](Self::of); `None` where there is no foil.
    pub fn of_foil(group: &XasGroup, edge: Option<Known<Absorber>>) -> Option<Draft> {
        group.reference.as_ref()?;
        let fields = XdiFields::of(&group.source_header);
        let told = fields.and_then(|fields| fields.reference());
        let absorber = told.map(Known::file).or(edge);
        let is_counted = (group.columns_read.as_ref()).is_some_and(|read| read.reference.is_some());
        Some(Draft {
            absorber,
            sample: absorber.map(|known| sample_of_foil(known.value)),
            provenance: is_counted.then_some(Known::file(Provenance::Measured)),
        })
    }
}

/// The name of a foil of `absorber`, which no file tells: a guess.
pub fn sample_of_foil(absorber: Absorber) -> Known<String> {
    Known::guess(format!("{} foil", absorber.element()))
}

/// The program that writes the entries.
#[derive(Debug, Clone, Copy)]
pub struct Program<'a> {
    pub name: &'a str,
    pub version: &'a str,
}

/// Why a group cannot be an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotExported {
    /// It has no μ(E), as one that holds only χ(k).
    NoMu,
    /// It is a [difference](XasGroup::is_difference) of two spectra.
    Difference,
    /// Its sample, or that of its foil, has no name.
    NoSample,
}

impl fmt::Display for NotExported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            NotExported::NoMu => "it has no μ(E)",
            NotExported::Difference => "it is a difference spectrum",
            NotExported::NoSample => "its sample has no name",
        })
    }
}

impl std::error::Error for NotExported {}

/// Why a file was not written.
#[derive(Debug)]
pub enum NotSaved {
    /// The file to replace is something else, for the reason given.
    Foreign(String),
    /// The system would not write it, or an entry has what no file can hold.
    Failed(ProjectError),
}

impl fmt::Display for NotSaved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotSaved::Foreign(why) => write!(
                f,
                "a file is there that is not an NXxas file of this program, \
                 and it is not replaced: {why}"
            ),
            NotSaved::Failed(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for NotSaved {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            NotSaved::Foreign(_) => None,
            NotSaved::Failed(e) => e.source(),
        }
    }
}

impl From<ProjectError> for NotSaved {
    fn from(e: ProjectError) -> NotSaved {
        NotSaved::Failed(e)
    }
}

impl From<io::Error> for NotSaved {
    fn from(e: io::Error) -> NotSaved {
        NotSaved::Failed(e.into())
    }
}

fn attributes<const N: usize>(named: [(&str, &str); N]) -> Attributes {
    let text = |(name, text): (&str, &str)| (name.to_owned(), Attribute::Text(text.to_owned()));
    named.into_iter().map(text).collect()
}

/// A group of the NeXus class `class`.
fn section<'a>(class: &str, members: impl IntoIterator<Item = (&'a str, Member)>) -> Group {
    let named = |(name, member): (&str, Member)| (name.to_owned(), member);
    Group {
        attributes: attributes([("NX_class", class)]),
        members: members.into_iter().map(named).collect(),
    }
}

fn one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

fn text(text: &str) -> Member {
    Value::Text(one_line(text)).into()
}

fn with_units(value: Value, units: &str) -> Member {
    let attributes = attributes([("units", units)]);
    Data { value, attributes }.into()
}

/// The plot of the spectrum at `place`, a path from the entry that ends with a
/// slash or is empty, with its curves by the ways to them.
fn plot(place: &str) -> Group {
    let link =
        |name: &str, target: &str| Member::Link(Link::new(&format!("{place}data/{name}"), target));
    let intensity = format!("{place}intensity");
    let curves = [
        ("energy", link("energy", "energy")),
        ("intensity", link("intensity", &intensity)),
    ];
    let mut plot = section("NXdata", curves);
    let said = attributes([("signal", "intensity"), ("axes", "energy")]);
    plot.attributes.extend(said);
    (plot.attributes).insert("energy_indices".to_owned(), Attribute::Whole(0));
    plot
}

/// The longest note, in bytes. A text over 64 KB is stored in a way that only
/// a project is read in.
const LONGEST_NOTE: usize = 60_000;

/// `lines` as one text, each on one of its own whatever a label has in it.
fn note(lines: &[String]) -> Member {
    let mut note = String::new();
    for (i, line) in lines.iter().enumerate() {
        if note.len() + line.len() > LONGEST_NOTE {
            let left = lines.len() - i;
            note += &format!(
                "The last {left} of {} lines are too long and left out.",
                lines.len()
            );
            break;
        }
        note += &one_line(line);
        note.push('\n');
    }
    Value::Text(note.trim_end().to_owned()).into()
}

fn column(read: &ColumnsRead, index: usize) -> String {
    let number = index + 1;
    match read.labels.get(&index) {
        Some(label) => format!("column {number} ({label})"),
        None => format!("column {number}"),
    }
}

fn energies(read: &ColumnsRead) -> String {
    let energy = column(read, read.spec.energy().index);
    match read.unit {
        EnergyUnit::Ev => format!("The energies are {energy}."),
        unit => format!("The energies are {energy}, converted from {unit} to eV."),
    }
}

fn floor(read: &ColumnsRead) -> Option<String> {
    (read.monitors == MonitorPolicy::ClampNonPositive)
        .then(|| "Counts of 0 or less were taken as 1.".to_owned())
}

fn log_of_beams(read: &ColumnsRead, it: usize, iref: usize) -> String {
    let (it, iref) = (column(read, it), column(read, iref));
    format!("The intensity is ln(It/Iref), It {it}, Iref {iref}.")
}

/// How the μ(E) came from the columns of the file.
fn from_columns(read: &ColumnsRead) -> Vec<String> {
    let of = |index| column(read, index);
    let intensity = match &read.spec {
        MuSpec::Transmission { i0, it, .. } => {
            format!(
                "The intensity is ln(I0/It), I0 {}, It {}.",
                of(*i0),
                of(*it)
            )
        }
        MuSpec::Fluorescence { i0, channels, .. } => {
            let channels: Vec<String> = channels.iter().map(|&c| of(c)).collect();
            let channels = channels.join(" + ");
            format!("The intensity is If/I0, I0 {}, If {channels}.", of(*i0))
        }
        MuSpec::Reference { it, iref, .. } => log_of_beams(read, *it, *iref),
        MuSpec::Raw { mu, .. } => {
            return vec![energies(read), format!("The intensity is {}.", of(*mu))];
        }
    };
    [Some(energies(read)), Some(intensity), floor(read)]
        .into_iter()
        .flatten()
        .collect()
}

/// The file and, of an Athena project, the record a spectrum was read from.
fn read_from(group: &XasGroup, record: Option<&AthenaArgs>) -> Option<String> {
    let file = group.filename.as_ref()?.file_name()?.to_string_lossy();
    Some(match record {
        Some(record) => format!("Read from {file}, record {}.", record.key),
        None => format!("Read from {file}."),
    })
}

/// What was done from the file to the μ(E), in order.
fn steps(group: &XasGroup) -> Vec<String> {
    let mut steps = Vec::from_iter(read_from(group, group.athena.as_ref()));
    steps.extend(group.columns_read.iter().flat_map(from_columns));
    if group.energy_shift != 0.0 {
        let shift = given(group.energy_shift, format!("{:.2}", group.energy_shift));
        steps.push(format!("The energies include a shift of {shift} eV."));
    }
    if let Some(made_from) = &group.made_from {
        steps.push(format!("Made here: {made_from}."));
        if !group.edits.is_empty() {
            steps.push("What was done to its sources, each named, then to itself:".to_owned());
        }
    }
    steps.extend(group.edits.iter().cloned());
    if group.normalized {
        steps.push("The intensity is normalized.".to_owned());
    }
    steps
}

fn steps_of_foil(group: &XasGroup, foil: &Reference) -> Vec<String> {
    let mut steps = Vec::from_iter(read_from(group, foil.athena.as_ref()));
    if let Some(read) = &group.columns_read
        && let Some(ReferenceColumns { it, iref }) = read.reference
    {
        steps.push(energies(read));
        steps.push(log_of_beams(read, it, iref));
        steps.extend(floor(read));
    }
    steps.push("The energies are those of the spectrum it was measured with.".to_owned());
    steps
}

/// A spectrum as an entry or a part of one, `class`, at `place` of the entry.
struct Spectrum<'a> {
    class: &'static str,
    place: &'static str,
    definition: &'static str,
    title: String,
    energy: Member,
    mu: &'a [f64],
    /// It is the logarithm of two beams measured one behind the other.
    is_absorbance: bool,
    about: &'a About,
    /// The file that tells what is known by [`KnownBy::File`].
    file: &'static str,
    steps: Vec<String>,
}

/// `what` is known by `by`, in a sentence.
fn known(what: &str, by: KnownBy, file: &str) -> String {
    match by {
        KnownBy::File => format!("{what} as {file} tells."),
        KnownBy::User => format!("{what} as the user told."),
        KnownBy::Guess => format!("{what} a guess."),
    }
}

impl Spectrum<'_> {
    fn group(self, program: Program) -> Group {
        let About {
            absorber: Known {
                value: absorber,
                by,
            },
            sample,
            provenance,
        } = self.about;
        let mut lines = vec![
            known("The element and the edge are", *by, self.file),
            known("The name of the sample is", sample.by, self.file),
            known("The provenance is", provenance.by, self.file),
        ];
        lines.extend(self.steps);
        let note = [("type", text("text/plain")), ("data", note(&lines))];
        let processing = [
            ("program", text(program.name)),
            ("version", text(program.version)),
            ("note", section("NXnote", note).into()),
        ];
        let element = [("symbol", text(absorber.element()))];
        let edge = [("name", text(absorber.edge()))];
        let sample_name = [("name", text(&sample.value))];
        let mut intensity = attributes([("provenance", provenance.value.name())]);
        if self.is_absorbance {
            intensity.extend(attributes([("type", "absorbance")]));
        }
        let intensity = Data {
            value: Value::Reals(self.mu.to_vec()),
            attributes: intensity,
        };
        let members = [
            ("definition", text(self.definition)),
            ("title", text(&self.title)),
            ("element", section("NXelement", element).into()),
            ("edge", section("NXabsorption_edge", edge).into()),
            ("energy", self.energy),
            ("intensity", intensity.into()),
            ("sample", section("NXsample", sample_name).into()),
            ("data", plot(self.place).into()),
            ("processing", section("NXprocess", processing).into()),
        ];
        let mut group = section(self.class, members);
        group.attributes.extend(attributes([("default", "data")]));
        group
    }
}

/// What the file `fields` are of says of its beamline.
fn beamline(fields: &XdiFields) -> Vec<(&'static str, Member)> {
    let source = fields.storage_ring().map(|name| {
        let members = [
            ("type", text("Synchrotron X-ray Source")),
            ("name", text(name)),
            ("probe", text("x-ray")),
        ];
        ("source", section("NXsource", members).into())
    });
    let monochromator = fields.crystal().map(|crystal| {
        let d_spacing = with_units(Value::Real(crystal.d_spacing), "angstrom");
        let members = [
            ("type", text(crystal.material)),
            (
                "reflection",
                Value::Wholes(crystal.reflection.to_vec()).into(),
            ),
            ("d_spacing", d_spacing),
        ];
        let crystal = section("NXcrystal", members).into();
        let monochromator = section("NXmonochromator", [("crystal", crystal)]);
        ("monochromator", monochromator.into())
    });
    source.into_iter().chain(monochromator).collect()
}

/// Whether `group` can be an entry, once it is told what an [`About`] tells.
pub fn check(group: &XasGroup) -> Result<(), NotExported> {
    if group.mu.is_empty() {
        return Err(NotExported::NoMu);
    }
    if group.is_difference() {
        return Err(NotExported::Difference);
    }
    Ok(())
}

/// `group` as an entry, NXxas_trans where its μ(E) was made here of two beams
/// and NXxas else, with its foil where there is one and `foil` tells of it.
/// The beamline and the times are those of the file it was read from; the
/// spectra the program computes from μ(E) are left out.
pub fn entry(
    group: &XasGroup,
    about: &About,
    foil: Option<&About>,
    program: Program,
) -> Result<Group, NotExported> {
    check(group)?;
    let foil = group.reference.as_ref().zip(foil);
    let mut told = std::iter::once(about).chain(foil.map(|(_, about)| about));
    if told.any(|about| about.sample.value.trim().is_empty()) {
        return Err(NotExported::NoSample);
    }

    let file = match group.made_from {
        None => "the file",
        Some(_) => "the file of its first source",
    };
    let is_absorbance = group.columns_read.as_ref().is_some_and(|read| {
        matches!(
            read.spec,
            MuSpec::Transmission { .. } | MuSpec::Reference { .. }
        )
    });
    let spectrum = Spectrum {
        class: "NXentry",
        place: "",
        definition: if is_absorbance {
            "NXxas_trans"
        } else {
            "NXxas"
        },
        title: group.label.clone(),
        energy: with_units(Value::Reals(group.energy.clone()), "eV"),
        mu: &group.mu,
        is_absorbance,
        about,
        file,
        steps: steps(group),
    };
    let mut entry = spectrum.group(program);
    let mut put = |name: &str, member: Member| entry.members.insert(name.to_owned(), member);

    if about.provenance.value == Provenance::Measured {
        // One that is made of others has the header of the first of them.
        let is_read = group.made_from.is_none() && group.merged.is_none();
        let fields = is_read
            .then(|| XdiFields::of(&group.source_header))
            .flatten();
        let mut instrument = fields.as_ref().map(beamline).unwrap_or_default();
        if let Some(i0) = &group.i0 {
            let data = Value::Reals(i0.clone()).into();
            instrument.push(("i0", section("NXdetector", [("data", data)]).into()));
        }
        if !instrument.is_empty() {
            put("instrument", section("NXinstrument", instrument).into());
        }
        if let Some(start) = fields.as_ref().and_then(XdiFields::start_time) {
            put("start_time", text(&start));
        }
        if let Some(end) = fields.as_ref().and_then(XdiFields::end_time) {
            put("end_time", text(&end));
        }
    }

    if group.energy_shift != 0.0 {
        let shift = with_units(Value::Real(group.energy_shift), "eV");
        let parameters = section("NXparameters", [("energy_shift", shift)]);
        if let Some(Member::Group(processing)) = entry.members.get_mut("processing") {
            (processing.members).insert("parameters".to_owned(), parameters.into());
        }
    }

    if let Some((reference, about)) = foil {
        let from_beams = (group.columns_read.as_ref()).is_some_and(|read| read.reference.is_some());
        let spectrum = Spectrum {
            class: "NXsubentry",
            place: "reference/",
            definition: "NXxas",
            title: format!("{}, reference", group.label),
            energy: Member::Link(Link::new("reference/energy", "energy")),
            mu: &reference.mu,
            is_absorbance: from_beams,
            about,
            file,
            steps: steps_of_foil(group, reference),
        };
        let reference = spectrum.group(program);
        (entry.members).insert("reference".to_owned(), reference.into());
    }
    Ok(entry)
}

/// `label` in the letters NeXus has for names.
fn plain(label: &str) -> String {
    let mut name = String::new();
    for c in label.chars() {
        if c.is_ascii_alphanumeric() || c == '.' {
            name.push(c);
        } else if !name.ends_with('_') {
            name.push('_');
        }
    }
    match name.trim_matches(['_', '.']) {
        "" => "entry".to_owned(),
        name => name.to_owned(),
    }
}

/// The content of a file of `entries`, each with the label it is named by, the
/// first one shown first.
fn file(entries: impl IntoIterator<Item = (String, Group)>) -> Group {
    let mut file = Group::default();
    for (label, entry) in entries {
        let mut name = plain(&label);
        let first = name.clone();
        let mut number = 2;
        while file.members.contains_key(&name) {
            name = format!("{first}_{number}");
            number += 1;
        }
        if file.members.is_empty() {
            file.attributes = attributes([("default", &name)]);
        }
        file.members.insert(name, entry.into());
    }
    file
}

/// Writes `entries`, each with the label it is named by, to the file at `path`.
/// An older file there is replaced only by a complete new one, and only where
/// `program` wrote it as such a file or it is empty: a project of its own is
/// left as it is too.
///
/// The text returned says where the new file is open to fewer users than the
/// old one was, as [`project::save`] has it.
pub fn save(
    path: impl AsRef<Path>,
    entries: impl IntoIterator<Item = (String, Group)>,
    program: Program,
) -> Result<Option<String>, NotSaved> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let head = attributes([
        ("NX_class", "NXroot"),
        ("creator", program.name),
        ("creator_version", program.version),
        ("file_time", &project::utc(now)),
    ]);
    let root = file(entries);
    let ((), note) = newfile::replace(
        path.as_ref(),
        project::file::is_left,
        |target, old| may_go(target, old, program.name),
        |new| Ok(project::file::write(new.path(), new.file(), &head, &root)?),
        |_| Ok(()),
    )?;
    Ok(note)
}

/// Refuses to replace `old`, the file at `target`, unless `program` wrote it as
/// one of these files. Its projects say what they are in `format`.
fn may_go(target: &Path, old: &fs::File, program: &str) -> Result<(), NotSaved> {
    if old.metadata()?.len() == 0 {
        return Ok(());
    }
    let file = project::file::Project::open(target).map_err(|e| match e {
        ProjectError::NotAProject(why) => NotSaved::Foreign(why),
        e => e.into(),
    })?;
    let head = file.head(&["creator", "format"]);
    if head.contains_key("format") {
        return Err(NotSaved::Foreign("it is a project".to_owned()));
    }
    match head.get("creator") {
        Some(Attribute::Text(creator)) if creator == program => Ok(()),
        _ => Err(NotSaved::Foreign(format!(
            "it does not say that {program} wrote it"
        ))),
    }
}
