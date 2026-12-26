//! What the label of a column says the column holds.

use super::reader::EnergyUnit;

/// What a column holds by its label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelRole {
    /// Photon energy.
    Energy,
    /// Incident-beam monitor I0.
    I0,
    /// Transmitted-beam monitor It.
    It,
    /// Fluorescence monitor If.
    Iflu,
    /// Reference-foil transmitted monitor Iref.
    Iref,
    /// A precomputed mu.
    Mu,
    /// What a scan may run over and is not the energy: an angle, a gap, an
    /// energy counted from E0.
    Axis,
    /// Plainly none of these: a time, a point number, a ratio of two monitors.
    Other,
}

/// How surely a label says so, the surest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Surely {
    /// The whole label, or what is in its brackets or before them.
    Whole,
    /// A word of it.
    Word,
    /// The end of a word of it: `ici0`, `sddfluo`.
    End,
    /// Any other column that says the same is likelier: `sample_E`, `mu_ref`,
    /// `i0off`.
    Hint,
    /// The energy by nothing but its unit.
    Unit,
}

/// Whether a label tells that its line names columns and is no title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shows {
    /// It has a word that is in no title.
    Label,
    /// It is a numbered channel, of which a title may name one.
    Channel,
    /// It has a unit in brackets, as the last word of a title may.
    Unit,
    /// It is a word of titles, or a value: `edge_energy 8979`, a date.
    Title,
    Nothing,
}

/// What a label says: at most one role.
#[derive(Clone, Copy, Debug)]
pub(super) struct Said {
    pub role: Option<LabelRole>,
    pub surely: Surely,
    pub shows: Shows,
}

/// What one word says by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sign {
    Name(LabelRole),
    /// I1 and I2, which are It and Iref unless a word beside them says other.
    Numbered(LabelRole),
    /// Transmission, fluorescence or normalized: of a monitor or of a mu.
    Trans,
    Fluo,
    Norm,
    /// Of the reference.
    Ref,
    /// The letter: the energy, or a sample.
    E,
    /// Iref, or iridium.
    Ir,
    /// Counts an energy from another one, or makes it that of an edge.
    Relative,
    Axis,
    Other,
    /// What it is measured with, which says nothing of what it is.
    Part,
    Unit,
    Number,
}

/// A word of a label, or a piece of one written together.
struct Piece<'a> {
    text: &'a str,
    sign: Option<Sign>,
    surely: Surely,
    /// No title has it.
    coined: bool,
    /// Only its case tells it from the rest of its word.
    split: bool,
}

impl<'a> Piece<'a> {
    fn new(text: &'a str, sign: Option<Sign>, surely: Surely) -> Self {
        Piece {
            text,
            sign,
            surely,
            coined: false,
            split: false,
        }
    }
}

/// What the parts and channels are called that a monitor's name may follow.
const PARTS: [&str; 10] = [
    "ic", "ion", "pd", "sdd", "det", "ch", "sum", "mono", "photon", "bragg",
];

