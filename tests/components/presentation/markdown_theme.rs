use mrc_presentation::{
    Options,
    content::Content,
    json::schema::OrderedTranscript,
    markdown::Presenter,
    model::Role,
    style::{Attribute, Color, Style},
    theme::Rule,
};
use serde_json::json;

fn options() -> Options {
    let mut options = Options::default();
    for (role, color) in [
        (Role::Body, 7),
        (Role::CodeInline, 11),
        (Role::CodeBlock, 14),
        (Role::Path, 13),
        (Role::HeadingLevel(1), 12),
        (Role::HeadingLevel(2), 13),
        (Role::ListMarker, 10),
        (Role::RuleMarker, 8),
    ] {
        options.theme.rules.push(Rule {
            origin: None,
            purpose: None,
            role: Some(role),
            ready: None,
            style: Style {
                foreground_color: Some(Color::AnsiValue(color)),
                ..Style::default()
            },
        });
    }
    options
}
fn color_of(content: &Content, text: &str) -> Option<Color> {
    content
        .lines
        .iter()
        .flatten()
        .find(|s| s.text.contains(text))
        .unwrap()
        .style
        .foreground_color
}
fn render_json(source: &[u8], split: usize, finish: bool) -> Content {
    let mut p = OrderedTranscript::with_options(
        json!({"properties":{
            "first":{"type":"string"}, "second":{"type":"array","items":{"type":"string"}}
        }}),
        options(),
    );
    let mut out = Content::default();
    p.append(&source[..split]).unwrap();
    out.extend(&p.drain());
    p.append(&source[split..]).unwrap();
    out.extend(&p.drain());
    if finish {
        let _ = p.finish();
        out.extend(&p.drain());
    }
    out
}
#[test]
fn markdown_roles_style_the_whole_supported_profile() {
    let mut p = Presenter::new(options());
    let mut out = p.push(
        "# Heading one\n## Heading two\n- item\n---\n`inline`\n```rust\nlet value = 1;\n```\n",
    );
    out.extend(&p.finish());
    for (text, color) in [
        ("Heading one", 12),
        ("Heading two", 13),
        ("- ", 10),
        ("───", 8),
        ("inline", 11),
        ("let value", 14),
    ] {
        assert_eq!(
            color_of(&out, text),
            Some(Color::AnsiValue(color)),
            "{text}"
        );
    }
}
#[test]
fn inline_paths_have_their_own_style_at_every_stream_split() {
    let source = "Paths `/example/project`, `src/main.rs`, `~/文書/notes.md`, and `./file`.\n";
    let render = |chunks: &[&str]| {
        let mut presenter = Presenter::new(options());
        let mut out = Content::default();
        for chunk in chunks {
            out.extend(&presenter.push(chunk));
        }
        out.extend(&presenter.finish());
        out
    };
    let expected = render(&[source]);
    for split in source.char_indices().map(|(i, _)| i) {
        assert_eq!(render(&[&source[..split], &source[split..]]), expected);
    }
    for path in [
        "/example/project",
        "src/main.rs",
        "~/文書/notes.md",
        "./file",
    ] {
        assert_eq!(color_of(&expected, path), Some(Color::AnsiValue(13)));
    }
}

#[test]
fn paths_do_not_reclassify_commands_urls_prose_or_code_blocks() {
    let mut p = Presenter::new(options());
    let mut out = p.push("`/quota` `mrc-auth` `https://example.com/a` `cat src/main.rs`\n/example/project\n```\nsrc/main.rs\n```\n");
    out.extend(&p.finish());
    for code in [
        "/quota",
        "mrc-auth",
        "https://example.com/a",
        "cat src/main.rs",
    ] {
        assert_eq!(color_of(&out, code), Some(Color::AnsiValue(11)));
    }
    assert_eq!(
        color_of(&out, "/example/project"),
        Some(Color::AnsiValue(7))
    );
    assert!(
        out.lines
            .iter()
            .flatten()
            .any(|span| span.text == "src/main.rs"
                && span.style.foreground_color == Some(Color::AnsiValue(14)))
    );
}

#[test]
fn schema_strings_use_the_same_path_style_as_markdown() {
    let source = br#"{"first":"Read `cli/src/main.rs`."}"#;
    for split in 0..=source.len() {
        let out = render_json(source, split, true);
        assert_eq!(
            color_of(&out, "cli/src/main.rs"),
            Some(Color::AnsiValue(13))
        );
    }
}

