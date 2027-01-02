//! `emmy-noether` – calibration-history analytics.
//!
//!     emmy-noether                                # start and open the browser
//!     emmy-noether import data/ibm_fez.csv --db noether.db
//!     emmy-noether import lab.csv --profile trapped-ion --db noether.db
//!     emmy-noether serve --db noether.db          # http://localhost:8080
//!     emmy-noether export --db noether.db --out site   # static site
//!     emmy-noether overlay data/ibm_fez.csv --out signals          # for compilers
//!     emmy-noether check data/ibm_fez.csv --device ibm_fez --baseline 2026-12-01 --run 2026-12-08

use std::io::ErrorKind;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use emmy_noether_server::{analysis, audit, auth, browser, db, export, hash, import, launch, mail, profiles, signal, site, views, web};
use emmy_noether_signal::{decide, Decision, FileHash, Policy, Receipt, RECEIPT_SCHEMA};

#[derive(Parser)]
#[command(name = "emmy-noether", version, about = "Calibration-history analytics for quantum processors")]
struct Cli {
    /// SQLite database file, created if missing [default: noether.db in the user's data folder]
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    /// Without a command the web interface starts (as with `serve`)
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Analyse a CSV or Excel file (backend, calibrated_at, qubit, param, value)
    /// and store the results; replaces earlier data of the same backends.
    Import {
        csv: PathBuf,
        /// Platform profile: superconducting, trapped-ion, neutral-atom,
        /// auto (from the quantities in the file), or a path to a TOML file
        #[arg(long, default_value = "superconducting")]
        profile: String,
        /// Override the penalty factor k in k * sigma^2 * ln(n) of the level-shift detection
        #[arg(long)]
        penalty: Option<f64>,
    },
    /// Add readings of a device (cryostat, laser, electronics) or a log with
    /// dates and texts, to compare them with its device-wide events.
    ImportContext {
        /// CSV or spreadsheet with a time column and either numbers or texts
        file: PathBuf,
        /// Device the data belong to; needed if several devices are imported
        #[arg(long)]
        device: Option<String>,
    },
    /// Check whether a calibration history is good enough for conclusions.
    /// Writes one report per device as HTML (to read, print) and JSON.
    Audit {
        /// CSV or Excel file with the standard columns
        file: PathBuf,
        /// Folder for the reports
        #[arg(long, default_value = ".")]
        out: PathBuf,
        /// Platform profile, as for import
        #[arg(long, default_value = "auto")]
        profile: String,
        /// Exit with an error if a device fails (for automatic checks)
        #[arg(long)]
        strict: bool,
    },
    /// Write per-qubit signals for compilers and job queues: risk score, recent
    /// shifts, effective number of measurements. One file per device.
    Overlay {
        /// CSV or Excel file with the standard columns
        file: PathBuf,
        /// Folder for the files overlay-<device>.json / .parquet
        #[arg(long, default_value = ".")]
        out: PathBuf,
        #[arg(long, value_enum, default_value = "json")]
        format: Format,
        /// Platform profile, as for import
        #[arg(long, default_value = "auto")]
        profile: String,
    },
    /// Say whether an overlay may be used, or why the snapshot has to be used
    /// instead. Exit status 0: use it, 5: use the snapshot.
    VerifyOverlay {
        /// JSON file written by `overlay`
        file: PathBuf,
        #[arg(long)]
        device: String,
        /// Oldest acceptable calibration, e.g. 48h or 3d
        #[arg(long, default_value = "48h")]
        max_age: String,
        /// Smallest acceptable share of qubits with enough data
        #[arg(long, default_value_t = 0.5)]
        min_usable: f64,
    },
    /// Did the device change between two benchmark runs? Prints JSON.
    /// Exit status 0: no sign of it, 3: yes, 4: the data do not allow an answer.
    Check {
        /// CSV or Excel file with the standard columns
        file: PathBuf,
        #[arg(long)]
        device: String,
        /// Time of the run compared with (UTC; a date alone means the end of that day)
        #[arg(long)]
        baseline: String,
        /// Time of the run in question
        #[arg(long)]
        run: String,
        /// Qubits the benchmark uses, e.g. 3,4,5: changes on them count even if they are alone
        #[arg(long, value_delimiter = ',')]
        qubits: Vec<u32>,
        /// Platform profile, as for import
        #[arg(long, default_value = "auto")]
        profile: String,
    },
    /// Write a receipt to enclose with a benchmark result: did the device
    /// change, what would the data have shown, and from which files and settings
    /// does this follow. As JSON, and as text in Markdown.
    Receipt {
        /// CSV or Excel file with the standard columns
        file: PathBuf,
        #[arg(long)]
        device: String,
        /// Time of the benchmark run (UTC; a date alone means the end of that day)
        #[arg(long)]
        run: String,
        /// Time of the run compared with
        #[arg(long, conflicts_with = "days")]
        baseline: Option<String>,
        /// Without a baseline: compare with the state this many days before the run
        #[arg(long, default_value_t = 14)]
        days: u32,
        /// Qubits the benchmark uses, e.g. 3,4,5
        #[arg(long, value_delimiter = ',')]
        qubits: Vec<u32>,
        /// Files of the benchmark (results, circuits), recorded with their SHA-256
        #[arg(long)]
        attach: Vec<PathBuf>,
        /// JSON file to write; the text goes next to it as .md
        #[arg(long, default_value = "receipt.json")]
        out: PathBuf,
        /// Platform profile, as for import
        #[arg(long, default_value = "auto")]
        profile: String,
    },
    /// Compute a receipt again from the calibration history and compare.
    /// Exit status 0: confirmed, 6: not confirmed.
    VerifyReceipt {
        /// JSON file written by `receipt`
        receipt: PathBuf,
        /// The calibration history the receipt was made from
        #[arg(long)]
        input: PathBuf,
        /// Files of the benchmark to compare with the recorded ones
        #[arg(long)]
        attach: Vec<PathBuf>,
        /// TOML file, if the receipt was made with a profile of your own
        #[arg(long)]
        profile: Option<String>,
    },
    /// List the built-in platform profiles and their quantities.
    Profiles,
    /// Write all pages and data as static files (for GitHub Pages and similar hosts).
    Export {
        /// Output directory
        #[arg(long, default_value = "site")]
        out: PathBuf,
        /// Notice shown above the data on every page
        #[arg(long, default_value = "")]
        banner: String,
        /// Folder with the browser build (see wasm/build.sh): adds an upload
        /// page that analyses files inside the visitor's browser
        #[arg(long, value_name = "DIR")]
        browser_import: Option<PathBuf>,
        #[command(flatten)]
        login: LoginArgs,
    },
    /// Start the web interface and open it in the default browser.
    Serve {
        #[arg(long, default_value = DEFAULT_ADDR)]
        addr: String,
        /// Do not open the browser
        #[arg(long)]
        no_browser: bool,
        #[command(flatten)]
        login: LoginArgs,
        #[command(flatten)]
        accounts: AccountArgs,
    },
    /// List or delete the accounts created on the registration page.
    Users {
        #[command(subcommand)]
        cmd: UsersCmd,
    },
}

