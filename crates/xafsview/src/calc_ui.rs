//! Phase-8 auxiliary calculators, all backed by the pure-Rust [`xraydb`] atomic
//! database (the Rust mirror of Python `xraydb`):
//!
//! - [`PeriodicTableWindow`] — a clickable periodic table + per-element atom data
//!   (mass, density, absorption edges, emission lines, core-hole widths).
//! - [`IonChamberWindow`] — ion-chamber / gas-absorption fluxes
//!   ([`XrayDb::ionchamber_fluxes`]).
//! - [`PowderWindow`] — sample powder weight for a target absorbance from a
//!   chemical formula ([`XrayDb::material_mu`]).
//!
//! These windows are pure read-outs (no plot, no session mutation), so they take
//! no [`rsplot`] handle.

use eframe::egui;
use feffit::digits::statistic;
use feffit::xasdata::process::align::AlignWith;
use xraydb::{CrossSectionKind, XrayDb};

use crate::group_tools::{Said, e0_line};
use crate::limit::{Limit, free};
use crate::plot::RED;
use crate::session::{Found, Groups, Session, Stamp};
use crate::widgets::when_some;

/// Both calculators' photon energy (eV).
pub(crate) const ENERGY: Limit<f64> = Limit::new("energy", 100.0..=800_000.0);
pub(crate) const FRAC: Limit<f64> = Limit::new("frac", 0.0..=1.0);
pub(crate) const LENGTH: Limit<f64> = Limit::new("length_cm", 0.01..=200.0);
pub(crate) const SENSITIVITY: Limit<f64> = Limit::new("sensitivity", 1e-12..=1.0);
pub(crate) const AREA: Limit<f64> = Limit::new("area_cm2", 0.001..=100.0);
pub(crate) const ABSORBANCE: Limit<f64> = Limit::new("absorbance", 0.01..=20.0);
pub(crate) const K: Limit<f64> = Limit::new("k", 0.0..=1000.0);

/// Element symbols indexed by `Z - 1` (Z = 1..=118).
#[rustfmt::skip]
const SYMBOLS: [&str; 118] = [
    "H", "He", "Li", "Be", "B", "C", "N", "O", "F", "Ne", "Na", "Mg", "Al", "Si",
    "P", "S", "Cl", "Ar", "K", "Ca", "Sc", "Ti", "V", "Cr", "Mn", "Fe", "Co",
    "Ni", "Cu", "Zn", "Ga", "Ge", "As", "Se", "Br", "Kr", "Rb", "Sr", "Y", "Zr",
    "Nb", "Mo", "Tc", "Ru", "Rh", "Pd", "Ag", "Cd", "In", "Sn", "Sb", "Te", "I",
    "Xe", "Cs", "Ba", "La", "Ce", "Pr", "Nd", "Pm", "Sm", "Eu", "Gd", "Tb", "Dy",
    "Ho", "Er", "Tm", "Yb", "Lu", "Hf", "Ta", "W", "Re", "Os", "Ir", "Pt", "Au",
    "Hg", "Tl", "Pb", "Bi", "Po", "At", "Rn", "Fr", "Ra", "Ac", "Th", "Pa", "U",
    "Np", "Pu", "Am", "Cm", "Bk", "Cf", "Es", "Fm", "Md", "No", "Lr", "Rf", "Db",
    "Sg", "Bh", "Hs", "Mt", "Ds", "Rg", "Cn", "Nh", "Fl", "Mc", "Lv", "Ts", "Og",
];

/// (row, col), both 1-based, of element `z` in the standard 18-column periodic
/// table. Lanthanides land on row 9 and actinides on row 10 (cols 3..=17).
fn pt_cell(z: u16) -> (usize, usize) {
    match z {
        1 => (1, 1),
        2 => (1, 18),
        3..=4 => (2, (z - 2) as usize),
        5..=10 => (2, (z + 8) as usize),
        11..=12 => (3, (z - 10) as usize),
        13..=18 => (3, z as usize),
        19..=36 => (4, (z - 18) as usize),
        37..=54 => (5, (z - 36) as usize),
        55..=56 => (6, (z - 54) as usize),
        57..=71 => (9, (z - 57 + 3) as usize),
        72..=86 => (6, (z - 68) as usize),
        87..=88 => (7, (z - 86) as usize),
        89..=103 => (10, (z - 89 + 3) as usize),
        104..=118 => (7, (z - 100) as usize),
        _ => (0, 0),
    }
}

/// The clickable periodic table plus an atom-data panel for the selected element.
pub struct PeriodicTableWindow {
    pub open: bool,
    db: XrayDb,
    /// Atomic number of the selected element (1-based), or `None`.
    selected: Option<u16>,
    /// `grid[row-1][col-1]` = `Some(Z)` if an element sits in that cell.
    grid: [[Option<u16>; 18]; 10],
}

impl Default for PeriodicTableWindow {
    fn default() -> Self {
        let mut grid = [[None; 18]; 10];
        for (i, _) in SYMBOLS.iter().enumerate() {
            let z = (i + 1) as u16;
            let (r, c) = pt_cell(z);
            if r >= 1 && c >= 1 {
                grid[r - 1][c - 1] = Some(z);
            }
        }
        Self {
            open: false,
            db: XrayDb::new(),
            selected: None,
            grid,
        }
    }
}