#[test]
fn schema_prose_is_chunk_independent_ordered_markdown_with_isolated_values() {
    // Provider order is deliberately reversed. The second array string must not
    // inherit the first string's unclosed code fence.
    let source = serde_json::to_vec(&json!({
        "second":["```\nblock", "`next`"],
        "first":"## Héading\n`inline` and **strong**\n```rs\nlet value = 1;\n```\n"
    }))
    .unwrap();
    let expected = render_json(&source, source.len(), true);
    for split in 0..=source.len() {
        assert_eq!(render_json(&source, split, true), expected, "split {split}");
    }
    assert_eq!(color_of(&expected, "inline"), Some(Color::AnsiValue(11)));
    assert_eq!(color_of(&expected, "let value"), Some(Color::AnsiValue(14)));
    assert_eq!(color_of(&expected, "block"), Some(Color::AnsiValue(14)));
    assert_eq!(color_of(&expected, "next"), Some(Color::AnsiValue(11)));
    assert!(!expected.plain().contains("```"));
    assert!(expected.plain().find("Héading").unwrap() < expected.plain().find("block").unwrap());
    assert!(
        expected
            .lines
            .iter()
            .flatten()
            .any(|s| s.text.contains("strong") && s.style.attributes.has(Attribute::Bold))
    );
}
#[test]
fn interrupted_schema_flushes_ambiguous_markdown_and_retains_styles() {
    let source = br#"{"first":"```rs\nlet partial = 1;"#;
    let output = render_json(source, source.len(), true);
    assert!(output.plain().contains("let partial = 1;"));
    assert_eq!(color_of(&output, "let partial"), Some(Color::AnsiValue(14)));
}
#[test]
fn broad_theme_rules_and_specific_overrides_compose() {
    let mut options = Options::default();
    for (role, foreground, background) in [
        (
            Role::Code,
            Some(Color::AnsiValue(2)),
            Some(Color::AnsiValue(0)),
        ),
        (Role::CodeBlock, Some(Color::AnsiValue(6)), None),
    ] {
        options.theme.rules.push(Rule {
            origin: None,
            purpose: None,
            role: Some(role),
            ready: None,
            style: Style {
                foreground_color: foreground,
                background_color: background,
                ..Style::default()
            },
        });
    }
    let inline = options
        .theme
        .resolve(options.context, Role::CodeInline, true);
    let block = options
        .theme
        .resolve(options.context, Role::CodeBlock, true);
    assert_eq!(inline.foreground_color, Some(Color::AnsiValue(2)));
    assert_eq!(block.foreground_color, Some(Color::AnsiValue(6)));
    assert_eq!(block.background_color, inline.background_color);
}
#[test]
fn schema_suspension_flushes_tail_but_preserves_fence() {
    let mut p = OrderedTranscript::with_options(json!({"type":"string"}), options());
    p.append(br#""```rs\npartial"#).unwrap();
    let out = p.suspend();
    assert_eq!(color_of(&out, "partial"), Some(Color::AnsiValue(14)));
    p.append(br#" tail\nmore\n```\n`inline`""#).unwrap();
    p.finish().unwrap();
    let out = p.drain();
    assert_eq!(color_of(&out, "more"), Some(Color::AnsiValue(14)));
    assert_eq!(color_of(&out, "inline"), Some(Color::AnsiValue(11)));
}

#[test]
fn generic_json_strings_and_schema_titles_remain_literal() {
    let mut decoder = mrc_presentation::json::Decoder::new(options());
    let mut out = Content::default();
    decoder
        .append(&mut out, br#"{"text":"`literal`\n```rs\ncode\n```"}"#)
        .unwrap();
    decoder.finish(&mut out).unwrap();
    assert!(out.plain().contains("`literal`"));
    assert!(out.plain().contains("```rs"));
    assert_eq!(color_of(&out, "literal"), Some(Color::AnsiValue(7)));
    let mut schema = OrderedTranscript::with_options(
        json!({"properties":{
            "text":{"title":"**Literal title**","type":"string"}
        }}),
        options(),
    );
    schema.append(br#"{"text":"`code`"}"#).unwrap();
    schema.finish().unwrap();
    let out = schema.drain();
    assert!(out.plain().contains("**Literal title**"));
    assert_eq!(color_of(&out, "code"), Some(Color::AnsiValue(11)));
}
