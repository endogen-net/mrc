//! Trusted style data becomes terminal commands only here. Text remains separate
//! from styling throughout layout; arbitrary input escapes are never interpreted.
use presentation::content::Content;

pub fn encode(content: &Content, newline: &str) -> String {
    let mut output = String::new();
    for (index, line) in content.lines.iter().enumerate() {
        if index > 0 {
            output.push_str(newline);
        }
        for span in line {
            let safe: String = span
                .text
                .chars()
                .filter(|c| !c.is_control() || *c == '\t')
                .collect();
            if span.style == Default::default() {
                output.push_str(&safe);
            } else {
                output.push_str(&format!(
                    "{}\x1b[0m",
                    terminal_style(span.style).apply(safe)
                ));
            }
        }
    }
    output
}

/// Portable style data becomes terminal commands only at the output boundary.
pub fn terminal_style(style: presentation::style::Style) -> crossterm::style::ContentStyle {
    use crossterm::style::{Attribute as A, Color as C, ContentStyle};
    use presentation::style::{Attribute, Color};
    let color = |color| match color {
        Color::Reset => C::Reset,
        Color::AnsiValue(n) => C::AnsiValue(n),
        Color::Rgb { r, g, b } => C::Rgb { r, g, b },
    };
    let mut result = ContentStyle {
        foreground_color: style.foreground_color.map(color),
        background_color: style.background_color.map(color),
        ..ContentStyle::default()
    };
    for (from, to) in [
        (Attribute::Bold, A::Bold),
        (Attribute::Dim, A::Dim),
        (Attribute::Italic, A::Italic),
        (Attribute::Underlined, A::Underlined),
        (Attribute::Reverse, A::Reverse),
        (Attribute::CrossedOut, A::CrossedOut),
        (Attribute::Blink, A::SlowBlink),
        (Attribute::Conceal, A::Hidden),
    ] {
        if style.attributes.has(from) {
            result.attributes.set(to);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use presentation::style::{Color, Style};
    #[test]
    fn explicit_default_colors_reset_both_terminal_channels() {
        let style = Style {
            foreground_color: Some(Color::Reset),
            background_color: Some(Color::Reset),
            ..Style::default()
        };
        let terminal = terminal_style(style);
        assert_eq!(
            terminal.foreground_color,
            Some(crossterm::style::Color::Reset)
        );
        assert_eq!(
            terminal.background_color,
            Some(crossterm::style::Color::Reset)
        );
        let encoded = encode(&Content::text("default", style), "\n");
        let mut screen = vt100::Parser::new(24, 47, 0);
        screen.process(b"\x1b[31;44m");
        screen.process(encoded.as_bytes());
        let cell = screen.screen().cell(0, 0).unwrap();
        assert_eq!(cell.fgcolor(), vt100::Color::Default);
        assert_eq!(cell.bgcolor(), vt100::Color::Default);
    }

    #[test]
    fn encoding_resets_styles_and_drops_input_escape_sequences() {
        let red = Style {
            foreground_color: Some(Color::AnsiValue(1)),
            ..Style::default()
        };
        let mut content = Content::text("red", red);
        content.extend(&Content::text(" plain", Style::default()));
        let encoded = encode(&content, "\n");
        assert!(encoded.contains("\x1b[0m plain"));
        let mut terminal = vt100::Parser::new(24, 47, 0);
        terminal.process(encoded.as_bytes());
        assert_eq!(terminal.screen().contents(), "red plain");
        assert_eq!(
            terminal.screen().cell(0, 4).unwrap().fgcolor(),
            vt100::Color::Default
        );
    }

    #[test]
    fn content_cannot_emit_screen_or_title_controls() {
        let content = Content::text("\x1b[2J\x1b]0;title\x07\u{009b}31m", Style::default());
        let encoded = encode(&content, "\n");
        assert!(!encoded.chars().any(char::is_control));
        assert_eq!(encoded, "[2J]0;title31m");
    }
}
