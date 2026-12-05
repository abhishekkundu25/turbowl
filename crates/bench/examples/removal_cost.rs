//! What a removal costs, on one input: batches of random base triples
//! removed before one `reason()`, and the undo of a trial (one triple
//! inserted and reasoned, then removed and reasoned). Each case starts from
//! a reasoner that inserted the input and reasoned once, in this process;
//! only the `reason()` after the change is timed (`remove` apart).
//!
//! ```sh
//! cargo run --release --locked -p turbowl-bench --example removal_cost -- \
//!     target/bench-data/univ-bench.ttl target/bench-data/lubm-v1-1.ttl \
//!     --runs 5 --sizes 1,10,100,1000 [--track] [--check]
//! ```
//!
//! The LUBM inputs are the bench's generated ones (`--only lubm-1` writes
//! them under `target/bench-data/`). Compare a case with the same case on
//! another build, not with `full`: a removal's full run reasons over a
//! smaller base. `--check` compares the first run of each case with a fresh
//! reasoner over the same base (closure and diagnostics, by count and an
//! order-free fingerprint) and, with `--track`, checks the changes.
//! Wall-clock times on one thread: indicative unless the machine is quiet.

use oxrdf::{NamedNode, Triple};
use serde_json::json;
use std::collections::BTreeSet;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::Instant;
use turbowl::{Reasoner, Threads};

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

fn read(path: &Path) -> Vec<Triple> {
    let file = std::fs::File::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    oxttl::TurtleParser::new()
        .for_reader(std::io::BufReader::new(file))
        .collect::<Result<Vec<_>, _>>()
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The closure's size and an order-free fingerprint of it, and the
/// diagnostics, so that two reasoners compare without holding two sets.
fn state(r: &Reasoner) -> (usize, u64, Vec<String>) {
    let (mut n, mut sum) = (0usize, 0u64);
    for t in r.triples() {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        t.to_string().hash(&mut h);
        sum = sum.wrapping_add(h.finish());
        n += 1;
    }
    let mut d: Vec<String> = r
        .diagnostics()
        .iter()
        .map(|d| format!("{} {:?}", d.code, d.terms))
        .collect();
    d.sort();
    (n, sum, d)
}

fn fresh<'a>(base: impl Iterator<Item = &'a Triple>, track: bool) -> Reasoner {
    let mut r = Reasoner::new();
    r.set_threads(Threads::ONE);
    r.insert(base.map(Triple::as_ref));
    r.track_changes(track);
    r
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1e3
}

/// The path a run took: repaired, or why it ran in full, and its rounds.
fn path(r: &Reasoner) -> String {
    let p = r.profile();
    format!("{:?} rounds {}", p.deletion, p.rounds.len())
}

