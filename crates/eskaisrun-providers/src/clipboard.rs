use std::{
    error::Error,
    fmt, fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use eskaisrun_core::{BUILTIN_COMMANDS, CommandId};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::nucleo_index::FuzzyIndex;

pub const DEFAULT_MAX_UNPINNED: usize = 500;
pub const DEFAULT_RETENTION_DAYS: i64 = 30;
const MILLIS_PER_DAY: i64 = 86_400_000;
const PINNED_RANK_BONUS: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardEntry {
    pub id: i64,
    pub text: String,
    pub content_hash: String,
    pub created_at: i64,
    pub last_used_at: i64,
    pub use_count: i64,
    pub pinned: bool,
    pub source_app: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
    pub max_unpinned: usize,
    pub retention_millis: i64,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            max_unpinned: DEFAULT_MAX_UNPINNED,
            retention_millis: DEFAULT_RETENTION_DAYS * MILLIS_PER_DAY,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCommandHotkey {
    pub canonical: String,
    pub display: String,
}

/// Persisted per-command configuration and usage used by Root Search.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandState {
    pub hotkey: Option<StoredCommandHotkey>,
    pub alias: Option<String>,
    pub use_count: i64,
    pub last_used_at: i64,
}

#[derive(Debug)]
pub enum ClipboardError {
    MissingLocalAppData,
    MissingEntry,
    Io(std::io::Error),
    Sql(rusqlite::Error),
}

impl fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingLocalAppData => f.write_str("LOCALAPPDATA is not available"),
            Self::MissingEntry => f.write_str("clipboard entry is missing"),
            Self::Io(error) => write!(f, "clipboard storage I/O error: {error}"),
            Self::Sql(error) => write!(f, "clipboard SQLite error: {error}"),
        }
    }
}

impl Error for ClipboardError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::MissingLocalAppData | Self::MissingEntry => None,
            Self::Io(error) => Some(error),
            Self::Sql(error) => Some(error),
        }
    }
}

impl From<std::io::Error> for ClipboardError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for ClipboardError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sql(error)
    }
}

/// SQLite boundary. Callers keep it off the GPUI render path.
pub struct ClipboardStore {
    connection: Connection,
    retention: RetentionPolicy,
}

impl ClipboardStore {
    /// # Errors
    /// Returns an error when LOCALAPPDATA or SQLite cannot be initialized.
    pub fn open_default() -> Result<Self, ClipboardError> {
        Self::open(default_database_path()?)
    }

