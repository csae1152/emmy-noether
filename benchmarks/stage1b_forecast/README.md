# Benchmark Stage 1b – Does calibration history beat the snapshot?

**Question:** Compilers choose qubits from the latest calibration snapshot.
Does the calibration *history* of a qubit predict its next calibration better –
and, if so, is that due to long memory or just to averaging out noise?

Stage 1 asks whether long memory *exists*. Stage 1b asks whether it is *useful*:
it is the product test for calibration-aware qubit selection and routing.

## Run

Same input as Stage 1 (CSV from `../stage1/fetch_ibm_history.py`):

```bash
cd benchmarks/stage1b_forecast

# 0. Validation on synthetic data with known answer (~10 s, must print 10 × PASS)
python validate_forecast.py --out results/validation

# 1. Backtest on real data (~1 min for ~600 series on two cores)
python forecast_backtest.py ../stage1/data/ibm_fez.csv --out results/ibm_fez
```

Output: `summary.md` (tables + decision rule), `per_series.csv`,
`ranking.csv` (qubit selection per day), `skill.png`.

## Method

Rolling-origin backtest: from the 120th measurement on, every model forecasts the value
1, 3 and 7 measurements ahead using **only data up to that point**. Repeated reports of an
old value are not measurements and are left out (see `../stage1/README.md`). Level shifts are
re-detected every day, the DFA exponent every 30 days, the EWMA factor from
past errors. A test in `validate_forecast.py` replaces the future of a series
and checks that no earlier forecast changes.

| Model | Forecast | What it stands for |
|---|---|---|
| `snapshot` | latest value | what compilers use today |
| `mean` | mean of all history | long-run quality of the qubit |
| `segment_mean` | mean since the last level shift | best memoryless model with shifts |
| `ewma` | exponentially weighted mean, factor fitted on the past | generic history-aware baseline |
| `fgn` | segment mean + optimal linear fGn predictor with H = DFA α | the long-memory model; = `segment_mean` if α ≤ 0.5, = `snapshot` if α ≥ 1 |

Two metrics:

1. **Accuracy:** MAE on the log scale, as skill vs. the snapshot
   (1 − MAE/MAE_snapshot). Wilcoxon signed-rank across series.
2. **Decision quality:** every day, pick the best 20 % of qubits by forecast and
   compare with the best 20 % in hindsight (regret in log units), plus the
   Spearman correlation across qubits. This is what qubit selection needs.

## Decision rule (fixed before looking at hardware data)

- **History beats the snapshot** for a quantity if, at horizon 1, the best
  history model has median skill > 0, wins in more than half of the series, and
  p < 0.01.
- **Long memory adds value** if `fgn` beats `segment_mean` with p < 0.01.
  Otherwise the gain is just averaging and needs no fractional model.
- **Decision relevance:** better accuracy that does not reduce the selection
  regret does not help a compiler.

## Validation (synthetic data, 40 series per scenario)

| Scenario | Expected | Result (median skill, h = 1) |
|---|---|---|
| white noise | averaging wins by 1 − 1/√2 ≈ 29 %; `fgn` no better than `segment_mean` | mean +28.8 %, fgn vs. segment_mean −0.5 % |
| fGn, H = 0.8 | `fgn` beats `segment_mean` | fgn +15 % vs. snapshot, +11 % vs. segment_mean |
| random walk | snapshot optimal; `fgn` falls back to it | mean −700 %, fgn ±0 % |
| white + 2 shifts | `segment_mean` beats `mean` | +12 % vs. −37 % |
| fGn H = 0.75 + measurement noise | history beats snapshot clearly | fgn +22 % |
| 50 qubits, static quality + noise | history reduces selection regret | −38 % regret |
| look-ahead check | forecasts unchanged when the future is replaced | identical |

The demo data set (`../stage1/make_demo_data.py`) gives a useful warning: all
history models beat the snapshot in *accuracy* by 12–30 %, but the
*selection regret* barely improves, because the demo qubits have identical
long-run quality – there is nothing stable to rank by. Accuracy and decision
quality must be judged separately.

## What the validation showed about the models

- **Fresh level shifts are the weak spot of `segment_mean` and `fgn`.** A shift
  is only detected after enough evidence (min. segment length 10 days); until
  then the old mean is used. With shifts, `ewma` (+21 %) beats `segment_mean`
  (+12 %). For a product, a shift detector with a short delay matters more than
  a better memory model.
- The panel threshold was first set to "halve the regret"; the achievable
  reduction with equal signal and noise is lower (the outcome itself is noisy),
  so the check now requires > 25 %.

## Limitations

- Series of one device are not independent; Wilcoxon p-values are optimistic.
- Daily values carry measurement noise. Averaging models profit from this even
  without physical memory – which is still a real gain for a compiler, since it
  only sees reported values.
- Only point forecasts; prediction intervals are the next step (uncertainty API).
