//! SQLite storage of analysed series and events.
//!
//! Daily arrays are stored as JSON text per series: a device of 150 qubits and
//! four quantities is a few hundred rows, and every page reads whole series.

use anyhow::Result;
use chrono::{Duration, NaiveDate};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use crate::analysis::{Event, SeriesResult};

pub fn open(path: &std::path::Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS series (
            id INTEGER PRIMARY KEY,
            backend TEXT NOT NULL, qubit INTEGER NOT NULL, param TEXT NOT NULL,
            start TEXT NOT NULL, n INTEGER NOT NULL,
            alpha_raw REAL, alpha_corr REAL, n_shifts INTEGER NOT NULL, status TEXT NOT NULL,
            last_value REAL NOT NULL, last_deviation REAL NOT NULL,
            values_json TEXT NOT NULL, seg_means_json TEXT NOT NULL,
            deviation_json TEXT NOT NULL, breaks_json TEXT NOT NULL,
            UNIQUE(backend, qubit, param));
         CREATE TABLE IF NOT EXISTS events (
            id INTEGER PRIMARY KEY,
            backend TEXT NOT NULL, qubit INTEGER NOT NULL, param TEXT NOT NULL,
            date TEXT NOT NULL, size_sd REAL NOT NULL, n_sync INTEGER NOT NULL, synchronous INTEGER NOT NULL);
         CREATE INDEX IF NOT EXISTS events_backend_date ON events(backend, date);
         CREATE TABLE IF NOT EXISTS imports (
            id INTEGER PRIMARY KEY, file TEXT NOT NULL, imported_at TEXT NOT NULL,
            backends TEXT NOT NULL, n_series INTEGER NOT NULL, n_events INTEGER NOT NULL);",
    )?;
    Ok(conn)
}

