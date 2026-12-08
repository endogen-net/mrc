//! Streaming JSON is parsed once. Incomplete tails remain parser state; the view
//! contains only received content, never fabricated closing braces or values.
mod parser;
mod presentation;
pub mod schema;
use crate::content::Content;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonError {
    pub offset: usize,
    pub message: &'static str,
}
impl std::fmt::Display for JsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JSON input at byte {}: {}", self.offset, self.message)
    }
}
impl std::error::Error for JsonError {}

#[derive(Default)]
pub struct Decoder {
    parser: parser::Parser,
    presentation: presentation::Presentation,
}
impl Decoder {
    pub fn new(options: crate::Options) -> Self {
        Self {
            parser: parser::Parser::default(),
            presentation: presentation::Presentation::new(options),
        }
    }

    pub fn append(&mut self, content: &mut Content, bytes: &[u8]) -> Result<(), JsonError> {
        self.parser
            .append(bytes, |event| self.presentation.event(content, event))
    }
    pub fn finish(&mut self, content: &mut Content) -> Result<bool, JsonError> {
        self.parser
            .finish(|event| self.presentation.event(content, event))
    }
}
