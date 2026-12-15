# Cancellation from Rayon and the cost of a handle

2026-12-15, [issue #5](https://github.com/abhishekkundu25/turbowl/issues/5).
This updates the [first measurements](2026-12-15-cancel-inside-round.md).
Main is `50ece4e`, the second review baseline is `e660e951` and the
revised code is `3a05498`. Apple M6, 12 cores, 32 GiB, macOS 27.2.1,
Rust 1.99.0. Locked release builds with fat LTO. No build or other test
in this worktree ran beside the measurements. The maintainer authorised
indicative comparisons under load. All loads below are one-minute
averages, sampled before and after each process.

## Reproducing the sort cost

[Five alternating pairs](data/2026-12-15-cancel-from-rayon/before.csv)
per row at load 6.85–9.23. Times in ms and calls are medians
(minimum–maximum). The same harness produced both full-run tables.

| Input | Switches | Threads | Handle | Main ms | Branch ms | Change | Branch calls |
|---|---|---|---|---:|---:|---:|---:|
| LUBM-50 | default | all | none | 114.64 (109.36–116.67) | 115.31 (110.79–129.55) | +0.6% | – |
| LUBM-50 | default | all | plain | 113.96 (108.70–123.33) | 125.38 (124.24–129.16) | +10.0% | – |
| LUBM-50 | default | all | callback | 111.17 (108.76–113.93) | 125.53 (120.44–132.27) | +12.9% | 73 (71–74) |

The first comparison without a handle missed the regression. Both
handles took a different sort path at 2,097,152 items. Every plain
handle and callback time was above its main range. In a separate
profile on this Mac, step 3 took 13.94 ms without a handle, 18.93 ms
with a plain handle and 21.99 ms with a callback. On the revised code
the same step took 11.82, 12.28 and 11.47 ms respectively. Those are
individual runs for locating the cost. The sessions had different
loads, so compare the three modes within each session. [Step times](data/2026-12-15-cancel-from-rayon/steps.csv)
give wall time and the sums of per-table times. Parallel table times
can overlap.

Rayon now sorts a batch directly below 1,048,576 items per worker,
with a minimum threshold of 2,097,152 and a maximum of 8,388,608.
The upper bound is 64 MiB of pairs. This keeps the usual parallel
sort on the 2–4 million items seen here and retains interruptible
262,144-item runs for the 32 million pairs of the chain. One-thread
sorting and the graph walks retain the old threshold. The table,
its flipped index, the variable and rule sorts share the decision.

## Deadlines on Rayon workers

The [integration test](../../crates/turbowl/tests/cancel.rs) first
failed on `e660e951`, 609.19 ms after the 300 ms deadline. Its
`rayon::join` caller yielded to the very work it had to poll.
Waiting without yielding can also stall if every worker in the
caller's pool is waiting.

For a parallel step with a callback, a Rayon caller now gives the
work to a separate shared pool with Rayon's default settings. This
pool starts on first use and can retain an additional pool of
threads for the process. An explicitly selected private pool still
runs its own work. Outside Rayon the caller uses the usual global
pool. In each case the caller polls on a 2 ms receive timeout, and
the workers see only the flag. A disconnected channel leaves the
scope so Rayon propagates the original panic. The earlier code also
panicked on the receiver when the worker unwound.

[Five alternating pairs](data/2026-12-15-cancel-from-rayon/rayon.csv) at load 6.10–6.37.
Each test process first enters `rayon::join`. The revised test also
runs inside a two-thread pool's `install`. The old test stops at the
first failed assertion. Delay in ms after the 300 ms deadline on
8,000 links, median (minimum–maximum).

| Caller | Review baseline ms | Revised ms |
|---|---:|---:|
| `rayon::join` | 304.377 (299.093–328.471) | 3.099 (1.239–6.319) |
| Two-thread pool | not reached | 5.206 (2.238–5.307) |

## Cancellation on 8,000 transitive links

[Five runs per cell](data/2026-12-15-cancel-from-rayon/chain.csv)
at load 5.93–11.29. An external trip and a callback deadline
alternate at each offset. Timers start after loading. Delay in ms
includes discarding the partial result, measured from `cancel()` or
the requested instant. Offsets are wall times, so the exact phase
can vary. The stop columns count only runs still active at the
request. A completed run must have all 32,004,003 triples.

| Threads | Offset ms | External ms | Stops | Deadline ms | Stops |
|---|---:|---:|---:|---:|---:|
| all | 25 | 0.008 (0.006–0.011) | 5/5 | 0.022 (0.013–0.223) | 5/5 |
| all | 300 | 3.098 (1.743–3.772) | 5/5 | 4.204 (1.506–5.902) | 5/5 |
| all | 600 | 1.206 (0.316–2.600) | 5/5 | 4.473 (1.259–13.870) | 5/5 |
| all | 900 | finished | 0/5 | finished | 0/5 |
| one | 25 | 0.009 (0.007–0.011) | 5/5 | 0.144 (0.009–0.205) | 5/5 |
| one | 300 | 1.445 (0.272–1.648) | 5/5 | 2.091 (0.368–2.410) | 5/5 |
| one | 600 | 1.710 (1.255–1.995) | 5/5 | 3.007 (1.679–3.094) | 5/5 |
| one | 900 | 0.694 (0.170–2.662) | 5/5 | 1.876 (0.628–2.676) | 5/5 |

70 requests arrived during a run. The longest delay was 13.870 ms.
At 900 ms on all cores, 10 runs had finished in 706.86 (694.43–719.60) ms.

## Full runs on main and the revised code

[Alternating main and branch pairs](data/2026-12-15-cancel-from-rayon/runs.csv)
at load 2.40–9.59. Five pairs per row, except for LUBM-50 default
on all cores. There the gap on a plain handle after five pairs was
1.3%, near the variation between runs. We added ten pairs per mode
for that input and report all fifteen. The raw data keeps the original
five pairs first. Each pair starts one main process, then one branch
process. The harness cycles through all three modes for each pair
number. Each process calls `load_file` on the university ontology
and generated Turtle file before timing only reasoning. The modes
are `reason()`, `reason_cancellable(&Cancel::new())` and
`reason_cancellable` with a `Cancel::with_check` function that counts
calls with a relaxed atomic and compares the clock to a 60 s deadline.
Main made seven calls for each callback run. Every pair matched on
base and inferred triples, diagnostics and rounds. Times in ms and
callback counts are medians (minimum–maximum). Change is the ratio
of medians minus one.

| Input | Switches | Threads | Handle | Main ms | Branch ms | Change | Branch calls |
|---|---|---|---|---:|---:|---:|---:|
| LUBM-50 | default | all | none | 96.96 (95.02–99.42) | 96.30 (95.24–109.84) | -0.7% | – |
| LUBM-50 | default | all | plain | 96.51 (95.25–97.91) | 97.04 (95.55–104.18) | +0.5% | – |
| LUBM-50 | default | all | callback | 97.29 (95.91–104.43) | 98.76 (97.23–108.15) | +1.5% | 68 (63–72) |
| LUBM-50 | default | one | none | 396.58 (392.52–402.56) | 394.46 (391.67–398.48) | -0.5% | – |
| LUBM-50 | default | one | plain | 392.21 (389.24–399.56) | 378.87 (372.72–380.30) | -3.4% | – |
| LUBM-50 | default | one | callback | 394.99 (391.69–400.45) | 376.07 (374.06–381.67) | -4.8% | 1485 (1485–1485) |
| LUBM-50 | complete | all | none | 903.97 (898.71–953.87) | 910.85 (901.40–931.06) | +0.8% | – |
| LUBM-50 | complete | all | plain | 910.25 (902.31–915.27) | 914.07 (906.55–917.01) | +0.4% | – |
| LUBM-50 | complete | all | callback | 913.84 (899.89–995.40) | 911.64 (906.10–1092.82) | -0.2% | 518 (517–582) |
| LUBM-50 | complete | one | none | 2098.98 (2085.34–2130.67) | 2097.94 (2081.22–2116.17) | 0.0% | – |
| LUBM-50 | complete | one | plain | 2094.88 (2085.77–2112.73) | 2093.16 (2086.95–2098.20) | -0.1% | – |
| LUBM-50 | complete | one | callback | 2100.28 (2085.58–2101.90) | 2092.62 (2086.07–2102.36) | -0.4% | 5242 (5242–5242) |
| LUBM-10 | default | all | none | 22.98 (22.57–25.13) | 23.53 (22.83–23.91) | +2.4% | – |
| LUBM-10 | default | all | plain | 23.22 (22.55–24.02) | 23.10 (22.59–24.30) | -0.5% | – |
| LUBM-10 | default | all | callback | 23.50 (22.50–24.96) | 23.65 (23.00–24.27) | +0.7% | 46 (46–47) |
| LUBM-10 | default | one | none | 70.13 (69.41–70.28) | 69.69 (69.52–69.86) | -0.6% | – |
| LUBM-10 | default | one | plain | 69.66 (69.49–71.24) | 70.62 (70.28–70.98) | +1.4% | – |
| LUBM-10 | default | one | callback | 70.15 (69.58–70.38) | 70.18 (69.89–70.84) | 0.0% | 192 (192–192) |
| LUBM-10 | complete | all | none | 159.37 (156.55–160.24) | 157.61 (157.28–158.24) | -1.1% | – |
| LUBM-10 | complete | all | plain | 158.27 (157.31–159.89) | 158.30 (157.16–165.80) | 0.0% | – |
| LUBM-10 | complete | all | callback | 158.39 (157.24–161.59) | 158.16 (155.17–159.71) | -0.1% | 139 (137–142) |
| LUBM-10 | complete | one | none | 363.01 (360.30–364.95) | 362.99 (361.85–364.21) | 0.0% | – |
| LUBM-10 | complete | one | plain | 364.22 (362.38–366.81) | 364.69 (362.74–366.08) | +0.1% | – |
| LUBM-10 | complete | one | callback | 363.68 (361.65–365.42) | 363.09 (361.78–366.45) | -0.2% | 646 (646–646) |

On LUBM-50 default with all cores, the gap for a plain handle went
from +10.0% to +0.5% and the gap for a callback from +12.9% to +1.5%.
Each percentage compares the median to the main median in its own
session. The old gaps exceeded the variation in those runs. The
revised samples overlap main. Some individual runs still took longer
than the slowest main run. All 150 pairs matched on the four counts.
The measurements under load cannot establish a quiet-machine result.

## Verification

- Locked release build, formatting, workspace Clippy with warnings
  denied and the WebAssembly check passed. Each test process ran
  under `timeout 120`.
- All 462 core package tests passed, including 380 unit tests, 75
  integration tests and seven doctests. The 20 cancellation tests
  include the four chain offsets with exact retries and the new
  Rayon test. All 35 CLI tests and 815 Python tests passed. RDFLib
  issued six warnings about an invalid boolean.
- All ten chaos tests passed. Of the 1,000 inputs, 995 fit the
  reference evaluator. They covered 651 cancellations and 13,015
  proofs.
- All 60 standard oracle tests passed. The generated comparison
  matched Nemo on 149 of 150 default and 145 of 150 complete inputs.
  The other six were beyond the reference limit. The slow tier passed
  all five Brick cases and all 108 building models. The building
  harness called the original check once per model in separate
  processes, as in the first verification.

## Open for the maintainer

- **Within the spread of main — to confirm on a quiet machine.**
  Repeat the three modes below load average 1.
- The non-default rule loops for equal literal values without equality
  rewriting, equivalent classes and same-as merges still lack inner
  checks. See [literal values](../../crates/turbowl/src/rules/literal_values.rs#L117),
  [classes](../../crates/turbowl/src/rules/class.rs#L130) and
  [equality](../../crates/turbowl/src/rules/equality.rs#L65).
