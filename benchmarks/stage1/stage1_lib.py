"""Shared building blocks for the Stage 1 analysis.

All Hurst/DFA estimates run through the Rust implementation in
`emmy_noether` (PyO3 bindings of emmy-noether-core), so that the benchmark
tests exactly the code that later sits in the compiler.
"""

from __future__ import annotations

import numpy as np
import pandas as pd

import emmy_noether as en

# quantities that are positive and fluctuate multiplicatively -> log transform
LOG_PARAMS = {"t1", "t2", "readout_error", "sx_error"}


# ---------------------------------------------------------------------------
# Preprocessing
# ---------------------------------------------------------------------------

def measurement_series(df: pd.DataFrame) -> pd.Series | None:
    """The new measurements of one quantity of one qubit, in their order,
    indexed by the day of the measurement.

    A backend reports a value again and again until it is measured anew. Such
    copies are not measurements: independent noise that is renewed on every
    second day would show "long memory" in nearly every series if they were
    counted, and likewise if the days in between were interpolated (experiment
    e7 in validate_extended.py). So:

    - every measurement enters once, at the time it was made (`measured_at`);
      files without this column: values equal to the previous one are dropped
    - several measurements per day -> the last one counts
    - gaps stay gaps; the analysis runs over the sequence of measurements
    """
    own_time = "measured_at" in df.columns and df["measured_at"].notna().all()
    stamp = pd.to_datetime(df["measured_at" if own_time else "calibrated_at"], utc=True, format="ISO8601")
    s = pd.Series(df["value"].to_numpy(float), index=pd.DatetimeIndex(stamp)).dropna().sort_index(kind="stable")
    s = s[~s.index.duplicated(keep="last")]
    if not own_time:
        s = s[s.ne(s.shift())]
    if s.empty:
        return None
    return s.groupby(s.index.floor("D")).last()


def transform(values: np.ndarray, param: str) -> np.ndarray | None:
    x = np.asarray(values, dtype=float)
    if param in LOG_PARAMS:
        if np.any(x <= 0):
            x = x[x > 0]
        x = np.log(x)
    # robust outlier clipping (median +- 6 MAD)
    med = np.median(x)
    mad = np.median(np.abs(x - med)) * 1.4826
    if mad > 0:
        x = np.clip(x, med - 6 * mad, med + 6 * mad)
    return x


def remove_level_shifts(x: np.ndarray, min_seg: int = 20, penalty: float | None = None,
                        penalty_factor: float = 8.0) -> tuple[np.ndarray, list[int]]:
    """Binary segmentation for jumps in the mean (e.g. recalibration,
    maintenance, thermal cycle). Returns the series with segment means
    removed and the detected change points.

    Penalty ~ BIC-like: k * sigma^2 * log(n), sigma = robust overall spread
    (MAD) of the series. Deliberately NOT estimated from first differences:
    for persistent noise the spread of the differences is much smaller than
    the overall spread, the threshold would be too low and slow 1/f wandering
    would wrongly be removed as jumps (-> genuine memory is segmented away).
    With this choice, only jumps that are large compared with the normal
    range of fluctuation are detected.
    """
    n = len(x)
    if penalty is None:
        sigma = np.median(np.abs(x - np.median(x))) * 1.4826
        penalty = penalty_factor * max(sigma, 1e-12) ** 2 * np.log(n)

    c1 = np.concatenate([[0.0], np.cumsum(x)])
    c2 = np.concatenate([[0.0], np.cumsum(x * x)])

    def cost(a, b):
        # sum of squared deviations from the segment mean (vectorised)
        s = c1[b] - c1[a]
        return (c2[b] - c2[a]) - s * s / (b - a)

    breaks: list[int] = []
    stack = [(0, n)]
    while stack:
        a, b = stack.pop()
        if b - a < 2 * min_seg:
            continue
        ks = np.arange(a + min_seg, b - min_seg + 1)
        gains = cost(a, b) - cost(a, ks) - cost(ks, b)
        i = int(np.argmax(gains))
        best_gain, best_k = float(gains[i]), int(ks[i])
        if best_gain > penalty:
            breaks.append(best_k)
            stack += [(a, best_k), (best_k, b)]
    breaks.sort()
    out = x.copy()
    edges = [0, *breaks, n]
    for a, b in zip(edges[:-1], edges[1:]):
        out[a:b] -= out[a:b].mean()
    return out, breaks


# ---------------------------------------------------------------------------
# Estimation + null hypotheses
# ---------------------------------------------------------------------------

def dfa_range(n: int) -> tuple[int, int]:
    """Window range for DFA: 4 .. n/4 (requirement of emmy-noether-core)."""
    return 4, max(5, n // 4)


def alpha(x: np.ndarray) -> float | None:
    lo, hi = dfa_range(len(x))
    return en.estimate_hurst(list(map(float, x)), lo, hi)


def shuffle_test(x: np.ndarray, n_surr: int, rng: np.random.Generator) -> tuple[float | None, float]:
    """H0: no temporal correlation. Shuffles the series n_surr times and
    compares the DFA alpha. p = fraction of surrogates with alpha >= observed."""
    a_obs = alpha(x)
    if a_obs is None:
        return None, float("nan")
    surr = []
    for _ in range(n_surr):
        a = alpha(rng.permutation(x))
        if a is not None:
            surr.append(a)
    surr = np.asarray(surr)
    p = (1 + np.sum(surr >= a_obs)) / (1 + len(surr))
    return a_obs, float(p)


def local_h(x: np.ndarray, window: int, step: int) -> np.ndarray:
    lo, hi = 4, max(5, window // 4)
    res = en.estimate_local_hurst(list(map(float, x)), window, step, lo, hi)
    return np.array([h for _, h in res])


def time_variation_test(
    x: np.ndarray, h_global: float, window: int, step: int, n_surr: int, seed: int
) -> tuple[float, float]:
    """H0: H is constant (= h_global). Test statistic: spread of the local
    H estimates. Compared with synthetic series of the same length and
    constant H -- this removes the pure estimator spread.

    This is the actual mmfBm test: only if H(t) fluctuates MORE than the
    estimator alone would fluctuate at constant H is a time-varying H
    justified."""
    obs = local_h(x, window, step)
    if len(obs) < 3:
        return float("nan"), float("nan")
    stat = float(np.std(obs))
    h0 = float(np.clip(h_global, 0.1, 0.95))
    null = []
    for i in range(n_surr):
        syn = np.asarray(en.generate_colored_noise(len(x), h0, seed + i))
        lh = local_h(syn, window, step)
        if len(lh) >= 3:
            null.append(np.std(lh))
    null = np.asarray(null)
    p = (1 + np.sum(null >= stat)) / (1 + len(null))
    return stat, float(p)


def benjamini_hochberg(p: np.ndarray, q: float = 0.05) -> np.ndarray:
    """Returns a boolean mask of the tests that are significant under BH."""
    p = np.asarray(p, dtype=float)
    ok = ~np.isnan(p)
    out = np.zeros_like(p, dtype=bool)
    pv = p[ok]
    if len(pv) == 0:
        return out
    order = np.argsort(pv)
    thresh = q * (np.arange(1, len(pv) + 1) / len(pv))
    passed = pv[order] <= thresh
    k = np.max(np.nonzero(passed)[0]) + 1 if passed.any() else 0
    sig = np.zeros(len(pv), dtype=bool)
    sig[order[:k]] = True
    out[np.nonzero(ok)[0]] = sig
    return out
