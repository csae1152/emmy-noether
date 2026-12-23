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

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
        0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
        0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
        0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
        0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
        0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] =
        [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[4 * i..4 * i + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(v[i]);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(sha256_hex(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let long = vec![b'a'; 1000];
        assert_eq!(sha256_hex(&long), "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3");
    }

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
