//! Cancellation through the public interface: a cancelled run keeps no
//! partial result and the next run equals one that was never cancelled; a
//! cancelled proof search keeps the indexes and the next question gets the
//! proof it would have got. `profile::cancel_after` cancels at a given
//! check, so these tests need no clock (but the ones that time a cancel
//! from another thread or a deadline).

use oxrdf::{NamedNode, Triple};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use turbowl::{Cancel, Diagnostic, Error, Format, Reasoner, Switches, Threads, profile};

const PREFIXES: &str = "@prefix ex: <http://example.org/> .
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    @prefix owl: <http://www.w3.org/2002/07/owl#> .\n";

/// Several rounds, merges, findings and an ill-typed literal.
const TEXT: &str = "ex:A rdfs:subClassOf ex:B . ex:B rdfs:subClassOf ex:C . ex:C rdfs:subClassOf ex:G .
    ex:A owl:disjointWith ex:D .
    ex:p rdfs:domain ex:A ; rdfs:range ex:B .
    ex:t a owl:TransitiveProperty .
    ex:n1 ex:t ex:n2 . ex:n2 ex:t ex:n3 . ex:n3 ex:t ex:n4 . ex:n4 ex:t ex:n5 .
    ex:x ex:p ex:y . ex:y ex:p ex:z . ex:x a ex:D .
    ex:x owl:sameAs ex:x2 . ex:x2 owl:sameAs ex:x3 .
    ex:q owl:sameAs ex:p .
    ex:z ex:age \"twelve\"^^<http://www.w3.org/2001/XMLSchema#integer> .";

/// More of it, with a merge of a vocabulary term, which restarts the run.
const MORE: &str = "ex:w ex:p ex:x . ex:z owl:sameAs ex:w . ex:C owl:sameAs ex:E .
    ex:sub owl:sameAs rdfs:subClassOf . ex:E ex:sub ex:F .";

/// What the reads give, in read order.
type State = (Vec<String>, Vec<Diagnostic>);

fn state(r: &Reasoner) -> State {
    (r.triples().map(|t| t.to_string()).collect(), r.diagnostics().to_vec())
}

/// What the reads give, in an order that does not depend on the history of
/// the reasoner's dictionary.
fn sorted(r: &Reasoner) -> (Vec<String>, Vec<String>) {
    let (mut triples, diagnostics) = state(r);
    triples.sort();
    let mut diagnostics: Vec<String> = diagnostics.iter().map(|d| format!("{d:?}")).collect();
    diagnostics.sort();
    (triples, diagnostics)
}

/// The checks to cancel at: every one of the first 64, then a growing
/// step, so that a long search is cancelled early, halfway and late
/// without a search per check.
fn checks() -> impl Iterator<Item = usize> {
    (0..64).chain(std::iter::successors(Some(64usize), |k| Some(k + k / 2)))
}

fn load(r: &mut Reasoner, text: &str) {
    r.load_str(&format!("{PREFIXES}{text}"), Format::Turtle, None)
        .unwrap_or_else(|e| panic!("{e}"));
}

fn ex(local: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("http://example.org/{local}"))
}

/// Cancels the run `prepare` leaves to do at each of its checks in turn,
/// until one run is not cancelled: each cancelled run leaves the reasoner as
/// loaded and not yet reasoned, and the next run, a full one, equals a full
/// run of `base` in a fresh reasoner. The run that is not cancelled equals
/// the run `prepare` leaves. Returns the runs cancelled.
fn cancel_at_every_check(switches: Switches, base: &[&str], prepare: impl Fn() -> Reasoner) -> usize {
    let mut full = Reasoner::with_switches(switches);
    for text in base {
        load(&mut full, text);
    }
    let full = (full.reason(), sorted(&full));
    let mut r = prepare();
    let uncancelled = (r.reason(), state(&r));
    for k in 0.. {
        let mut r = prepare();
        match r.reason_cancellable(&callback_after(k)) {
            Err(Error::Cancelled) => {
                assert_eq!(r.triples().count(), 0, "check {k}: no partial closure");
                assert!(r.diagnostics().is_empty(), "check {k}: no partial diagnostics");
                assert!(matches!(r.explainer(), Err(Error::NotReasoned)), "check {k}");
                let summary = r.reason();
                assert_eq!(summary, full.0, "check {k}: the run after the cancel");
                assert!(sorted(&r) == full.1, "check {k}: the closure after the cancel");
            }
            Ok(summary) => {
                assert_eq!(summary, uncancelled.0, "check {k}: not cancelled");
                assert!(state(&r) == uncancelled.1, "check {k}: the closure, not cancelled");
                return k;
            }
            Err(e) => panic!("check {k}: {e}"),
        }
    }
    unreachable!()
}

