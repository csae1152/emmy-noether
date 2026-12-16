"""Filter-function model for pure dephasing under classical Gaussian noise.

Conventions (Cywinski et al., PRB 77, 174509 (2008)):
    W(T) = exp(-chi),   chi = (1/pi) * integral_0^inf S(w) * F(w) / w^2 dw
    F(w) = |1 + (-1)^(n+1) e^{iwT} + 2 sum_j (-1)^j e^{i w t_j}|^2
for n instantaneous pi pulses at times 0 < t_1 < ... < t_n < T.

Noise: S(w) = A / w^beta on [w_ir, w_uv], beta = 2H - 1 for fGn-like
frequency noise (H = 0.5 -> white, beta = 0).

Amplitude A is normalised so that free evolution (Ramsey, n = 0) gives
chi = 1 at T = T2* = 1. All times are in units of T2* of the given spectrum.
"""

from __future__ import annotations

import numpy as np

W_IR = 1e-4
W_UV = 1e4
N_GRID = 200_000
_W = np.geomspace(W_IR, W_UV, N_GRID)
_DW = np.gradient(_W)


def filter_function(times: np.ndarray, T: float, w: np.ndarray = _W) -> np.ndarray:
    times = np.asarray(times, dtype=float)
    n = len(times)
    acc = 1.0 + (-1) ** (n + 1) * np.exp(1j * w * T)
    if n:
        signs = (-1.0) ** np.arange(1, n + 1)
        # sum_j (-1)^j e^{i w t_j}, chunked to keep memory bounded
        s = np.zeros_like(w, dtype=complex)
        for k in range(0, n, 64):
            tj = times[k:k + 64]
            s += (signs[k:k + 64][None, :] * np.exp(1j * np.outer(w, tj))).sum(axis=1)
        acc = acc + 2 * s
    return np.abs(acc) ** 2


def _raw_chi(times, T, beta):
    times = np.asarray(times, dtype=float)
    n = len(times)
    S = _W ** (-beta)
    grid = float(np.sum(S * filter_function(times, T) / _W ** 2 * _DW))
    # analytic piece below W_IR: F(wT) ~ c (wT)^2, c = (sign_end + 2 sum (-1)^j t_j/T)^2
    sign_end = (-1.0) ** (n + 1)
    lin = sign_end + 2 * np.sum(((-1.0) ** np.arange(1, n + 1)) * times / T) if n else sign_end
    ir = lin ** 2 * T ** 2 * W_IR ** (1 - beta) / (1 - beta)
    # analytic tail above W_UV: mean F = 4n + 2
    uv = (4 * n + 2) * W_UV ** (-(1 + beta)) / (1 + beta)
    return (grid + ir + uv) / np.pi


_NORM: dict[float, float] = {}


def chi(times, T, beta) -> float:
    """Dephasing exponent, normalised so that Ramsey has chi(T=1) = 1."""
    key = round(beta, 6)
    if key not in _NORM:
        _NORM[key] = 1.0 / _raw_chi([], 1.0, beta)
    return _raw_chi(times, T, beta) * _NORM[key]


# --- standard sequences ---------------------------------------------------

def cpmg(n: int, T: float) -> np.ndarray:
    return np.array([(j - 0.5) * T / n for j in range(1, n + 1)]) if n else np.array([])


def udd(n: int, T: float) -> np.ndarray:
    return np.array([T * np.sin(np.pi * j / (2 * n + 2)) ** 2 for j in range(1, n + 1)]) if n else np.array([])


def qiskit_xx(T: float) -> np.ndarray:
    """Qiskit PadDynamicalDecoupling default for [X, X]: spacing [1/4, 1/2, 1/4]."""
    return np.array([T / 4, 3 * T / 4])


def total_error(times, T, beta, eps_pulse) -> float:
    """Dephasing error (1 - W)/2 plus a per-pulse error budget."""
    return 0.5 * (1.0 - np.exp(-chi(times, T, beta))) + len(times) * eps_pulse
