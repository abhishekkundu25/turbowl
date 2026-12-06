//! The repair of the stored closure after removals (`Reasoner::remove`,
//! a `set_base` that only removes): overdeletion, then the overdeleted
//! triples that a rule still derives from what is left are put back, and
//! the forward run that follows derives the rest. The rules are the rule
//! program's (`rules/program.rs`), read backwards (`rules/backward.rs`)
//! and forwards (`rules/query.rs`).
//!
//! # When the full run is due instead
//!
//! Decided before any work, never slower than the full run it replaces:
//!
//! - the switches `trivial` or `literal-values`, or another family table
//!   than the standard one (`configuration`);
//! - any `owl:sameAs` class in the store, or a removed `owl:sameAs`
//!   triple (`equality`);
//! - findings in the closure (`findings`): the repair would have to find
//!   them again over the whole closure;
//! - a budget that does not hold the repair's fixed work ([`FIXED`]) and
//!   [`PER_REMOVAL`] steps for each removal (`cost`). A closure whose
//!   count (its RDF triples, or four times its inferred ones when fewer,
//!   but no fewer than an eighth of its RDF triples; see
//!   [`BUDGET_SHARE`]) is under 51,200 has none for even one removal: there
//!   every removal runs in full, as on 0.2.3 (Brick with a building model,
//!   an editor's document), since the repair would cost about what the
//!   full run it replaces costs.
//!
//! The work budget is a share of the closure's work ([`BUDGET_SHARE`]): a
//! step costs about what an inferred triple costs a full run, so a repair
//! that spends its budget out and gives up (`budget`) has cost a few
//! percent of the full run that follows. The fixed work, the
//! queries, the backward proofs and each overdeleted triple spend it. A
//! repair also gives up on a head about `owl:sameAs` (`equality`) and on
//! a query it cannot run. Nothing changes the store before its last step,
//! so a full run after it starts from (and diffs against) the closure
//! before.

use super::*;
use crate::rules::backward::Backward;
use crate::rules::program::{Compiled, program};
use crate::rules::query::{Budget, Query};

/// The share of the closure's work a repair may spend, in steps: one step
/// per this many RDF triples of the closure, or of four times its inferred
/// triples when that is fewer, but no fewer than an eighth of its RDF
/// triples. A base triple costs a full run little (it is sorted into its
/// table: about 3 ns, against 28 to 330 ns for an inferred one; indicative,
/// `docs/verification/2026-12-06-removals.md`), so a closure that is mostly
/// base triples is cheap to reason over and gets a budget by what it
/// infers; the eighth keeps a budget for a large store of base triples, at
/// about 4% of its full run. A step costs 30 to 70 ns, so a repair that
/// spends its budget out and gives up has cost about 5% at most of the full
/// run after it on LUBM, chains, class hierarchies and large stores of base
/// triples, and up to 12% on a
/// chain beside tens of thousands of base triples no rule reads, whose
/// inferred triples cost little (measured, indicative). The budget counts
/// steps, not time, so it cannot bound that share on every input.
const BUDGET_SHARE: usize = 40;

/// The steps a repair's fixed work (the rule program compiled for the
/// dictionary, the axioms collected, the queries set up: 10 to 20 µs) is
/// counted at, spent before any other.
const FIXED: usize = 512;

/// The steps a removal is counted at before any work: a batch of more
/// removals than the budget holds at this rate runs in full at once. A
/// removal on the LUBM subsets takes thousands.
const PER_REMOVAL: usize = 768;

/// The steps each overdeleted triple spends: its removal, its survivor
/// query and its share of the forward run that ends the repair.
const PER_OVERDELETED: usize = 16;

/// What a step of a repair gives: `None` when the cancel handle stopped
/// it, `Err` with the reason when the full run is due.
type Outcome<T> = Option<Result<T, &'static str>>;

impl Reasoner {
    pub(super) fn queue_removals(&mut self, gone: Vec<[u32; 3]>) {
        #[cfg(feature = "io")]
        self.loaded.clear();
        if matches!(self.state, State::Current | State::Removed) {
            self.removed.extend(gone);
            self.state = State::Removed;
        } else {
            self.restart();
        }
    }

    /// A triple the repair can retract: not `owl:sameAs` (the canon is
    /// empty whenever a repair runs, so no term has another member).
    fn deletion_is_safe(triple: &[u32; 3]) -> bool {
        triple[1] != vocab::OWL_SAME_AS.0
    }

