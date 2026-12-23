//! Athena records to and from [`XasGroup`]s, with the parameters that reduce
//! each one as its record says.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use rayon::prelude::*;

use super::{AthenaArgs, AthenaProject, AthenaRecord, AthenaStatement, PerlValue};
use crate::digits::given;
use crate::number;
use crate::xafsft::Window;
use crate::xasdata::batch::{ReduceParams, reduce_group};
use crate::xasdata::group::{DataType, Reference, XasGroup};
use crate::xasdata::process::merge::MergeSpace;
use crate::xasdata::reader::ColumnFile;
use crate::xasdata::reduce::{FtParams, XftrParams, normalize, xftf_group, xftr_group};
use crate::xasproc::mathutils::{KTOE, etok, finite_span, interp_linear};
use crate::xasproc::{AutobkParams, PreEdgeParams, ReduceError, check_standard};

/// What Athena computes for a record of its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stages {
    /// μ(E): normalization, background, both Fourier transforms.
    Background,
    /// XANES μ(E): normalization only.
    Normalize,
    /// χ(k): both Fourier transforms only.
    Transform,
    /// A record of no kind: nothing.
    Raw,
}

impl Stages {
    /// The stages `g` holds the results of.
    pub fn of(g: &XasGroup) -> Self {
        match (g.energy.is_empty(), g.chi.is_some(), g.norm.is_some()) {
            (true, true, _) => Stages::Transform,
            (false, true, _) => Stages::Background,
            (_, false, true) => Stages::Normalize,
            _ => Stages::Raw,
        }
    }

    /// Compute these stages of `g` with `p`, which become its
    /// [`reduced_with`](XasGroup::reduced_with), so the next tool computes it
    /// with them too. A group computed in no stage whose settings are its
    /// record holds `p`'s E0 there, as Athena sets a record's E0 whatever it
    /// shows; the rest of `p` is its record's already.
    pub fn run(self, g: &mut XasGroup, p: &ReduceParams) -> Result<(), ReduceError> {
        match self {
            Stages::Background => {
                return reduce_group(g, &p.pre, &p.autobk, &p.ft, &p.xftr, 1.0);
            }
            Stages::Normalize => normalize(g, &p.pre)?,
            Stages::Transform => {
                let mut done = g.clone();
                xftf_group(&mut done, &p.ft)?;
                xftr_group(&mut done, &p.xftr)?;
                *g = done;
            }
            Stages::Raw => {
                if let (None, Some(a)) = (&g.reduced_with, &mut g.athena) {
                    if let Some(e0) = p.pre.e0 {
                        a.hold_e0(e0);
                    }
                    return Ok(());
                }
            }
        }
        g.reduced_with = Some(p.with_one_e0().into_owned());
        Ok(())
    }
}

/// A group read from a record, with its record's parameters.
pub struct ImportedGroup {
    pub group: XasGroup,
    pub params: ReduceParams,
    pub stages: Stages,
    /// The group whose χ(k) is this one's background standard (`bkg_stan`):
    /// its place in [`Imported::groups`] followed by [`Imported::foils`].
    pub standard: Standard,
}

pub struct Imported {
    pub groups: Vec<ImportedGroup>,
    /// The reference foils that are background standards, computed for their
    /// χ(k) alone.
    pub foils: Vec<ImportedGroup>,
    /// What could not be read as written, a line each.
    pub notes: Vec<String>,
}

/// The groups of an [`Imported`] with their results.
pub struct Reduced {
    /// Each group in order, with how its computation went.
    pub groups: Vec<(XasGroup, Result<(), ReduceError>)>,
    /// The import's notes and what the computation could not do as written.
    pub notes: Vec<String>,
}

/// The background standard of one of a project's groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standard {
    Unset,
    /// The χ(k) of the group in this place.
    Group(usize),
    /// One the group is computed without, as a note tells.
    Lost,
}

impl Standard {
    /// That of the group in the place `at` of those to save, the last of them
    /// their `foils`. `named` finds the one its record names, which speaks for
    /// the group while its settings hold that standard; one computed since has
    /// another χ(k).
    fn to_save(
        groups: &[&XasGroup],
        foils: std::ops::Range<usize>,
        at: usize,
        named: impl Fn(&AthenaArgs) -> Option<usize>,
        fallback: &ReduceParams,
    ) -> Self {
        let g = groups[at];
        let p = Source::of(g).params(fallback);
        let set = (p.autobk.k_std.as_ref(), p.autobk.chi_std.as_ref());
        let record = g
            .athena
            .as_ref()
            .filter(|a| set == a.standard.as_ref().map(|(k, chi)| (k, chi)).unzip());
        let named = record.and_then(named).filter(|&s| s != at);
        let project = |g: &XasGroup| g.athena.as_ref().map_or(0, |a| a.project);
        let (Some(_), Some(_)) = set else {
            // One reduced here was computed with none, as its settings say, and
            // Athena computes no background of a χ(k).
            let by_record = g.reduced_with.is_none() && !g.energy.is_empty();
            return match (named, record.and_then(AthenaArgs::standard_key)) {
                (Some(s), _) => Standard::Group(s),
                (None, Some(_)) if by_record => Standard::Lost,
                (None, _) => Standard::Unset,
            };
        };
        (groups.iter().enumerate())
            .filter(|&(i, s)| i != at && (s.k.as_ref(), s.chi.as_ref()) == set)
            // A twin from another reading of the project has the same χ.
            .min_by_key(|(_, s)| project(s) != project(g))
            .map(|(i, _)| i)
            .or(named.filter(|s| g.chi.is_none() || foils.contains(s)))
            .map_or(Standard::Lost, Standard::Group)
    }

    fn group(self) -> Option<usize> {
        match self {
            Standard::Group(at) => Some(at),
            Standard::Unset | Standard::Lost => None,
        }
    }

    /// This standard's group, where its χ(k) will not be what it was, and
    /// `why`: it, or one further along the chain of `standards`, has a
    /// background `computed` from other than what it was.
    fn changed(
        self,
        standards: &[Self],
        computed: impl Fn(usize) -> bool,
        why: impl Fn(usize) -> Option<String>,
    ) -> Option<(usize, String)> {
        let of = self.group()?;
        std::iter::successors(Some(of), |&s| standards[s].group())
            .take(standards.len())
            .take_while(|&s| computed(s))
            .find_map(why)
            .map(|why| (of, why))
    }
}

