//! Import of a calibration file, shared by the command line and the upload page.

use std::sync::Mutex;

use anyhow::{bail, Context, Result};
use rusqlite::Connection;

use crate::analysis::{self, Record, Settings};
use crate::db;
use crate::mapping::{Mapping, STANDARD};
use crate::profiles::{ParamSpec, Profile};
use crate::table::Table;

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
    /// Hints at wrong units.
    pub warnings: Vec<String>,
}

/// Reads a file in the standard format: the columns backend, calibrated_at,
/// qubit, param and value in any order, additional columns allowed.
pub fn parse_file(data: &[u8]) -> Result<Vec<Record>> {
    let t = Table::read(data, "")?;
    let m = Mapping::standard(&t).with_context(|| {
        let missing: Vec<&str> =
            STANDARD.into_iter().filter(|c| !t.header.iter().any(|h| h.eq_ignore_ascii_case(c))).collect();
        format!(
            "missing column(s): {}. Upload the file in the web interface (Import data) to assign its columns.",
            missing.join(", ")
        )
    })?;
    m.records(&t)
}

/// Quantities whose typical value does not fit their unit.
fn unit_warnings(records: &[Record], specs: &[ParamSpec]) -> Vec<String> {
    let mut out = Vec::new();
    for spec in specs {
        let Some([lo, hi]) = spec.plausible_range() else { continue };
        let v: Vec<f64> = records.iter().filter(|r| r.param == spec.name).map(|r| r.value).collect();
        if v.is_empty() {
            continue;
        }
        let m = emmy_noether_core::level_shift::median(&v);
        if !(lo..=hi).contains(&m) {
            let unit = match spec.csv_unit() {
                "seconds" => " s",
                "Hz" => " Hz",
                _ => "",
            };
            out.push(format!("{}: a typical value of {m:.3e}{unit} is unusual. Is the unit right?", spec.label));
        }
    }
    out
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

    let warnings = unit_warnings(records, &specs);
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
        warnings,
    })
}

/// An uploaded file, kept until its columns are assigned.
pub struct Upload {
    pub name: String,
    pub data: Vec<u8>,
}

/// Everything the assignment page shows.
pub struct Assignment {
    pub table: Table,
    pub mapping: Mapping,
    pub profile: String,
    pub error: String,
}

pub enum Step {
    Done(Summary),
    /// The user has to assign the columns or correct the assignment.
    Assign(Box<Assignment>),
}

fn finish(db: &Mutex<Connection>, file: &str, records: &[Record], profile: &str) -> Result<Summary> {
    let profile = match profile {
        "auto" => Profile::detect(records.iter().map(|r| r.param.as_str())),
        // only built-in names: a form must not be able to read files of the server
        name => Profile::builtin(name).with_context(|| format!("unknown platform '{name}'"))?,
    };
    run(db, file, records, &profile, &Settings::default())
}

/// First step after an upload: imports files in the standard format, proposes
/// an assignment for all others. `profile` is a built-in name or "auto".
pub fn start(db: &Mutex<Connection>, up: &Upload, profile: &str) -> Result<Step> {
    let table = Table::read(&up.data, "")?;
    if let Some(m) = Mapping::standard(&table) {
        return Ok(Step::Done(finish(db, &up.name, &m.records(&table)?, profile)?));
    }
    let mapping = Mapping::guess(&table, &up.name);
    Ok(Step::Assign(Box::new(Assignment { table, mapping, profile: profile.into(), error: String::new() })))
}

/// The assignment form. `action`: "import", "refresh" (structure changed) or
/// "show" (start over with the proposal, also for files in the standard format).
pub fn assign(db: &Mutex<Connection>, up: &Upload, form: &[(String, String)]) -> Result<Step> {
    let get = |k: &str| form.iter().find(|(n, _)| n == k).map_or("", |(_, v)| v.as_str());
    let profile = if get("profile").is_empty() { "auto" } else { get("profile") };
    let table = Table::read(&up.data, get("sheet"))?;
    // another worksheet has other columns
    let new_sheet = !table.sheets.is_empty() && !get("header").is_empty() && get("header") != header_key(&table);
    let mapping = if get("action") == "show" || new_sheet {
        Mapping::guess(&table, &up.name)
    } else {
        Mapping::from_form(&table, form)
    };
    let mut error = String::new();
    if get("action") == "import" && !new_sheet {
        match mapping.records(&table).and_then(|r| finish(db, &up.name, &r, profile)) {
            Ok(s) => return Ok(Step::Done(s)),
            Err(e) => error = format!("{e:#}"),
        }
    }
    Ok(Step::Assign(Box::new(Assignment { table, mapping, profile: profile.into(), error })))
}