/// A reasoner of `TEXT`, reasoned, then `more` loaded.
fn prepared(more: &[&str]) -> Reasoner {
    let mut r = Reasoner::new();
    load(&mut r, TEXT);
    r.reason();
    for text in more {
        load(&mut r, text);
    }
    r
}

#[test]
fn a_tripped_handle_changes_nothing() {
    let mut r = Reasoner::new();
    load(&mut r, TEXT);
    let cancel = Cancel::new();
    cancel.cancel();
    assert!(matches!(r.reason_cancellable(&cancel), Err(Error::Cancelled)));
    let fresh = r.reason();
    let reasoned = state(&r);

    // With additions queued (an incremental run to do) or after a removal
    // (a full run to do), the reads still show the last run, and the run
    // after is the one there was to do.
    let removed = Triple::new(ex("x"), ex("p"), ex("y"));
    for prepare in [
        &(|| {
            let mut r = prepared(&[]);
            load(&mut r, MORE);
            r
        }) as &dyn Fn() -> Reasoner,
        &|| {
            let mut r = prepared(&[]);
            r.remove([removed.as_ref()]);
            r
        },
    ] {
        let mut expected = prepare();
        let shown = state(&expected);
        let expected = (expected.reason(), state(&expected));
        let mut r = prepare();
        assert!(matches!(r.reason_cancellable(&cancel), Err(Error::Cancelled)));
        assert!(state(&r) == shown, "the reads still show the last run");
        assert!(
            matches!(r.explainer(), Err(Error::NotReasoned)),
            "the base changed and was not reasoned"
        );
        assert_eq!(r.reason(), expected.0, "the run there was to do");
        assert!(state(&r) == expected.1);
    }

    // A reasoned closure stays reasoned and explained.
    let mut again = Reasoner::new();
    load(&mut again, TEXT);
    assert_eq!(again.reason(), fresh);
    assert_eq!(state(&again), reasoned);
    assert!(matches!(again.reason_cancellable(&cancel), Err(Error::Cancelled)));
    assert_eq!(state(&again), reasoned);
    assert!(again.explainer().is_ok());
}

#[test]
fn a_full_run_cancelled_at_any_check_keeps_nothing() {
    for switches in [Switches::default(), Switches::complete()] {
        let prepare = || {
            let mut r = Reasoner::with_switches(switches);
            load(&mut r, TEXT);
            r
        };
        let summary = prepare().reason();
        assert!(summary.rounds > 3 && summary.diagnostics > 0, "{summary:?}");
        let cancelled = cancel_at_every_check(switches, &[TEXT], prepare);
        assert!(cancelled >= summary.rounds, "a check per round: {cancelled}");
    }
}

#[test]
fn an_incremental_run_cancelled_at_any_check_keeps_nothing() {
    for switches in [Switches::default(), Switches::complete()] {
        // MORE merges a vocabulary term, so the run restarts from the base.
        // Tracked, the run also checks while it records its changes.
        for (more, track) in [MORE, "ex:w ex:p ex:x . ex:n5 ex:t ex:n6 ."]
            .into_iter()
            .flat_map(|more| [(more, false), (more, true)])
        {
            let prepare = || {
                let mut r = Reasoner::with_switches(switches);
                r.track_changes(track);
                load(&mut r, TEXT);
                r.reason();
                load(&mut r, more);
                r
            };
            assert!(cancel_at_every_check(switches, &[TEXT, more], prepare) > 0);
        }
    }
}

#[test]
fn a_run_after_a_removal_cancelled_at_any_check_keeps_nothing() {
    let removed = Triple::new(ex("x"), ex("p"), ex("y"));
    let without = TEXT.replace("ex:x ex:p ex:y . ", "");
    // Tracked, the run also checks while it records its changes.
    for track in [false, true] {
        let prepare = || {
            let mut r = Reasoner::new();
            r.track_changes(track);
            load(&mut r, TEXT);
            r.reason();
            r.remove([removed.as_ref()]);
            r
        };
        assert!(cancel_at_every_check(Switches::default(), &[&without], prepare) > 0);
    }
}

