#!/usr/bin/env python3
"""Tests fetch_ibm_history.py without network, against the snapshots recorded
in the fake backends of qiskit-ibm-runtime.

    python test_fetch.py
"""

import copy
import os
import tempfile
from datetime import datetime, timedelta, timezone

import pandas as pd
from qiskit_ibm_runtime.fake_provider import FakeFez, FakeSherbrooke

import fetch_ibm_history as fetch_module

START = datetime(2025, 3, 1, tzinfo=timezone.utc)


class Recorded:
    """Returns the recorded snapshot for every day, with a new time stamp on
    every second day, and fails on the calls listed in `fail`."""

    def __init__(self, backend, fail=()):
        self.props, self.num_qubits, self.calls, self.fail = backend.properties(), backend.num_qubits, 0, fail

    def properties(self, datetime):
        assert datetime.tzinfo is not None
        self.calls += 1
        if self.fail == "always" or self.calls in self.fail:
            raise ConnectionError("no network")
        p = copy.copy(self.props)
        p.last_update_date = START + timedelta(days=(datetime - START).days // 2 * 2)
        return p


def run(backend, out, days, **kw):
    return fetch_module.fetch(Recorded(backend, **kw), "ibm_test", START, START + timedelta(days=days), out, 0, 0)


with tempfile.TemporaryDirectory() as tmp:
    out = os.path.join(tmp, "fez.csv")
    fez = FakeFez()
    assert run(fez, out, 4, fail=(2, 3)) == 0                   # two failed calls are repeated
    q, p = pd.read_csv(out), pd.read_csv(os.path.join(tmp, "fez_pairs.csv"))
    assert q["calibrated_at"].nunique() == p["calibrated_at"].nunique() == 2
    assert not q.duplicated(["calibrated_at", "qubit", "param"]).any()
    assert not p.duplicated(["calibrated_at", "qubit_a", "qubit_b", "gate", "param"]).any()

    props = fez.properties()                                    # values as read by Qiskit's own functions
    one = q[q["calibrated_at"] == q["calibrated_at"].iloc[0]].set_index(["qubit", "param"])["value"]
    assert one[5, "t1"] == props.t1(5) and one[5, "t2"] == props.t2(5)
    assert one[5, "readout_error"] == props.readout_error(5) and one[5, "sx_error"] == props.gate_error("sx", 5)
    cz = p[(p.gate == "cz") & (p.param == "error")].drop_duplicates(["qubit_a", "qubit_b"])
    want = {tuple(g.qubits) for g in props.gates if g.gate == "cz"}
    assert set(zip(cz.qubit_a, cz.qubit_b)) == want and len(want) > 300
    a, b = cz.qubit_a.iloc[0], cz.qubit_b.iloc[0]
    assert cz.value.iloc[0] == props.gate_error("cz", [a, b])
    length = p[(p.gate == "cz") & (p.param == "duration_ns")].iloc[0]
    assert abs(length.value * 1e-9 - props.gate_length("cz", [length.qubit_a, length.qubit_b])) < 1e-15

    size = os.path.getsize(out), os.path.getsize(os.path.join(tmp, "fez_pairs.csv"))
    assert run(fez, out, 4) == 0                                # again: nothing new
    assert size == (os.path.getsize(out), os.path.getsize(os.path.join(tmp, "fez_pairs.csv")))
    os.remove(os.path.join(tmp, "fez_pairs.csv"))               # lost file is filled up again
    assert run(fez, out, 4) == 0 and len(pd.read_csv(os.path.join(tmp, "fez_pairs.csv"))) == len(p)
    assert os.path.getsize(out) == size[0]

    assert run(fez, os.path.join(tmp, "x.csv"), 2, fail="always") == 1      # gives up, does not hang
    assert run(FakeSherbrooke(), os.path.join(tmp, "s.csv"), 1) == 0
    assert set(pd.read_csv(os.path.join(tmp, "s_pairs.csv")).gate) == {"ecr"}

    old = os.path.join(tmp, "old.csv")
    with open(old, "w") as f:
        f.write("backend,calibrated_at,qubit,param,value\n")
    try:
        run(fez, old, 1)
        raise AssertionError("old file accepted")
    except SystemExit as e:
        assert "older version" in str(e)
    age = (pd.to_datetime(props.last_update_date, utc=True) - pd.to_datetime(q["measured_at"], utc=True)).dt.days
    print(f"age of the values in the recorded snapshot: median {age.median():.0f}, max {age.max()} days")
print("PASS")
