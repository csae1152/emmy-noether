//! Synthese einer Dynamical-Decoupling (DD) Pulssequenz, deren Timing sich am
//! geschaetzten (lokalen) Hurst-Exponenten H orientiert.
//!
//! Physikalische Motivation (siehe README/Quellen): Fuer 1/f-artiges Rauschen
//! koennen Entkopplungspulse, die LANGSAMER als die schnellste Bad-Zeitskala
//! sind, die Dekohaerenzrate drastisch reduzieren -- Entkopplung muss bei
//! long-memory-Rauschen also nicht zwingend so schnell wie moeglich sein
//! (Shiokawa & Lidar, quant-ph/0211081). Ein groesseres H (staerkeres
//! Langzeitgedaechtnis / persistenteres Rauschen) spricht daher heuristisch
//! fuer WEITER auseinanderliegende, aber praeziser platzierte Pulse statt
//! eines dichten, starren CPMG-Rasters.
//!
//! WICHTIG (ehrlicher Hinweis): Die konkrete Abbildung H -> Pulsabstand ist
//! hier eine EINFACHE, PLAUSIBLE HEURISTIK fuer das Proof-of-Concept -- keine
//! aus einer vollstaendigen Filterfunktions-/Chi-Funktion-Rechnung (wie in der
//! DD-Literatur ueblich) hergeleitete optimale Sequenz. Fuer produktiven
//! Einsatz muesste die Sequenz gegen eine echte Filterfunktionsanalyse und
//! Kalibrierungsdaten der Zielhardware optimiert/validiert werden.

/// Erzeugt Zeitstempel (in denselben Einheiten wie `total_time`, z.B. Mikrosekunden)
/// fuer eine DD-Pulssequenz im Intervall (0, total_time), basierend auf dem
/// geschaetzten Hurst-Exponenten `h` und einer hardwarebedingten Mindestpulsluecke.
///
/// - `h <= 0.6`: naeherungsweise weisses/kurzreichweitiges Rauschen -> dichteres,
///   nahezu gleichverteiltes CPMG-artiges Raster (mehr, schnellere Pulse).
/// - `h > 0.6`: persistentes/langreichweitiges (1/f-artiges) Rauschen -> weniger,
///   aber weiter auseinanderliegende Pulse, gemaess dem Slow-Pulse-Befund fuer 1/f-Baeder.
pub fn synthesize_dd_sequence(
    h: f64,
    total_time: f64,
    min_pulse_gap: f64,
    base_pulse_count: usize,
) -> Vec<f64> {
    assert!(total_time > 0.0);
    assert!(min_pulse_gap > 0.0);
    assert!(base_pulse_count >= 1);

    // Spacing-Multiplikator waechst mit H oberhalb von 0.5 (persistenteres Rauschen
    // -> "langsamere" Entkopplung gemaess Shiokawa/Lidar), begrenzt auf ein
    // plausibles Intervall, um entartete Sequenzen zu vermeiden.
    let persistence = (h - 0.5).max(0.0);
    let spacing_multiplier = 1.0 + 2.5 * persistence; // H=0.5 -> 1.0x, H=0.9 -> ~2.0x

    // Zielanzahl Pulse: bei starkem Gedaechtnis (hohes H) tendenziell weniger,
    // dafuer praeziser platzierte Pulse als bei weissem Rauschen.
    let reduction = (1.0 - 0.5 * persistence).clamp(0.4, 1.0);
    let target_pulses = ((base_pulse_count as f64) * reduction).round().max(1.0) as usize;

    // gleichmaessiger Grundabstand, mit Multiplikator skaliert, aber durch
    // Hardware-Mindestabstand und Gesamtzeit begrenzt
    let naive_gap = total_time / (target_pulses as f64 + 1.0);
    let gap = (naive_gap * spacing_multiplier).max(min_pulse_gap);

    let mut timestamps = Vec::new();
    let mut t = gap;
    while t < total_time && timestamps.len() < target_pulses.max(1) * 4 {
        timestamps.push(t);
        t += gap;
    }
    // An odd number of X (pi) pulses flips the qubit and changes the logical
    // result of the circuit. Drop the last pulse to keep the count even.
    if timestamps.len() % 2 == 1 {
        timestamps.pop();
    }
    timestamps
}

