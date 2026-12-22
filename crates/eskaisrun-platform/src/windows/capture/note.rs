//! The note that goes under a capture, for whoever receives it.
//!
//! It is part of the picture because most programs paste either a picture or a text, not both.

/// Split `text` into lines that fit in `width` pixels, with letters `size` pixels high.
///
/// Widths are estimates on the wide side: only drawing a text tells the real one.
pub(super) fn wrapped(text: &str, width: i32, size: i32) -> Vec<String> {
    let available = width * 100 / size.max(1);
    let mut lines = Vec::new();
    let (mut line, mut used) = (String::new(), 0);
    for word in text.split_inclusive(' ') {
        let needed: i32 = word.trim_end().chars().map(letter).sum();
        if used > 0 && used + needed > available {
            lines.push(std::mem::take(&mut line));
            used = 0;
        }
        for character in word.chars() {
            // A word longer than a line, such as an address.
            if character != ' ' && used > 0 && used + letter(character) > available {
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push(character);
            used += letter(character);
        }
    }
    lines.push(line);
    lines
}

/// How wide a letter of Geist is, in hundredths of its size.
const fn letter(character: char) -> i32 {
    match character {
        ' ' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' | 'i' | 'j' | 'l' | 'I' => 32,
        'm' | 'w' | 'M' | 'W' | '@' | '%' => 96,
        'A'..='Z' => 74,
        '\0'..='\u{2fff}' => 61,
        _ => 110,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_break_between_words() {
        assert_eq!(wrapped("", 100, 10), [""]);
        assert_eq!(wrapped("one two three", 1_000, 10), ["one two three"]);
        assert_eq!(wrapped("one two three", 50, 10), ["one two ", "three"]);
    }

    #[test]
    fn long_words_break_anywhere_and_lose_nothing() {
        let text = "see https://example.com/a/very/long/address and 漢字漢字漢字";
        let lines = wrapped(text, 80, 10);
        assert!(lines.len() > 4);
        assert_eq!(lines.concat(), text);
        for line in lines {
            assert!(line.trim_end().chars().map(letter).sum::<i32>() <= 800, "{line}");
        }
    }
}
