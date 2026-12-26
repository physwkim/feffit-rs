//! Physical constants and conversions of `larch/xafs/xafsutils.py`.

/// `k^2 * KTOE == energy(eV)`: `1e20 * hbar^2 / (2 * m_e * e)` with the
/// constants of CODATA 2018. The number in larch's comment is an older one.
pub const KTOE: f64 = 3.809_982_116_154_859_7;

/// `energy(eV) * ETOK == k^2`  (larch `xafsutils.ETOK = 1.0 / KTOE`).
pub const ETOK: f64 = 1.0 / KTOE;

/// Energy floor used in `_calc_chi` to step around the k=0 singularity
/// (`larch.xafs.feffdat.SMALL_ENERGY`).
pub const SMALL_ENERGY: f64 = 1.0e-6;

/// photo-electron wavenumber -> energy (eV).
#[inline]
pub fn ktoe(k: f64) -> f64 {
    k * k * KTOE
}

/// photo-electron energy (eV) -> wavenumber; NaN below 0.
#[inline]
pub fn etok(energy: f64) -> f64 {
    (energy * ETOK).sqrt()
}