/// Replaces all data of the backends contained in `series`.
pub fn store(conn: &mut Connection, file: &str, series: &[SeriesResult], events: &[Event]) -> Result<()> {
    let tx = conn.transaction()?;
    let mut backends: Vec<&str> = series.iter().map(|s| s.backend.as_str()).collect();
    backends.sort_unstable();
    backends.dedup();
    for b in &backends {
        tx.execute("DELETE FROM series WHERE backend = ?1", [b])?;
        tx.execute("DELETE FROM events WHERE backend = ?1", [b])?;
    }
    {
        let mut ins = tx.prepare(
            "INSERT INTO series (backend, qubit, param, start, n, alpha_raw, alpha_corr, n_shifts, status,
                                 last_value, last_deviation, values_json, seg_means_json, deviation_json, breaks_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        )?;
        for s in series {
            ins.execute(params![
                s.backend,
                s.qubit,
                s.param,
                s.start.to_string(),
                s.values.len() as i64,
                s.alpha_raw,
                s.alpha_corr,
                s.breaks.len() as i64,
                s.status.as_str(),
                *s.values.last().unwrap(),
                *s.deviation.last().unwrap(),
                serde_json::to_string(&s.values)?,
                serde_json::to_string(&s.seg_means.iter().map(|m| if crate::analysis::is_log(&s.param) { m.exp() } else { *m }).collect::<Vec<_>>())?,
                serde_json::to_string(&s.deviation)?,
                serde_json::to_string(&s.breaks)?,
            ])?;
        }
        let mut ev = tx.prepare(
            "INSERT INTO events (backend, qubit, param, date, size_sd, n_sync, synchronous)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for e in events {
            ev.execute(params![e.backend, e.qubit, e.param, e.date.to_string(), e.size_sd, e.n_sync as i64, e.synchronous])?;
        }
    }
    tx.execute(
        "INSERT INTO imports (file, imported_at, backends, n_series, n_events) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![file, chrono::Utc::now().to_rfc3339(), backends.join(", "), series.len() as i64, events.len() as i64],
    )?;
    tx.commit()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Queries used by the web pages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct BackendSummary {
    pub backend: String,
    pub n_qubits: i64,
    pub params: Vec<String>,
    pub first_day: String,
    pub last_day: String,
    pub status_counts: Vec<(String, i64)>,
    pub n_sync_events: i64,
    pub n_local_events: i64,
    pub median_alpha: Option<f64>,
}

pub fn backends(conn: &Connection) -> Result<Vec<String>> {
    let mut st = conn.prepare("SELECT DISTINCT backend FROM series ORDER BY backend")?;
    let rows = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(rows)
}

pub fn params_of(conn: &Connection, backend: &str) -> Result<Vec<String>> {
    let mut st = conn.prepare("SELECT DISTINCT param FROM series WHERE backend = ?1 ORDER BY param")?;
    let rows = st.query_map([backend], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(rows)
}

pub fn qubits_of(conn: &Connection, backend: &str) -> Result<Vec<i64>> {
    let mut st = conn.prepare("SELECT DISTINCT qubit FROM series WHERE backend = ?1 ORDER BY qubit")?;
    let rows = st.query_map([backend], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?;
    Ok(rows)
}

pub fn summary(conn: &Connection, backend: &str) -> Result<BackendSummary> {
    let n_qubits: i64 = conn.query_row("SELECT COUNT(DISTINCT qubit) FROM series WHERE backend = ?1", [backend], |r| r.get(0))?;
    let (first_day, last_day): (String, String) = conn.query_row(
        "SELECT MIN(start), MAX(date(start, '+' || (n - 1) || ' days')) FROM series WHERE backend = ?1",
        [backend],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut st = conn.prepare(
        "SELECT status, COUNT(*) FROM series WHERE backend = ?1 GROUP BY status ORDER BY COUNT(*) DESC",
    )?;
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
    Ok(BackendSummary {
        backend: backend.to_string(),
        n_qubits,
        params: params_of(conn, backend)?,
        first_day,
        last_day,
        status_counts,
        n_sync_events: n_sync,
        n_local_events: n_local,
        median_alpha,
    })
}

/// Heatmap of deviations: one row per qubit, one column per day.
#[derive(Debug, Serialize)]
pub struct Heatmap {
    pub dates: Vec<String>,
    pub qubits: Vec<i64>,
    /// [day index, qubit index, deviation in robust sd; positive = worse]
    pub cells: Vec<(usize, usize, f64)>,
}

pub fn heatmap(conn: &Connection, backend: &str, param: &str) -> Result<Heatmap> {
    let mut st = conn.prepare(
        "SELECT qubit, start, deviation_json FROM series WHERE backend = ?1 AND param = ?2 ORDER BY qubit",
    )?;
    let rows = st
        .query_map([backend, param], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut parsed = Vec::new();
    for (q, start, dev) in rows {
        let start: NaiveDate = start.parse()?;
        let dev: Vec<f64> = serde_json::from_str(&dev)?;
        parsed.push((q, start, dev));
    }
    let Some(first) = parsed.iter().map(|p| p.1).min() else {
        return Ok(Heatmap { dates: vec![], qubits: vec![], cells: vec![] });
    };
    let last = parsed.iter().map(|p| p.1 + Duration::days(p.2.len() as i64 - 1)).max().unwrap();
    let n_days = (last - first).num_days() as usize + 1;
    let dates = (0..n_days).map(|d| (first + Duration::days(d as i64)).to_string()).collect();
    let mut cells = Vec::new();
    let mut qubits = Vec::new();
    for (qi, (q, start, dev)) in parsed.iter().enumerate() {
        qubits.push(*q);
        let off = (*start - first).num_days() as usize;
        for (i, v) in dev.iter().enumerate() {
            cells.push((off + i, qi, (v * 100.0).round() / 100.0));
        }
    }
    Ok(Heatmap { dates, qubits, cells })
}

#[derive(Debug, Serialize)]
pub struct EventRow {
    pub backend: String,
    pub qubit: i64,
    pub param: String,
    pub date: String,
    pub size_sd: f64,
    pub n_sync: i64,
    pub synchronous: bool,
}

pub fn events(conn: &Connection, backend: &str) -> Result<Vec<EventRow>> {
    let mut st = conn.prepare(
        "SELECT backend, qubit, param, date, size_sd, n_sync, synchronous FROM events
         WHERE backend = ?1 ORDER BY date DESC, qubit",
    )?;
    let rows = st
        .query_map([backend], |r| {
            Ok(EventRow {
                backend: r.get(0)?,
                qubit: r.get(1)?,
                param: r.get(2)?,
                date: r.get(3)?,
                size_sd: r.get(4)?,
                n_sync: r.get(5)?,
                synchronous: r.get::<_, i64>(6)? != 0,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[derive(Debug, Serialize)]
pub struct SeriesRow {
    pub param: String,
    pub start: String,
    pub n: i64,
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
    let mut st = conn.prepare(
        "SELECT param, start, n, alpha_raw, alpha_corr, n_shifts, status, last_value,
                values_json, seg_means_json, breaks_json
         FROM series WHERE backend = ?1 AND qubit = ?2 ORDER BY param",
    )?;
    let rows = st
        .query_map(params![backend, qubit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Option<f64>>(3)?,
                r.get::<_, Option<f64>>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, f64>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, String>(10)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for (param, start, n, alpha_raw, alpha_corr, n_shifts, status, last_value, vj, sj, bj) in rows {
        let d0: NaiveDate = start.parse()?;
        let breaks: Vec<usize> = serde_json::from_str(&bj)?;
        out.push(SeriesRow {
            dates: (0..n).map(|i| (d0 + Duration::days(i)).to_string()).collect(),
            values: serde_json::from_str(&vj)?,
            seg_means: serde_json::from_str(&sj)?,
            break_dates: breaks.iter().map(|b| (d0 + Duration::days(*b as i64)).to_string()).collect(),
            param,
            start,
            n,
            alpha_raw,
            alpha_corr,
            n_shifts,
            status,
            last_value,
        });
    }
    Ok(out)
}

/// Qubits of a backend with their status per quantity, worst first.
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
        "SELECT qubit, param, status, last_deviation, n_shifts FROM series WHERE backend = ?1
         ORDER BY (status = 'recent_shift') DESC, last_deviation DESC LIMIT ?2",
    )?;
    let rows = st
        .query_map(params![backend, limit], |r| {
            Ok(QubitStatus { qubit: r.get(0)?, param: r.get(1)?, status: r.get(2)?, last_deviation: r.get(3)?, n_shifts: r.get(4)? })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn last_import(conn: &Connection) -> Result<Option<(String, String)>> {
    Ok(conn
        .query_row("SELECT file, imported_at FROM imports ORDER BY id DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?)
}
