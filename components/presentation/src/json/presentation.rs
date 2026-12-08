//! JSON events to append-only styled reading content. No schema or protocol knowledge.
use super::parser::Event;
use crate::content::Content;
use crate::{
    format::Formatter,
    model::{Element, Role},
};

#[derive(Default)]
pub(super) struct Presentation {
    containers: Vec<Container>,
    formatter: Formatter,
    markdown: Option<crate::markdown::Markdown>,
}
enum Container {
    Object,
    Array { items: usize },
}
impl Presentation {
    pub fn new(options: crate::Options) -> Self {
        Self {
            containers: Vec::new(),
            markdown: None,
            formatter: Formatter::new(options.context, options.format, options.theme),
        }
    }

    /// Ordered answer strings are prose; generic JSON remains literal.
    pub(super) fn markdown_value(&mut self) {
        self.markdown = Some(crate::markdown::Markdown::default());
    }
    pub(super) fn suspend(&mut self, content: &mut Content) {
        if let Some(markdown) = &mut self.markdown {
            self.formatter.markdown(content, markdown.suspend());
        }
    }
    pub fn event(&mut self, content: &mut Content, event: Event<'_>) {
        self.event_with_completion(content, event, true);
    }
    pub(super) fn event_with_completion(
        &mut self,
        content: &mut Content,
        event: Event<'_>,
        complete: bool,
    ) {
        match event {
            Event::Key(key) => {
                let title = key.replace(['_', '-'], " ");
                let mut chars = title.chars();
                let title = match chars.next() {
                    Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                    None => "(empty key)".into(),
                };
                self.heading_with_completion(content, &title, complete);
            }
            Event::ObjectStart => {
                self.item(content, true, complete);
                self.containers.push(Container::Object);
            }
            Event::ArrayStart => {
                self.item(content, true, complete);
                self.containers.push(Container::Array { items: 0 });
            }
            Event::ContainerEnd => {
                self.containers.pop();
            }
            Event::ValueStart { .. } => self.item(content, false, complete),
            Event::Text(c) => {
                let mut bytes = [0; 4];
                let text = c.encode_utf8(&mut bytes);
                if let Some(markdown) = &mut self.markdown {
                    self.formatter.markdown(content, markdown.push(text));
                } else {
                    self.formatter.push(
                        content,
                        Element::Text {
                            text,
                            role: Role::Body,
                        },
                    );
                }
            }
            Event::ValueEnd => {
                if let Some(mut markdown) = self.markdown.take() {
                    self.formatter.markdown(content, markdown.finish());
                }
                self.formatter.push(content, Element::Break);
            }
        }
    }
    fn item(&mut self, content: &mut Content, container: bool, complete: bool) {
        if let Some(Container::Array { items }) = self.containers.last_mut() {
            *items += 1;
            if container {
                let title = format!("Item {}", *items);
                self.heading_with_completion(content, &title, complete);
            } else {
                self.formatter.push(content, Element::ListItem);
            }
        }
    }
    pub(super) fn heading_with_completion(
        &mut self,
        content: &mut Content,
        title: &str,
        complete: bool,
    ) {
        self.formatter.push(
            content,
            Element::Heading {
                level: self.containers.len().clamp(1, 6),
                title,
                ready: complete,
            },
        );
    }
}
