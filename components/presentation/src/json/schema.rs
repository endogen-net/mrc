//! Schema-guided projection, deliberately not JSON Schema validation. The parser
//! still consumes each input byte once. Stable node identities survive rendering
//! in schema order, including when earlier sections grow after later ones arrive.
mod transcript;
pub use transcript::OrderedTranscript;

use super::{
    JsonError,
    parser::{Event, Parser},
    presentation::Presentation,
};
use crate::content::Content;
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Copy, Default)]
enum Kind {
    #[default]
    Scalar,
    Object,
    Array,
}
#[derive(Default)]
struct Template {
    title: Option<String>,
    kind: Kind,
    properties: Vec<(String, Arc<Template>)>,
    items: Option<Arc<Template>>,
}
impl Template {
    fn compile(schema: &Value) -> Arc<Self> {
        let properties: Vec<_> = schema
            .get("properties")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(key, value)| (key.clone(), Self::compile(value)))
            .collect();
        let items = schema
            .get("items")
            .filter(|v| v.is_object())
            .map(Self::compile);
        Arc::new(Self {
            title: schema
                .get("title")
                .and_then(Value::as_str)
                .map(str::to_owned),
            kind: if schema.get("type").and_then(Value::as_str) == Some("object")
                || !properties.is_empty()
            {
                Kind::Object
            } else if schema.get("type").and_then(Value::as_str) == Some("array") || items.is_some()
            {
                Kind::Array
            } else {
                Kind::Scalar
            },
            properties,
            items,
        })
    }
}
struct Node {
    template: Arc<Template>,
    kind: Kind,
    text: String,
    complete: bool,
    is_null: bool,
    is_string: bool,
    properties: Vec<(String, usize)>,
    items: Vec<usize>,
}
struct Document {
    nodes: Vec<Node>,
    stack: Vec<usize>,
    key: Option<String>,
    scalar: Option<usize>,
}
impl Document {
    fn new(schema: &Value) -> Self {
        let mut doc = Self {
            nodes: Vec::new(),
            stack: Vec::new(),
            key: None,
            scalar: None,
        };
        doc.create(Template::compile(schema));
        doc
    }
    fn create(&mut self, template: Arc<Template>) -> usize {
        let id = self.nodes.len();
        self.nodes.push(Node {
            template: template.clone(),
            kind: template.kind,
            text: String::new(),
            complete: false,
            is_null: false,
            is_string: false,
            properties: Vec::new(),
            items: Vec::new(),
        });
        for (key, child) in &template.properties {
            let child_id = self.create(child.clone());
            self.nodes[id].properties.push((key.clone(), child_id));
        }
        id
    }
    fn value(&mut self, kind: Kind) -> usize {
        let id = match self.stack.last().copied() {
            None => 0,
            Some(parent) => match self.nodes[parent].kind {
                Kind::Object => {
                    let key = self
                        .key
                        .take()
                        .expect("parser emitted an object value without a key");
                    if let Some((_, id)) = self.nodes[parent]
                        .properties
                        .iter()
                        .find(|(name, _)| *name == key)
                    {
                        *id
                    } else {
                        let id = self.create(Arc::default());
                        self.nodes[parent].properties.push((key, id));
                        id
                    }
                }
                Kind::Array => {
                    let template = self.nodes[parent]
                        .template
                        .items
                        .clone()
                        .unwrap_or_default();
                    let id = self.create(template);
                    self.nodes[parent].items.push(id);
                    id
                }
                Kind::Scalar => unreachable!("parser emitted a child of a scalar"),
            },
        };
        self.nodes[id].complete = false;
        self.nodes[id].is_null = false;
        self.nodes[id].kind = kind;
        self.nodes[id].text.clear();
        id
    }
    // Only actual values count, never the pre-created schema outline.
    // Children are allocated after parents, so a reverse pass is bottom-up.
    fn has_content(&self) -> Vec<bool> {
        let mut content = vec![false; self.nodes.len()];
        for (id, node) in self.nodes.iter().enumerate().rev() {
            content[id] = match node.kind {
                Kind::Scalar => !node.is_null && !node.text.trim().is_empty(),
                Kind::Object => node.properties.iter().any(|(_, child)| content[*child]),
                Kind::Array => node.items.iter().any(|child| content[*child]),
            };
        }
        content
    }
    fn highlighted(&self) -> Vec<bool> {
        let content = self.has_content();
        self.nodes
            .iter()
            .enumerate()
            .map(|(id, node)| node.complete && content[id])
            .collect()
    }
    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Key(key) => self.key = Some(key.to_owned()),
            Event::ObjectStart => {
                let id = self.value(Kind::Object);
                self.stack.push(id);
            }
            Event::ArrayStart => {
                let id = self.value(Kind::Array);
                self.stack.push(id);
            }
            Event::ContainerEnd => {
                if let Some(id) = self.stack.pop() {
                    self.nodes[id].complete = true;
                }
            }
            Event::ValueStart { is_null, is_string } => {
                let id = self.value(Kind::Scalar);
                self.nodes[id].is_null = is_null;
                self.nodes[id].is_string = is_string;
                self.scalar = Some(id);
            }
            Event::Text(c) => {
                if let Some(id) = self.scalar {
                    self.nodes[id].text.push(c);
                }
            }
            Event::ValueEnd => {
                if let Some(id) = self.scalar.take() {
                    self.nodes[id].complete = true;
                }
            }
        }
    }
}

