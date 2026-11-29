//! A caller's blank nodes through the public interface: with no document
//! started, an inserted blank node is written with exactly the label it was
//! given, even one shaped like a document node's (`b_1`), in every read
//! (`triples`, `inferred`, `last_changes`, a snapshot) and in every lookup
//! (`explain`, `remove`). Once a document is started, such a label is
//! written with `_0` appended (`b_1_0`), so that it never takes the label
//! of a document's node.

use oxrdf::{BlankNode, NamedNode, Triple};
use std::collections::{BTreeSet, HashSet};
use turbowl::Reasoner;

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const SUB_CLASS_OF: &str = "http://www.w3.org/2000/01/rdf-schema#subClassOf";
const SUB_PROPERTY_OF: &str = "http://www.w3.org/2000/01/rdf-schema#subPropertyOf";

fn ex(local: &str) -> NamedNode {
    NamedNode::new_unchecked(format!("http://example.org/{local}"))
}

fn iri(text: &str) -> NamedNode {
    NamedNode::new_unchecked(text)
}

fn blank(label: &str) -> BlankNode {
    BlankNode::new_unchecked(label)
}

fn a(subject: &BlankNode, class: &str) -> Triple {
    Triple::new(subject.clone(), iri(RDF_TYPE), ex(class))
}

fn strings(triples: impl Iterator<Item = Triple>) -> BTreeSet<String> {
    triples.map(|t| t.to_string()).collect()
}

/// `ex:Dog rdfs:subClassOf ex:Animal` and `ex:owner rdfs:subPropertyOf
/// ex:keeper`, reasoned once with tracking on, so that the next run's
/// changes are known.
fn schema() -> Reasoner {
    let mut r = Reasoner::new();
    r.track_changes(true);
    r.insert([
        Triple::new(ex("Dog"), iri(SUB_CLASS_OF), ex("Animal")).as_ref(),
        Triple::new(ex("owner"), iri(SUB_PROPERTY_OF), ex("keeper")).as_ref(),
    ]);
    r.reason();
    r
}

#[test]
fn with_no_document_a_callers_label_comes_back_as_given() {
    let b = blank("b_1");
    let mut r = schema();
    r.insert([a(&b, "Dog").as_ref()]);
    r.reason();

    let animal = a(&b, "Animal");
    let inferred: HashSet<Triple> = r.inferred().collect();
    assert!(inferred.contains(&animal), "{:#?}", strings(r.inferred()));
    let all = strings(r.triples());
    assert!(all.contains(&a(&b, "Dog").to_string()), "{all:#?}");
    assert!(all.iter().all(|t| !t.contains("b_1_0")), "{all:#?}");

    let changes = r.last_changes().expect("a tracked run after a non-empty closure");
    let added: HashSet<Triple> = changes.added().collect();
    assert_eq!(added, HashSet::from([a(&b, "Dog"), animal.clone()]));

    let proof = r.explain(animal.as_ref()).expect("reasoned");
    assert!(proof.is_some(), "the inferred triple is found by `_:b_1`");

    // Removing the base triple by the same label takes the inferred one with it.
    r.remove([a(&b, "Dog").as_ref()]);
    r.reason();
    assert!(!r.triples().any(|t| t == animal), "{:#?}", strings(r.triples()));
    let changes = r.last_changes().expect("the full run's changes are known");
    let removed: HashSet<Triple> = changes.removed().collect();
    assert_eq!(removed, HashSet::from([a(&b, "Dog"), animal]));
}

#[test]
fn with_no_document_a_callers_label_in_object_position_comes_back_as_given() {
    let o = blank("o_2");
    let mut r = schema();
    r.insert([Triple::new(ex("rex"), ex("owner"), o.clone()).as_ref()]);
    r.reason();

    let keeper = Triple::new(ex("rex"), ex("keeper"), o.clone());
    assert!(r.inferred().any(|t| t == keeper), "{:#?}", strings(r.inferred()));
    let added: HashSet<Triple> = r.last_changes().expect("tracked").added().collect();
    assert!(added.contains(&keeper), "{added:#?}");
    assert!(r.explain(keeper.as_ref()).expect("reasoned").is_some());
}

