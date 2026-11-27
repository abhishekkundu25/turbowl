//! What a run changed in the closure, for an embedder that keeps its own
//! copy of the closure (TurboKG's inferred layer) and would otherwise read
//! all of it again after each run ([`Reasoner::track_changes`],
//! [`Reasoner::last_changes`]).
//!
//! # What is recorded
//!
//! The RDF triples of the closure as the reads give them
//! ([`Reasoner::triples`]: each stored triple expanded to the members of
//! its terms' classes, eq-ref's on-read triples included, generalized
//! triples left out) that the run added, and those it removed. Base and
//! inferred alike: a triple of the closure is a triple of the closure, and
//! the embedder tells them apart with its own base.
//!
//! The changes are computed in representatives, then expanded, so the work
//! is the change's, not the closure's, in two cases:
//!
//! - **An incremental run that merged no class** (no new `owl:sameAs`
//!   between terms not yet equal): every tuple it added to the store was in
//!   exactly one round's delta, which the run walks anyway. The deltas'
//!   tuples are copied as they go by; the canon did not change, so a stored
//!   tuple that was not in a delta stands for what it stood for. An
//!   incremental run removes nothing from the store.
//! - **A full run** (after a removal or a change of switches) **whose
//!   classes are those of the run before** (none, unless the base says
//!   `owl:sameAs`): the store before the run is kept aside until the run
//!   ends, and each predicate's sorted pairs are diffed against the new
//!   ones, a merge of two sorted lists per predicate (a table's batches
//!   merged first), the predicates on the workers. That is linear in the
//!   stored closure, in term ids, with no term decoded: on LUBM-10 with
//!   the univ-bench schema (1.9 M stored pairs) it took about 2 ms on all
//!   cores beside a full run of 20 to 40 ms (2026-11-27, an M-series Mac
//!   at a load average of 4 to 5, so indicative; one pass over the pairs,
//!   merging them as they were read, took about 10 ms). The old store is
//!   held while the new one fills, so a tracked full run peaks at about
//!   twice the store's memory.
//!
//! eq-ref on read (switch `trivial`) is a list of representatives
//! ([`trivial::same_as_itself`](crate::rules::trivial::same_as_itself)),
//! disjoint from the store, recomputed after each run: the two lists are
//! diffed too, each against the other side's store.
//!
//! Otherwise the changes are not known, and [`Reasoner::last_changes`] is
//! `None`: the run before held no closure (the first run, after
//! [`Reasoner::clear`] or a cancelled run, every triple is new), an
//! incremental run merged a class or restarted (a merge changes what
//! untouched stored triples stand for, and no delta shows it), a full run
//! ended with other classes than the run before (an `owl:sameAs` removed or
//! added), or tracking was off. The embedder then reads the closure again.

use crate::Reasoner;
use crate::engine::{Canon, Pair, Store, Variable, Workers};
use crate::term::{Dictionary, TermId};
use oxrdf::Triple;
use std::borrow::Cow;

/// What a run changed in the closure: the RDF triples added and removed,
/// as term ids, each list sorted, the two disjoint.
#[derive(Debug, Default)]
pub(crate) struct Recorded {
    pub(crate) added: Vec<[u32; 3]>,
    pub(crate) removed: Vec<[u32; 3]>,
}

impl Recorded {
    /// The bytes the lists hold.
    pub(crate) fn bytes(&self) -> usize {
        crate::profile::vec_bytes(&self.added) + crate::profile::vec_bytes(&self.removed)
    }
}

/// What the last run changed in the closure ([`Reasoner::last_changes`]).
///
/// [`Changes::added`] gives the triples of the closure that were not in
/// the closure of the run before, [`Changes::removed`] the triples of the
/// closure of the run before that are not in this one: so the closure
/// before, without the removed triples and with the added ones, is the
/// closure [`Reasoner::triples`] gives now. Base and inferred triples
/// alike, as [`Reasoner::triples`] gives them (with `owl:sameAs` expanded,
/// generalized triples left out), each once, sorted by term id (the same
/// order at any thread count).
#[derive(Debug, Clone, Copy)]
pub struct Changes<'a> {
    reasoner: &'a Reasoner,
    recorded: &'a Recorded,
}

impl<'a> Changes<'a> {
    pub(crate) fn new(reasoner: &'a Reasoner, recorded: &'a Recorded) -> Self {
        Self { reasoner, recorded }
    }

    /// The triples the run added to the closure.
    pub fn added(&self) -> impl ExactSizeIterator<Item = Triple> + 'a {
        let r = self.reasoner;
        self.recorded.added.iter().map(move |&t| r.recorded_triple(t))
    }

    /// The triples the run removed from the closure.
    pub fn removed(&self) -> impl ExactSizeIterator<Item = Triple> + 'a {
        let r = self.reasoner;
        self.recorded.removed.iter().map(move |&t| r.recorded_triple(t))
    }

    /// True when the run changed nothing in the closure.
    pub fn is_empty(&self) -> bool {
        self.recorded.added.is_empty() && self.recorded.removed.is_empty()
    }
}

