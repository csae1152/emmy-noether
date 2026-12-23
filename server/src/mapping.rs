//! Assigns the columns of an arbitrary table to device, time, qubit and
//! quantities with units. Files with the standard columns need no assignment;
//! for all others `Mapping::guess` fills in the form the user confirms.
//!
//! Three layouts occur in practice:
//! - one row per value: columns for quantity and value (the standard format)
//! - one row per qubit and time: one column per quantity
//! - one row per time: one column per quantity and qubit ("T1 Q0", "T1 Q1", ...)
//!
//! Without a qubit the values belong to the whole device (cryostat, laser,
//! electronics); a list of dates and texts is a log. Both are context for the
//! calibration data, see `context.rs`.

use std::collections::HashMap;

use anyhow::{bail, Context, Result};

use chrono::{DateTime, Utc};

use crate::analysis::Record;
use crate::context::{Channel, Note};
use crate::profiles::{ParamSpec, Profile, BUILTIN};
use crate::table::{parse_qubit, Table, TimeFormat};

/// Columns of the standard format.
pub const STANDARD: [&str; 5] = ["backend", "calibrated_at", "qubit", "param", "value"];
/// Rows looked at for guesses.
const PROBE: usize = 2000;
/// More quantities than this in one file point to a wrong assignment.
const MAX_SOURCES: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Time,
    Frequency,
    Fraction,
    Other,
}

pub struct Unit {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    /// Factor to the unit used internally (s, Hz, fraction).
    pub factor: f64,
}

const fn unit(key: &'static str, label: &'static str, kind: Kind, factor: f64) -> Unit {
    Unit { key, label, kind, factor }
}

pub const UNITS: [Unit; 11] = [
    unit("raw", "no unit / as it is", Kind::Other, 1.0),
    unit("s", "s", Kind::Time, 1.0),
    unit("ms", "ms", Kind::Time, 1e-3),
    unit("us", "µs", Kind::Time, 1e-6),
    unit("ns", "ns", Kind::Time, 1e-9),
    unit("hz", "Hz", Kind::Frequency, 1.0),
    unit("khz", "kHz", Kind::Frequency, 1e3),
    unit("mhz", "MHz", Kind::Frequency, 1e6),
    unit("ghz", "GHz", Kind::Frequency, 1e9),
    unit("fraction", "fraction (0 to 1)", Kind::Fraction, 1.0),
    unit("percent", "%", Kind::Fraction, 1e-2),
];

fn find_unit(key: &str) -> Option<&'static Unit> {
    UNITS.iter().find(|u| u.key == key)
}

fn kind_of(spec: &ParamSpec) -> Kind {
    match spec.csv_unit() {
        "seconds" => Kind::Time,
        "Hz" => Kind::Frequency,
        "fraction, 0 to 1" => Kind::Fraction,
        _ => Kind::Other,
    }
}

