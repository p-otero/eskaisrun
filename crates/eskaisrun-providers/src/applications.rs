//! Installed application index with cached discovery results, aliases, shortcuts and frecency.
//!
//! Windows application discovery itself lives behind `eskaisrun-platform`; this module only
//! persists and serves what discovery reported.

use std::{
    error::Error,
    fmt, fs,
    path::{Path, PathBuf},
};

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::clipboard::StoredCommandHotkey;
use crate::storage::default_database_path;

/// How an application is activated on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplicationPackaging {
    /// Classic Win32 application, optionally with an executable path.
    ClassicWin32,
    /// Packaged / Microsoft Store application always addressed through its `AppUserModelID`.
    Packaged,
}

impl ApplicationPackaging {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClassicWin32 => "classic",
            Self::Packaged => "packaged",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "packaged" => Self::Packaged,
            _ => Self::ClassicWin32,
        }
    }
}

/// One application as reported by platform discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredApplication {
    /// Stable identity that survives normal index refreshes.
    pub item_id: String,
    pub name: String,
    pub subtitle: Option<String>,
    pub packaging: ApplicationPackaging,
    /// `AppUserModelID` for packaged applications, executable path for classic ones.
    pub launch_target: String,
    /// Whether `launch_target` is an `AppUserModelID` rather than an executable path.
    pub launch_is_aumid: bool,
    /// Executable path when Windows exposes one, even for packaged applications.
    pub executable_path: Option<String>,
    /// Command line arguments exposed by the Shell shortcut, when present.
    pub arguments: Option<String>,
    /// Working directory exposed by the Shell shortcut, when present.
    pub working_directory: Option<String>,
}

/// How to reach an application through the native launcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchTarget {
    pub value: String,
    pub is_aumid: bool,
    pub arguments: Option<String>,
    pub working_directory: Option<String>,
}

impl LaunchTarget {
    #[must_use]
    pub fn aumid(value: impl Into<String>) -> Self {
        Self { value: value.into(), is_aumid: true, arguments: None, working_directory: None }
    }

    #[must_use]
    pub fn executable(value: impl Into<String>) -> Self {
        Self { value: value.into(), is_aumid: false, arguments: None, working_directory: None }
    }

    #[must_use]
    pub fn with_arguments(mut self, arguments: Option<String>) -> Self {
        self.arguments = arguments;
        self
    }

    #[must_use]
    pub fn with_working_directory(mut self, working_directory: Option<String>) -> Self {
        self.working_directory = working_directory;
        self
    }
}

/// Cached application plus its persisted configuration and usage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationEntry {
    pub item_id: String,
    pub name: String,
    pub subtitle: Option<String>,
    pub packaging: ApplicationPackaging,
    pub launch_target: String,
    pub launch_is_aumid: bool,
    pub executable_path: Option<String>,
    pub arguments: Option<String>,
    pub working_directory: Option<String>,
    pub alias: Option<String>,
    pub hotkey: Option<StoredCommandHotkey>,
    pub use_count: i64,
    pub last_used_at: i64,
}

impl ApplicationEntry {
    #[must_use]
    pub fn launch_target(&self) -> LaunchTarget {
        LaunchTarget {
            value: self.launch_target.clone(),
            is_aumid: self.launch_is_aumid,
            arguments: self.arguments.clone(),
            working_directory: self.working_directory.clone(),
        }
    }

    #[must_use]
    pub fn supports_administrator_actions(&self) -> bool {
        self.packaging == ApplicationPackaging::ClassicWin32 && self.executable_path.is_some()
    }
}

/// Result of persisting one discovery pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RefreshOutcome {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    pub duplicates_ignored: usize,
}

/// Outcome of assigning a global shortcut to an application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyUpdate {
    Applied,
    UnknownItem,
    Conflict { other_item_id: String },
}

#[derive(Debug)]
pub enum ApplicationStoreError {
    Io(std::io::Error),
    Sql(rusqlite::Error),
    MissingLocalAppData,
}

impl fmt::Display for ApplicationStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "application index I/O error: {error}"),
            Self::Sql(error) => write!(f, "application index SQLite error: {error}"),
            Self::MissingLocalAppData => f.write_str("LOCALAPPDATA is not available"),
        }
    }
}

impl Error for ApplicationStoreError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Sql(error) => Some(error),
            Self::MissingLocalAppData => None,
        }
    }
}

