use super::*;

impl Store {
    /// Removes `triples` (each held, in representatives) from the tables,
    /// both indexes: for a repair after removals, between runs.
    pub(crate) fn remove_triples(&mut self, triples: &[[u32; 3]]) {
        debug_assert!(self.active.is_empty(), "removed between runs");
        let mut by_predicate: FxHashMap<u32, Vec<Pair>> = FxHashMap::default();
        for &[s, p, o] in triples {
            by_predicate.entry(p).or_default().push((s, o));
        }
        for (p, pairs) in by_predicate {
            let pairs = Relation::from_vec(pairs);
            let t = self.index[&p];
            self.tables[t].so.remove(&pairs);
            if let Some(os) = &mut self.tables[t].os {
                let flipped = Relation::from_iter(pairs.iter().map(|&(s, o)| (o, s)));
                os.remove(&flipped);
            }
        }
    }
}
