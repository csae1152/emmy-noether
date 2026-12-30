"""Building blocks of the calibration benchmark (stage 1c).

Layout of all arrays: [day, qubit, quantity], natural logarithm of the reported
value, NaN where there is no *new* measurement. A strategy at day t sees days
<= t only. See README.md for the definitions and the decision rules.
"""

from __future__ import annotations

from dataclasses import dataclass

import numpy as np
import pandas as pd
from scipy.stats import rankdata, t as student_t

import emmy_noether as en

PARAMS = ("t1", "t2", "readout_error", "sx_error")
STRATEGIES = ("snapshot", "rolling", "long_mean", "ewma", "change_point", "noether", "oracle")
REAL = STRATEGIES[:-1]                      # the oracle knows the shifts in hindsight: a bound, not a strategy
NOETHER = STRATEGIES.index("noether")
REGIMES = ("calm", "fresh", "sparse", "crossing")
TASKS = ("layout", "pinning", "esp", "retry", "ranking")

EWMA_GRID = np.array([0.05, 0.1, 0.2, 0.3, 0.5, 0.7, 1.0])


@dataclass(frozen=True)
class Config:
    """Everything that influences the numbers. Fixed before looking at hardware data."""
    rolling_days: int = 14        # window of the moving average
    first_origin: int = 14        # first decision after this many days
    history_days: int = 365       # the strategies look back at most this far
    min_seg: int = 10             # level-shift detector
    penalty: float = 8.0
    suspect_points: int = 3       # flag: the last points disagree with the current level ...
    suspect_z: float = 3.0        # ... by this many standard errors
    young_points: int = 10        # flag: fewer measurements than this at the current level
    gap_share: float = 0.25       # flag / regime: more missing days than this in the last 28
    kappa: float = 1.0            # flagged qubits are rated this many standard errors worse
    # reference circuit, per qubit
    n_sx: int = 20
    duration: float = 5e-6
    circuit_qubits: int = 10
    n_circuits: int = 20
    select: float = 0.2           # share of qubits chosen for a layout
    pin_days: int = 7
    rank_days: int = 28
    outcome_wait: int = 7         # next measurement must come within this many days
    # retry budget: enough attempts for one success with this probability ...
    success: float = 0.99
    tau: float = 0.1              # ... in at least 1 - tau of the runs
    margin_window: int = 60       # days of past errors used for the safety margin
    # regimes
    fresh_days: int = 14
    short_days: int = 60
    regime_share: float = 0.2     # a day belongs to a regime if this share of qubits does
    # statistics
    block_days: int = 28
    confidence: float = 0.95
    memory: float = 0.7           # Hurst exponent of the daily losses allowed for in the intervals
    same: float = 0.05            # differences within +-5 % count as "no difference"
    min_days: int = 20
    min_blocks: int = 4
    seed: int = 20260101


# ---------------------------------------------------------------------------
# Data
# ---------------------------------------------------------------------------

def load(df: pd.DataFrame, keep_repeats: bool = False) -> dict[str, tuple[np.ndarray, np.ndarray, np.ndarray]]:
    """backend -> (values [day, qubit, quantity], days, qubit numbers).

    The last value of a day counts. A repeated report of an old value is not a
    new measurement: it would make the snapshot look perfect, because it
    "predicts" its own copy. It is treated as missing. Repetitions are
    recognised by the time of the measurement (`measured_at`) or, in files
    without it, by a value identical to the one before.
    """
    df = df[df["param"].isin(PARAMS)].copy()
    df["day"] = pd.to_datetime(df["calibrated_at"], utc=True, format="ISO8601").dt.floor("D")
    df["stamp"] = pd.to_datetime(df["calibrated_at"], utc=True, format="ISO8601")
    own_time = "measured_at" in df.columns and df["measured_at"].notna().all()
    df = df.sort_values("stamp", kind="stable")
    if own_time and not keep_repeats:
        df = df.drop_duplicates(["backend", "qubit", "param", "measured_at"], keep="first")
    out = {}
    for backend, g in df.sort_values("stamp", kind="stable").groupby("backend"):
        missing = [p for p in PARAMS if p not in set(g["param"])]
        if missing:
            raise ValueError(f"{backend}: no values for {', '.join(missing)}")
        days = pd.date_range(g["day"].min(), g["day"].max(), freq="D")
        qubits = np.sort(g["qubit"].unique())
        x = np.full((len(days), len(qubits), len(PARAMS)), np.nan)
        for p, name in enumerate(PARAMS):
            w = g[g["param"] == name].pivot_table(index="day", columns="qubit", values="value", aggfunc="last")
            x[:, :, p] = w.reindex(index=days, columns=qubits).to_numpy(float)
        x[~(x > 0)] = np.nan
        x[:, :, 2:] = np.where(x[:, :, 2:] >= 0.5, np.nan, x[:, :, 2:])   # not a working qubit
        x = np.log(x)
        if not keep_repeats and not own_time:
            drop_repeats(x)
        out[str(backend)] = (x, days.to_numpy(), qubits)
    return out


