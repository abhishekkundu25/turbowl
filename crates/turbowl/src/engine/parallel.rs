//! The threads a round may use (ticket 17): [`Workers`], and the few
//! parallel operations the store and the rules need, each with a
//! sequential form.
//!
//! The threads are rayon's, behind the `parallel` feature and only off
//! WebAssembly. Without them every operation here runs on the caller's
//! thread, in the same order, so the results are the same.
//!
//! A round runs in parallel only when its work passes [`PARALLEL_FROM`]
//! tuples ([`Workers::engage`]). Below it, nothing here touches a thread
//! pool: a small incremental change never waits on one, and never starts
//! rayon's global pool.
//!
//! Every operation that returns results returns them in the order of its
//! input, whatever the schedule.

#[cfg(all(feature = "parallel", not(target_family = "wasm")))]
use rayon::prelude::*;
#[cfg(all(feature = "parallel", not(target_family = "wasm")))]
use std::sync::Arc;

use crate::Cancel;
use crate::cancel::CHECK_EVERY;

/// On one thread a sort, filter or merge this large can outlast a deadline.
/// Sort runs of 256K items (2 MiB for pairs), then merge them in pairs.
pub(super) const LARGE: usize = 1 << 21;

/// The smallest round that runs in parallel, in tuples: the round's delta
/// for the rules, its output for the step. Below it, handing work to
/// threads costs more than it saves. Measured by
/// `scaling::parallel::timing_parallel_round_threshold` (its doc has the
/// table): on the 12-core machine of 2026-11-06, a full run with every
/// round parallel was slower than one thread up to 32,768 base triples
/// (0.75 times as fast) and faster from 65,536 (1.2 times), the smallest
/// size from which every measured size gained.
pub(crate) const PARALLEL_FROM: usize = 65_536;

/// The fewest items a chunk gets once a round is parallel.
pub(crate) const GRAIN: usize = 4_096;

/// Where a round's parallel work runs.
#[derive(Debug, Clone, Default)]
pub(crate) struct Workers {
    pool: Pool,
    /// Every round in parallel, however small, and chunks of a few items:
    /// for the tests of thread-count invariance.
    every_round: bool,
    /// Another threshold than [`PARALLEL_FROM`]: for the test that
    /// measures it.
    from: Option<usize>,
}

#[derive(Debug, Clone, Default)]
enum Pool {
    /// The caller's thread only.
    #[default]
    One,
    /// rayon's global pool: every core, or `RAYON_NUM_THREADS`.
    #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
    Global,
    /// A pool of its own, with a set number of threads.
    #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
    Own(Arc<rayon::ThreadPool>),
}

impl Workers {
    /// The caller's thread only.
    pub(crate) fn one() -> Self {
        Self::default()
    }

    /// Every core: rayon's global pool. One thread without the `parallel`
    /// feature.
    pub(crate) fn all() -> Self {
        Self {
            #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
            pool: Pool::Global,
            ..Self::default()
        }
    }

    /// `threads` threads, in a pool of their own (built here). One thread
    /// without the `parallel` feature.
    pub(crate) fn exactly(threads: usize) -> Self {
        #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
        if threads > 1 {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .thread_name(|i| format!("turbowl-{i}"))
                .build()
                .expect("a thread pool");
            return Self {
                pool: Pool::Own(Arc::new(pool)),
                ..Self::default()
            };
        }
        let _ = threads;
        Self::one()
    }

    /// The same workers, for every round however small.
    pub(crate) fn every_round(self) -> Self {
        Self {
            every_round: true,
            ..self
        }
    }

    /// The same workers, with rounds of `size` tuples or more in parallel.
    #[cfg(test)]
    pub(crate) fn from(self, size: usize) -> Self {
        Self {
            from: Some(size),
            ..self
        }
    }

    /// True when work of `size` tuples should run in parallel: it passes
    /// [`PARALLEL_FROM`] and there is more than one thread, or every round
    /// is to. Asks rayon for its thread count only past the threshold, so a
    /// small round never starts the global pool.
    pub(crate) fn engage(&self, size: usize) -> bool {
        self.every_round || (size >= self.from.unwrap_or(PARALLEL_FROM) && self.threads() > 1)
    }

    /// The threads parallel work runs on.
    pub(crate) fn threads(&self) -> usize {
        match &self.pool {
            Pool::One => 1,
            #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
            Pool::Global => rayon::current_num_threads(),
            #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
            Pool::Own(pool) => pool.current_num_threads(),
        }
    }

