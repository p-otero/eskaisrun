//! Clipboard History vocabulary shared by storage, runtime and UI.

/// What a clipboard entry holds, used for its icon, preview and filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ClipKind {
    #[default]
    Text,
    Link,
    Code,
    Color,
    Image,
}

impl ClipKind {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Link => "Link",
            Self::Code => "Code",
            Self::Color => "Color",
            Self::Image => "Image",
        }
    }

    /// Guess the kind of a copied text. Cheap on purpose: it only looks at the start.
    #[must_use]
    pub fn of_text(text: &str) -> Self {
        let trimmed = text.trim();
        if is_link(trimmed) {
            Self::Link
        } else if parse_color(trimmed).is_some() {
            Self::Color
        } else if looks_like_code(trimmed) {
            Self::Code
        } else {
            Self::Text
        }
    }
}

/// Type filter offered above the Clipboard History list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ClipFilter {
    #[default]
    All,
    Only(ClipKind),
}

impl ClipFilter {
    /// Filters in display order; `Ctrl+1` picks the first.
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Only(ClipKind::Text),
        Self::Only(ClipKind::Link),
        Self::Only(ClipKind::Code),
        Self::Only(ClipKind::Color),
        Self::Only(ClipKind::Image),
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Only(ClipKind::Text) => "Text",
            Self::Only(ClipKind::Link) => "Links",
            Self::Only(ClipKind::Code) => "Code",
            Self::Only(ClipKind::Color) => "Colors",
            Self::Only(ClipKind::Image) => "Images",
        }
    }

    #[must_use]
    pub fn accepts(self, kind: ClipKind) -> bool {
        match self {
            Self::All => true,
            Self::Only(wanted) => wanted == kind,
        }
    }
}

/// Section heading of the Clipboard History list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClipSection {
    Pinned,
    Today,
    Yesterday,
    ThisWeek,
    Earlier,
}

impl ClipSection {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pinned => "Pinned",
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::ThisWeek => "Last 7 days",
            Self::Earlier => "Earlier",
        }
    }

    /// Section of an entry last used at `at`, given when the local day started.
    #[must_use]
    pub const fn of(pinned: bool, at_millis: i64, today_start_millis: i64) -> Self {
        const DAY: i64 = 86_400_000;
        if pinned {
            Self::Pinned
        } else if at_millis >= today_start_millis {
            Self::Today
        } else if at_millis >= today_start_millis - DAY {
            Self::Yesterday
        } else if at_millis >= today_start_millis - 6 * DAY {
            Self::ThisWeek
        } else {
            Self::Earlier
        }
    }
}

/// Actions shown in the Clipboard History action panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipAction {
    Paste,
    Copy,
    CopyImageText,
    TogglePin,
    SetLabel,
    MovePinUp,
    MovePinDown,
    SaveAsSnippet,
    Delete,
    IgnoreSource,
    ClearUnpinned,
}

impl ClipAction {
    #[must_use]
    pub const fn label(self, pinned: bool) -> &'static str {
        match self {
            Self::Paste => "Paste",
            Self::Copy => "Copy",
            Self::CopyImageText => "Copy Text from Image",
            Self::TogglePin if pinned => "Unpin",
            Self::TogglePin => "Pin",
            Self::SetLabel => "Set Label",
            Self::MovePinUp => "Move Pin Up",
            Self::MovePinDown => "Move Pin Down",
            Self::SaveAsSnippet => "Save as Snippet",
            Self::Delete => "Delete",
            Self::IgnoreSource => "Stop Recording This Application",
            Self::ClearUnpinned => "Delete All Unpinned",
        }
    }

    #[must_use]
    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::Paste => "Enter",
            Self::Copy => "Ctrl+C",
            Self::CopyImageText => "Ctrl+T",
            Self::TogglePin => "Ctrl+P",
            Self::SetLabel => "Ctrl+L",
            Self::MovePinUp => "Ctrl+Shift+Up",
            Self::MovePinDown => "Ctrl+Shift+Down",
            Self::Delete => "Ctrl+D",
            Self::SaveAsSnippet => "Ctrl+S",
            Self::IgnoreSource | Self::ClearUnpinned => "",
        }
    }
}

/// What an entry can give, besides itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClipContent {
    #[default]
    Text,
    Image,
    /// An image in which text was found.
    ImageWithText,
}

/// What decides the actions of a clipboard entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClipTraits {
    pub pinned: bool,
    pub content: ClipContent,
    /// Whether it is known which application it was copied from.
    pub has_source: bool,
}

/// Action panel entries for a selected clipboard entry.
#[must_use]
pub fn clip_actions(traits: ClipTraits) -> Vec<ClipAction> {
    let mut actions = vec![ClipAction::Paste, ClipAction::Copy];
    if traits.content == ClipContent::ImageWithText {
        actions.push(ClipAction::CopyImageText);
    }
    actions.extend([ClipAction::TogglePin, ClipAction::SetLabel]);
    if traits.pinned {
        actions.push(ClipAction::MovePinUp);
        actions.push(ClipAction::MovePinDown);
    }
    if traits.content == ClipContent::Text {
        actions.push(ClipAction::SaveAsSnippet);
    }
    actions.push(ClipAction::Delete);
    if traits.has_source {
        actions.push(ClipAction::IgnoreSource);
    }
    actions.push(ClipAction::ClearUnpinned);
    actions
}

