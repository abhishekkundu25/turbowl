//! The changes of a run: exact (the closure before, without the removed
//! triples and with the added ones, is the closure after) wherever they are
//! known, known in every case the interface promises, and the same at any
//! thread count.

use crate::{Reasoner, Switch, Switches, Threads, profile};
use oxrdf::{NamedNode, Triple};
use std::collections::{BTreeSet, HashSet};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

/// A schema with a class hierarchy, a domain and a range, a transitive
/// property and a disjointness.
const SCHEMA: &str = "ex:Dog rdfs:subClassOf ex:Animal . ex:Animal rdfs:subClassOf ex:Thing .
    ex:owns rdfs:domain ex:Person ; rdfs:range ex:Thing .
    ex:part a owl:TransitiveProperty .
    ex:Dog owl:disjointWith ex:Cat .";

/// The triples of `text`, statements of prefixed names (`rdf:`, `rdfs:`,
/// `owl:`, `ex:`) and `a`, ended by `.` or continued by `;`, each token
/// spaced: the fixtures need no parser, so they build without `io`.
fn parse(text: &str) -> Vec<Triple> {
    let iri = |name: &str| {
        if name == "a" {
            return NamedNode::new_unchecked(RDF_TYPE);
        }
        let (prefix, local) = name.split_once(':').expect("a prefixed name");
        let namespace = match prefix {
            "rdf" => "http://www.w3.org/1999/02/22-rdf-syntax-ns#",
            "rdfs" => "http://www.w3.org/2000/01/rdf-schema#",
            "owl" => "http://www.w3.org/2002/07/owl#",
            "ex" => "http://example.org/",
            _ => panic!("no prefix {prefix}"),
        };
        NamedNode::new(format!("{namespace}{local}")).unwrap()
    };
    let (mut out, mut terms) = (Vec::new(), Vec::new());
    for token in text.split_whitespace() {
        if token == "." || token == ";" {
            let [s, p, o]: [NamedNode; 3] = std::mem::take(&mut terms)
                .try_into()
                .expect("a statement of three terms");
            out.push(Triple::new(s.clone(), p, o));
            if token == ";" {
                terms.push(s);
            }
        } else {
            terms.push(iri(token));
        }
    }
    assert!(terms.is_empty(), "a statement without its end");
    out
}

