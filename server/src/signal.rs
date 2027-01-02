//! Signals for compilers and CI (contract: crate `emmy-noether-signal`).
//!
//! Unlike the pages, which show the longest gap-free piece of a series, this
//! module works on the measurements as they came: a compiler needs the latest
//! state, so nothing is interpolated, nothing recent is left out, and a value
//! that is merely repeated does not count as a new measurement.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{LazyLock, Mutex};

use anyhow::{bail, Result};
use chrono::{DateTime, Duration, Utc};
use emmy_noether_core::{estimate_hurst_dfa, generate_colored_noise};
use emmy_noether_core::level_shift::{detect_level_shifts_refined, mad_sigma};
use emmy_noether_signal::{
    ChangeUnit, DataQuality, DeviceShift, FileHash, FindingKind, Gap, Limit, MemoryLimit, Method, Overlay, QuantitySignal,
    QubitSignal, Receipt, RunCheck, RunFinding, RunVerdict, Shift, ShiftState, CHECK_SCHEMA, OVERLAY_SCHEMA, RECEIPT_SCHEMA,
};

use crate::analysis::{analyse_all, events, parse_time, poisson_quantile, transform, Record, Settings};
use crate::audit::{self, Source, Verdict};
use crate::hash::sha256_hex;
use crate::profiles::{Direction, ParamSpec, Profile, Transform};

/// A quantity counts as worse if its error (or 1 / T) grows by more than this share.
pub const RISK_MARGIN: f64 = 0.2;
const HISTORY_DAYS: i64 = 365;
/// The latest values that must agree on a new level to suspect a shift ...
const SUSPECT_VALUES: usize = 3;
/// ... and by how many standard errors they must differ.
const SUSPECT_Z: f64 = 3.0;
/// Values on each side for the comparison of two runs.
const RUN_VALUES: usize = 5;
/// Share of unchanged series for which chance may exceed 3 standard errors.
/// 0.3 % for perfect normal noise; more for estimated spreads and long memory.
const CHANCE: f64 = 0.02;

/// Shortest segment of the shift detection here: a recent shift has to be
/// found while it is recent, the pages use the longer `min_segment_bins`.
fn min_segment(p: &Profile) -> usize {
    p.min_segment_bins.min((p.recent_window_bins * 7).div_ceil(10)).max(5)
}

/// Split into two parts (of two or more values) with the smallest spread around their means.
fn best_split(x: &[f64]) -> usize {
    let total: f64 = x.iter().sum();
    let (n, mut left, mut best) = (x.len(), x[0], (f64::MIN, 2));
    for k in 2..n.saturating_sub(1) {
        left += x[k - 1];
        let gain = left * left / k as f64 + (total - left).powi(2) / (n - k) as f64;
        if gain > best.0 {
            best = (gain, k);
        }
    }
    best.1
}

/// Forecast of the next value and the usual error of such forecasts:
/// exponentially weighted mean with the weight that did best on this series.
/// Covers independent values (long average), drift (latest value) and
/// everything in between; the best simple strategy of
/// `benchmarks/stage1c_matrix`.
fn forecast(x: &[f64]) -> (f64, f64) {
    const WEIGHTS: [f64; 7] = [0.05, 0.1, 0.2, 0.3, 0.5, 0.7, 1.0];
    const WARM_UP: usize = 5;
    let mut best = (f64::INFINITY, 0.0, 0.0);
    for w in WEIGHTS {
        let mut level = x[0];
        let mut errors = Vec::with_capacity(x.len());
        for (i, v) in x.iter().enumerate().skip(1) {
            if i >= WARM_UP {
                errors.push(v - level);
            }
            // a plain mean as long as that weighs the new value more
            level += w.max(1.0 / (i + 1) as f64) * (v - level);
        }
        let size = errors.iter().map(|e| e.abs()).sum::<f64>();
        if size < best.0 {
            best = (size, level, mad_sigma(&errors));
        }
    }
    (best.1, best.2)
}

/// Measurements of one quantity of one qubit.
struct Series<'a> {
    qubit: u32,
    spec: &'a ParamSpec,
    times: Vec<DateTime<Utc>>,
    raw: Vec<f64>,
    /// Transformed and clipped values.
    x: Vec<f64>,
}

/// The current state of a series.
struct State {
    breaks: Vec<usize>,
    /// First value of a shift that is suspected, but not confirmed.
    suspected: Option<usize>,
    /// Size of the latest change, in transformed units.
    jump: f64,
    level: f64,
    /// Spread around the level and correlation of successive values.
    sigma: f64,
    rho: f64,
    n_effective: f64,
}

/// Variance of the mean of `k` successive values with correlation `rho`, in units of sigma².
fn mean_variance(k: usize, rho: f64) -> f64 {
    let s: f64 = (1..k).map(|i| (k - i) as f64 * rho.powi(i as i32)).sum();
    (k as f64 + 2.0 * s) / (k * k) as f64
}

fn mean(x: &[f64]) -> f64 {
    x.iter().sum::<f64>() / x.len().max(1) as f64
}

/// Standard normal distribution function (Abramowitz & Stegun 7.1.26, error < 2e-7).
fn normal_cdf(z: f64) -> f64 {
    let a = z.abs() / std::f64::consts::SQRT_2;
    let t = 1.0 / (1.0 + 0.3275911 * a);
    let p = t * (0.254829592 + t * (-0.284496736 + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429))));
    let tail = 0.5 * p * (-a * a).exp();
    if z > 0.0 { 1.0 - tail } else { tail }
}

fn round(v: f64) -> f64 {
    format!("{v:.3e}").parse().unwrap_or(v)
}

/// `None` below two minimum segments: no statement possible.
fn state(x: &[f64], p: &Profile, s: &Settings) -> Option<State> {
    let min_seg = min_segment(p);
    let n = x.len();
    if n < 2 * min_seg {
        return None;
    }
    // always refined: an earlier large shift must not hide the latest one
    let mut seg = detect_level_shifts_refined(x, min_seg, s.penalty_factor);
    // a shift younger than the shortest segment is found, but placed too early
    if seg.breaks.last() == Some(&(n - min_seg)) {
        seg.breaks.pop();
        let start = seg.breaks.last().copied().unwrap_or(0);
        let b = best_split(&x[start..]) + start;
        seg.breaks.push(b);
        for (from, to) in [(start, b), (b, n)] {
            let m = mean(&x[from..to]);
            seg.segment_means[from..to].fill(m);
        }
    }
    let r = seg.residuals(x);
    let sigma = mad_sigma(&r);
    let square: f64 = r.iter().map(|v| v * v).sum();
    let rho = if square > 0.0 { r.windows(2).map(|w| w[0] * w[1]).sum::<f64>() / square } else { 0.0 }.clamp(0.0, 0.99);
    // long memory: averages gain less than the correlation of neighbours suggests
    let hurst = if n >= s.min_len_for_alpha { estimate_hurst_dfa(&r, 4, n / 4) } else { None };
    let effective = |k: usize| {
        let k = k as f64;
        let short = k * (1.0 - rho) / (1.0 + rho);
        let long = hurst.map_or(k, |h| k.powf(2.0 - 2.0 * h.clamp(0.5, 0.99)));
        short.min(long).max(1.0)
    };

    let start = seg.breaks.last().copied().unwrap_or(0);
    let (last, before) = (n - SUSPECT_VALUES, &x[start..n - SUSPECT_VALUES]);
    let new = mean(&x[last..]);
    let se = sigma * (mean_variance(SUSPECT_VALUES, rho) + 1.0 / effective(before.len())).sqrt();
    if sigma > 0.0 && (new - mean(before)).abs() > SUSPECT_Z * se {
        return Some(State {
            jump: new - mean(before),
            suspected: Some(last),
            level: new,
            n_effective: effective(SUSPECT_VALUES),
            breaks: seg.breaks,
            sigma,
            rho,
        });
    }
    let jump = if start > 0 { seg.segment_means[start] - seg.segment_means[start - 1] } else { 0.0 };
    Some(State { jump, suspected: None, level: seg.segment_means[n - 1], n_effective: effective(n - start), breaks: seg.breaks, sigma, rho })
}

