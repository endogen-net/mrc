use mrc_discovery_protocol::interfaces::state;
use serde_json::json;

#[test]
fn state_exposes_only_read_only_queue_export_not_active_queue_actions() {
 let mut v=json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","config":{"database_path":"/state.sqlite"}});v["operation"]=json!("queue_storage");v["input"]=json!({"goal":"id","action":{"kind":"read","limit":1}});assert!(state::Request::parse(v.clone()).is_err());
 v["operation"]=json!("database_export_queues");v["input"]=json!({"limit":10});assert!(state::Request::parse(v.clone()).is_ok());assert!(jsonschema::validator_for(&state::request_schema()).unwrap().is_valid(&v));assert!(state::response_schema()["x-mrc-operation-results"].get("database_export_queues").is_some());
}