/// The changes of an incremental run that merged no class: `new` holds
/// every tuple the run's deltas held (so none the store held before),
/// `store` the store after it. `before` and `after` are eq-ref's lists
/// before and after the run (sorted representatives).
pub(crate) fn incremental(
    mut new: Vec<[u32; 3]>,
    before: &[u32],
    after: &[u32],
    store: &Store,
    terms: &Dictionary,
) -> Recorded {
    new.sort_unstable();
    debug_assert!(new.windows(2).all(|w| w[0] < w[1]), "each tuple is new once");
    let canon = store.canon();
    let held = |t: [u32; 3]| store.contains(t[0], t[1], t[2]);
    let was_held = |t: [u32; 3]| held(t) && new.binary_search(&t).is_err();
    let sides = Sides {
        same: canon.find(crate::term::vocab::OWL_SAME_AS.0),
        before,
        after,
        held_before: &was_held,
        held_after: &held,
    };
    let (added, removed) = sides.stored_changes(&new, &[]);
    expand(canon, terms, added, removed)
}

/// The changes of a full run from `old`, the store of the run before
/// (eq-ref's list `before`), to `store` (list `after`); `None` when their
/// classes differ, or `old` held nothing.
pub(crate) fn full(
    old: &Store,
    before: &[u32],
    store: &Store,
    after: &[u32],
    terms: &Dictionary,
    workers: &Workers,
) -> Option<Recorded> {
    if old.is_empty() || !same_classes(old.canon(), store.canon()) {
        return None;
    }
    let canon = store.canon();
    // A job per predicate of either store, the jobs on the workers.
    let mut old_tables: Vec<(u32, &Variable<Pair>)> = old.tables().map(|(p, t)| (p, t.by_subject())).collect();
    let mut new_tables: Vec<(u32, &Variable<Pair>)> = store.tables().map(|(p, t)| (p, t.by_subject())).collect();
    old_tables.sort_unstable_by_key(|t| t.0);
    new_tables.sort_unstable_by_key(|t| t.0);
    let mut jobs: Vec<Job<'_>> = Vec::with_capacity(new_tables.len());
    let mut old_tables = old_tables.into_iter().peekable();
    for (p, table) in new_tables {
        jobs.extend(
            std::iter::from_fn(|| old_tables.next_if(|t| t.0 < p)).map(|(q, gone)| Job::new(q, Some(gone), None)),
        );
        let was = old_tables.next_if(|t| t.0 == p).map(|t| t.1);
        jobs.push(Job::new(p, was, Some(table)));
    }
    jobs.extend(old_tables.map(|(q, gone)| Job::new(q, Some(gone), None)));
    workers.for_each(&mut jobs, Job::run);
    let mut gained: Vec<[u32; 3]> = jobs.iter_mut().flat_map(|j| std::mem::take(&mut j.gained)).collect();
    let mut lost: Vec<[u32; 3]> = jobs.iter_mut().flat_map(|j| std::mem::take(&mut j.lost)).collect();
    gained.sort_unstable();
    lost.sort_unstable();
    let held_before = |t: [u32; 3]| old.contains(t[0], t[1], t[2]);
    let held_after = |t: [u32; 3]| store.contains(t[0], t[1], t[2]);
    let sides = Sides {
        same: canon.find(crate::term::vocab::OWL_SAME_AS.0),
        before,
        after,
        held_before: &held_before,
        held_after: &held_after,
    };
    let (added, removed) = sides.stored_changes(&gained, &lost);
    Some(expand(canon, terms, added, removed))
}

/// True when the two canons make the same ids equal, with the same
/// representatives.
fn same_classes(a: &Canon, b: &Canon) -> bool {
    if a.is_empty() && b.is_empty() {
        return true;
    }
    let n = a.rep().len().max(b.rep().len()) as u32;
    (0..n).all(|id| a.find(id) == b.find(id))
}

/// One predicate's diff: its pairs in the store before and after.
struct Job<'a> {
    p: u32,
    old: Option<&'a Variable<Pair>>,
    new: Option<&'a Variable<Pair>>,
    gained: Vec<[u32; 3]>,
    lost: Vec<[u32; 3]>,
}

impl<'a> Job<'a> {
    fn new(p: u32, old: Option<&'a Variable<Pair>>, new: Option<&'a Variable<Pair>>) -> Self {
        Self {
            p,
            old,
            new,
            gained: Vec::new(),
            lost: Vec::new(),
        }
    }