/// Start of the current level, after a confirmed or suspected shift. Finds
/// shifts that are too recent for the segmentation shown on the pages.
pub fn recent_shift(x: &[f64], p: &Profile, s: &Settings) -> Option<usize> {
    let st = state(x, p, s)?;
    st.suspected.or(st.breaks.last().copied())
}

impl Series<'_> {
    fn state(&self, p: &Profile, s: &Settings) -> Option<State> {
        state(&self.x, p, s)
    }

    /// Mean of the values before the run minus the one before the baseline, and
    /// its standard error.
    fn difference(&self, st: &State, baseline: DateTime<Utc>, run: DateTime<Utc>) -> Option<(f64, f64)> {
        let a = self.times.partition_point(|t| *t <= baseline);
        let b = self.times.partition_point(|t| *t <= run);
        if a < RUN_VALUES || b < a + 1 {
            return None;
        }
        let k = (b - a).min(RUN_VALUES);
        let d = mean(&self.x[b - k..b]) - mean(&self.x[a - RUN_VALUES..a]);
        Some((d, st.sigma * (mean_variance(k, st.rho) + mean_variance(RUN_VALUES, st.rho)).sqrt()))
    }

    /// Probability that the next value is worse than the latest one by more
    /// than the margin.
    fn risk(&self, st: &State) -> Option<f64> {
        if self.spec.direction == Direction::Neutral || self.spec.transform == Transform::None {
            return None;
        }
        let latest = *self.x.last()?;
        let (mut expected, sd) = forecast(&self.x);
        if st.suspected.is_some() {
            expected = st.level; // the forecast still remembers the old level
        }
        let worse = self.spec.direction.worse_sign() * (expected - latest) - (1.0 + RISK_MARGIN).ln();
        Some(if sd > 0.0 { normal_cdf(worse / sd) } else if worse > 0.0 { 1.0 } else { 0.0 })
    }
}

/// All series of a device up to `until`, and the time of the latest value.
fn collect<'a>(records: &[Record], device: &str, specs: &'a [ParamSpec], step_s: i64, until: Option<DateTime<Utc>>) -> (Vec<Series<'a>>, Option<DateTime<Utc>>) {
    let mut by: BTreeMap<(u32, usize), BTreeMap<i64, (DateTime<Utc>, f64)>> = BTreeMap::new();
    let mut last = None;
    for r in records.iter().filter(|r| r.backend == device) {
        let (Ok(q), Some(t)) = (u32::try_from(r.qubit), parse_time(&r.calibrated_at)) else { continue };
        let Some(i) = specs.iter().position(|s| s.name == r.param) else { continue };
        if until.is_some_and(|u| t > u) {
            continue;
        }
        last = last.max(Some(t));
        if !r.value.is_finite() || !specs[i].transform.accepts(r.value) {
            continue;
        }
        // the last value of a bin counts, as in the rest of the analysis
        let bin = by.entry((q, i)).or_default().entry(t.timestamp().div_euclid(step_s)).or_insert((t, r.value));
        if t >= bin.0 {
            *bin = (t, r.value);
        }
    }
    let Some(end) = last else { return (vec![], None) };
    let mut out = Vec::new();
    for ((qubit, i), bins) in by {
        let (mut times, mut raw): (Vec<DateTime<Utc>>, Vec<f64>) = (vec![], vec![]);
        for (t, v) in bins.into_values() {
            // the same value again: reported, not measured
            if t > end - Duration::days(HISTORY_DAYS) && raw.last() != Some(&v) {
                times.push(t);
                raw.push(v);
            }
        }
        if !raw.is_empty() {
            let x = transform(&raw, specs[i].transform);
            out.push(Series { qubit, spec: &specs[i], times, raw, x });
        }
    }
    (out, last)
}

fn devices(records: &[Record]) -> Vec<&str> {
    records.iter().map(|r| r.backend.as_str()).collect::<BTreeSet<_>>().into_iter().collect()
}

fn specs_of(records: &[Record], p: &Profile) -> Vec<ParamSpec> {
    let names: BTreeSet<&str> = records.iter().map(|r| r.param.as_str()).collect();
    let mut out: Vec<ParamSpec> = p.params.iter().filter(|s| names.contains(s.name.as_str())).cloned().collect();
    out.extend(names.iter().filter(|n| p.spec(n).is_none()).map(|n| ParamSpec::unknown(n)));
    out
}

/// Number of qubits that must change together to call it an event of the
/// device: 3, a share of the qubits, and more than chance explains.
fn cluster_size(qubits: usize, expected_by_chance: f64, s: &Settings) -> usize {
    ((s.sync_fraction * qubits as f64).ceil() as usize).max(3).max(poisson_quantile(expected_by_chance, 0.999) + 1)
}

struct Cluster {
    at: DateTime<Utc>,
    /// Indices into the list of shifts.
    members: Vec<usize>,
    qubits: BTreeSet<u32>,
}

/// Shifts on many qubits within the sync window of the profile.
fn clusters(shifts: &[(DateTime<Utc>, u32)], span: Duration, qubits: usize, p: &Profile, s: &Settings) -> Vec<Cluster> {
    let window = Duration::seconds(p.sync_window_s);
    let chance = shifts.len() as f64 * 2.0 * p.sync_window_s as f64 / span.num_seconds().max(1) as f64;
    // a small number of shifts all in one place says nothing about the usual rate
    let need = cluster_size(qubits, chance, s);
    let near = |t: DateTime<Utc>| shifts.iter().filter(|o| (o.0 - t).abs() <= window).map(|o| o.1).collect::<BTreeSet<_>>().len();
    let mut hit: Vec<usize> = (0..shifts.len()).filter(|i| near(shifts[*i].0) >= need).collect();
    hit.sort_by_key(|i| shifts[*i].0);
    let mut out: Vec<Vec<usize>> = Vec::new();
    for i in hit {
        match out.last_mut() {
            Some(c) if shifts[i].0 - shifts[*c.last().unwrap()].0 <= window => c.push(i),
            _ => out.push(vec![i]),
        }
    }
    out.into_iter()
        .map(|m| Cluster { at: shifts[m[m.len() / 2]].0, qubits: m.iter().map(|i| shifts[*i].1).collect(), members: m })
        .collect()
}

/// One overlay per device.
pub fn overlays(records: &[Record], p: &Profile, s: &Settings, source_sha256: &str, now: DateTime<Utc>) -> Result<Vec<Overlay>> {
    let specs = specs_of(records, p);
    let mut out = Vec::new();
    for device in devices(records) {
        let (series, last) = collect(records, device, &specs, p.step_s, None);
        let Some(end) = last else { continue };
        out.push(overlay(device, &series, end, p, s, source_sha256, now)?);
    }
    if out.is_empty() {
        bail!("no usable values in the file");
    }
    Ok(out)
}