    /// # Errors
    /// Returns an error when the directory or SQLite database cannot be initialized.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ClipboardError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path)?;
        let store = Self { connection, retention: RetentionPolicy::default() };
        store.initialize()?;
        Ok(store)
    }

    /// # Errors
    /// Returns an error when the in-memory schema cannot be initialized.
    pub fn open_in_memory() -> Result<Self, ClipboardError> {
        let connection = Connection::open_in_memory()?;
        let store = Self { connection, retention: RetentionPolicy::default() };
        store.initialize()?;
        Ok(store)
    }

    #[must_use]
    pub const fn retention_policy(&self) -> RetentionPolicy {
        self.retention
    }

    pub fn set_retention_policy(&mut self, retention: RetentionPolicy) {
        self.retention = retention;
    }

    /// Insert new text or promote an existing exact match.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot read or write Clipboard History.
    pub fn ingest_text(
        &self,
        text: &str,
        source_app: Option<&str>,
        now_millis: i64,
    ) -> Result<Option<ClipboardEntry>, ClipboardError> {
        if text.is_empty() {
            return Ok(None);
        }

        let existing = self
            .connection
            .query_row("SELECT id FROM clipboard_entries WHERE text = ?1", params![text], |row| {
                row.get::<_, i64>(0)
            })
            .optional()?;

        let id = if let Some(id) = existing {
            self.connection.execute(
                "UPDATE clipboard_entries
                 SET last_used_at = ?1, source_app = COALESCE(?2, source_app)
                 WHERE id = ?3",
                params![now_millis, source_app, id],
            )?;
            id
        } else {
            self.connection.execute(
                "INSERT INTO clipboard_entries
                 (text, content_hash, created_at, last_used_at, use_count, pinned, source_app)
                 VALUES (?1, ?2, ?3, ?3, 0, 0, ?4)",
                params![text, stable_content_hash(text), now_millis, source_app],
            )?;
            self.connection.last_insert_rowid()
        };

        self.apply_retention(now_millis)?;
        self.entry(id)
    }

    /// # Errors
    /// Returns an error when SQLite cannot read Clipboard History.
    pub fn recent(&self, limit: usize) -> Result<Vec<ClipboardEntry>, ClipboardError> {
        let mut statement = self.connection.prepare(
            "SELECT id, text, content_hash, created_at, last_used_at, use_count, pinned, source_app
             FROM clipboard_entries
             ORDER BY pinned DESC, last_used_at DESC, id DESC
             LIMIT ?1",
        )?;
        let rows = statement.query_map(params![sqlite_limit(limit)], map_entry)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(ClipboardError::from)
    }

    /// # Errors
    /// Returns an error when SQLite cannot read Clipboard History.
    pub fn entry(&self, id: i64) -> Result<Option<ClipboardEntry>, ClipboardError> {
        self.connection
            .query_row(
                "SELECT id, text, content_hash, created_at, last_used_at, use_count, pinned, source_app
                 FROM clipboard_entries WHERE id = ?1",
                params![id],
                map_entry,
            )
            .optional()
            .map_err(ClipboardError::from)
    }

    /// # Errors
    /// Returns an error when SQLite cannot update the entry.
    pub fn record_use(&self, id: i64, now_millis: i64) -> Result<(), ClipboardError> {
        self.connection.execute(
            "UPDATE clipboard_entries
             SET last_used_at = ?1, use_count = use_count + 1 WHERE id = ?2",
            params![now_millis, id],
        )?;
        Ok(())
    }

    /// # Errors
    /// Returns an error when SQLite cannot read or update the entry.
    pub fn toggle_pinned(&self, id: i64) -> Result<Option<bool>, ClipboardError> {
        let current = self
            .connection
            .query_row("SELECT pinned FROM clipboard_entries WHERE id = ?1", params![id], |row| {
                row.get::<_, bool>(0)
            })
            .optional()?;

        let Some(current) = current else {
            return Ok(None);
        };
        let next = !current;
        self.connection
            .execute("UPDATE clipboard_entries SET pinned = ?1 WHERE id = ?2", params![next, id])?;
        Ok(Some(next))
    }

    /// # Errors
    /// Returns an error when SQLite cannot apply retention.
    pub fn apply_retention(&self, now_millis: i64) -> Result<(), ClipboardError> {
        let cutoff = now_millis.saturating_sub(self.retention.retention_millis);
        self.connection.execute(
            "DELETE FROM clipboard_entries WHERE pinned = 0 AND last_used_at < ?1",
            params![cutoff],
        )?;
        self.connection.execute(
            "DELETE FROM clipboard_entries
             WHERE id IN (
               SELECT id FROM clipboard_entries WHERE pinned = 0
               ORDER BY last_used_at DESC, id DESC LIMIT -1 OFFSET ?1
             )",
            params![sqlite_limit(self.retention.max_unpinned)],
        )?;
        Ok(())
    }

    /// # Errors
    /// Returns an error when SQLite cannot read command configuration.
    pub fn command_hotkey(
        &self,
        command: CommandId,
    ) -> Result<Option<StoredCommandHotkey>, ClipboardError> {
        Ok(self.command_state(command)?.hotkey)
    }

    /// # Errors
    /// Returns an error when SQLite cannot read command configuration.
    pub fn command_state(&self, command: CommandId) -> Result<CommandState, ClipboardError> {
        self.connection
            .query_row(
                "SELECT hotkey_canonical, hotkey_display, alias, use_count, last_used_at
                 FROM command_config WHERE command_id = ?1",
                params![command.as_str()],
                |row| {
                    let canonical: Option<String> = row.get(0)?;
                    let display: Option<String> = row.get(1)?;
                    Ok(CommandState {
                        hotkey: match (canonical, display) {
                            (Some(canonical), Some(display)) => {
                                Some(StoredCommandHotkey { canonical, display })
                            }
                            _ => None,
                        },
                        alias: row.get(2)?,
                        use_count: row.get::<_, Option<i64>>(3)?.unwrap_or(0),
                        last_used_at: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    })
                },
            )
            .optional()
            .map_err(ClipboardError::from)
            .map(std::option::Option::unwrap_or_default)
    }

    /// # Errors
    /// Returns an error when SQLite cannot read command configuration.
    pub fn command_states(&self) -> Result<Vec<(CommandId, CommandState)>, ClipboardError> {
        let mut states = Vec::with_capacity(BUILTIN_COMMANDS.len());
        for definition in &BUILTIN_COMMANDS {
            states.push((definition.id, self.command_state(definition.id)?));
        }
        Ok(states)
    }

    /// # Errors
    /// Returns an error when SQLite cannot persist command configuration.
    pub fn save_command_hotkey(
        &self,
        command: CommandId,
        hotkey: &StoredCommandHotkey,
    ) -> Result<(), ClipboardError> {
        self.connection.execute(
            "INSERT INTO command_config (command_id, hotkey_canonical, hotkey_display)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(command_id) DO UPDATE SET
               hotkey_canonical = excluded.hotkey_canonical,
               hotkey_display = excluded.hotkey_display",
            params![command.as_str(), hotkey.canonical, hotkey.display],
        )?;
        Ok(())
    }

    /// # Errors
    /// Returns an error when SQLite cannot clear command configuration.
    pub fn clear_command_hotkey(&self, command: CommandId) -> Result<(), ClipboardError> {
        self.connection.execute(
            "UPDATE command_config SET hotkey_canonical = NULL, hotkey_display = NULL
             WHERE command_id = ?1",
            params![command.as_str()],
        )?;
        Ok(())
    }

    /// # Errors
    /// Returns an error when SQLite cannot persist the command alias.
    pub fn save_command_alias(
        &self,
        command: CommandId,
        alias: Option<&str>,
    ) -> Result<(), ClipboardError> {
        self.connection.execute(
            "INSERT INTO command_config (command_id, alias) VALUES (?1, ?2)
             ON CONFLICT(command_id) DO UPDATE SET alias = excluded.alias",
            params![command.as_str(), alias],
        )?;
        Ok(())
    }

    /// # Errors
    /// Returns an error when SQLite cannot persist command usage.
    pub fn record_command_use(
        &self,
        command: CommandId,
        now_millis: i64,
    ) -> Result<(), ClipboardError> {
        self.connection.execute(
            "INSERT INTO command_config (command_id, use_count, last_used_at)
             VALUES (?1, 1, ?2)
             ON CONFLICT(command_id) DO UPDATE SET
               use_count = use_count + 1,
               last_used_at = excluded.last_used_at",
            params![command.as_str(), now_millis],
        )?;
        Ok(())
    }

    fn initialize(&self) -> Result<(), ClipboardError> {
        self.connection.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS clipboard_entries (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               text TEXT NOT NULL UNIQUE,
               content_hash TEXT NOT NULL,
               created_at INTEGER NOT NULL,
               last_used_at INTEGER NOT NULL,
               use_count INTEGER NOT NULL DEFAULT 0,
               pinned INTEGER NOT NULL DEFAULT 0,
               source_app TEXT
             );
             CREATE INDEX IF NOT EXISTS idx_clipboard_recency
               ON clipboard_entries(pinned DESC, last_used_at DESC);
             CREATE INDEX IF NOT EXISTS idx_clipboard_hash
               ON clipboard_entries(content_hash);
             CREATE TABLE IF NOT EXISTS command_config (
               command_id TEXT PRIMARY KEY,
               hotkey_canonical TEXT,
               hotkey_display TEXT,
               alias TEXT,
               use_count INTEGER NOT NULL DEFAULT 0,
               last_used_at INTEGER NOT NULL DEFAULT 0
             );",
        )?;
        self.migrate_command_config()?;
        Ok(())
    }

    fn migrate_command_config(&self) -> Result<(), ClipboardError> {
        if self.has_column("command_config", "alias")? {
            return Ok(());
        }

        self.connection.execute_batch(
            "ALTER TABLE command_config RENAME TO command_config_legacy;
             CREATE TABLE command_config (
               command_id TEXT PRIMARY KEY,
               hotkey_canonical TEXT,
               hotkey_display TEXT,
               alias TEXT,
               use_count INTEGER NOT NULL DEFAULT 0,
               last_used_at INTEGER NOT NULL DEFAULT 0
             );
             INSERT INTO command_config (command_id, hotkey_canonical, hotkey_display)
               SELECT command_id, hotkey_canonical, hotkey_display FROM command_config_legacy;
             DROP TABLE command_config_legacy;",
        )?;
        Ok(())
    }

    fn has_column(&self, table: &str, column: &str) -> Result<bool, ClipboardError> {
        let mut statement = self.connection.prepare(&format!("PRAGMA table_info({table})"))?;
        let columns = statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(columns.iter().any(|name| name == column))
    }
}

