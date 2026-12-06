use oxrdf::{NamedNode, Triple};
use std::collections::BTreeSet;
use turbowl::{Cancel, Error, Format, Reasoner, Switch, Switches, Threads, profile};

const PREFIXES: &str = "@prefix ex: <http://example.org/> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .\n";

fn ex(name: &str) -> NamedNode {
    NamedNode::new(format!("http://example.org/{name}")).unwrap()
}

fn typed(subject: &str, class: &str) -> Triple {
    Triple::new(ex(subject), oxrdf::vocab::rdf::TYPE, ex(class))
}

/// The least budget the tests give a repair (`Reasoner::set_repair_floor`):
/// their closures are too small for the share a closure gets by default,
/// under which every removal runs in full. 4,096 steps for the work, after
/// the 512 the fixed work is counted at.
const FLOOR: usize = 4608;

/// A reasoner whose repairs get at least [`FLOOR`] steps.
fn repairing(switches: Switches) -> Reasoner {
    let mut r = Reasoner::with_switches(switches);
    r.set_repair_floor(FLOOR);
    r
}

fn loaded(text: &str, switches: Switches, threads: Threads) -> Reasoner {
    let mut r = repairing(switches);
    r.set_threads(threads);
    r.load_str(&format!("{PREFIXES}{text}"), Format::Turtle, None).unwrap();
    r.reason();
    r
}

fn closure(r: &Reasoner) -> BTreeSet<String> {
    r.triples().map(|t| t.to_string()).collect()
}

/// `r`, after removals, ends as `fresh`, a reasoner over the same base:
/// the closure, the diagnostics, and the proof of every inferred triple
/// and diagnostic.
fn assert_same(r: &Reasoner, fresh: &Reasoner) {
    assert_eq!(closure(r), closure(fresh), "the closure");
    assert_eq!(r.diagnostics(), fresh.diagnostics(), "the diagnostics");
    let (mine, theirs) = (r.explainer().unwrap(), fresh.explainer().unwrap());
    for t in fresh.inferred() {
        assert_eq!(mine.explain(t.as_ref()), theirs.explain(t.as_ref()), "the proof of {t}");
    }
    for d in fresh.diagnostics() {
        assert_eq!(
            mine.explain_diagnostic(d),
            theirs.explain_diagnostic(d),
            "the proof of {d:?}"
        );
    }
}

#[test]
fn a_small_deletion_starts_from_the_affected_facts() {
    let mut text = "ex:A rdfs:subClassOf ex:B . ex:x a ex:A .\n".to_owned();
    for i in 0..512 {
        text.push_str(&format!("ex:u{i} ex:p ex:v{i} .\n"));
    }
    let mut r = loaded(&text, Switches::default(), Threads::ONE);
    let removed = typed("x", "A");
    r.remove([removed.as_ref()]);
    let summary = r.reason();
    assert!(!closure(&r).contains(&typed("x", "B").to_string()));
    assert_eq!(summary.base + summary.inferred, r.triples().count());
    let profile = r.profile();
    let d = r.deletion_profile();
    assert_eq!(
        (d.fallback, d.removed, d.overdeleted, d.restored),
        (None, 1, 2, 0),
        "{d:?}"
    );
    assert!(d.passes > 0 && d.steps > 0 && d.steps <= d.budget, "{d:?}");
    assert!(profile.rounds.is_empty(), "nothing put back: no forward round");
}

#[test]
fn removing_an_assertion_with_another_grounded_proof_needs_no_retraction() {
    let mut r = loaded(
        "ex:A rdfs:subClassOf ex:B . ex:x a ex:A, ex:B .",
        Switches::default(),
        Threads::ONE,
    );
    let before = closure(&r);
    let fact = typed("x", "B");
    r.remove([fact.as_ref()]);
    assert_eq!(r.reason().rounds, 0);
    assert_eq!(closure(&r), before);
}

