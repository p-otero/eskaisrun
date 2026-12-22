//! Text the launcher shows: one-line titles, dates, sizes and shortcuts.

use std::sync::LazyLock;

use eskaisrun_core::clipboard::ClipSection;
use eskaisrun_platform::windows::local_offset_millis;
use eskaisrun_providers::clipboard::{ClipboardEntry, StoredCommandHotkey, epoch_millis};
use rune::{Mods, PhysicalKeyCode};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const TITLE_CHARS: usize = 120;

/// Current time and time zone, read once per refresh.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Clock {
    pub now: i64,
    pub offset: i64,
}

impl Clock {
    pub(crate) fn system() -> Self {
        Self { now: epoch_millis(), offset: local_offset_millis() }
    }

    const fn today_start(self) -> i64 {
        (self.now + self.offset).div_euclid(DAY) * DAY - self.offset
    }

    pub(crate) const fn section(self, entry: &ClipboardEntry) -> ClipSection {
        ClipSection::of(entry.pinned, entry.last_used_at, self.today_start())
    }

    /// `14:05`, `Yesterday 14:05` or `2026-12-22 14:05` in local time.
    pub(crate) fn describe(self, at: i64) -> String {
        let local = at + self.offset;
        let minutes = local.rem_euclid(DAY) / MINUTE;
        let time = format!("{:02}:{:02}", minutes / 60, minutes % 60);
        let days_ago = (self.today_start() + self.offset - local + DAY - 1).div_euclid(DAY);
        match days_ago {
            ..=0 => time,
            1 => format!("Yesterday {time}"),
            _ => {
                let (year, month, day) = civil_from_days(local.div_euclid(DAY));
                format!("{year}-{month:02}-{day:02} {time}")
            }
        }
    }
}

/// Gregorian date of a day counted from 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

/// The first non-empty line of a text, short enough for a list row.
pub(crate) fn one_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("(blank)");
    line.chars().take(TITLE_CHARS).map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// A folder without the part every path of the user shares: `~\Documents`.
pub(crate) fn short_folder(folder: &str) -> String {
    static HOME: LazyLock<String> =
        LazyLock::new(|| std::env::var("USERPROFILE").unwrap_or_default());
    shorten(folder, &HOME)
}

fn shorten(folder: &str, home: &str) -> String {
    match folder.strip_prefix(home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('\\')) => {
            format!("~{rest}")
        }
        _ => folder.to_owned(),
    }
}

/// List title of an entry without its label.
pub(crate) fn clip_title(entry: &ClipboardEntry) -> String {
    match (entry.image, entry.image_text.as_deref()) {
        (None, _) => one_line(&entry.text),
        (Some(image), None | Some("")) => format!("Image {} × {}", image.width, image.height),
        (Some(_), Some(found)) => format!("Image · {}", one_line(found)),
    }
}

pub(crate) fn byte_size(bytes: i64) -> String {
    let tenths = |unit: i64| (bytes * 10 + unit / 2) / unit;
    let show = |tenths: i64, name: &str| format!("{}.{} {name}", tenths / 10, tenths % 10);
    match bytes {
        ..1_024 => format!("{bytes} B"),
        1_024..1_048_576 => show(tenths(1_024), "KB"),
        _ => show(tenths(1_048_576), "MB"),
    }
}

/// `1 word`, `2 words`.
pub(crate) fn count(amount: i64, noun: &str) -> String {
    if amount == 1 { format!("1 {noun}") } else { format!("{amount} {noun}s") }
}

/// Uppercase initial used while an application icon loads.
pub(crate) fn fallback_glyph(title: &str) -> String {
    title.trim().chars().next().map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect())
}

