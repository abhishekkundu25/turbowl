# Cancellation inside a round

2026-12-15, issue [#5](https://github.com/abhishekkundu25/turbowl/issues/5).
Apple M6, 12 cores, 32 GiB, macOS 27.2.1, Rust 1.99.0, release builds
with fat LTO. The original baseline is `main` at `50ece4e`. The review
baseline is `df293901`, the first implementation of this change.
The revised code is `5af7c0a`. All full-run comparisons are indicative.

The [second review](2026-12-15-cancel-from-rayon.md) covers a caller
inside Rayon, the revised sort threshold and all three handle modes.

## What changed after review

The first implementation kept a callback on its caller by turning off
parallel rules and table jobs. The test for parallel execution failed
at `round.is_parallel()`. With 200,000 subjects of a functional property
on one thread it called the function 200,070 times. A 20 ms deadline
on one individual with 10,000 values and maximum cardinality one
returned 183 ms late. These are individual failing release tests. The
tables below give repeated measurements.

- Worker selection now depends on the configured threads and the amount
  of work. While waiting for parallel jobs the caller polls its function
  every 2 ms. The workers read the shared flag. No timer thread is needed.
  A plain handle reads one relaxed atomic per check. The chaos counter
  counts outer checks on the caller, independent of scheduling.
- A join accounts for key comparisons, including gallops, and the size
  of each matched product. It checks at the next key after 65,536 units
  of work. A larger product checks in blocks of at most 65,536 pairs.
  A split uses at most that many input items, extended to the end of a
  run when equal keys must stay together.
- Graph setup now collects distinct nodes and builds adjacency lists
  directly from the disjoint input tiers. The graph walks, including
  Tarjan's search and popping a component, check in blocks of 4,096
  iterations. Reachability also checks each component and each source
  of a cycle. A closure emits each missing pair exactly once. If the
  next step adds exactly that many distinct pairs and no id moved,
  nothing else extended that closure. The next round skips it. The test
  also adds an outside edge in the same step and another on a later run.
- Table jobs check each phase on each table. At 2,097,152 items, large
  cancellable sorts use runs of at most 262,144 items (2 MiB of pairs).
  Merging, filtering, rewriting and canonicalisation check within the
  table. This also covers the object index and the final move to stable
  storage.
- Nested rule loops use a local counter across their work. These include
  keys, cardinalities, restrictions, symmetry, lists, property chains,
  schema rules and consistency checks. Fine checks read the flag every
  4,096 iterations and sample a caller function once in 32 checks.
  Expensive blocks such as sort runs get their own check. Diagnostics
  check every 4,096 findings, including within one expansion. The final
  counts after a merge and the recording of changes also check.
- The checks are cooperative. A single allocation, a sort run or a
  library operation already in progress can delay a stop. Loops over
  fixed rule alternatives are bounded by the rule program. The number
  of stable tiers grows logarithmically. The work over pairs inside
  those tiers is the part that needs checks.

## Cancellation and retry

The original [seven alternating runs](data/2026-12-15-cancel-inside-round/latency.csv)
at a 25 ms trip on the 8,000-link transitive chain gave 325.24 ms
(320.53–333.75) on main and 20.54 µs (8.79–30.96) on `df293901`.
The one-minute load average was 12.80–13.74. That early trip missed
the later index build and the redundant closure.

Five pairs per row, `df293901` then this revision, on the same Mac.
The one-minute load average at launch was 5.61–6.20. The clock starts
after loading. An external trip measures from the actual call to
`cancel()`, a deadline from the requested instant. Delays include
discarding partial results. Times are in ms, median (minimum–maximum).
A run that finished before a trip does not contribute a latency sample.
[Samples](data/2026-12-15-cancel-inside-round/offsets.csv).

| Input | Offset ms | Threads | Trip | Review baseline ms | Revision ms | Revision stops |
|---|---:|---|---|---:|---:|---:|
| chain | 25 | all | cancel | 0.018 (0.011–0.027) | 0.008 (0.007–0.013) | 5/5 |
| chain | 300 | all | deadline | 44.161 (38.521–50.717) | 3.444 (1.199–6.762) | 5/5 |
| chain | 600 | one | cancel | 456.314 (5.436–456.827) | 0.051 (0.043–1.472) | 5/5 |
| chain | 900 | one | deadline | 171.177 (162.472–179.956) | 1.536 (0.300–2.635) | 5/5 |
| chain | 600 | all | deadline | 994.164 (966.309–1012.828) | 7.553 (6.429–14.823) | 5/5 |
| chain | 900 | all | deadline | 679.494 (666.123–707.494) | finished | 0/5 |
| max | 20 | one | deadline | 169.730 (167.051–174.333) | 0.219 (0.100–0.252) | 5/5 |

At 900 ms with all cores, all five revised runs had already finished.
They took 736.64 ms (732.88–774.55). Of the 25 chain stops measured on
this revision, the longest took 14.823 ms. Offsets sample a
running clock. Their alignment with a particular step depends on machine
speed and scheduling. The cardinality case uses complete switches and
10,000 values on one individual.

The Cargo test in [cancel.rs](../../crates/turbowl/tests/cancel.rs)
checks four offsets, alternating an external trip and a deadline. Each
time, the cancelled run exposes no triples or diagnostics and cannot
explain a triple. The retry matches the summary, diagnostics and
byte-for-byte snapshot of a fresh run, including both indexes of the
32,004,003-triple closure. The smaller cases sweep every caller check on
acyclic and cyclic chains, a 260 × 260 join through a single class,
a 65,537-row domain split and a finding expanded over an 80-member
equality class. The engine tests also exercise a callback on the caller
while two workers are busy.

## Verification

- The locked release build, formatting, workspace Clippy with warnings
  denied and the WebAssembly check passed.
- All 460 core package tests passed across 379 unit tests, 74 integration
  tests and seven doctests. The generated parser comparison timed out
  with other jobs and passed alone. The parsing and parallel-threshold timings
  failed during concurrent work and passed separately. A proof-search
  timing test took 11.48 ms against 10 ms under load and passed on the
  serial rerun of the 19 cancellation tests. The change-recording test
  now compares schedule-independent counts. It separately verifies that
  callbacks ran only on the caller. The old assertion saw 31 calls while
  tracking and 32 without tracking because the waits differed.
- All 35 CLI tests and 815 Python tests passed. RDFLib issued six
  warnings about an invalid boolean.
- All ten chaos tests passed. The six shards ran 400 full, 400
  incremental and 200 removal iterations. Of these, 995 fit the
  reference evaluator. They recorded 651 cancelled runs and checked
  13,015 proofs. The parallel twin forces a parallel round even on tiny
  inputs. The cancellation point is drawn below 16 or 128 outer checks.
- All 60 standard oracle tests passed with missing tools treated as
  errors. The generated comparison matched Nemo on 149 of 150 default
  and 145 of 150 complete inputs. The remainder exceeded the reference
  limit. The generated comparison and Soda Hall hit the 120 s timeout
  during earlier concurrent work. Both passed when rerun separately.
- The slow tier covered five Brick cases and all 108 building models
  in both configurations. Each invocation used `ORACLE_SLOW=1` and
  `timeout 120`. For the building models a temporary harness ran the
  original `support::data::check` for one filename per process.

## Keeping large merges parallel

The [first rerun](data/2026-12-15-cancel-inside-round/initial-callback.csv)
on `c167d6b` exposed a separate cost on LUBM-50. With all cores and
default switches, the median over five pairs was 121.46 ms
(115.55–137.62) on main and 150.32 ms (147.11–155.06) on that branch.
The one-minute load average was 4.90–7.80. The branch ran the round in
parallel but merged and filtered large tables on a single worker. The
final revision uses the parallel merge and filter for those tables too.
Sorted runs that do not overlap only need a copy. The tests compare
merges and filters with and without a handle against the same set
operations. The [first offset samples](data/2026-12-15-cancel-inside-round/initial-offsets.csv)
also predate this last change.

## Callback cost

Five pairs per row, main then branch, alternating processes. The one-minute
load average before and after each invocation was 5.24–8.19. No
test or build in this worktree ran beside the measurements. The harness
loaded the benchmark ontology and generated LUBM data with `load_file`
before starting the timer. It timed only `reason_cancellable` with
a function that increments a relaxed atomic counter and compares
`Instant::now()` with a 60-second deadline. The functional property case
used 200,000 subjects with the same object. Each pair agreed on base,
inferred, diagnostics and round counts. Times in ms and calls are medians
(minimum–maximum). [Samples](data/2026-12-15-cancel-inside-round/callback.csv).

| Input | Switches | Threads | Main ms | Branch ms | Main calls | Branch calls |
|---|---|---|---:|---:|---:|---:|
| Functional | default | one | 1.27 (1.11–1.89) | 1.53 (1.25–1.57) | 4 (4–4) | 37 (37–37) |
| LUBM-10 | default | all | 26.04 (23.79–27.87) | 24.74 (23.87–28.14) | 7 (7–7) | 46 (46–49) |
| LUBM-10 | default | one | 77.98 (74.59–81.06) | 78.26 (77.68–79.22) | 7 (7–7) | 192 (192–192) |
| LUBM-10 | complete | all | 173.35 (169.53–174.74) | 177.26 (175.02–180.10) | 7 (7–7) | 147 (147–148) |
| LUBM-10 | complete | one | 394.84 (391.93–399.46) | 398.00 (395.48–401.39) | 7 (7–7) | 646 (646–646) |
| LUBM-50 | default | all | 107.34 (105.84–111.74) | 117.09 (115.26–118.02) | 7 (7–7) | 76 (73–77) |
| LUBM-50 | default | one | 436.45 (427.34–457.43) | 416.40 (410.29–419.76) | 7 (7–7) | 1485 (1485–1485) |
| LUBM-50 | complete | all | 1014.74 (997.00–1027.03) | 1027.40 (1025.20–1055.81) | 7 (7–7) | 563 (559–569) |
| LUBM-50 | complete | one | 2314.56 (2293.27–2366.09) | 2328.02 (2300.55–2379.27) | 7 (7–7) | 5241 (5241–5241) |

On all cores with the default switches, LUBM-50 took 9.1% more time
at the median (117.09 / 107.34). With complete switches the gap was
1.2% (1,027.40 / 1,014.74). For LUBM-10 complete and LUBM-50 default
on all cores, every branch time was above the main range. The callback
count on one thread depends on the work done. On all cores it also
depends on how long the caller waits. The functional property case went
from 200,070 calls on the reviewed code to 37 on this revision.

## Reasoning without a handle

The cancellation ticket scenarios use `turbowl-bench` with
`--engines turbowl --runs 1 --only <scenario> --threads one` or `all`,
with `--complete` for complete. Each pair runs main then this revision in separate
processes. Five pairs for one thread and ten for all cores. One-minute
load average 3.38–5.66 before and after each run. The [samples](data/2026-12-15-cancel-inside-round/no-handle.csv)
include peak physical footprint and closure counts. Each pair agreed on
closure size. Times and peaks are medians (minimum–maximum).

| Input | Switches | Threads | Main ms | Branch ms | Main MiB | Branch MiB |
|---|---|---|---:|---:|---:|---:|
| brick-small1 | default | one | 2.72 (2.63–2.91) | 2.61 (2.39–3.43) | 5.77 (5.77–5.84) | 5.83 (5.80–5.88) |
| brick-soda-hall | default | one | 4.97 (4.90–8.46) | 5.32 (5.15–5.65) | 6.83 (6.77–6.84) | 6.80 (6.75–6.80) |
| lubm-1 | default | one | 6.66 (6.57–6.79) | 6.79 (6.67–7.29) | 25.34 (25.30–25.36) | 25.42 (25.39–25.44) |
| lubm-50 | default | one | 449.77 (440.75–455.82) | 436.91 (435.31–449.73) | 459.44 (459.44–460.99) | 455.05 (455.03–455.13) |
| brick-small1 | default | all | 2.44 (2.32–2.69) | 2.58 (2.33–2.80) | 5.77 (5.70–5.84) | 5.81 (5.78–5.83) |
| brick-soda-hall | default | all | 4.88 (4.70–6.18) | 5.09 (4.74–5.53) | 6.78 (6.70–6.86) | 6.80 (6.75–6.88) |
| lubm-1 | default | all | 6.00 (5.76–7.22) | 6.05 (5.87–7.41) | 34.45 (32.05–35.20) | 34.13 (32.66–35.58) |
| lubm-50 | default | all | 107.88 (104.92–110.71) | 109.31 (104.05–124.32) | 519.16 (515.74–523.44) | 521.77 (517.88–526.16) |
| brick-small1 | complete | one | 6.46 (6.05–7.39) | 6.78 (6.27–8.33) | 6.98 (6.94–7.00) | 7.02 (6.98–7.03) |
| brick-soda-hall | complete | one | 12.54 (12.02–13.05) | 12.79 (12.07–13.89) | 10.56 (10.52–10.58) | 10.52 (10.48–10.55) |
| lubm-1 | complete | one | 34.30 (33.22–35.50) | 33.48 (32.66–38.68) | 37.86 (37.86–37.88) | 37.86 (37.84–37.89) |
| lubm-50 | complete | one | 2399.54 (2367.08–2411.76) | 2396.14 (2322.62–2500.66) | 945.19 (945.13–945.20) | 947.88 (947.86–948.02) |
| brick-small1 | complete | all | 6.42 (6.09–7.02) | 6.62 (6.31–7.43) | 6.95 (6.92–7.02) | 7.02 (6.92–7.06) |
| brick-soda-hall | complete | all | 9.39 (8.70–10.81) | 9.82 (9.34–10.68) | 14.10 (13.38–14.52) | 14.36 (13.86–14.58) |
| lubm-1 | complete | all | 18.89 (18.00–21.02) | 18.77 (17.93–20.43) | 50.29 (47.33–52.50) | 50.43 (48.86–53.27) |
| lubm-50 | complete | all | 1065.00 (1030.21–1247.28) | 1057.43 (1027.94–1111.78) | 1550.47 (1547.70–1553.39) | 1545.35 (1541.61–1559.19) |

All 120 pairs agreed on closure size. Without a handle the LUBM-50
default median on all cores was 109.31 ms against 107.88 ms on main.
With complete switches it was 1,057.43 ms against 1,065.00 ms. These
measurements used the benchmark runner. The separate callback harness
used different processes and a different load.

## Original benchmark without a handle

The [original samples](data/2026-12-15-cancel-inside-round/paired.csv)
compare `reason()` on main and `df293901`. They cover the four cancellation
ticket scenarios, default and complete, five alternating pairs on one
thread and ten on all cores. The one-minute load average was 4.30–12.80.
All 120 pairs agreed on closure size. Those measurements predate the
review fixes and do not measure callback overhead.

## Open for the maintainer

**Within the spread of main — to confirm on a quiet machine.** Repeat
the paired runs below load average 1 before drawing a conclusion about
normal-run cost. The measurements above were authorised under load.
See the [remaining rule loops](2026-12-15-cancel-from-rayon.md#open-for-the-maintainer)
from the second review.
