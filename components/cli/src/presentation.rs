//! Protocol text boundaries to ordinary, append-only transcript output.
//! The shared presentation library owns JSON parsing/ordering; this adapter selects
//! answer blocks and retains existing labels, commentary and notices.
use crate::text::Part;
use presentation::{content::Content, style::Style, model::{Context,Origin,Purpose,Role}};
use protocol::{
    TraceId,
    interfaces::turn::{TextChannel, TextPhase},
};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct Presentation {
    schema: Option<serde_json::Value>,
    options: presentation::Options,
    documents: HashMap<TraceId, Document>,
    current: Option<TraceId>,
    last_begin: Option<(TraceId, TextChannel)>,
    markdown: HashMap<presentation::model::EntryId, presentation::markdown::Presenter>,
    current_markdown: Option<presentation::model::EntryId>,
}
struct Document {
    presenter: presentation::json::schema::OrderedTranscript,
    failed: bool,
}
impl Presentation {
    fn system_style(&self, purpose: Purpose, role: Role) -> Style {
        self.options.theme.resolve(Context { origin: Origin::System, purpose }, role, true)
    }
    pub fn configure(&mut self, mut options: presentation::Options) {
        options.context = presentation::model::Context {
            origin: presentation::model::Origin::Assistant,
            purpose: presentation::model::Purpose::Answer,
        };
        self.options = options;
    }

