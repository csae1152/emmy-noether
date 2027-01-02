//! Sign-in and accounts.
//!
//! The operator's account comes from the command line or the environment.
//! Further accounts are created on the page /register and stored in the
//! database: address, Argon2 hash of the password, and whether the address has
//! been confirmed with the link from the mail. Every account has its own data:
//! a separate database file, chosen here for each request and nowhere else.
//! Several accounts can share one (`emmy-noether users share`). The operator
//! works on the main database. Sessions are random tokens in an
//! HttpOnly cookie, valid for eight days; the database holds only their hash,
//! so they survive a restart.
//!
//! The static export has no server, so it can only offer a client-side gate
//! (see `static/gate.js`); that keeps casual visitors out but is not access
//! control – everything in a static site can be downloaded directly.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use askama::Template;
use axum::extract::{Form, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Redirect, Response};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;

use crate::hash::sha256_hex;
use crate::mail::{normalise, Content, Mailer};
use crate::views::{Links, LoginPage, PasswordPage, RegisterPage};
use crate::web::Db;

pub const DEFAULT_USER: &str = "emmynoether";
pub const DEFAULT_PASSWORD: &str = "emmynoether";
const COOKIE: &str = "en_session";
const SESSION_SECONDS: i64 = 8 * 24 * 3600;
/// Time to open the link in the mail.
const CONFIRM_SECONDS: i64 = 3 * 24 * 3600;
/// Time to open the link to set a new password.
const RESET_SECONDS: i64 = 3600;
const PASSWORD_MIN: usize = 10;
const PASSWORD_MAX: usize = 128;
/// Mails per hour: to one address, and altogether.
const MAILS_PER_ADDRESS: usize = 3;
const MAILS_TOTAL: usize = 60;

tokio::task_local! {
    /// Who is signed in, while a request is being answered.
    static CURRENT: Current;
}

/// Account of a request and the data it may see.
#[derive(Clone)]
pub struct Current {
    pub user: String,
    /// Data of the account; empty for the operator.
    pub space: String,
    pub db: Db,
}

/// `None` without a session.
pub fn current() -> Option<Current> {
    CURRENT.try_with(|c| c.clone()).ok()
}

/// Settings for accounts that visitors create themselves.
#[derive(Clone)]
pub struct SignUp {
    /// `false`: no new accounts, but the existing ones can reset their password.
    pub open: bool,
    pub mailer: Mailer,
    /// Address of this installation for the link in the mail, without a slash
    /// at the end. Not taken from the request: a visitor could forge it.
    pub public_url: String,
    /// Accepted domains; empty: all.
    pub domains: Vec<String>,
    /// Put the password into the mail.
    pub mail_password: bool,
}

#[derive(Clone)]
pub struct Auth {
    user: String,
    password: String,
    sign_up: Option<SignUp>,
    /// Main database: accounts, sessions and the data of the operator.
    db: Db,
    /// Folder of the databases of the accounts, and those in use.
    folder: PathBuf,
    spaces: Arc<Mutex<HashMap<String, Db>>>,
    mails: Arc<Mutex<VecDeque<(Instant, String)>>>,
}

pub struct User {
    pub email: String,
    pub created_at: i64,
    pub confirmed: bool,
    pub space: String,
}

/// Tables of the accounts. Kept apart from the calibration data, which are
/// rebuilt when their format changes.
pub fn create_tables(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS users (
            email TEXT PRIMARY KEY, password_hash TEXT NOT NULL, created_at INTEGER NOT NULL,
            confirmed INTEGER NOT NULL DEFAULT 0, confirm_hash TEXT NOT NULL, confirm_until INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS sessions (
            token_hash TEXT PRIMARY KEY, user TEXT NOT NULL, expires_at INTEGER NOT NULL);",
    )?;
    // added later
    for column in ["space", "reset_hash"] {
        if !conn.prepare("SELECT 1 FROM pragma_table_info('users') WHERE name = ?1")?.exists([column])? {
            conn.execute_batch(&format!("ALTER TABLE users ADD COLUMN {column} TEXT NOT NULL DEFAULT ''"))?;
        }
    }
    if !conn.prepare("SELECT 1 FROM pragma_table_info('users') WHERE name = 'reset_until'")?.exists([])? {
        conn.execute_batch("ALTER TABLE users ADD COLUMN reset_until INTEGER NOT NULL DEFAULT 0")?;
    }
    conn.execute("UPDATE users SET space = lower(hex(randomblob(16))) WHERE space = ''", [])?;
    Ok(())
}

