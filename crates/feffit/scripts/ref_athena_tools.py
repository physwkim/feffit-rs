#!/usr/bin/env python
"""Reference values for Athena's processing tools, computed as Demeter 0.9.26
does them with larch: merge (Data/Process.pm, process/larch/merge*.tmpl),
alignment (Data/E0.pm, process/larch/align.tmpl, plain and smoothed, and
over a shorter range), the difference spectrum and
its area (Diff.pm, analysis/larch/diff_diff.tmpl, with Math::Spline's natural
spline), the log-ratio / phase-difference fit (LogRatio.pm with the
analysis/ifeffit/lr_fit.tmpl model: the larch template drops the log of the
amplitude ratio) and the self-absorption corrections (Data/SelfAbsorption.pm,
process/larch/sa_*.tmpl with the Ifeffit Booth thin-sample formula, and
Xray/FluorescenceEXAFS.pm, with the McMaster, I0 and self-absorption sigma^2
summed as Atoms.pm sums netsig), on xraydb's Elam tables, and the rebinning
of mu(E) onto Athena's three-region grid (Data/Process.pm rebin,
process/larch/rebin.tmpl, with Athena's default grid and 3-point box), and
the peak fit (PeakFit/Larch.pm, analysis/larch/peak_*.tmpl) with lmfit's
lineshapes called by name, as the Rust port calls them, and with its models'
limits on the values, and the white-line
position (Data/Mu.pm find_white_line, process/larch/find_wl.tmpl) and E0 set
at a fraction of the edge step or the second derivative's zero crossing
(Data/E0.pm).

The inputs are the Cu foil mu(E) and curves made from formulas, which the Rust
tests rebuild.

Writes crates/feffit/tests/data/ref_merge.txt, ref_align.txt, ref_diff.txt,
ref_logratio.txt, ref_selfabs.txt, ref_athena_rebin.txt, ref_peakfit.txt,
ref_whiteline.txt and ref_athena_e0.txt.

Run from the repo root with the project venv:
    .venv/bin/python crates/feffit/scripts/ref_athena_tools.py
"""
import os
import numpy as np
from lmfit import Minimizer, Parameters
from larch import Group
from larch.math import index_nearest, index_of, interp, savitzky_golay
from larch.xafs import autobk, find_e0, xftf, xftr

here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
data = os.path.join(here, "tests", "data")


def load_xmu(path):
    e, m = [], []
    with open(path) as f:
        for line in f:
            s = line.strip()
            if not s or s.startswith("#"):
                continue
            p = s.split()
            e.append(float(p[0]))
            m.append(float(p[1]))
    return np.array(e), np.array(m)


def row(f, name, values):
    f.write(name + " " + " ".join("%.15g" % v for v in np.atleast_1d(values)) + "\n")


def deriv(a):
    return np.gradient(a)


def minimize(resid, params):
    # larch's minimize(): lmfit's leastsq with nan_policy='omit'
    return Minimizer(resid, params, nan_policy="omit").leastsq()


energy, mu = load_xmu(os.path.join(data, "cu.xmu"))
n = len(energy)
idx = np.arange(n, dtype=float)

# ---------------------------------------------------------------- merge
MARGIN = 10  # merge,short_data_margin


def demeter_merge(scans, weights):
    """Data/Process.pm merge with exclude_short_data: the first scan is the
    standard, whose grid (trimmed to the common range) the others are
    interpolated onto."""
    nstd = len(scans[0][0])
    used = [0] + [i for i in range(1, len(scans)) if not nstd - len(scans[i][0]) > MARGIN]
    w = np.array([weights[i] for i in used], dtype=float)
    w = w / w.sum()
    lo = max(scans[i][0][0] for i in used)
    hi = min(scans[i][0][-1] for i in used)
    xs = scans[0][0]
    grid = xs[index_of(xs, lo):index_of(xs, hi)]
    yi = [interp(scans[i][0], scans[i][1], grid, fill_value=0.0) for i in used]
    total = np.zeros(len(grid))
    for wi, y in zip(w, yi):
        total = total + wi * y
    var = np.zeros(len(grid))
    for wi, y in zip(w, yi):
        var = var + wi * (y - total) ** 2
    nd = len(used)
    return used, grid, total, np.sqrt((var * nd) / (1 * (nd - 1)))


