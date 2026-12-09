use mrc_discovery_protocol::{self as protocol, validation::Validate};
use mrc_wire_session::{submit, consolidate, run};
use serde_json::{Value,json};
#[test]
fn new_owner_examples_and_channel_selections_are_public_contracts(){
 let submission:Value=serde_json::from_str(include_str!("../../submit/examples/standalone.json")).unwrap();
 let consolidation:Value=serde_json::from_str(include_str!("../../consolidate/examples/request.json")).unwrap();
 for (value,schema,is_submit) in [(submission,submit::request_schema(),true),(consolidation,consolidate::request_schema(),false)] {
  assert!(jsonschema::validator_for(&schema).unwrap().is_valid(&value));
  if is_submit{protocol::codec::decode::<submit::Request>(&serde_json::to_vec(&value).unwrap(),submit::MAX_REQUEST).unwrap();}
  else{protocol::codec::decode::<consolidate::Request>(&serde_json::to_vec(&value).unwrap(),consolidate::MAX_INPUT).unwrap();}
  let mut invalid=value;select_output(&mut invalid,"observation",&("/tmp/unsupported-entry"),&["diagnostic"]);
  assert!(jsonschema::validator_for(&schema).unwrap().is_valid(&invalid));
  let raw=serde_json::to_vec(&invalid).unwrap();
  assert!(if is_submit{protocol::codec::decode::<submit::Request>(&raw,submit::MAX_REQUEST).is_ok()}else{protocol::codec::decode::<consolidate::Request>(&raw,consolidate::MAX_INPUT).is_ok()});
 }
}
#[test]
fn run_carry_forward_selection_accepts_boolean_and_rejects_other_types(){
 let submission:Value=serde_json::from_str(include_str!("../../submit/examples/standalone.json")).unwrap();
 let mut request=json!({"protocol":"mrc-component","version":1,"trace_id":submission["trace_id"],"operation":"run","input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"hello"}}]},"config":submission["input"]["runtime"]["definition"]["execution"]});
 request["config"]["credentials"]=json!({"type":"snapshot","access_token":"synthetic","expires_at":4102444800u64});
 for choice in [true,false]{request["config"]["return_context"]=json!(choice);let parsed=run::parse(request.clone()).unwrap();assert_eq!(parsed.as_inner().config.return_context,choice);}
 for choice in [json!(null),json!(1),json!("true"),json!({})]{request["config"]["return_context"]=choice;assert!(run::parse(request.clone()).is_err());}
 let carry=run::CarryForward{complete:true,history:vec![]};carry.validate().unwrap();
}
#[test]
fn completed_empty_turn_is_structural_success(){
 let empty=json!({"text":"","calls":[],"continuation":{"version":1,"provider":"openai_responses","output":[]}});
 protocol::codec::decode::<mrc_wire_provider::turn::ResultData>(&serde_json::to_vec(&empty).unwrap(),4096).unwrap();
}

#[test]
fn submit_advertises_transferred_stream_frames(){
 let frame=json!({"protocol":"mrc-component","version":1,"trace_id":"12345678-1234-4234-8234-123456789abc","result":{"type":"text_delta","run_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","turn":1,"sequence":1,"timestamp_ms":1,"delta":{"channel":"answer","output_index":0,"part_index":0,"text":"hello"}}});
 let schema=submit::response_schema();
 assert!(jsonschema::validator_for(&schema).unwrap().is_valid(&frame));
 protocol::codec::decode::<run::StreamFrame>(&serde_json::to_vec(&frame).unwrap(),4096).unwrap();
}

fn select_output(request:&mut serde_json::Value,id:&str,path:impl serde::Serialize,kinds:&[&str]) {
    let target=serde_json::json!({"id":id,"socket_path":path,"select":{"kinds":kinds,"components":[]}});
    let targets=request.as_object_mut().unwrap().entry("output_targets").or_insert_with(||serde_json::json!([]));
    targets.as_array_mut().unwrap().retain(|t|t["id"]!=id);
    targets.as_array_mut().unwrap().push(target);
}

#[test]
fn tool_result_window_is_count_based_defaulted_and_shared_with_schema() {
 let submission:Value=serde_json::from_str(include_str!("../../submit/examples/standalone.json")).unwrap();
 let mut request=json!({"protocol":"mrc-component","version":1,"trace_id":submission["trace_id"],"operation":"run","input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"hello"}}]},"config":submission["input"]["runtime"]["definition"]["execution"]});
 request["config"]["credentials"]=json!({"type":"snapshot","access_token":"synthetic","expires_at":4102444800u64});
 assert_eq!(run::parse(request.clone()).unwrap().as_inner().config.execution.tool_result_window,32);
 let validator=jsonschema::validator_for(&run::request_schema()).unwrap();
 for count in [1,2,32,64,100000] {
  request["config"]["tool_result_window"]=json!(count);
  assert!(validator.is_valid(&request));
  assert_eq!(run::parse(request.clone()).unwrap().as_inner().config.execution.tool_result_window,count);
 }
 for invalid in [json!(0),json!(-1),json!(100001),json!(null),json!("32")] {
  request["config"]["tool_result_window"]=invalid;
  assert!(!validator.is_valid(&request));
  assert!(run::parse(request.clone()).is_err());
 }
}

#[test]
fn runtime_parallel_tool_calls_defaults_on_and_accepts_explicit_override() {
    let submission: Value = serde_json::from_str(include_str!("../../submit/examples/standalone.json")).unwrap();
    let decode = |value: &Value| protocol::codec::decode::<submit::Request>(
        &serde_json::to_vec(value).unwrap(), submit::MAX_REQUEST);
    // Omission uses the same shared Turn Settings default as an explicit override.
    let settings: mrc_wire_provider::turn::Settings = serde_json::from_value(
        submission["input"]["runtime"]["definition"]["execution"]["settings"].clone()).unwrap();
    assert!(settings.parallel_tool_calls);
    assert!(decode(&submission).is_ok());
    let validator = jsonschema::validator_for(&submit::request_schema()).unwrap();
    for enabled in [true, false] {
        let mut value = submission.clone();
        value["input"]["runtime"]["definition"]["execution"]["settings"]["parallel_tool_calls"] = json!(enabled);
        assert!(validator.is_valid(&value));
        assert!(decode(&value).is_ok());
        let settings: mrc_wire_provider::turn::Settings = serde_json::from_value(
            value["input"]["runtime"]["definition"]["execution"]["settings"].clone()).unwrap();
        assert_eq!(settings.parallel_tool_calls, enabled);
    }
    for invalid in [Value::Null, json!("true"), json!(1)] {
        let mut value = submission.clone();
        value["input"]["runtime"]["definition"]["execution"]["settings"]["parallel_tool_calls"] = invalid;
        assert!(!validator.is_valid(&value));
        assert!(decode(&value).is_err());
    }
}

#[test]
fn only_the_runtime_selects_ordered_tool_profiles(){
 let mut value:Value=serde_json::from_str(include_str!("../../submit/examples/standalone.json")).unwrap();
 let decode=|v:&Value|protocol::codec::decode::<submit::Request>(&serde_json::to_vec(v).unwrap(),submit::MAX_REQUEST);
 assert!(decode(&value).is_ok());
 for profiles in [json!([]),json!([{"name":"base"},{"name":"programming","expected_revision":"a".repeat(64)}])] {
  value["input"]["runtime"]["definition"]["tool_profiles"]=profiles;
  assert!(decode(&value).is_ok());
 }
 for profiles in [json!([{"name":"base"},{"name":"base"}]),json!([{"name":"../escape"}]),json!([{"name":"base","expected_revision":"bad"}])] {
  value["input"]["runtime"]["definition"]["tool_profiles"]=profiles;
  assert!(decode(&value).is_err());
 }
 value["input"]["runtime"]["definition"]["tool_profiles"]=json!([]);
 value["input"]["tools"]=json!({"type":"goal","directory":"","default_profiles":[]});
 assert!(decode(&value).is_err());
}