/// A run after a removal that is repaired (no `owl:sameAs` class, no
/// finding, a budget that holds the repair), cancelled at each of its
/// checks in turn: most of its checks fall inside the repair, which checks
/// every 64 steps, and none leaves a partial result.
#[test]
fn a_repaired_run_cancelled_at_any_check_keeps_nothing() {
    const N: usize = 8;
    let mut text = String::from(
        "ex:R owl:onProperty ex:p ; owl:someValuesFrom ex:C0 .
         ex:x a ex:C0 . ex:w a ex:C0 . ex:y ex:p ex:x . ex:v ex:p ex:w .\n",
    );
    for i in 0..N {
        text.push_str(&format!("ex:C{i} rdfs:subClassOf ex:C{} .\n", i + 1));
    }
    let removed = Triple::new(ex("x"), oxrdf::vocab::rdf::TYPE, ex("C0"));
    let without = text.replace("ex:x a ex:C0 . ", "");
    for track in [false, true] {
        let prepare = || {
            let mut r = Reasoner::new();
            // So small a closure runs its removals in full by default.
            r.set_repair_floor(4608);
            r.track_changes(track);
            load(&mut r, &text);
            r.reason();
            r.remove([removed.as_ref()]);
            r
        };
        let mut r = prepare();
        r.reason();
        let d = r.deletion_profile();
        assert!(d.fallback.is_none() && d.overdeleted > N, "repaired: {d:?}");
        let rounds = r.profile().rounds.len();
        let checks = checks_made(prepare());
        assert!(checks > 2 * (rounds + 2), "{checks} checks, {rounds} rounds");
        assert_eq!(cancel_at_every_check(Switches::default(), &[&without], prepare), checks);
    }
}

fn chain(n: usize, cyclic: bool) -> String {
    let mut text = String::from("ex:p a owl:TransitiveProperty .\n");
    for i in 0..n {
        text.push_str(&format!("ex:n{i} ex:p ex:n{} .\n", i + 1));
    }
    if cyclic {
        text.push_str(&format!("ex:n{n} ex:p ex:n0 ."));
    }
    text
}

// Comparing snapshots checks every stored pair in both indexes without
// allocating two RDF triples for each of the 32 million pairs.
fn snapshot(r: &Reasoner) -> Vec<u8> {
    let mut bytes = Vec::new();
    r.write_snapshot(&mut bytes).unwrap();
    bytes
}

fn assert_retry(r: &mut Reasoner, fresh: &Reasoner, expected: turbowl::Summary) {
    assert_eq!(r.triples().count(), 0);
    assert!(r.diagnostics().is_empty());
    assert!(matches!(r.explainer(), Err(Error::NotReasoned)));
    assert_eq!(r.reason(), expected);
    assert_eq!(r.diagnostics(), fresh.diagnostics());
    assert!(snapshot(r) == snapshot(fresh), "the retry must reproduce both indexes");
}

/// The first offset lands in closure. Later offsets exercise the large
/// step and the time formerly spent closing the same table in round five.
/// One thread keeps that last window open on faster machines.
#[test]
fn a_cancel_during_transitive_closure_stops_within_50_ms() {
    let text = chain(8_000, false);
    let mut fresh = Reasoner::new();
    load(&mut fresh, &text);
    let expected = fresh.reason_cancellable(&Cancel::new()).unwrap();
    assert_eq!(expected.base + expected.inferred, 32_004_003);
    for (ms, threads, deadline) in [
        (25, Threads::ALL, false),
        (300, Threads::ALL, true),
        (600, Threads::ONE, false),
        (900, Threads::ONE, true),
    ] {
        let mut r = Reasoner::new();
        r.set_threads(threads);
        load(&mut r, &text);
        let after = Duration::from_millis(ms);
        let late = if deadline {
            let until = Instant::now() + after;
            let cancel = Cancel::with_check(move || Instant::now() >= until);
            assert!(matches!(r.reason_cancellable(&cancel), Err(Error::Cancelled)));
            until.elapsed()
        } else {
            let cancel = Cancel::new();
            std::thread::scope(|s| {
                let tripped = s.spawn(|| {
                    std::thread::sleep(after);
                    let now = Instant::now();
                    cancel.cancel();
                    now
                });
                let result = r.reason_cancellable(&cancel);
                let returned = Instant::now();
                assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
                returned.duration_since(tripped.join().unwrap())
            })
        };
        eprintln!("transitive chain at {ms} ms, delay {late:?}");
        assert!(late <= Duration::from_millis(50), "at {ms} ms, {late:?} late");
        assert_retry(&mut r, &fresh, expected);
    }
}

/// Sweep every caller check, including the ones between blocks inside
/// each operation. Restore the same loaded base each time.
fn retry_at_each_callback(text: &str) {
    let mut fresh = Reasoner::new();
    fresh.set_threads(Threads::ONE);
    load(&mut fresh, text);
    let input = snapshot(&fresh);
    let expected = fresh.reason();
    for k in 0.. {
        let mut r = Reasoner::from_snapshot_bytes(&input).unwrap();
        r.set_threads(Threads::ONE);
        match r.reason_cancellable(&callback_after(k)) {
            Err(Error::Cancelled) => assert_retry(&mut r, &fresh, expected),
            Ok(summary) => {
                assert_eq!(summary, expected);
                assert!(snapshot(&r) == snapshot(&fresh));
                break;
            }
            Err(e) => panic!("check {k}: {e}"),
        }
    }
}

#[test]
fn retries_inside_acyclic_and_cyclic_closures() {
    for cyclic in [false, true] {
        retry_at_each_callback(&chain(320, cyclic));
    }
}

