#!/usr/bin/env python3
"""Stufe 1, Schritt 1: Historische Kalibrierungsdaten von IBM Quantum holen.

Fragt fuer jeden Tag im gewuenschten Zeitraum `backend.properties(datetime=...)`
ab und schreibt T1, T2, Readout-Error und SX-Gate-Error pro Qubit in eine
CSV-Datei im Long-Format:

    backend,calibrated_at,qubit,param,value

Das Skript ist wiederaufnehmbar: Bereits vorhandene Kalibrierungs-Zeitstempel
werden uebersprungen, man kann es also abbrechen und spaeter erneut starten.

Voraussetzung (einmalig):
    from qiskit_ibm_runtime import QiskitRuntimeService
    QiskitRuntimeService.save_account(token="...", instance="...", set_as_default=True)

Beispiel:
    python fetch_ibm_history.py --backend ibm_fez --start 2025-12-01 --end 2026-12-01 \
        --out data/ibm_fez.csv

ACHTUNG: Ungetestet gegen die echte IBM-API (nur gegen die lokale Signatur
`IBMBackend.properties(refresh, datetime)` aus qiskit-ibm-runtime 0.52 geprueft).
Zuerst mit einem kurzen Zeitraum (z.B. 3 Tage) testen.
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
    """Liest die vier Kennzahlen eines Qubits; fehlende Werte -> None."""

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
    ap.add_argument("--backend", required=True, help="z.B. ibm_fez, ibm_torino, ibm_kingston")
    ap.add_argument("--start", required=True, help="YYYY-MM-DD")
    ap.add_argument("--end", required=True, help="YYYY-MM-DD (exklusiv)")
    ap.add_argument("--out", required=True)
    ap.add_argument("--sleep", type=float, default=0.5, help="Pause zwischen API-Aufrufen (s)")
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
            except Exception as e:  # Netzwerk, Rate-Limit, ...
                print(f"{day.date()}: Fehler {e!r}, neuer Versuch in 10 s", file=sys.stderr)
                time.sleep(10)
                continue
            if props is None:
                print(f"{day.date()}: keine Properties", file=sys.stderr)
            else:
                stamp = props.last_update_date.isoformat()
                if stamp in seen:
                    # Gleicher Snapshot wie schon gespeichert (keine neue Kalibrierung)
                    print(f"{day.date()}: Snapshot {stamp} bereits vorhanden", file=sys.stderr)
                else:
                    for q in range(n_qubits):
                        for param, value in extract(props, q).items():
                            if value is not None:
                                w.writerow([args.backend, stamp, q, param, repr(value)])
                    f.flush()
                    seen.add(stamp)
                    print(f"{day.date()}: Snapshot {stamp} gespeichert", file=sys.stderr)
            day += timedelta(days=1)
            time.sleep(args.sleep)
    return 0


if __name__ == "__main__":
    sys.exit(main())
