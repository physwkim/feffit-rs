//! The header of an XDI file (XAS Data Interchange,
//! <https://github.com/XraySpectroscopy/XAS-Data-Interchange>).

use crate::xasdata::Absorber;
use crate::xasdata::reader::strip_comment;

/// The name and the value of a header line `# Family.keyword: value || PV`,
/// where it is one and has a value.
pub(super) fn field(line: &str) -> Option<(&str, &str)> {
    let (name, value) = strip_comment(line).split_once(':')?;
    let name = name.trim_end();
    let (family, keyword) = name.split_once('.')?;
    if family.is_empty() || keyword.is_empty() || name.contains(char::is_whitespace) {
        return None;
    }
    let value = value.split("||").next().unwrap_or("").trim();
    (!value.is_empty()).then_some((name, value))
}

/// The fields of an XDI header.
#[derive(Debug, Clone)]
pub struct XdiFields<'a>(Vec<(&'a str, &'a str)>);

/// The crystal of a monochromator.
#[derive(Debug, Clone, PartialEq)]
pub struct Crystal<'a> {
    pub material: &'a str,
    pub reflection: [i64; 3],
    /// Å.
    pub d_spacing: f64,
}

impl<'a> XdiFields<'a> {
    /// `None` of a header that does not begin with XDI's version line. The
    /// comments and the column labels at its end are no fields, whatever they
    /// look like.
    pub fn of(header: &'a [String]) -> Option<Self> {
        let mut lines = header.iter().map(|line| strip_comment(line));
        let version = lines.next()?.get(..4)?;
        let ends = |line: &str| line.starts_with("///") || line.starts_with("---");
        version
            .eq_ignore_ascii_case("XDI/")
            .then(|| Self(lines.take_while(|l| !ends(l)).filter_map(field).collect()))
    }

    /// The value of the field `name`, in any case. Of a field that is there
    /// more than once it is the last one.
    pub fn get(&self, name: &str) -> Option<&'a str> {
        let mut fields = self.0.iter().rev();
        let found = fields.find(|(n, _)| n.eq_ignore_ascii_case(name));
        found.map(|&(_, value)| value)
    }

    /// What the spectrum is of. Files from before version 1.0 have the two
    /// under `Scan`.
    pub fn absorber(&self) -> Option<Absorber> {
        let either = |name, before| self.get(name).or_else(|| self.get(before));
        Absorber::named(
            either("Element.symbol", "Scan.element")?,
            either("Element.edge", "Scan.edge")?,
        )
    }

    /// What the reference spectrum in the file is of.
    pub fn reference(&self) -> Option<Absorber> {
        Absorber::named(
            self.get("Element.reference")?,
            self.get("Element.ref_edge")?,
        )
    }

    pub fn sample(&self) -> Option<&'a str> {
        self.get("Sample.name")
    }

    /// The facility, where it is a storage ring: only that has the energy of a
    /// stored beam, which some beamlines write without its GeV.
    pub fn storage_ring(&self) -> Option<&'a str> {
        let mut energy = self.get("Facility.energy")?.split_whitespace();
        let number: f64 = energy.next()?.parse().ok()?;
        let of_a_beam = energy.next().is_none_or(|unit| {
            let mut units = ["GeV", "MeV"].into_iter();
            units.any(|u| u.eq_ignore_ascii_case(unit))
        });
        (number > 0.0 && of_a_beam).then(|| self.get("Facility.name"))?
    }

    /// The crystal, where all of it is told, as in `Mono.name: Si 111` and
    /// `Mono.d_spacing: 3.1355`.
    pub fn crystal(&self) -> Option<Crystal<'a>> {
        let (material, reflection) = reflection(self.get("Mono.name")?)?;
        let mut spacing = self.get("Mono.d_spacing")?.split_whitespace();
        let d_spacing: f64 = spacing.next()?.parse().ok()?;
        let in_angstrom = spacing.next().is_none_or(|unit| {
            let unit = unit.to_lowercase();
            ["å", "a", "angstrom", "angstroms"].contains(&&*unit)
        });
        (d_spacing.is_finite() && d_spacing > 0.0 && in_angstrom).then_some(Crystal {
            material,
            reflection,
            d_spacing,
        })
    }

    /// When the scan began, as ISO 8601 writes it.
    pub fn start_time(&self) -> Option<String> {
        date_and_time(self.get("Scan.start_time")?)
    }

    /// When the scan ended, as ISO 8601 writes it.
    pub fn end_time(&self) -> Option<String> {
        date_and_time(self.get("Scan.end_time")?)
    }
}

