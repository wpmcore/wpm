//! Text from outside, made safe to show.

/// Whether a character steers a terminal or hides what is written instead of being text itself.
pub fn is_control(c: char) -> bool {
    matches!(c,
        // C0, DEL and C1: among them ESC, the ends of lines, tab and backspace.
        '\0'..='\u{1f}' | '\u{7f}'..='\u{9f}'
        // What turns the direction of writing.
        | '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        // The separators of lines and paragraphs.
        | '\u{2028}' | '\u{2029}')
}

/// The same text with a visible `�` in the place of every character that [`is_control`].
pub fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if is_control(c) { '\u{fffd}' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every character from `first` to `last` is replaced, one for one, and what is around it stays.
    fn replaced(first: char, last: char) {
        for c in first..=last {
            assert_eq!(clean(&format!("a{c}{c}b")), "a\u{fffd}\u{fffd}b", "{c:?}");
        }
    }

    #[test]
    fn c0_controls_and_del_are_replaced() {
        replaced('\0', '\u{1f}');
        replaced('\u{7f}', '\u{7f}');
        assert_eq!(clean("a\x1b[2K\r\nb"), "a\u{fffd}[2K\u{fffd}\u{fffd}b");
    }

    #[test]
    fn c1_controls_are_replaced() {
        replaced('\u{80}', '\u{9f}');
    }

    #[test]
    fn characters_that_turn_the_direction_are_replaced() {
        replaced('\u{202a}', '\u{202e}');
        replaced('\u{2066}', '\u{2069}');
        replaced('\u{200e}', '\u{200f}');
        replaced('\u{61c}', '\u{61c}');
    }

    #[test]
    fn line_and_paragraph_separators_are_replaced() {
        replaced('\u{2028}', '\u{2029}');
    }

    #[test]
    fn ordinary_text_passes_unchanged() {
        for text in [
            "",
            "A taskbar, 100% free: ~/x \\ \"y\"",
            "شريط مهام لويندوز، سريع وخفيف",
            "é ß 日本語 → ★ \u{a0}",
            // Held together by U+200D, which is part of the emoji.
            "🚀 👩\u{200d}💻 🇸🇦 ❤\u{fe0f}",
            "already \u{fffd}",
        ] {
            assert_eq!(clean(text), text);
        }
        // The neighbours of the ranges.
        for c in [
            ' ', '~', '\u{a0}', '\u{200d}', '\u{2010}', '\u{2027}', '\u{202f}', '\u{2065}',
            '\u{206a}',
        ] {
            assert!(!is_control(c), "{c:?}");
        }
    }
}