impl PeriodicTableWindow {
    /// Render the window.
    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        crate::window::detached(
            ctx,
            "periodic_table",
            "Periodic table — atom data",
            &mut open,
            [720.0, 600.0],
            |ui| {
                self.table(ui);
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(280.0)
                    .show(ui, |ui| self.atom_data(ui));
            },
        );
        self.open = open;
    }

    fn table(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("periodic_table")
            .spacing([2.0, 2.0])
            .min_col_width(26.0)
            .show(ui, |ui| {
                for row in 0..10 {
                    // blank spacer row between the main body and the f-block.
                    for col in 0..18 {
                        match self.grid[row][col] {
                            Some(z) => {
                                let sym = SYMBOLS[(z - 1) as usize];
                                let selected = self.selected == Some(z);
                                let btn = egui::Button::new(sym)
                                    .min_size(egui::vec2(26.0, 22.0))
                                    .selected(selected);
                                if ui.add(btn).on_hover_text(format!("Z = {z}")).clicked() {
                                    self.selected = Some(z);
                                }
                            }
                            None => {
                                ui.allocate_space(egui::vec2(26.0, 22.0));
                            }
                        }
                    }
                    ui.end_row();
                }
            });
    }

    fn atom_data(&mut self, ui: &mut egui::Ui) {
        let Some(z) = self.selected else {
            ui.weak("Click an element to see its atom data.");
            return;
        };
        let d = self.atom_data_of(z);
        ui.heading(format!("{} — {}  (Z = {z})", d.symbol, d.name));
        ui.monospace(format!("molar mass : {:.4} g/mol", d.mass));
        ui.monospace(format!("density    : {} g/cm³", statistic(d.density, 4)));

        ui.separator();
        ui.strong("Absorption edges");
        match &d.edges {
            Ok(edges) => {
                egui::Grid::new("atom_edges").striped(true).show(ui, |ui| {
                    ui.strong("edge");
                    ui.strong("energy (eV)");
                    ui.strong("fluor. yield");
                    ui.strong("jump");
                    ui.end_row();
                    for (label, e) in edges {
                        ui.monospace(label);
                        ui.monospace(format!("{:.2}", e.energy));
                        ui.monospace(statistic(e.fluorescence_yield, 4));
                        ui.monospace(format!("{:.3}", e.jump_ratio));
                        ui.end_row();
                    }
                });
            }
            Err(e) => {
                ui.colored_label(RED, format!("no edge data: {e}"));
            }
        }

        ui.separator();
        ui.strong("Strong emission lines");
        egui::Grid::new("atom_lines").striped(true).show(ui, |ui| {
            ui.strong("line");
            ui.strong("energy (eV)");
            ui.strong("rel. int.");
            ui.end_row();
            for (label, l) in &d.lines {
                ui.monospace(label);
                ui.monospace(format!("{:.2}", l.energy));
                ui.monospace(format!("{:.4}", l.intensity));
                ui.end_row();
            }
        });
    }

    /// The atom-data panel's content for element `z`: identity, mass, density,
    /// the absorption edges (highest first) and the strong emission lines
    /// (intensity ≥ 0.01, strongest first, at most eight) — one fetch shared by
    /// the panel and MCP `periodic_table`.
    fn atom_data_of(&self, z: u16) -> AtomData {
        let zs = z.to_string();
        let edges = self.db.xray_edges(&zs).map(|map| {
            let mut edges: Vec<_> = map.into_iter().collect();
            edges.sort_by(|a, b| b.1.energy.total_cmp(&a.1.energy));
            edges
        });
        let mut lines: Vec<_> = self
            .db
            .xray_lines(&zs, None, None)
            .map(|map| {
                map.into_iter()
                    .filter(|(_, l)| l.intensity >= 0.01)
                    .collect()
            })
            .unwrap_or_default();
        lines.sort_by(|a, b| b.1.intensity.total_cmp(&a.1.intensity));
        lines.truncate(8);
        AtomData {
            symbol: SYMBOLS[(z - 1) as usize],
            name: self.db.atomic_name(&zs).unwrap_or_default().to_owned(),
            mass: self.db.molar_mass(&zs).unwrap_or(f64::NAN),
            density: self.db.density(&zs).unwrap_or(f64::NAN),
            edges: edges.map_err(|e| e.to_string()),
            lines,
        }
    }

    /// MCP `periodic_table`: click `element` (a symbol or an atomic number)
    /// when given, then the atom-data panel of the selection as text.
    pub fn apply_mcp(&mut self, element: Option<&str>) -> Result<String, String> {
        let picked = element.map(parse_element).transpose()?;
        self.open = true;
        if picked.is_some() {
            self.selected = picked;
        }
        let Some(z) = self.selected else {
            return Ok("no element selected".to_owned());
        };
        let d = self.atom_data_of(z);
        let mut s = format!(
            "{} — {}  (Z = {z})\nmolar mass : {:.4} g/mol\ndensity    : {} g/cm³\n",
            d.symbol,
            d.name,
            d.mass,
            statistic(d.density, 4)
        );
        s.push_str("absorption edges (edge, energy eV, fluorescence yield, jump):\n");
        match &d.edges {
            Ok(edges) => {
                for (label, e) in edges {
                    s.push_str(&format!(
                        "  {label:<4} {:>10.2} {:>8} {:>7.3}\n",
                        e.energy,
                        statistic(e.fluorescence_yield, 4),
                        e.jump_ratio
                    ));
                }
            }
            Err(e) => s.push_str(&format!("  no edge data: {e}\n")),
        }
        s.push_str("strong emission lines (line, energy eV, relative intensity):\n");
        for (label, l) in &d.lines {
            s.push_str(&format!(
                "  {label:<6} {:>10.2} {:>8.4}\n",
                l.energy, l.intensity
            ));
        }
        Ok(s)
    }
}

