#!/usr/bin/env python3
"""Synthetic surroundings of the three demo devices: cryostat and laser readings
plus a log, with KNOWN relations to the device-wide events of the calibration
data from make_demo_data.py (days 150 and 290), make_demo_data_ion.py (day 25)
and make_demo_data_atoms.py (days 22 and 38).

Superconducting device, cryostat (hourly, 400 days):
- MXC temperature:       steps up a few hours before both events (related)
- still temperature:     one step, unrelated
- 4K plate:              noise only
- condensing pressure:   slow growth (cold trap), falls back after each cleaning
- cooling water:         seasonal, with short excursions, one at the first event
- lab temperature:       seasonal and daily variation, unrelated
Log: seven entries, two of them at the events.

Ion trap (hourly, 60 days): laser power steps down at the event (related),
lab temperature and vacuum pressure are unrelated. Log: four entries.

Neutral atoms (hourly, 60 days): the power of the Rydberg laser steps down at
the first event, the vacuum pressure steps up at the second (both related), lab
temperature is unrelated. Log: four entries.

    python make_demo_context.py --out DIR
writes cryostat.csv, ion_trap.csv, atoms.csv, and a ..._log.csv for each.
"""

import argparse
import csv
from datetime import datetime, timedelta, timezone
from pathlib import Path

import numpy as np

SC_START = datetime(2025, 11, 1, tzinfo=timezone.utc)
ION_START = datetime(2026, 9, 1, tzinfo=timezone.utc)
ATOMS_START = datetime(2026, 10, 1, tzinfo=timezone.utc)


def write(path: Path, header: list[str], rows) -> None:
    with path.open("w", newline="", encoding="utf-8") as f:
        w = csv.writer(f)
        w.writerow(header)
        w.writerows(rows)
    print(f"written: {path}")


def ar1(rng, n: int, phi: float, sd: float) -> np.ndarray:
    """Persistent noise with standard deviation sd."""
    e = rng.normal(size=n) * sd * np.sqrt(1 - phi**2)
    x = np.empty(n)
    x[0] = rng.normal() * sd
    for i in range(1, n):
        x[i] = phi * x[i - 1] + e[i]
    return x


def cryostat(rng):
    n = 400 * 24
    day = np.arange(n) / 24.0
    event1, event2 = 149.8, 289.7  # hours before the first calibration with new values
    mxc = 10.2 + 2.6 * (day >= event1) + 3.4 * (day >= event2) + ar1(rng, n, 0.6, 0.15)
    still = 820 + 25 * (day >= 215) + ar1(rng, n, 0.8, 4)
    plate = 3.92 + ar1(rng, n, 0.7, 0.01)
    since_cleaning = np.where(day < 95, day + 40, np.where(day < 289, day - 95, day - 289))
    pressure = 480 * np.exp(since_cleaning / 420) + ar1(rng, n, 0.8, 6)
    season = np.cos(2 * np.pi * (day + 304 - 200) / 365.25)
    water = 16.5 + 1.8 * season + ar1(rng, n, 0.9, 0.2)
    for start, hours, height in ((62.3, 5, 6.0), (event1 - 0.2, 7, 11.0), (241.5, 4, 7.0)):
        i = int(start * 24)
        water[i : i + hours] += height
    lab = 21.5 + 0.8 * season + 0.4 * np.sin(2 * np.pi * (day - 0.4)) + ar1(rng, n, 0.9, 0.25)
    keep = rng.random(n) > 0.004  # missing readings
    keep[int(330.2 * 24) : int(331.6 * 24)] = False  # logger offline
    header = ["Time", "MXC temperature (mK)", "Still temperature (mK)", "4K plate (K)",
              "Condensing pressure (mbar)", "Cooling water (°C)", "Lab temperature (°C)"]
    rows = [
        [(SC_START + timedelta(hours=int(i))).strftime("%Y-%m-%d %H:%M"), f"{mxc[i]:.2f}", f"{still[i]:.1f}",
         f"{plate[i]:.3f}", f"{pressure[i]:.0f}", f"{water[i]:.1f}", f"{lab[i]:.1f}"]
        for i in np.flatnonzero(keep)
    ]
    log = [
        (40.4, "Update of the control software"),
        (95.3, "Cold trap cleaned"),
        (149.6, "Cooling water failure, compressor restarted"),
        (178.5, "Readout line 7: attenuator replaced"),
        (232.4, "New calibration routine for readout"),
        (289.4, "Cold trap cleaned, mixture recondensed"),
        (352.6, "Visitors in the lab"),
    ]
    return header, rows, log


def ion_trap(rng):
    n = 60 * 24
    day = np.arange(n) / 24.0
    power = 12.4 - 1.1 * (day >= 24.9) + ar1(rng, n, 0.6, 0.06)
    lab = 22.0 + 0.5 * np.sin(2 * np.pi * (day - 0.4)) + ar1(rng, n, 0.95, 0.3)
    vacuum = 3.0e-11 * np.exp(ar1(rng, n, 0.8, 0.08)) * np.where(day >= 11.5, 0.8, 1.0)
    header = ["Time", "Laser power 729 nm (mW)", "Lab temperature (°C)", "Vacuum pressure (mbar)"]
    rows = [
        [(ION_START + timedelta(hours=int(i))).strftime("%Y-%m-%d %H:%M"), f"{power[i]:.2f}", f"{lab[i]:.1f}", f"{vacuum[i]:.2e}"]
        for i in range(n)
    ]
    log = [
        (6.4, "Camera alignment"),
        (24.7, "Fibre of the 729 nm laser replaced"),
        (39.3, "Trap reloaded"),
        (51.5, "Update of the control software"),
    ]
    return header, rows, log


def atoms(rng):
    n = 60 * 24
    day = np.arange(n) / 24.0
    power = 310 - 18 * (day >= 21.9) + ar1(rng, n, 0.6, 1.5)
    lab = 21.0 + 0.5 * np.sin(2 * np.pi * (day - 0.4)) + ar1(rng, n, 0.95, 0.3)
    vacuum = 4.0e-11 * np.exp(ar1(rng, n, 0.8, 0.06)) * np.where(day >= 37.9, 1.8, 1.0)
    header = ["Time", "Rydberg laser power (mW)", "Lab temperature (°C)", "Vacuum pressure (mbar)"]
    rows = [
        [(ATOMS_START + timedelta(hours=int(i))).strftime("%Y-%m-%d %H:%M"), f"{power[i]:.1f}", f"{lab[i]:.1f}", f"{vacuum[i]:.2e}"]
        for i in range(n)
    ]
    log = [
        (9.4, "Camera alignment"),
        (21.8, "Rydberg laser realigned"),
        (37.7, "Ion pump switched off and on again"),
        (52.5, "Update of the control software"),
    ]
    return header, rows, log


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", type=Path, default=Path("."))
    ap.add_argument("--seed", type=int, default=7)
    args = ap.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    rng = np.random.default_rng(args.seed)
    for name, start, make in (("cryostat", SC_START, cryostat), ("ion_trap", ION_START, ion_trap),
                              ("atoms", ATOMS_START, atoms)):
        header, rows, log = make(rng)
        write(args.out / f"{name}.csv", header, rows)
        entries = [((start + timedelta(days=d)).strftime("%Y-%m-%d %H:%M"), text) for d, text in log]
        write(args.out / f"{name}_log.csv", ["Time", "Entry"], entries)


if __name__ == "__main__":
    main()
