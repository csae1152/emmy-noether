"""Noise-aware dynamical decoupling as a Qiskit transpiler pass.

Replaces every idle period (``Delay``) of a *scheduled* circuit by the DD
sequence that emmy-noether's filter-function planner predicts to have the
lowest total error for that qubit and that window length:

    total error = dephasing under 1/f^beta noise  +  n_pulses * pulse_error

Per qubit it uses only calibration data a backend already provides:
- T2 (Hahn echo) from ``backend.qubit_properties`` -> converted to T2*
- the X-gate error and duration from ``backend.target``
- optionally a noise exponent interval [beta_lo, beta_hi] per qubit (e.g. from
  the Stage 1 Hurst analysis, beta = 2H - 1). Default: 0.0..0.9, i.e. no noise
  characterisation; the robust planner then picks a sequence whose worst-case
  regret over that interval is minimal.

Unlike Qiskit's ``PadDynamicalDecoupling`` (one fixed sequence and spacing for
every window), the pulse count and family (CPMG/UDD/none) are chosen per idle
window. Only even pulse counts are used, so the logical circuit is unchanged.

Usage (after ``maturin develop`` in pybindings/):

    python examples/noise_aware_dd_pass.py
"""

from __future__ import annotations

import numpy as np
from qiskit import QuantumCircuit, QuantumRegister
from qiskit.circuit import Delay
from qiskit.circuit.library import XGate
from qiskit.dagcircuit import DAGCircuit
from qiskit.transpiler.basepasses import TransformationPass

import emmy_noether as en


class NoiseAwareDD(TransformationPass):
    """Replace each Delay on a qubit by an optimised CPMG/UDD sequence.

    Args:
        target: backend Target (durations in seconds, dt, granularity, X error)
        t2: per-qubit Hahn-echo T2 in seconds (list or dict index -> T2)
        beta_interval: per-qubit (beta_lo, beta_hi), or one tuple for all qubits
        min_delay_dt: idle windows shorter than this (in dt) are left alone
    """

    def __init__(self, target, t2, beta_interval=(0.0, 0.9), min_delay_dt=64):
        super().__init__()
        self.target = target
        self.t2 = t2
        self.beta_interval = beta_interval
        self.min_delay_dt = min_delay_dt
        self.dt = target.dt
        self.gran = max(1, int(getattr(target, "granularity", 1) or 1))
        self.plans: list[dict] = []  # one entry per idle window, for inspection

    # --- calibration lookups -------------------------------------------------

    def _beta(self, q: int) -> tuple[float, float]:
        bi = self.beta_interval
        return bi[q] if isinstance(bi, (list, dict)) else bi

    def _x_props(self, q: int) -> tuple[int, float]:
        props = self.target["x"][(q,)]
        dur_dt = int(round(props.duration / self.dt))
        return dur_dt, float(props.error or 0.0)

    def _t2_star_dt(self, q: int, beta: float) -> float:
        """T2* from Hahn-echo T2 under the same 1/f^beta model.

        Hahn echo has chi(T2) = 1, i.e. (T2/T2*)^(1+beta) * G_hahn/G_ramsey = 1.
        """
        ratio = en.dd_chi([0.5], 1.0, 1.0, beta)  # = G_hahn / G_ramsey
        t2_dt = self.t2[q] / self.dt
        return t2_dt * ratio ** (1.0 / (1.0 + beta))

    # --- pass ------------------------------------------------------------------

    def run(self, dag: DAGCircuit) -> DAGCircuit:
        # Scheduling passes store start times per node; keep them consistent
        start_times = self.property_set["node_start_time"]
        # Only qubits the circuit actually uses (unused qubits are left alone)
        active = {
            dag.find_bit(q).index
            for node in dag.op_nodes()
            if not isinstance(node.op, Delay)
            for q in node.qargs
        }
        for node in list(dag.op_nodes(Delay)):
            q = dag.find_bit(node.qargs[0]).index
            if q not in active:
                continue
            total = int(node.op.duration)
            if node.op.unit != "dt":
                raise ValueError("NoiseAwareDD expects delays in 'dt' (run after scheduling)")
            if total < self.min_delay_dt:
                continue
            x_dt, x_err = self._x_props(q)
            b_lo, b_hi = self._beta(q)
            t2s = self._t2_star_dt(q, 0.5 * (b_lo + b_hi))
            kind, n, centres, _ = en.plan_dd_robust(
                float(total), t2s, b_lo, b_hi, x_err, float(x_dt + self.gran)
            )
            self.plans.append(dict(qubit=q, window_us=total * self.dt * 1e6,
                                   t2_star_us=t2s * self.dt * 1e6, kind=kind, pulses=n,
                                   x_error=x_err))
            if n == 0:
                continue
            mini, offsets = self._sequence_dag(total, centres, x_dt)
            t0 = start_times.pop(node) if start_times is not None and node in start_times else None
            mapping = dag.substitute_node_with_dag(node, mini)
            if t0 is not None:
                for mini_node, offset in offsets.items():
                    start_times[mapping[mini_node._node_id]] = t0 + offset
        return dag

    def _sequence_dag(self, total: int, centres: list[float], x_dt: int):
        """Delay/X/Delay/.../X/Delay with exact total duration, aligned to
        granularity. Returns the mini-DAG and each new node's start offset."""
        g = self.gran
        starts = [int(round((c - x_dt / 2) / g)) * g for c in centres]
        reg = QuantumRegister(1)
        mini = DAGCircuit()
        mini.add_qreg(reg)
        offsets = {}
        t = 0
        for s in starts:
            s = max(s, t)
            if s > t:
                offsets[mini.apply_operation_back(Delay(s - t, unit="dt"), [reg[0]], [])] = t
            offsets[mini.apply_operation_back(XGate(), [reg[0]], [])] = s
            t = s + x_dt
        if total - t < 0:
            raise RuntimeError("DD sequence does not fit into the idle window")
        if total > t:
            offsets[mini.apply_operation_back(Delay(total - t, unit="dt"), [reg[0]], [])] = t
        return mini, offsets