/// The atom-data panel's content for one element (see
/// [`PeriodicTableWindow::atom_data_of`]).
struct AtomData {
    symbol: &'static str,
    name: String,
    mass: f64,
    density: f64,
    /// `(edge label, edge)` highest energy first, or the database's error.
    edges: Result<Vec<(String, xraydb::XrayEdge)>, String>,
    /// `(line label, line)` strongest first.
    lines: Vec<(String, xraydb::XrayLine)>,
}

/// An element given as a symbol (case-insensitive) or an atomic number.
fn parse_element(s: &str) -> Result<u16, String> {
    let t = s.trim();
    if let Ok(z) = t.parse::<u16>() {
        return if (1..=118).contains(&z) {
            Ok(z)
        } else {
            Err(format!("atomic number {z} outside 1..=118"))
        };
    }
    SYMBOLS
        .iter()
        .position(|sym| sym.eq_ignore_ascii_case(t))
        .map(|i| (i + 1) as u16)
        .ok_or_else(|| format!("unknown element {s:?}"))
}

/// One selectable fill gas with its mixture fraction.
struct GasRow {
    name: &'static str,
    on: bool,
    frac: f64,
}

/// What the fluxes are computed from.
#[derive(PartialEq)]
struct IonChamber {
    /// The gases of the mix, with their fractions.
    gases: Vec<(&'static str, f64)>,
    energy: f64,
    length_cm: f64,
    volts: f64,
    sensitivity: f64,
    with_compton: bool,
    both_carriers: bool,
}

/// Ion-chamber / gas-absorption flux calculator.
pub struct IonChamberWindow {
    pub open: bool,
    db: XrayDb,
    gases: Vec<GasRow>,
    energy: f64,
    length_cm: f64,
    volts: f64,
    sensitivity: f64,
    with_compton: bool,
    both_carriers: bool,
    result: Said<IonChamber, Result<xraydb::IonChamberFluxes, String>>,
}

impl Default for IonChamberWindow {
    fn default() -> Self {
        Self {
            open: false,
            db: XrayDb::new(),
            gases: vec![
                GasRow {
                    name: "helium",
                    on: false,
                    frac: 1.0,
                },
                GasRow {
                    name: "nitrogen",
                    on: true,
                    frac: 1.0,
                },
                GasRow {
                    name: "argon",
                    on: false,
                    frac: 1.0,
                },
                GasRow {
                    name: "krypton",
                    on: false,
                    frac: 1.0,
                },
                GasRow {
                    name: "xenon",
                    on: false,
                    frac: 1.0,
                },
            ],
            energy: 10000.0,
            length_cm: 15.0,
            volts: 1.0,
            sensitivity: 1e-6,
            with_compton: true,
            both_carriers: true,
            result: Said::default(),
        }
    }
}

impl IonChamberWindow {
    /// Render the window.
    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        crate::window::detached(
            ctx,
            "ion_chamber",
            "Ion chamber / gas absorption",
            &mut open,
            [420.0, 520.0],
            |ui| self.body(ui),
        );
        self.open = open;
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        ui.strong("Fill gases (mixture fractions)");
        egui::Grid::new("ic_gases").show(ui, |ui| {
            for g in &mut self.gases {
                ui.checkbox(&mut g.on, g.name);
                ui.add_enabled(
                    g.on,
                    crate::widgets::bounded(&mut g.frac, FRAC.range).speed(0.05),
                )
                .on_hover_text(format!("{} fraction", g.name));
                ui.end_row();
            }
        });

        ui.separator();
        egui::Grid::new("ic_params").num_columns(2).show(ui, |ui| {
            crate::widgets::uniform_num_fields(ui);
            let name = ui.label("energy (eV)");
            ui.add(crate::widgets::bounded(&mut self.energy, ENERGY.range).speed(10.0))
                .labelled_by(name.id);
            ui.end_row();
            let name = ui.label("length (cm)");
            ui.add(crate::widgets::bounded(&mut self.length_cm, LENGTH.range).speed(0.5))
                .labelled_by(name.id);
            ui.end_row();
            let name = ui.label("voltage (V)");
            ui.add(crate::widgets::number(&mut self.volts).speed(0.05))
                .labelled_by(name.id);
            ui.end_row();
            let name = ui.label("sensitivity (A/V)");
            let step = 0.01 * self.sensitivity;
            ui.add(
                crate::widgets::bounded(&mut self.sensitivity, SENSITIVITY.range)
                    .speed(step)
                    .custom_formatter(|n, _| format!("{n:.2e}")),
            )
            .labelled_by(name.id);
            ui.end_row();
        });
        ui.checkbox(&mut self.with_compton, "include Compton electrons");
        ui.checkbox(&mut self.both_carriers, "count both carriers");

