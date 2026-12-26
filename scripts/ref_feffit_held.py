#!/usr/bin/env python3
"""Reference generator for fits of a shell that is not there.

The data are the first shell of Cu, with a second whose amplitude is negative or
0 and with noise; the fit gives the second one an amplitude `amp2` of at least 0
and, but for `none`, values of its own. `amp2` then ends on its min in most
fits, where those values change nothing.

A line is one fit: the data, the values of the second shell's own, the max of
`amp2`, the R factor, and for each variable its value and two uncertainties.
The value and the first uncertainty are those of the least misfit, to which the
fit is continued: a second shell that follows the noise has a long flat valley
of `amp2`, and where larch's own tolerance ends the fit there, that uncertainty
is up to 57 % off. The second uncertainty is that of a fit from larch's own end
with the second shell's own values fixed, scaled to the points and variables of
the first. `-` is an uncertainty that larch does not give, or takes from the
rounding of the residual: twice lmfit's step then changes it another way. It is
also that of a least misfit with `amp2` on its min, where the second shell's own
values run off.

The noise is a sine or a sum of 12 numbers of a linear congruential generator,
so that the test makes the same data.

Run from the repo root with the project venv (xraylarch installed):
    .venv/bin/python scripts/ref_feffit_held.py
"""
import warnings
from concurrent.futures import ProcessPoolExecutor

import numpy as np
from lmfit import Parameters
from larch import Group
from larch.fitting import guess, param, param_group
from larch.xafs import feffpath, feffit_transform, feffit_dataset, feffit
from larch.xafs.feffdat import ff2chi
from larch.xafs.feffit import _feffit_resid

DATADIR = "crates/feffit/tests/data"
K = 0.05 * np.arange(320)
SHELL = dict(amp=0.8, e=0.0, dr=0.0, ss=0.004)
AMPLITUDES = [-0.3, -0.1, -0.01]
RUNS = 7


def paths(first, second):
    return [
        feffpath(f"{DATADIR}/feff0001.dat", degen=12, **first),
        feffpath(f"{DATADIR}/feff0002.dat", degen=6, **second),
    ]


def shells(amp2):
    first = dict(s02=0.9, e0=1.0, deltar=0.01, sigma2=0.005)
    second = dict(s02=amp2, e0=1.0, deltar=0.01, sigma2=0.007)
    return ff2chi(paths(first, second), params=Parameters(), k=K).chi


def normal(seed):
    """Sums of 12 numbers from 0 to 1, less 6."""
    while True:
        total = 0.0
        for _ in range(12):
            seed = (seed * 6364136223846793005 + 1442695040888963407) % 2**64
            total += (seed >> 11) / 2**53
        yield total - 6.0


def fits():
    for amp2 in AMPLITUDES:
        chi = shells(amp2) + 1e-3 * np.sin(1.7 * np.arange(len(K)))
        for own in ("none", "e2", "dr2", "ss2", "c32", "c42", "ei2"):
            for most in (np.inf, 1.0):
                yield f"{amp2}", chi, own, most
    noise = normal(12345)
    for run in range(RUNS):
        chi = shells(0.0) + [1e-3 * next(noise) for _ in K]
        for own in ("ss2", "c42", "ss2+c42"):
            for most in (np.inf, 1.0):
                yield f"noise{run}", chi, own, most


def rounds(result, dataset):
    """Whether a column of larch's Jacobian at the end is mostly rounding."""
    params = result.params.copy()
    names = [name for name, par in params.items() if par.vary]
    at = [params[name].setup_bounds() for name in names]

    def residual(j, by):
        for i, (name, u) in enumerate(zip(names, at)):
            params[name].value = params[name].from_internal(u + by * (i == j))
        return _feffit_resid(params, datasets=[dataset])

    here = residual(0, 0.0)
    for j, u in enumerate(at):
        h = 1e-5 * (abs(u) or 1.0)
        ways = [residual(j, by) - here for by in (h, 2 * h)]
        once, twice = [way / np.linalg.norm(way) for way in ways]
        if not np.linalg.norm(once - twice) < 0.05:
            return True
    return False


def fit(of):
    data, chi, own, most = of
    own = [] if own == "none" else own.split("+")
    start = {name: guess(value) for name, value in SHELL.items()}
    start |= {name: guess(0.005 if name == "ss2" else 0.0) for name in own}
    start["amp2"] = guess(0.5, min=0.0, max=most)
    second = {
        key: name if name in own else other
        for key, name, other in [
            ("e0", "e2", "e"),
            ("deltar", "dr2", "dr"),
            ("sigma2", "ss2", "ss"),
            ("third", "c32", 0.0),
            ("fourth", "c42", 0.0),
            ("ei", "ei2", 0.0),
        ]
    }
    transform = feffit_transform(
        kmin=3, kmax=14, kweight=2, dk=1, window="hanning", rmin=1.4, rmax=3.6,
        nfft=2048, kstep=0.05, fitspace="r",
    )
    dataset = feffit_dataset(
        data=Group(k=K, chi=chi),
        paths=paths(dict(s02="amp", e0="e", deltar="dr", sigma2="ss"), dict(s02="amp2", **second)),
        transform=transform,
        epsilon_k=1e-3,
    )
    found = feffit(param_group(**start), dataset)

    def there(result, fixed=()):
        at = {name: float(result.params[name].value) for name in start}
        of = {name: guess(value) for name, value in at.items()}
        of |= {name: param(at[name], vary=False) for name in fixed}
        of["amp2"] = guess(at["amp2"], min=0.0, max=most)
        return param_group(**of)

    beside = feffit(there(found, own), dataset)
    least, runs_off = found, False
    try:
        for _ in range(3):
            least = feffit(there(least), dataset, tol=1e-13)
    except ValueError:
        runs_off = True
    count = found.n_independent - found.nvarys
    scale = np.sqrt((count + len(own)) / count)

    def told(result, name, by=1.0):
        error = result.params[name].stderr
        return "-" if error is None else f"{by * float(error):.6e}"

    rounded = runs_off or rounds(least, dataset), rounds(beside, dataset)
    line = [data, "+".join(own) or "none", f"{most}", f"{float(found.rfactor):.6e}"]
    for name in start:
        both = told(least, name), "-" if name in own else told(beside, name, scale)
        both = ["-" if of_rounding else error for error, of_rounding in zip(both, rounded)]
        line += [name, f"{float(least.params[name].value):.10e}", *both]
    return " ".join(line)


def main():
    warnings.filterwarnings("ignore")
    with ProcessPoolExecutor() as pool:
        lines = list(pool.map(fit, fits()))
    with open(f"{DATADIR}/ref_feffit_held.txt", "w") as f:
        f.write("\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
