//! Audit of a calibration history: are the data good enough for conclusions,
//! and what can the shift detection find in data like these?
//!
//! The verdicts rate the data, not the qubits. Everything is computed at
//! import from the raw values with the rules of the analysis itself, so the
//! report counts exactly what the analysis filled in, clipped or left out.
//! Simulations use fixed seeds: the same file with the same configuration
//! gives the same report (`result_sha256` covers all of it except the time of
//! the import and the name of the file).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use emmy_noether_core::generate_colored_noise;
use emmy_noether_core::level_shift::{detect_level_shifts, detect_level_shifts_refined, mad_sigma, median};
use serde::{Deserialize, Serialize};

use crate::analysis::{self, Event, Record, SeriesResult, Settings};
use crate::hash::sha256_hex;
use crate::profiles::{ParamSpec, Profile, Transform};

pub const SCHEMA: &str = "emmy-noether-audit/1";
/// Simulated series per quantity and question.
const SIMULATIONS: usize = 200;
const SEED: u64 = 20_260_101;
/// A shift is stable if a detection with this much larger penalty finds it too.
const STRICT: f64 = 1.5;
/// Wanted probability of finding a shift.
const POWER: f64 = 0.8;
/// Size of the shift (in standard deviations of the noise) for which the necessary length is given.
const REFERENCE_STEP: f64 = 2.0;

/// Limits behind the verdicts; part of the report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rules {
    /// Fewer bins than two minimum segments: no shift can be detected.
    pub fail_below_bins: usize,
    /// More of the used series interpolated than this: no conclusion.
    pub fail_interpolated: f64,
    /// Fewer bins: no statement about persistence.
    pub warn_below_bins: usize,
    pub warn_interpolated: f64,
    /// Share of the measured bins outside the longest gap-free piece.
    pub warn_discarded: f64,
    pub warn_clipped: f64,
    /// The same value in this many consecutive bins: probably copied, not measured.
    pub warn_repeats: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Finding {
    TooShort,
    Constant,
    MostlyInterpolated,
    ShortForPersistence,
    Interpolated,
    Discarded,
    ConflictingDuplicates,
    InvalidValues,
    ImplausibleUnit,
    Outliers,
    Repeats,
    FutureTimes,
}

