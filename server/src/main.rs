//! `emmy-noether` – calibration-history analytics.
//!
//!     emmy-noether import data/ibm_fez.csv --db noether.db
//!     emmy-noether import lab.csv --profile trapped-ion --db noether.db
//!     emmy-noether serve --db noether.db          # http://localhost:8080
//!     emmy-noether export --db noether.db --out site   # static site

mod analysis;
mod auth;
mod browser;
mod db;
mod export;
mod profiles;
mod views;
mod web;

use std::path::PathBuf;

use anyhow::{Context, Result};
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
        /// Platform profile: superconducting, trapped-ion, neutral-atom, or a path to a TOML file
        #[arg(long, default_value = "superconducting")]
        profile: String,
        /// Override the penalty factor k in k * sigma^2 * ln(n) of the level-shift detection
        #[arg(long)]
        penalty: Option<f64>,
    },
    /// List the built-in platform profiles and their quantities.
    Profiles,
    /// Write all pages and data as static files (for GitHub Pages and similar hosts).
    Export {
        /// Output directory
        #[arg(long, default_value = "site")]
        out: PathBuf,
        /// Notice shown at the top of every page
        #[arg(long, default_value = "")]
        banner: String,
        #[command(flatten)]
        login: LoginArgs,
    },
    /// Start the web interface and open it in the default browser.
    Serve {
        #[arg(long, default_value = "127.0.0.1:8080")]
        addr: String,
        /// Do not open the browser
        #[arg(long)]
        no_browser: bool,
        #[command(flatten)]
        login: LoginArgs,
    },
}

#[derive(clap::Args)]
struct LoginArgs {
    /// User name for the sign-in page
    #[arg(long, env = "EMMY_NOETHER_USER", default_value = auth::DEFAULT_USER)]
    user: String,
    /// Password for the sign-in page (prefer the environment variable)
    #[arg(long, env = "EMMY_NOETHER_PASSWORD", default_value = auth::DEFAULT_PASSWORD, hide_env_values = true)]
    password: String,
    /// No sign-in page
    #[arg(long)]
    no_login: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Import { csv, profile, penalty } => {
            let prof = profiles::Profile::load(&profile)?;
            let mut settings = analysis::Settings::default();
            if let Some(k) = penalty {
                settings.penalty_factor = k;
            }
            let t = std::time::Instant::now();
            let records = analysis::read_csv(&csv)?;
            let (series, specs, unknown) = analysis::analyse_all(&records, &prof, &settings);
            let events = analysis::events(&series, &prof, &settings);
            let mut conn = db::open(&cli.db)?;
            db::store(&mut conn, &csv.display().to_string(), &prof.name, &specs, &series, &events)?;
            let n_sync = events.iter().filter(|e| e.synchronous).count();
            println!(
                "{} rows -> {} series, {} level shifts ({} device-wide, {} local) in {:.1} s -> {}  [profile {}]",
                records.len(),
                series.len(),
                events.len(),
                n_sync,
                events.len() - n_sync,
                t.elapsed().as_secs_f64(),
                cli.db.display(),
                prof.name
            );
            if !unknown.is_empty() {
                println!(
                    "note: quantities not in profile '{}' were analysed without transform: {}",
                    prof.name,
                    unknown.join(", ")
                );
            }
        }
        Cmd::Profiles => {
            for (name, _) in profiles::BUILTIN {
                let p = profiles::Profile::load(name)?;
                println!("{name}  ({} h bins) – {}", p.step_s / 3600, p.description);
                for q in &p.params {
                    println!("    {:<24} {:<28} {:<6} {}", q.name, q.label, q.transform.as_str(), q.direction.as_str());
                }
            }
            println!("\nCustom profile: copy server/profiles/*.toml, edit, and pass its path to --profile.");
        }
        Cmd::Export { out, banner, login } => {
            let conn = db::open(&cli.db)?;
            let gate = (!login.no_login).then(|| auth::static_token(&login.user, &login.password));
            let n = export::export(&conn, &out, &banner, gate.as_deref())?;
            println!("{n} files written to {}", out.display());
            if gate.is_some() {
                println!("sign-in page: user '{}' (client-side check only – a static site is not access-controlled)", login.user);
            }
        }
        Cmd::Serve { addr, no_browser, login } => {
            let conn = db::open(&cli.db)?;
            let auth = (!login.no_login).then(|| auth::Auth::new(&login.user, &login.password));
            if let Some(a) = &auth {
                println!("sign-in required: user '{}'", login.user);
                if a.uses_defaults() {
                    println!(
                        "warning: default password in use – set EMMY_NOETHER_USER / EMMY_NOETHER_PASSWORD before \
                         serving beyond this machine"
                    );
                }
            }
            let app = web::router(conn, auth);
            let listener = tokio::net::TcpListener::bind(&addr)
                .await
                .with_context(|| format!("cannot listen on {addr} (is the server already running? try another --addr)"))?;
            let url = browser::visit_url(listener.local_addr()?);
            println!("emmy-noether: {url}  (database {})", cli.db.display());
            // the socket already accepts connections, so the page cannot load too early
            if !no_browser && browser::should_open() {
                browser::open(url);
            }
            axum::serve(listener, app).await?;
        }
    }
    Ok(())
}
