# Benchmark Stage 1c – Do history and regime detection improve decisions?

**Question:** Does calibration history, with or without level-shift detection,
help with the decisions a compiler takes – or is the latest snapshot just as
good? "Just as good" is a valid and useful answer: it saves building features
nobody needs.

Stage 1b compares forecasts of single values. Stage 1c compares *decisions*.

## Run

```bash
cd benchmarks/stage1c_matrix

# once, and after every update: the benchmark uses the detector of noether-core
maturin build --release -m ../../pybindings/Cargo.toml -o /tmp/wheels
pip install --force-reinstall --no-deps /tmp/wheels/*.whl

python validate.py                                                    # ~3 min, 16 × PASS
python run_benchmark.py ../stage1/data/ibm_fez.csv --out results/ibm_fez
python run_benchmark.py ../stage1/data/ibm_fez.csv --thin 0.4 --out results/ibm_fez_thin
```

| Output | |
|---|---|
| `report.md` | answer in words, matrix, regimes, practical figures |
| `matrix.csv`, `matrix.png` | the benchmark matrix |
| `ledger.csv` | loss per day, task and strategy, and the gain against the snapshot (negative: history did harm that day) |
| `details.csv` | success rates, attempts, churn per strategy |
| `run.json` | settings, versions, hashes of input, code and result |

Same input and same versions give identical files.

## Strategies

| Name | Estimate of today's value |
|---|---|
| `snapshot` | latest value |
| `rolling` | mean of the last 14 days |
| `long_mean` | mean of the last 365 days |
| `ewma` | exponentially weighted mean, factor chosen from past errors |
| `change_point` | mean since the last level shift (detector of noether-core) |
| `noether` | as `change_point`, plus uncertainty flags |

The **oracle** is not a strategy but a bound: it knows every level shift on the day it
happens (from the complete series) and averages from there, as `change_point` would with
a perfect detector. It bounds what a better *detector* can gain, not what a different
kind of forecast can.

A `noether` estimate is flagged if the last 3 values disagree with the current
level by more than 3 standard errors (a shift not yet confirmed; then their mean
is used), if there are fewer than 10 values at the current level, or if more than
25 % of the last 28 days are missing. Flagged qubits are rated one standard error
worse when qubits are chosen.

`long_mean` and `ewma` are there to keep the comparison fair: without them, the
gain of simply averaging longer would be credited to regime detection.

## Tasks

The success rate of a qubit is the usual product formula (ESP) for 20 √X gates,
5 µs and one readout, from T1, T2, readout and √X error.

| Task | Loss (lower = better) |
|---|---|
| Qubit selection, next run | log success rate lost against the best 20 % of qubits in hindsight |
| Qubit selection, pinned | the same, choice kept for 7 days |
| Expected success rate | absolute error of the log success rate, per qubit |
| Retry budget | pinball loss of the lower 10 % bound of the log success rate of 10-qubit circuits; every strategy sets its safety margin from its own errors of the past 60 days |
| Qubit ranking | 1 − Spearman ρ between the ranking and the mean of the next 4 weeks |

A stable ranking alone is worth nothing (a constant one is perfectly stable), so
the ranking is judged by how well it holds. The weekly churn is reported as well.

## Regimes

Assigned in hindsight, not visible to any strategy: **calm**; **fresh** (up to 14
days after a level shift); **sparse** (less than 60 days of history, or more than
25 % of the last 28 days missing); **crossing** (a shift within the next 7 days,
which nobody can know). For tasks on many qubits a day belongs to a regime if at
least 20 % of the qubits do. One year often has too few such days for a verdict;
`--thin 0.4` hides 40 % of the days from all strategies and makes every day sparse.

## Decision rules (fixed before looking at hardware data)

- Verdict of a comparison, from the 95 % interval of the loss reduction:
  *no difference* if it lies within ±5 %, *better* / *worse* if it excludes 0,
  otherwise *undecided*. Fewer than 4 blocks or 20 days: *too little data*.
- **History helps** with a task if at least one of `rolling`, `long_mean`, `ewma`,
  `noether` is better than the snapshot. **It does not** if a gain above 5 % is
  ruled out for all of them.
- **Regime detection helps** with a task if `noether` is better than *every*
  simple average. **It does not** if a gain above 5 % is ruled out against any.
- **A better shift detector can pay off** if the oracle is better than *every* simple
  average. **It is not worth building** if a gain above 5 % is ruled out against any.
- Only the rows over all days count. Regimes are descriptive.

**Intervals:** jackknife over blocks of 4 weeks. Qubits are never counted as
independent. The intervals are widened for long memory (H = 0.7) between the
blocks; without this, 7 % instead of 1 % of the comparisons of equally good
strategies were called different at 99 % confidence.

**Repeated values** are dropped: an old measurement that is reported again would be
"predicted" perfectly by the snapshot. They are recognised by `measured_at`, or in files
without it by a value identical to the previous one (`--keep-repeats` switches this off).

## Validation (`validate.py`, 6 devices each, 50 qubits, 365 days)

Median reduction of the loss against the snapshot, and the verdicts:

| Device | Built so that | Qubit selection: `ewma` / `noether` | Result |
|---|---|---|---|
| drift | history must not help | −2 % / −635 % | never credited; null result stated for success rate, retry, ranking |
| equal | nothing to choose from | +1 % / 0 % | selection never credited; success rate better (+28 %) |
| static | averaging helps, no shifts | +46 % / +48 % | history credited, regime detection not |
| shifts | a jump every ~120 days per series | +31 % / +26 % | history credited, regime detection not |
| regimes | rare large jumps, strong noise | +30 % / +38 % | regime detection credited for success rate and ranking |

False alarms at 95 % confidence: 0.1 % for independent days, 2.8 % for H = 0.7.

The first version of the benchmark failed this validation: without `long_mean` it
credited regime detection on a device without shifts, it reported clear null
results as undecided, and its intervals ignored long memory. All three were fixed
before any hardware data were used.

**What this already says about our method:** with frequent shifts the exponential
average beats `noether`. The detector needs about 10 days to confirm a shift and
averages over the wrong level until then. Regime detection pays off for rare,
large shifts under strong noise. Which case real devices are is what the hardware
data must show.

**What a perfect detector would gain** (oracle against `ewma`, median): with frequent
shifts 13 % in qubit selection, 24 % if pinned, 7 % in the success rate; without shifts
nothing. The report shows this bound for the device, and the gain per quarter.

## Limits

- The success rate is a formula from reported values, not a measured one.
- **Two-qubit gate errors are not used yet.** On most devices they dominate, so
  the results hold for the single-qubit part only. `fetch_ibm_history.py` stores
  them in a second file (`*_pairs.csv`). Connectivity between the chosen qubits
  is ignored as well.
- Reported values contain measurement noise; part of the gain of averaging is
  seeing through it.
- One device is one sample. The intervals cover other weeks, not other devices.
- The input needs T1, T2, readout and √X error; other platforms are not covered.
