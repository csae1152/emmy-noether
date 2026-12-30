#!/usr/bin/env python3
"""Stage 1, step 1: Fetch historical calibration data from IBM Quantum.

Queries `backend.properties(datetime=...)` for every day in the requested
window and writes two CSV files in long format:

    <out>.csv         T1, T2, readout error and SX gate error per qubit
                      backend,calibrated_at,qubit,param,value,measured_at
    <out>_pairs.csv   error and duration of all two-qubit gates (cz, ecr, rzz, ...)
                      backend,calibrated_at,qubit_a,qubit_b,gate,param,value,measured_at

`calibrated_at` is the time of the snapshot, `measured_at` the time at which
this value was measured. They can be weeks apart: a snapshot repeats old values
until a quantity is calibrated again. Two-qubit values are stored for every
direction the backend reports; durations are in ns.

The script is resumable: snapshots that are already stored are skipped, so it
can be interrupted and restarted with the same command.

Prerequisite (once):
    from qiskit_ibm_runtime import QiskitRuntimeService
    QiskitRuntimeService.save_account(token="...", instance="...", set_as_default=True)

Example:
    python fetch_ibm_history.py --backend ibm_fez --start 2025-12-01 --end 2026-12-01 \
        --out data/ibm_fez.csv

WARNING: Not yet tested against the real IBM API (only against the recorded
snapshots of the fake backends of qiskit-ibm-runtime 0.53, see
test_fetch.py). Test with a short window (e.g. 3 days) first.
"""

from __future__ import annotations

import argparse
import csv
import io
import os
import sys
import time
from datetime import datetime, timedelta, timezone

QUBIT_HEADER = ["backend", "calibrated_at", "qubit", "param", "value", "measured_at"]
PAIR_HEADER = ["backend", "calibrated_at", "qubit_a", "qubit_b", "gate", "param", "value", "measured_at"]
MAX_TRIES = 6


def utc(t: datetime) -> str:
    return t.astimezone(timezone.utc).isoformat()


def qubit_rows(props, n_qubits: int):
    """(qubit, param, value, measured_at); values the backend does not report are left out."""
    for q in range(n_qubits):
        for param, read in (
            ("t1", lambda: props.qubit_property(q, "T1")),
            ("t2", lambda: props.qubit_property(q, "T2")),
            ("readout_error", lambda: props.qubit_property(q, "readout_error")),
            ("sx_error", lambda: props.gate_property("sx", [q], "gate_error")),
        ):
            try:
                value, measured = read()
                yield q, param, repr(float(value)), utc(measured)
            except Exception:  # not reported for this qubit
                continue


def pair_rows(props):
    """(qubit_a, qubit_b, gate, param, value, measured_at) of all two-qubit gates."""
    for g in props.gates:
        if len(g.qubits) != 2:
            continue
        for p in g.parameters:
            if p.name == "gate_error" and p.value is not None:
                yield *g.qubits, g.gate, "error", repr(float(p.value)), utc(p.date)
            elif p.name == "gate_length" and p.value is not None:
                scale = {"ns": 1.0, "us": 1e3, "\u00b5s": 1e3, "s": 1e9}[p.unit]
                yield *g.qubits, g.gate, "duration_ns", repr(float(p.value) * scale), utc(p.date)


class Table:
    """A CSV file that is extended by whole snapshots."""

    def __init__(self, path: str, header: list[str]):
        self.path, self.header, self.seen = path, header, set()
        if not os.path.exists(path) or os.path.getsize(path) == 0:
            self._append([header])
            return
        with open(path, newline="") as f:
            r = csv.DictReader(f)
            if r.fieldnames != header:
                sys.exit(f"error: {path} has other columns (written by an older version?). "
                         "Use a new file name for --out.")
            self.seen = {(row["backend"], row["calibrated_at"]) for row in r}

    def _append(self, rows) -> None:
        buf = io.StringIO()
        csv.writer(buf, lineterminator="\n").writerows(rows)
        with open(self.path, "a", newline="") as f:  # one write per snapshot
            f.write(buf.getvalue())

    def add(self, backend: str, stamp: str, rows) -> int:
        if (backend, stamp) in self.seen:
            return 0
        rows = [[backend, stamp, *r] for r in rows]
        self._append(rows)
        self.seen.add((backend, stamp))
        return len(rows)


def pairs_path(out: str) -> str:
    root, ext = os.path.splitext(out)
    return f"{root}_pairs{ext or '.csv'}"


def fetch(backend, name: str, start: datetime, end: datetime, out: str, pause: float = 0.5, wait: float = 10) -> int:
    os.makedirs(os.path.dirname(os.path.abspath(out)), exist_ok=True)
    qubits, pairs = Table(out, QUBIT_HEADER), Table(pairs_path(out), PAIR_HEADER)
    log = lambda text: print(text, file=sys.stderr, flush=True)
    n_qubits = backend.num_qubits
    log(f"{name}: {n_qubits} qubits")
    day, tries = start, 0
    while day < end:
        try:
            props = backend.properties(datetime=day + timedelta(hours=23, minutes=59))
        except Exception as e:  # network, rate limit, ...
            tries += 1
            if tries >= MAX_TRIES:
                log(f"{day.date()}: error {e!r}. Giving up after {tries} attempts; "
                    "run the same command again to continue.")
                return 1
            log(f"{day.date()}: error {e!r}, next attempt in {wait * tries:.0f} s")
            time.sleep(wait * tries)
            continue
        tries = 0
        if props is None:
            log(f"{day.date()}: no properties")
        else:
            stamp = props.last_update_date.isoformat()
            a = qubits.add(name, stamp, qubit_rows(props, n_qubits))
            b = pairs.add(name, stamp, pair_rows(props))
            log(f"{day.date()}: snapshot {stamp} "
                + (f"stored ({a} qubit values, {b} pair values)" if a or b else "already present"))
        day += timedelta(days=1)
        time.sleep(pause)
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--backend", required=True, help="e.g. ibm_fez, ibm_torino, ibm_kingston")
    ap.add_argument("--start", required=True, help="YYYY-MM-DD")
    ap.add_argument("--end", required=True, help="YYYY-MM-DD (exclusive)")
    ap.add_argument("--out", required=True)
    ap.add_argument("--sleep", type=float, default=0.5, help="pause between API calls (s)")
    args = ap.parse_args()

    from qiskit_ibm_runtime import QiskitRuntimeService

    day = lambda s: datetime.fromisoformat(s).replace(tzinfo=timezone.utc)
    return fetch(QiskitRuntimeService().backend(args.backend), args.backend, day(args.start), day(args.end),
                 args.out, args.sleep)


if __name__ == "__main__":
    sys.exit(main())
