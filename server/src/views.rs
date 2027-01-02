//! Page view models, shared by the web server and the static export.
//!
//! All formatting and every URL is computed here, so the templates stay
//! simple and the same templates serve both modes. The only difference
//! between the modes is the `Links` value: absolute routes and JSON API
//! endpoints for the server, flat relative file names for the static site.

use std::collections::HashMap;

use anyhow::Result;
use askama::Template;
use chrono::{DateTime, Utc};
use emmy_noether_signal::{decide, ChangeUnit, Decision, FindingKind, Gap, Policy, Receipt, RunVerdict, ShiftState};
use rusqlite::Connection;

use crate::analysis::Status;
use crate::audit::{self, Audit, Finding, Verdict};
use crate::profiles::Transform;
use crate::db;
use crate::history::{self, Ask};
use crate::import::{header_key, Assignment, ContextSummary, Summary};
use crate::context::{self, Change, Incident, Match};
use crate::mapping::{self, Layout, QubitFrom, Unit};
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
    pub fn audit(&self, backend: &str) -> String {
        match self {
            Links::Server => format!("/audit?backend={backend}"),
            Links::Static => format!("audit-{}.html", slug(backend)),
        }
    }
    pub fn audit_data(&self, backend: &str) -> String {
        match self {
            Links::Server => format!("/api/audit?backend={backend}"),
            Links::Static => format!("data/audit-{}.json", slug(backend)),
        }
    }
    pub fn signals(&self, backend: &str) -> String {
        match self {
            Links::Server => format!("/signals?backend={backend}"),
            Links::Static => format!("signals-{}.html", slug(backend)),
        }
    }
    pub fn overlay_data(&self, backend: &str) -> String {
        match self {
            Links::Server => format!("/api/overlay?backend={backend}"),
            Links::Static => format!("data/overlay-{}.json", slug(backend)),
        }
    }
    pub fn receipt(&self, backend: &str) -> String {
        match self {
            Links::Server => format!("/receipt?backend={backend}"),
            Links::Static => format!("receipt-{}.html", slug(backend)),
        }
    }
    pub fn receipt_data(&self, backend: &str, ask: &Ask) -> String {
        let text = |s: &str| s.trim().replace('+', "%2B").replace(' ', ",");
        match self {
            Links::Server => format!("/api/receipt?backend={backend}&run={}&baseline={}&qubits={}", text(&ask.run), text(&ask.baseline), text(&ask.qubits)),
            Links::Static => format!("data/receipt-{}.json", slug(backend)),
        }
    }
    pub fn history(&self, backend: &str) -> String {
        match self {
            Links::Server => format!("/api/history?backend={backend}"),
            Links::Static => format!("data/{}", history::file_name(backend)),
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
    /// Empty without data.
    pub audit_href: String,
    pub signals_href: String,
    pub receipt_href: String,
    /// Style sheet to put into the page itself: a single file without
    /// navigation and scripts. Empty for normal pages.
    pub inline_css: String,
    /// Upload page; empty in a static export without one.
    pub import_href: String,
    pub css: String,
    pub echarts_js: String,
    pub app_js: String,
    /// Optional notice shown above the data on every page (e.g. "demo with synthetic data").
    pub banner: String,
    /// Sign-out link; empty when sign-in is off.
    pub logout_href: String,
    /// Start page of an open demo; empty elsewhere.
    pub start_href: String,
    /// Who is signed in; empty when sign-in is off.
    pub user: String,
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
            audit_href: if current.is_empty() { String::new() } else { links.audit(current) },
            signals_href: if current.is_empty() { String::new() } else { links.signals(current) },
            receipt_href: if current.is_empty() { String::new() } else { links.receipt(current) },
            inline_css: String::new(),
            import_href: if links == Links::Server { "/import".into() } else { String::new() },
            css: links.asset("app.css"),
            echarts_js: links.asset("echarts.min.js"),
            app_js: links.asset("app.js"),
            banner: banner.to_string(),
            logout_href: String::new(),
            start_href: String::new(),
            user: String::new(),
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
has_nav!(OverviewPage, EventsPage, QubitPage, EmptyPage, ImportPage, AssignPage, AuditPage, SignalsPage, ReceiptPage);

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
    /// Result of an import of readings or log entries, with the page showing them.
    pub context: Option<ContextSummary>,
    /// Verdict of the data audit per imported device: (key, sentence, page).
    pub audits: Vec<(&'static str, String, String)>,
    pub context_links: Vec<(String, String)>,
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
    let mut audits = Vec::new();
    for b in summary.iter().flat_map(|s| &s.backends) {
        if let Some(a) = db::audit(conn, b)? {
            let good = a.series.iter().filter(|s| s.verdict == Verdict::Pass).count();
            audits.push((verdict_key(a.verdict), format!("{b}: {good} of {} series without findings.", a.series.len()), links.audit(b)));
        }
    }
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
        context: None,
        audits,
        context_links: Vec::new(),
        upload: String::new(),
    })
}