fn overlay(device: &str, series: &[Series], end: DateTime<Utc>, p: &Profile, s: &Settings, source: &str, now: DateTime<Utc>) -> Result<Overlay> {
    let recent = Duration::seconds(p.recent_window_bins as i64 * p.step_s);
    let qubits: BTreeSet<u32> = series.iter().map(|x| x.qubit).collect();
    let states: Vec<Option<State>> = series.iter().map(|x| x.state(p, s)).collect();

    // confirmed shifts of the whole history give the usual rate, the recent ones the events
    let mut shifts: Vec<(DateTime<Utc>, u32)> = Vec::new();
    let mut origin: Vec<(usize, usize)> = Vec::new();
    for (i, st) in states.iter().enumerate() {
        for b in st.iter().flat_map(|st| &st.breaks) {
            shifts.push((series[i].times[*b], series[i].qubit));
            origin.push((i, *b));
        }
    }
    let begin = series.iter().map(|x| x.times[0]).min().unwrap_or(end);
    let mut device_shifts = Vec::new();
    let mut wide: BTreeSet<(usize, usize)> = BTreeSet::new();
    for c in clusters(&shifts, end - begin, qubits.len(), p, s) {
        wide.extend(c.members.iter().map(|m| origin[*m]));
        if c.at >= end - recent {
            device_shifts.push(DeviceShift { at: c.at, state: ShiftState::Confirmed, qubits: c.qubits.len() });
        }
    }
    // a fresh shift is confirmed on some qubits and still suspected on others: count both
    let mut fresh: Vec<(usize, usize)> = states.iter().enumerate().filter_map(|(i, st)| Some((i, st.as_ref()?.suspected?))).collect();
    let any_suspected = !fresh.is_empty();
    fresh.extend(origin.iter().filter(|o| series[o.0].times[o.1] >= end - recent && !wide.contains(o)));
    let affected: BTreeSet<u32> = fresh.iter().map(|(i, _)| series[*i].qubit).collect();
    let suspected_wide = any_suspected && affected.len() >= cluster_size(qubits.len(), series.len() as f64 * CHANCE, s);
    if suspected_wide {
        let mut t: Vec<DateTime<Utc>> = fresh.iter().map(|(i, b)| series[*i].times[*b]).collect();
        t.sort_unstable();
        device_shifts.push(DeviceShift { at: t[t.len() / 2], state: ShiftState::Suspected, qubits: affected.len() });
        wide.extend(fresh);
    }
    device_shifts.sort_by(|a, b| b.at.cmp(&a.at));

    // quantities that belong to a complete qubit on this device
    let count = |name: &str| series.iter().filter(|x| x.spec.name == name).count();
    let expected: BTreeSet<&str> = series
        .iter()
        .filter(|x| x.spec.direction != Direction::Neutral && x.spec.transform != Transform::None)
        .map(|x| x.spec.name.as_str())
        .filter(|n| 2 * count(n) >= qubits.len())
        .collect();

    let mut rows = Vec::new();
    for q in &qubits {
        let mut reasons = BTreeSet::new();
        let mut quantities = Vec::new();
        for (i, x) in series.iter().enumerate().filter(|(_, x)| x.qubit == *q) {
            let last = x.raw.len() - 1;
            let st = states[i].as_ref();
            if expected.contains(x.spec.name.as_str()) {
                if st.is_none() {
                    reasons.insert(Gap::TooFewValues);
                }
                if end - x.times[last] > recent {
                    reasons.insert(Gap::StaleValue);
                }
            }
            let shift = st.and_then(|st| {
                let (b, state) = match (st.suspected, st.breaks.last()) {
                    (Some(b), _) => (b, ShiftState::Suspected),
                    (None, Some(b)) if x.times[*b] >= end - recent => (*b, ShiftState::Confirmed),
                    _ => return None,
                };
                Some(Shift {
                    at: x.times[b],
                    state,
                    worse: (x.spec.direction != Direction::Neutral).then_some(x.spec.direction.worse_sign() * st.jump > 0.0),
                    device_wide: if state == ShiftState::Confirmed { wide.contains(&(i, b)) } else { suspected_wide },
                })
            });
            quantities.push(QuantitySignal {
                name: x.spec.name.clone(),
                snapshot: x.raw[last],
                measured_at: x.times[last],
                level: round(x.spec.transform.inverse(st.map_or_else(|| mean(&x.x), |st| st.level))),
                n_values: x.raw.len(),
                n_effective: st.map_or(0.0, |st| (st.n_effective * 10.0).round() / 10.0),
                risk: st.and_then(|st| x.risk(st)).map(|r| (r * 1e3).round() / 1e3),
                recent_shift: shift,
            });
        }
        if expected.iter().any(|n| !quantities.iter().any(|x| x.name == *n)) {
            reasons.insert(Gap::MissingQuantity);
        }
        if expected.is_empty() {
            reasons.insert(Gap::NotRated);
        }
        let usable = reasons.is_empty();
        let rated = || quantities.iter().filter(|x| expected.contains(x.name.as_str()));
        let good: f64 = rated().filter_map(|x| x.risk).map(|r| 1.0 - r).product();
        rows.push(QubitSignal {
            qubit: *q,
            usable,
            risk_score: usable.then(|| ((1.0 - good) * 1e3).round() / 1e3),
            recent_shift: quantities.iter().any(|x| x.recent_shift.is_some()),
            n_effective: rated().map(|x| x.n_effective).fold(f64::INFINITY, f64::min).min(1e9),
            reasons: reasons.into_iter().collect(),
            quantities,
        });
    }
    for r in rows.iter_mut().filter(|r| r.n_effective >= 1e9) {
        r.n_effective = 0.0;
    }
    let o = Overlay {
        schema: OVERLAY_SCHEMA.into(),
        device: device.into(),
        profile: p.name.clone(),
        generated_at: now,
        data_until: end,
        program: concat!("emmy-noether ", env!("CARGO_PKG_VERSION")).into(),
        source_sha256: source.into(),
        risk_margin: RISK_MARGIN,
        recent_days: recent.num_seconds() as f64 / 86_400.0,
        device_shifts,
        qubits: rows,
    };
    match o.validate() {
        Ok(()) => Ok(o),
        Err(e) => bail!("overlay of {device} is not valid: {e}"),
    }
}