#[test]
fn alternate_derivations_survive_and_unsupported_cycles_disappear() {
    for threads in [Threads::ONE, Threads::ALL.every_round()] {
        for switches in [Switches::default(), Switches::complete()] {
            let schema = "ex:A rdfs:subClassOf ex:B . ex:B rdfs:subClassOf ex:A .
                          ex:C rdfs:subClassOf ex:B .";
            let mut r = loaded(&format!("{schema} ex:x a ex:A, ex:C ."), switches, threads);
            let a = typed("x", "A");
            let c = typed("x", "C");
            r.remove([a.as_ref(), a.as_ref()]);
            r.reason();
            assert_same(&r, &loaded(&format!("{schema} ex:x a ex:C ."), switches, threads));
            r.remove([c.as_ref()]);
            r.reason();
            assert_same(&r, &loaded(schema, switches, threads));
        }
    }
}

#[test]
fn deleting_an_absent_or_inferred_only_fact_changes_nothing() {
    let mut r = loaded(
        "ex:A rdfs:subClassOf ex:B . ex:x a ex:A .",
        Switches::default(),
        Threads::ONE,
    );
    let before = closure(&r);
    for fact in [typed("x", "B"), typed("absent", "A")] {
        r.remove([fact.as_ref()]);
        assert_eq!(r.reason().rounds, 0);
        assert_eq!(closure(&r), before);
    }
}

#[test]
fn pending_deletions_keep_reads_and_repeated_changes_match_a_fresh_run() {
    let schema = "ex:A rdfs:subClassOf ex:B .";
    let mut r = loaded(
        &format!("{schema} ex:x a ex:A . ex:y a ex:A ."),
        Switches::default(),
        Threads::ONE,
    );
    let before = closure(&r);
    let x = typed("x", "A");
    let y = typed("y", "A");
    r.remove([x.as_ref()]);
    r.remove([y.as_ref()]);
    assert_eq!(closure(&r), before);
    r.insert([x.as_ref()]);
    r.reason();
    assert_same(
        &r,
        &loaded(&format!("{schema} ex:x a ex:A ."), Switches::default(), Threads::ONE),
    );
}

#[test]
fn deleting_the_support_of_a_diagnostic_removes_it() {
    let schema = "ex:A owl:disjointWith ex:B .";
    let mut r = loaded(
        &format!("{schema} ex:x a ex:A, ex:B ."),
        Switches::default(),
        Threads::ONE,
    );
    assert!(!r.diagnostics().is_empty());
    let fact = typed("x", "B");
    r.remove([fact.as_ref()]);
    r.reason();
    assert!(r.diagnostics().is_empty());
    assert_same(
        &r,
        &loaded(&format!("{schema} ex:x a ex:A ."), Switches::default(), Threads::ONE),
    );
}

#[test]
fn property_chains_lists_and_schema_retractions_match_full_reasoning() {
    let cases = [
        (
            "ex:p a owl:TransitiveProperty . ex:a ex:p ex:b . ex:b ex:p ex:c . ex:c ex:p ex:a .",
            Triple::new(ex("a"), ex("p"), ex("b")),
        ),
        (
            "ex:p a owl:SymmetricProperty ; rdfs:domain ex:A ; rdfs:range ex:B ; owl:inverseOf ex:q . ex:a ex:p ex:b .",
            Triple::new(ex("a"), ex("p"), ex("b")),
        ),
        (
            "ex:r owl:propertyChainAxiom ex:l . ex:l rdf:first ex:p ; rdf:rest ex:m . ex:m rdf:first ex:q ; rdf:rest rdf:nil . ex:a ex:p ex:b . ex:b ex:q ex:c .",
            Triple::new(ex("a"), ex("p"), ex("b")),
        ),
        (
            "ex:C owl:intersectionOf ex:l . ex:l rdf:first ex:A ; rdf:rest ex:m . ex:m rdf:first ex:B ; rdf:rest rdf:nil . ex:x a ex:A, ex:B .",
            typed("x", "A"),
        ),
        (
            "ex:C owl:oneOf ex:l . ex:l rdf:first ex:x ; rdf:rest rdf:nil .",
            Triple::new(ex("l"), oxrdf::vocab::rdf::FIRST, ex("x")),
        ),
        (
            "ex:p rdfs:domain ex:A . ex:A rdfs:subClassOf ex:B . ex:x ex:p ex:y .",
            Triple::new(ex("p"), oxrdf::vocab::rdfs::DOMAIN, ex("A")),
        ),
    ];
    for (text, gone) in cases {
        for threads in [Threads::ONE, Threads::ALL.every_round()] {
            let switches = Switches::default().on(turbowl::Switch::Schema);
            let mut input = oxttl::TurtleParser::new()
                .for_reader(format!("{PREFIXES}{text}").as_bytes())
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            let mut r = repairing(switches);
            r.set_threads(threads);
            r.insert(input.iter().map(Triple::as_ref));
            r.reason();
            r.remove([gone.as_ref()]);
            r.reason();
            if text.contains("owl:propertyChainAxiom") {
                assert_eq!(
                    r.deletion_profile().fallback,
                    None,
                    "a short acyclic chain uses maintenance"
                );
            }
            input.retain(|t| *t != gone);
            let mut fresh = Reasoner::with_switches(switches);
            fresh.insert(input.iter().map(Triple::as_ref));
            fresh.reason();
            assert_same(&r, &fresh);
            assert_eq!(r.diagnostics(), fresh.diagnostics(), "{text}");
        }
    }
}

