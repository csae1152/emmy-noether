#!/usr/bin/env python3
"""Stage 1b: forecast backtest -- does calibration history beat the snapshot?

Reads the same CSV as Stage 1 (output of ../stage1/fetch_ibm_history.py) and,
for every qubit and quantity, runs a rolling-origin backtest of five
forecasters (see forecast_lib.py) for horizons of 1, 3 and 7 new measurements
(days, if every day brings one; repeated reports of an old value do not count).

Two kinds of results:

  1. Accuracy per series: mean absolute error on the log scale, as skill
     relative to the snapshot (1 - MAE_model / MAE_snapshot; > 0 = better).
  2. Decision quality across qubits: on each day, pick the best 20 % of qubits
     by forecast (highest T1/T2, lowest error rates) and compare with the best
     20 % in hindsight. This is what qubit selection in a compiler needs.

    python forecast_backtest.py ../stage1/data/ibm_fez.csv --out results/ibm_fez

Output: per_series.csv, ranking.csv, summary.md, skill.png.
"""

from __future__ import annotations

import argparse
import os
import sys
from multiprocessing import Pool

import numpy as np
import pandas as pd
from scipy.stats import spearmanr, wilcoxon

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "stage1"))
from forecast_lib import MODELS, backtest_series, series_metrics  # noqa: E402
from stage1_lib import measurement_series, transform  # noqa: E402

HIGHER_IS_BETTER = {"t1", "t2"}


def run_one(task):
    (backend, qubit, param), g, args = task
    s = measurement_series(g)
    if s is None or len(s) < args.min_train + 30:
        return None
    x = transform(s.values, param)
    if x is None or len(x) != len(s) or np.std(x) == 0:
        return None
    bt = backtest_series(x, tuple(args.horizons), args.min_train, args.refit_every, args.shift_every,
                         min_seg=args.min_seg)
    if bt is None:
        return None
    rec = dict(backend=backend, qubit=qubit, param=param, n=len(x), n_origins=len(bt.origins),
               alpha_median=float(np.nanmedian(bt.alpha_at_origin)), n_shifts=bt.n_shifts_at_end,
               fgn_memory_share=bt.fgn_mode["memory"] / len(bt.origins))
    rec.update(series_metrics(bt, args.horizons))
    rows = []
    for h in args.horizons:
        dates = s.index[bt.origins + h]
        d = pd.DataFrame({"date": dates, "h": h, "actual": bt.actual[h]})
        for m in MODELS:
            d[m] = bt.preds[m][h]
        d["backend"], d["qubit"], d["param"] = backend, qubit, param
        rows.append(d)
    return rec, pd.concat(rows, ignore_index=True)


def ranking_metrics(pred: pd.DataFrame, frac: float = 0.2, min_qubits: int = 10) -> pd.DataFrame:
    """Per (backend, param, h, date): Spearman correlation between forecast and
    outcome across qubits, and the regret of picking the top `frac` qubits by
    forecast instead of by outcome (in log units, >= 0)."""
    out = []
    for (backend, param, h, date), g in pred.groupby(["backend", "param", "h", "date"]):
        if len(g) < min_qubits:
            continue
        sign = 1.0 if param in HIGHER_IS_BETTER else -1.0
        a = sign * g["actual"].to_numpy()
        k = max(1, int(round(frac * len(g))))
        best = np.sort(a)[-k:].mean()
        rec = dict(backend=backend, param=param, h=h, date=date, n_qubits=len(g))
        for m in MODELS:
            f = sign * g[m].to_numpy()
            chosen = a[np.argsort(f)[-k:]].mean()
            rec[f"regret_{m}"] = best - chosen
            rec[f"rho_{m}"] = spearmanr(f, a).statistic if np.std(f) > 0 else np.nan
        out.append(rec)
    return pd.DataFrame(out)


def wilcoxon_p(ratio: np.ndarray) -> float:
    """One-sided Wilcoxon signed-rank test that log(MAE ratio) < 0."""
    r = np.log(ratio[np.isfinite(ratio) & (ratio > 0)])
    r = r[r != 0]
    if len(r) < 10:
        return np.nan
    return float(wilcoxon(r, alternative="less").pvalue)


