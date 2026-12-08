//! Artifact discovery projection and host socket checks.
//! Wire owns request normalization and structural validation.
use crate::error::Result;
use mrc_discovery_protocol::{Component, Contract, Discovery};
use serde_json::{Value, json};

pub const MAX_METADATA_BYTES: usize = 33_554_432;
/// Cumulative charged allocations for scan and index construction (128 MiB).
pub const MAX_ACCUMULATION_BYTES: usize = 4 * MAX_METADATA_BYTES;
pub const MAX_DEPTH: usize = 256;
pub const MAX_REQUEST_BYTES: usize = 65_536;
pub const MAX_RESPONSE_BYTES: usize = 16_777_216;
pub const MAX_REQUEST_ID_BYTES: usize = 256;
pub const MAX_READ_BYTES: usize = 1_048_576;
pub const TOOL_MAX_READ_BYTES: usize = 4096;
pub const PREVIEW_SAMPLE_BYTES: usize = 4096;
pub const PREVIEW_CHAR_LIMIT: usize = 100;
pub const MAX_OFFSET: u64 = i64::MAX as u64;
pub const TOOL_DESCRIPTION: &str = "Read retained artifact bytes, including prior tool protocol responses. Returns base64 bytes with bytes_read, offset, eof, truncated and read_error. Page by adding bytes_read to offset. Files may change. Errors are explicit observations, not empty successful reads.";

pub use mrc_discovery_protocol::interfaces::artifact::{Rule, relative_path, offset, read_size, preview, store_root, retrieval_arguments};
use mrc_discovery_protocol::interfaces::artifact::{artifact_id, empty};
const OPS: [&str; 7] = ["append","allocate", "index", "refresh", "retrieve", "artifact_retrieve", "describe_tools"];
pub fn request_rule(op: &str) -> Result<Rule> {
    Ok(mrc_discovery_protocol::interfaces::artifact::request_rule(op)?)
}


fn schema(rule: Rule) -> Value {
    let mut schema = rule.schema();
    schema["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
    schema["x-mrc-errors"] = json!(ERRORS.iter().map(|(code, message)| json!({"code":code,"message":message})).collect::<Vec<_>>());
    schema
}
pub fn request_schema() -> Value {
    json!({"$schema":"https://json-schema.org/draft/2020-12/schema", "oneOf":OPS.map(|op| request_rule(op).unwrap().schema()),
        "x-mrc-errors":ERRORS.iter().map(|(code, message)| json!({"code":code,"message":message})).collect::<Vec<_>>(),
        "x-mrc-filesystem-limits":{"metadata_bytes":MAX_METADATA_BYTES,"directory_depth":MAX_DEPTH,"accumulation_bytes":MAX_ACCUMULATION_BYTES,
            "accumulation_accounting":"Cumulative directory names, nodes and issues charge 256 bytes overhead plus owned payload; index entries, issues, and stored/observed symlink records charge 256 bytes plus JSON size. Exhaustion returns metadata_limit without publishing a truncated index."}})
}
pub use mrc_discovery_protocol::interfaces::artifact::response_schema;

pub fn discovery() -> Discovery {
    let mut contracts = Vec::new();
    for (id, args, transport) in [
        ("artifact.invoke", vec!["invoke"], "stdin-json-lines-one-shot"),
    ] {
        contracts.push(Contract {
            owner: Some("artifact".into()),
            id: id.into(), version: 1, invocation: args.into_iter().map(String::from).collect(),
            transport: transport.into(), max_input_bytes: MAX_REQUEST_BYTES as u64,
            max_output_bytes: Some(MAX_RESPONSE_BYTES as u64), response: Some(response_schema(None)), request: request_schema(),
            configuration: schema(empty()), execution: Some(execution()), configuration_location: "request".into(),
        });
    }
    for op in OPS {
        let request = request_rule(op).unwrap();
        contracts.push(Contract {
            owner: Some("artifact".into()),
            id: if op == "artifact_retrieve" { "artifact.tool-retrieve".into() } else { format!("artifact.{op}") },
            version: 1, invocation: vec!["invoke".into()], transport: "stdin-json-lines-one-shot".into(),
            max_input_bytes: MAX_REQUEST_BYTES as u64, max_output_bytes: Some(MAX_RESPONSE_BYTES as u64), response: Some(response_schema(Some(op))),
            configuration: schema(request.subset(&["config", "output_targets", "result_delivery"], "Request-owned configuration.")),
            request: schema(request), execution: Some(execution()), configuration_location: "request".into(),
        });
    }
    for (id, args, transport) in [
        ("artifact.discovery", vec!["describe", "--json"], "stdout-json"),
        ("artifact.help", vec!["--help"], "stdout-text"),
        ("artifact.version", vec!["--version"], "stdout-text"),
    ] {
        contracts.push(Contract {
            owner: Some("artifact".into()),
            id: id.into(), version: 1, invocation: args.into_iter().map(String::from).collect(),
            transport: transport.into(), max_input_bytes: 0, max_output_bytes: None, response: None,
            request: schema(empty()), configuration: schema(empty()), execution: None, configuration_location: "argv".into(),
        });
    }
    Discovery { live_interfaces: vec![], discovery_version: 2, component: Component { role: Some(mrc_discovery_protocol::ComponentRole::Artifact), id: "mrc-artifact".into(), executable: "mrc-artifact".into(), version: env!("CARGO_PKG_VERSION").into(), description: "Artifact allocation, retained directory trees, observed indexes/previews and bounded retrieval. Common outcomes; SIGINT/SIGTERM request cooperative shutdown between filesystem units. Blocking host I/O may delay settlement. Mutable by convention; no provenance or domain interpretation.".into() }, contracts }
}

/// Component-owned codes and safe machine messages; shared by Output and discovery.
pub const ERRORS: &[(&str, &str)] = &[
    ("output_encode_failed", "Artifact product violates its wire contract"),
    ("input_read_failed", "required artifact input could not be read"),
    ("signal_setup_failed", "artifact cancellation handlers could not be installed"),
    ("output_delivery_failed", "required artifact output could not be delivered"),
    ("invalid_json", "invalid artifact JSON"),
    ("invalid_request", "invalid artifact request"),
    ("io_error", "artifact filesystem operation failed"),
    ("index_incomplete", "required index work was incomplete"),
    ("read_failed", "required file read failed"),
    ("metadata_invalid", "stored artifact metadata is invalid"),
    ("depth_limit", "directory depth limit reached"),
    ("metadata_limit", "artifact metadata size or accumulation limit reached"),
    ("response_limit", "serialized artifact response exceeds the declared byte bound; result payload omitted"),
    ("cancelled", "artifact operation cancelled"),
    ("cleanup_failed", "required artifact cleanup failed"),
];
pub fn error_message(code: &str) -> &'static str {
    ERRORS.iter().find(|(c, _)| *c == code).expect("declared artifact error code").1
}

