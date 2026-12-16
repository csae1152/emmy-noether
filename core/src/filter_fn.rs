//! Filter-function model for pure dephasing of an idle qubit under DD.
//!
//! Conventions (Cywinski et al., PRB 77, 174509 (2008)):
//!
//! ```text
//! chi = (1/pi) * integral_0^inf S(w) F(w T) / w^2 dw
//! F(u) = |1 + (-1)^(n+1) e^{iu} + 2 sum_j (-1)^j e^{i u s_j}|^2,  s_j = t_j / T
//! ```
//!
//! for n instantaneous pi pulses at relative positions 0 < s_1 < ... < s_n < 1.
//!
//! # Scaling law (why this is fast enough for a compiler)
//!
//! For a power-law spectrum S(w) = A / w^beta, substituting u = w T gives
//!
//! ```text
//! chi(T) = A T^(1+beta) / pi * integral_0^inf u^-(2+beta) F(u) du = A T^(1+beta) G(s, beta)
//! ```
//!
//! so the expensive integral `G` depends only on the *shape* of the sequence
//! and on beta, never on the idle window. Normalising A by a Ramsey measurement
//! (chi = 1 at T = T2*) gives
//!
//! ```text
//! chi(T) = (T / T2*)^(1+beta) * G(s, beta) / G(ramsey, beta)
//! ```
//!
//! Limitations: ideal instantaneous pulses, Gaussian classical noise, a single
//! power law without infrared/ultraviolet cut-offs, valid for 0 <= beta < 1.

use std::f64::consts::PI;

/// Filter function F(u) for relative pulse positions `s` (all in (0, 1)).
pub fn filter_value(u: f64, s: &[f64]) -> f64 {
    let n = s.len();
    let sign_end = if n % 2 == 0 { -1.0 } else { 1.0 }; // (-1)^(n+1)
    let mut re = 1.0 + sign_end * u.cos();
    let mut im = sign_end * u.sin();
    for (j, &sj) in s.iter().enumerate() {
        let sign = if (j + 1) % 2 == 0 { 2.0 } else { -2.0 }; // 2 (-1)^j, j 1-based
        re += sign * (u * sj).cos();
        im += sign * (u * sj).sin();
    }
    re * re + im * im
}

/// Shape integral G(s, beta) = (1/pi) * integral_0^inf u^-(2+beta) F(u) du.
///
/// Numerics: logarithmic grid on (u_min, 1] for the u^-beta behaviour near 0,
/// uniform grid on [1, U_c] fine enough to resolve the oscillations, and an
/// analytic tail beyond U_c using the mean of F, which is 4n + 2 for
/// non-commensurate pulse positions.
pub fn shape_integral(s: &[f64], beta: f64) -> f64 {
    assert!((0.0..1.0).contains(&beta), "beta must be in [0, 1)");
    let n = s.len();
    let p = 2.0 + beta;
    let mut total = 0.0;

    // (a) log grid on [u_min, 1]
    let u_min: f64 = 1e-6;
    let m = 2000;
    let (lo, hi) = (u_min.ln(), 0.0_f64);
    let h = (hi - lo) / m as f64;
    for k in 0..m {
        // midpoint rule in ln u: integral f(u) du = integral f(u) u d(ln u)
        let u = (lo + (k as f64 + 0.5) * h).exp();
        total += filter_value(u, s) * u.powf(-p) * u * h;
    }
    // [0, u_min]: F(u) = c u^2 + O(u^3) with c = (sign_end + 2 sum_j (-1)^j s_j)^2
    // (the constant term always vanishes). Integrand ~ c u^-beta -> analytic.
    // Not negligible for 1/f-like noise: for beta = 0.8 this piece is ~5 %
    // of the Ramsey integral.
    let sign_end = if n % 2 == 0 { -1.0 } else { 1.0 };
    let lin: f64 = sign_end
        + s.iter()
            .enumerate()
            .map(|(j, &sj)| {
                if (j + 1) % 2 == 0 {
                    2.0 * sj
                } else {
                    -2.0 * sj
                }
            })
            .sum::<f64>();
    total += lin * lin * u_min.powf(1.0 - beta) / (1.0 - beta);

    // (b) uniform grid on [1, U_c]
    let u_c = 60.0 * (n as f64 + 1.0) + 200.0;
    let du = 0.05;
    let steps = ((u_c - 1.0) / du).ceil() as usize;
    for k in 0..steps {
        let u = 1.0 + (k as f64 + 0.5) * du;
        total += filter_value(u, s) * u.powf(-p) * du;
    }

    // (c) analytic tail: mean(F) * integral_{U_c}^inf u^-p du
    let mean_f = 4.0 * n as f64 + 2.0;
    total += mean_f * u_c.powf(1.0 - p) / (p - 1.0);

    total / PI
}

/// Dephasing exponent chi for pulse times `times` (absolute, in (0, total_time))
/// during an idle window `total_time`, for noise with exponent `beta` whose
/// amplitude is fixed by the Ramsey dephasing time `t2_star` (chi(T2*) = 1).
pub fn chi(times: &[f64], total_time: f64, t2_star: f64, beta: f64) -> f64 {
    let s: Vec<f64> = times.iter().map(|t| t / total_time).collect();
    let g = shape_integral(&s, beta);
    let g_ramsey = shape_integral(&[], beta);
    (total_time / t2_star).powf(1.0 + beta) * g / g_ramsey
}

/// Relative CPMG positions s_j = (j - 1/2) / n.
pub fn cpmg_positions(n: usize) -> Vec<f64> {
    (1..=n).map(|j| (j as f64 - 0.5) / n as f64).collect()
}

/// Relative UDD positions s_j = sin^2(pi j / (2n + 2)).
pub fn udd_positions(n: usize) -> Vec<f64> {
    (1..=n)
        .map(|j| (PI * j as f64 / (2.0 * n as f64 + 2.0)).sin().powi(2))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ramsey_scaling_law() {
        // chi(T) = (T/T2*)^(1+beta) for free evolution
        let c = chi(&[], 0.5, 1.0, 0.6);
        assert!((c - 0.5f64.powf(1.6)).abs() < 1e-12);
    }

    #[test]
    fn white_noise_dd_does_not_help() {
        // beta = 0: chi = T/T2* regardless of (ideal) pulses (Parseval)
        let t = 0.5;
        let free = chi(&[], t, 1.0, 0.0);
        let cp: Vec<f64> = cpmg_positions(8).iter().map(|s| s * t).collect();
        let with_dd = chi(&cp, t, 1.0, 0.0);
        assert!(
            (free - with_dd).abs() / free < 0.02,
            "free={free} dd={with_dd}"
        );
    }

    #[test]
    fn more_pulses_help_for_1_over_f() {
        let t = 0.5;
        let c2: Vec<f64> = cpmg_positions(2).iter().map(|s| s * t).collect();
        let c16: Vec<f64> = cpmg_positions(16).iter().map(|s| s * t).collect();
        assert!(chi(&c16, t, 1.0, 0.8) < chi(&c2, t, 1.0, 0.8));
    }

    const REF_CPMG8: f64 = 0.009_575_685;

    #[test]
    fn matches_reference_values() {
        // Reference from benchmarks/stage2_dd/filterfn.py (independent numpy
        // implementation on an omega grid, same analytic end corrections)
        let t = 0.5;
        let c8: Vec<f64> = cpmg_positions(8).iter().map(|s| s * t).collect();
        let c = chi(&c8, t, 1.0, 0.8);
        assert!((c - REF_CPMG8).abs() / REF_CPMG8 < 0.01, "chi={c}");
    }
}
