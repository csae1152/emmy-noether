//! SQLite storage of analysed series and events.
//!
//! Binned arrays are stored as JSON text per series: a device of 150 qubits
//! and a handful of quantities is a few hundred rows, and every page reads
//! whole series.

use std::collections::HashMap;

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::analysis::{fmt_time, Event, SeriesResult};
use crate::audit::Audit;
use crate::context::{Binned, Note};
use crate::profiles::{Direction, ParamSpec, Transform};

/// Bumped whenever the schema changes; older databases are rebuilt (re-import needed).
const SCHEMA_VERSION: i64 = 2;

pub fn open(path: &std::path::Path) -> Result<Connection> {
    init(Connection::open(path)?, &path.display().to_string())
}

/// Database that lives only as long as the connection (browser build).
pub fn open_in_memory() -> Result<Connection> {
    init(Connection::open_in_memory()?, "")
}

fn init(conn: Connection, name: &str) -> Result<Connection> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version != SCHEMA_VERSION {
        let had_data: bool = conn
            .query_row("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'series'", [], |r| r.get::<_, i64>(0))
            .map(|n| n > 0)?;
        if had_data {
            eprintln!("note: {name} uses an older format and was reset; please import your data again");
        }
        conn.execute_batch(
            "DROP TABLE IF EXISTS series; DROP TABLE IF EXISTS events;
             DROP TABLE IF EXISTS imports; DROP TABLE IF EXISTS params;",
        )?;
    }
    conn.execute_batch(&format!(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS series (
            id INTEGER PRIMARY KEY,
            backend TEXT NOT NULL, qubit INTEGER NOT NULL, param TEXT NOT NULL,
            start TEXT NOT NULL, step_s INTEGER NOT NULL, n INTEGER NOT NULL,
            alpha_raw REAL, alpha_corr REAL, n_shifts INTEGER NOT NULL, status TEXT NOT NULL,
            last_value REAL NOT NULL, last_deviation REAL NOT NULL,
            values_json TEXT NOT NULL, seg_means_json TEXT NOT NULL,
            deviation_json TEXT NOT NULL, breaks_json TEXT NOT NULL,
            UNIQUE(backend, qubit, param));
         CREATE TABLE IF NOT EXISTS events (
            id INTEGER PRIMARY KEY,
            backend TEXT NOT NULL, qubit INTEGER NOT NULL, param TEXT NOT NULL,
            time TEXT NOT NULL, label TEXT NOT NULL, size_sd REAL NOT NULL, neutral INTEGER NOT NULL,
            n_sync INTEGER NOT NULL, synchronous INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS events_backend_time ON events(backend, time);
         CREATE TABLE IF NOT EXISTS params (
            backend TEXT NOT NULL, param TEXT NOT NULL, ord INTEGER NOT NULL,
            label TEXT NOT NULL, unit TEXT NOT NULL, scale REAL NOT NULL,
            transform TEXT NOT NULL, direction TEXT NOT NULL,
            PRIMARY KEY(backend, param));
         CREATE TABLE IF NOT EXISTS imports (
            id INTEGER PRIMARY KEY, file TEXT NOT NULL, imported_at TEXT NOT NULL, profile TEXT NOT NULL,
            backends TEXT NOT NULL, n_series INTEGER NOT NULL, n_events INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS channels (
            backend TEXT NOT NULL, name TEXT NOT NULL, data_json TEXT NOT NULL,
            PRIMARY KEY(backend, name));
         CREATE TABLE IF NOT EXISTS audits (
            backend TEXT PRIMARY KEY, data_json TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS histories (
            backend TEXT PRIMARY KEY, profile_json TEXT NOT NULL, csv BLOB NOT NULL, overlay_json TEXT);
         CREATE TABLE IF NOT EXISTS notes (
            backend TEXT NOT NULL, time TEXT NOT NULL, text TEXT NOT NULL,
            PRIMARY KEY(backend, time, text));
         PRAGMA user_version = {SCHEMA_VERSION};"
    ))?;
    Ok(conn)
}

/// Replaces all data of the backends contained in `series`.
pub fn store(
    conn: &mut Connection,
    file: &str,
    profile: &str,
    specs: &[ParamSpec],
    series: &[SeriesResult],
    events: &[Event],
) -> Result<()> {
    let tx = conn.transaction()?;
    let mut backends: Vec<&str> = series.iter().map(|s| s.backend.as_str()).collect();
    backends.sort_unstable();
    backends.dedup();
    for b in &backends {
        for t in ["series", "events", "params"] {
            tx.execute(&format!("DELETE FROM {t} WHERE backend = ?1"), [b])?;
        }
    }
    {
        let mut ins = tx.prepare(
            "INSERT INTO series (backend, qubit, param, start, step_s, n, alpha_raw, alpha_corr, n_shifts, status,
                                 last_value, last_deviation, values_json, seg_means_json, deviation_json, breaks_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        )?;
        for s in series {
            let seg: Vec<f64> = s.seg_means.iter().map(|m| s.transform.inverse(*m)).collect();
            ins.execute(params![
                s.backend,
                s.qubit,
                s.param,
                s.start.to_rfc3339(),
                s.step_s,
                s.values.len() as i64,
                s.alpha_raw,
                s.alpha_corr,
                s.breaks.len() as i64,
                s.status.as_str(),
                *s.values.last().unwrap(),
                *s.deviation.last().unwrap(),
                serde_json::to_string(&s.values)?,
                serde_json::to_string(&seg)?,
                serde_json::to_string(&s.deviation)?,
                serde_json::to_string(&s.breaks)?,
            ])?;
        }
        let mut ev = tx.prepare(
            "INSERT INTO events (backend, qubit, param, time, label, size_sd, neutral, n_sync, synchronous)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        for e in events {
            ev.execute(params![
                e.backend,
                e.qubit,
                e.param,
                e.time.to_rfc3339(),
                fmt_time(e.time, e.step_s),
                e.size_sd,
                e.neutral,
                e.n_sync as i64,
                e.synchronous
            ])?;
        }
        let mut pr = tx.prepare(
            "INSERT INTO params (backend, param, ord, label, unit, scale, transform, direction)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for b in &backends {
            for (i, p) in specs.iter().enumerate() {
                if series.iter().any(|s| s.backend == *b && s.param == p.name) {
                    pr.execute(params![b, p.name, i as i64, p.label, p.unit, p.scale, p.transform.as_str(), p.direction.as_str()])?;
                }
            }
        }
    }
    tx.execute(
        "INSERT INTO imports (file, imported_at, profile, backends, n_series, n_events) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![file, Utc::now().to_rfc3339(), profile, backends.join(", "), series.len() as i64, events.len() as i64],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn store_audits(conn: &mut Connection, audits: &[Audit]) -> Result<()> {
    let tx = conn.transaction()?;
    for a in audits {
        tx.execute("INSERT OR REPLACE INTO audits (backend, data_json) VALUES (?1, ?2)", params![a.device, serde_json::to_string(a)?])?;
    }
    tx.commit()?;
    Ok(())
}

/// `None` for devices imported with a version before the audit.
pub fn audit(conn: &Connection, backend: &str) -> Result<Option<Audit>> {
    let j: Option<String> =
        conn.query_row("SELECT data_json FROM audits WHERE backend = ?1", [backend], |r| r.get(0)).optional()?;
    Ok(j.and_then(|j| serde_json::from_str(&j).ok()))
}

/// Adds readings (replacing channels of the same name) and log entries.
pub fn store_context(conn: &mut Connection, channels: &[(&str, Binned)], notes: &[Note]) -> Result<()> {
    let tx = conn.transaction()?;
    for (backend, c) in channels {
        tx.execute(
            "INSERT OR REPLACE INTO channels (backend, name, data_json) VALUES (?1, ?2, ?3)",
            params![backend, c.name, serde_json::to_string(c)?],
        )?;
    }
    for n in notes {
        tx.execute(
            "INSERT OR IGNORE INTO notes (backend, time, text) VALUES (?1, ?2, ?3)",
            params![n.backend, n.time.to_rfc3339(), n.text],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub fn channels(conn: &Connection, backend: &str) -> Result<Vec<Binned>> {
    let mut st = conn.prepare("SELECT data_json FROM channels WHERE backend = ?1 ORDER BY rowid")?;
    let rows = st.query_map([backend], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    rows.iter().map(|j| Ok(serde_json::from_str(j)?)).collect()
}

pub fn notes(conn: &Connection, backend: &str) -> Result<Vec<Note>> {
    let mut st = conn.prepare("SELECT time, text FROM notes WHERE backend = ?1 ORDER BY time")?;
    let rows = st
        .query_map([backend], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(t, text)| Ok(Note { backend: backend.into(), time: DateTime::parse_from_rfc3339(&t)?.with_timezone(&Utc), text }))
        .collect()
}

/// First and last calibration of a device and its time resolution in seconds.
pub fn period(conn: &Connection, backend: &str) -> Result<(DateTime<Utc>, DateTime<Utc>, i64)> {
    let spans = series_span(conn, backend)?;
    let step = spans.iter().map(|s| s.1).min().unwrap_or(86_400);
    let first = spans.iter().map(|s| s.0).min().unwrap_or_default();
    let last = spans.iter().map(|(t, st, n)| *t + Duration::seconds(st * (n - 1))).max().unwrap_or_default();
    Ok((first, last, step))
}

// ---------------------------------------------------------------------------
// Queries used by the web pages
// ---------------------------------------------------------------------------

/// Display information of a quantity, as stored at import.
#[derive(Debug, Clone, Serialize)]
pub struct ParamInfo {
    pub param: String,
    pub label: String,
    pub unit: String,
    pub scale: f64,
    pub transform: String,
    pub direction: String,
}

impl ParamInfo {
    pub fn neutral(&self) -> bool {
        Direction::parse(&self.direction) == Direction::Neutral
    }
    /// Log axis for multiplicative quantities without a unit (error rates).
    pub fn log_axis(&self) -> bool {
        Transform::parse(&self.transform) == Transform::Log && self.unit.is_empty()
    }
}

/// Quantities of a backend in profile order.
pub fn params(conn: &Connection, backend: &str) -> Result<Vec<ParamInfo>> {
    let mut st = conn.prepare(
        "SELECT param, label, unit, scale, transform, direction FROM params WHERE backend = ?1 ORDER BY ord, param",
    )?;
    let rows = st
        .query_map([backend], |r| {
            Ok(ParamInfo {
                param: r.get(0)?,
                label: r.get(1)?,
                unit: r.get(2)?,
                scale: r.get(3)?,
                transform: r.get(4)?,
                direction: r.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn param_map(conn: &Connection, backend: &str) -> Result<HashMap<String, ParamInfo>> {
    Ok(params(conn, backend)?.into_iter().map(|p| (p.param.clone(), p)).collect())
}

#[derive(Debug, Clone, Serialize)]
pub struct BackendSummary {
    pub backend: String,
    pub n_qubits: i64,
    pub first: String,
    pub last: String,
    pub step_s: i64,
    pub status_counts: Vec<(String, i64)>,
    pub n_sync_events: i64,
    pub n_local_events: i64,
    pub median_alpha: Option<f64>,
    pub profile: String,
}

pub fn backends(conn: &Connection) -> Result<Vec<String>> {
    let mut st = conn.prepare("SELECT DISTINCT backend FROM series ORDER BY backend")?;
    let rows = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(rows)
}

pub fn qubits_of(conn: &Connection, backend: &str) -> Result<Vec<i64>> {
    let mut st = conn.prepare("SELECT DISTINCT qubit FROM series WHERE backend = ?1 ORDER BY qubit")?;
    let rows = st.query_map([backend], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?;
    Ok(rows)
}

fn series_span(conn: &Connection, backend: &str) -> Result<Vec<(DateTime<Utc>, i64, i64)>> {
    let mut st = conn.prepare("SELECT start, step_s, n FROM series WHERE backend = ?1")?;
    let rows = st
        .query_map([backend], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for (s, step, n) in rows {
        out.push((DateTime::parse_from_rfc3339(&s)?.with_timezone(&Utc), step, n));
    }
    Ok(out)
}

pub fn summary(conn: &Connection, backend: &str) -> Result<BackendSummary> {
    let n_qubits: i64 = conn.query_row("SELECT COUNT(DISTINCT qubit) FROM series WHERE backend = ?1", [backend], |r| r.get(0))?;
    let (first, last, step_s) = period(conn, backend)?;
    let mut st = conn.prepare("SELECT status, COUNT(*) FROM series WHERE backend = ?1 GROUP BY status ORDER BY COUNT(*) DESC")?;
    let status_counts = st
        .query_map([backend], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let (n_sync, n_local): (i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(synchronous), 0), COALESCE(SUM(1 - synchronous), 0) FROM events WHERE backend = ?1",
        [backend],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut st = conn.prepare("SELECT alpha_corr FROM series WHERE backend = ?1 AND alpha_corr IS NOT NULL")?;
    let alphas = st.query_map([backend], |r| r.get::<_, f64>(0))?.collect::<rusqlite::Result<Vec<f64>>>()?;
    let median_alpha = if alphas.is_empty() { None } else { Some(emmy_noether_core::level_shift::median(&alphas)) };
    // profile of the most recent import that contained this backend
    let mut st = conn.prepare("SELECT profile, backends FROM imports ORDER BY id DESC")?;
    let imports = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let profile = imports
        .into_iter()
        .find(|(_, bs)| bs.split(", ").any(|b| b == backend))
        .map(|(p, _)| p)
        .unwrap_or_default();
    Ok(BackendSummary {
        backend: backend.to_string(),
        n_qubits,
        first: fmt_time(first, 86_400),
        last: fmt_time(last, 86_400),
        step_s,
        status_counts,
        n_sync_events: n_sync,
        n_local_events: n_local,
        median_alpha,
        profile,
    })
}

/// Heatmap of deviations: one row per qubit, one column per bin.
#[derive(Debug, Serialize)]
pub struct Heatmap {
    pub dates: Vec<String>,
    pub qubits: Vec<i64>,
    /// [bin index, qubit index, deviation in robust sd; positive = worse (neutral: higher)]
    pub cells: Vec<(usize, usize, f64)>,
    /// Legend words for the two ends: ["worse", "better"] or ["higher", "lower"].
    pub ends: [String; 2],
}

pub fn heatmap(conn: &Connection, backend: &str, param: &str) -> Result<Heatmap> {
    let neutral = param_map(conn, backend)?.get(param).is_some_and(|p| p.neutral());
    let ends = if neutral { ["higher".to_string(), "lower".to_string()] } else { ["worse".to_string(), "better".to_string()] };
    let mut st =
        conn.prepare("SELECT qubit, start, step_s, deviation_json FROM series WHERE backend = ?1 AND param = ?2 ORDER BY qubit")?;
    let rows = st
        .query_map([backend, param], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut parsed = Vec::new();
    for (q, start, step, dev) in rows {
        let start = DateTime::parse_from_rfc3339(&start)?.with_timezone(&Utc);
        let dev: Vec<f64> = serde_json::from_str(&dev)?;
        parsed.push((q, start, step, dev));
    }
    let Some(first) = parsed.iter().map(|p| p.1).min() else {
        return Ok(Heatmap { dates: vec![], qubits: vec![], cells: vec![], ends });
    };
    let step = parsed[0].2;
    let last = parsed.iter().map(|p| p.1 + Duration::seconds(step * (p.3.len() as i64 - 1))).max().unwrap();
    let n_bins = ((last - first).num_seconds() / step) as usize + 1;
    let dates = (0..n_bins).map(|i| fmt_time(first + Duration::seconds(step * i as i64), step)).collect();
    let mut cells = Vec::new();
    let mut qubits = Vec::new();
    for (qi, (q, start, _, dev)) in parsed.iter().enumerate() {
        qubits.push(*q);
        let off = ((*start - first).num_seconds() / step) as usize;
        for (i, v) in dev.iter().enumerate() {
            cells.push((off + i, qi, (v * 100.0).round() / 100.0));
        }
    }
    Ok(Heatmap { dates, qubits, cells, ends })
}

#[derive(Debug, Serialize)]
pub struct EventRow {
    pub backend: String,
    pub qubit: i64,
    pub param: String,
    /// Bin time as shown (date, or date and time for sub-daily bins).
    pub date: String,
    /// The same time in ISO 8601 for chart axes.
    pub time: String,
    pub size_sd: f64,
    pub neutral: bool,
    pub n_sync: i64,
    pub synchronous: bool,
}

pub fn events(conn: &Connection, backend: &str) -> Result<Vec<EventRow>> {
    let mut st = conn.prepare(
        "SELECT backend, qubit, param, label, time, size_sd, neutral, n_sync, synchronous FROM events
         WHERE backend = ?1 ORDER BY time DESC, qubit",
    )?;
    let rows = st
        .query_map([backend], |r| {
            Ok(EventRow {
                backend: r.get(0)?,
                qubit: r.get(1)?,
                param: r.get(2)?,
                date: r.get(3)?,
                time: r.get(4)?,
                size_sd: r.get(5)?,
                neutral: r.get::<_, i64>(6)? != 0,
                n_sync: r.get(7)?,
                synchronous: r.get::<_, i64>(8)? != 0,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[derive(Debug, Serialize)]
pub struct SeriesRow {
    pub param: String,
    pub label: String,
    pub unit: String,
    pub scale: f64,
    pub log_axis: bool,
    /// Probabilities and fidelities: the axis stops at 1.
    pub unit_interval: bool,
    pub n: i64,
    pub step_s: i64,
    pub alpha_raw: Option<f64>,
    pub alpha_corr: Option<f64>,
    pub n_shifts: i64,
    pub status: String,
    pub last_value: f64,
    pub dates: Vec<String>,
    pub values: Vec<f64>,
    pub seg_means: Vec<f64>,
    pub break_dates: Vec<String>,
}

pub fn qubit_series(conn: &Connection, backend: &str, qubit: i64) -> Result<Vec<SeriesRow>> {
    let info = params(conn, backend)?;
    let mut st = conn.prepare(
        "SELECT param, start, step_s, n, alpha_raw, alpha_corr, n_shifts, status, last_value,
                values_json, seg_means_json, breaks_json
         FROM series WHERE backend = ?1 AND qubit = ?2",
    )?;
    let rows = st
        .query_map(params![backend, qubit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<f64>>(4)?,
                r.get::<_, Option<f64>>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, f64>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, String>(10)?,
                r.get::<_, String>(11)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for (param, start, step, n, alpha_raw, alpha_corr, n_shifts, status, last_value, vj, sj, bj) in rows {
        let t0 = DateTime::parse_from_rfc3339(&start)?.with_timezone(&Utc);
        let breaks: Vec<usize> = serde_json::from_str(&bj)?;
        let p = info.iter().find(|p| p.param == param);
        // the chart needs full time stamps on a time axis, also for daily bins
        let iso = |i: i64| (t0 + Duration::seconds(step * i)).format("%Y-%m-%dT%H:%M:%SZ").to_string();
        out.push(SeriesRow {
            label: p.map_or(param.clone(), |p| p.label.clone()),
            unit: p.map_or(String::new(), |p| p.unit.clone()),
            scale: p.map_or(1.0, |p| p.scale),
            log_axis: p.is_some_and(|p| p.log_axis()),
            unit_interval: p.is_some_and(|p| Transform::parse(&p.transform) == Transform::Logit),
            dates: (0..n).map(iso).collect(),
            values: serde_json::from_str(&vj)?,
            seg_means: serde_json::from_str(&sj)?,
            break_dates: breaks.iter().map(|b| iso(*b as i64)).collect(),
            param,
            n,
            step_s: step,
            alpha_raw,
            alpha_corr,
            n_shifts,
            status,
            last_value,
        });
    }
    // profile order
    out.sort_by_key(|s| info.iter().position(|p| p.param == s.param).unwrap_or(usize::MAX));
    Ok(out)
}

/// Series of a backend with their status, recent shifts first, then the largest current deviation.
#[derive(Debug, Serialize)]
pub struct QubitStatus {
    pub qubit: i64,
    pub param: String,
    pub status: String,
    pub last_deviation: f64,
    pub n_shifts: i64,
}

pub fn watchlist(conn: &Connection, backend: &str, limit: i64) -> Result<Vec<QubitStatus>> {
    let mut st = conn.prepare(
        "SELECT s.qubit, s.param, s.status, s.last_deviation, s.n_shifts FROM series s
         LEFT JOIN params p ON p.backend = s.backend AND p.param = s.param
         WHERE s.backend = ?1
         ORDER BY (s.status = 'recent_shift') DESC,
                  CASE WHEN p.direction = 'neutral' THEN ABS(s.last_deviation) ELSE s.last_deviation END DESC
         LIMIT ?2",
    )?;
    let rows = st
        .query_map(params![backend, limit], |r| {
            Ok(QubitStatus { qubit: r.get(0)?, param: r.get(1)?, status: r.get(2)?, last_deviation: r.get(3)?, n_shifts: r.get(4)? })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn last_import(conn: &Connection) -> Result<Option<(String, String, String)>> {
    Ok(conn
        .query_row("SELECT file, imported_at, profile FROM imports ORDER BY id DESC LIMIT 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?)
}
