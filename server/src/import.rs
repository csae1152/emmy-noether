//! Import of a calibration CSV, shared by the command line and the upload page.

use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use rusqlite::Connection;

use crate::analysis::{self, Record, Settings};
use crate::db;
use crate::profiles::Profile;

const COLUMNS: [&str; 5] = ["backend", "calibrated_at", "qubit", "param", "value"];

/// What an import did, for the user.
#[derive(Debug, Clone)]
pub struct Summary {
    pub rows: usize,
    pub series: usize,
    pub sync: usize,
    pub local: usize,
    pub profile: String,
    pub backends: Vec<String>,
    /// Devices that were in the database before and have been replaced.
    pub replaced: Vec<String>,
    /// Quantities the profile does not know (analysed without direction).
    pub unknown: Vec<String>,
    /// Quantities in the file without a single usable series.
    pub skipped: Vec<String>,
}

/// Reads the CSV. Accepts comma, semicolon or tab as delimiter, any column
/// order and additional columns, a byte-order mark, and decimal commas if the
/// comma is not the delimiter (what Excel writes on a German system).
/// Rows with an empty or non-finite value are left out.
pub fn parse_csv(data: &[u8]) -> Result<Vec<Record>> {
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let header = data.split(|b| *b == b'\n').next().unwrap_or(&[]);
    let count = |d: u8| header.iter().filter(|b| **b == d).count();
    let delim = [b',', b';', b'\t'].into_iter().rev().max_by_key(|d| count(*d)).unwrap();
    let mut rdr = csv::ReaderBuilder::new().delimiter(delim).trim(csv::Trim::All).from_reader(data);

    let names: Vec<String> =
        rdr.byte_headers()?.iter().map(|h| String::from_utf8_lossy(h).trim().to_lowercase()).collect();
    let missing: Vec<&str> = COLUMNS.into_iter().filter(|c| !names.iter().any(|n| n == c)).collect();
    if !missing.is_empty() {
        bail!("missing column(s): {}. The first line must name the columns {}.", missing.join(", "), COLUMNS.join(", "));
    }
    let idx = COLUMNS.map(|c| names.iter().position(|n| n == c).unwrap());

    let mut out = Vec::new();
    for rec in rdr.records() {
        let rec = rec?;
        let line = rec.position().map_or(0, |p| p.line());
        let [backend, time, qubit, param, value] = idx.map(|i| rec.get(i).unwrap_or(""));
        if value.is_empty() {
            continue;
        }
        let number = if delim != b',' && !value.contains('.') { value.replace(',', ".") } else { value.to_string() };
        let value: f64 = number.parse().ok().with_context(|| format!("line {line}: value '{value}' is not a number"))?;
        let qubit: i64 = qubit.parse().ok().with_context(|| format!("line {line}: qubit '{qubit}' is not a whole number"))?;
        if backend.is_empty() || param.is_empty() {
            bail!("line {line}: backend and param must not be empty");
        }
        if analysis::parse_time(time).is_none() {
            bail!("line {line}: calibrated_at '{time}' is not a date like 2026-01-31 or 2026-01-31T06:00:00Z");
        }
        if value.is_finite() {
            out.push(Record { backend: backend.into(), calibrated_at: time.into(), qubit, param: param.into(), value });
        }
    }
    if out.is_empty() {
        bail!("the file contains no calibration values");
    }
    Ok(out)
}

/// Analyses the records and stores the result. The database is locked only
/// while writing, so pages stay available during the analysis.
pub fn run(db: &Mutex<Connection>, file: &str, records: &[Record], profile: &Profile, s: &Settings) -> Result<Summary> {
    let (series, specs, unknown) = analysis::analyse_all(records, profile, s);
    if series.is_empty() {
        bail!("no series could be analysed: every qubit and quantity needs values from at least two calibration times");
    }
    let events = analysis::events(&series, profile, s);
    let mut backends: Vec<String> = series.iter().map(|s| s.backend.clone()).collect();
    backends.sort_unstable();
    backends.dedup();
    let mut skipped: Vec<String> =
        records.iter().map(|r| &r.param).filter(|p| !specs.iter().any(|s| s.name == **p)).cloned().collect();
    skipped.sort_unstable();
    skipped.dedup();

    let mut conn = db.lock().unwrap();
    let before = db::backends(&conn)?;
    db::store(&mut conn, file, &profile.name, &specs, &series, &events)?;
    let sync = events.iter().filter(|e| e.synchronous).count();
    Ok(Summary {
        rows: records.len(),
        series: series.len(),
        sync,
        local: events.len() - sync,
        profile: profile.name.clone(),
        replaced: backends.iter().filter(|b| before.contains(b)).cloned().collect(),
        backends,
        unknown,
        skipped,
    })
}

/// Import from an upload form: `profile` is a built-in name or "auto".
pub fn upload(db: &Mutex<Connection>, file: &str, data: &[u8], profile: &str) -> Result<Summary> {
    let records = parse_csv(data)?;
    let profile = match profile {
        "auto" => Profile::detect(records.iter().map(|r| r.param.as_str())),
        // only built-in names: a form must not be able to read files of the server
        name => Profile::builtin(name).with_context(|| format!("unknown platform '{name}'"))?,
    };
    run(db, file, &records, &profile, &Settings::default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_common_csv_variants() {
        let plain = parse_csv(b"backend,calibrated_at,qubit,param,value\ndev,2026-01-01,3,t1,1.5e-4\n").unwrap();
        // German Excel: BOM, semicolons, decimal comma, CRLF, other column order, extra column
        let excel = parse_csv(
            "\u{feff}Qubit;Backend;Calibrated_At;Param;Value;Note\r\n3;dev;2026-01-01;t1;1,5E-4;ä\r\n3;dev;2026-01-02;t1;;\r\n"
                .as_bytes(),
        )
        .unwrap();
        let tab = parse_csv(b"backend\tcalibrated_at\tqubit\tparam\tvalue\ndev\t2026-01-01\t3\tt1\t0.00015\n").unwrap();
        for r in [&plain, &excel, &tab] {
            assert_eq!(r.len(), 1);
            assert_eq!((r[0].backend.as_str(), r[0].qubit, r[0].param.as_str(), r[0].value), ("dev", 3, "t1", 1.5e-4));
        }
    }

    #[test]
    fn errors_name_line_and_problem() {
        let err = |s: &str| parse_csv(s.as_bytes()).unwrap_err().to_string();
        let h = "backend,calibrated_at,qubit,param,value\n";
        assert!(err("backend,time,qubit,param,value\n").contains("missing column(s): calibrated_at"));
        assert!(err("").contains("missing column(s)"));
        assert!(err(h).contains("no calibration values"));
        assert!(err(&format!("{h}d,2026-01-01,0,t1,1\nd,31.01.2026,0,t1,1\n")).starts_with("line 3: calibrated_at"));
        assert!(err(&format!("{h}d,2026-01-01,q0,t1,1\n")).starts_with("line 2: qubit 'q0'"));
        assert!(err(&format!("{h}d,2026-01-01,0,t1,abc\n")).starts_with("line 2: value 'abc'"));
    }
}
