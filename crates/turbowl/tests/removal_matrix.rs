//! Removals, family by family: for each rule that concludes a triple, one
//! case where the conclusion keeps another proof and one where it loses
//! its last (a cascade), over an empty canon and beside an unrelated
//! `owl:sameAs` pair. Each run must take the path the case names (the
//! repair, or the full run and why), and must end as a fresh reasoner over
//! the same base does: the closure, the diagnostics, the proof of every
//! inferred triple and diagnostic, and the changes of the run.

use oxrdf::Triple;
use std::collections::BTreeSet;
use turbowl::{Reasoner, Switch, Switches};

const PREFIXES: &str = "@prefix ex: <http://example.org/> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";

fn parse(text: &str) -> Vec<Triple> {
    oxttl::TurtleParser::new()
        .for_reader(format!("{PREFIXES}{text}").as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap_or_else(|e| panic!("{text}: {e}"))
}

fn closure(r: &Reasoner) -> BTreeSet<String> {
    r.triples().map(|t| t.to_string()).collect()
}

/// One case: the base, the triple removed, a triple that gives the
/// conclusions another proof, and the path the run must take with an
/// empty canon (`None`: the repair).
struct Case {
    name: &'static str,
    switches: Switches,
    base: &'static str,
    removed: &'static str,
    alternate: &'static str,
    path: Option<&'static str>,
    /// The full run is due only after some repair work (steps spent), not
    /// at the gate before it.
    late: bool,
}

fn case(name: &'static str, base: &'static str, removed: &'static str, alternate: &'static str) -> Case {
    Case {
        name,
        switches: Switches::default(),
        base,
        removed,
        alternate,
        path: None,
        late: false,
    }
}

fn run(c: &Case, alternate: bool, canon: bool) {
    let label = format!(
        "{} ({}, {})",
        c.name,
        if alternate { "another proof" } else { "the last proof" },
        if canon { "beside a sameAs pair" } else { "empty canon" }
    );
    let mut text = c.base.to_owned();
    if alternate {
        text.push_str(c.alternate);
    }
    if canon {
        text.push_str(" ex:j owl:sameAs ex:k .");
    }
    let base = parse(&text);
    let removed = parse(c.removed);
    let mut r = Reasoner::with_switches(c.switches);
    // These closures are too small for a repair's default budget. The
    // floor is high, so that each case takes the path it names whatever
    // the repair costs: the matrix checks what a repair gives, and
    // `tests/removals.rs` checks the budget.
    r.set_repair_floor(1 << 16);
    r.insert(base.iter().map(Triple::as_ref));
    r.reason();
    r.track_changes(true);
    let before = closure(&r);
    r.remove(removed.iter().map(Triple::as_ref));
    r.reason();

    let path = r.deletion_profile().fallback;
    let want = if canon { Some("equality") } else { c.path };
    assert_eq!(path, want, "{label}: the path ({:?})", r.deletion_profile());
    if c.late && !canon {
        assert!(r.deletion_profile().steps > 0, "{label}: after some work");
    }

    let kept: Vec<Triple> = base.into_iter().filter(|t| !removed.contains(t)).collect();
    let mut fresh = Reasoner::with_switches(c.switches);
    fresh.insert(kept.iter().map(Triple::as_ref));
    fresh.reason();
    let after = closure(&r);
    assert_eq!(after, closure(&fresh), "{label}: the closure");
    assert_eq!(r.diagnostics(), fresh.diagnostics(), "{label}: the diagnostics");

    let (mine, theirs) = (r.explainer().unwrap(), fresh.explainer().unwrap());
    for t in fresh.inferred() {
        assert_eq!(
            mine.explain(t.as_ref()),
            theirs.explain(t.as_ref()),
            "{label}: the proof of {t}"
        );
    }
    for d in fresh.diagnostics() {
        assert_eq!(
            mine.explain_diagnostic(d),
            theirs.explain_diagnostic(d),
            "{label}: the proof of {d:?}"
        );
    }

    let truth: (BTreeSet<String>, BTreeSet<String>) = (
        after.difference(&before).cloned().collect(),
        before.difference(&after).cloned().collect(),
    );
    match r.last_changes() {
        Some(c) => {
            let known = (
                c.added().map(|t| t.to_string()).collect(),
                c.removed().map(|t| t.to_string()).collect(),
            );
            assert_eq!(known, truth, "{label}: the changes");
        }
        None => assert!(path.is_some(), "{label}: a repaired run knows its changes"),
    }
}

fn check(cases: &[Case]) {
    for c in cases {
        for alternate in [true, false] {
            for canon in [false, true] {
                run(c, alternate, canon);
            }
        }
    }
}

#[test]
fn class_rules() {
    check(&[
        case(
            "cax-sco",
            "ex:A rdfs:subClassOf ex:B . ex:B rdfs:subClassOf ex:C . ex:x a ex:A .",
            "ex:x a ex:A .",
            " ex:D rdfs:subClassOf ex:B . ex:x a ex:D .",
        ),
        case(
            "cax-eqc1",
            "ex:A owl:equivalentClass ex:B . ex:B rdfs:subClassOf ex:C . ex:x a ex:A .",
            "ex:x a ex:A .",
            " ex:x a ex:B .",
        ),
        case(
            "cax-eqc2",
            "ex:A owl:equivalentClass ex:B . ex:A rdfs:subClassOf ex:C . ex:x a ex:B .",
            "ex:x a ex:B .",
            " ex:x a ex:A .",
        ),
        case(
            "cls-int1",
            "ex:C owl:intersectionOf ( ex:A ex:B ) . ex:C rdfs:subClassOf ex:D . ex:x a ex:A, ex:B .",
            "ex:x a ex:A .",
            " ex:E rdfs:subClassOf ex:C . ex:x a ex:E .",
        ),
        case(
            "cls-int2",
            "ex:C owl:intersectionOf ( ex:A ex:B ) . ex:A rdfs:subClassOf ex:D . ex:x a ex:C .",
            "ex:x a ex:C .",
            " ex:x a ex:A .",
        ),
        case(
            "cls-uni",
            "ex:C owl:unionOf ( ex:A ex:B ) . ex:C rdfs:subClassOf ex:D . ex:x a ex:A .",
            "ex:x a ex:A .",
            " ex:x a ex:B .",
        ),
        case(
            "cls-svf1",
            "ex:R owl:onProperty ex:p ; owl:someValuesFrom ex:C . ex:R rdfs:subClassOf ex:D .
             ex:x ex:p ex:y . ex:y a ex:C .",
            "ex:y a ex:C .",
            " ex:x ex:p ex:z . ex:z a ex:C .",
        ),
        case(
            "cls-svf2",
            "ex:R owl:onProperty ex:p ; owl:someValuesFrom owl:Thing . ex:x ex:p ex:y .",
            "ex:x ex:p ex:y .",
            " ex:x ex:p ex:z .",
        ),
        case(
            "cls-avf",
            "ex:R owl:onProperty ex:p ; owl:allValuesFrom ex:C . ex:C rdfs:subClassOf ex:D .
             ex:x a ex:R ; ex:p ex:y .",
            "ex:x a ex:R .",
            " ex:y a ex:C .",
        ),
        case(
            "cls-hv1",
            "ex:R owl:onProperty ex:p ; owl:hasValue ex:v . ex:x a ex:R .",
            "ex:x a ex:R .",
            " ex:x ex:p ex:v .",
        ),
        case(
            "cls-hv2",
            "ex:R owl:onProperty ex:p ; owl:hasValue ex:v . ex:R rdfs:subClassOf ex:D . ex:x ex:p ex:v .",
            "ex:x ex:p ex:v .",
            " ex:x a ex:R .",
        ),
        case(
            "cls-oo",
            "ex:C owl:oneOf ex:l . ex:l rdf:first ex:a ; rdf:rest ex:m . ex:m rdf:first ex:b ; rdf:rest rdf:nil .",
            "ex:l rdf:first ex:a .",
            " ex:a a ex:C .",
        ),
        case(
            "lists with a shared tail",
            "ex:C owl:intersectionOf ex:l1 . ex:D owl:intersectionOf ex:l2 .
             ex:l1 rdf:first ex:A ; rdf:rest ex:t . ex:l2 rdf:first ex:B ; rdf:rest ex:t .
             ex:t rdf:first ex:E ; rdf:rest rdf:nil . ex:x a ex:A, ex:B, ex:E .",
            "ex:t rdf:first ex:E .",
            " ex:x a ex:C .",
        ),
        case(
            "a list with a cyclic tail",
            "ex:C owl:unionOf ex:l . ex:l rdf:first ex:A ; rdf:rest ex:m . ex:m rdf:first ex:B ; rdf:rest ex:l .
             ex:D owl:unionOf ( ex:A ) . ex:x a ex:A .",
            "ex:x a ex:A .",
            " ex:x a ex:B .",
        ),
    ]);
}

#[test]
fn property_rules() {
    check(&[
        case(
            "prp-dom",
            "ex:p rdfs:domain ex:D . ex:D rdfs:subClassOf ex:E . ex:x ex:p ex:y .",
            "ex:x ex:p ex:y .",
            " ex:x ex:p ex:z .",
        ),
        case(
            "prp-rng",
            "ex:p rdfs:range ex:D . ex:D rdfs:subClassOf ex:E . ex:x ex:p ex:y .",
            "ex:x ex:p ex:y .",
            " ex:z ex:p ex:y .",
        ),
        case(
            "prp-spo1",
            "ex:p rdfs:subPropertyOf ex:q . ex:q rdfs:domain ex:D . ex:x ex:p ex:y .",
            "ex:x ex:p ex:y .",
            " ex:r rdfs:subPropertyOf ex:q . ex:x ex:r ex:y .",
        ),
        case(
            "prp-eqp1",
            "ex:p owl:equivalentProperty ex:q . ex:q rdfs:domain ex:D . ex:x ex:p ex:y .",
            "ex:x ex:p ex:y .",
            " ex:x ex:q ex:y .",
        ),
        case(
            "prp-eqp2",
            "ex:p owl:equivalentProperty ex:q . ex:p rdfs:domain ex:D . ex:x ex:q ex:y .",
            "ex:x ex:q ex:y .",
            " ex:x ex:p ex:y .",
        ),
        case(
            "prp-inv1",
            "ex:p owl:inverseOf ex:q . ex:q rdfs:domain ex:D . ex:x ex:p ex:y .",
            "ex:x ex:p ex:y .",
            " ex:y ex:q ex:x .",
        ),
        case(
            "prp-inv2",
            "ex:p owl:inverseOf ex:q . ex:p rdfs:domain ex:D . ex:y ex:q ex:x .",
            "ex:y ex:q ex:x .",
            " ex:x ex:p ex:y .",
        ),
        case(
            "prp-symp",
            "ex:p a owl:SymmetricProperty ; rdfs:range ex:D . ex:x ex:p ex:y .",
            "ex:x ex:p ex:y .",
            " ex:y ex:p ex:x .",
        ),
        case(
            "prp-trp",
            "ex:p a owl:TransitiveProperty . ex:a ex:p ex:b . ex:b ex:p ex:c . ex:c ex:p ex:d .",
            "ex:a ex:p ex:b .",
            " ex:a ex:p ex:c .",
        ),
        case(
            "prp-trp, a cycle",
            "ex:p a owl:TransitiveProperty . ex:a ex:p ex:b . ex:b ex:p ex:c . ex:c ex:p ex:a .",
            "ex:c ex:p ex:a .",
            " ex:c ex:p ex:b . ex:b ex:p ex:a .",
        ),
        case(
            "prp-spo2",
            "ex:r owl:propertyChainAxiom ( ex:p ex:q ) . ex:r rdfs:range ex:D . ex:a ex:p ex:b . ex:b ex:q ex:c .",
            "ex:a ex:p ex:b .",
            " ex:a ex:p ex:b2 . ex:b2 ex:q ex:c .",
        ),
        case(
            "a generalized head: a literal subject",
            "ex:p owl:inverseOf ex:q . ex:p rdfs:range ex:D . ex:x ex:p \"v\" .",
            "ex:x ex:p \"v\" .",
            " ex:y ex:p \"v\" .",
        ),
    ]);
}

#[test]
fn schema_rules() {
    let schema = Switches::default().on(Switch::Schema);
    check(&[
        Case {
            switches: schema,
            ..case(
                "scm-sco",
                "ex:A rdfs:subClassOf ex:B . ex:B rdfs:subClassOf ex:C . ex:x a ex:A .",
                "ex:A rdfs:subClassOf ex:B .",
                " ex:A rdfs:subClassOf ex:D . ex:D rdfs:subClassOf ex:C .",
            )
        },
        Case {
            switches: schema,
            ..case(
                "scm-dom1, scm-rng1",
                "ex:p rdfs:domain ex:A ; rdfs:range ex:A . ex:A rdfs:subClassOf ex:B .",
                "ex:A rdfs:subClassOf ex:B .",
                " ex:p rdfs:domain ex:B ; rdfs:range ex:B .",
            )
        },
        Case {
            switches: schema,
            ..case(
                "scm-spo, scm-dom2",
                "ex:p rdfs:subPropertyOf ex:q . ex:q rdfs:subPropertyOf ex:r . ex:r rdfs:domain ex:D .",
                "ex:p rdfs:subPropertyOf ex:q .",
                " ex:p rdfs:subPropertyOf ex:r .",
            )
        },
        Case {
            switches: schema,
            ..case(
                "scm-int, scm-uni, a list cell",
                "ex:C owl:intersectionOf ex:l . ex:U owl:unionOf ex:l .
                 ex:l rdf:first ex:A ; rdf:rest ex:m . ex:m rdf:first ex:B ; rdf:rest rdf:nil .",
                "ex:m rdf:first ex:B .",
                " ex:C rdfs:subClassOf ex:B . ex:B rdfs:subClassOf ex:U .",
            )
        },
        Case {
            switches: schema,
            ..case(
                "scm-int, the axiom",
                "ex:C owl:intersectionOf ex:l . ex:U owl:unionOf ex:l .
                 ex:l rdf:first ex:A ; rdf:rest ex:m . ex:m rdf:first ex:B ; rdf:rest rdf:nil .",
                "ex:C owl:intersectionOf ex:l .",
                " ex:C rdfs:subClassOf ex:A, ex:B .",
            )
        },
        Case {
            switches: schema,
            ..case(
                "scm-uni, the axiom",
                "ex:C owl:intersectionOf ex:l . ex:U owl:unionOf ex:l .
                 ex:l rdf:first ex:A ; rdf:rest ex:m . ex:m rdf:first ex:B ; rdf:rest rdf:nil .",
                "ex:U owl:unionOf ex:l .",
                " ex:A rdfs:subClassOf ex:U . ex:B rdfs:subClassOf ex:U .",
            )
        },
    ]);
}

/// Keys and maximum cardinalities make terms equal: a removal beside the
/// class they made runs in full before any work. A functional property
/// whose subject has one value makes that value `owl:sameAs` itself, no
/// class: the repair gives up on that head, after some work.
#[test]
fn equality_rules() {
    let identity = Switches::default().on(Switch::Identity);
    check(&[
        Case {
            switches: identity,
            path: Some("equality"),
            ..case(
                "prp-key",
                "ex:C owl:hasKey ( ex:k ) . ex:x a ex:C ; ex:k ex:v . ex:y a ex:C ; ex:k ex:v .",
                "ex:y ex:k ex:v .",
                " ex:y ex:k ex:w . ex:x ex:k ex:w .",
            )
        },
        Case {
            switches: identity,
            path: Some("equality"),
            ..case(
                "cls-maxc2",
                "ex:R owl:maxCardinality \"1\"^^xsd:nonNegativeInteger ; owl:onProperty ex:p .
                 ex:x a ex:R ; ex:p ex:a, ex:b .",
                "ex:x ex:p ex:b .",
                " ex:y a ex:R ; ex:p ex:a, ex:b .",
            )
        },
        Case {
            path: Some("equality"),
            ..case(
                "prp-fp",
                "ex:p a owl:FunctionalProperty . ex:x ex:p ex:a, ex:b .",
                "ex:x ex:p ex:b .",
                " ex:y ex:p ex:a, ex:b .",
            )
        },
        Case {
            path: Some("equality"),
            late: true,
            ..case(
                "prp-fp, a self-equality",
                "ex:p a owl:FunctionalProperty . ex:x ex:p ex:a .",
                "ex:x ex:p ex:a .",
                " ex:y ex:p ex:a .",
            )
        },
    ]);
}

/// A finding in the closure sends the removal to the full run, the loss of
/// the finding's last witness included.
#[test]
fn findings() {
    check(&[
        Case {
            path: Some("findings"),
            ..case(
                "cax-dw, its last witness",
                "ex:A owl:disjointWith ex:B . ex:x a ex:A, ex:B .",
                "ex:x a ex:B .",
                " ex:C rdfs:subClassOf ex:B . ex:x a ex:C .",
            )
        },
        Case {
            path: Some("findings"),
            switches: Switches::default().on(Switch::Identity),
            ..case(
                "cls-maxc1",
                "ex:R owl:maxCardinality \"0\"^^xsd:nonNegativeInteger ; owl:onProperty ex:p .
                 ex:x a ex:R ; ex:p ex:a .",
                "ex:x ex:p ex:a .",
                " ex:x ex:p ex:b .",
            )
        },
    ]);
}