def mu_scans():
    s0 = (energy, mu)
    s1 = (energy[3:-4], mu[3:-4] + 0.004 * np.sin(0.7 * idx[: n - 7]))
    s2 = (energy + 0.37, mu + 0.003 * np.cos(1.3 * idx))
    s3 = (energy[:-25], mu[:-25])
    return [s0, s1, s2, s3]


def chi_scans():
    k = 0.05 * np.arange(301)
    c = np.sin(5.0 * k) * np.exp(-0.01 * k * k) * k
    m = len(k)
    i = np.arange(m, dtype=float)
    s0 = (k, c)
    s1 = (k[:-6], c[:-6] + 0.02 * np.sin(0.9 * i[: m - 6]))
    s2 = (k[2:] + 0.01, c[2:] + 0.015 * np.cos(0.4 * i[: m - 2]))
    return [s0, s1, s2]


with open(os.path.join(data, "ref_merge.txt"), "w") as f:
    f.write("# Demeter's merge (larch templates); inputs rebuilt by the test\n")
    for name, scans, weights in (
        ("mu_equal", mu_scans(), [1, 1, 1, 1]),
        ("chi_step", chi_scans(), [1.0, 0.8, 1.3]),
    ):
        used, grid, total, std = demeter_merge(scans, weights)
        row(f, name + ".used", used)
        row(f, name + ".x", grid)
        row(f, name + ".y", total)
        row(f, name + ".stddev", std)

# ---------------------------------------------------------------- align
dat_e = energy - 2.25
dat_mu = 0.83 * mu + 0.01 + 0.002 * np.sin(0.9 * idx)
e0_std = find_e0(energy, mu)
e0_dat = find_e0(dat_e, dat_mu)


def demeter_align(xs, ys, e0s, xd, yd, e0d, lo=-20, hi=50, smooth=False):
    """The template's range is fixed at -20..50; lo and hi move it, as the
    Rust port lets them. smooth is Athena's "smoothed deriv(E)" (e_smooth):
    savitzky_golay with smooth.sg_size 31 and sg_order 4 on both sides."""
    emin, emax = e0s + lo, e0s + hi
    i1, i2 = index_of(xs, emin), index_of(xs, emax)
    params = Parameters()
    params.add("esh", value=e0s - e0d, vary=True)
    params.add("scale", value=1, vary=True)

    def sg(a):
        return savitzky_golay(a, window_size=31, order=4) if smooth else a

    dstd = sg(deriv(ys) / deriv(xs))

    def resid(par):
        xmui = interp(xd + par["esh"].value, yd, xs, fill_value=0.0)
        return (dstd - par["scale"].value * sg(deriv(xmui) / deriv(xs)))[i1:i2]

    out = minimize(resid, params)
    return out.params["esh"].value, out.params["scale"].value, out.params["esh"].stderr


esh, scale, desh = demeter_align(energy, mu, e0_std, dat_e, dat_mu, e0_dat)
with open(os.path.join(data, "ref_align.txt"), "w") as f:
    f.write("# Demeter's align template (larch), Cu foil against a shifted copy\n")
    row(f, "e0_std", e0_std)
    row(f, "e0_dat", e0_dat)
    row(f, "esh", esh)
    row(f, "scale", scale)
    row(f, "delta_esh", desh)
    for name, kw in (("smooth", dict(smooth=True)), ("short", dict(hi=10, smooth=True))):
        esh, scale, desh = demeter_align(energy, mu, e0_std, dat_e, dat_mu, e0_dat, **kw)
        row(f, "esh_" + name, esh)
        row(f, "scale_" + name, scale)
        row(f, "delta_esh_" + name, desh)

# ---------------------------------------------------------------- difference


def f_std(e):
    return 0.5 + np.arctan((e - 8980.0) / 3.0) / np.pi + 0.10 * np.exp(-(((e - 8992.0) / 4.0) ** 2))


def f_dat(e):
    return 0.5 + np.arctan((e - 8980.5) / 3.0) / np.pi + 0.16 * np.exp(-(((e - 8993.0) / 4.0) ** 2))