/// A snapshot taken between a removal and its run is of format 2, as
/// 0.2.0 to 0.2.3 write and read: it says a full run is due, and the
/// loaded reasoner runs in full to the same closure.
#[test]
fn a_snapshot_between_a_removal_and_its_run_says_a_full_run_is_due() {
    let input = [typed("x", "A"), typed("y", "A")];
    let mut r = repairing(Switches::default());
    r.load_str(&format!("{PREFIXES}ex:A rdfs:subClassOf ex:B ."), Format::Turtle, None)
        .unwrap();
    r.insert(input.iter().map(Triple::as_ref));
    r.reason();
    r.remove([input[0].as_ref()]);
    let mut bytes = Vec::new();
    r.write_snapshot(&mut bytes).unwrap();
    assert_eq!(bytes[8..12], 2u32.to_le_bytes(), "format 2");
    let mut restored = Reasoner::from_snapshot_bytes(&bytes).unwrap();
    assert_eq!(closure(&r), closure(&restored), "the reads before the run");
    let mut again = Vec::new();
    restored.write_snapshot(&mut again).unwrap();
    assert_eq!(again, bytes, "saving the loaded reasoner gives the same bytes");
    r.reason();
    assert_eq!(r.deletion_profile().fallback, None, "the saved reasoner repairs");
    restored.reason();
    assert_eq!(restored.deletion_profile().removed, 0, "the loaded one runs in full");
    assert!(restored.profile().rounds[0].delta > 2, "from the base and the facts");
    assert_eq!(closure(&r), closure(&restored));
    assert!(!closure(&restored).contains(&typed("x", "B").to_string()));
    // A snapshot of a reasoner with nothing pending loads as one: its next
    // removal is repaired.
    let mut current = Vec::new();
    restored.write_snapshot(&mut current).unwrap();
    let mut loaded = Reasoner::from_snapshot_bytes(&current).unwrap();
    loaded.set_repair_floor(FLOOR);
    loaded.remove([input[1].as_ref()]);
    loaded.reason();
    assert_eq!(loaded.deletion_profile().fallback, None, "repaired after a load");
    assert!(!closure(&loaded).contains(&typed("y", "B").to_string()));
}

/// A `set_base` that only removes is repaired.
#[test]
fn a_set_base_that_only_removes_is_repaired() {
    let input = [typed("x", "A"), typed("y", "A")];
    let mut r = repairing(Switches::default());
    r.load_str(&format!("{PREFIXES}ex:A rdfs:subClassOf ex:B ."), Format::Turtle, None)
        .unwrap();
    r.insert(input.iter().map(Triple::as_ref));
    r.reason();
    let kept: Vec<Triple> = r.triples().filter(|t| !t.to_string().contains("/x>")).collect();
    let schema: Vec<Triple> = kept.iter().filter(|t| t.subject == ex("A").into()).cloned().collect();
    assert!(r.set_base(schema.iter().chain([&input[1]]).map(Triple::as_ref)));
    r.reason();
    assert_eq!(r.deletion_profile().fallback, None, "repaired");
    assert!(!closure(&r).contains(&typed("x", "B").to_string()));
    assert!(closure(&r).contains(&typed("y", "B").to_string()));
    assert_eq!(r.reason().rounds, 0);
}