/// Every look-alike of a document label, and labels a document label could
/// be confused with once `_0` is stripped, come back as they went in.
#[test]
fn with_no_document_every_label_shape_comes_back_as_given() {
    let labels = ["b", "b_1", "b_1_0", "x_0", "_7", "a_10", "b_01", "b__2"];
    let mut r = Reasoner::new();
    let base: Vec<Triple> = labels.iter().map(|l| Triple::new(blank(l), ex("p"), ex("o"))).collect();
    r.insert(base.iter().map(Triple::as_ref));
    r.reason();
    let blank_subjects = strings(r.triples().filter(|t| t.subject.is_blank_node()));
    assert_eq!(blank_subjects, strings(base.iter().cloned()));
    for t in &base {
        assert!(r.explain(t.as_ref()).expect("reasoned").is_some(), "{t}");
    }
}

#[test]
fn a_snapshot_with_no_document_keeps_a_callers_labels() {
    let b = blank("b_1");
    let mut r = schema();
    r.insert([a(&b, "Dog").as_ref()]);
    r.reason();
    let mut bytes = Vec::new();
    r.write_snapshot(&mut bytes).expect("a snapshot in memory");
    let mut back = Reasoner::from_snapshot_bytes(&bytes).expect("the snapshot loads");
    assert_eq!(strings(back.triples()), strings(r.triples()));
    let animal = a(&b, "Animal");
    assert!(back.inferred().any(|t| t == animal));
    assert!(back.explain(animal.as_ref()).expect("reasoned").is_some());
    back.remove([a(&b, "Dog").as_ref()]);
    back.reason();
    assert!(
        !back.triples().any(|t| t == animal),
        "the loaded reasoner reaches `_:b_1`"
    );
}

#[cfg(feature = "io")]
mod with_a_document {
    use super::*;
    use turbowl::Format;

    const DOCUMENT: &str = "_:b <http://example.org/p> <http://example.org/o> .";

    /// The rule of a reasoner with documents, unchanged: a caller's `b_1`
    /// is written `b_1_0`, apart from the document's `_:b`, written `b_1`.
    #[test]
    fn a_callers_look_alike_label_gets_a_suffix() {
        let mut r = schema();
        r.load_str(DOCUMENT, Format::NTriples, None).unwrap();
        r.insert([a(&blank("b_1"), "Dog").as_ref()]);
        r.reason();
        let all = strings(r.triples());
        assert!(all.contains(&a(&blank("b_1_0"), "Animal").to_string()), "{all:#?}");
        assert!(
            all.contains("_:b_1 <http://example.org/p> <http://example.org/o>"),
            "{all:#?}"
        );
        let added = strings(r.last_changes().expect("tracked").added());
        assert!(added.contains(&a(&blank("b_1_0"), "Animal").to_string()), "{added:#?}");
        let proof = r.explain(a(&blank("b_1_0"), "Animal").as_ref()).expect("reasoned");
        assert!(proof.is_some());
    }

    /// A caller's node inserted before the first document is written as
    /// given until a document is started, then by the rule with documents:
    /// the label switches once, when the first document starts. `remove`
    /// names it as `insert` did.
    #[test]
    fn the_first_document_switches_a_look_alike_label_once() {
        let b = blank("b_1");
        let mut r = schema();
        r.insert([a(&b, "Dog").as_ref()]);
        r.reason();
        assert!(r.inferred().any(|t| t == a(&b, "Animal")));

        r.load_str(DOCUMENT, Format::NTriples, None).unwrap();
        r.reason();
        let all = strings(r.triples());
        assert!(all.contains(&a(&blank("b_1_0"), "Animal").to_string()), "{all:#?}");
        assert!(
            all.contains("_:b_1 <http://example.org/p> <http://example.org/o>"),
            "{all:#?}"
        );
        let proof = r.explain(a(&blank("b_1_0"), "Animal").as_ref()).expect("reasoned");
        assert!(proof.is_some());
        assert!(r.explain(a(&b, "Animal").as_ref()).expect("reasoned").is_none());

        r.remove([a(&b, "Dog").as_ref()]);
        r.reason();
        let all = strings(r.triples());
        assert!(all.iter().all(|t| !t.contains("b_1_0")), "{all:#?}");
    }

