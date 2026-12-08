use mrc_discovery_protocol::{codec, interfaces::runtime_gate as gate};
use serde_json::{json, Value};

#[test]
fn optional_execution_budget_and_explicit_policy_are_not_clamped() {
    let base = json!({"protocol":"mrc-runtime-gate","version":gate::VERSION,"id":"call","target":"owner","request":{
        "protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":"opaque","input":{},"config":{}}});
    let decode = |value: &Value| codec::decode::<gate::Request>(&serde_json::to_vec(value).unwrap(), gate::REQUEST_BYTES);
    assert_eq!(decode(&base).unwrap().timeout_seconds, None);
    for duration in [json!(null), json!(1), json!(7200), json!(86400)] {
        let mut value = base.clone();
        value["timeout_seconds"] = duration;
        assert!(decode(&value).is_ok());
    }
    for duration in [json!(0), json!(-1), json!("15"), json!(u64::MAX)] {
        let mut value = base.clone();
        value["timeout_seconds"] = duration;
        assert!(decode(&value).is_err());
    }
    let mut legacy = base;
    legacy["version"] = json!(2);
    assert!(decode(&legacy).is_err());
    let mut config: gate::Config = codec::decode(&serde_json::to_vec(&json!({
        "socket_path":"/tmp/gate", "targets":{}, "max_connections":1
    })).unwrap(), gate::REQUEST_BYTES).unwrap();
    assert_eq!(config.max_timeout_seconds, None);
    assert!(config.admit_timeout(None).is_ok());
    assert!(config.admit_timeout(Some(86400)).is_ok());
    config.max_timeout_seconds = Some(7200);
    assert!(config.admit_timeout(None).is_err());
    assert!(config.admit_timeout(Some(7201)).is_err());
    assert!(config.admit_timeout(Some(7200)).is_ok());
    assert_eq!(config.max_timeout_seconds, Some(7200));
}
