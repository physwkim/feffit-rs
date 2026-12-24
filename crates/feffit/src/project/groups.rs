//! The spectra and their settings in a project.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

use super::ProjectError;
use super::record::{DEFAULT, PlaceInList, Stored, numbered, put, take};
use super::tree::{Attribute, Group, Link, Member};
use crate::record;
use crate::xafsft::Window;
use crate::xasdata::athena::{AthenaArgs, AthenaStatement, PerlValue, reading};
use crate::xasdata::process::align::AlignWith;
use crate::xasdata::process::e0::E0BeforeShift;
use crate::xasdata::process::merge::MergeSpace;
use crate::xasdata::xmu::{ColumnsRead, EnergyColumn, MonitorPolicy, MuSpec, ReferenceColumns};
use crate::xasdata::{
    DataType, EnergyUnit, FtParams, ReduceParams, Reference, XasGroup, XftrParams,
};
use crate::xasproc::{AutobkParams, PreEdgeParams};

record! {
    struct XasGroup: "NXentry" {
        label as "title",
        reference as "foil",
        reduced_with as "settings",
        athena,
    }
    "raw": "NXdata" {
        energy in "eV",
        mu,
        i0,
        it,
        iflu,
        iref,
        signal,
        stddev,
    }
    "source": "NXcollection" {
        filename as "file_name",
        columns_read as "columns",
        source_header as "header",
        made_from,
        merged,
        absorber,
        data_type,
        normalized,
        importance,
        energy_shift in "eV",
        energy_shift_error in "eV",
        e0_before_shift,
        edits,
        file_number: number,
    }
    "found": "NXparameters" {
        e0 in "eV",
        edge_step,
        pre1 in "eV" [relative_to = "e0"],
        pre2 in "eV" [relative_to = "e0"],
        norm1 in "eV" [relative_to = "e0"],
        norm2 in "eV" [relative_to = "e0"],
        nnorm: number,
        rbkg in "angstrom",
        bkg_gave_up,
    }
    "normalization": "NXdata" {
        norm,
        flat,
        pre_edge,
        post_edge,
        dmude in "1/eV",
    }
    "background": "NXdata" {
        bkg,
        delta_bkg as "bkg_errors",
    }
    "chi_k": "NXdata" {
        k in "1/angstrom",
        chi,
        delta_chi as "chi_errors",
    }
    "chi_r": "NXdata" {
        r in "angstrom",
        chir_mag as "magnitude",
        chir_re as "real",
        chir_im as "imaginary",
    }
    "chi_q": "NXdata" {
        q in "1/angstrom",
        chiq_mag as "magnitude",
        chiq_re as "real",
        chiq_im as "imaginary",
    }
    with plots
}

record! {
    struct Reference: "NXdata" { mu, e0 in "eV", athena }
}

record! {
    struct ReduceParams: "NXprocess" { pre, autobk, ft, xftr }
}

record! {
    struct PreEdgeParams: "NXparameters" {
        e0 in "eV",
        step,
        nnorm: number,
        nvict,
        npre,
        pre1 in "eV" [relative_to = "e0"],
        pre2 in "eV" [relative_to = "e0"],
        norm1 in "eV" [relative_to = "e0"],
        norm2 in "eV" [relative_to = "e0"],
        make_flat,
    }
}

record! {
    struct AutobkParams: "NXparameters" {
        rbkg in "angstrom",
        nknots: number,
        ek0 in "eV",
        edge_step,
        kmin in "1/angstrom",
        kmax in "1/angstrom",
        kweight,
        dk in "1/angstrom",
        win as "window",
        nfft: number,
        kstep in "1/angstrom",
        nclamp: number,
        clamp_lo,
        clamp_hi,
        k_std in "1/angstrom",
        chi_std,
    }
}

record! {
    struct FtParams: "NXparameters" {
        kmin in "1/angstrom",
        kmax in "1/angstrom",
        kweight,
        dk in "1/angstrom",
        window,
        rmax_out in "angstrom",
        nfft: number,
        kstep in "1/angstrom",
    }
}

record! {
    struct XftrParams: "NXparameters" {
        rmin in "angstrom",
        rmax in "angstrom",
        dr in "angstrom",
        rweight,
        window,
        qmax_out in "1/angstrom",
        nfft: number,
    }
}

record! {
    struct ColumnsRead: "NXparameters" { spec as "mu", unit as "unit_in_file", reference, monitors, skip: number, labels }
}

record! {
    enum MuSpec: "NXparameters" {
        "transmission" = Transmission { energy, i0: place, it: place },
        "fluorescence" = Fluorescence { energy, i0: place, channels: place },
        "reference" = Reference { energy, it: place, iref: place },
        "mu" = Raw { energy, mu: place },
    }
}

record! {
    struct EnergyColumn: "NXparameters" { index: place, unit as "unit_in_file" }
}

record! {
    struct ReferenceColumns: "NXparameters" { it: place, iref: place }
}

record! {
    struct E0BeforeShift: "NXparameters" {
        of,
        spectrum,
        e0 in "eV",
        shift in "eV",
        found in "eV",
    }
}

