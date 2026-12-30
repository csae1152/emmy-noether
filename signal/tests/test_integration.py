#!/usr/bin/env python3
"""Integration tests: program -> overlay file -> Python -> Qiskit compile.

    cargo build --release -p emmy-noether-server
    maturin build --release -m pybindings/Cargo.toml -o /tmp/wheels && pip install --no-deps /tmp/wheels/*.whl
    pip install -r signal/tests/requirements.txt
    python signal/tests/test_integration.py [path/to/emmy-noether]
"""

import copy
import json
import shutil
import subprocess
import sys
import tempfile
from datetime import datetime, timedelta, timezone
from pathlib import Path

import jsonschema
import numpy as np
import pyarrow.parquet as pq
from qiskit import QuantumCircuit
from qiskit.transpiler import generate_preset_pass_manager
from qiskit_ibm_runtime.fake_provider import FakeFez

import emmy_noether as en

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "examples"))
from overlay_layout import risk_aware_target  # noqa: E402

PROGRAM = sys.argv[1] if len(sys.argv) > 1 else str(ROOT / "target/release/emmy-noether")
SCHEMA = json.loads((ROOT / "signal/schema/overlay-1.schema.json").read_text())
TODAY = datetime.now(timezone.utc).replace(hour=0, minute=30, second=0, microsecond=0)
if TODAY > datetime.now(timezone.utc):
    TODAY -= timedelta(days=1)
DAYS = 90


def run(*args, status=0):
    r = subprocess.run([PROGRAM, *map(str, args)], capture_output=True, text=True)
    assert r.returncode == status, f"{args}: status {r.returncode} instead of {status}\n{r.stdout}{r.stderr}"
    return r.stdout


def write_history(path, qubits, spread, shift=lambda q, d: 0.0):
    rng = np.random.default_rng(3)
    with open(path, "w") as f:
        f.write("backend,calibrated_at,qubit,param,value\n")
        for d in range(DAYS):
            t = (TODAY - timedelta(days=DAYS - 1 - d)).isoformat()
            for q in range(qubits):
                for name, base, sign in (("t1", 1.5e-4, -1), ("readout_error", 0.01, 1)):
                    f.write(f"ibm_fez,{t},{q},{name},{base * np.exp(sign * shift(q, d) + spread(q) * rng.normal())}\n")


def layout(target):
    c = QuantumCircuit(5)
    c.h(0)
    for i in range(4):
        c.cx(i, i + 1)
    c.measure_all()
    return generate_preset_pass_manager(3, target=target, seed_transpiler=1).run(c).layout.final_index_layout()


def valid(o):
    return jsonschema.Draft202012Validator(SCHEMA, format_checker=jsonschema.FormatChecker()).is_valid(o)