/// The material and the planes of `Si 111`, `Si(111)` or `Si (1 1 1)`. Without
/// blanks between them each is a single digit.
fn reflection(name: &str) -> Option<(&str, [i64; 3])> {
    let (material, planes) = name.split_at(name.find(|c: char| !c.is_alphabetic())?);
    let is_between = |c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | ',');
    if material.is_empty() || planes.contains(|c: char| !(c.is_ascii_digit() || is_between(c))) {
        return None;
    }
    let words: Vec<&str> = planes.split(is_between).filter(|w| !w.is_empty()).collect();
    let planes: Vec<i64> = match words[..] {
        [word] if word.len() == 3 => word.bytes().map(|digit| (digit - b'0').into()).collect(),
        [_, _, _] => words.iter().filter_map(|word| word.parse().ok()).collect(),
        _ => return None,
    };
    Some((material, planes.try_into().ok()?))
}

/// `text` as ISO 8601 writes a date and a time, where it is that or has only
/// blanks where that has a `T` or nothing. A zone that is not told stays so.
fn date_and_time(text: &str) -> Option<String> {
    let number = |digits: &str, most: u32| {
        let is_number = digits.len() == 2 && digits.bytes().all(|b| b.is_ascii_digit());
        let number: u32 = is_number.then(|| digits.parse().ok())??;
        (number <= most).then_some(number)
    };
    let (date, rest) = text.split_once(['T', 't', ' '])?;
    let (year, day) = (date.get(..4)?, date.get(4..)?);
    let year = number(year.get(..2)?, 99)? * 100 + number(year.get(2..)?, 99)?;
    let [month, day] = day.strip_prefix('-')?.split('-').collect::<Vec<_>>()[..] else {
        return None;
    };
    let is_leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match number(month, 12)? {
        0 => return None,
        2 => 28 + u32::from(is_leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if number(day, days)? == 0 {
        return None;
    }

    let rest = rest.trim();
    let (clock, zone) = rest.split_at(rest.find(['Z', 'z', '+', '-']).unwrap_or(rest.len()));
    let zone_is_right = match zone.strip_prefix(['+', '-']) {
        Some(offset) => {
            let (hours, minutes) = offset.split_at_checked(2)?;
            let minutes = minutes.strip_prefix(':').unwrap_or(minutes);
            number(hours, 23).is_some() && (minutes.is_empty() || number(minutes, 59).is_some())
        }
        None => matches!(zone, "" | "Z" | "z"),
    };
    let clock = clock.trim_end();
    let (whole, part) = clock.split_once('.').unwrap_or((clock, "0"));
    let clock_is_right = match whole.split(':').collect::<Vec<_>>()[..] {
        [hour, minute] if whole == clock => {
            number(hour, 23).is_some() && number(minute, 59).is_some()
        }
        [hour, minute, second] => {
            number(hour, 23).is_some()
                && number(minute, 59).is_some()
                && number(second, 60).is_some()
                && !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_digit())
        }
        _ => false,
    };
    let zone = zone.to_uppercase();
    (zone_is_right && clock_is_right).then(|| format!("{date}T{clock}{zone}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xasdata::ColumnFile;

    fn header(fields: &[&str]) -> Vec<String> {
        let lines = fields.iter().map(|field| format!("# {field}"));
        ["# XDI/1.0 GSE/1.0".to_owned()]
            .into_iter()
            .chain(lines)
            .collect()
    }

    #[test]
    fn a_file_from_before_version_1_tells_what_it_is_of() {
        let text = include_str!("../../tests/data/cu_metal_rt.xdi");
        let file = ColumnFile::from_text(text).unwrap();
        let fields = XdiFields::of(&file.header).unwrap();
        assert_eq!(fields.absorber(), Absorber::named("Cu", "K"));
        assert_eq!(fields.reference(), None);
        assert_eq!(fields.sample(), Some("Cu"));
        assert_eq!(fields.start_time().as_deref(), Some("2001-06-26T22:27:31"));
        assert_eq!(fields.end_time(), None);
        let crystal = Crystal {
            material: "Si",
            reflection: [1, 1, 1],
            d_spacing: 3.13553,
        };
        assert_eq!(fields.crystal(), Some(crystal));
        assert_eq!(fields.storage_ring(), None, "it names no facility");
    }

    #[test]
    fn fields_are_told_in_any_case_and_the_last_one_counts() {
        let lines = header(&[
            "element.SYMBOL: fe",
            "Element.edge: K",
            "Scan.element: Cu",
            "Element.edge: L3",
            "Element.reference: Pt",
            "Element.ref_edge: l3",
            "Facility.Name:  APS",
            "Facility.energy: 7.00 GeV  ||  S:SRenergy.VAL",
            "Sample.name:",
        ]);
        let fields = XdiFields::of(&lines).unwrap();
        assert_eq!(fields.absorber(), Absorber::named("Fe", "L3"));
        assert_eq!(fields.reference(), Absorber::named("Pt", "L3"));
        assert_eq!(fields.storage_ring(), Some("APS"));
        assert_eq!(fields.sample(), None, "it has no value");
    }

    #[test]
    fn comments_and_the_headers_of_other_files_have_no_fields() {
        let comments = header(&["Sample.name: foil", "///", "Sample.name: not this", "----"]);
        assert_eq!(XdiFields::of(&comments).unwrap().sample(), Some("foil"));
        let labels = header(&["Sample.name: foil", "----", "Sample.name: not this"]);
        assert_eq!(XdiFields::of(&labels).unwrap().sample(), Some("foil"));
        for other in [
            vec![],
            vec!["# Sample.name: foil".to_owned()],
            vec!["# é".to_owned()],
        ] {
            assert!(XdiFields::of(&other).is_none(), "{other:?}");
        }
        let prose = header(&["see www.xdi.org: foil", "Sample: foil", "http://a.b: c"]);
        assert!(XdiFields::of(&prose).unwrap().0.is_empty());
    }

    #[test]
    fn an_element_or_edge_that_is_none_is_not_told() {
        for of in [
            &["Element.symbol: Foo", "Element.edge: K"][..],
            &["Element.symbol: Cu", "Element.edge: Bar"],
            &["Element.symbol: Pt", "Element.edge: L"],
            &["Element.symbol: Cu"],
            &["Element.edge: K"],
        ] {
            assert_eq!(
                XdiFields::of(&header(of)).unwrap().absorber(),
                None,
                "{of:?}"
            );
        }
    }

    #[test]
    fn a_facility_is_a_ring_by_the_energy_of_its_beam() {
        for (energy, ring) in [
            ("7.00 GeV", true),
            ("2500 MeV", true),
            ("7.00 missing units", false),
            ("3.0", true),
            ("-3.0", false),
            ("40 keV", false),
            ("GeV", false),
            ("0 GeV", false),
        ] {
            let lines = header(&[
                "Facility.name: PLS-II",
                &format!("Facility.energy: {energy}"),
            ]);
            let told = XdiFields::of(&lines).unwrap().storage_ring();
            assert_eq!(told, ring.then_some("PLS-II"), "{energy}");
        }
    }

    #[test]
    fn a_crystal_is_told_by_its_material_and_planes() {
        for (name, read) in [
            ("Si 111", Some(("Si", [1, 1, 1]))),
            ("Si(311)", Some(("Si", [3, 1, 1]))),
            ("Ge (2 2 0)", Some(("Ge", [2, 2, 0]))),
            ("Si [12,0,8]", Some(("Si", [12, 0, 8]))),
            ("Si(1-11)", None),
            ("Si 111 and Si 311", None),
            ("Si", None),
            ("multilayer", None),
            ("111", None),
            ("Si 11", None),
        ] {
            assert_eq!(reflection(name), read, "{name}");
        }
        for (d, read) in [
            ("3.1355", Some(3.1355)),
            ("3.1355 Angstrom", Some(3.1355)),
            ("0.31355 nm", None),
            ("three point one", None),
            ("-3.1355", None),
            ("inf", None),
        ] {
            let lines = header(&["Mono.name: Si 111", &format!("Mono.d_spacing: {d}")]);
            let crystal = XdiFields::of(&lines).unwrap().crystal();
            assert_eq!(crystal.map(|c| c.d_spacing), read, "{d}");
        }
    }

    #[test]
    fn a_time_is_one_of_the_calendar() {
        for (text, read) in [
            ("2001-06-26T22:27:31", Some("2001-06-26T22:27:31")),
            ("2017-06-23 05:35:13", Some("2017-06-23T05:35:13")),
            ("2024-02-29T10:36", Some("2024-02-29T10:36")),
            ("2015-04-13T10:36:55.25z", Some("2015-04-13T10:36:55.25Z")),
            (
                "2015-04-13 10:36:55 +0900",
                Some("2015-04-13T10:36:55+0900"),
            ),
            (
                "2015-04-13T10:36:55-03:30",
                Some("2015-04-13T10:36:55-03:30"),
            ),
            ("2023-02-29T10:36:00", None),
            ("2001-26-6T22:27:31", None),
            ("2001-Jun-26 22:27:31", None),
            ("2001-00-26T22:27:31", None),
            ("2001-06-00T22:27:31", None),
            ("2001-06-26T24:27:31", None),
            ("2001-06-26T22:27:", None),
            ("2001-06-26T22:27.5", None),
            ("2001-06-26T22:27:31+9", None),
            ("2001-06-26T22:27:31 KST", None),
            ("2001-06-26", None),
            ("200é-06-26T22:27:31", None),
            ("aéb-06-26T22:27:31", None),
            ("yesterday at noon", None),
        ] {
            assert_eq!(date_and_time(text).as_deref(), read, "{text}");
        }
    }
}