/// One-shot guard for clipboard writes generated by `EskaisRun`.
#[derive(Debug, Default)]
pub struct ClipboardIngestionGate {
    suppressed_hash: Option<String>,
}

impl ClipboardIngestionGate {
    pub fn suppress_next(&mut self, text: &str) {
        self.suppressed_hash = Some(stable_content_hash(text));
    }

    pub fn clear_suppression(&mut self) {
        self.suppressed_hash = None;
    }

    pub fn should_ingest(&mut self, text: &str) -> bool {
        let hash = stable_content_hash(text);
        if self.suppressed_hash.as_deref() == Some(hash.as_str()) {
            self.suppressed_hash = None;
            false
        } else {
            true
        }
    }
}

/// In-memory fuzzy index. It never touches SQLite.
pub struct ClipboardSearch {
    index: FuzzyIndex<ClipboardEntry>,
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
        let mut index =
            FuzzyIndex::new(Arc::new(|entry: &ClipboardEntry| entry.text.clone()), notify);
        index.replace_items(entries);
        Self { index }
    }

    pub fn replace_entries(&mut self, entries: Vec<ClipboardEntry>) {
        self.index.replace_items(entries);
    }

    pub fn set_query(&mut self, query: &str) {
        self.index.set_query(query);
    }

    #[must_use]
    pub fn tick(&mut self, timeout_millis: u64) -> bool {
        self.index.tick(timeout_millis)
    }

    #[must_use]
    pub fn results(&self, limit: usize) -> Vec<ClipboardEntry> {
        let mut ranked = self.index.matched(limit);

        if self.index.query().is_empty() {
            ranked.sort_by(|(_, left), (_, right)| {
                right
                    .pinned
                    .cmp(&left.pinned)
                    .then_with(|| right.last_used_at.cmp(&left.last_used_at))
                    .then_with(|| right.id.cmp(&left.id))
            });
        } else {
            ranked.sort_by(|(left_rank, left), (right_rank, right)| {
                let left_adjusted =
                    left_rank.saturating_sub(usize::from(left.pinned) * PINNED_RANK_BONUS);
                let right_adjusted =
                    right_rank.saturating_sub(usize::from(right.pinned) * PINNED_RANK_BONUS);

                left_adjusted
                    .cmp(&right_adjusted)
                    .then_with(|| right.pinned.cmp(&left.pinned))
                    .then_with(|| left_rank.cmp(right_rank))
            });
        }

        ranked.into_iter().map(|(_, entry)| entry).collect()
    }

    #[must_use]
    pub fn search_blocking(&mut self, query: &str, limit: usize) -> Vec<ClipboardEntry> {
        let _ = self.index.search_blocking(query, limit);
        self.results(limit)
    }
}