/// What `label` says its column holds.
pub(super) fn said(label: &str) -> Said {
    use LabelRole::*;
    let segments = label.split(['(', ')', '[', ']']).map(pieces);
    let segments: Vec<Vec<Piece>> = segments.filter(|pieces| !pieces.is_empty()).collect();
    let mut found: Vec<(Sign, Surely)> = Vec::new();
    for (n, segment) in segments.iter().enumerate() {
        let signs = segment.iter().enumerate();
        found.extend(signs.filter_map(|(at, piece)| {
            let sign = piece.sign?;
            Some((sign, in_place(&segments, n, at, sign)?))
        }));
    }
    let surest = |sign: Sign| {
        let same = found.iter().filter(|(other, _)| *other == sign);
        same.map(|&(_, surely)| surely).min()
    };
    let is = |sign: Sign, role| surest(sign).map(|surely| (role, surely));
    // One of `roles`, and Other if the label has two.
    let one_of = |roles: [Option<(LabelRole, Surely)>; 5]| {
        let mut roles = roles.into_iter().flatten();
        let first = roles.next();
        roles.next().map_or(first, |_| Some((Other, Surely::Word)))
    };

    let i0 = is(Sign::Name(I0), I0);
    let numbered = [It, Iref].map(|role| is(Sign::Numbered(role), role));
    let named = one_of([
        is(Sign::Name(Energy), Energy),
        i0,
        is(Sign::Name(It), It).or(numbered[0].filter(|_| i0.is_some())),
        is(Sign::Name(Iflu), Iflu),
        is(Sign::Name(Iref), Iref).or(numbered[1].filter(|_| i0.is_some())),
    ])
    .or(one_of([
        is(Sign::Trans, It),
        is(Sign::Fluo, Iflu),
        None,
        None,
        None,
    ]))
    .or(one_of([numbered[0], numbered[1], None, None, None]));
    let mu = is(Sign::Name(Mu), Mu);
    let norm = is(Sign::Norm, Mu).filter(|_| !matches!(named, Some((Energy | I0, _))));
    let relative = is(Sign::Relative, Axis).filter(|_| matches!(named, None | Some((Energy, _))));
    let role = mu
        .or(norm)
        .or(relative)
        .or(named)
        .or(is(Sign::Ir, Iref))
        .or(is(Sign::E, Energy))
        .or(is(Sign::Axis, Axis))
        .or(is(Sign::Other, Other))
        .or(in_ev(&segments).then_some((Energy, Surely::Unit)));

    let of_reference = surest(Sign::Ref).is_some();
    let surely = match role {
        Some((I0 | It | Iflu | Mu, _)) | None if of_reference => Surely::Hint,
        Some((_, surely)) => surely,
        None => Surely::Hint,
    };
    Said {
        role: role.map(|(role, _)| role),
        surely,
        shows: shows(label, &segments),
    }
}

/// How surely the piece `at` of the segment `n` says its `sign` among the words
/// beside it, `None` if they make it mean something else.
fn in_place(segments: &[Vec<Piece>], n: usize, at: usize, sign: Sign) -> Option<Surely> {
    let segment = &segments[n];
    let piece = &segment[at];
    let alone = segment.len() == 1;
    let among_parts = only_parts(&segment[at + 1..], false) && only_parts(&segment[..at], true);
    let next_is = |texts: &[&str]| {
        let next = segment.get(at + 1);
        next.is_some_and(|next| {
            texts
                .iter()
                .any(|text| next.text.eq_ignore_ascii_case(text))
        })
    };
    let after_bragg = at > 0 && segment[at - 1].text.eq_ignore_ascii_case("bragg");
    let of_monitor = segments.iter().flatten().any(|piece| {
        use LabelRole::{Iflu, Iref, It, Mu};
        let sign = piece.sign;
        matches!(
            sign,
            Some(Sign::Name(It | Iflu | Iref | Mu) | Sign::Numbered(_))
        ) || matches!(sign, Some(Sign::Trans | Sign::Fluo | Sign::Ref))
    });
    match sign {
        Sign::E if alone && n > 0 && !only_parts(&segments[0], true) => Some(Surely::End),
        Sign::E if alone && n > 0 => Some(Surely::Word),
        Sign::E if alone => Some(Surely::Whole),
        Sign::E if among_parts || after_bragg => Some(Surely::Word),
        Sign::E => (piece.text == "E" && at + 1 == segment.len()).then_some(Surely::Hint),
        Sign::Ir if !among_parts && piece.text != "IR" => None,
        // PbI2 is an iodide, and TransX moves a stage.
        Sign::Numbered(_) if piece.split && !among_parts => None,
        Sign::Trans if next_is(&["x", "y", "z"]) => None,
        Sign::Norm if !among_parts && !of_monitor => None,
        _ if alone && piece.surely == Surely::Whole => Some(Surely::Whole),
        _ => Some(piece.surely.max(Surely::Word)),
    }
}

/// Whether `pieces` say nothing of what is measured, with a number among them
/// or not.
fn only_parts(pieces: &[Piece], number: bool) -> bool {
    pieces.iter().all(|piece| match piece.sign {
        Some(Sign::Part | Sign::Unit) => true,
        Some(Sign::Number) => number,
        _ => piece.text.eq_ignore_ascii_case("bragg"),
    })
}

/// Whether a label is in eV or keV, and not the number of them: `8.3 (keV)`.
fn in_ev(segments: &[Vec<Piece>]) -> bool {
    let mut before = None;
    segments.iter().flatten().any(|piece| {
        let of_number = std::mem::replace(&mut before, piece.sign) == Some(Sign::Number);
        piece.sign == Some(Sign::Unit) && !of_number
    })
}

