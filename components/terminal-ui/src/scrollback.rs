//! A readline-style prompt in native scrollback. No alternate screen or panes.
//!
//! Completed transcript rows are permanent. Only the unfinished output row and
//! the editable prompt are owned/redrawn. Input starts as one logical line and
//! wraps naturally; an oversized draft is clipped around the editing cursor.
use crate::editor::Projection;
use presentation::{content::Content, style::Style};
use std::fmt::Write;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub struct Prompt {
    symbol: Option<char>,
    label: Option<String>,
    colored_label: bool,
    marker_style: Option<Style>,
    input_style: Style,
    command_mode: bool,
    preview: String,
    preview_style: Style,
    columns: usize,
    height: usize,
    tail: String,
    tail_content: Content,
    // Already published prefix of the current logical output line. Retained
    // only to locate the tail after native terminal reflow on resize.
    committed_line: String,
    painted: Vec<String>,
    cursor_row: usize,
    cursor_column: usize,
}

fn width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

// Lay out grapheme clusters using terminal cell widths, never UTF-8 bytes.
// The prompt uses explicit row boundaries to avoid delayed-autowrap ambiguity.
#[derive(Default)]
struct Row {
    text: String,
    preview: Option<std::ops::Range<usize>>,
}
impl Row {
    fn encode_input(&self, start: usize, input: Style, preview: Style) -> String {
        let range = self.preview.clone().unwrap_or(self.text.len()..self.text.len());
        let mut content = Content::text(&self.text[start..range.start], input);
        content.extend(&Content::text(&self.text[range.clone()], preview));
        content.extend(&Content::text(&self.text[range.end..], input));
        crate::styled::encode(&content, "\r\n")
    }
}
fn split_rows(text: &str, columns: usize, preview: std::ops::Range<usize>) -> Vec<Row> {
    let mut rows = vec![Row::default()];
    let mut column = 0;
    for (offset, grapheme) in text.grapheme_indices(true) {
        if grapheme == "\n" {
            rows.push(Row::default());
            column = 0;
            continue;
        }
        let expanded;
        let units: Vec<&str> = if grapheme == "\t" {
            expanded = " ".repeat(8 - column % 8);
            expanded.graphemes(true).collect()
        } else {
            vec![grapheme]
        };
        for unit in units {
            let w = width(unit).min(columns);
            if column + w > columns {
                rows.push(Row::default());
                column = 0;
            }
            let row = rows.last_mut().unwrap();
            let start = row.text.len();
            row.text.push_str(unit);
            if preview.contains(&offset) {
                row.preview.get_or_insert(start..start).end = row.text.len();
            }
            column += w;
        }
    }
    rows
}
fn rows(text: &str, columns: usize) -> Vec<String> {
    split_rows(text, columns, 0..0)
        .into_iter()
        .map(|row| row.text)
        .collect()
}

impl Prompt {
    /// Override the conversation prompt marker; command mode still uses a colon.
    pub fn set_symbol(&mut self, symbol: char) {
        assert!(!symbol.is_control() && symbol.is_ascii());
        self.symbol = Some(symbol);
    }

    /// Terminal-safe label, excluding the trailing space. Command mode remains a colon.
    pub fn set_label(&mut self, label: &str) {
        assert!(!label.is_empty() && label.chars().all(|c| !c.is_control()));
        self.label = Some(label.into());
    }

    pub fn color_label(&mut self, enabled: bool) {
        self.colored_label = enabled;
    }

    pub fn set_marker_style(&mut self, style: Style) { self.marker_style = Some(style); }
    pub fn set_input_style(&mut self, style: Style) { self.input_style = style; }
    fn styled_marker(&self, text: &str) -> String {
        match self.marker_style {
            Some(style) => crate::styled::encode(&Content::text(text,style), ""),
            None => format!("\x1b[93m{text}\x1b[0m"),
        }
    }
    fn marker(&self) -> String {
        if self.command_mode { ":".into() }
        else { self.label.clone().unwrap_or_else(|| self.symbol.unwrap_or('>').to_string()) }
    }

    pub fn set_command_mode(&mut self, enabled: bool) {
        self.command_mode = enabled;
    }

    /// Display-only terminal-safe suffix; never part of the editor projection.
    pub fn set_preview(&mut self, suffix: &str, style: Style) {
        self.preview.clear();
        self.preview.push_str(suffix);
        self.preview_style = style;
    }

    pub fn new(size: (u16, u16)) -> Self {
        Self {
            columns: usize::from(size.0).max(2),
            height: usize::from(size.1).max(2),
            ..Self::default()
        }
    }

