//! Incremental, append-safe Markdown profile. Physical lines are interpretation
//! boundaries: inline syntax does not reach backwards into committed output.
//! Ordinary prefixes stream immediately; ambiguous syntax waits for newline or
//! finish. Fences are message-local. Parsing never depends on append boundaries.
use crate::model::Role;
use crate::model::{Inline, MarkdownLine};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// Bound a single ambiguous line. Oversized lines are emitted literally, with
/// an explicit deterministic cutoff, not retained/reparsed without a bound.
pub const MAX_PENDING_LINE: usize = 64 * 1024;

#[derive(Default, Clone)]
pub struct Markdown {
    line: String,
    emitted: usize,
    ambiguous: bool,
    literal: bool,
    fence: Option<(char, usize)>,
}

pub enum Update {
    Text(Inline),
    Line {
        line: MarkdownLine,
        skip: usize,
        newline: bool,
    },
}
impl Markdown {
    pub fn push(&mut self, text: &str) -> Vec<Update> {
        let mut output = Vec::new();
        let mut plain = String::new();
        for c in text.chars() {
            if c == '\n' {
                flush_text(&mut output, &mut plain, self.fence.is_some());
                self.end_line(&mut output, true);
                continue;
            }
            if self.literal {
                plain.push(c);
                continue;
            }
            let first = self.line.is_empty();
            if first && (self.fence.is_some() || block_candidate(c)) {
                self.ambiguous = true;
            }
            if "*_`[<~\\&".contains(c) {
                self.ambiguous = true;
            }
            self.line.push(c);
            if !self.ambiguous {
                plain.push(c);
                self.emitted += c.len_utf8();
            }
            if self.line.len() >= MAX_PENDING_LINE {
                flush_text(&mut output, &mut plain, self.fence.is_some());
                let rest = self.line[self.emitted..].to_string();
                if !rest.is_empty() {
                    output.push(Update::Text(inline(rest, self.fence.is_some())));
                }
                self.line.clear();
                self.emitted = 0;
                self.literal = true;
            }
        }
        flush_text(&mut output, &mut plain, self.fence.is_some());
        output
    }
    /// Commit the visible tail before another entry is printed, without ending
    /// the logical message or its fence. An unfinished physical line becomes a
    /// literal continuation until its newline: committed text cannot be restyled.
    pub fn suspend(&mut self) -> Vec<Update> {
        let mut output = Vec::new();
        if !self.line.is_empty() || self.literal {
            self.end_line(&mut output, false);
            self.literal = true;
        }
        output
    }
    /// Flush a completed message. Calling finish twice is safe.
    pub fn finish(&mut self) -> Vec<Update> {
        let mut output = Vec::new();
        if !self.line.is_empty() || self.literal {
            self.end_line(&mut output, false);
        }
        self.fence = None;
        output
    }
    fn end_line(&mut self, output: &mut Vec<Update>, newline: bool) {
        let source = std::mem::take(&mut self.line);
        let skip = std::mem::take(&mut self.emitted);
        self.ambiguous = false;
        if std::mem::take(&mut self.literal) {
            output.push(Update::Line {
                line: MarkdownLine::default(),
                skip: 0,
                newline,
            });
            return;
        }
        let marker = fence_marker(&source);
        if let Some((character, count)) = self.fence {
            if marker
                .is_some_and(|(c, n, tail)| c == character && n >= count && tail.trim().is_empty())
            {
                self.fence = None;
            } else {
                output.push(Update::Line {
                    line: MarkdownLine {
                        code: true,
                        spans: vec![inline(source, true)],
                        ..Default::default()
                    },
                    skip,
                    newline,
                });
            }
        } else if let Some((character, count, tail)) =
            marker.filter(|(c, _, tail)| *c != '`' || !tail.contains('`'))
        {
            let _ = tail;
            self.fence = Some((character, count));
        } else {
            output.push(Update::Line {
                line: parse_line(&source),
                skip,
                newline,
            });
        }
    }
}
fn block_candidate(c: char) -> bool {
    c.is_whitespace() || c.is_ascii_digit() || "#-+*>`~=".contains(c)
}
fn inline(text: String, code: bool) -> Inline {
    Inline {
        text,
        roles: vec![if code { Role::CodeBlock } else { Role::Body }],
    }
}
fn flush_text(output: &mut Vec<Update>, text: &mut String, code: bool) {
    if !text.is_empty() {
        output.push(Update::Text(inline(std::mem::take(text), code)));
    }
}
fn fence_marker(line: &str) -> Option<(char, usize, &str)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let c = trimmed.chars().next()?;
    if c != '`' && c != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|x| *x == c).count();
    (count >= 3).then_some((c, count, &trimmed[count..]))
}
/// A mature parser supplies inline grammar and decoding; this adapter chooses
/// the documented streaming profile and produces semantic data only.
fn parse_line(source: &str) -> MarkdownLine {
    let mut line = MarkdownLine::default();
    let mut roles = vec![Role::Body];
    let mut lists = Vec::new();
    for event in Parser::new_ext(source, Options::ENABLE_STRIKETHROUGH) {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                line.heading = Some(level as usize);
                roles.push(Role::heading(level as usize));
            }
            Event::Start(Tag::BlockQuote(_)) => {
                line.quote_depth += 1;
                roles.push(Role::Quote);
            }
            Event::Start(Tag::List(start)) => lists.push(start),
            Event::Start(Tag::Item) => {
                line.list = Some(lists.last().copied().flatten());
                line.indent = lists.len().saturating_sub(1);
            }
            Event::Start(Tag::CodeBlock(_)) => {
                line.code = true;
                roles.push(Role::CodeBlock);
            }
            Event::Start(Tag::Strong) => roles.push(Role::Strong),
            Event::Start(Tag::Emphasis) => roles.push(Role::Emphasis),
            Event::Start(Tag::Strikethrough) => roles.push(Role::Strike),
            Event::Start(Tag::Link { .. }) => roles.push(Role::Link),
            Event::Start(Tag::Image { .. }) => {
                line.spans.push(inline("!".into(), false));
                roles.push(Role::Link);
            }
            Event::End(
                TagEnd::Heading(_)
                | TagEnd::BlockQuote(_)
                | TagEnd::CodeBlock
                | TagEnd::Strong
                | TagEnd::Emphasis
                | TagEnd::Strikethrough
                | TagEnd::Link
                | TagEnd::Image,
            ) => {
                roles.pop();
            }
            Event::End(TagEnd::List(_)) => {
                lists.pop();
            }
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                let mut text = text.into_string();
                // CommonMark supplies a synthetic LF for indented code input.
                if line.code && text.ends_with('\n') {
                    text.pop();
                }
                line.spans.push(Inline {
                    text,
                    roles: roles.clone(),
                });
            }
            Event::Code(text) => {
                let mut code = roles.clone();
                code.push(Role::CodeInline);
                if is_inline_path(&text) {
                    code.push(Role::Path);
                }
                line.spans.push(Inline {
                    text: text.into_string(),
                    roles: code,
                });
            }
            Event::SoftBreak | Event::HardBreak => line.spans.push(inline("\n".into(), false)),
            Event::Rule => line.rule = true,
            _ => {}
        }
    }
    // Do not silently swallow definitions or unsupported standalone constructs.
    if line.spans.is_empty() && !source.is_empty() && !line.rule {
        line.spans.push(inline(source.into(), false));
    }
    line
}