pub const MAX_RECORD_BYTES: usize = 8192;
// Deliberate safe record details: retain identities and effect flags/counts, never
// file bytes/previews, submitted paths, symlink targets or arbitrary OS diagnostics.
pub fn safe_effects(result: &Value) -> Value {
    let mut details = serde_json::Map::new();
    for field in ["artifact_id","root_creation_attempted","root_created","allocation_initialized","allocation_removed",
        "index_published","symlink_operations_completed","symlink_metadata_published","entries_observed",
        "metadata_name","metadata_published","metadata_durable","temporary_removed"] {
        if let Some(value) = result.get(field) { details.insert(field.into(), value.clone()); }
    }
    if result.get("cleanup_error").is_some() { details.insert("cleanup_failed".into(), json!(true)); }
    Value::Object(details)
}
pub fn message_schema() -> Value {
    let mut details = json!({"artifact_id":artifact_id().schema(),"metadata_name":{"enum":["index.json","symlinks.json"]}});
    for field in ["root_creation_attempted","root_created","allocation_initialized","allocation_removed","index_published",
        "symlink_metadata_published","metadata_published","metadata_durable","temporary_removed","cleanup_failed"] {
        details[field] = json!({"type":"boolean"});
    }
    for field in ["symlink_operations_completed","entries_observed"] { details[field] = json!({"type":"integer","minimum":0}); }
    mrc_discovery_protocol::report::component_schema("mrc-artifact")
}
pub fn execution() -> mrc_discovery_protocol::execution::ExecutionContract {
    use mrc_discovery_protocol::execution::{ExecutionContract, Exits, Records, Budgets};
    ExecutionContract { requests_per_process:1,
        exits:Exits { success:0, production_failure:1, input_rejection:2, delivery_failure:3 },
        messages:mrc_discovery_protocol::execution::ReportStream::new(),
        observations:Some(Records { schema:observation_schema(), max_record_bytes:4096, max_records:3, max_total_bytes:12291 }),
        budgets:Budgets { required_delivery_ms:5000, cleanup_ms:None, optional_connect_ms:0, optional_write_ms:200, optional_buffer_bytes:35651584+65536,
            lifecycle:json!({"cancellation":"Poll input at 50ms; cooperative checks between filesystem units. Blocking host filesystem I/O cannot guarantee bounded settlement.",
                "partial_effects":"Nonzero output is explicitly incomplete evidence; error details retain safe identity, publication/durability/cleanup flags and counts. No rollback inferred from delivery failure.",
                "optional_delivery":"Observation connect+hello <=100ms, events immediate; separate error socket one immediate nonblocking connect/send, no wait/retry; no stderr capture."}) }
    }
}

pub fn observation_schema() -> Value {
    let mut codes = vec![Value::Null];
    codes.extend(ERRORS.iter().map(|(code,_)|json!(code)));
    let fields = json!({"event":{"enum":["started","outcome"]},"operation_index":{"const":1},
        "operation":{"enum":OPS},"status":{"enum":["completed","failed","cancelled","limit"]},
        "error_code":{"enum":codes}});
    mrc_discovery_protocol::schemas::component_observations("mrc-artifact", json!({"type":"object","additionalProperties":false,"properties":fields,
        "required":["event","operation_index","operation"],"if":{"properties":{"event":{"const":"outcome"}}},
        "then":{"required":["status","error_code"]},"else":{"not":{"anyOf":[{"required":["status"]},{"required":["error_code"]}]}}}))
}