    /// The size of the chunks `len` items split into: about four chunks a
    /// thread, none under [`GRAIN`] items (one item when every round is
    /// parallel, so that small inputs split too).
    pub(crate) fn chunk(&self, len: usize) -> usize {
        if self.every_round {
            return len.div_ceil(4).max(1);
        }
        len.div_ceil(4 * self.threads()).max(GRAIN)
    }

    /// Runs `op` in this pool.
    fn install<R: Send>(&self, op: impl FnOnce() -> R + Send) -> R {
        match &self.pool {
            #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
            Pool::Own(pool) => pool.install(op),
            _ => op(),
        }
    }

    /// True when the operations run on rayon's threads.
    fn threaded(&self) -> bool {
        !matches!(self.pool, Pool::One)
    }

    /// `items` sorted and deduplicated ([`Workers::sort_dedup_batches`]).
    pub(crate) fn sort_dedup<T: Ord + Copy + Send + Sync + Default>(&self, items: Vec<T>) -> Vec<T> {
        self.sort_dedup_batches(vec![items])
    }

    /// The items of `batches`, sorted and deduplicated. With threads and
    /// many items: joined side by side, sorted by rayon's parallel merge
    /// sort (which gains from sorted runs: the chunks of a split loop come
    /// sorted), and deduplicated in chunks side by side, into a vector of
    /// exactly their length. Otherwise in place, in the largest batch's
    /// allocation, which then gives back the room of the duplicates and of
    /// its growth ([`fit`](super::relation::fit)).
    pub(crate) fn sort_dedup_batches<T: Ord + Copy + Send + Sync + Default>(&self, batches: Vec<Vec<T>>) -> Vec<T> {
        let total: usize = batches.iter().map(Vec::len).sum();
        let mut items = self.joined(batches, total);
        #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
        if self.threaded() && total >= 4 * GRAIN {
            return self.install(|| {
                items.par_sort();
                let items = &items;
                let size = items.len().div_ceil(4 * self.threads()).max(GRAIN);
                let kept: Vec<Vec<T>> = (0..items.len().div_ceil(size))
                    .into_par_iter()
                    .map(|c| {
                        let (from, to) = (c * size, ((c + 1) * size).min(items.len()));
                        let mut kept = Vec::with_capacity(to - from);
                        let mut last = from.checked_sub(1).map(|i| items[i]);
                        for &x in &items[from..to] {
                            if last != Some(x) {
                                kept.push(x);
                                last = Some(x);
                            }
                        }
                        kept
                    })
                    .collect();
                concat(kept)
            });
        }
        items.sort_unstable();
        items.dedup();
        super::relation::fit(&mut items);
        items
    }

    /// Keep Rayon's normal sort up to a million items per worker. Cap
    /// the uninterrupted batch at eight million (64 MiB of pairs), even
    /// on larger pools. Small batches never need to start the pool.
    pub(super) fn large(&self, len: usize) -> bool {
        len >= LARGE && len >= (LARGE / 2) * self.threads().clamp(2, 8)
    }

    /// Sort a large cancellable batch. Each run is bounded, including
    /// when every tuple has the same key. A stop discards the whole step.
    pub(super) fn sort_large<T: Ord + Copy + Send + Sync + Default>(
        &self,
        parts: &[&[T]],
        map: impl Fn(T) -> T + Send + Sync,
        cancel: &Cancel,
    ) -> Vec<T> {
        let mut runs: Vec<_> = parts
            .iter()
            .flat_map(|p| p.chunks(4 * CHECK_EVERY))
            .map(|chunk| (chunk, Vec::new()))
            .collect();
        self.checking(Some(cancel), |flag| {
            let cancel = flag.unwrap();
            self.for_each(&mut runs, |(chunk, sorted)| {
                if cancel.checkpoint() {
                    return;
                }
                sorted.extend(chunk.iter().copied().map(&map));
                sorted.sort_unstable();
                sorted.dedup();
            });
            let mut sorted: Vec<_> = runs.into_iter().map(|(_, run)| run).collect();
            while sorted.len() > 1 {
                if cancel.checkpoint() {
                    return Vec::new();
                }
                let mut pairs: Vec<_> = sorted.chunks_mut(2).collect();
                self.for_each(&mut pairs, |pair| {
                    if let [a, b] = &mut **pair {
                        // Already ordered runs only need a copy. Other large
                        // runs can split even the last merge across the pool.
                        if a.last() < b.first() || b.last() < a.first() {
                            *a = merge_slices(a, b, Some(cancel));
                            *b = Vec::new();
                        } else {
                            *a = self.merge(std::mem::take(a), std::mem::take(b), Some(cancel));
                        }
                    }
                });
                sorted = sorted.into_iter().step_by(2).collect();
            }
            sorted.pop().unwrap_or_default()
        })
    }