#[test]
fn retries_inside_one_join_key_and_a_split() {
    // 260 by 260 through one middle class. A property domain then
    // splits a separate table just past the 65,536-item boundary.
    let mut text = String::new();
    for i in 0..260 {
        text.push_str(&format!(
            "ex:a{i} rdfs:subClassOf ex:M . ex:M rdfs:subClassOf ex:b{i} .\n"
        ));
    }
    retry_at_each_callback(&text);
    let mut text = String::from("ex:p rdfs:domain ex:C .\n");
    for i in 0..65_537 {
        text.push_str(&format!("ex:x{i} ex:p ex:y .\n"));
    }
    retry_at_each_callback(&text);
}

#[test]
fn retries_inside_diagnostic_expansion() {
    let mut text = String::from("ex:x owl:differentFrom ex:x .\n");
    for i in 1..80 {
        text.push_str(&format!("ex:x owl:sameAs ex:y{i} .\n"));
    }
    let mut r = Reasoner::new();
    load(&mut r, &text);
    assert!(r.reason().diagnostics > 4096);
    retry_at_each_callback(&text);
}

/// A subclass chain closes by joins. Stop during the run, then compare
/// every triple of the next run with a fresh run.
#[test]
fn a_cancel_during_subclass_joins_leaves_the_next_run_exact() {
    let mut text = String::new();
    for i in 0..700 {
        text.push_str(&format!("ex:C{i} rdfs:subClassOf ex:C{} .\n", i + 1));
    }
    for i in 0..100 {
        text.push_str(&format!("ex:x{i} a ex:C0 .\n"));
    }
    let mut r = Reasoner::new();
    load(&mut r, &text);
    let mut fresh = Reasoner::new();
    load(&mut fresh, &text);
    let start = Instant::now();
    let expected = fresh.reason();
    let whole = start.elapsed();
    let start = Instant::now();
    let deadline = start + whole / 10;
    let cancel = Cancel::with_check(move || Instant::now() >= deadline);
    assert!(matches!(r.reason_cancellable(&cancel), Err(Error::Cancelled)));
    let elapsed = start.elapsed();
    eprintln!("subclass chain, stopped in {elapsed:?} of {whole:?}");
    assert!(elapsed < whole / 2, "stopped in {elapsed:?} of {whole:?}");
    assert_eq!(r.triples().count(), 0);
    assert!(r.diagnostics().is_empty());
    assert_eq!(r.reason(), expected);
    assert!(r.triples().eq(fresh.triples()));
    assert_eq!(r.diagnostics(), fresh.diagnostics());
}

/// A run cancelled from another thread stops within its longest round and
/// step, plus 10 ms for the thread to be scheduled.
#[test]
fn a_cancel_from_another_thread_stops_the_run_within_a_round() {
    // A chain of existentials: one class more per round, each round short.
    let mut text = String::from("ex:x0 a ex:R0 .\n");
    for i in 0..2000 {
        let j = i + 1;
        text.push_str(&format!(
            "ex:x{j} ex:p ex:x{i} . ex:R{j} owl:someValuesFrom ex:R{i} ; owl:onProperty ex:p .\n"
        ));
    }
    let mut r = Reasoner::new();
    load(&mut r, &text);
    let start = Instant::now();
    r.reason();
    let whole = start.elapsed();
    // The former upper bound: a round, then the step that applies its output.
    let profile = r.profile();
    let most = |ns: &mut dyn Iterator<Item = u64>| ns.max().unwrap_or(0);
    let longest = Duration::from_nanos(
        most(&mut profile.rounds.iter().map(|round| round.ns)) + most(&mut profile.steps.iter().map(|step| step.ns)),
    );
    assert!(r.profile().rounds.len() > 100, "{} rounds", r.profile().rounds.len());
    assert!(
        whole > longest * 4,
        "the run spans several rounds: {whole:?}, longest {longest:?}"
    );

    let mut r = Reasoner::new();
    load(&mut r, &text);
    let cancel = Cancel::new();
    let after = whole / 3;
    let (result, late) = std::thread::scope(|s| {
        let trip = cancel.clone();
        let tripped = s.spawn(move || {
            std::thread::sleep(after);
            trip.cancel();
            Instant::now()
        });
        let result = r.reason_cancellable(&cancel);
        let returned = Instant::now();
        (result, returned.saturating_duration_since(tripped.join().unwrap()))
    });
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(
        late <= longest + Duration::from_millis(10),
        "returned {late:?} after the cancel; the longest round takes {longest:?}"
    );
    assert_eq!(r.triples().count(), 0);
}