def natural_spline(x, y):
    """Math::Derivative's seconddx with no end slopes (Math::Spline->new)."""
    m = len(x) - 1
    y2 = np.zeros(m + 1)
    u = np.zeros(m + 1)
    for i in range(1, m):
        sig = (x[i] - x[i - 1]) / (x[i + 1] - x[i - 1])
        p = sig * y2[i - 1] + 2.0
        y2[i] = (sig - 1.0) / p
        u[i] = (6.0 * ((y[i + 1] - y[i]) / (x[i + 1] - x[i]) - (y[i] - y[i - 1]) / (x[i] - x[i - 1]))
                / (x[i + 1] - x[i - 1]) - sig * u[i - 1]) / p
    y2[m] = 0.0
    for i in range(m - 1, -1, -1):
        y2[i] = y2[i] * y2[i + 1] + u[i]

    def evaluate(v):
        klo, khi = 0, m
        while khi - klo > 1:
            k = (khi + klo) // 2
            if x[k] > v:
                khi = k
            else:
                klo = k
        h = x[klo + 1] - x[klo]
        a = (x[klo + 1] - v) / h
        b = (v - x[klo]) / h
        return a * y[klo] + b * y[klo + 1] + ((a**3 - a) * y2[klo] + (b**3 - b) * y2[klo + 1]) * h * h / 6.0

    return evaluate


def romberg(f, lo, hi, steps=6, epsilon=1e-5):
    """Diff.pm _integrate."""
    h = hi - lo
    est = [[0.0] * (steps + 1) for _ in range(steps + 1)]
    est[0][0] = (h / 2) * (f(lo) + f(hi))
    for i in range(1, steps + 1):
        h /= 2
        s = 0.0
        for j in range(1, 2**i, 2):
            s += f(lo + j * h)
        est[i][0] = est[i - 1][0] / 2 + s * h
        for j in range(1, i + 1):
            est[i][j] = (est[i][j - 1] - est[i - 1][j - 1]) / (4**j - 1) + est[i][j - 1]
        if abs(est[i][i] - est[i - 1][i - 1]) <= epsilon:
            return est[i][i]
    return est[steps][steps]


xs = 8900.0 + 0.5 * np.arange(401)
xd = 8899.8 + 0.45 * np.arange(450)
with open(os.path.join(data, "ref_diff.txt"), "w") as f:
    f.write("# Demeter's difference spectrum (diff_diff.tmpl) and its area (Diff.pm)\n")
    for name, mult, invert in (("plain", 1.0, False), ("scaled_inverted", 0.9, True)):
        pre = -1.0 if invert else 1.0
        diff = pre * (interp(xd, f_dat(xd), xs) - mult * f_std(xs))
        area = romberg(natural_spline(xs, diff), 8980.0 - 20.0, 8980.0 + 30.0)
        row(f, name + ".diff", diff)
        row(f, name + ".area", area)

# ---------------------------------------------------------------- log-ratio
FT = dict(kmin=3.0, kmax=13.0, dk=1.0, window="hanning", kweight=2)
BFT = dict(rmin=1.5, rmax=2.9, dr=0.2, window="hanning")
std = Group(energy=energy, mu=mu)
autobk(std, rbkg=1.0, kweight=2)
dat = Group(k=std.k.copy(), chi=0.9 * std.chi * np.exp(-2 * 0.003 * std.k**2))
for g in (std, dat):
    xftf(g.k, g.chi, group=g, **FT)
    xftr(g.r, g.chir, group=g, with_phase=True, **BFT)

QMIN, QMAX, TWOPI = 4.0, 12.0, 0
i1, i2 = index_of(std.q, QMIN), index_of(std.q, QMAX)
q = std.q[i1:i2]
ratio = np.log(dat.chiq_mag[i1:i2] / std.chiq_mag[i1:i2])
pdiff = dat.chiq_pha[i1:i2] - std.chiq_pha[i1:i2]

pe = Parameters()
pe.add("pd0", value=1, vary=True)
pe.add("pd2", value=0, vary=True)
pe.add("pd4", value=0, vary=True)
even = minimize(lambda p: ratio - (p["pd0"].value - 2 * p["pd2"].value * q**2
                                   + (2 / 3) * p["pd4"].value * q**4), pe)
po = Parameters()
po.add("pd1", value=0, vary=True)
po.add("pd3", value=0, vary=True)
odd = minimize(lambda p: pdiff - (2 * p["pd1"].value * q - (4 / 3) * p["pd3"].value * q**3
                                  + TWOPI * 2 * np.pi), po)
with open(os.path.join(data, "ref_logratio.txt"), "w") as f:
    f.write("# Demeter's log-ratio / phase-difference fit (lr_fit.tmpl, Ifeffit model)\n")
    row(f, "q", std.q)
    row(f, "std.chiq_re", std.chiq_re)
    row(f, "std.chiq_im", std.chiq_im)
    row(f, "dat.chiq_re", dat.chiq_re)
    row(f, "dat.chiq_im", dat.chiq_im)
    row(f, "cumulants", [even.params["pd0"].value, odd.params["pd1"].value, even.params["pd2"].value,
                         odd.params["pd3"].value, even.params["pd4"].value])
    row(f, "errors", [even.params["pd0"].stderr, odd.params["pd1"].stderr, even.params["pd2"].stderr,
                      odd.params["pd3"].stderr, even.params["pd4"].stderr])

