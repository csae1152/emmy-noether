//! PyO3-Bindings fuer emmy-noether-core.
//!
//! Baubar mit `maturin build --release` (im pybindings/-Verzeichnis), erzeugt
//! ein Python-Modul `emmy_noether`, das z.B. in einem custom Qiskit
//! TransformationPass importiert werden kann (siehe examples/qiskit_pass.py).

use pyo3::prelude::*;

/// Schaetzt einen (zeitvariablen) lokalen Hurst-Exponenten aus einer
/// Kalibrierungszeitreihe (z.B. Ramsey-/Echo-Zerfallsmessung).
///
/// Gibt eine Liste von (Fenster-Mittelpunkt-Index, geschaetztes H) zurueck.
#[pyfunction]
fn estimate_local_hurst(
    series: Vec<f64>,
    window_len: usize,
    step: usize,
    dfa_min: usize,
    dfa_max: usize,
) -> PyResult<Vec<(usize, f64)>> {
    Ok(emmy_noether_core::estimate_local_hurst(
        &series, window_len, step, dfa_min, dfa_max,
    ))
}

/// Schaetzt einen einzelnen globalen Hurst-Exponenten via DFA.
#[pyfunction]
fn estimate_hurst(series: Vec<f64>, dfa_min: usize, dfa_max: usize) -> PyResult<Option<f64>> {
    Ok(emmy_noether_core::estimate_hurst_dfa(
        &series, dfa_min, dfa_max,
    ))
}

/// DFA-Fluktuationsfunktion F(n) als Liste von (n, F(n)) -- zur Diagnose,
/// ob log F(n) vs. log n linear ist (sonst ist ein einzelnes H fragwuerdig).
#[pyfunction]
fn dfa_fluctuation_curve(
    series: Vec<f64>,
    dfa_min: usize,
    dfa_max: usize,
) -> PyResult<Option<Vec<(usize, f64)>>> {
    Ok(emmy_noether_core::dfa_fluctuation_curve(
        &series, dfa_min, dfa_max,
    ))
}

/// Erzeugt eine an den geschaetzten Hurst-Exponenten angepasste
/// Dynamical-Decoupling-Pulssequenz (Zeitstempel innerhalb (0, total_time)).
#[pyfunction]
fn synthesize_dd_sequence(
    h: f64,
    total_time: f64,
    min_pulse_gap: f64,
    base_pulse_count: usize,
) -> PyResult<Vec<f64>> {
    Ok(emmy_noether_core::synthesize_dd_sequence(
        h,
        total_time,
        min_pulse_gap,
        base_pulse_count,
    ))
}

/// Direkter Weg von rohen Kalibrierungsdaten zu einer DD-Sequenz.
#[pyfunction]
fn dd_sequence_from_calibration(
    calibration_series: Vec<f64>,
    dfa_min: usize,
    dfa_max: usize,
    total_time: f64,
    min_pulse_gap: f64,
    base_pulse_count: usize,
) -> PyResult<Option<Vec<f64>>> {
    Ok(emmy_noether_core::dd_sequence_from_calibration(
        &calibration_series,
        dfa_min,
        dfa_max,
        total_time,
        min_pulse_gap,
        base_pulse_count,
    ))
}

/// Rauschbewusste Fidelity-Schaetzung fuer eine gegebene Idle-/Wartezeit --
/// nutzbar als zusaetzliches Kriterium in einer Routing-/Scheduling-Kostenfunktion.
#[pyfunction]
fn predicted_fidelity(idle_time: f64, tau_phi: f64, h: f64) -> PyResult<f64> {
    Ok(emmy_noether_core::predicted_fidelity(idle_time, tau_phi, h))
}

/// Synthetisches 1/f^beta-Rauschen mit Ziel-Hurst-Exponenten -- fuer
/// Validierung des Schaetzers (Bias/Varianz bei kurzen Reihen).
#[pyfunction]
fn generate_colored_noise(n: usize, target_hurst: f64, seed: u64) -> PyResult<Vec<f64>> {
    Ok(emmy_noether_core::generate_colored_noise(
        n,
        target_hurst,
        seed,
    ))
}

/// Filterfunktions-optimierter DD-Plan (v1) fuer ein Idle-Fenster.
/// Rueckgabe: (art, pulsanzahl, pulszeiten, vorhergesagter_fehler), art in {"none","cpmg","udd"}.
#[pyfunction]
fn plan_dd(
    total_time: f64,
    t2_star: f64,
    beta: f64,
    pulse_error: f64,
    min_gap: f64,
) -> PyResult<(String, usize, Vec<f64>, f64)> {
    let p = emmy_noether_core::plan_dd(total_time, t2_star, beta, pulse_error, min_gap);
    let kind = match p.kind {
        emmy_noether_core::DdKind::None => "none",
        emmy_noether_core::DdKind::Cpmg => "cpmg",
        emmy_noether_core::DdKind::Udd => "udd",
    };
    Ok((kind.to_string(), p.n_pulses, p.times, p.predicted_error))
}

/// Robuster DD-Plan fuer ein unsicheres beta im Intervall [beta_lo, beta_hi]
/// (minimiert das Worst-Case-Regret). Rueckgabe wie plan_dd.
#[pyfunction]
fn plan_dd_robust(
    total_time: f64,
    t2_star: f64,
    beta_lo: f64,
    beta_hi: f64,
    pulse_error: f64,
    min_gap: f64,
) -> PyResult<(String, usize, Vec<f64>, f64)> {
    let p = emmy_noether_core::plan_dd_robust(
        total_time,
        t2_star,
        beta_lo,
        beta_hi,
        pulse_error,
        min_gap,
    );
    let kind = match p.kind {
        emmy_noether_core::DdKind::None => "none",
        emmy_noether_core::DdKind::Cpmg => "cpmg",
        emmy_noether_core::DdKind::Udd => "udd",
    };
    Ok((kind.to_string(), p.n_pulses, p.times, p.predicted_error))
}

/// Dephasierungsexponent chi (Filterfunktion, 1/f^beta, normiert auf chi(T2*) = 1).
#[pyfunction]
fn dd_chi(times: Vec<f64>, total_time: f64, t2_star: f64, beta: f64) -> PyResult<f64> {
    Ok(emmy_noether_core::filter_fn::chi(
        &times, total_time, t2_star, beta,
    ))
}

/// Python-Modul-Definition.
#[pymodule]
fn emmy_noether(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(estimate_local_hurst, m)?)?;
    m.add_function(wrap_pyfunction!(estimate_hurst, m)?)?;
    m.add_function(wrap_pyfunction!(dfa_fluctuation_curve, m)?)?;
    m.add_function(wrap_pyfunction!(synthesize_dd_sequence, m)?)?;
    m.add_function(wrap_pyfunction!(dd_sequence_from_calibration, m)?)?;
    m.add_function(wrap_pyfunction!(predicted_fidelity, m)?)?;
    m.add_function(wrap_pyfunction!(generate_colored_noise, m)?)?;
    m.add_function(wrap_pyfunction!(plan_dd, m)?)?;
    m.add_function(wrap_pyfunction!(dd_chi, m)?)?;
    m.add_function(wrap_pyfunction!(plan_dd_robust, m)?)?;
    Ok(())
}
