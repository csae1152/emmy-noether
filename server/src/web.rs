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
use emmy_noether_signal::Receipt;
use serde::Deserialize;

use crate::auth::{self, Auth};
use crate::db;
use crate::history::{self, Ask};
use crate::export::ASSETS;
use crate::import::{self, Step, Upload};
use crate::launch;
use crate::views::{self, HasNav, Links};

pub type Db = Arc<Mutex<Connection>>;

#[derive(Clone)]
pub struct AppState {
    /// Data without sign-in. With sign-in only `data()` may be used.
    main: Db,
    auth: Auth,
    login: bool,
    uploads: Uploads,
}

/// Latest uploads by random key, kept in memory so that their columns can be
/// assigned in a second step.
type Uploads = Arc<Mutex<VecDeque<Kept>>>;
/// Files kept per account, and altogether.
const KEEP_UPLOADS: usize = 3;
const KEEP_UPLOADS_TOTAL: usize = 8;

struct Kept {
    /// Data of the account the file belongs to.
    space: String,
    key: String,
    file: Arc<Upload>,
}

impl AppState {
    /// Data of the signed-in account. The middleware answers requests without
    /// a session itself, so there always is one here; if not, no data at all
    /// is the only right answer.
    fn data(&self) -> Db {
        match auth::current() {
            Some(c) => c.db,
            None if !self.login => self.main.clone(),
            None => panic!("request for data without a session"),
        }
    }

    fn space(&self) -> String {
        auth::current().map(|c| c.space).unwrap_or_default()
    }
}