/// # Errors
/// Returns an error when LOCALAPPDATA is unavailable.
pub fn default_database_path() -> Result<PathBuf, ClipboardError> {
    crate::storage::default_database_path().map_err(|_| ClipboardError::MissingLocalAppData)
}

#[must_use]
pub fn epoch_millis() -> i64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |duration| duration.as_millis());
    i64::try_from(millis).unwrap_or(i64::MAX)
}

fn stable_content_hash(text: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn sqlite_limit(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

fn map_entry(row: &Row<'_>) -> rusqlite::Result<ClipboardEntry> {
    Ok(ClipboardEntry {
        id: row.get(0)?,
        text: row.get(1)?,
        content_hash: row.get(2)?,
        created_at: row.get(3)?,
        last_used_at: row.get(4)?,
        use_count: row.get(5)?,
        pinned: row.get(6)?,
        source_app: row.get(7)?,
    })
}

#[cfg(test)]
mod tests {
    use std::{
        env, fs,
        sync::atomic::{AtomicU64, Ordering as AtomicOrdering},
        time::Instant,
    };

    use super::*;

    static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    fn sample(id: i64, text: &str, last_used_at: i64, pinned: bool) -> ClipboardEntry {
        ClipboardEntry {
            id,
            text: text.to_owned(),
            content_hash: stable_content_hash(text),
            created_at: last_used_at,
            last_used_at,
            use_count: 0,
            pinned,
            source_app: None,
        }
    }

    fn test_path() -> PathBuf {
        let sequence = TEST_SEQUENCE.fetch_add(1, AtomicOrdering::Relaxed);
        env::temp_dir()
            .join(format!("eskaisrun-clipboard-{}-{sequence}.sqlite", std::process::id()))
    }

    #[test]
    fn dedupe_promotes_recency() -> Result<(), ClipboardError> {
        let store = ClipboardStore::open_in_memory()?;
        let _ = store.ingest_text("cargo test", Some("Terminal"), 100)?;
        let _ = store.ingest_text("cargo test", Some("Terminal"), 200)?;
        let entries = store.recent(10)?;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].last_used_at, 200);
        Ok(())
    }

    #[test]
    fn persistence_pin_and_hotkey_survive_restart() -> Result<(), ClipboardError> {
        let path = test_path();
        {
            let store = ClipboardStore::open(&path)?;
            let inserted = store
                .ingest_text("persistent", None, 1_000)?
                .ok_or(ClipboardError::MissingEntry)?;
            assert_eq!(store.toggle_pinned(inserted.id)?, Some(true));
            store.save_command_hotkey(
                CommandId::ClipboardHistory,
                &StoredCommandHotkey {
                    canonical: "CONTROL+Semicolon".to_owned(),
                    display: "Ctrl+Ñ".to_owned(),
                },
            )?;
        }
        {
            let store = ClipboardStore::open(&path)?;
            assert!(store.recent(10)?[0].pinned);
            assert_eq!(
                store.command_hotkey(CommandId::ClipboardHistory)?,
                Some(StoredCommandHotkey {
                    canonical: "CONTROL+Semicolon".to_owned(),
                    display: "Ctrl+Ñ".to_owned(),
                })
            );
            store.clear_command_hotkey(CommandId::ClipboardHistory)?;
        }
        {
            let store = ClipboardStore::open(&path)?;
            assert_eq!(store.command_hotkey(CommandId::ClipboardHistory)?, None);
        }
        let _ = fs::remove_file(path);
        Ok(())
    }

    #[test]
    fn pinned_entries_ignore_retention() -> Result<(), ClipboardError> {
        let mut store = ClipboardStore::open_in_memory()?;
        store.set_retention_policy(RetentionPolicy { max_unpinned: 2, retention_millis: 100 });
        let old = store.ingest_text("old", None, 10)?.ok_or(ClipboardError::MissingEntry)?;
        assert_eq!(store.toggle_pinned(old.id)?, Some(true));
        let _ = store.ingest_text("one", None, 150)?;
        let _ = store.ingest_text("two", None, 160)?;
        let _ = store.ingest_text("three", None, 170)?;
        store.apply_retention(200)?;
        let entries = store.recent(10)?;
        assert!(entries.iter().any(|entry| entry.text == "old" && entry.pinned));
        assert_eq!(entries.iter().filter(|entry| !entry.pinned).count(), 2);
        Ok(())
    }

    #[test]
    fn record_use_updates_recency_and_count() -> Result<(), ClipboardError> {
        let store = ClipboardStore::open_in_memory()?;
        let inserted =
            store.ingest_text("use me", None, 100)?.ok_or(ClipboardError::MissingEntry)?;
        store.record_use(inserted.id, 500)?;
        let updated = store.entry(inserted.id)?.ok_or(ClipboardError::MissingEntry)?;
        assert_eq!(updated.last_used_at, 500);
        assert_eq!(updated.use_count, 1);
        Ok(())
    }

    #[test]
    fn self_write_is_suppressed_once_without_consuming_on_unrelated_events() {
        let mut gate = ClipboardIngestionGate::default();
        gate.suppress_next("chosen text");

        assert!(gate.should_ingest("unrelated user copy"));
        assert!(!gate.should_ingest("chosen text"));
        assert!(gate.should_ingest("chosen text"));
    }

    #[test]
    fn command_alias_and_usage_persist_without_touching_the_hotkey() -> Result<(), ClipboardError> {
        let store = ClipboardStore::open_in_memory()?;
        store.save_command_hotkey(
            CommandId::ClipboardHistory,
            &StoredCommandHotkey {
                canonical: "CONTROL+Semicolon".to_owned(),
                display: "Ctrl+Ñ".to_owned(),
            },
        )?;
        store.save_command_alias(CommandId::ClipboardHistory, Some("cb"))?;
        store.record_command_use(CommandId::ClipboardHistory, 4_200)?;

        let state = store.command_state(CommandId::ClipboardHistory)?;
        assert_eq!(state.alias.as_deref(), Some("cb"));
        assert_eq!(state.use_count, 1);
        assert_eq!(state.last_used_at, 4_200);
        assert_eq!(
            state.hotkey,
            Some(StoredCommandHotkey {
                canonical: "CONTROL+Semicolon".to_owned(),
                display: "Ctrl+Ñ".to_owned(),
            })
        );

        store.clear_command_hotkey(CommandId::ClipboardHistory)?;
        let state = store.command_state(CommandId::ClipboardHistory)?;
        assert_eq!(state.hotkey, None);
        assert_eq!(state.alias.as_deref(), Some("cb"));

        store.save_command_alias(CommandId::ClipboardHistory, None)?;
        assert_eq!(store.command_state(CommandId::ClipboardHistory)?.alias, None);

        let states = store.command_states()?;
        assert_eq!(states.len(), BUILTIN_COMMANDS.len());
        assert_eq!(states[0].0, CommandId::ClipboardHistory);
        assert_eq!(states[0].1.use_count, 1);
        Ok(())
    }

    #[test]
    fn legacy_command_config_migrates_hotkeys() -> Result<(), ClipboardError> {
        let path = test_path();
        {
            let connection = Connection::open(&path)?;
            connection.execute_batch(
                "CREATE TABLE command_config (
                   command_id TEXT PRIMARY KEY,
                   hotkey_canonical TEXT NOT NULL,
                   hotkey_display TEXT NOT NULL
                 );
                 INSERT INTO command_config VALUES ('clipboard-history', 'CONTROL+Semicolon', 'Ctrl+Ñ');",
            )?;
        }
        {
            let store = ClipboardStore::open(&path)?;
            assert_eq!(
                store.command_hotkey(CommandId::ClipboardHistory)?,
                Some(StoredCommandHotkey {
                    canonical: "CONTROL+Semicolon".to_owned(),
                    display: "Ctrl+Ñ".to_owned(),
                })
            );
            store.save_command_alias(CommandId::ClipboardHistory, Some("cb"))?;
            assert_eq!(
                store.command_state(CommandId::ClipboardHistory)?.alias.as_deref(),
                Some("cb")
            );
        }
        let _ = fs::remove_file(path);
        Ok(())
    }

    #[test]
    fn nucleo_search_is_fuzzy_with_pin_bonus() {
        let mut search = ClipboardSearch::new(vec![
            sample(1, "docker compose up -d", 100, false),
            sample(2, "documentation update", 200, true),
            sample(3, "hello world", 300, false),
        ]);
        assert!(search.search_blocking("dcu", 10).iter().any(|entry| entry.id == 1));
        assert_eq!(search.search_blocking("do", 10).first().map(|entry| entry.id), Some(2));
    }

    #[test]
    fn empty_query_orders_pinned_then_recent() {
        let mut search = ClipboardSearch::new(vec![
            sample(1, "recent", 300, false),
            sample(2, "pinned", 100, true),
            sample(3, "older", 200, false),
        ]);
        let ids: Vec<_> =
            search.search_blocking("", 10).into_iter().map(|entry| entry.id).collect();
        assert_eq!(ids, vec![2, 1, 3]);
    }

    #[test]
    #[ignore = "manual performance evidence for M2a"]
    fn benchmark_100_1k_10k() {
        for size in [100_usize, 1_000, 10_000] {
            let entries = (0..size)
                .map(|index| {
                    let id = i64::try_from(index).unwrap_or(i64::MAX);
                    sample(
                        id,
                        &format!("clipboard entry {index} docker compose command"),
                        id,
                        index % 251 == 0,
                    )
                })
                .collect();
            let mut search = ClipboardSearch::new(entries);
            let started = Instant::now();
            let results = search.search_blocking("dck cmd", 20);
            assert!(!results.is_empty());
            eprintln!(
                "[benchmark] clipboard_search entries={size} elapsed_ms={:.3}",
                started.elapsed().as_secs_f64() * 1_000.0
            );
        }
    }
}
