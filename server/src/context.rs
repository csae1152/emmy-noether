//! Readings of the surroundings of a device (cryostat, laser, electronics) and
//! log entries, compared with the device-wide events of its qubits.
//!
//! A coincidence is not a cause, and with many channels something always
//! changes near any date. Every source therefore gets the probability that it
//! would match as often by chance: the changes of a source, each widened by
//! the window on both sides, cover a share c of the observed period; a random
//! date falls into it with probability c, so k or more matches of n events
//! have a binomial probability. It is corrected for the number of sources.

use chrono::{DateTime, Duration, Utc};
use emmy_noether_core::level_shift::{detect_level_shifts, mad_sigma, median};
use serde::{Deserialize, Serialize};

/// Penalty factor of the level-shift detection, as for calibration series.
const PENALTY: f64 = 8.0;
/// Excursions deviate by this many robust standard deviations.
const EXCURSION_SD: f64 = 8.0;
/// Below this (corrected) probability a source counts as related.
pub const SIGNIFICANT: f64 = 0.05;

/// Raw readings of one channel, as imported.
#[derive(Debug, Clone)]
pub struct Channel {
    pub backend: String,
    pub name: String,
    pub unit: String,
    pub points: Vec<(DateTime<Utc>, f64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub backend: String,
    pub time: DateTime<Utc>,
    pub text: String,
}

/// Change of a channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub time: DateTime<Utc>,
    pub before: f64,
    /// New level, or the most extreme value of an excursion.
    pub after: f64,
    /// Returned to the old level.
    pub excursion: bool,
}

/// Channel in equal time steps, with its changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Binned {
    pub name: String,
    pub unit: String,
    pub start: DateTime<Utc>,
    pub step_s: i64,
    /// Mean per bin; `None` without readings.
    pub values: Vec<Option<f64>>,
    pub changes: Vec<Change>,
}

impl Binned {
    pub fn end(&self) -> DateTime<Utc> {
        self.start + Duration::seconds(self.step_s * self.values.len() as i64)
    }
}

/// Bins a channel to a sixth of the device's resolution (or to that
/// resolution, or days, if it was read less often) and finds its changes.
pub fn analyse(ch: &Channel, device_step_s: i64) -> Option<Binned> {
    let mut pts = ch.points.clone();
    pts.sort_by_key(|p| p.0);
    let gaps: Vec<f64> = pts.windows(2).map(|w| (w[1].0 - w[0].0).num_seconds() as f64).filter(|g| *g > 0.0).collect();
    if gaps.len() < 4 {
        return None;
    }
    let native = median(&gaps);
    let step = [device_step_s / 6, device_step_s, 86_400].into_iter().find(|s| *s as f64 >= native).unwrap_or(7 * 86_400);
    let t0 = pts[0].0.timestamp().div_euclid(step) * step;
    let n = ((pts[pts.len() - 1].0.timestamp() - t0) / step + 1) as usize;
    if n > 200_000 {
        return None;
    }
    let (mut sum, mut cnt) = (vec![0.0; n], vec![0u32; n]);
    for (t, v) in &pts {
        let i = ((t.timestamp() - t0) / step) as usize;
        sum[i] += v;
        cnt[i] += 1;
    }
    let values: Vec<Option<f64>> = sum.iter().zip(&cnt).map(|(s, c)| (*c > 0).then(|| s / *c as f64)).collect();
    let start = DateTime::from_timestamp(t0, 0)?;
    let min_seg = (86_400 / step).max(5) as usize;
    let changes = changes(&values, start, step, min_seg);
    Some(Binned { name: ch.name.clone(), unit: ch.unit.clone(), start, step_s: step, values, changes })
}

