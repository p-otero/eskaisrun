//! Root Search index over applications and built-in commands.
//!
//! Root Search deliberately indexes only applications and built-in commands.
//! Dedicated command views own their own search indexes.

use std::sync::Arc;

use eskaisrun_core::{RootItemKey, RootItemKind};

use crate::nucleo_index::FuzzyIndex;

const MILLIS_PER_DAY: i64 = 86_400_000;
const MAX_FRECENCY_BONUS: usize = 2;
const USES_PER_BONUS: usize = 4;
const PREFIX_BONUS: usize = 2;
const EXACT_ALIAS_BONUS: usize = 1_000_000;
const MAX_USES_ACCOUNTED: i64 = 60;

/// One Root Search candidate. Alias, frecency and kind all participate in ranking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootItem {
    pub key: RootItemKey,
    pub title: String,
    pub subtitle: Option<String>,
    pub terms: Vec<String>,
    pub alias: Option<String>,
    pub use_count: i64,
    pub last_used_at: i64,
}

impl RootItem {
    #[must_use]
    pub fn haystack(&self) -> String {
        let mut haystack = self.title.clone();
        for term in &self.terms {
            haystack.push(' ');
            haystack.push_str(term);
        }
        if let Some(alias) = &self.alias {
            haystack.push(' ');
            haystack.push_str(alias);
        }
        haystack
    }

    #[must_use]
    pub fn frecency_score(&self) -> i64 {
        if self.last_used_at <= 0 {
            return 0;
        }

        let uses = self.use_count.clamp(0, MAX_USES_ACCOUNTED);
        self.last_used_at.saturating_add(uses.saturating_mul(MILLIS_PER_DAY))
    }

    fn is_exact_alias(&self, query: &str) -> bool {
        self.alias.as_deref().is_some_and(|alias| alias.eq_ignore_ascii_case(query.trim()))
    }

    fn has_title_prefix(&self, query: &str) -> bool {
        let query = query.trim();
        !query.is_empty() && self.title.to_lowercase().starts_with(&query.to_lowercase())
    }

    fn frecency_bonus(&self) -> usize {
        if self.last_used_at <= 0 {
            return 0;
        }

        let uses = usize::try_from(self.use_count.max(0)).unwrap_or(usize::MAX);
        (uses / USES_PER_BONUS).min(MAX_FRECENCY_BONUS)
    }
}

/// Fuzzy index fed by applications and built-in commands.
pub struct RootSearch {
    index: FuzzyIndex<RootItem>,
}

impl RootSearch {
    #[must_use]
    pub fn new(items: Vec<RootItem>) -> Self {
        let mut search = Self::new_with_notify(items, Arc::new(|| {}));
        search.index.settle();
        search
    }

    #[must_use]
    pub fn new_with_notify(items: Vec<RootItem>, notify: Arc<dyn Fn() + Send + Sync>) -> Self {
        let mut index = FuzzyIndex::new(Arc::new(RootItem::haystack), notify);
        index.replace_items(items);
        Self { index }
    }

    pub fn replace_items(&mut self, items: Vec<RootItem>) {
        self.index.replace_items(items);
    }

    pub fn set_query(&mut self, query: &str) {
        self.index.set_query(query);
    }

    #[must_use]
    pub fn tick(&mut self, timeout_millis: u64) -> bool {
        self.index.tick(timeout_millis)
    }

    /// Wait until every match is in. Returns whether the matches changed.
    pub fn settle(&mut self) -> bool {
        self.index.settle()
    }