impl Imported {
    /// Compute each group's results as Athena does for its kind, a background
    /// standard before the groups it serves; `progress` hears of each group
    /// done.
    pub fn reduce(self, progress: impl Fn() + Sync) -> Reduced {
        type Done = Option<Result<(), ReduceError>>;
        let Imported {
            mut groups,
            foils,
            mut notes,
        } = self;
        let read = groups.len();
        groups.extend(foils);
        let background = |g: &ImportedGroup| g.stages == Stages::Background;
        let serves: Vec<bool> = (0..groups.len())
            .map(|i| {
                let served = |g: &ImportedGroup| background(g) && g.standard == Standard::Group(i);
                groups.iter().any(served)
            })
            .collect();
        let mut done: Vec<Done> = groups.iter().map(|_| None).collect();
        let run = |(i, (item, done)): (usize, (&mut ImportedGroup, &mut Done))| {
            *done = Some(item.stages.run(&mut item.group, &item.params));
            if i < read {
                progress();
            }
        };
        let mut hand_standards = |groups: &mut [ImportedGroup], done: &[Done], computed_with_it| {
            for i in 0..groups.len() {
                let item = &groups[i];
                let Some(s) = item
                    .standard
                    .group()
                    .filter(|_| background(item) == computed_with_it)
                else {
                    continue;
                };
                let standard = &groups[s];
                let found = match (&standard.group.k, &standard.group.chi, &done[s]) {
                    _ if computed_with_it && serves[i] => {
                        Err("is not used: it is itself another group's standard".to_owned())
                    }
                    (Some(k), Some(chi), Some(Ok(()))) => check_standard(k, chi)
                        .map(|()| (k.clone(), chi.clone(), standard.group.chi_notes()))
                        .map_err(|e| format!("is not used: {e}")),
                    (.., Some(Err(e))) => Err(format!("has no χ(k), so it is not used: {e}")),
                    _ => Err("has no χ(k), so it is not used".to_owned()),
                };
                let label = standard.group.label.clone();
                match found {
                    Ok((k, chi, known)) => {
                        let item = &mut groups[i];
                        notes.extend(known.into_iter().map(|note| {
                            let of = &item.group.label;
                            format!("'{of}': its background standard '{label}': {note}")
                        }));
                        if let Some(record) = &mut item.group.athena {
                            record.standard = Some((k.clone(), chi.clone()));
                        }
                        let made_with = item.group.reduced_with.as_mut();
                        let autobk = &mut made_with.unwrap_or(&mut item.params).autobk;
                        autobk.k_std = Some(k);
                        autobk.chi_std = Some(chi);
                    }
                    Err(why) => notes.push(lose_standard(groups, i, &label, &why)),
                }
            }
        };
        (groups.par_iter_mut().zip(&mut done))
            .enumerate()
            .filter(|(i, _)| serves[*i])
            .for_each(run);
        hand_standards(&mut groups, &done, true);
        (groups.par_iter_mut().zip(&mut done))
            .enumerate()
            .filter(|(_, (_, done))| done.is_none())
            .for_each(run);
        hand_standards(&mut groups, &done, false);
        let standards: Vec<Standard> = groups.iter().map(|g| g.standard).collect();
        for item in &groups {
            let without = |i: usize| {
                (standards[i] == Standard::Lost)
                    .then(|| "it depends on a standard that is not used".to_owned())
            };
            let computed = |i: usize| background(&groups[i]);
            if let Some((s, why)) = item.standard.changed(&standards, computed, without) {
                notes.push(format!(
                    "'{}': its background standard '{}' may have another χ(k) than when saved: \
                     {why}",
                    item.group.label, groups[s].group.label
                ));
            }
        }
        let groups = (groups.into_iter().zip(done))
            .take(read)
            .map(|(item, done)| (item.group, done.unwrap_or(Ok(()))))
            .collect();
        Reduced { groups, notes }
    }
}

pub struct Exported {
    pub project: AthenaProject,
    /// What the project does not carry as it was, and which groups Athena cannot
    /// compute as they were, a line each.
    pub notes: Vec<String>,
}

/// The clamp count Demeter's AUTOBK templates pass, whatever `bkg_nclamp`
/// says.
const ATHENA_NCLAMP: usize = 5;

/// The post-edge terms Demeter reads a record without `bkg_nnorm` with, as
/// Athena 0.8 wrote every record: its default of 3.
const ATHENA_NNORM: f64 = 3.0;

/// Demeter's clamp words and their values (`clamp.demeter_conf`).
const CLAMP_WORDS: [(&str, f64); 6] = [
    ("none", 0.0),
    ("slight", 3.0),
    ("weak", 6.0),
    ("medium", 12.0),
    ("strong", 24.0),
    ("rigid", 96.0),
];

/// Args that name another record by its key.
const LINKS: [&str; 2] = ["reference", "referencegroup"];

/// Record types whose x is not energy or k, which a group cannot hold.
const UNREAD_KINDS: [(&str, &str); 3] = [
    ("is_rsp", "χ(R)"),
    ("is_qsp", "χ(q)"),
    ("is_pixel", "pixel-scale"),
];