#[test]
fn a_proof_search_cancelled_at_any_check_gives_the_proof_next_time() {
    // A deep proof: x is a C30 through 30 subclass steps.
    let mut text = String::from("ex:x a ex:C0 .\n");
    for i in 0..30 {
        text.push_str(&format!("ex:C{i} rdfs:subClassOf ex:C{} .\n", i + 1));
    }
    text.push_str("ex:C30 owl:disjointWith ex:D . ex:x a ex:D .");
    for switches in [Switches::default(), Switches::complete()] {
        let mut r = Reasoner::with_switches(switches);
        load(&mut r, &text);
        r.reason();
        let goal = Triple::new(ex("x"), oxrdf::vocab::rdf::TYPE, ex("C30"));
        let goal = goal.as_ref();
        let fresh = r.explain(goal).unwrap().expect("in the closure");
        assert!(fresh.depth() > 1);
        let diagnostic = r.diagnostics().first().expect("cax-dw").clone();
        let fresh_diagnostic = r.explain_diagnostic(&diagnostic).unwrap().expect("reported");

        // The bytes of the indexes alone: an explainer that built them (a
        // triple looked up, outside the closure) and searched nothing.
        // Known terms, so that the lookup builds the indexes.
        let outside = Triple::new(ex("C0"), oxrdf::vocab::rdf::TYPE, ex("D"));
        let indexes = {
            let explainer = r.explainer().unwrap();
            assert!(explainer.explain(outside.as_ref()).is_none());
            profile::explain_cache_bytes(&explainer.into_cache())
        };
        assert!(indexes > 0);
        let mut cancelled = 0;
        for k in checks() {
            let explainer = r.explainer().unwrap();
            match explainer.explain_cancellable(goal, &profile::cancel_after(k)) {
                Err(Error::Cancelled) => {
                    cancelled += 1;
                    // The indexes are kept: the cache holds at least what one that
                    // searched nothing holds (a search builds more of them).
                    let cache = explainer.into_cache();
                    let bytes = profile::explain_cache_bytes(&cache);
                    assert!(
                        bytes >= indexes,
                        "check {k}: {bytes} bytes, the indexes alone {indexes}"
                    );
                    let again = r.explainer_with(cache).unwrap();
                    assert_eq!(again.explain(goal).as_ref(), Some(&fresh), "check {k}");
                    assert_eq!(again.explain_diagnostic(&diagnostic).as_ref(), Some(&fresh_diagnostic));
                }
                Ok(proof) => {
                    assert_eq!(proof.as_ref(), Some(&fresh), "check {k}: not cancelled");
                    break;
                }
                Err(e) => panic!("check {k}: {e}"),
            }
        }
        assert!(cancelled > 5, "a check per search step: {cancelled}");

        for k in checks() {
            let explainer = r.explainer().unwrap();
            match explainer.explain_diagnostic_cancellable(&diagnostic, &profile::cancel_after(k)) {
                Err(Error::Cancelled) => {
                    assert_eq!(
                        explainer.explain_diagnostic(&diagnostic).as_ref(),
                        Some(&fresh_diagnostic)
                    );
                    assert_eq!(explainer.explain(goal).as_ref(), Some(&fresh), "check {k}");
                }
                Ok(proof) => {
                    assert_eq!(proof.as_ref(), Some(&fresh_diagnostic), "check {k}: not cancelled");
                    break;
                }
                Err(e) => panic!("check {k}: {e}"),
            }
        }

        // A tripped handle stops before any search; a triple outside the
        // closure is still `None`.
        let tripped = Cancel::new();
        tripped.cancel();
        let explainer = r.explainer().unwrap();
        assert!(matches!(
            explainer.explain_cancellable(goal, &tripped),
            Err(Error::Cancelled)
        ));
        assert!(matches!(
            explainer.explain_cancellable(outside.as_ref(), &Cancel::new()),
            Ok(None)
        ));
    }
}

/// A proof search cancelled from another thread stops within 10 ms.
#[test]
fn a_cancel_from_another_thread_stops_a_search_within_10_ms() {
    // A chain of existentials: the proof of the last class is as deep as
    // the chain, and its search long.
    let n = 12000;
    let mut text = String::from("ex:x0 a ex:R0 .\n");
    for i in 0..n {
        let j = i + 1;
        text.push_str(&format!(
            "ex:x{j} ex:p ex:x{i} . ex:R{j} owl:someValuesFrom ex:R{i} ; owl:onProperty ex:p .\n"
        ));
    }
    let mut r = Reasoner::new();
    load(&mut r, &text);
    r.reason();
    let goal = Triple::new(ex(&format!("x{n}")), oxrdf::vocab::rdf::TYPE, ex(&format!("R{n}")));
    let outside = Triple::new(ex("x0"), oxrdf::vocab::rdf::TYPE, ex("R1"));
    // Each explainer builds its indexes first, so that the times are the
    // search's alone.
    let explainer = r.explainer().unwrap();
    assert!(explainer.explain(outside.as_ref()).is_none());
    let start = Instant::now();
    assert!(explainer.explain(goal.as_ref()).is_some());
    let whole = start.elapsed();
    assert!(whole > Duration::from_millis(30), "a long search: {whole:?}");

    let explainer = r.explainer().unwrap();
    assert!(explainer.explain(outside.as_ref()).is_none());
    let cancel = Cancel::new();
    let (result, late) = std::thread::scope(|s| {
        let trip = cancel.clone();
        let tripped = s.spawn(move || {
            std::thread::sleep(whole / 3);
            trip.cancel();
            Instant::now()
        });
        let result = explainer.explain_cancellable(goal.as_ref(), &cancel);
        let returned = Instant::now();
        (result, returned.saturating_duration_since(tripped.join().unwrap()))
    });
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(late <= Duration::from_millis(10), "returned {late:?} after the cancel");
}