/// Did the device change between the run at `baseline` and the one at `run`?
/// Two signs: level shifts in between, and values around the two runs that lie
/// on different levels (also finds drift and shifts too fresh to be confirmed).
/// `used`: qubits of the benchmark; changes on these count even if they are alone.
pub fn check_run(records: &[Record], device: &str, p: &Profile, s: &Settings, baseline: DateTime<Utc>, run: DateTime<Utc>, used: &[u32]) -> Result<RunCheck> {
    if !devices(records).contains(&device) {
        bail!("no data of '{device}' in the file (there are: {})", devices(records).join(", "));
    }
    if baseline >= run {
        bail!("the baseline must be earlier than the run");
    }
    let specs = specs_of(records, p);
    let (all, last) = collect(records, device, &specs, p.step_s, None);
    let Some(end) = last else { bail!("no usable values of '{device}'") };
    let known: BTreeSet<u32> = all.iter().map(|x| x.qubit).collect();
    if let Some(q) = used.iter().find(|q| !known.contains(q)) {
        bail!("no data of qubit {q}");
    }

    let mut shifts = Vec::new();
    let mut names = Vec::new();
    // [series index] changed level
    let mut changed: Vec<(u32, &str)> = Vec::new();
    let mut compared = 0;
    for x in &all {
        let Some(st) = x.state(p, s) else { continue };
        for b in &st.breaks {
            shifts.push((x.times[*b], x.qubit));
            names.push(x.spec.name.as_str());
        }
        let Some((d, se)) = x.difference(&st, baseline, run) else { continue };
        compared += 1;
        if se > 0.0 && d.abs() > SUSPECT_Z * se {
            changed.push((x.qubit, &x.spec.name));
        }
    }

    let list = |q: BTreeSet<u32>| q.into_iter().collect::<Vec<u32>>();
    let words = |n: BTreeSet<&str>| n.into_iter().map(String::from).collect::<Vec<String>>();
    let inside = |t: DateTime<Utc>| t > baseline && t <= run;
    let begin = all.iter().map(|x| x.times[0]).min().unwrap_or(end);
    let mut findings = Vec::new();
    for c in clusters(&shifts, end - begin, known.len(), p, s).into_iter().filter(|c| inside(c.at)) {
        findings.push(RunFinding {
            kind: FindingKind::DeviceShift,
            at: Some(c.at),
            quantities: words(c.members.iter().map(|m| names[*m]).collect()),
            qubits: list(c.qubits),
        });
    }
    let qubits: BTreeSet<u32> = changed.iter().map(|c| c.0).collect();
    if qubits.len() >= cluster_size(known.len(), compared as f64 * CHANCE, s) {
        findings.push(RunFinding {
            kind: FindingKind::DeviceChange,
            at: None,
            qubits: list(qubits),
            quantities: words(changed.iter().map(|c| c.1).collect()),
        });
    }
    for q in used {
        let own: Vec<usize> = (0..shifts.len()).filter(|i| shifts[*i].1 == *q && inside(shifts[*i].0)).collect();
        if let Some(i) = own.first() {
            findings.push(RunFinding {
                kind: FindingKind::QubitShift,
                at: Some(shifts[*i].0),
                qubits: vec![*q],
                quantities: words(own.iter().map(|i| names[*i]).collect()),
            });
        } else {
            let own: BTreeSet<&str> = changed.iter().filter(|c| c.0 == *q).map(|c| c.1).collect();
            if !own.is_empty() {
                findings.push(RunFinding { kind: FindingKind::QubitChange, at: None, qubits: vec![*q], quantities: words(own) });
            }
        }
    }

    let step = Duration::seconds(p.step_s);
    let note = if end + step < run {
        Some(format!("the data end at {}, before the run", end.to_rfc3339()))
    } else if 2 * compared < all.len() {
        Some(format!("only {compared} of {} series have enough values around both runs", all.len()))
    } else {
        None
    };
    let verdict = match (&note, findings.is_empty()) {
        (_, false) => RunVerdict::Affected,
        (Some(_), true) => RunVerdict::Unknown,
        (None, true) => RunVerdict::Clean,
    };
    Ok(RunCheck {
        schema: CHECK_SCHEMA.into(),
        device: device.into(),
        baseline,
        run,
        data_until: end,
        verdict,
        provisional: verdict == RunVerdict::Clean && end < run + step * min_segment(p) as i32,
        findings,
        note,
    })
}

/// Wanted probability of finding a change.
const POWER: f64 = 0.8;
const SIMULATIONS: usize = 400;
const SEED: u64 = 20_260_101;

/// Probability of at least `k` successes among independent trials.
fn at_least(k: usize, p: &[f64]) -> f64 {
    let mut dist = vec![0.0; p.len() + 1];
    dist[0] = 1.0;
    for (i, q) in p.iter().enumerate() {
        for j in (0..=i).rev() {
            dist[j + 1] += dist[j] * q;
            dist[j] *= 1.0 - q;
        }
    }
    dist[k.min(p.len() + 1)..].iter().sum()
}

/// Smallest change that `found` finds with the wanted probability (`found` rises with the change).
fn smallest(found: impl Fn(f64) -> f64, largest: f64) -> Option<f64> {
    if found(largest) < POWER {
        return None;
    }
    let (mut lo, mut hi) = (0.0, largest);
    for _ in 0..60 {
        let m = 0.5 * (lo + hi);
        if found(m) < POWER { lo = m } else { hi = m }
    }
    Some(hi)
}

/// What the comparison of the two runs could have found. Uses the comparison of
/// levels only; the additional search for shifts can find a little more.
fn limits(records: &[Record], device: &str, p: &Profile, s: &Settings, baseline: DateTime<Utc>, run: DateTime<Utc>, used: &[u32]) -> (Vec<Limit>, usize) {
    let specs = specs_of(records, p);
    let (all, _) = collect(records, device, &specs, p.step_s, None);
    let known: BTreeSet<u32> = all.iter().map(|x| x.qubit).collect();
    let mut errors: BTreeMap<usize, Vec<(u32, f64)>> = BTreeMap::new();
    let mut compared = 0;
    for x in &all {
        let Some((_, se)) = x.state(p, s).and_then(|st| x.difference(&st, baseline, run)) else { continue };
        compared += 1;
        if se > 0.0 {
            let i = specs.iter().position(|q| q.name == x.spec.name).expect("specs of these series");
            errors.entry(i).or_default().push((x.qubit, se));
        }
    }
    let need = cluster_size(known.len(), compared as f64 * CHANCE, s);
    let out = specs.iter().enumerate().filter_map(|(i, spec)| {
        let se = errors.get(&i)?;
        let one = |d: f64, se: f64| normal_cdf(d / se - SUSPECT_Z);
        let largest = 20.0 * se.iter().map(|e| e.1).fold(0.0, f64::max);
        let relative = spec.transform != Transform::None;
        let shown = |d: f64| round(if relative { d.exp_m1() } else { d });
        let all = smallest(|d| at_least(need, &se.iter().map(|e| one(d, e.1)).collect::<Vec<_>>()), largest);
        // the least sensitive of the qubits in use
        let single = se.iter().filter(|e| used.contains(&e.0)).map(|e| e.1).fold(0.0, f64::max);
        Some(Limit {
            quantity: spec.name.clone(),
            series: se.len(),
            unit: if relative { ChangeUnit::Relative } else { ChangeUnit::Absolute },
            all_qubits: all.map(shown),
            single_qubit: (single > 0.0).then(|| smallest(|d| one(d, single), largest)).flatten().map(shown),
        })
    });
    let out = out.collect();
    let mut lengths: Vec<usize> = all.iter().map(|x| x.x.len()).collect();
    lengths.sort_unstable();
    (out, lengths.get(lengths.len() / 2).copied().unwrap_or(0))
}

/// Smallest Hurst exponent told from independent noise at the 5 % level.
fn memory_limit(values: usize) -> MemoryLimit {
    static KNOWN: LazyLock<Mutex<HashMap<usize, MemoryLimit>>> = LazyLock::new(Mutex::default);
    crate::history::remembered(&KNOWN, values, || simulate_memory_limit(values))
}