def drop_repeats(x: np.ndarray) -> None:
    for q in range(x.shape[1]):
        for p in range(x.shape[2]):
            idx = np.nonzero(np.isfinite(x[:, q, p]))[0]
            v = x[idx, q, p]
            x[idx[1:][v[1:] == v[:-1]], q, p] = np.nan


# ---------------------------------------------------------------------------
# Strategies
# ---------------------------------------------------------------------------

def robust_sigma(r: np.ndarray) -> float:
    return 1.4826 * float(np.median(np.abs(r - np.median(r))))


def estimate_series(x: np.ndarray, cfg: Config) -> tuple[np.ndarray, np.ndarray, np.ndarray, np.ndarray]:
    """All strategies for one series, without the oracle. Returns
      est     [day, strategy]   estimate of the current log value
      se      [day]             standard error of the noether estimate
      spread  [day]             spread of a single value around the level
      flag    [day]             noether: do not trust this estimate
    """
    n = len(x)
    est = np.full((n, len(REAL)), np.nan)
    se, spread = np.full(n, np.nan), np.full(n, np.nan)
    flag = np.zeros(n, dtype=bool)
    obs = np.nonzero(np.isfinite(x))[0]
    level = np.full(len(EWMA_GRID), np.nan)
    err = np.zeros(len(EWMA_GRID))
    k = 0                                                       # observations up to day t
    for t in range(n):
        if k < len(obs) and obs[k] == t:
            v = x[t]
            if k == 0:
                level[:] = v
            else:
                err += np.abs(v - level)
                level += EWMA_GRID * (v - level)
            k += 1
        if k == 0:
            continue
        seen = obs[:k]
        seen = seen[seen > t - cfg.history_days]
        if len(seen) == 0:
            continue
        v = x[seen]
        est[t, 0] = v[-1]
        w = v[seen > t - cfg.rolling_days]
        est[t, 1] = w.mean() if len(w) else v[-1]
        est[t, 2] = v.mean()
        est[t, 3] = level[int(np.argmin(err))] if k > 1 else v[-1]

        breaks = en.detect_level_shifts(v.tolist(), cfg.min_seg, cfg.penalty) if len(v) >= 2 * cfg.min_seg else []
        b = breaks[-1] if breaks else 0
        cur = v[b:]
        mean = cur.mean()
        est[t, 4] = mean

        # spread of single values around their level, over all segments
        r = v.copy()
        for lo, hi in zip([0, *breaks], [*breaks, len(v)]):
            r[lo:hi] -= v[lo:hi].mean()
        s = robust_sigma(r) if len(v) >= 5 else np.nan
        m = cfg.suspect_points
        e, count = mean, len(cur)
        suspect = False
        if np.isfinite(s) and s > 0 and len(cur) >= 2 * m:
            last = cur[-m:]
            suspect = abs(last.mean() - cur[:-m].mean()) > cfg.suspect_z * s / np.sqrt(m)
            if suspect:                                         # probably a shift not yet confirmed
                e, count = last.mean(), m
        est[t, NOETHER] = e
        spread[t] = s
        se[t] = s / np.sqrt(count)
        window = min(28, t + 1)
        gaps = 1 - np.sum(seen > t - window) / window
        flag[t] = suspect or len(cur) < cfg.young_points or gaps > cfg.gap_share
    return est, se, spread, flag


