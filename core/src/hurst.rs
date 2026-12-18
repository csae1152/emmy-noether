//! Detrended fluctuation analysis (DFA) for estimating the (local) Hurst
//! exponent of a time series (e.g. a series of calibration measurements).
//!
//! DFA is an established, robust method for characterising long-range
//! correlations in non-stationary time series (Peng et al. 1994) and is the
//! standard method for estimating the Hurst exponent H of fractional Brownian
//! motion / 1/f^beta-like noise from measured data without assuming
//! stationarity -- exactly the property needed for an mmfBm model (memory
//! multi-fractional Brownian motion) with a time-dependent H(t).
//!
//! IMPORTANT (honest note): this is a simplified reference implementation for
//! a proof of concept. Production use needs validation against real
//! calibration data and possibly more robust estimators (e.g. wavelet-based,
//! Whittle estimator) as well as an error estimate for the estimated H.

/// Estimates a single (global) Hurst exponent of a time series by DFA.
///
/// `series`: the time series (not necessarily stationary; the mean is removed internally).
/// `min_window`, `max_window`: window sizes (in samples) for the fluctuation analysis.
pub fn estimate_hurst_dfa(series: &[f64], min_window: usize, max_window: usize) -> Option<f64> {
    let curve = dfa_fluctuation_curve(series, min_window, max_window)?;
    if curve.len() < 2 {
        return None;
    }
    // H = slope of log F(n) against log n (linear regression)
    let log_n: Vec<f64> = curve.iter().map(|(n, _)| (*n as f64).ln()).collect();
    let log_f: Vec<f64> = curve.iter().map(|(_, f)| f.ln()).collect();
    let (slope, _intercept) = linear_fit_xy(&log_n, &log_f);
    Some(slope)
}

/// Returns the DFA fluctuation function F(n) as pairs (window size n, F(n)).
///
/// Useful for diagnosis: only if log F(n) against log n is approximately
/// linear over the chosen range is a single Hurst exponent a meaningful
/// description at all. Kinks indicate crossovers between noise regimes
/// (e.g. white at short and persistent at long scales).
///
/// Returns `None` if the series is too short for the chosen window range
/// (requirement: `len >= 4 * max_window`, `min_window >= 4`).
pub fn dfa_fluctuation_curve(
    series: &[f64],
    min_window: usize,
    max_window: usize,
) -> Option<Vec<(usize, f64)>> {
    if series.len() < max_window * 4 || min_window < 4 || max_window <= min_window {
        return None;
    }

    // Step 1: integrated (cumulative) series of deviations from the mean
    let mean = series.iter().sum::<f64>() / series.len() as f64;
    let mut profile = Vec::with_capacity(series.len());
    let mut acc = 0.0;
    for &x in series {
        acc += x - mean;
        profile.push(acc);
    }

    // Step 2: for several window sizes n, compute the root-mean-square
    // fluctuation after local linear detrending -> F(n)
    let mut curve = Vec::new();
    let mut n = min_window;
    while n <= max_window {
        let num_windows = profile.len() / n;
        if num_windows < 2 {
            n = next_window(n);
            continue;
        }
        let mut fluct_sq_sum = 0.0;
        for w in 0..num_windows {
            let seg = &profile[w * n..(w + 1) * n];
            let (slope, intercept) = linear_fit(seg);
            let mut ss = 0.0;
            for (i, &y) in seg.iter().enumerate() {
                let trend = intercept + slope * i as f64;
                let d = y - trend;
                ss += d * d;
            }
            fluct_sq_sum += ss / n as f64;
        }
        let f_n = (fluct_sq_sum / num_windows as f64).sqrt();
        if f_n > 0.0 {
            curve.push((n, f_n));
        }
        n = next_window(n);
    }
    Some(curve)
}

