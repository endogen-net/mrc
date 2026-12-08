use mrc_discovery_protocol::interfaces::state;
use serde_json::json;

#[test]
fn timeout_default_override_and_schema_agree() {
    let base = json!({"protocol":"mrc-component","version":1,
        "trace_id":"12345678-1234-4234-8234-123456789abc",
        "operation":"database_status","input":{},"config":{"database_path":"/tmp/state.sqlite"}});
    let schema = state::request_schema();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&base));
    assert_eq!(state::Request::parse(base.clone()).unwrap().busy_timeout_ms, 10_000);
    for timeout in [0, 100, 10_000, 2_147_483_647u32] {
        let mut raw = base.clone();
        raw["config"]["busy_timeout_ms"] = json!(timeout);
        assert!(validator.is_valid(&raw));
        assert_eq!(state::Request::parse(raw).unwrap().busy_timeout_ms, timeout);
    }
    for invalid in [json!(-1), json!(2_147_483_648u64), json!(null), json!(1.5), json!("1000")] {
        let mut raw = base.clone();
        raw["config"]["busy_timeout_ms"] = invalid;
        assert!(!validator.is_valid(&raw));
        assert!(state::Request::parse(raw).is_err());
    }
}
