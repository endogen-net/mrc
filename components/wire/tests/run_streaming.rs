use mrc_discovery_protocol::{codec, validation::Validate};
use mrc_wire_session::run;
use mrc_wire_provider::turn::OutputMode;
use serde_json::{Value,json};
const TRACE:&str="12345678-1234-4234-8234-123456789abc";
fn update()->Value {json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"request_id":"run-1","result":{
 "type":"text_delta","run_id":"0123456789abcdef0123456789abcdef","turn":2,"sequence":3,"timestamp_ms":12,
 "delta":{"channel":"reasoning_summary","output_index":0,"part_index":0,"text":"Public summary"}}})}
#[test]
fn run_stream_schema_and_validation_agree_for_updates_and_final_products() {
 let schema=jsonschema::validator_for(&run::stream_schema()).unwrap();
 let final_product=json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"result":{"result_complete":false,"run_id":"0123456789abcdef0123456789abcdef","turns":1,"tool_calls_completed":0,"history_complete":false}});
 for value in [update(),final_product] {
  assert!(schema.is_valid(&value));let frame:run::StreamFrame=codec::decode(&serde_json::to_vec(&value).unwrap(),65536).unwrap();frame.validate().unwrap();
 }
 assert!(codec::decode::<run::Product>(&serde_json::to_vec(&update()).unwrap(),65536).is_err());
}
#[test]
fn invalid_run_updates_are_rejected() {
 for (path,value) in [("/result/turn",json!(0)),("/result/sequence",json!(0)),("/result/run_id",json!("bad")),("/result/delta/channel",json!("reasoning_text")),("/result/delta/text",json!("")),("/result/delta/output_index",json!(10000))] {
  let mut bad=update();*bad.pointer_mut(path).unwrap()=value;
  assert!(codec::decode::<run::StreamFrame>(&serde_json::to_vec(&bad).unwrap(),65536).is_err());
 }
 let mut bad=update();bad["result"]["calls"]=json!([]);assert!(codec::decode::<run::StreamFrame>(&serde_json::to_vec(&bad).unwrap(),65536).is_err());
}
#[test]
fn output_mode_is_explicit_with_compatible_omission_default() {
 let base=json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"operation":"run","input":{"history":[],"items":[]},"config":{
  "credentials":{"type":"snapshot","access_token":"test","expires_at":0},"settings":{"model":"test","instructions":"","reasoning_effort":"low","reasoning_summary":"detailed","reasoning_context":"current_turn"},
  "turn_endpoint":{"command":"/turn"},"execute_endpoint":{"command":"/execute"}}});
 assert_eq!(run::parse(base.clone()).unwrap().as_inner().config.execution.output_mode,OutputMode::Single);
 let schema=jsonschema::validator_for(&run::request_schema()).unwrap();
 for value in [json!("single"),json!("stream"),Value::Null,json!("unknown")] {
  let mut request=base.clone();request["config"]["output_mode"]=value.clone();
  assert_eq!(run::parse(request.clone()).is_ok(),value=="single"||value=="stream");assert_eq!(schema.is_valid(&request),value=="single"||value=="stream");
 }
}

#[test]
fn detailed_summary_default_is_advertised_and_preserves_explicit_selection() {
 let schema=run::request_schema();
 assert_eq!(schema["properties"]["config"]["properties"]["settings"]["properties"]["reasoning_summary"]["default"],"detailed");
 let base=json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"operation":"run","input":{"history":[],"items":[]},"config":{
  "credentials":{"type":"snapshot","access_token":"test","expires_at":0},"settings":{"model":"test","instructions":"","reasoning_effort":"low","reasoning_context":"current_turn"},
  "turn_endpoint":{"command":"/turn"},"execute_endpoint":{"command":"/execute"}}});
 assert!(matches!(run::parse(base.clone()).unwrap().as_inner().config.execution.settings.reasoning_summary,mrc_wire_provider::turn::ReasoningSummary::Detailed));
 for summary in ["none","concise","detailed"] {
  let mut request=base.clone();request["config"]["settings"]["reasoning_summary"]=json!(summary);
  let parsed=run::parse(request).unwrap();
  assert_eq!(serde_json::to_value(&parsed.as_inner().config.execution.settings.reasoning_summary).unwrap(),summary);
 }
}

#[test]
fn prepared_conversation_number_is_optional_positive_and_passed_through() {
 let base=json!({"protocol":"mrc-component","version":1,"trace_id":TRACE,"operation":"run","input":{"history":[],"items":[]},"config":{
  "credentials":{"type":"snapshot","access_token":"test","expires_at":0},"settings":{"model":"test","instructions":"","reasoning_effort":"low","reasoning_context":"current_turn"},
  "turn_endpoint":{"command":"/turn"},"execute_endpoint":{"command":"/execute"}}});
 assert!(run::parse(base.clone()).unwrap().as_inner().input.turn_number.is_none());
 let schema=jsonschema::validator_for(&run::request_schema()).unwrap();
 for number in [json!(89),Value::Null,json!(0),json!(-1),json!(1.5),json!("89")] {
  let mut request=base.clone();request["input"]["turn_number"]=number.clone();
  let valid=number==json!(89)||number.is_null();
  assert_eq!(schema.is_valid(&request),valid);
  let parsed=run::parse(request);assert_eq!(parsed.is_ok(),valid);
  if let Ok(parsed)=parsed {assert_eq!(parsed.as_inner().input.turn_number,number.as_u64());}
 }
}
