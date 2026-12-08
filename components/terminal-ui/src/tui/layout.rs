//! Width-aware terminal layout. Input contains only application-owned SGR styling.
use unicode_width::UnicodeWidthChar;

/// Indicators share a content column, irrespective of checkbox/toggle width.
pub fn indicator_column(indicator: &str, text: &str, column: usize) -> String {
    let width: usize = plain(indicator).chars().map(|c| c.width().unwrap_or(0)).sum();
    format!("{indicator}{}{text}\n", " ".repeat(column.saturating_sub(width).max(1)))
}

pub fn selected(selected: bool, text: &str, colored: bool) -> String {
    format!("{} {}\n", marker(selected, colored), selected_label(selected, text, colored))
}

/// Focus styles the label only; status indicators retain their own colours.
pub fn selected_label(selected: bool, label: &str, colored: bool) -> String {
    super::style::highlight(label, "1", selected && colored)
}

pub fn separator(colored: bool) -> String {
    format!("{}\n", super::style::highlight("----------------------------------------", "90", colored))
}

pub fn metadata(label: &str, value: &str, colored: bool) -> String {
    label_value(label, &super::style::highlight(value, "90", colored), 14)
}

pub fn selected_indicator(selected: bool, indicator: &str, label: &str, column: usize, colored: bool) -> String {
    indicator_column(&format!("{} {indicator}", marker(selected, colored)), &selected_label(selected, label, colored), column)
}

pub fn marker(selected: bool, colored: bool) -> String {
    if selected { super::style::highlight(">", "36", colored) } else { " ".into() }
}

pub fn label_value(label: &str, value: &str, column: usize) -> String {
    let width: usize = label.chars().map(|c| c.width().unwrap_or(0)).sum();
    format!("{label}{}{value}\n", " ".repeat(column.saturating_sub(width).max(1)))
}

/// An explicit display row: alignment and focus are data, never inferred from text.
struct Row {
    text: String,
    continuation: usize,
    selected: bool,
}

/// Setup supplies content; this model owns row layout and viewport selection.
#[derive(Default)]
pub struct Screen { rows: Vec<Row> }
impl Screen {
    pub fn new(title: &str, colored: bool) -> Self {
        let mut screen = Self::default();
        screen.block(title);
        screen.separator(colored);
        screen.blank();
        screen
    }
    fn row(&mut self, text: String, continuation: usize, selected: bool) {
        self.rows.push(Row { text: text.trim_end_matches('\n').into(), continuation, selected });
    }
    pub fn block(&mut self, text: &str) {
        for line in text.split_terminator('\n') { self.row(line.into(), 0, false); }
    }
    pub fn blank(&mut self) { self.row(String::new(), 0, false); }
    pub fn section(&mut self, title: &str) { self.block(title); self.blank(); }
    pub fn separator(&mut self, colored: bool) { self.row(separator(colored), 0, false); }
    pub fn selected(&mut self, focused: bool, label: &str, colored: bool) {
        self.row(selected(focused, label, colored), 2, focused);
    }
    /// A selectable row whose label already contains independently styled status text.
    pub fn selected_content(&mut self, focused: bool, content: &str, colored: bool) {
        self.row(format!("{} {content}", marker(focused, colored)), 2, focused);
    }
    pub fn selected_indicator(&mut self, focused: bool, indicator: &str, label: &str, column: usize, colored: bool) {
        self.row(selected_indicator(focused, indicator, label, column, colored), column.max(plain(indicator).chars().map(|c| c.width().unwrap_or(0)).sum::<usize>() + 3), focused);
    }
    pub fn indicator(&mut self, indicator: &str, text: &str, column: usize) {
        self.row(indicator_column(indicator, text, column), column.max(plain(indicator).chars().map(|c| c.width().unwrap_or(0)).sum::<usize>() + 1), false);
    }
    pub fn label_value(&mut self, label: &str, value: &str, column: usize) {
        self.row(label_value(label, value, column), column.max(label.chars().map(|c| c.width().unwrap_or(0)).sum::<usize>() + 1), false);
    }
    pub fn metadata(&mut self, label: &str, value: &str, colored: bool) {
        self.label_value(label, &super::style::highlight(value, "90", colored), 14);
    }
    pub fn notice(&mut self, text: &str, style: &str, colored: bool) {
        self.blank(); self.block(&super::style::highlight(text, style, colored));
    }
    /// Unbounded text for a pager or a snapshot, not a source of layout metadata.
    pub fn text(&self) -> String {
        self.rows.iter().map(|row| format!("{}\n", row.text)).collect()
    }
    pub fn lines(&self, width: usize, height: usize) -> Vec<String> {
        let mut lines = Vec::new();
        let mut focus = None;
        for row in &self.rows {
            let start = lines.len();
            lines.extend(wrap_at(&row.text, width, row.continuation));
            if row.selected { focus = Some(start..lines.len()); }
        }
        let end = focus.map(|range| range.end.min(range.start + height)).unwrap_or(0);
        let start = end.saturating_sub(height);
        // Each row starts independently; restore SGR state when clipping within a row.
        let mut active = String::new();
        for line in &lines[..start] {
            for (bytes, c) in cells(line) {
                let codes = if c == '\0' { bytes.as_str() } else { bytes.strip_suffix(c).unwrap_or("") };
                for code in codes.split_inclusive('m') {
                    if code == "\x1b[0m" { active.clear(); } else { active.push_str(code); }
                }
            }
        }
        let mut visible: Vec<_> = lines.into_iter().skip(start).take(height).collect();
        if let Some(first) = visible.first_mut() { first.insert_str(0, &active); }
        visible
    }
}

