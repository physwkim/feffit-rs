#!/usr/bin/env python
"""Reference values for the one rule of linear interpolation, numpy's.

Dumps np.interp over generated curves: even, uneven, rounded and k grids, with
points at one x, missing (nan) and infinite values, and queries on the points,
one bit either side of them, between them and beyond the ends. Each case is
four lines: x, y, queries, values.

Left out: a nan query of a curve of one point, where np.interp gives that
point's value and feffit gives nan, as both do for any longer curve.

Writes crates/feffit/tests/data/ref_interp.txt.

Run from the repo root with the project venv:
    .venv/bin/python crates/feffit/scripts/ref_interp.py
"""
import os
import numpy as np

here = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
out = os.path.join(here, "tests", "data", "ref_interp.txt")
rng = np.random.default_rng(1)


def grid(kind, n):
    step = rng.uniform(0.05, 6, n)
    if kind == 0:
        return 8900 + np.arange(n) * step[0]
    if kind == 1:
        return 7000 + np.cumsum(step)
    if kind == 2:
        return np.arange(n) * 0.05
    x = np.round(8900 + np.cumsum(step), 2)
    if kind == 3:
        return x
    return np.repeat(x, rng.integers(1, 4, n))[:n]


with open(out, "w") as f:
    for case in range(50):
        n = [1, 2, 3, 5, 12][case // 5 % 5]
        x = grid(case % 5, n)
        y = np.round(np.sin(np.arange(n) * 0.7) + rng.normal(0, 0.1, n), 6)
        if case >= 25:
            y[rng.random(n) < 0.2] = np.nan
            y[rng.random(n) < 0.1] = np.inf
        q = np.concatenate([
            x, np.nextafter(x, np.inf), np.nextafter(x, -np.inf),
            np.round(rng.uniform(x[0], x[-1], n), 3), [x[0] - 1, x[-1] + 1],
            [np.nan] if n > 1 else [],
        ])
        for row in (x, y, q, np.interp(q, x, y)):
            f.write(" ".join(repr(float(v)) for v in row) + "\n")
