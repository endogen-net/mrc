//! A model-authored note on the live Run's diagnostic stream.
use crate::output::{Kind, Record};
use serde_json::{Value, json};

pub const COMPONENT: &str = "mrc-tool-inform";
pub const SURFACE: &str = "model.note";
const MAX_CHARS: usize = 2048;

pub fn description() -> Value {
    json!({"version":1,"name":"inform","description":
        "Tell observers when an unexpected finding affects the work or when your next action depends on a consequential assumption the task leaves open. Briefly explain what you found or assumed and why it matters. Send the note before acting when practical, then continue. Routine work that follows from the prompt needs no note.",
        "parameters":{"type":"object","additionalProperties":false,"required":["message"],
            "properties":{"message":{"type":"string","minLength":1,"maxLength":MAX_CHARS}}}})
}

pub fn message(input: &Value) -> Option<&str> {
    let fields = input.as_object()?;
    let text = fields.get("message")?.as_str()?;
    (fields.len() == 1 && !text.trim().is_empty() && text.chars().count() <= MAX_CHARS
        && !text.chars().any(|c| c.is_control() && c != '\n' && c != '\t')).then_some(text)
}

pub fn is_note(record: &Record) -> bool {
    record.component == COMPONENT && record.kind == Kind::Diagnostic && record.surface == SURFACE
}
