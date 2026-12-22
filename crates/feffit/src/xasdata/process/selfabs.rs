//! Athena's self-absorption corrections of fluorescence data, as Demeter does
//! them (`Data/SelfAbsorption.pm`, the `process/larch/sa_*` templates, with the
//! Ifeffit Booth thin-sample template, and `Xray/FluorescenceEXAFS.pm` for the
//! Atoms algorithm): Fluo on normalized μ(E), and Booth, Tröger and Atoms on
//! χ(k).
//!
//! Cross sections come from the caller's [`XrayTables`]; Athena reads Elam's.

use super::ProcessError;
use crate::number;

/// Demeter's `$ETOK`, eV⁻¹Å⁻², the k² of one eV above the edge.
const ETOK: f64 = 0.262468292;
/// barns/amu to cm²/g, as Demeter divides.
const BARNS_PER_AMU: f64 = 1.6607143;
/// Xray::Absorption's 1 meV: a cross section asked at an edge energy is taken
/// 10 meV above it.
const AT_EDGE: f64 = 0.001;
/// Demeter's `absorption,thick_limit`, µm: Booth's thin-sample formula is used
/// while the depth below the surface the beam crosses is shorter.
pub const THICK_LIMIT: f64 = 90.0;

/// The X-ray tables a correction reads.
pub trait XrayTables {
    /// The total cross section of `element` at `energies`, barns/atom.
    fn cross_section(&self, element: &str, energies: &[f64]) -> Vec<f64>;
    /// The atomic weight of `element`, amu.
    fn atomic_weight(&self, element: &str) -> Option<f64>;
    /// The absorption edges of `element`, by IUPAC label (K, L1, …) with
    /// their energies, eV.
    fn edges(&self, element: &str) -> Vec<(String, f64)>;
    /// The emission lines of `element`, by Siegbahn label (Ka1, La1, …) with
    /// their energies, eV, and relative intensities.
    fn lines(&self, element: &str) -> Vec<(String, f64, f64)>;
}

/// The measured sample.
#[derive(Clone, Copy, Debug)]
pub struct Sample<'a> {
    /// Its stoichiometry: element symbols with their amounts.
    pub formula: &'a [(String, f64)],
    /// The absorbing element.
    pub absorber: &'a str,
    /// The absorption edge, K, L1, L2, L3 or an M edge.
    pub edge: &'a str,
    /// The incident and outgoing angles to the surface, degrees.
    pub angle_in: f64,
    pub angle_out: f64,
}

/// What the Atoms algorithm found.
#[derive(Clone, Debug, PartialEq)]
pub struct AtomsCorrection {
    /// The amplitude factor of self-absorption.
    pub amplitude: f64,
    /// The σ² corrections, Å²: of self-absorption, of normalizing to one edge
    /// step (McMaster) and of the energy response of a nitrogen I0 chamber.
    pub sigma2_self: f64,
    pub sigma2_norm: f64,
    pub sigma2_i0: f64,
    /// Their sum, which corrects χ(k).
    pub sigma2_net: f64,
    /// The corrected χ(k).
    pub chi: Vec<f64>,
}

/// What Fluo made: the corrected normalized μ(E) and its largest magnitude,
/// which Athena takes past 30 for an unstable correction.
#[derive(Clone, Debug, PartialEq)]
pub struct FluoCorrection {
    pub mu: Vec<f64>,
    pub largest: f64,
}

struct Tables<'a, T: XrayTables + ?Sized> {
    t: &'a T,
    sample: Sample<'a>,
    /// The energy of the absorber's edge, eV.
    edge: f64,
}

fn edge_energy<T: XrayTables + ?Sized>(t: &T, el: &str, edge: &str) -> Option<f64> {
    let mut edges = t.edges(el).into_iter();
    edges
        .find(|(l, _)| l.eq_ignore_ascii_case(edge))
        .map(|(_, e)| e)
}

fn sprintf6(v: f64) -> f64 {
    format!("{v:.6}").parse().unwrap_or(v)
}

