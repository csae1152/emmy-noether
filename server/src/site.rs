//! The pages of a static site by file name. `export` writes all of them to
//! disk; the browser build renders single ones on demand.

use anyhow::Result;
use askama::Template;
use rusqlite::Connection;

use crate::db;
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
}

/// One file of the site; rendered by `render`.
#[derive(Debug, Clone)]
pub enum File {
    Overview { backend: String, param: Option<String> },
    Events { backend: String },
    Audit { backend: String },
    AuditData { backend: String },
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
        for qubit in db::qubits_of(conn, &backend)? {
            out.push((L.qubit(&backend, qubit), File::Qubit { backend: b(), qubit }));
            out.push((L.qubit_data(&backend, qubit), File::QubitData { backend: b(), qubit }));
        }
    }
    Ok(out)
}

pub fn render(conn: &Connection, o: &Options, file: &File) -> Result<String> {
    Ok(match file {
        File::Overview { backend, param } => page(views::overview(conn, L, &o.banner, backend, param.as_deref())?, o)?,
        File::Events { backend } => page(views::events(conn, L, &o.banner, backend)?, o)?,
        File::Audit { backend } => page(views::audit(conn, L, &o.banner, backend)?, o)?,
        File::AuditData { backend } => serde_json::to_string_pretty(&db::audit(conn, backend)?)?,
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
    if let Some(token) = &o.gate {
        nav.gate(token);
    }
    Ok(t.render()?)
}
