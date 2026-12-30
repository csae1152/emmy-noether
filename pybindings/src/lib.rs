//! PyO3 bindings for emmy-noether-core.
//!
//! Build with `maturin build --release` (in the pybindings/ directory); this
//! produces a Python module `emmy_noether` that can be imported e.g. in a
//! custom Qiskit TransformationPass (see examples/noise_aware_dd_pass.py).

use pyo3::prelude::*;

/// Estimates a (time-varying) local Hurst exponent from a calibration time
/// series (e.g. a series of Ramsey/echo measurements).
///
/// Returns a list of (window centre index, estimated H).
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

/// Estimates a single global Hurst exponent by DFA.
#[pyfunction]
fn estimate_hurst(series: Vec<f64>, dfa_min: usize, dfa_max: usize) -> PyResult<Option<f64>> {
    Ok(emmy_noether_core::estimate_hurst_dfa(
        &series, dfa_min, dfa_max,
    ))
}

/// Start indices of the segments after each detected level shift, i.e. the
/// detector used by the web app. `refined` runs the two-pass variant.
#[pyfunction]
#[pyo3(signature = (series, min_seg = 10, penalty_factor = 8.0, refined = false))]
fn detect_level_shifts(
    series: Vec<f64>,
    min_seg: usize,
    penalty_factor: f64,
    refined: bool,
) -> PyResult<Vec<usize>> {
    if series.iter().any(|v| !v.is_finite()) {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "series contains NaN or infinite values",
        ));
    }
    let detect = if refined {
        emmy_noether_core::level_shift::detect_level_shifts_refined
    } else {
        emmy_noether_core::level_shift::detect_level_shifts
    };
    Ok(detect(&series, min_seg, penalty_factor).breaks)
}

/// DFA fluctuation function F(n) as a list of (n, F(n)) -- for checking
/// whether log F(n) vs. log n is linear (otherwise a single H is questionable).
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

/// Generates a dynamical-decoupling pulse sequence adapted to the estimated
/// Hurst exponent (time stamps within (0, total_time)). Legacy heuristic;
/// prefer plan_dd / plan_dd_robust.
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

/// Direct path from raw calibration data to a DD sequence.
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

/// Noise-aware fidelity estimate for a given idle/wait time -- usable as an
/// additional criterion in a routing/scheduling cost function.
#[pyfunction]
fn predicted_fidelity(idle_time: f64, tau_phi: f64, h: f64) -> PyResult<f64> {
    Ok(emmy_noether_core::predicted_fidelity(idle_time, tau_phi, h))
}

/// Synthetic 1/f^beta noise with a target Hurst exponent -- for validating
/// the estimator (bias/variance on short series).
#[pyfunction]
fn generate_colored_noise(n: usize, target_hurst: f64, seed: u64) -> PyResult<Vec<f64>> {
    Ok(emmy_noether_core::generate_colored_noise(
        n,
        target_hurst,
        seed,
    ))
}

/// Filter-function-optimised DD plan (v1) for one idle window.
/// Returns: (kind, n_pulses, pulse_times, predicted_error), kind in {"none","cpmg","udd"}.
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

/// Robust DD plan for an uncertain beta in the interval [beta_lo, beta_hi]
/// (minimises the worst-case regret). Returns the same as plan_dd.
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

/// Dephasing exponent chi (filter function, 1/f^beta, normalised to chi(T2*) = 1).
#[pyfunction]
fn dd_chi(times: Vec<f64>, total_time: f64, t2_star: f64, beta: f64) -> PyResult<f64> {
    Ok(emmy_noether_core::filter_fn::chi(
        &times, total_time, t2_star, beta,
    ))
}

/// Loads a calibration overlay under the fallback contract of
/// `emmy-noether-signal`. Never raises because of the file: returns
/// `(overlay, None)`, with the overlay as a dict whose "qubits" are the usable
/// ones by number, or `(None, reason)`: use the latest snapshot and log the reason.
///
/// `now`: ISO time for tests, the current time by default.
#[pyfunction]
#[pyo3(signature = (path, device, max_age_hours = 48.0, min_usable = 0.5, now = None))]
fn load_overlay<'py>(
    py: Python<'py>,
    path: std::path::PathBuf,
    device: &str,
    max_age_hours: f64,
    min_usable: f64,
    now: Option<&str>,
) -> PyResult<(Option<Bound<'py, PyAny>>, Option<String>)> {
    use emmy_noether_signal::{decide, Decision, Policy};
    let bad = |e: String| pyo3::exceptions::PyValueError::new_err(e);
    let now = match now {
        None => chrono::Utc::now(),
        Some(t) => chrono::DateTime::parse_from_rfc3339(t).map_err(|e| bad(format!("now: {e}")))?.to_utc(),
    };
    if !(0.0..=1e6).contains(&max_age_hours) {
        return Err(bad("max_age_hours must be between 0 and 1000000".into()));
    }
    let policy = Policy { max_age: chrono::Duration::seconds((max_age_hours * 3600.0) as i64), min_usable };
    match decide(std::fs::read_to_string(path), device, &policy, now) {
        Decision::Snapshot(reason) => Ok((None, Some(reason.to_string()))),
        Decision::Overlay(o) => {
            let text = serde_json::to_string(&o).map_err(|e| bad(e.to_string()))?;
            let dict = py.import("json")?.call_method1("loads", (text,))?;
            let qubits = pyo3::types::PyDict::new(py);
            for q in dict.get_item("qubits")?.try_iter()? {
                let q = q?;
                if q.get_item("usable")?.extract()? {
                    qubits.set_item(q.get_item("qubit")?, q)?;
                }
            }
            dict.set_item("qubits", qubits)?;
            Ok((Some(dict), None))
        }
    }
}

/// Python module definition.
#[pymodule]
fn emmy_noether(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(estimate_local_hurst, m)?)?;
    m.add_function(wrap_pyfunction!(estimate_hurst, m)?)?;
    m.add_function(wrap_pyfunction!(dfa_fluctuation_curve, m)?)?;
    m.add_function(wrap_pyfunction!(detect_level_shifts, m)?)?;
    m.add_function(wrap_pyfunction!(synthesize_dd_sequence, m)?)?;
    m.add_function(wrap_pyfunction!(dd_sequence_from_calibration, m)?)?;
    m.add_function(wrap_pyfunction!(predicted_fidelity, m)?)?;
    m.add_function(wrap_pyfunction!(generate_colored_noise, m)?)?;
    m.add_function(wrap_pyfunction!(plan_dd, m)?)?;
    m.add_function(wrap_pyfunction!(dd_chi, m)?)?;
    m.add_function(wrap_pyfunction!(plan_dd_robust, m)?)?;
    m.add_function(wrap_pyfunction!(load_overlay, m)?)?;
    Ok(())
}
