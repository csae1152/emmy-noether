//! Static export: writes every page and its data as plain files, so the app
//! can be hosted on any static web host (GitHub Pages, Cloudflare Pages)
//! without a server. Same templates and same numbers as `serve`.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use askama::Template;
use rusqlite::Connection;

use crate::db;
use crate::views::{self, slug, HasNav, LoginPage, Links};
use crate::web::ASSETS;

const L: Links = Links::Static;

/// Renders a page; with a gate token the page gets the sign-in gate and a
/// sign-out link.
fn render<T: Template + HasNav>(mut t: T, gate: Option<&str>) -> Result<String> {
    if let Some(token) = gate {
        let nav = t.nav_mut();
        *nav = std::mem::replace(nav, views::Nav::new(L, &[], "", "", "")).with_gate(token);
    }
    Ok(t.render()?)
}

/// Writes the site to `out`; returns the number of files written.
/// `gate`: SHA-256 token of the sign-in (see `auth::static_token`), or `None`
/// for an open site.
pub fn export(conn: &Connection, out: &Path, banner: &str, gate: Option<&str>) -> Result<usize> {
    fs::create_dir_all(out.join("data")).with_context(|| format!("cannot create {}", out.display()))?;
    fs::create_dir_all(out.join("static"))?;
    let mut n = 0usize;
    let mut write = |rel: &str, body: &[u8]| -> Result<()> {
        fs::write(out.join(rel), body).with_context(|| format!("cannot write {rel}"))?;
        n += 1;
        Ok(())
    };

    for (name, body, _) in ASSETS {
        write(&format!("static/{name}"), body)?;
    }
    // GitHub Pages: serve files as they are, no Jekyll processing
    write(".nojekyll", b"")?;
    if let Some(token) = gate {
        write("login.html", LoginPage::new(L, "", "", "", token).render()?.as_bytes())?;
    }

    let backends = db::backends(conn)?;
    if backends.is_empty() {
        write("index.html", render(views::empty(L, banner), gate)?.as_bytes())?;
        return Ok(n);
    }
    for backend in &backends {
        let params: Vec<String> = db::params(conn, backend)?.into_iter().map(|p| p.param).collect();
        // overview: one page per quantity, plus the default one without suffix
        let default = render(views::overview(conn, L, banner, backend, None)?, gate)?;
        write(&L.overview(backend, None), default.as_bytes())?;
        if backend == &backends[0] {
            write("index.html", default.as_bytes())?;
        }
        for p in &params {
            write(&L.overview(backend, Some(p)), render(views::overview(conn, L, banner, backend, Some(p))?, gate)?.as_bytes())?;
            write(
                &format!("data/heatmap-{}-{}.json", slug(backend), slug(p)),
                serde_json::to_string(&db::heatmap(conn, backend, p)?)?.as_bytes(),
            )?;
        }
        write(&L.events(backend), render(views::events(conn, L, banner, backend)?, gate)?.as_bytes())?;
        write(
            &format!("data/events-{}.json", slug(backend)),
            serde_json::to_string(&db::events(conn, backend)?)?.as_bytes(),
        )?;
        for q in db::qubits_of(conn, backend)? {
            if let Some(page) = views::qubit(conn, L, banner, backend, q)? {
                write(&L.qubit(backend, q), render(page, gate)?.as_bytes())?;
                write(
                    &format!("data/qubit-{}-{q}.json", slug(backend)),
                    serde_json::to_string(&db::qubit_series(conn, backend, q)?)?.as_bytes(),
                )?;
            }
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_local_link_points_to_a_written_file() {
        let conn = crate::web::tests::demo_db();
        let dir = tempfile::tempdir().unwrap();
        let n = export(&conn, dir.path(), "Demo", Some("abc123")).unwrap();
        assert!(n > 20);
        let index = fs::read_to_string(dir.path().join("index.html")).unwrap();
        assert!(index.contains("Demo") && index.contains("static/app.css"));
        assert!(index.contains("static/gate.js") && index.contains("content=\"abc123\""));
        let login = fs::read_to_string(dir.path().join("login.html")).unwrap();
        assert!(!login.contains("class=\"notice\"") && index.contains("class=\"notice\""));
        assert!(login.contains("id=\"username\"") && login.contains("type=\"password\""));
        // `login.html?signout` is a valid target too
        let strip = |t: &str| t.split(['?', '#']).next().unwrap().to_string();
        // collect href / src / data-src targets of all pages and check they exist
        let re_attr = |html: &str| -> Vec<String> {
            let mut out = Vec::new();
            for key in ["href=\"", "src=\"", "data-src=\""] {
                for part in html.split(key).skip(1) {
                    let target = part.split('"').next().unwrap().to_string();
                    if !target.starts_with("http") && !target.is_empty() && target != "#" {
                        out.push(target);
                    }
                }
            }
            out
        };
        for entry in fs::read_dir(dir.path()).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "html") {
                let html = fs::read_to_string(&path).unwrap();
                assert!(!html.contains("href=\"/"), "absolute link in {}", path.display());
                for t in re_attr(&html) {
                    assert!(dir.path().join(strip(&t)).exists(), "{} links to missing {t}", path.display());
                }
            }
        }
    }
}