impl<'a, T: XrayTables + ?Sized> Tables<'a, T> {
    fn of(t: &'a T, sample: Sample<'a>) -> Result<Self, ProcessError> {
        check(&sample)?;
        let (abs, edge) = (sample.absorber, sample.edge);
        let energy = edge_energy(t, abs, edge)
            .ok_or_else(|| ProcessError::Invalid(format!("{abs} has no edge '{edge}'")))?;
        Ok(Tables {
            t,
            sample,
            edge: energy,
        })
    }

    /// Xray::Absorption's `cross_section`, barns/atom.
    fn barns(&self, el: &str, energies: &[f64]) -> Vec<f64> {
        let edges = self.t.edges(el);
        let at: Vec<f64> = energies
            .iter()
            .map(
                |&e| match edges.iter().find(|(_, x)| (e - x).abs() < AT_EDGE) {
                    Some(_) => e + 10.0 * AT_EDGE,
                    None => e,
                },
            )
            .collect();
        self.t.cross_section(el, &at)
    }

    fn barn(&self, el: &str, e: f64) -> f64 {
        self.barns(el, &[e])[0]
    }

    /// Xray::Absorption's `get_energy` of another edge of the absorber: 0 for
    /// one it lacks.
    fn other_edge(&self, edge: &str) -> f64 {
        edge_energy(self.t, self.sample.absorber, edge).unwrap_or(0.0)
    }

    fn line(&self, el: &str, line: &str) -> Option<(f64, f64)> {
        self.t
            .lines(el)
            .into_iter()
            .find(|(l, ..)| l.eq_ignore_ascii_case(line))
            .map(|(_, e, i)| (e, i))
    }

    /// Xray::Absorption's weighted "Kalpha" or "Lalpha": Ka1's energy less
    /// each other α line's distance from it times that line's intensity.
    fn alpha(&self, el: &str, shell: char) -> Option<f64> {
        let (origin, _) = self.line(el, &format!("{shell}a1"))?;
        let mut sum = origin;
        for n in [2, 3] {
            if let Some((e, i)) = self.line(el, &format!("{shell}a{n}")) {
                sum -= (origin - e) * i;
            }
        }
        Some(sum)
    }

    /// `_efluo`: the dominant fluorescence line of the absorber's edge.
    fn efluo(&self) -> Result<(f64, &'static str), ProcessError> {
        let edge = self.sample.edge.to_ascii_lowercase();
        let line = match edge.as_str() {
            "k" => "Ka1",
            "l3" => "La1",
            "l2" => "Lb1",
            "l1" => "Lb3",
            e if e.starts_with('m') => "Ma",
            _ => "Ka1",
        };
        let (e, _) = self.line(self.sample.absorber, line).ok_or_else(|| {
            ProcessError::Invalid(format!("{} has no {line} line", self.sample.absorber))
        })?;
        Ok((e, line))
    }

    fn weight(&self, el: &str) -> Result<f64, ProcessError> {
        self.t
            .atomic_weight(el)
            .ok_or_else(|| ProcessError::Invalid(format!("no atomic weight for {el}")))
    }

    fn amu(&self) -> Result<f64, ProcessError> {
        self.sample
            .formula
            .iter()
            .map(|(el, n)| Ok(self.weight(el)? * n))
            .sum()
    }

    fn absorber_count(&self) -> f64 {
        self.sample
            .formula
            .iter()
            .filter(|(el, _)| el.eq_ignore_ascii_case(self.sample.absorber))
            .map(|(_, n)| n)
            .sum()
    }

    /// μ of the sample at `e`, cm²/g.
    fn mass_mu(&self, e: f64, amu: f64) -> f64 {
        let barns: f64 = self
            .sample
            .formula
            .iter()
            .map(|(el, n)| self.barn(el, e) * n)
            .sum();
        barns / amu / BARNS_PER_AMU
    }

