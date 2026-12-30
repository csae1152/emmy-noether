# Calibration signals for compilers and CI

Three outputs from a calibration history, for tools that already exist:

- **Overlay** – per qubit: `risk_score`, `recent_shift`, `n_effective`. For layout,
  routing, qubit pinning or job queues.
- **Run check** – did the device change between two benchmark runs?
- **Receipt** – the answer to that, and what the data could have shown, to enclose with a result.

And one contract: **if anything about an overlay is wrong, the latest snapshot is
used, and the reason is reported.**

> The signals are tested on synthetic data and recorded IBM snapshots. That using
> them *improves* results on hardware has not been shown; `benchmarks/stage1c_matrix`
> is there to find out. Run a new use in shadow mode first (compute, log, do not act).

## Overlay

```bash
emmy-noether overlay ibm_fez.csv --out signals                 # overlay-ibm_fez.json
emmy-noether overlay ibm_fez.csv --out signals --format both   # and .parquet
emmy-noether verify-overlay signals/overlay-ibm_fez.json --device ibm_fez --max-age 48h
```

`verify-overlay` exits with 0 (use it) or 5 (use the snapshot). Files are replaced in
one step, so a reader never sees half of one. The input has the standard columns
(`backend, calibrated_at, qubit, param, value`).

| Field | Meaning |
|---|---|
| `risk_score` | estimated probability that at the next calibration at least one quantity is worse than the snapshot by more than `risk_margin` (20 %). Quantities are combined as if independent, which overstates it if they fail together |
| `recent_shift` | a level shift within `recent_days` on at least one quantity; details per quantity: `confirmed` or `suspected` (last 3 values), worse or better, device-wide or not |
| `n_effective` | independent measurements the current level is based on; fewer than the number of values if these are correlated |
| `usable`, `reasons` | `false` if too little is known about the qubit: `missing_quantity`, `too_few_values`, `stale_value`, `not_rated` |
| `snapshot`, `level` | per quantity: latest value, and mean since the last shift |

`risk_score` rates the *snapshot*, not the qubit: a reliably bad qubit has a low score,
and so has one whose latest value was unusually bad. Use it next to the error rates,
not instead of them.

A value that is identical to the previous one is a repeated report, not a new
measurement. Schema: [`schema/overlay-1.schema.json`](schema/overlay-1.schema.json).
The Parquet file has one row per qubit and quantity.

**Is the risk score right?** In the tests, promised against observed frequency of the
score per quantity: independent values 0.08 / 0.09, 0.36 / 0.40, 0.59 / 0.62; long
memory 0.08 / 0.10, 0.35 / 0.32; random walk 0.11 / 0.11.

## Fallback contract

| Reason | When |
|---|---|
| `missing` | the file cannot be read |
| `unreadable` | not JSON, a field is missing or has a wrong type |
| `schema_mismatch` | written for another version of the contract |
| `invalid` | contradictory content |
| `wrong_device` | overlay of another device |
| `outdated` | latest calibration older than allowed (48 h). Counted from the data, not from the time the file was written |
| `from_future` | latest calibration later than now: a wrong clock |
| `insufficient_data` | less than half of the qubits usable |

Single qubits that are not usable fall back to the snapshot as well.

**Versions:** the number after the slash in `emmy-noether-overlay/1` changes when a
field changes its meaning or disappears. New fields may appear at any time; readers
must ignore fields they do not know.

**Way back:** delete the overlay file. Every consumer then uses the snapshot and says so.

### Rust

```toml
emmy-noether-signal = { git = "https://github.com/csae1152/emmy-noether" }
```

```rust
match decide(std::fs::read_to_string(path), "ibm_fez", &Policy::default(), Utc::now()) {
    Decision::Overlay(o) => { /* o.qubit(5): None = snapshot for this qubit */ }
    Decision::Snapshot(reason) => log::warn!("calibration overlay not used: {reason}"),
}
```

The crate depends on `serde`, `serde_json` and `chrono` only, not on the web app.

### Python and Qiskit

```python
import emmy_noether as en
overlay, reason = en.load_overlay("signals/overlay-ibm_fez.json", "ibm_fez")
```

