use mrc_discovery_protocol::{component::Request,validation::Validate};
use serde_json::{Value,json};
#[test]
fn omitted_outputs_are_empty_and_require_no_listener() {
 let value=json!({"protocol":"mrc-component","version":1,"trace_id":"550e8400-e29b-41d4-a716-446655440000","operation":"invoke","input":{},"config":{}});
 let request:Request<Value,Value>=serde_json::from_value(value).unwrap();request.validate().unwrap();assert!(request.output_targets.is_empty());
}