        ui.separator();
        if ui.button("Compute fluxes").clicked() {
            self.compute();
        }
        match self.result.get(&self.now()) {
            Some(Ok(f)) => {
                egui::Grid::new("ic_out").striped(true).show(ui, |ui| {
                    ui.label("incident");
                    ui.monospace(format!("{:.4e} Hz", f.incident));
                    ui.end_row();
                    ui.label("transmitted");
                    ui.monospace(format!("{:.4e} Hz", f.transmitted));
                    ui.end_row();
                    ui.label("photo");
                    ui.monospace(format!("{:.4e} Hz", f.photo));
                    ui.end_row();
                    ui.label("incoherent");
                    ui.monospace(format!("{:.4e} Hz", f.incoherent));
                    ui.end_row();
                    ui.label("coherent");
                    ui.monospace(format!("{:.4e} Hz", f.coherent));
                    ui.end_row();
                });
            }
            Some(Err(e)) => {
                ui.colored_label(RED, e);
            }
            None => {
                ui.weak("Set the gas mix and parameters, then compute.");
            }
        }
    }

    fn now(&self) -> IonChamber {
        let mixed = self.gases.iter().filter(|g| g.on && g.frac > 0.0);
        IonChamber {
            gases: mixed.map(|g| (g.name, g.frac)).collect(),
            energy: self.energy,
            length_cm: self.length_cm,
            volts: self.volts,
            sensitivity: self.sensitivity,
            with_compton: self.with_compton,
            both_carriers: self.both_carriers,
        }
    }

    fn compute(&mut self) {
        let c = self.now();
        let fluxes = if c.gases.is_empty() {
            Err("select at least one gas".to_owned())
        } else {
            self.db
                .ionchamber_fluxes(
                    &c.gases,
                    c.volts,
                    c.length_cm,
                    c.energy,
                    c.sensitivity,
                    c.with_compton,
                    c.both_carriers,
                )
                .map_err(|e| e.to_string())
        };
        self.result = Said::new(c, fluxes);
    }

    /// MCP `ion_chamber`: the gas mix and parameter fields (range-checked like
    /// the widgets), then "Compute fluxes" and the result table as text.
    pub fn apply_mcp(&mut self, a: &crate::mcp::IonChamberArgs) -> Result<String, String> {
        let mut mix = Vec::new();
        for g in a.gases.iter().flatten() {
            if !self.gases.iter().any(|row| row.name == g.name) {
                return Err(format!(
                    "unknown gas {:?}; one of helium, nitrogen, argon, krypton, xenon",
                    g.name
                ));
            }
            let frac = FRAC
                .check(&g.frac)
                .map_err(|e| format!("gas {}: {e}", g.name))?;
            if mix.iter().any(|(name, _)| *name == &g.name) {
                return Err(format!("gas {} is listed twice", g.name));
            }
            mix.push((&g.name, frac));
        }
        let energy = ENERGY.check_opt(&a.energy)?;
        let length_cm = LENGTH.check_opt(&a.length_cm)?;
        let sensitivity = SENSITIVITY.check_opt(&a.sensitivity)?;
        self.open = true;
        if a.gases.is_some() {
            for row in &mut self.gases {
                match mix.iter().find(|(name, _)| *name == row.name) {
                    Some((_, frac)) => {
                        row.on = true;
                        row.frac = *frac;
                    }
                    None => row.on = false,
                }
            }
        }
        if let Some(v) = energy {
            self.energy = v;
        }
        if let Some(v) = length_cm {
            self.length_cm = v;
        }
        if let Some(v) = free(&a.volts, "the voltage field takes any number") {
            self.volts = v;
        }
        if let Some(v) = sensitivity {
            self.sensitivity = v;
        }
        if let Some(v) = a.with_compton {
            self.with_compton = v;
        }
        if let Some(v) = a.both_carriers {
            self.both_carriers = v;
        }
        self.compute();
        let gases: Vec<String> = self
            .gases
            .iter()
            .filter(|g| g.on)
            .map(|g| format!("{} {}", g.name, g.frac))
            .collect();
        let setup = format!(
            "gases: {}; energy {} eV; length {} cm; {} V; sensitivity {:e} A/V; compton {}; both carriers {}",
            gases.join(", "),
            self.energy,
            self.length_cm,
            self.volts,
            self.sensitivity,
            self.with_compton,
            self.both_carriers
        );
        match self.result.get(&self.now()) {
            Some(Ok(f)) => Ok(format!(
                "{setup}\nincident    {:.4e} Hz\ntransmitted {:.4e} Hz\nphoto       {:.4e} Hz\nincoherent  {:.4e} Hz\ncoherent    {:.4e} Hz",
                f.incident, f.transmitted, f.photo, f.incoherent, f.coherent
            )),
            Some(Err(e)) => Err(format!("{setup}\n{e}")),
            None => Err(setup),
        }
    }
}