// Each projected logical line is identified by its owning node and local ordinal,
// not its global position. This also anchors within multiline string values.
type LineId = (usize, usize);
pub struct Edit {
    pub start: usize,
    old: Vec<LineId>,
    new: HashMap<LineId, usize>,
    inserted: usize,
}
impl Edit {
    pub fn map_line(&self, line: usize) -> usize {
        if line < self.start || self.old.is_empty() {
            return line;
        }
        if line >= self.start + self.old.len() {
            return line + self.inserted - self.old.len();
        }
        let id = self.old[line - self.start];
        self.start + self.new.get(&id).copied().unwrap_or(0)
    }
}

pub struct Decoder {
    parser: Parser,
    document: Document,
    start: Option<usize>,
    line_ids: Vec<LineId>,
    options: crate::Options,
}
impl Decoder {
    pub fn new(schema: Value) -> Self {
        Self::with_options(schema, crate::Options::default())
    }
    pub fn with_options(schema: Value, options: crate::Options) -> Self {
        Self {
            parser: Parser::default(),
            document: Document::new(&schema),
            start: None,
            line_ids: Vec::new(),
            options,
        }
    }
    pub fn append(&mut self, bytes: &[u8]) -> Result<(), JsonError> {
        self.parser
            .append(bytes, |event| self.document.event(event))
    }
    pub fn finish(&mut self) -> Result<bool, JsonError> {
        self.parser.finish(|event| self.document.event(event))
    }
    pub fn remap_start(&mut self, map: impl FnOnce(usize) -> usize) {
        self.start = self.start.map(map);
    }
    pub fn project(&mut self, content: &mut Content) -> Edit {
        let mut renderer = Renderer {
            presentation: Presentation::new(self.options.clone()),
            completed: self.document.highlighted(),
            ..Renderer::default()
        };
        let root = &self.document.nodes[0];
        if let Some(title) = &root.template.title {
            renderer.heading(0, title);
        }
        renderer.node(&self.document, 0);
        // Keep one logical empty line even for a schema without visible content.
        if renderer.content.lines.is_empty() {
            renderer.content.lines.push(Vec::new());
            renderer.owners.push(0);
        }
        let mut ordinals = HashMap::<usize, usize>::new();
        let ids: Vec<_> = renderer
            .owners
            .iter()
            .map(|owner| {
                let ordinal = ordinals.entry(*owner).or_default();
                let id = (*owner, *ordinal);
                *ordinal += 1;
                id
            })
            .collect();
        let start = *self.start.get_or_insert_with(|| {
            // Reuse the host's trailing empty line, but never replace prompt text.
            if content.lines.last().is_some_and(Vec::is_empty) {
                content.lines.len() - 1
            } else {
                content.lines.len()
            }
        });
        let old = std::mem::replace(&mut self.line_ids, ids);
        let removed = if old.is_empty() {
            content.lines.len() - start
        } else {
            old.len()
        };
        content
            .lines
            .splice(start..start + removed, renderer.content.lines);
        Edit {
            start,
            old,
            new: self
                .line_ids
                .iter()
                .enumerate()
                .map(|(i, id)| (*id, i))
                .collect(),
            inserted: self.line_ids.len(),
        }
    }
}
#[derive(Default)]
struct Renderer {
    presentation: Presentation,
    content: Content,
    owners: Vec<usize>,
    completed: Vec<bool>,
}
impl Renderer {
    fn emit(&mut self, owner: usize, event: Event<'_>) {
        let complete = self.completed[owner];
        self.paint(owner, |presentation, content| {
            presentation.event_with_completion(content, event, complete)
        });
    }
    fn heading(&mut self, owner: usize, title: &str) {
        let complete = self.completed[owner];
        self.paint(owner, |presentation, content| {
            presentation.heading_with_completion(content, title, complete)
        });
    }
    fn paint(&mut self, owner: usize, paint: impl FnOnce(&mut Presentation, &mut Content)) {
        let replace_tail = self.content.lines.last().is_some_and(Vec::is_empty);
        let previous = self.content.lines.len();
        paint(&mut self.presentation, &mut self.content);
        if replace_tail {
            self.owners[previous - 1] = owner;
        }
        self.owners.resize(self.content.lines.len(), owner);
    }
    fn node(&mut self, doc: &Document, id: usize) {
        // Input nesting is not bounded by schema depth; never recurse on streamed
        // containers. The work stack follows the same grammar as the parser.
        enum Work<'a> {
            Node(usize),
            Emit(usize, Event<'a>),
            Heading(usize, &'a str),
        }
        let mut work = vec![Work::Node(id)];
        while let Some(next) = work.pop() {
            match next {
                Work::Emit(owner, event) => self.emit(owner, event),
                Work::Heading(owner, title) => self.heading(owner, title),
                Work::Node(id) => {
                    let node = &doc.nodes[id];
                    match node.kind {
                        Kind::Object => {
                            self.emit(id, Event::ObjectStart);
                            work.push(Work::Emit(id, Event::ContainerEnd));
                            for (key, child) in node.properties.iter().rev() {
                                work.push(Work::Node(*child));
                                if let Some(title) = &doc.nodes[*child].template.title {
                                    work.push(Work::Heading(*child, title));
                                } else {
                                    work.push(Work::Emit(*child, Event::Key(key)));
                                }
                            }
                        }
                        Kind::Array => {
                            self.emit(id, Event::ArrayStart);
                            work.push(Work::Emit(id, Event::ContainerEnd));
                            for child in node.items.iter().rev() {
                                work.push(Work::Node(*child));
                            }
                        }
                        Kind::Scalar => {
                            self.emit(
                                id,
                                Event::ValueStart {
                                    is_null: node.is_null,
                                    is_string: node.is_string,
                                },
                            );
                            for c in node.text.chars() {
                                self.emit(id, Event::Text(c));
                            }
                            self.emit(id, Event::ValueEnd);
                        }
                    }
                }
            }
        }
    }
}
