//! Calibration signals for compilers, job queues and CI.
//!
//! `emmy-noether overlay` writes one [`Overlay`] per device; this crate reads
//! it. The contract is in one sentence: **use the overlay only if
//! [`decide`] says so, otherwise use the latest calibration snapshot, and log
//! the reason.** A missing, broken, foreign, outdated or too thin overlay can
//! therefore never change a result silently.
//!
//! ```
//! use emmy_noether_signal::{decide, Decision, Policy};
//!
//! let text = std::fs::read_to_string("overlay.json");
//! match decide(text, "ibm_fez", &Policy::default(), chrono::Utc::now()) {
//!     Decision::Overlay(o) => {
//!         // `None` for a qubit the overlay cannot rate: snapshot for this one
//!         let risk = o.qubit(5).map(|q| q.risk_score);
//!     }
//!     Decision::Snapshot(reason) => eprintln!("calibration overlay not used: {reason}"),
//! }
//! ```
//!
//! Versions: the number after the slash in [`OVERLAY_SCHEMA`] changes when a
//! field changes its meaning or disappears. New fields can appear without a
//! new number and are ignored by older readers.

use std::collections::BTreeSet;
use std::fmt;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

pub const OVERLAY_SCHEMA: &str = "emmy-noether-overlay/1";
pub const CHECK_SCHEMA: &str = "emmy-noether-check/1";
pub const RECEIPT_SCHEMA: &str = "emmy-noether-receipt/1";
/// The receipt as JSON Schema.
pub const RECEIPT_JSON_SCHEMA: &str = include_str!("../schema/receipt-1.schema.json");
/// The overlay as JSON Schema, for consumers in other languages.
pub const OVERLAY_JSON_SCHEMA: &str = include_str!("../schema/overlay-1.schema.json");

