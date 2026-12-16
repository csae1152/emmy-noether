#!/usr/bin/env python3
"""Stufe 1, Schritt 0: Wie gut ist der DFA-Schaetzer bei KURZEN Reihen?

IBM liefert ca. eine Kalibrierung pro Tag -> 180-730 Punkte pro Qubit.
Bevor man echte Daten interpretiert, muss man wissen, wie stark der
Schaetzer bei dieser Laenge verzerrt ist und wie stark er streut.

Erzeugt synthetisches Rauschen mit bekanntem H (emmy_noether.generate_colored_noise)
und schaetzt es mit derselben DFA-Konfiguration wie analyze_hurst.py.

    python validate_estimator.py --out results/validation
"""

from __future__ import annotations

import argparse
import os

import numpy as np
import pandas as pd

import emmy_noether as en
from stage1_lib import alpha


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="results/validation")
    ap.add_argument("--reps", type=int, default=200)
    ap.add_argument("--lengths", default="180,365,730")
    ap.add_argument("--hursts", default="0.5,0.6,0.7,0.8,0.9")
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)

    rows = []
    for n in map(int, args.lengths.split(",")):
        for h in map(float, args.hursts.split(",")):
            est = [alpha(np.asarray(en.generate_colored_noise(n, h, 1000 + r))) for r in range(args.reps)]
            est = np.array([e for e in est if e is not None])
            rows.append(
                dict(length=n, h_true=h, h_mean=est.mean(), bias=est.mean() - h,
                     h_std=est.std(), q05=np.quantile(est, 0.05), q95=np.quantile(est, 0.95))
            )
    df = pd.DataFrame(rows)
    df.to_csv(os.path.join(args.out, "estimator_validation.csv"), index=False)
    print(df.to_string(index=False, float_format=lambda v: f"{v:.3f}"))

    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt

    fig, ax = plt.subplots(figsize=(6, 4.5))
    for n, g in df.groupby("length"):
        ax.errorbar(g["h_true"], g["h_mean"], yerr=g["h_std"], marker="o", capsize=3, label=f"n = {n}")
    lim = [0.4, 1.0]
    ax.plot(lim, lim, "k--", lw=1, label="ideal")
    ax.set_xlabel("wahres H (Synthese)")
    ax.set_ylabel("geschaetztes DFA-alpha (Mittel ± 1σ)")
    ax.set_title("DFA-Schaetzer bei kurzen Reihen")
    ax.legend()
    fig.tight_layout()
    fig.savefig(os.path.join(args.out, "estimator_validation.png"), dpi=130)


if __name__ == "__main__":
    main()
