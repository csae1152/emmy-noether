#!/usr/bin/env python3
"""Stage 1, extended validation: size, power and robustness of the pipeline.

All experiments use synthetic data with known ground truth and the same
estimator and test code as analyze_hurst.py (stage1_lib). They answer the
questions a referee would ask before trusting a result on hardware data:

  e1  size and power of test A (long memory) vs. H and series length
  e2  size and power of test B (time-varying H) vs. size of the change,
      including data from an EXACT fGn generator (Davies-Harte) to check that
      the spectral-synthesis surrogates do not miscalibrate the test, and
      uncorrected level shifts as a source of false positives
  e3  bias of alpha from additive white measurement noise
  e4  sensitivity of level-shift removal to the penalty factor
  e5  sensitivity of test B to the sliding-window length
  e6  cross-check of the Rust DFA against an independent numpy DFA, and of the
      spectral-synthesis generator against exact fGn
  e7  values that are not measured every day: repeated reports of the old value,
      interpolation, or only the new measurements

    python validate_extended.py --out ../../paper/figures/extended            # all
    python validate_extended.py --out results/ext --only e1,e3 --quick         # smoke test

Results are written as CSV (one per experiment) plus summary.json; figures
are made by plot_extended.py.
"""

from __future__ import annotations

import argparse
import json
import os
import time
from multiprocessing import Pool

import numpy as np
import pandas as pd

import emmy_noether as en
from stage1_lib import alpha, local_h, remove_level_shifts, shuffle_test, time_variation_test


# ---------------------------------------------------------------------------
# Generators
# ---------------------------------------------------------------------------

def spectral(n: int, h: float, seed: int) -> np.ndarray:
    """Spectral-synthesis generator used by the pipeline (Rust, noise_gen.rs)."""
    return np.asarray(en.generate_colored_noise(n, h, seed))


def davies_harte(n: int, h: float, rng: np.random.Generator) -> np.ndarray:
    """Exact fractional Gaussian noise by circulant embedding (Davies & Harte 1987)."""
    k = np.arange(n + 1)
    gamma = 0.5 * (np.abs(k + 1) ** (2 * h) - 2 * np.abs(k) ** (2 * h) + np.abs(k - 1) ** (2 * h))
    row = np.concatenate([gamma, gamma[-2:0:-1]])          # length 2n
    lam = np.fft.fft(row).real
    lam = np.clip(lam, 0, None)                              # tiny negative round-off only
    m = len(row)
    z = rng.normal(size=m) + 1j * rng.normal(size=m)
    w = np.fft.fft(np.sqrt(lam / (2 * m)) * z)
    x = w.real[:n]
    return (x - x.mean()) / x.std()


def step_series(n: int, h1: float, h2: float, seed: int) -> np.ndarray:
    """First half with exponent h1, second half with h2 (as in make_demo_data)."""
    half = n // 2
    a = spectral(half, h1, seed)
    b = spectral(n - half, h2, seed + 7919)
    return np.concatenate([(a - a.mean()) / a.std(), (b - b.mean()) / b.std()])


def ramp_series(n: int, h1: float, h2: float, seed: int, blocks: int = 6) -> np.ndarray:
    """Piecewise-constant approximation of a linear drift of H from h1 to h2."""
    edges = np.linspace(0, n, blocks + 1).astype(int)
    parts = []
    for i, (a, b) in enumerate(zip(edges[:-1], edges[1:])):
        h = h1 + (h2 - h1) * i / (blocks - 1)
        p = spectral(b - a, h, seed + 104729 * i)
        parts.append((p - p.mean()) / p.std())
    return np.concatenate(parts)


# ---------------------------------------------------------------------------
# Experiments (each job is one replicate; returns a dict)
# ---------------------------------------------------------------------------

def job_e1(args):
    n, h, rep, m_a = args
    rng = np.random.default_rng(10_000_000 + rep * 97 + int(h * 1000) + n)
    x = spectral(n, h, 2_000_000 + rep * 31 + int(h * 1000) * 7 + n)
    a, p = shuffle_test(x, m_a, rng)
    return dict(n=n, h=h, rep=rep, alpha=a, p=p)


