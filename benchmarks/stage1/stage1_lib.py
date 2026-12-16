"""Gemeinsame Bausteine fuer die Stufe-1-Analyse.

Alle Hurst-/DFA-Schaetzungen laufen ueber die Rust-Implementierung in
`emmy_noether` (PyO3-Bindings von emmy-noether-core), damit der Benchmark
genau den Code prueft, der spaeter im Compiler steckt.
"""

from __future__ import annotations

import numpy as np
import pandas as pd

import emmy_noether as en

# Kennzahlen, die positiv sind und multiplikativ schwanken -> log-Transformation
LOG_PARAMS = {"t1", "t2", "readout_error", "sx_error"}


# ---------------------------------------------------------------------------
# Vorverarbeitung
# ---------------------------------------------------------------------------

def daily_series(df: pd.DataFrame, max_gap_days: int = 3) -> pd.Series | None:
    """Macht aus (calibrated_at, value) eine aequidistante Tagesreihe.

    - mehrere Kalibrierungen pro Tag -> letzte gilt
    - Luecken <= max_gap_days werden linear interpoliert
    - bei groesseren Luecken wird geteilt, das laengste zusammenhaengende Stueck gewinnt
    """
    s = (
        df.assign(day=pd.to_datetime(df["calibrated_at"], utc=True, format="ISO8601").dt.floor("D"))
        .sort_values("day")
        .groupby("day")["value"]
        .last()
    )
    if s.empty:
        return None
    s = s.asfreq("D")
    missing = s.isna()
    # Laenge jeder NaN-Strecke bestimmen
    run_id = (missing != missing.shift()).cumsum()
    run_len = missing.groupby(run_id).transform("sum")
    big_gap = missing & (run_len > max_gap_days)
    s = s.interpolate(limit=max_gap_days, limit_area="inside")
    # an grossen Luecken aufteilen, laengstes Stueck behalten
    segment = big_gap.cumsum()
    pieces = [p.dropna() for _, p in s[~big_gap].groupby(segment[~big_gap])]
    pieces = [p for p in pieces if len(p) > 0]
    if not pieces:
        return None
    return max(pieces, key=len)


def transform(values: np.ndarray, param: str) -> np.ndarray | None:
    x = np.asarray(values, dtype=float)
    if param in LOG_PARAMS:
        if np.any(x <= 0):
            x = x[x > 0]
        x = np.log(x)
    # robuste Ausreisser-Begrenzung (Median +- 6 MAD)
    med = np.median(x)
    mad = np.median(np.abs(x - med)) * 1.4826
    if mad > 0:
        x = np.clip(x, med - 6 * mad, med + 6 * mad)
    return x


def remove_level_shifts(x: np.ndarray, min_seg: int = 20, penalty: float | None = None,
                        penalty_factor: float = 8.0) -> tuple[np.ndarray, list[int]]:
    """Binaere Segmentierung auf Mittelwert-Spruenge (z.B. Rekalibrierung,
    Wartung, Thermal Cycle). Gibt die Reihe ohne Segment-Mittelwerte und die
    gefundenen Sprungstellen zurueck.

    Penalty ~ BIC-artig: k * sigma^2 * log(n), sigma = robuste Gesamtstreuung
    (MAD) der Reihe. Bewusst NICHT aus ersten Differenzen geschaetzt: Bei
    persistentem Rauschen ist die Differenzen-Streuung viel kleiner als die
    Gesamtstreuung, die Schwelle waere zu niedrig und langsame 1/f-Wanderungen
    wuerden faelschlich als Spruenge entfernt (-> echtes Gedaechtnis wird
    wegsegmentiert). Mit dieser Wahl werden nur Spruenge erkannt, die gross
    gegenueber der normalen Schwankungsbreite sind.
    """
    n = len(x)
    if penalty is None:
        sigma = np.median(np.abs(x - np.median(x))) * 1.4826
        penalty = penalty_factor * max(sigma, 1e-12) ** 2 * np.log(n)

    c1 = np.concatenate([[0.0], np.cumsum(x)])
    c2 = np.concatenate([[0.0], np.cumsum(x * x)])

    def cost(a, b):
        # Summe der quadrierten Abweichungen vom Segment-Mittelwert (vektorisiert)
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
# Schaetzung + Nullhypothesen
# ---------------------------------------------------------------------------

def dfa_range(n: int) -> tuple[int, int]:
    """Fensterbereich fuer DFA: 4 .. n/4 (Bedingung von emmy-noether-core)."""
    return 4, max(5, n // 4)


def alpha(x: np.ndarray) -> float | None:
    lo, hi = dfa_range(len(x))
    return en.estimate_hurst(list(map(float, x)), lo, hi)


def shuffle_test(x: np.ndarray, n_surr: int, rng: np.random.Generator) -> tuple[float | None, float]:
    """H0: keine zeitliche Korrelation. Mischt die Reihe n_surr-mal und
    vergleicht das DFA-Alpha. p = Anteil der Surrogate mit alpha >= beobachtet."""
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
    """H0: H ist konstant (= h_global). Teststatistik: Streuung der lokalen
    H-Schaetzungen. Vergleich mit synthetischen Reihen gleicher Laenge und
    konstantem H -- so wird die reine Schaetzer-Streuung herausgerechnet.

    Das ist der eigentliche mmfBm-Test: Nur wenn H(t) STAERKER schwankt als
    der Schaetzer bei konstantem H allein schon schwanken wuerde, ist ein
    zeitvariables H gerechtfertigt."""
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
    """Gibt eine boolesche Maske der nach BH signifikanten Tests zurueck."""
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
