//! Settings, kept in the same database as the history they configure.

use eskaisrun_core::web::SearchEngine;
use rusqlite::{Connection, OptionalExtension, params};

use super::{ClipboardError, ClipboardStore, StoredCommandHotkey};

const LAUNCHER_HOTKEY: &str = "launcher-hotkey";
const LAUNCHER_HOTKEY_LABEL: &str = "launcher-hotkey-label";
const CHECK_UPDATES: &str = "check-updates";
const SEARCH_ENGINE: &str = "search-engine";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Global shortcut that shows and hides the launcher.
    pub launcher_hotkey: StoredCommandHotkey,
    /// Whether to ask now and then if there is a newer version.
    pub check_updates: bool,
    pub search_engine: SearchEngine,
    /// Applications whose copies are not recorded, by the name entries show.
    pub ignored_apps: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            launcher_hotkey: StoredCommandHotkey {
                canonical: "alt+Space".to_owned(),
                display: "Alt+Space".to_owned(),
            },
            check_updates: true,
            search_engine: SearchEngine::default(),
            ignored_apps: Vec::new(),
        }
    }
}

pub(super) fn initialize(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS settings (
           name TEXT PRIMARY KEY,
           value TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS ignored_apps (
           name TEXT PRIMARY KEY COLLATE NOCASE
         );",
    )
}

impl ClipboardStore {
    /// # Errors
    /// Returns an error when SQLite cannot read the settings.
    pub fn settings(&self) -> Result<Settings, ClipboardError> {
        let defaults = Settings::default();
        let launcher_hotkey =
            match (self.setting(LAUNCHER_HOTKEY)?, self.setting(LAUNCHER_HOTKEY_LABEL)?) {
                (Some(canonical), Some(display)) => StoredCommandHotkey { canonical, display },
                _ => defaults.launcher_hotkey,
            };
        let check_updates =
            self.setting(CHECK_UPDATES)?.map_or(defaults.check_updates, |value| value == "1");
        let search_engine =
            self.setting(SEARCH_ENGINE)?.and_then(|name| SearchEngine::named(&name));
        Ok(Settings {
            launcher_hotkey,
            check_updates,
            search_engine: search_engine.unwrap_or_default(),
            ignored_apps: self.ignored_apps()?,
        })
    }

    /// # Errors
    /// Returns an error when SQLite cannot store the shortcut.
    pub fn save_launcher_hotkey(&self, hotkey: &StoredCommandHotkey) -> Result<(), ClipboardError> {
        let transaction = self.connection.unchecked_transaction()?;
        self.save_setting(LAUNCHER_HOTKEY, &hotkey.canonical)?;
        self.save_setting(LAUNCHER_HOTKEY_LABEL, &hotkey.display)?;
        transaction.commit()?;
        Ok(())
    }

    /// # Errors
    /// Returns an error when SQLite cannot store the setting.
    pub fn save_update_checks(&self, enabled: bool) -> Result<(), ClipboardError> {
        self.save_setting(CHECK_UPDATES, if enabled { "1" } else { "0" })
    }

    /// # Errors
    /// Returns an error when SQLite cannot store the setting.
    pub fn save_search_engine(&self, engine: SearchEngine) -> Result<(), ClipboardError> {
        self.save_setting(SEARCH_ENGINE, engine.name())
    }

    /// Applications left out of the history, by name.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot read the list.
    pub fn ignored_apps(&self) -> Result<Vec<String>, ClipboardError> {
        let mut statement =
            self.connection.prepare("SELECT name FROM ignored_apps ORDER BY name")?;
        let names = statement.query_map([], |row| row.get(0))?;
        names.collect::<rusqlite::Result<Vec<_>>>().map_err(ClipboardError::from)
    }

    /// # Errors
    /// Returns an error when SQLite cannot read the list.
    pub fn is_ignored(&self, app: &str) -> Result<bool, ClipboardError> {
        self.connection
            .query_row("SELECT EXISTS (SELECT 1 FROM ignored_apps WHERE name = ?1)", [app], |row| {
                row.get(0)
            })
            .map_err(ClipboardError::from)
    }

    /// Leave an application out of the history from now on, or stop doing so.
    ///
    /// # Errors
    /// Returns an error when SQLite cannot store the list.
    pub fn set_ignored(&self, app: &str, ignored: bool) -> Result<(), ClipboardError> {
        let statement = if ignored {
            "INSERT OR IGNORE INTO ignored_apps (name) VALUES (?1)"
        } else {
            "DELETE FROM ignored_apps WHERE name = ?1"
        };
        self.connection.execute(statement, [app])?;
        Ok(())
    }

    fn setting(&self, name: &str) -> Result<Option<String>, ClipboardError> {
        self.connection
            .query_row("SELECT value FROM settings WHERE name = ?1", [name], |row| row.get(0))
            .optional()
            .map_err(ClipboardError::from)
    }

    fn save_setting(&self, name: &str, value: &str) -> Result<(), ClipboardError> {
        self.connection.execute(
            "INSERT INTO settings (name, value) VALUES (?1, ?2)
             ON CONFLICT(name) DO UPDATE SET value = excluded.value",
            params![name, value],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_start_with_their_defaults_and_are_kept() -> Result<(), ClipboardError> {
        let store = ClipboardStore::open_in_memory()?;
        assert_eq!(store.settings()?, Settings::default());

        let hotkey = StoredCommandHotkey {
            canonical: "control+Semicolon".to_owned(),
            display: "Ctrl+Ñ".to_owned(),
        };
        store.save_launcher_hotkey(&hotkey)?;
        store.save_update_checks(false)?;
        store.save_search_engine(SearchEngine::Brave)?;
        store.set_ignored("KeePass", true)?;
        assert_eq!(
            store.settings()?,
            Settings {
                launcher_hotkey: hotkey,
                check_updates: false,
                search_engine: SearchEngine::Brave,
                ignored_apps: vec!["KeePass".to_owned()],
            }
        );
        Ok(())
    }

    #[test]
    fn applications_are_ignored_by_name_in_any_case() -> Result<(), ClipboardError> {
        let store = ClipboardStore::open_in_memory()?;
        store.set_ignored("KeePass", true)?;
        store.set_ignored("keepass", true)?;
        assert_eq!(store.ignored_apps()?, ["KeePass"]);
        assert!(store.is_ignored("KEEPASS")?);
        assert!(!store.is_ignored("KeePassXC")?);

        store.set_ignored("KeePass", false)?;
        assert!(!store.is_ignored("KeePass")?);
        Ok(())
    }
}
