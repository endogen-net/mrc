use mrc_presentation::{
    Options,
    content::Content,
    format::{Format, Formatter},
    json::{Decoder, schema::OrderedTranscript},
    model::{Context, Element, Origin, Purpose, Role},
    style::{Attribute, Color, Style},
    theme::{Rule, Theme},
};

fn text<'a>(text: &'a str) -> Element<'a> {
    Element::Text {
        text,
        role: Role::Body,
    }
}
fn heading<'a>(title: &'a str, ready: bool) -> Element<'a> {
    Element::Heading {
        level: 1,
        title,
        ready,
    }
}
fn foreground(n: u8) -> Style {
    Style {
        foreground_color: Some(Color::AnsiValue(n)),
        ..Style::default()
    }
}

#[test]
fn native_command_result_uses_structure_without_markdown_round_trip() {
    let mut formatter = Formatter::new(
        Context {
            origin: Origin::Command,
            purpose: Purpose::Result,
        },
        Format::default(),
        Theme::default(),
    );
    let mut output = Content::default();
    formatter.push(&mut output, heading("Command result", true));
    formatter.push(&mut output, text("**literal filename**"));
    formatter.push(&mut output, heading("Next section", true));
    formatter.push(&mut output, Element::ListItem);
    formatter.push(&mut output, text("one"));
    assert_eq!(
        output.plain(),
        "# Command result\n**literal filename**\n\n# Next section\n- one"
    );
}

#[test]
fn layout_changes_do_not_require_theme_changes() {
    let mut formatter = Formatter::new(
        Context::default(),
        Format {
            heading_marker: "=".into(),
            list_marker: "•".into(),
            section_gap: 2,
            ..Format::default()
        },
        Theme::default(),
    );
    let mut output = Content::default();
    formatter.push(&mut output, heading("Title", true));
    formatter.push(&mut output, text("body"));
    formatter.push(&mut output, heading("Other", true));
    formatter.push(&mut output, Element::ListItem);
    assert_eq!(output.plain(), "= Title\nbody\n\n\n= Other\n• ");
    assert_eq!(
        output.lines[0][0].style.foreground_color,
        Some(Color::AnsiValue(14))
    );
}

#[test]
fn theme_overrides_preserve_layout_and_match_context_not_text() {
    let context = Context {
        origin: Origin::User,
        purpose: Purpose::Message,
    };
    let mut theme = Theme::default();
    theme.rules.push(Rule {
        origin: Some(Origin::User),
        purpose: None,
        role: Some(Role::Heading),
        ready: None,
        style: foreground(2),
    });
    let mut output = Content::default();
    let mut formatter = Formatter::new(context, Format::default(), theme.clone());
    formatter.push(&mut output, heading("assistant: not a role selector", true));
    assert_eq!(output.plain(), "# assistant: not a role selector\n");
    assert_eq!(
        output.lines[0][0].style.foreground_color,
        Some(Color::AnsiValue(2))
    );
    assert!(output.lines[0][0].style.attributes.has(Attribute::Bold));
    assert_eq!(
        theme
            .resolve(Context::default(), Role::Heading, true)
            .foreground_color,
        Some(Color::AnsiValue(14))
    );
}

#[test]
fn pending_headings_keep_their_pending_theme_until_ready() {
    let theme = Theme::default();
    let context = Context {
        origin: Origin::Assistant,
        purpose: Purpose::Commentary,
    };
    assert_eq!(
        theme
            .resolve(context, Role::Heading, false)
            .foreground_color,
        Some(Color::AnsiValue(8))
    );
    assert_eq!(
        theme.resolve(context, Role::Heading, true).foreground_color,
        Some(Color::AnsiValue(6))
    );
}

#[test]
fn formatting_does_not_depend_on_text_chunk_boundaries() {
    let input = "hello 世界\n\tanother line";
    let mut complete = Content::default();
    let mut formatter = Formatter::default();
    formatter.push(&mut complete, text(input));
    for split in (0..=input.len()).filter(|&n| input.is_char_boundary(n)) {
        let mut output = Content::default();
        let mut formatter = Formatter::default();
        formatter.push(&mut output, text(&input[..split]));
        formatter.push(&mut output, text(&input[split..]));
        assert_eq!(output, complete, "split {split}");
    }
}

#[test]
fn content_controls_cannot_become_terminal_commands() {
    let mut formatter = Formatter::default();
    let mut output = Content::default();
    formatter.push(&mut output, heading("bad\nheading\x1b", true));
    formatter.push(&mut output, text("body\x1b[2J\r\x07\u{009b}"));
    assert_eq!(output.plain(), "# bad heading \nbody[2J");
    assert!(!output.plain().contains('\x1b'));
}

#[test]
fn json_projection_and_native_entries_share_formatting_and_theme() {
    let mut options = Options::default();
    options.format.heading_marker = "=".into();
    options.theme.heading = foreground(3);
    let mut decoder = Decoder::new(options);
    let mut output = Content::default();
    decoder
        .append(&mut output, br#"{"summary":"content"}"#)
        .unwrap();
    assert!(decoder.finish(&mut output).unwrap());
    assert_eq!(output.plain(), "= Summary\ncontent\n");
    assert_eq!(
        output.lines[0][0].style.foreground_color,
        Some(Color::AnsiValue(3))
    );
}

fn schema() -> serde_json::Value {
    serde_json::from_str(
        r#"{"type":"object","properties":{"first":{"type":"string"},"second":{"type":"string"}}}"#,
    )
    .unwrap()
}

#[test]
fn ordered_transcript_retains_styles_until_destination_adaptation() {
    let mut presenter = OrderedTranscript::new(schema());
    presenter
        .append(br#"{"second":"later","first":"ear"#)
        .unwrap();
    let first = presenter.drain();
    assert_eq!(first.plain(), "# First\near");
    assert_eq!(
        first.lines[0][0].style.foreground_color,
        Some(Color::AnsiValue(14))
    );
    presenter.append(br#"ly"}"#).unwrap();
    assert!(presenter.finish().unwrap());
    assert_eq!(presenter.drain().plain(), "ly\n\n# Second\nlater\n");
}

#[test]
fn schema_outline_honors_supplied_theme_without_terminal_dependency() {
    let mut options = Options::default();
    options.theme.pending_heading = foreground(1);
    options.theme.heading = foreground(2);
    let mut decoder = mrc_presentation::json::schema::Decoder::with_options(schema(), options);
    let mut output = Content::default();
    decoder.project(&mut output);
    assert_eq!(
        output.lines[0][0].style.foreground_color,
        Some(Color::AnsiValue(1))
    );
    decoder.append(br#"{"first":"ok"}"#).unwrap();
    decoder.project(&mut output);
    assert_eq!(
        output.lines[0][0].style.foreground_color,
        Some(Color::AnsiValue(2))
    );
    let empty = output
        .lines
        .iter()
        .flatten()
        .find(|s| s.text == "# Second")
        .unwrap();
    assert_eq!(empty.style.foreground_color, Some(Color::AnsiValue(1)));
}
