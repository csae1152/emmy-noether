//! Page view models, shared by the web server and the static export.
//!
//! All formatting and every URL is computed here, so the templates stay
//! simple and the same templates serve both modes. The only difference
//! between the modes is the `Links` value: absolute routes and JSON API
//! endpoints for the server, flat relative file names for the static site.

use anyhow::Result;
use askama::Template;
use rusqlite::Connection;

use crate::analysis::Status;
use crate::db;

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
    pub css: String,
    pub echarts_js: String,
    pub app_js: String,
    /// Optional notice shown above every page (e.g. "demo with synthetic data").
    pub banner: String,
}

impl Nav {
    pub fn new(links: Links, all: &[String], current: &str, active: &'static str, banner: &str) -> Nav {
        Nav {
            backends: all
                .iter()
                .map(|b| Option_ { label: b.clone(), href: links.overview(b, None), selected: b == current })
                .collect(),
            current: current.to_string(),
            active,
            overview_href: if current.is_empty() { "/".into() } else { links.overview(current, None) },
            events_href: if current.is_empty() { "/events".into() } else { links.events(current) },
            css: links.asset("app.css"),
            echarts_js: links.asset("echarts.min.js"),
            app_js: links.asset("app.js"),
            banner: banner.to_string(),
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
    pub days: i64,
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

pub fn param_label(p: &str) -> String {
    match p {
        "t1" => "T1".into(),
        "t2" => "T2".into(),
        "readout_error" => "Readout error".into(),
        "sx_error" => "√X gate error".into(),
        other => other.to_string(),
    }
}

fn fmt_value(param: &str, v: f64) -> String {
    match param {
        "t1" | "t2" => format!("{:.1} µs", v * 1e6),
        _ if v.abs() < 1e-2 => format!("{:.2e}", v),
        _ => format!("{:.4}", v),
    }
}

fn fmt_alpha(a: Option<f64>) -> String {
    a.map_or("–".into(), |a| format!("{a:.2}"))
}

/// Default quantity shown first: T1 if present.
pub fn default_param(params: &[String]) -> String {
    if params.iter().any(|p| p == "t1") { "t1".into() } else { params.first().cloned().unwrap_or_default() }
}

// ---------------------------------------------------------------------------
// Builders
// ---------------------------------------------------------------------------

pub fn overview(conn: &Connection, links: Links, banner: &str, backend: &str, param: Option<&str>) -> Result<OverviewPage> {
    let all = db::backends(conn)?;
    let s = db::summary(conn, backend)?;
    let param = param
        .filter(|p| s.params.iter().any(|x| x == p))
        .map(str::to_string)
        .unwrap_or_else(|| default_param(&s.params));
    let watch = db::watchlist(conn, backend, 12)?
        .into_iter()
        .map(|w| WatchRow {
            qubit: w.qubit,
            href: links.qubit(backend, w.qubit),
            param: param_label(&w.param),
            status: Status::label(&w.status).into(),
            status_key: w.status,
            deviation: format!("{:+.1} sd", w.last_deviation),
            n_shifts: w.n_shifts,
        })
        .collect();
    let last_import = db::last_import(conn)?
        .map(|(f, t)| {
            let name = std::path::Path::new(&f).file_name().map_or(f.clone(), |n| n.to_string_lossy().into_owned());
            format!("Data: {} · analysed {}", name, &t[..10])
        })
        .unwrap_or_default();
    Ok(OverviewPage {
        nav: Nav::new(links, &all, backend, "overview", banner),
        n_qubits: s.n_qubits,
        period: format!("{} – {}", s.first_day, s.last_day),
        median_alpha: fmt_alpha(s.median_alpha),
        n_sync: s.n_sync_events,
        n_local: s.n_local_events,
        statuses: s
            .status_counts
            .iter()
            .map(|(k, c)| StatusChip { key: k.clone(), label: Status::label(k).into(), count: *c })
            .collect(),
        tabs: s
            .params
            .iter()
            .map(|p| Tab { label: param_label(p), href: links.overview(backend, Some(p)), active: *p == param })
            .collect(),
        heatmap_src: links.heatmap_data(backend, &param),
        qubit_pattern: links.qubit_pattern(backend),
        watch,
        last_import,
        backend: backend.to_string(),
    })
}

pub fn events(conn: &Connection, links: Links, banner: &str, backend: &str) -> Result<EventsPage> {
    let all = db::backends(conn)?;
    let ev = db::events(conn, backend)?;
    let n_sync = ev.iter().filter(|e| e.synchronous).count();
    let rows = ev
        .into_iter()
        .map(|e| EventView {
            kind: if e.synchronous { "Device-wide".into() } else { "Local".into() },
            synchronous: e.synchronous,
            size: format!("{:+.1} sd", e.size_sd),
            worse: e.size_sd > 0.0,
            param: param_label(&e.param),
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
    let series = db::qubit_series(conn, backend, qubit)?;
    if series.is_empty() {
        return Ok(None);
    }
    let cards = series
        .iter()
        .map(|s| SeriesCard {
            label: param_label(&s.param),
            status: Status::label(&s.status).into(),
            status_key: s.status.clone(),
            alpha: fmt_alpha(s.alpha_corr),
            n_shifts: s.n_shifts,
            last_value: fmt_value(&s.param, s.last_value),
            days: s.n,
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