/// The key of the record `r` is tied to as its reference.
fn partner(r: &AthenaRecord) -> Option<&str> {
    LINKS
        .iter()
        .find_map(|k| r.arg_str(k))
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// The data's name in Athena's name for a reference record, `  Ref <name>`.
fn named_after(label: &str) -> Option<&str> {
    let rest = label.trim_start().strip_prefix("Ref")?;
    rest.starts_with(char::is_whitespace).then(|| rest.trim())
}

/// Put each reference record, a μ(E) record named as Athena names them and
/// tied to a μ(E) record not so named, into that record's group as its foil.
/// A record says nothing else of being one, and data may be called `Ref …`
/// too: of two so named, the foil is the one named after the other. A foil
/// that reaches none of the data's energies stays a group. Returns the foils
/// as they were read.
fn fold_references<'a>(
    read: &mut Vec<(&'a AthenaRecord, ImportedGroup)>,
    notes: &mut Vec<String>,
) -> Vec<(&'a AthenaRecord, ImportedGroup)> {
    let index: HashMap<&str, usize> = read
        .iter()
        .enumerate()
        .map(|(i, (r, _))| (r.key.as_str(), i))
        .collect();
    let tied = |i: usize| {
        partner(read[i].0)
            .and_then(|k| index.get(k).copied())
            .filter(|&j| j != i)
    };
    let label = |i: usize| read[i].1.group.label.trim().to_owned();
    let mu = |i: usize| !read[i].1.group.energy.is_empty();
    let after = |i: usize| named_after(&read[i].1.group.label);
    let foil = |i: usize, j: usize| {
        after(i).is_some_and(|data| after(j).is_none() || (data == label(j) && tied(j) == Some(i)))
    };
    let mut folds: Vec<(usize, usize)> = Vec::new();
    let mut told = HashSet::new();
    let ends = |i: usize| {
        let e = &read[i].1.group.energy;
        finite_span(e.iter().copied()).unwrap_or((f64::NAN, f64::NAN))
    };
    for i in 0..read.len() {
        let Some(j) = tied(i) else {
            continue;
        };
        if !(foil(i, j) && mu(i) && mu(j)) {
            continue;
        }
        let (from, to) = ends(i);
        if !read[j]
            .1
            .group
            .energy
            .iter()
            .any(|e| (from..=to).contains(e))
        {
            told.insert((i.min(j), i.max(j)));
            notes.push(format!(
                "'{}': its reference '{}', measured from {from:.1} to {to:.1} eV, reaches \
                 none of its energies, so it is kept as a group",
                label(j),
                label(i)
            ));
            continue;
        }
        if folds.iter().any(|&(_, d)| d == j) {
            notes.push(format!(
                "'{}': '{}' is tied to it as well as its foil, so it is kept as a group",
                label(j),
                label(i)
            ));
            continue;
        }
        folds.push((i, j));
    }
    for i in 0..read.len() {
        let Some(j) = tied(i) else {
            continue;
        };
        let pair = (i.min(j), i.max(j));
        let folded = folds
            .iter()
            .any(|&(f, d)| f == i || d == i || f == j || d == j);
        if !folded && mu(i) && mu(j) && told.insert(pair) {
            notes.push(format!(
                "'{}' and '{}' are tied as each other's reference, but their names do not \
                 tell which is the foil (Athena names it 'Ref …'), so both are kept as groups",
                label(pair.0),
                label(pair.1)
            ));
        }
    }
    let placed: Vec<(usize, Reference)> = folds
        .iter()
        .map(|&(f, d)| {
            let (foil, data) = (&read[f].1.group, &read[d].1.group);
            let mu = if foil.energy == data.energy {
                foil.mu.clone()
            } else {
                let (from, to) = ends(f);
                let mut mu = interp_linear(&data.energy, &foil.energy, &foil.mu);
                let mut short = false;
                for (mu, e) in mu.iter_mut().zip(&data.energy) {
                    if !(from..=to).contains(e) {
                        *mu = f64::NAN;
                        short = true;
                    }
                }
                notes.push(format!(
                    "'{}': its reference '{}' was measured on other energies; \
                     it is interpolated onto these{}",
                    label(d),
                    label(f),
                    if short {
                        format!(", with no value outside {from:.1} to {to:.1} eV")
                    } else {
                        String::new()
                    }
                ));
                mu
            };
            let dropped: Vec<&str> = [
                ("I0", foil.i0.is_some()),
                ("signal", foil.signal.is_some()),
                ("spread", foil.stddev.is_some()),
            ]
            .into_iter()
            .filter_map(|(what, held)| held.then_some(what))
            .collect();
            if !dropped.is_empty() {
                notes.push(format!(
                    "'{}': its reference '{}' is kept as its μ(E), without its {}",
                    label(d),
                    label(f),
                    dropped.join(", ")
                ));
            }
            let e0 = read[f].0.e0();
            let athena = foil.athena.clone();
            (d, Reference { mu, e0, athena })
        })
        .collect();
    for (d, foil) in placed {
        read[d].1.group.reference = Some(foil);
    }
    let mut gone: Vec<usize> = folds.iter().map(|&(f, _)| f).collect();
    gone.sort_unstable();
    gone.into_iter().rev().map(|f| read.remove(f)).collect()
}

/// The key of the record whose χ(k) is `item`'s background standard, for a
/// record of a kind that has one.
fn standard_named(item: &ImportedGroup) -> Option<&str> {
    let record = item.group.athena.as_ref()?;
    record
        .standard_key()
        .filter(|_| item.stages != Stages::Transform)
}

/// Have the group in the place `at` computed without the background standard
/// `named`, and say `why` in the note returned. Its record names none from here
/// on, nor does the copy a foil's partner holds, so the group is saved as it
/// was computed.
fn lose_standard(groups: &mut [ImportedGroup], at: usize, named: &str, why: &str) -> String {
    let item = &mut groups[at];
    item.standard = Standard::Lost;
    let note = format!(
        "'{}': its background standard '{named}' {why}",
        item.group.label
    );
    if let Some(record) = &mut item.group.athena {
        record.name_no_standard();
        let key = record.key.clone();
        (groups.iter_mut())
            .filter_map(|g| g.group.reference.as_mut()?.athena.as_mut())
            .filter(|foil| foil.key == key)
            .for_each(AthenaArgs::name_no_standard);
    }
    note
}

/// `foil`, measured with `g`, as the group Athena has it as: as its record
/// says, else of its data's type, as Athena types a foil read from columns.
/// Its E0 is the caller's to normalize it at.
pub(crate) fn foil_group(g: &XasGroup, foil: &Reference, label: String) -> XasGroup {
    let Reference { mu, e0: _, athena } = foil;
    let says = |flag: &str| {
        let a = athena.as_ref()?;
        let v = a.args.iter().find(|(k, _)| k == flag);
        Some(v.and_then(|(_, v)| v.as_f64()).is_some_and(|v| v != 0.0))
    };
    XasGroup {
        filename: g.filename.clone().filter(|_| g.athena.is_none()),
        energy_shift: g.energy_shift,
        energy_shift_error: g.energy_shift_error,
        data_type: match says("is_xanes") {
            Some(true) => DataType::Xanes,
            Some(false) => DataType::Mu,
            None => g.data_type,
        },
        normalized: says("is_nor").unwrap_or(false),
        athena: athena.clone(),
        importance: athena.as_ref().and_then(AthenaArgs::importance),
        absorber: athena.as_ref().and_then(AthenaArgs::absorber),
        source_header: athena
            .as_ref()
            .map_or_else(|| g.source_header.clone(), AthenaArgs::titles),
        ..XasGroup::from_mu(label, g.energy.clone(), mu.clone())
    }
}

impl AthenaProject {
    /// The project's spectra as groups, a reference record as its partner's
    /// foil. `base` supplies what a record does not say: the FFT size, the
    /// output grids, any missing setting but an E0, a fixed step or a
    /// background standard, which are found or left unset.
    pub fn to_groups(&self, base: &ReduceParams) -> Imported {
        use std::hash::{BuildHasher, Hasher};
        let mut notes = Vec::new();
        let origin = AthenaArgs {
            // Distinct for every reading, in this process and the next.
            project: std::collections::hash_map::RandomState::new()
                .build_hasher()
                .finish(),
            journal: self.journal.clone(),
            statements: self.statements(),
            ..Default::default()
        };
        let mut read: Vec<(&AthenaRecord, ImportedGroup)> = self
            .records
            .iter()
            .filter_map(|r| Some((r, import(r, &origin, base, &mut notes)?)))
            .collect();
        let mut foils = fold_references(&mut read, &mut notes);
        let folded = read.len();
        let mut i = 0;
        while let Some((_, item)) = read.get(i) {
            let stan = standard_named(item);
            if let Some(f) = foils.iter().position(|(r, _)| Some(r.key.as_str()) == stan) {
                read.push(foils.remove(f));
            }
            i += 1;
        }
        let index: HashMap<&str, usize> = read
            .iter()
            .enumerate()
            .map(|(i, (r, _))| (r.key.as_str(), i))
            .collect();
        let mut groups: Vec<ImportedGroup> = read.into_iter().map(|(_, item)| item).collect();
        for i in 0..groups.len() {
            let Some(stan) = standard_named(&groups[i]).map(str::to_owned) else {
                continue;
            };
            let why = match index.get(stan.as_str()) {
                Some(&s) if s != i => {
                    groups[i].standard = Standard::Group(s);
                    continue;
                }
                Some(_) => "is this record itself, so it is not used",
                None if self.records.iter().any(|r| r.key == stan) => {
                    "is a record that is not read, so it is not used"
                }
                None => "is not a record of the project, so it is not used",
            };
            notes.push(lose_standard(&mut groups, i, &stan, why));
        }
        let foils = groups.split_off(folded);
        Imported {
            groups,
            foils,
            notes,
        }
    }

    /// Its [`extra`](Self::extra) statements with the records each one names, by
    /// a string or an item of one that lists several (`'rmbb,fdqt'`).
    fn statements(&self) -> Vec<AthenaStatement> {
        let statement = |text: &String| {
            let strings: HashSet<&str> = text.split(['\'', '"', ',']).map(str::trim).collect();
            let keys = self.records.iter().map(|r| &r.key);
            AthenaStatement {
                text: text.clone(),
                names: keys
                    .filter(|k| !k.is_empty() && strings.contains(k.as_str()))
                    .cloned()
                    .collect(),
            }
        };
        self.extra.iter().map(statement).collect()
    }

    /// `groups` as a new project, a group's foil as the reference record
    /// tied to it. A group's own [`reduced_with`](XasGroup::reduced_with)
    /// gives its settings, else the record it was read from, else
    /// `fallback` less its E0, fixed step and background standard, which
    /// are another group's; `program` names the writer in the header. The
    /// journal is those of the projects the groups were read from, in turn,
    /// and so are the other statements, but for one whose groups are not all
    /// saved under their keys.
    pub fn from_groups<'a>(
        groups: impl IntoIterator<Item = &'a XasGroup>,
        fallback: &ReduceParams,
        program: &str,
    ) -> Exported {
        let groups: Vec<&XasGroup> = groups.into_iter().collect();
        let mut notes = Vec::new();
        let mut used = HashSet::new();
        let mut renamed = HashMap::new();
        let mut keys: Vec<String> = groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let old = g.athena.as_ref().map(|a| a.key.as_str());
                let key = match old {
                    Some(k) if !k.is_empty() && !used.contains(k) => k.to_owned(),
                    _ => fresh_key(&used, &g.label, i),
                };
                if let Some(a) = &g.athena {
                    renamed
                        .entry((a.project, a.key.clone()))
                        .or_insert_with(|| key.clone());
                }
                used.insert(key.clone());
                key
            })
            .collect();
        let foils: Vec<Option<(XasGroup, usize)>> = groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let foil = g.reference.as_ref()?;
                let span = number::measured(&foil.mu);
                if span.is_empty() {
                    notes.push(format!(
                        "'{}': its reference foil has no value at its energies and is not saved",
                        g.label
                    ));
                    return None;
                }
                let label = format!("  Ref {}", g.label);
                let key = match foil.athena.as_ref().map(|a| a.key.as_str()) {
                    Some(k) if !k.is_empty() && !used.contains(k) => k.to_owned(),
                    _ => fresh_key(&used, &label, i),
                };
                used.insert(key.clone());
                let mut group = foil_group(g, foil, label);
                group.energy = group.energy[span.clone()].to_vec();
                group.mu = group.mu[span].to_vec();
                keys.push(key);
                Some((group, keys.len() - 1))
            })
            .collect();
        // In the order of `keys`.
        let saved: Vec<&XasGroup> = (groups.iter().copied())
            .chain(foils.iter().flatten().map(|(foil, _)| foil))
            .collect();
        let mut places = HashMap::new();
        for (i, a) in saved.iter().enumerate() {
            if let Some(a) = &a.athena {
                places.entry((a.project, a.key.as_str())).or_insert(i);
            }
        }
        let named = |a: &AthenaArgs| places.get(&(a.project, a.standard_key()?)).copied();
        let standards: Vec<Standard> = (0..saved.len())
            .map(|i| Standard::to_save(&saved, groups.len()..saved.len(), i, named, fallback))
            .collect();
        let tie = |r: &mut AthenaRecord, to: &str| {
            for link in LINKS {
                r.set_arg(link, to);
            }
        };
        let mut records = Vec::with_capacity(groups.len());
        let mut export = |at: usize, set_e0: Option<f64>| {
            let (g, standard) = (saved[at], standards[at]);
            let computed =
                |i: usize| !saved[i].energy.is_empty() && saved[i].data_type != DataType::Xanes;
            let why = |i: usize| match standards[i] {
                Standard::Lost => Some(
                    "will have another χ(k) in Athena: it depends on a standard Athena \
                     will not use"
                        .to_owned(),
                ),
                _ => gaps(saved[i]).map(|gaps| {
                    format!(
                        "may have another χ(k) in Athena: '{}' has {gaps}",
                        saved[i].label
                    )
                }),
            };
            if standard == Standard::Lost {
                notes.push(format!(
                    "'{}': its χ(k) background standard is not a group saved with it, \
                     so Athena will not use it",
                    g.label
                ));
            } else if let Some((s, why)) = standard.changed(&standards, computed, why)
                && !g.energy.is_empty()
            {
                notes.push(format!(
                    "'{}': its χ(k) background standard '{}' {why}",
                    g.label, saved[s].label
                ));
            }
            let named = standard.group().map(|s| keys[s].as_str());
            export(g, &keys[at], &renamed, named, set_e0, fallback, &mut notes)
        };
        for (i, (g, foil)) in groups.iter().zip(&foils).enumerate() {
            let mut r = export(i, settings_e0(g));
            if let Some((_, foil)) = foil {
                let set_e0 = g.reference.as_ref().and_then(|r| r.e0);
                let mut f = export(*foil, set_e0);
                tie(&mut r, &keys[*foil]);
                tie(&mut f, &keys[i]);
                records.push(r);
                records.push(f);
            } else {
                records.push(r);
            }
        }
        let other_nclamp = groups
            .iter()
            .filter(|g| {
                !g.energy.is_empty()
                    && Source::of(g).params(fallback).autobk.nclamp != ATHENA_NCLAMP
            })
            .count();
        if other_nclamp > 0 {
            notes.push(format!(
                "{other_nclamp} group(s) were reduced with a clamp count other than {ATHENA_NCLAMP}, \
                 which Athena always uses"
            ));
        }
        let named = |list: &[(&'static str, bool)]| {
            let names: Vec<&str> = list.iter().filter(|(_, has)| *has).map(|l| l.0).collect();
            names.join(", ")
        };
        let dropped = named(&[
            ("It", groups.iter().any(|g| g.it.is_some())),
            ("If", groups.iter().any(|g| g.iflu.is_some())),
            ("Iref", groups.iter().any(|g| g.iref.is_some())),
        ]);
        if !dropped.is_empty() {
            let held = named(&[
                ("μ(E)", groups.iter().any(|g| !g.energy.is_empty())),
                ("χ(k)", groups.iter().any(|g| g.energy.is_empty())),
                ("I0", records.iter().any(|r| r.i0.is_some())),
                ("signal", records.iter().any(|r| r.signal.is_some())),
                ("spread", records.iter().any(|r| r.stddev.is_some())),
            ]);
            notes.push(format!(
                "{dropped} not saved: the project holds only {held}"
            ));
        }
        let mut journals: Vec<&[String]> = Vec::new();
        for a in groups.iter().filter_map(|g| g.athena.as_ref()) {
            let written = a.journal.iter().any(|line| !line.trim().is_empty());
            if written && !journals.contains(&a.journal.as_slice()) {
                journals.push(&a.journal);
            }
        }
        let mut projects = HashSet::new();
        let mut extra: Vec<String> = Vec::new();
        for a in groups.iter().filter_map(|g| g.athena.as_ref()) {
            if !projects.insert(a.project) {
                continue;
            }
            let of_others = extra.len();
            for AthenaStatement { text, names } in &a.statements {
                let kept = |key: &String| {
                    (places.get(&(a.project, key.as_str()))).is_some_and(|&i| keys[i] == *key)
                };
                if extra[..of_others].contains(text) {
                    continue;
                }
                if names.iter().all(kept) {
                    extra.push(text.clone());
                } else {
                    let what = text.split(['=', ' ']).next().unwrap_or_default();
                    notes.push(format!(
                        "Athena's {what} is not saved: a group it names is not in the file, \
                         or not under its key"
                    ));
                }
            }
        }
        Exported {
            project: AthenaProject {
                header: vec![
                    "# Athena project file -- Demeter version 0.9.21".to_owned(),
                    format!("# Written by {program}"),
                ],
                records,
                journal: journals.concat(),
                extra,
            },
            notes,
        }
    }
}

