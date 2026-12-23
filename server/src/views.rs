//! Page view models, shared by the web server and the static export.
//!
//! All formatting and every URL is computed here, so the templates stay
//! simple and the same templates serve both modes. The only difference
//! between the modes is the `Links` value: absolute routes and JSON API
//! endpoints for the server, flat relative file names for the static site.

use std::collections::HashMap;

use anyhow::Result;
use askama::Template;
use rusqlite::Connection;

use crate::analysis::Status;
use crate::db;
use crate::import::{header_key, Assignment, Summary};
use crate::mapping::{self, QubitFrom, Unit};
use crate::profiles::{Profile, BUILTIN};

/// How pages link to each other and to their data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Links {
    /// Live server: routes and `/api/...` endpoints.
    Server,
    /// Static site: all pages and data files in one directory, relative links.
    Static,
}

/// File-name-safe version of a backend or quantity name.
pub fn slug(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

impl Links {
    pub fn overview(&self, backend: &str, param: Option<&str>) -> String {
        match (self, param) {
            (Links::Server, None) => format!("/?backend={backend}"),
            (Links::Server, Some(p)) => format!("/?backend={backend}&param={p}"),
            (Links::Static, None) => format!("overview-{}.html", slug(backend)),
            (Links::Static, Some(p)) => format!("overview-{}-{}.html", slug(backend), slug(p)),
        }
    }
    pub fn events(&self, backend: &str) -> String {
        match self {
            Links::Server => format!("/events?backend={backend}"),
            Links::Static => format!("events-{}.html", slug(backend)),
        }
    }
    pub fn qubit(&self, backend: &str, qubit: i64) -> String {
        match self {
            Links::Server => format!("/qubit/{backend}/{qubit}"),
            Links::Static => format!("qubit-{}-{qubit}.html", slug(backend)),
        }
    }
    /// Qubit link with `{q}` as placeholder, for clicks inside charts.
    pub fn qubit_pattern(&self, backend: &str) -> String {
        match self {
            Links::Server => format!("/qubit/{backend}/{{q}}"),
            Links::Static => format!("qubit-{}-{{q}}.html", slug(backend)),
        }
    }
    pub fn heatmap_data(&self, backend: &str, param: &str) -> String {
        match self {
            Links::Server => format!("/api/heatmap?backend={backend}&param={param}"),
            Links::Static => format!("data/heatmap-{}-{}.json", slug(backend), slug(param)),
        }
    }
    pub fn events_data(&self, backend: &str) -> String {
        match self {
            Links::Server => format!("/api/events?backend={backend}"),
            Links::Static => format!("data/events-{}.json", slug(backend)),
        }
    }
    pub fn qubit_data(&self, backend: &str, qubit: i64) -> String {
        match self {
            Links::Server => format!("/api/qubit/{backend}/{qubit}"),
            Links::Static => format!("data/qubit-{}-{qubit}.json", slug(backend)),
        }
    }
    pub fn asset(&self, file: &str) -> String {
        match self {
            Links::Server => format!("/static/{file}"),
            Links::Static => format!("static/{file}"),
        }
    }
}

// ---------------------------------------------------------------------------
// View models
// ---------------------------------------------------------------------------

pub struct Option_ {
    pub label: String,
    pub href: String,
    pub selected: bool,
}

pub struct Nav {
    pub backends: Vec<Option_>,
    pub current: String,
    pub active: &'static str,
    pub overview_href: String,
    pub events_href: String,
    /// Upload page; empty in a static export without one.
    pub import_href: String,
    pub css: String,
    pub echarts_js: String,
    pub app_js: String,
    /// Optional notice shown above the data on every page (e.g. "demo with synthetic data").
    pub banner: String,
    /// Sign-out link; empty when sign-in is off.
    pub logout_href: String,
    /// Static export with a sign-in gate: script and expected token.
    pub gate_js: String,
    pub gate_token: String,
}

impl Nav {
    pub fn new(links: Links, all: &[String], current: &str, active: &'static str, banner: &str) -> Nav {
        let home = if links == Links::Server { "/" } else { "index.html" };
        Nav {
            backends: all
                .iter()
                .map(|b| Option_ { label: b.clone(), href: links.overview(b, None), selected: b == current })
                .collect(),
            current: current.to_string(),
            active,
            overview_href: if current.is_empty() { home.into() } else { links.overview(current, None) },
            events_href: if current.is_empty() { if links == Links::Server { "/events" } else { home }.into() } else { links.events(current) },
            import_href: if links == Links::Server { "/import".into() } else { String::new() },
            css: links.asset("app.css"),
            echarts_js: links.asset("echarts.min.js"),
            app_js: links.asset("app.js"),
            banner: banner.to_string(),
            logout_href: String::new(),
            gate_js: String::new(),
            gate_token: String::new(),
        }
    }

    /// Static export with the client-side gate.
    pub fn gate(&mut self, token: &str) {
        self.gate_js = Links::Static.asset("gate.js");
        self.gate_token = token.into();
        self.logout_href = "login.html?signout".into();
    }
}

/// Pages that carry the navigation bar.
pub trait HasNav {
    fn nav_mut(&mut self) -> &mut Nav;
}

macro_rules! has_nav {
    ($($t:ty),*) => { $(impl HasNav for $t { fn nav_mut(&mut self) -> &mut Nav { &mut self.nav } })* };
}
has_nav!(OverviewPage, EventsPage, QubitPage, EmptyPage, ImportPage, AssignPage);

/// Upload form and, after an import, its result.
#[derive(Template)]
#[template(path = "import.html")]
pub struct ImportPage {
    pub nav: Nav,
    pub profiles: Vec<Profile>,
    /// Profile selected in the form.
    pub selected: String,
    pub error: String,
    pub file: String,
    pub summary: Option<Summary>,
    /// Imported devices and their pages.
    pub results: Vec<(String, String)>,
    /// Script that analyses the file in the browser; empty on the server.
    pub local_js: String,
    /// Offer a sample file (static site only).
    pub sample: bool,
    /// Key of the kept upload, to change its columns and units afterwards.
    pub upload: String,
}

pub fn import(conn: &Connection, selected: &str, error: &str, done: Option<(String, Summary)>) -> Result<ImportPage> {
    import_page(conn, Links::Server, selected, error, done)
}

/// Upload page of the static site; the file is analysed in the browser.
pub fn import_static(
    conn: &Connection,
    selected: &str,
    error: &str,
    done: Option<(String, Summary)>,
    sample: bool,
) -> Result<ImportPage> {
    let mut p = import_page(conn, Links::Static, selected, error, done)?;
    p.local_js = Links::Static.asset("local.js");
    p.sample = sample;
    Ok(p)
}

fn import_page(
    conn: &Connection,
    links: Links,
    selected: &str,
    error: &str,
    done: Option<(String, Summary)>,
) -> Result<ImportPage> {
    let all = db::backends(conn)?;
    let (file, summary) = done.map_or((String::new(), None), |(f, s)| (f, Some(s)));
    let results = summary
        .iter()
        .flat_map(|s| &s.backends)
        .map(|b| (b.clone(), links.overview(b, None)))
        .collect();
    let current = all.first().cloned().unwrap_or_default();
    Ok(ImportPage {
        nav: Nav::new(links, &all, &current, "import", ""),
        profiles: BUILTIN.iter().filter_map(|(n, _)| Profile::builtin(n)).collect(),
        selected: selected.into(),
        error: error.into(),
        file,
        summary,
        results,
        local_js: String::new(),
        sample: false,
        upload: String::new(),
    })
}

/// Drop-down of the assignment page (`href` holds the value of an option).
pub struct Field {
    pub name: &'static str,
    pub label: &'static str,
    pub options: Vec<Option_>,
}

pub struct SourceRow {
    pub key: String,
    pub typical: String,
    pub to: String,
    pub unit: String,
    pub check: bool,
    /// For one column per qubit.
    pub n_qubits: usize,
}

/// Assignment of the columns of an uploaded file.
#[derive(Template)]
#[template(path = "assign.html")]
pub struct AssignPage {
    pub nav: Nav,
    pub local_js: String,
    pub upload: String,
    pub header_key: String,
    pub file: String,
    pub standard: bool,
    pub error: String,
    pub sheets: Vec<String>,
    pub sheet: String,
    pub long: bool,
    pub fields: Vec<Field>,
    pub fixed_device: bool,
    pub device_name: String,
    pub profiles: Vec<Profile>,
    pub selected: String,
    pub params: Vec<(String, String)>,
    pub units: &'static [Unit],
    pub rows: Vec<SourceRow>,
    pub header: Vec<String>,
    pub preview: Vec<Vec<String>>,
}

pub fn assign(conn: &Connection, links: Links, file: &str, upload: &str, a: &Assignment) -> Result<AssignPage> {
    let (t, m) = (&a.table, &a.mapping);
    let all = db::backends(conn)?;
    let column = |name, label, chosen: Option<usize>, first: Vec<Option_>| {
        let columns = t.header.iter().enumerate().map(|(i, h)| Option_ {
            label: if h.is_empty() { format!("Column {}", i + 1) } else { h.clone() },
            href: i.to_string(),
            selected: chosen == Some(i),
        });
        Field { name, label, options: first.into_iter().chain(columns).collect() }
    };
    let entry = |label: &str, value: &str, selected| Option_ { label: label.into(), href: value.into(), selected };
    let choose = |chosen: Option<usize>| if chosen.is_none() { vec![entry("Please choose", "", true)] } else { vec![] };
    let qubit = match m.qubit {
        Some(QubitFrom::Column(c)) => Some(c),
        _ => None,
    };
    let mut qubit_first = if m.qubit.is_none() { choose(None) } else { vec![] };
    if !m.long {
        qubit_first.push(entry("In the column names, like “T1 Q0”", "names", m.qubit == Some(QubitFrom::Names)));
    }
    let mut fields = vec![
        column("time", "Calibration time", m.time, choose(m.time)),
        column("qubit", "Qubit", qubit, qubit_first),
    ];
    if m.long {
        fields.push(column("param", "Quantity", m.param, choose(m.param)));
        fields.push(column("value", "Value", m.value, choose(m.value)));
    }
    fields.push(column("device", "Device", m.device, vec![entry("One device in the whole file", "", m.device.is_none())]));
    let rows = m
        .sources(t)
        .into_iter()
        .take(300)
        .map(|s| {
            let c = m.choices.get(&s.key);
            SourceRow {
                typical: match s.median.filter(|_| !s.text) {
                    Some(v) if v != 0.0 && !(1e-3..1e6).contains(&v.abs()) => format!("{v:.3e}"),
                    Some(v) => format!("{}", (v * 1e6).round() / 1e6),
                    None if s.sample.is_empty() => "empty".into(),
                    None => format!("text: {}", s.sample),
                },
                to: c.map_or("", |c| c.to.as_str()).into(),
                unit: c.map_or("raw".into(), |c| c.unit.clone()),
                check: c.is_some_and(|c| c.guessed && !c.to.as_str().is_empty()),
                n_qubits: if s.cols.first().is_some_and(|c| c.0.is_some()) { s.cols.len() } else { 0 },
                key: s.key,
            }
        })
        .collect();
    let current = all.first().cloned().unwrap_or_default();
    Ok(AssignPage {
        nav: Nav::new(links, &all, &current, "import", ""),
        local_js: if links == Links::Static { links.asset("local.js") } else { String::new() },
        upload: upload.into(),
        header_key: header_key(t),
        file: file.into(),
        standard: mapping::Mapping::standard(t).is_some(),
        error: a.error.clone(),
        sheets: t.sheets.clone(),
        sheet: t.sheet.clone(),
        long: m.long,
        fields,
        fixed_device: m.device.is_none(),
        device_name: m.device_name.clone(),
        profiles: BUILTIN.iter().filter_map(|(n, _)| Profile::builtin(n)).collect(),
        selected: a.profile.clone(),
        params: mapping::known_params().into_iter().map(|p| (p.name, p.label)).collect(),
        units: &mapping::UNITS,
        rows,
        header: t.header.clone(),
        preview: (0..t.rows.len().min(5)).map(|r| (0..t.header.len()).map(|c| t.cell(r, c).to_string()).collect()).collect(),
    })
}

/// Stand-alone sign-in page. In server mode the form posts to `/login`; in
/// the static export `gate.js` checks the input in the browser.
#[derive(Template)]
#[template(path = "login.html")]
pub struct LoginPage {
    pub css: String,
    pub emblem: String,
    pub gate_js: String,
    pub next: String,
    pub error: String,
    pub username: String,
    pub is_static: bool,
    pub gate_token: String,
}

impl LoginPage {
    pub fn new(links: Links, next: &str, error: &str, username: &str, gate_token: &str) -> LoginPage {
        LoginPage {
            css: links.asset("app.css"),
            emblem: links.asset("emblem.svg"),
            gate_js: if links == Links::Static { links.asset("gate.js") } else { String::new() },
            next: next.into(),
            error: error.into(),
            username: username.into(),
            is_static: links == Links::Static,
            gate_token: gate_token.into(),
        }
    }
}

pub struct StatusChip {
    pub key: String,
    pub label: String,
    pub count: i64,
}

pub struct Tab {
    pub label: String,
    pub href: String,
    pub active: bool,
}

pub struct WatchRow {
    pub qubit: i64,
    pub href: String,
    pub param: String,
    pub status_key: String,
    pub status: String,
    pub deviation: String,
    pub n_shifts: i64,
}

#[derive(Template)]
#[template(path = "empty.html")]
pub struct EmptyPage {
    pub nav: Nav,
}

#[derive(Template)]
#[template(path = "overview.html")]
pub struct OverviewPage {
    pub nav: Nav,
    pub backend: String,
    pub n_qubits: i64,
    pub period: String,
    pub platform: String,
    pub heatmap_ends: String,
    pub median_alpha: String,
    pub n_sync: i64,
    pub n_local: i64,
    pub statuses: Vec<StatusChip>,
    pub tabs: Vec<Tab>,
    pub heatmap_src: String,
    pub qubit_pattern: String,
    pub watch: Vec<WatchRow>,
    pub last_import: String,
}

pub struct EventView {
    pub date: String,
    pub qubit: i64,
    pub href: String,
    pub param: String,
    pub kind: String,
    pub synchronous: bool,
    pub size: String,
    pub worse: bool,
    pub neutral: bool,
    pub direction: &'static str,
    pub n_sync: i64,
}

#[derive(Template)]
#[template(path = "events.html")]
pub struct EventsPage {
    pub nav: Nav,
    pub backend: String,
    pub events_src: String,
    pub qubit_pattern: String,
    pub rows: Vec<EventView>,
    pub n_sync: usize,
    pub n_local: usize,
}

pub struct SeriesCard {
    pub param: String,
    pub label: String,
    pub status_key: String,
    pub status: String,
    pub alpha: String,
    pub n_shifts: i64,
    pub last_value: String,
    pub points: String,
}

#[derive(Template)]
#[template(path = "qubit.html")]
pub struct QubitPage {
    pub nav: Nav,
    pub backend: String,
    pub backend_href: String,
    pub qubit: i64,
    pub data_src: String,
    pub cards: Vec<SeriesCard>,
}

fn label_of(info: &HashMap<String, db::ParamInfo>, p: &str) -> String {
    info.get(p).map_or(p.to_string(), |i| i.label.clone())
}

/// Value with unit, about four significant digits.
fn fmt_value(info: Option<&db::ParamInfo>, v: f64) -> String {
    let (x, unit) = info.map_or((v, ""), |i| (v * i.scale, i.unit.as_str()));
    let num = if x != 0.0 && (x.abs() < 1e-2 || x.abs() >= 1e5) {
        format!("{x:.2e}")
    } else if x.abs() >= 100.0 {
        format!("{x:.1}")
    } else {
        format!("{x:.4}")
    };
    if unit.is_empty() { num } else { format!("{num} {unit}") }
}

fn fmt_step(step_s: i64) -> String {
    match step_s {
        s if s % 86_400 == 0 => format!("{} d", s / 86_400),
        s if s % 3600 == 0 => format!("{} h", s / 3600),
        s => format!("{} min", s / 60),
    }
}

fn fmt_alpha(a: Option<f64>) -> String {
    a.map_or("–".into(), |a| format!("{a:.2}"))
}

/// Default quantity shown first: the first one of the profile.
pub fn default_param(params: &[db::ParamInfo]) -> String {
    params.first().map(|p| p.param.clone()).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Builders
// ---------------------------------------------------------------------------

pub fn overview(conn: &Connection, links: Links, banner: &str, backend: &str, param: Option<&str>) -> Result<OverviewPage> {
    let all = db::backends(conn)?;
    let s = db::summary(conn, backend)?;
    let plist = db::params(conn, backend)?;
    let info = db::param_map(conn, backend)?;
    let param = param
        .filter(|p| plist.iter().any(|x| x.param == *p))
        .map(str::to_string)
        .unwrap_or_else(|| default_param(&plist));
    let watch = db::watchlist(conn, backend, 12)?
        .into_iter()
        .map(|w| WatchRow {
            qubit: w.qubit,
            href: links.qubit(backend, w.qubit),
            deviation: if info.get(&w.param).is_some_and(|i| i.neutral()) {
                format!("{:+.1} sd (±)", w.last_deviation)
            } else {
                format!("{:+.1} sd", w.last_deviation)
            },
            param: label_of(&info, &w.param),
            status: Status::label(&w.status).into(),
            status_key: w.status,
            n_shifts: w.n_shifts,
        })
        .collect();
    let last_import = db::last_import(conn)?
        .map(|(f, t, _)| {
            let name = std::path::Path::new(&f).file_name().map_or(f.clone(), |n| n.to_string_lossy().into_owned());
            format!("Data: {} · analysed {}", name, &t[..10])
        })
        .unwrap_or_default();
    Ok(OverviewPage {
        nav: Nav::new(links, &all, backend, "overview", banner),
        n_qubits: s.n_qubits,
        period: format!("{} – {}", s.first, s.last),
        platform: if s.profile.is_empty() { fmt_step(s.step_s) } else { format!("{} · {} bins", s.profile, fmt_step(s.step_s)) },
        median_alpha: fmt_alpha(s.median_alpha),
        n_sync: s.n_sync_events,
        n_local: s.n_local_events,
        statuses: s
            .status_counts
            .iter()
            .map(|(k, c)| StatusChip { key: k.clone(), label: Status::label(k).into(), count: *c })
            .collect(),
        tabs: plist
            .iter()
            .map(|p| Tab { label: p.label.clone(), href: links.overview(backend, Some(&p.param)), active: p.param == param })
            .collect(),
        heatmap_ends: if info.get(&param).is_some_and(|i| i.neutral()) {
            "Red = higher than usual for that qubit, blue = lower".into()
        } else {
            "Red = worse than usual for that qubit, blue = better".into()
        },
        heatmap_src: links.heatmap_data(backend, &param),
        qubit_pattern: links.qubit_pattern(backend),
        watch,
        last_import,
        backend: backend.to_string(),
    })
}

pub fn events(conn: &Connection, links: Links, banner: &str, backend: &str) -> Result<EventsPage> {
    let all = db::backends(conn)?;
    let info = db::param_map(conn, backend)?;
    let ev = db::events(conn, backend)?;
    let n_sync = ev.iter().filter(|e| e.synchronous).count();
    let rows = ev
        .into_iter()
        .map(|e| EventView {
            kind: if e.synchronous { "Device-wide".into() } else { "Local".into() },
            synchronous: e.synchronous,
            size: format!("{:.1} sd", e.size_sd.abs()),
            worse: e.size_sd > 0.0,
            direction: match (e.neutral, e.size_sd > 0.0) {
                (true, true) => "▲ higher",
                (true, false) => "▼ lower",
                (false, true) => "▲ worse",
                (false, false) => "▼ better",
            },
            neutral: e.neutral,
            param: label_of(&info, &e.param),
            href: links.qubit(backend, e.qubit),
            date: e.date,
            qubit: e.qubit,
            n_sync: e.n_sync,
        })
        .collect::<Vec<_>>();
    Ok(EventsPage {
        nav: Nav::new(links, &all, backend, "events", banner),
        events_src: links.events_data(backend),
        qubit_pattern: links.qubit_pattern(backend),
        n_local: rows.len() - n_sync,
        n_sync,
        rows,
        backend: backend.to_string(),
    })
}

/// `None` if the qubit has no data.
pub fn qubit(conn: &Connection, links: Links, banner: &str, backend: &str, qubit: i64) -> Result<Option<QubitPage>> {
    let all = db::backends(conn)?;
    let info = db::param_map(conn, backend)?;
    let series = db::qubit_series(conn, backend, qubit)?;
    if series.is_empty() {
        return Ok(None);
    }
    let cards = series
        .iter()
        .map(|s| SeriesCard {
            label: s.label.clone(),
            status: Status::label(&s.status).into(),
            status_key: s.status.clone(),
            alpha: fmt_alpha(s.alpha_corr),
            n_shifts: s.n_shifts,
            last_value: fmt_value(info.get(&s.param), s.last_value),
            points: format!("{} points at {} resolution", s.n, fmt_step(s.step_s)),
            param: s.param.clone(),
        })
        .collect();
    Ok(Some(QubitPage {
        nav: Nav::new(links, &all, backend, "", banner),
        backend_href: links.overview(backend, None),
        data_src: links.qubit_data(backend, qubit),
        backend: backend.to_string(),
        qubit,
        cards,
    }))
}

pub fn empty(links: Links, banner: &str) -> EmptyPage {
    EmptyPage { nav: Nav::new(links, &[], "", "overview", banner) }
}
