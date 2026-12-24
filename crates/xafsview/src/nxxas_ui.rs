//! The **Export as NXxas** window: a line for each spectrum of the file to
//! write, with what [`nxxas`] asks of it filled in where it is known, and the
//! guesses among that marked.

use std::collections::HashMap;
use std::path::Path;

use eframe::egui;
use feffit::nxxas::{self, About, Draft, Known, KnownBy, Program, Provenance};
use feffit::xasdata::process::align::AlignWith;
use feffit::xasdata::{Absorber, XasGroup};
use xraydb::XrayDb;

use crate::edge;
use crate::group_tools::{has_mu, pick};
use crate::mcp::{NxxasArgs, NxxasSpectrumArg};
use crate::session::{Groups, Stamp};
use crate::widgets::{ROW_BTN, action_enabled, file_name_of, keyed_row, primary, when_some};

const PROGRAM: Program = Program {
    name: "XAFSView",
    version: env!("CARGO_PKG_VERSION"),
};

fn meaning(provenance: Provenance) -> &'static str {
    match provenance {
        Provenance::Measured => "At a beamline or with a laboratory instrument",
        Provenance::Calculated => "By a program that computes spectra",
        Provenance::Reconstructed => {
            "From reference components, as by linear combination fitting, PCA or MCR-ALS"
        }
    }
}

/// The μ(E) of a group or, where `foil`, that of its reference foil.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Spectrum {
    group: u64,
    foil: bool,
}

/// What is known of a group's spectra before the user tells anything.
struct Drafts {
    of: Stamp,
    mu: Draft,
    foil: Option<Draft>,
}

/// What the user put in place of what a draft has.
#[derive(Clone, Default)]
struct Typed {
    element: Option<String>,
    edge: Option<&'static str>,
    sample: Option<String>,
}

fn by_user<T>(value: T) -> Known<T> {
    let by = KnownBy::User;
    Known { value, by }
}

fn guessed<T: Clone>(known: &Option<Known<T>>) -> Option<T> {
    let guess = known.as_ref().filter(|k| k.by == KnownBy::Guess);
    guess.map(|k| k.value.clone())
}

/// What the window shows of a spectrum: what the user put, else what the draft
/// has.
struct Line {
    of: Spectrum,
    name: String,
    element: Option<Known<String>>,
    edge: Option<Known<&'static str>>,
    sample: Option<Known<String>>,
    provenance: Option<Known<Provenance>>,
}

impl Line {
    fn element(&self) -> &str {
        self.element.as_ref().map_or("", |e| e.value.trim())
    }

    fn sample(&self) -> &str {
        self.sample.as_ref().map_or("", |s| s.value.trim())
    }

    fn absorber(&self) -> Result<Known<Absorber>, String> {
        let (element, edge) = match (self.element(), self.edge) {
            ("", None) => return Err("its element and edge are not known".to_owned()),
            ("", Some(_)) => return Err("its element is not known".to_owned()),
            (_, None) => return Err("its edge is not known".to_owned()),
            (element, Some(edge)) => (element, edge),
        };
        let value = Absorber::named(element, edge.value)
            .ok_or_else(|| format!("{element:?} is no element"))?;
        // Whoever puts one of the two has the other before them.
        let told = self.element.as_ref().filter(|e| e.by == KnownBy::User);
        let by = told.map_or(edge.by, |element| element.by);
        Ok(Known { value, by })
    }

    /// All that its entry has to tell, or what of it is missing.
    fn about(&self) -> Result<About, String> {
        let sample = self.sample.as_ref().filter(|_| !self.sample().is_empty());
        let sample = sample.map(|sample| Known {
            value: self.sample().to_owned(),
            by: sample.by,
        });
        match (self.absorber(), sample, self.provenance) {
            (Ok(absorber), Some(sample), Some(provenance)) => Ok(About {
                absorber,
                sample,
                provenance,
            }),
            (absorber, sample, provenance) => {
                let missing = [
                    absorber.err(),
                    (sample.is_none()).then(|| "its sample has no name".to_owned()),
                    (provenance.is_none()).then(|| "its provenance is not told".to_owned()),
                ];
                let missing: Vec<String> = missing.into_iter().flatten().collect();
                Err(missing.join(", "))
            }
        }
    }