def oracle_series(seen: np.ndarray, truth: np.ndarray, cfg: Config) -> np.ndarray:
    """Mean since the last level shift, with every shift known on the day it
    happens. The shifts are those found in the complete series, so this is what
    `change_point` could reach with a perfect detector. It knows when the level
    changes, not what the new level is."""
    n = len(seen)
    out = np.full(n, np.nan)
    idx = np.nonzero(np.isfinite(truth))[0]
    breaks = en.detect_level_shifts(truth[idx].tolist(), cfg.min_seg, cfg.penalty, True) if len(idx) >= 2 * cfg.min_seg else []
    starts = [0, *(int(idx[b]) for b in breaks)]
    last, total, count, k = np.nan, 0.0, 0, 0
    for t in range(n):
        if k + 1 < len(starts) and starts[k + 1] <= t:
            k, total, count = k + 1, 0.0, 0
        if np.isfinite(seen[t]):
            last, total, count = seen[t], total + seen[t], count + 1
        out[t] = total / count if count else last               # nothing measured since the shift
    return out


# ---------------------------------------------------------------------------
# Circuit model: log success probability per qubit
# ---------------------------------------------------------------------------

def terms(x: np.ndarray, cfg: Config) -> np.ndarray:
    """Contribution of each quantity to -log(success), from log values."""
    v = np.exp(x)
    out = np.empty_like(v)
    out[..., 0] = cfg.duration / v[..., 0]
    out[..., 1] = cfg.duration / v[..., 1]
    out[..., 2] = -np.log1p(-np.minimum(v[..., 2], 0.5))
    out[..., 3] = -cfg.n_sx * np.log1p(-np.minimum(v[..., 3], 0.5))
    return out


def log_esp(x: np.ndarray, cfg: Config) -> np.ndarray:
    return -terms(x, cfg).sum(axis=-1)


# ---------------------------------------------------------------------------
# Outcomes and regimes (use the future; never passed to a strategy)
# ---------------------------------------------------------------------------

def outcome(x: np.ndarray, days: int, wait: int) -> np.ndarray:
    """Mean of the new measurements in (t, t + days]; for days = 1 the next
    measurement within `wait` days."""
    out = np.full_like(x, np.nan)
    n = len(x)
    for t in range(n - 1):
        if days == 1:
            w = x[t + 1: t + 1 + wait]
            has = np.isfinite(w)
            first = np.take_along_axis(w, has.argmax(axis=0)[None], axis=0)[0]
            out[t] = np.where(has.any(axis=0), first, np.nan)
        elif t + days < n:
            w = x[t + 1: t + 1 + days]
            cnt = np.isfinite(w).sum(axis=0)
            out[t] = np.where(cnt > 0, np.nansum(w, axis=0) / np.maximum(cnt, 1), np.nan)
    return out


def regimes(x: np.ndarray, seen: np.ndarray, cfg: Config) -> np.ndarray:
    """Label [day, qubit] in hindsight: index into REGIMES. The shifts come from
    the complete outcome series, so the label does not depend on what a strategy
    knew. `seen` is what the strategies get (differs from x with --thin)."""
    n, nq, np_ = x.shape
    fresh, crossing = np.zeros((n, nq), bool), np.zeros((n, nq), bool)
    for q in range(nq):
        for p in range(np_):
            idx = np.nonzero(np.isfinite(x[:, q, p]))[0]
            if len(idx) < 2 * cfg.min_seg:
                continue
            for b in en.detect_level_shifts(x[idx, q, p].tolist(), cfg.min_seg, cfg.penalty, True):
                d = idx[b]                                      # first day at the new level
                fresh[d: d + cfg.fresh_days, q] = True
                crossing[max(0, d - cfg.pin_days): d, q] = True
    have = np.isfinite(seen).all(axis=2)
    lab = np.zeros((n, nq), dtype=int)
    for t in range(n):
        w = have[max(0, t - 27): t + 1]
        sparse = (t + 1 < cfg.short_days) | (1 - w.mean(axis=0) > cfg.gap_share)
        lab[t] = np.where(crossing[t], 3, np.where(sparse, 2, np.where(fresh[t], 1, 0)))
    return lab


def day_regime(lab: np.ndarray, cfg: Config) -> np.ndarray:
    """One label per day for tasks that use many qubits at once."""
    out = np.zeros(len(lab), dtype=int)
    for r in (1, 2, 3):                                         # later ones take precedence
        out[(lab == r).mean(axis=1) >= cfg.regime_share] = r
    return out


# ---------------------------------------------------------------------------
# Tasks: one loss per day, regime and strategy (lower = better)
# ---------------------------------------------------------------------------

