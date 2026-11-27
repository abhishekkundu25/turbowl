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
//!   ones, a merge of two sorted lists per predicate. That is linear in the
//!   stored closure, in term ids, with no term decoded: on LUBM-10 it is a
//!   few milliseconds beside a run of seconds. The old store is held while
//!   the new one fills, so a tracked full run peaks at about twice the
//!   store's memory.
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
use crate::engine::{Canon, Pair, Store, Variable};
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
pub(crate) fn full(old: &Store, before: &[u32], store: &Store, after: &[u32], terms: &Dictionary) -> Option<Recorded> {
    if old.is_empty() || !same_classes(old.canon(), store.canon()) {
        return None;
    }
    let canon = store.canon();
    let (mut gained, mut lost) = (Vec::new(), Vec::new());
    let mut old_tables: Vec<(u32, &Variable<Pair>)> = old.tables().map(|(p, t)| (p, t.by_subject())).collect();
    let mut new_tables: Vec<(u32, &Variable<Pair>)> = store.tables().map(|(p, t)| (p, t.by_subject())).collect();
    old_tables.sort_unstable_by_key(|t| t.0);
    new_tables.sort_unstable_by_key(|t| t.0);
    let mut old_tables = old_tables.into_iter().peekable();
    for (p, table) in new_tables {
        while let Some((q, gone)) = old_tables.next_if(|t| t.0 < p) {
            lost.extend(sorted(gone).iter().map(|&(s, o)| [s, q, o]));
        }
        match old_tables.next_if(|t| t.0 == p) {
            Some((_, was)) => diff(p, &sorted(was), &sorted(table), &mut gained, &mut lost),
            None => gained.extend(sorted(table).iter().map(|&(s, o)| [s, p, o])),
        }
    }
    for (q, gone) in old_tables {
        lost.extend(sorted(gone).iter().map(|&(s, o)| [s, q, o]));
    }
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

/// A table's pairs, sorted: its one part, or its parts merged.
fn sorted(v: &Variable<Pair>) -> Cow<'_, [Pair]> {
    let mut parts = v.parts();
    match (parts.next(), parts.next()) {
        (None, _) => Cow::Borrowed(&[]),
        (Some(one), None) => Cow::Borrowed(one),
        _ => {
            let mut all: Vec<Pair> = v.parts().flatten().copied().collect();
            // The parts are sorted runs, which a stable sort merges.
            all.sort();
            Cow::Owned(all)
        }
    }
}

/// Pushes the triples of predicate `p` that `new` holds and `old` does not
/// to `gained`, and the others to `lost`; both sorted.
fn diff(p: u32, old: &[Pair], new: &[Pair], gained: &mut Vec<[u32; 3]>, lost: &mut Vec<[u32; 3]>) {
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        match old[i].cmp(&new[j]) {
            std::cmp::Ordering::Equal => {
                i += 1;
                j += 1;
            }
            std::cmp::Ordering::Less => {
                lost.push([old[i].0, p, old[i].1]);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                gained.push([new[j].0, p, new[j].1]);
                j += 1;
            }
        }
    }
    lost.extend(old[i..].iter().map(|&(s, o)| [s, p, o]));
    gained.extend(new[j..].iter().map(|&(s, o)| [s, p, o]));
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
