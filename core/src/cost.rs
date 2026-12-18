//! Noise-aware cost function that, instead of a pure gate-count heuristic
//! (as used e.g. by SABRE/LightSABRE for routing decisions), returns an
//! estimated fidelity based on the local noise model.
//!
//! Physical background: several recent works on long-range correlated
//! (mmfBm-like) noise observe stretched-exponential coherence decay with
//! dynamically changing exponents, instead of the simple exponential decay one
//! would expect for Markovian noise. This cost function models that:
//!
//! ```text
//! Fidelity(t) ~= exp( -(t / tau_phi)^p(H) )
//! ```
//!
//! with a stretching exponent p(H) that depends on the local Hurst exponent H.
//!
//! IMPORTANT (honest note): the concrete form p(H) = 2H is a SIMPLIFYING model
//! assumption for this proof of concept, not a formula taken directly from the
//! cited works. Tau_phi and the actual H dependence would have to be fitted to
//! real calibration data (Ramsey/echo curves) of the target hardware before
//! trusting the result in a real compiler pass.

/// Estimated fidelity after an idle/wait time `t`, given a dephasing time
/// `tau_phi` (fitted from calibration) and the local Hurst exponent `h`.
pub fn predicted_fidelity(idle_time: f64, tau_phi: f64, h: f64) -> f64 {
    if idle_time <= 0.0 || tau_phi <= 0.0 {
        return 1.0;
    }
    let stretch_exponent = (2.0 * h).clamp(0.5, 2.5);
    (-(idle_time / tau_phi).powf(stretch_exponent)).exp()
}

/// A single schedule slot: which qubit is "idle" for how long (waiting for
/// another gate in the circuit) while a routing/scheduling decision is made.
#[derive(Debug, Clone)]
pub struct IdleSlot {
    pub qubit: usize,
    pub idle_time: f64,
    pub tau_phi: f64,
    pub local_hurst: f64,
}

/// Aggregated noise-aware cost of a schedule candidate: sum of the expected
/// infidelity over all idle slots. A router/scheduler can compare several
/// candidates (e.g. different SWAP orders) with it and choose the candidate
/// with the lowest total cost -- as a complement to the pure gate/SWAP count.
pub fn schedule_cost(slots: &[IdleSlot]) -> f64 {
    slots
        .iter()
        .map(|s| 1.0 - predicted_fidelity(s.idle_time, s.tau_phi, s.local_hurst))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longer_idle_time_costs_more() {
        let f_short = predicted_fidelity(1.0, 50.0, 0.7);
        let f_long = predicted_fidelity(20.0, 50.0, 0.7);
        assert!(f_long < f_short);
    }

    #[test]
    fn schedule_cost_sums_correctly() {
        let slots = vec![
            IdleSlot {
                qubit: 0,
                idle_time: 5.0,
                tau_phi: 40.0,
                local_hurst: 0.6,
            },
            IdleSlot {
                qubit: 1,
                idle_time: 15.0,
                tau_phi: 40.0,
                local_hurst: 0.8,
            },
        ];
        let cost = schedule_cost(&slots);
        let expected = (1.0 - predicted_fidelity(5.0, 40.0, 0.6))
            + (1.0 - predicted_fidelity(15.0, 40.0, 0.8));
        assert!((cost - expected).abs() < 1e-12);
    }

    #[test]
    fn zero_idle_time_has_no_cost() {
        assert_eq!(predicted_fidelity(0.0, 40.0, 0.7), 1.0);
    }
}
