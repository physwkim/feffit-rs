#!/usr/bin/env python
"""Reference values for the bounded lincombo_fit (XANES LCF) and its stderr.

The components are ref_lincombo.py's (the Cu foil's norm, a 5-point boxcar of
it and a copy shifted by +5 eV), every third point. A series of targets, two
of them with fractions outside 0..1, is fit with and without sum_to_one and
with and without Athena's 0..1 weight bounds (larch's minvals / maxvals,
started from Athena's equal weights 1/n), with each weight's stderr; -1 marks
a stderr lmfit does not give. Under sum_to_one the last weight's stderr is
propagated from lmfit's covariance directly, sqrt(sum(covar)): lmfit gets it
from the uncertainties package, whose numerical derivative steps 1.5e-8 times
each weight, below rounding for a weight near 0, where its value is noise.

lmfit is told to search on to 1e-15: at its own 1.5e-8 a weight whose best is
on its bound ends up to 2e-6 short of it, and the others as far off.

Writes crates/feffit/tests/data/ref_lincombo_bounded.txt.
"""
import os
from functools import partial

import numpy as np
from larch import Group
from larch.xafs.pre_edge import pre_edge
from larch.math import lincombo_fitting
from larch.math.lincombo_fitting import lincombo_fit

lmfit = lincombo_fitting.lmfit
lmfit.minimize = partial(lmfit.minimize, ftol=1e-15, xtol=1e-15, gtol=1e-15)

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


energy, mu = load_xmu(os.path.join(data, "cu.xmu"))
g = Group(energy=energy.copy(), mu=mu.copy())
pre_edge(g)
en, norm = g.energy, g.norm
comp0 = norm.copy()
comp1 = np.convolve(norm, np.ones(5) / 5.0, mode="same")
comp2 = np.interp(en, en + 5.0, norm)
extra = np.sin((en - en[0]) / (en[-1] - en[0]) * 7.0)

sel = slice(None, None, 3)
en = en[sel]
comps = [comp0[sel], comp1[sel], comp2[sel]]
extra = extra[sel]
labels = ["comp%d" % i for i in range(len(comps))]


def mkg(name, arr):
    gg = Group(energy=en.copy(), norm=arr.copy())
    gg.filename = name
    return gg


def row(f, name, vals):
    vals = np.atleast_1d(np.asarray(vals, dtype=float))
    f.write(name + " " + " ".join(repr(float(v)) for v in vals) + "\n")


def stderr(p):
    return -1.0 if p.stderr is None else float(p.stderr)


SERIES = [(0.7, 0.2, 0.1), (0.4, 0.4, 0.2), (0.1, 0.3, 0.6), (1.15, 0.05, -0.2), (-0.1, 0.5, 0.6)]
out = os.path.join(data, "ref_lincombo_bounded.txt")
with open(out, "w") as f:
    f.write("# lincombo_fit with and without sum_to_one and 0..1 bounds (larch, synthetic Cu-derived)\n")
    for lab, c in zip(labels, comps):
        row(f, lab, c)
    for t, fr in enumerate(SERIES):
        y = sum(w * c for w, c in zip(fr, comps)) + 0.02 * extra
        row(f, "target%d" % t, y)
        for unity in (True, False):
            for bounded in (True, False):
                n = len(comps)
                kw = dict(weights=[1.0 / n] * n, minvals=[0.0] * n, maxvals=[1.0] * n) if bounded else {}
                res = lincombo_fit(mkg("target", y), [mkg(l, c) for l, c in zip(labels, comps)],
                                   sum_to_one=unity, **kw)
                key = "t%d_%s_%s" % (t, "unity" if unity else "free", "bounded" if bounded else "open")
                row(f, key + ".weights", [res.weights[l] for l in labels])
                errs = [stderr(res.params[l]) for l in labels]
                if unity and res.result.covar is not None:
                    errs[-1] = float(np.sqrt(res.result.covar.sum()))
                row(f, key + ".stderr", errs)
                row(f, key + ".stats", [res.chisqr, res.redchi, res.rfactor, res.params["total"].value])
    y = 0.9 * comps[0] + 0.02 * extra
    row(f, "single", y)
    for unity in (True, False):
        for bounded in (True, False):
            kw = dict(weights=[1.0], minvals=[0.0], maxvals=[1.0]) if bounded else {}
            res = lincombo_fit(mkg("target", y), [mkg("comp0", comps[0])], sum_to_one=unity, **kw)
            key = "single_%s_%s" % ("unity" if unity else "free", "bounded" if bounded else "open")
            row(f, key + ".weights", [res.weights["comp0"]])
            row(f, key + ".stderr", [stderr(res.params["comp0"])])
print(f"wrote {out}")
