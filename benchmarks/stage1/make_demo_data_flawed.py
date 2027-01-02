#!/usr/bin/env python3
"""Synthetic calibration history of a superconducting device with KNOWN data
problems, to show the data audit of the web app. No real device.

12 qubits, 200 days, T1, T2 and readout error, daily. Problems:
- qubit 2:  in operation for the last 30 days only (too short)
- qubit 3:  in operation for the last 90 days (short for persistence)
- qubit 4:  25 days without calibration (interrupted)
- qubit 5:  calibrated about every third day (gaps)
- qubit 6:  T1 copied for 9 days instead of measured again
- qubit 7:  T2 entered twice on five days, with different values
- qubit 8:  readout error 0 on six days (failed measurement)
- qubit 9:  T1 in microseconds instead of seconds
- qubit 10: readout never measured (always the same value)
All other series are clean.

    python make_demo_data_flawed.py --out demo_flawed.csv
"""

import argparse
import csv
from datetime import datetime, timedelta, timezone
from pathlib import Path

import numpy as np

DAYS = 200


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", type=Path, default=Path("demo_flawed.csv"))
    ap.add_argument("--seed", type=int, default=3)
    args = ap.parse_args()
    rng = np.random.default_rng(args.seed)
    start = datetime(2026, 5, 1, 5, tzinfo=timezone.utc)
    rows = []
    for q in range(12):
        base = {"t1": 1.6e-4 * np.exp(0.25 * rng.normal()), "t2": 1.1e-4 * np.exp(0.25 * rng.normal()),
                "readout_error": 0.012 * np.exp(0.3 * rng.normal())}
        spread = {"t1": 0.12, "t2": 0.14, "readout_error": 0.10}
        for p, b in base.items():
            v = b * np.exp(spread[p] * rng.normal(size=DAYS))
            keep = np.ones(DAYS, dtype=bool)
            if q == 2:
                keep[: DAYS - 30] = False
            if q == 3:
                keep[: DAYS - 90] = False
            if q == 4:
                keep[60:85] = False
            if q == 5:
                keep = np.arange(DAYS) % 3 == 0
            if q == 6 and p == "t1":
                v[120:129] = v[120]
            if q == 8 and p == "readout_error":
                v[[20, 21, 77, 130, 131, 180]] = 0.0
            if q == 9 and p == "t1":
                v = v * 1e6
            if q == 10 and p == "readout_error":
                v[:] = 0.01
            for d in np.flatnonzero(keep):
                t = start + timedelta(days=int(d), minutes=int(rng.integers(0, 90)))
                rows.append((t, q, p, v[d]))
                if q == 7 and p == "t2" and d in (15, 48, 90, 91, 160):
                    rows.append((t, q, p, v[d] * 0.6))
    rows.sort(key=lambda r: r[:3])
    with args.out.open("w", newline="", encoding="utf-8") as f:
        w = csv.writer(f)
        w.writerow(["backend", "calibrated_at", "qubit", "param", "value"])
        w.writerows(["Sample with data errors", t.isoformat(), q, p, repr(float(v))] for t, q, p, v in rows)
    print(f"written: {args.out}")


if __name__ == "__main__":
    main()