#[test]
fn removing_equality_support_splits_a_class_despite_a_stated_self_equality() {
    let schema = "ex:x ex:p ex:a, ex:b . ex:a owl:sameAs ex:a .";
    for switches in [Switches::default(), Switches::default().off(Switch::Equality)] {
        let mut r = loaded(
            &format!("{schema} ex:p a owl:FunctionalProperty ."),
            switches,
            Threads::ONE,
        );
        let fact = Triple::new(
            ex("p"),
            oxrdf::vocab::rdf::TYPE,
            NamedNode::new("http://www.w3.org/2002/07/owl#FunctionalProperty").unwrap(),
        );
        r.remove([fact.as_ref()]);
        r.reason();
        assert_same(&r, &loaded(schema, switches, Threads::ONE));
    }
}

#[test]
fn an_unrelated_deletion_keeps_findings_for_literals_hidden_by_equality() {
    let text = "ex:a owl:sameAs \"bad\"^^<http://www.w3.org/2001/XMLSchema#integer> .";
    let mut r = loaded(&format!("{text} ex:x ex:p ex:y ."), Switches::default(), Threads::ONE);
    let expected = r.diagnostics().to_vec();
    assert!(!expected.is_empty());
    let gone = Triple::new(ex("x"), ex("p"), ex("y"));
    r.remove([gone.as_ref()]);
    r.reason();
    assert_eq!(r.diagnostics(), expected);
    assert_same(&r, &loaded(text, Switches::default(), Threads::ONE));
}

#[test]
fn cancellation_during_deletion_leaves_a_recoverable_base() {
    let schema = "ex:A rdfs:subClassOf ex:B .";
    let mut r = loaded(&format!("{schema} ex:x a ex:A ."), Switches::default(), Threads::ONE);
    let fact = typed("x", "A");
    r.remove([fact.as_ref()]);
    let before = closure(&r);
    let pretripped = Cancel::new();
    pretripped.cancel();
    assert!(matches!(r.reason_cancellable(&pretripped), Err(Error::Cancelled)));
    assert_eq!(closure(&r), before);
    assert!(matches!(
        r.reason_cancellable(&profile::cancel_after(1)),
        Err(Error::Cancelled)
    ));
    assert_eq!(r.triples().count(), 0);
    r.reason();
    assert_same(&r, &loaded(schema, Switches::default(), Threads::ONE));
}

/// A removal from a store with any `owl:sameAs` class (here one unrelated
/// pair) takes the full run before any repair work, and ends as a fresh
/// run does.
#[test]
fn a_removal_beside_an_equality_class_runs_in_full() {
    let rest = "ex:j owl:sameAs ex:k . ex:A rdfs:subClassOf ex:B .";
    let mut r = loaded(&format!("{rest} ex:x a ex:A ."), Switches::default(), Threads::ONE);
    let gone = typed("x", "A");
    r.remove([gone.as_ref()]);
    r.reason();
    assert_eq!(r.deletion_profile().fallback, Some("equality"));
    assert_same(&r, &loaded(rest, Switches::default(), Threads::ONE));
}

/// A removal from a closure with findings takes the full run before any
/// repair work: the findings are not rescanned over the whole closure.
#[test]
fn a_removal_beside_a_finding_runs_in_full() {
    let rest = "ex:A owl:disjointWith ex:B . ex:y a ex:A, ex:B . ex:C rdfs:subClassOf ex:D .";
    let mut r = loaded(&format!("{rest} ex:x a ex:C ."), Switches::default(), Threads::ONE);
    assert!(!r.diagnostics().is_empty());
    let gone = typed("x", "C");
    r.remove([gone.as_ref()]);
    r.reason();
    assert_eq!(r.deletion_profile().fallback, Some("findings"));
    let fresh = loaded(rest, Switches::default(), Threads::ONE);
    assert_same(&r, &fresh);
    assert_eq!(r.diagnostics(), fresh.diagnostics());
}

