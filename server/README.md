# emmy-noether – calibration-history web app (v0.1, demo)

Reads the calibration history of a quantum processor, finds level shifts,
separates device-wide events from local qubit anomalies, and shows the fleet
in a browser. One binary, all assets compiled in, runs without internet
access – the calibration data never leave the machine.

## Run

```bash
cargo build --release -p emmy-noether-server

# analyse a calibration CSV (format of benchmarks/stage1/fetch_ibm_history.py)
./target/release/emmy-noether import benchmarks/stage1/data/ibm_fez.csv --db noether.db

# start the web interface, then open http://localhost:8080
./target/release/emmy-noether serve --db noether.db
```

Try it without IBM data:

```bash
cd benchmarks/stage1 && python make_demo_data.py --out data/demo.csv && cd ../..
./target/release/emmy-noether import benchmarks/stage1/data/demo.csv --db demo.db
./target/release/emmy-noether serve --db demo.db
```

Static export (no server needed, e.g. for GitHub Pages):

```bash
./target/release/emmy-noether --db demo.db export --out site --banner "Demo data"
cd site && python3 -m http.server 8090      # check locally: http://localhost:8090
```

The workflow `.github/workflows/pages.yml` does exactly this with the
synthetic demo data on every push to `main` and publishes the result on
GitHub Pages.

Importing again replaces the data of the backends in the file. Other backends
in the same database stay.

Input columns: `backend, calibrated_at, qubit, param, value`
(`calibrated_at` in ISO 8601; `param` e.g. `t1`, `t2`, `readout_error`, `sx_error`).

## Pages

| Page | Shows |
|---|---|
| Fleet overview | Key figures, status of all series, heatmap of each qubit's deviation from its own median (vertical bands = device-wide events, horizontal streaks = single qubits), watch list |
| Level shifts | All detected shifts on a timeline and in a table, classified as device-wide or local, with size and direction |
| Qubit | Daily values per quantity with segment means and detected shifts, status and DFA exponent |

## Method

The preprocessing is the one of the Stage 1 analysis and gives identical
results (checked on the demo data set: same daily series and same change
points in all 96 series):

- daily series: last calibration per day, gaps ≤ 3 days interpolated, longer
  gaps split the series (the longest piece is kept)
- log transform, clipping at median ± 6 robust sd
- level shifts: binary segmentation, minimum segment 20 days, penalty
  8 · σ² · ln n with σ the robust spread of the series
  (`emmy_noether_core::level_shift`)
- **device-wide** shift: at least 10 % of the device's qubits (and at least 3)
  have a shift within ± 3 days; otherwise **local**
- status per series: *insufficient data* (< 120 days), *recent shift*
  (shift in the last 14 days), *drifting* (DFA α ≥ 1 after shift removal),
  *persistent* (α > 0.65), *noise only* (otherwise)

## Not in v0.1

Continuous ingestion, alerts, user accounts, PDF reports, forecasts in the UI
(see `benchmarks/stage1b_forecast`), uncertainty intervals. These follow once a
pilot partner shows which of them matter.

## Code

| File | Content |
|---|---|
| `src/analysis.rs` | CSV import, daily series, transform, status, event classification |
| `src/db.rs` | SQLite schema and queries |
| `src/views.rs` | Page view models and links, shared by server and static export |
| `src/web.rs` | axum routes, JSON API, embedded assets |
| `src/export.rs` | Static export of all pages and data |
| `templates/` | askama page templates |
| `static/` | CSS, chart code, ECharts 5.6 (Apache-2.0, see `echarts.LICENSE`) |
