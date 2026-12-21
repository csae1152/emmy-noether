//! Web interface: server-rendered pages (askama) with charts drawn in the
//! browser by ECharts from small JSON endpoints. All assets are compiled into
//! the binary, so the app runs without internet access.

use std::sync::{Arc, Mutex};

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use rusqlite::Connection;
use serde::Deserialize;

use crate::analysis::Status;
use crate::db;

pub type Db = Arc<Mutex<Connection>>;

pub fn router(conn: Connection) -> Router {
    let state: Db = Arc::new(Mutex::new(conn));
    Router::new()
        .route("/", get(overview))
        .route("/events", get(events_page))
        .route("/qubit/{backend}/{qubit}", get(qubit_page))
        .route("/api/heatmap", get(api_heatmap))
        .route("/api/events", get(api_events))
        .route("/api/qubit/{backend}/{qubit}", get(api_qubit))
        .route("/static/{file}", get(static_file))
        .with_state(state)
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

pub struct AppError(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(e: E) -> Self {
        AppError(e.into())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (StatusCode::INTERNAL_SERVER_ERROR, format!("error: {:#}", self.0)).into_response()
    }
}

type Res<T> = Result<T, AppError>;

fn page<T: Template>(t: T) -> Res<Html<String>> {
    Ok(Html(t.render()?))
}

// ---------------------------------------------------------------------------
// View models (all formatting done here, templates stay simple)
// ---------------------------------------------------------------------------

pub struct Nav {
    pub backends: Vec<String>,
    pub current: String,
    pub active: &'static str,
}

pub struct StatusChip {
    pub key: String,
    pub label: String,
    pub count: i64,
}

pub struct WatchRow {
    pub qubit: i64,
    pub param: String,
    pub status_key: String,
    pub status: String,
    pub deviation: String,
    pub n_shifts: i64,
}

#[derive(Template)]
#[template(path = "empty.html")]
struct EmptyPage {
    nav: Nav,
}

#[derive(Template)]
#[template(path = "overview.html")]
struct OverviewPage {
    nav: Nav,
    backend: String,
    n_qubits: i64,
    period: String,
    median_alpha: String,
    n_sync: i64,
    n_local: i64,
    statuses: Vec<StatusChip>,
    params: Vec<(String, String)>,
    param: String,
    watch: Vec<WatchRow>,
    last_import: String,
}

#[derive(Template)]
#[template(path = "events.html")]
struct EventsPage {
    nav: Nav,
    backend: String,
    rows: Vec<EventView>,
    n_sync: usize,
    n_local: usize,
}

pub struct EventView {
    pub date: String,
    pub qubit: i64,
    pub param: String,
    pub kind: String,
    pub synchronous: bool,
    pub size: String,
    pub worse: bool,
    pub n_sync: i64,
}

#[derive(Template)]
#[template(path = "qubit.html")]
struct QubitPage {
    nav: Nav,
    backend: String,
    qubit: i64,
    cards: Vec<SeriesCard>,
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

fn param_label(p: &str) -> String {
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

#[derive(Deserialize)]
struct BackendQuery {
    backend: Option<String>,
    param: Option<String>,
}

fn pick_backend(conn: &Connection, q: Option<String>) -> Res<(Vec<String>, Option<String>)> {
    let all = db::backends(conn)?;
    let cur = q.filter(|b| all.contains(b)).or_else(|| all.first().cloned());
    Ok((all, cur))
}

// ---------------------------------------------------------------------------
// Pages
// ---------------------------------------------------------------------------

async fn overview(State(db): State<Db>, Query(q): Query<BackendQuery>) -> Res<Html<String>> {
    let conn = db.lock().unwrap();
    let (all, cur) = pick_backend(&conn, q.backend)?;
    let Some(backend) = cur else {
        return page(EmptyPage { nav: Nav { backends: all, current: String::new(), active: "overview" } });
    };
    let s = db::summary(&conn, &backend)?;
    let param = q.param.filter(|p| s.params.contains(p)).unwrap_or_else(|| {
        if s.params.iter().any(|p| p == "t1") { "t1".into() } else { s.params[0].clone() }
    });
    let watch = db::watchlist(&conn, &backend, 12)?
        .into_iter()
        .map(|w| WatchRow {
            qubit: w.qubit,
            param: param_label(&w.param),
            status: Status::label(&w.status).into(),
            status_key: w.status,
            deviation: format!("{:+.1} sd", w.last_deviation),
            n_shifts: w.n_shifts,
        })
        .collect();
    let last_import = db::last_import(&conn)?
        .map(|(f, t)| format!("Last import: {} ({})", f, &t[..16].replace('T', " ")))
        .unwrap_or_default();
    page(OverviewPage {
        nav: Nav { backends: all, current: backend.clone(), active: "overview" },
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
        params: s.params.iter().map(|p| (p.clone(), param_label(p))).collect(),
        param,
        watch,
        last_import,
        backend,
    })
}

async fn events_page(State(db): State<Db>, Query(q): Query<BackendQuery>) -> Res<Html<String>> {
    let conn = db.lock().unwrap();
    let (all, cur) = pick_backend(&conn, q.backend)?;
    let Some(backend) = cur else {
        return page(EmptyPage { nav: Nav { backends: all, current: String::new(), active: "events" } });
    };
    let ev = db::events(&conn, &backend)?;
    let n_sync = ev.iter().filter(|e| e.synchronous).count();
    let rows = ev
        .into_iter()
        .map(|e| EventView {
            kind: if e.synchronous { "Device-wide".into() } else { "Local".into() },
            synchronous: e.synchronous,
            size: format!("{:+.1} sd", e.size_sd),
            worse: e.size_sd > 0.0,
            param: param_label(&e.param),
            date: e.date,
            qubit: e.qubit,
            n_sync: e.n_sync,
        })
        .collect::<Vec<_>>();
    page(EventsPage {
        nav: Nav { backends: all, current: backend.clone(), active: "events" },
        n_local: rows.len() - n_sync,
        n_sync,
        rows,
        backend,
    })
}

async fn qubit_page(State(db): State<Db>, Path((backend, qubit)): Path<(String, i64)>) -> Res<Response> {
    let conn = db.lock().unwrap();
    let all = db::backends(&conn)?;
    let series = db::qubit_series(&conn, &backend, qubit)?;
    if series.is_empty() {
        return Ok((StatusCode::NOT_FOUND, "no such qubit").into_response());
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
    Ok(page(QubitPage { nav: Nav { backends: all, current: backend.clone(), active: "" }, backend, qubit, cards })?.into_response())
}

// ---------------------------------------------------------------------------
// JSON API
// ---------------------------------------------------------------------------

async fn api_heatmap(State(db): State<Db>, Query(q): Query<BackendQuery>) -> Res<Json<db::Heatmap>> {
    let conn = db.lock().unwrap();
    let backend = q.backend.unwrap_or_default();
    let param = q.param.unwrap_or_else(|| "t1".into());
    Ok(Json(db::heatmap(&conn, &backend, &param)?))
}

async fn api_events(State(db): State<Db>, Query(q): Query<BackendQuery>) -> Res<Json<Vec<db::EventRow>>> {
    let conn = db.lock().unwrap();
    Ok(Json(db::events(&conn, &q.backend.unwrap_or_default())?))
}

async fn api_qubit(State(db): State<Db>, Path((backend, qubit)): Path<(String, i64)>) -> Res<Json<Vec<db::SeriesRow>>> {
    let conn = db.lock().unwrap();
    Ok(Json(db::qubit_series(&conn, &backend, qubit)?))
}

// ---------------------------------------------------------------------------
// Static assets (compiled into the binary)
// ---------------------------------------------------------------------------

async fn static_file(Path(file): Path<String>) -> Response {
    let (body, mime): (&'static [u8], &str) = match file.as_str() {
        "echarts.min.js" => (include_bytes!("../static/echarts.min.js"), "text/javascript"),
        "app.js" => (include_bytes!("../static/app.js"), "text/javascript"),
        "app.css" => (include_bytes!("../static/app.css"), "text/css"),
        _ => return (StatusCode::NOT_FOUND, "not found").into_response(),
    };
    ([(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "public, max-age=3600")], body).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn demo_db() -> Connection {
        use crate::analysis::{analyse_all, events, Record, Settings};
        let d0 = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let mut recs = Vec::new();
        for q in 0..12 {
            let z = emmy_noether_core::generate_colored_noise(180, 0.7, q as u64);
            for (d, v) in z.iter().enumerate() {
                let shift = if q < 6 && d >= 90 { 0.8 } else { 0.0 };
                recs.push(Record {
                    backend: "test_dev".into(),
                    calibrated_at: (d0 + chrono::Duration::days(d as i64)).format("%Y-%m-%dT07:00:00Z").to_string(),
                    qubit: q,
                    param: "t1".into(),
                    value: (-9.0 + 0.2 * v - shift).exp(),
                });
            }
        }
        let s = Settings::default();
        let series = analyse_all(&recs, &s);
        let ev = events(&series, &s);
        // a directory that outlives the test, so SQLite's WAL files stay valid
        let dir = tempfile::tempdir().unwrap().keep();
        let mut conn = crate::db::open(&dir.join("test.db")).unwrap();
        crate::db::store(&mut conn, "test.csv", &series, &ev).unwrap();
        conn
    }

    async fn get(app: Router, uri: &str) -> (StatusCode, String) {
        let res = app.oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap()).await.unwrap();
        let status = res.status();
        let body = res.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn pages_and_api_respond() {
        let app = router(demo_db());
        let (s, body) = get(app.clone(), "/").await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("test_dev") && body.contains("Watch list"));
        let (s, body) = get(app.clone(), "/events").await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("Device-wide"), "the six qubits shifting on day 90 form a device-wide event");
        let (s, _) = get(app.clone(), "/qubit/test_dev/3").await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = get(app.clone(), "/qubit/test_dev/99").await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, body) = get(app.clone(), "/api/heatmap?backend=test_dev&param=t1").await;
        assert_eq!(s, StatusCode::OK);
        let h: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(h["qubits"].as_array().unwrap().len(), 12);
        assert_eq!(h["cells"].as_array().unwrap().len(), 12 * 180);
        let (s, _) = get(app, "/static/echarts.min.js").await;
        assert_eq!(s, StatusCode::OK);
    }

    #[tokio::test]
    async fn empty_database_shows_import_hint() {
        let dir = tempfile::tempdir().unwrap();
        let app = router(crate::db::open(&dir.path().join("empty.db")).unwrap());
        let (s, body) = get(app, "/").await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("emmy-noether import"));
    }
}