    fn tail_origin(&self, columns: usize) -> (usize, usize) {
        let prefix = rows(&self.committed_line, columns);
        let column = width(prefix.last().unwrap());
        (
            prefix.len() - 1 + usize::from(column == columns),
            column % columns,
        )
    }

    fn erase(&mut self, columns: usize) -> String {
        if self.painted.is_empty() {
            return String::new();
        }
        let (origin, column) = self.tail_origin(columns);
        let tail_rows = if self.tail.is_empty() {
            0
        } else {
            rows(&format!("{}{}", self.committed_line, self.tail), columns).len() - origin
        };
        let old_tail_rows = usize::from(!self.tail.is_empty());
        let above: usize = self.painted[old_tail_rows..self.cursor_row]
            .iter()
            .map(|line| width(line).saturating_sub(1) / columns + 1)
            .sum();
        let cursor_row = (tail_rows + above + self.cursor_column / columns).min(self.height - 1);
        self.painted.clear();
        let mut out = String::from("\r");
        if cursor_row > 0 {
            write!(out, "\x1b[{cursor_row}A").unwrap();
        }
        // On resize the permanent prefix may now share this physical row with
        // the tail. Never erase or overwrite that prefix.
        if column > 0 {
            write!(out, "\x1b[{}G", column + 1).unwrap();
        }
        out.push_str("\x1b[0J");
        out
    }

    fn paint(&mut self, projection: &Projection) -> String {
        let marker = self.marker();
        let insertion = marker.len() + 1 + projection.cursor;
        let mut text = format!("{marker} {}", projection.text);
        text.insert_str(insertion, &self.preview);
        let mut lines = split_rows(
            &text,
            self.columns,
            insertion..insertion + self.preview.len(),
        );
        let prefix = rows(&text[..insertion], self.columns);
        let mut row = prefix.len() - 1;
        let mut column = width(prefix.last().unwrap());
        // Explicitly materialize the next row at the right margin. Never leave
        // the editing cursor in a terminal's pending-autowrap state.
        if column == self.columns {
            row += 1;
            column = 0;
        }
        if row == lines.len() {
            lines.push(Row::default());
        }
        let tail_rows = usize::from(!self.tail.is_empty());
        let available = self.height - tail_rows;
        let start = row.saturating_sub(available - 1);
        let end = (start + available).min(lines.len());
        let mut visible = Vec::new();
        if tail_rows != 0 {
            visible.push(self.tail.clone());
        }
        visible.extend(lines[start..end].iter().map(|line| line.text.clone()));
        self.cursor_row = tail_rows + row - start;
        self.cursor_column = column;
        let mut label_bytes = if self.colored_label && (!self.command_mode || self.marker_style.is_some()) { marker.len() } else { 0 };
        for line in &lines[..start] { label_bytes = label_bytes.saturating_sub(line.text.len()); }
        let mut out = lines[start..end]
            .iter()
            .map(|line| {
                let length = label_bytes.min(line.text.len());
                label_bytes -= length;
                let input = line.encode_input(length, self.input_style, self.preview_style);
                if length == 0 { return input; }
                format!("{}{input}", self.styled_marker(&line.text[..length]))
            })
            .collect::<Vec<_>>()
            .join("\r\n");
        let up = visible.len() - 1 - self.cursor_row;
        out.push('\r');
        if up > 0 {
            write!(out, "\x1b[{up}A").unwrap();
        }
        write!(out, "\x1b[{}G", column + 1).unwrap();
        self.painted = visible;
        out
    }

    /// One ordered update: erase owned rows, publish output, restore editor.
    /// `text` and the editor projection must already be terminal-safe.
    pub fn update(&mut self, text: &str, projection: &Projection, size: (u16, u16)) -> String {
        self.update_styled(&Content::text(text, Style::default()), projection, size)
    }

