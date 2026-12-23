//! The spectra and their settings in a project.

use std::collections::BTreeMap;

use super::ProjectError;
use super::record::{Stored, numbered, put, take};
use super::tree::{Attribute, Group, Member, Value};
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
    }
    "found": "NXparameters" {
        e0 in "eV",
        edge_step,
        pre1 in "eV",
        pre2 in "eV",
        norm1 in "eV",
        norm2 in "eV",
        nnorm,
        rbkg in "angstrom",
        bkg_gave_up,
    }
    "normalization": "NXdata" {
        norm,
        flat,
        pre_edge,
        post_edge,
        dmude,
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
        nnorm,
        nvict,
        npre,
        pre1 in "eV",
        pre2 in "eV",
        norm1 in "eV",
        norm2 in "eV",
        make_flat,
    }
}

record! {
    struct AutobkParams: "NXparameters" {
        rbkg in "angstrom",
        nknots,
        ek0 in "eV",
        edge_step,
        kmin in "1/angstrom",
        kmax in "1/angstrom",
        kweight,
        dk in "1/angstrom",
        win as "window",
        nfft,
        kstep in "1/angstrom",
        nclamp,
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
        nfft,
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
        nfft,
    }
}

record! {
    struct ColumnsRead: "NXparameters" { spec as "mu", unit, reference, monitors, skip, labels }
}

record! {
    enum MuSpec: "NXparameters" {
        "transmission" = Transmission { energy, i0, it },
        "fluorescence" = Fluorescence { energy, i0, channels },
        "reference" = Reference { energy, it, iref },
        "mu" = Raw { energy, mu },
    }
}

record! {
    struct EnergyColumn: "NXparameters" { index, unit }
}

record! {
    struct ReferenceColumns: "NXparameters" { it, iref }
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
        project as "reading",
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

/// The labels of columns, by index.
impl Stored for BTreeMap<usize, String> {
    fn store(&self) -> Result<Member, ProjectError> {
        let mut group = Group::of_class("NXcollection");
        let (columns, labels): (Vec<usize>, Vec<String>) =
            self.iter().map(|(&i, label)| (i, label.clone())).unzip();
        group.members.insert("columns".to_owned(), columns.store()?);
        group.members.insert("labels".to_owned(), labels.store()?);
        Ok(group.into())
    }

    fn read(member: &Member) -> Result<Self, ProjectError> {
        let group = member.as_group()?;
        let columns: Vec<usize> = super::Field::take("columns", group)?;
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

/// How many numbers `entry` has at `place`, if it is set.
fn points(entry: &Group, place: &str) -> Option<usize> {
    let (section, name) = place.split_once('/')?;
    match entry.section(section).ok()?.members.get(name)? {
        Member::Data(data) => match &data.value {
            Value::Reals(values) => Some(values.len()),
            _ => None,
        },
        _ => None,
    }
}

/// Makes the sections of `entry` plots as NeXus programs know them, once each
/// curve is as long as what it is drawn against. One without a point is none.
fn plots(group: &XasGroup, entry: &mut Group) -> Result<(), ProjectError> {
    let text = |text: &str| Attribute::Text(text.to_owned());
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
            let (Some(found), wanted) = (points(entry, &place), points(entry, axis)) else {
                continue;
            };
            if wanted != Some(found) {
                let problem = match wanted {
                    Some(wanted) => format!("has {found} points and {axis} {wanted}"),
                    None => format!("is there without {axis}"),
                };
                return Err(ProjectError::at(format!("/{place}"), problem));
            }
        }
        let drawn: Vec<&str> = drawn
            .iter()
            .copied()
            .filter(|name| points(entry, &format!("{section}/{name}")) > Some(0))
            .collect();
        let Some(Member::Group(plot)) = entry.members.get_mut(section) else {
            continue;
        };
        let Some((signal, beside)) = drawn.split_first() else {
            let class = text("NXcollection");
            plot.attributes.insert("NX_class".to_owned(), class);
            continue;
        };
        let (home, name) = axis.split_once('/').unwrap_or((section, axis));
        if home != section {
            let link = Member::Link(axis.to_owned());
            plot.members.insert(name.to_owned(), link);
        }
        plot.attributes.insert("signal".to_owned(), text(signal));
        plot.attributes.insert("axes".to_owned(), text(name));
        if !beside.is_empty() {
            let beside = beside.iter().map(|name| name.to_string()).collect();
            plot.attributes
                .insert("auxiliary_signals".to_owned(), Attribute::Texts(beside));
        }
    }
    let shown = if only_chi { "chi_k" } else { "raw" };
    entry.attributes.insert("default".to_owned(), text(shown));
    Ok(())
}

/// Puts `groups` into `root`, as its members `g00001`, `g00002` and so on.
pub fn put_groups(root: &mut Group, groups: &[XasGroup]) -> Result<(), ProjectError> {
    for (name, group) in numbered("g").zip(groups) {
        if name == FIRST {
            let first = Attribute::Text(FIRST.to_owned());
            root.attributes.insert(DEFAULT.to_owned(), first);
        }
        put(root, &name, group)?;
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
    let names = numbered("g").take(count);
    let mut groups: Vec<XasGroup> = names
        .map(|name| take(root, &name))
        .collect::<Result<_, _>>()?;
    let first = (count > 0).then(|| Attribute::Text(FIRST.to_owned()));
    if root.attributes.remove(DEFAULT) != first {
        let problem = format!("is not {}", if count > 0 { FIRST } else { "to be there" });
        return Err(ProjectError::at(format!("/@{DEFAULT}"), problem));
    }
    // Two readings of a project have the same keys for other groups.
    let again = reading();
    for group in &mut groups {
        let foil = group
            .reference
            .as_mut()
            .and_then(|foil| foil.athena.as_mut());
        for athena in group.athena.iter_mut().chain(foil) {
            athena.project ^= again;
        }
    }
    Ok(groups)
}

/// The attribute of the root that says which group another program shows.
const DEFAULT: &str = "default";
const FIRST: &str = "g00001";
