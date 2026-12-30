"""Calibration overlay in a Qiskit compile step, with the snapshot as fallback.

`risk_aware_target` returns a target for the layout and routing passes in which
the errors of risky qubits are raised, so that these qubits are avoided when
there is a better place:

    error' = error * (1 + weight * risk_score)

Without a valid overlay the backend's own target is returned unchanged, together
with the reason. Qubits the overlay does not rate keep their snapshot errors.

`weight` is a setting to be tested on your workload: whether such a penalty
improves results on hardware has not been shown (see
benchmarks/stage1c_matrix). `weight=0` gives the snapshot compile.

    python examples/overlay_layout.py overlay-ibm_fez.json
"""

from __future__ import annotations

import copy
import logging
import sys

import emmy_noether as en

log = logging.getLogger("calibration_overlay")


def risk_aware_target(target, path, device, weight=1.0, **policy):
    """Returns (target, reason). `reason` is None if the overlay is in use."""
    overlay, reason = en.load_overlay(str(path), device, **policy)
    if overlay is None:
        log.warning("calibration overlay not used, compiling with the snapshot (%s)", reason)
        return target, reason
    risk = {q: s["risk_score"] for q, s in overlay["qubits"].items()}
    out = copy.deepcopy(target)
    for name in out.operation_names:
        for qargs, props in out[name].items():
            r = max((risk.get(q, 0.0) for q in qargs or ()), default=0.0)
            if props is not None and props.error is not None and r > 0:
                props = copy.copy(props)
                props.error = min(1.0, props.error * (1 + weight * r))
                out.update_instruction_properties(name, qargs, props)
    return out, None


def main() -> None:
    from qiskit import QuantumCircuit
    from qiskit.transpiler import generate_preset_pass_manager
    from qiskit_ibm_runtime.fake_provider import FakeFez

    logging.basicConfig(format="%(levelname)s: %(message)s")
    target = FakeFez().target
    chosen, _ = risk_aware_target(target, sys.argv[1] if len(sys.argv) > 1 else "overlay-ibm_fez.json", "ibm_fez")
    circuit = QuantumCircuit(5)
    circuit.h(0)
    for i in range(4):
        circuit.cx(i, i + 1)
    circuit.measure_all()
    done = generate_preset_pass_manager(3, target=chosen, seed_transpiler=1).run(circuit)
    print("qubits:", done.layout.final_index_layout())


if __name__ == "__main__":
    main()