    /// Why it will not be in the file.
    fn left_out(&self) -> Option<String> {
        let why = self.about().err()?;
        Some(format!("not exported: {why}"))
    }

    fn guesses(&self) -> Option<String> {
        let guesses = [
            guessed(&self.element).map(|_| "element"),
            guessed(&self.edge).map(|_| "edge"),
            guessed(&self.sample).map(|_| "sample"),
        ];
        let guesses: Vec<&str> = guesses.into_iter().flatten().collect();
        (!guesses.is_empty()).then(|| format!("guess: {}", guesses.join(", ")))
    }

    fn words(&self) -> String {
        fn or_unknown(text: &str) -> &str {
            if text.is_empty() { "?" } else { text }
        }
        let element = or_unknown(self.element());
        let edge = self.edge.map_or("?", |edge| edge.value);
        let sample = or_unknown(self.sample());
        let provenance = self.provenance.map_or("?", |p| p.value.name());
        let remarks = [self.left_out(), self.guesses()].into_iter().flatten();
        let mut words = format!(
            "{}: {element} {edge}, sample {sample}, {provenance}",
            self.name
        );
        for remark in remarks {
            words += &format!("; {remark}");
        }
        words
    }
}

/// The labels of what a file does not have, by reason.
#[derive(Default)]
struct LeftOut(Vec<(String, Vec<String>)>);

impl LeftOut {
    fn add(&mut self, label: &str, why: String) {
        let label = label.to_owned();
        match self.0.iter_mut().find(|(reason, _)| *reason == why) {
            Some((_, labels)) => labels.push(label),
            None => self.0.push((why, vec![label])),
        }
    }

    fn text(&self) -> Option<String> {
        let each = |(why, labels): &(_, Vec<_>)| format!("{} ({why})", labels.join(", "));
        let reasons: Vec<String> = self.0.iter().map(each).collect();
        (!reasons.is_empty()).then(|| reasons.join("; "))
    }
}

pub struct NxxasWindow {
    pub open: bool,
    db: XrayDb,
    drafts: HashMap<u64, Drafts>,
    typed: HashMap<Spectrum, Typed>,
    /// Of all the spectra whose file does not tell it.
    provenance: Option<Provenance>,
}

impl Default for NxxasWindow {
    fn default() -> Self {
        Self {
            open: false,
            db: XrayDb::new(),
            drafts: HashMap::new(),
            typed: HashMap::new(),
            provenance: None,
        }
    }
}

impl NxxasWindow {
    fn drafts(&mut self, groups: &Groups, i: usize) -> &Drafts {
        let of = groups.stamp(i);
        let known = self.drafts.remove(&of.id()).filter(|known| known.of == of);
        let drafts = known.unwrap_or_else(|| {
            let g = &groups[i];
            let edge = |with| edge::known(&self.db, g, with);
            Drafts {
                of,
                mu: Draft::of(g, edge(AlignWith::Mu)),
                foil: Draft::of_foil(g, edge(AlignWith::Reference)),
            }
        });
        self.drafts.entry(of.id()).or_insert(drafts)
    }

    /// The line of the group at `i` and that of its foil, or why the group can
    /// be no entry.
    fn lines(&mut self, groups: &Groups, i: usize) -> Result<(Line, Option<Line>), String> {
        let g = &groups[i];
        nxxas::check(g).map_err(|why| why.to_string())?;
        let drafts = self.drafts(groups, i);
        let (group, mu, foil) = (drafts.of.id(), drafts.mu.clone(), drafts.foil.clone());
        let foil = foil.map(|draft| self.line(g, Spectrum { group, foil: true }, draft));
        let of = Spectrum { group, foil: false };
        Ok((self.line(g, of, mu), foil))
    }

