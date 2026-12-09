use mrc_presentation::{
    content::Content,
    style::{Color, Style},
};
use unicode_width::UnicodeWidthStr;

fn entry(label: &Content, body: &Content, label_columns: usize, columns: usize) -> Content {
    mrc_presentation::labelled::entry(label, body, label_columns, columns, Style::default())
}

fn text(s: &str) -> Content {
    Content::text(s, Style::default())
}

#[test]
fn routine_labels_share_a_text_column() {
    for label in ["[progress]", "[execution]"] {
        let result = entry(&text(label), &text("Preparing context"), 11, 79).plain();
        assert_eq!(result.find("Preparing"), Some(12));
        assert!(result.ends_with('\n'));
    }
}

#[test]
fn explicit_lines_have_heading_and_gutter() {
    assert_eq!(
        entry(
            &text("[progress]"),
            &text("abcdefghijklmnopqrstuv\nnext"),
            11,
            24
        )
        .plain(),
        "[progress]\n│ abcdefghijklmnopqrstuv\n│ next\n"
    );
}

#[test]
fn narrow_widths_stack_without_reserving_a_body_column() {
    assert_eq!(
        entry(&text("[execution]"), &text("abcdefghijk"), 11, 12).plain(),
        "[execution]\n│ abcdefghij\n│ k\n"
    );
    for width in 2..20 {
        let result = entry(&text("[progress]"), &text("字字字 e\u{301}"), 11, width);
        for line in result.plain().lines() {
            assert!(
                UnicodeWidthStr::width(line) <= width,
                "width {width}: {line:?}"
            );
        }
    }
}

#[test]
fn unicode_label_padding_uses_cells_and_styles_survive_wrapping() {
    let style = Style {
        foreground_color: Some(Color::AnsiValue(14)),
        ..Style::default()
    };
    let body = Content::text("字e\u{301}👩‍💻字e\u{301}👩‍💻", style);
    let result = entry(&text("[字]"), &body, 5, 14);
    assert!(result.plain().starts_with("[字]  "));
    assert_eq!(
        result
            .lines
            .iter()
            .flatten()
            .filter(|s| s.style == style)
            .map(|s| s.text.as_str())
            .collect::<String>(),
        body.plain()
    );
    for line in result.plain().lines() {
        assert!(UnicodeWidthStr::width(line) <= 14);
        assert!(!line.trim_start().starts_with('\u{301}'));
    }
}

#[test]
fn grouped_entries_adapt_to_phone_and_other_widths_without_losing_text_or_styles() {
    let style = Style {
        foreground_color: Some(Color::AnsiValue(3)),
        ..Style::default()
    };
    let separator = Style {
        foreground_color: Some(Color::AnsiValue(8)),
        ..Style::default()
    };
    let mut body = Content::text("Invocation 8 · context entries 174.0 KiB\n", style);
    body.extend(&Content::text(
        &format!(
            "Tool workdir /vol/contexts/{} · 字e\u{301}👩‍💻",
            "long-path/".repeat(8)
        ),
        style,
    ));
    for columns in [4, 12, 23, 46, 47, 79, 120] {
        let output =
            mrc_presentation::labelled::entry(&text("[run]"), &body, 9, columns, separator);
        let plain = output.plain();
        for line in plain.lines() {
            assert!(
                UnicodeWidthStr::width(line) <= columns,
                "width {columns}: {line:?}"
            );
        }
        let styled_text: String = output
            .lines
            .iter()
            .flatten()
            .filter(|span| span.style == style)
            .map(|span| span.text.as_str())
            .collect();
        assert_eq!(styled_text, body.plain().replace('\n', ""));
        for line in output
            .lines
            .iter()
            .filter(|line| line.iter().any(|span| span.style == style))
        {
            assert_eq!(line[0].text, "│ ");
            assert_eq!(line[0].style, separator);
        }
    }
}

#[test]
fn width_is_recomputed_per_entry_and_single_rows_remain_compact() {
    let body = text("Input\nTools");
    let narrow = entry(&text("[run]"), &body, 9, 12).plain();
    let wide = entry(&text("[run]"), &body, 9, 100).plain();
    assert_eq!(narrow, wide);
    assert_eq!(
        entry(&text("[run]"), &text("Input"), 5, 46).plain(),
        "[run] Input\n"
    );
    assert_eq!(narrow, "[run]\n│ Input\n│ Tools\n");
}
