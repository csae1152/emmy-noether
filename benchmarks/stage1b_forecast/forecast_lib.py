"""Forecasters and rolling-origin backtest for calibration time series.

Product question behind Stage 1b: does the calibration HISTORY of a qubit
predict its next calibration better than the latest snapshot does? A
noise-aware compiler or scheduler only gains from long memory if it does.

Every forecaster sees only data up to the forecast origin t (no look-ahead):
level shifts, the DFA exponent and the EWMA smoothing factor are all
re-estimated from the past at each origin (or every few origins, for speed).

Forecasters (all on the log scale used by the Stage 1 analysis):

  snapshot      x_t                         -- what compilers use today
  mean          mean(x_0..x_t)              -- long-run climatology
  segment_mean  mean since the last detected level shift
                                            -- optimal for white noise + shifts,
                                               but lags a fresh shift until it
                                               is detected (>= min_seg days)
  ewma          exponentially weighted mean, smoothing factor chosen on the
                past one-step errors        -- generic history-aware baseline
  fgn           segment mean + optimal linear predictor of fractional
                Gaussian noise with H = DFA alpha of the shift-corrected past
                                            -- the long-memory model; reduces
                                               to segment_mean when alpha <= 0.5
                                               and to snapshot when alpha >= 1
"""

from __future__ import annotations

import os
import sys
from dataclasses import dataclass, field

import numpy as np
from scipy.linalg import solve_toeplitz

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "stage1"))
from stage1_lib import alpha, remove_level_shifts  # noqa: E402

MODELS = ("snapshot", "mean", "segment_mean", "ewma", "fgn")
EWMA_GRID = np.array([0.05, 0.1, 0.2, 0.3, 0.5, 0.7, 1.0])


# ---------------------------------------------------------------------------
# fGn predictor
# ---------------------------------------------------------------------------

def fgn_acf(h: float, lags: np.ndarray) -> np.ndarray:
    k = np.abs(lags).astype(float)
    return 0.5 * ((k + 1) ** (2 * h) - 2 * k ** (2 * h) + np.abs(k - 1) ** (2 * h))


_COEF_CACHE: dict[tuple[float, int, int], np.ndarray] = {}


def fgn_coefficients(h: float, order: int, horizon: int) -> np.ndarray:
    """Coefficients phi of the best linear predictor of fGn:
    y_{t+horizon} ~= sum_k phi_k y_{t-k}, k = 0..order-1 (Yule-Walker)."""
    key = (round(h, 2), order, horizon)
    if key not in _COEF_CACHE:
        hh = key[0]
        col = fgn_acf(hh, np.arange(order))
        rhs = fgn_acf(hh, np.arange(horizon, horizon + order))
        _COEF_CACHE[key] = solve_toeplitz(col, rhs)
    return _COEF_CACHE[key]


# ---------------------------------------------------------------------------
# Rolling-origin backtest of one series
# ---------------------------------------------------------------------------

@dataclass
class SeriesBacktest:
    """Forecasts and outcomes of one series. preds[model][h] and actual[h]
    are aligned with origins (indices into the series)."""
    origins: np.ndarray
    actual: dict[int, np.ndarray]
    preds: dict[str, dict[int, np.ndarray]]
    alpha_at_origin: np.ndarray
    n_shifts_at_end: int
    fgn_mode: dict[str, int] = field(default_factory=dict)


def ewma_levels(x: np.ndarray, lam: float) -> np.ndarray:
    lev = np.empty_like(x)
    lev[0] = x[0]
    for i in range(1, len(x)):
        lev[i] = lam * x[i] + (1 - lam) * lev[i - 1]
    return lev


def backtest_series(
    x: np.ndarray,
    horizons: tuple[int, ...] = (1, 3, 7),
    min_train: int = 120,
    refit_every: int = 30,
    shift_every: int = 1,
    order: int = 60,
    min_seg: int = 10,
) -> SeriesBacktest | None:
    """Rolling-origin backtest. At each origin t (from min_train-1 on) every
    model forecasts x[t+h] for each horizon h using x[0..t] only."""
    x = np.asarray(x, dtype=float)
    n = len(x)
    hmax = max(horizons)
    origins = np.arange(min_train - 1, n - hmax)
    if len(origins) < 10:
        return None

    # EWMA: levels are causal, so compute once for every smoothing factor;
    # the factor is picked at each origin from one-step errors before it.
    levels = np.vstack([ewma_levels(x, lam) for lam in EWMA_GRID])
    abs_err = np.abs(x[None, 1:] - levels[:, :-1])          # error of level[s] for x[s+1]
    cum_err = np.concatenate([np.zeros((len(EWMA_GRID), 1)), np.cumsum(abs_err, axis=1)], axis=1)
    csum = np.concatenate([[0.0], np.cumsum(x)])

    preds = {m: {h: np.empty(len(origins)) for h in horizons} for m in MODELS}
    actual = {h: x[origins + h] for h in horizons}
    alpha_hist = np.empty(len(origins))
    mode = {"memory": 0, "white": 0, "drift": 0}

    breaks: list[int] = []
    y = x.copy()                    # shift-corrected past (segment means removed)
    h_est = 0.5
    for i, t in enumerate(origins):
        past = x[: t + 1]
        if i % shift_every == 0:
            y, breaks = remove_level_shifts(past, min_seg=min_seg)
        if i % refit_every == 0:
            a = alpha(y[-min(len(y), 365):])
            h_est = np.nan if a is None else float(a)
        alpha_hist[i] = h_est

        b = breaks[-1] if breaks else 0
        seg_mean = past[b:].mean()
        # deviations from the segment mean: earlier segments as removed by the
        # last segmentation, the current segment (including points added since
        # then) relative to its up-to-date mean
        dev = np.concatenate([y[:b], past[b:] - seg_mean])
        lam_idx = int(np.argmin(cum_err[:, t])) if t > 0 else len(EWMA_GRID) - 1

        for h in horizons:
            preds["snapshot"][h][i] = past[-1]
            preds["mean"][h][i] = csum[t + 1] / (t + 1)
            preds["segment_mean"][h][i] = seg_mean
            preds["ewma"][h][i] = levels[lam_idx, t]
            if np.isnan(h_est) or h_est <= 0.5:
                preds["fgn"][h][i] = seg_mean
                m = "white"
            elif h_est >= 1.0:
                preds["fgn"][h][i] = past[-1]
                m = "drift"
            else:
                p = min(order, len(dev))
                phi = fgn_coefficients(min(h_est, 0.95), p, h)
                recent = dev[-p:][::-1]                          # y_t, y_{t-1}, ...
                preds["fgn"][h][i] = seg_mean + float(phi @ recent)
                m = "memory"
        mode[m] += 1

    return SeriesBacktest(origins, actual, preds, alpha_hist, len(breaks), mode)


# ---------------------------------------------------------------------------
# Metrics
# ---------------------------------------------------------------------------

def series_metrics(bt: SeriesBacktest, horizons) -> dict:
    """MAE per model and horizon, and skill relative to the snapshot and to
    the best memoryless history model (segment mean)."""
    out = {}
    for h in horizons:
        mae = {m: float(np.mean(np.abs(bt.actual[h] - bt.preds[m][h]))) for m in MODELS}
        for m in MODELS:
            out[f"mae_{m}_h{h}"] = mae[m]
            out[f"skill_{m}_h{h}"] = 1 - mae[m] / mae["snapshot"] if mae["snapshot"] > 0 else np.nan
        out[f"fgn_vs_segmean_h{h}"] = 1 - mae["fgn"] / mae["segment_mean"] if mae["segment_mean"] > 0 else np.nan
    return out