Same code as in Rust. `overlay["qubits"]` contains the usable qubits by number.
[`examples/overlay_layout.py`](../examples/overlay_layout.py) raises the errors of risky
qubits in a Qiskit target; without a valid overlay it returns the target unchanged.

## Run check

```bash
emmy-noether check ibm_fez.csv --device ibm_fez \
    --baseline 2026-12-20T02:00Z --run 2026-12-21T02:00Z --qubits 3,4,5
```

| Exit status | Verdict | What to do |
|---|---|---|
| 0 | `clean` | no sign of a change of the device |
| 3 | `affected` | the device changed: do not compare the two runs, take a new baseline |
| 4 | `unknown` | too few data, or they end before the run |
| 1, 2 | – | the check itself failed (file, device, arguments) |

It looks for level shifts on many qubits between the runs (`device_shift`) and compares
the last 5 values before each run (`device_change`; also finds slow drift and fresh
shifts). With `--qubits`, changes on these qubits count even if they are alone. *Many*
means at least 3 qubits, 10 % of the device, and more than chance explains.
`"provisional": true`: the run is so recent that a shift just before it can be missed;
check again about 10 days later.

In a nightly job:

```yaml
- name: Did the device change since the baseline?
  run: |
    status=0
    emmy-noether check history.csv --device ibm_fez --baseline "$BASELINE" --run "$RUN" > check.json || status=$?
    case $status in
      0) ;;
      3) echo "::warning::device changed since the baseline, results not comparable" ;;
      4) echo "::warning::not enough calibration data to judge this run" ;;
      *) exit $status ;;
    esac
```

False alarms on quiet synthetic devices (20 qubits, 30 days between the runs): none in
120, with and without long memory.

## Calibration receipt

```bash
emmy-noether receipt ibm_fez.csv --device ibm_fez --run 2026-12-21T02:00Z \
    --baseline 2026-12-14T02:00Z --qubits 3,4,5 --attach results.json --out receipt.json
emmy-noether verify-receipt receipt.json --input ibm_fez.csv --attach results.json
```

Writes `receipt.json` ([schema](schema/receipt-1.schema.json)) and the same in words as
`receipt.md`. Without `--baseline` the run is compared with the state 14 days earlier (`--days`).

| Part | Answers |
|---|---|
| `check` | did the device change between the runs? (as `emmy-noether check`) |
| `limits` | which change would have been found, with a probability of at least 80 %? Per quantity, for all qubits and for a single qubit in use |
| `memory` | which Hurst exponent could series of this length tell from independent noise? |
| `data` | summary of the data audit |
| `input`, `attachments` | SHA-256 of the history and of the benchmark's own files |
| `method`, `program`, `profile` | settings and seeds |
| `result_sha256` | hash of all of this except the time of issue: equal for equal input, settings and version |

`limits` is the point: "no change found" means little if only a change by half would have
been noticed. In simulations 80 % is reached at about three quarters of the stated size, so
the limits are on the safe side.

**What makes it trustworthy** is that anyone with the history can compute it again.
`verify-receipt` does this and exits with 0 (confirmed) or 6 (not). This also catches a
forger who corrects the hash. It needs the same program version.

**Who issued it** is a question for a signature. The receipt is an ordinary file, so existing
tools do that; no key ever goes to this program:

```bash
ssh-keygen -Y sign -n emmy-noether-receipt -f ~/.ssh/id_ed25519 receipt.json
ssh-keygen -Y verify -n emmy-noether-receipt -f allowed_signers -I lab@example.org \
    -s receipt.json.sig < receipt.json
```

A signature proves who issued a receipt and that it is unchanged, not that its content is
right. And the receipt describes the calibration data, not the benchmark itself: changes
that no calibrated quantity shows (crosstalk, a new compiler) are not covered.

## Tests

`cargo test -p emmy-noether-signal -p emmy-noether-server` and
`python signal/tests/test_integration.py` (program → file → Python → Qiskit layout, receipt with signature);
both run on GitHub for every push (`.github/workflows/tests.yml`).
