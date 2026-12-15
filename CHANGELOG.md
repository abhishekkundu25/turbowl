# Changelog

## Unreleased

### Changed

- **Cancellation can stop a run inside a round.** A run checks its
  handle during transitive closure and joins, between chunks of work
  and step phases, inside large sorts and while expanding diagnostics.
  A deadline given through `Cancel::with_check` keeps the configured
  thread count. A caller on a Rayon worker can still check its deadline
  during parallel work. A table already closed by the last round is skipped
  when no other rule added a new pair and no ids moved. As before, a
  cancelled run keeps the base and the next run starts from it
  ([#5](https://github.com/abhishekkundu25/turbowl/issues/5)).

## 0.2.4 — 2026-12-06

### Changed

- **A removal repairs the closure instead of reasoning again.** After
  `Reasoner::remove`, or a `set_base` that only removes, the next run
  overdeletes what the removed triples may have supported, puts back
  what a rule still derives from what is left, and lets the forward
  rounds derive the rest. The closure, the diagnostics and the proofs
  are those of a full run. The full run is taken at once, as before,
  with the switches `trivial` or `literal-values`, beside any
  `owl:sameAs` class, with findings in the closure, after a removal and
  an addition before one run, or when the repair's budget cannot hold
  its fixed work and the batch. The budget is a fortieth of the
  closure's RDF triples, or of four times its inferred triples when that
  is fewer but no fewer than an eighth of its RDF triples; a closure where
  that count is under 51,200 (an editor's document, Brick with a building
  model, a store of fewer than 409,600 mostly base triples) runs every
  removal in full at once, as on 0.2.3. A repair that spends its
  budget gives up before it changes anything, and the full run follows:
  about 5% later at most than without the repair on LUBM-1, LUBM-10,
  transitive chains, class hierarchies and stores of mostly base triples
  of 70,000 to 960,000 stored triples, and up to 12% on a chain beside
  tens of thousands of base triples that no rule reads (one thread, indicative,
  `docs/verification/2026-12-06-removals.md`). On LUBM-10, removing one
  base triple took 0.14 to 0.17 ms instead of a 73 ms full run, and
  undoing a trial (an insert, a run, then the same triple removed) took
  0.9 to 1.4 ms for two of three trial shapes; the third and batches of
  8 or more still run in full.
- **The changes of a repaired run are known.** `Reasoner::last_changes`
  after a repair gives the triples that left the closure and adds none;
  a removed assertion that stays entailed is no change.
- **Undoing a recent addition is constant-time** in the base and the
  store: neither is rewritten whole to drop a triple added since.

### Added

- **`Reasoner::deletion_profile`** (`profile::Deletion`, marked
  `#[non_exhaustive]`): for a run whose removals came after a run, what
  the repair did (overdeleted, put back, its budget and the steps spent)
  or why the run was a full one. All zero for a run that was a full one
  before the repair could be asked: removals and additions before one
  run, the first run, after a change of switches, or after loading a
  snapshot saved with removals pending.
  For the bench's removal-cost example. `Profile` keeps the fields of
  0.2.3.

Snapshots stay at format 2: a reasoner saved between a removal and its
run is saved as one whose full run is due.

## 0.2.3 — 2026-11-29

### Added

- **What a run changed in the closure.** `Reasoner::track_changes(true)`
  records, from the next run on, what each run changes; after a run,
  `Reasoner::last_changes()` gives the closure's triples it added and
  those it removed (`Changes::added`, `Changes::removed`, each sorted by
  term id, in the triples' written form), or `None` when they are not
  known and the closure must be read again. An embedder that holds the
  closure (a database's inferred layer) applies them instead of reading
  the whole closure after each run. After an incremental run they cost
  what changed; after a full run (a removal, a change of switches) they
  cost one pass over the stored pairs of the old and new closures,
  diffed predicate by predicate in term ids with no term decoded, and
  with `trivial` on a run also walks the eq-ref list. A tracked full run
  holds the old store until it ends, so tracking is off by default. They
  are not known after the first run, a cancelled run or a `clear`, after
  an incremental run that made two terms equal, after a full run whose
  `owl:sameAs` classes or their representatives differ from the run
  before's, and after the run that follows the first load (see Changed).
  A run with nothing to do gives empty changes: read them after every
  run. A cancellation that arrives while a tracked run records its
  changes cancels the run. For TurboKG; not in the CLI or Python.

### Changed

- **Inserted blank nodes keep their label until a document is loaded.**
  A reasoner that never loaded a document gives an inserted blank node
  back with exactly its label, also one shaped like a document node's:
  `_:b_1` comes back as `_:b_1`, not `_:b_1_0`, in `triples`,
  `inferred`, `last_changes`, explanations, snapshots and inside triple
  terms. A caller that stored `b_1_0` from 0.2.2 without loading a
  document now gets `b_1`. With documents the rule is as before; the
  first load (a failed one too) switches such labels to the `_0` form,
  and the run after it reports its changes unknown.

## 0.2.2 — 2026-11-10

### Fixed

- **Proofs through long lists.** A proof step that reads a list folds
  the list's cells into its premises. Each cell copied the premises of
  the whole tail, so a list of n members cost time and memory in n², and
  this ran after the search's last check of the cancel handle. With
  32,000 members, explaining a cax-adc diagnostic over
  `owl:AllDisjointClasses` took 17 s and 8.9 GB, and a cls-uni step over
  `owl:unionOf` 55 s, past any deadline. Each cell is now unfolded once:
  the same proofs take 0.09 s and 0.12 s and at most 140 MB, and every
  proof is as before. `Explainer::explain_cancellable` and
  `explain_diagnostic_cancellable` also check the handle while they
  build the proof.

## 0.2.1 — 2026-11-10

### Added

- **A cancel handle that trips itself.** `Cancel::with_check` takes a
  function, calls it at each of the handle's checks, and trips when it
  returns true; the handle then stays tripped and the function is not
  called again. It needs no second thread, so a deadline works in a
  browser: `Cancel::with_check(move || Instant::now() >= deadline)`. The
  caller supplies the clock. `cancel()` still trips such a handle, and
  clones share it.

## 0.2.0 — 2026-11-10

### Added

- **Every OWL 2 RL rule.** All 78 rules of OWL 2 Profiles §4.3, Tables 4
  to 9, where 0.1.0 had 39. New are prp-key, cls-maxc2, cls-maxqc3 and
  cls-maxqc4; the schema rules scm-eqc2, scm-spo, scm-eqp1/2, scm-dom1/2,
  scm-rng1/2, scm-hv, scm-svf1/2, scm-avf1/2, scm-int and scm-uni; eq-ref,
  scm-cls, scm-op, scm-dp, prp-ap, dt-type1 and dt-type2; dt-eq and
  dt-diff; cls-oo; and the checks cax-adc, cls-maxc1, cls-maxqc1/2,
  prp-adp, prp-npa1/2 and eq-diff1/2/3.
- **Switches.** Seven named groups of rules (`Switch`, `Switches`,
  `Reasoner::with_switches`, `set_switches`). `equality`,
  `property-chains` and `checks` are on by default; `identity`, `schema`,
  `trivial` and `literal-values` are off. `Switches::complete()` turns
  every switch on, which is the W3C rule set. The CLI has
  `--switch NAME=on|off`, `--complete` and `--switches`; Python has
  `Reasoner(switches={...}, complete=...)`.
- **The OWL 2 RL datatype map.** The 32 datatypes of OWL 2 Profiles
  §4.2.1, used by dt-not-type, dt-type1, dt-type2, dt-eq and dt-diff.
- **Explanations.** `Reasoner::explain` and `Reasoner::explain_diagnostic`
  say why a triple is in the closure or why a diagnostic was reported: a
  proof from base triples, one W3C rule per step, in the user's terms.
  `Reasoner::explainer` answers many questions over one closure, and
  `ExplainCache` keeps its indexes between calls. Nothing is recorded
  while reasoning. The CLI has `--explain` and `--explain-diagnostics`;
  Python has `Reasoner.explain`, `Reasoner.explain_diagnostic` and
  `Proof`. Asking after a change without reasoning again is
  `Error::NotReasoned`.
- **Cancellation.** `Cancel`, a handle any thread can trip, stops
  `Reasoner::reason_cancellable` before its next round and
  `Explainer::explain_cancellable` between its steps, with
  `Error::Cancelled`. A cancelled run keeps no partial result. Python has
  `turbowl.Cancel`, `cancel=`, `CancelledError`, and Ctrl+C.
- **Snapshots.** A reasoner's whole state in one versioned, checksummed
  file: `save_snapshot` (written atomically), `from_snapshot`, and
  `write_snapshot` and `from_snapshot_bytes` for WebAssembly. A damaged
  snapshot, or one of another format, is refused with `Error::Snapshot`.
  The CLI has `--save-snapshot` and `--load-snapshot`; Python has
  `save_snapshot`, `from_snapshot` and `SnapshotError`.
- **TurbOWL's own N-Triples and Turtle parsers**, ported from oxttl 0.2.5.
  They intern each term straight into its id and give the same triples,
  term ids and errors as Oxigraph's. N3 and RDF/XML use Oxigraph's.
- **Every core.** A document of 384 KiB or more is parsed in pieces on
  every core, and a round of 65,536 tuples or more runs its rule families
  in parallel (`Threads`, `Reasoner::set_threads`, the `parallel` feature,
  on by default). The closure, the diagnostics and the order of every read
  are the same at any thread count. `RAYON_NUM_THREADS=1` runs on one.
- **Windowed reading.** `Reasoner::load_file` reads N-Triples and Turtle in
  windows of 32 MiB, so a large file is never in memory whole.
- **RDF 1.2 triple terms** with the `rdf-12` feature, off by default. A
  triple term (`<<( s p o )>>`) is an opaque term: rules carry it but never
  look inside it, and the triple inside is not asserted.
- **Counters.** `Reasoner::profile` reports each round, each step and the
  bytes the reasoner holds, by part. It is meant for benchmarks; its
  fields may change.

### Changed

- **Licence: MIT**, as turtle-lsp. It was MIT OR Apache-2.0.
- **A run uses every core by default** (`Threads::ALL`). Small rounds,
  such as those after an editor's change, stay on the caller's thread.
- **dt-not-type checks the 32 datatypes of OWL 2 RL**, not 5. An untagged
  `rdf:langString` literal is no longer reported, since `rdf:langString`
  is not an OWL 2 RL datatype.
- **Transitive properties close a large table in one step**: a closure
  that took over 8 GB takes 81 MB.
- **prp-key** reads a key list by pairs along its paths, not by every
  path: an input that took 32 s takes 0.16 s.
- **The `identity` and `schema` switches are off by default.** `schema`
  made most measured scenarios 22% to 62% slower, and `identity` up to 26%.
- **The CLI's exit status 1** also covers a refused snapshot, and a missing
  input file is a usage error only without `--load-snapshot`.
- **Python** releases the GIL for snapshots, as it does for parsing,
  reasoning and writing.

### Removed

- **The `prp-spo2` cargo feature.** Property chains are the
  `property-chains` switch, in every build, WebAssembly included.

### Internal

- **Verification by configuration.** The rule program is one file per
  switch group, composed for any configuration and emitted for Nemo,
  Soufflé and VLog. The reference evaluator honours the switches, chaos
  draws a configuration per iteration and compares one thread with all
  cores, and the oracle suite runs every input in the default and the
  complete configuration.
- **The benchmark** compares TurbOWL with Nemo, Soufflé and VLog on the
  same rules, on public datasets (LUBM, UOBM, Claros, OWL2Bench, Brick),
  with a 16 GB memory cap. `reasonable` is no longer in it.

## 0.1.0 — 2026-11-05

### Added

- **The library.** `Reasoner` loads a file or a string, inserts and
  removes triples, sets the base, reasons, and reads the closure, the
  inferred triples and the diagnostics. Terms in and out are `oxrdf`
  types.
- **Turtle, N-Triples, N3 and RDF/XML**, in and out. Blank nodes belong to
  their document.
- **39 rules of the W3C OWL 2 RL tables**, and contradictions and
  ill-typed literals reported as diagnostics.
- **`owl:sameAs` by representatives.** Equal terms share one id inside;
  reading the closure expands them.
- **Incremental runs.** Added triples are joined against the stored
  closure, and setting an unchanged base costs nothing.
- **The `turbowl` command**: the closure to a file or stdout, diagnostics
  as text, JSON or NDJSON, `--fail-on`, `--max-diagnostics`,
  `--summary-only`, and stable exit codes.
- **The `turbowl` Python package**, with rdflib graphs and terms in and
  out.
- **WebAssembly.** The core builds for `wasm32-unknown-unknown`.
- **Verification** against Nemo, OWL-RL, the W3C OWL 2 RL and RDF-MT tests,
  HermiT and a reference evaluator, with chaos testing.