def job_e2(args):
    scenario, n, rep, m_b, window, step = args
    seed = 3_000_000 + rep * 1009 + n * 3 + hash(scenario) % 10_000
    rng = np.random.default_rng(seed)
    corrected = None
    if scenario.startswith("const_"):
        h = float(scenario.split("_")[1])
        x = spectral(n, h, seed)
    elif scenario.startswith("exact_"):
        h = float(scenario.split("_")[1])
        x = davies_harte(n, h, rng)
    elif scenario.startswith("step_"):
        d = float(scenario.split("_")[1])
        x = step_series(n, 0.55, 0.55 + d, seed)
    elif scenario.startswith("ramp_"):
        d = float(scenario.split("_")[1])
        x = ramp_series(n, 0.55, 0.55 + d, seed)
    elif scenario.startswith("shift_"):
        # H = 0.7 constant plus two level shifts of 1.6 and 2.4 sd
        x = spectral(n, 0.7, seed)
        x[int(0.37 * n):] += 1.6
        x[int(0.72 * n):] -= 2.4
        corrected = scenario.endswith("corr")
        if corrected:
            x, _ = remove_level_shifts(x)
    else:
        raise ValueError(scenario)
    a = alpha(x)
    stat, p = time_variation_test(x, a, window, step, m_b, seed + 17)
    return dict(scenario=scenario, n=n, rep=rep, window=window, alpha=a, stat=stat, p=p)


def job_e3(args):
    h, ratio, rep, m_a = args
    seed = 4_000_000 + rep * 13 + int(h * 100) * 1000 + int(ratio * 100)
    rng = np.random.default_rng(seed)
    x = spectral(365, h, seed)
    x = x + np.sqrt(ratio) * rng.normal(size=len(x))
    a, p = shuffle_test(x, m_a, rng)
    return dict(h=h, ratio=ratio, rep=rep, alpha=a, p=p)


def job_e4(args):
    k, scenario, rep = args
    seed = 5_000_000 + rep * 7 + (1 if scenario == "shifts" else 0) * 100_000
    n = 400
    x = spectral(n, 0.75, seed)
    if scenario == "shifts":
        x[150:] += 1.6
        x[290:] -= 2.4
    y, br = remove_level_shifts(x, penalty_factor=k)
    hits = sum(any(abs(b - t) <= 5 for b in br) for t in (150, 290)) if scenario == "shifts" else 0
    return dict(k=k, scenario=scenario, rep=rep, n_breaks=len(br), hits=hits,
                alpha_raw=alpha(x), alpha_corr=alpha(y))


# ---------------------------------------------------------------------------
# e6: deterministic cross-checks (small, run in the main process)
# ---------------------------------------------------------------------------

def job_e7(args):
    """A quantity that is measured anew on a share p of 365 days."""
    h, p, mode, rep, m_surr = args
    n = 365
    seed = 700_000 + rep
    rng = np.random.default_rng([seed, int(100 * h), int(100 * p)])
    x = spectral(n, h, seed)
    new = rng.random(n) < p
    new[0] = True
    idx = np.nonzero(new)[0]
    if mode == "copies":
        y = x[idx][np.cumsum(new) - 1]
    elif mode == "interpolated":
        y = np.interp(np.arange(n), idx, x[idx])
    else:
        y = x[idx]
    y, breaks = remove_level_shifts(y)
    a, pv = shuffle_test(y, m_surr, rng)
    return dict(H=h, p=p, mode=mode, rep=rep, alpha=a, reject=pv <= 0.05, n=len(y), n_shifts=len(breaks))


def dfa_numpy(x: np.ndarray, lo: int, hi: int) -> float:
    """Independent DFA-1 using the same window grid as hurst.rs."""
    y = np.cumsum(x - x.mean())
    ns, fs = [], []
    n = lo
    while n <= hi:
        m = len(y) // n
        if m >= 2:
            seg = y[: m * n].reshape(m, n)
            t = np.arange(n)
            A = np.vstack([t, np.ones(n)]).T
            coef, *_ = np.linalg.lstsq(A, seg.T, rcond=None)
            res = seg - (A @ coef).T
            f = np.sqrt(np.mean(np.mean(res ** 2, axis=1)))
            if f > 0:
                ns.append(n)
                fs.append(f)
        n = next_window(n)
    return float(np.polyfit(np.log(ns), np.log(fs), 1)[0])


def next_window(n: int) -> int:
    # must match next_window() in core/src/hurst.rs
    return int(np.ceil(n * 1.3)) + 1


