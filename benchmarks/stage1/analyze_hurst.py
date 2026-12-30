#!/usr/bin/env python3
"""Stage 1, step 2: Tests Emmy Noether's core assumption on real
calibration data.

Two hypotheses, each tested against an explicit null hypothesis:

  (A) Long memory: the calibration series have DFA-alpha > 0.5.
      H0: no temporal correlation -> shuffle surrogates.

  (B) Time-varying H (the mmfBm core): the local H(t) fluctuates more than
      the estimator alone would fluctuate at constant H.
      H0: constant H -> synthetic series of the same length.

Only new measurements count: a snapshot repeats old values until a quantity is
measured again, and such copies would look like long memory.

Multiple tests across all qubits are corrected with Benjamini-Hochberg
(q = 0.05). Each series is analysed twice: raw and after removing level
shifts (recalibration/maintenance can otherwise create artificial
"persistence").

    python analyze_hurst.py data/ibm_fez.csv --out results/ibm_fez

Output: per_series.csv, summary.md, several PNG plots.
"""

from __future__ import annotations

import argparse
import os

import numpy as np
import pandas as pd

import emmy_noether as en
from stage1_lib import (
    alpha,
    benjamini_hochberg,
    dfa_range,
    local_h,
    measurement_series,
    remove_level_shifts,
    shuffle_test,
    time_variation_test,
    transform,
)


def analyze(df: pd.DataFrame, args) -> tuple[pd.DataFrame, dict]:
    rng = np.random.default_rng(args.seed)
    rows, keep = [], {}
    share: dict[str, list[float]] = {}
    groups = df.groupby(["backend", "qubit", "param"])
    for i, ((backend, qubit, param), g) in enumerate(groups):
        s = measurement_series(g)
        days = pd.to_datetime(g["calibrated_at"], utc=True, format="ISO8601").dt.floor("D").nunique()
        share.setdefault(param, []).append(0.0 if s is None else min(1.0, len(s) / days))
        if s is None or len(s) < args.min_len:
            continue
        x = transform(s.values, param)
        if x is None or len(x) < args.min_len or np.std(x) == 0:
            continue
        x_ls, breaks = remove_level_shifts(x, min_seg=args.min_seg)
        rec = dict(backend=backend, qubit=qubit, param=param, n=len(x),
                   start=s.index[0].date(), end=s.index[-1].date(), n_level_shifts=len(breaks))
        for tag, series in (("raw", x), ("ls", x_ls)):
            a, p = shuffle_test(series, args.n_surr, rng)
            rec[f"alpha_{tag}"] = a
            rec[f"p_memory_{tag}"] = p
        if rec["alpha_ls"] is not None and len(x) >= args.window + 2 * args.step:
            stat, p = time_variation_test(x_ls, rec["alpha_ls"], args.window, args.step,
                                          args.n_surr_tv, seed=args.seed + 7919 * i)
            rec["local_h_std"] = stat
            rec["p_timevar"] = p
        else:
            rec["local_h_std"] = np.nan
            rec["p_timevar"] = np.nan
        rows.append(rec)
        keep[(backend, qubit, param)] = (s.index, x, x_ls, breaks)
        if (i + 1) % 50 == 0:
            print(f"  {i + 1} series analysed ...", flush=True)
    res = pd.DataFrame(rows)
    res.attrs["new_share"] = {p: float(np.median(v)) for p, v in share.items()}
    res.attrs["n_all"] = {p: len(v) for p, v in share.items()}
    for col in ("p_memory_raw", "p_memory_ls", "p_timevar"):
        res[col.replace("p_", "sig_")] = False
        for _, idx in res.groupby("param").groups.items():
            res.loc[idx, col.replace("p_", "sig_")] = benjamini_hochberg(res.loc[idx, col].values)
    return res, keep


def white_noise_reference(n: int, reps: int = 300) -> tuple[float, float]:
    """Mean and 95% quantile of DFA-alpha for white noise of length n."""
    rng = np.random.default_rng(123)
    a = np.array([alpha(rng.normal(size=n)) for _ in range(reps)])
    return float(np.mean(a)), float(np.quantile(a, 0.95))