fn is_link(text: &str) -> bool {
    if text.contains(char::is_whitespace) {
        return false;
    }
    let lower = text.chars().take(8).collect::<String>().to_ascii_lowercase();
    ["https://", "http://", "ftp://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme) && text.len() > scheme.len())
        || (lower.starts_with("www.") && text.len() > 6)
}

/// Parse `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa` and `rgb(r, g, b)` into RGB.
#[must_use]
pub fn parse_color(text: &str) -> Option<[u8; 3]> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let nibble = |index: usize| u8::from_str_radix(hex.get(index..=index)?, 16).ok();
        let byte = |index: usize| u8::from_str_radix(hex.get(index..index + 2)?, 16).ok();
        return match hex.len() {
            3 | 4 => Some([nibble(0)? * 17, nibble(1)? * 17, nibble(2)? * 17]),
            6 | 8 => Some([byte(0)?, byte(2)?, byte(4)?]),
            _ => None,
        };
    }

    let inner = text.strip_prefix("rgb(")?.strip_suffix(')')?;
    let mut parts = inner.split(',').map(|part| part.trim().parse::<u8>().ok());
    let color = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(color)
}

/// Line-shape heuristic over the first lines; prose rarely ends lines in `;` or `{`.
fn looks_like_code(text: &str) -> bool {
    const STARTS: [&str; 22] = [
        "fn ",
        "pub ",
        "let ",
        "const ",
        "var ",
        "import ",
        "from ",
        "def ",
        "class ",
        "function ",
        "return ",
        "if (",
        "for (",
        "while (",
        "#include",
        "SELECT ",
        "select ",
        "</",
        "<div",
        "<?xml",
        "<!DOCTYPE",
        "$ ",
    ];
    let mut lines = 0_usize;
    let mut hits = 0_usize;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()).take(40) {
        lines += 1;
        let marked = line.ends_with([';', '{', '}'])
            || line.ends_with("=>")
            || line.ends_with("/>")
            || line.starts_with("//")
            || (line.starts_with('"') && line.contains("\":"))
            || STARTS.iter().any(|start| line.starts_with(start)) && has_code_symbol(line);
        hits += usize::from(marked);
    }
    hits > 0 && hits * 3 >= lines
}

fn has_code_symbol(line: &str) -> bool {
    line.contains(['(', ')', '=', '{', '}', ';', '<', '>', '*', ':', '"', '\''])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_are_guessed_from_the_text() {
        for (text, kind) in [
            ("https://rune.dev/docs?q=1", ClipKind::Link),
            ("www.example.com", ClipKind::Link),
            ("see https://rune.dev for more", ClipKind::Text),
            ("#ff8800", ClipKind::Color),
            ("rgb(1, 2, 3)", ClipKind::Color),
            ("#hashtag", ClipKind::Text),
            ("#ñññ", ClipKind::Text),
            ("fn main() {\n    println!(\"hi\");\n}", ClipKind::Code),
            ("{\n  \"name\": \"x\",\n  \"v\": 1\n}", ClipKind::Code),
            ("Hola, ¿quedamos mañana?\nUn saludo.", ClipKind::Text),
            ("from Monday we work remotely", ClipKind::Text),
            ("", ClipKind::Text),
        ] {
            assert_eq!(ClipKind::of_text(text), kind, "{text:?}");
        }
    }

    #[test]
    fn colors_parse_to_rgb() {
        assert_eq!(parse_color("#f80"), Some([255, 136, 0]));
        assert_eq!(parse_color(" #FF8800cc "), Some([255, 136, 0]));
        assert_eq!(parse_color("rgb(1, 2, 3)"), Some([1, 2, 3]));
        assert_eq!(parse_color("rgb(1, 2, 300)"), None);
        assert_eq!(parse_color("#ff88"), Some([255, 255, 136]));
        assert_eq!(parse_color("#ff880"), None);
    }

    #[test]
    fn sections_follow_the_local_day() {
        const DAY: i64 = 86_400_000;
        let today = 100 * DAY;
        assert_eq!(ClipSection::of(true, 0, today), ClipSection::Pinned);
        assert_eq!(ClipSection::of(false, today, today), ClipSection::Today);
        assert_eq!(ClipSection::of(false, today - 1, today), ClipSection::Yesterday);
        assert_eq!(ClipSection::of(false, today - DAY - 1, today), ClipSection::ThisWeek);
        assert_eq!(ClipSection::of(false, today - 7 * DAY, today), ClipSection::Earlier);
    }

    #[test]
    fn only_pinned_entries_can_be_reordered() {
        let pinned = clip_actions(ClipTraits { pinned: true, ..ClipTraits::default() });
        assert!(!clip_actions(ClipTraits::default()).contains(&ClipAction::MovePinUp));
        assert!(pinned.contains(&ClipAction::MovePinUp));
        assert_eq!(pinned[0], ClipAction::Paste);
    }

    #[test]
    fn an_entry_only_offers_what_it_can_do() {
        let image = clip_actions(ClipTraits {
            content: ClipContent::Image,
            has_source: true,
            pinned: false,
        });
        assert!(!image.contains(&ClipAction::SaveAsSnippet));
        assert!(image.contains(&ClipAction::IgnoreSource));
        assert!(!image.contains(&ClipAction::CopyImageText));
        let with_text = clip_actions(ClipTraits {
            content: ClipContent::ImageWithText,
            ..ClipTraits::default()
        });
        assert_eq!(with_text[2], ClipAction::CopyImageText);

        let text = clip_actions(ClipTraits::default());
        assert!(text.contains(&ClipAction::SaveAsSnippet));
        assert!(!text.contains(&ClipAction::IgnoreSource));
    }
}
