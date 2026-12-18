#!/usr/bin/env python3
"""Figures for the extended validation (reads the CSVs of validate_extended.py).

    python plot_extended.py ../../paper/figures/extended
"""

from __future__ import annotations

import os
import sys

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt
import pandas as pd

C = ["#257de0", "#f47230", "#00b894"]       # categorical slots 1-3 (validated default palette)
MK = ["o", "s", "^"]
LS = ["-", "--", ":"]
INK, INK2, GRID = "#191919", "#666666", "#e6e6e6"

plt.rcParams.update({
    "font.size": 9, "axes.edgecolor": INK2, "axes.labelcolor": INK, "xtick.color": INK2,
    "ytick.color": INK2, "axes.grid": True, "grid.color": GRID, "grid.linewidth": 0.6,
    "axes.spines.top": False, "axes.spines.right": False, "legend.frameon": False,
    "lines.linewidth": 2, "lines.markersize": 5,
})


def rej(p):
    return (p <= 0.05).mean()


def size_band(ax, label=True):
    ax.axhline(0.05, color=INK2, lw=1, ls=(0, (4, 3)))
    if label:
        ax.annotate("nominal 5 %", xy=(1, 0.05), xycoords=("axes fraction", "data"),
                    xytext=(-2, 3), textcoords="offset points", ha="right", color=INK2, fontsize=8)


def fig_test_a(d, out):
    e1 = pd.read_csv(os.path.join(d, "e1_testA_power.csv"))
    g = e1.groupby(["n", "h"])["p"].apply(rej).reset_index()
    fig, ax = plt.subplots(figsize=(4.6, 3.3))
    for i, (n, s) in enumerate(g.groupby("n")):
        ax.plot(s["h"], s["p"], color=C[i], marker=MK[i], ls=LS[i], label=f"N = {n}")
    size_band(ax)
    ax.set_xlabel("true Hurst exponent H")
    ax.set_ylabel("rejection rate of test A")
    ax.set_ylim(0, 1.03)
    ax.legend(loc="center right")
    fig.tight_layout()
    fig.savefig(os.path.join(out, "testA_power.png"), dpi=200)


def fig_test_b(d, out):
    e2 = pd.read_csv(os.path.join(d, "e2_testB_power.csv"))
    e5 = pd.read_csv(os.path.join(d, "e5_window.csv"))
    g = e2.groupby(["scenario", "n"])["p"].apply(rej).reset_index()
    fig, axes = plt.subplots(1, 2, figsize=(7.6, 3.2))
    ax = axes[0]
    for i, n in enumerate((365, 730)):
        for kind, ls_, mk in (("step", "-", "o"), ("ramp", "--", "s")):
            s = g[(g["n"] == n) & g["scenario"].str.startswith(kind)]
            dx = s["scenario"].str.split("_").str[1].astype(float)
            ax.plot(dx, s["p"], color=C[i], ls=ls_, marker=mk, label=f"{kind}, N = {n}")
    size_band(ax)
    ax.set_xlabel(r"total change of H ($0.55 \to 0.55+\Delta$)")
    ax.set_ylabel("rejection rate of test B")
    ax.set_ylim(0, 1.03)
    ax.set_title("power", fontsize=9, color=INK)
    ax.legend(fontsize=7.5, loc="upper left")

    ax = axes[1]
    w = e5.groupby(["scenario", "window"])["p"].apply(rej).reset_index()
    for i, (sc, lab) in enumerate((("step_0.3", r"step $\Delta=0.3$ (power)"),
                                    ("const_0.7", "constant H = 0.7 (size)"))):
        s = w[w["scenario"] == sc]
        ax.plot(s["window"], s["p"], color=C[i], marker=MK[i], ls=LS[i], label=lab)
    size_band(ax, label=False)
    ax.set_xlabel("sliding-window length [days]  (N = 730)")
    ax.set_ylim(0, 1.03)
    ax.set_xticks([60, 90, 120, 180])
    ax.set_title("window length", fontsize=9, color=INK)
    ax.legend(fontsize=7.5, loc="center right")
    fig.tight_layout()
    fig.savefig(os.path.join(out, "testB_power.png"), dpi=200)


def fig_noise(d, out):
    e3 = pd.read_csv(os.path.join(d, "e3_measurement_noise.csv"))
    g = e3.groupby(["h", "ratio"]).agg(alpha=("alpha", "mean"), p=("p", rej)).reset_index()
    fig, axes = plt.subplots(1, 2, figsize=(7.6, 3.0))
    for i, (h, s) in enumerate(g.groupby("h")):
        axes[0].plot(s["ratio"], s["alpha"], color=C[i], marker=MK[i], ls=LS[i], label=f"H = {h}")
        axes[1].plot(s["ratio"], s["p"], color=C[i], marker=MK[i], ls=LS[i], label=f"H = {h}")
    axes[0].set_ylabel(r"mean $\hat\alpha$")
    axes[1].set_ylabel("rejection rate of test A")
    axes[1].set_ylim(0, 1.03)
    size_band(axes[1])
    for ax in axes:
        ax.set_xlabel("variance ratio  measurement noise / signal")
    axes[0].legend(fontsize=8)
    fig.tight_layout()
    fig.savefig(os.path.join(out, "measurement_noise.png"), dpi=200)


def fig_penalty(d, out):
    e4 = pd.read_csv(os.path.join(d, "e4_penalty.csv"))
    g = e4.groupby(["scenario", "k"]).agg(nb=("n_breaks", "mean"), ac=("alpha_corr", "mean")).reset_index()
    fig, axes = plt.subplots(1, 2, figsize=(7.6, 3.0))
    for i, (sc, lab) in enumerate((("none", "no true shift"), ("shifts", "two true shifts"))):
        s = g[g["scenario"] == sc]
        axes[0].plot(s["k"], s["nb"], color=C[i], marker=MK[i], ls=LS[i], label=lab)
        axes[1].plot(s["k"], s["ac"], color=C[i], marker=MK[i], ls=LS[i], label=lab)
    axes[1].axhline(0.75, color=INK2, lw=1, ls=(0, (4, 3)))
    axes[1].annotate("true H = 0.75", xy=(1, 0.75), xycoords=("axes fraction", "data"),
                     xytext=(-2, 3), textcoords="offset points", ha="right", color=INK2, fontsize=8)
    axes[0].set_ylabel("detected level shifts (mean)")
    axes[1].set_ylabel(r"mean $\hat\alpha$ after correction")
    for ax in axes:
        ax.set_xscale("log", base=2)
        ax.set_xticks([1, 2, 4, 8, 16, 32])
        ax.set_xticklabels(["1", "2", "4", "8", "16", "32"])
        ax.set_xlabel(r"penalty factor $k$ in $k\,\hat\sigma^2\log N$")
    axes[0].legend(fontsize=8)
    fig.tight_layout()
    fig.savefig(os.path.join(out, "penalty_sweep.png"), dpi=200)


def main() -> None:
    d = sys.argv[1] if len(sys.argv) > 1 else "results/extended"
    for f in (fig_test_a, fig_test_b, fig_noise, fig_penalty):
        f(d, d)
    print("figures written to", d)


if __name__ == "__main__":
    main()
