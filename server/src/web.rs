//! Web interface: server-rendered pages (askama) with charts drawn in the
//! browser by ECharts from small JSON endpoints. All assets are compiled into
//! the binary, so the app runs without internet access.

use std::sync::{Arc, Mutex};

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::extract::FromRef;
use axum::routing::get;
use axum::{middleware, Json, Router};
use rusqlite::Connection;
use serde::Deserialize;

use crate::auth::{self, Auth};
use crate::db;
use crate::views::{self, HasNav, Links};

pub type Db = Arc<Mutex<Connection>>;

#[derive(Clone)]
pub struct AppState {
    db: Db,
    auth: Auth,
    login: bool,
}

impl FromRef<AppState> for Db {
    fn from_ref(s: &AppState) -> Db {
        s.db.clone()
    }
}

impl FromRef<AppState> for Auth {
    fn from_ref(s: &AppState) -> Auth {
        s.auth.clone()
    }
}

/// `auth = None` serves without sign-in (tests, or `serve --no-login`).
pub fn router(conn: Connection, auth: Option<Auth>) -> Router {
    let login = auth.is_some();
    let state = AppState { db: Arc::new(Mutex::new(conn)), auth: auth.unwrap_or_else(|| Auth::new("", "")), login };
    let mut r = Router::new()
        .route("/", get(overview))
        .route("/events", get(events_page))
        .route("/qubit/{backend}/{qubit}", get(qubit_page))
        .route("/api/heatmap", get(api_heatmap))
        .route("/api/events", get(api_events))
        .route("/api/qubit/{backend}/{qubit}", get(api_qubit))
        .route("/static/{file}", get(static_file));
    if login {
        r = r
            .route("/login", get(auth::login_form).post(auth::login_submit))
            .route("/logout", get(auth::logout))
            .layer(middleware::from_fn_with_state(state.auth.clone(), auth::require_login));
    }
    r.with_state(state)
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

fn page<T: Template + HasNav>(st: &AppState, mut t: T) -> Res<Html<String>> {
    if st.login {
        let nav = t.nav_mut();
        *nav = std::mem::replace(nav, views::Nav::new(L, &[], "", "", "")).with_logout();
    }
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

async fn overview(State(st): State<AppState>, Query(q): Query<BackendQuery>) -> Res<Html<String>> {
    let conn = st.db.lock().unwrap();
    match pick_backend(&conn, q.backend)? {
        None => page(&st, views::empty(L, "")),
        Some(b) => page(&st, views::overview(&conn, L, "", &b, q.param.as_deref())?),
    }
}

async fn events_page(State(st): State<AppState>, Query(q): Query<BackendQuery>) -> Res<Html<String>> {
    let conn = st.db.lock().unwrap();
    match pick_backend(&conn, q.backend)? {
        None => page(&st, views::empty(L, "")),
        Some(b) => page(&st, views::events(&conn, L, "", &b)?),
    }
}

async fn qubit_page(State(st): State<AppState>, Path((backend, qubit)): Path<(String, i64)>) -> Res<Response> {
    let conn = st.db.lock().unwrap();
    match views::qubit(&conn, L, "", &backend, qubit)? {
        None => Ok((StatusCode::NOT_FOUND, "no such qubit").into_response()),
        Some(p) => Ok(page(&st, p)?.into_response()),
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
pub const ASSETS: [(&str, &[u8], &str); 5] = [
    ("gate.js", include_bytes!("../static/gate.js"), "text/javascript"),
    ("emblem.svg", include_bytes!("../static/emblem.svg"), "image/svg+xml"),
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
        let app = router(demo_db(), None);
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
    async fn sign_in_flow() {
        let app = router(demo_db(), Some(Auth::new("emmynoether", "emmynoether")));
        let send = |req: Request<Body>| {
            let app = app.clone();
            async move {
                let res = app.oneshot(req).await.unwrap();
                let status = res.status();
                let headers = res.headers().clone();
                let body = res.into_body().collect().await.unwrap().to_bytes();
                (status, headers, String::from_utf8_lossy(&body).into_owned())
            }
        };
        let get_req = |uri: &str, cookie: &str| {
            let mut b = Request::builder().uri(uri);
            if !cookie.is_empty() {
                b = b.header(header::COOKIE, cookie);
            }
            b.body(Body::empty()).unwrap()
        };
        let post = |body: &str| {
            Request::builder()
                .method("POST")
                .uri("/login")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(body.to_string()))
                .unwrap()
        };

        // not signed in: pages redirect to the sign-in page, the API refuses, assets load
        let (s, h, _) = send(get_req("/qubit/test_dev/3", "")).await;
        assert_eq!(s, StatusCode::SEE_OTHER);
        assert_eq!(h[header::LOCATION], "/login?next=/qubit/test_dev/3");
        let (s, _, _) = send(get_req("/api/events?backend=test_dev", "")).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, _, _) = send(get_req("/static/app.css", "")).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _, body) = send(get_req("/login?next=/events", "")).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("Sign in") && body.contains("value=\"/events\""));

        // wrong password
        let (s, h, body) = send(post("username=emmynoether&password=wrong&next=%2Fevents")).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        assert!(h.get(header::SET_COOKIE).is_none());
        assert!(body.contains("Wrong user name or password"));

        // correct: cookie + redirect to the page asked for; open redirects are refused
        let (s, h, _) = send(post("username=emmynoether&password=emmynoether&next=%2F%2Fevil.example")).await;
        assert_eq!(s, StatusCode::SEE_OTHER);
        assert_eq!(h[header::LOCATION], "/");
        let (s, h, _) = send(post("username=emmynoether&password=emmynoether&next=%2Fevents")).await;
        assert_eq!(s, StatusCode::SEE_OTHER);
        assert_eq!(h[header::LOCATION], "/events");
        let set = h[header::SET_COOKIE].to_str().unwrap().to_string();
        assert!(set.contains("HttpOnly") && set.contains("SameSite=Lax"));
        let cookie = set.split(';').next().unwrap().to_string();

        let (s, _, body) = send(get_req("/events", &cookie)).await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("Sign out"));
        let (s, _, _) = send(get_req("/api/events?backend=test_dev", &cookie)).await;
        assert_eq!(s, StatusCode::OK);

        // sign out ends the session
        let (s, _, _) = send(get_req("/logout", &cookie)).await;
        assert_eq!(s, StatusCode::SEE_OTHER);
        let (s, _, _) = send(get_req("/events", &cookie)).await;
        assert_eq!(s, StatusCode::SEE_OTHER);
        let (s, _, _) = send(get_req("/", "en_session=forged")).await;
        assert_eq!(s, StatusCode::SEE_OTHER);
    }

    #[tokio::test]
    async fn empty_database_shows_import_hint() {
        let dir = tempfile::tempdir().unwrap();
        let app = router(crate::db::open(&dir.path().join("empty.db")).unwrap(), None);
        let (s, body) = get(app, "/").await;
        assert_eq!(s, StatusCode::OK);
        assert!(body.contains("emmy-noether import"));
    }
}
