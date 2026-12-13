use mrc_discovery_protocol::{self as protocol, validation::Validate};
use mrc_wire_session::{submit, run};
use serde_json::{Value,json};
#[test]
fn new_owner_examples_and_channel_selections_are_public_contracts(){
 let submission:Value=serde_json::from_str(include_str!("../submit/fixtures/standalone.json")).unwrap();
 { let (value,schema)=(submission,submit::request_schema());
  assert!(jsonschema::validator_for(&schema).unwrap().is_valid(&value));
  {protocol::codec::decode::<submit::Request>(&serde_json::to_vec(&value).unwrap(),submit::MAX_REQUEST).unwrap();}
  let mut invalid=value;select_output(&mut invalid,"observation",&("/tmp/unsupported-entry"),&["diagnostic"]);
  assert!(jsonschema::validator_for(&schema).unwrap().is_valid(&invalid));
  let raw=serde_json::to_vec(&invalid).unwrap();
  assert!(protocol::codec::decode::<submit::Request>(&raw,submit::MAX_REQUEST).is_ok());
 }
}
#[test]
fn runtime_and_run_reject_obsolete_window_settings() {
    let submission:Value=serde_json::from_str(include_str!("../submit/fixtures/standalone.json")).unwrap();
    let execution=&submission["input"]["runtime"]["definition"]["execution"];
    let current:submit::RuntimeExecutionConfig=serde_json::from_value(execution.clone()).unwrap();
    assert_eq!(current.tool_result_bytes,96*1024);
    assert_eq!([current.assistant_message_window,current.reasoning_summary_window,current.encrypted_reasoning_window],[32;3]);
    let mut request=json!({"protocol":"mrc-component","version":1,"trace_id":submission["trace_id"],"operation":"run",
        "input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"hello"}}]},"config":execution});
    request["config"]["credentials"]=json!({"type":"snapshot","access_token":"synthetic","expires_at":4102444800u64});
    assert!(run::parse(request.clone()).is_ok());
    for name in ["tool_result_window","provider_continuation_window","provider_continuation_bytes"] {
        let mut profile=execution.clone();
        profile[name]=json!(15);
        assert!(serde_json::from_value::<submit::RuntimeExecutionConfig>(profile).is_err(),"{name}");
        let mut old=request.clone();
        old["config"][name]=json!(15);
        assert!(run::parse(old).is_err(),"{name}");
    }
}

#[test]
fn run_carry_forward_selection_accepts_boolean_and_rejects_other_types(){
 let submission:Value=serde_json::from_str(include_str!("../submit/fixtures/standalone.json")).unwrap();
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
fn tool_result_byte_budget_is_defaulted_and_shared_with_schema() {
 let submission:Value=serde_json::from_str(include_str!("../submit/fixtures/standalone.json")).unwrap();
 let mut request=json!({"protocol":"mrc-component","version":1,"trace_id":submission["trace_id"],"operation":"run","input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"hello"}}]},"config":submission["input"]["runtime"]["definition"]["execution"]});
 request["config"]["credentials"]=json!({"type":"snapshot","access_token":"synthetic","expires_at":4102444800u64});
 assert_eq!(run::parse(request.clone()).unwrap().as_inner().config.execution.tool_result_bytes,96*1024);
 let validator=jsonschema::validator_for(&run::request_schema()).unwrap();
 for count in [1,2,32,64,100000] {
  request["config"]["tool_result_bytes"]=json!(count);
  assert!(validator.is_valid(&request));
  assert_eq!(run::parse(request.clone()).unwrap().as_inner().config.execution.tool_result_bytes,count);
 }
 for invalid in [json!(0),json!(-1),json!(null),json!("32")] {
  request["config"]["tool_result_bytes"]=invalid;
  assert!(!validator.is_valid(&request));
  assert!(run::parse(request.clone()).is_err());
 }
}

#[test]
fn runtime_parallel_tool_calls_defaults_on_and_accepts_explicit_override() {
    let submission: Value = serde_json::from_str(include_str!("../submit/fixtures/standalone.json")).unwrap();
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
 let mut value:Value=serde_json::from_str(include_str!("../submit/fixtures/standalone.json")).unwrap();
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

#[test]
fn paired_tool_windows_default_validate_and_pass_through_submit() {
    let mut submission: Value = serde_json::from_str(include_str!("../submit/fixtures/standalone.json")).unwrap();
    let execution = &mut submission["input"]["runtime"]["definition"]["execution"];
    let profile = |value: &Value| serde_json::from_value::<submit::RuntimeExecutionConfig>(value.clone())
        .unwrap().with_tools(submit::ToolDefinition::default());
    let defaults = profile(execution);
    assert_eq!((defaults.tool_call_bytes, defaults.tool_interaction_window), (65536, 128));
    execution["tool_call_bytes"] = json!(777);
    execution["tool_interaction_window"] = json!(3);
    let custom = profile(execution);
    assert_eq!((custom.tool_call_bytes, custom.tool_interaction_window, custom.tool_result_bytes), (777, 3, 98304));
    let mut request = json!({"protocol":"mrc-component","version":1,"trace_id":submission["trace_id"],"operation":"run",
        "input":{"history":[],"items":[{"type":"message","message":{"role":"user","content":"hello"}}]},"config":custom});
    request["config"]["credentials"] = json!({"type":"snapshot","access_token":"synthetic","expires_at":4102444800u64});
    let schema = jsonschema::validator_for(&run::request_schema()).unwrap();
    let submit_schema = jsonschema::validator_for(&submit::request_schema()).unwrap();
    assert!(schema.is_valid(&request) && submit_schema.is_valid(&submission));
    let config = run::parse(request.clone()).unwrap();
    let execution = &config.as_inner().config.execution;
    assert_eq!((execution.tool_call_bytes, execution.tool_interaction_window), (777, 3));
    for name in ["tool_call_bytes", "tool_interaction_window"] {
        for invalid in [json!(0), json!(-1), Value::Null, json!("3")] {
            let mut bad = request.clone();
            bad["config"][name] = invalid.clone();
            assert!(!schema.is_valid(&bad) && run::parse(bad).is_err(), "{name}");
            let mut bad = submission.clone();
            bad["input"]["runtime"]["definition"]["execution"][name] = invalid;
            assert!(!submit_schema.is_valid(&bad), "{name}");
        }
    }
}
