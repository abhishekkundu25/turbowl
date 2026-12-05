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
//! The changes are computed in representatives, then expanded, in two
//! cases:
//!
//! - **An incremental run that merged no class** (no new `owl:sameAs`
//!   between terms not yet equal): every tuple it added to the store was in
//!   exactly one round's delta, which the run walks anyway. The deltas'
//!   tuples are copied as they go by; the canon did not change, so a stored
//!   tuple that was not in a delta stands for what it stood for. An
//!   incremental run removes nothing from the store. The work is the
//!   change's (with `trivial`, plus a walk of eq-ref's lists, below). Once
//!   a merge or a restart makes the changes unknown, the run stops copying
//!   and drops the copies.
//! - **A repaired run after removals** (`reasoner/removals.rs`; it runs
//!   only when no two terms are equal): the repair overdeleted a list of
//!   stored tuples, and the forward run that ends it put back those that
//!   survive. The closure after removals is within the closure before, so
//!   the run removed the overdeleted tuples the store no longer holds, and
//!   added nothing. The work is a lookup per overdeleted tuple, plus the
//!   copies of the forward run's deltas.
//! - **A full run** (after a removal the repair does not take, or a change
//!   of switches) **whose
//!   canon is that of the run before** (no `owl:sameAs` between terms, the
//!   usual case, or the same classes with the same representatives): the
//!   store before the run is kept aside until the run ends, and each
//!   predicate's sorted pairs are diffed against the new ones, a merge of
//!   two sorted lists per predicate (a table's batches merged first), the
//!   predicates on the workers. That is one pass over the stored pairs of
//!   both closures, in term ids, with no term decoded: linear in the stored
//!   closure, not in the change, but much less than a full run
//!   (indicative). The old store is held while the new one fills, so a
//!   tracked full run peaks at about twice the store's memory.
//!
//! The canons are compared id by id: a rebuild that makes the same classes
//! around other representatives (the run before merged them in another
//! order than the base gives them) counts as other classes, and the changes
//! are not known. That is safe: the embedder reads the closure again.
//! Knowing them would take the classes compared as sets and the old store
//! rewritten to the new representatives.
//!
//! eq-ref on read (switch `trivial`) is a list of representatives
//! ([`trivial::same_as_itself`](crate::rules::trivial::same_as_itself)),
//! disjoint from the store, recomputed after each run: the two lists are
//! walked too, each against the other side's store. That walk is in the
//! representatives, not in the change.
//!
//! The expansion chooses only the members that make an RDF triple, so a
//! generalized tuple costs nothing, and the lists are kept at their length.
//!
//! A tracked run checks its cancel handle while it records, on the thread
//! that reasons (between the steps of the diff and through the expansion;
//! the workers only read whether it was tripped), and once more before it
//! publishes the changes: a cancel that comes while the changes are
//! recorded cancels the run, which keeps no partial result.
//!
//! Otherwise the changes are not known, and [`Reasoner::last_changes`] is
//! `None`: the run before held no closure (the first run, after
//! [`Reasoner::clear`] or a cancelled run, every triple is new), an
//! incremental run merged a class or restarted (a merge changes what
//! untouched stored triples stand for, and no delta shows it), a full run
//! ended with another canon than the run before (an `owl:sameAs` removed
//! or added, or the same classes around other representatives), or
//! tracking was off. The embedder then reads the closure again.

use crate::engine::{Canon, Pair, Store, Variable, Workers};
use crate::term::{Dictionary, Kind, TermId};
use crate::{Cancel, Reasoner};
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
///
/// Known only when the run kept the `owl:sameAs` classes of the run before
/// with the same representatives ([`Reasoner::last_changes`]): the same
/// classes rebuilt around other representatives give `None`, and the
/// closure is read again.
///
/// Its `Debug` form gives the two counts, not the triples.
#[derive(Clone, Copy)]
pub struct Changes<'a> {
    reasoner: &'a Reasoner,
    recorded: &'a Recorded,
}

