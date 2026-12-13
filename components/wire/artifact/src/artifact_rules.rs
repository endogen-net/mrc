//! Shared Artifact shape rules; no filesystem probes or storage behavior.
use crate::validation::Invalid;
type Result<T> = std::result::Result<T, Invalid>;
use super::PathValue;

use serde_json::{Value, json};
use std::path::Path;

pub const MAX_REQUEST_ID_BYTES: usize = 256;
pub const MAX_READ_BYTES: usize = 1_048_576;
pub const TOOL_MAX_READ_BYTES: usize = 4096;
pub const TOOL_MAX_BATCH_ITEMS: usize = 16;
pub const BATCH_TOOL_DESCRIPTION: &str = "Read one or several retained Artifact ranges together. For older tool results, put their reference.retrieve_response objects directly in items. Returns results in order, with readable UTF-8 text where possible, exact base64 otherwise, and per-item paging or error information. Paths belong to the Artifact host.";
pub const MAX_OFFSET: u64 = i64::MAX as u64;
pub const TOOL_DESCRIPTION: &str = "Read retained artifact bytes, including prior tool protocol responses. Returns base64 bytes with bytes_read, offset, eof, truncated and read_error. Page by adding bytes_read to offset. Files may change. Errors are explicit observations, not empty successful reads.";

