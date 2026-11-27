//! The changes of a run: exact (the closure before, without the removed
//! triples and with the added ones, is the closure after) wherever they are
//! known, known in every case the interface promises, and the same at any
//! thread count.

use crate::{Format, Reasoner, Switch, Switches, Threads, profile};
use oxrdf::Triple;
use std::collections::{BTreeSet, HashSet};

const PREFIXES: &str = "@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix ex: <http://example.org/> .\n";

/// A schema with a class hierarchy, a domain and a range, a transitive
/// property and a disjointness.
const SCHEMA: &str = "ex:Dog rdfs:subClassOf ex:Animal . ex:Animal rdfs:subClassOf ex:Thing .
    ex:owns rdfs:domain ex:Person ; rdfs:range ex:Thing .
    ex:part a owl:TransitiveProperty .
    ex:Dog owl:disjointWith ex:Cat .";

fn triples(text: &str) -> Vec<Triple> {
    let mut r = Reasoner::with_switches(Switches::default());
    r.load_str(&format!("{PREFIXES}{text}"), Format::Turtle, None).unwrap();
    // Their base, read back as triples: the closure minus the inferred.
    let inferred: HashSet<Triple> = {
        r.reason();
        r.inferred().collect()
    };
    r.triples().filter(|t| !inferred.contains(t)).collect()
}

fn closure(r: &Reasoner) -> HashSet<Triple> {
    r.triples().collect()
}

/// Runs `r` and checks its changes against the closures before and after:
/// true when they were known.
fn run(r: &mut Reasoner) -> bool {
    let before = closure(r);
    r.reason();
    let after = closure(r);
    let Some(changes) = r.last_changes() else {
        return false;
    };
    let added: Vec<Triple> = changes.added().collect();
    let removed: Vec<Triple> = changes.removed().collect();
    assert_eq!(added.len(), changes.added().len());
    let (a, d): (HashSet<Triple>, HashSet<Triple>) =
        (added.iter().cloned().collect(), removed.iter().cloned().collect());
    assert_eq!(a.len(), added.len(), "each added triple once");
    assert_eq!(d.len(), removed.len(), "each removed triple once");
    assert!(a.is_disjoint(&before), "an added triple was in the closure");
    assert!(d.is_subset(&before), "a removed triple was not in the closure");
    let mut expected = before;
    expected.retain(|t| !d.contains(t));
    expected.extend(a);
    assert_eq!(expected, after, "before - removed + added is the closure after");
    assert_eq!(changes.is_empty(), added.is_empty() && removed.is_empty());
    true
}

fn tracked(switches: Switches) -> Reasoner {
    let mut r = Reasoner::with_switches(switches);
    r.track_changes(true);
    r
}

#[test]
fn nothing_is_known_untracked_or_before_a_closure() {
    let mut r = Reasoner::new();
    r.insert(triples(SCHEMA).iter().map(Triple::as_ref));
    assert!(!run(&mut r), "tracking is off");
    r.track_changes(true);
    assert!(r.last_changes().is_none(), "no tracked run yet");
    let mut r = tracked(Switches::default());
    r.insert(triples(SCHEMA).iter().map(Triple::as_ref));
    assert!(!run(&mut r), "the first run: every triple is new");
    assert!(run(&mut r), "a run of no rounds is known");
    assert!(r.last_changes().unwrap().is_empty());
    r.track_changes(false);
    assert!(r.last_changes().is_none(), "turning it off forgets");
}

#[test]
fn incremental_runs_are_known_and_exact() {
    let mut r = tracked(Switches::default());
    r.insert(triples(SCHEMA).iter().map(Triple::as_ref));
    r.reason();
    r.insert(
        triples("ex:rex a ex:Dog . ex:ann ex:owns ex:rex . ex:a ex:part ex:b . ex:b ex:part ex:c .")
            .iter()
            .map(Triple::as_ref),
    );
    assert!(run(&mut r));
    let added: BTreeSet<String> = r.last_changes().unwrap().added().map(|t| t.to_string()).collect();
    assert!(added.contains(
        "<http://example.org/rex> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://example.org/Animal>"
    ));
    assert!(added.contains("<http://example.org/a> <http://example.org/part> <http://example.org/c>"));
    // An inferred triple asserted: the closure is the same.
    r.insert(triples("ex:rex a ex:Animal .").iter().map(Triple::as_ref));
    assert!(run(&mut r));
    assert!(r.last_changes().unwrap().is_empty());
    // A base triple again: nothing to run.
    r.insert(triples("ex:rex a ex:Dog .").iter().map(Triple::as_ref));
    assert!(run(&mut r));
    assert!(r.last_changes().unwrap().is_empty());
    // A contradiction is a diagnostic, not a change of the closure's kind.
    r.insert(triples("ex:rex a ex:Cat .").iter().map(Triple::as_ref));
    assert!(run(&mut r));
}