    #[must_use]
    pub fn results(&self, limit: usize) -> Vec<RootItem> {
        let query = self.index.query();
        let empty_query = query.trim().is_empty();
        let mut ranked =
            if empty_query { self.index.matched(usize::MAX) } else { self.index.matched(limit) };

        if empty_query {
            ranked.sort_by(|(_, left), (_, right)| compare_for_empty_query(left, right));
            ranked.truncate(limit);
        } else {
            ranked.sort_by(|(left_rank, left), (right_rank, right)| {
                adjusted_rank(*left_rank, left, query)
                    .cmp(&adjusted_rank(*right_rank, right, query))
                    .then_with(|| right.frecency_score().cmp(&left.frecency_score()))
                    .then_with(|| left_rank.cmp(right_rank))
                    .then_with(|| left.key.to_string().cmp(&right.key.to_string()))
            });
        }

        ranked.into_iter().map(|(_, item)| item).collect()
    }

    #[must_use]
    pub fn search_blocking(&mut self, query: &str, limit: usize) -> Vec<RootItem> {
        let _ = self.index.search_blocking(query, limit);
        self.results(limit)
    }
}

fn compare_for_empty_query(left: &RootItem, right: &RootItem) -> std::cmp::Ordering {
    right
        .frecency_score()
        .cmp(&left.frecency_score())
        .then_with(|| kind_rank(left.key.kind).cmp(&kind_rank(right.key.kind)))
        .then_with(|| left.title.cmp(&right.title))
        .then_with(|| left.key.to_string().cmp(&right.key.to_string()))
}

fn adjusted_rank(rank: usize, item: &RootItem, query: &str) -> usize {
    let exact_alias = usize::from(item.is_exact_alias(query)).saturating_mul(EXACT_ALIAS_BONUS);
    let prefix = usize::from(item.has_title_prefix(query)).saturating_mul(PREFIX_BONUS);
    rank.saturating_sub(exact_alias).saturating_sub(prefix).saturating_sub(item.frecency_bonus())
}

