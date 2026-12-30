# Emmy Noether

*Noise-aware quantum compiler passes based on fractal / long-memory noise modeling*

A noise-aware compiler building block for quantum circuits: instead of
optimizing routing/scheduling and dynamical-decoupling sequences purely on
gate count or a fixed pulse grid, a **time-varying (local) Hurst exponent**
is estimated from calibration data (Detrended Fluctuation Analysis), and an
adapted DD sequence as well as a noise-aware fidelity cost function are
derived from it.


## Architecture Overview

```
emmy-noether/
├── core/                    Rust core library (no Python required)
│   └── src/
│       ├── hurst.rs         DFA estimation of the (local) Hurst exponent
│       ├── noise_gen.rs     synthetic colored noise (for testing)
│       ├── dd_synth.rs      DD planning: plan_dd / plan_dd_robust (v1),
│       │                     legacy heuristic synthesize_dd_sequence (v0)
│       ├── filter_fn.rs     filter-function model of DD under 1/f^beta noise
│       ├── cost.rs          noise-aware fidelity/cost function
│       └── lib.rs           high-level API, ties all modules together
├── link/                    `noether-link`: inter-module topology and
│   └── src/                  telegate cost modeling for distributed /
│                             modular architectures (near-field, v0.1)
├── pybindings/               PyO3 bindings -> Python module `emmy_noether`
│   └── src/lib.rs
├── benchmarks/
│   ├── stage1/              Stage 1 benchmark: do real calibration data
│   │                         show long memory and a time-varying H(t)?
│   ├── stage1b_forecast/    Stage 1b: does calibration history predict the
│   │                         next calibration better than the snapshot?
│   ├── stage1c_matrix/      Stage 1c: do history and level-shift detection
│   │                         improve qubit selection, retry budgets, rankings?
│   └── stage2_dd/           Stage 2 benchmark: noise-aware DD vs Qiskit's
│                             default under 1/f noise (filter functions)
├── signal/                  Contract for compilers and CI: per-qubit overlay (risk,
│                             recent shift, n_effective), run check, fallback to the snapshot
├── server/                  Web app: calibration-history analytics (import,
│                             level shifts, device-wide vs local, fleet view;
│                             profiles for superconducting, ion-trap, neutral-atom)
├── wasm/                    The same analysis inside the browser: upload page
│                             of the static demo site (WebAssembly)
├── examples/
│   └── noise_aware_dd_pass.py  Qiskit TransformationPass: replaces each idle
│                             window by the DD sequence plan_dd_robust picks
│                             (logically equivalent, checked by unitary)
└── README.md                 this document
```

## Building and Testing

Core library (pure Rust, 12 unit/integration tests):

```bash
cd core
cargo test --release
```

Python bindings (PyO3, requires Python dev headers):

```bash
cd pybindings
cargo build --release
# Since this is a Cargo workspace, the output lands in the workspace root:
# produces ../target/release/libemmy_noether.so
# rename/copy it as emmy_noether.so for the Python import
# (in production, use `pip install maturin && maturin build --release`,
# which handles naming/wheel packaging automatically)
```

Qiskit integration example (requires Qiskit >= 2.0 and `qiskit-ibm-runtime`
for the fake backend):

```bash
cd pybindings && maturin develop --release && cd ..
python examples/noise_aware_dd_pass.py
```

## What Is ACTUALLY Validated Here -- and What Is Not

**Validated:**
- The DFA estimator: bias < 0.03 and sd ~0.05 at 365 points; the Stage 1
  pipeline recovers known ground truth on synthetic data
  (`benchmarks/stage1`).
- The filter-function model: two independent implementations (numpy and
  Rust) agree to 0.01 %; known limits reproduced (Ramsey scaling
  T^(1+beta), no DD benefit for white noise).
- DD planning (`plan_dd_robust`): in a filter-function benchmark under
  1/f^beta noise it beats Qiskit's default [X, X] by a median of 17 %
  (up to 68 %) for H > 0.5, and is never more than 3 % worse
  (`benchmarks/stage2_dd`).
- The Qiskit pass leaves the logical circuit unchanged (unitary check).

**NOT validated:**
- Any of this on real hardware. The DD benchmark is a model: ideal
  instantaneous pulses, pure dephasing, a single power law.
- Whether real calibration data show long memory / time-varying H
  (Stage 1 on IBM data is pending).
- The stretching exponent p(H) = 2H in `cost.rs` remains a simplifying
  assumption.
- The legacy heuristic `synthesize_dd_sequence` was shown to be worse than
  Qiskit's default in half the benchmark scenarios; use `plan_dd_robust`.

## Sensible Next Steps

1. Test the DFA estimation against real calibration data (e.g. from AQT or
   an IBM backend via Qiskit Runtime) -- tooling for IBM daily calibration
   history is in `benchmarks/stage1/` (see its README).
2. Replace the DD synthesis heuristic with an actual filter-function
   optimization, or at least benchmark it against one.
3. Seek collaboration with a noise-characterization group (e.g. IQOQI
   Innsbruck) to have the model assumptions reviewed by domain experts
   before turning this into a grant application or company narrative.
4. Real benchmark against Qiskit's `PadDynamicalDecoupling` and/or pytket's
   DD passes on a simulator with a realistic 1/f noise model.

In short: this is a working technical skeleton that shows HOW the idea can
be built into a compiler pipeline -- the physical proof that the idea
actually delivers better fidelity than standard DD is still outstanding,
and is the next, most important step.
