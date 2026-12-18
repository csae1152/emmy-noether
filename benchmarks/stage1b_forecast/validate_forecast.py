#!/usr/bin/env python3
"""Validates the forecast backtest on synthetic series with a KNOWN best forecaster.

If the backtest is correct (in particular: no look-ahead), each scenario must
produce the ordering that theory predicts:

  white         iid noise: averaging wins, MAE skill of the mean vs. the
                snapshot is 1 - 1/sqrt(2) ~ 29 %; the fGn model must NOT beat
                the segment mean (there is no memory to exploit)
  fgn_0.8       persistent fGn: the fGn predictor beats the segment mean
  random_walk   integrated noise (alpha ~ 1.5): the snapshot is optimal; the
                fGn model falls back to it, the long-run mean is far worse
  white_shifts  white noise with two level shifts: the segment mean beats
                the long-run mean (but stays below the 29 % of pure white
                noise, because a fresh shift is only detected after a few days)
  fgn_noisy     fGn (H = 0.75) plus white measurement noise of equal
                variance: history models beat the snapshot clearly
  panel         qubits with different static quality plus daily noise:
                selecting qubits by their history reduces the regret
                (the outcome itself is noisy, so the regret cannot reach 0)

    python validate_forecast.py --out results/validation
"""

from __future__ import annotations

import argparse
import os
import sys
from multiprocessing import Pool

import numpy as np
import pandas as pd

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "stage1"))
import emmy_noether as en  # noqa: E402
from forecast_backtest import ranking_metrics  # noqa: E402
from forecast_lib import MODELS, backtest_series, series_metrics  # noqa: E402

N_DAYS = 400
HORIZONS = (1, 3, 7)


def norm(v):
    v = np.asarray(v, dtype=float)
    return (v - v.mean()) / v.std()


def make(scenario: str, seed: int) -> np.ndarray:
    rng = np.random.default_rng(seed)
    if scenario == "white":
        return rng.normal(size=N_DAYS)
    if scenario == "fgn_0.8":
        return norm(en.generate_colored_noise(N_DAYS, 0.8, seed))
    if scenario == "random_walk":
        return np.cumsum(rng.normal(size=N_DAYS)) * 0.2
    if scenario == "white_shifts":
        x = rng.normal(size=N_DAYS)
        x[150:] += 2.0
        x[290:] -= 3.0
        return x
    if scenario == "fgn_noisy":
        return norm(en.generate_colored_noise(N_DAYS, 0.75, seed)) + rng.normal(size=N_DAYS)
    raise ValueError(scenario)


def job(task):
    scenario, rep = task
    bt = backtest_series(make(scenario, 9000 + rep), HORIZONS)
    rec = dict(scenario=scenario, rep=rep, alpha=float(np.nanmedian(bt.alpha_at_origin)))
    rec.update(series_metrics(bt, HORIZONS))
    return rec


def panel(reps: int, n_qubits: int = 50) -> pd.DataFrame:
    """Qubits with static quality differences (sd 1) plus daily white noise (sd 1)."""
    rng = np.random.default_rng(77)
    dates = pd.date_range("2025-01-01", periods=N_DAYS, freq="D")
    frames = []
    for q in range(n_qubits):
        x = rng.normal() + rng.normal(size=N_DAYS)
        bt = backtest_series(x, (1,))
        d = pd.DataFrame({"date": dates[bt.origins + 1], "h": 1, "actual": bt.actual[1]})
        for m in MODELS:
            d[m] = bt.preds[m][1]
        d["backend"], d["qubit"], d["param"] = "synthetic", q, "t1"
        frames.append(d)
    return ranking_metrics(pd.concat(frames, ignore_index=True))


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", default="results/validation")
    ap.add_argument("--reps", type=int, default=40)
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)

    scen = ["white", "fgn_0.8", "random_walk", "white_shifts", "fgn_noisy"]
    with Pool() as pool:
        res = pd.DataFrame(pool.map(job, [(s, r) for s in scen for r in range(args.reps)]))
    res.to_csv(os.path.join(args.out, "validation_series.csv"), index=False)

    cols = [f"skill_{m}_h1" for m in MODELS if m != "snapshot"] + ["fgn_vs_segmean_h1", "alpha"]
    table = res.groupby("scenario")[cols].median()
    pd.set_option("display.width", 200)
    print("Median skill at horizon 1 (fraction, vs. snapshot unless stated):")
    print(table.round(3).to_string())

    rank = panel(args.reps)
    reg = {m: rank[f"regret_{m}"].mean() for m in MODELS}
    print("\nPanel: mean top-20 % selection regret:", {k: round(v, 3) for k, v in reg.items()})

    # look-ahead check: changing the future must not change any earlier forecast
    rng = np.random.default_rng(5)
    x = make("fgn_noisy", 1)
    cut = 250
    x2 = x.copy()
    x2[cut + 1:] = rng.normal(size=len(x) - cut - 1) * 5 + 10
    b1, b2 = backtest_series(x, HORIZONS), backtest_series(x2, HORIZONS)
    upto = b1.origins <= cut
    no_lookahead = all(np.array_equal(b1.preds[m][h][upto], b2.preds[m][h][upto])
                       for m in MODELS for h in HORIZONS)

    t = table
    checks = {
        "no look-ahead: forecasts unchanged when the future is replaced": no_lookahead,
        "white: mean skill ~ 29 %": 0.24 < t.loc["white", "skill_mean_h1"] < 0.34,
        "white: fgn does not beat segment_mean": t.loc["white", "fgn_vs_segmean_h1"] < 0.02,
        "fgn_0.8: fgn beats segment_mean": t.loc["fgn_0.8", "fgn_vs_segmean_h1"] > 0.03,
        "fgn_0.8: fgn beats snapshot": t.loc["fgn_0.8", "skill_fgn_h1"] > 0.0,
        "random_walk: mean far worse than snapshot": t.loc["random_walk", "skill_mean_h1"] < -0.5,
        "random_walk: fgn within 3 % of snapshot": t.loc["random_walk", "skill_fgn_h1"] > -0.03,
        "white_shifts: segment_mean beats mean":
            t.loc["white_shifts", "skill_segment_mean_h1"] > t.loc["white_shifts", "skill_mean_h1"] + 0.05,
        "fgn_noisy: history beats snapshot by > 15 %": t.loc["fgn_noisy", "skill_fgn_h1"] > 0.15,
        "panel: history cuts the selection regret by > 25 %": reg["segment_mean"] < 0.75 * reg["snapshot"],
    }
    print()
    for name, ok in checks.items():
        print(f"  [{'PASS' if ok else 'FAIL'}] {name}")
    with open(os.path.join(args.out, "validation.md"), "w") as f:
        f.write("# Stage 1b validation\n\n" + table.round(3).to_markdown() + "\n\n"
                + "\n".join(f"- {'PASS' if ok else 'FAIL'}: {n}" for n, ok in checks.items()) + "\n")
    sys.exit(0 if all(checks.values()) else 1)


if __name__ == "__main__":
    main()