    /// Pushes the triples the store after holds and the one before does
    /// not to `gained`, and the reverse to `lost`; both sorted.
    fn run(&mut self) {
        let p = self.p;
        let (old, new) = (sorted(self.old), sorted(self.new));
        let (old, new) = (&old[..], &new[..]);
        // Mostly equal: blocks of equal pairs are skipped whole.
        const BLOCK: usize = 32;
        let (mut i, mut j) = (0, 0);
        while i < old.len() && j < new.len() {
            if i + BLOCK <= old.len() && j + BLOCK <= new.len() && old[i..i + BLOCK] == new[j..j + BLOCK] {
                i += BLOCK;
                j += BLOCK;
                continue;
            }
            match old[i].cmp(&new[j]) {
                std::cmp::Ordering::Equal => {
                    i += 1;
                    j += 1;
                }
                std::cmp::Ordering::Less => {
                    self.lost.push([old[i].0, p, old[i].1]);
                    i += 1;
                }
                std::cmp::Ordering::Greater => {
                    self.gained.push([new[j].0, p, new[j].1]);
                    j += 1;
                }
            }
        }
        self.lost.extend(old[i..].iter().map(|&(s, o)| [s, p, o]));
        self.gained.extend(new[j..].iter().map(|&(s, o)| [s, p, o]));
    }
}

/// A table's pairs, sorted: its one part as it is, or its parts (sorted,
/// disjoint, O(log n) of them, each at least twice the next) merged, the
/// smallest first.
fn sorted(v: Option<&Variable<Pair>>) -> Cow<'_, [Pair]> {
    let Some(v) = v else {
        return Cow::Borrowed(&[]);
    };
    let mut parts: Vec<&[Pair]> = v.parts().collect();
    match parts.len() {
        0 => Cow::Borrowed(&[]),
        1 => Cow::Borrowed(parts[0]),
        _ => {
            parts.sort_unstable_by_key(|part| part.len());
            let mut all: Vec<Pair> = parts[0].to_vec();
            for part in &parts[1..] {
                all = merge(&all, part);
            }
            Cow::Owned(all)
        }
    }
}

/// The union of two sorted, disjoint slices.
fn merge(a: &[Pair], b: &[Pair]) -> Vec<Pair> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] < b[j] {
            out.push(a[i]);
            i += 1;
        } else {
            out.push(b[j]);
            j += 1;
        }
    }
    out.extend_from_slice(&a[i..]);
    out.extend_from_slice(&b[j..]);
    out
}

/// The two sides of a run in representatives, under one canon: what each
/// store holds, and eq-ref's list on each side (`r owl:sameAs r` for each
/// `r`, never a stored tuple of the same side).
struct Sides<'a> {
    /// The representative of `owl:sameAs`.
    same: u32,
    before: &'a [u32],
    after: &'a [u32],
    held_before: &'a dyn Fn([u32; 3]) -> bool,
    held_after: &'a dyn Fn([u32; 3]) -> bool,
}

impl Sides<'_> {
    /// The stored-level changes, eq-ref's included, from `gained` (the
    /// tuples the store after holds and the one before does not) and `lost`
    /// (the reverse), both sorted.
    fn stored_changes(&self, gained: &[[u32; 3]], lost: &[[u32; 3]]) -> (Vec<[u32; 3]>, Vec<[u32; 3]>) {
        let listed =
            |list: &[u32], t: &[u32; 3]| t[1] == self.same && t[0] == t[2] && list.binary_search(&t[0]).is_ok();
        let itself = |r: u32| [r, self.same, r];
        let mut added: Vec<[u32; 3]> = gained.iter().filter(|t| !listed(self.before, t)).copied().collect();
        added.extend(
            self.after
                .iter()
                .filter(|r| self.before.binary_search(r).is_err())
                .map(|&r| itself(r))
                .filter(|&t| !(self.held_before)(t)),
        );
        let mut removed: Vec<[u32; 3]> = lost.iter().filter(|t| !listed(self.after, t)).copied().collect();
        removed.extend(
            self.before
                .iter()
                .filter(|r| self.after.binary_search(r).is_err())
                .map(|&r| itself(r))
                .filter(|&t| !(self.held_after)(t)),
        );
        (added, removed)
    }
}

/// The RDF triples the stored `added` and `removed` stand for under
/// `canon`, sorted. The expansions of distinct stored tuples are disjoint,
/// so each triple is once.
fn expand(canon: &Canon, terms: &Dictionary, added: Vec<[u32; 3]>, removed: Vec<[u32; 3]>) -> Recorded {
    let rdf =
        |t: &[u32; 3]| terms.kind(TermId(t[0])).is_subject() && terms.kind(TermId(t[1])) == crate::term::Kind::Iri;
    let out = |stored: Vec<[u32; 3]>| {
        let mut triples: Vec<[u32; 3]> = if canon.is_empty() {
            stored
        } else {
            crate::rules::equality::expanded(canon, stored.into_iter().map(|[s, p, o]| (s, p, o)))
                .map(|(s, p, o)| [s, p, o])
                .collect()
        };
        triples.retain(rdf);
        triples.sort_unstable();
        triples
    };
    Recorded {
        added: out(added),
        removed: out(removed),
    }
}

#[cfg(test)]
mod tests;
