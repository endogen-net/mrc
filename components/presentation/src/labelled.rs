//! Static width-aware labelled entries. Callers supply display columns, never terminal handles.
use crate::{content::Content, style::Style};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Lay out a styled label and body. Multi-row bodies use a separate heading
/// and a separator-styled gutter; compact bodies use hanging indentation. `columns` is the
/// usable width (the terminal adapter may reserve an autowrap column). An empty
/// label continues a preceding entry without an extra heading row. At narrow
/// widths the label occupies its own line. Input styles are preserved.
pub fn entry(
    label: &Content,
    body: &Content,
    label_columns: usize,
    columns: usize,
    separator_style: Style,
) -> Content {
    layout(label, body, label_columns, columns, separator_style, false)
}

/// Always place body rows beneath the heading, including single-row chunks.
/// An empty heading continues the same block without an extra separator row.
pub fn stacked(label: &Content, body: &Content, columns: usize, separator_style: Style) -> Content {
    layout(label, body, 0, columns, separator_style, true)
}

fn layout(label: &Content, body: &Content, label_columns: usize, columns: usize,
    separator_style: Style, force_stacked: bool) -> Content {
    let columns = columns.max(1);
    let label_width = label
        .lines
        .iter()
        .map(|line| {
            let text: String = line.iter().map(|span| span.text.as_str()).collect();
            UnicodeWidthStr::width(text.as_str())
        })
        .max()
        .unwrap_or(0);
    let indent = label_columns.max(label_width).saturating_add(1);
    // Leave at least eight columns for useful body text before stacking.
    let stacked = force_stacked || body.lines.len() > 1 || columns.saturating_sub(indent) < 8;
    let mut output = Content::default();
    append_wrapped(&mut output, label, columns, &Content::default(), 0, 0);
    if stacked {
        // An empty label denotes a continuation of the preceding entry.
        if !label.is_empty() { output.newline(); }
        // Omit the gutter only when it would leave fewer than two cells for
        // content (a wide grapheme must still fit on extremely narrow screens).
        let prefix = if columns >= 4 {
            Content::text("│ ", separator_style)
        } else {
            Content::default()
        };
        let prefix_width = if columns >= 4 { 2 } else { 0 };
        append_wrapped(&mut output, body, columns, &prefix, prefix_width, 0);
    } else {
        for _ in label_width..indent {
            output.push(' ', Style::default());
        }
        append_wrapped(
            &mut output,
            body,
            columns,
            &Content::text(&" ".repeat(indent), Style::default()),
            indent,
            indent,
        );
    }
    output.newline();
    output
}

fn append_wrapped(
    output: &mut Content,
    input: &Content,
    columns: usize,
    prefix: &Content,
    indent: usize,
    mut used: usize,
) {
    for (index, line) in input.lines.iter().enumerate() {
        if index > 0 {
            output.newline();
            used = 0;
        }
        // Segment across style boundaries too: a combining sequence must not be
        // split merely because its characters have different styles.
        let text: String = line.iter().map(|span| span.text.as_str()).collect();
        let styles: Vec<_> = line
            .iter()
            .flat_map(|span| std::iter::repeat_n(span.style, span.text.len()))
            .collect();
        for (offset, grapheme) in text.grapheme_indices(true) {
            let width = UnicodeWidthStr::width(grapheme);
            if used > indent && used.saturating_add(width) > columns {
                output.newline();
                used = 0;
            }
            if used == 0 {
                output.extend(prefix);
                used = indent;
            }
            for (byte, c) in grapheme.char_indices() {
                output.push(c, styles[offset + byte]);
            }
            used += width;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multiline_continuation_does_not_add_an_empty_heading() {
        let body = Content::text("stdout: first\nsecond", Style::default());
        let rendered = entry(&Content::default(), &body, 11, 80, Style::default()).plain();
        assert_eq!(rendered, "│ stdout: first\n│ second\n");
    }
}