/// The changes of the last run, as (added, removed) sets of strings, and
/// the true ones: the closure after against the closure before.
fn changes_and_truth(r: &Reasoner, before: &BTreeSet<String>) -> (Option<Delta>, Delta) {
    let after = closure(r);
    let truth = (
        after.difference(before).cloned().collect(),
        before.difference(&after).cloned().collect(),
    );
    let known = r.last_changes().map(|c| {
        (
            c.added().map(|t| t.to_string()).collect(),
            c.removed().map(|t| t.to_string()).collect(),
        )
    });
    (known, truth)
}

type Delta = (BTreeSet<String>, BTreeSet<String>);

/// A repair that gives up after it has overdeleted (here the survivor
/// queries over the someValuesFrom restrictions outgrow the work budget)
/// leaves the closure before intact: the full run that follows knows its
/// changes exactly.
#[test]
fn a_repair_that_gives_up_late_leaves_the_changes_exact() {
    let (m, d) = (5, 1800);
    let mut base = vec![typed("x", "A")];
    let iri = |s: &str| NamedNode::new(s).unwrap();
    for i in 0..m {
        let r = ex(&format!("R{i}"));
        base.push(Triple::new(
            ex("A"),
            iri("http://www.w3.org/2000/01/rdf-schema#subClassOf"),
            r.clone(),
        ));
        base.push(Triple::new(
            r.clone(),
            iri("http://www.w3.org/2002/07/owl#onProperty"),
            ex("p"),
        ));
        base.push(Triple::new(
            r,
            iri("http://www.w3.org/2002/07/owl#someValuesFrom"),
            ex("C"),
        ));
    }
    for j in 0..d {
        base.push(Triple::new(ex("x"), ex("p"), ex(&format!("y{j}"))));
        base.push(typed(&format!("z{j}"), "C"));
    }
    let mut r = repairing(Switches::default());
    r.insert(base.iter().map(Triple::as_ref));
    r.reason();
    r.track_changes(true);
    let before = closure(&r);
    r.remove([base[0].as_ref()]);
    r.reason();
    let d = r.deletion_profile();
    assert!(
        d.fallback == Some("budget") && d.overdeleted > 0,
        "gives up in the survivor pass: {d:?}"
    );
    let (known, truth) = changes_and_truth(&r, &before);
    assert_eq!(truth.1.len(), m + 1, "x loses its type A and the m restrictions");
    assert_eq!(known, Some(truth));
}

fn tracked(text: &str) -> Reasoner {
    let mut r = loaded(text, Switches::default(), Threads::ONE);
    r.track_changes(true);
    r
}

fn set(triples: &[Triple]) -> BTreeSet<String> {
    triples.iter().map(ToString::to_string).collect()
}

/// A repaired removal reports what left the closure (the removed
/// assertion and what followed from it alone) and adds nothing.
#[test]
fn a_repaired_removal_reports_its_removals() {
    let mut r = tracked("ex:A rdfs:subClassOf ex:B . ex:x a ex:A . ex:y a ex:A .");
    let before = closure(&r);
    let gone = typed("x", "A");
    r.remove([gone.as_ref()]);
    r.reason();
    assert_eq!(r.deletion_profile().fallback, None, "repaired");
    assert!(r.deletion_profile().overdeleted >= 2);
    let (known, truth) = changes_and_truth(&r, &before);
    assert_eq!(truth, (BTreeSet::new(), set(&[gone, typed("x", "B")])));
    assert_eq!(known, Some(truth));
}

/// A removed assertion that another proof keeps (here a subclass) is no
/// change to the closure: the changes are known and empty.
#[test]
fn a_removal_kept_by_another_proof_changes_nothing() {
    let mut r = tracked("ex:A rdfs:subClassOf ex:B . ex:x a ex:A, ex:B .");
    let gone = typed("x", "B");
    r.remove([gone.as_ref()]);
    r.reason();
    assert_eq!(r.deletion_profile().fallback, None, "repaired");
    assert_eq!(r.deletion_profile().overdeleted, 0, "kept by the backward proof");
    assert_eq!(r.deletion_profile().passes, 0, "no query for nothing overdeleted");
    let changes = r.last_changes().expect("known");
    assert!(changes.is_empty(), "{changes:?}");
}