def e6(out: str, reps: int) -> dict:
    rng = np.random.default_rng(6)
    diffs = []
    for r in range(reps):
        n = int(rng.integers(150, 800))
        x = rng.normal(size=n).cumsum() * 0.05 + rng.normal(size=n)
        lo, hi = 4, n // 4
        diffs.append(abs(dfa_numpy(x, lo, hi) - en.estimate_hurst(list(map(float, x)), lo, hi)))
    rows = []
    for h in (0.5, 0.6, 0.7, 0.8, 0.9):
        for n in (365, 730):
            a_sp = [alpha(spectral(n, h, 600_000 + r)) for r in range(reps)]
            a_dh = [alpha(davies_harte(n, h, rng)) for r in range(reps)]
            # lag-1 autocorrelation vs. theory 2^(2H-1) - 1
            ac_sp = np.mean([np.corrcoef(s[:-1], s[1:])[0, 1]
                             for s in (spectral(n, h, 700_000 + r) for r in range(reps))])
            ac_dh = np.mean([np.corrcoef(s[:-1], s[1:])[0, 1]
                             for s in (davies_harte(n, h, rng) for _ in range(reps))])
            rows.append(dict(h=h, n=n, alpha_spectral=np.mean(a_sp), sd_spectral=np.std(a_sp),
                             alpha_exact=np.mean(a_dh), sd_exact=np.std(a_dh),
                             rho1_theory=2 ** (2 * h - 1) - 1, rho1_spectral=ac_sp, rho1_exact=ac_dh))
    df = pd.DataFrame(rows)
    df.to_csv(os.path.join(out, "e6_generators.csv"), index=False)
    return dict(dfa_max_abs_diff=float(np.max(diffs)), dfa_mean_abs_diff=float(np.mean(diffs)),
                dfa_reps=reps)


# ---------------------------------------------------------------------------

def run(pool, fn, jobs, name, out):
    t = time.time()
    res = pool.map(fn, jobs, chunksize=max(1, len(jobs) // 64))
    df = pd.DataFrame(res)
    df.to_csv(os.path.join(out, f"{name}.csv"), index=False)
    print(f"{name}: {len(jobs)} jobs in {time.time() - t:.0f} s", flush=True)
    return df


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", default="results/extended")
    ap.add_argument("--only", default="e1,e2,e3,e4,e5,e6,e7")
    ap.add_argument("--quick", action="store_true", help="few replicates, for a smoke test")
    ap.add_argument("--procs", type=int, default=os.cpu_count())
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)
    which = set(args.only.split(","))
    R = 20 if args.quick else 500       # replicates for cheap experiments
    RB = 10 if args.quick else 300      # replicates for test B
    MA = 50 if args.quick else 500      # shuffle surrogates
    MB = 30 if args.quick else 200      # constant-H surrogates

    summary_path = os.path.join(args.out, "summary.json")
    summary = json.load(open(summary_path)) if os.path.exists(summary_path) else {}
    with Pool(args.procs) as pool:
        if "e1" in which:
            jobs = [(n, h, r, MA) for n in (180, 365, 730) for h in (0.5, 0.55, 0.6, 0.65, 0.7, 0.8)
                    for r in range(R)]
            run(pool, job_e1, jobs, "e1_testA_power", args.out)
        if "e2" in which:
            scen = ["const_0.5", "const_0.7", "const_0.9", "exact_0.5", "exact_0.7", "exact_0.9",
                    "step_0.1", "step_0.2", "step_0.3", "step_0.4", "ramp_0.2", "ramp_0.4",
                    "shift_raw", "shift_corr"]
            jobs = [(s, n, r, MB, 120, 30) for s in scen for n in (365, 730) for r in range(RB)]
            run(pool, job_e2, jobs, "e2_testB_power", args.out)
        if "e3" in which:
            jobs = [(h, q, r, MA) for h in (0.5, 0.7, 0.9) for q in (0, 0.25, 0.5, 1, 2, 4)
                    for r in range(R)]
            run(pool, job_e3, jobs, "e3_measurement_noise", args.out)
        if "e4" in which:
            jobs = [(k, s, r) for k in (1, 2, 4, 8, 16, 32) for s in ("none", "shifts") for r in range(R)]
            run(pool, job_e4, jobs, "e4_penalty", args.out)
        if "e5" in which:
            jobs = [(s, 730, r, MB, w, w // 4) for s in ("const_0.7", "step_0.3") for w in (60, 90, 120, 180)
                    for r in range(RB)]
            run(pool, job_e2, jobs, "e5_window", args.out)
        if "e7" in which:
            jobs = [(h, p, m, r, MA) for h in (0.5, 0.7) for p in (1.0, 0.9, 0.7, 0.5, 0.3)
                    for m in ("copies", "interpolated", "new") for r in range(R)]
            df = run(pool, job_e7, jobs, "e7_not_measured_daily", args.out)
            print(df.groupby(["H", "mode", "p"])[["alpha", "reject", "n_shifts", "n"]].mean().round(3).to_string())
    if "e6" in which:
        summary.update(e6(args.out, 20 if args.quick else 200))
    json.dump(summary, open(summary_path, "w"), indent=2)


if __name__ == "__main__":
    main()