#[derive(Subcommand)]
enum UsersCmd {
    List,
    /// Delete an account and sign it out; the address can then register again
    Remove {
        email: String,
        /// Also delete its calibration data, unless another account uses them
        #[arg(long)]
        delete_data: bool,
    },
    /// Let an account work with the data of another one, e.g. for colleagues
    Share {
        email: String,
        /// Account whose data both will use
        #[arg(long)]
        with: String,
    },
}

/// Accounts that visitors create themselves.
#[derive(clap::Args)]
struct AccountArgs {
    /// No registration page
    #[arg(long)]
    no_sign_up: bool,
    /// Mail server, e.g. smtps://user:password@mail.example.org or
    /// smtp://user:password@mail.example.org:587?tls=required (prefer the environment variable)
    #[arg(long, env = "EMMY_NOETHER_SMTP_URL", hide_env_values = true)]
    smtp_url: Option<String>,
    /// Sender, e.g. "Emmy Noether <noreply@example.org>"
    #[arg(long, env = "EMMY_NOETHER_MAIL_FROM")]
    mail_from: Option<String>,
    /// Address under which users reach this installation, for the link in the mail
    #[arg(long, env = "EMMY_NOETHER_PUBLIC_URL")]
    public_url: Option<String>,
    /// Accept only addresses of these domains, e.g. example.org,lab.example.com
    #[arg(long, env = "EMMY_NOETHER_SIGN_UP_DOMAINS", value_delimiter = ',')]
    sign_up_domains: Vec<String>,
    /// Put the password into the mail (not recommended: it stays readable in the mailbox)
    #[arg(long, env = "EMMY_NOETHER_MAIL_PASSWORD", value_parser = clap::builder::FalseyValueParser::new())]
    mail_password: bool,
}

