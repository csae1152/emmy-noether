//! emmy-noether-core
//! =====================
//! Proof-of-concept library: fractal / long-range correlated noise modelling
//! (inspired by "memory multi-fractional Brownian motion", mmfBm) for
//! noise-aware passes in quantum compilers (routing/scheduling, dynamical
//! decoupling).
//!
//! Workflow as it would be used in a real transpiler pipeline:
//!
//! 1. Calibration data (e.g. a time series of T1/T2 or Ramsey/echo
//!    measurements per qubit) are collected -> Vec<f64>.
//! 2. `hurst::estimate_local_hurst(...)` estimates a time-dependent (local)
//!    Hurst exponent H(t) per qubit from them.
//! 3. `dd_synth::plan_dd(...)` / `dd_synth::plan_dd_robust(...)` choose a
//!    dynamical-decoupling sequence adapted to the current noise regime
//!    (`synthesize_dd_sequence` is the legacy heuristic).
//! 4. `cost::schedule_cost(...)` provides a noise-aware cost function that a
//!    router/scheduler can use when comparing schedule candidates (e.g. as an
//!    additional criterion next to the gate count).
//!
//! IMPORTANT: this is explicitly a research / proof-of-concept state, not a
//! validated product. See README.md for context, limitations and next steps
//! (validation with real calibration data / cooperation with noise
//! characterisation experts).

pub mod cost;
pub mod dd_synth;
pub mod filter_fn;
pub mod hurst;
pub mod level_shift;
pub mod noise_gen;

pub use cost::{predicted_fidelity, schedule_cost, IdleSlot};
pub use dd_synth::{plan_dd, plan_dd_robust, synthesize_dd_sequence, DdKind, DdPlan};
pub use hurst::{dfa_fluctuation_curve, estimate_hurst_dfa, estimate_local_hurst};
pub use level_shift::{detect_level_shifts, detect_level_shifts_refined, Segmentation};
pub use noise_gen::generate_colored_noise;

/// High-level convenience function: derive a DD sequence for a given time
/// window directly from a raw calibration time series.
///
/// `calibration_series`: e.g. a series of Ramsey decay measurements over time.
/// `total_time`, `min_pulse_gap`, `base_pulse_count`: see `dd_synth::synthesize_dd_sequence`.
pub fn dd_sequence_from_calibration(
    calibration_series: &[f64],
    dfa_min: usize,
    dfa_max: usize,
    total_time: f64,
    min_pulse_gap: f64,
    base_pulse_count: usize,
) -> Option<Vec<f64>> {
    let h = hurst::estimate_hurst_dfa(calibration_series, dfa_min, dfa_max)?;
    Some(dd_synth::synthesize_dd_sequence(
        h,
        total_time,
        min_pulse_gap,
        base_pulse_count,
    ))
}

#[cfg(test)]
mod integration_tests {
    use super::*;

    #[test]
    fn end_to_end_pipeline_runs() {
        let series = generate_colored_noise(4096, 0.85, 123);
        let seq = dd_sequence_from_calibration(&series, 8, 512, 100.0, 0.5, 8);
        assert!(seq.is_some());
        let seq = seq.unwrap();
        assert!(!seq.is_empty());
    }
}
