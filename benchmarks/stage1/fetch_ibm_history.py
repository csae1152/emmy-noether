#!/usr/bin/env python3
"""Stage 1, step 1: Fetch historical calibration data from IBM Quantum.

Queries `backend.properties(datetime=...)` for every day in the requested
window and writes T1, T2, readout error and SX gate error per qubit to a
CSV file in long format:

    backend,calibrated_at,qubit,param,value

The script is resumable: calibration time stamps that are already present
are skipped, so it can be interrupted and restarted later.

Prerequisite (once):
    from qiskit_ibm_runtime import QiskitRuntimeService
    QiskitRuntimeService.save_account(token="...", instance="...", set_as_default=True)

Example:
    python fetch_ibm_history.py --backend ibm_fez --start 2025-12-01 --end 2026-12-01 \
        --out data/ibm_fez.csv

WARNING: Not yet tested against the real IBM API (only checked against the
local signature `IBMBackend.properties(refresh, datetime)` of
qiskit-ibm-runtime 0.52). Test with a short window (e.g. 3 days) first.
"""

from __future__ import annotations

import argparse
import csv
import os
import sys
import time
from datetime import datetime, timedelta, timezone

PARAMS = ("t1", "t2", "readout_error", "sx_error")


def extract(props, qubit: int) -> dict[str, float | None]:
    """Reads the four quantities of one qubit; missing values -> None."""

    def safe(fn):
        try:
            v = fn()
            return float(v) if v is not None else None
        except Exception:
            return None

    return {
        "t1": safe(lambda: props.t1(qubit)),
        "t2": safe(lambda: props.t2(qubit)),
        "readout_error": safe(lambda: props.readout_error(qubit)),
        "sx_error": safe(lambda: props.gate_error("sx", [qubit])),
    }


def load_seen(path: str) -> set[str]:
    if not os.path.exists(path):
        return set()
    with open(path, newline="") as f:
        return {row["calibrated_at"] for row in csv.DictReader(f)}


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--backend", required=True, help="e.g. ibm_fez, ibm_torino, ibm_kingston")
    ap.add_argument("--start", required=True, help="YYYY-MM-DD")
    ap.add_argument("--end", required=True, help="YYYY-MM-DD (exclusive)")
    ap.add_argument("--out", required=True)
    ap.add_argument("--sleep", type=float, default=0.5, help="pause between API calls (s)")
    args = ap.parse_args()

    from qiskit_ibm_runtime import QiskitRuntimeService

    service = QiskitRuntimeService()
    backend = service.backend(args.backend)
    n_qubits = backend.num_qubits
    print(f"{args.backend}: {n_qubits} Qubits", file=sys.stderr)

    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
    seen = load_seen(args.out)
    new_file = not os.path.exists(args.out)

    day = datetime.fromisoformat(args.start).replace(tzinfo=timezone.utc)
    end = datetime.fromisoformat(args.end).replace(tzinfo=timezone.utc)

    with open(args.out, "a", newline="") as f:
        w = csv.writer(f)
        if new_file:
            w.writerow(["backend", "calibrated_at", "qubit", "param", "value"])
        while day < end:
            query_at = day + timedelta(hours=23, minutes=59)
            try:
                props = backend.properties(datetime=query_at)
            except Exception as e:  # network, rate limit, ...
                print(f"{day.date()}: error {e!r}, retrying in 10 s", file=sys.stderr)
                time.sleep(10)
                continue
            if props is None:
                print(f"{day.date()}: no properties", file=sys.stderr)
            else:
                stamp = props.last_update_date.isoformat()
                if stamp in seen:
                    # same snapshot as already stored (no new calibration)
                    print(f"{day.date()}: Snapshot {stamp} already present", file=sys.stderr)
                else:
                    for q in range(n_qubits):
                        for param, value in extract(props, q).items():
                            if value is not None:
                                w.writerow([args.backend, stamp, q, param, repr(value)])
                    f.flush()
                    seen.add(stamp)
                    print(f"{day.date()}: Snapshot {stamp} stored", file=sys.stderr)
            day += timedelta(days=1)
            time.sleep(args.sleep)
    return 0


if __name__ == "__main__":
    sys.exit(main())