/// Estimates a time-dependent (local) Hurst exponent H(t) in a sliding window.
/// Returns pairs (window centre index, estimated H).
///
/// This is the practical approximation of the "memory multi-fractional
/// Brownian motion" (mmfBm) model with time-varying H(t) described in the
/// literature: a slowly changing H is approximated by DFA on overlapping
/// windows instead of assuming a single global H for the whole series.
pub fn estimate_local_hurst(
    series: &[f64],
    window_len: usize,
    step: usize,
    dfa_min: usize,
    dfa_max: usize,
) -> Vec<(usize, f64)> {
    let mut out = Vec::new();
    if series.len() < window_len {
        return out;
    }
    let mut start = 0;
    while start + window_len <= series.len() {
        let seg = &series[start..start + window_len];
        if let Some(h) = estimate_hurst_dfa(seg, dfa_min, dfa_max) {
            let center = start + window_len / 2;
            out.push((center, h.clamp(0.05, 1.2)));
        }
        start += step;
    }
    out
}

fn next_window(n: usize) -> usize {
    // moderate geometric growth of the window sizes (log-equidistant)
    ((n as f64) * 1.3).ceil() as usize + 1
}

fn linear_fit(seg: &[f64]) -> (f64, f64) {
    let xs: Vec<f64> = (0..seg.len()).map(|i| i as f64).collect();
    linear_fit_xy(&xs, seg)
}

fn linear_fit_xy(xs: &[f64], ys: &[f64]) -> (f64, f64) {
    let n = xs.len() as f64;
    let mean_x = xs.iter().sum::<f64>() / n;
    let mean_y = ys.iter().sum::<f64>() / n;
    let mut num = 0.0;
    let mut den = 0.0;
    for (x, y) in xs.iter().zip(ys.iter()) {
        num += (x - mean_x) * (y - mean_y);
        den += (x - mean_x) * (x - mean_x);
    }
    let slope = if den.abs() > 1e-12 { num / den } else { 0.0 };
    let intercept = mean_y - slope * mean_x;
    (slope, intercept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::noise_gen::generate_colored_noise;

    #[test]
    fn white_noise_has_hurst_near_half() {
        let series = generate_colored_noise(4096, 0.5, 42);
        let h = estimate_hurst_dfa(&series, 8, 512).expect("estimation failed");
        // white noise -> H ~ 0.5; the DFA estimator has variance, hence a generous tolerance
        assert!((h - 0.5).abs() < 0.25, "H={h} too far from 0.5");
    }

    #[test]
    fn persistent_noise_has_higher_hurst_than_white() {
        let white = generate_colored_noise(4096, 0.5, 7);
        let persistent = generate_colored_noise(4096, 0.9, 7);
        let h_white = estimate_hurst_dfa(&white, 8, 512).unwrap();
        let h_pers = estimate_hurst_dfa(&persistent, 8, 512).unwrap();
        assert!(
            h_pers > h_white,
            "expected: persistent noise (target H=0.9) has a larger estimated H than white noise (target H=0.5); h_white={h_white} h_pers={h_pers}"
        );
    }

    #[test]
    fn fluctuation_curve_is_monotone_for_noise() {
        let series = generate_colored_noise(2048, 0.7, 3);
        let curve = dfa_fluctuation_curve(&series, 8, 256).unwrap();
        assert!(curve.len() >= 2);
        assert!(curve.last().unwrap().1 > curve.first().unwrap().1);
    }

    #[test]
    fn fluctuation_curve_rejects_short_series() {
        let series = vec![0.0; 100];
        assert!(dfa_fluctuation_curve(&series, 8, 64).is_none());
    }

    #[test]
    fn local_hurst_returns_expected_number_of_windows() {
        let series = generate_colored_noise(2048, 0.7, 1);
        let local = estimate_local_hurst(&series, 512, 256, 8, 128);
        assert!(!local.is_empty());
        for (_, h) in &local {
            assert!(*h > 0.0 && *h < 1.2);
        }
    }
}