/// Folder of the databases of the accounts, next to the main one.
pub fn space_folder(conn: &Connection) -> PathBuf {
    let db = Path::new(conn.path().unwrap_or_default());
    let mut name = db.file_stem().unwrap_or_default().to_os_string();
    name.push("-accounts");
    db.with_file_name(name)
}

/// Database of an account. The name comes from our own table, but it becomes
/// part of a path, so only what we generate is accepted.
pub fn space_file(folder: &Path, space: &str) -> Result<PathBuf> {
    if space.len() != 32 || !space.bytes().all(|b| b.is_ascii_hexdigit()) {
        anyhow::bail!("invalid data name of an account");
    }
    Ok(folder.join(format!("{space}.db")))
}

pub fn users(conn: &Connection) -> Result<Vec<User>> {
    create_tables(conn)?;
    let mut q = conn.prepare("SELECT email, created_at, confirmed, space FROM users ORDER BY email")?;
    let rows = q.query_map([], |r| Ok(User { email: r.get(0)?, created_at: r.get(1)?, confirmed: r.get(2)?, space: r.get(3)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn space_of(conn: &Connection, email: &str) -> Result<String> {
    create_tables(conn)?;
    let space = conn.query_row("SELECT space FROM users WHERE email = ?1", [email], |r| r.get(0)).optional()?;
    space.ok_or_else(|| anyhow::anyhow!("no account for {email}"))
}

fn is_used(conn: &Connection, space: &str) -> Result<bool> {
    Ok(conn.prepare("SELECT 1 FROM users WHERE space = ?1")?.exists([space])?)
}

/// Deletes an account and signs it out. Returns its data if nobody else uses them.
pub fn remove_user(conn: &Connection, email: &str) -> Result<Option<String>> {
    let email = email.trim().to_lowercase();
    let space = space_of(conn, &email)?;
    conn.execute("DELETE FROM sessions WHERE user = ?1", [&email])?;
    conn.execute("DELETE FROM users WHERE email = ?1", [&email])?;
    Ok((!is_used(conn, &space)?).then_some(space))
}

/// Lets an account work with the data of another one. Returns its former data
/// if nobody uses them any more.
pub fn share(conn: &Connection, email: &str, with: &str) -> Result<Option<String>> {
    let (email, with) = (email.trim().to_lowercase(), with.trim().to_lowercase());
    let (old, new) = (space_of(conn, &email)?, space_of(conn, &with)?);
    conn.execute("UPDATE users SET space = ?2 WHERE email = ?1", [&email, &new])?;
    Ok((!is_used(conn, &old)?).then_some(old))
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn hash_password(password: &str) -> Result<String> {
    let mut salt = [0u8; 16];
    getrandom::getrandom(&mut salt).expect("no OS random source");
    let e = |e| anyhow::anyhow!("cannot hash the password: {e}");
    let salt = SaltString::encode_b64(&salt).map_err(e)?;
    Ok(Argon2::default().hash_password(password.as_bytes(), &salt).map_err(e)?.to_string())
}

fn password_matches(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok())
}

/// Result of a sign-in.
#[derive(Debug, PartialEq)]
enum SignIn {
    Operator,
    Account(String),
    Wrong,
    /// Right password, but the link in the mail has not been opened.
    Unconfirmed,
}

impl Auth {
    pub fn new(user: &str, password: &str) -> Auth {
        let db = Connection::open_in_memory().expect("database in memory");
        Auth { user: user.into(), password: password.into(), sign_up: None, db: Arc::new(Mutex::new(db)), folder: PathBuf::new(), spaces: Arc::default(), mails: Arc::default() }
    }

    pub fn with_sign_up(mut self, s: Option<SignUp>) -> Auth {
        self.sign_up = s;
        self
    }

    /// Keeps accounts and sessions in this database, and the data of the
    /// accounts in a folder next to it.
    pub fn attach(&mut self, db: Db) -> Result<()> {
        {
            let conn = db.lock().unwrap();
            create_tables(&conn)?;
            self.folder = space_folder(&conn);
        }
        self.db = db;
        Ok(())
    }

    /// Database of an account, opened (and created) on first use.
    fn space(&self, space: &str) -> Result<Db> {
        let mut all = self.spaces.lock().unwrap();
        if let Some(db) = all.get(space) {
            return Ok(db.clone());
        }
        let file = space_file(&self.folder, space)?;
        std::fs::create_dir_all(&self.folder)?;
        let db = Arc::new(Mutex::new(crate::db::open(&file)?));
        all.insert(space.into(), db.clone());
        Ok(db)
    }

    pub fn uses_defaults(&self) -> bool {
        self.user == DEFAULT_USER && self.password == DEFAULT_PASSWORD
    }

    fn is_operator(&self, user: &str, password: &str) -> bool {
        // evaluate both comparisons, no early exit
        let a = ct_eq(user.as_bytes(), self.user.as_bytes());
        let b = ct_eq(password.as_bytes(), self.password.as_bytes());
        a & b
    }

    /// Slow on purpose (Argon2): not on the thread that serves requests.
    fn sign_in(&self, user: &str, password: &str, confirm: &str) -> Result<SignIn> {
        if self.is_operator(user, password) {
            return Ok(SignIn::Operator);
        }
        let email = user.to_lowercase();
        let row: Option<(String, bool, String, i64)> = self
            .db
            .lock()
            .unwrap()
            .query_row("SELECT password_hash, confirmed, confirm_hash, confirm_until FROM users WHERE email = ?1", [&email], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?;
        let Some((hash, confirmed, confirm_hash, until)) = row else {
            // as slow as for an existing account
            hash_password(password)?;
            return Ok(SignIn::Wrong);
        };
        if password.len() > PASSWORD_MAX || !password_matches(password, &hash) {
            return Ok(SignIn::Wrong);
        }
        if !confirmed {
            if confirm.is_empty() || until < now() || !ct_eq(sha256_hex(confirm.as_bytes()).as_bytes(), confirm_hash.as_bytes()) {
                return Ok(SignIn::Unconfirmed);
            }
            self.db.lock().unwrap().execute("UPDATE users SET confirmed = 1 WHERE email = ?1 AND confirm_hash = ?2", [&email, &confirm_hash])?;
        }
        Ok(SignIn::Account(email))
    }

    /// Hash under which a session is stored. The operator's depends on the
    /// password, so that a new password ends the old sessions.
    fn session_key(&self, token: &str, operator: bool) -> String {
        if operator { sha256_hex(format!("{token}:{}:{}", self.user, self.password).as_bytes()) } else { sha256_hex(token.as_bytes()) }
    }

    fn open_session(&self, user: &str, operator: bool) -> Result<String> {
        let token = random_token();
        let db = self.db.lock().unwrap();
        db.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now()])?;
        let key = self.session_key(&token, operator);
        db.execute("INSERT INTO sessions (token_hash, user, expires_at) VALUES (?1, ?2, ?3)", params![key, user, now() + SESSION_SECONDS])?;
        Ok(token)
    }

    /// Account of a valid session, with its data.
    fn session(&self, headers: &HeaderMap) -> Result<Option<Current>> {
        let Some(token) = session_cookie(headers) else { return Ok(None) };
        let (operator, account) = {
            let db = self.db.lock().unwrap();
            let operator = db
                .prepare("SELECT 1 FROM sessions WHERE token_hash = ?1 AND expires_at > ?2")?
                .exists(params![self.session_key(token, true), now()])?;
            let account: Option<(String, String)> = db
                .query_row(
                    "SELECT u.email, u.space FROM sessions s JOIN users u ON u.email = s.user WHERE s.token_hash = ?1 AND s.expires_at > ?2",
                    params![self.session_key(token, false), now()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            (operator, account)
        };
        if operator {
            return Ok(Some(Current { user: self.user.clone(), space: String::new(), db: self.db.clone() }));
        }
        account.map(|(user, space)| Ok(Current { db: self.space(&space)?, user, space })).transpose()
    }

    fn close_session(&self, headers: &HeaderMap) {
        if let Some(t) = session_cookie(headers) {
            let keys = [self.session_key(t, false), self.session_key(t, true)];
            let _ = self.db.lock().unwrap().execute("DELETE FROM sessions WHERE token_hash IN (?1, ?2)", keys);
        }
    }

    /// Counts a mail; `false`: too many in the last hour.
    fn may_mail(&self, email: &str) -> bool {
        let mut m = self.mails.lock().unwrap();
        while m.front().is_some_and(|x| x.0.elapsed() > Duration::from_secs(3600)) {
            m.pop_front();
        }
        let ok = m.len() < MAILS_TOTAL && m.iter().filter(|x| x.1 == email).count() < MAILS_PER_ADDRESS;
        if ok {
            m.push_back((Instant::now(), email.into()));
        }
        ok
    }

    /// Creates an account that waits for confirmation, or renews one that
    /// still does. Returns the mail to send. An existing account is left
    /// alone; only its owner learns of it, by mail.
    fn register(&self, s: &SignUp, email: &str, password: &str) -> Result<Content> {
        let hash = hash_password(password)?;
        let token = random_token();
        let changed = self.db.lock().unwrap().execute(
            "INSERT INTO users (email, password_hash, created_at, confirmed, confirm_hash, confirm_until, space)
             VALUES (?1, ?2, ?3, 0, ?4, ?5, lower(hex(randomblob(16))))
             ON CONFLICT(email) DO UPDATE SET password_hash = ?2, created_at = ?3, confirm_hash = ?4, confirm_until = ?5 WHERE confirmed = 0",
            params![email, hash, now(), sha256_hex(token.as_bytes()), now() + CONFIRM_SECONDS],
        )?;
        Ok(if changed > 0 {
            Content {
                title: "Welcome to Emmy Noether",
                intro: "Your account has been created. Here are your access data. Sign in with the button below to activate the account.",
                user: email.into(),
                password: Some(if s.mail_password { password.to_string() } else { "the one you chose".into() }),
                link: format!("{}/login?confirm={token}", s.public_url),
                button: "Go to the login page",
                note: "The link activates your account and is valid for 3 days. If you did not create this account, ignore this message; it will not be activated.",
            }
        } else {
            Content {
                title: "You already have an account",
                intro: "Somebody, probably you, tried to create an account with this address. It already exists, and nothing has been changed.",
                user: email.into(),
                password: None,
                link: format!("{}/login", s.public_url),
                button: "Go to the login page",
                note: "Forgot your password? Use the link on the login page. If this was not you, there is nothing to do.",
            }
        })
    }

    /// Mail with a link to set a new password; `None`: no such account.
    fn forgot(&self, s: &SignUp, email: &str) -> Result<Option<Content>> {
        let token = random_token();
        let changed = self.db.lock().unwrap().execute(
            "UPDATE users SET reset_hash = ?2, reset_until = ?3 WHERE email = ?1",
            params![email, sha256_hex(token.as_bytes()), now() + RESET_SECONDS],
        )?;
        Ok((changed > 0).then(|| Content {
            title: "Set a new password",
            intro: "Somebody, probably you, asked for a new password for this account. Choose one with the button below.",
            user: email.into(),
            password: None,
            link: format!("{}/reset?token={token}", s.public_url),
            button: "Set a new password",
            note: "The link is valid for one hour and can be used once. If this was not you, ignore this message; your password stays as it is.",
        }))
    }

    /// Account for which a link to set a password is valid.
    fn reset_account(&self, token: &str) -> Result<Option<String>> {
        if token.is_empty() {
            return Ok(None);
        }
        let db = self.db.lock().unwrap();
        Ok(db
            .query_row("SELECT email FROM users WHERE reset_hash = ?1 AND reset_until > ?2", params![sha256_hex(token.as_bytes()), now()], |r| r.get(0))
            .optional()?)
    }

    /// Sets the password, uses up the link and ends all sessions of the
    /// account. The link came by mail, so it also confirms the address.
    fn reset(&self, token: &str, email: &str, password: &str) -> Result<bool> {
        let hash = hash_password(password)?;
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let changed = tx.execute(
            "UPDATE users SET password_hash = ?1, confirmed = 1, reset_hash = '', reset_until = 0
             WHERE email = ?2 AND reset_hash = ?3 AND reset_until > ?4",
            params![hash, email, sha256_hex(token.as_bytes()), now()],
        )?;
        if changed > 0 {
            tx.execute("DELETE FROM sessions WHERE user = ?1", [email])?;
        }
        tx.commit()?;
        Ok(changed > 0)
    }
}

/// Why a password is refused; empty: accepted.
fn password_problem(password: &str, email: &str) -> String {
    if password.chars().count() < PASSWORD_MIN {
        format!("Choose a password with at least {PASSWORD_MIN} characters.")
    } else if password.len() > PASSWORD_MAX {
        "The password is too long.".into()
    } else if password.to_lowercase() == email {
        "The password must differ from the email address.".into()
    } else {
        String::new()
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

/// Middleware: everything except sign-in, registration and the assets needs a session.
pub async fn require_login(State(auth): State<Auth>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if matches!(path, "/login" | "/register" | "/forgot" | "/reset" | "/health") || path.starts_with("/static/") {
        return next.run(req).await;
    }
    match auth.session(req.headers()) {
        Ok(Some(c)) => return CURRENT.scope(c, next.run(req)).await,
        Ok(None) => {}
        Err(e) => return failed(e),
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
pub struct LoginQuery {
    next: Option<String>,
    confirm: Option<String>,
    /// After setting a new password.
    changed: Option<String>,
}

#[derive(Deserialize)]
pub struct ForgotForm {
    email: String,
}

#[derive(Deserialize)]
pub struct ResetQuery {
    token: Option<String>,
}

#[derive(Deserialize)]
pub struct ResetForm {
    token: String,
    password: String,
}

#[derive(Deserialize)]
pub struct LoginForm {
    username: String,
    password: String,
    next: Option<String>,
    confirm: Option<String>,
}

#[derive(Deserialize)]
pub struct RegisterForm {
    email: String,
    password: String,
}

fn html(status: StatusCode, page: impl Template) -> Response {
    match page.render() {
        // a link with a secret must not reach other sites or caches
        Ok(html) => (status, [(header::REFERRER_POLICY, "no-referrer"), (header::CACHE_CONTROL, "no-store")], Html(html)).into_response(),
        Err(e) => failed(e),
    }
}

/// Details go to the terminal, not to somebody who is not signed in.
fn failed(e: impl std::fmt::Display) -> Response {
    eprintln!("sign-in: {e:#}");
    (StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong. Please try again later.").into_response()
}

/// Only what a token can look like goes back into the page.
fn token_or_empty(t: Option<&str>) -> &str {
    t.filter(|t| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())).unwrap_or("")
}

impl Auth {
    fn login_page(&self, status: StatusCode, next: &str, confirm: &str, error: &str, username: &str, info: &str) -> Response {
        let mut page = LoginPage::new(Links::Server, next, error, username, "");
        page.confirm = confirm.into();
        page.sign_up = self.sign_up.as_ref().is_some_and(|s| s.open);
        page.forgot = self.sign_up.is_some();
        page.info = if info.is_empty() && !confirm.is_empty() { "Sign in once to activate your account." } else { info }.into();
        html(status, page)
    }
}

pub async fn login_form(State(auth): State<Auth>, headers: HeaderMap, Query(q): Query<LoginQuery>) -> Response {
    let next = safe_next(q.next.as_deref());
    let confirm = token_or_empty(q.confirm.as_deref());
    if confirm.is_empty() && auth.session(&headers).is_ok_and(|s| s.is_some()) {
        return Redirect::to(&next).into_response();
    }
    let info = if q.changed.is_some() { "Your password has been changed. Sign in with the new one." } else { "" };
    auth.login_page(StatusCode::OK, &next, confirm, "", "", info)
}

pub async fn login_submit(State(auth): State<Auth>, headers: HeaderMap, Form(f): Form<LoginForm>) -> Response {
    if crate::web::from_other_site(&headers) {
        return (StatusCode::FORBIDDEN, "sign-in refused: the request came from another web site").into_response();
    }
    let next = safe_next(f.next.as_deref());
    let confirm = token_or_empty(f.confirm.as_deref()).to_string();
    let user = f.username.trim().to_string();
    let (a, u, c) = (auth.clone(), user.clone(), confirm.clone());
    let result = tokio::task::spawn_blocking(move || match a.sign_in(&u, &f.password, &c)? {
        SignIn::Operator => Ok((Some(a.open_session(&a.user, true)?), SignIn::Operator)),
        SignIn::Account(name) => Ok((Some(a.open_session(&name, false)?), SignIn::Account(name))),
        other => anyhow::Ok((None, other)),
    });
    let (token, outcome) = match result.await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return failed(e),
        Err(e) => return failed(e),
    };
    let Some(token) = token else {
        // slow down guessing
        tokio::time::sleep(Duration::from_millis(400)).await;
        let error = match outcome {
            SignIn::Unconfirmed => "This account is not active yet. Please open the link in the email we sent you. If it has expired, create the account again.",
            _ => "Wrong user name or password.",
        };
        return auth.login_page(StatusCode::UNAUTHORIZED, &next, &confirm, error, &user, "");
    };
    let cookie = format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={SESSION_SECONDS}{}", auth.secure());
    ([(header::SET_COOKIE, cookie)], Redirect::to(&next)).into_response()
}

pub async fn logout(State(auth): State<Auth>, headers: HeaderMap) -> Response {
    auth.close_session(&headers);
    let cookie = format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{}", auth.secure());
    ([(header::SET_COOKIE, cookie)], Redirect::to("/login")).into_response()
}

pub async fn register_form(State(auth): State<Auth>) -> Response {
    if !auth.sign_up.is_some_and(|s| s.open) {
        return Redirect::to("/login").into_response();
    }
    html(StatusCode::OK, RegisterPage::new("", ""))
}

pub async fn register_submit(State(auth): State<Auth>, headers: HeaderMap, Form(f): Form<RegisterForm>) -> Response {
    let Some(s) = auth.sign_up.clone().filter(|s| s.open) else { return Redirect::to("/login").into_response() };
    if crate::web::from_other_site(&headers) {
        return (StatusCode::FORBIDDEN, "registration refused: the request came from another web site").into_response();
    }
    let typed = f.email.trim().to_string();
    let wrong = |status, text: &str| html(status, RegisterPage::new(&typed, text));
    let Some(email) = normalise(&typed) else { return wrong(StatusCode::BAD_REQUEST, "Enter a valid email address.") };
    if !s.domains.is_empty() && !s.domains.iter().any(|d| email.rsplit_once('@').is_some_and(|e| e.1 == d)) {
        return wrong(StatusCode::BAD_REQUEST, &format!("Accounts are open to these domains only: {}.", s.domains.join(", ")));
    }
    let problem = password_problem(&f.password, &email);
    if !problem.is_empty() {
        return wrong(StatusCode::BAD_REQUEST, &problem);
    }
    if !auth.may_mail(&email) {
        return wrong(StatusCode::TOO_MANY_REQUESTS, "Too many registrations. Please try again in an hour.");
    }
    let (a, sign_up, e) = (auth.clone(), s.clone(), email.clone());
    let content = match tokio::task::spawn_blocking(move || a.register(&sign_up, &e, &f.password)).await {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => return failed(e),
        Err(e) => return failed(e),
    };
    if let Err(e) = s.mailer.send(&content).await {
        eprintln!("mail to {email} failed: {e:#}");
        return wrong(StatusCode::BAD_GATEWAY, "The email could not be sent. Please try again later or contact the operator.");
    }
    let mut page = RegisterPage::new(&email, "");
    page.sent = true;
    page.saved_to = s.mailer.saved_to().map(|d| d.display().to_string()).unwrap_or_default();
    html(StatusCode::OK, page)
}

pub async fn forgot_form(State(auth): State<Auth>) -> Response {
    if auth.sign_up.is_none() {
        return Redirect::to("/login").into_response();
    }
    html(StatusCode::OK, PasswordPage::new("forgot"))
}

/// The answer is the same with and without an account. The mail is sent
/// afterwards, so that the time does not tell either.
pub async fn forgot_submit(State(auth): State<Auth>, headers: HeaderMap, Form(f): Form<ForgotForm>) -> Response {
    let Some(s) = auth.sign_up.clone() else { return Redirect::to("/login").into_response() };
    if crate::web::from_other_site(&headers) {
        return (StatusCode::FORBIDDEN, "refused: the request came from another web site").into_response();
    }
    let mut page = PasswordPage::new("forgot");
    page.email = f.email.trim().to_string();
    let Some(email) = normalise(&page.email) else {
        page.error = "Enter a valid email address.".into();
        return html(StatusCode::BAD_REQUEST, page);
    };
    if !auth.may_mail(&email) {
        page.error = "Too many requests. Please try again in an hour.".into();
        return html(StatusCode::TOO_MANY_REQUESTS, page);
    }
    page.step = "sent";
    page.email = email.clone();
    page.saved_to = s.mailer.saved_to().map(|d| d.display().to_string()).unwrap_or_default();
    tokio::spawn(async move {
        let sent = match auth.forgot(&s, &email) {
            Ok(Some(c)) => s.mailer.send(&c).await,
            Ok(None) => Ok(()),
            Err(e) => Err(e),
        };
        if let Err(e) = sent {
            eprintln!("mail to {email} failed: {e:#}");
        }
    });
    html(StatusCode::OK, page)
}

pub async fn reset_form(State(auth): State<Auth>, Query(q): Query<ResetQuery>) -> Response {
    let token = token_or_empty(q.token.as_deref());
    match auth.reset_account(token) {
        Err(e) => failed(e),
        Ok(None) => html(StatusCode::GONE, PasswordPage::new("expired")),
        Ok(Some(email)) => {
            let mut page = PasswordPage::new("reset");
            (page.email, page.token) = (email, token.into());
            html(StatusCode::OK, page)
        }
    }
}

pub async fn reset_submit(State(auth): State<Auth>, headers: HeaderMap, Form(f): Form<ResetForm>) -> Response {
    if crate::web::from_other_site(&headers) {
        return (StatusCode::FORBIDDEN, "refused: the request came from another web site").into_response();
    }
    let token = token_or_empty(Some(&f.token)).to_string();
    let email = match auth.reset_account(&token) {
        Err(e) => return failed(e),
        Ok(None) => return html(StatusCode::GONE, PasswordPage::new("expired")),
        Ok(Some(e)) => e,
    };
    let problem = password_problem(&f.password, &email);
    if !problem.is_empty() {
        let mut page = PasswordPage::new("reset");
        (page.email, page.token, page.error) = (email, token, problem);
        return html(StatusCode::BAD_REQUEST, page);
    }
    match tokio::task::spawn_blocking(move || auth.reset(&token, &email, &f.password)).await {
        Ok(Ok(true)) => Redirect::to("/login?changed=1").into_response(),
        Ok(Ok(false)) => html(StatusCode::GONE, PasswordPage::new("expired")),
        Ok(Err(e)) => failed(e),
        Err(e) => failed(e),
    }
}

impl Auth {
    /// Behind HTTPS the cookie must never travel without it.
    fn secure(&self) -> &'static str {
        if self.sign_up.as_ref().is_some_and(|s| s.public_url.starts_with("https://")) { "; Secure" } else { "" }
    }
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
        assert!(a.is_operator("emmynoether", "emmynoether"));
        assert!(!a.is_operator("emmynoether", "emmynoethe"));
        assert!(!a.is_operator("emmynoether", "emmynoether "));
        assert!(!a.is_operator("", ""));
        assert_eq!(safe_next(Some("/qubit/x/3")), "/qubit/x/3");
        assert_eq!(safe_next(Some("//evil.example")), "/");
        assert_eq!(safe_next(Some("https://evil.example")), "/");
        assert_eq!(safe_next(None), "/");
    }
}
