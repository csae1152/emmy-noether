#!/usr/bin/env python3
"""Stage 1c: calibration benchmark -- do history and regime detection help with
the decisions a compiler takes, or is the latest snapshot just as good?

    python run_benchmark.py ../stage1/data/ibm_fez.csv --out results/ibm_fez

Input: the CSV of ../stage1/fetch_ibm_history.py (backend, calibrated_at, qubit,
param, value). Output: report.md (answer and matrix), matrix.csv, ledger.csv (loss per day),
details.csv, matrix.png, run.json (settings, versions and hashes to reproduce the numbers).
The questions, losses and decision rules are described in README.md.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import sys
from dataclasses import asdict, replace
from multiprocessing import Pool

import numpy as np
import pandas as pd

from matrix_lib import REGIMES, STRATEGIES, TASKS, Config, compare, estimate_series, evaluate, load, oracle_series

SCHEMA = "emmy-noether-calibration-benchmark/1"
TASK_NAMES = {
    "layout": "Qubit selection (next run)",
    "pinning": "Qubit selection (pinned for 7 days)",
    "esp": "Expected success rate",
    "retry": "Retry budget",
    "ranking": "Qubit ranking over 4 weeks",
}
NAMES = {"snapshot": "snapshot", "rolling": "moving average", "long_mean": "long-run mean", "ewma": "exp. average",
         "change_point": "change points only", "noether": "noether", "oracle": "oracle"}
SIMPLE = ("rolling", "long_mean", "ewma")                      # averages without regime detection
COLUMNS = [*((s, "snapshot") for s in (*SIMPLE, "change_point", "noether")),
           *(("noether", s) for s in SIMPLE), ("noether", "change_point")]
BOUND = [("oracle", "snapshot"), *(("oracle", s) for s in SIMPLE), ("oracle", "noether")]
MARK = {"better": "✓", "worse": "✗", "same": "=", "unclear": "?", "too little data": "–"}


def _series(task):
    seen, truth, cfg = task
    est, se, spread, flag = estimate_series(seen, cfg)
    return np.column_stack([est, oracle_series(seen, truth, cfg)]), se, spread, flag


def run_backend(x: np.ndarray, cfg: Config, thin: float = 0.0, pool=None):
    """Returns (loss, details) for one device."""
    seen = x.copy()
    if thin > 0:                                                # hide days from the strategies, not from the outcome
        rng = np.random.default_rng(cfg.seed)
        seen[rng.random(len(x)) < thin] = np.nan
    n, nq, np_ = x.shape
    jobs = [(seen[:, q, p], x[:, q, p], cfg) for q in range(nq) for p in range(np_)]
    res = pool.map(_series, jobs, chunksize=8) if pool else [_series(j) for j in jobs]
    shape = lambda i, *tail: np.stack([r[i] for r in res], axis=1).reshape(n, nq, np_, *tail)
    return evaluate(x, seen, shape(0, len(STRATEGIES)), shape(1), shape(2), shape(3), cfg)


def matrix(loss: pd.DataFrame, cfg: Config) -> pd.DataFrame:
    rows = []
    for task in TASKS:
        t = loss[loss["task"] == task]
        for regime in ("all", *REGIMES):
            g = t if regime == "all" else t[t["regime"] == REGIMES.index(regime)]
            if g.empty:
                rows += [dict(task=task, regime=regime, strategy=s, versus=v, days=0, blocks=0,
                              verdict="too little data") for s, v in COLUMNS + BOUND]
                continue
            daily = g.groupby(["day", "strategy"])["loss"].sum().unstack()
            count = g.groupby(["day", "strategy"])["weight"].sum().unstack()[0].sum()
            for s, v in COLUMNS + BOUND:
                a, b = daily[STRATEGIES.index(s)].to_numpy(), daily[STRATEGIES.index(v)].to_numpy()
                rows.append(dict(task=task, regime=regime, strategy=s, versus=v,
                                 loss=a.sum() / count, loss_versus=b.sum() / count,
                                 **compare(daily.index.to_numpy(), a, b, cfg)))
    return pd.DataFrame(rows)


def make_ledger(loss: pd.DataFrame, days: np.ndarray, cfg: Config) -> pd.DataFrame:
    """Loss per day, task and strategy, and what it gains against the snapshot
    (negative: history did harm that day)."""
    g = loss.groupby(["task", "day", "strategy"])[["loss", "weight"]].sum()
    t = (g["loss"] / g["weight"]).unstack()
    t.columns = [STRATEGIES[i] for i in t.columns]
    main = loss.sort_values("weight", kind="stable").groupby(["task", "day"])["regime"].last()
    out = t.rename_axis(columns="strategy").stack().rename("loss").reset_index()
    key = pd.MultiIndex.from_frame(out[["task", "day"]])
    out["gain"] = t["snapshot"].reindex(key).to_numpy() - out["loss"]
    out["regime"] = [REGIMES[i] for i in main.reindex(key)]
    out["date"] = pd.to_datetime(days[out["day"]]).strftime("%Y-%m-%d")
    order = {n: i for i, n in enumerate((*TASKS, *STRATEGIES))}
    out = out.sort_values(["task", "day", "strategy"], key=lambda c: c.map(order) if c.name != "day" else c)
    return out[["date", "task", "regime", "strategy", "loss", "gain"]].reset_index(drop=True)


def cell(m: pd.DataFrame, task: str, s: str, v: str, regime: str = "all") -> pd.Series:
    return m[(m.task == task) & (m.regime == regime) & (m.strategy == s) & (m.versus == v)].iloc[0]


def decide(m: pd.DataFrame, cfg: Config) -> dict[str, dict[str, str]]:
    """The decision rules of README.md. Uses the rows over all days only."""
    out = {}
    for task in TASKS:
        history = [cell(m, task, s, "snapshot") for s in (*SIMPLE, "noether")]
        regime = [cell(m, task, "noether", v) for v in SIMPLE]
        bound = [cell(m, task, "oracle", v) for v in SIMPLE]
        no_gain = lambda c: c.high <= cfg.same                  # a relevant gain is ruled out
        wins = lambda cells: ("too little data" if any(c.verdict == "too little data" for c in cells)
                              else "yes" if all(c.verdict == "better" for c in cells)
                              else "no" if any(no_gain(c) for c in cells) else "unclear")
        out[task] = {
            "history": "too little data" if any(c.verdict == "too little data" for c in history)
            else "yes" if any(c.verdict == "better" for c in history)
            else "no" if all(no_gain(c) for c in history) else "unclear",
            "regimes": wins(regime),
            "detector": wins(bound),
        }
    return out


def text(c: pd.Series) -> str:
    if not np.isfinite(c.get("effect", np.nan)) or c.verdict == "too little data":
        return "–"
    return f"{MARK[c.verdict]} {100 * c.effect:+.0f} % ({100 * c.low:+.0f} … {100 * c.high:+.0f})"


def headline(d: dict) -> list[str]:
    def names(key, value):
        return ", ".join(TASK_NAMES[t].lower() for t in TASKS if d[t][key] == value)
    lines = []
    for key, yes, no in (("history", "**History helps** (at least one history strategy beats the snapshot)",
                          "**The latest snapshot is as good or better**"),
                         ("regimes", "**Regime detection helps** (noether beats every simple average)",
                          "**Regime detection brings nothing over a simple average**"),
                         ("detector", "**A better shift detector could pay off** (even over the best simple average)",
                          "**A better shift detector is not worth building** (a perfect one would gain nothing relevant)")):
        for value, label in (("yes", yes), ("no", no), ("unclear", "Not decided by these data, "
                             + {"history": "history vs. snapshot", "regimes": "regime detection vs. simple averages",
                                "detector": "value of a better detector"}[key]),
                             ("too little data", "Too little data, " + key)):
            if names(key, value):
                lines.append(f"- {label}: {names(key, value)}.")
    if all(d[t]["history"] == "no" for t in TASKS):
        lines.insert(0, "- **Null result: on this device, no use of history beats the latest snapshot.**")
    return lines


def report(name: str, x: np.ndarray, m: pd.DataFrame, extra: pd.DataFrame, ledger: pd.DataFrame, cfg: Config, args) -> str:
    d = decide(m, cfg)
    e = extra.groupby(["measure", "strategy"])["value"].mean().unstack()
    n, nq, _ = x.shape
    new = np.isfinite(x).mean()
    size = min(cfg.circuit_qubits, max(1, nq // 2))
    L = [f"# Calibration benchmark: {name}", "",
         f"{nq} qubits · {n} days · new values on {100 * new:.0f} % of all days"
         + (f" · stress test: {100 * args.thin:.0f} % of the days hidden from all strategies" if args.thin else ""),
         "", "## Answer", "", *headline(d), "",
         "## Matrix, all days", "",
         "Reduction of the loss (positive = first strategy better), with 95 % confidence interval. "
         "✓ better, ✗ worse, = no relevant difference (within ±5 %), ? not decided, – too little data.", "",
         "| Task | " + " | ".join(f"{NAMES[s]} vs. {NAMES[v]}" for s, v in COLUMNS) + " |",
         "|---|" + "---|" * len(COLUMNS)]
    for task in TASKS:
        L.append(f"| {TASK_NAMES[task]} | " + " | ".join(text(cell(m, task, s, v)) for s, v in COLUMNS) + " |")
    L += ["", "## Bound: perfect shift detection", "",
          "The *oracle* knows on the day of a shift that it happened (from the complete series), and averages from there. "
          "No real program can do that; it shows how much a better detector could gain at most.", "",
          "| Task | " + " | ".join(f"oracle vs. {NAMES[v]}" for _, v in BOUND) + " |", "|---|" + "---|" * len(BOUND)]
    for task in TASKS:
        L.append(f"| {TASK_NAMES[task]} | " + " | ".join(text(cell(m, task, s, v)) for s, v in BOUND) + " |")
    L += ["", "## By quarter", "",
          "Reduction of the loss against the snapshot, without intervals: where did history help, where did it hurt? "
          "The daily values are in `ledger.csv`.", ""]
    q = ledger.assign(quarter=pd.PeriodIndex(ledger["date"], freq="Q").astype(str))
    q = q.groupby(["quarter", "task", "strategy"])["loss"].sum().unstack()
    quarters = sorted(q.index.get_level_values(0).unique())
    L += ["| Task | Strategy | " + " | ".join(quarters) + " | Days with less loss |", "|---|---|" + "---|" * (len(quarters) + 1)]
    for task in TASKS:
        for s in ("ewma", "noether"):
            v = [100 * (1 - q.loc[(k, task), s] / q.loc[(k, task), "snapshot"]) if (k, task) in q.index
                 and q.loc[(k, task), "snapshot"] > 0 else np.nan for k in quarters]
            days = ledger[(ledger.task == task) & (ledger.strategy == s)]["gain"]
            L.append(f"| {TASK_NAMES[task]} | {NAMES[s]} | " + " | ".join("–" if np.isnan(i) else f"{i:+.0f} %" for i in v)
                     + (f" | {100 * (days > 0).mean():.0f} % |" if len(days) else " | – |"))
    L += ["", "## By regime", "",
          "Regimes are assigned in hindsight. *calm*: no recent shift; *fresh*: up to 14 days after a level shift; "
          "*sparse*: fewer than 60 days of history or more than 25 % of the last 28 days missing; *crossing*: a shift "
          "happens within the next 7 days, which nobody can know. Descriptive only, not used for the answer.", "",
          "| Task | Regime | Days | noether vs. snapshot | noether vs. moving average | noether vs. long-run mean | noether vs. exp. average |",
          "|---|---|---|---|---|---|---|"]
    for task in TASKS:
        for r in REGIMES:
            c = [cell(m, task, "noether", v, r) for v in ("snapshot", *SIMPLE)]
            L.append(f"| {TASK_NAMES[task]} | {r} | {c[0].days} | " + " | ".join(text(i) for i in c) + " |")
    L += ["", "## In practical terms", "", f"Averages over all days, circuit on {size} qubits.", "",
          "| | " + " | ".join(NAMES[s] for s in STRATEGIES) + " |", "|---|" + "---|" * len(STRATEGIES)]
    pct = lambda v: f"{100 * v:.1f} %"
    for key, label, fmt in (("layout_success", "Success rate on the chosen qubits, next run", pct),
                            ("layout_promise", "… as promised by the strategy", pct),
                            ("pinning_success", "Success rate on the chosen qubits, pinned for 7 days", pct),
                            ("retry_enough", f"Runs with enough attempts (target {100 * (1 - cfg.tau):.0f} %)", pct),
                            ("retry_attempts", "Attempts planned / needed", lambda v: f"{v:.2f}"),
                            ("ranking_churn", "Chosen qubits replaced per week", pct)):
        if key in e.index:
            L.append(f"| {label} | " + " | ".join(fmt(e.loc[key, i]) for i in range(len(STRATEGIES))) + " |")
    L += ["", "## Limits", "",
          "- The success rate is a formula (T1, T2, readout and single-qubit gate errors of the reported values), not "
          "a measured one. **Two-qubit gate errors are not included**; on most "
          "devices they dominate. Connectivity between the chosen qubits is ignored as well.",
          "- Reported values contain measurement noise. Part of the gain of averaging is seeing through that noise.",
          "- One device is one sample. The intervals cover other weeks on this device, not other devices.", ""]
    return "\n".join(L)


def plot(ms: dict[str, pd.DataFrame], path: str) -> None:
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt
    from matplotlib.colors import LinearSegmentedColormap

    cmap = LinearSegmentedColormap.from_list("d", ["#b8292a", "#f29a9a", "#efefef", "#6aabf1", "#1757ac"])
    regs = ("all", *REGIMES)
    comps = [("rolling", "snapshot"), ("ewma", "snapshot"), ("noether", "snapshot"), *(("noether", s) for s in SIMPLE)]
    fig, axes = plt.subplots(len(ms), len(comps), figsize=(3.0 * len(comps) + 1.6, 3.1 * len(ms) + 0.6),
                             squeeze=False, sharey=True)
    for row, (name, m) in zip(axes, ms.items()):
        for ax, (s, v) in zip(row, comps):
            c = [[cell(m, t, s, v, r) for r in regs] for t in TASKS]
            z = np.array([[100 * i.effect if i.verdict != "too little data" else np.nan for i in r] for r in c], float)
            ax.imshow(np.clip(z, -50, 50), cmap=cmap, vmin=-50, vmax=50, aspect="auto")
            for i, r in enumerate(c):
                for j, k in enumerate(r):
                    dark = np.isfinite(z[i, j]) and abs(z[i, j]) > 35
                    ax.text(j, i, "–" if np.isnan(z[i, j]) else f"{MARK[k.verdict]} {z[i, j]:+.0f}", ha="center",
                            va="center", fontsize=8, color="white" if dark else "#191919")
            ax.set_xticks(range(len(regs)), regs, fontsize=8)
            ax.set_yticks(range(len(TASKS)), [TASK_NAMES[t] for t in TASKS], fontsize=8)
            ax.set_title(f"{NAMES[s]} vs. {NAMES[v]}", fontsize=9)
            ax.set_xticks(np.arange(-0.5, len(regs)), minor=True)
            ax.set_yticks(np.arange(-0.5, len(TASKS)), minor=True)
            ax.grid(which="minor", color="white", lw=2)
            ax.tick_params(which="both", length=0)
            ax.spines[:].set_visible(False)
        row[0].set_ylabel(name, fontsize=9)
    fig.suptitle("Reduction of the loss in %  ·  ✓ better  ✗ worse  = no relevant difference  ? not decided  – too little data",
                 fontsize=9, x=0.01, ha="left")
    fig.tight_layout()
    fig.savefig(path, dpi=150)
    plt.close(fig)


def sha256(path: str) -> str:
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("csv")
    ap.add_argument("--out", default="results")
    ap.add_argument("--rolling-days", type=int, default=Config.rolling_days, help="window of the moving average")
    ap.add_argument("--thin", type=float, default=0.0, metavar="SHARE",
                    help="stress test: hide this share of days from all strategies")
    ap.add_argument("--keep-repeats", action="store_true",
                    help="count identical consecutive values as new measurements")
    ap.add_argument("--procs", type=int, default=os.cpu_count())
    args = ap.parse_args()
    if not 0 <= args.thin < 1:
        ap.error("--thin must be at least 0 and less than 1")
    cfg = replace(Config(), rolling_days=args.rolling_days)
    os.makedirs(args.out, exist_ok=True)

    try:
        data = load(pd.read_csv(args.csv), args.keep_repeats)
    except ValueError as e:
        sys.exit(f"error: {e}")
    ms, details, reports, ledgers = {}, [], [], []
    with Pool(args.procs) as pool:
        for name, (x, days, qubits) in data.items():
            print(f"{name}: {len(qubits)} qubits, {len(x)} days", file=sys.stderr, flush=True)
            if len(x) < cfg.first_origin + 2 or len(qubits) < 10:
                print("  skipped: needs at least 16 days and 10 qubits", file=sys.stderr)
                continue
            loss, extra = run_backend(x, cfg, args.thin, pool)
            ms[name] = matrix(loss, cfg)
            ledger = make_ledger(loss, days, cfg)
            ledgers.append(ledger.assign(backend=name))
            reports.append(report(name, x, ms[name], extra, ledger, cfg, args))
            extra["strategy"] = [STRATEGIES[i] for i in extra["strategy"]]
            details.append(extra.groupby(["measure", "strategy"])["value"].mean().reset_index().assign(backend=name))
    if not ms:
        sys.exit("error: no device with enough data")
    p = lambda f: os.path.join(args.out, f)
    pd.concat([m.assign(backend=k) for k, m in ms.items()]).to_csv(p("matrix.csv"), index=False, float_format="%.8g")
    pd.concat(details).to_csv(p("details.csv"), index=False, float_format="%.8g")
    pd.concat(ledgers).to_csv(p("ledger.csv"), index=False, float_format="%.8g")
    with open(p("report.md"), "w", encoding="utf-8") as f:
        f.write("\n\n".join(reports))
    plot(ms, p("matrix.png"))
    here = os.path.dirname(os.path.abspath(__file__))
    with open(p("run.json"), "w") as f:
        json.dump({"schema": SCHEMA, "input": os.path.basename(args.csv), "input_sha256": sha256(args.csv),
                   "matrix_sha256": sha256(p("matrix.csv")), "ledger_sha256": sha256(p("ledger.csv")),
                   "code_sha256": {n: sha256(os.path.join(here, n)) for n in ("matrix_lib.py", "run_benchmark.py")},
                   "config": asdict(cfg), "thin": args.thin, "keep_repeats": args.keep_repeats,
                   "answer": {k: decide(m, cfg) for k, m in ms.items()},
                   "versions": {"python": platform.python_version(), "numpy": np.__version__, "pandas": pd.__version__}},
                  f, indent=2)
        f.write("\n")
    print("\n\n".join(reports))


if __name__ == "__main__":
    main()
