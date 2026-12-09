use mrc_discovery_protocol as protocol;
use mrc_wire_management::tool_host::{Request, MAX_REQUEST};
use serde_json::{json, Value};
const TRACE: &str = "12345678-1234-4234-8234-123456789abc";
#[test]
fn inspection_requires_a_valid_explicit_target_snapshot() {
    use mrc_wire_host::host;
    use mrc_wire_management::tool_host::ActivityResult;
    use protocol::validation::Validate;
    let raw = json!({"type":"activity","activity":{"invocation_id":TRACE,"session_id":"g","state":"running","result":null},"output_targets":[]});
    serde_json::from_value::<ActivityResult>(raw.clone()).unwrap().validate().unwrap();
    let mut host_reply=raw.clone();host_reply["queued"]=json!(false);host_reply["execution"]=json!({"unit_id":TRACE,"coordinator":false,"order":1});
    let response = json!({"protocol":"mrc-host","request_id":"12345678-1234-4234-8234-123456789abc","version":host::VERSION,"trace_id":TRACE,"reply":host_reply});
    serde_json::from_value::<host::Response>(response).unwrap().validate().unwrap();
    let mut missing = raw.clone();missing.as_object_mut().unwrap().remove("output_targets");
    assert!(serde_json::from_value::<ActivityResult>(missing).is_err());
    let mut bad = raw;
    bad["output_targets"] = json!([{"id":"r","socket_path":"relative.sock","select":{"kinds":["data"],"components":[]}}]);
    assert!(serde_json::from_value::<ActivityResult>(bad).unwrap().validate().is_err());
}
#[test]
fn session_execution_matches_the_host_and_rejects_cross_session_activity() {
    use mrc_wire_host::host;
    use mrc_wire_management::tool_host::ActivityResult;
    use protocol::validation::Validate;
    let mut result = json!({"type":"session_execution","session_id":"s","unit_id":TRACE,"control_target":TRACE,
        "interactions":[{"invocation_id":TRACE,"session_id":"s","state":"running","result":null}]});
    Request::parse(request("host_session_execution", json!({"session_id":"s"})), false).unwrap();
    for valid in [true, false] {
        if !valid {result["interactions"][0]["session_id"] = json!("another-session");}
        let response = json!({"protocol":"mrc-host","request_id":TRACE,"version":host::VERSION,"trace_id":TRACE,"reply":result});
        assert_eq!(serde_json::from_value::<ActivityResult>(result.clone()).unwrap().validate().is_ok(),valid);
        assert_eq!(serde_json::from_value::<host::Response>(response).unwrap().validate().is_ok(),valid);
    }
}
fn request(operation: &str, input: Value) -> Value {
    json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,
        "operation":operation,"input":input,"config":{
            "runtime_gate":{"adapter_binary":"/bin/adapter","socket_path":"/gate.sock"},
            "host":{"host_socket_path":"/host/control.sock"}}})
}
#[test]
fn protected_bindings_are_never_model_arguments() {
    for field in ["host", "runtime_gate", "host_socket_path", "current_activity_id", "timeout_seconds", "command"] {
        let mut raw = request("activity_cancel", json!({"invocation_id":TRACE}));
        raw["input"][field] = json!("override");
        assert!(Request::parse(raw, false).is_err(), "{field}");
    }
}
#[test]
fn current_requires_explicit_trusted_binding_not_goal_or_trace_inference() {
    let mut raw = request("activity_cancel", json!({}));
    assert!(Request::parse(raw.clone(), false).is_err());
    raw["config"]["host"]["current_activity_id"] = json!(TRACE);
    assert!(Request::parse(raw, false).is_ok());
    assert!(Request::parse(request("activity_inspect", json!({"invocation_id":TRACE})), false).is_ok());
}
#[test]
fn list_has_native_host_bounds_and_rejects_extra_fields() {
    for limit in [0, 17] { assert!(Request::parse(request("activity_list", json!({"limit":limit})), false).is_err()); }
    assert!(Request::parse(request("activity_list", json!({"session_id":"goal", "limit":16})), false).is_ok());
    assert!(Request::parse(request("activity_list", json!({"session_id":""})), false).is_err());
}
#[test]
fn missing_gate_never_selects_a_direct_host_fallback() {
    let mut raw = request("activity_list", json!({}));
    raw["config"] = raw["config"]["host"].clone();
    assert!(Request::parse(raw.clone(), false).is_err());
    assert!(Request::parse(raw, true).is_ok());
    let discovery = json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,
        "operation":"describe_tools","input":{},"config":{}});
    assert!(Request::parse(discovery, true).is_err());
}
#[test]
fn configuration_is_strict_and_bounded() {
    for field in ["host_socket_path", "timeout_seconds"] {
        let mut raw = request("activity_list", json!({}));
        raw["config"]["host"][field] = if field == "timeout_seconds" { json!(0) } else { json!("relative.sock") };
        assert!(Request::parse(raw, false).is_err());
    }
    let mut raw = request("activity_list", json!({}));
    raw["config"]["extra"] = json!(true);
    assert!(Request::parse(raw, false).is_err());
}
#[test]
fn duplicate_fields_are_rejected_by_common_codec() {
    let bytes = format!("{{\"protocol\":\"mrc-component\",\"version\":1,\"trace_id\":\"{TRACE}\",\"operation\":\"activity_cancel\",\"input\":{{\"invocation_id\":\"{TRACE}\",\"invocation_id\":\"{TRACE}\"}},\"config\":{{}}}}");
    assert!(protocol::codec::decode_value(bytes.as_bytes(), MAX_REQUEST).is_err());
}