/// A run after a large batch of removals gives back the room the batch
/// held while it was pending.
#[test]
fn a_run_after_removals_keeps_no_room_for_them() {
    let base = people(2000, 0);
    let mut r = fresh_of(&base);
    let other = r.profile().memory.other;
    let gone: Vec<Triple> = base.iter().filter(|t| t.predicate == ex("knows")).cloned().collect();
    r.remove(gone.iter().map(Triple::as_ref));
    assert!(r.profile().memory.other > other, "pending removals are held");
    r.reason();
    assert_eq!(r.profile().memory.other, other, "none after the run");
}

/// A triple that survives through a proof the backward check does not
/// take (an intersection, whose list is a helper relation) is overdeleted
/// and put back: no change.
#[test]
fn an_overdeleted_triple_put_back_is_no_change() {
    let text = "ex:C owl:intersectionOf ( ex:A ex:B ) . ex:x a ex:A, ex:B, ex:C . ex:y a ex:A .";
    let mut r = tracked(text);
    let before = closure(&r);
    let gone = typed("x", "C");
    r.remove([gone.as_ref()]);
    r.reason();
    let d = r.deletion_profile();
    assert_eq!(d.fallback, None, "repaired");
    assert!(d.overdeleted > 0 && d.restored > 0, "{d:?}");
    let (known, truth) = changes_and_truth(&r, &before);
    assert_eq!(truth, (BTreeSet::new(), BTreeSet::new()));
    assert_eq!(known, Some(truth));
}

/// The run after a repaired removal and a first load (one that adds
/// nothing) reports its changes unknown: the load switched inserted
/// look-alike blank labels.
#[test]
fn a_repair_after_a_first_load_reports_its_changes_unknown() {
    let mut r = repairing(Switches::default());
    r.track_changes(true);
    let b = oxrdf::BlankNode::new("b_1").unwrap();
    let schema = Triple::new(ex("A"), oxrdf::vocab::rdfs::SUB_CLASS_OF, ex("B"));
    let gone = Triple::new(b.clone(), oxrdf::vocab::rdf::TYPE, ex("A"));
    let kept = Triple::new(ex("y"), oxrdf::vocab::rdf::TYPE, ex("A"));
    r.insert([schema.as_ref(), gone.as_ref(), kept.as_ref()]);
    r.reason();
    r.remove([gone.as_ref()]);
    r.load_str("", Format::Turtle, None).unwrap();
    r.reason();
    assert_eq!(r.deletion_profile().fallback, None, "repaired");
    assert!(r.last_changes().is_none());
}

/// A cancelled repair keeps no result and knows no changes; the run after
/// it starts from the base, with no closure before it to diff.
#[test]
fn a_cancelled_repair_knows_no_changes() {
    let mut r = tracked("ex:A rdfs:subClassOf ex:B . ex:x a ex:A . ex:y a ex:A .");
    let gone = typed("x", "A");
    r.remove([gone.as_ref()]);
    assert!(matches!(
        r.reason_cancellable(&profile::cancel_after(1)),
        Err(Error::Cancelled)
    ));
    assert_eq!(r.triples().count(), 0, "no partial result");
    assert!(r.last_changes().is_none());
    r.reason();
    assert!(r.last_changes().is_none(), "no closure before");
    assert!(!closure(&r).contains(&typed("x", "B").to_string()));
}

/// A removal beside an `owl:sameAs` class runs in full; with the same
/// classes after it, its changes are known and exact.
#[test]
fn a_full_run_beside_an_equality_class_knows_its_changes() {
    let mut r = tracked("ex:j owl:sameAs ex:k . ex:A rdfs:subClassOf ex:B . ex:x a ex:A .");
    let before = closure(&r);
    let gone = typed("x", "A");
    r.remove([gone.as_ref()]);
    r.reason();
    assert_eq!(r.deletion_profile().fallback, Some("equality"));
    let (known, truth) = changes_and_truth(&r, &before);
    assert_eq!(truth, (BTreeSet::new(), set(&[gone, typed("x", "B")])));
    assert_eq!(known, Some(truth));
}

