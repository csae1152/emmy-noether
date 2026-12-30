//! Calibration-history analysis: binned time series, level shifts, scaling
//! exponent, status, and the classification of shifts into device-wide
//! (synchronous) and local events.
//!
//! With the superconducting profile (daily bins) the preprocessing is exactly
//! that of `benchmarks/stage1/stage1_lib.py`, so the web app and the published
//! analysis compute the same numbers. Other platforms differ only in the
//! profile: bin width, transforms and the direction of each quantity.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use emmy_noether_core::estimate_hurst_dfa;
use emmy_noether_core::level_shift::{detect_level_shifts, detect_level_shifts_refined, mad_sigma, median};
use serde::Serialize;

use crate::profiles::{Direction, ParamSpec, Profile, Transform};

#[derive(Debug, Clone)]
pub struct Settings {
    /// Penalty factor k in k * sigma^2 * ln n.
    pub penalty_factor: f64,
    /// A shift is synchronous if at least this fraction of the device's qubits
    /// (and at least 3 qubits) shift within the profile's sync window.
    pub sync_fraction: f64,
    /// Series shorter than this (in bins) are kept but flagged as insufficient.
    pub min_len_for_alpha: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { penalty_factor: 8.0, sync_fraction: 0.10, min_len_for_alpha: 120 }
    }
}

/// One row of the input CSV (format of `fetch_ibm_history.py`).
#[derive(Debug, Clone)]
pub struct Record {
    pub backend: String,
    pub calibrated_at: String,
    pub qubit: i64,
    pub param: String,
    pub value: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Too few points for a reliable scaling exponent.
    InsufficientData,
    /// A level shift within the profile's recent window. Found by a faster
    /// detection (see signal.rs); it joins the list of level shifts once the
    /// new level has lasted for the minimum segment.
    RecentShift,
    /// DFA exponent >= 1 after shift removal: drift-dominated.
    Drift,
    /// DFA exponent above the white-noise band: persistent fluctuations.
    Persistent,
    /// Fluctuations indistinguishable from independent noise.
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
    /// Start of the first bin (UTC).
    pub start: DateTime<Utc>,
    /// Bin width in seconds.
    pub step_s: i64,
    pub direction: Direction,
    pub transform: Transform,
    /// Value per bin as reported (after interpolation of short gaps).
    pub values: Vec<f64>,
    /// Transformed values (log/logit, clipped) used for all statistics.
    pub tv: Vec<f64>,
    /// Bins with a new measurement: neither interpolated nor a repetition of
    /// the value before. Shifts, exponent and status are based on these alone.
    pub fresh: Vec<usize>,
    /// Segment mean of `tv` at each bin.
    pub seg_means: Vec<f64>,
    pub breaks: Vec<usize>,
    pub alpha_raw: Option<f64>,
    pub alpha_corr: Option<f64>,
    pub status: Status,
    /// Deviation from the qubit's own median in robust sd; positive = worse
    /// (for neutral quantities: positive = higher).
    pub deviation: Vec<f64>,
}

impl SeriesResult {
    pub fn time_of(&self, bin: usize) -> DateTime<Utc> {
        self.start + chrono::Duration::seconds(self.step_s * bin as i64)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub backend: String,
    pub qubit: i64,
    pub param: String,
    pub time: DateTime<Utc>,
    pub step_s: i64,
    /// Size of the jump in robust standard deviations; positive = worse
    /// (neutral quantities: positive = higher).
    pub size_sd: f64,
    pub neutral: bool,
    /// Number of distinct qubits of the device (incl. this one) with a shift within the window.
    pub n_sync: usize,
    pub synchronous: bool,
}

/// Parses ISO 8601 / RFC 3339 time stamps; naive times and plain dates are taken as UTC.
pub fn parse_time(ts: &str) -> Option<DateTime<Utc>> {
    let ts = ts.trim();
    if let Ok(d) = DateTime::parse_from_rfc3339(ts) {
        return Some(d.with_timezone(&Utc));
    }
    for f in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(ts, f) {
            return Some(n.and_utc());
        }
    }
    NaiveDate::parse_from_str(ts.get(..10)?, "%Y-%m-%d").ok().map(|d| d.and_hms_opt(0, 0, 0).unwrap().and_utc())
}

