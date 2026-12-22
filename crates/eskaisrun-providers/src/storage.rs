//! Shared storage locations for provider persistence.

use std::{env, path::PathBuf};

/// `None` when LOCALAPPDATA is unavailable.
#[must_use]
pub fn default_database_path() -> Option<PathBuf> {
    Some(data_directory()?.join("eskaisrun.db"))
}

/// `None` when LOCALAPPDATA is unavailable.
#[must_use]
pub fn default_icon_cache_dir() -> Option<PathBuf> {
    Some(data_directory()?.join("icons"))
}

fn data_directory() -> Option<PathBuf> {
    Some(PathBuf::from(env::var_os("LOCALAPPDATA")?).join("EskaisRun"))
}