#[test]
fn full_runs_after_a_removal_or_a_switch_are_known_and_exact() {
    let mut r = tracked(Switches::default());
    let data = triples("ex:rex a ex:Dog . ex:ann ex:owns ex:rex . ex:a ex:part ex:b . ex:b ex:part ex:c .");
    r.insert(triples(SCHEMA).iter().chain(&data).map(Triple::as_ref));
    r.reason();
    r.remove(
        triples("ex:rex a ex:Dog . ex:b ex:part ex:c .")
            .iter()
            .map(Triple::as_ref),
    );
    assert!(run(&mut r));
    let removed: BTreeSet<String> = r.last_changes().unwrap().removed().map(|t| t.to_string()).collect();
    assert!(removed.contains("<http://example.org/a> <http://example.org/part> <http://example.org/c>"));
    // A removed triple still inferred stays in the closure.
    r.remove(triples("ex:ann ex:owns ex:rex .").iter().map(Triple::as_ref));
    r.insert(
        triples("ex:ann ex:owns ex:rex . ex:rex a ex:Thing .")
            .iter()
            .map(Triple::as_ref),
    );
    assert!(run(&mut r));
    r.remove(triples("ex:rex a ex:Thing .").iter().map(Triple::as_ref));
    assert!(run(&mut r), "a base triple still inferred: the closure is the same");
    assert!(r.last_changes().unwrap().is_empty());
    for switches in [
        Switches::complete(),
        Switches::default().off(Switch::Equality),
        Switches::default().on(Switch::Trivial),
        Switches::default(),
    ] {
        r.set_switches(switches);
        assert!(run(&mut r), "{switches:?}");
    }
}

#[test]
fn equality_is_expanded_and_a_new_class_is_not_known() {
    let mut r = tracked(Switches::default());
    r.insert(triples(SCHEMA).iter().map(Triple::as_ref));
    r.insert(
        triples("ex:rex owl:sameAs ex:rex2 . ex:rex2 owl:sameAs ex:rex3 .")
            .iter()
            .map(Triple::as_ref),
    );
    r.reason();
    // The classes stay: an incremental run is known, each triple expanded
    // to every member.
    r.insert(triples("ex:rex a ex:Dog .").iter().map(Triple::as_ref));
    assert!(run(&mut r));
    let added: BTreeSet<String> = r.last_changes().unwrap().added().map(|t| t.to_string()).collect();
    assert!(added.contains(
        "<http://example.org/rex3> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://example.org/Animal>"
    ));
    // A removal that keeps the classes: a full run, known.
    r.remove(triples("ex:rex a ex:Dog .").iter().map(Triple::as_ref));
    assert!(run(&mut r));
    // A new class: not known, and the closure is still right.
    r.insert(
        triples("ex:rex owl:sameAs ex:fido . ex:fido a ex:Dog .")
            .iter()
            .map(Triple::as_ref),
    );
    assert!(!run(&mut r));
    // A class gone: not known.
    r.remove(triples("ex:rex owl:sameAs ex:fido .").iter().map(Triple::as_ref));
    assert!(!run(&mut r));
    // Then known again.
    r.insert(triples("ex:dot a ex:Dog .").iter().map(Triple::as_ref));
    assert!(run(&mut r));
}

#[test]
fn eq_ref_on_read_is_tracked() {
    let mut r = tracked(Switches::default().on(Switch::Trivial));
    r.insert(triples(SCHEMA).iter().map(Triple::as_ref));
    r.reason();
    r.insert(
        triples("ex:rex a ex:Dog . ex:rex owl:sameAs ex:rex .")
            .iter()
            .map(Triple::as_ref),
    );
    assert!(run(&mut r));
    r.insert(triples("ex:new ex:part ex:other .").iter().map(Triple::as_ref));
    assert!(run(&mut r));
    let added: BTreeSet<String> = r.last_changes().unwrap().added().map(|t| t.to_string()).collect();
    assert!(
        added.contains("<http://example.org/other> <http://www.w3.org/2002/07/owl#sameAs> <http://example.org/other>")
    );
    r.remove(
        triples("ex:rex owl:sameAs ex:rex . ex:new ex:part ex:other .")
            .iter()
            .map(Triple::as_ref),
    );
    assert!(run(&mut r));
    let removed: BTreeSet<String> = r.last_changes().unwrap().removed().map(|t| t.to_string()).collect();
    assert!(
        removed
            .contains("<http://example.org/other> <http://www.w3.org/2002/07/owl#sameAs> <http://example.org/other>")
    );
    assert!(
        !removed.contains("<http://example.org/rex> <http://www.w3.org/2002/07/owl#sameAs> <http://example.org/rex>")
    );
}