impl ImportPage {
    /// Shows the result of an import of readings or log entries.
    pub fn with_context(mut self, links: Links, file: &str, c: ContextSummary) -> ImportPage {
        self.file = file.into();
        self.context_links = c.backends.iter().map(|b| (b.clone(), links.events(b))).collect();
        if let Some(b) = c.backends.first() {
            // the menu leads to the device just imported
            self.nav.overview_href = links.overview(b, None);
            self.nav.events_href = links.events(b);
            self.nav.audit_href = links.audit(b);
            self.nav.signals_href = links.signals(b);
            self.nav.receipt_href = links.receipt(b);
            for o in &mut self.nav.backends {
                o.selected = o.label == *b;
            }
            self.nav.current = b.clone();
        }
        self.context = Some(c);
        self
    }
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
    /// "wide", "long" or "log"
    pub layout: &'static str,
    /// Readings of the device or a log, not calibration values.
    pub context: bool,
    pub devices: Vec<String>,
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
    if m.layout == Layout::Wide {
        qubit_first.push(entry("In the column names, like “T1 Q0”", "names", m.qubit == Some(QubitFrom::Names)));
    }
    qubit_first.push(entry("None: readings of the whole device", "device", m.qubit == Some(QubitFrom::Device)));
    let time_label = if m.is_context() { "Time" } else { "Calibration time" };
    let mut fields = vec![column("time", time_label, m.time, choose(m.time))];
    if m.is_context() {
        fields.push(column("clock", "Time of day", m.clock, vec![entry("Not in a separate column", "", m.clock.is_none())]));
    }
    match m.layout {
        Layout::Log => fields.push(column("text", "Text", m.text, choose(m.text))),
        _ => fields.push(column("qubit", "Qubit", qubit, qubit_first)),
    }
    if m.layout == Layout::Long {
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
        layout: match m.layout {
            Layout::Wide => "wide",
            Layout::Long => "long",
            Layout::Log => "log",
        },
        context: m.is_context(),
        devices: all.clone(),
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
    /// Token of the link in the registration mail.
    pub confirm: String,
    /// Visitors can create an account, and have a new password sent.
    pub sign_up: bool,
    pub forgot: bool,
    pub info: String,
}

/// Steps to a new password: "forgot" (asks for the address), "sent", "reset"
/// (asks for the password) and "expired".
#[cfg(feature = "server")]
#[derive(Template)]
#[template(path = "password.html")]
pub struct PasswordPage {
    pub css: String,
    pub emblem: String,
    pub step: &'static str,
    pub email: String,
    pub token: String,
    pub error: String,
    pub saved_to: String,
}

#[cfg(feature = "server")]
impl PasswordPage {
    pub fn new(step: &'static str) -> PasswordPage {
        let l = Links::Server;
        PasswordPage { css: l.asset("app.css"), emblem: l.asset("emblem.svg"), step, email: String::new(), token: String::new(), error: String::new(), saved_to: String::new() }
    }
}

#[cfg(feature = "server")]
#[derive(Template)]
#[template(path = "register.html")]
pub struct RegisterPage {
    pub css: String,
    pub emblem: String,
    pub email: String,
    pub error: String,
    pub sent: bool,
    /// Folder of the mails if no mail server is set up.
    pub saved_to: String,
}

#[cfg(feature = "server")]
impl RegisterPage {
    pub fn new(email: &str, error: &str) -> RegisterPage {
        let l = Links::Server;
        RegisterPage { css: l.asset("app.css"), emblem: l.asset("emblem.svg"), email: email.into(), error: error.into(), sent: false, saved_to: String::new() }
    }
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
            confirm: String::new(),
            sign_up: false,
            forgot: false,
            info: String::new(),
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
    pub incidents: Vec<IncidentView>,
    pub sources: Vec<SourceView>,
    /// Match window, e.g. "3 d".
    pub window: String,
    pub threshold: String,
}

/// Device-wide event with the changes found at about the same time.
pub struct IncidentView {
    pub date: String,
    pub qubits: usize,
    pub params: String,
    /// (source, what changed, when relative to the event)
    pub near: Vec<(String, String, String)>,
}

/// How often a source changed together with the qubits.
pub struct SourceView {
    pub name: String,
    pub changes: usize,
    pub matched: String,
    pub chance: String,
    pub related: bool,
    pub none: bool,
    /// No event during the time covered by the source.
    pub no_overlap: bool,
}

/// Data of the chart on the page of level shifts.
#[derive(serde::Serialize)]
pub struct EventsData {
    pub shifts: Vec<db::EventRow>,
    /// Observed period of the device.
    pub period: [String; 2],
    pub channels: Vec<ChannelData>,
    pub notes: Vec<(String, String)>,
    pub incidents: Vec<String>,
}

#[derive(serde::Serialize)]
pub struct ChannelData {
    pub name: String,
    pub unit: String,
    /// Milliseconds since 1970.
    pub start: i64,
    pub step: i64,
    pub values: Vec<Option<f64>>,
    pub changes: Vec<String>,
}

fn sync_window(conn: &Connection, backend: &str, step_s: i64) -> Result<i64> {
    let profile = Profile::builtin(&db::summary(conn, backend)?.profile);
    Ok(profile.map_or(if step_s >= 86_400 { 3 * step_s } else { 4 * step_s }, |p| p.sync_window_s))
}

fn incidents_of(ev: &[db::EventRow], window_s: i64) -> Vec<Incident> {
    let shifts: Vec<_> = ev
        .iter()
        .filter(|e| e.synchronous)
        .filter_map(|e| Some((crate::analysis::parse_time(&e.time)?, e.qubit, e.param.clone())))
        .collect();
    context::incidents(&shifts, window_s)
}

pub fn events_data(conn: &Connection, backend: &str) -> Result<EventsData> {
    let shifts = db::events(conn, backend)?;
    let (first, last, step) = db::period(conn, backend)?;
    let iso = |t: chrono::DateTime<chrono::Utc>| t.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    // five digits are enough for a chart and keep the file small
    let round = |v: f64| format!("{v:.4e}").parse().unwrap_or(v);
    let channels = db::channels(conn, backend)?
        .into_iter()
        .map(|c| ChannelData {
            start: c.start.timestamp_millis(),
            step: c.step_s * 1000,
            values: c.values.iter().map(|v| v.map(round)).collect(),
            changes: c.changes.iter().map(|c| iso(c.time)).collect(),
            name: c.name,
            unit: c.unit,
        })
        .collect();
    Ok(EventsData {
        incidents: incidents_of(&shifts, sync_window(conn, backend, step)?).iter().map(|i| iso(i.time)).collect(),
        shifts,
        period: [iso(first), iso(last)],
        channels,
        notes: db::notes(conn, backend)?.into_iter().map(|n| (iso(n.time), n.text)).collect(),
    })
}

/// About three significant digits.
fn short(v: f64) -> String {
    let a = v.abs();
    if a != 0.0 && !(1e-2..1e5).contains(&a) {
        format!("{v:.1e}")
    } else if a >= 100.0 {
        format!("{v:.0}")
    } else if a >= 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
    }
}

