#!/usr/bin/env python3
"""Erzeugt einen synthetischen Datensatz im Format von fetch_ibm_history.py,
mit BEKANNTER Wahrheit -- als End-to-End-Test der Analyse-Pipeline.

Eingebaute Wahrheit:
- t1:            persistent, konstantes H = 0.75, plus zwei Niveau-Spruenge
- t2:            persistent, konstantes H = 0.70, plus Luecken in den Daten
- readout_error: weisses Rauschen (H = 0.5) -> Kontrollgruppe, darf NICHT signifikant sein
- sx_error:      zeitvariables H (0.55 in der ersten, 0.9 in der zweiten Haelfte)

    python make_demo_data.py --out data/demo.csv
"""

from __future__ import annotations

import argparse
import csv
import os
from datetime import datetime, timedelta, timezone

import numpy as np

import emmy_noether as en


def norm(x):
    x = np.asarray(x)
    return (x - x.mean()) / x.std()


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="data/demo.csv")
    ap.add_argument("--qubits", type=int, default=24)
    ap.add_argument("--days", type=int, default=400)
    args = ap.parse_args()
    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)

    n = args.days
    t0 = datetime(2025, 11, 1, 6, 0, tzinfo=timezone.utc)
    rng = np.random.default_rng(0)
    with open(args.out, "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(["backend", "calibrated_at", "qubit", "param", "value"])
        for q in range(args.qubits):
            s = 100 * q
            t1 = norm(en.generate_colored_noise(n, 0.75, s + 1)) * 0.25
            t1[150:] += 0.4   # z.B. Wartung
            t1[290:] -= 0.6   # z.B. Thermal Cycle
            t1 = 150e-6 * np.exp(t1)
            t2 = 120e-6 * np.exp(norm(en.generate_colored_noise(n, 0.70, s + 2)) * 0.3)
            ro = 0.015 * np.exp(rng.normal(0, 0.2, n))
            half = n // 2
            sx_lo = norm(en.generate_colored_noise(half, 0.55, s + 3))
            sx_hi = norm(en.generate_colored_noise(n - half, 0.90, s + 4))
            sx = 2.5e-4 * np.exp(0.3 * np.concatenate([sx_lo, sx_hi]))
            gaps = set(range(200, 203)) | set(range(330, 332))  # kleine Luecken, werden interpoliert
            for d in range(n):
                stamp = (t0 + timedelta(days=d, minutes=int(rng.integers(0, 120)))).isoformat()
                for param, arr in (("t1", t1), ("t2", t2), ("readout_error", ro), ("sx_error", sx)):
                    if param == "t2" and d in gaps:
                        continue
                    w.writerow(["demo_backend", stamp, q, param, repr(float(arr[d]))])
    print(f"geschrieben: {args.out}")


if __name__ == "__main__":
    main()
