use mrc_discovery_protocol::{codec, validation::Validate};
use mrc_wire_context::context;
use mrc_wire_execute::execute;
use mrc_wire_session::run;
use serde_json::{Value,json};
fn decode<T:serde::de::DeserializeOwned+Validate>(result:&Value)->bool {
 codec::decode::<T>(&serde_json::to_vec(&json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":result})).unwrap(), 4096).is_ok()
}
#[test]
fn named_products_validate_payloads_without_an_extra_consumer_call() {
 let run=json!({"result_complete":true,"run_id":"0".repeat(32),"texts":["answer"],"turns":1,"tool_calls_completed":0});
 assert!(decode::<run::Product>(&run));
 let mut bad=run.clone();bad["turns"]=json!(0);assert!(!decode::<run::Product>(&bad));
 // Incomplete evidence is still a valid shape, not a claim of completion.
 bad["result_complete"]=json!(false);assert!(decode::<run::Product>(&bad));
 let execute=json!({"status":"completed","result_complete":true});
 assert!(decode::<execute::Product>(&execute));
 let mut bad=execute;bad["result_complete"]=json!(false);assert!(!decode::<execute::Product>(&bad));
 let context=json!({"instructions":"","history":[{"type":"message","message":{"role":"user","content":"hello"}}],
   "sources":{"scope_id":"scope","policies":[],"consolidation":null,"history":{"after_ordinal":0,"through_ordinal":0,"complete":true,"interactions":[]}},
   "budget":{"unit":"serialized_utf8_bytes","limit":1024,"used":64,"source_bytes":0},
   "replay":{"format":"openai_responses_v1","excluded_developer_messages":0,"excluded_readable_reasoning":0,"excluded_interactions":[]}});
 assert!(decode::<context::Product>(&context));
 for (pointer,value) in [("/sources/history/complete",json!(false)),("/budget/limit",json!(0)),("/history/0/message/role",json!("developer")),("/sources/scope_id",json!("λ".repeat(129))), ("/replay/format",json!("other"))] {
  let mut bad=context.clone();*bad.pointer_mut(pointer).unwrap()=value;
  assert!(!decode::<context::Product>(&bad),"{pointer}");
 }
 let mut bad=context;bad["history"]=json!([{"type":"tool_result","id":"call"}]);
 assert!(!decode::<context::Product>(&bad));
 bad["history"][0]["output"]=Value::Null;assert!(decode::<context::Product>(&bad));
}
#[test]
fn generated_context_result_schema_matches_structural_checks() {
 let schema=context::response_schema();
 let validator=jsonschema::validator_for(&schema).unwrap();
 let fixture=json!({"trace_id":"550e8400-e29b-41d4-a716-446655440000","protocol":"mrc-component","version":1,"result":{
  "instructions":"","history":[{"type":"tool_result","id":"call","output":null}],
  "sources":{"scope_id":"scope","policies":[],"consolidation":null,"history":{"after_ordinal":0,"through_ordinal":0,"complete":true,"interactions":[]}},
  "budget":{"unit":"serialized_utf8_bytes","limit":1024,"used":64,"source_bytes":0},
  "replay":{"format":"openai_responses_v1","excluded_developer_messages":0,"excluded_readable_reasoning":0,"excluded_interactions":[]}}});
 assert!(validator.is_valid(&fixture), "{:?}", validator.iter_errors(&fixture).collect::<Vec<_>>());
 for (pointer,value) in [("/result/budget/used",json!(0)),("/result/replay/format",json!("other")),("/result/sources/history/complete",json!(false))] {
  let mut bad=fixture.clone();*bad.pointer_mut(pointer).unwrap()=value;assert!(!validator.is_valid(&bad));
 }
 let mut bad=fixture;bad["result"]["history"][0].as_object_mut().unwrap().remove("output");assert!(!validator.is_valid(&bad));
}

#[test]
fn context_exclusion_metadata_is_explicit_and_bounded() {
 let value=json!({"id":"failed-entry","reason":"not_completed"});
 let schema=mrc_discovery_protocol::schemas::generated::<context::ExcludedInteraction>();
 let validator=jsonschema::validator_for(&schema).unwrap();
 assert!(validator.is_valid(&value));
 for invalid in [json!({"id":"","reason":"not_completed"}),
     json!({"id":"entry","reason":"repair"}), json!({"id":"entry"})] {
  assert!(!validator.is_valid(&invalid));
 }
}
