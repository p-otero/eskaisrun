use std::sync::Arc;

use eskaisrun_core::clipboard::ClipFilter;

use super::ClipboardEntry;
use crate::nucleo_index::FuzzyIndex;

const PINNED_RANK_BONUS: usize = 2;

/// In-memory fuzzy index. It never touches SQLite.
pub struct ClipboardSearch {
    index: FuzzyIndex<Arc<ClipboardEntry>>,
}

impl ClipboardSearch {
    #[must_use]
    pub fn new(entries: Vec<ClipboardEntry>) -> Self {
        let mut search = Self::new_with_notify(entries, Arc::new(|| {}));
        search.index.settle(8);
        search
    }

    #[must_use]
    pub fn new_with_notify(
        entries: Vec<ClipboardEntry>,
        notify: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let index =
            FuzzyIndex::new(Arc::new(|entry: &Arc<ClipboardEntry>| entry.haystack()), notify);
        let mut search = Self { index };
        search.replace_entries(entries);
        search
    }

    /// Replace the history and wait for its matches, so the caller can keep its selection.
    ///
    /// This takes a moment. The limit, a quarter of a second, only matters on a busy machine,
    /// where giving up early would leave another entry selected.
    pub fn refresh_entries(&mut self, entries: Vec<ClipboardEntry>) {
        self.replace_entries(entries);
        self.index.settle(16);
    }

    pub fn replace_entries(&mut self, entries: Vec<ClipboardEntry>) {
        self.index.replace_items(entries.into_iter().map(Arc::new).collect());
    }

    pub fn set_query(&mut self, query: &str) {
        self.index.set_query(query);
    }

    #[must_use]
    pub fn tick(&mut self, timeout_millis: u64) -> bool {
        self.index.tick(timeout_millis)
    }

    #[must_use]
    pub fn results(&self, limit: usize) -> Vec<Arc<ClipboardEntry>> {
        self.results_for(ClipFilter::All, limit)
    }

    /// Matches of one type. The filter applies before the limit.
    #[must_use]
    pub fn results_for(&self, filter: ClipFilter, limit: usize) -> Vec<Arc<ClipboardEntry>> {
        let mut ranked = self.index.matched(usize::MAX);
        ranked.retain(|(_, entry)| filter.accepts(entry.kind));

        if self.index.query().is_empty() {
            ranked.sort_by(|(_, left), (_, right)| {
                right
                    .pinned
                    .cmp(&left.pinned)
                    .then_with(|| left.pin_order.cmp(&right.pin_order))
                    .then_with(|| right.last_used_at.cmp(&left.last_used_at))
                    .then_with(|| right.id.cmp(&left.id))
            });
        } else {
            ranked.sort_by_key(|(rank, entry)| {
                let adjusted = rank.saturating_sub(usize::from(entry.pinned) * PINNED_RANK_BONUS);
                (adjusted, !entry.pinned, *rank)
            });
        }

        ranked.truncate(limit);
        ranked.into_iter().map(|(_, entry)| entry).collect()
    }

    #[must_use]
    pub fn search_blocking(&mut self, query: &str, limit: usize) -> Vec<Arc<ClipboardEntry>> {
        let _ = self.index.search_blocking(query, limit);
        self.results(limit)
    }
}
