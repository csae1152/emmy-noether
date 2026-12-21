//! Level-shift (change-point) detection in calibration time series.
//!
//! Binary segmentation on the mean, as in `benchmarks/stage1/stage1_lib.py`
//! (`remove_level_shifts`); both implementations must give identical change
//! points. Abrupt jumps in the mean are typical for maintenance, firmware
//! changes and thermal cycles of a quantum processor.
//!
//! Penalty (BIC-like): `penalty_factor * sigma^2 * ln(n)`, where sigma is the
//! robust (MAD-based) spread of the whole series. It is deliberately NOT
//! estimated from first differences: for persistent noise those are much
//! smaller than the overall spread, and slow 1/f wandering would be
//! segmented away as jumps. Calibrated in the preprint (Section 6.6): factor
//! 8 removes true shifts and leaves genuine long memory in place.

/// Result of a segmentation.
#[derive(Debug, Clone, PartialEq)]
pub struct Segmentation {
    /// Start indices of all segments after the first, sorted.
    pub breaks: Vec<usize>,
    /// Mean of the segment each point belongs to.
    pub segment_means: Vec<f64>,
}

impl Segmentation {
    /// Series with the segment means removed.
    pub fn residuals(&self, x: &[f64]) -> Vec<f64> {
        x.iter().zip(&self.segment_means).map(|(v, m)| v - m).collect()
    }
}

/// Median of a slice (NaN-free input).
pub fn median(x: &[f64]) -> f64 {
    if x.is_empty() {
        return f64::NAN;
    }
    let mut v = x.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        0.5 * (v[n / 2 - 1] + v[n / 2])
    }
}

/// Robust standard deviation: 1.4826 * median absolute deviation.
pub fn mad_sigma(x: &[f64]) -> f64 {
    let m = median(x);
    let dev: Vec<f64> = x.iter().map(|v| (v - m).abs()).collect();
    1.4826 * median(&dev)
}

/// Detects level shifts by binary segmentation.
///
/// `min_seg`: minimum segment length (20 in the Stage 1 analysis, 10 for
/// forecasting, where detection delay matters). `penalty_factor`: 8.0 by
/// default (see module docs).
pub fn detect_level_shifts(x: &[f64], min_seg: usize, penalty_factor: f64) -> Segmentation {
    let n = x.len();
    let sigma = mad_sigma(x).max(1e-12);
    let penalty = penalty_factor * sigma * sigma * (n.max(2) as f64).ln();

    let mut c1 = vec![0.0; n + 1];
    let mut c2 = vec![0.0; n + 1];
    for i in 0..n {
        c1[i + 1] = c1[i] + x[i];
        c2[i + 1] = c2[i] + x[i] * x[i];
    }
    let cost = |a: usize, b: usize| -> f64 {
        let s = c1[b] - c1[a];
        (c2[b] - c2[a]) - s * s / (b - a) as f64
    };

    let mut breaks = Vec::new();
    let mut stack = vec![(0usize, n)];
    while let Some((a, b)) = stack.pop() {
        if b < a + 2 * min_seg || min_seg == 0 {
            continue;
        }
        let total = cost(a, b);
        let mut best = (f64::NEG_INFINITY, 0usize);
        for k in (a + min_seg)..=(b - min_seg) {
            let g = total - cost(a, k) - cost(k, b);
            if g > best.0 {
                best = (g, k); // first maximum wins, as numpy.argmax
            }
        }
        if best.0 > penalty {
            breaks.push(best.1);
            stack.push((a, best.1));
            stack.push((best.1, b));
        }
    }
    breaks.sort_unstable();

    let mut segment_means = vec![0.0; n];
    let mut edges = vec![0];
    edges.extend(&breaks);
    edges.push(n);
    for w in edges.windows(2) {
        let (a, b) = (w[0], w[1]);
        if b > a {
            let m = x[a..b].iter().sum::<f64>() / (b - a) as f64;
            segment_means[a..b].iter_mut().for_each(|v| *v = m);
        }
    }
    Segmentation { breaks, segment_means }
}