fn describe_change(c: &Change, unit: &str) -> String {
    let unit = if unit.is_empty() { String::new() } else { format!(" {unit}") };
    if c.excursion {
        format!("briefly {}{unit}, usually {}", short(c.after), short(c.before))
    } else {
        format!("{} → {}{unit}", short(c.before), short(c.after))
    }
}

/// "same day", "2 d before", "6 h after": time of a change relative to an event.
fn relative(change: chrono::DateTime<chrono::Utc>, event: chrono::DateTime<chrono::Utc>, step_s: i64) -> String {
    let d = (change - event).num_seconds();
    // the event lies anywhere within its bin
    if (0..step_s).contains(&d) {
        return if step_s == 86_400 { "same day".into() } else { format!("within the same {}", fmt_step(step_s)) };
    }
    let (n, side) = if d < 0 { (-d, "before") } else { (d - step_s, "after") };
    if step_s >= 86_400 {
        // whole calendar days
        let days = if d < 0 { (n + 86_399) / 86_400 } else { d / 86_400 };
        return format!("{days} d {side}");
    }
    let h = (n as f64 / 3600.0).ceil().max(1.0) as i64;
    if h >= 48 { format!("{} d {side}", h / 24) } else { format!("{h} h {side}") }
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

    let (first, last, step) = db::period(conn, backend)?;
    let window_s = sync_window(conn, backend, step)?;
    let inc = incidents_of(&ev, window_s);
    let end = last + chrono::Duration::seconds(step);
    let channels = db::channels(conn, backend)?;
    let notes = db::notes(conn, backend)?;
    // (name, match, description of every change with its time)
    let mut found: Vec<(String, Match, Vec<(chrono::DateTime<chrono::Utc>, String)>)> = Vec::new();
    for c in &channels {
        let times: Vec<_> = c.changes.iter().map(|x| x.time).collect();
        let m = context::compare(&inc, &times, (first.max(c.start), end.min(c.end())), window_s);
        found.push((c.name.clone(), m, c.changes.iter().map(|x| (x.time, describe_change(x, &c.unit))).collect()));
    }
    if !notes.is_empty() {
        let times: Vec<_> = notes.iter().map(|n| n.time).collect();
        let m = context::compare(&inc, &times, (first, end), window_s);
        found.push(("Log".into(), m, notes.iter().map(|n| (n.time, n.text.clone())).collect()));
    }
    let n_sources = found.iter().filter(|(_, m, _)| m.of > 0).count();
    let incidents = inc
        .iter()
        .enumerate()
        .rev() // latest first, like the table of shifts
        .map(|(k, i)| IncidentView {
            date: crate::analysis::fmt_time(i.time, step).replace('T', " "),
            qubits: i.n_qubits,
            params: i.params.iter().map(|p| label_of(&info, p)).collect::<Vec<_>>().join(", "),
            near: found
                .iter()
                .filter_map(|(name, m, what)| {
                    let (t, text) = &what[m.hits[k]?];
                    Some((name.clone(), text.clone(), relative(*t, i.time, step)))
                })
                .collect(),
        })
        .collect();
    let mut sources: Vec<(f64, SourceView)> = found
        .iter()
        .map(|(name, m, _)| {
            let p = context::corrected(m.p, n_sources);
            let v = SourceView {
                name: name.clone(),
                changes: m.n_changes,
                matched: format!("{} of {}", m.matched, m.of),
                chance: if p < 0.001 { "< 0.1 %".into() } else if p < 0.1 { format!("{:.1} %", 100.0 * p) } else { format!("{:.0} %", 100.0 * p) },
                related: m.matched > 0 && p < context::SIGNIFICANT,
                none: m.matched == 0,
                no_overlap: m.of == 0,
            };
            (if m.of == 0 { 2.0 } else { p }, v)
        })
        .collect();
    sources.sort_by(|a, b| a.0.total_cmp(&b.0));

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
        incidents,
        sources: sources.into_iter().map(|(_, v)| v).collect(),
        window: fmt_step(window_s),
        threshold: format!("{:.0} %", 100.0 * context::SIGNIFICANT),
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

// ---------------------------------------------------------------------------
// Data audit
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "audit.html")]
pub struct AuditPage {
    pub nav: Nav,
    pub device: String,
    /// `None` if the device was imported before audits existed.
    pub report: Option<AuditView>,
    /// JSON version; empty in the stand-alone file.
    pub data_href: String,
    pub file_name: String,
}