fn simulate_memory_limit(values: usize) -> MemoryLimit {
    let alphas = |h: f64, seed: u64| -> Vec<f64> {
        (0..SIMULATIONS as u64)
            .filter_map(|i| estimate_hurst_dfa(&generate_colored_noise(values, h, seed + i), 4, (values / 4).max(5)))
            .collect()
    };
    let mut out = MemoryLimit { values, min_hurst: None };
    if values < 40 {
        return out;
    }
    let mut none = alphas(0.5, SEED);
    none.sort_by(f64::total_cmp);
    let Some(critical) = none.get(none.len() * 95 / 100).copied() else { return out };
    for (k, h) in (11..20).map(|i| i as f64 / 20.0).enumerate() {
        let a = alphas(h, SEED + 10_000 * (k as u64 + 1));
        if a.iter().filter(|a| **a > critical).count() as f64 >= POWER * a.len() as f64 && !a.is_empty() {
            out.min_hurst = Some(h);
            break;
        }
    }
    out
}

/// A receipt for the run at `run`, compared with the one at `baseline`.
#[allow(clippy::too_many_arguments)]
pub fn receipt(records: &[Record], source: &Source, device: &str, p: &Profile, s: &Settings, baseline: DateTime<Utc>, run: DateTime<Utc>, used: &[u32], attachments: Vec<FileHash>, now: DateTime<Utc>) -> Result<Receipt> {
    let check = check_run(records, device, p, s, baseline, run, used)?;
    let (limits, typical) = limits(records, device, p, s, baseline, run, used);
    let own: Vec<Record> = records.iter().filter(|r| r.backend == device).cloned().collect();
    let (series, _, _) = analyse_all(&own, p, s);
    let found = events(&series, p, s);
    // only what identifies the file: the hash of the audit must not depend on who reads it
    let source = Source { name: file_name(&source.name), sha256: source.sha256.clone(), ..Default::default() };
    let Some(a) = audit::audit(&source, &own, &series, &found, p, s, now).pop() else {
        bail!("no series of '{device}' could be analysed");
    };
    let name = |v: serde_json::Value| v.as_str().unwrap_or_default().to_string();
    let count = |v: Verdict| a.series.iter().filter(|x| x.verdict == v).count();
    let findings: BTreeSet<audit::Finding> = a.series.iter().flat_map(|x| x.findings.iter().copied()).collect();
    let mut used = used.to_vec();
    used.sort_unstable();
    used.dedup();
    let mut r = Receipt {
        schema: RECEIPT_SCHEMA.into(),
        device: device.into(),
        issued_at: now,
        program: concat!("emmy-noether ", env!("CARGO_PKG_VERSION")).into(),
        profile: p.name.clone(),
        input: FileHash { name: source.name.clone(), sha256: source.sha256.clone() },
        attachments,
        used_qubits: used,
        check,
        limits,
        memory: memory_limit(typical),
        data: DataQuality {
            verdict: name(serde_json::to_value(a.verdict)?),
            pass: count(Verdict::Pass),
            warn: count(Verdict::Warn),
            fail: count(Verdict::Fail),
            findings: findings.into_iter().map(|f| Ok(name(serde_json::to_value(f)?))).collect::<Result<_>>()?,
            audit_sha256: a.result_sha256,
        },
        method: Method {
            penalty_factor: s.penalty_factor,
            min_segment: min_segment(p),
            sync_window_days: p.sync_window_s as f64 / 86_400.0,
            sync_fraction: s.sync_fraction,
            run_values: RUN_VALUES,
            threshold: SUSPECT_Z,
            simulations: SIMULATIONS,
            seed: SEED,
        },
        result_sha256: String::new(),
    };
    r.result_sha256 = content_hash(&r)?;
    Ok(r)
}

pub fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).into()
}

/// Hash of everything except the time of issue.
fn content_hash(r: &Receipt) -> Result<String> {
    let mut v = serde_json::to_value(r)?;
    if let Some(o) = v.as_object_mut() {
        o.remove("issued_at");
        o.remove("result_sha256");
    }
    Ok(sha256_hex(v.to_string().as_bytes()))
}

/// Differences between a receipt and the same receipt computed again from
/// `records`; empty: confirmed. `attachments`: the files at hand.
pub fn verify_receipt(r: &Receipt, records: &[Record], source: &Source, p: &Profile, s: &Settings, attachments: &[FileHash]) -> Result<Vec<String>> {
    let mut out = Vec::new();
    if content_hash(r)? != r.result_sha256 {
        out.push("result_sha256 does not match the content: the receipt was changed".to_string());
    }
    if source.sha256 != r.input.sha256 {
        out.push(format!("input: another file than the one the receipt was made from ({})", r.input.name));
        return Ok(out);
    }
    for a in attachments {
        match r.attachments.iter().find(|b| b.name == a.name) {
            None => out.push(format!("{}: not part of the receipt", a.name)),
            Some(b) if b.sha256 != a.sha256 => out.push(format!("{}: changed since the receipt was made", a.name)),
            _ => {}
        }
    }
    let mut source = source.clone();
    source.name = r.input.name.clone();
    let again = receipt(records, &source, &r.device, p, s, r.check.baseline, r.check.run, &r.used_qubits, r.attachments.clone(), r.issued_at)?;
    if again.program != r.program {
        out.push(format!("made with {}, this is {}: use that version to confirm it", r.program, again.program));
        return Ok(out);
    }
    let (old, new) = (serde_json::to_value(r)?, serde_json::to_value(&again)?);
    for (key, v) in old.as_object().into_iter().flatten() {
        if key != "result_sha256" && new.get(key) != Some(v) {
            out.push(format!("{key}: computed again, the result is different"));
        }
    }
    Ok(out)
}

/// The receipt in words, to enclose with a report or paper.
pub fn receipt_text(r: &Receipt) -> String {
    let c = &r.check;
    let t = |t: DateTime<Utc>| t.format("%Y-%m-%d %H:%M UTC").to_string();
    let mut o = format!("# Calibration receipt: {}\n\nRun of {}, compared with {}. Calibration data until {}.\n\n## Did the device change?\n\n", r.device, t(c.run), t(c.baseline), t(c.data_until));
    o += match c.verdict {
        RunVerdict::Clean => "**No change found.** What could have been missed is listed below.\n",
        RunVerdict::Affected => "**Yes. The two runs should not be compared.**\n",
        RunVerdict::Unknown => "**The data do not allow an answer.**\n",
    };
    if c.provisional {
        o += "\nProvisional: a shift shortly before the run may not be visible yet.\n";
    }
    if let Some(n) = &c.note {
        o += &format!("\nNote: {n}.\n");
    }
    if !c.findings.is_empty() {
        o.push('\n');
    }
    for f in &c.findings {
        let what = match f.kind {
            FindingKind::DeviceShift => "Level shift on many qubits",
            FindingKind::DeviceChange => "Many qubits on another level than at the baseline",
            FindingKind::QubitShift => "Level shift on a qubit in use",
            FindingKind::QubitChange => "Qubit in use on another level than at the baseline",
        };
        let at = f.at.map_or(String::new(), |a| format!(", {}", t(a)));
        let q = if f.qubits.len() > 8 { format!("{} qubits", f.qubits.len()) } else { f.qubits.iter().map(|q| format!("Q{q}")).collect::<Vec<_>>().join(", ") };
        o += &format!("- {what}{at}: {q} ({})\n", f.quantities.join(", "));
    }
    o += "\n## What could have been found?\n\nSmallest change between the runs that is found with a probability of at least 80 %:\n\n| Quantity | On all qubits | On a single qubit in use |\n|---|---|---|\n";
    for l in &r.limits {
        let show = |v: Option<f64>| match (v, l.unit) {
            (None, _) => "–".to_string(),
            (Some(v), ChangeUnit::Relative) => format!("× {:.2}", 1.0 + v),
            (Some(v), ChangeUnit::Absolute) => format!("{v:.3e}"),
        };
        o += &format!("| {} | {} | {} |\n", l.quantity, show(l.all_qubits), show(l.single_qubit));
    }
    if r.limits.iter().any(|l| l.unit == ChangeUnit::Relative) {
        o += "\n× 1.50 means: half as much again, or a fall to 1/1.50. Smaller changes can go unnoticed.\n";
    }
    o += &match r.memory.min_hurst {
        Some(h) => format!("\nLong memory: with {} values per series, a Hurst exponent of {h:.2} or more is told from independent noise with 80 % probability.\n", r.memory.values),
        None => format!("\nLong memory: {} values per series are too few to tell it from independent noise.\n", r.memory.values),
    };
    o += &format!("\n## Quality of the data\n\n{}: {} series without findings, {} with warnings, {} not usable.", r.data.verdict, r.data.pass, r.data.warn, r.data.fail);
    if !r.data.findings.is_empty() {
        o += &format!(" Found: {}.", r.data.findings.join(", ").replace('_', " "));
    }
    o += &format!("\n\n## Origin\n\n| | |\n|---|---|\n| Program | {}, profile {} |\n| {} | `{}` |\n", r.program, r.profile, r.input.name, r.input.sha256);
    for a in &r.attachments {
        o += &format!("| {} | `{}` |\n", a.name, a.sha256);
    }
    o += &format!("| Result | `{}` |\n\nThis receipt describes the calibration data. It does not certify the benchmark itself.\n", r.result_sha256);
    o
}