/// Turn a key press into a global shortcut, by key position and typed character.
///
/// Needs at least one modifier. `typed` is what the key types on the current layout,
/// so `Ctrl+Ñ` is stored as `control+Semicolon` and shown as the user knows it.
pub(crate) fn shortcut_from_key(
    key: PhysicalKeyCode,
    typed: Option<char>,
    mods: Mods,
) -> Option<StoredCommandHotkey> {
    let modifiers = [
        (mods.ctrl, "control", "Ctrl"),
        (mods.alt, "alt", "Alt"),
        (mods.shift, "shift", "Shift"),
        (mods.logo, "super", "Win"),
    ];
    let held = || modifiers.iter().filter(|(held, _, _)| *held);
    held().next()?;

    let code = format!("{key:?}");
    let name = typed.filter(|c| !c.is_whitespace() && !c.is_control()).map_or_else(
        || {
            let name = code.strip_prefix("Key").or_else(|| code.strip_prefix("Digit"));
            name.or_else(|| code.strip_prefix("Arrow")).unwrap_or(&code).to_owned()
        },
        |c| c.to_uppercase().collect(),
    );
    let join = |parts: Vec<&str>, last: &str| [parts.join("+").as_str(), last].join("+");
    Some(StoredCommandHotkey {
        canonical: join(held().map(|(_, canonical, _)| *canonical).collect(), &code),
        display: join(held().map(|(_, _, display)| *display).collect(), &name),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_told_in_the_local_day() {
        // 2026-12-22 00:30 in UTC+1 is still the 21st in UTC.
        let clock = Clock { now: 1_797_895_800_000, offset: HOUR };
        assert_eq!(clock.describe(clock.now), "00:30");
        assert_eq!(clock.describe(clock.now - HOUR), "Yesterday 23:30");
        assert_eq!(clock.describe(clock.now - 2 * DAY), "2026-12-20 00:30");
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
    }

    #[test]
    fn titles_skip_blank_lines() {
        assert_eq!(one_line("\r\n\n   first\tline \r\nsecond"), "first line");
        assert_eq!(one_line(" \n "), "(blank)");
        assert_eq!(one_line(&"x".repeat(500)).len(), TITLE_CHARS);
    }

    #[test]
    fn sizes_and_counts_read_naturally() {
        assert_eq!(byte_size(900), "900 B");
        assert_eq!(byte_size(1_536), "1.5 KB");
        assert_eq!(byte_size(5 * 1_048_576), "5.0 MB");
        assert_eq!(count(1, "word"), "1 word");
        assert_eq!(count(0, "word"), "0 words");
    }

    #[test]
    fn folders_of_the_user_are_shortened() {
        let home = r"C:\Users\me";
        assert_eq!(shorten(r"C:\Users\me\Documents", home), r"~\Documents");
        assert_eq!(shorten(home, home), "~");
        assert_eq!(shorten(r"C:\Users\merlin", home), r"C:\Users\merlin");
        assert_eq!(shorten(r"D:\Work", ""), r"D:\Work");
    }

    #[test]
    fn fallback_glyphs_are_stable_for_empty_titles() {
        assert_eq!(fallback_glyph("visual studio code"), "V");
        assert_eq!(fallback_glyph("  "), "?");
    }

    #[test]
    fn shortcuts_use_the_key_position_and_show_the_typed_character() {
        let control = Mods { ctrl: true, cmd: true, ..Mods::default() };
        assert_eq!(
            shortcut_from_key(PhysicalKeyCode::Semicolon, Some('ñ'), control),
            Some(StoredCommandHotkey {
                canonical: "control+Semicolon".to_owned(),
                display: "Ctrl+Ñ".to_owned(),
            })
        );
        let shifted = Mods { shift: true, ..control };
        let space = shortcut_from_key(PhysicalKeyCode::Space, Some(' '), shifted);
        assert_eq!(space.map(|hotkey| hotkey.display).as_deref(), Some("Ctrl+Shift+Space"));
        assert_eq!(shortcut_from_key(PhysicalKeyCode::KeyA, Some('a'), Mods::default()), None);
    }
}
