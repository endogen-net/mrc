# Presentation configuration

Shared data-only YAML loading for MRC clients. This is the existing CLI
presentation configuration contract, extracted so other clients need not depend on
the CLI or duplicate the parser. It does not render, discover personal paths,
execute actions, or inspect terminal capabilities.

`load(directory)` loads `formatting.yaml` and `theme.yaml` onto ordinary defaults.
`load_theme(path, base)` loads only theme overrides onto an explicit base theme;
`parse_theme(text, base)` handles an embedded palette. Missing/empty files are
valid; malformed data, unknown fields/selectors/colors, and duplicate struct
fields produce errors. Files are loaded at startup by the client and typed
settings are passed to shared presentation.

Theme rules compose in declaration order and use `origin`, `purpose`, `role`,
and `ready` selectors. Styles support named/indexed/RGB foreground/background
colors and attributes. `default` clears an inherited color; false attributes
clear inherited attributes. The literal native roles `metadata` and `path`
complement Markdown's existing roles without reinterpreting paths as links.

## Built-in Tokyo Nights

The built-in palettes are Rust string constants in `src/lib.rs`, parsed by the
same theme parser as personal overrides. They have no separate YAML source or
installed files. The two Tokyo Nights choices are:

- **Tokyo Nights** (`--theme tokyo-nights`), restores the
  recovered original palette: lavender body, blue headings, violet assistant
  labels, muted blue-gray reasoning/commentary, amber paths, and soft contextual
  runtime facts with non-bold labels and teal values. Warning/error diagnostics
  use orange/shared red. `tokyo_nights()` applies its internal palette over ordinary
  presentation defaults, just as the original personal file did; unspecified
  roles retain their original fallback rather than silently taking Bright rules.
- **Tokyo Nights Bright** (`--theme tokyo-nights-bright`, `tokyo_nights_bright()`)
  preserves the newer ordinary palette: cyan paths,
  orange values, stronger violet labels/reasoning and cyan italic commentary.
  Like the other standalone palettes, it defines roles without default-role styling.

Both retain terminal-default white/gray editable input and cyan (`#7DCFFF`)
received `[user]` labels and complete messages. These are the intentional newer
refinements to the recovered original. Neither changes the terminal canvas.
Personal `theme.yaml` overrides remain optional and authoritative, never auto-generated.

## Draft versus received user messages

Editable input and its immediate local submission echo use `origin: user`,
`purpose: input`, `role: body`. Later user transcript entries use `origin: user`,
`purpose: message`, with `label` and `body` roles. These separate contexts keep
typing colours independent of the conspicuous received-message accent; the
change does not introduce any stronger acknowledgement or delivery guarantee.
All modes share the same received-message cyan, so the distinction is consistent
when switching between CLI, Witch and Wizard. The entire local echo (including
its marker) keeps the respective editor's text style, not its decorative prompt
marker colour.

| Theme | Editable input | Received label and full message |
|---|---|---|
| Tokyo Nights (ordinary default) | Terminal default | Cyan `#7DCFFF` |
| Tokyo Nights Bright | Terminal default | Cyan `#7DCFFF` |
| Silver Ash (Witch) | White `#F4F4F4` | Cyan `#7DCFFF` |
| Cherry Blossom (Wizard) | Pale pink `#FFD4DC` | Cyan `#7DCFFF` |
| Witch Hazel (legacy choice) | Pale yellow `#F2E2A9` | Cyan `#7DCFFF` |

The label is bold; the body is regular, without background or dimming. Silver
Ash is otherwise neutral: its coloured user-message accent deliberately marks
the draft-to-transcript transition. Values belong to the default theme and
internal palette constants, not CLI mode branches. Personal overrides can configure
the contexts independently:

```yaml
rules:
  - {origin: user, purpose: input, role: body, style: {foreground: '#FFD4DC'}}
  - {origin: user, purpose: message, style: {foreground: '#91ADFF'}}
```

Older broad `origin: user, role: body` rules still apply to both contexts. Add a
`purpose` selector to retain the distinction. Colour is supplementary; labels
and literal text are unchanged in plain/`NO_COLOR` output.

## Warning and error severity

CLI, Wizard and Witch use the same semantic presentation: owners classify
ordinary unsuccessful operations as warnings and hard MRC failures as errors.
An unsuccessful operation remains unsuccessful; colour does not change its
result, settlement or native evidence. A settled, certain nonzero shell exit
is a command result, not a handled tool rejection or hard MRC error. Shared
CLI progress renders it with the existing system/result purpose: yellow in
Tokyo Nights (including Bright), pale gold in Cherry Blossom, amber in Witch
Hazel and white in Silver Ash. This distinction applies equally in CLI,
Wizard and Witch; no mode-specific colour decisions are made. Unsettled,
cancelled, limited or uncertain execution retains its problem presentation.

The built-in fallback and all bundled themes share hard-error red `#f7768e`.
Tokyo Nights (including Bright) uses warning orange `#ff9e64`; Cherry Blossom
uses pale gold `#ffe2a9`, Witch Hazel uses amber `#ffbf6b`, and Silver Ash keeps
white warnings with an inverse label. Silver Ash's hard errors deliberately
break its otherwise neutral palette. These semantic colours cover diagnostic
fields as well as labels, so a path or numeric role cannot mask severity.

The shared warning purpose also covers retries and degraded optional delivery;
no duplicate per-client severity or theme system is introduced. Personal theme
rules still override bundled rules, and plain/`NO_COLOR` output retains the
same labels and text without colour.

## Runtime status fields

Ordinary append-only progress/execution entries use `label`, `description`,
`value`, `unit`, `separator`, and `metadata` roles. Select `origin: system` and
`purpose: status` to style them without changing Markdown or assistant answers.
`description`, `value`, `unit`, and `separator` inherit broad `body` rules;
later specific rules can override that fallback. No active-row or live-block
configuration is needed.

A soft Tokyo Night palette (append these to the existing `rules:` list):

```yaml
  - origin: system
    purpose: status
    style: {foreground: '#a9b1d6', bold: false, dim: false}
  - origin: system
    purpose: status
    role: label
    style: {foreground: '#89a1c7'}
  - origin: system
    purpose: status
    role: value
    style: {foreground: '#86b9b0'}
  - origin: system
    purpose: status
    role: unit
    style: {foreground: '#9aabd0'}
  - origin: system
    purpose: status
    role: metadata
    style: {foreground: '#929bb8'}
  - origin: system
    purpose: status
    role: separator
    style: {foreground: '#7986a5'}
```

Byte measurements use binary units; large token counts use decimal prefixes
(e.g. `144.7k input tokens`). Stored engine measurements remain exact.

## Engine-confirmed changes

Applied runtime changes (currently reasoning effort) use `origin: system` and
`purpose: confirmation`, separate from routine `status` entries. The default is
bright magenta (ANSI 13), bold, with no background. This denotes application by
the engine, not local submission acceptance. The normal append-only layout,
wrapping and plain-output behavior are unchanged.

For a brighter Tokyo Night–style distinction, add these rules after broader rules
in `theme.yaml`. Existing semantic field roles remain independently configurable:

```yaml
rules:
  - origin: system
    purpose: confirmation
    style:
      foreground: '#bb9af7'
      bold: true
      dim: false
  - origin: system
    purpose: confirmation
    role: value
    style:
      foreground: '#7dcfff'
```

This changes neither routine progress colors nor success/warning/error styles.

Error reporting and retention: [common architecture](../../docs/error-architecture.md).
