//! Exec discovery projection and input adapter. Wire owns structural checks;
//! existing-directory and host socket predicates remain component-owned.
use mrc_discovery_protocol::{Component, Contract, Discovery};
use mrc_discovery_protocol::tools::Description;
use serde_json::Value;
use std::path::{Path, PathBuf};

// Component-owned values produced only after definition-driven validation.
// Deserialize performs typed conversion, not a second contract validator.
pub use mrc_wire_shell::tool_exec::Arguments;

pub enum Operation {
    Exec { arguments: Arguments, capture_directory: Option<PathBuf> },
    DescribeTools,
}
pub struct Request {
    pub shell_output: mrc_wire_shell::tool_exec::ShellOutputMode,
    pub trace_id: mrc_discovery_protocol::correlation::TraceId,
    pub output_targets:Vec<mrc_discovery_protocol::output::Target>,
    pub result_delivery:mrc_discovery_protocol::output::ResultDelivery,
    pub call_id: String,
    pub operation: Operation,
}

pub const INPUT_LIMIT: usize = 1_048_576;
// Two 1 MiB excerpts can each expand sixfold under JSON control-character escaping.
pub const OUTPUT_LIMIT: usize = 16_777_216;

use mrc_wire_shell::tool_exec::DESCRIPTION;

pub fn tool_description() -> Description {
    Description {
        version: 1,
        name: "exec".into(),
        description: DESCRIPTION.into(),
        parameters: mrc_wire_shell::tool_exec::arguments_schema(),
        capture_directory: true, working_directory_config: Some("default_cwd".into()), host_session_config: None, runtime_target: None,
    }
}
use mrc_wire_shell::tool_exec::response_schema;

pub fn discovery() -> Discovery {
    Discovery {
        live_interfaces: vec![],
        discovery_version: 2,
        component: Component { role: Some(mrc_discovery_protocol::ComponentRole::Tool),
            id: "exec".into(),
            executable: "mrc-tool-exec".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            description: DESCRIPTION.into(),
        },
        contracts: ["exec", "describe_tools"].into_iter().map(|op| Contract {
            owner: Some("exec".into()),
            id: format!("exec.{op}"), version: 1, invocation: vec!["invoke".into()],
            transport: "stdin-json-line".into(), max_input_bytes: INPUT_LIMIT as u64,
            max_output_bytes: Some(OUTPUT_LIMIT as u64), response: Some(response_schema(op)), request: mrc_wire_shell::tool_exec::request_schema(op),
            configuration: mrc_wire_shell::tool_exec::configuration_schema(op),
            execution: Some(serde_json::from_value(crate::records::metadata()).expect("execution metadata")), configuration_location: "request.config".into(),
        }).collect(),
    }
}
// Wire owns structural admission; existing-directory probes remain tool-owned.
pub fn decode(bytes: &[u8]) -> Result<Request, (String, &'static str, Option<mrc_discovery_protocol::correlation::TraceId>)> {
    decode_detailed(bytes).map_err(|(id, code, trace, _)| (id, code, trace))
}