/// What the weight of a sample is computed from: the formula, the energy, the
/// area and the absorbance.
type Pellet = (String, f64, f64, f64);

/// Sample powder-weight calculator: grams of a compound to reach a target
/// absorbance over a given area.
pub struct PowderWindow {
    pub open: bool,
    db: XrayDb,
    formula: String,
    energy: f64,
    area_cm2: f64,
    absorbance: f64,
    result: Said<Pellet, Result<PowderWeight, String>>,
}

/// What [`powder_weight`] finds.
struct PowderWeight {
    mass_mg: f64,
    /// Mass attenuation μ/ρ [cm²/g].
    mu_mass: f64,
    /// [mg/cm²]
    areal_density: f64,
}

impl Default for PowderWindow {
    fn default() -> Self {
        Self {
            open: false,
            db: XrayDb::new(),
            formula: "Fe2O3".to_owned(),
            energy: 7200.0,
            area_cm2: 1.327, // 13 mm diameter pellet
            absorbance: 2.5,
            result: Said::default(),
        }
    }
}

impl PowderWindow {
    /// Render the window.
    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        let mut open = self.open;
        crate::window::detached(
            ctx,
            "powder",
            "Powder weight",
            &mut open,
            [380.0, 480.0],
            |ui| self.body(ui),
        );
        self.open = open;
    }

    fn body(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("pw_params").num_columns(2).show(ui, |ui| {
            crate::widgets::uniform_num_fields(ui);
            let name = ui.label("formula");
            ui.text_edit_singleline(&mut self.formula)
                .labelled_by(name.id);
            ui.end_row();
            let name = ui.label("energy (eV)");
            ui.add(crate::widgets::bounded(&mut self.energy, ENERGY.range).speed(10.0))
                .labelled_by(name.id);
            ui.end_row();
            let name = ui.label("area (cm²)");
            ui.add(crate::widgets::bounded(&mut self.area_cm2, AREA.range).speed(0.05))
                .labelled_by(name.id);
            ui.end_row();
            let name = ui.label("target μx (absorbance)");
            ui.add(crate::widgets::bounded(&mut self.absorbance, ABSORBANCE.range).speed(0.05))
                .labelled_by(name.id);
            ui.end_row();
        });
        ui.weak("μx is the total absorbance (≈2.5 for transmission samples).");

        ui.separator();
        if ui.button("Compute weight").clicked() {
            self.compute();
        }
        match self.result.get(&self.now()) {
            Some(Ok(w)) => {
                egui::Grid::new("pw_out").striped(true).show(ui, |ui| {
                    ui.label("μ/ρ at energy");
                    ui.monospace(format!("{} cm²/g", statistic(w.mu_mass, 3)));
                    ui.end_row();
                    ui.label("sample mass");
                    ui.monospace(format!("{} mg", statistic(w.mass_mg, 3)));
                    ui.end_row();
                    ui.label("areal density");
                    ui.monospace(format!("{} mg/cm²", statistic(w.areal_density, 4)));
                    ui.end_row();
                });
            }
            Some(Err(e)) => {
                ui.colored_label(RED, e);
            }
            None => {
                ui.weak("Enter a formula and compute.");
            }
        }
    }

    fn now(&self) -> Pellet {
        (
            self.formula.clone(),
            self.energy,
            self.area_cm2,
            self.absorbance,
        )
    }

    fn compute(&mut self) {
        let of = self.now();
        let weight = powder_weight(&self.db, &of.0, of.1, of.2, of.3);
        self.result = Said::new(of, weight);
    }

    /// MCP `powder`: the fields (range-checked like the widgets), then
    /// "Compute weight" and the result table as text.
    pub fn apply_mcp(&mut self, a: &crate::mcp::PowderArgs) -> Result<String, String> {
        let energy = ENERGY.check_opt(&a.energy)?;
        let area_cm2 = AREA.check_opt(&a.area_cm2)?;
        let absorbance = ABSORBANCE.check_opt(&a.absorbance)?;
        if let Some(f) = &a.formula {
            parse_formula(&self.db, f)?;
        }
        self.open = true;
        if let Some(f) = &a.formula {
            self.formula = f.trim().to_owned();
        }
        if let Some(v) = energy {
            self.energy = v;
        }
        if let Some(v) = area_cm2 {
            self.area_cm2 = v;
        }
        if let Some(v) = absorbance {
            self.absorbance = v;
        }
        self.compute();
        let setup = format!(
            "{} at {} eV, area {} cm², target μx {}",
            self.formula, self.energy, self.area_cm2, self.absorbance
        );
        match self.result.get(&self.now()) {
            Some(Ok(w)) => Ok(format!(
                "{setup}\nμ/ρ at energy  {} cm²/g\nsample mass    {} mg\nareal density  {} mg/cm²",
                statistic(w.mu_mass, 3),
                statistic(w.mass_mg, 3),
                statistic(w.areal_density, 4)
            )),
            Some(Err(e)) => Err(format!("{setup}\n{e}")),
            None => Err(setup),
        }
    }
}

