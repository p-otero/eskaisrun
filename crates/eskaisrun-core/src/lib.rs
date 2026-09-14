//! Platform-agnostic launcher domain and interaction state.

/// Identifies the high-level source of a launcher result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    Application,
    Clipboard,
    Secret,
    File,
}