/// How many points of the curve `g` is saved as have no number on either axis.
/// Athena computes with those too, where a reduction here leaves them out or
/// refuses them.
fn gaps(g: &XasGroup) -> Option<String> {
    let axes = if g.energy.is_empty() {
        [
            ("k", g.k.as_deref().unwrap_or_default()),
            ("value", g.chi.as_deref().unwrap_or_default()),
        ]
    } else {
        [("energy", &g.energy[..]), ("value", &g.mu[..])]
    };
    let missing: Vec<String> = (axes.iter())
        .map(|(what, axis)| (what, axis.iter().filter(|v| !v.is_finite()).count()))
        .filter(|(_, n)| *n > 0)
        .map(|(what, n)| format!("no {what} at {n}"))
        .collect();
    let of = axes[1].1.len();
    (!missing.is_empty()).then(|| format!("{} of its {of} points", missing.join(" and ")))
}

/// The edge step `g`'s pre- and post-edge curves leave at its E0, where a
/// fixed one is its `edge_step`.
fn fitted_step(g: &XasGroup) -> Option<f64> {
    let (Some(e0), Some(pre), Some(post)) = (g.e0, &g.pre_edge, &g.post_edge) else {
        return g.edge_step;
    };
    (g.energy.iter().zip(pre.iter().zip(post)))
        .map(|(e, (pre, post))| ((e - e0).abs(), (post - pre).abs()))
        .filter(|(_, step)| step.is_finite())
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, step)| step)
}

/// `record` with its points in the order a column file's are read in; an
/// array of another length is as it was, and all are where `y` is one.
fn sorted(record: &AthenaRecord) -> AthenaRecord {
    let mut record = record.clone();
    if record.y.len() != record.x.len() {
        return record;
    }
    let AthenaRecord {
        x,
        y,
        i0,
        signal,
        stddev,
        ..
    } = &mut record;
    let mut arrays = vec![x, y];
    arrays.extend([i0, signal, stddev].into_iter().flatten());
    let columns = arrays.iter_mut().map(|a| std::mem::take(*a)).collect();
    let file = ColumnFile {
        columns,
        ..Default::default()
    };
    for (array, column) in arrays
        .into_iter()
        .zip(file.sorted_by(0).into_owned().columns)
    {
        *array = column;
    }
    record
}

/// A record's setting of ours for [`XasGroup::e0_before_shift`]. Demeter skips
/// one it does not know, and leaves it out when it saves the project.
const E0_BEFORE_SHIFT: &str = "xafsview_e0_before_shift";

