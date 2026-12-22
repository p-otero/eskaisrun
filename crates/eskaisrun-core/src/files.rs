//! What can be done with a file found by Search Files.

/// Actions on a file or folder. The first one runs on `Enter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileAction {
    Open,
    ShowInExplorer,
    CopyPath,
}

impl FileAction {
    pub const ALL: [Self; 3] = [Self::Open, Self::ShowInExplorer, Self::CopyPath];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::ShowInExplorer => "Show in Explorer",
            Self::CopyPath => "Copy Path",
        }
    }

    #[must_use]
    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::Open => "Enter",
            Self::ShowInExplorer => "Ctrl+Shift+F",
            Self::CopyPath => "Ctrl+C",
        }
    }
}
