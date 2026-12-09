//! Personal presentation files end here. Rendering receives typed values only.
use ::presentation::{
    Options,
    model::{Origin, Purpose, Role},
    style::{Attribute, Color, Style},
    theme::Rule,
};
use serde::Deserialize;
use std::path::Path;

/// The caller owns reporting; preserve the original decoder or filesystem error.
#[derive(Debug)]
pub struct Error {pub path:Option<std::path::PathBuf>,source:Box<dyn std::error::Error+Send+Sync>}
#[derive(Debug)]struct Validation(String);
impl std::fmt::Display for Validation{fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{f.write_str(&self.0)}}
impl std::error::Error for Validation{}
impl Error {
 pub fn native(path:Option<&Path>,source:impl std::error::Error+Send+Sync+'static)->Self{Self{path:path.map(Path::to_path_buf),source:Box::new(source)}}
 pub fn validation(path:Option<&Path>,message:String)->Self{Self::native(path,Validation(message))}
}
impl std::fmt::Display for Error{fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{if let Some(path)=&self.path{write!(f,"{}: ",path.display())?;}self.source.fmt(f)}}
impl std::error::Error for Error{fn source(&self)->Option<&(dyn std::error::Error+'static)>{Some(self.source.as_ref())}}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Formatting {
    heading_marker: Option<String>,
    list_marker: Option<String>,
    section_gap: Option<usize>,
    indent_width: Option<usize>,
    quote_marker: Option<String>,
    rule_marker: Option<String>,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Theme {
    heading: StylePatch,
    pending_heading: StylePatch,
    rules: Vec<ThemeRule>,
}
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct StylePatch {
    foreground: Option<ColorValue>,
    background: Option<ColorValue>,
    attributes: Option<Vec<String>>,
    bold: Option<bool>,
    dim: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    blink: Option<bool>,
    reverse: Option<bool>,
    conceal: Option<bool>,
    strikethrough: Option<bool>,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum ColorValue {
    Index(u8),
    Name(String),
}
impl ColorValue {
    fn color(&self) -> Result<Color, String> {
        let name = match self {
            Self::Index(n) => return Ok(Color::AnsiValue(*n)),
            Self::Name(s) => s,
        };
        let index = match name.as_str() {
            "default" => return Ok(Color::Reset),
            "black" => 0,
            "red" => 1,
            "green" => 2,
            "yellow" => 3,
            "blue" => 4,
            "magenta" => 5,
            "cyan" => 6,
            "white" => 7,
            "gray" => 8,
            "bright_red" => 9,
            "bright_green" => 10,
            "bright_yellow" => 11,
            "bright_blue" => 12,
            "bright_magenta" => 13,
            "bright_cyan" => 14,
            "bright_white" => 15,
            _ if name.len() == 7
                && name.starts_with('#')
                && name[1..].bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                let rgb = u32::from_str_radix(&name[1..], 16).map_err(|_| "invalid RGB color")?;
                return Ok(Color::Rgb {
                    r: (rgb >> 16) as u8,
                    g: (rgb >> 8) as u8,
                    b: rgb as u8,
                });
            }
            _ => {
                return Err(format!(
                    "unknown color: {name}; expected a color name, 0–255, or '#rrggbb'"
                ));
            }
        };
        Ok(Color::AnsiValue(index))
    }
}
impl StylePatch {
    fn apply(&self, mut style: Style) -> Result<Style, String> {
        if let Some(color) = &self.foreground {
            style.foreground_color = Some(color.color()?);
        }
        if let Some(color) = &self.background {
            style.background_color = Some(color.color()?);
        }
        if let Some(attributes) = &self.attributes {
            style.attributes = Default::default();
            for attribute in attributes {
                style.attributes.set(match attribute.as_str() {
                    "bold" => Attribute::Bold,
                    "dim" => Attribute::Dim,
                    "italic" => Attribute::Italic,
                    "underline" => Attribute::Underlined,
                    "reverse" => Attribute::Reverse,
                    "strike" | "strikethrough" => Attribute::CrossedOut,
                    "blink" => Attribute::Blink,
                    "conceal" => Attribute::Conceal,
                    _ => return Err(format!("unknown attribute: {attribute}")),
                });
            }
        }
        for (value, attribute) in [
            (self.bold, Attribute::Bold),
            (self.dim, Attribute::Dim),
            (self.italic, Attribute::Italic),
            (self.underline, Attribute::Underlined),
            (self.blink, Attribute::Blink),
            (self.reverse, Attribute::Reverse),
            (self.conceal, Attribute::Conceal),
            (self.strikethrough, Attribute::CrossedOut),
        ] {
            if let Some(enabled) = value {
                if enabled {
                    style.attributes.set(attribute);
                } else {
                    style.attributes.unset(attribute);
                }
            }
        }
        Ok(style)
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeRule {
    origin: Option<String>,
    purpose: Option<String>,
    role: Option<String>,
    ready: Option<bool>,
    style: StylePatch,
}
fn select<T: Copy>(
    value: Option<&str>,
    choices: &[(&str, T)],
    label: &str,
) -> Result<Option<T>, String> {
    value
        .map(|value| {
            choices
                .iter()
                .find(|(name, _)| *name == value)
                .map(|(_, v)| *v)
                .ok_or_else(|| format!("unknown {label}: {value}"))
        })
        .transpose()
}
impl ThemeRule {
    fn compile(&self) -> Result<Rule, String> {
        Ok(Rule {
            origin: select(
                self.origin.as_deref(),
                &[
                    ("user", Origin::User),
                    ("assistant", Origin::Assistant),
                    ("command", Origin::Command),
                    ("system", Origin::System),
                ],
                "origin",
            )?,
            purpose: select(
                self.purpose.as_deref(),
                &[
                    ("input", Purpose::Input),
                    ("message", Purpose::Message),
                    ("answer", Purpose::Answer),
                    ("reasoning", Purpose::Reasoning),
                    ("commentary", Purpose::Commentary),
                    ("model_note", Purpose::ModelNote),
                    ("result", Purpose::Result),
                    ("notice", Purpose::Notice),
                    ("warning", Purpose::Warning),
                    ("error", Purpose::Error),
                    ("status", Purpose::Status),
                    ("confirmation", Purpose::Confirmation),
                    ("success", Purpose::Success),
                    ("progress", Purpose::Progress),
                ],
                "purpose",
            )?,
            role: select(
                self.role.as_deref(),
                &[
                    ("prompt", Role::Prompt),
                    ("completion", Role::Completion),
                    ("body", Role::Body),
                    ("description", Role::Description),
                    ("value", Role::Value),
                    ("unit", Role::Unit),
                    ("separator", Role::Separator),
                    ("metadata", Role::Metadata),
                    ("path", Role::Path),
                    ("heading", Role::Heading),
                    ("marker", Role::Marker),
                    ("label", Role::Label),
                    ("code", Role::Code),
                    ("code_inline", Role::CodeInline),
                    ("code_block", Role::CodeBlock),
                    ("list_marker", Role::ListMarker),
                    ("rule_marker", Role::RuleMarker),
                    ("heading_1", Role::HeadingLevel(1)),
                    ("heading_2", Role::HeadingLevel(2)),
                    ("heading_3", Role::HeadingLevel(3)),
                    ("heading_4", Role::HeadingLevel(4)),
                    ("heading_5", Role::HeadingLevel(5)),
                    ("heading_6", Role::HeadingLevel(6)),
                    ("quote", Role::Quote),
                    ("link", Role::Link),
                    ("emphasis", Role::Emphasis),
                    ("strong", Role::Strong),
                    ("strike", Role::Strike),
                ],
                "role",
            )?,
            ready: self.ready,
            style: self.style.apply(Style::default())?,
        })
    }
}

fn bundled_theme(source: &str, name: &str) -> Options {
    let empty = ::presentation::theme::Theme { use_default_roles: false, heading: Style::default(),
        pending_heading: Style::default(), rules: Vec::new() };
    Options { theme: parse_theme(source, empty).expect(name), ..Options::default() }
}

// Built-in palettes are implementation constants. Only personal overrides are files.
const TOKYO_NIGHTS: &str = r##"# Tokyo Night — semantic foreground colors; terminal background stays unchanged.
# More-specific rules follow general rules. Pending/empty headings stay gray.
heading:
  foreground: '#7aa2f7'
  attributes: [bold]
pending_heading:
  foreground: '#565f89'
  attributes: [bold]

rules:
  - role: body
    style:
      foreground: '#c0caf5'
  - role: label
    style:
      foreground: '#bb9af7'
  - role: marker
    style:
      foreground: '#7aa2f7'
  - role: strong
    style:
      foreground: '#c0caf5'
      attributes: [bold]
  - role: emphasis
    style:
      foreground: '#bb9af7'
      attributes: [italic]
  - role: strike
    style:
      foreground: '#9aa5ce'
      attributes: [strike]
  - role: code
    style:
      foreground: '#9ece6a'
  - role: quote
    style:
      foreground: '#9aa5ce'
  - role: link
    style:
      foreground: '#7dcfff'
      attributes: [underline]

  # Message context changes body/label colors, not Markdown semantics.
  - origin: user
    role: body
    style:
      foreground: '#7dcfff'
  - origin: user
    role: label
    style:
      foreground: '#7dcfff'
      attributes: [bold]
  - origin: assistant
    role: label
    style:
      foreground: '#bb9af7'
      attributes: [bold]
  - origin: assistant
    purpose: reasoning
    role: body
    style:
      foreground: '#9aa5ce'
  - origin: assistant
    purpose: commentary
    role: body
    style:
      foreground: '#9aa5ce'
  - origin: assistant
    purpose: commentary
    role: heading
    ready: true
    style:
      foreground: '#bb9af7'

  - purpose: status
    role: body
    style:
      foreground: '#c0caf5'
  - purpose: notice
    role: body
    style:
      foreground: '#7aa2f7'
  - origin: assistant
    purpose: reasoning
    role: label
    style:
      foreground: '#bb9af7'
      bold: true
  - origin: system
    purpose: status
    role: label
    style:
      foreground: '#7aa2f7'

  # Successful run completion, separate from muted routine status.
  - origin: system
    purpose: success
    style:
      foreground: 10

  # Warnings (including retries and handled operation rejections) use orange
  # across labels and diagnostic fields, never the generic purple label.
  - origin: system
    purpose: warning
    style:
      foreground: '#ff9e64'
      bold: false
      dim: false

  # Readable, soft Tokyo Night colors for append-only runtime facts.
  - origin: system
    purpose: status
    style:
      foreground: '#a9b1d6'
      bold: false
      dim: false
  - origin: system
    purpose: status
    role: label
    style:
      foreground: '#89a1c7'
      bold: false
      dim: false
  - origin: system
    purpose: status
    role: description
    style:
      foreground: '#a9b1d6'
      bold: false
      dim: false
  - origin: system
    purpose: status
    role: value
    style:
      foreground: '#86b9b0'
      bold: false
      dim: false
  - origin: system
    purpose: status
    role: unit
    style:
      foreground: '#9aabd0'
      bold: false
      dim: false
  - origin: system
    purpose: status
    role: metadata
    style:
      foreground: '#929bb8'
      bold: false
      dim: false
  - origin: system
    purpose: status
    role: separator
    style:
      foreground: '#7986a5'
      bold: false
      dim: false

  # Paths stand apart from numeric values, in answers and runtime diagnostics.
  - role: path
    style:
      foreground: '#e0af68'
      bold: false
      dim: false

  # Severity applies to whole diagnostics, including otherwise amber paths.
  - {origin: system, purpose: result, style: {foreground: 11}}
  - {purpose: warning, style: {foreground: '#ff9e64'}}
  - {purpose: error, style: {foreground: '#f7768e'}}

  # Keep the newer draft/received distinction while restoring the original palette.
  - {origin: user, purpose: input, role: body, style: {foreground: default}}
  - {origin: user, purpose: message, role: body, style: {foreground: '#7dcfff', bold: false, dim: false}}
  - {origin: user, purpose: message, role: label, style: {foreground: '#7dcfff', bold: true, dim: false}}

  - {origin: assistant, purpose: model_note, role: label, style: {foreground: '#7dcfff', bold: true}}
  - {origin: assistant, purpose: model_note, role: body, style: {foreground: '#b9efff'}}
"##;

const TOKYO_NIGHTS_BRIGHT: &str = r##"# Tokyo Nights: cool ink, neon blue, violet, and sea-green accents.
# Embedded at compile time. Leave the terminal canvas and typing foreground alone.
heading: {foreground: '#7aa2f7', bold: true}
pending_heading: {foreground: '#737aa2', italic: true}
rules:
  - {role: body, style: {foreground: '#c0caf5'}}
  - {role: marker, style: {foreground: '#7aa2f7'}}
  - {role: metadata, style: {foreground: '#9aa5ce'}}
  - {role: label, style: {foreground: '#bb9af7', bold: true}}
  - {role: value, style: {foreground: '#ff9e64'}}
  - {role: unit, style: {foreground: '#9aa5ce'}}
  - {role: separator, style: {foreground: '#737aa2'}}
  - {role: path, style: {foreground: '#7dcfff'}}
  - {role: code, style: {foreground: '#9ece6a'}}
  - {role: quote, style: {foreground: '#9aa5ce', italic: true}}
  - {role: link, style: {foreground: '#7dcfff', underline: true}}
  - {role: emphasis, style: {foreground: '#bb9af7', italic: true}}
  - {role: strong, style: {foreground: '#c0caf5', bold: true}}
  - {role: strike, style: {foreground: '#9aa5ce', strikethrough: true}}
  - {origin: user, purpose: input, role: body, style: {foreground: default}}
  - {origin: user, purpose: message, style: {foreground: '#7dcfff'}}
  - {purpose: commentary, role: body, style: {foreground: '#7dcfff', italic: true}}
  - {purpose: reasoning, role: body, style: {foreground: '#bb9af7'}}
  - {purpose: success, style: {foreground: '#9ece6a'}}
  - {purpose: confirmation, role: label, style: {foreground: '#73daca', bold: true}}
  - {purpose: progress, role: label, style: {foreground: '#7aa2f7', bold: true}}
  - {purpose: error, style: {foreground: '#f7768e'}}
  - {purpose: warning, style: {foreground: '#ff9e64'}}
  - {origin: system, purpose: result, style: {foreground: '#e0af68'}}
  - {purpose: error, role: label, style: {foreground: '#f7768e', background: '#321923', bold: true}}
  - {purpose: warning, role: label, style: {foreground: '#ff9e64', bold: true}}
  - {role: prompt, style: {foreground: '#e0af68', bold: true}}
  - {role: completion, style: {foreground: '#1a1b26', background: '#7aa2f7'}}

  - {origin: assistant, purpose: model_note, role: label, style: {foreground: '#73daca', bold: true}}
  - {origin: assistant, purpose: model_note, role: body, style: {foreground: '#aaffeb'}}
"##;

const CHERRY_BLOSSOM: &str = r##"# Warm paper, flowering branches, tea leaves, and plum ink.
heading: {foreground: '#ffb1ce', background: '#532440', bold: true}
pending_heading: {foreground: '#d6afbc', italic: true}
rules:
  - {role: body, style: {foreground: '#ffe8de'}}
  - {role: marker, style: {foreground: '#c58399'}}
  - {role: metadata, style: {foreground: '#c8acb2'}}
  - {role: label, style: {foreground: '#ffb1ce', bold: true}}
  - {role: value, style: {foreground: '#ffd4a4'}}
  - {role: unit, style: {foreground: '#ccb6a8'}}
  - {role: separator, style: {foreground: '#a37487'}}
  - {role: path, style: {foreground: '#c7dd9d'}}
  - {role: code, style: {foreground: '#d4e7ad', background: '#29352b'}}
  - {role: quote, style: {foreground: '#e2b7c6', italic: true}}
  - {role: link, style: {foreground: '#ffcf95', underline: true}}
  - {role: emphasis, style: {foreground: '#f5bcda', italic: true}}
  - {role: strong, style: {foreground: '#fff0dc', bold: true}}
  - {role: strike, style: {foreground: '#c0a6a8', strikethrough: true}}
  - {origin: user, purpose: input, role: body, style: {foreground: '#ffd4dc'}}
  - {origin: user, purpose: message, style: {foreground: '#7dcfff'}}
  - {purpose: commentary, role: body, style: {foreground: '#dfbacd', italic: true}}
  - {purpose: reasoning, role: body, style: {foreground: '#dbb9d8'}}
  - {purpose: success, style: {foreground: '#d7efa8', background: '#334529'}}
  - {purpose: confirmation, role: label, style: {foreground: '#daefa6', bold: true}}
  - {purpose: progress, role: label, style: {foreground: '#ffdbb9', background: '#683745'}}
  - {purpose: error, style: {foreground: '#f7768e'}}
  - {purpose: warning, style: {foreground: '#ffe2a9'}}
  - {origin: system, purpose: result, style: {foreground: '#ffe2a9'}}
  - {purpose: error, role: label, style: {foreground: '#f7768e', background: '#321923', bold: true}}
  - {purpose: warning, role: label, style: {foreground: '#ffe2a9', background: '#6e4930'}}
  - {role: prompt, style: {foreground: '#ffe3eb', background: '#773652', bold: true}}
  - {role: completion, style: {foreground: '#3a2633', background: '#f0acc3'}}

  - {origin: assistant, purpose: model_note, role: label, style: {foreground: '#ffd4e5', background: '#683745', bold: true}}
  - {origin: assistant, purpose: model_note, role: body, style: {foreground: '#ffe6f0'}}
"##;

const SILVER_ASH: &str = r##"# Silver Ash. Neutral text and white highlights; cyan received user messages.
heading: {foreground: '#000000', background: '#ffffff', bold: true}
pending_heading: {foreground: '#a8a8a8'}
rules:
  - {role: body, style: {foreground: '#dddddd'}}
  - {role: description, style: {foreground: '#c4c4c4'}}
  - {role: metadata, style: {foreground: '#a4a4a4'}}
  - {role: marker, style: {foreground: '#a8a8a8'}}
  - {role: separator, style: {foreground: '#969696'}}
  - {role: label, style: {foreground: '#d8d8d8', bold: true}}
  - {role: value, style: {foreground: '#f0f0f0'}}
  - {role: unit, style: {foreground: '#b0b0b0'}}
  - {role: code, style: {foreground: '#eeeeee'}}
  - {role: path, style: {foreground: '#d6d6d6'}}
  - {role: link, style: {foreground: '#eeeeee', underline: true}}
  - {role: quote, style: {foreground: '#bdbdbd', italic: true}}
  - {role: emphasis, style: {foreground: '#e8e8e8', italic: true}}
  - {role: strong, style: {foreground: '#ffffff', bold: true}}
  - {role: strike, style: {foreground: '#aaaaaa', strikethrough: true}}
  - {origin: user, purpose: input, role: body, style: {foreground: '#f4f4f4'}}
  - {origin: user, purpose: message, style: {foreground: '#7dcfff'}}
  - {purpose: commentary, role: body, style: {foreground: '#c6c6c6'}}
  - {purpose: reasoning, role: body, style: {foreground: '#ababab'}}
  - {purpose: success, role: label, style: {foreground: '#eeeeee', bold: true}}
  - {purpose: warning, style: {foreground: '#ffffff'}}
  - {origin: system, purpose: result, style: {foreground: '#ffffff'}}
  - {purpose: warning, role: label, style: {foreground: '#000000', background: '#ffffff', underline: true}}
  - {purpose: error, style: {foreground: '#f7768e'}}
  - {purpose: error, role: label, style: {foreground: '#f7768e', background: '#321923', bold: true}}
  - {role: prompt, style: {foreground: '#ffffff', bold: true}}
  - {role: completion, style: {foreground: '#000000', background: '#ffffff'}}

  - {origin: assistant, purpose: model_note, role: label, style: {foreground: '#000000', background: '#ffffff', bold: true}}
  - {origin: assistant, purpose: model_note, role: body, style: {foreground: '#ffffff'}}
"##;

const WITCH_HAZEL: &str = r##"# Winter bark, lichen and ribbons of yellow on charcoal.
heading: {foreground: '#f2cc50', background: '#151813', bold: true}
pending_heading: {foreground: '#a8b394', background: '#151813'}
rules:
  - {role: body, style: {foreground: '#eee9d9'}}
  - {role: description, style: {foreground: '#cecdbb'}}
  - {role: metadata, style: {foreground: '#a8b394'}}
  - {role: marker, style: {foreground: '#a29b78'}}
  - {role: separator, style: {foreground: '#979a85'}}
  - {role: label, style: {foreground: '#ced8b5', bold: true}}
  - {role: value, style: {foreground: '#f5e6b5'}}
  - {role: unit, style: {foreground: '#b5bd9c'}}
  - {role: code, style: {foreground: '#e5dcc5', background: '#292b23'}}
  - {role: path, style: {foreground: '#bbd6b2'}}
  - {role: link, style: {foreground: '#c4dbc7', underline: true}}
  - {role: quote, style: {foreground: '#bfc7ac', italic: true}}
  - {role: emphasis, style: {foreground: '#e7deb3', italic: true}}
  - {role: strong, style: {foreground: '#fff7dd', bold: true}}
  - {role: strike, style: {foreground: '#b3b19d', strikethrough: true}}
  - {origin: user, purpose: input, role: body, style: {foreground: '#f2e2a9'}}
  - {origin: user, purpose: message, style: {foreground: '#7dcfff'}}
  - {purpose: commentary, role: body, style: {foreground: '#bfcaaf'}}
  - {purpose: reasoning, role: body, style: {foreground: '#b6b9a7'}}
  - {purpose: success, role: label, style: {foreground: '#b3d596', bold: true}}
  - {purpose: warning, role: label, style: {foreground: '#ffbf6b', bold: true}}
  - {purpose: warning, style: {foreground: '#ffbf6b'}}
  - {origin: system, purpose: result, style: {foreground: '#ffbf6b'}}
  - {purpose: error, style: {foreground: '#f7768e'}}
  - {purpose: error, role: label, style: {foreground: '#f7768e', background: '#321923', bold: true}}
  - {role: prompt, style: {foreground: '#ffdc54', bold: true}}
  - {role: completion, style: {foreground: '#182018', background: '#c8d6aa'}}

  - {origin: assistant, purpose: model_note, role: label, style: {foreground: '#ffdc54', bold: true}}
  - {origin: assistant, purpose: model_note, role: body, style: {foreground: '#fff1ad'}}
"##;

pub fn tokyo_nights() -> Options {
    // The recovered original was an overlay on ordinary presentation defaults.
    let mut options = Options::default();
    options.theme = parse_theme(TOKYO_NIGHTS, options.theme)
        .expect("bundled Tokyo Nights theme");
    options
}

pub fn tokyo_nights_bright() -> Options {
    bundled_theme(TOKYO_NIGHTS_BRIGHT, "bundled Tokyo Nights Bright theme")
}

pub fn cherry_blossom() -> Options {
    bundled_theme(CHERRY_BLOSSOM, "bundled Cherry Blossom theme")
}

pub fn silver_ash() -> Options {
    bundled_theme(SILVER_ASH, "bundled Silver Ash theme")
}

pub fn witch_hazel() -> Options {
    bundled_theme(WITCH_HAZEL, "bundled Witch Hazel theme")
}

pub fn load(dir: &Path) -> Result<Options, Error> {
    load_with_base(dir, Options::default())
}

pub fn load_with_base(dir: &Path, mut options: Options) -> Result<Options, Error> {
    let path = dir.join("formatting.yaml");
    let formatting: Formatting = read(&path)?;
    let apply = || -> Result<_, String> {
        for marker in [
            &formatting.heading_marker,
            &formatting.list_marker,
            &formatting.quote_marker,
            &formatting.rule_marker,
        ]
        .into_iter()
        .flatten()
        {
            if marker.chars().any(char::is_control) || marker.chars().count() > 16 {
                return Err(
                    "markers must be at most 16 characters, without control characters".into(),
                );
            }
        }
        if formatting.section_gap.is_some_and(|gap| gap > 16) {
            return Err("section_gap must be between 0 and 16".into());
        }
        if formatting.indent_width.is_some_and(|width| width > 16) {
            return Err("indent_width must be between 0 and 16".into());
        }
        Ok(())
    };
    apply().map_err(|error| Error::validation(Some(&path),error))?;
    if let Some(marker) = formatting.heading_marker {
        options.format.heading_marker = marker;
    }
    if let Some(marker) = formatting.list_marker {
        options.format.list_marker = marker;
    }
    if let Some(gap) = formatting.section_gap {
        options.format.section_gap = gap;
    }
    if let Some(width) = formatting.indent_width {
        options.format.indent_width = width;
    }
    if let Some(marker) = formatting.quote_marker {
        options.format.quote_marker = marker;
    }
    if let Some(marker) = formatting.rule_marker {
        options.format.rule_marker = marker;
    }
    options.theme = load_theme(&dir.join("theme.yaml"), options.theme)?;
    Ok(options)
}

/// Load user overrides onto an explicitly supplied theme. Missing files are valid.
pub fn load_theme(
    path: &Path,
    base: ::presentation::theme::Theme,
) -> Result<::presentation::theme::Theme, Error> {
    let theme: Theme = read(path)?;
    compile_theme(theme, base).map_err(|error| Error::validation(Some(path),error))
}

/// Decode data-only theme settings without doing path discovery or terminal work.
pub fn parse_theme(
    text: &str,
    base: ::presentation::theme::Theme,
) -> Result<::presentation::theme::Theme, Error> {
    let theme: Theme = serde_yaml::from_str(text).map_err(|error| Error::native(None,error))?;
    compile_theme(theme, base).map_err(|error|Error::validation(None,error))
}

fn compile_theme(
    theme: Theme,
    mut base: ::presentation::theme::Theme,
) -> Result<::presentation::theme::Theme, String> {
    base.heading = theme.heading.apply(base.heading)?;
    base.pending_heading = theme.pending_heading.apply(base.pending_heading)?;
    for rule in theme.rules {
        base.rules.push(rule.compile()?);
    }
    Ok(base)
}

pub fn read<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T, Error> {
    match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Ok(T::default()),
        Ok(text) => serde_yaml::from_str(&text).map_err(|error| Error::native(Some(path),error)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(Error::native(Some(path),error)),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tokyo_nights_retry_marker_uses_the_shared_warning_orange() {
        use presentation::model::Context;
        let theme = tokyo_nights().theme;
        let context = Context { origin: Origin::System, purpose: Purpose::Warning };
        // ProviderWait is printed as an entry label; check body too so future
        // rendering changes cannot bring back the purple/amber split.
        for role in [Role::Label, Role::Body] {
            let style = theme.resolve(context, role, true);
            assert_eq!(style.foreground_color, Some(Color::Rgb {r:0xff,g:0x9e,b:0x64}));
            assert!(!style.attributes.has(Attribute::Dim));
            assert!(!style.attributes.has(Attribute::Bold));
        }
        let finished = Context { origin: Origin::System, purpose: Purpose::Success };
        assert_eq!(theme.resolve(finished, Role::Label, true).foreground_color,
            Some(Color::AnsiValue(10)));
    }

    #[test]
    fn tokyo_nights_restores_soft_runtime_palette_and_keeps_bright_separate() {
        use presentation::model::Context;
        let original = tokyo_nights().theme;
        let bright = tokyo_nights_bright().theme;
        let status = Context { origin: Origin::System, purpose: Purpose::Status };
        for (role, color) in [
            (Role::Body, Color::Rgb { r: 0xa9, g: 0xb1, b: 0xd6 }),
            (Role::Label, Color::Rgb { r: 0x89, g: 0xa1, b: 0xc7 }),
            (Role::Value, Color::Rgb { r: 0x86, g: 0xb9, b: 0xb0 }),
            (Role::Unit, Color::Rgb { r: 0x9a, g: 0xab, b: 0xd0 }),
            (Role::Metadata, Color::Rgb { r: 0x92, g: 0x9b, b: 0xb8 }),
            (Role::Separator, Color::Rgb { r: 0x79, g: 0x86, b: 0xa5 }),
            (Role::Path, Color::Rgb { r: 0xe0, g: 0xaf, b: 0x68 }),
        ] {
            let style = original.resolve(status, role, true);
            assert_eq!(style.foreground_color, Some(color));
            assert!(!style.attributes.has(Attribute::Bold));
            assert!(!style.attributes.has(Attribute::Dim));
        }
        for purpose in [Purpose::Commentary, Purpose::Reasoning] {
            let context = Context { origin: Origin::Assistant, purpose };
            assert_eq!(original.resolve(context, Role::Body, true).foreground_color,
                Some(Color::Rgb { r: 0x9a, g: 0xa5, b: 0xce }));
        }
        assert_eq!(bright.resolve(status, Role::Value, true).foreground_color,
            Some(Color::Rgb { r: 0xff, g: 0x9e, b: 0x64 }));
        assert_eq!(bright.resolve(status, Role::Path, true).foreground_color,
            Some(Color::Rgb { r: 0x7d, g: 0xcf, b: 0xff }));
        assert!(bright.resolve(status, Role::Label, true).attributes.has(Attribute::Bold));
    }

    use super::*;
    #[test]
    fn bundled_palettes_color_every_role_without_the_default_palette() {
        use presentation::model::Context;
        for theme in [tokyo_nights_bright().theme, cherry_blossom().theme, witch_hazel().theme, silver_ash().theme] {
            assert!(!theme.use_default_roles);
            for role in [Role::Prompt, Role::Completion, Role::Body, Role::Description, Role::Value,
                Role::Unit, Role::Separator, Role::Metadata, Role::Path, Role::Heading, Role::Marker,
                Role::Label, Role::Code, Role::CodeInline, Role::CodeBlock, Role::HeadingLevel(2),
                Role::ListMarker, Role::RuleMarker, Role::Quote, Role::Link, Role::Emphasis, Role::Strong, Role::Strike] {
                for ready in [false,true] {
                    assert!(matches!(theme.resolve(Context::default(), role, ready).foreground_color, Some(Color::Rgb { .. })), "{role:?}");
                }
            }
        }
    }

    #[test]
    fn received_user_colors_are_distinct_from_input_in_every_builtin_theme() {
        use presentation::model::Context;
        let input = Context { origin: Origin::User, purpose: Purpose::Input };
        let received = Context { origin: Origin::User, purpose: Purpose::Message };
        let color = Color::Rgb { r: 0x7d, g: 0xcf, b: 0xff };
        for (options, draft) in [
            (Options::default(), None),
            (tokyo_nights(), Some(Color::Reset)),
            (tokyo_nights_bright(), Some(Color::Reset)),
            (silver_ash(), Some(Color::Rgb { r: 0xf4, g: 0xf4, b: 0xf4 })),
            (cherry_blossom(), Some(Color::Rgb { r: 0xff, g: 0xd4, b: 0xdc })),
            (witch_hazel(), Some(Color::Rgb { r: 0xf2, g: 0xe2, b: 0xa9 })),
        ] {
            assert_eq!(options.theme.resolve(input, Role::Body, true).foreground_color, draft);
            for ready in [false, true] {
                for role in [Role::Label, Role::Body] {
                    let style = options.theme.resolve(received, role, ready);
                    assert_eq!(style.foreground_color, Some(color));
                    assert_eq!(style.background_color, None);
                    assert!(!style.attributes.has(Attribute::Dim));
                    assert_eq!(style.attributes.has(Attribute::Bold), role == Role::Label);
                }
            }
        }
    }

    #[test]
    fn theme_rules_configure_input_and_received_text_independently() {
        use presentation::model::Context;
        let theme = parse_theme("rules:\n  - {origin: user, purpose: input, role: body, style: {foreground: '#ffe080'}}\n  - {origin: user, purpose: message, style: {foreground: '#40b0ff'}}\n", silver_ash().theme).unwrap();
        let input = Context { origin: Origin::User, purpose: Purpose::Input };
        let received = Context { origin: Origin::User, purpose: Purpose::Message };
        assert_eq!(theme.resolve(input, Role::Body, true).foreground_color,
            Some(Color::Rgb { r: 0xff, g: 0xe0, b: 0x80 }));
        for role in [Role::Label, Role::Body] {
            assert_eq!(theme.resolve(received, role, true).foreground_color,
                Some(Color::Rgb { r: 0x40, g: 0xb0, b: 0xff }));
        }
    }

    #[test]
    fn bundled_problem_palettes_separate_rejections_from_hard_failures() {
        use presentation::model::Context;
        let red = Color::Rgb {r:0xf7,g:0x76,b:0x8e};
        let white = Color::Rgb {r:0xff,g:0xff,b:0xff};
        for (options, warning) in [
            (tokyo_nights(), Color::Rgb {r:0xff,g:0x9e,b:0x64}),
            (tokyo_nights_bright(), Color::Rgb {r:0xff,g:0x9e,b:0x64}),
            (cherry_blossom(), Color::Rgb {r:0xff,g:0xe2,b:0xa9}),
            (witch_hazel(), Color::Rgb {r:0xff,g:0xbf,b:0x6b}),
            (silver_ash(), white),
        ] {
            for ready in [false,true] {
                for role in [Role::Label,Role::Body,Role::Description,Role::Value,Role::Path,Role::Metadata] {
                    let context = Context {origin:Origin::System,purpose:Purpose::Error};
                    assert_eq!(options.theme.resolve(context,role,ready).foreground_color,Some(red));
                    let context = Context {purpose:Purpose::Warning,..context};
                    let color = options.theme.resolve(context,role,ready).foreground_color;
                    // Silver Ash's inverse warning label is black on white.
                    let expected = if role == Role::Label && warning == white {
                        Color::Rgb {r:0,g:0,b:0}
                    } else {warning};
                    assert_eq!(color,Some(expected));
                    assert_ne!(color,Some(red));
                }
            }
        }
    }

    #[test]
    fn command_results_keep_their_own_palette_in_every_mode() {
        use presentation::model::Context;
        for (options, expected) in [
            (tokyo_nights(), Color::AnsiValue(11)),
            (tokyo_nights_bright(), Color::Rgb {r:0xe0,g:0xaf,b:0x68}),
            (cherry_blossom(), Color::Rgb {r:0xff,g:0xe2,b:0xa9}),
            (witch_hazel(), Color::Rgb {r:0xff,g:0xbf,b:0x6b}),
            (silver_ash(), Color::Rgb {r:0xff,g:0xff,b:0xff}),
            (presentation::Options::default(), Color::AnsiValue(11)),
        ] {
            let context = Context {origin:Origin::System,purpose:Purpose::Result};
            for ready in [false,true] {
                for role in [Role::Label,Role::Body,Role::Description,Role::Value,Role::Unit,Role::Separator,Role::Path] {
                    assert_eq!(options.theme.resolve(context,role,ready).foreground_color,Some(expected));
                }
            }
        }
    }

    #[test]
    fn silver_ash_is_neutral_except_for_received_messages_and_hard_errors() {
        let theme = silver_ash().theme;
        for style in [theme.heading, theme.pending_heading].into_iter()
            .chain(theme.rules.iter()
                .filter(|rule| rule.purpose != Some(Purpose::Error)
                    && !(rule.origin == Some(Origin::User) && rule.purpose == Some(Purpose::Message)))
                .map(|rule| rule.style))
        {
            for color in [style.foreground_color, style.background_color].into_iter().flatten() {
                assert!(matches!(color, Color::Rgb { r, g, b } if r == g && g == b), "{color:?}");
            }
        }
    }

    #[test]
    fn cherry_blossom_composes_with_personal_heading() {
        use ::presentation::model::Context;
        let base = cherry_blossom();
        let status = Context { origin: Origin::System, purpose: Purpose::Status };
        let label = base.theme.resolve(status, Role::Label, true);
        assert_eq!(label.foreground_color, Some(Color::Rgb { r: 255, g: 177, b: 206 }));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("theme.yaml"), "heading: {foreground: green}").unwrap();
        let styled = load_with_base(dir.path(), base).unwrap();
        assert_eq!(styled.theme.heading.foreground_color, Some(Color::AnsiValue(2)));
        assert_eq!(styled.theme.resolve(status, Role::Label, true).foreground_color, label.foreground_color);
    }

    #[test]
    fn confirmations_allow_context_and_field_overrides_without_changing_status() {
        use presentation::{model::Context, theme::Theme};
        let theme = parse_theme(
            r##"rules:
  - origin: system
    purpose: confirmation
    style: {foreground: '#bb9af7', bold: true, dim: false}
  - origin: system
    purpose: confirmation
    role: value
    style: {foreground: '#7dcfff', bold: false}
"##,
            Theme::default(),
        )
        .unwrap();
        let context = Context {
            origin: Origin::System,
            purpose: Purpose::Confirmation,
        };
        for role in [
            Role::Label,
            Role::Description,
            Role::Separator,
            Role::Metadata,
        ] {
            let style = theme.resolve(context, role, true);
            assert_eq!(
                style.foreground_color,
                Some(Color::Rgb {
                    r: 187,
                    g: 154,
                    b: 247
                })
            );
            assert!(style.attributes.has(Attribute::Bold));
            assert!(!style.attributes.has(Attribute::Dim));
        }
        let value = theme.resolve(context, Role::Value, true);
        assert_eq!(
            value.foreground_color,
            Some(Color::Rgb {
                r: 125,
                g: 207,
                b: 255
            })
        );
        assert!(!value.attributes.has(Attribute::Bold));
        let status = theme.resolve(
            Context {
                purpose: Purpose::Status,
                ..context
            },
            Role::Description,
            true,
        );
        assert_eq!(status.foreground_color, Some(Color::AnsiValue(8)));
        assert!(!status.attributes.has(Attribute::Bold));
    }

    #[test]
    fn progress_labels_accept_profile_foreground_and_background_overrides(){
        use presentation::{model::{Context,Origin,Purpose,Role},theme::Theme,style::Color};
        let theme=parse_theme("rules:\n  - origin: system\n    purpose: progress\n    role: label\n    style: {foreground: '#123456', background: '#654321'}\n",Theme::default()).unwrap();
        let style=theme.resolve(Context{origin:Origin::System,purpose:Purpose::Progress},Role::Label,true);
        assert_eq!(style.foreground_color,Some(Color::Rgb{r:18,g:52,b:86}));
        assert_eq!(style.background_color,Some(Color::Rgb{r:101,g:67,b:33}));
    }
    #[test]
    fn status_fields_inherit_body_and_allow_independent_user_overrides() {
        use presentation::{
            model::{Context, Origin, Purpose, Role},
            style::Color,
            theme::Theme,
        };
        let theme = parse_theme(
            r##"rules:
  - origin: system
    purpose: status
    role: body
    style: {foreground: '#a9b1d6'}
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
    role: separator
    style: {foreground: '#7986a5'}
"##,
            Theme::default(),
        )
        .unwrap();
        let ctx = Context {
            origin: Origin::System,
            purpose: Purpose::Status,
        };
        for (role, color) in [
            (
                Role::Description,
                Color::Rgb {
                    r: 169,
                    g: 177,
                    b: 214,
                },
            ),
            (
                Role::Value,
                Color::Rgb {
                    r: 134,
                    g: 185,
                    b: 176,
                },
            ),
            (
                Role::Unit,
                Color::Rgb {
                    r: 154,
                    g: 171,
                    b: 208,
                },
            ),
            (
                Role::Separator,
                Color::Rgb {
                    r: 121,
                    g: 134,
                    b: 165,
                },
            ),
        ] {
            assert_eq!(theme.resolve(ctx, role, true).foreground_color, Some(color));
        }
        let plain = Theme::default();
        for role in [Role::Description, Role::Value, Role::Unit, Role::Separator] {
            assert_eq!(
                plain.resolve(ctx, role, true),
                plain.resolve(ctx, Role::Body, true)
            );
        }
    }
    #[test]
    fn path_theme_is_independent_of_values_in_messages_and_diagnostics() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("theme.yaml"),
            r##"
rules:
  - purpose: status
    style:
      foreground: '#a9b1d6'
  - role: value
    style:
      foreground: '#86b9b0'
  - role: path
    style:
      foreground: '#e0af68'
"##,
        )
        .unwrap();
        let options = load(dir.path()).unwrap();
        for purpose in [Purpose::Answer, Purpose::Status, Purpose::Error] {
            let context = presentation::model::Context {
                origin: Origin::System,
                purpose,
            };
            assert_eq!(
                options
                    .theme
                    .resolve(context, Role::Path, true)
                    .foreground_color,
                Some(Color::Rgb {
                    r: 224,
                    g: 175,
                    b: 104
                })
            );
            assert_ne!(
                options
                    .theme
                    .resolve(context, Role::Path, true)
                    .foreground_color,
                options
                    .theme
                    .resolve(context, Role::Value, true)
                    .foreground_color
            );
        }
    }
    #[test]
    fn markdown_theme_roles_load_and_style_ordinary_and_schema_prose() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("theme.yaml"),
            r##"
rules:
  - role: code
    style:
      background: '#24283b'
  - role: code_inline
    style:
      foreground: '#ff9e64'
  - role: code_block
    style:
      foreground: '#73daca'
  - role: heading_2
    style:
      foreground: '#bb9af7'
  - role: list_marker
    style:
      foreground: 10
  - role: rule_marker
    style:
      foreground: 8
"##,
        )
        .unwrap();
        let options = load(dir.path()).unwrap();
        let prose = "## Heading\n`inline`\n```rs\nblock\n```\n";
        let mut ordinary = ::presentation::markdown::Presenter::new(options.clone());
        let mut expected = ordinary.push(prose);
        expected.extend(&ordinary.finish());
        let mut schema = ::presentation::json::schema::OrderedTranscript::with_options(
            serde_json::json!({"type":"string"}),
            options,
        );
        schema
            .append(serde_json::to_string(prose).unwrap().as_bytes())
            .unwrap();
        schema.finish().unwrap();
        let actual = schema.drain();
        assert_eq!(actual, expected);
        let spans: Vec<_> = actual.lines.iter().flatten().collect();
        for (text, color) in [
            ("inline", (255, 158, 100)),
            ("block", (115, 218, 202)),
            ("Heading", (187, 154, 247)),
        ] {
            let span = spans.iter().find(|s| s.text.contains(text)).unwrap();
            assert_eq!(
                span.style.foreground_color,
                Some(Color::Rgb {
                    r: color.0,
                    g: color.1,
                    b: color.2
                })
            );
            if text != "Heading" {
                assert_eq!(
                    span.style.background_color,
                    Some(Color::Rgb {
                        r: 36,
                        g: 40,
                        b: 59
                    })
                );
            }
        }
    }