/// `record` as a group, its [`AthenaArgs`] those of `origin` for the project.
fn import(
    record: &AthenaRecord,
    origin: &AthenaArgs,
    base: &ReduceParams,
    notes: &mut Vec<String>,
) -> Option<ImportedGroup> {
    let label = record
        .arg_str("label")
        .filter(|l| !l.trim().is_empty())
        .unwrap_or(&record.key)
        .to_owned();
    if let Some((_, kind)) = UNREAD_KINDS.iter().find(|(flag, _)| record.arg_flag(flag)) {
        notes.push(format!("'{label}': {kind} records are not read"));
        return None;
    }
    let record = &sorted(record);
    let AthenaRecord {
        key,
        args,
        x,
        y,
        i0,
        signal,
        stddev,
        other,
    } = record;
    if x.is_empty() {
        notes.push(format!("'{label}': it holds no data, so it is not read"));
        return None;
    }
    // Demeter's datatype: XANES over the rest, then μ(E), χ(k), μ(E) data.
    let flag = |k: &str| record.arg_flag(k);
    let stages = if flag("is_xanes") {
        Stages::Normalize
    } else if flag("is_xmu") {
        Stages::Background
    } else if flag("is_chi") {
        Stages::Transform
    } else if flag("is_xmudat") {
        Stages::Background
    } else {
        Stages::Raw
    };
    let mut note = |what: String| notes.push(format!("'{label}': {what}"));
    let n = x.len();
    let grid = if stages == Stages::Transform {
        "wavenumbers"
    } else {
        "energies"
    };
    // A group's arrays run point for point with its spectrum.
    let mut aligned = |name: &str, a: &Option<Vec<f64>>| match a {
        Some(v) if v.len() != n => {
            note(format!(
                "its {name} has {} points for {n} {grid}, so it is not read",
                v.len()
            ));
            None
        }
        a => a.clone(),
    };
    let mut group = if stages == Stages::Transform {
        XasGroup::from_chi(label.clone(), x.clone(), y.clone())
    } else {
        let (i0, signal) = (aligned("i0", i0), aligned("signal", signal));
        let shift = record.arg_f64("bkg_eshift").unwrap_or(0.0);
        let mut g = XasGroup::from_mu(
            label.clone(),
            x.iter().map(|e| e + shift).collect(),
            y.clone(),
        );
        g.energy_shift = shift;
        g.energy_shift_error = record.arg_f64("bkg_delta_eshift").filter(|&d| d != 0.0);
        g.i0 = i0;
        g.signal = signal;
        if flag("is_xanes") {
            g.data_type = DataType::Xanes;
        }
        g.normalized = flag("is_nor");
        g
    };
    group.stddev = aligned("stddev", stddev);
    let athena = AthenaArgs {
        key: key.clone(),
        args: args.clone(),
        other: other.clone(),
        ..origin.clone()
    };
    group.importance = athena.importance();
    group.absorber = athena.absorber();
    group.e0_before_shift = record
        .arg_str(E0_BEFORE_SHIFT)
        .and_then(|told| serde_json::from_str(told).ok())
        .unwrap_or_default();
    group.source_header = athena.titles();
    group.merged = match record.arg_str("is_merge").map(str::trim) {
        Some("e") => Some(MergeSpace::Mu),
        Some("n") => Some(MergeSpace::Norm),
        Some("k") => Some(MergeSpace::Chi),
        _ => None,
    };
    group.athena = Some(athena);
    if record.arg_flag("bkg_funnorm") {
        note("its functional normalization is not done; the usual one is".to_owned());
    }
    let params = record_params(record, base, &mut note);
    Some(ImportedGroup {
        group,
        params,
        stages,
        standard: Standard::Unset,
    })
}

/// What `record` says to reduce with, read as Athena reads it; `base` for
/// what it does not say, but for what is only another group's.
fn record_params(
    record: &AthenaRecord,
    base: &ReduceParams,
    mut note: impl FnMut(String),
) -> ReduceParams {
    let f = |key: &str| record.arg_f64(key);
    let base = &for_any_group(base);

    let mut pre = base.pre.clone();
    pre.e0 = record.e0().or(pre.e0);
    pre.pre1 = f("bkg_pre1").or(pre.pre1);
    pre.pre2 = f("bkg_pre2").or(pre.pre2);
    pre.norm1 = f("bkg_nor1").or(pre.norm1);
    pre.norm2 = f("bkg_nor2").or(pre.norm2);
    // Demeter's bkg_nnorm counts the post-edge polynomial's terms (1-3); its
    // templates pass bkg_nnorm - 1 as the order.
    let n = f("bkg_nnorm").unwrap_or(ATHENA_NNORM);
    let terms = n.round().clamp(1.0, 3.0);
    if terms != n {
        note(format!(
            "bkg_nnorm '{n}' is not one of 1, 2, 3; {terms} used"
        ));
    }
    pre.nnorm = Some(terms as usize - 1);
    // Demeter takes a fixed step of 0 as none, and the fitted one is used.
    pre.step = f("bkg_step").filter(|v| record.arg_flag("bkg_fixstep") && *v != 0.0);

    let mut autobk = base.autobk.clone();
    autobk.rbkg = f("bkg_rbkg").unwrap_or(autobk.rbkg);
    autobk.kmin = f("bkg_spl1").unwrap_or(autobk.kmin);
    autobk.kmax = f("bkg_spl2").or(autobk.kmax);
    if let Some(w) = f("bkg_kw") {
        let whole = w.round();
        if whole != w {
            note(format!("bkg_kw {w} is not a whole number; {whole} used"));
        }
        autobk.kweight = whole as i32;
    }
    autobk.dk = f("bkg_dk").unwrap_or(autobk.dk);
    autobk.win = window(record, &["bkg_kwindow", "bkg_win"], autobk.win, &mut note);
    autobk.dk = kaiser_taper(autobk.win, autobk.dk);
    autobk.nclamp = ATHENA_NCLAMP;
    autobk.clamp_lo = clamp(record, "bkg_clamp1", 0.0, &mut note);
    autobk.clamp_hi = clamp(record, "bkg_clamp2", 24.0, &mut note);

    let mut ft = base.ft.clone();
    ft.kmin = f("fft_kmin").unwrap_or(ft.kmin);
    ft.kmax = f("fft_kmax").unwrap_or(ft.kmax);
    // Athena transforms at the plot's k-weight; Demeter drops fft_kw.
    ft.dk = f("fft_dk").unwrap_or(ft.dk);
    ft.window = window(record, &["fft_kwindow", "fft_win"], ft.window, &mut note);
    ft.dk = kaiser_taper(ft.window, ft.dk);

    let mut xftr = base.xftr.clone();
    xftr.rmin = f("bft_rmin").unwrap_or(xftr.rmin);
    xftr.rmax = f("bft_rmax").unwrap_or(xftr.rmax);
    xftr.dr = f("bft_dr").unwrap_or(xftr.dr);
    xftr.window = window(record, &["bft_rwindow", "bft_win"], xftr.window, &mut note);
    xftr.dr = kaiser_taper(xftr.window, xftr.dr);
    // larch's rule, which XAFSView follows too.
    xftr.qmax_out = (ft.kmax + 2.0).max(0.0);

    ReduceParams {
        pre,
        autobk,
        ft,
        xftr,
    }
}

/// The window the first of `keys` present names, else `fallback`.
fn window(
    record: &AthenaRecord,
    keys: &[&str],
    fallback: Window,
    note: &mut impl FnMut(String),
) -> Window {
    let Some(name) = keys.iter().find_map(|k| record.arg_str(k)) else {
        return fallback;
    };
    Window::from_name(name).unwrap_or_else(|| {
        note(format!("window '{name}' is not known, {fallback:?} used"));
        fallback
    })
}

