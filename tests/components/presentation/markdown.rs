use mrc_presentation::{
    Options,
    content::Content,
    markdown::{MAX_PENDING_LINE, Presenter},
    model::{Origin, Role},
    style::{Attribute, Color, Style},
    theme::Rule,
};

fn render(chunks: &[&str], options: Options) -> Content {
    let mut presenter = Presenter::new(options);
    let mut output = Content::default();
    for chunk in chunks {
        output.extend(&presenter.push(chunk));
    }
    output.extend(&presenter.finish());
    assert!(presenter.finish().is_empty());
    output
}
#[test]
fn every_character_boundary_has_identical_text_and_styles() {
    let source = "## Héading **bold**\n\nBody *italic* and `code` and [link](https://example.com).\n- one\n2. two\n> quote\n```rust\n*literal*\n```\nAfter ~~strike~~ &amp; **strong *nested***.\n";
    let expected = render(&[source], Options::default());
    for split in source
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(source.len()))
    {
        assert_eq!(
            render(&[&source[..split], &source[split..]], Options::default()),
            expected,
            "split {split}"
        );
    }
    let chunks = source
        .char_indices()
        .map(|(i, c)| &source[i..i + c.len_utf8()])
        .collect::<Vec<_>>();
    assert_eq!(render(&chunks, Options::default()), expected);
    let plain = expected.plain();
    assert!(plain.contains("## Héading bold"));
    assert!(plain.contains("│ quote"));
    assert!(plain.contains("  *literal*"));
    assert!(!plain.contains("```"));
    assert!(plain.contains("After strike & strong nested."));
    assert!(
        expected
            .lines
            .iter()
            .flatten()
            .any(|s| s.style.attributes.has(Attribute::Bold)
                && s.style.attributes.has(Attribute::Italic))
    );
}
#[test]
fn plain_prefix_streams_and_ambiguous_tail_waits_for_a_boundary() {
    let mut p = Presenter::new(Options::default());
    assert_eq!(p.push("Hello ").plain(), "Hello ");
    assert_eq!(p.push("**bo").plain(), "");
    assert_eq!(p.push("ld**").plain(), "");
    let tail = p.push("\n");
    assert_eq!(tail.plain(), "bold\n");
    assert!(
        tail.lines
            .iter()
            .flatten()
            .any(|s| s.text == "bold" && s.style.attributes.has(Attribute::Bold))
    );
}
#[test]
fn formatter_and_theme_are_passed_in_without_affecting_parsing() {
    let mut options = Options::default();
    options.format.heading_marker = "=".into();
    options.format.list_marker = "•".into();
    options.format.quote_marker = ">".into();
    options.format.indent_width = 4;
    options.context.origin = Origin::User;
    options.theme.rules.push(Rule {
        origin: Some(Origin::User),
        purpose: None,
        role: Some(Role::Strong),
        ready: None,
        style: Style {
            foreground_color: Some(Color::AnsiValue(2)),
            ..Style::default()
        },
    });
    let out = render(&["# **Title**\n- item\n> quote\n```\ncode\n```\n"], options);
    assert!(
        out.plain()
            .starts_with("= Title\n• item\n> quote\n    code\n")
    );
    assert!(
        out.lines
            .iter()
            .flatten()
            .any(|s| s.text == "Title" && s.style.foreground_color == Some(Color::AnsiValue(2)))
    );
}
#[test]
fn interrupted_input_preserves_unmatched_markup_as_literal_text() {
    let out = render(&["body **unfinished"], Options::default());
    assert_eq!(out.plain(), "body **unfinished");
}
#[test]
fn code_is_literal_and_untrusted_controls_do_not_become_styles() {
    let out = render(&["```\n**not bold**\n\x1b[2J\n```\n"], Options::default());
    assert!(out.plain().contains("**not bold**"));
    assert!(!out.plain().contains('\x1b'));
    assert!(
        !out.lines
            .iter()
            .flatten()
            .any(|s| s.style.attributes.has(Attribute::Bold))
    );
}
#[test]
fn oversized_lines_have_bounded_pending_state_and_no_text_loss() {
    let source = format!("*{}", "x".repeat(MAX_PENDING_LINE + 30));
    let out = render(&[&source], Options::default());
    assert_eq!(out.plain(), source);
    let split = MAX_PENDING_LINE - 1;
    assert_eq!(
        render(&[&source[..split], &source[split..]], Options::default()),
        out
    );
}
#[test]
fn indented_code_does_not_duplicate_newlines() {
    assert_eq!(
        render(&["    literal\nnext\n"], Options::default()).plain(),
        "  literal\nnext\n"
    );
}

#[test]
fn physical_lines_do_not_reinterpret_previously_committed_text() {
    let mut presenter = Presenter::new(Options::default());
    assert_eq!(presenter.push("Title\n").plain(), "Title\n");
    let underline = presenter.push("===\n");
    assert_eq!(underline.plain(), "===\n");
    assert!(
        !underline
            .lines
            .iter()
            .flatten()
            .any(|span| { span.style.attributes.has(Attribute::Bold) })
    );
    assert!(presenter.finish().is_empty());
}

#[test]
fn inline_links_and_html_never_become_terminal_commands() {
    let source = "[label](https://example.com) <b>literal</b> &amp; text\n";
    let expected = render(&[source], Options::default());
    assert_eq!(expected.plain(), "label <b>literal</b> & text\n");
    for split in source.char_indices().map(|(i, _)| i) {
        assert_eq!(
            render(&[&source[..split], &source[split..]], Options::default()),
            expected,
            "split {split}"
        );
    }
    assert!(
        expected.lines.iter().flatten().any(|span| {
            span.text == "label" && span.style.attributes.has(Attribute::Underlined)
        })
    );
}

#[test]
fn suspension_commits_tail_once_and_continues_literally_until_newline() {
    let mut presenter = Presenter::new(Options::default());
    let mut output = presenter.push("Before *unclosed");
    output.extend(&presenter.suspend());
    assert_eq!(output.plain(), "Before *unclosed");
    assert!(presenter.suspend().is_empty());
    output.extend(&presenter.push(" rest*\n**Next**\n"));
    output.extend(&presenter.finish());
    assert_eq!(output.plain(), "Before *unclosed rest*\nNext\n");
    assert!(
        output
            .lines
            .iter()
            .flatten()
            .any(|span| span.text == "Next" && span.style.attributes.has(Attribute::Bold))
    );
}

#[test]
fn suspension_keeps_an_open_code_fence() {
    let mut presenter = Presenter::new(Options::default());
    let mut output = presenter.push("```\n*unfinished");
    output.extend(&presenter.suspend());
    output.extend(&presenter.push(" code*\n**literal**\n```\n**Styled**\n"));
    output.extend(&presenter.finish());
    assert_eq!(
        output.plain(),
        "  *unfinished code*\n  **literal**\nStyled\n"
    );
    assert!(
        output
            .lines
            .iter()
            .flatten()
            .any(|span| span.text == "Styled" && span.style.attributes.has(Attribute::Bold))
    );
}