/// All quantities of the built-in profiles, each name once.
pub fn known_params() -> Vec<ParamSpec> {
    let mut out: Vec<ParamSpec> = Vec::new();
    for p in BUILTIN.iter().filter_map(|(n, _)| Profile::builtin(n)).flat_map(|p| p.params) {
        if !out.iter().any(|q| q.name == p.name) {
            out.push(p);
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QubitFrom {
    Column(usize),
    /// Part of the column names ("T1 Q0").
    Names,
    /// None: readings of the whole device.
    Device,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// One column per quantity.
    Wide,
    /// One row per value (quantity and value columns).
    Long,
    /// List of dates and texts.
    Log,
}

/// What happens to one quantity of the file.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Ignore,
    /// Imported under its own name.
    Keep,
    Param(String),
}

impl Target {
    pub fn parse(s: &str) -> Target {
        match s {
            "" => Target::Ignore,
            "=" => Target::Keep,
            p => Target::Param(p.into()),
        }
    }
    pub fn as_str(&self) -> &str {
        match self {
            Target::Ignore => "",
            Target::Keep => "=",
            Target::Param(p) => p,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub to: Target,
    /// Key of a `UNITS` entry.
    pub unit: String,
    /// The unit was inferred from the size of the values, not from the name.
    pub guessed: bool,
}

/// Assignment of the columns, as shown in and read from the form.
#[derive(Debug, Clone)]
pub struct Mapping {
    pub layout: Layout,
    /// Column with the device name; `None`: `device_name` for the whole file.
    pub device: Option<usize>,
    pub device_name: String,
    pub time: Option<usize>,
    /// Time of day, if it is not in the time column.
    pub clock: Option<usize>,
    pub qubit: Option<QubitFrom>,
    pub param: Option<usize>,
    pub value: Option<usize>,
    /// Text column of a log.
    pub text: Option<usize>,
    /// By source key.
    pub choices: HashMap<String, Choice>,
}

/// A quantity as it occurs in the file: a value of the quantity column, or
/// one column (several, if there is one per qubit).
#[derive(Debug, Clone)]
pub struct Source {
    pub key: String,
    pub cols: Vec<(Option<i64>, usize)>,
    /// First value in the file.
    pub sample: String,
    pub median: Option<f64>,
    /// Less than half of the cells are numbers.
    pub text: bool,
}

/// Lower-case words of a column name; µ becomes u.
fn words(name: &str) -> Vec<String> {
    name.to_lowercase()
        .replace(['µ', 'μ'], "u")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Splits a column name into qubit number and the rest: "T1 Q3 (us)" → 3, "T1 (us)".
fn split_qubit(name: &str) -> Option<(i64, String)> {
    let mut start = 0;
    let mut parts: Vec<(usize, usize)> = Vec::new();
    for (i, c) in name.char_indices().chain([(name.len(), ' ')]) {
        if !c.is_alphanumeric() {
            if i > start {
                parts.push((start, i));
            }
            start = i + c.len_utf8();
        }
    }
    for (n, (a, b)) in parts.iter().enumerate() {
        let w = name[*a..*b].to_lowercase();
        let number = |s: &str| (!s.is_empty() && s.len() < 6 && s.bytes().all(|c| c.is_ascii_digit())).then(|| s.parse().unwrap());
        let prefix = ["qubit", "ion", "atom", "q"].into_iter().find(|p| w.starts_with(p));
        let Some(prefix) = prefix else { continue };
        let found = match number(&w[prefix.len()..]) {
            Some(q) => Some((q, *b)),
            None if w == prefix => parts.get(n + 1).and_then(|(c, d)| number(&name[*c..*d]).map(|q| (q, *d))),
            None => None,
        };
        if let Some((q, end)) = found {
            let tidy = |s: &str| s.trim_matches(|c: char| c == ' ' || c == '_' || c == '-' || c == '.' || c == ':').to_string();
            let rest = format!("{} {}", tidy(&name[..*a]), tidy(&name[end..])).trim().to_string();
            return (!rest.is_empty()).then_some((q, rest));
        }
    }
    None
}

/// Unit named in a column: "T1 (us)", "t1_us", "Readout error [%]".
fn unit_in_name(name: &str) -> Option<&'static str> {
    if name.contains('%') {
        return Some("percent");
    }
    let w = words(name);
    let last = w.last().filter(|_| w.len() > 1)?;
    match last.as_str() {
        "s" | "sec" | "seconds" => Some("s"),
        "ms" => Some("ms"),
        "us" | "usec" | "microseconds" => Some("us"),
        "ns" => Some("ns"),
        "hz" => Some("hz"),
        "khz" => Some("khz"),
        "mhz" => Some("mhz"),
        "ghz" => Some("ghz"),
        "percent" | "pct" => Some("percent"),
        _ => None,
    }
}

/// Column name without its unit, as identifier: "Readout Error (%)" → "readout_error".
fn identifier(name: &str) -> String {
    let mut w = words(name);
    if unit_in_name(name).is_some_and(|u| u != "percent") || matches!(w.last().map(String::as_str), Some("percent" | "pct")) {
        w.pop();
    }
    w.join("_")
}

/// Name and unit of a column: "MXC temperature (mK)" → "MXC temperature", "mK".
/// The unit of a device reading is free text, so it has to be marked as one.
fn split_unit(name: &str) -> (String, String) {
    let name = name.trim();
    for (open, close) in [('(', ')'), ('[', ']')] {
        if let Some((a, b)) = name.strip_suffix(close).and_then(|s| s.rsplit_once(open)) {
            if !a.trim().is_empty() && b.chars().count() <= 12 {
                return (a.trim().into(), b.trim().into());
            }
        }
    }
    let last = name.rsplit(['_', ' ']).next().unwrap_or("");
    let units = ["mK", "K", "°C", "mbar", "bar", "hPa", "Pa", "mW", "µW", "uW", "W", "dBm", "V", "mV", "A", "mA", "Hz", "kHz", "MHz", "GHz", "%"];
    if last.len() < name.len() && units.contains(&last) {
        let rest = name[..name.len() - last.len()].trim_end_matches(['_', ' ']);
        return (rest.into(), last.into());
    }
    (name.into(), String::new())
}

/// "06:00", "6:00:00", "6:00 PM"
fn is_clock(s: &str) -> bool {
    let s = s.trim().to_ascii_uppercase();
    let s = s.trim_end_matches(" AM").trim_end_matches(" PM");
    let p: Vec<&str> = s.split(':').collect();
    (2..=3).contains(&p.len()) && p[0].len() <= 2 && p.iter().all(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
}

fn known_name(id: &str, known: &[ParamSpec]) -> Option<String> {
    let synonym = match id {
        "t1_time" | "relaxation_time" | "t1_relaxation" | "t1_mean" => "t1",
        "t2_time" | "t2_echo" | "t2e" | "t2_hahn" | "t2_hahn_echo" | "echo_t2" | "coherence_time" => "t2",
        "readout_assignment_error" | "assignment_error" | "measurement_error" | "ro_error" | "readout_err" => "readout_error",
        "x_sx_error" | "sqrt_x_error" | "sqrtx_error" | "sx_gate_error" | "sx" => "sx_error",
        "cz_gate_error" | "cz" => "cz_error",
        "ecr_gate_error" | "ecr" => "ecr_error",
        "qubit_frequency" | "f01" | "freq" | "qubit_freq" | "frequenz" | "qubitfrequenz" => "frequency",
        "1q_fidelity" | "f1q" | "1q_gate_fidelity" | "single_qubit_gate_fidelity" | "fidelity_1q" => "single_qubit_fidelity",
        "2q_fidelity" | "f2q" | "2q_gate_fidelity" | "two_qubit_gate_fidelity" | "ms_fidelity" | "fidelity_2q" => "two_qubit_fidelity",
        "1q_error" | "1q_gate_error" | "single_qubit_gate_error" => "single_qubit_error",
        "2q_error" | "2q_gate_error" | "two_qubit_gate_error" => "two_qubit_error",
        "spam" => "spam_error",
        "rabi" | "rabi_freq" => "rabi_frequency",
        "measurement_fidelity" | "ro_fidelity" | "assignment_fidelity" => "readout_fidelity",
        "heating" => "heating_rate",
        other => other,
    };
    known
        .iter()
        .find(|p| p.name == synonym || (!synonym.is_empty() && words(&p.label).join("_") == synonym))
        .map(|p| p.name.clone())
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    v.sort_unstable_by(f64::total_cmp);
    v.get(v.len() / 2).copied()
}

impl Mapping {
    /// The assignment for a file in the standard format, if it is one.
    pub fn standard(t: &Table) -> Option<Mapping> {
        let idx = STANDARD.map(|c| t.header.iter().position(|h| h.trim().eq_ignore_ascii_case(c)));
        let [Some(device), Some(time), Some(qubit), Some(param), Some(value)] = idx else { return None };
        Some(Mapping {
            layout: Layout::Long,
            device: Some(device),
            device_name: String::new(),
            time: Some(time),
            clock: None,
            qubit: Some(QubitFrom::Column(qubit)),
            param: Some(param),
            value: Some(value),
            text: None,
            choices: HashMap::new(),
        })
    }

    /// Best guess from column names and contents. `file`: name of the file,
    /// proposed as device name if no column has one. `devices`: known devices,
    /// to which readings without qubits can belong.
    pub fn guess(t: &Table, file: &str, devices: &[String]) -> Mapping {
        let names: Vec<String> = t.header.iter().map(|h| identifier(h)).collect();
        let probe = |c: usize| (0..t.rows.len().min(PROBE)).map(move |r| t.cell(r, c));
        let find = |list: &[&str], ok: &dyn Fn(usize) -> bool| {
            list.iter().find_map(|n| names.iter().position(|h| h == n).filter(|c| ok(*c)))
        };
        let is_time = |c: usize| TimeFormat::share(probe(c)) > 0.9;
        let is_qubit = |c: usize| {
            let filled = probe(c).filter(|s| !s.is_empty()).count();
            filled > 0 && probe(c).filter(|s| parse_qubit(s).is_some()).count() * 10 >= filled * 9
        };
        let any = |_: usize| true;

        let time = find(
            &["calibrated_at", "calibration_time", "calibration_date", "timestamp", "datetime", "date_time", "time", "date",
              "measured_at", "last_update_date", "last_update", "updated_at", "zeitstempel", "zeitpunkt", "datum", "zeit", "day"],
            &is_time,
        )
        // plain numbers can look like Unix time or day numbers, so a name is required for them
        .or_else(|| (0..names.len()).find(|c| is_time(*c) && probe(*c).any(|s| s.contains(['-', '.', '/']) && t.number(s).is_err())));
        let device = find(
            &["backend", "backend_name", "device", "device_name", "system", "processor", "qpu", "chip", "machine", "gerat", "gerät"],
            &any,
        );
        let qubit = find(&["qubit", "qubit_id", "qubit_index", "qubit_number", "q", "ion", "ion_index", "atom", "site", "qubits"], &is_qubit)
            .map(QubitFrom::Column)
            .or_else(|| (t.header.iter().filter(|h| split_qubit(h).is_some()).count() > 0).then_some(QubitFrom::Names));
        let param = find(&["param", "parameter", "quantity", "metric", "channel", "sensor", "kanal", "name", "property", "measurement", "variable", "grosse", "größe"], &any);
        let value = find(&["value", "val", "wert", "result", "messwert"], &any);
        let long = param.is_some() && value.is_some();
        let clock = time.filter(|c| probe(*c).any(|s| !s.is_empty() && !s.contains(':') || s.ends_with("T00:00:00"))).and_then(|date| {
            (0..names.len()).find(|c| {
                let filled = probe(*c).filter(|s| !s.is_empty()).count();
                *c != date && filled > 0 && probe(*c).filter(|s| is_clock(s)).count() * 10 >= filled * 9
            })
        });
        let stem = file.rsplit(['/', '\\']).next().unwrap_or(file).split('.').next().unwrap_or("").trim();
        let mut m = Mapping {
            layout: if long { Layout::Long } else { Layout::Wide },
            device,
            device_name: if stem.is_empty() { "my_device".into() } else { stem.into() },
            time,
            clock,
            qubit,
            param: param.filter(|_| long),
            value: value.filter(|_| long),
            text: None,
            choices: HashMap::new(),
        };
        if m.qubit.is_none() && time.is_some() {
            let known = known_params();
            let sources = m.sources(t);
            if sources.iter().any(|s| known_name(&identifier(&s.key), &known).is_some()) {
                // calibration values: the qubit column just was not recognised
            } else if sources.iter().any(|s| !s.text) {
                m.qubit = Some(QubitFrom::Device);
            } else {
                m.layout = Layout::Log;
                m.text = m.guess_text(t);
            }
            m.propose_device(devices);
        }
        m.fill_choices(t);
        m
    }

    /// Column with the longest texts.
    fn guess_text(&self, t: &Table) -> Option<usize> {
        let length = |c: usize| (0..t.rows.len().min(PROBE)).map(|r| t.cell(r, c).len()).sum::<usize>();
        (0..t.header.len()).filter(|c| ![self.device, self.time, self.clock].contains(&Some(*c))).max_by_key(|c| length(*c)).filter(|c| length(*c) > 0)
    }

    /// Readings and log entries belong to a device that is already known.
    pub fn propose_device(&mut self, devices: &[String]) {
        if self.is_context() && !devices.contains(&self.device_name) {
            if let [only] = devices {
                self.device_name = only.clone();
            } else if !devices.is_empty() {
                self.device_name.clear();
            }
        }
    }

    /// Not calibration values of qubits, but readings of the device or a log.
    pub fn is_context(&self) -> bool {
        self.layout == Layout::Log || self.qubit == Some(QubitFrom::Device)
    }

    /// The quantities of the file under the current structure.
    pub fn sources(&self, t: &Table) -> Vec<Source> {
        let mut out: Vec<Source> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        if self.layout == Layout::Log {
            return out;
        }
        if self.layout == Layout::Long {
            let (Some(p), Some(v)) = (self.param, self.value) else { return out };
            let mut cells: Vec<Vec<usize>> = Vec::new();
            for r in 0..t.rows.len() {
                let key = t.cell(r, p);
                if key.is_empty() {
                    continue;
                }
                let i = *index.entry(key.to_string()).or_insert_with(|| {
                    out.push(Source { key: key.into(), cols: vec![(None, v)], sample: String::new(), median: None, text: false });
                    cells.push(Vec::new());
                    out.len() - 1
                });
                if cells[i].len() < PROBE {
                    cells[i].push(r);
                }
            }
            for (s, rows) in out.iter_mut().zip(&cells) {
                describe(t, s, rows.iter().map(|r| t.cell(*r, v)));
            }
        } else {
            for (c, h) in t.header.iter().enumerate() {
                if [self.device, self.time, self.clock].contains(&Some(c)) || self.qubit == Some(QubitFrom::Column(c)) || h.is_empty() {
                    continue;
                }
                let (qubit, key) = match self.qubit {
                    Some(QubitFrom::Names) => match split_qubit(h) {
                        Some((q, rest)) => (Some(q), rest),
                        None => continue,
                    },
                    _ => (None, h.clone()),
                };
                let i = *index.entry(key.clone()).or_insert_with(|| {
                    out.push(Source { key, cols: Vec::new(), sample: String::new(), median: None, text: false });
                    out.len() - 1
                });
                // a repeated column name without qubit cannot be told apart
                if qubit.is_some() || out[i].cols.is_empty() {
                    out[i].cols.push((qubit, c));
                }
            }
            let n = t.rows.len().min(PROBE);
            for s in &mut out {
                let cols = s.cols.clone();
                describe(t, s, cols.iter().flat_map(|(_, c)| (0..n).map(|r| t.cell(r, *c))));
            }
        }
        out
    }

    /// Adds a proposal for every quantity that has none yet.
    pub fn fill_choices(&mut self, t: &Table) {
        let known = known_params();
        let sources = self.sources(t);
        if self.qubit == Some(QubitFrom::Device) {
            for s in sources {
                self.choices.entry(s.key.clone()).or_insert_with(|| {
                    let to = if s.text { Target::Ignore } else { Target::Keep };
                    Choice { to, unit: split_unit(&s.key).1, guessed: false }
                });
            }
            return;
        }
        let names: Vec<Option<String>> = sources.iter().map(|s| known_name(&identifier(&s.key), &known)).collect();
        let profile = Profile::detect(names.iter().flatten().map(String::as_str));
        let mut used: Vec<String> = Vec::new();
        for (s, name) in sources.iter().zip(names) {
            if self.choices.contains_key(&s.key) {
                continue;
            }
            let name = name.filter(|n| !used.contains(n) && !s.text);
            let to = match &name {
                Some(n) => Target::Param(n.clone()),
                None if self.layout == Layout::Long && !s.text => Target::Keep,
                None => Target::Ignore,
            };
            let spec = name.as_ref().and_then(|n| profile.spec(n).or_else(|| known.iter().find(|p| p.name == *n)));
            let kind = spec.map(kind_of);
            let named = unit_in_name(&s.key).filter(|u| kind.is_none() || find_unit(u).map(|u| u.kind) == kind);
            let (unit, guessed) = match (named, spec) {
                (Some(u), _) => (u, false),
                (None, Some(spec)) => unit_by_size(spec, s.median),
                (None, None) => ("raw", false),
            };
            used.extend(name);
            self.choices.insert(s.key.clone(), Choice { to, unit: unit.into(), guessed });
        }
    }

    /// Reads the form. Unknown or impossible entries count as "not chosen".
    pub fn from_form(t: &Table, form: &[(String, String)]) -> Mapping {
        let get = |k: &str| form.iter().find(|(n, _)| n == k).map_or("", |(_, v)| v.as_str());
        let col = |k: &str| get(k).parse::<usize>().ok().filter(|c| *c < t.header.len());
        let mut choices: HashMap<String, Choice> = HashMap::new();
        let mut key = String::new();
        for (k, v) in form {
            match k.as_str() {
                "source" => {
                    key = v.clone();
                    choices.insert(key.clone(), Choice { to: Target::Ignore, unit: "raw".into(), guessed: false });
                }
                "to" => {
                    if let Some(c) = choices.get_mut(&key) {
                        c.to = Target::parse(v);
                    }
                }
                "unit" => {
                    if let Some(c) = choices.get_mut(&key) {
                        c.unit = v.clone();
                    }
                }
                _ => {}
            }
        }
        let mut m = Mapping {
            layout: match get("layout") {
                "long" => Layout::Long,
                "log" => Layout::Log,
                _ => Layout::Wide,
            },
            device: col("device"),
            device_name: get("device_name").trim().into(),
            time: col("time"),
            clock: col("clock"),
            qubit: match get("qubit") {
                "names" => Some(QubitFrom::Names),
                "device" => Some(QubitFrom::Device),
                _ => col("qubit").map(QubitFrom::Column),
            },
            param: col("param"),
            value: col("value"),
            text: col("text"),
            choices,
        };
        if m.layout == Layout::Log && m.text.is_none() {
            m.text = m.guess_text(t);
        }
        // unit names of readings are free text, those of calibration values are not
        let units_ok = |c: &Choice| m.qubit == Some(QubitFrom::Device) || find_unit(&c.unit).is_some();
        if !m.choices.values().all(units_ok) {
            m.choices.clear();
        }
        m.fill_choices(t);
        m
    }

    /// The assignment in words, for the audit trail.
    pub fn describe(&self, t: &Table) -> Vec<String> {
        let name = |c: usize| format!("'{}'", t.header.get(c).map_or("", String::as_str));
        let mut out = Vec::new();
        if !t.sheet.is_empty() {
            out.push(format!("worksheet: '{}'", t.sheet));
        }
        out.push(self.device.map_or_else(|| format!("device: {}", self.device_name), |c| format!("device: {}", name(c))));
        if let Some(c) = self.time {
            out.push(format!("time: {}", name(c)));
        }
        out.push(match self.qubit {
            Some(QubitFrom::Column(c)) => format!("qubit: {}", name(c)),
            Some(QubitFrom::Names) => "qubit: from the column names".into(),
            _ => "qubit: none".into(),
        });
        if let (Layout::Long, Some(p), Some(v)) = (self.layout, self.param, self.value) {
            out.push(format!("quantity: {}, value: {}", name(p), name(v)));
        }
        let mut keys: Vec<&String> = self.choices.keys().collect();
        keys.sort_unstable();
        for k in keys {
            let c = &self.choices[k];
            let unit = find_unit(&c.unit).map_or(c.unit.as_str(), |u| u.label);
            match &c.to {
                Target::Ignore => out.push(format!("'{k}' ignored")),
                Target::Keep => out.push(format!("'{k}' as {}, unit: {unit}", identifier(k))),
                Target::Param(p) => out.push(format!("'{k}' as {p}, unit: {unit}")),
            }
        }
        out
    }

    /// Time stamps of all rows and their notation.
    fn stamps(&self, t: &Table) -> Result<(Vec<String>, TimeFormat)> {
        let time = self.time.context("choose the column with the time")?;
        let stamps: Vec<String> = (0..t.rows.len())
            .map(|r| {
                let date = t.cell(r, time);
                match self.clock.map(|c| t.cell(r, c)).filter(|c| !c.is_empty()) {
                    Some(clock) => format!("{} {clock}", date.strip_suffix("T00:00:00").unwrap_or(date)),
                    None => date.to_string(),
                }
            })
            .collect();
        let format = TimeFormat::detect(stamps.iter().map(String::as_str))?;
        Ok((stamps, format))
    }

    fn parse_stamp(&self, t: &Table, r: usize, stamps: &[String], format: TimeFormat) -> Result<DateTime<Utc>> {
        format.parse(&stamps[r]).with_context(|| {
            let name = self.time.map_or("time", |c| &t.header[c]);
            format!("line {}: {name} '{}' is not a date like 2026-01-31 or 2026-01-31T06:00:00Z", t.lines[r], stamps[r])
        })
    }

    fn device_of<'a>(&'a self, t: &'a Table, r: usize) -> Result<&'a str> {
        let name = self.device.map_or(self.device_name.as_str(), |c| t.cell(r, c));
        if name.is_empty() {
            match self.device {
                Some(c) => bail!("line {}: '{}' must not be empty", t.lines[r], t.header[c]),
                None => bail!("enter the name of the device"),
            }
        }
        Ok(name)
    }

    /// Readings of the whole device, by device and channel.
    pub fn channels(&self, t: &Table) -> Result<Vec<Channel>> {
        let (stamps, format) = self.stamps(t)?;
        if self.layout == Layout::Long && (self.param.is_none() || self.value.is_none()) {
            bail!("choose the columns with quantity and value");
        }
        let sources: Vec<Source> = self
            .sources(t)
            .into_iter()
            .filter(|s| self.choices.get(&s.key).is_some_and(|c| c.to != Target::Ignore))
            .collect();
        if sources.is_empty() {
            bail!("choose at least one quantity");
        }
        if sources.len() > MAX_SOURCES {
            bail!("the file seems to have {} different quantities; please check the assignment", sources.len());
        }
        let mut out: Vec<Channel> = Vec::new();
        let mut index: HashMap<(String, usize), usize> = HashMap::new();
        for r in 0..t.rows.len() {
            for (i, s) in sources.iter().enumerate() {
                if self.param.is_some_and(|p| self.layout == Layout::Long && t.cell(r, p) != s.key) {
                    continue;
                }
                let cell = t.cell(r, s.cols[0].1);
                let number = t.number(cell).map_err(|_| anyhow::anyhow!("line {}: value '{cell}' ({}) is not a number", t.lines[r], s.key))?;
                let Some(v) = number else { continue };
                let backend = self.device_of(t, r)?.to_string();
                let time = self.parse_stamp(t, r, &stamps, format)?;
                let k = *index.entry((backend.clone(), i)).or_insert_with(|| {
                    let name = split_unit(&s.key).0;
                    out.push(Channel { backend, name, unit: self.choices[&s.key].unit.trim().to_string(), points: Vec::new() });
                    out.len() - 1
                });
                out[k].points.push((time, v));
            }
        }
        for (i, a) in out.iter().enumerate() {
            if out[..i].iter().any(|b| b.backend == a.backend && b.name == a.name) {
                bail!("'{}' occurs twice in the file; ignore one of the columns", a.name);
            }
        }
        Ok(out)
    }

    /// Entries of a log.
    pub fn notes(&self, t: &Table) -> Result<Vec<Note>> {
        let (stamps, format) = self.stamps(t)?;
        let text = self.text.context("choose the column with the text")?;
        let mut out = Vec::new();
        for r in (0..t.rows.len()).filter(|r| !t.cell(*r, text).is_empty()) {
            out.push(Note {
                backend: self.device_of(t, r)?.into(),
                time: self.parse_stamp(t, r, &stamps, format)?,
                text: t.cell(r, text).into(),
            });
        }
        if out.is_empty() {
            bail!("the file contains no entries");
        }
        Ok(out)
    }

    /// Applies the assignment to calibration values of qubits.
    pub fn records(&self, t: &Table) -> Result<Vec<Record>> {
        let standard = self.choices.is_empty();
        self.time.context("choose the column with the calibration time")?;
        let qubit_from = self.qubit.context("choose where the qubit number is")?;
        if self.layout == Layout::Long && (self.param.is_none() || self.value.is_none()) {
            bail!("choose the columns with quantity and value");
        }
        if self.layout == Layout::Long && qubit_from == QubitFrom::Names {
            bail!("with one row per value, the qubit number has to be in a column of its own");
        }
        if self.device.is_none() && self.device_name.is_empty() {
            bail!("enter a name for the device");
        }
        let sources = self.sources(t);
        if sources.len() > MAX_SOURCES {
            bail!("the file seems to have {} different quantities; please check the assignment", sources.len());
        }

        // target name and factor per source
        let known = known_params();
        let mut plan: HashMap<&str, (String, f64)> = HashMap::new();
        for s in &sources {
            if standard {
                plan.insert(&s.key, (s.key.clone(), 1.0));
                continue;
            }
            let Some(c) = self.choices.get(&s.key) else { continue };
            let unit = find_unit(&c.unit).with_context(|| format!("'{}': unknown unit", s.key))?;
            let name = match &c.to {
                Target::Ignore => continue,
                Target::Keep => Some(identifier(&s.key)).filter(|n| !n.is_empty()).unwrap_or_else(|| s.key.clone()),
                Target::Param(p) => {
                    let spec = known.iter().find(|k| k.name == *p).with_context(|| format!("unknown quantity '{p}'"))?;
                    let kind = kind_of(spec);
                    if kind != Kind::Other && unit.kind != kind {
                        let want: Vec<&str> = UNITS.iter().filter(|u| u.kind == kind).map(|u| u.label).collect();
                        bail!("'{}': choose the unit of {} ({})", s.key, spec.label, want.join(", "));
                    }
                    p.clone()
                }
            };
            if let Some((other, _)) = plan.iter().find(|(_, (n, _))| *n == name) {
                bail!("'{other}' and '{}' are both assigned to {name}; ignore one of them", s.key);
            }
            plan.insert(&s.key, (name, unit.factor));
        }
        if plan.is_empty() {
            bail!("{}", if standard { "the file contains no calibration values" } else { "assign at least one quantity" });
        }

        let (stamps, format) = self.stamps(t)?;
        let mut out = Vec::new();
        for r in 0..t.rows.len() {
            let line = t.lines[r];
            // cells of this row that carry a value
            let mut cells: Vec<(&(String, f64), Option<i64>, &str)> = Vec::new();
            if self.layout == Layout::Long {
                let key = t.cell(r, self.param.unwrap());
                let cell = t.cell(r, self.value.unwrap());
                if key.is_empty() && !cell.is_empty() {
                    bail!("line {line}: '{}' must not be empty", t.header[self.param.unwrap()]);
                }
                if let Some(p) = plan.get(key) {
                    cells.push((p, None, cell));
                }
            } else {
                for s in &sources {
                    if let Some(p) = plan.get(s.key.as_str()) {
                        cells.extend(s.cols.iter().map(|(q, c)| (p, *q, t.cell(r, *c))));
                    }
                }
            }
            cells.retain(|(_, _, cell)| !cell.is_empty());
            if cells.is_empty() {
                continue;
            }
            let backend = self.device_of(t, r)?;
            let when = self.parse_stamp(t, r, &stamps, format)?.to_rfc3339();
            let row_qubit = match qubit_from {
                QubitFrom::Names | QubitFrom::Device => None,
                QubitFrom::Column(c) => {
                    let s = t.cell(r, c);
                    Some(parse_qubit(s).with_context(|| format!("line {line}: {} '{s}' is not a qubit number", t.header[c]))?)
                }
            };
            for ((name, factor), qubit, cell) in cells {
                let value = t.number(cell).map_err(|_| anyhow::anyhow!("line {line}: value '{cell}' ({name}) is not a number"))?;
                let Some(value) = value else { continue };
                let Some(qubit) = qubit.or(row_qubit) else { continue };
                let value = if *factor == 1.0 { value } else { value * factor };
                out.push(Record { backend: backend.into(), calibrated_at: when.clone(), qubit, param: name.clone(), value });
            }
        }
        if out.is_empty() {
            bail!("the file contains no calibration values");
        }
        Ok(out)
    }
}

fn describe<'a>(t: &Table, s: &mut Source, cells: impl Iterator<Item = &'a str>) {
    let (mut filled, mut numbers) = (0, Vec::new());
    for c in cells.filter(|c| !c.is_empty()) {
        if s.sample.is_empty() {
            s.sample = c.chars().take(24).collect();
        }
        match t.number(c) {
            Ok(Some(v)) => numbers.push(v),
            Ok(None) => continue,
            Err(()) => {}
        }
        filled += 1;
    }
    s.text = numbers.len() * 2 < filled || filled == 0;
    s.median = median(numbers);
}

/// Unit under which the typical value is plausible; the flag says that it is
/// a guess worth checking.
fn unit_by_size(spec: &ParamSpec, median: Option<f64>) -> (&'static str, bool) {
    let kind = kind_of(spec);
    let base = match kind {
        Kind::Time => "s",
        Kind::Frequency => "hz",
        Kind::Fraction => "fraction",
        Kind::Other => return ("raw", false),
    };
    let Some(m) = median else { return (base, true) };
    let Some([lo, hi]) = spec.plausible_range() else { return (base, true) };
    let fits = |u: &&Unit| u.kind == kind && (lo..=hi).contains(&(m * u.factor));
    if UNITS.iter().find(|u| u.key == base).is_some_and(|u| fits(&u)) {
        return (base, kind != Kind::Fraction);
    }
    let order = ["us", "ms", "ns", "ghz", "mhz", "khz", "percent"];
    let found = order.iter().filter_map(|k| find_unit(k)).find(fits);
    (found.map_or(base, |u| u.key), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(s: &str) -> Table {
        Table::read(s.as_bytes(), "").unwrap()
    }
    fn one<'a>(r: &'a [Record], q: i64, p: &str) -> &'a Record {
        r.iter().find(|r| r.qubit == q && r.param == p).unwrap_or_else(|| panic!("no {p} of {q} in {r:?}"))
    }
    fn close(a: f64, b: f64) -> bool {
        (a / b - 1.0).abs() < 1e-12
    }

    #[test]
    fn one_row_per_qubit() {
        // names as in the table IBM offers for download, plus time and device
        let t = table(
            "Backend,Date,Qubit,T1 (us),T2 (us),Frequency (GHz),Readout assignment error ,√x (sx) error ,CZ error ,Operational\n\
             fez,2026-01-31 06:00:00+00:00,0,182.5,90.1,4.9,1.3e-2,2.5e-4,0_1:0.003,Yes\n\
             fez,2026-02-01 06:00:00+00:00,0,175.5,,4.9,1.4e-2,2.6e-4,0_1:0.004,Yes\n",
        );
        assert!(Mapping::standard(&t).is_none());
        let m = Mapping::guess(&t, "x.csv", &[]);
        assert!(m.layout == Layout::Wide);
        let to: Vec<_> = m.sources(&t).iter().map(|s| m.choices[&s.key].to.as_str().to_string()).collect();
        assert_eq!(to, ["t1", "t2", "frequency", "readout_error", "sx_error", "", ""]);
        let r = m.records(&t).unwrap();
        assert_eq!(r.len(), 9, "empty T2 is left out");
        assert!(close(one(&r, 0, "t1").value, 182.5e-6) && close(one(&r, 0, "frequency").value, 4.9e9));
        assert_eq!(one(&r, 0, "sx_error").value, 2.5e-4);
        assert_eq!((r[0].backend.as_str(), r[0].calibrated_at.as_str()), ("fez", "2026-01-31T06:00:00+00:00"));
    }

    #[test]
    fn one_row_per_time() {
        let t = table("Datum;T1 Q0 (µs);T1 Q1 (µs);q0_readout_error_pct;q1_readout_error_pct;Temperatur\n31.01.2026 06:00;50,5;60;1,2;1,3;10\n01.02.2026 06:00;51;61;1,2;1,3;10\n");
        let m = Mapping::guess(&t, "C:\\daten\\Lab 3.csv", &[]);
        assert_eq!(m.qubit, Some(QubitFrom::Names));
        assert_eq!(m.device_name, "Lab 3");
        let r = m.records(&t).unwrap();
        assert_eq!(r.len(), 8);
        assert!(close(one(&r, 0, "t1").value, 50.5e-6) && close(one(&r, 1, "t1").value, 60e-6));
        assert!(close(one(&r, 1, "readout_error").value, 0.013));
        assert_eq!(r[0].calibrated_at, "2026-01-31T06:00:00+00:00");
    }

    #[test]
    fn one_row_per_value_with_other_names() {
        let t = table("device,timestamp,qubit,metric,value\nlab,1769839200,Q1,T1,80\nlab,1769839200,Q1,anharmonicity,-0.33\nlab,1769925600,Q1,T1,82\n");
        let mut m = Mapping::guess(&t, "x.csv", &[]);
        assert!(m.layout == Layout::Long);
        // no unit in the name: 80 can only be microseconds, but the user should check
        assert_eq!(m.choices["T1"], Choice { to: Target::Param("t1".into()), unit: "us".into(), guessed: true });
        assert_eq!(m.choices["anharmonicity"].to, Target::Keep);
        let r = m.records(&t).unwrap();
        assert!(close(one(&r, 1, "t1").value, 80e-6));
        assert_eq!(one(&r, 1, "anharmonicity").value, -0.33);
        // wrong unit, duplicate target, nothing assigned
        m.choices.get_mut("T1").unwrap().unit = "ghz".into();
        assert!(m.records(&t).unwrap_err().to_string().contains("choose the unit of T1 (s, ms, µs, ns)"));
        m.choices.get_mut("T1").unwrap().unit = "us".into();
        *m.choices.get_mut("anharmonicity").unwrap() = Choice { to: Target::Param("t1".into()), unit: "s".into(), guessed: false };
        assert!(m.records(&t).unwrap_err().to_string().contains("both assigned to t1"));
        m.choices.values_mut().for_each(|c| c.to = Target::Ignore);
        assert!(m.records(&t).unwrap_err().to_string().contains("at least one quantity"));
    }

    #[test]
    fn form_round_trip() {
        let t = table("when,n,relax,other\n2026-01-01,0,50,1\n2026-01-02,0,51,1\n");
        let form = |s: &str| -> Vec<(String, String)> {
            s.split('&').map(|p| p.split_once('=').map(|(a, b)| (a.into(), b.replace("%3D", "="))).unwrap()).collect()
        };
        let m = Mapping::from_form(&t, &form("layout=wide&device=&device_name=lab&time=0&qubit=1&source=relax&to=t1&unit=us&source=other&to=%3D&unit=raw"));
        let r = m.records(&t).unwrap();
        assert!(close(one(&r, 0, "t1").value, 50e-6) && one(&r, 0, "other").value == 1.0);
        // out-of-range columns count as not chosen
        let m = Mapping::from_form(&t, &form("layout=wide&device_name=lab&time=99&qubit=1"));
        assert!(m.records(&t).unwrap_err().to_string().contains("calibration time"));
    }

    #[test]
    fn qubit_in_column_names() {
        assert_eq!(split_qubit("T1 Q3 (us)"), Some((3, "T1 (us)".into())));
        assert_eq!(split_qubit("q12_t1_us"), Some((12, "t1_us".into())));
        assert_eq!(split_qubit("Qubit 4 T2"), Some((4, "T2".into())));
        assert_eq!(split_qubit("T1"), None);
        assert_eq!(split_qubit("quality 3"), None);
        assert_eq!(split_qubit("Q3"), None, "no quantity left");
    }

    #[test]
    fn cryostat_readings() {
        let dev = ["fez".to_string()];
        let t = table("Date;Time;MXC temperature (mK);P1_mbar;Status\n31.01.2026;06:00:00;10,5;1e-5;ok\n31.01.2026;07:00:00;;2e-5;ok\n");
        let m = Mapping::guess(&t, "fridge.csv", &dev);
        assert!(m.is_context() && m.qubit == Some(QubitFrom::Device) && m.clock == Some(1));
        assert_eq!(m.device_name, "fez");
        let c = m.channels(&t).unwrap();
        let names: Vec<_> = c.iter().map(|c| (c.name.as_str(), c.unit.as_str(), c.points.len())).collect();
        assert_eq!(names, [("MXC temperature", "mK", 1), ("P1", "mbar", 2)]);
        assert_eq!(c[1].points[1].0.to_rfc3339(), "2026-01-31T07:00:00+00:00");
        // one row per value
        let t = table("device,time,channel,value\nfez,2026-01-31T06:00:00Z,Lab (°C),21.5\nfez,2026-01-31T06:00:00Z,Door,1\n");
        let m = Mapping::guess(&t, "x.csv", &dev);
        let c = m.channels(&t).unwrap();
        assert_eq!((c.len(), c[0].unit.as_str(), c[0].backend.as_str()), (2, "°C", "fez"));
        // several devices known: the user has to say which one
        let two = ["a".to_string(), "b".to_string()];
        let t = table("time,Lab (°C)\n2026-01-31T06:00:00Z,21.5\n");
        assert!(Mapping::guess(&t, "x.csv", &two).channels(&t).unwrap_err().to_string().contains("name of the device"));
    }

    #[test]
    fn log_entries() {
        let t = table("Datum,Wer,Ereignis\n2026-01-31,HS,Laser serviced\n2026-02-03,HS,\n2026-02-05,HS,Cooldown\n");
        let m = Mapping::guess(&t, "log.csv", &["ion".into()]);
        assert_eq!((m.layout, m.text), (Layout::Log, Some(2)));
        let n = m.notes(&t).unwrap();
        assert_eq!(n.len(), 2);
        assert_eq!((n[0].backend.as_str(), n[0].text.as_str()), ("ion", "Laser serviced"));
    }

    #[test]
    fn calibration_without_known_qubit_column_is_not_context() {
        let t = table("date,number,T1 (us)\n2026-01-31,0,80\n");
        let m = Mapping::guess(&t, "x.csv", &["dev".into()]);
        assert!(!m.is_context() && m.qubit.is_none());
    }
}