fn shows(label: &str, segments: &[Vec<Piece>]) -> Shows {
    // As(V) is a valence, NiO(s) a solid and foil(A) a sample.
    const UNITS: [&str; 10] = [
        "ev", "kev", "sec", "ms", "mv", "ma", "ua", "na", "pa", "counts",
    ];
    let mut pieces = segments.iter().flatten();
    let value = label.len() > 2
        && !segments.is_empty()
        && pieces.clone().all(|piece| piece.sign == Some(Sign::Number));
    let is = |piece: &Piece, word| piece.text.eq_ignore_ascii_case(word);
    let whole = |word| segments.iter().any(|s| s.len() == 1 && is(&s[0], word));
    let (name, unit) = label.split_once(['(', '[']).unwrap_or_default();
    let unit = unit.trim_end_matches([')', ']']).trim();
    let numbered = |piece: &Piece| {
        piece.sign == Some(Sign::Part) && piece.text.ends_with(|c: char| c.is_ascii_digit())
    };
    if pieces.clone().any(|piece| piece.coined) {
        Shows::Label
    } else if pieces.next().is_some_and(numbered) {
        Shows::Channel
    } else if value || whole("scan") || segments.iter().flatten().any(|piece| is(piece, "edge")) {
        Shows::Title
    } else if name.starts_with(|c: char| c.is_ascii_alphabetic())
        && UNITS.contains(&unit.to_ascii_lowercase().as_str())
    {
        Shows::Unit
    } else {
        Shows::Nothing
    }
}

/// The pieces of the words of `segment`. A decimal point ends no word: the
/// `i0` of `LiNi0.5Mn1.5O4` is no monitor.
fn pieces(segment: &str) -> Vec<Piece<'_>> {
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let mut all = Vec::new();
    let mut from = 0;
    for (at, c) in segment.char_indices().chain([(segment.len(), ' ')]) {
        let after = segment.get(at + c.len_utf8()..).unwrap_or_default();
        let point =
            c == '.' && digit(segment[..at].chars().next_back()) && digit(after.chars().next());
        if c.is_alphanumeric() || point {
            continue;
        }
        // The mu of mu-XANES is micro, and an I2-doped sample has iodine.
        let hyphened = c == '-' || segment[..from].ends_with('-');
        let word = &segment[from..at];
        from = at + c.len_utf8();
        if !word.is_empty() {
            all.extend(pieces_of(word).into_iter().map(|piece| Piece {
                coined: piece.coined && !hyphened,
                ..piece
            }));
        }
    }
    all
}

fn pieces_of(word: &str) -> Vec<Piece<'_>> {
    let lower = word.to_ascii_lowercase();
    // Palladium, and not a photodiode.
    if !word.starts_with("PD") && ["pdi2", "pdir"].contains(&lower.as_str()) {
        return vec![Piece::new(word, None, Surely::Hint)];
    }
    if let Some((signs, surely)) = signs(word) {
        let piece = |sign| Piece {
            coined: coined(word, sign),
            ..Piece::new(word, Some(sign), surely)
        };
        return signs.into_iter().map(piece).collect();
    }

    let measured = |sign: &Sign| !matches!(sign, Sign::Part | Sign::Unit | Sign::Number);
    let parts = by_case(word);
    let known = |part: &str| signs(part).is_some_and(|(signs, _)| signs.iter().any(measured));
    if parts.len() > 1 && parts.iter().any(|part| known(part)) {
        let mut pieces = Vec::new();
        for text in parts {
            let signs = signs(text).map_or(vec![None], |(signs, _)| {
                signs.into_iter().map(Some).collect()
            });
            pieces.extend(signs.into_iter().map(|sign| Piece {
                coined: text.len() > 2 && sign.is_some_and(|sign| coined(text, sign)),
                split: true,
                ..Piece::new(text, sign, Surely::Word)
            }));
        }
        return pieces;
    }

    for part in PARTS {
        let Some(rest) = lower.strip_prefix(part) else {
            continue;
        };
        let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        let (before, end) = word.split_at(word.len() - rest.len());
        // chi2 is no channel's I2, a pdiff no photodiode's Iff and ice no energy.
        if (part == "ch" && before.len() == part.len()) || ["e", "iff"].contains(&rest) {
            continue;
        }
        let signs = signs(end).map_or(Vec::new(), |(signs, _)| signs);
        if signs.iter().any(measured) {
            let mut pieces = vec![Piece::new(before, Some(Sign::Part), Surely::Word)];
            pieces.extend(signs.into_iter().map(|sign| Piece {
                coined: end.len() > 2
                    && (coined(end, sign) || matches!(sign, Sign::Trans | Sign::Fluo)),
                ..Piece::new(end, Some(sign), Surely::End)
            }));
            return pieces;
        }
    }
    for (at, _) in word.char_indices().skip(1) {
        if let Some(signs) = spelled_end(word, at) {
            let piece = |sign| Piece::new(&word[at..], Some(sign), Surely::End);
            return signs.into_iter().map(piece).collect();
        }
    }

    let axis = ["bragg", "theta", "angle"];
    let sign = if axis.iter().any(|axis| lower.contains(axis)) {
        Some(Sign::Axis)
    } else if lower.starts_with("i0") && !lower.contains('.') {
        Some(Sign::Name(LabelRole::I0))
    } else {
        None
    };
    vec![Piece::new(word, sign, Surely::Hint)]
}

