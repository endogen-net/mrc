//! Boolean slider presentation, independent of input handling and stored settings.
//! Only the label is coloured; the track retains the surrounding text style.
use super::style::highlight;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggleColor { Red, Green }

/// Structured output for widget renderers that must not embed ANSI escapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Toggle {
    pub before: &'static str,
    pub label: &'static str,
    pub after: &'static str,
    pub color: ToggleColor,
}

impl Toggle {
    pub const WIDTH: usize = 8;

    pub const fn new(enabled: bool) -> Self {
        if enabled {
            Self { before: "---", label: "[ON]", after: "-", color: ToggleColor::Green }
        } else {
            Self { before: "", label: "[OFF]", after: "---", color: ToggleColor::Red }
        }
    }

    /// Render for text-based terminals, optionally without colour.
    pub fn render(self, colored: bool) -> String {
        let code = match self.color { ToggleColor::Red => "91", ToggleColor::Green => "92" };
        format!("{}{}{}", self.before, highlight(self.label, code, colored), self.after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_shapes_have_equal_width() {
        for (enabled, expected) in [(false, "[OFF]---"), (true, "---[ON]-")] {
            let text = Toggle::new(enabled).render(false);
            assert_eq!(text, expected);
            assert_eq!(unicode_width::UnicodeWidthStr::width(text.as_str()), Toggle::WIDTH);
        }
    }

    #[test]
    fn only_label_is_colored() {
        assert_eq!(Toggle::new(false).render(true), "\x1b[91m[OFF]\x1b[0m---");
        assert_eq!(Toggle::new(true).render(true), "---\x1b[92m[ON]\x1b[0m-");
        assert_eq!(Toggle::new(false).color, ToggleColor::Red);
        assert_eq!(Toggle::new(true).color, ToggleColor::Green);
    }
}
