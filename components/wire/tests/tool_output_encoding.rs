use mrc_wire_shell::tool_exec;
use mrc_wire_management::tool_host;
use mrc_discovery_protocol::schemas;
use serde_json::json;

#[test]
fn excerpt_encoding_is_explicit_in_decoding_and_generated_schema() {
    let schema=schemas::generated::<tool_exec::Excerpt>();
    let validator=jsonschema::validator_for(&schema).unwrap();
    for encoding in ["utf-8","base64"] {
        let value=json!({"encoding":encoding,"data":"","truncated":false});
        assert!(serde_json::from_value::<tool_exec::Excerpt>(value.clone()).is_ok());
        assert!(validator.is_valid(&value));
    }
    let bad=json!({"encoding":"unknown","data":"","truncated":false});
    assert!(serde_json::from_value::<tool_exec::Excerpt>(bad.clone()).is_err());
    assert!(!validator.is_valid(&bad));
}
#[test]
fn host_discovery_describes_operation_rejection() {
    let result=json!({"result_complete":false,"error":{"code":"invalid_request","message":"explicit activity reference required"}});
    let schema=tool_host::response_schema()["x-mrc-operation-rejection"].clone();
    assert!(jsonschema::validator_for(&schema).unwrap().is_valid(&result));
    assert!(serde_json::from_value::<tool_host::RejectedResult>(result).is_ok());
}