# -----------------------------------------------------------------------------
# Demo
# -----------------------------------------------------------------------------

def _demo() -> None:
    from qiskit.quantum_info import Operator
    from qiskit.transpiler import PassManager
    from qiskit.transpiler.passes import ALAPScheduleAnalysis, PadDelay, PadDynamicalDecoupling
    from qiskit.transpiler.preset_passmanagers import generate_preset_pass_manager
    from qiskit_ibm_runtime.fake_provider import FakeFez

    backend = FakeFez()
    target = backend.target

    # Qubit 0 idles while a long chain runs on qubits 1-2
    qc = QuantumCircuit(3)
    qc.h(0)
    qc.h(1)
    for _ in range(40):
        qc.cx(1, 2)
        qc.rz(0.1, 2)
    qc.cx(0, 1)
    qc.measure_all()

    isa = generate_preset_pass_manager(optimization_level=1, backend=backend,
                                       initial_layout=[0, 1, 2]).run(qc)
    sched = PassManager([ALAPScheduleAnalysis(target=target), PadDelay(target=target)])
    t2 = [backend.qubit_properties(q).t2 for q in range(backend.num_qubits)]

    dd_pass = NoiseAwareDD(target, t2)
    ours = PassManager([ALAPScheduleAnalysis(target=target), PadDelay(target=target), dd_pass]).run(isa)
    for p in dd_pass.plans:
        print(f"qubit {p['qubit']}: idle {p['window_us']:.2f} µs, T2* ≈ {p['t2_star_us']:.0f} µs, "
              f"X error {p['x_error']:.1e} -> {p['kind']} with {p['pulses']} pulses")
    qiskit_dd = PassManager([ALAPScheduleAnalysis(target=target),
                             PadDynamicalDecoupling(target=target, dd_sequence=[XGate(), XGate()])]).run(isa)
    plain = sched.run(isa)

    def x_count(c):
        return c.count_ops().get("x", 0)

    print(f"X pulses   – Qiskit PadDynamicalDecoupling: {x_count(qiskit_dd)}, NoiseAwareDD: {x_count(ours)}")

    # Logical equivalence: drop measurements, delays and idle qubits, compare unitaries
    from qiskit.circuit import Qubit
    from qiskit.converters import circuit_to_dag, dag_to_circuit

    def unitary(c):
        c = c.remove_final_measurements(inplace=False)
        dag = circuit_to_dag(c)
        for node in list(dag.op_nodes(Delay)):
            dag.remove_op_node(node)
        dag.remove_qubits(*[w for w in dag.idle_wires() if isinstance(w, Qubit)])
        return Operator(dag_to_circuit(dag))

    print("Logically unchanged:", unitary(ours).equiv(unitary(plain)))


if __name__ == "__main__":
    _demo()
