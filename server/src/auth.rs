//! Sign-in for the web server: one user name and password (set on the command
//! line or via environment variables), random session tokens in an HttpOnly
//! cookie, sessions kept in memory (a restart signs everybody out).
//!
//! The static export has no server, so it can only offer a client-side gate
//! (see `static/gate.js`); that keeps casual visitors out but is not access
//! control – everything in a static site can be downloaded directly.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use askama::Template;
use axum::extract::{Form, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::hash::sha256_hex;
use crate::views::{Links, LoginPage};

pub const DEFAULT_USER: &str = "emmynoether";
pub const DEFAULT_PASSWORD: &str = "emmynoether";
const COOKIE: &str = "en_session";
const SESSION_TTL: Duration = Duration::from_secs(12 * 3600);

#[derive(Clone)]
pub struct Auth {
    user: String,
    password: String,
    sessions: Arc<Mutex<HashMap<String, Instant>>>,
}

impl Auth {
    pub fn new(user: &str, password: &str) -> Auth {
        Auth { user: user.into(), password: password.into(), sessions: Arc::default() }
    }

    pub fn uses_defaults(&self) -> bool {
        self.user == DEFAULT_USER && self.password == DEFAULT_PASSWORD
    }

    fn check(&self, user: &str, password: &str) -> bool {
        // evaluate both comparisons, no early exit
        let a = ct_eq(user.as_bytes(), self.user.as_bytes());
        let b = ct_eq(password.as_bytes(), self.password.as_bytes());
        a & b
    }

    fn open_session(&self) -> String {
        let token = random_token();
        let mut s = self.sessions.lock().unwrap();
        let now = Instant::now();
        s.retain(|_, t| now.duration_since(*t) < SESSION_TTL);
        s.insert(token.clone(), now);
        token
    }

    fn valid(&self, headers: &HeaderMap) -> bool {
        let Some(token) = session_cookie(headers) else { return false };
        let s = self.sessions.lock().unwrap();
        s.get(token).is_some_and(|t| t.elapsed() < SESSION_TTL)
    }

    fn close_session(&self, headers: &HeaderMap) {
        if let Some(token) = session_cookie(headers) {
            self.sessions.lock().unwrap().remove(token);
        }
    }
}

pub fn random_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("no OS random source");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u8 | ((a.len() ^ b.len()) >> 8) as u8;
    for i in 0..a.len().max(b.len()) {
        diff |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0xff);
    }
    diff == 0
}

fn session_cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v)
}

/// Only same-site paths are accepted as redirect targets after sign-in.
fn safe_next(next: Option<&str>) -> String {
    match next {
        Some(n) if n.starts_with('/') && !n.starts_with("//") && !n.contains('\\') => n.to_string(),
        _ => "/".to_string(),
    }
}

/// Middleware: everything except the sign-in page and the assets needs a session.
pub async fn require_login(State(auth): State<Auth>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if path == "/login" || path == "/health" || path.starts_with("/static/") || auth.valid(req.headers()) {
        return next.run(req).await;
    }
    if path.starts_with("/api/") {
        return (StatusCode::UNAUTHORIZED, "sign in first").into_response();
    }
    let target = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/");
    let q: String = url_encode(target);
    Redirect::to(&format!("/login?next={q}")).into_response()
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[derive(Deserialize)]
pub struct NextQuery {
    next: Option<String>,
}

#[derive(Deserialize)]
pub struct LoginForm {
    username: String,
    password: String,
    next: Option<String>,
}

fn login_page(next: &str, error: &str, username: &str) -> Response {
    let page = LoginPage::new(Links::Server, next, error, username, "");
    match page.render() {
        Ok(html) => Html(html).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn login_form(State(auth): State<Auth>, headers: HeaderMap, Query(q): Query<NextQuery>) -> Response {
    let next = safe_next(q.next.as_deref());
    if auth.valid(&headers) {
        return Redirect::to(&next).into_response();
    }
    login_page(&next, "", "")
}

pub async fn login_submit(State(auth): State<Auth>, Form(f): Form<LoginForm>) -> Response {
    let next = safe_next(f.next.as_deref());
    if !auth.check(f.username.trim(), &f.password) {
        // slow down guessing
        tokio::time::sleep(Duration::from_millis(400)).await;
        let mut res = login_page(&next, "Wrong user name or password.", f.username.trim());
        *res.status_mut() = StatusCode::UNAUTHORIZED;
        return res;
    }
    let token = auth.open_session();
    let cookie = format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}", SESSION_TTL.as_secs());
    ([(header::SET_COOKIE, cookie)], Redirect::to(&next)).into_response()
}

pub async fn logout(State(auth): State<Auth>, headers: HeaderMap) -> Response {
    auth.close_session(&headers);
    let cookie = format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0");
    ([(header::SET_COOKIE, cookie)], Redirect::to("/login")).into_response()
}

/// SHA-256 of "user:password", hex – what the static gate compares against.
pub fn static_token(user: &str, password: &str) -> String {
    sha256_hex(format!("{user}:{password}").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_and_redirect_targets() {
        let a = Auth::new("emmynoether", "emmynoether");
        assert!(a.check("emmynoether", "emmynoether"));
        assert!(!a.check("emmynoether", "emmynoethe"));
        assert!(!a.check("emmynoether", "emmynoether "));
        assert!(!a.check("", ""));
        assert_eq!(safe_next(Some("/qubit/x/3")), "/qubit/x/3");
        assert_eq!(safe_next(Some("//evil.example")), "/");
        assert_eq!(safe_next(Some("https://evil.example")), "/");
        assert_eq!(safe_next(None), "/");
    }
}