    /// The items of `parts`, each mapped by `f`, one part after another in
    /// one vector of exactly their length. With threads and many items,
    /// each part is mapped in chunks side by side, straight into the
    /// vector.
    pub(crate) fn map_parts<T: Sync, U: Send>(&self, parts: &[&[T]], f: impl Fn(&T) -> U + Sync + Send) -> Vec<U> {
        let total: usize = parts.iter().map(|part| part.len()).sum();
        let mut out = Vec::with_capacity(total);
        #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
        if self.threaded() && total >= 4 * GRAIN {
            self.install(|| {
                for part in parts {
                    out.par_extend(part.par_iter().with_min_len(GRAIN).map(&f));
                }
            });
            return out;
        }
        for part in parts {
            out.extend(part.iter().map(&f));
        }
        out
    }

    /// Sorts `items`, no two of which are equal, in place. With threads and
    /// many items, by rayon's parallel quicksort (`par_sort_unstable`),
    /// which needs no buffer; otherwise by `sort_unstable`. With no two
    /// items equal, an unstable sort gives the one order there is, and
    /// there is nothing to deduplicate. Debug builds check that no two
    /// items are equal.
    pub(crate) fn sort_distinct<T: Ord + Send>(&self, items: &mut [T]) {
        #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
        if self.threaded() && items.len() >= 4 * GRAIN {
            self.install(|| items.par_sort_unstable());
            debug_assert!(strictly_increasing(items), "sort_distinct: two items are equal");
            return;
        }
        items.sort_unstable();
        debug_assert!(strictly_increasing(items), "sort_distinct: two items are equal");
    }

    /// The batches, `total` items, one after another in one vector.
    fn joined<T: Copy + Send + Sync + Default>(&self, mut batches: Vec<Vec<T>>, total: usize) -> Vec<T> {
        if batches.len() == 1 {
            return batches.pop().expect("one batch");
        }
        #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
        if self.threaded() && total >= 4 * GRAIN {
            return self.install(|| concat(batches));
        }
        // On one thread, into the largest batch's allocation.
        let largest = (0..batches.len()).max_by_key(|&i| batches[i].len()).unwrap_or(0);
        let mut all = if batches.is_empty() {
            Vec::new()
        } else {
            batches.swap_remove(largest)
        };
        all.reserve_exact(total - all.len());
        for batch in batches {
            all.extend_from_slice(&batch);
        }
        all
    }

    /// The union of two sorted, duplicate-free vectors. With threads and
    /// many items, cut into ranges merged side by side.
    pub(crate) fn merge<T: Ord + Copy + Send + Sync + Default>(
        &self,
        a: Vec<T>,
        b: Vec<T>,
        cancel: Option<&Cancel>,
    ) -> Vec<T> {
        if cancel.is_some_and(Cancel::poll) {
            return Vec::new();
        }
        #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
        if self.threaded() && a.len() + b.len() >= 4 * GRAIN {
            return self.install(|| parallel_merge(&a, &b, self.threads(), cancel));
        }
        if cancel.is_some() {
            return merge_slices(&a, &b, cancel);
        }
        super::relation::Relation::from_sorted(a)
            .merge(super::relation::Relation::from_sorted(b))
            .into_vec()
    }

    /// The items of sorted `fresh` that sorted `known` does not hold. With
    /// threads and many items, `fresh` is filtered in chunks side by side.
    pub(crate) fn absent<T: Ord + Copy + Send + Sync + Default>(
        &self,
        fresh: Vec<T>,
        known: &[T],
        cancel: Option<&Cancel>,
    ) -> Vec<T> {
        #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
        if self.threaded() && fresh.len() >= 4 * GRAIN {
            return self.install(|| {
                let size = fresh.len().div_ceil(4 * self.threads()).max(GRAIN);
                let size = if cancel.is_some() { size.min(CHECK_EVERY) } else { size };
                let kept: Vec<Vec<T>> = fresh
                    .par_chunks(size)
                    .map(|chunk| {
                        if cancel.is_some_and(Cancel::poll) {
                            Vec::new()
                        } else {
                            absent_from(chunk, known)
                        }
                    })
                    .collect();
                if cancel.is_some_and(Cancel::poll) {
                    return Vec::new();
                }
                concat(kept)
            });
        }
        if let Some(cancel) = cancel {
            let mut out = Vec::with_capacity(fresh.len());
            for chunk in fresh.chunks(CHECK_EVERY) {
                if cancel.poll() {
                    return Vec::new();
                }
                out.extend(absent_from(chunk, known));
            }
            return out;
        }
        absent_from(&fresh, known)
    }

