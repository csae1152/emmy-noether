//! Calibration-history analytics: import, analysis, storage, pages.
//!
//! The feature `server` (on by default) adds the web server and what the
//! command-line program needs. Without it the crate also builds for
//! WebAssembly, where `wasm/` runs the same import, analysis and pages inside
//! a browser.

pub mod analysis;
pub mod audit;
pub mod context;
pub mod db;
pub mod export;
pub mod hash;
pub mod history;
pub mod import;
pub mod mapping;
pub mod profiles;
pub mod signal;
pub mod site;
pub mod table;
pub mod views;

#[cfg(feature = "server")]
pub mod auth;
#[cfg(feature = "server")]
pub mod browser;
#[cfg(feature = "server")]
pub mod launch;
#[cfg(feature = "server")]
pub mod mail;
#[cfg(feature = "server")]
pub mod web;