def write_summary(res: pd.DataFrame, path: str, args) -> None:
    lines = ["# Stage 1 – Result of the Hurst analysis", ""]
    lines += [f"Data set: `{args.csv}` · series analysed: {len(res)} · "
              f"minimum length {args.min_len} new measurements · significance: Benjamini-Hochberg q = 0.05", ""]
    n_typ = int(res["n"].median()) if len(res) else 0
    wn_mean, wn_q95 = white_noise_reference(n_typ) if n_typ else (np.nan, np.nan)
    lines += [f"White-noise reference at n = {n_typ}: alpha ≈ {wn_mean:.2f} (95 % quantile {wn_q95:.2f})", ""]
    lines += ["Only new measurements are analysed; repeated reports of an old value are left out.", "",
              "| Quantity | Series in the file | New measurements (median share of days) | Long enough |", "|---|---|---|---|"]
    for p, n in res.attrs["n_all"].items():
        lines.append(f"| {p} | {n} | {100 * res.attrs['new_share'][p]:.0f} % | {(res['param'] == p).sum()} |")
    lines += ["", "| Quantity | Series | alpha raw (median) | alpha without shifts (median) | "
              "memory significant (without shifts) | H(t) time-varying significant |",
              "|---|---|---|---|---|---|"]
    for param, g in res.groupby("param"):
        tv = g["sig_timevar"].mean() if g["p_timevar"].notna().any() else np.nan
        lines.append(
            f"| {param} | {len(g)} | {g['alpha_raw'].median():.2f} | {g['alpha_ls'].median():.2f} | "
            f"{100 * g['sig_memory_ls'].mean():.0f} % | "
            f"{'–' if np.isnan(tv) else f'{100 * tv:.0f} %'} |"
        )
    lines += ["", "## How to read this", "",
              "- **alpha ≈ 0.5** → no memory; a Markov/white-noise model is sufficient.",
              "- **0.5 < alpha < 1** → stationary long memory (fGn-like) – supports the core assumption.",
              "- **alpha > 1** → non-stationary, drift-dominated (fBm-like).",
              "- *raw* vs. *without shifts*: if alpha drops clearly after removing level shifts, "
              "the apparent persistence comes mainly from recalibration/maintenance, not from 1/f noise.",
              "- **H(t) time-varying**: only if this fraction is clearly above 5 % is a "
              "*multi*fractional model (mmfBm) justified over plain fBm.", "",
              "## Caveat", "",
              "Daily values are themselves estimates with measurement noise. This adds white noise "
              "and pushes alpha towards 0.5 – the analysis is therefore rather conservative.", ""]
    with open(path, "w") as f:
        f.write("\n".join(lines))