record! {
    struct AthenaArgs: "NXcollection" {
        key,
        args,
        other,
        project: number as "reading",
        standard,
        journal,
        statements,
    }
}

record! {
    struct AthenaStatement: "NXcollection" { text, names }
}

record! {
    enum Window {
        Hanning = "hanning",
        Fha = "fha",
        Parzen = "parzen",
        Welch = "welch",
        Kaiser = "kaiser",
        Bes = "bes",
        Sine = "sine",
        Gaussian = "gaussian",
    }
}

record! {
    enum DataType { Mu = "mu", Xanes = "xanes" }
}

record! {
    enum MergeSpace { Mu = "mu", Norm = "norm", Chi = "chi" }
}

record! {
    enum AlignWith { Mu = "mu", Reference = "reference" }
}

record! {
    enum EnergyUnit { Ev = "eV", Kev = "keV" }
}

record! {
    enum MonitorPolicy { AsRecorded = "as recorded", ClampNonPositive = "clamped above 0" }
}

/// The labels of columns, by their places.
impl Stored for BTreeMap<usize, String> {
    fn store(&self) -> Result<Member, ProjectError> {
        let mut group = Group::of_class("NXcollection");
        let (columns, labels): (Vec<usize>, Vec<String>) =
            self.iter().map(|(&i, label)| (i, label.clone())).unzip();
        group
            .members
            .insert("columns".to_owned(), PlaceInList(columns).store()?);
        group.members.insert("labels".to_owned(), labels.store()?);
        Ok(group.into())
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let group = member.as_group()?;
        let PlaceInList(columns): PlaceInList<Vec<usize>> = super::Field::take("columns", group)?;
        let labels: Vec<String> = super::Field::take("labels", group)?;
        Ok(columns.into_iter().zip(labels).collect())
    }
}

/// An absorber and its edge.
impl Stored for (String, String) {
    fn store(&self) -> Result<Member, ProjectError> {
        vec![self.0.clone(), self.1.clone()].store()
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let texts = Vec::<String>::read(member)?;
        let [element, edge] = <[String; 2]>::try_from(texts)
            .map_err(|texts| ProjectError::at("", format!("has {} texts, not two", texts.len())))?;
        Ok((element, edge))
    }
}

/// The k and χ(k) of a background standard.
impl Stored for (Vec<f64>, Vec<f64>) {
    fn store(&self) -> Result<Member, ProjectError> {
        let mut group = Group::of_class("NXcollection");
        group.members.insert("k".to_owned(), self.0.store()?);
        group.describe("k", "units", "1/angstrom");
        group.members.insert("chi".to_owned(), self.1.store()?);
        Ok(group.into())
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let group = member.as_group()?;
        let k: Vec<f64> = super::Field::take("k", group)?;
        let chi: Vec<f64> = super::Field::take("chi", group)?;
        if k.len() != chi.len() {
            let problem = format!("has {} points and k {}", chi.len(), k.len());
            return Err(ProjectError::at("/chi", problem));
        }
        Ok((k, chi))
    }
}

/// The arguments of an Athena record, as JSON: `[["bkg_e0", "7112"], …]`,
/// where `undef` is `null` and a list a list.
impl Stored for Vec<(String, PerlValue)> {
    fn store(&self) -> Result<Member, ProjectError> {
        fn json(value: &PerlValue) -> serde_json::Value {
            match value {
                PerlValue::Str(text) => text.as_str().into(),
                PerlValue::Undef => serde_json::Value::Null,
                PerlValue::List(values) => values.iter().map(json).collect(),
            }
        }
        let args: serde_json::Value = self
            .iter()
            .map(|(name, value)| serde_json::Value::from(vec![name.as_str().into(), json(value)]))
            .collect();
        args.to_string().store()
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        use serde_json::Value;
        fn perl(value: Value) -> Option<PerlValue> {
            Some(match value {
                Value::String(text) => PerlValue::Str(text),
                Value::Null => PerlValue::Undef,
                Value::Array(values) => {
                    PerlValue::List(values.into_iter().map(perl).collect::<Option<_>>()?)
                }
                _ => return None,
            })
        }
        let text = String::read(member)?;
        let args: Vec<(String, Value)> = serde_json::from_str(&text)
            .map_err(|e| ProjectError::at("", format!("cannot be read: {e}")))?;
        args.into_iter()
            .map(|(name, value)| {
                let not_text =
                    || ProjectError::at("", format!("{name:?} has a value that is no text"));
                Ok((name.clone(), perl(value).ok_or_else(not_text)?))
            })
            .collect()
    }
}

/// The plots of an entry: a section, what it is drawn against, what is drawn,
/// the main curve first, and what else goes with it point for point.
const PLOTS: [(&str, &str, &[&str], &[&str]); 7] = [
    (
        "raw",
        "raw/energy",
        &["mu"],
        &["i0", "it", "iflu", "iref", "signal", "stddev"],
    ),
    ("foil", "raw/energy", &["mu"], &[]),
    (
        "normalization",
        "raw/energy",
        &["norm", "flat"],
        &["pre_edge", "post_edge", "dmude"],
    ),
    ("background", "raw/energy", &["bkg"], &["bkg_errors"]),
    ("chi_k", "chi_k/k", &["chi"], &["chi_errors"]),
    ("chi_r", "chi_r/r", &["magnitude", "real", "imaginary"], &[]),
    ("chi_q", "chi_q/q", &["magnitude", "real", "imaginary"], &[]),
];

