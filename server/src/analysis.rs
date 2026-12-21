//! Calibration-history analysis: daily series, level shifts, scaling
//! exponent, status, and the classification of shifts into device-wide
//! (synchronous) and local events.
//!
//! The preprocessing follows `benchmarks/stage1/stage1_lib.py` so that the web
//! app and the published analysis compute the same numbers.

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, NaiveDate};
use emmy_noether_core::estimate_hurst_dfa;
use emmy_noether_core::level_shift::{detect_level_shifts, mad_sigma, median};
use serde::{Deserialize, Serialize};

/// Quantities analysed on the log scale (all four reported by IBM).
const LOG_PARAMS: [&str; 4] = ["t1", "t2", "readout_error", "sx_error"];
/// True if the quantity is analysed on the log scale.
pub fn is_log(param: &str) -> bool {
    LOG_PARAMS.contains(&param)
}

/// Quantities where a larger value is better (a drop is a degradation).
pub const HIGHER_IS_BETTER: [&str; 2] = ["t1", "t2"];

#[derive(Debug, Clone)]
pub struct Settings {
    /// Largest gap (days) that is interpolated; longer gaps split the series.
    pub max_gap_days: i64,
    /// Minimum segment length for level-shift detection (days).
    pub min_seg: usize,
    /// Penalty factor k in k * sigma^2 * ln n.
    pub penalty_factor: f64,
    /// Two shifts belong to the same event if they are at most this many days apart.
    pub sync_window_days: i64,
    /// A shift is synchronous if at least this fraction of the device's qubits
    /// (and at least 3 qubits) shift within the window.
    pub sync_fraction: f64,
    /// Series shorter than this are kept but flagged as insufficient.
    pub min_len_for_alpha: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            max_gap_days: 3,
            min_seg: 20,
            penalty_factor: 8.0,
            sync_window_days: 3,
            sync_fraction: 0.10,
            min_len_for_alpha: 120,
        }
    }
}

/// One row of the input CSV (format of `fetch_ibm_history.py`).
#[derive(Debug, Clone, Deserialize)]
pub struct Record {
    pub backend: String,
    pub calibrated_at: String,
    pub qubit: i64,
    pub param: String,
    pub value: f64,
}