    #[test]
    fn explicit_default_colors_override_earlier_rules_and_heading_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("theme.yaml"),
            "heading:\n  foreground: default\nrules:\n  - origin: assistant\n    style:\n      foreground: red\n      background: blue\n      bold: true\n  - origin: assistant\n    role: body\n    style:\n      foreground: default\n      background: default\n  - origin: assistant\n    role: body\n    style:\n      italic: true\n",
        ).unwrap();
        let options = load(dir.path()).unwrap();
        assert_eq!(options.theme.heading.foreground_color, Some(Color::Reset));
        let context = ::presentation::model::Context {
            origin: Origin::Assistant,
            purpose: Purpose::Message,
        };
        let body = options.theme.resolve(context, Role::Body, true);
        assert_eq!(body.foreground_color, Some(Color::Reset));
        assert_eq!(body.background_color, Some(Color::Reset));
        assert!(body.attributes.has(Attribute::Bold));
        assert!(body.attributes.has(Attribute::Italic));
        let code = options.theme.resolve(context, Role::Code, true);
        assert_eq!(code.foreground_color, Some(Color::AnsiValue(1)));
        assert_eq!(code.background_color, Some(Color::AnsiValue(4)));
    }

    #[test]
    fn style_patch_applies_attributes_and_clears_inherited_bold() {
        let patch: StylePatch = serde_yaml::from_str("foreground: '#123456'\nbackground: blue\nbold: false\ndim: true\nitalic: true\nunderline: true\nblink: true\nreverse: true\nconceal: true\nstrikethrough: true").unwrap();
        let mut inherited = Style::default();
        inherited.attributes.set(Attribute::Bold);
        let result = inherited.overlay(patch.apply(Style::default()).unwrap());
        assert!(!result.attributes.has(Attribute::Bold));
        assert!(result.background_color.is_some());
        for attribute in [
            Attribute::Dim,
            Attribute::Italic,
            Attribute::Underlined,
            Attribute::Blink,
            Attribute::Reverse,
            Attribute::Conceal,
            Attribute::CrossedOut,
        ] {
            assert!(result.attributes.has(attribute));
        }
    }
    #[test]
    fn markdown_formatting_and_semantic_roles_are_configurable() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("formatting.yaml"),
            "indent_width: 4\nquote_marker: '>'\nrule_marker: '---'\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("theme.yaml"),
            "rules:\n  - origin: assistant\n    role: strike\n    style:\n      foreground: red\n",
        )
        .unwrap();
        let options = load(dir.path()).unwrap();
        assert_eq!(options.format.indent_width, 4);
        assert_eq!(options.format.quote_marker, ">");
        assert_eq!(options.format.rule_marker, "---");
        let mut p = ::presentation::markdown::Presenter::new(options);
        let out = p.push("> ~~gone~~\n");
        assert_eq!(out.plain(), "> gone\n");
        assert!(
            out.lines
                .iter()
                .flatten()
                .any(|s| s.text == "gone" && s.style.foreground_color == Some(Color::AnsiValue(1)))
        );
        std::fs::write(dir.path().join("formatting.yaml"), "indent_width: 999\n").unwrap();
        assert!(load(dir.path()).unwrap_err().to_string().contains("formatting.yaml"));
    }
    #[test]
    fn missing_files_use_defaults_and_overrides_are_independent() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()).unwrap().format.heading_marker, "#");
        std::fs::write(dir.path().join("theme.yaml"), "heading:\n  foreground: '#102030'\nrules:\n  - origin: user\n    role: body\n    style:\n      foreground: green\n").unwrap();
        std::fs::write(
            dir.path().join("formatting.yaml"),
            "heading_marker: '='\nsection_gap: 2\n",
        )
        .unwrap();
        let options = load(dir.path()).unwrap();
        assert_eq!(options.format.heading_marker, "=");
        assert_eq!(options.format.list_marker, "-");
        assert_eq!(
            options.theme.heading.foreground_color,
            Some(Color::Rgb {
                r: 16,
                g: 32,
                b: 48
            })
        );
        assert!(options.theme.heading.attributes.has(Attribute::Bold));
        assert_eq!(
            options
                .theme
                .resolve(
                    ::presentation::model::Context {
                        origin: Origin::User,
                        purpose: Purpose::Message
                    },
                    Role::Body,
                    true
                )
                .foreground_color,
            Some(Color::AnsiValue(2))
        );
    }
    #[test]
    fn invalid_files_identify_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        for input in [
            "unknown: true",
            "heading:\n  foreground: purple-ish",
            "heading:\n  attributes: [unknown_attribute]",
            "rules:\n  - origin: alien\n    style: {}",
            "heading: {}\nheading: {}",
        ] {
            std::fs::write(dir.path().join("theme.yaml"), input).unwrap();
            assert!(
                load(dir.path()).unwrap_err().to_string().contains("theme.yaml"),
                "{input}"
            );
        }
        std::fs::remove_file(dir.path().join("theme.yaml")).unwrap();
        for input in [
            "section_gap: 200",
            "heading_marker: \"\\e[2J\"",
            "unknown: 1",
        ] {
            std::fs::write(dir.path().join("formatting.yaml"), input).unwrap();
            assert!(load(dir.path()).unwrap_err().to_string().contains("formatting.yaml"));
        }
    }
}
