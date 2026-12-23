//! Reads an uploaded file into a table of text cells: CSV in the variants that
//! occur in practice, and spreadsheets (.xlsx, .xls, .ods).

use std::borrow::Cow;
use std::io::Cursor;

use anyhow::{bail, Context, Result};
use calamine::{Data, Reader};
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Utc};
use csv::StringRecord;

use crate::analysis;

#[derive(Debug)]
pub struct Table {
    /// Names of the worksheets that contain data; empty for CSV.
    pub sheets: Vec<String>,
    /// The worksheet this table was read from.
    pub sheet: String,
    pub header: Vec<String>,
    pub rows: Vec<StringRecord>,
    /// Line (or spreadsheet row) of each entry of `rows`, for messages.
    pub lines: Vec<u64>,
    /// Numbers may use a decimal comma (the comma is not the delimiter).
    decimal_comma: bool,
}

fn is_spreadsheet(data: &[u8]) -> bool {
    data.starts_with(b"PK\x03\x04") || data.starts_with(b"\xd0\xcf\x11\xe0")
}

/// Text of a CSV file: UTF-8, UTF-16 with byte-order mark ("Unicode text" of
/// Excel), otherwise Latin-1 (Excel on Windows; matters for "µs" in headers).
fn decode(data: &[u8]) -> Cow<'_, str> {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        String::from_utf16_lossy(&rest.chunks_exact(2).map(|c| unit([c[0], c[1]])).collect::<Vec<_>>())
    };
    if let Some(rest) = data.strip_prefix(b"\xff\xfe") {
        return utf16(rest, u16::from_le_bytes).into();
    }
    if let Some(rest) = data.strip_prefix(b"\xfe\xff") {
        return utf16(rest, u16::from_be_bytes).into();
    }
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    match std::str::from_utf8(data) {
        Ok(s) => s.into(),
        Err(_) => data.iter().map(|b| *b as char).collect::<String>().into(),
    }
}

impl Table {
    /// `sheet`: worksheet to read; the first one with data if empty or unknown.
    pub fn read(data: &[u8], sheet: &str) -> Result<Table> {
        let t = if is_spreadsheet(data) { Table::read_spreadsheet(data, sheet)? } else { Table::read_csv(data)? };
        if t.header.iter().all(|h| h.is_empty()) {
            bail!("the file is empty");
        }
        Ok(t)
    }

    fn read_csv(data: &[u8]) -> Result<Table> {
        let text = decode(data);
        if text.contains('\0') {
            bail!("this is neither a CSV file nor a spreadsheet (.xlsx, .xls, .ods)");
        }
        let first = text.lines().next().unwrap_or("");
        let count = |d: u8| first.bytes().filter(|b| *b == d).count();
        let delim = [b',', b';', b'\t'].into_iter().rev().max_by_key(|d| count(*d)).unwrap();
        let mut rdr = csv::ReaderBuilder::new().delimiter(delim).trim(csv::Trim::All).from_reader(text.as_bytes());
        let header = rdr.headers()?.iter().map(str::to_string).collect();
        let (mut rows, mut lines) = (Vec::new(), Vec::new());
        for rec in rdr.records() {
            let rec = rec?;
            lines.push(rec.position().map_or(0, |p| p.line()));
            rows.push(rec);
        }
        Ok(Table { sheets: vec![], sheet: String::new(), header, rows, lines, decimal_comma: delim != b',' })
    }

    fn read_spreadsheet(data: &[u8], sheet: &str) -> Result<Table> {
        let mut book = calamine::open_workbook_auto_from_rs(Cursor::new(data))
            .map_err(|e| anyhow::anyhow!("cannot read the spreadsheet: {e}"))?;
        let mut found: Vec<(String, calamine::Range<Data>)> = Vec::new();
        for name in book.sheet_names().to_vec() {
            if let Ok(range) = book.worksheet_range(&name) {
                if range.height() > 1 && range.width() > 1 {
                    found.push((name, range));
                }
            }
        }
        let sheets: Vec<String> = found.iter().map(|(n, _)| n.clone()).collect();
        let i = sheets.iter().position(|n| n == sheet).unwrap_or(0);
        if found.is_empty() {
            bail!("the spreadsheet contains no table");
        }
        let (sheet, range) = found.swap_remove(i);
        let first_row = range.start().map_or(0, |s| s.0) as u64 + 1;
        // titles or notes above the table have fewer filled cells than its header
        let filled = |r: &[Data]| r.iter().filter(|c| !matches!(c, Data::Empty)).count();
        let widest = range.rows().take(50).map(filled).max().unwrap_or(0);
        let skip = range.rows().position(|r| filled(r) * 10 >= widest * 6).unwrap_or(0);
        let mut it = range.rows().enumerate().skip(skip);
        let header = it.next().map(|(_, r)| r.iter().map(cell_text).collect()).unwrap_or_default();
        let (mut rows, mut lines) = (Vec::new(), Vec::new());
        for (n, r) in it {
            if filled(r) > 0 {
                rows.push(r.iter().map(cell_text).collect::<StringRecord>());
                lines.push(first_row + n as u64);
            }
        }
        Ok(Table { sheets, sheet, header, rows, lines, decimal_comma: true })
    }