/// Conservative lexical hint, not filesystem discovery. Only whole inline-code
/// spans qualify; prose and code blocks stay untouched. Single-segment slash
/// commands (e.g. /quota), URLs, and command expressions are not path hints.
fn is_inline_path(text: &str) -> bool {
    if text.is_empty()
        || text
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || ":=|&;<>`$\\\"'(){}".contains(c))
    {
        return false;
    }
    if text.starts_with("./") || text.starts_with("../") || text.starts_with("~/") {
        return text.len() > 2;
    }
    let relative = text.strip_prefix('/').unwrap_or(text);
    relative.contains('/') && relative.chars().any(char::is_alphanumeric)
}

/// Orchestrates parser + formatter, retaining no terminal or protocol state.
pub struct Presenter {
    parser: Markdown,
    formatter: crate::format::Formatter,
}
impl Presenter {
    pub fn new(options: crate::Options) -> Self {
        Self {
            parser: Markdown::default(),
            formatter: crate::format::Formatter::new(
                options.context,
                options.format,
                options.theme,
            ),
        }
    }
    pub fn push(&mut self, text: &str) -> crate::content::Content {
        let updates = self.parser.push(text);
        self.render(updates)
    }
    pub fn suspend(&mut self) -> crate::content::Content {
        let updates = self.parser.suspend();
        self.render(updates)
    }
    pub fn finish(&mut self) -> crate::content::Content {
        let updates = self.parser.finish();
        self.render(updates)
    }
    fn render(&mut self, updates: Vec<Update>) -> crate::content::Content {
        let mut output = crate::content::Content::default();
        self.formatter.markdown(&mut output, updates);
        output
    }
}