/// A handle with a deadline stops a long search on the searching thread,
/// with no other thread to trip it.
#[test]
fn a_deadline_stops_a_long_search() {
    // x is a C400 through a 400-link subclass chain: the search takes
    // seconds (about 6 s unbounded on the development machine).
    let n = 400;
    let mut text = String::from("ex:x a ex:C0 .\n");
    for i in 0..n {
        text.push_str(&format!("ex:C{i} rdfs:subClassOf ex:C{} .\n", i + 1));
    }
    let mut r = Reasoner::new();
    load(&mut r, &text);
    r.reason();
    let goal = Triple::new(ex("x"), oxrdf::vocab::rdf::TYPE, ex(&format!("C{n}")));
    let explainer = r.explainer().unwrap();
    let limit = Duration::from_millis(200);
    let start = Instant::now();
    let deadline = start + limit;
    let cancel = Cancel::with_check(move || Instant::now() >= deadline);
    let result = explainer.explain_cancellable(goal.as_ref(), &cancel);
    let elapsed = start.elapsed();
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(cancel.is_cancelled());
    // Generous: a step between two checks, and the drop of the search's
    // graph after the cancel, on a loaded machine.
    assert!(
        elapsed <= limit + Duration::from_secs(2),
        "returned after {elapsed:?}, the limit {limit:?}"
    );
}

/// `ex:K0 … ex:K{n-1}`, the members of a list.
fn members(n: usize) -> String {
    (0..n).map(|i| format!("ex:K{i} ")).collect()
}

/// Runs `explain` under a handle with a deadline `limit` from now: it is
/// cancelled, and returns soon after the deadline.
fn stopped_at(limit: Duration, explain: impl FnOnce(&Cancel) -> Result<Option<turbowl::Proof>, Error>) {
    let start = Instant::now();
    let deadline = start + limit;
    let cancel = Cancel::with_check(move || Instant::now() >= deadline);
    let result = explain(&cancel);
    let elapsed = start.elapsed();
    assert!(
        matches!(result, Err(Error::Cancelled)),
        "{:?} after {elapsed:?}",
        result.map(|p| p.map(|p| p.steps().len()))
    );
    assert!(cancel.is_cancelled());
    // Generous: the work between two checks, and the drop of the search's
    // graph after the cancel, on a loaded machine.
    assert!(
        elapsed <= limit + Duration::from_secs(1),
        "returned after {elapsed:?}, the limit {limit:?}"
    );
}

/// A proof through a long list stops at the deadline, while it is searched
/// and while it is built: its steps fold the list's cells into the step
/// that reads them. Built once, without a deadline, the proof of a list of
/// 32,000 members takes about 0.15 s (release, an M-series Mac); it took
/// 17 s and 8 GB, unchecked, when each cell copied its tail.
#[test]
fn a_deadline_stops_a_proof_through_a_long_list() {
    let n = 32_000;
    let limit = Duration::from_millis(10);
    // cax-adc over the members of an AllDisjointClasses, and cls-uni over
    // the last member of a union.
    let disjoint = format!(
        "[] a owl:AllDisjointClasses ; owl:members ( {} ) . ex:x a ex:K0 , ex:K1 .",
        members(n)
    );
    let union = format!("ex:U owl:unionOf ( {} ) . ex:x a ex:K{} .", members(n), n - 1);
    let goal = Triple::new(ex("x"), oxrdf::vocab::rdf::TYPE, ex("U"));
    for (text, finding) in [(disjoint, true), (union, false)] {
        let mut r = Reasoner::new();
        load(&mut r, &text);
        r.reason();
        let diagnostic = r.diagnostics().first().cloned();
        assert_eq!(diagnostic.is_some(), finding, "{:?}", r.diagnostics());
        let explain = |explainer: &turbowl::Explainer<'_>, cancel: &Cancel| match &diagnostic {
            Some(d) => explainer.explain_diagnostic_cancellable(d, cancel),
            None => explainer.explain_cancellable(goal.as_ref(), cancel),
        };
        // Searched: the deadline passes while the list is read.
        let explainer = r.explainer().unwrap();
        stopped_at(limit, |cancel| explain(&explainer, cancel));
        // Built: an explainer that found the proof already searches
        // nothing (about 25 ms, all building, on the development machine),
        // and a deadline a fifth of that passes while the proof is built.
        let explainer = r.explainer().unwrap();
        let proof = explain(&explainer, &Cancel::new()).unwrap().expect("a proof");
        assert!(proof.steps().len() > 2 * n, "{} steps", proof.steps().len());
        let start = Instant::now();
        assert_eq!(explain(&explainer, &Cancel::new()).unwrap(), Some(proof));
        let built = start.elapsed();
        stopped_at(built / 5, |cancel| explain(&explainer, cancel));
    }
}

