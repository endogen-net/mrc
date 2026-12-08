//! Admission owns the versioned file format. Other modules receive admitted values.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

pub const MAX_SCENARIO_BYTES: usize = 1_048_576;
pub const MAX_REQUEST_BYTES: usize = 16_777_216;
const MAX_EXCHANGES: usize = 128;
const MAX_EXPECTATIONS: usize = 256;
const MAX_EXPECTATION_DEPTH: usize = 8;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    name: String,
    exchanges: Vec<Exchange>,
}

#[derive(Debug)]
pub struct Scenario {
    pub(crate) name: String,
    pub(crate) exchanges: Vec<Exchange>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Exchange {
    pub name: String,
    pub expect: Vec<Expectation>,
    pub reply: Reply,
}

/// Paths are RFC 6901 pointers relative to the currently selected value.
/// Nested checks explicitly select an array item or decode a JSON string.
#[derive(Debug, Deserialize)]
#[serde(tag = "check", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Expectation {
    Equals { path: String, value: Value },
    Present { path: String },
    Absent { path: String },
    ArrayItem { path: String, matching: BTreeMap<String, Value>, expect: Vec<Expectation> },
    JsonString { path: String, expect: Vec<Expectation> },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Reply {
    Text { text: String },
    FunctionCall { call_id: String, name: String, arguments: Value, namespace: Option<String> },
}

impl Scenario {
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let value = crate::json::decode(bytes, MAX_SCENARIO_BYTES)
            .map_err(|e| format!("scenario: {e}"))?;
        let document: Document = serde_json::from_value(value)
            .map_err(|e| format!("scenario shape: {e}"))?;
        if document.version != 1 {
            return Err(format!("unsupported scenario version {}; required 1", document.version));
        }
        identifier(&document.name)?;
        if document.exchanges.is_empty() || document.exchanges.len() > MAX_EXCHANGES {
            return Err(format!("scenario requires 1..={MAX_EXCHANGES} exchanges"));
        }
        let mut names = HashSet::new();
        let mut count = 0;
        for exchange in &document.exchanges {
            identifier(&exchange.name)?;
            if !names.insert(&exchange.name) { return Err("duplicate exchange name".into()); }
            validate_expectations(&exchange.expect, 0, &mut count)?;
            if let Reply::FunctionCall { call_id, name, arguments, namespace } = &exchange.reply {
                identifier(call_id)?;
                identifier(name)?;
                if let Some(namespace) = namespace { identifier(namespace)?; }
                if !arguments.is_object() { return Err("function-call arguments must be an object".into()); }
            }
        }
        Ok(Self { name: document.name, exchanges: document.exchanges })
    }
}

fn identifier(value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > 128
        || !value.bytes().all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
    {
        return Err("names and call IDs require 1..=128 ASCII letters, digits, _, . or -".into());
    }
    Ok(())
}

fn pointer(value: &str) -> Result<(), String> {
    if !value.is_empty() && !value.starts_with('/') {
        return Err("expectation path must be an RFC 6901 pointer".into());
    }
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c == '~' && !matches!(chars.next(), Some('0' | '1')) {
            return Err("invalid RFC 6901 escape in expectation path".into());
        }
    }
    Ok(())
}

fn validate_expectations(expect: &[Expectation], depth: usize, count: &mut usize) -> Result<(), String> {
    if expect.is_empty() || depth > MAX_EXPECTATION_DEPTH {
        return Err("expectations must be nonempty and nested at most eight levels".into());
    }
    *count += expect.len();
    if *count > MAX_EXPECTATIONS { return Err(format!("scenario exceeds {MAX_EXPECTATIONS} expectations")); }
    for expectation in expect {
        match expectation {
            Expectation::Equals { path, .. } | Expectation::Present { path }
            | Expectation::Absent { path } => pointer(path)?,
            Expectation::ArrayItem { path, matching, expect } => {
                pointer(path)?;
                if matching.is_empty() { return Err("array_item requires identity fields".into()); }
                for path in matching.keys() { pointer(path)?; }
                validate_expectations(expect, depth + 1, count)?;
            }
            Expectation::JsonString { path, expect } => {
                pointer(path)?;
                validate_expectations(expect, depth + 1, count)?;
            }
        }
    }
    Ok(())
}
