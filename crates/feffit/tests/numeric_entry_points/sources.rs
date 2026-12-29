//! The public functions of the crate and the numbers a caller chooses for
//! them, read from its sources.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The name of the parameters that say how long the data are.
const POINTS: &str = "points spread";

/// What a type is made of: `(name, type)` of each public field, or of each
/// value in a variant.
type Parts = Vec<(String, String)>;

struct Sources {
    /// `(file, name, parameters)`.
    functions: Vec<(PathBuf, String, Parts)>,
    /// Of each name, with the file: more than one type can have it.
    types: BTreeMap<String, Vec<(PathBuf, Parts)>>,
    /// Each public field of a struct with fields a caller cannot reach.
    beside_private: BTreeSet<String>,
}

/// Each public field of a struct that has private ones too, under its type's
/// name.
pub fn public_beside_private() -> BTreeSet<String> {
    Sources::read().beside_private
}

/// Each public function that changes in place the `of`s it is given.
pub fn changing(of: &str) -> BTreeSet<String> {
    let changed = [format!("&mut {of}"), format!("&mut [{of}]")];
    let sources = Sources::read();
    let changes = |(_, t): &(String, String)| changed.contains(t);
    let changing = sources
        .functions
        .iter()
        .filter(|(_, _, p)| p.iter().any(changes));
    changing.map(|(_, function, _)| function.clone()).collect()
}

/// Each public function given numbers or arrays of them, with their names: a
/// parameter's, or a public field's under its type's. The types of `filled` are
/// taken to hold none, and those of `data` only arrays, `Type.` for them all.
pub fn numbers(filled: &[&str], data: &[&str]) -> BTreeMap<String, BTreeSet<String>> {
    let sources = Sources::read();
    let mut found = BTreeMap::<String, BTreeSet<String>>::new();
    for (file, function, params) in &sources.functions {
        let mut names = BTreeSet::new();
        for (name, of) in params {
            let within = &mut filled.to_vec();
            sources.numbers_of(file, name, of, data, within, &mut names);
        }
        if !names.is_empty() {
            found.entry(function.clone()).or_default().extend(names);
        }
    }
    found
}

/// A source file's text without its tests, whichever line ends git gave it.
fn code_of(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    let mut modules = text.match_indices("#[cfg(test)]\nmod ");
    // One in a file of its own may be declared above the code.
    let tests = modules.find(|(at, _)| text[*at..].lines().nth(1).unwrap().ends_with('{'));
    let end = tests.map_or(text.len(), |(at, _)| at);
    text[..end].to_owned()
}

#[test]
fn a_module_declared_for_tests_does_not_end_the_code() {
    let code = "#[cfg(test)]\nmod checks;\n\npub fn shipped() {}\n\n";
    let text = format!("{code}#[cfg(test)]\nmod tests {{\n    use super::*;\n}}\n");
    assert_eq!(code_of(&text), code);
    assert_eq!(code_of(&text.replace('\n', "\r\n")), code);
}