impl Finding {
    pub fn verdict(self) -> Verdict {
        match self {
            Finding::TooShort | Finding::Constant | Finding::MostlyInterpolated => Verdict::Fail,
            _ => Verdict::Warn,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeriesAudit {
    pub qubit: i64,
    pub param: String,
    pub verdict: Verdict,
    pub findings: Vec<Finding>,
    /// Values in the file.
    pub values: usize,
    /// Same time and same value as another row.
    pub duplicates: usize,
    /// Same time, but another value.
    pub conflicts: usize,
    /// Values the quantity cannot take, e.g. a negative T1; left out.
    pub invalid: usize,
    /// Valid values replaced by a later one of the same bin.
    pub superseded: usize,
    /// Bins from the first to the last value, and how many of them have one.
    pub bins: usize,
    pub measured: usize,
    pub longest_gap: usize,
    /// Bins of the piece used for the analysis, how many of them have a new
    /// measurement, and how many are interpolated.
    pub used: usize,
    #[serde(default)]
    pub fresh: usize,
    pub interpolated: usize,
    /// Measured bins outside of that piece.
    pub discarded: usize,
    pub clipped: usize,
    /// Longest run of bins with exactly the same value.
    pub longest_repeat: usize,
    pub shifts: usize,
    pub stable_shifts: usize,
}

/// What the detection can do with series like those of one quantity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PowerCheck {
    pub param: String,
    pub series: usize,
    /// Typical length and scaling exponent of the simulated series.
    pub bins: usize,
    pub hurst: f64,
    /// Exponent of 1 or more after removal of the shifts: the quantity wanders,
    /// more than the simulation covers, and shifts are mostly steps of that.
    pub drifting: bool,
    /// Share of series without any shift in which one is reported.
    pub false_rate: f64,
    /// Smallest shift (standard deviations) found with 80 % probability in the
    /// middle of the series; none up to 5.
    pub min_step_sd: Option<f64>,
    /// The same as relative change (log, logit: of the value or its error) or
    /// as difference in the unit of the file.
    pub min_change: Option<f64>,
    /// Bins needed to find a shift of two standard deviations.
    pub bins_needed: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Shifts {
    pub total: usize,
    pub device_wide: usize,
    pub local: usize,
    /// Also found with a 1.5 times larger penalty.
    pub stable: usize,
    /// Series that would show a shift by chance if none had any.
    pub expected_false: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Trail {
    pub file: String,
    pub file_sha256: String,
    pub file_bytes: usize,
    /// How the columns were read.
    pub columns: Vec<String>,
    pub program: String,
    pub config: serde_json::Value,
    pub config_sha256: String,
    pub imported_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Audit {
    pub schema: String,
    pub device: String,
    pub verdict: Verdict,
    pub first: DateTime<Utc>,
    pub last: DateTime<Utc>,
    pub step_s: i64,
    pub rules: Rules,
    pub series: Vec<SeriesAudit>,
    pub shifts: Shifts,
    pub power: Vec<PowerCheck>,
    pub trail: Trail,
    pub result_sha256: String,
}

/// The imported file, for the audit trail.
#[derive(Debug, Clone, Default)]
pub struct Source {
    pub name: String,
    pub sha256: String,
    pub bytes: usize,
    pub columns: Vec<String>,
}

impl Source {
    pub fn new(name: &str, data: &[u8], columns: Vec<String>) -> Source {
        Source { name: name.into(), sha256: sha256_hex(data), bytes: data.len(), columns }
    }
}

fn rules(profile: &Profile, s: &Settings) -> Rules {
    Rules {
        fail_below_bins: 2 * profile.min_segment_bins,
        fail_interpolated: 0.6,
        warn_below_bins: s.min_len_for_alpha,
        warn_interpolated: 0.3,
        warn_discarded: 0.1,
        warn_clipped: 0.02,
        warn_repeats: 5,
    }
}

/// Four significant digits: enough for a report, and the same on every platform.
fn round(v: f64) -> f64 {
    format!("{v:.3e}").parse().unwrap_or(v)
}

fn detect(x: &[f64], profile: &Profile, penalty: f64) -> Vec<usize> {
    if profile.refine_shifts {
        detect_level_shifts_refined(x, profile.min_segment_bins, penalty).breaks
    } else {
        detect_level_shifts(x, profile.min_segment_bins, penalty).breaks
    }
}

type Point = (DateTime<Utc>, f64);

fn audit_series(
    qubit: i64,
    spec: &ParamSpec,
    points: &[Point],
    result: Option<&SeriesResult>,
    now: DateTime<Utc>,
    profile: &Profile,
    s: &Settings,
    r: &Rules,
) -> SeriesAudit {
    let mut pts = points.to_vec();
    pts.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let (mut duplicates, mut conflicts) = (0, 0);
    for w in pts.windows(2) {
        if w[0].0 == w[1].0 {
            if w[0].1 == w[1].1 {
                duplicates += 1;
            } else {
                conflicts += 1;
            }
        }
    }
    let valid: Vec<Point> = pts.iter().filter(|p| spec.transform.accepts(p.1)).copied().collect();
    let bin = |t: DateTime<Utc>| t.timestamp().div_euclid(profile.step_s);
    let filled: BTreeSet<i64> = valid.iter().map(|p| bin(p.0)).collect();
    let bins = match (filled.first(), filled.last()) {
        (Some(a), Some(b)) => (b - a + 1) as usize,
        _ => 0,
    };
    let at: Vec<i64> = filled.iter().copied().collect();
    let longest_gap = at.windows(2).map(|w| (w[1] - w[0] - 1) as usize).max().unwrap_or(0);

    let mut a = SeriesAudit {
        qubit,
        param: spec.name.clone(),
        verdict: Verdict::Pass,
        findings: vec![],
        values: pts.len(),
        duplicates,
        conflicts,
        invalid: pts.len() - valid.len(),
        superseded: valid.len() - filled.len(),
        bins,
        measured: filled.len(),
        longest_gap,
        used: 0,
        fresh: 0,
        interpolated: 0,
        discarded: 0,
        clipped: 0,
        longest_repeat: 0,
        shifts: 0,
        stable_shifts: 0,
    };
    let mut f = Vec::new();
    if let Some(x) = result {
        let start = bin(x.start);
        let end = start + x.values.len() as i64;
        let inside = filled.range(start..end).count();
        a.used = x.values.len();
        a.fresh = x.fresh.len();
        a.interpolated = a.used - inside;
        a.discarded = filled.len() - inside;
        a.clipped = x.values.iter().zip(&x.tv).filter(|(v, t)| (x.transform.apply(**v) - **t).abs() > 1e-9).count();
        // measured bins only: interpolation between equal values is no repeat
        let mut run: (usize, Option<f64>) = (0, None);
        for (i, v) in x.values.iter().enumerate() {
            if filled.contains(&(start + i as i64)) {
                run = if run.1 == Some(*v) { (run.0 + 1, run.1) } else { (1, Some(*v)) };
                a.longest_repeat = a.longest_repeat.max(run.0);
            }
        }
        a.shifts = x.breaks.len();
        let new: Vec<f64> = x.fresh.iter().map(|i| x.tv[*i]).collect();
        let strict: Vec<usize> = detect(&new, profile, s.penalty_factor * STRICT).into_iter().map(|b| x.fresh[b]).collect();
        let near = (profile.min_segment_bins / 4).max(2) as i64;
        a.stable_shifts = x.breaks.iter().filter(|b| strict.iter().any(|c| (**b as i64 - *c as i64).abs() <= near)).count();
        if a.used >= r.fail_below_bins && x.values.iter().all(|v| *v == x.values[0]) {
            f.push(Finding::Constant);
        }
    }
    let share = |n: usize, of: usize| if of == 0 { 0.0 } else { n as f64 / of as f64 };
    if a.used < r.fail_below_bins || (a.fresh < r.fail_below_bins && !f.contains(&Finding::Constant)) {
        f.push(Finding::TooShort);
    } else if a.fresh < r.warn_below_bins && !f.contains(&Finding::Constant) {
        f.push(Finding::ShortForPersistence);
    }
    let filled_in = share(a.interpolated, a.used);
    if filled_in > r.fail_interpolated {
        f.push(Finding::MostlyInterpolated);
    } else if filled_in > r.warn_interpolated {
        f.push(Finding::Interpolated);
    }
    let checks = [
        (share(a.discarded, a.measured) > r.warn_discarded, Finding::Discarded),
        (a.conflicts > 0, Finding::ConflictingDuplicates),
        (a.invalid > 0, Finding::InvalidValues),
        (share(a.clipped, a.used) > r.warn_clipped, Finding::Outliers),
        (a.longest_repeat >= r.warn_repeats && !f.contains(&Finding::Constant), Finding::Repeats),
        (pts.last().is_some_and(|p| p.0 > now + chrono::Duration::days(1)), Finding::FutureTimes),
    ];
    f.extend(checks.into_iter().filter(|c| c.0).map(|c| c.1));
    if let (Some([lo, hi]), false) = (spec.plausible_range(), valid.is_empty()) {
        let m = median(&valid.iter().map(|p| p.1).collect::<Vec<_>>());
        if !(lo..=hi).contains(&m) {
            f.push(Finding::ImplausibleUnit);
        }
    }
    f.sort_unstable();
    a.verdict = f.iter().map(|x| x.verdict()).max().unwrap_or(Verdict::Pass);
    a.findings = f;
    a
}

fn power_check(spec: &ParamSpec, series: &[&SeriesResult], profile: &Profile, s: &Settings) -> Option<PowerCheck> {
    let mut lengths: Vec<usize> = series.iter().map(|x| x.fresh.len()).collect();
    lengths.sort_unstable();
    let bins = *lengths.get(lengths.len() / 2)?;
    let alphas: Vec<f64> = series.iter().filter_map(|x| x.alpha_corr).collect();
    // independent noise if the series are too short to tell; the simulation needs H < 1
    let hurst = if alphas.is_empty() { 0.5 } else { (median(&alphas).clamp(0.5, 0.95) * 100.0).round() / 100.0 };
    let min = 2 * profile.min_segment_bins;
    let noise = |n: usize| -> Vec<Vec<f64>> { (0..SIMULATIONS as u64).map(|i| generate_colored_noise(n, hurst, SEED + i)).collect() };
    let near = profile.min_segment_bins as i64;
    // a shift counts as found if it is reported within one minimum segment
    let power = |base: &[Vec<f64>], step: f64| {
        let hits = base.iter().filter(|x| {
            let mid = x.len() / 2;
            let y: Vec<f64> = x.iter().enumerate().map(|(i, v)| if i >= mid { v + step } else { *v }).collect();
            detect(&y, profile, s.penalty_factor).iter().any(|b| (*b as i64 - mid as i64).abs() <= near)
        });
        hits.count() as f64 / base.len() as f64
    };
    let mut out = PowerCheck {
        param: spec.name.clone(),
        series: series.len(),
        bins,
        hurst,
        drifting: !alphas.is_empty() && median(&alphas) >= 1.0,
        false_rate: 0.0,
        min_step_sd: None,
        min_change: None,
        bins_needed: None,
    };
    if bins >= min {
        let base = noise(bins);
        let false_ones = base.iter().filter(|x| !detect(x, profile, s.penalty_factor).is_empty()).count();
        out.false_rate = false_ones as f64 / base.len() as f64;
        out.min_step_sd = (2..=20).map(|k| k as f64 * 0.25).find(|d| power(&base, *d) >= POWER);
    }
    let sds: Vec<f64> = series
        .iter()
        .map(|x| mad_sigma(&x.fresh.iter().map(|i| x.tv[*i] - x.seg_means[*i]).collect::<Vec<_>>()))
        .collect();
    let sd = median(&sds);
    out.min_change = out.min_step_sd.map(|d| {
        round(match spec.transform {
            Transform::Log | Transform::Logit => (d * sd).exp() - 1.0,
            Transform::None => d * sd,
        })
    });
    out.bins_needed = [2, 3, 4, 5, 6, 8, 10, 12, 15, 18, 24, 36]
        .iter()
        .map(|m| m * profile.min_segment_bins)
        .find(|n| power(&noise(*n), REFERENCE_STEP) >= POWER);
    Some(out)
}

/// One report per device.
pub fn audit(
    source: &Source,
    records: &[Record],
    results: &[SeriesResult],
    events: &[Event],
    profile: &Profile,
    s: &Settings,
    now: DateTime<Utc>,
) -> Vec<Audit> {
    let r = rules(profile, s);
    let mut points: BTreeMap<(&str, &str, i64), Vec<Point>> = BTreeMap::new();
    for rec in records {
        if let Some(t) = analysis::parse_time(&rec.calibrated_at) {
            points.entry((&rec.backend, &rec.param, rec.qubit)).or_default().push((t, rec.value));
        }
    }
    let config = serde_json::json!({
        "profile": profile.name,
        "resolution_s": profile.step_s,
        "max_gap_bins": profile.max_gap_bins,
        "min_segment_bins": profile.min_segment_bins,
        "sync_window_s": profile.sync_window_s,
        "two_pass_detection": profile.refine_shifts,
        "penalty_factor": s.penalty_factor,
        "sync_fraction": s.sync_fraction,
        "min_bins_for_persistence": s.min_len_for_alpha,
        "clipping_sd": 6.0,
        "strict_penalty_factor": s.penalty_factor * STRICT,
        "simulations": SIMULATIONS,
        "seed": SEED,
        "rules": r,
        "transforms": profile.params.iter().map(|p| (p.name.clone(), p.transform.as_str().into())).collect::<serde_json::Map<_, _>>(),
    });
    let config_sha256 = sha256_hex(config.to_string().as_bytes());

    let mut devices: Vec<&str> = results.iter().map(|x| x.backend.as_str()).collect();
    devices.sort_unstable();
    devices.dedup();
    devices
        .into_iter()
        .map(|device| {
            let mine: Vec<&SeriesResult> = results.iter().filter(|x| x.backend == device).collect();
            let mut names: Vec<&str> = points.keys().filter(|k| k.0 == device).map(|k| k.1).collect();
            names.dedup();
            // order of the profile, other quantities after them
            names.sort_by_key(|n| profile.params.iter().position(|p| p.name == *n).unwrap_or(usize::MAX));
            let (mut series, mut power) = (Vec::new(), Vec::new());
            let (mut expected, mut first, mut last) = (0.0, DateTime::<Utc>::MAX_UTC, DateTime::<Utc>::MIN_UTC);
            for name in names {
                let spec = profile.spec(name).cloned().unwrap_or_else(|| ParamSpec::unknown(name));
                for ((d, p, q), pts) in &points {
                    if *d == device && *p == name {
                        let res = mine.iter().find(|x| x.qubit == *q && x.param == name).copied();
                        series.push(audit_series(*q, &spec, pts, res, now, profile, s, &r));
                        first = first.min(pts.iter().map(|p| p.0).min().unwrap());
                        last = last.max(pts.iter().map(|p| p.0).max().unwrap());
                    }
                }
                let of: Vec<&SeriesResult> = mine.iter().filter(|x| x.param == name).copied().collect();
                if let Some(c) = power_check(&spec, &of, profile, s) {
                    let long_enough = of.iter().filter(|x| x.values.len() >= r.fail_below_bins).count();
                    expected += c.false_rate * long_enough as f64;
                    power.push(c);
                }
            }
            let count = |v: Verdict| series.iter().filter(|x| x.verdict == v).count();
            let verdict = if 2 * count(Verdict::Fail) > series.len() {
                Verdict::Fail
            } else if 10 * count(Verdict::Pass) >= 9 * series.len() && count(Verdict::Fail) == 0 {
                Verdict::Pass
            } else {
                Verdict::Warn
            };
            let ev = events.iter().filter(|e| e.backend == device);
            let device_wide = ev.clone().filter(|e| e.synchronous).count();
            let total = ev.count();
            let mut a = Audit {
                schema: SCHEMA.into(),
                device: device.into(),
                verdict,
                first,
                last,
                step_s: profile.step_s,
                rules: r.clone(),
                shifts: Shifts {
                    total,
                    device_wide,
                    local: total - device_wide,
                    stable: series.iter().map(|x| x.stable_shifts).sum(),
                    expected_false: round(expected),
                },
                series,
                power,
                trail: Trail {
                    file_sha256: source.sha256.clone(),
                    file_bytes: source.bytes,
                    columns: source.columns.clone(),
                    program: format!("emmy-noether {}", env!("CARGO_PKG_VERSION")),
                    config: config.clone(),
                    config_sha256: config_sha256.clone(),
                    ..Default::default()
                },
                result_sha256: String::new(),
            };
            a.result_sha256 = sha256_hex(serde_json::to_string(&a).expect("plain data").as_bytes());
            a.trail.file = source.name.rsplit(['/', '\\']).next().unwrap_or(&source.name).into();
            a.trail.imported_at = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
            a
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(d: i64) -> String {
        (analysis::parse_time("2026-01-01").unwrap() + chrono::Duration::days(d)).to_rfc3339()
    }
    fn rec(q: i64, d: i64, value: f64) -> Record {
        Record { backend: "dev".into(), calibrated_at: day(d), qubit: q, param: "t1".into(), value }
    }
    fn series(q: i64, n: i64) -> Vec<Record> {
        generate_colored_noise(n as usize, 0.5, q as u64).iter().enumerate().map(|(d, z)| rec(q, d as i64, 1e-4 * (0.1 * z).exp())).collect()
    }
    fn run(r: &[Record]) -> Audit {
        let (p, s) = (Profile::builtin("superconducting").unwrap(), Settings::default());
        let (res, _, _) = analysis::analyse_all(r, &p, &s);
        let ev = analysis::events(&res, &p, &s);
        audit(&Source::new("a/b.csv", b"abc", vec![]), r, &res, &ev, &p, &s, analysis::parse_time("2027-12-01").unwrap()).remove(0)
    }

    #[test]
    fn finds_every_planted_defect() {
        let mut r = series(0, 200); // clean
        r.extend(series(1, 30)); // too short
        r.extend(series(2, 80)); // short for persistence
        // 3: 20-day hole near the start, a duplicate, a conflict, a negative value
        r.extend(series(3, 200).into_iter().filter(|x| !(day(40)..day(60)).contains(&x.calibrated_at)));
        r.push(rec(3, 0, series(3, 200)[0].value));
        r.push(rec(3, 1, 5e-5));
        r.push(rec(3, 2, -1.0));
        // 4: every value copied for eight days
        r.extend(series(4, 200).into_iter().enumerate().map(|(d, x)| rec(4, d as i64, if d < 8 { 1e-4 } else { x.value })));
        r.extend((0..200).map(|d| rec(5, d, 1e-4))); // constant
        r.extend(series(6, 200).into_iter().step_by(3)); // two of three days interpolated
        r.extend(series(7, 200).into_iter().map(|x| Record { value: x.value * 1e6, ..x })); // µs instead of s
        let a = run(&r);
        let f = |q: i64| a.series.iter().find(|x| x.qubit == q).unwrap();
        use Finding::*;
        assert_eq!((f(0).verdict, f(0).findings.len()), (Verdict::Pass, 0), "{:?}", f(0));
        assert_eq!(f(1).findings, [TooShort]);
        assert_eq!(f(2).findings, [ShortForPersistence]);
        assert_eq!(f(3).findings, [Discarded, ConflictingDuplicates, InvalidValues]);
        assert_eq!((f(3).duplicates, f(3).conflicts, f(3).invalid, f(3).longest_gap, f(3).discarded), (1, 2, 1, 20, 40), "the negative value conflicts too");
        assert_eq!((f(3).bins, f(3).measured, f(3).used), (200, 180, 140));
        assert_eq!((f(4).findings.as_slice(), f(4).longest_repeat), ([Repeats].as_slice(), 8));
        assert_eq!((f(5).verdict, f(5).findings.as_slice()), (Verdict::Fail, [Constant].as_slice()));
        assert_eq!((f(6).verdict, f(6).findings.as_slice()), (Verdict::Fail, [MostlyInterpolated, ShortForPersistence].as_slice()));
        assert_eq!(f(7).findings, [ImplausibleUnit]);
        assert_eq!(a.verdict, Verdict::Warn);
    }

    #[test]
    fn power_matches_the_detector() {
        // independent noise, one year: rare false shifts, a step of 1 sd is found
        let r: Vec<Record> = (0..4).flat_map(|q| series(q, 365)).collect();
        let a = run(&r);
        assert_eq!(a.verdict, Verdict::Pass);
        let p = &a.power[0];
        assert_eq!((p.param.as_str(), p.series, p.bins), ("t1", 4, 365));
        assert!(p.hurst < 0.62 && p.false_rate <= 0.03, "{p:?}");
        assert!(p.min_step_sd.is_some_and(|d| (0.5..=1.5).contains(&d)), "{p:?}");
        // noise of 10 %: the detectable change is of that order
        assert!(p.min_change.is_some_and(|c| (0.04..0.2).contains(&c)), "{p:?}");
        // power grows with the length; two sd need more than the minimum of 40 days
        assert!(p.bins_needed.is_some_and(|n| (40..=160).contains(&n)), "{p:?}");
    }

    #[test]
    fn report_is_reproducible() {
        let r = series(0, 150);
        let (a, b) = (run(&r), run(&r));
        assert_eq!(a.result_sha256, b.result_sha256);
        assert_eq!((a.trail.file.as_str(), a.trail.file_sha256.as_str()), ("b.csv", sha256_hex(b"abc").as_str()));
        let mut other = r.clone();
        other[10].value *= 5.0;
        assert_ne!(a.result_sha256, run(&other).result_sha256);
        // survives storage
        let j = serde_json::to_string(&a).unwrap();
        assert_eq!(serde_json::to_string(&serde_json::from_str::<Audit>(&j).unwrap()).unwrap(), j);
    }
}
