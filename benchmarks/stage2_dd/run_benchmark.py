#!/usr/bin/env python3
"""Stage 2: Does knowing the noise exponent help choose better DD sequences?

Filter-function model of a single idle qubit under 1/f^beta dephasing noise
(beta = 2H - 1), with an additive per-pulse error eps. For each scenario
(H, idle window T, eps) we compare:

  none          no DD
  qiskit_xx     Qiskit PadDynamicalDecoupling default [X, X]
  cpmg8 / udd8  fixed 8-pulse sequences
  emmy_v0       legacy emmy-noether heuristic (dd_synth.rs, synthesize_dd_sequence)
  emmy_v1       filter-function-optimised plan_dd with the TRUE H
  emmy_v1_err   plan_dd with H misestimated by +-0.1 (worse of the two) --
                the Stage 1 estimator has sd ~0.05 at one year of daily data
  emmy_v1_noH   plan_dd WITHOUT noise characterisation (assumes beta = 0.5),
                i.e. using only T2* and the pulse error from calibration
  robust_H      plan_dd_robust with H known only to +-0.1 (realistic Stage 1)
  robust_noH    plan_dd_robust with no noise characterisation (beta in 0..0.9)
  tuned_fixed   the best single CPMG pulse count for this (T, eps), chosen
                WITHOUT knowing H (minimises error averaged over all H) --
                i.e. a well-tuned but noise-unaware compiler
  emmy_oracle   best CPMG/UDD with even n <= n_max for the TRUE H -- the
                upper bound of what H-aware selection can achieve

The product question is the gap between tuned_fixed and emmy_oracle: how much
error does knowing H remove, compared to the best noise-unaware choice?

    python run_benchmark.py --out results
"""

from __future__ import annotations

import argparse
import os

import numpy as np
import pandas as pd

import emmy_noether as en
from filterfn import cpmg, qiskit_xx, total_error, udd

HS = [0.5, 0.6, 0.7, 0.8, 0.9]
TS = [0.05, 0.2, 0.5]          # idle window in units of T2* (Ramsey chi = 1)
EPSS = [1e-4, 1e-3]            # error per pi pulse
MIN_GAP = 0.002                # minimum pulse spacing in units of T2*
N_CANDIDATES = [0, 2, 4, 6, 8, 12, 16, 24, 32, 48, 64, 96, 128]


