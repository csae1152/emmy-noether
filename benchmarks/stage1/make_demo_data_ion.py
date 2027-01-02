#!/usr/bin/env python3
"""Synthetic calibration history of a trapped-ion processor, with KNOWN events,
for trying the web app with the trapped-ion profile.

20 ions, 60 days, calibrations at 06:00, 12:00 and 18:00 UTC (no night run),
in the format of fetch_ibm_history.py. Built-in ground truth:

- day 25:  laser power drops (device-wide): Rabi frequency -4 % on all ions,
           single- and two-qubit fidelities drop on all ions
- day 40:  ion 7 alone: single-qubit fidelity drops (local defect)
- qubit frequency offsets wander slowly (random walk, persistent)
- heating rate: noise only

    python make_demo_data_ion.py --out data/demo_ion.csv
    emmy-noether import data/demo_ion.csv --profile trapped-ion --db demo.db
"""

from __future__ import annotations

import argparse
import csv
import os
from datetime import datetime, timedelta, timezone

import numpy as np


def logistic(x):
    return 1.0 / (1.0 + np.exp(-x))


def logit(p):
    return np.log(p / (1 - p))


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="data/demo_ion.csv")
    ap.add_argument("--ions", type=int, default=20)
    ap.add_argument("--days", type=int, default=60)
    args = ap.parse_args()
    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)

    rng = np.random.default_rng(1)
    t0 = datetime(2026, 9, 1, tzinfo=timezone.utc)
    hours = [6, 12, 18]
    times = [t0 + timedelta(days=d, hours=h, minutes=int(rng.integers(0, 30))) for d in range(args.days) for h in hours]
    n = len(times)
    day = np.array([(t - t0).days for t in times])
    laser = (day >= 25).astype(float)          # device-wide event
    with open(args.out, "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(["backend", "calibrated_at", "qubit", "param", "value"])
        for q in range(args.ions):
            local = ((day >= 40) & (q == 7)).astype(float)
            f1 = logistic(logit(0.9995) + 0.25 * rng.normal(size=n) - 1.2 * laser - 1.5 * local)
            f2 = logistic(logit(0.985) + 0.15 * rng.normal(size=n) - 0.9 * laser)
            rabi = 1.0e5 * (1 + 0.004 * rng.normal(size=n)) * (1 - 0.04 * laser)          # Hz
            freq = np.cumsum(rng.normal(0, 3.0, size=n)) + rng.normal(0, 2.0, size=n)      # Hz offset
            heat = 50.0 * np.exp(0.2 * rng.normal(size=n))                                  # quanta/s
            for i, t in enumerate(times):
                stamp = t.isoformat()
                for param, arr in (("single_qubit_fidelity", f1), ("two_qubit_fidelity", f2),
                                   ("rabi_frequency", rabi), ("qubit_frequency_offset", freq),
                                   ("heating_rate", heat)):
                    w.writerow([f"Ion trap with {args.ions} ions", stamp, q, param, repr(float(arr[i]))])
    print(f"written: {args.out}")


if __name__ == "__main__":
    main()