// Carry SGR bytes with their next character so they consume no display columns.
fn cells(text: &str) -> Vec<(String, char)> {
    let mut cells = Vec::new();
    let mut pending = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            pending.push(c);
            for c in chars.by_ref() { pending.push(c); if c == 'm' { break; } }
        } else {
            pending.push(c);
            cells.push((std::mem::take(&mut pending), c));
        }
    }
    if !pending.is_empty() { cells.push((pending, '\0')); }
    cells
}

pub fn plain(text: &str) -> String {
    cells(text).into_iter().filter_map(|(_, c)| (c != '\0').then_some(c)).collect()
}

pub fn wrap(text: &str, width: usize) -> Vec<String> {
    wrap_at(text, width, 0)
}

fn wrap_at(text: &str, width: usize, continuation: usize) -> Vec<String> {
    let width = width.max(1);
    let mut result = Vec::new();
    for line in text.split('\n') {
        let unstyled = plain(line);
        if !unstyled.is_empty() && unstyled.chars().all(|c| c == '-') {
            result.push(line.replace(&unstyled, &"-".repeat(unstyled.len().min(width))));
            continue;
        }
        let source = cells(line);
        let continuation = continuation.min(width.saturating_sub(1));
        let mut start = 0;
        let mut prefix = 0;
        if source.is_empty() { result.push(String::new()); continue; }
        while start < source.len() {
            let mut end = start;
            let mut used = prefix;
            let mut space = None;
            while end < source.len() {
                let c = source[end].1;
                let size = if c == '\0' { 0 } else { c.width().unwrap_or(0) };
                if used + size > width { break; }
                used += size;
                if c == ' ' && end > start { space = Some(end); }
                end += 1;
            }
            if end == start { end += 1; } // A terminal narrower than a wide glyph.
            let mut next = end;
            if end < source.len() {
                if source[end].1 == ' ' { next = end + 1; }
                else if let Some(s) = space { end = s; next = s + 1; }
            }
            let mut rendered = " ".repeat(prefix);
            for (bytes, _) in &source[start..end] { rendered.push_str(bytes); }
            // Removing a wrap-space must not remove its attached colour reset.
            for (bytes, _) in &source[end..next] { rendered.push_str(bytes.trim_end_matches(' ')); }
            result.push(rendered);
            start = next;
            prefix = continuation;
        }
    }
    result
}