impl From<std::io::Error> for ApplicationStoreError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for ApplicationStoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sql(error)
    }
}

/// SQLite boundary for the application index. Callers keep it off the GPUI render path.
pub struct ApplicationStore {
    connection: Connection,
}

impl ApplicationStore {
    /// # Errors
    /// Returns an error when LOCALAPPDATA or SQLite cannot be initialized.
    pub fn open_default() -> Result<Self, ApplicationStoreError> {
        Self::open(default_database_path().map_err(|_| ApplicationStoreError::MissingLocalAppData)?)
    }

    /// # Errors
    /// Returns an error when the directory or SQLite database cannot be initialized.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ApplicationStoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path)?;
        let store = Self { connection };
        store.initialize()?;
        Ok(store)
    }

    /// # Errors
    /// Returns an error when the in-memory schema cannot be initialized.
    pub fn open_in_memory() -> Result<Self, ApplicationStoreError> {
        let connection = Connection::open_in_memory()?;
        let store = Self { connection };
        store.initialize()?;
        Ok(store)
    }

    /// # Errors
    /// Returns an error when SQLite cannot read the application index.
    pub fn entries(&self) -> Result<Vec<ApplicationEntry>, ApplicationStoreError> {
        let mut statement = self.connection.prepare(
            "SELECT a.item_id, a.name, a.subtitle, a.packaging, a.launch_target,
                    a.launch_is_aumid, a.executable_path, a.arguments, a.working_directory,
                    c.alias, c.hotkey_canonical, c.hotkey_display,
                    u.use_count, u.last_used_at
             FROM applications a
             LEFT JOIN app_config c ON c.item_id = a.item_id
             LEFT JOIN app_usage u ON u.item_id = a.item_id
             ORDER BY a.name COLLATE NOCASE, a.item_id",
        )?;
        let rows = statement.query_map([], map_entry)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(ApplicationStoreError::from)
    }

    /// # Errors
    /// Returns an error when SQLite cannot read the application index.
    pub fn entry(&self, item_id: &str) -> Result<Option<ApplicationEntry>, ApplicationStoreError> {
        self.connection
            .query_row(
                "SELECT a.item_id, a.name, a.subtitle, a.packaging, a.launch_target,
                        a.launch_is_aumid, a.executable_path, a.arguments, a.working_directory,
                        c.alias, c.hotkey_canonical, c.hotkey_display,
                        u.use_count, u.last_used_at
                 FROM applications a
                 LEFT JOIN app_config c ON c.item_id = a.item_id
                 LEFT JOIN app_usage u ON u.item_id = a.item_id
                 WHERE a.item_id = ?1",
                params![item_id],
                map_entry,
            )
            .optional()
            .map_err(ApplicationStoreError::from)
    }

    /// Merge one discovery pass into the cache.
    ///
    /// The caller's order is preserved for duplicates: the first occurrence of a
    /// stable identity wins and later occurrences are ignored.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot update the application index.
    pub fn apply_discovery(
        &mut self,
        discovered: &[DiscoveredApplication],
    ) -> Result<RefreshOutcome, ApplicationStoreError> {
        let unique = deduplicate(discovered);
        let duplicates_ignored = discovered.len().saturating_sub(unique.len());
        let transaction = self.connection.transaction()?;
        let mut outcome = RefreshOutcome { duplicates_ignored, ..RefreshOutcome::default() };

        for application in &unique {
            let existing = transaction
                .query_row(
                    "SELECT name, subtitle, packaging, launch_target, launch_is_aumid,
                            executable_path, arguments, working_directory
                     FROM applications WHERE item_id = ?1",
                    params![application.item_id],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, bool>(4)?,
                            row.get::<_, Option<String>>(5)?,
                            row.get::<_, Option<String>>(6)?,
                            row.get::<_, Option<String>>(7)?,
                        ))
                    },
                )
                .optional()?;

            let unchanged = existing.as_ref().is_some_and(
                |(name, subtitle, packaging, target, is_aumid, path, arguments, directory)| {
                    name == &application.name
                        && subtitle == &application.subtitle
                        && packaging == application.packaging.as_str()
                        && target == &application.launch_target
                        && *is_aumid == application.launch_is_aumid
                        && path == &application.executable_path
                        && arguments == &application.arguments
                        && directory == &application.working_directory
                },
            );

            if existing.is_some() {
                if unchanged {
                    continue;
                }
                transaction.execute(
                    "UPDATE applications
                     SET name = ?2, subtitle = ?3, packaging = ?4, launch_target = ?5,
                         launch_is_aumid = ?6, executable_path = ?7, arguments = ?8,
                         working_directory = ?9
                     WHERE item_id = ?1",
                    params![
                        application.item_id,
                        application.name,
                        application.subtitle,
                        application.packaging.as_str(),
                        application.launch_target,
                        application.launch_is_aumid,
                        application.executable_path,
                        application.arguments,
                        application.working_directory,
                    ],
                )?;
                outcome.updated += 1;
            } else {
                transaction.execute(
                    "INSERT INTO applications
                     (item_id, name, subtitle, packaging, launch_target, launch_is_aumid,
                      executable_path, arguments, working_directory)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        application.item_id,
                        application.name,
                        application.subtitle,
                        application.packaging.as_str(),
                        application.launch_target,
                        application.launch_is_aumid,
                        application.executable_path,
                        application.arguments,
                        application.working_directory,
                    ],
                )?;
                outcome.added += 1;
            }
        }

        let keep: Vec<&str> =
            unique.iter().map(|application| application.item_id.as_str()).collect();
        outcome.removed = remove_missing(&transaction, &keep)?;

        transaction.commit()?;
        Ok(outcome)
    }

    /// # Errors
    /// Returns an error when SQLite cannot read or update the application index.
    pub fn record_use(
        &self,
        item_id: &str,
        now_millis: i64,
    ) -> Result<bool, ApplicationStoreError> {
        let exists = self
            .connection
            .query_row(
                "SELECT 1 FROM applications WHERE item_id = ?1",
                params![item_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !exists {
            return Ok(false);
        }

        self.connection.execute(
            "INSERT INTO app_usage (item_id, use_count, last_used_at)
             VALUES (?1, 1, ?2)
             ON CONFLICT(item_id) DO UPDATE SET
               use_count = use_count + 1,
               last_used_at = excluded.last_used_at",
            params![item_id, now_millis],
        )?;
        Ok(true)
    }

    /// # Errors
    /// Returns an error when SQLite cannot persist the alias.
    pub fn set_alias(
        &self,
        item_id: &str,
        alias: Option<&str>,
    ) -> Result<bool, ApplicationStoreError> {
        let exists = self.application_exists(item_id)?;
        if !exists {
            return Ok(false);
        }

        self.connection.execute(
            "INSERT INTO app_config (item_id, alias) VALUES (?1, ?2)
             ON CONFLICT(item_id) DO UPDATE SET alias = excluded.alias",
            params![item_id, alias],
        )?;
        Ok(true)
    }

    /// # Errors
    /// Returns an error when SQLite cannot read or persist the shortcut assignment.
    pub fn set_hotkey(
        &self,
        item_id: &str,
        hotkey: Option<&StoredCommandHotkey>,
    ) -> Result<HotkeyUpdate, ApplicationStoreError> {
        if !self.application_exists(item_id)? {
            return Ok(HotkeyUpdate::UnknownItem);
        }

        if let Some(hotkey) = hotkey {
            let conflict = self
                .connection
                .query_row(
                    "SELECT item_id FROM app_config
                     WHERE hotkey_canonical = ?1 AND item_id <> ?2",
                    params![hotkey.canonical, item_id],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            if let Some(other_item_id) = conflict {
                return Ok(HotkeyUpdate::Conflict { other_item_id });
            }
        }

        let (canonical, display) = match hotkey {
            Some(hotkey) => (Some(hotkey.canonical.as_str()), Some(hotkey.display.as_str())),
            None => (None, None),
        };
        self.connection.execute(
            "INSERT INTO app_config (item_id, hotkey_canonical, hotkey_display)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(item_id) DO UPDATE SET
               hotkey_canonical = excluded.hotkey_canonical,
               hotkey_display = excluded.hotkey_display",
            params![item_id, canonical, display],
        )?;
        Ok(HotkeyUpdate::Applied)
    }

    fn application_exists(&self, item_id: &str) -> Result<bool, ApplicationStoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT 1 FROM applications WHERE item_id = ?1",
                params![item_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    fn initialize(&self) -> Result<(), ApplicationStoreError> {
        self.connection.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -512;
             CREATE TABLE IF NOT EXISTS applications (
               item_id TEXT PRIMARY KEY,
               name TEXT NOT NULL,
               subtitle TEXT,
               packaging TEXT NOT NULL,
               launch_target TEXT NOT NULL,
               launch_is_aumid INTEGER NOT NULL,
               executable_path TEXT,
               arguments TEXT,
               working_directory TEXT
             );
             CREATE TABLE IF NOT EXISTS index_state (
               name TEXT PRIMARY KEY,
               value INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS app_config (
               item_id TEXT PRIMARY KEY,
               alias TEXT,
               hotkey_canonical TEXT,
               hotkey_display TEXT
             );
             CREATE UNIQUE INDEX IF NOT EXISTS idx_app_config_hotkey
               ON app_config(hotkey_canonical) WHERE hotkey_canonical IS NOT NULL;
             CREATE TABLE IF NOT EXISTS app_usage (
               item_id TEXT PRIMARY KEY,
               use_count INTEGER NOT NULL DEFAULT 0,
               last_used_at INTEGER NOT NULL DEFAULT 0
             );",
        )?;
        self.ensure_column("applications", "arguments", "TEXT")?;
        self.ensure_column("applications", "working_directory", "TEXT")?;
        Ok(())
    }

    fn ensure_column(
        &self,
        table: &str,
        column: &str,
        definition: &str,
    ) -> Result<(), ApplicationStoreError> {
        if self.has_column(table, column)? {
            return Ok(());
        }
        self.connection
            .execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"))?;
        Ok(())
    }

    fn has_column(&self, table: &str, column: &str) -> Result<bool, ApplicationStoreError> {
        let mut statement = self.connection.prepare(&format!("PRAGMA table_info({table})"))?;
        let columns = statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(columns.iter().any(|name| name == column))
    }

    /// Timestamp of the last successful Windows discovery pass.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot read the index state.
    pub fn index_refreshed_at(&self) -> Result<Option<i64>, ApplicationStoreError> {
        self.connection
            .query_row(
                "SELECT value FROM index_state WHERE name = 'applications_refreshed_at'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(ApplicationStoreError::from)
    }

    /// # Errors
    /// Returns an error when SQLite cannot persist the index state.
    pub fn mark_index_refreshed(&self, now_millis: i64) -> Result<(), ApplicationStoreError> {
        self.connection.execute(
            "INSERT INTO index_state (name, value) VALUES ('applications_refreshed_at', ?1)
             ON CONFLICT(name) DO UPDATE SET value = excluded.value",
            params![now_millis],
        )?;
        Ok(())
    }
}

/// Whether the cached application index is older than the refresh TTL.
#[must_use]
pub const fn should_refresh_index(
    refreshed_at: Option<i64>,
    now_millis: i64,
    ttl_millis: i64,
) -> bool {
    match refreshed_at {
        None => true,
        Some(refreshed_at) => now_millis.saturating_sub(refreshed_at) >= ttl_millis,
    }
}

fn deduplicate(discovered: &[DiscoveredApplication]) -> Vec<&DiscoveredApplication> {
    let mut seen = std::collections::HashSet::new();
    discovered.iter().filter(|application| seen.insert(application.item_id.as_str())).collect()
}

fn remove_missing(
    transaction: &rusqlite::Transaction<'_>,
    keep: &[&str],
) -> rusqlite::Result<usize> {
    transaction.execute(
        "CREATE TEMP TABLE IF NOT EXISTS keep_applications (item_id TEXT PRIMARY KEY)",
        [],
    )?;
    transaction.execute("DELETE FROM keep_applications", [])?;
    {
        let mut statement =
            transaction.prepare("INSERT INTO keep_applications (item_id) VALUES (?1)")?;
        for item_id in keep {
            statement.execute(params![item_id])?;
        }
    }

    let removed = transaction.execute(
        "DELETE FROM applications
         WHERE NOT EXISTS (
           SELECT 1 FROM keep_applications WHERE keep_applications.item_id = applications.item_id
         )",
        [],
    )?;
    transaction.execute(
        "DELETE FROM app_config
         WHERE NOT EXISTS (
           SELECT 1 FROM applications WHERE applications.item_id = app_config.item_id
         )",
        [],
    )?;
    transaction.execute(
        "DELETE FROM app_usage
         WHERE NOT EXISTS (
           SELECT 1 FROM applications WHERE applications.item_id = app_usage.item_id
         )",
        [],
    )?;
    Ok(removed)
}

fn map_entry(row: &Row<'_>) -> rusqlite::Result<ApplicationEntry> {
    let canonical: Option<String> = row.get(10)?;
    let display: Option<String> = row.get(11)?;
    Ok(ApplicationEntry {
        item_id: row.get(0)?,
        name: row.get(1)?,
        subtitle: row.get(2)?,
        packaging: ApplicationPackaging::parse(&row.get::<_, String>(3)?),
        launch_target: row.get(4)?,
        launch_is_aumid: row.get(5)?,
        executable_path: row.get(6)?,
        arguments: row.get(7)?,
        working_directory: row.get(8)?,
        alias: row.get(9)?,
        hotkey: match (canonical, display) {
            (Some(canonical), Some(display)) => Some(StoredCommandHotkey { canonical, display }),
            _ => None,
        },
        use_count: row.get::<_, Option<i64>>(12)?.unwrap_or(0),
        last_used_at: row.get::<_, Option<i64>>(13)?.unwrap_or(0),
    })
}

/// # Errors
/// Returns an error when LOCALAPPDATA is unavailable.
pub fn default_icon_cache_dir() -> Result<PathBuf, ApplicationStoreError> {
    crate::storage::default_icon_cache_dir().map_err(|_| ApplicationStoreError::MissingLocalAppData)
}

/// Cache key for an application icon. The name takes part so renamed or reinstalled
/// applications refresh their icon instead of serving a stale cached file.
#[must_use]
pub fn icon_cache_key(item_id: &str, name: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in item_id.as_bytes().iter().chain([0_u8].iter()).chain(name.as_bytes()) {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// # Errors
/// Returns an error when LOCALAPPDATA is unavailable.
pub fn icon_cache_file(item_id: &str, name: &str) -> Result<PathBuf, ApplicationStoreError> {
    Ok(default_icon_cache_dir()?.join(format!("{}.png", icon_cache_key(item_id, name))))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

    use super::*;

    static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    fn test_path() -> PathBuf {
        let sequence = TEST_SEQUENCE.fetch_add(1, AtomicOrdering::Relaxed);
        std::env::temp_dir()
            .join(format!("eskaisrun-applications-{}-{sequence}.sqlite", std::process::id()))
    }

    fn classic(item_id: &str, name: &str, path: &str) -> DiscoveredApplication {
        DiscoveredApplication {
            item_id: item_id.to_owned(),
            name: name.to_owned(),
            subtitle: Some(path.to_owned()),
            packaging: ApplicationPackaging::ClassicWin32,
            launch_target: path.to_owned(),
            launch_is_aumid: false,
            executable_path: Some(path.to_owned()),
            arguments: None,
            working_directory: None,
        }
    }

    fn packaged(item_id: &str, name: &str) -> DiscoveredApplication {
        DiscoveredApplication {
            item_id: item_id.to_owned(),
            name: name.to_owned(),
            subtitle: None,
            packaging: ApplicationPackaging::Packaged,
            launch_target: item_id.to_owned(),
            launch_is_aumid: true,
            executable_path: None,
            arguments: None,
            working_directory: None,
        }
    }

    #[test]
    fn discovery_refresh_adds_updates_and_removes() -> Result<(), ApplicationStoreError> {
        let mut store = ApplicationStore::open_in_memory()?;
        let code = classic("code", "Visual Studio Code", "C:\\Code\\Code.exe");
        let spotify = packaged("Spotify!App", "Spotify");
        let outcome = store.apply_discovery(&[code.clone(), spotify.clone()])?;
        assert_eq!(outcome.added, 2);
        assert_eq!(store.entries()?.len(), 2);

        let renamed =
            DiscoveredApplication { name: "Visual Studio Code Insiders".to_owned(), ..code };
        let outcome = store.apply_discovery(&[renamed, spotify])?;
        assert_eq!(outcome.updated, 1);
        assert_eq!(outcome.removed, 0);
        let entries = store.entries()?;
        assert!(entries.iter().any(|entry| entry.name == "Visual Studio Code Insiders"));

        let outcome = store.apply_discovery(&[])?;
        assert_eq!(outcome.removed, 2);
        assert_eq!(store.entries()?, []);
        Ok(())
    }

    #[test]
    fn duplicate_stable_identities_are_ignored() -> Result<(), ApplicationStoreError> {
        let mut store = ApplicationStore::open_in_memory()?;
        let first = classic("code", "Visual Studio Code", "C:\\Code\\Code.exe");
        let second = classic("code", "Code Duplicate", "C:\\Other\\Code.exe");
        let outcome = store.apply_discovery(&[first, second])?;
        assert_eq!(outcome.added, 1);
        assert_eq!(outcome.duplicates_ignored, 1);
        let entries = store.entries()?;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "Visual Studio Code");
        Ok(())
    }

    #[test]
    fn cache_survives_restart_with_alias_hotkey_and_frecency() -> Result<(), ApplicationStoreError>
    {
        let path = test_path();
        let hotkey = StoredCommandHotkey {
            canonical: "control+alt+KeyS".to_owned(),
            display: "Ctrl+Alt+S".to_owned(),
        };
        {
            let mut store = ApplicationStore::open(&path)?;
            store.apply_discovery(&[packaged("Spotify!App", "Spotify")])?;
            assert!(store.set_alias("Spotify!App", Some("sp"))?);
            assert_eq!(store.set_hotkey("Spotify!App", Some(&hotkey))?, HotkeyUpdate::Applied);
            assert!(store.record_use("Spotify!App", 1_000)?);
        }
        {
            let store = ApplicationStore::open(&path)?;
            let entries = store.entries()?;
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].alias.as_deref(), Some("sp"));
            assert_eq!(entries[0].hotkey, Some(hotkey));
            assert_eq!(entries[0].use_count, 1);
            assert_eq!(entries[0].last_used_at, 1_000);

            assert!(store.set_alias("Spotify!App", None)?);
            assert_eq!(store.set_hotkey("Spotify!App", None)?, HotkeyUpdate::Applied);
        }
        {
            let store = ApplicationStore::open(&path)?;
            let entries = store.entries()?;
            assert_eq!(entries[0].alias, None);
            assert_eq!(entries[0].hotkey, None);
        }
        let _ = fs::remove_file(path);
        Ok(())
    }

    #[test]
    fn shortcut_conflicts_are_reported_before_persisting() -> Result<(), ApplicationStoreError> {
        let mut store = ApplicationStore::open_in_memory()?;
        store.apply_discovery(&[
            packaged("spotify", "Spotify"),
            packaged("code", "Visual Studio Code"),
        ])?;
        let hotkey = StoredCommandHotkey {
            canonical: "control+alt+KeyS".to_owned(),
            display: "Ctrl+Alt+S".to_owned(),
        };
        assert_eq!(store.set_hotkey("spotify", Some(&hotkey))?, HotkeyUpdate::Applied);

        let conflict = store.set_hotkey("code", Some(&hotkey))?;
        assert_eq!(conflict, HotkeyUpdate::Conflict { other_item_id: "spotify".to_owned() });

        let entries = store.entries()?;
        let code = entries.iter().find(|entry| entry.item_id == "code");
        assert_eq!(code.and_then(|entry| entry.hotkey.clone()), None);
        Ok(())
    }

    #[test]
    fn launch_arguments_and_directory_round_trip() -> Result<(), ApplicationStoreError> {
        let mut store = ApplicationStore::open_in_memory()?;
        let mut code = classic("code", "Visual Studio Code", r"C:\Code\Code.exe");
        code.arguments = Some("--new-window .".to_owned());
        code.working_directory = Some(r"C:\Projects".to_owned());
        store.apply_discovery(&[code.clone()])?;

        let entry = store
            .entry("code")?
            .ok_or_else(|| ApplicationStoreError::Sql(rusqlite::Error::QueryReturnedNoRows))?;
        assert_eq!(entry.arguments.as_deref(), Some("--new-window ."));
        assert_eq!(entry.working_directory.as_deref(), Some(r"C:\Projects"));
        let target = entry.launch_target();
        assert_eq!(target.arguments.as_deref(), Some("--new-window ."));
        assert_eq!(target.working_directory.as_deref(), Some(r"C:\Projects"));

        let outcome = store.apply_discovery(&[code])?;
        assert_eq!(outcome.updated, 0);
        Ok(())
    }

    #[test]
    fn refresh_ttl_uses_the_persisted_timestamp() -> Result<(), ApplicationStoreError> {
        let store = ApplicationStore::open_in_memory()?;
        assert_eq!(store.index_refreshed_at()?, None);
        assert!(should_refresh_index(None, 1_000, 86_400_000));

        store.mark_index_refreshed(1_000)?;
        assert_eq!(store.index_refreshed_at()?, Some(1_000));
        assert!(!should_refresh_index(Some(1_000), 1_000 + 86_400_000 - 1, 86_400_000));
        assert!(should_refresh_index(Some(1_000), 1_000 + 86_400_000, 86_400_000));
        Ok(())
    }

    #[test]
    fn legacy_index_schema_migrates_launch_metadata() -> Result<(), ApplicationStoreError> {
        let path = test_path();
        {
            let connection = Connection::open(&path)?;
            connection.execute_batch(
                "CREATE TABLE applications (
                   item_id TEXT PRIMARY KEY,
                   name TEXT NOT NULL,
                   subtitle TEXT,
                   packaging TEXT NOT NULL,
                   launch_target TEXT NOT NULL,
                   launch_is_aumid INTEGER NOT NULL,
                   executable_path TEXT
                 );
                 INSERT INTO applications VALUES ('code', 'Visual Studio Code', NULL, 'classic', 'C:\\Code\\Code.exe', 0, 'C:\\Code\\Code.exe');",
            )?;
        }
        {
            let mut store = ApplicationStore::open(&path)?;
            let mut code = classic("code", "Visual Studio Code", r"C:\Code\Code.exe");
            code.arguments = Some("--reuse-window".to_owned());
            store.apply_discovery(&[code])?;
            let entry = store
                .entry("code")?
                .ok_or_else(|| ApplicationStoreError::Sql(rusqlite::Error::QueryReturnedNoRows))?;
            assert_eq!(entry.arguments.as_deref(), Some("--reuse-window"));
        }
        let _ = fs::remove_file(path);
        Ok(())
    }

    #[test]
    fn icon_cache_key_depends_on_identity_and_name() {
        assert_eq!(icon_cache_key("spotify", "Spotify"), icon_cache_key("spotify", "Spotify"));
        assert_ne!(
            icon_cache_key("spotify", "Spotify"),
            icon_cache_key("spotify", "Spotify Premium")
        );
        assert_ne!(icon_cache_key("spotify", "Spotify"), icon_cache_key("code", "Spotify"));
    }

    #[test]
    fn classic_application_with_an_aumid_keeps_aumid_launch() -> Result<(), ApplicationStoreError> {
        let mut store = ApplicationStore::open_in_memory()?;
        let mut chrome = classic("Chrome", "Google Chrome", r"C:\Chrome\chrome.exe");
        chrome.launch_target = "Chrome".to_owned();
        chrome.launch_is_aumid = true;
        store.apply_discovery(&[chrome])?;
        let entry = store
            .entry("Chrome")?
            .ok_or_else(|| ApplicationStoreError::Sql(rusqlite::Error::QueryReturnedNoRows))?;
        assert!(entry.launch_target().is_aumid);
        assert_eq!(entry.launch_target().value, "Chrome");
        Ok(())
    }

    #[test]
    fn usage_is_not_recorded_for_unknown_applications() -> Result<(), ApplicationStoreError> {
        let store = ApplicationStore::open_in_memory()?;
        assert!(!store.record_use("missing", 1_000)?);
        assert_eq!(store.set_hotkey("missing", None)?, HotkeyUpdate::UnknownItem);
        Ok(())
    }

    #[test]
    #[ignore = "manual performance evidence for M2b"]
    fn benchmark_cached_index_load() -> Result<(), ApplicationStoreError> {
        use std::time::Instant;

        let mut store = ApplicationStore::open_in_memory()?;
        let discovered: Vec<DiscoveredApplication> = (0..500)
            .map(|index| {
                let id = format!("Bench.App_{index}!App");
                packaged(&id, &format!("Benchmark Application {index}"))
            })
            .collect();
        let started = Instant::now();
        let outcome = store.apply_discovery(&discovered)?;
        let refresh_millis = started.elapsed().as_secs_f64() * 1_000.0;

        let started = Instant::now();
        let entries = store.entries()?;
        let load_millis = started.elapsed().as_secs_f64() * 1_000.0;
        assert_eq!(entries.len(), 500);
        assert_eq!(outcome.added, 500);
        eprintln!(
            "[benchmark] application_index refresh_ms={refresh_millis:.3} cached_load_ms={load_millis:.3} entries={}",
            entries.len()
        );
        Ok(())
    }
}