    pub fn cell(&self, row: usize, col: usize) -> &str {
        self.rows[row].get(col).unwrap_or("")
    }

    /// Number in a cell. `Ok(None)` for cells that mean "no value".
    pub fn number(&self, cell: &str) -> Result<Option<f64>, ()> {
        let s = cell.trim();
        let s = s.strip_suffix('%').unwrap_or(s).trim_end();
        if ["", "-", "–", "nan", "na", "n/a", "#n/a", "null", "none"].contains(&s.to_ascii_lowercase().as_str()) {
            return Ok(None);
        }
        let v: f64 = if self.decimal_comma && s.contains(',') && !s.contains('.') {
            s.replacen(',', ".", 1).parse()
        } else {
            s.parse()
        }
        .map_err(|_| ())?;
        Ok(v.is_finite().then_some(v))
    }
}

fn cell_text(c: &Data) -> String {
    match c {
        Data::Empty | Data::Error(_) => String::new(),
        // a time of day without a date is less than one day
        Data::DateTime(d) if d.as_f64() < 1.0 => {
            let s = (d.as_f64() * 86_400.0).round() as u32;
            format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
        }
        Data::DateTime(d) => d.as_datetime().map_or_else(|| d.as_f64().to_string(), |t| t.format("%Y-%m-%dT%H:%M:%S").to_string()),
        other => other.to_string().trim().to_string(),
    }
}

/// Qubit number from "3", "3.0", "Q3", "qubit 3" or "ion_3".
pub fn parse_qubit(s: &str) -> Option<i64> {
    let digits = s.trim().trim_start_matches(|c: char| c.is_alphabetic() || c == '_' || c == ' ');
    let digits = digits.split_once('.').filter(|(_, f)| !f.is_empty() && f.bytes().all(|b| b == b'0')).map_or(digits, |(d, _)| d);
    (!digits.is_empty() && digits.len() < 10 && digits.bytes().all(|b| b.is_ascii_digit())).then(|| digits.parse().ok())?
}

/// Notation of the time stamps of a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeFormat {
    /// 2026-01-31, 2026-01-31T06:00:00Z, 2026-01-31 06:00
    Iso,
    /// 31.01.2026 06:00
    DayDot,
    /// 31/01/2026 06:00
    DaySlash,
    /// 01/31/2026 06:00
    MonthSlash,
    /// Seconds or milliseconds since 1970
    Unix,
    /// Day number of a spreadsheet, 46053.25
    Serial,
}

impl TimeFormat {
    const ALL: [TimeFormat; 6] =
        [TimeFormat::Iso, TimeFormat::DayDot, TimeFormat::DaySlash, TimeFormat::MonthSlash, TimeFormat::Unix, TimeFormat::Serial];

    pub fn parse(self, s: &str) -> Option<DateTime<Utc>> {
        let s = s.trim();
        let s = s.strip_suffix(" UTC").unwrap_or(s);
        let with_time = |date: &str| {
            let n = ["%H:%M:%S%.f", "%H:%M", "%I:%M:%S %p", "%I:%M %p"]
                .iter()
                .find_map(|t| NaiveDateTime::parse_from_str(s, &format!("{date} {t}")).ok())
                .or_else(|| NaiveDate::parse_from_str(s, date).ok()?.and_hms_opt(0, 0, 0))?;
            // two-digit years
            let y = chrono::Datelike::year(&n);
            let n = if (0..100).contains(&y) { chrono::Datelike::with_year(&n, 2000 + y)? } else { n };
            Some(n.and_utc())
        };
        match self {
            TimeFormat::Iso => analysis::parse_time(s)
                .or_else(|| DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f%#z").ok().map(|d| d.with_timezone(&Utc))),
            TimeFormat::DayDot => with_time("%d.%m.%Y"),
            TimeFormat::DaySlash => with_time("%d/%m/%Y"),
            TimeFormat::MonthSlash => with_time("%m/%d/%Y"),
            TimeFormat::Unix => {
                let v: f64 = s.parse().ok()?;
                let ms = if (5e8..5e9).contains(&v) { v * 1e3 } else if (5e11..5e12).contains(&v) { v } else { return None };
                DateTime::from_timestamp_millis(ms.round() as i64)
            }
            TimeFormat::Serial => {
                let v: f64 = s.replacen(',', ".", 1).parse().ok()?;
                if !(30_000.0..80_000.0).contains(&v) {
                    return None;
                }
                let t = NaiveDate::from_ymd_opt(1899, 12, 30)?.and_hms_opt(0, 0, 0)?.and_utc();
                Some(t + Duration::seconds((v * 86_400.0).round() as i64))
            }
        }
    }

    /// Share of the non-empty cells that are time stamps in the best format.
    pub fn share<'a>(cells: impl Iterator<Item = &'a str> + Clone) -> f64 {
        let n = cells.clone().filter(|c| !c.is_empty()).count();
        let best = |f: TimeFormat| cells.clone().filter(|c| !c.is_empty() && f.parse(c).is_some()).count();
        TimeFormat::ALL.iter().map(|f| best(*f)).max().unwrap_or(0) as f64 / n.max(1) as f64
    }