    #[test]
    fn a_snapshot_with_a_document_keeps_the_suffix() {
        let mut r = schema();
        r.load_str(DOCUMENT, Format::NTriples, None).unwrap();
        r.insert([a(&blank("b_1"), "Dog").as_ref()]);
        r.reason();
        let mut bytes = Vec::new();
        r.write_snapshot(&mut bytes).expect("a snapshot in memory");
        let back = Reasoner::from_snapshot_bytes(&bytes).expect("the snapshot loads");
        let all = strings(back.triples());
        assert_eq!(all, strings(r.triples()));
        assert!(all.contains(&a(&blank("b_1_0"), "Animal").to_string()), "{all:#?}");
    }
}

#[cfg(feature = "rdf-12")]
mod in_a_triple_term {
    use super::*;
    use oxrdf::Term;

    /// `ex:a ex:says <<( _:b_1 ex:p <<( ex:s ex:p _:c_2 )>> )>>`.
    fn says() -> Triple {
        let inner: Term = Triple::new(ex("s"), ex("p"), blank("c_2")).into();
        let quoted: Term = Triple::new(blank("b_1"), ex("p"), inner).into();
        Triple::new(ex("a"), ex("says"), quoted)
    }

    fn reasoned() -> Reasoner {
        let mut r = Reasoner::new();
        r.track_changes(true);
        r.insert([Triple::new(ex("says"), iri(SUB_PROPERTY_OF), ex("states")).as_ref()]);
        r.reason();
        r.insert([says().as_ref()]);
        r.reason();
        r
    }

    fn states() -> Triple {
        Triple::new(ex("a"), ex("states"), says().object)
    }

    #[test]
    fn with_no_document_a_callers_labels_inside_come_back_as_given() {
        let r = reasoned();
        assert!(r.inferred().any(|t| t == states()), "{:#?}", strings(r.inferred()));
        assert!(r.triples().any(|t| t == says()), "{:#?}", strings(r.triples()));
        let added: HashSet<Triple> = r.last_changes().expect("tracked").added().collect();
        assert_eq!(added, HashSet::from([says(), states()]));
        assert!(r.explain(states().as_ref()).expect("reasoned").is_some());
    }

    #[test]
    fn a_snapshot_with_no_document_keeps_the_labels_inside() {
        let r = reasoned();
        let mut bytes = Vec::new();
        r.write_snapshot(&mut bytes).expect("a snapshot in memory");
        let mut back = Reasoner::from_snapshot_bytes(&bytes).expect("the snapshot loads");
        assert_eq!(strings(back.triples()), strings(r.triples()));
        assert!(back.explain(states().as_ref()).expect("reasoned").is_some());
        back.remove([says().as_ref()]);
        back.reason();
        assert!(!back.triples().any(|t| t == states()), "{:#?}", strings(back.triples()));
    }

