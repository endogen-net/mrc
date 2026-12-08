# Shared presentation

Terminal-independent Rust library used directly by the CLI.
It owns presentation data and transformations, not protocol handling, config-file
loading, terminal ownership, event polling, or ANSI command generation.

## Modules and ownership

- `model`: entry identity/context, semantic roles, elements and Markdown lines.
- `markdown`: append-safe streaming profile using `pulldown-cmark` for line/inline
  grammar; produces semantic updates without styles or terminal effects.
- `json`: incremental parsing, schema projection and append-only schema ordering.
- `format`: markers, indentation and section spacing, retaining layout state
  across input chunks. Consumes semantic data, not protocol events.
- `theme`: semantic style defaults and ordered context/role overrides.
- `style`: portable color/attribute values, without terminal-library types.
- `content`: styled logical lines. `plain()` is an explicit unstyled adapter.

Native UI producers submit typed elements directly. JSON adapters use the same
formatter; they do not manufacture Markdown and parse it again. Schema strings
remain plain text, not implicitly parsed Markdown.

`Options` are host-supplied. The library never reads MRC user files. The CLI owns
`theme.yaml` and `formatting.yaml`. See the
[presentation configuration reference](../presentation-config/README.md).

Wrapping belongs to the destination: ordinary transcript output uses the native
prompt writer. Styles remain separate from text; terminal adapters measure
visible text, sanitize control characters,
and emit trusted color commands with resets. Non-color output uses `plain()`.

## Markdown streaming contract

`markdown::Presenter::push()` returns newly appendable styled `Content`;
`finish()` releases the unfinished tail and closes message-local fence state.
The caller owns message identity and decides when the message actually ends.
Interleaved notices or display interruptions must not finish its parser.

This is a **physical-line-oriented profile**, not whole-document CommonMark:

- Ordinary unambiguous prefixes stream immediately. Once potential syntax is
  encountered, the remainder waits for a newline or message completion.
- ATX headings, unordered/ordered list markers, quote prefixes, thematic rules,
  fenced/indented code, emphasis, strong, strike, inline code, and inline links
  are recognized. Links display their labels with link styling, not clickable
  terminal commands. HTML is literal text, never executed.
- Fenced code state persists across lines and chunks; fence markers themselves
  are omitted. Code content is literal. Layout chooses indentation and colors.
- No backward reinterpretation: setext headings, multiline inline constructs,
  cross-line list hierarchy and reference-link resolution are not implemented.
  Each physical line is interpreted independently except for fenced code.
- After 64 KiB on an unfinished line, the pending remainder is emitted literally;
  that line stays literal until its newline. This bounds ambiguous-line buffering
  and makes the cutoff independent of network chunk boundaries.
- Completed text/styles are invariant under input chunking. Completion flushes
  unmatched syntax as supported by the line parser; it does not invent content.

Other consumers must use the same documented profile rather than silently
granting a different Markdown interpretation.

## Verification

```sh
cargo test --locked
cargo +stable clippy --locked --all-targets -- -D warnings
cargo +stable fmt --check
```

The client owns attachment, transcript order and terminal writes. Presentation formats the typed elements supplied by that client.

### Visible interruptions

Before another channel, notice, or command is printed, the transcript adapter
calls `markdown::Presenter::suspend()`. It commits the pending tail in order but
keeps the logical message and open fence alive. An interrupted physical line is
interpreted at that boundary; any continuation is literal until its next newline.
This is an append-only policy, not logical completion. Ordinary timed output
flushes do not suspend parsing, so network chunk boundaries do not affect it.
Never leave a pending suffix to be drained after unrelated messages at settlement.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).