/// What the end of `word` from `at` on says, if it is long enough not to be
/// the end of any word, or an `i0` that is not that of `roi0`, `chi0` or Ni0.
fn spelled_end(word: &str, at: usize) -> Option<Vec<Sign>> {
    let (before, end) = word.split_at(at);
    let lower = before.to_ascii_lowercase();
    let behind = before.chars().count() > 1 || lower.ends_with(|c: char| c.is_ascii_digit());
    if end.eq_ignore_ascii_case("i0") {
        let other = ["ro", "ch", "ph", "ps"]
            .iter()
            .any(|word| lower.ends_with(word));
        let element = end.starts_with('i') && before.ends_with(|c: char| c.is_ascii_uppercase());
        return (behind && !other && !element).then(|| vec![Sign::Name(LabelRole::I0)]);
    }
    let (signs, _) = signs(end).filter(|_| end.len() > 3 || end.eq_ignore_ascii_case("xmu"))?;
    let energy = signs == [Sign::Name(LabelRole::Energy)];
    let monitor = signs.iter().all(|sign| {
        matches!(
            sign,
            Sign::Name(_) | Sign::Trans | Sign::Fluo | Sign::Norm | Sign::Ref
        )
    });
    let one = matches!(signs[..], [Sign::Norm | Sign::Ref]);
    (energy || (behind && monitor && !one)).then_some(signs)
}

/// Whether `word`, which says `sign`, is one that no title has.
fn coined(word: &str, sign: Sign) -> bool {
    match sign {
        Sign::Name(LabelRole::Energy) => false,
        Sign::Name(_) if ["it", "if"].contains(&word) => false,
        Sign::Name(_) | Sign::Numbered(_) => true,
        _ => false,
    }
}

/// `word` cut where its case changes: `SumFluo`, `ICIt`, `BraggEAO`, but not
/// the unit μA.
fn by_case(word: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = word.char_indices().collect();
    let mut parts = Vec::new();
    let mut from = 0;
    for i in 1..chars.len() {
        let (at, c) = chars[i];
        let before = chars[i - 1].1;
        let lower_next = chars
            .get(i + 1)
            .is_some_and(|(_, next)| next.is_lowercase());
        if c.is_uppercase() && before.is_ascii() && (!before.is_uppercase() || lower_next) {
            parts.push(&word[from..at]);
            from = at;
        }
    }
    parts.push(&word[from..]);
    parts
}

/// What `word` says, two things if it is two words, one of them mu, as
/// `transmu` or `normref`, and how surely.
fn signs(word: &str) -> Option<(Vec<Sign>, Surely)> {
    let two = |(at, _): (usize, char)| {
        let (first, second) = word.split_at(at);
        let signs = [sign_of(first)?, numbered(second)?.0];
        let is_mu = signs.map(|sign| matches!(sign, Sign::Name(LabelRole::Mu) | Sign::Norm));
        let is_monitor = [(first, signs[0]), (second, signs[1])].map(|(word, sign)| {
            use LabelRole::{Iflu, Iref, It};
            matches!(sign, Sign::Trans | Sign::Fluo | Sign::Ref)
                || (word.len() > 2 && matches!(sign, Sign::Name(It | Iflu | Iref)))
        });
        let joined = (0..2).all(|i| is_mu[i] || is_monitor[i]) && is_mu.contains(&true);
        joined.then(|| (signs.to_vec(), Surely::Word))
    };
    if !word.eq_ignore_ascii_case("mutrans")
        && let Some(found) = word.char_indices().skip(1).find_map(two)
    {
        return Some(found);
    }
    numbered(word).map(|(sign, surely)| (vec![sign], surely))
}

