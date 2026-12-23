//! Linear least squares of values with a range.

use nalgebra::{DMatrix, DVector};

use super::Bounds;
use crate::xasproc::mathutils::lstsq;

/// The ways `n` values go, of length 1 and at right angles: each its own or,
/// for `whole`, those that leave their sum as it is.
pub(crate) fn ways(n: usize, whole: bool) -> DMatrix<f64> {
    if !whole {
        return DMatrix::identity(n, n);
    }
    DMatrix::from_fn(n, n - 1, |i, j| {
        let k = (j + 1) as f64;
        let part = match i {
            i if i <= j => 1.0,
            i if i == j + 1 => -k,
            _ => 0.0,
        };
        part / (k * (k + 1.0)).sqrt()
    })
}

/// The least misfit of `a w` to `y` with every one of `w` in its `bounds` and, for
/// `whole`, their sum 1.
pub(crate) struct Linear {
    pub a: DMatrix<f64>,
    pub y: DVector<f64>,
    pub bounds: Vec<Bounds>,
    pub whole: bool,
}

impl Linear {
    /// The part of the columns that is only their rounding.
    pub(crate) const ROUNDING: f64 = 1e-12;

    /// The values, from `w` by the active-set method, and their misfit.
    ///
    /// The problem is convex: where no value on a bound lowers the misfit by
    /// leaving it, the misfit is the least there is. Each round lowers it, so
    /// no set of values on bounds comes twice.
    pub(crate) fn solve(&self, mut w: DVector<f64>) -> (DVector<f64>, f64) {
        let mut free: Vec<usize> = (0..w.len()).collect();
        self.settle(&mut w, &mut free);
        let mut misfit = self.misfit(&w);
        while let Some(next) = self.released(&w, &free, misfit) {
            (w, free, misfit) = next;
        }
        (w, misfit)
    }

    fn misfit(&self, w: &DVector<f64>) -> f64 {
        (&self.a * w - &self.y).norm()
    }

    /// Take the `free` values to their least misfit, leaving on its bound, and
    /// out of `free`, each that meets one on the way.
    fn settle(&self, w: &mut DVector<f64>, free: &mut Vec<usize>) {
        loop {
            let ways = ways(free.len(), self.whole);
            let a = self.a.select_columns(&*free) * &ways;
            let rounding = Self::ROUNDING * self.a.norm() / a.norm();
            let step = ways * lstsq(&a, &(&self.y - &self.a * &*w), Some(rounding)).x;
            let part = |k: usize| {
                let end = match step[k] {
                    s if s < 0.0 => self.bounds[free[k]].min,
                    s if s > 0.0 => self.bounds[free[k]].max,
                    _ => return f64::INFINITY,
                };
                (end - w[free[k]]) / step[k]
            };
            let first = (0..free.len()).min_by(|&i, &j| part(i).total_cmp(&part(j)));
            let first = first.map(|k| (k, part(k))).filter(|f| f.1 < 1.0);
            let by = first.map_or(1.0, |f| f.1);
            for (&i, s) in free.iter().zip(&step) {
                w[i] = (w[i] + by * s).clamp(self.bounds[i].min, self.bounds[i].max);
            }
            let Some((k, _)) = first else { return };
            let i = free.remove(k);
            w[i] = if step[k] < 0.0 {
                self.bounds[i].min
            } else {
                self.bounds[i].max
            };
        }
    }

    /// The values, those free and their misfit after one now on its bound was
    /// let go, if that lowers the `misfit`.
    fn released(
        &self,
        w: &DVector<f64>,
        free: &[usize],
        misfit: f64,
    ) -> Option<(DVector<f64>, Vec<usize>, f64)> {
        let slopes = self.a.tr_mul(&(&self.a * w - &self.y));
        let level = if self.whole {
            free.iter().map(|&i| slopes[i]).sum::<f64>() / free.len() as f64
        } else {
            0.0
        };
        let mut inward: Vec<(f64, usize)> = (0..w.len())
            .filter(|i| !free.contains(i))
            .map(|i| match slopes[i] - level {
                s if w[i] == self.bounds[i].min => (-s, i),
                s => (s, i),
            })
            .filter(|&(gain, _)| gain > 0.0)
            .collect();
        inward.sort_by(|a, b| b.0.total_cmp(&a.0));
        inward.into_iter().find_map(|(_, i)| {
            let (mut w, mut free) = (w.clone(), free.to_vec());
            free.push(i);
            self.settle(&mut w, &mut free);
            let less = self.misfit(&w);
            (less < misfit).then_some((w, free, less))
        })
    }
}