impl std::fmt::Debug for Changes<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Changes")
            .field("added", &self.recorded.added.len())
            .field("removed", &self.recorded.removed.len())
            .finish()
    }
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

/// A run's cancel handle was tripped while its changes were recorded: the
/// run is cancelled, and what was recorded is dropped.
#[derive(Debug)]
pub(crate) struct Stopped;

/// The stored tuples (or the expanded triples) a recording handles between
/// two checks of the handle.
const CHECK_EVERY: usize = 1 << 16;

/// The checks of a recording: `stop` checks the handle (it runs the
/// handle's function, so only on the thread that reasons), `tripped` only
/// reads whether it was tripped (on any thread, for the workers).
#[derive(Clone, Copy)]
struct Checks<'a>(Option<&'a Cancel>);

impl Checks<'_> {
    fn stop(self) -> Result<(), Stopped> {
        match self.0.is_some_and(Cancel::check) {
            true => Err(Stopped),
            false => Ok(()),
        }
    }

    fn tripped(self) -> bool {
        self.0.is_some_and(Cancel::is_cancelled)
    }
}

/// The changes of an incremental run that merged no class: `new` holds
/// every tuple the run's deltas held (so none the store held before),
/// `store` the store after it. `before` and `after` are eq-ref's lists
/// before and after the run (sorted representatives). `cancel` is checked
/// between the steps of the work and through the expansion: [`Stopped`]
/// when it was tripped.
pub(crate) fn incremental(
    mut new: Vec<[u32; 3]>,
    before: &[u32],
    after: &[u32],
    store: &Store,
    terms: &Dictionary,
    cancel: Option<&Cancel>,
) -> Result<Recorded, Stopped> {
    let checks = Checks(cancel);
    checks.stop()?;
    new.sort_unstable();
    checks.stop()?;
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
    drop(new);
    expand(canon, terms, added, removed, checks)
}

/// The changes of a repair after removals and the forward run that ends
/// it, under a canon with no class (the repair runs only then). `affected`
/// holds the tuples the repair overdeleted (sorted), `new` every tuple the
/// forward run's deltas held: the overdeleted tuples it put back, and what
/// follows from them. The closure after removals is within the closure
/// before, and the store before the forward run held the closure before
/// without `affected`: so the run removed the overdeleted tuples that the
/// store does not hold now, and added none (a tuple of `new` that was not
/// overdeleted would be one, and is reported as one). The work is a lookup
/// per overdeleted tuple and the sort of `new`. `before` and `after` are
/// eq-ref's lists, as for [`incremental`]. [`Stopped`] when `cancel` was
/// tripped.
pub(crate) fn repaired(
    affected: &[[u32; 3]],
    mut new: Vec<[u32; 3]>,
    before: &[u32],
    after: &[u32],
    store: &Store,
    terms: &Dictionary,
    cancel: Option<&Cancel>,
) -> Result<Recorded, Stopped> {
    let checks = Checks(cancel);
    checks.stop()?;
    debug_assert!(store.canon().is_empty(), "a repair runs with no class");
    new.sort_unstable();
    new.dedup();
    let held = |t: [u32; 3]| store.contains(t[0], t[1], t[2]);
    let gained: Vec<[u32; 3]> = new.into_iter().filter(|t| affected.binary_search(t).is_err()).collect();
    debug_assert!(gained.is_empty(), "a removal adds nothing to the closure: {gained:?}");
    let lost: Vec<[u32; 3]> = affected.iter().copied().filter(|&t| !held(t)).collect();
    checks.stop()?;
    let was_held = |t: [u32; 3]| (held(t) && gained.binary_search(&t).is_err()) || lost.binary_search(&t).is_ok();
    let sides = Sides {
        same: store.canon().find(crate::term::vocab::OWL_SAME_AS.0),
        before,
        after,
        held_before: &was_held,
        held_after: &held,
    };
    let (added, removed) = sides.stored_changes(&gained, &lost);
    drop((gained, lost));
    expand(store.canon(), terms, added, removed, checks)
}