def pinball(actual: np.ndarray, quantile: np.ndarray, tau: float) -> np.ndarray:
    d = actual - quantile
    return np.maximum(tau * d, (tau - 1) * d)


def attempts(p: np.ndarray, success: float) -> np.ndarray:
    p = np.clip(p, 1e-12, 1 - 1e-12)
    return np.ceil(np.log1p(-success) / np.log1p(-p))


def spearman(a: np.ndarray, b: np.ndarray) -> float:
    ra, rb = rankdata(a), rankdata(b)
    if ra.std() == 0 or rb.std() == 0:
        return 0.0                                              # no ranking = no information
    return float(np.corrcoef(ra, rb)[0, 1])


def evaluate(truth: np.ndarray, seen: np.ndarray, est: np.ndarray, se: np.ndarray, spread: np.ndarray,
             flag: np.ndarray, cfg: Config) -> tuple[pd.DataFrame, pd.DataFrame]:
    """est [day, qubit, quantity, strategy]; se, spread, flag [day, qubit, quantity]."""
    n, nq, _ = truth.shape
    ns = len(STRATEGIES)
    pred = np.stack([log_esp(est[..., s], cfg) for s in range(ns)], axis=-1)      # [day, qubit, strategy]
    weight = terms(est[..., NOETHER], cfg)                            # d log(success) / d log(value)
    se_q = np.sqrt((np.where(np.isfinite(se), weight * se, 0) ** 2).sum(axis=2))
    sp_q = np.sqrt(np.nansum((weight * np.sqrt(np.nan_to_num(spread) ** 2 + np.nan_to_num(se) ** 2)) ** 2, axis=2))
    rating = pred.copy()                                        # used to choose qubits
    rating[..., NOETHER] -= cfg.kappa * np.where(flag.any(axis=2), se_q, 0)

    actual = {d: log_esp(outcome(truth, d, cfg.outcome_wait), cfg) for d in (1, cfg.pin_days, cfg.rank_days)}
    lab = regimes(truth, seen, cfg)
    dlab = day_regime(lab, cfg)
    known = np.isfinite(pred).all(axis=2)
    top = lambda m: max(1, int(round(cfg.select * m)))
    rows, extra = [], []

    # circuits on random groups of qubits, the same for all strategies
    rng = np.random.default_rng(cfg.seed)
    size = min(cfg.circuit_qubits, max(1, nq // 2))
    groups = np.stack([rng.choice(nq, size, replace=False) for _ in range(cfg.n_circuits)])
    errs: list[tuple[int, np.ndarray]] = []                     # past (day, prediction error / scale)
    chosen_before: dict[int, list[set]] = {}

    for t in range(cfg.first_origin - 1, n - 1):
        # --- layout for the next run, and pinned for a week
        for task, d in (("layout", 1), ("pinning", cfg.pin_days)):
            ok = known[t] & np.isfinite(actual[d][t])
            if ok.sum() < 10:
                continue
            a, r = actual[d][t][ok], rating[t][ok]
            k = top(ok.sum())
            best = np.sort(a)[-k:].mean()
            for s in range(ns):
                pick = np.argsort(-r[:, s], kind="stable")[:k]
                rows.append((task, t, dlab[t], s, best - a[pick].mean()))
                # circuit on `size` such qubits
                extra.append((task + "_success", t, s, np.exp(size * a[pick].mean())))
                extra.append((task + "_promise", t, s, np.exp(size * pred[t][ok][pick, s].mean())))

        # --- expected success rate, per qubit
        ok = known[t] & np.isfinite(actual[1][t])
        for r in range(len(REGIMES)):
            m = ok & (lab[t] == r)
            if m.any():
                e = np.abs(pred[t][m] - actual[1][t][m, None])
                rows += [("esp", t, r, s, e[:, s].sum(), m.sum()) for s in range(ns)]

        # --- retry budget for circuits
        g_ok = ok[groups]
        use = g_ok.sum(axis=1) >= max(1, size // 2)
        if use.any():
            cnt = g_ok.sum(axis=1)[use, None]
            f = size / cnt
            pg = (np.where(g_ok[..., None], pred[t][groups], 0).sum(axis=1)[use]) * f
            ag = (np.where(g_ok, np.nan_to_num(actual[1][t])[groups], 0).sum(axis=1)[use, None]) * f
            scale = np.ones_like(pg)
            u = np.sqrt((np.where(g_ok, sp_q[t][groups], 0) ** 2).sum(axis=1)[use]) * f[:, 0]
            scale[:, NOETHER] = np.maximum(u, 1e-6)
            past = [e for d0, e in errs if t - cfg.margin_window <= d0 <= t - cfg.outcome_wait]
            if len(past) >= 5:
                margin = np.quantile(np.concatenate(past), 1 - cfg.tau, axis=0)
                low = pg - margin * scale
                loss = pinball(ag, low, cfg.tau).mean(axis=0)
                have = attempts(np.exp(np.minimum(low, 0)), cfg.success)
                need = attempts(np.exp(ag), cfg.success)
                for s in range(ns):
                    rows.append(("retry", t, dlab[t], s, loss[s]))
                    extra.append(("retry_enough", t, s, (have[:, s] >= need[:, 0]).mean()))
                    extra.append(("retry_attempts", t, s, (have[:, s] / need[:, 0]).mean()))
            errs.append((t, (pg - ag) / scale))

        # --- ranking for the next four weeks
        ok = known[t] & np.isfinite(actual[cfg.rank_days][t])
        if ok.sum() >= 10:
            for s in range(ns):
                rows.append(("ranking", t, dlab[t], s, 1 - spearman(rating[t][ok, s], actual[cfg.rank_days][t][ok])))
        if known[t].sum() >= 10:
            k = top(known[t].sum())
            now = [set(np.argsort(-np.where(known[t], rating[t][:, s], -np.inf), kind="stable")[:k]) for s in range(ns)]
            chosen_before[t] = now
            if t - 7 in chosen_before:
                for s in range(ns):
                    extra.append(("ranking_churn", t, s, 1 - len(now[s] & chosen_before[t - 7][s]) / k))

    rows = [r if len(r) == 6 else (*r, 1) for r in rows]
    loss = pd.DataFrame(rows, columns=["task", "day", "regime", "strategy", "loss", "weight"])
    return loss, pd.DataFrame(extra, columns=["measure", "day", "strategy", "value"])


# ---------------------------------------------------------------------------
# Statistics
# ---------------------------------------------------------------------------

def memory_factor(m: int, h: float) -> float:
    """How much wider an interval from m block means must be if the blocks are
    not independent but have long memory with exponent h (fractional Gaussian
    noise: Var(mean) = sigma^2 m^(2h-2), and the sample variance is too small)."""
    v = m ** (2 * h - 2)
    return float(np.sqrt(v * (m - 1) / (1 - v)))


def compare(day: np.ndarray, a: np.ndarray, b: np.ndarray, cfg: Config) -> dict:
    """Relative reduction of the loss of `a` against `b`, 1 - sum(a) / sum(b),
    with a confidence interval from a delete-one-block jackknife. Blocks of four
    weeks, because neighbouring days are not independent; qubits are never
    counted as independent observations. The interval is widened for long memory
    between the blocks (`memory`)."""
    rec = dict(days=len(np.unique(day)), effect=np.nan, low=np.nan, high=np.nan)
    if b.sum() <= 0:
        return {**rec, "blocks": 0, "verdict": "too little data"}
    rec["effect"] = 1 - a.sum() / b.sum()
    block = day // cfg.block_days
    ids = np.unique(block)
    rec["blocks"] = len(ids)
    if len(ids) < cfg.min_blocks or rec["days"] < cfg.min_days:
        return {**rec, "verdict": "too little data"}
    sa = np.array([a[block == i].sum() for i in ids])
    sb = np.array([b[block == i].sum() for i in ids])
    rest = b.sum() - sb
    if (rest <= 0).any():
        return {**rec, "verdict": "too little data"}
    drop = 1 - (a.sum() - sa) / rest
    m = len(ids)
    err = np.sqrt((m - 1) / m * np.sum((drop - drop.mean()) ** 2)) * memory_factor(m, cfg.memory)
    half = student_t.ppf(0.5 + cfg.confidence / 2, m - 1) * err
    lo, hi = rec["effect"] - half, rec["effect"] + half
    if lo >= -cfg.same and hi <= cfg.same:
        v = "same"
    elif lo > 0:
        v = "better"
    elif hi < 0:
        v = "worse"
    else:
        v = "unclear"
    return {**rec, "low": lo, "high": hi, "verdict": v}
