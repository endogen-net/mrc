//! Semantic input shared by structured projections and native UI producers.
//! Text is literal; it is never guessed to be Markdown or ANSI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Origin {
    User,
    #[default]
    Assistant,
    Command,
    System,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Purpose {
    /// Editable input and its local echo, not a received conversation message.
    Input,
    #[default]
    Message,
    Answer,
    Reasoning,
    Commentary,
    ModelNote,
    Result,
    Notice,
    Warning,
    Error,
    Status,
    /// An authoritative acknowledgement that a requested change took effect.
    Confirmation,
    Success,
    /// Ongoing work, distinct from ordinary informational status.
    Progress,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Context {
    pub origin: Origin,
    pub purpose: Purpose,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Prompt,
    Completion,
    Body,
    Description,
    Value,
    Unit,
    Separator,
    /// Secondary identifiers and source metadata.
    Metadata,
    /// A literal filesystem path, not a hyperlink.
    Path,
    Heading,
    Marker,
    Label,
    Code,
    CodeInline,
    CodeBlock,
    HeadingLevel(u8),
    ListMarker,
    RuleMarker,
    Quote,
    Link,
    Emphasis,
    Strong,
    Strike,
}
impl Role {
    pub fn heading(level: usize) -> Self {
        Self::HeadingLevel(level.clamp(1, 6) as u8)
    }
    /// Broad semantic roles remain useful for styling whole families.
    pub fn family(self) -> Self {
        match self {
            Self::CodeInline | Self::CodeBlock => Self::Code,
            Self::HeadingLevel(_) => Self::Heading,
            Self::ListMarker | Self::RuleMarker => Self::Marker,
            Self::Description | Self::Value | Self::Unit | Self::Separator => Self::Body,
            role => role,
        }
    }
}
/// Streaming fragments, not terminal operations. The producer owns their order
/// and lifecycle; a formatter retains only derived spacing state between calls.
pub enum Element<'a> {
    Heading {
        level: usize,
        title: &'a str,
        ready: bool,
    },
    Text {
        text: &'a str,
        role: Role,
    },
    ListItem,
    Break,
}

/// Owned semantic inline content, with composable roles rather than ANSI codes.
#[derive(Clone, Debug)]
pub struct Inline {
    pub text: String,
    pub roles: Vec<Role>,
}
/// A physical-line interpretation in the append-safe Markdown profile.
#[derive(Clone, Debug, Default)]
pub struct MarkdownLine {
    pub heading: Option<usize>,
    pub list: Option<Option<u64>>,
    pub indent: usize,
    pub quote_depth: usize,
    pub code: bool,
    pub rule: bool,
    pub spans: Vec<Inline>,
}

/// Host-allocated logical identity; unrelated to labels, traces or layout rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntryId(pub u64);
