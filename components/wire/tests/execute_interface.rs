use mrc_discovery_protocol::{codec, tools::Description, validation::Validate};
use mrc_wire_execute::execute as x;
use serde_json::{Value, json};

fn request() -> Value {
    json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"execute",
        "input":{"calls":[{"id":"call-1","name":"exec","arguments":{"command":"true"}}]},
        "config":{"paths":["/selected/tool"],"tool_config":{"/selected/tool":{"protected":"opaque"}}},
        "request_id":"one","output_targets":[{"id":"errors","socket_path":"/tmp/errors.sock","select":{"kinds":["error"],"components":[]}}]})
}
#[test]
fn caller_and_owner_share_normalized_requests_and_channels() {
    let parsed: x::Request = codec::decode(
        &serde_json::to_vec(&request()).unwrap(),
        x::MAX_INPUT_BYTES as usize,
    )
    .unwrap();
    assert_eq!(parsed.output_targets[0].socket_path, "/tmp/errors.sock");
    assert_eq!(parsed.tool_config["/selected/tool"]["protected"], "opaque");
    let x::Operation::Execute {
        timeout_seconds,
        capture,
        ..
    } = &parsed.operation
    else {
        panic!()
    };
    assert_eq!(*timeout_seconds, x::DEFAULT_TIMEOUT_SECONDS);
    assert!(!capture);
    let encoded = codec::encode(&parsed, x::MAX_INPUT_BYTES as usize).unwrap();
    let owner = x::Request::parse(&encoded).unwrap();
    assert_eq!(
        serde_json::to_value(owner).unwrap(),
        serde_json::from_slice::<Value>(&encoded).unwrap()
    );
}
#[test]
fn all_operations_roundtrip_through_the_same_public_request() {
    for (operation, input, config) in [
        ("describe", json!({}), json!({"paths":[]})),
        (
            "execute",
            json!({"calls":[]}),
            json!({"paths":[],"capture":true}),
        ),
    ] {
        let value = json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":operation,"input":input,"config":config});
        let owner = x::Request::from_value(value).unwrap();
        let bytes = codec::encode(&owner, x::MAX_INPUT_BYTES as usize).unwrap();
        let caller: x::Request = codec::decode(&bytes, x::MAX_INPUT_BYTES as usize).unwrap();
        assert_eq!(
            serde_json::to_value(owner).unwrap(),
            serde_json::to_value(caller).unwrap()
        );
    }
}
#[test]
fn request_rejections_are_shared_not_caller_specific() {
    for mutate in [
        |v: &mut Value| v["version"] = json!(2),
        |v: &mut Value| v["request_id"] = Value::Null,
        |v: &mut Value| v["request_id"] = json!("x".repeat(257)),
        |v: &mut Value| v["error_socket"]["socket_path"] = json!("relative"),
        |v: &mut Value| v["config"]["timeout_seconds"] = json!(3601),
        |v: &mut Value| v["config"]["tool_config"]["/not-selected"] = json!({}),
        |v: &mut Value| v["input"]["calls"][0]["arguments"] = json!([]),
        |v: &mut Value| v["unexpected"] = json!(true),
    ] {
        let mut value = request();
        mutate(&mut value);
        let bytes = serde_json::to_vec(&value).unwrap();
        assert!(x::Request::parse(&bytes).is_err());
        assert!(codec::decode::<x::Request>(&bytes, x::MAX_INPUT_BYTES as usize).is_err());
    }
}
#[test]
fn rejects_nested_duplicates_without_losing_rejected_evidence() {
    let bytes = br#"{"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"operation":"execute","input":{"calls":[]},"config":{"paths":[],"tool_config":{"/tool":{"x":1,"x":2}}}}"#;
    assert!(x::Request::parse(bytes).is_err());
    assert!(codec::decode::<x::Request>(bytes, x::MAX_INPUT_BYTES as usize).is_err());
    let mut value = request();
    value["version"] = json!(2);
    let (result, correlation) = x::Request::parse_invocation(&serde_json::to_vec(&value).unwrap());
    assert!(result.is_err());
    assert_eq!(correlation, None);
}
#[test]
fn shared_discovery_preserves_tool_capture_capability() {
    let description = Description {
        version: 1,
        name: "exec".into(),
        description: "Execute".into(),
        parameters: json!({"type":"object"}),
        capture_directory: true,
        working_directory_config: None,
        host_session_config: None,
        runtime_target: None,
    };
    description.validate().unwrap();
    let value = json!({"descriptions":[description],"catalog":{"registrations":[{"path":"/selected/tool","description":description}]},"exchanges":[],"failure":null});
    let discovery: x::Discovery = serde_json::from_value(value.clone()).unwrap();
    assert!(discovery.descriptions[0].capture_directory);
    assert_eq!(serde_json::to_value(discovery).unwrap(), value);
    let mut bad = description.clone();
    bad.version = 2;
    assert!(bad.validate().is_err());
    bad.version = 1;
    bad.parameters = json!({"type":"array"});
    assert!(bad.validate().is_err());
}

#[test]
fn execute_rejects_legacy_dependency_channels() {
    for field in ["tool_channels", "artifact_channels"] {
        let mut value = request();
        value["config"][field] = json!({});
        assert!(x::Request::from_value(value).is_err());
    }
}

#[test]
fn execute_rejects_artifact_storage_operations_and_configuration() {
    for operation in ["allocate", "index"] {
        let mut value = request();
        value["operation"] = json!(operation);
        value["input"] = json!({});
        assert!(x::Request::from_value(value).is_err());
    }
    for key in ["artifact", "workspace", "preview"] {
        let mut value = request();
        value["config"][key] = json!({});
        assert!(x::Request::from_value(value).is_err());
    }
}