/// Tells whether a form belongs to the columns of this table.
pub fn header_key(t: &Table) -> String {
    format!("{}|{}", t.sheet, t.header.join("|"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_common_csv_variants() {
        let plain = parse_file(b"backend,calibrated_at,qubit,param,value\ndev,2026-01-01,3,t1,1.5e-4\n").unwrap();
        // German Excel: BOM, semicolons, decimal comma, CRLF, other column order, extra column
        let excel = parse_file(
            "\u{feff}Qubit;Backend;Calibrated_At;Param;Value;Note\r\n3;dev;2026-01-01;t1;1,5E-4;ä\r\n3;dev;2026-01-02;t1;;\r\n"
                .as_bytes(),
        )
        .unwrap();
        let tab = parse_file(b"backend\tcalibrated_at\tqubit\tparam\tvalue\ndev\t2026-01-01\t3\tt1\t0.00015\n").unwrap();
        for r in [&plain, &excel, &tab] {
            assert_eq!(r.len(), 1);
            assert_eq!((r[0].backend.as_str(), r[0].qubit, r[0].param.as_str(), r[0].value), ("dev", 3, "t1", 1.5e-4));
        }
    }

    #[test]
    fn errors_name_line_and_problem() {
        let err = |s: &str| parse_file(s.as_bytes()).unwrap_err().to_string();
        let h = "backend,calibrated_at,qubit,param,value\n";
        assert!(err("backend,time,qubit,param,value\n").contains("missing column(s): calibrated_at"));
        assert!(err("").contains("the file is empty"));
        assert!(err(h).contains("no calibration values"));
        assert!(err(&format!("{h}d,2026-01-01,0,t1,1\nd,soon,0,t1,1\n")).starts_with("line 3: calibrated_at"));
        assert!(err(&format!("{h}d,2026-01-01,0_1,t1,1\n")).starts_with("line 2: qubit '0_1'"));
        assert!(err(&format!("{h}d,2026-01-01,0,t1,abc\n")).starts_with("line 2: value 'abc'"));
    }

    fn form(p: &[(&str, &str)]) -> Vec<(String, String)> {
        p.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn other_columns_are_assigned_then_imported() {
        let db = Mutex::new(db::open_in_memory().unwrap());
        let mut csv = "date;qubit;T1;note\n".to_string();
        for d in 1..=28 {
            csv += &format!("2026-01-{d:02};Q0;{};ok\n2026-01-{d:02};Q1;{};ok\n", 80 + d % 5, 90 + d % 3);
        }
        let up = Upload { name: "fridge.csv".into(), data: csv.into_bytes() };
        let Step::Assign(a) = start(&db, &up, "auto").unwrap() else { panic!("must ask for the columns") };
        assert!(a.error.is_empty() && a.mapping.choices["T1"].guessed);
        assert!(db::backends(&db.lock().unwrap()).unwrap().is_empty(), "nothing imported yet");

        let base = [("layout", "wide"), ("device_name", "fridge"), ("time", "0"), ("qubit", "1"), ("source", "T1"), ("to", "t1")];
        let with = |unit: &str| form(&[&base[..], &[("unit", unit), ("action", "import")]].concat());
        let Step::Assign(a) = assign(&db, &up, &with("ghz")).unwrap() else { panic!("wrong unit") };
        assert!(a.error.contains("choose the unit of T1"));
        let Step::Done(s) = assign(&db, &up, &with("us")).unwrap() else { panic!("must import") };
        assert_eq!((s.rows, s.series, s.backends[0].as_str()), (56, 2, "fridge"));
        assert!(s.warnings.is_empty());
        // seconds instead of microseconds: imported, but with a warning
        let Step::Done(s) = assign(&db, &up, &with("s")).unwrap() else { panic!("must import") };
        assert!(s.warnings[0].starts_with("T1: a typical value of 8"), "{:?}", s.warnings);
    }

    #[test]
    fn standard_file_with_wrong_unit_can_be_corrected() {
        let db = Mutex::new(db::open_in_memory().unwrap());
        let mut csv = "backend,calibrated_at,qubit,param,value\n".to_string();
        for d in 1..=28 {
            csv += &format!("dev,2026-01-{d:02},0,t1,{}\n", 80 + d % 5);
        }
        let up = Upload { name: "x.csv".into(), data: csv.into_bytes() };
        let Step::Done(s) = start(&db, &up, "auto").unwrap() else { panic!() };
        assert_eq!(s.warnings.len(), 1);
        let Step::Assign(a) = assign(&db, &up, &form(&[("action", "show")])).unwrap() else { panic!() };
        assert!(a.mapping.long && a.mapping.choices["t1"].unit == "us");
    }
}