/// Makes the sections of `entry` plots, once each curve is as long as what it
/// is drawn against, with the spread of the scans as the errors of its curve.
fn plots(group: &XasGroup, entry: &mut Group) -> Result<(), ProjectError> {
    // A group of χ(k) alone.
    let only_chi = group.energy.is_empty() && group.chi.is_some();
    for (section, axis, drawn, others) in PLOTS {
        for name in drawn.iter().chain(others) {
            let place = format!("{section}/{name}");
            let axis = if only_chi && place == "raw/stddev" {
                "chi_k/k"
            } else {
                axis
            };
            entry.check_length(&place, axis)?;
        }
        entry.plot(section, axis, drawn);
    }
    // What of k its χ is multiplied by. Without the settings, a transform's is
    // not known.
    let transformed = group.reduced_with.as_ref().map(|used| used.ft.kweight);
    for (section, kweight) in [
        ("chi_k", Some(0)),
        ("chi_r", transformed),
        ("chi_q", transformed),
    ] {
        let plot = entry.members.get_mut(section).zip(kweight);
        if let Some((Member::Group(plot), kweight)) = plot
            && plot.attributes.contains_key("signal")
        {
            let kweight = Attribute::Whole(kweight.into());
            plot.attributes.insert("kweight".to_owned(), kweight);
        }
    }
    if group
        .stddev
        .as_ref()
        .is_some_and(|spread| !spread.is_empty())
    {
        // NeXus finds the errors of a curve as <curve>_errors. chi_errors is
        // delta_chi, so that the spread of χ(k) has the older name.
        let (section, name) = if only_chi {
            ("chi_k", "errors")
        } else {
            ("raw", "mu_errors")
        };
        let link = Link::new(&format!("{section}/{name}"), "raw/stddev");
        if let Some(Member::Group(plot)) = entry.members.get_mut(section) {
            plot.members.insert(name.to_owned(), Member::Link(link));
        }
    }
    Ok(())
}

/// The Athena records of `group`, each with its place in it.
fn records(group: &mut XasGroup) -> impl Iterator<Item = (&'static str, &mut AthenaArgs)> {
    let foil = group
        .reference
        .as_mut()
        .and_then(|foil| foil.athena.as_mut());
    let own = group.athena.as_mut().map(|own| ("athena", own));
    own.into_iter()
        .chain(foil.map(|foil| ("foil/athena", foil)))
}

/// Puts `groups` into `root`, as its members `g00001`, `g00002` and so on. The
/// readings of Athena projects in them are numbered from 1, by first use.
pub fn put_groups(root: &mut Group, groups: &[XasGroup]) -> Result<(), ProjectError> {
    let mut readings: HashMap<u64, u64> = HashMap::new();
    for (name, group) in numbered("g").zip(groups) {
        let foil = group
            .reference
            .as_ref()
            .and_then(|foil| foil.athena.as_ref());
        let mut group = Cow::Borrowed(group);
        if group.athena.is_some() || foil.is_some() {
            for (_, record) in records(group.to_mut()) {
                let next = readings.len() as u64 + 1;
                record.project = *readings.entry(record.project).or_insert(next);
            }
        }
        put(root, &name, &*group)?;
    }
    Ok(())
}

/// Takes the groups [`put_groups`] put into `root` out of it, in their order.
/// What is then left in `root` is no part of them.
pub fn take_groups(root: &mut Group) -> Result<Vec<XasGroup>, ProjectError> {
    let is_group = |name: &&String| {
        let number = name.strip_prefix('g');
        number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    let count = root.members.keys().filter(is_group).count();
    // Two openings of a project have the same keys for other groups.
    let mut readings: Vec<u64> = Vec::new();
    let mut groups: Vec<XasGroup> = Vec::with_capacity(count);
    for name in numbered("g").take(count) {
        let mut group: XasGroup = take(root, &name)?;
        for (place, record) in records(&mut group) {
            let number = record.project;
            if number == readings.len() as u64 + 1 {
                readings.push(reading());
            }
            let own = number
                .checked_sub(1)
                .and_then(|at| readings.get(at as usize));
            record.project = *own.ok_or_else(|| {
                let problem = format!("is {number}, not one from 1 to {}", readings.len() + 1);
                ProjectError::at(format!("/{name}/{place}/reading"), problem)
            })?;
        }
        groups.push(group);
    }
    if root.attributes.contains_key(DEFAULT) && root.shown().is_none() {
        let problem = "does not name a member that is there";
        return Err(ProjectError::at(format!("/@{DEFAULT}"), problem));
    }
    Ok(groups)
}

/// The place in a file of the group that is at `at` in the list
/// [`put_groups`] is given, as in `/g00001`.
pub fn place_of_group(at: usize) -> String {
    format!("/g{}", PlaceInList(at).member())
}