impl Sources {
    fn read() -> Sources {
        let mut read = Sources {
            functions: Vec::new(),
            types: BTreeMap::new(),
            beside_private: BTreeSet::new(),
        };
        let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(dir) = dirs.pop() {
            for path in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                if cfg!(not(feature = "spacegroup")) && path.ends_with("spacegroup.rs") {
                    continue;
                }
                let text = code_of(&std::fs::read_to_string(&path).unwrap());
                read.types(&path, &text);
                read.functions(&path, &text);
            }
        }
        read
    }

    fn functions(&mut self, file: &Path, text: &str) {
        let mut owner: Option<String> = None;
        let mut lines = text.lines();
        while let Some(line) = lines.next() {
            if line.starts_with("impl") && line.ends_with('{') {
                let of = line.rsplit(" for ").next().unwrap();
                let of = of.trim_start_matches("impl").trim_start();
                let of = of.strip_prefix("<'_> ").unwrap_or(of);
                owner = Some(word(of).to_owned());
            } else if line == "}" {
                owner = None;
            }
            let Some(item) = line.trim_start().strip_prefix("pub fn ") else {
                continue;
            };
            let mut signature = item.to_owned();
            while !signature.contains('{') {
                signature.push_str(lines.next().unwrap().trim());
            }
            let of = |fn_name: &str| match &owner {
                Some(owner) => format!("{owner}::{fn_name}"),
                None => fn_name.to_owned(),
            };
            let name = of(word(&signature));
            let params = inside(&signature[signature.find('(').unwrap()..]);
            let params = split(params).into_iter().map(|p| match p.split_once(':') {
                Some((name, of)) => (
                    name.trim_start_matches("mut ")
                        .trim_end_matches("_in")
                        .to_owned(),
                    of.trim().to_owned(),
                ),
                None => ("self".to_owned(), owner.clone().unwrap_or_default()),
            });
            let function = (file.to_owned(), name, params.collect());
            self.functions.push(function);
        }
    }

    fn has(&mut self, of: &str, file: &Path, parts: Parts) {
        let named = self.types.entry(of.to_owned()).or_default();
        named.push((file.to_owned(), parts));
    }

    /// What the type `of` that the `file` names is made of. Where several have
    /// that name it is the one nearest in the tree of modules, or each of those.
    fn made_of(&self, of: &str, file: &Path) -> impl Iterator<Item = &(PathBuf, Parts)> {
        let near = |(at, _): &(PathBuf, Parts)| {
            let both = at.components().zip(file.components());
            both.take_while(|(a, b)| a == b).count()
        };
        let named = self.types.get(of).map_or(&[][..], |named| named);
        let nearest = named.iter().map(near).max();
        named.iter().filter(move |t| Some(near(t)) == nearest)
    }

    fn types(&mut self, file: &Path, text: &str) {
        for item in text.split("\npub struct ").skip(1) {
            let head = item.lines().next().unwrap();
            if head.ends_with('{') {
                let of = word(item);
                let fields = item.lines().skip(1).take_while(|l| *l != "}");
                let private = |l: &str| {
                    l.strip_prefix("    ").is_some_and(|f| {
                        f.starts_with(char::is_alphabetic) && !f.starts_with("pub ")
                    })
                };
                let some_private = fields.clone().any(private);
                let fields = fields.filter_map(|l| l.strip_prefix("    pub ")?.split_once(": "));
                let parts = fields.map(|(field, t)| {
                    (format!("{of}.{field}"), t.trim_end_matches(',').to_owned())
                });
                let parts: Parts = parts.collect();
                if some_private {
                    let fields = parts.iter().map(|(field, _)| field.clone());
                    self.beside_private.extend(fields);
                }
                self.has(of, file, parts);
            }
        }
        for item in text.split("\npub enum ").skip(1) {
            let of = word(item);
            let body: String = item
                .lines()
                .skip(1)
                .take_while(|l| *l != "}")
                .filter(|l| !l.trim_start().starts_with(['/', '#']))
                .collect();
            let mut parts = Vec::new();
            for variant in split(&body) {
                let name = format!("{of}::{}", word(&variant));
                if let Some(at) = variant.find('(') {
                    parts.push((name, inside(&variant[at..]).to_owned()));
                } else if let Some(at) = variant.find('{') {
                    for field in split(inside(&variant[at..])) {
                        let (field, t) = field.split_once(':').unwrap();
                        parts.push((format!("{name}.{field}"), t.trim().to_owned()));
                    }
                }
            }
            self.has(of, file, parts);
        }
    }

    fn numbers_of<'a>(
        &'a self,
        file: &Path,
        name: &str,
        of: &'a str,
        data: &[&str],
        within: &mut Vec<&'a str>,
        names: &mut BTreeSet<String>,
    ) {
        let words: Vec<&str> = of
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|w| !w.is_empty())
            .collect();
        let number = |w: &&&str| {
            matches!(
                **w,
                "f64" | "f32" | "i32" | "i64" | "u32" | "u64" | "usize" | "Complex64"
            )
        };
        if words.iter().any(|w| number(&w)) {
            let many = of.contains("Vec<") || of.contains("&[");
            if many {
                names.insert(POINTS.to_owned());
            }
            if !many || !of.contains("i32") {
                names.insert(name.to_owned());
            }
        }
        for word in words {
            if data.contains(&word) {
                names.insert(POINTS.to_owned());
                names.insert(format!("{word}."));
            } else if !within.contains(&word) {
                within.push(word);
                let made_of = self.made_of(word, file);
                let parts = made_of.flat_map(|(at, parts)| parts.iter().map(move |p| (at, p)));
                for (at, (part, of)) in parts {
                    let bare = part.contains("::") && !part.contains('.');
                    let field = if bare && name.contains('.') {
                        name
                    } else {
                        part
                    };
                    self.numbers_of(at, field, of, data, within, names);
                }
                within.pop();
            }
        }
    }
}

fn word(text: &str) -> &str {
    let end = text.find(|c: char| !c.is_alphanumeric() && c != '_');
    &text[..end.unwrap_or(text.len())]
}

/// What the bracket `text` starts with holds.
fn inside(text: &str) -> &str {
    let mut depth = 0;
    for (i, c) in text.char_indices() {
        match c {
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return &text[1..i];
        }
    }
    panic!("no end to {text}");
}

/// `text` between the commas that are in no bracket.
fn split(text: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '(' | '{' | '[' | '<' => depth += 1,
            ')' | '}' | ']' | '>' => depth -= 1,
            _ => {}
        }
        if c == ',' && depth == 0 {
            parts.push(String::new());
        } else {
            parts.last_mut().unwrap().push(c);
        }
    }
    parts.retain(|p| !p.trim().is_empty());
    parts.iter().map(|p| p.trim().to_owned()).collect()
}
