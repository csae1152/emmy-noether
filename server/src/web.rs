//! Web interface: server-rendered pages (askama) with charts drawn in the
//! browser by ECharts from small JSON endpoints. All assets are compiled into
//! the binary, so the app runs without internet access.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use askama::Template;
use axum::extract::{DefaultBodyLimit, Form, Multipart, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::extract::FromRef;
use axum::routing::get;
use axum::{middleware, Json, Router};
use rusqlite::Connection;
use serde::Deserialize;

use crate::auth::{self, Auth};
use crate::db;
use crate::export::ASSETS;
use crate::import::{self, Step, Upload};
use crate::launch;
use crate::views::{self, HasNav, Links};

pub type Db = Arc<Mutex<Connection>>;

#[derive(Clone)]
pub struct AppState {
    db: Db,
    auth: Auth,
    login: bool,
    uploads: Uploads,
}

/// Latest uploads by random key, kept in memory so that their columns can be
/// assigned in a second step.
type Uploads = Arc<Mutex<VecDeque<(String, Arc<Upload>)>>>;
const KEEP_UPLOADS: usize = 3;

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

/// Largest CSV accepted by the upload page.
const MAX_UPLOAD: usize = 256 * 1024 * 1024;

/// `auth = None` serves without sign-in (tests, or `serve --no-login`).
pub fn router(conn: Connection, auth: Option<Auth>) -> Router {
    let login = auth.is_some();
    let state = AppState { db: Arc::new(Mutex::new(conn)), auth: auth.unwrap_or_else(|| Auth::new("", "")), login, uploads: Uploads::default() };
    let mut r = Router::new()
        .route("/", get(overview))
        .route("/events", get(events_page))
        .route("/audit", get(audit_page))
        .route("/qubit/{backend}/{qubit}", get(qubit_page))
        .route("/import", get(import_page).post(import_upload).layer(DefaultBodyLimit::max(MAX_UPLOAD)))
        .route("/import/assign", get(import_page).post(import_assign))
        .route("/health", get(|| async { launch::HEALTH }))
        .route("/api/heatmap", get(api_heatmap))
        .route("/api/events", get(api_events))
        .route("/api/audit", get(api_audit))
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
        nav.logout_href = "/logout".into();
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

async fn audit_page(State(st): State<AppState>, Query(q): Query<BackendQuery>) -> Res<Html<String>> {
    let conn = st.db.lock().unwrap();
    match pick_backend(&conn, q.backend)? {
        None => page(&st, views::empty(L, "")),
        Some(b) => page(&st, views::audit(&conn, L, "", &b)?),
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

async fn import_page(State(st): State<AppState>) -> Res<Html<String>> {
    let conn = st.db.lock().unwrap();
    page(&st, views::import(&conn, "auto", "", None)?)
}

/// Uploads change data, so a form on another web site must not trigger one
/// (without sign-in there is no cookie that would prevent it).
fn from_other_site(h: &HeaderMap) -> bool {
    let get = |k: &str| h.get(k).and_then(|v| v.to_str().ok());
    match (get("sec-fetch-site"), get("origin")) {
        (Some(site), _) => !matches!(site, "same-origin" | "none"),
        (None, Some(origin)) => origin.split_once("://").map(|(_, host)| host) != get("host"),
        (None, None) => false,
    }
}

async fn import_upload(State(st): State<AppState>, headers: HeaderMap, mut form: Multipart) -> Res<Response> {
    if from_other_site(&headers) {
        return Ok((StatusCode::FORBIDDEN, "upload refused: the request came from another web site").into_response());
    }
    let (mut file, mut data, mut choice) = (String::new(), None, "auto".to_string());
    let mut failed = None;
    loop {
        match form.next_field().await {
            Ok(None) => break,
            Err(e) => {
                failed = Some(e);
                break;
            }
            Ok(Some(f)) => match f.name() {
                Some("file") => {
                    file = f.file_name().unwrap_or("upload.csv").to_string();
                    match f.bytes().await {
                        Ok(b) => data = Some(b),
                        Err(e) => {
                            failed = Some(e);
                            break;
                        }
                    }
                }
                Some("profile") => choice = f.text().await.unwrap_or_default(),
                _ => {}
            },
        }
    }
    let error = match (&failed, &data) {
        (Some(e), _) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            Some((e.status(), format!("The file is larger than {} MB. Use the command 'emmy-noether import' instead.", MAX_UPLOAD >> 20)))
        }
        (Some(e), _) => Some((StatusCode::BAD_REQUEST, format!("The upload was interrupted: {e}"))),
        (None, Some(d)) if !d.is_empty() => None,
        _ => Some((StatusCode::BAD_REQUEST, "Choose a CSV or Excel file with data.".into())),
    };
    if let Some((status, msg)) = error {
        let conn = st.db.lock().unwrap();
        return Ok((status, page(&st, views::import(&conn, &choice, &msg, None)?)?).into_response());
    }

    let key = auth::random_token();
    let up = Arc::new(Upload { name: file, data: data.map(|d| d.to_vec()).unwrap_or_default() });
    {
        let mut kept = st.uploads.lock().unwrap();
        kept.push_front((key.clone(), up.clone()));
        kept.truncate(KEEP_UPLOADS);
    }
    let (db, u, wanted) = (st.db.clone(), up.clone(), choice.clone());
    let result = tokio::task::spawn_blocking(move || import::start(&db, &u, &wanted)).await?;
    import_step(&st, &up, &key, &choice, result)
}

async fn import_assign(State(st): State<AppState>, headers: HeaderMap, Form(form): Form<Vec<(String, String)>>) -> Res<Response> {
    if from_other_site(&headers) {
        return Ok((StatusCode::FORBIDDEN, "import refused: the request came from another web site").into_response());
    }
    let key = form.iter().find(|(k, _)| k == "upload").map(|(_, v)| v.clone()).unwrap_or_default();
    let up = st.uploads.lock().unwrap().iter().find(|(k, _)| *k == key).map(|(_, u)| u.clone());
    let Some(up) = up else {
        let conn = st.db.lock().unwrap();
        let p = views::import(&conn, "auto", "This file is no longer available. Please upload it again.", None)?;
        return Ok((StatusCode::GONE, page(&st, p)?).into_response());
    };
    let (db, u) = (st.db.clone(), up.clone());
    let result = tokio::task::spawn_blocking(move || import::assign(&db, &u, &form)).await?;
    import_step(&st, &up, &key, "auto", result)
}

/// Page after an import step: result, assignment of the columns, or error.
fn import_step(st: &AppState, up: &Upload, key: &str, choice: &str, result: anyhow::Result<Step>) -> Res<Response> {
    let conn = st.db.lock().unwrap();
    Ok(match result {
        Ok(Step::Done(s)) => {
            let mut p = views::import(&conn, "auto", "", Some((up.name.clone(), s)))?;
            p.upload = key.into();
            page(st, p)?.into_response()
        }
        Ok(Step::Context(c)) => {
            let mut p = views::import(&conn, "auto", "", None)?.with_context(L, &up.name, c);
            p.upload = key.into();
            page(st, p)?.into_response()
        }
        Ok(Step::Assign(a)) => {
            let status = if a.error.is_empty() { StatusCode::OK } else { StatusCode::BAD_REQUEST };
            (status, page(st, views::assign(&conn, L, &up.name, key, &a)?)?).into_response()
        }
        Err(e) => {
            let msg = format!("{} was not imported: {e:#}", up.name);
            (StatusCode::BAD_REQUEST, page(st, views::import(&conn, choice, &msg, None)?)?).into_response()
        }
    })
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

async fn api_audit(State(db): State<Db>, Query(q): Query<BackendQuery>) -> Res<Response> {
    let a = db::audit(&db.lock().unwrap(), &q.backend.unwrap_or_default())?;
    Ok(match a {
        Some(a) => ([(header::CONTENT_TYPE, "application/json")], serde_json::to_string_pretty(&a)?).into_response(),
        None => (StatusCode::NOT_FOUND, "no audit for this device").into_response(),
    })
}

async fn api_events(State(db): State<Db>, Query(q): Query<BackendQuery>) -> Res<Json<views::EventsData>> {
    let conn = db.lock().unwrap();
    Ok(Json(views::events_data(&conn, &q.backend.unwrap_or_default())?))
}

async fn api_qubit(State(db): State<Db>, Path((backend, qubit)): Path<(String, i64)>) -> Res<Json<Vec<db::SeriesRow>>> {
    let conn = db.lock().unwrap();
    Ok(Json(db::qubit_series(&conn, &backend, qubit)?))
}

// ---------------------------------------------------------------------------
// Static assets (compiled into the binary)
// ---------------------------------------------------------------------------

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
    use crate::profiles::Profile;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    pub(crate) fn demo_db() -> Connection {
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
    async fn upload_imports_and_reports_errors() {
        let dir = tempfile::tempdir().unwrap();
        let app = router(crate::db::open(&dir.path().join("up.db")).unwrap(), None);
        let upload = |csv: String, profile: &str, site: &str| {
            let app = app.clone();
            let body = format!(
                "--XX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"<b>lab.csv\"\r\n\r\n{csv}\r\n\
                 --XX\r\nContent-Disposition: form-data; name=\"profile\"\r\n\r\n{profile}\r\n--XX--\r\n"
            );
            let req = Request::builder()
                .method("POST")
                .uri("/import")
                .header(header::CONTENT_TYPE, "multipart/form-data; boundary=XX")
                .header("sec-fetch-site", site)
                .body(Body::from(body))
                .unwrap();
            async move {
                let res = app.oneshot(req).await.unwrap();
                let status = res.status();
                let body = res.into_body().collect().await.unwrap().to_bytes();
                (status, String::from_utf8_lossy(&body).into_owned())
            }
        };
        let mut csv = "backend;calibrated_at;qubit;param;value\n".to_string();
        for d in 1..=28 {
            for h in ["06", "18"] {
                csv += &format!("ion_lab;2026-01-{d:02}T{h}:00:00Z;0;single_qubit_fidelity;0,99{}\n", d % 7 + 1);
            }
        }
        let (s, _) = upload(csv.clone(), "auto", "cross-site").await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let (s, body) = upload(csv.clone(), "/etc/passwd", "same-origin").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(body.contains("unknown platform"));
        let (s, body) = upload("a,b\n1,2,3\n".into(), "auto", "same-origin").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(body.contains("not imported") && !body.contains("<b>lab"));
        let (_, body) = get(app.clone(), "/").await;
        assert!(body.contains("No data yet") && body.contains("href=\"/import\""));

        let (s, body) = upload(csv.clone(), "auto", "same-origin").await;
        assert_eq!(s, StatusCode::OK, "{body}");
        assert!(body.contains("Import finished") && body.contains("trapped-ion") && body.contains("Open ion_lab"));
        assert!(body.contains("href=\"/audit?backend=ion_lab\""));
        let (s, audit) = get(app.clone(), "/audit?backend=ion_lab").await;
        assert_eq!(s, StatusCode::OK);
        assert!(audit.contains("Data audit: ion_lab") && audit.contains("&lt;b&gt;lab.csv") || audit.contains("&#60;b&#62;lab.csv"));
        let (s, json) = get(app.clone(), "/api/audit?backend=ion_lab").await;
        assert!(s == StatusCode::OK && json.contains("emmy-noether-audit/1") && json.contains("result_sha256"));
        assert_eq!(get(app.clone(), "/api/audit?backend=nope").await.0, StatusCode::NOT_FOUND);
        assert!(!body.contains("Earlier data replaced"));
        // other columns: assignment page first, then import
        let (s, body) = upload(csv.replace("backend;calibrated_at", "Machine;Zeit"), "auto", "same-origin").await;
        assert_eq!(s, StatusCode::OK, "{body}");
        assert!(body.contains("Assign columns") && body.contains("single_qubit_fidelity") && !body.contains("<b>lab"));
        let field = |name: &str| body.split(&format!("name=\"{name}\" value=\"")).nth(1).unwrap().split('"').next().unwrap().to_string();
        let assign = |key: String, site: &'static str| {
            let form = format!(
                "upload={key}&layout=long&device=0&time=1&qubit=2&param=3&value=4&profile=auto&action=import\
                 &source=single_qubit_fidelity&to=single_qubit_fidelity&unit=fraction"
            );
            let req = Request::builder()
                .method("POST")
                .uri("/import/assign")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("sec-fetch-site", site)
                .body(Body::from(form))
                .unwrap();
            let app = app.clone();
            async move {
                let res = app.oneshot(req).await.unwrap();
                let status = res.status();
                let body = res.into_body().collect().await.unwrap().to_bytes();
                (status, String::from_utf8_lossy(&body).into_owned())
            }
        };
        assert_eq!(assign(field("upload"), "cross-site").await.0, StatusCode::FORBIDDEN);
        assert_eq!(assign("unknown".into(), "same-origin").await.0, StatusCode::GONE);
        let (s, body) = assign(field("upload"), "same-origin").await;
        assert_eq!(s, StatusCode::OK, "{body}");
        assert!(body.contains("Import finished") && body.contains("Change columns or units"));
        let (_, body) = upload(csv, "trapped-ion", "same-origin").await;
        assert!(body.contains("Earlier data replaced: ion_lab"));
        let (_, body) = get(app.clone(), "/").await;
        assert!(body.contains("ion_lab"));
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
        let (s, _, _) = send(get_req("/import", "")).await;
        assert_eq!(s, StatusCode::SEE_OTHER);
        let (s, _, body) = send(get_req("/health", "")).await;
        assert_eq!((s, body.as_str()), (StatusCode::OK, launch::HEALTH));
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
        assert!(body.contains("No data yet") && body.contains("href=\"/import\""));
    }
}