/// The changes of a full run from `old`, the store of the run before
/// (eq-ref's list `before`), to `store` (list `after`); `None` when their
/// classes differ, or `old` held nothing. `cancel` is checked between the
/// steps of the work and through the expansion, and the workers stop
/// their diffs once it is tripped: [`Stopped`] when it was.
pub(crate) fn full(
    old: &Store,
    before: &[u32],
    store: &Store,
    after: &[u32],
    terms: &Dictionary,
    workers: &Workers,
    cancel: Option<&Cancel>,
) -> Result<Option<Recorded>, Stopped> {
    let checks = Checks(cancel);
    if old.is_empty() || !same_classes(old.canon(), store.canon()) {
        return Ok(None);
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
    checks.stop()?;
    workers.for_each(&mut jobs, |job| job.run(checks));
    checks.stop()?;
    let mut gained: Vec<[u32; 3]> = jobs.iter_mut().flat_map(|j| std::mem::take(&mut j.gained)).collect();
    let mut lost: Vec<[u32; 3]> = jobs.iter_mut().flat_map(|j| std::mem::take(&mut j.lost)).collect();
    drop(jobs);
    gained.sort_unstable();
    checks.stop()?;
    lost.sort_unstable();
    checks.stop()?;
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
    drop((gained, lost));
    expand(canon, terms, added, removed, checks).map(Some)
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
    /// not to `gained`, and the reverse to `lost`; both sorted. Stops, with
    /// the lists partial, once `checks` was tripped (the run is cancelled,
    /// and they are dropped).
    fn run(&mut self, checks: Checks<'_>) {
        if checks.tripped() {
            return;
        }
        let p = self.p;
        let (old, new) = (sorted(self.old), sorted(self.new));
        let (old, new) = (&old[..], &new[..]);
        // Mostly equal: blocks of equal pairs are skipped whole.
        const BLOCK: usize = 32;
        let (mut i, mut j) = (0, 0);
        let mut next_check = CHECK_EVERY;
        while i < old.len() && j < new.len() {
            if i + j >= next_check {
                if checks.tripped() {
                    return;
                }
                next_check += CHECK_EVERY;
            }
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
/// `canon`, sorted, each list at its length. The expansions of distinct
/// stored tuples are disjoint, so each triple is once. A stored tuple
/// stands for each choice of a member of each term's class; only the
/// members that make an RDF triple (an IRI or blank node subject, an IRI
/// predicate) are chosen, so no generalized triple is made to be dropped.
/// [`Stopped`] when `checks` stops it.
fn expand(
    canon: &Canon,
    terms: &Dictionary,
    added: Vec<[u32; 3]>,
    removed: Vec<[u32; 3]>,
    checks: Checks<'_>,
) -> Result<Recorded, Stopped> {
    let subject = |id: &u32| terms.kind(TermId(*id)).is_subject();
    let predicate = |id: &u32| terms.kind(TermId(*id)) == Kind::Iri;
    let out = |stored: Vec<[u32; 3]>| -> Result<Vec<[u32; 3]>, Stopped> {
        let mut triples = if canon.is_empty() {
            let mut triples = stored;
            triples.retain(|t| subject(&t[0]) && predicate(&t[1]));
            triples
        } else {
            let mut triples = Vec::new();
            let mut next_check = CHECK_EVERY;
            for (i, &[s, p, o]) in stored.iter().enumerate() {
                if i + triples.len() >= next_check {
                    checks.stop()?;
                    next_check = i + triples.len() + CHECK_EVERY;
                }
                let (os, ps) = (canon.members(o), canon.members(p));
                for s in canon.members(s).iter().filter(subject) {
                    for p in ps.iter().filter(predicate) {
                        triples.extend(os.iter().map(|o| [s, p, o]));
                    }
                }
            }
            triples
        };
        checks.stop()?;
        triples.sort_unstable();
        triples.shrink_to_fit();
        checks.stop()?;
        Ok(triples)
    };
    Ok(Recorded {
        added: out(added)?,
        removed: out(removed)?,
    })
}

#[cfg(test)]
mod tests;