/// `ex:s{i} ex:p ex:o` for `i` in `range`.
fn rows(range: std::ops::Range<usize>) -> Vec<Triple> {
    range
        .map(|i| Triple::new(ex(&format!("s{i}")), ex("p"), ex("o")))
        .collect()
}

/// A reasoner of `ex:p rdfs:domain ex:C`, `ex:o owl:sameAs ex:o2` and
/// 40,000 rows, reasoned, then half the rows removed (a full run to do) or
/// 40,000 rows more inserted (an incremental run): a run whose changes, each
/// row two triples, take a while to record and expand.
fn tracked_run(removal: bool, track: bool) -> Reasoner {
    let mut r = Reasoner::new();
    r.set_threads(Threads::ONE);
    load(&mut r, "ex:p rdfs:domain ex:C . ex:o owl:sameAs ex:o2 .");
    r.insert(rows(0..40_000).iter().map(Triple::as_ref));
    r.reason();
    r.track_changes(track);
    if removal {
        r.remove(rows(0..20_000).iter().map(Triple::as_ref));
    } else {
        r.insert(rows(40_000..80_000).iter().map(Triple::as_ref));
    }
    r
}

/// Unlike the thread-independent chaos counter, include fine checks
/// made by the caller inside a serial task.
fn callback_after(k: usize) -> Cancel {
    let calls = AtomicUsize::new(0);
    Cancel::with_check(move || calls.fetch_add(1, Ordering::Relaxed) >= k)
}

/// The checks the run of `r` makes, none of which cancels it.
fn checks_made(mut r: Reasoner) -> usize {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let cancel = Cancel::with_check(move || {
        counted.fetch_add(1, Ordering::Relaxed);
        false
    });
    r.reason_cancellable(&cancel).unwrap();
    calls.load(Ordering::Relaxed)
}

/// A handle tripped by its own function at call `at` (1: the first), which
/// says false: as if another thread cancelled just after that check.
fn tripped_after(at: usize) -> Cancel {
    let slot: Arc<OnceLock<Cancel>> = Arc::default();
    let handle = Arc::clone(&slot);
    let calls = AtomicUsize::new(0);
    let cancel = Cancel::with_check(move || {
        if calls.fetch_add(1, Ordering::Relaxed) + 1 == at {
            handle.get().expect("the handle is set").cancel();
        }
        false
    });
    slot.set(cancel.clone()).expect("set once");
    cancel
}

/// A cancel that arrives after the last check of the rounds, while a
/// tracked run records its changes, cancels the run: it never ends in
/// success with changes, and the run after equals one never cancelled.
#[test]
fn a_cancel_while_a_tracked_run_records_its_changes_cancels_it() {
    for removal in [true, false] {
        // An untracked run's checks are the rounds' (and one after them);
        // a tracked run makes them too before it records.
        let last = checks_made(tracked_run(removal, false));
        let mut expected = tracked_run(removal, true);
        expected.reason();
        let expected = (
            sorted(&expected),
            expected.last_changes().map(|c| c.added().len() + c.removed().len()),
        );
        assert!(
            expected.1.is_some_and(|n| n >= 60_000),
            "known and large: {:?}",
            expected.1
        );

        let mut r = tracked_run(removal, true);
        let cancel = tripped_after(last);
        let result = r.reason_cancellable(&cancel);
        assert!(cancel.is_cancelled());
        assert!(
            matches!(result, Err(Error::Cancelled)),
            "removal {removal}: {:?}, changes {:?}",
            result.as_ref().map(|s| s.rounds),
            r.last_changes().map(|c| (c.added().len(), c.removed().len()))
        );
        assert!(r.last_changes().is_none(), "removal {removal}: no changes published");
        assert_eq!(r.triples().count(), 0, "removal {removal}: no partial closure");
        r.reason();
        assert!(sorted(&r) == expected.0, "removal {removal}: the run after the cancel");
        assert!(
            r.last_changes().is_none(),
            "removal {removal}: after a cancel every triple is new"
        );

        // Each check the recording makes cancels the run (the diff, the
        // expansion, the publish); a handle that outlasts them all does not.
        let tracked = checks_made(tracked_run(removal, true));
        assert!(
            tracked > last + 4,
            "removal {removal}: {tracked} checks, {last} untracked"
        );
        for k in last..=tracked {
            let mut r = tracked_run(removal, true);
            let result = r.reason_cancellable(&callback_after(k));
            let changes = r.last_changes().map(|c| c.added().len() + c.removed().len());
            if k < tracked {
                assert!(matches!(result, Err(Error::Cancelled)), "removal {removal}, check {k}");
                assert!(changes.is_none(), "removal {removal}, check {k}");
            } else {
                assert!(result.is_ok(), "removal {removal}, check {k}");
                assert_eq!(changes, expected.1, "removal {removal}, check {k}");
            }
        }
    }
}