impl FromRef<AppState> for Db {
    fn from_ref(s: &AppState) -> Db {
        s.data()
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
    let db = Arc::new(Mutex::new(conn));
    let mut auth = auth.unwrap_or_else(|| Auth::new("", ""));
    if login {
        auth.attach(db.clone()).expect("cannot create the tables of the accounts");
    }
    let state = AppState { main: db, auth, login, uploads: Uploads::default() };
    let mut r = Router::new()
        .route("/", get(overview))
        .route("/events", get(events_page))
        .route("/audit", get(audit_page))
        .route("/signals", get(signals_page))
        .route("/receipt", get(receipt_page))
        .route("/qubit/{backend}/{qubit}", get(qubit_page))
        .route("/import", get(import_page).post(import_upload).layer(DefaultBodyLimit::max(MAX_UPLOAD)))
        .route("/import/assign", get(import_page).post(import_assign))
        .route("/health", get(|| async { launch::HEALTH }))
        .route("/api/heatmap", get(api_heatmap))
        .route("/api/events", get(api_events))
        .route("/api/audit", get(api_audit))
        .route("/api/overlay", get(api_overlay))
        .route("/api/receipt", get(api_receipt))
        .route("/api/history", get(api_history))
        .route("/api/qubit/{backend}/{qubit}", get(api_qubit))
        .route("/static/{file}", get(static_file));
    if login {
        r = r
            .route("/login", get(auth::login_form).post(auth::login_submit))
            .route("/register", get(auth::register_form).post(auth::register_submit))
            .route("/forgot", get(auth::forgot_form).post(auth::forgot_submit))
            .route("/reset", get(auth::reset_form).post(auth::reset_submit))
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
        nav.user = auth::current().map(|c| c.user).unwrap_or_default();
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
    let db = st.data();
    let conn = db.lock().unwrap();
    match pick_backend(&conn, q.backend)? {
        None => page(&st, views::empty(L, "")),
        Some(b) => page(&st, views::overview(&conn, L, "", &b, q.param.as_deref())?),
    }
}

async fn audit_page(State(st): State<AppState>, Query(q): Query<BackendQuery>) -> Res<Html<String>> {
    let db = st.data();
    let conn = db.lock().unwrap();
    match pick_backend(&conn, q.backend)? {
        None => page(&st, views::empty(L, "")),
        Some(b) => page(&st, views::audit(&conn, L, "", &b)?),
    }
}

async fn events_page(State(st): State<AppState>, Query(q): Query<BackendQuery>) -> Res<Html<String>> {
    let db = st.data();
    let conn = db.lock().unwrap();
    match pick_backend(&conn, q.backend)? {
        None => page(&st, views::empty(L, "")),
        Some(b) => page(&st, views::events(&conn, L, "", &b)?),
    }
}

async fn signals_page(State(st): State<AppState>, Query(q): Query<BackendQuery>) -> Res<Html<String>> {
    let db = st.data();
    let conn = db.lock().unwrap();
    match pick_backend(&conn, q.backend)? {
        None => page(&st, views::empty(L, "")),
        Some(b) => page(&st, views::signals(&conn, L, "", &b, Some(chrono::Utc::now()))?),
    }
}

#[derive(Deserialize)]
struct ReceiptQuery {
    backend: Option<String>,
    #[serde(default)]
    run: String,
    #[serde(default)]
    baseline: String,
    #[serde(default)]
    qubits: String,
}

/// Device and receipt; the calculation takes a moment, so it neither holds the
/// database nor the thread that serves requests.
async fn make_receipt(db: &Db, backend: &str, ask: &Ask) -> Res<Option<anyhow::Result<Receipt>>> {
    let Some(h) = history::load(&db.lock().unwrap(), backend)? else { return Ok(None) };
    let ask = ask.clone();
    Ok(Some(tokio::task::spawn_blocking(move || h.receipt(&ask, chrono::Utc::now())).await?))
}

async fn receipt_page(State(st): State<AppState>, Query(q): Query<ReceiptQuery>) -> Res<Html<String>> {
    let db = st.data();
    let Some(b) = pick_backend(&db.lock().unwrap(), q.backend)? else { return page(&st, views::empty(L, "")) };
    let ask = Ask { run: q.run, baseline: q.baseline, qubits: q.qubits };
    let result = make_receipt(&db, &b, &ask).await?;
    let conn = db.lock().unwrap();
    page(&st, views::receipt(&conn, L, "", &b, &ask, result, true)?)
}

async fn qubit_page(State(st): State<AppState>, Path((backend, qubit)): Path<(String, i64)>) -> Res<Response> {
    let db = st.data();
    let conn = db.lock().unwrap();
    match views::qubit(&conn, L, "", &backend, qubit)? {
        None => Ok((StatusCode::NOT_FOUND, "no such qubit").into_response()),
        Some(p) => Ok(page(&st, p)?.into_response()),
    }
}

async fn import_page(State(st): State<AppState>) -> Res<Html<String>> {
    let db = st.data();
    let conn = db.lock().unwrap();
    page(&st, views::import(&conn, "auto", "", None)?)
}

/// Uploads change data, so a form on another web site must not trigger one
/// (without sign-in there is no cookie that would prevent it).
pub(crate) fn from_other_site(h: &HeaderMap) -> bool {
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
        let db = st.data();
    let conn = db.lock().unwrap();
        return Ok((status, page(&st, views::import(&conn, &choice, &msg, None)?)?).into_response());
    }

    let key = auth::random_token();
    let up = Arc::new(Upload { name: file, data: data.map(|d| d.to_vec()).unwrap_or_default() });
    {
        let mut kept = st.uploads.lock().unwrap();
        let space = st.space();
        kept.push_front(Kept { space: space.clone(), key: key.clone(), file: up.clone() });
        let mut own = 0;
        kept.retain(|k| {
            own += (k.space == space) as usize;
            k.space != space || own <= KEEP_UPLOADS
        });
        kept.truncate(KEEP_UPLOADS_TOTAL);
    }
    let (db, u, wanted) = (st.data(), up.clone(), choice.clone());
    let result = tokio::task::spawn_blocking(move || import::start(&db, &u, &wanted)).await?;
    import_step(&st, &up, &key, &choice, result)
}

async fn import_assign(State(st): State<AppState>, headers: HeaderMap, Form(form): Form<Vec<(String, String)>>) -> Res<Response> {
    if from_other_site(&headers) {
        return Ok((StatusCode::FORBIDDEN, "import refused: the request came from another web site").into_response());
    }
    let key = form.iter().find(|(k, _)| k == "upload").map(|(_, v)| v.clone()).unwrap_or_default();
    let up = {
        let space = st.space();
        st.uploads.lock().unwrap().iter().find(|k| k.key == key && k.space == space).map(|k| k.file.clone())
    };
    let Some(up) = up else {
        let db = st.data();
    let conn = db.lock().unwrap();
        let p = views::import(&conn, "auto", "This file is no longer available. Please upload it again.", None)?;
        return Ok((StatusCode::GONE, page(&st, p)?).into_response());
    };
    let (db, u) = (st.data(), up.clone());
    let result = tokio::task::spawn_blocking(move || import::assign(&db, &u, &form)).await?;
    import_step(&st, &up, &key, "auto", result)
}

/// Page after an import step: result, assignment of the columns, or error.
fn import_step(st: &AppState, up: &Upload, key: &str, choice: &str, result: anyhow::Result<Step>) -> Res<Response> {
    let db = st.data();
    let conn = db.lock().unwrap();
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

/// A file to save, named after the device.
fn download(mime: &'static str, name: String, body: impl IntoResponse) -> Response {
    ([(header::CONTENT_TYPE, mime.to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""))], body).into_response()
}

#[derive(Deserialize)]
struct OverlayQuery {
    backend: String,
    #[serde(default)]
    format: String,
}

async fn api_overlay(State(db): State<Db>, Query(q): Query<OverlayQuery>) -> Res<Response> {
    let Some(o) = history::overlay(&db.lock().unwrap(), &q.backend)? else {
        return Ok((StatusCode::NOT_FOUND, "no signals for this device").into_response());
    };
    let name = format!("overlay-{}", views::slug(&q.backend));
    Ok(if q.format == "parquet" {
        download("application/vnd.apache.parquet", name + ".parquet", crate::signal::parquet(&o)?)
    } else {
        ([(header::CONTENT_TYPE, "application/json")], serde_json::to_string_pretty(&o)? + "\n").into_response()
    })
}

async fn api_receipt(State(db): State<Db>, Query(q): Query<ReceiptQuery>) -> Res<Response> {
    let b = q.backend.unwrap_or_default();
    Ok(match make_receipt(&db, &b, &Ask { run: q.run, baseline: q.baseline, qubits: q.qubits }).await? {
        None => (StatusCode::NOT_FOUND, "no measurements of this device").into_response(),
        Some(Err(e)) => (StatusCode::BAD_REQUEST, format!("{e:#}")).into_response(),
        Some(Ok(r)) => ([(header::CONTENT_TYPE, "application/json")], serde_json::to_string_pretty(&r)? + "\n").into_response(),
    })
}

async fn api_history(State(db): State<Db>, Query(q): Query<BackendQuery>) -> Res<Response> {
    let b = q.backend.unwrap_or_default();
    Ok(match history::load(&db.lock().unwrap(), &b)? {
        None => (StatusCode::NOT_FOUND, "no measurements of this device").into_response(),
        Some(h) => download("text/csv; charset=utf-8", history::file_name(&b), h.csv),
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
    async fn accounts_from_registration_to_removal() {
        let dir = tempfile::tempdir().unwrap();
        let (db, mails) = (dir.path().join("a.db"), dir.path().join("mails"));
        let start = |operator: &str, domains: Vec<String>, mail_password: bool| {
            let s = auth::SignUp { open: true, mailer: crate::mail::Mailer::folder(mails.clone()), public_url: "https://en.lab.org".into(), domains, mail_password };
            router(crate::db::open(&db).unwrap(), Some(Auth::new("op", operator).with_sign_up(Some(s))))
        };
        async fn send(app: &Router, method: &str, uri: &str, cookie: &str, body: &str) -> (StatusCode, HeaderMap, String) {
            let req = Request::builder()
                .method(method)
                .uri(uri)
                .header(header::COOKIE, cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("sec-fetch-site", if cookie == "foreign" { "cross-site" } else { "same-origin" })
                .header(header::HOST, "evil.example")
                .body(Body::from(body.to_string()))
                .unwrap();
            let res = app.clone().oneshot(req).await.unwrap();
            let (status, headers) = (res.status(), res.headers().clone());
            (status, headers, String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned())
        }
        let newest = || {
            let mut f: Vec<_> = std::fs::read_dir(&mails).unwrap().map(|f| f.unwrap().path()).filter(|f| f.extension().unwrap() == "html").collect();
            f.sort();
            std::fs::read_to_string(f.last().unwrap()).unwrap()
        };
        let token = |mail: &str| mail.split("confirm=").nth(1).map(|t| t[..64].to_string());
        let cookie = |h: &HeaderMap| h[header::SET_COOKIE].to_str().unwrap().split(';').next().unwrap().to_string();
        let app = start("op-secret", vec![], false);

        let (s, _, page) = send(&app, "GET", "/login", "", "").await;
        assert!(s == StatusCode::OK && page.contains("Login or") && page.contains("href=\"/register\""));
        assert!(send(&app, "GET", "/register", "", "").await.2.contains("Create Account"));
        // refused: address, password, other site
        for bad in ["email=ada&password=long-enough-1", "email=ada@lab.org&password=short", "email=ada@lab.org&password=Ada@lab.org"] {
            assert_eq!(send(&app, "POST", "/register", "", bad).await.0, StatusCode::BAD_REQUEST, "{bad}");
        }
        assert_eq!(send(&app, "POST", "/register", "foreign", "email=ada@lab.org&password=long-enough-1").await.0, StatusCode::FORBIDDEN);
        assert!(!mails.exists());

        let (s, _, page) = send(&app, "POST", "/register", "", "email=Ada%40Lab.org&password=long-enough-1").await;
        assert!(s == StatusCode::OK && page.contains("ada@lab.org"), "{page}");
        let mail = newest();
        assert!(mail.contains("ada@lab.org") && !mail.contains("long-enough-1") && !mail.contains("evil.example"));
        let confirm = token(&mail).unwrap();
        assert!(mail.contains(&format!("https://en.lab.org/login?confirm={confirm}")));

        // not without the link, not with a wrong one, and the link alone is not enough
        let login = |c: &str| format!("username=ada@lab.org&password=long-enough-1&next=%2Fevents&confirm={c}");
        assert!(send(&app, "POST", "/login", "", &login("")).await.2.contains("not active yet"));
        assert_eq!(send(&app, "POST", "/login", "", &login(&"0".repeat(64))).await.0, StatusCode::UNAUTHORIZED);
        let (_, _, page) = send(&app, "POST", "/login", "", &login(&confirm).replace("enough", "wrong")).await;
        assert!(page.contains("Wrong user name or password") && page.contains(&confirm), "the link stays usable");
        assert!(send(&app, "GET", &format!("/login?confirm={confirm}"), "", "").await.2.contains("activate your account"));
        assert!(!send(&app, "GET", "/login?confirm=%22%3E%3Cscript%3E", "", "").await.2.contains("\"><script>"));
        let (s, h, _) = send(&app, "POST", "/login", "", &login(&confirm)).await;
        assert_eq!((s, &h[header::LOCATION]), (StatusCode::SEE_OTHER, &"/events".parse().unwrap()));
        let set = h[header::SET_COOKIE].to_str().unwrap();
        assert!(set.contains("Max-Age=691200") && set.contains("HttpOnly") && set.contains("; Secure"), "{set}");
        let ada = cookie(&h);
        let (s, _, page) = send(&app, "GET", "/", &ada, "").await;
        assert!(s == StatusCode::OK && page.contains("Signed in as ada@lab.org"));
        // from now on without the link
        assert_eq!(send(&app, "POST", "/login", "", &login("")).await.0, StatusCode::SEE_OTHER);

        // registering again neither changes the account nor tells anybody
        let (s, _, page) = send(&app, "POST", "/register", "", "email=ada@lab.org&password=another-one-2").await;
        assert!(s == StatusCode::OK && !page.contains("already"));
        assert!(newest().contains("already have an account") && token(&newest()).is_none());
        assert_eq!(send(&app, "POST", "/login", "", "username=ada@lab.org&password=another-one-2").await.0, StatusCode::UNAUTHORIZED);
        // at most three mails per hour to one address
        assert_eq!(send(&app, "POST", "/register", "", "email=ada@lab.org&password=another-one-2").await.0, StatusCode::OK);
        assert_eq!(send(&app, "POST", "/register", "", "email=ada@lab.org&password=another-one-2").await.0, StatusCode::TOO_MANY_REQUESTS);

        let (_, h, _) = send(&app, "POST", "/login", "", "username=op&password=op-secret").await;
        let op = cookie(&h);
        // neither password nor tokens are in the database
        let conn = crate::db::open(&db).unwrap();
        let all: String = conn.query_row("SELECT group_concat(password_hash || confirm_hash) || (SELECT group_concat(token_hash) FROM sessions) FROM users", [], |r| r.get(0)).unwrap();
        assert!(all.contains("$argon2id$") && !all.contains("long-enough") && !all.contains(&confirm) && !all.contains(ada.split('=').nth(1).unwrap()));

        // after a restart the sessions go on; the operator's ends with the password
        let app = start("op-secret", vec![], false);
        for c in [&ada, &op] {
            assert_eq!(send(&app, "GET", "/", c, "").await.0, StatusCode::OK);
        }
        let app = start("new-secret", vec!["lab.org".into()], true);
        assert_eq!(send(&app, "GET", "/", &op, "").await.0, StatusCode::SEE_OTHER);
        assert_eq!(send(&app, "GET", "/", &ada, "").await.0, StatusCode::OK);

        // limited domains, and the password in the mail on request (escaped)
        for bad in ["eve@other.org", "eve@notlab.org", "eve@lab.org.evil.com"] {
            assert_eq!(send(&app, "POST", "/register", "", &format!("email={bad}&password=long-enough-1")).await.0, StatusCode::BAD_REQUEST, "{bad}");
        }
        assert_eq!(send(&app, "POST", "/register", "", "email=bob@lab.org&password=%3Cb%3Elong-enough").await.0, StatusCode::OK);
        assert!(newest().contains("long-enough") && !newest().contains("<b>long"));
        // expired link
        conn.execute("UPDATE users SET confirm_until = 1 WHERE email = 'bob@lab.org'", []).unwrap();
        let body = format!("username=bob@lab.org&password=%3Cb%3Elong-enough&confirm={}", token(&newest()).unwrap());
        assert!(send(&app, "POST", "/login", "", &body).await.2.contains("not active yet"));

        // expired session, removed account, sign-out
        conn.execute("UPDATE sessions SET expires_at = 1", []).unwrap();
        assert_eq!(send(&app, "GET", "/", &ada, "").await.0, StatusCode::SEE_OTHER);
        let ada = cookie(&send(&app, "POST", "/login", "", &login("")).await.1);
        assert!(auth::remove_user(&conn, "ADA@lab.org").unwrap().is_some() && auth::remove_user(&conn, "ada@lab.org").is_err());
        assert_eq!(send(&app, "GET", "/", &ada, "").await.0, StatusCode::SEE_OTHER);
        assert_eq!(auth::users(&conn).unwrap().len(), 1);
    }

    struct Site {
        app: Router,
        dir: tempfile::TempDir,
    }

    impl Site {
        fn new(open: bool) -> Site {
            let dir = tempfile::tempdir().unwrap();
            let s = Site { app: Router::new(), dir };
            s.start(open)
        }

        fn start(mut self, open: bool) -> Site {
            let s = auth::SignUp { open, mailer: crate::mail::Mailer::folder(self.dir.path().join("mails")), public_url: "http://x.org".into(), domains: vec![], mail_password: false };
            self.app = router(self.conn(), Some(Auth::new("op", "op-secret").with_sign_up(Some(s))));
            self
        }

        fn conn(&self) -> Connection {
            crate::db::open(&self.dir.path().join("main.db")).unwrap()
        }

        async fn send(&self, method: &str, uri: &str, cookie: &str, kind: &str, body: String) -> (StatusCode, HeaderMap, String) {
            let req = Request::builder().method(method).uri(uri).header(header::COOKIE, cookie).header(header::CONTENT_TYPE, kind).body(Body::from(body)).unwrap();
            let res = self.app.clone().oneshot(req).await.unwrap();
            let (status, headers) = (res.status(), res.headers().clone());
            (status, headers, String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned())
        }

        async fn get(&self, uri: &str, cookie: &str) -> (StatusCode, String) {
            let r = self.send("GET", uri, cookie, "text/plain", String::new()).await;
            (r.0, r.2)
        }

        async fn post(&self, uri: &str, cookie: &str, body: &str) -> (StatusCode, HeaderMap, String) {
            self.send("POST", uri, cookie, "application/x-www-form-urlencoded", body.into()).await
        }

        /// Token in the newest mail; waits for the number of mails.
        async fn token(&self, mails: usize, name: &str) -> String {
            for _ in 0..200 {
                let mut f: Vec<_> = std::fs::read_dir(self.dir.path().join("mails"))
                    .map(|d| d.map(|f| f.unwrap().path()).filter(|f| f.extension().unwrap() == "html").collect())
                    .unwrap_or_default();
                f.sort();
                if f.len() == mails {
                    let text = std::fs::read_to_string(&f[mails - 1]).unwrap();
                    if let Some(t) = text.split(&format!("{name}=")).nth(1) {
                        return t[..64].to_string();
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            panic!("no mail number {mails} with {name}");
        }

        /// Signs in; the cookie, or `None`.
        async fn login(&self, user: &str, password: &str, confirm: &str) -> Option<String> {
            let (_, h, _) = self.post("/login", "", &format!("username={user}&password={password}&confirm={confirm}")).await;
            h.get(header::SET_COOKIE).map(|c| c.to_str().unwrap().split(';').next().unwrap().to_string())
        }

        async fn account(&self, email: &str, mails: usize) -> String {
            self.post("/register", "", &format!("email={email}&password=long-enough-1")).await;
            let t = self.token(mails, "confirm").await;
            self.login(email, "long-enough-1", &t).await.unwrap()
        }

        async fn upload(&self, cookie: &str, device: &str) -> (StatusCode, String) {
            let mut csv = "backend,calibrated_at,qubit,param,value\n".to_string();
            for d in 0..40 {
                csv += &format!("{device},2026-{:02}-{:02},0,t1,0.000{}\n", 1 + d / 28, 1 + d % 28, 100 + d * 7 % 11);
            }
            let body = format!("--XX\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.csv\"\r\n\r\n{csv}\r\n--XX--\r\n");
            let r = self.send("POST", "/import", cookie, "multipart/form-data; boundary=XX", body).await;
            (r.0, r.2)
        }
    }

    #[tokio::test]
    async fn signals_and_receipts_in_the_app() {
        use crate::{analysis::Settings, audit::Source, signal};
        use emmy_noether_signal::{Overlay, RunVerdict};
        let site = Site::new(true);
        let c = site.login("op", "op-secret", "").await.unwrap();
        // without measurements (imported with an older version): a hint instead of an error
        let (s, page) = (site.upload(&c, "dev_a").await.0, site.get("/signals", &c).await.1);
        assert!(s == StatusCode::OK && page.contains("Qubits by risk") && page.contains("a compiler would use the latest snapshot now"), "{page}");
        let o: Overlay = serde_json::from_str(&site.get("/api/overlay?backend=dev_a", &c).await.1).unwrap();
        assert_eq!(o.device, "dev_a");

        // the downloads are enough to confirm the receipt
        let csv = site.get("/api/history?backend=dev_a", &c).await.1;
        assert_eq!(o.source_sha256, crate::hash::sha256_hex(csv.as_bytes()));
        let text = site.get("/api/receipt?backend=dev_a", &c).await.1;
        let r: Receipt = serde_json::from_str(&text).unwrap();
        let source = Source { name: "folder/other.csv".into(), sha256: crate::hash::sha256_hex(csv.as_bytes()), ..Default::default() };
        let p = Profile::builtin(&r.profile).unwrap();
        let records = import::parse_file(csv.as_bytes()).unwrap();
        assert_eq!(signal::verify_receipt(&r, &records, &source, &p, &Settings::default(), &[]).unwrap(), Vec::<String>::new());
        assert_eq!(r.check.run - r.check.baseline, chrono::Duration::days(14));

        // the download of the page is the receipt that the page shows
        let (s, page) = site.get("/receipt?backend=dev_a&qubits=Q0", &c).await;
        assert!(s == StatusCode::OK && page.contains("name=\"qubits\"") && page.contains(r.check.verdict.name()));
        let href = page.split("href=\"/api/receipt").nth(1).unwrap().split('"').next().unwrap().replace("&amp;", "&").replace("&#38;", "&");
        let again: Receipt = serde_json::from_str(&site.get(&format!("/api/receipt{href}"), &c).await.1).unwrap();
        assert_eq!(again.used_qubits, [0]);
        assert!(page.contains(&again.result_sha256), "{href}");

        // outside of the data: no answer; nonsense: a message, not an error page
        let r: Receipt = serde_json::from_str(&site.get("/api/receipt?backend=dev_a&run=2031-01-01", &c).await.1).unwrap();
        assert_eq!(r.check.verdict, RunVerdict::Unknown);
        for q in ["run=yesterday", "qubits=%3Cb%3E", "run=2020-01-01&baseline=2030-01-01", "run=%C3%A4%C3%A4%C3%A4%C3%A4%C3%A4%C3%A4"] {
            let (s, page) = site.get(&format!("/receipt?backend=dev_a&{q}"), &c).await;
            assert!(s == StatusCode::OK && page.contains("login-error") && !page.contains("<b>\'"), "{q}: {s}");
            assert_eq!(site.get(&format!("/api/receipt?backend=dev_a&{q}"), &c).await.0, StatusCode::BAD_REQUEST, "{q}");
        }
    }

    #[tokio::test]
    async fn accounts_see_only_their_own_data() {
        let site = Site::new(true);
        let op = site.login("op", "op-secret", "").await.unwrap();
        let (ada, bob) = (site.account("ada@a.org", 1).await, site.account("bob@b.org", 2).await);
        let all = [(&op, "dev_op"), (&ada, "dev_ada"), (&bob, "dev_bob")];
        let mut keys = Vec::new();
        for (c, device) in all {
            let (s, page) = site.upload(c, device).await;
            assert_eq!(s, StatusCode::OK, "{page}");
            keys.push(page.split("name=\"upload\" value=\"").nth(1).unwrap()[..64].to_string());
        }
        for (i, (c, own)) in all.iter().enumerate() {
            for (j, (_, other)) in all.iter().enumerate() {
                // every page and every address that returns data
                for uri in ["/", "/events", "/audit", "/signals", "/receipt", "/import"] {
                    for uri in [uri.to_string(), format!("{uri}?backend={other}")] {
                        let (s, page) = site.get(&uri, c).await;
                        assert_eq!(s, StatusCode::OK);
                        // the address asked for may be repeated nowhere but in one's own data
                        assert_eq!(page.contains(other), i == j, "{own}: {uri}");
                    }
                }
                let yes = |s: StatusCode| s == StatusCode::OK;
                assert_eq!(yes(site.get(&format!("/qubit/{other}/0"), c).await.0), i == j);
                for api in ["audit", "overlay", "receipt", "history"] {
                    let (s, text) = site.get(&format!("/api/{api}?backend={other}"), c).await;
                    assert_eq!((yes(s), text.contains(other)), (i == j, i == j), "{own}: {api} of {other}");
                }
                assert_eq!(yes(site.get(&format!("/api/overlay?backend={other}&format=parquet"), c).await.0), i == j);
                let n = |t: String, key: &str| serde_json::from_str::<serde_json::Value>(&t).map(|v| if key.is_empty() { v.as_array().unwrap().len() } else { v[key].as_array().unwrap().len() }).unwrap_or(0);
                assert_eq!(n(site.get(&format!("/api/heatmap?backend={other}&param=t1"), c).await.1, "cells") > 0, i == j);
                assert_eq!(n(site.get(&format!("/api/qubit/{other}/0"), c).await.1, "") > 0, i == j);
                // files waiting for an assignment
                let s = site.post("/import/assign", c, &format!("upload={}&layout=long", keys[j])).await.0;
                assert_eq!(s == StatusCode::GONE, i != j, "{own}: upload of {other}");
            }
        }
        // the same device name in two accounts: nothing is overwritten
        site.upload(&bob, "dev_ada").await;
        let rows = |space: &str| -> i64 {
            let f = auth::space_file(&auth::space_folder(&site.conn()), space).unwrap();
            crate::db::open(&f).unwrap().query_row("SELECT COUNT(*) FROM imports", [], |r| r.get(0)).unwrap()
        };
        let users = auth::users(&site.conn()).unwrap();
        assert_eq!((rows(&users[0].space), rows(&users[1].space)), (1, 2));

        // colleagues: shared on request, for running sessions as well
        let old = auth::share(&site.conn(), "bob@b.org", "ada@a.org").unwrap();
        assert_eq!(old.as_deref(), Some(users[1].space.as_str()));
        let page = site.get("/", &bob).await.1;
        assert!(page.contains("dev_ada") && !page.contains("dev_bob") && page.contains("Signed in as bob@b.org"));
        assert!(auth::remove_user(&site.conn(), "bob@b.org").unwrap().is_none(), "ada still uses the data");

        // a new account with the address of a removed one starts empty
        assert!(auth::remove_user(&site.conn(), "ada@a.org").unwrap().is_some());
        let ada = site.account("ada@a.org", 3).await;
        assert!(site.get("/", &ada).await.1.contains("No data yet"));
        // a damaged entry leads to no data, and to no file elsewhere
        site.conn().execute("UPDATE users SET space = '../main'", []).unwrap();
        assert_eq!(site.get("/", &ada).await.0, StatusCode::INTERNAL_SERVER_ERROR);
        // an account named like the operator does not become the operator
        site.conn().execute("UPDATE users SET email = 'op', space = ?1", ["a".repeat(32)]).unwrap();
        let c = site.login("op", "long-enough-1", "").await.unwrap();
        assert!(site.get("/", &c).await.1.contains("No data yet"));
        assert!(site.get("/", &op).await.1.contains("dev_op"));
    }

    #[tokio::test]
    async fn new_password_by_mail() {
        let site = Site::new(true);
        let ada = site.account("ada@a.org", 1).await;
        site.upload(&ada, "dev_ada").await;
        assert!(site.get("/login", "").await.1.contains("href=\"/forgot\""));
        assert_eq!(site.post("/forgot", "", "email=ada").await.0, StatusCode::BAD_REQUEST);

        // same answer with and without an account, a mail only with one
        let a = site.post("/forgot", "", "email=eve@a.org").await;
        let b = site.post("/forgot", "", "email=Ada@a.org").await;
        assert_eq!((a.0, a.2.replace("eve@", "ada@")), (b.0, b.2));
        let old = site.token(2, "token").await;
        site.post("/forgot", "", "email=ada@a.org").await;
        let token = site.token(3, "token").await;

        // only the newest link works, and asking changes nothing yet
        assert_eq!(site.get(&format!("/reset?token={old}"), "").await.0, StatusCode::GONE);
        for bad in ["", "?token=", "?token=0", &format!("?token={}", "0".repeat(64))] {
            assert_eq!(site.get(&format!("/reset{bad}"), "").await.0, StatusCode::GONE, "{bad}");
        }
        assert_eq!(site.get("/", &ada).await.0, StatusCode::OK);
        assert!(site.login("ada@a.org", "long-enough-1", "").await.is_some());
        let (s, page) = site.get(&format!("/reset?token={token}"), "").await;
        assert!(s == StatusCode::OK && page.contains("ada@a.org") && page.contains("new-password"));
        // the links of registration and of a new password are not interchangeable
        assert!(site.login("ada@a.org", "wrong-password", &token).await.is_none());

        assert_eq!(site.post("/reset", "", &format!("token={token}&password=short")).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(site.post("/reset", "", &format!("token={old}&password=brand-new-pass")).await.0, StatusCode::GONE);
        let (s, h, _) = site.post("/reset", "", &format!("token={token}&password=brand-new-pass")).await;
        assert_eq!((s, &h[header::LOCATION]), (StatusCode::SEE_OTHER, &"/login?changed=1".parse().unwrap()));
        // used up; all sessions ended; only the new password works; the data are still there
        assert_eq!(site.post("/reset", "", &format!("token={token}&password=brand-new-pass2")).await.0, StatusCode::GONE);
        assert_eq!(site.get("/", &ada).await.0, StatusCode::SEE_OTHER);
        assert!(site.login("ada@a.org", "long-enough-1", "").await.is_none());
        let ada = site.login("ada@a.org", "brand-new-pass", "").await.unwrap();
        assert!(site.get("/", &ada).await.1.contains("dev_ada"));

        // expired
        site.conn().execute("UPDATE users SET reset_hash = ?1, reset_until = 1", [crate::hash::sha256_hex(token.as_bytes())]).unwrap();
        assert_eq!(site.post("/reset", "", &format!("token={token}&password=brand-new-pass3")).await.0, StatusCode::GONE);
        // registration closed: no new accounts, but new passwords
        let site = site.start(false);
        let page = site.get("/login", "").await.1;
        assert!(page.contains("/forgot") && !page.contains("/register"));
        assert_eq!(site.post("/register", "", "email=eve@a.org&password=long-enough-1").await.0, StatusCode::SEE_OTHER);
        assert_eq!(auth::users(&site.conn()).unwrap().len(), 1);
    }

    /// Accounts of the first version had neither own data nor the columns for a new password.
    #[tokio::test]
    async fn older_accounts_are_kept() {
        let site = Site::new(true);
        let ada = site.account("ada@a.org", 1).await;
        site.conn().execute_batch("ALTER TABLE users DROP COLUMN space; ALTER TABLE users DROP COLUMN reset_hash; ALTER TABLE users DROP COLUMN reset_until").unwrap();
        let op = Site::login(&site, "op", "op-secret", "").await.unwrap();
        site.upload(&op, "dev_op").await;
        let site = site.start(true);
        let page = site.get("/", &ada).await.1;
        assert!(page.contains("No data yet") && page.contains("Signed in as ada@a.org"));
    }

    #[tokio::test]
    async fn no_registration_without_settings() {
        let app = router(demo_db(), Some(Auth::new("op", "secret")));
        assert!(!get(app.clone(), "/login").await.1.contains("/register"));
        assert_eq!(get(app, "/register").await.0, StatusCode::SEE_OTHER);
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
