//! Append-only projection. Only the schema-order frontier may advance; later
//! values stay in the shared document until predecessors close or are absent.
use super::{Document, Kind};
use crate::{
    content::Content,
    json::{
        JsonError,
        parser::{Event, Parser},
        presentation::Presentation,
    },
};
use serde_json::Value;

#[derive(Default)]
struct Progress {
    opened: bool,
    done: bool,
    bytes: usize,
    child: usize,
}

/// Incremental, styled presentation in schema order. No terminal I/O.
/// `drain` returns only new styled logical output. Call `finish` on completion *or interruption*
/// to release values waiting behind missing fields. An incomplete JSON tail is
/// retained as received, never repaired with invented values or punctuation.
pub struct OrderedTranscript {
    parser: Parser,
    document: Document,
    progress: Vec<Progress>,
    presentation: Presentation,
    settled: bool,
    hidden_root_field: Option<String>,
}
impl OrderedTranscript {
    pub fn hide_root_field(mut self, field: &str) -> Self {
        self.hidden_root_field = Some(field.to_owned());
        self
    }

    pub fn new(schema: Value) -> Self {
        Self::with_options(schema, crate::Options::default())
    }
    pub fn with_options(schema: Value, options: crate::Options) -> Self {
        Self {
            parser: Parser::default(),
            document: Document::new(&schema),
            progress: Vec::new(),
            presentation: Presentation::new(options),
            settled: false,
            hidden_root_field: None,
        }
    }
    pub fn is_complete(&self) -> bool {
        self.document.nodes[0].complete
    }
    pub fn append(&mut self, bytes: &[u8]) -> Result<(), JsonError> {
        self.parser
            .append(bytes, |event| self.document.event(event))
    }
    pub fn finish(&mut self) -> Result<bool, JsonError> {
        self.settled = true;
        self.parser.finish(|event| self.document.event(event))
    }
    /// A visible transcript boundary, not completion of the JSON or current string.
    pub fn suspend(&mut self) -> Content {
        let mut content = self.drain();
        self.presentation.suspend(&mut content);
        content
    }
    pub fn drain(&mut self) -> Content {
        self.progress
            .resize_with(self.document.nodes.len(), Progress::default);
        let has_content = self.document.has_content();
        let mut content = Content::default();
        // Iterative traversal: input nesting must not consume the call stack.
        // The parent cursor stays on an unfinished child between updates.
        let mut work = vec![(0, self.settled, None::<String>)];
        while let Some((id, ancestor_closed, title)) = work.pop() {
            if self.progress[id].done {
                continue;
            }
            let node = &self.document.nodes[id];
            let closed = ancestor_closed || node.complete;
            if !has_content[id] {
                self.progress[id].done = closed;
                if !closed {
                    break;
                }
                continue;
            }
            if !self.progress[id].opened {
                if let Some(title) = node.template.title.as_ref().or(title.as_ref()) {
                    self.presentation
                        .heading_with_completion(&mut content, title, true);
                }
                let event = match node.kind {
                    Kind::Object => Event::ObjectStart,
                    Kind::Array => Event::ArrayStart,
                    Kind::Scalar => Event::ValueStart {
                        is_null: node.is_null,
                        is_string: node.is_string,
                    },
                };
                self.presentation.event(&mut content, event);
                if matches!(node.kind, Kind::Scalar) && node.is_string {
                    self.presentation.markdown_value();
                }
                self.progress[id].opened = true;
            }
            match node.kind {
                Kind::Scalar => {
                    for c in node.text[self.progress[id].bytes..].chars() {
                        self.presentation.event(&mut content, Event::Text(c));
                    }
                    self.progress[id].bytes = node.text.len();
                    if !closed {
                        break;
                    }
                    self.presentation.event(&mut content, Event::ValueEnd);
                    self.progress[id].done = true;
                }
                Kind::Object | Kind::Array => {
                    let count = match node.kind {
                        Kind::Object => node.properties.len(),
                        _ => node.items.len(),
                    };
                    // Advance only past children that have already been emitted.
                    while self.progress[id].child < count {
                        let index = self.progress[id].child;
                        let child = match node.kind {
                            Kind::Object => node.properties[index].1,
                            _ => node.items[index],
                        };
                        if id == 0 && matches!(node.kind, Kind::Object)
                            && self.hidden_root_field.as_ref() == Some(&node.properties[index].0)
                        {
                            self.progress[id].child += 1;
                            continue;
                        }
                        if !self.progress[child].done {
                            break;
                        }
                        self.progress[id].child += 1;
                    }
                    let index = self.progress[id].child;
                    if index < count {
                        let (child, title) = match node.kind {
                            Kind::Object => {
                                let (key, child) = &node.properties[index];
                                let words = key.replace(['_', '-'], " ");
                                let mut chars = words.chars();
                                let title = chars
                                    .next()
                                    .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
                                    .unwrap_or_else(|| "(empty key)".into());
                                (*child, Some(title))
                            }
                            _ => (node.items[index], None),
                        };
                        work.push((id, ancestor_closed, None));
                        work.push((child, closed, title));
                    } else if closed {
                        self.presentation.event(&mut content, Event::ContainerEnd);
                        self.progress[id].done = true;
                    } else {
                        break;
                    }
                }
            }
        }
        content
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn schema() -> Value {
        json!({"type":"object","properties":{
            "a":{"type":"string","title":"First"},
            "b":{"type":"string","title":"Second"}
        }})
    }
    fn append(p: &mut OrderedTranscript, input: &str) -> String {
        p.append(input.as_bytes()).unwrap();
        p.drain().plain()
    }
    #[test]
    fn streams_frontier_and_releases_buffered_sibling_once() {
        let mut p = OrderedTranscript::new(schema());
        assert_eq!(append(&mut p, r#"{"b":"later","a":"fir"#), "# First\nfir");
        let tail = append(&mut p, r#"st"}"#);
        assert_eq!(tail, "st\n\n# Second\nlater\n");
        assert!(p.finish().unwrap());
        assert_eq!(p.drain().plain(), "");
    }
    #[test]
    fn missing_predecessor_waits_for_object_close() {
        let mut p = OrderedTranscript::new(schema());
        assert_eq!(append(&mut p, r#"{"b":"later""#), "");
        assert_eq!(append(&mut p, "}"), "# Second\nlater\n");
    }
    #[test]
    fn interruption_flushes_buffered_and_partial_values() {
        let mut p = OrderedTranscript::new(schema());
        assert_eq!(append(&mut p, r#"{"b":"part"#), "");
        assert!(!p.finish().unwrap());
        assert_eq!(p.drain().plain(), "# Second\npart\n");
        assert_eq!(p.drain().plain(), "");
    }
    #[test]
    fn skips_empty_values_and_preserves_false_and_zero() {
        let mut p = OrderedTranscript::new(json!({"properties":{
            "a":{},"b":{},"c":{},"d":{},"e":{}
        }}));
        let text = append(&mut p, r#"{"a":null,"b":"  ","c":[],"d":false,"e":0}"#);
        assert_eq!(text, "# D\nfalse\n\n# E\n0\n");
    }
    #[test]
    fn nested_objects_and_arrays_use_schema_order() {
        let mut p =
            OrderedTranscript::new(json!({"properties":{"group":{"title":"Group","properties":{
                "a":{"title":"First"},"b":{"title":"List","type":"array","items":{"type":"string"}}
            }}}}));
        let text = append(&mut p, r#"{"group":{"b":["one","two"],"a":"yes"}}"#);
        assert_eq!(text, "# Group\n\n## First\nyes\n\n## List\n- one\n- two\n");
    }
    #[test]
    fn unicode_escapes_chunking_and_safe_controls() {
        let input = r#"{"a":"caf\u00e9\nline\u001b","b":"ok"}"#;
        let mut p = OrderedTranscript::new(schema());
        let mut output = String::new();
        for byte in input.bytes() {
            p.append(&[byte]).unwrap();
            output += &p.drain().plain();
        }
        p.finish().unwrap();
        output += &p.drain().plain();
        assert_eq!(output, "# First\ncafé\nline\n\n# Second\nok\n");
    }
    #[test]
    fn malformed_tail_still_releases_received_content() {
        let mut p = OrderedTranscript::new(schema());
        assert!(p.append(br#"{"b":"retained",!"#).is_err());
        let _ = p.finish();
        assert_eq!(p.drain().plain(), "# Second\nretained\n");
    }
}