# ---------------------------------------------------------------- self-absorption
# Data/SelfAbsorption.pm and Xray/FluorescenceEXAFS.pm with xraydb's Elam
# tables in place of Xray::Absorption's.
import xraydb
from larch.xafs import pre_edge

D_ETOK = 0.262468292
AMU = 1.6607143
EPSILON = 0.001


def barns(el, energies):
    energies = np.atleast_1d(np.asarray(energies, dtype=float)).copy()
    for edge in xraydb.xray_edges(el).values():
        energies[np.abs(energies - edge.energy) < EPSILON] += 10 * EPSILON
    return xraydb.mu_elam(el, energies) * xraydb.atomic_mass(el) / 0.602214076


def get_edge(el, edge):
    for label, e in xraydb.xray_edges(el).items():
        if label.lower() == edge.lower():
            return e.energy
    return 0.0


def get_line(el, line):
    for label, ln in xraydb.xray_lines(el).items():
        if label.lower() == line.lower():
            return ln
    return None


def efluo(el, edge):
    line = {"k": "Ka1", "l3": "La1", "l2": "Lb1", "l1": "Lb3"}.get(edge.lower(), "Ma" if edge.lower().startswith("m") else "Ka1")
    return get_line(el, line).energy


def weighted_alpha(el, shell):
    origin = get_line(el, shell + "a1").energy
    total = origin
    for n in ("2", "3"):
        ln = get_line(el, shell + "a" + n)
        if ln is not None:
            total -= (origin - ln.energy) * ln.intensity
    return total


def next_energy(central, edge, elements):
    at = get_edge(central, edge)
    above = [e.energy for el in elements for e in xraydb.xray_edges(el).values() if e.energy > at]
    return min(above) if above else None


def lsq(x, y):
    n = len(x)
    sx, sy = sum(x), sum(y)
    sxx = sum(v * v for v in x)
    sxy = sum(a * b for a, b in zip(x, y))
    m = (n * sxy - sx * sy) / (n * sxx - sx * sx)
    return (sy - m * sx) / n, m


def sa_fluo(formula, absorber, edge, ain, aout, energy, norm, e0, nor1, eshift):
    ef = efluo(absorber, edge)
    eplus = e0 + nor1 + eshift
    enominal = get_edge(absorber, edge)
    if eplus < enominal:
        eplus = enominal + 10
    barns_fluo = barns_plus = mue_plus = 0.0
    for el, n in formula:
        barns_fluo += n * barns(el, ef)[0]
        if el.lower() == absorber.lower():
            mue_plus = n * barns(el, eplus)[0]
        else:
            barns_plus += n * barns(el, eplus)[0]
    mub = np.zeros(len(energy))
    for el, n in formula:
        if el.lower() != absorber.lower():
            mub += barns(el, energy + eshift) * n
    beta = barns_fluo / mue_plus
    gammaprime = barns_plus / mue_plus
    ratio = np.sin(np.pi * ain / 180) / np.sin(np.pi * aout / 180)
    num = norm * (beta * ratio + mub / mue_plus)
    den = (beta * ratio + gammaprime + 1) - norm
    return num / den


def mut_mua(formula, absorber, edge, k, density):
    amu = sum(xraydb.atomic_mass(el) * n for el, n in formula)
    count = sum(n for el, n in formula if el.lower() == absorber.lower())
    e_edge = get_edge(absorber, edge)
    below = barns(absorber, e_edge - 200)[0]
    mut, mua = [], []
    for kk in k:
        e = kk**2 / D_ETOK + e_edge + 0.1
        b = sum(barns(el, e)[0] * n for el, n in formula)
        mua.append(density * count * (barns(absorber, e)[0] - below) / amu / AMU)
        mut.append(density * b / amu / AMU)
    return np.array(mut), np.array(mua), amu


def sa_muf(formula, absorber, edge, density):
    amu = sum(xraydb.atomic_mass(el) * n for el, n in formula)
    b = sum(barns(el, efluo(absorber, edge))[0] * n for el, n in formula)
    return float("%.6f" % (density * b / amu / AMU))