fn changes(values: &[Option<f64>], start: DateTime<Utc>, step: i64, min_seg: usize) -> Vec<Change> {
    // gaps are skipped: a change during one counts at its end
    let at: Vec<usize> = (0..values.len()).filter(|i| values[*i].is_some()).collect();
    let raw: Vec<f64> = at.iter().map(|i| values[*i].unwrap()).collect();
    let (lo, hi) = raw.iter().fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
    if raw.len() < 2 * min_seg || lo == hi {
        return vec![];
    }
    // pressures and the like move over decades
    let log = lo > 0.0 && hi / lo > 30.0;
    let x: Vec<f64> = if log { raw.iter().map(|v| v.ln()).collect() } else { raw.clone() };
    let back = |y: f64| if log { y.exp() } else { y };
    // resolution of the instrument: a value that sits on one step has no spread at all
    let mut sorted = x.clone();
    sorted.sort_unstable_by(f64::total_cmp);
    let mut steps: Vec<f64> = sorted.windows(2).map(|w| w[1] - w[0]).filter(|d| *d > 1e-9 * (hi - lo).abs().max(1e-300)).collect();
    steps.sort_unstable_by(f64::total_cmp);
    let floor = steps.first().copied().unwrap_or(0.0).max(1e-3 * (sorted[sorted.len() - 1] - sorted[0]));
    // Typical spread within a few days instead of that of the whole series,
    // which a shift in the middle inflates. More sensitive than the detection
    // for calibration series; a channel that wanders gets many changes and is
    // then rightly found to match by chance.
    let block = (4 * min_seg).min(x.len() / 2).max(2);
    let spreads: Vec<f64> = x.chunks(block).filter(|c| c.len() * 2 >= block).map(mad_sigma).collect();
    let sigma = median(&spreads).max(floor);
    let mad = mad_sigma(&x).max(1e-12);
    let seg = detect_level_shifts(&x, min_seg, PENALTY * (sigma / mad).powi(2));
    let time = |i: usize| start + Duration::seconds(step * at[i] as i64);

    // a short stretch between two similar levels is an excursion, not two shifts
    let level = |a: usize, b: usize| median(&x[a..b]);
    let mut breaks = seg.breaks.clone();
    let mut j = 0;
    while j + 1 < breaks.len() {
        let a = if j == 0 { 0 } else { breaks[j - 1] };
        let e = breaks.get(j + 2).copied().unwrap_or(x.len());
        let (b, c) = (breaks[j], breaks[j + 1]);
        let mean = seg.segment_means[b];
        let (l0, l2) = (level(a, b), level(c, e));
        if c - b <= 2 * min_seg && (l2 - l0).abs() < 0.3 * (mean - l0).abs() {
            breaks.drain(j..=j + 1);
        } else {
            j += 1;
        }
    }
    let mut levels = vec![0.0; x.len()];
    for (k, &a) in [0].iter().chain(&breaks).enumerate() {
        let e = breaks.get(k).copied().unwrap_or(x.len());
        levels[a..e].fill(level(a, e));
    }

    // A slow drift is segmented into a staircase whose steps are no events. A
    // real step has most of its height within the day before and after.
    let mut out: Vec<Change> = breaks
        .iter()
        .filter_map(|&b| {
            let (l, r) = (level(b - min_seg.min(b), b), level(b, (b + min_seg).min(x.len())));
            let height = (levels[b] - levels[b - 1]).abs();
            ((r - l).abs() >= 0.6 * height && (r - l).abs() > 3.0 * sigma)
                .then(|| Change { time: time(b), before: back(l), after: back(r), excursion: false })
        })
        .collect();
    let resid: Vec<f64> = x.iter().zip(&levels).map(|(v, l)| v - l).collect();
    let limit = EXCURSION_SD * mad_sigma(&resid).max(floor);
    let mut i = 0;
    while i < x.len() {
        if resid[i].abs() <= limit {
            i += 1;
            continue;
        }
        let first = i;
        let mut last = i;
        // pauses of up to three bins belong to the same excursion
        while i < x.len() && i <= last + 3 {
            if resid[i].abs() > limit {
                last = i;
            }
            i += 1;
        }
        let peak = (first..=last).max_by(|a, b| resid[*a].abs().total_cmp(&resid[*b].abs())).unwrap();
        // the edge of a level shift is not an excursion of its own
        if !breaks.iter().any(|b| first <= b + 2 && *b <= last + 2) {
            out.push(Change { time: time(first), before: back(levels[first]), after: back(x[peak]), excursion: true });
        }
    }
    out.sort_by_key(|c| c.time);
    out
}

/// Device-wide event: shifts of many qubits at about the same time.
#[derive(Debug, Clone, PartialEq)]
pub struct Incident {
    pub time: DateTime<Utc>,
    pub n_qubits: usize,
    pub params: Vec<String>,
}