#[derive(Clone)]
enum Kind {
    Bool,
    Chunk,
    Outputs,
    Delivery,
    TraceId,
    RequestId,
    AbsolutePath,
    ArtifactId,
    RelativePath,
    UInt { min: u64, max: u64 },
    Const(Value),
    Object(Vec<Field>),
    Array(Box<Rule>),
    BoundedArray { item: Box<Rule>, min: usize, max: usize },
    Nullable(Box<Rule>),
}
#[derive(Clone)]
pub struct Rule {
    kind: Kind,
    description: &'static str,
    sensitive: bool,
}
#[derive(Clone)]
struct Field {
    name: &'static str,
    rule: Rule,
    required: bool,
    default: Option<Value>,
}
fn rule(kind: Kind, description: &'static str, sensitive: bool) -> Rule {
    Rule {
        kind,
        description,
        sensitive,
    }
}
fn required(name: &'static str, rule: Rule) -> Field {
    Field {
        name,
        rule,
        required: true,
        default: None,
    }
}
fn optional(name: &'static str, rule: Rule, default: Option<Value>) -> Field {
    Field {
        name,
        rule,
        required: false,
        default,
    }
}
fn object(fields: Vec<Field>, description: &'static str) -> Rule {
    rule(Kind::Object(fields), description, false)
}
fn constant(value: Value, description: &'static str) -> Rule {
    rule(Kind::Const(value), description, false)
}
pub fn nullable(inner: Rule, description: &'static str) -> Rule {
    rule(Kind::Nullable(Box::new(inner)), description, false)
}
fn constraint(id: &str, description: &str) -> Value {
    json!([{"id":id,"description":description}])
}
impl Rule {
    pub fn subset(&self, names: &[&str], description: &'static str) -> Rule {
        let Kind::Object(fields) = &self.kind else {
            panic!("configuration projection requires an object");
        };
        object(
            fields
                .iter()
                .filter(|f| names.contains(&f.name))
                .cloned()
                .collect(),
            description,
        )
    }
    /// JSON Schema 2020-12; semantic rules are explicitly declared, not probes.
    pub fn schema(&self) -> Value {
        let mut out = match &self.kind {
            Kind::Bool => json!({"type":"boolean"}),
            Kind::Chunk => json!({"type":"string","contentEncoding":"base64","maxLength":43692}),
            Kind::Outputs => crate::output::targets_schema(),
            Kind::Delivery => crate::schemas::generated::<crate::output::ResultDelivery>(),
            Kind::TraceId => crate::correlation::schema(),
            Kind::RequestId => json!({"type":"string","minLength":1,
                "x-mrc-runtime-constraints":constraint("artifact.request-id", &format!("Nonempty UTF-8 string of at most {MAX_REQUEST_ID_BYTES} bytes."))}),
            Kind::AbsolutePath => json!({"type":"string","pattern":"^/"}),
            Kind::ArtifactId => {
                json!({"type":"string","minLength":36,"maxLength":36,"pattern":"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[0-9a-f]{4}-[0-9a-f]{12}$"})
            }
            Kind::RelativePath => json!({
                "oneOf":[{"type":"string"},{"type":"object","properties":{
                    "base64":{"type":"string","contentEncoding":"base64","description":"Standard padded base64 of exact Unix path bytes.","x-mrc-sensitive":true}
                },"required":["base64"],"additionalProperties":false}],
                "x-mrc-runtime-constraints": constraint("artifact.relative-path", "Decode standard base64 when supplied. Decoded path must be nonempty, relative, at most 4096 bytes, with no NUL, empty, dot or parent components. Retrieval opens each component without following symlinks and requires a regular file; host availability is checked only during execution.")
            }),
            Kind::UInt { min, max } => json!({"type":"integer","minimum":min,"maximum":max,
                "x-mrc-runtime-constraints":constraint("artifact.integer-token", "Encode as an unsigned JSON integer token representable as u64, not decimal/exponent notation; typed integer fields do not coerce numeric representations.")}),
            Kind::Const(value) if value.as_u64().is_some() => {
                json!({"type":"integer","const":value,
                "x-mrc-runtime-constraints":constraint("artifact.integer-token", "Encode as an unsigned JSON integer token representable as u64, not decimal/exponent notation; typed integer fields do not coerce numeric representations.")})
            }
            Kind::Const(value) => json!({"const":value}),
            Kind::Object(fields) => {
                let mut properties = serde_json::Map::new();
                let mut required = Vec::new();
                for field in fields {
                    let mut schema = field.rule.schema();
                    if let Some(default) = &field.default {
                        schema["default"] = default.clone();
                    }
                    properties.insert(field.name.into(), schema);
                    if field.required {
                        required.push(field.name);
                    }
                }
                json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
            }
            Kind::Array(item) => json!({"type":"array","items":item.schema()}),
            Kind::BoundedArray { item, min, max } => json!({"type":"array","items":item.schema(),"minItems":min,"maxItems":max}),
            Kind::Nullable(inner) => json!({"anyOf":[inner.schema(),{"type":"null"}]}),
        };
        out["description"] = json!(self.description);
        out["x-mrc-sensitive"] = json!(self.sensitive);
        out
    }
    /// Validates/defaults wire input and normalizes paths into owned byte values.
    pub fn normalize(&self, value: &mut Value) -> Result<()> {
        let invalid = || Invalid(self.description);
        match &self.kind {
            Kind::Bool => if !value.is_boolean(){return Err(Invalid("expected boolean"));},
            Kind::Chunk => {use base64::Engine; if !value.as_str().is_some_and(|s|s.len()<=43692 && base64::engine::general_purpose::STANDARD.decode(s).is_ok_and(|b|b.len()<=32768)) {return Err(Invalid("invalid ingestion chunk"));}},
            Kind::Outputs => { if !crate::output::valid_value(value) {return Err(invalid());} }
            Kind::Delivery => { if serde_json::from_value::<crate::output::ResultDelivery>(value.clone()).is_err() {return Err(invalid());} }
            Kind::TraceId => { crate::TraceId::parse(value.as_str().ok_or_else(invalid)?)?; }
            Kind::RequestId => {
                if value.as_str().is_none_or(|s| s.is_empty() || s.len() > MAX_REQUEST_ID_BYTES) {
                    return Err(invalid());
                }
            }
            Kind::AbsolutePath => {
                validate_store_root(Path::new(value.as_str().ok_or_else(invalid)?))?;
            }
            Kind::ArtifactId => validate_artifact_id(value.as_str().ok_or_else(invalid)?)?,
            Kind::RelativePath => {
                let bytes = serde_json::from_value::<PathValue>(value.clone()).map_err(|_| Invalid("invalid path shape"))?.relative()?;
                // Paths cross Input once: Core receives Unix bytes, not base64/JSON.
                *value = json!(bytes);
            }

            Kind::UInt { min, max } => {
                if value.as_u64().is_none_or(|n| n < *min || n > *max) {
                    return Err(invalid());
                }
            }
            Kind::Const(expected) => {
                if value != expected {
                    return Err(invalid());
                }
            }
            Kind::Object(fields) => {
                let obj = value.as_object_mut().ok_or_else(invalid)?;
                if obj.keys().any(|key| !fields.iter().any(|f| f.name == key)) {
                    return Err(Invalid("unknown request/configuration field"));
                }
                for field in fields {
                    if let Some(value) = obj.get_mut(field.name) {
                        field.rule.normalize(value)?;
                    } else if field.required {
                        return Err(Invalid("missing required artifact field"));
                    } else if let Some(default) = &field.default {
                        obj.insert(field.name.into(), default.clone());
                    }
                }
            }
            Kind::Array(item) => {
                for value in value.as_array_mut().ok_or_else(invalid)? {
                    item.normalize(value)?;
                }
            }
            Kind::BoundedArray { item, min, max } => {
                let values = value.as_array_mut().ok_or_else(invalid)?;
                if values.len() < *min || values.len() > *max { return Err(invalid()); }
                for value in values { item.normalize(value)?; }
            }
            Kind::Nullable(inner) => {
                if !value.is_null() {
                    inner.normalize(value)?;
                }
            }
        }
        Ok(())
    }
}