def main(tmp):
    target = FakeFez().target
    snapshot = layout(target)

    # a history in which exactly the qubits of the snapshot layout are unsteady
    csv = tmp / "history.csv"
    write_history(csv, 156, lambda q: 0.5 if q in snapshot else 0.03)
    run("overlay", csv, "--out", tmp, "--format", "both")
    file = tmp / "overlay-ibm_fez.json"
    good = json.loads(file.read_text())

    # 1. the export follows its schema, and Parquet holds the same numbers
    jsonschema.validate(good, SCHEMA)
    table = pq.read_table(tmp / "overlay-ibm_fez.parquet")
    assert table.schema.metadata[b"schema"].decode() == good["schema"]
    flat = [(q["qubit"], q["risk_score"], q["recent_shift"], x["name"], x["snapshot"], x["n_values"], x["risk"])
            for q in good["qubits"] for x in q["quantities"]]
    names = ("qubit", "risk_score", "recent_shift", "quantity", "snapshot", "quantity_n_values", "quantity_risk")
    assert flat == list(zip(*(table[n].to_pylist() for n in names)))
    assert abs(table["data_until"][0].as_py() - TODAY) < timedelta(seconds=1)
    print("ok  schema and Parquet")

    # 2. the overlay moves the layout away from the unsteady qubits
    overlay, reason = en.load_overlay(str(file), "ibm_fez")
    assert reason is None and len(overlay["qubits"]) == 156
    risk = {q: s["risk_score"] for q, s in overlay["qubits"].items()}
    # not all of them: a qubit whose latest value happens to be bad will rather improve
    risky = {q for q, r in risk.items() if r > 0.2}
    assert len(risky) >= 2 and risky <= set(snapshot), risky
    chosen, reason = risk_aware_target(target, file, "ibm_fez", weight=20)
    assert reason is None and not set(layout(chosen)) & risky
    assert layout(target) == snapshot, "the backend's own target was changed"
    same, _ = risk_aware_target(target, file, "ibm_fez", weight=0)
    assert layout(same) == snapshot
    print("ok  layout with overlay:", snapshot, "->", layout(chosen))

    # 3. every defect: snapshot target, a reason, and the same answer from the program
    def broken(change):
        o = copy.deepcopy(good)
        change(o)
        return json.dumps(o)

    old = (TODAY - timedelta(days=5)).isoformat()
    cases = {
        "missing": None,
        "unreadable": file.read_text()[:5000],
        "schema_mismatch": broken(lambda o: o.update(schema="emmy-noether-overlay/2")),
        "wrong_device": broken(lambda o: o.update(device="ibm_torino")),
        "outdated": broken(lambda o: o.update(data_until=old)),
        "from_future": broken(lambda o: o.update(data_until="2999-01-01T00:00:00Z")),
        "invalid": broken(lambda o: o["qubits"][3].update(risk_score=7)),
        "insufficient_data": broken(lambda o: [q.update(usable=False, risk_score=None, reasons=["too_few_values"])
                                              for q in o["qubits"][:100]]),
    }
    for code, text in cases.items():
        bad = tmp / f"{code}.json"
        if text is not None:
            bad.write_text(text)
        t, reason = risk_aware_target(target, bad, "ibm_fez")
        assert t is target and reason.startswith(code + ":"), (code, reason)
        assert run("verify-overlay", bad, "--device", "ibm_fez", status=5).startswith(f"snapshot: {code}:")
    run("verify-overlay", file, "--device", "ibm_fez")
    print("ok  fallback:", ", ".join(cases))

    # 4. JSON Schema and loader agree on what is well-formed
    for change in (lambda o: o.pop("data_until"), lambda o: o["qubits"][0].pop("n_effective"),
                   lambda o: o["qubits"][0].update(risk_score=None), lambda o: o["qubits"][0].update(risk_score=-0.1),
                   lambda o: o["qubits"][0].update(qubit="0"), lambda o: o.update(qubits=[]),
                   lambda o: o["qubits"][0]["quantities"][0].update(recent_shift={"at": old}),
                   lambda o: o.update(schema="emmy-noether-overlay/2")):
        text = broken(change)
        (tmp / "x.json").write_text(text)
        assert not valid(json.loads(text)) and en.load_overlay(str(tmp / "x.json"), "ibm_fez")[0] is None
    more = broken(lambda o: o.update(added_later=1))
    (tmp / "x.json").write_text(more)
    assert valid(json.loads(more)) and en.load_overlay(str(tmp / "x.json"), "ibm_fez")[1] is None
    print("ok  JSON Schema and loader agree")

    # 5. check of a benchmark run
    at = lambda ago: (TODAY - timedelta(days=ago) + timedelta(hours=1)).strftime("%Y-%m-%dT%H:%M")
    write_history(csv, 20, lambda q: 0.1, lambda q, d: 0.6 if d >= DAYS - 20 else 0.0)
    check = lambda base, new, status, *a: json.loads(run("check", csv, "--device", "ibm_fez", "--baseline", base,
                                                         "--run", new, *a, status=status))
    assert check(at(30), at(10), 3)["findings"][0]["kind"] == "device_shift"
    assert check(at(50), at(25), 0)["verdict"] == "clean"
    assert "before the run" in check(at(12), (TODAY + timedelta(days=9)).strftime("%Y-%m-%d"), 4)["note"]
    run("check", csv, "--device", "nobody", "--baseline", at(30), "--run", at(10), status=1)
    print("ok  run check")

    # 6. receipt: schema, second calculation, forgery, signature with an SSH key
    bench = tmp / "bench.json"
    bench.write_text('{"fidelity": 0.91}')
    receipt = tmp / "receipt.json"
    make = ("receipt", csv, "--device", "ibm_fez", "--run", at(25), "--baseline", at(50), "--qubits", "3,4",
            "--attach", bench, "--out", receipt)
    verify = lambda status, *a: run("verify-receipt", receipt, "--input", csv, *a, status=status)
    text = run(*make)
    assert "No change found" in text and (tmp / "receipt.md").exists()
    r = json.loads(receipt.read_text())
    jsonschema.validate(r, json.loads((ROOT / "signal/schema/receipt-1.schema.json").read_text()))
    assert 0 < r["limits"][0]["all_qubits"] < r["limits"][0]["single_qubit"] < 1
    run(*make)
    assert json.loads(receipt.read_text())["result_sha256"] == r["result_sha256"], "not reproducible"
    assert "confirmed" in verify(0, "--attach", bench) and "not checked: bench.json" in verify(0)

    keygen = lambda *a, **k: subprocess.run(["ssh-keygen", *map(str, a)], capture_output=True, **k)
    if shutil.which("ssh-keygen"):
        keygen("-q", "-t", "ed25519", "-N", "", "-f", tmp / "key", check=True)
        keygen("-Y", "sign", "-n", "emmy-noether-receipt", "-f", tmp / "key", receipt, check=True)
        (tmp / "signers").write_text("lab@example.org " + (tmp / "key.pub").read_text())
        signed = lambda: keygen("-Y", "verify", "-f", tmp / "signers", "-I", "lab@example.org", "-n", "emmy-noether-receipt",
                                "-s", tmp / "receipt.json.sig", input=receipt.read_bytes()).returncode == 0
        assert signed()
    receipt.write_text(receipt.read_text().replace('"verdict": "clean"', '"verdict": "affected"'))
    assert "was changed" in verify(6) and not (shutil.which("ssh-keygen") and signed())
    run(*make)
    bench.write_text('{"fidelity": 0.99}')
    assert "bench.json: changed" in verify(6, "--attach", bench)
    print("ok  receipt")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as d:
        main(Path(d))
    print("PASS")
