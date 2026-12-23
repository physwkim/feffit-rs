//! Project trees to compare, chance to make them of, and a folder to keep
//! their files in.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use feffit::project::{Attribute, Attributes, Group, Member, Value};

/// What `root` holds at each place, every number by its bits.
pub fn contents(root: &Group) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    group(root, "", &mut found);
    found
}

fn group(from: &Group, place: &str, found: &mut BTreeMap<String, String>) {
    found.insert(format!("{place}/"), "a group".into());
    attributes(&from.attributes, place, found);
    for (name, member) in &from.members {
        let place = format!("{place}/{name}");
        match member {
            Member::Group(member) => group(member, &place, found),
            Member::Link(to) => {
                found.insert(place, format!("a link to {to:?}"));
            }
            Member::Data(data) => {
                attributes(&data.attributes, &place, found);
                found.insert(place, value(&data.value));
            }
        }
    }
}

fn attributes(from: &Attributes, place: &str, found: &mut BTreeMap<String, String>) {
    for (name, attribute) in from {
        let text = match attribute {
            Attribute::Whole(whole) => format!("whole {whole}"),
            Attribute::Text(text) => format!("text {text:?}"),
            Attribute::Texts(texts) => format!("texts {texts:?}"),
        };
        found.insert(format!("{place}@{name}"), text);
    }
}

fn value(value: &Value) -> String {
    let bits = |numbers: &[f64]| {
        let bits: Vec<String> = numbers
            .iter()
            .map(|x| format!("{:016x}", x.to_bits()))
            .collect();
        bits.join(" ")
    };
    match value {
        Value::Flag(flag) => format!("flag {flag}"),
        Value::Whole(whole) => format!("whole {whole}"),
        Value::Real(real) => format!("real {}", bits(&[*real])),
        Value::Text(text) => format!("text {text:?}"),
        Value::Wholes(wholes) => format!("wholes {wholes:?}"),
        Value::Reals(reals) => format!("reals {}", bits(reals)),
        Value::Grid(grid) => format!(
            "grid {} x {}: {}",
            grid.rows(),
            grid.columns(),
            bits(grid.values())
        ),
        Value::Texts(texts) => format!("texts {texts:?}"),
        Value::Bytes(bytes) => format!("bytes {bytes:?}"),
    }
}

/// xorshift64*
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() >> 33) as usize % n
    }

    pub fn text(&mut self) -> String {
        let signs = [
            "a", "/", " ", "철", "\0", "\"", "\\", "\n", "é", "😀", "{", "0",
        ];
        (0..self.below(9))
            .map(|_| signs[self.below(signs.len())])
            .collect()
    }

    pub fn numbers(&mut self, n: usize) -> Vec<f64> {
        (0..n).map(|_| f64::from_bits(self.next())).collect()
    }
}

/// An empty folder that goes when the test ends.
pub struct Folder(PathBuf);

impl Folder {
    pub fn new(name: &str) -> Folder {
        let path =
            std::env::temp_dir().join(format!("feffit_project_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    pub fn join(&self, name: impl AsRef<Path>) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