pub fn validate_store_root(root: &Path) -> Result<()> {
    if !root.is_absolute() || root.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(Invalid("store_root must be absolute and NUL-free"));
    }
    Ok(())
}
pub fn validate_artifact_id(id: &str) -> Result<()> {
    let parsed = uuid::Uuid::parse_str(id).map_err(|_| Invalid("invalid artifact_id"))?;
    if parsed.to_string() != id || parsed.get_version_num() != 4 {
        return Err(Invalid(
            "artifact_id must be canonical lowercase UUID v4",
        ));
    }
    Ok(())
}
pub fn validate_socket(path:&str)->Result<()> {
 if !Path::new(path).is_absolute() || path.contains('\0') || path.len()>107 { return Err(Invalid("invalid observation configuration")); }
 Ok(())
}
pub fn store_root() -> Rule {
    rule(
        Kind::AbsolutePath,
        "Explicit absolute caller-selected Unix artifact store root. Allocate creates missing root directories; other operations require an existing store. Root is canonicalized at execution (root symlinks are allowed); artifact-relative access never follows symlinks. NUL is rejected at Input; filesystem availability is checked only by storage.",
        true,
    )
}
pub fn relative_path() -> Rule {
    rule(
        Kind::RelativePath,
        "Exact artifact-relative path, as UTF-8 or a base64 object for arbitrary Unix bytes. No traversal or dereferencing.",
        true,
    )
}
pub fn offset() -> Rule {
    rule(
        Kind::UInt {
            min: 0,
            max: MAX_OFFSET,
        },
        "Required zero-based byte offset; no implicit offset.",
        false,
    )
}
pub fn read_size(max: usize) -> Rule {
    rule(
        Kind::UInt {
            min: 1,
            max: max as u64,
        },
        "Required maximum bytes to read. Short/failed reads report actual bytes and read_error; output is base64, never a summary.",
        false,
    )
}
pub fn preview() -> Rule {
    object(
        vec![optional(
            "exclude_paths",
            rule(
                Kind::Array(Box::new(relative_path())),
                "Exact relative files or directory prefixes, not globs. Exclude previews only, never retained files or index entries. Omission is an empty list.",
                false,
            ),
            Some(json!([])),
        )],
        "Enable bounded mechanical previews: sample at most 4096 bytes, emit at most first 100 UTF-8 characters with truncation flag; sampled binary/control content gets nontext metadata. No summary or full-file text classification.",
    )
}
pub fn artifact_id() -> Rule {
    rule(
        Kind::ArtifactId,
        "Allocated artifact identifier: canonical lowercase hyphenated UUID with version nibble 4. Caller supplies it; no implicit current artifact.",
        false,
    )
}
pub fn retrieval_arguments(tool: bool) -> Rule {
    object(
        vec![
            required("store_root", Rule {
                description: "Absolute store path on the Artifact host.",
                ..store_root()
            }),
            required("artifact_id", Rule {
                description: "Canonical lowercase UUID v4.",
                ..artifact_id()
            }),
            required("relative_path", Rule {
                description: "UTF-8 or base64 path within the Artifact, up to 4096 decoded bytes. No NUL, empty, dot, parent or symlink components.",
                ..relative_path()
            }),
            required("offset", Rule { description: "Zero-based byte offset.", ..offset() }),
            required("max_bytes", Rule {
                description: "Maximum bytes to read.",
                ..read_size(if tool { TOOL_MAX_READ_BYTES } else { MAX_READ_BYTES })
            }),
        ],
        "One retained byte range. Use plain integers for offset and max_bytes.",
    )
}
pub fn retrieval_many_arguments() -> Rule {
    object(vec![required("items", rule(Kind::BoundedArray {
        item: Box::new(retrieval_arguments(true)), min: 1, max: TOOL_MAX_BATCH_ITEMS,
    }, "Ranges in order, preserving duplicates.", false))], "Batch of retained byte ranges.")
}
pub fn request_rule(op: &str) -> Result<Rule> {
    let description = match op {
        "append" => "Create-only chunked file ingestion. Offset must equal acknowledged length; no overwrite/retry. EOF publishes only after durable completion; interrupted partial files remain unpublished.",
        "allocate" => "Allocate a writable directory in the explicitly selected store.",
        "index" | "refresh" => "Observe the directory tree and replace index metadata. Partial effects remain explicit; not a snapshot.",
        "retrieve" | "artifact_retrieve" => TOOL_DESCRIPTION,
        "artifact_retrieve_many" => BATCH_TOOL_DESCRIPTION,
        "describe_tools" => "Return model-facing tool definitions without storage access.",
        _ => return Err(Invalid("unsupported artifact operation")),
    };
    let (input, config) = match op {
        "artifact_retrieve" | "artifact_retrieve_many" => (if op == "artifact_retrieve" { retrieval_arguments(true) } else { retrieval_many_arguments() }, object(vec![optional(
            "capture_directory", nullable(rule(Kind::AbsolutePath,
                "Optional absolute NUL-free host capture selection; retrieval writes no capture files.", true),
                "Omission/null disables capture."), Some(Value::Null))], "Host tool configuration.")),
        "describe_tools" => (empty(), empty()),
        _ => {
            let mut input = Vec::new();
            let mut config = vec![required("store_root", store_root())];
            if op != "allocate" { input.push(required("artifact_id", artifact_id())); }
            if matches!(op, "index" | "refresh") {
                config.push(optional("preview", nullable(preview(),
                    "Omission/null disables previews. Selection is request-local."), Some(Value::Null)));
            }
            if op == "append" {
                input.extend([required("relative_path",relative_path()),required("offset",offset()),
                    required("data",rule(Kind::Chunk,"Standard base64, at most 32768 decoded bytes.",true)),
                    required("eof",rule(Kind::Bool,"Publish the completed file only after this chunk is durable.",false))]);
            }
            if op == "retrieve" {
                input.extend([required("relative_path", relative_path()), required("offset", offset()),
                    required("max_bytes", read_size(MAX_READ_BYTES))]);
            }
            (object(input, "Artifact work parameters."), object(config, "Explicit execution choices."))
        }
    };
    Ok(object(vec![
        required("trace_id", rule(Kind::TraceId, "Activity-wide UUID supplied by the initiator.", false)),
        required("protocol", constant(json!("mrc-component"), "Component protocol.")),
        required("version", constant(json!(1), "Component version.")),
        required("operation", constant(json!(op), description)),
        required("input", input), required("config", config),
        optional("request_id", rule(Kind::RequestId, "UTF-8 correlation, at most 256 bytes.", false), None),
        optional("output_targets", rule(Kind::Outputs,"Frozen output selections.",true), Some(json!([]))),
        optional("result_delivery", rule(Kind::Delivery,"Result transport.",false), Some(json!("stdout"))),
    ], "Closed newline-framed request; duplicate object keys are rejected before normalization."))
}
pub fn normalize_request(value: &mut Value) -> Result<()> {
    crate::correlation::required_trace(value)?;
    let op = value.get("operation").and_then(Value::as_str)
        .ok_or(Invalid("missing operation"))?.to_owned();
    request_rule(&op)?.normalize(value)
}


pub fn empty() -> Rule {object(vec![], "Empty object")}

pub fn request_id() -> Rule { rule(Kind::RequestId, "Correlation", false) }