def write_summary(res: pd.DataFrame, rank: pd.DataFrame, args, path: str) -> None:
    L = ["# Stage 1b – Forecast backtest", "",
         f"Data set: `{args.csv}` · series: {len(res)} · training minimum {args.min_train} measurements · "
         f"horizons {', '.join(map(str, args.horizons))} new measurements", ""]
    for h in args.horizons:
        L += [f"## Accuracy, horizon {h} measurement{'s' if h > 1 else ''}", "",
              "Median skill vs. snapshot (1 − MAE/MAE_snapshot; > 0 = history helps), "
              "share of series where the model beats the snapshot, and one-sided Wilcoxon p across series.", "",
              "| Quantity | Series | " + " | ".join(m for m in MODELS if m != "snapshot")
              + " | fgn vs. segment_mean | median α |",
              "|---|---|" + "---|" * (len(MODELS) - 1) + "---|---|"]
        for param, g in res.groupby("param"):
            cells = []
            for m in MODELS:
                if m == "snapshot":
                    continue
                sk = g[f"skill_{m}_h{h}"]
                p = wilcoxon_p((g[f"mae_{m}_h{h}"] / g[f"mae_snapshot_h{h}"]).to_numpy())
                cells.append(f"{100 * sk.median():+.1f} % ({100 * (sk > 0).mean():.0f} %, p={p:.2g})")
            fv = g[f"fgn_vs_segmean_h{h}"]
            pf = wilcoxon_p((g[f"mae_fgn_h{h}"] / g[f"mae_segment_mean_h{h}"]).to_numpy())
            L.append(f"| {param} | {len(g)} | " + " | ".join(cells)
                     + f" | {100 * fv.median():+.1f} % (p={pf:.2g}) | {g['alpha_median'].median():.2f} |")
        L.append("")
    if len(rank):
        L += ["## Qubit selection (top 20 % by forecast)", "",
              "Mean regret in log units (0 = as good as hindsight) and mean Spearman ρ across qubits. "
              "Relative change of the regret vs. snapshot in brackets.", "",
              "| Quantity | h | Days | " + " | ".join(MODELS) + " |",
              "|---|---|---|" + "---|" * len(MODELS)]
        for (param, h), g in rank.groupby(["param", "h"]):
            base = g["regret_snapshot"].mean()
            cells = []
            for m in MODELS:
                r = g[f"regret_{m}"].mean()
                rel = "" if m == "snapshot" or base == 0 else f" ({100 * (r / base - 1):+.0f} %)"
                cells.append(f"{r:.3f}{rel}, ρ={g[f'rho_{m}'].mean():.2f}")
            L.append(f"| {param} | {h} | {len(g)} | " + " | ".join(cells) + " |")
        L.append("")
    L += ["## Decision rule (fixed before looking at hardware data)", "",
          "- **History beats the snapshot** for a quantity if, at horizon 1, the median skill of the best "
          "history model is > 0, it beats the snapshot in more than half of the series, and the Wilcoxon "
          "p-value is < 0.01.",
          "- **Long memory adds value** beyond a memoryless history model if *fgn vs. segment_mean* is > 0 "
          "with p < 0.01. Otherwise the gain of history is only averaging out noise, which needs no fractional model.",
          "- **Decision relevance**: a forecast that is more accurate but does not reduce the qubit-selection "
          "regret does not help a compiler.",
          "", "## Caveats", "",
          "- Series of one device are not independent (device-wide events); the Wilcoxon p-values are "
          "therefore optimistic. Read them together with the share of series.",
          "- Measurement noise of the daily values makes the snapshot look worse than the true state "
          "would; averaging models profit from this even without any physical memory. This is still a real "
          "gain for a compiler, which only sees the reported values.", ""]
    with open(path, "w") as f:
        f.write("\n".join(L))


def plot(res: pd.DataFrame, args, path: str) -> None:
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt

    h = args.horizons[0]
    params = sorted(res["param"].unique())
    models = [m for m in MODELS if m != "snapshot"]
    colors = ["#257de0", "#f47230", "#00b894", "#f2a600"]
    fig, axes = plt.subplots(1, len(params), figsize=(3.4 * len(params), 3.4), sharey=True, squeeze=False)
    for ax, param in zip(axes[0], params):
        g = res[res["param"] == param]
        data = [100 * g[f"skill_{m}_h{h}"].dropna() for m in models]
        bp = ax.boxplot(data, patch_artist=True, widths=0.6, showfliers=False)
        for patch, c in zip(bp["boxes"], colors):
            patch.set_facecolor(c)
            patch.set_alpha(0.75)
        ax.axhline(0, color="#666666", lw=1, ls="--")
        ax.set_xticks(range(1, len(models) + 1))
        ax.set_xticklabels(models, rotation=35, ha="right", fontsize=8)
        ax.set_title(param, fontsize=9)
    axes[0][0].set_ylabel(f"skill vs. snapshot [%], horizon {h} d")
    fig.tight_layout()
    fig.savefig(path, dpi=150)
    plt.close(fig)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("csv")
    ap.add_argument("--out", default="results")
    ap.add_argument("--horizons", type=int, nargs="+", default=[1, 3, 7])
    ap.add_argument("--min-train", type=int, default=120, help="measurements before the first forecast")
    ap.add_argument("--refit-every", type=int, default=30, help="re-estimate alpha every n origins")
    ap.add_argument("--shift-every", type=int, default=1, help="re-run level-shift detection every n origins")
    ap.add_argument("--min-seg", type=int, default=10, help="min. segment length for level shifts (detection delay)")
    ap.add_argument("--procs", type=int, default=os.cpu_count())
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)

    df = pd.read_csv(args.csv)
    groups = list(df.groupby(["backend", "qubit", "param"]))
    print(f"{len(df)} rows, {len(groups)} series", flush=True)
    with Pool(args.procs) as pool:
        out = [o for o in pool.map(run_one, [(k, g, args) for k, g in groups], chunksize=4) if o is not None]
    if not out:
        print("No series is long enough – extend the time window or lower --min-train.")
        return
    res = pd.DataFrame([o[0] for o in out])
    pred = pd.concat([o[1] for o in out], ignore_index=True)
    rank = ranking_metrics(pred)
    res.to_csv(os.path.join(args.out, "per_series.csv"), index=False)
    rank.to_csv(os.path.join(args.out, "ranking.csv"), index=False)
    write_summary(res, rank, args, os.path.join(args.out, "summary.md"))
    plot(res, args, os.path.join(args.out, "skill.png"))
    print(open(os.path.join(args.out, "summary.md")).read())


if __name__ == "__main__":
    main()