    /// The format that fits the whole column (or most of it, so that the odd
    /// one out can be named). Day and month must be distinguishable.
    pub fn detect<'a>(cells: impl Iterator<Item = &'a str> + Clone) -> Result<TimeFormat> {
        if cells.clone().all(|c| c.is_empty() || TimeFormat::Iso.parse(c).is_some()) {
            return Ok(TimeFormat::Iso);
        }
        let fits = |f: TimeFormat| cells.clone().filter(|c| f.parse(c).is_some()).count();
        let (day, month) = (fits(TimeFormat::DaySlash), fits(TimeFormat::MonthSlash));
        if day > 0 && day == month {
            bail!("it is not clear whether dates like {} start with the day or the month; please use 2026-01-31",
                cells.clone().find(|c| !c.is_empty()).unwrap_or(""));
        }
        TimeFormat::ALL
            .into_iter()
            .rev() // the first one wins a tie
            .max_by_key(|f| fits(*f))
            .context("no time format")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_text_encodings() {
        let latin1 = b"Zeit;T1 (\xb5s)\n31.01.2026;1,5\n";
        assert_eq!(Table::read(latin1, "").unwrap().header, ["Zeit", "T1 (µs)"]);
        let utf16: Vec<u8> = [0xff, 0xfe].into_iter().chain("a\tT1 (µs)\n1\t2\n".encode_utf16().flat_map(|u| u.to_le_bytes())).collect();
        assert_eq!(Table::read(&utf16, "").unwrap().header, ["a", "T1 (µs)"]);
        assert!(Table::read(b"\x00\x01\x02", "").is_err());
        assert!(Table::read(b"", "").is_err());
        assert!(Table::read(b"PK\x03\x04broken", "").is_err());
    }

    #[test]
    fn qubits() {
        for (s, q) in [("3", 3), ("3.0", 3), ("Q3", 3), ("qubit 12", 12), ("ion_7", 7), ("q007", 7)] {
            assert_eq!(parse_qubit(s), Some(q), "{s}");
        }
        for s in ["", "q", "0_1", "-1", "3.5", "3a", "1e3"] {
            assert_eq!(parse_qubit(s), None, "{s}");
        }
    }

    #[test]
    fn numbers() {
        let t = |d: &[u8]| Table::read(d, "").unwrap();
        let (comma, semi) = (t(b"a,b\n1,2\n"), t(b"a;b\n1;2\n"));
        assert_eq!(semi.number("1,5E-4"), Ok(Some(1.5e-4)));
        assert_eq!(comma.number("1,5"), Err(()));
        assert_eq!(semi.number("1,234,5"), Err(()));
        assert_eq!(comma.number("1.3 %"), Ok(Some(1.3)));
        assert_eq!(comma.number("N/A"), Ok(None));
        assert_eq!(comma.number("inf"), Ok(None));
    }

    #[test]
    fn time_formats() {
        let f = |c: &[&str]| TimeFormat::detect(c.iter().copied());
        assert_eq!(f(&["2026-01-31", "2026-02-01 06:00"]).unwrap(), TimeFormat::Iso);
        assert_eq!(f(&["31.01.2026 06:00", "01.02.2026 18:00"]).unwrap(), TimeFormat::DayDot);
        assert_eq!(f(&["01/02/2026", "31/01/2026"]).unwrap(), TimeFormat::DaySlash);
        assert_eq!(f(&["1/2/2026 6:00 PM", "1/31/2026 6:00 AM"]).unwrap(), TimeFormat::MonthSlash);
        assert!(f(&["01/02/2026", "03/02/2026"]).is_err());
        let p = |f: TimeFormat, s: &str| f.parse(s).unwrap().format("%Y-%m-%dT%H:%M:%S").to_string();
        assert_eq!(p(TimeFormat::DayDot, "31.01.26 06:30"), "2026-01-31T06:30:00");
        assert_eq!(p(TimeFormat::MonthSlash, "1/2/2026 6:00 PM"), "2026-01-02T18:00:00");
        assert_eq!(p(TimeFormat::Unix, "1769839200"), "2026-01-31T06:00:00");
        assert_eq!(p(TimeFormat::Unix, "1769839200000"), "2026-01-31T06:00:00");
        assert_eq!(p(TimeFormat::Serial, "46053.25"), "2026-01-31T06:00:00");
        assert_eq!(p(TimeFormat::Iso, "2026-01-31 08:00:00+02:00"), "2026-01-31T06:00:00");
        assert_eq!(p(TimeFormat::Iso, "2026-01-31 06:00:00 UTC"), "2026-01-31T06:00:00");
    }
}
