//! The measurements of a device as they were imported, in the standard format.
//! Compiler signals and receipts need the single values, which the analysed
//! series no longer contain. Anybody can download the file and compute a
//! receipt again from it.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Duration, Utc};
use emmy_noether_signal::{Overlay, Receipt};
use rusqlite::{params, Connection, OptionalExtension};

use crate::analysis::{parse_time, Record, Settings};
use crate::audit::Source;
use crate::import::parse_file;
use crate::profiles::Profile;
use crate::signal;
use crate::views::slug;

pub struct History {
    pub device: String,
    pub profile: Profile,
    /// The measurements as CSV.
    pub csv: Vec<u8>,
}

/// Runs to compare, as typed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ask {
    pub run: String,
    pub baseline: String,
    pub qubits: String,
}

pub fn file_name(device: &str) -> String {
    format!("history-{}.csv", slug(device))
}

/// CSV of the records, with the columns of the command line.
pub fn to_csv(records: &[Record]) -> Result<Vec<u8>> {
    let mut w = csv::Writer::from_writer(Vec::new());
    w.write_record(["backend", "calibrated_at", "qubit", "param", "value"])?;
    for r in records {
        w.write_record([&r.backend, &r.calibrated_at, &r.qubit.to_string(), &r.param, &r.value.to_string()])?;
    }
    Ok(w.into_inner().map_err(|e| e.into_error())?)
}

/// Stores the measurements and the overlay of every device in `backends`.
pub fn store(conn: &mut Connection, records: &[Record], backends: &[String], profile: &Profile, s: &Settings, now: DateTime<Utc>) -> Result<()> {
    let mut by: HashMap<&str, Vec<Record>> = HashMap::new();
    for r in records {
        by.entry(&r.backend).or_default().push(r.clone());
    }
    let mut rows = Vec::new();
    for b in backends {
        let Some(own) = by.get(b.as_str()) else { continue };
        let csv = to_csv(own)?;
        // without an overlay (e.g. no usable qubit numbers) the rest still works
        let overlay = signal::overlays(own, profile, s, &crate::hash::sha256_hex(&csv), now).ok().and_then(|mut o| o.pop());
        let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&csv)?;
        rows.push((b, z.finish()?, overlay.map(|o| serde_json::to_string(&o)).transpose()?));
    }
    let profile = serde_json::to_string(profile)?;
    let tx = conn.transaction()?;
    for (b, csv, overlay) in rows {
        tx.execute("INSERT OR REPLACE INTO histories (backend, profile_json, csv, overlay_json) VALUES (?1, ?2, ?3, ?4)", params![b, profile, csv, overlay])?;
    }
    tx.commit()?;
    Ok(())
}

/// `None` for devices imported with a version that did not keep the measurements.
pub fn load(conn: &Connection, device: &str) -> Result<Option<History>> {
    let row: Option<(String, Vec<u8>)> =
        conn.query_row("SELECT profile_json, csv FROM histories WHERE backend = ?1", [device], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
    let Some((profile, z)) = row else { return Ok(None) };
    let mut csv = Vec::new();
    flate2::read::DeflateDecoder::new(&z[..]).read_to_end(&mut csv).context("the stored measurements are damaged")?;
    Ok(Some(History { device: device.into(), profile: serde_json::from_str(&profile)?, csv }))
}

pub fn exists(conn: &Connection, device: &str) -> Result<bool> {
    Ok(conn.prepare("SELECT 1 FROM histories WHERE backend = ?1")?.exists([device])?)
}

pub fn overlay(conn: &Connection, device: &str) -> Result<Option<Overlay>> {
    let json: Option<Option<String>> = conn.query_row("SELECT overlay_json FROM histories WHERE backend = ?1", [device], |r| r.get(0)).optional()?;
    Ok(json.flatten().map(|j| serde_json::from_str(&j)).transpose()?)
}

/// Time of a run; a date alone means the end of that day, as on the command line.
pub fn run_time(text: &str) -> Result<DateTime<Utc>> {
    let t = parse_time(text).with_context(|| format!("'{}' is not a time (use e.g. 2026-12-24T06:00)", text.trim()))?;
    Ok(if text.trim().len() == 10 { t + Duration::seconds(86_399) } else { t })
}

impl History {
    /// Without times: the latest values against those 14 days before.
    pub fn receipt(&self, ask: &Ask, now: DateTime<Utc>) -> Result<Receipt> {
        let records = parse_file(&self.csv)?;
        let run = match ask.run.trim() {
            "" => records.iter().filter_map(|r| parse_time(&r.calibrated_at)).max().context("no measurements")? + Duration::milliseconds(999),
            t => run_time(t).context("run")?,
        };
        // whole seconds, as in the form of the page; the latest value is included
        let run = DateTime::from_timestamp(run.timestamp(), 0).context("run")?;
        let baseline = match ask.baseline.trim() {
            "" => run - Duration::days(14),
            t => run_time(t).context("baseline")?,
        };
        let mut used = Vec::new();
        for q in ask.qubits.split([',', ' ', ';']).filter(|q| !q.is_empty()) {
            used.push(q.trim_start_matches(['q', 'Q']).parse().ok().with_context(|| format!("'{q}' is not a qubit number"))?);
        }
        if used.len() > 10_000 {
            bail!("too many qubits");
        }
        let source = Source::new(&file_name(&self.device), &self.csv, vec![]);
        signal::receipt(&records, &source, &self.device, &self.profile, &Settings::default(), baseline, run, &used, vec![], now)
    }
}

/// Keeps results that depend on one number only and take a moment to simulate.
pub(crate) fn remembered<T: Clone>(cache: &Mutex<HashMap<usize, T>>, key: usize, make: impl FnOnce() -> T) -> T {
    if let Some(v) = cache.lock().unwrap().get(&key) {
        return v.clone();
    }
    let v = make();
    cache.lock().unwrap().insert(key, v.clone());
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_survive_storage_exactly() {
        let values = [1.234567890123456e-4, 0.1 + 0.2, 5e-324, 1e300, 0.99999999999, 4.2e9];
        let r: Vec<Record> = values
            .iter()
            .enumerate()
            .map(|(i, v)| Record { backend: "lab, \"A\"".into(), calibrated_at: format!("2026-01-0{}T06:00:00+02:00", i + 1), qubit: 3, param: "t1".into(), value: *v })
            .collect();
        let back = parse_file(&to_csv(&r).unwrap()).unwrap();
        assert_eq!(back.len(), r.len());
        for (a, b) in r.iter().zip(&back) {
            assert_eq!((&a.backend, &a.param, a.qubit, a.value), (&b.backend, &b.param, b.qubit, b.value));
            assert_eq!(parse_time(&a.calibrated_at), parse_time(&b.calibrated_at));
        }
    }
}