fn triples(text: &str) -> Vec<Triple> {
    let mut r = Reasoner::with_switches(Switches::default());
    r.insert(parse(text).iter().map(Triple::as_ref));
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

/// A full run's diff skips the equal blocks of a table whole (32 pairs in
/// `Job::run`). Only a run whose table both loses and gains pairs in one
/// block can be wronged by a skip that sees too little of the block, so
/// tables of many blocks get such runs: an instance moved from one branch
/// of a class tree to the other (the same subject loses one branch's types
/// and gains the other's), in the first, a middle and the last full block
/// of `rdf:type`, then at random with insertions (incremental runs) and
/// removals (full runs) of instances and of the links of a transitive
/// chain. Each run is checked by [`run`], at one thread and with every
/// round on all cores.
#[test]
fn full_runs_over_tables_of_many_blocks_are_exact() {
    const INSTANCES: usize = 300;
    const LINKS: usize = 48;
    let mut rng: u64 = 0xB10C_5C1F;
    let mut next = |n: usize| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng % n as u64) as usize
    };
    // Two branches of four classes under ex:Top.
    let mut schema = String::from("ex:part a owl:TransitiveProperty . ");
    for b in ["A", "B"] {
        for l in 0..3 {
            schema += &format!("ex:{b}{l} rdfs:subClassOf ex:{b}{} . ", l + 1);
        }
        schema += &format!("ex:{b}3 rdfs:subClassOf ex:Top . ");
    }
    let typed = |i: usize, class: (usize, usize)| parse(&format!("ex:i{i} a ex:{}{} .", ["A", "B"][class.0], class.1));
    let link = |a: usize, b: usize| parse(&format!("ex:n{a} ex:part ex:n{b} ."));
    // Each instance's class (branch, level), and the chain's links.
    let mut classes: Vec<Option<(usize, usize)>> = (0..INSTANCES).map(|i| Some((i % 2, 0))).collect();
    let mut links: Vec<(usize, usize)> = (0..LINKS).map(|a| (a, a + 1)).collect();
    // A link forward along the chain, kept once.
    let new_link = |links: &mut Vec<(usize, usize)>, next: &mut dyn FnMut(usize) -> usize| {
        let a = next(LINKS);
        let l = (a, a + 1 + next(LINKS - a));
        if !links.contains(&l) {
            links.push(l);
        }
        l
    };
    let mut base = parse(&schema);
    for (i, class) in classes.iter().enumerate() {
        base.extend(typed(i, class.unwrap()));
    }
    for &(a, b) in &links {
        base.extend(link(a, b));
    }
    let mut one = tracked(Switches::default());
    one.set_threads(Threads::ONE);
    let mut all = tracked(Switches::default());
    all.set_threads(Threads::ALL.every_round());
    for r in [&mut one, &mut all] {
        r.insert(base.iter().map(Triple::as_ref));
        r.reason();
    }
    let count = |p: &str| one.triples().filter(|t| t.predicate.as_str() == p).count();
    // A few vocabulary types first (`owl:Thing a owl:Class`, ex:part's),
    // then five per instance (its branch and ex:Top), in interning order.
    let types = count(RDF_TYPE);
    let head = types - 5 * INSTANCES;
    assert!((1..=4).contains(&head), "{types} types");
    assert_eq!(count("http://example.org/part"), LINKS * (LINKS + 1) / 2);
    let mut mixed = 0;
    let mut step = |remove: Vec<Triple>, add: Vec<Triple>| {
        for r in [&mut one, &mut all] {
            r.remove(remove.iter().map(Triple::as_ref));
            r.insert(add.iter().map(Triple::as_ref));
            assert!(run(r), "no owl:sameAs: the changes are known");
        }
        let (a, b) = (one.last_changes().unwrap(), all.last_changes().unwrap());
        assert!(
            a.added().eq(b.added()) && a.removed().eq(b.removed()),
            "the same on both"
        );
        mixed += usize::from(a.added().len() > 0 && a.removed().len() > 0);
    };
    let moved = |classes: &mut [Option<(usize, usize)>], i: usize, level: usize| {
        let was = classes[i].unwrap();
        let now = (1 - was.0, level);
        classes[i] = Some(now);
        (typed(i, was), typed(i, now))
    };
    // Instance 2's types in the first block, 148's in a middle one, 290's
    // in the last full one (the pairs after it are compared one by one),
    // none at a block's end.
    let pinned = [2, 148, 290];
    let last = types / 32 - 1;
    for (i, block) in pinned.into_iter().zip([0, 23, last]) {
        let (first, end) = (head + 5 * i, head + 5 * i + 4);
        assert_eq!((first / 32, end / 32), (block, block), "instance {i}");
        assert!(
            !first.is_multiple_of(32) && !(end + 1).is_multiple_of(32),
            "instance {i}"
        );
    }
    for i in pinned {
        let (remove, add) = moved(&mut classes, i, 0);
        step(remove, add);
    }
    // The three back in one run.
    let (mut remove, mut add) = (Vec::new(), Vec::new());
    for i in pinned {
        let (r, a) = moved(&mut classes, i, 0);
        remove.extend(r);
        add.extend(a);
    }
    step(remove, add);
    for _ in 0..40 {
        let i = next(classes.len());
        let (remove, add) = match (next(6), classes[i]) {
            // A new instance, at the end of the table: incremental.
            (0, _) => {
                let class = (next(2), next(4));
                classes.push(Some(class));
                (Vec::new(), typed(classes.len() - 1, class))
            }
            // An instance without a class gets one: incremental.
            (_, None) => {
                classes[i] = Some((next(2), next(4)));
                (Vec::new(), typed(i, classes[i].unwrap()))
            }
            // A link, maybe one already inferred: incremental.
            (1, _) => {
                let (a, b) = new_link(&mut links, &mut next);
                (Vec::new(), link(a, b))
            }
            // An instance loses its class: a full run.
            (2, Some(class)) => {
                classes[i] = None;
                (typed(i, class), Vec::new())
            }
            // A link goes: a full run.
            (3, _) if !links.is_empty() => {
                let (a, b) = links.swap_remove(next(links.len()));
                (link(a, b), Vec::new())
            }
            // A link goes and another comes: a full run, the chain's pairs
            // lost and gained.
            (4, _) if !links.is_empty() => {
                let (a, b) = links.swap_remove(next(links.len()));
                let (c, d) = new_link(&mut links, &mut next);
                (link(a, b), link(c, d))
            }
            // An instance moves to the other branch: a full run, its types
            // lost and gained.
            _ => moved(&mut classes, i, next(4)),
        };
        step(remove, add);
    }
    assert!(mixed >= 10, "{mixed} runs both lost and gained");
}