/// A chemical formula's elements and amounts, sorted by symbol; refused
/// when it does not parse or names no element.
pub(crate) fn parse_formula(db: &XrayDb, formula: &str) -> Result<Vec<(String, f64)>, String> {
    let parsed = xraydb::chemparser::chemparse(formula.trim())
        .map_err(|e| format!("formula {formula:?}: {e}"))?;
    let mut out = Vec::new();
    for (el, n) in parsed {
        let sym = db
            .symbol(&el)
            .map_err(|_| format!("formula {formula:?}: no element {el:?}"))?;
        out.push((sym.to_owned(), n));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// The sample mass to reach `absorbance` over `area_cm2` for a
/// compound at `energy`. `material_mu` at unit density gives the mass
/// attenuation μ/ρ [cm²/g]; then `absorbance = (μ/ρ)·(mass/area)`.
fn powder_weight(
    db: &XrayDb,
    formula: &str,
    energy: f64,
    area_cm2: f64,
    absorbance: f64,
) -> Result<PowderWeight, String> {
    let mu_mass = match db.material_mu(formula, 1.0, &[energy], CrossSectionKind::Total) {
        Ok(v) if !v.is_empty() && v[0] > 0.0 => v[0],
        Ok(_) => return Err("zero attenuation at this energy".to_owned()),
        Err(e) => return Err(e.to_string()),
    };
    let areal_density = absorbance / mu_mass * 1000.0;
    Ok(PowderWeight {
        mass_mg: areal_density * area_cm2,
        mu_mass,
        areal_density,
    })
}

/// **k ↔ E conversion** (the original XAFSView Tools menu item): convert between
/// photoelectron wavenumber `k` [Å⁻¹] and photon energy `E` \[eV\] about an
/// absorption-edge energy `E₀`, using larch's `KTOE` (`E − E₀ = KTOE·k²`, with
/// [`feffit::feffdat::ktoe`]/[`feffit::feffdat::etok`]). Handy for locating a glitch or Bragg
/// peak seen in one space while working in the other. `E₀` is that of the group
/// active as the window opens, until another is given.
pub struct KeConvertWindow {
    pub open: bool,
    edge: Edge,
    edge_of: EdgeOf,
    /// Absolute photon energy \[eV\] for the E→k direction.
    energy: f64,
    /// Photoelectron wavenumber [Å⁻¹] for the k→E direction.
    k: f64,
}

/// An edge energy to convert about.
#[derive(Default)]
struct Edge {
    /// `E₀` \[eV\].
    e0: f64,
    /// What is wrong with it, by the name of the group it was taken from.
    note: Option<String>,
}

/// Where [`KeConvertWindow`] takes its [`Edge`] from next.
enum EdgeOf {
    /// The group active as the window opens.
    Next,
    /// This group, once it has changed and has an `E₀`.
    Group(Stamp),
    /// Nowhere, until another is given.
    Kept,
}

impl Default for KeConvertWindow {
    fn default() -> Self {
        Self {
            open: false,
            edge: Edge::default(),
            edge_of: EdgeOf::Next,
            energy: 0.0,
            k: 0.0,
        }
    }
}

impl KeConvertWindow {
    pub fn show(&mut self, ctx: &egui::Context, session: &Session) {
        if !self.open {
            self.edge_of = EdgeOf::Next;
            return;
        }
        self.follow(session);
        let active = session.current_group().and_then(|g| g.e0);

        let mut open = self.open;
        crate::window::detached(
            ctx,
            "ke_convert",
            "k ↔ E conversion",
            &mut open,
            [380.0, 210.0],
            |ui| {
                ui.horizontal(|ui| {
                    let name = ui.label("Edge E₀ (eV)");
                    let mut e0 = self.edge.e0;
                    let field = ui
                        .add(crate::widgets::number(&mut e0).speed(0.1))
                        .labelled_by(name.id);
                    if field.changed() {
                        self.give(e0);
                    }
                    if let Some(e0) = active
                        && ui
                            .small_button("use group E₀")
                            .on_hover_text(format!("active group E₀ = {e0:.3} eV"))
                            .clicked()
                    {
                        self.take(&session.groups, session.current);
                    }
                });
                when_some(ui, self.edge.note.as_deref(), |ui, note| {
                    ui.colored_label(ui.visuals().warn_fg_color, note)
                });
                ui.weak("E − E₀ = KTOE·k²   (KTOE = 3.809982 eV·Å²)");
                ui.separator();

                // E → k
                ui.horizontal(|ui| {
                    let name = ui.label("E");
                    ui.add(
                        crate::widgets::number(&mut self.energy)
                            .speed(0.5)
                            .suffix(" eV"),
                    )
                    .labelled_by(name.id);
                    ui.label("⇒");
                    if let Some(k) = k_from_energy(self.energy, self.edge.e0) {
                        ui.strong(format!("k = {k:.4} Å⁻¹"));
                    } else {
                        ui.strong("k = 0 Å⁻¹");
                        ui.weak("(at/below edge)");
                    }
                });

                // k → E
                ui.horizontal(|ui| {
                    let name = ui.label("k");
                    ui.add(
                        crate::widgets::bounded(&mut self.k, K.range)
                            .speed(0.05)
                            .suffix(" Å⁻¹"),
                    )
                    .labelled_by(name.id);
                    ui.label("⇒");
                    ui.strong(format!(
                        "E = {:.3} eV",
                        self.edge.e0 + feffit::feffdat::ktoe(self.k)
                    ));
                });
            },
        );
        self.open = open;
    }
}

impl KeConvertWindow {
    /// Bring the edge up to the group it is taken from.
    fn follow(&mut self, session: &Session) {
        let groups = &session.groups;
        match self.edge_of {
            EdgeOf::Next => {
                if !self.take(groups, session.current) {
                    self.edge_of = EdgeOf::Kept;
                } else if self.energy <= 0.0 {
                    self.energy = self.edge.e0;
                }
            }
            EdgeOf::Group(of) => {
                if let Found::Changed(i) = groups.find(of) {
                    self.take(groups, Some(i));
                }
            }
            EdgeOf::Kept => {}
        }
    }

    /// Take the edge from the group at `at`, unless it has no `E₀`.
    fn take(&mut self, groups: &Groups, at: Option<usize>) -> bool {
        let taken = at.and_then(|i| {
            let g = groups.get(i)?;
            let e0 = g.e0?;
            let note = e0_line(g, AlignWith::Mu);
            Some((Edge { e0, note }, groups.stamp(i)))
        });
        let Some((edge, of)) = taken else {
            return false;
        };
        self.edge = edge;
        self.edge_of = EdgeOf::Group(of);
        true
    }

    fn give(&mut self, e0: f64) {
        if e0 != self.edge.e0 {
            self.edge = Edge { e0, note: None };
        }
        self.edge_of = EdgeOf::Kept;
    }

    /// MCP `ke_convert`: open as the menu does, apply `E₀` / `E` / `k`, and
    /// return both conversion rows as text.
    pub fn apply_mcp(
        &mut self,
        a: &crate::mcp::KeConvertArgs,
        session: &Session,
    ) -> Result<String, String> {
        let k = K.check_opt(&a.k)?;
        if !self.open {
            self.open = true;
            self.edge_of = EdgeOf::Next;
        }
        self.follow(session);
        if let Some(v) = free(&a.e0, "the E₀ field takes any energy") {
            self.give(v);
        }
        if let Some(v) = free(&a.energy, "the E field takes any energy") {
            self.energy = v;
        }
        if let Some(v) = k {
            self.k = v;
        }
        let e_to_k = match k_from_energy(self.energy, self.edge.e0) {
            Some(k) => format!("k = {k:.4} Å⁻¹"),
            None => "k = 0 Å⁻¹ (at/below edge)".to_owned(),
        };
        let note = self.edge.note.iter().map(|note| format!("; {note}"));
        Ok(format!(
            "E₀ = {} eV{}\nE = {} eV ⇒ {e_to_k}\nk = {} Å⁻¹ ⇒ E = {:.3} eV",
            self.edge.e0,
            note.collect::<String>(),
            self.energy,
            self.k,
            self.edge.e0 + feffit::feffdat::ktoe(self.k)
        ))
    }
}

/// Photoelectron wavenumber [Å⁻¹] for photon energy `energy` about edge `e0`;
/// `None` at or below the edge. `feffit::feffdat::etok` already returns `k`
/// (`sqrt(ΔE·ETOK)`), so no further root is taken here.
fn k_from_energy(energy: f64, e0: f64) -> Option<f64> {
    let de = energy - e0;
    (de > 0.0).then(|| feffit::feffdat::etok(de))
}

#[cfg(test)]
mod tests {
    use super::*;
    use feffit::xasdata::XasGroup;

    #[test]
    fn k_from_energy_matches_ktoe_inverse() {
        // ΔE = 100 eV → k = sqrt(100 / 3.809982) = 5.1232 Å⁻¹ (not the 2.2633 a
        // second sqrt would give).
        let k = k_from_energy(11664.3, 11564.3).unwrap();
        assert!((k - 5.1232).abs() < 5e-5, "k = {k}");
        assert!((feffit::feffdat::ktoe(k) - 100.0).abs() < 1e-9);
        assert_eq!(k_from_energy(11564.3, 11564.3), None);
        assert_eq!(k_from_energy(11000.0, 11564.3), None);
    }

    #[test]
    fn symbols_match_xraydb() {
        // The hand-typed 118-symbol table must agree with the database for every
        // element the database covers (off-by-one / typo guard).
        let db = XrayDb::new();
        for (i, &sym) in SYMBOLS.iter().enumerate() {
            let z = (i + 1) as u16;
            if let Ok(dbsym) = db.symbol(&z.to_string()) {
                assert_eq!(sym, dbsym, "symbol mismatch at Z={z}");
            }
        }
    }

    #[test]
    fn pt_cells_unique_and_valid() {
        // Every element lands in a distinct, in-bounds periodic-table cell.
        let mut seen = std::collections::HashSet::new();
        for z in 1u16..=118 {
            let (r, c) = pt_cell(z);
            assert!(
                (1..=10).contains(&r) && (1..=18).contains(&c),
                "Z={z} → ({r},{c})"
            );
            assert!(seen.insert((r, c)), "duplicate cell ({r},{c}) at Z={z}");
        }
        // Spot-check the corners and f-block placement.
        assert_eq!(pt_cell(1), (1, 1)); // H
        assert_eq!(pt_cell(2), (1, 18)); // He
        assert_eq!(pt_cell(26), (4, 8)); // Fe
        assert_eq!(pt_cell(57), (9, 3)); // La (lanthanide row)
        assert_eq!(pt_cell(89), (10, 3)); // Ac (actinide row)
        assert_eq!(pt_cell(118), (7, 18)); // Og
    }

    #[test]
    fn parse_element_accepts_symbol_or_z() {
        assert_eq!(parse_element("Fe"), Ok(26));
        assert_eq!(parse_element("fe"), Ok(26));
        assert_eq!(parse_element(" 29 "), Ok(29));
        assert!(parse_element("0").is_err());
        assert!(parse_element("119").is_err());
        assert!(parse_element("Xx").is_err());
    }

    #[test]
    fn periodic_table_mcp_reports_the_clicked_element() {
        let mut w = PeriodicTableWindow::default();
        assert_eq!(w.apply_mcp(None).unwrap(), "no element selected");
        let text = w.apply_mcp(Some("Cu")).unwrap();
        assert!(text.starts_with("Cu — "), "{text}");
        assert!(text.contains("K   ") && text.contains("8979"), "{text}");
        assert_eq!(w.selected, Some(29));
        assert!(w.open);
    }

    #[test]
    fn ion_chamber_mcp_replaces_the_gas_mix_and_computes() {
        let mut w = IonChamberWindow::default();
        let a = crate::mcp::IonChamberArgs {
            gases: Some(vec![crate::mcp::GasArg {
                name: "argon".into(),
                frac: 0.5.into(),
            }]),
            energy: Some(9000.0.into()),
            length_cm: None,
            volts: None,
            sensitivity: None,
            with_compton: None,
            both_carriers: None,
        };
        let text = w.apply_mcp(&a).unwrap();
        assert!(text.starts_with("gases: argon 0.5;"), "{text}");
        assert!(text.contains("incident"), "{text}");
        assert!(matches!(w.result.get(&w.now()), Some(Ok(_))));
        let bad = crate::mcp::IonChamberArgs {
            gases: Some(vec![crate::mcp::GasArg {
                name: "neon".into(),
                frac: 1.0.into(),
            }]),
            energy: None,
            length_cm: None,
            volts: None,
            sensitivity: None,
            with_compton: None,
            both_carriers: None,
        };
        assert!(w.apply_mcp(&bad).unwrap_err().contains("unknown gas"));
        let gas = |frac: f64| crate::mcp::GasArg {
            name: "argon".into(),
            frac: frac.into(),
        };
        let twice = crate::mcp::IonChamberArgs {
            gases: Some(vec![gas(0.3), gas(0.7)]),
            ..bad
        };
        let why = w.apply_mcp(&twice).unwrap_err();
        assert_eq!(why, "gas argon is listed twice");
        let none = crate::mcp::IonChamberArgs {
            gases: None,
            ..twice
        };
        assert_eq!(w.apply_mcp(&none).unwrap(), text);
    }

    #[test]
    fn ke_convert_mcp_seeds_from_the_group_then_keeps_an_override() {
        let mut w = KeConvertWindow::default();
        let mut session = Session::default();
        let mut g = XasGroup::from_mu("pt", vec![1.0, 2.0], vec![0.1, 0.2]);
        g.e0 = Some(11564.3);
        session.add_group(g);
        let a = crate::mcp::KeConvertArgs {
            e0: None,
            energy: Some(11664.3.into()),
            k: Some(5.1232.into()),
        };
        let text = w.apply_mcp(&a, &session).unwrap();
        assert!(text.starts_with("E₀ = 11564.3 eV"), "{text}");
        assert!(text.contains("k = 5.1232 Å⁻¹"), "{text}");
        let b = crate::mcp::KeConvertArgs {
            e0: Some(8979.0.into()),
            energy: None,
            k: None,
        };
        let text = w.apply_mcp(&b, &session).unwrap();
        assert!(text.starts_with("E₀ = 8979 eV"), "{text}");
    }

    #[test]
    fn powder_weight_relation_holds() {
        // mass = absorbance·area/(μ/ρ): doubling the target absorbance doubles
        // the mass, and μ/ρ is positive for a real compound at an XAS energy.
        let db = XrayDb::new();
        let mass = |absorbance| powder_weight(&db, "Fe2O3", 7200.0, 1.0, absorbance).unwrap();
        let PowderWeight {
            mass_mg: m1,
            mu_mass: mu,
            ..
        } = mass(1.0);
        assert!(mu > 0.0, "μ/ρ should be positive");
        let m2 = mass(2.0).mass_mg;
        assert!(
            (m2 - 2.0 * m1).abs() < 1e-9 * m2.max(1.0),
            "mass should scale with absorbance"
        );
        // mass_mg = absorbance·area·1000/(μ/ρ)
        assert!((m1 - 1000.0 / mu).abs() < 1e-6, "mass formula");
    }
}