    /// Styled fragments are measured as visible text, never as ANSI bytes.
    pub fn update_styled(
        &mut self,
        text: &Content,
        projection: &Projection,
        size: (u16, u16),
    ) -> String {
        let columns = usize::from(size.0).max(2);
        self.height = usize::from(size.1).max(2);
        let mut out = self.erase(columns);
        self.columns = columns;
        let mut pending = std::mem::take(&mut self.tail_content);
        pending.extend(text);
        let mut styled = Content::default();
        let mut column = self.tail_origin(columns).1;
        for (index, line) in pending.lines.iter().enumerate() {
            if index > 0 {
                styled.newline();
                column = 0;
            }
            // Graphemes may span style runs. Measure the complete visible line.
            let plain: String = line.iter().map(|s| s.text.as_str()).collect();
            let mut spans = line.iter();
            let mut span = spans.next();
            let mut end = span.map_or(0, |s| s.text.len());
            for (offset, g) in plain.grapheme_indices(true) {
                while offset >= end && span.is_some() {
                    span = spans.next();
                    end += span.map_or(0, |s| s.text.len());
                }
                let style = span.map_or(Style::default(), |s| s.style);
                if g == "\t" {
                    for _ in 0..8 - column % 8 {
                        if column + 1 > columns {
                            column = 0;
                        }
                        styled.push(' ', style);
                        column += 1;
                    }
                } else {
                    let w = width(g);
                    if column + w > columns {
                        column = 0;
                    }
                    for c in g.chars().filter(|c| !c.is_control()) {
                        styled.push(c, style);
                    }
                    column += w;
                }
            }
        }
        let expanded = styled.plain();
        out.push_str(&crate::styled::encode(&styled, "\r\n"));
        let logical_line = if let Some((_, last)) = expanded.rsplit_once('\n') {
            last.to_owned()
        } else {
            format!("{}{}", self.committed_line, expanded)
        };
        let mut lines = rows(&logical_line, columns);
        self.tail = lines.pop().unwrap();
        self.committed_line = lines.concat();
        // Retain styles for exactly the redrawable final physical row.
        self.tail_content = Content::default();
        if let Some(line) = styled.lines.last() {
            let bytes: usize = line.iter().map(|s| s.text.len()).sum();
            let start = bytes.saturating_sub(self.tail.len());
            let mut offset = 0;
            for span in line {
                for c in span.text.chars() {
                    if offset >= start {
                        self.tail_content.push(c, span.style);
                    }
                    offset += c.len_utf8();
                }
            }
        }
        if !self.tail.is_empty() {
            out.push_str("\r\n");
        }
        out.push_str(&self.paint(projection));
        out
    }

    /// Commit an accepted input line; an unfinished output tail becomes a line
    /// only at this deliberate transcript boundary, never at every stream chunk.
    pub fn accept(&mut self, projection: &Projection) -> String {
        let mut out = self.finish();
        if self.colored_label && (!self.command_mode || self.marker_style.is_some()) {
            out.push_str(&self.styled_marker(&self.marker()));
        } else {
            out.push_str(&self.marker());
        }
        out.push(' ');
        out.push_str(&projection.text);
        out.push_str("\r\n");
        out
    }

    /// Remove the prompt and leave the transcript at a normal line boundary.
    pub fn finish(&mut self) -> String {
        self.finish_at((self.columns as u16, self.height as u16))
    }

