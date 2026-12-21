//! `emmy-noether` – calibration-history analytics.
//!
//!     emmy-noether import data/ibm_fez.csv --db noether.db
//!     emmy-noether serve --db noether.db          # http://localhost:8080
//!     emmy-noether export --db noether.db --out site   # static site

mod analysis;
mod db;
mod export;
mod views;
mod web;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "emmy-noether", version, about = "Calibration-history analytics for quantum processors")]
struct Cli {
    /// SQLite database file (created if missing)
    #[arg(long, global = true, default_value = "noether.db")]
    db: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Analyse a calibration CSV (backend, calibrated_at, qubit, param, value)
    /// and store the results; replaces earlier data of the same backends.
    Import {
        csv: PathBuf,
        /// Minimum segment length for level-shift detection [days]
        #[arg(long, default_value_t = 20)]
        min_seg: usize,
        /// Penalty factor k in k * sigma^2 * ln(n)
        #[arg(long, default_value_t = 8.0)]
        penalty: f64,
        /// Shifts within this many days count as one event
        #[arg(long, default_value_t = 3)]
        sync_window: i64,
    },
    /// Write all pages and data as static files (for GitHub Pages and similar hosts).
    Export {
        /// Output directory
        #[arg(long, default_value = "site")]
        out: PathBuf,
        /// Notice shown at the top of every page
        #[arg(long, default_value = "")]
        banner: String,
    },
    /// Start the web interface.
    Serve {
        #[arg(long, default_value = "127.0.0.1:8080")]
        addr: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Import { csv, min_seg, penalty, sync_window } => {
            let settings = analysis::Settings {
                min_seg,
                penalty_factor: penalty,
                sync_window_days: sync_window,
                ..Default::default()
            };
            let t = std::time::Instant::now();
            let records = analysis::read_csv(&csv)?;
            let series = analysis::analyse_all(&records, &settings);
            let events = analysis::events(&series, &settings);
            let mut conn = db::open(&cli.db)?;
            db::store(&mut conn, &csv.display().to_string(), &series, &events)?;
            let n_sync = events.iter().filter(|e| e.synchronous).count();
            println!(
                "{} rows -> {} series, {} level shifts ({} device-wide, {} local) in {:.1} s -> {}",
                records.len(),
                series.len(),
                events.len(),
                n_sync,
                events.len() - n_sync,
                t.elapsed().as_secs_f64(),
                cli.db.display()
            );
        }
        Cmd::Export { out, banner } => {
            let conn = db::open(&cli.db)?;
            let n = export::export(&conn, &out, &banner)?;
            println!("{n} files written to {}", out.display());
        }
        Cmd::Serve { addr } => {
            let conn = db::open(&cli.db)?;
            let app = web::router(conn);
            let listener = tokio::net::TcpListener::bind(&addr).await?;
            println!("emmy-noether: http://{addr}  (database {})", cli.db.display());
            axum::serve(listener, app).await?;
        }
    }
    Ok(())
}
