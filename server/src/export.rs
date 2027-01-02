//! Static export: writes every page and its data as plain files, so the app
//! can be hosted on any static web host (GitHub Pages, Cloudflare Pages)
//! without a server. Same templates and same numbers as `serve`.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use askama::Template;
use rusqlite::Connection;

use crate::audit::Audit;
use crate::db;
use crate::site::{self, Options};
use crate::views::{self, Links, LoginPage, StartPage};

const L: Links = Links::Static;

/// Browser build of the analysis, made by `wasm/build.sh`.
const WASM_FILES: [&str; 2] = ["emmy_noether_wasm.js", "emmy_noether_wasm_bg.wasm"];

/// Assets compiled into the binary: (file name, content, MIME type).
pub const ASSETS: [(&str, &[u8], &str); 6] = [
    ("local.js", include_bytes!("../static/local.js"), "text/javascript"),
    ("gate.js", include_bytes!("../static/gate.js"), "text/javascript"),
    ("emblem.svg", include_bytes!("../static/emblem.svg"), "image/svg+xml"),
    ("echarts.min.js", include_bytes!("../static/echarts.min.js"), "text/javascript"),
    ("app.js", include_bytes!("../static/app.js"), "text/javascript"),
    ("app.css", include_bytes!("../static/app.css"), "text/css"),
];

/// Writes the site to `out`; returns the number of files written.
/// `wasm`: folder with the browser build and, optionally, a `sample.csv`; adds
/// the upload page.
pub fn export(conn: &Connection, out: &Path, mut options: Options, wasm: Option<&Path>) -> Result<usize> {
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
    if let Some(token) = &options.gate {
        write("login.html", LoginPage::new(L, "", "", "", token).render()?.as_bytes())?;
    }
    if let Some(dir) = wasm {
        for f in WASM_FILES {
            let body = fs::read(dir.join(f)).with_context(|| format!("cannot read {f} in {} (run wasm/build.sh)", dir.display()))?;
            write(&format!("static/{f}"), &body)?;
        }
        if let Ok(body) = fs::read(dir.join("sample.csv")) {
            write("static/sample.csv", &body)?;
            options.sample = true;
        }
        options.import = true;
        let page = views::import_static(conn, "auto", "", None, options.sample)?;
        write("import.html", site::page(page, &options)?.as_bytes())?;
    }

    let files = site::files(conn)?;
    match files.first() {
        Some((name, _)) if options.start => {
            write("index.html", StartPage::new(L, name, options.import).render()?.as_bytes())?;
            // the address of the former sign-in page
            write("login.html", b"<!DOCTYPE html><meta charset=\"utf-8\"><title>Emmy Noether</title><meta http-equiv=\"refresh\" content=\"0; url=index.html\"><a href=\"index.html\">Emmy Noether</a>\n")?;
        }
        Some((_, first)) => write("index.html", site::render(conn, &options, first)?.as_bytes())?,
        None => write("index.html", site::page(views::empty(L, &options.banner), &options)?.as_bytes())?,
    }
    for (name, file) in &files {
        write(name, site::render(conn, &options, file)?.as_bytes())?;
    }
    Ok(n)
}

/// Stand-alone audit reports: file name without extension, HTML, data.
pub fn audit_files(conn: &Connection, backends: &[String]) -> Result<Vec<(String, String, Audit)>> {
    let css = include_str!("../static/app.css");
    let mut out = Vec::new();
    for b in backends {
        if let Some(a) = db::audit(conn, b)? {
            out.push((format!("audit-{}", views::slug(b)), views::audit_file(conn, b, css)?.render()?, a));
        }
    }
    Ok(out)
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::*;

    #[test]
    fn every_local_link_points_to_a_written_file() {
        let conn = crate::web::tests::demo_db();
        let dir = tempfile::tempdir().unwrap();
        let wasm = tempfile::tempdir().unwrap();
        let options = || Options { banner: "Demo".into(), gate: Some("abc123".into()), ..Default::default() };
        assert!(export(&conn, dir.path(), options(), Some(wasm.path())).is_err(), "browser build missing");
        for f in WASM_FILES.iter().chain(&["sample.csv"]) {
            fs::write(wasm.path().join(f), b"x").unwrap();
        }
        let n = export(&conn, dir.path(), options(), Some(wasm.path())).unwrap();
        assert!(n > 20);
        let index = fs::read_to_string(dir.path().join("index.html")).unwrap();
        assert!(index.contains("Demo") && index.contains("static/app.css"));
        assert!(index.contains("static/gate.js") && index.contains("content=\"abc123\""));
        let import = fs::read_to_string(dir.path().join("import.html")).unwrap();
        assert!(index.contains("href=\"import.html\"") && import.contains("static/local.js") && import.contains("import-sample"));
        let login = fs::read_to_string(dir.path().join("login.html")).unwrap();
        assert!(!login.contains("class=\"notice\"") && index.contains("class=\"notice\""));
        assert!(login.contains("id=\"username\"") && login.contains("type=\"password\""));
        // open demo: a start page for everybody, no sign-in
        let open = tempfile::tempdir().unwrap();
        export(&conn, open.path(), Options { start: true, ..Default::default() }, Some(wasm.path())).unwrap();
        let read = |f: &str| fs::read_to_string(open.path().join(f)).unwrap();
        let start = read("index.html");
        assert!(start.contains("Open demo") && start.contains("id=\"features\"") && start.contains("href=\"import.html\""));
        assert!(!start.contains("<form") && read("login.html").contains("url=index.html"));
        let first = start.split("btn-primary wide\" href=\"").nth(1).unwrap().split('"').next().unwrap();
        assert!(read(first).contains("class=\"to-start\" href=\"index.html\"") && !index.contains("to-start"));
        assert!(!read(first).contains("gate.js") && !read(first).contains("signout"));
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
        for entry in fs::read_dir(dir.path()).unwrap().chain(fs::read_dir(open.path()).unwrap()) {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "html") {
                let html = fs::read_to_string(&path).unwrap();
                assert!(!html.contains("href=\"/"), "absolute link in {}", path.display());
                for t in re_attr(&html) {
                    assert!(path.with_file_name(strip(&t)).exists() || t.starts_with('#'), "{} links to missing {t}", path.display());
                }
            }
        }
    }
}
