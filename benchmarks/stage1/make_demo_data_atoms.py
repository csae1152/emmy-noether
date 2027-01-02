#!/usr/bin/env python3
"""Synthetic calibration history of a neutral-atom processor, with KNOWN
events, for trying the web app with the neutral-atom profile.

36 trap sites, 60 days, calibrations at about 00:00, 06:00, 12:00 and 18:00
UTC, in the format of fetch_ibm_history.py. The values are invented and do not
describe any manufacturer's device. Built-in ground truth:

- day 22:  Rydberg laser power drops (device-wide): Rabi frequency -3 % and a
           lower CZ fidelity on all sites
- day 38:  vacuum gets worse (device-wide): more atom loss on all sites
- day 45:  site 14 alone: loading probability drops (local defect of the trap)
- T2 fluctuates with a memory of about a day
- rearrangement success, readout fidelity: noise only

    python make_demo_data_atoms.py --out data/demo_atoms.csv
    emmy-noether import data/demo_atoms.csv --profile neutral-atom --db demo.db
"""

from __future__ import annotations

import argparse
import csv
import os
from datetime import datetime, timedelta, timezone

import numpy as np


def around(p, noise):
    """Probabilities around p, with noise on the logit scale."""
    return 1.0 / (1.0 + np.exp(-(np.log(p / (1 - p)) + noise)))


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="data/demo_atoms.csv")
    ap.add_argument("--sites", type=int, default=36)
    ap.add_argument("--days", type=int, default=60)
    args = ap.parse_args()
    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)

    rng = np.random.default_rng(3)
    t0 = datetime(2026, 10, 1, tzinfo=timezone.utc)
    times = [t0 + timedelta(days=d, hours=h, minutes=int(rng.integers(0, 30))) for d in range(args.days) for h in (0, 6, 12, 18)]
    n = len(times)
    day = np.array([(t - t0).days for t in times])
    laser = (day >= 22).astype(float)
    vacuum = (day >= 38).astype(float)
    with open(args.out, "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(["backend", "calibrated_at", "qubit", "param", "value"])
        for q in range(args.sites):
            local = ((day >= 45) & (q == 14)).astype(float)
            # sites differ a little from each other
            site = rng.normal(size=6)
            noise = lambda sd: sd * rng.normal(size=n)
            slow = np.empty(n)
            slow[0] = rng.normal()
            for i in range(1, n):
                slow[i] = 0.8 * slow[i - 1] + np.sqrt(1 - 0.8**2) * rng.normal()
            values = {
                "loading_probability": around(0.55, 0.05 * site[0] + noise(0.08) - 0.5 * local),
                "atom_loss": around(0.006, 0.10 * site[1] + noise(0.15) + 0.6 * vacuum),
                "rearrangement_success": around(0.985, 0.10 * site[2] + noise(0.15)),
                "cz_fidelity": around(0.994, 0.10 * site[3] + noise(0.15) - 0.6 * laser),
                "readout_fidelity": around(0.997, 0.10 * site[4] + noise(0.20)),
                "rydberg_rabi_frequency": 4.0e6 * (1 + 0.005 * site[5] + noise(0.004)) * (1 - 0.03 * laser),  # Hz
                "t2": 1.2 * np.exp(0.12 * slow + noise(0.05)),  # s
            }
            for i, t in enumerate(times):
                for param, arr in values.items():
                    w.writerow([f"Neutral-atom array with {args.sites} sites", t.isoformat(), q, param, repr(float(arr[i]))])
    print(f"written: {args.out}")


if __name__ == "__main__":
    main()