def sa_booth(formula, absorber, edge, ain, aout, density, thickness, k, chi):
    muf = sa_muf(formula, absorber, edge, density)
    mut, mua, _ = mut_mua(formula, absorber, edge, k, density)
    g = np.sin(np.pi * ain / 180) / np.sin(np.pi * aout / 180)
    alpha = mut + g * muf
    eta = 1e-4 * thickness * alpha / np.sin(np.pi * ain / 180)
    beta = mua * eta * np.exp(-1 * eta)
    gamma = 1 - np.exp(-1 * eta)
    term1 = gamma * (alpha - mua * (chi + 1)) + beta
    term2 = 4 * alpha * beta * gamma * chi
    if thickness / np.sin(np.pi * ain / 180) < 90:
        return (-1 * term1 + np.sqrt(term1**2 + term2)) / (2 * beta), False
    s = mua / alpha
    return chi / (1 - s * (chi + 1)), True


def sa_troger(formula, absorber, edge, ain, aout, k, chi):
    muf = sa_muf(formula, absorber, edge, 1.0)
    mut, mua, _ = mut_mua(formula, absorber, edge, k, 1.0)
    ratio = np.sin(np.pi * ain / 180) / np.sin(np.pi * aout / 180)
    return chi / (1 - mua / (mut + ratio * muf))


def mcmaster(el, edge):
    edge = edge.lower()
    emin = get_edge(el, edge) + 10
    nxt = {"l1": "k", "l2": "l1", "l3": "l2", "m": "l3"}
    if edge in nxt:
        emax = get_edge(el, nxt[edge]) - 10
        emax = emin + 300 if (emax - emin) > 300 else emax
    else:
        emax = emin + 300
    if emin >= emax:
        emin = emax - 20
    # _mcmaster_pre_edge
    pmin = get_edge(el, edge) - 10
    below = {"k": "l1", "l1": "l2", "l2": "l3", "l3": "m"}
    if edge in below:
        ebelow = get_edge(el, below[edge]) + 10
        ebelow = pmin - 100 if (pmin - ebelow) > 100 else ebelow
    else:
        ebelow = pmin - 100
    pdelta = (pmin - ebelow) / 10
    pe = [ebelow + pdelta * i for i in range(10)]
    bpre, slope = lsq(pe, list(barns(el, pe)))
    delta = (emax - emin) / 20
    energy = [emin + delta * i for i in range(20)]
    if bpre <= 0:
        return 0
    sigma = [s - (bpre + e * slope) for s, e in zip(barns(el, energy), energy)]
    if any(s <= 0 for s in sigma):
        return 0
    a = lsq([D_ETOK * (e - emin) for e in energy], [np.log(s) for s in sigma])
    return -a[1] / 2 if a[1] < 0 else 0


def i_zero(central, edge):
    nitrogen, argon, krypton = 1.0, 0.0, 0.0  # {nitrogen => 1}, normalized
    emin = get_edge(central, edge)
    en = next_energy(central, edge, ["Ar", "N", "Kr"])
    emax = emin + 500 if en is None else min(en - 10, emin + 500)
    if emin >= emax:
        emin = emax - 20
    delta = (emax - emin) / 20
    energy = [emin + delta * i for i in range(20)]
    sigma = nitrogen * barns("N", energy) + argon * barns("Ar", energy) + krypton * barns("Kr", energy)
    a = lsq([D_ETOK * (e - emin) for e in energy], [np.log(s) for s in sigma])
    return -a[1] / 2


def self_abs(central, edge, formula):
    emin = get_edge(central, edge)
    en = next_energy(central, edge, [el for el, _ in formula])
    emax = emin + 800 if en is None else min(en - 10, emin + 800)
    if emin >= emax:
        emin = emax - 20
    shell = edge[0].upper()
    e_fluor = get_line(central, "Ma").energy if shell == "M" else weighted_alpha(central, shell)
    xmuf = sum(barns(el, e_fluor)[0] * n for el, n in formula)
    delta = (emax - emin) / 20
    energy = [emin + delta * i for i in range(20)]
    sigma = []
    for e in energy:
        core = sum(n * barns(el, e)[0] for el, n in formula if el.lower() == central.lower())
        other = sum(n * barns(el, e)[0] for el, n in formula if el.lower() != central.lower())
        sigma.append((xmuf + other + core) / (xmuf + other))
    a = lsq([D_ETOK * (e - emin) for e in energy], [np.log(s) for s in sigma])
    return np.exp(a[0]), -a[1] / 2


