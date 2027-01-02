//! Platform profiles: which quantities a platform reports, how each is
//! transformed and judged, and at what time resolution the calibration
//! history is analysed.
//!
//! Built-in profiles live in `server/profiles/*.toml` and are compiled into
//! the binary; a custom TOML file with the same format can be passed instead.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

pub const BUILTIN: [(&str, &str); 3] = [
    ("superconducting", include_str!("../profiles/superconducting.toml")),
    ("trapped-ion", include_str!("../profiles/trapped_ion.toml")),
    ("neutral-atom", include_str!("../profiles/neutral_atom.toml")),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transform {
    /// Natural log: positive quantities that fluctuate multiplicatively (T1, error rates).
    Log,
    /// ln(p / (1 - p)): probabilities and fidelities in (0, 1).
    Logit,
    /// No transform: frequencies, offsets.
    None,
}

impl Transform {
    /// Whether a raw value can be transformed (others are dropped at import).
    pub fn accepts(&self, v: f64) -> bool {
        match self {
            Transform::Log => v > 0.0,
            Transform::Logit => (0.0..=1.0).contains(&v),
            Transform::None => true,
        }
    }
    pub fn apply(&self, v: f64) -> f64 {
        match self {
            Transform::Log => v.ln(),
            Transform::Logit => {
                let p = v.clamp(1e-9, 1.0 - 1e-9);
                (p / (1.0 - p)).ln()
            }
            Transform::None => v,
        }
    }
    pub fn inverse(&self, y: f64) -> f64 {
        match self {
            Transform::Log => y.exp(),
            Transform::Logit => 1.0 / (1.0 + (-y).exp()),
            Transform::None => y,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Transform::Log => "log",
            Transform::Logit => "logit",
            Transform::None => "none",
        }
    }
    pub fn parse(s: &str) -> Transform {
        match s {
            "log" => Transform::Log,
            "logit" => Transform::Logit,
            _ => Transform::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    HigherIsBetter,
    LowerIsBetter,
    /// Drift in either direction matters (frequencies); deviations are shown as higher / lower.
    Neutral,
}

impl Direction {
    /// Sign that turns "value went up" into "worse" (+1) or "better" (-1); +1 for neutral (= higher).
    pub fn worse_sign(&self) -> f64 {
        match self {
            Direction::HigherIsBetter => -1.0,
            Direction::LowerIsBetter | Direction::Neutral => 1.0,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Direction::HigherIsBetter => "higher_is_better",
            Direction::LowerIsBetter => "lower_is_better",
            Direction::Neutral => "neutral",
        }
    }
    pub fn parse(s: &str) -> Direction {
        match s {
            "higher_is_better" => Direction::HigherIsBetter,
            "lower_is_better" => Direction::LowerIsBetter,
            _ => Direction::Neutral,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParamSpec {
    pub name: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_transform")]
    pub transform: Transform,
    #[serde(default = "default_direction")]
    pub direction: Direction,
    #[serde(default)]
    pub unit: String,
    #[serde(default = "one")]
    pub scale: f64,
    /// Range of typical values (before `scale`); a median outside means that
    /// the file probably uses another unit.
    #[serde(default)]
    pub plausible: Option<[f64; 2]>,
}

fn default_transform() -> Transform {
    Transform::None
}
fn default_direction() -> Direction {
    Direction::Neutral
}
fn one() -> f64 {
    1.0
}

impl ParamSpec {
    /// Unit expected in the CSV, before `scale` converts to the display unit.
    pub fn csv_unit(&self) -> &str {
        match self.unit.as_str() {
            "" => "fraction, 0 to 1",
            "µs" | "ms" if self.scale != 1.0 => "seconds",
            "GHz" | "MHz" | "kHz" if self.scale != 1.0 => "Hz",
            u => u,
        }
    }

    /// Range for the unit check; fractions are always within 0 and 1.
    pub fn plausible_range(&self) -> Option<[f64; 2]> {
        self.plausible.or((self.unit.is_empty() && self.transform != Transform::None).then_some([0.0, 1.0]))
    }

    /// Spec for a quantity the profile does not know: shown as it is.
    pub fn unknown(name: &str) -> ParamSpec {
        ParamSpec {
            name: name.into(),
            label: name.into(),
            transform: Transform::None,
            direction: Direction::Neutral,
            unit: String::new(),
            scale: 1.0,
            plausible: None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawProfile {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default = "d1")]
    resolution: String,
    #[serde(default = "d3")]
    max_gap: String,
    #[serde(default = "d20")]
    min_segment: String,
    #[serde(default = "d3")]
    sync_window: String,
    #[serde(default = "d14")]
    recent_window: String,
    #[serde(default)]
    refine_shifts: bool,
    #[serde(default)]
    param: Vec<ParamSpec>,
}
fn d1() -> String {
    "1d".into()
}
fn d3() -> String {
    "3d".into()
}
fn d14() -> String {
    "14d".into()
}
fn d20() -> String {
    "20d".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    pub description: String,
    /// Bin width in seconds.
    pub step_s: i64,
    /// Gaps up to this many bins are interpolated.
    pub max_gap_bins: i64,
    pub min_segment_bins: usize,
    pub sync_window_s: i64,
    pub recent_window_bins: usize,
    /// Second segmentation pass with the spread re-estimated from residuals
    /// (finds small shifts next to large ones; see level_shift.rs).
    pub refine_shifts: bool,
    pub params: Vec<ParamSpec>,
}

/// Parses durations like "15m", "6h", "1d", "2w" into seconds.
pub fn parse_duration(s: &str) -> Result<i64> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: i64 = num.parse().with_context(|| format!("invalid duration '{s}'"))?;
    let mult = match unit.trim() {
        "s" => 1,
        "m" | "min" => 60,
        "h" => 3600,
        "d" => 86_400,
        "w" => 7 * 86_400,
        u => bail!("unknown unit '{u}' in duration '{s}' (use s, m, h, d, w)"),
    };
    if n <= 0 {
        bail!("duration must be positive: '{s}'");
    }
    Ok(n * mult)
}

impl Profile {
    pub fn from_toml(text: &str) -> Result<Profile> {
        let raw: RawProfile = toml::from_str(text).context("invalid profile")?;
        let step_s = parse_duration(&raw.resolution)?;
        let bins = |d: &str| -> Result<i64> { Ok((parse_duration(d)? + step_s - 1) / step_s) };
        let mut params = raw.param;
        for p in &mut params {
            if p.label.is_empty() {
                p.label = p.name.clone();
            }
        }
        Ok(Profile {
            name: raw.name,
            description: raw.description,
            step_s,
            max_gap_bins: bins(&raw.max_gap)?,
            min_segment_bins: bins(&raw.min_segment)?.max(2) as usize,
            sync_window_s: parse_duration(&raw.sync_window)?,
            recent_window_bins: bins(&raw.recent_window)? as usize,
            refine_shifts: raw.refine_shifts,
            params,
        })
    }

    /// A built-in profile by name, never a file (for names that come from a web form).
    pub fn builtin(name: &str) -> Option<Profile> {
        let (_, text) = BUILTIN.iter().find(|(n, _)| *n == name)?;
        Some(Profile::from_toml(text).expect("built-in profiles are valid"))
    }

    /// The built-in profile that knows most of the given quantities; on a tie
    /// the first one, i.e. superconducting.
    pub fn detect<'a>(params: impl IntoIterator<Item = &'a str>) -> Profile {
        let params: std::collections::HashSet<&str> = params.into_iter().collect();
        BUILTIN
            .iter()
            .filter_map(|(n, _)| Profile::builtin(n))
            .rev() // max_by_key returns the last maximum
            .max_by_key(|p| params.iter().filter(|q| p.spec(q).is_some()).count())
            .unwrap()
    }

    /// A built-in name ("superconducting", "trapped-ion", "neutral-atom") or a path to a TOML file.
    pub fn load(name_or_path: &str) -> Result<Profile> {
        if let Some((_, text)) = BUILTIN.iter().find(|(n, _)| *n == name_or_path) {
            return Profile::from_toml(text);
        }
        let text = std::fs::read_to_string(name_or_path).with_context(|| {
            let names: Vec<&str> = BUILTIN.iter().map(|(n, _)| *n).collect();
            format!("'{name_or_path}' is neither a built-in profile ({}) nor a readable file", names.join(", "))
        })?;
        Profile::from_toml(&text)
    }

    pub fn spec(&self, param: &str) -> Option<&ParamSpec> {
        self.params.iter().find(|p| p.name == param)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_platform_from_quantities() {
        assert_eq!(Profile::detect(["t1", "t2", "readout_error"]).name, "superconducting");
        assert_eq!(Profile::detect(["single_qubit_fidelity", "t2"]).name, "trapped-ion");
        assert_eq!(Profile::detect(["atom_loss", "readout_fidelity"]).name, "neutral-atom");
        assert_eq!(Profile::detect(["t2"]).name, "superconducting");
        assert_eq!(Profile::detect(["something"]).name, "superconducting");
        assert!(Profile::builtin("/etc/passwd").is_none());
    }

    #[test]
    fn csv_units() {
        let unit = |p: &str, q: &str| Profile::builtin(p).unwrap().spec(q).unwrap().csv_unit().to_string();
        assert_eq!(unit("superconducting", "t1"), "seconds");
        assert_eq!(unit("superconducting", "frequency"), "Hz");
        assert_eq!(unit("trapped-ion", "t2"), "seconds");
        assert_eq!(unit("trapped-ion", "heating_rate"), "quanta/s");
        assert_eq!(unit("trapped-ion", "single_qubit_fidelity"), "fraction, 0 to 1");
    }

    #[test]
    fn builtins_parse() {
        for (name, _) in BUILTIN {
            let p = Profile::load(name).unwrap();
            assert_eq!(p.name, name);
            assert!(!p.params.is_empty());
        }
        let sc = Profile::load("superconducting").unwrap();
        assert_eq!((sc.step_s, sc.max_gap_bins, sc.min_segment_bins), (86_400, 3, 20));
        assert!(!sc.refine_shifts, "superconducting must stay identical to the Stage 1 analysis");
        assert_eq!(sc.recent_window_bins, 14);
        let ion = Profile::load("trapped-ion").unwrap();
        assert_eq!((ion.step_s, ion.max_gap_bins, ion.min_segment_bins), (21_600, 4, 20));
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("15m").unwrap(), 900);
        assert_eq!(parse_duration("6h").unwrap(), 21_600);
        assert_eq!(parse_duration("2w").unwrap(), 1_209_600);
        assert!(parse_duration("3x").is_err());
        assert!(parse_duration("0d").is_err());
    }

    #[test]
    fn transforms_round_trip() {
        for t in [Transform::Log, Transform::Logit, Transform::None] {
            for v in [0.001, 0.37, 0.995] {
                assert!((t.inverse(t.apply(v)) - v).abs() < 1e-12, "{t:?} {v}");
            }
        }
        assert!(!Transform::Logit.accepts(1.2));
        assert!(!Transform::Log.accepts(0.0));
    }

    #[test]
    fn custom_profile_defaults() {
        let p = Profile::from_toml("name = 'x'\n[[param]]\nname = 'foo'\n").unwrap();
        assert_eq!(p.step_s, 86_400);
        assert_eq!(p.params[0].label, "foo");
        assert_eq!(p.params[0].transform, Transform::None);
    }
}
