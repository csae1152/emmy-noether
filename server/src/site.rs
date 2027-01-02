//! The pages of a static site by file name. `export` writes all of them to
//! disk; the browser build renders single ones on demand.

use anyhow::Result;
use askama::Template;
use rusqlite::Connection;

use emmy_noether_signal::Receipt;

use crate::db;
use crate::history::{self, Ask};
use crate::views::{self, slug, HasNav, Links};

const L: Links = Links::Static;

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Notice above the data on every page.
    pub banner: String,
    /// SHA-256 token of the sign-in (see `auth::static_token`), or `None` for an open site.
    pub gate: Option<String>,
    /// The site has an upload page (`import.html`, analysis in the browser).
    pub import: bool,
    /// The upload page offers a sample file.
    pub sample: bool,
    /// Receipts for other runs can be computed (browser build).
    pub receipts: bool,
    /// `index.html` is a start page with the features, open to everybody.
    pub start: bool,
}

/// One file of the site; rendered by `render`.
#[derive(Debug, Clone)]
pub enum File {
    Overview { backend: String, param: Option<String> },
    Events { backend: String },
    Audit { backend: String },
    AuditData { backend: String },
    Signals { backend: String },
    OverlayData { backend: String },
    Receipt { backend: String, ask: Ask },
    ReceiptData { backend: String, ask: Ask },
    History { backend: String },
    Qubit { backend: String, qubit: i64 },
    HeatmapData { backend: String, param: String },
    EventsData { backend: String },
    QubitData { backend: String, qubit: i64 },
}

/// All pages and data files of the devices in the database.
pub fn files(conn: &Connection) -> Result<Vec<(String, File)>> {
    let mut out = Vec::new();
    for backend in db::backends(conn)? {
        let b = || backend.clone();
        // one page per quantity, plus the default one without suffix
        out.push((L.overview(&backend, None), File::Overview { backend: b(), param: None }));
        for p in db::params(conn, &backend)? {
            let param = p.param;
            out.push((L.overview(&backend, Some(&param)), File::Overview { backend: b(), param: Some(param.clone()) }));
            out.push((format!("data/heatmap-{}-{}.json", slug(&backend), slug(&param)), File::HeatmapData { backend: b(), param }));
        }
        out.push((L.events(&backend), File::Events { backend: b() }));
        out.push((L.events_data(&backend), File::EventsData { backend: b() }));
        out.push((L.audit(&backend), File::Audit { backend: b() }));
        if db::audit(conn, &backend)?.is_some() {
            out.push((L.audit_data(&backend), File::AuditData { backend: b() }));
        }
        out.push((L.signals(&backend), File::Signals { backend: b() }));
        if history::overlay(conn, &backend)?.is_some() {
            out.push((L.overlay_data(&backend), File::OverlayData { backend: b() }));
        }
        out.extend(receipt_files(conn, &backend, &Ask::default())?);
        if history::exists(conn, &backend)? {
            out.push((L.history(&backend), File::History { backend: b() }));
        }
        for qubit in db::qubits_of(conn, &backend)? {
            out.push((L.qubit(&backend, qubit), File::Qubit { backend: b(), qubit }));
            out.push((L.qubit_data(&backend, qubit), File::QubitData { backend: b(), qubit }));
        }
    }
    Ok(out)
}

/// Page and data of a receipt.
pub fn receipt_files(conn: &Connection, backend: &str, ask: &Ask) -> Result<Vec<(String, File)>> {
    let mut out = vec![(L.receipt(backend), File::Receipt { backend: backend.into(), ask: ask.clone() })];
    if make_receipt(conn, backend, ask)?.is_some_and(|r| r.is_ok()) {
        out.push((L.receipt_data(backend, ask), File::ReceiptData { backend: backend.into(), ask: ask.clone() }));
    }
    Ok(out)
}

fn make_receipt(conn: &Connection, backend: &str, ask: &Ask) -> Result<Option<Result<Receipt>>> {
    Ok(history::load(conn, backend)?.map(|h| h.receipt(ask, chrono::Utc::now())))
}

pub fn render(conn: &Connection, o: &Options, file: &File) -> Result<String> {
    Ok(match file {
        File::Overview { backend, param } => page(views::overview(conn, L, &o.banner, backend, param.as_deref())?, o)?,
        File::Events { backend } => page(views::events(conn, L, &o.banner, backend)?, o)?,
        File::Audit { backend } => page(views::audit(conn, L, &o.banner, backend)?, o)?,
        File::AuditData { backend } => serde_json::to_string_pretty(&db::audit(conn, backend)?)?,
        File::Signals { backend } => page(views::signals(conn, L, &o.banner, backend, None)?, o)?,
        File::OverlayData { backend } => serde_json::to_string_pretty(&history::overlay(conn, backend)?)?,
        File::Receipt { backend, ask } => {
            page(views::receipt(conn, L, &o.banner, backend, ask, make_receipt(conn, backend, ask)?, o.receipts)?, o)?
        }
        File::ReceiptData { backend, ask } => match make_receipt(conn, backend, ask)? {
            Some(r) => serde_json::to_string_pretty(&r?)? + "\n",
            None => anyhow::bail!("no measurements of {backend}"),
        },
        File::History { backend } => match history::load(conn, backend)? {
            Some(h) => String::from_utf8(h.csv)?,
            None => anyhow::bail!("no measurements of {backend}"),
        },
        File::Qubit { backend, qubit } => match views::qubit(conn, L, &o.banner, backend, *qubit)? {
            Some(p) => page(p, o)?,
            None => anyhow::bail!("no such qubit"),
        },
        File::HeatmapData { backend, param } => serde_json::to_string(&db::heatmap(conn, backend, param)?)?,
        File::EventsData { backend } => serde_json::to_string(&views::events_data(conn, backend)?)?,
        File::QubitData { backend, qubit } => serde_json::to_string(&db::qubit_series(conn, backend, *qubit)?)?,
    })
}

/// Renders a page with the site's sign-in gate and link to the upload page.
pub fn page<T: Template + HasNav>(mut t: T, o: &Options) -> Result<String> {
    let nav = t.nav_mut();
    if o.import {
        nav.import_href = "import.html".into();
    }
    if o.start {
        nav.start_href = "index.html".into();
    }
    if let Some(token) = &o.gate {
        nav.gate(token);
    }
    Ok(t.render()?)
}