/// The taper Athena computes with: Demeter widens a Kaiser window's below
/// 0.1 before each larch AUTOBK and transform, which would otherwise be zero.
fn kaiser_taper(w: Window, taper: f64) -> f64 {
    if w == Window::Kaiser && taper < 0.1 {
        0.1
    } else {
        taper
    }
}

/// A clamp written as a number or as one of Demeter's words, else Demeter's
/// `default`; Demeter reads any other word as 0. A fractional number is kept
/// as written (larch and XAFSView write them), where Athena would truncate it.
fn clamp(record: &AthenaRecord, key: &str, default: f64, note: &mut impl FnMut(String)) -> f64 {
    let Some(v) = record.arg(key) else {
        return default;
    };
    record
        .arg_f64(key)
        .or_else(|| {
            let word = v.as_str()?.trim().to_ascii_lowercase();
            CLAMP_WORDS
                .iter()
                .find(|(w, _)| *w == word)
                .map(|(_, c)| *c)
        })
        .unwrap_or_else(|| {
            let word = v.as_str().unwrap_or_default();
            note(format!("{key} '{word}' is not a clamp strength, 0 used"));
            0.0
        })
}

/// Athena's name for a window; the two it lacks get the nearest.
fn athena_window(w: Window, note: &mut impl FnMut(String)) -> &'static str {
    match w {
        Window::Hanning => "hanning",
        Window::Kaiser => "kaiser-bessel",
        Window::Parzen => "parzen",
        Window::Welch => "welch",
        Window::Sine => "sine",
        Window::Gaussian => "gaussian",
        Window::Fha => {
            note("the flat-top Hanning window is saved as Athena's hanning".to_owned());
            "hanning"
        }
        Window::Bes => {
            note("the ifeffit Kaiser-Bessel window is saved as Athena's kaiser-bessel".to_owned());
            "kaiser-bessel"
        }
    }
}

/// Where a group's saved settings and kind come from.
enum Source<'a> {
    /// What it was reduced with here.
    Reduced(&'a ReduceParams),
    /// The record it was read from, as it was not reduced here.
    Record(&'a AthenaArgs),
    /// Neither: the caller's settings.
    Fallback,
}

impl<'a> Source<'a> {
    fn of(g: &'a XasGroup) -> Self {
        match (&g.reduced_with, &g.athena) {
            (Some(p), _) => Source::Reduced(p),
            (None, Some(a)) => Source::Record(a),
            (None, None) => Source::Fallback,
        }
    }

    fn params(&self, fallback: &'a ReduceParams) -> Cow<'a, ReduceParams> {
        match *self {
            Source::Reduced(p) => p.with_one_e0(),
            Source::Record(a) => {
                let record = AthenaRecord {
                    args: a.args.clone(),
                    ..Default::default()
                };
                let mut p = record_params(&record, fallback, |_| {});
                if let Some((k, chi)) = &a.standard {
                    p.autobk.k_std = Some(k.clone());
                    p.autobk.chi_std = Some(chi.clone());
                }
                Cow::Owned(p)
            }
            Source::Fallback => Cow::Owned(for_any_group(fallback)),
        }
    }
}

/// `p` without what belongs to the one group it was set for: its E0, edge
/// step and background standard.
pub(crate) fn for_any_group(p: &ReduceParams) -> ReduceParams {
    let mut p = p.with_one_e0().into_owned();
    let ReduceParams {
        pre,
        autobk,
        ft: _,
        xftr: _,
    } = &mut p;
    let PreEdgeParams {
        e0,
        step,
        nnorm: _,
        nvict: _,
        npre: _,
        pre1: _,
        pre2: _,
        norm1: _,
        norm2: _,
        make_flat: _,
    } = pre;
    let AutobkParams {
        k_std,
        chi_std,
        // `pre` alone has them.
        ek0: _,
        edge_step: _,
        rbkg: _,
        nknots: _,
        kmin: _,
        kmax: _,
        kweight: _,
        dk: _,
        win: _,
        nfft: _,
        kstep: _,
        nclamp: _,
        clamp_lo: _,
        clamp_hi: _,
    } = autobk;
    for v in [e0, step] {
        *v = None;
    }
    for v in [k_std, chi_std] {
        *v = None;
    }
    p
}

/// The settings `g` is computed with: what it was reduced with here, else what
/// the Athena record it was read from says, else `fallback` less what belongs
/// to one group (E0, a fixed step, a background standard).
pub(crate) fn group_settings<'a>(
    g: &'a XasGroup,
    fallback: &'a ReduceParams,
) -> Cow<'a, ReduceParams> {
    Source::of(g).params(fallback)
}

/// The E0 `g`'s settings hold, whatever the fallback: [`group_settings`]
/// gives a group without settings of its own none.
pub(crate) fn settings_e0(g: &XasGroup) -> Option<f64> {
    match Source::of(g) {
        Source::Reduced(p) => p.pre.e0,
        Source::Record(a) => a.e0(),
        Source::Fallback => None,
    }
}