pub struct FindingView {
    pub verdict: &'static str,
    pub title: &'static str,
    pub text: String,
    pub count: usize,
    pub affected: String,
}

pub struct MatrixCell {
    /// "pass", "warn", "fail", or empty without data
    pub verdict: &'static str,
    pub mark: &'static str,
    pub used: usize,
    pub title: String,
}

pub struct MatrixRow {
    pub qubit: i64,
    pub href: String,
    pub cells: Vec<MatrixCell>,
}

pub struct PowerRow {
    pub label: String,
    pub series: usize,
    pub length: String,
    pub hurst: String,
    pub false_rate: String,
    pub change: String,
    pub needed: String,
}

pub struct AuditView {
    pub verdict: &'static str,
    pub verdict_label: &'static str,
    pub verdict_text: &'static str,
    pub n_series: usize,
    pub pass: usize,
    pub warn: usize,
    pub fail: usize,
    pub period: String,
    pub step: String,
    pub interpolated: String,
    /// (verdict, sentence)
    pub support: Vec<(&'static str, String)>,
    pub findings: Vec<FindingView>,
    pub params: Vec<String>,
    pub qubits: Vec<MatrixRow>,
    pub shifts: audit::Shifts,
    pub expected_false: String,
    /// Drifting quantities with the number of their shifts.
    pub drifting: Vec<(String, usize)>,
    pub simulations: String,
    pub power: Vec<PowerRow>,
    pub trail: Vec<(&'static str, String)>,
    pub rules: Vec<String>,
}

fn verdict_key(v: Verdict) -> &'static str {
    match v {
        Verdict::Pass => "pass",
        Verdict::Warn => "warn",
        Verdict::Fail => "fail",
    }
}

fn finding_text(f: Finding, r: &audit::Rules) -> (&'static str, String) {
    let pc = |v: f64| format!("{:.0} %", 100.0 * v);
    match f {
        Finding::TooShort => ("Too short", format!("Less than {} new measurements: no shift can be detected.", r.fail_below_bins)),
        Finding::Constant => ("Constant", "The value never changes, so it is probably not measured.".into()),
        Finding::MostlyInterpolated => ("Mostly gaps", format!("More than {} of the bins are interpolated.", pc(r.fail_interpolated))),
        Finding::ShortForPersistence => {
            ("Short for persistence", format!("Shifts can be detected, but less than {} new measurements do not tell drift from noise.", r.warn_below_bins))
        }
        Finding::Interpolated => ("Many gaps", format!("More than {} of the bins are interpolated, which are left out of the statistics.", pc(r.warn_interpolated))),
        Finding::Discarded => {
            ("Interrupted", format!("Longer gaps split the series; more than {} of its values lie outside the piece used.", pc(r.warn_discarded)))
        }
        Finding::ConflictingDuplicates => ("Contradicting values", "Different values for the same time.".into()),
        Finding::InvalidValues => ("Impossible values", "E.g. zero or negative times or error rates; they were left out.".into()),
        Finding::ImplausibleUnit => ("Unusual magnitude", "The typical value is outside the usual range. Is the unit right?".into()),
        Finding::Outliers => ("Many outliers", format!("More than {} of the values were clipped at 6 robust standard deviations.", pc(r.warn_clipped))),
        Finding::Repeats => {
            ("Repeated values", format!("Exactly the same value in {} or more consecutive bins: probably copied, not measured again.", r.warn_repeats))
        }
        Finding::FutureTimes => ("Times in the future", "Is the date format right?".into()),
    }
}

/// Length of a series in days, or in hours below two days.
fn duration(bins: usize, step_s: i64) -> String {
    let h = bins as i64 * step_s / 3600;
    if h >= 48 { format!("{} days", h / 24) } else { format!("{h} h") }
}

fn percent(x: f64) -> String {
    match 100.0 * x {
        p if p == 0.0 => "0 %".into(),
        p if p < 10.0 => format!("{p:.1} %"),
        p => format!("{p:.0} %"),
    }
}

fn audit_view(a: &Audit, info: &HashMap<String, db::ParamInfo>, links: Option<Links>) -> AuditView {
    let n = a.series.len();
    let count = |v: Verdict| a.series.iter().filter(|s| s.verdict == v).count();
    let with = |f: Finding| a.series.iter().filter(|s| s.findings.contains(&f)).count();
    let (used, filled) = a.series.iter().fold((0, 0), |(u, i), s| (u + s.used, i + s.interpolated));

    let grade = |good: usize| match good {
        g if g * 10 >= n * 9 => "pass",
        0 => "fail",
        _ => "warn",
    };
    let shifts_ok = n - count(Verdict::Fail);
    let persistence_ok = a.series.iter().filter(|s| s.verdict != Verdict::Fail && s.used >= a.rules.warn_below_bins).count();
    let clean = count(Verdict::Pass);
    let support = vec![
        (grade(shifts_ok), format!("Detecting level shifts: {shifts_ok} of {n} series are long and complete enough.")),
        (grade(persistence_ok), format!("Telling drift from noise: {persistence_ok} of {n} series have at least {}.", duration(a.rules.warn_below_bins, a.step_s))),
        (grade(clean), format!("Use without a second look: {clean} of {n} series have no finding at all.")),
    ];

    let mut kinds: Vec<Finding> = a.series.iter().flat_map(|s| s.findings.iter().copied()).collect();
    kinds.sort_unstable();
    kinds.dedup();
    let findings = kinds
        .into_iter()
        .map(|f| {
            let (title, text) = finding_text(f, &a.rules);
            let hit: Vec<String> = a
                .series
                .iter()
                .filter(|s| s.findings.contains(&f))
                .map(|s| format!("Q{} {}", s.qubit, label_of(info, &s.param)))
                .collect();
            let mut affected = hit.iter().take(6).cloned().collect::<Vec<_>>().join(", ");
            if hit.len() == n && n > 1 {
                affected = "all".into();
            } else if hit.len() > 6 {
                affected += &format!(" and {} more", hit.len() - 6);
            }
            FindingView { verdict: verdict_key(f.verdict()), title, text, count: with(f), affected }
        })
        .collect();

    let mut params: Vec<&str> = Vec::new();
    let mut qubits: Vec<i64> = a.series.iter().map(|s| s.qubit).collect();
    qubits.sort_unstable();
    qubits.dedup();
    let mut cells: HashMap<(i64, &str), &audit::SeriesAudit> = HashMap::new();
    for s in &a.series {
        if !params.contains(&s.param.as_str()) {
            params.push(&s.param);
        }
        cells.insert((s.qubit, &s.param), s);
    }
    let matrix = qubits
        .iter()
        .map(|q| MatrixRow {
            qubit: *q,
            href: links.map_or(String::new(), |l| l.qubit(&a.device, *q)),
            cells: params
                .iter()
                .map(|p| match cells.get(&(*q, *p)) {
                    None => MatrixCell { verdict: "", mark: "", used: 0, title: String::new() },
                    Some(s) => MatrixCell {
                        verdict: verdict_key(s.verdict),
                        mark: match s.verdict {
                            Verdict::Pass => "✓",
                            Verdict::Warn => "!",
                            Verdict::Fail => "✕",
                        },
                        used: s.used,
                        title: s.findings.iter().map(|f| finding_text(*f, &a.rules).0).collect::<Vec<_>>().join(", "),
                    },
                })
                .collect(),
        })
        .collect();

    let power = a
        .power
        .iter()
        .map(|p| {
            let i = info.get(&p.param);
            let change = match (p.min_change, i.map(|i| Transform::parse(&i.transform))) {
                (None, _) => "none up to 5 sd".into(),
                (Some(c), Some(Transform::Log)) => percent(c),
                // odds: for fidelities close to 1 this is the change of 1 − F
                (Some(c), Some(Transform::Logit)) => format!("{} of 1 − value", percent(c)),
                (Some(c), _) => {
                    let (scale, unit) = i.map_or((1.0, ""), |i| (i.scale, i.unit.as_str()));
                    format!("{} {unit}", short(c * scale)).trim_end().to_string()
                }
            };
            PowerRow {
                label: label_of(info, &p.param),
                series: p.series,
                length: duration(p.bins, a.step_s),
                hurst: if p.drifting { "drifting".into() } else { format!("{:.2}", p.hurst) },
                false_rate: if p.bins < a.rules.fail_below_bins { "–".into() } else { percent(p.false_rate) },
                change: if p.bins < a.rules.fail_below_bins { "too short".into() } else { change },
                needed: p.bins_needed.map_or("more than analysed".into(), |b| duration(b, a.step_s)),
            }
        })
        .collect();

    let t = &a.trail;
    let trail = vec![
        ("File", format!("{} ({} bytes)", t.file, t.file_bytes)),
        ("SHA-256 of the file", t.file_sha256.clone()),
        ("Values read", a.series.iter().map(|s| s.values).sum::<usize>().to_string()),
        ("Exact duplicates", a.series.iter().map(|s| s.duplicates).sum::<usize>().to_string()),
        ("Columns", t.columns.join("; ")),
        ("Imported", t.imported_at.replace('T', " ").replace('Z', " UTC")),
        ("Program", t.program.clone()),
        ("Platform profile", t.config["profile"].as_str().unwrap_or("").to_string()),
        ("Seed of the simulations", t.config["seed"].to_string()),
        ("SHA-256 of the configuration", t.config_sha256.clone()),
        ("SHA-256 of the result", a.result_sha256.clone()),
    ];
    let all = [
        Finding::TooShort, Finding::Constant, Finding::MostlyInterpolated, Finding::ShortForPersistence, Finding::Interpolated,
        Finding::Discarded, Finding::ConflictingDuplicates, Finding::InvalidValues, Finding::ImplausibleUnit, Finding::Outliers,
        Finding::Repeats, Finding::FutureTimes,
    ];
    let mut rules: Vec<String> = all
        .iter()
        .map(|f| {
            let (title, text) = finding_text(*f, &a.rules);
            format!("{} ({}): {text}", title, verdict_key(f.verdict()))
        })
        .collect();
    rules.push("Overall: pass if at least 90 % of the series pass and none fails, fail if more than half of them fail, otherwise warn.".into());

    let (label, text) = match a.verdict {
        Verdict::Pass => ("Pass", "ready for analysis"),
        Verdict::Warn => ("Warn", "usable, see the findings"),
        Verdict::Fail => ("Fail", "not enough for conclusions"),
    };
    AuditView {
        verdict: verdict_key(a.verdict),
        verdict_label: label,
        verdict_text: text,
        n_series: n,
        pass: count(Verdict::Pass),
        warn: count(Verdict::Warn),
        fail: count(Verdict::Fail),
        period: format!("{} – {}", a.first.format("%Y-%m-%d"), a.last.format("%Y-%m-%d")),
        step: fmt_step(a.step_s),
        interpolated: percent(filled as f64 / used.max(1) as f64),
        support,
        findings,
        params: params.iter().map(|p| label_of(info, p)).collect(),
        qubits: matrix,
        shifts: a.shifts.clone(),
        expected_false: if a.shifts.expected_false < 1.0 { "less than 1".into() } else { format!("about {:.0}", a.shifts.expected_false) },
        drifting: a
            .power
            .iter()
            .filter(|p| p.drifting)
            .map(|p| (label_of(info, &p.param), a.series.iter().filter(|s| s.param == p.param).map(|s| s.shifts).sum()))
            .collect(),
        simulations: t.config["simulations"].to_string(),
        power,
        trail,
        rules,
    }
}

pub fn audit(conn: &Connection, links: Links, banner: &str, backend: &str) -> Result<AuditPage> {
    let all = db::backends(conn)?;
    let info = db::param_map(conn, backend)?;
    Ok(AuditPage {
        nav: Nav::new(links, &all, backend, "audit", banner),
        device: backend.into(),
        report: db::audit(conn, backend)?.map(|a| audit_view(&a, &info, Some(links))),
        data_href: links.audit_data(backend),
        file_name: format!("audit-{}.json", slug(backend)),
    })
}

/// The report as one HTML file without links and scripts.
pub fn audit_file(conn: &Connection, backend: &str, css: &str) -> Result<AuditPage> {
    let info = db::param_map(conn, backend)?;
    let mut nav = Nav::new(Links::Static, &[], backend, "", "");
    nav.inline_css = css.into();
    Ok(AuditPage {
        nav,
        device: backend.into(),
        report: db::audit(conn, backend)?.map(|a| audit_view(&a, &info, None)),
        data_href: String::new(),
        file_name: String::new(),
    })
}

// ---------------------------------------------------------------------------
// Compiler signals and receipts
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "signals.html")]
pub struct SignalsPage {
    pub nav: Nav,
    pub device: String,
    /// `None` if the device was imported before the measurements were kept.
    pub view: Option<SignalsView>,
    pub json_href: String,
    /// Empty in a static site.
    pub parquet_href: String,
    pub file_name: String,
}