// ---------------------------------------------------------------------------
// v1: filter-function-optimised DD plan
// ---------------------------------------------------------------------------

use crate::filter_fn::{cpmg_positions, shape_integral, udd_positions};

/// Sequence family chosen by [`plan_dd`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DdKind {
    /// No pulses -- DD would cost more (pulse errors) than it saves.
    None,
    /// Carr-Purcell-Meiboom-Gill: equidistant pulses, (j - 1/2) T / n.
    Cpmg,
    /// Uhrig DD: pulses at T sin^2(pi j / (2n + 2)).
    Udd,
}

/// Result of [`plan_dd`]: the chosen sequence and its predicted error.
#[derive(Debug, Clone)]
pub struct DdPlan {
    pub kind: DdKind,
    pub n_pulses: usize,
    /// Absolute pulse times in (0, total_time).
    pub times: Vec<f64>,
    /// Predicted dephasing error (1 - e^-chi)/2 plus n * pulse_error.
    pub predicted_error: f64,
}

/// Even pulse counts tried by [`plan_dd`].
const CANDIDATE_PULSES: [usize; 13] = [0, 2, 4, 6, 8, 12, 16, 24, 32, 48, 64, 96, 128];

/// Chooses the DD sequence (family and pulse count) that minimises the total
/// predicted error for one idle window.
///
/// Inputs are exactly what a calibration-aware compiler has:
/// - `total_time`: length of the idle window
/// - `t2_star`: Ramsey dephasing time of the qubit (same time unit)
/// - `beta`: noise exponent of S(w) ~ 1/w^beta; for fGn-like noise beta = 2H - 1.
///   Use 0.5 (H = 0.75) if no noise characterisation is available.
/// - `pulse_error`: error per pi pulse (e.g. from the single-qubit gate error)
/// - `min_gap`: minimum spacing between pulses allowed by the hardware
///
/// Only even pulse counts are considered, so the sequence never flips the
/// logical state. Trade-off: more pulses suppress more low-frequency noise but
/// each adds `pulse_error`; the optimum shifts to fewer pulses as beta grows
/// (noise concentrated at low frequencies, already suppressed by a few pulses)
/// and as pulse errors grow.
pub fn plan_dd(total_time: f64, t2_star: f64, beta: f64, pulse_error: f64, min_gap: f64) -> DdPlan {
    assert!(total_time > 0.0 && t2_star > 0.0 && min_gap > 0.0);
    // beta quantised to 0.01 so the shape integrals can be cached
    let beta = (beta.clamp(0.0, 0.95) * 100.0).round() / 100.0;
    let table = shape_table(beta);
    let g_ramsey = table[0].2;
    let scale = (total_time / t2_star).powf(1.0 + beta) / g_ramsey;
    let err = |g: f64, n: usize| {
        let chi = scale * g;
        0.5 * (1.0 - (-chi).exp()) + n as f64 * pulse_error
    };

    let mut best = DdPlan {
        kind: DdKind::None,
        n_pulses: 0,
        times: vec![],
        predicted_error: err(g_ramsey, 0),
    };
    for &(kind, n, g) in table.iter().filter(|e| e.1 > 0) {
        {
            let rel = match kind {
                DdKind::Udd => udd_positions(n),
                _ => cpmg_positions(n),
            };
            if !respects_gap(&rel, total_time, min_gap) {
                continue;
            }
            let e = err(g, n);
            if e < best.predicted_error {
                best = DdPlan {
                    kind,
                    n_pulses: n,
                    times: rel.iter().map(|s| s * total_time).collect(),
                    predicted_error: e,
                };
            }
        }
    }
    best
}