fn main() {
    if cfg!(debug_assertions) {
        eprintln!("build in release mode");
        std::process::exit(2);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|a| a == name);
    let value = |name: &str| args.iter().position(|a| a == name).map(|i| args[i + 1].clone());
    let runs: usize = value("--runs").map_or(5, |v| v.parse().unwrap());
    let sizes: Vec<usize> = value("--sizes")
        .unwrap_or_else(|| "1,10,100,1000".into())
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().unwrap())
        .collect();
    let (track, check) = (flag("--track"), flag("--check"));
    let files: Vec<&String> = args
        .iter()
        .enumerate()
        .filter(|&(i, a)| !a.starts_with("--") && (i == 0 || !matches!(args[i - 1].as_str(), "--runs" | "--sizes")))
        .map(|(_, a)| a)
        .collect();
    let base: Vec<Triple> = files.iter().flat_map(|f| read(Path::new(f.as_str()))).collect();
    let reasoned = || {
        let mut r = fresh(base.iter(), track);
        let s = r.reason();
        (r, s.base + s.inferred)
    };

    let mut full = Vec::new();
    let mut closure = 0;
    for _ in 0..runs {
        let mut r = fresh(base.iter(), track);
        let start = Instant::now();
        let s = r.reason();
        full.push(ms(start));
        closure = s.base + s.inferred;
    }
    let full_ms = median(full.clone());
    println!(
        "{}",
        json!({"case": "full", "base": base.len(), "closure": closure, "median_ms": full_ms, "runs_ms": full,
               "track": track})
    );

    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for &k in &sizes {
        let (mut times, mut removes, mut paths) = (Vec::new(), Vec::new(), Vec::new());
        for run in 0..runs {
            let mut chosen = BTreeSet::new();
            while chosen.len() < k.min(base.len()) {
                chosen.insert(rng.below(base.len()));
            }
            let (mut r, before) = reasoned();
            let start = Instant::now();
            r.remove(chosen.iter().map(|&i| base[i].as_ref()));
            removes.push(ms(start));
            let start = Instant::now();
            r.reason();
            times.push(ms(start));
            paths.push(path(&r));
            if check && run == 0 {
                let mut f = fresh(
                    base.iter()
                        .enumerate()
                        .filter(|(i, _)| !chosen.contains(i))
                        .map(|(_, t)| t),
                    false,
                );
                f.reason();
                let expected = state(&f);
                drop(f);
                assert_eq!(state(&r), expected, "removing {k}: the closure of a fresh run");
                if track {
                    let c = r.last_changes().expect("known");
                    assert_eq!(c.added().len(), 0, "removing {k}: nothing added");
                    assert_eq!(
                        before - c.removed().len(),
                        expected.0,
                        "removing {k}: the count removed"
                    );
                }
            }
        }
        let m = median(times.clone());
        println!(
            "{}",
            json!({"case": format!("remove-{k}"), "median_ms": m, "max_ms": times.iter().copied().fold(0.0, f64::max),
                   "ratio_to_full": m / full_ms, "runs_ms": times, "remove_call_ms": median(removes),
                   "paths": paths, "checked": check})
        );
    }

    // The undo of a trial: a graduate student of the input also made a full
    // professor, with the types that follow (professor, faculty, employee).
    let rdf_type = NamedNode::new("http://www.w3.org/1999/02/22-rdf-syntax-ns#type").unwrap();
    let ub = |name: &str| NamedNode::new(format!("http://example.org/univ-bench#{name}")).unwrap();
    let student = base
        .iter()
        .find(|t| t.predicate == rdf_type && t.object == ub("GraduateStudent").into())
        .map(|t| t.subject.clone())
        .expect("a graduate student");
    let trial = Triple::new(student, rdf_type, ub("FullProfessor"));
    let (mut commit, mut undo, mut paths) = (Vec::new(), Vec::new(), Vec::new());
    for run in 0..runs {
        let (mut r, before) = reasoned();
        r.insert([trial.as_ref()]);
        let start = Instant::now();
        r.reason();
        commit.push(ms(start));
        let trial_closure = r.triples().count();
        r.remove([trial.as_ref()]);
        let start = Instant::now();
        r.reason();
        undo.push(ms(start));
        paths.push(path(&r));
        if check && run == 0 {
            assert!(trial_closure > before + 1, "the trial has consequences");
            let mut f = fresh(base.iter(), false);
            f.reason();
            assert_eq!(state(&r), state(&f), "the undo of a trial: the closure of a fresh run");
            if track {
                let c = r.last_changes().expect("known");
                assert_eq!(c.added().len(), 0);
                assert_eq!(c.removed().len(), trial_closure - before, "the trial's consequences go");
            }
        }
    }
    let m = median(undo.clone());
    println!(
        "{}",
        json!({"case": "trial-undo", "trial": trial.to_string(), "commit_median_ms": median(commit.clone()),
               "commit_ms": commit, "median_ms": m, "ratio_to_full": m / full_ms, "runs_ms": undo,
               "paths": paths, "checked": check})
    );
}
