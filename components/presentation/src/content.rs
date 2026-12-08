//! Logical styled text storage; no terminal I/O, escape parsing, or wrapping.
use crate::style::Style;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Content {
    pub lines: Vec<Vec<Span>>,
}
impl Content {
    /// Plain adapter for destinations without styling. No ANSI serialization.
    pub fn plain(&self) -> String {
        self.lines
            .iter()
            .map(|line| line.iter().map(|s| s.text.as_str()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Append another logical fragment, joining its first line to our tail.
    pub fn extend(&mut self, other: &Content) {
        for (index, line) in other.lines.iter().enumerate() {
            if index > 0 {
                self.newline();
            }
            for span in line {
                for c in span.text.chars() {
                    self.push(c, span.style);
                }
            }
        }
    }
    pub fn text(text: &str, style: Style) -> Self {
        let mut content = Self::default();
        for c in text.chars() {
            match c {
                '\n' => content.newline(),
                '\t' => content.push(c, style),
                c if c.is_control() => {}
                c => content.push(c, style),
            }
        }
        content
    }
    pub fn byte_len(&self) -> usize {
        self.lines
            .iter()
            .flatten()
            .map(|span| span.text.len())
            .sum::<usize>()
            + self.lines.len().saturating_sub(1)
    }
    pub fn is_empty(&self) -> bool {
        self.lines.len() < 2 && self.lines.iter().flatten().all(|span| span.text.is_empty())
    }
    pub fn newline(&mut self) {
        if self.lines.is_empty() {
            self.lines.push(Vec::new());
        }
        self.lines.push(Vec::new());
    }
    pub fn push(&mut self, c: char, style: Style) {
        if self.lines.is_empty() {
            self.lines.push(Vec::new());
        }
        let line = self.lines.last_mut().unwrap();
        if let Some(span) = line.last_mut().filter(|s| s.style == style) {
            span.text.push(c);
        } else {
            line.push(Span {
                text: c.to_string(),
                style,
            });
        }
    }
}
