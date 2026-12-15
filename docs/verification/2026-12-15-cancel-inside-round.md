# Cancellation inside a round

2026-12-15, issue [#5](https://github.com/abhishekkundu25/turbowl/issues/5).
Apple M6, 12 cores, 32 GiB, macOS 27.2.1, Rust 1.99.0. Release builds
with the repository's fat LTO. The baseline is `main` at `50ece4e`.

## Stop points

- The transitive closure checks each strongly connected component before
  computing what it reaches. For a cycle it also checks each source node,
  since one component can contain the whole graph.
- A merge join checks each group, including the pass that estimates the
  number of derivations. Within one large product it checks every block
  of at most 65,536 pairs. A split uses the same limit on input items,
  even on one thread. A split by key finishes the key at the cut.
- The store checks between rule families and before applying their output.
  A step checks between building indexes, rewriting, sorting and advancing
  tables. An individual sort, merge or index build can still delay a stop.
- Diagnostics check in batches of 4,096 findings, including inside one
  finding's expansion over equality classes. The run checks once more
  before it publishes the result.

A plain handle reads one relaxed atomic at a check. The test counter is
now a `with_check` function. To keep that function on the calling thread,
a run with a function executes its rules on that thread. Large sorts and
merges can still use workers. A plain handle keeps parallel rule evaluation.

## Cancellation and the next run

The public test `a_cancel_during_transitive_closure_stops_within_50_ms`
failed on the unchanged engine before the fix. All five trials exceeded
50 ms. The median was 367 ms (353–392 ms).

After the fix I alternated the same test on main and the branch seven
times. The one-minute load average was 12.80–13.74. Both sides load
8,000 `owl:TransitiveProperty` links before timing. A second thread
sleeps 25 ms, then timestamps the trip. The test measures until the call
returns `Cancelled`, including disposal of the partial result.

| Delay after the trip | Median | Range | Passed |
|---|---:|---:|---:|
| Main | 325.238 ms | 320.526–333.755 ms | 0/7 |
| Branch | 20.541 µs | 8.792–30.958 µs | 7/7 |
| Branch, deadline at 25 ms | 13.125 µs | 4.916–17.083 µs | 7/7 |

The deadline row measures the time past the deadline. Main already
fails the first assertion, before that case. The load and times are in
[latency.csv](data/2026-12-15-cancel-inside-round/latency.csv).

On the 700-link `rdfs:subClassOf` chain with 100 members at the start,
the deadline was a tenth of a fresh run. On the branch seven runs
stopped in 22.34 ms (21.48–22.93 ms) against full runs of 223.29 ms
(214.74–229.25 ms). Every retry matched a fresh summary, every triple
and all diagnostics.

A separate [test](data/2026-12-15-cancel-inside-round/retry.rs) keeps
two complete 8,000-link closures in memory so the routine suite need
not. After a deadline the reads were empty and the explainer returned
`NotReasoned`. The next run matched a fresh run on all 32,004,003
triples, the summary and the empty diagnostics. Its profile shows
31,988,001 new pairs after round four, which took 180 ms in that run.
Checking only before round five would also wait for the step that sorts
and indexes those pairs. These are cooperative checks. The latency test
covers that derivation, not an arbitrary point inside a sort or the
construction of a dense graph.

```sh
cargo build --release --locked
rustc --edition=2024 --test -C opt-level=3 -C lto=fat -C codegen-units=1 \
  -L dependency=target/release/deps --extern turbowl=target/release/libturbowl.rlib \
  docs/verification/data/2026-12-15-cancel-inside-round/retry.rs -o target/retry
timeout 120 target/retry --nocapture
```

## Correctness

- Release build, formatting, workspace and core/CLI Clippy with warnings
  denied, and the WebAssembly build passed.
- 452 library package tests including doctests, 35 CLI tests and 815 Python
  tests passed. RDFLib warned six times about the invalid boolean `yes`.
- All ten chaos tests passed. Of 1,000 generated iterations (400 full,
  400 incremental and 200 removal), 995 fit the reference evaluator.
  The six shards recorded 825 cancellations and checked 13,015 proofs.
- The standard oracle suite passed (60 tests, missing tools treated as
  errors). The generated reference test compared 149 of 150 default
  and 145 of 150 complete inputs with Nemo. The rest exceeded the
  reference evaluator's limit.
- The slow tier passed all five Brick cases and all 108 building models,
  in both configurations. To stay within 120 seconds per process I
  split the building test by input filename in a temporary test binary.
  Each invocation called the original `support::data::check` with
  `ORACLE_SLOW=1`. The reports cover every fetched building once.

## Reasoning and memory

**Within the spread of main — to confirm on a quiet machine.** The
maintainer requested indicative measurements under load. No other build
or test in this worktree ran beside the benchmark.

The scenarios and repetitions follow the cancellation ticket 04. For
each scenario, configuration and thread mode, alternate one invocation
of main and one of the branch. Use `turbowl-bench --engines turbowl
--runs 1 --threads one --only <scenario> --json <file>`, adding
`--complete` for complete and using `--threads all` for all cores.
The bench measures ordinary `reason()` without a handle. Each side
runs five times on one thread and ten times on all cores. Each row
shows the median (minimum–maximum) of reasoning time in milliseconds
and of lifetime peak physical footprint in MiB. The samples include
the closure count checked against the count from reading the triples.

The one-minute load average before and after each invocation ranged
from 4.30 to 12.80. All 120 pairs agreed on the number of triples.
See [the individual runs](data/2026-12-15-cancel-inside-round/paired.csv)
for the load on each side, loading times, counts and peaks.

| Switches | Threads | Scenario | Main ms | Branch ms | Main MiB | Branch MiB |
|---|---|---|---:|---:|---:|---:|
| default | one | brick-small1 | 2.35 (2.34–4.81) | 2.52 (2.35–3.25) | 5.80 (5.72–6.05) | 5.78 (5.77–5.80) |
| default | one | brick-soda-hall | 4.70 (4.64–5.10) | 4.80 (4.61–4.97) | 6.81 (6.75–6.86) | 6.83 (6.75–6.84) |
| default | one | lubm-1 | 6.17 (6.03–6.33) | 6.23 (6.03–6.31) | 25.33 (25.28–25.38) | 25.34 (25.33–25.34) |
| default | one | lubm-50 | 411.13 (408.53–413.88) | 408.80 (406.91–413.96) | 459.45 (459.44–459.47) | 459.45 (459.42–461.00) |
| default | all | brick-small1 | 2.45 (2.30–2.67) | 2.34 (2.29–2.56) | 5.78 (5.70–5.83) | 5.77 (5.70–5.80) |
| default | all | brick-soda-hall | 4.76 (4.62–5.76) | 4.68 (4.65–4.99) | 6.79 (6.72–6.88) | 6.84 (6.72–6.88) |
| default | all | lubm-1 | 6.01 (5.68–6.28) | 5.72 (5.51–6.91) | 34.85 (32.55–35.30) | 33.73 (32.53–34.89) |
| default | all | lubm-50 | 108.78 (102.74–114.72) | 108.04 (104.63–120.00) | 518.89 (517.36–523.55) | 519.27 (516.75–524.70) |
| complete | one | brick-small1 | 6.24 (5.98–6.31) | 6.00 (5.94–6.45) | 6.95 (6.94–7.02) | 6.95 (6.91–7.03) |
| complete | one | brick-soda-hall | 11.28 (11.07–11.64) | 11.28 (11.10–13.04) | 10.50 (10.48–10.56) | 10.50 (10.42–10.55) |
| complete | one | lubm-1 | 30.14 (29.91–31.04) | 30.63 (29.77–30.86) | 37.84 (37.83–37.88) | 37.91 (37.86–37.92) |
| complete | one | lubm-50 | 2189.63 (2179.45–2210.11) | 2186.78 (2178.16–2206.60) | 945.13 (862.80–945.19) | 945.20 (945.17–945.25) |
| complete | all | brick-small1 | 6.05 (5.97–6.81) | 6.04 (5.94–7.93) | 6.95 (6.92–7.02) | 6.97 (6.94–7.02) |
| complete | all | brick-soda-hall | 9.19 (8.72–10.96) | 9.08 (8.57–11.11) | 14.38 (13.23–14.73) | 14.11 (13.70–14.34) |
| complete | all | lubm-1 | 18.37 (16.75–19.94) | 18.75 (17.03–19.35) | 50.83 (49.19–53.11) | 48.57 (47.16–51.08) |
| complete | all | lubm-50 | 960.94 (944.83–1066.93) | 972.57 (948.24–1067.57) | 1549.59 (1548.08–1553.02) | 1549.19 (1546.27–1550.83) |

Both builds reported the same round count and the same bytes held at
the end of each scenario. Peak memory includes temporary allocations.
In particular, complete LUBM-50 on one thread had two low main peaks
near 863 MiB. Its other three main peaks and all five branch peaks were
near 945 MiB. Both builds held 483,248,492 bytes after each of these
runs. The cause of the two lower peaks is unknown.