/// Formats a bin time: date only for whole-day bins, date and time otherwise.
pub fn fmt_time(t: DateTime<Utc>, step_s: i64) -> String {
    if step_s % 86_400 == 0 {
        t.format("%Y-%m-%d").to_string()
    } else {
        t.format("%Y-%m-%dT%H:%M").to_string()
    }
}

/// Equidistant series with bins of `step_s` seconds: the last calibration in
/// a bin wins, gaps up to `max_gap` bins are linearly interpolated, longer
/// gaps split the series and the longest piece is kept (for daily bins this
/// is `daily_series` in stage1_lib.py).
pub fn binned_series(points: &[(String, f64)], step_s: i64, max_gap: i64) -> Option<(DateTime<Utc>, Vec<f64>)> {
    let mut by_bin: BTreeMap<i64, (DateTime<Utc>, f64)> = BTreeMap::new();
    for (ts, v) in points {
        let Some(t) = parse_time(ts) else { continue };
        let bin = t.timestamp().div_euclid(step_s);
        match by_bin.get(&bin) {
            Some((prev, _)) if *prev > t => {}
            _ => {
                by_bin.insert(bin, (t, *v));
            }
        }
    }
    let first = *by_bin.keys().next()?;
    let last = *by_bin.keys().last()?;
    let n = (last - first) as usize + 1;
    let mut raw: Vec<Option<f64>> = vec![None; n];
    for (b, (_, v)) in &by_bin {
        raw[(*b - first) as usize] = Some(*v);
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
    let start = DateTime::<Utc>::from_timestamp((first + off as i64) * step_s, 0)?;
    Some((start, vals))
}

/// Bins of a series from `binned_series` with a new measurement. A device
/// reports a value again and again until it is measured anew; such copies, like
/// interpolated values, would look like long memory (see
/// `benchmarks/stage1/stage1_lib.py`).
fn fresh_bins(points: &[(String, f64)], step_s: i64, start: DateTime<Utc>, values: &[f64]) -> Vec<usize> {
    let first = start.timestamp().div_euclid(step_s);
    let measured: HashSet<i64> = points.iter().filter_map(|(ts, _)| Some(parse_time(ts)?.timestamp().div_euclid(step_s) - first)).collect();
    let mut last = None;
    (0..values.len())
        .filter(|i| {
            let new = measured.contains(&(*i as i64)) && last != Some(values[*i]);
            if new {
                last = Some(values[*i]);
            }
            new
        })
        .collect()
}

/// Transform and robust clipping at median +- 6 robust sd.
pub fn transform(values: &[f64], t: Transform) -> Vec<f64> {
    let mut x: Vec<f64> = values.iter().map(|v| t.apply(*v)).collect();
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

pub fn analyse_series(
    backend: &str,
    qubit: i64,
    spec: &ParamSpec,
    points: &[(String, f64)],
    profile: &Profile,
    s: &Settings,
) -> Option<SeriesResult> {
    // values the transform cannot take (e.g. a negative T1) are dropped before binning
    let pts: Vec<(String, f64)> = points.iter().filter(|(_, v)| spec.transform.accepts(*v)).cloned().collect();
    let (start, values) = binned_series(&pts, profile.step_s, profile.max_gap_bins)?;
    if values.len() < 2 {
        return None;
    }
    let tv = transform(&values, spec.transform);
    let fresh = fresh_bins(&pts, profile.step_s, start, &values);
    let x: Vec<f64> = fresh.iter().map(|i| tv[*i]).collect();
    let seg = if profile.refine_shifts {
        detect_level_shifts_refined(&x, profile.min_segment_bins, s.penalty_factor)
    } else {
        detect_level_shifts(&x, profile.min_segment_bins, s.penalty_factor)
    };
    let resid = seg.residuals(&x);
    let n = tv.len();
    let (alpha_raw, alpha_corr) =
        if x.len() >= s.min_len_for_alpha { (dfa_alpha(&x), dfa_alpha(&resid)) } else { (None, None) };
    // back to bins: a level holds until the first measurement of the next one
    let breaks: Vec<usize> = seg.breaks.iter().map(|b| fresh[*b]).collect();
    let mut k = 0;
    let seg_means: Vec<f64> = (0..n)
        .map(|i| {
            while k + 1 < fresh.len() && fresh[k + 1] <= i {
                k += 1;
            }
            seg.segment_means[k]
        })
        .collect();
    let status = if n < s.min_len_for_alpha {
        Status::InsufficientData
    } else if crate::signal::recent_shift(&x, profile, s).is_some_and(|b| fresh[b] + profile.recent_window_bins >= n) {
        Status::RecentShift
    } else {
        match alpha_corr {
            None => Status::InsufficientData,
            Some(a) if a >= 1.0 => Status::Drift,
            // upper end of the white-noise band at one year of daily data (preprint, Table 1)
            Some(a) if a > 0.65 => Status::Persistent,
            Some(_) => Status::White,
        }
    };
    let med = median(&tv);
    let sd = mad_sigma(&tv).max(1e-12);
    let sign = spec.direction.worse_sign();
    let deviation = tv.iter().map(|v| sign * (v - med) / sd).collect();
    Some(SeriesResult {
        backend: backend.to_string(),
        qubit,
        param: spec.name.clone(),
        start,
        step_s: profile.step_s,
        direction: spec.direction,
        transform: spec.transform,
        values,
        tv,
        fresh,
        seg_means,
        breaks,
        alpha_raw,
        alpha_corr,
        status,
        deviation,
    })
}

/// Runs the analysis for every (backend, qubit, param) series. Returns the
/// results, the specs used per quantity, and the quantities the profile did
/// not know (analysed without transform, direction neutral).
pub fn analyse_all(records: &[Record], profile: &Profile, s: &Settings) -> (Vec<SeriesResult>, Vec<ParamSpec>, Vec<String>) {
    let mut groups: BTreeMap<(String, i64, String), Vec<(String, f64)>> = BTreeMap::new();
    for r in records {
        groups.entry((r.backend.clone(), r.qubit, r.param.clone())).or_default().push((r.calibrated_at.clone(), r.value));
    }
    let mut used: BTreeMap<String, ParamSpec> = BTreeMap::new();
    let mut unknown: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for ((b, q, p), pts) in &groups {
        let spec = match profile.spec(p) {
            Some(sp) => sp.clone(),
            None => {
                if !unknown.contains(p) {
                    unknown.push(p.clone());
                }
                ParamSpec::unknown(p)
            }
        };
        if let Some(r) = analyse_series(b, *q, &spec, pts, profile, s) {
            used.entry(p.clone()).or_insert(spec);
            out.push(r);
        }
    }
    // keep the profile's order for known quantities, unknown ones after them
    let mut specs: Vec<ParamSpec> = profile.params.iter().filter(|p| used.contains_key(&p.name)).cloned().collect();
    specs.extend(used.into_values().filter(|p| profile.spec(&p.name).is_none()));
    (out, specs, unknown)
}

/// Smallest k with P(X <= k) >= q for X ~ Poisson(lambda).
pub(crate) fn poisson_quantile(lambda: f64, q: f64) -> usize {
    let mut p = (-lambda).exp();
    let mut cdf = p;
    let mut k = 0usize;
    while cdf < q && k < 10_000 {
        k += 1;
        p *= lambda / k as f64;
        cdf += p;
    }
    k
}

/// Turns detected shifts into events and classifies each as synchronous
/// (device-wide) or local.
///
/// A shift is device-wide if the number of distinct qubits of the same device
/// with a shift within the sync window (itself included) reaches all of:
/// 3; `sync_fraction` of the device's qubits; and one more than the number of
/// coincident qubits that chance alone would exceed only with probability
/// 0.1 % at the device's observed shift rate (Poisson). The last condition
/// keeps many small shifts in drifting series from counting as device events.
pub fn events(series: &[SeriesResult], profile: &Profile, s: &Settings) -> Vec<Event> {
    let mut ev: Vec<Event> = Vec::new();
    for r in series {
        let sd = mad_sigma(&r.tv).max(1e-12);
        let sign = r.direction.worse_sign();
        for &b in &r.breaks {
            let jump = r.seg_means[b] - r.seg_means[b - 1];
            ev.push(Event {
                backend: r.backend.clone(),
                qubit: r.qubit,
                param: r.param.clone(),
                time: r.time_of(b),
                step_s: r.step_s,
                size_sd: sign * jump / sd,
                neutral: r.direction == Direction::Neutral,
                n_sync: 1,
                synchronous: false,
            });
        }
    }
    let mut qubits: HashMap<&str, HashSet<i64>> = HashMap::new();
    for r in series {
        qubits.entry(r.backend.as_str()).or_default().insert(r.qubit);
    }
    // observed span per backend (seconds), for the chance rate of shifts
    let mut span: HashMap<&str, (i64, i64)> = HashMap::new();
    for r in series {
        let a = r.start.timestamp();
        let b = r.time_of(r.values.len().saturating_sub(1)).timestamp();
        let e = span.entry(r.backend.as_str()).or_insert((a, b));
        e.0 = e.0.min(a);
        e.1 = e.1.max(b);
    }
    let mut n_events: HashMap<String, usize> = HashMap::new();
    for e in &ev {
        *n_events.entry(e.backend.clone()).or_default() += 1;
    }
    let snapshot = ev.clone();
    for e in &mut ev {
        let near: HashSet<i64> = snapshot
            .iter()
            .filter(|o| o.backend == e.backend && (o.time - e.time).num_seconds().abs() <= profile.sync_window_s)
            .map(|o| o.qubit)
            .collect();
        let n_q = qubits.get(e.backend.as_str()).map_or(1, |q| q.len());
        let (a, b) = span.get(e.backend.as_str()).copied().unwrap_or((0, 1));
        let others = n_events.get(&e.backend).copied().unwrap_or(1).saturating_sub(1) as f64;
        let lambda = others * (2 * profile.sync_window_s) as f64 / ((b - a).max(1)) as f64;
        let chance = poisson_quantile(lambda, 0.999) + 1;
        let threshold = ((s.sync_fraction * n_q as f64).ceil() as usize).max(3).max(chance);
        e.n_sync = near.len();
        e.synchronous = near.len() >= threshold;
    }
    ev.sort_by(|a, b| b.time.cmp(&a.time).then(a.backend.cmp(&b.backend)).then(a.qubit.cmp(&b.qubit)));
    ev
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn sc() -> Profile {
        Profile::load("superconducting").unwrap()
    }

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
        let (start, v) = binned_series(&p, 86_400, 3).unwrap();
        assert_eq!(fmt_time(start, 86_400), "2026-01-01");
        assert_eq!(v, vec![1.0, 1.0, 1.0, 1.0, 1.0, 2.0, 3.0, 4.0, 4.0, 4.0]);
    }

    #[test]
    fn last_calibration_of_a_bin_wins() {
        let p = vec![
            ("2026-01-01T07:00:00+00:00".to_string(), 1.0),
            ("2026-01-01T19:00:00+00:00".to_string(), 2.0),
            ("2026-01-01T03:00:00+00:00".to_string(), 3.0),
        ];
        assert_eq!(binned_series(&p, 86_400, 3).unwrap().1, vec![2.0]);
        // with 6-hour bins the three calibrations fall into bins 0, 1 and 3; bin 2 is interpolated
        let (start, v) = binned_series(&p, 21_600, 4).unwrap();
        assert_eq!(fmt_time(start, 21_600), "2026-01-01T00:00");
        assert_eq!(v, vec![3.0, 1.0, 1.5, 2.0]);
    }

    #[test]
    fn time_formats() {
        for ts in ["2026-03-05T10:15:00Z", "2026-03-05T11:15:00+01:00", "2026-03-05 10:15:00", "2026-03-05T10:15"] {
            assert_eq!(parse_time(ts).unwrap().to_rfc3339(), "2026-03-05T10:15:00+00:00", "{ts}");
        }
        assert_eq!(parse_time("2026-03-05").unwrap().to_rfc3339(), "2026-03-05T00:00:00+00:00");
    }

    /// Independent noise renewed on every second day is not persistent, however
    /// the days in between are reported.
    #[test]
    fn repeated_reports_do_not_look_like_memory() {
        let (p, s) = (sc(), Settings::default());
        for copies in [true, false] {
            let (mut persistent, mut shifts) = (0, 0);
            for seed in 0..20 {
                let z = emmy_noether_core::generate_colored_noise(400, 0.5, 900 + seed);
                let sd = (z.iter().map(|v| v * v).sum::<f64>() / 400.0).sqrt();
                let v = |d: usize| 1e-4 * (0.2 * z[d] / sd).exp();
                let days: Vec<(i64, f64)> =
                    (0..400).filter(|d| copies || d % 2 == 0).map(|d| (d as i64, v(d - d % 2))).collect();
                let r = analyse_series("x", 0, p.spec("t1").unwrap(), &pts(&days), &p, &s).unwrap();
                assert_eq!(r.fresh.len(), 200);
                assert_eq!(r.values.len(), r.seg_means.len());
                persistent += (r.status != Status::White) as usize;
                shifts += r.breaks.len();
            }
            assert!(persistent <= 3 && shifts <= 1, "copies {copies}: {persistent} of 20 not noise, {shifts} shifts");
        }
    }

    #[test]
    fn recent_shifts_are_reported_while_they_are_recent() {
        for name in ["superconducting", "trapped-ion", "neutral-atom"] {
            let p = Profile::builtin(name).unwrap();
            let s = Settings::default();
            let spec = p.params.iter().find(|s| s.transform == Transform::Log).unwrap();
            let status = |ago: usize| {
                let z = emmy_noether_core::generate_colored_noise(200, 0.5, 5);
                let sd = (z.iter().map(|v| v * v).sum::<f64>() / 200.0).sqrt();
                let t0 = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap().and_utc();
                let pts: Vec<(String, f64)> = (0..200)
                    .map(|i| {
                        let v = 0.1 * z[i] / sd + if i + ago >= 200 { 0.6 } else { 0.0 };
                        ((t0 + Duration::seconds(p.step_s * i as i64)).to_rfc3339(), 1e-3 * v.exp())
                    })
                    .collect();
                analyse_series("x", 0, spec, &pts, &p, &s).unwrap().status
            };
            let w = p.recent_window_bins;
            for ago in [w / 2, w - 1] {
                assert_eq!(status(ago), Status::RecentShift, "{name}: {ago} bins ago");
            }
            assert_ne!(status(0), Status::RecentShift, "{name}: no shift");
            assert_ne!(status(w + 10), Status::RecentShift, "{name}: old shift");
        }
    }

    fn device(param: &str, value: impl Fn(f64, bool) -> f64, step_h: i64, n: usize, shift_at: usize) -> Vec<Record> {
        let t0 = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap().and_utc();
        let mut recs = Vec::new();
        for q in 0..20 {
            let noise = emmy_noether_core::generate_colored_noise(n, 0.5, 100 + q as u64);
            for (i, z) in noise.iter().enumerate() {
                // qubits 0..9 shift together (device event), qubit 15 alone at 60 % of the run
                let shifted = (q < 10 && i >= shift_at) || (q == 15 && i >= n * 3 / 5);
                recs.push(Record {
                    backend: "dev".into(),
                    calibrated_at: (t0 + Duration::hours(step_h * i as i64)).to_rfc3339(),
                    qubit: q,
                    param: param.into(),
                    value: value(*z, shifted),
                });
            }
        }
        recs
    }

    #[test]
    fn device_wide_event_is_synchronous_superconducting() {
        let s = Settings::default();
        let recs = device("t1", |z, d| (-9.0 + 0.1 * z - if d { 1.0 } else { 0.0 }).exp(), 24, 200, 100);
        let (res, specs, unknown) = analyse_all(&recs, &sc(), &s);
        assert!(unknown.is_empty());
        assert_eq!(specs[0].name, "t1");
        let ev = events(&res, &sc(), &s);
        let sync: Vec<_> = ev.iter().filter(|e| e.synchronous).collect();
        let local: Vec<_> = ev.iter().filter(|e| !e.synchronous).collect();
        assert_eq!(sync.len(), 10, "{ev:?}");
        assert!(sync.iter().all(|e| fmt_time(e.time, 86_400) == "2026-04-11" && e.size_sd > 0.0));
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].qubit, 15);
        assert!(local[0].size_sd > 0.0, "a T1 drop is a degradation");
    }

    #[test]
    fn trapped_ion_fidelity_drop_at_six_hour_resolution() {
        let s = Settings::default();
        let ion = Profile::load("trapped-ion").unwrap();
        // 2-qubit fidelity around 0.985, calibrated every 6 h for 50 days; a device-wide drop
        // to ~0.96 after 20 days (bin 80), and qubit 15 alone after 30 days (bin 120)
        let recs = device(
            "two_qubit_fidelity",
            |z, d| {
                let logit = (0.985f64 / 0.015).ln() + 0.15 * z - if d { 1.0 } else { 0.0 };
                1.0 / (1.0 + (-logit).exp())
            },
            6,
            200,
            80,
        );
        let (res, _, unknown) = analyse_all(&recs, &ion, &s);
        assert!(unknown.is_empty());
        assert_eq!(res[0].step_s, 21_600);
        assert_eq!(res[0].values.len(), 200, "no interpolation needed, no split");
        let ev = events(&res, &ion, &s);
        let sync: Vec<_> = ev.iter().filter(|e| e.synchronous).collect();
        assert_eq!(sync.len(), 10, "{ev:?}");
        assert!(sync.iter().all(|e| fmt_time(e.time, 21_600) == "2026-01-21T00:00"));
        assert!(sync.iter().all(|e| e.size_sd > 0.0), "a fidelity drop is a degradation");
        let local: Vec<_> = ev.iter().filter(|e| !e.synchronous).collect();
        assert_eq!(local.len(), 1);
        assert_eq!((local[0].qubit, fmt_time(local[0].time, 21_600).as_str()), (15, "2026-01-31T00:00"));
    }

    #[test]
    fn poisson_quantiles() {
        assert_eq!(poisson_quantile(0.0, 0.999), 0);
        assert_eq!(poisson_quantile(1.0, 0.999), 5);
        assert_eq!(poisson_quantile(5.0, 0.5), 5);
    }

    #[test]
    fn unknown_quantities_are_kept_as_neutral() {
        let s = Settings::default();
        let recs = device("mystery", |z, _| 5.0 + z, 24, 150, 200);
        let (res, specs, unknown) = analyse_all(&recs, &sc(), &s);
        assert_eq!(unknown, vec!["mystery".to_string()]);
        assert_eq!(specs[0].direction, Direction::Neutral);
        assert_eq!(res.len(), 20);
    }
}