/// A tracked run checks the handle while it records its changes too, and
/// calls its function on the thread that reasons only, at any thread count.
#[test]
fn a_tracked_run_checks_while_it_records_on_the_thread_that_reasons() {
    for removal in [true, false] {
        // Waiting for workers can add deadline polls to either run.
        // Compare the schedule-independent checks for recording instead.
        let untracked = (0..)
            .find(|&k| {
                tracked_run(removal, false)
                    .reason_cancellable(&profile::cancel_after(k))
                    .is_ok()
            })
            .unwrap();
        for threads in [Threads::ONE, Threads::ALL] {
            let mut stopped = tracked_run(removal, true);
            stopped.set_threads(threads);
            assert!(matches!(
                stopped.reason_cancellable(&profile::cancel_after(untracked)),
                Err(Error::Cancelled)
            ));
            assert!(stopped.last_changes().is_none());

            let mut r = tracked_run(removal, true);
            r.set_threads(threads);
            let seen: Arc<Mutex<Vec<std::thread::ThreadId>>> = Arc::default();
            let record = Arc::clone(&seen);
            let cancel = Cancel::with_check(move || {
                record.lock().unwrap().push(std::thread::current().id());
                false
            });
            r.reason_cancellable(&cancel).unwrap();
            assert!(r.last_changes().is_some(), "removal {removal}: known");
            let seen = seen.lock().unwrap();
            assert!(!seen.is_empty());
            let me = std::thread::current().id();
            assert!(
                seen.iter().all(|&id| id == me),
                "removal {removal}, {threads:?}: another thread"
            );
        }
    }
}

#[test]
fn a_deadline_is_not_called_per_join_key() {
    let mut r = Reasoner::new();
    r.set_threads(Threads::ONE);
    load(&mut r, "ex:p a owl:FunctionalProperty .");
    r.insert(rows(0..200_000).iter().map(Triple::as_ref));
    let calls = checks_made(r);
    assert!(calls < 200, "{calls} calls for 200,000 keys");
}

#[test]
fn a_deadline_stops_one_large_cardinality_product() {
    let mut text = String::from(
        "ex:x a ex:R . ex:R owl:onProperty ex:p ; owl:maxCardinality \"1\"^^<http://www.w3.org/2001/XMLSchema#nonNegativeInteger> .\n",
    );
    for i in 0..10_000 {
        text.push_str(&format!("ex:x ex:p ex:n{i} .\n"));
    }
    let mut r = Reasoner::with_switches(Switches::complete());
    load(&mut r, &text);
    let deadline = Instant::now() + Duration::from_millis(20);
    let cancel = Cancel::with_check(move || Instant::now() >= deadline);
    assert!(matches!(r.reason_cancellable(&cancel), Err(Error::Cancelled)));
    assert!(
        deadline.elapsed() < Duration::from_millis(50),
        "{:?} late",
        deadline.elapsed()
    );
}

#[cfg(all(feature = "parallel", not(target_family = "wasm")))]
#[test]
fn a_deadline_stops_a_parallel_step_from_a_rayon_worker() {
    let run = || {
        assert!(rayon::current_thread_index().is_some());
        let mut r = Reasoner::new();
        r.set_threads(Threads::ALL);
        load(&mut r, &chain(8_000, false));
        let caller = std::thread::current().id();
        let until = Instant::now() + Duration::from_millis(300);
        let cancel = Cancel::with_check(move || {
            assert_eq!(std::thread::current().id(), caller);
            Instant::now() >= until
        });
        assert!(matches!(r.reason_cancellable(&cancel), Err(Error::Cancelled)));
        let late = until.elapsed();
        eprintln!("Rayon deadline delay {late:?}");
        assert!(late <= Duration::from_millis(50), "{late:?} late");
        assert_eq!(r.triples().count(), 0);
        assert!(r.diagnostics().is_empty());
    };
    rayon::join(run, || ());
    rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap()
        .install(run);
}