cu_grp = Group(energy=energy, mu=mu)
pre_edge(cu_grp, e0=8979.0, pre1=-150, pre2=-30, norm1=100, norm2=600, nnorm=2)
autobk(cu_grp, rbkg=1.0, kweight=2)
cuo = [("Cu", 1.0), ("O", 1.0)]
with open(os.path.join(data, "ref_selfabs.txt"), "w") as f:
    f.write("# Demeter's self-absorption corrections with xraydb's Elam tables\n")
    row(f, "norm", cu_grp.norm)
    row(f, "fluo", sa_fluo(cuo, "Cu", "K", 45, 45, energy, cu_grp.norm, 8979.0, 100.0, 0.0))
    row(f, "k", cu_grp.k)
    row(f, "chi", cu_grp.chi)
    thin, is_thick = sa_booth([("Cu", 1.0)], "Cu", "K", 49, 41, 8.94, 4.6, cu_grp.k, cu_grp.chi)
    assert not is_thick
    row(f, "booth_thin", thin)
    thick, is_thick = sa_booth(cuo, "Cu", "K", 45, 45, 6.31, 100000, cu_grp.k, cu_grp.chi)
    assert is_thick
    row(f, "booth_thick", thick)
    row(f, "troger", sa_troger(cuo, "Cu", "K", 45, 45, cu_grp.k, cu_grp.chi))
    mm, i0 = mcmaster("Cu", "K"), i_zero("Cu", "K")
    amp, ss = self_abs("Cu", "K", cuo)
    row(f, "atoms", [amp, ss, mm, i0])
    row(f, "atoms_chi", amp * cu_grp.chi * np.exp((ss + mm + i0) * cu_grp.k**2))


D_ETOK_DEMETER = 0.262468292  # Demeter::Constants $ETOK


def demeter_rebin(e, x, e0, emin=-30.0, emax=50.0, pre=10.0, xanes=0.5, exafs=0.05):
    first, last = e[0], e[-1]
    grid = []
    ee = first
    while ee < emin + e0:
        grid.append(ee)
        ee += pre
    ee = emin + e0
    while ee < emax + e0:
        grid.append(ee)
        ee += xanes
    ee = emax + e0
    kk = np.sqrt(emax * D_ETOK_DEMETER) if emax >= 0 else 0.0
    while ee < last:
        grid.append(ee)
        kk += exafs
        ee = kk**2 / D_ETOK_DEMETER + e0
    grid.append(last)
    grid = np.array(grid)
    # PDL conv1d with ones(3)/3; its wrapped end points are dropped
    smooth = np.convolve(x, np.ones(3) / 3, mode="same")[1:-1]
    out = interp(e[1:-1], smooth, grid, fill_value=0.0)
    return grid[1:-1], out[1:-1]


with open(os.path.join(data, "ref_athena_rebin.txt"), "w") as f:
    f.write("# Demeter's rebin (larch template) of the Cu foil about E0 8979 eV\n")
    grid, rebinned = demeter_rebin(energy, mu, 8979.0)
    row(f, "energy", grid)
    row(f, "mu", rebinned)


from lmfit import lineshapes as LS
from scipy.special import erf as sp_erf


def unit(shape, x, c, w, p):
    if shape == "atan":
        return np.arctan((x - c) / w) / np.pi + 0.5
    if shape == "erf":
        return sp_erf((x - c) / w) + 1
    if shape == "logistic":
        return LS.logistic(x, center=c, sigma=w)
    if shape == "gaussian":
        return LS.gaussian(x, center=c, sigma=w)
    if shape == "lorentzian":
        return LS.lorentzian(x, center=c, sigma=w)
    if shape == "voigt":
        return LS.voigt(x, center=c, sigma=w, gamma=p)
    if shape == "pvoigt":
        return LS.pvoigt(x, center=c, sigma=w, fraction=p)
    if shape == "pearson7":
        return LS.pearson7(x, center=c, sigma=w, expon=p)
    if shape == "students_t":
        return LS.students_t(x, center=c, sigma=w)
    raise ValueError(shape)


NPARAMS = {"voigt": 4, "pvoigt": 4, "pearson7": 4}


def limits(shape, i):
    """The min and max lmfit's own models give the parameter, and no width
    below 0 or exponent at 0.5 where they leave one free; Demeter gives none."""
    if i == 2:
        return 0, 100 if shape == "students_t" else np.inf
    if i == 3 and shape in NPARAMS:
        return {"voigt": (0, np.inf), "pvoigt": (0, 1),
                "pearson7": (np.nextafter(0.5, 1), 100)}[shape]
    return -np.inf, np.inf


