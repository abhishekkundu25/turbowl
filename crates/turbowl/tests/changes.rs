//! What a run changed, through the public interface, where the unit tests
//! in `src/changes/tests.rs` do not reach: when a run gives up on knowing
//! its changes although the classes did not change, and what the recorded
//! changes keep.

use oxrdf::vocab::{rdf, xsd};
use oxrdf::{Literal, NamedNode, Triple};
use std::collections::HashSet;
use turbowl::{Reasoner, Switch, Switches};

/// The OWL terms the tests use.
mod owl {
    use oxrdf::NamedNodeRef;
    pub const SAME_AS: NamedNodeRef<'_> = NamedNodeRef::new_unchecked("http://www.w3.org/2002/07/owl#sameAs");
    pub const FUNCTIONAL_PROPERTY: NamedNodeRef<'_> =
        NamedNodeRef::new_unchecked("http://www.w3.org/2002/07/owl#FunctionalProperty");
    pub const INVERSE_OF: NamedNodeRef<'_> = NamedNodeRef::new_unchecked("http://www.w3.org/2002/07/owl#inverseOf");
    pub const PROPERTY_CHAIN_AXIOM: NamedNodeRef<'_> =
        NamedNodeRef::new_unchecked("http://www.w3.org/2002/07/owl#propertyChainAxiom");
}

fn ex(local: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("http://example.org/{local}"))
}

fn closure(r: &Reasoner) -> HashSet<Triple> {
    r.triples().collect()
}

/// A full run whose `owl:sameAs` classes are those of the run before, but
/// whose rebuilt canon picked other representatives for them, does not
/// know its changes: `None`, and the closure read again is the one a fresh
/// reasoner gives. The promise is about representatives, not classes.
#[test]
fn a_rebuild_that_picks_other_representatives_falls_back_to_a_read() {
    let marker = Triple::new(ex("a"), ex("p"), ex("b"));
    let bc = Triple::new(ex("b"), owl::SAME_AS, ex("c"));
    let ab = Triple::new(ex("a"), owl::SAME_AS, ex("b"));
    let mut r = Reasoner::new();
    r.insert([marker.as_ref()]);
    r.reason();
    r.track_changes(true);
    // b and c first, then a: the incremental runs make the class {a, b, c}
    // around b's or c's representative.
    r.insert([bc.as_ref()]);
    r.reason();
    r.insert([ab.as_ref()]);
    r.reason();
    let classes = |r: &Reasoner| -> HashSet<Triple> { r.triples().filter(|t| t.predicate == owl::SAME_AS).collect() };
    let before = classes(&r);
    // The full run rebuilds the canon from the base, where a comes first.
    r.remove([marker.as_ref()]);
    r.reason();
    assert_eq!(classes(&r), before, "the same classes");
    assert!(
        r.last_changes().is_none(),
        "other representatives: the changes are not known"
    );
    let mut fresh = Reasoner::new();
    fresh.insert([bc.as_ref(), ab.as_ref()]);
    fresh.reason();
    assert_eq!(closure(&r), closure(&fresh), "the closure read again");
    assert!(!closure(&r).contains(&marker));
}

/// A stored tuple about classes of literals stands for many generalized
/// triples (a literal subject), none of which is a change: the recorded
/// changes neither hold them nor keep room for them. The bytes the changes
/// hold do not grow with the classes.
#[test]
fn the_changes_keep_no_generalized_triple_and_no_spare_room() {
    let changes_bytes = |n: usize| {
        let mut r = Reasoner::with_switches(Switches::default().off(Switch::Checks));
        let f = ex("f");
        let mut base = vec![
            Triple::new(f.clone(), rdf::TYPE, owl::FUNCTIONAL_PROPERTY),
            Triple::new(f.clone(), owl::INVERSE_OF, ex("inv")),
            Triple::new(ex("head"), rdf::FIRST, ex("inv")),
            Triple::new(ex("head"), rdf::REST, ex("tail")),
            Triple::new(ex("tail"), rdf::FIRST, f.clone()),
            Triple::new(ex("tail"), rdf::REST, rdf::NIL),
        ];
        // n forms of the integer 1, made equal by the functional property;
        // ex:inv gives each a literal subject.
        for i in 0..n {
            let one = Literal::new_typed_literal(format!("{}1", "0".repeat(i)), xsd::INTEGER);
            base.push(Triple::new(ex("s"), f.clone(), one));
        }
        r.insert(base.iter().map(Triple::as_ref));
        r.reason();
        r.track_changes(true);
        // The chain inv then f: each form "through" each form, all
        // generalized; only the axiom is an RDF triple.
        let axiom = Triple::new(ex("through"), owl::PROPERTY_CHAIN_AXIOM, ex("head"));
        r.insert([axiom.as_ref()]);
        r.reason();
        let changes = r.last_changes().expect("no class merged: known");
        assert_eq!(changes.added().collect::<Vec<_>>(), vec![axiom], "n = {n}");
        assert_eq!(changes.removed().len(), 0, "n = {n}");
        assert_eq!(
            format!("{changes:?}"),
            "Changes { added: 1, removed: 0 }",
            "the counts, not the reasoner"
        );
        let with_changes = r.profile().memory.other;
        r.track_changes(false);
        with_changes - r.profile().memory.other
    };
    let small = changes_bytes(4);
    let large = changes_bytes(128);
    assert_eq!(large, small, "the bytes the changes hold, 128 forms against 4");
    assert!(small <= 64, "one triple's changes hold {small} bytes");
}