#[test]
fn a_cancelled_run_a_clear_and_a_snapshot_forget_the_changes() {
    let mut r = tracked(Switches::default());
    r.insert(triples(SCHEMA).iter().map(Triple::as_ref));
    r.reason();
    r.insert(triples("ex:rex a ex:Dog .").iter().map(Triple::as_ref));
    assert!(r.reason_cancellable(&profile::cancel_after(0)).is_err());
    assert!(r.last_changes().is_none());
    assert!(!run(&mut r), "after a cancelled run every triple is new");
    assert!(run(&mut r));
    let mut bytes = Vec::new();
    r.write_snapshot(&mut bytes).unwrap();
    let mut loaded = Reasoner::from_snapshot_bytes(&bytes).unwrap();
    assert!(loaded.last_changes().is_none());
    loaded.insert(triples("ex:dot a ex:Dog .").iter().map(Triple::as_ref));
    assert!(!run(&mut loaded), "a loaded reasoner does not track");
    loaded.track_changes(true);
    loaded.insert(triples("ex:pip a ex:Dog .").iter().map(Triple::as_ref));
    assert!(run(&mut loaded));
    r.clear();
    assert!(r.last_changes().is_none());
    r.insert(triples(SCHEMA).iter().map(Triple::as_ref));
    assert!(!run(&mut r), "cleared: the closure before was empty");
    r.insert(triples("ex:rex a ex:Dog .").iter().map(Triple::as_ref));
    assert!(run(&mut r), "tracking survives a clear");
}

/// Random edits over a small vocabulary, at one thread and with every round
/// in parallel: each run's changes exact where known, known whenever no
/// `owl:sameAs` between two terms is in the closure before or after, and
/// the same on both.
#[test]
fn random_edits_give_exact_changes_at_any_thread_count() {
    let mut rng: u64 = 0x5EED_C4A6;
    let mut next = |n: u64| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng % n
    };
    let terms = [
        "ex:a",
        "ex:b",
        "ex:c",
        "ex:d",
        "ex:Dog",
        "ex:Animal",
        "ex:part",
        "ex:owns",
    ];
    let predicates = [
        "a",
        "rdfs:subClassOf",
        "ex:part",
        "ex:owns",
        "rdfs:domain",
        "owl:sameAs",
    ];
    let schema = triples(SCHEMA);
    let (mut known, mut runs) = (0, 0);
    for trial in 0..40 {
        let switches = match trial % 4 {
            0 => Switches::default(),
            1 => Switches::complete(),
            2 => Switches::default().on(Switch::Trivial).off(Switch::Equality),
            _ => Switches::default().on(Switch::Schema),
        };
        let mut one = tracked(switches);
        one.set_threads(Threads::ONE);
        let mut all = tracked(switches);
        all.set_threads(Threads::ALL.every_round());
        let mut base: Vec<Triple> = schema.clone();
        for r in [&mut one, &mut all] {
            r.insert(base.iter().map(Triple::as_ref));
            r.reason();
        }
        for _ in 0..12 {
            let mut add = Vec::new();
            for _ in 0..1 + next(3) {
                // sameAs rarely, so that most runs are of the known kinds.
                let mut p = predicates[next(predicates.len() as u64) as usize];
                if p == "owl:sameAs" && next(3) > 0 {
                    p = "ex:part";
                }
                let s = terms[next(terms.len() as u64) as usize];
                let o = terms[next(terms.len() as u64) as usize];
                add.extend(triples(&format!("{s} {p} {o} .")));
            }
            let remove: Vec<Triple> = if next(3) == 0 && !base.is_empty() {
                vec![base[next(base.len() as u64) as usize].clone()]
            } else {
                Vec::new()
            };
            base.retain(|t| !remove.contains(t));
            base.extend(add.iter().cloned());
            let sames_before = sames(&one);
            let mut known_here = Vec::new();
            for r in [&mut one, &mut all] {
                r.remove(remove.iter().map(Triple::as_ref));
                r.insert(add.iter().map(Triple::as_ref));
                known_here.push(run(r));
            }
            assert_eq!(known_here[0], known_here[1]);
            if !sames_before && !sames(&one) {
                assert!(known_here[0], "no owl:sameAs between two terms: the changes are known");
            }
            runs += 1;
            known += usize::from(known_here[0]);
            if known_here[0] {
                let (a, b) = (one.last_changes().unwrap(), all.last_changes().unwrap());
                assert!(
                    a.added().eq(b.added()) && a.removed().eq(b.removed()),
                    "the same on both"
                );
            }
        }
    }
    assert!(known * 2 > runs, "{known} of {runs} runs known");
}

/// True when the closure has `x owl:sameAs y` with `x` and `y` different.
fn sames(r: &Reasoner) -> bool {
    r.triples().any(|t| {
        t.predicate.as_str() == "http://www.w3.org/2002/07/owl#sameAs"
            && oxrdf::Term::from(t.subject.clone()) != t.object
    })
}
