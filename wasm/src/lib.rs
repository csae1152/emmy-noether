//! The upload page of the static site: import, analysis and page rendering
//! inside the browser, with the code of the server. Data live in an in-memory
//! database and never leave the page.

use std::collections::HashMap;
use std::sync::Mutex;

use emmy_noether_server::site::{self, File, Options};
use emmy_noether_server::{db, import, views};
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
}

#[wasm_bindgen]
impl Site {
    /// `gate`: token of the site's sign-in, taken over so that the sign-out link stays.
    #[wasm_bindgen(constructor)]
    pub fn new(gate: Option<String>, sample: bool) -> Result<Site, JsError> {
        let conn = db::open_in_memory().map_err(js_err)?;
        let options = Options { banner: NOTICE.into(), gate, import: true, sample };
        Ok(Site { db: Mutex::new(conn), files: HashMap::new(), options })
    }

    /// Imports a CSV and returns the upload page with the result or the error.
    #[wasm_bindgen(js_name = importCsv)]
    pub fn import_csv(&mut self, data: &[u8], name: &str, profile: &str) -> Result<String, JsError> {
        let result = import::upload(&self.db, name, data, profile);
        let conn = self.db.lock().unwrap();
        let page = match result {
            Ok(s) => {
                let sample = self.options.sample && name == "sample.csv";
                self.options.banner = if sample { SAMPLE_NOTICE } else { NOTICE }.into();
                self.files = site::files(&conn).map_err(js_err)?.into_iter().collect();
                views::import_static(&conn, "auto", "", Some((name.into(), s)), self.options.sample)
            }
            Err(e) => {
                views::import_static(&conn, profile, &format!("{name} was not imported: {e:#}"), None, self.options.sample)
            }
        };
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