    /// Repairs the stored closure after the pending removals (see the
    /// module doc). Returns the overdeleted triples (sorted), `Some(None)`
    /// when the full run is due instead (the profile says why), `None`
    /// when `cancel` stopped it.
    pub(super) fn maintain_removals(
        &mut self,
        families: &[&'static Family],
        cancel: Option<&Cancel>,
    ) -> Option<Option<Vec<[u32; 3]>>> {
        let start = Clock::now();
        self.removed.sort_unstable();
        self.removed.dedup();
        // The closure's RDF triples, kept by every run: a count over every
        // table would cost a step per predicate.
        let stored = self.rdf;
        let inferred = stored.saturating_sub(self.base.len());
        let work = stored.min(inferred.saturating_mul(4).max(stored / 8));
        let budget = Budget::new((work / BUDGET_SHARE).max(self.repair_floor));
        self.counters.deletion.removed = self.removed.len();
        self.counters.deletion.budget = budget.left();
        let repaired = self.repair(families, &budget, cancel);
        self.counters.deletion.steps = budget.spent();
        self.counters.deletion.ns = start.elapsed_ns();
        let repaired = repaired?;
        if let Err(reason) = &repaired {
            self.counters.deletion.fallback = Some(reason);
        }
        Some(repaired.ok())
    }

    /// [`Reasoner::maintain_removals`]'s work: `Err` with the reason when
    /// the full run is due.
    fn repair(
        &mut self,
        families: &[&'static Family],
        budget: &Budget,
        cancel: Option<&Cancel>,
    ) -> Outcome<Vec<[u32; 3]>> {
        // Before any work: what the repair does not take.
        if self.switches.is_on(Switch::Trivial)
            || self.switches.is_on(Switch::LiteralValues)
            || !std::ptr::eq(self.families, FAMILIES)
        {
            return Some(Err("configuration"));
        }
        if !self.closure.canon().is_empty() || !self.removed.iter().all(Self::deletion_is_safe) {
            return Some(Err("equality"));
        }
        if !self.findings.is_empty() {
            return Some(Err("findings"));
        }
        if FIXED.saturating_add(self.removed.len().saturating_mul(PER_REMOVAL)) > budget.left() {
            return Some(Err("cost"));
        }
        budget.spend(FIXED);
        let axioms: FxHashSet<[u32; 3]> = families
            .iter()
            .flat_map(|f| f.facts)
            .map(|&[s, p, o]| [s.0, p.0, o.0])
            .collect();
        let program = program().compile(self.switches, &self.terms);
        let mut backward = Backward::new(&program);
        let base = |t: &[u32; 3]| self.base.contains(t);
        let mut delta = Vec::new();
        for &t in &self.removed {
            if !axioms.contains(&t) && !backward.proves(&self.closure, &base, &axioms, t, budget, cancel) {
                delta.push(t);
            }
        }
        if cancel.is_some_and(Cancel::check) {
            return None;
        }
        let (passes, overdeleted) = self.overdelete(&program, &axioms, &mut backward, delta, budget, cancel);
        self.counters.deletion.passes = passes;
        let affected = match overdeleted? {
            Ok(affected) => affected,
            Err(reason) => return Some(Err(reason)),
        };
        self.put_back(&program, affected, budget, cancel)
    }

    /// The triples `delta` (removed, with no other proof the backward check
    /// finds) may have supported, transitively, with `delta`: the
    /// overdeleted set. Every subject that loses a type loses every type
    /// that is not a base triple or an axiom. Also returns the query
    /// passes it ran.
    fn overdelete(
        &self,
        program: &Compiled,
        axioms: &FxHashSet<[u32; 3]>,
        backward: &mut Backward,
        mut delta: Vec<[u32; 3]>,
        budget: &Budget,
        cancel: Option<&Cancel>,
    ) -> (usize, Outcome<FxHashSet<[u32; 3]>>) {
        let mut passes = 0;
        let mut passes_of = || -> Outcome<FxHashSet<[u32; 3]>> {
            let mut affected: FxHashSet<[u32; 3]> = FxHashSet::default();
            if !budget.spend(delta.len() * PER_OVERDELETED) {
                return Some(Err("budget"));
            }
            affected.extend(delta.iter().copied());
            for t in delta.clone() {
                if t[1] == vocab::RDF_TYPE.0 && !self.enclose_types(t[0], axioms, &mut affected, &mut delta, budget) {
                    return Some(Err("budget"));
                }
            }
            let base = |t: &[u32; 3]| self.base.contains(t);
            let mut query = Query::new(program, &self.closure, budget, cancel);
            while !delta.is_empty() {
                if cancel.is_some_and(Cancel::check) {
                    return None;
                }
                passes += 1;
                let heads = match query.dependents(&delta, &|t| affected.contains(t) || base(t) || axioms.contains(t)) {
                    Ok(heads) => heads,
                    Err(reason) => return Some(Err(reason)),
                };
                delta.clear();
                for t in heads {
                    if !self.closure.contains(t[0], t[1], t[2])
                        || affected.contains(&t)
                        || base(&t)
                        || axioms.contains(&t)
                    {
                        continue;
                    }
                    if !Self::deletion_is_safe(&t) {
                        return Some(Err("equality"));
                    }
                    if backward.proves(&self.closure, &base, axioms, t, budget, cancel) {
                        continue;
                    }
                    if !budget.spend(PER_OVERDELETED) {
                        return Some(Err("budget"));
                    }
                    affected.insert(t);
                    delta.push(t);
                    if t[1] == vocab::RDF_TYPE.0 && !self.enclose_types(t[0], axioms, &mut affected, &mut delta, budget)
                    {
                        return Some(Err("budget"));
                    }
                }
            }
            Some(Ok(affected))
        };
        let overdeleted = passes_of();
        (passes, overdeleted)
    }

    /// Finds the overdeleted triples a rule still derives from what is left
    /// (with the overdeleted ones hidden), then, as the last step, removes
    /// the overdeleted triples from the store and queues those for the
    /// forward run. Returns the overdeleted triples, sorted.
    fn put_back(
        &mut self,
        program: &Compiled,
        affected: FxHashSet<[u32; 3]>,
        budget: &Budget,
        cancel: Option<&Cancel>,
    ) -> Outcome<Vec<[u32; 3]>> {
        if affected.is_empty() {
            // The backward proofs kept every removal: nothing to query.
            return match cancel.is_some_and(Cancel::check) {
                true => None,
                false => Some(Ok(Vec::new())),
            };
        }
        self.counters.deletion.overdeleted = affected.len();
        let lost = affected.iter().filter(|t| self.is_rdf(t[0], t[1])).count();
        let Some(rdf) = self.rdf.checked_sub(lost) else {
            return Some(Err("invalid_counts"));
        };
        let mut restored = Vec::new();
        self.counters.deletion.passes += 1;
        {
            let mut query = Query::new(program, &self.closure, budget, cancel).hiding(&affected);
            for &t in &affected {
                match query.supports(t) {
                    Ok(true) => restored.push(t),
                    Ok(false) => (),
                    Err(reason) => return Some(Err(reason)),
                }
            }
        }
        if cancel.is_some_and(Cancel::check) {
            return None;
        }
        let mut affected: Vec<[u32; 3]> = affected.into_iter().collect();
        affected.sort_unstable();
        self.closure.remove_triples(&affected);
        self.rdf = rdf;
        self.counters.deletion.restored = restored.len();
        self.closure.extend(restored.into_iter().map(|[s, p, o]| (s, p, o)));
        Some(Ok(affected))
    }

    /// Overdeletes every type of `subject` that is not a base triple or an
    /// axiom; false when the budget ran out.
    fn enclose_types(
        &self,
        subject: u32,
        axioms: &FxHashSet<[u32; 3]>,
        affected: &mut FxHashSet<[u32; 3]>,
        delta: &mut Vec<[u32; 3]>,
        budget: &Budget,
    ) -> bool {
        let p = vocab::RDF_TYPE.0;
        let Some(table) = self.closure.table(p) else {
            return true;
        };
        for part in table.by_subject().parts() {
            let from = part.partition_point(|t| t.0 < subject);
            for &(s, o) in part[from..].iter().take_while(|t| t.0 == subject) {
                let t = [s, p, o];
                if !budget.spend(1) {
                    return false;
                }
                if !self.base.contains(&t) && !axioms.contains(&t) && !affected.contains(&t) {
                    if !budget.spend(PER_OVERDELETED) {
                        return false;
                    }
                    affected.insert(t);
                    delta.push(t);
                }
            }
        }
        true
    }
}
