//! Execute discovery composition; exchanged shape rules are owned by Wire.
pub use protocol::interfaces::execute::{MAX_INPUT_BYTES, DEFAULT_TIMEOUT_SECONDS,
    MAX_TIMEOUT_SECONDS, DISCOVERY_ARGUMENTS, HELP_ARGUMENTS, VERSION_ARGUMENTS,
    TOOL_REQUEST_BYTES, TOOL_DISCOVERY_OUTPUT_BYTES, TOOL_OUTPUT_BYTES,
    normalize_request, valid_name};
use protocol::interfaces::execute::{request_schema, empty_schema};
use serde_json::json;
const OPERATIONS: [&str; 2] = ["describe", "execute"];
pub fn discovery() -> protocol::Discovery {
    let mut contracts = vec![];
    for op in OPERATIONS {
        let mut request = request_schema(op).expect("owned operation");
        let mut policies = request["x-mrc-runtime-constraints"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        policies.push(json!({"id":"one-shot-transport", "duplicate_object_fields":"rejected", "description":"One bounded newline-terminated JSON request without waiting for EOF; incomplete EOF and oversize are session failures before effects. With capture enabled, bounded mrc-execute-capture frames precede the final common JSON product on stdout; success products exit 0; production failures exit 1, rejected CLI/input exits 2, required delivery failure exits 3. Constructed stderr records describe uncertainty, never arbitrary child diagnostics. Byte evidence is base64; inline output is bounded per stdout/stderr stream and flagged when truncated. Selected capture preserves raw exchange bytes with explicit partial failures. No retries. SIGINT/SIGTERM cancellation returns partial evidence and bounded cleanup; settlement is not containment.", "tool_request_max_bytes":TOOL_REQUEST_BYTES, "tool_discovery_output_max_bytes":TOOL_DISCOVERY_OUTPUT_BYTES, "tool_output_max_bytes":TOOL_OUTPUT_BYTES}));
        request["x-mrc-runtime-constraints"] = json!(policies);
        request["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
        let configuration = request["properties"]["config"].clone();
        contracts.push(protocol::Contract {
            owner: Some("execute".into()),
            id: format!("execute.{op}"),
            version: 1,
            invocation: vec!["invoke".into()],
            transport: "stdin-json-line-capture-frames".into(),
            max_input_bytes: MAX_INPUT_BYTES,
            max_output_bytes: Some(crate::output::MAX_RESPONSE_BYTES as u64),
            response: Some(crate::output::schema(op)),
            request,
            configuration,
            execution: Some(serde_json::from_value(crate::records::metadata()).expect("execution metadata")), configuration_location: "request.config".into(),
        });
    }
    for (id, invocation, transport, description) in [
        (
            "describe",
            DISCOVERY_ARGUMENTS.to_vec(),
            "stdout-json",
            "Static discovery v1. No stdin, tools/dependencies, observation, storage or signal setup. Only this exact syntax is accepted.",
        ),
        (
            "help",
            vec![HELP_ARGUMENTS[0]],
            "stdout-text",
            "Usage text without stdin or operational effects; -h is also accepted.",
        ),
        (
            "version",
            vec![VERSION_ARGUMENTS[0]],
            "stdout-text",
            "Build version without stdin or operational effects; -V is also accepted.",
        ),
    ] {
        contracts.push(protocol::Contract {
            owner: Some("execute".into()),
            id: format!("execute.{id}.information"),
            version: 1,
            invocation: invocation.into_iter().map(str::to_owned).collect(),
            transport: transport.into(),
            max_input_bytes: 0,
            max_output_bytes: None,
            response: None,
            request: empty_schema(description),
            configuration: empty_schema("No configuration."),
            execution: None, configuration_location: "request".into(),
        });
    }
    protocol::Discovery { live_interfaces: vec![], discovery_version:2, component:protocol::Component { role: Some(protocol::ComponentRole::Execute), id:"execute".into(),executable:"mrc-execute".into(),version:env!("CARGO_PKG_VERSION").into(),description:"Caller-selected tool discovery and strictly sequential tool execution on the execution host; optional ordered capture transfer, independent of durable storage.".into() },contracts }
}