def candidates(T: float):
    n_max = int(T / MIN_GAP)
    for n in N_CANDIDATES:
        if n <= n_max:
            yield f"cpmg{n}", cpmg(n, T)
            if n:
                yield f"udd{n}", udd(n, T)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="results")
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)

    rows = []
    for T in TS:
        for eps in EPSS:
            # error table for all CPMG candidates across H (for tuned_fixed)
            cand = list(candidates(T))
            table = {name: [total_error(seq, T, 2 * h - 1, eps) for h in HS] for name, seq in cand}
            cpmg_only = {k: v for k, v in table.items() if k.startswith("cpmg")}
            tuned_name = min(cpmg_only, key=lambda k: np.mean(cpmg_only[k]))
            for i, h in enumerate(HS):
                beta = 2 * h - 1
                emmy_seq = np.array(en.synthesize_dd_sequence(h, T, MIN_GAP, 8))

                def v1(beta_assumed):
                    _, n, times, _ = en.plan_dd(T, 1.0, beta_assumed, eps, MIN_GAP)
                    return total_error(np.array(times), T, beta, eps), n

                e_v1, n_v1 = v1(beta)
                e_mis = max(v1(min(max(2 * (h + d) - 1, 0.0), 0.95))[0] for d in (-0.1, 0.1))
                e_noh, _ = v1(0.5)

                def robust(blo, bhi):
                    _, n, times, _ = en.plan_dd_robust(T, 1.0, blo, bhi, eps, MIN_GAP)
                    return total_error(np.array(times), T, beta, eps)

                b_lo, b_hi = max(2 * (h - 0.1) - 1, 0.0), min(2 * (h + 0.1) - 1, 0.95)
                e_rob = robust(b_lo, b_hi)          # H known to +-0.1 (Stage 1 estimate)
                e_rob_noh = robust(0.0, 0.9)        # no noise characterisation at all
                oracle_name = min(table, key=lambda k: table[k][i])
                rec = dict(H=h, beta=beta, T=T, eps=eps,
                           none=total_error([], T, beta, eps),
                           qiskit_xx=total_error(qiskit_xx(T), T, beta, eps),
                           cpmg8=total_error(cpmg(8, T), T, beta, eps),
                           udd8=total_error(udd(8, T), T, beta, eps),
                           emmy_v0=total_error(emmy_seq, T, beta, eps),
                           emmy_v0_pulses=len(emmy_seq),
                           emmy_v0_odd=len(emmy_seq) % 2 == 1,
                           emmy_v1=e_v1, emmy_v1_pulses=n_v1, emmy_v1_err=e_mis, emmy_v1_noH=e_noh,
                           robust_H=e_rob, robust_noH=e_rob_noh,
                           tuned_fixed=table[tuned_name][i], tuned_fixed_seq=tuned_name,
                           emmy_oracle=table[oracle_name][i], emmy_oracle_seq=oracle_name)
                rows.append(rec)
    df = pd.DataFrame(rows)
    df["v1_gain_vs_qiskit"] = 1 - df["emmy_v1"] / df["qiskit_xx"]
    df["v1_gain_vs_tuned"] = 1 - df["emmy_v1"] / df["tuned_fixed"]
    df["noH_gain_vs_qiskit"] = 1 - df["emmy_v1_noH"] / df["qiskit_xx"]
    df["H_value"] = 1 - df["emmy_v1"] / df["emmy_v1_noH"]
    df["v1_vs_oracle"] = df["emmy_v1"] / df["emmy_oracle"]
    df["robust_H_gain_vs_qiskit"] = 1 - df["robust_H"] / df["qiskit_xx"]
    df["robust_noH_gain_vs_qiskit"] = 1 - df["robust_noH"] / df["qiskit_xx"]
    df["robust_H_vs_v1"] = df["robust_H"] / df["emmy_v1"]
    df.to_csv(os.path.join(args.out, "dd_benchmark.csv"), index=False)

    pd.set_option("display.width", 200)
    cols = ["H", "T", "eps", "qiskit_xx", "emmy_v0", "emmy_v1", "emmy_v1_err", "robust_H", "robust_noH",
            "v1_gain_vs_qiskit", "robust_H_gain_vs_qiskit", "robust_noH_gain_vs_qiskit"]
    print(df[cols].to_string(index=False, float_format=lambda v: f"{v:.2e}" if abs(v) < 0.01 else f"{v:.3f}"))
    print("\nMedian over all scenarios:")
    gcols = ["v1_gain_vs_qiskit", "robust_H_gain_vs_qiskit", "robust_noH_gain_vs_qiskit", "H_value", "robust_H_vs_v1"]
    print(df[gcols].median().round(3).to_string())
    print("H > 0.5 only:")
    print(df[df["H"] > 0.5][gcols].median().round(3).to_string())
    for col in ("emmy_v0", "emmy_v1", "emmy_v1_err", "emmy_v1_noH", "robust_H", "robust_noH"):
        worse = int((df[col] > df["qiskit_xx"] * 1.0001).sum())
        print(f"{col:12s} worse than Qiskit XX in {worse:2d} of {len(df)} scenarios; "
              f"worst ratio {(df[col] / df['qiskit_xx']).max():.2f}")

    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt

    fig, axes = plt.subplots(len(EPSS), len(TS), figsize=(4.2 * len(TS), 3.4 * len(EPSS)), sharex=True)
    for r, eps in enumerate(EPSS):
        for c, T in enumerate(TS):
            ax = axes[r][c]
            g = df[(df["T"] == T) & (df["eps"] == eps)]
            for col, style in [("none", "k:"), ("qiskit_xx", "C0--"), ("emmy_v0", "C3-x"),
                               ("robust_noH", "C2-s"), ("robust_H", "C4-^"), ("emmy_v1", "C1-o")]:
                ax.semilogy(g["H"], g[col], style, label=col, ms=4)
            ax.set_title(f"T = {T} T2*, ε = {eps:g}", fontsize=9)
            if r == len(EPSS) - 1:
                ax.set_xlabel("Hurst exponent H (β = 2H−1)")
            if c == 0:
                ax.set_ylabel("total error")
    axes[0][0].legend(fontsize=7)
    fig.tight_layout()
    fig.savefig(os.path.join(args.out, "dd_benchmark.png"), dpi=130)


if __name__ == "__main__":
    main()
