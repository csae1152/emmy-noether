//! The upload page of the static site: import, analysis and page rendering
//! inside the browser, with the code of the server. Data live in an in-memory
//! database and never leave the page.

use std::collections::HashMap;
use std::sync::Mutex;

use emmy_noether_server::history::Ask;
use emmy_noether_server::import::{self, Step, Upload};
use emmy_noether_server::site::{self, File, Options};
use emmy_noether_server::{db, views};
use rusqlite::Connection;
use wasm_bindgen::prelude::*;

const NOTICE: &str = "Your data, analysed in this browser. Nothing was uploaded; closing or reloading the page discards it.";
const SAMPLE_NOTICE: &str = "Synthetic sample data – no real device. Analysed in this browser.";

fn js_err(e: impl std::fmt::Display) -> JsError {
    JsError::new(&format!("{e:#}"))
}

#[wasm_bindgen]
pub struct Site {
    db: Mutex<Connection>,
    files: HashMap<String, File>,
    options: Options,
    /// The latest file, for the assignment of its columns.
    upload: Upload,
}

#[wasm_bindgen]
impl Site {
    /// `gate`: token of the site's sign-in, taken over so that the sign-out link stays.
    /// `start`: the site has a start page.
    #[wasm_bindgen(constructor)]
    pub fn new(gate: Option<String>, sample: bool, start: bool) -> Result<Site, JsError> {
        let conn = db::open_in_memory().map_err(js_err)?;
        let options = Options { banner: NOTICE.into(), gate, import: true, sample, receipts: true, start };
        Ok(Site { db: Mutex::new(conn), files: HashMap::new(), options, upload: Upload { name: String::new(), data: Vec::new() } })
    }

    /// Imports a file; returns the next page: result, assignment of the
    /// columns, or the upload page with the error.
    #[wasm_bindgen(js_name = importFile)]
    pub fn import_file(&mut self, data: Vec<u8>, name: &str, profile: &str) -> Result<String, JsError> {
        self.upload = Upload { name: name.into(), data };
        let step = import::start(&self.db, &self.upload, profile);
        self.next_page(step, profile)
    }

    /// Submits the assignment form (URL-encoded).
    pub fn assign(&mut self, form: &str) -> Result<String, JsError> {
        let form: Vec<(String, String)> = form_urlencoded::parse(form.as_bytes()).into_owned().collect();
        let step = import::assign(&self.db, &self.upload, &form);
        self.next_page(step, "auto")
    }

    /// Receipt for the runs of the form (URL-encoded); returns the name of its page.
    pub fn receipt(&mut self, form: &str) -> Result<String, JsError> {
        let form: HashMap<String, String> = form_urlencoded::parse(form.as_bytes()).into_owned().collect();
        let get = |k: &str| form.get(k).cloned().unwrap_or_default();
        let backend = get("backend");
        let ask = Ask { run: get("run"), baseline: get("baseline"), qubits: get("qubits") };
        let files = site::receipt_files(&self.db.lock().unwrap(), &backend, &ask).map_err(js_err)?;
        let name = files[0].0.clone();
        self.files.extend(files);
        Ok(name)
    }

    /// Empty upload page.
    #[wasm_bindgen(js_name = uploadPage)]
    pub fn upload_page(&self) -> Result<String, JsError> {
        let page = views::import_static(&self.db.lock().unwrap(), "auto", "", None, self.options.sample);
        site::page(page.map_err(js_err)?, &self.options).map_err(js_err)
    }

    /// Page or data file, if it belongs to the imported data.
    pub fn file(&self, name: &str) -> Result<Option<String>, JsError> {
        let Some(f) = self.files.get(name) else { return Ok(None) };
        site::render(&self.db.lock().unwrap(), &self.options, f).map(Some).map_err(js_err)
    }

    pub fn has(&self, name: &str) -> bool {
        self.files.contains_key(name)
    }
}

impl Site {
    fn next_page(&mut self, step: anyhow::Result<Step>, profile: &str) -> Result<String, JsError> {
        let conn = self.db.lock().unwrap();
        let name = &self.upload.name;
        let import = |selected: &str, error: &str, done| views::import_static(&conn, selected, error, done, self.options.sample);
        let page = match step {
            Ok(Step::Done(s)) => {
                let sample = self.options.sample && name == "sample.csv";
                self.files = site::files(&conn).map_err(js_err)?.into_iter().collect();
                let mut p = import("auto", "", Some((name.clone(), s))).map_err(js_err)?;
                p.upload = "local".into();
                self.options.banner = if sample { SAMPLE_NOTICE } else { NOTICE }.into();
                site::page(p, &self.options)
            }
            Ok(Step::Context(c)) => {
                let mut p = import("auto", "", None).map_err(js_err)?.with_context(views::Links::Static, name, c);
                p.upload = "local".into();
                site::page(p, &self.options)
            }
            Ok(Step::Assign(a)) => {
                views::assign(&conn, views::Links::Static, name, "local", &a).and_then(|p| site::page(p, &self.options))
            }
            Err(e) => {
                import(profile, &format!("{name} was not imported: {e:#}"), None).and_then(|p| site::page(p, &self.options))
            }
        };
        page.map_err(js_err)
    }
}
