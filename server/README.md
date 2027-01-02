# emmy-noether – calibration-history web app (v0.6, demo)

Reads the calibration history of a quantum processor, finds level shifts,
separates device-wide events from local qubit anomalies, and shows the fleet
in a browser. One binary, all assets compiled in, runs without internet
access – the calibration data never leave the machine.

## Install

Ready-to-run programs for Linux, Windows and macOS are attached to the
[releases](https://github.com/csae1152/emmy-noether/releases): download,
extract, double-click `emmy-noether` (Linux: `./emmy-noether`). Nothing else
has to be installed. The programs are not signed yet, so Windows and macOS warn
about an unknown developer on the first start; `README.txt` in the archive
says how to continue.

With Docker:

```bash
docker run -d --name emmy-noether -p 127.0.0.1:8080:8080 -v emmy-noether:/data \
  -e EMMY_NOETHER_USER=lab -e EMMY_NOETHER_PASSWORD='a long passphrase' \
  ghcr.io/csae1152/emmy-noether
```

Then open <http://127.0.0.1:8080>. The database lives in the volume
`emmy-noether`. `-p 8080:8080` would make the app reachable from other
machines: set your own password first and put HTTPS in front.

## Run

From source:

```bash
cargo build --release -p emmy-noether-server
./target/release/emmy-noether
```

Started without a command (a double click works too), the program opens the
web interface in the default browser. Data come in through **Import data**:
choose a CSV file and, if needed, the platform. If the program is already
running, a second start only opens the browser; if port 8080 is taken by
another program, a free port is used.

**File formats:** CSV (comma, semicolon or tab; decimal comma with the latter
two; UTF-8, UTF-16 or Latin-1), Excel (`.xlsx`, `.xls`) and OpenDocument
(`.ods`). Files with the columns `backend, calibrated_at, qubit, param, value`
(the format of `benchmarks/stage1/fetch_ibm_history.py`, any order, extra
columns allowed) are imported right away; the import page lists the quantities
and units.

All other files lead to a page where the columns and units are assigned. The
program proposes an assignment from the names and the size of the values. It
handles three layouts:

| Layout | Example |
|---|---|
| one row per value | `device, timestamp, qubit, metric, value` |
| one row per qubit and time | `Date, Qubit, T1 (us), Readout error (%)` |
| one row per time | `Date, T1 Q0 (us), T1 Q1 (us)` |

Units (s to ns, Hz to GHz, %) are converted on import. A typical value outside
the usual range of a quantity leads to a warning, e.g. T1 in microseconds in a
column declared as seconds. Every row needs a calibration time: ISO dates,
`31.01.2026 06:00`, `1/31/2026 6:00 PM` (only if day and month can be told
apart), Unix time or Excel dates.

An import replaces the earlier data of the devices in the file. Uploads are
limited to 256 MB; larger files go through the command line, which accepts the
standard columns only.

The database is `noether.db` in the user's data folder:

| System | Folder |
|---|---|
| Linux | `~/.local/share/emmy-noether` (or `$XDG_DATA_HOME/emmy-noether`) |
| Windows | `%LOCALAPPDATA%\Emmy Noether` |
| macOS | `~/Library/Application Support/Emmy Noether` |

`--db FILE` selects another database, for every command.

### Command line

```bash
./target/release/emmy-noether import benchmarks/stage1/data/ibm_fez.csv --db noether.db
./target/release/emmy-noether serve --db noether.db      # --addr, --no-browser, ...
```

`serve` also opens the browser, except with `--no-browser`, from a script or
service, over SSH, or on a Linux machine without a display.

Synthetic demo data (needs the Python environment of
`benchmarks/stage1/README.md`):

```bash
source ~/venvs/noether/bin/activate
python benchmarks/stage1/make_demo_data.py --out demo.csv
./target/release/emmy-noether import demo.csv --db demo.db
./target/release/emmy-noether serve --db demo.db
```

## Sign-in

`serve` asks for a user name and password before showing anything (default
user `emmynoether`, password `emmynoether`). Set your own before the app is
reachable from other machines:

```bash
export EMMY_NOETHER_USER=lab
export EMMY_NOETHER_PASSWORD='a long passphrase'
./target/release/emmy-noether serve --db noether.db --addr 0.0.0.0:8080
```

(`--user` / `--password` also work, but end up in the shell history;
`--no-login` turns the sign-in off.) Sessions are random tokens in an
HttpOnly cookie. They end after 8 days or on sign-out and survive a restart; a
new password of this account ends its sessions. Failed attempts are delayed. Without HTTPS the password
travels in clear text – put a reverse proxy with TLS in front for anything
beyond a local network.

### Accounts

*Create Account* on the sign-in page asks for an email address and a password and
sends a mail with the access data and a link to the sign-in page. The first
sign-in through this link activates the account, so nobody can use an address
that is not theirs. The address of the signed-in user is shown at the top of every page.

**Every account has its own data**, in a database file of its own
(`<database>-accounts/…db`), so customers on one server do not see each other's devices.
The account from `EMMY_NOETHER_USER` works on the main database; it does not see the data of
the accounts in the app, but whoever can read the files of the server can. Colleagues who
should work with the same data are put together with `users share`.

```bash
export EMMY_NOETHER_SMTP_URL='smtps://user:password@mail.example.org'   # or smtp://…:587?tls=required
export EMMY_NOETHER_MAIL_FROM='Emmy Noether <noreply@example.org>'
export EMMY_NOETHER_PUBLIC_URL='https://emmy.example.org'               # for the link in the mail
export EMMY_NOETHER_SIGN_UP_DOMAINS='example.org'                       # optional
```

Special characters in the SMTP password must be URL-encoded (`@` → `%40`). Without a
mail server, registration works on one's own computer only: the mails are saved as files
in the folder `mails` next to the database. On other addresses it is then off;
`--no-sign-up` turns off new accounts everywhere.

The mail says "the one you chose" instead of the password. `EMMY_NOETHER_MAIL_PASSWORD=1`
puts the password itself into the mail. Better leave that off: mails are stored
unencrypted for years, and many people use a password more than once.

```bash
emmy-noether users list                                            # with the file of each account
emmy-noether users share bob@example.org --with ada@example.org    # bob works with ada's data
emmy-noether users remove ada@example.org --delete-data            # without the option the data stay
emmy-noether import data.csv --db noether-accounts/<file>.db       # import for an account
```

*Forgot password?* sends a link to set a new password. It is valid for one hour and once,
and ends all sessions of the account. It also works with `--no-sign-up` if a mail server is
set up. The password of the main account is set with `EMMY_NOETHER_PASSWORD` only.

Back up the main database **and** the folder `…-accounts`.

Passwords are stored as Argon2id hashes, tokens as SHA-256. The database then contains
personal data (email addresses).

The static export gets the same sign-in page, without accounts, but a static site has no
server, so the check runs in the browser against a SHA-256 of
`user:password`. That keeps casual visitors out of a demo; it is **not** access
control – every page and data file can still be fetched directly. Never put
data that must stay private on a static host.

Static export (no server needed, e.g. for GitHub Pages):

```bash
./target/release/emmy-noether --db demo.db export --out site --banner "Demo data"   # --no-login: open site
cd site && python3 -m http.server 8090      # check locally: http://localhost:8090
```

With `--open-demo`, the site has no sign-in. It begins with a start page that
shows the features and a button to the data; `login.html` leads there as well.

The workflow `.github/workflows/pages.yml` exports such an open demo with
synthetic data on every push to `main` and publishes it on GitHub Pages.

## Data audit

Every import also checks whether the calibration history is good enough for
conclusions. The page *Data audit* rates the data, not the qubits:

- pass / warn / fail per qubit and quantity, with the reason: too short, gaps,
  interrupted, contradicting or impossible values, implausible unit, outliers,
  values copied over several days
- level shifts: how many a stricter detection confirms, and how many false ones
  to expect in simulated series of the same length and persistence
- statistical power: the smallest change the detection finds with 80 %
  probability, and the length needed for a change of two standard deviations
- audit trail: checksums of file, configuration and result, assignment of the
  columns, program version, seed

The report can be printed or saved as PDF, and downloaded as JSON (schema
`emmy-noether-audit/1`). The same file with the same configuration and program
version gives the same result checksum, on the command line, in the server and
in the browser version. Devices imported before version 0.6 need a new import.

Without the web interface, e.g. in a nightly job:

```bash
./target/release/emmy-noether audit lab.csv --out reports            # HTML and JSON per device
./target/release/emmy-noether audit lab.csv --out reports --strict   # exit code 1 if a device fails
```

The limits are in the report and in `server/src/audit.rs`. The simulated noise
has the persistence estimated from the data, so for very short series (no
estimate possible) independent noise is assumed.

## Signals for compilers and CI

`emmy-noether overlay` writes per-qubit signals as JSON or Parquet,
`verify-overlay` says whether they may be used, and `check` tells whether the
device changed between two benchmark runs. `receipt` puts that answer, what the
data could have shown, and the hashes of all files into a document to enclose
with a benchmark result. See [`signal/README.md`](../signal/README.md).

The app shows the same on the pages *Compiler signals* and *Receipt*. On the
latter, two times and the qubits used are enough; the receipt is a JSON file.
For this, the database keeps the imported measurements of every device (since
0.6; import older files again). They can be downloaded in the standard format, and
`emmy-noether verify-receipt receipt-….json --input history-….csv` confirms a
receipt from the app. In a static export, the page shows one example; for files
analysed in the browser, the runs can be chosen.

## What else changed: cryostat, laser, log

Files without qubits are context for the calibration history of a device that
is already imported: readings over time (`Time, MXC temperature (mK), ...`, or
one row per value) and logs (`Time, Entry`). Upload them like any other file,
or

```bash
./target/release/emmy-noether import-context cryostat.csv --device my_device --db noether.db
./target/release/emmy-noether import-context log.csv --device my_device --db noether.db
```

The page *Level shifts* then shows the readings below the shifts of the qubits
and lists for every device-wide event what changed within the profile's
`sync_window`: steps and short excursions of a reading, and log entries.
Slow drifts are not counted as changes.

Coincidence is not cause, and a reading that changes often is near every event.
So every source gets the probability of matching at least as many events by
chance: its changes, widened by the window, cover a share *c* of the period;
the number of matches of *n* events is then binomial (*n*, *c*). The value is
corrected for the number of sources (Šidák); below 5 % the source is marked
*more than chance*. One event is rarely enough for that. The log counts as one
source, whatever the entries say.

A new import of a reading replaces the earlier one of the same name; log
entries are added. Both stay when the calibration history is imported again.

Synthetic example with known relations: `benchmarks/stage1/make_demo_context.py`.

## Platforms

The analysis is configured per hardware platform by a profile. Three are
built in (`emmy-noether profiles` lists them):

| Profile | Platform | Resolution | Minimum segment | Quantities (examples) |
|---|---|---|---|---|
| `superconducting` (default) | transmons (IBM, …) | 1 day | 20 days | T1, T2, readout / gate errors, frequency |
| `trapped-ion` | ion traps | 6 h | 5 days | 1q/2q gate fidelity, SPAM error, Rabi frequency, frequency offset, heating rate, T2 |
| `neutral-atom` | Rydberg arrays | 6 h | 5 days | loading probability, atom loss, rearrangement success, CZ fidelity, Rydberg Rabi frequency |

```bash
./target/release/emmy-noether import lab.csv --profile trapped-ion --db lab.db
./target/release/emmy-noether import lab.csv --profile ./my_lab.toml --db lab.db   # own profile
```

A profile (see `server/profiles/*.toml`) sets the time resolution, the gap and
segment limits, the window for device-wide events, and for every quantity:

- `transform`: `log` (errors, coherence times, heating rates), `logit`
  (fidelities and probabilities in (0, 1) – a drop from 0.999 to 0.998 is as
  visible as one from 0.99 to 0.98), or `none` (frequencies, offsets)
- `direction`: `higher` / `lower` is better, or `neutral` (frequency moves are
  neither good nor bad – shown as ▲/▼ and coloured by size only)
- display `unit` and `scale`

Quantities a profile does not know are still analysed (log if positive,
neutral) and listed after the import, so a new lab can start with the closest
profile and refine it.

Synthetic ion-trap demo (20 ions, three calibrations a day, a device-wide
laser event and a local defect on ion 7):

```bash
python benchmarks/stage1/make_demo_data_ion.py --out /tmp/demo_ion.csv
./target/release/emmy-noether import /tmp/demo_ion.csv --profile trapped-ion --db demo.db
```

Synthetic neutral-atom demo (36 sites, four calibrations a day, a laser event, a
vacuum event and a local defect on site 14):

```bash
python benchmarks/stage1/make_demo_data_atoms.py --out /tmp/demo_atoms.csv
./target/release/emmy-noether import /tmp/demo_atoms.csv --profile neutral-atom --db demo.db
```

Databases from v0.1 are reset on first use (schema change) – import the CSV
files again.

Importing again replaces the data of the backends in the file. Other backends
in the same database stay.

Input columns: `backend, calibrated_at, qubit, param, value`
(`calibrated_at` in ISO 8601; `param` e.g. `t1`, `t2`, `readout_error`, `sx_error`).

## Pages

| Page | Shows |
|---|---|
| Fleet overview | Key figures, status of all series, heatmap of each qubit's deviation from its own median (vertical bands = device-wide events, horizontal streaks = single qubits), watch list |
| Level shifts | All detected shifts on a timeline and in a table, classified as device-wide or local, with size and direction |
| Qubit | Values per quantity (at the profile's resolution) with segment means and detected shifts, status and DFA exponent |

## Method

With the `superconducting` profile the preprocessing is the one of the
Stage 1 analysis and gives identical results (checked on the demo data set:
same change points and exponents in all 96 series, also if half of the values
are repetitions):

- binned series: last calibration per bin (1 day / 6 h), gaps up to the
  profile's `max_gap` interpolated, longer gaps split the series (the longest
  piece is kept)
- transform per quantity (log / logit / none), clipping at median ± 6 robust sd
- shifts, exponent and status use new measurements only: interpolated bins and
  repetitions of the previous value are left out, because they would look like
  long memory (`benchmarks/stage1/README.md`)
- level shifts: binary segmentation with the profile's minimum segment,
  penalty 8 · σ² · ln n with σ the robust spread of the series
  (`emmy_noether_core::level_shift`). Profiles with `refine_shifts = true`
  (ion traps, neutral atoms) run a second pass with σ re-estimated from the
  residuals of the first, so a small shift next to a large one is not missed
  (on persistent noise with H = 0.75: small-shift detection 0 % → 65 %, false
  breaks per series 0.007 in both)
- **device-wide** shift: more qubits shift within the profile's `sync_window`
  than chance explains – at least 3, at least 10 % of the qubits, and above
  the 99.9 % quantile of the Poisson count expected from the other qubits'
  shift rate; otherwise **local**
- status per series: *insufficient data* (< 120 new measurements), *recent shift*
  (shift within `recent_window`), *drifting* (DFA α ≥ 1 after shift removal),
  *persistent* (α > 0.65), *noise only* (otherwise)

## Not yet included

Continuous ingestion, alerts, multiple user accounts and roles, PDF reports, forecasts in the UI
(see `benchmarks/stage1b_forecast`), uncertainty intervals. These follow once a
pilot partner shows which of them matter.

## Code

| File | Content |
|---|---|
| `src/auth.rs`, `templates/login.html`, `templates/register.html`, `templates/password.html`, `static/gate.js` | Sign-in and accounts: sessions, middleware, pages, static-site gate |
| `src/mail.rs`, `templates/mail.html` | Registration mail: SMTP or files |
| `src/site.rs`, `static/local.js`, `../wasm/` | Pages by file name; upload page that runs in the browser |
| `src/history.rs`, `templates/signals.html`, `templates/receipt.html` | Stored measurements, pages for compiler signals and receipts |
| `templates/start.html` | Start page of an open demo |
| `src/audit.rs`, `templates/audit.html` | Data audit: verdicts, power, audit trail |
| `src/context.rs` | Readings and logs: changes, device-wide events, probability by chance |
| `src/table.rs`, `src/mapping.rs`, `templates/assign.html` | Reading CSV and spreadsheets; assignment of columns and units |
| `src/import.rs`, `templates/import.html` | CSV reading and import, shared by command line and upload page |
| `src/launch.rs` | Start without a command: database folder, detection of a running instance |
| `src/browser.rs` | Opens the default browser on `serve` |
| `src/profiles.rs`, `profiles/*.toml` | Platform profiles: resolution, limits, transform and direction per quantity |
| `src/analysis.rs` | Binned series, transform, status, chance-aware event classification |
| `src/db.rs` | SQLite schema and queries |
| `src/views.rs` | Page view models and links, shared by server and static export |
| `src/web.rs` | axum routes, JSON API, embedded assets |
| `src/export.rs` | Static export of all pages and data |
| `templates/` | askama page templates |
| `static/` | CSS, chart code, ECharts 5.6 (Apache-2.0, see `echarts.LICENSE`) |

## Upload page in the browser

A static site has no server, but it can still analyse a visitor's own file:
`wasm/` compiles the import, the analysis, SQLite and the page templates of
this crate to WebAssembly, and the export adds an upload page that uses it.

```bash
rustup target add wasm32-unknown-unknown       # once; clang is needed too
cargo install wasm-bindgen-cli --version 0.2.130 --locked
bash wasm/build.sh
./target/release/emmy-noether --db demo.db export --out site --browser-import wasm/pkg
python3 -m http.server -d site 8000            # does not work from file://
```

The file never leaves the browser and the results are gone when the page is
closed or reloaded. Files up to 100 MB; a `sample.csv` in `wasm/pkg` is offered
as sample data. It is the same code as in the program, so the numbers agree up
to floating-point rounding (relative difference below 1e-14 on the demo data).

## Releasing

1. Raise `version` in `server/Cargo.toml`, run `cargo build` (updates
   `Cargo.lock`), commit and push.
2. `git tag v1.2.3 && git push origin v1.2.3`
3. `.github/workflows/release.yml` tests, builds for five systems, starts every
   packaged program once (`packaging/smoke_test.sh`), pushes the Docker image
   and creates a **draft** release.
4. Check the draft on GitHub and press *Publish release*.

Starting the workflow by hand (*Actions → Release → Run workflow*) builds and
tests without publishing anything.