    /// Keep polling a caller's deadline while rayon runs the work. Nested
    /// splits already have the flag alone. A caller inside rayon cannot
    /// yield to the work it must poll, or block the pool that must run it.
    pub(crate) fn checking<'scope, R: Send + 'scope>(
        &self,
        cancel: Option<&crate::Cancel>,
        work: impl FnOnce(Option<&crate::Cancel>) -> R + Send + 'scope,
    ) -> R {
        #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
        if self.threaded()
            && let Some(handle) = cancel.filter(|c| c.has_check())
        {
            use std::sync::mpsc::{RecvTimeoutError, sync_channel};
            use std::time::Duration;
            let flag = handle.worker();
            let (tx, rx) = sync_channel(1);
            let run = |s: &rayon::Scope<'scope>| {
                s.spawn(move |_| {
                    let _ = tx.send(work(Some(&flag)));
                });
                loop {
                    match rx.recv_timeout(Duration::from_millis(2)) {
                        Ok(value) => return Some(value),
                        Err(RecvTimeoutError::Timeout) => {
                            handle.check();
                        }
                        // Leave the scope to propagate the worker's panic.
                        Err(RecvTimeoutError::Disconnected) => return None,
                    }
                }
            };
            return match &self.pool {
                Pool::Own(pool) => pool.in_place_scope(run),
                // Every worker in the caller's pool might be reasoning.
                // Share one independent pool across such calls, with the
                // same Rayon defaults as Threads::ALL.
                Pool::Global if rayon::current_thread_index().is_some() => {
                    static NESTED: std::sync::LazyLock<rayon::ThreadPool> =
                        std::sync::LazyLock::new(|| rayon::ThreadPoolBuilder::new().build().expect("a thread pool"));
                    NESTED.in_place_scope(run)
                }
                _ => rayon::in_place_scope(run),
            }
            .expect("a worker returns a result or panics");
        }
        work(cancel)
    }

    /// Calls `f` on every item, the items spread over the threads.
    pub(crate) fn for_each<T: Send>(&self, items: &mut [T], f: impl Fn(&mut T) + Sync + Send) {
        #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
        if self.threaded() {
            return self.install(|| items.par_iter_mut().with_max_len(1).for_each(f));
        }
        items.iter_mut().for_each(f);
    }

    /// `f` of each chunk of `items` ([`Workers::chunk`]), in order.
    pub(crate) fn chunks<T: Sync, R: Send>(&self, items: &[T], f: impl Fn(&[T]) -> R + Sync + Send) -> Vec<R> {
        self.chunks_by(items, self.chunk(items.len()), |_, _| false, f)
    }

    /// [`Workers::chunks`], with no cut between two neighbours that `same`
    /// holds of: a cut moves forward past them.
    pub(crate) fn chunks_by<T: Sync, R: Send>(
        &self,
        items: &[T],
        size: usize,
        same: impl Fn(&T, &T) -> bool,
        f: impl Fn(&[T]) -> R + Sync + Send,
    ) -> Vec<R> {
        let mut cuts = vec![0];
        let mut at = size;
        while at < items.len() {
            while at < items.len() && same(&items[at - 1], &items[at]) {
                at += 1;
            }
            if at < items.len() {
                cuts.push(at);
            }
            at += size;
        }
        cuts.push(items.len());
        #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
        if self.threaded() {
            return self.install(|| {
                cuts.par_windows(2)
                    .with_max_len(1)
                    .map(|w| f(&items[w[0]..w[1]]))
                    .collect()
            });
        }
        cuts.windows(2).map(|w| f(&items[w[0]..w[1]])).collect()
    }
}