    pub fn set_schema(&mut self, schema: Option<serde_json::Value>) -> bool {
        if self.schema==schema {return false;}
        self.schema = schema;
        self.documents.clear();
        self.current = None;
        self.last_begin = None;
        self.markdown.clear();
        self.current_markdown = None;
        true
    }
    pub fn render(&mut self, parts: Vec<Part>) -> Content {
        let mut output = Content::default();
        for part in parts {
            let suppress_label = if let Part::Begin { trace, channel, .. } = &part {
                let adjacent = *channel == TextChannel::ReasoningSummary
                    && self.last_begin == Some((*trace, *channel));
                self.last_begin = Some((*trace, *channel));
                adjacent
            } else {
                if matches!(&part, Part::Notice(_) | Part::Settle(_) | Part::DiscardDraft { .. }) {
                    self.last_begin = None;
                }
                false
            };
            match &part {
                Part::Begin {
                    trace,
                    channel: TextChannel::Answer,
                    phase,
                    label,
                    ..
                } if self.schema.is_some() && *phase != Some(TextPhase::Commentary) => {
                    self.current_markdown = None;
                    // Authoritative reconciliation is a new document, not a
                    // suffix to a provisional answer that differed from it.
                    if matches!(*label, "assistant (final)" | "assistant (partial)")
                        || self
                            .documents
                            .get(trace)
                            .is_some_and(|d| d.presenter.is_complete())
                    {
                        output.extend(&self.finish(*trace));
                    }
                    self.documents.entry(*trace).or_insert_with(|| Document {
                        presenter: presentation::json::schema::OrderedTranscript::with_options(
                            self.schema.clone().unwrap(),
                            self.options.clone(),
                        ).hide_root_field("history_note"),
                        failed: false,
                    });
                    self.current = Some(*trace);
                    let style = self.options.theme.resolve(
                        self.options.context,
                        presentation::model::Role::Label,
                        true,
                    );
                    if !suppress_label {
                        output.extend(&Content::text(&part.plain(), style));
                    }
                }
                Part::Begin {
                    entry,
                    channel,
                    phase,
                    ..
                } => {
                    self.current_markdown = None;
                    self.current = None;
                    let mut options = self.options.clone();
                    options.context.purpose = match (channel, phase) {
                        (TextChannel::ReasoningSummary, _) => {
                            presentation::model::Purpose::Reasoning
                        }
                        (_, Some(TextPhase::Commentary)) => {
                            presentation::model::Purpose::Commentary
                        }
                        _ => presentation::model::Purpose::Answer,
                    };
                    let style = options.theme.resolve(
                        options.context,
                        presentation::model::Role::Label,
                        true,
                    );
                    if !suppress_label {
                        output.extend(&Content::text(&part.plain(), style));
                    }
                    self.markdown
                        .entry(*entry)
                        .or_insert_with(|| presentation::markdown::Presenter::new(options));
                    self.current_markdown = Some(*entry);
                }
                Part::Resume { entry, trace } => {
                    // Resume the same parser, including pending JSON escapes,
                    // schema ordering, and Markdown state across other channels.
                    if self.schema.is_some() {
                        self.current = Some(*trace);
                        self.current_markdown = None;
                    } else {
                        self.current = None;
                        self.current_markdown = Some(*entry);
                    }
                }
                Part::Text(text) if self.current.is_some() => {
                    let trace = self.current.unwrap();
                    let document = self.documents.get_mut(&trace).unwrap();
                    if !document.failed {
                        if let Err(error) = document.presenter.append(text.as_bytes()) {
                            document.failed = true;
                            let _ = document.presenter.finish();
                            output.extend(&document.presenter.drain());
                            output.extend(&Content::text(
                                &format!(
                                    "\n[{trace}] structured answer could not be parsed: {error}\n"
                                ),
                                self.system_style(Purpose::Error,Role::Label),
                            ));
                        } else {
                            output.extend(&document.presenter.drain());
                        }
                    }
                }
                Part::End if self.current.is_some() => {
                    let trace = self.current.take().unwrap();
                    output.extend(&self.documents.get_mut(&trace).unwrap().presenter.suspend());
                }
                Part::Text(text) if self.current_markdown.is_some() => {
                    output.extend(
                        &self
                            .markdown
                            .get_mut(&self.current_markdown.unwrap())
                            .unwrap()
                            .push(text),
                    );
                }
                Part::DiscardDraft { trace, .. } => {
                    // A known incomplete document cannot be finalized as JSON.
                    self.documents.remove(trace);
                    if self.current == Some(*trace) {
                        self.current = None;
                    }
                    output.extend(&Content::text(&part.plain(), self.system_style(Purpose::Notice, Role::Body)));
                }
                Part::Settle(entries) => {
                    for entry in entries {
                        if let Some(mut markdown) = self.markdown.remove(entry) {
                            let mut tail = markdown.finish();
                            if !tail.is_empty() && !tail.plain().ends_with('\n') {
                                tail.newline();
                            }
                            output.extend(&tail);
                        }
                    }
                    self.current_markdown = None;
                }
                Part::End => {
                    if let Some(entry) = self.current_markdown.take() {
                        // End is a display boundary, not logical completion.
                        // Drain withheld inline syntax before other channels or
                        // native output can appear; retain message-local fences.
                        output.extend(&self.markdown.get_mut(&entry).unwrap().suspend());
                    }
                    output.extend(&Content::text(&part.plain(), Style::default()));
                }
                _ => output.extend(&Content::text(&part.plain(), self.system_style(Purpose::Notice,Role::Body))),
            }
        }
        output
    }
    pub fn finish(&mut self, trace: TraceId) -> Content {
        let Some(mut document) = self.documents.remove(&trace) else {
            return Content::default();
        };
        let result = document.presenter.finish();
        let mut output = document.presenter.drain();
        if !document.failed
            && let Err(error) = result
        {
            output.extend(&Content::text(
                &format!("\n[{trace}] structured answer could not be parsed: {error}\n"),
                self.system_style(Purpose::Error, Role::Label),
            ));
        }
        if self.current == Some(trace) {
            self.current = None;
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_markdown_flushes_at_display_boundaries_and_keeps_fences() {
        let mut presenter = Presentation::default();
        presenter.set_schema(Some(serde_json::json!({"type":"string"})));
        let trace = "11111111-1111-4111-8111-111111111111".parse().unwrap();
        let begin = || Part::Begin {
            entry: presentation::model::EntryId(1),
            trace,
            channel: TextChannel::Answer,
            phase: Some(TextPhase::FinalAnswer),
            label: "assistant",
        };
        let first = presenter.render(vec![
            begin(),
            Part::Text(r#""```rs\npartial"#.into()),
            Part::End,
        ]);
        assert!(first.plain().contains("partial"));
        let second = presenter.render(vec![
            begin(),
            Part::Text(r#" tail\nmore\n```\n`inline`""#.into()),
            Part::End,
        ]);
        assert!(!second.plain().contains("```"));
        assert!(second.plain().contains("inline"));
        assert!(!second.plain().contains("`inline`"));
        let code = second
            .lines
            .iter()
            .flatten()
            .find(|s| s.text.contains("more"))
            .unwrap();
        assert_eq!(
            code.style.foreground_color,
            Some(presentation::style::Color::AnsiValue(3))
        );
    }

    #[test]
    fn schema_transcript_uses_passed_formatting_without_changing_order() {
        use protocol::interfaces::turn::{TextChannel, TextPhase};
        let mut presenter = Presentation::default();
        let mut options = presentation::Options::default();
        options.format.heading_marker = "=".into();
        presenter.configure(options);
        presenter.set_schema(Some(
            serde_json::from_str(r#"{"properties":{"first":{},"second":{}}}"#).unwrap(),
        ));
        let trace = "11111111-1111-4111-8111-111111111111".parse().unwrap();
        let output = presenter.render(vec![
            Part::Begin {
                entry: presentation::model::EntryId(1),
                trace,
                channel: TextChannel::Answer,
                phase: Some(TextPhase::FinalAnswer),
                label: "assistant",
            },
            Part::Text(r#"{"second":"two","first":"one"}"#.into()),
        ]);
        assert!(output.plain().contains("= First\none\n\n= Second\ntwo"));
        assert!(!output.plain().contains("# First"));
    }
}