/// Flat table, one row per qubit and quantity, for data pipelines.
#[cfg(feature = "server")]
pub fn parquet(o: &Overlay) -> Result<Vec<u8>> {
    use parquet::data_type::{BoolType, ByteArray, ByteArrayType, DoubleType, Int32Type, Int64Type};
    use parquet::file::{metadata::KeyValue, properties::WriterProperties, writer::SerializedFileWriter};
    use std::sync::Arc;

    let schema = parquet::schema::parser::parse_message_type(
        "message overlay {
            REQUIRED BYTE_ARRAY device (UTF8);
            REQUIRED INT64 data_until (TIMESTAMP(MILLIS,true));
            REQUIRED INT32 qubit;
            REQUIRED BOOLEAN usable;
            OPTIONAL DOUBLE risk_score;
            REQUIRED BOOLEAN recent_shift;
            REQUIRED DOUBLE n_effective;
            REQUIRED BYTE_ARRAY quantity (UTF8);
            REQUIRED DOUBLE snapshot;
            REQUIRED INT64 measured_at (TIMESTAMP(MILLIS,true));
            REQUIRED DOUBLE level;
            REQUIRED INT32 quantity_n_values;
            REQUIRED DOUBLE quantity_n_effective;
            OPTIONAL DOUBLE quantity_risk;
            OPTIONAL BYTE_ARRAY quantity_shift (UTF8);
            OPTIONAL INT64 quantity_shift_at (TIMESTAMP(MILLIS,true));
        }",
    )?;
    let meta = [
        ("schema", o.schema.clone()),
        ("profile", o.profile.clone()),
        ("program", o.program.clone()),
        ("generated_at", o.generated_at.to_rfc3339()),
        ("source_sha256", o.source_sha256.clone()),
        ("risk_margin", o.risk_margin.to_string()),
        ("recent_days", o.recent_days.to_string()),
    ];
    let meta = meta.into_iter().map(|(k, v)| KeyValue::new(k.to_string(), v)).collect();
    let props = WriterProperties::builder().set_key_value_metadata(Some(meta)).build();
    let mut w = SerializedFileWriter::new(Vec::new(), Arc::new(schema), Arc::new(props))?;
    let mut group = w.next_row_group()?;

    let rows: Vec<(&QubitSignal, &QuantitySignal)> = o.qubits.iter().flat_map(|q| q.quantities.iter().map(move |x| (q, x))).collect();
    macro_rules! column {
        ($t:ty, $f:expr) => {{
            let mut c = group.next_column()?.expect("as many columns as in the schema");
            let v: Vec<_> = rows.iter().map($f).collect();
            c.typed::<$t>().write_batch(&v, None, None)?;
            c.close()?;
        }};
        (optional $t:ty, $f:expr) => {{
            let mut c = group.next_column()?.expect("as many columns as in the schema");
            let v: Vec<Option<_>> = rows.iter().map($f).collect();
            let def: Vec<i16> = v.iter().map(|x| x.is_some() as i16).collect();
            c.typed::<$t>().write_batch(&v.into_iter().flatten().collect::<Vec<_>>(), Some(&def), None)?;
            c.close()?;
        }};
    }
    column!(ByteArrayType, |_| ByteArray::from(o.device.as_str()));
    column!(Int64Type, |_| o.data_until.timestamp_millis());
    column!(Int32Type, |r| r.0.qubit as i32);
    column!(BoolType, |r| r.0.usable);
    column!(optional DoubleType, |r| r.0.risk_score);
    column!(BoolType, |r| r.0.recent_shift);
    column!(DoubleType, |r| r.0.n_effective);
    column!(ByteArrayType, |r| ByteArray::from(r.1.name.as_str()));
    column!(DoubleType, |r| r.1.snapshot);
    column!(Int64Type, |r| r.1.measured_at.timestamp_millis());
    column!(DoubleType, |r| r.1.level);
    column!(Int32Type, |r| r.1.n_values as i32);
    column!(DoubleType, |r| r.1.n_effective);
    column!(optional DoubleType, |r| r.1.risk);
    column!(optional ByteArrayType, |r| r.1.recent_shift.as_ref().map(|s| {
        ByteArray::from(match s.state { ShiftState::Confirmed => "confirmed", ShiftState::Suspected => "suspected" })
    }));
    column!(optional Int64Type, |r| r.1.recent_shift.as_ref().map(|s| s.at.timestamp_millis()));
    group.close()?;
    Ok(w.into_inner()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t0() -> DateTime<Utc> {
        "2026-01-01T06:00:00Z".parse().unwrap()
    }
    fn day(d: i64) -> DateTime<Utc> {
        t0() + Duration::days(d)
    }
    fn profile() -> Profile {
        Profile::builtin("superconducting").unwrap()
    }

    /// T1 and readout error of `qubits` qubits; `log(qubit, day)` is added to log(value) as "worse".
    fn device(qubits: u32, days: usize, hurst: f64, seed: u64, log: impl Fn(u32, usize) -> f64) -> Vec<Record> {
        let mut out = Vec::new();
        for q in 0..qubits {
            for (k, (param, base, sign)) in [("t1", 1e-4, -1.0), ("readout_error", 0.01, 1.0)].into_iter().enumerate() {
                let z = generate_colored_noise(4096, hurst, seed * 1000 + 2 * q as u64 + k as u64);
                let sd = (z.iter().map(|v| v * v).sum::<f64>() / z.len() as f64).sqrt();
                for d in 0..days {
                    let v = 0.15 * z[d] / sd + sign * log(q, d);
                    out.push(Record { backend: "dev".into(), calibrated_at: day(d as i64).to_rfc3339(), qubit: q as i64, param: param.into(), value: base * v.exp() });
                }
            }
        }
        out
    }

    fn make(r: &[Record]) -> Overlay {
        overlays(r, &profile(), &Settings::default(), "00", day(400)).unwrap().remove(0)
    }

    fn check(r: &[Record], from: i64, to: i64, used: &[u32]) -> RunCheck {
        let h = Duration::hours(1);
        check_run(r, "dev", &profile(), &Settings::default(), day(from) + h, day(to) + h, used).unwrap()
    }

    #[test]
    fn quiet_device() {
        let o = make(&device(20, 200, 0.5, 1, |_, _| 0.0));
        assert_eq!((o.qubits.len(), o.device_shifts.len()), (20, 0));
        assert!(o.qubits.iter().all(|q| q.usable && q.n_effective > 40.0));
        assert!(o.qubits.iter().filter(|q| q.recent_shift).count() <= 1);
        assert_eq!(o.data_until, day(199));
    }

    #[test]
    fn device_shift_is_found_at_every_age() {
        for (ago, state) in [(3, ShiftState::Suspected), (6, ShiftState::Confirmed), (12, ShiftState::Confirmed)] {
            let o = make(&device(20, 200, 0.5, 2, |_, d| if d >= 200 - ago { 0.8 } else { 0.0 }));
            assert_eq!(o.device_shifts.len(), 1, "{ago} days ago: {:?}", o.device_shifts);
            assert_eq!(o.device_shifts[0].state, state, "{ago} days ago");
            assert!((o.device_shifts[0].at - day(200 - ago as i64)).num_days().abs() <= 1, "{:?}", o.device_shifts);
            assert!(o.device_shifts[0].qubits >= 15);
            let s = o.qubits[0].quantities.iter().find_map(|q| q.recent_shift.clone()).unwrap();
            assert!(s.device_wide && s.worse == Some(true));
            assert!(o.qubits[0].recent_shift);
        }
        // an old one is history
        let o = make(&device(20, 200, 0.5, 2, |_, d| if d >= 120 { 0.8 } else { 0.0 }));
        assert!(o.device_shifts.is_empty() && o.qubits.iter().filter(|q| q.recent_shift).count() <= 1);
        assert!(o.qubits.iter().all(|q| q.quantities.iter().all(|x| x.n_effective <= 81.0)));
    }

    #[test]
    fn local_shift_is_not_device_wide() {
        let o = make(&device(20, 200, 0.5, 3, |q, d| if q == 4 && d >= 188 { 0.8 } else { 0.0 }));
        assert!(o.device_shifts.is_empty());
        let s = o.qubits[4].quantities[0].recent_shift.clone().unwrap();
        assert!(!s.device_wide && s.state == ShiftState::Confirmed);
    }

    /// What the score promises must happen that often.
    #[test]
    fn risk_is_calibrated() {
        for (hurst, drift, name) in [(0.5, false, "independent"), (0.8, false, "long memory"), (0.5, true, "random walk")] {
            let mut bins = [(0.0, 0.0, 0usize); 4];
            for seed in 0..12 {
                let mut r = device(12, 260, hurst, 50 + seed, |_, _| 0.0);
                if drift {
                    for q in 0..12 {
                        for p in ["t1", "readout_error"] {
                            let (mut sum, mut first) = (0.0, true);
                            for x in r.iter_mut().filter(|x| x.qubit == q && x.param == p) {
                                let base: f64 = if p == "t1" { 1e-4 } else { 0.01 };
                                if !first {
                                    sum += (x.value / base).ln();
                                }
                                first = false;
                                x.value = base * sum.exp();
                            }
                        }
                    }
                }
                for end in [150, 180, 210, 240] {
                    let seen: Vec<Record> = r.iter().filter(|x| parse_time(&x.calibrated_at).unwrap() <= day(end)).cloned().collect();
                    for q in make(&seen).qubits {
                        for x in &q.quantities {
                            let next = r.iter().find(|n| n.qubit == q.qubit as i64 && n.param == x.name && n.calibrated_at == day(end + 1).to_rfc3339()).unwrap();
                            let ratio = if x.name == "t1" { x.snapshot / next.value } else { next.value / x.snapshot };
                            let b = &mut bins[((x.risk.unwrap() * 4.0) as usize).min(3)];
                            b.0 += x.risk.unwrap();
                            b.1 += (ratio > 1.0 + RISK_MARGIN) as u8 as f64;
                            b.2 += 1;
                        }
                    }
                }
            }
            for (p, hits, n) in bins {
                if n >= 60 {
                    let (p, f) = (p / n as f64, hits / n as f64);
                    println!("{name}: promised {p:.2}, happened {f:.2} ({n})");
                    assert!((p - f).abs() < 0.10, "{name}: promised {p:.2}, happened {f:.2} ({n})");
                }
            }
        }
    }

    #[test]
    fn thin_stale_and_missing_data_are_named() {
        let mut r = device(6, 60, 0.5, 4, |_, _| 0.0);
        let last_good = r.iter().find(|x| x.qubit == 1 && x.param == "t1" && x.calibrated_at == day(30).to_rfc3339()).unwrap().value;
        r.retain(|x| !(x.qubit == 0 && parse_time(&x.calibrated_at).unwrap() < day(50)));
        r.retain(|x| !(x.qubit == 2 && x.param == "t1"));
        for x in r.iter_mut().filter(|x| x.qubit == 1 && x.param == "t1" && parse_time(&x.calibrated_at).unwrap() > day(30)) {
            x.value = last_good; // repeated for a month
        }
        let o = make(&r);
        assert_eq!(o.qubits[0].reasons, [Gap::TooFewValues]);
        assert_eq!(o.qubits[1].reasons, [Gap::StaleValue]);
        assert_eq!(o.qubits[1].quantities.iter().find(|x| x.name == "t1").unwrap().measured_at, day(30));
        assert_eq!(o.qubits[2].reasons, [Gap::MissingQuantity]);
        assert!(o.qubits[3].usable && o.qubits[0].risk_score.is_none());
    }

    #[test]
    fn latest_data_count_after_a_long_gap() {
        // 100 days, half a year of silence, then 30 days at another level
        let mut r = device(6, 130, 0.5, 5, |_, d| if d >= 100 { 0.8 } else { 0.0 });
        for x in &mut r {
            let t = parse_time(&x.calibrated_at).unwrap();
            if t >= day(100) {
                x.calibrated_at = (t + Duration::days(180)).to_rfc3339();
            }
        }
        let o = make(&r);
        assert_eq!(o.data_until, day(309));
        let t1 = &o.qubits[0].quantities.iter().find(|x| x.name == "t1").unwrap();
        assert!(t1.level < 0.6e-4 && t1.measured_at == day(309), "{t1:?}");
    }

    #[test]
    fn unknown_quantities_only() {
        let mut r = device(4, 60, 0.5, 6, |_, _| 0.0);
        r.iter_mut().for_each(|x| x.param = format!("my_{}", x.param));
        let o = make(&r);
        assert!(o.qubits.iter().all(|q| q.reasons == [Gap::NotRated]));
    }

    #[test]
    fn run_check_verdicts() {
        let shifted = device(20, 200, 0.5, 7, |_, d| if d >= 150 { 0.8 } else { 0.0 });
        let c = check(&shifted, 140, 160, &[]);
        assert_eq!((c.verdict, c.provisional), (RunVerdict::Affected, false));
        assert!(c.findings.iter().any(|f| f.kind == FindingKind::DeviceShift && (f.at.unwrap() - day(150)).num_days().abs() <= 1));
        assert_eq!(check(&shifted, 100, 130, &[]).verdict, RunVerdict::Clean);
        assert_eq!(check(&shifted, 160, 190, &[]).verdict, RunVerdict::Clean);

        // two days after the shift, which is too fresh to be confirmed
        let fresh = device(20, 153, 0.5, 7, |_, d| if d >= 150 { 0.8 } else { 0.0 });
        let c = check(&fresh, 140, 152, &[]);
        assert_eq!(c.verdict, RunVerdict::Affected);
        assert_eq!(c.findings[0].kind, FindingKind::DeviceChange);

        // slow drift of the whole device without a jump
        let drift = device(20, 200, 0.5, 8, |_, d| 0.012 * d.saturating_sub(100) as f64);
        assert_eq!(check(&drift, 110, 180, &[]).verdict, RunVerdict::Affected);

        // one qubit: matters only to a run that uses it
        let local = device(20, 200, 0.5, 9, |q, d| if q == 4 && d >= 150 { 0.8 } else { 0.0 });
        assert_eq!(check(&local, 140, 170, &[]).verdict, RunVerdict::Clean);
        assert_eq!(check(&local, 140, 170, &[1, 2]).verdict, RunVerdict::Clean);
        assert_eq!(check(&local, 140, 170, &[1, 4]).findings[0].qubits, [4]);
    }

    #[test]
    fn run_check_admits_what_it_cannot_know() {
        let r = device(10, 100, 0.5, 10, |_, _| 0.0);
        let c = check(&r, 50, 105, &[]);
        assert_eq!(c.verdict, RunVerdict::Unknown);
        assert!(c.note.unwrap().contains("before the run"));
        assert_eq!(check(&r, 2, 60, &[]).verdict, RunVerdict::Unknown, "nothing before the baseline");
        let c = check(&r, 50, 98, &[]);
        assert_eq!((c.verdict, c.provisional), (RunVerdict::Clean, true));
        let st = Settings::default();
        assert!(check_run(&r, "other", &profile(), &st, day(1), day(2), &[]).is_err());
        assert!(check_run(&r, "dev", &profile(), &st, day(2), day(2), &[]).is_err());
        assert!(check_run(&r, "dev", &profile(), &st, day(50), day(60), &[77]).is_err());
    }

    fn make_receipt(r: &[Record], used: &[u32], now: DateTime<Utc>) -> Receipt {
        let src = Source::new("dir/history.csv", b"x", vec![]);
        let bench = vec![FileHash { name: "bench.json".into(), sha256: sha256_hex(b"1") }];
        receipt(r, &src, "dev", &profile(), &Settings::default(), day(170), day(200), used, bench, now).unwrap()
    }

    #[test]
    fn receipt_is_reproducible_and_tamper_evident() {
        let r = device(10, 220, 0.5, 11, |_, _| 0.0);
        let a = make_receipt(&r, &[3], day(300));
        assert_eq!(a.result_sha256, make_receipt(&r, &[3], day(301)).result_sha256);
        assert_ne!(a.result_sha256, make_receipt(&r, &[4], day(300)).result_sha256);
        // survives the file, and stands a second calculation
        let a: Receipt = serde_json::from_str(&serde_json::to_string_pretty(&a).unwrap()).unwrap();
        let src = Source::new("other/name.csv", b"x", vec![]);
        let verify = |a: &Receipt, src: &Source, at: &[FileHash]| verify_receipt(a, &r, src, &profile(), &Settings::default(), at).unwrap();
        assert_eq!(verify(&a, &src, &a.attachments.clone()), Vec::<String>::new());
        assert!(verify(&a, &Source::new("history.csv", b"y", vec![]), &[])[0].starts_with("input"));
        assert!(verify(&a, &src, &[FileHash { name: "bench.json".into(), sha256: "0".into() }])[0].contains("changed"));

        let mut b = a.clone();
        b.check.verdict = RunVerdict::Affected;
        assert!(verify(&b, &src, &[])[0].contains("was changed"));
        // a forger who also corrects the hash is caught by the second calculation
        b.result_sha256 = content_hash(&b).unwrap();
        assert_eq!(verify(&b, &src, &[]), ["check: computed again, the result is different"]);
        assert!(receipt_text(&a).contains("No change found"));
    }

    /// The stated limits hold: changes of that size are found in about 80 %.
    #[test]
    fn stated_limits_are_true() {
        for hurst in [0.5, 0.75] {
            let runs = 80;
            let (mut found_all, mut found_one) = (0, 0);
            for seed in 0..runs {
                let quiet = device(12, 220, hurst, 500 + seed, |_, _| 0.0);
                let h = Duration::hours(1);
                let (l, _) = limits(&quiet, "dev", &profile(), &Settings::default(), day(170) + h, day(200) + h, &[3]);
                let l = l.iter().find(|l| l.quantity == "t1").unwrap();
                let hit = |size: f64, only: Option<u32>| {
                    // T1 falls slowly, so that only the comparison of the levels can find it
                    let changed: Vec<Record> = quiet.iter().cloned().map(|mut x| {
                        let d = (parse_time(&x.calibrated_at).unwrap() - day(0)).num_days();
                        if x.param == "t1" && only.map_or(true, |q| x.qubit == q as i64) {
                            x.value *= (-(1.0 + size).ln() * ((d - 171) as f64 / 25.0).clamp(0.0, 1.0)).exp();
                        }
                        x
                    }).collect();
                    let c = check(&changed, 170, 200, if only.is_some() { &[3] } else { &[] });
                    c.findings.iter().any(|f| f.quantities.iter().any(|q| q == "t1"))
                };
                found_all += hit(l.all_qubits.unwrap(), None) as usize;
                found_one += hit(l.single_qubit.unwrap(), Some(3)) as usize;
            }
            println!("H = {hurst}: found on all qubits {found_all} of {runs}, on one {found_one} of {runs}");
            assert!(found_all * 10 >= runs as usize * 7 && found_one * 10 >= runs as usize * 7, "H = {hurst}: {found_all}, {found_one} of {runs}");
        }
    }

    /// Against Table "Test A" of the preprint: 81 % at H = 0.65 with 365 values,
    /// 75 % at 0.70 with 180, 94 % at 0.65 (and 71 % at 0.60) with 730.
    #[test]
    fn memory_limit_agrees_with_the_preprint() {
        assert!([Some(0.65), Some(0.7)].contains(&memory_limit(365).min_hurst), "{:?}", memory_limit(365));
        assert!([Some(0.7), Some(0.75)].contains(&memory_limit(180).min_hurst), "{:?}", memory_limit(180));
        assert_eq!(memory_limit(730).min_hurst, Some(0.65));
        assert_eq!(memory_limit(30).min_hurst, None);
    }

    #[test]
    fn quiet_devices_rarely_raise_an_alarm() {
        for hurst in [0.5, 0.75] {
            let mut alarms = 0;
            for seed in 0..60 {
                let r = device(20, 220, hurst, 200 + seed, |_, _| 0.0);
                alarms += (check(&r, 170, 200, &[]).verdict == RunVerdict::Affected) as usize;
            }
            println!("H = {hurst}: {alarms} false alarms in 60");
            assert!(alarms <= 3, "H = {hurst}: {alarms} of 60");
        }
    }
}
