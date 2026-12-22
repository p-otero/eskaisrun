//! Shared Nucleo-backed fuzzy index.
//!
//! Root Search and dedicated command views keep separate indexes and separate
//! ranking rules, but they share this matching engine.

use std::sync::Arc;

use nucleo::{
    Config, Nucleo,
    pattern::{CaseMatching, Normalization},
};

/// How long each wait for the matcher lasts before it is asked again.
const SETTLE_STEP_MILLIS: u64 = 1_000;

/// Extracts the searchable text of one item.
pub type ItemKey<T> = Arc<dyn Fn(&T) -> String + Send + Sync>;

/// One matched item with its position in the Nucleo ranking.
pub type Ranked<T> = (usize, T);

/// Fuzzy index over a homogeneous item set.
pub struct FuzzyIndex<T: Send + Sync + 'static> {
    matcher: Nucleo<T>,
    query: String,
    key: ItemKey<T>,
}

impl<T: Send + Sync + 'static> FuzzyIndex<T> {
    #[must_use]
    pub fn new(key: ItemKey<T>, notify: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            matcher: Nucleo::new(Config::DEFAULT, notify, Some(1), 1),
            query: String::new(),
            key,
        }
    }

    /// The previous matches stay visible until the new ones are ready.
    pub fn replace_items(&mut self, items: Vec<T>) {
        let query = self.query.clone();
        let key = Arc::clone(&self.key);
        self.matcher.restart(false);
        let injector = self.matcher.injector();
        for item in items {
            injector.push(item, |item, columns| {
                if let Some(column) = columns.first_mut() {
                    *column = key(item).into();
                }
            });
        }
        self.matcher.pattern.reparse(0, &query, CaseMatching::Ignore, Normalization::Smart, false);
        let _ = self.matcher.tick(0);
    }

    pub fn set_query(&mut self, query: &str) {
        let append = query.starts_with(&self.query);
        self.matcher.pattern.reparse(0, query, CaseMatching::Ignore, Normalization::Smart, append);
        self.query.clear();
        self.query.push_str(query);
        let _ = self.matcher.tick(0);
    }

    #[must_use]
    pub fn tick(&mut self, timeout_millis: u64) -> bool {
        self.matcher.tick(timeout_millis).changed
    }

    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    #[must_use]
    pub fn matched(&self, limit: usize) -> Vec<Ranked<T>>
    where
        T: Clone,
    {
        let snapshot = self.matcher.snapshot();
        let requested = u32::try_from(limit).unwrap_or(u32::MAX);
        let count = requested.min(snapshot.matched_item_count());
        snapshot
            .matched_items(..count)
            .enumerate()
            .map(|(rank, item)| (rank, item.data.clone()))
            .collect()
    }

    /// Wait until every match is in. Returns whether the matches changed.
    ///
    /// Matching a finite list always ends, so this has no time limit: giving up early would return
    /// the matches of an older query.
    pub fn settle(&mut self) -> bool {
        let mut changed = false;
        loop {
            let status = self.matcher.tick(SETTLE_STEP_MILLIS);
            changed |= status.changed;
            if !status.running {
                return changed;
            }
        }
    }

    #[must_use]
    pub fn search_blocking(&mut self, query: &str, limit: usize) -> Vec<Ranked<T>>
    where
        T: Clone,
    {
        self.set_query(query);
        self.settle();
        self.matched(limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(items: Vec<String>) -> FuzzyIndex<String> {
        let mut index = FuzzyIndex::new(Arc::new(|item: &String| item.clone()), Arc::new(|| {}));
        index.replace_items(items);
        index.settle();
        index
    }

    #[test]
    fn fuzzy_matching_reuses_one_engine_for_any_item_type() {
        let mut index = index(vec!["docker compose".to_owned(), "documentation".to_owned()]);
        let matches = index.search_blocking("dc", 10);
        assert_ne!(matches, []);
        assert_eq!(matches[0].1, "docker compose");
    }

    #[test]
    fn matched_limit_is_bounded_and_query_is_tracked() {
        let mut index = index((0..10).map(|number| format!("item {number}")).collect());
        index.set_query("item");
        index.settle();
        assert_eq!(index.matched(4).len(), 4);
        assert_eq!(index.query(), "item");
    }
}
