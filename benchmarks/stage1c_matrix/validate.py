#!/usr/bin/env python3
"""Checks the calibration benchmark on synthetic devices with a KNOWN answer.

A benchmark that can only say "history helps" is worthless, so some
devices are built such that history must NOT help:

  drift    slow random walk without measurement noise: the latest value is the
           best forecast, every average lags behind -> null result
  equal    all qubits equally good, values differ by daily noise only: nothing
           to choose from -> no gain in qubit selection
  static   qubits differ, plus daily noise: averaging helps, but without shifts
           regime detection cannot beat a simple average
  shifts   as static, plus a jump to a new level every ~120 days in every
           series: history helps; who wins among the averages is left open
  regimes  long quiet phases, large and rare jumps, strong daily noise: here
           regime detection MUST win, otherwise the benchmark is blind to it

    python validate.py            # must print PASS for every check
"""

from __future__ import annotations

import argparse
import os
import sys
from dataclasses import replace
from multiprocessing import Pool

import numpy as np
import pandas as pd

import emmy_noether as en
from matrix_lib import TASKS, Config, compare, drop_repeats, estimate_series, load, oracle_series
from run_benchmark import SIMPLE, cell, decide, matrix, run_backend

DAYS, QUBITS = 365, 50
CENTER = np.log([150e-6, 120e-6, 0.015, 2.5e-4])
SCENARIOS = ("drift", "equal", "static", "shifts", "regimes")


def device(kind: str, seed: int, days: int = DAYS, qubits: int = QUBITS) -> np.ndarray:
    rng = np.random.default_rng([seed, SCENARIOS.index(kind)])
    level = CENTER + 0.3 * rng.normal(size=(1, qubits, 4)) * (kind != "equal")
    x = np.repeat(level, days, axis=0)
    if kind == "drift":
        return x + 0.05 * np.cumsum(rng.normal(size=x.shape), axis=0)
    if kind == "shifts":
        for q in range(qubits):
            for p in range(4):
                for d in np.nonzero(rng.random(days) < 1 / 120)[0]:
                    x[d:, q, p] = CENTER[p] + 0.6 * rng.normal()
    if kind == "regimes":
        for q in range(qubits):
            for p in range(4):
                d = rng.integers(60, days - 60)
                x[d:, q, p] += 1.5 * rng.choice([-1, 1])
        return x + 0.4 * rng.normal(size=x.shape)
    return x + 0.2 * rng.normal(size=x.shape)


def job(task):
    kind, seed, thin = task
    loss, _ = run_backend(device(kind, seed), Config(), thin)
    return kind, seed, thin, matrix(loss, Config())