    /// The sample's total μ and the absorber's part above its edge, cm²/g ×
    /// `density`, at each k above the tabulated edge (Booth and Tröger).
    fn mut_mua(&self, k: &[f64], density: f64) -> Result<(Vec<f64>, Vec<f64>), ProcessError> {
        let (abs, e_edge) = (self.sample.absorber, self.edge);
        let amu = self.amu()?;
        let below = self.barn(abs, e_edge - 200.0);
        let count = self.absorber_count();
        Ok(k.iter()
            .map(|&k| {
                let e = k * k / ETOK + e_edge + 0.1;
                let mut_ = density * self.mass_mu(e, amu);
                let mua = density * count * (self.barn(abs, e) - below) / amu / BARNS_PER_AMU;
                (mut_, mua)
            })
            .unzip())
    }

    fn ratio(&self) -> f64 {
        self.sample.angle_in.to_radians().sin() / self.sample.angle_out.to_radians().sin()
    }
}

/// A χ(k) correction needs a χ for every k.
/// `y`, named `what`, holds a value for each point of `x`, named `of`.
fn check_len(x: &[f64], of: &str, y: &[f64], what: &str) -> Result<(), ProcessError> {
    if x.len() != y.len() {
        return Err(ProcessError::Invalid(format!(
            "{what} has {} points, {of} has {}",
            y.len(),
            x.len()
        )));
    }
    Ok(())
}

/// Each point of `y`, at `x` named `of`, is a number; one that is not comes of
/// what `set_by` names.
fn check_finite(y: &[f64], x: &[f64], of: &str, set_by: &str) -> Result<(), ProcessError> {
    match y.iter().zip(x).find(|(y, _)| !y.is_finite()) {
        Some((_, x)) => Err(ProcessError::Invalid(format!(
            "no correction at {of} = {x} for this {set_by}"
        ))),
        None => Ok(()),
    }
}

fn check(sample: &Sample) -> Result<(), ProcessError> {
    for (name, angle) in [
        ("angle_in", sample.angle_in),
        ("angle_out", sample.angle_out),
    ] {
        number::require(
            (0.001..=179.999).contains(&angle),
            name,
            "a number of degrees between 0.001 and 179.999",
        )?;
    }
    for (_, n) in sample.formula {
        number::require(
            *n == 0.0 || (1e-12..=1e12).contains(n),
            "each amount in the formula",
            "0 or a number between 1e-12 and 1e12",
        )?;
    }
    if sample.formula.is_empty() {
        return Err(ProcessError::Invalid(
            "the formula holds no element".to_owned(),
        ));
    }
    if !sample
        .formula
        .iter()
        .any(|(el, n)| *n > 0.0 && el.eq_ignore_ascii_case(sample.absorber))
    {
        return Err(ProcessError::Invalid(format!(
            "the formula holds no {}",
            sample.absorber
        )));
    }
    Ok(())
}

/// Fluo, on the normalized μ(E) `norm` at `energy`: the group's E0, the start
/// of its normalization range `nor1` (relative to E0) and its energy shift
/// place the energy above the edge the absorber's cross section is read at.
pub fn fluo<T: XrayTables + ?Sized>(
    tables: &T,
    sample: Sample,
    energy: &[f64],
    norm: &[f64],
    e0: f64,
    nor1: f64,
    eshift: f64,
) -> Result<FluoCorrection, ProcessError> {
    let t = Tables::of(tables, sample)?;
    check_len(energy, "the energy", norm, "normalized μ(E)")?;
    number::size("e0", e0)?;
    number::size("nor1", nor1)?;
    number::size("eshift", eshift)?;
    let (efluo, _) = t.efluo()?;
    let abs = sample.absorber;
    let mut eplus = e0 + nor1 + eshift;
    if eplus < t.edge {
        eplus = t.edge + 10.0;
    }
    let (mut fluo_barns, mut plus_barns, mut absorber_plus) = (0.0, 0.0, 0.0);
    for (el, n) in sample.formula {
        fluo_barns += n * t.barn(el, efluo);
        if el.eq_ignore_ascii_case(abs) {
            absorber_plus = n * t.barn(el, eplus);
        } else {
            plus_barns += n * t.barn(el, eplus);
        }
    }
    if absorber_plus <= 0.0 {
        return Err(ProcessError::Invalid(format!(
            "no cross section of {abs} at {eplus} eV, which e0, nor1 and eshift set"
        )));
    }
    let mut mub = vec![0.0; energy.len()];
    for (el, n) in sample.formula {
        if !el.eq_ignore_ascii_case(abs) {
            for (m, s) in mub.iter_mut().zip(t.barns(el, energy)) {
                *m += s * n;
            }
        }
    }
    let beta = fluo_barns / absorber_plus;
    let gamma = plus_barns / absorber_plus;
    let ratio = t.ratio();
    let mu: Vec<f64> = norm
        .iter()
        .zip(&mub)
        .map(|(&nm, &b)| {
            let num = nm * (beta * ratio + b / absorber_plus);
            let den = (beta * ratio + gamma + 1.0) - nm;
            num / den
        })
        .collect();
    check_finite(
        &mu,
        energy,
        "energy",
        "formula, angle_in, angle_out, e0, nor1 and eshift",
    )?;
    let largest = mu.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    Ok(FluoCorrection { mu, largest })
}

