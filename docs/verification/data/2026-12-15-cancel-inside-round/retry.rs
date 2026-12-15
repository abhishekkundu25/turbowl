use std::time::{Duration, Instant};
use turbowl::{Cancel, Error, Format, Reasoner};

#[test]
fn retry_same_chain() {
    let mut source = String::from(
        "@prefix ex: <http://example.org/> .\nex:p a <http://www.w3.org/2002/07/owl#TransitiveProperty> .\n",
    );
    for i in 0..8000 {
        source.push_str(&format!("ex:n{i} ex:p ex:n{} .\n", i + 1));
    }
    let load = || {
        let mut r = Reasoner::new();
        r.load_str(&source, Format::Turtle, None).unwrap();
        r
    };
    let mut retry = load();
    let deadline = Instant::now() + Duration::from_millis(25);
    let cancel = Cancel::with_check(move || Instant::now() >= deadline);
    assert!(matches!(retry.reason_cancellable(&cancel), Err(Error::Cancelled)));
    assert!(deadline.elapsed() <= Duration::from_millis(50));
    assert_eq!(retry.triples().count(), 0);
    assert!(retry.diagnostics().is_empty());
    assert!(matches!(retry.explainer(), Err(Error::NotReasoned)));
    let mut fresh = load();
    let actual = retry.reason();
    assert_eq!(actual, fresh.reason());
    assert!(retry.triples().eq(fresh.triples()));
    assert_eq!(retry.diagnostics(), fresh.diagnostics());
    println!("{actual:?}");
    for (i, round) in retry.profile().rounds.iter().enumerate() {
        println!("round {}: {} ns, {} recent", i + 1, round.ns, round.delta);
    }
}
