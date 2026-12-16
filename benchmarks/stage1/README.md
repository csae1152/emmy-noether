# Benchmark Stufe 1 – Prüfung der Grundannahme

**Frage:** Zeigen echte Kalibrierungsdaten von Quantenhardware (1) Langzeitgedächtnis
(DFA-α > 0.5) und (2) ein *zeitvariables* H(t)? Nur wenn (2) gilt, ist das
multifraktionale Rauschmodell (mmfBm) von Emmy Noether gegenüber einfachem fBm
gerechtfertigt.

Alle Hurst-Schätzungen laufen über die Rust-Implementierung (`emmy-noether-core`)
via PyO3 – der Benchmark prüft also genau den Code, der im Compiler steckt.

## Setup

```bash
python3 -m venv ~/venvs/noether && source ~/venvs/noether/bin/activate
pip install -r benchmarks/stage1/requirements.txt
cd pybindings && maturin develop --release && cd ..
```

IBM-Zugang (einmalig, Token von quantum.cloud.ibm.com):

```python
from qiskit_ibm_runtime import QiskitRuntimeService
QiskitRuntimeService.save_account(token="...", instance="...", set_as_default=True)
```

## Ablauf

```bash
cd benchmarks/stage1

# 0. Schätzer bei kurzen Reihen validieren (Bias/Streuung, ~3 s)
python validate_estimator.py --out results/validation

# 1. Pipeline-Selbsttest mit synthetischen Daten bekannter Wahrheit
python make_demo_data.py --out data/demo.csv
python analyze_hurst.py data/demo.csv --out results/demo

# 2. Echte Daten holen – ZUERST kurz testen (3 Tage), dann 1 Jahr
python fetch_ibm_history.py --backend ibm_fez --start 2026-12-01 --end 2026-12-04 --out data/test.csv
python fetch_ibm_history.py --backend ibm_fez --start 2025-12-01 --end 2026-12-01 --out data/ibm_fez.csv

# 3. Analyse
python analyze_hurst.py data/ibm_fez.csv --out results/ibm_fez
```

## Methodik

| Schritt | Was | Warum |
|---|---|---|
| Tagesreihe | letzte Kalibrierung pro Tag, Lücken ≤ 3 d interpoliert, sonst längstes Stück | DFA braucht äquidistante Daten |
| log-Transformation | T1, T2, Fehlerraten | Schwankungen sind multiplikativ |
| Niveau-Sprünge | binäre Segmentierung, Schwelle 8·σ²·log n (σ = MAD) | Wartung/Thermal Cycles erzeugen sonst Schein-Persistenz |
| Test A: Gedächtnis | DFA-α vs. 200 Shuffle-Surrogate | H0: keine Korrelation |
| Test B: H(t) variabel | Streuung lokaler H (Fenster 120 d) vs. 100 synthetische Reihen mit konstantem H | rechnet die reine Schätzer-Streuung heraus |
| Mehrfachtests | Benjamini-Hochberg, q = 0.05, je Kennzahl | ~150 Qubits pro Gerät |

## Validierung (synthetische Daten)

DFA-Schätzer bei n = 365: Bias < 0.03, σ ≈ 0.05 – ausreichend für Tageswerte über ein Jahr.

Selbsttest mit `make_demo_data.py` (24 Qubits, 400 Tage) – die eingebaute Wahrheit wird gefunden:

| Kennzahl | Wahrheit | α ohne Sprünge | Gedächtnis signif. | H(t) variabel signif. |
|---|---|---|---|---|
| readout_error | weiß (Kontrolle) | 0.53 | 0 % | 0 % |
| t1 | H = 0.75 + 2 Sprünge | 0.73 | 100 % | 0 % |
| t2 | H = 0.70 + Lücken | 0.68 | 92 % | 0 % |
| sx_error | H: 0.55 → 0.90 | 0.74 | 100 % | 71 % |

## Grenzen

- Tageswerte sind selbst Schätzungen mit Messrauschen → drückt α Richtung 0.5 (konservativ).
- Tagesauflösung sieht nur Korrelationen auf Skalen von Tagen bis Monaten; die für
  Dynamical Decoupling relevanten Skalen (µs–s) brauchen hochaufgelöste Messungen.
  Stufe 1 prüft also die *Existenz* von Langzeitgedächtnis, nicht direkt die DD-Skala.
- `fetch_ibm_history.py` ist noch nicht gegen die echte IBM-API getestet.