const fn kind_rank(kind: RootItemKind) -> u8 {
    match kind {
        RootItemKind::BuiltInCommand => 0,
        RootItemKind::Application => 1,
        RootItemKind::WebPage => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(
        kind: RootItemKind,
        id: &str,
        title: &str,
        alias: Option<&str>,
        use_count: i64,
        last_used_at: i64,
    ) -> RootItem {
        RootItem {
            key: RootItemKey::new(kind, id),
            title: title.to_owned(),
            subtitle: None,
            terms: Vec::new(),
            alias: alias.map(str::to_owned),
            use_count,
            last_used_at,
        }
    }

    fn application(id: &str, title: &str) -> RootItem {
        item(RootItemKind::Application, id, title, None, 0, 0)
    }

    fn command() -> RootItem {
        item(RootItemKind::BuiltInCommand, "clipboard-history", "Clipboard History", None, 0, 0)
    }

    #[test]
    fn applications_and_commands_rank_together() {
        let items = vec![
            application("code", "Visual Studio Code"),
            application("chrome", "Google Chrome"),
            command(),
        ];
        let mut search = RootSearch::new(items);
        let results = search.search_blocking("code", 10);
        assert_eq!(results.first().map(|item| item.key.id.clone()), Some("code".to_owned()));
    }

    #[test]
    fn clipboard_command_matches_and_clipboard_entries_never_do() {
        let mut search =
            RootSearch::new(vec![command(), application("code", "Visual Studio Code")]);
        let results = search.search_blocking("clip", 10);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].key.kind, RootItemKind::BuiltInCommand);
    }

    #[test]
    fn empty_query_prefers_frecent_items_over_alphabetical_order() {
        let mut items: Vec<RootItem> = (0..60)
            .map(|index| application(&format!("aaa-{index}"), &format!("AAA App {index}")))
            .collect();
        items.push(item(
            RootItemKind::Application,
            "code",
            "Visual Studio Code",
            None,
            12,
            1_000_000,
        ));
        items.push(command());

        let mut search = RootSearch::new(items);
        let results = search.search_blocking("", 10);
        assert_eq!(results.first().map(|item| item.key.id.clone()), Some("code".to_owned()));
        assert!(results.iter().any(|item| item.key.kind == RootItemKind::BuiltInCommand));
    }

    #[test]
    fn exact_alias_match_prioritizes_configured_item() {
        let items = vec![
            application("code", "Visual Studio Code"),
            item(RootItemKind::Application, "spotify", "Spotify", Some("vs"), 1, 500),
        ];
        let mut search = RootSearch::new(items);
        let results = search.search_blocking("vs", 10);
        assert_eq!(results.first().map(|item| item.key.id.clone()), Some("spotify".to_owned()));
    }

    #[test]
    fn text_relevance_stays_dominant_over_frecency() {
        let items = vec![
            item(RootItemKind::Application, "spotify", "Spotify", None, 90, 9_000_000),
            application("code", "Visual Studio Code"),
        ];
        let mut search = RootSearch::new(items);
        let results = search.search_blocking("visual", 10);
        assert_eq!(results.first().map(|item| item.key.id.clone()), Some("code".to_owned()));
    }

    #[test]
    fn frecency_boosts_repeatedly_used_items() {
        let items = vec![
            application("one", "One Helper"),
            item(RootItemKind::Application, "two", "Two Helper", None, 5, 8_000_000),
        ];
        let mut search = RootSearch::new(items);
        let results = search.search_blocking("helper", 10);
        assert_eq!(results.first().map(|item| item.key.id.clone()), Some("two".to_owned()));
    }

    #[test]
    fn exact_title_match_beats_prefix_matches() {
        let items =
            vec![application("web", "Spotify Web Player"), application("spotify", "Spotify")];
        let mut search = RootSearch::new(items);
        let results = search.search_blocking("spotify", 10);
        assert_eq!(results.first().map(|item| item.key.id.clone()), Some("spotify".to_owned()));
    }

    #[test]
    fn alias_participates_in_fuzzy_matching_without_replacing_title() {
        let items =
            vec![item(RootItemKind::Application, "code", "Visual Studio Code", Some("vsc"), 0, 0)];
        let mut search = RootSearch::new(items);
        assert_eq!(search.search_blocking("vsc", 10).len(), 1);

        let results = search.search_blocking("visual", 10);
        assert_eq!(
            results.first().map(|item| item.title.clone()),
            Some("Visual Studio Code".to_owned())
        );
    }

    #[test]
    #[ignore = "manual performance evidence for M2b"]
    fn benchmark_root_search_scaling() {
        use std::time::Instant;

        for (applications, commands) in [(100_usize, 10_usize), (250, 25), (500, 50)] {
            let mut items: Vec<RootItem> = (0..applications)
                .map(|index| RootItem {
                    key: RootItemKey::new(RootItemKind::Application, format!("app-{index}")),
                    title: format!("Application {index} docker compose desktop"),
                    subtitle: None,
                    terms: vec!["application".to_owned()],
                    alias: (index % 5 == 0).then(|| format!("a{index}")),
                    use_count: i64::try_from(index % 40).unwrap_or(0),
                    last_used_at: i64::try_from(index).unwrap_or(0) * 1_000,
                })
                .collect();
            items.extend((0..commands).map(|index| RootItem {
                key: RootItemKey::new(RootItemKind::BuiltInCommand, format!("command-{index}")),
                title: format!("Built-in command {index}"),
                subtitle: None,
                terms: vec!["command".to_owned()],
                alias: None,
                use_count: i64::try_from(index).unwrap_or(0),
                last_used_at: i64::try_from(index).unwrap_or(0) * 1_000,
            }));

            let mut search = RootSearch::new(items);
            let started = Instant::now();
            let results = search.search_blocking("dck cmd", 20);
            let query_millis = started.elapsed().as_secs_f64() * 1_000.0;
            assert_ne!(results, []);

            let started = Instant::now();
            let empty = search.search_blocking("", 20);
            let empty_millis = started.elapsed().as_secs_f64() * 1_000.0;
            assert_ne!(empty, []);

            eprintln!(
                "[benchmark] root_search applications={applications} commands={commands} query_ms={query_millis:.3} empty_query_ms={empty_millis:.3}"
            );
        }
    }
}
