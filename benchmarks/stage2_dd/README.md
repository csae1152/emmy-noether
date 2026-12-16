# Benchmark Stage 2 – Does noise-aware DD beat the standard?

**Question:** Under 1/f^β dephasing noise (β = 2H − 1), how much error does
emmy-noether's DD planner remove compared with Qiskit's default
`PadDynamicalDecoupling` ([X, X])? And how much of that comes from knowing H?

## Model

Filter-function formalism (Cywiński et al., PRB 77, 174509 (2008)) for one idle
qubit, ideal instantaneous π pulses, Gaussian classical noise S(ω) ∝ 1/ω^β.
Noise amplitude is fixed by the Ramsey dephasing time (χ(T2*) = 1).
Total error = (1 − e^−χ)/2 + n·ε with ε the error per pulse.

Two independent implementations agree to 0.01 %:
`filterfn.py` (numpy, ω grid) and `core/src/filter_fn.rs` (Rust, scaling law
χ(T) = (T/T2*)^(1+β) · G(shape, β)/G(Ramsey, β)).

## Run

```bash
cd benchmarks/stage2_dd
python run_benchmark.py --out results    # ~2 min
```

## Results (30 scenarios: H 0.5–0.9, idle window 0.05/0.2/0.5 T2*, ε 1e-4/1e-3)

| Strategy | Median gain vs Qiskit XX (H > 0.5) | Best case | Worse than Qiskit | Worst ratio |
|---|---|---|---|---|
| `emmy_v0` (old heuristic) | – | – | 15 / 30 | 2.47× |
| `plan_dd`, true H | 19 % | 71 % | 0 / 30 | 1.00 |
| `plan_dd`, H off by ±0.1 | – | – | 16 / 30 | 1.46× |
| `plan_dd_robust`, H ± 0.1 | 17 % | 68 % | 6 / 30 | 1.03 |
| `plan_dd_robust`, no H (β ∈ 0–0.9) | 6 % | 68 % | 3 / 30 | 1.02 |

![benchmark](dd_benchmark.png)

## What this means

1. **The old heuristic (`synthesize_dd_sequence`) is not competitive** — worse
   than Qiskit's default in half the scenarios, and it produced odd pulse
   counts (now fixed: always even). Kept for compatibility only.
2. **Most of the gain comes from choosing the pulse count per idle window**
   from T2* and the pulse error — data every backend already publishes. The
   largest gains are for long idle windows and good pulses.
3. **Knowing H adds a median of ~2.5 %**, but up to 40 % for strongly
   persistent noise (H ≈ 0.9).
4. **Point estimates of H are dangerous**: if H is underestimated as 0.5,
   `plan_dd` drops DD entirely. Use `plan_dd_robust` with an uncertainty
   interval — it keeps almost all of the gain and is never more than 3 % worse
   than the default.

## Limitations

Ideal instantaneous pulses (no finite-width or pulse-error accumulation
beyond the additive ε), pure dephasing only (no T1), a single power law
without cut-offs, classical Gaussian noise. The next step is validation on
hardware or a pulse-level simulator.