/// Shape integrals G for all candidate sequences at one beta, computed once
/// per beta (0.01 resolution) and cached for the lifetime of the process.
/// Entry 0 is free evolution (Ramsey). First call ~0.4 s, afterwards ~µs.
fn shape_table(beta: f64) -> std::sync::Arc<Vec<(DdKind, usize, f64)>> {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<u32, Arc<Vec<(DdKind, usize, f64)>>>>> = OnceLock::new();
    let key = (beta * 100.0).round() as u32;
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(t) = cache.lock().unwrap().get(&key) {
        return t.clone();
    }
    let mut table = vec![(DdKind::None, 0, shape_integral(&[], beta))];
    for &n in CANDIDATE_PULSES.iter().filter(|&&n| n > 0) {
        table.push((DdKind::Cpmg, n, shape_integral(&cpmg_positions(n), beta)));
        table.push((DdKind::Udd, n, shape_integral(&udd_positions(n), beta)));
    }
    let table = Arc::new(table);
    cache.lock().unwrap().insert(key, table.clone());
    table
}

/// Robust variant of [`plan_dd`] for an uncertain noise exponent.
///
/// The Stage 1 estimator has a standard deviation of ~0.05 in H (~0.1 in beta)
/// for one year of daily data, and plan_dd with a point estimate can be badly
/// wrong: if H is underestimated as 0.5 (beta = 0), plan_dd chooses no DD at
/// all, which is far worse than a default sequence if the true noise is 1/f-like.
///
/// This chooses the candidate minimising the worst-case *regret* (ratio of its
/// error to the best achievable error) over `beta_lo..=beta_hi`. With no noise
/// characterisation at all, pass a wide interval such as 0.0..=0.9.
pub fn plan_dd_robust(
    total_time: f64,
    t2_star: f64,
    beta_lo: f64,
    beta_hi: f64,
    pulse_error: f64,
    min_gap: f64,
) -> DdPlan {
    assert!(beta_lo <= beta_hi);
    const GRID: usize = 7;
    let betas: Vec<f64> = (0..GRID)
        .map(|k| beta_lo + (beta_hi - beta_lo) * k as f64 / (GRID - 1) as f64)
        .map(|b| (b.clamp(0.0, 0.95) * 100.0).round() / 100.0)
        .collect();
    let tables: Vec<_> = betas.iter().map(|&b| shape_table(b)).collect();
    let errs = |idx: usize, n: usize| -> Vec<f64> {
        betas
            .iter()
            .zip(&tables)
            .map(|(&b, t)| {
                let chi = (total_time / t2_star).powf(1.0 + b) * t[idx].2 / t[0].2;
                0.5 * (1.0 - (-chi).exp()) + n as f64 * pulse_error
            })
            .collect()
    };
    // feasible candidates (index into the shape table)
    let feasible: Vec<usize> = (0..tables[0].len())
        .filter(|&i| {
            let (kind, n, _) = tables[0][i];
            let rel = match kind {
                DdKind::Udd => udd_positions(n),
                _ => cpmg_positions(n),
            };
            n == 0 || respects_gap(&rel, total_time, min_gap)
        })
        .collect();
    let all: Vec<Vec<f64>> = feasible.iter().map(|&i| errs(i, tables[0][i].1)).collect();
    let best_per_beta: Vec<f64> = (0..GRID)
        .map(|k| all.iter().map(|e| e[k]).fold(f64::INFINITY, f64::min))
        .collect();
    let (pick, _) = all
        .iter()
        .enumerate()
        .map(|(c, e)| {
            let worst = e
                .iter()
                .zip(&best_per_beta)
                .map(|(x, b)| x / b)
                .fold(0.0, f64::max);
            (c, worst)
        })
        .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
        .unwrap();
    let (kind, n, _) = tables[0][feasible[pick]];
    let rel = match kind {
        DdKind::None => vec![],
        DdKind::Udd => udd_positions(n),
        DdKind::Cpmg => cpmg_positions(n),
    };
    let mid = GRID / 2;
    DdPlan {
        kind,
        n_pulses: n,
        times: rel.iter().map(|s| s * total_time).collect(),
        predicted_error: all[pick][mid],
    }
}