/// Two-pass variant for series with several shifts of different size: the
/// first pass uses the robust spread of the whole series (inflated by large
/// shifts, so smaller shifts can be missed); the second pass re-estimates the
/// spread from the residuals of the first pass and segments again. Without
/// shifts in the first pass the result is identical to `detect_level_shifts`.
pub fn detect_level_shifts_refined(x: &[f64], min_seg: usize, penalty_factor: f64) -> Segmentation {
    let first = detect_level_shifts(x, min_seg, penalty_factor);
    if first.breaks.is_empty() {
        return first;
    }
    let sigma_total = mad_sigma(x).max(1e-12);
    let sigma_resid = mad_sigma(&first.residuals(x)).max(1e-12);
    if sigma_resid >= sigma_total {
        return first;
    }
    // same algorithm with the penalty scaled to the residual spread
    let factor = penalty_factor * (sigma_resid / sigma_total).powi(2);
    detect_level_shifts(x, min_seg, factor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::noise_gen::generate_colored_noise;

    #[test]
    fn finds_two_clear_shifts() {
        let mut x = generate_colored_noise(400, 0.5, 3);
        for v in &mut x[150..] {
            *v += 3.0;
        }
        for v in &mut x[290..] {
            *v -= 4.0;
        }
        let s = detect_level_shifts(&x, 20, 8.0);
        assert_eq!(s.breaks.len(), 2, "breaks: {:?}", s.breaks);
        assert!((s.breaks[0] as i64 - 150).abs() <= 3);
        assert!((s.breaks[1] as i64 - 290).abs() <= 3);
    }

    #[test]
    fn no_shift_in_white_noise() {
        let x = generate_colored_noise(400, 0.5, 11);
        assert!(detect_level_shifts(&x, 20, 8.0).breaks.is_empty());
    }

    #[test]
    fn residuals_have_zero_mean_per_segment() {
        let mut x = generate_colored_noise(200, 0.5, 5);
        for v in &mut x[100..] {
            *v += 5.0;
        }
        let s = detect_level_shifts(&x, 20, 8.0);
        let r = s.residuals(&x);
        assert!(r[..100].iter().sum::<f64>().abs() < 1e-9);
        assert!(r[100..].iter().sum::<f64>().abs() < 1e-9);
    }

    #[test]
    fn refined_finds_small_shift_next_to_large_one() {
        let mut x = generate_colored_noise(240, 0.5, 21);
        for v in &mut x[100..] {
            *v -= 2.0; // small shift
        }
        for v in &mut x[160..] {
            *v -= 8.0; // large shift
        }
        let plain = detect_level_shifts(&x, 20, 8.0);
        let refined = detect_level_shifts_refined(&x, 20, 8.0);
        assert!(refined.breaks.len() >= plain.breaks.len());
        assert_eq!(refined.breaks.len(), 2, "plain {:?} refined {:?}", plain.breaks, refined.breaks);
        assert!((refined.breaks[0] as i64 - 100).abs() <= 3 && (refined.breaks[1] as i64 - 160).abs() <= 3);
    }

    #[test]
    fn refined_does_not_oversegment_persistent_noise() {
        // persistent noise without shifts: false breaks must stay rare
        let mut false_breaks = 0;
        for seed in 0..200u64 {
            let x = generate_colored_noise(240, 0.75, 1000 + seed);
            false_breaks += detect_level_shifts_refined(&x, 20, 8.0).breaks.len();
        }
        assert!(false_breaks <= 10, "{false_breaks} false breaks in 200 series");
    }

    #[test]
    fn median_and_mad() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
        assert!((mad_sigma(&[1.0, 2.0, 3.0, 4.0, 100.0]) - 1.4826).abs() < 1e-12);
    }
}

