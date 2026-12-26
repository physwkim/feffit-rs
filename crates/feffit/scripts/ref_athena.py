#!/usr/bin/env python
"""Reference Athena project for the `.prj` reader.

Writes the Cu foil mu(E) as a larch-made Athena project with two records (the
second labelled in Korean, with the first as its background standard), each
with its own background and FT settings, then
reduces each record the way Athena does: with the arguments Demeter's larch
templates (process/larch/normalize.tmpl, autobk.tmpl, fft.tmpl, Demeter
0.9.26) pass to larch, and dumps those and what they computed.

What Demeter does that larch's own read_athena does not: nnorm is bkg_nnorm - 1,
clamp words take the values of clamp.demeter_conf, nclamp is always 5, a
kaiser-bessel spline window with dk < 0.1 gets dk = 0.1 (Data/Mu.pm), the
background standard's k and chi go in as k_std and chi_std, and the FT
k-weight is the plot's, PLOT_KW, not fft_kw, which Data/Prj.pm drops.

Writes crates/feffit/tests/data/athena_larch.prj and ref_athena.txt.

Run from the repo root with the project venv:
    .venv/bin/python crates/feffit/scripts/ref_athena.py
"""
import os
import numpy as np
from larch import Group
from larch.io.athena_project import AthenaProject, parse_perlathena, _read_raw_athena
from larch.xafs import autobk, pre_edge, xftf

here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
data = os.path.join(here, "tests", "data")

DEMETER_CLAMPS = dict(none=0, slight=3, weak=6, medium=12, strong=24, rigid=96)
# Demeter's default plot k-weight (plot.demeter_conf), and the test's.
PLOT_KW = 2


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


energy, mu = load_xmu(os.path.join(data, "cu.xmu"))
prj = AthenaProject()
# Each record's settings differ from the other's and from larch's defaults; the
# second gives its clamps as words and the first as its background standard,
# and both a bkg_nclamp Athena ignores.
settings = (
    ("cu_foil", dict(bkg_rbkg=1.0, bkg_spl1=0.0, bkg_spl2=18.0, bkg_kw=2, bkg_dk=1,
                     bkg_clamp1=0, bkg_clamp2=12, bkg_nnorm=3, fft_kmin=2.0,
                     fft_kmax=14.0, fft_kw=2, fft_dk=1, fft_kwindow="hanning")),
    ("구리 호일", dict(bkg_rbkg=1.2, bkg_spl1=0.5, bkg_spl2=16.0, bkg_kw=1, bkg_dk=0,
                     bkg_clamp1="Slight", bkg_clamp2="Strong", bkg_nnorm=2,
                     fft_kmin=3.0, fft_kmax=12.0, fft_kw=3, fft_dk=2,
                     fft_kwindow="kaiser-bessel")),
)
for name, args in settings:
    g = Group(energy=energy.copy(), mu=mu.copy())
    pre_edge(g)
    prj.add_group(g)
    added = list(prj.groups.values())[-1]
    added.args.update({k: str(v) for k, v in args.items()})
    added.args["bkg_win"] = added.args["bkg_kwindow"] = "hanning"
    added.args["label"] = name
    added.args["bkg_nclamp"] = "3"
    keys = list(prj.groups)
    if len(keys) == 2:
        added.args["bkg_stan"] = keys[0]
prj_path = os.path.join(data, "athena_larch.prj")
prj.save(prj_path, use_gzip=True)


def clamp(v):
    return float(v) if not isinstance(v, str) else float(DEMETER_CLAMPS[v.lower()])


raw = parse_perlathena(_read_raw_athena(prj_path), prj_path)
out = os.path.join(data, "ref_athena.txt")
with open(out, "w") as f:
    f.write("# athena_larch.prj reduced as Demeter's larch templates do (larch)\n")
    done = {}
    for gname in raw.group_names:
        rec = getattr(raw, gname)
        b, t = rec.athena_params.bkg, rec.athena_params.fft
        e = rec.energy + float(getattr(b, "eshift", 0.0))
        g = Group()
        nnorm = int(b.nnorm) - 1
        pre_edge(e, rec.mu, group=g, e0=b.e0, pre1=b.pre1, pre2=b.pre2,
                 nnorm=nnorm, norm1=b.nor1, norm2=b.nor2)
        win = b.kwindow.lower()
        win = "kaiser" if win == "kaiser-bessel" else win
        dk = 0.1 if (win == "kaiser" and float(b.dk) < 0.1) else float(b.dk)
        c1, c2 = clamp(b.clamp1), clamp(b.clamp2)
        stan = done.get(str(getattr(b, "stan", "None")))
        std = dict(k_std=stan.k, chi_std=stan.chi) if stan is not None else {}
        autobk(e, rec.mu, group=g, e0=b.e0, edge_step=g.edge_step, rbkg=b.rbkg,
               kmin=b.spl1, kmax=b.spl2, kweight=b.kw, dk=dk, win=win, nclamp=5,
               clamp_lo=c1, clamp_hi=c2, **std)
        done[rec.athena_params.id] = g
        xftf(g.k, g.chi, group=g, kmin=t.kmin, kmax=t.kmax, dk=t.dk, dk2=t.dk,
             window=t.kwindow, kweight=PLOT_KW)
        f.write(f"group {rec.label}\n")
        f.write(f"bkg_stan {1.0 if stan is not None else 0.0!r}\n")
        f.write(f"npts {len(e)!r}\n")
        for key in ("e0", "pre1", "pre2", "nor1", "nor2", "rbkg", "spl1", "spl2", "kw"):
            f.write(f"bkg_{key} {float(getattr(b, key))!r}\n")
        f.write(f"bkg_nnorm {float(nnorm)!r}\n")
        f.write(f"bkg_dk {dk!r}\n")
        f.write(f"bkg_clamp1 {c1!r}\nbkg_clamp2 {c2!r}\nbkg_nclamp 5.0\n")
        for key in ("kmin", "kmax", "dk"):
            f.write(f"fft_{key} {float(getattr(t, key))!r}\n")
        f.write(f"ft_kweight {float(PLOT_KW)!r}\n")
        f.write(f"fft_kwindow {t.kwindow}\n")
        f.write(f"edge_step {float(g.edge_step)!r}\n")
        for k in (3.0, 6.0, 9.0, 12.0):
            i = int(np.argmin(abs(g.k - k)))
            f.write(f"chi {float(g.k[i])!r} {float(g.chi[i])!r}\n")
        for r in (1.5, 2.2, 3.0):
            i = int(np.argmin(abs(g.r - r)))
            f.write(f"chir_mag {float(g.r[i])!r} {float(g.chir_mag[i])!r}\n")