/// Signals of one device. Rates how far the latest snapshot can be trusted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Overlay {
    pub schema: String,
    pub device: String,
    /// Platform profile the values were read with.
    pub profile: String,
    pub generated_at: DateTime<Utc>,
    /// Time of the latest calibration in the data; the age of the overlay counts from here.
    pub data_until: DateTime<Utc>,
    pub program: String,
    /// SHA-256 of the file the overlay was made from.
    pub source_sha256: String,
    /// `risk_score` is about changes larger than this share, e.g. 0.2 = 20 %.
    pub risk_margin: f64,
    /// A shift at most this many days old counts as recent.
    pub recent_days: f64,
    /// Recent shifts on many qubits at about the same time, newest first.
    pub device_shifts: Vec<DeviceShift>,
    pub qubits: Vec<QubitSignal>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceShift {
    pub at: DateTime<Utc>,
    pub state: ShiftState,
    /// Number of qubits that shifted.
    pub qubits: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QubitSignal {
    pub qubit: u32,
    /// `false`: too little is known, use the snapshot for this qubit.
    pub usable: bool,
    /// Why the qubit is not usable; empty otherwise.
    pub reasons: Vec<Gap>,
    /// Estimated probability that at the next calibration at least one
    /// quantity is worse than the snapshot by more than `risk_margin`.
    /// `None` if the qubit is not usable.
    pub risk_score: Option<f64>,
    /// At least one quantity has a recent shift (confirmed or suspected).
    pub recent_shift: bool,
    /// Independent measurements behind the current level, of the quantity with the fewest.
    pub n_effective: f64,
    pub quantities: Vec<QuantitySignal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gap {
    /// A quantity the device reports for most qubits is missing for this one.
    MissingQuantity,
    TooFewValues,
    /// The latest value is an old one that is being repeated.
    StaleValue,
    /// No quantity with a known direction (better or worse).
    NotRated,
    /// A reason added by a newer version.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuantitySignal {
    pub name: String,
    /// Latest reported value, in the unit of the input.
    pub snapshot: f64,
    /// When this value was reported for the first time.
    pub measured_at: DateTime<Utc>,
    /// Mean since the last level shift (geometric for quantities on a log scale).
    pub level: f64,
    /// New measurements in the history, and the number of independent
    /// measurements the level is worth.
    pub n_values: usize,
    pub n_effective: f64,
    pub risk: Option<f64>,
    pub recent_shift: Option<Shift>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shift {
    /// First measurement at the new level.
    pub at: DateTime<Utc>,
    pub state: ShiftState,
    /// `None` for quantities without a better or worse, e.g. a frequency.
    pub worse: Option<bool>,
    pub device_wide: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShiftState {
    Confirmed,
    /// The latest values are off, but there are too few of them for certainty.
    Suspected,
}

impl Overlay {
    /// Signal of a qubit. `None` if the overlay does not rate it: use the snapshot.
    pub fn qubit(&self, qubit: u32) -> Option<&QubitSignal> {
        self.qubits.iter().find(|q| q.qubit == qubit && q.usable)
    }

    pub fn usable_share(&self) -> f64 {
        let n = self.qubits.iter().filter(|q| q.usable).count();
        n as f64 / self.qubits.len().max(1) as f64
    }

    /// Rules a well-formed file can still break. Checked when writing and when reading.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != OVERLAY_SCHEMA {
            return Err(format!("schema is '{}'", self.schema));
        }
        if self.device.is_empty() {
            return Err("empty device name".into());
        }
        if self.qubits.is_empty() {
            return Err("no qubits".into());
        }
        let share = |v: f64| (0.0..=1.0).contains(&v);
        if !(self.risk_margin > 0.0 && self.risk_margin.is_finite()) {
            return Err("risk_margin must be positive".into());
        }
        let mut seen = BTreeSet::new();
        for q in &self.qubits {
            let e = |t: &str| Err(format!("qubit {}: {t}", q.qubit));
            if !seen.insert(q.qubit) {
                return e("listed twice");
            }
            if q.usable != q.risk_score.is_some() {
                return e("risk_score must be there exactly for usable qubits");
            }
            if q.usable != q.reasons.is_empty() {
                return e("reasons must be there exactly for qubits that are not usable");
            }
            if q.risk_score.is_some_and(|r| !share(r)) || q.quantities.iter().any(|p| p.risk.is_some_and(|r| !share(r))) {
                return e("risk outside 0 to 1");
            }
            if !(q.n_effective >= 0.0) || q.quantities.iter().any(|p| !(p.n_effective >= 0.0)) {
                return e("negative n_effective");
            }
            if q.recent_shift != q.quantities.iter().any(|p| p.recent_shift.is_some()) {
                return e("recent_shift contradicts the quantities");
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Fallback contract
// ---------------------------------------------------------------------------

/// Limits of the consumer.
#[derive(Debug, Clone, PartialEq)]
pub struct Policy {
    /// Oldest acceptable `data_until`.
    pub max_age: Duration,
    /// At least this share of the qubits must be usable.
    pub min_usable: f64,
}

impl Default for Policy {
    fn default() -> Self {
        Policy { max_age: Duration::hours(48), min_usable: 0.5 }
    }
}

/// What to work with. There is no third way: either a checked overlay, or the
/// snapshot and the reason for it.
#[derive(Debug, Clone, PartialEq)]
#[must_use]
pub enum Decision {
    Overlay(Box<Overlay>),
    Snapshot(Fallback),
}

/// Why the snapshot has to be used.
#[derive(Debug, Clone, PartialEq)]
pub enum Fallback {
    Missing(String),
    /// Not JSON, a wrong type or a missing field.
    Unreadable(String),
    SchemaMismatch(String),
    /// Readable, but contradictory.
    Invalid(String),
    WrongDevice(String),
    Outdated { hours: i64, limit: i64 },
    /// Data newer than the clock of this machine: one of the two is wrong.
    FromFuture(DateTime<Utc>),
    InsufficientData { usable: usize, qubits: usize },
}

impl Fallback {
    /// Stable name for logs and metrics.
    pub fn code(&self) -> &'static str {
        match self {
            Fallback::Missing(_) => "missing",
            Fallback::Unreadable(_) => "unreadable",
            Fallback::SchemaMismatch(_) => "schema_mismatch",
            Fallback::Invalid(_) => "invalid",
            Fallback::WrongDevice(_) => "wrong_device",
            Fallback::Outdated { .. } => "outdated",
            Fallback::FromFuture(_) => "from_future",
            Fallback::InsufficientData { .. } => "insufficient_data",
        }
    }
}

impl fmt::Display for Fallback {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}: ", self.code())?;
        match self {
            Fallback::Missing(e) | Fallback::Unreadable(e) | Fallback::Invalid(e) => write!(f, "{e}"),
            Fallback::SchemaMismatch(s) => write!(f, "the file has schema '{s}', this program reads '{OVERLAY_SCHEMA}'"),
            Fallback::WrongDevice(d) => write!(f, "the overlay belongs to '{d}'"),
            Fallback::Outdated { hours, limit } => write!(f, "the latest calibration is {hours} h old, allowed are {limit} h"),
            Fallback::FromFuture(t) => write!(f, "the latest calibration is from {t}, later than now"),
            Fallback::InsufficientData { usable, qubits } => write!(f, "only {usable} of {qubits} qubits have enough data"),
        }
    }
}

/// Checks an overlay in the order: there, right version, readable, consistent,
/// right device, recent, enough data. Takes the result of reading the file, so
/// that a missing file is a normal case and not an error to handle elsewhere.
pub fn decide<T: AsRef<str>, E: fmt::Display>(
    text: Result<T, E>,
    device: &str,
    policy: &Policy,
    now: DateTime<Utc>,
) -> Decision {
    match check(text, device, policy, now) {
        Ok(o) => Decision::Overlay(Box::new(o)),
        Err(f) => Decision::Snapshot(f),
    }
}

fn check<T: AsRef<str>, E: fmt::Display>(
    text: Result<T, E>,
    device: &str,
    policy: &Policy,
    now: DateTime<Utc>,
) -> Result<Overlay, Fallback> {
    let text = text.map_err(|e| Fallback::Missing(e.to_string()))?;
    let v: serde_json::Value =
        serde_json::from_str(text.as_ref()).map_err(|e| Fallback::Unreadable(e.to_string()))?;
    // before the fields: another version may have other fields
    match v.get("schema").and_then(|s| s.as_str()) {
        Some(OVERLAY_SCHEMA) => {}
        other => return Err(Fallback::SchemaMismatch(other.unwrap_or("none").to_string())),
    }
    let o: Overlay = serde_json::from_value(v).map_err(|e| Fallback::Unreadable(e.to_string()))?;
    o.validate().map_err(Fallback::Invalid)?;
    if o.device != device {
        return Err(Fallback::WrongDevice(o.device));
    }
    let age = now - o.data_until;
    if age < -Duration::hours(1) {
        return Err(Fallback::FromFuture(o.data_until));
    }
    if age > policy.max_age {
        return Err(Fallback::Outdated { hours: age.num_hours(), limit: policy.max_age.num_hours() });
    }
    let usable = o.qubits.iter().filter(|q| q.usable).count();
    if usable == 0 || o.usable_share() < policy.min_usable {
        return Err(Fallback::InsufficientData { usable, qubits: o.qubits.len() });
    }
    Ok(o)
}

// ---------------------------------------------------------------------------
// Check of a benchmark run
// ---------------------------------------------------------------------------

/// Did the device change between two benchmark runs? Written by `emmy-noether check`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunCheck {
    pub schema: String,
    pub device: String,
    /// The run compared with, and the run in question.
    pub baseline: DateTime<Utc>,
    pub run: DateTime<Utc>,
    pub data_until: DateTime<Utc>,
    pub verdict: RunVerdict,
    /// The run is so recent that a shift just before it can still be missed.
    pub provisional: bool,
    pub findings: Vec<RunFinding>,
    /// Why the verdict is `unknown`.
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunVerdict {
    /// No sign of a change: differences come from what was changed.
    Clean,
    /// The device changed in between: do not blame or praise the software.
    Affected,
    /// The data do not allow an answer.
    Unknown,
}

impl RunVerdict {
    pub fn name(self) -> &'static str {
        match self {
            RunVerdict::Clean => "clean",
            RunVerdict::Affected => "affected",
            RunVerdict::Unknown => "unknown",
        }
    }

    /// Exit status of `emmy-noether check`.
    pub fn exit_code(self) -> u8 {
        match self {
            RunVerdict::Clean => 0,
            RunVerdict::Affected => 3,
            RunVerdict::Unknown => 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunFinding {
    pub kind: FindingKind,
    /// Time of the shift; none for a change of level.
    pub at: Option<DateTime<Utc>>,
    pub qubits: Vec<u32>,
    pub quantities: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    /// Level shifts on many qubits at about the same time.
    DeviceShift,
    /// Many qubits are at another level than at the baseline (shift or drift).
    DeviceChange,
    /// The same on single qubits that the run uses.
    QubitShift,
    QubitChange,
}

// ---------------------------------------------------------------------------
// Receipt of a benchmark run
// ---------------------------------------------------------------------------

/// Enclosed with a benchmark result: did the device change, would the data have
/// shown it, and from which files and settings does the answer follow. Written
/// by `emmy-noether receipt`; `verify-receipt` computes it again from the input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub schema: String,
    pub device: String,
    pub issued_at: DateTime<Utc>,
    pub program: String,
    pub profile: String,
    /// The calibration history, and files of the benchmark itself.
    pub input: FileHash,
    pub attachments: Vec<FileHash>,
    /// Qubits the benchmark uses, if given.
    pub used_qubits: Vec<u32>,
    pub check: RunCheck,
    /// What the check could have found. Without it, "clean" says little.
    pub limits: Vec<Limit>,
    pub memory: MemoryLimit,
    pub data: DataQuality,
    pub method: Method,
    /// SHA-256 of all of the above except `issued_at`: equal for equal input and settings.
    pub result_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileHash {
    pub name: String,
    pub sha256: String,
}

/// Smallest change between the two runs that is found with a probability of at least 80 %.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    pub quantity: String,
    /// Series that could be compared.
    pub series: usize,
    pub unit: ChangeUnit,
    /// The same change on all qubits of the device.
    pub all_qubits: Option<f64>,
    /// A change of a single qubit named in `used_qubits`; `None` without them.
    pub single_qubit: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeUnit {
    /// Share by which the value (for fidelities: the error) grows, e.g. 0.5 = by a
    /// factor of 1.5; a fall by the same factor is found equally well.
    Relative,
    /// Difference in the unit of the input.
    Absolute,
}

/// Smallest Hurst exponent that a series of typical length tells from
/// independent noise with a probability of 80 % (5 % level).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryLimit {
    pub values: usize,
    /// On a grid of 0.05; `None` if not even 0.95 is found.
    pub min_hurst: Option<f64>,
}

/// Summary of the data audit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataQuality {
    pub verdict: String,
    pub pass: usize,
    pub warn: usize,
    pub fail: usize,
    /// Kinds of problems found, without duplicates.
    pub findings: Vec<String>,
    pub audit_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Method {
    pub penalty_factor: f64,
    pub min_segment: usize,
    pub sync_window_days: f64,
    pub sync_fraction: f64,
    /// Values compared before each run, and the threshold in standard errors.
    pub run_values: usize,
    pub threshold: f64,
    pub simulations: usize,
    pub seed: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn now() -> DateTime<Utc> {
        "2026-06-10T12:00:00Z".parse().unwrap()
    }

    fn sample() -> Value {
        json!({
            "schema": OVERLAY_SCHEMA, "device": "dev", "profile": "superconducting",
            "generated_at": "2026-06-10T07:00:00Z", "data_until": "2026-06-10T06:00:00Z",
            "program": "test", "source_sha256": "00", "risk_margin": 0.2, "recent_days": 14.0,
            "device_shifts": [],
            "qubits": [
                {"qubit": 0, "usable": true, "reasons": [], "risk_score": 0.25, "recent_shift": false, "n_effective": 30.0,
                 "quantities": [{"name": "t1", "snapshot": 1e-4, "measured_at": "2026-06-10T06:00:00Z", "level": 1.1e-4,
                                 "n_values": 60, "n_effective": 30.0, "risk": 0.25, "recent_shift": null}]},
                {"qubit": 1, "usable": false, "reasons": ["too_few_values"], "risk_score": null, "recent_shift": false,
                 "n_effective": 2.0, "quantities": []}
            ]
        })
    }

    fn code(v: &Value) -> &'static str {
        match decide(Ok::<_, String>(v.to_string()), "dev", &Policy::default(), now()) {
            Decision::Overlay(_) => "overlay",
            Decision::Snapshot(f) => f.code(),
        }
    }

    fn with(path: &str, value: Value) -> Value {
        let mut v = sample();
        *v.pointer_mut(path).unwrap() = value;
        v
    }

    #[test]
    fn good_overlay_is_used_and_unrated_qubits_are_none() {
        let Decision::Overlay(o) = decide(Ok::<_, String>(sample().to_string()), "dev", &Policy::default(), now()) else {
            panic!("fallback")
        };
        assert_eq!(o.qubit(0).unwrap().risk_score, Some(0.25));
        assert!(o.qubit(1).is_none(), "not usable");
        assert!(o.qubit(7).is_none(), "not in the file");
    }

    #[test]
    fn every_defect_leads_to_the_snapshot() {
        let missing = decide(std::fs::read_to_string("/does/not/exist"), "dev", &Policy::default(), now());
        assert!(matches!(missing, Decision::Snapshot(Fallback::Missing(_))));
        let cut = &sample().to_string()[..200];
        assert!(matches!(decide(Ok::<_, String>(cut), "dev", &Policy::default(), now()), Decision::Snapshot(Fallback::Unreadable(_))));

        for (path, value, want) in [
            ("/schema", json!("emmy-noether-overlay/2"), "schema_mismatch"),
            ("/schema", Value::Null, "schema_mismatch"),
            ("/data_until", json!("yesterday"), "unreadable"),
            ("/qubits/0/n_effective", json!("many"), "unreadable"),
            ("/qubits/0/qubit", json!(-1), "unreadable"),
            ("/device", json!("other"), "wrong_device"),
            ("/data_until", json!("2026-06-08T11:00:00Z"), "outdated"),
            ("/data_until", json!("2026-06-11T06:00:00Z"), "from_future"),
            ("/qubits", json!([]), "invalid"),
            ("/qubits/1/qubit", json!(0), "invalid"),
            ("/qubits/0/risk_score", json!(1.5), "invalid"),
            ("/qubits/0/risk_score", Value::Null, "invalid"),
            ("/qubits/0/recent_shift", json!(true), "invalid"),
        ] {
            assert_eq!(code(&with(path, value.clone())), want, "{path} = {value}");
        }
        let mut none = sample();
        none["qubits"].as_array_mut().unwrap().remove(0);
        assert_eq!(code(&none), "insufficient_data");
    }

    #[test]
    fn newer_fields_and_reasons_of_the_same_version_are_accepted() {
        let mut v = with("/qubits/1/reasons", json!(["something_new"]));
        v["added_later"] = json!({"a": 1});
        assert_eq!(code(&v), "overlay");
    }

    #[test]
    fn age_counts_from_the_data_not_from_the_file() {
        // written a minute ago from data that are a week old
        let v = with("/generated_at", json!("2026-06-10T11:59:00Z"));
        let mut v = v;
        v["data_until"] = json!("2026-06-03T06:00:00Z");
        assert_eq!(code(&v), "outdated");
    }

    #[test]
    fn json_schema_names_this_version() {
        let s: Value = serde_json::from_str(OVERLAY_JSON_SCHEMA).unwrap();
        assert_eq!(s["properties"]["schema"]["const"], OVERLAY_SCHEMA);
    }
}
