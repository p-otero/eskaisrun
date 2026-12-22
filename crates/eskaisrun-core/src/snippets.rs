//! Snippets: texts the user writes once and pastes many times.

/// Actions shown for the selected snippet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnippetAction {
    Paste,
    Copy,
    Edit,
    New,
    Delete,
}

impl SnippetAction {
    pub const ALL: [Self; 5] = [Self::Paste, Self::Copy, Self::Edit, Self::New, Self::Delete];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Paste => "Paste",
            Self::Copy => "Copy",
            Self::Edit => "Edit",
            Self::New => "New Snippet",
            Self::Delete => "Delete",
        }
    }

    #[must_use]
    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::Paste => "Enter",
            Self::Copy => "Ctrl+C",
            Self::Edit => "Ctrl+E",
            Self::New => "Ctrl+N",
            Self::Delete => "Ctrl+D",
        }
    }
}
