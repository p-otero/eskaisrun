//! Operating-system integration boundary.

/// Marker used while platform adapters are introduced incrementally.
pub const WINDOWS_FIRST: bool = cfg!(target_os = "windows");

#[cfg(target_os = "windows")]
pub mod windows;