fn respects_gap(rel: &[f64], total_time: f64, min_gap: f64) -> bool {
    let mut prev = 0.0;
    for &s in rel {
        if (s - prev) * total_time < min_gap - 1e-12 {
            return false;
        }
        prev = s;
    }
    (1.0 - prev) * total_time >= min_gap - 1e-12
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_noise_case_yields_denser_sequence_than_persistent_case() {
        let white = synthesize_dd_sequence(0.5, 100.0, 0.5, 8);
        let persistent = synthesize_dd_sequence(0.9, 100.0, 0.5, 8);
        assert!(
            persistent.len() <= white.len(),
            "erwartet: persistentes Rauschen (H=0.9) fuehrt zu <= Pulsen als weisses (H=0.5); white={} persistent={}",
            white.len(),
            persistent.len()
        );
        if persistent.len() >= 2 {
            let gap_p = persistent[1] - persistent[0];
            let gap_w = white[1] - white[0];
            assert!(gap_p > gap_w, "erwartet groesseren Pulsabstand bei H=0.9");
        }
    }

    #[test]
    fn legacy_sequence_has_even_pulse_count() {
        for h in [0.5, 0.6, 0.7, 0.8, 0.9] {
            let seq = synthesize_dd_sequence(h, 0.2, 0.002, 8);
            assert_eq!(seq.len() % 2, 0, "H={h}: {} pulses", seq.len());
        }
    }

    #[test]
    fn plan_dd_uses_no_pulses_for_white_noise() {
        let plan = plan_dd(0.2, 1.0, 0.0, 1e-4, 0.002);
        assert_eq!(plan.kind, DdKind::None);
    }

    #[test]
    fn plan_dd_uses_fewer_pulses_for_higher_beta() {
        let low = plan_dd(0.5, 1.0, 0.2, 1e-4, 0.002);
        let high = plan_dd(0.5, 1.0, 0.8, 1e-4, 0.002);
        assert!(
            high.n_pulses < low.n_pulses,
            "low={} high={}",
            low.n_pulses,
            high.n_pulses
        );
    }

    #[test]
    fn plan_dd_beats_or_matches_fixed_cpmg8() {
        use crate::filter_fn::chi;
        let (t, beta, eps) = (0.2, 0.6, 1e-4);
        let plan = plan_dd(t, 1.0, beta, eps, 0.002);
        let c8: Vec<f64> = cpmg_positions(8).iter().map(|s| s * t).collect();
        let e8 = 0.5 * (1.0 - (-chi(&c8, t, 1.0, beta)).exp()) + 8.0 * eps;
        assert!(plan.predicted_error <= e8 + 1e-12);
    }

    #[test]
    fn plan_dd_always_even_and_respects_gap() {
        for beta in [0.1, 0.4, 0.8] {
            for t in [0.01, 0.1, 0.5] {
                let plan = plan_dd(t, 1.0, beta, 1e-4, 0.002);
                assert_eq!(plan.n_pulses % 2, 0);
                assert!(respects_gap(
                    &plan.times.iter().map(|x| x / t).collect::<Vec<_>>(),
                    t,
                    0.002
                ));
            }
        }
    }

    #[test]
    fn robust_plan_does_not_drop_dd_when_beta_uncertain() {
        // point estimate beta = 0 -> no DD; robust over [0, 0.4] must keep pulses
        let point = plan_dd(0.5, 1.0, 0.0, 1e-4, 0.002);
        let robust = plan_dd_robust(0.5, 1.0, 0.0, 0.4, 1e-4, 0.002);
        assert_eq!(point.n_pulses, 0);
        assert!(robust.n_pulses > 0);
        assert_eq!(robust.n_pulses % 2, 0);
    }

    #[test]
    fn robust_plan_equals_point_plan_for_degenerate_interval() {
        let a = plan_dd(0.2, 1.0, 0.6, 1e-4, 0.002);
        let b = plan_dd_robust(0.2, 1.0, 0.6, 0.6, 1e-4, 0.002);
        assert_eq!((a.kind, a.n_pulses), (b.kind, b.n_pulses));
    }

    #[test]
    fn respects_minimum_pulse_gap() {
        let seq = synthesize_dd_sequence(0.95, 10.0, 2.0, 20);
        for w in seq.windows(2) {
            assert!(w[1] - w[0] >= 2.0 - 1e-9);
        }
    }

    #[test]
    fn all_timestamps_within_total_time() {
        let seq = synthesize_dd_sequence(0.7, 50.0, 0.3, 10);
        for &t in &seq {
            assert!(t > 0.0 && t < 50.0);
        }
    }
}