type Rejection = (String, &'static str, Option<mrc_discovery_protocol::correlation::TraceId>, Option<String>);
pub fn decode_detailed(bytes: &[u8]) -> Result<Request, Rejection> {
    use mrc_discovery_protocol::{codec, validation::Validate};
    use mrc_wire_shell::tool_exec;
    let value = codec::decode_value(bytes, INPUT_LIMIT).map_err(|_| (String::new(), "invalid_request", None, None))?;
    let trace = value.get("trace_id").and_then(Value::as_str).and_then(|s| mrc_discovery_protocol::correlation::TraceId::parse(s).ok());
    let id = value.get("request_id").and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= mrc_discovery_protocol::message::MAX_REQUEST_ID_BYTES)
        .unwrap_or_default().to_owned();
    if !value.get("operation").and_then(Value::as_str).is_some_and(|op|matches!(op,"exec"|"describe_tools")) {
        return Err((id.clone(), "invalid_request", trace, None));
    }
    if !value.get("input").is_some_and(Value::is_object) {return Err((id.clone(), "invalid_arguments", trace, Some("Expected an object of arguments.".into())));}
    if value["operation"] == "exec" {
        let envelope = tool_exec::parse_detailed(value).map_err(|(code, message)| (id.clone(), code, trace, Some(message)))?.into_inner();
        return Ok(Request { shell_output: envelope.config.shell_output, trace_id: envelope.trace_id, call_id: id, output_targets:envelope.output_targets,result_delivery:envelope.result_delivery,
            operation: Operation::Exec { arguments: envelope.input, capture_directory: envelope.config.capture_directory } });
    }
    let envelope: mrc_discovery_protocol::component::Request<Value, Value> = serde_json::from_value(value)
        .map_err(|_| (id.clone(), "invalid_request", trace, None))?;
    envelope.validate().map_err(|_| (id.clone(), "invalid_request", trace, None))?;
    if !envelope.input.as_object().is_some_and(|v|v.is_empty())
        || !envelope.config.as_object().is_some_and(|v|v.is_empty()) { return Err((id.clone(), "invalid_request", trace, None)); }
    Ok(Request { shell_output: Default::default(), trace_id: envelope.trace_id, call_id: id, operation: Operation::DescribeTools, output_targets:envelope.output_targets,result_delivery:envelope.result_delivery })
}
pub fn capture_paths(directory: &Path) -> [PathBuf; 2] {
    ["stdout.bin", "stderr.bin"].map(|name| directory.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn publication_mode_is_trusted_configuration_not_model_arguments() {
        let mut value = json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","request_id":"config","operation":"exec","input":{"command":"true","cwd":"/","max_output_bytes":1},"config":{}});
        assert_eq!(decode(&serde_json::to_vec(&value).unwrap()).unwrap().shell_output, mrc_wire_shell::tool_exec::ShellOutputMode::Sampled);
        value["config"]["shell_output"] = json!("full");
        assert_eq!(decode(&serde_json::to_vec(&value).unwrap()).unwrap().shell_output, mrc_wire_shell::tool_exec::ShellOutputMode::Full);
        value["config"]["shell_output"] = json!("unknown");
        assert!(decode(&serde_json::to_vec(&value).unwrap()).is_err());
        value["config"] = json!({});
        value["input"]["shell_output"] = json!("full");
        assert!(decode(&serde_json::to_vec(&value).unwrap()).is_err());
    }
    #[test]
    fn shared_decoder_rejects_nested_duplicates_before_effects() {
        let raw = br#"{"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"exec","input":{"command":"true","command":"false","cwd":"/","timeout_seconds":1,"max_output_bytes":1},"config":{}}"#;
        assert!(matches!(decode(raw), Err((_, "invalid_request", _))));
    }
    #[test]
    fn host_directory_availability_is_not_protocol_admission() {
        let cwd = tempfile::tempdir().unwrap();
        let missing = cwd.path().join("not-created");
        let arguments: Arguments = serde_json::from_value(json!({"command":"true", "cwd":missing,
            "timeout_seconds":1,"max_output_bytes":1})).unwrap();
        assert!(mrc_discovery_protocol::validation::Validate::validate(&arguments).is_ok());
        let value = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"operation":"exec", "input":arguments, "config":{}});
        assert!(decode(&serde_json::to_vec(&value).unwrap()).is_ok());
    }
    #[test]
    fn boundary_produces_owned_values_and_only_declared_defaults() {
        let cwd = tempfile::tempdir().unwrap();
        let value = json!({"protocol":"mrc-component","trace_id":"12345678-1234-4234-8234-123456789abc","version":1,"request_id":"normalized","operation":"exec","config":{},
            "input":{"command":"printf normalized","cwd":cwd.path(),
                "timeout_seconds":7,"max_output_bytes":123}});
        let normalized = decode(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(normalized.call_id, "normalized");
        let Operation::Exec { arguments, capture_directory } = normalized.operation else { panic!("exec expected") };
        assert_eq!(arguments.command, "printf normalized");
        assert_eq!(arguments.cwd.as_deref(), Some(cwd.path()));
        assert_eq!(arguments.timeout_seconds, 7);
        assert_eq!(arguments.max_output_bytes, 123);
        assert!(capture_directory.is_none());
        assert!(normalized.output_targets.is_empty());
        assert_eq!(discovery().contracts[0].request["properties"]
            ["config"]["properties"]["capture_directory"]["default"], Value::Null);
        for field in ["command", "cwd", "max_output_bytes"] {
            let mut missing = value.clone();
            missing["input"].as_object_mut().unwrap().remove(field);
            assert!(matches!(decode(&serde_json::to_vec(&missing).unwrap()),
                Err((_, "invalid_arguments", _))));
        }
    }
}