    fn line(&self, g: &XasGroup, of: Spectrum, draft: Draft) -> Line {
        let typed = self.typed.get(&of).cloned().unwrap_or_default();
        let element = draft.absorber.map(|a| Known {
            value: a.value.element().to_owned(),
            by: a.by,
        });
        let edge = draft.absorber.map(|a| Known {
            value: a.value.edge(),
            by: a.by,
        });
        let mut line = Line {
            of,
            name: if of.foil {
                format!("{}, foil", g.label)
            } else {
                g.label.clone()
            },
            element: typed.element.map(by_user).or(element),
            edge: typed.edge.map(by_user).or(edge),
            sample: draft.sample,
            provenance: draft.provenance.or(self.provenance.map(by_user)),
        };
        if of.foil {
            // It is named after the element, which the user can have put right.
            let absorber = line.absorber().ok();
            line.sample = absorber.map(|a| nxxas::sample_of_foil(a.value));
        }
        line.sample = typed.sample.map(by_user).or(line.sample);
        line
    }

    /// Whether the file of a spectrum of the group at `i` leaves the user to
    /// tell its provenance.
    fn asks_provenance(&mut self, groups: &Groups, i: usize) -> bool {
        let drafts = self.drafts(groups, i);
        let mut each = std::iter::once(&drafts.mu).chain(&drafts.foil);
        each.any(|draft| draft.provenance.is_none())
    }

    /// Put the guesses for the groups at `places` as what the user told.
    fn accept(&mut self, groups: &Groups, places: &[usize]) {
        for &i in places {
            let Ok((mu, foil)) = self.lines(groups, i) else {
                continue;
            };
            for line in std::iter::once(mu).chain(foil) {
                let typed = self.typed.entry(line.of).or_default();
                typed.element = guessed(&line.element).or(typed.element.take());
                typed.edge = guessed(&line.edge).or(typed.edge);
                typed.sample = guessed(&line.sample).or(typed.sample.take());
            }
        }
    }

    /// Write the groups at `places` to `path`. Returns what was written and
    /// which groups were not and why; an error where none was.
    pub fn export(
        &mut self,
        groups: &Groups,
        places: &[usize],
        path: &Path,
    ) -> Result<String, String> {
        let mut entries = Vec::new();
        let mut foils = 0;
        let (mut left, mut foils_left) = (LeftOut::default(), LeftOut::default());
        for &i in places {
            let g = &groups[i];
            let entry = self.lines(groups, i).and_then(|(mu, foil)| {
                let about = mu.about()?;
                let foil = foil.map(|foil| foil.about()).transpose();
                let foil = foil.unwrap_or_else(|why| {
                    foils_left.add(&g.label, why);
                    None
                });
                foils += usize::from(foil.is_some());
                nxxas::entry(g, &about, foil.as_ref(), PROGRAM).map_err(|why| why.to_string())
            });
            match entry {
                Ok(entry) => entries.push((g.label.clone(), entry)),
                Err(why) => left.add(&g.label, why),
            }
        }

        let file = file_name_of(path);
        let n = entries.len();
        let left = left.text();
        if n == 0 {
            let why = left.unwrap_or_else(|| "there is no group".to_owned());
            return Err(format!("{file}: not written, nothing to export: {why}."));
        }
        let note = nxxas::save(path, entries, PROGRAM);
        let note = note.map_err(|e| format!("{file}: not written: {e}"))?;
        let mut told = format!("Exported {n} group(s)");
        if foils > 0 {
            told += &format!(" with {foils} reference foil(s)");
        }
        told += &format!(" to {file}");
        if let Some(note) = note {
            told += &format!("; {note}");
        }
        told.push('.');
        if let Some(left) = left {
            told += &format!(" Not exported: {left}.");
        }
        if let Some(left) = foils_left.text() {
            told += &format!(" Reference foils not exported: {left}.");
        }
        Ok(told)
    }