pub struct SignalsView {
    pub usable: usize,
    pub total: usize,
    pub recent: usize,
    pub until: String,
    pub margin: String,
    pub days: String,
    pub shifts: Vec<String>,
    /// What a consumer with the default limits does now: (verdict, sentence).
    pub now: Option<(&'static str, String)>,
    pub rows: Vec<SignalRow>,
}

pub struct SignalRow {
    pub qubit: u32,
    pub href: String,
    /// In percent; `None`: not rated.
    pub risk: Option<u32>,
    pub high: bool,
    pub n_effective: String,
    pub notes: Vec<String>,
}

fn risk_percent(r: f64) -> u32 {
    (100.0 * r).round() as u32
}

/// `now`: time of reading, for the verdict of the fallback contract; `None` in
/// a static page, which does not know when it is read.
pub fn signals(conn: &Connection, links: Links, banner: &str, backend: &str, now: Option<DateTime<Utc>>) -> Result<SignalsPage> {
    let all = db::backends(conn)?;
    let info = db::param_map(conn, backend)?;
    let label = |n: &str| info.get(n).map_or(n.to_string(), |p| p.label.clone());
    let overlay = history::overlay(conn, backend)?;
    let view = overlay.map(|o| -> Result<SignalsView> {
        let decision = now.map(|now| match decide(serde_json::to_string(&o), backend, &Policy::default(), now) {
            Decision::Overlay(_) => ("pass", "With the default limits, a compiler would use these signals now.".to_string()),
            Decision::Snapshot(r) => ("warn", format!("With the default limits, a compiler would use the latest snapshot now ({r}).")),
        });
        let mut rows: Vec<SignalRow> = o
            .qubits
            .iter()
            .map(|q| {
                let mut notes = Vec::new();
                for x in &q.quantities {
                    if let Some(s) = &x.recent_shift {
                        let state = if s.state == ShiftState::Confirmed { "shift" } else { "possible shift" };
                        let way = match s.worse {
                            Some(true) => " to worse",
                            Some(false) => " to better",
                            None => "",
                        };
                        let wide = if s.device_wide { ", device-wide" } else { "" };
                        notes.push(format!("{}: {state}{way} on {}{wide}", label(&x.name), s.at.format("%Y-%m-%d")));
                    }
                }
                notes.extend(q.reasons.iter().map(|g| match g {
                    Gap::MissingQuantity => "Not rated: a quantity is missing".to_string(),
                    Gap::TooFewValues => "Not rated: too few values".into(),
                    Gap::StaleValue => "Not rated: an old value is being repeated".into(),
                    Gap::NotRated => "Not rated: no quantity with a known better or worse".into(),
                    Gap::Other => "Not rated".into(),
                }));
                SignalRow {
                    qubit: q.qubit,
                    href: links.qubit(backend, q.qubit as i64),
                    risk: q.risk_score.map(risk_percent),
                    high: q.risk_score.is_some_and(|r| r >= 0.5),
                    n_effective: if q.usable { format!("{:.0}", q.n_effective) } else { "–".into() },
                    notes,
                }
            })
            .collect();
        rows.sort_by_key(|r| (std::cmp::Reverse(r.risk), r.qubit));
        Ok(SignalsView {
            usable: o.qubits.iter().filter(|q| q.usable).count(),
            total: o.qubits.len(),
            recent: o.qubits.iter().filter(|q| q.recent_shift).count(),
            until: o.data_until.format("%Y-%m-%d %H:%M UTC").to_string(),
            margin: format!("{:.0} %", 100.0 * o.risk_margin),
            days: format!("{}", o.recent_days),
            shifts: o
                .device_shifts
                .iter()
                .map(|s| format!("{}: {} on {} qubits", s.at.format("%Y-%m-%d"), if s.state == ShiftState::Confirmed { "shift" } else { "possible shift" }, s.qubits))
                .collect(),
            now: decision,
            rows,
        })
    });
    Ok(SignalsPage {
        nav: Nav::new(links, &all, backend, "signals", banner),
        device: backend.into(),
        view: view.transpose()?,
        json_href: links.overlay_data(backend),
        parquet_href: if links == Links::Server { format!("/api/overlay?backend={backend}&format=parquet") } else { String::new() },
        file_name: format!("overlay-{}", slug(backend)),
    })
}

#[derive(Template)]
#[template(path = "receipt.html")]
pub struct ReceiptPage {
    pub nav: Nav,
    pub device: String,
    /// The measurements are there.
    pub available: bool,
    /// Other runs can be entered.
    pub form: bool,
    pub ask: Ask,
    pub error: String,
    pub view: Option<ReceiptView>,
    pub json_href: String,
    pub history_href: String,
    pub file_name: String,
    pub history_name: String,
}

pub struct ReceiptView {
    pub verdict: &'static str,
    pub title: &'static str,
    pub text: &'static str,
    pub provisional: bool,
    pub note: String,
    pub findings: Vec<String>,
    pub limits: Vec<(String, String, String)>,
    pub relative: bool,
    /// Qubits in use were given.
    pub single: bool,
    pub memory: String,
    pub data: String,
    pub data_verdict: String,
    pub r: Receipt,
}

fn receipt_view(r: Receipt, info: &HashMap<String, db::ParamInfo>) -> ReceiptView {
    let label = |n: &str| info.get(n).map_or(n.to_string(), |p| p.label.clone());
    let (verdict, title, text) = match r.check.verdict {
        RunVerdict::Clean => ("pass", "No change found", "No sign that the device changed between the two runs. The table below says what could have been missed."),
        RunVerdict::Affected => ("fail", "The device changed", "The two runs should not be compared. Take a new baseline."),
        RunVerdict::Unknown => ("warn", "No answer possible", "The calibration data do not allow an answer for these times."),
    };
    let findings = r.check.findings.iter().map(|f| {
        let what = match f.kind {
            FindingKind::DeviceShift => "Level shift on many qubits",
            FindingKind::DeviceChange => "Many qubits on another level than at the baseline",
            FindingKind::QubitShift => "Level shift on a qubit in use",
            FindingKind::QubitChange => "Qubit in use on another level than at the baseline",
        };
        let at = f.at.map_or(String::new(), |t| format!(" on {}", t.format("%Y-%m-%d")));
        let q = if f.qubits.len() > 8 { format!("{} qubits", f.qubits.len()) } else { f.qubits.iter().map(|q| format!("Q{q}")).collect::<Vec<_>>().join(", ") };
        format!("{what}{at}: {q} ({})", f.quantities.iter().map(|n| label(n)).collect::<Vec<_>>().join(", "))
    });
    let show = |v: Option<f64>, u: ChangeUnit| match (v, u) {
        (None, _) => "–".to_string(),
        (Some(v), ChangeUnit::Relative) => format!("× {:.2}", 1.0 + v),
        (Some(v), ChangeUnit::Absolute) => format!("{v:.3e}"),
    };
    ReceiptView {
        verdict,
        title,
        text,
        provisional: r.check.provisional,
        note: r.check.note.clone().unwrap_or_default(),
        findings: findings.collect(),
        limits: r.limits.iter().map(|l| (label(&l.quantity), show(l.all_qubits, l.unit), show(l.single_qubit, l.unit))).collect(),
        single: !r.used_qubits.is_empty(),
        relative: r.limits.iter().any(|l| l.unit == ChangeUnit::Relative),
        memory: match r.memory.min_hurst {
            Some(h) => format!("With {} values per series, a Hurst exponent of {h:.2} or more is told from independent noise with 80 % probability.", r.memory.values),
            None => format!("{} values per series are too few to tell long memory from independent noise.", r.memory.values),
        },
        data: format!("{} series without findings, {} with warnings, {} not usable", r.data.pass, r.data.warn, r.data.fail),
        data_verdict: r.data.verdict.clone(),
        r,
    }
}

/// `result`: the receipt or why there is none; `None`: no measurements stored.
/// `form`: other runs can be entered (not in a static site).
pub fn receipt(conn: &Connection, links: Links, banner: &str, backend: &str, ask: &Ask, result: Option<Result<Receipt>>, form: bool) -> Result<ReceiptPage> {
    let all = db::backends(conn)?;
    let info = db::param_map(conn, backend)?;
    let available = result.is_some();
    let (view, error) = match result {
        None => (None, String::new()),
        Some(Ok(r)) => (Some(receipt_view(r, &info)), String::new()),
        Some(Err(e)) => (None, format!("{e:#}")),
    };
    // the times used, so that the form shows what the result is about
    let mut ask = ask.clone();
    if let Some(v) = &view {
        let t = |t: DateTime<Utc>| t.format("%Y-%m-%dT%H:%M:%S").to_string();
        (ask.run, ask.baseline) = (t(v.r.check.run), t(v.r.check.baseline));
    }
    Ok(ReceiptPage {
        nav: Nav::new(links, &all, backend, "receipt", banner),
        device: backend.into(),
        available,
        form,
        json_href: links.receipt_data(backend, &ask),
        history_href: links.history(backend),
        file_name: format!("receipt-{}.json", slug(backend)),
        history_name: history::file_name(backend),
        ask,
        error,
        view,
    })
}

/// Start page of an open demo.
#[derive(Template)]
#[template(path = "start.html")]
pub struct StartPage {
    pub css: String,
    pub emblem: String,
    pub demo_href: String,
    pub import: bool,
}

impl StartPage {
    pub fn new(links: Links, demo_href: &str, import: bool) -> StartPage {
        StartPage { css: links.asset("app.css"), emblem: links.asset("emblem.svg"), demo_href: demo_href.into(), import }
    }
}