impl AccountArgs {
    /// `None`: no registration and no new passwords. Without a mail server it exists on this
    /// computer only, and the mails are saved in `folder`.
    fn sign_up(self, address: std::net::SocketAddr, folder: PathBuf) -> Result<Option<auth::SignUp>> {
        let mailer = match &self.smtp_url {
            Some(url) => mail::Mailer::smtp(url, self.mail_from.as_deref().context("--mail-from is missing: sender of the mails")?)?,
            None if address.ip().is_loopback() => mail::Mailer::folder(folder),
            None => return Ok(None),
        };
        let public_url = match self.public_url {
            Some(u) if u.starts_with("https://") || u.starts_with("http://") => u.trim_end_matches('/').to_string(),
            Some(u) => anyhow::bail!("--public-url must start with https:// or http:// (is: {u})"),
            None if address.ip().is_loopback() => browser::visit_url(address).trim_end_matches('/').to_string(),
            None => anyhow::bail!("--public-url is missing: the address users see, for the link in the mail"),
        };
        let domains = self.sign_up_domains.iter().map(|d| d.trim().trim_start_matches('@').to_lowercase()).filter(|d| !d.is_empty()).collect();
        Ok(Some(auth::SignUp { open: !self.no_sign_up, mailer, public_url, domains, mail_password: self.mail_password }))
    }
}

#[derive(Clone, Copy, PartialEq, clap::ValueEnum)]
enum Format {
    Json,
    Parquet,
    Both,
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

const DEFAULT_ADDR: &str = "127.0.0.1:8080";

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    // started without a command, typically by a double click
    let launched = cli.cmd.is_none();
    match run(cli, launched).await {
        Ok(code) => std::process::ExitCode::from(code),
        Err(e) => {
            eprintln!("Error: {e:?}");
            if launched {
                launch::wait_for_enter();
            }
            std::process::ExitCode::FAILURE
        }
    }
}

/// Database to use; the default lives in the user's data folder, so that every
/// way of starting the program sees the same data.
fn db_path(arg: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = arg {
        return Ok(p);
    }
    let p = launch::default_db();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    if p.as_path() != std::path::Path::new("noether.db") && std::path::Path::new("noether.db").exists() {
        println!("note: using {}; for the noether.db in this folder add --db noether.db", p.display());
    }
    Ok(p)
}

/// Records of a file in the standard format, the profile, and the hash of the file.
fn read(file: &std::path::Path, profile: &str) -> Result<(Vec<analysis::Record>, profiles::Profile, String)> {
    let data = std::fs::read(file).with_context(|| format!("cannot open {}", file.display()))?;
    let records = import::parse_file(&data).with_context(|| format!("cannot read {}", file.display()))?;
    let profile = match profile {
        "auto" => profiles::Profile::detect(records.iter().map(|r| r.param.as_str())),
        p => profiles::Profile::load(p)?,
    };
    Ok((records, profile, hash::sha256_hex(&data)))
}