    /// The window of the groups at `places`. Returns whether the user asks to
    /// write the file.
    pub fn show(&mut self, ctx: &egui::Context, groups: &Groups, places: &[usize]) -> bool {
        if !self.open {
            return false;
        }
        let mut lines = Vec::new();
        let mut left = Vec::new();
        for &i in places {
            match self.lines(groups, i) {
                Ok((mu, foil)) => lines.extend(std::iter::once(mu).chain(foil)),
                Err(why) => left.push((&groups[i].label, why)),
            }
        }
        let asks = places.iter().any(|&i| self.asks_provenance(groups, i));
        let any = lines.iter().any(|l| !l.of.foil && l.about().is_ok());
        let is_guessed = lines.iter().any(|l| l.guesses().is_some());

        let mut open = self.open;
        let (mut export, mut accept) = (false, false);
        crate::window::detached_with_action(
            ctx,
            "nxxas",
            "Export as NXxas",
            &mut open,
            [900.0, 420.0],
            |ui| {
                ui.label("The spectra of the checked groups, else of the current one.");
                when_some(ui, asks.then_some(()), |ui, ()| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Where the file does not tell, they are");
                        for p in Provenance::ALL {
                            ui.radio_value(&mut self.provenance, Some(p), p.name())
                                .on_hover_text(meaning(p));
                        }
                    });
                });
                ui.separator();
                egui::ScrollArea::horizontal().show(ui, |ui| {
                    egui::Grid::new("nxxas_spectra")
                        .striped(true)
                        .show(ui, |ui| {
                            let heads = ["spectrum", "element", "edge", "sample", "provenance"];
                            let heads = heads.map(|head| ui.strong(head).id);
                            ui.end_row();
                            for line in &lines {
                                self.row(ui, line, heads);
                            }
                        });
                    for (label, why) in &left {
                        let left = format!("{label}: not exported: {why}");
                        ui.colored_label(ui.visuals().error_fg_color, left);
                    }
                });
            },
            |ui| {
                ui.horizontal(|ui| {
                    export |= primary(ui, "Export…", ROW_BTN, any)
                        .on_hover_text("A guess is written as one unless it is accepted.")
                        .on_disabled_hover_text("No group has all that the file needs.")
                        .clicked();
                    accept |= action_enabled(ui, "Accept the guesses", ROW_BTN, is_guessed)
                        .on_hover_text("They are right: the file says that you told them.")
                        .clicked();
                });
            },
        );
        self.open = open;
        if accept {
            self.accept(groups, places);
        }
        export
    }

    fn row(&mut self, ui: &mut egui::Ui, line: &Line, heads: [egui::Id; 5]) {
        let [_, element_head, edge_head, sample_head, _] = heads;
        let of = line.of;
        let key = |column| (of.group, of.foil, column);
        let text = |known: &Option<Known<String>>| {
            let known = known.as_ref();
            known.map_or_else(String::new, |k| k.value.clone())
        };

        ui.label(&line.name);
        let mut element = text(&line.element);
        let field = keyed_row(ui, key("element"), |ui| {
            ui.add(egui::TextEdit::singleline(&mut element).desired_width(44.0))
                .labelled_by(element_head)
        });
        if field.changed() {
            self.typed.entry(of).or_default().element = Some(element);
        }
        let shown = line.edge.map(|edge| edge.value);
        let mut edge = shown;
        keyed_row(ui, key("edge"), |ui| {
            egui::ComboBox::from_id_salt("edge")
                .width(56.0)
                .selected_text(shown.unwrap_or("—"))
                .show_ui(ui, |ui| {
                    for e in Absorber::EDGES {
                        ui.selectable_value(&mut edge, Some(e), e);
                    }
                })
                .response
                .labelled_by(edge_head)
        });
        if edge != shown {
            self.typed.entry(of).or_default().edge = edge;
        }
        let mut sample = text(&line.sample);
        let field = keyed_row(ui, key("sample"), |ui| {
            // A cell offers a field no more than its column had.
            let field = egui::TextEdit::singleline(&mut sample);
            ui.add(field.min_size(egui::vec2(180.0, 0.0)))
                .labelled_by(sample_head)
        });
        if field.changed() {
            self.typed.entry(of).or_default().sample = Some(sample);
        }
        ui.label(line.provenance.map_or("—", |p| p.value.name()));
        if let Some(why) = line.left_out() {
            ui.colored_label(ui.visuals().error_fg_color, why);
        }
        if let Some(guesses) = line.guesses() {
            ui.colored_label(ui.visuals().warn_fg_color, guesses);
        }
        ui.end_row();
    }

    /// MCP `nxxas`: put in the window what the call tells of the groups at
    /// `places`, and open it. An argument that is refused leaves all as it was.
    pub fn apply_mcp(
        &mut self,
        groups: &Groups,
        places: &[usize],
        a: &NxxasArgs,
    ) -> Result<(), String> {
        let provenance = match &a.provenance {
            None => self.provenance,
            Some(name) => {
                let named = Provenance::ALL.into_iter().find(|p| p.name() == name);
                let unknown = || {
                    format!(
                        "unknown provenance {name:?}; one of measured, calculated, reconstructed"
                    )
                };
                Some(named.ok_or_else(unknown)?)
            }
        };
        let mut told = Vec::new();
        for given in a.spectra.iter().flatten() {
            told.push(self.told(groups, places, given)?);
        }
        for (of, given) in told {
            let typed = self.typed.entry(of).or_default();
            typed.element = given.element.or(typed.element.take());
            typed.edge = given.edge.or(typed.edge);
            typed.sample = given.sample.or(typed.sample.take());
        }
        self.provenance = provenance;
        if a.accept_guesses == Some(true) {
            self.accept(groups, places);
        }
        self.open = true;
        Ok(())
    }

    fn told(
        &mut self,
        groups: &Groups,
        places: &[usize],
        given: &NxxasSpectrumArg,
    ) -> Result<(Spectrum, Typed), String> {
        let i = pick(groups, &given.group, has_mu, "μ(E)")?;
        let label = &groups[i].label;
        if !places.contains(&i) {
            return Err(format!(
                "{label}: not one of the groups to export, which are the checked ones, \
                 else the current one"
            ));
        }
        let refused = |why: String| format!("{label}: {why}");
        let (mu, foil) = self
            .lines(groups, i)
            .map_err(|why| refused(format!("not exported: {why}")))?;
        let line = match given.foil {
            Some(true) => foil.ok_or_else(|| refused("it has no reference foil".to_owned()))?,
            _ => mu,
        };
        let element = match &given.element {
            None => None,
            Some(name) => {
                let known = Absorber::named(name, "K");
                let known = known.ok_or_else(|| refused(format!("{name:?} is no element")))?;
                Some(known.element().to_owned())
            }
        };
        let edge = match &given.edge {
            None => None,
            Some(name) => {
                let mut edges = Absorber::EDGES.into_iter();
                let known = edges.find(|e| e.eq_ignore_ascii_case(name.trim()));
                Some(known.ok_or_else(|| refused(format!("{name:?} is no edge, as K or L3 is")))?)
            }
        };
        if given.sample.as_ref().is_some_and(|s| s.trim().is_empty()) {
            return Err(refused("its sample has no name".to_owned()));
        }
        let sample = given.sample.clone();
        let typed = Typed {
            element,
            edge,
            sample,
        };
        Ok((line.of, typed))
    }

    /// What the window shows, a line each.
    pub fn told_lines(&mut self, groups: &Groups, places: &[usize]) -> String {
        let mut told = Vec::new();
        for &i in places {
            match self.lines(groups, i) {
                Ok((mu, foil)) => {
                    told.push(mu.words());
                    told.extend(foil.map(|foil| foil.words()));
                }
                Err(why) => told.push(format!("{}: not exported: {why}", groups[i].label)),
            }
        }
        told.join("\n")
    }
}