/// Keep the end of an editable value visible without wrapping its cursor off-screen.
pub fn field(value: &str, width: usize) -> (String, u16) {
    let available = width.saturating_sub(3);
    let mut used = 0;
    let mut tail = Vec::new();
    for c in value.chars().rev() {
        let size = c.width().unwrap_or(0);
        if used + size > available { break; }
        used += size; tail.push(c);
    }
    let text: String = tail.into_iter().rev().collect();
    (format!("> {text}"), (2 + used).min(width.saturating_sub(1)) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn explicit_rows_do_not_infer_structure_from_content() {
        let mut screen = Screen::default();
        screen.block("> This is prose, not selection");
        screen.block("[brackets] are prose too");
        screen.label_value("Path:", "abcdefghijklmno", 8);
        let lines = screen.lines(12, 100);
        assert_eq!(&lines[..3], &["> This is", "prose, not", "selection"]);
        assert!(lines.iter().any(|line| line == "        efgh"));
        let mut screen = Screen::default();
        screen.block("> not a menu item");
        for _ in 0..8 { screen.block("background"); }
        screen.selected(true, "actual selection", false);
        let lines = screen.lines(40, 2);
        assert_eq!(lines, ["background", "> actual selection"]);
        assert!(screen.lines(40, 0).is_empty());
    }
    #[test] fn selected_wrapped_row_has_explicit_bounds_and_color_independent_geometry() {
        let make = |colored| {
            let mut screen = Screen::new("Setup", colored);
            for _ in 0..10 { screen.block("Earlier content"); }
            screen.selected_indicator(true, &super::super::style::highlight("[Verified]", "92", colored), "A long profile name that wraps", 16, colored);
            screen.selected(false, "Next action", colored);
            screen
        };
        let colored = make(true).lines(26, 3);
        assert_eq!(colored.iter().map(|line| plain(line)).collect::<Vec<_>>(), make(false).lines(26, 3));
        assert!(plain(&colored[0]).starts_with("> [Verified]"));
        assert!(plain(&colored[1]).starts_with(&" ".repeat(16)));
        assert!(!colored.iter().any(|line| line.contains("Next action")));
    }
    #[test] fn narrow_columns_account_for_the_actual_prefix_width() {
        let mut screen = Screen::default();
        screen.indicator("[A long status]", "a very long value", 4);
        let lines = screen.lines(24, 10);
        assert!(lines[1].starts_with(&" ".repeat(16)));
    }
    #[test] fn focused_labels_and_indicator_columns_are_consistent() {
        let row = selected_indicator(true, "\x1b[92m[Verified]\x1b[0m", "A long profile name", 26, true);
        assert!(row.contains("\x1b[1mA long profile name\x1b[0m"));
        assert!(row.contains("\x1b[92m[Verified]\x1b[0m"));
        let colored = wrap_at(&row, 36, 26);
        let plain_row = selected_indicator(true, "[Verified]", "A long profile name", 26, false);
        assert_eq!(colored.iter().map(|s| plain(s)).collect::<Vec<_>>(), wrap_at(&plain_row, 36, 26));
        assert!(colored[1].starts_with(&" ".repeat(26)));
        assert_eq!(selected(false, "Action", false), "  Action\n");
        assert!(selected(true, "Action", true).contains("\x1b[1mAction\x1b[0m"));
    }
    #[test] fn metadata_uses_shared_label_column() {
        assert_eq!(metadata("Created:", "Not recorded", false), "Created:      Not recorded\n");
        assert_eq!(plain(&metadata("Created:", "Not recorded", true)), metadata("Created:", "Not recorded", false));
    }
    #[test] fn columns_wrap() {
        assert_eq!(wrap_at("[x]  Database file with words", 18, 5), vec!["[x]  Database file", "     with words"]);
        let lines = wrap_at("[x]  /very/long/database/path.sqlite", 18, 5);
        assert!(lines[1].starts_with("     "));
        assert!(lines.iter().all(|s| plain(s).chars().map(|c| c.width().unwrap_or(0)).sum::<usize>() <= 18));
    }
    #[test] fn colors_do_not_change_geometry() {
        let styled = wrap_at("\x1b[92m[x]\x1b[0m  Database file with words", 18, 5);
        assert_eq!(styled.iter().map(|s| plain(s)).collect::<Vec<_>>(), wrap_at("[x]  Database file with words", 18, 5));
    }
    #[test] fn unicode_and_cursor() {
        assert_eq!(wrap("界界界", 4), vec!["界界", "界"]);
        assert_eq!(field("abcdef界", 8), ("> def界".into(), 7));
    }
    #[test] fn narrow_indicators_and_clipped_styles() {
        let mut screen = Screen::default();
        screen.indicator("[x]", "Database", 18);
        let lines = screen.lines(22, 10);
        assert!(lines.iter().skip(1).filter(|l| !l.is_empty()).all(|l| l.starts_with(&" ".repeat(18))));
        let mut screen = Screen::default();
        screen.block("\x1b[31mfirst\nsecond");
        screen.selected_content(true, "last\x1b[0m", false);
        assert!(screen.lines(30, 2)[0].starts_with("\x1b[31m"));
        assert_eq!(wrap("----------------------------------------", 12), vec!["------------"]);
    }
    #[test] fn selection_visible() {
        let mut screen = Screen::default();
        screen.block("title\na\nb");
        screen.selected(true, "c", false);
        assert_eq!(screen.lines(30, 2), vec!["b", "> c"]);
    }
}
