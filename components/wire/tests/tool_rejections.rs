use mrc_wire_shell::tool_exec;
use mrc_wire_files::tool_files;
use mrc_wire_routing::tool_runtime;
use mrc_wire_knowledge::tool_understanding;
use serde_json::{Value, json};

fn product(result: Value) -> Value {
    json!({"protocol":"mrc-component","version":1,
        "trace_id":"12345678-1234-4234-8234-123456789abc",
        "request_id":"rejected-call","result":result})
}
fn accepts(schema: Value, result: Value) {
    let validator = jsonschema::validator_for(&schema).unwrap();
    let value = product(result);
    assert!(validator.is_valid(&value), "{}", validator.iter_errors(&value)
        .map(|e| e.to_string()).collect::<Vec<_>>().join("\n"));
    let mut wrong = value;
    wrong["result"]["unexpected"] = json!(true);
    assert!(!validator.is_valid(&wrong), "rejection remains a closed owner schema");
}
#[test]
fn runtime_declares_pre_dispatch_rejection_products() {
    accepts(tool_runtime::response_schema(), json!({"result_complete":false,
        "error":{"code":"invalid_request","message":"Goal endpoint is not configured"}}));
}
#[test]
fn understanding_declares_pre_dispatch_rejection_products() {
    accepts(tool_understanding::response_schema(), json!({"result_complete":false,
        "error":{"code":"invalid_request","message":"invalid config"}}));
}
#[test]
fn exec_declares_no_capture_pre_dispatch_rejection_products() {
    accepts(tool_exec::response_schema("exec"), json!({"result_complete":false,"operation_status":"failed",
        "error":{"code":"invalid_request","message":"invalid exec input"}}));
}
#[test]
fn files_discovery_can_reject_configuration_without_inventing_discovery_data() {
    accepts(tool_files::response_schema("describe_tools"), json!({"is_error":true,
        "error":{"code":"invalid_request","message":"invalid files config"},
        "effects":{"applied":[],"unapplied":[],"unchanged":[],"cleanup_pending":[],"durability_unconfirmed":[]}}));
}