    /// The first document switches the labels inside a caller's triple
    /// term too, so that it stays apart from the document's look-alike
    /// `<<( _:b ex:p <<( ex:s ex:p _:c )>> )>>`, written with `b_1`, `c_1`.
    #[cfg(feature = "io")]
    #[test]
    fn the_first_document_switches_the_labels_inside_once() {
        use turbowl::Format;
        let mut r = reasoned();
        // `ex:a ex:says <<( _:b ex:p <<( ex:s ex:p _:c )>> )>>`.
        let document = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:ex="http://example.org/" rdf:version="1.2">
  <rdf:Description rdf:about="http://example.org/a">
    <ex:says rdf:parseType="Triple">
      <rdf:Description rdf:nodeID="b">
        <ex:p rdf:parseType="Triple">
          <rdf:Description rdf:about="http://example.org/s"><ex:p rdf:nodeID="c"/></rdf:Description>
        </ex:p>
      </rdf:Description>
    </ex:says>
  </rdf:Description>
</rdf:RDF>"#;
        r.load_str(document, Format::RdfXml, None).unwrap();
        r.reason();
        let all = strings(r.triples());
        let caller = "<http://example.org/a> <http://example.org/states> <<( _:b_1_0 <http://example.org/p> \
                      <<( <http://example.org/s> <http://example.org/p> _:c_2_0 )>> )>>";
        let from_document = "<http://example.org/a> <http://example.org/states> <<( _:b_1 <http://example.org/p> \
                             <<( <http://example.org/s> <http://example.org/p> _:c_1 )>> )>>";
        assert!(all.contains(caller), "{all:#?}");
        assert!(all.contains(from_document), "{all:#?}");
        let found = r.triples().find(|t| t.to_string() == caller).expect("listed");
        assert!(r.explain(found.as_ref()).expect("reasoned").is_some());

        // `remove` names the caller's term as `insert` did.
        r.remove([says().as_ref()]);
        r.reason();
        let all = strings(r.triples());
        assert!(!all.contains(caller), "{all:#?}");
        assert!(all.contains(from_document), "{all:#?}");
    }
}

/// The first load switches a caller's look-alike labels to the `_0` form,
/// so an embedder's copy kept by the changes no longer names the same
/// nodes: the run after that load reports unknown changes (read whole), and
/// the run after it is known again.
#[cfg(feature = "io")]
#[test]
fn the_run_after_the_first_load_switches_labels_reports_unknown_changes() {
    let mut r = schema();
    let b = blank("b_1");
    r.insert([a(&b, "Dog").as_ref()]);
    r.reason();
    assert!(r.last_changes().is_some(), "known before any document");
    r.load_str(
        "<http://example.org/s> <http://example.org/p> _:b .",
        turbowl::Format::NTriples,
        None,
    )
    .unwrap();
    r.reason();
    assert!(
        r.last_changes().is_none(),
        "labels switched at the first load: the changes are unknown"
    );
    r.insert([Triple::new(ex("t"), iri(RDF_TYPE), ex("Dog")).as_ref()]);
    r.reason();
    assert!(r.last_changes().is_some(), "known again on the next run");
}

/// A first load with nothing to relabel keeps the changes known.
#[cfg(feature = "io")]
#[test]
fn a_first_load_with_no_look_alike_label_keeps_the_changes_known() {
    let mut r = schema();
    r.insert([a(&blank("b"), "Dog").as_ref()]);
    r.reason();
    r.load_str(
        "<http://example.org/s> <http://example.org/p> _:b .",
        turbowl::Format::NTriples,
        None,
    )
    .unwrap();
    r.reason();
    assert!(r.last_changes().is_some());
}

/// The first document read from a file switches the labels too.
#[cfg(feature = "io")]
#[test]
fn the_first_file_load_also_reports_unknown_changes() {
    let mut r = schema();
    r.insert([a(&blank("b_1"), "Dog").as_ref()]);
    r.reason();
    let dir = std::env::temp_dir().join(format!("turbowl-caller-blanks-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("one.nt");
    std::fs::write(&path, "<http://example.org/s> <http://example.org/p> _:b .\n").unwrap();
    r.load_file(&path).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    r.reason();
    assert!(r.last_changes().is_none(), "a file load is a first document too");
}

/// A first load that adds no new triple leaves the run with nothing to do,
/// and the labels still switched: that run reports unknown changes too.
#[cfg(feature = "io")]
#[test]
fn a_first_load_with_nothing_new_still_reports_unknown_changes() {
    let mut r = schema();
    let b = blank("b_1");
    r.insert([a(&b, "Dog").as_ref()]);
    r.reason();
    // A document holding only a triple the base already has.
    r.load_str(
        "<http://example.org/Dog> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <http://example.org/Animal> .",
        turbowl::Format::NTriples,
        None,
    )
    .unwrap();
    r.reason();
    assert!(r.last_changes().is_none(), "the labels switched with nothing to run");
}
