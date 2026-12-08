//! Small, renderer-independent editor for characters and atomic paste payloads.
//! Cursor positions count editing units, never bytes in a label or payload.

#[derive(Clone, Debug, PartialEq, Eq)]
enum Unit {
    Character(char),
    Paste { text: String, lines: usize },
}
impl Unit {
    fn bytes(&self) -> usize {
        match self {
            Self::Character(c) => c.len_utf8(),
            Self::Paste { text, .. } => text.len(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Editor {
    units: Vec<Unit>,
    cursor: usize,
    expanded_bytes: usize,
}

/// The display text and UTF-8 byte offset of its cursor. Payloads never appear here.
#[derive(Debug, PartialEq, Eq)]
pub struct Projection {
    pub text: String,
    pub cursor: usize,
}

impl Editor {
    pub fn cursor(&self) -> usize {
        self.cursor
    }
    pub fn expanded_bytes(&self) -> usize {
        self.expanded_bytes
    }
    pub fn home(&mut self) {
        self.cursor = 0;
    }
    pub fn end(&mut self) {
        self.cursor = self.units.len();
    }
    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }
    pub fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.units.len());
    }
    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            self.expanded_bytes -= self.units.remove(self.cursor).bytes();
        }
    }
    pub fn delete(&mut self) {
        if self.cursor < self.units.len() {
            self.expanded_bytes -= self.units.remove(self.cursor).bytes();
        }
    }
    fn fits(&self, text: &str, max_bytes: usize) -> bool {
        text.len() <= max_bytes.saturating_sub(self.expanded_bytes)
            && self.expanded_bytes <= max_bytes
    }
    /// Insert ordinary text. Sanitization is the caller's policy.
    /// Rejection preserves the entire editor, including the cursor.
    pub fn insert(&mut self, text: &str, max_bytes: usize) -> bool {
        if !self.fits(text, max_bytes) {
            return false;
        }
        let count = text.chars().count();
        self.units
            .splice(self.cursor..self.cursor, text.chars().map(Unit::Character));
        self.cursor += count;
        self.expanded_bytes += text.len();
        true
    }
    /// One nonempty paste is one editing unit. Normalize terminal line endings;
    /// retain all other bytes unless the caller sanitizes them first.
    pub fn paste(&mut self, text: &str, max_bytes: usize) -> bool {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if !self.fits(&text, max_bytes) {
            return false;
        }
        if text.is_empty() {
            return true;
        }
        let lines = text.bytes().filter(|b| *b == b'\n').count() + 1;
        self.expanded_bytes += text.len();
        self.units.insert(self.cursor, Unit::Paste { text, lines });
        self.cursor += 1;
        true
    }
    /// The source text to submit or store. Labels are never payload references.
    pub fn expanded(&self) -> String {
        let mut text = String::with_capacity(self.expanded_bytes);
        for unit in &self.units {
            match unit {
                Unit::Character(c) => text.push(*c),
                Unit::Paste { text: payload, .. } => text.push_str(payload),
            }
        }
        text
    }
    /// Used by command completion: never edit inside a pasted command token.
    pub fn typed_before_cursor(&self) -> Option<String> {
        self.units[..self.cursor]
            .iter()
            .map(|unit| match unit {
                Unit::Character(c) => Some(*c),
                Unit::Paste { .. } => None,
            })
            .collect()
    }
    /// ASCII word ending at the cursor. Paste units are hard
    /// boundaries, never text to inspect or replace. Do not complete mid-word.
    pub fn word_before_cursor(&self) -> Option<String> {
        if matches!(self.units.get(self.cursor), Some(Unit::Character(c)) if c.is_ascii_alphabetic())
            || matches!(self.units.get(self.cursor), Some(Unit::Paste { .. }))
        {
            return None;
        }
        let mut chars = Vec::new();
        for unit in self.units[..self.cursor].iter().rev() {
            match unit {
                Unit::Character(c) if c.is_ascii_alphabetic() => chars.push(*c),
                _ => break,
            }
        }
        if chars.len() < 2 {
            return None;
        }
        Some(chars.into_iter().rev().collect())
    }
    pub fn projection(&self) -> Projection {
        use std::fmt::Write;
        let mut text = String::new();
        let mut cursor = 0;
        for (index, unit) in self.units.iter().enumerate() {
            if index == self.cursor {
                cursor = text.len();
            }
            match unit {
                Unit::Character(c) => text.push(*c),
                Unit::Paste { lines, .. } => write!(text, "[+{lines} lines]").unwrap(),
            }
        }
        if self.cursor == self.units.len() {
            cursor = text.len();
        }
        Projection { text, cursor }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const LIMIT: usize = 1024;

    #[test]
    fn paste_payload_and_projection_are_separate() {
        let mut e = Editor::default();
        assert!(e.insert("Explain: ", LIMIT));
        assert!(e.paste("one\ntwo\n", LIMIT));
        assert!(e.insert(" please", LIMIT));
        assert_eq!(e.expanded(), "Explain: one\ntwo\n please");
        assert_eq!(e.projection().text, "Explain: [+3 lines] please");
        assert_eq!(e.projection().cursor, e.projection().text.len());
        assert_eq!(e.expanded_bytes(), e.expanded().len());
    }
    #[test]
    fn atomic_movement_and_backspace() {
        let mut e = Editor::default();
        e.insert("é", LIMIT);
        e.paste("one\ntwo", LIMIT);
        assert_eq!(e.cursor(), 2);
        e.left();
        assert_eq!(e.projection().cursor, "é".len());
        e.right();
        assert_eq!(e.projection().cursor, "é[+2 lines]".len());
        e.backspace();
        assert_eq!(e.expanded(), "é");
        assert_eq!(e.expanded_bytes(), 2);
        e.backspace();
        e.backspace();
        assert_eq!(e, Editor::default());
    }
    #[test]
    fn insertion_and_delete_at_paste_boundaries() {
        let mut e = Editor::default();
        e.paste("a\nb", LIMIT);
        e.paste("c", LIMIT);
        e.home();
        e.insert("before ", LIMIT);
        e.right();
        e.insert(" between ", LIMIT);
        e.delete();
        assert_eq!(e.expanded(), "before a\nb between ");
        assert_eq!(e.projection().text, "before [+2 lines] between ");
        e.end();
        e.delete();
        assert_eq!(e.expanded_bytes(), e.expanded().len());
    }
    #[test]
    fn pastes_are_distinct_even_with_identical_labels() {
        let mut e = Editor::default();
        e.paste("first", LIMIT);
        e.paste("second", LIMIT);
        assert_eq!(e.projection().text, "[+1 lines][+1 lines]");
        e.left();
        e.delete();
        assert_eq!(e.expanded(), "first");
        e.backspace();
        assert_eq!(e.expanded(), "");
    }
    #[test]
    fn literal_labels_and_placeholder_characters_stay_literal() {
        let text = "[+10 lines] \u{fffc} \u{e000}";
        let mut e = Editor::default();
        e.insert(text, LIMIT);
        assert_eq!(e.expanded(), text);
        assert_eq!(e.projection().text, text);
        e.paste("[+10 lines]", LIMIT);
        assert_eq!(e.expanded(), format!("{text}[+10 lines]"));
    }
    #[test]
    fn empty_paste_and_line_endings() {
        let mut e = Editor::default();
        assert!(e.paste("", LIMIT));
        assert_eq!(e, Editor::default());
        e.paste("a\r\nb\rc", LIMIT);
        assert_eq!(e.expanded(), "a\nb\nc");
        assert_eq!(e.projection().text, "[+3 lines]");
    }
    #[test]
    fn limit_counts_expanded_utf8_bytes_and_rejection_is_atomic() {
        let mut e = Editor::default();
        e.insert("é", 8);
        e.paste("abc\ndef", 9);
        e.home();
        let before = e.clone();
        assert!(!e.paste("z", 9));
        assert!(!e.insert("z", 9));
        assert_eq!(e, before);
        e.right();
        e.delete();
        assert!(e.paste("abc\ndef", 9));
        assert_eq!(e.expanded_bytes(), 9);
    }
    #[test]
    fn typed_prefix_does_not_expand_pasted_commands() {
        let mut e = Editor::default();
        e.insert("/con", LIMIT);
        assert_eq!(e.typed_before_cursor().as_deref(), Some("/con"));
        e.paste("solidate", LIMIT);
        assert_eq!(e.typed_before_cursor(), None);
        e.left();
        assert_eq!(e.typed_before_cursor().as_deref(), Some("/con"));
    }
    #[test]
    fn word_prefix_respects_cursor_and_atomic_boundaries() {
        let mut e = Editor::default();
        e.insert("(IMPRO", LIMIT);
        assert_eq!(e.word_before_cursor().as_deref(), Some("IMPRO"));
        e.insert("ve)", LIMIT);
        e.left();
        assert_eq!(e.word_before_cursor().as_deref(), Some("IMPROve"));
        e.left();
        assert_eq!(e.word_before_cursor(), None);
        e.end();
        e.paste("inspect", LIMIT);
        assert_eq!(e.word_before_cursor(), None);
        e.insert("in", LIMIT);
        assert_eq!(e.word_before_cursor().as_deref(), Some("in"));
        e.backspace();
        assert_eq!(e.word_before_cursor(), None);
    }
}
