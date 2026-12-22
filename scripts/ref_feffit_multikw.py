#!/usr/bin/env python3
"""Reference generator for a multi-k-weight `feffit()` fit (Rust `feffit` crate).

Identical two-path Cu fit to `ref_feffit_fit.py` (same synthesized data, path
wiring, and starting variables) but with a *list-valued* k-weight
(`kweight=[1, 2, 3]`). larch builds the fit residual as the per-k-weight
residuals concatenated, so this exercises the Rust port's list-valued k-weight
path end to end: the residual length triples (ndata), but `n_independent` is
unchanged (it depends on the k/R ranges, not the number of k-weights).

Unbounded variables are used deliberately so lmfit's internal<->external
parameter transform is the identity and the fit reduces to a plain
scipy/MINPACK leastsq on the variables — matching the Rust `lm` port directly.

Run from the repo root with the project venv (xraylarch installed):
    .venv/bin/python scripts/ref_feffit_multikw.py
"""
import numpy as np
from lmfit import Parameters
from larch import Group
from larch.fitting import guess, param, param_group
from larch.xafs import feffpath, feffit_transform, feffit_dataset, feffit
from larch.xafs.feffdat import ff2chi

DATADIR = "crates/feffit/tests/data"
PATHFILES = ["feff0001.dat", "feff0002.dat"]

# "true" path parameters used to synthesize the data
TRUE_PARS = [
    dict(s02=0.90, e0=2.0, deltar=0.005, sigma2=0.0035),
    dict(s02=0.90, e0=2.0, deltar=0.012, sigma2=0.0055),
]

EPSILON_K = 0.001
KSTEP = 0.05
NPTS = 401

KWEIGHTS = [1, 2, 3]

# starting values for the five global fit variables (all unbounded)
VAR_INIT = dict(amp=0.80, del_e0=0.0, alpha=0.0, sig2_1=0.003, sig2_2=0.003)

# global constraint (expression) parameters — not used by any path, present only
# to exercise uncertainty propagation onto derived parameters
DERIVED = dict(alpha_x10="alpha*10")

# how each path's parameters map to the global variables / expressions
PATH_WIRING = [
    dict(s02="amp", e0="del_e0", deltar="alpha*reff", sigma2="sig2_1"),
    dict(s02="amp", e0="del_e0", deltar="alpha*reff", sigma2="sig2_2"),
]

TRANSFORM = dict(
    kmin=3.0, kmax=15.0, kweight=KWEIGHTS, dk=4.0, window="kaiser",
    rmin=1.4, rmax=3.0, dr=0.0, rwindow="hanning",
    nfft=2048, kstep=KSTEP, fitspace="r",
)


def synth_data():
    k = KSTEP * np.arange(NPTS)
    paths = [feffpath(f"{DATADIR}/{f}", **p) for f, p in zip(PATHFILES, TRUE_PARS)]
    g = ff2chi(paths, params=Parameters(), k=k)
    return k, g.chi


def run_fit(k, chi):
    trans = feffit_transform(**TRANSFORM)
    data = Group(k=k, chi=chi)
    paths = [feffpath(f"{DATADIR}/{f}", **w) for f, w in zip(PATHFILES, PATH_WIRING)]
    ds = feffit_dataset(data=data, paths=paths, transform=trans, epsilon_k=EPSILON_K)

    params = param_group(
        **{name: guess(val) for name, val in VAR_INIT.items()},
        **{name: param(expr) for name, expr in DERIVED.items()},
    )

    return feffit(params, ds)


def fmt(v):
    return repr(float(v))


def write_ref(k, chi, result):
    var_names = list(VAR_INIT.keys())
    lines = []
    lines.append(f"#fitspace {TRANSFORM['fitspace']}")
    # everything except kweight (which is list-valued -> its own line)
    for key in ("kmin", "kmax", "dk", "window",
                "rmin", "rmax", "dr", "rwindow", "nfft", "kstep"):
        lines.append(f"#transform {key} {TRANSFORM[key]}")
    lines.append("#kweights " + " ".join(str(int(kw)) for kw in KWEIGHTS))
    lines.append(f"#epsilon_k {fmt(EPSILON_K)}")
    for name, val in VAR_INIT.items():
        lines.append(f"#var {name} {fmt(val)}")
    # statistics
    lines.append(f"#nfev {int(result.nfev)}")
    lines.append(f"#nvarys {int(result.nvarys)}")
    lines.append(f"#nfree {int(result.nfree)}")
    lines.append(f"#ndata {int(result.ndata)}")
    lines.append(f"#n_idp {fmt(result.n_independent)}")
    lines.append(f"#chi_square {fmt(result.chi_square)}")
    lines.append(f"#chi2_reduced {fmt(result.chi2_reduced)}")
    lines.append(f"#rfactor {fmt(result.rfactor)}")
    lines.append(f"#aic {fmt(result.aic)}")
    lines.append(f"#bic {fmt(result.bic)}")
    # best-fit values + uncertainties (in declaration order)
    for name in var_names:
        par = result.params[name]
        std = par.stderr if par.stderr is not None else float("nan")
        lines.append(f"#best {name} {fmt(par.value)} {fmt(std)}")
    # derived (global constraint) parameters: value + propagated stderr
    for name in DERIVED:
        par = result.params[name]
        std = par.stderr if par.stderr is not None else float("nan")
        lines.append(f"#derived {name} {fmt(par.value)} {fmt(std)}")
    # path parameters: value + propagated stderr, per dataset/path. store_feffdat()
    # restores each path's own `reff` before reading `.value`.
    for di, dsi in enumerate(result.datasets):
        for pi, (label, path) in enumerate(dsi.paths.items()):
            path.store_feffdat()
            lines.append(f"#pathparam {di} {pi} degen {fmt(path.degen)} nan")
            for pname in ("s02", "e0", "ei", "deltar", "sigma2", "third", "fourth"):
                obj = path.params[path.pathpar_name(pname)]
                std = obj.stderr if obj.stderr is not None else float("nan")
                lines.append(
                    f"#pathparam {di} {pi} {pname} {fmt(obj.value)} {fmt(std)}"
                )
    # synthesized data so the Rust fit consumes byte-identical input
    lines.append("#begin data_k")
    lines.extend(fmt(v) for v in k)
    lines.append("#end")
    lines.append("#begin data_chi")
    lines.extend(fmt(v) for v in chi)
    lines.append("#end")

    with open(f"{DATADIR}/ref_feffit_multikw.txt", "w") as fh:
        fh.write("\n".join(lines) + "\n")
    print("wrote ref_feffit_multikw.txt")
    print(f"  kweights={KWEIGHTS} nfev={result.nfev} nvarys={result.nvarys} "
          f"ndata={result.ndata} n_idp={result.n_independent:.4f}")
    print(f"  chi_square={result.chi_square:.6g} reduced={result.chi2_reduced:.6g} "
          f"rfactor={result.rfactor:.6g} aic={result.aic:.4g} bic={result.bic:.4g}")
    for name in var_names:
        par = result.params[name]
        print(f"  {name:8s} = {par.value:.6g} +/- "
              f"{(par.stderr if par.stderr is not None else float('nan')):.4g}")


def main():
    k, chi = synth_data()
    write_ref(k, chi, run_fit(k, chi))


if __name__ == "__main__":
    main()