/// `g`, whose E0 is set at `set_e0`, as the record `key`, whose background
/// standard is the record `standard`.
fn export(
    g: &XasGroup,
    key: &str,
    renamed: &HashMap<(u64, String), String>,
    standard: Option<&str>,
    set_e0: Option<f64>,
    fallback: &ReduceParams,
    notes: &mut Vec<String>,
) -> AthenaRecord {
    let XasGroup {
        label,
        energy,
        energy_shift,
        energy_shift_error,
        mu,
        i0,
        signal,
        stddev,
        data_type,
        normalized,
        k: wavenumbers,
        chi,
        e0,
        rbkg,
        reduced_with,
        athena,
        importance: _, // g.importance()
        absorber,
        merged,
        source_header,
        made_from,
        e0_before_shift,
        // Of `g`, or of it normalized, below.
        edge_step: _,
        pre1: _,
        pre2: _,
        norm1: _,
        norm2: _,
        nnorm: _,
        // The record tied to this one.
        reference: _,
        filename,
        // Not in the format.
        columns_read: _,
        it: _,
        iflu: _,
        iref: _,
        // Athena computes them.
        pre_edge: _,
        post_edge: _,
        norm: _,
        flat: _,
        dmude: _,
        bkg: _,
        bkg_gave_up: _,
        delta_bkg: _,
        delta_chi: _,
        r: _,
        chir_mag: _,
        chir_re: _,
        chir_im: _,
        q: _,
        chiq_mag: _,
        chiq_re: _,
        chiq_im: _,
    } = g;
    let mut note = |what: String| notes.push(format!("'{label}': {what}"));
    let source = Source::of(g);
    let p = source.params(fallback);
    let ReduceParams {
        pre,
        autobk,
        ft,
        xftr,
    } = &*p;
    let PreEdgeParams {
        step,
        e0: _, // `set_e0`
        // `or_found`.
        nnorm: _,
        pre1: _,
        pre2: _,
        norm1: _,
        norm2: _,
        // Not in the format.
        nvict: _,
        npre: _,
        make_flat: _,
    } = pre;
    let AutobkParams {
        rbkg: set_rbkg,
        kmin: spl1,
        kmax: spl2,
        kweight: bkg_kw,
        dk: bkg_dk,
        win: bkg_win,
        clamp_lo,
        clamp_hi,
        nclamp: _, // noted for all groups at once
        // `standard`.
        k_std: _,
        chi_std: _,
        // As the normalization's.
        ek0: _,
        edge_step: _,
        // Athena counts its knots and transforms on grids of its own.
        nknots: _,
        nfft: _,
        kstep: _,
    } = autobk;
    let mut r = AthenaRecord {
        args: athena
            .as_ref()
            .map_or_else(default_args, |a| a.args.clone()),
        other: athena.as_ref().map(|a| a.other.clone()).unwrap_or_default(),
        ..Default::default()
    };
    for k in ["datagroup", "tag", "old_group"] {
        r.set_arg(k, key);
    }
    let project = athena.as_ref().map_or(0, |a| a.project);
    for link in LINKS {
        if let Some(target) = r.arg_str(link).filter(|t| !t.is_empty()) {
            let target = renamed
                .get(&(project, target.to_owned()))
                .cloned()
                .unwrap_or_default();
            r.set_arg(link, target);
        }
    }
    if standard.is_some() || r.arg("bkg_stan").is_some() {
        r.set_arg("bkg_stan", standard.unwrap_or("None"));
    }
    r.key = key.to_owned();
    r.set_arg("label", label.as_str());
    let titles = source_header.iter().map(|l| l.as_str().into()).collect();
    r.set_arg("titles", PerlValue::List(titles));
    // The file of a group read from a project is the project; its record
    // says where the data are from.
    if athena.is_none()
        && let Some(path) = filename
    {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.clone());
        for k in ["file", "source"] {
            r.set_arg(k, &*path.to_string_lossy());
        }
    }
    if let Some(made_from) = made_from {
        r.set_arg("source", made_from.as_str());
    }
    set_number(
        &mut r,
        &mut note,
        "importance",
        "importance",
        g.importance(),
    );
    if let Some((z, edge)) = absorber {
        r.set_arg("bkg_z", z.as_str());
        r.set_arg("fft_edge", edge.as_str());
    }
    let merged = match merged {
        Some(MergeSpace::Mu) => "e",
        Some(MergeSpace::Norm) => "n",
        Some(MergeSpace::Chi) => "k",
        None => "0",
    };
    r.set_arg("is_merge", merged);
    r.args.retain(|(k, _)| k != E0_BEFORE_SHIFT);
    if !e0_before_shift.is_empty()
        && let Ok(told) = serde_json::to_string(e0_before_shift)
    {
        r.set_arg(E0_BEFORE_SHIFT, told);
    }

    let chi_only = energy.is_empty();
    if chi_only {
        r.x = wavenumbers.clone().unwrap_or_default();
        r.y = chi.clone().unwrap_or_default();
    } else {
        r.x = energy.iter().map(|e| e - energy_shift).collect();
        r.y = mu.clone();
        r.i0 = i0.clone();
        r.signal = signal.clone();
    }
    r.stddev = stddev.clone();
    if let Some(gaps) = gaps(g) {
        note(format!(
            "{gaps}, saved as they are; Athena computes the group wrong or not at all"
        ));
    }
    if !matches!(source, Source::Record(_)) || *data_type == DataType::Xanes {
        r.set_arg("is_xmu", if chi_only { "0" } else { "1" });
        r.set_arg("is_chi", if chi_only { "1" } else { "0" });
        for k in ["is_xanes", "is_xmudat"] {
            if r.arg(k).is_some() {
                r.set_arg(k, "0");
            }
        }
    }
    r.set_arg("npts", r.x.len().to_string());
    if let Some((lo, hi)) = finite_span(r.x.iter().copied()) {
        r.set_arg("xmin", lo);
        r.set_arg("xmax", hi);
    }

    if !chi_only {
        // Athena wants a number for a setting on "auto", so one gets the value
        // found, here for a group never normalized. Those set are saved as
        // set, not as what the reduction made of them: it finds another E0 for
        // one outside the data, and a range cut to them and put in order is
        // cut to another when read.
        let found;
        let mut no_edge = false;
        let n: &XasGroup = if e0.is_none() {
            let mut c = XasGroup::from_mu("", energy.clone(), mu.clone());
            c.normalized = *normalized;
            let mut at = ReduceParams::clone(&p);
            at.pre.e0 = set_e0;
            if normalize(&mut c, &at.pre).is_ok() {
                c.reduced_with = Some(at);
            } else {
                // Athena normalizes at the E0 and the fixed step it is given,
                // so an older record's must not stand for the group's own.
                (c.e0, c.edge_step) = (set_e0.filter(|v| v.is_finite()), *step);
                if !matches!(source, Source::Record(a) if a.e0() == set_e0) {
                    let of_the_edge = [
                        "bkg_e0",
                        "bkg_step",
                        "bkg_fitted_step",
                        "bkg_pre1",
                        "bkg_pre2",
                        "bkg_nor1",
                        "bkg_nor2",
                    ];
                    r.args.retain(|(k, _)| !of_the_edge.contains(&k.as_str()));
                }
                no_edge = true;
            }
            found = c;
            &found
        } else {
            g
        };
        let pre = pre.or_found(n);
        for (k, what, v) in [
            ("bkg_e0", "E0", set_e0.filter(|v| v.is_finite()).or(n.e0)),
            ("bkg_step", "edge step", n.edge_step),
            ("bkg_fitted_step", "fitted edge step", fitted_step(n)),
            ("bkg_pre1", "pre1", pre.pre1),
            ("bkg_pre2", "pre2", pre.pre2),
            ("bkg_nor1", "norm1", pre.norm1),
            ("bkg_nor2", "norm2", pre.norm2),
            (
                "bkg_nnorm",
                "post-edge order",
                pre.nnorm.map(|order| {
                    if order > 2 {
                        note(format!(
                            "its post-edge order {order} is saved as 2, Athena's highest"
                        ));
                    }
                    (order.min(2) + 1) as f64
                }),
            ),
        ] {
            if let Some(v) = v {
                set_number(&mut r, &mut note, k, what, v);
            }
        }
        if no_edge {
            let e0 = r.e0().map_or("no E0".to_owned(), |v| {
                format!("E0 {} eV", given(v, format!("{v:.2}")))
            });
            let step = r
                .arg_f64("bkg_step")
                .map_or("no edge step".to_owned(), |v| {
                    format!("edge step {}", given(v, format!("{v:.4}")))
                });
            note(format!(
                "its edge was not found; it is saved with {e0} and {step}"
            ));
        }
        let flag = |on: bool| if on { "1" } else { "0" };
        r.set_arg("is_xanes", flag(*data_type == DataType::Xanes));
        r.set_arg("is_nor", flag(*normalized));
        r.set_arg("bkg_fixstep", flag(step.is_some()));
        let e0 = n.e0.unwrap_or(0.0);
        let emax = finite_span(energy.iter().copied()).map_or(f64::NAN, |(_, hi)| hi);
        let spl2 = spl2.unwrap_or_else(|| etok(emax - e0));
        let rbkg = reduced_with.as_ref().map(|r| r.autobk.rbkg).or(*rbkg);
        for (k, what, v) in [
            ("bkg_eshift", "energy shift", *energy_shift),
            (
                "bkg_delta_eshift",
                "energy shift's error",
                energy_shift_error.unwrap_or(0.0),
            ),
            ("bkg_rbkg", "rbkg", rbkg.unwrap_or(*set_rbkg)),
            ("bkg_spl1", "background kmin", *spl1),
            ("bkg_spl2", "background kmax", spl2),
            ("bkg_spl1e", "background kmin in eV", spl1.powi(2) * KTOE),
            ("bkg_spl2e", "background kmax in eV", spl2.powi(2) * KTOE),
            ("bkg_dk", "background dk", *bkg_dk),
        ] {
            set_number(&mut r, &mut note, k, what, v);
        }
        r.set_arg("bkg_kw", bkg_kw.to_string());
        let w = athena_window(*bkg_win, &mut note);
        r.set_arg("bkg_kwindow", w);
        r.set_arg("bkg_win", w);
        note_narrow_taper(w, "background dk", *bkg_dk, &mut note);
        // What Athena computes with; Demeter refuses a record whose count is
        // not a positive integer.
        r.set_arg("bkg_nclamp", ATHENA_NCLAMP.to_string());
        for (k, what, v) in [
            ("bkg_clamp1", "clamp lo", *clamp_lo),
            ("bkg_clamp2", "clamp hi", *clamp_hi),
        ] {
            if v.is_finite() && v.fract() != 0.0 {
                note(format!(
                    "{k} {v} is not a whole number; Athena reads it as {}",
                    v.trunc()
                ));
            }
            set_number(&mut r, &mut note, k, what, v);
        }
    }
    let FtParams {
        kmin,
        kmax,
        kweight,
        dk,
        window,
        // Of a plot or a grid, not a group's.
        rmax_out: _,
        nfft: _,
        kstep: _,
    } = ft;
    for (k, what, v) in [
        ("fft_kmin", "transform's kmin", *kmin),
        ("fft_kmax", "transform's kmax", *kmax),
        ("fft_dk", "transform's dk", *dk),
    ] {
        set_number(&mut r, &mut note, k, what, v);
    }
    r.set_arg("fft_kw", kweight.to_string());
    let w = athena_window(*window, &mut note);
    r.set_arg("fft_kwindow", w);
    r.set_arg("fft_win", w);
    note_narrow_taper(w, "transform's dk", *dk, &mut note);
    let XftrParams {
        rmin,
        rmax,
        dr,
        window,
        // Athena weights by none, and grids of its own.
        rweight: _,
        qmax_out: _,
        nfft: _,
    } = xftr;
    for (k, what, v) in [
        ("bft_rmin", "back-transform's rmin", *rmin),
        ("bft_rmax", "back-transform's rmax", *rmax),
        ("bft_dr", "back-transform's dr", *dr),
    ] {
        set_number(&mut r, &mut note, k, what, v);
    }
    let w = athena_window(*window, &mut note);
    r.set_arg("bft_rwindow", w);
    r.set_arg("bft_win", w);
    note_narrow_taper(w, "back-transform's dr", *dr, &mut note);
    r
}

