use mrc_wire_management::tool_state;
use serde_json::{Value,json};
fn request(op:&str,input:Value)->Value{json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","operation":op,"input":input,"config":{"runtime_gate":{"adapter_binary":"/adapter","socket_path":"/gate.sock"},"state":{"database_path":"/state.sqlite"}}})}
#[test]
fn discovery_schemas_match_read_only_requests(){
 let schema=jsonschema::validator_for(&tool_state::request_schema()).unwrap();
 for (op,input) in [
  ("state_interaction_calls",json!({"view":"changes","interaction_id":"i","from":4,"through":10})),
  ("state_interaction_calls",json!({})),
  ("state_history_index",json!({"scope_id":"s","offset":0})),
  ("state_history_read",json!({"scope_id":"s","limit":100,"actor":{"kind":"model","id":"tester"}})),
  ("state_interaction_get",json!({"interaction_id":"i","include_evidence":true})),
  ("state_trace_read",json!({"trace_id":"12345678-1234-4234-8234-123456789abc","after_id":"previous"})),
 ] {
  let raw=request(op,input);assert!(schema.is_valid(&raw),"{raw}");assert!(tool_state::Request::parse(raw.clone()).is_ok());
  let mut bad=raw;bad["input"]["database_path"]=json!("/override");assert!(!schema.is_valid(&bad));assert!(tool_state::Request::parse(bad).is_err());
 }
 for raw in [request("state_history_read",json!({"scope_id":"s","limit":0})),request("state_history_read",json!({"scope_id":"s","limit":101})),request("state_interaction_settle",json!({}))] {assert!(!schema.is_valid(&raw));assert!(tool_state::Request::parse(raw).is_err());}
 let mut discovery=request("describe_tools",json!({}));discovery["config"]=json!({});assert!(schema.is_valid(&discovery));assert!(tool_state::Request::parse(discovery).is_ok());
}
#[test]
fn result_catalog_includes_scope_allocation_not_history_mutations(){
 let schema=tool_state::response_schema();let results=schema["x-mrc-operation-results"].as_object().unwrap();assert_eq!(results.len(),10);
 assert!(results.contains_key("scope_create"));assert!(!results.contains_key("state_interaction_settle"));
 for name in ["state_history_index","state_history_read","state_interaction_get","state_trace_read"] {jsonschema::validator_for(&results[name]).unwrap();}
}

#[test]
fn bounded_read_schemas_match_parser_and_result_contracts() {
 use mrc_wire_session::state as s;
 use mrc_discovery_protocol::validation::Validate;
 let schema=jsonschema::validator_for(&tool_state::request_schema()).unwrap();
 for (op,input) in [
  ("state_history_list",json!({"scope_id":"s","limit":100,"actor":{"kind":"user"}})),
  ("state_trace_list",json!({"trace_id":"12345678-1234-4234-8234-123456789abc"})),
  ("state_interaction_inspect",json!({"interaction_id":"i"})),
  ("state_interaction_read",json!({"interaction_id":"i","field":"evidence","expected_version":"a".repeat(64)})),
 ] {
  let raw=request(op,input);assert!(schema.is_valid(&raw),"{raw}");assert!(tool_state::Request::parse(raw.clone()).is_ok());
  let mut bad=raw;bad["input"]["database_path"]=json!("/override");assert!(!schema.is_valid(&bad));assert!(tool_state::Request::parse(bad).is_err());
 }
 for input in [
  json!({"interaction_id":"i","field":"evidence","expected_version":"x".repeat(64)}),
  json!({"interaction_id":"i","field":"arbitrary_path","expected_version":"a".repeat(64)}),
  json!({"interaction_id":"i","field":"input","expected_version":"a".repeat(64),"max_bytes":65537}),
  json!({"interaction_id":"i","field":"input","expected_version":"a".repeat(64),"max_bytes":0}),
  json!({"interaction_id":"i","field":"input","expected_version":"a".repeat(64),"offset":u64::MAX}),
 ] {let raw=request("state_interaction_read",input);assert!(!schema.is_valid(&raw));assert!(tool_state::Request::parse(raw).is_err());}
 let op=s::Operation::InteractionRead{interaction_id:"i".into(),scope_id:Some("s".into()),field:s::InteractionField::Input,expected_version:"a".repeat(64),offset:0,max_bytes:1};
 let good=json!({"interaction_id":"i","scope_id":"s","field":"input","version":"a".repeat(64),"offset":0,"next_offset":1,"total_bytes":2,"data_base64":"ew==","eof":false});
 s::validate_bounded_read_result(&op,good.clone()).unwrap();
 for (key,value) in [("interaction_id",json!("wrong")),("scope_id",json!("wrong")),("version",json!("b".repeat(64))),("field",json!("execution")),("offset",json!(1)),("next_offset",json!(2)),("eof",json!(true)),("data_base64",json!("invalid!"))] {
  let mut bad=good.clone();bad[key]=value;assert!(s::validate_bounded_read_result(&op,bad).is_err(),"{key}");
 }
 let chunk:s::InteractionChunk=serde_json::from_value(good).unwrap();chunk.validate().unwrap();
 let catalog=tool_state::response_schema();
 for op in ["state_history_list","state_trace_list","state_interaction_inspect","state_interaction_read","state_interaction_calls"] {jsonschema::validator_for(&catalog["x-mrc-operation-results"][op]).unwrap();}
}

#[test]
fn bounded_metadata_validates_trace_scope_actor_pages_and_schema() {
 use mrc_wire_session::state as s;
 let trace="12345678-1234-4234-8234-123456789abc".parse().unwrap();
 let summary=json!({"id":"i","scope_id":"s","ordinal":1,"actor":{"kind":"user"},"trace_id":trace,
  "lifecycle":"pending","outcome":null,"created_at":"now","finalized_at":null,"version":"a".repeat(64),
  "fields":s::INTERACTION_FIELDS.map(|field|json!({"field":field,"total_bytes":4}))});
 let op=s::Operation::HistoryList{scope_id:"s".into(),after_ordinal:0,through_ordinal:Some(2),limit:1,actor:Some(s::Actor::User{})};
 let good=json!({"scope_id":"s","through_ordinal":2,"entries":[summary.clone()],"next_after_ordinal":1});
 s::validate_bounded_read_result(&op,good.clone()).unwrap();
 let schemas=tool_state::response_schema();
 assert!(jsonschema::validator_for(&schemas["x-mrc-operation-results"]["state_history_list"]).unwrap().is_valid(&good));
 for (key,value) in [("id",json!("")),("scope_id",json!("wrong")),("ordinal",json!(2)),("actor",json!({"kind":"model","id":"other"})),("fields",json!([]))] {
  let mut bad=good.clone();bad["entries"][0][key]=value;
  // Ordinal 2 itself is valid, but the cursor must match it.
  assert!(s::validate_bounded_read_result(&op,bad).is_err(),"{key}");
 }
 let op=s::Operation::TraceList{trace_id:trace,after_id:None,limit:1};
 let mut page=json!({"entries":[summary.clone()],"next_after_id":null});
 s::validate_bounded_read_result(&op,page.clone()).unwrap();
 page["entries"][0]["trace_id"]=json!("22345678-1234-4234-8234-123456789abc");
 assert!(s::validate_bounded_read_result(&op,page).is_err());
 let op=s::Operation::InteractionInspect{interaction_id:"i".into(),scope_id:Some("s".into())};
 let mut result=json!({"interaction":summary});
 s::validate_bounded_read_result(&op,result.clone()).unwrap();
 result["interaction"].as_object_mut().unwrap().remove("scope_id");
 assert!(s::validate_bounded_read_result(&op,result).is_err());
}
