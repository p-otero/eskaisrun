//! Shared storage locations for provider persistence.

use std::{env, path::PathBuf};

/// # Errors
/// Returns an error when LOCALAPPDATA is unavailable.
pub fn default_database_path() -> Result<PathBuf, String> {
    let root = env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not available")?;
    Ok(PathBuf::from(root).join("EskaisRun").join("eskaisrun.db"))
}

/// # Errors
/// Returns an error when LOCALAPPDATA is unavailable.
pub fn default_icon_cache_dir() -> Result<PathBuf, String> {
    let root = env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not available")?;
    Ok(PathBuf::from(root).join("EskaisRun").join("icons"))
}