pub fn read_csv(path: &std::path::Path) -> Result<Vec<Record>> {
    let mut rdr = csv::Reader::from_path(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut out = Vec::new();
    for (i, rec) in rdr.deserialize::<Record>().enumerate() {
        match rec {
            Ok(r) if r.value.is_finite() => out.push(r),
            Ok(_) => {}
            Err(e) => anyhow::bail!("line {}: {e}", i + 2),
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Too few days for a reliable scaling exponent.
    InsufficientData,
    /// A level shift was detected within the last 14 days.
    RecentShift,
    /// DFA exponent >= 1 after shift removal: drift-dominated.
    Drift,
    /// DFA exponent above the white-noise band: persistent fluctuations.
    Persistent,
    /// Fluctuations indistinguishable from independent day-to-day noise.
    White,
}

impl Status {
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::InsufficientData => "insufficient_data",
            Status::RecentShift => "recent_shift",
            Status::Drift => "drift",
            Status::Persistent => "persistent",
            Status::White => "white",
        }
    }
    pub fn label(s: &str) -> &'static str {
        match s {
            "insufficient_data" => "Insufficient data",
            "recent_shift" => "Recent shift",
            "drift" => "Drifting",
            "persistent" => "Persistent",
            "white" => "Noise only",
            _ => "Unknown",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SeriesResult {
    pub backend: String,
    pub qubit: i64,
    pub param: String,
    pub start: NaiveDate,
    /// Daily values as reported (after interpolation of short gaps).
    pub values: Vec<f64>,
    /// Transformed values (log, clipped) used for all statistics.
    pub logv: Vec<f64>,
    /// Segment mean of `logv` at each day.
    pub seg_means: Vec<f64>,
    pub breaks: Vec<usize>,
    pub alpha_raw: Option<f64>,
    pub alpha_corr: Option<f64>,
    pub status: Status,
    /// Deviation from the qubit's own median in robust sd; positive = worse.
    pub deviation: Vec<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub backend: String,
    pub qubit: i64,
    pub param: String,
    pub date: NaiveDate,
    /// Size of the jump in robust standard deviations of the series; positive = worse.
    pub size_sd: f64,
    /// Number of distinct qubits of the device (incl. this one) with a shift within the window.
    pub n_sync: usize,
    pub synchronous: bool,
}

/// Parses an ISO 8601 / RFC 3339 time stamp and returns its UTC calendar day.
fn utc_day(ts: &str) -> Option<NaiveDate> {
    DateTime::parse_from_rfc3339(ts)
        .ok()
        .map(|d| d.naive_utc().date())
        .or_else(|| NaiveDate::parse_from_str(&ts[..ts.len().min(10)], "%Y-%m-%d").ok())
}

/// Equidistant daily series: last calibration per day wins, gaps up to
/// `max_gap` days are linearly interpolated, longer gaps split the series and
/// the longest piece is kept (as `daily_series` in stage1_lib.py).
pub fn daily_series(points: &[(String, f64)], max_gap: i64) -> Option<(NaiveDate, Vec<f64>)> {
    let mut by_day: BTreeMap<NaiveDate, (String, f64)> = BTreeMap::new();
    for (ts, v) in points {
        let Some(day) = utc_day(ts) else { continue };
        match by_day.get(&day) {
            Some((prev, _)) if prev.as_str() > ts.as_str() => {}
            _ => {
                by_day.insert(day, (ts.clone(), *v));
            }
        }
    }
    let first = *by_day.keys().next()?;
    let last = *by_day.keys().last()?;
    let n = (last - first).num_days() as usize + 1;
    let mut raw: Vec<Option<f64>> = vec![None; n];
    for (d, (_, v)) in &by_day {
        raw[(*d - first).num_days() as usize] = Some(*v);
    }

    // pieces separated by gaps longer than max_gap
    let mut pieces: Vec<(usize, Vec<f64>)> = Vec::new();
    let mut cur_start = 0usize;
    let mut cur: Vec<f64> = Vec::new();
    let mut i = 0usize;
    while i < n {
        if let Some(v) = raw[i] {
            cur.push(v);
            i += 1;
            continue;
        }
        let gap_start = i;
        while i < n && raw[i].is_none() {
            i += 1;
        }
        let gap = (i - gap_start) as i64;
        if gap <= max_gap && i < n && !cur.is_empty() {
            let a = *cur.last().unwrap();
            let b = raw[i].unwrap();
            for k in 1..=gap {
                cur.push(a + (b - a) * k as f64 / (gap + 1) as f64);
            }
        } else {
            if !cur.is_empty() {
                pieces.push((cur_start, std::mem::take(&mut cur)));
            }
            cur_start = i;
        }
    }
    if !cur.is_empty() {
        pieces.push((cur_start, cur));
    }
    // longest piece; on ties the first, as Python's max()
    let mut best: Option<(usize, Vec<f64>)> = None;
    for p in pieces {
        if best.as_ref().map_or(true, |b| p.1.len() > b.1.len()) {
            best = Some(p);
        }
    }
    let (off, vals) = best?;
    Some((first + Duration::days(off as i64), vals))
}

/// Log transform (for the four standard quantities) and robust clipping at
/// median +- 6 robust sd.
pub fn transform(values: &[f64], param: &str) -> Vec<f64> {
    let mut x: Vec<f64> = if LOG_PARAMS.contains(&param) {
        values.iter().map(|v| v.ln()).collect()
    } else {
        values.to_vec()
    };
    let med = median(&x);
    let sd = mad_sigma(&x);
    if sd > 0.0 {
        for v in &mut x {
            *v = v.clamp(med - 6.0 * sd, med + 6.0 * sd);
        }
    }
    x
}

fn dfa_alpha(x: &[f64]) -> Option<f64> {
    let n = x.len();
    let max_w = (n / 4).max(5);
    if n < 4 * max_w {
        return None;
    }
    estimate_hurst_dfa(x, 4, max_w).filter(|a| a.is_finite())
}

pub fn analyse_series(backend: &str, qubit: i64, param: &str, points: &[(String, f64)], s: &Settings) -> Option<SeriesResult> {
    // non-positive values cannot be log-transformed; drop them before building the series
    let pts: Vec<(String, f64)> = if LOG_PARAMS.contains(&param) {
        points.iter().filter(|(_, v)| *v > 0.0).cloned().collect()
    } else {
        points.to_vec()
    };
    let (start, values) = daily_series(&pts, s.max_gap_days)?;
    if values.len() < 2 {
        return None;
    }
    let logv = transform(&values, param);
    let seg = detect_level_shifts(&logv, s.min_seg, s.penalty_factor);
    let resid = seg.residuals(&logv);
    let n = logv.len();
    let (alpha_raw, alpha_corr) = if n >= s.min_len_for_alpha {
        (dfa_alpha(&logv), dfa_alpha(&resid))
    } else {
        (None, None)
    };
    let status = if n < s.min_len_for_alpha {
        Status::InsufficientData
    } else if seg.breaks.last().is_some_and(|b| *b + 14 >= n) {
        Status::RecentShift
    } else {
        match alpha_corr {
            None => Status::InsufficientData,
            Some(a) if a >= 1.0 => Status::Drift,
            // upper end of the white-noise band at one year of data (preprint, Table 1)
            Some(a) if a > 0.65 => Status::Persistent,
            Some(_) => Status::White,
        }
    };
    let med = median(&logv);
    let sd = mad_sigma(&logv).max(1e-12);
    let sign = if HIGHER_IS_BETTER.contains(&param) { -1.0 } else { 1.0 };
    let deviation = logv.iter().map(|v| sign * (v - med) / sd).collect();
    Some(SeriesResult {
        backend: backend.to_string(),
        qubit,
        param: param.to_string(),
        start,
        values,
        logv,
        seg_means: seg.segment_means,
        breaks: seg.breaks,
        alpha_raw,
        alpha_corr,
        status,
        deviation,
    })
}

/// Runs the analysis for every (backend, qubit, param) series in the records.
pub fn analyse_all(records: &[Record], s: &Settings) -> Vec<SeriesResult> {
    let mut groups: BTreeMap<(String, i64, String), Vec<(String, f64)>> = BTreeMap::new();
    for r in records {
        groups
            .entry((r.backend.clone(), r.qubit, r.param.clone()))
            .or_default()
            .push((r.calibrated_at.clone(), r.value));
    }
    groups
        .iter()
        .filter_map(|((b, q, p), pts)| analyse_series(b, *q, p, pts, s))
        .collect()
}

/// Turns detected shifts into events and classifies each as synchronous
/// (device-wide) or local.
pub fn events(series: &[SeriesResult], s: &Settings) -> Vec<Event> {
    let mut ev: Vec<Event> = Vec::new();
    for r in series {
        let sd = mad_sigma(&r.logv).max(1e-12);
        let sign = if HIGHER_IS_BETTER.contains(&r.param.as_str()) { -1.0 } else { 1.0 };
        for &b in &r.breaks {
            let jump = r.seg_means[b] - r.seg_means[b - 1];
            ev.push(Event {
                backend: r.backend.clone(),
                qubit: r.qubit,
                param: r.param.clone(),
                date: r.start + Duration::days(b as i64),
                size_sd: sign * jump / sd,
                n_sync: 1,
                synchronous: false,
            });
        }
    }
    // qubits per backend
    let mut qubits: HashMap<&str, std::collections::HashSet<i64>> = HashMap::new();
    for r in series {
        qubits.entry(r.backend.as_str()).or_default().insert(r.qubit);
    }
    let snapshot = ev.clone();
    for e in &mut ev {
        let near: std::collections::HashSet<i64> = snapshot
            .iter()
            .filter(|o| o.backend == e.backend && (o.date - e.date).num_days().abs() <= s.sync_window_days)
            .map(|o| o.qubit)
            .collect();
        let n_q = qubits.get(e.backend.as_str()).map_or(1, |q| q.len());
        let threshold = ((s.sync_fraction * n_q as f64).ceil() as usize).max(3);
        e.n_sync = near.len();
        e.synchronous = near.len() >= threshold;
    }
    ev.sort_by(|a, b| b.date.cmp(&a.date).then(a.backend.cmp(&b.backend)).then(a.qubit.cmp(&b.qubit)));
    ev
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pts(days: &[(i64, f64)]) -> Vec<(String, f64)> {
        let d0 = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        days.iter()
            .map(|(d, v)| ((d0 + Duration::days(*d)).format("%Y-%m-%dT07:00:00+00:00").to_string(), *v))
            .collect()
    }

    #[test]
    fn interpolates_short_gaps_and_splits_long_ones() {
        // days 0..4, gap of 2 (interpolated), 7..9, gap of 5 (split), 15..16
        let p = pts(&[(0, 1.0), (1, 1.0), (2, 1.0), (3, 1.0), (4, 1.0), (7, 4.0), (8, 4.0), (9, 4.0), (15, 9.0), (16, 9.0)]);
        let (start, v) = daily_series(&p, 3).unwrap();
        assert_eq!(start, NaiveDate::from_ymd_opt(2026, 1, 1).unwrap());
        assert_eq!(v, vec![1.0, 1.0, 1.0, 1.0, 1.0, 2.0, 3.0, 4.0, 4.0, 4.0]);
    }

    #[test]
    fn last_calibration_of_a_day_wins() {
        let p = vec![
            ("2026-01-01T07:00:00+00:00".to_string(), 1.0),
            ("2026-01-01T19:00:00+00:00".to_string(), 2.0),
            ("2026-01-01T03:00:00+00:00".to_string(), 3.0),
        ];
        assert_eq!(daily_series(&p, 3).unwrap().1, vec![2.0]);
    }

    #[test]
    fn device_wide_event_is_synchronous() {
        let s = Settings::default();
        let mut recs = Vec::new();
        let d0 = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        for q in 0..20 {
            let noise = emmy_noether_core::generate_colored_noise(200, 0.5, 100 + q as u64);
            for (d, z) in noise.iter().enumerate() {
                // qubits 0..9 drop at day 100 (device event), qubit 15 alone at day 60
                let drop = (q < 10 && d >= 100) || (q == 15 && d >= 60);
                let v = (-9.0 + 0.1 * z - if drop { 1.0 } else { 0.0 }).exp();
                recs.push(Record {
                    backend: "dev".into(),
                    calibrated_at: (d0 + Duration::days(d as i64)).format("%Y-%m-%dT07:00:00+00:00").to_string(),
                    qubit: q,
                    param: "t1".into(),
                    value: v,
                });
            }
        }
        let res = analyse_all(&recs, &s);
        let ev = events(&res, &s);
        let sync: Vec<_> = ev.iter().filter(|e| e.synchronous).collect();
        let local: Vec<_> = ev.iter().filter(|e| !e.synchronous).collect();
        assert_eq!(sync.len(), 10, "{ev:?}");
        assert!(sync.iter().all(|e| (e.date - d0).num_days() == 100 && e.size_sd > 0.0));
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].qubit, 15);
        assert!(local[0].size_sd > 0.0, "a T1 drop is a degradation");
    }
}