    /// Exit may race a resize event, so the terminal owner supplies fresh geometry.
    pub fn finish_at(&mut self, size: (u16, u16)) -> String {
        self.height = usize::from(size.1).max(2);
        let mut out = self.erase(usize::from(size.0).max(2));
        if !self.tail.is_empty() {
            out.push_str(&crate::styled::encode(&self.tail_content, "\r\n"));
            out.push_str("\r\n");
            self.tail.clear();
            self.tail_content = Content::default();
        }
        self.committed_line.clear();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn draft() -> Projection {
        Projection {
            text: "hello world".into(),
            cursor: 5,
        }
    }
    #[test]
    fn preview_is_styled_but_cursor_and_projection_stay_at_actual_input() {
        let mut p = Prompt::new((12, 4));
        let mut style = Style::default();
        style
            .attributes
            .set(presentation::style::Attribute::Underlined);
        p.set_preview("mentation", style);
        let draft = Projection {
            text: "imple!".into(),
            cursor: 5,
        };
        let out = p.update("", &draft, (12, 4));
        assert_eq!(
            p.painted,
            ["> implementation"[..12].to_string(), "tion!".into()]
        );
        assert_eq!((p.cursor_row, p.cursor_column), (0, 7));
        assert!(out.contains("\x1b[4m"));
        assert!(out.ends_with("\r\x1b[1A\x1b[8G"));
        assert_eq!(draft.text, "imple!");
        let out = p.update("output\n", &draft, (12, 4));
        assert!(out.contains("output\r\n"));
        assert_eq!((p.cursor_row, p.cursor_column), (0, 7));
        p.update("", &draft, (8, 4));
        assert_eq!(p.painted, ["> implem", "entation", "!"]);
        assert_eq!((p.cursor_row, p.cursor_column), (0, 7));
        p.set_preview("", Style::default());
        let out = p.update("", &draft, (12, 4));
        assert_eq!(p.painted, ["> imple!"]);
        assert!(!out.contains("mentation"));
        assert!(!p.finish().contains("mentation"));
    }
    #[test]
    fn preview_layout_measures_unicode_tabs_and_clips_without_moving_cursor() {
        let mut p = Prompt::new((8, 3));
        p.set_preview("abcdefghi", Style::default());
        let draft = Projection {
            text: "界\tab!".into(),
            cursor: "界\tab".len(),
        };
        p.update("", &draft, (8, 3));
        assert_eq!((p.cursor_row, p.cursor_column), (1, 2));
        assert_eq!(p.painted, ["> 界    ", "ababcdef", "ghi!"]);
        let draft = Projection {
            text: "x".repeat(40),
            cursor: 40,
        };
        p.update("", &draft, (8, 3));
        assert_eq!((p.cursor_row, p.cursor_column), (2, 2));
        assert_eq!(p.painted.len(), 3);
    }
    #[test]
    fn chunks_keep_the_tail_and_editing_cursor() {
        let mut p = Prompt::new((80, 24));
        p.update("", &draft(), (80, 24));
        let first = p.update("hel", &draft(), (80, 24));
        assert!(first.starts_with("\r\x1b[0Jhel\r\n> hello world"));
        let next = p.update("lo\nnext", &draft(), (80, 24));
        assert!(next.starts_with("\r\x1b[1A\x1b[0Jhello\r\nnext\r\n> hello world"));
        assert!(next.ends_with("\r\x1b[8G"));
        assert_eq!(draft().cursor, 5);
        assert!(!next.contains("\x1b[?1049"));
    }
    #[test]
    fn unicode_label_wraps_without_color_changing_input_width() {
        let mut plain = Prompt::new((6, 12));
        let mut colored = Prompt::new((6, 12));
        for prompt in [&mut plain, &mut colored] { prompt.set_label("Gråbo 界 >"); }
        colored.color_label(true);
        let a = plain.update("", &draft(), (6, 12));
        let b = colored.update("", &draft(), (6, 12));
        assert!(b.contains("\x1b[93m"));
        assert_eq!(b.replace("\x1b[93m", "").replace("\x1b[0m", ""), a);
        assert_eq!(plain.cursor_column, colored.cursor_column);
        assert_eq!(plain.cursor_row, colored.cursor_row);
        colored.set_command_mode(true);
        assert_eq!(colored.marker(), ":");
    }

    #[test]
    fn long_output_is_committed_and_only_one_tail_row_is_owned() {
        let mut p = Prompt::new((6, 24));
        let output = p.update("abcdefghijklm", &draft(), (6, 24));
        assert!(output.starts_with("abcdefghijklm\r\n"));
        assert_eq!(p.tail, "m");
        assert!(p.painted.len() <= 24);
        assert!(p.cursor_column < 6);
    }
    #[test]
    fn wide_characters_combining_marks_tabs_and_resize() {
        assert_eq!(rows("界界e\u{301}\tX", 6), ["界界e\u{301} ", "  X"]);
        let mut p = Prompt::new((80, 24));
        let d = Projection {
            text: "界界abcdef".into(),
            cursor: 6,
        };
        p.update("abcdefghij", &d, (80, 24));
        let resized = p.update("", &d, (5, 24));
        assert!(resized.starts_with("\r\x1b[3A\x1b[0J"));
        assert!(p.cursor_column < 5);
    }
    #[test]
    fn accept_and_finish_do_not_leave_a_prompt() {
        let mut p = Prompt::new((80, 24));
        p.update("tail", &draft(), (80, 24));
        assert!(p.accept(&draft()).ends_with("tail\r\n> hello world\r\n"));
        assert!(p.finish().is_empty());
    }
    #[test]
    fn terminal_screen_keeps_one_prompt_and_the_mid_draft_cursor() {
        let mut terminal = vt100::Parser::new(6, 20, 100);
        terminal.process(b"permanent\r\n");
        let mut p = Prompt::new((20, 6));
        let d = draft();
        for chunk in [
            "",
            "hel",
            "lo",
            "\n",
            "one\ntwo\nthree\nfour\nfive\nsix\n",
            "tail",
        ] {
            terminal.process(p.update(chunk, &d, (20, 6)).as_bytes());
            let contents = terminal.screen().contents();
            assert_eq!(contents.matches("> hello world").count(), 1, "{contents}");
            assert_eq!(terminal.screen().cursor_position().1, 7);
        }
        assert!(
            terminal
                .screen()
                .contents()
                .ends_with("tail\n> hello world")
        );
        terminal.process(p.finish().as_bytes());
        assert!(!terminal.screen().contents().contains("> hello world"));
    }
    #[test]
    fn wrapped_prompt_redraw_and_deletion_do_not_leave_ghost_rows() {
        let mut terminal = vt100::Parser::new(5, 8, 100);
        let mut p = Prompt::new((8, 5));
        let d = Projection {
            text: "abcdefghijklmnop".into(),
            cursor: 9,
        };
        terminal.process(p.update("tail", &d, (8, 5)).as_bytes());
        assert_eq!(terminal.screen().cursor_position(), (2, 3));
        terminal.process(p.update("\nnext", &d, (8, 5)).as_bytes());
        assert_eq!(terminal.screen().cursor_position(), (3, 3));
        let short = Projection {
            text: "x".into(),
            cursor: 0,
        };
        terminal.process(p.update("", &short, (8, 5)).as_bytes());
        assert_eq!(terminal.screen().contents(), "tail\nnext\n> x");
        assert_eq!(terminal.screen().cursor_position(), (2, 2));
    }
    #[test]
    fn oversize_input_and_long_softwrapped_output_fit_native_screen() {
        let mut terminal = vt100::Parser::new(4, 8, 100);
        let mut p = Prompt::new((8, 4));
        let d = Projection {
            text: "a".repeat(80),
            cursor: 50,
        };
        for chunk in ["01234567890123456789", "more", "\nlast", "", "\n"] {
            terminal.process(p.update(chunk, &d, (8, 4)).as_bytes());
            assert!(p.painted.len() <= 4);
            assert!(terminal.screen().cursor_position().0 < 4);
            assert_eq!(terminal.screen().cursor_position().1, 4);
        }
        assert_eq!(width("👩‍💻"), 2);
        assert_eq!(rows("👩‍💻👩‍💻x", 4), ["👩‍💻👩‍💻", "x"]);
    }

    #[test]
    fn resize_preserves_a_softwrapped_prefix_sharing_the_tail_row() {
        let mut p = Prompt::new((12, 10));
        p.update("abcdefghijklm", &draft(), (12, 10));
        assert_eq!(p.committed_line, "abcdefghijkl");
        // Model the terminal's native reflow from 12 to 8 columns.
        let mut terminal = vt100::Parser::new(10, 8, 100);
        terminal.process(b"abcdefghijklm\r\n> hello world\r\x1b[1A\x1b[8G");
        terminal.process(p.update("n", &draft(), (8, 10)).as_bytes());
        assert_eq!(
            terminal.screen().contents(),
            "abcdefghijklmn\n> hello \nworld"
        );
        assert_eq!(terminal.screen().cursor_position(), (2, 7));
    }
}

#[cfg(test)]
mod styled_tests {
    use super::*;
    use presentation::style::Color;
    #[test]
    fn styled_tails_repaint_and_resize_like_plain_text() {
        let mut styled = Prompt::new((47, 24));
        let mut plain = Prompt::new((47, 24));
        let mut a = vt100::Parser::new(24, 47, 0);
        let mut b = vt100::Parser::new(24, 47, 0);
        let draft = Projection {
            text: "draft".into(),
            cursor: 2,
        };
        let red = Style {
            foreground_color: Some(Color::AnsiValue(1)),
            ..Style::default()
        };
        for (text, style, size) in [
            ("界 combining é text ", red, (47, 24)),
            (
                "that wraps across multiple display rows without coloring the prompt",
                red,
                (47, 24),
            ),
            ("", Style::default(), (31, 24)),
            (" more\nnext", Style::default(), (31, 24)),
            ("", Style::default(), (60, 24)),
        ] {
            a.screen_mut().set_size(size.1, size.0);
            b.screen_mut().set_size(size.1, size.0);
            a.process(
                styled
                    .update_styled(&Content::text(text, style), &draft, size)
                    .as_bytes(),
            );
            b.process(plain.update(text, &draft, size).as_bytes());
            assert_eq!(a.screen().contents(), b.screen().contents());
            assert_eq!(a.screen().cursor_position(), b.screen().cursor_position());
            let (row, _) = a.screen().cursor_position();
            assert_eq!(
                a.screen().cell(row, 0).unwrap().fgcolor(),
                vt100::Color::Default
            );
        }
        a.process(styled.finish().as_bytes());
        b.process(plain.finish().as_bytes());
        assert_eq!(a.screen().contents(), b.screen().contents());
    }
}
