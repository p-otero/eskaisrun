use std::{
    error::Error,
    fmt::{self, Write as _},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use eskaisrun_core::{
    BUILTIN_COMMANDS, CommandId,
    clipboard::{ClipFilter, ClipKind},
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::nucleo_index::FuzzyIndex;

pub const DEFAULT_MAX_UNPINNED: usize = 500;
pub const DEFAULT_RETENTION_DAYS: i64 = 30;
/// Images are much larger than text, so they get a tighter cap of their own.
pub const DEFAULT_MAX_UNPINNED_IMAGES: usize = 100;
/// How much of each text stays in memory for listing and searching.
pub const LIST_TEXT_CHARS: usize = 2_000;
const IMAGE_KEY_PREFIX: &str = "eskaisrun-image:";
const MILLIS_PER_DAY: i64 = 86_400_000;
const PINNED_RANK_BONUS: usize = 2;

/// Image payload metadata; the pixels stay on disk as PNG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardImage {
    pub width: u32,
    pub height: u32,
    pub byte_size: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardEntry {
    pub id: i64,
    /// The start of the text, at most [`LIST_TEXT_CHARS`]; empty for images.
    /// [`ClipboardStore::full_text`] reads the whole of it.
    pub text: String,
    pub kind: ClipKind,
    pub image: Option<ClipboardImage>,
    /// Characters in the full text.
    pub char_count: i64,
    pub label: Option<String>,
    pub pin_order: i64,
    pub content_hash: String,
    pub created_at: i64,
    pub last_used_at: i64,
    pub use_count: i64,
    pub pinned: bool,
    pub source_app: Option<String>,
}

impl ClipboardEntry {
    /// Whether `text` was cut and the rest is only in the database.
    #[must_use]
    pub fn is_truncated(&self) -> bool {
        usize::try_from(self.char_count).unwrap_or(usize::MAX) > LIST_TEXT_CHARS
    }

    fn haystack(&self) -> String {
        let mut haystack = self.label.clone().unwrap_or_default();
        haystack.push(' ');
        haystack.push_str(&self.text);
        if let Some(image) = self.image {
            // Writing to a `String` cannot fail.
            let _ = write!(haystack, "image {}x{}", image.width, image.height);
        }
        if let Some(source) = &self.source_app {
            haystack.push(' ');
            haystack.push_str(source);
        }
        haystack
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
    pub max_unpinned: usize,
    pub max_unpinned_images: usize,
    pub retention_millis: i64,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            max_unpinned: DEFAULT_MAX_UNPINNED,
            max_unpinned_images: DEFAULT_MAX_UNPINNED_IMAGES,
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

/// SQLite boundary. Callers keep it off the UI thread.
pub struct ClipboardStore {
    connection: Connection,
    retention: RetentionPolicy,
    /// `None` for in-memory stores, which cannot hold images.
    image_dir: Option<PathBuf>,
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
        let image_dir = path.parent().map(|parent| parent.join("clipboard-images"));
        let store = Self { connection, retention: RetentionPolicy::default(), image_dir };
        store.initialize()?;
        Ok(store)
    }

    /// # Errors
    /// Returns an error when the in-memory schema cannot be initialized.
    pub fn open_in_memory() -> Result<Self, ClipboardError> {
        let connection = Connection::open_in_memory()?;
        let store = Self { connection, retention: RetentionPolicy::default(), image_dir: None };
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
                 (text, content_hash, created_at, last_used_at, source_app, kind, preview, char_count)
                 VALUES (?1, ?2, ?3, ?3, ?4, ?5, ?6, ?7)",
                params![
                    text,
                    stable_content_hash(text.as_bytes()),
                    now_millis,
                    source_app,
                    kind_name(ClipKind::of_text(text)),
                    list_text(text),
                    sqlite_limit(text.chars().count()),
                ],
            )?;
            self.connection.last_insert_rowid()
        };

        self.apply_retention(now_millis)?;
        self.entry(id)
    }

    /// Store a copied image as a PNG file, or promote it when it is already there.
    ///
    /// # Errors
    /// Returns an error when the image file or SQLite cannot be written.
    pub fn ingest_image(
        &self,
        png: &[u8],
        size: (u32, u32),
        source_app: Option<&str>,
        now_millis: i64,
    ) -> Result<Option<ClipboardEntry>, ClipboardError> {
        let Some(directory) = &self.image_dir else {
            return Ok(None);
        };
        let hash = stable_content_hash(png);
        let file = directory.join(format!("{hash}.png"));
        if !file.exists() {
            fs::create_dir_all(directory)?;
            fs::write(&file, png)?;
        }
        self.connection.execute(
            "INSERT INTO clipboard_entries
             (text, content_hash, created_at, last_used_at, source_app, kind,
              image_width, image_height, image_bytes)
             VALUES (?1, ?2, ?3, ?3, ?4, 'image', ?5, ?6, ?7)
             ON CONFLICT(text) DO UPDATE SET
               last_used_at = excluded.last_used_at,
               source_app = COALESCE(excluded.source_app, source_app)",
            params![
                format!("{IMAGE_KEY_PREFIX}{hash}"),
                hash,
                now_millis,
                source_app,
                size.0,
                size.1,
                sqlite_limit(png.len()),
            ],
        )?;
        self.apply_retention(now_millis)?;
        self.connection
            .query_row(
                &format!("SELECT {ENTRY_COLUMNS} FROM clipboard_entries WHERE text = ?1"),
                params![format!("{IMAGE_KEY_PREFIX}{hash}")],
                map_entry,
            )
            .optional()
            .map_err(ClipboardError::from)
    }

    /// PNG file of an image entry.
    #[must_use]
    pub fn image_path(&self, entry: &ClipboardEntry) -> Option<PathBuf> {
        entry.image?;
        Some(self.image_dir.as_ref()?.join(format!("{}.png", entry.content_hash)))
    }

    /// Pinned entries in their own order, then the rest by recency.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot read Clipboard History.
    pub fn recent(&self, limit: usize) -> Result<Vec<ClipboardEntry>, ClipboardError> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {ENTRY_COLUMNS} FROM clipboard_entries
             ORDER BY pinned DESC, CASE WHEN pinned THEN pin_order END, last_used_at DESC, id DESC
             LIMIT ?1"
        ))?;
        let rows = statement.query_map(params![sqlite_limit(limit)], map_entry)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(ClipboardError::from)
    }

    /// # Errors
    /// Returns an error when SQLite cannot read Clipboard History.
    pub fn entry(&self, id: i64) -> Result<Option<ClipboardEntry>, ClipboardError> {
        self.connection
            .query_row(
                &format!("SELECT {ENTRY_COLUMNS} FROM clipboard_entries WHERE id = ?1"),
                params![id],
                map_entry,
            )
            .optional()
            .map_err(ClipboardError::from)
    }

    /// The whole copied text; `None` for images and missing entries.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot read Clipboard History.
    pub fn full_text(&self, id: i64) -> Result<Option<String>, ClipboardError> {
        self.connection
            .query_row(
                "SELECT text FROM clipboard_entries WHERE id = ?1 AND kind <> 'image'",
                params![id],
                |row| row.get(0),
            )
            .optional()
            .map_err(ClipboardError::from)
    }

    /// # Errors
    /// Returns an error when SQLite cannot delete the entry.
    pub fn delete(&self, id: i64) -> Result<bool, ClipboardError> {
        Ok(self.delete_where("id = ?1", params![id])? > 0)
    }

    /// Delete everything that is not pinned and return how many entries went.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot delete the entries.
    pub fn clear_unpinned(&self) -> Result<usize, ClipboardError> {
        self.delete_where("pinned = 0", params![])
    }

    /// Name an entry so it is easy to find; an empty label removes it.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot update the entry.
    pub fn set_label(&self, id: i64, label: Option<&str>) -> Result<(), ClipboardError> {
        let label = label.map(str::trim).filter(|label| !label.is_empty());
        self.connection
            .execute("UPDATE clipboard_entries SET label = ?1 WHERE id = ?2", params![label, id])?;
        Ok(())
    }

    /// Swap a pinned entry with its neighbour. Returns whether it moved.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot reorder the pins.
    pub fn move_pin(&self, id: i64, up: bool) -> Result<bool, ClipboardError> {
        let mut pins: Vec<i64> = {
            let mut statement = self.connection.prepare(
                "SELECT id FROM clipboard_entries WHERE pinned = 1
                 ORDER BY pin_order, last_used_at DESC, id DESC",
            )?;
            statement.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let Some(from) = pins.iter().position(|pin| *pin == id) else {
            return Ok(false);
        };
        let to = if up { from.checked_sub(1) } else { Some(from + 1) };
        let Some(to) = to.filter(|to| *to < pins.len()) else {
            return Ok(false);
        };
        pins.swap(from, to);
        let transaction = self.connection.unchecked_transaction()?;
        for (order, pin) in pins.iter().enumerate() {
            transaction.execute(
                "UPDATE clipboard_entries SET pin_order = ?1 WHERE id = ?2",
                params![sqlite_limit(order + 1), pin],
            )?;
        }
        transaction.commit()?;
        Ok(true)
    }

    /// Delete rows and the image files that belonged to them.
    fn delete_where(
        &self,
        condition: &str,
        parameters: impl rusqlite::Params,
    ) -> Result<usize, ClipboardError> {
        let mut statement = self.connection.prepare(&format!(
            "DELETE FROM clipboard_entries WHERE {condition} RETURNING kind, content_hash"
        ))?;
        let deleted = statement
            .query_map(parameters, |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if let Some(directory) = &self.image_dir {
            for (_, hash) in deleted.iter().filter(|(kind, _)| kind == "image") {
                let _ = fs::remove_file(directory.join(format!("{hash}.png")));
            }
        }
        Ok(deleted.len())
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
        // New pins go last so the ones already there keep their place.
        self.connection.execute(
            "UPDATE clipboard_entries SET pinned = ?1,
               pin_order = CASE WHEN ?1 THEN
                 (SELECT COALESCE(MAX(pin_order), 0) + 1 FROM clipboard_entries WHERE pinned = 1)
               ELSE 0 END
             WHERE id = ?2",
            params![next, id],
        )?;
        Ok(Some(next))
    }

    /// # Errors
    /// Returns an error when SQLite cannot apply retention.
    pub fn apply_retention(&self, now_millis: i64) -> Result<(), ClipboardError> {
        let cutoff = now_millis.saturating_sub(self.retention.retention_millis);
        self.delete_where("pinned = 0 AND last_used_at < ?1", params![cutoff])?;
        self.delete_where(
            "id IN (SELECT id FROM clipboard_entries WHERE pinned = 0
                    ORDER BY last_used_at DESC, id DESC LIMIT -1 OFFSET ?1)",
            params![sqlite_limit(self.retention.max_unpinned)],
        )?;
        self.delete_where(
            "id IN (SELECT id FROM clipboard_entries WHERE pinned = 0 AND kind = 'image'
                    ORDER BY last_used_at DESC, id DESC LIMIT -1 OFFSET ?1)",
            params![sqlite_limit(self.retention.max_unpinned_images)],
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
             PRAGMA cache_size = -512;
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
        self.migrate_clipboard_entries()?;
        Ok(())
    }

    /// Add kinds, labels, images and pin order to databases written before 0.2.
    fn migrate_clipboard_entries(&self) -> Result<(), ClipboardError> {
        if self.has_column("clipboard_entries", "kind")? {
            return Ok(());
        }

        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute_batch(&format!(
            "ALTER TABLE clipboard_entries ADD COLUMN kind TEXT NOT NULL DEFAULT 'text';
             ALTER TABLE clipboard_entries ADD COLUMN preview TEXT NOT NULL DEFAULT '';
             ALTER TABLE clipboard_entries ADD COLUMN char_count INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE clipboard_entries ADD COLUMN label TEXT;
             ALTER TABLE clipboard_entries ADD COLUMN pin_order INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE clipboard_entries ADD COLUMN image_width INTEGER;
             ALTER TABLE clipboard_entries ADD COLUMN image_height INTEGER;
             ALTER TABLE clipboard_entries ADD COLUMN image_bytes INTEGER;
             UPDATE clipboard_entries
               SET preview = substr(text, 1, {LIST_TEXT_CHARS}), char_count = length(text);
             UPDATE clipboard_entries AS entry SET pin_order = 1 + (
               SELECT COUNT(*) FROM clipboard_entries AS other
               WHERE other.pinned = 1 AND (other.last_used_at, other.id) > (entry.last_used_at, entry.id)
             ) WHERE pinned = 1;"
        ))?;
        {
            let mut read = transaction.prepare("SELECT id, preview FROM clipboard_entries")?;
            let previews = read
                .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut write =
                transaction.prepare("UPDATE clipboard_entries SET kind = ?1 WHERE id = ?2")?;
            for (id, preview) in previews {
                write.execute(params![kind_name(ClipKind::of_text(&preview)), id])?;
            }
        }
        transaction.commit()?;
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

fn stable_content_hash(bytes: &[u8]) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn sqlite_limit(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

fn list_text(text: &str) -> &str {
    text.char_indices().nth(LIST_TEXT_CHARS).map_or(text, |(end, _)| &text[..end])
}

const fn kind_name(kind: ClipKind) -> &'static str {
    match kind {
        ClipKind::Text => "text",
        ClipKind::Link => "link",
        ClipKind::Code => "code",
        ClipKind::Color => "color",
        ClipKind::Image => "image",
    }
}

fn kind_from_name(name: &str) -> ClipKind {
    match name {
        "link" => ClipKind::Link,
        "code" => ClipKind::Code,
        "color" => ClipKind::Color,
        "image" => ClipKind::Image,
        _ => ClipKind::Text,
    }
}

const ENTRY_COLUMNS: &str = "id, preview, content_hash, created_at, last_used_at, use_count, \
     pinned, source_app, kind, char_count, label, pin_order, image_width, image_height, image_bytes";

fn map_entry(row: &Row<'_>) -> rusqlite::Result<ClipboardEntry> {
    let kind = kind_from_name(&row.get::<_, String>(8)?);
    let image = match (kind, row.get(12)?, row.get(13)?) {
        (ClipKind::Image, Some(width), Some(height)) => Some(ClipboardImage {
            width,
            height,
            byte_size: row.get::<_, Option<i64>>(14)?.unwrap_or(0),
        }),
        _ => None,
    };
    Ok(ClipboardEntry {
        id: row.get(0)?,
        text: row.get(1)?,
        kind,
        image,
        char_count: row.get(9)?,
        label: row.get(10)?,
        pin_order: row.get(11)?,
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
            kind: ClipKind::of_text(text),
            image: None,
            char_count: sqlite_limit(text.chars().count()),
            label: None,
            pin_order: 0,
            content_hash: stable_content_hash(text.as_bytes()),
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
        store.set_retention_policy(RetentionPolicy {
            max_unpinned: 2,
            retention_millis: 100,
            ..RetentionPolicy::default()
        });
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

    /// A directory of its own, so image files never land next to other tests.
    fn test_dir() -> PathBuf {
        test_path().with_extension("dir")
    }

    fn ids(entries: &[ClipboardEntry]) -> Vec<i64> {
        entries.iter().map(|entry| entry.id).collect()
    }

    #[test]
    fn long_texts_are_listed_cut_and_read_whole() -> Result<(), ClipboardError> {
        let store = ClipboardStore::open_in_memory()?;
        let text = "ñ".repeat(LIST_TEXT_CHARS + 5);
        let entry = store.ingest_text(&text, None, 1)?.ok_or(ClipboardError::MissingEntry)?;
        assert!(entry.is_truncated());
        assert_eq!(entry.text.chars().count(), LIST_TEXT_CHARS);
        assert_eq!(store.full_text(entry.id)?.as_deref(), Some(text.as_str()));
        Ok(())
    }

    #[test]
    fn pins_keep_their_order_and_can_be_moved() -> Result<(), ClipboardError> {
        let store = ClipboardStore::open_in_memory()?;
        let mut pins = Vec::new();
        for (index, text) in ["a", "b", "c"].into_iter().enumerate() {
            let entry = store
                .ingest_text(text, None, 100 + sqlite_limit(index))?
                .ok_or(ClipboardError::MissingEntry)?;
            let _ = store.toggle_pinned(entry.id)?;
            pins.push(entry.id);
        }
        store.record_use(pins[1], 9_000)?;
        assert_eq!(ids(&store.recent(10)?), pins, "using a pin must not move it");

        assert!(store.move_pin(pins[2], true)?);
        assert_eq!(ids(&store.recent(10)?), vec![pins[0], pins[2], pins[1]]);
        assert!(!store.move_pin(pins[0], true)?);
        assert!(!store.move_pin(pins[1], false)?);

        let _ = store.toggle_pinned(pins[0])?;
        assert!(!store.move_pin(pins[0], false)?, "unpinned entries have no order");
        Ok(())
    }

    #[test]
    fn delete_and_clear_spare_the_pins() -> Result<(), ClipboardError> {
        let store = ClipboardStore::open_in_memory()?;
        let kept = store.ingest_text("kept", None, 1)?.ok_or(ClipboardError::MissingEntry)?;
        let _ = store.toggle_pinned(kept.id)?;
        let gone = store.ingest_text("gone", None, 2)?.ok_or(ClipboardError::MissingEntry)?;
        let _ = store.ingest_text("also gone", None, 3)?;
        assert!(store.delete(gone.id)?);
        assert!(!store.delete(gone.id)?);
        assert_eq!(store.clear_unpinned()?, 1);
        assert_eq!(ids(&store.recent(10)?), vec![kept.id]);
        Ok(())
    }

    #[test]
    fn labels_are_searchable_and_removable() -> Result<(), ClipboardError> {
        let store = ClipboardStore::open_in_memory()?;
        let entry =
            store.ingest_text("ES91 2100 0418", None, 1)?.ok_or(ClipboardError::MissingEntry)?;
        store.set_label(entry.id, Some("  Bank account "))?;
        let mut search = ClipboardSearch::new(store.recent(10)?);
        let found = search.search_blocking("bank", 10);
        assert_eq!(found[0].label.as_deref(), Some("Bank account"));
        store.set_label(entry.id, Some(" "))?;
        assert_eq!(store.recent(10)?[0].label, None);
        Ok(())
    }

    #[test]
    fn image_files_live_and_die_with_their_entry() -> Result<(), ClipboardError> {
        let directory = test_dir();
        let mut store = ClipboardStore::open(directory.join("clips.db"))?;
        store.set_retention_policy(RetentionPolicy {
            max_unpinned_images: 1,
            ..RetentionPolicy::default()
        });
        let first = store
            .ingest_image(b"png one", (4, 3), Some("Paint"), 1_000)?
            .ok_or(ClipboardError::MissingEntry)?;
        let again = store
            .ingest_image(b"png one", (4, 3), None, 2_000)?
            .ok_or(ClipboardError::MissingEntry)?;
        assert_eq!((first.id, again.last_used_at), (again.id, 2_000));
        assert_eq!(again.source_app.as_deref(), Some("Paint"));
        let first_file = store.image_path(&first).ok_or(ClipboardError::MissingEntry)?;
        assert_eq!(fs::read(&first_file)?, b"png one");
        assert_eq!(store.full_text(first.id)?, None);

        let second = store
            .ingest_image(b"png two", (8, 6), None, 3_000)?
            .ok_or(ClipboardError::MissingEntry)?;
        assert!(!first_file.exists(), "retention must remove the file too");
        let second_file = store.image_path(&second).ok_or(ClipboardError::MissingEntry)?;
        assert!(store.delete(second.id)?);
        assert!(!second_file.exists());
        drop(store);
        fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[test]
    fn databases_from_0_1_gain_kinds_and_pin_order() -> Result<(), ClipboardError> {
        let path = test_path();
        Connection::open(&path)?.execute_batch(
            "CREATE TABLE clipboard_entries (
               id INTEGER PRIMARY KEY AUTOINCREMENT, text TEXT NOT NULL UNIQUE,
               content_hash TEXT NOT NULL, created_at INTEGER NOT NULL,
               last_used_at INTEGER NOT NULL, use_count INTEGER NOT NULL DEFAULT 0,
               pinned INTEGER NOT NULL DEFAULT 0, source_app TEXT);
             INSERT INTO clipboard_entries
               (text, content_hash, created_at, last_used_at, pinned) VALUES
               ('https://rune.dev', 'x', 1, 10, 0), ('older pin', 'y', 1, 20, 1),
               ('newer pin', 'z', 1, 30, 1);",
        )?;
        for _ in 0..2 {
            let entries = ClipboardStore::open(&path)?.recent(10)?;
            assert_eq!(ids(&entries), vec![3, 2, 1]);
            assert_eq!(entries[2].kind, ClipKind::Link);
            assert_eq!(entries[2].text, "https://rune.dev");
            assert_eq!(entries[2].char_count, 16);
        }
        let _ = fs::remove_file(path);
        Ok(())
    }

    #[test]
    fn type_filter_applies_before_the_limit() {
        let mut entries: Vec<_> =
            (0..10).map(|id| sample(id, &format!("plain {id}"), 100 + id, false)).collect();
        entries.push(sample(99, "https://rune.dev", 1, false));
        let search = ClipboardSearch::new(entries);
        let links = search.results_for(ClipFilter::Only(ClipKind::Link), 1);
        assert_eq!(links.iter().map(|entry| entry.id).collect::<Vec<_>>(), vec![99]);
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
            assert_ne!(results, []);
            eprintln!(
                "[benchmark] clipboard_search entries={size} elapsed_ms={:.3}",
                started.elapsed().as_secs_f64() * 1_000.0
            );
        }
    }
}