/// `n` people of a class under five more, and `pad` unrelated triples.
fn people(n: usize, pad: usize) -> Vec<Triple> {
    let iri = |s: &str| NamedNode::new(s).unwrap();
    let sub = iri("http://www.w3.org/2000/01/rdf-schema#subClassOf");
    let mut base = Vec::new();
    for k in 0..5 {
        let class = if k == 0 { ex("Person") } else { ex(&format!("K{k}")) };
        base.push(Triple::new(class, sub.clone(), ex(&format!("K{}", k + 1))));
    }
    for i in 0..n {
        base.push(typed(&format!("x{i}"), "Person"));
        base.push(Triple::new(
            ex(&format!("x{i}")),
            ex("knows"),
            ex(&format!("x{}", (i + 1) % n)),
        ));
    }
    for i in 0..pad {
        base.push(Triple::new(ex(&format!("u{i}")), ex("q"), ex(&format!("v{i}"))));
    }
    base
}

/// The same base reasoned afresh, for the closure and the diagnostics.
fn fresh_of(base: &[Triple]) -> Reasoner {
    let mut r = repairing(Switches::default());
    r.insert(base.iter().map(Triple::as_ref));
    r.reason();
    r
}

/// More removals than the repair's budget holds run in full at once,
/// before any repair work. Under the tests' floor the budget is 4,608
/// steps, 512 for the fixed work, and a removal is counted at 768: five
/// pass the gate, six do not.
#[test]
fn a_batch_beyond_the_budget_runs_in_full_at_once() {
    let base = people(400, 0);
    for (n, path) in [(5, None), (6, Some("cost"))] {
        let mut r = fresh_of(&base);
        r.track_changes(true);
        let before = closure(&r);
        let gone: Vec<Triple> = (0..n).map(|i| typed(&format!("x{i}"), "Person")).collect();
        r.remove(gone.iter().map(Triple::as_ref));
        r.reason();
        let d = r.deletion_profile();
        assert_eq!(d.fallback == Some("cost"), path.is_some(), "{n} removals: {d:?}");
        if path.is_some() {
            assert_eq!((d.steps, d.passes), (0, 0), "{n} removals: no work");
        }
        let kept: Vec<Triple> = base.iter().filter(|t| !gone.contains(t)).cloned().collect();
        assert_same(&r, &fresh_of(&kept));
        let (known, truth) = changes_and_truth(&r, &before);
        assert_eq!(known, Some(truth), "{n} removals");
    }
}

/// A closure whose budget (a fortieth of its RDF triples, or of four times
/// its inferred ones when that is fewer) does not hold the repair's fixed
/// work and one removal (512 + 768 steps) runs every removal in full at
/// once, a removal with no consequence too, as on 0.2.3: the repair would
/// cost about what so small or so inert a full run costs (an editor's
/// document, Brick with a building model, a store of mostly base triples).
#[test]
fn a_closure_whose_budget_holds_no_removal_runs_every_removal_in_full() {
    // (people, unrelated base triples): from 30 stored to about 49,000
    // stored with 35,000 inferred, and 67,000 stored with 5,000 inferred.
    for (n, pad) in [(10, 0), (400, 0), (200, 4000), (7000, 0), (1000, 60_000)] {
        let base = people(n, pad);
        let mut r = Reasoner::new();
        r.insert(base.iter().map(Triple::as_ref));
        r.reason();
        for gone in [typed("x0", "Person"), Triple::new(ex("x0"), ex("knows"), ex("x1"))] {
            r.remove([gone.as_ref()]);
            r.reason();
            let d = r.deletion_profile();
            assert_eq!((d.fallback, d.steps), (Some("cost"), 0), "{n}, {pad}: {gone}: {d:?}");
            assert!(d.budget < 512 + 768, "{d:?}");
        }
    }
}

