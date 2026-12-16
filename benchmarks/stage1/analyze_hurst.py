#!/usr/bin/env python3
"""Stufe 1, Schritt 2: Prueft die Grundannahme von Emmy Noether auf echten
Kalibrierungsdaten.

Zwei Hypothesen, jeweils gegen eine explizite Nullhypothese getestet:

  (A) Langzeitgedaechtnis: Die Kalibrierungsreihen haben DFA-alpha > 0.5.
      H0: keine zeitliche Korrelation -> Shuffle-Surrogate.

  (B) Zeitvariables H (der mmfBm-Kern): Das lokale H(t) schwankt staerker,
      als der Schaetzer bei konstantem H allein schon schwanken wuerde.
      H0: konstantes H -> synthetische Reihen gleicher Laenge.

Mehrfachtests ueber alle Qubits werden mit Benjamini-Hochberg (q = 0.05)
korrigiert. Jede Reihe wird zweimal analysiert: roh und nach Entfernen von
Niveau-Spruengen (Rekalibrierung/Wartung koennen sonst kuenstliche
"Persistenz" erzeugen).

    python analyze_hurst.py data/ibm_fez.csv --out results/ibm_fez

Ausgabe: per_series.csv, summary.md, mehrere PNG-Plots.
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
    daily_series,
    dfa_range,
    local_h,
    remove_level_shifts,
    shuffle_test,
    time_variation_test,
    transform,
)


def analyze(df: pd.DataFrame, args) -> tuple[pd.DataFrame, dict]:
    rng = np.random.default_rng(args.seed)
    rows, keep = [], {}
    groups = df.groupby(["backend", "qubit", "param"])
    for i, ((backend, qubit, param), g) in enumerate(groups):
        s = daily_series(g, max_gap_days=args.max_gap)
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
            print(f"  {i + 1} Reihen analysiert ...", flush=True)
    res = pd.DataFrame(rows)
    for col in ("p_memory_raw", "p_memory_ls", "p_timevar"):
        res[col.replace("p_", "sig_")] = False
        for _, idx in res.groupby("param").groups.items():
            res.loc[idx, col.replace("p_", "sig_")] = benjamini_hochberg(res.loc[idx, col].values)
    return res, keep


def white_noise_reference(n: int, reps: int = 300) -> tuple[float, float]:
    """Mittel und 95%-Quantil von DFA-alpha fuer weisses Rauschen der Laenge n."""
    rng = np.random.default_rng(123)
    a = np.array([alpha(rng.normal(size=n)) for _ in range(reps)])
    return float(np.mean(a)), float(np.quantile(a, 0.95))


def write_summary(res: pd.DataFrame, path: str, args) -> None:
    lines = ["# Stufe 1 – Ergebnis der Hurst-Analyse", ""]
    lines += [f"Datensatz: `{args.csv}` · Reihen analysiert: {len(res)} · "
              f"Mindestlaenge {args.min_len} Tage · Signifikanz: Benjamini-Hochberg q = 0.05", ""]
    n_typ = int(res["n"].median()) if len(res) else 0
    wn_mean, wn_q95 = white_noise_reference(n_typ) if n_typ else (np.nan, np.nan)
    lines += [f"Referenz weisses Rauschen bei n = {n_typ}: alpha ≈ {wn_mean:.2f} (95 %-Quantil {wn_q95:.2f})", ""]
    lines += ["| Kennzahl | Reihen | alpha roh (Median) | alpha ohne Spruenge (Median) | "
              "Gedaechtnis signifikant (ohne Spruenge) | H(t) zeitvariabel signifikant |",
              "|---|---|---|---|---|---|"]
    for param, g in res.groupby("param"):
        tv = g["sig_timevar"].mean() if g["p_timevar"].notna().any() else np.nan
        lines.append(
            f"| {param} | {len(g)} | {g['alpha_raw'].median():.2f} | {g['alpha_ls'].median():.2f} | "
            f"{100 * g['sig_memory_ls'].mean():.0f} % | "
            f"{'–' if np.isnan(tv) else f'{100 * tv:.0f} %'} |"
        )
    lines += ["", "## Lesart", "",
              "- **alpha ≈ 0.5** → kein Gedaechtnis; ein Markov-/Weissrauschmodell reicht.",
              "- **0.5 < alpha < 1** → stationaeres Langzeitgedaechtnis (fGn-artig) – stuetzt die Grundannahme.",
              "- **alpha > 1** → nicht-stationaer, Drift-dominiert (fBm-artig).",
              "- *roh* vs. *ohne Spruenge*: Faellt alpha nach Entfernen der Niveau-Spruenge deutlich, "
              "stammt die scheinbare Persistenz vor allem von Rekalibrierung/Wartung, nicht von 1/f-Rauschen.",
              "- **H(t) zeitvariabel**: Nur wenn dieser Anteil deutlich ueber 5 % liegt, ist ein "
              "*multi*fraktionales Modell (mmfBm) gegenueber einfachem fBm gerechtfertigt.", "",
              "## Vorbehalt", "",
              "Tageswerte sind selbst Schaetzungen mit Messrauschen. Dieses addiert weisses Rauschen "
              "und drueckt alpha Richtung 0.5 – die Analyse ist also eher konservativ.", ""]
    with open(path, "w") as f:
        f.write("\n".join(lines))


def plots(res: pd.DataFrame, keep: dict, outdir: str, args) -> None:
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt

    params = sorted(res["param"].unique())
    n_typ = int(res["n"].median())
    wn_mean, wn_q95 = white_noise_reference(n_typ)

    # 1) Verteilung von alpha je Kennzahl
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

    # 2) Beispiel-Fluktuationskurven F(n) (Log-Log) je Kennzahl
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
        ax.set_xlabel("window n [days]")
        ax.legend(fontsize=7)
    fig.tight_layout()
    fig.savefig(os.path.join(outdir, "fluctuation_curves.png"), dpi=130)
    plt.close(fig)

    # 3) Lokales H(t) fuer die Reihen mit der staerksten Zeitvariation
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
            row[1].set_title(f"local H(t), window {args.window} d · p = {r['p_timevar']:.3f}", fontsize=9)
        fig.tight_layout()
        fig.savefig(os.path.join(outdir, "local_hurst_examples.png"), dpi=130)
        plt.close(fig)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("csv")
    ap.add_argument("--out", default="results")
    ap.add_argument("--min-len", type=int, default=120, help="Mindestlaenge der Tagesreihe")
    ap.add_argument("--max-gap", type=int, default=3, help="max. interpolierte Luecke in Tagen")
    ap.add_argument("--min-seg", type=int, default=20, help="min. Segmentlaenge fuer Sprungerkennung")
    ap.add_argument("--window", type=int, default=120, help="Fenster fuer lokales H(t) [Tage]")
    ap.add_argument("--step", type=int, default=30)
    ap.add_argument("--n-surr", type=int, default=200, help="Shuffle-Surrogate je Reihe")
    ap.add_argument("--n-surr-tv", type=int, default=100, help="Konstant-H-Surrogate je Reihe")
    ap.add_argument("--seed", type=int, default=1)
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)

    df = pd.read_csv(args.csv)
    print(f"{len(df)} Zeilen, {df.groupby(['backend', 'qubit', 'param']).ngroups} Reihen")
    res, keep = analyze(df, args)
    if res.empty:
        print("Keine Reihe erfuellt die Mindestlaenge – Zeitraum verlaengern oder --min-len senken.")
        return
    res.to_csv(os.path.join(args.out, "per_series.csv"), index=False)
    write_summary(res, os.path.join(args.out, "summary.md"), args)
    plots(res, keep, args.out, args)
    print(open(os.path.join(args.out, "summary.md")).read())


if __name__ == "__main__":
    main()