# Each case: a step and a peak as (shape, true [a0..a3], start [a0..a3],
# fixed flags); the spectrum is their sum on a 0.5 eV grid with a small
# ripple, written out with the fit.
PEAK_CASES = [
    [("atan", [1.0, 8980.0, 1.5, 0.0], [1.0, 8980.0, 2.0, 0.0], [0, 1, 0, 1]),
     ("gaussian", [0.4, 8985.0, 1.2, 0.0], [0.3, 8984.0, 1.0, 0.0], [0, 0, 0, 1])],
    [("erf", [0.5, 8980.0, 2.0, 0.0], [0.45, 8981.0, 1.5, 0.0], [0, 0, 0, 1]),
     ("lorentzian", [0.4, 8985.0, 1.2, 0.0], [0.3, 8984.0, 1.0, 0.0], [0, 0, 0, 1])],
    [("logistic", [1.0, 8980.0, 1.0, 0.0], [0.9, 8981.0, 1.5, 0.0], [0, 0, 0, 1]),
     ("voigt", [0.4, 8985.0, 0.8, 0.6], [0.3, 8984.0, 1.0, 0.5], [0, 0, 0, 0])],
    [("atan", [1.0, 8980.0, 1.5, 0.0], [0.9, 8981.0, 2.0, 0.0], [0, 0, 0, 1]),
     ("pvoigt", [0.4, 8985.0, 1.2, 0.3], [0.3, 8984.0, 1.0, 0.5], [0, 0, 0, 0])],
    [("atan", [1.0, 8980.0, 1.5, 0.0], [1.0, 8980.0, 2.0, 0.0], [0, 1, 0, 1]),
     ("pearson7", [0.4, 8985.0, 1.2, 2.0], [0.3, 8984.0, 1.0, 1.5], [0, 0, 0, 0])],
    [("atan", [1.0, 8980.0, 1.5, 0.0], [1.0, 8980.0, 2.0, 0.0], [0, 1, 0, 1]),
     ("students_t", [0.4, 8985.0, 3.0, 0.0], [0.3, 8984.0, 2.0, 0.0], [0, 0, 0, 1])],
]


def demeter_peakfit(x, y, eps, case):
    params = Parameters()
    for n, (shape, true, a, fixed) in enumerate(case):
        for i in range(4):
            low, high = limits(shape, i)
            params.add("p%d_%d" % (n, i), value=a[i], vary=not fixed[i], min=low, max=high)

    def model(par):
        parts = []
        for n, (shape, true, a, fixed) in enumerate(case):
            v = [par["p%d_%d" % (n, i)].value for i in range(4)]
            parts.append(v[0] * unit(shape, x, v[1], v[2], v[3]))
        return parts

    def resid(par):
        return (y - sum(model(par))) / eps

    out = Minimizer(resid, params).leastsq()
    func = sum(model(out.params))
    r = (y - func) / eps
    return out, func, sum(r**2) / sum(func**2)


pk_e = np.arange(8940.0, 9040.0, 0.5)
pk_e0 = 8979.0
i1 = np.searchsorted(pk_e, pk_e0 - 20, side="right")
i2 = np.searchsorted(pk_e, pk_e0 + 30, side="right")
with open(os.path.join(data, "ref_peakfit.txt"), "w") as f:
    f.write("# Demeter's peak fit (larch templates, lmfit leastsq) with lmfit's limits, of made spectra, E0 8979, -20..30 eV\n")
    row(f, "energy", pk_e)
    # The last case again, weighted by a stddev as a group's.
    pk_eps = 0.01 * (1.0 + 0.5 * np.sin(pk_e / 3.0))
    row(f, "stddev", pk_eps)
    for c, case in enumerate(PEAK_CASES + [PEAK_CASES[0]]):
        y = 0.005 * np.sin(pk_e / 2.7)
        for shape, true, a, fixed in case:
            y = y + true[0] * unit(shape, pk_e, true[1], true[2], true[3])
        eps = pk_eps[i1:i2] if c == len(PEAK_CASES) else np.ones(i2 - i1)
        out, func, rfac = demeter_peakfit(pk_e[i1:i2], y[i1:i2], eps, case)
        vals, errs = [], []
        for n, (shape, true, a, fixed) in enumerate(case):
            for i in range(4):
                p = out.params["p%d_%d" % (n, i)]
                vals.append(p.value)
                errs.append(p.stderr if (p.vary and p.stderr is not None) else -1.0)
        row(f, "case%d_y" % c, y)
        row(f, "case%d_values" % c, vals)
        row(f, "case%d_errors" % c, errs)
        row(f, "case%d_stats" % c, [out.chisqr, out.redchi, rfac, out.ndata, out.nvarys])
        row(f, "case%d_model" % c, func)