/// Booth and Bridges, on χ(k), for a sample `thickness` µm thick of `density`
/// g/cm³; the thick-sample formula once the beam's path below the surface
/// reaches [`THICK_LIMIT`]. Also says whether that formula was used.
pub fn booth<T: XrayTables + ?Sized>(
    tables: &T,
    sample: Sample,
    k: &[f64],
    chi: &[f64],
    density: f64,
    thickness: f64,
) -> Result<(Vec<f64>, bool), ProcessError> {
    let t = Tables::of(tables, sample)?;
    check_len(k, "k", chi, "χ(k)")?;
    number::step("density", density)?;
    number::step("thickness", thickness)?;
    let (efluo, _) = t.efluo()?;
    let amu = t.amu()?;
    let muf = sprintf6(density * t.mass_mu(efluo, amu));
    if muf <= 0.0 {
        return Err(ProcessError::Invalid(format!(
            "no absorption of the fluorescence by the sample at a density of {density}"
        )));
    }
    let (mut_, mua) = t.mut_mua(k, density)?;
    let sin_in = sample.angle_in.to_radians().sin();
    let g = t.ratio();
    let thick = thickness / sin_in >= THICK_LIMIT;
    let cm = 1e-4 * thickness;
    let out: Vec<f64> = (0..k.len())
        .map(|i| {
            let alpha = mut_[i] + g * muf;
            let c = chi[i];
            if thick {
                let s = mua[i] / alpha;
                c / (1.0 - s * (c + 1.0))
            } else {
                let eta = cm * alpha / sin_in;
                let beta = mua[i] * eta * (-eta).exp();
                let gamma = -(-eta).exp_m1();
                let term1 = gamma * (alpha - mua[i] * (c + 1.0)) + beta;
                let term2 = 4.0 * alpha * beta * gamma * c;
                let root = (term1 * term1 + term2).sqrt();
                // One root of βx² + term1·x = αγc, in the form that does not
                // cancel: β is next to 0 for a strongly absorbing sample.
                if term1 > 0.0 {
                    2.0 * alpha * gamma * c / (term1 + root)
                } else {
                    (root - term1) / (2.0 * beta)
                }
            }
        })
        .collect();
    check_finite(
        &out,
        k,
        "k",
        "formula, angle_in, angle_out, density and thickness",
    )?;
    Ok((out, thick))
}

/// Tröger's correction of χ(k), for a thick sample.
pub fn troger<T: XrayTables + ?Sized>(
    tables: &T,
    sample: Sample,
    k: &[f64],
    chi: &[f64],
) -> Result<Vec<f64>, ProcessError> {
    let t = Tables::of(tables, sample)?;
    check_len(k, "k", chi, "χ(k)")?;
    let (efluo, _) = t.efluo()?;
    let amu = t.amu()?;
    let muf = sprintf6(t.mass_mu(efluo, amu));
    if muf <= 0.0 {
        return Err(ProcessError::Invalid(
            "no cross section of the sample at the fluorescence energy".to_owned(),
        ));
    }
    let (mut_, mua) = t.mut_mua(k, 1.0)?;
    let ratio = t.ratio();
    let out: Vec<f64> = (0..k.len())
        .map(|i| chi[i] / (1.0 - mua[i] / (mut_[i] + ratio * muf)))
        .collect();
    check_finite(&out, k, "k", "formula, angle_in and angle_out")?;
    Ok(out)
}