/// The items of sorted `fresh` not in sorted `known`: galloping when
/// `known` is much longer, stepping otherwise.
pub(crate) fn absent_from<T: Ord + Copy>(fresh: &[T], known: &[T]) -> Vec<T> {
    let (Some(first), Some(last)) = (fresh.first(), fresh.last()) else {
        return Vec::new();
    };
    let start = known.partition_point(|k| k < first);
    let end = known.partition_point(|k| k <= last);
    let mut known = &known[start..end.max(start)];
    let mut kept = Vec::with_capacity(fresh.len());
    if known.len() > 4 * fresh.len() {
        for x in fresh {
            known = super::relation::gallop(known, |y| y < x);
            if known.first() != Some(x) {
                kept.push(*x);
            }
        }
    } else {
        for x in fresh {
            while known.first().is_some_and(|y| y < x) {
                known = &known[1..];
            }
            if known.first() != Some(x) {
                kept.push(*x);
            }
        }
    }
    kept
}

/// True when each item is less than the next: sorted, no two equal.
pub(crate) fn strictly_increasing<T: Ord>(items: &[T]) -> bool {
    items.windows(2).all(|w| w[0] < w[1])
}

/// The vectors one after another, copied side by side into one.
#[cfg(all(feature = "parallel", not(target_family = "wasm")))]
fn concat<T: Copy + Send + Sync + Default>(parts: Vec<Vec<T>>) -> Vec<T> {
    let total = parts.iter().map(Vec::len).sum();
    let mut out: Vec<T> = Vec::with_capacity(total);
    out.par_extend(rayon::iter::repeat_n(T::default(), total));
    let mut rest = &mut out[..];
    let mut slots = Vec::with_capacity(parts.len());
    for part in &parts {
        let (slot, tail) = std::mem::take(&mut rest).split_at_mut(part.len());
        slots.push(slot);
        rest = tail;
    }
    slots
        .into_par_iter()
        .zip(parts.par_iter())
        .for_each(|(slot, part)| slot.copy_from_slice(part));
    out
}

/// The union of sorted, duplicate-free `a` and `b`, in pieces merged side
/// by side: `a` is cut evenly, and `b` where each cut's value falls, so an
/// item in both lands in one piece.
#[cfg(all(feature = "parallel", not(target_family = "wasm")))]
fn parallel_merge<T: Ord + Copy + Send + Sync + Default>(
    a: &[T],
    b: &[T],
    threads: usize,
    cancel: Option<&Cancel>,
) -> Vec<T> {
    let (long, short) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let pieces = (4 * threads).clamp(1, long.len().div_ceil(GRAIN));
    let mut cuts: Vec<(usize, usize)> = (0..=pieces)
        .map(|i| {
            let at = i * long.len() / pieces;
            let other = if at == 0 {
                0
            } else if at == long.len() {
                short.len()
            } else {
                short.partition_point(|y| *y < long[at])
            };
            (at, other)
        })
        .collect();
    cuts.dedup();
    let merged: Vec<Vec<T>> = cuts
        .par_windows(2)
        .map(|w| merge_slices(&long[w[0].0..w[1].0], &short[w[0].1..w[1].1], cancel))
        .collect();
    if cancel.is_some_and(Cancel::poll) {
        return Vec::new();
    }
    concat(merged)
}

/// The union of two sorted, duplicate-free slices.
fn merge_slices<'a, T: Ord + Copy>(mut a: &'a [T], mut b: &'a [T], cancel: Option<&Cancel>) -> Vec<T> {
    let mut stopped = Cancel::periodic(cancel);
    let mut out = Vec::with_capacity(a.len() + b.len());
    if a.first().zip(b.last()).is_some_and(|(x, y)| y < x) {
        std::mem::swap(&mut a, &mut b);
    }
    let disjoint = a.last().zip(b.first()).is_some_and(|(x, y)| x < y);
    while !disjoint && let (Some(&x), Some(&y)) = (a.first(), b.first()) {
        if stopped() {
            return Vec::new();
        }
        match x.cmp(&y) {
            std::cmp::Ordering::Less => {
                out.push(x);
                a = &a[1..];
            }
            std::cmp::Ordering::Greater => {
                out.push(y);
                b = &b[1..];
            }
            std::cmp::Ordering::Equal => {
                out.push(x);
                a = &a[1..];
                b = &b[1..];
            }
        }
    }
    for chunk in a.chunks(CHECK_EVERY).chain(b.chunks(CHECK_EVERY)) {
        if cancel.is_some_and(Cancel::checkpoint) {
            return Vec::new();
        }
        out.extend_from_slice(chunk);
    }
    out
}