/// Groups device-wide shifts (time, qubit, quantity). Time of the group is the
/// time at which most of them happened.
pub fn incidents(shifts: &[(DateTime<Utc>, i64, String)], window_s: i64) -> Vec<Incident> {
    let mut s = shifts.to_vec();
    s.sort();
    let mut groups: Vec<Vec<(DateTime<Utc>, i64, String)>> = Vec::new();
    for e in s {
        match groups.last_mut() {
            Some(g) if (e.0 - g.last().unwrap().0).num_seconds() <= window_s => g.push(e),
            _ => groups.push(vec![e]),
        }
    }
    groups
        .into_iter()
        .map(|g| {
            let count = |t: DateTime<Utc>| g.iter().filter(|e| e.0 == t).count();
            let time = g.iter().rev().max_by_key(|e| count(e.0)).unwrap().0;
            let mut qubits: Vec<i64> = g.iter().map(|e| e.1).collect();
            qubits.sort_unstable();
            qubits.dedup();
            let mut params: Vec<String> = Vec::new();
            for e in &g {
                if !params.contains(&e.2) {
                    params.push(e.2.clone());
                }
            }
            Incident { time, n_qubits: qubits.len(), params }
        })
        .collect()
}

/// How well one source (a channel, or the log) matches the incidents.
#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    /// For every incident the index of the closest change within the window.
    pub hits: Vec<Option<usize>>,
    pub n_changes: usize,
    pub matched: usize,
    /// Incidents during the time covered by the source.
    pub of: usize,
    /// Probability of at least as many matches by chance, for this source alone.
    pub p: f64,
}

/// `period`: time in which both the device and the source were observed.
pub fn compare(incidents: &[Incident], changes: &[DateTime<Utc>], period: (DateTime<Utc>, DateTime<Utc>), window_s: i64) -> Match {
    let (a, b) = (period.0.timestamp(), period.1.timestamp());
    let hits: Vec<Option<usize>> = incidents
        .iter()
        .map(|i| {
            let dist = |j: &usize| (changes[*j] - i.time).num_seconds().abs();
            (0..changes.len()).min_by_key(dist).filter(|j| dist(j) <= window_s)
        })
        .collect();
    let inside: Vec<usize> = (0..incidents.len()).filter(|i| (a..=b).contains(&incidents[*i].time.timestamp())).collect();
    let matched = inside.iter().filter(|i| hits[**i].is_some()).count();
    // share of the period within the window of any change
    let mut spans: Vec<(i64, i64)> = changes
        .iter()
        .map(|t| ((t.timestamp() - window_s).max(a), (t.timestamp() + window_s).min(b)))
        .filter(|(x, y)| y > x)
        .collect();
    spans.sort_unstable();
    let (mut covered, mut end) = (0, a);
    for (x, y) in spans {
        covered += (y - x.max(end)).max(0);
        end = end.max(y);
    }
    let c = if b > a { covered as f64 / (b - a) as f64 } else { 1.0 };
    let n_changes = changes.iter().filter(|t| (a..=b).contains(&t.timestamp())).count();
    Match { hits, n_changes, matched, of: inside.len(), p: binomial_tail(inside.len(), matched, c) }
}

/// P(X >= k) for X ~ B(n, p).
fn binomial_tail(n: usize, k: usize, p: f64) -> f64 {
    if k == 0 {
        return 1.0;
    }
    let mut below = 0.0;
    for i in 0..k {
        let choose = (0..i).fold(1.0, |c, j| c * (n - j) as f64 / (j + 1) as f64);
        below += choose * p.powi(i as i32) * (1.0 - p).powi((n - i) as i32);
    }
    (1.0 - below).clamp(0.0, 1.0)
}