/// The intercept and slope of the least-squares line through `(x, y)`
/// (Statistics::Descriptive's `least_squares_fit`).
fn line_fit(x: &[f64], y: &[f64]) -> (f64, f64) {
    let n = x.len() as f64;
    let (sx, sy) = (x.iter().sum::<f64>(), y.iter().sum::<f64>());
    let sxx: f64 = x.iter().map(|v| v * v).sum();
    let sxy: f64 = x.iter().zip(y).map(|(a, b)| a * b).sum();
    let m = (n * sxy - sx * sy) / (n * sxx - sx * sx);
    ((sy - m * sx) / n, m)
}

/// `n` energies from `emin` in steps of `(emax − emin)/n`.
fn span(emin: f64, emax: f64, n: usize) -> Vec<f64> {
    let delta = (emax - emin) / n as f64;
    (0..n).map(|i| emin + delta * i as f64).collect()
}

/// ln of `sigma` against k² above `emin`: the intercept and slope.
fn k2_fit(energies: &[f64], sigma: &[f64], emin: f64) -> (f64, f64) {
    let k2: Vec<f64> = energies.iter().map(|e| ETOK * (e - emin)).collect();
    let ln: Vec<f64> = sigma.iter().map(|s| s.ln()).collect();
    line_fit(&k2, &ln)
}

impl<'a, T: XrayTables + ?Sized> Tables<'a, T> {
    /// Xray::Absorption's `next_energy`: the lowest edge above the absorber's
    /// of any of `elements`.
    fn next_energy(&self, elements: &[&str]) -> Option<f64> {
        elements
            .iter()
            .flat_map(|el| self.t.edges(el))
            .map(|(_, e)| e)
            .filter(|&e| e > self.edge)
            .min_by(f64::total_cmp)
    }

    fn post_range(&self, span_ev: f64, elements: &[&str]) -> (f64, f64) {
        let emin = self.edge;
        let emax = match self.next_energy(elements) {
            Some(en) => (en - 10.0).min(emin + span_ev),
            None => emin + span_ev,
        };
        (if emin >= emax { emax - 20.0 } else { emin }, emax)
    }

    /// `_mcmaster_pre_edge`: the line through the absorber's cross section
    /// below its edge.
    fn mcmaster_pre_edge(&self) -> (f64, f64) {
        let (el, edge) = (self.sample.absorber, self.sample.edge.to_ascii_lowercase());
        let emin = self.edge - 10.0;
        let next = match edge.as_str() {
            "k" => Some("l1"),
            "l1" => Some("l2"),
            "l2" => Some("l3"),
            "l3" => Some("m"),
            _ => None,
        };
        let ebelow = match next {
            Some(n) => {
                let b = self.other_edge(n) + 10.0;
                if emin - b > 100.0 { emin - 100.0 } else { b }
            }
            None => emin - 100.0,
        };
        let energies = span(ebelow, emin, 10);
        line_fit(&energies, &self.barns(el, &energies))
    }

