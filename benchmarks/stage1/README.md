# Benchmark Stage 1 – Testing the core assumption

**Question:** Do real calibration data from quantum hardware show (1) long memory
(DFA-α > 0.5) and (2) a *time-varying* H(t)? Only if (2) holds is Emmy Noether's
multifractional noise model (mmfBm) justified over plain fBm.

All Hurst estimates run through the Rust implementation (`emmy-noether-core`)
via PyO3 – so the benchmark tests exactly the code that sits in the compiler.

## Setup

```bash
python3 -m venv ~/venvs/noether && source ~/venvs/noether/bin/activate
pip install -r benchmarks/stage1/requirements.txt
cd pybindings && maturin develop --release && cd ..
```

IBM access (once; API key and instance CRN from quantum.cloud.ibm.com):

```python
from qiskit_ibm_runtime import QiskitRuntimeService
QiskitRuntimeService.save_account(token="...", instance="...", set_as_default=True)
```

## Workflow

```bash
cd benchmarks/stage1

# 0. Validate the estimator on short series (bias/spread, ~3 s)
python validate_estimator.py --out results/validation

# 1. Pipeline self-test on synthetic data with known ground truth
python make_demo_data.py --out data/demo.csv
python analyze_hurst.py data/demo.csv --out results/demo

# 1b. Extended validation: size and power of the tests (~10 min on two cores)
python validate_extended.py --out results/extended
python plot_extended.py results/extended

# 2. Fetch real data – test with a short window FIRST (3 days), then 1 year
python fetch_ibm_history.py --backend ibm_fez --start 2026-12-01 --end 2026-12-04 --out data/test.csv
python fetch_ibm_history.py --backend ibm_fez --start 2025-12-01 --end 2026-12-01 --out data/ibm_fez.csv

# (writes data/ibm_fez.csv and data/ibm_fez_pairs.csv; continue after an interruption with the same command)

# 3. Analysis
python analyze_hurst.py data/ibm_fez.csv --n-surr 1000 --n-surr-tv 500 --out results/ibm_fez
```

## Method

| Step | What | Why |
|---|---|---|
| New measurements | each measurement once, at its own time (`measured_at`); last one per day; nothing filled or interpolated | a backend repeats old values until it measures again; copies and interpolation look like long memory |
| log transform | T1, T2, error rates | fluctuations are multiplicative |
| Level shifts | binary segmentation, threshold 8·σ²·log n (σ = MAD) | maintenance/thermal cycles otherwise create spurious persistence |
| Test A: memory | DFA-α vs. 200 shuffle surrogates | H0: no correlation |
| Test B: time-varying H(t) | spread of local H (120 d window) vs. 100 synthetic series with constant H | removes the pure estimator spread |
| Multiple testing | Benjamini-Hochberg, q = 0.05, per quantity | ~150 qubits per device |

## Validation (synthetic data)

DFA estimator at n = 365: bias < 0.03, σ ≈ 0.05 – sufficient for daily values over one year.

Self-test with `make_demo_data.py` (24 qubits, 400 days) – the built-in ground truth is recovered:

| Quantity | Ground truth | α without shifts | Memory signif. | Time-varying H(t) signif. |
|---|---|---|---|---|
| readout_error | white (control) | 0.53 | 0 % | 0 % |
| t1 | H = 0.75 + 2 shifts | 0.73 | 100 % | 0 % |
| t2 | H = 0.70 + gaps | 0.69 | 92 % | 0 % |
| sx_error | H: 0.55 → 0.90 | 0.74 | 100 % | 71 % |

Size and power of both tests, the effect of level shifts, measurement noise,
penalty factor and window length are in `validate_extended.py` and Section 6
of the preprint (`paper/`).

**Repeated values** (`validate_extended.py --only e7`): independent noise that is renewed on
half of the days is called long memory in 100 % of series if the copies are kept, in 100 %
if the days in between are interpolated, and in 5 % if only new measurements are used.

## Limitations

- Daily values are themselves estimates with measurement noise → pushes α towards 0.5 (conservative).
- Daily resolution only sees correlations on scales from days to months; the scales
  relevant for dynamical decoupling (µs–s) need high-resolution measurements.
  Stage 1 therefore tests the *existence* of long memory, not the DD scale directly.
- `fetch_ibm_history.py` has not yet been tested against the real IBM API, only against
  recorded snapshots (`python test_fetch.py`).

## Files from IBM

| File | Content |
|---|---|
| `<out>.csv` | T1, T2, readout and √X error per qubit |
| `<out>_pairs.csv` | error and duration (ns) of every two-qubit gate, per direction |

Both have `calibrated_at` (time of the snapshot) and `measured_at` (time at which the
value was measured). A snapshot repeats old values until a quantity is calibrated again:
in the recorded snapshot of `ibm_fez`, values are up to 60 days old. Files written before
`measured_at` was added cannot be continued; use a new file name.
