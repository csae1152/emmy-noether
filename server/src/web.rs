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

use crate::db;
use crate::views::{self, Links};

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

#[derive(Deserialize)]
struct BackendQuery {
    backend: Option<String>,
    param: Option<String>,
}

fn pick_backend(conn: &Connection, q: Option<String>) -> Res<Option<String>> {
    let all = db::backends(conn)?;
    Ok(q.filter(|b| all.contains(b)).or_else(|| all.first().cloned()))
}

const L: Links = Links::Server;

// ---------------------------------------------------------------------------
// Pages
// ---------------------------------------------------------------------------

async fn overview(State(db): State<Db>, Query(q): Query<BackendQuery>) -> Res<Html<String>> {
    let conn = db.lock().unwrap();
    match pick_backend(&conn, q.backend)? {
        None => page(views::empty(L, "")),
        Some(b) => page(views::overview(&conn, L, "", &b, q.param.as_deref())?),
    }
}

async fn events_page(State(db): State<Db>, Query(q): Query<BackendQuery>) -> Res<Html<String>> {
    let conn = db.lock().unwrap();
    match pick_backend(&conn, q.backend)? {
        None => page(views::empty(L, "")),
        Some(b) => page(views::events(&conn, L, "", &b)?),
    }
}

async fn qubit_page(State(db): State<Db>, Path((backend, qubit)): Path<(String, i64)>) -> Res<Response> {
    let conn = db.lock().unwrap();
    match views::qubit(&conn, L, "", &backend, qubit)? {
        None => Ok((StatusCode::NOT_FOUND, "no such qubit").into_response()),
        Some(p) => Ok(page(p)?.into_response()),
    }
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

/// Assets compiled into the binary: (file name, content, MIME type).
pub const ASSETS: [(&str, &[u8], &str); 3] = [
    ("echarts.min.js", include_bytes!("../static/echarts.min.js"), "text/javascript"),
    ("app.js", include_bytes!("../static/app.js"), "text/javascript"),
    ("app.css", include_bytes!("../static/app.css"), "text/css"),
];

async fn static_file(Path(file): Path<String>) -> Response {
    match ASSETS.iter().find(|(name, _, _)| *name == file) {
        Some((_, body, mime)) => {
            ([(header::CONTENT_TYPE, *mime), (header::CACHE_CONTROL, "public, max-age=3600")], *body).into_response()
        }
        None => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    pub(crate) fn demo_db() -> Connection {
        use crate::analysis::{analyse_all, events, Record, Settings};
        use crate::profiles::Profile;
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
        let prof = Profile::load("superconducting").unwrap();
        let (series, specs, _) = analyse_all(&recs, &prof, &s);
        let ev = events(&series, &prof, &s);
        // a directory that outlives the test, so SQLite's WAL files stay valid
        let dir = tempfile::tempdir().unwrap().keep();
        let mut conn = crate::db::open(&dir.join("test.db")).unwrap();
        crate::db::store(&mut conn, "test.csv", "superconducting", &specs, &series, &ev).unwrap();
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