def false_alarms(reps: int, hurst: float) -> float:
    """Share of comparisons of two equally good strategies that are called
    better or worse. Daily losses with memory, as on real devices."""
    cfg = replace(Config(), same=0.0)                           # no tolerance: the strict test
    day = np.arange(14, 14 + 336)
    hits = 0
    for r in range(reps):
        # a slice of a long series: the generator gives every series a mean of exactly 0
        a, b = (np.exp(0.5 * z[: len(day)] / z.std()) for z in
                (np.asarray(en.generate_colored_noise(4096, hurst, 2 * r + i)) for i in (0, 1)))
        hits += compare(day, a, b, cfg)["verdict"] in ("better", "worse")
    return hits / reps


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", default="results/validation")
    ap.add_argument("--reps", type=int, default=6, help="devices per scenario")
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)
    cfg = Config()

    jobs = [(k, s, 0.0) for k in SCENARIOS for s in range(args.reps)] + [("shifts", s, 0.4) for s in range(args.reps)]
    with Pool() as pool:
        res = pool.map(job, jobs, chunksize=1)
    rows = []
    for kind, seed, thin, m in res:
        d = decide(m, cfg)
        for t in TASKS:
            rows.append(dict(scenario=kind + (" thinned" if thin else ""), seed=seed, task=t, **d[t],
                             **{f"{s} vs {v}": 100 * cell(m, t, s, v).effect for s, v in
                                (*((s, "snapshot") for s in (*SIMPLE, "noether")), *(("noether", s) for s in SIMPLE), ("oracle", "ewma"), ("oracle", "noether"))}))
    r = pd.DataFrame(rows)
    r.to_csv(os.path.join(args.out, "validation.csv"), index=False)
    num = [c for c in r.columns if " vs " in c]
    table = r.groupby(["scenario", "task"], sort=False)[num].median().round(1)
    for key in ("history", "regimes", "detector"):
        table[key] = r.groupby(["scenario", "task"], sort=False)[key].agg(
            lambda v: ", ".join(f"{n}× {k}" for k, n in v.value_counts().items()))
    pd.set_option("display.width", 250, "display.max_columns", 20, "display.max_colwidth", 60)
    print(table.to_string())

    def share(scenario, tasks, key, value):
        g = r[(r.scenario == scenario) & r.task.isin(tasks)]
        return (g[key] == value).mean()

    # a strategy must not see the future
    x = device("shifts", 99)[:, 0, 0]
    y = x.copy()
    y[200:] = 5.0
    before, after = estimate_series(x, cfg), estimate_series(y, cfg)
    blind = all(np.array_equal(a[:200], b[:200], equal_nan=True) for a, b in zip(before, after))

    # the oracle: right level from the first value after the shift, nothing earlier
    z = np.where(np.arange(100) < 60, 1.0, 3.0) + 0.01 * np.random.default_rng(1).normal(size=100)
    o = oracle_series(z, z, cfg)
    bound = np.isclose(o[59], z[:60].mean()) and np.isclose(o[60], z[60]) and np.isclose(o[99], z[60:].mean())

    # repeated reports are not measurements
    v = np.repeat(device("static", 1)[:120], 3, axis=0)
    w = v.copy()
    drop_repeats(w)
    repeats = np.isfinite(w).mean()

    # from the CSV format to the array: last value of a day wins, broken values are missing
    df = pd.DataFrame([("b", f"2026-01-0{d}T{h:02}:00:00Z", 0, p, val) for d, h, val in
                       ((1, 5, 0.1), (1, 9, 0.2), (3, 5, 0.3), (4, 5, 0.0)) for p in ("t1", "t2", "readout_error", "sx_error")],
                      columns=["backend", "calibrated_at", "qubit", "param", "value"])
    a = np.exp(load(df)["b"][0][:, 0, 0])
    loaded = np.allclose(a, [0.2, np.nan, 0.3, np.nan], equal_nan=True)
    # with measurement times: a copy is dropped, an equal new value is kept
    df = pd.DataFrame([("b", f"2026-01-0{d}T09:00:00Z", 0, p, 0.1, f"2026-01-0{m}T05:00:00Z") for d, m in ((1, 1), (2, 1), (3, 3))
                       for p in ("t1", "t2", "readout_error", "sx_error")],
                      columns=["backend", "calibrated_at", "qubit", "param", "value", "measured_at"])
    a = np.exp(load(df)["b"][0][:, 0, 0])
    loaded = loaded and np.allclose(a, [0.1, np.nan, 0.1], equal_nan=True)

    m1, m2 = (job(("shifts", 0, 0.4))[3] for _ in range(2))
    alarms = {h: false_alarms(1000, h) for h in (0.5, 0.7)}
    print("\nfalse alarms at 95 % confidence:", {f"H={h}": f"{100 * v:.1f} %" for h, v in alarms.items()}, "\n")

    choose = ("layout", "pinning")
    checks = {
        "no strategy sees the future": blind,
        "CSV: last value of a day, gaps and invalid values": loaded,
        "repeated reports are dropped": abs(repeats - 1 / 3) < 0.01,
        "same input, same numbers": m1.equals(m2),
        "false alarms of the comparison: at most 2 % for independent days, 6.5 % for H = 0.7":
            alarms[0.5] <= 0.02 and alarms[0.7] <= 0.065,
        "drift: history never helps": share("drift", TASKS, "history", "yes") == 0,
        "drift: null result is stated, not just 'undecided' (success rate, retry, ranking)":
            share("drift", ("esp", "retry", "ranking"), "history", "no") >= 0.9,
        "equal: no gain in qubit selection": share("equal", choose, "history", "yes") == 0,
        "equal: averaging still improves the expected success rate": share("equal", ("esp",), "history", "yes") == 1,
        "static: history helps qubit selection": share("static", choose, "history", "yes") >= 0.9,
        "static: regime detection is not credited": share("static", TASKS, "regimes", "yes") == 0,
        "shifts: history helps qubit selection": share("shifts", choose, "history", "yes") >= 0.9,
        "oracle: mean since the shift, from the day of the shift": bound,
        "drift, static: a perfect detector is not credited": share("drift", TASKS, "detector", "yes") == 0
            and share("static", TASKS, "detector", "yes") == 0,
        "shifts, regimes: a perfect detector is credited (success rate, ranking)":
            share("shifts", ("esp", "ranking"), "detector", "yes") >= 0.8
            and share("regimes", ("esp", "ranking"), "detector", "yes") >= 0.8,
        "regimes: regime detection is credited (success rate, ranking)":
            share("regimes", ("esp", "ranking"), "regimes", "yes") >= 0.8,
    }
    for name, ok in checks.items():
        print(f"  [{'PASS' if ok else 'FAIL'}] {name}")
    with open(os.path.join(args.out, "validation.md"), "w", encoding="utf-8") as f:
        f.write("# Validation of the calibration benchmark\n\n" + table.reset_index().to_markdown(index=False) + "\n\n"
                + "\n".join(f"- {'PASS' if ok else 'FAIL'}: {n}" for n, ok in checks.items()) + "\n")
    sys.exit(0 if all(checks.values()) else 1)


if __name__ == "__main__":
    main()