# ---------------------------------------------------------------- white line


def demeter_white_line(e, m, flat, e0, margin=6, grid=0.02):
    """Data/Mu.pm find_white_line with process/larch/find_wl.tmpl, returning
    the grid point of the maximum (Demeter's en + grid*(index - 1) took the
    index 1-based, from Ifeffit)."""
    i = int(np.argmax(e > e0))
    prev = m[i]
    i += 1
    iwl = None
    for j in range(i, len(m)):
        if m[j] < prev:
            iwl = j - 1
            break
        prev = m[j]
    en, ex = e[iwl - margin], e[iwl + margin]
    arr = np.linspace(en, ex, 1 + int((ex - en) / grid))
    on = interp(e, flat, arr, fill_value=0.0)
    return arr[index_nearest(on, max(on))]


wl_e = 6500.0 + np.cumsum(np.where(np.arange(400) < 150, 0.7, 0.35))
wl_mu = (
    0.6 + 0.0004 * (wl_e - 6500) + (0.5 + np.arctan((wl_e - 6553.0) / 1.5) / np.pi)
    + 0.55 * np.exp(-(((wl_e - 6559.3) / 2.4) ** 2)) + 0.003 * np.sin(wl_e / 1.3)
)
with open(os.path.join(data, "ref_whiteline.txt"), "w") as f:
    f.write("# Demeter's find_white_line (larch template) on the Cu foil and a made white line\n")
    for name, e, m in (("cu", energy, mu), ("peak", wl_e, wl_mu)):
        g = Group()
        pre_edge(e, m, group=g)
        row(f, name + ".energy", e)
        row(f, name + ".mu", m)
        row(f, name + ".flat", g.flat)
        row(f, name + ".e0", g.e0)
        row(f, name + ".wl", demeter_white_line(e, m, g.flat, g.e0))

# ---------------------------------------------------------------- E0


def demeter_e0_fraction(e, m, e0, fraction):
    """Data/E0.pm e0_fraction: normalize with E0 fixed, take where
    mu - pre_edge first reaches the fraction of the edge step, and repeat."""
    if not fraction or fraction <= 0:
        fraction = 0.5
    fraction = min(fraction, 1.0)
    prior, count, efrac = 0.0, 1, 0.0
    while abs(e0 - prior) > 1e-3:
        prior = e0
        g = Group()
        pre_edge(e, m, group=g, e0=e0)
        fracstep = fraction * g.edge_step
        y = m - g.pre_edge
        i = int(np.argmax(y >= fracstep))
        assert i > 0 and y[i] >= fracstep
        efrac = e[i - 1] + (fracstep - y[i - 1]) / (y[i] - y[i - 1]) * (e[i] - e[i - 1])
        e0 = efrac
        count += 1
        if count > 5:
            return efrac
    return efrac


def demeter_e0_zero(e, m, e0):
    """Data/E0.pm e0_zero_crossing on process/larch/deriv.tmpl's sec."""
    der = deriv(m) / deriv(e)
    sec = deriv(der) / deriv(e)
    at = int(np.sum(e <= e0))
    for i in range(1, len(e)):
        if sec[at + i] / sec[at] < 0:
            above, below = at + i, at + i - 1
            break
        if sec[at - i] / sec[at] < 0:
            above, below = at - i + 1, at - i
            break
    return e[below] - sec[below] / (sec[above] - sec[below]) * (e[above] - e[below])


with open(os.path.join(data, "ref_athena_e0.txt"), "w") as f:
    f.write("# Demeter's e0_fraction and e0_zero_crossing (larch) on the Cu foil and a made white line\n")
    for name, e, m in (("cu", energy, mu), ("peak", wl_e, wl_mu)):
        g = Group()
        pre_edge(e, m, group=g)
        row(f, name + ".e0", g.e0)
        for frac in (0.5, 0.3, 1.0):
            row(f, "%s.fraction.%g" % (name, frac), demeter_e0_fraction(e, m, g.e0, frac))
        row(f, name + ".zero", demeter_e0_zero(e, m, g.e0))