/// Note a `taper` that Athena computes another window with, saved in its
/// window `w`.
fn note_narrow_taper(w: &str, what: &str, taper: f64, note: &mut impl FnMut(String)) {
    let used = Window::from_name(w).map_or(taper, |w| kaiser_taper(w, taper));
    if used > taper {
        note(format!(
            "its {what} of {taper} is below {used}, which Athena computes a Kaiser window with"
        ));
    }
}

/// Set the record's `key` to `v`; one that is no number is noted, and the
/// record keeps what it had.
fn set_number(r: &mut AthenaRecord, note: &mut impl FnMut(String), key: &str, what: &str, v: f64) {
    if v.is_finite() {
        r.set_arg(key, v);
    } else {
        let held = r.arg_str(key).unwrap_or("not set");
        note(format!(
            "its {what} of {v} is no number to save; {key} stays {held}"
        ));
    }
}

/// A five-letter key not in `used`, as Athena makes them.
fn fresh_key(used: &HashSet<String>, label: &str, index: usize) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in label.bytes().chain(index.to_le_bytes()) {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    loop {
        let key: String = (0..5)
            .map(|i| char::from(b'a' + ((h >> (i * 5)) % 26) as u8))
            .collect();
        if !used.contains(&key) {
            return key;
        }
        h = h.rotate_left(7).wrapping_add(1);
    }
}

/// The settings a new record starts from: those larch writes (its
/// `make_athena_args`), which Athena reads.
fn default_args() -> Vec<(String, PerlValue)> {
    const DEFAULTS: &[(&str, &str)] = &[
        ("annotation", ""),
        ("beamline", ""),
        ("beamline_identified", "0"),
        ("bft_dr", "0.0"),
        ("bft_rmax", "3"),
        ("bft_rmin", "1"),
        ("bft_rwindow", "hanning"),
        ("bft_win", "hanning"),
        ("bkg_algorithm", "autobk"),
        ("bkg_cl", "0"),
        ("bkg_clamp1", "None"),
        ("bkg_clamp2", "Strong"),
        ("bkg_delta_eshift", "0"),
        ("bkg_dk", "1"),
        ("bkg_e0_fraction", "0.5"),
        ("bkg_eshift", "0"),
        ("bkg_fixstep", "0"),
        ("bkg_flatten", "1"),
        ("bkg_former_e0", "0"),
        ("bkg_fnorm", "0"),
        ("bkg_int", "7."),
        ("bkg_kw", "1"),
        ("bkg_kwindow", "hanning"),
        ("bkg_nc0", "0"),
        ("bkg_nc1", "0"),
        ("bkg_nc2", "0"),
        ("bkg_nc3", "0"),
        ("bkg_nclamp", "5"),
        ("bkg_nnorm", "1"),
        ("bkg_nor1", "150"),
        ("bkg_nor2", "800"),
        ("bkg_pre1", "-150"),
        ("bkg_pre2", "-30"),
        ("bkg_rbkg", "1.0"),
        ("bkg_slope", "0"),
        ("bkg_stan", "None"),
        ("bkg_stan_lab", "0: None"),
        ("bkg_tie_e0", "0"),
        ("bkg_win", "hanning"),
        ("bindtag", ""),
        ("chi_column", ""),
        ("chi_string", ""),
        ("collided", "0"),
        ("columns", ""),
        ("daq", ""),
        ("denominator", "1"),
        ("display", "0"),
        ("edge", ""),
        ("energy", ""),
        ("energy_string", ""),
        ("epsk", ""),
        ("epsr", ""),
        ("fft_arbkw", "0.5"),
        ("fft_dk", "4"),
        ("fft_edge", "k"),
        ("fft_kmax", "15."),
        ("fft_kmin", "2.00"),
        ("fft_kw", "2"),
        ("fft_kwindow", "kaiser-bessel"),
        ("fft_pc", "no"),
        ("fft_pcpathgroup", ""),
        ("fft_pctype", "central"),
        ("fft_win", "kaiser-bessel"),
        ("forcekey", "0"),
        ("from_athena", "1"),
        ("from_yaml", "0"),
        ("frozen", "0"),
        ("generated", "0"),
        ("i0", "i0"),
        ("i0_scale", "1"),
        ("i0_string", "1"),
        ("importance", "1"),
        ("inv", "0"),
        ("is_bkg", "0"),
        ("is_chi", "0"),
        ("is_col", "1"),
        ("is_diff", "0"),
        ("is_fit", "0"),
        ("is_kev", "0"),
        ("is_merge", "0"),
        ("is_nor", "0"),
        ("is_pixel", "0"),
        ("is_proj", "1"),
        ("is_qsp", "0"),
        ("is_raw", "0"),
        ("is_rec", "1"),
        ("is_ref", "0"),
        ("is_rsp", "0"),
        ("is_special", "0"),
        ("is_xanes", "0"),
        ("is_xmu", "1"),
        ("is_xmudat", "0"),
        ("lasso_yvalue", ""),
        ("line", "-1"),
        ("ln", "0"),
        ("mark", "0"),
        ("marked", "0"),
        ("maxk", "15"),
        ("merge_weight", "1"),
        ("multiplier", "1"),
        ("nidp", "5"),
        ("nknots", "4"),
        ("not_data", "0"),
        ("numerator", ""),
        ("original_label", ""),
        ("plot_scale", "1"),
        ("plot_yoffset", "0"),
        ("plotkey", ""),
        ("plotspaces", "any"),
        ("prjrecord", "athena.prj, 1"),
        ("project_marked", "1"),
        ("provenance", ""),
        ("quenched", "0"),
        ("quickmerge", "0"),
        ("read_as_raw", "0"),
        ("rebinned", "0"),
        ("recommended_kmax", "1"),
        ("recordtype", "mu(E)"),
        ("reference", ""),
        ("referencegroup", ""),
        ("refsame", "1"),
        ("rmax_out", "10"),
        ("signal_scale", "1"),
        ("signal_string", ""),
        ("trouble", ""),
        ("tying", "0"),
        ("unreadable", "0"),
        ("update_bft", "1"),
        ("update_bkg", "1"),
        ("update_columns", "0"),
        ("update_data", "0"),
        ("update_fft", "1"),
        ("update_norm", "1"),
        ("valence", ""),
        ("xdi_will_be_cloned", "0"),
        ("xdifile", ""),
        ("xmu_string", ""),
    ];
    let mut args: Vec<(String, PerlValue)> = DEFAULTS
        .iter()
        .map(|&(k, v)| (k.to_owned(), PerlValue::from(v)))
        .collect();
    args.push(("detectors".to_owned(), PerlValue::List(Vec::new())));
    args
}