def plots(res: pd.DataFrame, keep: dict, outdir: str, args) -> None:
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt

    params = sorted(res["param"].unique())
    n_typ = int(res["n"].median())
    wn_mean, wn_q95 = white_noise_reference(n_typ)

    # 1) Distribution of alpha per quantity
    fig, axes = plt.subplots(1, len(params), figsize=(4 * len(params), 3.6), sharey=True, squeeze=False)
    for ax, param in zip(axes[0], params):
        g = res[res["param"] == param]
        bins = np.linspace(0.2, 1.4, 31)
        ax.hist(g["alpha_raw"].dropna(), bins=bins, alpha=0.45, label="raw")
        ax.hist(g["alpha_ls"].dropna(), bins=bins, alpha=0.65, label="level shifts removed")
        ax.axvspan(0.0, wn_q95, color="grey", alpha=0.15, label="white noise (≤95th pct.)")
        ax.axvline(0.5, color="k", ls="--", lw=1)
        ax.set_title(param)
        ax.set_xlabel("DFA-alpha")
    axes[0][0].set_ylabel("number of qubits")
    axes[0][0].legend(fontsize=8)
    fig.tight_layout()
    fig.savefig(os.path.join(outdir, "alpha_distribution.png"), dpi=130)
    plt.close(fig)

    # 2) Example fluctuation curves F(n) (log-log) per quantity
    fig, axes = plt.subplots(1, len(params), figsize=(4 * len(params), 3.6), squeeze=False)
    for ax, param in zip(axes[0], params):
        g = res[res["param"] == param].sort_values("alpha_ls")
        picks = g.iloc[np.linspace(0, len(g) - 1, min(4, len(g))).astype(int)]
        for _, r in picks.iterrows():
            _, _, x_ls, _ = keep[(r["backend"], r["qubit"], r["param"])]
            lo, hi = dfa_range(len(x_ls))
            curve = en.dfa_fluctuation_curve(list(map(float, x_ls)), lo, hi)
            if curve:
                n, F = zip(*curve)
                ax.loglog(n, F, "o-", ms=3, label=f"q{r['qubit']} α={r['alpha_ls']:.2f}")
        ax.set_title(f"{param}: F(n)")
        ax.set_xlabel("window n [measurements]")
        ax.legend(fontsize=7)
    fig.tight_layout()
    fig.savefig(os.path.join(outdir, "fluctuation_curves.png"), dpi=130)
    plt.close(fig)

    # 3) Local H(t) for the series with the strongest time variation
    tv = res.dropna(subset=["p_timevar"]).sort_values("local_h_std", ascending=False).head(4)
    if len(tv):
        fig, axes = plt.subplots(len(tv), 2, figsize=(11, 2.6 * len(tv)), squeeze=False)
        for row, (_, r) in zip(axes, tv.iterrows()):
            idx, x, x_ls, breaks = keep[(r["backend"], r["qubit"], r["param"])]
            row[0].plot(idx, x, lw=0.8)
            for b in breaks:
                row[0].axvline(idx[b], color="r", lw=0.8, alpha=0.6)
            row[0].set_title(f"{r['param']} q{r['qubit']} (log), red = level shift", fontsize=9)
            lh = local_h(x_ls, args.window, args.step)
            centers = [idx[args.window // 2 + k * args.step] for k in range(len(lh))]
            row[1].plot(centers, lh, "o-")
            row[1].axhline(0.5, color="k", ls="--", lw=1)
            row[1].set_ylim(0, 1.3)
            for a in row:
                a.tick_params(axis="x", labelrotation=30, labelsize=8)
            row[1].set_title(f"local H(t), window {args.window} values · p = {r['p_timevar']:.3f}", fontsize=9)
        fig.tight_layout()
        fig.savefig(os.path.join(outdir, "local_hurst_examples.png"), dpi=130)
        plt.close(fig)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("csv")
    ap.add_argument("--out", default="results")
    ap.add_argument("--min-len", type=int, default=120, help="minimum number of new measurements")
    ap.add_argument("--min-seg", type=int, default=20, help="min. segment length for level-shift detection")
    ap.add_argument("--window", type=int, default=120, help="window for local H(t) [measurements]")
    ap.add_argument("--step", type=int, default=30)
    ap.add_argument("--n-surr", type=int, default=200, help="shuffle surrogates per series")
    ap.add_argument("--n-surr-tv", type=int, default=100, help="constant-H surrogates per series")
    ap.add_argument("--seed", type=int, default=1)
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)

    df = pd.read_csv(args.csv)
    print(f"{len(df)} rows, {df.groupby(['backend', 'qubit', 'param']).ngroups} series")
    res, keep = analyze(df, args)
    if res.empty:
        print("No series meets the minimum length – extend the time window or lower --min-len.")
        return
    res.to_csv(os.path.join(args.out, "per_series.csv"), index=False)
    write_summary(res, os.path.join(args.out, "summary.md"), args)
    plots(res, keep, args.out, args)
    print(open(os.path.join(args.out, "summary.md")).read())


if __name__ == "__main__":
    main()
