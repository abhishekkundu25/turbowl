use super::*;
use crate::rules::backward::Backward;
use crate::rules::program::{Compiled, program};
use crate::rules::query::Query;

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
    fn deletion_is_safe(&self, triple: &[u32; 3]) -> bool {
        triple[1] != vocab::OWL_SAME_AS.0
    }

    /// Repairs the stored closure after the pending removals: overdeletes
    /// what they may have supported, then queues for the forward run the
    /// overdeleted triples that a rule still derives from what is left.
    /// Returns the overdeleted triples (sorted), `Some(None)` when the full
    /// run is due instead (the profile says why), `None` when `cancel`
    /// stopped it. Nothing changes the store before the last step, so a
    /// full run after it starts from the closure before.
    pub(super) fn maintain_removals(
        &mut self,
        families: &[&'static Family],
        cancel: Option<&Cancel>,
    ) -> Option<Option<Vec<[u32; 3]>>> {
        self.counters.deletion.removed = self.removed.len();
        // Before any work: what the repair does not handle takes the full
        // run at once, never slower than without a repair.
        if self.switches.is_on(Switch::Trivial)
            || self.switches.is_on(Switch::LiteralValues)
            || !std::ptr::eq(self.families, FAMILIES)
        {
            return fallback(&mut self.counters, "configuration");
        }
        // Any `owl:sameAs` class: a removal may split it.
        if !self.closure.canon().is_empty() {
            return fallback(&mut self.counters, "equality");
        }
        // Findings: the repair would have to find them again over the whole
        // closure.
        if !self.findings.is_empty() {
            return fallback(&mut self.counters, "findings");
        }
        let limit = (self.base.len() / 8).clamp(16, 4096);
        self.removed.sort_unstable();
        self.removed.dedup();
        if self.removed.len() > limit || self.removed.iter().any(|t| !self.deletion_is_safe(t)) {
            return fallback(&mut self.counters, "batch_or_equality");
        }
        let axioms: FxHashSet<[u32; 3]> = families
            .iter()
            .flat_map(|f| f.facts)
            .map(|&[s, p, o]| [s.0, p.0, o.0])
            .collect();
        let program = program().compile(self.switches, &self.terms);
        let mut backward = Backward::new(&program);
        let delta: Vec<_> = self
            .removed
            .iter()
            .copied()
            .filter(|t| !axioms.contains(t))
            .filter(|&t| !backward.proves(&self.closure, &|t| self.base.contains(t), &axioms, t, cancel))
            .collect();
        if delta.is_empty() {
            return Some(Some(Vec::new()));
        }
        self.maintain_program(&program, &axioms, &mut backward, delta, cancel)
    }

    fn maintain_program(
        &mut self,
        program: &Compiled,
        axioms: &FxHashSet<[u32; 3]>,
        backward: &mut Backward,
        mut delta: Vec<[u32; 3]>,
        cancel: Option<&Cancel>,
    ) -> Option<Option<Vec<[u32; 3]>>> {
        let mut affected: FxHashSet<_> = delta.iter().copied().collect();
        let limit = (self.closure.len() / 4).max(64);
        for t in delta.clone() {
            if t[1] == vocab::RDF_TYPE.0 && !self.enclose_types(t[0], axioms, &mut affected, &mut delta, limit) {
                return fallback(&mut self.counters, "affected_set");
            }
        }
        if affected.len() > limit {
            return fallback(&mut self.counters, "affected_set");
        }
        {
            let mut query = Query::new(program, &self.closure, cancel);
            while !delta.is_empty() {
                if cancel.is_some_and(Cancel::check) {
                    return None;
                }
                let start = Clock::now();
                let heads = match query.dependents(&delta, &|t| {
                    affected.contains(t) || self.base.contains(t) || axioms.contains(t)
                }) {
                    Ok(heads) => heads,
                    Err(reason) => return fallback(&mut self.counters, reason),
                };
                record_query(&mut self.counters, delta.len(), start.elapsed_ns());
                delta.clear();
                for t in heads {
                    if !self.closure.contains(t[0], t[1], t[2]) {
                        continue;
                    }
                    if !self.deletion_is_safe(&t) {
                        return fallback(&mut self.counters, "equality");
                    }
                    if affected.contains(&t) || self.base.contains(&t) || axioms.contains(&t) {
                        continue;
                    }
                    if backward.proves(&self.closure, &|t| self.base.contains(t), axioms, t, cancel) {
                        continue;
                    }
                    affected.insert(t);
                    delta.push(t);
                    if t[1] == vocab::RDF_TYPE.0 && !self.enclose_types(t[0], axioms, &mut affected, &mut delta, limit)
                    {
                        return fallback(&mut self.counters, "affected_set");
                    }
                }
                if affected.len() > limit {
                    return fallback(&mut self.counters, "affected_set");
                }
            }
        }
        // What can still give up runs before the store changes, so that a
        // full run after it starts from the closure before (and diffs
        // against it): the survivors are found with the overdeleted triples
        // hidden, and their removal is the last step.
        self.counters.deletion.overdeleted = affected.len();
        let lost = affected.iter().filter(|t| self.is_rdf(t[0], t[1])).count();
        let Some(rdf) = self.rdf.checked_sub(lost) else {
            return fallback(&mut self.counters, "invalid_counts");
        };
        let start = Clock::now();
        let mut restored = Vec::new();
        {
            let mut query = Query::new(program, &self.closure, cancel).hiding(&affected);
            for &t in &affected {
                match query.supports(t) {
                    Ok(true) => restored.push(t),
                    Ok(false) => (),
                    Err(reason) => return fallback(&mut self.counters, reason),
                }
            }
        }
        record_query(&mut self.counters, affected.len(), start.elapsed_ns());
        let mut affected: Vec<_> = affected.into_iter().collect();
        affected.sort_unstable();
        self.closure.remove_triples(&affected);
        self.rdf = rdf;
        self.counters.deletion.restored = restored.len();
        self.closure.extend(restored.into_iter().map(|[s, p, o]| (s, p, o)));
        Some(Some(affected))
    }

    fn enclose_types(
        &self,
        subject: u32,
        axioms: &FxHashSet<[u32; 3]>,
        affected: &mut FxHashSet<[u32; 3]>,
        delta: &mut Vec<[u32; 3]>,
        limit: usize,
    ) -> bool {
        let p = vocab::RDF_TYPE.0;
        let Some(table) = self.closure.table(p) else {
            return true;
        };
        for part in table.by_subject().parts() {
            let from = part.partition_point(|t| t.0 < subject);
            for &(s, o) in part[from..].iter().take_while(|t| t.0 == subject) {
                let t = [s, p, o];
                if !self.base.contains(&t) && !axioms.contains(&t) && affected.insert(t) {
                    delta.push(t);
                    if affected.len() > limit {
                        return false;
                    }
                }
            }
        }
        true
    }
}

fn fallback(counters: &mut Counters, reason: &'static str) -> Option<Option<Vec<[u32; 3]>>> {
    counters.deletion.fallback = Some(reason);
    Some(None)
}

fn record_query(counters: &mut Counters, delta: usize, ns: u64) {
    counters.delta.push(delta);
    counters.round_ns.push(ns);
    counters.emitted.extend(std::iter::repeat_n(0, counters.families.len()));
    counters
        .family_ns
        .extend(std::iter::repeat_n(0, counters.families.len()));
}