fn file_hashes(files: &[PathBuf]) -> Result<Vec<FileHash>> {
    let one = |f: &PathBuf| -> Result<FileHash> {
        let data = std::fs::read(f).with_context(|| format!("cannot open {}", f.display()))?;
        Ok(FileHash { name: signal::file_name(&f.display().to_string()), sha256: hash::sha256_hex(&data) })
    };
    let mut out = files.iter().map(one).collect::<Result<Vec<_>>>()?;
    out.sort_by(|a, b| a.name.cmp(&b.name));
    if let Some(w) = out.windows(2).find(|w| w[0].name == w[1].name) {
        anyhow::bail!("two attached files are called {}", w[0].name);
    }
    Ok(out)
}

/// Replaces a file in one step, so that a reader never sees half of it.
fn replace_file(path: &std::path::Path, data: &[u8]) -> Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    std::fs::write(&tmp, data)
        .and_then(|_| std::fs::rename(&tmp, path))
        .with_context(|| format!("cannot write {}", path.display()))
}

/// Time of a run; a date alone means the end of that day.
fn run_time(text: &str) -> Result<chrono::DateTime<chrono::Utc>> {
    let t = analysis::parse_time(text).with_context(|| format!("'{text}' is not a time (use e.g. 2026-12-24T06:00Z)"))?;
    Ok(if text.trim().len() == 10 { t + chrono::Duration::seconds(86_399) } else { t })
}