    /// `mcmaster`: the σ² of normalizing to one edge step.
    fn mcmaster(&self) -> f64 {
        let (el, edge) = (self.sample.absorber, self.sample.edge.to_ascii_lowercase());
        let mut emin = self.edge + 10.0;
        let next = match edge.as_str() {
            "l1" => Some("k"),
            "l2" => Some("l1"),
            "l3" => Some("l2"),
            "m" => Some("l3"),
            _ => None,
        };
        let emax = match next {
            Some(n) => {
                let e = self.other_edge(n) - 10.0;
                if e - emin > 300.0 { emin + 300.0 } else { e }
            }
            None => emin + 300.0,
        };
        if emin >= emax {
            emin = emax - 20.0;
        }
        let (bpre, slope) = self.mcmaster_pre_edge();
        if bpre <= 0.0 {
            return 0.0;
        }
        let energies = span(emin, emax, 20);
        let sigma: Vec<f64> = self
            .barns(el, &energies)
            .iter()
            .zip(&energies)
            .map(|(s, e)| s - (bpre + e * slope))
            .collect();
        if sigma.iter().any(|&s| s <= 0.0) {
            return 0.0;
        }
        let (_, a1) = k2_fit(&energies, &sigma, emin);
        if a1 < 0.0 { -a1 / 2.0 } else { 0.0 }
    }

    /// `i_zero` for an I0 chamber of nitrogen, as Athena asks.
    fn i_zero(&self) -> f64 {
        let (emin, emax) = self.post_range(500.0, &["Ar", "N", "Kr"]);
        let energies = span(emin, emax, 20);
        let (_, a1) = k2_fit(&energies, &self.barns("N", &energies), emin);
        -a1 / 2.0
    }

    /// `self`: the amplitude and σ² of self-absorption.
    fn self_absorption(&self) -> Result<(f64, f64), ProcessError> {
        let (abs, edge) = (self.sample.absorber, self.sample.edge);
        let elements: Vec<&str> = self
            .sample
            .formula
            .iter()
            .map(|(e, _)| e.as_str())
            .collect();
        let (emin, emax) = self.post_range(800.0, &elements);
        let shell = edge.chars().next().map_or('K', |c| c.to_ascii_uppercase());
        let e_fluor = match shell {
            'M' => self.line(abs, "Ma").map(|(e, _)| e),
            s => self.alpha(abs, s),
        }
        .ok_or_else(|| ProcessError::Invalid(format!("{abs} has no {shell}α line")))?;
        let xmuf: f64 = self
            .sample
            .formula
            .iter()
            .map(|(el, n)| self.barn(el, e_fluor) * n)
            .sum();
        let energies = span(emin, emax, 20);
        let mut core = vec![0.0; energies.len()];
        let mut other = vec![0.0; energies.len()];
        for (el, n) in self.sample.formula {
            let into = if el.eq_ignore_ascii_case(abs) {
                &mut core
            } else {
                &mut other
            };
            for (v, s) in into.iter_mut().zip(self.barns(el, &energies)) {
                *v += n * s;
            }
        }
        let sigma: Vec<f64> = core
            .iter()
            .zip(&other)
            .map(|(c, o)| (xmuf + o + c) / (xmuf + o))
            .collect();
        let (a0, a1) = k2_fit(&energies, &sigma, emin);
        Ok((a0.exp(), -a1 / 2.0))
    }
}

/// The Atoms algorithm on χ(k): the amplitude of self-absorption and a σ²
/// that is the sum of the self-absorption, McMaster and I0 corrections, as
/// Atoms sums its net correction. (Demeter's self-absorption tool counts the
/// I0 correction twice and leaves the McMaster one out.)
pub fn atoms<T: XrayTables + ?Sized>(
    tables: &T,
    sample: Sample,
    k: &[f64],
    chi: &[f64],
) -> Result<AtomsCorrection, ProcessError> {
    let t = Tables::of(tables, sample)?;
    check_len(k, "k", chi, "χ(k)")?;
    let sigma2_norm = t.mcmaster();
    let sigma2_i0 = t.i_zero();
    let (amplitude, sigma2_self) = t.self_absorption()?;
    let sigma2_net = sigma2_self + sigma2_norm + sigma2_i0;
    let chi: Vec<f64> = k
        .iter()
        .zip(chi)
        .map(|(k, c)| amplitude * c * (sigma2_net * k * k).exp())
        .collect();
    check_finite(&chi, k, "k", "formula")?;
    Ok(AtomsCorrection {
        amplitude,
        sigma2_self,
        sigma2_norm,
        sigma2_i0,
        sigma2_net,
        chi,
    })
}