/// Above it, on the default path, a removal with no consequence is
/// repaired, and the budget's first 512 steps go to the fixed work. A
/// large store of base triples keeps a budget of an eighth of them.
#[test]
fn a_closure_whose_budget_holds_a_removal_repairs_it() {
    // 63,000 stored with 45,000 inferred; 420,000 stored with 50 inferred.
    for (n, pad) in [(9000, 0), (10, 420_000)] {
        let base = people(n, pad);
        let mut r = Reasoner::new();
        r.insert(base.iter().map(Triple::as_ref));
        r.reason();
        let gone = Triple::new(ex("x0"), ex("knows"), ex("x1"));
        r.remove([gone.as_ref()]);
        r.reason();
        let d = r.deletion_profile();
        assert_eq!(d.fallback, None, "{n}, {pad}: {d:?}");
        assert!(d.budget >= 512 + 768 && d.steps > 512, "{n}, {pad}: {d:?}");
        let kept: Vec<Triple> = base.iter().filter(|t| **t != gone).cloned().collect();
        assert_same(&r, &fresh_of(&kept));
    }
}

/// A repair that would need more work than its budget (a share of the
/// stored closure) gives up as soon as the budget is spent, before the
/// store changes, and the full run takes over.
#[test]
fn a_repair_over_its_budget_gives_up() {
    // A small closure: the budget is the tests' floor, 4,096 steps after
    // the fixed work.
    let base = people(400, 0);
    let mut r = fresh_of(&base);
    // Each person loses six types; the budget holds fewer.
    let gone: Vec<Triple> = (0..5).map(|i| typed(&format!("x{i}"), "Person")).collect();
    r.remove(gone.iter().map(Triple::as_ref));
    r.reason();
    assert_eq!(r.deletion_profile().fallback, Some("budget"));
    let kept: Vec<Triple> = base.into_iter().filter(|t| !gone.contains(t)).collect();
    assert_same(&r, &fresh_of(&kept));
}

/// An explainer cache kept across a repaired removal (`explainer_with`)
/// gives the proofs a fresh reasoner gives: the cache built on the closure
/// before is not reused for the closure after.
#[test]
fn an_explainer_cache_across_a_repair_gives_a_fresh_reasoners_proofs() {
    let rest = "ex:A rdfs:subClassOf ex:B . ex:B rdfs:subClassOf ex:C . ex:D rdfs:subClassOf ex:B .
                ex:y a ex:A . ex:x a ex:D .";
    let mut r = loaded(&format!("{rest} ex:x a ex:A ."), Switches::default(), Threads::ONE);
    let goal = typed("x", "C");
    let explainer = r.explainer().unwrap();
    assert!(explainer.explain(goal.as_ref()).is_some());
    let cache = explainer.into_cache();
    let gone = typed("x", "A");
    r.remove([gone.as_ref()]);
    r.reason();
    assert_eq!(r.deletion_profile().fallback, None, "repaired");
    let fresh = loaded(rest, Switches::default(), Threads::ONE);
    let (mine, theirs) = (r.explainer_with(cache).unwrap(), fresh.explainer().unwrap());
    for t in fresh.inferred() {
        assert_eq!(mine.explain(t.as_ref()), theirs.explain(t.as_ref()), "the proof of {t}");
    }
    let removed = turbowl::Statement {
        subject: ex("x").into(),
        predicate: oxrdf::vocab::rdf::TYPE.into_owned().into(),
        object: ex("A").into(),
    };
    let proof = mine.explain(goal.as_ref()).unwrap();
    assert!(proof.leaves().all(|leaf| *leaf != removed), "{proof}");
}

/// `Profile` keeps the fields of 0.2.3, so that an embedder's exhaustive
/// pattern or struct literal still compiles; the repair's counts are read
/// with `Reasoner::deletion_profile`.
#[test]
fn the_profile_keeps_the_fields_of_0_2_3() {
    let r = loaded(
        "ex:A rdfs:subClassOf ex:B . ex:x a ex:A .",
        Switches::default(),
        Threads::ONE,
    );
    let profile::Profile {
        families,
        rounds,
        steps,
        memory,
    } = r.profile();
    let again = profile::Profile {
        families,
        rounds,
        steps,
        memory,
    };
    assert_eq!(again.families, r.profile().families);
}