/// Ctrl+C or, on Unix, SIGTERM (`docker stop`, systemd). A program that runs
/// as process 1 of a container has to handle both itself.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = term.recv() => return,
                _ = tokio::signal::ctrl_c() => return,
            }
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// Exit status 0, or the one a command uses for its answer (see `Check`, `VerifyOverlay`).
async fn run(cli: Cli, launched: bool) -> Result<u8> {
    // `serve` with its defaults, including those from the environment
    let cmd = match cli.cmd {
        Some(c) => c,
        None => Cli::parse_from(["emmy-noether", "serve"]).cmd.expect("serve is a command"),
    };
    match cmd {
        Cmd::Import { csv, profile, penalty } => {
            let db = db_path(cli.db)?;
            let mut settings = analysis::Settings::default();
            if let Some(k) = penalty {
                settings.penalty_factor = k;
            }
            let t = std::time::Instant::now();
            let data = std::fs::read(&csv).with_context(|| format!("cannot open {}", csv.display()))?;
            let (records, columns) = import::parse_described(&data).with_context(|| format!("cannot read {}", csv.display()))?;
            let prof = match profile.as_str() {
                "auto" => profiles::Profile::detect(records.iter().map(|r| r.param.as_str())),
                p => profiles::Profile::load(p)?,
            };
            let conn = std::sync::Mutex::new(db::open(&db)?);
            let s = import::run(&conn, &audit::Source::new(&csv.display().to_string(), &data, columns), &records, &prof, &settings)?;
            println!(
                "{} rows -> {} series, {} level shifts ({} device-wide, {} local) in {:.1} s -> {}  [profile {}]",
                s.rows,
                s.series,
                s.sync + s.local,
                s.sync,
                s.local,
                t.elapsed().as_secs_f64(),
                db.display(),
                s.profile
            );
            if !s.unknown.is_empty() {
                println!("note: quantities not in profile '{}' were analysed without direction: {}", s.profile, s.unknown.join(", "));
            }
            for w in &s.warnings {
                println!("warning: {w}");
            }
            if !s.skipped.is_empty() {
                println!("note: no usable values for: {}", s.skipped.join(", "));
            }
        }
        Cmd::ImportContext { file, device } => {
            let db = db_path(cli.db)?;
            let data = std::fs::read(&file).with_context(|| format!("cannot open {}", file.display()))?;
            let up = import::Upload { name: file.display().to_string(), data };
            let conn = std::sync::Mutex::new(db::open(&db)?);
            let s = import::context_file(&conn, &up, device.as_deref())?;
            println!("{} -> {}: {} channels, {} log entries", file.display(), s.backends.join(", "), s.channels.len(), s.notes);
            for (name, n) in &s.channels {
                println!("  {name}: {n} changes");
            }
            if !s.skipped.is_empty() {
                println!("note: too few readings for: {}", s.skipped.join(", "));
            }
        }
        Cmd::Audit { file, out, profile, strict } => {
            let data = std::fs::read(&file).with_context(|| format!("cannot open {}", file.display()))?;
            let (records, columns) = import::parse_described(&data).with_context(|| format!("cannot read {}", file.display()))?;
            let prof = match profile.as_str() {
                "auto" => profiles::Profile::detect(records.iter().map(|r| r.param.as_str())),
                p => profiles::Profile::load(p)?,
            };
            let conn = std::sync::Mutex::new(db::open_in_memory()?);
            let source = audit::Source::new(&file.display().to_string(), &data, columns);
            let s = import::run(&conn, &source, &records, &prof, &analysis::Settings::default())?;
            std::fs::create_dir_all(&out).with_context(|| format!("cannot create {}", out.display()))?;
            let conn = conn.lock().unwrap();
            let mut failed = false;
            for (name, html, a) in export::audit_files(&conn, &s.backends)? {
                let base = out.join(name);
                for (ext, text) in [("html", html), ("json", serde_json::to_string_pretty(&a)?)] {
                    let path = base.with_extension(ext);
                    std::fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))?;
                }
                let n = |v: audit::Verdict| a.series.iter().filter(|s| s.verdict == v).count();
                println!(
                    "{}: {:?} ({} pass, {} warn, {} fail) -> {}.html, .json",
                    a.device,
                    a.verdict,
                    n(audit::Verdict::Pass),
                    n(audit::Verdict::Warn),
                    n(audit::Verdict::Fail),
                    base.display()
                );
                failed |= a.verdict == audit::Verdict::Fail;
            }
            if strict && failed {
                anyhow::bail!("the data of at least one device are not good enough for conclusions");
            }
        }
        Cmd::Overlay { file, out, format, profile } => {
            let (records, profile, sha) = read(&file, &profile)?;
            let all = signal::overlays(&records, &profile, &analysis::Settings::default(), &sha, chrono::Utc::now())?;
            std::fs::create_dir_all(&out).with_context(|| format!("cannot create {}", out.display()))?;
            for o in all {
                let base = out.join(format!("overlay-{}", views::slug(&o.device)));
                if format != Format::Parquet {
                    replace_file(&base.with_extension("json"), (serde_json::to_string_pretty(&o)? + "\n").as_bytes())?;
                }
                if format != Format::Json {
                    replace_file(&base.with_extension("parquet"), &signal::parquet(&o)?)?;
                }
                println!(
                    "{}: {} of {} qubits rated, {} with a recent shift, {} recent device-wide shifts, data until {} -> {}",
                    o.device,
                    o.qubits.iter().filter(|q| q.usable).count(),
                    o.qubits.len(),
                    o.qubits.iter().filter(|q| q.recent_shift).count(),
                    o.device_shifts.len(),
                    o.data_until.format("%Y-%m-%d %H:%M UTC"),
                    base.display(),
                );
            }
        }
        Cmd::VerifyOverlay { file, device, max_age, min_usable } => {
            let policy = Policy { max_age: chrono::Duration::seconds(profiles::parse_duration(&max_age)?), min_usable };
            match decide(std::fs::read_to_string(&file), &device, &policy, chrono::Utc::now()) {
                Decision::Overlay(o) => println!("overlay: {:.0} % of the qubits rated, data until {}", 100.0 * o.usable_share(), o.data_until.to_rfc3339()),
                Decision::Snapshot(reason) => {
                    println!("snapshot: {reason}");
                    return Ok(5);
                }
            }
        }
        Cmd::Check { file, device, baseline, run, qubits, profile } => {
            let (records, profile, _) = read(&file, &profile)?;
            let c = signal::check_run(&records, &device, &profile, &analysis::Settings::default(), run_time(&baseline)?, run_time(&run)?, &qubits)?;
            println!("{}", serde_json::to_string_pretty(&c)?);
            return Ok(c.verdict.exit_code());
        }
        Cmd::Receipt { file, device, run, baseline, days, qubits, attach, out, profile } => {
            let (records, profile, sha256) = read(&file, &profile)?;
            let source = audit::Source { name: file.display().to_string(), sha256, ..Default::default() };
            let run = run_time(&run)?;
            let baseline = match baseline {
                Some(b) => run_time(&b)?,
                None => run - chrono::Duration::days(days.into()),
            };
            let now = chrono::Utc::now();
            let r = signal::receipt(&records, &source, &device, &profile, &analysis::Settings::default(), baseline, run, &qubits, file_hashes(&attach)?, now)?;
            let text = signal::receipt_text(&r);
            replace_file(&out, (serde_json::to_string_pretty(&r)? + "\n").as_bytes())?;
            replace_file(&out.with_extension("md"), text.as_bytes())?;
            println!("{text}\n-> {}, .md", out.display());
        }
        Cmd::VerifyReceipt { receipt, input, attach, profile } => {
            let text = std::fs::read_to_string(&receipt).with_context(|| format!("cannot open {}", receipt.display()))?;
            let v: serde_json::Value = serde_json::from_str(&text).context("the receipt is not a JSON file")?;
            if v["schema"] != RECEIPT_SCHEMA {
                anyhow::bail!("the file has schema {}, this program reads \"{RECEIPT_SCHEMA}\"", v["schema"]);
            }
            let r: Receipt = serde_json::from_value(v).context("the receipt is incomplete")?;
            let (records, profile, sha256) = read(&input, profile.as_deref().unwrap_or(&r.profile))?;
            let source = audit::Source { name: input.display().to_string(), sha256, ..Default::default() };
            let files = file_hashes(&attach)?;
            let problems = signal::verify_receipt(&r, &records, &source, &profile, &analysis::Settings::default(), &files)?;
            for p in &problems {
                println!("not confirmed: {p}");
            }
            if !problems.is_empty() {
                return Ok(6);
            }
            println!("confirmed: computed again from {}, same result", input.display());
            for a in r.attachments.iter().filter(|a| !files.iter().any(|f| f.name == a.name)) {
                println!("not checked: {} (add --attach)", a.name);
            }
        }
        Cmd::Users { cmd } => {
            let conn = db::open(&db_path(cli.db)?)?;
            let folder = auth::space_folder(&conn);
            match cmd {
                UsersCmd::List => {
                    for u in auth::users(&conn)? {
                        let since = chrono::DateTime::from_timestamp(u.created_at, 0).map(|t| t.format("%Y-%m-%d").to_string()).unwrap_or_default();
                        let state = if u.confirmed { "active" } else { "not confirmed" };
                        println!("{}  {since}  {state}  {}", u.email, auth::space_file(&folder, &u.space)?.display());
                    }
                }
                UsersCmd::Remove { email, delete_data } => {
                    let data = auth::remove_user(&conn, &email)?.map(|s| auth::space_file(&folder, &s)).transpose()?;
                    println!("removed: {email}");
                    match data.filter(|f| f.exists()) {
                        Some(f) if delete_data => {
                            std::fs::remove_file(&f).with_context(|| format!("cannot delete {} (stop the server first)", f.display()))?;
                            for end in ["-wal", "-shm"] {
                                let _ = std::fs::remove_file(format!("{}{end}", f.display()));
                            }
                            println!("its data were deleted");
                        }
                        Some(f) => println!("its data are still there: {}", f.display()),
                        None if delete_data => println!("no data deleted: there are none, or another account uses them"),
                        None => {}
                    }
                }
                UsersCmd::Share { email, with } => {
                    let old = auth::share(&conn, &email, &with)?.map(|s| auth::space_file(&folder, &s)).transpose()?;
                    println!("{email} now works with the data of {with}");
                    if let Some(f) = old.filter(|f| f.exists()) {
                        println!("its former data are still there: {}", f.display());
                    }
                }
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
        Cmd::Export { out, banner, browser_import, login } => {
            let conn = db::open(&db_path(cli.db)?)?;
            let gate = (!login.no_login).then(|| auth::static_token(&login.user, &login.password));
            let signed = gate.is_some();
            let options = site::Options { banner, gate, ..Default::default() };
            let n = export::export(&conn, &out, options, browser_import.as_deref())?;
            println!("{n} files written to {}", out.display());
            if signed {
                println!("sign-in page: user '{}' (client-side check only – a static site is not access-controlled)", login.user);
            }
        }
        Cmd::Serve { addr, no_browser, login, accounts } => {
            if launched {
                let running = DEFAULT_ADDR.parse()?;
                if launch::is_running(running) {
                    let url = browser::visit_url(running);
                    println!("already running: {url}");
                    browser::open_and_wait(&url)?;
                    return Ok(0);
                }
            }
            let db = db_path(cli.db)?;
            let conn = db::open(&db).with_context(|| format!("cannot open the database {}", db.display()))?;
            let mut auth = (!login.no_login).then(|| auth::Auth::new(&login.user, &login.password));
            if let Some(a) = &auth {
                println!("sign-in required: user '{}'", login.user);
                if a.uses_defaults() {
                    println!(
                        "warning: default password in use – set EMMY_NOETHER_USER / EMMY_NOETHER_PASSWORD before \
                         serving beyond this machine"
                    );
                }
            }
            let listener = match tokio::net::TcpListener::bind(&addr).await {
                // port taken by another program: any free one will do after a double click
                Err(e) if launched && matches!(e.kind(), ErrorKind::AddrInUse | ErrorKind::PermissionDenied) => {
                    tokio::net::TcpListener::bind("127.0.0.1:0").await?
                }
                other => other.with_context(|| {
                    format!("cannot listen on {addr} (is the server already running? try another --addr)")
                })?,
            };
            if let Some(a) = auth.take() {
                let sign_up = accounts.sign_up(listener.local_addr()?, std::path::absolute(db.with_file_name("mails"))?)?;
                match &sign_up {
                    None => println!("registration: off"),
                    Some(s) if !s.open => println!("registration: off; existing accounts can reset their password"),
                    Some(s) => {
                        if let Some(d) = s.mailer.saved_to() {
                            println!("registration: on, without a mail server; mails are saved in {}", d.display());
                        } else if s.domains.is_empty() {
                            println!("registration: on for every email address (limit it with --sign-up-domains)");
                        } else {
                            println!("registration: on for {}", s.domains.join(", "));
                        }
                    }
                }
                auth = Some(a.with_sign_up(sign_up));
            }
            let app = web::router(conn, auth);
            let url = browser::visit_url(listener.local_addr()?);
            println!("emmy-noether: {url}  (database {})", db.display());
            // the socket already accepts connections, so the page cannot load too early
            if launched {
                println!("Keep this window open while you work; closing it stops Emmy Noether.");
            }
            if !no_browser && browser::should_open(launched) {
                browser::open(url);
            }
            // dropping the server on a signal is safe: SQLite commits are atomic
            tokio::select! {
                r = axum::serve(listener, app) => r?,
                _ = stop_signal() => println!("stopped"),
            }
        }
    }
    Ok(0)
}