/// What `word` says, or the word before its number: `trans2`, `Ifch1`.
fn numbered(word: &str) -> Option<(Sign, Surely)> {
    if let Some(sign) = sign_of(word) {
        return Some((sign, Surely::Whole));
    }
    let stem = word.trim_end_matches(|c: char| c.is_ascii_digit());
    if stem.len() == word.len() {
        return None;
    }
    let lower = stem.to_ascii_lowercase();
    // IO1 and NO2 are other words.
    if ["io", "no"].contains(&lower.as_str()) {
        return None;
    }
    let of_channel = lower.strip_suffix("ch").map(|name| &stem[..name.len()]);
    let sign = sign_of(stem).or_else(|| sign_of(of_channel?))?;
    let counts = !matches!(sign, Sign::E | Sign::Ir | Sign::Relative | Sign::Unit);
    counts.then_some((sign, Surely::Word))
}

/// What `word` says by itself.
fn sign_of(word: &str) -> Option<Sign> {
    use LabelRole::*;
    let lower = word.to_ascii_lowercase();
    let begins = |starts: &[&str]| {
        lower.bytes().all(|b| b.is_ascii_alphabetic())
            && starts.iter().any(|start| lower.starts_with(start))
    };
    Some(match lower.as_str() {
        "e" => Sign::E,
        "eao" => Sign::Name(Energy),
        "i0" | "io" => Sign::Name(I0),
        "i1" => Sign::Numbered(It),
        "i2" => Sign::Numbered(Iref),
        "it" | "itr" => Sign::Name(It),
        "if" | "iff" => Sign::Name(Iflu),
        "ir" => Sign::Ir,
        // The Greek letter, and the sign of micro.
        "mu" | "xmu" | "mutrans" | "\u{3bc}" | "\u{b5}" => Sign::Name(Mu),
        "norm" => Sign::Norm,
        "ref" => Sign::Ref,
        "e0" | "de" | "delta" | "rel" | "relative" | "shift" | "offset" | "loss" | "edge"
        | "step" => Sign::Relative,
        "bragg" | "theta" | "angle" | "deg" | "gap" => Sign::Axis,
        "sec" | "secs" | "second" | "seconds" | "idx" | "ind" | "num" | "number" | "temp" => {
            Sign::Other
        }
        // Nitric oxide.
        "no" if word != "NO" => Sign::Other,
        "ev" => Sign::Unit,
        lower if PARTS.contains(&lower) => Sign::Part,
        lower if lower.bytes().all(|b| b.is_ascii_digit() || b == b'.') => Sign::Number,
        lower if lower.ends_with("kev") && !lower.starts_with(|c: char| c.is_ascii_digit()) => {
            Sign::Unit
        }
        _ if begins(&["energ"]) => Sign::Name(Energy),
        _ if begins(&["itrans"]) => Sign::Name(It),
        _ if begins(&["iflu", "iffast"]) => Sign::Name(Iflu),
        _ if begins(&["iref"]) => Sign::Name(Iref),
        _ if begins(&["refer"]) => Sign::Ref,
        // A stage is translated, and a fluoride is a sample.
        _ if begins(&[
            "translat",
            "transfer",
            "transform",
            "transit",
            "transport",
            "transvers",
            "fluorid",
            "fluorin",
            "fluorit",
        ]) || ["transx", "transy", "transz"].contains(&lower.as_str()) =>
        {
            return None;
        }
        _ if begins(&["trans"]) => Sign::Trans,
        _ if begins(&["fluo"]) => Sign::Fluo,
        _ if begins(&["degree"]) => Sign::Axis,
        _ if begins(&["epoch", "clock", "point", "index", "temperature", "time"])
            || lower.ends_with("time") =>
        {
            Sign::Other
        }
        _ => return None,
    })
}

/// The unit of energy that `text` has among its words.
pub(super) fn energy_unit(text: &str) -> Option<EnergyUnit> {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find_map(|word| match word {
            "ev" => Some(EnergyUnit::Ev),
            word if word.ends_with("kev") => Some(EnergyUnit::Kev),
            _ => None,
        })
}