/// Probability that at least one of `sources` sources matches this well by chance.
pub fn corrected(p: f64, sources: usize) -> f64 {
    1.0 - (1.0 - p).powi(sources as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(d: i64) -> DateTime<Utc> {
        crate::analysis::parse_time("2026-01-01").unwrap() + Duration::days(d)
    }
    fn channel(f: impl Fn(usize) -> f64, hours: usize) -> Channel {
        let points = (0..hours).map(|h| (day(0) + Duration::hours(h as i64), f(h))).collect();
        Channel { backend: "d".into(), name: "c".into(), unit: "mK".into(), points }
    }
    /// Deterministic noise in -0.5..0.5.
    fn noise(i: usize) -> f64 {
        let mut x = (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        x ^= x >> 31;
        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 29;
        (x % 10_000) as f64 / 10_000.0 - 0.5
    }

    #[test]
    fn finds_steps_and_excursions() {
        // 100 days, hourly: step on day 40, six-hour spike on day 70
        let b = analyse(&channel(|h| 10.0 + noise(h) + if h >= 960 { 3.0 } else { 0.0 } + if (1680..1686).contains(&h) { 20.0 } else { 0.0 }, 2400), 86_400).unwrap();
        assert_eq!((b.step_s, b.values.len()), (14_400, 600));
        let kinds: Vec<_> = b.changes.iter().map(|c| ((c.time - day(0)).num_days(), c.excursion)).collect();
        assert_eq!(kinds, [(40, false), (70, true)], "{:?}", b.changes);
        assert!((b.changes[0].before - 10.0).abs() < 0.1 && (b.changes[0].after - 13.0).abs() < 0.1);
        assert!(b.changes[1].after > 25.0);
    }

    #[test]
    fn quiet_and_coarse_channels_have_no_changes() {
        assert!(analyse(&channel(|h| 10.0 + noise(h), 2400), 86_400).unwrap().changes.is_empty());
        assert!(analyse(&channel(|_| 4.2, 2400), 86_400).unwrap().changes.is_empty());
        // instrument with 0.1 resolution that flips rarely between two steps
        assert!(analyse(&channel(|h| if h % 97 == 0 { 4.3 } else { 4.2 }, 2400), 86_400).unwrap().changes.is_empty());
        assert!(analyse(&channel(|_| 1.0, 3), 86_400).is_none());
    }

    #[test]
    fn slow_drift_is_not_a_change() {
        // grows by 30 % in 100 days, falls back on day 60
        let ramp = |h: usize| 500.0 + 1.5 * (if h < 1440 { h as f64 / 24.0 } else { h as f64 / 24.0 - 60.0 }) + 4.0 * noise(h);
        let c = analyse(&channel(ramp, 2400), 86_400).unwrap().changes;
        assert_eq!(c.len(), 1, "{c:?}");
        assert!(c[0].time == day(60) && c[0].before > 585.0 && c[0].after < 505.0);
    }

    #[test]
    fn gaps_and_decades() {
        let mut c = channel(|h| 1e-6 * (1.0 + 0.2 * noise(h)) * if h >= 1200 { 100.0 } else { 1.0 }, 2400);
        c.points.retain(|(t, _)| !(day(30)..day(45)).contains(t));
        let b = analyse(&c, 86_400).unwrap();
        assert_eq!(b.changes.len(), 1, "{:?}", b.changes);
        assert_eq!(b.changes[0].time, day(50));
        assert!(b.values[200].is_none());
    }

    #[test]
    fn groups_shifts_into_incidents() {
        let s = |d, q| (day(d), q, "t1".to_string());
        let i = incidents(&[s(98, 1), s(100, 2), s(100, 3), s(101, 2), s(200, 5)], 3 * 86_400);
        assert_eq!(i.len(), 2);
        assert_eq!((i[0].time, i[0].n_qubits, i[1].time), (day(100), 3, day(200)));
    }

    #[test]
    fn chance_probability() {
        let inc = |d| Incident { time: day(d), n_qubits: 5, params: vec![] };
        let w = 3 * 86_400;
        // two events, both matched by a channel with two changes in 400 days
        let m = compare(&[inc(100), inc(300)], &[day(99), day(301)], (day(0), day(400)), w);
        assert_eq!((m.matched, m.of, m.n_changes), (2, 2, 2));
        assert!((m.p - 0.03f64.powi(2)).abs() < 1e-9, "{}", m.p);
        // a channel that changes all the time matches everything, which means nothing
        let busy: Vec<_> = (0..200).map(|d| day(2 * d)).collect();
        assert!(compare(&[inc(100), inc(300)], &busy, (day(0), day(400)), w).p > 0.99);
        // one match in a short period is weak evidence
        let m = compare(&[inc(25)], &[day(25)], (day(0), day(60)), 86_400);
        assert!((m.p - 2.0 / 60.0).abs() < 1e-9 && corrected(m.p, 5) > SIGNIFICANT);
        // events outside the readings do not count
        let m = compare(&[inc(25), inc(300)], &[day(25)], (day(0), day(60)), 86_400);
        assert_eq!((m.matched, m.of), (1, 1));
    }

    #[test]
    fn false_alarm_rate_is_as_stated() {
        // unrelated source, two events at arbitrary dates: P(both match) must equal the formula
        let changes: Vec<_> = [20, 90, 170, 260, 330].map(day).to_vec();
        let (mut both, mut n, mut p) = (0, 0, 0.0);
        for a in (0..400).step_by(3) {
            for b in (1..400).step_by(3) {
                let ev: Vec<_> = [a, b].iter().map(|d| Incident { time: day(*d), n_qubits: 5, params: vec![] }).collect();
                let m = compare(&ev, &changes, (day(0), day(400)), 3 * 86_400);
                n += 1;
                if m.matched == 2 {
                    both += 1;
                    p = m.p;
                }
            }
        }
        let rate = both as f64 / n as f64;
        assert!((rate / p - 1.0).abs() < 0.45, "observed {rate}, stated {p}");
    }
}
